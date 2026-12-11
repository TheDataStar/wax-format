//! Books: a DeltOS add-on of our own (`docs/books.md`).
//!
//! It lists the e-books and audiobooks in the folders the admin gave it
//! from drives (`/books/books/<folder>`: the box-filled `drives` volume,
//! read-only) and lets people read and hear them in the browser: an EPUB
//! part by part in a frame where nothing of the book runs, a PDF in the
//! browser's own viewer, an audiobook (a folder of sound files) in the
//! browser's own player. Nothing is converted on the box.
//!
//! Who is asking comes from `deltd`'s `X-DeltOS-*` headers only
//! (`docs/addon-platform.md` §15): `deltd` already let only people holding
//! `books.read` through. Each person's place in each book is kept under
//! their profile id. Whoever holds `books.curate` over a secure session
//! may hide a book from everyone else (the file is never changed).

pub mod epub;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::SeekFrom;
use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use http_body_util::{combinators::BoxBody, BodyExt, Full, StreamBody};
use hyper::body::{Bytes, Frame, Incoming};
use hyper::header::{self, HeaderMap, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::sync::Mutex;

pub type Body = BoxBody<Bytes, std::io::Error>;

/// May hide and show books again (secure only, seeded to `teacher`).
pub const CURATE: &str = "books.curate";
/// The folder kind this add-on reads, under its `drives` volume.
pub const KIND: &str = "books";
/// Most books listed: a bound on the walk, not a measurement.
pub const MAX_BOOKS: usize = 20_000;
/// Most tracks in one audiobook.
pub const MAX_TRACKS: usize = 2_000;
/// How long a walk of the folders is reused.
const FRESH: Duration = Duration::from_secs(10);

/// A sound file a browser plays, by ending, with the type it is served as.
pub fn audio_type(name: &str) -> Option<&'static str> {
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "mp3" => "audio/mpeg",
        "m4a" | "m4b" | "aac" => "audio/mp4",
        "opus" | "ogg" | "oga" => "audio/ogg",
        "flac" => "audio/flac",
        "wav" => "audio/wav",
        _ => return None,
    })
}

fn ext(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default()
}

/// Books a person may have expected to open, listed so the page can say
/// why not ("make it an EPUB on a computer first").
fn other_book(name: &str) -> bool {
    matches!(
        ext(name).as_str(),
        "mobi"
            | "azw"
            | "azw3"
            | "kfx"
            | "djvu"
            | "cbz"
            | "cbr"
            | "fb2"
            | "lit"
            | "doc"
            | "docx"
            | "odt"
            | "rtf"
    )
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Item {
    /// The book's path in the folders: a file, or an audiobook's folder.
    pub id: String,
    /// `epub`, `pdf`, `audio` or `other` (listed, not opened).
    pub kind: &'static str,
    pub title: String,
    pub author: Option<String>,
    pub language: Option<String>,
    /// The folder the admin gave, and any folders inside it.
    pub folder: String,
    pub bytes: u64,
    /// An EPUB's cover picture, inside the book.
    pub cover: Option<String>,
    /// How many parts (EPUB) or tracks (audiobook).
    pub parts: usize,
    /// Why it cannot be opened, when it cannot.
    pub problem: Option<String>,
}

/// One person's place in one book: the part (or track), and how far into
/// it (a fraction of an EPUB part, seconds of a track).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct Place {
    pub part: usize,
    pub at: f64,
}

/// The app's own small state, in its data volume.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct State {
    #[serde(default)]
    pub hidden: BTreeSet<String>,
    /// profile id → book id → place.
    #[serde(default)]
    pub places: BTreeMap<String, BTreeMap<String, Place>>,
}

/// Most places kept per person (the oldest go first).
pub const MAX_PLACES: usize = 500;

impl State {
    pub fn load(p: &Path) -> State {
        std::fs::read(p)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }
    pub fn save(&self, p: &Path) -> std::io::Result<()> {
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = p.with_extension("json.new");
        std::fs::write(&tmp, serde_json::to_vec(self).unwrap())?;
        std::fs::rename(&tmp, p)
    }
}

type Cache = HashMap<PathBuf, (SystemTime, u64, Result<epub::Book, String>)>;

/// The app.
pub struct Books {
    /// `/books`: the add-on's `drives` volume; the folders are in `books/`.
    pub root: PathBuf,
    pub state_file: PathBuf,
    state: Mutex<State>,
    walk: Mutex<Option<(Instant, Vec<Item>)>>,
    /// What each EPUB says about itself, read again only when it changes.
    epubs: Arc<std::sync::Mutex<Cache>>,
}

