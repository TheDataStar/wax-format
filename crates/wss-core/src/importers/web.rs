//! Website capture: one start URL → pack (WSS spec importer B2, first cut).
//!
//! A polite, bounded, same-site crawl:
//!
//! * **Scope.** Pages are followed only on the start URL's own scheme, host
//!   and port, under its path prefix (by default the start URL's folder),
//!   and, when asked, from the site's sitemap within that prefix. Files a
//!   captured page needs to render (images, stylesheets, scripts, fonts) are
//!   fetched from anywhere on that same site, and from the recipe's named
//!   file hosts (kept under `_sites/<host>/`, their own robots.txt obeyed).
//!   No other site is contacted; references to them are left as they are
//!   and listed. A redirect to a sign-in page is not captured.
//! * **Scripts** can be left out: removed from pages (their `<noscript>`
//!   fallbacks shown) and not fetched.
//! * **Manners.** Every request names WSS in its `User-Agent`; `robots.txt`
//!   is read first and obeyed (its `Crawl-delay` can only slow the crawl
//!   down); requests are spaced by the recipe's delay.
//! * **Limits.** None by default: everything inside the part of the site is
//!   captured. `max_pages` URLs and `max_depth` links from the start page
//!   can be set. A trap guard always runs instead: addresses that look
//!   endless (one path with ever more query strings, a path that repeats a
//!   folder or grows past [`MAX_PATH_LEN`]) stop being followed. What a
//!   limit or the guard leaves out is reported, never dropped quietly.
//! * **Offline result.** After the crawl, every reference to a captured URL
//!   is rewritten to its pack path (root-relative, like zim2wax, since a pack
//!   is served at its own hostname's root, contract §8). The URL → pack path
//!   map goes in the import report.
//!
//! Not yet: re-crawls that ask the server what changed (B8), pages built by
//! scripts at view time (a headless browser), logins.

use super::licence::{self, Clues};
use super::render::{self, Renderer};
use super::{bare_mime, html_title, is_html_mime, Staged};
use crate::progress::{self, Event, Fetch, Observer, Phase};
use crate::recipe::{CrawlSettings, Recipe};
use crate::refs::{self, RefKind};
use crate::report::NoteKind;
use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::Path;
use std::io::{Read, Write};
use std::time::{Duration, Instant};
use url::Url;

/// What every request says it is. Names the tool so a site owner can find
/// out what visited and block it in robots.txt with `User-agent: wss`.
pub const USER_AGENT: &str = concat!("wss/", env!("CARGO_PKG_VERSION"), " (DeltOS Wax Service Shell; offline archive builder)");
/// The robots.txt group WSS answers to, besides `*`.
pub const ROBOTS_TOKEN: &str = "wss";
/// Largest page or stylesheet read (they are held whole to find their
/// links). Other files have no limit: big ones are streamed to disk.
pub const MAX_RESPONSE_BYTES: u64 = 256 * 1024 * 1024;

/// Longest page path followed. Real sites stay far below; a path that keeps
/// growing is a link loop (`a/b/a/b/…`).
pub const MAX_PATH_LEN: usize = 1024;
/// Most times one folder name may appear in a followed path.
pub const MAX_SEGMENT_REPEATS: usize = 3;
/// Most query-string versions of one path followed (`/calendar?month=…`).
/// Real listings (`?page=2`) stay well under it; a calendar or a filter
/// grid that makes up addresses as it goes does not.
pub const MAX_QUERY_VARIANTS: usize = 500;

/// The crawler's own guard against address spaces with no end. It replaces
/// a fixed page limit: a site of any size is captured, but a calendar that
/// links to next month forever is not.
#[derive(Default)]
struct TrapGuard {
    variants: HashMap<String, usize>,
}

impl TrapGuard {
    /// `Some(what)` names the address family when `url` should not be followed.
    fn check(&mut self, url: &Url) -> Option<String> {
        let path = url.path();
        let family = format!("{}{}", url.origin().ascii_serialization(), path);
        if path.len() > MAX_PATH_LEN {
            return Some(format!("{}…", &family[..family.len().min(80)]));
        }
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for seg in path.split('/').filter(|s| !s.is_empty()) {
            let n = counts.entry(seg).or_default();
            *n += 1;
            if *n > MAX_SEGMENT_REPEATS {
                return Some(format!("{}…", &family[..family.len().min(80)]));
            }
        }
        if url.query().is_some() {
            let n = self.variants.entry(family.clone()).or_default();
            *n += 1;
            if *n > MAX_QUERY_VARIANTS {
                return Some(format!("{family}?…"));
            }
        }
        None
    }
}

/// Parsed robots.txt rules for WSS.
#[derive(Debug, Default, Clone)]
pub struct Robots {
    /// (allow, path prefix). Longest match wins; allow wins ties.
    rules: Vec<(bool, String)>,
    pub crawl_delay: Option<Duration>,
    /// `Sitemap:` lines, which belong to no group.
    pub sitemaps: Vec<String>,
}

