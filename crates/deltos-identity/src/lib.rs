//! `deltos-identityd`: the box's register of people, roles and sign-ins
//! (contract §4, §5.1; Track F §3, §24; `docs/privilege-boundary.md` §4, §6,
//! §10). Design and decisions: `docs/identityd.md`.
//!
//! * [`register`] — the SQLite register and every rule about sessions,
//!   cards, remembered devices, partitions and tickets;
//! * [`protocol`] — the local socket, its caller checks, and a client;
//! * [`policy`] — the numbers (session lengths, card code, rate limits);
//! * [`secret`] — random values, hashes and codes.

pub mod policy;
pub mod protocol;
pub mod register;
pub mod secret;

pub use protocol::{CallError, Caller, Callers, Client};
pub use register::{Ctx, Error, Grant, Kind, NewProfile, ProfileChange, Register, RoleView, SessionView, SignedIn, BASE_PERMISSIONS};

/// Telling damaged SQLite data from other failures (Track E §23.5: damaged
/// data is restored from a backup, never restarted on).
pub mod damage {
    /// The file is not a database, or SQLite found it corrupt.
    pub fn is_damage(e: &rusqlite::Error) -> bool {
        matches!(
            e.sqlite_error_code(),
            Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase)
        )
    }

    /// `PRAGMA quick_check`: `Ok` or what SQLite says is wrong.
    pub fn quick_check(c: &rusqlite::Connection) -> Result<(), String> {
        let mut st = c.prepare("PRAGMA quick_check").map_err(|e| e.to_string())?;
        let rows: Vec<String> =
            st.query_map([], |r| r.get::<_, String>(0)).map_err(|e| e.to_string())?.collect::<Result<_, _>>().map_err(|e| e.to_string())?;
        if rows.len() == 1 && rows[0] == "ok" {
            Ok(())
        } else {
            Err(rows.into_iter().take(3).collect::<Vec<_>>().join("; "))
        }
    }
}
