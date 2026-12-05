//! The staging area every importer except ZIM writes into.
//!
//! An importer reads its source once and stages what the pack will hold. The
//! build then reads the staging area back **in path order**, which is what
//! makes a build deterministic whatever order the source yielded items in
//! (a filesystem walk, a zip directory, a crawl queue). Staging lives in a
//! temporary SQLite file, not in memory, so a large source does not grow the
//! heap (WSS spec: "memory stays bounded whatever the source size"; Track A
//! §18). Each item's bytes are read back one at a time. A large file (a
//! video, say) is not put in SQLite at all: it is kept as a file, either the
//! source's own file or one the importer spooled to the staging folder, and
//! streamed into the pack, so its size is limited only by the disk.

use anyhow::{bail, Context, Result};
use rusqlite::{params, OptionalExtension};

/// How an entry is compressed. The build turns `Text` into `zstd-dict` when
/// the pack has a dictionary and plain `zstd` otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    /// Markup and other text: dictionary-eligible.
    Text,
    /// Compressible binary, no dictionary (TTF/OTF fonts, ADR-0003).
    Zstd,
    /// Stored verbatim: already entropy-coded media (ADR-0003), or a binary
    /// whose gain is unmeasured.
    None,
}

impl Codec {
    fn as_i64(self) -> i64 {
        match self {
            Codec::Text => 0,
            Codec::Zstd => 1,
            Codec::None => 2,
        }
    }
    fn from_i64(v: i64) -> Codec {
        match v {
            0 => Codec::Text,
            1 => Codec::Zstd,
            _ => Codec::None,
        }
    }
}

/// What the search index gets for an entry (SPEC §5.7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Search {
    /// Not indexed.
    No,
    /// Index the entry's visible text, extracted from its HTML; cut passages
    /// at its headings (SPEC v0.13 §5.10).
    Html,
}

/// One staged item, as read back.
#[derive(Debug, Clone)]
pub struct Item {
    pub path: String,
    pub mime: Option<String>,
    pub title: Option<String>,
    pub body: Body,
    pub search: Search,
}

#[derive(Debug, Clone)]
pub enum Body {
    Data { bytes: Vec<u8>, codec: Codec },
    /// Content kept as a file and streamed into the pack.
    File { file: std::path::PathBuf, codec: Codec },
    Redirect { to: String },
}

/// Files at least this big are staged as files ([`Staging::add_file`]),
/// not held in memory. Pages and stylesheets are always read whole (they are
/// parsed), so this applies to pictures, sound, video and downloads.
pub const FILE_AT: u64 = 8 * 1024 * 1024;

pub struct Staging {
    _tmp: Option<tempfile::NamedTempFile>,
    /// Where spooled files live: removed with the staging area, or kept in
    /// a work folder so a stopped capture can go on ([`Staging::open_kept`]).
    dir: Dir,
    spooled: std::cell::Cell<u64>,
    /// Order in which rows were added, so a kept staging area can be cut
    /// back to a checkpoint ([`Staging::trim_after`]).
    seq: std::cell::Cell<i64>,
    conn: rusqlite::Connection,
}

enum Dir {
    Temp(tempfile::TempDir),
    Kept(std::path::PathBuf),
}

impl Dir {
    fn path(&self) -> &std::path::Path {
        match self {
            Dir::Temp(t) => t.path(),
            Dir::Kept(p) => p,
        }
    }
}

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS items (
                 path TEXT PRIMARY KEY NOT NULL,
                 mime TEXT, title TEXT,
                 redirect_to TEXT,
                 codec INTEGER NOT NULL DEFAULT 2,
                 search INTEGER NOT NULL DEFAULT 0,
                 bytes BLOB,
                 file TEXT,
                 seq INTEGER NOT NULL DEFAULT 0
             ) WITHOUT ROWID;";

/// Rows read back per query while iterating.
const PAGE: i64 = 64;

impl Staging {
    pub fn create() -> Result<Self> {
        let tmp = tempfile::Builder::new().prefix("wss-stage").suffix(".sqlite").tempfile()?;
        let dir = tempfile::Builder::new().prefix("wss-stage-files").tempdir()?;
        let conn = rusqlite::Connection::open(tmp.path())?;
        conn.execute_batch(&format!("PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF; {SCHEMA}"))?;
        Ok(Staging { _tmp: Some(tmp), dir: Dir::Temp(dir), spooled: std::cell::Cell::new(0), seq: std::cell::Cell::new(0), conn })
    }

