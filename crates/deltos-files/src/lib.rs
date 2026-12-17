//! Files: a DeltOS add-on of our own (`docs/files.md`).
//!
//! Each person's own files on the hub. Who is asking comes from `deltd`'s
//! `X-DeltOS-*` headers only (`docs/addon-platform.md` §15): `deltd` already
//! let only people holding `files.use` through.

pub mod store;

use std::io::SeekFrom;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use http_body_util::{combinators::BoxBody, BodyExt, Full, StreamBody};
use hyper::body::{Bytes, Frame, Incoming};
use hyper::header::{self, HeaderMap, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use store::{Error, Item, Store};

pub type Body = BoxBody<Bytes, std::io::Error>;

pub const USE: &str = "files.use";
/// See everyone's use and set limits (secure only).
pub const MANAGE: &str = "files.manage";

/// What `deltd` says about who is asking.
#[derive(Debug, Clone, Default)]
pub struct Who {
    pub profile: String,
    pub name: String,
    pub may_use: bool,
    pub manage: bool,
}

pub fn who(h: &HeaderMap) -> Who {
    let get = |k: &str| {
        h.get(k)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string()
    };
    let secure = get("x-deltos-secure") == "1";
    let perms = get("x-deltos-permissions");
    let has = |p: &str| perms.split(',').any(|x| x.trim() == p);
    let name = percent_encoding::percent_decode_str(&get("x-deltos-name"))
        .decode_utf8_lossy()
        .into_owned();
    Who {
        profile: get("x-deltos-profile"),
        name,
        may_use: has(USE),
        manage: secure && has(MANAGE),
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

const INDEX: &str = include_str!("../web/index.html");
const APP_JS: &str = include_str!("../web/app.js");
const APP_CSS: &str = include_str!("../web/app.css");
const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; media-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";
/// A person's file runs nothing and loads nothing else (§3).
const FILE_CSP: &str =
    "default-src 'none'; img-src 'self'; media-src 'self'; style-src 'unsafe-inline'; sandbox";
/// A PDF's viewer will not run sandboxed; a PDF runs no script of the page's.
const PDF_CSP: &str = "default-src 'none'; img-src 'self'; style-src 'unsafe-inline'";

/// What a browser may open in place: the type, or `None` to download only.
pub fn inline_type(name: &str) -> Option<&'static str> {
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "pdf" => "application/pdf",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "m4a" | "aac" => "audio/mp4",
        "ogg" | "oga" => "audio/ogg",
        "opus" => "audio/ogg",
        "flac" => "audio/flac",
        "wav" => "audio/wav",
        "txt" | "md" | "csv" => "text/plain; charset=utf-8",
        _ => return None,
    })
}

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

/// Whether a write came from this app's own page.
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

fn ctype_is(h: &HeaderMap, want: &str) -> bool {
    h.get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with(want))
}

async fn read_body(req: Request<Incoming>, limit: usize) -> Result<Bytes, String> {
    http_body_util::Limited::new(req.into_body(), limit)
        .collect()
        .await
        .map(|c| c.to_bytes())
        .map_err(|_| "too large".to_string())
}

fn gib(b: i64) -> String {
    format!("{:.1} GiB", b as f64 / (1u64 << 30) as f64)
}

fn err(e: Error) -> Response<Body> {
    match e {
        Error::Invalid(m) => problem(StatusCode::BAD_REQUEST, "invalid_request", &m),
        Error::NotFound => problem(StatusCode::NOT_FOUND, "not_found", "no such file or folder"),
        Error::OverLimit { used, limit } => json_reply(
            StatusCode::INSUFFICIENT_STORAGE,
            &json!({ "error": { "code": "over_limit", "detail": format!("this would take you over your limit: you use {} of {}", gib(used), gib(limit)) }, "used": used, "limit": limit }),
        ),
        Error::BoxFull => problem(
            StatusCode::INSUFFICIENT_STORAGE,
            "box_full",
            "the hub is nearly full; ask your admin to make room",
        ),
        Error::WrongPart(at) => json_reply(
            StatusCode::CONFLICT,
            &json!({ "error": { "code": "wrong_part", "detail": format!("the next part starts at byte {at}") }, "received": at }),
        ),
        Error::Db(e) => problem(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            &e.to_string(),
        ),
        Error::Io(e) => problem(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            &e.to_string(),
        ),
    }
}

