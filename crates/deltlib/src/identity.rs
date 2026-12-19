//! What `deltd` needs from `deltos-identityd`, as an interface.
//!
//! `identityd` owns sessions, sign-in and pack partitions (privilege boundary
//! §4, contract §4 and §8). It is not built yet, and its local-socket protocol
//! is `crates/deltos-identity`'s (docs/identityd.md §4). [`IdentitydLink`] is the
//! live implementation over that socket; [`StaticIdentity`] is a fixed table
//! for tests and local development only.
//!
//! The rule this interface encodes: **`deltd` learns who the caller is only
//! from `identityd`**, never from a request field (deltd API §2).

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use serde::Deserialize;

use crate::hostname::is_partition;

/// A live signed-in session, as `identityd` reports it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Session {
    pub profile_id: String,
    /// The browser the session lives on (privilege boundary §4.4).
    pub browser_id: String,
    /// The Guest profile: sees only guest-accessible packs, stores nothing.
    pub guest: bool,
    /// Made over HTTPS (privilege boundary §4.1).
    pub secure: bool,
    /// Effective permissions (contract §4), looked up live: the names held
    /// at any scope. Scoped checks are identityd's own.
    pub permissions: BTreeSet<String>,
    /// The anti-forgery token every write must carry (privilege boundary
    /// §4.3). Empty means no write is ever accepted for this session.
    pub csrf: String,
    /// This person's pack partition on this browser, when the source
    /// reports it with the session (the live register does).
    pub pack_partition: String,
    /// The person's class or group (Track F §3), if any.
    pub class_or_group: Option<String>,
    /// The person's name as the box shows it (handed to an add-on that
    /// signs people in through the box, docs/addon-platform.md §8).
    pub display_name: String,
}

pub trait Identity: Send + Sync {
    /// The live session a `delt_session` / `__Host-delt_session` cookie
    /// value names, if any.
    fn session_by_token(&self, token: &str) -> Option<Session>;

    /// The live session a pack partition was issued under: `Some` only while
    /// that person is still signed in on the browser it was issued for
    /// (deltd API §4.4 rule 2).
    fn session_for_partition(&self, partition: &str) -> Option<Session>;

    /// The partition issued for this session's (browser, person), used to
    /// tell the WebOS which pack hostname to frame.
    fn partition_for(&self, session: &Session) -> Option<String>;

    /// The sign-in calls (deltd API §6.1), forwarded to `identityd` as they
    /// are (docs/identityd.md §4). Only the live register answers them.
    fn call(&self, _req: &serde_json::Value) -> Result<serde_json::Value, CallError> {
        Err(CallError::Unavailable("sign-in needs deltos-identityd; this is the development table".into()))
    }

    /// What a person may do with no session, for an app key (`docs/books.md`
    /// §9): never secure, no browser, no anti-forgery token (so nothing of
    /// the box can be changed with it). `None` when the person is gone.
    fn access(&self, profile_id: &str) -> Option<Session> {
        let v = self.call(&serde_json::json!({ "call": "access", "profile_id": profile_id })).ok()?;
        access_session(&v)
    }

    /// Everyone but Guest, each as [`access`](Identity::access) gives them:
    /// the box's people for add-ons that asked (`docs/messages.md` §2.1).
    /// `None` when `identityd` cannot say.
    fn directory(&self) -> Option<Vec<Session>> {
        let v = self.call(&serde_json::json!({ "call": "directory" })).ok()?;
        Some(v.as_array()?.iter().filter_map(access_session).collect())
    }
}

/// identityd's `access` answer as a [`Session`] that is not secure.
pub fn access_session(v: &serde_json::Value) -> Option<Session> {
    let o = v.as_object()?;
    let mut permissions: BTreeSet<String> = o
        .get("permissions")?
        .as_array()?
        .iter()
        .filter_map(|h| h.get("permission").and_then(|p| p.as_str()).map(str::to_string))
        .collect();
    if o.get("all_permissions").and_then(|b| b.as_bool()) == Some(true) {
        permissions.insert("*".into());
    }
    Some(Session {
        profile_id: o.get("profile_id")?.as_str()?.to_string(),
        guest: o.get("guest").and_then(|g| g.as_bool()).unwrap_or(false),
        secure: false,
        permissions,
        class_or_group: o.get("class_or_group").and_then(|c| c.as_str()).map(str::to_string),
        display_name: o.get("display_name").and_then(|c| c.as_str()).unwrap_or_default().to_string(),
        ..Session::default()
    })
}

pub use deltos_identity::CallError;

/// The live register, over its local socket.
///
/// Every request on the pack zone asks whether its partition is live, so
/// answers are kept for [`IdentitydLink::CACHE`] and **dropped entirely on any
/// call that can change a session** (every sign-in and sign-out passes
/// through `deltd`). A session that times out on its own is therefore still
/// served for at most that long.
pub struct IdentitydLink {
    client: deltos_identity::Client,
    cache: std::sync::Mutex<Cache>,
}

