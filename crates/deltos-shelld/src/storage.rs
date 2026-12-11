//! Storage and removable drives: what uses the box's space, the drives
//! plugged in, and `mount_removable` / `eject_removable` (privilege
//! boundary §8, rule 19; `docs/shelld.md` §3.3).
//!
//! **Decided 2026-11-30** (rule 19 left the filesystem types to Track E,
//! which named none; chosen under Commander's delegation, recorded in
//! `docs/shelld.md` §3.3): the box mounts **FAT (`vfat`), exFAT and ext4**,
//! and nothing else. FAT and exFAT are what USB sticks and SD cards come
//! formatted as; ext4 is what a Linux machine makes. NTFS is left out: the
//! kernel's NTFS driver is the youngest and largest of the choices, and a
//! crafted drive is exactly the input rule 19 guards against; a teacher's
//! Windows-formatted drive is refused by name ("this drive's format, ntfs,
//! is not one the box opens") rather than silently ignored.
//!
//! Every mount is `nosuid,nodev,noexec,noatime`, and **read-only unless the
//! admin mounts it to write a backup** (rule 19), which needs
//! `backup.manage`. A drive is named by its kernel name from the listing
//! (`sdb1`), never by a path (rule 6), and must be one the kernel calls
//! removable or hot-plugged: the box's own disk is never offered.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::drives::DrivesDir;
use deltos_net::{Caller, IdentityCheck, Refusal};

/// The filesystem types the box mounts (decided 2026-11-30, above).
pub const FILESYSTEMS: &[&str] = &["vfat", "exfat", "ext4"];
/// Listing the box's storage and its drives.
pub const LIST_PERMISSION: &str = "admin.console";
/// Opening a drive to read packs and add-ons from it, and ejecting one.
pub const PERMISSION: &str = "content.install";
/// Opening a drive so a backup can be written to it.
pub const BACKUP_PERMISSION: &str = "backup.manage";

/// One block device the kernel reports, as `lsblk` gives it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Device {
    /// Kernel name, e.g. `sdb1`: the drive's id everywhere.
    pub name: String,
    #[serde(skip)]
    pub path: String,
    pub label: Option<String>,
    pub fstype: Option<String>,
    pub size_bytes: Option<u64>,
    /// Removable or hot-plugged (USB): the only devices ever offered.
    #[serde(skip)]
    pub removable: bool,
    #[serde(skip)]
    pub mountpoints: Vec<String>,
    /// The filesystem's UUID: how a drive's folders given to an add-on are
    /// found again (`crate::folders`).
    #[serde(skip)]
    pub uuid: Option<String>,
}

/// What a drive's folders are remembered by: its filesystem UUID, else its
/// label, else its kernel name.
pub fn drive_key(d: &Device) -> String {
    d.uuid.clone().or_else(|| d.label.clone()).unwrap_or_else(|| d.name.clone())
}

/// The programs behind the listing and the two actions (`lsblk`, `mount`,
/// `umount`); a stand-in in the browser rig, the real ones on a box.
pub trait Mounter: Send + Sync {
    fn devices(&self) -> Result<Vec<Device>, String>;
    fn mount(&self, device: &str, fstype: &str, options: &str, target: &Path) -> Result<(), String>;
    fn unmount(&self, target: &Path) -> Result<(), String>;
}

/// `lsblk`, and `systemd-mount` / `systemd-umount`: the mount is made by
/// systemd itself, in the box's own mount namespace. shelld runs in a
/// namespace of its own (its unit's `PrivateTmp` and `Protect*`), so a plain
/// `mount` there would be seen by shelld alone, and its unit may not load the
/// filesystem's kernel module either (found on the emulated ARM64 box,
/// 2026-11-30). No `fsck` is run on a drive the box does not trust.
pub struct System {
    pub lsblk: PathBuf,
    pub mount: PathBuf,
    pub umount: PathBuf,
}

impl Default for System {
    fn default() -> Self {
        System { lsblk: "lsblk".into(), mount: "systemd-mount".into(), umount: "systemd-umount".into() }
    }
}

fn run(cmd: &mut Command) -> Result<String, String> {
    let o = cmd.output().map_err(|e| e.to_string())?;
    if !o.status.success() {
        return Err(String::from_utf8_lossy(&o.stderr).trim().chars().take(400).collect());
    }
    Ok(String::from_utf8_lossy(&o.stdout).into_owned())
}

