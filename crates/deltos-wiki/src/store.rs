//! The wiki's pages and every version of them, in one SQLite file
//! (`docs/wiki.md` §3–§4).

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::path::Path;

/// Most pages kept (a bound, not a measurement).
pub const MAX_PAGES: i64 = 20_000;
/// Most versions kept per page; the oldest go, never the first.
pub const MAX_VERSIONS: i64 = 200;
/// Most bytes of text in one version.
pub const MAX_BODY: usize = 256 * 1024;
/// Most characters in a title.
pub const MAX_TITLE: usize = 120;

const SCHEMA: i64 = 1;

const HOME_TEXT: &str = "Welcome to the class wiki.\n\n\
Anyone who may write can change this page or start a new one with **New page**.\n\n\
A few marks lay a page out:\n\n\
- `# A heading` and `## A smaller one`\n\
- `**bold**` and `*slanted*`\n\
- `- ` at the start of a line for a list\n\
- `[[Another page]]` links to the page of that title (and offers to write it)\n\
- `[a website](https://example.org)` for a link out\n\n\
Every change is kept in **History**, with who made it, and any earlier version can be put back.\n";

#[derive(Debug)]
pub enum Error {
    /// Something the person sent is wrong (400), with why.
    Invalid(String),
    /// No such page or version (404).
    NotFound,
    /// Someone saved since this editor started (409), with the page as it is.
    Conflict(Box<Page>),
    /// Locked, or needs a permission the person lacks (403).
    Forbidden(String),
    /// The box is full of pages (507).
    Full,
    Db(rusqlite::Error),
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Db(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// A new version's title, text and note.
#[derive(Debug, Clone, Copy)]
pub struct Change<'a> {
    pub title: &'a str,
    pub body: &'a str,
    pub note: &'a str,
}

/// Who is changing something, as `deltd` said.
#[derive(Debug, Clone, Default)]
pub struct Author {
    pub profile: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Page {
    pub name: String,
    pub title: String,
    pub rev: i64,
    pub body: String,
    pub locked: bool,
    pub removed: bool,
    pub updated_at: i64,
    pub updated_by: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Summary {
    pub name: String,
    pub title: String,
    pub rev: i64,
    pub locked: bool,
    pub updated_at: i64,
    pub updated_by: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Version {
    pub rev: i64,
    pub title: String,
    pub at: i64,
    pub by: String,
    pub note: String,
    pub bytes: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Hit {
    pub name: String,
    pub title: String,
    /// A few words around the match, plain text.
    pub snippet: String,
}

pub struct Store {
    c: Connection,
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// A page's address from its title: lower-case letters and digits (any
/// script) and `-`, at most 80 characters; `page` when nothing is left.
pub fn slug(title: &str) -> String {
    let mut s = String::new();
    let mut dash = false;
    for ch in title.chars() {
        if ch.is_alphanumeric() {
            for l in ch.to_lowercase() {
                s.push(l);
            }
            dash = false;
        } else if !dash && !s.is_empty() {
            s.push('-');
            dash = true;
        }
        if s.chars().count() >= 80 {
            break;
        }
    }
    let s = s.trim_end_matches('-').to_string();
    if s.is_empty() {
        "page".into()
    } else {
        s
    }
}

/// A name as it may appear in an address: what `slug` makes.
pub fn name_ok(n: &str) -> bool {
    !n.is_empty()
        && n.chars().count() <= 84
        && n.chars()
            .all(|c| c == '-' || (c.is_alphanumeric() && !c.is_uppercase()))
        && !n.starts_with('-')
        && !n.ends_with('-')
}

fn check_title(t: &str) -> Result<String> {
    let t = t.trim();
    if t.is_empty() || t.chars().count() > MAX_TITLE || t.chars().any(char::is_control) {
        return Err(Error::Invalid(format!(
            "a title is 1 to {MAX_TITLE} characters on one line"
        )));
    }
    Ok(t.to_string())
}

fn check_body(b: &str) -> Result<()> {
    if b.len() > MAX_BODY {
        return Err(Error::Invalid(format!(
            "a page is at most {} KiB",
            MAX_BODY / 1024
        )));
    }
    Ok(())
}

fn check_note(n: &str) -> Result<String> {
    let n = n.trim();
    if n.chars().count() > 200 || n.chars().any(char::is_control) {
        return Err(Error::Invalid(
            "a note is at most 200 characters on one line".into(),
        ));
    }
    Ok(n.to_string())
}

fn write_new(
    c: &Connection,
    name: &str,
    title: &str,
    body: &str,
    a: &Author,
    note: &str,
) -> rusqlite::Result<()> {
    let t = now();
    c.execute(
        "INSERT INTO pages (name, title, rev, updated_at, updated_by) VALUES (?1, ?2, 1, ?3, ?4)",
        params![name, title, t, a.name],
    )?;
    let id = c.last_insert_rowid();
    c.execute(
        "INSERT INTO versions VALUES (?1, 1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![id, title, body, t, a.profile, a.name, note],
    )?;
    c.execute(
        "INSERT INTO search (rowid, title, body) VALUES (?1, ?2, ?3)",
        params![id, title, body],
    )?;
    Ok(())
}

impl Store {
    /// Open (or make) the wiki. A file that is not a sound wiki is an error
    /// the caller turns into exit 65.
    pub fn open(path: &Path) -> std::result::Result<Store, String> {
        let c = Connection::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let s = Store { c };
        s.setup().map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(s)
    }

    pub fn in_memory() -> Store {
        let s = Store {
            c: Connection::open_in_memory().unwrap(),
        };
        s.setup().unwrap();
        s
    }

    fn setup(&self) -> rusqlite::Result<()> {
        let ok: String = self.c.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
        if ok != "ok" {
            return Err(rusqlite::Error::InvalidQuery);
        }
        self.c.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;
             CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS pages (
               id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE, title TEXT NOT NULL,
               rev INTEGER NOT NULL, locked INTEGER NOT NULL DEFAULT 0, removed INTEGER NOT NULL DEFAULT 0,
               updated_at INTEGER NOT NULL, updated_by TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS versions (
               page INTEGER NOT NULL REFERENCES pages(id), rev INTEGER NOT NULL, title TEXT NOT NULL,
               body TEXT NOT NULL, at INTEGER NOT NULL, profile TEXT NOT NULL, by TEXT NOT NULL, note TEXT NOT NULL,
               PRIMARY KEY (page, rev));
             CREATE VIRTUAL TABLE IF NOT EXISTS search USING fts5(title, body, tokenize='unicode61 remove_diacritics 2');",
        )?;
        let v: Option<i64> = self
            .c
            .query_row("SELECT value FROM meta WHERE key='schema'", [], |r| {
                r.get(0)
            })
            .optional()?;
        match v {
            None => {
                self.c
                    .execute("INSERT INTO meta VALUES ('schema', ?1)", [SCHEMA])?;
            }
            Some(v) if v > SCHEMA => return Err(rusqlite::Error::InvalidQuery),
            Some(_) => {}
        }
        let has_home: bool =
            self.c
                .query_row("SELECT count(*) FROM pages WHERE name='home'", [], |r| {
                    r.get::<_, i64>(0)
                })?
                > 0;
        if !has_home {
            let a = Author {
                profile: String::new(),
                name: "DeltOS".into(),
            };
            write_new(&self.c, "home", "Home", HOME_TEXT, &a, "")?;
        }
        Ok(())
    }

    fn id_of(&self, name: &str) -> Result<i64> {
        self.c
            .query_row("SELECT id FROM pages WHERE name=?1", [name], |r| r.get(0))
            .optional()?
            .ok_or(Error::NotFound)
    }

    /// A page as it is now; a removed one only for `with_removed`.
    pub fn page(&self, name: &str, with_removed: bool) -> Result<Page> {
        let p = self
            .c
            .query_row(
                "SELECT p.name, p.title, p.rev, v.body, p.locked, p.removed, p.updated_at, p.updated_by
                 FROM pages p JOIN versions v ON v.page = p.id AND v.rev = p.rev WHERE p.name = ?1",
                [name],
                |r| {
                    Ok(Page {
                        name: r.get(0)?,
                        title: r.get(1)?,
                        rev: r.get(2)?,
                        body: r.get(3)?,
                        locked: r.get::<_, i64>(4)? != 0,
                        removed: r.get::<_, i64>(5)? != 0,
                        updated_at: r.get(6)?,
                        updated_by: r.get(7)?,
                    })
                },
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        if p.removed && !with_removed {
            return Err(Error::NotFound);
        }
        Ok(p)
    }

    /// Whether a page of this name is there to link to.
    pub fn exists(&self, name: &str) -> bool {
        self.c
            .query_row(
                "SELECT count(*) FROM pages WHERE name=?1 AND removed=0",
                [name],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_or(0)
            > 0
    }

    /// Every page, by title; removed ones only for `with_removed`.
    pub fn list(&self, with_removed: bool) -> Result<Vec<Summary>> {
        let mut st = self.c.prepare("SELECT name, title, rev, locked, updated_at, updated_by FROM pages WHERE removed=0 OR ?1 ORDER BY lower(title)")?;
        let rows = st.query_map([with_removed], |r| {
            Ok(Summary {
                name: r.get(0)?,
                title: r.get(1)?,
                rev: r.get(2)?,
                locked: r.get::<_, i64>(3)? != 0,
                updated_at: r.get(4)?,
                updated_by: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// A new page from a title; its name made from the title, `-2`, `-3` if
    /// taken. Returns the name.
    pub fn create(&mut self, title: &str, body: &str, a: &Author, note: &str) -> Result<String> {
        let title = check_title(title)?;
        check_body(body)?;
        let note = check_note(note)?;
        let n: i64 = self
            .c
            .query_row("SELECT count(*) FROM pages", [], |r| r.get(0))?;
        if n >= MAX_PAGES {
            return Err(Error::Full);
        }
        let base = slug(&title);
        let mut name = base.clone();
        let mut i = 2;
        while self
            .c
            .query_row("SELECT count(*) FROM pages WHERE name=?1", [&name], |r| {
                r.get::<_, i64>(0)
            })?
            > 0
        {
            name = format!("{base}-{i}");
            i += 1;
        }
        let tx = self.c.transaction()?;
        write_new(&tx, &name, &title, body, a, &note)?;
        tx.commit()?;
        Ok(name)
    }

    /// A new version of a page, from the version the editor started at.
    /// `may_manage`: may change a locked page.
    pub fn save(
        &mut self,
        name: &str,
        base_rev: i64,
        c: &Change,
        a: &Author,
        may_manage: bool,
    ) -> Result<Page> {
        let title = check_title(c.title)?;
        let body = c.body;
        check_body(body)?;
        let note = check_note(c.note)?;
        let cur = self.page(name, false)?;
        if cur.locked && !may_manage {
            return Err(Error::Forbidden(
                "this page is locked; a teacher can unlock it".into(),
            ));
        }
        if cur.rev != base_rev {
            return Err(Error::Conflict(Box::new(cur)));
        }
        if cur.body == body && cur.title == title {
            return Ok(cur);
        }
        self.append(name, &title, body, a, &note)?;
        self.page(name, false)
    }

    fn append(
        &mut self,
        name: &str,
        title: &str,
        body: &str,
        a: &Author,
        note: &str,
    ) -> Result<()> {
        let id = self.id_of(name)?;
        let t = now();
        let tx = self.c.transaction()?;
        let rev: i64 = tx.query_row("SELECT rev FROM pages WHERE id=?1", [id], |r| {
            r.get::<_, i64>(0)
        })? + 1;
        tx.execute(
            "INSERT INTO versions VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![id, rev, title, body, t, a.profile, a.name, note],
        )?;
        tx.execute(
            "UPDATE pages SET title=?2, rev=?3, updated_at=?4, updated_by=?5 WHERE id=?1",
            params![id, title, rev, t, a.name],
        )?;
        tx.execute("DELETE FROM search WHERE rowid=?1", [id])?;
        tx.execute(
            "INSERT INTO search (rowid, title, body) VALUES (?1, ?2, ?3)",
            params![id, title, body],
        )?;
        // the oldest versions go, never the first
        tx.execute(
            "DELETE FROM versions WHERE page=?1 AND rev > 1 AND rev <= (SELECT max(rev) FROM versions WHERE page=?1) - ?2",
            params![id, MAX_VERSIONS - 1],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Every version kept, newest first.
    pub fn history(&self, name: &str, with_removed: bool) -> Result<Vec<Version>> {
        self.page(name, with_removed)?;
        let id = self.id_of(name)?;
        let mut st = self.c.prepare("SELECT rev, title, at, by, note, length(CAST(body AS BLOB)) FROM versions WHERE page=?1 ORDER BY rev DESC")?;
        let rows = st.query_map([id], |r| {
            Ok(Version {
                rev: r.get(0)?,
                title: r.get(1)?,
                at: r.get(2)?,
                by: r.get(3)?,
                note: r.get(4)?,
                bytes: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// One earlier version: its title and text.
    pub fn version(&self, name: &str, rev: i64, with_removed: bool) -> Result<(String, String)> {
        self.page(name, with_removed)?;
        let id = self.id_of(name)?;
        self.c
            .query_row(
                "SELECT title, body FROM versions WHERE page=?1 AND rev=?2",
                params![id, rev],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or(Error::NotFound)
    }

    /// Put an earlier version back, as a new version.
    pub fn restore(
        &mut self,
        name: &str,
        rev: i64,
        base_rev: i64,
        a: &Author,
        may_manage: bool,
    ) -> Result<Page> {
        let (title, body) = self.version(name, rev, false)?;
        let note = format!("put back version {rev}");
        self.save(
            name,
            base_rev,
            &Change {
                title: &title,
                body: &body,
                note: &note,
            },
            a,
            may_manage,
        )
    }

    pub fn set_locked(&mut self, name: &str, locked: bool) -> Result<()> {
        self.page(name, false)?;
        self.c.execute(
            "UPDATE pages SET locked=?2 WHERE name=?1",
            params![name, locked],
        )?;
        Ok(())
    }

    /// Remove a page (kept, and can be brought back); `home` stays.
    pub fn set_removed(&mut self, name: &str, removed: bool) -> Result<()> {
        if name == "home" && removed {
            return Err(Error::Invalid("the home page stays".into()));
        }
        self.page(name, true)?;
        let id = self.id_of(name)?;
        self.c.execute(
            "UPDATE pages SET removed=?2 WHERE id=?1",
            params![id, removed],
        )?;
        Ok(())
    }

    /// Titles and text, words in any order, best first; removed pages never.
    pub fn search(&self, q: &str) -> Result<Vec<Hit>> {
        // each word quoted, so nothing typed is FTS5 syntax
        let words: Vec<String> = q
            .split_whitespace()
            .take(12)
            .map(|w| format!("\"{}\"", w.replace('"', "\"\"")))
            .collect();
        if words.is_empty() {
            return Ok(Vec::new());
        }
        let m = words.join(" ");
        let mut st = self.c.prepare(
            "SELECT p.name, p.title, snippet(search, 1, '', '', ' … ', 12) FROM search s JOIN pages p ON p.id = s.rowid
             WHERE search MATCH ?1 AND p.removed = 0 ORDER BY bm25(search, 5.0, 1.0) LIMIT 50",
        )?;
        let rows = st.query_map([m], |r| {
            Ok(Hit {
                name: r.get(0)?,
                title: r.get(1)?,
                snippet: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}
