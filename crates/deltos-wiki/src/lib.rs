//! Wiki: a DeltOS add-on of our own (`docs/wiki.md`).
//!
//! Pages a class writes together, in Markdown, every version kept with who
//! made it. Who is asking comes from `deltd`'s `X-DeltOS-*` headers only
//! (`docs/addon-platform.md` §15): `deltd` already let only people holding
//! `wiki.read` through.

pub mod render;
pub mod store;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use http_body_util::{combinators::BoxBody, BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::header::{self, HeaderMap, HeaderValue};
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};

use store::{Author, Error, Store};

pub type Body = BoxBody<Bytes, std::io::Error>;

pub const READ: &str = "wiki.read";
pub const EDIT: &str = "wiki.edit";
/// Lock, unlock, remove and bring back pages (secure only).
pub const MANAGE: &str = "wiki.manage";

/// What `deltd` says about who is asking.
#[derive(Debug, Clone, Default)]
pub struct Who {
    pub profile: String,
    pub name: String,
    pub edit: bool,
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
        edit: has(EDIT),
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
const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";

pub struct Wiki {
    store: Mutex<Store>,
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

async fn read_json(req: Request<Incoming>) -> Result<Value, String> {
    if !req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/json"))
    {
        return Err("send JSON".into());
    }
    let limit = store::MAX_BODY + 16 * 1024;
    let b = http_body_util::Limited::new(req.into_body(), limit)
        .collect()
        .await
        .map_err(|_| "too large".to_string())?
        .to_bytes();
    serde_json::from_slice(&b).map_err(|e| e.to_string())
}

fn err(e: Error) -> Response<Body> {
    match e {
        Error::Invalid(m) => problem(StatusCode::BAD_REQUEST, "invalid_request", &m),
        Error::NotFound => problem(StatusCode::NOT_FOUND, "not_found", "no such page"),
        Error::Forbidden(m) => problem(StatusCode::FORBIDDEN, "permission_denied", &m),
        Error::Full => problem(
            StatusCode::INSUFFICIENT_STORAGE,
            "full",
            "the wiki has as many pages as it keeps",
        ),
        Error::Conflict(p) => json_reply(
            StatusCode::CONFLICT,
            &json!({ "error": { "code": "changed", "detail": "someone saved this page while you were writing" }, "page": *p }),
        ),
        Error::Db(e) => problem(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            &e.to_string(),
        ),
    }
}

impl Wiki {
    pub fn new(store: Store) -> Arc<Wiki> {
        Arc::new(Wiki {
            store: Mutex::new(store),
        })
    }

    fn page_json(&self, s: &Store, p: &store::Page) -> Value {
        let html = render::html(&p.body, &|n| s.exists(n));
        let mut v = serde_json::to_value(p).unwrap();
        v["html"] = json!(html);
        v
    }

