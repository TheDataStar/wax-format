//! Letters, mailboxes, drafts, attached files, blocks and reports, in one
//! SQLite file and a folder of files kept by their SHA-256 (`docs/mail.md`).
//!
//! There is no SMTP: a letter is delivered by putting it in each
//! recipient's mailbox in one transaction (§2). The rule about who may
//! write to whom is in one place, [`Store::may_address`] (§3).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// Most characters in a subject and a body (§4).
pub const MAX_SUBJECT: usize = 200;
pub const MAX_BODY: usize = 100_000;
/// Most people and classes a letter is addressed to (§4).
pub const MAX_PEOPLE: usize = 50;
pub const MAX_CLASSES: usize = 10;
/// Attached files (§4).
pub const MAX_FILES: usize = 10;
pub const MAX_FILE: u64 = 8 << 20;
pub const MAX_FILES_TOTAL: u64 = 20 << 20;
pub const MAX_FILE_NAME: usize = 200;
/// Drafts kept per person (§4).
pub const MAX_DRAFTS: i64 = 100;
/// What one person's sent letters and drafts may take (§5).
pub const DEFAULT_LIMIT: u64 = 512 << 20;
/// Letters one person may send in an hour (§5).
pub const SENDS_AN_HOUR: i64 = 60;
/// The Bin empties itself after this long (§4).
pub const BIN_DAYS: i64 = 30;
/// A list's page (§8).
pub const PAGE: i64 = 50;
pub const MAX_REASON: usize = 500;
/// Changes kept for `GET /api/events` (a page further behind reloads).
const KEEP_CHANGES: i64 = 100_000;

const SCHEMA: i64 = 1;

#[derive(Debug)]
pub enum Error {
    /// Something sent is wrong (400).
    Invalid(String),
    /// No such thing that this person may see (404).
    NotFound,
    /// Not allowed (403), with why in plain words.
    Refused(String),
    /// Not now (409).
    Conflict(String),
    /// No room (507): the person's limit or the box's reserve.
    Full(String),
    /// The directory has not arrived yet (503).
    NotReady,
    Db(rusqlite::Error),
    Io(std::io::Error),
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Db(e)
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// The disk's size and free space under `p`, measured now.
pub fn disk_room(p: &Path) -> (u64, u64) {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = CString::new(p.as_os_str().as_bytes()) else {
        return (0, 0);
    };
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return (0, 0);
    }
    let f = s.f_frsize as u64;
    (s.f_blocks as u64 * f, s.f_bavail as u64 * f)
}

/// What the box always keeps free: the smaller of 2 GiB and a tenth of the
/// disk (§5, as Files).
pub fn reserve(total: u64) -> u64 {
    (2u64 << 30).min(total / 10)
}

/// Who is asking, as `deltd` says (`X-DeltOS-*`).
#[derive(Debug, Clone, Default)]
pub struct Me {
    pub profile: String,
    pub name: String,
    pub class: Option<String>,
    /// Holds `mail.anyone`.
    pub anyone: bool,
    /// Holds `mail.moderate`, over HTTPS with a secure session.
    pub moderate: bool,
}

