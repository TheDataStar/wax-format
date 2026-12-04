//! Looking through a finished pack: every file in it, and every problem a
//! person should know about before the pack goes to a box.
//!
//! Three sources, each read, never guessed:
//!
//! * **The pack itself** (`wax_core::WaxReader`): what is in it.
//! * **The import report** (`<pack>.wss-report.json`, written by `wss-core`
//!   beside the pack while building): every source item not carried, with
//!   the reason in plain words.
//! * **A link check over the pack's own pages**: every link and every file a
//!   page loads, resolved the way the pack zone will serve it (root-relative
//!   at the pack's own host, contract §8). A link to a path the pack does not
//!   hold is *broken*; a link to another site is *elsewhere* and will not
//!   open offline. Each is listed with the pages that hold it, so the person
//!   can open one and see.

use anyhow::{Context, Result};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::Path;
use wax_core::WaxReader;
use wss_core::refs::{self, RefKind};

/// Pages listed per broken link or other site; the count stays exact.
pub const PAGES_PER_ITEM: usize = 20;
/// Problem rows kept per group; the count stays exact.
pub const ROWS_PER_GROUP: usize = 2000;

/// What a file is, for the list's filter and icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    Page,
    Picture,
    Style,
    Script,
    Font,
    Document,
    Media,
    /// A second name for another file (a redirect the site had).
    Alias,
    Other,
}

