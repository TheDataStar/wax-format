//! Power and time (Admin Dashboard, `docs/base-addons-admin.md` §8.2, §9;
//! `docs/shelld.md` §3.4): restart or shut down the box (`power_box`,
//! re-confirmed), and set its clock and time zone from the admin's device
//! (`set_clock`), so that a box with no clock battery gets the real time and
//! `deltos-tls` reissues the certificates it made under the clock floor.
//!
//! Decisions (under delegation, 2026-11-30, recorded in `docs/shelld.md`
//! §3.4): the time is set only while the box is not keeping time from the
//! internet itself (NTP synchronised beats a person's device); a time before
//! `deltos-tls`'s clock floor is refused; a time zone must be one the box's
//! own list names; power waits for no job: it is refused while a job runs.

use std::path::PathBuf;
use std::process::Command;

use deltos_net::actions::{Caller, IdentityCheck, Refusal};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub use deltos_tls::CLOCK_FLOOR;

pub const PERMISSION: &str = "admin.console";
/// The unit that makes the box's certificates (`docs/box-certificates.md`):
/// run again after the clock moves, it reissues provisional certificates and
/// restarts `deltd` only when it did.
pub const TLS_UNIT: &str = "deltos-tls.service";
/// The last second `date` and a browser both read (9999-12-31T23:59:59Z):
/// a limit of the formats, not a value of ours.
const LAST_SECOND: i64 = 253_402_300_799;

/// What the clock service says.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ClockState {
    pub time_zone: String,
    /// Time is being kept from the internet now.
    pub ntp_synchronized: bool,
    /// The box tries to keep time from the internet when it can reach it.
    pub ntp_on: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Power {
    Restart,
    ShutDown,
}

/// timedatectl, date and systemctl, or stand-ins in tests and the browser rig.
pub trait Host: Send + Sync {
    fn clock(&self) -> Result<ClockState, String>;
    fn zones(&self) -> Result<Vec<String>, String>;
    fn set_time(&self, unix: i64) -> Result<(), String>;
    fn set_zone(&self, zone: &str) -> Result<(), String>;
    fn power(&self, what: Power) -> Result<(), String>;
    /// `systemctl --no-block restart` these units (a new release, `updates`).
    fn restart_no_block(&self, units: &[&str]) -> Result<(), String>;
}

pub struct System {
    pub timedatectl: PathBuf,
    pub date: PathBuf,
    pub systemctl: PathBuf,
}

impl Default for System {
    fn default() -> Self {
        System { timedatectl: "timedatectl".into(), date: "date".into(), systemctl: "systemctl".into() }
    }
}

impl System {
    /// Test-only: programs that are not there, so no test can move a real
    /// clock or power a real machine off.
    #[doc(hidden)]
    pub fn absent() -> System {
        let n = PathBuf::from("/nonexistent/deltos-test-program");
        System { timedatectl: n.clone(), date: n.clone(), systemctl: n }
    }
}

