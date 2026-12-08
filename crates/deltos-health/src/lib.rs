//! `deltos-healthd` (Track F, F5): the box's health kept over time.
//!
//! Every minute it reads the box (load, memory, temperature, throttling, the
//! space DeltOS's state lives on, uptime) and the base services' states, and
//! keeps them in `/var/lib/deltos/health/health.sqlite`: one row a minute
//! for two days, one an hour for ninety, and every restart, stop and
//! recovery of a base service. It reads sensors and `systemctl show` only,
//! never changes the box, and never goes through `deltos-shelld` (Track F
//! §6). `deltd` reads the file for Box settings' Overview and Health.
//! `docs/box-health.md`.

pub mod services;
pub mod store;
pub mod vitals;

use std::path::Path;

/// How often the box is read, seconds (decided 2026-12-08, `docs/box-health.md` §3).
pub const INTERVAL_SECONDS: u64 = 60;

/// One reading now: `/proc` and `/sys` under `root`, space where `state` lives.
pub fn sample(t: i64, root: &Path, state: &Path) -> store::Sample {
    let v = vitals::read(root);
    let space = vitals::space(state);
    store::Sample {
        t,
        cpus: v.cpus as u32,
        load: v.load.map(|l| l[0]),
        memory_total_bytes: v.memory_total_bytes,
        memory_used_bytes: v.memory_total_bytes.zip(v.memory_available_bytes).map(|(t, a)| t.saturating_sub(a)),
        temperature_c: v.temperature_c,
        throttled: v.throttled,
        storage_total_bytes: space.map(|s| s.0),
        storage_free_bytes: space.map(|s| s.1),
        uptime_seconds: v.uptime_seconds,
    }
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}