/// A path inside the folders, made of plain parts only.
pub fn safe_rel(rel: &str) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for c in Path::new(rel).components() {
        match c {
            Component::Normal(x) => {
                if x.to_str()?.starts_with('.') {
                    return None;
                }
                out.push(x)
            }
            _ => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

fn stem(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(s, _)| s)
        .unwrap_or(name)
        .to_string()
}

/// Sort names as a person would: "Part 2" before "Part 10".
pub fn natural(a: &str, b: &str) -> std::cmp::Ordering {
    fn key(s: &str) -> Vec<(u8, String, u64)> {
        let mut out = Vec::new();
        let mut cur = String::new();
        let mut digits = false;
        for ch in s.to_lowercase().chars() {
            let d = ch.is_ascii_digit();
            if !cur.is_empty() && d != digits {
                out.push(if digits {
                    (0, String::new(), cur.parse().unwrap_or(u64::MAX))
                } else {
                    (1, std::mem::take(&mut cur), 0)
                });
                cur.clear();
            }
            digits = d;
            cur.push(ch);
        }
        if !cur.is_empty() {
            out.push(if digits {
                (0, String::new(), cur.parse().unwrap_or(u64::MAX))
            } else {
                (1, cur, 0)
            });
        }
        out
    }
    key(a).cmp(&key(b)).then_with(|| a.cmp(b))
}

/// The tracks of an audiobook folder, in order.
fn tracks(dir: &Path) -> Vec<(String, u64)> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut t: Vec<(String, u64)> = rd
        .flatten()
        .filter(|e| e.file_type().map(|f| f.is_file()).unwrap_or(false))
        .filter_map(|e| {
            let n = e.file_name().to_str()?.to_string();
            (!n.starts_with('.') && audio_type(&n).is_some())
                .then(|| (n, e.metadata().map(|m| m.len()).unwrap_or(0)))
        })
        .collect();
    t.sort_by(|a, b| natural(&a.0, &b.0));
    t.truncate(MAX_TRACKS);
    t
}

fn walk(root: &Path, cache: &std::sync::Mutex<Cache>) -> Vec<Item> {
    let base = root.join(KIND);
    let mut items = Vec::new();
    let mut stack = vec![base.clone()];
    let mut seen = std::collections::HashSet::new();
    'outer: while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let rel_dir = dir
            .strip_prefix(&base)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        let mut audio = Vec::new();
        for e in entries {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            // links are not followed: only what is on the drive
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                stack.push(e.path());
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            if items.len() >= MAX_BOOKS {
                break 'outer;
            }
            let meta = e.metadata().ok();
            let bytes = meta.as_ref().map(|m| m.len()).unwrap_or(0);
            let id = if rel_dir.is_empty() {
                name.clone()
            } else {
                format!("{rel_dir}/{name}")
            };
            let mut it = Item {
                id,
                kind: "other",
                title: stem(&name),
                author: None,
                language: None,
                folder: rel_dir.clone(),
                bytes,
                cover: None,
                parts: 0,
                problem: None,
            };
            match ext(&name).as_str() {
                "epub" => {
                    it.kind = "epub";
                    let mtime = meta
                        .and_then(|m| m.modified().ok())
                        .unwrap_or(SystemTime::UNIX_EPOCH);
                    let path = e.path();
                    seen.insert(path.clone());
                    let mut c = cache.lock().unwrap();
                    let fresh =
                        matches!(c.get(&path), Some((t, n, _)) if *t == mtime && *n == bytes);
                    if !fresh {
                        c.insert(path.clone(), (mtime, bytes, epub::read(&path)));
                    }
                    match &c[&path].2 {
                        Ok(b) => {
                            if let Some(t) = &b.title {
                                it.title = t.clone();
                            }
                            it.author = b.author.clone();
                            it.language = b.language.clone();
                            it.cover = b.cover.clone();
                            it.parts = b.parts.len();
                        }
                        Err(e) => it.problem = Some(format!("this EPUB could not be read ({e})")),
                    }
                }
                "pdf" => it.kind = "pdf",
                _ if audio_type(&name).is_some() => {
                    audio.push(name);
                    continue;
                }
                _ if other_book(&name) => {
                    it.problem =
                        Some("not opened here: make it an EPUB or a PDF on a computer first".into())
                }
                _ => continue,
            }
            items.push(it);
        }
        // a folder holding sound files is one audiobook, its files the tracks
        if !audio.is_empty() && !rel_dir.is_empty() {
            let t = tracks(&dir);
            let (folder, title) = match rel_dir.rsplit_once('/') {
                Some((f, n)) => (f.to_string(), n.to_string()),
                None => (String::new(), rel_dir.clone()),
            };
            items.push(Item {
                id: rel_dir.clone(),
                kind: "audio",
                title,
                author: None,
                language: None,
                folder,
                bytes: t.iter().map(|x| x.1).sum(),
                cover: None,
                parts: t.len(),
                problem: None,
            });
        }
    }
    cache.lock().unwrap().retain(|k, _| seen.contains(k));
    items.sort_by(|a, b| {
        a.folder
            .cmp(&b.folder)
            .then_with(|| natural(&a.title, &b.title))
    });
    items
}

