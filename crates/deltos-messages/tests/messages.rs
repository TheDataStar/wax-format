//! Messages (`docs/messages.md`): who may write to whom, conversations,
//! messages, blocks, people coming and going, reports; then the same over a
//! real socket as `deltd` would speak to it.

use std::time::{Duration, Instant};

use deltos_messages::store::{Error, Me, Store};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn me(profile: &str, class: Option<&str>, anyone: bool) -> Me {
    Me { profile: profile.into(), name: format!("Name {profile}"), class: class.map(str::to_string), anyone, moderate: false }
}

/// A school: two students in 7B, one in 8A, a teacher, and an admin.
fn directory() -> Value {
    let p = |id: &str, class: Option<&str>, perms: &[&str]| json!({ "profile": id, "name": format!("Name {id}"), "class": class, "permissions": perms });
    json!({ "people": [
        p("ana", Some("7B"), &["messages.use"]),
        p("ben", Some("7B"), &["messages.use"]),
        p("cai", Some("8A"), &["messages.use"]),
        p("tess", Some("7B"), &["messages.use", "messages.anyone"]),
        p("root", None, &["messages.use", "messages.anyone"]),
        p("nouse", Some("7B"), &["files.use"]),
    ]})
}

fn school() -> Store {
    let mut s = Store::in_memory().unwrap();
    s.take_directory(&serde_json::to_vec(&directory()).unwrap(), "messages.use", "messages.anyone").unwrap();
    s
}

fn ids(people: &[deltos_messages::store::Person]) -> Vec<&str> {
    people.iter().map(|p| p.profile.as_str()).collect()
}

#[test]
fn a_student_writes_to_their_class_and_to_teachers_only() {
    let mut fresh = Store::in_memory().unwrap();
    assert!(matches!(fresh.start(&me("ana", Some("7B"), false), &["ben".into()], None), Err(Error::NotReady)), "before the first directory");
    assert_eq!(fresh.directory_digest().unwrap(), "");

    let s = school();
    let ana = me("ana", Some("7B"), false);
    assert_eq!(ids(&s.people(&ana, "").unwrap()), ["ben", "root", "tess"], "classmates and those anyone may write to");
    assert!(!s.may_write(&ana, "cai").unwrap(), "a student of another class");
    assert!(!s.may_write(&ana, "nouse").unwrap(), "someone who does not use Messages");
    assert!(!s.may_write(&ana, "ana").unwrap(), "oneself");
    assert!(!s.may_write(&ana, "nobody").unwrap());
    let cai = me("cai", Some("8A"), false);
    assert_eq!(ids(&s.people(&cai, "").unwrap()), ["root", "tess"]);
    let tess = me("tess", Some("7B"), true);
    assert_eq!(ids(&s.people(&tess, "").unwrap()), ["ana", "ben", "cai", "root"]);
    assert_eq!(ids(&s.people(&tess, "CA").unwrap()), ["cai"], "found by name, any case");
}

#[test]
fn conversations_direct_and_group() {
    let mut s = school();
    let ana = me("ana", Some("7B"), false);
    let ben = me("ben", Some("7B"), false);
    let d = s.start(&ana, &["ben".into()], None).unwrap();
    assert_eq!(s.start(&ben, &["ana".into()], None).unwrap(), d, "the same direct one again");
    assert!(matches!(s.start(&ana, &["cai".into()], None), Err(Error::Refused(_))));
    assert!(matches!(s.start(&ana, &["ben".into(), "tess".into()], None), Err(Error::Invalid(_))), "a group needs a name");
    let g = s.start(&ana, &["ben".into(), "tess".into()], Some("  Science project ")).unwrap();
    let list = s.conversations("ben").unwrap();
    let kinds: Vec<(&str, &str)> = list.iter().map(|c| (c.kind.as_str(), c.name.as_str())).collect();
    assert!(kinds.contains(&("direct", "Name ana")) && kinds.contains(&("group", "Science project")) && kinds.contains(&("class", "7B")), "{kinds:?}");

    // only the maker changes it, with the same rules as starting one
    assert!(matches!(s.change(&ben, g, &json!({ "name": "Mine" })), Err(Error::Refused(_))));
    assert!(matches!(s.change(&ana, g, &json!({ "add": ["cai"] })), Err(Error::Refused(_))));
    s.change(&ana, g, &json!({ "name": "Volcanoes", "remove": ["tess"] })).unwrap();
    assert!(s.thread("tess", g, None, 50).is_err(), "taken out: no longer theirs");
    let t = s.thread("ben", g, None, 50).unwrap();
    assert_eq!(t.conversation.name, "Volcanoes");
    assert_eq!(t.members.len(), 2);
    s.leave("ben", g).unwrap();
    assert!(matches!(s.leave("ben", d), Err(Error::NotFound | Error::Invalid(_))));
    assert!(matches!(s.leave("ana", d), Err(Error::Invalid(_))), "a direct one is not left");
}

