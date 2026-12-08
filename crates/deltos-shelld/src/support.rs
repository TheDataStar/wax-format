//! The support file and the activity export (privilege boundary §8;
//! `docs/shelld.md` §3.6): two files an admin writes to a drive on request,
//! to hand to whoever helps them. Nothing is ever sent anywhere (contract §16).
//!
//! * **`save_support_file`** writes `deltos-support-<time>.json`: how the box
//!   is, with **no names and no personal data**: the running release, the
//!   capability record, the clock, each base service's state and recent log,
//!   the box's vitals, its space, the installed packs and add-ons by id and
//!   version, and the action log's last entries as when, what and how it
//!   ended (never who, never the arguments, never the detail, which may name
//!   a person, a Wi-Fi or a drive). Network addresses and hardware addresses
//!   in the logs are masked.
//! * **`export_activity`** writes `deltos-activity-<time>.jsonl`: the action
//!   log as kept (`docs/shelld.md` §5), the admin's own record of who changed
//!   what. It names people by profile id only; secrets were never in it.
//!
//! Both need a drive opened for writing (as for a backup), `admin.console`
//! over a secure session, and no password again: they change nothing on the
//! box. A file is written beside its final name and renamed into place.

use std::io::Write;
use std::path::{Path, PathBuf};

use deltos_net::actions::{Caller, IdentityCheck, Refusal};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::drives::DrivesDir;

pub const PERMISSION: &str = "admin.console";
/// Action-log entries a support file carries.
pub const ACTIVITY_ENTRIES: usize = 200;
/// Days of health history a support file carries, hour by hour: the same
/// week Box settings' Health shows (decided 2026-12-08, §3.6).
pub const HEALTH_DAYS: i64 = 7;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    SaveSupportFile { drive: String },
    ExportActivity { drive: String },
}

impl Action {
    pub fn name(&self) -> &'static str {
        match self {
            Action::SaveSupportFile { .. } => "save_support_file",
            Action::ExportActivity { .. } => "export_activity",
        }
    }
    pub fn permission(&self) -> &'static str {
        PERMISSION
    }
    pub fn needs_reconfirm(&self) -> bool {
        false
    }
    pub fn is_long(&self) -> bool {
        false
    }
    fn drive(&self) -> &str {
        let (Action::SaveSupportFile { drive } | Action::ExportActivity { drive }) = self;
        drive
    }
    fn canonical_args(&self) -> String {
        format!("drive={}", self.drive())
    }
    pub fn args_digest(&self) -> String {
        let mut h = Sha256::new();
        h.update(self.name().as_bytes());
        h.update(b"\n");
        h.update(self.canonical_args().as_bytes());
        crate::addons::hex(&h.finalize())
    }
    pub fn summary(&self) -> String {
        format!("{} {}", self.name(), self.canonical_args())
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
    pub fn action(&self) -> &Action {
        &self.action
    }
}

fn plain(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn authorize(action: Action, caller: &Caller, id: &dyn IdentityCheck) -> Result<Authorized, Refusal> {
    let (profile, secure) = id.session(caller.session_ref).ok_or(Refusal::NotSignedIn)?;
    if !caller.over_https || !secure {
        return Err(Refusal::SecureConnectionRequired);
    }
    if !id.has_permission(&profile, action.permission()) {
        return Err(Refusal::PermissionDenied);
    }
    if !plain(action.drive()) {
        return Err(Refusal::Invalid(format!("{:?} is not a drive id", action.drive())));
    }
    Ok(Authorized { action, by: profile })
}

/// A log line with network and hardware addresses masked.
pub fn mask(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut word = String::new();
    let flush = |w: &mut String, out: &mut String| {
        if !w.is_empty() {
            out.push_str(&mask_word(w));
            w.clear();
        }
    };
    for c in line.chars() {
        if c.is_whitespace() || "\"'(),;<>=[]{}".contains(c) {
            flush(&mut word, &mut out);
            out.push(c);
        } else {
            word.push(c);
        }
    }
    flush(&mut word, &mut out);
    out
}

fn mask_word(w: &str) -> String {
    let t = w.trim_end_matches(['.', ':']);
    let tail = &w[t.len()..];
    if t.parse::<std::net::IpAddr>().is_ok() || t.parse::<std::net::SocketAddr>().is_ok() {
        return format!("[address]{tail}");
    }
    // a host part with a port, as in 192.168.4.20:51515
    if let Some((h, p)) = t.rsplit_once(':') {
        if h.parse::<std::net::Ipv4Addr>().is_ok() && p.bytes().all(|b| b.is_ascii_digit()) {
            return format!("[address]{tail}");
        }
    }
    let parts: Vec<&str> = t.split([':', '-']).collect();
    if parts.len() == 6 && parts.iter().all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit())) {
        return format!("[hardware address]{tail}");
    }
    w.to_string()
}

