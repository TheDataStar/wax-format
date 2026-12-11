//! Books against real files on a real socket.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;

use deltos_books::{Books, BOOK_CSP};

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
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|_| panic!("not JSON: {}", String::from_utf8_lossy(&self.body)))
    }
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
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
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nX-DeltOS-Profile: {}\r\nX-DeltOS-Name: Ada%20L\r\nX-DeltOS-Permissions: {}\r\nX-DeltOS-Secure: {}\r\nX-Forwarded-Proto: http\r\nX-Forwarded-Host: books.deltos.lan\r\n",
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

const STUDENT: (&str, &str, bool) = ("p-student", "books.read", false);
const OTHER: (&str, &str, bool) = ("p-other", "books.read", false);
const CURATOR: (&str, &str, bool) = ("p-teacher", "books.read,books.curate", true);
const SAME: &[(&str, &str)] = &[("Origin", "http://books.deltos.lan")];

fn write(p: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, bytes).unwrap();
}

/// A small EPUB 3 (with a navigation document) or EPUB 2 (with an NCX).
fn epub(p: &Path, title: &str, epub3: bool) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    let mut z = zip::ZipWriter::new(std::fs::File::create(p).unwrap());
    let st =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let df = zip::write::SimpleFileOptions::default();
    z.start_file("mimetype", st).unwrap();
    z.write_all(b"application/epub+zip").unwrap();
    z.start_file("META-INF/container.xml", df).unwrap();
    z.write_all(br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#).unwrap();
    let (nav_item, cover_meta, cover_props) = if epub3 {
        (
            r#"<item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>"#,
            "",
            r#" properties="cover-image""#,
        )
    } else {
        (
            r#"<item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>"#,
            r#"<meta name="cover" content="cov"/>"#,
            "",
        )
    };
    let opf = format!(
        r#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="{v}" unique-identifier="id"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>{title}</dc:title><dc:creator>Mary  Shelley</dc:creator><dc:language>en</dc:language>{cover_meta}</metadata><manifest>{nav_item}<item id="c1" href="text/ch1.xhtml" media-type="application/xhtml+xml"/><item id="c2" href="text/ch%202.xhtml" media-type="application/xhtml+xml"/><item id="css" href="style.css" media-type="text/css"/><item id="cov" href="img/cover.png" media-type="image/png"{cover_props}/><item id="js" href="evil.js" media-type="application/javascript"/></manifest><spine{toc}><itemref idref="c1"/><itemref idref="c2"/></spine></package>"#,
        v = if epub3 { "3.0" } else { "2.0" },
        toc = if epub3 { "" } else { r#" toc="ncx""# },
    );
    z.start_file("OEBPS/content.opf", df).unwrap();
    z.write_all(opf.as_bytes()).unwrap();
    if epub3 {
        z.start_file("OEBPS/nav.xhtml", df).unwrap();
        z.write_all(br#"<?xml version="1.0"?><html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><body><nav epub:type="toc"><ol><li><a href="text/ch1.xhtml">Letter I</a></li><li><a href="text/ch%202.xhtml#top">Chapter   2</a></li></ol></nav></body></html>"#).unwrap();
    } else {
        z.start_file("OEBPS/toc.ncx", df).unwrap();
        z.write_all(br#"<?xml version="1.0"?><ncx xmlns="http://www.daisy.org/z3986/2005/ncx/"><navMap><navPoint id="a"><navLabel><text>Opening</text></navLabel><content src="text/ch1.xhtml"/></navPoint></navMap></ncx>"#).unwrap();
    }
    z.start_file("OEBPS/text/ch1.xhtml", df).unwrap();
    z.write_all(br#"<?xml version="1.0"?><html xmlns="http://www.w3.org/1999/xhtml"><head><link rel="stylesheet" href="../style.css"/><script src="../evil.js"></script></head><body><p>You will rejoice to hear</p><a href="ch%202.xhtml">on</a></body></html>"#).unwrap();
    z.start_file("OEBPS/text/ch 2.xhtml", df).unwrap();
    z.write_all(br#"<?xml version="1.0"?><html xmlns="http://www.w3.org/1999/xhtml"><body><p>The second part</p></body></html>"#).unwrap();
    z.start_file("OEBPS/style.css", df).unwrap();
    z.write_all(b"p { margin: 0 }").unwrap();
    z.start_file("OEBPS/img/cover.png", df).unwrap();
    z.write_all(b"\x89PNG\r\n\x1a\nnot really").unwrap();
    z.start_file("OEBPS/evil.js", df).unwrap();
    z.write_all(b"alert(1)").unwrap();
    z.finish().unwrap();
}

/// A drive's folders as shelld binds them (`books/<folder>`), plus data.
fn library() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let b = d.path().join("root/books/Shelf");
    epub(
        &b.join("Frankenstein.epub"),
        "Frankenstein; or, The Modern Prometheus",
        true,
    );
    epub(&b.join("Old/Persuasion.epub"), "Persuasion", false);
    write(&b.join("Maths.pdf"), &(0..100u8).collect::<Vec<_>>());
    write(&b.join("Kindle book.azw3"), b"x");
    write(&b.join("Broken.epub"), b"not a zip");
    write(&b.join("notes.txt"), b"not a book");
    let a = b.join("Treasure Island");
    write(&a.join("Part 10.mp3"), b"ten");
    write(&a.join("Part 2.mp3"), b"two!");
    write(&a.join("Part 1.mp3"), b"one");
    write(&a.join("cover.jpg"), b"jpg");
    std::fs::create_dir_all(d.path().join("data")).unwrap();
    d
}

fn start(d: &Path) -> SocketAddr {
    let app = Books::new(d.join("root"), d.join("data"));
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let l = rt
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let addr = l.local_addr().unwrap();
    std::thread::spawn(move || rt.block_on(deltos_books::serve_on(app, l)));
    addr
}

fn find<'a>(items: &'a [serde_json::Value], id: &str) -> &'a serde_json::Value {
    items
        .iter()
        .find(|i| i["id"] == id)
        .unwrap_or_else(|| panic!("{id} not listed in {items:?}"))
}

#[test]
fn lists_books_audiobooks_and_what_cannot_open() {
    let d = library();
    let a = start(d.path());
    let r = call(a, "GET", "/api/library", STUDENT, &[], None);
    assert_eq!(r.status, 200);
    let v = r.json();
    let items = v["items"].as_array().unwrap();
    assert_eq!(v["you"]["name"], "Ada L");
    assert_eq!(v["folders_given"], true);

    let f = find(items, "Shelf/Frankenstein.epub");
    assert_eq!(f["kind"], "epub");
    assert_eq!(f["title"], "Frankenstein; or, The Modern Prometheus");
    assert_eq!(f["author"], "Mary Shelley");
    assert_eq!(f["language"], "en");
    assert_eq!(f["cover"], "OEBPS/img/cover.png");
    assert_eq!(f["parts"], 2);
    assert_eq!(f["folder"], "Shelf");

    let p = find(items, "Shelf/Old/Persuasion.epub");
    assert_eq!(
        p["cover"], "OEBPS/img/cover.png",
        "EPUB 2 cover from <meta name=cover>"
    );
    assert_eq!(p["folder"], "Shelf/Old");

    assert_eq!(find(items, "Shelf/Maths.pdf")["kind"], "pdf");
    let k = find(items, "Shelf/Kindle book.azw3");
    assert_eq!(k["kind"], "other");
    assert!(k["problem"].as_str().unwrap().contains("EPUB"));
    let b = find(items, "Shelf/Broken.epub");
    assert!(b["problem"].as_str().unwrap().contains("could not be read"));
    assert!(
        items.iter().all(|i| i["id"] != "Shelf/notes.txt"),
        "other files are not books"
    );

    let t = find(items, "Shelf/Treasure Island");
    assert_eq!(t["kind"], "audio");
    assert_eq!(t["parts"], 3);
    assert_eq!(t["folder"], "Shelf");

    // an audiobook's tracks in the order a person would expect
    let r = call(
        a,
        "GET",
        "/api/books/Shelf%2FTreasure%20Island",
        STUDENT,
        &[],
        None,
    );
    let names: Vec<_> = r.json()["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["title"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(names, ["Part 1", "Part 2", "Part 10"]);

    // an EPUB's parts named from its table of contents (EPUB 3 nav, EPUB 2 NCX)
    let r = call(
        a,
        "GET",
        "/api/books/Shelf%2FFrankenstein.epub",
        STUDENT,
        &[],
        None,
    );
    let parts = r.json()["parts"].clone();
    assert_eq!(parts[0]["href"], "OEBPS/text/ch1.xhtml");
    assert_eq!(parts[0]["title"], "Letter I");
    assert_eq!(parts[1]["href"], "OEBPS/text/ch 2.xhtml");
    assert_eq!(parts[1]["title"], "Chapter 2");
    let r = call(
        a,
        "GET",
        "/api/books/Shelf%2FOld%2FPersuasion.epub",
        STUDENT,
        &[],
        None,
    );
    assert_eq!(r.json()["parts"][0]["title"], "Opening");
    assert_eq!(r.json()["parts"][1]["title"], serde_json::Value::Null);
}

#[test]
fn a_book_is_read_with_nothing_of_it_running() {
    let d = library();
    let a = start(d.path());
    let id = "Shelf%2FFrankenstein.epub";
    let r = call(
        a,
        "GET",
        &format!("/read/{id}/OEBPS/text/ch1.xhtml"),
        STUDENT,
        &[],
        None,
    );
    assert_eq!(r.status, 200);
    assert!(r.text().contains("You will rejoice"));
    assert!(r
        .header("content-type")
        .unwrap()
        .starts_with("application/xhtml+xml"));
    let csp = r.header("content-security-policy").unwrap();
    assert_eq!(csp, BOOK_CSP);
    assert!(
        !csp.contains("script-src") && csp.starts_with("default-src 'none'"),
        "no script source at all"
    );
    assert_eq!(
        call(
            a,
            "GET",
            &format!("/read/{id}/OEBPS/text/ch%202.xhtml"),
            STUDENT,
            &[],
            None
        )
        .status,
        200
    );
    assert_eq!(
        call(
            a,
            "GET",
            &format!("/read/{id}/OEBPS/style.css"),
            STUDENT,
            &[],
            None
        )
        .status,
        200
    );
    assert_eq!(
        call(
            a,
            "GET",
            &format!("/read/{id}/OEBPS/img/cover.png"),
            STUDENT,
            &[],
            None
        )
        .status,
        200
    );
    // a script inside the book is never served, nor the book's own records
    assert_eq!(
        call(
            a,
            "GET",
            &format!("/read/{id}/OEBPS/evil.js"),
            STUDENT,
            &[],
            None
        )
        .status,
        404
    );
    assert_eq!(
        call(
            a,
            "GET",
            &format!("/read/{id}/META-INF/container.xml"),
            STUDENT,
            &[],
            None
        )
        .status,
        404
    );
    assert_eq!(
        call(
            a,
            "GET",
            &format!("/read/{id}/OEBPS/../OEBPS/style.css"),
            STUDENT,
            &[],
            None
        )
        .status,
        404
    );
    // only books the library lists
    assert_eq!(
        call(
            a,
            "GET",
            "/read/..%2F..%2Fdata%2Fstate.json/x.xhtml",
            STUDENT,
            &[],
            None
        )
        .status,
        404
    );
    assert_eq!(
        call(
            a,
            "GET",
            "/read/Shelf%2FMaths.pdf/x.xhtml",
            STUDENT,
            &[],
            None
        )
        .status,
        404
    );
}

#[test]
fn pdfs_tracks_and_downloads_by_range() {
    let d = library();
    let a = start(d.path());
    let r = call(
        a,
        "GET",
        "/file/Shelf%2FMaths.pdf",
        STUDENT,
        &[("Range", "bytes=10-19")],
        None,
    );
    assert_eq!(r.status, 206);
    assert_eq!(r.header("content-type").as_deref(), Some("application/pdf"));
    assert_eq!(
        r.header("content-range").as_deref(),
        Some("bytes 10-19/100")
    );
    assert_eq!(r.body, (10..20u8).collect::<Vec<_>>());
    let r = call(
        a,
        "GET",
        "/file/Shelf%2FTreasure%20Island/Part%202.mp3",
        STUDENT,
        &[],
        None,
    );
    assert_eq!(r.status, 200);
    assert_eq!(r.body, b"two!");
    assert_eq!(r.header("content-type").as_deref(), Some("audio/mpeg"));
    // a track is only a sound file in the audiobook's own folder
    assert_eq!(
        call(
            a,
            "GET",
            "/file/Shelf%2FTreasure%20Island/cover.jpg",
            STUDENT,
            &[],
            None
        )
        .status,
        404
    );
    assert_eq!(
        call(
            a,
            "GET",
            "/file/Shelf%2FTreasure%20Island/..%2FMaths.pdf",
            STUDENT,
            &[],
            None
        )
        .status,
        404
    );
    assert_eq!(
        call(
            a,
            "GET",
            "/file/Shelf%2FTreasure%20Island/.hidden.mp3",
            STUDENT,
            &[],
            None
        )
        .status,
        404
    );
    // an EPUB downloads whole, for an e-reader
    let r = call(
        a,
        "GET",
        "/file/Shelf%2FFrankenstein.epub",
        STUDENT,
        &[],
        None,
    );
    assert_eq!(r.status, 200);
    assert!(r
        .header("content-disposition")
        .unwrap()
        .starts_with("attachment;"));
    assert_eq!(&r.body[..2], b"PK");
    assert_eq!(
        call(
            a,
            "GET",
            "/file/Shelf%2FKindle%20book.azw3",
            STUDENT,
            &[],
            None
        )
        .status,
        404
    );
}

#[test]
fn each_person_keeps_their_own_place() {
    let d = library();
    let a = start(d.path());
    let body = r#"{"id":"Shelf/Frankenstein.epub","part":1,"at":0.25}"#;
    assert_eq!(
        call(a, "PUT", "/api/place", STUDENT, SAME, Some(body)).status,
        200
    );
    let body = r#"{"id":"Shelf/Treasure Island","part":2,"at":61.5}"#;
    assert_eq!(
        call(a, "PUT", "/api/place", STUDENT, SAME, Some(body)).status,
        200
    );
    // another site cannot set it, and no place outside the book
    assert_eq!(
        call(
            a,
            "PUT",
            "/api/place",
            STUDENT,
            &[("Origin", "http://evil.example")],
            Some(body)
        )
        .status,
        403
    );
    assert_eq!(
        call(
            a,
            "PUT",
            "/api/place",
            STUDENT,
            SAME,
            Some(r#"{"id":"Shelf/Frankenstein.epub","part":2,"at":0}"#)
        )
        .status,
        400
    );
    assert_eq!(
        call(
            a,
            "PUT",
            "/api/place",
            STUDENT,
            SAME,
            Some(r#"{"id":"Shelf/Maths.pdf","part":0,"at":0}"#)
        )
        .status,
        400
    );

    let v = call(a, "GET", "/api/library", STUDENT, &[], None).json();
    let items = v["items"].as_array().unwrap();
    assert_eq!(
        find(items, "Shelf/Frankenstein.epub")["place"],
        serde_json::json!({ "part": 1, "at": 0.25 })
    );
    assert_eq!(
        find(items, "Shelf/Treasure Island")["place"],
        serde_json::json!({ "part": 2, "at": 61.5 })
    );
    let v = call(a, "GET", "/api/library", OTHER, &[], None).json();
    assert!(
        find(v["items"].as_array().unwrap(), "Shelf/Frankenstein.epub")["place"].is_null(),
        "another person's place is theirs"
    );
    assert_eq!(
        call(
            a,
            "GET",
            "/api/books/Shelf%2FFrankenstein.epub",
            STUDENT,
            &[],
            None
        )
        .json()["place"]["part"],
        1
    );

    // kept across a restart, and gone once finished
    let a2 = start(d.path());
    let v = call(a2, "GET", "/api/library", STUDENT, &[], None).json();
    assert_eq!(
        find(v["items"].as_array().unwrap(), "Shelf/Frankenstein.epub")["place"]["part"],
        1
    );
    let done = r#"{"id":"Shelf/Frankenstein.epub","part":1,"at":1,"finished":true}"#;
    assert_eq!(
        call(a2, "PUT", "/api/place", STUDENT, SAME, Some(done)).status,
        200
    );
    let v = call(a2, "GET", "/api/library", STUDENT, &[], None).json();
    assert!(find(v["items"].as_array().unwrap(), "Shelf/Frankenstein.epub")["place"].is_null());
}

#[test]
fn the_curator_hides_a_book_from_everyone_else() {
    let d = library();
    let a = start(d.path());
    let hide = r#"{"id":"Shelf/Frankenstein.epub","hidden":true}"#;
    assert_eq!(
        call(a, "PUT", "/api/hidden", STUDENT, SAME, Some(hide)).status,
        403
    );
    // curate held, but not over a secure connection
    assert_eq!(
        call(
            a,
            "PUT",
            "/api/hidden",
            ("p-teacher", "books.read,books.curate", false),
            SAME,
            Some(hide)
        )
        .status,
        403
    );
    assert_eq!(
        call(a, "PUT", "/api/hidden", CURATOR, SAME, Some(hide)).status,
        200
    );

    let v = call(a, "GET", "/api/library", STUDENT, &[], None).json();
    assert!(v["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|i| i["id"] != "Shelf/Frankenstein.epub"));
    assert_eq!(
        call(
            a,
            "GET",
            "/read/Shelf%2FFrankenstein.epub/OEBPS/text/ch1.xhtml",
            STUDENT,
            &[],
            None
        )
        .status,
        404
    );
    assert_eq!(
        call(
            a,
            "GET",
            "/file/Shelf%2FFrankenstein.epub",
            STUDENT,
            &[],
            None
        )
        .status,
        404
    );
    assert_eq!(
        call(
            a,
            "GET",
            "/api/books/Shelf%2FFrankenstein.epub",
            STUDENT,
            &[],
            None
        )
        .status,
        404
    );

    let v = call(a, "GET", "/api/library", CURATOR, &[], None).json();
    assert_eq!(v["you"]["curate"], true);
    assert_eq!(
        find(v["items"].as_array().unwrap(), "Shelf/Frankenstein.epub")["hidden"],
        true
    );
    let show = r#"{"id":"Shelf/Frankenstein.epub","hidden":false}"#;
    assert_eq!(
        call(a, "PUT", "/api/hidden", CURATOR, SAME, Some(show)).status,
        200
    );
    assert_eq!(
        call(
            a,
            "GET",
            "/read/Shelf%2FFrankenstein.epub/OEBPS/text/ch1.xhtml",
            STUDENT,
            &[],
            None
        )
        .status,
        200
    );
}

#[test]
fn the_page_says_so_with_no_folders_and_carries_its_policy() {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(d.path().join("root/books")).unwrap();
    std::fs::create_dir_all(d.path().join("data")).unwrap();
    let a = start(d.path());
    let v = call(a, "GET", "/api/library", STUDENT, &[], None).json();
    assert_eq!(v["folders_given"], false);
    assert_eq!(v["items"].as_array().unwrap().len(), 0);
    let r = call(a, "GET", "/", STUDENT, &[], None);
    assert_eq!(r.status, 200);
    let csp = r.header("content-security-policy").unwrap();
    assert!(
        csp.contains("script-src 'self'")
            && csp.contains("frame-src 'self'")
            && !csp.contains("unsafe-inline")
    );
    assert!(
        r.text().contains("sandbox=\"allow-same-origin\""),
        "the reader's frame never allows scripts"
    );
    assert_eq!(call(a, "GET", "/.health", STUDENT, &[], None).status, 200);
}

#[test]
fn the_opds_catalogue_lists_what_the_person_may_read() {
    let d = library();
    let a = start(d.path());
    let r = call(a, "GET", "/opds", STUDENT, &[], None);
    assert_eq!(r.status, 200);
    assert!(r
        .header("content-type")
        .unwrap()
        .starts_with("application/atom+xml;profile=opds-catalog;kind=acquisition"));
    let t = r.text();
    assert!(
        t.contains("<title>Frankenstein; or, The Modern Prometheus</title>")
            && t.contains("<author><name>Mary Shelley</name></author>"),
        "{t}"
    );
    assert!(
        t.contains(r#"href="/opds/file/Shelf%2FFrankenstein%2Eepub" type="application/epub+zip""#),
        "{t}"
    );
    assert!(
        t.contains(r#"href="/opds/cover/Shelf%2FFrankenstein%2Eepub" type="image/png""#),
        "{t}"
    );
    assert!(t.contains(r#"type="application/pdf""#), "PDFs too");
    assert!(
        !t.contains("Treasure Island") && !t.contains("Kindle") && !t.contains("Broken"),
        "only books an e-reader opens"
    );
    // its links work
    assert_eq!(
        call(
            a,
            "GET",
            "/opds/file/Shelf%2FFrankenstein%2Eepub",
            STUDENT,
            &[],
            None
        )
        .status,
        200
    );
    let c = call(
        a,
        "GET",
        "/opds/cover/Shelf%2FFrankenstein%2Eepub",
        STUDENT,
        &[],
        None,
    );
    assert_eq!(
        (c.status, c.header("content-type").as_deref()),
        (200, Some("image/png"))
    );
    // a hidden book leaves it
    let hide = r#"{"id":"Shelf/Frankenstein.epub","hidden":true}"#;
    assert_eq!(
        call(a, "PUT", "/api/hidden", CURATOR, SAME, Some(hide)).status,
        200
    );
    assert!(!call(a, "GET", "/opds", STUDENT, &[], None)
        .text()
        .contains("Frankenstein"));
    assert_eq!(
        call(
            a,
            "GET",
            "/opds/file/Shelf%2FFrankenstein%2Eepub",
            STUDENT,
            &[],
            None
        )
        .status,
        404
    );
    // a well-formed feed
    let doc = roxmltree::Document::parse(&call(a, "GET", "/opds", STUDENT, &[], None).text())
        .unwrap()
        .root_element()
        .tag_name()
        .name()
        .to_string();
    assert_eq!(doc, "feed");
}