pub fn file_kind(mime: &str) -> FileKind {
    let m = mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    match m.as_str() {
        "text/html" | "application/xhtml+xml" => FileKind::Page,
        "text/css" => FileKind::Style,
        "text/javascript" | "application/javascript" | "application/x-javascript" | "module" => FileKind::Script,
        "application/pdf" | "application/epub+zip" | "text/plain" => FileKind::Document,
        _ if m.starts_with("image/") => FileKind::Picture,
        _ if m.starts_with("font/") || m.contains("font") => FileKind::Font,
        _ if m.starts_with("audio/") || m.starts_with("video/") || m == "application/ogg" => FileKind::Media,
        _ => FileKind::Other,
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct FileRow {
    pub path: String,
    pub title: Option<String>,
    pub mime: Option<String>,
    pub kind: FileKind,
    /// Size before compression.
    pub bytes: u64,
    /// Size stored in the pack.
    pub stored: u64,
    pub redirect_to: Option<String>,
    /// Made by the builder (contents pages, the generated icon), not the source.
    pub generated: bool,
}

/// Every file in the pack, in path order.
pub fn files(pack: &Path) -> Result<Vec<FileRow>> {
    let r = WaxReader::open(pack).with_context(|| format!("opening {}", pack.display()))?;
    let mut v = Vec::new();
    for e in r.entries() {
        let e = e?;
        if e.is_tombstone() {
            continue;
        }
        let kind = if e.is_redirect() { FileKind::Alias } else { file_kind(e.mime.as_deref().unwrap_or("")) };
        v.push(FileRow {
            generated: e.path.starts_with("_assets/"),
            path: e.path,
            title: e.title,
            mime: e.mime,
            kind,
            bytes: e.uncompressed_length,
            stored: e.length,
            redirect_to: e.redirect_to,
        });
    }
    Ok(v)
}

/// One item the build did not carry, from the import report.
#[derive(Debug, Clone, Serialize)]
pub struct NotCarried {
    pub item: String,
    pub detail: String,
}

/// A link inside the pack that leads nowhere, or another site linked to.
#[derive(Debug, Clone, Serialize)]
pub struct Linked {
    /// The pack path that is missing, or the other site's origin.
    pub target: String,
    /// How many references in all.
    pub count: u64,
    /// Pages that hold it (at most [`PAGES_PER_ITEM`]).
    pub pages: Vec<String>,
    /// True when what is missing is a file a page needs to show properly
    /// (a picture, a style), not a link to follow.
    pub resource: bool,
}

/// A page that shows almost nothing on its own.
#[derive(Debug, Clone, Serialize)]
pub struct QuietPage {
    pub path: String,
    pub words: u64,
    /// The page says it needs JavaScript.
    pub asks_for_scripts: bool,
}

/// Fewer words than this and a page is listed as showing almost nothing.
pub const FEW_WORDS: u64 = 8;

/// What a page says when it cannot work without scripts.
const NEEDS_SCRIPTS: [&str; 6] = [
    "enable javascript",
    "javascript is required",
    "requires javascript",
    "turn on javascript",
    "javascript to run this app",
    "javascript must be enabled",
];

/// How many words a page shows, and whether it says it needs scripts.
pub fn page_words(html: &str) -> (u64, bool) {
    let text = wax_core::text::html_to_text(html);
    // what the page says, plus what it says only to a browser without scripts
    let mut said = text.to_lowercase();
    let raw = html.to_lowercase();
    let mut rest = raw.as_str();
    while let Some(a) = rest.find("<noscript") {
        rest = &rest[a..];
        let end = rest.find("</noscript").unwrap_or(rest.len());
        said.push(' ');
        said.push_str(&rest[..end]);
        rest = &rest[end..];
    }
    (text.split_whitespace().count() as u64, NEEDS_SCRIPTS.iter().any(|p| said.contains(p)))
}

#[derive(Debug, Clone, Serialize)]
pub struct Group<T> {
    /// `wss_core::report::NoteKind` in snake case, or `broken_link`.
    pub kind: String,
    pub count: u64,
    pub rows: Vec<T>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Review {
    pub pages_checked: u64,
    /// Items the build did not carry, grouped by reason, from the report.
    pub not_carried: Vec<Group<NotCarried>>,
    /// Links and files inside the pack that lead nowhere.
    pub broken: Group<Linked>,
    /// Other sites the pages link to, most-linked first.
    pub elsewhere: Group<Linked>,
    /// Pages that show almost nothing without their scripts, or say they
    /// need them: built in the browser, so the capture holds an empty shell.
    pub quiet: Group<QuietPage>,
    /// Whether the import report was there to read.
    pub has_report: bool,
}

/// Resolve `raw` as a page at `from` refers to it. `Ok(Some(path))` is a
/// path inside the pack (empty for the pack's root); `Err(origin)` another
/// site; `Ok(None)` nothing to check (an anchor, `data:`, `mailto:`, …).
pub fn resolve(from: &str, raw: &str) -> std::result::Result<Option<String>, String> {
    let raw = raw.trim();
    let lower = raw.to_ascii_lowercase();
    if raw.is_empty()
        || raw.starts_with('#')
        || ["data:", "javascript:", "mailto:", "tel:", "blob:", "about:", "sms:"].iter().any(|s| lower.starts_with(s))
    {
        return Ok(None);
    }
    let base = url::Url::parse("http://pack.invalid/").expect("a base URL");
    let page = base.join(&encode_path(from)).unwrap_or_else(|_| base.clone());
    let Ok(u) = page.join(raw) else { return Ok(None) };
    if u.host_str() != Some("pack.invalid") || u.scheme() != "http" {
        return match u.scheme() {
            "http" | "https" => Err(u.origin().ascii_serialization()),
            _ => Ok(None),
        };
    }
    let p = u.path().trim_start_matches('/');
    Ok(Some(percent_encoding::percent_decode_str(p).decode_utf8_lossy().into_owned()))
}

fn encode_path(p: &str) -> String {
    const SET: &percent_encoding::AsciiSet =
        &percent_encoding::CONTROLS.add(b' ').add(b'"').add(b'#').add(b'<').add(b'>').add(b'?').add(b'`').add(b'{').add(b'}').add(b'%');
    percent_encoding::utf8_percent_encode(p, SET).to_string()
}

fn add(map: &mut BTreeMap<String, Linked>, target: String, page: &str, resource: bool) {
    let e = map.entry(target.clone()).or_insert_with(|| Linked { target, count: 0, pages: Vec::new(), resource });
    e.count += 1;
    e.resource |= resource;
    if e.pages.len() < PAGES_PER_ITEM && !e.pages.iter().any(|p| p == page) {
        e.pages.push(page.to_string());
    }
}

/// Check every page in `pack`, and read `report` (the import report) when
/// there is one.
pub fn review(pack: &Path, report: Option<&Path>) -> Result<Review> {
    let r = WaxReader::open(pack).with_context(|| format!("opening {}", pack.display()))?;
    let entry_point = r.manifest().get("entry_point").cloned().unwrap_or_default();
    let mut broken: BTreeMap<String, Linked> = BTreeMap::new();
    let mut elsewhere: BTreeMap<String, Linked> = BTreeMap::new();
    let mut pages_checked = 0u64;
    let mut quiet: Vec<QuietPage> = Vec::new();
    let pages: Vec<String> = r
        .entries()
        .filter_map(|e| e.ok())
        .filter(|e| !e.is_tombstone() && !e.is_redirect() && file_kind(e.mime.as_deref().unwrap_or("")) == FileKind::Page)
        .map(|e| e.path)
        .collect();
    for page in &pages {
        let Ok(bytes) = r.read(page) else { continue };
        pages_checked += 1;
        let html = String::from_utf8_lossy(&bytes);
        let (words, asks_for_scripts) = page_words(&html);
        if words < FEW_WORDS || asks_for_scripts {
            quiet.push(QuietPage { path: page.clone(), words, asks_for_scripts });
        }
        for (kind, raw) in refs::collect_html(&html) {
            let resource = kind == RefKind::Resource;
            match resolve(page, &raw) {
                Ok(None) => {}
                Ok(Some(p)) if p.is_empty() => {
                    if entry_point.is_empty() {
                        add(&mut broken, "/".into(), page, resource);
                    }
                }
                Ok(Some(p)) => {
                    let found = r.contains(&p).unwrap_or(false)
                        || (p.ends_with('/') && r.contains(&format!("{p}index.html")).unwrap_or(false));
                    if !found {
                        add(&mut broken, p, page, resource);
                    }
                }
                Err(origin) => add(&mut elsewhere, origin, page, resource),
            }
        }
    }

    let group = |kind: &str, m: BTreeMap<String, Linked>| {
        let mut rows: Vec<Linked> = m.into_values().collect();
        rows.sort_by(|a, b| b.resource.cmp(&a.resource).then(b.count.cmp(&a.count)).then(a.target.cmp(&b.target)));
        let count = rows.len() as u64;
        rows.truncate(ROWS_PER_GROUP);
        Group { kind: kind.into(), count, rows }
    };

    let mut not_carried = Vec::new();
    let mut has_report = false;
    if let Some(rep) = report.filter(|p| p.is_file()) {
        has_report = true;
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(rep)?)
            .with_context(|| format!("reading {}", rep.display()))?;
        let counts = v["notes"]["counts"].as_object().cloned().unwrap_or_default();
        let mut by_kind: BTreeMap<String, Vec<NotCarried>> = BTreeMap::new();
        for n in v["notes"]["notes"].as_array().into_iter().flatten() {
            let kind = n["kind"].as_str().unwrap_or("").to_string();
            if kind == "external_reference" {
                continue; // the link check lists these with their pages
            }
            let rows = by_kind.entry(kind).or_default();
            if rows.len() < ROWS_PER_GROUP {
                rows.push(NotCarried {
                    item: n["item"].as_str().unwrap_or("").to_string(),
                    detail: n["detail"].as_str().unwrap_or("").to_string(),
                });
            }
        }
        for (kind, rows) in by_kind {
            let count = counts.get(&kind).and_then(|c| c.as_u64()).unwrap_or(rows.len() as u64);
            not_carried.push(Group { kind, count, rows });
        }
    }

    quiet.sort_by(|a, b| b.asks_for_scripts.cmp(&a.asks_for_scripts).then(a.words.cmp(&b.words)).then(a.path.cmp(&b.path)));
    let quiet_count = quiet.len() as u64;
    quiet.truncate(ROWS_PER_GROUP);
    Ok(Review {
        quiet: Group { kind: "almost_empty".into(), count: quiet_count, rows: quiet },
        pages_checked,
        not_carried,
        broken: group("broken_link", broken),
        elsewhere: group("external_reference", elsewhere),
        has_report,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_resolve_as_the_pack_zone_serves_them() {
        assert_eq!(resolve("guide/birds/robin.html", "../img/a.png"), Ok(Some("guide/img/a.png".into())));
        assert_eq!(resolve("guide/index.html", "/guide/css/s.css"), Ok(Some("guide/css/s.css".into())));
        assert_eq!(resolve("guide/index.html", "birds/"), Ok(Some("guide/birds/".into())));
        assert_eq!(resolve("a b/c.html", "d%20e.html"), Ok(Some("a b/d e.html".into())));
        assert_eq!(resolve("guide/index.html", "page.html?x=1#top"), Ok(Some("guide/page.html".into())));
        assert_eq!(resolve("x.html", "https://example.org/a"), Err("https://example.org".into()));
        assert_eq!(resolve("x.html", "//cdn.example.org/a.js"), Err("http://cdn.example.org".into()));
        for none in ["#top", "mailto:a@b", "javascript:void(0)", "data:image/png;base64,AA", "", "tel:1"] {
            assert_eq!(resolve("x.html", none), Ok(None), "{none}");
        }
    }

    #[test]
    fn pages_that_need_scripts_are_noticed() {
        assert_eq!(page_words("<html><body><div id=root></div><noscript>You need to enable JavaScript to run this app.</noscript></body></html>"), (0, true));
        assert_eq!(page_words("<p>Loading…</p>").0, 1);
        assert!(!page_words("<h1>Robin</h1><p>The robin visits gardens in every season.</p>").1);
    }

    #[test]
    fn kinds_by_type() {
        assert_eq!(file_kind("text/html; charset=utf-8"), FileKind::Page);
        assert_eq!(file_kind("image/svg+xml"), FileKind::Picture);
        assert_eq!(file_kind("text/css"), FileKind::Style);
        assert_eq!(file_kind("font/woff2"), FileKind::Font);
        assert_eq!(file_kind("application/octet-stream"), FileKind::Other);
    }
}
