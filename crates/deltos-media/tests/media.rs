//! Video and music against real files on a real socket.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;

use deltos_media::{byte_range, Media};

struct Resp {
    status: u16,
    head: String,
    body: Vec<u8>,
}

impl Resp {
    fn header(&self, k: &str) -> Option<String> {
        self.head.lines().find_map(|l| {
            let (a, b) = l.split_once(':')?;
            a.eq_ignore_ascii_case(k).then(|| b.trim().to_string())
        })
    }
    fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).unwrap()
    }
}

/// One request; `who` is (profile, permissions, secure) as `deltd` sends it.
fn call(
    addr: SocketAddr,
    method: &str,
    path: &str,
    who: (&str, &str, bool),
    extra: &[(&str, &str)],
    body: Option<&str>,
) -> Resp {
    let mut s = TcpStream::connect(addr).unwrap();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nX-DeltOS-Profile: {}\r\nX-DeltOS-Name: Ada%20L\r\nX-DeltOS-Permissions: {}\r\nX-DeltOS-Secure: {}\r\nX-Forwarded-Proto: http\r\nX-Forwarded-Host: media.deltos.lan\r\n",
        who.0,
        who.1,
        if who.2 { "1" } else { "0" }
    );
    for (k, v) in extra {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some(b) = body {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            b.len()
        ));
    }
    req.push_str("\r\n");
    if let Some(b) = body {
        req.push_str(b);
    }
    s.write_all(req.as_bytes()).unwrap();
    let mut all = Vec::new();
    s.read_to_end(&mut all).unwrap();
    let split = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8_lossy(&all[..split]).into_owned();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    Resp {
        status,
        head,
        body: all[split + 4..].to_vec(),
    }
}

const STUDENT: (&str, &str, bool) = ("p-student", "media.watch", false);
const OTHER: (&str, &str, bool) = ("p-other", "media.watch", false);
const CURATOR: (&str, &str, bool) = ("p-teacher", "media.watch,media.curate", true);
const SAME: &[(&str, &str)] = &[("Origin", "http://media.deltos.lan")];

fn write(p: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, bytes).unwrap();
}

/// A drive's folders as shelld binds them, plus the app's data volume.
fn library() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let m = d.path().join("media");
    let video: Vec<u8> = (0..1000u32).map(|i| (i % 251) as u8).collect();
    write(&m.join("video/Lessons/lesson.webm"), &video);
    write(
        &m.join("video/Lessons/lesson.vtt"),
        b"WEBVTT\n\n00:00.000 --> 00:01.000\nHello\n",
    );
    write(&m.join("video/Lessons/Science/cells.mp4"), b"mp4 bytes");
    write(&m.join("video/Lessons/old.avi"), b"avi");
    write(&m.join("video/Lessons/notes.txt"), b"not media");
    write(&m.join("video/Lessons/.hidden.mp4"), b"dot");
    write(&m.join("music/Songs/song.mp3"), b"mp3");
    write(&d.path().join("outside.mp4"), b"secret");
    std::os::unix::fs::symlink(
        d.path().join("outside.mp4"),
        m.join("video/Lessons/link.mp4"),
    )
    .unwrap();
    std::fs::create_dir_all(d.path().join("data")).unwrap();
    d
}

async fn start(d: &Path) -> SocketAddr {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let app = Media::new(d.join("media"), d.join("data"));
    tokio::spawn(deltos_media::serve_on(app, l));
    addr
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(f).await.unwrap()
}

