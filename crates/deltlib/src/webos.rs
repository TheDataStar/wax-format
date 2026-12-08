//! The WebOS's own files (docs/webos.md §3): the DeltOS screen that every
//! device gets at `http://home.deltos.lan/`.
//!
//! The files live in `crates/deltlib/webos/` and are built into `deltd`, so
//! a box has exactly the screen its `deltd` was built with and nothing on
//! disk to drift. Plain HTTP for visitors means no service worker (contract
//! §16), so caching is ordinary HTTP caching, made exact:
//!
//! * `/` is the screen's one HTML page. It is revalidated on every load
//!   (`no-cache`, ETag), so a box update reaches every device at its next
//!   load, for the price of one `304`.
//! * Every other file is under `/os/<version>/…`, where `<version>` is a hash
//!   of all the files together. Those answers never change, so the browser
//!   keeps them for a year and never asks again (`immutable`); a new build has
//!   a new version and so new addresses. An old version answers `404`.
//! * Every text file is gzipped once, at start-up (level 9: it is paid once,
//!   not per request), and sent gzipped to any browser that takes gzip.
//!
//! No file holds anything private, so no answer depends on who is asking.

use std::collections::HashMap;
use std::io::Write;
use std::sync::OnceLock;

use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Method, Response, StatusCode};
use sha2::{Digest, Sha256};

use crate::hostname::PACK_ZONE;

/// Every file of the WebOS, by its path under `webos/`. A test checks this
/// list against the directory, so a file cannot be added and forgotten.
pub const FILES: &[(&str, &[u8])] = &[
    ("index.html", include_bytes!("../webos/index.html")),
    ("shell.css", include_bytes!("../webos/shell.css")),
    ("js/main.js", include_bytes!("../webos/js/main.js")),
    ("js/api.js", include_bytes!("../webos/js/api.js")),
    ("js/i18n.js", include_bytes!("../webos/js/i18n.js")),
    ("js/strings-en.js", include_bytes!("../webos/js/strings-en.js")),
    ("js/strings-en-admin.js", include_bytes!("../webos/js/strings-en-admin.js")),
    ("js/icons.js", include_bytes!("../webos/js/icons.js")),
    ("js/dom.js", include_bytes!("../webos/js/dom.js")),
    ("js/prefs.js", include_bytes!("../webos/js/prefs.js")),
    ("js/apps.js", include_bytes!("../webos/js/apps.js")),
    ("js/wm.js", include_bytes!("../webos/js/wm.js")),
    ("js/ask.js", include_bytes!("../webos/js/ask.js")),
    ("js/personal.js", include_bytes!("../webos/js/personal.js")),
    ("js/qr.js", include_bytes!("../webos/js/qr.js")),
    ("js/shell.js", include_bytes!("../webos/js/shell.js")),
    ("js/needs.js", include_bytes!("../webos/js/needs.js")),
    ("js/signin.js", include_bytes!("../webos/js/signin.js")),
    ("js/apps/library.js", include_bytes!("../webos/js/apps/library.js")),
    ("js/apps/reader.js", include_bytes!("../webos/js/apps/reader.js")),
    ("js/apps/search.js", include_bytes!("../webos/js/apps/search.js")),
    ("js/apps/settings.js", include_bytes!("../webos/js/apps/settings.js")),
    ("js/apps/about.js", include_bytes!("../webos/js/apps/about.js")),
    ("js/apps/saved.js", include_bytes!("../webos/js/apps/saved.js")),
    ("js/apps/classroom.js", include_bytes!("../webos/js/apps/classroom.js")),
    ("js/apps/admin.js", include_bytes!("../webos/js/apps/admin.js")),
];

/// The page's Content-Security-Policy (deltd API §3 rule 12): its own files
/// only, no inline script or style, frames only from the pack zone, framed by
/// nothing. `:*` lets a development box on another port frame its packs too.
pub fn csp() -> String {
    format!(
        "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; \
         connect-src 'self'; font-src 'self'; frame-src http://*.{PACK_ZONE}:* https://*.{PACK_ZONE}:*; \
         base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
    )
}

struct Asset {
    mime: &'static str,
    plain: Vec<u8>,
    gz: Option<Vec<u8>>,
    etag: String,
}

struct Built {
    version: String,
    assets: HashMap<&'static str, Asset>,
}

fn mime_of(path: &str) -> &'static str {
    match path.rsplit('.').next() {
        Some("html") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    }
}

pub(crate) fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub(crate) fn gzip(b: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    e.write_all(b).unwrap();
    e.finish().unwrap()
}

fn built() -> &'static Built {
    static B: OnceLock<Built> = OnceLock::new();
    B.get_or_init(|| {
        let mut h = Sha256::new();
        for (p, b) in FILES {
            h.update(p.as_bytes());
            h.update((b.len() as u64).to_le_bytes());
            h.update(b);
        }
        let version = hex(&h.finalize())[..16].to_string();
        let mut assets = HashMap::new();
        for (p, b) in FILES {
            let mime = mime_of(p);
            // the page names the versioned files; nothing else is templated
            let plain = if *p == "index.html" {
                String::from_utf8_lossy(b).replace("{{V}}", &version).into_bytes()
            } else {
                b.to_vec()
            };
            let text = mime.starts_with("text/") || mime == "image/svg+xml";
            let gz = (text && plain.len() as u64 >= crate::packzone::GZIP_MIN_BYTES).then(|| gzip(&plain));
            let etag = format!("\"{}\"", &hex(&Sha256::digest(&plain))[..32]);
            assets.insert(*p, Asset { mime, plain, gz, etag });
        }
        Built { version, assets }
    })
}

