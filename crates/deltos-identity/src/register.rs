//! The register: people, roles, sessions, sign-in cards, remembered devices,
//! pack partitions, re-confirmation tickets and progress events, in one SQLite database
//! (contract §10: `/var/lib/deltos/identity/`).
//!
//! Every rule here is one of `docs/privilege-boundary.md` §4, §6 and §10,
//! contract §4 and §5.1, or a value from [`crate::policy`]. Each public
//! method is one call of the socket protocol ([`crate::protocol`]).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::policy;
use crate::secret;

/// The database's schema version (contract §10: refuse a newer one).
/// 2 (2026-11-27): `progress_events` (contract §5.2), added to a schema-1
/// register in place when it is opened.
/// 3 (2026-11-29): the built-in `teacher` bundle holds `lists.assign`
/// (contract §13.2, answered on deltd API §10 #3's recommendation); a
/// schema-2 register's built-in `teacher` gains it when opened.
/// 4 (2026-11-30): `classes`, the box's classes as records (docs/identityd.md
/// §5.5), seeded from every class name already on a person or a grant.
/// 5 (2026-12-08): `app_permissions`, the permissions installed add-ons
/// define (contract §4.1, §15), set by `deltos-shelld` from what it installed.
pub const SCHEMA_VERSION: i64 = 5;

/// The built-in role bundles (contract §4.2's seed values). `admin` holds
/// every permission, including ones apps add later, as a property of the
/// bundle rather than a list.
const SEED_ROLES: &[(&str, bool, &[&str])] = &[
    ("admin", true, &[]),
    ("teacher", false, &["profile.manage", "progress.view", "progress.view.self", "lists.assign"]),
    ("student", false, &["progress.view.self"]),
    ("guest", false, &[]),
];

/// The permissions base DeltOS itself names (contract §4.2's table, and
/// `lists.assign` from §13.2). The catalogue an admin composes roles from is
/// these plus every permission an installed app defines (contract §4.1,
/// §15); until apps can register theirs (G1), plus any already in a bundle.
pub const BASE_PERMISSIONS: &[&str] = &[
    "admin.console",
    "apps.manage",
    "backup.manage",
    "benchmark.view",
    "content.install",
    "fleet.manage",
    "lists.assign",
    "network.configure",
    "profile.manage",
    "progress.view",
    "progress.view.self",
    "service.restart",
    "system.update",
    "vault.access",
];

/// Every error has one of deltd API §7's codes (plus `sign_in_failed`,
/// added there in the same change).
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("invalid_request: {0}")]
    Invalid(String),
    #[error("not_signed_in")]
    NotSignedIn,
    #[error("sign_in_failed")]
    SignInFailed,
    #[error("permission_denied")]
    PermissionDenied,
    #[error("guest_not_allowed")]
    GuestNotAllowed,
    #[error("secure_connection_required")]
    SecureRequired,
    #[error("confirmation_required")]
    ConfirmationRequired,
    #[error("too_many_requests")]
    TooMany,
    #[error("internal: {0}")]
    Internal(String),
    /// The register's file is damaged: restore a backup, never restart
    /// (Track E §23.5).
    #[error("data_damaged: {0}")]
    Damaged(String),
}

impl Error {
    pub fn code(&self) -> &'static str {
        match self {
            Error::Invalid(_) => "invalid_request",
            Error::NotSignedIn => "not_signed_in",
            Error::SignInFailed => "sign_in_failed",
            Error::PermissionDenied => "permission_denied",
            Error::GuestNotAllowed => "guest_not_allowed",
            Error::SecureRequired => "secure_connection_required",
            Error::ConfirmationRequired => "confirmation_required",
            Error::TooMany => "too_many_requests",
            Error::Internal(_) | Error::Damaged(_) => "internal",
        }
    }
    pub fn detail(&self) -> Option<String> {
        match self {
            Error::Invalid(d) | Error::Internal(d) | Error::Damaged(d) => Some(d.clone()),
            _ => None,
        }
    }
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Internal(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// How a person signs in (contract §5.1's archetypes; Guest is passwordless
/// and one per box).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Passworded,
    Passwordless,
    Guest,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::Passworded => "passworded",
            Kind::Passwordless => "passwordless",
            Kind::Guest => "guest",
        }
    }
    fn parse(s: &str) -> Kind {
        match s {
            "passworded" => Kind::Passworded,
            "guest" => Kind::Guest,
            _ => Kind::Passwordless,
        }
    }
}

/// Where a request came from, as `deltd` saw it. `deltd` is the only
/// program that can know the transport and the peer (privilege boundary
/// §3, "where TLS ends").
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Ctx {
    /// The request arrived over HTTPS.
    #[serde(default)]
    pub https: bool,
    /// The request came from the box's own screen (deltd: a loopback peer).
    #[serde(default)]
    pub kiosk: bool,
    /// The device's address, for rate limits only. Never stored.
    #[serde(default)]
    pub peer: String,
    /// The browser id cookie, if the browser sent one.
    #[serde(default)]
    pub browser: Option<String>,
    /// The session cookie the browser presented, if any: ended by any new
    /// sign-in on this browser (rule 11, and no session fixation).
    #[serde(default)]
    pub session: Option<String>,
}

/// A role grant: a bundle, at a scope (`None` = box-wide; `Some(class)` =
/// that class or group only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, PartialOrd, Ord)]
pub struct Grant {
    pub role: String,
    #[serde(default)]
    pub scope: Option<String>,
}

/// One held permission and its scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, PartialOrd, Ord)]
pub struct Held {
    pub permission: String,
    pub scope: Option<String>,
}

/// One permission an installed add-on defines (contract §15 `defines`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppPermission {
    pub permission: String,
    pub app: String,
    pub summary: String,
    #[serde(default)]
    pub secure_only: bool,
    #[serde(default)]
    pub seed_bundles: Vec<String>,
}

/// A live session, as every caller sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionView {
    pub profile_id: String,
    pub display_name: String,
    pub kind: Kind,
    pub guest: bool,
    /// Made over HTTPS with a password (privilege boundary §4.1).
    pub secure: bool,
    pub kiosk: bool,
    /// The browser it lives on: the browser id's hash, never the id.
    pub browser: String,
    /// The anti-forgery token (privilege boundary §4.3).
    pub csrf: String,
    /// This person's pack partition on this browser (contract §8).
    pub partition: String,
    pub expires_at: i64,
    pub idle_seconds: i64,
    /// The person's class or group (Track F §3), if any.
    #[serde(default)]
    pub class_or_group: Option<String>,
    /// `true` when a role holds every permission (`admin`).
    pub all_permissions: bool,
    pub permissions: Vec<Held>,
}

impl SessionView {
    /// Whether the person holds `permission` at `scope` (a box-wide grant
    /// covers every scope; contract §4.2, privilege boundary rule 4).
    pub fn holds(&self, permission: &str, scope: Option<&str>) -> bool {
        self.all_permissions
            || self
                .permissions
                .iter()
                .any(|h| h.permission == permission && (h.scope.is_none() || h.scope.as_deref() == scope))
    }
}

/// What a successful sign-in hands back for `deltd` to set as cookies.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignedIn {
    pub session_token: String,
    /// The browser id to keep (new when the browser had none or an unknown one).
    pub browser_token: String,
    /// A new remembered-device credential (card sign-in only).
    pub device_token: Option<String>,
    pub session: SessionView,
}

/// One role bundle, for the role editor.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RoleView {
    pub name: String,
    pub built_in: bool,
    /// `admin`: every permission, including ones apps add later.
    pub all_permissions: bool,
    pub permissions: Vec<String>,
    /// How many people hold it, at any scope.
    pub holders: usize,
}

/// One of the box's classes (schema 4).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClassView {
    pub name: String,
    pub created_at: i64,
    /// People whose class it is.
    pub members: usize,
    /// People holding a role for it (its teachers, as a rule).
    pub staff: Vec<ClassStaff>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClassStaff {
    pub profile_id: String,
    pub display_name: String,
}

/// Hex digits of a session's stored hash that name it in a listing.
pub const SESSION_ID_LEN: usize = 32;

/// One live secure session, for the admin's listing.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenSession {
    pub session_id: String,
    pub profile_id: String,
    pub display_name: String,
    /// On the box's own screen rather than a person's device.
    pub kiosk: bool,
    /// The admin's own session, the one asking.
    pub this_session: bool,
    pub started_at: i64,
    pub last_active: i64,
    /// When it ends if nothing more happens on it.
    pub ends_at: i64,
}

/// How long sessions and sign-in tokens run (`policy`, identityd.md §5).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionLengths {
    pub secure_idle_seconds: i64,
    pub secure_absolute_seconds: i64,
    pub plain_idle_seconds: i64,
    pub plain_absolute_seconds: i64,
    pub kiosk_idle_seconds: i64,
    pub kiosk_absolute_seconds: i64,
    pub device_unused_seconds: i64,
    pub device_absolute_seconds: i64,
    pub card_valid_seconds: i64,
}

