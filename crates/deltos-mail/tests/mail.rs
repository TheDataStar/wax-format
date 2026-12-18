//! Email (`docs/mail.md`): who may write to whom, To/Cc/Bcc, a class
//! letter, folders and the Bin, drafts and files, room, search, blocking,
//! reports, people going; then the same over a real socket as `deltd`
//! would speak to it.

use std::time::Duration;

use deltos_mail::store::{Error, Me, Store};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn me(profile: &str, class: Option<&str>, anyone: bool) -> Me {
    Me { profile: profile.into(), name: format!("Name {profile}"), class: class.map(str::to_string), anyone, moderate: false }
}

/// A school: two students in 7B, one in 8A, a teacher in 7B, and an admin.
fn directory() -> Value {
    let p = |id: &str, class: Option<&str>, perms: &[&str]| json!({ "profile": id, "name": format!("Name {id}"), "class": class, "permissions": perms });
    json!({ "people": [
        p("ana", Some("7B"), &["mail.use"]),
        p("ben", Some("7B"), &["mail.use"]),
        p("cai", Some("8A"), &["mail.use"]),
        p("tess", Some("7B"), &["mail.use", "mail.anyone"]),
        p("root", None, &["mail.use", "mail.anyone"]),
        p("nouse", Some("7B"), &["files.use"]),
    ]})
}

fn school() -> (Store, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Store::open(dir.path()).unwrap();
    s.take_directory(&serde_json::to_vec(&directory()).unwrap(), "mail.use", "mail.anyone").unwrap();
    (s, dir)
}

fn ana() -> Me {
    me("ana", Some("7B"), false)
}
fn ben() -> Me {
    me("ben", Some("7B"), false)
}
fn cai() -> Me {
    me("cai", Some("8A"), false)
}
fn tess() -> Me {
    me("tess", Some("7B"), true)
}

/// Write and send a letter in one go.
fn mail(s: &mut Store, from: &Me, v: Value) -> Result<i64, Error> {
    let d = s.save_draft(&from.profile, None, &v)?;
    s.send(from, d)
}

fn inbox(s: &Store, who: &str) -> Vec<i64> {
    s.list(who, "inbox", None, None).unwrap().iter().map(|l| l.id).collect()
}

#[test]
fn a_student_writes_to_their_class_and_teachers_a_teacher_to_anyone_and_a_class() {
    let (mut s, _d) = school();
    let (people, classes) = s.people(&ana(), "").unwrap();
    let ids: Vec<&str> = people.iter().map(|p| p.profile.as_str()).collect();
    assert_eq!(ids, ["ben", "root", "tess"], "classmates and those who may write to anyone");
    assert!(classes.is_empty(), "a student cannot write to a class");
    let (people, classes) = s.people(&tess(), "").unwrap();
    assert_eq!(people.len(), 4);
    assert_eq!(classes, [("7B".to_string(), 3), ("8A".to_string(), 1)]);

    // a student to another class: refused, by name
    match mail(&mut s, &ana(), json!({ "to": ["cai"], "subject": "hi" })) {
        Err(Error::Refused(m)) => assert!(m.contains("Name cai"), "{m}"),
        other => panic!("{other:?}"),
    }
    match mail(&mut s, &ana(), json!({ "to": ["class:7B"], "subject": "hi" })) {
        Err(Error::Refused(_)) => {}
        other => panic!("{other:?}"),
    }
    // nobody in To
    assert!(matches!(mail(&mut s, &tess(), json!({ "cc": ["ana"], "subject": "hi" })), Err(Error::Invalid(_))));

    // a class letter: its people now, the teacher not to themself
    let l = mail(&mut s, &tess(), json!({ "to": ["class:7B"], "subject": "Trip", "body": "Forms by Friday" })).unwrap();
    assert_eq!(inbox(&s, "ana"), [l]);
    assert_eq!(inbox(&s, "ben"), [l]);
    assert!(inbox(&s, "tess").is_empty());
    assert_eq!(s.list("tess", "sent", None, None).unwrap()[0].id, l);
    let seen = s.letter("ana", l).unwrap();
    assert_eq!(seen.to.len(), 1);
    assert_eq!(seen.to[0].name, "Class 7B");
    assert_eq!(s.list("ana", "inbox", None, None).unwrap()[0].to, ["Class 7B"]);
    // nobody else may open it
    assert!(matches!(s.letter("cai", l), Err(Error::NotFound)));
}

