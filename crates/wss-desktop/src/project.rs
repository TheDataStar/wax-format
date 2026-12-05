//! Projects: one source and the recipe that turns it into a pack, kept on
//! disk so the app can be closed and opened again.
//!
//! ```text
//! <data>/projects/<id>/project.json   what the window lists (this file's Project)
//! <data>/projects/<id>/wss.toml       the recipe, exactly as `wss --recipe` reads it
//! <data>/projects/<id>/build/         the build in progress, and the reports of the last one
//! <data>/library/packs/<file>.wax     the finished pack, read by the preview (delt-desktop)
//! ```
//!
//! The recipe is the same file the command line uses, so a project made in
//! the window can be rebuilt with `wss convert --recipe wss.toml` and give
//! the same bytes (WSS spec: "everything in the UI is also in the command
//! line").

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use wss_core::{Recipe, SourceKind};

/// Where a project stands, as the window shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Set up, never built.
    New,
    /// A build is running now.
    Building,
    /// Built; nobody has looked through it yet.
    NeedsReview,
    /// Built and looked through; ready for DeltOS.
    Reviewed,
    /// The last build failed (the reason is kept).
    Failed,
    /// The last build was stopped by the person.
    Stopped,
}

/// One kind of problem in a finished pack, counted.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProblemCount {
    /// `wss_core::report::NoteKind` in snake case (`uncaptured_page`, …).
    pub kind: String,
    /// What it means, in plain words.
    pub plain: String,
    pub count: u64,
}

/// What the last finished build made.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BuildSummary {
    pub finished_at: u64,
    pub seconds: u64,
    pub archive_uuid: String,
    /// The pack's file name in the library folder.
    pub pack_file: String,
    pub pack_bytes: u64,
    /// What was read from the source: bytes fetched for a website, the
    /// file's size for a file, the folder's total for a folder.
    pub source_bytes: u64,
    pub entries: u64,
    pub redirects: u64,
    /// Pages in the search index.
    pub indexed: u64,
    pub dictionary: String,
    pub license: Option<String>,
    pub license_review_required: bool,
    pub problems: Vec<ProblemCount>,
    /// Contract §11 codes and counts, as in the build report.
    pub warnings: BTreeMap<String, u64>,
    /// The pack's edition (its manifest `version`) after this build.
    #[serde(default)]
    pub version: Option<String>,
    /// Set when this build was a capture again as an update of the pack.
    #[serde(default)]
    pub update: Option<UpdateNote>,
    /// The video and sound files in the pack after this build.
    #[serde(default)]
    pub media: MediaCount,
}

/// Video and sound files in a pack, kept as they are (not re-encoded).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct MediaCount {
    pub videos: u64,
    pub sounds: u64,
    /// Their size together, which is most of the pack when there are many.
    pub bytes: u64,
    /// Videos this build replaced by a smaller copy, and what that saved.
    #[serde(default)]
    pub made_smaller: u64,
    #[serde(default)]
    pub saved_bytes: u64,
}

impl MediaCount {
    /// Counts the live video and sound files in a pack.
    pub fn of(pack: &std::path::Path) -> MediaCount {
        let mut m = MediaCount::default();
        let Ok(r) = wax_core::WaxReader::open(pack) else { return m };
        for e in r.entries().flatten() {
            if e.is_tombstone() || e.is_redirect() {
                continue;
            }
            let mime = e.mime.as_deref().unwrap_or("").split(';').next().unwrap_or("").trim().to_ascii_lowercase();
            if mime.starts_with("video/") {
                m.videos += 1;
            } else if mime.starts_with("audio/") || mime == "application/ogg" {
                m.sounds += 1;
            } else {
                continue;
            }
            m.bytes += e.uncompressed_length;
        }
        m
    }
}

/// What capturing again as an update did to the pack.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UpdateNote {
    /// False when the source had not changed: nothing was written.
    pub appended: bool,
    pub added: u64,
    pub changed: u64,
    pub removed: u64,
    /// What a box that has the edition before downloads for this one.
    pub download_bytes: u64,
    /// Updates still possible before the pack must be built fresh (a pack
    /// holds at most 64 parts, SPEC §5.1).
    pub updates_left: u64,
}

/// One edition of the pack, newest last.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Edition {
    pub version: Option<String>,
    /// Built from nothing (`false`), or an update appended to the edition
    /// before it (`true`), which can be undone.
    pub is_update: bool,
    pub summary: BuildSummary,
}

/// One project, as `project.json` holds it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub kind: SourceKind,
    /// A web address, or a file or folder path.
    pub source: String,
    pub created_at: u64,
    pub updated_at: u64,
    pub status: Status,
    /// Why the last build failed or stopped, in plain words.
    pub last_error: Option<String>,
    pub last_build: Option<BuildSummary>,
    pub reviewed_at: Option<u64>,
    /// Every edition since the pack was last built from nothing.
    #[serde(default)]
    pub editions: Vec<Edition>,
    /// The person's own notes about this pack, for while they review it.
    #[serde(default)]
    pub notes: String,
}

/// A project plus its recipe, as the window edits it.
#[derive(Debug, Clone, Serialize)]
pub struct ProjectView {
    #[serde(flatten)]
    pub project: Project,
    pub recipe: Recipe,
}

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// A file-name-safe, readable stem: `Field Guide!` → `field-guide`.
pub fn slug(name: &str) -> String {
    let mut s = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            s.push(c.to_ascii_lowercase());
        } else if !s.ends_with('-') && !s.is_empty() {
            s.push('-');
        }
        if s.len() >= 40 {
            break;
        }
    }
    let s = s.trim_end_matches('-').to_string();
    if s.is_empty() {
        "pack".into()
    } else {
        s
    }
}

