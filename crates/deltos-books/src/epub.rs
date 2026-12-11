//! What an EPUB says about itself, read on the box (`docs/books.md` §2).
//!
//! An EPUB is a zip: `META-INF/container.xml` names the package file (OPF),
//! whose metadata gives the title, author and language, whose manifest
//! lists every file, and whose spine is the reading order. The table of
//! contents comes from the EPUB 3 navigation document or, failing that,
//! the EPUB 2 NCX. Nothing in the book runs on the box: it is only read.

use std::io::Read;
use std::path::Path;

use serde::Serialize;

/// Largest single entry read out of a book (a bound against zip bombs, not
/// a measurement): a chapter, a picture or a font.
pub const MAX_ENTRY: u64 = 32 * 1024 * 1024;
/// Most entries a book may hold before it is refused as not a book.
const MAX_ENTRIES: usize = 20_000;

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
pub struct Book {
    pub title: Option<String>,
    pub author: Option<String>,
    pub language: Option<String>,
    /// The cover picture's path inside the zip.
    pub cover: Option<String>,
    /// The reading order: each part's path inside the zip, and its name
    /// from the table of contents when it has one.
    pub parts: Vec<Part>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Part {
    pub href: String,
    pub title: Option<String>,
}

/// Read one entry of the zip, at most [`MAX_ENTRY`] bytes.
pub fn entry(file: &Path, name: &str) -> Result<Vec<u8>, String> {
    let f = std::fs::File::open(file).map_err(|e| e.to_string())?;
    let mut z = zip::ZipArchive::new(f).map_err(|e| e.to_string())?;
    if z.len() > MAX_ENTRIES {
        return Err("too many files inside".into());
    }
    read_entry(&mut z, name)
}

fn read_entry<R: std::io::Read + std::io::Seek>(
    z: &mut zip::ZipArchive<R>,
    name: &str,
) -> Result<Vec<u8>, String> {
    let e = z
        .by_name(name)
        .map_err(|_| format!("{name}: not in the book"))?;
    if e.size() > MAX_ENTRY {
        return Err(format!("{name}: too big"));
    }
    let mut out = Vec::with_capacity(e.size() as usize);
    e.take(MAX_ENTRY + 1)
        .read_to_end(&mut out)
        .map_err(|x| x.to_string())?;
    if out.len() as u64 > MAX_ENTRY {
        return Err(format!("{name}: too big"));
    }
    Ok(out)
}

/// A path inside the zip, `rel` taken from the file at `base`, with `..`
/// worked out; `None` if it climbs out of the zip or is not a plain path.
pub fn join(base: &str, rel: &str) -> Option<String> {
    let rel = rel.split(['#', '?']).next().unwrap_or("");
    if rel.is_empty() || rel.contains("://") || rel.starts_with('/') || rel.contains('\\') {
        return None;
    }
    let rel = percent_encoding::percent_decode_str(rel)
        .decode_utf8()
        .ok()?;
    let mut parts: Vec<&str> = base.split('/').collect();
    parts.pop();
    for p in rel.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            x => parts.push(x),
        }
    }
    let out = parts.join("/");
    (!out.is_empty()).then_some(out)
}

fn text(n: roxmltree::Node) -> Option<String> {
    let t: String = n
        .descendants()
        .filter(|d| d.is_text())
        .map(|d| d.text().unwrap_or(""))
        .collect();
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    (!t.is_empty()).then_some(t)
}