#[test]
fn messages_unread_seen_changed_and_removed() {
    let mut s = school();
    let ana = me("ana", Some("7B"), false);
    let ben = me("ben", Some("7B"), false);
    let d = s.start(&ana, &["ben".into()], None).unwrap();
    assert!(matches!(s.post(&ana, d, "   ", None), Err(Error::Invalid(_))));
    assert!(matches!(s.post(&ana, d, &"x".repeat(4001), None), Err(Error::Invalid(_))));
    let m1 = s.post(&ana, d, "Are you coming? <b>", None).unwrap();
    let m2 = s.post(&ana, d, "Bring the map", Some(m1.id)).unwrap();
    assert_eq!(s.conversations("ben").unwrap().iter().find(|c| c.id == d).unwrap().unread, 2);
    assert_eq!(s.unread("ben", 5).unwrap().0, 2);
    assert_eq!(s.unread("ana", 5).unwrap().0, 0, "one's own messages are read");
    s.read("ben", d, m1.id).unwrap();
    assert_eq!(s.unread("ben", 5).unwrap().0, 1);
    assert_eq!(s.thread("ana", d, None, 50).unwrap().seen_up_to, Some(m1.id), "seen, in a direct one");
    s.read("ben", d, 0).unwrap();
    assert_eq!(s.thread("ana", d, None, 50).unwrap().seen_up_to, Some(m1.id), "never back");

    assert!(matches!(s.edit("ben", m1.id, "mine now"), Err(Error::Refused(_))));
    s.edit("ana", m1.id, "Are you coming?").unwrap();
    s.remove("ana", m2.id).unwrap();
    let t = s.thread("ben", d, None, 50).unwrap();
    assert_eq!(t.messages[0].text.as_deref(), Some("Are you coming?"));
    assert!(t.messages[0].edited);
    assert_eq!(t.messages[1].text, None, "its words are gone");
    assert_eq!(t.messages[1].removed.as_deref(), Some("writer"));
    assert_eq!(t.messages[1].reply_to, Some(m1.id));
    // a reply only to a message in the same conversation
    let g = s.start(&ana, &["ben".into(), "tess".into()], Some("G")).unwrap();
    assert!(matches!(s.post(&ana, g, "hi", Some(m1.id)), Err(Error::Invalid(_))));
    // paging back
    for k in 0..5 {
        s.post(&ben, g, &format!("m{k}"), None).unwrap();
    }
    let last2 = s.thread("ana", g, None, 2).unwrap().messages;
    assert_eq!(last2.iter().map(|m| m.text.clone().unwrap()).collect::<Vec<_>>(), ["m3", "m4"]);
    let before = s.thread("ana", g, Some(last2[0].id), 2).unwrap().messages;
    assert_eq!(before.iter().map(|m| m.text.clone().unwrap()).collect::<Vec<_>>(), ["m1", "m2"]);
}

#[test]
fn blocking_stops_new_conversations_and_hides_what_they_write() {
    let mut s = school();
    let ana = me("ana", Some("7B"), false);
    let ben = me("ben", Some("7B"), false);
    let g = s.start(&ana, &["ben".into(), "tess".into()], Some("G")).unwrap();
    let d = s.start(&ben, &["ana".into()], None).unwrap();
    s.block("ana", "ben").unwrap();
    assert!(!s.may_write(&ben, "ana").unwrap() && !s.may_write(&ana, "ben").unwrap(), "both ways");
    assert!(matches!(s.post(&ben, d, "hello?", None), Err(Error::Refused(_))));
    s.post(&ben, g, "in the group", None).unwrap();
    assert!(s.thread("ana", g, None, 50).unwrap().messages.is_empty(), "not delivered to the one who blocked");
    assert_eq!(s.thread("tess", g, None, 50).unwrap().messages.len(), 1, "others see it");
    assert_eq!(s.unread("ana", 5).unwrap().0, 0);
    assert_eq!(ids(&s.blocks("ana").unwrap()), ["ben"]);
    s.unblock("ana", "ben").unwrap();
    assert_eq!(s.thread("ana", g, None, 50).unwrap().messages.len(), 1);
}