#[derive(Default)]
struct Cache {
    by_token: HashMap<String, (std::time::Instant, Option<(Session, String)>)>,
    by_partition: HashMap<String, (std::time::Instant, Option<Session>)>,
}

impl IdentitydLink {
    pub const CACHE: std::time::Duration = std::time::Duration::from_secs(5);
    /// Calls that read only; anything else empties the cache.
    /// `record_progress` writes, but changes no session, so it keeps the cache
    /// too (it runs on every page read).
    const READS: &'static [&'static str] =
        &["session", "session_for_partition", "tap_list", "password_allowed", "list_devices", "list_members", "list_profiles", "catalogue", "list_roles", "guest_access", "list_classes", "list_secure_sessions", "record_progress", "holds", "class_progress", "access", "directory"];

    pub fn new(socket: impl Into<std::path::PathBuf>) -> Self {
        IdentitydLink { client: deltos_identity::Client::new(socket), cache: Default::default() }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Cache> {
        self.cache.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// identityd's session view as deltd's [`Session`], and its partition.
    pub fn convert(v: &serde_json::Value) -> Option<(Session, String)> {
        let o = v.as_object()?;
        let mut permissions: BTreeSet<String> = o
            .get("permissions")?
            .as_array()?
            .iter()
            .filter_map(|h| h.get("permission").and_then(|p| p.as_str()).map(str::to_string))
            .collect();
        if o.get("all_permissions").and_then(|b| b.as_bool()) == Some(true) {
            permissions.insert("*".into());
        }
        let s = Session {
            profile_id: o.get("profile_id")?.as_str()?.to_string(),
            browser_id: o.get("browser")?.as_str()?.to_string(),
            guest: o.get("guest")?.as_bool()?,
            secure: o.get("secure")?.as_bool()?,
            permissions,
            csrf: o.get("csrf")?.as_str()?.to_string(),
            pack_partition: o.get("partition")?.as_str()?.to_string(),
            class_or_group: o.get("class_or_group").and_then(|c| c.as_str()).map(str::to_string),
            display_name: o.get("display_name").and_then(|c| c.as_str()).unwrap_or_default().to_string(),
        };
        Some((s, o.get("partition")?.as_str()?.to_string()))
    }

    fn fresh<T: Clone>(e: Option<&(std::time::Instant, T)>) -> Option<T> {
        e.filter(|(t, _)| t.elapsed() < Self::CACHE).map(|(_, v)| v.clone())
    }

    fn lookup(&self, token: &str) -> Option<(Session, String)> {
        if let Some(v) = Self::fresh(self.lock().by_token.get(token)) {
            return v;
        }
        let r = match self.client.call(&serde_json::json!({ "call": "session", "token": token })) {
            Ok(v) => Self::convert(&v),
            // unreachable: nobody is signed in, and nothing is cached
            Err(_) => return None,
        };
        let mut c = self.lock();
        if c.by_token.len() > 50_000 {
            c.by_token.clear();
        }
        c.by_token.insert(token.to_string(), (std::time::Instant::now(), r.clone()));
        r
    }
}

impl Identity for IdentitydLink {
    fn session_by_token(&self, token: &str) -> Option<Session> {
        self.lookup(token).map(|(s, _)| s)
    }

    fn session_for_partition(&self, partition: &str) -> Option<Session> {
        if let Some(v) = Self::fresh(self.lock().by_partition.get(partition)) {
            return v;
        }
        let r = match self.client.call(&serde_json::json!({ "call": "session_for_partition", "partition": partition })) {
            Ok(v) => Self::convert(&v).map(|(s, _)| s),
            Err(_) => return None,
        };
        let mut c = self.lock();
        if c.by_partition.len() > 50_000 {
            c.by_partition.clear();
        }
        c.by_partition.insert(partition.to_string(), (std::time::Instant::now(), r.clone()));
        r
    }

    fn partition_for(&self, session: &Session) -> Option<String> {
        // the partition comes with the session
        Some(session.pack_partition.clone()).filter(|p| !p.is_empty())
    }

    fn call(&self, req: &serde_json::Value) -> Result<serde_json::Value, CallError> {
        let name = req.get("call").and_then(|c| c.as_str()).unwrap_or("");
        let r = self.client.call(req);
        if !Self::READS.contains(&name) {
            *self.lock() = Cache::default();
        }
        r
    }
}

/// A fixed table of sessions, loaded from JSON. **Development and tests
/// only**: it never expires anything and has no sign-in. `deltd` refuses to
/// start without an identity source, so there is no anonymous mode.
#[derive(Debug, Default)]
pub struct StaticIdentity {
    by_token: HashMap<String, (Session, String)>,
    by_partition: HashMap<String, Session>,
    /// Progress events recorded through `record_progress`, with the person
    /// they were credited to, for tests.
    progress: std::sync::Mutex<Vec<(String, serde_json::Value)>>,
}

#[derive(Deserialize)]
struct StaticFile {
    sessions: Vec<StaticSession>,
}

#[derive(Deserialize)]
struct StaticSession {
    token: String,
    profile_id: String,
    browser_id: String,
    #[serde(default)]
    guest: bool,
    #[serde(default)]
    secure: bool,
    #[serde(default)]
    permissions: Vec<String>,
    partition: String,
    #[serde(default)]
    csrf: String,
    #[serde(default)]
    class_or_group: Option<String>,
}

impl StaticIdentity {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add one session with its pack partition.
    pub fn add(&mut self, token: &str, session: Session, partition: &str) -> Result<(), String> {
        if !is_partition(partition) {
            return Err(format!("partition {partition:?} is not 16 lowercase hex characters (contract §8)"));
        }
        if token.is_empty() {
            return Err("empty session token".into());
        }
        self.by_partition.insert(partition.to_string(), session.clone());
        self.by_token.insert(token.to_string(), (session, partition.to_string()));
        Ok(())
    }

    /// Sign a partition's person out: its pack hostnames stop being served.
    pub fn sign_out(&mut self, token: &str) {
        if let Some((_, p)) = self.by_token.remove(token) {
            self.by_partition.remove(&p);
        }
    }

    /// The progress events recorded so far: `(profile_id, event)`.
    pub fn recorded_progress(&self) -> Vec<(String, serde_json::Value)> {
        self.progress.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let f: StaticFile = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut id = StaticIdentity::new();
        for s in f.sessions {
            id.add(
                &s.token,
                Session {
                    profile_id: s.profile_id,
                    browser_id: s.browser_id,
                    guest: s.guest,
                    secure: s.secure,
                    permissions: s.permissions.into_iter().collect(),
                    csrf: s.csrf,
                    pack_partition: s.partition.clone(),
                    class_or_group: s.class_or_group,
                    display_name: String::new(),
                },
                &s.partition,
            )?;
        }
        Ok(id)
    }
}

impl Identity for StaticIdentity {
    fn session_by_token(&self, token: &str) -> Option<Session> {
        self.by_token.get(token).map(|(s, _)| s.clone())
    }
    fn session_for_partition(&self, partition: &str) -> Option<Session> {
        self.by_partition.get(partition).cloned()
    }
    fn partition_for(&self, session: &Session) -> Option<String> {
        self.by_token
            .values()
            .find(|(s, _)| s.profile_id == session.profile_id && s.browser_id == session.browser_id)
            .map(|(_, p)| p.clone())
    }
    /// Any of the person's sessions in the table, made plain (tests).
    fn access(&self, profile_id: &str) -> Option<Session> {
        let (s, _) = self.by_token.values().find(|(s, _)| s.profile_id == profile_id && !s.guest)?;
        Some(Session { profile_id: s.profile_id.clone(), secure: false, permissions: s.permissions.clone(), class_or_group: s.class_or_group.clone(), display_name: s.display_name.clone(), ..Session::default() })
    }
    /// Everyone in the table but Guest, once each, made plain (tests).
    fn directory(&self) -> Option<Vec<Session>> {
        let mut seen = std::collections::BTreeMap::new();
        for (s, _) in self.by_token.values() {
            if !s.guest {
                seen.entry(s.profile_id.clone()).or_insert_with(|| self.access(&s.profile_id));
            }
        }
        Some(seen.into_values().flatten().collect())
    }
    /// Only `record_progress`, with identityd's rules for whose it is: the
    /// live session named, never Guest; repeats of an event id ignored.
    fn call(&self, req: &serde_json::Value) -> Result<serde_json::Value, CallError> {
        let refused = |code: &str| CallError::Refused { code: code.into(), detail: None };
        if req.get("call").and_then(|c| c.as_str()) != Some("record_progress") {
            return Err(CallError::Unavailable("sign-in needs deltos-identityd; this is the development table".into()));
        }
        let by = &req["by"];
        let s = if let Some(t) = by.get("token").and_then(|t| t.as_str()) {
            self.session_by_token(t)
        } else {
            by.get("partition").and_then(|p| p.as_str()).and_then(|p| self.session_for_partition(p))
        }
        .ok_or_else(|| refused("not_signed_in"))?;
        if s.guest {
            return Err(refused("guest_not_allowed"));
        }
        let ev = req["event"].clone();
        let mut all = self.progress.lock().unwrap_or_else(|e| e.into_inner());
        let same = |e: &serde_json::Value| e["event_id"] == ev["event_id"] && e["event_source"] == ev["event_source"];
        if let Some(k) = all.iter().position(|(_, e)| same(e)) {
            return Ok(serde_json::json!({ "inserted": false, "seq": k + 1 }));
        }
        all.push((s.profile_id, ev));
        Ok(serde_json::json!({ "inserted": true, "seq": all.len() }))
    }
}
