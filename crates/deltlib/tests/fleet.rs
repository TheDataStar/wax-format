//! Other boxes (docs/fleet.md) end to end: two boxes, each with its own
//! register, its own CA and certificates from `deltos-tls`, and `deltd`
//! listening for HTTPS on its own address. One admin pairs them with the
//! code the other shows; the pairing box then reads the other's status
//! over a connection that trusts only the CA it pinned.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::os::unix::net::UnixListener;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use deltlib::fleet::{Fleet, CODE_TRIES, FLEET_DB};
use deltlib::{router, AppState, Catalog, ConnInfo, IdentitydLink, Library};
use deltos_identity::protocol::{self, Callers};
use deltos_identity::Register;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

const WEBOS: &str = "home.deltos.lan";
const LAPTOP: ConnInfo = ConnInfo { https: true, peer: Some(IpAddr::V4(Ipv4Addr::new(10, 42, 0, 24))) };
const PLAIN: ConnInfo = ConnInfo { https: false, peer: Some(IpAddr::V4(Ipv4Addr::new(10, 42, 0, 24))) };

struct Box_ {
    _dir: tempfile::TempDir,
    app: axum::Router,
    addr: SocketAddr,
    admin_pw: String,
}

struct Who {
    cookie: String,
    csrf: String,
}