/// One person in `deltd`'s directory (`docs/messages.md` §2.1).
#[derive(Debug, Clone, Deserialize)]
pub struct Listed {
    pub profile: String,
    pub name: String,
    #[serde(default)]
    pub class: Option<String>,
    #[serde(default)]
    pub permissions: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Directory {
    pub people: Vec<Listed>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Person {
    pub profile: String,
    pub name: String,
    pub class: Option<String>,
    pub anyone: bool,
}

/// A letter in a list.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Summary {
    pub id: i64,
    pub thread: i64,
    pub from: String,
    pub from_name: String,
    /// Who it went to, as the list shows it ("Class 7B", "Ben Osei", …).
    pub to: Vec<String>,
    pub subject: String,
    pub snippet: String,
    pub at: i64,
    pub folder: String,
    pub read: bool,
    pub starred: bool,
    pub files: i64,
    pub removed: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct FileInfo {
    pub n: i64,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub size: i64,
}

/// A draft or a letter's addressee: a person, or a class.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Addressee {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Letter {
    pub id: i64,
    pub thread: i64,
    pub from: String,
    pub from_name: String,
    pub to: Vec<Addressee>,
    pub cc: Vec<Addressee>,
    /// The sender's own copy only.
    pub bcc: Vec<Addressee>,
    pub subject: String,
    /// `None` once removed by a moderator.
    pub body: Option<String>,
    pub removed: Option<String>,
    pub at: i64,
    pub reply_to: Option<i64>,
    pub forward_of: Option<i64>,
    pub files: Vec<FileInfo>,
    pub folder: String,
    pub read: bool,
    pub starred: bool,
    /// Other letters of the same thread in this mailbox, oldest first.
    pub thread_letters: Vec<Summary>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Draft {
    pub id: i64,
    pub to: Vec<Addressee>,
    pub cc: Vec<Addressee>,
    pub bcc: Vec<Addressee>,
    pub subject: String,
    pub body: String,
    pub reply_to: Option<i64>,
    pub forward_of: Option<i64>,
    pub files: Vec<FileInfo>,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Report {
    pub id: i64,
    pub letter: i64,
    pub reporter_name: String,
    pub reason: String,
    pub at: i64,
    pub from: String,
    pub from_name: String,
    pub to: Vec<String>,
    pub subject: String,
    pub body: Option<String>,
    pub files: Vec<String>,
}

/// The people and the classes (with how many are in each) one may write to.
pub type Reachable = (Vec<Person>, Vec<(String, i64)>);
/// A draft as kept: addressees, subject, body, reply_to, forward_of, updated_at.
type DraftRow = (Value, String, String, Option<i64>, Option<i64>, i64);

pub struct Store {
    db: Connection,
    files: PathBuf,
    /// Each person's room (§5).
    pub limit: u64,
}

fn chars(s: &str) -> usize {
    s.chars().count()
}

/// A name as typed: trimmed, no control characters.
fn clean(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect::<String>().trim().to_string()
}

/// A body as typed: control characters out, but lines and tabs kept.
fn clean_body(s: &str) -> String {
    s.chars().filter(|c| !c.is_control() || *c == '\n' || *c == '\t').collect()
}

fn sha_hex(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

/// An addressee as a draft keeps it: `profile` or `class:NAME`.
fn spec_of(v: &Value) -> Option<String> {
    let s = v.as_str()?.trim();
    (!s.is_empty() && chars(s) <= 200).then(|| s.to_string())
}

fn specs(v: &Value) -> Result<Vec<String>> {
    match v {
        Value::Null => Ok(vec![]),
        Value::Array(a) => {
            let mut out: Vec<String> = vec![];
            for x in a {
                let s = spec_of(x).ok_or_else(|| Error::Invalid("an addressee is a person's id or class:NAME".into()))?;
                if !out.contains(&s) {
                    out.push(s);
                }
            }
            Ok(out)
        }
        _ => Err(Error::Invalid("to, cc and bcc are lists".into())),
    }
}

/// A search typed by a person, as FTS5 words (each quoted, so nothing in it
/// is FTS5 syntax).
fn fts_query(q: &str) -> Option<String> {
    let words: Vec<String> = q
        .split_whitespace()
        .take(10)
        .map(|w| w.chars().filter(|c| c.is_alphanumeric() || *c == '\'' || *c == '-').collect::<String>())
        .filter(|w| !w.is_empty())
        .map(|w| format!("\"{}\"*", w.replace('"', "")))
        .collect();
    (!words.is_empty()).then(|| words.join(" "))
}

/// The types a browser may show in place, under a policy that runs nothing.
pub fn viewable(kind: &str) -> bool {
    matches!(kind, "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "application/pdf" | "text/plain")
}

/// A file's type: the one sent if it is one we know, else by its name, else
/// `application/octet-stream` (downloaded, never shown).
pub fn file_type(sent: &str, name: &str) -> String {
    let sent = sent.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    if viewable(&sent) {
        return sent;
    }
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        _ => "application/octet-stream",
    }
    .to_string()
}

impl Store {
    /// Open (or make) `dir/mail.sqlite` and `dir/files/`; damaged data is an
    /// error, which the program turns into exit 65 (not restarted).
    pub fn open(dir: &Path) -> Result<Store> {
        std::fs::create_dir_all(dir.join("files"))?;
        let db = Connection::open(dir.join("mail.sqlite"))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "foreign_keys", "ON")?;
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        let ok: String = db.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
        if ok != "ok" {
            return Err(Error::Invalid(format!("damaged: {ok}")));
        }
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS meta (k TEXT PRIMARY KEY, v TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS people (
               profile TEXT PRIMARY KEY, name TEXT NOT NULL, class TEXT,
               anyone INTEGER NOT NULL DEFAULT 0, present INTEGER NOT NULL DEFAULT 1,
               seen_at INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE IF NOT EXISTS letters (
               id INTEGER PRIMARY KEY AUTOINCREMENT,
               thread INTEGER NOT NULL,
               sender TEXT NOT NULL, sender_name TEXT NOT NULL,
               subject TEXT NOT NULL, body TEXT,
               at INTEGER NOT NULL,
               reply_to INTEGER, forward_of INTEGER,
               size INTEGER NOT NULL,
               removed TEXT);
             CREATE INDEX IF NOT EXISTS letters_by ON letters(sender, at);
             CREATE TABLE IF NOT EXISTS recipients (
               letter INTEGER NOT NULL REFERENCES letters(id) ON DELETE CASCADE,
               profile TEXT NOT NULL, name TEXT NOT NULL,
               kind TEXT NOT NULL, class TEXT,
               PRIMARY KEY (letter, profile));
             CREATE TABLE IF NOT EXISTS mailbox (
               owner TEXT NOT NULL,
               letter INTEGER NOT NULL REFERENCES letters(id) ON DELETE CASCADE,
               folder TEXT NOT NULL, origin TEXT NOT NULL,
               read INTEGER NOT NULL DEFAULT 0, starred INTEGER NOT NULL DEFAULT 0,
               binned_at INTEGER,
               PRIMARY KEY (owner, letter));
             CREATE INDEX IF NOT EXISTS mailbox_folder ON mailbox(owner, folder, letter);
             CREATE INDEX IF NOT EXISTS mailbox_of ON mailbox(letter);
             CREATE TABLE IF NOT EXISTS files (
               letter INTEGER NOT NULL REFERENCES letters(id) ON DELETE CASCADE,
               n INTEGER NOT NULL, name TEXT NOT NULL, type TEXT NOT NULL,
               size INTEGER NOT NULL, sha TEXT NOT NULL,
               PRIMARY KEY (letter, n));
             CREATE INDEX IF NOT EXISTS files_sha ON files(sha);
             CREATE TABLE IF NOT EXISTS drafts (
               id INTEGER PRIMARY KEY,
               owner TEXT NOT NULL,
               addressed TEXT NOT NULL,
               subject TEXT NOT NULL, body TEXT NOT NULL,
               reply_to INTEGER, forward_of INTEGER,
               updated_at INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS drafts_of ON drafts(owner);
             CREATE TABLE IF NOT EXISTS draft_files (
               draft INTEGER NOT NULL REFERENCES drafts(id) ON DELETE CASCADE,
               n INTEGER NOT NULL, name TEXT NOT NULL, type TEXT NOT NULL,
               size INTEGER NOT NULL, sha TEXT NOT NULL,
               PRIMARY KEY (draft, n));
             CREATE INDEX IF NOT EXISTS draft_files_sha ON draft_files(sha);
             CREATE TABLE IF NOT EXISTS blocks (
               by TEXT NOT NULL, whom TEXT NOT NULL, at INTEGER NOT NULL,
               PRIMARY KEY (by, whom));
             CREATE TABLE IF NOT EXISTS reports (
               id INTEGER PRIMARY KEY,
               letter INTEGER NOT NULL,
               reporter TEXT NOT NULL, reporter_name TEXT NOT NULL,
               reason TEXT NOT NULL, at INTEGER NOT NULL,
               closed_at INTEGER, action TEXT, closed_by TEXT,
               UNIQUE (letter, reporter));
             CREATE TABLE IF NOT EXISTS actions (
               id INTEGER PRIMARY KEY, at INTEGER NOT NULL, by TEXT NOT NULL,
               what TEXT NOT NULL, report INTEGER, letter INTEGER, whom TEXT);
             CREATE TABLE IF NOT EXISTS changes (
               seq INTEGER PRIMARY KEY AUTOINCREMENT, profile TEXT NOT NULL, at INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS changes_for ON changes(profile, seq);
             CREATE VIRTUAL TABLE IF NOT EXISTS search USING fts5(subject, body, sender, tokenize='unicode61 remove_diacritics 2');",
        )?;
        let v: Option<String> = db.query_row("SELECT v FROM meta WHERE k='schema'", [], |r| r.get(0)).optional()?;
        match v.as_deref().map(str::parse::<i64>) {
            None => {
                db.execute("INSERT INTO meta (k, v) VALUES ('schema', ?1)", [SCHEMA.to_string()])?;
            }
            Some(Ok(SCHEMA)) => {}
            Some(_) => return Err(Error::Invalid(format!("made by a newer Email (schema {})", v.unwrap_or_default()))),
        }
        Ok(Store { db, files: dir.join("files"), limit: DEFAULT_LIMIT })
    }

    // --- the directory -----------------------------------------------------

    pub fn directory_digest(&self) -> Result<String> {
        Ok(self.db.query_row("SELECT v FROM meta WHERE k='directory'", [], |r| r.get(0)).optional()?.unwrap_or_default())
    }

    pub fn directory_ready(&self) -> Result<bool> {
        Ok(!self.directory_digest()?.is_empty())
    }

    /// Take in the directory (§7): everyone in it is here; everyone not in
    /// it has gone, and their own mailbox and drafts go with them.
    pub fn take_directory(&mut self, bytes: &[u8], use_perm: &str, anyone_perm: &str) -> Result<()> {
        let d: Directory = serde_json::from_slice(bytes).map_err(|e| Error::Invalid(format!("not a directory: {e}")))?;
        let digest = sha_hex(bytes);
        let tx = self.db.transaction()?;
        let listed: BTreeMap<String, &Listed> = d
            .people
            .iter()
            .filter(|p| !p.profile.is_empty() && p.permissions.iter().any(|x| x == use_perm))
            .map(|p| (p.profile.clone(), p))
            .collect();
        for p in listed.values() {
            let class = p.class.as_deref().map(clean).filter(|c| !c.is_empty());
            tx.execute(
                "INSERT INTO people (profile, name, class, anyone, present, seen_at) VALUES (?1, ?2, ?3, ?4, 1, 0)
                 ON CONFLICT(profile) DO UPDATE SET name=?2, class=?3, anyone=?4, present=1",
                params![p.profile, clean(&p.name), class, p.permissions.iter().any(|x| x == anyone_perm)],
            )?;
        }
        let gone: Vec<String> = {
            let mut s = tx.prepare("SELECT profile FROM people WHERE present = 1")?;
            let all: Vec<String> = s.query_map([], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
            all.into_iter().filter(|p| !listed.contains_key(p)).collect()
        };
        for p in &gone {
            tx.execute("UPDATE people SET present = 0 WHERE profile = ?1", [p])?;
            tx.execute("DELETE FROM mailbox WHERE owner = ?1", [p])?;
            tx.execute("DELETE FROM drafts WHERE owner = ?1", [p])?;
            tx.execute("DELETE FROM blocks WHERE by = ?1 OR whom = ?1", [p])?;
        }
        tx.execute("INSERT INTO meta (k, v) VALUES ('directory', ?1) ON CONFLICT(k) DO UPDATE SET v = ?1", [&digest])?;
        tx.commit()?;
        if !gone.is_empty() {
            self.gc()?;
        }
        Ok(())
    }

    /// The person asking is here as `deltd` says, whatever the directory
    /// said last (it may be up to 30 s behind).
    pub fn saw(&self, me: &Me) -> Result<()> {
        let class = me.class.as_deref().map(clean).filter(|c| !c.is_empty());
        self.db.execute(
            "INSERT INTO people (profile, name, class, anyone, present, seen_at) VALUES (?1, ?2, ?3, ?4, 1, ?5)
             ON CONFLICT(profile) DO UPDATE SET name=?2, class=?3, anyone=?4, present=1, seen_at=?5",
            params![me.profile, clean(&me.name), class, me.anyone, now()],
        )?;
        Ok(())
    }

    fn person(&self, profile: &str) -> Result<Option<(Person, bool)>> {
        Ok(self
            .db
            .query_row("SELECT profile, name, class, anyone, present FROM people WHERE profile = ?1", [profile], |r| {
                Ok((Person { profile: r.get(0)?, name: r.get(1)?, class: r.get(2)?, anyone: r.get(3)? }, r.get::<_, bool>(4)?))
            })
            .optional()?)
    }

    fn blocked(&self, by: &str, whom: &str) -> Result<bool> {
        Ok(self.db.query_row("SELECT 1 FROM blocks WHERE by = ?1 AND whom = ?2", [by, whom], |_| Ok(())).optional()?.is_some())
    }

    /// Whether `me` may address `other` (§3). Whether `other` blocked `me`
    /// is not asked here: that letter is simply not delivered, and the
    /// sender is not told.
    pub fn may_address(&self, me: &Me, other: &str) -> Result<bool> {
        if other == me.profile {
            return Ok(false);
        }
        let Some((p, present)) = self.person(other)? else { return Ok(false) };
        if !present || self.blocked(&me.profile, other)? {
            return Ok(false);
        }
        let same_class = me.class.as_deref().map(clean).filter(|c| !c.is_empty()).is_some_and(|c| p.class.as_deref() == Some(c.as_str()));
        Ok(me.anyone || p.anyone || same_class)
    }

    /// The classes on the hub (with their people now), for `mail.anyone`.
    pub fn classes(&self) -> Result<Vec<(String, i64)>> {
        let mut s = self.db.prepare("SELECT class, COUNT(*) FROM people WHERE present = 1 AND class IS NOT NULL GROUP BY class ORDER BY class COLLATE NOCASE")?;
        let v = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<std::result::Result<_, _>>()?;
        Ok(v)
    }

    /// The people (and, for `mail.anyone`, the classes) `me` may write to.
    pub fn people(&self, me: &Me, q: &str) -> Result<Reachable> {
        let q = q.trim().to_lowercase();
        let mut s = self.db.prepare("SELECT profile FROM people WHERE present = 1 AND profile <> ?1 ORDER BY name COLLATE NOCASE")?;
        let ids: Vec<String> = s.query_map([&me.profile], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
        let mut out = vec![];
        for id in ids {
            if !self.may_address(me, &id)? {
                continue;
            }
            let Some((p, _)) = self.person(&id)? else { continue };
            if q.is_empty() || p.name.to_lowercase().contains(&q) {
                out.push(p);
            }
            if out.len() >= 100 {
                break;
            }
        }
        let classes = if me.anyone { self.classes()?.into_iter().filter(|(c, _)| q.is_empty() || c.to_lowercase().contains(&q)).collect() } else { vec![] };
        Ok((out, classes))
    }

    // --- changes, for GET /api/events ----------------------------------------

    fn changed(db: &Connection, profile: &str) -> Result<i64> {
        db.execute("INSERT INTO changes (profile, at) VALUES (?1, ?2)", params![profile, now()])?;
        let seq = db.last_insert_rowid();
        if seq % 1000 == 0 {
            db.execute("DELETE FROM changes WHERE seq <= ?1", [seq - KEEP_CHANGES])?;
        }
        Ok(seq)
    }

    /// The newest change, and whether any after `after` concerns `me`.
    pub fn changes(&self, me: &str, after: i64) -> Result<(i64, bool)> {
        let latest: i64 = self.db.query_row("SELECT COALESCE(MAX(seq), 0) FROM changes", [], |r| r.get(0))?;
        let mine = self.db.query_row("SELECT 1 FROM changes WHERE profile = ?1 AND seq > ?2 LIMIT 1", params![me, after], |_| Ok(())).optional()?.is_some();
        Ok((latest, mine))
    }

    // --- reading -----------------------------------------------------------

    fn to_line(&self, letter: i64, viewer: &str, sender: &str) -> Result<Vec<String>> {
        let mut s = self.db.prepare("SELECT name, kind, class FROM recipients WHERE letter = ?1 ORDER BY rowid")?;
        let rows: Vec<(String, String, Option<String>)> = s.query_map([letter], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<std::result::Result<_, _>>()?;
        let mut out: Vec<String> = vec![];
        for (name, kind, class) in rows {
            if kind == "bcc" && viewer != sender {
                continue;
            }
            let shown = match class {
                Some(c) => format!("Class {c}"),
                None => name,
            };
            if !out.contains(&shown) {
                out.push(shown);
            }
        }
        Ok(out)
    }

    fn summary_row(r: &rusqlite::Row) -> rusqlite::Result<Summary> {
        let body: Option<String> = r.get(5)?;
        let snippet: String = body.as_deref().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ").chars().take(140).collect();
        Ok(Summary {
            id: r.get(0)?,
            thread: r.get(1)?,
            from: r.get(2)?,
            from_name: r.get(3)?,
            to: vec![],
            subject: r.get(4)?,
            snippet,
            at: r.get(6)?,
            folder: r.get(7)?,
            read: r.get(8)?,
            starred: r.get(9)?,
            files: r.get(10)?,
            removed: r.get(11)?,
        })
    }

    const SUMMARY: &'static str = "SELECT l.id, l.thread, l.sender, l.sender_name, l.subject, l.body, l.at, b.folder, b.read, b.starred,
            (SELECT COUNT(*) FROM files f WHERE f.letter = l.id), l.removed
         FROM mailbox b JOIN letters l ON l.id = b.letter";

    fn summaries(&self, viewer: &str, sql: &str, p: &[&dyn rusqlite::ToSql]) -> Result<Vec<Summary>> {
        let mut s = self.db.prepare(sql)?;
        let mut out: Vec<Summary> = s.query_map(p, Self::summary_row)?.collect::<std::result::Result<_, _>>()?;
        for x in &mut out {
            x.to = self.to_line(x.id, viewer, &x.from)?;
        }
        Ok(out)
    }

    /// A folder, newest first, [`PAGE`] at a time before `before`; or the
    /// letters of this mailbox matching `q` (§4).
    pub fn list(&self, me: &str, folder: &str, q: Option<&str>, before: Option<i64>) -> Result<Vec<Summary>> {
        let before = before.unwrap_or(i64::MAX);
        if let Some(q) = q.filter(|q| !q.trim().is_empty()) {
            let Some(m) = fts_query(q) else { return Ok(vec![]) };
            let sql = format!("{} JOIN search s ON s.rowid = l.id WHERE b.owner = ?1 AND search MATCH ?2 AND l.id < ?3 AND b.folder <> 'bin' ORDER BY l.id DESC LIMIT {PAGE}", Self::SUMMARY);
            return self.summaries(me, &sql, &[&me, &m, &before]);
        }
        let sql = match folder {
            "inbox" | "sent" | "archive" | "bin" => format!("{} WHERE b.owner = ?1 AND b.folder = ?2 AND l.id < ?3 ORDER BY l.id DESC LIMIT {PAGE}", Self::SUMMARY),
            "starred" => format!("{} WHERE b.owner = ?1 AND b.starred = 1 AND b.folder <> 'bin' AND ?2 = 'starred' AND l.id < ?3 ORDER BY l.id DESC LIMIT {PAGE}", Self::SUMMARY),
            _ => return Err(Error::Invalid("folder is inbox, sent, archive, bin or starred".into())),
        };
        self.summaries(me, &sql, &[&me, &folder, &before])
    }

    fn addressees(&self, letter: i64, kind: &str) -> Result<Vec<Addressee>> {
        let mut s = self.db.prepare("SELECT profile, name, class FROM recipients WHERE letter = ?1 AND kind = ?2 ORDER BY rowid")?;
        let rows: Vec<(String, String, Option<String>)> = s.query_map(params![letter, kind], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<std::result::Result<_, _>>()?;
        let mut out: Vec<Addressee> = vec![];
        for (profile, name, class) in rows {
            match class {
                Some(c) => {
                    if !out.iter().any(|a| a.class.as_deref() == Some(c.as_str())) {
                        out.push(Addressee { profile: None, name: format!("Class {c}"), class: Some(c) });
                    }
                }
                None => out.push(Addressee { profile: Some(profile), class: None, name }),
            }
        }
        Ok(out)
    }

    fn file_list(&self, table: &str, key: &str, id: i64) -> Result<Vec<FileInfo>> {
        let mut s = self.db.prepare(&format!("SELECT n, name, type, size FROM {table} WHERE {key} = ?1 ORDER BY n"))?;
        let v = s.query_map([id], |r| Ok(FileInfo { n: r.get(0)?, name: r.get(1)?, kind: r.get(2)?, size: r.get(3)? }))?.collect::<std::result::Result<_, _>>()?;
        Ok(v)
    }

    /// One letter in `me`'s mailbox, marked read.
    pub fn letter(&self, me: &str, id: i64) -> Result<Letter> {
        let row = self
            .db
            .query_row(
                "SELECT l.thread, l.sender, l.sender_name, l.subject, l.body, l.removed, l.at, l.reply_to, l.forward_of, b.folder, b.starred
                 FROM mailbox b JOIN letters l ON l.id = b.letter WHERE b.owner = ?1 AND b.letter = ?2",
                params![me, id],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, Option<String>>(5)?,
                        r.get::<_, i64>(6)?,
                        r.get::<_, Option<i64>>(7)?,
                        r.get::<_, Option<i64>>(8)?,
                        r.get::<_, String>(9)?,
                        r.get::<_, bool>(10)?,
                    ))
                },
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        let (thread, from, from_name, subject, body, removed, at, reply_to, forward_of, folder, starred) = row;
        if self.db.execute("UPDATE mailbox SET read = 1 WHERE owner = ?1 AND letter = ?2 AND read = 0", params![me, id])? > 0 {
            Self::changed(&self.db, me)?;
        }
        let sql = format!("{} WHERE b.owner = ?1 AND l.thread = ?2 AND l.id <> ?3 AND b.folder <> 'bin' ORDER BY l.id LIMIT 100", Self::SUMMARY);
        let thread_letters = self.summaries(me, &sql, &[&me, &thread, &id])?;
        Ok(Letter {
            id,
            thread,
            to: self.addressees(id, "to")?,
            cc: self.addressees(id, "cc")?,
            bcc: if from == me { self.addressees(id, "bcc")? } else { vec![] },
            from,
            from_name,
            subject,
            body,
            removed,
            at,
            reply_to,
            forward_of,
            files: self.file_list("files", "letter", id)?,
            folder,
            read: true,
            starred,
            thread_letters,
        })
    }

    /// Change `me`'s copy: `read`, `starred`, `folder` (§4).
    pub fn set(&mut self, me: &str, id: i64, v: &Value) -> Result<()> {
        let (folder, origin): (String, String) = self
            .db
            .query_row("SELECT folder, origin FROM mailbox WHERE owner = ?1 AND letter = ?2", params![me, id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?
            .ok_or(Error::NotFound)?;
        let tx = self.db.transaction()?;
        if let Some(r) = v.get("read").and_then(Value::as_bool) {
            tx.execute("UPDATE mailbox SET read = ?3 WHERE owner = ?1 AND letter = ?2", params![me, id, r])?;
        }
        if let Some(s) = v.get("starred").and_then(Value::as_bool) {
            tx.execute("UPDATE mailbox SET starred = ?3 WHERE owner = ?1 AND letter = ?2", params![me, id, s])?;
        }
        if let Some(f) = v.get("folder").and_then(Value::as_str) {
            let to = match f {
                "bin" => "bin",
                "archive" => "archive",
                // back to where it was: a letter I sent goes back to Sent
                "inbox" | "sent" => origin.as_str(),
                _ => return Err(Error::Invalid("folder is inbox, archive or bin".into())),
            };
            if to != folder {
                let binned = (to == "bin").then(now);
                tx.execute("UPDATE mailbox SET folder = ?3, binned_at = ?4 WHERE owner = ?1 AND letter = ?2", params![me, id, to, binned])?;
            }
        }
        Self::changed(&tx, me)?;
        tx.commit()?;
        Ok(())
    }

    /// Delete `me`'s copy for good (from the Bin only).
    pub fn delete_forever(&mut self, me: &str, id: i64) -> Result<()> {
        let folder: String = self.db.query_row("SELECT folder FROM mailbox WHERE owner = ?1 AND letter = ?2", params![me, id], |r| r.get(0)).optional()?.ok_or(Error::NotFound)?;
        if folder != "bin" {
            return Err(Error::Conflict("put it in the Bin first".into()));
        }
        self.db.execute("DELETE FROM mailbox WHERE owner = ?1 AND letter = ?2", params![me, id])?;
        Self::changed(&self.db, me)?;
        self.gc()
    }

    /// An attached file of a letter in `me`'s mailbox: name, type, path.
    pub fn letter_file(&self, me: &str, id: i64, n: i64) -> Result<(String, String, PathBuf)> {
        let (name, kind, sha): (String, String, String) = self
            .db
            .query_row(
                "SELECT f.name, f.type, f.sha FROM files f JOIN mailbox b ON b.letter = f.letter WHERE b.owner = ?1 AND f.letter = ?2 AND f.n = ?3",
                params![me, id, n],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        Ok((name, kind, self.files.join(sha)))
    }

    /// The unread letters in `me`'s Inbox: how many, and the newest `n`.
    pub fn unread(&self, me: &str, n: i64) -> Result<(i64, Vec<Summary>)> {
        let count: i64 = self.db.query_row(
            "SELECT COUNT(*) FROM mailbox b JOIN letters l ON l.id = b.letter WHERE b.owner = ?1 AND b.folder = 'inbox' AND b.read = 0 AND l.removed IS NULL",
            [me],
            |r| r.get(0),
        )?;
        let sql = format!("{} WHERE b.owner = ?1 AND b.folder = 'inbox' AND b.read = 0 AND l.removed IS NULL ORDER BY l.id DESC LIMIT ?2", Self::SUMMARY);
        Ok((count, self.summaries(me, &sql, &[&me, &n])?))
    }

    // --- room ----------------------------------------------------------------

    /// What `me` takes (§5): letters they sent that any mailbox holds, and
    /// their drafts with their files.
    pub fn used(&self, me: &str) -> Result<u64> {
        let sent: i64 = self.db.query_row(
            "SELECT COALESCE(SUM(size), 0) FROM letters l WHERE sender = ?1 AND EXISTS (SELECT 1 FROM mailbox b WHERE b.letter = l.id)",
            [me],
            |r| r.get(0),
        )?;
        let drafts: i64 = self.db.query_row(
            "SELECT COALESCE(SUM(LENGTH(CAST(subject AS BLOB)) + LENGTH(CAST(body AS BLOB))), 0)
               + COALESCE((SELECT SUM(f.size) FROM draft_files f JOIN drafts d ON d.id = f.draft WHERE d.owner = ?1), 0)
             FROM drafts WHERE owner = ?1",
            [me],
            |r| r.get(0),
        )?;
        Ok((sent + drafts).max(0) as u64)
    }

    fn room_for(&self, me: &str, more: u64) -> Result<()> {
        if self.used(me)? + more > self.limit {
            return Err(Error::Full(format!("your letters and drafts would take more than your {} MiB; empty your Sent letters from the Bin, or delete drafts", self.limit >> 20)));
        }
        let (total, free) = disk_room(&self.files);
        if total > 0 && free < reserve(total) + more {
            return Err(Error::Full("the box is nearly full; ask the hub's admin".into()));
        }
        Ok(())
    }

    // --- drafts --------------------------------------------------------------

    fn draft_row(&self, me: &str, id: i64) -> Result<DraftRow> {
        let (a, s, b, r, f, u): (String, String, String, Option<i64>, Option<i64>, i64) = self
            .db
            .query_row(
                "SELECT addressed, subject, body, reply_to, forward_of, updated_at FROM drafts WHERE owner = ?1 AND id = ?2",
                params![me, id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        Ok((serde_json::from_str(&a).unwrap_or(json!({})), s, b, r, f, u))
    }

    fn named(&self, spec: &str) -> Result<Addressee> {
        if let Some(c) = spec.strip_prefix("class:") {
            return Ok(Addressee { profile: None, class: Some(c.to_string()), name: format!("Class {c}") });
        }
        let name = self.person(spec)?.map(|(p, _)| p.name).unwrap_or_else(|| spec.to_string());
        Ok(Addressee { profile: Some(spec.to_string()), class: None, name })
    }

    pub fn draft(&self, me: &str, id: i64) -> Result<Draft> {
        let (a, subject, body, reply_to, forward_of, updated_at) = self.draft_row(me, id)?;
        let list = |k: &str| -> Result<Vec<Addressee>> { specs(&a[k])?.iter().map(|s| self.named(s)).collect() };
        Ok(Draft { id, to: list("to")?, cc: list("cc")?, bcc: list("bcc")?, subject, body, reply_to, forward_of, files: self.file_list("draft_files", "draft", id)?, updated_at })
    }

    pub fn drafts(&self, me: &str) -> Result<Vec<Draft>> {
        let mut s = self.db.prepare("SELECT id FROM drafts WHERE owner = ?1 ORDER BY updated_at DESC")?;
        let ids: Vec<i64> = s.query_map([me], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
        ids.into_iter().map(|id| self.draft(me, id)).collect()
    }

    /// Make (`id` None) or change a draft. A new draft forwarding a letter
    /// in `me`'s mailbox carries its files (§4).
    pub fn save_draft(&mut self, me: &str, id: Option<i64>, v: &Value) -> Result<i64> {
        let to = specs(&v["to"])?;
        let cc = specs(&v["cc"])?;
        let bcc = specs(&v["bcc"])?;
        let all: Vec<&String> = to.iter().chain(&cc).chain(&bcc).collect();
        if all.iter().filter(|s| s.starts_with("class:")).count() > MAX_CLASSES || all.iter().filter(|s| !s.starts_with("class:")).count() > MAX_PEOPLE {
            return Err(Error::Invalid(format!("a letter goes to at most {MAX_PEOPLE} people and {MAX_CLASSES} classes")));
        }
        let subject = clean(v["subject"].as_str().unwrap_or(""));
        let body = clean_body(v["body"].as_str().unwrap_or(""));
        if chars(&subject) > MAX_SUBJECT {
            return Err(Error::Invalid(format!("a subject is at most {MAX_SUBJECT} characters")));
        }
        if chars(&body) > MAX_BODY {
            return Err(Error::Invalid(format!("a letter is at most {MAX_BODY} characters")));
        }
        let addressed = json!({ "to": to, "cc": cc, "bcc": bcc }).to_string();
        let grows = (subject.len() + body.len()) as u64;
        let t = now();
        match id {
            Some(id) => {
                let (_, s0, b0, ..) = self.draft_row(me, id)?;
                let before = (s0.len() + b0.len()) as u64;
                if grows > before {
                    self.room_for(me, grows - before)?;
                }
                self.db.execute(
                    "UPDATE drafts SET addressed = ?3, subject = ?4, body = ?5, updated_at = ?6 WHERE owner = ?1 AND id = ?2",
                    params![me, id, addressed, subject, body, t],
                )?;
                Ok(id)
            }
            None => {
                let n: i64 = self.db.query_row("SELECT COUNT(*) FROM drafts WHERE owner = ?1", [me], |r| r.get(0))?;
                if n >= MAX_DRAFTS {
                    return Err(Error::Conflict(format!("you have {MAX_DRAFTS} drafts; send or delete some first")));
                }
                let mine = |l: Option<i64>| -> Result<Option<i64>> {
                    match l {
                        None => Ok(None),
                        Some(l) => {
                            let held = self.db.query_row("SELECT 1 FROM mailbox WHERE owner = ?1 AND letter = ?2", params![me, l], |_| Ok(())).optional()?.is_some();
                            if held {
                                Ok(Some(l))
                            } else {
                                Err(Error::NotFound)
                            }
                        }
                    }
                };
                let reply_to = mine(v["reply_to"].as_i64())?;
                let forward_of = mine(v["forward_of"].as_i64())?;
                let carried: u64 = match forward_of {
                    Some(f) => self.db.query_row("SELECT COALESCE(SUM(size), 0) FROM files WHERE letter = ?1", [f], |r| r.get::<_, i64>(0))? as u64,
                    None => 0,
                };
                self.room_for(me, grows + carried)?;
                let tx = self.db.transaction()?;
                tx.execute(
                    "INSERT INTO drafts (owner, addressed, subject, body, reply_to, forward_of, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![me, addressed, subject, body, reply_to, forward_of, t],
                )?;
                let id = tx.last_insert_rowid();
                if let Some(f) = forward_of {
                    tx.execute("INSERT INTO draft_files (draft, n, name, type, size, sha) SELECT ?1, n, name, type, size, sha FROM files WHERE letter = ?2", params![id, f])?;
                }
                tx.commit()?;
                Ok(id)
            }
        }
    }

    pub fn delete_draft(&mut self, me: &str, id: i64) -> Result<()> {
        if self.db.execute("DELETE FROM drafts WHERE owner = ?1 AND id = ?2", params![me, id])? == 0 {
            return Err(Error::NotFound);
        }
        self.gc()
    }

    /// Attach a file to a draft (§4): kept once by its SHA-256.
    pub fn add_file(&mut self, me: &str, id: i64, name: &str, sent_type: &str, bytes: &[u8]) -> Result<i64> {
        self.draft_row(me, id)?;
        let name = clean(name).replace(['/', '\\'], "_");
        if name.is_empty() || chars(&name) > MAX_FILE_NAME {
            return Err(Error::Invalid(format!("a file needs a name of at most {MAX_FILE_NAME} characters")));
        }
        let size = bytes.len() as u64;
        if size == 0 {
            return Err(Error::Invalid("that file is empty".into()));
        }
        if size > MAX_FILE {
            return Err(Error::Invalid(format!("a file attached to a letter is at most {} MiB; put bigger ones in Files and share a link", MAX_FILE >> 20)));
        }
        let (count, total): (i64, i64) = self.db.query_row("SELECT COUNT(*), COALESCE(SUM(size), 0) FROM draft_files WHERE draft = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        if count as usize >= MAX_FILES || total as u64 + size > MAX_FILES_TOTAL {
            return Err(Error::Invalid(format!("a letter carries at most {MAX_FILES} files and {} MiB in all", MAX_FILES_TOTAL >> 20)));
        }
        self.room_for(me, size)?;
        let sha = sha_hex(bytes);
        let path = self.files.join(&sha);
        if !path.exists() {
            let tmp = self.files.join(format!(".{sha}.part"));
            std::fs::write(&tmp, bytes)?;
            std::fs::rename(&tmp, &path)?;
        }
        let n: i64 = self.db.query_row("SELECT COALESCE(MAX(n), 0) + 1 FROM draft_files WHERE draft = ?1", [id], |r| r.get(0))?;
        self.db.execute(
            "INSERT INTO draft_files (draft, n, name, type, size, sha) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, n, name, file_type(sent_type, &name), size as i64, sha],
        )?;
        self.db.execute("UPDATE drafts SET updated_at = ?2 WHERE id = ?1", params![id, now()])?;
        Ok(n)
    }

    pub fn draft_file(&self, me: &str, id: i64, n: i64) -> Result<(String, String, PathBuf)> {
        self.draft_row(me, id)?;
        let (name, kind, sha): (String, String, String) = self
            .db
            .query_row("SELECT name, type, sha FROM draft_files WHERE draft = ?1 AND n = ?2", params![id, n], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?
            .ok_or(Error::NotFound)?;
        Ok((name, kind, self.files.join(sha)))
    }

    pub fn remove_file(&mut self, me: &str, id: i64, n: i64) -> Result<()> {
        self.draft_row(me, id)?;
        if self.db.execute("DELETE FROM draft_files WHERE draft = ?1 AND n = ?2", params![id, n])? == 0 {
            return Err(Error::NotFound);
        }
        self.gc()
    }

    // --- sending -------------------------------------------------------------

    /// Send a draft (§2–§4): every addressee checked, classes opened into
    /// their people now, the letter put in every mailbox in one transaction.
    pub fn send(&mut self, me: &Me, id: i64) -> Result<i64> {
        let (a, subject, body, reply_to, forward_of, _) = self.draft_row(&me.profile, id)?;
        let sent_lately: i64 = self.db.query_row("SELECT COUNT(*) FROM letters WHERE sender = ?1 AND at > ?2", params![me.profile, now() - 3600], |r| r.get(0))?;
        if sent_lately >= SENDS_AN_HOUR {
            return Err(Error::Refused(format!("you have sent {SENDS_AN_HOUR} letters in the last hour; wait a while")));
        }
        // who gets it, and as what: To before Cc before Bcc
        let mut to: Vec<(String, String, Option<String>)> = vec![]; // (profile, kind, via class)
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for kind in ["to", "cc", "bcc"] {
            for spec in specs(&a[kind])? {
                if let Some(c) = spec.strip_prefix("class:") {
                    if !me.anyone {
                        return Err(Error::Refused("only a teacher may write to a whole class".into()));
                    }
                    let mut s = self.db.prepare("SELECT profile FROM people WHERE present = 1 AND class = ?1 ORDER BY name COLLATE NOCASE")?;
                    let people: Vec<String> = s.query_map([c], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
                    if people.is_empty() {
                        return Err(Error::Conflict(format!("nobody is in class {c} now")));
                    }
                    for p in people {
                        if p != me.profile && !self.blocked(&me.profile, &p)? && seen.insert(p.clone()) {
                            to.push((p, kind.to_string(), Some(c.to_string())));
                        }
                    }
                } else {
                    if !self.may_address(me, &spec)? {
                        let name = self.person(&spec)?.map(|(p, _)| p.name).unwrap_or_else(|| "that person".into());
                        return Err(Error::Refused(format!("you may not write to {name}")));
                    }
                    if seen.insert(spec.clone()) {
                        to.push((spec, kind.to_string(), None));
                    }
                }
            }
        }
        if !to.iter().any(|(_, k, _)| k == "to") {
            return Err(Error::Invalid("a letter needs someone in To".into()));
        }
        if subject.trim().is_empty() && body.trim().is_empty() {
            return Err(Error::Invalid("a letter needs a subject or some words".into()));
        }
        let files_size: i64 = self.db.query_row("SELECT COALESCE(SUM(size), 0) FROM draft_files WHERE draft = ?1", [id], |r| r.get(0))?;
        let size = (subject.len() + body.len()) as i64 + files_size;
        let thread: Option<i64> = match reply_to {
            Some(r) => self.db.query_row("SELECT thread FROM letters WHERE id = ?1", [r], |r| r.get(0)).optional()?,
            None => None,
        };
        let t = now();
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT INTO letters (thread, sender, sender_name, subject, body, at, reply_to, forward_of, size) VALUES (0, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![me.profile, clean(&me.name), subject, body, t, reply_to, forward_of, size],
        )?;
        let lid = tx.last_insert_rowid();
        tx.execute("UPDATE letters SET thread = ?2 WHERE id = ?1", params![lid, thread.unwrap_or(lid)])?;
        tx.execute("INSERT INTO search (rowid, subject, body, sender) VALUES (?1, ?2, ?3, ?4)", params![lid, subject, body, clean(&me.name)])?;
        tx.execute("INSERT INTO files (letter, n, name, type, size, sha) SELECT ?1, n, name, type, size, sha FROM draft_files WHERE draft = ?2", params![lid, id])?;
        tx.execute("INSERT INTO mailbox (owner, letter, folder, origin, read) VALUES (?1, ?2, 'sent', 'sent', 1)", params![me.profile, lid])?;
        Self::changed(&tx, &me.profile)?;
        for (p, kind, class) in &to {
            let name: String = tx.query_row("SELECT name FROM people WHERE profile = ?1", [p], |r| r.get(0))?;
            tx.execute("INSERT INTO recipients (letter, profile, name, kind, class) VALUES (?1, ?2, ?3, ?4, ?5)", params![lid, p, name, kind, class])?;
            // a letter from someone this person blocked is not delivered (§3)
            let blocked = tx.query_row("SELECT 1 FROM blocks WHERE by = ?1 AND whom = ?2", params![p, me.profile], |_| Ok(())).optional()?.is_some();
            if !blocked {
                tx.execute("INSERT INTO mailbox (owner, letter, folder, origin) VALUES (?1, ?2, 'inbox', 'inbox')", params![p, lid])?;
                Self::changed(&tx, p)?;
            }
        }
        tx.execute("DELETE FROM drafts WHERE id = ?1", [id])?;
        tx.commit()?;
        Ok(lid)
    }

    // --- blocks --------------------------------------------------------------

    pub fn blocks(&self, me: &str) -> Result<Vec<Person>> {
        let mut s = self.db.prepare("SELECT p.profile, p.name, p.class, p.anyone FROM blocks b JOIN people p ON p.profile = b.whom WHERE b.by = ?1 ORDER BY p.name COLLATE NOCASE")?;
        let v = s.query_map([me], |r| Ok(Person { profile: r.get(0)?, name: r.get(1)?, class: r.get(2)?, anyone: r.get(3)? }))?.collect::<std::result::Result<_, _>>()?;
        Ok(v)
    }

    pub fn block(&mut self, me: &str, whom: &str) -> Result<()> {
        if whom == me || self.person(whom)?.is_none() {
            return Err(Error::NotFound);
        }
        self.db.execute("INSERT OR IGNORE INTO blocks (by, whom, at) VALUES (?1, ?2, ?3)", params![me, whom, now()])?;
        Ok(())
    }

    pub fn unblock(&mut self, me: &str, whom: &str) -> Result<()> {
        self.db.execute("DELETE FROM blocks WHERE by = ?1 AND whom = ?2", params![me, whom])?;
        Ok(())
    }

    // --- reports (§6) --------------------------------------------------------

    pub fn report(&mut self, me: &Me, id: i64, reason: &str) -> Result<i64> {
        let sender: String = self
            .db
            .query_row("SELECT l.sender FROM mailbox b JOIN letters l ON l.id = b.letter WHERE b.owner = ?1 AND b.letter = ?2 AND l.removed IS NULL", params![me.profile, id], |r| r.get(0))
            .optional()?
            .ok_or(Error::NotFound)?;
        if sender == me.profile {
            return Err(Error::Invalid("you cannot report your own letter".into()));
        }
        let reason = clean(reason);
        if chars(&reason) > MAX_REASON {
            return Err(Error::Invalid(format!("say why in at most {MAX_REASON} characters")));
        }
        self.db.execute(
            "INSERT INTO reports (letter, reporter, reporter_name, reason, at) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(letter, reporter) DO UPDATE SET reason = ?4, at = ?5, closed_at = NULL, action = NULL, closed_by = NULL",
            params![id, me.profile, clean(&me.name), reason, now()],
        )?;
        Ok(self.db.query_row("SELECT id FROM reports WHERE letter = ?1 AND reporter = ?2", params![id, me.profile], |r| r.get(0))?)
    }

    /// Open reports, for `mail.moderate` over HTTPS: the one letter each.
    pub fn reports(&self) -> Result<Vec<Report>> {
        let mut s = self.db.prepare(
            "SELECT r.id, r.letter, r.reporter_name, r.reason, r.at, l.sender, l.sender_name, l.subject, l.body
             FROM reports r JOIN letters l ON l.id = r.letter WHERE r.closed_at IS NULL ORDER BY r.at",
        )?;
        let mut out: Vec<Report> = s
            .query_map([], |r| {
                Ok(Report {
                    id: r.get(0)?,
                    letter: r.get(1)?,
                    reporter_name: r.get(2)?,
                    reason: r.get(3)?,
                    at: r.get(4)?,
                    from: r.get(5)?,
                    from_name: r.get(6)?,
                    to: vec![],
                    subject: r.get(7)?,
                    body: r.get(8)?,
                    files: vec![],
                })
            })?
            .collect::<std::result::Result<_, _>>()?;
        for r in &mut out {
            r.to = self.to_line(r.letter, "", "-")?;
            r.files = self.file_list("files", "letter", r.letter)?.into_iter().map(|f| f.name).collect();
        }
        Ok(out)
    }

    /// `remove` the letter for everyone (the sender's copy kept, marked) or
    /// `dismiss` the report; recorded (§6).
    pub fn act(&mut self, by: &str, report: i64, action: &str) -> Result<()> {
        let (letter, sender): (i64, String) = self
            .db
            .query_row("SELECT r.letter, l.sender FROM reports r JOIN letters l ON l.id = r.letter WHERE r.id = ?1 AND r.closed_at IS NULL", [report], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?
            .ok_or(Error::NotFound)?;
        let t = now();
        let tx = self.db.transaction()?;
        match action {
            "remove" => {
                let owners: Vec<String> = {
                    let mut s = tx.prepare("SELECT owner FROM mailbox WHERE letter = ?1")?;
                    let v = s.query_map([letter], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
                    v
                };
                tx.execute("UPDATE letters SET body = NULL, removed = 'moderator', size = LENGTH(CAST(subject AS BLOB)) WHERE id = ?1", [letter])?;
                tx.execute("DELETE FROM files WHERE letter = ?1", [letter])?;
                tx.execute("DELETE FROM search WHERE rowid = ?1", [letter])?;
                tx.execute("DELETE FROM mailbox WHERE letter = ?1 AND owner <> ?2", params![letter, sender])?;
                tx.execute("UPDATE reports SET closed_at = ?2, action = 'remove', closed_by = ?3 WHERE letter = ?1 AND closed_at IS NULL", params![letter, t, by])?;
                for o in owners {
                    Self::changed(&tx, &o)?;
                }
            }
            "dismiss" => {
                tx.execute("UPDATE reports SET closed_at = ?2, action = 'dismiss', closed_by = ?3 WHERE id = ?1", params![report, t, by])?;
            }
            _ => return Err(Error::Invalid("action is remove or dismiss".into())),
        }
        tx.execute("INSERT INTO actions (at, by, what, report, letter, whom) VALUES (?1, ?2, ?3, ?4, ?5, ?6)", params![t, by, action, report, letter, sender])?;
        tx.commit()?;
        self.gc()
    }

    /// What moderators did, newest first, with names.
    pub fn actions(&self, n: i64) -> Result<Vec<Value>> {
        let mut s = self.db.prepare(
            "SELECT a.at, COALESCE(p.name, a.by), a.what, COALESCE(q.name, a.whom) FROM actions a
             LEFT JOIN people p ON p.profile = a.by LEFT JOIN people q ON q.profile = a.whom ORDER BY a.id DESC LIMIT ?1",
        )?;
        let v = s
            .query_map([n], |r| Ok(json!({ "at": r.get::<_, i64>(0)?, "by": r.get::<_, String>(1)?, "what": r.get::<_, String>(2)?, "whom": r.get::<_, Option<String>>(3)? })))?
            .collect::<std::result::Result<_, _>>()?;
        Ok(v)
    }

    // --- keeping tidy ----------------------------------------------------------

    /// Empty what has been in a Bin longer than [`BIN_DAYS`] (§4).
    pub fn purge(&mut self, at: i64) -> Result<usize> {
        let owners: Vec<String> = {
            let mut s = self.db.prepare("SELECT DISTINCT owner FROM mailbox WHERE folder = 'bin' AND binned_at < ?1")?;
            let v = s.query_map([at - BIN_DAYS * 86400], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
            v
        };
        let n = self.db.execute("DELETE FROM mailbox WHERE folder = 'bin' AND binned_at < ?1", [at - BIN_DAYS * 86400])?;
        for o in owners {
            Self::changed(&self.db, &o)?;
        }
        if n > 0 {
            self.gc()?;
        }
        Ok(n)
    }

    /// Delete letters no mailbox holds, and files no letter or draft holds.
    pub fn gc(&mut self) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM search WHERE rowid IN (SELECT id FROM letters l WHERE NOT EXISTS (SELECT 1 FROM mailbox b WHERE b.letter = l.id))", [])?;
        tx.execute("DELETE FROM letters WHERE NOT EXISTS (SELECT 1 FROM mailbox b WHERE b.letter = letters.id)", [])?;
        tx.commit()?;
        let held: BTreeSet<String> = {
            let mut s = self.db.prepare("SELECT sha FROM files UNION SELECT sha FROM draft_files")?;
            let v = s.query_map([], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
            v
        };
        for e in std::fs::read_dir(&self.files)?.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.len() == 64 && !held.contains(&name) {
                let _ = std::fs::remove_file(e.path());
            }
        }
        Ok(())
    }

    /// How many files are kept on disk (for the tests' "kept once").
    pub fn kept_files(&self) -> Result<usize> {
        Ok(std::fs::read_dir(&self.files)?.flatten().filter(|e| e.file_name().len() == 64).count())
    }
}