#[test]
fn class_conversations_follow_the_directory_and_people_who_go() {
    let mut s = school();
    let ana = me("ana", Some("7B"), false);
    let class = s.conversations("ana").unwrap().into_iter().find(|c| c.kind == "class").unwrap();
    let members: Vec<String> = s.thread("ana", class.id, None, 1).unwrap().members.into_iter().map(|m| m.profile).collect();
    assert_eq!(members.len(), 3, "ana, ben and tess: {members:?}");
    let d = s.start(&ana, &["ben".into()], None).unwrap();
    let g = s.start(&ana, &["ben".into(), "tess".into()], Some("G")).unwrap();
    s.block("ben", "tess").unwrap();

    // teachers only: a moderator sets it; then only teachers write
    let mut tess = me("tess", Some("7B"), true);
    assert!(matches!(s.change(&tess, class.id, &json!({ "teachers_only": true })), Err(Error::Refused(_))), "not over plain HTTP");
    tess.moderate = true;
    s.change(&tess, class.id, &json!({ "teachers_only": true })).unwrap();
    assert!(matches!(s.post(&ana, class.id, "hi all", None), Err(Error::Refused(_))));
    s.post(&tess, class.id, "Trip on Friday", None).unwrap();

    // ben moves to 8A, cai leaves the box
    let mut d2 = directory();
    let people = d2["people"].as_array_mut().unwrap();
    people[1]["class"] = json!("8A");
    people.remove(2);
    s.take_directory(&serde_json::to_vec(&d2).unwrap(), "messages.use", "messages.anyone").unwrap();
    assert!(s.thread("ben", class.id, None, 1).is_err(), "out of 7B's conversation");
    let eight = s.conversations("ben").unwrap().into_iter().find(|c| c.kind == "class").unwrap();
    assert_eq!(eight.name, "8A");
    assert!(s.thread("cai", eight.id, None, 1).is_err(), "gone: out of their class conversation");
    assert!(!s.may_write(&ana, "ben").unwrap(), "no longer a classmate");

    // ben leaves the box: out of groups; the direct one turns read only; his blocks go
    let mut d3 = directory();
    d3["people"].as_array_mut().unwrap().remove(1);
    s.take_directory(&serde_json::to_vec(&d3).unwrap(), "messages.use", "messages.anyone").unwrap();
    let t = s.thread("ana", g, None, 1).unwrap();
    assert!(t.members.iter().all(|m| m.profile != "ben"));
    let direct = s.thread("ana", d, None, 1).unwrap();
    assert!(direct.conversation.read_only);
    assert!(matches!(s.post(&ana, d, "still there?", None), Err(Error::Conflict(_))));
    assert!(s.blocks("ben").unwrap().is_empty());
    // and back again: the direct one opens again
    s.take_directory(&serde_json::to_vec(&directory()).unwrap(), "messages.use", "messages.anyone").unwrap();
    assert!(!s.thread("ana", d, None, 1).unwrap().conversation.read_only);
}

