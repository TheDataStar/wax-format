//! Wax Service Shell for the desktop: the core of the point-and-click
//! converter.
//!
//! Everything the window does is here and tested here; the Tauri window
//! (`crates/wss-desktop-app`) only forwards calls to [`Studio::call`] and
//! answers the preview's `deltpack:` requests. A small web server in
//! `examples/studio_dev.rs` forwards the same calls over HTTP, so the same
//! page runs in an ordinary browser for screenshots and browser tests.
//!
//! * **Projects** ([`project`]): one source and its recipe (`wss.toml`, the
//!   very file `wss --recipe` reads), kept on disk.
//! * **Builds** ([`job`]): a conversion on its own thread, observed through
//!   `wss_core::progress`, polled by the window, stoppable.
//! * **Preview**: finished packs go into a library folder that an embedded
//!   Delt reader (`delt-desktop`) serves through deltlib's pack zone, the
//!   same code a DeltOS box runs, so what is reviewed here is what a box
//!   shows.

pub mod job;
pub mod options;
pub mod project;
pub mod review;

/// The URL scheme the window loads previews from (the Delt reader's).
pub use delt_desktop::content::SCHEME as PREVIEW_SCHEME;

use anyhow::{anyhow, bail, Context, Result};
use delt_desktop::store::ThemeChoice;
use delt_desktop::Desktop;
use job::{Job, JobStatus};
use project::{BuildSummary, ProblemCount, Projects, Status};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use wss_core::{Recipe, SourceKind};

/// The converter's state: projects, running builds and the preview reader.
pub struct Studio {
    data_dir: PathBuf,
    projects: Projects,
    reader: Desktop,
    jobs: Mutex<HashMap<String, Arc<Job>>>,
    /// Set by a host that serves the preview somewhere other than the
    /// `deltpack:` scheme (the development server): `http://{host}:port`.
    preview_base: RwLock<Option<String>>,
    /// The page the preview frame showed last. The frame is another origin,
    /// so the window cannot read its address; it asks for this instead.
    last_preview: Mutex<Option<delt_desktop::content::Navigated>>,
}

fn arg<T: for<'de> Deserialize<'de>>(args: &Value, key: &str) -> Result<T> {
    serde_json::from_value(args.get(key).cloned().unwrap_or(Value::Null))
        .map_err(|e| anyhow!("{key}: {e}"))
}

fn opt<T: for<'de> Deserialize<'de>>(args: &Value, key: &str) -> Result<Option<T>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => Ok(Some(serde_json::from_value(v.clone()).map_err(|e| anyhow!("{key}: {e}"))?)),
    }
}