async fn boot() -> Box_ {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir(root.join("packs")).unwrap();
    let lib = Arc::new(Library::new(root.join("packs"), Catalog::in_memory().unwrap(), 1));
    let reg = Arc::new(Register::open(&root.join("identity"), WEBOS).unwrap());
    let (_, admin_pw) = reg.provision_first_admin("Admin", "admin").unwrap();
    let sock = root.join("id.sock");
    let l = UnixListener::bind(&sock).unwrap();
    let me = unsafe { libc::getuid() };
    std::thread::spawn(move || protocol::serve(l, reg, Callers { deltd: vec![me], shelld: vec![] }));
    let tls = root.join("tls");
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    deltos_tls::ensure(&deltos_tls::Paths { ca_dir: root.join("ca"), tls_dir: tls.clone(), key_group: None }, now.max(deltos_tls::CLOCK_FLOOR))
        .unwrap();
    let state = root.join("deltd");
    std::fs::create_dir(&state).unwrap();
    let fleet = Arc::new(Fleet::open(&state.join(FLEET_DB), &tls, WEBOS, &state).unwrap());
    // the box's health history, as deltos-healthd keeps it: a reading a
    // minute ago, and its sign-in service stopped
    let health = root.join("health.sqlite");
    {
        use deltos_health::store::{Event, Sample, Store};
        let h = Store::open(&health).unwrap();
        h.record(&Sample { t: now - 60, cpus: 4, load: Some(0.5), temperature_c: Some(48.0), ..Default::default() }).unwrap();
        h.event(&Event { t: now - 30, service: "identity".into(), event: "stopped".into(), detail: "exit-code".into() }).unwrap();
    }
    // backed up a day ago (docs/box-backup.md §7)
    let stamp = root.join("stamp.json");
    std::fs::write(&stamp, format!(r#"{{"at":{},"backup_id":"deltos-backup-x.age","bytes":9}}"#, now - 86400)).unwrap();
    let app = router(
        AppState::new(lib, Arc::new(IdentitydLink::new(&sock)), WEBOS)
            .with_https(true)
            .with_fleet(Some(fleet))
            .with_health(Some(health))
            .with_backup_stamp(Some(stamp)),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(deltlib::tls::serve(l, app.clone(), Some(deltlib::tls::acceptor(&tls).unwrap())));
    Box_ { _dir: dir, app, addr, admin_pw }
}

impl Box_ {
    async fn call(&self, conn: ConnInfo, method: &str, path: &str, who: Option<&Who>, body: Option<Value>) -> (StatusCode, Value) {
        let origin = format!("{}://{WEBOS}", if conn.https { "https" } else { "http" });
        let mut r = Request::builder().method(method).uri(path).header("host", WEBOS);
        if let Some(w) = who {
            r = r.header("cookie", &w.cookie);
            if method != "GET" {
                r = r.header("x-delt-csrf", &w.csrf);
            }
        }
        if method != "GET" {
            r = r.header("origin", origin);
        }
        let body = match body {
            Some(v) => {
                r = r.header("content-type", "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let mut req = r.body(body).unwrap();
        req.extensions_mut().insert(conn);
        let resp = self.app.clone().oneshot(req).await.unwrap();
        let (parts, b) = resp.into_parts();
        (parts.status, serde_json::from_slice(&b.collect().await.unwrap().to_bytes()).unwrap_or(Value::Null))
    }

    async fn admin(&self) -> Who {
        let (st, v) = self.sign_in_raw().await;
        assert_eq!(st.0, StatusCode::OK, "{v}");
        Who { cookie: st.1, csrf: v["csrf_token"].as_str().unwrap().to_string() }
    }

    async fn sign_in_raw(&self) -> ((StatusCode, String), Value) {
        let mut r = Request::builder().method("POST").uri("/api/v1/session").header("host", WEBOS).header("origin", format!("https://{WEBOS}"));
        r = r.header("content-type", "application/json");
        let mut req = r.body(Body::from(json!({ "sign_in_name": "admin", "password": self.admin_pw }).to_string())).unwrap();
        req.extensions_mut().insert(LAPTOP);
        let resp = self.app.clone().oneshot(req).await.unwrap();
        let (parts, b) = resp.into_parts();
        let cookie = parts
            .headers
            .get_all("set-cookie")
            .iter()
            .map(|c| c.to_str().unwrap().split(';').next().unwrap().to_string())
            .collect::<Vec<_>>()
            .join("; ");
        ((parts.status, cookie), serde_json::from_slice(&b.collect().await.unwrap().to_bytes()).unwrap_or(Value::Null))
    }

    async fn code(&self, who: &Who) -> String {
        let (st, v) = self.call(LAPTOP, "POST", "/api/v1/fleet/pairing-code", Some(who), None).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        v["pairing_code"]["code"].as_str().unwrap().to_string()
    }
}

#[tokio::test]
async fn two_boxes_pair_with_a_code_and_one_reads_the_others_status() {
    let (a, b) = (boot().await, boot().await);
    let (wa, wb) = (a.admin().await, b.admin().await);
    // name B, so the name is seen to travel
    let (st, _) = b.call(LAPTOP, "PUT", "/api/v1/fleet/name", Some(&wb), Some(json!({ "name": "Library box" }))).await;
    assert_eq!(st, StatusCode::OK);

    // not waiting to pair yet
    let addr = b.addr.to_string();
    let (st, v) = a.call(LAPTOP, "POST", "/api/v1/fleet/peers", Some(&wa), Some(json!({ "address": addr, "code": "123456", "confirm_password": a.admin_pw }))).await;
    assert_eq!((st, v["code"].as_str()), (StatusCode::CONFLICT, Some("pairing_refused")), "{v}");

    let code = b.code(&wb).await;
    let wrong = format!("{:06}", (code.parse::<u32>().unwrap() + 1) % 1_000_000);
    // the password again first
    let (st, v) = a.call(LAPTOP, "POST", "/api/v1/fleet/peers", Some(&wa), Some(json!({ "address": addr, "code": code }))).await;
    assert_eq!((st, v["code"].as_str()), (StatusCode::FORBIDDEN, Some("confirmation_required")), "{v}");
    // a wrong code: refused, and one try used
    let (st, v) = a.call(LAPTOP, "POST", "/api/v1/fleet/peers", Some(&wa), Some(json!({ "address": addr, "code": wrong, "confirm_password": a.admin_pw }))).await;
    assert_eq!((st, v["code"].as_str()), (StatusCode::CONFLICT, Some("pairing_refused")), "{v}");
    let (_, v) = b.call(LAPTOP, "GET", "/api/v1/fleet", Some(&wb), None).await;
    assert_eq!(v["pairing_code"]["tries_left"], CODE_TRIES - 1, "{v}");
    assert_eq!(v["peers"], json!([]));

    // the right code
    let (st, v) = a.call(LAPTOP, "POST", "/api/v1/fleet/peers", Some(&wa), Some(json!({ "address": addr, "code": code, "confirm_password": a.admin_pw }))).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(v["name"], "Library box");
    assert_eq!(v["direction"], "sees");
    assert_eq!(v["live"]["state"], "answering", "{v}");
    assert_eq!(v["live"]["status"]["packs"], 0);
    assert!(v["live"]["status"]["version"].is_string());
    assert!(v["live"]["status"].get("people").is_none());
    // how the other box is, from its health history (docs/fleet.md §3.5)
    let h = &v["live"]["status"]["health"];
    assert_eq!((h["running"].as_bool(), h["temperature_c"].as_f64(), h["stops_today"].as_u64()), (Some(true), Some(48.0), Some(1)), "{h}");
    assert_eq!(h["stopped_now"], json!(["identity"]));
    // when it was last backed up: the time only, never the drive or file
    let lb = &v["live"]["status"]["last_backup"];
    assert!(lb["at"].as_i64().is_some() && lb["restored_at"].is_null() && lb.get("backup_id").is_none(), "{lb}");
    let peer_id = v["id"].as_str().unwrap().to_string();
    let (_, bv) = b.call(LAPTOP, "GET", "/api/v1/fleet", Some(&wb), None).await;
    assert_eq!(v["ca_fingerprint"], bv["box"]["ca_fingerprint"], "A pinned B's own CA");
    // the code was used up; B lists A as a box that can see it
    assert_eq!(bv["pairing_code"], Value::Null);
    assert_eq!(bv["peers"].as_array().unwrap().len(), 1, "{bv}");
    assert_eq!(bv["peers"][0]["direction"], "seen_by");
    let a_seen = bv["peers"][0]["id"].as_str().unwrap().to_string();
    // the same code cannot pair again
    let (st, _) = a.call(LAPTOP, "POST", "/api/v1/fleet/peers", Some(&wa), Some(json!({ "address": addr, "code": code, "confirm_password": a.admin_pw }))).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // asked again later, over the pinned CA
    let (st, v) = a.call(LAPTOP, "GET", &format!("/api/v1/fleet/peers/{peer_id}/status"), Some(&wa), None).await;
    assert_eq!((st, v["state"].as_str()), (StatusCode::OK, Some("answering")), "{v}");

    // B unpairs A: A's next question is refused, and A says so
    let (st, v) = b.call(LAPTOP, "DELETE", &format!("/api/v1/fleet/peers/{a_seen}"), Some(&wb), Some(json!({ "confirm_password": b.admin_pw }))).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (_, v) = a.call(LAPTOP, "GET", &format!("/api/v1/fleet/peers/{peer_id}/status"), Some(&wa), None).await;
    assert_eq!(v["state"], "unpaired_by_other", "{v}");

    // paired again, then A unpairs and tells B
    let code = b.code(&wb).await;
    let (st, v) = a.call(LAPTOP, "POST", "/api/v1/fleet/peers", Some(&wa), Some(json!({ "address": addr, "code": code, "confirm_password": a.admin_pw }))).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let (st, v) = a.call(LAPTOP, "DELETE", &format!("/api/v1/fleet/peers/{peer_id}"), Some(&wa), Some(json!({ "confirm_password": a.admin_pw }))).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["other_box_told"], true);
    let (_, v) = b.call(LAPTOP, "GET", "/api/v1/fleet", Some(&wb), None).await;
    assert_eq!(v["peers"], json!([]), "{v}");
}

#[tokio::test]
async fn pairing_is_https_only_and_for_fleet_managers() {
    let b = boot().await;
    let (st, v) = b.call(PLAIN, "POST", "/api/v1/fleet/pair", None, Some(json!({ "step": "start" }))).await;
    assert_eq!((st, v["code"].as_str()), (StatusCode::FORBIDDEN, Some("secure_connection_required")), "{v}");
    let (st, _) = b.call(LAPTOP, "GET", "/api/v1/fleet", None, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    // a status request that is not signed
    let (st, v) = b.call(LAPTOP, "GET", "/api/v1/fleet/status", None, None).await;
    assert_eq!((st, v["code"].as_str()), (StatusCode::FORBIDDEN, Some("not_paired")), "{v}");
    // an address that is not an address
    let wb = b.admin().await;
    let (st, v) = b.call(LAPTOP, "POST", "/api/v1/fleet/peers", Some(&wb), Some(json!({ "address": "box.local", "code": "123456", "confirm_password": b.admin_pw }))).await;
    assert_eq!((st, v["code"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid_request")), "{v}");
    // nobody answers there
    let (st, v) = b.call(LAPTOP, "POST", "/api/v1/fleet/peers", Some(&wb), Some(json!({ "address": "127.0.0.1:9", "code": "123456", "confirm_password": b.admin_pw }))).await;
    assert_eq!((st, v["code"].as_str()), (StatusCode::BAD_GATEWAY, Some("box_unreachable")), "{v}");
}
