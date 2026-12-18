//! `deltd` as the add-ons' proxy (docs/addon-platform.md §8, §9): the
//! one-time code, the door cookie, the live checks, the headers the add-on
//! is given, streaming and WebSocket, over real sockets.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex};

use deltlib::addonproxy::Addons;
use deltlib::catalog::Catalog;
use deltlib::identity::{Identity, Session};
use deltlib::library::Library;
use deltlib::server::{router, AppState};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const WEBOS: &str = "home.deltos.lan";

/// Sessions that can be signed out and have permissions taken away.
#[derive(Default)]
struct People(Mutex<HashMap<String, Session>>);

impl People {
    fn put(&self, token: &str, profile: &str, perms: &[&str], secure: bool) {
        let s = Session {
            profile_id: profile.into(),
            browser_id: format!("b-{profile}"),
            secure,
            permissions: perms.iter().map(|p| p.to_string()).collect::<BTreeSet<_>>(),
            csrf: format!("csrf-{profile}"),
            display_name: format!("Ana Lí {profile}"),
            ..Default::default()
        };
        self.0.lock().unwrap().insert(token.into(), s);
    }
    fn drop_token(&self, token: &str) {
        self.0.lock().unwrap().remove(token);
    }
}

struct Ident(Arc<People>);

impl Identity for Ident {
    fn session_by_token(&self, token: &str) -> Option<Session> {
        self.0 .0.lock().unwrap().get(token).cloned()
    }
    fn session_for_partition(&self, _: &str) -> Option<Session> {
        None
    }
    fn partition_for(&self, _: &Session) -> Option<String> {
        None
    }
    fn access(&self, profile_id: &str) -> Option<Session> {
        let s = self.0 .0.lock().unwrap().values().find(|s| s.profile_id == profile_id).cloned()?;
        Some(Session { secure: false, csrf: String::new(), browser_id: String::new(), ..s })
    }
    fn directory(&self) -> Option<Vec<Session>> {
        let all: Vec<Session> = self.0 .0.lock().unwrap().values().filter(|s| !s.guest).cloned().collect();
        Some(all.into_iter().map(|s| Session { secure: false, csrf: String::new(), browser_id: String::new(), ..s }).collect())
    }
}

/// An add-on: answers every request with what it was sent, as JSON; on a
/// WebSocket upgrade, switches and echoes bytes back.
async fn upstream() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            tokio::spawn(async move {
                let (head, rest) = read_head(&mut s).await;
                let mut lines = head.split("\r\n");
                let first = lines.next().unwrap_or("").to_string();
                let headers: Vec<(String, String)> = lines
                    .filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string())))
                    .collect();
                let get = |k: &str| headers.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
                if get("upgrade").as_deref() == Some("websocket") {
                    s.write_all(b"HTTP/1.1 101 Switching Protocols\r\nConnection: upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: x\r\n\r\n").await.unwrap();
                    let mut b = [0u8; 64];
                    while let Ok(n) = s.read(&mut b).await {
                        if n == 0 || s.write_all(&b[..n]).await.is_err() {
                            break;
                        }
                    }
                    return;
                }
                let len: usize = get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
                let mut body = rest;
                while body.len() < len {
                    let mut b = vec![0u8; 65536];
                    let n = s.read(&mut b).await.unwrap();
                    body.extend_from_slice(&b[..n]);
                }
                let v = json!({ "line": first, "headers": headers, "body_len": body.len() });
                let text = v.to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nSet-Cookie: own=1; Path=/\r\nSet-Cookie: deltos-app=stolen; Path=/\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                );
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    });
    port
}

async fn read_head(s: &mut TcpStream) -> (String, Vec<u8>) {
    let mut buf = Vec::new();
    let mut b = [0u8; 4096];
    loop {
        let n = s.read(&mut b).await.unwrap();
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&b[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = buf[i + 4..].to_vec();
            return (String::from_utf8_lossy(&buf[..i]).into_owned(), rest);
        }
    }
    (String::from_utf8_lossy(&buf).into_owned(), vec![])
}

