//! Other boxes (`docs/fleet.md`): pairing one box with another on the same
//! network, and the one read-only call a paired box may make.
//!
//! * **Pairing** is SPAKE2 over HTTPS, keyed by a six-digit code that the
//!   box being paired (B) shows for ten minutes, five tries, one use. The
//!   code is never sent. Both sides then confirm, under the SPAKE2 key, a
//!   transcript that includes the certificate B served and B's CA, so a
//!   relay with its own certificate fails the confirmation.
//! * **What is kept** (`fleet.sqlite` in `deltd`'s state): per peer its box
//!   id, name, address, the CA it showed (the pairing box pins it: later
//!   calls trust that CA and nothing else), a 32-byte secret derived from
//!   the key, when and by whom, and when it last answered.
//! * **What a peer may ask**: `GET /fleet/status`, signed with the secret
//!   (HMAC-SHA256 over method, path, both box ids, a time and a nonce; more
//!   than 5 minutes off or a nonce seen again is refused), and
//!   `POST /fleet/unpair`, signed the same way, when it unpairs. Nothing
//!   about people, names or activity is ever answered.
//! * Nothing here changes the box's system state, so nothing goes through
//!   `deltos-shelld` (privilege boundary §3: it has no network). The admin
//!   routes need `fleet.manage` over HTTPS, and pairing and unpairing the
//!   person's password again (`identityd` `confirm_action`).

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Method, Response, StatusCode};
use base64::Engine;
use hmac::{Hmac, Mac};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use rusqlite::{params, Connection, OptionalExtension};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::WebPkiSupportedAlgorithms;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use spake2::{Ed25519Group, Identity, Password, Spake2};

use crate::api::{invalid, not_signed_in, session_token, Api, Problem};
use crate::identity::Session;
use crate::signin::{body_json, private_json, write_allowed, ConnInfo};

/// The store's file name in `deltd`'s state directory.
pub const FLEET_DB: &str = "fleet.sqlite";
/// How long a pairing code lives, and how many attempts it allows
/// (`docs/fleet.md` §3.2: chosen for a person walking between two boxes).
pub const CODE_SECONDS: u64 = 600;
pub const CODE_TRIES: u32 = 5;
/// How far a signed request's time may be from this box's clock.
pub const SIGNED_WINDOW_SECONDS: u64 = 300;
/// How long a call to another box may take, connecting included.
const CALL_TIMEOUT: Duration = Duration::from_secs(10);
const PERMISSION: &str = "fleet.manage";
const NAME_MAX: usize = 60;
const SCHEMA: i64 = 1;

type HmacSha256 = Hmac<Sha256>;
const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::URL_SAFE_NO_PAD;

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn random_hex(n: usize) -> String {
    let mut b = vec![0u8; n];
    getrandom::getrandom(&mut b).expect("the system's random source");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn valid_box_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

fn valid_name(s: &str) -> bool {
    let t = s.trim();
    !t.is_empty() && t == s && s.chars().count() <= NAME_MAX && !s.chars().any(char::is_control)
}

/// An address the admin typed: an IP address, with a port or not (443).
/// Names are not taken: the first build pairs by the address Box settings
/// shows (`docs/fleet.md` §3.1).
pub fn parse_address(s: &str) -> Option<SocketAddr> {
    let s = s.trim();
    if let Ok(a) = s.parse::<SocketAddr>() {
        return Some(a);
    }
    let bare = s.strip_prefix('[').and_then(|x| x.strip_suffix(']')).unwrap_or(s);
    bare.parse::<IpAddr>().ok().map(|ip| SocketAddr::new(ip, 443))
}

fn mac(key: &[u8], parts: &[&[u8]]) -> Vec<u8> {
    let mut m = HmacSha256::new_from_slice(key).expect("HMAC takes any key length");
    for p in parts {
        m.update(&(p.len() as u32).to_be_bytes());
        m.update(p);
    }
    m.finalize().into_bytes().to_vec()
}

fn mac_ok(key: &[u8], parts: &[&[u8]], tag: &[u8]) -> bool {
    let mut m = HmacSha256::new_from_slice(key).expect("HMAC takes any key length");
    for p in parts {
        m.update(&(p.len() as u32).to_be_bytes());
        m.update(p);
    }
    m.verify_slice(tag).is_ok()
}

/// What both sides confirm under the SPAKE2 key: both messages, both box
/// ids, and the certificate and CA the pairing box saw.
fn transcript(a_msg: &[u8], b_msg: &[u8], a_id: &str, b_id: &str, b_leaf: &[u8], b_ca: &[u8]) -> Vec<u8> {
    let mut h = Sha256::new();
    for p in [&b"deltos-fleet-pair-1"[..], a_msg, b_msg, a_id.as_bytes(), b_id.as_bytes(), b_leaf, b_ca] {
        h.update((p.len() as u32).to_be_bytes());
        h.update(p);
    }
    h.finalize().to_vec()
}

fn fingerprint(der: &[u8]) -> String {
    Sha256::digest(der).iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join(":")
}

/// The string a peer request's signature covers.
fn signed_string(method: &str, path: &str, from: &str, to: &str, time: u64, nonce: &str) -> Vec<u8> {
    format!("deltos-fleet-1\n{method}\n{path}\n{from}\n{to}\n{time}\n{nonce}").into_bytes()
}

/// The DeltOS version installed: the release the program link points at
/// (`docs/shelld.md` §3.5), else this program's own version.
pub fn installed_version() -> String {
    std::fs::read_link("/usr/lib/deltos/bin")
        .ok()
        .and_then(|t| {
            let s = t.to_string_lossy().into_owned();
            s.strip_prefix("releases/").and_then(|r| r.strip_suffix("/bin")).map(str::to_string)
        })
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
}

#[cfg(not(unix))]
fn storage_of(_path: &Path) -> Option<(u64, u64)> {
    None // other boxes are read from a box, which is Unix
}

#[cfg(unix)]
fn storage_of(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: c is a valid C string and s a properly sized out-parameter.
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return None;
    }
    let f = s.f_frsize as u64;
    Some((s.f_blocks as u64 * f, s.f_bavail as u64 * f))
}

