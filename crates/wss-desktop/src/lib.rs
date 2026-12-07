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
/// Where "Save for a box" puts the pack.
enum ExportTo {
    Folder(PathBuf),
    File(PathBuf),
}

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
            // whether videos can be made smaller here (ffmpeg found)
            "video_tools" => serde_json::json!({ "ffmpeg": wss_core::media::find_ffmpeg().is_some() }),
            "page_tools" => {
                let b = wss_core::importers::render::find_browser();
                serde_json::json!({ "browser": b.map(|b| wss_core::importers::render::browser_name(&b)) })
            }
            "read_licence" => {
                serde_json::to_value(wss_core::importers::web::read_licence_page(&arg::<String>(a, "url")?, &Recipe::default())?)?
            }
            "detect" => json!(wss_core::detect(&arg::<String>(a, "source")?)?),
            "check_file" => serde_json::to_value(wss_core::check::check_file(&arg::<String>(a, "source")?)?)?,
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
                // A ZIM's pack takes its name from the ZIM (zim2wax refuses
                // one in the recipe), so the name stays the project's own.
                recipe.pack.name = (kind != SourceKind::Zim).then(|| name.to_string());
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
                let kind = self.projects.get(&id)?.kind;
                recipe.pack.name = (kind != SourceKind::Zim).then(|| name.clone());
                recipe.validate()?;
                self.projects.save_recipe(&id, &recipe)?;
                self.projects.update(&id, |p| p.name = name)?;
                self.project_json(&id)?
            }
            // A newer copy of the same kind of source (next month's ZIM, a
            // revised book): the next build adds only what changed.
            "set_source" => {
                let id: String = arg(a, "id")?;
                self.refuse_while_building(&id)?;
                let source: String = arg(a, "source")?;
                let source = source.trim().to_string();
                let kind = wss_core::detect(&source)?;
                let p = self.projects.get(&id)?;
                if kind != p.kind || kind == SourceKind::Website {
                    bail!("this pack is made from a {}; choose another {} to update it", kind_words(p.kind), kind_words(p.kind));
                }
                serde_json::to_value(self.projects.update(&id, |p| p.source = source)?)?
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
            "build" => {
                let fresh: bool = opt(a, "fresh")?.unwrap_or(false);
                let id: String = arg(a, "id")?;
                if opt(a, "start_over")?.unwrap_or(false) {
                    self.refuse_while_building(&id)?;
                    wss_core::importers::web::forget_capture(&self.capture_dir(&id)?);
                }
                serde_json::to_value(self.start_build(&id, fresh)?.snapshot(0))?
            }
            "undo_update" => {
                let id: String = arg(a, "id")?;
                self.undo_update(&id)?;
                self.project_json(&id)?
            }
            "export" => {
                let id: String = arg(a, "id")?;
                // `file`: the name chosen in the computer's Save dialog;
                // `folder`: a folder, the pack keeping its own file name
                let target = match opt::<PathBuf>(a, "file")? {
                    Some(f) => ExportTo::File(f),
                    None => ExportTo::Folder(arg(a, "folder")?),
                };
                let key: Option<PathBuf> = opt(a, "key")?;
                let password: Option<String> = opt(a, "password")?;
                self.export(&id, &target, key.as_deref(), password.as_deref().filter(|p| !p.is_empty()))?
            }
            "publisher_key" => self.publisher_key()?,
            "make_publisher_key" => {
                let password: String = arg(a, "password")?;
                self.make_publisher_key(&password)?
            }
            "copy_publisher_key" => {
                let folder: PathBuf = arg(a, "folder")?;
                self.copy_publisher_key(&folder)?
            }
            "save_notes" => {
                let id: String = arg(a, "id")?;
                let notes: String = arg(a, "notes")?;
                self.projects.update(&id, |p| p.notes = notes)?;
                json!({ "saved": true })
            }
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
        // the two files as they are now, so the size shown is never an old figure
        let sizes = view.project.last_build.as_ref().map(|b| {
            let pack = std::fs::metadata(self.reader.library_dir().join(&b.pack_file)).map(|m| m.len()).ok();
            let source = match view.project.kind {
                SourceKind::Website => None,
                SourceKind::Folder => Some(folder_bytes(Path::new(&view.project.source))),
                _ => std::fs::metadata(&view.project.source).map(|m| m.len()).ok(),
            };
            json!({ "pack_bytes": pack, "source_bytes": source })
        });
        Ok(json!({
            "project": view,
            "sizes": sizes,
            "pack": pack,
            "job": job,
            "recipe_file": self.projects.recipe_path(id)?,
            "saved_capture": wss_core::importers::web::saved_capture(&self.capture_dir(id)?),
        }))
    }

    /// Start building a project's pack on its own thread. A project whose
    /// pack is in the library is captured again as an *update* of it (only
    /// what changed is added, and it can be undone), unless `fresh` asks for
    /// a pack built from nothing; that keeps the pack's identity, so a box
    /// takes it as a newer edition of the same pack.
    /// Where a website capture keeps what it has saved until its pack is
    /// written, so a stopped capture goes on from there.
    fn capture_dir(&self, id: &str) -> Result<PathBuf> {
        Ok(self.projects.build_dir(id)?.join("capture"))
    }

    pub fn start_build(self: &Arc<Self>, id: &str, fresh: bool) -> Result<Arc<Job>> {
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
        let mode = self.build_mode(&p, fresh);
        let before = p.status;
        self.projects.update(id, |p| {
            p.status = Status::Building;
            p.last_error = None;
        })?;
        let me = Arc::clone(self);
        let j = Arc::clone(&job);
        std::thread::Builder::new()
            .name(format!("build {id}"))
            .spawn(move || me.run_build(p, recipe, j, mode, before))?;
        Ok(job)
    }

    /// How the next build of `p` is made.
    fn build_mode(&self, p: &project::Project, fresh: bool) -> BuildMode {
        let Some(b) = p.last_build.as_ref() else { return BuildMode::First };
        let pack = self.reader.library_dir().join(&b.pack_file);
        let Ok(r) = wax_core::WaxReader::open(&pack) else { return BuildMode::First };
        let current = r.manifest().get("version").cloned();
        let uuid = wax_builder::uuid_text(&r.header().archive_uuid);
        let room = r.segment_count() < wax_core::MAX_SEGMENTS;
        if fresh || !room || p.editions.is_empty() {
            BuildMode::Fresh { uuid, current }
        } else {
            BuildMode::Update { pack, current }
        }
    }

    fn run_build(&self, p: project::Project, recipe: Recipe, job: Arc<Job>, mode: BuildMode, before: Status) {
        let started = std::time::Instant::now();
        let is_update = matches!(mode, BuildMode::Update { .. });
        let result = match mode {
            BuildMode::Update { pack, current } => self.update_in_library(&p, &recipe, &job, started, &pack, current),
            BuildMode::First => self.build_into_library(&p, &recipe, &job, started, None),
            BuildMode::Fresh { uuid, current } => {
                self.build_into_library(&p, &recipe, &job, started, Some((uuid, current)))
            }
        };
        match result {
            Ok(summary) => {
                let s = summary.clone();
                let unchanged = summary.update.as_ref().is_some_and(|u| !u.appended);
                let saved = self.projects.update(&p.id, |p| {
                    p.last_error = None;
                    p.last_build = Some(s.clone());
                    if unchanged {
                        p.status = before;
                        return;
                    }
                    p.status = Status::NeedsReview;
                    p.reviewed_at = None;
                    if !is_update {
                        p.editions.clear();
                    }
                    p.editions.push(project::Edition { version: s.version.clone(), is_update, summary: s });
                });
                let kept = saved.and_then(|p| {
                    if !unchanged {
                        self.keep_edition_report(&p)?;
                    }
                    Ok(())
                });
                match kept {
                    Ok(_) => job.finish(JobStatus::Done, None, Some(summary)),
                    Err(e) => job.finish(JobStatus::Failed, Some(format!("{e:#}")), None),
                }
            }
            Err(e) => {
                let stopped = wss_core::progress::is_cancelled(&e);
                let why = if stopped {
                    let kept = self.capture_dir(&p.id).ok().and_then(|w| wss_core::importers::web::saved_capture(&w));
                    match (kept, is_update) {
                        (Some(k), _) => format!("you stopped it; the {} files saved so far are kept, and the next capture goes on from there", k.captured),
                        (None, true) => "you stopped it; the pack is as it was".to_string(),
                        (None, false) => "you stopped it; nothing was written".to_string(),
                    }
                } else {
                    format!("{e:#}")
                };
                let _ = self.projects.update(&p.id, |p| {
                    p.status = if stopped { Status::Stopped } else { Status::Failed };
                    p.last_error = Some(why.clone());
                });
                job.finish(if stopped { JobStatus::Stopped } else { JobStatus::Failed }, Some(why), None);
            }
        }
    }

    /// The import report of the project's newest edition, kept beside the
    /// others so undoing an update brings the one before it back.
    fn keep_edition_report(&self, p: &project::Project) -> Result<()> {
        let Some(b) = &p.last_build else { return Ok(()) };
        let build = self.projects.build_dir(&p.id)?;
        let kept = build.join("editions");
        if p.editions.len() == 1 {
            let _ = std::fs::remove_dir_all(&kept);
        }
        std::fs::create_dir_all(&kept)?;
        let report = build.join(format!("{}.wss-report.json", b.pack_file));
        if report.is_file() {
            std::fs::copy(&report, kept.join(format!("{}.wss-report.json", p.editions.len())))?;
        }
        Ok(())
    }

    /// The edition number the next edition gets: the recipe's own when it
    /// is already newer than the pack's, else the next one.
    fn next_version(&self, id: &str, recipe: &Recipe, current: Option<&str>) -> Result<String> {
        let next = wss_core::manage::next_edition(current, project::now());
        let mine = recipe.pack.version.clone();
        let newer = match (mine.as_deref(), current) {
            (Some(m), Some(c)) => calver(m) > calver(c),
            (Some(_), None) => true,
            _ => false,
        };
        if newer {
            return Ok(mine.unwrap_or(next));
        }
        let mut r = recipe.clone();
        r.pack.version = Some(next.clone());
        self.projects.save_recipe(id, &r)?;
        Ok(next)
    }

    /// Capture again and append only what changed to the pack in the
    /// library (`wss refresh`), as the edition after the pack's own.
    fn update_in_library(
        &self,
        p: &project::Project,
        recipe: &Recipe,
        job: &Job,
        started: std::time::Instant,
        pack: &Path,
        current: Option<String>,
    ) -> Result<BuildSummary> {
        let mut next = wss_core::manage::next_edition(current.as_deref(), project::now());
        if p.kind == SourceKind::Zim {
            // A ZIM's edition is its own date (zim2wax): a newer ZIM keeps it,
            // so the pack's edition says which ZIM it holds.
            if let Ok(Some(own)) = wss_core::check::check_file(&p.source).map(|c| c.edition) {
                if calver(&own) > current.as_deref().and_then(calver) {
                    next = own;
                }
            }
        }
        let work = self.capture_dir(&p.id)?;
        let out = wss_core::refresh_kept(pack, &p.source, &for_source(p.kind, recipe), job, Some(&next), Some(&work))?;
        let u = &out.update;
        let file = pack.file_name().and_then(|f| f.to_str()).unwrap_or_default().to_string();
        let lib_report = wss_core::report::path_for(pack);
        if u.appended {
            let version = wax_core::WaxReader::open(pack)?.manifest().get("version").cloned();
            if version.as_deref() == Some(next.as_str()) {
                let mut r = recipe.clone();
                r.pack.version = Some(next);
                self.projects.save_recipe(&p.id, &r)?;
            }
            // The old signature no longer matches the pack.
            let _ = std::fs::remove_file(wax_builder::sign::sidecar_path(pack));
            let build = self.projects.build_dir(&p.id)?;
            std::fs::create_dir_all(&build)?;
            if lib_report.is_file() {
                move_file(&lib_report, &build.join(format!("{file}.wss-report.json")))?;
            }
        } else {
            let _ = std::fs::remove_file(&lib_report);
        }
        self.reader.refresh()?;
        let mut s = self.summary(p, &out.candidate, job, started, &file, pack);
        s.update = Some(project::UpdateNote {
            appended: u.appended,
            added: u.diff.added.len() as u64,
            changed: u.diff.changed.len() as u64,
            removed: u.diff.removed.len() as u64,
            download_bytes: u.update_bytes,
            updates_left: u.segment_budget_left as u64,
        });
        if !u.appended {
            // Nothing new: the pack's figures are the edition's own.
            if let Some(prev) = &p.last_build {
                s.entries = prev.entries;
                s.indexed = prev.indexed;
                s.problems = prev.problems.clone();
            }
        }
        Ok(s)
    }

    /// Convert into the project's build folder, then put the pack into the
    /// library (replacing the project's earlier pack) for the preview.
    /// `keep` is the earlier pack's identity and edition, for a pack built
    /// fresh that stays the same pack.
    fn build_into_library(
        &self,
        p: &project::Project,
        recipe: &Recipe,
        job: &Job,
        started: std::time::Instant,
        keep: Option<(String, Option<String>)>,
    ) -> Result<BuildSummary> {
        let mut recipe = recipe.clone();
        if let Some((uuid, current)) = &keep {
            recipe.build.archive_uuid = Some(uuid.clone());
            recipe.pack.version = Some(self.next_version(&p.id, &recipe, current.as_deref())?);
        }
        let build = self.projects.build_dir(&p.id)?;
        std::fs::create_dir_all(&build)?;
        let file = format!("{}.wax", p.id);
        let out = build.join(&file);
        let _ = std::fs::remove_file(&out);
        let work = self.capture_dir(&p.id)?;
        let o = wss_core::convert_kept(&p.source, &out, &for_source(p.kind, &recipe), job, Some(&work))?;
        let lib = self.reader.library_dir();
        if let Some(prev) = &p.last_build {
            let _ = std::fs::remove_file(lib.join(&prev.pack_file));
            let _ = std::fs::remove_file(wax_builder::sign::sidecar_path(&lib.join(&prev.pack_file)));
        }
        let dest = lib.join(&file);
        move_file(&out, &dest).with_context(|| format!("putting the pack in {}", lib.display()))?;
        if let Some(sig) = &o.signature_sidecar {
            let _ = move_file(sig, &lib.join(format!("{file}.minisig")));
        }
        self.reader.refresh()?;
        Ok(self.summary(p, &o, job, started, &file, &dest))
    }

    fn summary(
        &self,
        p: &project::Project,
        o: &wss_core::ConvertOutcome,
        job: &Job,
        started: std::time::Instant,
        file: &str,
        dest: &Path,
    ) -> BuildSummary {
        let source_bytes = match p.kind {
            SourceKind::Website => job.source_bytes(),
            SourceKind::Folder => folder_bytes(Path::new(&p.source)),
            _ => std::fs::metadata(&p.source).map(|m| m.len()).unwrap_or(0),
        };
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
        let version = wax_core::WaxReader::open(dest).ok().and_then(|r| r.manifest().get("version").cloned());
        BuildSummary {
            finished_at: project::now(),
            seconds: started.elapsed().as_secs(),
            archive_uuid: o.archive_uuid.clone(),
            pack_file: file.to_string(),
            pack_bytes: std::fs::metadata(dest).map(|m| m.len()).unwrap_or(0),
            source_bytes,
            entries: o.entries,
            redirects: o.redirects,
            indexed: o.indexed,
            dictionary: o.dictionary.clone(),
            license: o.license.clone(),
            license_review_required: o.license_review_required,
            problems,
            warnings: o.warnings.clone(),
            version,
            update: None,
            media: project::MediaCount {
                made_smaller: o.videos_made_smaller,
                saved_bytes: o.video_bytes_saved,
                ..project::MediaCount::of(dest)
            },
        }
    }

    /// Undo the newest update: the pack goes back, byte for byte, to the
    /// edition before it (SPEC §7.5), with that edition's report and number.
    fn undo_update(&self, id: &str) -> Result<()> {
        self.refuse_while_building(id)?;
        let p = self.projects.get(id)?;
        let n = p.editions.len();
        if n < 2 || !p.editions[n - 1].is_update {
            bail!("there is no update to undo");
        }
        let b = p.last_build.as_ref().ok_or_else(|| anyhow!("there is no pack"))?;
        self.reader.undo_update(&b.archive_uuid).map_err(|e| anyhow!("{e}"))?;
        let lib_pack = self.reader.library_dir().join(&b.pack_file);
        let _ = std::fs::remove_file(wax_builder::sign::sidecar_path(&lib_pack));
        let prev = p.editions[n - 2].clone();
        let build = self.projects.build_dir(id)?;
        let kept = build.join("editions").join(format!("{}.wss-report.json", n - 1));
        let report = build.join(format!("{}.wss-report.json", b.pack_file));
        if kept.is_file() {
            std::fs::copy(&kept, &report)?;
        }
        let _ = std::fs::remove_file(build.join("editions").join(format!("{n}.wss-report.json")));
        let mut r = self.projects.recipe(id)?;
        r.pack.version = prev.version.clone();
        self.projects.save_recipe(id, &r)?;
        self.projects.update(id, |p| {
            p.editions.pop();
            p.last_build = Some(prev.summary.clone());
            p.status = Status::NeedsReview;
            p.reviewed_at = None;
            p.last_error = None;
        })?;
        Ok(())
    }

    /// The person's publisher key (docs/converter-app.md, stage 16): made
    /// once, here, locked with their password; its secret half never leaves
    /// this computer unless they save a copy.
    fn publisher_files(&self) -> (PathBuf, PathBuf) {
        let d = self.data_dir.join("publisher");
        (d.join("publisher.key"), d.join("publisher.pub"))
    }

    fn publisher_key(&self) -> Result<Value> {
        let (key, public) = self.publisher_files();
        if !key.is_file() || !public.is_file() {
            return Ok(json!({ "exists": false }));
        }
        let text = std::fs::read_to_string(&public)?;
        let (id, line) = wax_builder::sign::public_key_id(&text).ok_or_else(|| anyhow!("the publisher key at {} cannot be read", public.display()))?;
        Ok(json!({ "exists": true, "key_id": id, "public_key": line, "public_text": text, "key_file": key, "public_file": public }))
    }

    /// At least 10 characters, as a box backup's passphrase (`docs/box-backup.md`).
    fn make_publisher_key(&self, password: &str) -> Result<Value> {
        let (key, public) = self.publisher_files();
        if key.exists() || public.exists() {
            bail!("you already have a publisher key; a new one would stop boxes that trust it from taking your updates");
        }
        if password.chars().count() < 10 {
            bail!("the password needs at least 10 characters");
        }
        std::fs::create_dir_all(key.parent().unwrap())?;
        wax_builder::sign::write_password_keypair(&key, &public, password)?;
        self.publisher_key()
    }

    /// Both halves into `folder` (a USB stick to keep safe), never over a file.
    fn copy_publisher_key(&self, folder: &Path) -> Result<Value> {
        let (key, public) = self.publisher_files();
        if !key.is_file() {
            bail!("there is no publisher key to copy yet");
        }
        if !folder.is_dir() {
            bail!("the folder {} is not there", folder.display());
        }
        let mut saved = Vec::new();
        for f in [&key, &public] {
            let dest = folder.join(f.file_name().unwrap());
            if dest.exists() {
                bail!("{} is already there; choose another folder", dest.display());
            }
            std::fs::copy(f, &dest).with_context(|| format!("copying to {}", dest.display()))?;
            saved.push(dest);
        }
        Ok(json!({ "saved": saved }))
    }

    /// Copy the pack to `folder` for a box, signed first when a key is
    /// given. Without one, no signature goes with it, since an old one would
    /// not match.
    fn export(&self, id: &str, target: &ExportTo, key: Option<&Path>, password: Option<&str>) -> Result<Value> {
        self.refuse_while_building(id)?;
        let (pack, _) = self.pack_files(id)?;
        let dest = match target {
            ExportTo::Folder(folder) => {
                if !folder.is_dir() {
                    bail!("the folder {} is not there", folder.display());
                }
                folder.join(pack.file_name().ok_or_else(|| anyhow!("the pack has no file name"))?)
            }
            ExportTo::File(f) => {
                // a box looks for packs by their .wax ending
                let mut f = f.clone();
                if !f.extension().is_some_and(|e| e.eq_ignore_ascii_case("wax")) {
                    let mut name = f.file_name().ok_or_else(|| anyhow!("choose a name for the pack"))?.to_os_string();
                    name.push(".wax");
                    f.set_file_name(name);
                }
                match f.parent() {
                    Some(d) if d.is_dir() => {}
                    _ => bail!("the folder for {} is not there", f.display()),
                }
                f
            }
        };
        if dest.canonicalize().ok().is_some_and(|d| Some(d) == pack.canonicalize().ok()) {
            bail!("that is the app's own copy of the pack; choose another place");
        }
        let sidecar = wax_builder::sign::sidecar_path(&pack);
        let signed = match key {
            Some(k) => {
                wax_builder::sign::sign_with(&pack, k, password)?;
                true
            }
            None => {
                let _ = std::fs::remove_file(&sidecar);
                false
            }
        };
        let folder = dest.parent().unwrap_or(Path::new("."));
        let dest_sig = wax_builder::sign::sidecar_path(&dest);
        let part = dest.with_extension("wax-part");
        std::fs::copy(&pack, &part).with_context(|| format!("copying the pack to {}", folder.display()))?;
        std::fs::rename(&part, &dest)?;
        if signed {
            std::fs::copy(&sidecar, &dest_sig)?;
        } else {
            let _ = std::fs::remove_file(&dest_sig);
        }
        let bytes = std::fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
        Ok(json!({ "path": dest, "bytes": bytes, "signed": signed }))
    }
}

