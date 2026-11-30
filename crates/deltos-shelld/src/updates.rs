//! System updates (Admin Dashboard "Updates", `docs/base-addons-admin.md`
//! §8; privilege boundary §8: `apply_update` / `roll_back_update`,
//! `system.update`, re-confirmed). `docs/shelld.md` §3.5.
//!
//! Decided 2026-11-30 under delegation, for the installable stack (the box
//! as built: Debian or Ubuntu with `system/install.sh`). Track E's appliance
//! image (E1, rpm-ostree) is not built; when it is, its native A/B
//! deployments sit behind these same two actions and this listing.
//!
//! * **An update is a signed bundle of DeltOS's own programs**, the same set
//!   `install.sh` installs, found on a drive like packs and add-ons:
//!   `<name>.deltos-update` (a tar of `release.json` and `bin/<program>`,
//!   every program present, nothing else) with its `.minisig` beside it,
//!   signed by the **update key**, which is separate from the add-on and pack
//!   keys. No update key exists yet, so a real box refuses every update,
//!   never lets one through unsigned.
//! * **Each release is a folder** `/usr/lib/deltos/releases/<version>/bin`,
//!   and `/usr/lib/deltos/bin` is a link to the one running; `releases/previous`
//!   links the one before. Applying unpacks beside the running one and swaps
//!   the link in one rename; rolling back swaps it back. Two releases are
//!   kept, never more. Nothing under `/var/lib/deltos` moves: state is not
//!   rolled back (Track E §3's boundary).
//! * **Only newer**: a version not above the running one is refused; going
//!   back is `roll_back_update`, to the one kept.
//! * **Restart:** a few seconds after the action ends, so the admin's screen
//!   reads its end first, shelld asks systemd to restart DeltOS's own
//!   long-running services, itself included. The one-shot programs run the
//!   new release at their next run.
//! * Rolling back on its own when the new release fails its health check is
//!   the rollback trigger of contract §13, whose window and failure count are
//!   measured on real hardware, never guessed: not built.

use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use deltos_net::actions::{Caller, IdentityCheck, Refusal};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub const PERMISSION: &str = "system.update";
pub const SUFFIX: &str = ".deltos-update";
pub const SIG_SUFFIX: &str = ".minisig";
pub const RELEASE: &str = "release.json";
/// Every program a release carries: what `system/install.sh` installs.
pub const PROGRAMS: &[&str] = &[
    "deltd",
    "deltos-capability",
    "deltos-net-render",
    "deltos-net-provision",
    "deltos-identityd",
    "deltos-identity-provision",
    "deltos-tls-provision",
    "deltos-backup",
    "deltos-shelld",
    "deltos-pack-check",
];
/// DeltOS's own long-running services, restarted onto a new release.
pub const RESTART: &[&str] = &["deltos-identityd.service", "deltos-deltd.service", "deltos-shelld.service"];
/// Seconds between the action's end and the restart, so the admin's screen
/// reads the end before `deltd` goes away for a moment. A pause, not a
/// measured value: the WebOS polls a job at most every 2 seconds.
pub const RESTART_AFTER_SECONDS: u64 = 3;
/// Most bytes `release.json` may hold, and its notes.
const RELEASE_MAX: u64 = 64 * 1024;
const NOTES_MAX: usize = 4000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub code: &'static str,
    pub detail: String,
}
fn bad(d: impl Into<String>) -> Problem {
    Problem { code: "invalid_request", detail: d.into() }
}
fn sig(d: impl Into<String>) -> Problem {
    Problem { code: "signature_invalid", detail: d.into() }
}
fn io(e: impl std::fmt::Display) -> Problem {
    Problem { code: "internal", detail: e.to_string() }
}

/// What a release says about itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Release {
    pub schema: u32,
    /// `MAJOR.MINOR.PATCH`.
    pub version: String,
    /// What changed, in plain words, shown to the admin before applying.
    #[serde(default)]
    pub notes: String,
}

pub fn parse_version(v: &str) -> Option<(u64, u64, u64)> {
    let mut p = v.split('.');
    let mut n = || -> Option<u64> {
        let s = p.next()?;
        if s.is_empty() || s.len() > 9 || !s.bytes().all(|b| b.is_ascii_digit()) || (s.len() > 1 && s.starts_with('0')) {
            return None;
        }
        s.parse().ok()
    };
    let t = (n()?, n()?, n()?);
    p.next().is_none().then_some(t)
}