struct Pending {
    attempt: String,
    spake: Spake2<Ed25519Group>,
    a_msg: Vec<u8>,
    b_msg: Vec<u8>,
    a_id: String,
    a_name: String,
}

struct Code {
    code: String,
    expires: u64,
    tries: u32,
    by: String,
    pending: Option<Pending>,
}

/// A peer as kept.
#[derive(Clone, Debug)]
pub struct Peer {
    pub box_id: String,
    /// `sees`: this box paired with it and may ask it; `seen_by`: it paired
    /// with this box.
    pub direction: String,
    pub name: String,
    pub address: Option<String>,
    pub ca_der: Option<Vec<u8>>,
    secret: Vec<u8>,
    pub paired_at: u64,
    pub paired_by: String,
    pub last_seen: Option<u64>,
    pub last_status: Option<Value>,
    pub state: String,
}

impl Peer {
    fn id(&self) -> String {
        format!("{}-{}", if self.direction == "sees" { "sees" } else { "seen-by" }, self.box_id)
    }
    fn view(&self) -> Value {
        json!({
            "id": self.id(),
            "box_id": self.box_id,
            "direction": self.direction,
            "name": self.name,
            "address": self.address,
            "ca_fingerprint": self.ca_der.as_deref().map(fingerprint),
            "paired_at": self.paired_at,
            "paired_by": self.paired_by,
            "last_seen": self.last_seen,
            "status": self.last_status,
            "state": self.state,
        })
    }
}

fn split_id(id: &str) -> Option<(&'static str, &str)> {
    if let Some(b) = id.strip_prefix("sees-") {
        return valid_box_id(b).then_some(("sees", b));
    }
    id.strip_prefix("seen-by-").filter(|b| valid_box_id(b)).map(|b| ("seen_by", b))
}

/// The fleet store, the live pairing code and the nonces seen.
pub struct Fleet {
    db: Mutex<Connection>,
    tls_dir: PathBuf,
    host: String,
    state_dir: PathBuf,
    code: Mutex<Option<Code>>,
    nonces: Mutex<HashMap<String, u64>>,
}

impl Fleet {
    /// Open (or make) the store. `tls_dir` holds this box's `deltos.lan.crt`
    /// and `ca.crt`; `host` is the WebOS name, used as the name this box
    /// asks peers by (contract §8: every box answers `home.deltos.lan`).
    pub fn open(db: &Path, tls_dir: &Path, host: &str, state_dir: &Path) -> Result<Self, String> {
        let c = Connection::open(db).map_err(|e| format!("{}: {e}", db.display()))?;
        c.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS this_box (k TEXT PRIMARY KEY, v TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS peers (
               box_id TEXT NOT NULL, direction TEXT NOT NULL CHECK (direction IN ('sees','seen_by')),
               name TEXT NOT NULL, address TEXT, ca_der BLOB, secret BLOB NOT NULL,
               paired_at INTEGER NOT NULL, paired_by TEXT NOT NULL,
               last_seen INTEGER, last_status TEXT, state TEXT NOT NULL DEFAULT 'paired',
               PRIMARY KEY (box_id, direction));",
        )
        .map_err(|e| e.to_string())?;
        let schema: Option<String> =
            c.query_row("SELECT v FROM this_box WHERE k='schema'", [], |r| r.get(0)).optional().map_err(|e| e.to_string())?;
        match schema.as_deref().map(str::parse::<i64>) {
            None => {
                c.execute("INSERT INTO this_box VALUES ('schema', ?1), ('id', ?2), ('name', 'DeltOS box')", params![SCHEMA.to_string(), random_hex(16)])
                    .map_err(|e| e.to_string())?;
            }
            Some(Ok(SCHEMA)) => {}
            Some(_) => return Err(format!("{}: a newer fleet store than this deltd knows", db.display())),
        }
        Ok(Fleet {
            db: Mutex::new(c),
            tls_dir: tls_dir.to_path_buf(),
            host: host.to_string(),
            state_dir: state_dir.to_path_buf(),
            code: Mutex::new(None),
            nonces: Mutex::new(HashMap::new()),
        })
    }