impl Robots {
    /// RFC 9309: use the most specific group naming WSS, else `*`.
    pub fn parse(text: &str) -> Robots {
        #[derive(Default)]
        struct Group {
            agents: Vec<String>,
            rules: Vec<(bool, String)>,
            delay: Option<Duration>,
        }
        let mut groups: Vec<Group> = Vec::new();
        let mut cur: Option<Group> = None;
        let mut last_was_agent = false;
        let mut sitemaps = Vec::new();
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or("").trim();
            let Some((k, v)) = line.split_once(':') else { continue };
            let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
            match k.as_str() {
                "user-agent" => {
                    if !last_was_agent {
                        if let Some(g) = cur.take() {
                            groups.push(g);
                        }
                        cur = Some(Group::default());
                    }
                    cur.get_or_insert_with(Group::default).agents.push(v.to_ascii_lowercase());
                    last_was_agent = true;
                }
                "allow" | "disallow" => {
                    last_was_agent = false;
                    if let Some(g) = cur.as_mut() {
                        if !v.is_empty() {
                            g.rules.push((k == "allow", v.to_string()));
                        }
                    }
                }
                "crawl-delay" => {
                    last_was_agent = false;
                    if let (Some(g), Ok(s)) = (cur.as_mut(), v.parse::<f64>()) {
                        if s.is_finite() && s >= 0.0 {
                            g.delay = Some(Duration::from_secs_f64(s.min(3600.0)));
                        }
                    }
                }
                "sitemap" => {
                    if !v.is_empty() {
                        sitemaps.push(v.to_string());
                    }
                }
                _ => last_was_agent = false,
            }
        }
        if let Some(g) = cur.take() {
            groups.push(g);
        }
        let pick = groups
            .iter()
            .find(|g| g.agents.iter().any(|a| a == ROBOTS_TOKEN))
            .or_else(|| groups.iter().find(|g| g.agents.iter().any(|a| a == "*")));
        match pick {
            Some(g) => Robots { rules: g.rules.clone(), crawl_delay: g.delay, sitemaps },
            None => Robots { sitemaps, ..Robots::default() },
        }
    }

    pub fn allows(&self, path: &str) -> bool {
        let mut best: Option<(usize, bool)> = None;
        for (allow, prefix) in &self.rules {
            let p = prefix.trim_end_matches('$');
            let matched = if prefix.ends_with('$') { path == p } else { path.starts_with(p) };
            if matched {
                let len = p.len();
                best = match best {
                    Some((l, a)) if l > len || (l == len && a) => Some((l, a)),
                    _ => Some((len, *allow)),
                };
            }
        }
        best.is_none_or(|(_, a)| a)
    }
}

/// The pack path a captured URL is stored at: its path without the leading
/// `/`, a folder URL as its `index.html`, and a query folded into the name
/// (an 8-hex hash) so `?page=2` is its own file.
pub fn pack_path(u: &Url) -> String {
    let mut p = zim2wax::paths::percent_decode(u.path().trim_start_matches('/'));
    if p.is_empty() || p.ends_with('/') {
        p.push_str("index.html");
    }
    if let Some(q) = u.query() {
        let h = Sha256::digest(q.as_bytes());
        let tag = format!("__q{:02x}{:02x}{:02x}{:02x}", h[0], h[1], h[2], h[3]);
        let (dir, file) = p.rsplit_once('/').map(|(d, f)| (format!("{d}/"), f.to_string())).unwrap_or((String::new(), p.clone()));
        p = match file.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() => format!("{dir}{stem}{tag}.{ext}"),
            _ => format!("{dir}{file}{tag}"),
        };
    }
    p
}

/// The URL with its fragment removed: what is fetched and remembered.
fn key(u: &Url) -> Url {
    let mut k = u.clone();
    k.set_fragment(None);
    k
}

fn same_site(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme() && a.host_str() == b.host_str() && a.port_or_known_default() == b.port_or_known_default()
}

/// Whether `u` is on one of the recipe's file hosts (`images.example.org`,
/// `https://cdn.example.org:8443`): the host, and the port when one is named.
fn on_file_host(u: &Url, hosts: &[String]) -> bool {
    let Some(h) = u.host_str() else { return false };
    hosts.iter().any(|x| {
        let x = x.trim();
        let parsed = if x.contains("://") { Url::parse(x) } else { Url::parse(&format!("https://{x}")) };
        match parsed {
            Ok(w) => {
                w.host_str().is_some_and(|wh| wh.eq_ignore_ascii_case(h))
                    && (!x.contains("://") && w.port().is_none() || w.port_or_known_default() == u.port_or_known_default())
            }
            Err(_) => false,
        }
    })
}

/// Where a file from a file host is kept: under `_sites/<host>/`, so it can
/// never take the place of the site's own files.
pub fn file_host_path(u: &Url) -> String {
    let host = match u.port() {
        Some(p) => format!("{}_{p}", u.host_str().unwrap_or("")),
        None => u.host_str().unwrap_or("").to_string(),
    };
    format!("_sites/{host}/{}", pack_path(u))
}

/// What a response really is when its label says nothing useful: a web page
/// served as plain text or bytes is still a web page.
fn sniff(mime: String, bytes: &[u8]) -> String {
    if matches!(mime.as_str(), "text/plain" | "application/octet-stream" | "") {
        let head = String::from_utf8_lossy(&bytes[..bytes.len().min(512)]).trim_start().to_ascii_lowercase();
        if head.starts_with("<!doctype html") || head.starts_with("<html") {
            return "text/html".into();
        }
    }
    mime
}

fn is_script_mime(mime: &str) -> bool {
    matches!(mime, "text/javascript" | "application/javascript" | "application/x-javascript" | "module" | "text/ecmascript" | "application/ecmascript")
}

/// Sitemap documents read at most, and page addresses taken from them.
const MAX_SITEMAPS: usize = 20;
const MAX_SITEMAP_URLS: usize = 50_000;

/// Every page address the site's sitemaps list (robots.txt's `Sitemap:`
/// lines, else `/sitemap.xml`), following sitemap indexes. Compressed
/// sitemaps are not read.
fn read_sitemaps(http: &Http, start: &Url, robots: &Robots) -> Vec<Url> {
    let mut docs: VecDeque<Url> = robots.sitemaps.iter().filter_map(|s| start.join(s).ok()).collect();
    if docs.is_empty() {
        let mut u = start.clone();
        u.set_path("/sitemap.xml");
        u.set_query(None);
        docs.push_back(u);
    }
    let mut read = 0;
    let mut urls = Vec::new();
    let mut seen = HashSet::new();
    while let Some(doc) = docs.pop_front() {
        if read >= MAX_SITEMAPS || urls.len() >= MAX_SITEMAP_URLS {
            break;
        }
        if !seen.insert(doc.to_string()) || doc.path().ends_with(".gz") {
            continue;
        }
        read += 1;
        let Ok(r) = http.get(&doc) else { continue };
        let mut text = String::new();
        r.into_reader().take(64 * 1024 * 1024).read_to_string(&mut text).ok();
        let index = text.contains("<sitemapindex");
        let mut rest = text.as_str();
        while let Some(a) = rest.find("<loc>") {
            rest = &rest[a + 5..];
            let Some(e) = rest.find("</loc>") else { break };
            let loc = rest[..e].trim().replace("&amp;", "&").replace("<![CDATA[", "").replace("]]>", "");
            rest = &rest[e..];
            // addresses are meant to be absolute; a relative one is read
            // against the sitemap's own address
            let Ok(u) = doc.join(loc.trim()) else { continue };
            if index {
                docs.push_back(u);
            } else if urls.len() < MAX_SITEMAP_URLS {
                urls.push(key(&u));
            }
        }
    }
    urls
}

