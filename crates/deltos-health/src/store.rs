//! The kept history: `/var/lib/deltos/health/health.sqlite` (Track F §6).
//!
//! One row a minute for the last [`FULL_HOURS`] hours, then one row an hour
//! (averages and extremes of that hour's minutes) up to [`KEPT_DAYS`] days,
//! then nothing. Service events (a restart on its own, a stop, a recovery)
//! are kept for the same days. A whole year at this shape is about 5,000
//! rows: the history never becomes the thing wearing the SD card.
//!
//! Written by `deltos-healthd` alone; `deltd` reads it with the file opened
//! read-only. Rollback journal, not WAL, so a reader needs no write access.

use std::path::Path;

use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::Serialize;

pub const SCHEMA_VERSION: i64 = 1;
/// Full resolution (one row a minute) for this many hours.
pub const FULL_HOURS: i64 = 48;
/// Hourly rows, and service events, for this many days.
pub const KEPT_DAYS: i64 = 90;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// SQLite says the file is damaged (corrupt, or not a database).
    Damaged(String),
    Sql(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Damaged(m) => write!(f, "the health history is damaged: {m}"),
            Error::Sql(m) => write!(f, "health history: {m}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        if matches!(e.sqlite_error_code(), Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase)) {
            Error::Damaged(e.to_string())
        } else {
            Error::Sql(e.to_string())
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// One reading of the box, as `deltos-healthd` takes it every minute.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Sample {
    /// Unix seconds.
    pub t: i64,
    pub cpus: u32,
    /// The 1-minute load average.
    pub load: Option<f64>,
    pub memory_total_bytes: Option<u64>,
    pub memory_used_bytes: Option<u64>,
    pub temperature_c: Option<f64>,
    pub throttled: Option<bool>,
    /// The space DeltOS's state lives on (`/var/lib/deltos`).
    pub storage_total_bytes: Option<u64>,
    pub storage_free_bytes: Option<u64>,
    pub uptime_seconds: Option<u64>,
}

/// One point of a history: a bucket of rows, averaged, with its extremes.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Point {
    pub t: i64,
    pub cpus: Option<u32>,
    pub load: Option<f64>,
    pub load_max: Option<f64>,
    pub memory_total_bytes: Option<u64>,
    pub memory_used_bytes: Option<u64>,
    pub memory_used_max_bytes: Option<u64>,
    pub temperature_c: Option<f64>,
    pub temperature_max_c: Option<f64>,
    /// Throttled at any reading in the bucket.
    pub throttled: Option<bool>,
    pub storage_total_bytes: Option<u64>,
    /// The least free space in the bucket.
    pub storage_free_bytes: Option<u64>,
}

/// Something a base service did, as seen from one minute to the next.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Event {
    pub t: i64,
    /// The service's manifest name (`home`, `identity`, ...).
    pub service: String,
    /// `restarted` (on its own), `stopped` (failed), `recovered`.
    pub event: String,
    /// systemd's `Result` when it was seen (`watchdog`, `exit-code`, ...);
    /// `success` after a restart already done, when systemd has reset it.
    pub detail: String,
}

/// How a box is, in one answer: its newest reading, what its services did
/// in the last day, and which stopped and have not come back. Carried to
/// paired boxes (`docs/fleet.md` §6) and nothing about people is in it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Summary {
    /// A reading in the last three intervals: the box is still being watched.
    pub running: bool,
    pub newest: Option<i64>,
    pub cpus: Option<u32>,
    pub load: Option<f64>,
    pub memory_total_bytes: Option<u64>,
    pub memory_used_bytes: Option<u64>,
    pub temperature_c: Option<f64>,
    pub throttled: Option<bool>,
    /// Restarts on their own, and stops, in the last 24 hours.
    pub restarts_today: u32,
    pub stops_today: u32,
    /// Services whose last event in the kept history is a stop.
    pub stopped_now: Vec<String>,
}

pub struct Store {
    conn: Connection,
}

