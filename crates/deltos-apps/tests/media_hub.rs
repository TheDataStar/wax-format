//! The Video and music add-on's own files (`system/addons/media-hub`,
//! `docs/media-hub.md`) pass the checks shelld makes before it installs.

use deltos_apps::compose;

const MANIFEST: &str = include_str!("../addons/media-hub.toml");
const COMPOSE: &str = include_str!("../../../system/addons/media-hub/compose.yaml");

#[test]
fn the_media_hub_bundle_is_one_a_box_accepts() {
    let m = deltos_apps::manifest::parse(MANIFEST).expect("the manifest");
    assert_eq!(m.id, "media-hub");
    let plan = compose::check(COMPOSE, &["door".to_string(), "jellyfin".to_string()]).expect("the compose file");
    let door = plan.services.iter().find(|s| s.name == "door").unwrap();
    let jf = plan.services.iter().find(|s| s.name == "jellyfin").unwrap();
    // only the door is reached from outside the add-on, on the manifest's port
    assert_eq!(door.port, Some(m.run.listens[0].port));
    assert_eq!(jf.port, None);
    assert_eq!(door.depends_on, vec!["jellyfin".to_string()]);
    // both see the drive folders, which the manifest asks for
    assert!(plan.uses_drives());
    assert!(m.run.devices.contains(&deltos_apps::manifest::Device::RemovableStorage));
    // the manifest's health target is the door
    assert!(MANIFEST.contains("target = \"door\""));
    // every volume is backed up but the cache
    for v in ["config", "door"] {
        assert!(MANIFEST.contains(&format!("/var/lib/deltos/apps/media-hub/data/{v}/")), "{v}");
    }
}