/// HTTP access: through the environment's proxy, except for this machine.
struct Http {
    direct: ureq::Agent,
    proxied: ureq::Agent,
}

impl Http {
    fn new(timeout: Duration) -> Http {
        let base = || ureq::AgentBuilder::new().user_agent(USER_AGENT).timeout(timeout).redirects(5);
        Http { direct: base().build(), proxied: base().try_proxy_from_env(true).build() }
    }
    fn get(&self, u: &Url) -> std::result::Result<ureq::Response, String> {
        let local = matches!(u.host_str(), Some("localhost") | Some("127.0.0.1") | Some("[::1]") | Some("::1"));
        let agent = if local { &self.direct } else { &self.proxied };
        match agent.get(u.as_str()).call() {
            Ok(r) => Ok(r),
            Err(ureq::Error::Status(code, _)) => Err(format!("the server answered {code}")),
            Err(e) => Err(format!("could not be fetched: {e}")),
        }
    }
}

/// The folder a crawl stays inside when the recipe names none: the start
/// URL's own folder.
pub fn default_prefix(start: &Url) -> String {
    match start.path().rsplit_once('/') {
        Some((dir, _)) => format!("{dir}/"),
        None => "/".into(),
    }
}

/// Read the site's robots.txt: `(rules, whether the site has one)`.
fn fetch_robots(http: &Http, start: &Url) -> (Robots, bool) {
    let mut ru = start.clone();
    ru.set_path("/robots.txt");
    ru.set_query(None);
    ru.set_fragment(None);
    match http.get(&ru) {
        Ok(r) => {
            // A site that answers every address with its app's page (a
            // single-page app's fallback) sends HTML here: that is not a
            // robots.txt, so it sets no rules.
            let html = is_html_mime(&bare_mime(r.header("content-type").unwrap_or("")));
            let mut s = String::new();
            r.into_reader().take(512 * 1024).read_to_string(&mut s).ok();
            if html || s.trim_start().starts_with('<') {
                return (Robots::default(), false);
            }
            (Robots::parse(&s), true)
        }
        Err(_) => (Robots::default(), false), // no robots.txt: nothing is disallowed
    }
}

/// What a front end shows before a capture starts: what the site says about
/// itself and how the crawl will behave there. Nothing is stored.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Probe {
    /// The start URL as given (fragment removed).
    pub start_url: String,
    /// Where the start page really is, after redirects.
    pub final_url: String,
    /// The start page's `<title>`, when it is a web page.
    pub title: Option<String>,
    /// The start page's declared language, when well-formed.
    pub language: Option<String>,
    pub mime: String,
    /// The folder pages are followed inside.
    pub path_prefix: String,
    pub has_robots_txt: bool,
    /// Whether robots.txt lets WSS fetch the start page at all.
    pub start_allowed: bool,
    /// The site's own `Crawl-delay`, in milliseconds, when it states one.
    pub site_delay_ms: Option<u64>,
    /// The pause the crawl will really keep between requests.
    pub delay_ms: u64,
    /// Links on the start page the crawl would follow (in scope, allowed).
    pub links_in_scope: u64,
    /// Links on the start page to other sites (never contacted).
    pub links_elsewhere: u64,
    /// Pages the site's sitemap lists in the part of the site captured,
    /// when it has a sitemap that lists any.
    pub sitemap_pages: Option<u64>,
    /// Words the start page shows as the site sends it.
    pub words: u64,
    /// The start page shows almost nothing as sent, or says it needs
    /// JavaScript: its content is built by scripts in the browser.
    pub needs_scripts: bool,
    /// The browser that would save pages as they look, when one is found.
    pub browser: Option<String>,
    /// Words the start page shows once its scripts have run, when it needs
    /// scripts and a browser was found to try it.
    pub words_rendered: Option<u64>,
    /// What the start page, and the licence or about pages it links to,
    /// say about the licence and who made it (`importers::licence`). Only
    /// shown to the person; never applied for them.
    pub licence: Clues,
    /// When the start page cannot be fetched or is on another site.
    pub problem: Option<String>,
}

/// Whether a redirect target looks like a sign-in page, so the site check
/// can say so in plain words rather than "redirects to another site".
pub fn looks_like_sign_in(u: &Url) -> bool {
    let host = u.host_str().unwrap_or("").to_ascii_lowercase();
    let path = u.path().to_ascii_lowercase();
    host.starts_with("accounts.") || host.starts_with("login.") || host.starts_with("auth.") || host.starts_with("sso.")
        || ["/login", "/signin", "/sign-in", "/sign_in", "/auth", "/oauth", "/sso", "/users/sign_in", "/account/login"]
            .iter()
            .any(|p| path == *p || path.starts_with(&format!("{p}/")) || path.starts_with(&format!("{p}.")) || path.starts_with(&format!("{p}?")))
}