fn random_hex(bytes: usize) -> String {
    let mut b = vec![0u8; bytes];
    getrandom::fill(&mut b).expect("the operating system's random source");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Projects on disk.
pub struct Projects {
    dir: PathBuf,
}

impl Projects {
    pub fn open(dir: PathBuf) -> Result<Projects> {
        std::fs::create_dir_all(&dir)?;
        Ok(Projects { dir })
    }

    pub fn dir_of(&self, id: &str) -> Result<PathBuf> {
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            bail!("no project {id:?}");
        }
        Ok(self.dir.join(id))
    }

    pub fn build_dir(&self, id: &str) -> Result<PathBuf> {
        Ok(self.dir_of(id)?.join("build"))
    }

    /// Make a new project. The id is the name's slug plus a random tail, so
    /// two projects with one name never share a folder.
    pub fn create(&self, name: &str, kind: SourceKind, source: &str, recipe: &Recipe) -> Result<ProjectView> {
        let id = format!("{}-{}", slug(name), random_hex(3));
        let dir = self.dir_of(&id)?;
        std::fs::create_dir_all(dir.join("build"))?;
        let t = now();
        let p = Project {
            id,
            name: name.to_string(),
            kind,
            source: source.to_string(),
            created_at: t,
            updated_at: t,
            status: Status::New,
            last_error: None,
            last_build: None,
            reviewed_at: None,
            editions: Vec::new(),
            notes: String::new(),
        };
        self.save(&p)?;
        self.save_recipe(&p.id, recipe)?;
        Ok(ProjectView { project: p, recipe: recipe.clone() })
    }

    pub fn get(&self, id: &str) -> Result<Project> {
        let f = self.dir_of(id)?.join("project.json");
        let text = std::fs::read_to_string(&f).with_context(|| format!("no project {id:?}"))?;
        Ok(serde_json::from_str(&text)?)
    }

    pub fn view(&self, id: &str) -> Result<ProjectView> {
        Ok(ProjectView { project: self.get(id)?, recipe: self.recipe(id)? })
    }

    pub fn recipe(&self, id: &str) -> Result<Recipe> {
        let f = self.dir_of(id)?.join("wss.toml");
        Recipe::from_toml(&std::fs::read_to_string(&f).with_context(|| format!("reading {}", f.display()))?)
    }

    /// The recipe file's path, for "Show the recipe".
    pub fn recipe_path(&self, id: &str) -> Result<PathBuf> {
        Ok(self.dir_of(id)?.join("wss.toml"))
    }

    /// Write through a temporary file and rename, so a crash never leaves
    /// half a file.
    fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn save(&self, p: &Project) -> Result<()> {
        let f = self.dir_of(&p.id)?.join("project.json");
        Self::write_atomic(&f, (serde_json::to_string_pretty(p)? + "\n").as_bytes())
    }

    pub fn save_recipe(&self, id: &str, r: &Recipe) -> Result<()> {
        Self::write_atomic(&self.dir_of(id)?.join("wss.toml"), r.to_toml()?.as_bytes())
    }

    /// Change a project and stamp it.
    pub fn update(&self, id: &str, f: impl FnOnce(&mut Project)) -> Result<Project> {
        let mut p = self.get(id)?;
        f(&mut p);
        p.updated_at = now();
        self.save(&p)?;
        Ok(p)
    }

    /// Every project, most recently changed first. A folder whose
    /// `project.json` cannot be read is skipped, not fatal.
    pub fn list(&self) -> Result<Vec<Project>> {
        let mut v = Vec::new();
        for e in std::fs::read_dir(&self.dir)? {
            let e = e?;
            if !e.file_type()?.is_dir() {
                continue;
            }
            if let Some(id) = e.file_name().to_str() {
                if let Ok(p) = self.get(id) {
                    v.push(p);
                }
            }
        }
        v.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(a.id.cmp(&b.id)));
        Ok(v)
    }

    pub fn remove(&self, id: &str) -> Result<()> {
        let d = self.dir_of(id)?;
        if d.is_dir() {
            std::fs::remove_dir_all(&d)?;
        }
        Ok(())
    }

    /// After a restart nothing is building: a project left `Building` by a
    /// closed window is marked stopped.
    pub fn recover(&self) -> Result<()> {
        for p in self.list()? {
            if p.status == Status::Building {
                self.update(&p.id, |p| {
                    p.status = Status::Stopped;
                    p.last_error = Some("the app was closed while this was being built".into());
                })?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_are_file_safe() {
        assert_eq!(slug("Field Guide!"), "field-guide");
        assert_eq!(slug("  ¡Hola!  "), "hola");
        assert_eq!(slug("日本語"), "pack");
        assert!(slug(&"a".repeat(100)).len() <= 40);
    }

    #[test]
    fn ids_cannot_leave_the_projects_folder() {
        let d = tempfile::tempdir().unwrap();
        let ps = Projects::open(d.path().to_path_buf()).unwrap();
        for bad in ["", "..", "../x", "a/b", "a\\b", "a.b"] {
            assert!(ps.dir_of(bad).is_err(), "{bad}");
        }
    }
}
