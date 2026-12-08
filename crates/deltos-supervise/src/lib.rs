//! A DeltOS box service and the OS supervisor (Track E §23.5, Track G §14.3).
//!
//! At the minimum profile there is no orchestrator: systemd is the whole of
//! the healing model, and it must act on an **unhealthy health check**, not
//! only on a process that exits, since a frozen service exits nothing. So
//! each service runs its own health check on a thread of its own and feeds
//! systemd's watchdog (`WatchdogSec=`) only while the check passes. A
//! service that stops answering stops feeding it, and systemd restarts it
//! (`docs/box-radio-and-boot.md` §2.2).
//!
//! Damaged data is **not** a restart case: a restart cannot repair bad
//! bytes, so a service that finds its data damaged exits with
//! [`EXIT_DATA_DAMAGED`], which its unit lists in
//! `RestartPreventExitStatus=`, and the admin is told to restore a backup.
//!
//! Without `NOTIFY_SOCKET` (tests, the browser rig, a person running the
//! program by hand) every call here does nothing.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

/// The exit status that says "my data is damaged: restore it, do not
/// restart me" (`EX_DATAERR`). Units list it in `RestartPreventExitStatus=`;
/// shelld's services listing words it for the admin.
pub const EXIT_DATA_DAMAGED: i32 = 65;

/// Send one message (`READY=1`, `WATCHDOG=1`, `STATUS=...`) to systemd.
/// Returns whether it was sent (never, where there is no Unix socket).
#[cfg(not(unix))]
pub fn notify(_msg: &str) -> bool {
    // systemd is Linux's; the desktop apps that share these crates on
    // Windows have no supervisor to tell
    false
}

/// Send one message (`READY=1`, `WATCHDOG=1`, `STATUS=...`) to systemd.
/// Returns whether it was sent.
#[cfg(unix)]
pub fn notify(msg: &str) -> bool {
    let Some(path) = std::env::var_os("NOTIFY_SOCKET") else { return false };
    let Ok(s) = std::os::unix::net::UnixDatagram::unbound() else { return false };
    let b = path.as_encoded_bytes();
    if b.first() == Some(&b'@') {
        #[cfg(target_os = "linux")]
        {
            use std::os::linux::net::SocketAddrExt;
            return std::os::unix::net::SocketAddr::from_abstract_name(&b[1..])
                .and_then(|a| s.send_to_addr(msg.as_bytes(), &a))
                .is_ok();
        }
        #[cfg(not(target_os = "linux"))]
        return false;
    }
    s.send_to(msg.as_bytes(), std::path::PathBuf::from(path)).is_ok()
}

/// How often systemd wants to hear from this process, if it watches it
/// (`WATCHDOG_USEC`, for this process's own id).
pub fn watchdog_interval() -> Option<Duration> {
    interval_from(std::env::var("WATCHDOG_USEC").ok().as_deref(), std::env::var("WATCHDOG_PID").ok().as_deref(), std::process::id())
}

fn interval_from(usec: Option<&str>, pid: Option<&str>, me: u32) -> Option<Duration> {
    if let Some(p) = pid {
        if p.trim().parse::<u32>().ok() != Some(me) {
            return None;
        }
    }
    let us: u64 = usec?.trim().parse().ok()?;
    (us > 0).then(|| Duration::from_micros(us))
}