#[test]
fn bcc_is_for_the_sender_only_and_reading_marks_read() {
    let (mut s, _d) = school();
    let l = mail(&mut s, &tess(), json!({ "to": ["ana"], "cc": ["ben"], "bcc": ["cai"], "subject": "Marks", "body": "Well done" })).unwrap();
    for who in ["ana", "ben", "cai"] {
        assert_eq!(inbox(&s, who), [l], "{who}");
    }
    let a = s.letter("ana", l).unwrap();
    assert_eq!(a.to.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), ["Name ana"]);
    assert_eq!(a.cc.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), ["Name ben"]);
    assert!(a.bcc.is_empty());
    assert!(s.letter("cai", l).unwrap().bcc.is_empty());
    assert_eq!(s.letter("tess", l).unwrap().bcc[0].name, "Name cai");
    assert!(!s.list("ben", "inbox", None, None).unwrap()[0].to.iter().any(|n| n == "Name cai"), "the list hides Bcc too");
    // read marks are each person's own
    assert_eq!(s.unread("ana", 5).unwrap().0, 0);
    assert_eq!(s.unread("ben", 5).unwrap().0, 1);
    assert_eq!(s.unread("ben", 5).unwrap().1[0].subject, "Marks");
}

#[test]
fn folders_the_bin_and_threads() {
    let (mut s, _d) = school();
    let l = mail(&mut s, &tess(), json!({ "to": ["ana"], "subject": "Plan", "body": "Read chapter 3" })).unwrap();
    s.set("ana", l, &json!({ "folder": "archive", "starred": true })).unwrap();
    assert!(inbox(&s, "ana").is_empty());
    assert_eq!(s.list("ana", "archive", None, None).unwrap().len(), 1);
    assert_eq!(s.list("ana", "starred", None, None).unwrap().len(), 1);
    // the Bin, and back to where it came from
    assert!(matches!(s.delete_forever("ana", l), Err(Error::Conflict(_))));
    s.set("ana", l, &json!({ "folder": "bin" })).unwrap();
    assert!(s.list("ana", "starred", None, None).unwrap().is_empty(), "starred leaves out the Bin");
    s.set("ana", l, &json!({ "folder": "inbox" })).unwrap();
    assert_eq!(inbox(&s, "ana"), [l]);
    s.set("tess", l, &json!({ "folder": "bin" })).unwrap();
    s.set("tess", l, &json!({ "folder": "inbox" })).unwrap();
    assert_eq!(s.list("tess", "sent", None, None).unwrap().len(), 1, "a sent letter goes back to Sent");

    // a reply keeps the thread
    let r = mail(&mut s, &ana(), json!({ "to": ["tess"], "subject": "Re: Plan", "body": "Done", "reply_to": l })).unwrap();
    let t = s.letter("tess", r).unwrap();
    assert_eq!(t.thread, l);
    assert_eq!(t.reply_to, Some(l));
    assert_eq!(t.thread_letters.iter().map(|x| x.id).collect::<Vec<_>>(), [l]);
    // replying to a letter not in your mailbox is refused
    assert!(matches!(s.save_draft("cai", None, &json!({ "to": ["tess"], "reply_to": l })), Err(Error::NotFound)));

    // the Bin empties itself after 30 days; the letter goes when nobody holds it
    s.set("ana", r, &json!({ "folder": "bin" })).unwrap();
    s.set("tess", r, &json!({ "folder": "bin" })).unwrap();
    assert_eq!(s.purge(deltos_mail::store::now()).unwrap(), 0);
    assert_eq!(s.purge(deltos_mail::store::now() + 31 * 86400).unwrap(), 2);
    assert!(matches!(s.letter("tess", r), Err(Error::NotFound)));
    s.set("ana", l, &json!({ "folder": "bin" })).unwrap();
    s.delete_forever("ana", l).unwrap();
    assert!(matches!(s.letter("ana", l), Err(Error::NotFound)));
    assert!(s.letter("tess", l).is_ok(), "the sender's copy is their own");
}

