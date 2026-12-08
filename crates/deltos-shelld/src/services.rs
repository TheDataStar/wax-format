//! Health and services (Admin Dashboard, `docs/base-addons-admin.md` §8):
//! every DeltOS service a manifest names, in contract §7.1's words, with its
//! memory against the floor its manifest declares and its recent log lines;
//! the box's own load, temperature and memory; and `restart_service`
//! (privilege boundary §8: `service.restart`, no re-confirm).
//!
//! shelld has no network (privilege boundary §3), so it reads what systemd
//! knows and never probes a service's HTTP health check: that is the health
//! daemon's (F5), which is not built. A unit systemd says is running is
//! `healthy` here; `unhealthy` is the probe's word and is not used yet.

use std::path::{Path, PathBuf};
use std::process::Command;

use deltos_apps::manifest::{AppManifest, RunForm};
use deltos_net::actions::{Caller, IdentityCheck, Refusal};
use serde::Serialize;
use sha2::{Digest, Sha256};

pub const LIST_PERMISSION: &str = "admin.console";
pub const RESTART_PERMISSION: &str = "service.restart";
/// Log lines a listing gives for one service.
pub const LOG_LINES: usize = 40;

/// What systemd says about one unit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnitState {
    /// `loaded`, `not-found`, ...
    pub load: String,
    /// `active`, `activating`, `deactivating`, `inactive`, `failed`, `reloading`
    pub active: String,
    /// `running`, `auto-restart`, `dead`, ...
    pub sub: String,
    /// How many times systemd restarted it since the box started.
    pub restarts: Option<u64>,
    /// Its memory now, from its control group.
    pub memory_bytes: Option<u64>,
    /// When it last became active, Unix seconds.
    pub since_unix: Option<u64>,
    /// systemd's `Result` for the last run: `success`, `exit-code`,
    /// `signal`, `core-dump`, `watchdog`, `timeout`, `start-limit-hit`, ...
    pub result: String,
    /// The main process's exit status, when it exited.
    pub exit_status: Option<i64>,
}

/// systemd, or a stand-in in tests and the browser rig.
pub trait Units: Send + Sync {
    fn state(&self, unit: &str) -> Result<UnitState, String>;
    fn restart(&self, unit: &str) -> Result<(), String>;
    fn log(&self, unit: &str, lines: usize) -> Result<Vec<String>, String>;
}

/// `systemctl` and `journalctl`, at the paths given (tests: scripts).
pub struct Systemctl {
    pub systemctl: PathBuf,
    pub journalctl: PathBuf,
}

impl Default for Systemctl {
    fn default() -> Self {
        Systemctl { systemctl: "systemctl".into(), journalctl: "journalctl".into() }
    }
}

fn unit_ok(unit: &str) -> Result<(), String> {
    let ok = unit.ends_with(".service")
        && unit.len() <= 128
        && unit.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.@".contains(&b))
        && !unit.starts_with('-');
    if ok {
        Ok(())
    } else {
        Err(format!("{unit:?} is not a service unit name"))
    }
}

impl Units for Systemctl {
    fn state(&self, unit: &str) -> Result<UnitState, String> {
        unit_ok(unit)?;
        let out = Command::new(&self.systemctl)
            .args(["show", "--no-pager", "-p", "LoadState,ActiveState,SubState,NRestarts,MemoryCurrent,ActiveEnterTimestamp,Result,ExecMainStatus", "--timestamp=unix", "--", unit])
            .output()
            .map_err(|e| format!("systemctl: {e}"))?;
        if !out.status.success() {
            return Err(format!("systemctl show {unit} failed ({})", out.status));
        }
        Ok(parse_show(&String::from_utf8_lossy(&out.stdout)))
    }

    fn restart(&self, unit: &str) -> Result<(), String> {
        unit_ok(unit)?;
        let s = Command::new(&self.systemctl).args(["restart", "--", unit]).status().map_err(|e| format!("systemctl: {e}"))?;
        if s.success() {
            Ok(())
        } else {
            Err(format!("systemctl restart {unit} failed ({s})"))
        }
    }

    fn log(&self, unit: &str, lines: usize) -> Result<Vec<String>, String> {
        unit_ok(unit)?;
        let out = Command::new(&self.journalctl)
            .args(["--no-pager", "-o", "short-iso", "-n", &lines.to_string(), "-u", unit])
            .output()
            .map_err(|e| format!("journalctl: {e}"))?;
        if !out.status.success() {
            return Err(format!("journalctl -u {unit} failed ({})", out.status));
        }
        Ok(String::from_utf8_lossy(&out.stdout).lines().filter(|l| !l.starts_with("-- ")).map(clip).collect())
    }
}

