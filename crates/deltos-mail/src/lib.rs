//! Email: a DeltOS add-on of our own (`docs/mail.md`).
//!
//! Letters between the hub's people, with no SMTP at all (§2). Who is
//! asking comes from `deltd`'s `X-DeltOS-*` headers only
//! (`docs/addon-platform.md` §15); who else exists comes from the directory
//! `deltd` sends to `/.deltos/directory` (`docs/messages.md` §2.1), a path
//! no browser can reach.

pub mod store;

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use http_body_util::{combinators::BoxBody, BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::header::{self, HeaderMap, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};

use store::{Error, Me, Store};

pub type Body = BoxBody<Bytes, std::io::Error>;

pub const USE: &str = "mail.use";
/// Write to anyone on the hub, and to a whole class.
pub const ANYONE: &str = "mail.anyone";
/// See reported letters and act on them (secure only).
pub const MODERATE: &str = "mail.moderate";

/// How long `GET /api/events` waits for something new (under `deltd`'s 60 s).
pub const EVENTS_WAIT: Duration = Duration::from_secs(25);
/// Writes a person may make in a minute (§5).
pub const WRITES_A_MINUTE: usize = 30;
/// The largest JSON body: a draft with a long letter in it.
const MAX_JSON: usize = 512 * 1024;
const MAX_DIRECTORY: usize = 16 * 1024 * 1024;
/// What the box's bell is told (`docs/messages.md` §2.3).
const NOTIFY_ITEMS: i64 = 5;
const NOTIFY_TEXT: usize = 140;
/// How often the Bins are emptied of what is older than 30 days.
const PURGE_EVERY: Duration = Duration::from_secs(3600);

fn header_text(h: &HeaderMap, k: &str) -> String {
    h.get(k).and_then(|v| v.to_str().ok()).unwrap_or("").to_string()
}

fn decoded(v: &str) -> String {
    percent_encoding::percent_decode_str(v).decode_utf8_lossy().into_owned()
}

/// Who is asking, from `deltd`'s headers; `None` if they may not use Email.
pub fn who(h: &HeaderMap) -> Option<Me> {
    let perms = header_text(h, "x-deltos-permissions");
    let has = |p: &str| perms.split(',').any(|x| x.trim() == p);
    let profile = header_text(h, "x-deltos-profile");
    if profile.is_empty() || !has(USE) {
        return None;
    }
    let class = decoded(&header_text(h, "x-deltos-class"));
    Some(Me {
        profile,
        name: decoded(&header_text(h, "x-deltos-name")),
        class: (!class.trim().is_empty()).then_some(class),
        anyone: has(ANYONE),
        moderate: header_text(h, "x-deltos-secure") == "1" && has(MODERATE),
    })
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
    h.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    r
}

fn json_reply(status: StatusCode, v: &Value) -> Response<Body> {
    reply(status, "application/json", serde_json::to_vec(v).expect("JSON"))
}

fn problem(status: StatusCode, code: &str, detail: &str) -> Response<Body> {
    json_reply(status, &json!({ "error": { "code": code, "detail": detail } }))
}

fn err(e: Error) -> Response<Body> {
    match e {
        Error::Invalid(m) => problem(StatusCode::BAD_REQUEST, "invalid_request", &m),
        Error::NotFound => problem(StatusCode::NOT_FOUND, "not_found", "no such letter, draft or file"),
        Error::Refused(m) => problem(StatusCode::FORBIDDEN, "permission_denied", &m),
        Error::Conflict(m) => problem(StatusCode::CONFLICT, "conflict", &m),
        Error::Full(m) => problem(StatusCode::INSUFFICIENT_STORAGE, "no_room", &m),
        Error::NotReady => problem(StatusCode::SERVICE_UNAVAILABLE, "not_ready", "Email is just starting; try again in a moment"),
        Error::Db(e) => problem(StatusCode::INTERNAL_SERVER_ERROR, "internal", &e.to_string()),
        Error::Io(e) => problem(StatusCode::INTERNAL_SERVER_ERROR, "internal", &e.to_string()),
    }
}

fn ok() -> Response<Body> {
    json_reply(StatusCode::OK, &json!({ "ok": true }))
}

fn done<T>(r: store::Result<T>) -> Response<Body> {
    r.map(|_| ok()).unwrap_or_else(err)
}

const INDEX: &str = include_str!("../web/index.html");
const APP_JS: &str = include_str!("../web/app.js");
const APP_CSS: &str = include_str!("../web/app.css");
const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; frame-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";
/// An attached file runs nothing and loads nothing else (§4).
const FILE_CSP: &str = "default-src 'none'; img-src 'self'; style-src 'unsafe-inline'; sandbox";
/// A PDF's viewer will not run sandboxed; a PDF runs no script of the page's.
const PDF_CSP: &str = "default-src 'none'; img-src 'self'; style-src 'unsafe-inline'";

/// Whether a write came from this app's own page.
fn same_origin(h: &HeaderMap) -> bool {
    let origin = header_text(h, "origin");
    let host = h.get("x-forwarded-host").or_else(|| h.get(header::HOST)).and_then(|v| v.to_str().ok()).unwrap_or("");
    let proto = h.get("x-forwarded-proto").and_then(|v| v.to_str().ok()).unwrap_or("http");
    !host.is_empty() && origin == format!("{proto}://{host}")
}

fn query(q: &str, key: &str) -> Option<String> {
    q.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        (k == key).then(|| decoded(&v.replace('+', " ")))
    })
}