impl Release {
    fn check(&self) -> Result<(), Problem> {
        if self.schema != 1 {
            return Err(bad(format!("release schema {} is not one this box reads", self.schema)));
        }
        if parse_version(&self.version).is_none() {
            return Err(bad(format!("{:?} is not a version (MAJOR.MINOR.PATCH)", self.version)));
        }
        if self.notes.chars().count() > NOTES_MAX {
            return Err(bad("the release notes are too long"));
        }
        Ok(())
    }
}

/// Where releases live (`/usr/lib/deltos` on a box).
#[derive(Debug, Clone)]
pub struct Layout {
    pub lib: PathBuf,
}

impl Layout {
    pub fn under(root: &Path) -> Layout {
        Layout { lib: root.join("usr/lib/deltos") }
    }
    pub fn box_default() -> Layout {
        Layout { lib: "/usr/lib/deltos".into() }
    }
    fn bin(&self) -> PathBuf {
        self.lib.join("bin")
    }
    fn releases(&self) -> PathBuf {
        self.lib.join("releases")
    }
    fn previous_link(&self) -> PathBuf {
        self.releases().join("previous")
    }
    fn staging(&self) -> PathBuf {
        self.releases().join(".staging")
    }
    /// The running release: `bin` links to `releases/<version>/bin`.
    pub fn current(&self) -> Result<String, Problem> {
        let t = fs::read_link(self.bin()).map_err(|_| {
            bad("this box's programs are not in release folders (installed before updates were built); install it again with system/install.sh")
        })?;
        let v = t
            .strip_prefix("releases")
            .ok()
            .and_then(|r| r.parent())
            .and_then(|p| p.to_str())
            .filter(|v| parse_version(v).is_some())
            .ok_or_else(|| bad(format!("{} links to {}, not a release", self.bin().display(), t.display())))?;
        Ok(v.to_string())
    }
    pub fn previous(&self) -> Option<String> {
        let t = fs::read_link(self.previous_link()).ok()?;
        let v = t.to_str()?.to_string();
        (parse_version(&v).is_some() && self.releases().join(&v).join("bin").is_dir()).then_some(v)
    }
}

/// Swap a link in one rename: `link` → `target`.
fn relink(link: &Path, target: &Path) -> Result<(), Problem> {
    let tmp = link.with_extension("new-link");
    let _ = fs::remove_file(&tmp);
    std::os::unix::fs::symlink(target, &tmp).map_err(io)?;
    fs::rename(&tmp, link).map_err(io)?;
    if let Some(d) = link.parent() {
        if let Ok(f) = fs::File::open(d) {
            let _ = f.sync_all();
        }
    }
    Ok(())
}

/// The update key. `None` when the box has none: every update is refused.
pub struct Trust {
    key: Option<minisign_verify::PublicKey>,
}

impl Trust {
    pub fn none() -> Trust {
        Trust { key: None }
    }
    pub fn from_base64(b64: &str) -> Result<Trust, String> {
        Ok(Trust { key: Some(minisign_verify::PublicKey::from_base64(b64.trim()).map_err(|e| format!("update key: {e}"))?) })
    }
    pub fn from_file(p: &Path) -> Result<Trust, String> {
        let text = fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
        let key = minisign_verify::PublicKey::decode(&text)
            .or_else(|_| minisign_verify::PublicKey::from_base64(text.trim()))
            .map_err(|e| format!("{}: {e}", p.display()))?;
        Ok(Trust { key: Some(key) })
    }
    fn verify(&self, bundle: &Path, signature: &Path) -> Result<(), Problem> {
        let key = self.key.as_ref().ok_or_else(|| sig("this box has no update signing key set, so it applies no update"))?;
        let st = fs::read_to_string(signature).map_err(|_| sig("the update has no signature beside it"))?;
        if st.len() > 4096 {
            return Err(sig("the signature file is not a minisign signature"));
        }
        let s = minisign_verify::Signature::decode(&st).map_err(|e| sig(format!("the signature cannot be read: {e}")))?;
        let mut v = key.verify_stream(&s).map_err(|e| sig(format!("not signed by the update key: {e}")))?;
        let mut f = fs::File::open(bundle).map_err(io)?;
        let mut buf = vec![0u8; 1 << 16];
        loop {
            let n = f.read(&mut buf).map_err(io)?;
            if n == 0 {
                break;
            }
            v.update(&buf[..n]);
        }
        v.finalize().map_err(|_| sig("the update does not match its signature"))
    }
}