impl SessionLengths {
    pub fn current() -> Self {
        SessionLengths {
            secure_idle_seconds: policy::PERSONAL_SECURE_IDLE,
            secure_absolute_seconds: policy::PERSONAL_SECURE_ABSOLUTE,
            plain_idle_seconds: policy::PERSONAL_PLAIN_IDLE,
            plain_absolute_seconds: policy::PERSONAL_PLAIN_ABSOLUTE,
            kiosk_idle_seconds: policy::KIOSK_IDLE,
            kiosk_absolute_seconds: policy::KIOSK_ABSOLUTE,
            device_unused_seconds: policy::DEVICE_UNUSED,
            device_absolute_seconds: policy::DEVICE_ABSOLUTE,
            card_valid_seconds: policy::CARD_VALID,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecureSessions {
    pub sessions: Vec<OpenSession>,
    /// The asker still signs in with the password provisioning printed
    /// (base-addons-admin §8, "Finish setting up").
    pub setup_password: bool,
    /// People who sign in with a password and may use Box settings; the
    /// screen warns while there is only one.
    pub password_admins: usize,
    pub lengths: SessionLengths,
}

/// A change to a person (each field left out stays as it is).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ProfileChange {
    #[serde(default)]
    pub display_name: Option<String>,
    /// `Some(None)` takes the person out of their class or group.
    #[serde(default, with = "double_option")]
    pub class_or_group: Option<Option<String>>,
    #[serde(default)]
    pub roles: Option<Vec<Grant>>,
}

mod double_option {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    pub fn serialize<S: Serializer>(v: &Option<Option<String>>, s: S) -> Result<S::Ok, S::Error> {
        v.serialize(s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Option<String>>, D::Error> {
        Option::<String>::deserialize(d).map(Some)
    }
}

/// A new profile.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct NewProfile {
    pub display_name: String,
    pub kind: Kind,
    #[serde(default)]
    pub sign_in_name: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub class_or_group: Option<String>,
    #[serde(default)]
    pub roles: Vec<Grant>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Card {
    pub profile_id: String,
    /// `XXXXX-XXXXX`
    pub code: String,
    /// What the QR code holds: the WebOS address with the code in the
    /// fragment, which browsers never send to a server or write to its logs.
    pub qr_text: String,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Device {
    pub device_id: String,
    pub created_at: i64,
    pub last_used: i64,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Member {
    pub profile_id: String,
    pub display_name: String,
    pub kind: Kind,
    pub sign_in_name: Option<String>,
    pub roles: Vec<Grant>,
    pub card_expires_at: Option<i64>,
    pub devices: usize,
    /// The person's class or group, if any (in a class listing, that class).
    pub class_or_group: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TapEntry {
    pub profile_id: String,
    pub display_name: String,
    pub class_or_group: Option<String>,
    pub guest: bool,
}

/// A clock, replaceable in tests.
pub trait Clock: Send + Sync {
    /// Unix seconds.
    fn now(&self) -> i64;
    /// Unix milliseconds (contract §5.2's timestamps); a clock that keeps
    /// only seconds gives whole seconds.
    fn now_ms(&self) -> i64 {
        self.now().saturating_mul(1000)
    }
}

pub struct SystemClock;
impl Clock for SystemClock {
    fn now(&self) -> i64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
    }
    fn now_ms(&self) -> i64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
    }
}

/// Failed attempts per key within the window (in memory: a restart forgets
/// them, which only ever helps a person who mistyped).
#[derive(Default)]
struct Limiter {
    failures: HashMap<String, Vec<i64>>,
}

impl Limiter {
    fn blocked(&mut self, key: &str, now: i64) -> bool {
        let v = self.failures.entry(key.to_string()).or_default();
        v.retain(|t| now - t < policy::RATE_WINDOW);
        v.len() as u32 >= policy::RATE_MAX_FAILURES
    }
    fn fail(&mut self, key: &str, now: i64) {
        self.failures.entry(key.to_string()).or_default().push(now);
        if self.failures.len() > 10_000 {
            self.failures.retain(|_, v| v.iter().any(|t| now - t < policy::RATE_WINDOW));
        }
    }
}

pub struct Register {
    db: Mutex<Connection>,
    limiter: Mutex<Limiter>,
    card_key: Vec<u8>,
    clock: Box<dyn Clock>,
    webos_origin_http: String,
}

const SCHEMA: &str = r#"
CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE profiles(
    profile_id     TEXT PRIMARY KEY,
    display_name   TEXT NOT NULL,
    kind           TEXT NOT NULL CHECK (kind IN ('passworded','passwordless','guest')),
    sign_in_name   TEXT UNIQUE,
    password_hash  TEXT,
    class_or_group TEXT,
    created_at     INTEGER NOT NULL,
    CHECK ((kind = 'passworded') = (password_hash IS NOT NULL)),
    CHECK ((kind = 'passworded') = (sign_in_name IS NOT NULL))
);
CREATE UNIQUE INDEX one_guest ON profiles(kind) WHERE kind = 'guest';
CREATE TABLE roles(
    name            TEXT PRIMARY KEY,
    built_in        INTEGER NOT NULL,
    all_permissions INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE role_permissions(
    role       TEXT NOT NULL REFERENCES roles(name) ON DELETE CASCADE,
    permission TEXT NOT NULL,
    PRIMARY KEY (role, permission)
);
CREATE TABLE profile_roles(
    profile_id TEXT NOT NULL REFERENCES profiles(profile_id) ON DELETE CASCADE,
    role       TEXT NOT NULL REFERENCES roles(name),
    scope      TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (profile_id, role, scope)
);
CREATE TABLE browsers(
    browser_hash TEXT PRIMARY KEY,
    created_at   INTEGER NOT NULL
);
CREATE TABLE partitions(
    browser_hash TEXT NOT NULL,
    profile_id   TEXT NOT NULL REFERENCES profiles(profile_id) ON DELETE CASCADE,
    partition    TEXT NOT NULL UNIQUE,
    PRIMARY KEY (browser_hash, profile_id)
);
CREATE TABLE sessions(
    session_hash TEXT PRIMARY KEY,
    profile_id   TEXT NOT NULL REFERENCES profiles(profile_id) ON DELETE CASCADE,
    browser_hash TEXT NOT NULL,
    secure       INTEGER NOT NULL,
    kiosk        INTEGER NOT NULL,
    csrf         TEXT NOT NULL,
    created_at   INTEGER NOT NULL,
    last_active  INTEGER NOT NULL,
    idle_limit   INTEGER NOT NULL,
    expires_at   INTEGER NOT NULL
);
CREATE INDEX sessions_by_person ON sessions(profile_id, browser_hash);
CREATE TABLE devices(
    device_id       TEXT PRIMARY KEY,
    credential_hash TEXT NOT NULL UNIQUE,
    profile_id      TEXT NOT NULL REFERENCES profiles(profile_id) ON DELETE CASCADE,
    created_at      INTEGER NOT NULL,
    last_used       INTEGER NOT NULL,
    expires_at      INTEGER NOT NULL
);
CREATE TABLE cards(
    profile_id TEXT PRIMARY KEY REFERENCES profiles(profile_id) ON DELETE CASCADE,
    code_mac   TEXT NOT NULL UNIQUE,
    issued_at  INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    issued_by  TEXT NOT NULL
);
CREATE TABLE tickets(
    ticket_hash  TEXT PRIMARY KEY,
    session_hash TEXT NOT NULL,
    action       TEXT NOT NULL,
    args_digest  TEXT NOT NULL,
    expires_at   INTEGER NOT NULL
);
"#;

/// Contract §5.2's progress events (schema 2).
const PROGRESS_SCHEMA: &str = r#"
CREATE TABLE progress_events(
    event_source TEXT NOT NULL,
    event_id     TEXT NOT NULL,
    profile_id   TEXT NOT NULL REFERENCES profiles(profile_id) ON DELETE CASCADE,
    pack_id      TEXT NOT NULL,
    event_type   TEXT NOT NULL,
    timestamp    INTEGER NOT NULL,
    seq          INTEGER NOT NULL,
    payload      TEXT NOT NULL,
    PRIMARY KEY (event_source, event_id),
    UNIQUE (profile_id, event_source, seq)
);
CREATE INDEX progress_by_pack ON progress_events(pack_id, profile_id);
"#;

/// The box's classes as records (schema 4). A class is still named by its
/// name, the key `profiles.class_or_group` and a grant's `scope` hold.
const CLASSES_SCHEMA: &str = r#"
CREATE TABLE classes(
    name       TEXT PRIMARY KEY,
    created_at INTEGER NOT NULL
);
"#;

/// The permissions installed add-ons define (schema 5): the catalogue an
/// admin composes roles from is base DeltOS's and these.
const APP_PERMISSIONS_SCHEMA: &str = r#"
CREATE TABLE app_permissions(
    permission  TEXT PRIMARY KEY,
    app         TEXT NOT NULL,
    summary     TEXT NOT NULL,
    secure_only INTEGER NOT NULL
);
"#;

/// Fill `classes` with every class name a person or a grant already uses.
const CLASSES_SEED: &str = r#"
INSERT OR IGNORE INTO classes
    SELECT class_or_group, CAST(strftime('%s','now') AS INTEGER) FROM profiles WHERE class_or_group IS NOT NULL;
INSERT OR IGNORE INTO classes
    SELECT scope, CAST(strftime('%s','now') AS INTEGER) FROM profile_roles WHERE scope <> '';
"#;

/// Contract §5.2's closed `event_source` list.
pub const EVENT_SOURCES: &[&str] = &["wax_pack", "kolibri"];
/// Contract §5.2's `event_type` list. Others are stored verbatim and left
/// out of rollups, never rejected.
pub const EVENT_TYPES: &[&str] = &["pack_opened", "pack_closed", "entry_viewed", "unit_completed", "quiz_scored"];
/// Contract §5.2: a payload is a JSON object of at most 4 KiB serialized.
pub const PAYLOAD_MAX_BYTES: usize = 4096;
/// Bounds on the other text fields. Not contract values: they keep a row
/// small and a malformed caller from storing anything large.
pub const EVENT_FIELD_MAX_BYTES: usize = 256;

/// Whose event this is: the live session it was delivered through
/// (contract §5.2). Never a profile id from the caller.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProgressBy {
    /// The API request's session cookie value.
    Token(String),
    /// The pack hostname's partition, for `entry_viewed` (deltd API §8.2).
    Partition(String),
}

/// An event as delivered, before the register fills in who and when.
#[derive(Debug, Clone, Deserialize)]
pub struct NewEvent {
    pub event_source: String,
    pub event_id: String,
    pub pack_id: String,
    pub event_type: String,
    #[serde(default = "empty_object")]
    pub payload: serde_json::Value,
}

fn empty_object() -> serde_json::Value {
    serde_json::Value::Object(Default::default())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Recorded {
    /// `false`: an event with this `(event_source, event_id)` was already
    /// recorded, and nothing changed (contract §5.2: insert-or-ignore).
    pub inserted: bool,
    pub seq: i64,
}

/// Most items one class progress question may ask about: a reading list's
/// own limit (`deltlib::personal::MAX_LIST_ITEMS`).
pub const MAX_PROGRESS_ITEMS: usize = 100;

/// One page on an assigned list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressItem {
    pub pack_id: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassMember {
    pub profile_id: String,
    pub display_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemProgress {
    pub pack_id: String,
    pub path: String,
    /// Members who opened the page, by `profile_id`.
    pub opened: Vec<String>,
    /// Members whose pack reported the page completed.
    pub completed: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassProgress {
    pub members: Vec<ClassMember>,
    pub items: Vec<ItemProgress>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressEvent {
    pub event_id: String,
    pub profile_id: String,
    pub event_source: String,
    pub pack_id: String,
    pub event_type: String,
    pub timestamp: i64,
    pub seq: i64,
    pub payload: String,
}

fn valid_text(s: &str, what: &str, max: usize) -> Result<()> {
    if s.trim().is_empty() || s.len() > max || s.chars().any(char::is_control) {
        return Err(Error::Invalid(format!("{what} must be 1–{max} bytes of text")));
    }
    Ok(())
}

/// A new class name: text that also fits in a path segment and has no
/// spaces at its ends (a class is named by it everywhere).
fn valid_class_name(s: &str) -> Result<()> {
    valid_text(s, "a class's name", 64)?;
    if s.trim() != s || s.contains('/') {
        return Err(Error::Invalid("a class's name has no / and no spaces at its ends".into()));
    }
    Ok(())
}

fn class_exists(c: &Connection, name: &str) -> Result<bool> {
    Ok(c.query_row("SELECT count(*) FROM classes WHERE name = ?1", [name], |r| r.get::<_, i64>(0))? > 0)
}

/// Keep a record for a class named on a person or a grant.
fn note_class(c: &Connection, name: &str, now: i64) -> Result<()> {
    c.execute("INSERT OR IGNORE INTO classes VALUES (?1, ?2)", params![name, now])?;
    Ok(())
}

fn valid_sign_in_name(s: &str) -> Result<()> {
    let ok = (1..=32).contains(&s.len())
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b));
    if !ok {
        return Err(Error::Invalid("sign_in_name must be 1–32 of a-z 0-9 . _ -".into()));
    }
    Ok(())
}

fn valid_password(p: &str) -> Result<()> {
    if p.chars().count() < policy::PASSWORD_MIN_CHARS || p.len() > policy::PASSWORD_MAX_BYTES {
        return Err(Error::Invalid(format!(
            "password must be at least {} characters and at most {} bytes",
            policy::PASSWORD_MIN_CHARS,
            policy::PASSWORD_MAX_BYTES
        )));
    }
    Ok(())
}

fn new_profile_id() -> String {
    // a UUIDv4, as contract §5.1's example shows
    let mut b = secret::random_bytes(16);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = secret::hex(&b);
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

impl Register {
    /// Open (or create) the register in `dir`: `identity.sqlite` and the
    /// card key `card-key`, both created owner-only.
    pub fn open(dir: &Path, webos_host: &str) -> Result<Self> {
        Self::open_with_clock(dir, webos_host, Box::new(SystemClock))
    }

    pub fn open_with_clock(dir: &Path, webos_host: &str, clock: Box<dyn Clock>) -> Result<Self> {
        std::fs::create_dir_all(dir).map_err(|e| Error::Internal(format!("{}: {e}", dir.display())))?;
        let card_key = load_or_make_key(&dir.join("card-key"))?;
        let db_path: PathBuf = dir.join("identity.sqlite");
        let fresh = !db_path.exists();
        if fresh {
            create_private(&db_path)?;
        }
        let c = Connection::open(&db_path)?;
        let damaged = |e: rusqlite::Error| match crate::damage::is_damage(&e) {
            true => Error::Damaged(e.to_string()),
            false => Error::from(e),
        };
        c.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000;").map_err(damaged)?;
        if !fresh {
            crate::damage::quick_check(&c).map_err(Error::Damaged)?;
        }
        let has_meta: bool =
            c.query_row("SELECT count(*) FROM sqlite_master WHERE name='meta'", [], |r| r.get::<_, i64>(0))? > 0;
        if !has_meta {
            c.execute_batch(SCHEMA)?;
            c.execute_batch(PROGRESS_SCHEMA)?;
            c.execute_batch(CLASSES_SCHEMA)?;
            c.execute_batch(APP_PERMISSIONS_SCHEMA)?;
            c.execute("INSERT INTO meta VALUES ('schema_version', ?1)", [SCHEMA_VERSION.to_string()])?;
            for (name, all, perms) in SEED_ROLES {
                c.execute("INSERT INTO roles VALUES (?1, 1, ?2)", params![name, *all as i64])?;
                for p in *perms {
                    c.execute("INSERT INTO role_permissions VALUES (?1, ?2)", params![name, p])?;
                }
            }
        } else {
            let v: i64 = c
                .query_row("SELECT value FROM meta WHERE key='schema_version'", [], |r| r.get::<_, String>(0))?
                .parse()
                .map_err(|_| Error::Internal("schema_version is not a number".into()))?;
            if v > SCHEMA_VERSION {
                return Err(Error::Internal(format!(
                    "the identity register is schema {v}, newer than this program's {SCHEMA_VERSION}; refusing to open it (contract §10)"
                )));
            }
            if v < 2 {
                // 1 -> 2 adds a table and changes nothing else, in one step
                c.execute_batch(&format!(
                    "BEGIN; {PROGRESS_SCHEMA} UPDATE meta SET value = '2' WHERE key = 'schema_version'; COMMIT;"
                ))?;
            }
            if v < 3 {
                // 2 -> 3: the built-in teacher bundle assigns reading lists
                c.execute_batch(
                    "BEGIN;
                     INSERT OR IGNORE INTO role_permissions
                         SELECT name, 'lists.assign' FROM roles WHERE name = 'teacher' AND built_in = 1;
                     UPDATE meta SET value = '3' WHERE key = 'schema_version';
                     COMMIT;",
                )?;
            }
            if v < 4 {
                // 3 -> 4: classes as records, from the names already in use
                c.execute_batch(&format!(
                    "BEGIN; {CLASSES_SCHEMA} {CLASSES_SEED} UPDATE meta SET value = '4' WHERE key = 'schema_version'; COMMIT;"
                ))?;
            }
            if v < 5 {
                // 4 -> 5: add-ons' own permissions, none until shelld sets them
                c.execute_batch(&format!(
                    "BEGIN; {APP_PERMISSIONS_SCHEMA} UPDATE meta SET value = '5' WHERE key = 'schema_version'; COMMIT;"
                ))?;
            }
        }
        // "Allow Guest access" (track F §22): off on a new box; a box that
        // already made Guest the old way keeps it on
        c.execute(
            "INSERT OR IGNORE INTO meta
                 SELECT 'guest_access', CASE WHEN EXISTS (SELECT 1 FROM profiles WHERE kind = 'guest') THEN '1' ELSE '0' END",
            [],
        )?;
        Ok(Register {
            db: Mutex::new(c),
            limiter: Mutex::new(Limiter::default()),
            card_key,
            clock,
            webos_origin_http: format!("http://{}", webos_host.to_ascii_lowercase()),
        })
    }

    fn now(&self) -> i64 {
        self.clock.now()
    }

    fn db(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn rate_check(&self, keys: &[String]) -> Result<()> {
        let now = self.now();
        let mut l = self.limiter.lock().unwrap_or_else(|p| p.into_inner());
        if keys.iter().any(|k| l.blocked(k, now)) {
            return Err(Error::TooMany);
        }
        Ok(())
    }

    fn rate_fail(&self, keys: &[String]) {
        let now = self.now();
        let mut l = self.limiter.lock().unwrap_or_else(|p| p.into_inner());
        for k in keys {
            l.fail(k, now);
        }
    }

    // ---------------------------------------------------------------- reads

    /// The live session a session cookie names. Ends it if it has expired.
    pub fn session(&self, token: &str) -> Result<Option<SessionView>> {
        if !secret::is_token(token) {
            return Ok(None);
        }
        let h = secret::token_hash(token);
        let c = self.db();
        self.live_session(&c, &h, true)
    }

    fn live_session(&self, c: &Connection, session_hash: &str, touch: bool) -> Result<Option<SessionView>> {
        let now = self.now();
        let row = c
            .query_row(
                "SELECT s.profile_id, p.display_name, p.kind, s.browser_hash, s.secure, s.kiosk, s.csrf,
                        s.last_active, s.idle_limit, s.expires_at, p.class_or_group
                 FROM sessions s JOIN profiles p USING (profile_id) WHERE s.session_hash = ?1",
                [session_hash],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, i64>(4)? != 0,
                        r.get::<_, i64>(5)? != 0,
                        r.get::<_, String>(6)?,
                        r.get::<_, i64>(7)?,
                        r.get::<_, i64>(8)?,
                        r.get::<_, i64>(9)?,
                        r.get::<_, Option<String>>(10)?,
                    ))
                },
            )
            .optional()?;
        let Some((pid, name, kind, browser, secure, kiosk, csrf, last, idle, expires, class_or_group)) = row else {
            return Ok(None);
        };
        if now >= expires || now - last >= idle {
            c.execute("DELETE FROM sessions WHERE session_hash = ?1", [session_hash])?;
            return Ok(None);
        }
        if touch && now - last >= policy::TOUCH_EVERY {
            c.execute("UPDATE sessions SET last_active = ?1 WHERE session_hash = ?2", params![now, session_hash])?;
        }
        let partition: String = c
            .query_row(
                "SELECT partition FROM partitions WHERE browser_hash = ?1 AND profile_id = ?2",
                params![browser, pid],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or_default();
        let (all, perms) = effective(c, &pid)?;
        let kind = Kind::parse(&kind);
        Ok(Some(SessionView {
            profile_id: pid,
            display_name: name,
            kind,
            guest: kind == Kind::Guest,
            secure,
            kiosk,
            browser,
            csrf,
            partition,
            expires_at: expires.min(now.max(last) + idle),
            idle_seconds: idle,
            class_or_group,
            all_permissions: all,
            permissions: perms,
        }))
    }

    /// The live session a pack partition was issued under: `Some` only
    /// while its person is signed in on the browser it was issued for
    /// (deltd API §4.4 rule 2).
    pub fn session_for_partition(&self, partition: &str) -> Result<Option<SessionView>> {
        if partition.len() != 16 || !partition.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) {
            return Ok(None);
        }
        let c = self.db();
        let Some((browser, pid)): Option<(String, String)> = c
            .query_row("SELECT browser_hash, profile_id FROM partitions WHERE partition = ?1", [partition], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?
        else {
            return Ok(None);
        };
        let hashes: Vec<String> = c
            .prepare(
                "SELECT session_hash FROM sessions WHERE browser_hash = ?1 AND profile_id = ?2 ORDER BY last_active DESC",
            )?
            .query_map(params![browser, pid], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for h in hashes {
            if let Some(s) = self.live_session(&c, &h, false)? {
                return Ok(Some(s));
            }
        }
        Ok(None)
    }

    /// The tap-your-name list: passwordless people and Guest. **Kiosk only**
    /// (privilege boundary §10); refused anywhere else.
    pub fn tap_list(&self, ctx: &Ctx) -> Result<Vec<TapEntry>> {
        if !ctx.kiosk {
            return Err(Error::PermissionDenied);
        }
        let c = self.db();
        let mut st = c.prepare(
            "SELECT profile_id, display_name, class_or_group, kind FROM profiles
             WHERE kind = 'passwordless' OR (kind = 'guest' AND (SELECT value FROM meta WHERE key = 'guest_access') = '1')
             ORDER BY kind = 'guest', class_or_group, display_name",
        )?;
        let v = st
            .query_map([], |r| {
                Ok(TapEntry {
                    profile_id: r.get(0)?,
                    display_name: r.get(1)?,
                    class_or_group: r.get(2)?,
                    guest: r.get::<_, String>(3)? == "guest",
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(v)
    }

    // ------------------------------------------------------------- sign-in

    /// Step one of a password sign-in, before any password is sent: whether
    /// this name may sign in with a password over this connection. Lets the
    /// WebOS refuse to show a password box over plain HTTP to a teacher or
    /// admin (contract §5.1), so their password never travels in the clear.
    pub fn password_allowed(&self, ctx: &Ctx, sign_in_name: &str) -> Result<()> {
        let c = self.db();
        let pid: Option<String> = c
            .query_row(
                "SELECT profile_id FROM profiles WHERE sign_in_name = ?1 AND kind = 'passworded'",
                [sign_in_name],
                |r| r.get(0),
            )
            .optional()?;
        match pid {
            Some(pid) if !ctx.https && holds_secure_only(&c, &pid)? => Err(Error::SecureRequired),
            _ => Ok(()),
        }
    }

    /// Sign in with a name and password. Over plain HTTP, refused for anyone
    /// holding a secure-only permission before the password is even
    /// checked (contract §5.1). Makes a secure session over HTTPS.
    pub fn sign_in_password(&self, ctx: &Ctx, sign_in_name: &str, password: &str) -> Result<SignedIn> {
        let keys = [format!("peer:{}", ctx.peer), format!("name:{sign_in_name}")];
        self.rate_check(&keys)?;
        let row: Option<(String, String)> = self
            .db()
            .query_row(
                "SELECT profile_id, password_hash FROM profiles WHERE sign_in_name = ?1 AND kind = 'passworded'",
                [sign_in_name],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((pid, hash)) = row else {
            secret::verify_password(password, secret::dummy_hash());
            self.rate_fail(&keys);
            return Err(Error::SignInFailed);
        };
        if !ctx.https && holds_secure_only(&self.db(), &pid)? {
            return Err(Error::SecureRequired);
        }
        // the slow hash runs outside the database lock
        if !secret::verify_password(password, &hash) {
            self.rate_fail(&keys);
            return Err(Error::SignInFailed);
        }
        self.start_session(ctx, &pid, ctx.https, None)
    }

    /// Sign in a passwordless person with their sign-in card: makes a
    /// remembered device and a plain session (privilege boundary §10).
    pub fn sign_in_card(&self, ctx: &Ctx, code: &str) -> Result<SignedIn> {
        let keys = [format!("peer:{}", ctx.peer)];
        self.rate_check(&keys)?;
        let Some(code) = secret::normalize_card_code(code) else {
            self.rate_fail(&keys);
            return Err(Error::SignInFailed);
        };
        let mac = secret::card_mac(&self.card_key, &code);
        let now = self.now();
        let pid: Option<String> = self
            .db()
            .query_row(
                "SELECT c.profile_id FROM cards c JOIN profiles p USING (profile_id)
                 WHERE c.code_mac = ?1 AND c.expires_at > ?2 AND p.kind IN ('passwordless','guest')",
                params![mac, now],
                |r| r.get(0),
            )
            .optional()?;
        let Some(pid) = pid else {
            self.rate_fail(&keys);
            return Err(Error::SignInFailed);
        };
        let device = secret::token();
        self.db().execute(
            "INSERT INTO devices VALUES (?1, ?2, ?3, ?4, ?4, ?5)",
            params![secret::short_id(), secret::token_hash(&device), pid, now, now + policy::DEVICE_ABSOLUTE],
        )?;
        self.start_session(ctx, &pid, false, Some(device))
    }

    /// Start a new plain session for a remembered device's person.
    pub fn sign_in_device(&self, ctx: &Ctx, device: &str) -> Result<SignedIn> {
        let keys = [format!("peer:{}", ctx.peer)];
        self.rate_check(&keys)?;
        let now = self.now();
        let pid: Option<String> = if secret::is_token(device) {
            let c = self.db();
            let h = secret::token_hash(device);
            let pid = c
                .query_row(
                    "SELECT d.profile_id FROM devices d JOIN profiles p USING (profile_id)
                     WHERE d.credential_hash = ?1 AND d.expires_at > ?2 AND d.last_used > ?3
                       AND p.kind IN ('passwordless','guest')",
                    params![h, now, now - policy::DEVICE_UNUSED],
                    |r| r.get::<_, String>(0),
                )
                .optional()?;
            if pid.is_some() {
                c.execute("UPDATE devices SET last_used = ?1 WHERE credential_hash = ?2", params![now, h])?;
            } else {
                c.execute(
                    "DELETE FROM devices WHERE credential_hash = ?1 AND (expires_at <= ?2 OR last_used <= ?3)",
                    params![h, now, now - policy::DEVICE_UNUSED],
                )?;
            }
            pid
        } else {
            None
        };
        let Some(pid) = pid else {
            self.rate_fail(&keys);
            return Err(Error::NotSignedIn);
        };
        self.start_session(ctx, &pid, false, None)
    }

    /// Tap-your-name, on the kiosk only, for passwordless people and Guest.
    pub fn sign_in_tap(&self, ctx: &Ctx, profile_id: &str) -> Result<SignedIn> {
        if !ctx.kiosk {
            return Err(Error::PermissionDenied);
        }
        let ok: bool = self
            .db()
            .query_row(
                "SELECT count(*) FROM profiles WHERE profile_id = ?1 AND kind IN ('passwordless','guest')",
                [profile_id],
                |r| r.get::<_, i64>(0),
            )?
            > 0;
        if !ok {
            return Err(Error::SignInFailed);
        }
        self.start_session(ctx, profile_id, false, None)
    }

    fn start_session(&self, ctx: &Ctx, pid: &str, secure: bool, device_token: Option<String>) -> Result<SignedIn> {
        let now = self.now();
        let c = self.db();
        // every way in (tap, card, remembered device) passes here: Guest only
        // while the admin allows Guest access
        if !guest_may_sign_in(&c, pid)? {
            return Err(Error::SignInFailed);
        }
        // Any session this browser presented ends first: switching person
        // never overlaps (rule 11), and no planted id survives (§4.2).
        if let Some(old) = ctx.session.as_deref().filter(|t| secret::is_token(t)) {
            c.execute("DELETE FROM sessions WHERE session_hash = ?1", [secret::token_hash(old)])?;
        }
        let known_browser = match ctx.browser.as_deref().filter(|t| secret::is_token(t)) {
            Some(b) => c
                .query_row("SELECT count(*) FROM browsers WHERE browser_hash = ?1", [secret::token_hash(b)], |r| {
                    r.get::<_, i64>(0)
                })?
                > 0,
            None => false,
        };
        let browser_token = match (known_browser, ctx.browser.clone()) {
            (true, Some(b)) => b,
            _ => {
                let b = secret::token();
                c.execute("INSERT INTO browsers VALUES (?1, ?2)", params![secret::token_hash(&b), now])?;
                b
            }
        };
        let bh = secret::token_hash(&browser_token);
        let have: bool = c.query_row(
            "SELECT count(*) FROM partitions WHERE browser_hash = ?1 AND profile_id = ?2",
            params![bh, pid],
            |r| r.get::<_, i64>(0),
        )? > 0;
        if !have {
            c.execute("INSERT INTO partitions VALUES (?1, ?2, ?3)", params![bh, pid, secret::short_id()])?;
        }
        let token = secret::token();
        let (idle, abs) = policy::session_limits(ctx.kiosk, secure);
        c.execute(
            "INSERT INTO sessions VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, ?8, ?9)",
            params![
                secret::token_hash(&token),
                pid,
                bh,
                secure as i64,
                ctx.kiosk as i64,
                secret::token(),
                now,
                idle,
                now + abs
            ],
        )?;
        let session = self
            .live_session(&c, &secret::token_hash(&token), false)?
            .ok_or_else(|| Error::Internal("new session not found".into()))?;
        Ok(SignedIn { session_token: token, browser_token, device_token, session })
    }

    // ------------------------------------------------------------ sign-out

    /// Sign out of this browser; with `forget_device`, also forget the
    /// remembered device the browser presented.
    pub fn sign_out(&self, token: &str, forget_device: Option<&str>) -> Result<()> {
        let s = self.session(token)?.ok_or(Error::NotSignedIn)?;
        let c = self.db();
        c.execute("DELETE FROM sessions WHERE session_hash = ?1", [secret::token_hash(token)])?;
        if let Some(d) = forget_device.filter(|d| secret::is_token(d)) {
            c.execute(
                "DELETE FROM devices WHERE credential_hash = ?1 AND profile_id = ?2",
                params![secret::token_hash(d), s.profile_id],
            )?;
        }
        Ok(())
    }

    /// Sign out everywhere: every session of this person ends.
    pub fn sign_out_everywhere(&self, token: &str) -> Result<()> {
        let s = self.session(token)?.ok_or(Error::NotSignedIn)?;
        if s.guest {
            return Err(Error::GuestNotAllowed);
        }
        self.db().execute("DELETE FROM sessions WHERE profile_id = ?1", [&s.profile_id])?;
        Ok(())
    }

    // ------------------------------------------------- managing other people

    /// A secure session over HTTPS, or the reason not (privilege boundary
    /// §4.1; card issue, device removal and profile changes are secure only).
    fn secure_session(&self, ctx: &Ctx, token: &str) -> Result<SessionView> {
        let s = self.session(token)?.ok_or(Error::NotSignedIn)?;
        if !(ctx.https && s.secure) {
            return Err(Error::SecureRequired);
        }
        Ok(s)
    }

    fn profile_row(&self, pid: &str) -> Result<(Kind, Option<String>)> {
        self.db()
            .query_row("SELECT kind, class_or_group FROM profiles WHERE profile_id = ?1", [pid], |r| {
                Ok((Kind::parse(&r.get::<_, String>(0)?), r.get(1)?))
            })
            .optional()?
            .ok_or_else(|| Error::Invalid("no such profile".into()))
    }

    /// `profile.manage` for the class the target person is in (a box-wide
    /// grant covers every class; Guest has no class, so only box-wide).
    /// `class`, when the caller names one (deltd's `/classes/{id}/...`
    /// paths), must be the class the person is actually in.
    fn may_manage(&self, s: &SessionView, target: &str, in_class: Option<&str>) -> Result<(Kind, Option<String>)> {
        let (kind, class) = self.profile_row(target)?;
        if in_class.is_some() && in_class != class.as_deref() {
            return Err(Error::Invalid("that person is not in that class".into()));
        }
        if !s.holds("profile.manage", class.as_deref()) || (class.is_none() && !s.holds("profile.manage", None)) {
            return Err(Error::PermissionDenied);
        }
        Ok((kind, class))
    }

    /// Issue a new sign-in card for a passwordless person; the old one stops
    /// working at once.
    pub fn issue_card(&self, ctx: &Ctx, token: &str, profile_id: &str, class: Option<&str>) -> Result<Card> {
        let s = self.secure_session(ctx, token)?;
        let (kind, _) = self.may_manage(&s, profile_id, class)?;
        if kind == Kind::Passworded {
            return Err(Error::Invalid("a sign-in card is only for a person without a password".into()));
        }
        let code = secret::card_code();
        let now = self.now();
        let expires = now + policy::CARD_VALID;
        self.db().execute(
            "INSERT INTO cards VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(profile_id) DO UPDATE SET code_mac = excluded.code_mac, issued_at = excluded.issued_at,
                 expires_at = excluded.expires_at, issued_by = excluded.issued_by",
            params![profile_id, secret::card_mac(&self.card_key, &code), now, expires, s.profile_id],
        )?;
        Ok(Card {
            profile_id: profile_id.into(),
            code: secret::display_card_code(&code),
            qr_text: format!("{}/#card={}", self.webos_origin_http, code),
            expires_at: expires,
        })
    }

    pub fn list_devices(&self, ctx: &Ctx, token: &str, profile_id: &str, class: Option<&str>) -> Result<Vec<Device>> {
        let s = self.secure_session(ctx, token)?;
        self.may_manage(&s, profile_id, class)?;
        let c = self.db();
        let mut st = c.prepare(
            "SELECT device_id, created_at, last_used, expires_at FROM devices WHERE profile_id = ?1 ORDER BY created_at",
        )?;
        let v = st
            .query_map([profile_id], |r| {
                Ok(Device { device_id: r.get(0)?, created_at: r.get(1)?, last_used: r.get(2)?, expires_at: r.get(3)? })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(v)
    }

    /// Remove a remembered device: it can start no new session, and every
    /// session it started on its browser ends at once.
    pub fn remove_device(
        &self,
        ctx: &Ctx,
        token: &str,
        profile_id: &str,
        class: Option<&str>,
        device_id: &str,
    ) -> Result<()> {
        let s = self.secure_session(ctx, token)?;
        self.may_manage(&s, profile_id, class)?;
        let n = self
            .db()
            .execute("DELETE FROM devices WHERE device_id = ?1 AND profile_id = ?2", params![device_id, profile_id])?;
        if n == 0 {
            return Err(Error::Invalid("no such device".into()));
        }
        // The device's sessions are this person's plain sessions; a lost
        // phone must stop working now, not when its session runs out.
        self.db().execute("DELETE FROM sessions WHERE profile_id = ?1 AND secure = 0", [profile_id])?;
        Ok(())
    }

    /// Create a profile. A teacher (`profile.manage` for a class) may add a
    /// passwordless student to that class; anything else needs
    /// `admin.console` (docs/identityd.md §5).
    pub fn create_profile(&self, ctx: &Ctx, token: &str, p: &NewProfile) -> Result<String> {
        let s = self.secure_session(ctx, token)?;
        let student_only = p.kind == Kind::Passwordless
            && p.roles.iter().all(|g| g.role == "student" && g.scope.is_none())
            && p.class_or_group.is_some();
        let allowed = s.holds("admin.console", None)
            || (student_only && s.holds("profile.manage", p.class_or_group.as_deref()));
        if !allowed {
            return Err(Error::PermissionDenied);
        }
        self.insert_profile(p)
    }

    /// The profile insert itself, shared with first-boot provisioning.
    pub fn insert_profile(&self, p: &NewProfile) -> Result<String> {
        valid_text(&p.display_name, "display_name", 100)?;
        if let Some(cl) = &p.class_or_group {
            valid_text(cl, "class_or_group", 64)?;
        }
        let hash = match p.kind {
            Kind::Passworded => {
                let n = p.sign_in_name.as_deref().ok_or_else(|| Error::Invalid("sign_in_name is required".into()))?;
                valid_sign_in_name(n)?;
                let pw = p.password.as_deref().ok_or_else(|| Error::Invalid("password is required".into()))?;
                valid_password(pw)?;
                Some(secret::hash_password(pw))
            }
            _ => {
                if p.sign_in_name.is_some() || p.password.is_some() {
                    return Err(Error::Invalid("a person without a password has no sign_in_name or password".into()));
                }
                None
            }
        };
        let id = new_profile_id();
        let mut c = self.db();
        let tx = c.transaction()?;
        for g in &p.roles {
            let exists: bool =
                tx.query_row("SELECT count(*) FROM roles WHERE name = ?1", [&g.role], |r| r.get::<_, i64>(0))? > 0;
            if !exists {
                return Err(Error::Invalid(format!("no role {:?}", g.role)));
            }
        }
        let r = tx.execute(
            "INSERT INTO profiles VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![id, p.display_name, p.kind.as_str(), p.sign_in_name, hash, p.class_or_group, self.now()],
        );
        if let Err(rusqlite::Error::SqliteFailure(f, _)) = &r {
            if f.code == rusqlite::ErrorCode::ConstraintViolation {
                return Err(Error::Invalid("that sign_in_name is taken, or Guest already exists".into()));
            }
        }
        r?;
        if let Some(cl) = &p.class_or_group {
            note_class(&tx, cl, self.now())?;
        }
        if p.kind == Kind::Guest {
            tx.execute("INSERT OR REPLACE INTO meta VALUES ('guest_access', '1')", [])?;
        }
        for g in &p.roles {
            tx.execute(
                "INSERT OR IGNORE INTO profile_roles VALUES (?1, ?2, ?3)",
                params![id, g.role, g.scope.clone().unwrap_or_default()],
            )?;
            if let Some(sc) = &g.scope {
                note_class(&tx, sc, self.now())?;
            }
        }
        tx.commit()?;
        Ok(id)
    }

    /// The people in a class, for the teacher who manages it.
    pub fn list_members(&self, ctx: &Ctx, token: &str, class: &str) -> Result<Vec<Member>> {
        let s = self.secure_session(ctx, token)?;
        if !s.holds("profile.manage", Some(class)) {
            return Err(Error::PermissionDenied);
        }
        self.members(Some(class))
    }

    /// Everyone on the box but the guest, for an admin (deltd API §6.1
    /// `GET /profiles`, added 2026-11-29 for Box settings' People).
    pub fn list_profiles(&self, ctx: &Ctx, token: &str) -> Result<Vec<Member>> {
        let s = self.secure_session(ctx, token)?;
        if !s.holds("admin.console", None) {
            return Err(Error::PermissionDenied);
        }
        self.members(None)
    }

    // ------------------------------------------------- "Allow Guest access"
    // Track F §22: one shared Guest, off by default, admin-toggled.

    /// Whether Guest access is allowed now.
    pub fn guest_access(&self, ctx: &Ctx, token: &str) -> Result<bool> {
        self.admin_session(ctx, token)?;
        guest_access_on(&self.db())
    }

    /// A new card for the one Guest, for walk-in visitors' own phones
    /// (docs/identityd.md §5 "A card for Guest"): only while Guest access is
    /// on, by someone holding `profile.manage` box-wide. A new card replaces
    /// the last one at once.
    pub fn issue_guest_card(&self, ctx: &Ctx, token: &str) -> Result<Card> {
        let guest: Option<String> = {
            let c = self.db();
            if !guest_access_on(&c)? {
                return Err(Error::Invalid("Guest access is off; allow it first".into()));
            }
            c.query_row("SELECT profile_id FROM profiles WHERE kind = 'guest'", [], |r| r.get(0)).optional()?
        };
        let g = guest.ok_or_else(|| Error::Invalid("Guest access is off; allow it first".into()))?;
        self.issue_card(ctx, token, &g, None)
    }

    /// Allow or stop Guest access. Allowing makes the one Guest profile if
    /// there is none (role `guest`, box-wide). Stopping ends every Guest
    /// session and takes back Guest's card and remembered devices at once;
    /// the profile row stays, since nothing about Guest is kept in it.
    pub fn set_guest_access(&self, ctx: &Ctx, token: &str, allow: bool) -> Result<bool> {
        self.admin_session(ctx, token)?;
        let mut c = self.db();
        let tx = c.transaction()?;
        let guest: Option<String> =
            tx.query_row("SELECT profile_id FROM profiles WHERE kind = 'guest'", [], |r| r.get(0)).optional()?;
        if allow && guest.is_none() {
            let id = new_profile_id();
            tx.execute(
                "INSERT INTO profiles VALUES (?1, 'Guest', 'guest', NULL, NULL, NULL, ?2)",
                params![id, self.now()],
            )?;
            tx.execute("INSERT INTO profile_roles VALUES (?1, 'guest', '')", [&id])?;
        }
        if !allow {
            if let Some(g) = &guest {
                for table in ["sessions", "devices", "cards"] {
                    tx.execute(&format!("DELETE FROM {table} WHERE profile_id = ?1"), [g])?;
                }
            }
        }
        tx.execute("INSERT OR REPLACE INTO meta VALUES ('guest_access', ?1)", [if allow { "1" } else { "0" }])?;
        tx.commit()?;
        Ok(allow)
    }

    // ------------------------------------------------- sign-in and security
    // Box settings' "Sign-in and security" (base-addons-admin §8): the secure
    // sessions open now, and ending one.

    /// Every live secure session (teachers' and admins' over HTTPS), newest
    /// activity first, with the lengths sessions run to and how many
    /// password admins the box has. A session is named by `session_id`, the
    /// first 32 hex digits of its stored hash: it identifies the row and
    /// signs nobody in.
    pub fn list_secure_sessions(&self, ctx: &Ctx, token: &str) -> Result<SecureSessions> {
        let me = secret::token_hash(token);
        let asker = self.admin_session(ctx, token)?.profile_id;
        let c = self.db();
        let now = self.now();
        let mut st = c.prepare(
            "SELECT s.session_hash, s.profile_id, p.display_name, s.kiosk, s.created_at, s.last_active,
                    min(s.expires_at, s.last_active + s.idle_limit)
             FROM sessions s JOIN profiles p USING (profile_id)
             WHERE s.secure = 1 AND s.expires_at > ?1 AND s.last_active + s.idle_limit > ?1
             ORDER BY s.last_active DESC, p.display_name",
        )?;
        let sessions = st
            .query_map([now], |r| {
                let hash: String = r.get(0)?;
                Ok(OpenSession {
                    session_id: hash[..SESSION_ID_LEN].to_string(),
                    this_session: hash == me,
                    profile_id: r.get(1)?,
                    display_name: r.get(2)?,
                    kiosk: r.get::<_, i64>(3)? != 0,
                    started_at: r.get(4)?,
                    last_active: r.get(5)?,
                    ends_at: r.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        let setup_password = c
            .query_row("SELECT 1 FROM meta WHERE key = ?1", [setup_password_key(&asker)], |_| Ok(()))
            .optional()?
            .is_some();
        Ok(SecureSessions {
            sessions,
            setup_password,
            password_admins: password_admins(&c)? as usize,
            lengths: SessionLengths::current(),
        })
    }

    /// End one secure session (the person is signed out on that device at
    /// their next request). Not this one: signing out is for that.
    pub fn end_session(&self, ctx: &Ctx, token: &str, session_id: &str) -> Result<()> {
        let me = secret::token_hash(token);
        self.admin_session(ctx, token)?;
        if session_id.len() != SESSION_ID_LEN || !session_id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            return Err(Error::Invalid("not a session id".into()));
        }
        if me.starts_with(session_id) {
            return Err(Error::Invalid("this is your own session; sign out instead".into()));
        }
        let mut c = self.db();
        let tx = c.transaction()?;
        let hash: Option<String> = tx
            .query_row(
                "SELECT session_hash FROM sessions WHERE secure = 1 AND substr(session_hash, 1, ?2) = ?1",
                params![session_id, SESSION_ID_LEN as i64],
                |r| r.get(0),
            )
            .optional()?;
        let Some(hash) = hash else { return Err(Error::Invalid("no such session open now".into())) };
        tx.execute("DELETE FROM tickets WHERE session_hash = ?1", [&hash])?;
        tx.execute("DELETE FROM sessions WHERE session_hash = ?1", [&hash])?;
        tx.commit()?;
        Ok(())
    }

    // ------------------------------------------------------ the role editor
    // Contract §4.2: roles are data an admin composes; privilege boundary
    // §174: role editing is `admin.console`, secure only.

    /// A change `deltd` makes itself, with no shelld behind it (pairing
    /// another box, `docs/fleet.md`): a secure session holding `permission`
    /// box-wide, and the person's password asked again (privilege boundary
    /// §6). The first try may carry no password: it is answered
    /// `ConfirmationRequired` without counting as a wrong one. Their id.
    pub fn confirm_action(&self, ctx: &Ctx, token: &str, permission: &str, password: Option<&str>) -> Result<String> {
        let s = self.secure_session(ctx, token)?;
        if !s.holds(permission, None) {
            return Err(Error::PermissionDenied);
        }
        let password = password.filter(|p| !p.is_empty()).ok_or(Error::ConfirmationRequired)?;
        self.check_password(ctx, &s.profile_id, password)?;
        Ok(s.profile_id)
    }

    fn admin_session(&self, ctx: &Ctx, token: &str) -> Result<SessionView> {
        let s = self.secure_session(ctx, token)?;
        if !s.holds("admin.console", None) {
            return Err(Error::PermissionDenied);
        }
        Ok(s)
    }

    /// The permissions roles can be made from: base DeltOS's, and any
    /// already in a bundle (an app's, once apps register theirs).
    pub fn catalogue(&self, ctx: &Ctx, token: &str) -> Result<Vec<String>> {
        self.admin_session(ctx, token)?;
        let c = self.db();
        let mut all: BTreeSet<String> = BASE_PERMISSIONS.iter().map(|p| p.to_string()).collect();
        let mut st = c.prepare("SELECT permission FROM role_permissions UNION SELECT permission FROM app_permissions")?;
        for p in st.query_map([], |r| r.get::<_, String>(0))? {
            all.insert(p?);
        }
        Ok(all.into_iter().collect())
    }

    /// Set the permissions installed add-ons define, all at once (called by
    /// `deltos-shelld` after every add-on change and when it starts, so it
    /// is the same however often it is called). A permission new to the box
    /// is put in the built-in bundles its add-on names (contract §4.2
    /// `seed_bundles`), once: an admin's later change to a bundle stays. A
    /// permission no add-on defines any more leaves every bundle.
    pub fn set_app_permissions(&self, perms: &[AppPermission]) -> Result<()> {
        let mut seen = BTreeSet::new();
        for p in perms {
            let ok = (3..=64).contains(&p.permission.len())
                && p.permission.contains('.')
                && p.permission.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._".contains(&b));
            if !ok || BASE_PERMISSIONS.contains(&p.permission.as_str()) {
                return Err(Error::Invalid(format!("{:?} cannot be an add-on's permission", p.permission)));
            }
            if !seen.insert(p.permission.clone()) {
                return Err(Error::Invalid(format!("{} is defined twice", p.permission)));
            }
            valid_text(&p.summary, "summary", 200)?;
        }
        let mut c = self.db();
        let tx = c.transaction()?;
        let before: BTreeSet<String> = {
            let mut st = tx.prepare("SELECT permission FROM app_permissions")?;
            let v = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            v
        };
        for gone in before.difference(&seen) {
            tx.execute("DELETE FROM role_permissions WHERE permission = ?1", [gone])?;
        }
        tx.execute("DELETE FROM app_permissions", [])?;
        for p in perms {
            tx.execute(
                "INSERT INTO app_permissions VALUES (?1, ?2, ?3, ?4)",
                params![p.permission, p.app, p.summary, p.secure_only as i64],
            )?;
            if before.contains(&p.permission) {
                continue;
            }
            for b in &p.seed_bundles {
                // admin holds everything; Guest never a secure-only one
                if b == "admin" || (b == "guest" && p.secure_only) {
                    continue;
                }
                tx.execute(
                    "INSERT OR IGNORE INTO role_permissions SELECT name, ?2 FROM roles WHERE name = ?1 AND built_in = 1",
                    params![b, p.permission],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn list_roles(&self, ctx: &Ctx, token: &str) -> Result<Vec<RoleView>> {
        self.admin_session(ctx, token)?;
        let c = self.db();
        let mut st = c.prepare(
            "SELECT r.name, r.built_in, r.all_permissions,
                    (SELECT count(DISTINCT profile_id) FROM profile_roles WHERE role = r.name)
             FROM roles r ORDER BY r.built_in DESC, r.name",
        )?;
        let rows: Vec<(String, bool, bool, i64)> =
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<rusqlite::Result<_>>()?;
        let mut out = Vec::new();
        for (name, built_in, all, holders) in rows {
            let mut ps = c.prepare("SELECT permission FROM role_permissions WHERE role = ?1 ORDER BY permission")?;
            let permissions = ps.query_map([&name], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            out.push(RoleView { name, built_in, all_permissions: all, permissions, holders: holders as usize });
        }
        Ok(out)
    }

    /// Make a role, or change what one holds (contract §4.2: any built-in
    /// may be edited). `admin` holds every permission by definition, so it
    /// is not edited; `guest` takes no secure-only permission.
    pub fn put_role(&self, ctx: &Ctx, token: &str, name: &str, permissions: &[String]) -> Result<RoleView> {
        let cat = self.catalogue(ctx, token)?;
        let ok_name = (1..=32).contains(&name.len())
            && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b));
        if !ok_name {
            return Err(Error::Invalid("a role's name is 1–32 of a-z 0-9 . _ -".into()));
        }
        if name == "admin" {
            return Err(Error::Invalid("admin holds every permission and is not changed".into()));
        }
        // Guest is whoever is on the Wi-Fi: never signed in over HTTPS, so a
        // secure-only permission could never be used and is refused, not kept
        if name == "guest" {
            let app_secure = |p: &str| -> bool {
                self.db()
                    .query_row("SELECT secure_only FROM app_permissions WHERE permission = ?1", [p], |r| r.get::<_, bool>(0))
                    .unwrap_or(false)
            };
            if let Some(p) = permissions.iter().find(|p| crate::policy::is_secure_only(p) || app_secure(p)) {
                return Err(Error::Invalid(format!("Guest never has a secure session, so cannot hold {p}")));
            }
        }
        if let Some(p) = permissions.iter().find(|p| !cat.contains(p)) {
            return Err(Error::Invalid(format!("no permission {p:?} on this box")));
        }
        let mut c = self.db();
        let tx = c.transaction()?;
        tx.execute("INSERT OR IGNORE INTO roles(name, built_in, all_permissions) VALUES (?1, 0, 0)", [name])?;
        tx.execute("DELETE FROM role_permissions WHERE role = ?1", [name])?;
        for p in permissions {
            tx.execute("INSERT OR IGNORE INTO role_permissions VALUES (?1, ?2)", params![name, p])?;
        }
        keeps_an_admin(&tx)?;
        tx.commit()?;
        drop(c);
        self.list_roles(ctx, token)?.into_iter().find(|r| r.name == name).ok_or_else(|| Error::Invalid("gone".into()))
    }

    /// Delete a role an admin made, once no one holds it.
    pub fn delete_role(&self, ctx: &Ctx, token: &str, name: &str) -> Result<()> {
        let r = self.list_roles(ctx, token)?.into_iter().find(|r| r.name == name).ok_or_else(|| Error::Invalid(format!("no role {name:?}")))?;
        if r.built_in {
            return Err(Error::Invalid(format!("{name} is built in and cannot be deleted")));
        }
        if r.holders > 0 {
            return Err(Error::Invalid(format!("{} people hold {name}; give them another role first", r.holders)));
        }
        self.db().execute("DELETE FROM roles WHERE name = ?1", [name])?;
        Ok(())
    }

    /// Change a person's name, class or group, or roles. The box always
    /// keeps someone who can sign in with a password and run it.
    pub fn update_profile(&self, ctx: &Ctx, token: &str, pid: &str, ch: &ProfileChange) -> Result<Member> {
        self.admin_session(ctx, token)?;
        if let Some(n) = &ch.display_name {
            valid_text(n, "display_name", 100)?;
        }
        if let Some(Some(cl)) = &ch.class_or_group {
            valid_text(cl, "class_or_group", 64)?;
        }
        let mut c = self.db();
        let tx = c.transaction()?;
        let kind: String = tx
            .query_row("SELECT kind FROM profiles WHERE profile_id = ?1", [pid], |r| r.get(0))
            .optional()?
            .ok_or_else(|| Error::Invalid("no such person".into()))?;
        if kind == "guest" {
            return Err(Error::Invalid("Guest is whoever is on the Wi-Fi and is not changed here".into()));
        }
        if let Some(n) = &ch.display_name {
            tx.execute("UPDATE profiles SET display_name = ?2 WHERE profile_id = ?1", params![pid, n])?;
        }
        if let Some(cl) = &ch.class_or_group {
            tx.execute("UPDATE profiles SET class_or_group = ?2 WHERE profile_id = ?1", params![pid, cl])?;
            if let Some(cl) = cl {
                note_class(&tx, cl, self.now())?;
            }
        }
        if let Some(roles) = &ch.roles {
            for g in roles {
                let exists: i64 = tx.query_row("SELECT count(*) FROM roles WHERE name = ?1", [&g.role], |r| r.get(0))?;
                if exists == 0 || g.role == "guest" {
                    return Err(Error::Invalid(format!("no role {:?} to give", g.role)));
                }
                if let Some(sc) = &g.scope {
                    valid_text(sc, "scope", 64)?;
                }
            }
            tx.execute("DELETE FROM profile_roles WHERE profile_id = ?1", [pid])?;
            for g in roles {
                tx.execute("INSERT OR IGNORE INTO profile_roles VALUES (?1, ?2, ?3)", params![pid, g.role, g.scope.clone().unwrap_or_default()])?;
                if let Some(sc) = &g.scope {
                    note_class(&tx, sc, self.now())?;
                }
            }
        }
        keeps_an_admin(&tx)?;
        tx.commit()?;
        drop(c);
        self.members(None)?.into_iter().find(|m| m.profile_id == pid).ok_or_else(|| Error::Invalid("no such person".into()))
    }

    /// Remove a person and everything the register holds about them
    /// (sessions, devices, card, partitions, progress). Irreversible, so
    /// the admin's password is asked again (contract §4.4); never oneself,
    /// never Guest, never the last admin.
    pub fn remove_profile(&self, ctx: &Ctx, token: &str, pid: &str, password: Option<&str>) -> Result<()> {
        let s = self.admin_session(ctx, token)?;
        if pid == s.profile_id {
            return Err(Error::Invalid("you cannot remove yourself".into()));
        }
        // asked first, without counting as a wrong password
        let password = password.filter(|p| !p.is_empty()).ok_or(Error::ConfirmationRequired)?;
        self.check_password(ctx, &s.profile_id, password)?;
        let mut c = self.db();
        let tx = c.transaction()?;
        let kind: String = tx
            .query_row("SELECT kind FROM profiles WHERE profile_id = ?1", [pid], |r| r.get(0))
            .optional()?
            .ok_or_else(|| Error::Invalid("no such person".into()))?;
        if kind == "guest" {
            return Err(Error::Invalid("Guest cannot be removed".into()));
        }
        tx.execute("DELETE FROM profiles WHERE profile_id = ?1", [pid])?;
        keeps_an_admin(&tx)?;
        tx.commit()?;
        Ok(())
    }

    // ------------------------------------------------- classes as records
    // Box settings' Classes (docs/identityd.md §5.5): the box's classes,
    // each with who is in it and who teaches it.

    /// Every class on the box, by name.
    pub fn list_classes(&self, ctx: &Ctx, token: &str) -> Result<Vec<ClassView>> {
        self.admin_session(ctx, token)?;
        let c = self.db();
        let mut st = c.prepare(
            "SELECT k.name, k.created_at,
                    (SELECT count(*) FROM profiles WHERE class_or_group = k.name)
             FROM classes k ORDER BY k.name",
        )?;
        let rows: Vec<(String, i64, i64)> =
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
        let mut out = Vec::new();
        for (name, created_at, members) in rows {
            let mut t = c.prepare(
                "SELECT DISTINCT p.profile_id, p.display_name FROM profile_roles g JOIN profiles p USING (profile_id)
                 WHERE g.scope = ?1 ORDER BY p.display_name",
            )?;
            let staff = t
                .query_map([&name], |r| Ok(ClassStaff { profile_id: r.get(0)?, display_name: r.get(1)? }))?
                .collect::<rusqlite::Result<_>>()?;
            out.push(ClassView { name, created_at, members: members as usize, staff });
        }
        Ok(out)
    }

    /// Add a class with no one in it yet.
    pub fn create_class(&self, ctx: &Ctx, token: &str, name: &str) -> Result<ClassView> {
        self.admin_session(ctx, token)?;
        valid_class_name(name)?;
        let n = self.db().execute("INSERT OR IGNORE INTO classes VALUES (?1, ?2)", params![name, self.now()])?;
        if n == 0 {
            return Err(Error::Invalid(format!("there is already a class called {name:?}")));
        }
        self.class_view(ctx, token, name)
    }

    /// Rename a class: its people and every grant at its scope move with it.
    pub fn rename_class(&self, ctx: &Ctx, token: &str, from: &str, to: &str) -> Result<ClassView> {
        self.admin_session(ctx, token)?;
        valid_class_name(to)?;
        let mut c = self.db();
        let tx = c.transaction()?;
        if !class_exists(&tx, from)? {
            return Err(Error::Invalid(format!("no class {from:?}")));
        }
        if from != to && class_exists(&tx, to)? {
            return Err(Error::Invalid(format!("there is already a class called {to:?}")));
        }
        tx.execute("UPDATE classes SET name = ?2 WHERE name = ?1", params![from, to])?;
        tx.execute("UPDATE profiles SET class_or_group = ?2 WHERE class_or_group = ?1", params![from, to])?;
        tx.execute("UPDATE profile_roles SET scope = ?2 WHERE scope = ?1", params![from, to])?;
        tx.commit()?;
        drop(c);
        self.class_view(ctx, token, to)
    }

    /// Remove a class no one is in and no one holds a role for.
    pub fn delete_class(&self, ctx: &Ctx, token: &str, name: &str) -> Result<()> {
        let k = self.class_view(ctx, token, name)?;
        if k.members > 0 || !k.staff.is_empty() {
            return Err(Error::Invalid(format!(
                "{name} still has {} people in it and {} with a role for it; move them first",
                k.members,
                k.staff.len()
            )));
        }
        self.db().execute("DELETE FROM classes WHERE name = ?1", [name])?;
        Ok(())
    }

    fn class_view(&self, ctx: &Ctx, token: &str, name: &str) -> Result<ClassView> {
        self.list_classes(ctx, token)?
            .into_iter()
            .find(|k| k.name == name)
            .ok_or_else(|| Error::Invalid(format!("no class {name:?}")))
    }

    fn members(&self, class: Option<&str>) -> Result<Vec<Member>> {
        let c = self.db();
        let now = self.now();
        let mut st = c.prepare(
            "SELECT p.profile_id, p.display_name, p.kind, p.sign_in_name,
                    (SELECT expires_at FROM cards WHERE profile_id = p.profile_id AND expires_at > ?2),
                    (SELECT count(*) FROM devices WHERE profile_id = p.profile_id),
                    p.class_or_group
             FROM profiles p
             WHERE (?1 IS NULL AND p.kind <> 'guest') OR p.class_or_group = ?1
             ORDER BY p.display_name",
        )?;
        type Row = (String, String, String, Option<String>, Option<i64>, i64, Option<String>);
        let rows: Vec<Row> = st
            .query_map(params![class, now], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut out = Vec::new();
        for (pid, name, kind, sin, card, devices, group) in rows {
            out.push(Member {
                roles: grants(&c, &pid)?,
                profile_id: pid,
                display_name: name,
                kind: Kind::parse(&kind),
                sign_in_name: sin,
                card_expires_at: card,
                devices: devices as usize,
                class_or_group: group,
            });
        }
        Ok(out)
    }

    /// Change one's own password. Every session of the person ends,
    /// this one included (privilege boundary §4.2).
    pub fn change_password(&self, ctx: &Ctx, token: &str, current: &str, new: &str) -> Result<()> {
        let s = self.secure_session(ctx, token)?;
        valid_password(new)?;
        self.check_password(ctx, &s.profile_id, current)?;
        self.set_password_hash(&s.profile_id, new)?;
        // no longer the password the provisioning printed (Box settings'
        // "Finish setting up"); a reset by another admin does not count
        self.db().execute("DELETE FROM meta WHERE key = ?1", [setup_password_key(&s.profile_id)])?;
        Ok(())
    }

    /// An admin sets another person's password (a reset).
    pub fn set_password(&self, ctx: &Ctx, token: &str, profile_id: &str, new: &str) -> Result<()> {
        let s = self.secure_session(ctx, token)?;
        if !s.holds("admin.console", None) {
            return Err(Error::PermissionDenied);
        }
        if self.profile_row(profile_id)?.0 != Kind::Passworded {
            return Err(Error::Invalid("that person signs in without a password".into()));
        }
        valid_password(new)?;
        self.set_password_hash(profile_id, new)
    }

    fn set_password_hash(&self, pid: &str, new: &str) -> Result<()> {
        let h = secret::hash_password(new);
        let c = self.db();
        c.execute("UPDATE profiles SET password_hash = ?1 WHERE profile_id = ?2", params![h, pid])?;
        c.execute("DELETE FROM sessions WHERE profile_id = ?1", [pid])?;
        Ok(())
    }

    fn check_password(&self, ctx: &Ctx, pid: &str, password: &str) -> Result<()> {
        let keys = [format!("peer:{}", ctx.peer), format!("profile:{pid}")];
        self.rate_check(&keys)?;
        let hash: Option<String> = self
            .db()
            .query_row("SELECT password_hash FROM profiles WHERE profile_id = ?1", [pid], |r| r.get(0))
            .optional()?
            .flatten();
        // a passwordless identity can never re-confirm (privilege boundary §6)
        let ok = match &hash {
            Some(h) => secret::verify_password(password, h),
            None => false,
        };
        if !ok {
            self.rate_fail(&keys);
            return Err(Error::ConfirmationRequired);
        }
        Ok(())
    }

    // ------------------------------------------------------ re-confirmation

    /// Check the password again and issue a single-use ticket bound to this
    /// session, this action and these exact arguments (privilege boundary §6).
    pub fn issue_ticket(&self, ctx: &Ctx, token: &str, password: &str, action: &str, args_digest: &str) -> Result<String> {
        let s = self.secure_session(ctx, token)?;
        valid_text(action, "action", 64)?;
        if args_digest.len() != 64 || !args_digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::Invalid("args_digest must be a SHA-256 in hex".into()));
        }
        self.check_password(ctx, &s.profile_id, password)?;
        let t = secret::token();
        let now = self.now();
        let c = self.db();
        c.execute("DELETE FROM tickets WHERE expires_at <= ?1", [now])?;
        c.execute(
            "INSERT INTO tickets VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                secret::token_hash(&t),
                secret::token_hash(token),
                action,
                args_digest.to_ascii_lowercase(),
                now + policy::TICKET_VALID
            ],
        )?;
        Ok(t)
    }

    /// Redeem a ticket (`deltos-shelld` only): `Ok` once, for exactly the
    /// session, action and arguments it was issued for, within its minute.
    pub fn redeem_ticket(&self, token: &str, ticket: &str, action: &str, args_digest: &str) -> Result<()> {
        if !secret::is_token(ticket) || !secret::is_token(token) {
            return Err(Error::ConfirmationRequired);
        }
        let now = self.now();
        let c = self.db();
        // deleted whether it matches or not: a ticket is tried once
        let row: Option<(String, String, String, i64)> = c
            .query_row(
                "DELETE FROM tickets WHERE ticket_hash = ?1 RETURNING session_hash, action, args_digest, expires_at",
                [secret::token_hash(ticket)],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        match row {
            Some((sh, a, d, exp))
                if sh == secret::token_hash(token)
                    && a == action
                    && d.eq_ignore_ascii_case(args_digest)
                    && now < exp
                    && self.live_session(&c, &sh, false)?.is_some() =>
            {
                Ok(())
            }
            _ => Err(Error::ConfirmationRequired),
        }
    }

    // ------------------------------------------------------- first boot

    /// Whether any profile holds the `admin` role.
    pub fn has_admin(&self) -> Result<bool> {
        Ok(self.db().query_row("SELECT count(*) FROM profile_roles WHERE role = 'admin'", [], |r| r.get::<_, i64>(0))?
            > 0)
    }

    /// Track F §2's first admin: only while no admin exists. Returns the
    /// profile id and the generated password, shown once and never stored.
    pub fn provision_first_admin(&self, display_name: &str, sign_in_name: &str) -> Result<(String, String)> {
        if self.has_admin()? {
            return Err(Error::Invalid("this box already has an admin; provisioning works only once".into()));
        }
        let pw = secret::generated_password();
        let id = self.insert_profile(&NewProfile {
            display_name: display_name.into(),
            kind: Kind::Passworded,
            sign_in_name: Some(sign_in_name.into()),
            password: Some(pw.clone()),
            class_or_group: None,
            roles: vec![Grant { role: "admin".into(), scope: None }],
        })?;
        self.db().execute("INSERT OR REPLACE INTO meta VALUES (?1, '1')", [setup_password_key(&id)])?;
        Ok((id, pw))
    }

    /// Housekeeping: drop expired sessions, devices, cards and tickets.
    pub fn sweep(&self) -> Result<usize> {
        let now = self.now();
        let c = self.db();
        let mut n = c.execute(
            "DELETE FROM sessions WHERE expires_at <= ?1 OR last_active + idle_limit <= ?1",
            [now],
        )?;
        n += c.execute(
            "DELETE FROM devices WHERE expires_at <= ?1 OR last_used <= ?2",
            params![now, now - policy::DEVICE_UNUSED],
        )?;
        n += c.execute("DELETE FROM cards WHERE expires_at <= ?1", [now])?;
        n += c.execute("DELETE FROM tickets WHERE expires_at <= ?1", [now])?;
        Ok(n)
    }
}

fn guest_access_on(c: &Connection) -> Result<bool> {
    let v: Option<String> = c.query_row("SELECT value FROM meta WHERE key = 'guest_access'", [], |r| r.get(0)).optional()?;
    Ok(v.as_deref() == Some("1"))
}

/// Anyone but Guest; Guest only while Guest access is allowed.
fn guest_may_sign_in(c: &Connection, pid: &str) -> Result<bool> {
    let kind: Option<String> = c.query_row("SELECT kind FROM profiles WHERE profile_id = ?1", [pid], |r| r.get(0)).optional()?;
    Ok(kind.as_deref() != Some("guest") || guest_access_on(c)?)
}

/// At least one person who signs in with a password holds a box-wide role
/// with every permission, or `admin.console`: otherwise no one could run
/// the box again.
fn keeps_an_admin(c: &Connection) -> Result<()> {
    if password_admins(c)? == 0 {
        return Err(Error::Invalid("the box must keep at least one admin who signs in with a password".into()));
    }
    Ok(())
}

/// The meta key marking a person still on the password provisioning printed.
fn setup_password_key(pid: &str) -> String {
    format!("setup_password:{pid}")
}

/// How many people sign in with a password and hold `admin.console` box-wide.
fn password_admins(c: &Connection) -> Result<i64> {
    Ok(c.query_row(
        "SELECT count(DISTINCT p.profile_id) FROM profiles p
         JOIN profile_roles pr ON pr.profile_id = p.profile_id AND pr.scope = ''
         JOIN roles r ON r.name = pr.role
         WHERE p.kind = 'passworded'
           AND (r.all_permissions = 1 OR EXISTS (SELECT 1 FROM role_permissions rp WHERE rp.role = r.name AND rp.permission = 'admin.console'))",
        [],
        |r| r.get(0),
    )?)
}

fn grants(c: &Connection, pid: &str) -> Result<Vec<Grant>> {
    let mut st = c.prepare("SELECT role, scope FROM profile_roles WHERE profile_id = ?1 ORDER BY role, scope")?;
    let v = st
        .query_map([pid], |r| {
            let s: String = r.get(1)?;
            Ok(Grant { role: r.get(0)?, scope: (!s.is_empty()).then_some(s) })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(v)
}

/// Effective permissions: the union of the person's grants, each at its
/// grant's scope, looked up live (privilege boundary §4.2).
fn effective(c: &Connection, pid: &str) -> Result<(bool, Vec<Held>)> {
    let mut all = false;
    let mut set: BTreeSet<Held> = BTreeSet::new();
    let mut st = c.prepare(
        "SELECT r.all_permissions, rp.permission, pr.scope FROM profile_roles pr
         JOIN roles r ON r.name = pr.role LEFT JOIN role_permissions rp ON rp.role = pr.role
         WHERE pr.profile_id = ?1",
    )?;
    let rows = st.query_map([pid], |r| Ok((r.get::<_, i64>(0)? != 0, r.get::<_, Option<String>>(1)?, r.get::<_, String>(2)?)))?;
    for row in rows {
        let (a, perm, scope) = row?;
        all |= a;
        if let Some(p) = perm {
            set.insert(Held { permission: p, scope: (!scope.is_empty()).then_some(scope) });
        }
    }
    // a box-wide grant makes the scoped copies of the same permission redundant
    let wide: BTreeMap<String, ()> =
        set.iter().filter(|h| h.scope.is_none()).map(|h| (h.permission.clone(), ())).collect();
    let v = set.into_iter().filter(|h| h.scope.is_none() || !wide.contains_key(&h.permission)).collect();
    Ok((all, v))
}

/// What a person may do, with no session: for an app key `deltd` checks on
/// every request (`docs/books.md` §9). Never secure: a key is not a session
/// made over HTTPS, so secure-only permissions are left out here.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Access {
    pub profile_id: String,
    pub display_name: String,
    pub guest: bool,
    pub class_or_group: Option<String>,
    pub all_permissions: bool,
    pub permissions: Vec<Held>,
}

impl Register {
    /// The person's live permissions, or `None` when there is no such
    /// person any more. Guest has no app keys, so Guest answers `None`.
    pub fn access(&self, profile_id: &str) -> Result<Option<Access>> {
        let c = self.db();
        let row: Option<(String, String, Option<String>)> = c
            .query_row(
                "SELECT display_name, kind, class_or_group FROM profiles WHERE profile_id = ?1",
                [profile_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((name, kind, class_or_group)) = row else { return Ok(None) };
        if Kind::parse(&kind) == Kind::Guest {
            return Ok(None);
        }
        let (all, perms) = effective(&c, profile_id)?;
        Ok(Some(Access {
            profile_id: profile_id.to_string(),
            display_name: name,
            guest: false,
            class_or_group,
            all_permissions: all,
            permissions: perms.into_iter().filter(|h| !policy::is_secure_only(&h.permission)).collect(),
        }))
    }
}

impl Register {
    /// Everyone but Guest, as [`access`](Register::access) gives each one:
    /// what `deltd` hands an add-on that asked for the box's people
    /// (`docs/messages.md` §2.1, Track H §2's identity bridge). Plain
    /// permissions only; `deltd` passes on only the add-on's own.
    pub fn directory(&self) -> Result<Vec<Access>> {
        let ids: Vec<String> = {
            let c = self.db();
            let mut st = c.prepare("SELECT profile_id FROM profiles WHERE kind <> 'guest' ORDER BY display_name COLLATE NOCASE")?;
            let rows = st.query_map([], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(a) = self.access(&id)? {
                out.push(a);
            }
        }
        Ok(out)
    }
}

fn holds_secure_only(c: &Connection, pid: &str) -> Result<bool> {
    let (all, perms) = effective(c, pid)?;
    Ok(all || perms.iter().any(|h| policy::is_secure_only(&h.permission)))
}

impl Register {
    /// Record one progress event (contract §5.2) for the person whose live
    /// session `by` names. Guest is refused (contract §5.1), as is anyone
    /// not signed in. `timestamp` is the box's clock and `seq` the next for
    /// this person and source, both assigned here. A repeat of an
    /// `(event_source, event_id)` already recorded changes nothing.
    pub fn record_progress(&self, by: &ProgressBy, ev: &NewEvent) -> Result<Recorded> {
        if !EVENT_SOURCES.contains(&ev.event_source.as_str()) {
            return Err(Error::Invalid(format!("event_source must be one of {}", EVENT_SOURCES.join(", "))));
        }
        valid_text(&ev.event_id, "event_id", EVENT_FIELD_MAX_BYTES)?;
        valid_text(&ev.pack_id, "pack_id", EVENT_FIELD_MAX_BYTES)?;
        valid_text(&ev.event_type, "event_type", EVENT_FIELD_MAX_BYTES)?;
        if !ev.payload.is_object() {
            return Err(Error::Invalid("payload must be a JSON object".into()));
        }
        let payload = ev.payload.to_string();
        if payload.len() > PAYLOAD_MAX_BYTES {
            return Err(Error::Invalid(format!("payload is over {PAYLOAD_MAX_BYTES} bytes")));
        }
        let session = match by {
            ProgressBy::Token(t) => self.session(t)?,
            ProgressBy::Partition(p) => self.session_for_partition(p)?,
        }
        .ok_or(Error::NotSignedIn)?;
        if session.guest {
            return Err(Error::GuestNotAllowed);
        }
        let now = self.clock.now_ms();
        let mut c = self.db();
        let tx = c.transaction()?;
        let seq: i64 = tx.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM progress_events WHERE profile_id = ?1 AND event_source = ?2",
            params![session.profile_id, ev.event_source],
            |r| r.get(0),
        )?;
        let n = tx.execute(
            "INSERT OR IGNORE INTO progress_events
                 (event_source, event_id, profile_id, pack_id, event_type, timestamp, seq, payload)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![ev.event_source, ev.event_id, session.profile_id, ev.pack_id, ev.event_type, now, seq, payload],
        )?;
        let out = if n == 1 {
            Recorded { inserted: true, seq }
        } else {
            let seq = tx.query_row(
                "SELECT seq FROM progress_events WHERE event_source = ?1 AND event_id = ?2",
                params![ev.event_source, ev.event_id],
                |r| r.get(0),
            )?;
            Recorded { inserted: false, seq }
        };
        tx.commit()?;
        Ok(out)
    }

    /// One person's events from one source after `after_seq`, in order, at
    /// most `limit`. For the box's own readers (the class progress view,
    /// rollups); not a socket call.
    /// Whether this live session's person holds `permission` at `scope`
    /// (a box-wide grant covers every scope). `false` when not signed in.
    pub fn holds(&self, token: &str, permission: &str, scope: Option<&str>) -> Result<bool> {
        Ok(self.session(token)?.is_some_and(|s| s.holds(permission, scope)))
    }

    /// For each item of a class's assigned list, which members of the class
    /// opened it (`entry_viewed`) and which completed it (`unit_completed`),
    /// for a teacher holding `progress.view` for that class, over a secure
    /// session (contract §4.2, deltd API §6.6). Only the items asked about
    /// are looked at; nothing else a member read is answered, and no note
    /// is here to answer. An item is a page: an event counts for it when its
    /// `pack_id` is the item's pack and its payload's `path` the item's path.
    pub fn class_progress(&self, ctx: &Ctx, token: &str, class: &str, items: &[ProgressItem]) -> Result<ClassProgress> {
        let s = self.secure_session(ctx, token)?;
        if !s.holds("progress.view", Some(class)) {
            return Err(Error::PermissionDenied);
        }
        valid_text(class, "class", 64)?;
        if items.len() > MAX_PROGRESS_ITEMS {
            return Err(Error::Invalid(format!("at most {MAX_PROGRESS_ITEMS} items")));
        }
        let c = self.db();
        let members: Vec<ClassMember> = c
            .prepare(
                "SELECT profile_id, display_name FROM profiles
                 WHERE class_or_group = ?1 AND kind != 'guest' ORDER BY display_name, profile_id",
            )?
            .query_map([class], |r| Ok(ClassMember { profile_id: r.get(0)?, display_name: r.get(1)? }))?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            // the class's own teachers are not reported on
            .filter(|m| {
                effective(&c, &m.profile_id).map_or(true, |(all, held)| {
                    !(all || held.iter().any(|h| h.permission == "progress.view" && (h.scope.is_none() || h.scope.as_deref() == Some(class))))
                })
            })
            .collect();
        let member_ids: BTreeSet<&str> = members.iter().map(|m| m.profile_id.as_str()).collect();
        let mut st = c.prepare(
            "SELECT DISTINCT e.profile_id FROM progress_events e JOIN profiles p USING (profile_id)
             WHERE p.class_or_group = ?1 AND p.kind != 'guest' AND e.event_source = 'wax_pack'
               AND e.pack_id = ?2 AND e.event_type = ?3 AND json_extract(e.payload, '$.path') = ?4
             ORDER BY e.profile_id",
        )?;
        let mut out = Vec::with_capacity(items.len());
        for it in items {
            let mut who = |t: &str| -> rusqlite::Result<Vec<String>> {
                st.query_map(params![class, it.pack_id, t, it.path], |r| r.get(0))?.collect()
            };
            let only_members = |v: Vec<String>| -> Vec<String> { v.into_iter().filter(|p| member_ids.contains(p.as_str())).collect() };
            let opened = only_members(who("entry_viewed")?);
            let completed = only_members(who("unit_completed")?);
            out.push(ItemProgress { pack_id: it.pack_id.clone(), path: it.path.clone(), opened, completed });
        }
        Ok(ClassProgress { members, items: out })
    }

    pub fn progress_events(&self, profile_id: &str, source: &str, after_seq: i64, limit: usize) -> Result<Vec<ProgressEvent>> {
        let c = self.db();
        let mut st = c.prepare(
            "SELECT event_id, profile_id, event_source, pack_id, event_type, timestamp, seq, payload
             FROM progress_events WHERE profile_id = ?1 AND event_source = ?2 AND seq > ?3 ORDER BY seq LIMIT ?4",
        )?;
        let rows = st
            .query_map(params![profile_id, source, after_seq, limit.min(i64::MAX as usize) as i64], |r| {
                Ok(ProgressEvent {
                    event_id: r.get(0)?,
                    profile_id: r.get(1)?,
                    event_source: r.get(2)?,
                    pack_id: r.get(3)?,
                    event_type: r.get(4)?,
                    timestamp: r.get(5)?,
                    seq: r.get(6)?,
                    payload: r.get(7)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }
}

#[cfg(unix)]
fn create_private(path: &Path) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map(|_| ())
        .map_err(|e| Error::Internal(format!("{}: {e}", path.display())))
}

#[cfg(not(unix))]
fn create_private(path: &Path) -> Result<()> {
    std::fs::File::create(path).map(|_| ()).map_err(|e| Error::Internal(format!("{}: {e}", path.display())))
}

fn load_or_make_key(path: &Path) -> Result<Vec<u8>> {
    match std::fs::read(path) {
        Ok(k) if k.len() == 32 => Ok(k),
        Ok(_) => Err(Error::Internal(format!("{} is not a 32-byte key", path.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let k = secret::random_bytes(32);
            create_private(path)?;
            std::fs::write(path, &k).map_err(|e| Error::Internal(format!("{}: {e}", path.display())))?;
            Ok(k)
        }
        Err(e) => Err(Error::Internal(format!("{}: {e}", path.display()))),
    }
}

impl Register {
    /// The health check systemd's watchdog is fed by (Track E §23.5): the
    /// register can be taken and read. A deadlock or a database that never
    /// answers fails it by never returning.
    pub fn health(&self) -> Result<()> {
        let c = self.db.lock().map_err(|_| Error::Internal("the register's lock is poisoned".into()))?;
        c.query_row("SELECT count(*) FROM meta", [], |r| r.get::<_, i64>(0))?;
        Ok(())
    }
}