async fn read_body(req: Request<Incoming>, limit: usize) -> Result<Bytes, Response<Body>> {
    http_body_util::Limited::new(req.into_body(), limit)
        .collect()
        .await
        .map(|c| c.to_bytes())
        .map_err(|_| problem(StatusCode::PAYLOAD_TOO_LARGE, "too_large", "that is too much to send at once"))
}

async fn read_json(req: Request<Incoming>) -> Result<Value, Response<Body>> {
    let is_json = req.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.starts_with("application/json"));
    if !is_json {
        return Err(problem(StatusCode::UNSUPPORTED_MEDIA_TYPE, "invalid_request", "send JSON"));
    }
    let b = read_body(req, MAX_JSON).await?;
    serde_json::from_slice(&b).map_err(|_| problem(StatusCode::BAD_REQUEST, "invalid_request", "send JSON"))
}

fn cut(s: &str, n: usize) -> String {
    let mut out: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        out.push('…');
    }
    out
}

fn disposition(kind: &str, name: &str) -> HeaderValue {
    // a plain fallback name and the real one, RFC 6266 / 5987
    let plain: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || " .-_()".contains(c) { c } else { '_' }).collect();
    let enc = percent_encoding::utf8_percent_encode(name, percent_encoding::NON_ALPHANUMERIC);
    HeaderValue::from_str(&format!("{kind}; filename=\"{plain}\"; filename*=UTF-8''{enc}")).unwrap_or_else(|_| HeaderValue::from_static("attachment"))
}

/// An attached file: shown in place only when asked and safe, else
/// downloaded; every one under a policy that runs nothing (§4).
fn file_reply(name: &str, kind: &str, path: &std::path::Path, view: bool) -> Response<Body> {
    let Ok(bytes) = std::fs::read(path) else { return err(Error::NotFound) };
    let mut r = Response::new(full(bytes));
    let h = r.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    h.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    if view && store::viewable(kind) {
        h.insert(header::CONTENT_TYPE, HeaderValue::from_str(if kind == "text/plain" { "text/plain; charset=utf-8" } else { kind }).unwrap_or(HeaderValue::from_static("application/octet-stream")));
        h.insert(header::CONTENT_DISPOSITION, disposition("inline", name));
        h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(if kind == "application/pdf" { PDF_CSP } else { FILE_CSP }));
    } else {
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/octet-stream"));
        h.insert(header::CONTENT_DISPOSITION, disposition("attachment", name));
        h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(FILE_CSP));
    }
    r
}

