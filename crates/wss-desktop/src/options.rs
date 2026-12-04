//! The choices the window offers, each with plain words. Every value comes
//! from a closed list the contract or the builder already defines; nothing
//! here adds a value of its own except the one requirement preset below,
//! which is a recorded decision (NOTES.md, "Requirement preset").

use serde::Serialize;
use wax_builder::config::{CATEGORIES, LICENSE_ALLOWLIST};

#[derive(Debug, Clone, Serialize)]
pub struct Choice {
    pub value: String,
    pub label: String,
    pub help: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Preset {
    pub id: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    pub min_ram_bytes: i64,
    pub min_storage_bytes: i64,
    pub arch: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct Options {
    pub categories: Vec<Choice>,
    pub licenses: Vec<Choice>,
    pub presets: Vec<Preset>,
    pub arches: Vec<Choice>,
    pub crawl_defaults: wss_core::recipe::CrawlSettings,
}

fn category_words(c: &str) -> (&'static str, &'static str) {
    match c {
        "reference" => ("Reference", "Things you look up: encyclopedias, dictionaries, manuals, guides."),
        "education" => ("Learning", "Lessons, courses, textbooks and worksheets."),
        "media" => ("Books and media", "Stories, books to read, pictures, audio and video."),
        "tools" => ("Tools", "Calculators, simulators and small web apps that work offline."),
        "civic" => ("Community and civic", "Government, law, local services and community notices."),
        "health" => ("Health", "Health, first aid and medical information."),
        _ => ("", ""),
    }
}

fn license_words(l: &str) -> (&'static str, &'static str) {
    match l {
        "CC0-1.0" => ("CC0 (no rights reserved)", "The owner gave up all rights: anyone may use it for anything."),
        "CC-BY-4.0" => ("CC BY 4.0", "Free to share and change, as long as the owner is credited."),
        "CC-BY-SA-3.0" => ("CC BY-SA 3.0", "Free to share and change with credit; changes keep the same licence."),
        "CC-BY-SA-4.0" => ("CC BY-SA 4.0", "Free to share and change with credit; changes keep the same licence. Wikipedia uses this."),
        "GFDL-1.3-or-later" => ("GNU Free Documentation Licence 1.3+", "Free documentation licence used by older wikis and manuals."),
        "MIT" => ("MIT", "A short permissive software licence."),
        "Apache-2.0" => ("Apache 2.0", "A permissive software licence."),
        "GPL-2.0-only" => ("GPL 2.0", "Free software licence; changes must be shared alike."),
        "GPL-3.0-only" => ("GPL 3.0", "Free software licence; changes must be shared alike."),
        "GPL-3.0-or-later" => ("GPL 3.0 or later", "Free software licence; changes must be shared alike."),
        _ => ("", ""),
    }
}

/// Everything the "About this pack" form offers.
pub fn options() -> Options {
    Options {
        categories: CATEGORIES
            .iter()
            .map(|c| {
                let (label, help) = category_words(c);
                Choice { value: c.to_string(), label: label.into(), help: help.into() }
            })
            .collect(),
        licenses: LICENSE_ALLOWLIST
            .iter()
            .map(|l| {
                let (label, help) = license_words(l);
                Choice { value: l.to_string(), label: label.into(), help: help.into() }
            })
            .collect(),
        presets: vec![Preset {
            id: "reading",
            label: "A reading pack (pages, pictures, books)",
            help: "Fits any DeltOS box: it needs 64 MiB of memory and 64 MiB of free space beside the pack, on any kind of processor.",
            min_ram_bytes: READING_FLOOR,
            min_storage_bytes: READING_FLOOR,
            arch: "any",
        }],
        arches: vec![
            Choice { value: "any".into(), label: "Any processor".into(), help: "Web pages, books and documents.".into() },
            Choice { value: "aarch64".into(), label: "ARM only (64-bit)".into(), help: "Only if it holds a program built for ARM boxes, such as a Raspberry Pi.".into() },
            Choice { value: "x86_64".into(), label: "Intel/AMD only (64-bit)".into(), help: "Only if it holds a program built for Intel or AMD boxes.".into() },
        ],
        crawl_defaults: wss_core::recipe::CrawlSettings::default(),
    }
}

/// The reading-pack preset's memory and free-space floor: 64 MiB, the value
/// every real pack in the box end-to-end check was built with
/// (`docs/e2e-check-2026-11-29.md`). See NOTES.md.
pub const READING_FLOOR: i64 = 64 * 1024 * 1024;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_closed_value_has_plain_words() {
        let o = options();
        assert_eq!(o.categories.len(), CATEGORIES.len());
        assert_eq!(o.licenses.len(), LICENSE_ALLOWLIST.len());
        for c in o.categories.iter().chain(&o.licenses).chain(&o.arches) {
            assert!(!c.label.is_empty() && !c.help.is_empty(), "{}", c.value);
        }
        for a in &o.arches {
            assert!(wax_builder::config::ARCHES.contains(&a.value.as_str()));
        }
    }
}
