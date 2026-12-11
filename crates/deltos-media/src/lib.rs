//! Video and music: a DeltOS add-on of our own (`docs/media-hub.md`).
//!
//! It lists the videos and music in the folders the admin gave it from
//! drives (`/media/video`, `/media/music`: the box-filled `drives` volume,
//! read-only) and plays them in the browser's own player. Nothing is
//! converted on the box, so there is no `ffmpeg`: files go in as formats
//! every browser plays, and the converter on a computer makes them so.
//!
//! Who is asking comes from `deltd`'s `X-DeltOS-*` headers only
//! (`docs/addon-platform.md` §15): `deltd` already let only people holding
//! `media.watch` through. Each person's place in each file is kept under
//! their profile id, so "carry on" is theirs alone. Whoever holds
//! `media.curate` over a secure session may hide a file from the lists
//! (the files on the drive are never changed).

use std::collections::{BTreeMap, BTreeSet};
use std::io::SeekFrom;
use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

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

/// May hide and show files again (secure only, seeded to `teacher`).
pub const CURATE: &str = "media.curate";
/// The two kinds, and the folder each is under in `/media`.
pub const KINDS: [&str; 2] = ["video", "music"];
/// Most files listed per kind: a bound on the walk, not a measurement.
pub const MAX_FILES: usize = 20_000;
/// How long a walk of the folders is reused.
const FRESH: Duration = Duration::from_secs(10);

/// What a browser plays, by file ending, with the type it is served as.
/// Anything else is listed as "not playable here" with what to do.
pub fn media_type(name: &str) -> Option<(&'static str, &'static str)> {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase())?;
    Some(match ext.as_str() {
        "mp4" | "m4v" => ("video", "video/mp4"),
        "webm" => ("video", "video/webm"),
        "mp3" => ("music", "audio/mpeg"),
        "m4a" | "aac" => ("music", "audio/mp4"),
        "opus" | "ogg" | "oga" => ("music", "audio/ogg"),
        "flac" => ("music", "audio/flac"),
        "wav" => ("music", "audio/wav"),
        _ => return None,
    })
}

/// Files a person may have expected to play, named so the list can say why
/// not ("convert it with the converter first").
fn other_media(name: &str) -> bool {
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "mkv"
            | "avi"
            | "mov"
            | "wmv"
            | "flv"
            | "mpg"
            | "mpeg"
            | "ts"
            | "3gp"
            | "wma"
            | "aiff"
            | "aif"
            | "ape"
    )
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Item {
    /// `video/<folder>/<path>`: the id everywhere.
    pub id: String,
    pub kind: &'static str,
    /// The name shown: the file's name without its ending.
    pub title: String,
    /// The folder the admin gave, and any folders inside it.
    pub folder: String,
    pub bytes: u64,
    /// The type it is served as; `None` when a browser cannot play it.
    pub mime: Option<&'static str>,
    /// A `.vtt` beside it with the same name: captions.
    pub captions: bool,
}

/// The app's own small state, in its data volume.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct State {
    /// Files the curator hid.
    #[serde(default)]
    pub hidden: BTreeSet<String>,
    /// profile id → file id → seconds in.
    #[serde(default)]
    pub places: BTreeMap<String, BTreeMap<String, f64>>,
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
        let tmp = p.with_extension("json.new");
        std::fs::write(&tmp, serde_json::to_vec(self).unwrap())?;
        std::fs::rename(&tmp, p)
    }
}

/// The app.
pub struct Media {
    /// `/media`: `video/` and `music/` under it.
    pub root: PathBuf,
    /// `/data/state.json`.
    pub state_file: PathBuf,
    state: Mutex<State>,
    walk: Mutex<Option<(Instant, Vec<Item>)>>,
}

