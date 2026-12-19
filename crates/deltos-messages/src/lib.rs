//! Messages: a DeltOS add-on of our own (`docs/messages.md`).
//!
//! Conversations between the hub's people: two people, a group, or a class.
//! Who is asking comes from `deltd`'s `X-DeltOS-*` headers only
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

pub const USE: &str = "messages.use";
/// Start a conversation with anyone on the hub.
pub const ANYONE: &str = "messages.anyone";
/// See reports and act on them (secure only).
pub const MODERATE: &str = "messages.moderate";

/// How long `GET /api/events` waits for something new (under `deltd`'s 60 s).
pub const EVENTS_WAIT: Duration = Duration::from_secs(25);
/// Writes a person may make in a minute (§8): a stuck key cannot fill the box.
pub const WRITES_A_MINUTE: usize = 30;
/// The largest request body: a message and its envelope, or the directory.
const MAX_BODY: usize = 64 * 1024;
const MAX_DIRECTORY: usize = 16 * 1024 * 1024;
/// What the box's bell is told (§2.3).
const NOTIFY_ITEMS: usize = 5;
const NOTIFY_TEXT: usize = 140;

fn header_text(h: &HeaderMap, k: &str) -> String {
    h.get(k).and_then(|v| v.to_str().ok()).unwrap_or("").to_string()
}

fn decoded(v: &str) -> String {
    percent_encoding::percent_decode_str(v).decode_utf8_lossy().into_owned()
}

/// Who is asking, from `deltd`'s headers; `None` if they may not use Messages.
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
        Error::NotFound => problem(StatusCode::NOT_FOUND, "not_found", "no such conversation or message"),
        Error::Refused(m) => problem(StatusCode::FORBIDDEN, "permission_denied", &m),
        Error::Conflict(m) => problem(StatusCode::CONFLICT, "conflict", &m),
        Error::NotReady => problem(StatusCode::SERVICE_UNAVAILABLE, "not_ready", "Messages is just starting; try again in a moment"),
        Error::Db(e) => problem(StatusCode::INTERNAL_SERVER_ERROR, "internal", &e.to_string()),
    }
}

fn ok() -> Response<Body> {
    json_reply(StatusCode::OK, &json!({ "ok": true }))
}

const INDEX: &str = include_str!("../web/index.html");
const APP_JS: &str = include_str!("../web/app.js");
const APP_CSS: &str = include_str!("../web/app.css");
const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";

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
    let b = read_body(req, MAX_BODY).await?;
    serde_json::from_slice(&b).map_err(|_| problem(StatusCode::BAD_REQUEST, "invalid_request", "send JSON"))
}

fn cut(s: &str, n: usize) -> String {
    let mut out: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        out.push('…');
    }
    out
}

pub struct Messages {
    store: Mutex<Store>,
    /// Bumped after every change, so `GET /api/events` waiting wakes.
    tick: tokio::sync::watch::Sender<u64>,
    writes: Mutex<HashMap<String, VecDeque<Instant>>>,
}

impl Messages {
    pub fn new(store: Store) -> Arc<Messages> {
        Arc::new(Messages { store: Mutex::new(store), tick: tokio::sync::watch::channel(0).0, writes: Mutex::default() })
    }

    fn store(&self) -> std::sync::MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn bump(&self) {
        self.tick.send_modify(|t| *t += 1);
    }

