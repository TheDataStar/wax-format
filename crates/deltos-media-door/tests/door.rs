//! The door against a stand-in Jellyfin: the parts of Jellyfin 10.11's API
//! the door uses, with its answers' shapes (`docs/media-hub.md` §3, stage 39).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use deltos_media_door::{Door, Jellyfin, CURATOR_NAME, VIEWER_NAME};
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::{Method, Request, Response};
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Default)]
struct Fake {
    wizard_done: bool,
    /// name -> (id, password)
    users: HashMap<String, (String, String)>,
    admin: Option<String>,
    /// token -> user name
    tokens: HashMap<String, String>,
    next: u32,
    /// libraries: (name, kind, path)
    libraries: Vec<(String, String, String)>,
    refreshes: u32,
    /// every request the stand-in saw: (method, path and query, auth header)
    seen: Vec<(String, String, String)>,
}

type Shared = Arc<Mutex<Fake>>;

fn token_of(auth: &str) -> Option<String> {
    let i = auth.find("Token=\"")? + 7;
    Some(auth[i..].split('"').next()?.to_string())
}

async fn fake(state: Shared, req: Request<Incoming>) -> Result<Response<Full<Bytes>>, hyper::Error> {
    let method = req.method().clone();
    let pq = req.uri().path_and_query().map(|p| p.to_string()).unwrap_or_default();
    let path = req.uri().path().to_string();
    let auth = req.headers().get("x-emby-authorization").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    // the WebSocket stand-in: echo one line back
    if req.headers().get("upgrade").is_some() {
        state.lock().unwrap().seen.push((method.to_string(), pq.clone(), auth.clone()));
        tokio::spawn(async move {
            if let Ok(up) = hyper::upgrade::on(req).await {
                let mut io = TokioIo::new(up);
                let mut b = [0u8; 64];
                if let Ok(n) = io.read(&mut b).await {
                    let _ = io.write_all(&b[..n]).await;
                }
            }
        });
        let r = Response::builder().status(101).header("connection", "upgrade").header("upgrade", "websocket").body(Full::default()).unwrap();
        return Ok(r);
    }
    let body = req.into_body().collect().await?.to_bytes();
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let mut s = state.lock().unwrap();
    s.seen.push((method.to_string(), pq.clone(), auth.clone()));
    let user = token_of(&auth).and_then(|t| s.tokens.get(&t).cloned());
    let ok = |v: Value| Response::builder().status(200).header("content-type", "application/json").body(Full::from(v.to_string())).unwrap();
    let status = |c: u16| Response::builder().status(c).body(Full::default()).unwrap();
    let r = match (method.clone(), path.as_str()) {
        (Method::GET, "/health") => Response::new(Full::from("Healthy")),
        (Method::GET, "/System/Info/Public") => ok(json!({ "Id": "srv1", "ServerName": "box", "Version": "10.11.9", "StartupWizardCompleted": s.wizard_done })),
        (_, p) if p.starts_with("/Startup/") && s.wizard_done => status(401),
        (Method::POST, "/Startup/Configuration") => status(204),
        (Method::GET, "/Startup/User") => {
            if s.admin.is_none() {
                s.next += 1;
                let id = format!("u{}", s.next);
                s.users.insert("root".into(), (id.clone(), String::new()));
                s.admin = Some("root".into());
            }
            ok(json!({ "Name": s.admin, "Password": "" }))
        }
        (Method::POST, "/Startup/User") => {
            let old = s.admin.clone().unwrap();
            let entry = s.users.remove(&old).unwrap();
            let name = body["Name"].as_str().unwrap().to_string();
            s.users.insert(name.clone(), (entry.0, body["Password"].as_str().unwrap().to_string()));
            s.admin = Some(name);
            status(204)
        }
        (Method::POST, "/Startup/RemoteAccess") => status(204),
        (Method::POST, "/Startup/Complete") => {
            s.wizard_done = true;
            status(204)
        }
        (Method::POST, "/Users/AuthenticateByName") => {
            let name = body["Username"].as_str().unwrap_or("");
            match s.users.get(name).cloned() {
                Some((id, pw)) if pw == body["Pw"].as_str().unwrap_or("-") => {
                    s.next += 1;
                    let t = format!("tok{}", s.next);
                    s.tokens.insert(t.clone(), name.to_string());
                    ok(json!({ "User": { "Id": id, "Name": name }, "AccessToken": t }))
                }
                _ => status(401),
            }
        }
        (Method::POST, "/Users/New") => {
            if user.is_none() || user != s.admin {
                status(403)
            } else {
                s.next += 1;
                let id = format!("u{}", s.next);
                let name = body["Name"].as_str().unwrap().to_string();
                s.users.insert(name, (id.clone(), body["Password"].as_str().unwrap().to_string()));
                ok(json!({ "Id": id }))
            }
        }
        (Method::GET, "/Library/VirtualFolders") if user.is_some() && user == s.admin => {
            ok(Value::Array(s.libraries.iter().map(|(n, k, p)| json!({ "Name": n, "CollectionType": k, "Locations": [p] })).collect()))
        }
        (Method::POST, "/Library/VirtualFolders") if user.is_some() && user == s.admin => {
            let q: HashMap<String, String> = req_query(&pq);
            s.libraries.push((q["name"].clone(), q["collectionType"].clone(), q["paths"].clone()));
            status(204)
        }
        (Method::POST, "/Library/Refresh") if user.is_some() && user == s.admin => {
            s.refreshes += 1;
            status(204)
        }
        (Method::GET, "/Echo") => ok(json!({ "user": user, "query": pq })),
        _ => status(404),
    };
    Ok(r)
}