pub struct Mail {
    store: Mutex<Store>,
    /// Bumped after every change, so `GET /api/events` waiting wakes.
    tick: tokio::sync::watch::Sender<u64>,
    writes: Mutex<HashMap<String, VecDeque<Instant>>>,
    purged: Mutex<Option<Instant>>,
}

impl Mail {
    pub fn new(store: Store) -> Arc<Mail> {
        Arc::new(Mail { store: Mutex::new(store), tick: tokio::sync::watch::channel(0).0, writes: Mutex::default(), purged: Mutex::default() })
    }

    fn store(&self) -> std::sync::MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn bump(&self) {
        self.tick.send_modify(|t| *t += 1);
    }

    /// Whether this person may write again now (§5).
    fn may_write_now(&self, me: &str) -> bool {
        let mut w = self.writes.lock().unwrap_or_else(|p| p.into_inner());
        if w.len() > 10_000 {
            w.retain(|_, q| q.back().is_some_and(|t| t.elapsed() < Duration::from_secs(60)));
        }
        let q = w.entry(me.to_string()).or_default();
        while q.front().is_some_and(|t| t.elapsed() >= Duration::from_secs(60)) {
            q.pop_front();
        }
        if q.len() >= WRITES_A_MINUTE {
            return false;
        }
        q.push_back(Instant::now());
        true
    }

    /// Empty the Bins of what is older than 30 days, at most once an hour.
    fn purge_now_and_then(&self) {
        let mut p = self.purged.lock().unwrap_or_else(|p| p.into_inner());
        if p.is_some_and(|t| t.elapsed() < PURGE_EVERY) {
            return;
        }
        *p = Some(Instant::now());
        drop(p);
        if let Ok(n) = self.store().purge(store::now()) {
            if n > 0 {
                self.bump();
            }
        }
    }

    pub async fn handle(self: Arc<Self>, req: Request<Incoming>) -> Result<Response<Body>, std::io::Error> {
        let path = req.uri().path().to_string();
        let q = req.uri().query().unwrap_or("").to_string();
        let method = req.method().clone();
        let segs: Vec<String> = path.trim_start_matches('/').split('/').map(decoded).collect();
        let segs: Vec<&str> = segs.iter().map(String::as_str).collect();

        // the page, the health check and deltd's directory need no person
        match (&method, segs.as_slice()) {
            (&Method::GET, [".health"]) => return Ok(reply(StatusCode::OK, "text/plain", "ok")),
            (&Method::GET, [""]) | (&Method::GET, ["index.html"]) => {
                let mut r = reply(StatusCode::OK, "text/html; charset=utf-8", INDEX);
                r.headers_mut().insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(CSP));
                r.headers_mut().insert("referrer-policy", HeaderValue::from_static("no-referrer"));
                return Ok(r);
            }
            (&Method::GET, ["app.js"]) => return Ok(reply(StatusCode::OK, "text/javascript; charset=utf-8", APP_JS)),
            (&Method::GET, ["app.css"]) => return Ok(reply(StatusCode::OK, "text/css; charset=utf-8", APP_CSS)),
            (&Method::GET, [".deltos", "directory"]) => {
                let d = self.store().directory_digest();
                return Ok(match d {
                    Ok(d) => json_reply(StatusCode::OK, &json!({ "digest": d })),
                    Err(e) => err(e),
                });
            }
            (&Method::PUT, [".deltos", "directory"]) => {
                let b = match read_body(req, MAX_DIRECTORY).await {
                    Ok(b) => b,
                    Err(r) => return Ok(r),
                };
                let d = self.store().take_directory(&b, USE, ANYONE);
                self.bump();
                return Ok(done(d));
            }
            _ => {}
        }

