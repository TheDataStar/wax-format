//! `deltd` as the add-ons' proxy (docs/addon-platform.md §8, §9).
//!
//! Each running add-on reached at a host of its own (`media.deltos.lan`) is
//! listed in the routes file `deltos-shelld` writes
//! ([`deltos_apps::routes`]). A person opens one from the WebOS:
//!
//! 1. `POST /api/v1/apps/{id}/open` checks their session holds the add-on's
//!    `requires` (and is secure, for a `secure_only` one) and answers a
//!    one-time code: 32 random bytes, good for [`CODE_LIFE`], used once,
//!    bound to that session and that add-on's host.
//! 2. The WebOS opens `<scheme>://<host>.deltos.lan/.deltos/enter?code=...`.
//! 3. `deltd` redeems it, sets a door cookie on that host only (no
//!    `Domain`), whose value maps in memory to the WebOS session, and sends
//!    the browser to the add-on's start page.
//! 4. Every request after that is checked against the live WebOS session
//!    and the add-on's `requires`; it is forwarded to the add-on's loopback
//!    port only if they still hold, streaming both ways, WebSocket included.
//!
//! The door cookies live in memory only: when `deltd` restarts, people open
//! their add-ons from the WebOS again.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use axum::body::Body;
use axum::extract::Request;
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, Response, StatusCode};
use deltos_apps::routes::{Route, Routes};
use hyper_util::rt::TokioIo;
use serde_json::json;

use crate::api::{hsts, not_signed_in, session_token, Problem};
use crate::identity::{Identity, Session};
use crate::signin::{private_json, write_allowed, ConnInfo};

/// How long a one-time code may wait to be used.
pub const CODE_LIFE: Duration = Duration::from_secs(60);
/// How often the routes file is looked at again.
const ROUTES_CHECK: Duration = Duration::from_secs(2);
/// How long an add-on may take to connect, and to begin its answer.
const CONNECT: Duration = Duration::from_secs(5);
const ANSWER: Duration = Duration::from_secs(60);
/// Bounds on what is kept in memory (a guard, not a contract value).
const MAX_CODES: usize = 10_000;
const MAX_DOORS: usize = 50_000;
/// The door cookie: `__Host-` over HTTPS.
const DOOR: (&str, &str) = ("deltos-app", "__Host-deltos-app");
/// Where the code is redeemed, on every add-on host; `/.deltos/` is the
/// box's own and never forwarded.
pub const ENTER: &str = "/.deltos/enter";

struct Code {
    session: String,
    host: String,
    expires: Instant,
}

struct Door {
    session: String,
    host: String,
    made: Instant,
}

#[derive(Default)]
struct Loaded {
    checked: Option<Instant>,
    modified: Option<SystemTime>,
    routes: Arc<Routes>,
}

/// The routes, the one-time codes and the door cookies.
pub struct Addons {
    path: Option<PathBuf>,
    loaded: Mutex<Loaded>,
    codes: Mutex<HashMap<String, Code>>,
    doors: Mutex<HashMap<String, Door>>,
    /// Where add-ons listen: 127.0.0.1 on a box; tests may point elsewhere.
    pub upstream: IpAddr,
}