/// A path inside a folder, made of plain parts only.
fn safe_rel(rel: &str) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for c in Path::new(rel).components() {
        match c {
            Component::Normal(x) => {
                let s = x.to_str()?;
                if s.starts_with('.') {
                    return None;
                }
                out.push(x)
            }
            _ => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

fn walk(root: &Path) -> Vec<Item> {
    let mut items = Vec::new();
    for kind in KINDS {
        let base = root.join(kind);
        let mut stack = vec![base.clone()];
        let mut n = 0;
        while let Some(dir) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut entries: Vec<_> = rd.flatten().collect();
            entries.sort_by_key(|e| e.file_name());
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
                let playable = media_type(&name);
                if playable.is_none() && !other_media(&name) {
                    continue;
                }
                n += 1;
                if n > MAX_FILES {
                    break;
                }
                let rel = e
                    .path()
                    .strip_prefix(&base)
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let folder = Path::new(&rel)
                    .parent()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let stem = name
                    .rsplit_once('.')
                    .map(|(s, _)| s)
                    .unwrap_or(&name)
                    .to_string();
                let captions = e.path().with_extension("vtt").is_file();
                items.push(Item {
                    id: format!("{kind}/{rel}"),
                    kind,
                    title: stem,
                    folder,
                    bytes: e.metadata().map(|m| m.len()).unwrap_or(0),
                    mime: playable.map(|(_, m)| m),
                    captions,
                });
            }
        }
    }
    items.sort_by(|a, b| {
        (a.kind, &a.folder, a.title.to_lowercase()).cmp(&(
            b.kind,
            &b.folder,
            b.title.to_lowercase(),
        ))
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
const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; media-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";

/// One `Range: bytes=` asked for, against a file of `len` bytes: the first
/// and last byte, or `None` when it cannot be met (416).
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

impl Media {
    pub fn new(root: PathBuf, data: PathBuf) -> Arc<Media> {
        let state_file = data.join("state.json");
        let state = State::load(&state_file);
        Arc::new(Media {
            root,
            state_file,
            state: Mutex::new(state),
            walk: Mutex::new(None),
        })
    }

    /// Every file in the folders, walked again at most every 10 s.
    pub async fn items(&self) -> Vec<Item> {
        let mut w = self.walk.lock().await;
        if let Some((at, items)) = w.as_ref() {
            if at.elapsed() < FRESH {
                return items.clone();
            }
        }
        let root = self.root.clone();
        let items = tokio::task::spawn_blocking(move || walk(&root))
            .await
            .unwrap_or_default();
        *w = Some((Instant::now(), items.clone()));
        items
    }

    /// The file behind an id, if it is one the list has.
    fn file_of(&self, id: &str) -> Option<PathBuf> {
        let (kind, rel) = id.split_once('/')?;
        if !KINDS.contains(&kind) {
            return None;
        }
        Some(self.root.join(kind).join(safe_rel(rel)?))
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
            ("GET" | "HEAD", p) if p.starts_with("/file/") => {
                let id = percent_encoding::percent_decode_str(&p["/file/".len()..])
                    .decode_utf8_lossy()
                    .into_owned();
                let range = req
                    .headers()
                    .get(header::RANGE)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string);
                self.file(&w, &id, range.as_deref(), method == Method::HEAD)
                    .await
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
                v["place"] = json!(places.and_then(|p| p.get(&i.id)).copied());
                v["hidden"] = json!(st.hidden.contains(&i.id));
                v
            })
            .collect();
        json_reply(
            StatusCode::OK,
            &json!({ "items": list, "you": { "name": w.name, "curate": w.curate }, "folders_given": self.folders_given() }),
        )
    }

    /// Whether the admin has given any folder at all (to say so when not).
    fn folders_given(&self) -> bool {
        KINDS.iter().any(|k| {
            std::fs::read_dir(self.root.join(k))
                .map(|mut r| r.next().is_some())
                .unwrap_or(false)
        })
    }

    async fn set_place(&self, w: &Who, body: &Value) -> Response<Body> {
        let (Some(id), Some(secs)) = (body["id"].as_str(), body["seconds"].as_f64()) else {
            return problem(StatusCode::BAD_REQUEST, "invalid_request", "id and seconds");
        };
        if w.profile.is_empty() || !secs.is_finite() || secs < 0.0 || self.file_of(id).is_none() {
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "not a file of the library",
            );
        }
        let mut st = self.state.lock().await;
        let p = st.places.entry(w.profile.clone()).or_default();
        // near the start or the end there is nothing to carry on from
        if secs < 5.0 || body["finished"].as_bool() == Some(true) {
            p.remove(id);
        } else {
            p.insert(id.to_string(), (secs * 10.0).round() / 10.0);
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
        if self.file_of(id).is_none() {
            return problem(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "not a file of the library",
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

    async fn file(
        &self,
        w: &Who,
        id: &str,
        range: Option<&str>,
        head_only: bool,
    ) -> Response<Body> {
        let captions = id.ends_with(".vtt");
        let Some(p) = self.file_of(id) else {
            return problem(StatusCode::NOT_FOUND, "not_found", "no such file");
        };
        let mime =
            if captions {
                "text/vtt; charset=utf-8"
            } else {
                match media_type(id) {
                    Some((_, m)) => m,
                    None => return problem(
                        StatusCode::UNSUPPORTED_MEDIA_TYPE,
                        "not_playable",
                        "a browser cannot play this file; make it MP4 or WebM with the converter",
                    ),
                }
            };
        // a hidden file is not served to anyone but the curator
        let hidden_id = if captions {
            id.trim_end_matches(".vtt").to_string()
        } else {
            id.to_string()
        };
        if !w.curate
            && self.state.lock().await.hidden.iter().any(|h| {
                h == &hidden_id || h.rsplit_once('.').map(|(s, _)| s) == Some(hidden_id.as_str())
            })
        {
            return problem(StatusCode::NOT_FOUND, "not_found", "no such file");
        }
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
        if status == StatusCode::PARTIAL_CONTENT {
            h.insert(
                header::CONTENT_RANGE,
                HeaderValue::from_str(&format!("bytes {start}-{end}/{len}")).unwrap(),
            );
        }
        r
    }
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
pub async fn serve(app: Arc<Media>, listen: SocketAddr) -> std::io::Result<()> {
    let l = tokio::net::TcpListener::bind(listen).await?;
    eprintln!(
        "deltos-media: listening on {listen}, reading {}",
        app.root.display()
    );
    serve_on(app, l).await
}

/// Serve the app on a listener already bound (tests bind port 0).
pub async fn serve_on(app: Arc<Media>, l: tokio::net::TcpListener) -> std::io::Result<()> {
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
