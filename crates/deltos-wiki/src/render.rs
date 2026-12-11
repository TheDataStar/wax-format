//! A page's Markdown laid out as HTML on the box (`docs/wiki.md` §3): HTML
//! typed into a page is shown as text, links go only to `http`, `https`,
//! `mailto` and the wiki's own pages, pictures from elsewhere become links,
//! and `[[Title]]` links to the page of that title.

use pulldown_cmark::{CowStr, Event, Options, Parser, Tag, TagEnd};

use crate::store::slug;

/// Escape text for HTML text and attribute values.
pub fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            _ => o.push(c),
        }
    }
    o
}

/// `[[Title]]` and `[[Title|words]]` become `[words](wiki:Title)` outside
/// code (fenced blocks and backtick spans).
fn wiki_links(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut fence: Option<&str> = None;
    for line in src.split_inclusive('\n') {
        let t = line.trim_start();
        if let Some(f) = fence {
            if t.starts_with(f) {
                fence = None;
            }
            out.push_str(line);
            continue;
        }
        if t.starts_with("```") || t.starts_with("~~~") {
            fence = Some(if t.starts_with("```") { "```" } else { "~~~" });
            out.push_str(line);
            continue;
        }
        let mut rest = line;
        let mut in_code = false;
        while !rest.is_empty() {
            if in_code {
                match rest.find('`') {
                    Some(i) => {
                        out.push_str(&rest[..=i]);
                        rest = &rest[i + 1..];
                        in_code = false;
                    }
                    None => {
                        out.push_str(rest);
                        rest = "";
                    }
                }
                continue;
            }
            let tick = rest.find('`');
            let open = rest.find("[[");
            match (open, tick) {
                (Some(o), t) if t.is_none_or(|t| o < t) => {
                    out.push_str(&rest[..o]);
                    let after = &rest[o + 2..];
                    match after.find("]]") {
                        Some(c) if !after[..c].contains('\n') && !after[..c].trim().is_empty() => {
                            let inner = &after[..c];
                            let (target, words) = inner.split_once('|').unwrap_or((inner, inner));
                            let words = words.trim().replace(['[', ']'], "");
                            out.push_str(&format!(
                                "[{}](wiki:{})",
                                words,
                                percent_encoding::utf8_percent_encode(
                                    target.trim(),
                                    percent_encoding::NON_ALPHANUMERIC
                                )
                            ));
                            rest = &after[c + 2..];
                        }
                        _ => {
                            out.push_str("[[");
                            rest = after;
                        }
                    }
                }
                (_, Some(t)) => {
                    out.push_str(&rest[..=t]);
                    rest = &rest[t + 1..];
                    in_code = true;
                }
                _ => {
                    out.push_str(rest);
                    rest = "";
                }
            }
        }
    }
    out
}

/// Where a link may go: `Some(href)` for a link out or a wiki page, `None`
/// when it may not (shown as plain words). `exists` says whether a wiki
/// page of that name is there.
fn href(dest: &str, exists: &dyn Fn(&str) -> bool) -> Option<(String, bool)> {
    if let Some(t) = dest.strip_prefix("wiki:") {
        let title = percent_encoding::percent_decode_str(t).decode_utf8_lossy();
        let name = slug(&title);
        let there = exists(&name);
        return Some((format!("#/p/{name}"), !there));
    }
    let lower = dest.trim().to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")
    {
        return Some((dest.trim().to_string(), false));
    }
    if let Some(n) = dest.strip_prefix("#/p/") {
        return Some((format!("#/p/{}", slug(n)), false));
    }
    if dest.starts_with('#') && !dest.contains(':') {
        return Some((dest.to_string(), false));
    }
    None
}

