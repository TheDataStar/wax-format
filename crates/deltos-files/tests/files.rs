//! Files on a real socket, as `deltd` reaches it.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};

use deltos_files::store::Store;

struct Resp {
    status: u16,
    head: String,
    body: Vec<u8>,
}

impl Resp {
    fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).unwrap_or(serde_json::Value::Null)
    }
    fn header(&self, k: &str) -> Option<String> {
        self.head.lines().find_map(|l| {
            let (a, b) = l.split_once(':')?;
            a.eq_ignore_ascii_case(k).then(|| b.trim().to_string())
        })
    }
}

/// (profile, name, permissions, secure)
type Who = (&'static str, &'static str, &'static str, bool);
const ANA: Who = ("p-ana", "Ana%20M", "files.use", false);
const BEN: Who = ("p-ben", "Ben", "files.use", false);
const GUEST: Who = ("p-guest", "Guest", "", false);
const ADMIN: Who = ("p-admin", "Admin", "files.use,files.manage", true);
const ADMIN_PLAIN: Who = ("p-admin", "Admin", "files.use,files.manage", false);
const SAME: Option<&str> = Some("http://files.deltos.lan");

struct Call<'a> {
    method: &'a str,
    path: &'a str,
    who: Who,
    body: Option<(&'a str, &'a [u8])>,
    origin: Option<&'a str>,
    extra: &'a str,
}

fn send(addr: SocketAddr, c: Call) -> Resp {
    let mut s = TcpStream::connect(addr).unwrap();
    let mut req = format!(
        "{} {} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nX-DeltOS-Profile: {}\r\nX-DeltOS-Name: {}\r\nX-DeltOS-Permissions: {}\r\nX-DeltOS-Secure: {}\r\nX-Forwarded-Proto: http\r\nX-Forwarded-Host: files.deltos.lan\r\n{}",
        c.method, c.path, c.who.0, c.who.1, c.who.2, if c.who.3 { "1" } else { "0" }, c.extra
    );
    if let Some(o) = c.origin {
        req.push_str(&format!("Origin: {o}\r\n"));
    }
    let mut bytes = Vec::new();
    match c.body {
        Some((ct, b)) => {
            req.push_str(&format!(
                "Content-Type: {ct}\r\nContent-Length: {}\r\n\r\n",
                b.len()
            ));
            bytes.extend_from_slice(req.as_bytes());
            bytes.extend_from_slice(b);
        }
        None => {
            if c.method != "GET" {
                req.push_str("Content-Length: 0\r\n");
            }
            req.push_str("\r\n");
            bytes.extend_from_slice(req.as_bytes());
        }
    }
    s.write_all(&bytes).unwrap();
    let mut all = Vec::new();
    s.read_to_end(&mut all).unwrap();
    let split = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8_lossy(&all[..split]).into_owned();
    Resp {
        status: head.split(' ').nth(1).unwrap().parse().unwrap(),
        head,
        body: all[split + 4..].to_vec(),
    }
}

fn get(addr: SocketAddr, path: &str, who: Who) -> Resp {
    send(
        addr,
        Call {
            method: "GET",
            path,
            who,
            body: None,
            origin: None,
            extra: "",
        },
    )
}

fn json(addr: SocketAddr, method: &str, path: &str, who: Who, v: serde_json::Value) -> Resp {
    let b = v.to_string();
    send(
        addr,
        Call {
            method,
            path,
            who,
            body: Some(("application/json", b.as_bytes())),
            origin: SAME,
            extra: "",
        },
    )
}

fn del(addr: SocketAddr, path: &str, who: Who) -> Resp {
    send(
        addr,
        Call {
            method: "DELETE",
            path,
            who,
            body: None,
            origin: SAME,
            extra: "",
        },
    )
}

fn part(addr: SocketAddr, id: &str, at: usize, who: Who, b: &[u8]) -> Resp {
    send(
        addr,
        Call {
            method: "PUT",
            path: &format!("/api/uploads/{id}?at={at}"),
            who,
            body: Some(("application/octet-stream", b)),
            origin: SAME,
            extra: "",
        },
    )
}

/// Upload in parts of 4 bytes; the new item's id.
fn upload(addr: SocketAddr, who: Who, parent: Option<i64>, name: &str, b: &[u8]) -> i64 {
    let r = json(
        addr,
        "POST",
        "/api/uploads",
        who,
        serde_json::json!({ "parent": parent, "name": name, "size": b.len() }),
    );
    assert_eq!(r.status, 201, "{}", String::from_utf8_lossy(&r.body));
    let id = r.json()["upload"]["id"].as_str().unwrap().to_string();
    for (i, c) in b.chunks(4).enumerate() {
        assert_eq!(part(addr, &id, i * 4, who, c).status, 200);
    }
    let r = json(
        addr,
        "POST",
        &format!("/api/uploads/{id}/done"),
        who,
        serde_json::json!({}),
    );
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    r.json()["id"].as_i64().unwrap()
}