/// What `deltd` says about who is asking.
#[derive(Debug, Clone, Default)]
pub struct Who {
    pub profile: String,
    pub name: String,
    pub curate: bool,
}

pub fn who(h: &HeaderMap) -> Who {
    let get = |k: &str| {
        h.get(k)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string()
    };
    let secure = get("x-deltos-secure") == "1";
    let curate = secure
        && get("x-deltos-permissions")
            .split(',')
            .any(|p| p.trim() == CURATE);
    let name = percent_encoding::percent_decode_str(&get("x-deltos-name"))
        .decode_utf8_lossy()
        .into_owned();
    Who {
        profile: get("x-deltos-profile"),
        name,
        curate,
    }
}

fn full(b: impl Into<Bytes>) -> Body {
    Full::new(b.into()).map_err(|never| match never {}).boxed()
}

fn reply(status: StatusCode, ctype: &'static str, body: impl Into<Bytes>) -> Response<Body> {
    let mut r = Response::new(full(body));
    *r.status_mut() = status;
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(ctype));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    r
}

fn json_reply(status: StatusCode, v: &Value) -> Response<Body> {
    reply(status, "application/json", serde_json::to_vec(v).unwrap())
}

fn problem(status: StatusCode, code: &str, detail: &str) -> Response<Body> {
    json_reply(
        status,
        &json!({ "error": { "code": code, "detail": detail } }),
    )
}

// The page, its script and its style, built in (no build step, no inline
// script: the page's own Content-Security-Policy forbids it).
const INDEX: &str = include_str!("../web/index.html");
const APP_JS: &str = include_str!("../web/app.js");
const APP_CSS: &str = include_str!("../web/app.css");
const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; media-src 'self'; connect-src 'self'; frame-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";
/// A book's own files: its pages draw with their own styles, pictures and
/// fonts, and nothing in them runs (no script source at all), whether in
/// the reader's frame or opened on their own.
pub const BOOK_CSP: &str = "default-src 'none'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:; media-src 'self'; frame-ancestors 'self'; base-uri 'none'; form-action 'none'";

/// One `Range: bytes=` asked for, against a file of `len` bytes.
pub fn byte_range(h: &str, len: u64) -> Option<(u64, u64)> {
    let spec = h.strip_prefix("bytes=")?;
    if spec.contains(',') || len == 0 {
        return None;
    }
    let (a, b) = spec.split_once('-')?;
    let (start, end) = match (a.trim(), b.trim()) {
        ("", n) => {
            let n: u64 = n.parse().ok()?;
            if n == 0 {
                return None;
            }
            (len.saturating_sub(n), len - 1)
        }
        (s, "") => (s.parse().ok()?, len - 1),
        (s, e) => (s.parse().ok()?, e.parse::<u64>().ok()?.min(len - 1)),
    };
    (start <= end && start < len).then_some((start, end))
}

/// `/<prefix>/<one encoded segment>/<rest>` → (decoded segment, decoded rest).
fn split_id(p: &str) -> Option<(String, String)> {
    let (id, rest) = match p.split_once('/') {
        Some((a, b)) => (a, b),
        None => (p, ""),
    };
    let dec = |s: &str| {
        percent_encoding::percent_decode_str(s)
            .decode_utf8()
            .ok()
            .map(|c| c.into_owned())
    };
    Some((dec(id)?, dec(rest)?))
}