/// Check a site before capturing it: robots.txt and the start page only.
pub fn probe(start: &str, recipe: &Recipe) -> Result<Probe> {
    let start = key(&Url::parse(start.trim()).with_context(|| format!("{start:?} is not a web address"))?);
    if !matches!(start.scheme(), "http" | "https") {
        bail!("only http and https addresses can be captured, not {}", start.scheme());
    }
    let c = &recipe.crawl;
    let prefix = c.path_prefix.clone().unwrap_or_else(|| default_prefix(&start));
    let http = Http::new(Duration::from_secs(c.timeout_secs.max(1)));
    let (robots, has_robots_txt) = fetch_robots(&http, &start);
    let site_delay_ms = robots.crawl_delay.map(|d| d.as_millis() as u64);
    let mut p = Probe {
        start_url: start.to_string(),
        final_url: start.to_string(),
        title: None,
        language: None,
        mime: String::new(),
        path_prefix: prefix.clone(),
        has_robots_txt,
        start_allowed: robots.allows(start.path()),
        site_delay_ms,
        delay_ms: c.delay_ms.max(site_delay_ms.unwrap_or(0)),
        links_in_scope: 0,
        links_elsewhere: 0,
        sitemap_pages: None,
        words: 0,
        needs_scripts: false,
        browser: render::find_browser().map(|b| render::browser_name(&b)),
        words_rendered: None,
        licence: Clues::default(),
        problem: None,
    };
    if !p.start_allowed {
        p.problem = Some("the site's robots.txt asks crawlers not to fetch this page".into());
        return Ok(p);
    }
    let resp = match http.get(&start) {
        Ok(r) => r,
        Err(why) => {
            p.problem = Some(format!("the start page {why}"));
            return Ok(p);
        }
    };
    let final_url = Url::parse(resp.get_url()).map(|u| key(&u)).unwrap_or_else(|_| start.clone());
    p.final_url = final_url.to_string();
    let mime = bare_mime(resp.header("content-type").unwrap_or(""));
    p.mime = if mime.is_empty() { super::guess_mime(final_url.path()) } else { mime };
    if !same_site(&final_url, &start) || looks_like_sign_in(&final_url) {
        p.problem = Some(if looks_like_sign_in(&final_url) {
            format!("the site sends visitors to a sign-in page ({final_url}); pages behind a sign-in can't be captured")
        } else {
            format!("the start page redirects to another site, {final_url}")
        });
        return Ok(p);
    }
    let mut bytes = Vec::new();
    resp.into_reader().take(16 * 1024 * 1024).read_to_end(&mut bytes).ok();
    p.mime = sniff(std::mem::take(&mut p.mime), &bytes);
    let listed = read_sitemaps(&http, &final_url, &robots)
        .iter()
        .filter(|u| same_site(u, &start) && u.path().starts_with(&prefix) && !c.exclude.iter().any(|x| u.path().contains(x.as_str())))
        .count() as u64;
    p.sitemap_pages = (listed > 0).then_some(listed);
    if is_html_mime(&p.mime) {
        let text = String::from_utf8_lossy(&bytes);
        p.title = html_title(&text);
        p.language = super::html_lang(&text).filter(|l| super::valid_language(l));
        let mut rendered: Option<String> = None;
        let (words, asks) = refs::page_words(&text);
        p.words = words;
        p.needs_scripts = words < refs::FEW_WORDS || asks;
        if p.needs_scripts {
            if let Some(b) = render::find_browser() {
                let r = Renderer::new(b, Duration::from_secs(c.timeout_secs.max(1) + render::SCRIPT_TIME_MS / 1000 + 30))?;
                if let Ok(dom) = r.render(&final_url) {
                    p.words_rendered = Some(refs::page_words(&refs::strip_scripts_after_render(&dom)).0);
                    rendered = Some(dom);
                }
            }
        }
        // the start page itself (a "Home" link) is not a page to follow
        let mut seen = HashSet::from([start.to_string(), final_url.to_string()]);
        for (kind, raw) in refs::collect_html(&text) {
            let raw = raw.trim();
            if kind != RefKind::Link || raw.is_empty() || raw.starts_with('#') || raw.starts_with("javascript:") || raw.starts_with("mailto:") {
                continue;
            }
            let Ok(t) = final_url.join(raw) else { continue };
            if !matches!(t.scheme(), "http" | "https") || !seen.insert(key(&t).to_string()) {
                continue;
            }
            if !same_site(&t, &start) {
                p.links_elsewhere += 1;
            } else if t.path().starts_with(&prefix)
                && robots.allows(t.path())
                && !c.exclude.iter().any(|x| t.path().contains(x.as_str()))
            {
                p.links_in_scope += 1;
            }
        }
        // the licence: the start page first (as it looks, when it builds
        // itself), then up to two of its licence or about pages if it names
        // none packs allow
        let shown = rendered.as_deref().unwrap_or(&text);
        p.licence = licence::read_page(shown, &final_url);
        if p.licence.single().is_none() {
            let delay = Duration::from_millis(p.delay_ms);
            for page in licence::licence_pages(shown, &final_url).into_iter().filter(|u| robots.allows(u.path())).take(2) {
                std::thread::sleep(delay);
                if let Ok(Some(html)) = fetch_page(&http, &page) {
                    p.licence.add(licence::read_page(&html, &page));
                }
                if p.licence.single().is_some() {
                    break;
                }
            }
        }
    }
    Ok(p)
}

/// A page's HTML, when the address answers with a page on the same site.
fn fetch_page(http: &Http, u: &Url) -> std::result::Result<Option<String>, String> {
    let resp = http.get(u)?;
    let final_url = Url::parse(resp.get_url()).unwrap_or_else(|_| u.clone());
    if !same_site(&final_url, u) {
        return Ok(None);
    }
    let mime = bare_mime(resp.header("content-type").unwrap_or(""));
    let mut bytes = Vec::new();
    resp.into_reader().take(16 * 1024 * 1024).read_to_end(&mut bytes).ok();
    let mime = sniff(if mime.is_empty() { super::guess_mime(final_url.path()) } else { mime }, &bytes);
    Ok(is_html_mime(&mime).then(|| String::from_utf8_lossy(&bytes).into_owned()))
}