    pub async fn handle(
        self: Arc<Self>,
        req: Request<Incoming>,
    ) -> Result<Response<Body>, std::io::Error> {
        let path = req.uri().path().to_string();
        let query = req.uri().query().unwrap_or("").to_string();
        let method = req.method().as_str().to_string();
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
        let writing = !matches!(method.as_str(), "GET" | "HEAD");
        if writing {
            // a change comes from this app's own page, by someone who may write
            if !same_origin(req.headers()) {
                return Ok(problem(
                    StatusCode::FORBIDDEN,
                    "cross_site",
                    "a change must come from this page",
                ));
            }
            if !w.edit || w.profile.is_empty() {
                return Ok(problem(
                    StatusCode::FORBIDDEN,
                    "permission_denied",
                    "you may read this wiki, not change it",
                ));
            }
        }
        let body = if writing && method != "DELETE" {
            match read_json(req).await {
                Ok(v) => v,
                Err(e) => return Ok(problem(StatusCode::BAD_REQUEST, "invalid_request", &e)),
            }
        } else {
            Value::Null
        };
        let a = Author {
            profile: w.profile.clone(),
            name: if w.name.is_empty() {
                "Someone".into()
            } else {
                w.name.clone()
            },
        };
        let manage_only = || {
            problem(
                StatusCode::FORBIDDEN,
                "permission_denied",
                "only a teacher over a secure connection may do this",
            )
        };
        let mut s = self.store.lock().unwrap();
        Ok(match (method.as_str(), segs.as_slice()) {
            ("GET", [".health"]) => reply(StatusCode::OK, "text/plain", "ok"),
            ("GET", [""]) | ("GET", ["index.html"]) => {
                let mut r = reply(StatusCode::OK, "text/html; charset=utf-8", INDEX);
                r.headers_mut().insert(
                    header::CONTENT_SECURITY_POLICY,
                    HeaderValue::from_static(CSP),
                );
                r.headers_mut()
                    .insert("referrer-policy", HeaderValue::from_static("no-referrer"));
                r
            }
            ("GET", ["app.js"]) => reply(StatusCode::OK, "text/javascript; charset=utf-8", APP_JS),
            ("GET", ["app.css"]) => reply(StatusCode::OK, "text/css; charset=utf-8", APP_CSS),
            ("GET", ["api", "me"]) => json_reply(
                StatusCode::OK,
                &json!({ "name": w.name, "edit": w.edit, "manage": w.manage }),
            ),
            ("GET", ["api", "pages"]) => match s.list(w.manage) {
                Ok(l) => json_reply(StatusCode::OK, &json!({ "pages": l })),
                Err(e) => err(e),
            },
            ("POST", ["api", "pages"]) => {
                let (Some(title), Some(text)) = (body["title"].as_str(), body["body"].as_str())
                else {
                    return Ok(problem(
                        StatusCode::BAD_REQUEST,
                        "invalid_request",
                        "title and body",
                    ));
                };
                match s.create(title, text, &a, body["note"].as_str().unwrap_or("")) {
                    Ok(name) => json_reply(StatusCode::CREATED, &json!({ "name": name })),
                    Err(e) => err(e),
                }
            }
            ("GET", ["api", "pages", name]) => match s.page(name, w.manage) {
                Ok(p) => json_reply(StatusCode::OK, &self.page_json(&s, &p)),
                Err(e) => err(e),
            },
            ("PUT", ["api", "pages", name]) => {
                let (Some(title), Some(text), Some(base)) = (
                    body["title"].as_str(),
                    body["body"].as_str(),
                    body["base_rev"].as_i64(),
                ) else {
                    return Ok(problem(
                        StatusCode::BAD_REQUEST,
                        "invalid_request",
                        "title, body and base_rev",
                    ));
                };
                let change = store::Change {
                    title,
                    body: text,
                    note: body["note"].as_str().unwrap_or(""),
                };
                match s.save(name, base, &change, &a, w.manage) {
                    Ok(p) => json_reply(StatusCode::OK, &self.page_json(&s, &p)),
                    Err(e) => err(e),
                }
            }
            ("DELETE", ["api", "pages", name]) => {
                if !w.manage {
                    return Ok(manage_only());
                }
                match s.set_removed(name, true) {
                    Ok(()) => json_reply(StatusCode::OK, &json!({ "removed": true })),
                    Err(e) => err(e),
                }
            }
            ("POST", ["api", "pages", name, "bring-back"]) => {
                if !w.manage {
                    return Ok(manage_only());
                }
                match s.set_removed(name, false) {
                    Ok(()) => json_reply(StatusCode::OK, &json!({ "removed": false })),
                    Err(e) => err(e),
                }
            }
            ("PUT", ["api", "pages", name, "lock"]) => {
                if !w.manage {
                    return Ok(manage_only());
                }
                let Some(l) = body["locked"].as_bool() else {
                    return Ok(problem(
                        StatusCode::BAD_REQUEST,
                        "invalid_request",
                        "locked",
                    ));
                };
                match s.set_locked(name, l) {
                    Ok(()) => json_reply(StatusCode::OK, &json!({ "locked": l })),
                    Err(e) => err(e),
                }
            }
            ("GET", ["api", "pages", name, "history"]) => match s.history(name, w.manage) {
                Ok(v) => json_reply(StatusCode::OK, &json!({ "versions": v })),
                Err(e) => err(e),
            },
            ("GET", ["api", "pages", name, "versions", rev]) => {
                let Ok(rev) = rev.parse::<i64>() else {
                    return Ok(problem(
                        StatusCode::NOT_FOUND,
                        "not_found",
                        "no such version",
                    ));
                };
                match s.version(name, rev, w.manage) {
                    Ok((title, text)) => {
                        let html = render::html(&text, &|n| s.exists(n));
                        json_reply(
                            StatusCode::OK,
                            &json!({ "rev": rev, "title": title, "body": text, "html": html }),
                        )
                    }
                    Err(e) => err(e),
                }
            }
            ("POST", ["api", "pages", name, "restore"]) => {
                let (Some(rev), Some(base)) = (body["rev"].as_i64(), body["base_rev"].as_i64())
                else {
                    return Ok(problem(
                        StatusCode::BAD_REQUEST,
                        "invalid_request",
                        "rev and base_rev",
                    ));
                };
                match s.restore(name, rev, base, &a, w.manage) {
                    Ok(p) => json_reply(StatusCode::OK, &self.page_json(&s, &p)),
                    Err(e) => err(e),
                }
            }
            ("POST", ["api", "preview"]) => {
                let Some(text) = body["body"].as_str() else {
                    return Ok(problem(StatusCode::BAD_REQUEST, "invalid_request", "body"));
                };
                json_reply(
                    StatusCode::OK,
                    &json!({ "html": render::html(text, &|n| s.exists(n)) }),
                )
            }
            ("GET", ["api", "search"]) => {
                let q = query
                    .split('&')
                    .find_map(|kv| kv.strip_prefix("q="))
                    .unwrap_or("");
                let q = percent_encoding::percent_decode_str(&q.replace('+', " "))
                    .decode_utf8_lossy()
                    .into_owned();
                match s.search(&q) {
                    Ok(h) => json_reply(StatusCode::OK, &json!({ "hits": h })),
                    Err(e) => err(e),
                }
            }
            _ => problem(StatusCode::NOT_FOUND, "not_found", "nothing here"),
        })
    }
}

/// Serve the wiki on a listener already bound.
pub async fn serve_on(app: Arc<Wiki>, l: tokio::net::TcpListener) -> std::io::Result<()> {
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

pub async fn serve(app: Arc<Wiki>, listen: SocketAddr) -> std::io::Result<()> {
    let l = tokio::net::TcpListener::bind(listen).await?;
    eprintln!("deltos-wiki: listening on {listen}");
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
