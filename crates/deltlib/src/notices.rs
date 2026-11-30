//! The licences of the software in DeltOS (docs/webos.md, stage 25):
//! `GET /api/v1/notices`, shown in About.
//!
//! `notices.json` is written by `system/make-notices.py` from Cargo.lock: for
//! every outside crate in a program the box runs, its name, version, licence
//! and the licence and notice files it carries, word for word, identical files
//! once. It is built into `deltd` like the WebOS's own files, and a test
//! (`tests/notices.rs`) fails when Cargo.lock has moved on without it.
//!
//! Nothing in it depends on the box or on who asks, so it needs no sign-in,
//! and it is gzipped once, the first time it is asked for (about 500 KB plain,
//! under 50 KB gzipped; only About's licences section loads it).

use std::sync::OnceLock;

use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Method, Response, StatusCode};
use sha2::{Digest, Sha256};

pub const NOTICES: &[u8] = include_bytes!("../notices.json");

struct Built {
    gz: Vec<u8>,
    etag: String,
}

fn built() -> &'static Built {
    static B: OnceLock<Built> = OnceLock::new();
    B.get_or_init(|| Built {
        gz: crate::webos::gzip(NOTICES),
        etag: format!("\"{}\"", &crate::webos::hex(&Sha256::digest(NOTICES))[..32]),
    })
}

pub fn serve(method: &Method, headers: &HeaderMap) -> Response<Body> {
    let mut r = Response::builder();
    let h = r.headers_mut().unwrap();
    crate::api::api_headers(h);
    if method != Method::GET && method != Method::HEAD {
        h.insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
        return r.status(StatusCode::METHOD_NOT_ALLOWED).body(Body::empty()).unwrap();
    }
    let b = built();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    // the same for everyone until deltd is updated: revalidated, never stale
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    h.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    h.insert(header::ETAG, HeaderValue::from_str(&b.etag).unwrap());
    if let Some(inm) = headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()) {
        if crate::packzone::etag_matches(inm, &b.etag) {
            return r.status(StatusCode::NOT_MODIFIED).body(Body::empty()).unwrap();
        }
    }
    let body = if crate::webos::accepts_gzip(headers) {
        h.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        b.gz.clone()
    } else {
        NOTICES.to_vec()
    };
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(body.len()));
    if *method == Method::HEAD {
        return r.status(StatusCode::OK).body(Body::empty()).unwrap();
    }
    r.status(StatusCode::OK).body(Body::from(body)).unwrap()
}
