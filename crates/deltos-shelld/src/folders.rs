//! Drive folders given to an add-on (`docs/media-hub.md` §4, stage 41).
//!
//! An add-on whose manifest asks for `removable_storage` and whose Compose
//! file mounts the `drives` volume (`deltos_apps::compose::DRIVES_VOLUME`)
//! sees, read-only, the folders the admin chose for it on drives the box has
//! open. shelld keeps the choices in the add-on's own folder
//! (`/var/lib/deltos/apps/<id>/folders.json`) and binds each chosen folder,
//! read-only, at `/var/lib/deltos/apps/<id>/drives/<kind>/<slot>`; the
//! container's `drives` volume is that folder with `rslave`, so a folder
//! bound after the container started appears in it and one unbound goes.
//!
//! A folder is a **top-level folder** of a drive (decided under delegation:
//! the admin picks from a short list, never types a path), remembered by
//! the drive's filesystem UUID (its label when it has none), so the same
//! stick finds its folders again whenever it is opened, and another stick
//! in the same port does not. Opening a drive binds its folders again;
//! ejecting one unbinds them first, so nothing keeps the drive in use.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::storage::Mounter;

/// Every kind a folder may be given as; each add-on reads the kinds its
/// manifest names (`deltos_apps::manifest::Run::folder_kinds`).
pub const KINDS: &[&str] = deltos_apps::manifest::FOLDER_KINDS;
const REGISTER: &str = "folders.json";
pub const BIND_DIR: &str = "drives";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Folder {
    /// The drive's filesystem UUID, or its label.
    pub drive_key: String,
    /// The drive's label, to show.
    pub drive_label: Option<String>,
    /// A top-level folder's name on that drive.
    pub folder: String,
    /// `video`, `music` or `books`: one of the add-on's folder kinds.
    pub kind: String,
    /// Its folder name inside the add-on: `<folder>` made plain, numbered
    /// when two drives have a folder of the same name.
    pub slot: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Register {
    pub folders: Vec<Folder>,
}

fn reg_path(data: &Path, app: &str) -> PathBuf {
    data.join(app).join(REGISTER)
}

/// Where a folder is bound for the add-on.
pub fn target(data: &Path, app: &str, f: &Folder) -> PathBuf {
    data.join(app).join(BIND_DIR).join(&f.kind).join(&f.slot)
}

impl Register {
    pub fn load(data: &Path, app: &str) -> Register {
        std::fs::read(reg_path(data, app)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
    pub fn save(&self, data: &Path, app: &str) -> std::io::Result<()> {
        let p = reg_path(data, app);
        let tmp = p.with_extension("json.new");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self).unwrap())?;
        std::fs::rename(&tmp, &p)
    }
}

/// A folder's own name made safe for a path and readable in the library.
pub fn plain_slot(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' || c == ' ' || c == '.' { c } else { '_' })
        .collect::<String>()
        .trim_matches(|c| c == '.' || c == ' ')
        .chars()
        .take(64)
        .collect();
    if s.is_empty() { "folder".into() } else { s }
}

/// A top-level folder name the admin may pick: one path part, no hidden or
/// special names.
pub fn folder_name_ok(f: &str) -> bool {
    !f.is_empty() && f.len() <= 255 && !f.contains('/') && !f.contains('\0') && f != "." && f != ".." && !f.starts_with('.')
}

/// The top-level folders of an open drive, by name, sorted. Links are not
/// followed and not offered.
pub fn top_folders(drive_root: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(drive_root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().to_str().map(str::to_string))
        .filter(|n| folder_name_ok(n))
        .collect();
    v.sort();
    v
}

/// Whether something is bound at `p` now: a different device from its parent.
pub fn bound(p: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::metadata(p), p.parent().map(std::fs::metadata)) {
        (Ok(a), Some(Ok(b))) => a.dev() != b.dev(),
        _ => false,
    }
}

/// Bind one folder read-only for the add-on.
pub fn bind(m: &dyn Mounter, source: &Path, target: &Path) -> Result<(), String> {
    if bound(target) {
        return Ok(());
    }
    std::fs::create_dir_all(target).map_err(|e| format!("{}: {e}", target.display()))?;
    m.mount(&source.to_string_lossy(), "none", "bind,ro,nosuid,nodev,noexec", target)
}

/// Unbind one folder; the empty folder it leaves is taken away.
pub fn unbind(m: &dyn Mounter, target: &Path) -> Result<(), String> {
    if bound(target) {
        m.unmount(target)?;
    }
    let _ = std::fs::remove_dir(target);
    Ok(())
}

/// Every add-on that has folders: their ids.
fn apps_with_folders(data: &Path) -> Vec<String> {
    std::fs::read_dir(data)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().join(REGISTER).is_file())
        .filter_map(|e| e.file_name().to_str().map(str::to_string))
        .collect()
}

/// A drive was opened at `root`: bind its folders for every add-on.
pub fn drive_opened(m: &dyn Mounter, data: &Path, key: &str, root: &Path) -> Vec<String> {
    let mut problems = Vec::new();
    for app in apps_with_folders(data) {
        for f in Register::load(data, &app).folders.iter().filter(|f| f.drive_key == key) {
            let src = root.join(&f.folder);
            if !src.is_dir() {
                problems.push(format!("{app}: {} is not on the drive", f.folder));
                continue;
            }
            if let Err(e) = bind(m, &src, &target(data, &app, f)) {
                problems.push(format!("{app}: {}: {e}", f.folder));
            }
        }
    }
    problems
}

/// A drive is about to be ejected: unbind its folders everywhere.
pub fn drive_closing(m: &dyn Mounter, data: &Path, key: &str) -> Result<(), String> {
    for app in apps_with_folders(data) {
        for f in Register::load(data, &app).folders.iter().filter(|f| f.drive_key == key) {
            unbind(m, &target(data, &app, f))?;
        }
    }
    Ok(())
}

/// An add-on is being removed: unbind all its folders.
pub fn app_removed(m: &dyn Mounter, data: &Path, app: &str) -> Result<(), String> {
    for f in &Register::load(data, app).folders {
        unbind(m, &target(data, app, f))?;
    }
    Ok(())
}