/// The version every file is served under: a hash of all of them.
pub fn version() -> &'static str {
    &built().version
}

/// The size of every file the screen has, gzipped as a browser gets them and
/// in full, including apps fetched only when first opened (docs/webos.md §5).
pub fn whole_screen_bytes() -> (usize, usize) {
    let b = built();
    b.assets.values().fold((0, 0), |(gz, plain), a| {
        (gz + a.gz.as_ref().map_or(a.plain.len(), Vec::len), plain + a.plain.len())
    })
}

pub(crate) fn accepts_gzip(h: &HeaderMap) -> bool {
    h.get_all(header::ACCEPT_ENCODING).iter().filter_map(|v| v.to_str().ok()).any(|v| {
        v.split(',').any(|t| {
            let mut it = t.split(';');
            let name = it.next().unwrap_or("").trim();
            let zero = it.any(|q| matches!(q.trim(), "q=0" | "q=0.0" | "q=0.00" | "q=0.000"));
            (name.eq_ignore_ascii_case("gzip") || name == "*") && !zero
        })
    })
}

fn base_headers(h: &mut HeaderMap) {
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_str(&csp()).unwrap());
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
}

fn bare(status: StatusCode) -> Response<Body> {
    let mut r = Response::builder().status(status);
    base_headers(r.headers_mut().unwrap());
    r.headers_mut().unwrap().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r.body(Body::empty()).unwrap()
}

/// Answer a WebOS-hostname request outside `/api/`. `None` means the path is
/// not one of the screen's, and the caller answers it (a `404`).
pub fn serve(method: &Method, path: &str, headers: &HeaderMap) -> Option<Response<Body>> {
    let b = built();
    let (key, immutable) = if path == "/" || path == "/index.html" {
        ("index.html", false)
    } else if let Some(rest) = path.strip_prefix("/os/") {
        let (v, file) = rest.split_once('/')?;
        if v != b.version || file == "index.html" {
            return Some(bare(StatusCode::NOT_FOUND));
        }
        (b.assets.get_key_value(file)?.0.to_owned(), true)
    } else {
        return None;
    };
    if method != Method::GET && method != Method::HEAD {
        let mut r = bare(StatusCode::METHOD_NOT_ALLOWED);
        r.headers_mut().insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
        return Some(r);
    }
    let a = b.assets.get(key)?;
    let gz = a.gz.as_ref().filter(|_| accepts_gzip(headers));
    let etag = if gz.is_some() { format!("{}-gz\"", a.etag.trim_end_matches('"')) } else { a.etag.clone() };

    let mut r = Response::builder();
    let h = r.headers_mut().unwrap();
    base_headers(h);
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(a.mime));
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(if immutable { "public, max-age=31536000, immutable" } else { "no-cache" }),
    );
    if a.gz.is_some() {
        h.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    }
    h.insert(header::ETAG, HeaderValue::from_str(&etag).unwrap());
    let inm = headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok());
    if inm.is_some_and(|v| v.split(',').any(|t| t.trim().trim_start_matches("W/") == etag)) {
        return Some(r.status(StatusCode::NOT_MODIFIED).body(Body::empty()).unwrap());
    }
    let body = gz.unwrap_or(&a.plain);
    if gz.is_some() {
        r.headers_mut().unwrap().insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    }
    r.headers_mut().unwrap().insert(header::CONTENT_LENGTH, HeaderValue::from(body.len()));
    let body = if *method == Method::HEAD { Body::empty() } else { Body::from(body.clone()) };
    Some(r.status(StatusCode::OK).body(body).unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_file_in_the_directory_is_listed_and_no_more() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("webos");
        let mut on_disk = Vec::new();
        let mut stack = vec![root.clone()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    stack.push(p);
                } else {
                    on_disk.push(p.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/"));
                }
            }
        }
        on_disk.sort();
        let mut listed: Vec<String> = FILES.iter().map(|(p, _)| p.to_string()).collect();
        listed.sort();
        assert_eq!(on_disk, listed);
    }

    #[test]
    fn the_page_names_only_this_version() {
        let page = String::from_utf8(built().assets["index.html"].plain.clone()).unwrap();
        assert!(!page.contains("{{V}}"));
        assert!(page.contains(&format!("/os/{}/js/main.js", version())));
    }

    #[test]
    fn no_inline_script_or_style_in_the_page() {
        // the CSP forbids both; a page that needs them would load blank
        let page = String::from_utf8_lossy(FILES[0].1).to_lowercase();
        assert!(!page.contains("<style"));
        assert!(!page.contains(" style="));
        for s in page.split("<script").skip(1) {
            let tag = s.split('>').next().unwrap();
            assert!(tag.contains("src="), "inline script in index.html");
        }
        let b = page.as_bytes();
        for i in 0..b.len().saturating_sub(3) {
            if b[i].is_ascii_whitespace() && &b[i + 1..i + 3] == b"on" {
                let name: String = page[i + 3..].chars().take_while(|c| c.is_ascii_alphabetic()).collect();
                assert!(!(name.len() > 2 && page[i + 3 + name.len()..].starts_with('=')), "inline handler on{name}");
            }
        }
    }

    #[test]
    fn gzip_is_only_offered_when_accepted() {
        let mut h = HeaderMap::new();
        assert!(!accepts_gzip(&h));
        h.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("gzip, deflate"));
        assert!(accepts_gzip(&h));
        h.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("br, gzip;q=0"));
        assert!(!accepts_gzip(&h));
    }
}
