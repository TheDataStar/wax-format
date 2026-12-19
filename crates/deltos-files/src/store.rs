//! Each person's files and folders, their Bin, uploads in parts, limits and
//! links: the list in one SQLite file, the bytes as plain files beside it
//! (`docs/files.md` §3–§7).

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Most bytes in one part of an upload (`docs/files.md` §4).
pub const MAX_PART: usize = 8 * 1024 * 1024;
/// Largest single file (a bound, not a measurement).
pub const MAX_FILE: i64 = 64 * 1024 * 1024 * 1024;
/// Most files and folders one person keeps.
pub const MAX_ITEMS: i64 = 100_000;
/// Most uploads one person has started and not finished.
pub const MAX_OPEN_UPLOADS: i64 = 20;
/// Most characters in a name.
pub const MAX_NAME: usize = 200;
/// The default limit on a new box: 1 GiB (§5).
pub const DEFAULT_LIMIT: i64 = 1024 * 1024 * 1024;
/// Bin items older than this go for good (§3).
pub const BIN_DAYS: i64 = 30;
/// Uploads nobody finishes are dropped after this (§4).
pub const UPLOAD_HOURS: i64 = 24;

const SCHEMA: i64 = 1;

#[derive(Debug)]
pub enum Error {
    /// Something the person sent is wrong (400), with why.
    Invalid(String),
    /// No such thing of theirs (404).
    NotFound,
    /// Over their own limit (507), with what they use and may.
    OverLimit {
        used: i64,
        limit: i64,
    },
    /// The box would be left with less than its reserve (507).
    BoxFull,
    /// A part that does not start where the last ended (409), with where.
    WrongPart(i64),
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

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Item {
    pub id: i64,
    pub name: String,
    pub folder: bool,
    pub size: i64,
    pub parent: Option<i64>,
    pub updated_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binned_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Crumb {
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Upload {
    pub id: String,
    pub parent: Option<i64>,
    pub name: String,
    pub size: i64,
    pub received: i64,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Usage {
    pub used: i64,
    pub limit: i64,
    pub in_bin: i64,
    pub own_limit: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Person {
    pub profile: String,
    pub name: String,
    pub used: i64,
    pub files: i64,
    pub limit: i64,
    pub own_limit: bool,
    pub seen_at: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Link {
    /// The first characters of the hash, to name it when stopping it.
    pub id: String,
    pub item: Item,
    pub created_at: i64,
}

/// The disk Files' data is on: (size, free) in bytes.
pub type Room = Box<dyn Fn(&Path) -> (u64, u64) + Send>;

/// The disk's size and free space, measured now.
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

/// What Files always leaves free: the smaller of 2 GiB and a tenth of the
/// disk (§5).
pub fn reserve(total: u64) -> u64 {
    (2u64 << 30).min(total / 10)
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 16 random bytes as 32 hex characters.
pub fn random_hex() -> String {
    let mut b = [0u8; 16];
    getrandom::getrandom(&mut b).expect("the system gives random bytes");
    hex(&b)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn hash(token: &str) -> String {
    hex(&Sha256::digest(token.as_bytes()))
}

/// A name a person may give a file or folder (§3).
pub fn check_name(n: &str) -> Result<String> {
    let n = n.trim();
    if n.is_empty() || n == "." || n == ".." {
        return Err(Error::Invalid("give it a name".into()));
    }
    if n.chars().count() > MAX_NAME {
        return Err(Error::Invalid(format!(
            "a name is at most {MAX_NAME} characters"
        )));
    }
    if n.chars().any(|c| c == '/' || c == '\\' || c.is_control()) {
        return Err(Error::Invalid(
            "a name cannot hold / or \\ or control characters".into(),
        ));
    }
    Ok(n.to_string())
}

/// `name (2).ext` for the second of a name in one folder.
fn numbered(name: &str, n: u32) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() && ext.len() <= 8 => {
            format!("{stem} ({n}).{ext}")
        }
        _ => format!("{name} ({n})"),
    }
}

pub struct Store {
    db: Connection,
    dir: PathBuf,
    room: Room,
}

const ITEM_COLS: &str = "id, name, folder, size, parent, updated_at, binned_at";

fn item_row(r: &rusqlite::Row) -> rusqlite::Result<Item> {
    Ok(Item {
        id: r.get(0)?,
        name: r.get(1)?,
        folder: r.get::<_, i64>(2)? != 0,
        size: r.get(3)?,
        parent: r.get(4)?,
        updated_at: r.get(5)?,
        binned_at: r.get(6)?,
    })
}

impl Store {
    /// Open (or make) the data in `dir`: `files.sqlite` and `blobs/`.
    pub fn open(dir: &Path) -> Result<Store> {
        Self::open_with(dir, Box::new(disk_room))
    }

    /// As [`open`], measuring the disk with `room` (tests).
    pub fn open_with(dir: &Path, room: Room) -> Result<Store> {
        fs::create_dir_all(dir.join("blobs"))?;
        fs::create_dir_all(dir.join("parts"))?;
        let db = Connection::open(dir.join("files.sqlite"))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "foreign_keys", "ON")?;
        let ok: String = db.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
        if ok != "ok" {
            return Err(Error::Invalid(format!("damaged: {ok}")));
        }
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS meta (k TEXT PRIMARY KEY, v TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS items (
               id INTEGER PRIMARY KEY,
               owner TEXT NOT NULL,
               parent INTEGER REFERENCES items(id),
               name TEXT NOT NULL,
               folder INTEGER NOT NULL,
               size INTEGER NOT NULL DEFAULT 0,
               blob TEXT,
               created_at INTEGER NOT NULL,
               updated_at INTEGER NOT NULL,
               binned_at INTEGER,
               bin_of INTEGER);
             CREATE INDEX IF NOT EXISTS items_in ON items(owner, parent);
             CREATE TABLE IF NOT EXISTS uploads (
               id TEXT PRIMARY KEY,
               owner TEXT NOT NULL,
               parent INTEGER,
               name TEXT NOT NULL,
               size INTEGER NOT NULL,
               received INTEGER NOT NULL DEFAULT 0,
               created_at INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS links (
               hash TEXT PRIMARY KEY,
               owner TEXT NOT NULL,
               item INTEGER NOT NULL REFERENCES items(id),
               created_at INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS people (
               profile TEXT PRIMARY KEY,
               name TEXT NOT NULL,
               limit_bytes INTEGER,
               seen_at INTEGER NOT NULL);",
        )?;
        let v: Option<String> = db
            .query_row("SELECT v FROM meta WHERE k='schema'", [], |r| r.get(0))
            .optional()?;
        match v.as_deref().map(str::parse::<i64>) {
            None => {
                db.execute(
                    "INSERT INTO meta (k, v) VALUES ('schema', ?1)",
                    [SCHEMA.to_string()],
                )?;
            }
            Some(Ok(SCHEMA)) => {}
            Some(_) => {
                return Err(Error::Invalid(format!(
                    "made by a newer Files (schema {})",
                    v.unwrap()
                )))
            }
        }
        Ok(Store {
            db,
            dir: dir.to_path_buf(),
            room,
        })
    }

    fn blob_path(&self, blob: &str) -> PathBuf {
        self.dir.join("blobs").join(&blob[..2]).join(blob)
    }

    fn part_path(&self, id: &str) -> PathBuf {
        self.dir.join("parts").join(id)
    }

    /// Where a file's bytes are, for serving.
    pub fn file_path(&self, owner: &str, id: i64) -> Result<(Item, PathBuf)> {
        let (it, blob): (Item, Option<String>) = self
            .db
            .query_row(
                &format!("SELECT {ITEM_COLS}, blob FROM items WHERE id=?1 AND owner=?2 AND binned_at IS NULL"),
                params![id, owner],
                |r| Ok((item_row(r)?, r.get(7)?)),
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        match (it.folder, blob) {
            (false, Some(b)) => {
                let p = self.blob_path(&b);
                Ok((it, p))
            }
            _ => Err(Error::NotFound),
        }
    }

    // --- people and limits -------------------------------------------------

    /// Note that a person used Files, under the name `deltd` gave.
    pub fn seen(&self, profile: &str, name: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO people (profile, name, seen_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(profile) DO UPDATE SET name=excluded.name, seen_at=excluded.seen_at",
            params![profile, name, now()],
        )?;
        Ok(())
    }

    pub fn default_limit(&self) -> Result<i64> {
        let v: Option<String> = self
            .db
            .query_row("SELECT v FROM meta WHERE k='default_limit'", [], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(v.and_then(|v| v.parse().ok()).unwrap_or(DEFAULT_LIMIT))
    }

    pub fn set_default_limit(&self, bytes: i64) -> Result<()> {
        if bytes < 0 {
            return Err(Error::Invalid("a limit cannot be below nothing".into()));
        }
        self.db.execute(
            "INSERT INTO meta (k, v) VALUES ('default_limit', ?1)
             ON CONFLICT(k) DO UPDATE SET v=excluded.v",
            [bytes.to_string()],
        )?;
        Ok(())
    }

    /// One person's own limit, or `None` to put them back on the default.
    pub fn set_limit(&self, profile: &str, bytes: Option<i64>) -> Result<()> {
        if bytes.is_some_and(|b| b < 0) {
            return Err(Error::Invalid("a limit cannot be below nothing".into()));
        }
        let n = self.db.execute(
            "UPDATE people SET limit_bytes=?2 WHERE profile=?1",
            params![profile, bytes],
        )?;
        if n == 0 {
            return Err(Error::NotFound);
        }
        Ok(())
    }

    pub fn usage(&self, owner: &str) -> Result<Usage> {
        let (kept, in_bin): (i64, i64) = self.db.query_row(
            "SELECT COALESCE(SUM(size),0), COALESCE(SUM(CASE WHEN binned_at IS NULL THEN 0 ELSE size END),0)
             FROM items WHERE owner=?1",
            [owner],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let held: i64 = self.db.query_row(
            "SELECT COALESCE(SUM(size),0) FROM uploads WHERE owner=?1",
            [owner],
            |r| r.get(0),
        )?;
        let own: Option<i64> = self
            .db
            .query_row(
                "SELECT limit_bytes FROM people WHERE profile=?1",
                [owner],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        Ok(Usage {
            used: kept + held,
            limit: match own {
                Some(l) => l,
                None => self.default_limit()?,
            },
            in_bin,
            own_limit: own.is_some(),
        })
    }

    /// Everyone who has used Files, with their use (the Manage page, §5).
    pub fn people(&self) -> Result<Vec<Person>> {
        let default = self.default_limit()?;
        let mut st = self.db.prepare(
            "SELECT p.profile, p.name, p.limit_bytes, p.seen_at,
                    COALESCE((SELECT SUM(size) FROM items i WHERE i.owner=p.profile),0)
                  + COALESCE((SELECT SUM(size) FROM uploads u WHERE u.owner=p.profile),0),
                    (SELECT COUNT(*) FROM items i WHERE i.owner=p.profile AND i.folder=0)
             FROM people p ORDER BY p.name COLLATE NOCASE",
        )?;
        let rows = st.query_map([], |r| {
            let own: Option<i64> = r.get(2)?;
            Ok(Person {
                profile: r.get(0)?,
                name: r.get(1)?,
                own_limit: own.is_some(),
                limit: own.unwrap_or(default),
                seen_at: r.get(3)?,
                used: r.get(4)?,
                files: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// (disk size, free, reserve) where Files keeps its data.
    pub fn disk(&self) -> (u64, u64, u64) {
        let (t, f) = (self.room)(&self.dir);
        (t, f, reserve(t))
    }

    // --- folders and listing -----------------------------------------------

    fn item(&self, owner: &str, id: i64) -> Result<Item> {
        self.db
            .query_row(
                &format!("SELECT {ITEM_COLS} FROM items WHERE id=?1 AND owner=?2"),
                params![id, owner],
                item_row,
            )
            .optional()?
            .ok_or(Error::NotFound)
    }

    /// A folder of theirs, not in the Bin (`None` is the top).
    fn live_folder(&self, owner: &str, id: Option<i64>) -> Result<()> {
        if let Some(id) = id {
            let it = self.item(owner, id)?;
            if !it.folder || it.binned_at.is_some() {
                return Err(Error::NotFound);
            }
        }
        Ok(())
    }

    fn name_taken(&self, owner: &str, parent: Option<i64>, name: &str, but: i64) -> Result<bool> {
        Ok(self
            .db
            .query_row(
                "SELECT 1 FROM items WHERE owner=?1 AND parent IS ?2 AND name=?3 COLLATE NOCASE
                 AND binned_at IS NULL AND id<>?4",
                params![owner, parent, name, but],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    /// `name`, or `name (2)`, `name (3)`... whichever is free in the folder.
    fn free_name(&self, owner: &str, parent: Option<i64>, name: &str, but: i64) -> Result<String> {
        if !self.name_taken(owner, parent, name, but)? {
            return Ok(name.to_string());
        }
        for n in 2..10_000 {
            let c = numbered(name, n);
            if !self.name_taken(owner, parent, &c, but)? {
                return Ok(c);
            }
        }
        Err(Error::Invalid("too many with this name".into()))
    }

    fn count(&self, owner: &str) -> Result<i64> {
        Ok(self
            .db
            .query_row("SELECT COUNT(*) FROM items WHERE owner=?1", [owner], |r| {
                r.get(0)
            })?)
    }

    pub fn make_folder(&self, owner: &str, parent: Option<i64>, name: &str) -> Result<Item> {
        let name = check_name(name)?;
        self.live_folder(owner, parent)?;
        if self.count(owner)? >= MAX_ITEMS {
            return Err(Error::Invalid(format!(
                "you keep {MAX_ITEMS} files and folders, as many as Files keeps"
            )));
        }
        if self.name_taken(owner, parent, &name, -1)? {
            return Err(Error::Invalid(format!("there is already “{name}” here")));
        }
        let t = now();
        self.db.execute(
            "INSERT INTO items (owner, parent, name, folder, created_at, updated_at) VALUES (?1, ?2, ?3, 1, ?4, ?4)",
            params![owner, parent, name, t],
        )?;
        self.item(owner, self.db.last_insert_rowid())
    }

    /// The folders from the top down to `id`.
    pub fn path(&self, owner: &str, id: Option<i64>) -> Result<Vec<Crumb>> {
        let mut out = Vec::new();
        let mut at = id;
        while let Some(i) = at {
            let it = self.item(owner, i)?;
            out.push(Crumb {
                id: it.id,
                name: it.name,
            });
            at = it.parent;
            if out.len() > 1000 {
                break;
            }
        }
        out.reverse();
        Ok(out)
    }

    /// What is in a folder of theirs: folders first, then by name.
    pub fn list(&self, owner: &str, folder: Option<i64>) -> Result<Vec<Item>> {
        self.live_folder(owner, folder)?;
        let mut st = self.db.prepare(&format!(
            "SELECT {ITEM_COLS} FROM items WHERE owner=?1 AND parent IS ?2 AND binned_at IS NULL
             ORDER BY folder DESC, name COLLATE NOCASE"
        ))?;
        let rows = st.query_map(params![owner, folder], item_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Every live folder of theirs, for choosing where to move something.
    pub fn folders(&self, owner: &str) -> Result<Vec<Item>> {
        let mut st = self.db.prepare(&format!(
            "SELECT {ITEM_COLS} FROM items WHERE owner=?1 AND folder=1 AND binned_at IS NULL ORDER BY name COLLATE NOCASE"
        ))?;
        let rows = st.query_map([owner], item_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Whether `id` is `top` or inside it.
    fn within(&self, owner: &str, id: i64, top: i64) -> Result<bool> {
        let mut at = Some(id);
        let mut n = 0;
        while let Some(i) = at {
            if i == top {
                return Ok(true);
            }
            at = self.item(owner, i)?.parent;
            n += 1;
            if n > 1000 {
                break;
            }
        }
        Ok(false)
    }

    /// Rename and/or move (`parent` `Some(None)` is the top).
    pub fn change(
        &self,
        owner: &str,
        id: i64,
        name: Option<&str>,
        parent: Option<Option<i64>>,
    ) -> Result<Item> {
        let it = self.item(owner, id)?;
        if it.binned_at.is_some() {
            return Err(Error::NotFound);
        }
        let to = match parent {
            Some(p) => {
                self.live_folder(owner, p)?;
                if let Some(p) = p {
                    if self.within(owner, p, id)? {
                        return Err(Error::Invalid("a folder cannot go inside itself".into()));
                    }
                }
                p
            }
            None => it.parent,
        };
        let name = match name {
            Some(n) => check_name(n)?,
            None => it.name.clone(),
        };
        if self.name_taken(owner, to, &name, id)? {
            return Err(Error::Invalid(format!("there is already “{name}” there")));
        }
        self.db.execute(
            "UPDATE items SET name=?3, parent=?4, updated_at=?5 WHERE id=?1 AND owner=?2",
            params![id, owner, name, to, now()],
        )?;
        self.item(owner, id)
    }

    fn subtree(&self, owner: &str, id: i64) -> Result<Vec<i64>> {
        let mut st = self.db.prepare(
            "WITH RECURSIVE t(id) AS (SELECT ?1 UNION ALL SELECT i.id FROM items i JOIN t ON i.parent=t.id WHERE i.owner=?2)
             SELECT id FROM t",
        )?;
        let rows = st.query_map(params![id, owner], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // --- the Bin -----------------------------------------------------------

    /// Put a file or folder (and all in it) in the Bin; its links stop.
    pub fn bin(&mut self, owner: &str, id: i64) -> Result<()> {
        let it = self.item(owner, id)?;
        if it.binned_at.is_some() {
            return Err(Error::NotFound);
        }
        let ids = self.subtree(owner, id)?;
        let t = now();
        let tx = self.db.transaction()?;
        // what was binned before keeps its own place in the Bin
        for i in &ids {
            tx.execute(
                "UPDATE items SET binned_at=?2, bin_of=?3 WHERE id=?1 AND binned_at IS NULL",
                params![i, t, id],
            )?;
            tx.execute("DELETE FROM links WHERE item=?1", [i])?;
        }
        tx.commit()?;
        Ok(())
    }

    fn bin_root(&self, id: i64) -> Result<bool> {
        Ok(self
            .db
            .query_row("SELECT bin_of=id FROM items WHERE id=?1", [id], |r| {
                r.get::<_, Option<bool>>(0)
            })?
            .unwrap_or(false))
    }

    pub fn bin_list(&self, owner: &str) -> Result<Vec<Item>> {
        let mut st = self.db.prepare(&format!(
            "SELECT {ITEM_COLS} FROM items WHERE owner=?1 AND bin_of=id ORDER BY binned_at DESC"
        ))?;
        let rows = st.query_map([owner], item_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Put an item back where it was, or at the top if that folder is gone.
    pub fn restore(&mut self, owner: &str, id: i64) -> Result<Item> {
        let it = self.item(owner, id)?;
        if !self.bin_root(id)? {
            return Err(Error::NotFound);
        }
        let parent = match it.parent {
            Some(p) if self.live_folder(owner, Some(p)).is_ok() => Some(p),
            _ => None,
        };
        let name = self.free_name(owner, parent, &it.name, id)?;
        let tx = self.db.transaction()?;
        // only what went to the Bin with it comes back
        tx.execute(
            "UPDATE items SET binned_at=NULL, bin_of=NULL WHERE owner=?1 AND bin_of=?2",
            params![owner, id],
        )?;
        tx.execute(
            "UPDATE items SET parent=?2, name=?3 WHERE id=?1",
            params![id, parent, name],
        )?;
        tx.commit()?;
        self.item(owner, id)
    }

    /// Take a Bin item away for good, its bytes with it.
    pub fn purge(&mut self, owner: &str, id: i64) -> Result<()> {
        let it = self.item(owner, id)?;
        if it.binned_at.is_none() {
            return Err(Error::NotFound);
        }
        let ids = self.subtree(owner, id)?;
        let mut blobs = Vec::new();
        let tx = self.db.transaction()?;
        // children first, so no row is left pointing at a gone parent
        for i in ids.iter().rev() {
            let b: Option<String> = tx
                .query_row("SELECT blob FROM items WHERE id=?1", [i], |r| r.get(0))
                .optional()?
                .flatten();
            blobs.extend(b);
            tx.execute("DELETE FROM links WHERE item=?1", [i])?;
            tx.execute("DELETE FROM items WHERE id=?1", [i])?;
        }
        tx.commit()?;
        for b in blobs {
            let _ = fs::remove_file(self.blob_path(&b));
        }
        Ok(())
    }

    pub fn empty_bin(&mut self, owner: &str) -> Result<usize> {
        let l = self.bin_list(owner)?;
        for it in &l {
            self.purge(owner, it.id)?;
        }
        Ok(l.len())
    }

    /// Everything in anyone's Bin over [`BIN_DAYS`], and uploads nobody
    /// finished in [`UPLOAD_HOURS`] (run at start and every hour).
    pub fn tidy(&mut self, at: i64) -> Result<(usize, usize)> {
        let old: Vec<(String, i64)> = {
            let mut st = self
                .db
                .prepare("SELECT owner, id FROM items WHERE bin_of=id AND binned_at < ?1")?;
            let rows = st.query_map([at - BIN_DAYS * 86_400], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for (o, i) in &old {
            self.purge(o, *i)?;
        }
        let stale: Vec<String> = {
            let mut st = self
                .db
                .prepare("SELECT id FROM uploads WHERE created_at < ?1")?;
            let rows = st.query_map([at - UPLOAD_HOURS * 3600], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for id in &stale {
            self.db.execute("DELETE FROM uploads WHERE id=?1", [id])?;
            let _ = fs::remove_file(self.part_path(id));
        }
        Ok((old.len(), stale.len()))
    }

    // --- uploads in parts (§4) ---------------------------------------------

    /// Start an upload: the name checked, the space held for it now.
    pub fn start_upload(
        &self,
        owner: &str,
        parent: Option<i64>,
        name: &str,
        size: i64,
    ) -> Result<Upload> {
        let name = check_name(name)?;
        self.live_folder(owner, parent)?;
        if !(0..=MAX_FILE).contains(&size) {
            return Err(Error::Invalid(format!(
                "a file is at most {} GiB",
                MAX_FILE >> 30
            )));
        }
        let open: i64 = self.db.query_row(
            "SELECT COUNT(*) FROM uploads WHERE owner=?1",
            [owner],
            |r| r.get(0),
        )?;
        if open >= MAX_OPEN_UPLOADS {
            return Err(Error::Invalid(format!(
                "you have {MAX_OPEN_UPLOADS} uploads not finished; finish or stop one first"
            )));
        }
        if self.count(owner)? + open >= MAX_ITEMS {
            return Err(Error::Invalid(format!(
                "you keep {MAX_ITEMS} files and folders, as many as Files keeps"
            )));
        }
        let u = self.usage(owner)?;
        if u.used + size > u.limit {
            return Err(Error::OverLimit {
                used: u.used,
                limit: u.limit,
            });
        }
        // what every unfinished upload still has to write counts against the box
        let pending: i64 = self.db.query_row(
            "SELECT COALESCE(SUM(size - received),0) FROM uploads",
            [],
            |r| r.get(0),
        )?;
        let (total, free) = (self.room)(&self.dir);
        if (free as i128) - (pending as i128) - (size as i128) < reserve(total) as i128 {
            return Err(Error::BoxFull);
        }
        let id = random_hex();
        let t = now();
        fs::File::create(self.part_path(&id))?;
        self.db.execute(
            "INSERT INTO uploads (id, owner, parent, name, size, received, created_at) VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6)",
            params![id, owner, parent, name, size, t],
        )?;
        Ok(Upload {
            id,
            parent,
            name,
            size,
            received: 0,
            created_at: t,
        })
    }

    pub fn upload(&self, owner: &str, id: &str) -> Result<Upload> {
        self.db
            .query_row(
                "SELECT id, parent, name, size, received, created_at FROM uploads WHERE id=?1 AND owner=?2",
                params![id, owner],
                |r| {
                    Ok(Upload {
                        id: r.get(0)?,
                        parent: r.get(1)?,
                        name: r.get(2)?,
                        size: r.get(3)?,
                        received: r.get(4)?,
                        created_at: r.get(5)?,
                    })
                },
            )
            .optional()?
            .ok_or(Error::NotFound)
    }

    pub fn uploads(&self, owner: &str) -> Result<Vec<Upload>> {
        let ids: Vec<String> = {
            let mut st = self
                .db
                .prepare("SELECT id FROM uploads WHERE owner=?1 ORDER BY created_at")?;
            let rows = st.query_map([owner], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        ids.iter().map(|i| self.upload(owner, i)).collect()
    }

    /// Add the part that starts at `at`.
    pub fn write_part(&self, owner: &str, id: &str, at: i64, bytes: &[u8]) -> Result<Upload> {
        let mut u = self.upload(owner, id)?;
        if at != u.received {
            return Err(Error::WrongPart(u.received));
        }
        if bytes.len() > MAX_PART || u.received + bytes.len() as i64 > u.size {
            return Err(Error::Invalid(
                "more bytes than the upload said it holds".into(),
            ));
        }
        let p = self.part_path(id);
        let mut f = fs::OpenOptions::new().write(true).open(&p)?;
        // whatever a cut-off part left beyond `received` is written over
        f.set_len(u.received as u64)?;
        use std::io::{Seek, SeekFrom};
        f.seek(SeekFrom::Start(u.received as u64))?;
        f.write_all(bytes)?;
        f.sync_data()?;
        u.received += bytes.len() as i64;
        self.db.execute(
            "UPDATE uploads SET received=?2 WHERE id=?1",
            params![id, u.received],
        )?;
        Ok(u)
    }

    /// Every byte is there: the file appears in its folder (at the top if
    /// that folder went to the Bin meanwhile), under a free name.
    pub fn finish_upload(&mut self, owner: &str, id: &str) -> Result<Item> {
        let u = self.upload(owner, id)?;
        if u.received != u.size {
            return Err(Error::WrongPart(u.received));
        }
        let parent = match u.parent {
            Some(p) if self.live_folder(owner, Some(p)).is_ok() => Some(p),
            _ => None,
        };
        let name = self.free_name(owner, parent, &u.name, -1)?;
        let blob = random_hex();
        let to = self.blob_path(&blob);
        fs::create_dir_all(to.parent().unwrap())?;
        fs::rename(self.part_path(id), &to)?;
        let t = now();
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT INTO items (owner, parent, name, folder, size, blob, created_at, updated_at) VALUES (?1, ?2, ?3, 0, ?4, ?5, ?6, ?6)",
            params![owner, parent, name, u.size, blob, t],
        )?;
        let item = tx.last_insert_rowid();
        tx.execute("DELETE FROM uploads WHERE id=?1", [id])?;
        tx.commit()?;
        self.item(owner, item)
    }

    pub fn cancel_upload(&self, owner: &str, id: &str) -> Result<()> {
        self.upload(owner, id)?;
        self.db.execute("DELETE FROM uploads WHERE id=?1", [id])?;
        let _ = fs::remove_file(self.part_path(id));
        Ok(())
    }

    // --- links (§6) --------------------------------------------------------

    /// A new link to one of their live files or folders; the token is shown
    /// once and only its hash kept.
    pub fn make_link(&self, owner: &str, id: i64) -> Result<String> {
        let it = self.item(owner, id)?;
        if it.binned_at.is_some() {
            return Err(Error::NotFound);
        }
        let token = random_hex();
        self.db.execute(
            "INSERT INTO links (hash, owner, item, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![hash(&token), owner, id, now()],
        )?;
        Ok(token)
    }

    pub fn links(&self, owner: &str) -> Result<Vec<Link>> {
        let rows: Vec<(String, i64, i64)> = {
            let mut st = self.db.prepare(
                "SELECT hash, item, created_at FROM links WHERE owner=?1 ORDER BY created_at DESC",
            )?;
            let r = st.query_map([owner], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            r.collect::<rusqlite::Result<_>>()?
        };
        rows.into_iter()
            .map(|(h, i, t)| {
                Ok(Link {
                    id: h[..16].to_string(),
                    item: self.item(owner, i)?,
                    created_at: t,
                })
            })
            .collect()
    }

    pub fn stop_link(&self, owner: &str, id: &str) -> Result<()> {
        if id.len() != 16 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::NotFound);
        }
        let n = self.db.execute(
            "DELETE FROM links WHERE owner=?1 AND substr(hash,1,16)=?2",
            params![owner, id],
        )?;
        if n == 0 {
            return Err(Error::NotFound);
        }
        Ok(())
    }

    /// Who made a link and what it points to, if it still works.
    pub fn follow(&self, token: &str) -> Result<(String, Item)> {
        if token.len() != 32 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::NotFound);
        }
        let (owner, item): (String, i64) = self
            .db
            .query_row(
                "SELECT owner, item FROM links WHERE hash=?1",
                [hash(&token.to_ascii_lowercase())],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        let it = self.item(&owner, item)?;
        if it.binned_at.is_some() {
            return Err(Error::NotFound);
        }
        Ok((owner, it))
    }

    /// Whether `id` is inside what the link points to (or is it).
    pub fn in_link(&self, owner: &str, top: i64, id: i64) -> Result<bool> {
        let it = self.item(owner, id)?;
        Ok(it.binned_at.is_none() && self.within(owner, id, top)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(free: u64) -> (tempfile::TempDir, Store) {
        let d = tempfile::tempdir().unwrap();
        let s = Store::open_with(d.path(), Box::new(move |_| (100 << 30, free))).unwrap();
        (d, s)
    }

    fn put(s: &mut Store, owner: &str, parent: Option<i64>, name: &str, bytes: &[u8]) -> Item {
        let u = s
            .start_upload(owner, parent, name, bytes.len() as i64)
            .unwrap();
        s.write_part(owner, &u.id, 0, bytes).unwrap();
        s.finish_upload(owner, &u.id).unwrap()
    }

    #[test]
    fn names() {
        assert!(check_name("a/b").is_err());
        assert!(check_name("..").is_err());
        assert!(check_name("  ").is_err());
        assert_eq!(check_name(" essay.pdf ").unwrap(), "essay.pdf");
        assert_eq!(numbered("essay.pdf", 2), "essay (2).pdf");
        assert_eq!(numbered("notes", 3), "notes (3)");
        assert_eq!(numbered(".profile", 2), ".profile (2)");
    }

    #[test]
    fn files_folders_and_bin() {
        let (_d, mut s) = store(50 << 30);
        let f = s.make_folder("ana", None, "Homework").unwrap();
        assert!(s.make_folder("ana", None, "homework").is_err());
        let a = put(&mut s, "ana", Some(f.id), "essay.pdf", b"one");
        let b = put(&mut s, "ana", Some(f.id), "essay.pdf", b"two");
        assert_eq!(b.name, "essay (2).pdf");
        // nobody else sees them
        assert!(matches!(s.list("ben", Some(f.id)), Err(Error::NotFound)));
        assert!(matches!(s.file_path("ben", a.id), Err(Error::NotFound)));
        assert_eq!(s.list("ana", Some(f.id)).unwrap().len(), 2);
        assert_eq!(s.usage("ana").unwrap().used, 6);
        // a folder cannot go inside itself
        let g = s.make_folder("ana", Some(f.id), "Maths").unwrap();
        assert!(s.change("ana", f.id, None, Some(Some(g.id))).is_err());
        s.change("ana", a.id, Some("final.pdf"), Some(Some(g.id)))
            .unwrap();
        assert_eq!(s.path("ana", Some(g.id)).unwrap().len(), 2);
        // the Bin takes the folder and all in it, and still counts
        s.bin("ana", f.id).unwrap();
        assert!(s.list("ana", None).unwrap().is_empty());
        assert_eq!(s.bin_list("ana").unwrap().len(), 1);
        assert_eq!(s.usage("ana").unwrap().in_bin, 6);
        assert!(matches!(s.file_path("ana", a.id), Err(Error::NotFound)));
        // back where it was, with all in it
        s.restore("ana", f.id).unwrap();
        assert_eq!(s.list("ana", Some(g.id)).unwrap()[0].name, "final.pdf");
        // gone for good takes the bytes
        let (_, p) = s.file_path("ana", b.id).unwrap();
        assert!(p.exists());
        s.bin("ana", b.id).unwrap();
        s.purge("ana", b.id).unwrap();
        assert!(!p.exists());
        assert_eq!(s.usage("ana").unwrap().used, 3);
        // the Bin empties itself after 30 days
        s.bin("ana", f.id).unwrap();
        assert_eq!(s.tidy(now()).unwrap().0, 0);
        assert_eq!(s.tidy(now() + 31 * 86_400).unwrap().0, 1);
        assert_eq!(s.usage("ana").unwrap().used, 0);
    }

    #[test]
    fn what_was_binned_before_stays_in_the_bin() {
        let (_d, mut s) = store(50 << 30);
        let f = s.make_folder("ana", None, "Old").unwrap();
        let a = put(&mut s, "ana", Some(f.id), "x.txt", b"x");
        let b = put(&mut s, "ana", Some(f.id), "y.txt", b"y");
        s.bin("ana", a.id).unwrap();
        s.bin("ana", f.id).unwrap();
        assert_eq!(s.bin_list("ana").unwrap().len(), 2);
        s.restore("ana", f.id).unwrap();
        let names: Vec<_> = s
            .list("ana", Some(f.id))
            .unwrap()
            .into_iter()
            .map(|i| i.name)
            .collect();
        assert_eq!(names, ["y.txt"]);
        assert!(s.restore("ana", b.id).is_err());
        assert_eq!(s.bin_list("ana").unwrap()[0].id, a.id);
    }

    #[test]
    fn restore_into_the_top_when_its_folder_is_gone() {
        let (_d, mut s) = store(50 << 30);
        let f = s.make_folder("ana", None, "Old").unwrap();
        let a = put(&mut s, "ana", Some(f.id), "x.txt", b"x");
        s.bin("ana", a.id).unwrap();
        s.bin("ana", f.id).unwrap();
        let back = s.restore("ana", a.id).unwrap();
        assert_eq!(back.parent, None);
    }

    #[test]
    fn parts_in_order_and_limits() {
        let (_d, mut s) = store(50 << 30);
        let u = s.start_upload("ana", None, "big.bin", 10).unwrap();
        assert!(matches!(
            s.write_part("ana", &u.id, 4, b"x"),
            Err(Error::WrongPart(0))
        ));
        s.write_part("ana", &u.id, 0, b"01234").unwrap();
        assert!(matches!(
            s.finish_upload("ana", &u.id),
            Err(Error::WrongPart(5))
        ));
        assert!(s.write_part("ana", &u.id, 5, b"5678901").is_err());
        assert!(matches!(
            s.write_part("ben", &u.id, 5, b"56789"),
            Err(Error::NotFound)
        ));
        s.write_part("ana", &u.id, 5, b"56789").unwrap();
        let it = s.finish_upload("ana", &u.id).unwrap();
        let (_, p) = s.file_path("ana", it.id).unwrap();
        assert_eq!(fs::read(p).unwrap(), b"0123456789");
        // over the person's own limit, held space counted
        s.seen("ana", "Ana").unwrap();
        s.set_limit("ana", Some(25)).unwrap();
        let held = s.start_upload("ana", None, "h", 10).unwrap();
        assert!(matches!(
            s.start_upload("ana", None, "more", 6),
            Err(Error::OverLimit {
                used: 20,
                limit: 25
            })
        ));
        s.cancel_upload("ana", &held.id).unwrap();
        s.start_upload("ana", None, "more", 6).unwrap();
        // back on the default
        s.set_limit("ana", None).unwrap();
        assert_eq!(s.usage("ana").unwrap().limit, DEFAULT_LIMIT);
        s.set_default_limit(100).unwrap();
        assert_eq!(s.people().unwrap()[0].limit, 100);
        assert_eq!(s.people().unwrap()[0].files, 1);
    }

    #[test]
    fn the_box_keeps_its_reserve() {
        // 100 GiB disk, reserve 2 GiB, 3 GiB free: 1 GiB fits, 1 GiB + 1 does not
        let (_d, s) = store(3 << 30);
        s.seen("ana", "Ana").unwrap();
        s.set_limit("ana", Some(10 << 30)).unwrap();
        assert!(matches!(
            s.start_upload("ana", None, "a", (1 << 30) + 1),
            Err(Error::BoxFull)
        ));
        let u = s.start_upload("ana", None, "a", 1 << 30).unwrap();
        // the first upload's bytes still to come are counted for the next
        assert!(matches!(
            s.start_upload("ana", None, "b", 1),
            Err(Error::BoxFull)
        ));
        s.cancel_upload("ana", &u.id).unwrap();
        assert_eq!(reserve(10 << 30), 1 << 30);
    }

    #[test]
    fn stale_uploads_go() {
        let (d, mut s) = store(50 << 30);
        let u = s.start_upload("ana", None, "a", 3).unwrap();
        assert!(d.path().join("parts").join(&u.id).exists());
        assert_eq!(s.tidy(now() + 25 * 3600).unwrap().1, 1);
        assert!(!d.path().join("parts").join(&u.id).exists());
        assert_eq!(s.usage("ana").unwrap().used, 0);
    }

    #[test]
    fn links() {
        let (_d, mut s) = store(50 << 30);
        let f = s.make_folder("ana", None, "Shared").unwrap();
        let inner = s.make_folder("ana", Some(f.id), "In").unwrap();
        let a = put(&mut s, "ana", Some(inner.id), "a.txt", b"a");
        let other = put(&mut s, "ana", None, "private.txt", b"p");
        let t = s.make_link("ana", f.id).unwrap();
        let (owner, it) = s.follow(&t).unwrap();
        assert_eq!((owner.as_str(), it.id), ("ana", f.id));
        assert!(s.in_link("ana", f.id, a.id).unwrap());
        assert!(!s.in_link("ana", f.id, other.id).unwrap());
        assert!(matches!(s.follow(&random_hex()), Err(Error::NotFound)));
        assert!(matches!(s.make_link("ben", f.id), Err(Error::NotFound)));
        let l = s.links("ana").unwrap();
        assert_eq!(l.len(), 1);
        // stopping it, or binning what it points to, ends it
        s.stop_link("ana", &l[0].id).unwrap();
        assert!(s.follow(&t).is_err());
        let t2 = s.make_link("ana", f.id).unwrap();
        s.bin("ana", f.id).unwrap();
        assert!(s.follow(&t2).is_err());
        assert!(s.links("ana").unwrap().is_empty());
    }

    #[test]
    fn reopens_with_everything_kept() {
        let d = tempfile::tempdir().unwrap();
        {
            let mut s = Store::open_with(d.path(), Box::new(|_| (100 << 30, 50 << 30))).unwrap();
            put(&mut s, "ana", None, "keep.txt", b"kept");
        }
        let s = Store::open(d.path()).unwrap();
        assert_eq!(s.list("ana", None).unwrap()[0].name, "keep.txt");
    }
}
