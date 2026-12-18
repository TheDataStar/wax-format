//! The privilege boundary's sign-in tests (docs/privilege-boundary.md §13),
//! against the register directly.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

use deltos_identity::register::{Clock, Error, Grant, Kind, NewEvent, NewProfile, ProgressBy, ProgressItem, Recorded, Register, PAYLOAD_MAX_BYTES};
use deltos_identity::{policy, Ctx};

struct Fake(Arc<AtomicI64>);
impl Clock for Fake {
    fn now(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

struct Box_ {
    reg: Register,
    t: Arc<AtomicI64>,
    _dir: tempfile::TempDir,
    admin_pw: String,
}

impl Box_ {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let t = Arc::new(AtomicI64::new(1_800_000_000));
        let reg = Register::open_with_clock(dir.path(), "home.deltos.lan", Box::new(Fake(Arc::clone(&t)))).unwrap();
        let (_, admin_pw) = reg.provision_first_admin("Admin", "admin").unwrap();
        Box_ { reg, t, _dir: dir, admin_pw }
    }
    fn advance(&self, s: i64) {
        self.t.fetch_add(s, Ordering::SeqCst);
    }
    fn admin(&self) -> String {
        self.reg.sign_in_password(&https(), "admin", &self.admin_pw).unwrap().session_token
    }
    fn teacher(&self, name: &str, class: &str) -> String {
        let a = self.admin();
        self.reg
            .create_profile(
                &https(),
                &a,
                &NewProfile {
                    display_name: name.into(),
                    kind: Kind::Passworded,
                    sign_in_name: Some(name.to_lowercase()),
                    password: Some("teacher password 1".into()),
                    class_or_group: Some(class.into()),
                    roles: vec![Grant { role: "teacher".into(), scope: Some(class.into()) }],
                },
            )
            .unwrap();
        self.reg.sign_in_password(&https(), &name.to_lowercase(), "teacher password 1").unwrap().session_token
    }
    fn student(&self, by: &str, name: &str, class: &str) -> String {
        self.reg
            .create_profile(
                &https(),
                by,
                &NewProfile {
                    display_name: name.into(),
                    kind: Kind::Passwordless,
                    sign_in_name: None,
                    password: None,
                    class_or_group: Some(class.into()),
                    roles: vec![Grant { role: "student".into(), scope: None }],
                },
            )
            .unwrap()
    }
}

fn http() -> Ctx {
    Ctx { peer: "10.42.0.20".into(), ..Ctx::default() }
}
fn https() -> Ctx {
    Ctx { https: true, peer: "10.42.0.21".into(), ..Ctx::default() }
}
fn kiosk() -> Ctx {
    Ctx { https: true, kiosk: true, peer: "127.0.0.1".into(), ..Ctx::default() }
}

#[test]
fn https_password_makes_a_secure_session_and_admin_holds_everything() {
    let b = Box_::new();
    let s = b.reg.sign_in_password(&https(), "admin", &b.admin_pw).unwrap();
    assert!(s.session.secure);
    assert!(s.session.holds("content.install", None));
    assert!(s.session.holds("some.app.permission", Some("x")), "admin holds permissions apps add later");
    assert_eq!(s.session.partition.len(), 16);
    let v = b.reg.session(&s.session_token).unwrap().unwrap();
    assert_eq!(v.csrf, s.session.csrf);
    assert!(b.reg.has_admin().unwrap());
    assert!(b.reg.provision_first_admin("Again", "admin2").is_err(), "provisioning works once");
}

#[test]
fn teacher_and_admin_passwords_are_refused_over_plain_http() {
    let b = Box_::new();
    b.teacher("Okafor", "5a");
    assert_eq!(b.reg.password_allowed(&http(), "okafor"), Err(Error::SecureRequired));
    assert_eq!(b.reg.password_allowed(&https(), "okafor"), Ok(()));
    assert_eq!(b.reg.sign_in_password(&http(), "admin", &b.admin_pw).unwrap_err(), Error::SecureRequired);
    assert_eq!(b.reg.sign_in_password(&http(), "okafor", "teacher password 1").unwrap_err(), Error::SecureRequired);
}

#[test]
fn a_passworded_person_without_secure_permissions_gets_a_plain_session_over_http() {
    let b = Box_::new();
    let a = b.admin();
    // a librarian-like role with no secure-only permission: password over HTTP is allowed
    b.reg
        .create_profile(
            &https(),
            &a,
            &NewProfile {
                display_name: "Reader".into(),
                kind: Kind::Passworded,
                sign_in_name: Some("reader".into()),
                password: Some("reader password".into()),
                class_or_group: None,
                roles: vec![Grant { role: "student".into(), scope: None }],
            },
        )
        .unwrap();
    let s = b.reg.sign_in_password(&http(), "reader", "reader password").unwrap();
    assert!(!s.session.secure, "made over plain HTTP: plain, forever");
}

#[test]
fn wrong_passwords_and_unknown_names_fail_the_same_way() {
    let b = Box_::new();
    assert_eq!(b.reg.sign_in_password(&https(), "admin", "nope nope nope").unwrap_err(), Error::SignInFailed);
    assert_eq!(b.reg.sign_in_password(&https(), "nobody", "nope nope nope").unwrap_err(), Error::SignInFailed);
}

#[test]
fn sign_in_is_rate_limited_per_person_then_recovers() {
    let b = Box_::new();
    for i in 0..policy::RATE_MAX_FAILURES {
        let c = Ctx { https: true, peer: format!("10.42.0.{}", 100 + i), ..Ctx::default() };
        assert_eq!(b.reg.sign_in_password(&c, "admin", "wrong wrong wrong").unwrap_err(), Error::SignInFailed);
    }
    // the right password from a fresh device is still refused: the person is limited
    let c = Ctx { https: true, peer: "10.42.0.250".into(), ..Ctx::default() };
    assert_eq!(b.reg.sign_in_password(&c, "admin", &b.admin_pw).unwrap_err(), Error::TooMany);
    b.advance(policy::RATE_WINDOW);
    assert!(b.reg.sign_in_password(&c, "admin", &b.admin_pw).is_ok());
}

#[test]
fn cards_sign_in_passwordless_people_to_plain_sessions_and_remember_the_device() {
    let b = Box_::new();
    let t = b.teacher("Okafor", "5a");
    let amara = b.student(&t, "Amara", "5a");
    // issuing a card is secure only
    assert_eq!(b.reg.issue_card(&http(), &t, &amara, None).unwrap_err(), Error::SecureRequired);
    let card = b.reg.issue_card(&https(), &t, &amara, None).unwrap();
    assert!(card.qr_text.starts_with("http://home.deltos.lan/#card="));
    // used over HTTPS it still makes only a plain session
    let s = b.reg.sign_in_card(&https(), &card.code.to_lowercase()).unwrap();
    assert!(!s.session.secure);
    assert_eq!(s.session.profile_id, amara);
    let device = s.device_token.clone().unwrap();
    // the remembered device starts a new session without the card
    let again = b.reg.sign_in_device(&http(), &device).unwrap();
    assert_eq!(again.session.profile_id, amara);
    assert!(!again.session.secure);
    // the teacher sees it and removes it: refused at once, and its session ends
    let devs = b.reg.list_devices(&https(), &t, &amara, None).unwrap();
    assert_eq!(devs.len(), 1);
    b.reg.remove_device(&https(), &t, &amara, None, &devs[0].device_id).unwrap();
    assert_eq!(b.reg.sign_in_device(&http(), &device).unwrap_err(), Error::NotSignedIn);
    assert!(b.reg.session(&again.session_token).unwrap().is_none());
}

#[test]
fn a_new_card_replaces_the_old_one_and_cards_expire() {
    let b = Box_::new();
    let t = b.teacher("Okafor", "5a");
    let amara = b.student(&t, "Amara", "5a");
    let old = b.reg.issue_card(&https(), &t, &amara, None).unwrap();
    let new = b.reg.issue_card(&https(), &t, &amara, None).unwrap();
    assert_eq!(b.reg.sign_in_card(&http(), &old.code).unwrap_err(), Error::SignInFailed);
    assert!(b.reg.sign_in_card(&http(), &new.code).is_ok());
    b.advance(policy::CARD_VALID);
    assert_eq!(b.reg.sign_in_card(&http(), &new.code).unwrap_err(), Error::SignInFailed);
}

#[test]
fn a_card_never_signs_in_a_passworded_person() {
    let b = Box_::new();
    let a = b.admin();
    let me = b.reg.session(&a).unwrap().unwrap().profile_id;
    assert!(matches!(b.reg.issue_card(&https(), &a, &me, None), Err(Error::Invalid(_))));
}

#[test]
fn teachers_manage_only_their_own_class() {
    let b = Box_::new();
    let ta = b.teacher("Okafor", "5a");
    let tb = b.teacher("Bello", "5b");
    let amara = b.student(&ta, "Amara", "5a");
    assert_eq!(b.reg.issue_card(&https(), &tb, &amara, None).unwrap_err(), Error::PermissionDenied);
    assert_eq!(b.reg.list_devices(&https(), &tb, &amara, None).unwrap_err(), Error::PermissionDenied);
    assert_eq!(b.reg.list_members(&https(), &tb, "5a").unwrap_err(), Error::PermissionDenied);
    // naming the wrong class in the path is refused even for the right teacher
    assert!(matches!(b.reg.issue_card(&https(), &ta, &amara, Some("5b")), Err(Error::Invalid(_))));
    assert!(b.reg.issue_card(&https(), &ta, &amara, Some("5a")).is_ok());
    assert_eq!(b.reg.list_members(&https(), &ta, "5a").unwrap().iter().filter(|m| m.kind == Kind::Passwordless).count(), 1);
    // a teacher may add a student to their own class only, and nothing else
    let other = NewProfile {
        display_name: "Kofi".into(),
        kind: Kind::Passwordless,
        sign_in_name: None,
        password: None,
        class_or_group: Some("5b".into()),
        roles: vec![Grant { role: "student".into(), scope: None }],
    };
    assert_eq!(b.reg.create_profile(&https(), &ta, &other).unwrap_err(), Error::PermissionDenied);
    let teacher = NewProfile {
        display_name: "X".into(),
        kind: Kind::Passworded,
        sign_in_name: Some("x".into()),
        password: Some("long enough password".into()),
        class_or_group: Some("5a".into()),
        roles: vec![Grant { role: "teacher".into(), scope: Some("5a".into()) }],
    };
    assert_eq!(b.reg.create_profile(&https(), &ta, &teacher).unwrap_err(), Error::PermissionDenied);
}

#[test]
fn only_an_admin_lists_everyone_and_never_the_guest() {
    let b = Box_::new();
    let a = b.admin();
    let ta = b.teacher("Okafor", "5a");
    b.student(&ta, "Amara", "5a");
    let all = b.reg.list_profiles(&https(), &a).unwrap();
    let names: Vec<&str> = all.iter().map(|m| m.display_name.as_str()).collect();
    assert!(names.contains(&"Okafor") && names.contains(&"Amara"), "{names:?}");
    assert!(all.iter().all(|m| m.kind != Kind::Guest));
    assert_eq!(all.iter().find(|m| m.display_name == "Amara").unwrap().class_or_group.as_deref(), Some("5a"));
    // a teacher manages a class, not the box
    assert_eq!(b.reg.list_profiles(&https(), &ta).unwrap_err(), Error::PermissionDenied);
}

#[test]
fn tap_your_name_is_kiosk_only() {
    let b = Box_::new();
    let t = b.teacher("Okafor", "5a");
    let amara = b.student(&t, "Amara", "5a");
    assert_eq!(b.reg.tap_list(&http()).unwrap_err(), Error::PermissionDenied);
    assert_eq!(b.reg.tap_list(&https()).unwrap_err(), Error::PermissionDenied);
    let list = b.reg.tap_list(&kiosk()).unwrap();
    assert_eq!(list.len(), 1, "passworded people are not on the list");
    assert_eq!(b.reg.sign_in_tap(&https(), &amara).unwrap_err(), Error::PermissionDenied);
    let s = b.reg.sign_in_tap(&kiosk(), &amara).unwrap();
    assert!(s.session.kiosk && !s.session.secure);
    let me = b.reg.session(&t).unwrap().unwrap().profile_id;
    assert_eq!(b.reg.sign_in_tap(&kiosk(), &me).unwrap_err(), Error::SignInFailed);
}

#[test]
fn switching_person_on_one_browser_ends_the_first_and_partitions_differ() {
    let b = Box_::new();
    let t = b.teacher("Okafor", "5a");
    let amara = b.student(&t, "Amara", "5a");
    let kofi = b.student(&t, "Kofi", "5a");
    let first = b.reg.sign_in_tap(&kiosk(), &amara).unwrap();
    let ctx = Ctx { browser: Some(first.browser_token.clone()), session: Some(first.session_token.clone()), ..kiosk() };
    let second = b.reg.sign_in_tap(&ctx, &kofi).unwrap();
    assert_eq!(second.browser_token, first.browser_token, "same browser");
    assert!(b.reg.session(&first.session_token).unwrap().is_none(), "A's session ended before B's began");
    assert_ne!(first.session.partition, second.session.partition);
    assert!(b.reg.session_for_partition(&first.session.partition).unwrap().is_none(), "A's pack hostnames shut");
    assert_eq!(b.reg.session_for_partition(&second.session.partition).unwrap().unwrap().profile_id, kofi);
    // A again on the same browser: the same partition as before (their own storage)
    let ctx = Ctx { browser: Some(first.browser_token.clone()), session: Some(second.session_token.clone()), ..kiosk() };
    let third = b.reg.sign_in_tap(&ctx, &amara).unwrap();
    assert_eq!(third.session.partition, first.session.partition);
    // a browser cookie the box never issued gets a new browser, so a new partition
    let ctx = Ctx { browser: Some("ab".repeat(32)), ..kiosk() };
    let fourth = b.reg.sign_in_tap(&ctx, &amara).unwrap();
    assert_ne!(fourth.browser_token, "ab".repeat(32));
    assert_ne!(fourth.session.partition, first.session.partition);
}

#[test]
fn sign_out_shuts_pack_hostnames_and_everywhere_ends_all() {
    let b = Box_::new();
    let a1 = b.reg.sign_in_password(&https(), "admin", &b.admin_pw).unwrap();
    let a2 = b.reg.sign_in_password(&https(), "admin", &b.admin_pw).unwrap();
    assert_ne!(a1.session.partition, a2.session.partition, "two browsers");
    b.reg.sign_out(&a1.session_token, None).unwrap();
    assert!(b.reg.session_for_partition(&a1.session.partition).unwrap().is_none());
    assert!(b.reg.session(&a2.session_token).unwrap().is_some());
    b.reg.sign_out_everywhere(&a2.session_token).unwrap();
    assert!(b.reg.session(&a2.session_token).unwrap().is_none());
}

#[test]
fn sessions_end_when_idle_or_too_old() {
    let b = Box_::new();
    let t = b.teacher("Okafor", "5a");
    let amara = b.student(&t, "Amara", "5a");
    let k = b.reg.sign_in_tap(&kiosk(), &amara).unwrap();
    b.advance(policy::KIOSK_IDLE - 1);
    assert!(b.reg.session(&k.session_token).unwrap().is_some());
    b.advance(policy::KIOSK_IDLE);
    assert!(b.reg.session(&k.session_token).unwrap().is_none(), "idle on the kiosk");

    let s = b.reg.sign_in_password(&https(), "admin", &b.admin_pw).unwrap();
    let steps = policy::PERSONAL_SECURE_ABSOLUTE / (policy::PERSONAL_SECURE_IDLE - 60) + 1;
    for _ in 0..steps {
        b.advance(policy::PERSONAL_SECURE_IDLE - 60);
        b.reg.session(&s.session_token).unwrap();
    }
    assert!(b.reg.session(&s.session_token).unwrap().is_none(), "absolute limit, even when kept busy");
}

#[test]
fn tickets_are_single_use_bound_and_short_lived() {
    let b = Box_::new();
    let a = b.admin();
    let d1 = "1".repeat(64);
    let d2 = "2".repeat(64);
    assert_eq!(
        b.reg.issue_ticket(&https(), &a, "wrong password!", "remove_pack", &d1).unwrap_err(),
        Error::ConfirmationRequired
    );
    let t = b.reg.issue_ticket(&https(), &a, &b.admin_pw, "remove_pack", &d1).unwrap();
    assert!(b.reg.redeem_ticket(&a, &t, "remove_pack", &d1).is_ok());
    assert!(b.reg.redeem_ticket(&a, &t, "remove_pack", &d1).is_err(), "used twice");
    let t = b.reg.issue_ticket(&https(), &a, &b.admin_pw, "remove_pack", &d1).unwrap();
    assert!(b.reg.redeem_ticket(&a, &t, "remove_pack", &d2).is_err(), "other arguments");
    let t = b.reg.issue_ticket(&https(), &a, &b.admin_pw, "remove_pack", &d1).unwrap();
    assert!(b.reg.redeem_ticket(&a, &t, "configure_ap", &d1).is_err(), "other action");
    let t = b.reg.issue_ticket(&https(), &a, &b.admin_pw, "remove_pack", &d1).unwrap();
    let other = b.admin();
    assert!(b.reg.redeem_ticket(&other, &t, "remove_pack", &d1).is_err(), "other session");
    let t = b.reg.issue_ticket(&https(), &a, &b.admin_pw, "remove_pack", &d1).unwrap();
    b.advance(policy::TICKET_VALID);
    assert!(b.reg.redeem_ticket(&a, &t, "remove_pack", &d1).is_err(), "after a minute");
    // over plain HTTP no ticket is issued
    assert_eq!(b.reg.issue_ticket(&http(), &a, &b.admin_pw, "remove_pack", &d1).unwrap_err(), Error::SecureRequired);
}

#[test]
fn a_passwordless_person_can_never_reconfirm() {
    let b = Box_::new();
    let t = b.teacher("Okafor", "5a");
    let amara = b.student(&t, "Amara", "5a");
    let card = b.reg.issue_card(&https(), &t, &amara, None).unwrap();
    let s = b.reg.sign_in_card(&https(), &card.code).unwrap();
    // even over HTTPS, a card session is plain, so no ticket
    assert_eq!(
        b.reg.issue_ticket(&https(), &s.session_token, "", "remove_pack", &"1".repeat(64)).unwrap_err(),
        Error::SecureRequired
    );
}

#[test]
fn a_password_change_ends_every_session() {
    let b = Box_::new();
    let a1 = b.admin();
    let a2 = b.admin();
    b.reg.change_password(&https(), &a1, &b.admin_pw, "a brand new password").unwrap();
    assert!(b.reg.session(&a1).unwrap().is_none() && b.reg.session(&a2).unwrap().is_none());
    assert!(b.reg.sign_in_password(&https(), "admin", "a brand new password").is_ok());
}

#[test]
fn the_database_refuses_bad_shapes_and_newer_schemas() {
    let dir = tempfile::tempdir().unwrap();
    {
        let reg = Register::open(dir.path(), "home.deltos.lan").unwrap();
        let (_, pw) = reg.provision_first_admin("Admin", "admin").unwrap();
        let a = reg.sign_in_password(&https(), "admin", &pw).unwrap().session_token;
        let bad = NewProfile {
            display_name: "Pwless".into(),
            kind: Kind::Passwordless,
            sign_in_name: Some("pw".into()),
            password: None,
            class_or_group: None,
            roles: vec![],
        };
        assert!(matches!(reg.create_profile(&https(), &a, &bad), Err(Error::Invalid(_))));
        let short = NewProfile { kind: Kind::Passworded, password: Some("short".into()), ..bad };
        assert!(matches!(reg.create_profile(&https(), &a, &short), Err(Error::Invalid(_))));
    }
    let c = rusqlite::Connection::open(dir.path().join("identity.sqlite")).unwrap();
    // the table-level CHECK of contract §5.1: a passworded row without a hash cannot exist
    assert!(c
        .execute("INSERT INTO profiles VALUES ('x','X','passworded','x',NULL,NULL,0)", [])
        .is_err());
    c.execute("UPDATE meta SET value = '99' WHERE key = 'schema_version'", []).unwrap();
    drop(c);
    assert!(Register::open(dir.path(), "home.deltos.lan").is_err());
}

#[cfg(unix)]
#[test]
fn files_are_owner_only_and_no_secret_is_stored_in_the_clear() {
    use std::os::unix::fs::PermissionsExt;
    let b = Box_::new();
    let t = b.teacher("Okafor", "5a");
    let amara = b.student(&t, "Amara", "5a");
    let card = b.reg.issue_card(&https(), &t, &amara, None).unwrap();
    let s = b.reg.sign_in_card(&http(), &card.code).unwrap();
    for f in ["identity.sqlite", "card-key"] {
        let m = std::fs::metadata(b._dir.path().join(f)).unwrap().permissions().mode() & 0o777;
        assert_eq!(m, 0o600, "{f}");
    }
    let mut all = Vec::new();
    for f in std::fs::read_dir(b._dir.path()).unwrap() {
        all.extend(std::fs::read(f.unwrap().path()).unwrap());
    }
    let hay = String::from_utf8_lossy(&all);
    for secret in [&s.session_token, s.device_token.as_ref().unwrap(), &s.browser_token, &card.code.replace('-', ""), &b.admin_pw] {
        assert!(!hay.contains(secret.as_str()), "a secret is stored in the clear");
    }
}

// --- progress events (contract §5.2) --------------------------------------------

fn event(id: &str, kind: &str) -> NewEvent {
    NewEvent {
        event_source: "wax_pack".into(),
        event_id: id.into(),
        pack_id: "10000000-0000-4000-8000-000000000001".into(),
        event_type: kind.into(),
        payload: serde_json::json!({ "path": "A.html" }),
    }
}

#[test]
fn progress_comes_from_a_live_session_and_is_idempotent() {
    let b = Box_::new();
    let t = b.teacher("Okafor", "5a");
    let amara = b.student(&t, "Amara", "5a");
    let s = b.reg.sign_in_tap(&kiosk(), &amara).unwrap();
    let by_token = ProgressBy::Token(s.session_token.clone());
    let r1 = b.reg.record_progress(&by_token, &event("e1", "pack_opened")).unwrap();
    assert_eq!(r1, Recorded { inserted: true, seq: 1 });
    // the same event again (a retried request): nothing changes
    assert_eq!(b.reg.record_progress(&by_token, &event("e1", "pack_opened")).unwrap(), Recorded { inserted: false, seq: 1 });
    // through the pack hostname's partition, for entry_viewed
    let by_part = ProgressBy::Partition(s.session.partition.clone());
    assert_eq!(b.reg.record_progress(&by_part, &event("e2", "entry_viewed")).unwrap().seq, 2);
    // an unknown type is stored verbatim, not refused
    assert_eq!(b.reg.record_progress(&by_token, &event("e3", "badge_earned")).unwrap().seq, 3);
    // seq is per person and per source
    let k = NewEvent { event_source: "kolibri".into(), pack_id: "kolibri:ab:cd".into(), ..event("k1", "unit_completed") };
    assert_eq!(b.reg.record_progress(&by_token, &k).unwrap().seq, 1);

    let rows = b.reg.progress_events(&amara, "wax_pack", 0, 10).unwrap();
    assert_eq!(rows.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2, 3]);
    assert!(rows.iter().all(|e| e.profile_id == amara), "always the session's person");
    assert_eq!(rows[0].timestamp, 1_800_000_000_000, "milliseconds from the box's clock");
    assert_eq!(rows[2].event_type, "badge_earned");
    assert_eq!(b.reg.progress_events(&amara, "wax_pack", 2, 10).unwrap().len(), 1);