    fn db(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn get(&self, k: &str) -> String {
        self.db().query_row("SELECT v FROM this_box WHERE k=?1", [k], |r| r.get(0)).unwrap_or_default()
    }

    pub fn box_id(&self) -> String {
        self.get("id")
    }
    pub fn name(&self) -> String {
        self.get("name")
    }
    pub fn set_name(&self, name: &str) -> Result<(), String> {
        self.db().execute("UPDATE this_box SET v=?1 WHERE k='name'", [name]).map(|_| ()).map_err(|e| e.to_string())
    }

    pub fn peers(&self) -> Vec<Peer> {
        let db = self.db();
        let Ok(mut st) = db.prepare(
            "SELECT box_id, direction, name, address, ca_der, secret, paired_at, paired_by, last_seen, last_status, state
             FROM peers ORDER BY direction DESC, name, box_id",
        ) else {
            return vec![];
        };
        st.query_map([], |r| {
            Ok(Peer {
                box_id: r.get(0)?,
                direction: r.get(1)?,
                name: r.get(2)?,
                address: r.get(3)?,
                ca_der: r.get(4)?,
                secret: r.get(5)?,
                paired_at: r.get::<_, i64>(6)? as u64,
                paired_by: r.get(7)?,
                last_seen: r.get::<_, Option<i64>>(8)?.map(|x| x as u64),
                last_status: r.get::<_, Option<String>>(9)?.and_then(|s| serde_json::from_str(&s).ok()),
                state: r.get(10)?,
            })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    pub fn peer(&self, direction: &str, box_id: &str) -> Option<Peer> {
        self.peers().into_iter().find(|p| p.direction == direction && p.box_id == box_id)
    }

    fn keep(&self, p: &Peer) -> Result<(), String> {
        self.db()
            .execute(
                "INSERT OR REPLACE INTO peers VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
                params![
                    p.box_id,
                    p.direction,
                    p.name,
                    p.address,
                    p.ca_der,
                    p.secret,
                    p.paired_at as i64,
                    p.paired_by,
                    p.last_seen.map(|x| x as i64),
                    p.last_status.as_ref().map(Value::to_string),
                    p.state
                ],
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    fn forget(&self, direction: &str, box_id: &str) -> bool {
        self.db().execute("DELETE FROM peers WHERE direction=?1 AND box_id=?2", [direction, box_id]).map(|n| n > 0).unwrap_or(false)
    }

    fn seen(&self, direction: &str, box_id: &str, status: Option<&Value>, name: Option<&str>) {
        let db = self.db();
        let _ = db.execute(
            "UPDATE peers SET last_seen=?1, state='paired', last_status=COALESCE(?2, last_status), name=COALESCE(?3, name)
             WHERE direction=?4 AND box_id=?5",
            params![now() as i64, status.map(Value::to_string), name, direction, box_id],
        );
    }

    fn mark(&self, direction: &str, box_id: &str, state: &str) {
        let _ = self.db().execute("UPDATE peers SET state=?1 WHERE direction=?2 AND box_id=?3", [state, direction, box_id]);
    }

    fn own_leaf(&self) -> Result<Vec<u8>, String> {
        let p = self.tls_dir.join("deltos.lan.crt");
        CertificateDer::pem_file_iter(&p)
            .map_err(|e| format!("{}: {e}", p.display()))?
            .next()
            .ok_or_else(|| format!("{}: no certificate", p.display()))?
            .map(|c| c.to_vec())
            .map_err(|e| format!("{}: {e}", p.display()))
    }

    fn own_ca(&self) -> Result<(Vec<u8>, String), String> {
        let p = self.tls_dir.join("ca.crt");
        let pem = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
        let der = CertificateDer::from_pem_slice(pem.as_bytes()).map_err(|e| format!("{}: {e}", p.display()))?;
        Ok((der.to_vec(), pem))
    }

    // ---- the code shown on the box being paired ----

    /// Make a new code (replacing any earlier one). Its text and expiry.
    pub fn new_code(&self, by: &str) -> (String, u64) {
        let mut b = [0u8; 4];
        getrandom::getrandom(&mut b).expect("the system's random source");
        let code = format!("{:06}", u32::from_be_bytes(b) % 1_000_000);
        let expires = now() + CODE_SECONDS;
        *self.code.lock().unwrap_or_else(|p| p.into_inner()) =
            Some(Code { code: code.clone(), expires, tries: CODE_TRIES, by: by.to_string(), pending: None });
        (code, expires)
    }

    pub fn clear_code(&self) {
        *self.code.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    fn code_view(&self) -> Value {
        let mut g = self.code.lock().unwrap_or_else(|p| p.into_inner());
        if g.as_ref().is_some_and(|c| c.expires <= now() || c.tries == 0) {
            *g = None;
        }
        match g.as_ref() {
            Some(c) => json!({ "code": c.code, "expires_at": c.expires, "tries_left": c.tries }),
            None => Value::Null,
        }
    }

    /// `POST /fleet/pair` on the box being paired: one SPAKE2 step.
    fn pair_step(&self, q: &Value) -> Result<Value, Problem> {
        let refused = |d: &str| Problem::new(StatusCode::CONFLICT, "pairing_refused", "This box did not pair.").detail(d.to_string());
        let mut g = self.code.lock().unwrap_or_else(|p| p.into_inner());
        if g.as_ref().is_some_and(|c| c.expires <= now()) {
            *g = None;
        }
        let Some(code) = g.as_mut() else {
            return Err(refused("This box is not waiting to pair. Press \"Let another box pair\" on it first."));
        };
        match q["step"].as_str() {
            Some("start") => {
                let a_id = q["box_id"].as_str().filter(|s| valid_box_id(s)).ok_or_else(|| invalid("box_id"))?;
                let a_name = q["name"].as_str().filter(|s| valid_name(s)).ok_or_else(|| invalid("name"))?;
                let a_msg = q["msg"].as_str().and_then(|s| B64.decode(s).ok()).filter(|m| m.len() <= 64).ok_or_else(|| invalid("msg"))?;
                if a_id == self.box_id() {
                    return Err(refused("A box cannot pair with itself."));
                }
                if code.tries == 0 {
                    *g = None;
                    return Err(refused("Too many wrong codes. Make a new code on this box."));
                }
                code.tries -= 1;
                let (spake, b_msg) = Spake2::<Ed25519Group>::start_b(
                    &Password::new(code.code.as_bytes()),
                    &Identity::new(b"deltos-fleet-pairing-box"),
                    &Identity::new(b"deltos-fleet-paired-box"),
                );
                let attempt = random_hex(16);
                code.pending = Some(Pending {
                    attempt: attempt.clone(),
                    spake,
                    a_msg,
                    b_msg: b_msg.clone(),
                    a_id: a_id.to_string(),
                    a_name: a_name.to_string(),
                });
                drop(g);
                let (_, ca_pem) = self.own_ca().map_err(|e| unavailable().detail(e))?;
                Ok(json!({
                    "attempt": attempt, "msg": B64.encode(b_msg), "box_id": self.box_id(), "name": self.name(), "ca": ca_pem,
                }))
            }
            Some("finish") => {
                let attempt = q["attempt"].as_str().ok_or_else(|| invalid("attempt"))?;
                let confirm = q["confirm"].as_str().and_then(|s| B64.decode(s).ok()).ok_or_else(|| invalid("confirm"))?;
                let p = match code.pending.take() {
                    Some(p) if p.attempt == attempt => p,
                    other => {
                        code.pending = other;
                        return Err(refused("This pairing attempt has ended. Start again."));
                    }
                };
                let tries = code.tries;
                let by = code.by.clone();
                let wrong = |g: &mut Option<Code>| {
                    if tries == 0 {
                        *g = None;
                    }
                    refused("The code did not match.")
                };
                let Ok(key) = p.spake.finish(&p.a_msg) else {
                    return Err(wrong(&mut g));
                };
                let leaf = self.own_leaf().map_err(|e| unavailable().detail(e))?;
                let (ca, _) = self.own_ca().map_err(|e| unavailable().detail(e))?;
                let t = transcript(&p.a_msg, &p.b_msg, &p.a_id, &self.box_id(), &leaf, &ca);
                if !mac_ok(&key, &[b"pairing box confirms", &t], &confirm) {
                    return Err(wrong(&mut g));
                }
                *g = None; // one use
                drop(g);
                let peer = Peer {
                    box_id: p.a_id,
                    direction: "seen_by".into(),
                    name: p.a_name,
                    address: None,
                    ca_der: None,
                    secret: mac(&key, &[b"fleet secret", &t]),
                    paired_at: now(),
                    paired_by: by,
                    last_seen: Some(now()),
                    last_status: None,
                    state: "paired".into(),
                };
                self.keep(&peer).map_err(|e| unavailable().detail(e))?;
                Ok(json!({ "confirm": B64.encode(mac(&key, &[b"paired box confirms", &t])) }))
            }
            _ => Err(invalid("step must be start or finish")),
        }
    }

    // ---- signed calls between paired boxes ----

    fn signed_headers(&self, peer: &Peer, method: &str, path: &str) -> Vec<(&'static str, String)> {
        let (me, t, nonce) = (self.box_id(), now(), random_hex(16));
        let sig = mac(&peer.secret, &[&signed_string(method, path, &me, &peer.box_id, t, &nonce)]);
        vec![
            ("x-deltos-box", me),
            ("x-deltos-time", t.to_string()),
            ("x-deltos-nonce", nonce),
            ("x-deltos-signature", B64.encode(sig)),
        ]
    }

    /// Check a peer's signed request. The box id it came from.
    fn check_signed(&self, method: &str, path: &str, headers: &HeaderMap) -> Result<String, Problem> {
        let h = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        let not_paired = || Problem::new(StatusCode::FORBIDDEN, "not_paired", "This box is not paired with yours.");
        let from = h("x-deltos-box");
        let peer = (valid_box_id(&from)).then(|| self.peer("seen_by", &from)).flatten().ok_or_else(not_paired)?;
        let t: u64 = h("x-deltos-time").parse().map_err(|_| not_paired())?;
        let nonce = h("x-deltos-nonce");
        let sig = B64.decode(h("x-deltos-signature")).map_err(|_| not_paired())?;
        if nonce.len() != 32 || !nonce.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(not_paired());
        }
        if !mac_ok(&peer.secret, &[&signed_string(method, path, &from, &self.box_id(), t, &nonce)], &sig) {
            return Err(not_paired());
        }
        let n = now();
        if t.abs_diff(n) > SIGNED_WINDOW_SECONDS {
            return Err(Problem::new(StatusCode::FORBIDDEN, "clock_mismatch", "The two boxes' clocks are too far apart.")
                .detail(format!("{} seconds apart; at most {SIGNED_WINDOW_SECONDS}", t.abs_diff(n))));
        }
        let mut seen = self.nonces.lock().unwrap_or_else(|p| p.into_inner());
        seen.retain(|_, at| at.abs_diff(n) <= 2 * SIGNED_WINDOW_SECONDS);
        if seen.insert(format!("{from}/{nonce}"), n).is_some() {
            return Err(not_paired().detail("this request was already answered"));
        }
        Ok(from)
    }
}

// ---- the client side: HTTPS to another box ----

/// The first contact: accept the certificate, and remember it so that the
/// SPAKE2 confirmation can prove it is the other box's own.
#[derive(Debug)]
struct Capture {
    seen: Mutex<Option<Vec<u8>>>,
    algs: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for Capture {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        *self.seen.lock().unwrap_or_else(|p| p.into_inner()) = Some(end_entity.to_vec());
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(m, c, d, &self.algs)
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &self.algs)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algs.supported_schemes()
    }
}

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Trust exactly one CA: the one the peer showed when it was paired.
fn pinned(ca_der: &[u8]) -> Result<Arc<dyn ServerCertVerifier>, String> {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(CertificateDer::from(ca_der.to_vec())).map_err(|e| format!("the other box's CA: {e}"))?;
    let v = rustls::client::WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider()).build().map_err(|e| e.to_string())?;
    Ok(v)
}

async fn https(
    addr: SocketAddr,
    host: &str,
    verifier: Arc<dyn ServerCertVerifier>,
    method: Method,
    path: &str,
    headers: Vec<(&'static str, String)>,
    body: Option<Value>,
) -> Result<(StatusCode, Value), String> {
    let mut cfg = rustls::ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    let name = ServerName::try_from(host.to_string()).map_err(|e| e.to_string())?;
    let host = host.to_string();
    let path = path.to_string();
    let go = async move {
        let tcp = tokio::net::TcpStream::connect(addr).await.map_err(|e| e.to_string())?;
        let tls = tokio_rustls::TlsConnector::from(Arc::new(cfg)).connect(name, tcp).await.map_err(|e| e.to_string())?;
        let (mut send, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tls)).await.map_err(|e| e.to_string())?;
        tokio::spawn(conn);
        let mut req = hyper::Request::builder().method(method).uri(path).header(header::HOST, host);
        for (k, v) in headers {
            req = req.header(k, v);
        }
        let bytes = match body {
            Some(v) => {
                req = req.header(header::CONTENT_TYPE, "application/json");
                v.to_string().into_bytes()
            }
            None => vec![],
        };
        let resp = send.send_request(req.body(Full::new(Bytes::from(bytes))).map_err(|e| e.to_string())?).await.map_err(|e| e.to_string())?;
        let status = resp.status();
        let b = Limited::new(resp.into_body(), 1 << 20).collect().await.map_err(|e| e.to_string())?.to_bytes();
        Ok((status, serde_json::from_slice(&b).unwrap_or(Value::Null)))
    };
    tokio::time::timeout(CALL_TIMEOUT, go).await.map_err(|_| "no answer within 10 seconds".to_string())?
}

fn unreachable_box(d: impl Into<String>) -> Problem {
    Problem::new(StatusCode::BAD_GATEWAY, "box_unreachable", "The other box did not answer.").detail(d)
}
fn unavailable() -> Problem {
    Problem::new(StatusCode::SERVICE_UNAVAILABLE, "fleet_unavailable", "Pairing boxes is not available on this box.")
}
fn peer_not_found() -> Problem {
    Problem::new(StatusCode::NOT_FOUND, "peer_not_found", "No such box.")
}

/// The other box's refusal, passed on in its words.
fn refused_by_peer(v: &Value) -> Problem {
    let d = v["detail"].as_str().or(v["title"].as_str()).unwrap_or("The other box refused.");
    Problem::new(StatusCode::CONFLICT, "pairing_refused", "The other box did not pair.").detail(d.to_string())
}

impl Fleet {
    /// Pair with the box at `addr` using the code it shows. The peer kept.
    async fn pair_with(&self, addr: SocketAddr, address: &str, code: &str, by: &str) -> Result<Peer, Problem> {
        let me = self.box_id();
        let (spake, a_msg) = Spake2::<Ed25519Group>::start_a(
            &Password::new(code.as_bytes()),
            &Identity::new(b"deltos-fleet-pairing-box"),
            &Identity::new(b"deltos-fleet-paired-box"),
        );
        let capture = Arc::new(Capture { seen: Mutex::new(None), algs: provider().signature_verification_algorithms });
        let (st, v) = https(
            addr,
            &self.host,
            capture.clone(),
            Method::POST,
            "/api/v1/fleet/pair",
            vec![],
            Some(json!({ "step": "start", "box_id": me, "name": self.name(), "msg": B64.encode(&a_msg) })),
        )
        .await
        .map_err(unreachable_box)?;
        if !st.is_success() {
            return Err(refused_by_peer(&v));
        }
        let leaf = capture.seen.lock().unwrap_or_else(|p| p.into_inner()).clone().ok_or_else(|| unreachable_box("no certificate"))?;
        let not_a_box = |d: &str| Problem::new(StatusCode::BAD_GATEWAY, "box_unreachable", "That is not a DeltOS box.").detail(d.to_string());
        let (Some(attempt), Some(b_msg), Some(b_id), Some(b_name), Some(ca_pem)) =
            (v["attempt"].as_str(), v["msg"].as_str().and_then(|s| B64.decode(s).ok()), v["box_id"].as_str(), v["name"].as_str(), v["ca"].as_str())
        else {
            return Err(not_a_box("its answer was not a pairing step"));
        };
        if !valid_box_id(b_id) || !valid_name(b_name) {
            return Err(not_a_box("its box id or name is not valid"));
        }
        let ca = CertificateDer::from_pem_slice(ca_pem.as_bytes()).map_err(|_| not_a_box("its CA is not a certificate"))?.to_vec();
        // the certificate it served must be one its CA issued for this name
        let verifier = pinned(&ca).map_err(|e| not_a_box(&e))?;
        let name = ServerName::try_from(self.host.clone()).map_err(|_| unavailable())?;
        verifier
            .verify_server_cert(&CertificateDer::from(leaf.clone()), &[], &name, &[], UnixTime::now())
            .map_err(|e| not_a_box(&format!("its certificate is not from its CA: {e}")))?;
        let key = spake.finish(&b_msg).map_err(|_| refused_by_peer(&json!({ "detail": "The code did not match." })))?;
        let t = transcript(&a_msg, &b_msg, &me, b_id, &leaf, &ca);
        let (st, v) = https(
            addr,
            &self.host,
            verifier,
            Method::POST,
            "/api/v1/fleet/pair",
            vec![],
            Some(json!({ "step": "finish", "attempt": attempt, "confirm": B64.encode(mac(&key, &[b"pairing box confirms", &t])) })),
        )
        .await
        .map_err(unreachable_box)?;
        if !st.is_success() {
            return Err(refused_by_peer(&v));
        }
        let theirs = v["confirm"].as_str().and_then(|s| B64.decode(s).ok()).unwrap_or_default();
        if !mac_ok(&key, &[b"paired box confirms", &t], &theirs) {
            // it knew the code but not the certificate: a relay
            return Err(refused_by_peer(&json!({ "detail": "The other box could not prove it is the box at that address." })));
        }
        let peer = Peer {
            box_id: b_id.to_string(),
            direction: "sees".into(),
            name: b_name.to_string(),
            address: Some(address.to_string()),
            ca_der: Some(ca),
            secret: mac(&key, &[b"fleet secret", &t]),
            paired_at: now(),
            paired_by: by.to_string(),
            last_seen: Some(now()),
            last_status: None,
            state: "paired".into(),
        };
        self.keep(&peer).map_err(|e| unavailable().detail(e))?;
        Ok(peer)
    }

    async fn signed_call(&self, peer: &Peer, method: Method, path: &str) -> Result<(StatusCode, Value), String> {
        let addr = peer.address.as_deref().and_then(parse_address).ok_or("no address kept")?;
        let verifier = pinned(peer.ca_der.as_deref().ok_or("no CA kept")?)?;
        let headers = self.signed_headers(peer, method.as_str(), path);
        https(addr, &self.host, verifier, method, path, headers, None).await
    }

    /// Ask a peer this box sees how it is, and keep the answer.
    async fn ask_status(&self, peer: &Peer) -> Value {
        match self.signed_call(peer, Method::GET, "/api/v1/fleet/status").await {
            Ok((s, v)) if s.is_success() => {
                self.seen("sees", &peer.box_id, Some(&v), v["name"].as_str().filter(|n| valid_name(n)));
                json!({ "state": "answering", "status": v, "last_seen": now() })
            }
            Ok((_, v)) if v["code"] == "not_paired" => {
                self.mark("sees", &peer.box_id, "unpaired_by_other");
                json!({ "state": "unpaired_by_other", "status": peer.last_status, "last_seen": peer.last_seen })
            }
            Ok((_, v)) => json!({
                "state": "refused", "detail": v["detail"].as_str().or(v["title"].as_str()),
                "status": peer.last_status, "last_seen": peer.last_seen,
            }),
            Err(e) => json!({ "state": "unreachable", "detail": e, "status": peer.last_status, "last_seen": peer.last_seen }),
        }
    }
}

// ---- the routes ----

fn holds(s: &Session, p: &str) -> bool {
    s.permissions.contains("*") || s.permissions.contains(p)
}

impl Api {
    /// The `/fleet` routes, or `None` for any other path.
    pub(crate) async fn fleet(
        &self,
        method: &Method,
        segs: &[&str],
        headers: &HeaderMap,
        body: &[u8],
        conn: &ConnInfo,
    ) -> Option<Response<Body>> {
        if segs.first() != Some(&"fleet") {
            return None;
        }
        let allow = |a: &'static str| {
            let mut r = Problem::new(StatusCode::METHOD_NOT_ALLOWED, "invalid_request", "Method not allowed.").response();
            r.headers_mut().insert(header::ALLOW, HeaderValue::from_static(a));
            r
        };
        let m = method.as_str();
        let r = match (&segs[1..], m) {
            (["pair"], "POST") => self.fleet_pair(headers, body, conn).await,
            (["pair"], _) => return Some(allow("POST")),
            (["status"], "GET") => self.fleet_status(headers, conn).await,
            (["status"], _) => return Some(allow("GET")),
            (["unpair"], "POST") => self.fleet_unpaired(headers, conn).await,
            (["unpair"], _) => return Some(allow("POST")),
            ([], "GET") => self.fleet_view(headers, conn).await,
            ([], _) => return Some(allow("GET")),
            (["name"], "PUT") => self.fleet_name(headers, body, conn).await,
            (["name"], _) => return Some(allow("PUT")),
            (["pairing-code"], "POST" | "DELETE") => self.fleet_code(method, headers, conn).await,
            (["pairing-code"], _) => return Some(allow("POST, DELETE")),
            (["peers"], "POST") => self.fleet_add(headers, body, conn).await,
            (["peers"], _) => return Some(allow("POST")),
            (["peers", id], "DELETE") => self.fleet_remove(id, headers, body, conn).await,
            (["peers", _], _) => return Some(allow("DELETE")),
            (["peers", id, "status"], "GET") => self.fleet_peer_status(id, headers, conn).await,
            (["peers", _, "status"], _) => return Some(allow("GET")),
            _ => Err(Problem::new(StatusCode::NOT_FOUND, "not_found", "Not found.")),
        };
        Some(r.unwrap_or_else(Problem::response))
    }

    fn the_fleet(&self) -> Result<Arc<Fleet>, Problem> {
        self.fleet.clone().ok_or_else(unavailable)
    }

    /// An admin route: signed in over HTTPS with a secure session holding
    /// `fleet.manage`, and on a write the exact origin and the token.
    fn fleet_admin(&self, method: &Method, headers: &HeaderMap, conn: &ConnInfo) -> Result<(String, Session, Arc<Fleet>), Problem> {
        let token = session_token(headers).ok_or_else(not_signed_in)?;
        let session = self.ident.session_by_token(&token).ok_or_else(not_signed_in)?;
        if method != Method::GET && method != Method::HEAD {
            write_allowed(headers, conn, &self.webos_host, Some(&session))?;
        }
        if !conn.https || !session.secure {
            return Err(crate::admin::secure_required());
        }
        if !holds(&session, PERMISSION) {
            return Err(Problem::new(StatusCode::FORBIDDEN, "permission_denied", "You are not allowed to do that."));
        }
        Ok((token, session, self.the_fleet()?))
    }

    /// The person's password again (privilege boundary §6). Their id.
    async fn fleet_confirm(&self, token: &str, password: Option<&str>, headers: &HeaderMap, conn: &ConnInfo) -> Result<String, Problem> {
        let v = self
            .identity_call(json!({
                "call": "confirm_action", "ctx": self.ctx(headers, conn), "token": token,
                "permission": PERMISSION, "password": password,
            }))
            .await?;
        Ok(v.as_str().unwrap_or("").to_string())
    }

    async fn fleet_view(&self, headers: &HeaderMap, conn: &ConnInfo) -> Result<Response<Body>, Problem> {
        let (_, _, f) = self.fleet_admin(&Method::GET, headers, conn)?;
        let peers: Vec<Value> = f.peers().iter().map(Peer::view).collect();
        let ca = f.own_ca().ok().map(|(der, _)| fingerprint(&der));
        Ok(private_json(
            StatusCode::OK,
            &json!({
                "box": { "box_id": f.box_id(), "name": f.name(), "ca_fingerprint": ca },
                "pairing_code": f.code_view(),
                "peers": peers,
            }),
            conn,
            vec![],
        ))
    }

    async fn fleet_name(&self, headers: &HeaderMap, body: &[u8], conn: &ConnInfo) -> Result<Response<Body>, Problem> {
        let (_, _, f) = self.fleet_admin(&Method::PUT, headers, conn)?;
        let q = body_json(headers, body)?;
        let name = q["name"].as_str().filter(|n| valid_name(n)).ok_or_else(|| invalid(format!("name: 1 to {NAME_MAX} characters, no spaces at the ends")))?;
        f.set_name(name).map_err(|e| unavailable().detail(e))?;
        Ok(private_json(StatusCode::OK, &json!({ "name": name }), conn, vec![]))
    }

    async fn fleet_code(&self, method: &Method, headers: &HeaderMap, conn: &ConnInfo) -> Result<Response<Body>, Problem> {
        let (_, session, f) = self.fleet_admin(method, headers, conn)?;
        if *method == Method::DELETE {
            f.clear_code();
            return Ok(private_json(StatusCode::OK, &json!({ "pairing_code": Value::Null }), conn, vec![]));
        }
        f.own_ca().map_err(|e| unavailable().detail(e))?;
        let (code, expires) = f.new_code(&session.profile_id);
        Ok(private_json(
            StatusCode::OK,
            &json!({ "pairing_code": { "code": code, "expires_at": expires, "tries_left": CODE_TRIES } }),
            conn,
            vec![],
        ))
    }

    async fn fleet_add(&self, headers: &HeaderMap, body: &[u8], conn: &ConnInfo) -> Result<Response<Body>, Problem> {
        let (token, _, f) = self.fleet_admin(&Method::POST, headers, conn)?;
        let q = body_json(headers, body)?;
        let address = q["address"].as_str().unwrap_or("").trim().to_string();
        let addr = parse_address(&address).ok_or_else(|| invalid("address: the other box's address, such as 192.168.4.2"))?;
        let code = q["code"].as_str().unwrap_or("").trim().to_string();
        if code.len() != 6 || !code.bytes().all(|c| c.is_ascii_digit()) {
            return Err(invalid("code: the six digits the other box shows"));
        }
        let by = self.fleet_confirm(&token, q["confirm_password"].as_str(), headers, conn).await?;
        let peer = f.pair_with(addr, &address, &code, &by).await?;
        let status = f.ask_status(&peer).await;
        let mut v = f.peer("sees", &peer.box_id).unwrap_or(peer).view();
        v["live"] = status;
        Ok(private_json(StatusCode::CREATED, &v, conn, vec![]))
    }

    async fn fleet_remove(&self, id: &str, headers: &HeaderMap, body: &[u8], conn: &ConnInfo) -> Result<Response<Body>, Problem> {
        let (token, _, f) = self.fleet_admin(&Method::DELETE, headers, conn)?;
        let (direction, box_id) = split_id(id).ok_or_else(peer_not_found)?;
        let peer = f.peer(direction, box_id).ok_or_else(peer_not_found)?;
        let q = body_json(headers, body)?;
        self.fleet_confirm(&token, q["confirm_password"].as_str(), headers, conn).await?;
        // tell the other box, if this box can reach it; unpairing here
        // never waits on it (docs/fleet.md §3.7)
        let told = if direction == "sees" && peer.state == "paired" {
            matches!(f.signed_call(&peer, Method::POST, "/api/v1/fleet/unpair").await, Ok((s, _)) if s.is_success())
        } else {
            false
        };
        f.forget(direction, box_id);
        Ok(private_json(StatusCode::OK, &json!({ "removed": id, "other_box_told": told }), conn, vec![]))
    }

    async fn fleet_peer_status(&self, id: &str, headers: &HeaderMap, conn: &ConnInfo) -> Result<Response<Body>, Problem> {
        let (_, _, f) = self.fleet_admin(&Method::GET, headers, conn)?;
        let (direction, box_id) = split_id(id).ok_or_else(peer_not_found)?;
        let peer = f.peer(direction, box_id).ok_or_else(peer_not_found)?;
        if direction != "sees" {
            return Err(invalid("this box does not ask a box that paired with it; that box asks this one"));
        }
        let v = f.ask_status(&peer).await;
        Ok(private_json(StatusCode::OK, &v, conn, vec![]))
    }

    // box to box: HTTPS, no person's session, no Origin

    async fn fleet_pair(&self, headers: &HeaderMap, body: &[u8], conn: &ConnInfo) -> Result<Response<Body>, Problem> {
        if !conn.https {
            return Err(crate::admin::secure_required());
        }
        let f = self.the_fleet()?;
        let q = body_json(headers, body)?;
        let v = f.pair_step(&q)?;
        Ok(private_json(StatusCode::OK, &v, conn, vec![]))
    }

    async fn fleet_status(&self, headers: &HeaderMap, conn: &ConnInfo) -> Result<Response<Body>, Problem> {
        if !conn.https {
            return Err(crate::admin::secure_required());
        }
        let f = self.the_fleet()?;
        let from = f.check_signed("GET", "/api/v1/fleet/status", headers)?;
        f.seen("seen_by", &from, None, None);
        let storage = storage_of(&f.state_dir).map(|(t, a)| json!({ "total_bytes": t, "free_bytes": a }));
        let capability = self.capability.as_deref().map(|p| crate::api::capability_view(p, false)).unwrap_or(Value::Null);
        // how this box is, from deltos-healthd's history (docs/box-health.md):
        // readings and service events only, nothing about people
        let health = match self.health.clone() {
            Some(path) => tokio::task::spawn_blocking(move || {
                deltos_health::store::Store::open_read_only(&path)
                    .ok()
                    .flatten()
                    .and_then(|s| s.summary(deltos_health::now(), deltos_health::INTERVAL_SECONDS as i64).ok())
            })
            .await
            .ok()
            .flatten(),
            None => None,
        };
        Ok(private_json(
            StatusCode::OK,
            &json!({
                "box_id": f.box_id(),
                "name": f.name(),
                "version": installed_version(),
                "now_unix": now(),
                "capability": capability,
                "packs": self.lib.snapshot().by_uuid.len(),
                "storage": storage,
                "health": health,
                "last_backup": self.backup_stamp.as_deref().map(crate::api::last_backup_view).unwrap_or(Value::Null),
            }),
            conn,
            vec![],
        ))
    }

    async fn fleet_unpaired(&self, headers: &HeaderMap, conn: &ConnInfo) -> Result<Response<Body>, Problem> {
        if !conn.https {
            return Err(crate::admin::secure_required());
        }
        let f = self.the_fleet()?;
        let from = f.check_signed("POST", "/api/v1/fleet/unpair", headers)?;
        f.forget("seen_by", &from);
        Ok(private_json(StatusCode::OK, &json!({ "unpaired": true }), conn, vec![]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_ip_addresses_with_or_without_a_port() {
        assert_eq!(parse_address("192.168.4.2"), Some("192.168.4.2:443".parse().unwrap()));
        assert_eq!(parse_address(" 10.0.0.5:8443 "), Some("10.0.0.5:8443".parse().unwrap()));
        assert_eq!(parse_address("[fd00::2]"), Some("[fd00::2]:443".parse().unwrap()));
        assert_eq!(parse_address("box.local"), None);
        assert_eq!(parse_address(""), None);
    }

    #[test]
    fn a_wrong_code_gives_a_different_key_and_the_confirmation_fails() {
        let ids = (Identity::new(b"deltos-fleet-pairing-box"), Identity::new(b"deltos-fleet-paired-box"));
        let (a, am) = Spake2::<Ed25519Group>::start_a(&Password::new(b"123456"), &ids.0, &ids.1);
        let (b, bm) = Spake2::<Ed25519Group>::start_b(&Password::new(b"123457"), &ids.0, &ids.1);
        let (ka, kb) = (a.finish(&bm).unwrap(), b.finish(&am).unwrap());
        let t = transcript(&am, &bm, "a", "b", b"leaf", b"ca");
        assert!(!mac_ok(&kb, &[b"pairing box confirms", &t], &mac(&ka, &[b"pairing box confirms", &t])));
        // and the right one agrees
        let (a, am) = Spake2::<Ed25519Group>::start_a(&Password::new(b"123456"), &ids.0, &ids.1);
        let (b, bm) = Spake2::<Ed25519Group>::start_b(&Password::new(b"123456"), &ids.0, &ids.1);
        let (ka, kb) = (a.finish(&bm).unwrap(), b.finish(&am).unwrap());
        let t = transcript(&am, &bm, "a", "b", b"leaf", b"ca");
        assert!(mac_ok(&kb, &[b"pairing box confirms", &t], &mac(&ka, &[b"pairing box confirms", &t])));
        // a relay that served its own certificate: B's transcript differs
        let t_relay = transcript(&am, &bm, "a", "b", b"relay leaf", b"ca");
        assert!(!mac_ok(&kb, &[b"pairing box confirms", &t], &mac(&ka, &[b"pairing box confirms", &t_relay])));
    }

    #[test]
    fn a_code_allows_five_attempts_then_ends() {
        let d = tempfile::tempdir().unwrap();
        let f = Fleet::open(&d.path().join(FLEET_DB), d.path(), "home.deltos.lan", d.path()).unwrap();
        f.new_code("admin");
        let a_id = random_hex(16);
        for _ in 0..CODE_TRIES {
            let (_, m) = Spake2::<Ed25519Group>::start_a(
                &Password::new(b"000000"),
                &Identity::new(b"deltos-fleet-pairing-box"),
                &Identity::new(b"deltos-fleet-paired-box"),
            );
            // no ca.crt in this folder: the step itself is refused as
            // unavailable, after the try is counted
            let _ = f.pair_step(&json!({ "step": "start", "box_id": a_id, "name": "A", "msg": B64.encode(m) }));
        }
        let e = f.pair_step(&json!({ "step": "start", "box_id": a_id, "name": "A", "msg": B64.encode([0u8; 33]) })).unwrap_err();
        assert_eq!(e.code(), "pairing_refused");
        assert_eq!(f.code_view(), Value::Null);
    }

    #[test]
    fn signed_requests_need_the_secret_a_fresh_time_and_a_new_nonce() {
        let d = tempfile::tempdir().unwrap();
        let b = Fleet::open(&d.path().join(FLEET_DB), d.path(), "home.deltos.lan", d.path()).unwrap();
        let a_id = random_hex(16);
        let secret = vec![7u8; 32];
        b.keep(&Peer {
            box_id: a_id.clone(),
            direction: "seen_by".into(),
            name: "A".into(),
            address: None,
            ca_der: None,
            secret: secret.clone(),
            paired_at: now(),
            paired_by: "admin".into(),
            last_seen: None,
            last_status: None,
            state: "paired".into(),
        })
        .unwrap();
        let sign = |t: u64, nonce: &str, key: &[u8]| {
            let mut h = HeaderMap::new();
            let sig = mac(key, &[&signed_string("GET", "/api/v1/fleet/status", &a_id, &b.box_id(), t, nonce)]);
            h.insert("x-deltos-box", a_id.parse().unwrap());
            h.insert("x-deltos-time", t.to_string().parse().unwrap());
            h.insert("x-deltos-nonce", nonce.parse().unwrap());
            h.insert("x-deltos-signature", B64.encode(sig).parse().unwrap());
            h
        };
        let n1 = random_hex(16);
        assert_eq!(b.check_signed("GET", "/api/v1/fleet/status", &sign(now(), &n1, &secret)).unwrap(), a_id);
        // the same request again
        assert_eq!(b.check_signed("GET", "/api/v1/fleet/status", &sign(now(), &n1, &secret)).unwrap_err().code(), "not_paired");
        // another path with the same signature
        assert!(b.check_signed("POST", "/api/v1/fleet/unpair", &sign(now(), &random_hex(16), &secret)).is_err());
        // a wrong secret
        assert_eq!(b.check_signed("GET", "/api/v1/fleet/status", &sign(now(), &random_hex(16), &[8u8; 32])).unwrap_err().code(), "not_paired");
        // too old
        let old = now() - SIGNED_WINDOW_SECONDS - 5;
        assert_eq!(b.check_signed("GET", "/api/v1/fleet/status", &sign(old, &random_hex(16), &secret)).unwrap_err().code(), "clock_mismatch");
        // unpaired
        b.forget("seen_by", &a_id);
        assert_eq!(b.check_signed("GET", "/api/v1/fleet/status", &sign(now(), &random_hex(16), &secret)).unwrap_err().code(), "not_paired");
    }
}
