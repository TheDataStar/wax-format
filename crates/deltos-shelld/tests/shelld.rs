//! deltos-shelld end to end: a real `identityd` register on its own socket,
//! shelld on another, and requests made the way `deltd` will make them.
//!
//! Privilege boundary §13's tests that belong to shelld: a connection from
//! anyone but deltd is refused; a request that skipped the box API's checks
//! still cannot get past shelld; a plain or missing session, a missing
//! permission and a missing, reused or mismatched ticket are each refused;
//! every action is in the log with the right person and no secret is.

use std::io::Write;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use deltos_identity::protocol::{self, Callers};
use deltos_identity::Register;
use deltos_shelld::addons::{self, Trust};
use deltos_shelld::client::Client;
use deltos_shelld::drives::DrivesDir;
use deltos_shelld::log::ActionLog;
use deltos_shelld::{Config, NetPaths, Shell};
use serde_json::{json, Value};

fn me() -> u32 {
    unsafe { libc::getuid() }
}


struct Box_ {
    dir: tempfile::TempDir,
    /// identityd as deltd sees it (sign-in, tickets).
    id: deltos_identity::Client,
    shelld: Client,
    admin: String,
    admin_pw: String,
    key: minisign::KeyPair,
    units: Arc<FakeUnits>,
    mounter: Arc<FakeMounter>,
    host: Arc<FakeHost>,
    runtime: Arc<deltos_shelld::runtime::Recorded>,
}

/// iw and ip: the box's own radio (wlan0, the hotspot) and a USB adapter
/// (wlan1) that hears a school's network; connected once joined.
struct FakeRadios;

impl deltos_shelld::wifi::Radios for FakeRadios {
    fn interfaces(&self) -> Result<Vec<String>, String> {
        Ok(vec!["wlan0".into(), "wlan1".into()])
    }
    fn scan(&self, interface: &str) -> Result<String, String> {
        if !self.interfaces()?.iter().any(|i| i == interface) {
            return Err(format!("{interface} is not a Wi-Fi radio on this box"));
        }
        Ok("BSS 02:00:00:00:02:00(on wlan1)\n\tfreq: 2437\n\tcapability: ESS Privacy (0x0411)\n\tsignal: -40.00 dBm\n\tSSID: School WiFi\n\tRSN:\t * Version: 1\n\t\t * Authentication suites: PSK\nBSS 02:00:00:00:03:00(on wlan1)\n\tfreq: 2412\n\tcapability: ESS (0x0401)\n\tsignal: -70.00 dBm\n\tSSID: Cafe\n".into())
    }
    fn link(&self, _: &str) -> Result<String, String> {
        Ok("Connected to 02:00:00:00:02:00 (on wlan1)\n\tSSID: School WiFi\n\tfreq: 2437\n\tsignal: -41 dBm\n".into())
    }
}

/// lsblk, mount and umount: the box's own disk, a FAT stick, an NTFS drive.
#[derive(Default)]
struct FakeMounter {
    calls: std::sync::Mutex<Vec<String>>,
}
impl deltos_shelld::storage::Mounter for FakeMounter {
    fn devices(&self) -> Result<Vec<deltos_shelld::storage::Device>, String> {
        deltos_shelld::storage::parse_lsblk(
            r#"{"blockdevices":[
              {"name":"mmcblk0p2","path":"/dev/mmcblk0p2","fstype":"ext4","label":"root","size":31000000000,"rm":false,"hotplug":false,"mountpoints":["/"]},
              {"name":"sdb1","path":"/dev/sdb1","fstype":"vfat","label":"SCHOOL","size":16000000000,"rm":true,"hotplug":true,"mountpoints":[null]},
              {"name":"sdc1","path":"/dev/sdc1","fstype":"ntfs","label":"WINDOWS","size":500000000000,"rm":false,"hotplug":true,"mountpoints":[null]}]}"#,
        )
    }
    fn mount(&self, device: &str, fstype: &str, options: &str, target: &Path) -> Result<(), String> {
        self.calls.lock().unwrap().push(format!("mount {fstype} {options} {device} {}", target.file_name().unwrap().to_string_lossy()));
        Ok(())
    }
    fn unmount(&self, target: &Path) -> Result<(), String> {
        self.calls.lock().unwrap().push(format!("umount {}", target.file_name().unwrap().to_string_lossy()));
        Ok(())
    }
}

/// systemd, as far as these tests need it.
/// timedatectl, date and systemctl's power verbs: a clock that records.
#[derive(Default)]
struct FakeHost {
    calls: std::sync::Mutex<Vec<String>>,
    ntp_synchronized: std::sync::atomic::AtomicBool,
    /// set_time takes half a second (a job still running when power is asked)
    slow: std::sync::atomic::AtomicBool,
}
impl deltos_shelld::power::Host for FakeHost {
    fn clock(&self) -> Result<deltos_shelld::power::ClockState, String> {
        Ok(deltos_shelld::power::ClockState {
            time_zone: "UTC".into(),
            ntp_synchronized: self.ntp_synchronized.load(std::sync::atomic::Ordering::SeqCst),
            ntp_on: true,
        })
    }
    fn zones(&self) -> Result<Vec<String>, String> {
        Ok(vec!["Africa/Nairobi".into(), "Europe/Lisbon".into(), "UTC".into()])
    }
    fn set_time(&self, unix: i64) -> Result<(), String> {
        // held until the test lets go, so a job is surely still running
        while self.slow.load(std::sync::atomic::Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(10));
        }
        self.calls.lock().unwrap().push(format!("set_time {unix}"));
        Ok(())
    }
    fn set_zone(&self, zone: &str) -> Result<(), String> {
        self.calls.lock().unwrap().push(format!("set_zone {zone}"));
        Ok(())
    }
    fn power(&self, what: deltos_shelld::power::Power) -> Result<(), String> {
        self.calls.lock().unwrap().push(format!("power {what:?}"));
        Ok(())
    }
    fn restart_no_block(&self, units: &[&str]) -> Result<(), String> {
        self.calls.lock().unwrap().push(format!("restart {}", units.join(" ")));
        Ok(())
    }
}

#[derive(Default)]
struct FakeUnits {
    restarted: std::sync::Mutex<Vec<String>>,
}
impl deltos_shelld::services::Units for FakeUnits {
    fn state(&self, unit: &str) -> Result<deltos_shelld::services::UnitState, String> {
        let n = self.restarted.lock().unwrap().iter().filter(|u| *u == unit).count() as u64;
        Ok(deltos_shelld::services::UnitState {
            load: "loaded".into(),
            active: if n == 0 { "failed".into() } else { "active".into() },
            sub: "running".into(),
            restarts: Some(n),
            memory_bytes: Some(15 << 20),
            since_unix: Some(1_800_000_000),
            ..Default::default()
        })
    }
    fn restart(&self, unit: &str) -> Result<(), String> {
        self.restarted.lock().unwrap().push(unit.into());
        Ok(())
    }
    fn log(&self, unit: &str, lines: usize) -> Result<Vec<String>, String> {
        Ok((0..lines.min(3)).map(|i| format!("{unit}: line {i}")).collect())
    }
}

impl Box_ {
    fn root(&self) -> &Path {
        self.dir.path()
    }
    fn sources(&self) -> PathBuf {
        self.root().join("incoming")
    }
    fn log(&self) -> String {
        std::fs::read_to_string(self.root().join("actions.log")).unwrap_or_default()
    }
    fn layout(&self) -> addons::Layout {
        addons::Layout::under(self.root())
    }

    fn act(&self, session: &str, action: &str, args: Value) -> Result<Value, Value> {
        self.shelld.call(&json!({ "call": "act", "action": action, "args": args, "session": session, "over_https": true }))
    }

    fn act_confirmed(&self, session: &str, pw: &str, action: &str, args: Value) -> Result<Value, Value> {
        let d = self.shelld.call(&json!({ "call": "describe", "action": action, "args": args })).unwrap();
        assert_eq!(d["needs_reconfirm"], true, "{action} should ask again");
        let ticket = self.ticket(session, pw, action, d["args_digest"].as_str().unwrap());
        self.shelld.call(&json!({ "call": "act", "action": action, "args": args, "session": session, "over_https": true, "ticket": ticket }))
    }

    fn ticket(&self, session: &str, pw: &str, action: &str, digest: &str) -> String {
        let t = self
            .id
            .call(&json!({ "call": "issue_ticket", "ctx": { "https": true }, "token": session, "password": pw, "action": action, "args_digest": digest }))
            .unwrap();
        t.as_str().unwrap().to_string()
    }

