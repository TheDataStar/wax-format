//! What `deltd` tells add-ons beyond the person asking (`docs/messages.md`
//! §2): the box's people, for an add-on whose manifest asks for them
//! (`sign_in.directory`), and what is new for a person, from an add-on that
//! takes part in notifications (`participates.notifications`).
//!
//! Both talk to the add-on's loopback port on `/.deltos/`, a path no browser
//! can reach: `deltd` answers every `/.deltos/` path on an add-on's host
//! itself (docs/addon-platform.md §18).

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{header, HeaderMap, HeaderValue, Method, Response, StatusCode};
use deltos_apps::routes::Route;
use http_body_util::{BodyExt, Limited};
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::addonproxy::{box_headers, held, may_open, service_zone, Addons};
use crate::api::{not_signed_in, session_token, Problem};
use crate::identity::{Identity, Session};
use crate::signin::{private_json, ConnInfo};

/// How often `deltd` asks each add-on whether it holds the directory as it
/// is now; it sends the list only when the add-on's copy differs.
pub const DIRECTORY_CHECK: Duration = Duration::from_secs(30);
/// How long the WebOS's list of what is new waits for any one add-on.
pub const NOTIFY_WAIT: Duration = Duration::from_secs(2);
/// How long a directory exchange may take.
const DIRECTORY_WAIT: Duration = Duration::from_secs(10);
/// The most an add-on's answer may be (a guard, not a contract value).
const MAX_ANSWER: usize = 256 * 1024;
/// What is kept of an add-on's notifications.
const MAX_ITEMS: usize = 5;
const MAX_TEXT: usize = 200;
pub const DIRECTORY_PATH: &str = "/.deltos/directory";
pub const NOTIFY_PATH: &str = "/.deltos/notifications";

/// One request to an add-on's loopback port, answered whole.
async fn ask(upstream: IpAddr, port: u16, req: hyper::Request<Body>, wait: Duration) -> Result<(StatusCode, Bytes), String> {
    let go = async {
        let addr = std::net::SocketAddr::new(upstream, port);
        let stream = tokio::net::TcpStream::connect(addr).await.map_err(|e| format!("{addr}: {e}"))?;
        let (mut sender, link) = hyper::client::conn::http1::handshake(TokioIo::new(stream)).await.map_err(|e| e.to_string())?;
        tokio::spawn(link);
        let resp = sender.send_request(req).await.map_err(|e| e.to_string())?;
        let status = resp.status();
        let body = Limited::new(resp.into_body(), MAX_ANSWER).collect().await.map_err(|e| e.to_string())?.to_bytes();
        Ok((status, body))
    };
    tokio::time::timeout(wait, go).await.map_err(|_| format!("no answer in {wait:?}"))?
}

fn request(method: Method, path: &str, host: &str, body: Body) -> hyper::Request<Body> {
    let mut r = hyper::Request::builder().method(method).uri(path).body(body).expect("a fixed request");
    r.headers_mut().insert(header::HOST, HeaderValue::from_str(host).unwrap_or(HeaderValue::from_static("localhost")));
    r
}

// --- the directory ------------------------------------------------------------

/// The people an add-on is told about: everyone who may open it (who holds
/// everything its `requires` names), each with their profile id, name,
/// class and only the add-on's own plain permissions they hold. Sorted by
/// profile id, so the same people give the same bytes.
pub fn directory_for(route: &Route, people: &[Session]) -> Value {
    let holds = |s: &Session, p: &String| s.permissions.contains("*") || s.permissions.contains(p);
    let mut list: Vec<&Session> = people
        .iter()
        .filter(|s| !s.guest && !route.requires.is_empty() && route.requires.iter().all(|p| holds(s, p)))
        .collect();
    list.sort_by(|a, b| a.profile_id.cmp(&b.profile_id));
    list.dedup_by(|a, b| a.profile_id == b.profile_id);
    let people: Vec<Value> = list
        .into_iter()
        .map(|s| {
            json!({
                "profile": s.profile_id,
                "name": s.display_name,
                "class": s.class_or_group,
                "permissions": held(route, s, false),
            })
        })
        .collect();
    json!({ "people": people })
}