/// One log line, at most 500 characters.
fn clip(l: &str) -> String {
    l.chars().take(500).collect()
}

/// `systemctl show` output, `Key=value` lines.
pub fn parse_show(text: &str) -> UnitState {
    let mut s = UnitState::default();
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        let num = || v.trim().parse::<u64>().ok();
        match k {
            "LoadState" => s.load = v.into(),
            "ActiveState" => s.active = v.into(),
            "SubState" => s.sub = v.into(),
            "NRestarts" => s.restarts = num(),
            // "[not set]", or 2^64-1 when accounting is off
            "MemoryCurrent" => s.memory_bytes = num().filter(|&m| m != u64::MAX),
            "Result" => s.result = v.into(),
            "ExecMainStatus" => s.exit_status = v.trim().parse().ok(),
            "ActiveEnterTimestamp" => s.since_unix = v.trim().strip_prefix('@').and_then(|x| x.parse().ok()).filter(|&t| t > 0),
            _ => {}
        }
    }
    s
}

/// Why a service that is not running stopped, in a word the WebOS words
/// for the admin (Track E §23.5). `None` while it runs: systemd keeps the
/// reason only until the next start, so a service restarted on its own
/// shows its `restarts` count instead, and its log says why.
pub fn stop_reason(s: &UnitState) -> Option<&'static str> {
    if s.active == "active" || s.active == "reloading" {
        return None;
    }
    match (s.result.as_str(), s.exit_status) {
        ("exit-code", Some(st)) if st == i64::from(deltos_supervise::EXIT_DATA_DAMAGED) => Some("data_damaged"),
        ("watchdog", _) => Some("stopped_answering"),
        ("signal" | "core-dump", _) => Some("crashed"),
        ("exit-code", _) => Some("exited_with_error"),
        ("start-limit-hit", _) => Some("gave_up"),
        ("timeout", _) => Some("timed_out"),
        _ => None,
    }
}

/// Contract §7.1's word for what systemd says.
pub fn health_word(s: &UnitState) -> &'static str {
    match (s.load.as_str(), s.active.as_str(), s.sub.as_str()) {
        ("not-found", _, _) => "failed",
        (_, "active" | "reloading", _) => "healthy",
        (_, "activating", "auto-restart") => "restarting",
        (_, "activating", _) => "starting",
        (_, "deactivating", _) => "restarting",
        (_, "failed", _) => "failed",
        _ => "stopped",
    }
}

/// One service, for the listing.
#[derive(Debug, Clone, Serialize)]
pub struct Service {
    /// The manifest's id: what `restart_service` takes.
    pub name: String,
    pub title: String,
    pub kind: String,
    pub unit: String,
    pub health: &'static str,
    /// systemd's own words, for whoever needs more than the one word.
    pub systemd: String,
    pub restarts: Option<u64>,
    /// Why it stopped, while it is not running ([`stop_reason`]).
    pub stopped_because: Option<&'static str>,
    pub since_unix: Option<u64>,
    pub memory_bytes: Option<u64>,
    /// The floor its manifest declares, and whether that was measured.
    pub floor_bytes: Option<u64>,
    pub floor_evidence: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Every manifest run as a systemd unit (add-ons in compose wait for G1).
pub fn list(manifests: &[AppManifest], units: &dyn Units) -> Vec<Service> {
    let mut out: Vec<Service> = manifests
        .iter()
        .filter(|m| m.run.form == RunForm::Systemd)
        .map(|m| {
            let st = units.state(&m.run.entry);
            let (state, error) = match st {
                Ok(s) => (s, None),
                Err(e) => (UnitState::default(), Some(e)),
            };
            Service {
                name: m.id.clone(),
                title: m.name.clone(),
                kind: format!("{:?}", m.kind).to_lowercase(),
                unit: m.run.entry.clone(),
                health: if error.is_some() { "failed" } else { health_word(&state) },
                systemd: format!("{} {} {}", state.load, state.active, state.sub).trim().to_string(),
                restarts: state.restarts,
                stopped_because: stop_reason(&state),
                since_unix: state.since_unix,
                memory_bytes: state.memory_bytes,
                floor_bytes: m.resources.min_ram_bytes,
                floor_evidence: format!("{:?}", m.resources.evidence).to_lowercase(),
                error,
            }
        })
        .collect();
    out.sort_by(|a, b| a.title.cmp(&b.title));
    out
}

/// The box as a whole: load, memory, temperature, throttling.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Vitals {
    pub cpus: usize,
    /// 1, 5 and 15 minute load averages.
    pub load: Option<[f64; 3]>,
    pub memory_total_bytes: Option<u64>,
    pub memory_available_bytes: Option<u64>,
    /// The hottest thermal zone, °C.
    pub temperature_c: Option<f64>,
    /// The board's own throttling report, where it gives one (Raspberry
    /// Pi firmware); `None` where the hardware says nothing.
    pub throttled: Option<bool>,
    pub uptime_seconds: Option<u64>,
}