impl Books {
    pub fn new(root: PathBuf, data: PathBuf) -> Arc<Books> {
        let state_file = data.join("state.json");
        let state = State::load(&state_file);
        Arc::new(Books {
            root,
            state_file,
            state: Mutex::new(state),
            walk: Mutex::new(None),
            epubs: Arc::new(std::sync::Mutex::new(HashMap::new())),
        })
    }

    /// Every book in the folders, walked again at most every 10 s.
    pub async fn items(&self) -> Vec<Item> {
        let mut w = self.walk.lock().await;
        if let Some((at, items)) = w.as_ref() {
            if at.elapsed() < FRESH {
                return items.clone();
            }
        }
        let (root, cache) = (self.root.clone(), self.epubs.clone());
        let items = tokio::task::spawn_blocking(move || walk(&root, &cache))
            .await
            .unwrap_or_default();
        *w = Some((Instant::now(), items.clone()));
        items
    }

    /// The book with this id, if the list has it and the person may see it.
    async fn book(&self, w: &Who, id: &str) -> Option<Item> {
        let it = self.items().await.into_iter().find(|i| i.id == id)?;
        if !w.curate && self.state.lock().await.hidden.contains(id) {
            return None;
        }
        Some(it)
    }

    fn path_of(&self, id: &str) -> Option<PathBuf> {
        Some(self.root.join(KIND).join(safe_rel(id)?))
    }