/// What one page the person names says about the licence and who made it:
/// for a site that states its licence on a page the site check did not
/// reach.
pub fn read_licence_page(address: &str, recipe: &Recipe) -> Result<Clues> {
    let u = Url::parse(address.trim()).with_context(|| format!("{address:?} is not a web address"))?;
    if !matches!(u.scheme(), "http" | "https") {
        bail!("only http and https addresses can be read, not {}", u.scheme());
    }
    let http = Http::new(Duration::from_secs(recipe.crawl.timeout_secs.max(1)));
    match fetch_page(&http, &u) {
        Ok(Some(html)) => Ok(licence::read_page(&html, &key(&u))),
        Ok(None) => bail!("{u} is not a page on that site"),
        Err(why) => bail!("{u}: {why}"),
    }
}

pub fn import(start: &str, recipe: &Recipe) -> Result<Staged> {
    import_observed(start, recipe, &progress::Silent)
}

/// [`import`], telling `obs` about every URL and stopping when it asks.
pub fn import_observed(start: &str, recipe: &Recipe, obs: &dyn Observer) -> Result<Staged> {
    import_inner(start, recipe, obs, None)
}

/// [`import_observed`], keeping its progress in the folder `work`: a
/// capture that is stopped, fails or is cut off (the computer turned off)
/// goes on from its last checkpoint the next time it is run with the same
/// start address and crawl settings, instead of fetching everything again.
/// With other settings it starts from the beginning. The caller removes
/// `work` once the pack is written.
pub fn import_kept(start: &str, recipe: &Recipe, obs: &dyn Observer, work: &Path) -> Result<Staged> {
    import_inner(start, recipe, obs, Some(work))
}

/// How often a kept capture writes its checkpoint (and always when it is
/// stopped).
const SAVE_EVERY: Duration = Duration::from_secs(20);

/// A kept capture's progress, as written to `work/capture.json`.
#[derive(Serialize, Deserialize)]
struct Checkpoint {
    version: u32,
    start: String,
    crawl: CrawlSettings,
    /// The staging area's row mark: rows after it were added after this
    /// checkpoint and are cut on resume.
    mark: i64,
    saved_at: u64,
    /// (URL, depth, is a picture or style rather than a link)
    queue: Vec<(String, usize, bool)>,
    seen: Vec<String>,
    trap: HashMap<String, usize>,
    trapped: BTreeMap<String, u64>,
    external: BTreeMap<String, u64>,
    scripts_left: u64,
    too_deep: u64,
    fetched: usize,
    done: u64,
    entry: Option<String>,
    origin_of: BTreeMap<String, String>,
    captured: u64,
    notes: crate::report::Notes,
    warnings: Vec<(String, u64)>,
    skipped: u64,
    url_map: BTreeMap<String, String>,
    facts: super::SourceFacts,
}

const CHECKPOINT_VERSION: u32 = 1;

/// What a kept capture had saved when it stopped, for a front end to offer
/// going on with it.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SavedCapture {
    pub start: String,
    /// Files saved so far (pages, pictures, …).
    pub captured: u64,
    /// Addresses still waiting.
    pub queued: u64,
    /// Seconds since 1970 when the checkpoint was written.
    pub saved_at: u64,
}

fn read_checkpoint(work: &Path) -> Option<Checkpoint> {
    let cp: Checkpoint = serde_json::from_slice(&std::fs::read(work.join("capture.json")).ok()?).ok()?;
    (cp.version == CHECKPOINT_VERSION).then_some(cp)
}

/// The capture kept in `work`, if there is one to go on with.
pub fn saved_capture(work: &Path) -> Option<SavedCapture> {
    read_checkpoint(work).map(|cp| SavedCapture { start: cp.start, captured: cp.captured, queued: cp.queue.len() as u64, saved_at: cp.saved_at })
}

