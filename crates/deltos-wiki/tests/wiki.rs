//! The wiki on a real socket, as `deltd` reaches it.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;

use deltos_wiki::store::{slug, Store};

struct Resp {
    status: u16,
    body: Vec<u8>,
}

impl Resp {
    fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).unwrap_or(serde_json::Value::Null)
    }
}

/// (profile, name, permissions, secure)
type Who = (&'static str, &'static str, &'static str, bool);
const STUDENT: Who = ("p-ana", "Ana%20M", "wiki.read,wiki.edit", false);
const OTHER: Who = ("p-ben", "Ben", "wiki.read,wiki.edit", false);
const READER: Who = ("p-guest", "Guest", "wiki.read", false);
const TEACHER: Who = (
    "p-reyes",
    "Ms%20Reyes",
    "wiki.read,wiki.edit,wiki.manage",
    true,
);
const TEACHER_PLAIN: Who = (
    "p-reyes",
    "Ms%20Reyes",
    "wiki.read,wiki.edit,wiki.manage",
    false,
);

fn call(
    addr: SocketAddr,
    method: &str,
    path: &str,
    who: Who,
    body: Option<&str>,
    origin: Option<&str>,
) -> Resp {
    let mut s = TcpStream::connect(addr).unwrap();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nX-DeltOS-Profile: {}\r\nX-DeltOS-Name: {}\r\nX-DeltOS-Permissions: {}\r\nX-DeltOS-Secure: {}\r\nX-Forwarded-Proto: http\r\nX-Forwarded-Host: wiki.deltos.lan\r\n",
        who.0,
        who.1,
        who.2,
        if who.3 { "1" } else { "0" }
    );
    if let Some(o) = origin {
        req.push_str(&format!("Origin: {o}\r\n"));
    }
    let b = body.unwrap_or("");
    if body.is_some() {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            b.len()
        ));
    } else if method != "GET" {
        req.push_str("Content-Length: 0\r\n");
    }
    req.push_str("\r\n");
    req.push_str(b);
    s.write_all(req.as_bytes()).unwrap();
    let mut all = Vec::new();
    s.read_to_end(&mut all).unwrap();
    let split = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8_lossy(&all[..split]).into_owned();
    Resp {
        status: head.split(' ').nth(1).unwrap().parse().unwrap(),
        body: all[split + 4..].to_vec(),
    }
}

const SAME: Option<&str> = Some("http://wiki.deltos.lan");

async fn start(dir: &Path) -> SocketAddr {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    let store = Store::open(&dir.join("wiki.sqlite")).unwrap();
    tokio::spawn(deltos_wiki::serve_on(deltos_wiki::Wiki::new(store), l));
    a
}

