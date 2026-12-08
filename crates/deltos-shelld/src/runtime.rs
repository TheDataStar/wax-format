//! Running add-ons: Podman under systemd (`docs/addon-platform.md` §3).
//!
//! shelld loads an add-on's images, makes its network, writes one systemd
//! unit per service (from [`deltos_apps::compose`]) and the add-on firewall,
//! and has systemd start and stop the units. Nothing here is a daemon:
//! systemd watches every container as it watches the base services.
//!
//! The [`Runtime`] trait is the seam the tests and the browser rig use; the
//! box's is [`Podman`].

use std::path::{Path, PathBuf};
use std::process::Command;

/// What shelld asks of the box's container runtime and supervisor.
pub trait Runtime: Send + Sync {
    /// Load an OCI archive and give the image `tag`.
    fn load_image(&self, archive: &Path, tag: &str) -> Result<(), String>;
    /// Remove a tagged image; one already gone is fine.
    fn remove_image(&self, tag: &str) -> Result<(), String>;
    /// Make the add-on's network if it does not exist yet.
    fn ensure_network(&self, name: &str, interface: &str) -> Result<(), String>;
    /// Remove it; one already gone is fine.
    fn remove_network(&self, name: &str) -> Result<(), String>;
    /// `systemctl daemon-reload`, after unit files changed.
    fn reload(&self) -> Result<(), String>;
    /// Enable the units at boot and (re)start them now.
    fn start(&self, units: &[String]) -> Result<(), String>;
    /// Stop them and keep them from starting at boot.
    fn stop(&self, units: &[String]) -> Result<(), String>;
    /// Load the add-on firewall written at `path`.
    fn apply_firewall(&self, path: &Path) -> Result<(), String>;
}

/// The box: `podman` and `systemctl` at these paths.
pub struct Podman {
    pub podman: PathBuf,
    pub systemctl: PathBuf,
}

impl Default for Podman {
    fn default() -> Self {
        Podman { podman: PathBuf::from("/usr/bin/podman"), systemctl: PathBuf::from("systemctl") }
    }
}

/// The unit that loads the add-on firewall (system/systemd).
pub const FIREWALL_UNIT: &str = "deltos-addons-firewall.service";

fn run(program: &Path, args: &[&str]) -> Result<String, String> {
    let mut c = Command::new(program);
    c.args(args);
    // shelld's own UMask is 0027; an image's layers written with it could
    // not be read by the container's user, which --userns=auto takes from
    // a range far from root's, so podman runs with the usual 0022
    use std::os::unix::process::CommandExt;
    // SAFETY: umask is async-signal-safe and touches nothing else
    unsafe {
        c.pre_exec(|| {
            libc::umask(0o022);
            Ok(())
        });
    }
    let out = c.output().map_err(|e| format!("{} cannot be run: {e}", program.display()))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(format!("{} {} failed: {}", program.display(), args.first().unwrap_or(&""), err.trim().lines().last().unwrap_or("no message")))
    }
}