impl Default for Addons {
    fn default() -> Self {
        Addons::new(None)
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn random_token() -> String {
    use base64::Engine;
    let mut b = [0u8; 32];
    getrandom::getrandom(&mut b).expect("the system's random source");
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

impl Addons {
    /// Read routes from this file (`/etc/deltos/addon-routes.json` on a box);
    /// `None`: this server proxies no add-ons.
    pub fn new(path: Option<PathBuf>) -> Self {
        Addons {
            path,
            loaded: Mutex::default(),
            codes: Mutex::default(),
            doors: Mutex::default(),
            upstream: IpAddr::V4(Ipv4Addr::LOCALHOST),
        }
    }

    /// The routes as the file says now (looked at again every two seconds;
    /// read again only when it changed). A file that cannot be read keeps
    /// the last good routes.
    pub fn routes(&self) -> Arc<Routes> {
        let Some(path) = &self.path else { return Arc::default() };
        let mut l = lock(&self.loaded);
        if l.checked.is_some_and(|t| t.elapsed() < ROUTES_CHECK) {
            return Arc::clone(&l.routes);
        }
        l.checked = Some(Instant::now());
        let modified = std::fs::metadata(path).and_then(|m| m.modified()).ok();
        if modified != l.modified || modified.is_none() {
            match deltos_apps::routes::read(path) {
                Ok(r) => {
                    l.routes = Arc::new(r);
                    l.modified = modified;
                }
                Err(e) => eprintln!("deltd: add-on routes: {e}"),
            }
        }
        Arc::clone(&l.routes)
    }

    fn issue(&self, session: &str, host: &str) -> String {
        let code = random_token();
        let mut c = lock(&self.codes);
        let now = Instant::now();
        c.retain(|_, v| v.expires > now);
        if c.len() >= MAX_CODES {
            c.clear();
        }
        c.insert(code.clone(), Code { session: session.into(), host: host.into(), expires: now + CODE_LIFE });
        code
    }

    /// The session a code was issued to, once, while fresh and on its host.
    fn redeem(&self, code: &str, host: &str) -> Option<String> {
        let c = lock(&self.codes).remove(code)?;
        (c.expires > Instant::now() && c.host == host).then_some(c.session)
    }

    fn open_door(&self, session: &str, host: &str) -> String {
        let key = random_token();
        let mut d = lock(&self.doors);
        if d.len() >= MAX_DOORS {
            // the oldest half goes; their people open the add-on again
            let mut ages: Vec<Instant> = d.values().map(|v| v.made).collect();
            ages.sort();
            let cut = ages[ages.len() / 2];
            d.retain(|_, v| v.made > cut);
        }
        d.insert(key.clone(), Door { session: session.into(), host: host.into(), made: Instant::now() });
        key
    }

    fn door(&self, key: &str, host: &str) -> Option<String> {
        lock(&self.doors).get(key).filter(|d| d.host == host).map(|d| d.session.clone())
    }

    fn close_door(&self, key: &str) {
        lock(&self.doors).remove(key);
    }
}

/// Whether a person may open this add-on on this connection.
pub fn may_open(r: &Route, s: &Session, https: bool) -> bool {
    let holds = |p: &String| s.permissions.contains("*") || s.permissions.contains(p);
    !r.requires.is_empty() && r.requires.iter().all(holds) && (!r.secure_only || (https && s.secure))
}

/// The add-on's own permissions the person holds here, as `deltd` tells
/// it: a secure-only one only over HTTPS with a secure session.
pub(crate) fn held(r: &Route, s: &Session, https: bool) -> Vec<String> {
    r.permissions
        .iter()
        .filter(|p| s.permissions.contains("*") || s.permissions.contains(*p))
        .filter(|p| (https && s.secure) || !r.secure_permissions.contains(p))
        .cloned()
        .collect()
}

/// `deltos.lan` from `home.deltos.lan`.
pub fn service_zone(webos_host: &str) -> &str {
    webos_host.split_once('.').map(|(_, z)| z).unwrap_or(webos_host)
}

/// `:8443` when the request came in on a port that is not its scheme's
/// own, so an add-on opens on the same listener as the WebOS.
fn port_suffix(headers: &HeaderMap, https: bool) -> String {
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
    match host.rsplit_once(':') {
        Some((_, p)) if p.parse::<u16>().is_ok() && p != if https { "443" } else { "80" } => format!(":{p}"),
        _ => String::new(),
    }
}

// --- the WebOS's side: the launcher's list, and a code to open one -----------

impl crate::api::Api {
    /// `GET /launcher`, `GET /notifications` and `POST /apps/{id}/open`; `None` for any other path.
    pub(crate) async fn addon_doors(&self, method: &Method, segs: &[&str], headers: &HeaderMap, conn: &ConnInfo) -> Option<Response<Body>> {
        match segs {
            ["launcher"] => Some(match *method {
                Method::GET | Method::HEAD => self.launcher(headers, conn).unwrap_or_else(Problem::response),
                _ => allow("GET"),
            }),
            ["notifications"] => Some(match *method {
                Method::GET | Method::HEAD => self.notifications(headers, conn).await.unwrap_or_else(Problem::response),
                _ => allow("GET"),
            }),
            ["apps", id, "open"] => Some(match *method {
                Method::POST => self.open_addon(id, headers, conn).unwrap_or_else(Problem::response),
                _ => allow("POST"),
            }),
            _ => None,
        }
    }

    /// The add-ons this person may open here: running, reached at a host of
    /// their own, every permission they need held.
    fn launcher(&self, headers: &HeaderMap, conn: &ConnInfo) -> Result<Response<Body>, Problem> {
        let session = session_token(headers).and_then(|t| self.ident.session_by_token(&t)).ok_or_else(not_signed_in)?;
        let routes = self.addons.routes();
        let apps: Vec<_> = routes
            .apps
            .iter()
            .filter(|r| r.running && may_open(r, &session, conn.https))
            .map(|r| json!({ "id": r.id, "name": r.name, "summary": r.summary, "host": format!("{}.{}", r.host, service_zone(&self.webos_host)) }))
            .collect();
        Ok(private_json(StatusCode::OK, &json!({ "apps": apps }), conn, vec![]))
    }

    fn open_addon(&self, id: &str, headers: &HeaderMap, conn: &ConnInfo) -> Result<Response<Body>, Problem> {
        let token = session_token(headers).ok_or_else(not_signed_in)?;
        let session = self.ident.session_by_token(&token).ok_or_else(not_signed_in)?;
        write_allowed(headers, conn, &self.webos_host, Some(&session))?;
        let routes = self.addons.routes();
        let no_app = || Problem::new(StatusCode::NOT_FOUND, "invalid_request", "No such add-on.");
        let r = routes.by_id(id).ok_or_else(no_app)?;
        if r.secure_only && !(conn.https && session.secure) {
            return Err(crate::admin::secure_required());
        }
        if !may_open(r, &session, conn.https) {
            return Err(Problem::new(StatusCode::FORBIDDEN, "permission_denied", "You are not allowed to do that."));
        }
        if !r.running {
            return Err(Problem::new(StatusCode::CONFLICT, "busy", "This add-on is switched off.").detail(format!("{} is switched off; an admin can start it in Box settings.", r.name)));
        }
        let host = format!("{}.{}", r.host, service_zone(&self.webos_host));
        let code = self.addons.issue(&token, &host);
        let url = format!("{}://{host}{}{ENTER}?code={code}", if conn.https { "https" } else { "http" }, port_suffix(headers, conn.https));
        Ok(private_json(StatusCode::OK, &json!({ "url": url, "expires_in": CODE_LIFE.as_secs() }), conn, vec![]))
    }
}

fn allow(methods: &'static str) -> Response<Body> {
    let mut r = Problem::new(StatusCode::METHOD_NOT_ALLOWED, "invalid_request", "Method not allowed.").response();
    r.headers_mut().insert(header::ALLOW, HeaderValue::from_static(methods));
    r
}

// --- the add-on's own host ------------------------------------------------------

/// The route for a host under the WebOS's zone, if an add-on answers there.
pub fn route_for(addons: &Addons, host: &str, webos_host: &str) -> Option<Route> {
    let label = host.strip_suffix(service_zone(webos_host))?.strip_suffix('.')?;
    addons.routes().by_host(label).cloned()
}

/// Where a person lists, makes and ends their app keys for the add-on on
/// its own host (`docs/books.md` §9): the box's own path, never forwarded.
pub const KEYS: &str = "/.deltos/keys";

/// Answer one request on an add-on's host.
pub async fn serve(addons: &Addons, ident: &dyn Identity, personal: Option<&crate::personal::Store>, webos_host: &str, host: &str, route: &Route, req: Request) -> Response<Body> {
    let conn = req.extensions().get::<ConnInfo>().copied().unwrap_or_default();
    let mut r = serve_inner(addons, ident, personal, webos_host, host, route, req, conn).await;
    if conn.https {
        hsts(r.headers_mut());
    }
    r
}

#[allow(clippy::too_many_arguments)]
async fn serve_inner(addons: &Addons, ident: &dyn Identity, personal: Option<&crate::personal::Store>, webos_host: &str, host: &str, route: &Route, req: Request, conn: ConnInfo) -> Response<Body> {
    let home = format!("{}://{webos_host}{}/", if conn.https { "https" } else { "http" }, port_suffix(req.headers(), conn.https));
    let path = req.uri().path().to_string();
    if path == ENTER {
        if req.method() != Method::GET {
            return page(StatusCode::METHOD_NOT_ALLOWED, &route.name, "Open this add-on from DeltOS.", &home);
        }
        let code = crate::api::query_map(req.uri().query()).remove("code").unwrap_or_default();
        let Some(token) = addons.redeem(&code, host) else {
            return page(StatusCode::FORBIDDEN, &route.name, "This link has been used or is too old. Open the add-on from DeltOS again.", &home);
        };
        let Some(s) = ident.session_by_token(&token) else {
            return page(StatusCode::FORBIDDEN, &route.name, "You are signed out. Sign in to DeltOS, then open the add-on again.", &home);
        };
        if !may_open(route, &s, conn.https) {
            return page(StatusCode::FORBIDDEN, &route.name, "You are not allowed to open this add-on.", &home);
        }
        let key = addons.open_door(&token, host);
        let cookie = if conn.https {
            format!("{}={key}; Secure; HttpOnly; SameSite=Lax; Path=/", DOOR.1)
        } else {
            format!("{}={key}; HttpOnly; SameSite=Lax; Path=/", DOOR.0)
        };
        let mut r = Response::builder().status(StatusCode::SEE_OTHER);
        let h = r.headers_mut().unwrap();
        h.insert(header::LOCATION, HeaderValue::from_static("/"));
        h.insert(header::SET_COOKIE, HeaderValue::from_str(&cookie).unwrap());
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
        return r.body(Body::empty()).unwrap();
    }
    if (path == KEYS || path.starts_with(&format!("{KEYS}/"))) && !route.key_paths.is_empty() {
        return app_keys(addons, ident, personal, host, route, req, conn).await;
    }
    if path.starts_with("/.deltos/") {
        return page(StatusCode::NOT_FOUND, &route.name, "There is nothing here.", &home);
    }
    if !route.running {
        return page(StatusCode::SERVICE_UNAVAILABLE, &route.name, "This add-on is switched off. An admin can start it in Box settings.", &home);
    }
    // a program other than a browser, on a key path, with an app key
    if route.is_key_path(&path) && door_cookie(req.headers()).is_none() {
        let Some(key) = basic_password(req.headers()) else {
            return ask_for_key(route);
        };
        let Some(s) = personal.and_then(|p| p.app_key_owner(&route.id, &key).ok().flatten()).and_then(|pid| ident.access(&pid)) else {
            return ask_for_key(route);
        };
        if !may_open(route, &s, false) {
            return ask_for_key(route);
        }
        let mut req = req;
        req.headers_mut().remove(header::AUTHORIZATION);
        // an app key is never a secure session, whatever the connection
        return forward_as(addons.upstream, route, &s, host, conn, false, req).await.unwrap_or_else(|why| {
            eprintln!("deltd: add-on {}: {why}", route.id);
            plain(StatusCode::BAD_GATEWAY, "This add-on is not answering just now.")
        });
    }
    let Some(key) = door_cookie(req.headers()) else {
        return page(StatusCode::FORBIDDEN, &route.name, "Open this add-on from DeltOS.", &home);
    };
    let Some(token) = addons.door(&key, host) else {
        return page(StatusCode::FORBIDDEN, &route.name, "Open this add-on from DeltOS.", &home);
    };
    let Some(s) = ident.session_by_token(&token) else {
        // signed out, timed out or removed: this door is closed for good
        addons.close_door(&key);
        return page(StatusCode::FORBIDDEN, &route.name, "You are signed out. Sign in to DeltOS, then open the add-on again.", &home);
    };
    if !may_open(route, &s, conn.https) {
        return page(StatusCode::FORBIDDEN, &route.name, "You are not allowed to open this add-on.", &home);
    }
    forward(addons.upstream, route, &s, host, conn, req).await.unwrap_or_else(|why| {
        eprintln!("deltd: add-on {}: {why}", route.id);
        page(StatusCode::BAD_GATEWAY, &route.name, "This add-on is not answering just now. If it has just started, try again in a minute.", &home)
    })
}

/// The password of an HTTP Basic sign-in (the app key), whatever the name.
fn basic_password(headers: &HeaderMap) -> Option<String> {
    use base64::Engine;
    let v = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, b64) = v.trim().split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    let raw = base64::engine::general_purpose::STANDARD.decode(b64.trim()).ok()?;
    let s = String::from_utf8(raw).ok()?;
    let (_, pw) = s.split_once(':')?;
    (!pw.is_empty()).then(|| pw.trim().to_string())
}

/// 401 asking for an app key: the realm names the add-on.
fn ask_for_key(route: &Route) -> Response<Body> {
    let mut r = plain(StatusCode::UNAUTHORIZED, "Sign in with an app key made in this add-on, while signed in to DeltOS.");
    let realm = format!("Basic realm=\"{} on DeltOS\", charset=\"UTF-8\"", route.name.replace(['"', '\\'], ""));
    if let Ok(v) = HeaderValue::from_str(&realm) {
        r.headers_mut().insert(header::WWW_AUTHENTICATE, v);
    }
    r
}

fn plain(status: StatusCode, says: &'static str) -> Response<Body> {
    let mut r = Response::builder().status(status);
    let h = r.headers_mut().unwrap();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r.body(Body::from(says)).unwrap()
}

fn json_answer(status: StatusCode, v: serde_json::Value) -> Response<Body> {
    let mut r = Response::builder().status(status);
    let h = r.headers_mut().unwrap();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r.body(Body::from(v.to_string())).unwrap()
}

fn problem(status: StatusCode, code: &str, detail: &str) -> Response<Body> {
    json_answer(status, json!({ "error": { "code": code, "detail": detail } }))
}

/// `GET /.deltos/keys`, `POST /.deltos/keys` and `DELETE /.deltos/keys/{id}`
/// on the add-on's host, for the person behind the door cookie.
async fn app_keys(addons: &Addons, ident: &dyn Identity, personal: Option<&crate::personal::Store>, host: &str, route: &Route, req: Request, conn: ConnInfo) -> Response<Body> {
    let Some(s) = door_cookie(req.headers()).and_then(|k| addons.door(&k, host)).and_then(|t| ident.session_by_token(&t)) else {
        return problem(StatusCode::UNAUTHORIZED, "not_signed_in", "open this add-on from DeltOS");
    };
    if !may_open(route, &s, conn.https) || s.guest {
        return problem(StatusCode::FORBIDDEN, "permission_denied", "you may not make keys for this add-on");
    }
    let Some(store) = personal else {
        return problem(StatusCode::SERVICE_UNAVAILABLE, "unavailable", "the box's personal data is not available just now");
    };
    let scheme = if conn.https { "https" } else { "http" };
    let base = format!("{scheme}://{host}{}", port_suffix(req.headers(), conn.https));
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    if method != Method::GET {
        // a change comes from the add-on's own page only, as JSON
        let origin = req.headers().get(header::ORIGIN).and_then(|v| v.to_str().ok()).unwrap_or("");
        if origin != base {
            return problem(StatusCode::FORBIDDEN, "cross_site", "a change must come from this add-on's own page");
        }
    }
    let paths: Vec<String> = route.key_paths.iter().map(|p| format!("{base}{p}")).collect();
    let fail = |e: crate::personal::StoreError| problem(StatusCode::INTERNAL_SERVER_ERROR, "internal", &e.to_string());
    match (method.as_str(), path.strip_prefix(KEYS).unwrap_or("")) {
        ("GET", "") => match store.app_keys(&s.profile_id, &route.id) {
            Ok(keys) => json_answer(StatusCode::OK, json!({ "keys": keys, "paths": paths, "user": "deltos" })),
            Err(e) => fail(e),
        },
        ("POST", "") => {
            let ct = req.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
            if ct.split(';').next().map(str::trim) != Some("application/json") {
                return problem(StatusCode::UNSUPPORTED_MEDIA_TYPE, "invalid_request", "send JSON");
            }
            let Ok(body) = axum::body::to_bytes(req.into_body(), 4096).await else {
                return problem(StatusCode::PAYLOAD_TOO_LARGE, "invalid_request", "too long");
            };
            let v: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
            let label: String = v["label"].as_str().unwrap_or("").trim().chars().filter(|c| !c.is_control()).take(60).collect();
            let label = if label.is_empty() { "E-reader".to_string() } else { label };
            match store.add_app_key(&s.profile_id, &route.id, &label) {
                Ok(Some((k, key))) => json_answer(StatusCode::CREATED, json!({ "key": key, "id": k.id, "label": k.label, "created_at": k.created_at, "paths": paths, "user": "deltos" })),
                Ok(None) => problem(StatusCode::CONFLICT, "too_many", &format!("at most {} keys; end one first", crate::personal::MAX_APP_KEYS)),
                Err(e) => fail(e),
            }
        }
        ("DELETE", id) if id.len() > 1 => match store.remove_app_key(&s.profile_id, &route.id, &id[1..]) {
            Ok(true) => json_answer(StatusCode::OK, json!({ "ok": true })),
            Ok(false) => problem(StatusCode::NOT_FOUND, "not_found", "no such key"),
            Err(e) => fail(e),
        },
        _ => problem(StatusCode::METHOD_NOT_ALLOWED, "invalid_request", "GET or POST /.deltos/keys, DELETE /.deltos/keys/{id}"),
    }
}

/// The door cookie's value; the `__Host-` one first.
fn door_cookie(headers: &HeaderMap) -> Option<String> {
    let mut plain = None;
    for v in headers.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()) {
        for kv in v.split(';') {
            let Some((k, val)) = kv.trim().split_once('=') else { continue };
            if k == DOOR.1 {
                return Some(val.to_string());
            }
            if k == DOOR.0 {
                plain = Some(val.to_string());
            }
        }
    }
    plain
}

/// The box's own small page on an add-on's host: never the add-on's.
fn page(status: StatusCode, name: &str, says: &str, home: &str) -> Response<Body> {
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
    let body = format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\">\
         <meta name=\"color-scheme\" content=\"dark light\"><title>{n}</title>\
         <h1>{n}</h1><p>{s}</p><p><a href=\"{h}\">Go to DeltOS</a></p></html>",
        n = esc(name),
        s = esc(says),
        h = esc(home)
    );
    let mut r = Response::builder().status(status);
    let h = r.headers_mut().unwrap();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; frame-ancestors 'none'"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r.body(Body::from(body)).unwrap()
}

