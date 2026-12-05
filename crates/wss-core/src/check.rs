//! What a file or folder says about itself, read before it is converted.
//!
//! The website capture has its site check ([`crate::importers::web::probe`]);
//! this is the same for a ZIM, an EPUB, a PDF or a folder: what it states
//! (name, licence, credit, language, edition), what it holds, and anything
//! that would stop it converting, in plain words. Nothing is converted or
//! written, and nothing is guessed: a licence is reported only as the file
//! states it, and words about a licence found inside it (a book's copyright
//! page, a folder's `LICENSE`, a PDF's XMP) are [`Clues`] the person may
//! choose to use, never applied by themselves.
//!
//! What the file states is what the pack gets (source-stated values win,
//! [`crate::build::resolve_manifest`] and `zim2wax`), so the front end asks
//! the person only for what the file leaves out.

use crate::engine::{detect, SourceKind};
use crate::importers::licence::{read_in_file, read_words, Clues};
use crate::importers::{self, epub, html_lang, html_title, is_html_mime, pdf};
use anyhow::{Context, Result};
use serde::Serialize;
use std::path::Path;
use wax_builder::config::{classify_license, LicenseOutcome};

/// One count of what the source holds ("pages", 120).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Count {
    pub what: &'static str,
    pub n: u64,
}

/// What a source says about itself.
#[derive(Debug, Clone, Serialize)]
pub struct FileCheck {
    pub kind: SourceKind,
    /// Size on disk (a folder: every file in it).
    pub bytes: u64,
    pub title: Option<String>,
    /// The licence as the source states it, word for word. The pack gets
    /// exactly this.
    pub licence: Option<String>,
    /// The SPDX id, when the stated licence is one packs carry as it is; a
    /// stated licence without one is checked by a person (contract §11).
    pub licence_id: Option<String>,
    /// Who made it, as the source states it.
    pub credit: Option<String>,
    pub languages: Option<String>,
    /// The edition the pack will have (a ZIM's, from its `Date`).
    pub edition: Option<String>,
    /// The source fixes the name, edition and language (a ZIM): the person
    /// cannot change them, so a box converting the same file gets the same
    /// pack.
    pub source_decides: bool,
    pub counts: Vec<Count>,
    pub videos: bool,
    pub sound: bool,
    /// What stops it converting as it is, in plain words.
    pub problems: Vec<String>,
    /// What is worth knowing before converting, in plain words.
    pub notes: Vec<String>,
    /// Words about a licence or credit found inside it, to use or not.
    pub clues: Clues,
}

impl FileCheck {
    fn new(kind: SourceKind) -> Self {
        FileCheck {
            kind,
            bytes: 0,
            title: None,
            licence: None,
            licence_id: None,
            credit: None,
            languages: None,
            edition: None,
            source_decides: false,
            counts: Vec::new(),
            videos: false,
            sound: false,
            problems: Vec::new(),
            notes: Vec::new(),
            clues: Clues::default(),
        }
    }

    fn stated_licence(&mut self, raw: Option<String>) {
        if let Some(raw) = raw.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
            self.licence_id = match classify_license(&raw) {
                LicenseOutcome::Clean { license } => Some(license),
                _ => None,
            };
            self.licence = Some(raw);
        }
    }

    fn count(&mut self, what: &'static str, n: u64) {
        if n > 0 {
            self.counts.push(Count { what, n });
        }
    }
}

/// Read what `source` (a ZIM, EPUB or PDF file, or a folder) says about
/// itself. A website has its own check.
pub fn check_file(source: &str) -> Result<FileCheck> {
    let kind = detect(source)?;
    let path = Path::new(source);
    let mut c = FileCheck::new(kind);
    match kind {
        SourceKind::Zim => zim(path, &mut c)?,
        SourceKind::Epub => book(path, &mut c)?,
        SourceKind::Pdf => document(path, &mut c)?,
        SourceKind::Folder => folder(path, &mut c)?,
        SourceKind::Website => anyhow::bail!("a website is checked with the site check, not as a file"),
    }
    if c.licence.is_none() && c.clues.all_rights_reserved {
        c.notes.push("It says “All rights reserved” and names no licence packs carry. Ask the owner before sharing a pack of it.".into());
    }
    Ok(c)
}