#[test]
fn drafts_files_forwards_and_files_kept_once() {
    let (mut s, _d) = school();
    let d = s.save_draft("ana", None, &json!({ "to": ["tess"], "subject": "My essay" })).unwrap();
    s.save_draft("ana", Some(d), &json!({ "to": ["tess"], "subject": "My essay", "body": "Attached." })).unwrap();
    assert_eq!(s.drafts("ana").unwrap()[0].body, "Attached.");
    assert!(matches!(s.draft("ben", d), Err(Error::NotFound)), "a draft is its writer's");
    let pdf = b"%PDF-1.4 a small essay".to_vec();
    assert_eq!(s.add_file("ana", d, "essay.pdf", "application/octet-stream", &pdf).unwrap(), 1);
    assert_eq!(s.draft("ana", d).unwrap().files[0].kind, "application/pdf", "the type by the name when the sent one says nothing");
    assert!(matches!(s.add_file("ana", d, "big.bin", "", &vec![0u8; (8 << 20) + 1]), Err(Error::Invalid(_))));
    assert!(matches!(s.add_file("ana", d, "", "", b"x"), Err(Error::Invalid(_))));
    let l = s.send(&ana(), d).unwrap();
    assert!(s.drafts("ana").unwrap().is_empty(), "sent drafts go");
    assert_eq!(s.letter("tess", l).unwrap().files[0].name, "essay.pdf");
    let (_, kind, path) = s.letter_file("tess", l, 1).unwrap();
    assert_eq!(kind, "application/pdf");
    assert_eq!(std::fs::read(path).unwrap(), pdf);
    assert!(matches!(s.letter_file("ben", l, 1), Err(Error::NotFound)));

    // a forward carries the files, kept once
    let f = s.save_draft("tess", None, &json!({ "to": ["root"], "subject": "Fwd: My essay", "forward_of": l })).unwrap();
    assert_eq!(s.draft("tess", f).unwrap().files.len(), 1);
    let fl = s.send(&tess(), f).unwrap();
    assert_eq!(s.letter("root", fl).unwrap().files.len(), 1);
    assert_eq!(s.kept_files().unwrap(), 1);

    // every copy gone: the file goes too
    for (who, id) in [("ana", l), ("tess", l), ("tess", fl), ("root", fl)] {
        s.set(who, id, &json!({ "folder": "bin" })).unwrap();
        s.delete_forever(who, id).unwrap();
    }
    assert_eq!(s.kept_files().unwrap(), 0);
}

#[test]
fn what_a_person_sends_counts_against_them() {
    let (mut s, _d) = school();
    s.limit = 1000;
    let d = s.save_draft("ana", None, &json!({ "to": ["ben"], "subject": "Big" })).unwrap();
    match s.add_file("ana", d, "photo.png", "image/png", &[7u8; 2000]) {
        Err(Error::Full(m)) => assert!(m.contains("MiB"), "{m}"),
        other => panic!("{other:?}"),
    }
    s.add_file("ana", d, "small.png", "image/png", &[7u8; 500]).unwrap();
    s.send(&ana(), d).unwrap();
    assert!(s.used("ana").unwrap() >= 500);
    assert_eq!(s.used("ben").unwrap(), 0, "receiving costs nothing");
    // a student cannot send without end
    s.limit = 1 << 30;
    for i in 0..deltos_mail::store::SENDS_AN_HOUR - 1 {
        mail(&mut s, &ana(), json!({ "to": ["ben"], "subject": format!("n{i}") })).unwrap();
    }
    assert!(matches!(mail(&mut s, &ana(), json!({ "to": ["ben"], "subject": "one more" })), Err(Error::Refused(_))));
}