/// `<origin>/<file>.deltos-update`.
pub fn check_source_id(s: &str) -> Result<(), Problem> {
    let plain = |x: &str| !x.is_empty() && !x.starts_with('.') && x.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
    match s.split_once('/') {
        Some((o, f)) if s.len() <= 160 && plain(o) && plain(f) && f.ends_with(SUFFIX) => Ok(()),
        _ => Err(bad(format!("{s:?} is not an update from the updates listing"))),
    }
}

/// Folders updates are found in, by name (each drive's top folder, `--update-source`).
pub struct Folders(pub Vec<(String, PathBuf)>);

impl Folders {
    fn resolve(&self, source: &str) -> Result<(PathBuf, PathBuf), Problem> {
        check_source_id(source)?;
        let (origin, file) = source.split_once('/').unwrap();
        let dir = self.0.iter().find(|(o, _)| o == origin).map(|(_, d)| d.clone()).ok_or_else(|| bad(format!("no update source {origin:?}; list the updates again")))?;
        let p = dir.join(file);
        match fs::symlink_metadata(&p) {
            Ok(m) if m.is_file() => Ok((p, dir.join(format!("{file}{SIG_SUFFIX}")))),
            _ => Err(bad(format!("{source} is not there any more; list the updates again"))),
        }
    }
}

/// `release.json` from a verified bundle, without unpacking anything else.
fn read_release(bundle: &Path) -> Result<Release, Problem> {
    let mut ar = tar::Archive::new(fs::File::open(bundle).map_err(io)?);
    for e in ar.entries().map_err(|e| bad(format!("the update is not a tar file: {e}")))? {
        let e = e.map_err(|e| bad(format!("the update is damaged: {e}")))?;
        let p = e.path().map_err(|e| bad(e.to_string()))?.into_owned();
        if p == Path::new(RELEASE) || p == Path::new("./release.json") {
            if e.header().entry_type() != tar::EntryType::Regular || e.size() > RELEASE_MAX {
                return Err(bad("release.json is not a small plain file"));
            }
            let mut text = String::new();
            e.take(RELEASE_MAX).read_to_string(&mut text).map_err(|e| bad(format!("release.json: {e}")))?;
            let r: Release = serde_json::from_str(&text).map_err(|e| bad(format!("release.json: {e}")))?;
            r.check()?;
            return Ok(r);
        }
    }
    Err(bad("the update has no release.json"))
}

/// One update file on a drive, for the listing.
#[derive(Debug, Clone, Serialize)]
pub struct Offered {
    pub source: String,
    pub bytes: u64,
    /// Signed by the update key; only then are `version` and `notes` read.
    pub signed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// Newer than the release running.
    pub newer: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// The `updates` listing: what runs, what is kept, what is offered.
pub fn listing(layout: &Layout, folders: &Folders, trust: &Trust) -> Value {
    let current = layout.current();
    let cur_v = current.as_ref().ok().and_then(|v| parse_version(v));
    let mut offered = Vec::new();
    for (origin, dir) in &folders.0 {
        let Ok(rd) = fs::read_dir(dir) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let source = format!("{origin}/{name}");
            if check_source_id(&source).is_err() {
                continue;
            }
            let Ok(md) = fs::symlink_metadata(e.path()) else { continue };
            if !md.is_file() {
                continue;
            }
            let sig_path = dir.join(format!("{name}{SIG_SUFFIX}"));
            let mut o = Offered { source, bytes: md.len(), signed: false, version: None, notes: None, newer: false, problem: None };
            match trust.verify(&e.path(), &sig_path).and_then(|_| read_release(&e.path())) {
                Ok(r) => {
                    o.signed = true;
                    o.newer = matches!((parse_version(&r.version), cur_v), (Some(a), Some(b)) if a > b);
                    o.version = Some(r.version);
                    o.notes = Some(r.notes);
                }
                Err(p) => {
                    o.signed = p.code != "signature_invalid";
                    o.problem = Some(p.detail);
                }
            }
            offered.push(o);
        }
    }
    offered.sort_by(|a, b| a.source.cmp(&b.source));
    json!({
        "current": current.as_ref().ok(),
        "problem": current.as_ref().err().map(|p| &p.detail),
        "previous": layout.previous(),
        "updates": offered,
    })
}

