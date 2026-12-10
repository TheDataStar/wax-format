//! The door of the Video and music add-on (`docs/media-hub.md` §3).
//!
//! It stands in front of Jellyfin inside the add-on: `deltd` reaches the door,
//! the door reaches Jellyfin on the add-on's own network. It
//!
//! 1. finishes Jellyfin's setup wizard itself on the first start and keeps two
//!    accounts, a shared viewer and a curator, with long random passwords
//!    that nobody types or sees;
//! 2. answers the add-on's start page `/` by signing in to Jellyfin as the
//!    curator for a person who holds `media.curate` over a secure session
//!    (as `deltd` says in `X-DeltOS-*`, never what the browser said), as the
//!    viewer otherwise, and storing that session where Jellyfin's web player
//!    looks for it;
//! 3. passes everything else through, WebSocket included, putting the
//!    viewer's token in place of the curator's for anyone who no longer may
//!    curate, and never letting the web player sign the shared accounts out.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use http_body_util::{combinators::BoxBody, BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::header::{self, HeaderMap, HeaderName, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::RwLock;

pub type Body = BoxBody<Bytes, hyper::Error>;

/// The permission that makes a person the library's curator (the manifest's
/// `[[defines]]`, secure only).
pub const CURATE: &str = "media.curate";
/// Jellyfin's two accounts, made by the door.
pub const CURATOR_NAME: &str = "DeltOS curator";
pub const VIEWER_NAME: &str = "DeltOS";
const SECRETS: &str = "accounts.json";
const CONNECT: Duration = Duration::from_secs(5);
const ANSWER: Duration = Duration::from_secs(60);

fn full(b: impl Into<Bytes>) -> Body {
    Full::new(b.into()).map_err(|never| match never {}).boxed()
}

fn empty() -> Body {
    full(Bytes::new())
}

/// The passwords the door chose, kept in the add-on's own data folder.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Secrets {
    curator: String,
    viewer: String,
}

fn random_password() -> String {
    let mut b = [0u8; 32];
    getrandom::getrandom(&mut b).expect("the system's random numbers");
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

impl Secrets {
    /// Read them, or choose them and write them before any account is made
    /// with them, so a door stopped half way finds the same ones again.
    fn load_or_make(dir: &Path) -> std::io::Result<Secrets> {
        let p = dir.join(SECRETS);
        if let Ok(t) = std::fs::read_to_string(&p) {
            if let Ok(s) = serde_json::from_str(&t) {
                return Ok(s);
            }
        }
        let s = Secrets { curator: random_password(), viewer: random_password() };
        std::fs::create_dir_all(dir)?;
        let tmp = dir.join(format!("{SECRETS}.new"));
        {
            use std::io::Write;
            let mut o = std::fs::OpenOptions::new();
            o.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                o.mode(0o600);
            }
            let mut f = o.open(&tmp)?;
            f.write_all(serde_json::to_string(&s).unwrap().as_bytes())?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp, &p)?;
        Ok(s)
    }
}

/// One signed-in Jellyfin account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub user_id: String,
    pub token: String,
}

/// What the door knows once Jellyfin is set up.
#[derive(Debug, Clone)]
pub struct Accounts {
    pub server_id: String,
    pub server_name: String,
    pub curator: Account,
    pub viewer: Account,
}

/// Talking to Jellyfin.
#[derive(Debug, Clone)]
pub struct Jellyfin {
    /// `host:port` on the add-on's network, e.g. `jellyfin:8096`.
    pub addr: String,
}

#[derive(Debug)]
pub struct Answer {
    pub status: StatusCode,
    pub json: Value,
}