/// Remove a kept capture's own files from `work`, and `work` itself when
/// that leaves it empty. Nothing else in the folder is touched.
pub fn forget_capture(work: &Path) {
    for f in ["capture.json", "capture.json.tmp", "staging.sqlite", "staging.sqlite-wal", "staging.sqlite-shm"] {
        let _ = std::fs::remove_file(work.join(f));
    }
    let files = work.join("files");
    if let Ok(rd) = std::fs::read_dir(&files) {
        for e in rd.flatten() {
            if e.file_name().to_string_lossy().ends_with(".bin") {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    let _ = std::fs::remove_dir(&files);
    let _ = std::fs::remove_dir(work);
}

fn write_checkpoint(work: &Path, cp: &Checkpoint) -> Result<()> {
    let tmp = work.join("capture.json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(cp)?)?;
    std::fs::rename(&tmp, work.join("capture.json"))?;
    Ok(())
}

fn import_inner(start: &str, recipe: &Recipe, obs: &dyn Observer, work: Option<&Path>) -> Result<Staged> {
    let start = Url::parse(start).with_context(|| format!("{start:?} is not a URL"))?;
    if !matches!(start.scheme(), "http" | "https") {
        bail!("only http and https URLs can be captured, not {}", start.scheme());
    }
    let c: &CrawlSettings = &recipe.crawl;
    let prefix = c.path_prefix.clone().unwrap_or_else(|| default_prefix(&start));
    let http = Http::new(Duration::from_secs(c.timeout_secs.max(1)));
    let renderer = if c.render_pages {
        let Some(browser) = render::find_browser() else {
            bail!(
                "saving pages as they look needs Chrome, Edge or Chromium, which was not found; install one (or set WSS_BROWSER to where it is), or turn \"Save pages as they look\" off"
            );
        };
        let per_page = Duration::from_secs(c.timeout_secs.max(1) * 2 + render::SCRIPT_TIME_MS / 1000 + 30);
        Some(Renderer::new(browser, per_page)?)
    } else {
        None
    };
    let (mut staged, resumed) = match work {
        None => (Staged::new("web")?, None),
        Some(w) => {
            std::fs::create_dir_all(w).with_context(|| format!("making {}", w.display()))?;
            let staging = crate::stage::Staging::open_kept(w)?;
            // the pace and the timeout may change between runs; what is
            // captured may not
            let same = |a: &CrawlSettings| CrawlSettings { delay_ms: 0, timeout_secs: 0, ..a.clone() };
            let cp = read_checkpoint(w).filter(|cp| cp.start == key(&start).as_str() && same(&cp.crawl) == same(c));
            staging.trim_after(cp.as_ref().map_or(0, |cp| cp.mark))?;
            (Staged::with_staging("web", staging)?, cp)
        }
    };

    obs.event(Event::Phase { phase: Phase::Checking });
    let (robots, _) = fetch_robots(&http, &start);
    progress::check(obs)?;
    obs.event(Event::Phase { phase: Phase::Capturing });
    let delay = Duration::from_millis(c.delay_ms).max(robots.crawl_delay.unwrap_or_default());

    let mut queue: VecDeque<(Url, usize, RefKind)> = VecDeque::from([(key(&start), 0, RefKind::Link)]);
    let mut seen: HashSet<String> = HashSet::from([key(&start).to_string()]);
    if c.use_sitemap && resumed.is_none() {
        for u in read_sitemaps(&http, &start, &robots) {
            let wanted = same_site(&u, &start)
                && u.path().starts_with(&prefix)
                && !c.exclude.iter().any(|x| u.path().contains(x.as_str()));
            if wanted && c.max_depth.is_none_or(|d| 1 <= d) && seen.insert(u.to_string()) {
                queue.push_back((u, 1, RefKind::Link));
            }
        }
        progress::check(obs)?;
    }
    // robots.txt of each file host, read when it is first needed
    let mut host_robots: BTreeMap<String, Robots> = BTreeMap::new();
    let mut scripts_left = 0u64;
    let mut too_deep = 0u64;
    let mut trap = TrapGuard::default();
    let mut trapped: BTreeMap<String, u64> = BTreeMap::new();
    let mut external: BTreeMap<String, u64> = BTreeMap::new();
    let mut fetched = 0usize;
    let mut last: Option<Instant> = None;
    let mut entry: Option<String> = None;
    // pack path → the URL it was fetched from, for the rewrite pass
    let mut origin_of: BTreeMap<String, Url> = BTreeMap::new();

    let mut done = 0u64;
    let mut captured = 0u64;
    if let Some(cp) = resumed {
        let kind = |resource: bool| if resource { RefKind::Resource } else { RefKind::Link };
        queue = cp.queue.into_iter().filter_map(|(u, d, r)| Some((Url::parse(&u).ok()?, d, kind(r)))).collect();
        seen = cp.seen.into_iter().collect();
        trap.variants = cp.trap;
        (trapped, external, scripts_left, too_deep, fetched, done, entry, captured) =
            (cp.trapped, cp.external, cp.scripts_left, cp.too_deep, cp.fetched, cp.done, cp.entry, cp.captured);
        origin_of = cp.origin_of.into_iter().filter_map(|(p, u)| Some((p, Url::parse(&u).ok()?))).collect();
        (staged.notes, staged.skipped, staged.url_map, staged.facts) = (cp.notes, cp.skipped, cp.url_map, cp.facts);
        for (code, n) in cp.warnings {
            staged.warnings.add(&code, n);
        }
        obs.event(Event::Resumed { captured, queued: queue.len() as u64 });
    }
    // Written between pages, so what it says always matches the staging
    // area up to its mark.
    macro_rules! checkpoint {
        () => {
            if let Some(w) = work {
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                write_checkpoint(w, &Checkpoint {
                    version: CHECKPOINT_VERSION,
                    start: key(&start).to_string(),
                    crawl: c.clone(),
                    mark: staged.staging.mark(),
                    saved_at: now,
                    queue: queue.iter().map(|(u, d, k)| (u.to_string(), *d, *k == RefKind::Resource)).collect(),
                    seen: seen.iter().cloned().collect(),
                    trap: trap.variants.clone(),
                    trapped: trapped.clone(),
                    external: external.clone(),
                    scripts_left,
                    too_deep,
                    fetched,
                    done,
                    entry: entry.clone(),
                    origin_of: origin_of.iter().map(|(p, u)| (p.clone(), u.to_string())).collect(),
                    captured,
                    notes: staged.notes.clone(),
                    warnings: staged.warnings.iter().map(|(k, v)| (k.to_string(), v)).collect(),
                    skipped: staged.skipped,
                    url_map: staged.url_map.clone(),
                    facts: staged.facts.clone(),
                })?;
            }
        };
    }
    let mut last_save = Instant::now();
    let report = |url: &Url, depth: usize, done: u64, queued: usize, result: Fetch| {
        obs.event(Event::Fetched { url: url.to_string(), depth, done, queued: queued as u64, result });
    };
    loop {
        if work.is_some() && last_save.elapsed() >= SAVE_EVERY {
            checkpoint!();
            last_save = Instant::now();
        }
        if let Err(e) = progress::check(obs) {
            checkpoint!();
            return Err(e);
        }
        let Some((url, depth, _)) = queue.pop_front() else { break };
        if let Some(limit) = c.max_pages.filter(|&m| fetched >= m) {
            let left = queue.len() as u64 + 1;
            obs.event(Event::LimitReached { limit, left });
            staged.skip_n(
                NoteKind::UncapturedPage,
                url.as_str(),
                format!("the page limit you set ({limit}) was reached; {left} queued URLs were not fetched"),
                left,
            );
            queue.clear();
            break;
        }
        done += 1;
        let home = same_site(&url, &start);
        let rules = if home {
            &robots
        } else {
            host_robots.entry(url.origin().ascii_serialization()).or_insert_with(|| fetch_robots(&http, &url).0)
        };
        if !rules.allows(url.path()) {
            const WHY: &str = "robots.txt asks crawlers not to fetch it";
            staged.skip(NoteKind::UncapturedPage, url.as_str(), WHY);
            report(&url, depth, done, queue.len(), Fetch::Skipped { reason: WHY.into() });
            continue;
        }
        if let Some(t) = last {
            let since = t.elapsed();
            if since < delay {
                std::thread::sleep(delay - since);
            }
        }
        last = Some(Instant::now());
        fetched += 1;
        let resp = match http.get(&url) {
            Ok(r) => r,
            Err(why) => {
                staged.skip(NoteKind::UncapturedPage, url.as_str(), why.clone());
                report(&url, depth, done, queue.len(), Fetch::Skipped { reason: why });
                continue;
            }
        };
        // Redirects were followed; store under where the content really is.
        let final_url = Url::parse(resp.get_url()).map(|u| key(&u)).unwrap_or_else(|_| url.clone());
        if final_url != url && looks_like_sign_in(&final_url) {
            if entry.is_none() && url == key(&start) {
                bail!("the site sends visitors to a sign-in page ({final_url}); pages behind a sign-in can't be captured");
            }
            let why = format!("the site sent us to a sign-in page ({final_url}); pages behind a sign-in are not captured");
            staged.skip(NoteKind::UncapturedPage, url.as_str(), why.clone());
            report(&url, depth, done, queue.len(), Fetch::Skipped { reason: why });
            continue;
        }
        let mime = bare_mime(resp.header("content-type").unwrap_or(""));
        let mime = if mime.is_empty() { super::guess_mime(final_url.path()) } else { mime };
        let mut reader = resp.into_reader();
        let mut bytes = Vec::new();
        (&mut reader).take(crate::stage::FILE_AT).read_to_end(&mut bytes).ok();
        let mime = sniff(mime, &bytes);
        // A big file that is not a page or a stylesheet (a video, say) goes
        // straight to disk: its size is limited only by the disk.
        let mut big: Option<std::path::PathBuf> = None;
        let mut size = bytes.len() as u64;
        if size == crate::stage::FILE_AT {
            if is_html_mime(&mime) || mime == "text/css" {
                (&mut reader).take(MAX_RESPONSE_BYTES + 1 - size).read_to_end(&mut bytes).ok();
                size = bytes.len() as u64;
                if size > MAX_RESPONSE_BYTES {
                    const WHY: &str = "a page or stylesheet larger than 256 MiB, too big to read for its links";
                    staged.skip(NoteKind::UncapturedPage, url.as_str(), WHY);
                    report(&url, depth, done, queue.len(), Fetch::Skipped { reason: WHY.into() });
                    continue;
                }
            } else {
                let (mut f, file) = staged.staging.spool()?;
                f.write_all(&bytes)?;
                match std::io::copy(&mut reader, &mut f) {
                    Ok(rest) => size += rest,
                    Err(e) => {
                        let why = format!("the download broke off after {size} bytes ({e})");
                        staged.skip(NoteKind::UncapturedPage, url.as_str(), why.clone());
                        report(&url, depth, done, queue.len(), Fetch::Skipped { reason: why });
                        continue;
                    }
                }
                bytes = Vec::new();
                big = Some(file);
            }
        }
        let stays = if home { same_site(&final_url, &start) } else { on_file_host(&final_url, &c.file_hosts) };
        if !stays {
            let why = format!("redirects off the site, to {final_url}");
            staged.skip(NoteKind::UncapturedPage, url.as_str(), why.clone());
            report(&url, depth, done, queue.len(), Fetch::Skipped { reason: why });
            continue;
        }
        if c.leave_out_scripts && is_script_mime(&mime) {
            const WHY: &str = "a script, and you chose to leave scripts out";
            staged.skip(NoteKind::LeftOut, url.as_str(), WHY);
            report(&url, depth, done, queue.len(), Fetch::Skipped { reason: WHY.into() });
            continue;
        }
        // Saved as it looks: the finished page, without the scripts that
        // built it (they would build it again on top). A page the browser
        // cannot show is kept as the site sent it, scripts and all.
        let mut rendered = false;
        if let (Some(r), true) = (&renderer, home && is_html_mime(&mime)) {
            match r.render(&final_url) {
                Ok(dom) => {
                    bytes = refs::strip_scripts_after_render(&dom).into_bytes();
                    rendered = true;
                }
                Err(why) => staged.note(NoteKind::NotRendered, url.as_str(), why),
            }
        }
        if c.leave_out_scripts && !rendered && is_html_mime(&mime) {
            let (page, n) = refs::strip_scripts(&String::from_utf8_lossy(&bytes));
            scripts_left += n as u64;
            bytes = page.into_bytes();
        }
        let path = if home { pack_path(&final_url) } else { file_host_path(&final_url) };
        let from = url.to_string();
        if final_url != url {
            let alias = pack_path(&url);
            if alias != path && staged.check_path(&from, &alias).is_some() {
                staged.staging.add_redirect(&alias, &path, None)?;
            }
            seen.insert(final_url.to_string());
        }
        if staged.staging.contains(&path)? {
            staged.url_map.insert(from, path.clone());
            report(&url, depth, done, queue.len(), Fetch::Duplicate { path });
            continue;
        }
        let title = is_html_mime(&mime).then(|| html_title(&String::from_utf8_lossy(&bytes))).flatten();
        let notes_before = staged.notes.notes.len();
        let kept = match &big {
            Some(file) => staged.stage_big_file(&from, &path, &mime, file)?,
            None => staged.stage_file(&from, &path, &mime, title.as_deref(), &bytes)?,
        };
        if !kept {
            let reason = staged.notes.notes.get(notes_before).map(|n| format!("{}: {}", n.kind.plain(), n.detail));
            let reason = reason.unwrap_or_else(|| "not carried".into());
            report(&url, depth, done, queue.len(), Fetch::Skipped { reason });
            continue;
        }
        staged.url_map.insert(from.clone(), path.clone());
        if final_url.as_str() != from {
            staged.url_map.insert(final_url.to_string(), path.clone());
        }
        origin_of.insert(path.clone(), final_url.clone());
        if entry.is_none() {
            entry = Some(path.clone());
            staged.facts.name = title.clone();
            if is_html_mime(&mime) {
                staged.facts.languages =
                    super::html_lang(&String::from_utf8_lossy(&bytes)).filter(|l| super::valid_language(l));
            }
        }

        // Follow what this capture references.
        let found: Vec<(RefKind, String)> = if is_html_mime(&mime) {
            refs::collect_html(&String::from_utf8_lossy(&bytes))
        } else if mime == "text/css" {
            refs::collect_css(&String::from_utf8_lossy(&bytes)).into_iter().map(|u| (RefKind::Resource, u)).collect()
        } else {
            vec![]
        };
        for (kind, raw) in found {
            let raw = raw.trim();
            if raw.is_empty() || raw.starts_with('#') || raw.starts_with("data:") || raw.starts_with("javascript:") || raw.starts_with("mailto:") {
                continue;
            }
            let Ok(target) = final_url.join(raw) else { continue };
            if !matches!(target.scheme(), "http" | "https") {
                continue;
            }
            let elsewhere = !same_site(&target, &start);
            if elsewhere && !(kind == RefKind::Resource && on_file_host(&target, &c.file_hosts)) {
                *external.entry(target.origin().ascii_serialization()).or_default() += 1;
                continue;
            }
            let target = key(&target);
            let in_scope = match kind {
                RefKind::Link => target.path().starts_with(&prefix),
                RefKind::Resource => true,
            };
            if !in_scope || c.exclude.iter().any(|x| target.path().contains(x.as_str())) {
                continue;
            }
            if seen.contains(target.as_str()) {
                continue;
            }
            if kind == RefKind::Link && c.max_depth.is_some_and(|d| depth >= d) {
                seen.insert(target.to_string());
                too_deep += 1;
                continue;
            }
            if kind == RefKind::Link {
                if let Some(why) = trap.check(&target) {
                    seen.insert(target.to_string());
                    *trapped.entry(why).or_default() += 1;
                    continue;
                }
            }
            if seen.insert(target.to_string()) {
                let next_depth = if kind == RefKind::Link { depth + 1 } else { depth };
                queue.push_back((target, next_depth, kind));
            }
        }
        captured += 1;
        report(&url, depth, done, queue.len(), Fetch::Captured { path, mime, bytes: size });
    }
    // The crawl is done and kept; the rest (notes, links pointed at the
    // pack, the build) is done on a copy, so a stop from here on goes on
    // from this point without fetching anything again.
    if work.is_some() {
        checkpoint!();
        staged.staging = staged.staging.fork_temp()?;
    }

    if entry.is_none() {
        bail!("nothing was captured from {start}; see the notes for why");
    }
    if too_deep > 0 {
        let d = c.max_depth.unwrap_or_default();
        staged.skip_n(
            NoteKind::UncapturedPage,
            "pages further from the start page",
            format!("{too_deep} pages more than {d} clicks from the start page were not followed, as you set"),
            too_deep,
        );
    }
    for (what, n) in trapped {
        staged.skip_n(
            NoteKind::UncapturedPage,
            &what,
            format!("{n} addresses under {what} were not followed: they look like an endless set the site makes up as you go (a calendar, filters, repeated folders)"),
            n,
        );
    }
    if scripts_left > 0 {
        staged.note_n(
            NoteKind::LeftOut,
            "scripts inside pages",
            format!("{scripts_left} scripts were taken out of the pages, as you chose; pages that need them to show their content will look empty"),
            scripts_left,
        );
    }
    for (origin, n) in &external {
        staged.note_n(
            NoteKind::ExternalReference,
            origin.as_str(),
            format!("{n} references to another site were left as they are; WSS does not contact other sites"),
            *n,
        );
    }

    // Point every captured reference at its pack path.
    progress::check(obs)?;
    obs.event(Event::Phase { phase: Phase::Linking });
    let captured: BTreeMap<String, String> =
        staged.url_map.iter().filter(|(_, p)| !p.is_empty()).map(|(u, p)| (u.clone(), p.clone())).collect();
    for (path, base) in &origin_of {
        let Some(item) = staged.staging.get(path)? else { continue };
        let crate::stage::Body::Data { bytes, .. } = item.body else { continue };
        let mime = item.mime.unwrap_or_default();
        let mut f = |_: RefKind, raw: &str| -> Option<String> {
            let t = base.join(raw.trim()).ok()?;
            let frag = t.fragment().map(|f| format!("#{f}")).unwrap_or_default();
            let p = captured.get(key(&t).as_str())?;
            Some(format!("{}{frag}", zim2wax::paths::href_for(p)))
        };
        let new = if is_html_mime(&mime) {
            refs::rewrite_html(&String::from_utf8_lossy(&bytes), &mut f)
        } else if mime == "text/css" {
            refs::rewrite_css(&String::from_utf8_lossy(&bytes), &mut f)
        } else {
            continue;
        };
        if new.as_bytes() != bytes.as_slice() {
            staged.staging.replace_bytes(path, new.as_bytes())?;
        }
    }
    staged.url_map.retain(|_, p| !p.is_empty());
    staged.facts.entry_point = entry;
    Ok(staged)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn robots_groups_and_longest_match() {
        let r = Robots::parse("User-agent: *\nDisallow: /\n\nUser-agent: wss\nUser-agent: other\nDisallow: /private/\nAllow: /private/ok\nCrawl-delay: 2\n");
        assert!(r.allows("/docs/a"));
        assert!(!r.allows("/private/x"));
        assert!(r.allows("/private/ok.html"));
        assert_eq!(r.crawl_delay, Some(Duration::from_secs(2)));
        let star = Robots::parse("User-agent: *\nDisallow: /tmp\n");
        assert!(!star.allows("/tmp/x") && star.allows("/a"));
        assert!(Robots::parse("").allows("/anything"));
    }

    #[test]
    fn urls_map_to_pack_paths() {
        let p = |s: &str| pack_path(&Url::parse(s).unwrap());
        assert_eq!(p("http://h/"), "index.html");
        assert_eq!(p("http://h/docs/"), "docs/index.html");
        assert_eq!(p("http://h/docs/a%20b.html"), "docs/a b.html");
        assert_eq!(p("http://h/about"), "about");
        let q = p("http://h/list.html?page=2");
        assert!(q.starts_with("list__q") && q.ends_with(".html"), "{q}");
        assert_ne!(q, p("http://h/list.html?page=3"));
    }
}
