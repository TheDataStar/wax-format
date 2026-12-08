//! The kept history: written every minute, rolled up after two days,
//! forgotten after ninety, read in buckets, and a damaged file told apart.

use deltos_health::store::{Event, Sample, Store, FULL_HOURS, KEPT_DAYS};

fn s(t: i64, load: f64, used: u64, temp: f64) -> Sample {
    Sample {
        t,
        cpus: 4,
        load: Some(load),
        memory_total_bytes: Some(2 << 30),
        memory_used_bytes: Some(used),
        temperature_c: Some(temp),
        throttled: Some(false),
        storage_total_bytes: Some(32 << 30),
        storage_free_bytes: Some((20 << 30) - t as u64),
        uptime_seconds: Some(t as u64),
    }
}

#[test]
fn minutes_roll_up_into_hours_and_old_ones_are_forgotten() {
    let d = tempfile::tempdir().unwrap();
    let mut st = Store::open(&d.path().join("health.sqlite")).unwrap();
    let start = 1_800_000_000 - 1_800_000_000 % 3600;
    // three days of minutes
    let n = 3 * 24 * 60;
    for i in 0..n {
        let t = start + i * 60;
        st.record(&s(t, (i % 4) as f64, 1 << 30, 40.0 + (i % 10) as f64)).unwrap();
    }
    let now = start + n * 60;
    st.roll_up(now).unwrap();
    let (minutes, hours) = st.counts().unwrap();
    assert!(minutes <= FULL_HOURS * 60 + 60 && minutes >= FULL_HOURS * 60, "{minutes}");
    assert_eq!(minutes + hours * 60, n, "every minute is either kept or in an hour");
    // an hour stands for its minutes: average and extremes
    let h = st.history(start, 3600).unwrap();
    assert_eq!(h[0].t, start);
    assert_eq!((h[0].load, h[0].load_max, h[0].temperature_max_c), (Some(1.5), Some(3.0), Some(49.0)));
    assert_eq!(h[0].memory_used_bytes, Some(1 << 30));
    assert_eq!(h[0].storage_free_bytes, Some((20 << 30) - start as u64 - 59 * 60), "the least free in the hour");
    // the last day in 5-minute buckets: 288 points
    let day = st.history(now - 86400, 300).unwrap();
    assert_eq!(day.len(), 288);
    // ninety days on, all of it is gone
    st.event(&Event { t: now, service: "home".into(), event: "restarted".into(), detail: "watchdog".into() }).unwrap();
    st.roll_up(now + KEPT_DAYS * 86400 + 1).unwrap();
    assert_eq!(st.counts().unwrap(), (0, 0));
    assert!(st.events(0).unwrap().is_empty());
}

#[test]
fn deltd_reads_what_healthd_writes() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("health.sqlite");
    assert!(Store::open_read_only(&p).unwrap().is_none(), "no history yet");
    let st = Store::open(&p).unwrap();
    st.record(&s(1_800_000_000, 0.5, 1 << 29, 45.0)).unwrap();
    st.event(&Event { t: 1_800_000_000, service: "identity".into(), event: "stopped".into(), detail: "exit-code".into() }).unwrap();
    let r = Store::open_read_only(&p).unwrap().unwrap();
    assert_eq!(r.history(0, 60).unwrap().len(), 1);
    assert_eq!(r.events(0).unwrap()[0].detail, "exit-code");
    assert_eq!(r.newest().unwrap(), Some(1_800_000_000));
    assert!(r.record(&s(1, 0.0, 0, 0.0)).is_err(), "read only");
}

#[test]
fn a_damaged_history_is_told_apart() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("health.sqlite");
    std::fs::write(&p, vec![b'x'; 8192]).unwrap();
    assert!(matches!(Store::open(&p), Err(deltos_health::store::Error::Damaged(_))));
}

#[test]
fn a_summary_says_how_the_box_is_now_and_what_its_services_did_today() {
    let d = tempfile::tempdir().unwrap();
    let st = Store::open(&d.path().join("health.sqlite")).unwrap();
    let now = 1_800_000_000;
    assert_eq!(st.summary(now, 60).unwrap().running, false, "no readings yet");
    st.record(&s(now - 120, 2.0, 1 << 30, 50.0)).unwrap();
    st.record(&s(now - 60, 1.0, 1 << 29, 47.5)).unwrap();
    let ev = |t, service: &str, event: &str| Event { t, service: service.into(), event: event.into(), detail: String::new() };
    st.event(&ev(now - 2 * 86400, "home", "restarted")).unwrap();
    st.event(&ev(now - 3000, "home", "restarted")).unwrap();
    st.event(&ev(now - 2000, "identity", "stopped")).unwrap();
    st.event(&ev(now - 1000, "home", "stopped")).unwrap();
    st.event(&ev(now - 500, "home", "recovered")).unwrap();
    let m = st.summary(now, 60).unwrap();
    assert!(m.running);
    assert_eq!((m.load, m.temperature_c, m.memory_used_bytes), (Some(1.0), Some(47.5), Some(1 << 29)), "the newest reading");
    assert_eq!((m.restarts_today, m.stops_today), (1, 2));
    assert_eq!(m.stopped_now, vec!["identity".to_string()]);
    assert!(!st.summary(now + 600, 60).unwrap().running, "readings stopped");
}
