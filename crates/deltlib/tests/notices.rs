//! The licences of the software in DeltOS (docs/webos.md, stage 25): the
//! built-in list matches Cargo.lock, so a dependency cannot be added, dropped
//! or upgraded without its licence following, and `deltd` serves it to anyone.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::process::Command;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use deltlib::{router, AppState, Catalog, Library, StaticIdentity};
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

/// The crates whose programs `system/install.sh` puts on the box; the same
/// list as `system/make-notices.py`.
const BOX: &[&str] = &["deltlib", "deltos-apps", "deltos-backup", "deltos-identity", "deltos-net", "deltos-shelld", "deltos-tls"];

/// Every outside crate a box program is built from, as (name, version, licence),
/// walked over normal dependencies on both box architectures.
fn from_cargo() -> BTreeSet<(String, String, String)> {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let mut out = BTreeSet::new();
    for plat in ["aarch64-unknown-linux-gnu", "x86_64-unknown-linux-gnu"] {
        let o = Command::new(&cargo)
            .args(["metadata", "--format-version", "1", "--locked", "--filter-platform", plat])
            .current_dir(root)
            .output()
            .expect("cargo metadata runs");
        assert!(o.status.success(), "cargo metadata for {plat}: {}", String::from_utf8_lossy(&o.stderr));
        let m: Value = serde_json::from_slice(&o.stdout).unwrap();
        let by_id: HashMap<&str, &Value> = m["packages"].as_array().unwrap().iter().map(|p| (p["id"].as_str().unwrap(), p)).collect();
        let nodes: HashMap<&str, &Value> =
            m["resolve"]["nodes"].as_array().unwrap().iter().map(|n| (n["id"].as_str().unwrap(), n)).collect();
        let members: HashSet<&str> = m["workspace_members"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
        let mut todo: Vec<&str> =
            members.iter().copied().filter(|i| BOX.contains(&by_id[i]["name"].as_str().unwrap())).collect();
        let mut seen = HashSet::new();
        while let Some(i) = todo.pop() {
            if !seen.insert(i) {
                continue;
            }
            for d in nodes[i]["deps"].as_array().unwrap() {
                if d["dep_kinds"].as_array().unwrap().iter().any(|k| k["kind"].is_null()) {
                    todo.push(d["pkg"].as_str().unwrap());
                }
            }
        }
        for i in seen.into_iter().filter(|i| !members.contains(i)) {
            let p = by_id[i];
            out.insert((
                p["name"].as_str().unwrap().to_string(),
                p["version"].as_str().unwrap().to_string(),
                p["license"].as_str().unwrap_or("").to_string(),
            ));
        }
    }
    out
}

fn built_in() -> Value {
    serde_json::from_slice(deltlib::notices::NOTICES).unwrap()
}

#[test]
fn the_list_matches_cargo_lock() {
    let n = built_in();
    let listed: BTreeSet<(String, String, String)> = n["packages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            let s = |k: &str| p[k].as_str().unwrap().to_string();
            (s("name"), s("version"), s("licence"))
        })
        .collect();
    let want = from_cargo();
    let missing: Vec<_> = want.difference(&listed).collect();
    let stale: Vec<_> = listed.difference(&want).collect();
    assert!(
        missing.is_empty() && stale.is_empty(),
        "crates/deltlib/notices.json is out of date; run system/make-notices.py\nmissing: {missing:?}\nstale: {stale:?}"
    );
}

#[test]
fn every_crate_has_its_licence_named_and_its_notices_present() {
    let n = built_in();
    let texts = n["texts"].as_array().unwrap();
    assert!(n["deltos"]["text"].as_str().unwrap().starts_with("MIT License"));
    let mut used = vec![false; texts.len()];
    for p in n["packages"].as_array().unwrap() {
        let name = p["name"].as_str().unwrap();
        assert!(!p["licence"].as_str().unwrap().is_empty(), "{name} names no licence");
        let refs = p["notices"].as_array().unwrap();
        // a crate with no file of its own is still credited, by its authors
        assert!(!refs.is_empty() || p["authors"].as_array().is_some(), "{name}");
        for r in refs {
            let i = r.as_u64().unwrap() as usize;
            assert!(i < texts.len(), "{name} refers to notice {i}");
            used[i] = true;
        }
    }
    assert!(used.iter().all(|u| *u), "a notice text no crate uses");
}

#[tokio::test]
async fn deltd_serves_the_licences_to_anyone_gzipped_and_revalidated() {
    let dir = tempfile::tempdir().unwrap();
    let lib = Arc::new(Library::new(dir.path(), Catalog::in_memory().unwrap(), 1));
    let app = router(AppState::new(lib, Arc::new(StaticIdentity::new()), "home.deltos.lan"));
    let get = |headers: Vec<(&'static str, String)>| {
        let app = app.clone();
        async move {
            let mut b = Request::builder().uri("/api/v1/notices").header("host", "home.deltos.lan");
            for (k, v) in headers {
                b = b.header(k, v);
            }
            app.oneshot(b.body(Body::empty()).unwrap()).await.unwrap()
        }
    };
    // no session: nothing in it depends on who asks
    let r = get(vec![]).await;
    assert_eq!(r.status(), StatusCode::OK);
    let etag = r.headers()["etag"].to_str().unwrap().to_string();
    assert_eq!(r.headers()["cache-control"], "no-cache");
    let plain = r.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&plain[..], deltlib::notices::NOTICES);

    let r = get(vec![("accept-encoding", "gzip".into())]).await;
    assert_eq!(r.headers()["content-encoding"], "gzip");
    let gz = r.into_body().collect().await.unwrap().to_bytes();
    assert!(gz.len() < plain.len() / 5, "{} gzipped of {}", gz.len(), plain.len());

    let r = get(vec![("if-none-match", etag)]).await;
    assert_eq!(r.status(), StatusCode::NOT_MODIFIED);
}
