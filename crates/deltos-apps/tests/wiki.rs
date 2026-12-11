//! The Wiki add-on's own files (`system/addons/wiki`, `docs/wiki.md`) pass
//! the checks shelld makes before it installs.

use deltos_apps::compose;

const MANIFEST: &str = include_str!("../addons/wiki.toml");
const COMPOSE: &str = include_str!("../../../system/addons/wiki/compose.yaml");
const MEDIA: &str = include_str!("../addons/media-hub.toml");

#[test]
fn the_wiki_bundle_is_one_a_box_accepts() {
    let m = deltos_apps::manifest::parse(MANIFEST).expect("the manifest");
    assert_eq!(m.id, "wiki");
    let plan = compose::check(COMPOSE, &["wiki".to_string()]).expect("the compose file");
    assert_eq!(plan.services.len(), 1);
    assert_eq!(plan.services[0].port, Some(m.run.listens[0].port));
    // it reads no drives and wants no devices
    assert!(!plan.uses_drives());
    assert!(m.run.devices.is_empty());
    assert_eq!(m.sign_in.method, deltos_apps::manifest::SignInMethod::ForwardAuth);
    assert!(MANIFEST.contains("/var/lib/deltos/apps/wiki/data/data/"));
    // it can sit beside Video and music: no port, host or permission shared
    let media = deltos_apps::manifest::parse(MEDIA).unwrap();
    assert_ne!(m.run.listens[0].port, media.run.listens[0].port);
    assert_ne!(m.reach.as_ref().unwrap().host, media.reach.as_ref().unwrap().host);
}
