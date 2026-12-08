//! deltd's own health check and its damaged-data check (Track E §23.5).
//!
//! The check is the one the base manifest declares (`system/apps/home.toml`:
//! `probe = "http"`, `/api/v1/status`): deltd asks itself over its own
//! plain listener, as any phone would, and feeds systemd's watchdog only
//! when an answer comes back. Not signed in, the answer is `401`: that
//! still shows the listener, the router and the API answering, without
//! depending on identityd (whose own watchdog is its own).

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::time::Duration;

/// Ask `GET /api/v1/status` of `addr` with `Host: host`, waiting at most
/// `wait` for each step. `Ok` for any answer from the API (200 or 401).
pub fn probe(addr: SocketAddr, host: &str, wait: Duration) -> Result<(), String> {
    let mut s = TcpStream::connect_timeout(&addr, wait).map_err(|e| format!("connect {addr}: {e}"))?;
    s.set_read_timeout(Some(wait)).ok();
    s.set_write_timeout(Some(wait)).ok();
    write!(s, "GET /api/v1/status HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nUser-Agent: deltd-health\r\n\r\n")
        .map_err(|e| format!("write: {e}"))?;
    let mut head = [0u8; 12];
    s.read_exact(&mut head).map_err(|e| format!("no answer: {e}"))?;
    match &head {
        b"HTTP/1.1 200" | b"HTTP/1.1 401" => Ok(()),
        h => Err(format!("answered {:?}", String::from_utf8_lossy(h))),
    }
}

/// Where deltd asks itself: its plain listener, on loopback when it listens
/// on every address.
pub fn probe_address(listen: SocketAddr) -> SocketAddr {
    let mut a = listen;
    if a.ip().is_unspecified() {
        a.set_ip(if a.is_ipv4() { std::net::Ipv4Addr::LOCALHOST.into() } else { std::net::Ipv6Addr::LOCALHOST.into() });
    }
    a
}

/// Why the SQLite file at `path` is damaged, if it is. A file that is not
/// there, or that fails for another reason, is not called damaged here:
/// opening it for real reports that.
pub fn damage(path: &Path) -> Option<String> {
    if !path.exists() {
        return None;
    }
    let c = match rusqlite::Connection::open(path) {
        Ok(c) => c,
        Err(e) if deltos_identity::damage::is_damage(&e) => return Some(e.to_string()),
        Err(_) => return None,
    };
    match c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)) {
        Err(e) if deltos_identity::damage::is_damage(&e) => return Some(e.to_string()),
        _ => {}
    }
    deltos_identity::damage::quick_check(&c).err()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn a_listener_that_never_answers_fails_the_check() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        // accepted by the kernel, never answered: a frozen deltd
        let e = probe(addr, "home.deltos.lan", Duration::from_millis(200)).unwrap_err();
        assert!(e.contains("no answer"), "{e}");
        drop(l);
        assert!(probe(addr, "home.deltos.lan", Duration::from_millis(200)).is_err());
    }

    #[test]
    fn an_answer_from_the_api_passes_and_any_other_fails() {
        for (answer, ok) in [("HTTP/1.1 401 Unauthorized\r\n\r\n", true), ("HTTP/1.1 200 OK\r\n\r\n", true), ("HTTP/1.1 500 Oops\r\n\r\n", false)] {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = l.local_addr().unwrap();
            let t = std::thread::spawn(move || {
                let (mut c, _) = l.accept().unwrap();
                // the request may come in more than one read
                let mut req = Vec::new();
                let mut b = [0u8; 512];
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = c.read(&mut b).unwrap();
                    if n == 0 {
                        break;
                    }
                    req.extend_from_slice(&b[..n]);
                }
                let req = String::from_utf8_lossy(&req).to_string();
                c.write_all(answer.as_bytes()).unwrap();
                req
            });
            assert_eq!(probe(addr, "home.deltos.lan", Duration::from_secs(2)).is_ok(), ok, "{answer}");
            let req = t.join().unwrap();
            assert!(req.starts_with("GET /api/v1/status HTTP/1.1\r\nHost: home.deltos.lan\r\n"), "{req}");
        }
    }

    #[test]
    fn every_address_is_asked_on_loopback() {
        assert_eq!(probe_address("0.0.0.0:80".parse().unwrap()), "127.0.0.1:80".parse().unwrap());
        assert_eq!(probe_address("10.42.0.1:80".parse().unwrap()), "10.42.0.1:80".parse().unwrap());
    }

    #[test]
    fn damaged_sqlite_is_told_from_missing_and_healthy() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("x.sqlite");
        assert_eq!(damage(&p), None);
        let c = rusqlite::Connection::open(&p).unwrap();
        c.execute_batch("CREATE TABLE t(a); INSERT INTO t VALUES (1);").unwrap();
        drop(c);
        assert_eq!(damage(&p), None);
        std::fs::write(&p, vec![7u8; 8192]).unwrap();
        assert!(damage(&p).is_some());
    }
}