struct Answer {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Answer {
    fn header(&self, k: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str())
    }
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// One request on its own connection to deltd, read to the end.
async fn send(port: u16, method: &str, host: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> Answer {
    let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Length: {}\r\n", body.len());
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).await.unwrap();
    s.write_all(body).await.unwrap();
    let mut all = Vec::new();
    s.read_to_end(&mut all).await.unwrap();
    let i = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8_lossy(&all[..i]).into_owned();
    let mut lines = head.split("\r\n");
    let status = lines.next().unwrap().split(' ').nth(1).unwrap().parse().unwrap();
    let headers: Vec<(String, String)> = lines.filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))).collect();
    let mut body = all[i + 4..].to_vec();
    if headers.iter().any(|(k, v)| k == "transfer-encoding" && v == "chunked") {
        body = dechunk(&body);
    }
    Answer { status, headers, body }
}

fn dechunk(mut b: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let i = b.windows(2).position(|w| w == b"\r\n").unwrap();
        let n = usize::from_str_radix(std::str::from_utf8(&b[..i]).unwrap().trim(), 16).unwrap();
        if n == 0 {
            return out;
        }
        out.extend_from_slice(&b[i + 2..i + 2 + n]);
        b = &b[i + 4 + n..];
    }
}

fn routes(path: &Path, port: u16, running: bool) {
    let r = json!({ "schema": 1, "apps": [
        { "id": "notes", "name": "Notes", "summary": "Write notes.", "host": "notes", "port": port,
          "requires": ["notes.read"], "secure_only": false, "permissions": ["notes.read", "notes.share"],
          "secure_permissions": ["notes.share"], "sign_in": "forward_auth", "running": running, "key_paths": ["/opds"] },
        { "id": "vault", "name": "Vault", "summary": "Secrets.", "host": "vault", "port": port,
          "requires": ["vault.open"], "secure_only": true, "permissions": ["vault.open"],
          "sign_in": "forward_auth", "running": true }
    ]});
    std::fs::write(path, r.to_string()).unwrap();
}

struct Rig {
    _dir: tempfile::TempDir,
    port: u16,
    people: Arc<People>,
    routes: std::path::PathBuf,
    up: u16,
}

async fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let packs = dir.path().join("packs");
    std::fs::create_dir(&packs).unwrap();
    let lib = Arc::new(Library::new(&packs, Catalog::in_memory().unwrap(), 2));
    let people = Arc::new(People::default());
    people.put("ana", "p-ana", &["notes.read"], false);
    people.put("bo", "p-bo", &["library.read"], false);
    people.put("admin", "p-admin", &["*"], false);
    let up = upstream().await;
    let routes_path = dir.path().join("addon-routes.json");
    routes(&routes_path, up, true);
    let personal = Arc::new(deltlib::personal::Store::in_memory().unwrap());
    let app = router(
        AppState::new(lib, Arc::new(Ident(Arc::clone(&people))), WEBOS).with_addons(Arc::new(Addons::new(Some(routes_path.clone())))).with_personal(Some(personal)),
    );
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(deltlib::tls::serve(l, app, None));
    Rig { _dir: dir, port, people, routes: routes_path, up }
}

