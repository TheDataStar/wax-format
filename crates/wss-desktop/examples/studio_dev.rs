//! The converter's window in an ordinary browser, for development,
//! screenshots and browser tests. Not part of the app.
//!
//! ```text
//! cargo run -p wss-desktop --example studio_dev -- <data-folder> [port]
//! ```
//!
//! Serves `ui/` at `http://127.0.0.1:<port>/`, answers the window's calls at
//! `POST /call/<command>` through the very same [`Studio::call`] the desktop
//! window uses, and serves pack previews at
//! `http://pack-<i>-g<g>.localhost:<port>/` (browsers send `*.localhost` to
//! this computer) through the same pack zone as the window's `deltpack:`
//! scheme. File pickers answer with `$WSS_DEV_PICK_<KIND>` (ZIM, EPUB, PDF,
//! FOLDER, KEY), since a browser page cannot open the computer's own dialog.
//!
//! Listens on 127.0.0.1 only.

use axum::body::Body;
use axum::extract::{Path as AxPath, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, Request, Response, StatusCode};
use axum::routing::post;
use axum::Router;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;
use wss_desktop::Studio;

#[derive(Clone)]
struct App {
    studio: Arc<Studio>,
    ui: PathBuf,
    port: u16,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let data = PathBuf::from(args.next().unwrap_or_else(|| "wss-dev-data".into()));
    let port: u16 = args.next().and_then(|p| p.parse().ok()).unwrap_or(8765);
    let studio = Arc::new(Studio::open(&data)?);
    studio.set_preview_base(Some(format!("http://{{host}}:{port}")));
    let app = App { studio, ui: PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui"), port };
    let router = Router::new()
        .route("/call/:cmd", post(call))
        .route("/pick/:kind", post(pick))
        .fallback(fallback)
        .with_state(app);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    eprintln!("Wax Service Shell (development): http://127.0.0.1:{port}/  data: {}", data.display());
    axum::serve(listener, router).await?;
    Ok(())
}

async fn call(State(app): State<App>, AxPath(cmd): AxPath<String>, body: axum::body::Bytes) -> Response<Body> {
    let args: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let (status, v) = match app.studio.call(&cmd, args).await {
        Ok(v) => (StatusCode::OK, v),
        Err(e) => (StatusCode::BAD_REQUEST, serde_json::json!({ "error": e })),
    };
    json(status, &v)
}

/// What the file picker "chooses": `WSS_DEV_PICK_<KIND>`, or each of its
/// `|`-separated paths in turn (the last one again after that). `save` with
/// no `WSS_DEV_PICK_SAVE` is the suggested name in `WSS_DEV_PICK_FOLDER`.
async fn pick(AxPath(kind): AxPath<String>, Query(q): Query<std::collections::HashMap<String, String>>) -> Response<Body> {
    if kind == "save" && std::env::var("WSS_DEV_PICK_SAVE").is_err() {
        let v = std::env::var("WSS_DEV_PICK_FOLDER").ok().zip(q.get("name")).map(|(d, n)| PathBuf::from(d).join(n).display().to_string());
        return json(StatusCode::OK, &serde_json::json!(v));
    }
    static TURN: std::sync::Mutex<Vec<(String, usize)>> = std::sync::Mutex::new(Vec::new());
    let v = std::env::var(format!("WSS_DEV_PICK_{}", kind.to_ascii_uppercase())).ok().map(|all| {
        let list: Vec<&str> = all.split('|').collect();
        let mut turns = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let n = match turns.iter_mut().find(|(k, _)| *k == kind) {
            Some((_, n)) => {
                *n += 1;
                *n
            }
            None => {
                turns.push((kind.clone(), 0));
                0
            }
        };
        list[n.min(list.len() - 1)].to_string()
    });
    json(StatusCode::OK, &serde_json::json!(v))
}

fn json(status: StatusCode, v: &Value) -> Response<Body> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(v.to_string()))
        .expect("a response")
}

async fn fallback(State(app): State<App>, req: Request<Body>) -> Response<Body> {
    let host = req.headers().get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("").to_string();
    let host = host.rsplit_once(':').map(|(h, _)| h.to_string()).unwrap_or(host);
    if host.starts_with("pack-") {
        return preview(&app, &host, req.method().clone(), req.uri().path(), req.headers()).await;
    }
    if req.method() != Method::GET {
        return Response::builder().status(405).body(Body::empty()).expect("a response");
    }
    let path = req.uri().path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    if path.split('/').any(|s| s == ".." || s.is_empty()) {
        return Response::builder().status(404).body(Body::empty()).expect("a response");
    }
    match std::fs::read(app.ui.join(path)) {
        Ok(b) => {
            let ctype = match path.rsplit('.').next() {
                Some("html") => "text/html; charset=utf-8",
                Some("css") => "text/css",
                Some("js") => "text/javascript",
                Some("svg") => "image/svg+xml",
                Some("png") => "image/png",
                _ => "application/octet-stream",
            };
            Response::builder()
                .header(header::CONTENT_TYPE, ctype)
                .header(header::CACHE_CONTROL, "no-store")
                .body(Body::from(b))
                .expect("a response")
        }
        Err(_) => Response::builder().status(404).body(Body::empty()).expect("a response"),
    }
}

/// A preview request: the reader's pack zone, framed by this page's origin.
async fn preview(app: &App, host: &str, method: Method, path: &str, headers: &HeaderMap) -> Response<Body> {
    let served = app.studio.serve_preview(host, &method, path, headers).await;
    let mut b = Response::builder().status(served.status);
    for (k, v) in served.headers {
        if k.eq_ignore_ascii_case("content-security-policy") {
            let csp = String::from_utf8_lossy(&v);
            let kept: Vec<&str> = csp.split(';').map(str::trim).filter(|d| !d.starts_with("frame-ancestors")).collect();
            let port = app.port;
            let csp = format!("{}; frame-ancestors http://127.0.0.1:{port} http://localhost:{port}", kept.join("; "));
            if let Ok(v) = HeaderValue::from_str(&csp) {
                b = b.header(k, v);
            }
            continue;
        }
        b = b.header(k, v);
    }
    b.body(Body::from(served.body)).expect("a response")
}
