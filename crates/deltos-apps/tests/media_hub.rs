//! The Video and music add-on's own files (`system/addons/media-hub`,
//! `docs/media-hub.md`) pass the checks shelld makes before it installs.

use deltos_apps::compose;

const MANIFEST: &str = include_str!("../addons/media-hub.toml");
const COMPOSE: &str = include_str!("../../../system/addons/media-hub/compose.yaml");

#[test]
fn the_media_hub_bundle_is_one_a_box_accepts() {
    let m = deltos_apps::manifest::parse(MANIFEST).expect("the manifest");
    assert_eq!(m.id, "media-hub");
    // DeltOS's own app: one service, one image of its own program
    let plan = compose::check(COMPOSE, &["media".to_string()]).expect("the compose file");
    assert_eq!(plan.services.len(), 1);
    let media = &plan.services[0];
    assert_eq!(media.name, "media");
    assert_eq!(media.port, Some(m.run.listens[0].port));
    // it reads the drive folders, which the manifest asks for
    assert!(plan.uses_drives());
    assert!(m.run.devices.contains(&deltos_apps::manifest::Device::RemovableStorage));
    // nothing converted on the box, so no GPU asked for
    assert_eq!(m.resources.gpu, None);
    assert_eq!(m.sign_in.method, deltos_apps::manifest::SignInMethod::ForwardAuth);
    assert!(MANIFEST.contains("target = \"media\""));
    // its data volume (places, hidden files) is backed up
    assert!(MANIFEST.contains("/var/lib/deltos/apps/media-hub/data/data/"));
}