async fn start() -> (tempfile::TempDir, SocketAddr) {
    let d = tempfile::tempdir().unwrap();
    let s = Store::open_with(d.path(), Box::new(|_| (100 << 30, 50 << 30))).unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(deltos_files::serve_on(deltos_files::Files::new(s), l));
    (d, addr)
}

#[tokio::test(flavor = "multi_thread")]
async fn files_end_to_end() {
    let (_d, a) = start().await;
    tokio::task::spawn_blocking(move || {
        // the page carries its policy; nobody without files.use gets in
        let r = get(a, "/", GUEST);
        assert_eq!(r.status, 200);
        assert!(r
            .header("content-security-policy")
            .unwrap()
            .contains("script-src 'self'"));
        assert_eq!(get(a, "/api/me", GUEST).status, 403);
        let r = get(a, "/api/me", ANA);
        assert_eq!(r.status, 200);
        assert_eq!(r.json()["name"], "Ana M");
        assert_eq!(r.json()["manage"], false);

        // a folder, a file in parts, the bytes back whole and by range
        let r = json(
            a,
            "POST",
            "/api/folders",
            ANA,
            serde_json::json!({ "parent": null, "name": "Homework" }),
        );
        assert_eq!(r.status, 201);
        let hw = r.json()["id"].as_i64().unwrap();
        let essay = upload(a, ANA, Some(hw), "essay.txt", b"Hello, Files. 0123456789");
        let r = get(a, &format!("/f/{essay}/essay.txt"), ANA);
        assert_eq!(r.status, 200);
        assert_eq!(r.body, b"Hello, Files. 0123456789");
        assert_eq!(
            r.header("content-type").unwrap(),
            "text/plain; charset=utf-8"
        );
        assert!(r
            .header("content-security-policy")
            .unwrap()
            .contains("sandbox"));
        let r = send(
            a,
            Call {
                method: "GET",
                path: &format!("/f/{essay}/x"),
                who: ANA,
                body: None,
                origin: None,
                extra: "Range: bytes=7-11\r\n",
            },
        );
        assert_eq!(r.status, 206);
        assert_eq!(r.body, b"Files");
        assert_eq!(r.header("content-range").unwrap(), "bytes 7-11/24");
        let r = get(a, &format!("/f/{essay}/x?download"), ANA);
        assert_eq!(
            r.header("content-type").unwrap(),
            "application/octet-stream"
        );
        assert!(r
            .header("content-disposition")
            .unwrap()
            .starts_with("attachment"));

        // HTML and SVG never open in place
        let page = upload(a, ANA, None, "page.html", b"<script>alert(1)</script>");
        let r = get(a, &format!("/f/{page}/page.html"), ANA);
        assert_eq!(
            r.header("content-type").unwrap(),
            "application/octet-stream"
        );
        assert!(r
            .header("content-disposition")
            .unwrap()
            .starts_with("attachment"));
        let svg = upload(a, ANA, None, "pic.svg", b"<svg/>");
        assert_eq!(
            get(a, &format!("/f/{svg}/pic.svg"), ANA)
                .header("content-type")
                .unwrap(),
            "application/octet-stream"
        );

        // someone else's files do not exist for Ben
        assert_eq!(get(a, &format!("/f/{essay}/essay.txt"), BEN).status, 404);
        assert_eq!(get(a, &format!("/api/items?folder={hw}"), BEN).status, 404);
        assert_eq!(
            json(
                a,
                "PATCH",
                &format!("/api/items/{essay}"),
                BEN,
                serde_json::json!({ "name": "mine.txt" })
            )
            .status,
            404
        );
        assert_eq!(del(a, &format!("/api/items/{essay}"), BEN).status, 404);
        let r = get(a, "/api/items", BEN);
        assert_eq!(r.json()["items"].as_array().unwrap().len(), 0);

        // a part out of order is told where to start; a part over 8 MiB is refused
        let r = json(
            a,
            "POST",
            "/api/uploads",
            ANA,
            serde_json::json!({ "parent": null, "name": "b.bin", "size": 10 }),
        );
        let up = r.json()["upload"]["id"].as_str().unwrap().to_string();
        let r = part(a, &up, 4, ANA, b"xxxx");
        assert_eq!(r.status, 409);
        assert_eq!(r.json()["received"], 0);
        assert_eq!(part(a, &up, 0, BEN, b"xxxx").status, 404);
        let big = vec![0u8; 8 * 1024 * 1024 + 1];
        assert_eq!(part(a, &up, 0, ANA, &big).status, 413);
        assert_eq!(del(a, &format!("/api/uploads/{up}"), ANA).status, 200);

        // a change from another site is refused
        let r = send(
            a,
            Call {
                method: "POST",
                path: "/api/folders",
                who: ANA,
                body: Some(("application/json", br#"{"parent":null,"name":"x"}"#)),
                origin: Some("http://evil.example"),
                extra: "",
            },
        );
        assert_eq!(r.status, 403);
        let r = send(
            a,
            Call {
                method: "POST",
                path: "/api/folders",
                who: ANA,
                body: Some(("application/json", br#"{"parent":null,"name":"x"}"#)),
                origin: None,
                extra: "",
            },
        );
        assert_eq!(r.status, 403);

        // rename, move to the top, then the Bin and back
        let r = json(
            a,
            "PATCH",
            &format!("/api/items/{essay}"),
            ANA,
            serde_json::json!({ "name": "final.txt", "parent": null }),
        );
        assert_eq!(r.status, 200);
        assert_eq!(r.json()["parent"], serde_json::Value::Null);
        assert_eq!(del(a, &format!("/api/items/{hw}"), ANA).status, 200);
        assert_eq!(
            get(a, "/api/bin", ANA).json()["items"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            json(
                a,
                "POST",
                &format!("/api/bin/{hw}/restore"),
                ANA,
                serde_json::json!({})
            )
            .status,
            200
        );

        // a link Ben can open, read-only, inside what it points to only
        let r = json(
            a,
            "POST",
            "/api/links",
            ANA,
            serde_json::json!({ "item": hw }),
        );
        assert_eq!(r.status, 201);
        let token = r.json()["token"].as_str().unwrap().to_string();
        let inner = upload(a, ANA, Some(hw), "notes.txt", b"shared notes");
        let r = get(a, &format!("/api/s/{token}"), BEN);
        assert_eq!(r.status, 200);
        assert_eq!(r.json()["from"], "Ana M");
        assert_eq!(r.json()["items"][0]["name"], "notes.txt");
        assert_eq!(
            get(a, &format!("/s/{token}/f/{inner}/notes.txt"), BEN).body,
            b"shared notes"
        );
        assert_eq!(
            get(a, &format!("/s/{token}/f/{essay}/final.txt"), BEN).status,
            404
        );
        assert_eq!(
            get(a, &format!("/s/{token}/f/{inner}/notes.txt"), GUEST).status,
            403
        );
        let lid = get(a, "/api/links", ANA).json()["links"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(del(a, &format!("/api/links/{lid}"), ANA).status, 200);
        assert_eq!(get(a, &format!("/api/s/{token}"), BEN).status, 404);

        // limits: only an admin over HTTPS sets them
        assert_eq!(get(a, "/api/admin", ANA).status, 403);
        assert_eq!(get(a, "/api/admin", ADMIN_PLAIN).status, 403);
        let r = get(a, "/api/admin", ADMIN);
        assert_eq!(r.status, 200);
        assert_eq!(r.json()["default_limit"], 1i64 << 30);
        assert!(r.json()["people"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["profile"] == "p-ana"));
        assert_eq!(
            json(
                a,
                "PUT",
                "/api/admin/people/p-ana",
                ADMIN_PLAIN,
                serde_json::json!({ "limit": 10 })
            )
            .status,
            403
        );
        assert_eq!(
            json(
                a,
                "PUT",
                "/api/admin/people/p-ana",
                ADMIN,
                serde_json::json!({ "limit": 70 })
            )
            .status,
            200
        );
        let r = json(
            a,
            "POST",
            "/api/uploads",
            ANA,
            serde_json::json!({ "parent": null, "name": "c", "size": 20 }),
        );
        assert_eq!(r.status, 507);
        assert_eq!(r.json()["error"]["code"], "over_limit");
        assert_eq!(
            json(
                a,
                "PUT",
                "/api/admin/people/p-ana",
                ADMIN,
                serde_json::json!({ "limit": null })
            )
            .status,
            200
        );
        assert_eq!(
            json(
                a,
                "POST",
                "/api/uploads",
                ANA,
                serde_json::json!({ "parent": null, "name": "c", "size": 20 })
            )
            .status,
            201
        );
        assert_eq!(
            json(
                a,
                "PUT",
                "/api/admin/default",
                ADMIN,
                serde_json::json!({ "limit": 5 })
            )
            .status,
            200
        );
        assert_eq!(get(a, "/api/me", BEN).json()["usage"]["limit"], 5);
    })
    .await
    .unwrap();
}

#[test]
fn inline_types() {
    use deltos_files::inline_type;
    assert_eq!(inline_type("a.JPG"), Some("image/jpeg"));
    assert_eq!(inline_type("a.pdf"), Some("application/pdf"));
    assert_eq!(inline_type("a.html"), None);
    assert_eq!(inline_type("a.svg"), None);
    assert_eq!(inline_type("noext"), None);
}
