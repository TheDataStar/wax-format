//! deltd API §6.7 end to end: a page, one section of it, or a reading list
//! exported as HTML or EPUB (and PDF's print-ready fallback), with every
//! pack's licence written in, through the real router against a real pack.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, Response, StatusCode};
use deltlib::personal::Store;
use deltlib::{router, AppState, Catalog, Library, Session, StaticIdentity};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;
use wax_core::model::Compression;
use wax_core::writer::{EntryMeta, WaxWriter};

const WEBOS: &str = "home.deltos.lan";
const ORIGIN: &str = "http://home.deltos.lan";
const UUID: [u8; 16] = [0x10, 0, 0, 0, 0, 0, 0x40, 0, 0x80, 0, 0, 0, 0, 0, 0, 1];
const ID: &str = "10000000-0000-4000-8000-000000000001";

fn add(sw: &mut wax_core::StreamingWriter, path: &str, title: &str, html: &str) {
    sw.add_entry(EntryMeta::new(path).mime("text/html").title(title).compression(Compression::Zstd), &mut html.as_bytes())
        .unwrap();
    sw.index_passages(path, html.as_bytes()).unwrap();
}

fn science(dir: &Path) {
    let manifest = BTreeMap::from([
        ("name".to_string(), "Science".to_string()),
        ("languages".to_string(), "en".to_string()),
        ("entry_point".to_string(), "index.html".to_string()),
        ("guest_accessible".to_string(), "true".to_string()),
        ("license".to_string(), "CC-BY-SA-4.0".to_string()),
        ("attribution".to_string(), "The Science Writers".to_string()),
        ("version".to_string(), "2026-11".to_string()),
    ]);
    let mut sw = WaxWriter::new(UUID).created_at(1_700_000_000).create(dir.join("science.wax"), &manifest).unwrap();
    add(&mut sw, "index.html", "Science", "<html><body><p>Hello.</p></body></html>");
    add(
        &mut sw,
        "Hydrogen.html",
        "Hydrogen",
        "<html><body><p>Lead of Hydrogen.</p><h2 id=\"History\">History</h2><p>Named by Lavoisier &amp; others.</p>\
         <img src=\"img/a.png\" alt=\"A picture\"><img src=\"img/b.svg\" alt=\"Vector\"><script>alert(1)</script>\
         <h2 id=\"Uses\">Uses</h2><p>Hydrogen fuels rockets.</p></body></html>",
    );
    add(&mut sw, "Helium.html", "Helium", "<html><body><p>Helium fills balloons.</p></body></html>");
    sw.add_entry(EntryMeta::new("img/a.png").mime("image/png").compression(Compression::None), &mut &[7u8; 64][..]).unwrap();
    sw.add_entry(EntryMeta::new("img/b.svg").mime("image/svg+xml").compression(Compression::None), &mut &b"<svg/>"[..])
        .unwrap();
    sw.finish().unwrap();
}

struct Box_ {
    _dir: tempfile::TempDir,
    app: axum::Router,
}

fn session(profile: &str, guest: bool) -> Session {
    Session { profile_id: profile.into(), browser_id: format!("b-{profile}"), guest, csrf: format!("csrf-{profile}"), ..Default::default() }
}

fn boot() -> Box_ {
    let dir = tempfile::tempdir().unwrap();
    let packs = dir.path().join("packs");
    std::fs::create_dir(&packs).unwrap();
    science(&packs);
    let lib = Arc::new(Library::new(&packs, Catalog::in_memory().unwrap(), 2));
    lib.refresh().unwrap();
    let mut id = StaticIdentity::new();
    id.add("alice", session("alice", false), "aaaaaaaaaaaaaaaa").unwrap();
    id.add("bob", session("bob", false), "bbbbbbbbbbbbbbbb").unwrap();
    id.add("guest", session("guest", true), "6666666666666666").unwrap();
    let store = Arc::new(Store::in_memory().unwrap());
    let app = router(AppState::new(lib, Arc::new(id), WEBOS).with_personal(Some(store)));
    Box_ { _dir: dir, app }
}

async fn bytes(r: Response<Body>) -> Vec<u8> {
    r.into_body().collect().await.unwrap().to_bytes().to_vec()
}