impl Studio {
    /// Open (or create) the converter's data in `data_dir`.
    pub fn open(data_dir: impl Into<PathBuf>) -> Result<Studio> {
        let data_dir = data_dir.into();
        std::fs::create_dir_all(&data_dir)?;
        let projects = Projects::open(data_dir.join("projects"))?;
        projects.recover()?;
        let reader = Desktop::open(data_dir.join("library"))?;
        Ok(Studio {
            data_dir,
            projects,
            reader,
            jobs: Mutex::new(HashMap::new()),
            preview_base: RwLock::new(None),
            last_preview: Mutex::new(None),
        })
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn projects(&self) -> &Projects {
        &self.projects
    }

    /// The embedded reader the preview runs through.
    pub fn reader(&self) -> &Desktop {
        &self.reader
    }

    /// Serve previews from `base` (`http://{host}:8080`) instead of the
    /// `deltpack:` scheme. `{host}` is replaced by the pack's host.
    pub fn set_preview_base(&self, base: Option<String>) {
        *self.preview_base.write().unwrap_or_else(|p| p.into_inner()) = base;
    }

    fn preview_origin(&self, origin: &str) -> String {
        match &*self.preview_base.read().unwrap_or_else(|p| p.into_inner()) {
            Some(base) => {
                let host = origin.rsplit("://").next().unwrap_or(origin).trim_start_matches("deltpack.");
                base.replace("{host}", host)
            }
            None => origin.to_string(),
        }
    }

    /// Answer one preview request (the `deltpack:` scheme, or the
    /// development server's pack hosts) through the reader's pack zone, and
    /// remember the page it was.
    pub async fn serve_preview(
        &self,
        host: &str,
        method: &delt_desktop::content::Method,
        path: &str,
        headers: &delt_desktop::content::HeaderMap,
    ) -> delt_desktop::content::Served {
        let served = self.reader.serve_content(host, method, path, headers).await;
        if let Some(n) = &served.navigated {
            *self.last_preview.lock().unwrap_or_else(|p| p.into_inner()) = Some(n.clone());
        }
        served
    }

    fn jobs(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<Job>>> {
        self.jobs.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The running (or last) build of a project.
    pub fn job_of(&self, project: &str) -> Option<Arc<Job>> {
        self.jobs().values().filter(|j| j.project == project).max_by_key(|j| j.started_at).cloned()
    }

    /// One call from the window: a command name and its arguments, answered
    /// with JSON. Errors come back as plain sentences.
    pub async fn call(self: &Arc<Self>, cmd: &str, args: Value) -> std::result::Result<Value, String> {
        let me = Arc::clone(self);
        let cmd = cmd.to_string();
        // Every command but the preview's is plain blocking work (files,
        // the network for a site check): run it off the async threads.
        let joined = tokio::task::spawn_blocking(move || me.dispatch(&cmd, &args)).await;
        match joined {
            Ok(r) => r.map_err(|e| format!("{e:#}")),
            Err(_) => Err("the app hit an internal error; nothing was changed".into()),
        }
    }

    fn dispatch(self: &Arc<Self>, cmd: &str, a: &Value) -> Result<Value> {
        Ok(match cmd {
            "options" => serde_json::to_value(options::options())?,
            "theme_css" => json!(delt_desktop::theme::css()),
            "settings" => serde_json::to_value(self.reader.settings()?)?,
            "save_appearance" => {
                let theme: ThemeChoice = arg(a, "theme")?;
                serde_json::to_value(self.reader.save_appearance(theme, arg(a, "colorblind")?)?)?
            }
            "overview" => self.overview()?,
            "detect" => json!(wss_core::detect(&arg::<String>(a, "source")?)?),
            "check_site" => {
                let mut r = Recipe::default();
                if let Some(c) = opt(a, "crawl")? {
                    r.crawl = c;
                }
                serde_json::to_value(wss_core::importers::web::probe(&arg::<String>(a, "url")?, &r)?)?
            }
            "create_project" => {
                let source: String = arg(a, "source")?;
                let kind = wss_core::detect(&source)?;
                let mut recipe: Recipe = arg(a, "recipe")?;
                let name: String = arg(a, "name")?;
                let name = name.trim();
                if name.is_empty() {
                    bail!("the pack needs a name");
                }
                recipe.pack.name = Some(name.to_string());
                recipe.validate()?;
                serde_json::to_value(self.projects.create(name, kind, source.trim(), &recipe)?)?
            }
            "project" => self.project_json(&arg::<String>(a, "id")?)?,
            "save_project" => {
                let id: String = arg(a, "id")?;
                self.refuse_while_building(&id)?;
                let mut recipe: Recipe = arg(a, "recipe")?;
                let name: String = arg(a, "name")?;
                let name = name.trim().to_string();
                if name.is_empty() {
                    bail!("the pack needs a name");
                }
                recipe.pack.name = Some(name.clone());
                recipe.validate()?;
                self.projects.save_recipe(&id, &recipe)?;
                self.projects.update(&id, |p| p.name = name)?;
                self.project_json(&id)?
            }
            "delete_project" => {
                let id: String = arg(a, "id")?;
                self.refuse_while_building(&id)?;
                let p = self.projects.get(&id)?;
                let keep: bool = opt(a, "keep_pack")?.unwrap_or(false);
                if let (Some(b), false) = (&p.last_build, keep) {
                    let f = self.reader.library_dir().join(&b.pack_file);
                    if f.exists() {
                        std::fs::remove_file(&f)?;
                    }
                    self.reader.refresh()?;
                }
                self.projects.remove(&id)?;
                json!({ "deleted": id })
            }
            "build" => serde_json::to_value(self.start_build(&arg::<String>(a, "id")?)?.snapshot(0))?,
            "job" => {
                let id: String = arg(a, "project")?;
                let since: u64 = opt(a, "since")?.unwrap_or(0);
                match self.job_of(&id) {
                    Some(j) => serde_json::to_value(j.snapshot(since))?,
                    None => Value::Null,
                }
            }
            "stop" => {
                let id: String = arg(a, "project")?;
                if let Some(j) = self.job_of(&id) {
                    j.stop();
                }
                json!({ "stopping": id })
            }
            "mark_reviewed" => {
                let id: String = arg(a, "id")?;
                let reviewed: bool = arg(a, "reviewed")?;
                let p = self.projects.get(&id)?;
                if p.last_build.is_none() {
                    bail!("there is no pack to review yet");
                }
                self.projects.update(&id, |p| {
                    p.status = if reviewed { Status::Reviewed } else { Status::NeedsReview };
                    p.reviewed_at = reviewed.then(project::now);
                })?;
                self.project_json(&id)?
            }
            "previewing" => serde_json::to_value(&*self.last_preview.lock().unwrap_or_else(|p| p.into_inner()))?,
            "files" => {
                let (pack, _) = self.pack_files(&arg::<String>(a, "id")?)?;
                serde_json::to_value(review::files(&pack)?)?
            }
            "review" => {
                let (pack, report) = self.pack_files(&arg::<String>(a, "id")?)?;
                serde_json::to_value(review::review(&pack, Some(&report))?)?
            }
            "search" => {
                let id: String = arg(a, "id")?;
                let q: String = arg(a, "q")?;
                let uuid = self
                    .projects
                    .get(&id)?
                    .last_build
                    .map(|b| b.archive_uuid)
                    .ok_or_else(|| anyhow!("there is no pack to search yet"))?;
                let (status, mut v) = tokio::runtime::Handle::current().block_on(self.reader.search(&q, 100, None));
                if status != 200 {
                    bail!("search answered {status}: {}", v.get("error").and_then(Value::as_str).unwrap_or(""));
                }
                if let Some(items) = v.get_mut("items").and_then(Value::as_array_mut) {
                    items.retain(|it| it["pack"].as_str() == Some(uuid.as_str()));
                }
                v
            }
            other => bail!("the window asked for {other:?}, which this version does not have"),
        })
    }

    /// The project's finished pack and its import report.
    fn pack_files(&self, id: &str) -> Result<(PathBuf, PathBuf)> {
        let b = self.projects.get(id)?.last_build.ok_or_else(|| anyhow!("there is no pack to look through yet"))?;
        let pack = self.reader.library_dir().join(&b.pack_file);
        if !pack.is_file() {
            bail!("the pack file {} is no longer there", pack.display());
        }
        let report = self.projects.build_dir(id)?.join(format!("{}.wss-report.json", b.pack_file));
        Ok((pack, report))
    }

    fn refuse_while_building(&self, id: &str) -> Result<()> {
        if self.job_of(id).is_some_and(|j| j.is_running()) {
            bail!("this pack is being built; stop the build first");
        }
        Ok(())
    }

    fn overview(&self) -> Result<Value> {
        let packs = self.reader.packs();
        let mut list = Vec::new();
        for p in self.projects.list()? {
            let pack = p.last_build.as_ref().and_then(|b| packs.iter().find(|x| x.archive_uuid == b.archive_uuid));
            list.push(json!({
                "project": p,
                "pack_on_disk": pack.is_some(),
                "running": self.job_of(&p.id).is_some_and(|j| j.is_running()),
            }));
        }
        Ok(json!({ "projects": list, "library": self.reader.library_dir() }))
    }

    fn project_json(&self, id: &str) -> Result<Value> {
        let view = self.projects.view(id)?;
        let pack = view.project.last_build.as_ref().and_then(|b| {
            self.reader.packs().into_iter().find(|p| p.archive_uuid == b.archive_uuid).map(|mut p| {
                p.origin = self.preview_origin(&p.origin);
                p
            })
        });
        let job = self.job_of(id).map(|j| j.snapshot(u64::MAX));
        Ok(json!({
            "project": view,
            "pack": pack,
            "job": job,
            "recipe_file": self.projects.recipe_path(id)?,
        }))
    }

    /// Start building a project's pack on its own thread.
    pub fn start_build(self: &Arc<Self>, id: &str) -> Result<Arc<Job>> {
        let p = self.projects.get(id)?;
        let recipe = self.projects.recipe(id)?;
        recipe.validate()?;
        let job = {
            let mut jobs = self.jobs();
            if jobs.values().any(|j| j.project == id && j.is_running()) {
                bail!("this pack is already being built");
            }
            jobs.retain(|_, j| j.project != id);
            let job = Arc::new(Job::new(format!("{id}-{}", project::now()), id.to_string()));
            jobs.insert(job.id.clone(), Arc::clone(&job));
            job
        };
        self.projects.update(id, |p| {
            p.status = Status::Building;
            p.last_error = None;
        })?;
        let me = Arc::clone(self);
        let j = Arc::clone(&job);
        std::thread::Builder::new().name(format!("build {id}")).spawn(move || me.run_build(p, recipe, j))?;
        Ok(job)
    }

    fn run_build(&self, p: project::Project, recipe: Recipe, job: Arc<Job>) {
        let started = std::time::Instant::now();
        let result = self.build_into_library(&p, &recipe, &job, started);
        match result {
            Ok(summary) => {
                let s = summary.clone();
                let saved = self.projects.update(&p.id, |p| {
                    p.status = Status::NeedsReview;
                    p.last_build = Some(s);
                    p.reviewed_at = None;
                    p.last_error = None;
                });
                match saved {
                    Ok(_) => job.finish(JobStatus::Done, None, Some(summary)),
                    Err(e) => job.finish(JobStatus::Failed, Some(format!("{e:#}")), None),
                }
            }
            Err(e) => {
                let stopped = wss_core::progress::is_cancelled(&e);
                let why = if stopped { "you stopped it; nothing was written".to_string() } else { format!("{e:#}") };
                let _ = self.projects.update(&p.id, |p| {
                    p.status = if stopped { Status::Stopped } else { Status::Failed };
                    p.last_error = Some(why.clone());
                });
                job.finish(if stopped { JobStatus::Stopped } else { JobStatus::Failed }, Some(why), None);
            }
        }
    }

    /// Convert into the project's build folder, then put the pack into the
    /// library (replacing the project's earlier pack) for the preview.
    fn build_into_library(
        &self,
        p: &project::Project,
        recipe: &Recipe,
        job: &Job,
        started: std::time::Instant,
    ) -> Result<BuildSummary> {
        let build = self.projects.build_dir(&p.id)?;
        std::fs::create_dir_all(&build)?;
        let file = format!("{}.wax", p.id);
        let out = build.join(&file);
        let _ = std::fs::remove_file(&out);
        let o = wss_core::convert_observed(&p.source, &out, recipe, job)?;
        let source_bytes = match p.kind {
            SourceKind::Website => job.source_bytes(),
            SourceKind::Folder => folder_bytes(Path::new(&p.source)),
            _ => std::fs::metadata(&p.source).map(|m| m.len()).unwrap_or(0),
        };
        let lib = self.reader.library_dir();
        if let Some(prev) = &p.last_build {
            let _ = std::fs::remove_file(lib.join(&prev.pack_file));
        }
        let dest = lib.join(&file);
        move_file(&out, &dest).with_context(|| format!("putting the pack in {}", lib.display()))?;
        if let Some(sig) = &o.signature_sidecar {
            let _ = move_file(sig, &lib.join(format!("{file}.minisig")));
        }
        self.reader.refresh()?;
        let problems = o
            .notes
            .counts
            .iter()
            .map(|(k, n)| ProblemCount {
                kind: serde_json::to_value(k).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default(),
                plain: k.plain().to_string(),
                count: *n,
            })
            .collect();
        Ok(BuildSummary {
            finished_at: project::now(),
            seconds: started.elapsed().as_secs(),
            archive_uuid: o.archive_uuid.clone(),
            pack_file: file,
            pack_bytes: std::fs::metadata(&dest).map(|m| m.len()).unwrap_or(0),
            source_bytes,
            entries: o.entries,
            redirects: o.redirects,
            indexed: o.indexed,
            dictionary: o.dictionary.clone(),
            license: o.license.clone(),
            license_review_required: o.license_review_required,
            problems,
            warnings: o.warnings.clone(),
        })
    }
}

fn folder_bytes(dir: &Path) -> u64 {
    fn walk(d: &Path, n: &mut u64) {
        let Ok(rd) = std::fs::read_dir(d) else { return };
        for e in rd.flatten() {
            match e.file_type() {
                Ok(t) if t.is_dir() => walk(&e.path(), n),
                Ok(t) if t.is_file() => *n += e.metadata().map(|m| m.len()).unwrap_or(0),
                _ => {}
            }
        }
    }
    let mut n = 0;
    walk(dir, &mut n);
    n
}

/// Rename, or copy and delete when the two folders are on different drives.
fn move_file(from: &Path, to: &Path) -> Result<()> {
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    let part = to.with_extension("wax-part");
    std::fs::copy(from, &part)?;
    std::fs::rename(&part, to)?;
    std::fs::remove_file(from)?;
    Ok(())
}