/// A request off the async runtime (the client blocks).
async fn req(
    a: SocketAddr,
    method: &'static str,
    path: String,
    who: Who,
    body: Option<String>,
    origin: Option<&'static str>,
) -> Resp {
    tokio::task::spawn_blocking(move || call(a, method, &path, who, body.as_deref(), origin))
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_class_writes_pages_and_every_version_is_kept() {
    let d = tempfile::tempdir().unwrap();
    let a = start(d.path()).await;
    // the home page is there from the first start
    let home = req(a, "GET", "/api/pages/home".into(), READER, None, None)
        .await
        .json();
    assert_eq!(home["title"], "Home");
    assert!(home["html"]
        .as_str()
        .unwrap()
        .contains("<strong>New page</strong>"));

    let r = req(a, "POST", "/api/pages".into(), STUDENT, Some(r#"{"title":"Plant cells","body":"Cells have a **wall**. See [[Animal cells]].","note":"first notes"}"#.into()), SAME).await;
    assert_eq!(r.status, 201);
    assert_eq!(r.json()["name"], "plant-cells");
    let p = req(a, "GET", "/api/pages/plant-cells".into(), OTHER, None, None)
        .await
        .json();
    assert_eq!(p["rev"], 1);
    assert_eq!(p["updated_by"], "Ana M", "the name deltd gave");
    let html = p["html"].as_str().unwrap();
    assert!(
        html.contains("<strong>wall</strong>") && html.contains("class=\"missing\""),
        "{html}"
    );

    // a second page of the same title gets its own name
    let r = req(
        a,
        "POST",
        "/api/pages".into(),
        OTHER,
        Some(r#"{"title":"Plant  cells!","body":"x"}"#.into()),
        SAME,
    )
    .await;
    assert_eq!(r.json()["name"], "plant-cells-2");

    // Ben saves from version 1; Ana, also from version 1, is refused and shown Ben's
    let r = req(
        a,
        "PUT",
        "/api/pages/plant-cells".into(),
        OTHER,
        Some(r#"{"title":"Plant cells","body":"Ben's text","base_rev":1,"note":"rewrote"}"#.into()),
        SAME,
    )
    .await;
    assert_eq!((r.status, r.json()["rev"].as_i64()), (200, Some(2)));
    let r = req(
        a,
        "PUT",
        "/api/pages/plant-cells".into(),
        STUDENT,
        Some(r#"{"title":"Plant cells","body":"Ana's text","base_rev":1}"#.into()),
        SAME,
    )
    .await;
    assert_eq!(r.status, 409);
    assert_eq!(r.json()["page"]["body"], "Ben's text");
    assert_eq!(r.json()["page"]["rev"], 2);
    // from the version she was shown, it goes through
    let r = req(
        a,
        "PUT",
        "/api/pages/plant-cells".into(),
        STUDENT,
        Some(r#"{"title":"Plant cells","body":"Ana's and Ben's text","base_rev":2}"#.into()),
        SAME,
    )
    .await;
    assert_eq!(r.json()["rev"], 3);

    let h = req(
        a,
        "GET",
        "/api/pages/plant-cells/history".into(),
        READER,
        None,
        None,
    )
    .await
    .json();
    let v = h["versions"].as_array().unwrap();
    assert_eq!(
        v.iter()
            .map(|x| x["rev"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        [3, 2, 1]
    );
    assert_eq!(v[1]["by"], "Ben");
    assert_eq!(v[1]["note"], "rewrote");
    let old = req(
        a,
        "GET",
        "/api/pages/plant-cells/versions/1".into(),
        READER,
        None,
        None,
    )
    .await
    .json();
    assert!(old["body"].as_str().unwrap().starts_with("Cells have"));

    // putting version 1 back makes version 4
    let r = req(
        a,
        "POST",
        "/api/pages/plant-cells/restore".into(),
        OTHER,
        Some(r#"{"rev":1,"base_rev":3}"#.into()),
        SAME,
    )
    .await;
    assert_eq!(r.json()["rev"], 4);
    assert!(r.json()["body"].as_str().unwrap().starts_with("Cells have"));

    // and all of it is there after the wiki starts again
    let b = start(d.path()).await;
    let p = req(
        b,
        "GET",
        "/api/pages/plant-cells".into(),
        READER,
        None,
        None,
    )
    .await
    .json();
    assert_eq!(p["rev"], 4);
    let l = req(b, "GET", "/api/pages".into(), READER, None, None)
        .await
        .json();
    assert_eq!(l["pages"].as_array().unwrap().len(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_people_who_may_write_change_it_and_only_from_its_own_page() {
    let d = tempfile::tempdir().unwrap();
    let a = start(d.path()).await;
    let new = r#"{"title":"Notes","body":"x"}"#;
    assert_eq!(
        req(
            a,
            "POST",
            "/api/pages".into(),
            READER,
            Some(new.into()),
            SAME
        )
        .await
        .status,
        403
    );
    assert_eq!(
        req(
            a,
            "POST",
            "/api/pages".into(),
            STUDENT,
            Some(new.into()),
            None
        )
        .await
        .status,
        403
    );
    assert_eq!(
        req(
            a,
            "POST",
            "/api/pages".into(),
            STUDENT,
            Some(new.into()),
            Some("http://evil.example")
        )
        .await
        .status,
        403
    );
    let me = req(a, "GET", "/api/me".into(), READER, None, None)
        .await
        .json();
    assert_eq!(
        (me["edit"].as_bool(), me["manage"].as_bool()),
        (Some(false), Some(false))
    );
    // bad input is refused plainly
    for bad in [
        r#"{"title":"","body":"x"}"#,
        r#"{"title":"a\nb","body":"x"}"#,
        r#"{"body":"x"}"#,
    ] {
        assert_eq!(
            req(
                a,
                "POST",
                "/api/pages".into(),
                STUDENT,
                Some(bad.into()),
                SAME
            )
            .await
            .status,
            400,
            "{bad}"
        );
    }
    let big = format!(r#"{{"title":"Big","body":"{}"}}"#, "a".repeat(300 * 1024));
    assert!(matches!(
        req(a, "POST", "/api/pages".into(), STUDENT, Some(big), SAME)
            .await
            .status,
        400 | 413
    ));
    // the page, its script and style: no inline script allowed
    let page = req(a, "GET", "/".into(), READER, None, None).await;
    assert!(String::from_utf8_lossy(&page.body).contains("<title>Wiki</title>"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_teacher_over_https_locks_removes_and_brings_back() {
    let d = tempfile::tempdir().unwrap();
    let a = start(d.path()).await;
    req(
        a,
        "POST",
        "/api/pages".into(),
        STUDENT,
        Some(r#"{"title":"Rules","body":"Be kind."}"#.into()),
        SAME,
    )
    .await;
    let lock = r#"{"locked":true}"#;
    assert_eq!(
        req(
            a,
            "PUT",
            "/api/pages/rules/lock".into(),
            STUDENT,
            Some(lock.into()),
            SAME
        )
        .await
        .status,
        403
    );
    assert_eq!(
        req(
            a,
            "PUT",
            "/api/pages/rules/lock".into(),
            TEACHER_PLAIN,
            Some(lock.into()),
            SAME
        )
        .await
        .status,
        403,
        "plain HTTP is not enough"
    );
    assert_eq!(
        req(
            a,
            "PUT",
            "/api/pages/rules/lock".into(),
            TEACHER,
            Some(lock.into()),
            SAME
        )
        .await
        .status,
        200
    );
    let edit = r#"{"title":"Rules","body":"Be loud.","base_rev":1}"#;
    assert_eq!(
        req(
            a,
            "PUT",
            "/api/pages/rules".into(),
            STUDENT,
            Some(edit.into()),
            SAME
        )
        .await
        .status,
        403
    );
    assert_eq!(
        req(
            a,
            "POST",
            "/api/pages/rules/restore".into(),
            STUDENT,
            Some(r#"{"rev":1,"base_rev":1}"#.into()),
            SAME
        )
        .await
        .status,
        403
    );
    let r = req(
        a,
        "PUT",
        "/api/pages/rules".into(),
        TEACHER,
        Some(r#"{"title":"Rules","body":"Be kind, always.","base_rev":1}"#.into()),
        SAME,
    )
    .await;
    assert_eq!(r.status, 200);

    assert_eq!(
        req(a, "DELETE", "/api/pages/rules".into(), STUDENT, None, SAME)
            .await
            .status,
        403
    );
    assert_eq!(
        req(a, "DELETE", "/api/pages/home".into(), TEACHER, None, SAME)
            .await
            .status,
        400,
        "home stays"
    );
    assert_eq!(
        req(a, "DELETE", "/api/pages/rules".into(), TEACHER, None, SAME)
            .await
            .status,
        200
    );
    assert_eq!(
        req(a, "GET", "/api/pages/rules".into(), STUDENT, None, None)
            .await
            .status,
        404
    );
    let l = req(a, "GET", "/api/pages".into(), STUDENT, None, None)
        .await
        .json();
    assert!(!l.to_string().contains("\"rules\""));
    let t = req(a, "GET", "/api/pages/rules".into(), TEACHER, None, None)
        .await
        .json();
    assert_eq!(t["removed"], true);
    assert_eq!(
        req(
            a,
            "POST",
            "/api/pages/rules/bring-back".into(),
            TEACHER,
            Some("{}".into()),
            SAME
        )
        .await
        .status,
        200
    );
    assert_eq!(
        req(a, "GET", "/api/pages/rules".into(), STUDENT, None, None)
            .await
            .json()["body"],
        "Be kind, always."
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn search_finds_words_in_any_order_and_nothing_typed_is_syntax() {
    let d = tempfile::tempdir().unwrap();
    let a = start(d.path()).await;
    req(
        a,
        "POST",
        "/api/pages".into(),
        STUDENT,
        Some(
            r#"{"title":"Water cycle","body":"Rain falls, the sun warms the sea, clouds form."}"#
                .into(),
        ),
        SAME,
    )
    .await;
    req(
        a,
        "POST",
        "/api/pages".into(),
        STUDENT,
        Some(r#"{"title":"Volcanoes","body":"Lava and ash. Café."}"#.into()),
        SAME,
    )
    .await;
    let hits = |q: &'static str| async move {
        let v = req(a, "GET", format!("/api/search?q={q}"), READER, None, None).await;
        assert_eq!(v.status, 200, "{q}");
        v.json()["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["name"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(hits("sea+rain").await, ["water-cycle"]);
    assert_eq!(hits("cafe").await, ["volcanoes"], "accents do not matter");
    for odd in ["%22", "AND", "NEAR(", "*", "a%22+OR+%22b", "title%3Alava"] {
        hits(odd).await;
    }
    // a removed page is not found
    req(
        a,
        "DELETE",
        "/api/pages/volcanoes".into(),
        TEACHER,
        None,
        SAME,
    )
    .await;
    assert!(hits("lava").await.is_empty());
}

#[test]
fn names_are_made_from_titles_in_any_script() {
    assert_eq!(slug("Plant cells!"), "plant-cells");
    assert_eq!(slug("  --Ça va? "), "ça-va");
    assert_eq!(slug("水の循環"), "水の循環");
    assert_eq!(slug("!!!"), "page");
    assert!(slug(&"x".repeat(500)).chars().count() <= 80);
}

#[test]
fn damaged_data_is_refused_not_used() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("wiki.sqlite");
    std::fs::write(
        &p,
        b"not a database at all, just bytes that are long enough to look like a header..........",
    )
    .unwrap();
    assert!(Store::open(&p).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_health_check_answers() {
    let d = tempfile::tempdir().unwrap();
    let a = start(d.path()).await;
    assert!(deltos_wiki::check(&a.to_string()).await);
}