fn zim(path: &Path, c: &mut FileCheck) -> Result<()> {
    c.bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    c.source_decides = true;
    let p = zim2wax::probe(path)?;
    let m = &p.metadata;
    c.title = m.get("Title").cloned();
    c.stated_licence(m.get("License").cloned());
    c.credit = m.get("Creator").or(m.get("Publisher")).cloned();
    c.languages = p.languages.clone();
    match (&p.derived_version, m.get("Date")) {
        (Ok(v), _) => c.edition = Some(v.clone()),
        (Err(_), Some(d)) => c.problems.push(format!("Its date “{d}” is not written as year-month-day, so it has no edition. It can't be converted as it is.")),
        (Err(_), None) => c.problems.push("It has no date, so it has no edition. It can't be converted as it is.".into()),
    }
    if c.title.is_none() {
        c.problems.push("It has no title. It can't be converted as it is.".into());
    }
    if p.main_page.is_none() {
        c.problems.push("It has no main page to open first. It can't be converted as it is.".into());
    }
    if let Some(l) = m.get("Language") {
        if p.languages.is_none() {
            c.notes.push(format!("Its language “{l}” isn't one a pack can name, so the pack says no language."));
        }
    }
    // `Counter` (openZIM metadata, "text/html=120;image/webp=40") counts
    // entries by type without walking the archive; without it, the article
    // list's length.
    let mut by_type = std::collections::BTreeMap::<&'static str, u64>::new();
    if let Some(counter) = m.get("Counter") {
        for part in counter.split(';') {
            let Some((t, n)) = part.trim().split_once('=') else { continue };
            let Ok(n) = n.trim().parse::<u64>() else { continue };
            let t = importers::bare_mime(t.trim());
            let what = match t.as_str() {
                t if is_html_mime(t) => "pages",
                t if t.starts_with("image/") => "pictures",
                t if t.starts_with("video/") => "videos",
                t if t.starts_with("audio/") || t == "application/ogg" => "sound files",
                _ => continue,
            };
            *by_type.entry(what).or_default() += n;
        }
    }
    match by_type.get("pages") {
        Some(_) => {}
        None => c.count("articles", p.articles.unwrap_or(0)),
    }
    for what in ["pages", "pictures", "videos", "sound files"] {
        c.count(what, by_type.get(what).copied().unwrap_or(0));
    }
    c.videos = p.mime_types.iter().any(|t| t.starts_with("video/"));
    c.sound = p.mime_types.iter().any(|t| t.starts_with("audio/") || t == "application/ogg");
    if c.licence.is_none() {
        c.notes.push("It doesn't state its licence (current Wikipedia ZIMs leave it out). Say which licence it is under below; a person checks a licence typed in before a box takes it.".into());
    }
    match c.credit.as_deref() {
        None => c.notes.push("It doesn't say who made it. Give the credit line below.".into()),
        Some(w) if matches!(w.trim().to_ascii_lowercase().as_str(), "n/a" | "na" | "none" | "unknown" | "-") => c.notes.push(format!(
            "It names its maker as “{w}”, which says nothing, and the pack keeps what the ZIM says. Check who made it before sharing the pack."
        )),
        Some(_) => {}
    }
    for key in ["Description", "LongDescription"] {
        if let Some(d) = m.get(key) {
            c.clues.add(read_words(d, &format!("the ZIM's {}", key.to_lowercase())));
        }
    }
    Ok(())
}

fn book(path: &Path, c: &mut FileCheck) -> Result<()> {
    c.bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let b = epub::read_facts(path)?;
    if let Some(r) = b.refused {
        c.problems.push(r);
    }
    c.title = b.title;
    c.stated_licence(b.licence);
    c.credit = b.credit;
    c.languages = b.languages;
    c.count("chapters", b.chapters as u64);
    c.count("pictures", b.pictures as u64);
    c.clues = b.clues;
    if c.licence.is_some() && c.licence_id.is_none() {
        c.notes.push("The book states its licence in words, not as a short licence name, so a person checks it before a box takes the pack.".into());
    }
    Ok(())
}

fn document(path: &Path, c: &mut FileCheck) -> Result<()> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    c.bytes = bytes.len() as u64;
    let (words, links) = pdf::xmp_rights(&bytes);
    if let Some(w) = words {
        c.clues.add(read_words(&w, "the PDF's details"));
    }
    if !links.is_empty() {
        let html: String = links.iter().map(|u| format!("<a href=\"{}\"></a>", importers::esc(u))).collect();
        c.clues.add(read_in_file(&html, "the PDF's details"));
    }
    match pdf::read(&bytes) {
        Ok(t) => {
            c.title = t.title.clone();
            c.credit = t.author.clone();
            let blank = t.pages.iter().filter(|p| p.trim().is_empty()).count() as u64;
            c.count("pages", t.pages.len() as u64);
            if !t.has_text() {
                c.notes.push("It has no text to read (a scan, most likely). It is kept as it is, but search can't find anything in it.".into());
            } else if blank > 0 {
                c.notes.push(format!("{blank} of its {} pages have no text to read; search can't find what is on them.", t.pages.len()));
            }
            let n = t.pages.len();
            for (i, page) in t.pages.iter().enumerate() {
                if i < 3 || i + 2 >= n {
                    c.clues.add(read_words(page, &format!("page {}", i + 1)));
                }
            }
        }
        Err(why) => c.notes.push(format!("Its text can't be read ({why}). It is kept as it is, but search can't find anything in it.")),
    }
    Ok(())
}

