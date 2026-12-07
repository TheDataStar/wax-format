//! The converter's core, end to end: a website project from set-up to a pack
//! the preview serves, through the same calls the window makes.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::time::Duration;
use wss_desktop::Studio;

/// Serve `site` on a local port; `slow` adds a pause per request so a test
/// can stop a build halfway.
fn serve(site: Vec<(&'static str, &'static str, Vec<u8>)>, slow: Duration) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            let mut line = String::new();
            let mut r = BufReader::new(s.try_clone().unwrap());
            if r.read_line(&mut line).is_err() {
                continue;
            }
            loop {
                let mut h = String::new();
                if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" || h == "\n" {
                    break;
                }
            }
            std::thread::sleep(slow);
            let target = line.split_whitespace().nth(1).unwrap_or("/").to_string();
            let resp = match site.iter().find(|(p, _, _)| *p == target) {
                Some((_, ctype, body)) => {
                    let mut v = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .into_bytes();
                    v.extend_from_slice(body);
                    v
                }
                None => b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            };
            let _ = s.write_all(&resp);
        }
    });
    format!("http://{addr}")
}

fn garden(slow: Duration) -> String {
    let mut site = vec![
        ("/robots.txt", "text/plain", b"User-agent: *\nDisallow: /garden/private/\n".to_vec()),
        ("/garden/", "text/html", br#"<html lang="en"><head><title>Garden Guide</title></head><body><h1>Garden Guide</h1><p>Growing vegetables at school.</p><a href="beans.html">Beans</a> <a href="tomatoes.html">Tomatoes</a> <a href="private/x.html">x</a> <a href="gone.html">gone</a> <a href="https://elsewhere.example/">e</a></body></html>"#.to_vec()),
        ("/garden/beans.html", "text/html", b"<html><head><title>Beans</title></head><body><h2>Planting</h2><p>Beans climb poles in summer.</p></body></html>".to_vec()),
        ("/garden/tomatoes.html", "text/html", b"<html><head><title>Tomatoes</title></head><body><p>Tomatoes need sun.</p></body></html>".to_vec()),
    ];
    if !slow.is_zero() {
        for i in 0..20 {
            let path: &'static str = Box::leak(format!("/garden/p{i}.html").into_boxed_str());
            site.push((path, "text/html", format!("<p>page {i}</p>").into_bytes()));
        }
        let links: String = (0..20).map(|i| format!(r#"<a href="p{i}.html">{i}</a>"#)).collect();
        site[1].2 = format!("<html><head><title>Garden Guide</title></head><body>{links}</body></html>").into_bytes();
    }
    serve(site, slow)
}

fn recipe() -> Value {
    json!({
        "pack": {
            "category": "education", "arch": "any",
            "min_ram_bytes": 67108864, "min_storage_bytes": 67108864,
            "version": "2026.12.1", "license": "CC-BY-4.0", "attribution": "Garden Club"
        },
        "crawl": { "delay_ms": 0, "max_pages": 100, "max_depth": 8, "exclude": [], "timeout_secs": 10 }
    })
}

async fn call(s: &Arc<Studio>, cmd: &str, args: Value) -> Value {
    s.call(cmd, args).await.unwrap_or_else(|e| panic!("{cmd}: {e}"))
}

async fn wait(s: &Arc<Studio>, project: &str) -> Value {
    for _ in 0..600 {
        let j = call(s, "job", json!({ "project": project })).await;
        if j["status"] != "running" {
            return j;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the build never finished");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_website_goes_from_address_to_a_pack_the_preview_serves() {
    let base = garden(Duration::ZERO);
    let d = tempfile::tempdir().unwrap();
    let s = Arc::new(Studio::open(d.path()).unwrap());

    // the site check, before anything is made
    let probe = call(&s, "check_site", json!({ "url": format!("{base}/garden/") })).await;
    assert_eq!(probe["title"], "Garden Guide");
    assert_eq!(probe["path_prefix"], "/garden/");
    assert_eq!(probe["links_in_scope"], 3);

    // a recipe missing a required fact is refused with the reason
    let mut bad = recipe();
    bad["pack"].as_object_mut().unwrap().remove("category");
    let e = s.call("create_project", json!({ "name": "Garden", "source": format!("{base}/garden/"), "recipe": bad })).await.unwrap_err();
    assert!(e.contains("category is required"), "{e}");

    let p = call(&s, "create_project", json!({ "name": "Garden Guide", "source": format!("{base}/garden/"), "recipe": recipe() })).await;
    let id = p["id"].as_str().unwrap().to_string();
    assert_eq!(p["kind"], "website");
    assert_eq!(p["status"], "new");
    assert_eq!(p["recipe"]["pack"]["name"], "Garden Guide");
    // the recipe on disk is the command line's own file
    let toml = std::fs::read_to_string(d.path().join("projects").join(&id).join("wss.toml")).unwrap();
    assert!(wss_core::Recipe::from_toml(&toml).unwrap().validate().is_ok());

    call(&s, "build", json!({ "id": id })).await;
    let j = wait(&s, &id).await;
    assert_eq!(j["status"], "done", "{j}");
    assert_eq!(j["counts"]["captured"], 3);
    assert_eq!(j["counts"]["pages"], 3);
    assert_eq!(j["counts"]["skipped"], 2, "robots.txt and the missing page");
    assert_eq!(j["phase"], "building");
    let urls: Vec<&str> = j["rows"].as_array().unwrap().iter().map(|r| r["url"].as_str().unwrap()).collect();
    assert_eq!(urls.len(), 5, "{urls:?}");

    let sum = &j["summary"];
    assert!(sum["pack_bytes"].as_u64().unwrap() > 0);
    assert!(sum["source_bytes"].as_u64().unwrap() > 0);
    assert_eq!(sum["indexed"], 3);
    let kinds: Vec<&str> = sum["problems"].as_array().unwrap().iter().map(|p| p["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["uncaptured_page", "external_reference"]);

    let pj = call(&s, "project", json!({ "id": id })).await;
    assert_eq!(pj["project"]["status"], "needs_review");
    let pack = &pj["pack"];
    assert_eq!(pack["name"], "Garden Guide");
    assert_eq!(pack["entry_point"], "garden/index.html");
    assert!(pack["origin"].as_str().unwrap().starts_with("deltpack://pack-"));

    // the preview: deltlib's pack zone, as on a box
    let host = pack["origin"].as_str().unwrap().trim_start_matches("deltpack://").to_string();
    let served = s
        .reader()
        .serve_content(&host, &axum::http::Method::GET, "/garden/beans.html", &axum::http::HeaderMap::new())
        .await;
    assert_eq!(served.status, 200);
    assert!(String::from_utf8_lossy(&served.body).contains("Beans climb poles"));

    // reviewed, then the overview lists it
    let r = call(&s, "mark_reviewed", json!({ "id": id, "reviewed": true })).await;
    assert_eq!(r["project"]["status"], "reviewed");
    let o = call(&s, "overview", json!({})).await;
    assert_eq!(o["projects"][0]["project"]["id"], id.as_str());
    assert_eq!(o["projects"][0]["pack_on_disk"], true);

    // capturing an unchanged site again leaves the pack, and the review, as they were
    call(&s, "build", json!({ "id": id })).await;
    assert_eq!(wait(&s, &id).await["status"], "done");
    assert_eq!(call(&s, "project", json!({ "id": id })).await["project"]["status"], "reviewed");

    // building from nothing replaces the pack; the project goes back to "needs review"
    call(&s, "build", json!({ "id": id, "fresh": true })).await;
    assert_eq!(wait(&s, &id).await["status"], "done");
    let packs = std::fs::read_dir(s.reader().library_dir()).unwrap().filter(|e| {
        e.as_ref().unwrap().path().extension().is_some_and(|x| x == "wax")
    }).count();
    assert_eq!(packs, 1, "one pack per project");
    assert_eq!(call(&s, "project", json!({ "id": id })).await["project"]["status"], "needs_review");

    // deleting removes the project and its pack
    call(&s, "delete_project", json!({ "id": id })).await;
    assert!(s.reader().packs().is_empty());
    assert_eq!(call(&s, "overview", json!({})).await["projects"].as_array().unwrap().len(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_a_build_leaves_no_pack_keeps_the_capture_and_goes_on() {
    let base = garden(Duration::from_millis(40));
    let d = tempfile::tempdir().unwrap();
    let s = Arc::new(Studio::open(d.path()).unwrap());
    let p = call(&s, "create_project", json!({ "name": "Slow", "source": format!("{base}/garden/"), "recipe": recipe() })).await;
    let id = p["id"].as_str().unwrap().to_string();
    call(&s, "build", json!({ "id": id })).await;
    let e = s.call("build", json!({ "id": id })).await.unwrap_err();
    assert!(e.contains("already being built"), "{e}");
    let e = s.call("save_project", json!({ "id": id, "name": "x", "recipe": recipe() })).await.unwrap_err();
    assert!(e.contains("being built"), "{e}");
    tokio::time::sleep(Duration::from_millis(250)).await;
    call(&s, "stop", json!({ "project": id })).await;
    let j = wait(&s, &id).await;
    assert_eq!(j["status"], "stopped");
    assert!(j["counts"]["done"].as_u64().unwrap() < 20);
    let pj = call(&s, "project", json!({ "id": id })).await;
    assert_eq!(pj["project"]["status"], "stopped");
    assert!(pj["pack"].is_null());
    assert!(s.reader().packs().is_empty());
    let build = d.path().join("projects").join(&id).join("build");
    let left: Vec<String> = std::fs::read_dir(&build).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(left, ["capture"], "nothing half-built is left, only the capture kept to go on with");
    let kept = &pj["saved_capture"];
    assert!(kept["captured"].as_u64().unwrap() >= 1, "{kept}");
    assert!(pj["project"]["last_error"].as_str().unwrap().contains("next capture goes on from there"));

    // going on finishes it, from where it stopped
    call(&s, "build", json!({ "id": id })).await;
    let j = wait(&s, &id).await;
    assert_eq!(j["status"], "done", "{j}");
    assert_eq!(j["resumed"], kept["captured"]);
    assert!(!build.join("capture").exists(), "the kept capture goes once the pack is written");
    assert!(call(&s, "project", json!({ "id": id })).await["saved_capture"].is_null());

    // stopped again, then started over: nothing kept is used
    call(&s, "build", json!({ "id": id, "fresh": true })).await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    call(&s, "stop", json!({ "project": id })).await;
    wait(&s, &id).await;
    assert!(build.join("capture").exists());
    call(&s, "build", json!({ "id": id, "fresh": true, "start_over": true })).await;
    let j = wait(&s, &id).await;
    assert_eq!(j["status"], "done", "{j}");
    assert!(j["resumed"].is_null(), "started over");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_live_list_sends_only_new_rows() {
    let base = garden(Duration::ZERO);
    let d = tempfile::tempdir().unwrap();
    let s = Arc::new(Studio::open(d.path()).unwrap());
    let p = call(&s, "create_project", json!({ "name": "Rows", "source": format!("{base}/garden/"), "recipe": recipe() })).await;
    let id = p["id"].as_str().unwrap().to_string();
    call(&s, "build", json!({ "id": id })).await;
    let j = wait(&s, &id).await;
    let last = j["last_seq"].as_u64().unwrap();
    assert_eq!(last, 5);
    let again = call(&s, "job", json!({ "project": id, "since": 3 })).await;
    let seqs: Vec<u64> = again["rows"].as_array().unwrap().iter().map(|r| r["seq"].as_u64().unwrap()).collect();
    assert_eq!(seqs, [4, 5]);
}

#[test]
fn a_build_left_running_by_a_closed_app_is_marked_stopped() {
    let d = tempfile::tempdir().unwrap();
    let id = {
        let s = Studio::open(d.path()).unwrap();
        let mut r: wss_core::Recipe = serde_json::from_value(recipe()).unwrap();
        r.pack.name = Some("Left".into());
        let v = s.projects().create("Left", wss_core::SourceKind::Website, "http://127.0.0.1:9/", &r).unwrap();
        s.projects().update(&v.project.id, |p| p.status = wss_desktop::project::Status::Building).unwrap();
        v.project.id
    };
    let s = Studio::open(d.path()).unwrap();
    let p = s.projects().get(&id).unwrap();
    assert_eq!(p.status, wss_desktop::project::Status::Stopped);
    assert!(p.last_error.unwrap().contains("closed"));
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_calls_and_bad_ids_are_refused_plainly() {
    let d = tempfile::tempdir().unwrap();
    let s = Arc::new(Studio::open(d.path()).unwrap());
    assert!(s.call("format_disk", json!({})).await.unwrap_err().contains("does not have"));
    assert!(s.call("project", json!({ "id": "../../etc" })).await.is_err());
    assert!(call(&s, "job", json!({ "project": "nobody" })).await.is_null());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_finished_pack_can_be_looked_through_and_its_problems_found() {
    let base = garden(Duration::ZERO);
    let d = tempfile::tempdir().unwrap();
    let s = Arc::new(Studio::open(d.path()).unwrap());
    let e = s.call("review", json!({ "id": "nothing-here" })).await.unwrap_err();
    assert!(e.contains("no project"), "{e}");
    let p = call(&s, "create_project", json!({ "name": "Garden Guide", "source": format!("{base}/garden/"), "recipe": recipe() })).await;
    let id = p["id"].as_str().unwrap().to_string();
    let e = s.call("files", json!({ "id": id })).await.unwrap_err();
    assert!(e.contains("no pack"), "{e}");
    call(&s, "build", json!({ "id": id })).await;
    assert_eq!(wait(&s, &id).await["status"], "done");

    // every file, with its kind
    let files = call(&s, "files", json!({ "id": id })).await;
    let pages: Vec<&str> = files.as_array().unwrap().iter().filter(|f| f["kind"] == "page").map(|f| f["path"].as_str().unwrap()).collect();
    assert_eq!(pages, ["garden/beans.html", "garden/index.html", "garden/tomatoes.html"]);
    assert!(files.as_array().unwrap().iter().any(|f| f["generated"] == true), "the generated icon is marked");

    // problems: not carried (from the report), broken inside, other sites
    let r = call(&s, "review", json!({ "id": id })).await;
    assert_eq!(r["pages_checked"], 3);
    assert_eq!(r["has_report"], true);
    let nc = &r["not_carried"][0];
    assert_eq!(nc["kind"], "uncaptured_page");
    assert_eq!(nc["count"], 2);
    let reasons: Vec<&str> = nc["rows"].as_array().unwrap().iter().map(|r| r["detail"].as_str().unwrap()).collect();
    assert!(reasons.iter().any(|d| d.contains("robots.txt")) && reasons.iter().any(|d| d.contains("404")), "{reasons:?}");
    let broken: Vec<&str> = r["broken"]["rows"].as_array().unwrap().iter().map(|b| b["target"].as_str().unwrap()).collect();
    assert_eq!(broken, ["garden/gone.html", "garden/private/x.html"]);
    assert_eq!(r["broken"]["rows"][0]["pages"][0], "garden/index.html");
    assert_eq!(r["elsewhere"]["rows"][0]["target"], "https://elsewhere.example");

    // search, as DeltOS will
    let hits = call(&s, "search", json!({ "id": id, "q": "poles" })).await;
    assert_eq!(hits["items"][0]["path"], "garden/beans.html");
}

#[tokio::test(flavor = "multi_thread")]
async fn capturing_again_updates_the_pack_and_an_update_can_be_undone_signed_and_exported() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("site");
    std::fs::create_dir_all(&src).unwrap();
    let page = |name: &str, body: &str| {
        std::fs::write(src.join(name), format!("<html lang=\"en\"><head><title>{name}</title></head><body><p>{body}</p><a href=\"a.html\">a</a></body></html>")).unwrap()
    };
    page("index.html", "Pond life at school.");
    page("a.html", "Frogs lay spawn in spring.");
    let s = Arc::new(Studio::open(d.path().join("data")).unwrap());
    let p = call(&s, "create_project", json!({ "name": "Pond", "source": src.to_str().unwrap(), "recipe": recipe() })).await;
    let id = p["id"].as_str().unwrap().to_string();
    call(&s, "build", json!({ "id": id })).await;
    assert_eq!(wait(&s, &id).await["status"], "done");
    let first = call(&s, "project", json!({ "id": id })).await;
    let uuid = first["project"]["last_build"]["archive_uuid"].as_str().unwrap().to_string();
    assert_eq!(first["project"]["editions"].as_array().unwrap().len(), 1);
    assert_eq!(first["project"]["last_build"]["version"], "2026.12.1");
    call(&s, "mark_reviewed", json!({ "id": id, "reviewed": true })).await;

    // Nothing changed: nothing written, still reviewed, still one edition.
    call(&s, "build", json!({ "id": id })).await;
    let j = wait(&s, &id).await;
    assert_eq!(j["summary"]["update"]["appended"], false, "{j}");
    let p = call(&s, "project", json!({ "id": id })).await;
    assert_eq!(p["project"]["status"], "reviewed");
    assert_eq!(p["project"]["editions"].as_array().unwrap().len(), 1);

    // A page changed and one was added: an update, the next edition.
    page("a.html", "Frogs and toads lay spawn in spring.");
    page("b.html", "Newts hide under stones.");
    call(&s, "build", json!({ "id": id })).await;
    let j = wait(&s, &id).await;
    let u = &j["summary"]["update"];
    assert_eq!(u["appended"], true, "{j}");
    assert_eq!((u["added"].as_u64(), u["changed"].as_u64(), u["removed"].as_u64()), (Some(1), Some(1), Some(0)));
    assert!(u["download_bytes"].as_u64().unwrap() < j["summary"]["pack_bytes"].as_u64().unwrap());
    let p = call(&s, "project", json!({ "id": id })).await;
    let v2 = p["project"]["last_build"]["version"].as_str().unwrap().to_string();
    assert!(v2.as_str() > "2026.12.1", "{v2}");
    assert_eq!(p["project"]["recipe"]["pack"]["version"], v2, "the form shows the pack's edition");
    assert_eq!(p["project"]["status"], "needs_review");
    assert_eq!(p["project"]["last_build"]["archive_uuid"], uuid, "the same pack");
    let files = call(&s, "files", json!({ "id": id })).await;
    assert!(files.as_array().unwrap().iter().any(|f| f["path"] == "b.html"));
    assert!(call(&s, "review", json!({ "id": id })).await["has_report"].as_bool().unwrap());
    let hits = call(&s, "search", json!({ "id": id, "q": "newts" })).await;
    assert_eq!(hits["items"][0]["path"], "b.html", "{hits}");

    // Undo: the edition before, with its number.
    let p = call(&s, "undo_update", json!({ "id": id })).await;
    assert_eq!(p["project"]["editions"].as_array().unwrap().len(), 1);
    assert_eq!(p["project"]["last_build"]["version"], "2026.12.1");
    assert_eq!(p["project"]["recipe"]["pack"]["version"], "2026.12.1");
    let files = call(&s, "files", json!({ "id": id })).await;
    assert!(!files.as_array().unwrap().iter().any(|f| f["path"] == "b.html"));
    assert!(s.call("undo_update", json!({ "id": id })).await.unwrap_err().contains("no update to undo"));

    // Built from nothing: the same pack, a newer edition.
    call(&s, "build", json!({ "id": id, "fresh": true })).await;
    assert_eq!(wait(&s, &id).await["status"], "done");
    let p = call(&s, "project", json!({ "id": id })).await;
    assert_eq!(p["project"]["last_build"]["archive_uuid"], uuid);
    assert!(p["project"]["last_build"]["version"].as_str().unwrap() > "2026.12.1");
    assert!(p["project"]["last_build"]["update"].is_null());
    assert_eq!(p["project"]["editions"].as_array().unwrap().len(), 1);

    // Saved for a box: unsigned, then signed with a key.
    let out = d.path().join("drive");
    std::fs::create_dir_all(&out).unwrap();
    let e = call(&s, "export", json!({ "id": id, "folder": out })).await;
    assert_eq!(e["signed"], false);
    let saved = std::path::PathBuf::from(e["path"].as_str().unwrap());
    assert!(saved.is_file() && !wax_builder::sign::sidecar_path(&saved).exists());
    let (sk, pk) = (d.path().join("k.key"), d.path().join("k.pub"));
    wax_builder::sign::write_unencrypted_keypair(&sk, &pk).unwrap();
    let e = call(&s, "export", json!({ "id": id, "folder": out, "key": sk })).await;
    assert_eq!(e["signed"], true);
    wax_builder::sign::verify(&saved, &wax_builder::sign::PubKey::File(pk)).unwrap();
    assert!(s.call("export", json!({ "id": id, "folder": d.path().join("nowhere") })).await.unwrap_err().contains("not there"));
    // a name typed in the Save dialog: the .wax ending added when left off
    let e = call(&s, "export", json!({ "id": id, "file": out.join("Pond life for class 5") })).await;
    assert_eq!(e["path"], out.join("Pond life for class 5.wax").to_str().unwrap(), "{e}");
    assert_eq!(std::fs::read(out.join("Pond life for class 5.wax")).unwrap(), std::fs::read(&saved).unwrap());
    assert!(s.call("export", json!({ "id": id, "file": d.path().join("nowhere/p.wax") })).await.unwrap_err().contains("not there"));
    let lib = std::path::PathBuf::from(call(&s, "overview", json!({})).await["library"].as_str().unwrap());
    let own = lib.join(call(&s, "project", json!({ "id": id })).await["project"]["last_build"]["pack_file"].as_str().unwrap());
    assert!(s.call("export", json!({ "id": id, "file": own })).await.unwrap_err().contains("own copy"));
    // the sizes shown are the files' own, now
    let pj = call(&s, "project", json!({ "id": id })).await;
    assert_eq!(pj["sizes"]["pack_bytes"].as_u64().unwrap(), std::fs::metadata(&own).unwrap().len());
    let folder: u64 = std::fs::read_dir(&src).unwrap().map(|e| e.unwrap().metadata().unwrap().len()).sum();
    assert_eq!(pj["sizes"]["source_bytes"].as_u64().unwrap(), folder, "the folder as it is now");

    // The person's own publisher key: made once with a password, used to sign.
    assert_eq!(call(&s, "publisher_key", json!({})).await["exists"], false);
    assert!(s.call("make_publisher_key", json!({ "password": "short" })).await.unwrap_err().contains("10 characters"));
    let k = call(&s, "make_publisher_key", json!({ "password": "pond life 2026" })).await;
    assert_eq!(k["exists"], true, "{k}");
    let key_id = k["key_id"].as_str().unwrap();
    assert_eq!(key_id.len(), 16);
    assert!(k["public_key"].as_str().unwrap().starts_with("RW"), "{k}");
    assert!(k["public_text"].as_str().unwrap().contains(key_id), "minisign's own comment names the same id");
    let secret = std::fs::read_to_string(k["key_file"].as_str().unwrap()).unwrap();
    assert!(!secret.contains("pond life"), "the password is never written");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(k["key_file"].as_str().unwrap()).unwrap().permissions().mode() & 0o777, 0o600);
    }
    assert!(s.call("make_publisher_key", json!({ "password": "another password" })).await.unwrap_err().contains("already have"));
    assert_eq!(call(&s, "publisher_key", json!({})).await["key_id"], key_id, "the same key every time");
    let wrong = s.call("export", json!({ "id": id, "folder": out, "key": k["key_file"], "password": "not the password" })).await.unwrap_err();
    assert!(wrong.contains("password does not unlock"), "{wrong}");
    let e = call(&s, "export", json!({ "id": id, "folder": out, "key": k["key_file"], "password": "pond life 2026" })).await;
    assert_eq!(e["signed"], true);
    let public = std::path::PathBuf::from(k["public_file"].as_str().unwrap());
    wax_builder::sign::verify(&saved, &wax_builder::sign::PubKey::File(public.clone())).unwrap();
    wax_builder::sign::verify(&saved, &wax_builder::sign::PubKey::Inline(k["public_key"].as_str().unwrap().into())).unwrap();
    // a copy to keep safe, never over a file already there
    let stick = d.path().join("stick");
    std::fs::create_dir_all(&stick).unwrap();
    let c = call(&s, "copy_publisher_key", json!({ "folder": stick })).await;
    assert_eq!(c["saved"].as_array().unwrap().len(), 2);
    assert_eq!(std::fs::read_to_string(stick.join("publisher.pub")).unwrap(), std::fs::read_to_string(&public).unwrap());
    assert!(s.call("copy_publisher_key", json!({ "folder": stick })).await.unwrap_err().contains("already there"));

    // Notes are the person's own and kept.
    call(&s, "save_notes", json!({ "id": id, "notes": "Check the newt photo." })).await;
    assert_eq!(call(&s, "project", json!({ "id": id })).await["project"]["notes"], "Check the newt photo.");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_zim_pack_builds_keeps_building_and_takes_a_newer_zim_as_an_update() {
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../zim2wax/tests/fixtures");
    let zim = fixtures.join("small-ns6.1.zim");
    let other = fixtures.join("small-ns5.zim");
    let d = tempfile::tempdir().unwrap();
    let s = Arc::new(Studio::open(d.path().join("data")).unwrap());
    // what the window sends for a ZIM that states no licence
    let r = json!({ "pack": { "category": "reference", "arch": "any", "min_ram_bytes": 67108864, "min_storage_bytes": 67108864, "license": "CC-BY-SA-4.0" } });
    let p = call(&s, "create_project", json!({ "name": "Test ZIM file", "source": zim.to_str().unwrap(), "recipe": r })).await;
    let id = p["id"].as_str().unwrap().to_string();
    call(&s, "build", json!({ "id": id })).await;
    let j = wait(&s, &id).await;
    assert_eq!(j["status"], "done", "{j}");
    let first = call(&s, "project", json!({ "id": id })).await;
    let uuid = first["project"]["last_build"]["archive_uuid"].as_str().unwrap().to_string();
    assert_eq!(first["project"]["last_build"]["version"], "2021.06.2", "a ZIM's edition is its own");
    assert_eq!(first["sizes"]["source_bytes"].as_u64().unwrap(), std::fs::metadata(&zim).unwrap().len(), "measured from the ZIM itself");
    assert_eq!(first["sizes"]["pack_bytes"], first["project"]["last_build"]["pack_bytes"]);

    // the settings saved as the window saves them, then built again
    let mut recipe = first["project"]["recipe"].clone();
    recipe["pack"]["category"] = json!("education");
    call(&s, "save_project", json!({ "id": id, "name": "Test ZIM file", "recipe": recipe })).await;
    call(&s, "build", json!({ "id": id })).await;
    let j = wait(&s, &id).await;
    assert_eq!(j["status"], "done", "{j}");

    // a newer copy of the source: an update of the same pack
    let before = call(&s, "project", json!({ "id": id })).await["project"]["editions"].as_array().unwrap().len();
    let refused = s.call("set_source", json!({ "id": id, "source": d.path().to_str().unwrap() })).await.unwrap_err();
    assert!(refused.contains("choose another ZIM file"), "{refused}");
    call(&s, "set_source", json!({ "id": id, "source": other.to_str().unwrap() })).await;
    call(&s, "build", json!({ "id": id })).await;
    let j = wait(&s, &id).await;
    assert_eq!(j["status"], "done", "{j}");
    assert_eq!(j["summary"]["update"]["appended"], true, "{j}");
    let p = call(&s, "project", json!({ "id": id })).await;
    assert_eq!(p["project"]["last_build"]["archive_uuid"], uuid, "the same pack");
    assert_eq!(p["project"]["editions"].as_array().unwrap().len(), before + 1);
    assert_eq!(p["project"]["source"], other.to_str().unwrap());

    // and built from nothing, it is still the same pack
    call(&s, "build", json!({ "id": id, "fresh": true })).await;
    let j = wait(&s, &id).await;
    assert_eq!(j["status"], "done", "{j}");
}