    // signed out: no live session, nothing recorded
    b.reg.sign_out(&s.session_token, None).unwrap();
    assert_eq!(b.reg.record_progress(&by_token, &event("e4", "pack_closed")).unwrap_err(), Error::NotSignedIn);
    assert_eq!(b.reg.record_progress(&by_part, &event("e5", "entry_viewed")).unwrap_err(), Error::NotSignedIn);
    assert_eq!(b.reg.progress_events(&amara, "wax_pack", 0, 10).unwrap().len(), 3);
}

#[test]
fn progress_refuses_guest_and_malformed_events() {
    let b = Box_::new();
    let a = b.admin();
    let guest = b
        .reg
        .create_profile(
            &https(),
            &a,
            &NewProfile { display_name: "Guest".into(), kind: Kind::Guest, sign_in_name: None, password: None, class_or_group: None, roles: vec![] },
        )
        .unwrap();
    let g = b.reg.sign_in_tap(&kiosk(), &guest).unwrap();
    assert_eq!(b.reg.record_progress(&ProgressBy::Token(g.session_token), &event("g1", "pack_opened")).unwrap_err(), Error::GuestNotAllowed);

    let by = ProgressBy::Token(a);
    let bad_source = NewEvent { event_source: "web".into(), ..event("x1", "pack_opened") };
    assert!(matches!(b.reg.record_progress(&by, &bad_source), Err(Error::Invalid(_))));
    let not_object = NewEvent { payload: serde_json::json!([1, 2]), ..event("x2", "pack_opened") };
    assert!(matches!(b.reg.record_progress(&by, &not_object), Err(Error::Invalid(_))));
    let big = NewEvent { payload: serde_json::json!({ "x": "y".repeat(PAYLOAD_MAX_BYTES) }), ..event("x3", "quiz_scored") };
    assert!(matches!(b.reg.record_progress(&by, &big), Err(Error::Invalid(_))));
    let no_id = event("", "pack_opened");
    assert!(matches!(b.reg.record_progress(&by, &no_id), Err(Error::Invalid(_))));
}