/// Read from `/proc` and `/sys` under `root` (tests: a folder).
pub fn vitals(root: &Path) -> Vitals {
    let read = |p: &str| std::fs::read_to_string(root.join(p)).ok();
    let mut v = Vitals { cpus: std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1), ..Default::default() };
    if let Some(l) = read("proc/loadavg") {
        let n: Vec<f64> = l.split_whitespace().take(3).filter_map(|x| x.parse().ok()).collect();
        if n.len() == 3 {
            v.load = Some([n[0], n[1], n[2]]);
        }
    }
    if let Some(m) = read("proc/meminfo") {
        let kib = |key: &str| {
            m.lines().find_map(|l| l.strip_prefix(key)).and_then(|r| r.trim().trim_end_matches("kB").trim().parse::<u64>().ok()).map(|k| k * 1024)
        };
        v.memory_total_bytes = kib("MemTotal:");
        v.memory_available_bytes = kib("MemAvailable:");
    }
    if let Some(u) = read("proc/uptime") {
        v.uptime_seconds = u.split_whitespace().next().and_then(|x| x.parse::<f64>().ok()).map(|s| s as u64);
    }
    if let Ok(dir) = std::fs::read_dir(root.join("sys/class/thermal")) {
        v.temperature_c = dir
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("thermal_zone"))
            .filter_map(|e| std::fs::read_to_string(e.path().join("temp")).ok())
            .filter_map(|t| t.trim().parse::<i64>().ok())
            .map(|milli| milli as f64 / 1000.0)
            .fold(None, |a: Option<f64>, t| Some(a.map_or(t, |a| a.max(t))));
    }
    // Raspberry Pi firmware: bit 2 "currently throttled", bit 1 "capped"
    if let Some(t) = read("sys/devices/platform/soc/soc:firmware/get_throttled") {
        v.throttled = u64::from_str_radix(t.trim().trim_start_matches("0x"), 16).ok().map(|b| b & 0b110 != 0);
    }
    v
}

// ------------------------------------------------------------ the action

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    RestartService { name: String },
}

impl Action {
    pub fn name(&self) -> &'static str {
        "restart_service"
    }
    pub fn permission(&self) -> &'static str {
        RESTART_PERMISSION
    }
    pub fn needs_reconfirm(&self) -> bool {
        false
    }
    /// A job: the service named may be `deltd` itself, which answers again
    /// once it is back, and reads the job's end from shelld then.
    pub fn is_long(&self) -> bool {
        true
    }
    fn canonical_args(&self) -> String {
        let Action::RestartService { name } = self;
        format!("name={name}")
    }
    pub fn args_digest(&self) -> String {
        let mut h = Sha256::new();
        h.update(self.name().as_bytes());
        h.update(b"\n");
        h.update(self.canonical_args().as_bytes());
        crate::addons::hex(&h.finalize())
    }
    pub fn summary(&self) -> String {
        format!("restart_service {}", self.canonical_args())
    }
}

pub struct Authorized {
    action: Action,
    by: String,
}

impl Authorized {
    pub fn by(&self) -> &str {
        &self.by
    }
}

pub fn authorize(action: Action, caller: &Caller, id: &dyn IdentityCheck) -> Result<Authorized, Refusal> {
    let (profile, secure) = id.session(caller.session_ref).ok_or(Refusal::NotSignedIn)?;
    if !caller.over_https || !secure {
        return Err(Refusal::SecureConnectionRequired);
    }
    if !id.has_permission(&profile, action.permission()) {
        return Err(Refusal::PermissionDenied);
    }
    let Action::RestartService { name } = &action;
    if name.is_empty() || name.len() > 64 || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)) {
        return Err(Refusal::Invalid(format!("{name:?} is not a service name")));
    }
    Ok(Authorized { action, by: profile })
}

