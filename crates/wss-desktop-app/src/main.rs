//! Wax Service Shell for the desktop: the window.
//!
//! Everything it does is in `wss-desktop`; this file only connects the
//! window to it:
//!
//! * one command, `call`, that hands the page's request to
//!   [`Studio::call`] (the development server in `wss-desktop/examples`
//!   forwards the very same calls over HTTP);
//! * `pick`, the computer's own file and folder dialogs, so the page never
//!   touches a path it was not given;
//! * the `deltpack:` scheme for previews, answered by the embedded reader
//!   through deltlib's pack zone, the same code a DeltOS box runs.
//!
//! Previews run in a sandboxed frame from another scheme, so they cannot
//! call any of these commands (Tauri gives commands to the window's own
//! origin only, and the capability file names no other).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::Arc;

use serde_json::Value;
use tauri::{Manager, State};
use tauri_plugin_dialog::DialogExt;
use wss_desktop::Studio;

#[tauri::command]
async fn call(studio: State<'_, Arc<Studio>>, cmd: String, args: Value) -> Result<Value, String> {
    studio.call(&cmd, args).await
}

/// Ask for a source: `zim`, `epub`, `pdf` (a file) or `folder`; or `save`:
/// where to save a pack, `name` filled in (the Save dialog, where a name can
/// be typed; a folder picker refuses a typed name that is not a folder).
#[tauri::command]
async fn pick(app: tauri::AppHandle, kind: String, name: Option<String>) -> Option<String> {
    let d = app.dialog().file();
    let chosen = match kind.as_str() {
        "folder" => d.blocking_pick_folder(),
        "save" => d
            .set_title("Save the pack for a box")
            .set_file_name(name.unwrap_or_else(|| "pack.wax".into()))
            .add_filter("DeltOS packs", &["wax"])
            .blocking_save_file(),
        "zim" => d.add_filter("ZIM files", &["zim"]).blocking_pick_file(),
        "epub" => d.add_filter("EPUB books", &["epub"]).blocking_pick_file(),
        "pdf" => d.add_filter("PDF documents", &["pdf"]).blocking_pick_file(),
        "key" => d.add_filter("Signing keys", &["key"]).blocking_pick_file(),
        _ => None,
    };
    chosen.and_then(|p| p.into_path().ok()).map(|p| p.display().to_string())
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            let studio = Studio::open(dir).map_err(|x| Box::<dyn std::error::Error>::from(format!("{x:#}")))?;
            app.manage(Arc::new(studio));
            Ok(())
        })
        .register_asynchronous_uri_scheme_protocol(wss_desktop::PREVIEW_SCHEME, |ctx, request, responder| {
            let app = ctx.app_handle().clone();
            tauri::async_runtime::spawn(async move {
                let studio = Arc::clone(app.state::<Arc<Studio>>().inner());
                let host = request.uri().host().unwrap_or_default().to_string();
                let path = request.uri().path().to_string();
                let served = studio.serve_preview(&host, request.method(), &path, request.headers()).await;
                let mut b = tauri::http::Response::builder().status(served.status);
                for (k, v) in served.headers {
                    b = b.header(k, v);
                }
                let resp = b.body(served.body).unwrap_or_else(|_| {
                    tauri::http::Response::builder().status(500).body(Vec::new()).expect("a bare response")
                });
                responder.respond(resp);
            });
        })
        .invoke_handler(tauri::generate_handler![call, pick])
        .run(tauri::generate_context!())
        .expect("Wax Service Shell could not start");
}