impl Store {
    /// Open (or create) the history for `deltos-healthd`. An existing file
    /// is checked first (`PRAGMA quick_check`).
    pub fn open(path: &Path) -> Result<Store> {
        let existing = std::fs::metadata(path).map(|m| m.len() > 0).unwrap_or(false);
        let conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        if existing {
            let rows: Vec<String> =
                conn.prepare("PRAGMA quick_check")?.query_map([], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
            if !(rows.len() == 1 && rows[0] == "ok") {
                return Err(Error::Damaged(rows.into_iter().take(3).collect::<Vec<_>>().join("; ")));
            }
        }
        let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if v > SCHEMA_VERSION {
            return Err(Error::Sql(format!("schema {v} is newer than this build understands ({SCHEMA_VERSION})")));
        }
        conn.execute_batch(
            "PRAGMA journal_mode = DELETE;
             CREATE TABLE IF NOT EXISTS points (
                 t INTEGER NOT NULL,
                 hourly INTEGER NOT NULL,      -- 0: one minute, 1: an hour rolled up
                 n INTEGER NOT NULL,           -- readings it stands for
                 cpus INTEGER,
                 load REAL, load_max REAL,
                 memory_total INTEGER, memory_used REAL, memory_used_max INTEGER,
                 temperature REAL, temperature_max REAL,
                 throttled INTEGER,
                 storage_total INTEGER, storage_free_min INTEGER,
                 uptime INTEGER,
                 PRIMARY KEY (t, hourly)
             );
             CREATE TABLE IF NOT EXISTS events (
                 t INTEGER NOT NULL,
                 service TEXT NOT NULL,
                 event TEXT NOT NULL,
                 detail TEXT NOT NULL DEFAULT ''
             );
             CREATE INDEX IF NOT EXISTS events_t ON events (t);",
        )?;
        conn.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))?;
        Ok(Store { conn })
    }

    /// Open for reading only (`deltd`). `None` when there is no history yet.
    pub fn open_read_only(path: &Path) -> Result<Option<Store>> {
        if !path.exists() {
            return Ok(None);
        }
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
        conn.busy_timeout(std::time::Duration::from_secs(2))?;
        Ok(Some(Store { conn }))
    }

    /// The watchdog's check: the history answers.
    pub fn health(&self) -> Result<()> {
        self.conn.query_row("SELECT count(*) FROM events", [], |r| r.get::<_, i64>(0))?;
        Ok(())
    }

    pub fn record(&self, s: &Sample) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO points (t, hourly, n, cpus, load, load_max, memory_total, memory_used, memory_used_max,
                 temperature, temperature_max, throttled, storage_total, storage_free_min, uptime)
             VALUES (?1, 0, 1, ?2, ?3, ?3, ?4, ?5, ?5, ?6, ?6, ?7, ?8, ?9, ?10)",
            params![
                s.t,
                s.cpus,
                s.load,
                s.memory_total_bytes.map(|v| v as i64),
                s.memory_used_bytes.map(|v| v as i64),
                s.temperature_c,
                s.throttled.map(i64::from),
                s.storage_total_bytes.map(|v| v as i64),
                s.storage_free_bytes.map(|v| v as i64),
                s.uptime_seconds.map(|v| v as i64),
            ],
        )?;
        Ok(())
    }

    pub fn event(&self, e: &Event) -> Result<()> {
        self.conn.execute("INSERT INTO events (t, service, event, detail) VALUES (?1, ?2, ?3, ?4)", params![e.t, e.service, e.event, e.detail])?;
        Ok(())
    }

    /// Fold minute rows older than [`FULL_HOURS`] into hourly rows (whole
    /// hours only), and forget what is older than [`KEPT_DAYS`].
    pub fn roll_up(&mut self, now: i64) -> Result<()> {
        let cutoff = (now - FULL_HOURS * 3600).div_euclid(3600) * 3600;
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO points (t, hourly, n, cpus, load, load_max, memory_total, memory_used, memory_used_max,
                 temperature, temperature_max, throttled, storage_total, storage_free_min, uptime)
             SELECT (t / 3600) * 3600, 1, count(*), max(cpus), avg(load), max(load_max), max(memory_total), avg(memory_used),
                 max(memory_used_max), avg(temperature), max(temperature_max), max(throttled), max(storage_total),
                 min(storage_free_min), max(uptime)
             FROM points WHERE hourly = 0 AND t < ?1 GROUP BY t / 3600",
            [cutoff],
        )?;
        tx.execute("DELETE FROM points WHERE hourly = 0 AND t < ?1", [cutoff])?;
        let gone = now - KEPT_DAYS * 86400;
        tx.execute("DELETE FROM points WHERE t < ?1", [gone])?;
        tx.execute("DELETE FROM events WHERE t < ?1", [gone])?;
        tx.commit()?;
        Ok(())
    }

    /// The history since `since`, in buckets of `bucket` seconds.
    pub fn history(&self, since: i64, bucket: i64) -> Result<Vec<Point>> {
        let bucket = bucket.max(60);
        let mut st = self.conn.prepare(
            "SELECT (t / ?2) * ?2 AS b, max(cpus), sum(load * n) / sum(CASE WHEN load IS NULL THEN 0 ELSE n END), max(load_max),
                 max(memory_total), sum(memory_used * n) / sum(CASE WHEN memory_used IS NULL THEN 0 ELSE n END), max(memory_used_max),
                 sum(temperature * n) / sum(CASE WHEN temperature IS NULL THEN 0 ELSE n END), max(temperature_max),
                 max(throttled), max(storage_total), min(storage_free_min)
             FROM points WHERE t >= ?1 GROUP BY b ORDER BY b",
        )?;
        let rows = st.query_map(params![since, bucket], |r| {
            Ok(Point {
                t: r.get(0)?,
                cpus: r.get(1)?,
                load: r.get(2)?,
                load_max: r.get(3)?,
                memory_total_bytes: r.get::<_, Option<i64>>(4)?.map(|v| v as u64),
                memory_used_bytes: r.get::<_, Option<f64>>(5)?.map(|v| v.round() as u64),
                memory_used_max_bytes: r.get::<_, Option<i64>>(6)?.map(|v| v as u64),
                temperature_c: r.get(7)?,
                temperature_max_c: r.get(8)?,
                throttled: r.get::<_, Option<i64>>(9)?.map(|v| v != 0),
                storage_total_bytes: r.get::<_, Option<i64>>(10)?.map(|v| v as u64),
                storage_free_bytes: r.get::<_, Option<i64>>(11)?.map(|v| v as u64),
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Service events since `since`, oldest first.
    pub fn events(&self, since: i64) -> Result<Vec<Event>> {
        let mut st = self.conn.prepare("SELECT t, service, event, detail FROM events WHERE t >= ?1 ORDER BY t, rowid")?;
        let rows = st.query_map([since], |r| Ok(Event { t: r.get(0)?, service: r.get(1)?, event: r.get(2)?, detail: r.get(3)? }))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// When the newest reading was taken: a history that stops says the
    /// health service stopped.
    pub fn newest(&self) -> Result<Option<i64>> {
        Ok(self.conn.query_row("SELECT max(t) FROM points", [], |r| r.get::<_, Option<i64>>(0)).optional()?.flatten())
    }

    /// How the box is now (see [`Summary`]), `interval` seconds being how
    /// often it is read.
    pub fn summary(&self, now: i64, interval: i64) -> Result<Summary> {
        let newest = self.newest()?;
        let last = match newest {
            Some(t) => self.history(t, 60)?.into_iter().next(),
            None => None,
        };
        let day = self.events(now - 86400)?;
        let count = |e: &str| day.iter().filter(|x| x.event == e).count() as u32;
        let mut last_by: std::collections::BTreeMap<String, String> = Default::default();
        for e in self.events(0)? {
            if e.event != "restarted" {
                last_by.insert(e.service, e.event);
            }
        }
        Ok(Summary {
            running: newest.is_some_and(|t| now - t <= 3 * interval),
            newest,
            cpus: last.as_ref().and_then(|p| p.cpus),
            load: last.as_ref().and_then(|p| p.load),
            memory_total_bytes: last.as_ref().and_then(|p| p.memory_total_bytes),
            memory_used_bytes: last.as_ref().and_then(|p| p.memory_used_bytes),
            temperature_c: last.as_ref().and_then(|p| p.temperature_c),
            throttled: last.as_ref().and_then(|p| p.throttled),
            restarts_today: count("restarted"),
            stops_today: count("stopped"),
            stopped_now: last_by.into_iter().filter(|(_, e)| e == "stopped").map(|(s, _)| s).collect(),
        })
    }

    /// Minute and hourly rows kept (tests, and the docs' size figure).
    pub fn counts(&self) -> Result<(i64, i64)> {
        let c = |h: i64| self.conn.query_row("SELECT count(*) FROM points WHERE hourly = ?1", [h], |r| r.get::<_, i64>(0));
        Ok((c(0)?, c(1)?))
    }
}
