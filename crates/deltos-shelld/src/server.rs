//! The socket, the callers, and the one worker that changes the box.
//!
//! **Wire format** (the same as `identityd`'s): one JSON object per line
//! each way over a Unix stream socket. A request is `{"call": ...}`; the
//! answer is `{"ok": <value>}` or `{"error": {"code", "detail"}}`, codes from
//! deltd API §7. The calls (`docs/shelld.md` §3):
//!
//! * `describe` `{action, args}`: the permission, whether it asks again, and
//!   the argument digest a confirmation ticket must be bound to. Changes nothing.
//! * `act` `{action, args, session, over_https, ticket?}`: check and perform
//!   one action. A short one answers with its result; a long one answers
//!   `{"job": id}` at once.
//! * `job` `{job, session, over_https}`: a job's state, for the person who started it.
//! * `list` `{listing, session, over_https}`: `addons`, `addon_sources`,
//!   `packs`, `pack_sources`, `drives`, `leases`, `action_log`, `services`,
//!   `service_log` (with `name`), each behind its permission.
//!
//! **Callers** (rules 1 and 2): the socket is `0660` in a folder whose group
//! is `deltos-shellc`, and on every connection the caller's user id is read
//! from the kernel. Only `deltos-deltd` is served; anyone else is
//! disconnected before a byte is read.
//!
//! **One worker.** Every authorized action runs on a single thread, one at a
//! time and in the order checked, so two actions never change the same
//! register at once, and installs run one at a time (Track F §4).

use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};

use deltos_identity::protocol::peer_uid;
use deltos_identity::Client;
use deltos_net::actions::{Caller, IdentityCheck, Refusal};
use serde::Serialize;
use serde_json::{json, Value};

use crate::action::{Action, BUILT, NOT_BUILT};
use crate::addons::{self, Folders, Sources};
use crate::packs::{self, Sources as _};
use crate::check::Ask;
use crate::drives::DrivesDir;
use crate::log::{now, ActionLog, Entry};

/// Largest request line (a configure_ap or backup request is well under 1 KiB).
pub const MAX_LINE: usize = 64 * 1024;
/// Finished jobs kept for their starters to read.
pub const KEEP_JOBS: usize = 64;

/// The network registry and the settings folder it renders into.
pub struct NetPaths {
    pub registry: PathBuf,
    pub settings: deltos_net::Layout,
}

/// Everything shelld acts on.
pub struct Config {
    pub identityd: Client,
    pub log: ActionLog,
    /// The `deltos-deltd` user's id (tests: the test's own).
    pub deltd_uids: Vec<u32>,
    pub net: NetPaths,
    pub backup: deltos_backup::Layout,
    pub addons: addons::Layout,
    /// Extra folders bundles are listed from, by name (`--addon-source`).
    pub addon_folders: Vec<(String, PathBuf)>,
    pub drives: DrivesDir,
    pub trust: addons::Trust,
    pub packs: packs::Layout,
    /// The key packs must be signed with (Track F §8).
    pub pack_trust: packs::Trust,
    /// `deltos-pack-check`, run as its own user (rule 18).
    pub pack_check: packs::Helper,
    /// Owner of each pack's writable storage: deltd's user and group.
    pub pack_data_owner: Option<(u32, u32)>,
    /// Extra folders packs are listed from, by name (`--pack-source`).
    pub pack_folders: Vec<(String, PathBuf)>,
    /// systemd (tests and the browser rig: a stand-in).
    pub units: Arc<dyn crate::services::Units>,
    /// `lsblk`, `mount` and `umount` (the browser rig: stand-ins).
    pub mounter: Arc<dyn crate::storage::Mounter>,
    /// timedatectl, date and systemctl's power verbs (the browser rig: stand-ins).
    pub host: Arc<dyn crate::power::Host>,
    /// Where releases live (`/usr/lib/deltos`), the update key, and extra
    /// folders updates are listed from (`--update-source`).
    pub updates: crate::updates::Layout,
    pub update_trust: crate::updates::Trust,
    pub update_folders: Vec<(String, PathBuf)>,
    /// Where `/proc` and `/sys` are read from for the box's vitals.
    pub vitals_root: PathBuf,
    /// deltos-healthd's history, read for the support file (§3.6). `None`:
    /// none on this box.
    pub health_db: Option<PathBuf>,
    /// Podman and systemd, for add-ons' containers (`docs/addon-platform.md`;
    /// tests: a recorder).
    pub runtime: Arc<dyn crate::runtime::Runtime>,
    /// `iw` and `ip`, for the Wi-Fi network the box joins (the browser rig: stand-ins).
    pub radios: Arc<dyn crate::wifi::Radios>,
}

