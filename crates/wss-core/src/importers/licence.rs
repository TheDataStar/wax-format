//! Finding what a website says about its licence and who made it.
//!
//! WSS never chooses a pack's licence (contract §11): the person does. This
//! only reads what the site itself states, where it states it, so the
//! person can see the words and use them with one click instead of hunting
//! for them. It reads links to a licence (a Creative Commons badge, a GNU
//! licence page) and plain words ("CC BY-SA 4.0", "MIT License"), and the
//! credit after a `©` or "Copyright".
//!
//! Only a statement that names exactly one licence on the pack allow list
//! gets an SPDX id. Anything else (a non-commercial licence, "GPL" with no
//! "only" or "or later", "All rights reserved") is shown in the site's own
//! words with no id, so it is never applied by accident.

use serde::Serialize;
use url::Url;

/// One statement about the licence, as the site makes it.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Stated {
    /// The SPDX id, when the statement names exactly one licence on the
    /// pack allow list; `None` when it is not one packs allow, or is not
    /// exact enough to apply.
    pub license: Option<String>,
    /// What the site says, in its own words (or the link it gives).
    pub said: String,
    /// Why there is no id, in plain words, when there is none.
    pub why_not: Option<String>,
    /// The page it is said on.
    pub page: String,
}

/// Everything a page (or a few pages) says about licence and credit.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Clues {
    pub licences: Vec<Stated>,
    /// The words after `©` or "Copyright", without the years.
    pub credit: Option<String>,
    /// The page the credit is on.
    pub credit_page: Option<String>,
    /// The site says "All rights reserved" and names no licence it allows.
    pub all_rights_reserved: bool,
    /// The pages read.
    pub pages_read: Vec<String>,
}

impl Clues {
    /// Add what one more page says; the first statement of each licence
    /// and the first credit are kept.
    pub fn add(&mut self, other: Clues) {
        for s in other.licences {
            if !self.licences.iter().any(|x| x.license == s.license && (s.license.is_some() || x.said == s.said)) {
                self.licences.push(s);
            }
        }
        if self.credit.is_none() {
            self.credit = other.credit;
            self.credit_page = other.credit_page;
        }
        self.all_rights_reserved |= other.all_rights_reserved;
        self.pages_read.extend(other.pages_read);
    }

    /// The one licence the site states that packs allow, when there is
    /// exactly one.
    pub fn single(&self) -> Option<&str> {
        let mut ids: Vec<&str> = self.licences.iter().filter_map(|s| s.license.as_deref()).collect();
        ids.dedup();
        (ids.len() == 1).then(|| ids[0])
    }
}

/// Links and words that name a licence, normalised (lower case, `-` and `_`
/// as spaces), with the SPDX id when it is exact and on the allow list.
const WORDS: &[(&str, Option<&str>)] = &[
    ("creative commons attribution sharealike 4.0", Some("CC-BY-SA-4.0")),
    ("creative commons attribution share alike 4.0", Some("CC-BY-SA-4.0")),
    ("cc by sa 4.0", Some("CC-BY-SA-4.0")),
    ("creative commons attribution sharealike 3.0", Some("CC-BY-SA-3.0")),
    ("creative commons attribution share alike 3.0", Some("CC-BY-SA-3.0")),
    ("cc by sa 3.0", Some("CC-BY-SA-3.0")),
    ("creative commons attribution 4.0", Some("CC-BY-4.0")),
    ("cc by 4.0", Some("CC-BY-4.0")),
    ("cc0", Some("CC0-1.0")),
    ("creative commons zero", Some("CC0-1.0")),
    ("mit license", Some("MIT")),
    ("mit licence", Some("MIT")),
    ("apache license, version 2.0", Some("Apache-2.0")),
    ("apache license 2.0", Some("Apache-2.0")),
    ("apache 2.0 license", Some("Apache-2.0")),
    ("gnu free documentation license", None),
    ("gnu general public license", None),
    ("cc by nc", None),
    ("cc by nd", None),
    ("creative commons attribution noncommercial", None),
    ("creative commons attribution no derivatives", None),
];