impl Mounter for System {
    fn devices(&self) -> Result<Vec<Device>, String> {
        let out = run(Command::new(&self.lsblk).args([
            "--json",
            "--bytes",
            "--list",
            "-o",
            "NAME,PATH,FSTYPE,LABEL,UUID,SIZE,RM,HOTPLUG,MOUNTPOINTS",
        ]))?;
        parse_lsblk(&out)
    }
    fn mount(&self, device: &str, fstype: &str, options: &str, target: &Path) -> Result<(), String> {
        run(Command::new(&self.mount)
            .args(["--no-ask-password", "--fsck=no", "--collect", &format!("--type={fstype}"), &format!("--options={options}"), "--", device])
            .arg(target))
        .map(|_| ())
    }
    fn unmount(&self, target: &Path) -> Result<(), String> {
        run(Command::new(&self.umount).args(["--no-ask-password", "--"]).arg(target)).map(|_| ())
    }
}

/// `lsblk --json` as util-linux 2.33–2.40 write it: `rm`/`hotplug` are
/// booleans in newer releases and `"0"`/`"1"` in older ones, and newer
/// releases give `mountpoints` (a list) where older give `mountpoint`.
pub fn parse_lsblk(text: &str) -> Result<Vec<Device>, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("lsblk: {e}"))?;
    let flag = |x: &Value| match x {
        Value::Bool(b) => *b,
        Value::String(s) => s == "1" || s == "true",
        Value::Number(n) => n.as_u64() == Some(1),
        _ => false,
    };
    let s = |x: &Value| x.as_str().filter(|s| !s.is_empty()).map(str::to_string);
    let mut out = Vec::new();
    for d in v.get("blockdevices").and_then(Value::as_array).into_iter().flatten() {
        let Some(name) = s(&d["name"]) else { continue };
        let mut mountpoints: Vec<String> = d["mountpoints"].as_array().into_iter().flatten().filter_map(s).collect();
        if let Some(m) = s(&d["mountpoint"]) {
            mountpoints.push(m);
        }
        out.push(Device {
            path: s(&d["path"]).unwrap_or_else(|| format!("/dev/{name}")),
            name,
            label: s(&d["label"]),
            fstype: s(&d["fstype"]),
            size_bytes: d["size"].as_u64().or_else(|| d["size"].as_str().and_then(|x| x.parse().ok())),
            removable: flag(&d["rm"]) || flag(&d["hotplug"]),
            mountpoints,
            uuid: s(&d["uuid"]),
        });
    }
    Ok(out)
}

fn plain(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// A drive as Box settings shows it: every removable device with a
/// filesystem, whether the box opens its format, and whether it is open.
#[derive(Debug, Clone, Serialize)]
pub struct DriveRow {
    pub id: String,
    pub label: Option<String>,
    pub fstype: Option<String>,
    pub size_bytes: Option<u64>,
    /// The box opens this format (FAT, exFAT, ext4).
    pub supported: bool,
    /// Open under the drives folder, by this id.
    pub open: bool,
    /// Open for writing (to take a backup).
    pub writable: bool,
    /// Open somewhere else (not by the box): left alone.
    pub busy: bool,
}

/// What uses the box's own space.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Space {
    pub total_bytes: Option<u64>,
    pub free_bytes: Option<u64>,
    pub packs_bytes: u64,
    pub pack_data_bytes: u64,
    pub addon_bytes: u64,
}

pub struct Places<'a> {
    pub packs: &'a Path,
    pub packs_data: &'a Path,
    pub addon_programs: &'a Path,
    pub addon_data: &'a Path,
}

/// Bytes in files under `p`, never following a link.
pub fn tree_bytes(p: &Path) -> u64 {
    let Ok(m) = std::fs::symlink_metadata(p) else { return 0 };
    if m.is_file() {
        return m.len();
    }
    if !m.is_dir() {
        return 0;
    }
    std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| tree_bytes(&e.path())).sum()
}

fn total_bytes(p: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(p.as_os_str().as_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: statvfs writes into `s`, which is a statvfs.
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return None;
    }
    Some(s.f_blocks as u64 * s.f_frsize as u64)
}

pub fn space(at: &Places) -> Space {
    Space {
        total_bytes: total_bytes(at.packs),
        free_bytes: crate::addons::free_bytes(at.packs).ok(),
        packs_bytes: tree_bytes(at.packs),
        pack_data_bytes: tree_bytes(at.packs_data),
        addon_bytes: tree_bytes(at.addon_data) + tree_bytes(at.addon_programs).saturating_sub(base_manifest_bytes(at.addon_programs)),
    }
}