impl Runtime for Podman {
    fn load_image(&self, archive: &Path, tag: &str) -> Result<(), String> {
        let a = archive.to_string_lossy();
        let out = run(&self.podman, &["load", "--quiet", "--input", &a])?;
        // "Loaded image: <name or id>", or "Loaded image(s): ..." on older podman
        let loaded = out
            .lines()
            .filter_map(|l| l.split_once(": ").map(|(_, v)| v.trim().to_string()))
            .last()
            .ok_or_else(|| format!("podman load said nothing about {}", archive.display()))?;
        let first = loaded.split(',').next().unwrap_or(&loaded).trim().to_string();
        run(&self.podman, &["tag", &first, tag])?;
        if first != tag && !first.starts_with("sha256:") && first.contains(':') {
            // the archive's own name is not kept: only the box's tag names it
            // `podman untag IMAGE NAME`: with no NAME it would take every
            // name, the box's own tag too
            let _ = run(&self.podman, &["untag", tag, &first]);
        }
        Ok(())
    }
    fn remove_image(&self, tag: &str) -> Result<(), String> {
        match run(&self.podman, &["image", "rm", "--ignore", tag]) {
            Ok(_) => Ok(()),
            Err(e) if e.contains("image not known") => Ok(()),
            Err(e) => Err(e),
        }
    }
    fn ensure_network(&self, name: &str, interface: &str) -> Result<(), String> {
        if run(&self.podman, &["network", "exists", name]).is_ok() {
            return Ok(());
        }
        run(&self.podman, &["network", "create", "--interface-name", interface, name]).map(|_| ())
    }
    fn remove_network(&self, name: &str) -> Result<(), String> {
        if run(&self.podman, &["network", "exists", name]).is_err() {
            return Ok(());
        }
        run(&self.podman, &["network", "rm", "--force", name]).map(|_| ())
    }
    fn reload(&self) -> Result<(), String> {
        run(&self.systemctl, &["daemon-reload"]).map(|_| ())
    }
    fn start(&self, units: &[String]) -> Result<(), String> {
        if units.is_empty() {
            return Ok(());
        }
        let mut a = vec!["enable", "--quiet"];
        a.extend(units.iter().map(String::as_str));
        run(&self.systemctl, &a)?;
        let mut a = vec!["restart"];
        a.extend(units.iter().map(String::as_str));
        run(&self.systemctl, &a).map(|_| ())
    }
    fn stop(&self, units: &[String]) -> Result<(), String> {
        if units.is_empty() {
            return Ok(());
        }
        let mut a = vec!["disable", "--quiet", "--now"];
        a.extend(units.iter().map(String::as_str));
        run(&self.systemctl, &a)?;
        // a container stopped by the kill after its 10 s ends "failed";
        // stopped on purpose, it is not a failure the box should report
        let mut a = vec!["reset-failed"];
        a.extend(units.iter().map(String::as_str));
        let _ = run(&self.systemctl, &a);
        Ok(())
    }
    fn apply_firewall(&self, _path: &Path) -> Result<(), String> {
        run(&self.systemctl, &["restart", FIREWALL_UNIT]).map(|_| ())
    }
}

/// A runtime that does nothing but remember what it was asked: the tests,
/// and the browser rig, which has no container runtime.
#[derive(Default)]
pub struct Recorded {
    pub calls: std::sync::Mutex<Vec<String>>,
    /// Fail any call whose text contains this.
    pub fail_on: std::sync::Mutex<Option<String>>,
}

impl Recorded {
    fn note(&self, c: String) -> Result<(), String> {
        let fail = self.fail_on.lock().unwrap().as_ref().is_some_and(|f| c.contains(f.as_str()));
        self.calls.lock().unwrap().push(c.clone());
        if fail {
            Err(format!("{c} failed (test)"))
        } else {
            Ok(())
        }
    }
    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl Runtime for Recorded {
    fn load_image(&self, archive: &Path, tag: &str) -> Result<(), String> {
        if !archive.is_file() {
            return Err(format!("{} is not there", archive.display()));
        }
        self.note(format!("load {tag}"))
    }
    fn remove_image(&self, tag: &str) -> Result<(), String> {
        self.note(format!("rmi {tag}"))
    }
    fn ensure_network(&self, name: &str, interface: &str) -> Result<(), String> {
        self.note(format!("network {name} {interface}"))
    }
    fn remove_network(&self, name: &str) -> Result<(), String> {
        self.note(format!("network-rm {name}"))
    }
    fn reload(&self) -> Result<(), String> {
        self.note("reload".into())
    }
    fn start(&self, units: &[String]) -> Result<(), String> {
        self.note(format!("start {}", units.join(" ")))
    }
    fn stop(&self, units: &[String]) -> Result<(), String> {
        self.note(format!("stop {}", units.join(" ")))
    }
    fn apply_firewall(&self, path: &Path) -> Result<(), String> {
        self.note(format!("firewall {}", std::fs::read_to_string(path).map(|s| s.matches(" drop").count()).unwrap_or(0)))
    }
}
