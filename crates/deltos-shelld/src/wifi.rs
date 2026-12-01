//! The Wi-Fi network the box joins for its own internet
//! (`docs/shelld.md` §3.7, `docs/box-network-plan.md` §3.3): the radios
//! listing, a scan, and the check before `join_network` that the interface
//! is a Wi-Fi radio on this box. The action itself is `deltos-net`'s, behind
//! the same checks as every network change.
//!
//! On a box shelld has no network of its own (`PrivateNetwork=yes`, Unix
//! sockets only), so it cannot reach a radio: [`Survey`] starts
//! `deltos-wifi-survey.service` or `deltos-wifi-scan@IF.service` and reads
//! what they wrote in `/run/deltos/wifi`. The browser rig and the tests run
//! `iw` and `ip` stand-ins directly instead ([`Iw`], `--iw`, `--ip`).

use std::path::PathBuf;
use std::process::Command;

use deltos_net::wifi::{parse_link, parse_scan, Link, Seen};
use serde_json::{json, Value};

/// What shelld asks of the box's Wi-Fi radios.
pub trait Radios: Send + Sync {
    /// Every Wi-Fi interface (`iw dev`).
    fn interfaces(&self) -> Result<Vec<String>, String>;
    /// Bring `interface` up and scan (`iw dev <if> scan`), as text; refused
    /// when it is not a Wi-Fi radio here.
    fn scan(&self, interface: &str) -> Result<String, String>;
    /// `iw dev <if> link`, as text.
    fn link(&self, interface: &str) -> Result<String, String>;
}

pub struct Iw {
    pub iw: PathBuf,
    pub ip: PathBuf,
}

impl Default for Iw {
    fn default() -> Self {
        Iw { iw: "iw".into(), ip: "ip".into() }
    }
}

fn run(program: &PathBuf, args: &[&str]) -> Result<String, String> {
    let o = Command::new(program).args(args).output().map_err(|e| format!("{}: {e}", program.display()))?;
    if !o.status.success() {
        let e = String::from_utf8_lossy(&o.stderr);
        return Err(format!("{} {}: {}", program.display(), args.join(" "), e.trim()));
    }
    Ok(String::from_utf8_lossy(&o.stdout).into_owned())
}

impl Radios for Iw {
    fn interfaces(&self) -> Result<Vec<String>, String> {
        Ok(interfaces_in(&run(&self.iw, &["dev"])?))
    }
    fn scan(&self, interface: &str) -> Result<String, String> {
        if !self.interfaces()?.iter().any(|i| i == interface) {
            return Err(format!("{interface} is not a Wi-Fi radio on this box"));
        }
        run(&self.ip, &["link", "set", "dev", interface, "up"])?;
        // a radio that is busy (still scanning, or just brought up) asks for
        // a moment; one more try, then the reason
        match run(&self.iw, &["dev", interface, "scan"]) {
            Ok(t) => Ok(t),
            Err(_) => {
                std::thread::sleep(std::time::Duration::from_secs(2));
                run(&self.iw, &["dev", interface, "scan"])
            }
        }
    }
    fn link(&self, interface: &str) -> Result<String, String> {
        deltos_net::wifi::check_interface(interface).map_err(|e| e.to_string())?;
        run(&self.iw, &["dev", interface, "link"])
    }
}

/// The radios through systemd units (a real box: see the module notes).
pub struct Survey {
    pub systemctl: PathBuf,
    /// `/run/deltos/wifi`
    pub dir: PathBuf,
}

impl Default for Survey {
    fn default() -> Self {
        Survey { systemctl: "systemctl".into(), dir: "/run/deltos/wifi".into() }
    }
}

