//! `deltos-healthd`: read the box every minute and keep it (Track F §6).
//!
//! deltos-healthd [--db FILE] [--state DIR] [--apps DIR] [--root DIR]
//!                [--systemctl PROGRAM] [--interval SECONDS]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use deltos_health::services::{base_services, Systemctl, Watcher};
use deltos_health::store::{Error, Store};
use deltos_health::{now, sample, INTERVAL_SECONDS};

fn main() {
    let mut db = PathBuf::from("/var/lib/deltos/health/health.sqlite");
    let mut state = PathBuf::from("/var/lib/deltos");
    let mut apps = PathBuf::from("/usr/lib/deltos/apps");
    let mut root = PathBuf::from("/");
    let mut systemctl = PathBuf::from("systemctl");
    let mut interval = INTERVAL_SECONDS;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut v = || args.next().unwrap_or_else(|| usage(&a));
        match a.as_str() {
            "--db" => db = v().into(),
            "--state" => state = v().into(),
            "--apps" => apps = v().into(),
            "--root" => root = v().into(),
            "--systemctl" => systemctl = v().into(),
            "--interval" => interval = v().parse().unwrap_or_else(|_| usage("--interval")),
            _ => usage(&a),
        }
    }
    let store = match Store::open(&db) {
        Ok(s) => s,
        // The history describes this box's past only and is no one's work:
        // a damaged one is set aside and a new one started, so the box is
        // still watched (docs/box-health.md §4). Not exit 65, unlike deltd's
        // and identityd's data.
        Err(Error::Damaged(why)) => {
            let aside = db.with_extension(format!("sqlite.damaged-{}", now()));
            eprintln!("deltos-healthd: {} is damaged ({why}); set aside as {} and started anew", db.display(), aside.display());
            if let Err(e) = std::fs::rename(&db, &aside) {
                eprintln!("deltos-healthd: cannot set it aside: {e}");
                std::process::exit(1);
            }
            for side in ["-journal", "-wal", "-shm"] {
                let _ = std::fs::remove_file(format!("{}{side}", db.display()));
            }
            Store::open(&db).unwrap_or_else(|e| fail(e))
        }
        Err(e) => fail(e),
    };
    let store = Arc::new(Mutex::new(store));
    deltos_supervise::notify("READY=1");
    {
        let store = Arc::clone(&store);
        deltos_supervise::watchdog("deltos-healthd", move || {
            store.lock().map_err(|_| "poisoned".to_string())?.health().map_err(|e| e.to_string())
        });
    }
    let units = Systemctl(systemctl);
    let mut watcher = Watcher::default();
    let mut last_roll = 0i64;
    loop {
        let t = now();
        let s = sample(t, &root, &state);
        let services = base_services(&apps);
        let events = watcher.look(t, &services, &units);
        {
            let mut st = store.lock().expect("store");
            if let Err(e) = st.record(&s) {
                eprintln!("deltos-healthd: {e}");
            }
            for e in &events {
                if let Err(err) = st.event(e) {
                    eprintln!("deltos-healthd: {err}");
                }
            }
            if t - last_roll >= 3600 {
                match st.roll_up(t) {
                    Ok(()) => last_roll = t,
                    Err(e) => eprintln!("deltos-healthd: {e}"),
                }
            }
        }
        std::thread::sleep(Duration::from_secs(interval.max(1)));
    }
}

fn usage(at: &str) -> ! {
    eprintln!("deltos-healthd: unexpected {at:?}\nusage: deltos-healthd [--db FILE] [--state DIR] [--apps DIR] [--root DIR] [--systemctl PROGRAM] [--interval SECONDS]");
    std::process::exit(2);
}

fn fail(e: Error) -> ! {
    eprintln!("deltos-healthd: {e}");
    std::process::exit(1);
}