/// The base services' own manifests sit beside the add-ons' bundles; they
/// are the system's, not an add-on's.
fn base_manifest_bytes(programs: &Path) -> u64 {
    std::fs::read_dir(programs)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "toml"))
        .filter_map(|e| std::fs::symlink_metadata(e.path()).ok())
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .sum()
}

pub fn drives(m: &dyn Mounter, dir: &DrivesDir) -> Result<Vec<DriveRow>, String> {
    let open: Vec<crate::drives::Drive> = dir.list();
    let mut rows: Vec<DriveRow> = m
        .devices()?
        .into_iter()
        .filter(|d| d.removable && d.fstype.is_some() && plain(&d.name))
        .map(|d| {
            let here = open.iter().find(|o| o.id == d.name);
            let ours = dir.0.join(&d.name);
            let busy = here.is_none() && d.mountpoints.iter().any(|p| Path::new(p) != ours);
            DriveRow {
                supported: d.fstype.as_deref().is_some_and(|f| FILESYSTEMS.contains(&f)),
                open: here.is_some() || d.mountpoints.iter().any(|p| Path::new(p) == ours),
                writable: here.is_some_and(|o| o.writable),
                busy,
                id: d.name,
                label: d.label,
                fstype: d.fstype,
                size_bytes: d.size_bytes,
            }
        })
        .collect();
    // a drive root opened at the console (or a stand-in) is listed too
    for o in open {
        if !rows.iter().any(|r| r.id == o.id) {
            rows.push(DriveRow { id: o.id, label: None, fstype: None, size_bytes: None, supported: true, open: true, writable: o.writable, busy: false });
        }
    }
    rows.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(rows)
}