#[test]
fn a_report_carries_what_the_reporter_saw_and_a_moderator_acts_on_it() {
    let mut s = school();
    let ana = me("ana", Some("7B"), false);
    let ben = me("ben", Some("7B"), false);
    let g = s.start(&ana, &["ben".into(), "tess".into()], Some("G")).unwrap();
    for k in 0..7 {
        s.post(&ana, g, &format!("before {k}"), None).unwrap();
    }
    let bad = s.post(&ben, g, "something unkind", None).unwrap();
    s.post(&ana, g, "after", None).unwrap();
    assert!(matches!(s.report("ben", bad.id, "mine"), Err(Error::Invalid(_))), "not one's own");
    assert!(s.report("cai", bad.id, "x").is_err(), "not someone outside the conversation");
    let r = s.report("ana", bad.id, "This was unkind").unwrap();
    assert!(matches!(s.report("ana", bad.id, "again"), Err(Error::Conflict(_))));
    s.report("tess", bad.id, "Me too").unwrap();
    let open = s.reports().unwrap();
    assert_eq!(open.len(), 2);
    let ctx: Vec<&str> = open[0].context.iter().map(|m| m["text"].as_str().unwrap()).collect();
    assert_eq!(ctx, ["before 2", "before 3", "before 4", "before 5", "before 6", "something unkind"], "it and the five before");
    assert_eq!(open[0].author, "ben");

    assert!(matches!(s.act("tess", r, "mute", Some(0)), Err(Error::Invalid(_))));
    assert!(matches!(s.act("tess", r, "shout", None), Err(Error::Invalid(_))));
    s.act("tess", r, "mute", Some(2)).unwrap();
    assert!(s.reports().unwrap().is_empty(), "every report of that message closed");
    assert!(matches!(s.post(&ben, g, "sorry", None), Err(Error::Refused(_))), "muted in the group");
    let d = s.start(&ben, &["tess".into()], None).unwrap();
    s.post(&ben, d, "sorry, miss", None).unwrap();

    assert!(s.report("ana", bad.id, "z").is_err(), "reported already");
    let other = s.post(&ana, g, "my own", None).unwrap();
    let r3 = s.report("tess", other.id, "check").unwrap();
    s.act("tess", r3, "remove", None).unwrap();
    let t = s.thread("ben", g, None, 50).unwrap();
    let removed = t.messages.iter().find(|m| m.id == other.id).unwrap();
    assert_eq!(removed.removed.as_deref(), Some("moderator"));
    assert_eq!(removed.text, None);
    assert!(matches!(s.act("tess", r3, "dismiss", None), Err(Error::Conflict(_))));
    let a = s.actions(10).unwrap();
    assert_eq!(a.iter().map(|x| x["what"].as_str().unwrap()).collect::<Vec<_>>(), ["remove", "mute"]);
    assert_eq!(a[1]["hours"], 2);
    assert_eq!(a[1]["whom"], "Name ben");
}

#[test]
fn the_data_is_kept_and_a_newer_schema_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    {
        let mut s = Store::open(dir.path()).unwrap();
        s.take_directory(&serde_json::to_vec(&directory()).unwrap(), "messages.use", "messages.anyone").unwrap();
        let ana = me("ana", Some("7B"), false);
        let d = s.start(&ana, &["ben".into()], None).unwrap();
        s.post(&ana, d, "kept", None).unwrap();
    }
    let s = Store::open(dir.path()).unwrap();
    assert!(s.directory_ready().unwrap());
    assert_eq!(s.unread("ben", 5).unwrap().0, 1);
    drop(s);
    let db = rusqlite::Connection::open(dir.path().join("messages.sqlite")).unwrap();
    db.execute("UPDATE meta SET v='99' WHERE k='schema'", []).unwrap();
    drop(db);
    assert!(Store::open(dir.path()).is_err());
}

// --- over a socket, as deltd speaks to it --------------------------------------

struct Answer {
    status: u16,
    body: Vec<u8>,
}

impl Answer {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
}

async fn send(port: u16, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> Answer {
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: {}\r\n", body.len());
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
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    let mut body = all[i + 4..].to_vec();
    if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        let mut out = vec![];
        let mut b = &body[..];
        loop {
            let k = b.windows(2).position(|w| w == b"\r\n").unwrap();
            let n = usize::from_str_radix(std::str::from_utf8(&b[..k]).unwrap().trim(), 16).unwrap();
            if n == 0 {
                break;
            }
            out.extend_from_slice(&b[k + 2..k + 2 + n]);
            b = &b[k + 4 + n..];
        }
        body = out;
    }
    Answer { status, body }
}

/// The headers deltd sends for a person.
fn as_person(port: u16, profile: &str, class: &str, perms: &str, secure: bool) -> Vec<(String, String)> {
    vec![
        ("x-deltos-profile".into(), profile.into()),
        ("x-deltos-name".into(), format!("Name%20{profile}")),
        ("x-deltos-class".into(), class.into()),
        ("x-deltos-permissions".into(), perms.into()),
        ("x-deltos-secure".into(), if secure { "1" } else { "0" }.into()),
        ("x-forwarded-proto".into(), if secure { "https" } else { "http" }.into()),
        ("x-forwarded-host".into(), format!("127.0.0.1:{port}")),
    ]
}