impl Rig {
    async fn open(&self, token: &str, id: &str) -> Answer {
        let cookie = format!("delt_session={token}");
        let csrf = format!("csrf-p-{token}");
        send(self.port, "POST", WEBOS, &format!("/api/v1/apps/{id}/open"), &[("cookie", &cookie), ("origin", "http://home.deltos.lan"), ("x-delt-csrf", &csrf)], b"").await
    }
    /// Open `id` as `token` and walk through the code: the door cookie.
    async fn enter(&self, token: &str, id: &str) -> String {
        let a = self.open(token, id).await;
        assert_eq!(a.status, 200, "{}", a.text());
        let url = a.json()["url"].as_str().unwrap().to_string();
        let path = &url[url.find("/.deltos/").unwrap()..];
        let e = send(self.port, "GET", &format!("{id}.deltos.lan"), path, &[], b"").await;
        assert_eq!(e.status, 303, "{}", e.text());
        assert_eq!(e.header("location"), Some("/"));
        let c = e.header("set-cookie").unwrap().to_string();
        assert!(c.starts_with("deltos-app=") && c.contains("HttpOnly") && c.contains("SameSite=Lax") && !c.contains("Domain"), "{c}");
        c.split(';').next().unwrap().to_string()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_opens_an_add_on_with_a_one_time_code() {
    let r = rig().await;
    // the launcher lists what each person may open
    let l = send(r.port, "GET", WEBOS, "/api/v1/launcher", &[("cookie", "delt_session=ana")], b"").await;
    assert_eq!(l.json()["apps"], json!([{ "id": "notes", "name": "Notes", "summary": "Write notes.", "host": "notes.deltos.lan" }]));
    let l = send(r.port, "GET", WEBOS, "/api/v1/launcher", &[("cookie", "delt_session=bo")], b"").await;
    assert_eq!(l.json()["apps"], json!([]));
    assert_eq!(send(r.port, "GET", WEBOS, "/api/v1/launcher", &[], b"").await.status, 401);

    // the code: only for those who hold the permission, only from the WebOS
    let a = r.open("ana", "notes").await;
    let url = a.json()["url"].as_str().unwrap().to_string();
    assert!(url.starts_with("http://notes.deltos.lan/.deltos/enter?code="), "{url}");
    assert_eq!(r.open("bo", "notes").await.status, 403);
    assert_eq!(r.open("ana", "nothing").await.status, 404);
    let no_origin = send(r.port, "POST", WEBOS, "/api/v1/apps/notes/open", &[("cookie", "delt_session=ana"), ("x-delt-csrf", "csrf-p-ana")], b"").await;
    assert_eq!(no_origin.status, 403, "a write from elsewhere is refused");
    // a secure_only add-on over plain HTTP: not even for an admin
    assert_eq!(r.open("admin", "vault").await.json()["code"], "secure_connection_required");

    // no door: the box's own page, never the add-on
    let n = send(r.port, "GET", "notes.deltos.lan", "/", &[], b"").await;
    assert_eq!(n.status, 403);
    assert!(n.text().contains("Open this add-on from DeltOS") && n.text().contains("http://home.deltos.lan/"), "{}", n.text());

    // a code works once, on its own host only
    let path = &url[url.find("/.deltos/").unwrap()..];
    assert_eq!(send(r.port, "GET", "vault.deltos.lan", path, &[], b"").await.status, 403, "another add-on's host");
    let a = r.open("ana", "notes").await;
    let url = a.json()["url"].as_str().unwrap().to_string();
    let path = url[url.find("/.deltos/").unwrap()..].to_string();
    let first = send(r.port, "GET", "notes.deltos.lan", &path, &[], b"").await;
    assert_eq!(first.status, 303);
    assert_eq!(send(r.port, "GET", "notes.deltos.lan", &path, &[], b"").await.status, 403, "used once");
    let door = first.header("set-cookie").unwrap().split(';').next().unwrap().to_string();

    // through the door: forwarded, with the box's own headers and nothing
    // the browser made up; the door cookie never reaches the add-on
    let cookies = format!("{door}; own=7");
    let f = send(
        r.port,
        "POST",
        "notes.deltos.lan",
        "/save?x=1",
        &[("cookie", &cookies), ("x-deltos-profile", "p-admin"), ("x-forwarded-for", "6.6.6.6"), ("content-type", "text/plain")],
        &vec![b'a'; 300_000],
    )
    .await;
    assert_eq!(f.status, 200, "{}", f.text());
    let v = f.json();
    assert_eq!(v["line"], "POST /save?x=1 HTTP/1.1");
    assert_eq!(v["body_len"], 300_000, "the body is streamed through whole");
    let h: HashMap<String, Vec<String>> = v["headers"].as_array().unwrap().iter().fold(HashMap::new(), |mut m, p| {
        m.entry(p[0].as_str().unwrap().to_string()).or_default().push(p[1].as_str().unwrap().to_string());
        m
    });
    assert_eq!(h["x-deltos-profile"], vec!["p-ana"], "only the box's");
    assert_eq!(h["x-deltos-name"], vec!["Ana%20L%C3%AD%20p%2Dana"]);
    assert_eq!(h["x-deltos-permissions"], vec!["notes.read"]);
    assert_eq!(h["x-deltos-secure"], vec!["0"]);
    assert_eq!(h["x-deltos-class"], vec![""], "no class: the header is there, empty");
    assert_eq!(h["x-forwarded-for"], vec!["127.0.0.1"]);
    assert_eq!(h["x-forwarded-proto"], vec!["http"]);
    assert_eq!(h["x-forwarded-host"], vec!["notes.deltos.lan"]);
    assert_eq!(h["cookie"], vec!["own=7"]);
    // the add-on's own cookie comes back; one posing as the door does not
    let set: Vec<&str> = f.headers.iter().filter(|(k, _)| k == "set-cookie").map(|(_, v)| v.as_str()).collect();
    assert_eq!(set, vec!["own=1; Path=/"]);

    // /.deltos/ is the box's, never forwarded
    assert_eq!(send(r.port, "GET", "notes.deltos.lan", "/.deltos/other", &[("cookie", &door)], b"").await.status, 404);

    // a permission taken away closes the door at once (no add-on page)
    r.people.put("ana", "p-ana", &["library.read"], false);
    assert_eq!(send(r.port, "GET", "notes.deltos.lan", "/", &[("cookie", &door)], b"").await.status, 403);
    r.people.put("ana", "p-ana", &["notes.read"], false);
    assert_eq!(send(r.port, "GET", "notes.deltos.lan", "/", &[("cookie", &door)], b"").await.status, 200);
    // signing out closes it for good
    r.people.drop_token("ana");
    let gone = send(r.port, "GET", "notes.deltos.lan", "/", &[("cookie", &door)], b"").await;
    assert!(gone.status == 403 && gone.text().contains("signed out"), "{}", gone.text());
    r.people.put("ana", "p-ana", &["notes.read"], false);
    assert_eq!(send(r.port, "GET", "notes.deltos.lan", "/", &[("cookie", &door)], b"").await.status, 403, "the same door stays shut");

    // switched off by the admin: the box says so, and no code is given
    let door = r.enter("ana", "notes").await;
    routes(&r.routes, r.up, false);
    tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
    let off = send(r.port, "GET", "notes.deltos.lan", "/", &[("cookie", &door)], b"").await;
    assert!(off.status == 503 && off.text().contains("switched off"), "{}", off.text());
    assert_eq!(r.open("ana", "notes").await.status, 409);
    assert_eq!(send(r.port, "GET", WEBOS, "/api/v1/launcher", &[("cookie", "delt_session=ana")], b"").await.json()["apps"], json!([]));
    // and a host no add-on answers on is refused as before
    assert_eq!(send(r.port, "GET", "other.deltos.lan", "/", &[], b"").await.status, 404);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_websocket_passes_through_and_a_silent_add_on_is_named() {
    let r = rig().await;
    let door = r.enter("ana", "notes").await;
    let mut s = TcpStream::connect(("127.0.0.1", r.port)).await.unwrap();
    let req = format!(
        "GET /live HTTP/1.1\r\nHost: notes.deltos.lan\r\nCookie: {door}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let (head, _) = read_head(&mut s).await;
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    assert!(head.to_ascii_lowercase().contains("upgrade: websocket"), "{head}");
    s.write_all(b"hello through the box").await.unwrap();
    let mut b = [0u8; 21];
    tokio::time::timeout(std::time::Duration::from_secs(5), s.read_exact(&mut b)).await.unwrap().unwrap();
    assert_eq!(&b, b"hello through the box");

    // an add-on whose port nobody answers on
    let free = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
    routes(&r.routes, free, true);
    tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
    let a = send(r.port, "GET", "notes.deltos.lan", "/", &[("cookie", &door)], b"").await;
    assert!(a.status == 502 && a.text().contains("not answering"), "{}", a.text());
}

fn basic(user: &str, key: &str) -> String {
    use base64::Engine;
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{key}")))
}

#[tokio::test(flavor = "multi_thread")]
async fn an_e_reader_app_reaches_a_key_path_with_an_app_key() {
    let r = rig().await;
    let keys = |door: &str| [("cookie", door.to_string())];
    // keys are made on the add-on's own host, behind its door
    assert_eq!(send(r.port, "GET", "notes.deltos.lan", "/.deltos/keys", &[], b"").await.status, 401);
    let door = r.enter("ana", "notes").await;
    let k = keys(&door);
    let kh: Vec<(&str, &str)> = k.iter().map(|(a, b)| (*a, b.as_str())).collect();
    let l = send(r.port, "GET", "notes.deltos.lan", "/.deltos/keys", &kh, b"").await;
    assert_eq!(l.status, 200, "{}", l.text());
    assert_eq!(l.json(), json!({ "keys": [], "paths": ["http://notes.deltos.lan/opds"], "user": "deltos" }));
    // a key is made only from the add-on's own page, as JSON
    let body = br#"{"label":"My tablet"}"#;
    let mut post = kh.clone();
    post.push(("content-type", "application/json"));
    assert_eq!(send(r.port, "POST", "notes.deltos.lan", "/.deltos/keys", &post, body).await.status, 403, "no Origin");
    post.push(("origin", "http://notes.deltos.lan"));
    let m = send(r.port, "POST", "notes.deltos.lan", "/.deltos/keys", &post, body).await;
    assert_eq!(m.status, 201, "{}", m.text());
    let key = m.json()["key"].as_str().unwrap().to_string();
    let id = m.json()["id"].as_str().unwrap().to_string();
    assert_eq!(key.len(), 48);
    let l = send(r.port, "GET", "notes.deltos.lan", "/.deltos/keys", &kh, b"").await.json();
    assert_eq!(l["keys"][0]["label"], "My tablet");
    assert!(l["keys"][0].get("key").is_none() && !l.to_string().contains(&key), "the key is shown once and never kept");
    // an add-on with no key paths has no keys
    assert_eq!(send(r.port, "GET", "vault.deltos.lan", "/.deltos/keys", &kh, b"").await.status, 404);

    // the e-reader app: no key, a wrong key, then the key
    let feed = send(r.port, "GET", "notes.deltos.lan", "/opds", &[], b"").await;
    assert_eq!(feed.status, 401);
    assert_eq!(feed.header("www-authenticate"), Some(r#"Basic realm="Notes on DeltOS", charset="UTF-8""#));
    let wrong = basic("deltos", &"0".repeat(48));
    assert_eq!(send(r.port, "GET", "notes.deltos.lan", "/opds", &[("authorization", &wrong)], b"").await.status, 401);
    let good = basic("deltos", &key);
    let f = send(r.port, "GET", "notes.deltos.lan", "/opds/file/x", &[("authorization", &good), ("x-deltos-secure", "1")], b"").await;
    assert_eq!(f.status, 200, "{}", f.text());
    let v = f.json();
    assert_eq!(v["line"], "GET /opds/file/x HTTP/1.1");
    let h: HashMap<String, String> = v["headers"].as_array().unwrap().iter().map(|p| (p[0].as_str().unwrap().to_string(), p[1].as_str().unwrap().to_string())).collect();
    assert_eq!(h["x-deltos-profile"], "p-ana");
    assert_eq!(h["x-deltos-permissions"], "notes.read");
    assert_eq!(h["x-deltos-secure"], "0", "a key is never a secure session");
    assert!(!h.contains_key("authorization"), "the key never reaches the add-on");
    // only on its key paths: anywhere else the door is wanted
    assert_eq!(send(r.port, "GET", "notes.deltos.lan", "/save", &[("authorization", &good)], b"").await.status, 403);
    assert_eq!(send(r.port, "GET", "notes.deltos.lan", "/opdsx", &[("authorization", &good)], b"").await.status, 403);
    // checked live: a permission taken away, the person gone
    r.people.put("ana", "p-ana", &["library.read"], false);
    assert_eq!(send(r.port, "GET", "notes.deltos.lan", "/opds", &[("authorization", &good)], b"").await.status, 401);
    r.people.drop_token("ana");
    assert_eq!(send(r.port, "GET", "notes.deltos.lan", "/opds", &[("authorization", &good)], b"").await.status, 401);
    r.people.put("ana", "p-ana", &["notes.read"], false);
    assert_eq!(send(r.port, "GET", "notes.deltos.lan", "/opds", &[("authorization", &good)], b"").await.status, 200);
    // its owner ends it
    let door = r.enter("ana", "notes").await;
    let del = send(r.port, "DELETE", "notes.deltos.lan", &format!("/.deltos/keys/{id}"), &[("cookie", &door), ("origin", "http://notes.deltos.lan")], b"").await;
    assert_eq!(del.status, 200, "{}", del.text());
    assert_eq!(send(r.port, "GET", "notes.deltos.lan", "/opds", &[("authorization", &good)], b"").await.status, 401);
    // at most ten keys
    let mut post: Vec<(&str, &str)> = vec![("cookie", &door), ("content-type", "application/json"), ("origin", "http://notes.deltos.lan")];
    post.truncate(3);
    for _ in 0..10 {
        assert_eq!(send(r.port, "POST", "notes.deltos.lan", "/.deltos/keys", &post, b"{}").await.status, 201);
    }
    assert_eq!(send(r.port, "POST", "notes.deltos.lan", "/.deltos/keys", &post, b"{}").await.status, 409);
}

/// An add-on that asked for the directory and takes part in notifications:
/// keeps the directory it is sent (answering its digest) and answers what is
/// new with the person's name and class; `slow` waits past deltd's limit.
async fn bridge_upstream(slow: bool, held: Arc<Mutex<(String, usize)>>) -> u16 {
    use sha2::Digest;
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            let held = Arc::clone(&held);
            tokio::spawn(async move {
                let (head, rest) = read_head(&mut s).await;
                let mut lines = head.split("\r\n");
                let first = lines.next().unwrap_or("").to_string();
                let headers: Vec<(String, String)> = lines
                    .filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string())))
                    .collect();
                let get = |k: &str| headers.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()).unwrap_or_default();
                let len: usize = get("content-length").parse().unwrap_or(0);
                let mut body = rest;
                while body.len() < len {
                    let mut b = vec![0u8; 65536];
                    let n = s.read(&mut b).await.unwrap();
                    body.extend_from_slice(&b[..n]);
                }
                let answer = if first.starts_with("GET /.deltos/directory ") {
                    json!({ "digest": held.lock().unwrap().0 })
                } else if first.starts_with("PUT /.deltos/directory ") {
                    let mut h = held.lock().unwrap();
                    h.0 = sha2::Sha256::digest(&body).iter().map(|b| format!("{b:02x}")).collect();
                    h.1 += 1;
                    json!({ "people": serde_json::from_slice::<Value>(&body).unwrap()["people"].as_array().unwrap().len() })
                } else if first.starts_with("GET /.deltos/notifications ") {
                    if slow {
                        tokio::time::sleep(std::time::Duration::from_secs(4)).await;
                    }
                    json!({ "count": 2, "items": [
                        { "title": get("x-deltos-name"), "body": get("x-deltos-class"), "at": 7, "open": "/#/c/1" },
                        { "title": "x", "body": "y", "at": 8, "open": "https://elsewhere.example/" }
                    ]})
                } else {
                    json!({ "line": first })
                };
                let text = answer.to_string();
                let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len());
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    });
    port
}

#[tokio::test(flavor = "multi_thread")]
async fn the_box_tells_add_ons_its_people_and_asks_them_what_is_new() {
    let dir = tempfile::tempdir().unwrap();
    let packs = dir.path().join("packs");
    std::fs::create_dir(&packs).unwrap();
    let lib = Arc::new(Library::new(&packs, Catalog::in_memory().unwrap(), 2));
    let people = Arc::new(People::default());
    people.put("ana", "p-ana", &["chat.use"], false);
    people.put("bo", "p-bo", &["library.read"], false);
    people.put("tess", "p-tess", &["chat.use", "chat.anyone", "chat.moderate", "packs.manage"], false);
    {
        let mut all = people.0.lock().unwrap();
        all.get_mut("ana").unwrap().class_or_group = Some("7B Ñ".into());
        let mut g = all["bo"].clone();
        g.guest = true;
        g.profile_id = "guest".into();
        g.permissions = ["chat.use".to_string()].into();
        all.insert("guest".into(), g);
    }
    let held = Arc::new(Mutex::new((String::new(), 0usize)));
    let quick = bridge_upstream(false, Arc::clone(&held)).await;
    let slow = bridge_upstream(true, Arc::new(Mutex::new((String::new(), 0)))).await;
    let app = |id: &str, host: &str, port: u16, directory: bool| json!({
        "id": id, "name": id.to_uppercase(), "summary": "", "host": host, "port": port,
        "requires": ["chat.use"], "secure_only": false, "permissions": ["chat.use", "chat.anyone", "chat.moderate"],
        "secure_permissions": ["chat.moderate"], "sign_in": "forward_auth", "running": true,
        "directory": directory, "notifications": true });
    let routes_path = dir.path().join("addon-routes.json");
    std::fs::write(&routes_path, json!({ "schema": 1, "apps": [app("chat", "chat", quick, true), app("slow", "slow", slow, false)] }).to_string()).unwrap();
    let addons = Arc::new(Addons::new(Some(routes_path)));
    let ident: Arc<dyn Identity> = Arc::new(Ident(Arc::clone(&people)));
    let app = router(AppState::new(lib, Arc::clone(&ident), WEBOS).with_addons(Arc::clone(&addons)));
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(deltlib::tls::serve(l, app, None));

    // the directory: sent to the add-on that asked, then not again until it changes
    assert_eq!(deltlib::addonbridge::sync_directories(&addons, Arc::clone(&ident), WEBOS).await, vec!["chat"]);
    assert_eq!(held.lock().unwrap().1, 1);
    assert!(deltlib::addonbridge::sync_directories(&addons, Arc::clone(&ident), WEBOS).await.is_empty(), "the add-on holds it already");
    people.put("bo", "p-bo", &["chat.use"], false);
    assert_eq!(deltlib::addonbridge::sync_directories(&addons, Arc::clone(&ident), WEBOS).await, vec!["chat"], "a person joined");
    // what it holds now is exactly what deltd would send: everyone who may open it, never Guest
    let people_now = ident.directory().unwrap();
    let route = addons.routes().by_id("chat").unwrap().clone();
    let d = deltlib::addonbridge::directory_for(&route, &people_now);
    assert_eq!(held.lock().unwrap().0, deltlib::addonbridge::digest(&serde_json::to_vec(&d).unwrap()));
    let ids: Vec<&str> = d["people"].as_array().unwrap().iter().map(|p| p["profile"].as_str().unwrap()).collect();
    assert_eq!(ids, ["p-ana", "p-bo", "p-tess"]);
    assert_eq!(d["people"][2]["permissions"], json!(["chat.use", "chat.anyone"]), "never a secure-only one");

    // what is new: asked as the person, kept to shape; a slow add-on is left out
    let started = std::time::Instant::now();
    let n = send(port, "GET", WEBOS, "/api/v1/notifications", &[("cookie", "delt_session=ana")], b"").await;
    assert!(started.elapsed() < std::time::Duration::from_millis(3500), "not waited for past its limit");
    assert_eq!(n.status, 200, "{}", n.text());
    assert_eq!(n.header("cache-control"), Some("no-store"));
    let apps = n.json()["apps"].as_array().unwrap().clone();
    assert_eq!(apps.len(), 1, "{apps:?}");
    assert_eq!(apps[0]["id"], "chat");
    assert_eq!(apps[0]["host"], "chat.deltos.lan");
    assert_eq!(apps[0]["count"], 2);
    assert_eq!(apps[0]["items"][0]["title"], "Ana%20L%C3%AD%20p%2Dana");
    assert_eq!(apps[0]["items"][0]["body"], "7B%20%C3%91", "the class header, percent-encoded");
    assert_eq!(apps[0]["items"][1]["open"], "/", "only a path on its own host");
    // someone who may not open it, Guest, and nobody
    people.put("bo", "p-bo", &["library.read"], false);
    assert_eq!(send(port, "GET", WEBOS, "/api/v1/notifications", &[("cookie", "delt_session=bo")], b"").await.json()["apps"], json!([]));
    assert_eq!(send(port, "GET", WEBOS, "/api/v1/notifications", &[("cookie", "delt_session=guest")], b"").await.json()["apps"], json!([]));
    assert_eq!(send(port, "GET", WEBOS, "/api/v1/notifications", &[], b"").await.status, 401);
}