impl Jellyfin {
    fn auth(account: &str, token: Option<&str>) -> String {
        // Jellyfin's own header shape; a stable device per account, so its
        // sign-ins replace each other instead of piling up
        let mut a = format!(r#"MediaBrowser Client="DeltOS door", Device="DeltOS", DeviceId="deltos-door-{account}", Version="0.1.0""#);
        if let Some(t) = token {
            a.push_str(&format!(r#", Token="{t}""#));
        }
        a
    }

    async fn send(&self, req: Request<Body>) -> Result<Response<Incoming>, String> {
        let addr = self.addr.clone();
        let stream = tokio::time::timeout(CONNECT, tokio::net::TcpStream::connect(&addr))
            .await
            .map_err(|_| format!("{addr}: no connection in {CONNECT:?}"))?
            .map_err(|e| format!("{addr}: {e}"))?;
        let (mut sender, link) = hyper::client::conn::http1::handshake(TokioIo::new(stream)).await.map_err(|e| e.to_string())?;
        tokio::spawn(async move {
            let _ = link.with_upgrades().await;
        });
        tokio::time::timeout(ANSWER, sender.send_request(req))
            .await
            .map_err(|_| format!("{addr}: no answer in {ANSWER:?}"))?
            .map_err(|e| e.to_string())
    }

    /// One API call, as `account`, its answer read whole.
    pub async fn call(&self, method: Method, path: &str, account: &str, token: Option<&str>, body: Option<Value>) -> Result<Answer, String> {
        let mut b = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, &self.addr)
            .header("x-emby-authorization", Self::auth(account, token))
            .header(header::ACCEPT, "application/json");
        let body = match body {
            Some(v) => {
                b = b.header(header::CONTENT_TYPE, "application/json");
                full(serde_json::to_vec(&v).unwrap())
            }
            None => empty(),
        };
        let resp = self.send(b.body(body).map_err(|e| e.to_string())?).await?;
        let status = resp.status();
        let bytes = resp.into_body().collect().await.map_err(|e| e.to_string())?.to_bytes();
        let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Ok(Answer { status, json })
    }

    async fn sign_in(&self, account: &str, name: &str, password: &str) -> Result<Option<Account>, String> {
        let a = self
            .call(Method::POST, "/Users/AuthenticateByName", account, None, Some(json!({ "Username": name, "Pw": password })))
            .await?;
        if a.status == StatusCode::UNAUTHORIZED || a.status == StatusCode::NOT_FOUND || a.status == StatusCode::FORBIDDEN {
            return Ok(None);
        }
        if !a.status.is_success() {
            return Err(format!("signing in as {name}: {}", a.status));
        }
        let token = a.json["AccessToken"].as_str().ok_or("no AccessToken in Jellyfin's answer")?.to_string();
        let user_id = a.json["User"]["Id"].as_str().ok_or("no User.Id in Jellyfin's answer")?.to_string();
        Ok(Some(Account { user_id, token }))
    }

    /// Finish the setup wizard if nobody has, make the two accounts if they
    /// are not there, and sign both in (`docs/media-hub.md` §3).
    pub async fn set_up(&self, state_dir: &Path) -> Result<Accounts, String> {
        let info = self.call(Method::GET, "/System/Info/Public", "curator", None, None).await?;
        if !info.status.is_success() {
            return Err(format!("Jellyfin is not ready: {}", info.status));
        }
        let secrets = Secrets::load_or_make(state_dir).map_err(|e| format!("{}: {e}", state_dir.display()))?;
        if info.json["StartupWizardCompleted"] != Value::Bool(true) {
            let steps: [(Method, &str, Option<Value>); 5] = [
                (Method::POST, "/Startup/Configuration", Some(json!({ "UICulture": "en-US", "MetadataCountryCode": "US", "PreferredMetadataLanguage": "en" }))),
                // asking for the first user makes Jellyfin create it
                (Method::GET, "/Startup/User", None),
                (Method::POST, "/Startup/User", Some(json!({ "Name": CURATOR_NAME, "Password": secrets.curator }))),
                // reached only through the door on the add-on's own network
                (Method::POST, "/Startup/RemoteAccess", Some(json!({ "EnableRemoteAccess": true, "EnableAutomaticPortMapping": false }))),
                (Method::POST, "/Startup/Complete", None),
            ];
            for (m, p, b) in steps {
                let a = self.call(m, p, "curator", None, b).await?;
                if !a.status.is_success() {
                    return Err(format!("setup step {p}: {}", a.status));
                }
            }
        }
        let curator = self
            .sign_in("curator", CURATOR_NAME, &secrets.curator)
            .await?
            .ok_or("the curator account does not take the door's password (was Jellyfin set up by hand?)")?;
        let viewer = match self.sign_in("viewer", VIEWER_NAME, &secrets.viewer).await? {
            Some(v) => v,
            None => {
                let a = self
                    .call(Method::POST, "/Users/New", "curator", Some(&curator.token), Some(json!({ "Name": VIEWER_NAME, "Password": secrets.viewer })))
                    .await?;
                if !a.status.is_success() {
                    return Err(format!("making the viewer account: {}", a.status));
                }
                self.sign_in("viewer", VIEWER_NAME, &secrets.viewer).await?.ok_or("the new viewer account does not sign in")?
            }
        };
        self.ensure_libraries(&curator.token).await?;
        let server_id = info.json["Id"].as_str().unwrap_or_default().to_string();
        let server_name = info.json["ServerName"].as_str().unwrap_or("Video and music").to_string();
        Ok(Accounts { server_id, server_name, curator, viewer })
    }
}

/// The two libraries the door keeps, over the folders the admin gives the
/// add-on from drives (`docs/media-hub.md` §4): name, Jellyfin's kind, path.
pub const LIBRARIES: [(&str, &str, &str); 2] = [("Videos", "homevideos", "/media/video"), ("Music", "music", "/media/music")];

impl Jellyfin {
    /// Make the two libraries if Jellyfin does not have them (the curator
    /// may rename or add more; a library at one of these paths counts).
    pub async fn ensure_libraries(&self, curator: &str) -> Result<(), String> {
        let a = self.call(Method::GET, "/Library/VirtualFolders", "curator", Some(curator), None).await?;
        if !a.status.is_success() {
            return Err(format!("reading the libraries: {}", a.status));
        }
        let have: Vec<String> = a.json.as_array().into_iter().flatten().flat_map(|l| l["Locations"].as_array().cloned().unwrap_or_default()).filter_map(|p| p.as_str().map(str::to_string)).collect();
        for (name, kind, path) in LIBRARIES {
            if have.iter().any(|h| h == path) {
                continue;
            }
            let q = format!("/Library/VirtualFolders?name={name}&collectionType={kind}&paths={}&refreshLibrary=false", path.replace('/', "%2F"));
            let r = self.call(Method::POST, &q, "curator", Some(curator), Some(json!({ "LibraryOptions": {} }))).await?;
            if !r.status.is_success() {
                return Err(format!("making the {name} library: {}", r.status));
            }
        }
        Ok(())
    }
}

/// What is in the library folders now: each folder's name under each kind,
/// and its own top entries, so a folder given, taken back or filled changes it.
pub fn snapshot(media: &Path) -> Vec<String> {
    let mut v = Vec::new();
    for (_, _, path) in LIBRARIES {
        let kind = media.join(path.trim_start_matches("/media/"));
        for e in std::fs::read_dir(&kind).into_iter().flatten().flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            let inner: Vec<String> = std::fs::read_dir(e.path()).into_iter().flatten().flatten().map(|x| x.file_name().to_string_lossy().into_owned()).collect();
            v.push(format!("{}/{n}:{}", kind.display(), inner.len()));
        }
    }
    v.sort();
    v
}

/// The door itself.
pub struct Door {
    pub jellyfin: Jellyfin,
    pub state_dir: PathBuf,
    pub accounts: RwLock<Option<Accounts>>,
    /// Where the add-on's drive folders appear in the door's own container
    /// (`/media`), watched so Jellyfin looks again when they change.
    pub media: Option<PathBuf>,
}

/// Whether `deltd` says this person may curate: the permission named, over a
/// secure session (`docs/addon-platform.md` §15).
pub fn may_curate(h: &HeaderMap) -> bool {
    let perms = h.get("x-deltos-permissions").and_then(|v| v.to_str().ok()).unwrap_or("");
    let secure = h.get("x-deltos-secure").and_then(|v| v.to_str().ok()) == Some("1");
    secure && perms.split(',').any(|p| p.trim() == CURATE)
}

/// The start page: the chosen account's session put where Jellyfin's web
/// player keeps its saved servers, then on to the player.
pub fn start_page(a: &Accounts, who: &Account, origin: &str) -> String {
    let creds = json!({
        "Servers": [{
            "Id": a.server_id,
            "Name": a.server_name,
            "ManualAddress": origin,
            "LastConnectionMode": 2,
            "UserId": who.user_id,
            "AccessToken": who.token,
            "DateLastAccessed": 0,
        }]
    });
    // the JSON goes in as a JS string literal: </ escaped so nothing in it can
    // end the script
    let lit = serde_json::to_string(&creds.to_string()).unwrap().replace("</", "<\\/");
    format!(
        "<!doctype html><meta charset=utf-8><title>Video and music</title>\
<p>Opening Video and music\u{2026}</p>\
<script>localStorage.setItem(\"jellyfin_credentials\",{lit});location.replace(\"/web/\");</script>\n"
    )
}

/// Put the viewer's token in place of the curator's wherever a request
/// carries one (headers and the `api_key` query).
pub fn demote(parts: &mut hyper::http::request::Parts, curator: &str, viewer: &str) {
    for k in ["authorization", "x-emby-authorization", "x-emby-token", "x-mediabrowser-token"] {
        let name = HeaderName::from_static(k);
        if let Some(v) = parts.headers.get(&name).and_then(|v| v.to_str().ok()) {
            if v.contains(curator) {
                if let Ok(nv) = HeaderValue::from_str(&v.replace(curator, viewer)) {
                    parts.headers.insert(name, nv);
                }
            }
        }
    }
    if let Some(q) = parts.uri.query() {
        if q.contains(curator) {
            let pq = format!("{}?{}", parts.uri.path(), q.replace(curator, viewer));
            if let Ok(u) = pq.parse() {
                parts.uri = u;
            }
        }
    }
}

/// `/Users/{id}/Password` and `/Users/{id}/EasyPassword`, any case.
pub fn changes_password(path: &str) -> bool {
    let p: Vec<&str> = path.trim_end_matches('/').split('/').collect();
    p.len() == 4 && p[1].eq_ignore_ascii_case("users") && (p[3].eq_ignore_ascii_case("password") || p[3].eq_ignore_ascii_case("easypassword"))
}

const HOP: [&str; 8] = ["connection", "keep-alive", "proxy-authenticate", "proxy-authorization", "te", "trailer", "transfer-encoding", "upgrade"];

fn strip_hop(h: &mut HeaderMap) {
    for k in HOP {
        h.remove(k);
    }
}

fn is_websocket(h: &HeaderMap) -> bool {
    h.get(header::UPGRADE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
}

fn page(status: StatusCode, text: &str) -> Response<Body> {
    let mut r = Response::new(full(format!("<!doctype html><meta charset=utf-8><title>Video and music</title><p>{text}</p>\n")));
    *r.status_mut() = status;
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

impl Door {
    pub fn new(jellyfin: Jellyfin, state_dir: PathBuf) -> Arc<Door> {
        Arc::new(Door { jellyfin, state_dir, accounts: RwLock::new(None), media: None })
    }

    pub fn with_media(jellyfin: Jellyfin, state_dir: PathBuf, media: PathBuf) -> Arc<Door> {
        Arc::new(Door { jellyfin, state_dir, accounts: RwLock::new(None), media: Some(media) })
    }

    /// Ask Jellyfin to look at its libraries again whenever the folders
    /// change (a folder given or taken back, a drive opened or ejected).
    pub async fn watch(&self, every: Duration) {
        let Some(media) = self.media.clone() else { return };
        let mut last = snapshot(&media);
        loop {
            tokio::time::sleep(every).await;
            let now = snapshot(&media);
            if now == last {
                continue;
            }
            let Some(acc) = self.accounts.read().await.clone() else { continue };
            match self.jellyfin.call(Method::POST, "/Library/Refresh", "curator", Some(&acc.curator.token), None).await {
                Ok(a) if a.status.is_success() => {
                    eprintln!("deltos-media-door: the library folders changed; Jellyfin looks again");
                    last = now;
                }
                Ok(a) => eprintln!("deltos-media-door: asking Jellyfin to look again: {}", a.status),
                Err(e) => eprintln!("deltos-media-door: asking Jellyfin to look again: {e}"),
            }
        }
    }

    /// Set Jellyfin up, trying again until it answers.
    pub async fn ready(&self) -> Accounts {
        let mut wait = Duration::from_secs(1);
        loop {
            match self.jellyfin.set_up(&self.state_dir).await {
                Ok(a) => {
                    *self.accounts.write().await = Some(a.clone());
                    eprintln!("deltos-media-door: Jellyfin is set up; the door is open");
                    return a;
                }
                Err(e) => {
                    eprintln!("deltos-media-door: waiting for Jellyfin: {e}");
                    tokio::time::sleep(wait).await;
                    wait = (wait * 2).min(Duration::from_secs(15));
                }
            }
        }
    }

    /// Jellyfin's own health, through the door.
    async fn healthy(&self) -> bool {
        if self.accounts.read().await.is_none() {
            return false;
        }
        matches!(self.jellyfin.call(Method::GET, "/health", "curator", None, None).await, Ok(a) if a.status.is_success())
    }

    pub async fn handle(self: Arc<Self>, req: Request<Incoming>) -> Result<Response<Body>, hyper::Error> {
        let path = req.uri().path().to_string();
        if path == "/.door/health" {
            return Ok(if self.healthy().await { page(StatusCode::OK, "ok") } else { page(StatusCode::SERVICE_UNAVAILABLE, "not ready") });
        }
        let Some(acc) = self.accounts.read().await.clone() else {
            return Ok(page(StatusCode::SERVICE_UNAVAILABLE, "Video and music is still starting. Try again in a minute."));
        };
        let curate = may_curate(req.headers());
        if req.method() == Method::GET && (path == "/" || path == "/index.html") {
            let who = if curate { &acc.curator } else { &acc.viewer };
            let proto = req.headers().get("x-forwarded-proto").and_then(|v| v.to_str().ok()).unwrap_or("http");
            let host = req
                .headers()
                .get("x-forwarded-host")
                .or_else(|| req.headers().get(header::HOST))
                .and_then(|v| v.to_str().ok())
                .unwrap_or("media.deltos.lan");
            let mut r = Response::new(full(start_page(&acc, who, &format!("{proto}://{host}"))));
            let h = r.headers_mut();
            h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
            h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            return Ok(r);
        }
        // the shared accounts are never signed out by one person's player
        if req.method() == Method::POST && path.eq_ignore_ascii_case("/Sessions/Logout") {
            let mut r = Response::new(empty());
            *r.status_mut() = StatusCode::NO_CONTENT;
            return Ok(r);
        }
        // nor have their passwords changed: the door alone knows them
        if req.method() == Method::POST && changes_password(&path) {
            return Ok(page(StatusCode::FORBIDDEN, "The shared accounts' passwords are kept by DeltOS."));
        }
        Ok(match self.forward(req, &acc, curate).await {
            Ok(r) => r,
            Err(e) => {
                eprintln!("deltos-media-door: {path}: {e}");
                page(StatusCode::BAD_GATEWAY, "Video and music is not answering. Try again in a minute.")
            }
        })
    }

    async fn forward(&self, mut req: Request<Incoming>, acc: &Accounts, curate: bool) -> Result<Response<Body>, String> {
        let websocket = is_websocket(req.headers());
        let client_upgrade = websocket.then(|| hyper::upgrade::on(&mut req));
        let (mut parts, body) = req.into_parts();
        parts.extensions = Default::default();
        strip_hop(&mut parts.headers);
        if !curate {
            demote(&mut parts, &acc.curator.token, &acc.viewer.token);
        }
        if let Ok(v) = HeaderValue::from_str(&self.jellyfin.addr) {
            parts.headers.insert(header::HOST, v);
        }
        if websocket {
            parts.headers.insert(header::CONNECTION, HeaderValue::from_static("upgrade"));
            parts.headers.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
        }
        let out = Request::from_parts(parts, body.boxed());
        let mut resp = self.jellyfin.send(out).await?;
        if resp.status() == StatusCode::SWITCHING_PROTOCOLS {
            let Some(client) = client_upgrade else { return Err("Jellyfin switched protocols unasked".into()) };
            let up = hyper::upgrade::on(&mut resp);
            tokio::spawn(async move {
                if let (Ok(c), Ok(u)) = (client.await, up.await) {
                    let _ = tokio::io::copy_bidirectional(&mut TokioIo::new(c), &mut TokioIo::new(u)).await;
                }
            });
            let (mut p, _) = resp.into_parts();
            p.extensions = Default::default();
            return Ok(Response::from_parts(p, empty()));
        }
        let (mut p, b) = resp.into_parts();
        strip_hop(&mut p.headers);
        Ok(Response::from_parts(p, b.boxed()))
    }
}

/// Serve the door on `listen`, setting Jellyfin up in the background.
pub async fn serve(door: Arc<Door>, listen: SocketAddr) -> std::io::Result<()> {
    let l = tokio::net::TcpListener::bind(listen).await?;
    eprintln!("deltos-media-door: listening on {listen}, Jellyfin at {}", door.jellyfin.addr);
    let d = door.clone();
    tokio::spawn(async move {
        d.ready().await;
        d.watch(Duration::from_secs(30)).await;
    });
    loop {
        let (s, _) = l.accept().await?;
        let d = door.clone();
        tokio::spawn(async move {
            let svc = hyper::service::service_fn(move |r| d.clone().handle(r));
            let _ = hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(s), svc).with_upgrades().await;
        });
    }
}

/// The container's health check: the door's own health page (a `FROM
/// scratch` image has no `wget`).
pub async fn check(addr: &str) -> bool {
    let j = Jellyfin { addr: addr.to_string() };
    matches!(j.call(Method::GET, "/.door/health", "check", None, None).await, Ok(a) if a.status.is_success())
}