fn query(q: &str, key: &str) -> Option<String> {
    q.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        (k == key).then(|| {
            percent_encoding::percent_decode_str(&v.replace('+', " "))
                .decode_utf8_lossy()
                .into_owned()
        })
    })
}

/// A folder id from JSON: a number, or null / absent for the top.
fn folder_of(v: &Value) -> Result<Option<i64>, ()> {
    match v {
        Value::Null => Ok(None),
        Value::Number(n) => n.as_i64().map(Some).ok_or(()),
        _ => Err(()),
    }
}

pub struct Files {
    store: Mutex<Store>,
}

impl Files {
    pub fn new(store: Store) -> Arc<Files> {
        Arc::new(Files {
            store: Mutex::new(store),
        })
    }

    /// Drop old Bin items and unfinished uploads now and every hour.
    pub fn tidy_every_hour(self: &Arc<Self>) {
        let me = self.clone();
        tokio::spawn(async move {
            let mut t = tokio::time::interval(Duration::from_secs(3600));
            loop {
                t.tick().await;
                if let Err(e) = me.store.lock().unwrap().tidy(store::now()) {
                    eprintln!("deltos-files: tidying: {e:?}");
                }
            }
        });
    }

    pub async fn handle(
        self: Arc<Self>,
        req: Request<Incoming>,
    ) -> Result<Response<Body>, std::io::Error> {
        let path = req.uri().path().to_string();
        let q = req.uri().query().unwrap_or("").to_string();
        let method = req.method().clone();
        let w = who(req.headers());
        let segs: Vec<String> = path
            .trim_start_matches('/')
            .split('/')
            .map(|s| {
                percent_encoding::percent_decode_str(s)
                    .decode_utf8_lossy()
                    .into_owned()
            })
            .collect();
        let segs: Vec<&str> = segs.iter().map(String::as_str).collect();

        // the page itself and the health check need no one
        match (&method, segs.as_slice()) {
            (&Method::GET, [".health"]) => return Ok(reply(StatusCode::OK, "text/plain", "ok")),
            (&Method::GET, [""]) | (&Method::GET, ["index.html"]) => {
                let mut r = reply(StatusCode::OK, "text/html; charset=utf-8", INDEX);
                r.headers_mut().insert(
                    header::CONTENT_SECURITY_POLICY,
                    HeaderValue::from_static(CSP),
                );
                r.headers_mut()
                    .insert("referrer-policy", HeaderValue::from_static("no-referrer"));
                return Ok(r);
            }
            (&Method::GET, ["app.js"]) => {
                return Ok(reply(
                    StatusCode::OK,
                    "text/javascript; charset=utf-8",
                    APP_JS,
                ))
            }
            (&Method::GET, ["app.css"]) => {
                return Ok(reply(StatusCode::OK, "text/css; charset=utf-8", APP_CSS))
            }
            _ => {}
        }
        if !w.may_use || w.profile.is_empty() {
            return Ok(problem(
                StatusCode::FORBIDDEN,
                "permission_denied",
                "you may not use Files",
            ));
        }
        let writing = !matches!(method, Method::GET | Method::HEAD);
        if writing && !same_origin(req.headers()) {
            return Ok(problem(
                StatusCode::FORBIDDEN,
                "cross_site",
                "a change must come from this page",
            ));
        }
        let me = w.profile.as_str();
        let manage_only = || {
            problem(
                StatusCode::FORBIDDEN,
                "permission_denied",
                "only an admin over a secure connection may do this",
            )
        };

        // a file's bytes: streamed, with ranges
        match (&method, segs.as_slice()) {
            (&Method::GET | &Method::HEAD, ["f", id, ..]) => {
                let Ok(id) = id.parse::<i64>() else {
                    return Ok(err(Error::NotFound));
                };
                let found = self.store.lock().unwrap().file_path(me, id);
                return Ok(match found {
                    Ok((it, p)) => {
                        send_file(&it, p, req.headers(), &q, method == Method::HEAD).await
                    }
                    Err(e) => err(e),
                });
            }
            (&Method::GET | &Method::HEAD, ["s", token, "f", id, ..]) => {
                let Ok(id) = id.parse::<i64>() else {
                    return Ok(err(Error::NotFound));
                };
                let found = {
                    let s = self.store.lock().unwrap();
                    s.follow(token).and_then(|(owner, top)| {
                        if s.in_link(&owner, top.id, id)? {
                            s.file_path(&owner, id)
                        } else {
                            Err(Error::NotFound)
                        }
                    })
                };
                return Ok(match found {
                    Ok((it, p)) => {
                        send_file(&it, p, req.headers(), &q, method == Method::HEAD).await
                    }
                    Err(e) => err(e),
                });
            }
            (&Method::PUT, ["api", "uploads", id]) => {
                if !ctype_is(req.headers(), "application/octet-stream") {
                    return Ok(problem(
                        StatusCode::BAD_REQUEST,
                        "invalid_request",
                        "send the part as application/octet-stream",
                    ));
                }
                let Some(at) = query(&q, "at").and_then(|a| a.parse::<i64>().ok()) else {
                    return Ok(problem(StatusCode::BAD_REQUEST, "invalid_request", "at"));
                };
                let id = id.to_string();
                let bytes = match read_body(req, store::MAX_PART).await {
                    Ok(b) => b,
                    Err(_) => {
                        return Ok(problem(
                            StatusCode::PAYLOAD_TOO_LARGE,
                            "too_large",
                            "a part is at most 8 MiB",
                        ))
                    }
                };
                let r = self.store.lock().unwrap().write_part(me, &id, at, &bytes);
                return Ok(match r {
                    Ok(u) => json_reply(StatusCode::OK, &json!(u)),
                    Err(e) => err(e),
                });
            }
            _ => {}
        }

        let body = if writing && method != Method::DELETE {
            if !ctype_is(req.headers(), "application/json") {
                return Ok(problem(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "send JSON",
                ));
            }
            match read_body(req, 64 * 1024)
                .await
                .map(|b| serde_json::from_slice::<Value>(&b))
            {
                Ok(Ok(v)) => v,
                _ => {
                    return Ok(problem(
                        StatusCode::BAD_REQUEST,
                        "invalid_request",
                        "send JSON",
                    ))
                }
            }
        } else {
            Value::Null
        };
        let mut s = self.store.lock().unwrap();
        let ok = |v: Value| json_reply(StatusCode::OK, &v);
        let out = |r: Result<Value, Error>| r.map(ok).unwrap_or_else(err);
        Ok(match (&method, segs.as_slice()) {
            (&Method::GET, ["api", "me"]) => {
                let _ = s.seen(me, &w.name);
                out(s
                    .usage(me)
                    .map(|u| json!({ "name": w.name, "manage": w.manage, "usage": u })))
            }
            (&Method::GET, ["api", "items"]) => {
                let folder = match query(&q, "folder").filter(|f| !f.is_empty()) {
                    None => None,
                    Some(f) => match f.parse::<i64>() {
                        Ok(f) => Some(f),
                        Err(_) => return Ok(err(Error::NotFound)),
                    },
                };
                out((|| {
                    Ok(json!({
                        "folder": folder,
                        "path": s.path(me, folder)?,
                        "items": s.list(me, folder)?,
                        "usage": s.usage(me)?,
                    }))
                })())
            }
            (&Method::GET, ["api", "folders"]) => {
                out(s.folders(me).map(|f| json!({ "folders": f })))
            }
            (&Method::POST, ["api", "folders"]) => {
                let (Ok(parent), Some(name)) = (folder_of(&body["parent"]), body["name"].as_str())
                else {
                    return Ok(problem(
                        StatusCode::BAD_REQUEST,
                        "invalid_request",
                        "parent and name",
                    ));
                };
                match s.make_folder(me, parent, name) {
                    Ok(it) => json_reply(StatusCode::CREATED, &json!(it)),
                    Err(e) => err(e),
                }
            }
            (&Method::PATCH, ["api", "items", id]) => {
                let Ok(id) = id.parse::<i64>() else {
                    return Ok(err(Error::NotFound));
                };
                let parent = match body.get("parent") {
                    None => None,
                    Some(v) => match folder_of(v) {
                        Ok(p) => Some(p),
                        Err(()) => {
                            return Ok(problem(
                                StatusCode::BAD_REQUEST,
                                "invalid_request",
                                "parent",
                            ))
                        }
                    },
                };
                out(s
                    .change(me, id, body["name"].as_str(), parent)
                    .map(|it| json!(it)))
            }
            (&Method::DELETE, ["api", "items", id]) => {
                let Ok(id) = id.parse::<i64>() else {
                    return Ok(err(Error::NotFound));
                };
                out(s.bin(me, id).map(|()| json!({ "in_bin": true })))
            }
            (&Method::GET, ["api", "bin"]) => out(s
                .bin_list(me)
                .map(|l| json!({ "items": l, "days": store::BIN_DAYS }))),
            (&Method::POST, ["api", "bin", id, "restore"]) => {
                let Ok(id) = id.parse::<i64>() else {
                    return Ok(err(Error::NotFound));
                };
                out(s.restore(me, id).map(|it| json!(it)))
            }
            (&Method::DELETE, ["api", "bin", id]) => {
                let Ok(id) = id.parse::<i64>() else {
                    return Ok(err(Error::NotFound));
                };
                out(s.purge(me, id).map(|()| json!({ "gone": true })))
            }
            (&Method::DELETE, ["api", "bin"]) => out(s.empty_bin(me).map(|n| json!({ "gone": n }))),
            (&Method::GET, ["api", "uploads"]) => out(s
                .uploads(me)
                .map(|u| json!({ "uploads": u, "part": store::MAX_PART }))),
            (&Method::POST, ["api", "uploads"]) => {
                let (Ok(parent), Some(name), Some(size)) = (
                    folder_of(&body["parent"]),
                    body["name"].as_str(),
                    body["size"].as_i64(),
                ) else {
                    return Ok(problem(
                        StatusCode::BAD_REQUEST,
                        "invalid_request",
                        "parent, name and size",
                    ));
                };
                let _ = s.seen(me, &w.name);
                match s.start_upload(me, parent, name, size) {
                    Ok(u) => json_reply(
                        StatusCode::CREATED,
                        &json!({ "upload": u, "part": store::MAX_PART }),
                    ),
                    Err(e) => err(e),
                }
            }
            (&Method::POST, ["api", "uploads", id, "done"]) => {
                out(s.finish_upload(me, id).map(|it| json!(it)))
            }
            (&Method::DELETE, ["api", "uploads", id]) => {
                out(s.cancel_upload(me, id).map(|()| json!({ "stopped": true })))
            }
            (&Method::GET, ["api", "links"]) => out(s.links(me).map(|l| json!({ "links": l }))),
            (&Method::POST, ["api", "links"]) => {
                let Some(id) = body["item"].as_i64() else {
                    return Ok(problem(StatusCode::BAD_REQUEST, "invalid_request", "item"));
                };
                match s.make_link(me, id) {
                    Ok(t) => json_reply(StatusCode::CREATED, &json!({ "token": t })),
                    Err(e) => err(e),
                }
            }
            (&Method::DELETE, ["api", "links", id]) => {
                out(s.stop_link(me, id).map(|()| json!({ "stopped": true })))
            }
            (&Method::GET, ["api", "s", token]) => out((|| {
                let (owner, top) = s.follow(token)?;
                let from = s
                    .people()?
                    .into_iter()
                    .find(|p| p.profile == owner)
                    .map(|p| p.name)
                    .unwrap_or_default();
                let at = match query(&q, "folder").and_then(|f| f.parse::<i64>().ok()) {
                    Some(f) if s.in_link(&owner, top.id, f)? => f,
                    Some(_) => return Err(Error::NotFound),
                    None => top.id,
                };
                let at_item = s.path(&owner, Some(at))?;
                // the path shown starts at what the link points to
                let from_top: Vec<_> = at_item
                    .iter()
                    .skip_while(|c| c.id != top.id)
                    .cloned()
                    .collect();
                let items: Vec<Item> = if top.folder {
                    s.list(&owner, Some(at))?
                } else {
                    vec![top.clone()]
                };
                Ok(json!({ "from": from, "top": top, "path": from_top, "items": items }))
            })()),
            (&Method::GET, ["api", "admin"]) => {
                if !w.manage {
                    return Ok(manage_only());
                }
                let (total, free, reserve) = s.disk();
                out((|| {
                    Ok(json!({
                        "default_limit": s.default_limit()?,
                        "disk": { "total": total, "free": free, "reserve": reserve },
                        "people": s.people()?,
                    }))
                })())
            }
            (&Method::PUT, ["api", "admin", "default"]) => {
                if !w.manage {
                    return Ok(manage_only());
                }
                let Some(l) = body["limit"].as_i64() else {
                    return Ok(problem(StatusCode::BAD_REQUEST, "invalid_request", "limit"));
                };
                out(s
                    .set_default_limit(l)
                    .map(|()| json!({ "default_limit": l })))
            }
            (&Method::PUT, ["api", "admin", "people", profile]) => {
                if !w.manage {
                    return Ok(manage_only());
                }
                let l = match &body["limit"] {
                    Value::Null => None,
                    v => match v.as_i64() {
                        Some(l) => Some(l),
                        None => {
                            return Ok(problem(StatusCode::BAD_REQUEST, "invalid_request", "limit"))
                        }
                    },
                };
                out(s.set_limit(profile, l).map(|()| json!({ "limit": l })))
            }
            _ => problem(StatusCode::NOT_FOUND, "not_found", "nothing here"),
        })
    }
}