/// Restart the unit the named manifest runs. Only names a manifest gives:
/// never a unit typed by a person (rule 6).
pub fn perform(manifests: &[AppManifest], units: &dyn Units, z: Authorized) -> Result<serde_json::Value, (String, String)> {
    let Action::RestartService { name } = &z.action;
    let m = manifests
        .iter()
        .find(|m| &m.id == name && m.run.form == RunForm::Systemd)
        .ok_or_else(|| ("invalid_request".to_string(), format!("no service {name:?} on this box")))?;
    units.restart(&m.run.entry).map_err(|e| ("internal".to_string(), e))?;
    let st = units.state(&m.run.entry).unwrap_or_default();
    Ok(serde_json::json!({ "name": name, "health": health_word(&st) }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systemd_words_become_contract_words() {
        let s = parse_show("LoadState=loaded\nActiveState=active\nSubState=running\nNRestarts=2\nMemoryCurrent=14086144\nActiveEnterTimestamp=@1800000000\n");
        assert_eq!((health_word(&s), s.restarts, s.memory_bytes, s.since_unix), ("healthy", Some(2), Some(14086144), Some(1800000000)));
        let w = |a: &str, sub: &str| health_word(&UnitState { load: "loaded".into(), active: a.into(), sub: sub.into(), ..Default::default() });
        assert_eq!(w("activating", "start"), "starting");
        assert_eq!(w("activating", "auto-restart"), "restarting");
        assert_eq!(w("failed", "failed"), "failed");
        assert_eq!(w("inactive", "dead"), "stopped");
        assert_eq!(health_word(&UnitState { load: "not-found".into(), ..Default::default() }), "failed");
        assert_eq!(parse_show("MemoryCurrent=[not set]\n").memory_bytes, None);
        assert_eq!(parse_show("MemoryCurrent=18446744073709551615\n").memory_bytes, None);
    }

    #[test]
    fn vitals_read_proc_and_sys() {
        let d = tempfile::tempdir().unwrap();
        let w = |p: &str, s: &str| {
            let p = d.path().join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, s).unwrap();
        };
        w("proc/loadavg", "0.50 0.25 0.10 1/200 300\n");
        w("proc/meminfo", "MemTotal:        2000000 kB\nMemFree: 1 kB\nMemAvailable:    1500000 kB\n");
        w("proc/uptime", "3600.5 100.0\n");
        w("sys/class/thermal/thermal_zone0/temp", "48500\n");
        w("sys/class/thermal/thermal_zone1/temp", "51000\n");
        w("sys/devices/platform/soc/soc:firmware/get_throttled", "0x50005\n");
        let v = vitals(d.path());
        assert_eq!(v.load, Some([0.5, 0.25, 0.1]));
        assert_eq!((v.memory_total_bytes, v.memory_available_bytes), (Some(2_048_000_000), Some(1_536_000_000)));
        assert_eq!((v.temperature_c, v.throttled, v.uptime_seconds), (Some(51.0), Some(true), Some(3600)));
        let empty = vitals(&d.path().join("nothing"));
        assert_eq!((empty.load, empty.temperature_c, empty.throttled), (None, None, None));
    }

    #[test]
    fn why_a_service_stopped_is_told_and_damaged_data_is_its_own_word() {
        let st = |a: &str, r: &str, code: &str| parse_show(&format!("LoadState=loaded\nActiveState={a}\nSubState=x\nResult={r}\nExecMainStatus={code}\n"));
        assert_eq!(stop_reason(&st("failed", "exit-code", "65")), Some("data_damaged"));
        assert_eq!(stop_reason(&st("failed", "exit-code", "1")), Some("exited_with_error"));
        assert_eq!(stop_reason(&st("activating", "watchdog", "0")), Some("stopped_answering"));
        assert_eq!(stop_reason(&st("failed", "core-dump", "6")), Some("crashed"));
        assert_eq!(stop_reason(&st("failed", "start-limit-hit", "1")), Some("gave_up"));
        // running: systemd's reason is from before the last start
        assert_eq!(stop_reason(&st("active", "watchdog", "0")), None);
        assert_eq!(stop_reason(&st("inactive", "success", "0")), None);
    }

    #[test]
    fn unit_names_are_checked_before_systemctl_sees_them() {
        assert!(unit_ok("deltos-deltd.service").is_ok());
        for bad in ["--all", "x.service; reboot", "deltos.timer", "-x.service", "a b.service"] {
            assert!(unit_ok(bad).is_err(), "{bad}");
        }
    }
}