impl Survey {
    /// Start `unit` and wait for it; the reason from `err` (a file in `dir`)
    /// when it fails.
    fn start(&self, unit: &str, err: &str) -> Result<(), String> {
        let o = Command::new(&self.systemctl)
            .args(["start", "--", unit])
            .output()
            .map_err(|e| format!("{}: {e}", self.systemctl.display()))?;
        if o.status.success() {
            return Ok(());
        }
        let why = std::fs::read_to_string(self.dir.join(err)).unwrap_or_default();
        let why = why.trim();
        Err(if why.is_empty() {
            format!("{unit} failed: {}", String::from_utf8_lossy(&o.stderr).trim())
        } else {
            why.to_string()
        })
    }
    fn read(&self, name: &str) -> Result<String, String> {
        std::fs::read_to_string(self.dir.join(name)).map_err(|e| format!("{}: {e}", self.dir.join(name).display()))
    }
}

/// A name the survey files may carry: an interface, and never `.` or `..`.
fn file_safe(interface: &str) -> Result<(), String> {
    deltos_net::wifi::check_interface(interface).map_err(|e| e.to_string())?;
    if interface.starts_with('.') {
        return Err(format!("{interface:?} is not a network interface name"));
    }
    Ok(())
}

fn interfaces_in(out: &str) -> Vec<String> {
    let mut v: Vec<String> = out
        .lines()
        .filter_map(|l| l.trim().strip_prefix("Interface "))
        .map(|s| s.trim().to_string())
        .filter(|s| file_safe(s).is_ok())
        .collect();
    v.sort();
    v.dedup();
    v
}

impl Radios for Survey {
    fn interfaces(&self) -> Result<Vec<String>, String> {
        self.start("deltos-wifi-survey.service", "radios.err")?;
        Ok(interfaces_in(&self.read("radios")?))
    }
    fn scan(&self, interface: &str) -> Result<String, String> {
        file_safe(interface)?;
        self.start(&format!("deltos-wifi-scan@{interface}.service"), &format!("scan-{interface}.err"))?;
        self.read(&format!("scan-{interface}"))
    }
    fn link(&self, interface: &str) -> Result<String, String> {
        // written by the survey `interfaces` has just run
        file_safe(interface)?;
        self.read(&format!("link-{interface}"))
    }
}

/// The `wifi` listing: each radio and what it does, the network joined (no
/// password) and how it is doing.
pub fn listing(radios: &dyn Radios, reg: &deltos_net::Registry, layout: &deltos_net::Layout) -> Result<Value, String> {
    let s = reg.settings().map_err(|e| e.to_string())?;
    let hotspot = match &s.mode {
        deltos_net::Mode::Hotspot { interface, .. } => Some(interface.clone()),
        deltos_net::Mode::Joined { .. } => None,
    };
    let joined = reg.wifi_uplink().map_err(|e| e.to_string())?;
    let ifs = radios.interfaces().unwrap_or_default();
    let list: Vec<Value> = ifs
        .iter()
        .map(|i| {
            let role = if hotspot.as_deref() == Some(i.as_str()) {
                "hotspot"
            } else if joined.as_ref().map(|w| w.interface == *i).unwrap_or(false) {
                "uplink"
            } else {
                "free"
            };
            json!({ "interface": i, "role": role })
        })
        .collect();
    let joined_v = joined.as_ref().map(|w| {
        let link: Option<Link> = radios.link(&w.interface).ok().as_deref().and_then(parse_link);
        let state = read_state(&layout.uplink_state());
        let connected = link.as_ref().map(|l| l.ssid == w.ssid).unwrap_or(false);
        json!({
            "interface": w.interface,
            "ssid": w.ssid,
            "security": w.security.as_str(),
            "connected": connected,
            "signal_dbm": link.as_ref().and_then(|l| l.signal_dbm),
            "freq_mhz": link.as_ref().and_then(|l| l.freq_mhz),
            // only while connected: a stale address would mislead
            "address": if connected { state.get("address").cloned() } else { None },
            "router": if connected { state.get("router").cloned() } else { None },
        })
    });
    Ok(json!({
        "radios": list,
        "hotspot_interface": hotspot,
        "joined": joined_v,
        "wired_uplink": s.uplink_interface,
        // a radio not running the hotspot: what joining needs (plan §3.3)
        "can_join": hotspot.is_some() && ifs.iter().any(|i| Some(i) != hotspot.as_ref()),
    }))
}