        let Some(me) = who(req.headers()) else {
            return Ok(problem(StatusCode::FORBIDDEN, "permission_denied", "you may not use Email"));
        };
        if let Err(e) = self.store().saw(&me) {
            return Ok(err(e));
        }
        self.purge_now_and_then();
        let writing = !matches!(method, Method::GET | Method::HEAD);
        if writing && !same_origin(req.headers()) {
            return Ok(problem(StatusCode::FORBIDDEN, "cross_site", "a change must come from this page"));
        }
        // marking read, starring and filing do not count; saving a draft does
        let counted = writing && !matches!((&method, segs.as_slice()), (&Method::PATCH, ["api", "mail", _]));
        if counted && !self.may_write_now(&me.profile) {
            return Ok(problem(StatusCode::TOO_MANY_REQUESTS, "slow_down", "that is a lot at once; wait a minute"));
        }
        let id = |s: &str| s.parse::<i64>().ok();
        let p = me.profile.as_str();

        let answer = match (&method, segs.as_slice()) {
            (&Method::GET, [".deltos", "notifications"]) => self.notifications(&me),
            (&Method::GET, ["api", "me"]) => {
                let s = self.store();
                match (s.unread(p, 0), s.directory_ready(), s.used(p)) {
                    (Ok((n, _)), Ok(ready), Ok(used)) => json_reply(
                        StatusCode::OK,
                        &json!({ "profile": me.profile, "name": me.name, "class": me.class, "anyone": me.anyone, "moderate": me.moderate,
                                 "unread": n, "ready": ready, "used": used, "limit": s.limit }),
                    ),
                    (Err(e), ..) | (_, Err(e), _) | (.., Err(e)) => err(e),
                }
            }
            (&Method::GET, ["api", "people"]) => match self.store().people(&me, &query(&q, "q").unwrap_or_default()) {
                Ok((people, classes)) => json_reply(
                    StatusCode::OK,
                    &json!({ "people": people, "classes": classes.into_iter().map(|(c, n)| json!({ "class": c, "people": n })).collect::<Vec<_>>() }),
                ),
                Err(e) => err(e),
            },
            (&Method::GET, ["api", "mail"]) => {
                let folder = query(&q, "folder").unwrap_or_else(|| "inbox".into());
                let before = query(&q, "before").and_then(|b| b.parse().ok());
                match self.store().list(p, &folder, query(&q, "q").as_deref(), before) {
                    Ok(v) => json_reply(StatusCode::OK, &json!({ "letters": v })),
                    Err(e) => err(e),
                }
            }
            (&Method::GET, ["api", "mail", m]) => match id(m) {
                Some(m) => {
                    let l = self.store().letter(p, m);
                    self.bump();
                    match l {
                        Ok(l) => json_reply(StatusCode::OK, &json!(l)),
                        Err(e) => err(e),
                    }
                }
                None => err(Error::NotFound),
            },
            (&Method::PATCH, ["api", "mail", m]) => {
                let Some(m) = id(m) else { return Ok(err(Error::NotFound)) };
                let v = match read_json(req).await {
                    Ok(v) => v,
                    Err(r) => return Ok(r),
                };
                let d = self.store().set(p, m, &v);
                self.bump();
                done(d)
            }
            (&Method::DELETE, ["api", "mail", m]) => match id(m) {
                Some(m) => {
                    let d = self.store().delete_forever(p, m);
                    self.bump();
                    done(d)
                }
                None => err(Error::NotFound),
            },
            (&Method::GET, ["api", "mail", m, "files", n]) => match (id(m), id(n)) {
                (Some(m), Some(n)) => match self.store().letter_file(p, m, n) {
                    Ok((name, kind, path)) => file_reply(&name, &kind, &path, query(&q, "view").as_deref() == Some("1")),
                    Err(e) => err(e),
                },
                _ => err(Error::NotFound),
            },
            (&Method::POST, ["api", "mail", m, "report"]) => {
                let Some(m) = id(m) else { return Ok(err(Error::NotFound)) };
                let v = match read_json(req).await {
                    Ok(v) => v,
                    Err(r) => return Ok(r),
                };
                match self.store().report(&me, m, v["reason"].as_str().unwrap_or("")) {
                    Ok(id) => json_reply(StatusCode::OK, &json!({ "id": id })),
                    Err(e) => err(e),
                }
            }
            (&Method::GET, ["api", "drafts"]) => match self.store().drafts(p) {
                Ok(v) => json_reply(StatusCode::OK, &json!({ "drafts": v })),
                Err(e) => err(e),
            },
            (&Method::POST, ["api", "drafts"]) => {
                let v = match read_json(req).await {
                    Ok(v) => v,
                    Err(r) => return Ok(r),
                };
                match self.store().save_draft(p, None, &v) {
                    Ok(id) => json_reply(StatusCode::OK, &json!({ "id": id })),
                    Err(e) => err(e),
                }
            }
            (&Method::GET, ["api", "drafts", d]) => match id(d).map(|d| self.store().draft(p, d)) {
                Some(Ok(d)) => json_reply(StatusCode::OK, &json!(d)),
                Some(Err(e)) => err(e),
                None => err(Error::NotFound),
            },
            (&Method::PUT, ["api", "drafts", d]) => {
                let Some(d) = id(d) else { return Ok(err(Error::NotFound)) };
                let v = match read_json(req).await {
                    Ok(v) => v,
                    Err(r) => return Ok(r),
                };
                done(self.store().save_draft(p, Some(d), &v))
            }
            (&Method::DELETE, ["api", "drafts", d]) => match id(d) {
                Some(d) => done(self.store().delete_draft(p, d)),
                None => err(Error::NotFound),
            },
            (&Method::POST, ["api", "drafts", d, "files"]) => {
                let Some(d) = id(d) else { return Ok(err(Error::NotFound)) };
                let name = query(&q, "name").unwrap_or_default();
                let sent_type = header_text(req.headers(), "content-type");
                let b = match read_body(req, store::MAX_FILE as usize).await {
                    Ok(b) => b,
                    Err(_) => return Ok(problem(StatusCode::PAYLOAD_TOO_LARGE, "too_large", "a file attached to a letter is at most 8 MiB; put bigger ones in Files and share a link")),
                };
                match self.store().add_file(p, d, &name, &sent_type, &b) {
                    Ok(n) => json_reply(StatusCode::OK, &json!({ "n": n })),
                    Err(e) => err(e),
                }
            }
            (&Method::GET, ["api", "drafts", d, "files", n]) => match (id(d), id(n)) {
                (Some(d), Some(n)) => match self.store().draft_file(p, d, n) {
                    Ok((name, kind, path)) => file_reply(&name, &kind, &path, query(&q, "view").as_deref() == Some("1")),
                    Err(e) => err(e),
                },
                _ => err(Error::NotFound),
            },
            (&Method::DELETE, ["api", "drafts", d, "files", n]) => match (id(d), id(n)) {
                (Some(d), Some(n)) => done(self.store().remove_file(p, d, n)),
                _ => err(Error::NotFound),
            },
            (&Method::POST, ["api", "drafts", d, "send"]) => {
                let Some(d) = id(d) else { return Ok(err(Error::NotFound)) };
                if !self.store().directory_ready().unwrap_or(false) {
                    return Ok(err(Error::NotReady));
                }
                let sent = self.store().send(&me, d);
                self.bump();
                match sent {
                    Ok(id) => json_reply(StatusCode::OK, &json!({ "id": id })),
                    Err(e) => err(e),
                }
            }
            (&Method::GET, ["api", "events"]) => self.events(p, query(&q, "after").and_then(|a| a.parse().ok()).unwrap_or(0)).await,
            (&Method::GET, ["api", "blocks"]) => match self.store().blocks(p) {
                Ok(v) => json_reply(StatusCode::OK, &json!({ "blocks": v })),
                Err(e) => err(e),
            },
            (&Method::PUT, ["api", "blocks", whom]) => done(self.store().block(p, whom)),
            (&Method::DELETE, ["api", "blocks", whom]) => done(self.store().unblock(p, whom)),
            (&Method::GET, ["api", "reports"]) if me.moderate => {
                let s = self.store();
                match (s.reports(), s.actions(50)) {
                    (Ok(r), Ok(a)) => json_reply(StatusCode::OK, &json!({ "reports": r, "actions": a })),
                    (Err(e), _) | (_, Err(e)) => err(e),
                }
            }
            (&Method::POST, ["api", "reports", r]) if me.moderate => {
                let Some(r) = id(r) else { return Ok(err(Error::NotFound)) };
                let v = match read_json(req).await {
                    Ok(v) => v,
                    Err(r) => return Ok(r),
                };
                let d = self.store().act(p, r, v["action"].as_str().unwrap_or(""));
                self.bump();
                done(d)
            }
            (_, ["api", "reports", ..]) => problem(StatusCode::FORBIDDEN, "permission_denied", "only a moderator over a secure connection may see reports"),
            _ => problem(StatusCode::NOT_FOUND, "not_found", "no such page"),
        };
        Ok(answer)
    }

    /// What is new for this person, for the box's bell (§8).
    fn notifications(&self, me: &Me) -> Response<Body> {
        match self.store().unread(&me.profile, NOTIFY_ITEMS) {
            Ok((count, items)) => {
                let items: Vec<Value> = items
                    .into_iter()
                    .map(|l| {
                        let subject = if l.subject.trim().is_empty() { "(no subject)".to_string() } else { l.subject.clone() };
                        json!({ "title": l.from_name, "body": cut(&subject, NOTIFY_TEXT), "at": l.at, "open": format!("/#/m/{}", l.id) })
                    })
                    .collect();
                json_reply(StatusCode::OK, &json!({ "count": count, "items": items }))
            }
            Err(e) => err(e),
        }
    }

    /// `GET /api/events?after=N`: at once when this person's mailbox has
    /// changed since `N`, else after [`EVENTS_WAIT`]. `after=0` answers at
    /// once with where things stand.
    async fn events(&self, me: &str, after: i64) -> Response<Body> {
        let deadline = tokio::time::Instant::now() + EVENTS_WAIT;
        let mut rx = self.tick.subscribe();
        loop {
            rx.borrow_and_update();
            let got = self.store().changes(me, after);
            match got {
                Ok((latest, mine)) if after <= 0 || mine || latest < after => return json_reply(StatusCode::OK, &json!({ "seq": latest, "changed": mine || after <= 0 })),
                Ok((latest, _)) => {
                    if tokio::time::timeout_at(deadline, rx.changed()).await.is_err() {
                        return json_reply(StatusCode::OK, &json!({ "seq": latest, "changed": false }));
                    }
                }
                Err(e) => return err(e),
            }
        }
    }
}