// ------------------------------------------------------------ the actions

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    ApplyUpdate { source: String },
    RollBackUpdate,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyArgs {
    pub source: String,
}

impl Action {
    pub fn name(&self) -> &'static str {
        match self {
            Action::ApplyUpdate { .. } => "apply_update",
            Action::RollBackUpdate => "roll_back_update",
        }
    }
    pub fn permission(&self) -> &'static str {
        PERMISSION
    }
    pub fn needs_reconfirm(&self) -> bool {
        true
    }
    pub fn is_long(&self) -> bool {
        matches!(self, Action::ApplyUpdate { .. })
    }
    fn canonical_args(&self) -> String {
        match self {
            Action::ApplyUpdate { source } => format!("source={source}"),
            Action::RollBackUpdate => String::new(),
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
        format!("{} {}", self.name(), self.canonical_args()).trim_end().to_string()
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
    if !id.has_permission(&profile, PERMISSION) {
        return Err(Refusal::PermissionDenied);
    }
    if let Action::ApplyUpdate { source } = &action {
        check_source_id(source).map_err(|p| Refusal::Invalid(p.detail))?;
    }
    let t = caller.confirmation_ticket.ok_or(Refusal::ConfirmationRequired)?;
    if !id.redeem_ticket(t, caller.session_ref, action.name(), &action.args_digest()) {
        return Err(Refusal::ConfirmationRequired);
    }
    Ok(Authorized { action, by: profile })
}

/// Unpack a verified update into `into`: `release.json` and exactly
/// [`PROGRAMS`] under `bin/`, each a plain file, programs `0755`.
fn unpack(bundle: &Path, into: &Path) -> Result<(), Problem> {
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir_all(into.join("bin")).map_err(io)?;
    // every service's user runs these: the folders must be open to them
    // whatever shelld's own umask (0027) made them (found on the emulated
    // ARM64 box, 2026-11-30: deltd could not start from a 0750 folder)
    for d in [into.to_path_buf(), into.join("bin")] {
        fs::set_permissions(&d, fs::Permissions::from_mode(0o755)).map_err(io)?;
    }
    let mut ar = tar::Archive::new(fs::File::open(bundle).map_err(io)?);
    let mut seen = std::collections::BTreeSet::new();
    for e in ar.entries().map_err(|e| bad(format!("the update is not a tar file: {e}")))? {
        let mut e = e.map_err(|e| bad(format!("the update is damaged: {e}")))?;
        let path = e.path().map_err(|e| bad(e.to_string()))?.into_owned();
        let parts: Vec<String> = path
            .components()
            .filter(|c| !matches!(c, Component::CurDir))
            .map(|c| match c {
                Component::Normal(x) => Ok(x.to_string_lossy().into_owned()),
                _ => Err(bad(format!("the update names a path outside itself: {}", path.display()))),
            })
            .collect::<Result<_, _>>()?;
        let kind = e.header().entry_type();
        let rel = match parts.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
            [] | ["bin"] if kind == tar::EntryType::Directory => continue,
            [RELEASE] if kind == tar::EntryType::Regular => {
                // already read and checked from the same verified file
                continue;
            }
            ["bin", p] if kind == tar::EntryType::Regular && PROGRAMS.contains(p) => format!("bin/{p}"),
            _ => return Err(bad(format!("the update holds {} ({kind:?}), which is not one of DeltOS's programs", path.display()))),
        };
        if !seen.insert(rel.clone()) {
            return Err(bad(format!("the update holds {rel} twice")));
        }
        let out = into.join(&rel);
        let mut f = fs::OpenOptions::new().write(true).create_new(true).open(&out).map_err(io)?;
        std::io::copy(&mut e, &mut f).map_err(io)?;
        f.sync_all().map_err(io)?;
        fs::set_permissions(&out, fs::Permissions::from_mode(0o755)).map_err(io)?;
    }
    let missing: Vec<&str> = PROGRAMS.iter().copied().filter(|p| !seen.contains(&format!("bin/{p}"))).collect();
    if !missing.is_empty() {
        return Err(bad(format!("the update leaves out {}", missing.join(", "))));
    }
    Ok(())
}