impl Config {
    fn sources(&self) -> Folders {
        let mut o = self.addon_folders.clone();
        o.extend(self.drives.origins());
        Folders(o)
    }
    /// Updates are listed from each drive's top folder, like packs.
    fn update_sources(&self) -> crate::updates::Folders {
        let mut o = self.update_folders.clone();
        o.extend(self.drives.origins());
        crate::updates::Folders(o)
    }
    /// Packs are listed from each drive's top folder (later: catalog, peers, uploads).
    fn pack_sources(&self) -> packs::Folders {
        let mut o = self.pack_folders.clone();
        o.extend(self.drives.origins());
        packs::Folders(o)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Job {
    pub id: String,
    pub action: String,
    #[serde(skip)]
    pub by: String,
    /// `queued`, then the action's own states (contract §7.2 for installs),
    /// ending in `done` or a failure (`failed_signature`, `failed`).
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Value>,
    pub started_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<u64>,
}

/// An action that passed its family's checks.
enum Authz {
    Net(deltos_net::Authorized),
    Backup(deltos_backup::Authorized),
    Addon(addons::Authorized),
    Pack(packs::Authorized),
    Service(crate::services::Authorized),
    Storage(crate::storage::Authorized),
    Power(crate::power::Authorized),
    Update(crate::updates::Authorized),
    Support(crate::support::Authorized),
}

struct Work {
    authz: Authz,
    by: String,
    name: &'static str,
    summary: String,
    job: Option<String>,
    reply: Option<Sender<Result<Value, Failure>>>,
}

#[derive(Debug, Clone)]
struct Failure {
    code: String,
    detail: String,
}

impl Failure {
    fn new(code: &str, detail: impl Into<String>) -> Self {
        Failure { code: code.into(), detail: detail.into() }
    }
    fn to_json(&self) -> Value {
        json!({ "error": { "code": self.code, "detail": self.detail } })
    }
}

pub struct Shell {
    cfg: Arc<Config>,
    jobs: Arc<Mutex<BTreeMap<String, Job>>>,
    finished: Arc<Mutex<VecDeque<String>>>,
    work: Mutex<Sender<Work>>,
}

fn refusal(r: &Refusal, ask: &Ask) -> Failure {
    match r {
        Refusal::NotSignedIn if ask.was_unavailable() => Failure::new("sign_in_unavailable", "the sign-in service cannot be reached"),
        Refusal::NotSignedIn => Failure::new("not_signed_in", "no live session"),
        Refusal::SecureConnectionRequired => {
            Failure::new("secure_connection_required", "changing the box needs HTTPS and a session made over HTTPS")
        }
        Refusal::PermissionDenied => Failure::new("permission_denied", "the person does not hold the permission this needs"),
        Refusal::ConfirmationRequired => Failure::new("confirmation_required", "this needs the password again"),
        Refusal::Invalid(d) => Failure::new("invalid_request", d.trim_start_matches("invalid_request: ")),
    }
}

fn random_id() -> String {
    let mut b = [0u8; 12];
    getrandom::getrandom(&mut b).expect("the operating system's random source");
    crate::addons::hex(&b)
}

impl Shell {
    /// Starts the worker thread. The restore's services move to it: it is
    /// the only thread that uses them.
    /// `services` are what a restore stops and starts around the swap.
    /// The health check systemd's watchdog is fed by (Track E §23.5): the
    /// job table, the finished list and the action log can all be taken.
    /// A long job runs on the worker and holds none of them, so a backup
    /// never fails this; a deadlock does, by never returning.
    pub fn health(&self) -> Result<(), String> {
        drop(self.jobs.lock().map_err(|_| "the job table's lock is poisoned")?);
        drop(self.finished.lock().map_err(|_| "the finished list's lock is poisoned")?);
        drop(self.work.lock().map_err(|_| "the work queue's lock is poisoned")?);
        self.cfg.log.health()
    }

    pub fn new(cfg: Config, mut services: Box<dyn deltos_backup::Services + Send>) -> Arc<Shell> {
        let (tx, rx) = channel::<Work>();
        let shell = Arc::new(Shell { cfg: Arc::new(cfg), jobs: Arc::default(), finished: Arc::default(), work: Mutex::new(tx) });
        let cfg = Arc::clone(&shell.cfg);
        let jobs = Arc::clone(&shell.jobs);
        let finished = Arc::clone(&shell.finished);
        std::thread::Builder::new()
            .name("shelld-worker".into())
            .spawn(move || {
                for w in rx {
                    run(&cfg, &jobs, &finished, services.as_mut(), w);
                }
            })
            .expect("a thread");
        shell
    }

    /// Answer one request line.
    pub fn answer(&self, line: &str) -> Value {
        let req: Value = match serde_json::from_str(line) {
            Ok(v @ Value::Object(_)) => v,
            _ => return Failure::new("invalid_request", "not a JSON object").to_json(),
        };
        let r = match req.get("call").and_then(Value::as_str).unwrap_or("") {
            "describe" => self.describe(&req),
            "act" => self.act(&req),
            "job" => self.job(&req),
            "list" => self.list(&req),
            c => Err(Failure::new("invalid_request", format!("no call {c:?}"))),
        };
        match r {
            Ok(v) => json!({ "ok": v }),
            Err(f) => f.to_json(),
        }
    }

    fn parse(req: &Value) -> Result<Action, Failure> {
        let name = req.get("action").and_then(Value::as_str).ok_or_else(|| Failure::new("invalid_request", "action"))?;
        let args = req.get("args").cloned().unwrap_or_else(|| json!({}));
        Action::parse(name, &args).map_err(|e| Failure::new("invalid_request", e))
    }

    fn describe(&self, req: &Value) -> Result<Value, Failure> {
        let a = Self::parse(req)?;
        Ok(json!({
            "action": a.name(),
            "permission": a.permission(),
            "needs_reconfirm": a.needs_reconfirm(),
            "args_digest": a.args_digest(),
            "long": a.is_long(),
        }))
    }

    fn caller(req: &Value) -> Result<(String, bool, Option<String>), Failure> {
        let s = req.get("session").and_then(Value::as_str).ok_or_else(|| Failure::new("not_signed_in", "no session"))?;
        let https = req.get("over_https").and_then(Value::as_bool).unwrap_or(false);
        let t = req.get("ticket").and_then(Value::as_str).map(str::to_string);
        Ok((s.to_string(), https, t))
    }

    fn log(&self, by: &str, action: &str, args: &str, result: &str, detail: Option<String>, job: Option<String>) -> Result<(), Failure> {
        self.cfg
            .log
            .write(&Entry { at: now(), by: by.into(), action: action.into(), args: args.into(), result: result.into(), detail, job })
            .map_err(|e| Failure::new("internal", format!("the action log cannot be written: {e}")))
    }

    fn act(&self, req: &Value) -> Result<Value, Failure> {
        let raw_name: String = req.get("action").and_then(Value::as_str).unwrap_or("").chars().take(64).collect();
        let a = match Self::parse(req) {
            Ok(a) => a,
            Err(f) => {
                self.log("unknown", &raw_name, "", &f.code, Some(f.detail.clone()), None)?;
                return Err(f);
            }
        };
        let (session, over_https, ticket) = match Self::caller(req) {
            Ok(c) => c,
            Err(f) => {
                self.log("unknown", a.name(), &a.summary(), &f.code, Some(f.detail.clone()), None)?;
                return Err(f);
            }
        };
        let caller = Caller { session_ref: &session, over_https, confirmation_ticket: ticket.as_deref() };
        let ask = Ask::new(&self.cfg.identityd);
        let (name, summary, long) = (a.name(), a.summary(), a.is_long());
        let authz = match a {
            Action::Net(n) => deltos_net::actions::authorize(n, &caller, &ask).map(Authz::Net),
            Action::Backup(b) => deltos_backup::actions::authorize(b, &caller, &ask).map(Authz::Backup),
            Action::Addon(x) => addons::authorize(x, &caller, &ask).map(Authz::Addon),
            Action::Pack(x) => packs::authorize(x, &caller, &ask).map(Authz::Pack),
            Action::Service(x) => crate::services::authorize(x, &caller, &ask).map(Authz::Service),
            Action::Storage(x) => crate::storage::authorize(x, &caller, &ask).map(Authz::Storage),
            Action::Power(x) => crate::power::authorize(x, &caller, &ask).map(Authz::Power),
            Action::Update(x) => crate::updates::authorize(x, &caller, &ask).map(Authz::Update),
            Action::Support(x) => crate::support::authorize(x, &caller, &ask).map(Authz::Support),
        };
        let authz = match authz {
            Ok(z) => z,
            Err(r) => {
                let f = refusal(&r, &ask);
                let by = ask.session(&session).map(|(p, _)| p).unwrap_or_else(|| "unknown".into());
                self.log(&by, name, &summary, &f.code, Some(f.detail.clone()), None)?;
                return Err(f);
            }
        };
        let by = match &authz {
            Authz::Net(z) => z.profile_id().to_string(),
            Authz::Backup(z) => z.by().to_string(),
            Authz::Addon(z) => z.by().to_string(),
            Authz::Pack(z) => z.by().to_string(),
            Authz::Service(z) => z.by().to_string(),
            Authz::Storage(z) => z.by().to_string(),
            Authz::Power(z) => z.by().to_string(),
            Authz::Update(z) => z.by().to_string(),
            Authz::Support(z) => z.by().to_string(),
        };
        // a restart or shut-down never cuts a job short: it waits for none
        // and is refused while one runs (docs/shelld.md §3.4)
        let stops_services = match &authz {
            Authz::Power(z) => z.is_power(),
            Authz::Update(_) => true,
            _ => false,
        };
        if stops_services {
            let running: Vec<String> = self.jobs.lock().unwrap().values().filter(|j| j.finished_at.is_none()).map(|j| j.action.clone()).collect();
            if !running.is_empty() {
                let f = Failure::new("busy", format!("wait for {} to finish first", running.join(", ")));
                self.log(&by, name, &summary, &f.code, Some(f.detail.clone()), None)?;
                return Err(f);
            }
        }
        if long {
            let id = random_id();
            self.jobs.lock().unwrap().insert(
                id.clone(),
                Job { id: id.clone(), action: name.into(), by: by.clone(), state: "queued".into(), result: None, error: None, started_at: now(), finished_at: None },
            );
            self.log(&by, name, &summary, "started", None, Some(id.clone()))?;
            self.send(Work { authz, by, name, summary, job: Some(id.clone()), reply: None })?;
            return Ok(json!({ "job": id }));
        }
        let (tx, rx) = channel();
        self.send(Work { authz, by, name, summary, job: None, reply: Some(tx) })?;
        rx.recv().map_err(|_| Failure::new("internal", "the worker stopped"))?
    }

    fn send(&self, w: Work) -> Result<(), Failure> {
        self.work.lock().unwrap().send(w).map_err(|_| Failure::new("internal", "the worker stopped"))
    }

    fn job(&self, req: &Value) -> Result<Value, Failure> {
        let (session, over_https, _) = Self::caller(req)?;
        let ask = Ask::new(&self.cfg.identityd);
        let (profile, secure) = ask.session(&session).ok_or_else(|| refusal(&Refusal::NotSignedIn, &ask))?;
        if !over_https || !secure {
            return Err(refusal(&Refusal::SecureConnectionRequired, &ask));
        }
        let id = req.get("job").and_then(Value::as_str).unwrap_or("");
        let jobs = self.jobs.lock().unwrap();
        match jobs.get(id) {
            // another person's job is not there, as far as they can tell
            Some(j) if j.by == profile => Ok(serde_json::to_value(j).unwrap()),
            _ => Err(Failure::new("invalid_request", "no such job")),
        }
    }

    fn reader(&self, req: &Value, permission: &str) -> Result<(), Failure> {
        let (session, over_https, _) = Self::caller(req)?;
        let ask = Ask::new(&self.cfg.identityd);
        let (profile, secure) = ask.session(&session).ok_or_else(|| refusal(&Refusal::NotSignedIn, &ask))?;
        if !over_https || !secure {
            return Err(refusal(&Refusal::SecureConnectionRequired, &ask));
        }
        if !ask.has_permission(&profile, permission) {
            return Err(refusal(&Refusal::PermissionDenied, &ask));
        }
        Ok(())
    }

    fn list(&self, req: &Value) -> Result<Value, Failure> {
        let internal = |e: addons::Error| Failure::new(e.code(), e.to_string());
        match req.get("listing").and_then(Value::as_str).unwrap_or("") {
            "actions" => Ok(json!({ "built": BUILT, "not_built": NOT_BUILT })),
            "addons" => {
                self.reader(req, addons::MANAGE)?;
                let reg = addons::Register::load(&self.cfg.addons).map_err(internal)?;
                let ms = addons::installed_manifests(&self.cfg.addons, &reg, None).map_err(internal)?;
                let apps: Vec<Value> = ms
                    .iter()
                    .map(|m| {
                        let r = reg.apps.get(&m.id);
                        json!({
                            "id": m.id, "name": m.name, "summary": m.summary, "kind": m.kind,
                            "version": m.version,
                            "previous": r.and_then(|r| r.previous.clone()),
                            "wanted_running": r.map(|r| r.wanted_running),
                            "host": m.reach.as_ref().and_then(|x| x.host.as_ref()).map(|h| format!("{h}.deltos.lan")),
                            "reads_drives": m.run.devices.contains(&deltos_apps::manifest::Device::RemovableStorage),
                            "folder_kinds": m.run.folder_kinds(),
                        })
                    })
                    .collect();
                Ok(json!({ "apps": apps }))
            }
            "addon_folders" => {
                self.reader(req, addons::MANAGE)?;
                let id = req.get("name").and_then(Value::as_str).unwrap_or("");
                // the open drives' top-level folders, to choose from
                let devices = self.cfg.mounter.devices().unwrap_or_default();
                // open: a mount point under the drives folder, or a device
                // the system says is mounted there
                let mut ids: Vec<String> = self.cfg.drives.list().into_iter().map(|o| o.id).collect();
                for d in &devices {
                    let at = self.cfg.drives.0.join(&d.name);
                    if !ids.contains(&d.name) && d.mountpoints.iter().any(|m| std::path::Path::new(m) == at) {
                        ids.push(d.name.clone());
                    }
                }
                let drives: Vec<Value> = ids
                    .iter()
                    .map(|id| {
                        let d = devices.iter().find(|d| &d.name == id);
                        json!({ "drive": id, "label": d.and_then(|d| d.label.clone()), "drive_key": d.map(crate::storage::drive_key),
                                "folders": crate::folders::top_folders(&self.cfg.drives.0.join(id)) })
                    })
                    .collect();
                // a folder is there for the add-on while its drive is open
                let open: Vec<&str> = drives.iter().filter_map(|d| d["drive_key"].as_str()).collect();
                let folders: Vec<Value> = crate::folders::Register::load(&self.cfg.addons.data, id)
                    .folders
                    .iter()
                    .map(|f| json!({ "drive_label": f.drive_label, "folder": f.folder, "kind": f.kind, "slot": f.slot,
                                     "present": open.contains(&f.drive_key.as_str()), "drive_key": f.drive_key }))
                    .collect();
                Ok(json!({ "id": id, "folders": folders, "drives": drives }))
            }
            "addon_sources" => {
                self.reader(req, addons::MANAGE)?;
                Ok(json!({ "bundles": self.cfg.sources().list() }))
            }
            "packs" => {
                self.reader(req, packs::PERMISSION)?;
                let pk = &self.cfg.packs;
                let reg = packs::Register::load(pk).map_err(|e| Failure::new(e.code(), e.to_string()))?;
                let files = packs::installed_files(pk).map_err(|e| Failure::new(e.code(), e.to_string()))?;
                let items: Vec<Value> = files
                    .iter()
                    .map(|f| {
                        let r = reg.packs.get(&f.archive_uuid);
                        json!({
                            "archive_uuid": f.archive_uuid, "file": f.file, "bytes": f.bytes,
                            "name": r.map(|r| r.name.clone()),
                            "version": r.map(|r| r.edition.version.clone()),
                            "can_roll_back": pk.packs.join(format!("{}{}", f.file, packs::PREVIOUS_SIG_SUFFIX)).is_file(),
                            "installed_by_shelld": r.is_some(),
                        })
                    })
                    .collect();
                Ok(json!({ "packs": items, "publisher_key": self.cfg.pack_trust.describe() }))
            }
            "pack_sources" => {
                self.reader(req, packs::PERMISSION)?;
                Ok(json!({ "packs": self.cfg.pack_sources().list() }))
            }
            "drives" => {
                self.reader(req, deltos_backup::actions::PERMISSION)?;
                Ok(json!({ "drives": self.cfg.drives.list() }))
            }
            "leases" => {
                let (session, over_https, _) = Self::caller(req)?;
                let ask = Ask::new(&self.cfg.identityd);
                let caller = Caller { session_ref: &session, over_https, confirmation_ticket: None };
                let l = deltos_net::actions::list_leases(&caller, &ask, &self.cfg.net.settings, now())
                    .map_err(|r| refusal(&r, &ask))?;
                Ok(json!({ "leases": l.iter().map(|x| json!({
                    "mac": x.mac, "address": x.address.to_string(), "device_name": x.device_name, "expires_unix": x.expires_unix,
                })).collect::<Vec<_>>() }))
            }
            "services" => {
                self.reader(req, crate::services::LIST_PERMISSION)?;
                let reg = addons::Register::load(&self.cfg.addons).map_err(internal)?;
                let ms = addons::installed_manifests(&self.cfg.addons, &reg, None).map_err(internal)?;
                // data a service of the box cannot run from, named for the
                // Overview: the network registry, which deltos-net-render
                // refuses (exit 65) so no DHCP is written from it
                let mut damaged = Vec::new();
                if self.cfg.net.registry.exists() {
                    if let Err(deltos_net::NetError::Damaged(_)) = deltos_net::Registry::open(&self.cfg.net.registry) {
                        damaged.push("network");
                    }
                }
                Ok(json!({
                    "services": crate::services::list(&ms, self.cfg.units.as_ref(), &reg.apps.iter().map(|(k, v)| (k.clone(), v.units.clone())).collect()),
                    "box": crate::services::vitals(&self.cfg.vitals_root),
                    "damaged_data": damaged,
                }))
            }
            "service_log" => {
                self.reader(req, crate::services::LIST_PERMISSION)?;
                let name = req.get("name").and_then(Value::as_str).unwrap_or("");
                let reg = addons::Register::load(&self.cfg.addons).map_err(internal)?;
                let ms = addons::installed_manifests(&self.cfg.addons, &reg, None).map_err(internal)?;
                let au = reg.apps.iter().map(|(k, v)| (k.clone(), v.units.clone())).collect();
                let unit = crate::services::unit_of(&ms, &au, name)
                    .ok_or_else(|| Failure::new("invalid_request", format!("no service {name:?} on this box")))?;
                let lines = self.cfg.units.log(&unit, crate::services::LOG_LINES).map_err(|e| Failure::new("internal", e))?;
                Ok(json!({ "name": name, "lines": lines }))
            }
            "wifi" => {
                self.reader(req, deltos_net::actions::PERMISSION)?;
                let reg = deltos_net::Registry::open(&self.cfg.net.registry).map_err(|e| Failure::new("internal", e.to_string()))?;
                crate::wifi::listing(self.cfg.radios.as_ref(), &reg, &self.cfg.net.settings).map_err(|e| Failure::new("internal", e))
            }
            "wifi_scan" => {
                self.reader(req, deltos_net::actions::PERMISSION)?;
                // the radio, as `name` like every listing about one named thing
                let interface = req.get("name").and_then(Value::as_str).unwrap_or("");
                let reg = deltos_net::Registry::open(&self.cfg.net.registry).map_err(|e| Failure::new("internal", e.to_string()))?;
                let hotspot = match reg.settings().map_err(|e| Failure::new("internal", e.to_string()))?.mode {
                    deltos_net::Mode::Hotspot { interface, .. } => Some(interface),
                    deltos_net::Mode::Joined { .. } => None,
                };
                crate::wifi::scan(self.cfg.radios.as_ref(), interface, hotspot.as_deref()).map_err(|e| Failure::new("invalid_request", e))
            }
            "storage" => {
                self.reader(req, crate::storage::LIST_PERMISSION)?;
                let drives = crate::storage::drives(self.cfg.mounter.as_ref(), &self.cfg.drives).map_err(|e| Failure::new("internal", e))?;
                let space = crate::storage::space(&crate::storage::Places {
                    packs: &self.cfg.packs.packs,
                    packs_data: &self.cfg.packs.packs_data,
                    addon_programs: &self.cfg.addons.programs,
                    addon_data: &self.cfg.addons.data,
                });
                Ok(json!({ "drives": drives, "space": space, "filesystems": crate::storage::FILESYSTEMS }))
            }
            "updates" => {
                self.reader(req, crate::updates::PERMISSION)?;
                Ok(crate::updates::listing(&self.cfg.updates, &self.cfg.update_sources(), &self.cfg.update_trust))
            }
            "clock" => {
                self.reader(req, crate::power::PERMISSION)?;
                crate::power::listing(self.cfg.host.as_ref(), now() as i64).map_err(|e| Failure::new("internal", e))
            }
            "action_log" => {
                self.reader(req, "admin.console")?;
                let t = self.cfg.log.tail(200).map_err(|e| Failure::new("internal", e.to_string()))?;
                Ok(json!({ "entries": t }))
            }
            l => Err(Failure::new("invalid_request", format!("no listing {l:?}"))),
        }
    }
}

fn set_job(jobs: &Mutex<BTreeMap<String, Job>>, id: &Option<String>, f: impl FnOnce(&mut Job)) {
    if let Some(id) = id {
        if let Some(j) = jobs.lock().unwrap().get_mut(id) {
            f(j);
        }
    }
}

fn run(cfg: &Config, jobs: &Mutex<BTreeMap<String, Job>>, finished: &Mutex<VecDeque<String>>, services: &mut dyn deltos_backup::Services, w: Work) {
    set_job(jobs, &w.job, |j| j.state = "running".into());
    let r: Result<Value, Failure> = match w.authz {
        Authz::Net(z) if matches!(z.action(), deltos_net::Action::JoinNetwork { .. }) && {
            let deltos_net::Action::JoinNetwork { interface, .. } = z.action() else { unreachable!() };
            crate::wifi::check_radio(cfg.radios.as_ref(), interface).is_err()
        } =>
        {
            let deltos_net::Action::JoinNetwork { interface, .. } = z.action() else { unreachable!() };
            Err(Failure::new("invalid_request", crate::wifi::check_radio(cfg.radios.as_ref(), interface).unwrap_err()))
        }
        Authz::Net(z) => deltos_net::Registry::open(&cfg.net.registry)
            .and_then(|mut reg| deltos_net::apply(&mut reg, z, &cfg.net.settings))
            .map(|_| json!({ "done": true }))
            .map_err(|e| Failure::new("invalid_request", e.to_string())),
        Authz::Backup(z) => deltos_backup::actions::perform(&cfg.backup, z, &cfg.drives, services)
            .map(|o| match o {
                deltos_backup::actions::Outcome::Created(c) => json!({ "created": c }),
                deltos_backup::actions::Outcome::Reviewed(r) => json!({ "review": r }),
                deltos_backup::actions::Outcome::Restored(a) => json!({ "restored": a }),
            })
            .map_err(|e| Failure::new(e.code(), e.to_string())),
        Authz::Pack(z) => {
            let mut progress = |s: &str| set_job(jobs, &w.job, |j| j.state = s.into());
            let env = packs::Env {
                layout: &cfg.packs,
                sources: &cfg.pack_sources(),
                trust: &cfg.pack_trust,
                checker: &cfg.pack_check,
                measure: &packs::Measured(&cfg.packs),
                data_owner: cfg.pack_data_owner,
            };
            packs::perform(&env, z, &mut progress)
                .map(|o| serde_json::to_value(o).unwrap())
                .map_err(|e| Failure::new(e.code(), e.to_string()))
        }
        Authz::Service(z) => {
            let reg = addons::Register::load(&cfg.addons).map_err(|e| Failure::new(e.code(), e.to_string()));
            reg.and_then(|reg| {
                let ms = addons::installed_manifests(&cfg.addons, &reg, None).map_err(|e| Failure::new(e.code(), e.to_string()))?;
                let au = reg.apps.iter().map(|(k, v)| (k.clone(), v.units.clone())).collect();
                crate::services::perform(&ms, &au, cfg.units.as_ref(), z).map_err(|(c, d)| Failure::new(&c, d))
            })
        }
        Authz::Storage(z) => crate::storage::perform(cfg.mounter.as_ref(), &cfg.drives, &cfg.addons, z).map_err(|(c, d)| Failure::new(&c, d)),
        Authz::Power(z) => crate::power::perform(cfg.host.as_ref(), cfg.units.as_ref(), z).map_err(|(c, d)| Failure::new(&c, d)),
        Authz::Update(z) => crate::updates::perform(&cfg.updates, &cfg.update_sources(), &cfg.update_trust, Arc::clone(&cfg.host), z)
            .map_err(|p| Failure::new(p.code, p.detail)),
        Authz::Support(z) => crate::support::perform(
            &cfg.drives,
            z,
            now(),
            || support_report(cfg),
            || cfg.log.tail(usize::MAX).map_err(|e| e.to_string()),
        )
        .map_err(|(c, d)| Failure::new(&c, d)),
        Authz::Addon(z) => {
            // an add-on going away lets go of the drive folders it was given
            let pre = match z.removing() {
                Some(app) => crate::folders::app_removed(cfg.mounter.as_ref(), &cfg.addons.data, &app)
                    .map_err(|e| Failure::new("internal", format!("its drive folders could not be let go: {e}"))),
                None => Ok(()),
            };
            let mut progress = |s: &str| set_job(jobs, &w.job, |j| j.state = s.into());
            let r = pre.and_then(|_| {
                addons::perform(&cfg.addons, z, &cfg.sources(), &cfg.trust, &addons::Measured(&cfg.addons), cfg.runtime.as_ref(), &mut progress)
                    .map(|o| serde_json::to_value(o).unwrap())
                    .map_err(|e| Failure::new(e.code(), e.to_string()))
            });
            // whatever happened, identityd's list follows what is installed
            sync_app_permissions(cfg);
            r
        }
    };
    let (result, detail) = match &r {
        Ok(_) => ("ok".to_string(), None),
        Err(f) => (f.code.clone(), Some(f.detail.clone())),
    };
    let logged = cfg.log.write(&Entry { at: now(), by: w.by, action: w.name.into(), args: w.summary, result, detail, job: w.job.clone() });
    let r = match logged {
        Ok(()) => r,
        Err(e) => Err(Failure::new("internal", format!("done, but the action log cannot be written: {e}"))),
    };
    if let Some(id) = &w.job {
        set_job(jobs, &w.job, |j| {
            j.finished_at = Some(now());
            match &r {
                Ok(v) => {
                    j.state = "done".into();
                    j.result = Some(v.clone());
                }
                Err(f) => {
                    // contract §7.2: verification failures are terminal states of their own
                    j.state = match f.code.as_str() {
                        "signature_invalid" => "failed_signature".into(),
                        "edition_older" => "failed_rollback".into(),
                        _ => "failed".into(),
                    };
                    j.error = Some(json!({ "code": f.code, "detail": f.detail }));
                }
            }
        });
        let mut fin = finished.lock().unwrap();
        fin.push_back(id.clone());
        while fin.len() > KEEP_JOBS {
            if let Some(old) = fin.pop_front() {
                jobs.lock().unwrap().remove(&old);
            }
        }
    }
    if let Some(tx) = w.reply {
        let _ = tx.send(r);
    }
}

/// What a support file says about the box: no names, no personal data
/// (`docs/shelld.md` §3.6). Each part that cannot be read says why instead.
fn support_report(cfg: &Config) -> Value {
    let manifests = addons::Register::load(&cfg.addons)
        .and_then(|reg| addons::installed_manifests(&cfg.addons, &reg, None).map(|ms| (reg, ms)));
    let (services, logs, addons_v) = match &manifests {
        Ok((reg, ms)) => {
            let logs: serde_json::Map<String, Value> = ms
                .iter()
                .filter(|m| m.run.form == deltos_apps::manifest::RunForm::Systemd)
                .map(|m| {
                    let lines = cfg.units.log(&m.run.entry, crate::services::LOG_LINES).unwrap_or_default();
                    (m.id.clone(), json!(lines.iter().map(|l| crate::support::mask(l)).collect::<Vec<_>>()))
                })
                .collect();
            let addons_v: Vec<Value> = reg.apps.iter().map(|(id, r)| json!({ "id": id, "version": r.version, "wanted_running": r.wanted_running })).collect();
            (json!(crate::services::list(ms, cfg.units.as_ref(), &reg.apps.iter().map(|(k, v)| (k.clone(), v.units.clone())).collect())), Value::Object(logs), json!(addons_v))
        }
        Err(e) => (json!({ "unreadable": e.to_string() }), Value::Null, Value::Null),
    };
    let packs_v = packs::installed_files(&cfg.packs)
        .map(|fs| json!(fs.iter().map(|f| json!({ "archive_uuid": f.archive_uuid, "bytes": f.bytes })).collect::<Vec<_>>()))
        .unwrap_or_else(|e| json!({ "unreadable": e.to_string() }));
    let drives: Vec<Value> = crate::storage::drives(cfg.mounter.as_ref(), &cfg.drives)
        .map(|ds| ds.iter().map(|d| json!({ "fstype": d.fstype, "size_bytes": d.size_bytes, "supported": d.supported, "open": d.open, "writable": d.writable })).collect())
        .unwrap_or_default();
    json!({
        "kind": "deltos-support-file",
        "schema": 1,
        "says": "How this box is, for whoever helps its admin. No names, no personal data, no addresses; nothing was sent anywhere.",
        "release": cfg.updates.current().ok(),
        "capability": std::fs::read_to_string(&cfg.addons.capability).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()),
        "clock": crate::power::listing(cfg.host.as_ref(), now() as i64).ok().map(|mut c| {
            // the box's list of time zones says nothing about it
            if let Some(o) = c.as_object_mut() {
                o.remove("time_zones");
            }
            c
        }),
        "box": crate::services::vitals(&cfg.vitals_root),
        "services": services,
        "service_logs": logs,
        "space": crate::storage::space(&crate::storage::Places {
            packs: &cfg.packs.packs,
            packs_data: &cfg.packs.packs_data,
            addon_programs: &cfg.addons.programs,
            addon_data: &cfg.addons.data,
        }),
        "drives": drives,
        "packs": packs_v,
        "addons": addons_v,
        "activity": crate::support::activity_without_people(&cfg.log.tail(crate::support::ACTIVITY_ENTRIES).unwrap_or_default()),
        "health": cfg.health_db.as_deref().map(|p| crate::support::health_report(p, deltos_health::now())),
    })
}


/// Serve the socket forever: a thread per connection, only from deltd.
pub fn serve(listener: UnixListener, shell: Arc<Shell>) -> std::io::Result<()> {
    for conn in listener.incoming() {
        let Ok(conn) = conn else { continue };
        match peer_uid(&conn) {
            Ok(u) if shell.cfg.deltd_uids.contains(&u) => {}
            _ => {
                eprintln!("deltos-shelld: refused a connection from a caller that is not deltd");
                continue;
            }
        }
        let shell = Arc::clone(&shell);
        std::thread::spawn(move || {
            let _ = serve_conn(conn, &shell);
        });
    }
    Ok(())
}

fn serve_conn(conn: UnixStream, shell: &Shell) -> std::io::Result<()> {
    let mut w = conn.try_clone()?;
    let mut r = BufReader::new(conn);
    let mut line = String::new();
    loop {
        line.clear();
        let n = (&mut r).take(MAX_LINE as u64 + 1).read_line(&mut line)?;
        if n == 0 {
            return Ok(());
        }
        if n > MAX_LINE || !line.ends_with('\n') {
            let mut v = Failure::new("invalid_request", "request too long").to_json().to_string();
            v.push('\n');
            w.write_all(v.as_bytes())?;
            return Ok(());
        }
        let mut v = shell.answer(line.trim_end()).to_string();
        v.push('\n');
        w.write_all(v.as_bytes())?;
    }
}

/// Tell `identityd` the permissions every installed add-on defines, so they
/// can be put in roles (docs/addon-platform.md §15). The same however often
/// it is sent; sent after every add-on action and when shelld starts.
pub fn sync_app_permissions(cfg: &Config) -> bool {
    let perms = match addons::app_permissions(&cfg.addons) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("deltos-shelld: add-on permissions not read: {e}");
            return false;
        }
    };
    match cfg.identityd.call(&json!({ "call": "set_app_permissions", "permissions": perms })) {
        Ok(_) => true,
        Err(e) => {
            eprintln!("deltos-shelld: add-on permissions not given to identityd: {e:?}");
            false
        }
    }
}
