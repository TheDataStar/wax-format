//! The Email add-on's own files (`system/addons/mail`, `docs/mail.md`)
//! pass the checks shelld makes before it installs.

use deltos_apps::compose;

const MANIFEST: &str = include_str!("../addons/mail.toml");
const COMPOSE: &str = include_str!("../../../system/addons/mail/compose.yaml");
const OTHERS: [&str; 5] = [
    include_str!("../addons/files.toml"),
    include_str!("../addons/media-hub.toml"),
    include_str!("../addons/wiki.toml"),
    include_str!("../addons/books.toml"),
    include_str!("../addons/messages.toml"),
];

#[test]
fn the_mail_bundle_is_one_a_box_accepts() {
    let m = deltos_apps::manifest::parse(MANIFEST).expect("the manifest");
    assert_eq!(m.id, "mail");
    let plan = compose::check(COMPOSE, &["mail".to_string()]).expect("the compose file");
    assert_eq!(plan.services.len(), 1);
    assert_eq!(plan.services[0].port, Some(m.run.listens[0].port));
    // it reads no drives and wants no devices
    assert!(!plan.uses_drives());
    assert!(m.run.devices.is_empty());
    assert_eq!(m.sign_in.method, deltos_apps::manifest::SignInMethod::ForwardAuth);
    assert!(MANIFEST.contains("/var/lib/deltos/apps/mail/data/data/"));
    // deltd sends it the people and asks it what is new (docs/mail.md §3)
    assert!(m.sign_in.directory);
    assert!(m.participates.notifications);
    let route = deltos_apps::routes::route_of(&m, 30000, true).expect("a route");
    assert!(route.directory && route.notifications);
    // moderating is secure-only and a teacher's; writing to anyone a teacher's
    let def = |n: &str| m.defines.iter().find(|d| d.name == n).unwrap_or_else(|| panic!("{n}"));
    assert!(def("mail.moderate").secure_only);
    assert_eq!(def("mail.moderate").seed_bundles, ["teacher"]);
    assert_eq!(def("mail.anyone").seed_bundles, ["teacher"]);
    assert_eq!(def("mail.use").seed_bundles, ["teacher", "student"]);
    assert!(!def("mail.use").secure_only);
    // it can sit beside our other add-ons
    for other in OTHERS {
        let o = deltos_apps::manifest::parse(other).unwrap();
        assert_ne!(m.run.listens[0].port, o.run.listens[0].port);
        assert_ne!(m.reach.as_ref().unwrap().host, o.reach.as_ref().unwrap().host);
    }
}