pub async fn serve_on(app: Arc<Mail>, l: tokio::net::TcpListener) -> std::io::Result<()> {
    loop {
        let (s, _) = l.accept().await?;
        let a = app.clone();
        tokio::spawn(async move {
            let svc = hyper::service::service_fn(move |r| a.clone().handle(r));
            let _ = hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(s), svc).await;
        });
    }
}

pub async fn serve(app: Arc<Mail>, listen: SocketAddr) -> std::io::Result<()> {
    let l = tokio::net::TcpListener::bind(listen).await?;
    eprintln!("deltos-mail: listening on {listen}");
    serve_on(app, l).await
}

/// The container's health check (a `FROM scratch` image has no `wget`).
pub async fn check(addr: &str) -> bool {
    let Ok(Ok(s)) = tokio::time::timeout(Duration::from_secs(5), tokio::net::TcpStream::connect(addr)).await else {
        return false;
    };
    let Ok((mut tx, link)) = hyper::client::conn::http1::handshake::<_, Full<Bytes>>(TokioIo::new(s)).await else {
        return false;
    };
    tokio::spawn(link);
    let req = Request::get("/.health").header(header::HOST, addr).body(Full::new(Bytes::new())).expect("a fixed request");
    matches!(tokio::time::timeout(Duration::from_secs(5), tx.send_request(req)).await, Ok(Ok(r)) if r.status().is_success())
}