    pub async fn handle(
        self: Arc<Self>,
        req: Request<Incoming>,
    ) -> Result<Response<Body>, std::io::Error> {
        let path = req.uri().path().to_string();
        let method = req.method().clone();
        let w = who(req.headers());
        Ok(match (method.as_str(), path.as_str()) {
            ("GET", "/.health") => reply(StatusCode::OK, "text/plain", "ok"),
            ("GET", "/") | ("GET", "/index.html") => {
                let mut r = reply(StatusCode::OK, "text/html; charset=utf-8", INDEX);
                r.headers_mut().insert(
                    header::CONTENT_SECURITY_POLICY,
                    HeaderValue::from_static(CSP),
                );
                r.headers_mut()
                    .insert("referrer-policy", HeaderValue::from_static("no-referrer"));
                r
            }
            ("GET", "/app.js") => reply(StatusCode::OK, "text/javascript; charset=utf-8", APP_JS),
            ("GET", "/app.css") => reply(StatusCode::OK, "text/css; charset=utf-8", APP_CSS),
            ("GET", "/api/library") => self.library(&w).await,
            ("GET", p) if p.starts_with("/api/books/") => {
                let id = percent_encoding::percent_decode_str(&p["/api/books/".len()..])
                    .decode_utf8_lossy()
                    .into_owned();
                self.detail(&w, &id).await
            }
            ("PUT", "/api/place") | ("PUT", "/api/hidden") => {
                // a write comes from this app's own page only
                if !same_origin(req.headers()) {
                    return Ok(problem(
                        StatusCode::FORBIDDEN,
                        "cross_site",
                        "a change must come from this page",
                    ));
                }
                let is_place = path == "/api/place";
                let body = match read_json(req).await {
                    Ok(v) => v,
                    Err(e) => return Ok(problem(StatusCode::BAD_REQUEST, "invalid_request", &e)),
                };
                if is_place {
                    self.set_place(&w, &body).await
                } else {
                    self.set_hidden(&w, &body).await
                }
            }
            ("GET", p) if p.starts_with("/read/") => match split_id(&p["/read/".len()..]) {
                Some((id, entry)) => self.read_entry(&w, &id, &entry).await,
                None => problem(StatusCode::NOT_FOUND, "not_found", "nothing here"),
            },
            ("GET", "/opds") => self.opds(&w).await,
            ("GET", p) if p.starts_with("/opds/cover/") => {
                match split_id(&p["/opds/cover/".len()..]) {
                    Some((id, _)) => self.cover(&w, &id).await,
                    None => problem(StatusCode::NOT_FOUND, "not_found", "nothing here"),
                }
            }
            ("GET" | "HEAD", p) if p.starts_with("/file/") || p.starts_with("/opds/file/") => {
                let p = p.strip_prefix("/opds").unwrap_or(p);
                let range = req
                    .headers()
                    .get(header::RANGE)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string);
                match split_id(&p["/file/".len()..]) {
                    Some((id, track)) => {
                        self.file(&w, &id, &track, range.as_deref(), method == Method::HEAD)
                            .await
                    }
                    None => problem(StatusCode::NOT_FOUND, "not_found", "nothing here"),
                }
            }
            _ => problem(StatusCode::NOT_FOUND, "not_found", "nothing here"),
        })
    }

    async fn library(&self, w: &Who) -> Response<Body> {
        let items = self.items().await;
        let st = self.state.lock().await;
        let places = st.places.get(&w.profile);
        let list: Vec<Value> = items
            .iter()
            .filter(|i| w.curate || !st.hidden.contains(&i.id))
            .map(|i| {
                let mut v = serde_json::to_value(i).unwrap();
                v["place"] = json!(places.and_then(|p| p.get(&i.id)));
                v["hidden"] = json!(st.hidden.contains(&i.id));
                v
            })
            .collect();
        let given = std::fs::read_dir(self.root.join(KIND))
            .map(|mut r| r.next().is_some())
            .unwrap_or(false);
        json_reply(
            StatusCode::OK,
            &json!({ "items": list, "you": { "name": w.name, "curate": w.curate }, "folders_given": given }),
        )
    }

    /// One book's parts (EPUB) or tracks (audiobook), and the person's place.
    async fn detail(&self, w: &Who, id: &str) -> Response<Body> {
        let Some(it) = self.book(w, id).await else {
            return problem(StatusCode::NOT_FOUND, "not_found", "no such book");
        };
        let Some(p) = self.path_of(id) else {
            return problem(StatusCode::NOT_FOUND, "not_found", "no such book");
        };
        let parts: Vec<Value> = match it.kind {
            "epub" => match self.epubs.lock().unwrap().get(&p) {
                Some((_, _, Ok(b))) => b
                    .parts
                    .iter()
                    .map(|x| json!({ "href": x.href, "title": x.title }))
                    .collect(),
                _ => {
                    return problem(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "unreadable",
                        it.problem
                            .as_deref()
                            .unwrap_or("this book could not be read"),
                    )
                }
            },
            "audio" => tracks(&p)
                .into_iter()
                .map(|(n, b)| json!({ "file": n, "title": stem(&n), "bytes": b }))
                .collect(),
            _ => Vec::new(),
        };
        let place = self
            .state
            .lock()
            .await
            .places
            .get(&w.profile)
            .and_then(|x| x.get(id))
            .copied();
        json_reply(
            StatusCode::OK,
            &json!({ "book": it, "parts": parts, "place": place }),
        )
    }

    /// The OPDS 1.2 catalogue (`docs/books.md` §9): every EPUB and PDF the
    /// person may read, for an e-reader app signed in with an app key
    /// (`deltd` checks the key; this app sees the person, as ever).
    async fn opds(&self, w: &Who) -> Response<Body> {
        let items = self.items().await;
        let hidden = self.state.lock().await.hidden.clone();
        let x = |s: &str| {
            s.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
                .replace('"', "&quot;")
        };
        let enc = |s: &str| {
            percent_encoding::utf8_percent_encode(s, percent_encoding::NON_ALPHANUMERIC).to_string()
        };
        let now = rfc3339(SystemTime::now());
        let kind = "application/atom+xml;profile=opds-catalog;kind=acquisition";
        let mut out = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<feed xmlns=\"http://www.w3.org/2005/Atom\" xmlns:dc=\"http://purl.org/dc/terms/\" xmlns:opds=\"http://opds-spec.org/2010/catalog\">\n<id>urn:deltos:books</id>\n<title>Books on DeltOS</title>\n<updated>{now}</updated>\n<link rel=\"self\" href=\"/opds\" type=\"{kind}\"/>\n<link rel=\"start\" href=\"/opds\" type=\"{kind}\"/>\n"
        );
        for i in items.iter().filter(|i| {
            (i.kind == "epub" || i.kind == "pdf")
                && i.problem.is_none()
                && (w.curate || !hidden.contains(&i.id))
        }) {
            let mime = if i.kind == "epub" {
                "application/epub+zip"
            } else {
                "application/pdf"
            };
            out.push_str(&format!("<entry>\n<title>{}</title>\n<id>urn:deltos:books:{}</id>\n<updated>{now}</updated>\n", x(&i.title), x(&enc(&i.id))));
            if let Some(a) = &i.author {
                out.push_str(&format!("<author><name>{}</name></author>\n", x(a)));
            }
            if let Some(l) = &i.language {
                out.push_str(&format!("<dc:language>{}</dc:language>\n", x(l)));
            }
            if !i.folder.is_empty() {
                out.push_str(&format!(
                    "<category term=\"{0}\" label=\"{0}\"/>\n",
                    x(&i.folder)
                ));
            }
            if let Some(c) = &i.cover {
                let t = epub::entry_type(c).unwrap_or("image/jpeg");
                out.push_str(&format!("<link rel=\"http://opds-spec.org/image\" href=\"/opds/cover/{}\" type=\"{t}\"/>\n", enc(&i.id)));
                out.push_str(&format!("<link rel=\"http://opds-spec.org/image/thumbnail\" href=\"/opds/cover/{}\" type=\"{t}\"/>\n", enc(&i.id)));
            }
            out.push_str(&format!(
                "<link rel=\"http://opds-spec.org/acquisition\" href=\"/opds/file/{}\" type=\"{mime}\" length=\"{}\"/>\n</entry>\n",
                enc(&i.id),
                i.bytes
            ));
        }
        out.push_str("</feed>\n");
        let mut r = reply(
            StatusCode::OK,
            "application/atom+xml;profile=opds-catalog;kind=acquisition; charset=utf-8",
            out,
        );
        r.headers_mut().insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("default-src 'none'"),
        );
        r
    }

    /// An EPUB's cover picture, for the catalogue.
    async fn cover(&self, w: &Who, id: &str) -> Response<Body> {
        match self.book(w, id).await.and_then(|i| i.cover) {
            Some(c) => self.read_entry(w, id, &c).await,
            None => problem(StatusCode::NOT_FOUND, "not_found", "no cover"),
        }
    }

    /// A file inside an EPUB: its pages, styles, pictures and fonts.
    async fn read_entry(&self, w: &Who, id: &str, entry: &str) -> Response<Body> {
        let Some(it) = self.book(w, id).await.filter(|i| i.kind == "epub") else {
            return problem(StatusCode::NOT_FOUND, "not_found", "no such book");
        };
        let Some(ctype) = epub::entry_type(entry) else {
            return problem(
                StatusCode::NOT_FOUND,
                "not_found",
                "not a file a book is read with",
            );
        };
        if entry
            .split('/')
            .any(|s| s.is_empty() || s == "." || s == "..")
            || entry.starts_with("META-INF/")
        {
            return problem(
                StatusCode::NOT_FOUND,
                "not_found",
                "no such file in the book",
            );
        }
        let Some(p) = self.path_of(&it.id) else {
            return problem(StatusCode::NOT_FOUND, "not_found", "no such book");
        };
        let e = entry.to_string();
        match tokio::task::spawn_blocking(move || epub::entry(&p, &e)).await {
            Ok(Ok(bytes)) => {
                let mut r = reply(StatusCode::OK, ctype, bytes);
                let h = r.headers_mut();
                h.insert(
                    header::CONTENT_SECURITY_POLICY,
                    HeaderValue::from_static(BOOK_CSP),
                );
                h.insert(
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("private, max-age=3600"),
                );
                h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
                h.insert("x-frame-options", HeaderValue::from_static("SAMEORIGIN"));
                r
            }
            _ => problem(
                StatusCode::NOT_FOUND,
                "not_found",
                "no such file in the book",
            ),
        }
    }

    async fn set_place(&self, w: &Who, body: &Value) -> Response<Body> {
        let (Some(id), Some(part), Some(at)) = (
            body["id"].as_str(),
            body["part"].as_u64(),
            body["at"].as_f64(),
        ) else {
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "id, part and at",
            );
        };
        let Some(it) = self
            .book(w, id)
            .await
            .filter(|i| i.kind == "epub" || i.kind == "audio")
        else {
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "not a book of the library",
            );
        };
        if w.profile.is_empty() || !at.is_finite() || at < 0.0 || part as usize >= it.parts.max(1) {
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "not a place in this book",
            );
        }
        let mut st = self.state.lock().await;
        let p = st.places.entry(w.profile.clone()).or_default();
        if body["finished"].as_bool() == Some(true) {
            p.remove(id);
        } else {
            p.remove(id);
            p.insert(
                id.to_string(),
                Place {
                    part: part as usize,
                    at: (at * 1000.0).round() / 1000.0,
                },
            );
            while p.len() > MAX_PLACES {
                let k = p.keys().next().cloned().unwrap();
                p.remove(&k);
            }
        }
        match st.save(&self.state_file) {
            Ok(()) => json_reply(StatusCode::OK, &json!({ "ok": true })),
            Err(e) => problem(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                &e.to_string(),
            ),
        }
    }

    async fn set_hidden(&self, w: &Who, body: &Value) -> Response<Body> {
        if !w.curate {
            return problem(
                StatusCode::FORBIDDEN,
                "permission_denied",
                "only the library's curator, over a secure connection",
            );
        }
        let (Some(id), Some(hide)) = (body["id"].as_str(), body["hidden"].as_bool()) else {
            return problem(StatusCode::BAD_REQUEST, "invalid_request", "id and hidden");
        };
        if self.book(w, id).await.is_none() {
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "not a book of the library",
            );
        }
        let mut st = self.state.lock().await;
        if hide {
            st.hidden.insert(id.to_string());
        } else {
            st.hidden.remove(id);
        }
        match st.save(&self.state_file) {
            Ok(()) => json_reply(StatusCode::OK, &json!({ "ok": true })),
            Err(e) => problem(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                &e.to_string(),
            ),
        }
    }

    /// A PDF (`/file/<id>`) or an audiobook's track (`/file/<id>/<track>`),
    /// by byte range.
    async fn file(
        &self,
        w: &Who,
        id: &str,
        track: &str,
        range: Option<&str>,
        head_only: bool,
    ) -> Response<Body> {
        let Some(it) = self.book(w, id).await else {
            return problem(StatusCode::NOT_FOUND, "not_found", "no such book");
        };
        let Some(base) = self.path_of(&it.id) else {
            return problem(StatusCode::NOT_FOUND, "not_found", "no such book");
        };
        let (p, mime) = match it.kind {
            "pdf" if track.is_empty() => (base, "application/pdf"),
            "epub" if track.is_empty() => (base, "application/epub+zip"),
            "audio" if !track.contains('/') && !track.starts_with('.') => match audio_type(track) {
                Some(m) => (base.join(track), m),
                None => return problem(StatusCode::NOT_FOUND, "not_found", "no such track"),
            },
            _ => return problem(StatusCode::NOT_FOUND, "not_found", "no such file"),
        };
        // links are never followed out of the folder
        match tokio::fs::symlink_metadata(&p).await {
            Ok(m) if m.is_file() => {}
            _ => return problem(StatusCode::NOT_FOUND, "not_found", "no such file"),
        }
        let Ok(mut f) = tokio::fs::File::open(&p).await else {
            return problem(StatusCode::NOT_FOUND, "not_found", "no such file");
        };
        let len = f.metadata().await.map(|m| m.len()).unwrap_or(0);
        let (status, start, end) = match range {
            None => (StatusCode::OK, 0, len.saturating_sub(1)),
            Some(r) => match byte_range(r, len) {
                Some((s, e)) => (StatusCode::PARTIAL_CONTENT, s, e),
                None => {
                    let mut resp = problem(
                        StatusCode::RANGE_NOT_SATISFIABLE,
                        "range",
                        "outside the file",
                    );
                    resp.headers_mut().insert(
                        header::CONTENT_RANGE,
                        HeaderValue::from_str(&format!("bytes */{len}")).unwrap(),
                    );
                    return resp;
                }
            },
        };
        let count = if len == 0 { 0 } else { end - start + 1 };
        let body: Body = if head_only || count == 0 {
            full(Bytes::new())
        } else {
            if f.seek(SeekFrom::Start(start)).await.is_err() {
                return problem(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal",
                    "cannot read the file",
                );
            }
            let stream = futures_util::stream::unfold((f, count), |(mut f, left)| async move {
                if left == 0 {
                    return None;
                }
                let mut buf = vec![0u8; (left.min(256 * 1024)) as usize];
                match f.read(&mut buf).await {
                    Ok(0) => None,
                    Ok(n) => {
                        buf.truncate(n);
                        Some((Ok(Frame::data(Bytes::from(buf))), (f, left - n as u64)))
                    }
                    Err(e) => Some((Err(e), (f, 0))),
                }
            });
            BodyExt::boxed(StreamBody::new(stream))
        };
        let mut r = Response::new(body);
        *r.status_mut() = status;
        let h = r.headers_mut();
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
        h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        h.insert(header::CONTENT_LENGTH, HeaderValue::from(count));
        h.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, max-age=3600"),
        );
        h.insert(
            "x-content-type-options",
            HeaderValue::from_static("nosniff"),
        );
        // a PDF opens in the browser's own viewer; no CSP `sandbox` here,
        // because browsers refuse to show a PDF in a sandboxed document
        if mime == "application/epub+zip" {
            let name = Path::new(&it.id)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let enc =
                percent_encoding::utf8_percent_encode(&name, percent_encoding::NON_ALPHANUMERIC);
            if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename*=UTF-8''{enc}")) {
                h.insert(header::CONTENT_DISPOSITION, v);
            }
        }
        if status == StatusCode::PARTIAL_CONTENT {
            h.insert(
                header::CONTENT_RANGE,
                HeaderValue::from_str(&format!("bytes {start}-{end}/{len}")).unwrap(),
            );
        }
        r
    }
}