fn folder(dir: &Path, c: &mut FileCheck) -> Result<()> {
    const HINTS: [&str; 7] = ["licen", "copying", "copyright", "credit", "attribution", "about", "legal"];
    let (mut pages, mut pdfs, mut pictures, mut videos, mut sound, mut other) = (0u64, 0u64, 0u64, 0u64, 0u64, 0u64);
    let mut start: Option<String> = None;
    let mut only_page: Option<String> = None;
    let mut to_read: Vec<(String, std::path::PathBuf, bool)> = Vec::new();
    for entry in walkdir::WalkDir::new(dir).follow_links(false).sort_by_file_name() {
        let entry = entry.with_context(|| format!("walking {}", dir.display()))?;
        if !entry.file_type().is_file() {
            continue;
        }
        let rel = entry.path().strip_prefix(dir).unwrap_or(entry.path()).to_string_lossy().replace('\\', "/");
        c.bytes += entry.metadata().map(|m| m.len()).unwrap_or(0);
        let mime = importers::guess_mime(&rel);
        let html = is_html_mime(&mime);
        match mime.as_str() {
            _ if html => {
                pages += 1;
                if rel == "index.html" {
                    start = Some(rel.clone());
                }
                only_page = if pages == 1 { Some(rel.clone()) } else { None };
            }
            "application/pdf" => pdfs += 1,
            m if m.starts_with("image/") => pictures += 1,
            m if m.starts_with("video/") => videos += 1,
            m if m.starts_with("audio/") || m == "application/ogg" => sound += 1,
            _ => other += 1,
        }
        let lower = rel.to_ascii_lowercase();
        let top = !rel.contains('/');
        let texty = html || mime.starts_with("text/") || !lower.contains('.') || lower.ends_with(".md");
        if top && texty && HINTS.iter().any(|h| lower.contains(h)) {
            to_read.push((rel.clone(), entry.path().to_path_buf(), html));
        }
    }
    c.count("pages", pages);
    c.count("PDFs", pdfs);
    c.count("pictures", pictures);
    c.count("videos", videos);
    c.count("sound files", sound);
    c.count("other files", other);
    c.videos = videos > 0;
    c.sound = sound > 0;
    match start.or(only_page) {
        Some(s) => {
            let html = std::fs::read(dir.join(&s)).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
            c.title = html_title(&html);
            c.languages = html_lang(&html).filter(|l| importers::valid_language(l));
            c.clues.add(read_in_file(&html, &s));
        }
        None if pages == 0 => c.problems.push("There are no web pages in it to open first.".into()),
        None => c.problems.push(format!("It has {pages} pages and no index.html, so there is no page to open first. Add an index.html, or name a start page in the project's wss.toml.")),
    }
    for (rel, file, html) in to_read.into_iter().take(6) {
        let Ok(bytes) = std::fs::read(&file) else { continue };
        if bytes.len() > 512 * 1024 {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        c.clues.add(if html { read_in_file(&text, &rel) } else { read_words(&text, &rel) });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_says_its_title_language_and_licence_file() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("index.html"), "<html lang=\"en\"><head><title>Seed Guide</title></head><body><p>Hello</p><footer>© 2025 Garden Club</footer></body></html>").unwrap();
        std::fs::write(d.path().join("LICENSE.txt"), "This guide is shared under\nCreative Commons Attribution 4.0 International.\n").unwrap();
        std::fs::create_dir(d.path().join("img")).unwrap();
        std::fs::write(d.path().join("img/a.png"), b"\x89PNG").unwrap();
        let c = check_file(d.path().to_str().unwrap()).unwrap();
        assert_eq!(c.kind, SourceKind::Folder);
        assert_eq!(c.title.as_deref(), Some("Seed Guide"));
        assert_eq!(c.languages.as_deref(), Some("en"));
        assert_eq!(c.licence, None, "a folder states no licence of its own");
        assert_eq!(c.clues.single(), Some("CC-BY-4.0"));
        assert_eq!(c.clues.licences[0].page, "LICENSE.txt");
        assert_eq!(c.clues.credit.as_deref(), Some("Garden Club"));
        assert_eq!(c.counts, vec![Count { what: "pages", n: 1 }, Count { what: "pictures", n: 1 }, Count { what: "other files", n: 1 }]);
        assert!(c.problems.is_empty());
    }

    #[test]
    fn a_folder_with_no_start_page_says_so() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("a.html"), "<p>a</p>").unwrap();
        std::fs::write(d.path().join("b.html"), "<p>b</p>").unwrap();
        let c = check_file(d.path().to_str().unwrap()).unwrap();
        assert_eq!(c.problems.len(), 1, "{:?}", c.problems);
        assert!(c.problems[0].contains("no index.html"));
    }
}