/// The digest an add-on gives back for the directory it holds: SHA-256 of
/// the exact bytes it was sent, in hex.
pub fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// Once: every running add-on that asked for the directory is asked which
/// one it holds and sent the list if that is not it. Returns the ids of
/// those sent it.
pub async fn sync_directories(addons: &Addons, ident: Arc<dyn Identity>, webos_host: &str) -> Vec<String> {
    let routes = addons.routes();
    let wanting: Vec<&Route> = routes.apps.iter().filter(|r| r.running && r.directory).collect();
    if wanting.is_empty() {
        return vec![];
    }
    let people = match tokio::task::spawn_blocking(move || ident.directory()).await {
        Ok(Some(p)) => p,
        _ => return vec![], // identityd cannot say: the add-ons keep what they have
    };
    let mut sent = vec![];
    for r in wanting {
        let host = format!("{}.{}", r.host, service_zone(webos_host));
        let bytes = serde_json::to_vec(&directory_for(r, &people)).expect("JSON");
        let want = digest(&bytes);
        let holds = match ask(addons.upstream, r.port, request(Method::GET, DIRECTORY_PATH, &host, Body::empty()), DIRECTORY_WAIT).await {
            Ok((StatusCode::OK, b)) => serde_json::from_slice::<Value>(&b).ok().and_then(|v| v["digest"].as_str().map(str::to_string)),
            _ => None,
        };
        if holds.as_deref() == Some(want.as_str()) {
            continue;
        }
        let mut req = request(Method::PUT, DIRECTORY_PATH, &host, Body::from(bytes));
        req.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
        match ask(addons.upstream, r.port, req, DIRECTORY_WAIT).await {
            Ok((s, _)) if s.is_success() => sent.push(r.id.clone()),
            Ok((s, _)) => eprintln!("deltd: {}: the directory was refused ({s})", r.id),
            Err(e) => eprintln!("deltd: {}: the directory was not sent: {e}", r.id),
        }
    }
    sent
}

/// For ever, every [`DIRECTORY_CHECK`]: [`sync_directories`].
pub async fn keep_directories(addons: Arc<Addons>, ident: Arc<dyn Identity>, webos_host: String) {
    loop {
        sync_directories(&addons, Arc::clone(&ident), &webos_host).await;
        tokio::time::sleep(DIRECTORY_CHECK).await;
    }
}

// --- what is new --------------------------------------------------------------

fn cut(v: &Value) -> String {
    v.as_str().unwrap_or("").chars().filter(|c| !c.is_control()).take(MAX_TEXT).collect()
}

/// An add-on's answer, kept to its shape: a count, the newest few items,
/// each text cut short and `open` only a path on the add-on's own host.
fn tidy(v: &Value) -> Option<(u64, Vec<Value>)> {
    let count = v.get("count")?.as_u64()?.min(1_000_000);
    let items = v
        .get("items")
        .and_then(|i| i.as_array())
        .map(|a| {
            a.iter()
                .take(MAX_ITEMS)
                .map(|it| {
                    let open = cut(&it["open"]);
                    let open = if open.starts_with('/') && !open.starts_with("//") && !open.contains('\\') { open } else { "/".to_string() };
                    json!({ "title": cut(&it["title"]), "body": cut(&it["body"]), "at": it["at"].as_i64().unwrap_or(0), "open": open })
                })
                .collect()
        })
        .unwrap_or_default();
    Some((count, items))
}