    /// Wait for a job to finish; its last state.
    fn wait(&self, session: &str, job: &Value) -> Value {
        let id = job["job"].as_str().unwrap_or_else(|| panic!("not a job: {job}"));
        let start = Instant::now();
        loop {
            let j = self.shelld.call(&json!({ "call": "job", "job": id, "session": session, "over_https": true })).unwrap();
            let s = j["state"].as_str().unwrap();
            if j["finished_at"].is_u64() {
                return j;
            }
            assert!(start.elapsed() < Duration::from_secs(30), "job stuck in {s}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Write a signed bundle into the incoming folder.
    fn bundle(&self, file: &str, manifest: &str, extra: &[(&str, &[u8])]) {
        self.bundle_with(file, manifest, COMPOSE, extra)
    }

    fn bundle_with(&self, file: &str, manifest: &str, compose: &str, extra: &[(&str, &[u8])]) {
        let mut b = tar::Builder::new(Vec::new());
        let mut add = |name: &str, data: &[u8]| {
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            b.append_data(&mut h, name, data).unwrap();
        };
        add("deltos-app.toml", manifest.as_bytes());
        add("compose.yaml", compose.as_bytes());
        add("images/app.oci.tar", b"an OCI archive");
        add("LICENCE", b"MIT\n");
        for (n, d) in extra {
            add(n, d);
        }
        let bytes = b.into_inner().unwrap();
        self.write_signed(file, &bytes);
    }

    fn write_signed(&self, file: &str, bytes: &[u8]) {
        std::fs::create_dir_all(self.sources()).unwrap();
        std::fs::write(self.sources().join(file), bytes).unwrap();
        let sig = minisign::sign(Some(&self.key.pk), &self.key.sk, std::io::Cursor::new(bytes), None, None).unwrap();
        std::fs::write(self.sources().join(format!("{file}.minisig")), sig.into_string()).unwrap();
    }
}

/// The Compose file every test bundle carries: one service, watched, on
/// one port, with one volume (docs/addon-platform.md §4).
const COMPOSE: &str = r#"volumes:
  files:
services:
  app:
    image: app
    command: ["/bin/busybox", "httpd", "-f", "-p", "8080"]
    ports: ["8080"]
    volumes: ["files:/srv"]
    healthcheck:
      test: ["CMD", "/bin/busybox", "wget", "-q", "-O", "/dev/null", "http://127.0.0.1:8080/"]
"#;

fn manifest(id: &str, version: &str, evidence: &str) -> String {
    let res = if evidence == "open" {
        "evidence = \"open\"\narch = \"any\"".to_string()
    } else {
        format!("evidence = \"{evidence}\"\nmin_ram_bytes = 67108864\nmin_storage_bytes = 1048576\narch = \"any\"\nbasis = \"test\"")
    };
    format!(
        r#"schema = 1
id = "{id}"
name = "Test notes"
version = "{version}"
kind = "addon"
summary = "A test add-on."
licence = "MIT"
min_profile = "classroom"
depends = ["platform"]

[resources]
{res}

[run]
form = "compose"
entry = "compose.yaml"
listens = [{{ port = 8080, proto = "tcp", bind = "loopback" }}]

[reach]
host = "{id}"
requires = ["{id}.read"]

[[defines]]
name = "{id}.read"
summary = "Read the notes"
seed_bundles = ["teacher"]

[sign_in]
method = "forward_auth"

[health]
probe = "compose"
target = "app"

[backup]
paths = ["/var/lib/deltos/apps/{id}/"]
"#
    )
}

fn start_with(deltd_uids: Vec<u32>, trust: Option<bool>) -> Box_ {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let reg = Arc::new(Register::open(&root.join("identity"), "home.deltos.lan").unwrap());
    let (_, admin_pw) = reg.provision_first_admin("Admin", "admin").unwrap();
    // one socket each way: my uid is "deltd" on one and "shelld" on the other
    let id_deltd = root.join("id-deltd.sock");
    let id_shelld = root.join("id-shelld.sock");
    let (r1, r2) = (Arc::clone(&reg), Arc::clone(&reg));
    let l1 = UnixListener::bind(&id_deltd).unwrap();
    let l2 = UnixListener::bind(&id_shelld).unwrap();
    std::thread::spawn(move || protocol::serve(l1, r1, Callers { deltd: vec![me()], shelld: vec![] }));
    std::thread::spawn(move || protocol::serve(l2, r2, Callers { deltd: vec![], shelld: vec![me()] }));

    // the network: a hotspot box
    let net_reg = root.join("registry.sqlite");
    let mut nr = deltos_net::Registry::open(&net_reg).unwrap();
    nr.set_settings(&deltos_net::Settings {
        mode: deltos_net::Mode::Hotspot { interface: "wlan0".into(), box_address: "10.42.0.1".parse().unwrap(), prefix_len: 24 },
        uplink_interface: Some("eth0".into()),
        upstream_dns: vec![],
        uplink_sharing: false,
    })
    .unwrap();
    drop(nr);

    // the box's own measurement (contract §9)
    let layout = addons::Layout::under(root);
    std::fs::create_dir_all(layout.capability.parent().unwrap()).unwrap();
    std::fs::write(
        &layout.capability,
        json!({ "profile": "classroom", "ram_bytes": 8u64 << 30, "storage_bytes": 64u64 << 30, "arch": "x86_64", "gpu": "none", "os_ram_bytes": 300u64 << 20 }).to_string(),
    )
    .unwrap();

    let key = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
    let trust = match trust {
        Some(true) => Trust::from_base64(&key.pk.to_base64()).unwrap(),
        Some(false) => Trust::from_base64(&minisign::KeyPair::generate_unencrypted_keypair().unwrap().pk.to_base64()).unwrap(),
        None => Trust::none(),
    };
    // the base services a box runs, by their real manifests
    std::fs::create_dir_all(&layout.programs).unwrap();
    // (only home: an unmeasured one would change every add-on's fit check)
    let src = format!("{}/../../system/apps/home.toml", env!("CARGO_MANIFEST_DIR"));
    std::fs::copy(src, layout.programs.join("home.toml")).unwrap();
    let units = Arc::new(FakeUnits::default());
    let mounter = Arc::new(FakeMounter::default());
    let host = Arc::new(FakeHost::default());
    std::fs::create_dir_all(root.join("drives")).unwrap();
    let runtime = Arc::new(deltos_shelld::runtime::Recorded::default());
    let cfg = Config {
        identityd: deltos_identity::Client::with_connections(&id_shelld, 2),
        log: ActionLog::open(&root.join("actions.log")).unwrap(),
        deltd_uids,
        net: NetPaths { registry: net_reg, settings: deltos_net::Layout::new(root.join("run-network")) },
        backup: deltos_backup::Layout::at(&root.join("var/lib/deltos")),
        addons: layout,
        addon_folders: vec![("incoming".into(), root.join("incoming"))],
        drives: DrivesDir(root.join("drives")),
        trust,
        packs: deltos_shelld::packs::Layout::under(root),
        pack_trust: deltos_shelld::packs::Trust::none(),
        pack_check: deltos_shelld::packs::Helper { program: env!("CARGO_BIN_EXE_deltos-pack-check").into(), user: None },
        pack_data_owner: None,
        pack_folders: vec![],
        units: Arc::clone(&units) as Arc<dyn deltos_shelld::services::Units>,
        mounter: Arc::clone(&mounter) as Arc<dyn deltos_shelld::storage::Mounter>,
        host: Arc::clone(&host) as Arc<dyn deltos_shelld::power::Host>,
        updates: deltos_shelld::updates::Layout::under(root),
        update_trust: deltos_shelld::updates::Trust::from_base64(&key.pk.to_base64()).unwrap(),
        update_folders: vec![("incoming".into(), root.join("incoming"))],
        vitals_root: root.join("no-proc"),
        health_db: Some(root.join("health.sqlite")),
        runtime: runtime.clone(),
        radios: Arc::new(FakeRadios),
    };
    let shell = Shell::new(cfg, Box::new(deltos_backup::restore::NoServices));
    let _ = &runtime;
    let sock = root.join("shelld.sock");
    let l = UnixListener::bind(&sock).unwrap();
    std::thread::spawn(move || deltos_shelld::serve(l, shell));

    let id = deltos_identity::Client::with_connections(&id_deltd, 2);
    let admin = sign_in(&id, "admin", &admin_pw, true);
    Box_ { shelld: Client::new(&sock), id, admin, admin_pw, key, dir, units, mounter, host, runtime }
}

fn start() -> Box_ {
    let b = start_with(vec![me()], Some(true));
    platform(&b);
    b
}

fn sign_in(id: &deltos_identity::Client, name: &str, pw: &str, https: bool) -> String {
    let s = id
        .call(&json!({ "call": "sign_in_password", "ctx": { "https": https, "peer": "10.42.0.9" }, "sign_in_name": name, "password": pw }))
        .unwrap();
    s["session_token"].as_str().unwrap().to_string()
}

/// Every compose add-on stands on the platform add-on (G1 + G2): install
/// the real draft manifest's bundle first.
fn platform(b: &Box_) {
    let m = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../deltos-apps/addons/platform.toml")).unwrap();
    b.bundle("platform-0.1.0.deltos-addon", &m, &[]);
    let j = b.act(&b.admin, "install_addon", json!({ "source": "incoming/platform-0.1.0.deltos-addon", "id": "platform", "version": "0.1.0" })).unwrap();
    let j = b.wait(&b.admin, &j);
    assert_eq!(j["state"], "done", "{j}");
}

fn code(r: Result<Value, Value>) -> String {
    match r {
        Ok(v) => panic!("expected a refusal, got {v}"),
        Err(e) => e["code"].as_str().unwrap().to_string(),
    }
}

#[test]
fn a_caller_that_is_not_deltd_is_disconnected() {
    let b = start_with(vec![me().wrapping_add(1)], Some(true));
    let e = b.shelld.call(&json!({ "call": "list", "listing": "actions" }));
    assert_eq!(e.unwrap_err()["code"], "unavailable");
}

#[test]
fn every_check_refuses_on_its_own() {
    let b = start();
    let args = json!({ "name": "printer.deltos.lan", "target": "10.42.0.20", "requested_by": "p1" });
    // no live session
    assert_eq!(code(b.act(&"0".repeat(64), "approve_name", args.clone())), "not_signed_in");
    // the right session over plain HTTP (a box API that forgot to check)
    let r = b.shelld.call(&json!({ "call": "act", "action": "approve_name", "args": args, "session": b.admin, "over_https": false }));
    assert_eq!(code(r), "secure_connection_required");
    // a secure session without the permission: a teacher
    b.id.call(&json!({ "call": "create_profile", "ctx": { "https": true }, "token": b.admin, "profile": {
        "display_name": "Teacher", "kind": "passworded", "sign_in_name": "teacher", "password": "teacher-password-1",
        "roles": [{ "role": "teacher" }] } }))
        .unwrap();
    let teacher = sign_in(&b.id, "teacher", "teacher-password-1", true);
    assert_eq!(code(b.act(&teacher, "approve_name", args.clone())), "permission_denied");
    assert_eq!(code(b.act(&teacher, "remove_addon", json!({ "id": "notes", "keep_data": true }))), "permission_denied");
    // not on the list; on the list but not built; an argument outside the shape
    assert_eq!(code(b.act(&b.admin, "run_command", json!({ "cmd": "id" }))), "invalid_request");
    let e = b.act(&b.admin, "pair_box", json!({})).unwrap_err();
    assert!(e["detail"].as_str().unwrap().contains("not built yet"), "{e}");
    let mut extra = args.clone();
    extra["also"] = json!(1);
    assert_eq!(code(b.act(&b.admin, "approve_name", extra)), "invalid_request");
    // and the admin, over HTTPS, may
    b.act(&b.admin, "approve_name", args).unwrap();
    let names = std::fs::read_to_string(b.root().join("run-network/names.d/names")).unwrap_or_default();
    assert!(names.contains("printer"), "{names}");
    // every one of those is in the log, with who asked
    let log = b.log();
    let results: Vec<&str> = ["not_signed_in", "secure_connection_required", "permission_denied", "invalid_request", "ok"].to_vec();
    let approve: Vec<_> = log.lines().filter(|l| l.contains("\"action\":\"approve_name\"")).collect();
    assert_eq!(approve.len(), 5, "{log}");
    for r in results {
        assert!(approve.iter().any(|l| l.contains(&format!("\"result\":\"{r}\""))), "{r} not logged:\n{log}");
    }
    assert!(approve[2].contains("\"by\":\"") && !approve[2].contains("\"by\":\"unknown\""), "the teacher is named: {}", approve[2]);
    assert!(log.contains("\"action\":\"run_command\"") && log.contains("\"action\":\"pair_box\""));
}

#[test]
fn a_ticket_works_once_for_exactly_its_action_and_arguments() {
    let b = start();
    let on = json!({ "on": true });
    // asks again: no ticket, refused
    assert_eq!(code(b.act(&b.admin, "set_uplink_sharing", on.clone())), "confirmation_required");
    // a ticket for other arguments
    let off_digest = b.shelld.call(&json!({ "call": "describe", "action": "set_uplink_sharing", "args": { "on": false } })).unwrap();
    let t = b.ticket(&b.admin, &b.admin_pw, "set_uplink_sharing", off_digest["args_digest"].as_str().unwrap());
    let r = b.shelld.call(&json!({ "call": "act", "action": "set_uplink_sharing", "args": on, "session": b.admin, "over_https": true, "ticket": t }));
    assert_eq!(code(r), "confirmation_required");
    // the right one, then the same one again
    let d = b.shelld.call(&json!({ "call": "describe", "action": "set_uplink_sharing", "args": on })).unwrap();
    let t = b.ticket(&b.admin, &b.admin_pw, "set_uplink_sharing", d["args_digest"].as_str().unwrap());
    let req = json!({ "call": "act", "action": "set_uplink_sharing", "args": on, "session": b.admin, "over_https": true, "ticket": t });
    b.shelld.call(&req).unwrap();
    assert_eq!(code(b.shelld.call(&req)), "confirmation_required");
}

#[test]
fn no_secret_reaches_the_log() {
    let b = start();
    let pass = "a backup passphrase 9";
    // no drive is mounted, so it fails, but it is logged either way
    let j = b.act(&b.admin, "start_backup", json!({ "drive": "usb1", "passphrase": pass })).unwrap();
    let j = b.wait(&b.admin, &j);
    assert_eq!(j["state"], "failed", "{j}");
    let wifi = "hotspot password 7";
    let r = b.act_confirmed(&b.admin, &b.admin_pw, "configure_ap", json!({ "ssid": "Library", "passphrase": wifi, "country": "KE", "channel": 6 }));
    r.unwrap();
    let log = b.log();
    assert!(!log.contains(pass) && !log.contains(wifi) && !log.contains(&b.admin_pw), "{log}");
    assert!(log.contains("[redacted]"));
    assert!(log.contains("configure_ap"));
}

#[test]
fn the_box_joins_a_school_network_on_its_second_radio() {
    let b = start();
    let list = |listing: &str, extra: Value| {
        let mut req = json!({ "call": "list", "listing": listing, "session": b.admin, "over_https": true });
        for (k, v) in extra.as_object().unwrap() {
            req[k] = v.clone();
        }
        b.shelld.call(&req)
    };
    let w = list("wifi", json!({})).unwrap();
    assert_eq!(w["can_join"], true, "{w}");
    assert_eq!(w["radios"], json!([{ "interface": "wlan0", "role": "hotspot" }, { "interface": "wlan1", "role": "free" }]));
    assert!(w["joined"].is_null());
    // the hotspot's radio is never scanned or joined on; an unknown one neither
    assert_eq!(code(list("wifi_scan", json!({ "name": "wlan0" }))), "invalid_request");
    assert_eq!(code(list("wifi_scan", json!({ "name": "wlan9" }))), "invalid_request");
    let sc = list("wifi_scan", json!({ "name": "wlan1" })).unwrap();
    assert_eq!(sc["networks"][0]["ssid"], "School WiFi");
    assert_eq!(sc["networks"][0]["security"], "wpa2");
    assert_eq!(sc["networks"][1]["security"], "open");
    // join: asks again; an interface that is not a radio here is refused
    let pass = "school wifi pass 3";
    let join = |iface: &str| json!({ "interface": iface, "ssid": "School WiFi", "security": "wpa2", "passphrase": pass });
    assert_eq!(code(b.act(&b.admin, "join_network", join("wlan1"))), "confirmation_required");
    assert_eq!(code(b.act_confirmed(&b.admin, &b.admin_pw, "join_network", join("eth9"))), "invalid_request");
    b.act_confirmed(&b.admin, &b.admin_pw, "join_network", join("wlan1")).unwrap();
    let conf = std::fs::read_to_string(b.root().join("run-network/wpa_supplicant.conf")).unwrap();
    assert!(conf.contains(&format!("psk=\"{pass}\"")));
    std::fs::write(b.root().join("run-network/uplink-state"), "address=192.168.5.23/24\nrouter=192.168.5.1\n").unwrap();
    let w = list("wifi", json!({})).unwrap();
    assert_eq!(w["joined"]["ssid"], "School WiFi", "{w}");
    assert_eq!(w["joined"]["connected"], true);
    assert_eq!(w["joined"]["address"], "192.168.5.23/24");
    assert!(w["joined"].get("passphrase").is_none());
    assert_eq!(w["radios"][1]["role"], "uplink");
    // leaving asks nothing again and forgets it
    b.act(&b.admin, "leave_network", json!({})).unwrap();
    assert!(!b.root().join("run-network/wpa_supplicant.conf").exists());
    assert!(list("wifi", json!({})).unwrap()["joined"].is_null());
    let log = b.log();
    assert!(!log.contains(pass), "{log}");
    assert!(log.contains("join_network interface=wlan1") && log.contains("passphrase=[redacted]"), "{log}");
}

#[test]
fn an_add_on_whose_compose_file_asks_for_power_or_cannot_run_is_not_installed() {
    let b = start();
    let lay = b.layout();
    // a Compose file asking for the box's powers: refused before anything is placed
    let bad = COMPOSE.replace("    image: app\n", "    image: app\n    privileged: true\n");
    let mut t = tar::Builder::new(Vec::new());
    for (n, d) in [("deltos-app.toml", manifest("notes", "0.1.0", "provisional")), ("compose.yaml", bad), ("LICENCE", "MIT\n".into()), ("images/app.oci.tar", "x".into())] {
        let mut h = tar::Header::new_gnu();
        h.set_size(d.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        t.append_data(&mut h, n, d.as_bytes()).unwrap();
    }
    b.write_signed("notes-0.1.0.deltos-addon", &t.into_inner().unwrap());
    let j = b.wait(&b.admin, &b.act(&b.admin, "install_addon", json!({ "source": "incoming/notes-0.1.0.deltos-addon", "id": "notes", "version": "0.1.0" })).unwrap());
    assert!(j["error"]["detail"].as_str().unwrap().contains("privileged is refused"), "{j}");
    assert!(!lay.programs.join("notes").exists() && !addons::Register::load(&lay).unwrap().apps.contains_key("notes"));
    assert!(!b.runtime.calls().iter().any(|c| c.contains("notes")), "nothing loaded or started");

    // reached at notes.deltos.lan, but no service publishes the port the
    // manifest names (docs/addon-platform.md §8)
    b.bundle("notes-0.1.0.deltos-addon", &manifest("notes", "0.1.0", "provisional").replace("port = 8080", "port = 9090"), &[]);
    let j = b.wait(&b.admin, &b.act(&b.admin, "install_addon", json!({ "source": "incoming/notes-0.1.0.deltos-addon", "id": "notes", "version": "0.1.0" })).unwrap());
    assert!(j["error"]["detail"].as_str().unwrap().contains("no service publishes port 9090"), "{j}");
    assert!(!lay.programs.join("notes").exists());

    // one that cannot start is taken back out whole
    b.bundle("notes-0.1.0.deltos-addon", &manifest("notes", "0.1.0", "provisional"), &[]);
    *b.runtime.fail_on.lock().unwrap() = Some("start deltos-addon-notes".into());
    let j = b.wait(&b.admin, &b.act(&b.admin, "install_addon", json!({ "source": "incoming/notes-0.1.0.deltos-addon", "id": "notes", "version": "0.1.0" })).unwrap());
    assert_eq!(j["state"], "failed", "{j}");
    assert!(!lay.programs.join("notes").exists() && !addons::Register::load(&lay).unwrap().apps.contains_key("notes"));
    assert!(!lay.units.join("deltos-addon-notes-app.service").exists());
    let calls = b.runtime.calls();
    assert!(calls.iter().any(|c| c == "stop deltos-addon-notes-app.service") && calls.iter().any(|c| c == "rmi localhost/deltos/notes/app:0.1.0"), "{calls:?}");
}

#[test]
fn an_add_on_installs_updates_rolls_back_stops_and_is_removed() {
    let b = start();
    b.bundle("notes-0.1.0.deltos-addon", &manifest("notes", "0.1.0", "provisional"), &[("images/app.tar", b"oci")]);
    let l = b.shelld.call(&json!({ "call": "list", "listing": "addon_sources", "session": b.admin, "over_https": true })).unwrap();
    assert_eq!(l["bundles"][0]["source"], "incoming/notes-0.1.0.deltos-addon", "{l}");
    assert_eq!(l["bundles"][0]["signed"], true);
    // named by its file, so Box settings can offer it without anyone typing
    assert_eq!((l["bundles"][0]["id"].as_str(), l["bundles"][0]["version"].as_str()), (Some("notes"), Some("0.1.0")));
    for (file, want) in [
        ("x-2d-viewer-1.0.deltos-addon", Some(("x-2d-viewer", "1.0"))),
        ("notes-0.2.0-rc1.deltos-addon", Some(("notes", "0.2.0-rc1"))),
        ("notes.deltos-addon", None),
        ("-1.0.deltos-addon", None),
    ] {
        let got = addons::named_in_file(file);
        assert_eq!(got.as_ref().map(|(a, b)| (a.as_str(), b.as_str())), want, "{file}");
    }

    let j = b.act(&b.admin, "install_addon", json!({ "source": "incoming/notes-0.1.0.deltos-addon", "id": "notes", "version": "0.1.0" })).unwrap();
    let j = b.wait(&b.admin, &j);
    assert_eq!(j["state"], "done", "{j}");
    assert_eq!(j["result"]["verdict"], "fits_estimated");
    let lay = b.layout();
    assert!(lay.programs.join("notes/0.1.0/images/app.tar").is_file());
    assert!(lay.data.join("notes").is_dir());
    // it runs (docs/addon-platform.md): its image loaded under the box's own
    // tag, its network, a unit written and started, the firewall keeping it
    // off the internet, a loopback port, its volume's folder
    let unit = std::fs::read_to_string(lay.units.join("deltos-addon-notes-app.service")).unwrap();
    assert!(unit.contains("\"--publish=127.0.0.1:30000:8080/tcp\"") && unit.contains("localhost/deltos/notes/app:0.1.0"), "{unit}");
    assert!(lay.data.join("notes/data/files").is_dir());
    let calls = b.runtime.calls();
    for want in ["load localhost/deltos/notes/app:0.1.0", "network deltos-notes dla", "firewall 1", "reload", "start deltos-addon-notes-app.service"] {
        assert!(calls.iter().any(|c| c.starts_with(want)), "{want}: {calls:?}");
    }
    let r = addons::Register::load(&lay).unwrap();
    assert_eq!(r.apps["notes"].ports.get("app"), Some(&30000));
    assert!(std::fs::read_to_string(&lay.firewall).unwrap().contains(" drop"));
    // deltd proxies notes.deltos.lan to it (docs/addon-platform.md §8)
    let routes = deltos_apps::routes::read(&lay.routes).unwrap();
    let n = routes.by_host("notes").cloned().expect("a route for notes");
    assert_eq!((n.id.as_str(), n.port, n.running, n.requires.clone(), n.permissions.clone()), ("notes", 30000, true, vec!["notes.read".to_string()], vec!["notes.read".to_string()]));
    // identityd hears its permission, put in the bundle its manifest names
    let teacher_holds = || {
        let roles = b.id.call(&json!({ "call": "list_roles", "ctx": { "https": true }, "token": b.admin })).unwrap();
        roles.as_array().unwrap().iter().find(|r| r["name"] == "teacher").unwrap()["permissions"].as_array().unwrap().contains(&json!("notes.read"))
    };
    assert!(teacher_holds(), "the teacher bundle holds notes.read");
    // its service restarts by the name the listing gives it, and its log reads
    let j = b.wait(&b.admin, &b.act(&b.admin, "restart_service", json!({ "name": "notes/app" })).unwrap());
    assert_eq!(j["state"], "done", "{j}");
    assert!(b.units.restarted.lock().unwrap().contains(&"deltos-addon-notes-app.service".to_string()));
    let l = b.shelld.call(&json!({ "call": "list", "listing": "service_log", "name": "notes/app", "session": b.admin, "over_https": true })).unwrap();
    assert_eq!(l["lines"][0], "deltos-addon-notes-app.service: line 0");
    // never a unit the box did not write
    let j = b.wait(&b.admin, &b.act(&b.admin, "restart_service", json!({ "name": "notes/other" })).unwrap());
    assert_eq!(j["state"], "failed");
    assert_eq!(code(b.act(&b.admin, "restart_service", json!({ "name": "notes/a/b" }))), "invalid_request");
    // Health and services lists it beside the base services
    let sv = b.shelld.call(&json!({ "call": "list", "listing": "services", "session": b.admin, "over_https": true })).unwrap();
    let row = sv["services"].as_array().unwrap().iter().find(|s| s["name"] == "notes/app").cloned();
    assert_eq!(row.as_ref().map(|r| (r["unit"].clone(), r["kind"].clone())), Some((json!("deltos-addon-notes-app.service"), json!("addon"))), "{sv}");
    assert!(!lay.programs.join(".staging").read_dir().unwrap().any(|_| true), "staging is left empty");
    // installing it again is refused: update it instead
    let j = b.act(&b.admin, "install_addon", json!({ "source": "incoming/notes-0.1.0.deltos-addon", "id": "notes", "version": "0.1.0" })).unwrap();
    assert_eq!(b.wait(&b.admin, &j)["error"]["code"], "invalid_request");

    // update, then go back
    b.bundle("notes-0.2.0.deltos-addon", &manifest("notes", "0.2.0", "provisional"), &[]);
    let j = b.act(&b.admin, "update_addon", json!({ "source": "incoming/notes-0.2.0.deltos-addon", "id": "notes", "version": "0.2.0" })).unwrap();
    assert_eq!(b.wait(&b.admin, &j)["state"], "done");
    let apps = b.shelld.call(&json!({ "call": "list", "listing": "addons", "session": b.admin, "over_https": true })).unwrap();
    let notes = apps["apps"].as_array().unwrap().iter().find(|a| a["id"] == "notes").unwrap().clone();
    assert_eq!((notes["version"].as_str(), notes["previous"].as_str()), (Some("0.2.0"), Some("0.1.0")));
    assert_eq!(notes["host"], "notes.deltos.lan", "Box settings shows where it opens");
    // going back starts the kept version and waits for its health check: a job
    let j = b.act(&b.admin, "roll_back_addon", json!({ "id": "notes", "version": "0.1.0" })).unwrap();
    assert_eq!(b.wait(&b.admin, &j)["state"], "done");
    assert_eq!(addons::Register::load(&lay).unwrap().apps["notes"].version, "0.1.0");

    assert!(b.runtime.calls().iter().any(|c| c == "load localhost/deltos/notes/app:0.2.0"));
    assert!(std::fs::read_to_string(lay.units.join("deltos-addon-notes-app.service")).unwrap().contains("app:0.1.0"), "the unit runs the version gone back to");
    assert_eq!(addons::Register::load(&lay).unwrap().apps["notes"].ports.get("app"), Some(&30000), "a service keeps its port");

    // stop it
    b.act(&b.admin, "set_addon_running", json!({ "id": "notes", "on": false })).unwrap();
    assert!(!addons::Register::load(&lay).unwrap().apps["notes"].wanted_running);
    assert_eq!(b.runtime.calls().last().map(String::as_str), Some("stop deltos-addon-notes-app.service"));
    assert!(!deltos_apps::routes::read(&lay.routes).unwrap().by_host("notes").unwrap().running, "a stopped add-on's route says so");

    // the platform cannot go while notes stands on it
    let r = b.act_confirmed(&b.admin, &b.admin_pw, "remove_addon", json!({ "id": "platform", "keep_data": true })).unwrap_err();
    assert!(r["detail"].as_str().unwrap().contains("needed by notes"), "{r}");

    // removing asks again; keeping its data leaves the data folder
    std::fs::write(lay.data.join("notes/note.txt"), "kept").unwrap();
    assert_eq!(code(b.act(&b.admin, "remove_addon", json!({ "id": "notes", "keep_data": true }))), "confirmation_required");
    b.act_confirmed(&b.admin, &b.admin_pw, "remove_addon", json!({ "id": "notes", "keep_data": true })).unwrap();
    assert!(!lay.programs.join("notes").exists());
    assert!(lay.data.join("notes/note.txt").is_file());
    assert!(!lay.units.join("deltos-addon-notes-app.service").exists());
    let calls = b.runtime.calls();
    assert!(calls.iter().any(|c| c == "network-rm deltos-notes") && calls.iter().any(|c| c == "rmi localhost/deltos/notes/app:0.1.0"), "{calls:?}");
    assert!(!addons::Register::load(&lay).unwrap().apps.contains_key("notes"));
    assert!(deltos_apps::routes::read(&lay.routes).unwrap().apps.is_empty(), "no route once removed");
    assert!(!teacher_holds(), "its permission leaves with it");

    // put back, then removed with its data
    let j = b.act(&b.admin, "install_addon", json!({ "source": "incoming/notes-0.2.0.deltos-addon", "id": "notes", "version": "0.2.0" })).unwrap();
    assert_eq!(b.wait(&b.admin, &j)["state"], "done");
    b.act_confirmed(&b.admin, &b.admin_pw, "remove_addon", json!({ "id": "notes", "keep_data": false })).unwrap();
    assert!(!lay.data.join("notes").exists());

    let log = b.log();
    for a in ["install_addon", "update_addon", "roll_back_addon", "set_addon_running", "remove_addon"] {
        assert!(log.lines().any(|l| l.contains(a) && l.contains("\"result\":\"ok\"")), "{a} missing from the log:\n{log}");
    }
}

#[test]
fn a_bundle_that_is_not_signed_by_the_key_is_never_installed() {
    let install = |b: &Box_, file: &str| {
        let j = b.act(&b.admin, "install_addon", json!({ "source": format!("incoming/{file}"), "id": "notes", "version": "0.1.0" })).unwrap();
        b.wait(&b.admin, &j)
    };
    // signed by another key
    let b = start_with(vec![me()], Some(false));
    b.bundle("notes-0.1.0.deltos-addon", &manifest("notes", "0.1.0", "provisional"), &[]);
    assert_eq!(install(&b, "notes-0.1.0.deltos-addon")["state"], "failed_signature");
    // no key on the box at all
    let b = start_with(vec![me()], None);
    b.bundle("notes-0.1.0.deltos-addon", &manifest("notes", "0.1.0", "provisional"), &[]);
    assert_eq!(install(&b, "notes-0.1.0.deltos-addon")["state"], "failed_signature");
    // the right key, but changed after signing
    let b = start();
    b.bundle("notes-0.1.0.deltos-addon", &manifest("notes", "0.1.0", "provisional"), &[]);
    let p = b.sources().join("notes-0.1.0.deltos-addon");
    std::fs::OpenOptions::new().append(true).open(&p).unwrap().write_all(b"x").unwrap();
    assert_eq!(install(&b, "notes-0.1.0.deltos-addon")["state"], "failed_signature");
    // no signature beside it
    b.bundle("notes-0.1.0.deltos-addon", &manifest("notes", "0.1.0", "provisional"), &[]);
    std::fs::remove_file(b.sources().join("notes-0.1.0.deltos-addon.minisig")).unwrap();
    assert_eq!(install(&b, "notes-0.1.0.deltos-addon")["state"], "failed_signature");
    assert!(!addons::Register::load(&b.layout()).unwrap().apps.contains_key("notes"));
}

#[test]
fn a_signed_bundle_still_cannot_write_outside_itself() {
    let b = start();
    let raw = |name: &str, kind: tar::EntryType, data: &[u8], link: Option<&str>| {
        let mut out = tar::Builder::new(Vec::new());
        let m = manifest("notes", "0.1.0", "provisional");
        for (n, d) in [("deltos-app.toml", m.as_bytes()), ("compose.yaml", b"x".as_slice()), ("LICENCE", b"MIT".as_slice())] {
            let mut h = tar::Header::new_gnu();
            h.set_size(d.len() as u64);
            h.set_cksum();
            out.append_data(&mut h, n, d).unwrap();
        }
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(kind);
        h.set_size(data.len() as u64);
        // write the name raw, so the builder cannot refuse it for us
        let bytes = name.as_bytes();
        h.as_old_mut().name[..bytes.len()].copy_from_slice(bytes);
        if let Some(l) = link {
            h.set_link_name(l).unwrap();
        }
        h.set_cksum();
        out.append(&h, data).unwrap();
        out.into_inner().unwrap()
    };
    let cases = [
        ("../escape", tar::EntryType::Regular, None),
        ("link", tar::EntryType::Symlink, Some("/etc/passwd")),
        ("dev", tar::EntryType::Char, None),
    ];
    for (name, kind, link) in cases {
        b.write_signed("notes-0.1.0.deltos-addon", &raw(name, kind, b"", link));
        let j = b.act(&b.admin, "install_addon", json!({ "source": "incoming/notes-0.1.0.deltos-addon", "id": "notes", "version": "0.1.0" })).unwrap();
        let j = b.wait(&b.admin, &j);
        assert_eq!(j["error"]["code"], "invalid_request", "{name}: {j}");
    }
    assert!(!b.layout().programs.join("escape").exists() && !b.root().join("usr/lib/deltos/escape").exists());
    assert!(!addons::Register::load(&b.layout()).unwrap().apps.contains_key("notes"));
}

#[test]
fn an_unmeasured_add_on_installs_only_when_the_admin_accepts_it_with_their_password() {
    let b = start();
    b.bundle("notes-0.1.0.deltos-addon", &manifest("notes", "0.1.0", "open"), &[]);
    let args = json!({ "source": "incoming/notes-0.1.0.deltos-addon", "id": "notes", "version": "0.1.0" });
    let j = b.wait(&b.admin, &b.act(&b.admin, "install_addon", args.clone()).unwrap());
    assert_eq!(j["error"]["code"], "confirmation_required", "{j}");
    // accepting it without the password is refused before any job starts
    let mut yes = args.clone();
    yes["accept_unmeasured"] = json!(true);
    assert_eq!(code(b.act(&b.admin, "install_addon", yes.clone())), "confirmation_required");
    let j = b.act_confirmed(&b.admin, &b.admin_pw, "install_addon", yes).unwrap();
    let j = b.wait(&b.admin, &j);
    assert_eq!((j["state"].as_str(), j["result"]["verdict"].as_str()), (Some("done"), Some("cannot_tell")), "{j}");
}

#[test]
fn an_add_on_that_does_not_fit_is_refused_with_its_reasons() {
    let b = start();
    let big = manifest("notes", "0.1.0", "measured").replace("min_ram_bytes = 67108864", "min_ram_bytes = 68719476736");
    b.bundle("notes-0.1.0.deltos-addon", &big, &[]);
    let j = b.act(&b.admin, "install_addon", json!({ "source": "incoming/notes-0.1.0.deltos-addon", "id": "notes", "version": "0.1.0" })).unwrap();
    let j = b.wait(&b.admin, &j);
    assert_eq!(j["error"]["code"], "does_not_fit", "{j}");
    // and the bundle must be the one chosen
    b.bundle("other-0.1.0.deltos-addon", &manifest("notes", "0.1.0", "provisional"), &[]);
    let j = b.act(&b.admin, "install_addon", json!({ "source": "incoming/other-0.1.0.deltos-addon", "id": "other", "version": "0.1.0" })).unwrap();
    assert_eq!(b.wait(&b.admin, &j)["error"]["code"], "invalid_request");
    // a path for a source is refused before anything is read
    let r = b.act(&b.admin, "install_addon", json!({ "source": "../etc/x.deltos-addon", "id": "notes", "version": "0.1.0" }));
    assert_eq!(code(r), "invalid_request");
}

#[test]
fn another_person_cannot_read_someone_s_job() {
    let b = start();
    b.bundle("notes-0.1.0.deltos-addon", &manifest("notes", "0.1.0", "provisional"), &[]);
    let j = b.act(&b.admin, "install_addon", json!({ "source": "incoming/notes-0.1.0.deltos-addon", "id": "notes", "version": "0.1.0" })).unwrap();
    b.wait(&b.admin, &j);
    let other = sign_in(&b.id, "admin", &b.admin_pw, true);
    // same person, new session: fine
    b.shelld.call(&json!({ "call": "job", "job": j["job"], "session": other, "over_https": true })).unwrap();
    b.id.call(&json!({ "call": "create_profile", "ctx": { "https": true }, "token": b.admin, "profile": {
        "display_name": "Second admin", "kind": "passworded", "sign_in_name": "admin2", "password": "second-admin-pass",
        "roles": [{ "role": "admin" }] } }))
        .unwrap();
    let a2 = sign_in(&b.id, "admin2", "second-admin-pass", true);
    let r = b.shelld.call(&json!({ "call": "job", "job": j["job"], "session": a2, "over_https": true }));
    assert_eq!(code(r), "invalid_request");
}

#[test]
fn health_and_services_list_every_base_service_and_restart_one_by_name() {
    let b = start();
    let l = b.shelld.call(&json!({ "call": "list", "listing": "services", "session": b.admin, "over_https": true })).unwrap();
    let svc = l["services"].as_array().unwrap();
    let home = svc.iter().find(|s| s["name"] == "home").expect("home");
    assert_eq!((home["health"].as_str(), home["unit"].as_str()), (Some("failed"), Some("deltos-deltd.service")), "{home}");
    assert_eq!(home["memory_bytes"], 15u64 << 20);
    assert!(home["floor_bytes"].is_u64(), "the floor its manifest declares");
    assert!(l["box"]["cpus"].as_u64().unwrap() >= 1);
    assert_eq!(l["damaged_data"], json!([]));
    // a damaged network registry is named for the Overview
    let net_reg = b.root().join("registry.sqlite");
    let good = std::fs::read(&net_reg).unwrap();
    std::fs::write(&net_reg, vec![b'x'; 8192]).unwrap();
    let l = b.shelld.call(&json!({ "call": "list", "listing": "services", "session": b.admin, "over_https": true })).unwrap();
    assert_eq!(l["damaged_data"], json!(["network"]));
    std::fs::write(&net_reg, good).unwrap();
    let log = b.shelld.call(&json!({ "call": "list", "listing": "service_log", "name": "home", "session": b.admin, "over_https": true })).unwrap();
    assert_eq!(log["lines"][0], "deltos-deltd.service: line 0");
    // over plain HTTP, nothing
    let e = b.shelld.call(&json!({ "call": "list", "listing": "services", "session": b.admin, "over_https": false }));
    assert_eq!(e.unwrap_err()["code"], "secure_connection_required");

    let d = b.shelld.call(&json!({ "call": "describe", "action": "restart_service", "args": { "name": "home" } })).unwrap();
    assert_eq!((d["permission"].as_str(), d["needs_reconfirm"].as_bool(), d["long"].as_bool()), (Some("service.restart"), Some(false), Some(true)));
    let j = b.act(&b.admin, "restart_service", json!({ "name": "home" })).unwrap();
    let j = b.wait(&b.admin, &j);
    assert_eq!((j["state"].as_str(), j["result"]["health"].as_str()), (Some("done"), Some("healthy")), "{j}");
    assert_eq!(*b.units.restarted.lock().unwrap(), vec!["deltos-deltd.service".to_string()]);
    // only a name a manifest gives, never a unit
    let j = b.act(&b.admin, "restart_service", json!({ "name": "sshd" })).unwrap();
    assert_eq!(b.wait(&b.admin, &j)["state"], "failed");
    assert_eq!(code(b.act(&b.admin, "restart_service", json!({ "name": "x;reboot" }))), "invalid_request");
    assert_eq!(code(b.act(&b.admin, "restart_service", json!({ "unit": "deltos-deltd.service" }))), "invalid_request");
    assert_eq!(b.units.restarted.lock().unwrap().len(), 1);
    let log = std::fs::read_to_string(b.dir.path().join("actions.log")).unwrap();
    assert!(log.contains("restart_service name=home"), "{log}");
}

#[test]
fn drives_open_read_only_by_kernel_name_and_only_in_the_formats_the_box_opens() {
    let b = start();
    let l = b.shelld.call(&json!({ "call": "list", "listing": "storage", "session": b.admin, "over_https": true })).unwrap();
    let ids: Vec<&str> = l["drives"].as_array().unwrap().iter().map(|d| d["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["sdb1", "sdc1"], "never the box's own disk: {l}");
    assert_eq!((l["drives"][0]["supported"].as_bool(), l["drives"][1]["supported"].as_bool()), (Some(true), Some(false)));
    assert!(l["space"]["packs_bytes"].is_u64() && l["space"]["addon_bytes"].is_u64(), "{l}");
    let d = b.shelld.call(&json!({ "call": "describe", "action": "mount_removable", "args": { "drive": "sdb1", "for_backup": true } })).unwrap();
    assert_eq!(d["permission"], "backup.manage");
    let r = b.act(&b.admin, "mount_removable", json!({ "drive": "sdb1" })).unwrap();
    assert_eq!(r["open"], true, "{r}");
    assert_eq!(
        *b.mounter.calls.lock().unwrap(),
        vec!["mount vfat nosuid,nodev,noexec,noatime,ro,uid=0,gid=0,fmask=0133,dmask=0022 /dev/sdb1 sdb1".to_string()]
    );
    assert!(b.root().join("drives/sdb1").is_dir());
    // NTFS is refused by name; the box's own disk and paths are never reachable
    let e = b.act(&b.admin, "mount_removable", json!({ "drive": "sdc1" })).unwrap_err();
    assert!(e["detail"].as_str().unwrap().contains("ntfs"), "{e}");
    assert_eq!(code(b.act(&b.admin, "mount_removable", json!({ "drive": "mmcblk0p2" }))), "invalid_request");
    assert_eq!(code(b.act(&b.admin, "mount_removable", json!({ "drive": "../../etc" }))), "invalid_request");
    assert_eq!(code(b.act(&b.admin, "mount_removable", json!({ "drive": "sdb1", "options": "exec" }))), "invalid_request");
    let r = b.act(&b.admin, "eject_removable", json!({ "drive": "sdb1" })).unwrap();
    assert_eq!(r["ejected"], true);
    assert_eq!(b.mounter.calls.lock().unwrap().last().unwrap(), "umount sdb1");
    assert!(!b.root().join("drives/sdb1").exists(), "its folder goes with it");
    assert_eq!(code(b.act(&b.admin, "eject_removable", json!({ "drive": "sdb1" }))), "invalid_request");
    assert_eq!(b.mounter.calls.lock().unwrap().len(), 2);
    let log = std::fs::read_to_string(b.dir.path().join("actions.log")).unwrap();
    assert!(log.contains("mount_removable drive=sdb1 for_backup=false") && log.contains("eject_removable drive=sdb1"), "{log}");
}

#[test]
fn the_clock_is_set_from_the_admins_device_and_power_asks_again_and_waits_for_jobs() {
    use std::sync::atomic::Ordering;
    let b = start();
    let l = b.shelld.call(&json!({ "call": "list", "listing": "clock", "session": b.admin, "over_https": true })).unwrap();
    assert_eq!((l["time_zone"].as_str(), l["ntp_on"].as_bool(), l["trusted"].as_bool()), (Some("UTC"), Some(true), Some(true)), "{l}");
    assert_eq!(l["time_zones"].as_array().unwrap().len(), 3);
    // the time, then deltos-tls looks at the certificates again
    let t = deltos_shelld::power::CLOCK_FLOOR + 86_400 * 40;
    let j = b.wait(&b.admin, &b.act(&b.admin, "set_clock", json!({ "unix_seconds": t, "time_zone": "Africa/Nairobi" })).unwrap());
    assert_eq!(j["state"], "done", "{j}");
    assert_eq!(j["result"]["certificates"], "checked");
    assert_eq!(*b.host.calls.lock().unwrap(), vec![format!("set_time {t}"), "set_zone Africa/Nairobi".to_string()]);
    assert_eq!(b.units.restarted.lock().unwrap().last().map(String::as_str), Some("deltos-tls.service"));
    // 1970 (a box with no clock battery), a zone not on the list, a shape that is not a zone
    assert_eq!(code(b.act(&b.admin, "set_clock", json!({ "unix_seconds": 0 }))), "invalid_request");
    assert_eq!(code(b.act(&b.admin, "set_clock", json!({}))), "invalid_request");
    assert_eq!(code(b.act(&b.admin, "set_clock", json!({ "time_zone": "UTC; reboot" }))), "invalid_request");
    let j = b.wait(&b.admin, &b.act(&b.admin, "set_clock", json!({ "time_zone": "Mars/Olympus" })).unwrap());
    assert!(j["error"].to_string().contains("not on this box's list"), "{j}");
    // a box keeping time from the internet keeps it: only the zone moves
    b.host.ntp_synchronized.store(true, Ordering::SeqCst);
    let j = b.wait(&b.admin, &b.act(&b.admin, "set_clock", json!({ "unix_seconds": t })).unwrap());
    assert!(j["error"].to_string().contains("from the internet"), "{j}");
    let j = b.wait(&b.admin, &b.act(&b.admin, "set_clock", json!({ "time_zone": "Europe/Lisbon" })).unwrap());
    assert_eq!(j["state"], "done", "{j}");
    b.host.ntp_synchronized.store(false, Ordering::SeqCst);
    // power: the password again, a ticket for restart is not one for shut down
    assert_eq!(code(b.act(&b.admin, "power_box", json!({ "what": "restart" }))), "confirmation_required");
    let d = b.shelld.call(&json!({ "call": "describe", "action": "power_box", "args": { "what": "restart" } })).unwrap();
    let wrong = b.ticket(&b.admin, &b.admin_pw, "power_box", d["args_digest"].as_str().unwrap());
    let e = b
        .shelld
        .call(&json!({ "call": "act", "action": "power_box", "args": { "what": "shut_down" }, "session": b.admin, "over_https": true, "ticket": wrong }))
        .unwrap_err();
    assert_eq!(e["code"], "confirmation_required");
    assert_eq!(code(b.act(&b.admin, "power_box", json!({ "what": "reboot_now" }))), "invalid_request");
    // never while a job runs
    b.host.slow.store(true, Ordering::SeqCst);
    let job = b.act(&b.admin, "set_clock", json!({ "unix_seconds": t })).unwrap();
    let e = b.act_confirmed(&b.admin, &b.admin_pw, "power_box", json!({ "what": "restart" })).unwrap_err();
    assert_eq!(e["code"], "busy", "{e}");
    assert!(e["detail"].as_str().unwrap().contains("set_clock"), "{e}");
    b.host.slow.store(false, Ordering::SeqCst);
    b.wait(&b.admin, &job);
    let r = b.act_confirmed(&b.admin, &b.admin_pw, "power_box", json!({ "what": "restart" })).unwrap();
    assert_eq!(r["what"], "restart");
    assert_eq!(b.host.calls.lock().unwrap().last().unwrap(), "power Restart");
    let log = b.log();
    assert!(log.contains("power_box what=restart") && log.contains("busy"), "{log}");
}

/// An update bundle: release.json and the programs (each a one-line script).
fn update_tar(version: &str, programs: &[&str], extra: &[(&str, &[u8])]) -> Vec<u8> {
    let mut b = tar::Builder::new(Vec::new());
    let mut add = |name: &str, data: &[u8]| {
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(0o4755); // set-user-id asked for, never given
        // the raw name, so a hostile one ("..") goes in as written
        let raw = &mut h.as_gnu_mut().unwrap().name;
        raw[..name.len()].copy_from_slice(name.as_bytes());
        h.set_cksum();
        b.append(&h, data).unwrap();
    };
    add("release.json", format!(r#"{{"schema":1,"version":"{version}","notes":"Faster search."}}"#).as_bytes());
    for p in programs {
        add(&format!("bin/{p}"), format!("#!/bin/sh\necho {p} {version}\n").as_bytes());
    }
    for (n, d) in extra {
        add(n, d);
    }
    b.into_inner().unwrap()
}

#[test]
fn a_signed_update_of_every_program_is_applied_beside_the_running_one_and_rolled_back() {
    use deltos_shelld::updates::PROGRAMS;
    use std::os::unix::fs::PermissionsExt;
    let b = start();
    let lib = b.root().join("usr/lib/deltos");
    let current = || std::fs::read_link(lib.join("bin")).unwrap().to_string_lossy().into_owned();
    let list = || b.shelld.call(&json!({ "call": "list", "listing": "updates", "session": b.admin, "over_https": true })).unwrap();
    // installed before updates: said, not guessed
    assert!(list()["problem"].as_str().unwrap().contains("install it again"), "{}", list());
    std::fs::create_dir_all(lib.join("releases/0.1.0/bin")).unwrap();
    std::os::unix::fs::symlink("releases/0.1.0/bin", lib.join("bin")).unwrap();
    b.write_signed("deltos-0.2.0.deltos-update", &update_tar("0.2.0", PROGRAMS, &[]));
    b.write_signed("deltos-0.0.9.deltos-update", &update_tar("0.0.9", PROGRAMS, &[]));
    b.write_signed("short-0.3.0.deltos-update", &update_tar("0.3.0", &PROGRAMS[1..], &[]));
    b.write_signed("extra-0.3.1.deltos-update", &update_tar("0.3.1", PROGRAMS, &[("bin/../../../etc/cron.d/x", b"x")]));
    std::fs::write(b.sources().join("unsigned-0.4.0.deltos-update"), update_tar("0.4.0", PROGRAMS, &[])).unwrap();
    let l = list();
    assert_eq!((l["current"].as_str(), l["previous"].as_str()), (Some("0.1.0"), None), "{l}");
    let u = |src: &str| l["updates"].as_array().unwrap().iter().find(|u| u["source"] == format!("incoming/{src}")).unwrap().clone();
    let good = u("deltos-0.2.0.deltos-update");
    assert_eq!((good["signed"].as_bool(), good["newer"].as_bool(), good["version"].as_str(), good["notes"].as_str()), (Some(true), Some(true), Some("0.2.0"), Some("Faster search.")), "{good}");
    assert_eq!(u("deltos-0.0.9.deltos-update")["newer"], false);
    let unsigned = u("unsigned-0.4.0.deltos-update");
    assert_eq!((unsigned["signed"].as_bool(), unsigned["version"].is_null()), (Some(false), true), "nothing read from an unsigned file: {unsigned}");

    let apply = |src: &str| {
        let r = b.act_confirmed(&b.admin, &b.admin_pw, "apply_update", json!({ "source": format!("incoming/{src}") })).unwrap();
        b.wait(&b.admin, &r)
    };
    assert_eq!(code(b.act(&b.admin, "apply_update", json!({ "source": "incoming/deltos-0.2.0.deltos-update" }))), "confirmation_required");
    for (src, says) in [
        ("unsigned-0.4.0.deltos-update", "signature"),
        ("deltos-0.0.9.deltos-update", "not newer"),
        ("short-0.3.0.deltos-update", "leaves out deltd"),
        ("extra-0.3.1.deltos-update", "outside itself"),
    ] {
        let j = apply(src);
        assert!(j["state"] != "done" && j["error"].to_string().contains(says), "{src}: {j}");
        assert_eq!(current(), "releases/0.1.0/bin", "{src} changed nothing");
    }
    assert!(!lib.join("releases/0.3.0").exists() && !lib.join("releases/.staging").exists());
    assert!(b.host.calls.lock().unwrap().iter().all(|c| !c.starts_with("restart")));

    let j = apply("deltos-0.2.0.deltos-update");
    assert_eq!(j["state"], "done", "{j}");
    assert_eq!((j["result"]["version"].as_str(), j["result"]["previous"].as_str()), (Some("0.2.0"), Some("0.1.0")));
    assert_eq!(current(), "releases/0.2.0/bin");
    let deltd = lib.join("bin/deltd");
    assert_eq!(std::fs::metadata(&deltd).unwrap().permissions().mode() & 0o7777, 0o755, "never set-user-id");
    for d in ["releases/0.2.0", "releases/0.2.0/bin"] {
        assert_eq!(std::fs::metadata(lib.join(d)).unwrap().permissions().mode() & 0o7777, 0o755, "{d} open to every service's user");
    }
    assert!(std::fs::read_to_string(&deltd).unwrap().contains("deltd 0.2.0"));
    let l = list();
    assert_eq!((l["current"].as_str(), l["previous"].as_str()), (Some("0.2.0"), Some("0.1.0")), "{l}");
    // the services restart onto it a moment after the answer
    std::thread::sleep(Duration::from_millis(deltos_shelld::updates::RESTART_AFTER_SECONDS * 1000 + 500));
    assert!(b.host.calls.lock().unwrap().contains(&"restart deltos-identityd.service deltos-deltd.service deltos-shelld.service".to_string()));
    // back, and forward again: two releases kept
    let r = b.act_confirmed(&b.admin, &b.admin_pw, "roll_back_update", json!({})).unwrap();
    assert_eq!((r["version"].as_str(), r["previous"].as_str()), (Some("0.1.0"), Some("0.2.0")), "{r}");
    assert_eq!(current(), "releases/0.1.0/bin");
    assert_eq!(code(b.act(&b.admin, "roll_back_update", json!({ "to": "0.0.1" }))), "invalid_request");
    let log = b.log();
    assert!(log.contains("apply_update source=incoming/deltos-0.2.0.deltos-update") && log.contains("roll_back_update"), "{log}");
}

#[test]
fn the_support_file_and_activity_need_an_admin_and_a_drive_open_for_writing() {
    let b = start();
    // on the closed list now, and not as "not built"
    let l = b.shelld.call(&json!({ "call": "list", "listing": "actions" })).unwrap();
    assert!(l["built"].as_array().unwrap().iter().any(|a| a == "save_support_file"), "{l}");
    assert!(!l["not_built"].as_array().unwrap().iter().any(|a| a == "export_activity"), "{l}");
    // nothing asked again: they change nothing on the box
    let d = b.shelld.call(&json!({ "call": "describe", "action": "save_support_file", "args": { "drive": "usb1" } })).unwrap();
    assert_eq!((d["permission"].as_str(), d["needs_reconfirm"].as_bool()), (Some("admin.console"), Some(false)), "{d}");
    // a drive by id only, and one open for writing
    assert_eq!(code(b.act(&b.admin, "save_support_file", json!({ "drive": "../etc" }))), "invalid_request");
    assert_eq!(code(b.act(&b.admin, "save_support_file", json!({ "path": "/tmp" }))), "invalid_request");
    let e = b.act(&b.admin, "export_activity", json!({ "drive": "usb1" })).unwrap_err();
    assert!(e["detail"].as_str().unwrap().contains("not open for writing"), "{e}");
    assert!(b.log().contains("export_activity drive=usb1"));
}

#[test]
fn an_add_on_is_given_drive_folders_read_only_and_lets_them_go() {
    let b = start();
    let lay = b.layout();
    let reads = |m: &str| m.replace("listens = [", "devices = [\"removable_storage\"]\nlistens = [");
    let compose = COMPOSE.replace("volumes:\n  files:", "volumes:\n  files:\n  drives:").replace("\"files:/srv\"", "\"files:/srv\", \"drives:/media\"");
    // the drives volume needs the manifest to ask for drives
    b.bundle_with("notes-0.1.0.deltos-addon", &manifest("notes", "0.1.0", "provisional"), &compose, &[]);
    let j = b.wait(&b.admin, &b.act(&b.admin, "install_addon", json!({ "source": "incoming/notes-0.1.0.deltos-addon", "id": "notes", "version": "0.1.0" })).unwrap());
    assert!(j["error"]["detail"].as_str().unwrap_or("").contains("removable_storage"), "{j}");
    b.bundle_with("notes-0.1.0.deltos-addon", &reads(&manifest("notes", "0.1.0", "provisional")), &compose, &[]);
    let j = b.wait(&b.admin, &b.act(&b.admin, "install_addon", json!({ "source": "incoming/notes-0.1.0.deltos-addon", "id": "notes", "version": "0.1.0" })).unwrap());
    assert_eq!(j["state"], "done", "{j}");
    let unit = std::fs::read_to_string(lay.units.join("deltos-addon-notes-app.service")).unwrap();
    assert!(unit.contains("/notes/drives:/media:ro,rslave"), "{unit}");
    assert!(lay.data.join("notes/drives/video").is_dir() && lay.data.join("notes/drives/music").is_dir());
    let apps = b.shelld.call(&json!({ "call": "list", "listing": "addons", "session": b.admin, "over_https": true })).unwrap();
    let notes = apps["apps"].as_array().unwrap().iter().find(|a| a["id"] == "notes").unwrap().clone();
    assert_eq!(notes["folder_kinds"], json!(["video", "music"]), "no folders named: video and music, as the first add-on to read drives");

    // a stick with two folders, open (shelld's drives folder)
    let stick = b.dir.path().join("drives/sdb1");
    std::fs::create_dir_all(stick.join("Lessons")).unwrap();
    std::fs::create_dir_all(stick.join("Songs")).unwrap();
    std::fs::create_dir_all(stick.join(".hidden")).unwrap();
    let l = b.shelld.call(&json!({ "call": "list", "listing": "addon_folders", "name": "notes", "session": b.admin, "over_https": true })).unwrap();
    let d = l["drives"].as_array().unwrap().iter().find(|d| d["drive"] == "sdb1").cloned();
    if let Some(d) = d {
        assert_eq!(d["folders"], json!(["Lessons", "Songs"]), "top-level folders only, hidden ones left out");
    }
    let set = |folder: &str, kind: &str, on: bool| b.act(&b.admin, "set_addon_folder", json!({ "id": "notes", "drive": "sdb1", "folder": folder, "kind": kind, "on": on }));
    set("Lessons", "video", true).unwrap();
    set("Songs", "music", true).unwrap();
    let calls = b.mounter.calls.lock().unwrap().clone();
    assert!(calls.iter().any(|c| c.starts_with("mount none bind,ro,nosuid,nodev,noexec") && c.contains("Lessons")), "{calls:?}");
    let r = deltos_shelld::folders::Register::load(&lay.data, "notes");
    let got: Vec<_> = r.folders.iter().map(|f| (f.folder.as_str(), f.kind.as_str(), f.drive_key.as_str())).collect();
    assert_eq!(got, vec![("Lessons", "video", "SCHOOL"), ("Songs", "music", "SCHOOL")], "remembered by the drive, not its port");
    // what cannot be given
    // "books" is a kind the box knows, but not one this add-on reads
    for (folder, kind) in [("../etc", "video"), (".hidden", "video"), ("Lessons", "films"), ("Nowhere", "video"), ("Lessons", "books")] {
        let e = set(folder, kind, true).unwrap_err();
        assert_eq!(e["code"], "invalid_request", "{folder} {kind}: {e}");
    }
    // without the add-on's permission, or over plain HTTP: no
    let e = b.shelld.call(&json!({ "call": "act", "action": "set_addon_folder", "args": { "id": "notes", "drive": "sdb1", "folder": "Songs", "kind": "music", "on": false }, "session": b.admin, "over_https": false })).unwrap_err();
    assert_eq!(e["code"], "secure_connection_required");
    // taken back
    set("Songs", "music", false).unwrap();
    assert_eq!(deltos_shelld::folders::Register::load(&lay.data, "notes").folders.len(), 1);
    // removing the add-on lets go of the rest first
    b.act_confirmed(&b.admin, &b.admin_pw, "remove_addon", json!({ "id": "notes", "keep_data": false })).unwrap();
    assert!(!lay.data.join("notes").exists());
    let log = b.log();
    assert!(log.lines().any(|l| l.contains("set_addon_folder") && l.contains("\"result\":\"ok\"")), "{log}");
}
