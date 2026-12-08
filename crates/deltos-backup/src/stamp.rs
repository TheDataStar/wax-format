//! When this box's state was last saved to a drive (docs/box-backup.md §7).
//!
//! One small file, `/var/lib/deltos/last-backup/stamp.json`, written after
//! every backup that finished and after every restore. Its folder belongs to
//! root with `deltd`'s group (setgid, `0750`), so `deltd` can say when the
//! box was last backed up without a person's session: to a paired box's
//! signed status, and on the Overview however long ago it was. The action
//! log cannot answer that: only its newest 200 entries are read.
//!
//! It holds a time, the backup's file name and its size; never the drive,
//! the passphrase or anything about people. It is not itself backed up
//! ([`crate::set`]): a restore writes it from the backup it restored, since
//! the box's state is then exactly that backup's.

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{set, Layout};

/// The stamp's contents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    /// When the backup was made (Unix seconds).
    pub at: i64,
    /// Its file name on the drive.
    pub backup_id: Option<String>,
    /// Its size in bytes, when this box wrote it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    /// Set when the stamp came from a restore: when the restore was made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restored_at: Option<i64>,
}

/// Where the stamp is under a state tree.
pub fn path(root: &Path) -> PathBuf {
    root.join(set::STAMP_FILE)
}

/// Write the stamp: a whole new file renamed over the old, so a reader
/// never sees half of one.
pub fn write(layout: &Layout, s: &Stamp) -> std::io::Result<()> {
    let dir = layout.root.join(set::STAMP_DIR);
    if !dir.is_dir() {
        // a real box has it from tmpfiles (root, deltd's group, setgid)
        fs::create_dir(&dir)?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o750))?;
    }
    let tmp = dir.join(".stamp.json.part");
    let mut f = fs::File::create(&tmp)?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o640))?;
    f.write_all(&serde_json::to_vec(s).map_err(std::io::Error::other)?)?;
    f.sync_all()?;
    fs::rename(&tmp, path(&layout.root))?;
    fs::File::open(&dir)?.sync_all()
}

/// Read the stamp; `None` when there is none or it cannot be read.
pub fn read(root: &Path) -> Option<Stamp> {
    serde_json::from_slice(&fs::read(path(root)).ok()?).ok()
}
