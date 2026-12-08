//! The box as a whole, read from `/proc` and `/sys`: load, memory,
//! temperature, throttling, uptime, and the space left for DeltOS's state.
//!
//! Shared by `deltos-healthd` (every minute, kept) and `deltos-shelld`'s
//! `services` listing (now, on request). Nothing here needs a privilege.

use std::path::Path;

use serde::Serialize;

/// The box as a whole: load, memory, temperature, throttling.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Vitals {
    pub cpus: usize,
    /// 1, 5 and 15 minute load averages.
    pub load: Option<[f64; 3]>,
    pub memory_total_bytes: Option<u64>,
    pub memory_available_bytes: Option<u64>,
    /// The hottest thermal zone, °C.
    pub temperature_c: Option<f64>,
    /// The board's own throttling report, where it gives one (Raspberry
    /// Pi firmware); `None` where the hardware says nothing.
    pub throttled: Option<bool>,
    pub uptime_seconds: Option<u64>,
}

/// Read from `/proc` and `/sys` under `root` (tests: a folder).
pub fn read(root: &Path) -> Vitals {
    let read = |p: &str| std::fs::read_to_string(root.join(p)).ok();
    let mut v = Vitals { cpus: std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1), ..Default::default() };
    if let Some(l) = read("proc/loadavg") {
        let n: Vec<f64> = l.split_whitespace().take(3).filter_map(|x| x.parse().ok()).collect();
        if n.len() == 3 {
            v.load = Some([n[0], n[1], n[2]]);
        }
    }
    if let Some(m) = read("proc/meminfo") {
        let kib = |key: &str| {
            m.lines().find_map(|l| l.strip_prefix(key)).and_then(|r| r.trim().trim_end_matches("kB").trim().parse::<u64>().ok()).map(|k| k * 1024)
        };
        v.memory_total_bytes = kib("MemTotal:");
        v.memory_available_bytes = kib("MemAvailable:");
    }
    if let Some(u) = read("proc/uptime") {
        v.uptime_seconds = u.split_whitespace().next().and_then(|x| x.parse::<f64>().ok()).map(|s| s as u64);
    }
    if let Ok(dir) = std::fs::read_dir(root.join("sys/class/thermal")) {
        v.temperature_c = dir
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("thermal_zone"))
            .filter_map(|e| std::fs::read_to_string(e.path().join("temp")).ok())
            .filter_map(|t| t.trim().parse::<i64>().ok())
            .map(|milli| milli as f64 / 1000.0)
            .fold(None, |a: Option<f64>, t| Some(a.map_or(t, |a| a.max(t))));
    }
    // Raspberry Pi firmware: bit 2 "currently throttled", bit 1 "capped"
    if let Some(t) = read("sys/devices/platform/soc/soc:firmware/get_throttled") {
        v.throttled = u64::from_str_radix(t.trim().trim_start_matches("0x"), 16).ok().map(|b| b & 0b110 != 0);
    }
    v
}

/// Total and free bytes of the file system holding `path` (for the box:
/// `/var/lib/deltos`, where a worn SD card shows first, Track F §6).
#[cfg(unix)]
pub fn space(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: statvfs only writes into the zeroed struct we pass.
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return None;
    }
    let f = s.f_frsize as u64;
    Some((s.f_blocks as u64 * f, s.f_bavail as u64 * f))
}

#[cfg(not(unix))]
pub fn space(_path: &Path) -> Option<(u64, u64)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_from_a_folder_like_proc_and_sys() {
        let d = tempfile::tempdir().unwrap();
        let w = |p: &str, s: &str| {
            let p = d.path().join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, s).unwrap();
        };
        w("proc/loadavg", "0.50 0.25 0.10 1/100 42\n");
        w("proc/meminfo", "MemTotal:        2000000 kB\nMemFree: 1 kB\nMemAvailable:    1500000 kB\n");
        w("proc/uptime", "3600.5 100.0\n");
        w("sys/class/thermal/thermal_zone0/temp", "48500\n");
        w("sys/class/thermal/thermal_zone1/temp", "51000\n");
        w("sys/devices/platform/soc/soc:firmware/get_throttled", "0x50004\n");
        let v = read(d.path());
        assert_eq!(v.load, Some([0.5, 0.25, 0.1]));
        assert_eq!((v.memory_total_bytes, v.memory_available_bytes), (Some(2_048_000_000), Some(1_536_000_000)));
        assert_eq!((v.uptime_seconds, v.temperature_c, v.throttled), (Some(3600), Some(51.0), Some(true)));
        let empty = read(&d.path().join("nothing"));
        assert_eq!((empty.load, empty.temperature_c, empty.throttled), (None, None, None));
        assert!(space(d.path()).is_some_and(|(t, f)| t > 0 && f <= t));
    }
}