/// Why a stated licence has no id.
fn why_not(norm: &str) -> &'static str {
    let has = |w: &str| norm.split(|c: char| !c.is_ascii_alphanumeric()).any(|x| x == w);
    if has("nc") || has("noncommercial") {
        "a non-commercial licence, which packs do not carry; ask the owner"
    } else if has("nd") || norm.contains("no derivatives") {
        "a no-changes licence, which packs do not carry; ask the owner"
    } else if norm.contains("gnu") || norm.contains("gpl") || norm.contains("gfdl") || norm.contains("fdl") {
        "the site doesn't say which version, or whether later versions count; check its licence page and choose"
    } else {
        "not one of the licences packs carry; ask the owner"
    }
}

/// A Creative Commons or GNU licence link, as an SPDX id when exact.
fn from_link(href: &str) -> Option<(Option<String>, String)> {
    let u = Url::parse(href).ok()?;
    let host = u.host_str()?.trim_start_matches("www.").to_ascii_lowercase();
    let segs: Vec<String> = u.path_segments()?.filter(|s| !s.is_empty()).map(|s| s.to_ascii_lowercase()).collect();
    match host.as_str() {
        "creativecommons.org" => {
            let said = format!("{host}/{}", segs.join("/"));
            match segs.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
                ["publicdomain", "zero", "1.0", ..] => Some((Some("CC0-1.0".into()), said)),
                ["licenses", kind, ver, ..] => {
                    let id = format!("CC-{}-{ver}", kind.to_ascii_uppercase());
                    let ok = wax_builder::config::LICENSE_ALLOWLIST.contains(&id.as_str());
                    Some((ok.then_some(id), said))
                }
                _ => None,
            }
        }
        "gnu.org" if segs.first().map(String::as_str) == Some("licenses") && segs.len() > 1 => {
            Some((None, format!("{host}/{}", segs.join("/"))))
        }
        "opensource.org" if segs.first().map(String::as_str) == Some("licenses") && segs.len() > 1 => {
            let name = segs[1].trim_end_matches(".php").to_ascii_lowercase();
            let id = match name.as_str() {
                "mit" => Some("MIT"),
                "apache-2.0" => Some("Apache-2.0"),
                _ => None,
            };
            Some((id.map(Into::into), format!("{host}/{}", segs.join("/"))))
        }
        _ => None,
    }
}

