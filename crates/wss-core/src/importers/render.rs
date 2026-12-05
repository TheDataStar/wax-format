//! Saving a page as it looks once its scripts have run, through a headless
//! Chrome, Edge or Chromium already on the computer.
//!
//! Many sites send a nearly empty page and build its content with scripts
//! in the browser. A plain capture keeps that empty shell. With
//! [`crate::recipe::CrawlSettings::render_pages`] on, each page the crawl
//! fetches is also opened in a headless browser, its scripts are given time
//! to run, and what the page then holds (its DOM) is saved instead, without
//! its scripts, so it shows the same on a box with no network and does not
//! build itself a second time on top. Links, pictures and styles in the
//! saved page are followed and captured as usual.
//!
//! Not bundled: the browser is found as `$WSS_BROWSER`, else a Chrome, Edge
//! or Chromium in the usual places. Firefox has no way to hand back the
//! finished page from the command line, so it is not used.
//!
//! The browser runs with a fresh, empty profile in a temporary folder (none
//! of the person's sign-ins, cookies or extensions), no sound, and its
//! sandbox on, except when the program runs as root on Linux, where Chrome
//! refuses to start sandboxed (a container, a CI machine).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use url::Url;

/// Time given to a page's scripts, in the browser's own clock: timers run
/// ahead as soon as the page is idle, so a page that is done in half a
/// second takes half a second, and this only bounds pages that keep busy.
pub const SCRIPT_TIME_MS: u64 = 10_000;

/// `$WSS_BROWSER`, else a Chrome, Edge or Chromium in the usual places.
pub fn find_browser() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("WSS_BROWSER") {
        let p = PathBuf::from(p);
        return on_path(&p).or_else(|| p.is_file().then_some(p));
    }
    const NAMES: [&str; 8] = [
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
        "chrome",
        "microsoft-edge",
        "microsoft-edge-stable",
        "msedge",
    ];
    if let Some(p) = NAMES.iter().find_map(|n| on_path(Path::new(n))) {
        return Some(p);
    }
    let mut fixed: Vec<PathBuf> = vec![
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".into(),
        "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge".into(),
        "/Applications/Chromium.app/Contents/MacOS/Chromium".into(),
    ];
    for var in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
        if let Some(base) = std::env::var_os(var) {
            let base = PathBuf::from(base);
            fixed.push(base.join(r"Google\Chrome\Application\chrome.exe"));
            fixed.push(base.join(r"Microsoft\Edge\Application\msedge.exe"));
            fixed.push(base.join(r"Chromium\Application\chrome.exe"));
        }
    }
    fixed.into_iter().find(|p| p.is_file())
}

/// A browser's name for people: "Google Chrome", "Microsoft Edge", "Chromium".
pub fn browser_name(p: &std::path::Path) -> String {
    let s = p.to_string_lossy().to_ascii_lowercase();
    if s.contains("edge") {
        "Microsoft Edge".into()
    } else if s.contains("chromium") {
        "Chromium".into()
    } else if s.contains("chrome") {
        "Google Chrome".into()
    } else {
        p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }
}

/// `name` found as a file in a `PATH` folder (or itself, when it is a path).
fn on_path(name: &Path) -> Option<PathBuf> {
    if name.components().count() > 1 {
        return name.is_file().then(|| name.to_path_buf());
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).find_map(|dir| {
        let p = dir.join(name);
        if p.is_file() {
            return Some(p);
        }
        let exe = p.with_extension("exe");
        (cfg!(windows) && exe.is_file()).then_some(exe)
    })
}

/// A headless browser, with its own empty profile for the whole capture.
pub struct Renderer {
    browser: PathBuf,
    profile: tempfile::TempDir,
    timeout: Duration,
}

impl Renderer {
    /// `timeout` bounds one page, start to finish; a browser that has not
    /// answered by then is stopped.
    pub fn new(browser: PathBuf, timeout: Duration) -> std::io::Result<Renderer> {
        Ok(Renderer { browser, profile: tempfile::Builder::new().prefix("wss-browser").tempdir()?, timeout })
    }

    /// The page at `url` as it looks once its scripts have run, as HTML.
    pub fn render(&self, url: &Url) -> Result<String, String> {
        let mut cmd = Command::new(&self.browser);
        cmd.args(["--headless", "--disable-gpu", "--no-first-run", "--no-default-browser-check"])
            .args(["--disable-extensions", "--disable-sync", "--mute-audio", "--hide-scrollbars"])
            .args(["--disable-background-networking", "--disable-component-update", "--disable-default-apps"])
            .arg(format!("--user-data-dir={}", self.profile.path().display()))
            .arg(format!("--virtual-time-budget={SCRIPT_TIME_MS}"))
            .arg("--dump-dom");
        if running_as_root() {
            cmd.arg("--no-sandbox");
        }
        cmd.arg(url.as_str()).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = cmd.spawn().map_err(|e| format!("could not start {}: {e}", self.browser.display()))?;
        let mut out = child.stdout.take().expect("piped");
        let reader = std::thread::spawn(move || {
            let mut s = Vec::new();
            out.read_to_end(&mut s).map(|_| s)
        });
        let deadline = Instant::now() + self.timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break s,
                Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("the browser took longer than {} s to show the page", self.timeout.as_secs()));
                }
                Err(e) => return Err(format!("the browser stopped unexpectedly: {e}")),
            }
        };
        let bytes = reader.join().map_err(|_| "the browser's answer could not be read".to_string())?;
        let bytes = bytes.map_err(|e| format!("the browser's answer could not be read: {e}"))?;
        if !status.success() {
            return Err(format!("the browser could not show the page ({status})"));
        }
        let html = String::from_utf8_lossy(&bytes).into_owned();
        if !html.contains('<') {
            return Err("the browser showed nothing".into());
        }
        Ok(as_utf8(&html))
    }
}

/// The browser hands back UTF-8 whatever the page declared, so the saved
/// page says so first: the first charset a page declares is the one used.
fn as_utf8(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    const META: &str = "<meta charset=\"utf-8\">";
    match lower.find("<head") {
        Some(i) => match lower[i..].find('>') {
            Some(j) => {
                let at = i + j + 1;
                format!("{}{META}{}", &html[..at], &html[at..])
            }
            None => format!("{META}{html}"),
        },
        None => format!("{META}{html}"),
    }
}

#[cfg(target_os = "linux")]
fn running_as_root() -> bool {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with("Uid:")).map(|l| l.split_whitespace().nth(2) == Some("0")))
        .unwrap_or(false)
}

#[cfg(not(target_os = "linux"))]
fn running_as_root() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_saved_page_says_utf8_first() {
        assert_eq!(
            as_utf8("<html><head><meta charset=latin1><title>x</title></head></html>"),
            "<html><head><meta charset=\"utf-8\"><meta charset=latin1><title>x</title></head></html>"
        );
        assert_eq!(as_utf8("<p>x</p>"), "<meta charset=\"utf-8\"><p>x</p>");
    }

    #[test]
    fn a_missing_browser_is_said_in_words() {
        let r = Renderer::new("/nonexistent/chrome".into(), Duration::from_secs(5)).unwrap();
        let e = r.render(&Url::parse("http://example.org/").unwrap()).unwrap_err();
        assert!(e.starts_with("could not start"), "{e}");
    }
}