/// Read a book's package: title, author, language, cover and reading order.
pub fn read(file: &Path) -> Result<Book, String> {
    let f = std::fs::File::open(file).map_err(|e| e.to_string())?;
    let mut z = zip::ZipArchive::new(f).map_err(|e| e.to_string())?;
    if z.len() > MAX_ENTRIES {
        return Err("too many files inside".into());
    }
    let container = String::from_utf8(read_entry(&mut z, "META-INF/container.xml")?)
        .map_err(|e| e.to_string())?;
    let doc = roxmltree::Document::parse(&container).map_err(|e| e.to_string())?;
    let opf_path = doc
        .descendants()
        .find(|n| n.has_tag_name("rootfile"))
        .and_then(|n| n.attribute("full-path"))
        .ok_or("no package named in container.xml")?
        .to_string();
    let opf = String::from_utf8(read_entry(&mut z, &opf_path)?).map_err(|e| e.to_string())?;
    let doc = roxmltree::Document::parse_with_options(
        &opf,
        roxmltree::ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        },
    )
    .map_err(|e| e.to_string())?;
    let meta = |name: &str| {
        doc.descendants()
            .find(|n| {
                n.tag_name().name() == name
                    && n.parent()
                        .is_some_and(|p| p.tag_name().name() == "metadata")
            })
            .and_then(text)
    };
    let mut book = Book {
        title: meta("title"),
        author: meta("creator"),
        language: meta("language"),
        ..Default::default()
    };

    // the manifest: id → (href, media type, properties)
    let items: Vec<(String, String, String, String)> = doc
        .descendants()
        .filter(|n| n.tag_name().name() == "item")
        .filter_map(|n| {
            let href = join(&opf_path, n.attribute("href")?)?;
            Some((
                n.attribute("id")?.to_string(),
                href,
                n.attribute("media-type").unwrap_or("").to_string(),
                n.attribute("properties").unwrap_or("").to_string(),
            ))
        })
        .collect();
    let by_id = |id: &str| items.iter().find(|i| i.0 == id);

    // the cover: EPUB 3 `cover-image`, or EPUB 2 `<meta name="cover">`
    book.cover = items
        .iter()
        .find(|i| i.3.split_whitespace().any(|p| p == "cover-image"))
        .map(|i| i.1.clone())
        .or_else(|| {
            let id = doc
                .descendants()
                .find(|n| n.tag_name().name() == "meta" && n.attribute("name") == Some("cover"))?
                .attribute("content")?;
            by_id(id).map(|i| i.1.clone())
        })
        .filter(|c| {
            c.rsplit('.').next().is_some_and(|e| {
                matches!(
                    e.to_ascii_lowercase().as_str(),
                    "jpg" | "jpeg" | "png" | "gif" | "webp" | "svg"
                )
            })
        });

    // the spine: the reading order
    let spine = doc.descendants().find(|n| n.tag_name().name() == "spine");
    for r in spine
        .iter()
        .flat_map(|s| s.children())
        .filter(|n| n.tag_name().name() == "itemref")
    {
        if let Some(i) = r.attribute("idref").and_then(by_id) {
            if i.2 == "application/xhtml+xml" || i.2 == "text/html" || i.2.is_empty() {
                book.parts.push(Part {
                    href: i.1.clone(),
                    title: None,
                });
            }
        }
    }
    if book.parts.is_empty() {
        return Err("the book has no pages to read".into());
    }

    // names from the table of contents, first entry per part
    let mut toc: Vec<(String, String)> = Vec::new();
    if let Some(nav) = items
        .iter()
        .find(|i| i.3.split_whitespace().any(|p| p == "nav"))
    {
        if let Ok(b) = read_entry(&mut z, &nav.1) {
            if let Ok(s) = String::from_utf8(b) {
                if let Ok(d) = roxmltree::Document::parse_with_options(
                    &s,
                    roxmltree::ParsingOptions {
                        allow_dtd: true,
                        ..Default::default()
                    },
                ) {
                    let toc_nav = d
                        .descendants()
                        .find(|n| {
                            n.tag_name().name() == "nav"
                                && n.attributes()
                                    .any(|a| a.name() == "type" && a.value() == "toc")
                        })
                        .or_else(|| d.descendants().find(|n| n.tag_name().name() == "nav"));
                    for a in toc_nav
                        .iter()
                        .flat_map(|n| n.descendants())
                        .filter(|n| n.tag_name().name() == "a")
                    {
                        if let (Some(h), Some(t)) =
                            (a.attribute("href").and_then(|h| join(&nav.1, h)), text(a))
                        {
                            toc.push((h, t));
                        }
                    }
                }
            }
        }
    }
    if toc.is_empty() {
        let ncx = spine
            .and_then(|s| s.attribute("toc"))
            .and_then(by_id)
            .or_else(|| items.iter().find(|i| i.2 == "application/x-dtbncx+xml"));
        if let Some(ncx) = ncx {
            if let Ok(b) = read_entry(&mut z, &ncx.1) {
                if let Ok(s) = String::from_utf8(b) {
                    if let Ok(d) = roxmltree::Document::parse_with_options(
                        &s,
                        roxmltree::ParsingOptions {
                            allow_dtd: true,
                            ..Default::default()
                        },
                    ) {
                        for p in d
                            .descendants()
                            .filter(|n| n.tag_name().name() == "navPoint")
                        {
                            let label = p
                                .children()
                                .find(|c| c.tag_name().name() == "navLabel")
                                .and_then(text);
                            let src = p
                                .children()
                                .find(|c| c.tag_name().name() == "content")
                                .and_then(|c| c.attribute("src"))
                                .and_then(|h| join(&ncx.1, h));
                            if let (Some(h), Some(t)) = (src, label) {
                                toc.push((h, t));
                            }
                        }
                    }
                }
            }
        }
    }
    for part in &mut book.parts {
        part.title = toc
            .iter()
            .find(|(h, _)| h == &part.href)
            .map(|(_, t)| t.clone());
    }
    Ok(book)
}

/// The type an entry of a book is served as. Anything not listed is not
/// served (`None`): a book's pages, styles, pictures, fonts and sound only.
pub fn entry_type(name: &str) -> Option<&'static str> {
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "xhtml" | "xht" | "xml" => "application/xhtml+xml; charset=utf-8",
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "mp4" => "video/mp4",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_inside_the_zip_only() {
        assert_eq!(
            join("OEBPS/content.opf", "text/ch1.xhtml").as_deref(),
            Some("OEBPS/text/ch1.xhtml")
        );
        assert_eq!(
            join("OEBPS/text/ch1.xhtml", "../img/a%20b.png").as_deref(),
            Some("OEBPS/img/a b.png")
        );
        assert_eq!(
            join("OEBPS/text/ch1.xhtml", "ch2.xhtml#s3").as_deref(),
            Some("OEBPS/text/ch2.xhtml")
        );
        assert_eq!(join("content.opf", "../../etc/passwd"), None);
        assert_eq!(join("a/b.xhtml", "https://example.org/x"), None);
        assert_eq!(join("a/b.xhtml", "/abs"), None);
        assert_eq!(join("a/b.xhtml", "#top"), None);
    }

    #[test]
    fn serves_book_files_only() {
        assert!(entry_type("OEBPS/ch1.xhtml")
            .unwrap()
            .starts_with("application/xhtml+xml"));
        assert_eq!(entry_type("x/cover.JPG"), Some("image/jpeg"));
        assert_eq!(entry_type("x/script.js"), None);
        assert_eq!(entry_type("META-INF/encryption"), None);
    }
}