#[test]
fn an_older_register_is_upgraded_in_place() {
    let dir = tempfile::tempdir().unwrap();
    {
        let reg = Register::open(dir.path(), "home.deltos.lan").unwrap();
        reg.provision_first_admin("Admin", "admin").unwrap();
    }
    let c = rusqlite::Connection::open(dir.path().join("identity.sqlite")).unwrap();
    // as a schema-1 register was: no progress table, and a teacher bundle without lists.assign
    c.execute_batch(
        "DROP TABLE progress_events; DELETE FROM role_permissions WHERE permission = 'lists.assign';
         DROP TABLE classes; DROP TABLE app_permissions; UPDATE profiles SET class_or_group = 'Staff room';
         UPDATE meta SET value = '1' WHERE key = 'schema_version';",
    )
    .unwrap();
    drop(c);
    let reg = Register::open(dir.path(), "home.deltos.lan").unwrap();
    assert!(reg.progress_events("anyone", "wax_pack", 0, 1).unwrap().is_empty());
    drop(reg);
    let c = rusqlite::Connection::open(dir.path().join("identity.sqlite")).unwrap();
    let v: String = c.query_row("SELECT value FROM meta WHERE key='schema_version'", [], |r| r.get(0)).unwrap();
    assert_eq!(v, "5", "every step ran");
    let ap: i64 = c.query_row("SELECT count(*) FROM app_permissions", [], |r| r.get(0)).unwrap();
    assert_eq!(ap, 0, "add-ons' permissions start empty (schema 5)");
    let k: String = c.query_row("SELECT name FROM classes", [], |r| r.get(0)).unwrap();
    assert_eq!(k, "Staff room", "classes already named on people become records (schema 4)");
    let t: i64 = c
        .query_row("SELECT count(*) FROM role_permissions WHERE role = 'teacher' AND permission = 'lists.assign'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(t, 1, "the built-in teacher bundle assigns reading lists (schema 3)");
    let admins: i64 = c.query_row("SELECT count(*) FROM profiles", [], |r| r.get(0)).unwrap();
    assert_eq!(admins, 1, "people are kept");
}

#[test]
fn class_progress_answers_only_the_items_asked_for_the_class_s_teacher() {
    let b = Box_::new();
    let t = b.teacher("Okafor", "5a");
    let t6 = b.teacher("Mensah", "6b");
    let amara = b.student(&t, "Amara", "5a");
    let bayo = b.student(&t, "Bayo", "5a");
    let chidi = b.student(&t6, "Chidi", "6b");
    let pid = "10000000-0000-4000-8000-000000000001";
    let ev = |id: &str, kind: &str, path: &str| NewEvent { payload: serde_json::json!({ "path": path }), ..event(id, kind) };
    let on = |who: &str| ProgressBy::Token(b.reg.sign_in_tap(&kiosk(), who).unwrap().session_token);
    let a = on(&amara);
    b.reg.record_progress(&a, &ev("a1", "entry_viewed", "A.html")).unwrap();
    b.reg.record_progress(&a, &ev("a2", "unit_completed", "A.html")).unwrap();
    b.reg.record_progress(&a, &ev("a3", "entry_viewed", "Private.html")).unwrap();
    b.reg.record_progress(&on(&bayo), &ev("b1", "entry_viewed", "A.html")).unwrap();
    b.reg.record_progress(&on(&chidi), &ev("c1", "entry_viewed", "A.html")).unwrap();

    let items = vec![ProgressItem { pack_id: pid.into(), path: "A.html".into() }, ProgressItem { pack_id: pid.into(), path: "B.html".into() }];
    let p = b.reg.class_progress(&https(), &t, "5a", &items).unwrap();
    let names: Vec<&str> = p.members.iter().map(|m| m.display_name.as_str()).collect();
    assert_eq!(names, ["Amara", "Bayo"], "the class's students, not its teacher, not another class");
    let mut opened = p.items[0].opened.clone();
    opened.sort();
    let mut want = vec![amara.clone(), bayo.clone()];
    want.sort();
    assert_eq!(opened, want, "another class's reader is not counted");
    assert_eq!(p.items[0].completed, vec![amara.clone()]);
    assert!(p.items[1].opened.is_empty() && p.items[1].completed.is_empty());
    assert!(!serde_json::to_string(&p).unwrap().contains("Private.html"), "nothing beyond the items asked about");

    // another class's teacher, a plain session and a student are refused
    assert_eq!(b.reg.class_progress(&https(), &t6, "5a", &items).unwrap_err(), Error::PermissionDenied);
    assert_eq!(b.reg.class_progress(&http(), &t, "5a", &items).unwrap_err(), Error::SecureRequired);
    let s = b.reg.sign_in_tap(&kiosk(), &amara).unwrap().session_token;
    assert!(b.reg.class_progress(&kiosk(), &s, "5a", &items).is_err());
    // a teacher assigns lists for their own class only (schema 3's seed)
    assert!(b.reg.holds(&t, "lists.assign", Some("5a")).unwrap());
    assert!(!b.reg.holds(&t, "lists.assign", Some("6b")).unwrap());
    assert!(!b.reg.holds(&s, "lists.assign", Some("5a")).unwrap());
    assert!(!b.reg.holds("not-a-token", "lists.assign", Some("5a")).unwrap());
}

// ---------------------------------------------------------------- role editor

#[test]
fn an_admin_composes_a_role_and_it_takes_effect_on_the_next_check() {
    let b = Box_::new();
    let a = b.admin();
    let cat = b.reg.catalogue(&https(), &a).unwrap();
    assert!(cat.contains(&"content.install".to_string()) && cat.contains(&"lists.assign".to_string()));
    let lib = b.reg.put_role(&https(), &a, "librarian", &["content.install".into(), "progress.view".into()]).unwrap();
    assert!(!lib.built_in && !lib.all_permissions && lib.holders == 0);
    assert_eq!(lib.permissions, vec!["content.install", "progress.view"]);
    // give it to a teacher, box-wide
    let t = b.teacher("Okafor", "5a");
    let pid = b.reg.session(&t).unwrap().unwrap().profile_id;
    assert!(!b.reg.session(&t).unwrap().unwrap().holds("content.install", None));
    let m = b
        .reg
        .update_profile(
            &https(),
            &a,
            &pid,
            &deltos_identity::ProfileChange {
                roles: Some(vec![
                    Grant { role: "teacher".into(), scope: Some("5a".into()) },
                    Grant { role: "librarian".into(), scope: None },
                ]),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(m.roles.len(), 2);
    assert!(b.reg.session(&t).unwrap().unwrap().holds("content.install", None), "a live session sees the change");
    // change the bundle itself
    b.reg.put_role(&https(), &a, "librarian", &["progress.view".into()]).unwrap();
    assert!(!b.reg.session(&t).unwrap().unwrap().holds("content.install", None));
    let roles = b.reg.list_roles(&https(), &a).unwrap();
    assert_eq!(roles.iter().find(|r| r.name == "librarian").unwrap().holders, 1);
    assert!(roles.iter().find(|r| r.name == "admin").unwrap().all_permissions);
    // held: cannot be deleted; then freed, it can
    assert!(matches!(b.reg.delete_role(&https(), &a, "librarian"), Err(Error::Invalid(_))));
    let only_teacher = deltos_identity::ProfileChange {
        roles: Some(vec![Grant { role: "teacher".into(), scope: Some("5a".into()) }]),
        ..Default::default()
    };
    b.reg.update_profile(&https(), &a, &pid, &only_teacher).unwrap();
    b.reg.delete_role(&https(), &a, "librarian").unwrap();
    assert!(b.reg.list_roles(&https(), &a).unwrap().iter().all(|r| r.name != "librarian"));
}

#[test]
fn the_role_editor_refuses_what_would_break_the_box() {
    let b = Box_::new();
    let a = b.admin();
    let bad = |r: Result<deltos_identity::RoleView, Error>| assert!(matches!(r, Err(Error::Invalid(_))), "{r:?}");
    bad(b.reg.put_role(&https(), &a, "admin", &[]));
    bad(b.reg.put_role(&https(), &a, "guest", &["admin.console".into()]));
    assert!(b.reg.put_role(&https(), &a, "guest", &["progress.view.self".into()]).is_ok(), "guest may be edited");
    b.reg.put_role(&https(), &a, "guest", &[]).unwrap();
    bad(b.reg.put_role(&https(), &a, "Bad Name", &[]));
    bad(b.reg.put_role(&https(), &a, "x", &["made.up".into()]));
    assert!(matches!(b.reg.delete_role(&https(), &a, "teacher"), Err(Error::Invalid(_))), "built in");
    // only over HTTPS, only an admin
    assert_eq!(b.reg.list_roles(&http(), &a).unwrap_err(), Error::SecureRequired);
    let t = b.teacher("Okafor", "5a");
    assert_eq!(b.reg.list_roles(&https(), &t).unwrap_err(), Error::PermissionDenied);
    assert_eq!(b.reg.put_role(&https(), &t, "x", &[]).unwrap_err(), Error::PermissionDenied);
    // the last admin keeps admin, and Guest is not a role to give
    let me = b.reg.session(&a).unwrap().unwrap().profile_id;
    let none = deltos_identity::ProfileChange { roles: Some(vec![]), ..Default::default() };
    assert!(matches!(b.reg.update_profile(&https(), &a, &me, &none), Err(Error::Invalid(_))));
    let guest = deltos_identity::ProfileChange { roles: Some(vec![Grant { role: "guest".into(), scope: None }]), ..Default::default() };
    let tid = b.reg.session(&t).unwrap().unwrap().profile_id;
    assert!(matches!(b.reg.update_profile(&https(), &a, &tid, &guest), Err(Error::Invalid(_))));
    // a second admin made from a composed role, then the first may step down
    b.reg.put_role(&https(), &a, "keeper", &["admin.console".into()]).unwrap();
    let keep = deltos_identity::ProfileChange { roles: Some(vec![Grant { role: "keeper".into(), scope: None }]), ..Default::default() };
    b.reg.update_profile(&https(), &a, &tid, &keep).unwrap();
    // ...but taking admin.console out of the only bundle that gives it back is refused
    let plain = deltos_identity::ProfileChange { roles: Some(vec![Grant { role: "teacher".into(), scope: Some("5a".into()) }]), ..Default::default() };
    b.reg.update_profile(&https(), &a, &me, &plain).unwrap();
    assert!(matches!(b.reg.put_role(&https(), &t, "keeper", &[]), Err(Error::Invalid(_))));
}

#[test]
fn removing_a_person_asks_the_password_and_takes_everything_of_theirs() {
    let b = Box_::new();
    let a = b.admin();
    let t = b.teacher("Okafor", "5a");
    let amara = b.student(&t, "Amara", "5a");
    let me = b.reg.session(&a).unwrap().unwrap().profile_id;
    assert_eq!(b.reg.remove_profile(&https(), &a, &amara, None).unwrap_err(), Error::ConfirmationRequired);
    assert_eq!(b.reg.remove_profile(&https(), &a, &amara, Some("wrong")).unwrap_err(), Error::ConfirmationRequired);
    assert!(matches!(b.reg.remove_profile(&https(), &a, &me, Some(&b.admin_pw)), Err(Error::Invalid(_))), "not yourself");
    assert_eq!(b.reg.remove_profile(&https(), &t, &amara, Some("teacher password 1")).unwrap_err(), Error::PermissionDenied);
    let s = b.reg.sign_in_tap(&kiosk(), &amara).unwrap();
    b.reg.remove_profile(&https(), &a, &amara, Some(&b.admin_pw)).unwrap();
    assert!(b.reg.session(&s.session_token).unwrap().is_none(), "their sessions end");
    assert!(b.reg.list_profiles(&https(), &a).unwrap().iter().all(|m| m.profile_id != amara));
    // a name and class change
    let tid = b.reg.session(&t).unwrap().unwrap().profile_id;
    let ch = deltos_identity::ProfileChange {
        display_name: Some("Mrs Okafor".into()),
        class_or_group: Some(None),
        ..Default::default()
    };
    let m = b.reg.update_profile(&https(), &a, &tid, &ch).unwrap();
    assert_eq!((m.display_name.as_str(), m.class_or_group), ("Mrs Okafor", None));
}

#[test]
fn guest_access_is_off_by_default_and_the_admin_turns_it_on_and_off() {
    let b = Box_::new();
    let a = b.admin();
    assert!(!b.reg.guest_access(&https(), &a).unwrap());
    assert!(b.reg.tap_list(&kiosk()).unwrap().iter().all(|e| !e.guest), "no Guest tile while off");
    assert!(b.reg.set_guest_access(&https(), &a, true).unwrap());
    let g = b.reg.tap_list(&kiosk()).unwrap().into_iter().find(|e| e.guest).expect("the Guest tile");
    let s = b.reg.sign_in_tap(&kiosk(), &g.profile_id).unwrap();
    assert!(s.session.guest);
    // a Guest card for walk-in visitors' own phones
    let card = b.reg.issue_guest_card(&https(), &a).unwrap();
    assert_eq!(card.profile_id, g.profile_id);
    let code = card.code.clone();
    let phone = b.reg.sign_in_card(&http(), &code).unwrap();
    // turning it off ends Guest at once, everywhere
    assert!(!b.reg.set_guest_access(&https(), &a, false).unwrap());
    assert!(b.reg.session(&s.session_token).unwrap().is_none());
    assert!(b.reg.session(&phone.session_token).unwrap().is_none());
    assert_eq!(b.reg.sign_in_tap(&kiosk(), &g.profile_id).unwrap_err(), Error::SignInFailed);
    assert_eq!(b.reg.sign_in_card(&http(), &code).unwrap_err(), Error::SignInFailed);
    assert!(b.reg.tap_list(&kiosk()).unwrap().iter().all(|e| !e.guest));
    assert!(b.reg.issue_guest_card(&https(), &a).is_err(), "no Guest card while Guest access is off");
    // on again: the same one Guest, not a second
    b.reg.set_guest_access(&https(), &a, true).unwrap();
    let again = b.reg.tap_list(&kiosk()).unwrap().into_iter().find(|e| e.guest).unwrap();
    assert_eq!(again.profile_id, g.profile_id);
    // only an admin, only over HTTPS
    assert_eq!(b.reg.guest_access(&http(), &a).unwrap_err(), Error::SecureRequired);
    let t = b.teacher("Okafor", "5a");
    assert_eq!(b.reg.set_guest_access(&https(), &t, true).unwrap_err(), Error::PermissionDenied);
    assert_eq!(b.reg.issue_guest_card(&https(), &t).unwrap_err(), Error::PermissionDenied, "a class's teacher cannot");
}

#[test]
fn classes_are_records_the_admin_adds_renames_and_removes() {
    let b = Box_::new();
    let a = b.admin();
    // a class named on a teacher's grant or a student is a record at once
    let t = b.teacher("Okafor", "5a");
    let amara = b.student(&t, "Amara", "5a");
    let k = b.reg.list_classes(&https(), &a).unwrap();
    assert_eq!(k.len(), 1, "{k:?}");
    assert_eq!((k[0].name.as_str(), k[0].members), ("5a", 2), "the teacher is in it too");
    assert_eq!(k[0].staff.iter().map(|s| s.display_name.as_str()).collect::<Vec<_>>(), ["Okafor"]);
    // a new class with no one in it yet; no second with the same name
    let six = b.reg.create_class(&https(), &a, "6b").unwrap();
    assert_eq!((six.members, six.staff.len()), (0, 0));
    assert!(b.reg.create_class(&https(), &a, "6b").is_err());
    for bad in ["", " 7c", "7/c", "x\n"] {
        assert!(b.reg.create_class(&https(), &a, bad).is_err(), "{bad:?}");
    }
    // renaming moves the class's people and its teacher's grant with it
    assert!(b.reg.rename_class(&https(), &a, "5a", "6b").is_err(), "onto another class");
    let r = b.reg.rename_class(&https(), &a, "5a", "Year 5 Acacia").unwrap();
    assert_eq!((r.members, r.staff.len()), (2, 1));
    let t = b.reg.sign_in_password(&https(), "okafor", "teacher password 1").unwrap().session_token;
    assert!(b.reg.holds(&t, "lists.assign", Some("Year 5 Acacia")).unwrap());
    assert!(!b.reg.holds(&t, "lists.assign", Some("5a")).unwrap());
    let m = b.reg.list_members(&https(), &t, "Year 5 Acacia").unwrap();
    assert!(m.iter().any(|m| m.profile_id == amara));
    // only an empty class is removed
    assert!(b.reg.delete_class(&https(), &a, "Year 5 Acacia").is_err());
    b.reg.delete_class(&https(), &a, "6b").unwrap();
    assert!(b.reg.delete_class(&https(), &a, "6b").is_err(), "gone");
    let names: Vec<String> = b.reg.list_classes(&https(), &a).unwrap().into_iter().map(|k| k.name).collect();
    assert_eq!(names, ["Year 5 Acacia"]);
    // only an admin, only over HTTPS
    assert_eq!(b.reg.list_classes(&http(), &a).unwrap_err(), Error::SecureRequired);
    assert_eq!(b.reg.create_class(&https(), &t, "7c").unwrap_err(), Error::PermissionDenied);
    assert_eq!(b.reg.rename_class(&https(), &t, "Year 5 Acacia", "x").unwrap_err(), Error::PermissionDenied);
}

#[test]
fn the_admin_sees_the_secure_sessions_open_now_and_ends_one() {
    let b = Box_::new();
    let a = b.admin();
    let t = b.teacher("Okafor", "5a");
    let list = b.reg.list_secure_sessions(&https(), &a).unwrap();
    assert_eq!(list.password_admins, 1, "one admin: the screen warns");
    assert_eq!(list.lengths.secure_idle_seconds, 30 * 60);
    let names: Vec<_> = list.sessions.iter().map(|s| s.display_name.as_str()).collect();
    assert!(names.contains(&"Okafor"), "{names:?}");
    let mine = list.sessions.iter().find(|s| s.this_session).expect("the admin's own, marked");
    assert_eq!(mine.session_id.len(), 32);
    let theirs = list.sessions.iter().find(|s| s.display_name == "Okafor").unwrap();
    assert!(!theirs.this_session && theirs.ends_at > theirs.last_active);
    // not one's own (that is signing out), not a made-up id
    assert!(matches!(b.reg.end_session(&https(), &a, &mine.session_id).unwrap_err(), Error::Invalid(_)));
    assert!(matches!(b.reg.end_session(&https(), &a, &"0".repeat(32)).unwrap_err(), Error::Invalid(_)));
    assert!(matches!(b.reg.end_session(&https(), &a, "' OR 1=1 --").unwrap_err(), Error::Invalid(_)));
    // ending the teacher's signs them out there at once
    b.reg.end_session(&https(), &a, &theirs.session_id).unwrap();
    assert!(b.reg.session(&t).unwrap().is_none());
    assert!(b.reg.list_secure_sessions(&https(), &a).unwrap().sessions.iter().all(|s| s.display_name != "Okafor"));
    // only an admin, only over HTTPS
    assert_eq!(b.reg.list_secure_sessions(&http(), &a).unwrap_err(), Error::SecureRequired);
    let t2 = b.teacher("Lindqvist", "5b");
    assert_eq!(b.reg.list_secure_sessions(&https(), &t2).unwrap_err(), Error::PermissionDenied);
    assert_eq!(b.reg.end_session(&https(), &t2, &mine.session_id).unwrap_err(), Error::PermissionDenied);
    // the admin still signs in with the password provisioning printed, until
    // they change it themselves
    assert!(b.reg.list_secure_sessions(&https(), &a).unwrap().setup_password);
    b.reg.change_password(&https(), &a, &b.admin_pw, "a password of my own").unwrap();
    let a = b.reg.sign_in_password(&https(), "admin", "a password of my own").unwrap().session_token;
    assert!(!b.reg.list_secure_sessions(&https(), &a).unwrap().setup_password);
}

/// Track E §23.5: damaged data is not a restart case. A register that is not
/// a database, or one SQLite finds corrupt, is refused as `Damaged`, so
/// identityd exits with the status its unit does not restart on.
#[test]
fn a_damaged_register_is_refused_as_damaged_not_retried() {
    let d = tempfile::tempdir().unwrap();
    {
        let r = Register::open(d.path(), "home.deltos.lan").unwrap();
        r.health().unwrap();
    }
    // reopening a healthy register passes its check
    Register::open(d.path(), "home.deltos.lan").unwrap();
    // a page of the table overwritten: SQLite's own check finds it
    let db = d.path().join("identity.sqlite");
    let _ = std::fs::remove_file(d.path().join("identity.sqlite-wal"));
    let _ = std::fs::remove_file(d.path().join("identity.sqlite-shm"));
    let mut bytes = std::fs::read(&db).unwrap();
    assert!(bytes.len() > 8192, "{} bytes", bytes.len());
    for b in &mut bytes[4096..8192] {
        *b = 0xA5;
    }
    std::fs::write(&db, &bytes).unwrap();
    match Register::open(d.path(), "home.deltos.lan") {
        Err(Error::Damaged(_)) => {}
        Err(e) => panic!("expected Damaged, got {e}"),
        Ok(_) => panic!("a damaged register opened"),
    }
    // not a database at all
    std::fs::write(&db, vec![0x42u8; 8192]).unwrap();
    assert!(matches!(Register::open(d.path(), "home.deltos.lan"), Err(Error::Damaged(_))));
}

#[test]
fn add_ons_permissions_join_the_catalogue_seed_their_bundles_once_and_leave_with_them() {
    let b = Box_::new();
    let a = b.admin();
    let perm = |name: &str, seed: &[&str], secure: bool| deltos_identity::register::AppPermission {
        permission: name.into(),
        app: "media-hub".into(),
        summary: "Watch".into(),
        secure_only: secure,
        seed_bundles: seed.iter().map(|s| s.to_string()).collect(),
    };
    let teacher_holds = |p: &str| b.reg.list_roles(&https(), &a).unwrap().into_iter().find(|r| r.name == "teacher").unwrap().permissions.contains(&p.to_string());
    let guest_holds = |p: &str| b.reg.list_roles(&https(), &a).unwrap().into_iter().find(|r| r.name == "guest").unwrap().permissions.contains(&p.to_string());
    b.reg.set_app_permissions(&[perm("media.watch", &["teacher", "student"], false), perm("media.curate", &["teacher", "guest"], true)]).unwrap();
    let cat = b.reg.catalogue(&https(), &a).unwrap();
    assert!(cat.contains(&"media.watch".to_string()) && cat.contains(&"media.curate".to_string()));
    assert!(teacher_holds("media.watch") && teacher_holds("media.curate"));
    assert!(!guest_holds("media.curate"), "Guest never gets a secure-only permission");
    // the admin takes one out of the teacher bundle; sending the list again keeps that
    let keep: Vec<String> = b.reg.list_roles(&https(), &a).unwrap().into_iter().find(|r| r.name == "teacher").unwrap().permissions.into_iter().filter(|p| p != "media.curate").collect();
    b.reg.put_role(&https(), &a, "teacher", &keep).unwrap();
    b.reg.set_app_permissions(&[perm("media.watch", &["teacher", "student"], false), perm("media.curate", &["teacher"], true)]).unwrap();
    assert!(!teacher_holds("media.curate"), "seeded once only");
    // Guest cannot be given an add-on's secure-only permission by hand either
    assert!(b.reg.put_role(&https(), &a, "guest", &["media.curate".to_string()]).is_err());
    // removed with the add-on: out of the catalogue and every bundle
    b.reg.set_app_permissions(&[]).unwrap();
    assert!(!b.reg.catalogue(&https(), &a).unwrap().contains(&"media.watch".to_string()));
    assert!(!teacher_holds("media.watch"));
    // base DeltOS's names are not an add-on's to define
    assert!(b.reg.set_app_permissions(&[perm("admin.console", &[], false)]).is_err());
    assert!(b.reg.set_app_permissions(&[perm("Bad Name", &[], false)]).is_err());
}

#[test]
fn access_answers_what_a_person_may_do_with_no_session_and_never_secure() {
    let b = Box_::new();
    let ta = b.teacher("Okafor", "5a");
    let amara = b.student(&ta, "Amara", "5a");
    let s = b.reg.access(&amara).unwrap().unwrap();
    assert_eq!(s.display_name, "Amara");
    assert_eq!(s.class_or_group.as_deref(), Some("5a"));
    assert!(!s.guest && !s.all_permissions && !s.permissions.is_empty());
    let teacher = b.reg.session(&ta).unwrap().unwrap().profile_id;
    let t = b.reg.access(&teacher).unwrap().unwrap();
    assert!(t.permissions.iter().all(|h| !policy::is_secure_only(&h.permission)), "an app key is never a secure session: {:?}", t.permissions);
    let held = b.reg.session(&ta).unwrap().unwrap();
    assert!(held.permissions.iter().any(|h| policy::is_secure_only(&h.permission)), "the teacher does hold secure-only ones over HTTPS");
    let admin = b.reg.session(&b.admin()).unwrap().unwrap().profile_id;
    assert!(b.reg.access(&admin).unwrap().unwrap().all_permissions);
    assert_eq!(b.reg.access("no-such-person").unwrap(), None);
}

#[test]
fn the_directory_is_everyone_but_guest_as_access_gives_them() {
    let b = Box_::new();
    let ta = b.teacher("Okafor", "5a");
    let amara = b.student(&ta, "Amara", "5a");
    let d = b.reg.directory().unwrap();
    assert!(d.iter().all(|a| !a.guest));
    let a = d.iter().find(|a| a.profile_id == amara).expect("Amara is in it");
    assert_eq!(a.class_or_group.as_deref(), Some("5a"));
    assert_eq!(Some(a), b.reg.access(&amara).unwrap().as_ref());
    assert!(d.iter().all(|a| a.permissions.iter().all(|h| !policy::is_secure_only(&h.permission))));
    assert!(d.len() >= 3, "the admin, the teacher and Amara: {d:?}");
}