/// Headers that belong to one connection, never passed along (RFC 9110 §7.6.1).
const HOP: &[&str] = &["connection", "keep-alive", "proxy-connection", "proxy-authenticate", "proxy-authorization", "te", "trailer", "transfer-encoding", "upgrade"];

fn strip_hop(h: &mut HeaderMap) {
    let named: Vec<String> = h
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(',').map(|t| t.trim().to_ascii_lowercase()))
        .filter(|t| !t.is_empty())
        .collect();
    for n in HOP.iter().copied().chain(named.iter().map(String::as_str)) {
        h.remove(n);
    }
}

fn is_websocket(h: &HeaderMap) -> bool {
    let has = |name: HeaderName, want: &str| {
        h.get_all(name).iter().filter_map(|v| v.to_str().ok()).any(|v| v.split(',').any(|t| t.trim().eq_ignore_ascii_case(want)))
    };
    has(header::CONNECTION, "upgrade") && has(header::UPGRADE, "websocket")
}

/// Forward a checked request to the add-on and its answer back.
fn set_header(h: &mut HeaderMap, k: &'static str, v: &str) {
    if let Ok(v) = HeaderValue::from_str(v) {
        h.insert(k, v);
    }
}

/// A name or class may be any language: sent as UTF-8, percent-encoded.
fn encoded(v: &str) -> String {
    percent_encoding::utf8_percent_encode(v, percent_encoding::NON_ALPHANUMERIC).to_string()
}