/// A time as RFC 3339, UTC, to the second (the catalogue's `updated`).
pub fn rfc3339(t: SystemTime) -> String {
    let secs = t
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // civil from days (Howard Hinnant's algorithm)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Whether a write came from this app's own page: its `Origin` is the
/// host `deltd` says the person opened (`X-Forwarded-Host`).
fn same_origin(h: &HeaderMap) -> bool {
    let origin = h
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let host = h
        .get("x-forwarded-host")
        .or_else(|| h.get(header::HOST))
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let proto = h
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("http");
    !host.is_empty() && origin == format!("{proto}://{host}")
}

async fn read_json(req: Request<Incoming>) -> Result<Value, String> {
    if !req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/json"))
    {
        return Err("send JSON".into());
    }
    let b = http_body_util::Limited::new(req.into_body(), 16 * 1024)
        .collect()
        .await
        .map_err(|e| e.to_string())?
        .to_bytes();
    serde_json::from_slice(&b).map_err(|e| e.to_string())
}

/// Serve the app on `listen`.
pub async fn serve(app: Arc<Books>, listen: SocketAddr) -> std::io::Result<()> {
    let l = tokio::net::TcpListener::bind(listen).await?;
    eprintln!(
        "deltos-books: listening on {listen}, reading {}",
        app.root.display()
    );
    serve_on(app, l).await
}

/// Serve the app on a listener already bound (tests bind port 0).
pub async fn serve_on(app: Arc<Books>, l: tokio::net::TcpListener) -> std::io::Result<()> {
    loop {
        let (s, _) = l.accept().await?;
        let a = app.clone();
        tokio::spawn(async move {
            let svc = hyper::service::service_fn(move |r| a.clone().handle(r));
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(s), svc)
                .await;
        });
    }
}

