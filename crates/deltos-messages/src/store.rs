//! Conversations, messages, read places, blocks, mutes and reports, in one
//! SQLite file (`docs/messages.md` §3–§8).
//!
//! The directory `deltd` sends is the truth about who exists (§6); the rules
//! about who may write to whom are here, in one place ([`Store::may_write`]).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// Most characters in a message (§4).
pub const MAX_TEXT: usize = 4000;
/// Most people in a group, its maker included (§3).
pub const MAX_GROUP: usize = 50;
/// Most groups one person is in (§8).
pub const MAX_GROUPS: i64 = 200;
/// Most messages a conversation keeps; the oldest go first (§8).
pub const MAX_MESSAGES: i64 = 200_000;
/// Most characters in a group's name or a report's reason.
pub const MAX_NAME: usize = 80;
pub const MAX_REASON: usize = 500;
/// How many messages before the reported one a report carries (§5).
pub const REPORT_CONTEXT: i64 = 5;
/// A mute lasts 1 hour to 7 days (§5).
pub const MUTE_HOURS: (i64, i64) = (1, 168);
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
    /// Not now (409): a person gone, a conversation read-only.
    Conflict(String),
    /// The directory has not arrived yet (503, "try again in a moment").
    NotReady,
    Db(rusqlite::Error),
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Db(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Who is asking, as `deltd` says (`X-DeltOS-*`).
#[derive(Debug, Clone, Default)]
pub struct Me {
    pub profile: String,
    pub name: String,
    pub class: Option<String>,
    /// Holds `messages.anyone`.
    pub anyone: bool,
    /// Holds `messages.moderate`, over HTTPS with a secure session.
    pub moderate: bool,
}

/// One person in `deltd`'s directory (`docs/messages.md` §2.1).
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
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
    /// Holds `messages.anyone` (a teacher, the admin): anyone may write to them.
    pub anyone: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Message {
    pub id: i64,
    pub conversation: i64,
    pub author: String,
    pub author_name: String,
    /// `None` once removed.
    pub text: Option<String>,
    pub reply_to: Option<i64>,
    pub at: i64,
    pub edited: bool,
    /// `"writer"` or `"moderator"` once removed.
    pub removed: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Member {
    pub profile: String,
    pub name: String,
    /// Still on the hub (in the directory).
    pub present: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Conversation {
    pub id: i64,
    /// `"direct"`, `"group"` or `"class"`.
    pub kind: String,
    /// The group's name, the class, or for a direct one the other person's.
    pub name: String,
    pub class: Option<String>,
    pub maker: Option<String>,
    pub teachers_only: bool,
    /// A direct one whose other person has gone: read only.
    pub read_only: bool,
    pub unread: i64,
    pub last: Option<Message>,
    pub last_at: i64,
    /// This person is muted here until then.
    pub muted_until: Option<i64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Thread {
    pub conversation: Conversation,
    pub members: Vec<Member>,
    pub messages: Vec<Message>,
    /// In a direct conversation only: the newest message the other person has read.
    pub seen_up_to: Option<i64>,
    pub my_read_up_to: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Report {
    pub id: i64,
    pub message: i64,
    pub conversation: i64,
    pub conversation_kind: String,
    pub reporter_name: String,
    pub reason: String,
    pub at: i64,
    /// The reported message and the ones before it, as the reporter saw them.
    pub context: Vec<Value>,
    pub author: String,
    pub author_name: String,
}

pub struct Store {
    db: Connection,
}

fn pair(a: &str, b: &str) -> String {
    if a < b {
        format!("{a}\n{b}")
    } else {
        format!("{b}\n{a}")
    }
}

fn chars(s: &str) -> usize {
    s.chars().count()
}

/// A name as typed: trimmed, no control characters.
fn clean(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect::<String>().trim().to_string()
}

impl Store {
    /// Open (or make) `dir/messages.sqlite`; damaged data is an error, which
    /// the program turns into exit 65 (not restarted).
    pub fn open(dir: &Path) -> Result<Store> {
        std::fs::create_dir_all(dir).map_err(|e| Error::Invalid(e.to_string()))?;
        let db = Connection::open(dir.join("messages.sqlite"))?;
        Self::with(db)
    }

    pub fn in_memory() -> Result<Store> {
        Self::with(Connection::open_in_memory()?)
    }

    fn with(db: Connection) -> Result<Store> {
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
               profile TEXT PRIMARY KEY,
               name TEXT NOT NULL,
               class TEXT,
               anyone INTEGER NOT NULL DEFAULT 0,
               present INTEGER NOT NULL DEFAULT 1,
               seen_at INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE IF NOT EXISTS conversations (
               id INTEGER PRIMARY KEY,
               kind TEXT NOT NULL,
               name TEXT,
               class TEXT UNIQUE,
               pair TEXT UNIQUE,
               maker TEXT,
               teachers_only INTEGER NOT NULL DEFAULT 0,
               created_at INTEGER NOT NULL,
               last_at INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS members (
               conv INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
               profile TEXT NOT NULL,
               joined_at INTEGER NOT NULL,
               read_up_to INTEGER NOT NULL DEFAULT 0,
               muted_until INTEGER,
               PRIMARY KEY (conv, profile));
             CREATE INDEX IF NOT EXISTS members_of ON members(profile);
             CREATE TABLE IF NOT EXISTS messages (
               id INTEGER PRIMARY KEY AUTOINCREMENT,
               conv INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
               author TEXT NOT NULL,
               text TEXT,
               reply_to INTEGER,
               at INTEGER NOT NULL,
               edited_at INTEGER,
               removed TEXT);
             CREATE INDEX IF NOT EXISTS messages_in ON messages(conv, id);
             CREATE TABLE IF NOT EXISTS blocks (
               by TEXT NOT NULL, whom TEXT NOT NULL, at INTEGER NOT NULL,
               PRIMARY KEY (by, whom));
             CREATE TABLE IF NOT EXISTS reports (
               id INTEGER PRIMARY KEY,
               message INTEGER NOT NULL,
               conv INTEGER NOT NULL,
               reporter TEXT NOT NULL,
               reason TEXT NOT NULL,
               at INTEGER NOT NULL,
               closed_at INTEGER,
               action TEXT,
               closed_by TEXT,
               UNIQUE (message, reporter));
             CREATE TABLE IF NOT EXISTS report_context (
               report INTEGER NOT NULL REFERENCES reports(id) ON DELETE CASCADE,
               message INTEGER NOT NULL,
               author TEXT NOT NULL,
               text TEXT,
               at INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS report_context_of ON report_context(message);
             CREATE TABLE IF NOT EXISTS actions (
               id INTEGER PRIMARY KEY,
               at INTEGER NOT NULL,
               by TEXT NOT NULL,
               what TEXT NOT NULL,
               report INTEGER,
               message INTEGER,
               whom TEXT,
               hours INTEGER);
             CREATE TABLE IF NOT EXISTS changes (
               seq INTEGER PRIMARY KEY AUTOINCREMENT,
               conv INTEGER NOT NULL,
               profile TEXT,
               at INTEGER NOT NULL);",
        )?;
        let v: Option<String> = db.query_row("SELECT v FROM meta WHERE k='schema'", [], |r| r.get(0)).optional()?;
        match v.as_deref().map(str::parse::<i64>) {
            None => {
                db.execute("INSERT INTO meta (k, v) VALUES ('schema', ?1)", [SCHEMA.to_string()])?;
            }
            Some(Ok(SCHEMA)) => {}
            Some(_) => return Err(Error::Invalid(format!("made by a newer Messages (schema {})", v.unwrap_or_default()))),
        }
        Ok(Store { db })
    }

    // --- the directory -----------------------------------------------------

    /// The digest of the directory last taken in, `""` before the first.
    pub fn directory_digest(&self) -> Result<String> {
        Ok(self.db.query_row("SELECT v FROM meta WHERE k='directory'", [], |r| r.get(0)).optional()?.unwrap_or_default())
    }

    pub fn directory_ready(&self) -> Result<bool> {
        Ok(!self.directory_digest()?.is_empty())
    }

    /// Take in the directory (`docs/messages.md` §2.1, §6): everyone in it is
    /// here; everyone not in it has gone. Class conversations follow it.
    pub fn take_directory(&mut self, bytes: &[u8], use_perm: &str, anyone_perm: &str) -> Result<()> {
        let d: Directory = serde_json::from_slice(bytes).map_err(|e| Error::Invalid(format!("not a directory: {e}")))?;
        let digest: String = Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
        let t = now();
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
        // the gone: out of every group and class conversation, their blocks
        // and the blocks of them gone; a direct conversation stays, read only
        let gone: Vec<String> = {
            let mut s = tx.prepare("SELECT profile FROM people WHERE present = 1")?;
            let all: Vec<String> = s.query_map([], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
            all.into_iter().filter(|p| !listed.contains_key(p)).collect()
        };
        for p in &gone {
            tx.execute("UPDATE people SET present = 0 WHERE profile = ?1", [p])?;
            let convs: Vec<i64> = {
                let mut s = tx.prepare("SELECT m.conv FROM members m JOIN conversations c ON c.id = m.conv WHERE m.profile = ?1 AND c.kind <> 'direct'")?;
                let v = s.query_map([p], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
                v
            };
            for c in convs {
                tx.execute("DELETE FROM members WHERE conv = ?1 AND profile = ?2", params![c, p])?;
                Self::changed(&tx, c, None)?;
            }
            tx.execute("DELETE FROM blocks WHERE by = ?1 OR whom = ?1", [p])?;
            // a direct conversation's other person sees it turn read only
            let directs: Vec<i64> = {
                let mut s = tx.prepare("SELECT m.conv FROM members m JOIN conversations c ON c.id = m.conv WHERE m.profile = ?1 AND c.kind = 'direct'")?;
                let v = s.query_map([p], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
                v
            };
            for c in directs {
                Self::changed(&tx, c, None)?;
            }
        }
        // a class conversation for each class with people here; its members that class's people
        let classes: BTreeMap<String, BTreeSet<String>> = listed.values().fold(BTreeMap::new(), |mut m, p| {
            if let Some(c) = p.class.as_deref().map(clean).filter(|c| !c.is_empty()) {
                m.entry(c).or_default().insert(p.profile.clone());
            }
            m
        });
        for (class, people) in &classes {
            let id: i64 = match tx.query_row("SELECT id FROM conversations WHERE kind='class' AND class=?1", [class], |r| r.get(0)).optional()? {
                Some(id) => id,
                None => {
                    tx.execute("INSERT INTO conversations (kind, name, class, created_at, last_at) VALUES ('class', ?1, ?1, ?2, ?2)", params![class, t])?;
                    tx.last_insert_rowid()
                }
            };
            let now_in: BTreeSet<String> = {
                let mut s = tx.prepare("SELECT profile FROM members WHERE conv = ?1")?;
                let v = s.query_map([id], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
                v
            };
            for p in people.difference(&now_in) {
                tx.execute("INSERT INTO members (conv, profile, joined_at) VALUES (?1, ?2, ?3)", params![id, p, t])?;
                Self::changed(&tx, id, Some(p))?;
            }
            for p in now_in.difference(people) {
                tx.execute("DELETE FROM members WHERE conv = ?1 AND profile = ?2", params![id, p])?;
                Self::changed(&tx, id, Some(p))?;
            }
        }
        // a class nobody is in any more: its conversation is emptied, kept for its messages
        let empty: Vec<(i64, String)> = {
            let mut s = tx.prepare("SELECT id, class FROM conversations WHERE kind='class'")?;
            let v: Vec<(i64, String)> = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<std::result::Result<_, _>>()?;
            v.into_iter().filter(|(_, c)| !classes.contains_key(c)).collect()
        };
        for (id, _) in empty {
            let n = tx.execute("DELETE FROM members WHERE conv = ?1", [id])?;
            if n > 0 {
                Self::changed(&tx, id, None)?;
            }
        }
        tx.execute("INSERT INTO meta (k, v) VALUES ('directory', ?1) ON CONFLICT(k) DO UPDATE SET v=?1", [digest])?;
        tx.commit()?;
        Ok(())
    }

    /// Note who asked: their name and class as `deltd` says now. `deltd`
    /// let them through, so they are on the hub.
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

    fn blocked_between(&self, a: &str, b: &str) -> Result<bool> {
        Ok(self.db.query_row("SELECT count(*) FROM blocks WHERE (by=?1 AND whom=?2) OR (by=?2 AND whom=?1)", params![a, b], |r| r.get::<_, i64>(0))? > 0)
    }

    /// Whether `me` may start a conversation with `other` (§3): they are on
    /// the hub, neither has blocked the other, and either `me` may write to
    /// anyone, or `other` may be written to by anyone, or they share a class.
    pub fn may_write(&self, me: &Me, other: &str) -> Result<bool> {
        if other == me.profile {
            return Ok(false);
        }
        let Some((p, present)) = self.person(other)? else { return Ok(false) };
        if !present || self.blocked_between(&me.profile, other)? {
            return Ok(false);
        }
        let same_class = me.class.is_some() && me.class.as_deref().map(clean) == p.class;
        Ok(me.anyone || p.anyone || same_class)
    }

    /// The people `me` may start a conversation with, by name.
    pub fn people(&self, me: &Me, q: &str) -> Result<Vec<Person>> {
        let q = q.trim().to_lowercase();
        let mut s = self.db.prepare("SELECT profile FROM people WHERE present = 1 AND profile <> ?1 ORDER BY name COLLATE NOCASE")?;
        let ids: Vec<String> = s.query_map([&me.profile], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
        let mut out = vec![];
        for id in ids {
            if !self.may_write(me, &id)? {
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
        Ok(out)
    }

    // --- changes, for GET /api/events ----------------------------------------

    /// A change in a conversation: for its members (`profile` None), or for
    /// one person (someone added or taken out).
    fn changed(db: &Connection, conv: i64, profile: Option<&str>) -> Result<i64> {
        db.execute("INSERT INTO changes (conv, profile, at) VALUES (?1, ?2, ?3)", params![conv, profile, now()])?;
        let seq = db.last_insert_rowid();
        if seq % 1000 == 0 {
            db.execute("DELETE FROM changes WHERE seq <= ?1", [seq - KEEP_CHANGES])?;
        }
        Ok(seq)
    }

    pub fn latest(&self) -> Result<i64> {
        Ok(self.db.query_row("SELECT coalesce(max(seq), 0) FROM changes", [], |r| r.get(0))?)
    }

    /// The conversations changed for `me` after `after`, and the newest change.
    pub fn changes(&self, me: &str, after: i64) -> Result<(i64, Vec<i64>)> {
        let latest = self.latest()?;
        let mut s = self.db.prepare(
            "SELECT DISTINCT conv FROM changes WHERE seq > ?1 AND
               ((profile IS NULL AND conv IN (SELECT conv FROM members WHERE profile = ?2)) OR profile = ?2)
             ORDER BY conv",
        )?;
        let convs = s.query_map(params![after, me], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
        Ok((latest, convs))
    }

    // --- conversations ---------------------------------------------------------

    fn is_member(&self, conv: i64, me: &str) -> Result<bool> {
        Ok(self.db.query_row("SELECT count(*) FROM members WHERE conv=?1 AND profile=?2", params![conv, me], |r| r.get::<_, i64>(0))? > 0)
    }

    /// Start a conversation (§3): one other person is a direct one (the same
    /// one again if it exists); more, or a name, make a group.
    pub fn start(&mut self, me: &Me, with: &[String], name: Option<&str>) -> Result<i64> {
        if !self.directory_ready()? {
            return Err(Error::NotReady);
        }
        let with: BTreeSet<String> = with.iter().filter(|w| **w != me.profile).cloned().collect();
        if with.is_empty() {
            return Err(Error::Invalid("name at least one other person".into()));
        }
        for w in &with {
            if !self.may_write(me, w)? {
                return Err(Error::Refused("you cannot write to one of those people".into()));
            }
        }
        let t = now();
        let name = name.map(clean).filter(|n| !n.is_empty());
        if with.len() == 1 && name.is_none() {
            let other = with.iter().next().expect("one");
            let key = pair(&me.profile, other);
            if let Some(id) = self.db.query_row("SELECT id FROM conversations WHERE pair = ?1", [&key], |r| r.get(0)).optional()? {
                return Ok(id);
            }
            let tx = self.db.transaction()?;
            tx.execute("INSERT INTO conversations (kind, pair, created_at, last_at) VALUES ('direct', ?1, ?2, ?2)", params![key, t])?;
            let id = tx.last_insert_rowid();
            for p in [me.profile.as_str(), other.as_str()] {
                tx.execute("INSERT INTO members (conv, profile, joined_at) VALUES (?1, ?2, ?3)", params![id, p, t])?;
            }
            Self::changed(&tx, id, None)?;
            tx.commit()?;
            return Ok(id);
        }
        let name = name.ok_or_else(|| Error::Invalid("a group needs a name".into()))?;
        if chars(&name) > MAX_NAME {
            return Err(Error::Invalid(format!("a group's name is at most {MAX_NAME} characters")));
        }
        if with.len() + 1 > MAX_GROUP {
            return Err(Error::Invalid(format!("a group has at most {MAX_GROUP} people")));
        }
        if self.groups_of(&me.profile)? >= MAX_GROUPS {
            return Err(Error::Refused(format!("you are in {MAX_GROUPS} groups already; leave one first")));
        }
        let tx = self.db.transaction()?;
        tx.execute("INSERT INTO conversations (kind, name, maker, created_at, last_at) VALUES ('group', ?1, ?2, ?3, ?3)", params![name, me.profile, t])?;
        let id = tx.last_insert_rowid();
        tx.execute("INSERT INTO members (conv, profile, joined_at) VALUES (?1, ?2, ?3)", params![id, me.profile, t])?;
        for p in &with {
            tx.execute("INSERT INTO members (conv, profile, joined_at) VALUES (?1, ?2, ?3)", params![id, p, t])?;
        }
        Self::changed(&tx, id, None)?;
        tx.commit()?;
        Ok(id)
    }

    fn groups_of(&self, me: &str) -> Result<i64> {
        Ok(self.db.query_row(
            "SELECT count(*) FROM members m JOIN conversations c ON c.id = m.conv WHERE m.profile = ?1 AND c.kind = 'group'",
            [me],
            |r| r.get(0),
        )?)
    }

    /// The conversation as `me` sees it (`NotFound` unless a member).
    fn conversation(&self, me: &str, conv: i64) -> Result<Conversation> {
        let row = self
            .db
            .query_row(
                "SELECT c.kind, c.name, c.class, c.maker, c.teachers_only, c.last_at, m.read_up_to, m.muted_until
                 FROM conversations c JOIN members m ON m.conv = c.id AND m.profile = ?2 WHERE c.id = ?1",
                params![conv, me],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, bool>(4)?,
                        r.get::<_, i64>(5)?,
                        r.get::<_, i64>(6)?,
                        r.get::<_, Option<i64>>(7)?,
                    ))
                },
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        let (kind, name, class, maker, teachers_only, last_at, read_up_to, muted_until) = row;
        let mut read_only = false;
        let name = if kind == "direct" {
            let other: Option<(String, bool)> = self
                .db
                .query_row(
                    "SELECT p.name, p.present FROM members m JOIN people p ON p.profile = m.profile WHERE m.conv = ?1 AND m.profile <> ?2",
                    params![conv, me],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            match other {
                Some((n, present)) => {
                    read_only = !present;
                    n
                }
                None => {
                    read_only = true;
                    String::new()
                }
            }
        } else {
            name.unwrap_or_default()
        };
        let unread: i64 = self.db.query_row(
            "SELECT count(*) FROM messages WHERE conv = ?1 AND id > ?2 AND author <> ?3 AND removed IS NULL
               AND author NOT IN (SELECT whom FROM blocks WHERE by = ?3)",
            params![conv, read_up_to, me],
            |r| r.get(0),
        )?;
        let last = self.messages(me, conv, None, 1)?.pop();
        Ok(Conversation {
            id: conv,
            kind,
            name,
            class,
            maker,
            teachers_only,
            read_only,
            unread,
            last,
            last_at,
            muted_until: muted_until.filter(|m| *m > now()),
        })
    }

    /// `me`'s conversations, the most recently active first.
    pub fn conversations(&self, me: &str) -> Result<Vec<Conversation>> {
        let mut s = self.db.prepare("SELECT c.id FROM conversations c JOIN members m ON m.conv = c.id AND m.profile = ?1 ORDER BY c.last_at DESC, c.id DESC")?;
        let ids: Vec<i64> = s.query_map([me], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
        ids.into_iter().map(|id| self.conversation(me, id)).collect()
    }

    fn message_of(r: &rusqlite::Row) -> rusqlite::Result<Message> {
        Ok(Message {
            id: r.get(0)?,
            conversation: r.get(1)?,
            author: r.get(2)?,
            author_name: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
            text: r.get(4)?,
            reply_to: r.get(5)?,
            at: r.get(6)?,
            edited: r.get::<_, Option<i64>>(7)?.is_some(),
            removed: r.get(8)?,
        })
    }

    /// Up to `limit` messages before `before`, oldest first; what someone
    /// `me` blocked writes is not shown to `me` (§3).
    fn messages(&self, me: &str, conv: i64, before: Option<i64>, limit: i64) -> Result<Vec<Message>> {
        let mut s = self.db.prepare(
            "SELECT m.id, m.conv, m.author, p.name, m.text, m.reply_to, m.at, m.edited_at, m.removed
             FROM messages m LEFT JOIN people p ON p.profile = m.author
             WHERE m.conv = ?1 AND m.id < ?2 AND m.author NOT IN (SELECT whom FROM blocks WHERE by = ?3)
             ORDER BY m.id DESC LIMIT ?4",
        )?;
        let mut v: Vec<Message> = s.query_map(params![conv, before.unwrap_or(i64::MAX), me, limit], Self::message_of)?.collect::<std::result::Result<_, _>>()?;
        v.reverse();
        Ok(v)
    }

    /// A conversation with its members and messages (newest `limit`, before `before`).
    pub fn thread(&self, me: &str, conv: i64, before: Option<i64>, limit: i64) -> Result<Thread> {
        let conversation = self.conversation(me, conv)?;
        let mut s = self.db.prepare(
            "SELECT m.profile, coalesce(p.name, ''), coalesce(p.present, 0), m.read_up_to FROM members m LEFT JOIN people p ON p.profile = m.profile
             WHERE m.conv = ?1 ORDER BY p.name COLLATE NOCASE",
        )?;
        let rows: Vec<(Member, i64)> = s
            .query_map([conv], |r| Ok((Member { profile: r.get(0)?, name: r.get(1)?, present: r.get(2)? }, r.get(3)?)))?
            .collect::<std::result::Result<_, _>>()?;
        let my_read_up_to = rows.iter().find(|(m, _)| m.profile == me).map(|(_, r)| *r).unwrap_or(0);
        let seen_up_to = (conversation.kind == "direct").then(|| rows.iter().find(|(m, _)| m.profile != me).map(|(_, r)| *r)).flatten();
        let messages = self.messages(me, conv, before, limit.clamp(1, 200))?;
        Ok(Thread { conversation, members: rows.into_iter().map(|(m, _)| m).collect(), messages, seen_up_to, my_read_up_to })
    }

    /// Rename, add or take out people (the group's maker), or set a class
    /// conversation to teachers only (a moderator).
    pub fn change(&mut self, me: &Me, conv: i64, v: &Value) -> Result<()> {
        let c = self.conversation(&me.profile, conv)?;
        let t = now();
        if let Some(only) = v.get("teachers_only") {
            let only = only.as_bool().ok_or_else(|| Error::Invalid("teachers_only is true or false".into()))?;
            if c.kind != "class" {
                return Err(Error::Invalid("only a class conversation can be for teachers only".into()));
            }
            if !me.moderate {
                return Err(Error::Refused("only a moderator over a secure connection may do this".into()));
            }
            self.db.execute("UPDATE conversations SET teachers_only = ?1 WHERE id = ?2", params![only, conv])?;
            self.log(&me.profile, if only { "teachers_only" } else { "everyone_writes" }, None, None, None, None)?;
            Self::changed(&self.db, conv, None)?;
        }
        let renames = v.get("name").is_some();
        let adds: Vec<String> = v.get("add").and_then(|a| a.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
        let removes: Vec<String> = v.get("remove").and_then(|a| a.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
        if !renames && adds.is_empty() && removes.is_empty() {
            return Ok(());
        }
        if c.kind != "group" {
            return Err(Error::Invalid("only a group can be renamed or have people added or taken out".into()));
        }
        if c.maker.as_deref() != Some(me.profile.as_str()) {
            return Err(Error::Refused("only the person who made this group may change it".into()));
        }
        let tx = self.db.transaction()?;
        if renames {
            let name = clean(v["name"].as_str().unwrap_or(""));
            if name.is_empty() || chars(&name) > MAX_NAME {
                return Err(Error::Invalid(format!("a group's name is 1 to {MAX_NAME} characters")));
            }
            tx.execute("UPDATE conversations SET name = ?1 WHERE id = ?2", params![name, conv])?;
        }
        for p in &removes {
            if *p != me.profile && tx.execute("DELETE FROM members WHERE conv = ?1 AND profile = ?2", params![conv, p])? > 0 {
                Self::changed(&tx, conv, Some(p))?;
            }
        }
        let n: i64 = tx.query_row("SELECT count(*) FROM members WHERE conv = ?1", [conv], |r| r.get(0))?;
        let mut added = 0;
        for p in &adds {
            let already = tx.query_row("SELECT count(*) FROM members WHERE conv=?1 AND profile=?2", params![conv, p], |r| r.get::<_, i64>(0))? > 0;
            if already {
                continue;
            }
            // the same rules as starting one, said before anything changes
            let ok = {
                let Some((other, present)) = tx
                    .query_row("SELECT profile, name, class, anyone, present FROM people WHERE profile = ?1", [p], |r| {
                        Ok((Person { profile: r.get(0)?, name: r.get(1)?, class: r.get(2)?, anyone: r.get(3)? }, r.get::<_, bool>(4)?))
                    })
                    .optional()?
                else {
                    return Err(Error::Refused("you cannot add one of those people".into()));
                };
                let blocked = tx.query_row("SELECT count(*) FROM blocks WHERE (by=?1 AND whom=?2) OR (by=?2 AND whom=?1)", params![me.profile, p], |r| r.get::<_, i64>(0))? > 0;
                let same_class = me.class.is_some() && me.class.as_deref().map(clean) == other.class;
                present && !blocked && *p != me.profile && (me.anyone || other.anyone || same_class)
            };
            if !ok {
                return Err(Error::Refused("you cannot add one of those people".into()));
            }
            if n + added + 1 > MAX_GROUP as i64 {
                return Err(Error::Invalid(format!("a group has at most {MAX_GROUP} people")));
            }
            tx.execute("INSERT INTO members (conv, profile, joined_at) VALUES (?1, ?2, ?3)", params![conv, p, t])?;
            Self::changed(&tx, conv, Some(p))?;
            added += 1;
        }
        Self::changed(&tx, conv, None)?;
        tx.commit()?;
        Ok(())
    }

    /// Leave a group (anyone; a maker who leaves hands it to nobody: it
    /// keeps going without changes to who is in it).
    pub fn leave(&mut self, me: &str, conv: i64) -> Result<()> {
        let c = self.conversation(me, conv)?;
        if c.kind != "group" {
            return Err(Error::Invalid("only a group can be left".into()));
        }
        self.db.execute("DELETE FROM members WHERE conv = ?1 AND profile = ?2", params![conv, me])?;
        if c.maker.as_deref() == Some(me) {
            self.db.execute("UPDATE conversations SET maker = NULL WHERE id = ?1", [conv])?;
        }
        Self::changed(&self.db, conv, None)?;
        Self::changed(&self.db, conv, Some(me))?;
        Ok(())
    }

    // --- messages --------------------------------------------------------------

    fn check_text(text: &str) -> Result<String> {
        let t = text.trim_end().to_string();
        if t.trim().is_empty() {
            return Err(Error::Invalid("a message needs some words".into()));
        }
        if chars(&t) > MAX_TEXT {
            return Err(Error::Invalid(format!("a message is at most {MAX_TEXT} characters")));
        }
        Ok(t)
    }

    /// Write in a conversation (§3, §4).
    pub fn post(&mut self, me: &Me, conv: i64, text: &str, reply_to: Option<i64>) -> Result<Message> {
        let c = self.conversation(&me.profile, conv)?;
        let text = Self::check_text(text)?;
        if c.read_only {
            return Err(Error::Conflict("this person is no longer on the hub".into()));
        }
        if c.kind == "direct" {
            let other: String = self.db.query_row("SELECT profile FROM members WHERE conv=?1 AND profile<>?2", params![conv, me.profile], |r| r.get(0))?;
            if self.blocked_between(&me.profile, &other)? {
                return Err(Error::Refused("you cannot write to this person".into()));
            }
        }
        if c.kind == "class" && c.teachers_only && !(me.anyone || me.moderate) {
            return Err(Error::Refused("only teachers write here".into()));
        }
        if c.kind != "direct" && c.muted_until.is_some() {
            return Err(Error::Refused("a moderator has paused your messages here for a while".into()));
        }
        if let Some(r) = reply_to {
            let same = self.db.query_row("SELECT count(*) FROM messages WHERE id=?1 AND conv=?2", params![r, conv], |x| x.get::<_, i64>(0))? > 0;
            if !same {
                return Err(Error::Invalid("the message answered is not in this conversation".into()));
            }
        }
        let t = now();
        let tx = self.db.transaction()?;
        tx.execute("INSERT INTO messages (conv, author, text, reply_to, at) VALUES (?1, ?2, ?3, ?4, ?5)", params![conv, me.profile, text, reply_to, t])?;
        let id = tx.last_insert_rowid();
        tx.execute("UPDATE conversations SET last_at = ?1 WHERE id = ?2", params![t, conv])?;
        // their own message is read by them
        tx.execute("UPDATE members SET read_up_to = ?1 WHERE conv = ?2 AND profile = ?3", params![id, conv, me.profile])?;
        // the oldest go first past the bound
        tx.execute(
            "DELETE FROM messages WHERE conv = ?1 AND id <= (SELECT id FROM messages WHERE conv = ?1 ORDER BY id DESC LIMIT 1 OFFSET ?2)",
            params![conv, MAX_MESSAGES],
        )?;
        Self::changed(&tx, conv, None)?;
        tx.commit()?;
        Ok(Message { id, conversation: conv, author: me.profile.clone(), author_name: clean(&me.name), text: Some(text), reply_to, at: t, edited: false, removed: None })
    }

    fn own_message(&self, me: &str, id: i64) -> Result<(i64, Option<String>)> {
        let (conv, author, removed): (i64, String, Option<String>) = self
            .db
            .query_row("SELECT conv, author, removed FROM messages WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?
            .ok_or(Error::NotFound)?;
        if !self.is_member(conv, me)? {
            return Err(Error::NotFound);
        }
        if author != me {
            return Err(Error::Refused("only its writer may change a message".into()));
        }
        Ok((conv, removed))
    }

    /// Change one's own message (shown as changed).
    pub fn edit(&mut self, me: &str, id: i64, text: &str) -> Result<()> {
        let (conv, removed) = self.own_message(me, id)?;
        if removed.is_some() {
            return Err(Error::Conflict("this message was removed".into()));
        }
        let text = Self::check_text(text)?;
        self.db.execute("UPDATE messages SET text = ?1, edited_at = ?2 WHERE id = ?3", params![text, now(), id])?;
        Self::changed(&self.db, conv, None)?;
        Ok(())
    }

    /// Remove a message: its words gone from the box, reports' copies included.
    fn wipe(&self, id: i64, by: &str) -> Result<()> {
        self.db.execute("UPDATE messages SET text = NULL, removed = ?1 WHERE id = ?2", params![by, id])?;
        self.db.execute("UPDATE report_context SET text = NULL WHERE message = ?1", [id])?;
        Ok(())
    }

    /// Remove one's own message.
    pub fn remove(&mut self, me: &str, id: i64) -> Result<()> {
        let (conv, removed) = self.own_message(me, id)?;
        if removed.is_none() {
            self.wipe(id, "writer")?;
            Self::changed(&self.db, conv, None)?;
        }
        Ok(())
    }

    /// Move `me`'s read place forward (never back).
    pub fn read(&mut self, me: &str, conv: i64, up_to: i64) -> Result<()> {
        if !self.is_member(conv, me)? {
            return Err(Error::NotFound);
        }
        let n = self.db.execute("UPDATE members SET read_up_to = ?1 WHERE conv = ?2 AND profile = ?3 AND read_up_to < ?1", params![up_to, conv, me])?;
        if n > 0 {
            // the other person of a direct one sees "seen"; everyone else, only themselves
            let kind: String = self.db.query_row("SELECT kind FROM conversations WHERE id = ?1", [conv], |r| r.get(0))?;
            if kind == "direct" {
                Self::changed(&self.db, conv, None)?;
            } else {
                Self::changed(&self.db, conv, Some(me))?;
            }
        }
        Ok(())
    }

    /// Everything unread for `me`, and the newest few unread messages, for
    /// the box's bell (§2.3).
    pub fn unread(&self, me: &str, newest: usize) -> Result<(i64, Vec<(Conversation, Message)>)> {
        let mut total = 0;
        let mut items = vec![];
        for c in self.conversations(me)? {
            total += c.unread;
            if c.unread > 0 {
                if let Some(m) = c.last.clone() {
                    items.push((c, m));
                }
            }
        }
        items.sort_by_key(|x| std::cmp::Reverse(x.1.id));
        items.truncate(newest);
        Ok((total, items))
    }

    // --- blocks ---------------------------------------------------------------

    pub fn blocks(&self, me: &str) -> Result<Vec<Person>> {
        let mut s = self.db.prepare(
            "SELECT p.profile, p.name, p.class, p.anyone FROM blocks b JOIN people p ON p.profile = b.whom WHERE b.by = ?1 ORDER BY p.name COLLATE NOCASE",
        )?;
        let v = s.query_map([me], |r| Ok(Person { profile: r.get(0)?, name: r.get(1)?, class: r.get(2)?, anyone: r.get(3)? }))?.collect::<std::result::Result<_, _>>()?;
        Ok(v)
    }

    pub fn block(&mut self, me: &str, whom: &str) -> Result<()> {
        if whom == me || self.person(whom)?.is_none() {
            return Err(Error::NotFound);
        }
        self.db.execute("INSERT OR IGNORE INTO blocks (by, whom, at) VALUES (?1, ?2, ?3)", params![me, whom, now()])?;
        self.touch_shared(me, whom)?;
        Ok(())
    }

    pub fn unblock(&mut self, me: &str, whom: &str) -> Result<()> {
        if self.db.execute("DELETE FROM blocks WHERE by = ?1 AND whom = ?2", params![me, whom])? > 0 {
            self.touch_shared(me, whom)?;
        }
        Ok(())
    }

    /// The conversations two people share have changed for `me`.
    fn touch_shared(&self, me: &str, other: &str) -> Result<()> {
        let mut s = self.db.prepare("SELECT a.conv FROM members a JOIN members b ON a.conv = b.conv WHERE a.profile = ?1 AND b.profile = ?2")?;
        let convs: Vec<i64> = s.query_map(params![me, other], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
        for c in convs {
            Self::changed(&self.db, c, Some(me))?;
        }
        Ok(())
    }

    // --- reports and moderation (§5) -------------------------------------------

    /// Report a message `me` can see: it and the five before it (as `me` sees
    /// them) go with the report.
    pub fn report(&mut self, me: &str, message: i64, reason: &str) -> Result<i64> {
        let (conv, author): (i64, String) = self
            .db
            .query_row("SELECT conv, author FROM messages WHERE id = ?1 AND removed IS NULL", [message], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?
            .ok_or(Error::NotFound)?;
        if !self.is_member(conv, me)? {
            return Err(Error::NotFound);
        }
        if author == me {
            return Err(Error::Invalid("you cannot report your own message".into()));
        }
        let reason = clean(reason);
        if chars(&reason) > MAX_REASON {
            return Err(Error::Invalid(format!("a reason is at most {MAX_REASON} characters")));
        }
        let mut seen = self.messages(me, conv, Some(message + 1), REPORT_CONTEXT + 1)?;
        seen.retain(|m| m.removed.is_none());
        let tx = self.db.transaction()?;
        let n = tx.execute(
            "INSERT OR IGNORE INTO reports (message, conv, reporter, reason, at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![message, conv, me, reason, now()],
        )?;
        if n == 0 {
            return Err(Error::Conflict("you have reported this message already".into()));
        }
        let id = tx.last_insert_rowid();
        for m in &seen {
            tx.execute("INSERT INTO report_context (report, message, author, text, at) VALUES (?1, ?2, ?3, ?4, ?5)", params![id, m.id, m.author, m.text, m.at])?;
        }
        tx.commit()?;
        Ok(id)
    }

    /// Open reports, oldest first, for a moderator.
    pub fn reports(&self) -> Result<Vec<Report>> {
        let mut s = self.db.prepare(
            "SELECT r.id, r.message, r.conv, c.kind, coalesce(p.name, ''), r.reason, r.at, m.author, coalesce(a.name, '')
             FROM reports r JOIN conversations c ON c.id = r.conv LEFT JOIN people p ON p.profile = r.reporter
             JOIN messages m ON m.id = r.message LEFT JOIN people a ON a.profile = m.author
             WHERE r.closed_at IS NULL ORDER BY r.id",
        )?;
        let rows: Vec<Report> = s
            .query_map([], |r| {
                Ok(Report {
                    id: r.get(0)?,
                    message: r.get(1)?,
                    conversation: r.get(2)?,
                    conversation_kind: r.get(3)?,
                    reporter_name: r.get(4)?,
                    reason: r.get(5)?,
                    at: r.get(6)?,
                    context: vec![],
                    author: r.get(7)?,
                    author_name: r.get(8)?,
                })
            })?
            .collect::<std::result::Result<_, _>>()?;
        let mut out = vec![];
        for mut rep in rows {
            let mut s = self.db.prepare(
                "SELECT x.message, x.author, coalesce(p.name, ''), x.text, x.at FROM report_context x LEFT JOIN people p ON p.profile = x.author
                 WHERE x.report = ?1 ORDER BY x.message",
            )?;
            rep.context = s
                .query_map([rep.id], |r| {
                    Ok(json!({ "id": r.get::<_, i64>(0)?, "author": r.get::<_, String>(1)?, "author_name": r.get::<_, String>(2)?,
                               "text": r.get::<_, Option<String>>(3)?, "at": r.get::<_, i64>(4)? }))
                })?
                .collect::<std::result::Result<_, _>>()?;
            out.push(rep);
        }
        Ok(out)
    }

    fn log(&self, by: &str, what: &str, report: Option<i64>, message: Option<i64>, whom: Option<&str>, hours: Option<i64>) -> Result<()> {
        self.db.execute(
            "INSERT INTO actions (at, by, what, report, message, whom, hours) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![now(), by, what, report, message, whom, hours],
        )?;
        Ok(())
    }

    /// What moderators did, newest first (who, what, when; never the words).
    pub fn actions(&self, limit: i64) -> Result<Vec<Value>> {
        let mut s = self.db.prepare(
            "SELECT x.at, coalesce(p.name, x.by), x.what, x.report, x.message, coalesce(w.name, x.whom), x.hours FROM actions x
             LEFT JOIN people p ON p.profile = x.by LEFT JOIN people w ON w.profile = x.whom ORDER BY x.id DESC LIMIT ?1",
        )?;
        let v = s
            .query_map([limit], |r| {
                Ok(json!({ "at": r.get::<_, i64>(0)?, "by": r.get::<_, String>(1)?, "what": r.get::<_, String>(2)?,
                           "report": r.get::<_, Option<i64>>(3)?, "message": r.get::<_, Option<i64>>(4)?,
                           "whom": r.get::<_, Option<String>>(5)?, "hours": r.get::<_, Option<i64>>(6)? }))
            })?
            .collect::<std::result::Result<_, _>>()?;
        Ok(v)
    }

    /// Act on a report (a moderator): remove the message, mute its writer
    /// in that group or class conversation for `hours`, or dismiss it. Every
    /// open report of the same message is closed with it.
    pub fn act(&mut self, moderator: &str, report: i64, action: &str, hours: Option<i64>) -> Result<()> {
        let (message, conv, closed): (i64, i64, Option<i64>) = self
            .db
            .query_row("SELECT message, conv, closed_at FROM reports WHERE id = ?1", [report], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?
            .ok_or(Error::NotFound)?;
        if closed.is_some() {
            return Err(Error::Conflict("this report was dealt with already".into()));
        }
        let author: String = self.db.query_row("SELECT author FROM messages WHERE id = ?1", [message], |r| r.get(0))?;
        match action {
            "remove" => {
                self.wipe(message, "moderator")?;
                self.log(moderator, "remove", Some(report), Some(message), Some(&author), None)?;
            }
            "mute" => {
                let kind: String = self.db.query_row("SELECT kind FROM conversations WHERE id = ?1", [conv], |r| r.get(0))?;
                if kind == "direct" {
                    return Err(Error::Invalid("muting is for groups and class conversations; this one is between two people".into()));
                }
                let h = hours.ok_or_else(|| Error::Invalid("say for how many hours".into()))?;
                if !(MUTE_HOURS.0..=MUTE_HOURS.1).contains(&h) {
                    return Err(Error::Invalid(format!("a mute lasts {} to {} hours", MUTE_HOURS.0, MUTE_HOURS.1)));
                }
                self.db.execute("UPDATE members SET muted_until = ?1 WHERE conv = ?2 AND profile = ?3", params![now() + h * 3600, conv, author])?;
                self.log(moderator, "mute", Some(report), Some(message), Some(&author), Some(h))?;
            }
            "dismiss" => self.log(moderator, "dismiss", Some(report), Some(message), Some(&author), None)?,
            _ => return Err(Error::Invalid("the action is remove, mute or dismiss".into())),
        }
        self.db.execute(
            "UPDATE reports SET closed_at = ?1, action = ?2, closed_by = ?3 WHERE message = ?4 AND closed_at IS NULL",
            params![now(), action, moderator, message],
        )?;
        Self::changed(&self.db, conv, None)?;
        Ok(())
    }
}
