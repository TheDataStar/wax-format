//! The Books add-on's own files (`system/addons/books`, `docs/books.md`)
//! pass the checks shelld makes before it installs.

use deltos_apps::compose;

const MANIFEST: &str = include_str!("../addons/books.toml");
const COMPOSE: &str = include_str!("../../../system/addons/books/compose.yaml");
const MEDIA: &str = include_str!("../addons/media-hub.toml");
const WIKI: &str = include_str!("../addons/wiki.toml");

#[test]
fn the_books_bundle_is_one_a_box_accepts() {
    let m = deltos_apps::manifest::parse(MANIFEST).expect("the manifest");
    assert_eq!(m.id, "books");
    let plan = compose::check(COMPOSE, &["books".to_string()]).expect("the compose file");
    assert_eq!(plan.services.len(), 1);
    assert_eq!(plan.services[0].port, Some(m.run.listens[0].port));
    // it reads drives, and only folders given as books
    assert!(plan.uses_drives());
    assert_eq!(m.run.folder_kinds(), ["books"]);
    assert_eq!(m.sign_in.method, deltos_apps::manifest::SignInMethod::ForwardAuth);
    assert!(MANIFEST.contains("/var/lib/deltos/apps/books/data/data/"));
    // it can sit beside Video and music and the Wiki
    for other in [MEDIA, WIKI] {
        let o = deltos_apps::manifest::parse(other).unwrap();
        assert_ne!(m.run.listens[0].port, o.run.listens[0].port);
        assert_ne!(m.reach.as_ref().unwrap().host, o.reach.as_ref().unwrap().host);
    }
    assert_eq!(deltos_apps::manifest::parse(MEDIA).unwrap().run.folder_kinds(), ["video", "music"]);
}

#[test]
fn folder_kinds_are_checked() {
    let bad = MANIFEST.replace(r#"folders = ["books"]"#, r#"folders = ["books", "secrets"]"#);
    let e = deltos_apps::manifest::parse(&bad).unwrap_err().to_string();
    assert!(e.contains("run.folders") && e.contains("secrets"), "{e}");
    let bad = MANIFEST.replace(r#"devices = ["removable_storage"]"#, "");
    let e = deltos_apps::manifest::parse(&bad).unwrap_err().to_string();
    assert!(e.contains("removable_storage"), "{e}");
}