fn req_query(pq: &str) -> HashMap<String, String> {
    pq.split_once('?')
        .map(|(_, q)| q)
        .unwrap_or("")
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| (k.to_string(), v.replace("%2F", "/")))
        .collect()
}

async fn start_fake(state: Shared) -> SocketAddr {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (s, _) = l.accept().await.unwrap();
            let st = state.clone();
            tokio::spawn(async move {
                let svc = hyper::service::service_fn(move |r| fake(st.clone(), r));
                let _ = hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(s), svc).with_upgrades().await;
            });
        }
    });
    a
}

async fn start_door(jf: SocketAddr, dir: &std::path::Path) -> (Arc<Door>, SocketAddr) {
    let door = Door::new(Jellyfin { addr: jf.to_string() }, dir.to_path_buf());
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let a = l.local_addr().unwrap();
    drop(l);
    let d = door.clone();
    tokio::spawn(async move { deltos_media_door::serve(d, a).await });
    for _ in 0..100 {
        if door.accounts.read().await.is_some() {
            return (door, a);
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("the door never set Jellyfin up");
}

/// A request to the door with `deltd`'s headers.
async fn ask(door: SocketAddr, method: &str, path: &str, headers: &[(&str, &str)]) -> (u16, String) {
    let s = tokio::net::TcpStream::connect(door).await.unwrap();
    let (mut tx, link) = hyper::client::conn::http1::handshake(TokioIo::new(s)).await.unwrap();
    tokio::spawn(link);
    let mut b = Request::builder().method(method).uri(path).header("host", "media.deltos.lan");
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let r = tx.send_request(b.body(Full::<Bytes>::default()).unwrap()).await.unwrap();
    let st = r.status().as_u16();
    let body = r.into_body().collect().await.unwrap().to_bytes();
    (st, String::from_utf8_lossy(&body).into_owned())
}

/// The session the start page stores, as the web player will read it.
fn stored(page: &str) -> Value {
    let i = page.find("\"jellyfin_credentials\",").unwrap() + 23;
    let lit = &page[i..page[i..].find(");location").unwrap() + i];
    let inner: String = serde_json::from_str(&lit.replace("<\\/", "</")).unwrap();
    serde_json::from_str(&inner).unwrap()
}

const CURATOR_HDRS: [(&str, &str); 4] =
    [("x-deltos-permissions", "media.watch,media.curate"), ("x-deltos-secure", "1"), ("x-forwarded-proto", "https"), ("x-forwarded-host", "media.deltos.lan")];

#[tokio::test]
async fn sets_up_a_fresh_jellyfin_and_signs_each_person_in_as_the_right_account() {
    let tmp = tempfile::tempdir().unwrap();
    let st: Shared = Default::default();
    let jf = start_fake(st.clone()).await;
    let (door, at) = start_door(jf, tmp.path()).await;

    {
        let s = st.lock().unwrap();
        assert!(s.wizard_done, "the wizard is finished by the door");
        assert_eq!(s.admin.as_deref(), Some(CURATOR_NAME));
        assert!(s.users.contains_key(VIEWER_NAME));
        assert_eq!(s.users.len(), 2);
        // passwords long and random, and different
        let (c, v) = (&s.users[CURATOR_NAME].1, &s.users[VIEWER_NAME].1);
        assert!(c.len() >= 40 && v.len() >= 40 && c != v);
        // the two libraries over the drive folders, made once
        let libs: Vec<_> = s.libraries.iter().map(|(n, k, p)| (n.as_str(), k.as_str(), p.as_str())).collect();
        assert_eq!(libs, vec![("Videos", "homevideos", "/media/video"), ("Music", "music", "/media/music")]);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let m = std::fs::metadata(tmp.path().join("accounts.json")).unwrap().permissions().mode();
        assert_eq!(m & 0o777, 0o600);
    }
    let acc = door.accounts.read().await.clone().unwrap();

    // a viewer (no curate) is signed in as the viewer
    let (code, page) = ask(at, "GET", "/", &[("x-deltos-permissions", "media.watch"), ("x-deltos-secure", "0"), ("x-forwarded-proto", "http")]).await;
    assert_eq!(code, 200);
    let c = stored(&page);
    assert_eq!(c["Servers"][0]["AccessToken"], acc.viewer.token);
    assert_eq!(c["Servers"][0]["UserId"], acc.viewer.user_id);
    assert_eq!(c["Servers"][0]["Id"], "srv1");
    assert_eq!(c["Servers"][0]["ManualAddress"], "http://media.deltos.lan");
    assert!(!page.contains(&acc.curator.token));

    // a curator over HTTPS is the curator
    let (_, page) = ask(at, "GET", "/", &CURATOR_HDRS).await;
    assert_eq!(stored(&page)["Servers"][0]["AccessToken"], acc.curator.token);
    assert_eq!(stored(&page)["Servers"][0]["ManualAddress"], "https://media.deltos.lan");

    // curate held but not over a secure session: the viewer
    let (_, page) = ask(at, "GET", "/", &[("x-deltos-permissions", "media.curate"), ("x-deltos-secure", "0")]).await;
    assert_eq!(stored(&page)["Servers"][0]["AccessToken"], acc.viewer.token);
    // a permission merely containing the name is not it
    let (_, page) = ask(at, "GET", "/", &[("x-deltos-permissions", "media.curate.not"), ("x-deltos-secure", "1")]).await;
    assert_eq!(stored(&page)["Servers"][0]["AccessToken"], acc.viewer.token);
}

#[tokio::test]
async fn a_restart_reuses_its_accounts_and_makes_no_new_ones() {
    let tmp = tempfile::tempdir().unwrap();
    let st: Shared = Default::default();
    let jf = start_fake(st.clone()).await;
    let (_d1, _) = start_door(jf, tmp.path()).await;
    let before = st.lock().unwrap().users.clone();
    st.lock().unwrap().seen.clear();
    let (d2, _) = start_door(jf, tmp.path()).await;
    assert!(d2.accounts.read().await.is_some());
    {
        let s = st.lock().unwrap();
        assert_eq!(s.users, before, "no account made or changed");
        assert_eq!(s.libraries.len(), 2, "no library made twice");
        assert!(!s.seen.iter().any(|(_, p, _)| p.starts_with("/Startup/") || p == "/Users/New"), "{:?}", s.seen);
    }

    // the viewer gone (removed by the curator in Jellyfin): made again
    st.lock().unwrap().users.remove(VIEWER_NAME);
    let (_d3, _) = start_door(jf, tmp.path()).await;
    assert!(st.lock().unwrap().users.contains_key(VIEWER_NAME));
}

#[tokio::test]
async fn a_jellyfin_set_up_by_hand_is_not_taken_over() {
    let tmp = tempfile::tempdir().unwrap();
    let st: Shared = Default::default();
    {
        let mut s = st.lock().unwrap();
        s.wizard_done = true;
        s.users.insert(CURATOR_NAME.into(), ("u9".into(), "someone else's".into()));
        s.admin = Some(CURATOR_NAME.into());
    }
    let jf = start_fake(st.clone()).await;
    let err = Jellyfin { addr: jf.to_string() }.set_up(tmp.path()).await.unwrap_err();
    assert!(err.contains("set up by hand"), "{err}");
}

#[tokio::test]
async fn passes_requests_through_with_the_curators_token_only_for_curators() {
    let tmp = tempfile::tempdir().unwrap();
    let st: Shared = Default::default();
    let jf = start_fake(st.clone()).await;
    let (door, at) = start_door(jf, tmp.path()).await;
    let acc = door.accounts.read().await.clone().unwrap();
    let ct = format!(r#"MediaBrowser Client="Jellyfin Web", Token="{}""#, acc.curator.token);
    let q = format!("/Echo?api_key={}", acc.curator.token);

    // a curator keeps the curator's token
    let mut h = CURATOR_HDRS.to_vec();
    h.push(("x-emby-authorization", &ct));
    let (code, body) = ask(at, "GET", &q, &h).await;
    assert_eq!(code, 200);
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["user"], CURATOR_NAME);
    assert!(v["query"].as_str().unwrap().contains(&acc.curator.token));

    // someone who no longer may curate, still holding the curator's token
    // in their browser, is the viewer, in the header and in the query
    let (_, body) = ask(at, "GET", &q, &[("x-deltos-permissions", "media.watch"), ("x-deltos-secure", "1"), ("x-emby-authorization", &ct)]).await;
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["user"], VIEWER_NAME);
    assert!(!v["query"].as_str().unwrap().contains(&acc.curator.token));
    assert!(v["query"].as_str().unwrap().contains(&acc.viewer.token));
}

#[tokio::test]
async fn the_shared_accounts_are_never_signed_out_or_their_passwords_changed() {
    let tmp = tempfile::tempdir().unwrap();
    let st: Shared = Default::default();
    let jf = start_fake(st.clone()).await;
    let (door, at) = start_door(jf, tmp.path()).await;
    let acc = door.accounts.read().await.clone().unwrap();
    st.lock().unwrap().seen.clear();
    let (code, _) = ask(at, "POST", "/Sessions/Logout", &CURATOR_HDRS).await;
    assert_eq!(code, 204);
    for p in [format!("/Users/{}/Password", acc.viewer.user_id), format!("/users/{}/password/", acc.curator.user_id), format!("/Users/{}/EasyPassword", acc.curator.user_id)] {
        let (code, _) = ask(at, "POST", &p, &CURATOR_HDRS).await;
        assert_eq!(code, 403, "{p}");
    }
    assert!(st.lock().unwrap().seen.is_empty(), "none of these reached Jellyfin");
}

#[tokio::test]
async fn health_and_websocket_pass_through() {
    let tmp = tempfile::tempdir().unwrap();
    let st: Shared = Default::default();
    let jf = start_fake(st.clone()).await;
    let (door, at) = start_door(jf, tmp.path()).await;
    assert!(deltos_media_door::check(&at.to_string()).await);

    // the WebSocket: upgraded through, the token in the query demoted
    let acc = door.accounts.read().await.clone().unwrap();
    let mut s = tokio::net::TcpStream::connect(at).await.unwrap();
    let req = format!(
        "GET /socket?api_key={}&deviceId=x HTTP/1.1\r\nHost: media.deltos.lan\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nx-deltos-permissions: media.watch\r\nx-deltos-secure: 0\r\n\r\n",
        acc.curator.token
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut buf = vec![0u8; 1024];
    let n = s.read(&mut buf).await.unwrap();
    let head = String::from_utf8_lossy(&buf[..n]).to_string();
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    s.write_all(b"hello").await.unwrap();
    let n = s.read(&mut buf).await.unwrap();
    assert_eq!(&buf[..n], b"hello");
    let seen = st.lock().unwrap().seen.clone();
    let sock = seen.iter().find(|(_, p, _)| p.starts_with("/socket")).unwrap();
    assert!(sock.1.contains(&acc.viewer.token) && !sock.1.contains(&acc.curator.token));

    // Jellyfin gone: the door says so
    drop(door);
    let unreachable = Door::new(Jellyfin { addr: "127.0.0.1:1".into() }, tmp.path().to_path_buf());
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let a = l.local_addr().unwrap();
    drop(l);
    tokio::spawn(async move { deltos_media_door::serve(unreachable, a).await });
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(!deltos_media_door::check(&a.to_string()).await);
    let (code, _) = ask(a, "GET", "/", &[]).await;
    assert_eq!(code, 503);
}

#[tokio::test]
async fn jellyfin_looks_again_when_the_drive_folders_change() {
    let tmp = tempfile::tempdir().unwrap();
    let media = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(media.path().join("video")).unwrap();
    std::fs::create_dir_all(media.path().join("music")).unwrap();
    let st: Shared = Default::default();
    let jf = start_fake(st.clone()).await;
    let door = Door::with_media(Jellyfin { addr: jf.to_string() }, tmp.path().to_path_buf(), media.path().to_path_buf());
    door.ready().await;
    let d = door.clone();
    tokio::spawn(async move { d.watch(std::time::Duration::from_millis(50)).await });
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(st.lock().unwrap().refreshes, 0, "nothing changed, nothing asked");
    // the admin gives a folder: it appears under video/
    std::fs::create_dir_all(media.path().join("video/Lessons")).unwrap();
    std::fs::write(media.path().join("video/Lessons/a.webm"), b"x").unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(st.lock().unwrap().refreshes, 1);
    // and takes it back
    std::fs::remove_dir_all(media.path().join("video/Lessons")).unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(st.lock().unwrap().refreshes, 2);
}