fn normalise(s: &str) -> String {
    let s: String = s.to_lowercase().chars().map(|c| if c == '-' || c == '_' { ' ' } else { c }).collect();
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A page's visible text with a line break between blocks (paragraphs,
/// list items, footers…), so a sentence never runs into a menu.
fn block_text(html: &str) -> String {
    const BLOCKS: [&str; 18] = [
        "<p", "<div", "<li", "<br", "<footer", "<header", "<nav", "</nav", "<section", "<article", "<aside", "<tr", "<td", "<h1", "<h2", "<h3", "<h4", "<small",
    ];
    let lower = html.to_ascii_lowercase();
    let mut cuts = vec![0];
    let mut i = 0;
    while let Some(off) = lower[i..].find('<') {
        let at = i + off;
        let rest = &lower[at..];
        if BLOCKS.iter().any(|b| rest.starts_with(b) && rest[b.len()..].starts_with(|c: char| c == '>' || c == '/' || c.is_ascii_whitespace())) {
            cuts.push(at);
        }
        i = at + 1;
    }
    cuts.push(html.len());
    cuts.windows(2)
        .map(|w| wax_core::text::html_to_text(&html[w[0]..w[1]]))
        .filter(|t| !t.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The sentence of `text` (as the site wrote it) that holds `words`
/// (normalised), at most 160 characters.
fn sentence_with(text: &str, words: &str) -> Option<String> {
    let mut start = 0;
    let bytes: Vec<(usize, char)> = text.char_indices().collect();
    for (k, &(i, c)) in bytes.iter().enumerate() {
        let next = bytes.get(k + 1).map(|&(_, n)| n);
        let ends = c == '\n' || c == '|' || c == '·' || ((c == '.' || c == ';' || c == '!' || c == '?') && next.is_none_or(char::is_whitespace));
        if ends || k + 1 == bytes.len() {
            let end = i + c.len_utf8();
            let s = text[start..end].trim();
            if normalise(s).contains(words) {
                let mut out: String = s.chars().take(160).collect();
                if s.chars().count() > 160 {
                    out.push('…');
                }
                return Some(out);
            }
            start = end;
        }
    }
    None
}

/// The credit after `©` or "Copyright": who, without years or "All rights
/// reserved".
fn credit_in(text: &str) -> Option<String> {
    let lower = text.to_lowercase();
    let at = ["©", "(c)", "copyright"].iter().filter_map(|m| lower.find(m).map(|i| (i, m.len()))).min()?;
    let rest = &text[at.0 + at.1..];
    let rest = rest.trim_start_matches(|c: char| c == '©' || c.is_whitespace() || c == ':');
    let rest = rest.trim_start_matches(|c: char| c.is_ascii_digit() || c == '-' || c == '–' || c == ',' || c.is_whitespace());
    let end = rest
        .char_indices()
        .find(|&(i, c)| c == '|' || c == '·' || c == '\n' || (c == '.' && rest[i + 1..].starts_with(' ')) || rest[i..].to_lowercase().starts_with("all rights"))
        .map(|(i, _)| i)
        .unwrap_or(rest.len());
    let who = rest[..end].trim().trim_end_matches([',', '.', ';', ' ']).trim();
    let who: String = who.chars().take(80).collect();
    (who.chars().any(char::is_alphabetic)).then_some(who)
}

/// What one page says, read from its HTML; `page` is its address.
pub fn read_page(html: &str, page: &Url) -> Clues {
    read_html(html, page, page.as_str())
}

/// What a page inside a file says (a book's copyright page, a folder's
/// `LICENSE`), named by `label`, its place in the file. Links are read
/// against `base`.
pub fn read_in_file(html: &str, label: &str) -> Clues {
    read_html(html, &Url::parse("file:///").expect("a valid URL"), label)
}

/// What plain text says (a licence file, a PDF page, a book's rights
/// line), named by `label`.
pub fn read_words(text: &str, label: &str) -> Clues {
    let html: String = text.lines().map(|l| format!("<p>{}</p>\n", super::esc(l))).collect();
    read_in_file(&html, label)
}

fn read_html(html: &str, base: &Url, label: &str) -> Clues {
    let page = base;
    let mut c = Clues { pages_read: vec![label.to_string()], ..Default::default() };
    let push = |c: &mut Clues, license: Option<String>, said: String, norm: &str| {
        let why = license.is_none().then(|| why_not(norm).to_string());
        let s = Stated { license, said, why_not: why, page: label.to_string() };
        if !c.licences.iter().any(|x| x.license == s.license && (s.license.is_some() || x.said == s.said)) {
            c.licences.push(s);
        }
    };
    let text = block_text(html);
    let norm = normalise(&text);
    let mut taken: Vec<(usize, usize)> = Vec::new();
    for (words, id) in WORDS {
        let mut from = 0;
        while let Some(i) = norm[from..].find(words).map(|i| from + i) {
            let end = i + words.len();
            from = end;
            // whole words only, and "cc by 4.0" is not "cc by 4.0 nc"
            let before_ok = i == 0 || !norm.as_bytes()[i - 1].is_ascii_alphanumeric();
            let after = &norm[end..];
            let after_ok = !after.starts_with(|c: char| c.is_ascii_alphanumeric()) && !after.starts_with(".0");
            if !before_ok || !after_ok || taken.iter().any(|&(a, b)| i < b && end > a) {
                continue;
            }
            taken.push((i, end));
            let said = sentence_with(&text, words).unwrap_or_else(|| words.to_string());
            push(&mut c, id.map(Into::into), said, words);
            break;
        }
    }
    // links last: the site's own words, when it has them, read better
    for (kind, raw) in crate::refs::collect_html(html) {
        if kind != crate::refs::RefKind::Link {
            continue;
        }
        if let Some((id, said)) = page.join(raw.trim()).ok().and_then(|u| from_link(u.as_str())) {
            let norm = normalise(&said);
            push(&mut c, id, said, &norm);
        }
    }
    if let Some(who) = credit_in(&text) {
        c.credit = Some(who);
        c.credit_page = Some(label.to_string());
    }
    c.all_rights_reserved = norm.contains("all rights reserved") && !c.licences.iter().any(|s| s.license.is_some());
    c
}

/// Links on a page to the pages where sites usually state their licence:
/// licence, copyright, legal, terms, credits, about. Same site only, best
/// first.
pub fn licence_pages(html: &str, page: &Url) -> Vec<Url> {
    const HINTS: [&str; 8] = ["licen", "copyright", "legal", "terms", "credit", "attribution", "reuse", "about"];
    let mut found: Vec<(usize, Url)> = Vec::new();
    for (kind, raw) in crate::refs::collect_html(html) {
        if kind != crate::refs::RefKind::Link {
            continue;
        }
        let Ok(mut u) = page.join(raw.trim()) else { continue };
        u.set_fragment(None);
        if u.origin() != page.origin() || u == *page {
            continue;
        }
        let path = u.path().to_ascii_lowercase();
        if let Some(rank) = HINTS.iter().position(|h| path.contains(h)) {
            if !found.iter().any(|(_, x)| *x == u) {
                found.push((rank, u));
            }
        }
    }
    found.sort_by_key(|(r, _)| *r);
    found.into_iter().map(|(_, u)| u).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(html: &str) -> Clues {
        read_page(html, &Url::parse("https://garden.example.org/guide/").unwrap())
    }

    #[test]
    fn creative_commons_badges_and_words() {
        let c = read(r#"<footer><a rel="license" href="https://creativecommons.org/licenses/by-sa/4.0/"><img src="b.png"></a> Text is available under CC BY-SA 4.0. © 2019–2024 Garden Club of Springfield. All rights reserved.</footer>"#);
        assert_eq!(c.single(), Some("CC-BY-SA-4.0"));
        assert_eq!(c.credit.as_deref(), Some("Garden Club of Springfield"));
        assert!(!c.all_rights_reserved, "a licence is named, so the phrase is boilerplate");
        let w = &c.licences[0];
        assert_eq!(w.said, "Text is available under CC BY-SA 4.0.", "in the site's own words");
        assert_eq!(w.page, "https://garden.example.org/guide/");
    }

    #[test]
    fn plain_words_are_read_exactly() {
        assert_eq!(read("<p>Released under the MIT License.</p>").single(), Some("MIT"));
        assert_eq!(read("<p>CC BY 4.0, Garden Club.</p>").single(), Some("CC-BY-4.0"));
        assert_eq!(read("<p>Licensed CC0.</p>").single(), Some("CC0-1.0"));
        assert_eq!(read("<p>Apache License, Version 2.0</p>").single(), Some("Apache-2.0"));
        assert!(read("<p>Proudly accc by 4.00 people</p>").licences.is_empty());
    }

    #[test]
    fn what_packs_cannot_carry_is_shown_without_an_id() {
        let nc = read(r#"<a href="https://creativecommons.org/licenses/by-nc-sa/4.0/">licence</a><p>CC BY-NC-SA 4.0</p>"#);
        assert_eq!(nc.single(), None);
        assert!(nc.licences.iter().all(|s| s.license.is_none() && s.why_not.as_deref().unwrap().contains("non-commercial")), "{:?}", nc.licences);
        let gpl = read("<p>This guide is free software under the GNU General Public License.</p>");
        assert_eq!(gpl.single(), None);
        assert!(gpl.licences[0].why_not.as_deref().unwrap().contains("which version"));
        let closed = read("<p>© 2024 Medical Videos Ltd. All rights reserved.</p>");
        assert!(closed.all_rights_reserved && closed.licences.is_empty());
        assert_eq!(closed.credit.as_deref(), Some("Medical Videos Ltd"));
    }

    #[test]
    fn two_licences_are_not_one() {
        let c = read("<p>Text under CC BY-SA 4.0; code under the MIT License.</p>");
        assert_eq!(c.single(), None);
        assert_eq!(c.licences.len(), 2);
    }

    #[test]
    fn licence_pages_are_found_on_the_same_site_best_first() {
        let base = Url::parse("https://garden.example.org/guide/").unwrap();
        let p = licence_pages(
            r#"<a href="about.html">About</a> <a href="/legal/licence.html#x">Licence</a> <a href="https://other.example/licence">x</a> <a href="birds.html">Birds</a>"#,
            &base,
        );
        let p: Vec<String> = p.iter().map(|u| u.path().to_string()).collect();
        assert_eq!(p, ["/legal/licence.html", "/guide/about.html"]);
    }
}