#[test]
fn search_finds_words_in_your_own_mailbox_only() {
    let (mut s, _d) = school();
    mail(&mut s, &tess(), json!({ "to": ["ana"], "subject": "Café trip", "body": "We visit the volcano museum" })).unwrap();
    mail(&mut s, &tess(), json!({ "to": ["ben"], "subject": "Volcano", "body": "Only for Ben" })).unwrap();
    let hits = s.list("ana", "inbox", Some("volc"), None).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].subject, "Café trip");
    assert_eq!(s.list("ana", "inbox", Some("cafe"), None).unwrap().len(), 1, "accents ignored");
    assert_eq!(s.list("ana", "inbox", Some("\"*) OR ("), None).unwrap().len(), 0, "nothing typed is search syntax");
    assert_eq!(s.list("tess", "sent", Some("volcano"), None).unwrap().len(), 2);
}

#[test]
fn blocking_stops_delivery_without_telling_the_sender() {
    let (mut s, _d) = school();
    s.block("ben", "ana").unwrap();
    let l = mail(&mut s, &ana(), json!({ "to": ["ben", "tess"], "subject": "Homework?" })).unwrap();
    assert!(inbox(&s, "ben").is_empty());
    assert_eq!(inbox(&s, "tess"), [l]);
    assert_eq!(s.letter("ana", l).unwrap().to.len(), 2, "the sender sees what they sent");
    // the one who blocked may no longer write to them
    assert!(matches!(mail(&mut s, &ben(), json!({ "to": ["ana"], "subject": "x" })), Err(Error::Refused(_))));
    s.unblock("ben", "ana").unwrap();
    mail(&mut s, &ana(), json!({ "to": ["ben"], "subject": "Again" })).unwrap();
    assert_eq!(inbox(&s, "ben").len(), 1);
    assert_eq!(s.blocks("ben").unwrap().len(), 0);
}

#[test]
fn a_report_shows_one_letter_and_a_removal_takes_it_from_everyone() {
    let (mut s, _d) = school();
    let l = mail(&mut s, &ana(), json!({ "to": ["ben", "tess"], "subject": "mean", "body": "something unkind" })).unwrap();
    let d = s.save_draft("ana", None, &json!({ "to": ["ben"], "subject": "pic" })).unwrap();
    s.add_file("ana", d, "a.png", "image/png", b"png bytes").unwrap();
    let with_file = s.send(&ana(), d).unwrap();
    assert!(matches!(s.report(&ana(), l, ""), Err(Error::Invalid(_))), "not your own");
    assert!(matches!(s.report(&cai(), l, ""), Err(Error::NotFound)), "only one who has it");
    let r = s.report(&ben(), l, "unkind").unwrap();
    let r2 = s.report(&ben(), with_file, "").unwrap();
    let open = s.reports().unwrap();
    assert_eq!(open.len(), 2);
    assert_eq!(open[0].body.as_deref(), Some("something unkind"));
    assert_eq!(open[0].reporter_name, "Name ben");
    assert_eq!(open[1].files, ["a.png"]);
    s.act("tess", r, "remove").unwrap();
    assert!(matches!(s.letter("ben", l), Err(Error::NotFound)));
    assert!(matches!(s.letter("tess", l), Err(Error::NotFound)));
    let mine = s.letter("ana", l).unwrap();
    assert_eq!(mine.removed.as_deref(), Some("moderator"));
    assert_eq!(mine.body, None);
    s.act("tess", r2, "remove").unwrap();
    assert_eq!(s.kept_files().unwrap(), 0, "a removed letter's files go");
    assert!(s.reports().unwrap().is_empty());
    let log = s.actions(10).unwrap();
    assert_eq!(log[0]["by"], "Name tess");
    assert_eq!(log[0]["whom"], "Name ana");
    assert_eq!(s.list("ana", "inbox", Some("unkind"), None).unwrap().len(), 0);
}