impl Box_ {
    async fn raw(&self, method: &str, path: &str, who: &str, b: Option<Value>) -> Response<Body> {
        let mut r = Request::builder()
            .method(method)
            .uri(path)
            .header("host", WEBOS)
            .header("cookie", format!("delt_session={who}"))
            .header("origin", ORIGIN)
            .header("x-delt-csrf", format!("csrf-{who}"));
        let req = match b {
            Some(v) => {
                r = r.header("content-type", "application/json");
                r.body(Body::from(v.to_string())).unwrap()
            }
            None => r.body(Body::empty()).unwrap(),
        };
        self.app.clone().oneshot(req).await.unwrap()
    }
    async fn call(&self, method: &str, path: &str, who: &str, b: Option<Value>) -> (StatusCode, Value) {
        let r = self.raw(method, path, who, b).await;
        let st = r.status();
        (st, serde_json::from_slice(&bytes(r).await).unwrap_or(Value::Null))
    }
    /// Start an export and wait for its job to end; the job's last state.
    async fn export(&self, who: &str, b: Value) -> Value {
        let r = self.raw("POST", "/api/v1/exports", who, Some(b)).await;
        assert_eq!(r.status(), StatusCode::ACCEPTED);
        let loc = r.headers()["location"].to_str().unwrap().to_string();
        let job = serde_json::from_slice::<Value>(&bytes(r).await).unwrap()["job"].as_str().unwrap().to_string();
        assert_eq!(loc, format!("/api/v1/jobs/{job}"));
        for _ in 0..200 {
            let (st, v) = self.call("GET", &loc, who, None).await;
            assert_eq!(st, StatusCode::OK, "{v}");
            if v["state"] != "running" {
                let (_, same) = self.call("GET", &format!("/api/v1/exports/{job}"), who, None).await;
                assert_eq!(same, v);
                return v;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("the export never finished");
    }
    async fn file(&self, who: &str, job: &Value) -> (String, String, Vec<u8>) {
        let r = self.raw("GET", &format!("/api/v1/exports/{}/file", job["id"].as_str().unwrap()), who, None).await;
        assert_eq!(r.status(), StatusCode::OK);
        let ct = r.headers()["content-type"].to_str().unwrap().to_string();
        let cd = r.headers()["content-disposition"].to_str().unwrap().to_string();
        assert_eq!(r.headers()["cache-control"], "no-store");
        (ct, cd, bytes(r).await)
    }
}

#[tokio::test]
async fn a_page_exports_as_one_html_file_with_its_licence_and_no_script() {
    let b = boot();
    let j = b.export("alice", json!({"format": "html", "pack": ID, "path": "Hydrogen.html"})).await;
    assert_eq!((j["state"].as_str(), j["format"].as_str()), (Some("done"), Some("html")), "{j}");
    // the SVG is left out (it can carry script)
    assert_eq!(j["images_left_out"], 1);
    let (ct, cd, f) = b.file("alice", &j).await;
    assert_eq!(ct, "text/html; charset=utf-8");
    assert_eq!(cd, "attachment; filename=\"Hydrogen.html\"");
    let h = String::from_utf8(f).unwrap();
    assert!(h.contains("<h1>Hydrogen</h1>") && h.contains("Named by Lavoisier &amp; others.") && h.contains("Hydrogen fuels rockets."));
    assert!(h.contains("data:image/png;base64,BwcH"), "the image is carried inside the file");
    assert!(!h.contains("<script") && !h.contains("alert(1)") && !h.contains("svg"));
    assert!(h.contains("Licence: CC-BY-SA-4.0") && h.contains("Attribution: The Science Writers") && h.contains("edition 2026-11"));
    assert!(h.contains("<html lang=\"en\">"));
}

#[tokio::test]
async fn one_section_exports_alone() {
    let b = boot();
    let (_, outline) = b.call("GET", &format!("/api/v1/packs/{ID}/outline?path=Hydrogen.html"), "alice", None).await;
    let uses = outline["sections"].as_array().unwrap().iter().find(|s| s["heading"] == "Uses").unwrap()["ordinal"].clone();
    let j = b.export("alice", json!({"format": "html", "pack": ID, "path": "Hydrogen.html", "section": uses})).await;
    let h = String::from_utf8(b.file("alice", &j).await.2).unwrap();
    assert!(h.contains("Hydrogen fuels rockets.") && !h.contains("Lavoisier"));
    assert!(h.contains("<title>Hydrogen — Uses</title>"));
    let (st, v) = b.call("POST", "/api/v1/exports", "alice", Some(json!({"format": "html", "pack": ID, "path": "Hydrogen.html", "section": 99}))).await;
    assert_eq!((st, v["code"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid_request")));
}

#[tokio::test]
async fn a_list_exports_as_an_epub_book() {
    let b = boot();
    let items = json!([{"pack": ID, "path": "Helium.html"}, {"pack": ID, "path": "Hydrogen.html"}]);
    let (st, l) = b.call("POST", "/api/v1/me/lists", "alice", Some(json!({"name": "Week 1", "items": items}))).await;
    assert_eq!(st, StatusCode::CREATED, "{l}");
    let j = b.export("alice", json!({"format": "epub", "list_id": l["id"]})).await;
    assert_eq!(j["state"], "done", "{j}");
    let (ct, cd, f) = b.file("alice", &j).await;
    assert_eq!(ct, "application/epub+zip");
    assert_eq!(cd, "attachment; filename=\"Week-1.epub\"");
    // the EPUB rule: "mimetype" first, stored, nothing else in it
    assert_eq!(&f[30..38], b"mimetype");
    assert_eq!(u16::from_le_bytes([f[8], f[9]]), 0, "mimetype is stored, not compressed");
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(f)).unwrap();
    let read = |z: &mut zip::ZipArchive<std::io::Cursor<Vec<u8>>>, n: &str| {
        let mut s = String::new();
        z.by_name(n).unwrap().read_to_string(&mut s).unwrap();
        s
    };
    assert_eq!(read(&mut z, "mimetype"), "application/epub+zip");
    let opf = read(&mut z, "OEBPS/content.opf");
    assert!(opf.contains("<dc:title>Week 1</dc:title>") && opf.contains("<dc:language>en</dc:language>"));
    assert!(opf.contains("<dc:rights>Science: CC-BY-SA-4.0 (The Science Writers)</dc:rights>"), "{opf}");
    assert!(opf.contains("media-type=\"image/png\"") && opf.contains("properties=\"nav\""));
    assert!(read(&mut z, "OEBPS/c0.xhtml").contains("Helium fills balloons."));
    let c1 = read(&mut z, "OEBPS/c1.xhtml");
    assert!(c1.contains("<img src=\"img/0.png\" alt=\"A picture\" />") && !c1.contains("<script"));
    assert!(read(&mut z, "OEBPS/nav.xhtml").contains("<a href=\"c1.xhtml\">Hydrogen</a>"));
    assert!(read(&mut z, "OEBPS/credits.xhtml").contains("Licence: CC-BY-SA-4.0<br />"));
    // another person's list is not found
    assert_eq!(b.call("POST", "/api/v1/exports", "bob", Some(json!({"format": "epub", "list_id": l["id"]}))).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn pdf_answers_a_print_ready_page_and_says_so() {
    let b = boot();
    let j = b.export("alice", json!({"format": "pdf", "pack": ID, "path": "Helium.html"})).await;
    assert_eq!((j["format"].as_str(), j["requested"].as_str()), (Some("html"), Some("pdf")));
    assert!(j["note"].as_str().unwrap().contains("print-ready"));
    let h = String::from_utf8(b.file("alice", &j).await.2).unwrap();
    assert!(h.contains("@media print") && h.contains("save it as PDF"));
}

#[tokio::test]
async fn exports_are_one_persons_own_and_not_for_guest() {
    let b = boot();
    let (st, v) = b.call("POST", "/api/v1/exports", "guest", Some(json!({"format": "html", "pack": ID, "path": "Helium.html"}))).await;
    assert_eq!((st, v["code"].as_str()), (StatusCode::FORBIDDEN, Some("guest_not_allowed")));
    let (st, _) = b.call("POST", "/api/v1/exports", "alice", Some(json!({"format": "docx", "pack": ID, "path": "Helium.html"}))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let j = b.export("alice", json!({"format": "html", "pack": ID, "path": "Helium.html"})).await;
    let id = j["id"].as_str().unwrap();
    for p in [format!("/api/v1/exports/{id}"), format!("/api/v1/exports/{id}/file"), format!("/api/v1/jobs/{id}")] {
        let (st, v) = b.call("GET", &p, "bob", None).await;
        assert_eq!((st, v["code"].as_str()), (StatusCode::NOT_FOUND, Some("job_not_found")), "{p}");
    }
    // writes are checked like every other: no anti-forgery token, refused
    let r = Request::builder()
        .method("POST")
        .uri("/api/v1/exports")
        .header("host", WEBOS)
        .header("cookie", "delt_session=alice")
        .header("origin", ORIGIN)
        .header("content-type", "application/json")
        .body(Body::from(json!({"format": "html", "pack": ID, "path": "Helium.html"}).to_string()))
        .unwrap();
    assert_eq!(b.app.clone().oneshot(r).await.unwrap().status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn only_the_newest_few_files_are_kept_per_person() {
    let b = boot();
    let mut ids = vec![];
    for _ in 0..deltlib::export::KEEP_PER_PERSON + 1 {
        ids.push(b.export("alice", json!({"format": "html", "pack": ID, "path": "Helium.html"})).await["id"].as_str().unwrap().to_string());
    }
    assert_eq!(b.call("GET", &format!("/api/v1/exports/{}", ids[0]), "alice", None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(b.call("GET", &format!("/api/v1/exports/{}", ids[1]), "alice", None).await.0, StatusCode::OK);
}