/// The action log's entries as a support file carries them: when, what,
/// and how it ended.
pub fn activity_without_people(entries: &[crate::log::Entry]) -> Vec<Value> {
    entries.iter().map(|e| json!({ "at": e.at, "action": e.action, "result": e.result })).collect()
}

fn write_new(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    let tmp = dir.join(format!(".{name}.part"));
    let fin = dir.join(name);
    {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, &fin)?;
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(fin)
}

/// Write the file. `support` builds the support file's contents and
/// `activity` the action log's lines, each only when asked for.
pub fn perform(
    drives: &DrivesDir,
    z: Authorized,
    now: u64,
    support: impl FnOnce() -> Value,
    activity: impl FnOnce() -> Result<Vec<crate::log::Entry>, String>,
) -> Result<Value, (String, String)> {
    use deltos_backup::actions::Drives;
    let drive = z.action.drive().to_string();
    let dir = drives
        .mount_point(&drive, true)
        .ok_or_else(|| ("invalid_request".to_string(), format!("drive {drive} is not open for writing; open it for a backup first")))?;
    let (name, bytes) = match &z.action {
        Action::SaveSupportFile { .. } => {
            let mut v = support();
            v["made_at"] = json!(now);
            (format!("deltos-support-{now}.json"), serde_json::to_vec_pretty(&v).unwrap_or_default())
        }
        Action::ExportActivity { .. } => {
            let mut b = Vec::new();
            for e in activity().map_err(|e| ("internal".to_string(), e))? {
                b.extend(serde_json::to_vec(&e).unwrap_or_default());
                b.push(b'\n');
            }
            (format!("deltos-activity-{now}.jsonl"), b)
        }
    };
    write_new(&dir, &name, &bytes).map_err(|e| ("internal".to_string(), format!("{name} cannot be written to drive {drive}: {e}")))?;
    Ok(json!({ "drive": drive, "file": name, "bytes": bytes.len() }))
}

/// The box's health history for the support file (§3.6,
/// docs/box-health.md §6): the summary now, the last
/// [`HEALTH_DAYS`] days hour by hour, and the base
/// services' restarts, stops and recoveries in that time. Readings and
/// service names only: nothing about people. Never opened for writing.
pub fn health_report(path: &std::path::Path, now: i64) -> Value {
    use deltos_health::store::Store;
    let since = now - HEALTH_DAYS * 86_400;
    match Store::open_read_only(path) {
        Ok(Some(s)) => json!({
            "summary": s.summary(now, deltos_health::INTERVAL_SECONDS as i64).ok(),
            "hours": s.history(since, 3600).map(|p| json!(p)).unwrap_or_else(|e| json!({ "unreadable": e.to_string() })),
            "events": s.events(since).map(|e| json!(e)).unwrap_or_else(|e| json!({ "unreadable": e.to_string() })),
        }),
        Ok(None) => json!({ "unreadable": "no history kept yet" }),
        Err(e) => json!({ "unreadable": e.to_string() }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_health_history_is_a_week_of_hours_and_service_events_only() {
        use deltos_health::store::{Event, Sample, Store};
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("health.sqlite");
        assert_eq!(health_report(&db, 1_800_000_000)["unreadable"], "no history kept yet");
        let now = 1_800_000_000;
        {
            let s = Store::open(&db).unwrap();
            // eight days ago: left out; two hours ago and a minute ago: in
            for t in [now - 8 * 86_400, now - 7200, now - 60] {
                s.record(&Sample { t, cpus: 4, load: Some(0.5), temperature_c: Some(51.0), ..Default::default() }).unwrap();
            }
            s.event(&Event { t: now - 9 * 86_400, service: "home".into(), event: "restarted".into(), detail: "watchdog".into() }).unwrap();
            s.event(&Event { t: now - 120, service: "identity".into(), event: "stopped".into(), detail: "exit-code".into() }).unwrap();
        }
        let r = health_report(&db, now);
        assert_eq!(r["hours"].as_array().unwrap().len(), 2, "{r}");
        assert_eq!(r["events"], json!([{ "t": now - 120, "service": "identity", "event": "stopped", "detail": "exit-code" }]));
        assert_eq!(r["summary"]["stopped_now"], json!(["identity"]), "{r}");
    }

    #[test]
    fn addresses_in_log_lines_are_masked() {
        assert_eq!(mask("lease 192.168.4.20 to aa:bb:cc:dd:ee:ff, ok"), "lease [address] to [hardware address], ok");
        assert_eq!(mask("from 192.168.4.20:51515."), "from [address].");
        assert_eq!(mask("peer [fe80::1]:443"), "peer [[address]]:443");
        assert_eq!(mask("deltd: listening on 0.0.0.0:80 for home.deltos.lan"), "deltd: listening on [address] for home.deltos.lan");
        assert_eq!(mask("version 0.1.0 ready"), "version 0.1.0 ready");
    }
}