fn disposition(kind: &str, name: &str) -> HeaderValue {
    // a plain fallback name and the real one, RFC 6266 / 5987
    let plain: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || " .-_()".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let enc = percent_encoding::utf8_percent_encode(name, percent_encoding::NON_ALPHANUMERIC);
    HeaderValue::from_str(&format!(
        "{kind}; filename=\"{plain}\"; filename*=UTF-8''{enc}"
    ))
    .unwrap_or(HeaderValue::from_static("attachment"))
}

async fn send_file(
    it: &Item,
    p: PathBuf,
    h: &HeaderMap,
    q: &str,
    head_only: bool,
) -> Response<Body> {
    let Ok(mut f) = tokio::fs::File::open(&p).await else {
        return err(Error::NotFound);
    };
    let len = f.metadata().await.map(|m| m.len()).unwrap_or(0);
    let range = h.get(header::RANGE).and_then(|v| v.to_str().ok());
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
            let mut buf = vec![0u8; left.min(256 * 1024) as usize];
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
    let download = query(q, "download").is_some();
    let inline = if download {
        None
    } else {
        inline_type(&it.name)
    };
    let mut r = Response::new(body);
    *r.status_mut() = status;
    let hh = r.headers_mut();
    match inline {
        Some(t) => {
            hh.insert(header::CONTENT_TYPE, HeaderValue::from_static(t));
            hh.insert(header::CONTENT_DISPOSITION, disposition("inline", &it.name));
            let csp = if t == "application/pdf" {
                PDF_CSP
            } else {
                FILE_CSP
            };
            hh.insert(
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static(csp),
            );
        }
        None => {
            hh.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            );
            hh.insert(
                header::CONTENT_DISPOSITION,
                disposition("attachment", &it.name),
            );
            hh.insert(
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static(FILE_CSP),
            );
        }
    }
    hh.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    hh.insert(header::CONTENT_LENGTH, HeaderValue::from(count));
    hh.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
    hh.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    hh.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    if status == StatusCode::PARTIAL_CONTENT {
        hh.insert(
            header::CONTENT_RANGE,
            HeaderValue::from_str(&format!("bytes {start}-{end}/{len}")).unwrap(),
        );
    }
    r
}

/// Serve Files on a listener already bound.
pub async fn serve_on(app: Arc<Files>, l: tokio::net::TcpListener) -> std::io::Result<()> {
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

pub async fn serve(app: Arc<Files>, listen: SocketAddr) -> std::io::Result<()> {
    let l = tokio::net::TcpListener::bind(listen).await?;
    eprintln!("deltos-files: listening on {listen}");
    app.tidy_every_hour();
    serve_on(app, l).await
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