    /// A staging area kept in `work` (`staging.sqlite` and `files/`), made
    /// or reopened: what a stopped capture had saved is still there. Rows
    /// added after the last checkpoint are cut with [`trim_after`].
    pub fn open_kept(work: &std::path::Path) -> Result<Self> {
        let files = work.join("files");
        std::fs::create_dir_all(&files).with_context(|| format!("making {}", files.display()))?;
        let conn = rusqlite::Connection::open(work.join("staging.sqlite"))?;
        conn.execute_batch(&format!("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; {SCHEMA}"))?;
        let seq: i64 = conn.query_row("SELECT COALESCE(MAX(seq), 0) FROM items", [], |r| r.get(0))?;
        let spooled = std::fs::read_dir(&files)?
            .filter_map(|e| e.ok()?.file_name().to_str()?.strip_suffix(".bin")?.parse::<u64>().ok())
            .max()
            .unwrap_or(0);
        Ok(Staging { _tmp: None, dir: Dir::Kept(files), spooled: std::cell::Cell::new(spooled), seq: std::cell::Cell::new(seq), conn })
    }

    /// Where the rows stand now, for a checkpoint.
    pub fn mark(&self) -> i64 {
        self.seq.get()
    }

    /// Cut back to `mark`: rows added since go, and so do spooled files no
    /// row refers to.
    pub fn trim_after(&self, mark: i64) -> Result<()> {
        self.conn.execute("DELETE FROM items WHERE seq > ?1", [mark])?;
        self.seq.set(mark);
        let mut used = std::collections::HashSet::new();
        let mut st = self.conn.prepare("SELECT file FROM items WHERE file IS NOT NULL")?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            used.insert(std::path::PathBuf::from(r.get::<_, String>(0)?));
        }
        for e in std::fs::read_dir(self.dir())?.flatten() {
            if !used.contains(&e.path()) {
                let _ = std::fs::remove_file(e.path());
            }
        }
        Ok(())
    }

    /// A throwaway copy to finish the build on, leaving this one as it is:
    /// its rows are copied, its files are read where they are, and anything
    /// new is spooled to a temporary folder.
    pub fn fork_temp(&self) -> Result<Self> {
        let tmp = tempfile::Builder::new().prefix("wss-stage").suffix(".sqlite").tempfile()?;
        self.conn.execute("VACUUM INTO ?1", [tmp.path().to_string_lossy()])?;
        let dir = tempfile::Builder::new().prefix("wss-stage-files").tempdir()?;
        let conn = rusqlite::Connection::open(tmp.path())?;
        conn.execute_batch("PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF;")?;
        Ok(Staging { _tmp: Some(tmp), dir: Dir::Temp(dir), spooled: std::cell::Cell::new(0), seq: std::cell::Cell::new(self.seq.get()), conn })
    }

    fn next_seq(&self) -> i64 {
        let n = self.seq.get() + 1;
        self.seq.set(n);
        n
    }

    /// A new, empty file in the staging folder for an importer to write a
    /// large item into, then pass to [`add_file`](Self::add_file).
    pub fn spool(&self) -> Result<(std::fs::File, std::path::PathBuf)> {
        let n = self.spooled.get() + 1;
        self.spooled.set(n);
        let path = self.dir.path().join(format!("{n}.bin"));
        Ok((std::fs::File::create(&path)?, path))
    }

    /// Where spooled files live.
    pub fn dir(&self) -> &std::path::Path {
        self.dir.path()
    }

    /// Paths and types of staged content (not redirects) whose type is one
    /// of `mimes`, in path order.
    pub fn paths_of_type(&self, mimes: &[&str]) -> Result<Vec<(String, String)>> {
        let mut v = Vec::new();
        let mut st = self.conn.prepare("SELECT path, mime FROM items WHERE redirect_to IS NULL AND mime IS NOT NULL ORDER BY path")?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            let (p, m): (String, String) = (r.get(0)?, r.get(1)?);
            if mimes.contains(&m.as_str()) {
                v.push((p, m));
            }
        }
        Ok(v)
    }

    /// Point an already-staged item at a file instead of its bytes.
    pub fn replace_with_file(&self, path: &str, file: &std::path::Path) -> Result<()> {
        let n = self.conn.execute(
            "UPDATE items SET bytes = NULL, file = ?2 WHERE path = ?1",
            params![path, file.to_string_lossy()],
        )?;
        if n != 1 {
            bail!("staging: no item at {path:?} to replace");
        }
        Ok(())
    }

    /// Stage content kept as a file (the source's own, or a spooled one); it
    /// is read only when the pack is written. `false` as for [`add`](Self::add).
    pub fn add_file(
        &self,
        path: &str,
        mime: Option<&str>,
        title: Option<&str>,
        file: &std::path::Path,
        codec: Codec,
    ) -> Result<bool> {
        let n = self.conn.execute(
            "INSERT OR IGNORE INTO items (path, mime, title, codec, search, file, seq) VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6)",
            params![path, mime, title, codec.as_i64(), file.to_string_lossy(), self.next_seq()],
        )?;
        Ok(n == 1)
    }

    /// Stage content. Returns `false` (and stages nothing) when `path` is
    /// already staged: the first item at a path wins, and the importer
    /// reports the collision.
    pub fn add(
        &self,
        path: &str,
        mime: Option<&str>,
        title: Option<&str>,
        bytes: &[u8],
        codec: Codec,
        search: Search,
    ) -> Result<bool> {
        let n = self.conn.execute(
            "INSERT OR IGNORE INTO items (path, mime, title, codec, search, bytes, seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![path, mime, title, codec.as_i64(), matches!(search, Search::Html) as i64, bytes, self.next_seq()],
        )?;
        Ok(n == 1)
    }

    pub fn add_redirect(&self, path: &str, to: &str, title: Option<&str>) -> Result<bool> {
        let n = self.conn.execute(
            "INSERT OR IGNORE INTO items (path, title, redirect_to, seq) VALUES (?1, ?2, ?3, ?4)",
            params![path, title, to, self.next_seq()],
        )?;
        Ok(n == 1)
    }

    /// Replace an already-staged item's bytes (an importer that rewrites links
    /// after it has seen every page).
    pub fn replace_bytes(&self, path: &str, bytes: &[u8]) -> Result<()> {
        let n = self.conn.execute("UPDATE items SET bytes = ?2 WHERE path = ?1", params![path, bytes])?;
        if n != 1 {
            bail!("staging: no item at {path:?} to replace");
        }
        Ok(())
    }

    pub fn contains(&self, path: &str) -> Result<bool> {
        Ok(self
            .conn
            .query_row("SELECT 1 FROM items WHERE path = ?1", [path], |_| Ok(()))
            .optional()?
            .is_some())
    }

    pub fn get(&self, path: &str) -> Result<Option<Item>> {
        Ok(self
            .conn
            .query_row(
                "SELECT path, mime, title, redirect_to, codec, search, bytes, file FROM items WHERE path = ?1",
                [path],
                row_to_item,
            )
            .optional()?)
    }

    pub fn len(&self) -> Result<u64> {
        Ok(self.conn.query_row("SELECT COUNT(*) FROM items", [], |r| r.get::<_, i64>(0))? as u64)
    }

    pub fn is_empty(&self) -> Result<bool> {
        Ok(self.len()? == 0)
    }

    /// Paths of staged content (not redirects) whose mime is HTML, in path
    /// order. Used to pick an entry point.
    pub fn html_paths(&self, limit: usize) -> Result<Vec<String>> {
        let mut st = self.conn.prepare(
            "SELECT path FROM items WHERE redirect_to IS NULL AND (mime = 'text/html' OR mime = 'application/xhtml+xml') ORDER BY path LIMIT ?1",
        )?;
        let rows = st.query_map([limit as i64], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Visit every item in path byte order, one at a time.
    pub fn for_each(&self, mut f: impl FnMut(Item) -> Result<()>) -> Result<()> {
        let mut after = String::new();
        let mut first = true;
        loop {
            let mut st = self.conn.prepare_cached(
                "SELECT path, mime, title, redirect_to, codec, search, bytes, file FROM items
                 WHERE ?1 OR path > ?2 ORDER BY path LIMIT ?3",
            )?;
            let page: Vec<Item> = st
                .query_map(params![first, after, PAGE], row_to_item)?
                .collect::<std::result::Result<_, _>>()
                .context("reading the staging area")?;
            if page.is_empty() {
                return Ok(());
            }
            first = false;
            after = page.last().unwrap().path.clone();
            for item in page {
                f(item)?;
            }
        }
    }

    /// Dictionary training samples (SPEC §5.9): `Text` items in path order,
    /// each truncated to `each`, at most `max` samples and `budget` bytes.
    /// Path order is content-derived, so two builds of the same source train
    /// the same dictionary.
    pub fn dict_samples(&self, max: usize, budget: usize, each: usize) -> Result<Vec<Vec<u8>>> {
        let mut st = self.conn.prepare(
            "SELECT substr(bytes, 1, ?1) FROM items WHERE redirect_to IS NULL AND codec = 0 AND length(bytes) > 0 ORDER BY path",
        )?;
        let mut rows = st.query([each as i64])?;
        let mut out = Vec::new();
        let mut used = 0usize;
        while let Some(r) = rows.next()? {
            let b: Vec<u8> = r.get(0)?;
            if out.len() >= max || used + b.len() > budget {
                break;
            }
            used += b.len();
            out.push(b);
        }
        Ok(out)
    }
}

fn row_to_item(r: &rusqlite::Row) -> rusqlite::Result<Item> {
    let redirect: Option<String> = r.get(3)?;
    let file: Option<String> = r.get(7)?;
    let body = match (redirect, file) {
        (Some(to), _) => Body::Redirect { to },
        (None, Some(f)) => Body::File { file: f.into(), codec: Codec::from_i64(r.get(4)?) },
        (None, None) => Body::Data {
            bytes: r.get::<_, Option<Vec<u8>>>(6)?.unwrap_or_default(),
            codec: Codec::from_i64(r.get(4)?),
        },
    };
    Ok(Item {
        path: r.get(0)?,
        mime: r.get(1)?,
        title: r.get(2)?,
        body,
        search: if r.get::<_, i64>(5)? == 1 { Search::Html } else { Search::No },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iterates_in_path_order_and_first_wins() {
        let s = Staging::create().unwrap();
        for p in ["b.html", "a.html", "c/d.css"] {
            assert!(s.add(p, Some("text/html"), None, p.as_bytes(), Codec::Text, Search::Html).unwrap());
        }
        assert!(!s.add("a.html", None, None, b"other", Codec::None, Search::No).unwrap());
        assert!(s.add_redirect("x.html", "a.html", None).unwrap());
        let mut seen = vec![];
        s.for_each(|i| {
            seen.push(i.path);
            Ok(())
        })
        .unwrap();
        assert_eq!(seen, ["a.html", "b.html", "c/d.css", "x.html"]);
        match s.get("a.html").unwrap().unwrap().body {
            Body::Data { bytes, .. } => assert_eq!(bytes, b"a.html"),
            _ => panic!(),
        }
        assert_eq!(s.dict_samples(2, 1 << 20, 3).unwrap(), vec![b"a.h".to_vec(), b"b.h".to_vec()]);
    }

    #[test]
    fn pages_through_more_than_one_page() {
        let s = Staging::create().unwrap();
        for i in 0..(PAGE * 2 + 5) {
            s.add(&format!("p{i:04}"), None, None, b"x", Codec::None, Search::No).unwrap();
        }
        let mut n = 0;
        s.for_each(|_| {
            n += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(n, PAGE * 2 + 5);
    }

    #[test]
    fn a_kept_staging_area_is_cut_back_to_its_checkpoint() {
        let d = tempfile::tempdir().unwrap();
        let s = Staging::open_kept(d.path()).unwrap();
        s.add("a.html", Some("text/html"), None, b"a", Codec::Text, Search::Html).unwrap();
        let (mut f, kept_file) = s.spool().unwrap();
        std::io::Write::write_all(&mut f, b"big").unwrap();
        s.add_file("v.webm", Some("video/webm"), None, &kept_file, Codec::None).unwrap();
        let mark = s.mark();
        // then cut off mid-page: rows and a spooled file past the checkpoint
        s.add("b.html", Some("text/html"), None, b"b", Codec::Text, Search::Html).unwrap();
        let (_, late) = s.spool().unwrap();
        drop(s);
        let s = Staging::open_kept(d.path()).unwrap();
        assert!(s.contains("b.html").unwrap(), "still there until trimmed");
        s.trim_after(mark).unwrap();
        assert!(!s.contains("b.html").unwrap() && s.contains("a.html").unwrap());
        assert!(kept_file.exists() && !late.exists());
        s.add("c.html", Some("text/html"), None, b"c", Codec::Text, Search::Html).unwrap();
        assert_eq!(s.mark(), mark + 1);
        let copy = s.fork_temp().unwrap();
        copy.replace_bytes("a.html", b"changed").unwrap();
        let a = |st: &Staging| match st.get("a.html").unwrap().unwrap().body {
            Body::Data { bytes, .. } => bytes,
            _ => unreachable!(),
        };
        assert_eq!((a(&s), a(&copy)), (b"a".to_vec(), b"changed".to_vec()), "the copy leaves the kept one as it was");
    }
}