fn run(p: &PathBuf, args: &[&str]) -> Result<String, String> {
    let out = Command::new(p).args(args).output().map_err(|e| format!("{}: {e}", p.display()))?;
    if !out.status.success() {
        return Err(format!("{} {} failed ({}): {}", p.display(), args.join(" "), out.status, String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// `timedatectl show` output, `Key=value` lines.
pub fn parse_show(text: &str) -> ClockState {
    let mut s = ClockState::default();
    for line in text.lines() {
        match line.split_once('=') {
            Some(("Timezone", v)) => s.time_zone = v.trim().into(),
            Some(("NTPSynchronized", v)) => s.ntp_synchronized = v.trim() == "yes",
            Some(("NTP", v)) => s.ntp_on = v.trim() == "yes",
            _ => {}
        }
    }
    s
}

/// The shape of a time zone name (`Area/Place`); the box's list decides.
pub fn zone_shape_ok(z: &str) -> bool {
    !z.is_empty() && z.len() <= 64 && !z.starts_with(['-', '/']) && !z.contains("..") && z.bytes().all(|b| b.is_ascii_alphanumeric() || b"/_-+".contains(&b))
}

impl Host for System {
    fn clock(&self) -> Result<ClockState, String> {
        Ok(parse_show(&run(&self.timedatectl, &["show", "-p", "Timezone", "-p", "NTPSynchronized", "-p", "NTP"])?))
    }
    fn zones(&self) -> Result<Vec<String>, String> {
        Ok(run(&self.timedatectl, &["list-timezones", "--no-pager"])?.lines().map(str::trim).filter(|z| zone_shape_ok(z)).map(String::from).collect())
    }
    /// `date`, not `timedatectl set-time`: the latter refuses while NTP is
    /// on, and a box that tries NTP but cannot reach a server is exactly the
    /// one that needs this. When NTP reaches a server later, it wins.
    fn set_time(&self, unix: i64) -> Result<(), String> {
        run(&self.date, &["-u", &format!("--set=@{unix}")]).map(|_| ())
    }
    fn set_zone(&self, zone: &str) -> Result<(), String> {
        if !zone_shape_ok(zone) {
            return Err(format!("{zone:?} is not a time zone name"));
        }
        run(&self.timedatectl, &["set-timezone", zone]).map(|_| ())
    }
    /// `--no-block`: the answer reaches the admin before the box goes down.
    fn power(&self, what: Power) -> Result<(), String> {
        run(&self.systemctl, &["--no-block", if what == Power::Restart { "reboot" } else { "poweroff" }]).map(|_| ())
    }
    fn restart_no_block(&self, units: &[&str]) -> Result<(), String> {
        let mut a = vec!["--no-block", "restart", "--"];
        a.extend_from_slice(units);
        run(&self.systemctl, &a).map(|_| ())
    }
}

/// The `clock` listing.
pub fn listing(h: &dyn Host, now: i64) -> Result<Value, String> {
    let c = h.clock()?;
    Ok(json!({
        "now_unix": now,
        "time_zone": c.time_zone,
        "ntp_synchronized": c.ntp_synchronized,
        "ntp_on": c.ntp_on,
        "trusted": now >= CLOCK_FLOOR,
        "floor_unix": CLOCK_FLOOR,
        "time_zones": h.zones()?,
    }))
}

// ------------------------------------------------------------ the actions

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    PowerBox { what: Power },
    SetClock { unix_seconds: Option<i64>, time_zone: Option<String> },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PowerArgs {
    pub what: Power,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClockArgs {
    #[serde(default)]
    pub unix_seconds: Option<i64>,
    #[serde(default)]
    pub time_zone: Option<String>,
}

impl Action {
    pub fn name(&self) -> &'static str {
        match self {
            Action::PowerBox { .. } => "power_box",
            Action::SetClock { .. } => "set_clock",
        }
    }
    pub fn permission(&self) -> &'static str {
        PERMISSION
    }
    pub fn needs_reconfirm(&self) -> bool {
        matches!(self, Action::PowerBox { .. })
    }
    /// Setting the clock runs `deltos-tls` again, which may restart `deltd`;
    /// deltd reads the job's end from shelld once it is back.
    pub fn is_long(&self) -> bool {
        matches!(self, Action::SetClock { .. })
    }
    fn canonical_args(&self) -> String {
        match self {
            Action::PowerBox { what } => format!("what={}", if *what == Power::Restart { "restart" } else { "shut_down" }),
            Action::SetClock { unix_seconds, time_zone } => format!(
                "unix_seconds={}\ntime_zone={}",
                unix_seconds.map(|t| t.to_string()).unwrap_or_default(),
                time_zone.as_deref().unwrap_or("")
            ),
        }
    }
    pub fn args_digest(&self) -> String {
        let mut h = Sha256::new();
        h.update(self.name().as_bytes());
        h.update(b"\n");
        h.update(self.canonical_args().as_bytes());
        crate::addons::hex(&h.finalize())
    }
    pub fn summary(&self) -> String {
        format!("{} {}", self.name(), self.canonical_args().replace('\n', " "))
    }
    fn validate(&self) -> Result<(), String> {
        let Action::SetClock { unix_seconds, time_zone } = self else { return Ok(()) };
        if unix_seconds.is_none() && time_zone.is_none() {
            return Err("give the time, the time zone, or both".into());
        }
        if let Some(t) = unix_seconds {
            if *t < CLOCK_FLOOR {
                return Err("that time is before 2026-11-01, earlier than this box's software; check the device's own clock".into());
            }
            if *t > LAST_SECOND {
                return Err("that time is past the year 9999".into());
            }
        }
        if let Some(z) = time_zone {
            if !zone_shape_ok(z) {
                return Err(format!("{z:?} is not a time zone name"));
            }
        }
        Ok(())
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
    pub fn is_power(&self) -> bool {
        matches!(self.action, Action::PowerBox { .. })
    }
}

pub fn authorize(action: Action, caller: &Caller, id: &dyn IdentityCheck) -> Result<Authorized, Refusal> {
    let (profile, secure) = id.session(caller.session_ref).ok_or(Refusal::NotSignedIn)?;
    if !caller.over_https || !secure {
        return Err(Refusal::SecureConnectionRequired);
    }
    if !id.has_permission(&profile, PERMISSION) {
        return Err(Refusal::PermissionDenied);
    }
    action.validate().map_err(Refusal::Invalid)?;
    if action.needs_reconfirm() {
        let t = caller.confirmation_ticket.ok_or(Refusal::ConfirmationRequired)?;
        if !id.redeem_ticket(t, caller.session_ref, action.name(), &action.args_digest()) {
            return Err(Refusal::ConfirmationRequired);
        }
    }
    Ok(Authorized { action, by: profile })
}

fn err(code: &str, d: impl Into<String>) -> (String, String) {
    (code.to_string(), d.into())
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

pub fn perform(h: &dyn Host, units: &dyn crate::services::Units, z: Authorized) -> Result<Value, (String, String)> {
    match z.action {
        Action::PowerBox { what } => {
            h.power(what).map_err(|e| err("internal", e))?;
            Ok(json!({ "what": what }))
        }
        Action::SetClock { unix_seconds, time_zone } => {
            let state = h.clock().map_err(|e| err("internal", e))?;
            if unix_seconds.is_some() && state.ntp_synchronized {
                return Err(err("invalid_request", "the box keeps its time from the internet now; only the time zone can be changed"));
            }
            if let Some(zone) = &time_zone {
                let zones = h.zones().map_err(|e| err("internal", e))?;
                if !zones.iter().any(|x| x == zone) {
                    return Err(err("invalid_request", format!("{zone:?} is not on this box's list of time zones")));
                }
            }
            let mut out = json!({});
            if let Some(t) = unix_seconds {
                let before = now();
                h.set_time(t).map_err(|e| err("internal", e))?;
                out["moved_seconds"] = json!(t - before);
                // the clock is set either way; say if the certificates were not
                // looked at again rather than fail the action
                out["certificates"] = match units.restart(TLS_UNIT) {
                    Ok(()) => json!("checked"),
                    Err(e) => json!(format!("not checked: {e}")),
                };
            }
            if let Some(zone) = &time_zone {
                h.set_zone(zone).map_err(|e| err("internal", e))?;
                out["time_zone"] = json!(zone);
            }
            Ok(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timedatectl_words_are_read() {
        let s = parse_show("Timezone=Africa/Nairobi\nNTPSynchronized=no\nNTP=yes\n");
        assert_eq!(s, ClockState { time_zone: "Africa/Nairobi".into(), ntp_synchronized: false, ntp_on: true });
        for ok in ["UTC", "America/Argentina/Buenos_Aires", "Etc/GMT+3"] {
            assert!(zone_shape_ok(ok), "{ok}");
        }
        for bad in ["", "-x", "/etc/passwd", "../x", "Europe/Paris;reboot", "a b"] {
            assert!(!zone_shape_ok(bad), "{bad}");
        }
    }

    #[test]
    fn a_clock_request_is_checked_before_anything_runs() {
        let a = |t: Option<i64>, z: Option<&str>| Action::SetClock { unix_seconds: t, time_zone: z.map(String::from) }.validate();
        assert!(a(None, None).is_err());
        assert!(a(Some(0), None).is_err(), "1970 is what a box with no clock battery believes");
        assert!(a(Some(CLOCK_FLOOR - 1), None).is_err());
        assert!(a(Some(CLOCK_FLOOR), None).is_ok());
        assert!(a(Some(LAST_SECOND + 1), None).is_err());
        assert!(a(None, Some("UTC; reboot")).is_err());
        assert!(a(None, Some("Europe/Lisbon")).is_ok());
        assert!(Action::PowerBox { what: Power::Restart }.needs_reconfirm());
        assert!(!Action::SetClock { unix_seconds: None, time_zone: Some("UTC".into()) }.needs_reconfirm());
        assert_ne!(
            Action::PowerBox { what: Power::Restart }.args_digest(),
            Action::PowerBox { what: Power::ShutDown }.args_digest(),
            "a ticket to restart is not a ticket to shut down"
        );
    }
}
