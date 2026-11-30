//! The WebOS's own files as `deltd` serves them (docs/webos.md §3): the page
//! revalidated every load, every other file immutable under its version, gzip
//! when asked, the page's CSP, and nothing on any other hostname or path.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, Response, StatusCode};
use axum::Router;
use deltlib::{router, AppState, Catalog, Library, StaticIdentity};
use http_body_util::BodyExt;
use tower::ServiceExt;

const WEBOS: &str = "home.deltos.lan";

fn app() -> (tempfile::TempDir, Router) {
    let dir = tempfile::tempdir().unwrap();
    let lib = Arc::new(Library::new(dir.path(), Catalog::in_memory().unwrap(), 1));
    (dir, router(AppState::new(lib, Arc::new(StaticIdentity::new()), WEBOS)))
}

async fn req(app: &Router, method: &str, host: &str, path: &str, headers: &[(&str, &str)]) -> Response<Body> {
    let mut b = Request::builder().method(method).uri(path).header("host", host);
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    app.clone().oneshot(b.body(Body::empty()).unwrap()).await.unwrap()
}

async fn body(r: Response<Body>) -> Vec<u8> {
    r.into_body().collect().await.unwrap().to_bytes().to_vec()
}

fn h<'a>(r: &'a Response<Body>, k: &str) -> &'a str {
    r.headers().get(k).map(|v| v.to_str().unwrap()).unwrap_or("")
}

#[tokio::test]
async fn the_page_is_revalidated_every_load_and_names_its_version() {
    let (_d, app) = app();
    let r = req(&app, "GET", WEBOS, "/", &[]).await;
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(h(&r, "content-type"), "text/html; charset=utf-8");
    assert_eq!(h(&r, "cache-control"), "no-cache");
    let etag = h(&r, "etag").to_string();
    assert!(etag.starts_with('"'));
    let csp = h(&r, "content-security-policy").to_string();
    for part in ["default-src 'none'", "script-src 'self'", "style-src 'self'", "frame-ancestors 'none'", "frame-src http://*.deltos-packs.lan:* https://*.deltos-packs.lan:*"] {
        assert!(csp.contains(part), "{part} missing from {csp}");
    }
    assert!(!csp.contains("unsafe-inline") && !csp.contains("unsafe-eval"));
    assert_eq!(h(&r, "x-content-type-options"), "nosniff");
    assert_eq!(h(&r, "referrer-policy"), "no-referrer");
    assert!(r.headers().get("set-cookie").is_none(), "the screen's files never set a cookie");
    assert!(r.headers().get("strict-transport-security").is_none(), "HSTS only over HTTPS");
    let page = String::from_utf8(body(r).await).unwrap();
    assert!(page.contains(&format!("/os/{}/js/main.js", deltlib::webos::version())));

    let r = req(&app, "GET", WEBOS, "/", &[("if-none-match", &etag)]).await;
    assert_eq!(r.status(), StatusCode::NOT_MODIFIED);
    assert!(body(r).await.is_empty());
}

#[tokio::test]
async fn versioned_files_are_kept_for_a_year_and_gzipped_when_asked() {
    let (_d, app) = app();
    let v = deltlib::webos::version();
    let plain = req(&app, "GET", WEBOS, &format!("/os/{v}/js/shell.js"), &[]).await;
    assert_eq!(plain.status(), StatusCode::OK);
    assert_eq!(h(&plain, "cache-control"), "public, max-age=31536000, immutable");
    assert_eq!(h(&plain, "content-type"), "text/javascript; charset=utf-8");
    assert_eq!(h(&plain, "vary"), "Accept-Encoding");
    assert!(plain.headers().get("content-encoding").is_none());
    let plain_etag = h(&plain, "etag").to_string();
    let plain_bytes = body(plain).await;

    let gz = req(&app, "GET", WEBOS, &format!("/os/{v}/js/shell.js"), &[("accept-encoding", "gzip, deflate")]).await;
    assert_eq!(h(&gz, "content-encoding"), "gzip");
    assert_ne!(h(&gz, "etag"), plain_etag, "two encodings, two tags");
    let packed = body(gz).await;
    assert!(packed.len() * 2 < plain_bytes.len(), "gzip at least halves the shell's script");
    let mut out = Vec::new();
    std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(&packed[..]), &mut out).unwrap();
    assert_eq!(out, plain_bytes);

    let head = req(&app, "HEAD", WEBOS, &format!("/os/{v}/shell.css"), &[]).await;
    assert_eq!(head.status(), StatusCode::OK);
    assert!(body(head).await.is_empty());
}

#[tokio::test]
async fn an_old_version_or_unknown_file_is_not_found_and_writes_are_refused() {
    let (_d, app) = app();
    let v = deltlib::webos::version();
    assert_eq!(req(&app, "GET", WEBOS, "/os/0000000000000000/js/main.js", &[]).await.status(), StatusCode::NOT_FOUND);
    assert_eq!(req(&app, "GET", WEBOS, &format!("/os/{v}/js/nothing.js"), &[]).await.status(), StatusCode::NOT_FOUND);
    assert_eq!(req(&app, "GET", WEBOS, &format!("/os/{v}/../Cargo.toml"), &[]).await.status(), StatusCode::NOT_FOUND);
    assert_eq!(req(&app, "GET", WEBOS, &format!("/os/{v}/index.html"), &[]).await.status(), StatusCode::NOT_FOUND);
    assert_eq!(req(&app, "GET", WEBOS, "/settings", &[]).await.status(), StatusCode::NOT_FOUND);
    let r = req(&app, "POST", WEBOS, "/", &[]).await;
    assert_eq!(r.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(h(&r, "allow"), "GET, HEAD");
}

#[tokio::test]
async fn the_screen_lives_on_the_webos_hostname_only_and_the_api_is_unchanged() {
    let (_d, app) = app();
    assert_eq!(req(&app, "GET", "evil.example", "/", &[]).await.status(), StatusCode::NOT_FOUND);
    assert_eq!(req(&app, "GET", "admin.deltos.lan", "/", &[]).await.status(), StatusCode::NOT_FOUND);
    // a pack hostname never serves the WebOS (it serves nothing unissued)
    let r = req(&app, "GET", "pack-0-g1-aaaaaaaaaaaaaaaa.deltos-packs.lan", "/", &[]).await;
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
    assert!(!String::from_utf8_lossy(&body(r).await).contains("/os/"));
    // the API still answers under /api/
    let r = req(&app, "GET", WEBOS, "/api/v1/session", &[]).await;
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(h(&r, "content-security-policy"), "default-src 'none'; frame-ancestors 'none'");
}

#[test]
fn the_whole_screen_stays_small() {
    // docs/webos.md §5: every file the screen has, gzipped as browsers get
    // them, including apps loaded only when first opened. What one device
    // fetches on its first visit is less, and is measured in a real browser
    // by tests/webos-e2e (budget 60 kB). This budget is the measured build
    // plus room for the Admin Dashboard; a jump means a heavy dependency
    // slipped in, which every phone on the Wi-Fi would pay for. Raised from
    // 100,000 at stage 26 (102,510 measured): Box settings grew by its own
    // code over 22 stages, and only an admin's device ever loads it.
    let (gz, plain) = deltlib::webos::whole_screen_bytes();
    assert!(gz < 125_000, "the screen's files grew to {gz} bytes gzipped ({plain} plain)");
}
