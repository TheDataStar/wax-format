//! The add-on routes: which `<host>.deltos.lan` each running add-on answers
//! on and the loopback port `deltd` forwards it to (docs/addon-platform.md
//! §8). `deltos-shelld` writes the file whenever its register changes;
//! `deltd` reads it, and holds nothing else about add-ons.
//!
//! Nothing in it is secret: host names, port numbers and permission names.
//! On a box it is `/etc/deltos/addon-routes.json`, `0644 root:root`.

use serde::{Deserialize, Serialize};

use crate::manifest::{AppManifest, Proto, SignInMethod};

/// The file's schema; a reader refuses a newer one.
pub const SCHEMA: u32 = 1;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Routes {
    pub schema: u32,
    pub apps: Vec<Route>,
}

/// One add-on people reach at its own host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Route {
    pub id: String,
    /// Its name as the launcher shows it.
    pub name: String,
    pub summary: String,
    /// The label under `deltos.lan`: `media` for `media.deltos.lan`.
    pub host: String,
    /// The loopback port its front service was given (127.0.0.1 only).
    pub port: u16,
    /// Every one of these must be held to open it (contract §4.3).
    pub requires: Vec<String>,
    /// Only over HTTPS with a session made over HTTPS.
    pub secure_only: bool,
    /// The permissions it defines, the ones `deltd` tells it the person holds.
    pub permissions: Vec<String>,
    /// Those of them held only with a secure session (contract §4.2).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secure_permissions: Vec<String>,
    pub sign_in: SignInMethod,
    /// Whether the admin has it running; a stopped one says so, never forwards.
    pub running: bool,
    /// Paths reached with an app key instead of the door cookie
    /// (`manifest::Reach::key_paths`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub key_paths: Vec<String>,
    /// `deltd` sends it the box's people (`manifest::SignIn::directory`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub directory: bool,
    /// `deltd` asks it what is new for a person (contract §15.1
    /// participation, `docs/messages.md` §2.3).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub notifications: bool,
}

impl Route {
    /// Whether `path` is one of its key paths, or under one.
    pub fn is_key_path(&self, path: &str) -> bool {
        self.key_paths.iter().any(|k| path == k || path.strip_prefix(k.as_str()).is_some_and(|rest| rest.starts_with('/')))
    }
}

impl Routes {
    /// The route for a host label, if one is registered.
    pub fn by_host(&self, label: &str) -> Option<&Route> {
        self.apps.iter().find(|r| r.host == label)
    }
    pub fn by_id(&self, id: &str) -> Option<&Route> {
        self.apps.iter().find(|r| r.id == id)
    }
}

/// The port the proxy forwards to: the first TCP port the manifest says it
/// listens on (contract §15 `run.listens`).
pub fn front_port(m: &AppManifest) -> Option<u16> {
    m.run.listens.iter().find(|l| l.proto == Proto::Tcp).map(|l| l.port)
}

/// The route for an installed add-on, given the loopback port its front
/// service was given; `None` for one not reached at a host of its own.
pub fn route_of(m: &AppManifest, loopback_port: u16, running: bool) -> Option<Route> {
    let reach = m.reach.as_ref()?;
    let host = reach.host.clone()?;
    Some(Route {
        id: m.id.clone(),
        name: m.name.clone(),
        summary: m.summary.clone(),
        host,
        port: loopback_port,
        requires: reach.requires.clone(),
        secure_only: reach.secure_only,
        permissions: m.defines.iter().map(|p| p.name.clone()).collect(),
        secure_permissions: m.defines.iter().filter(|p| p.secure_only).map(|p| p.name.clone()).collect(),
        sign_in: m.sign_in.method,
        running,
        key_paths: reach.key_paths.clone(),
        directory: m.sign_in.directory,
        notifications: m.participates.notifications,
    })
}

/// Read the file; a missing file is no add-ons.
pub fn read(path: &std::path::Path) -> Result<Routes, String> {
    match std::fs::read(path) {
        Ok(b) => {
            let r: Routes = serde_json::from_slice(&b).map_err(|e| format!("{}: {e}", path.display()))?;
            if r.schema != SCHEMA {
                return Err(format!("{}: schema {} is not {SCHEMA}", path.display(), r.schema));
            }
            Ok(r)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Routes { schema: SCHEMA, apps: vec![] }),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}