/// The container's health check (a `FROM scratch` image has no `wget`).
pub async fn check(addr: &str) -> bool {
    let Ok(Ok(s)) =
        tokio::time::timeout(Duration::from_secs(5), tokio::net::TcpStream::connect(addr)).await
    else {
        return false;
    };
    let Ok((mut tx, link)) =
        hyper::client::conn::http1::handshake::<_, Full<Bytes>>(TokioIo::new(s)).await
    else {
        return false;
    };
    tokio::spawn(link);
    let req = Request::get("/.health")
        .header(header::HOST, addr)
        .body(Full::new(Bytes::new()))
        .unwrap();
    matches!(tokio::time::timeout(Duration::from_secs(5), tx.send_request(req)).await, Ok(Ok(r)) if r.status().is_success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_as_rfc3339() {
        use std::time::Duration;
        assert_eq!(rfc3339(SystemTime::UNIX_EPOCH), "1970-01-01T00:00:00Z");
        assert_eq!(
            rfc3339(SystemTime::UNIX_EPOCH + Duration::from_secs(1_796_960_096)),
            "2026-12-11T03:34:56Z"
        );
        assert_eq!(
            rfc3339(SystemTime::UNIX_EPOCH + Duration::from_secs(951_782_400)),
            "2000-02-29T00:00:00Z"
        );
    }

    #[test]
    fn sorts_as_a_person_would() {
        let mut v = vec!["Part 10.mp3", "Part 2.mp3", "part 1.mp3", "Intro.mp3"];
        v.sort_by(|a, b| natural(a, b));
        assert_eq!(v, ["Intro.mp3", "part 1.mp3", "Part 2.mp3", "Part 10.mp3"]);
    }

    #[test]
    fn ids_split_at_the_first_slash() {
        assert_eq!(
            split_id("Shelf%2Fa%20b.epub/OEBPS/ch%201.xhtml"),
            Some(("Shelf/a b.epub".into(), "OEBPS/ch 1.xhtml".into()))
        );
        assert_eq!(
            split_id("Shelf%2FBook"),
            Some(("Shelf/Book".into(), String::new()))
        );
    }
}