#[test]
fn people_going_take_their_mailbox_and_leave_their_letters() {
    let (mut s, _d) = school();
    let from_ben = mail(&mut s, &ben(), json!({ "to": ["ana"], "subject": "From Ben" })).unwrap();
    let to_ben = mail(&mut s, &ana(), json!({ "to": ["ben"], "subject": "To Ben" })).unwrap();
    s.save_draft("ben", None, &json!({ "subject": "unsent" })).unwrap();
    let mut d = directory();
    d["people"].as_array_mut().unwrap().retain(|p| p["profile"] != "ben");
    s.take_directory(&serde_json::to_vec(&d).unwrap(), "mail.use", "mail.anyone").unwrap();
    assert_eq!(s.letter("ana", from_ben).unwrap().from_name, "Name ben", "their letters stay, under their name");
    assert!(s.letter("ana", to_ben).is_ok());
    assert!(s.drafts("ben").unwrap().is_empty());
    assert!(inbox(&s, "ben").is_empty());
    assert!(matches!(mail(&mut s, &ana(), json!({ "to": ["ben"], "subject": "x" })), Err(Error::Refused(_))));
}

// --- over a socket ------------------------------------------------------------

struct Answer {
    status: u16,
    head: String,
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
    Answer { status, head, body }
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

    async fn raw(&self, who: &[(String, String)], method: &str, path: &str, ctype: &str, body: &[u8]) -> Answer {
        let origin = format!("http://127.0.0.1:{}", self.port);
        let mut h: Vec<(&str, &str)> = who.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        h.push(("origin", &origin));
        h.push(("content-type", ctype));
        send(self.port, method, path, &h, body).await
    }
}

async fn app() -> (App, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(deltos_mail::serve_on(deltos_mail::Mail::new(store), l));
    (App { port }, dir)
}