/// The box's own headers telling an add-on who is asking
/// (docs/addon-platform.md §15, `docs/messages.md` §2.2).
pub(crate) fn box_headers(h: &mut HeaderMap, route: &Route, s: &Session, host: &str, conn: ConnInfo, secure: bool) {
    set_header(h, "x-deltos-profile", &s.profile_id);
    set_header(h, "x-deltos-name", &encoded(&s.display_name));
    set_header(h, "x-deltos-class", &encoded(s.class_or_group.as_deref().unwrap_or("")));
    set_header(h, "x-deltos-permissions", &held(route, s, secure).join(","));
    set_header(h, "x-deltos-secure", if secure { "1" } else { "0" });
    if let Some(p) = conn.peer {
        set_header(h, "x-forwarded-for", &p.to_canonical().to_string());
    }
    set_header(h, "x-forwarded-proto", if conn.https { "https" } else { "http" });
    set_header(h, "x-forwarded-host", host);
}

async fn forward(upstream: IpAddr, route: &Route, s: &Session, host: &str, conn: ConnInfo, req: Request) -> Result<Response<Body>, String> {
    forward_as(upstream, route, s, host, conn, true, req).await
}

/// As [`forward`]; `may_be_secure` false for an app key, which is never a
/// secure session.
async fn forward_as(upstream: IpAddr, route: &Route, s: &Session, host: &str, conn: ConnInfo, may_be_secure: bool, mut req: Request) -> Result<Response<Body>, String> {
    let websocket = is_websocket(req.headers());
    let client_upgrade = websocket.then(|| hyper::upgrade::on(&mut req));
    let (mut parts, body) = req.into_parts();
    parts.extensions = Default::default();
    let h = &mut parts.headers;
    strip_hop(h);
    // nothing the browser sends may pose as the box: every X-DeltOS-* and
    // forwarding header is dropped, then the box's own are set
    let drop: Vec<HeaderName> = h
        .keys()
        .filter(|k| {
            let k = k.as_str();
            k.starts_with("x-deltos-") || k.starts_with("x-forwarded-") || k == "forwarded"
        })
        .cloned()
        .collect();
    for k in drop {
        h.remove(k);
    }
    // the door cookie is the box's; the add-on's own cookies pass
    let cookies: Vec<String> = h
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';').map(|c| c.trim().to_string()))
        .filter(|c| !c.is_empty() && !c.starts_with(&format!("{}=", DOOR.0)) && !c.starts_with(&format!("{}=", DOOR.1)))
        .collect();
    h.remove(header::COOKIE);
    if !cookies.is_empty() {
        h.insert(header::COOKIE, HeaderValue::from_str(&cookies.join("; ")).map_err(|e| e.to_string())?);
    }
    box_headers(h, route, s, host, conn, may_be_secure && conn.https && s.secure);
    if websocket {
        h.insert(header::CONNECTION, HeaderValue::from_static("upgrade"));
        h.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    }
    let out = hyper::Request::from_parts(parts, body);

    let addr = SocketAddr::new(upstream, route.port);
    let stream = tokio::time::timeout(CONNECT, tokio::net::TcpStream::connect(addr))
        .await
        .map_err(|_| format!("{addr}: no connection in {CONNECT:?}"))?
        .map_err(|e| format!("{addr}: {e}"))?;
    let (mut sender, link) = hyper::client::conn::http1::handshake(TokioIo::new(stream)).await.map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = link.with_upgrades().await;
    });
    let mut resp = tokio::time::timeout(ANSWER, sender.send_request(out))
        .await
        .map_err(|_| format!("no answer in {ANSWER:?}"))?
        .map_err(|e| e.to_string())?;

    if resp.status() == StatusCode::SWITCHING_PROTOCOLS {
        let Some(client) = client_upgrade else { return Err("switched protocols unasked".into()) };
        let up = hyper::upgrade::on(&mut resp);
        tokio::spawn(async move {
            if let (Ok(c), Ok(u)) = (client.await, up.await) {
                let _ = tokio::io::copy_bidirectional(&mut TokioIo::new(c), &mut TokioIo::new(u)).await;
            }
        });
        let (mut p, _) = resp.into_parts();
        p.extensions = Default::default();
        return Ok(Response::from_parts(p, Body::empty()));
    }
    let (mut p, b) = resp.into_parts();
    strip_hop(&mut p.headers);
    // an add-on may not set the box's door cookie
    let keep: Vec<HeaderValue> = p
        .headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter(|v| {
            let t = v.to_str().unwrap_or("").trim_start();
            !t.starts_with(&format!("{}=", DOOR.0)) && !t.starts_with(&format!("{}=", DOOR.1))
        })
        .cloned()
        .collect();
    p.headers.remove(header::SET_COOKIE);
    for v in keep {
        p.headers.append(header::SET_COOKIE, v);
    }
    p.extensions = Default::default();
    Ok(Response::from_parts(p, Body::new(b)))
}