/// Ask systemd to restart DeltOS's own services onto the release now linked,
/// a moment after this action's answer has gone back.
fn restart_soon(host: Arc<dyn crate::power::Host>) {
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(RESTART_AFTER_SECONDS));
        if let Err(e) = host.restart_no_block(RESTART) {
            eprintln!("deltos-shelld: restarting onto the new release: {e}");
        }
    });
}

pub fn perform(layout: &Layout, folders: &Folders, trust: &Trust, host: Arc<dyn crate::power::Host>, z: Authorized) -> Result<Value, Problem> {
    let current = layout.current()?;
    match z.action {
        Action::ApplyUpdate { source } => {
            let (file, signature) = folders.resolve(&source)?;
            // a copy on the box's own disk, checked and read from there only,
            // so a drive changing under us changes nothing
            let staging = layout.staging();
            let _ = fs::remove_dir_all(&staging);
            fs::create_dir_all(&staging).map_err(io)?;
            let copy = staging.join("update.tar");
            let copy_sig = staging.join("update.minisig");
            fs::copy(&file, &copy).map_err(io)?;
            fs::copy(&signature, &copy_sig).map_err(|_| sig("the update has no signature beside it"))?;
            let done = (|| {
                trust.verify(&copy, &copy_sig)?;
                let r = read_release(&copy)?;
                if parse_version(&r.version) <= parse_version(&current) {
                    return Err(bad(format!("{} is not newer than {current}, which this box runs; going back is Roll back", r.version)));
                }
                let dir = staging.join("release");
                unpack(&copy, &dir)?;
                let to = layout.releases().join(&r.version);
                let _ = fs::remove_dir_all(&to); // a half-kept older attempt
                fs::rename(&dir, &to).map_err(io)?;
                relink(&layout.previous_link(), Path::new(&current))?;
                relink(&layout.bin(), &Path::new("releases").join(&r.version).join("bin"))?;
                // two releases kept, never more
                if let Ok(rd) = fs::read_dir(layout.releases()) {
                    for e in rd.flatten() {
                        let n = e.file_name().to_string_lossy().into_owned();
                        if parse_version(&n).is_some() && n != r.version && n != current {
                            let _ = fs::remove_dir_all(e.path());
                        }
                    }
                }
                Ok(json!({ "version": r.version, "previous": current, "restarting": RESTART }))
            })();
            let _ = fs::remove_dir_all(&staging);
            let out = done?;
            restart_soon(host);
            Ok(out)
        }
        Action::RollBackUpdate => {
            let prev = layout.previous().ok_or_else(|| bad("there is no earlier release kept on this box"))?;
            relink(&layout.bin(), &Path::new("releases").join(&prev).join("bin"))?;
            relink(&layout.previous_link(), Path::new(&current))?;
            restart_soon(host);
            Ok(json!({ "version": prev, "previous": current, "restarting": RESTART }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_and_sources_are_checked() {
        assert!(parse_version("0.2.0") > parse_version("0.1.9"));
        assert!(parse_version("1.0.0") > parse_version("0.99.99"));
        for b in ["1.0", "01.0.0", "1.0.0.0", "1.0.0-rc1", ""] {
            assert!(parse_version(b).is_none(), "{b}");
        }
        assert!(check_source_id("usb-stick/deltos-0.2.0.deltos-update").is_ok());
        for b in ["usb-stick/x.tar", "../x.deltos-update", "a/.x.deltos-update", "a/b/c.deltos-update"] {
            assert!(check_source_id(b).is_err(), "{b}");
        }
    }

    #[test]
    fn the_running_release_is_read_from_the_link() {
        let d = tempfile::tempdir().unwrap();
        let l = Layout::under(d.path());
        fs::create_dir_all(l.releases().join("0.1.0/bin")).unwrap();
        assert!(l.current().is_err(), "no link yet: installed before updates");
        std::os::unix::fs::symlink("releases/0.1.0/bin", l.bin()).unwrap();
        assert_eq!(l.current().unwrap(), "0.1.0");
        assert_eq!(l.previous(), None);
        relink(&l.previous_link(), Path::new("0.0.9")).unwrap();
        assert_eq!(l.previous(), None, "a link to a release that is not there is not one");
    }
}