/// The page laid out. `exists(name)` says whether a wiki page is there.
pub fn html(src: &str, exists: &dyn Fn(&str) -> bool) -> String {
    let src = wiki_links(src);
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    let mut link_stack: Vec<bool> = Vec::new(); // true: an <a> was opened
    let events = Parser::new_ext(&src, opts).map(|ev| match ev {
        // HTML typed into the page is text, never markup
        Event::Html(h) | Event::InlineHtml(h) => Event::Text(h),
        Event::Start(Tag::Link { dest_url, .. }) => match href(&dest_url, exists) {
            Some((h, missing)) => {
                link_stack.push(true);
                let out = h.starts_with("http") || h.starts_with("mailto");
                let class = if missing { " class=\"missing\" title=\"Not written yet\"" } else { "" };
                let rel = if out { " rel=\"noopener noreferrer\" target=\"_blank\"" } else { "" };
                Event::Html(CowStr::from(format!("<a href=\"{}\"{class}{rel}>", esc(&h))))
            }
            None => {
                link_stack.push(false);
                Event::Html(CowStr::from("<span class=\"bad-link\">"))
            }
        },
        Event::End(TagEnd::Link) => Event::Html(CowStr::from(if link_stack.pop().unwrap_or(false) { "</a>" } else { "</span>" })),
        // no picture is fetched from anywhere: an image is a link to it
        Event::Start(Tag::Image { dest_url, .. }) => match href(&dest_url, exists) {
            Some((h, _)) => {
                link_stack.push(true);
                Event::Html(CowStr::from(format!("<a class=\"picture\" href=\"{}\" rel=\"noopener noreferrer\" target=\"_blank\">Picture: ", esc(&h))))
            }
            None => {
                link_stack.push(false);
                Event::Html(CowStr::from("<span class=\"bad-link\">Picture: "))
            }
        },
        Event::End(TagEnd::Image) => Event::Html(CowStr::from(if link_stack.pop().unwrap_or(false) { "</a>" } else { "</span>" })),
        other => other,
    });
    let mut out = String::new();
    pulldown_cmark::html::push_html(&mut out, events);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(s: &str) -> String {
        html(s, &|n| n == "plants")
    }

    #[test]
    fn typed_html_is_shown_as_text() {
        let o = h("<script>alert(1)</script>\n\nA <b onmouseover=x>word</b>");
        assert!(!o.contains("<script"), "{o}");
        assert!(!o.contains("<b "), "{o}");
        assert!(o.contains("&lt;script&gt;"), "{o}");
    }

    #[test]
    fn links_go_only_where_they_may() {
        let o = h("[a](javascript:alert(1)) [b](https://example.org) [c](data:text/html,x) [d](mailto:a@b.c) [e](//evil.example)");
        assert!(!o.contains("javascript:"), "{o}");
        assert!(!o.contains("data:"), "{o}");
        assert!(!o.contains("href=\"//evil"), "{o}");
        assert!(
            o.contains("href=\"https://example.org\" rel=\"noopener noreferrer\""),
            "{o}"
        );
        assert!(o.contains("href=\"mailto:a@b.c\""), "{o}");
        assert_eq!(o.matches("bad-link").count(), 3, "{o}");
    }

    #[test]
    fn pictures_are_links_never_fetched() {
        let o = h("![a cat](https://example.org/cat.png)");
        assert!(!o.contains("<img"), "{o}");
        assert!(o.contains("Picture: a cat"), "{o}");
    }

    #[test]
    fn wiki_links_find_their_page_and_say_when_it_is_not_written() {
        let o = h(
            "See [[Plants]] and [[Animal cells|cells]], not `[[code]]`.\n\n```\n[[fenced]]\n```\n",
        );
        assert!(o.contains("<a href=\"#/p/plants\">Plants</a>"), "{o}");
        assert!(o.contains("<a href=\"#/p/animal-cells\" class=\"missing\" title=\"Not written yet\">cells</a>"), "{o}");
        assert!(o.contains("<code>[[code]]</code>"), "{o}");
        assert!(o.contains("[[fenced]]"), "{o}");
    }

    #[test]
    fn a_tricky_title_cannot_break_out_of_the_link() {
        let o = h("[[a\" onclick=\"x]]");
        // the quote stays in the words, never in the tag
        assert!(
            o.starts_with(
                "<p><a href=\"#/p/a-onclick-x\" class=\"missing\" title=\"Not written yet\">"
            ),
            "{o}"
        );
    }
}
