//! The Files add-on's own files (`system/addons/files`, `docs/files.md`)
//! pass the checks shelld makes before it installs.

use deltos_apps::compose;

const MANIFEST: &str = include_str!("../addons/files.toml");
const COMPOSE: &str = include_str!("../../../system/addons/files/compose.yaml");
const OTHERS: [&str; 3] = [
    include_str!("../addons/media-hub.toml"),
    include_str!("../addons/wiki.toml"),
    include_str!("../addons/books.toml"),
];

#[test]
fn the_files_bundle_is_one_a_box_accepts() {
    let m = deltos_apps::manifest::parse(MANIFEST).expect("the manifest");
    assert_eq!(m.id, "files");
    let plan = compose::check(COMPOSE, &["files".to_string()]).expect("the compose file");
    assert_eq!(plan.services.len(), 1);
    assert_eq!(plan.services[0].port, Some(m.run.listens[0].port));
    // it reads no drives and wants no devices: people's files live in its own volume
    assert!(!plan.uses_drives());
    assert!(m.run.devices.is_empty());
    assert_eq!(m.sign_in.method, deltos_apps::manifest::SignInMethod::ForwardAuth);
    assert!(MANIFEST.contains("/var/lib/deltos/apps/files/data/data/"));
    // files.manage is secure-only and seeded to nobody but admin (who holds all)
    let manage = m.defines.iter().find(|d| d.name == "files.manage").expect("files.manage");
    assert!(manage.secure_only);
    assert!(manage.seed_bundles.is_empty());
    // it can sit beside our other add-ons
    for other in OTHERS {
        let o = deltos_apps::manifest::parse(other).unwrap();
        assert_ne!(m.run.listens[0].port, o.run.listens[0].port);
        assert_ne!(m.reach.as_ref().unwrap().host, o.reach.as_ref().unwrap().host);
    }
}