#[tokio::test(flavor = "multi_thread")]
async fn over_a_socket_as_deltd_speaks_to_it() {
    let (a, _dir) = app().await;
    let ana = as_person(a.port, "ana", "7B", "mail.use", false);
    let ben = as_person(a.port, "ben", "7B", "mail.use", false);
    let tess_plain = as_person(a.port, "tess", "7B", "mail.use,mail.anyone,mail.moderate", false);
    let tess = as_person(a.port, "tess", "7B", "mail.use,mail.anyone,mail.moderate", true);

    assert_eq!(send(a.port, "GET", "/.health", &[], b"").await.status, 200);
    let page = send(a.port, "GET", "/", &[], b"").await;
    assert_eq!(page.status, 200);
    assert!(page.head.to_ascii_lowercase().contains("content-security-policy: default-src 'none'; script-src 'self'"));
    assert_eq!(send(a.port, "GET", "/api/me", &[("x-deltos-profile", "x"), ("x-deltos-permissions", "files.use")], b"").await.status, 403);

    // before the directory: a draft may be kept, but nothing is sent
    let d = a.call(&ana, "POST", "/api/drafts", Some(json!({ "to": ["ben"], "subject": "Hi" }))).await.json()["id"].as_i64().unwrap();
    assert_eq!(a.call(&ana, "POST", &format!("/api/drafts/{d}/send"), None).await.status, 503);
    let bytes = serde_json::to_vec(&directory()).unwrap();
    assert_eq!(send(a.port, "PUT", "/.deltos/directory", &[("content-type", "application/json")], &bytes).await.status, 200);
    let want: String = {
        use sha2::Digest;
        sha2::Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect()
    };
    assert_eq!(send(a.port, "GET", "/.deltos/directory", &[], b"").await.json()["digest"], want);
    let me = a.call(&ana, "GET", "/api/me", None).await.json();
    assert_eq!(me["ready"], true);
    assert_eq!(me["limit"], 512 << 20);

    // a write from another site is refused
    let mut h: Vec<(&str, &str)> = ana.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    h.push(("origin", "http://evil.example"));
    h.push(("content-type", "application/json"));
    assert_eq!(send(a.port, "POST", "/api/drafts", &h, b"{}").await.status, 403);

    // a file on the draft, sent; Ben's bell counts it
    let up = a.raw(&ana, "POST", &format!("/api/drafts/{d}/files?name=notes%20one.txt"), "text/plain", b"river notes").await;
    assert_eq!(up.status, 200, "{}", String::from_utf8_lossy(&up.body));
    let seq = a.call(&ben, "GET", "/api/events?after=0", None).await.json()["seq"].as_i64().unwrap();
    let waiting = {
        let ben = ben.clone();
        let port = a.port;
        tokio::spawn(async move { App { port }.call(&ben, "GET", &format!("/api/events?after={seq}"), None).await.json() })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    let sent = a.call(&ana, "POST", &format!("/api/drafts/{d}/send"), None).await;
    assert_eq!(sent.status, 200, "{}", String::from_utf8_lossy(&sent.body));
    let lid = sent.json()["id"].as_i64().unwrap();
    assert_eq!(tokio::time::timeout(Duration::from_secs(5), waiting).await.unwrap().unwrap()["changed"], true);
    let bell = a.call(&ben, "GET", "/.deltos/notifications", None).await.json();
    assert_eq!(bell["count"], 1);
    assert_eq!(bell["items"][0]["title"], "Name ana");
    assert_eq!(bell["items"][0]["body"], "Hi");
    assert_eq!(bell["items"][0]["open"], format!("/#/m/{lid}"));

    // the file: downloaded unless asked to show, and then under a policy that runs nothing
    let f = a.call(&ben, "GET", &format!("/api/mail/{lid}/files/1"), None).await;
    assert_eq!(f.body, b"river notes");
    let head = f.head.to_ascii_lowercase();
    assert!(head.contains("content-disposition: attachment"));
    assert!(head.contains("content-type: application/octet-stream"));
    let v = a.call(&ben, "GET", &format!("/api/mail/{lid}/files/1?view=1"), None).await.head.to_ascii_lowercase();
    assert!(v.contains("content-disposition: inline") && v.contains("sandbox") && v.contains("text/plain"));
    assert_eq!(a.call(&tess, "GET", &format!("/api/mail/{lid}/files/1"), None).await.status, 404);

    // reading it clears the bell; filing does not count as a write
    assert_eq!(a.call(&ben, "GET", &format!("/api/mail/{lid}"), None).await.json()["subject"], "Hi");
    assert_eq!(a.call(&ben, "GET", "/.deltos/notifications", None).await.json()["count"], 0);
    assert_eq!(a.call(&ben, "PATCH", &format!("/api/mail/{lid}"), Some(json!({ "starred": true }))).await.status, 200);
    assert_eq!(a.call(&ben, "GET", "/api/mail?folder=starred", None).await.json()["letters"][0]["id"], lid);

    // reports: a moderator over HTTPS only
    let r = a.call(&ben, "POST", &format!("/api/mail/{lid}/report"), Some(json!({ "reason": "test" }))).await.json()["id"].as_i64().unwrap();
    assert_eq!(a.call(&tess_plain, "GET", "/api/reports", None).await.status, 403);
    assert_eq!(a.call(&tess, "GET", "/api/reports", None).await.json()["reports"][0]["subject"], "Hi");
    assert_eq!(a.call(&tess, "POST", &format!("/api/reports/{r}"), Some(json!({ "action": "dismiss" }))).await.status, 200);

    // a class letter from a teacher
    let d = a.call(&tess_plain, "POST", "/api/drafts", Some(json!({ "to": ["class:7B"], "subject": "Trip" }))).await.json()["id"].as_i64().unwrap();
    assert_eq!(a.call(&tess_plain, "POST", &format!("/api/drafts/{d}/send"), None).await.status, 200);
    assert_eq!(a.call(&ana, "GET", "/api/mail?folder=inbox", None).await.json()["letters"][0]["to"][0], "Class 7B");
    // a student may not
    let d = a.call(&ana, "POST", "/api/drafts", Some(json!({ "to": ["class:7B"], "subject": "x" }))).await.json()["id"].as_i64().unwrap();
    assert_eq!(a.call(&ana, "POST", &format!("/api/drafts/{d}/send"), None).await.status, 403);
}