/// `uplink-state`, written by the DHCP client's event script: KEY=value lines.
fn read_state(p: &std::path::Path) -> std::collections::HashMap<String, String> {
    std::fs::read_to_string(p)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect()
}

/// The `wifi_scan` listing: networks the radio hears, strongest first.
pub fn scan(radios: &dyn Radios, interface: &str, hotspot: Option<&str>) -> Result<Value, String> {
    if hotspot == Some(interface) {
        return Err(format!("{interface} runs the box's own hotspot; joining another network needs a second Wi-Fi radio"));
    }
    // `Radios::scan` refuses a name that is not a Wi-Fi radio here (the
    // survey script itself on a box, so one scan needs one unit, not two)
    let seen: Vec<Seen> = parse_scan(&radios.scan(interface)?);
    Ok(json!({
        "interface": interface,
        "networks": seen.iter().map(|n| json!({
            "ssid": n.ssid,
            "signal_dbm": n.signal_dbm,
            "freq_mhz": n.freq_mhz,
            "security": n.security.map(|s| s.as_str()),
            "unsupported": n.unsupported,
        })).collect::<Vec<_>>(),
    }))
}

/// Before `join_network` is carried out: the interface is a Wi-Fi radio here.
pub fn check_radio(radios: &dyn Radios, interface: &str) -> Result<(), String> {
    if radios.interfaces()?.iter().any(|i| i == interface) {
        Ok(())
    } else {
        Err(format!("{interface} is not a Wi-Fi radio on this box"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A stand-in systemctl that does what the units would: writes the
    /// survey files, or fails a scan of wlan9 with a reason.
    fn survey(dir: &std::path::Path) -> Survey {
        let out = dir.join("wifi");
        std::fs::create_dir_all(&out).unwrap();
        let sc = dir.join("systemctl");
        std::fs::write(
            &sc,
            format!(
                r#"#!/bin/sh
[ "$1" = start ] && [ "$2" = -- ] || exit 9
O={o}
case "$3" in
deltos-wifi-survey.service)
  printf 'phy#1\n\tInterface wlan1\n\t\ttype managed\nphy#0\n\tInterface wlan0\n\tInterface ..\n' > $O/radios
  printf 'Connected to 02:00:00:00:01:00 (on wlan1)\n\tSSID: Hillside School\n\tfreq: 2437\n\tsignal: -48 dBm\n' > $O/link-wlan1 ;;
deltos-wifi-scan@wlan1.service)
  printf 'BSS 02:00:00:00:01:00(on wlan1)\n\tfreq: 2437\n\tsignal: -48.00 dBm\n\tSSID: Hillside School\n\tRSN:\t * Version: 1\n\t\t * Authentication suites: PSK\n' > $O/scan-wlan1 ;;
deltos-wifi-scan@wlan9.service)
  echo 'command failed: Network is down (-100)' > $O/scan-wlan9.err; exit 1 ;;
*) exit 5 ;;
esac
"#,
                o = out.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&sc, std::fs::Permissions::from_mode(0o755)).unwrap();
        Survey { systemctl: sc, dir: out }
    }

    #[test]
    fn the_survey_units_answer_for_a_shelld_with_no_network() {
        let d = tempfile::tempdir().unwrap();
        let s = survey(d.path());
        assert_eq!(s.interfaces().unwrap(), vec!["wlan0".to_string(), "wlan1".to_string()]);
        let l = parse_link(&s.link("wlan1").unwrap()).unwrap();
        assert_eq!(l.ssid, "Hillside School");
        let seen = parse_scan(&s.scan("wlan1").unwrap());
        assert_eq!(seen[0].ssid, "Hillside School");
        assert_eq!(s.scan("wlan9").unwrap_err(), "command failed: Network is down (-100)");
        // never a name that walks out of the folder, and systemctl never sees one
        assert!(s.scan("..").is_err());
        assert!(s.scan("wlan1/../x").is_err());
        assert!(s.link(".radios").is_err());
    }
}