struct App {
    port: u16,
}

impl App {
    async fn call(&self, who: &[(String, String)], method: &str, path: &str, body: Option<Value>) -> Answer {
        let origin = format!("{}://127.0.0.1:{}", who.iter().find(|(k, _)| k == "x-forwarded-proto").map(|(_, v)| v.as_str()).unwrap_or("http"), self.port);
        let mut h: Vec<(&str, &str)> = who.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        h.push(("origin", &origin));
        h.push(("content-type", "application/json"));
        let b = body.map(|b| b.to_string()).unwrap_or_default();
        send(self.port, method, path, &h, b.as_bytes()).await
    }
}

async fn app() -> (App, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(deltos_messages::serve_on(deltos_messages::Messages::new(store), l));
    (App { port }, dir)
}

#[tokio::test(flavor = "multi_thread")]
async fn over_a_socket_as_deltd_speaks_to_it() {
    let (a, _dir) = app().await;
    let ana = as_person(a.port, "ana", "7B", "messages.use", false);
    let ben = as_person(a.port, "ben", "7B", "messages.use", false);
    let tess_plain = as_person(a.port, "tess", "7B", "messages.use,messages.anyone", false);
    let tess = as_person(a.port, "tess", "7B", "messages.use,messages.anyone,messages.moderate", true);

    // the page and the health check; nobody else gets in
    assert_eq!(send(a.port, "GET", "/.health", &[], b"").await.status, 200);
    assert_eq!(send(a.port, "GET", "/", &[], b"").await.status, 200);
    assert_eq!(send(a.port, "GET", "/api/me", &[("x-deltos-profile", "x"), ("x-deltos-permissions", "files.use")], b"").await.status, 403);

    // before the directory: no new conversations
    assert_eq!(a.call(&ana, "GET", "/api/me", None).await.json()["ready"], false);
    assert_eq!(a.call(&ana, "POST", "/api/conversations", Some(json!({ "with": ["ben"] }))).await.status, 503);

    // the directory, as deltd sends it, and its digest
    let bytes = serde_json::to_vec(&directory()).unwrap();
    assert_eq!(send(a.port, "GET", "/.deltos/directory", &[], b"").await.json()["digest"], "");
    assert_eq!(send(a.port, "PUT", "/.deltos/directory", &[("content-type", "application/json")], &bytes).await.status, 200);
    let want: String = {
        use sha2::Digest;
        sha2::Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect()
    };
    assert_eq!(send(a.port, "GET", "/.deltos/directory", &[], b"").await.json()["digest"], want);
    let me = a.call(&ana, "GET", "/api/me", None).await.json();
    assert_eq!((me["name"].as_str(), me["class"].as_str(), me["ready"].as_bool()), (Some("Name ana"), Some("7B"), Some(true)));

    // people: classmates and teachers
    let people = a.call(&ana, "GET", "/api/people?q=", None).await.json();
    let found: Vec<&str> = people["people"].as_array().unwrap().iter().map(|p| p["profile"].as_str().unwrap()).collect();
    assert_eq!(found, ["ben", "root", "tess"]);

    // a change must come from the app's own page
    let mut h: Vec<(&str, &str)> = ana.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    h.push(("origin", "http://elsewhere.example"));
    h.push(("content-type", "application/json"));
    assert_eq!(send(a.port, "POST", "/api/conversations", &h, br#"{"with":["ben"]}"#).await.status, 403);
    assert_eq!(a.call(&ana, "POST", "/api/conversations", Some(json!({ "with": ["cai"] }))).await.status, 403, "another class");

    let d = a.call(&ana, "POST", "/api/conversations", Some(json!({ "with": ["ben"] }))).await.json()["id"].as_i64().unwrap();

    // ben waits for something new; ana writes; it arrives at once
    let start = a.call(&ben, "GET", "/api/events?after=0", None).await.json()["seq"].as_i64().unwrap();
    let port = a.port;
    let ben2 = ben.clone();
    let waiting = tokio::spawn(async move {
        let t = Instant::now();
        let v = App { port }.call(&ben2, "GET", &format!("/api/events?after={start}"), None).await.json();
        (v, t.elapsed())
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let sent = a.call(&ana, "POST", &format!("/api/conversations/{d}/messages"), Some(json!({ "text": "Are you coming?" }))).await;
    assert_eq!(sent.status, 200, "{:?}", sent.json());
    let (ev, took) = waiting.await.unwrap();
    assert_eq!(ev["conversations"], json!([d]));
    assert!(took < Duration::from_secs(5), "{took:?}");

    // the bell: what is new for ben, as deltd asks it
    let n = a.call(&ben, "GET", "/.deltos/notifications", None).await.json();
    assert_eq!(n["count"], 1);
    assert_eq!(n["items"][0]["title"], "Name ana");
    assert_eq!(n["items"][0]["body"], "Are you coming?");
    assert_eq!(n["items"][0]["open"], format!("/#/c/{d}"));
    let mid = sent.json()["id"].as_i64().unwrap();
    assert_eq!(a.call(&ben, "POST", &format!("/api/conversations/{d}/read"), Some(json!({ "up_to": mid }))).await.status, 200);
    assert_eq!(a.call(&ben, "GET", "/.deltos/notifications", None).await.json()["count"], 0);
    let t = a.call(&ana, "GET", &format!("/api/conversations/{d}"), None).await.json();
    assert_eq!(t["seen_up_to"], mid);
    assert_eq!(a.call(&ben, "GET", &format!("/api/conversations/{d}"), None).await.json()["messages"][0]["text"], "Are you coming?");
    assert_eq!(a.call(&tess, "GET", &format!("/api/conversations/{d}"), None).await.status, 404, "not even a teacher reads it");

    // a report: a moderator over HTTPS sees it; not over plain HTTP
    let rep = a.call(&ben, "POST", &format!("/api/messages/{mid}/report"), Some(json!({ "reason": "test" }))).await;
    assert_eq!(rep.status, 200);
    assert_eq!(a.call(&tess_plain, "GET", "/api/reports", None).await.status, 403);
    let open = a.call(&tess, "GET", "/api/reports", None).await.json();
    assert_eq!(open["reports"].as_array().unwrap().len(), 1);
    let rid = open["reports"][0]["id"].as_i64().unwrap();
    assert_eq!(a.call(&tess, "POST", &format!("/api/reports/{rid}"), Some(json!({ "action": "remove" }))).await.status, 200);
    assert_eq!(a.call(&ben, "GET", &format!("/api/conversations/{d}"), None).await.json()["messages"][0]["removed"], "moderator");

    // a stuck key cannot fill the box
    let g = a.call(&ana, "POST", "/api/conversations", Some(json!({ "with": ["ben", "tess"], "name": "G" }))).await.json()["id"].as_i64().unwrap();
    let mut refused = 0;
    for k in 0..40 {
        if a.call(&ana, "POST", &format!("/api/conversations/{g}/messages"), Some(json!({ "text": format!("m{k}") }))).await.status == 429 {
            refused += 1;
        }
    }
    assert!(refused >= 10, "{refused}");
    // reading is not a write that counts
    assert_eq!(a.call(&ana, "POST", &format!("/api/conversations/{g}/read"), Some(json!({ "up_to": 1 }))).await.status, 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn events_wait_and_answer_empty() {
    let (a, _dir) = app().await;
    let ana = as_person(a.port, "ana", "7B", "messages.use", false);
    let bytes = serde_json::to_vec(&directory()).unwrap();
    assert_eq!(send(a.port, "PUT", "/.deltos/directory", &[("content-type", "application/json")], &bytes).await.status, 200);
    let seq = a.call(&ana, "GET", "/api/events?after=0", None).await.json()["seq"].as_i64().unwrap();
    assert!(seq > 0);
    // a place past the newest (the data was put back from a backup): answered at once
    let ahead = a.call(&ana, "GET", &format!("/api/events?after={}", seq + 100), None).await.json();
    assert_eq!(ahead["seq"], seq);
    // nothing for ana: the long poll waits (the full 25 s is not waited out here)
    let port = a.port;
    let ana2 = ana.clone();
    let waiting = tokio::spawn(async move { App { port }.call(&ana2, "GET", &format!("/api/events?after={seq}"), None).await.json() });
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert!(!waiting.is_finished(), "nothing new: still waiting");
    waiting.abort();
}