#[test]
fn ranges_are_read_as_browsers_send_them() {
    assert_eq!(byte_range("bytes=0-", 100), Some((0, 99)));
    assert_eq!(byte_range("bytes=10-19", 100), Some((10, 19)));
    assert_eq!(byte_range("bytes=90-500", 100), Some((90, 99)));
    assert_eq!(byte_range("bytes=-10", 100), Some((90, 99)));
    assert_eq!(byte_range("bytes=100-", 100), None);
    assert_eq!(byte_range("bytes=20-10", 100), None);
    assert_eq!(byte_range("bytes=0-1,5-6", 100), None);
    assert_eq!(byte_range("bytes=-0", 100), None);
    assert_eq!(byte_range("items=0-1", 100), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_library_lists_what_a_browser_plays_and_names_what_it_cannot() {
    let d = library();
    let a = start(d.path()).await;
    let r = blocking(move || call(a, "GET", "/api/library", STUDENT, &[], None)).await;
    assert_eq!(r.status, 200);
    let v = r.json();
    assert_eq!(v["you"]["name"], "Ada L");
    assert_eq!(v["you"]["curate"], false);
    assert_eq!(v["folders_given"], true);
    let ids: Vec<&str> = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    // no dot files, no text, no links out of the folder
    assert_eq!(
        ids,
        [
            "music/Songs/song.mp3",
            "video/Lessons/lesson.webm",
            "video/Lessons/old.avi",
            "video/Lessons/Science/cells.mp4"
        ]
    );
    let lesson = &v["items"][1];
    assert_eq!(lesson["mime"], "video/webm");
    assert_eq!(lesson["captions"], true);
    assert_eq!(lesson["folder"], "Lessons");
    assert_eq!(lesson["title"], "lesson");
    assert_eq!(lesson["bytes"], 1000);
    assert!(
        v["items"][2]["mime"].is_null(),
        "an AVI is listed as not playable"
    );

    // the page: no inline script allowed
    let p = blocking(move || call(a, "GET", "/", STUDENT, &[], None)).await;
    assert_eq!(p.status, 200);
    assert!(p
        .header("content-security-policy")
        .unwrap()
        .contains("script-src 'self'"));
    assert!(!String::from_utf8_lossy(&p.body).contains("<script>"));

    // an app with no folders given says so
    let e = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(e.path().join("media/video")).unwrap();
    let b = start(e.path()).await;
    let v = blocking(move || call(b, "GET", "/api/library", STUDENT, &[], None))
        .await
        .json();
    assert_eq!(v["folders_given"], false);
    assert_eq!(v["items"].as_array().unwrap().len(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn files_play_by_range_and_nothing_outside_the_folders_is_served() {
    let d = library();
    let a = start(d.path()).await;
    let whole = blocking(move || {
        call(
            a,
            "GET",
            "/file/video/Lessons/lesson.webm",
            STUDENT,
            &[],
            None,
        )
    })
    .await;
    assert_eq!(whole.status, 200);
    assert_eq!(whole.body.len(), 1000);
    assert_eq!(whole.header("content-type").unwrap(), "video/webm");
    assert_eq!(whole.header("accept-ranges").unwrap(), "bytes");

    let part = blocking(move || {
        call(
            a,
            "GET",
            "/file/video/Lessons/lesson.webm",
            STUDENT,
            &[("Range", "bytes=500-509")],
            None,
        )
    })
    .await;
    assert_eq!(part.status, 206);
    assert_eq!(part.header("content-range").unwrap(), "bytes 500-509/1000");
    assert_eq!(
        part.body,
        (500..510u32).map(|i| (i % 251) as u8).collect::<Vec<_>>()
    );

    let tail = blocking(move || {
        call(
            a,
            "GET",
            "/file/video/Lessons/lesson.webm",
            STUDENT,
            &[("Range", "bytes=-4")],
            None,
        )
    })
    .await;
    assert_eq!(tail.header("content-range").unwrap(), "bytes 996-999/1000");

    let over = blocking(move || {
        call(
            a,
            "GET",
            "/file/video/Lessons/lesson.webm",
            STUDENT,
            &[("Range", "bytes=1000-")],
            None,
        )
    })
    .await;
    assert_eq!(over.status, 416);
    assert_eq!(over.header("content-range").unwrap(), "bytes */1000");

    let head = blocking(move || {
        call(
            a,
            "HEAD",
            "/file/video/Lessons/lesson.webm",
            STUDENT,
            &[],
            None,
        )
    })
    .await;
    assert_eq!(
        (
            head.status,
            head.header("content-length").unwrap().as_str(),
            head.body.len()
        ),
        (200, "1000", 0)
    );

    let vtt = blocking(move || {
        call(
            a,
            "GET",
            "/file/video/Lessons/lesson.vtt",
            STUDENT,
            &[],
            None,
        )
    })
    .await;
    assert_eq!(
        vtt.header("content-type").unwrap(),
        "text/vtt; charset=utf-8"
    );

    let spaced = blocking(move || {
        call(
            a,
            "GET",
            "/file/video/Lessons/Science/cells.mp4",
            STUDENT,
            &[],
            None,
        )
    })
    .await;
    assert_eq!(
        (spaced.status, spaced.body.as_slice()),
        (200, &b"mp4 bytes"[..])
    );

    let avi =
        blocking(move || call(a, "GET", "/file/video/Lessons/old.avi", STUDENT, &[], None)).await;
    assert_eq!(avi.status, 415);

    for bad in [
        "/file/video/../outside.mp4",
        "/file/video/Lessons/%2e%2e/%2e%2e/%2e%2e/outside.mp4",
        "/file/video/%2Fetc%2Fpasswd",
        "/file/video/Lessons/link.mp4",
        "/file/video/Lessons/.hidden.mp4",
        "/file/other/x.mp4",
        "/file/video/Lessons/notes.txt",
    ] {
        let r = blocking(move || call(a, "GET", bad, STUDENT, &[], None)).await;
        assert!(
            r.status == 404 || r.status == 415,
            "{bad} gave {}",
            r.status
        );
        assert_ne!(r.body, b"secret");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn each_person_carries_on_from_their_own_place() {
    let d = library();
    let a = start(d.path()).await;
    let put = |who, body: &'static str, extra: &'static [(&'static str, &'static str)]| {
        blocking(move || call(a, "PUT", "/api/place", who, extra, Some(body)))
    };
    // only from this app's own page
    assert_eq!(
        put(
            STUDENT,
            r#"{"id":"video/Lessons/lesson.webm","seconds":42.25}"#,
            &[]
        )
        .await
        .status,
        403
    );
    assert_eq!(
        put(
            STUDENT,
            r#"{"id":"video/Lessons/lesson.webm","seconds":42.25}"#,
            &[("Origin", "http://evil.example")]
        )
        .await
        .status,
        403
    );
    assert_eq!(
        put(
            STUDENT,
            r#"{"id":"video/Lessons/lesson.webm","seconds":42.25}"#,
            SAME
        )
        .await
        .status,
        200
    );
    assert_eq!(
        put(STUDENT, r#"{"id":"video/../x","seconds":42}"#, SAME)
            .await
            .status,
        400
    );
    assert_eq!(
        put(
            STUDENT,
            r#"{"id":"video/Lessons/lesson.webm","seconds":-1}"#,
            SAME
        )
        .await
        .status,
        400
    );

    let place = |who| async move {
        let v = blocking(move || call(a, "GET", "/api/library", who, &[], None))
            .await
            .json();
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == "video/Lessons/lesson.webm")
            .unwrap()["place"]
            .clone()
    };
    assert_eq!(place(STUDENT).await, 42.3);
    assert!(place(OTHER).await.is_null(), "a place is the person's own");

    // kept when the app starts again
    let b = start(d.path()).await;
    let v = blocking(move || call(b, "GET", "/api/library", STUDENT, &[], None))
        .await
        .json();
    assert_eq!(v["items"][1]["place"], 42.3);

    // finished: nothing to carry on from
    put(
        STUDENT,
        r#"{"id":"video/Lessons/lesson.webm","seconds":990,"finished":true}"#,
        SAME,
    )
    .await;
    assert!(place(STUDENT).await.is_null());
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_curator_over_a_secure_session_hides_a_file() {
    let d = library();
    let a = start(d.path()).await;
    let hide = r#"{"id":"video/Lessons/lesson.webm","hidden":true}"#;
    assert_eq!(
        blocking(move || call(a, "PUT", "/api/hidden", STUDENT, SAME, Some(hide)))
            .await
            .status,
        403
    );
    // media.curate over plain HTTP is not enough
    let plain = ("p-teacher", "media.watch,media.curate", false);
    assert_eq!(
        blocking(move || call(a, "PUT", "/api/hidden", plain, SAME, Some(hide)))
            .await
            .status,
        403
    );
    assert_eq!(
        blocking(move || call(a, "PUT", "/api/hidden", CURATOR, SAME, Some(hide)))
            .await
            .status,
        200
    );

    let ids = |who| async move {
        let v = blocking(move || call(a, "GET", "/api/library", who, &[], None))
            .await
            .json();
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| {
                (
                    i["id"].as_str().unwrap().to_string(),
                    i["hidden"].as_bool().unwrap(),
                )
            })
            .collect::<Vec<_>>()
    };
    assert!(!ids(STUDENT)
        .await
        .iter()
        .any(|(i, _)| i == "video/Lessons/lesson.webm"));
    assert!(ids(CURATOR)
        .await
        .contains(&("video/Lessons/lesson.webm".to_string(), true)));
    assert_eq!(
        blocking(move || call(
            a,
            "GET",
            "/file/video/Lessons/lesson.webm",
            STUDENT,
            &[],
            None
        ))
        .await
        .status,
        404
    );
    assert_eq!(
        blocking(move || call(
            a,
            "GET",
            "/file/video/Lessons/lesson.vtt",
            STUDENT,
            &[],
            None
        ))
        .await
        .status,
        404
    );
    assert_eq!(
        blocking(move || call(
            a,
            "GET",
            "/file/video/Lessons/lesson.webm",
            CURATOR,
            &[],
            None
        ))
        .await
        .status,
        200
    );
    // the file on the drive is untouched
    assert_eq!(
        std::fs::read(d.path().join("media/video/Lessons/lesson.webm"))
            .unwrap()
            .len(),
        1000
    );

    let show = r#"{"id":"video/Lessons/lesson.webm","hidden":false}"#;
    assert_eq!(
        blocking(move || call(a, "PUT", "/api/hidden", CURATOR, SAME, Some(show)))
            .await
            .status,
        200
    );
    assert_eq!(
        blocking(move || call(
            a,
            "GET",
            "/file/video/Lessons/lesson.webm",
            STUDENT,
            &[],
            None
        ))
        .await
        .status,
        200
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_health_check_answers() {
    let d = library();
    let a = start(d.path()).await;
    assert!(deltos_media::check(&a.to_string()).await);
    assert!(!deltos_media::check("127.0.0.1:1").await);
}