// ------------------------------------------------------------ the actions

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    MountRemovable { drive: String, for_backup: bool },
    EjectRemovable { drive: String },
    /// Give an add-on a top-level folder of an open drive, read-only, or
    /// take it back (`crate::folders`).
    SetAddonFolder { app: String, drive: String, folder: String, kind: String, on: bool },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FolderArgs {
    pub id: String,
    pub drive: String,
    pub folder: String,
    pub kind: String,
    pub on: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MountArgs {
    pub drive: String,
    #[serde(default)]
    pub for_backup: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DriveArg {
    pub drive: String,
}

impl Action {
    pub fn name(&self) -> &'static str {
        match self {
            Action::MountRemovable { .. } => "mount_removable",
            Action::EjectRemovable { .. } => "eject_removable",
            Action::SetAddonFolder { .. } => "set_addon_folder",
        }
    }
    /// Opening for writing is for a backup, so it is a backup permission.
    pub fn permission(&self) -> &'static str {
        match self {
            Action::MountRemovable { for_backup: true, .. } => BACKUP_PERMISSION,
            Action::SetAddonFolder { .. } => crate::addons::MANAGE,
            _ => PERMISSION,
        }
    }
    pub fn needs_reconfirm(&self) -> bool {
        false
    }
    pub fn is_long(&self) -> bool {
        false
    }
    fn canonical_args(&self) -> String {
        match self {
            Action::MountRemovable { drive, for_backup } => format!("drive={drive}\nfor_backup={for_backup}"),
            Action::EjectRemovable { drive } => format!("drive={drive}"),
            Action::SetAddonFolder { app, drive, folder, kind, on } => format!("id={app}\ndrive={drive}\nfolder={folder}\nkind={kind}\non={on}"),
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
    let (Action::MountRemovable { drive, .. } | Action::EjectRemovable { drive } | Action::SetAddonFolder { drive, .. }) = &action;
    if !plain(drive) {
        return Err(Refusal::Invalid(format!("{drive:?} is not a drive id")));
    }
    if let Action::SetAddonFolder { app, folder, kind, .. } = &action {
        if !plain(app) {
            return Err(Refusal::Invalid(format!("{app:?} is not an add-on id")));
        }
        if !crate::folders::folder_name_ok(folder) {
            return Err(Refusal::Invalid(format!("{folder:?} is not a folder at the top of a drive")));
        }
        if !crate::folders::KINDS.contains(&kind.as_str()) {
            return Err(Refusal::Invalid(format!("{kind:?} is not one of {:?}", crate::folders::KINDS)));
        }
    }
    Ok(Authorized { action, by: profile })
}

/// Mount options for a type (rule 19). FAT and exFAT have no owners on the
/// drive, so files are root's and readable by every local service.
pub fn options(fstype: &str, writable: bool) -> String {
    let mut o = vec!["nosuid", "nodev", "noexec", "noatime", if writable { "rw" } else { "ro" }];
    if fstype == "vfat" || fstype == "exfat" {
        o.extend(["uid=0", "gid=0", "fmask=0133", "dmask=0022"]);
    }
    o.join(",")
}

fn err(code: &str, d: impl Into<String>) -> (String, String) {
    (code.to_string(), d.into())
}

pub fn perform(m: &dyn Mounter, dir: &DrivesDir, apps: &crate::addons::Layout, z: Authorized) -> Result<Value, (String, String)> {
    match &z.action {
        Action::MountRemovable { drive, for_backup } => {
            let d = m
                .devices()
                .map_err(|e| err("internal", e))?
                .into_iter()
                .find(|d| &d.name == drive && d.removable)
                .ok_or_else(|| err("invalid_request", format!("no removable drive {drive:?} is plugged in")))?;
            let fstype = d.fstype.clone().ok_or_else(|| err("invalid_request", format!("{drive} has no filesystem the box can read")))?;
            if !FILESYSTEMS.contains(&fstype.as_str()) {
                return Err(err("invalid_request", format!("this drive's format, {fstype}, is not one the box opens (FAT, exFAT or ext4)")));
            }
            let target = dir.0.join(drive);
            if dir.list().iter().any(|o| &o.id == drive) {
                return Err(err("invalid_request", format!("{drive} is open already; eject it first to open it another way")));
            }
            if !d.mountpoints.is_empty() {
                return Err(err("invalid_request", format!("{drive} is in use elsewhere on the box")));
            }
            match std::fs::create_dir(&target) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && std::fs::read_dir(&target).map(|mut r| r.next().is_none()).unwrap_or(false) => {}
                Err(e) => return Err(err("internal", format!("cannot make the folder for {drive}: {e}"))),
            }
            if let Err(e) = m.mount(&d.path, &fstype, &options(&fstype, *for_backup), &target) {
                let _ = std::fs::remove_dir(&target);
                return Err(err("internal", format!("{drive} could not be opened: {e}")));
            }
            // the folders add-ons were given on this drive come back
            let problems = crate::folders::drive_opened(m, &apps.data, &drive_key(&d), &target);
            Ok(serde_json::json!({ "drive": drive, "open": true, "writable": for_backup, "fstype": fstype, "folder_problems": problems }))
        }
        Action::EjectRemovable { drive } => {
            let target = dir.0.join(drive);
            let known = dir.list().iter().any(|o| &o.id == drive) || std::fs::symlink_metadata(&target).is_ok_and(|m| m.is_dir());
            if !known {
                return Err(err("invalid_request", format!("{drive} is not open")));
            }
            // the add-ons' folders on it go first, so nothing keeps it in use
            if let Some(d) = m.devices().ok().and_then(|ds| ds.into_iter().find(|d| &d.name == drive)) {
                crate::folders::drive_closing(m, &apps.data, &drive_key(&d))
                    .map_err(|e| err("internal", format!("{drive} is still in use by an add-on, so it was not ejected: {e}")))?;
            }
            // writes still in memory go to the drive first
            // SAFETY: sync takes no arguments and cannot fail.
            unsafe { libc::sync() };
            m.unmount(&target).map_err(|e| err("internal", format!("{drive} is still in use, so it was not ejected: {e}")))?;
            let _ = std::fs::remove_dir(&target);
            Ok(serde_json::json!({ "drive": drive, "ejected": true }))
        }
        Action::SetAddonFolder { app, drive, folder, kind, on } => set_addon_folder(m, dir, apps, app, drive, folder, kind, *on),
    }
}

#[allow(clippy::too_many_arguments)]
fn set_addon_folder(
    m: &dyn Mounter,
    dir: &DrivesDir,
    apps: &crate::addons::Layout,
    app: &str,
    drive: &str,
    folder: &str,
    kind: &str,
    on: bool,
) -> Result<Value, (String, String)> {
    use crate::folders::{self, Folder, Register};
    let internal = |e: crate::addons::Error| err(e.code(), e.to_string());
    let reg = crate::addons::Register::load(apps).map_err(internal)?;
    let ms = crate::addons::installed_manifests(apps, &reg, None).map_err(internal)?;
    let m_app = ms
        .iter()
        .find(|x| x.id == app && x.kind == deltos_apps::manifest::Kind::Addon)
        .ok_or_else(|| err("invalid_request", format!("no add-on {app:?} is installed")))?;
    if !m_app.run.devices.contains(&deltos_apps::manifest::Device::RemovableStorage) {
        return Err(err("invalid_request", format!("{} does not read drives", m_app.name)));
    }
    if !m_app.run.folder_kinds().iter().any(|k| k == kind) {
        return Err(err("invalid_request", format!("{} does not read {kind} folders", m_app.name)));
    }
    let d = m
        .devices()
        .map_err(|e| err("internal", e))?
        .into_iter()
        .find(|d| d.name == drive)
        .ok_or_else(|| err("invalid_request", format!("no drive {drive:?} is plugged in")))?;
    let key = drive_key(&d);
    let mut r = Register::load(&apps.data, app);
    let i = r.folders.iter().position(|f| f.drive_key == key && f.folder == folder);
    if !on {
        if let Some(i) = i {
            let f = r.folders.remove(i);
            folders::unbind(m, &folders::target(&apps.data, app, &f)).map_err(|e| err("internal", e))?;
            r.save(&apps.data, app).map_err(|e| err("internal", e.to_string()))?;
        }
        return Ok(serde_json::json!({ "id": app, "folders": r.folders }));
    }
    // open: mounted under the drives folder (or, as eject also takes it, a
    // folder there that root made)
    let root = dir.0.join(drive);
    if !dir.list().iter().any(|o| o.id == drive) && !std::fs::symlink_metadata(&root).is_ok_and(|x| x.is_dir()) {
        return Err(err("invalid_request", format!("{drive} is not open; open it in Storage first")));
    }
    let src = root.join(folder);
    if !std::fs::symlink_metadata(&src).is_ok_and(|x| x.is_dir()) {
        return Err(err("invalid_request", format!("{folder:?} is not a folder at the top of {drive}")));
    }
    if let Some(i) = i {
        r.folders.remove(i);
    }
    let base = folders::plain_slot(folder);
    let mut slot = base.clone();
    let mut n = 2;
    while r.folders.iter().any(|f| f.kind == kind && f.slot == slot) {
        slot = format!("{base} {n}");
        n += 1;
    }
    let f = Folder { drive_key: key, drive_label: d.label.clone(), folder: folder.into(), kind: kind.into(), slot };
    folders::bind(m, &src, &folders::target(&apps.data, app, &f)).map_err(|e| err("internal", format!("{folder} could not be given to {}: {e}", m_app.name)))?;
    r.folders.push(f);
    r.save(&apps.data, app).map_err(|e| err("internal", e.to_string()))?;
    Ok(serde_json::json!({ "id": app, "folders": r.folders }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lsblk_in_both_shapes() {
        let new = r#"{"blockdevices":[{"name":"sda","path":"/dev/sda","fstype":null,"label":null,"size":64023257088,"rm":false,"hotplug":false,"mountpoints":[null]},
            {"name":"sda2","path":"/dev/sda2","fstype":"ext4","label":null,"size":63000000000,"rm":false,"hotplug":false,"mountpoints":["/"]},
            {"name":"sdb1","path":"/dev/sdb1","fstype":"vfat","label":"SCHOOL","size":15000000000,"rm":true,"hotplug":true,"mountpoints":[null]}]}"#;
        let d = parse_lsblk(new).unwrap();
        assert_eq!(d.len(), 3);
        assert!(!d[1].removable && d[1].mountpoints == ["/"]);
        assert!(d[2].removable && d[2].label.as_deref() == Some("SCHOOL") && d[2].mountpoints.is_empty());
        let old = r#"{"blockdevices":[{"name":"sdc1","path":"/dev/sdc1","fstype":"exfat","label":"","size":"8000000000","rm":"1","hotplug":"1","mountpoint":"/media/x"}]}"#;
        let d = parse_lsblk(old).unwrap();
        assert_eq!((d[0].removable, d[0].size_bytes, d[0].label.clone(), d[0].mountpoints.clone()), (true, Some(8000000000), None, vec!["/media/x".to_string()]));
    }

    #[test]
    fn mounts_never_run_programs_and_are_read_only_unless_for_a_backup() {
        assert_eq!(options("vfat", false), "nosuid,nodev,noexec,noatime,ro,uid=0,gid=0,fmask=0133,dmask=0022");
        assert_eq!(options("ext4", true), "nosuid,nodev,noexec,noatime,rw");
        assert_eq!(Action::MountRemovable { drive: "sdb1".into(), for_backup: true }.permission(), "backup.manage");
        assert_eq!(Action::MountRemovable { drive: "sdb1".into(), for_backup: false }.permission(), "content.install");
    }
}