impl crate::api::Api {
    /// `GET /notifications`: what is new for this person in every running
    /// add-on that takes part and that they may open, each asked at once
    /// and waited for at most [`NOTIFY_WAIT`]; one that does not answer in
    /// time is left out. Guest: nothing.
    pub(crate) async fn notifications(&self, headers: &HeaderMap, conn: &ConnInfo) -> Result<Response<Body>, Problem> {
        let session = session_token(headers).and_then(|t| self.ident.session_by_token(&t)).ok_or_else(not_signed_in)?;
        let mut apps = vec![];
        if !session.guest {
            let routes = self.addons.routes();
            let mut asks = tokio::task::JoinSet::new();
            for (k, r) in routes.apps.iter().enumerate() {
                if !(r.running && r.notifications && may_open(r, &session, conn.https)) {
                    continue;
                }
                let host = format!("{}.{}", r.host, service_zone(&self.webos_host));
                let mut req = request(Method::GET, NOTIFY_PATH, &host, Body::empty());
                box_headers(req.headers_mut(), r, &session, &host, *conn, conn.https && session.secure);
                let (upstream, port) = (self.addons.upstream, r.port);
                asks.spawn(async move { (k, host, ask(upstream, port, req, NOTIFY_WAIT).await) });
            }
            let mut got = vec![];
            while let Some(done) = asks.join_next().await {
                let Ok((k, host, Ok((StatusCode::OK, body)))) = done else { continue };
                let Some((count, items)) = serde_json::from_slice::<Value>(&body).ok().as_ref().and_then(tidy) else { continue };
                let r = &routes.apps[k];
                got.push((k, json!({ "id": r.id, "name": r.name, "host": host, "count": count, "items": items })));
            }
            got.sort_by_key(|(k, _)| *k);
            apps = got.into_iter().map(|(_, v)| v).collect();
        }
        Ok(private_json(StatusCode::OK, &json!({ "apps": apps }), conn, vec![]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(id: &str, perms: &[&str]) -> Session {
        Session {
            profile_id: id.into(),
            display_name: format!("Name {id}"),
            class_or_group: Some("7B".into()),
            permissions: perms.iter().map(|p| p.to_string()).collect(),
            ..Session::default()
        }
    }

    fn route() -> Route {
        serde_json::from_value(json!({
            "id": "messages", "name": "Messages", "summary": "", "host": "chat", "port": 8100,
            "requires": ["messages.use"], "secure_only": false,
            "permissions": ["messages.use", "messages.anyone", "messages.moderate"],
            "secure_permissions": ["messages.moderate"], "sign_in": "forward_auth", "running": true, "directory": true
        }))
        .unwrap()
    }

    #[test]
    fn the_directory_holds_only_who_may_open_it_and_only_its_own_plain_permissions() {
        let people = vec![
            person("b", &["messages.use", "messages.anyone", "messages.moderate", "packs.read"]),
            person("a", &["messages.use"]),
            person("c", &["packs.read"]),
            person("d", &["*"]),
            Session { guest: true, ..person("g", &["messages.use"]) },
        ];
        let d = directory_for(&route(), &people);
        let ids: Vec<&str> = d["people"].as_array().unwrap().iter().map(|p| p["profile"].as_str().unwrap()).collect();
        assert_eq!(ids, ["a", "b", "d"]);
        assert_eq!(d["people"][1]["permissions"], json!(["messages.use", "messages.anyone"]));
        assert_eq!(d["people"][2]["permissions"], json!(["messages.use", "messages.anyone"]));
        assert_eq!(d["people"][0]["class"], "7B");
        // the same people in another order are the same bytes
        let again = directory_for(&route(), &people.iter().rev().cloned().collect::<Vec<_>>());
        assert_eq!(serde_json::to_vec(&d).unwrap(), serde_json::to_vec(&again).unwrap());
    }

    #[test]
    fn an_addons_notifications_are_kept_to_their_shape() {
        let long = "x".repeat(500);
        let v = json!({ "count": 9, "items": [
            { "title": "Ana", "body": long, "at": 5, "open": "/#/c/1" },
            { "title": "B\u{7}ell", "body": "", "at": 6, "open": "//evil.example/" },
            { "title": "C", "open": "https://evil.example/" },
            {}, {}, {}, {}
        ]});
        let (count, items) = tidy(&v).unwrap();
        assert_eq!(count, 9);
        assert_eq!(items.len(), MAX_ITEMS);
        assert_eq!(items[0]["body"].as_str().unwrap().len(), MAX_TEXT);
        assert_eq!(items[0]["open"], "/#/c/1");
        assert_eq!(items[1]["title"], "Bell");
        assert_eq!(items[1]["open"], "/");
        assert_eq!(items[2]["open"], "/");
        assert!(tidy(&json!({ "items": [] })).is_none());
    }
}