/// How a build is made.
enum BuildMode {
    /// The project's first pack.
    First,
    /// Built from nothing, keeping the earlier pack's identity.
    Fresh { uuid: String, current: Option<String> },
    /// Only what changed appended to the pack in the library.
    Update { pack: PathBuf, current: Option<String> },
}

/// CalVer `YYYY.MM.N` as a comparable triple (None when it is not one).
fn calver(v: &str) -> Option<(u32, u32, u32)> {
    let mut it = v.split('.').map(|x| x.parse::<u32>().ok());
    let t = (it.next()??, it.next()??, it.next()??);
    it.next().is_none().then_some(t)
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

/// A kind of source in words, for messages.
fn kind_words(k: SourceKind) -> &'static str {
    match k {
        SourceKind::Zim => "ZIM file",
        SourceKind::Epub => "EPUB book",
        SourceKind::Pdf => "PDF",
        SourceKind::Folder => "folder",
        SourceKind::Website => "website",
    }
}

/// The recipe as the source's importer takes it. A ZIM states its own name,
/// edition and language, and zim2wax refuses a recipe that sets them (so a
/// box converting the same ZIM gets the same pack); the app keeps its own
/// record of them, which is left out here.
fn for_source(kind: SourceKind, recipe: &Recipe) -> Recipe {
    let mut r = recipe.clone();
    if kind == SourceKind::Zim {
        r.pack.name = None;
        r.pack.version = None;
        r.pack.languages = None;
        r.pack.entry_point = None;
        r.pack.guest_accessible = None;
    }
    r
}