/// Run `probe` every third of `interval`, giving it a third to answer, and
/// call `feed` after each pass. A probe that fails or takes too long is
/// reported once (until it passes again) and not fed. A probe still stuck
/// from before is not started again beside it. Returns at once; the work is
/// on a thread of its own.
pub fn watch<P, F>(name: &'static str, interval: Duration, probe: P, feed: F)
where
    P: Fn() -> Result<(), String> + Send + Sync + 'static,
    F: Fn() + Send + 'static,
{
    let probe = Arc::new(probe);
    let every = (interval / 3).max(Duration::from_millis(10));
    std::thread::Builder::new()
        .name(format!("{name}-health"))
        .spawn(move || {
            let busy = Arc::new(AtomicBool::new(false));
            let mut failing = false;
            loop {
                let result = if busy.load(Ordering::SeqCst) {
                    Err("the last health check has not finished".to_string())
                } else {
                    busy.store(true, Ordering::SeqCst);
                    let (tx, rx) = mpsc::channel();
                    let (p, b) = (Arc::clone(&probe), Arc::clone(&busy));
                    std::thread::spawn(move || {
                        let r = p();
                        b.store(false, Ordering::SeqCst);
                        let _ = tx.send(r);
                    });
                    rx.recv_timeout(every).unwrap_or_else(|_| Err(format!("no answer within {} ms", every.as_millis())))
                };
                match result {
                    Ok(()) => {
                        if failing {
                            eprintln!("{name}: health check passes again");
                            failing = false;
                        }
                        feed();
                    }
                    Err(e) => {
                        if !failing {
                            eprintln!("{name}: health check failed ({e}); systemd restarts this service if it goes on failing");
                            failing = true;
                        }
                    }
                }
                std::thread::sleep(every);
            }
        })
        .expect("a thread for the health check");
}

/// Feed systemd's watchdog while `probe` passes, if systemd watches this
/// process; otherwise nothing.
pub fn watchdog<P>(name: &'static str, probe: P)
where
    P: Fn() -> Result<(), String> + Send + Sync + 'static,
{
    if let Some(i) = watchdog_interval() {
        eprintln!("{name}: watched by systemd every {} s", i.as_secs());
        watch(name, i, probe, || {
            notify("WATCHDOG=1");
        });
    }
}

/// Say the data is damaged, how to put it back, and exit without being
/// restarted.
pub fn exit_data_damaged(name: &str, what: &std::path::Path, why: &str) -> ! {
    eprintln!(
        "{name}: {} is damaged ({why}). Restarting cannot repair it, so {name} stops here. \
         Restore the box's last backup (Box settings, or `deltos-backup restore` at the box's console; docs/box-backup.md).",
        what.display()
    );
    notify(&format!("STATUS=data damaged: {}", what.display()));
    std::process::exit(EXIT_DATA_DAMAGED)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn the_interval_is_ours_only_when_systemd_named_this_process() {
        assert_eq!(interval_from(Some("60000000"), None, 7), Some(Duration::from_secs(60)));
        assert_eq!(interval_from(Some("60000000"), Some("7"), 7), Some(Duration::from_secs(60)));
        assert_eq!(interval_from(Some("60000000"), Some("8"), 7), None);
        assert_eq!(interval_from(Some("0"), None, 7), None);
        assert_eq!(interval_from(None, None, 7), None);
        assert_eq!(interval_from(Some("soon"), None, 7), None);
    }

    #[test]
    fn a_frozen_service_stops_feeding_the_watchdog() {
        let fed = Arc::new(AtomicUsize::new(0));
        let frozen = Arc::new(AtomicBool::new(false));
        let (f, z) = (Arc::clone(&fed), Arc::clone(&frozen));
        watch(
            "test",
            Duration::from_millis(150),
            move || {
                if z.load(Ordering::SeqCst) {
                    // stuck, as a deadlocked service would be
                    std::thread::sleep(Duration::from_secs(3600));
                }
                Ok(())
            },
            move || {
                f.fetch_add(1, Ordering::SeqCst);
            },
        );
        std::thread::sleep(Duration::from_millis(600));
        let healthy = fed.load(Ordering::SeqCst);
        assert!(healthy >= 2, "fed {healthy} times while healthy");
        frozen.store(true, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(200));
        let at = fed.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(800));
        assert_eq!(fed.load(Ordering::SeqCst), at, "never fed while the check is stuck");
    }

    #[test]
    fn a_failing_check_is_not_fed() {
        let fed = Arc::new(AtomicUsize::new(0));
        let f = Arc::clone(&fed);
        watch("test", Duration::from_millis(60), || Err("no".into()), move || {
            f.fetch_add(1, Ordering::SeqCst);
        });
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(fed.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn without_systemd_nothing_is_sent() {
        if std::env::var_os("NOTIFY_SOCKET").is_none() {
            assert!(!notify("READY=1"));
        }
    }
}
