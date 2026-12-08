//! The base services, watched from one minute to the next: a restart on its
//! own, a stop, a recovery, each kept as an event (Track F §6, Track F §19:
//! service health and box health as one picture).
//!
//! The services are the base manifests' systemd units
//! (`/usr/lib/deltos/apps/*.toml`, `[run] form = "systemd"`), read through
//! `systemctl show`, which needs no privilege.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::store::Event;

/// A base service: its manifest's name and its unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Service {
    pub name: String,
    pub unit: String,
}

#[derive(serde::Deserialize)]
struct Manifest {
    id: String,
    run: Option<Run>,
}

#[derive(serde::Deserialize)]
struct Run {
    form: String,
    entry: String,
}

/// The systemd services the manifests in `dir` name, by manifest name.
pub fn base_services(dir: &Path) -> Vec<Service> {
    let mut out: Vec<Service> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "toml"))
        .filter_map(|e| toml::from_str::<Manifest>(&std::fs::read_to_string(e.path()).ok()?).ok())
        .filter_map(|m| {
            let run = m.run?;
            (run.form == "systemd" && unit_ok(&run.entry)).then_some(Service { name: m.id, unit: run.entry })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn unit_ok(u: &str) -> bool {
    !u.is_empty() && !u.starts_with('-') && u.chars().all(|c| c.is_ascii_alphanumeric() || "-_.@".contains(c))
}

/// What `systemctl show` says of one unit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnitState {
    pub active: String,
    pub restarts: u64,
    pub result: String,
}

pub trait Units {
    fn state(&self, unit: &str) -> Option<UnitState>;
}

/// The real `systemctl` (or a stand-in program, for the browser rig).
pub struct Systemctl(pub PathBuf);

impl Units for Systemctl {
    fn state(&self, unit: &str) -> Option<UnitState> {
        let out = Command::new(&self.0).args(["show", "--no-pager", "-p", "ActiveState,NRestarts,Result", "--", unit]).output().ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let mut s = UnitState::default();
        for l in text.lines() {
            match l.split_once('=') {
                Some(("ActiveState", v)) => s.active = v.to_string(),
                Some(("NRestarts", v)) => s.restarts = v.parse().unwrap_or(0),
                Some(("Result", v)) => s.result = v.to_string(),
                _ => {}
            }
        }
        Some(s)
    }
}

/// Last minute's states, to tell what changed since.
#[derive(Default)]
pub struct Watcher {
    last: BTreeMap<String, UnitState>,
}

impl Watcher {
    /// Read every service and say what changed since the last look. The
    /// first look only learns the states: a healthd restart must not report
    /// old restarts again.
    pub fn look(&mut self, t: i64, services: &[Service], units: &dyn Units) -> Vec<Event> {
        let mut out = Vec::new();
        for s in services {
            let Some(now) = units.state(&s.unit) else { continue };
            if let Some(before) = self.last.get(&s.name) {
                let ev = |event: &str| Event { t, service: s.name.clone(), event: event.into(), detail: now.result.clone() };
                if now.restarts > before.restarts {
                    out.push(ev("restarted"));
                }
                if now.active == "failed" && before.active != "failed" {
                    out.push(ev("stopped"));
                } else if now.active == "active" && before.active == "failed" {
                    out.push(Event { detail: String::new(), ..ev("recovered") });
                }
            }
            self.last.insert(s.name.clone(), now);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct Fake(RefCell<BTreeMap<String, UnitState>>);
    impl Units for Fake {
        fn state(&self, unit: &str) -> Option<UnitState> {
            self.0.borrow().get(unit).cloned()
        }
    }
    fn st(active: &str, restarts: u64, result: &str) -> UnitState {
        UnitState { active: active.into(), restarts, result: result.into() }
    }

    #[test]
    fn restarts_stops_and_recoveries_are_seen_once() {
        let svc = vec![Service { name: "home".into(), unit: "deltos-deltd.service".into() }];
        let f = Fake(RefCell::new(BTreeMap::from([("deltos-deltd.service".to_string(), st("active", 2, "success"))])));
        let mut w = Watcher::default();
        assert!(w.look(0, &svc, &f).is_empty(), "the first look only learns");
        f.0.borrow_mut().insert("deltos-deltd.service".into(), st("active", 3, "watchdog"));
        let e = w.look(60, &svc, &f);
        assert_eq!((e.len(), e[0].event.as_str(), e[0].detail.as_str(), e[0].service.as_str()), (1, "restarted", "watchdog", "home"));
        assert!(w.look(120, &svc, &f).is_empty());
        f.0.borrow_mut().insert("deltos-deltd.service".into(), st("failed", 3, "exit-code"));
        assert_eq!(w.look(180, &svc, &f)[0].event, "stopped");
        f.0.borrow_mut().insert("deltos-deltd.service".into(), st("active", 0, "success"));
        assert_eq!(w.look(240, &svc, &f)[0].event, "recovered");
    }

    #[test]
    fn the_base_manifests_name_their_units() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../system/apps");
        let s = base_services(&dir);
        assert!(s.iter().any(|s| s.name == "home" && s.unit == "deltos-deltd.service"), "{s:?}");
        assert!(s.iter().any(|s| s.name == "identity"));
    }
}