    /// Whether this person may write again now (§8).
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
                let done = self.store().take_directory(&b, USE, ANYONE);
                self.bump();
                return Ok(match done {
                    Ok(()) => ok(),
                    Err(e) => err(e),
                });
            }
            _ => {}
        }

        let Some(me) = who(req.headers()) else {
            return Ok(problem(StatusCode::FORBIDDEN, "permission_denied", "you may not use Messages"));
        };
        if let Err(e) = self.store().saw(&me) {
            return Ok(err(e));
        }
        let writing = !matches!(method, Method::GET | Method::HEAD);
        if writing && !same_origin(req.headers()) {
            return Ok(problem(StatusCode::FORBIDDEN, "cross_site", "a change must come from this page"));
        }
        let counted = writing && !matches!(segs.as_slice(), ["api", "conversations", _, "read"]);
        if counted && !self.may_write_now(&me.profile) {
            return Ok(problem(StatusCode::TOO_MANY_REQUESTS, "slow_down", "that is a lot of messages at once; wait a minute"));
        }
        let id = |s: &str| s.parse::<i64>().ok();
        let p = me.profile.as_str();

        let answer = match (&method, segs.as_slice()) {
            (&Method::GET, [".deltos", "notifications"]) => self.notifications(&me),
            (&Method::GET, ["api", "me"]) => {
                let s = self.store();
                let unread = s.unread(p, 0).map(|(n, _)| n);
                let ready = s.directory_ready();
                match (unread, ready) {
                    (Ok(n), Ok(ready)) => json_reply(
                        StatusCode::OK,
                        &json!({ "profile": me.profile, "name": me.name, "class": me.class, "anyone": me.anyone, "moderate": me.moderate, "unread": n, "ready": ready }),
                    ),
                    (Err(e), _) | (_, Err(e)) => err(e),
                }
            }
            (&Method::GET, ["api", "people"]) => match self.store().people(&me, &query(&q, "q").unwrap_or_default()) {
                Ok(v) => json_reply(StatusCode::OK, &json!({ "people": v })),
                Err(e) => err(e),
            },
            (&Method::GET, ["api", "conversations"]) => match self.store().conversations(p) {
                Ok(v) => json_reply(StatusCode::OK, &json!({ "conversations": v })),
                Err(e) => err(e),
            },
            (&Method::POST, ["api", "conversations"]) => {
                let v = match read_json(req).await {
                    Ok(v) => v,
                    Err(r) => return Ok(r),
                };
                let with: Vec<String> = v["with"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
                let made = self.store().start(&me, &with, v["name"].as_str());
                self.bump();
                match made {
                    Ok(id) => json_reply(StatusCode::OK, &json!({ "id": id })),
                    Err(e) => err(e),
                }
            }
            (&Method::GET, ["api", "conversations", c]) => match id(c) {
                Some(c) => {
                    let before = query(&q, "before").and_then(|b| b.parse().ok());
                    let limit = query(&q, "limit").and_then(|b| b.parse().ok()).unwrap_or(50);
                    match self.store().thread(p, c, before, limit) {
                        Ok(t) => json_reply(StatusCode::OK, &json!(t)),
                        Err(e) => err(e),
                    }
                }
                None => err(Error::NotFound),
            },
            (&Method::PATCH, ["api", "conversations", c]) => {
                let Some(c) = id(c) else { return Ok(err(Error::NotFound)) };
                let v = match read_json(req).await {
                    Ok(v) => v,
                    Err(r) => return Ok(r),
                };
                let done = self.store().change(&me, c, &v);
                self.bump();
                done.map(|_| ok()).unwrap_or_else(err)
            }
            (&Method::POST, ["api", "conversations", c, "leave"]) => match id(c) {
                Some(c) => {
                    let done = self.store().leave(p, c);
                    self.bump();
                    done.map(|_| ok()).unwrap_or_else(err)
                }
                None => err(Error::NotFound),
            },
            (&Method::POST, ["api", "conversations", c, "messages"]) => {
                let Some(c) = id(c) else { return Ok(err(Error::NotFound)) };
                let v = match read_json(req).await {
                    Ok(v) => v,
                    Err(r) => return Ok(r),
                };
                let Some(text) = v["text"].as_str() else { return Ok(err(Error::Invalid("a message needs some words".into()))) };
                let posted = self.store().post(&me, c, text, v["reply_to"].as_i64());
                self.bump();
                match posted {
                    Ok(m) => json_reply(StatusCode::OK, &json!(m)),
                    Err(e) => err(e),
                }
            }
            (&Method::POST, ["api", "conversations", c, "read"]) => {
                let Some(c) = id(c) else { return Ok(err(Error::NotFound)) };
                let v = match read_json(req).await {
                    Ok(v) => v,
                    Err(r) => return Ok(r),
                };
                let Some(up_to) = v["up_to"].as_i64() else { return Ok(err(Error::Invalid("up_to is a message id".into()))) };
                let done = self.store().read(p, c, up_to);
                self.bump();
                done.map(|_| ok()).unwrap_or_else(err)
            }
            (&Method::PATCH, ["api", "messages", m]) => {
                let Some(m) = id(m) else { return Ok(err(Error::NotFound)) };
                let v = match read_json(req).await {
                    Ok(v) => v,
                    Err(r) => return Ok(r),
                };
                let done = self.store().edit(p, m, v["text"].as_str().unwrap_or(""));
                self.bump();
                done.map(|_| ok()).unwrap_or_else(err)
            }
            (&Method::DELETE, ["api", "messages", m]) => match id(m) {
                Some(m) => {
                    let done = self.store().remove(p, m);
                    self.bump();
                    done.map(|_| ok()).unwrap_or_else(err)
                }
                None => err(Error::NotFound),
            },
            (&Method::POST, ["api", "messages", m, "report"]) => {
                let Some(m) = id(m) else { return Ok(err(Error::NotFound)) };
                let v = match read_json(req).await {
                    Ok(v) => v,
                    Err(r) => return Ok(r),
                };
                match self.store().report(p, m, v["reason"].as_str().unwrap_or("")) {
                    Ok(id) => json_reply(StatusCode::OK, &json!({ "id": id })),
                    Err(e) => err(e),
                }
            }
            (&Method::GET, ["api", "events"]) => self.events(p, query(&q, "after").and_then(|a| a.parse().ok()).unwrap_or(0)).await,
            (&Method::GET, ["api", "blocks"]) => match self.store().blocks(p) {
                Ok(v) => json_reply(StatusCode::OK, &json!({ "blocks": v })),
                Err(e) => err(e),
            },
            (&Method::PUT, ["api", "blocks", whom]) => {
                let done = self.store().block(p, whom);
                self.bump();
                done.map(|_| ok()).unwrap_or_else(err)
            }
            (&Method::DELETE, ["api", "blocks", whom]) => {
                let done = self.store().unblock(p, whom);
                self.bump();
                done.map(|_| ok()).unwrap_or_else(err)
            }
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
                let done = self.store().act(p, r, v["action"].as_str().unwrap_or(""), v["hours"].as_i64());
                self.bump();
                done.map(|_| ok()).unwrap_or_else(err)
            }
            (_, ["api", "reports", ..]) => problem(StatusCode::FORBIDDEN, "permission_denied", "only a moderator over a secure connection may see reports"),
            _ => problem(StatusCode::NOT_FOUND, "not_found", "no such page"),
        };
        Ok(answer)
    }

    /// What is new for this person, for the box's bell (§2.3).
    fn notifications(&self, me: &Me) -> Response<Body> {
        match self.store().unread(&me.profile, NOTIFY_ITEMS) {
            Ok((count, items)) => {
                let items: Vec<Value> = items
                    .into_iter()
                    .map(|(c, m)| {
                        let title = if c.kind == "direct" { m.author_name.clone() } else { format!("{} in {}", m.author_name, c.name) };
                        json!({ "title": title, "body": cut(m.text.as_deref().unwrap_or(""), NOTIFY_TEXT), "at": m.at, "open": format!("/#/c/{}", c.id) })
                    })
                    .collect();
                json_reply(StatusCode::OK, &json!({ "count": count, "items": items }))
            }
            Err(e) => err(e),
        }
    }

    /// `GET /api/events?after=N`: at once when something newer concerns this
    /// person, else after [`EVENTS_WAIT`] with nothing (§4). `after=0`
    /// answers at once with where things stand.
    async fn events(&self, me: &str, after: i64) -> Response<Body> {
        let deadline = tokio::time::Instant::now() + EVENTS_WAIT;
        let mut rx = self.tick.subscribe();
        loop {
            rx.borrow_and_update();
            let got = self.store().changes(me, after);
            match got {
                Ok((latest, convs)) if after <= 0 || !convs.is_empty() || latest < after => {
                    return json_reply(StatusCode::OK, &json!({ "seq": latest, "conversations": convs }))
                }
                Ok((latest, _)) => {
                    if tokio::time::timeout_at(deadline, rx.changed()).await.is_err() {
                        return json_reply(StatusCode::OK, &json!({ "seq": latest, "conversations": [] }));
                    }
                }
                Err(e) => return err(e),
            }
        }
    }
}

pub async fn serve_on(app: Arc<Messages>, l: tokio::net::TcpListener) -> std::io::Result<()> {
    loop {
        let (s, _) = l.accept().await?;
        let a = app.clone();
        tokio::spawn(async move {
            let svc = hyper::service::service_fn(move |r| a.clone().handle(r));
            let _ = hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(s), svc).await;
        });
    }
}

pub async fn serve(app: Arc<Messages>, listen: SocketAddr) -> std::io::Result<()> {
    let l = tokio::net::TcpListener::bind(listen).await?;
    eprintln!("deltos-messages: listening on {listen}");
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
