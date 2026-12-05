//! Wax Service Shell engine, end to end: every importer, the reports, and
//! the edition lifecycle (refresh → update → rollback → gc).

mod common;

use common::*;
use std::fs;
use std::path::Path;
use wax_core::WaxReader;
use wss_core::report::NoteKind;
use wss_core::{convert, detect, manage, refresh, SourceKind};

fn write(dir: &Path, rel: &str, bytes: impl AsRef<[u8]>) {
    let p = dir.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, bytes).unwrap();
}

fn site(dir: &Path) {
    write(dir, "index.html", r#"<!doctype html><html lang="en"><head><title>Garden Science</title><link rel="stylesheet" href="style.css"></head><body><h1>Garden Science</h1><p>Start with <a href="plants/leaf.html">leaves</a>.</p><h2>Soil</h2><p>Worms aerate the soil.</p></body></html>"#);
    write(dir, "plants/leaf.html", "<html><head><title>Leaves</title></head><body><h1>Leaves</h1><p>Photosynthesis happens in chloroplasts.</p></body></html>");
    write(dir, "style.css", "body{background:url(img/bg.png)}");
    write(dir, "img/bg.png", png());
    write(dir, "media/clip.mp4", b"not really a video");
    write(dir, "downloads/tools.zip", b"PK not really a zip");
    write(dir, "_assets/clash.css", "p{}");
    write(dir, "docs/handout.pdf", pdf("Seed Handout", "Ms Rivera", &["Germination needs water", "Seedlings need light"]));
}

// ===========================================================================
// detection
// ===========================================================================

#[test]
fn sources_are_recognised_by_content() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("renamed.bin");
    fs::write(&p, pdf("T", "A", &["x"])).unwrap();
    assert_eq!(detect(p.to_str().unwrap()).unwrap(), SourceKind::Pdf);
    let e = d.path().join("book.zip");
    fs::write(&e, epub("B", None, &[("One", "x")], &[])).unwrap();
    assert_eq!(detect(e.to_str().unwrap()).unwrap(), SourceKind::Epub);
    assert_eq!(detect(committed_zim("small-ns6.1.zim").to_str().unwrap()).unwrap(), SourceKind::Zim);
    assert_eq!(detect(d.path().to_str().unwrap()).unwrap(), SourceKind::Folder);
    assert_eq!(detect("https://example.org/").unwrap(), SourceKind::Website);
    let junk = d.path().join("notes.txt");
    fs::write(&junk, "hello").unwrap();
    assert!(detect(junk.to_str().unwrap()).is_err());
}

// ===========================================================================
// ZIM: delegated to zim2wax, at level 19
// ===========================================================================

#[test]
fn zim_conversion_is_zim2wax_at_level_19_byte_for_byte() {
    let d = tempfile::tempdir().unwrap();
    let via_wss = d.path().join("wss.wax");
    let mut r = recipe();
    r.pack.version = None; // a ZIM states its own
    r.pack.attribution = None;
    r.pack.license = Some("CC-BY-SA-4.0".into());
    let o = convert(committed_zim("small-ns6.1.zim").to_str().unwrap(), &via_wss, &r).unwrap();
    assert_eq!(o.kind, SourceKind::Zim);
    assert_eq!(o.zstd_level, 19);
    assert!(o.indexed > 0);

    // The same ZIM through zim2wax directly, as a box would run it.
    let direct = d.path().join("direct.wax");
    zim2wax::convert(&committed_zim("small-ns6.1.zim"), &direct, &wss_core::importers::zim::options(&r).unwrap()).unwrap();
    assert_eq!(sha256_file(&via_wss), sha256_file(&direct), "one importer, three places");
    assert_eq!(build_report(&via_wss)["archive_filename"], "wss.wax");

    // A recipe that tries to override what the ZIM states is refused.
    let mut bad = r.clone();
    bad.pack.version = Some("2026.11.1".into());
    let err = convert(committed_zim("small-ns6.1.zim").to_str().unwrap(), &d.path().join("x.wax"), &bad).unwrap_err();
    assert!(err.to_string().contains("version cannot be set for a ZIM"), "{err}");
}

#[test]
fn level_19_is_smaller_than_level_3_on_text() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("src");
    // Varied prose (a fixed pseudo-random walk over a word list), so the
    // level matters the way it does on real articles.
    let words = ["water", "cycle", "ocean", "cloud", "rain", "river", "evaporates", "condenses", "falls", "land",
        "soil", "plants", "roots", "sun", "heat", "vapour", "air", "cold", "mountain", "snow", "melts", "flows",
        "sea", "salt", "fresh", "lake", "ground", "aquifer", "wells", "people", "drink", "farm"];
    let mut x: u32 = 12345;
    for i in 0..60 {
        let mut text = String::new();
        for _ in 0..600 {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            text.push_str(words[(x >> 16) as usize % words.len()]);
            text.push(if (x >> 8).is_multiple_of(11) { '.' } else { ' ' });
        }
        write(&src, &format!("p{i}.html"), format!("<html><head><title>Page {i}</title></head><body><h1>Page {i}</h1><p>{text}</p></body></html>"));
    }
    write(&src, "index.html", "<html><head><title>Index</title></head><body>i</body></html>");
    let mut sizes = vec![];
    for level in [3, 19] {
        let mut r = recipe();
        r.build.zstd_level = level;
        let out = d.path().join(format!("l{level}.wax"));
        convert(src.to_str().unwrap(), &out, &r).unwrap();
        let i = manage::inspect(&out).unwrap();
        sizes.push(i.stored_bytes_by_codec.values().sum::<u64>());
    }
    assert!(sizes[1] < sizes[0], "level 19 {} should beat level 3 {}", sizes[1], sizes[0]);
}

// ===========================================================================
// folders
// ===========================================================================

#[test]
fn a_folder_becomes_a_searchable_pack_and_reports_what_it_left_out() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("site");
    site(&src);
    let out = d.path().join("garden.wax");
    let o = convert(src.to_str().unwrap(), &out, &recipe()).unwrap();
    assert_eq!(o.kind, SourceKind::Folder);

    let r = WaxReader::open(&out).unwrap();
    let m = r.manifest();
    assert_eq!(m["name"], "Garden Science", "from the start page's <title>");
    assert_eq!(m["entry_point"], "index.html");
    assert_eq!(m["languages"], "en");
    assert_eq!(m["version"], "2026.11.1");
    assert_eq!(m["icon"], "_assets/icon.png");
    // the tree is kept, so relative links work unchanged
    assert!(r.read("plants/leaf.html").unwrap().starts_with(b"<html>"));
    assert_eq!(r.read("img/bg.png").unwrap(), png());
    // the PDF is kept and gets a searchable text page
    assert!(r.contains("docs/handout.pdf").unwrap());
    let tp = "_assets/wss/pdf/docs/handout.pdf.html";
    let page = String::from_utf8(r.read(tp).unwrap()).unwrap();
    assert!(page.contains("Germination needs water") && page.contains("id=\"page-2\""), "{page}");
    // search over pages and the PDF text, with passages
    assert_eq!(r.search_tokenizer(), Some("wax-bigram-16"));
    assert_eq!(r.search("chloroplasts", 5).unwrap()[0].path, "plants/leaf.html");
    assert_eq!(r.search("seedlings", 5).unwrap()[0].path, tp);
    assert!(r.passages("index.html").unwrap().len() >= 2);

    // nothing dropped silently
    // video is carried as it is; a kind packs don't carry is reported
    assert_eq!(r.read("media/clip.mp4").unwrap(), b"not really a video");
    assert_eq!(r.entry("media/clip.mp4").unwrap().compression, "none");
    assert!(!r.contains("downloads/tools.zip").unwrap());
    assert!(!r.contains("_assets/clash.css").unwrap());
    assert_eq!(o.notes.count(NoteKind::UnsupportedType), 1);
    assert_eq!(o.notes.count(NoteKind::ReservedPrefix), 1);
    let v = build_report(&out);
    assert_only_contract_codes(&v);
    assert_eq!(v["skipped_count"], 2);
    assert_eq!(v["archive_filename"], "garden.wax");
    // an operator-supplied license is reviewed, not trusted (Contract §11)
    assert_eq!(v["license_review_required"], true);
    assert!(o.warnings.contains_key("license_operator_supplied"));
    assert!(o.warnings.contains_key("icon_generated"));
    let report: serde_json::Value = serde_json::from_str(&fs::read_to_string(&o.import_report).unwrap()).unwrap();
    assert_eq!(report["notes"]["counts"]["unsupported_type"], 1);
    assert!(!out.with_extension("wax.partial").exists());

    assert!(manage::verify(&out, None, false).unwrap().ok);
}

#[test]
fn the_same_folder_builds_the_same_bytes() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("site");
    site(&src);
    let (a, b) = (d.path().join("a.wax"), d.path().join("b.wax"));
    convert(src.to_str().unwrap(), &a, &recipe()).unwrap();
    convert(src.to_str().unwrap(), &b, &recipe()).unwrap();
    assert_eq!(sha256_file(&a), sha256_file(&b));
}

#[test]
fn missing_facts_stop_the_build_with_a_question() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("site");
    site(&src);
    let out = d.path().join("x.wax");
    for (strip, needle) in [("license", "license is required"), ("attribution", "attribution is required"), ("version", "version is required"), ("category", "category is required")] {
        let mut r = recipe();
        match strip {
            "license" => r.pack.license = None,
            "attribution" => r.pack.attribution = None,
            "version" => r.pack.version = None,
            _ => r.pack.category = None,
        }
        let e = convert(src.to_str().unwrap(), &out, &r).unwrap_err().to_string();
        assert!(e.contains(needle), "{strip}: {e}");
        assert!(!out.exists(), "a failed build leaves nothing at the output path");
    }
    // a folder with no obvious start page asks for one
    let multi = d.path().join("multi");
    write(&multi, "a.html", "<p>a</p>");
    write(&multi, "b.html", "<p>b</p>");
    let mut r = recipe();
    r.pack.name = Some("Multi".into());
    let e = convert(multi.to_str().unwrap(), &out, &r).unwrap_err().to_string();
    assert!(e.contains("entry_point is required"), "{e}");
    r.pack.entry_point = Some("b.html".into());
    convert(multi.to_str().unwrap(), &out, &r).unwrap();
}

// ===========================================================================
// EPUB
// ===========================================================================

#[test]
fn an_epub_becomes_a_book_with_contents_chapter_links_and_search() {
    let d = tempfile::tempdir().unwrap();
    let book = d.path().join("rivers.epub");
    fs::write(&book, epub("Rivers of the World", Some("CC-BY-4.0"), &[("The Nile", "The Nile flows north."), ("The Amazon", "The Amazon carries the most water.")], &[])).unwrap();
    let out = d.path().join("rivers.wax");
    let mut r = recipe();
    r.pack.license = None;
    r.pack.attribution = None;
    let o = convert(book.to_str().unwrap(), &out, &r).unwrap();
    assert_eq!(o.kind, SourceKind::Epub);
    let rd = WaxReader::open(&out).unwrap();
    let m = rd.manifest();
    assert_eq!(m["name"], "Rivers of the World");
    assert_eq!(m["attribution"], "Ada Writer");
    assert_eq!(m["license"], "CC-BY-4.0");
    assert_eq!(m["languages"], "en");
    assert_eq!(m["entry_point"], "_assets/wss/contents.html");
    assert_eq!(m["icon"], "OEBPS/img/cover.png", "the PNG cover is the icon");
    // the book stated its license: nothing operator-supplied, no review
    let v = build_report(&out);
    assert_eq!(v["license_review_required"], false);
    assert_only_contract_codes(&v);

    let contents = String::from_utf8(rd.read("_assets/wss/contents.html").unwrap()).unwrap();
    assert!(contents.contains(r#"<a href="/OEBPS/text/ch0.xhtml">The Nile</a>"#), "{contents}");
    let ch0 = String::from_utf8(rd.read("OEBPS/text/ch0.xhtml").unwrap()).unwrap();
    assert!(ch0.contains(r#"href="/OEBPS/text/ch1.xhtml" rel="next""#) && !ch0.contains("rel=\"prev\""), "{ch0}");
    assert_eq!(rd.entry("OEBPS/text/ch1.xhtml").unwrap().title.as_deref(), Some("The Amazon"));
    assert_eq!(rd.search("amazon", 5).unwrap()[0].path, "OEBPS/text/ch1.xhtml");
    assert!(!rd.contains("mimetype").unwrap() && !rd.contains("META-INF/container.xml").unwrap());
}

/// Clear the zip "names are UTF-8" flag (bit 11) on every entry, as the
/// tools that zipped many real books leave it.
fn clear_utf8_flag(zip: &mut [u8]) {
    let mut i = 0;
    while i + 10 <= zip.len() {
        let at = match &zip[i..i + 4] {
            [b'P', b'K', 3, 4] => Some(i + 6),
            [b'P', b'K', 1, 2] => Some(i + 8),
            _ => None,
        };
        if let Some(f) = at {
            zip[f + 1] &= !0x08;
        }
        i += 1;
    }
}

#[test]
fn a_japanese_epub_without_the_zip_utf8_flag_keeps_its_chapters_and_search() {
    // Found converting the IDPF 草枕 sample: chapters named 一.xhtml were
    // read as CP437 (Σ╕Ç.xhtml), missed the spine, and the book had no
    // search. OCF requires UTF-8 names, flag or not.
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    let d = tempfile::tempdir().unwrap();
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut z = zip::ZipWriter::new(&mut buf);
        let o = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        z.start_file("mimetype", o).unwrap();
        z.write_all(b"application/epub+zip").unwrap();
        z.start_file("META-INF/container.xml", o).unwrap();
        z.write_all(br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OPS/package.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#).unwrap();
        z.start_file("OPS/package.opf", o).unwrap();
        z.write_all(r#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="id">urn:uuid:2</dc:identifier><dc:title>草枕</dc:title><dc:creator>夏目 漱石</dc:creator><dc:language>ja</dc:language><dc:rights>CC0-1.0</dc:rights></metadata><manifest><item id="c1" href="xhtml/一.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/></spine></package>"#.as_bytes()).unwrap();
        z.start_file("OPS/xhtml/一.xhtml", o).unwrap();
        z.write_all(r#"<?xml version="1.0"?><html xmlns="http://www.w3.org/1999/xhtml"><head><title>一</title></head><body><p>山路を登りながら、こう考えた。</p><p><ruby>智<rt>ち</rt></ruby>に働けば<ruby>角<rt>かど</rt></ruby>が立つ。</p></body></html>"#.as_bytes()).unwrap();
        z.finish().unwrap();
    }
    let mut bytes = buf.into_inner();
    clear_utf8_flag(&mut bytes);
    let book = d.path().join("kusamakura.epub");
    fs::write(&book, &bytes).unwrap();
    let out = d.path().join("kusamakura.wax");
    convert(book.to_str().unwrap(), &out, &recipe()).unwrap();
    let rd = WaxReader::open(&out).unwrap();
    assert!(rd.contains("OPS/xhtml/一.xhtml").unwrap(), "the chapter keeps its UTF-8 name");
    assert_eq!(rd.entry("OPS/xhtml/一.xhtml").unwrap().title.as_deref(), Some("一"));
    // a phrase across ruby: the reading (ち, かど) is not part of the text
    let find = |q: &str| rd.search(&wax_core::tokenize::match_expr(q, false).unwrap(), 5).unwrap();
    assert_eq!(find("智に働けば角が立つ")[0].path, "OPS/xhtml/一.xhtml");
    assert_eq!(find("こう考えた")[0].path, "OPS/xhtml/一.xhtml");
}

/// An EPUB 3 package with these metadata children, one chapter, no dc:rights
/// unless the caller puts it in.
fn epub3_with_metadata(meta: &str) -> Vec<u8> {
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut z = zip::ZipWriter::new(&mut buf);
        let o = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        z.start_file("mimetype", o).unwrap();
        z.write_all(b"application/epub+zip").unwrap();
        z.start_file("META-INF/container.xml", o).unwrap();
        z.write_all(br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OPS/package.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#).unwrap();
        z.start_file("OPS/package.opf", o).unwrap();
        z.write_all(format!(r#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="id">urn:uuid:3</dc:identifier><dc:title>草枕</dc:title><dc:creator>夏目 漱石</dc:creator><dc:language>ja</dc:language>{meta}</metadata><manifest><item id="c1" href="一.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/></spine></package>"#).as_bytes()).unwrap();
        z.start_file("OPS/一.xhtml", o).unwrap();
        z.write_all(r#"<?xml version="1.0"?><html xmlns="http://www.w3.org/1999/xhtml"><head><title>一</title></head><body><p>山路を登りながら、こう考えた。</p></body></html>"#.as_bytes()).unwrap();
        z.finish().unwrap();
    }
    buf.into_inner()
}

#[test]
fn an_epub3_licence_stated_as_dcterms_license_is_the_packs_licence() {
    // Found converting the IDPF 草枕 sample (2026-11-29): the book states its
    // licence only as <meta property="dcterms:license"> (CC0 for the text,
    // a different licence refining the audio). WSS read dc:rights only, so it
    // asked the operator for a licence, who could easily type the wrong one.
    const CC0: &str = "http://creativecommons.org/publicdomain/zero/1.0/";
    let d = tempfile::tempdir().unwrap();
    let mut r = recipe();
    r.pack.license = None;
    let meta = format!(
        r##"<meta property="dcterms:rights">EPUB日本語拡張仕様策定プロジェクト</meta><meta property="dcterms:license" refines="#audio" scheme="xsd:anyURI">http://creativecommons.org/licenses/by-nc-sa/3.0/</meta><meta property="dcterms:license" scheme="xsd:anyURI">{CC0}</meta>"##
    );
    let book = d.path().join("k.epub");
    fs::write(&book, epub3_with_metadata(&meta)).unwrap();
    let out = d.path().join("k.wax");
    let o = convert(book.to_str().unwrap(), &out, &r).unwrap();
    assert_eq!(WaxReader::open(&out).unwrap().manifest()["license"], CC0, "the book-level licence, not the audio's");
    assert!(!o.warnings.contains_key("license_operator_supplied"), "the book stated it");
    // a URI is not an SPDX id: it is reviewed, never mapped by guesswork
    assert_eq!(build_report(&out)["license_review_required"], true);

    // with both, the licence wins over a copyright line in dc:rights
    let meta = format!(r#"<dc:rights>© 2001 Somebody</dc:rights><meta property="dcterms:license">{CC0}</meta>"#);
    fs::write(&book, epub3_with_metadata(&meta)).unwrap();
    convert(book.to_str().unwrap(), &out, &r).unwrap();
    assert_eq!(WaxReader::open(&out).unwrap().manifest()["license"], CC0);

    // only a licence that refines something else is not the book's: asked for
    let meta = r##"<meta property="dcterms:license" refines="#audio">http://creativecommons.org/licenses/by-nc-sa/3.0/</meta>"##;
    fs::write(&book, epub3_with_metadata(meta)).unwrap();
    let e = convert(book.to_str().unwrap(), &out, &r).unwrap_err().to_string();
    assert!(e.contains("license is required"), "{e}");
}

#[test]
fn a_drm_protected_epub_is_refused_but_font_obfuscation_is_carried() {
    let d = tempfile::tempdir().unwrap();
    let enc = |alg: &str| {
        format!(r#"<encryption xmlns="urn:oasis:names:tc:opendocument:xmlns:container" xmlns:enc="http://www.w3.org/2001/04/xmlenc#"><enc:EncryptedData><enc:EncryptionMethod Algorithm="{alg}"/><enc:CipherData><enc:CipherReference URI="OEBPS/font.ttf"/></enc:CipherData></enc:EncryptedData></encryption>"#).into_bytes()
    };
    let drm = d.path().join("drm.epub");
    fs::write(&drm, epub("Locked", Some("CC0-1.0"), &[("One", "x")], &[("META-INF/encryption.xml", enc("http://www.w3.org/2001/04/xmlenc#aes128-cbc")), ("OEBPS/font.ttf", vec![0; 64])])).unwrap();
    let e = convert(drm.to_str().unwrap(), &d.path().join("drm.wax"), &recipe()).unwrap_err().to_string();
    assert!(e.contains("DRM"), "{e}");

    let obf = d.path().join("obf.epub");
    fs::write(&obf, epub("Fonts", Some("CC0-1.0"), &[("One", "x")], &[("META-INF/encryption.xml", enc("http://www.idpf.org/2008/embedding")), ("OEBPS/font.ttf", vec![0; 64])])).unwrap();
    let o = convert(obf.to_str().unwrap(), &d.path().join("obf.wax"), &recipe()).unwrap();
    assert_eq!(o.notes.count(NoteKind::ObfuscatedFont), 1);
    assert_eq!(warning(&build_report(&d.path().join("obf.wax")), "kept_unopened"), 1);
}

// ===========================================================================
// PDF
// ===========================================================================

#[test]
fn a_pdf_is_kept_whole_with_a_text_page_per_page() {
    let d = tempfile::tempdir().unwrap();
    let file = d.path().join("volcanoes.pdf");
    let bytes = pdf("Volcanoes", "Dr Lava", &["Magma rises through the crust", "Basalt cools quickly"]);
    fs::write(&file, &bytes).unwrap();
    let out = d.path().join("v.wax");
    let mut r = recipe();
    r.pack.attribution = None;
    let o = convert(file.to_str().unwrap(), &out, &r).unwrap();
    assert_eq!(o.kind, SourceKind::Pdf);
    let rd = WaxReader::open(&out).unwrap();
    assert_eq!(rd.manifest()["name"], "Volcanoes");
    assert_eq!(rd.manifest()["attribution"], "Dr Lava", "the PDF's Author");
    assert_eq!(rd.read("volcanoes.pdf").unwrap(), bytes, "the original is kept byte for byte");
    assert_eq!(rd.entry("volcanoes.pdf").unwrap().compression, "none");
    let entry = rd.manifest()["entry_point"].clone();
    assert_eq!(entry, "_assets/wss/pdf/volcanoes.pdf.html");
    let hit = &rd.search_passages("basalt", 3).unwrap()[0];
    assert_eq!(hit.path, entry);
    assert!(o.notes.is_empty(), "{:?}", o.notes);
}

#[test]
fn a_pdf_without_text_is_carried_and_reported() {
    let d = tempfile::tempdir().unwrap();
    let file = d.path().join("scan.pdf");
    fs::write(&file, pdf("Scan", "Archive", &[""])).unwrap();
    let out = d.path().join("s.wax");
    let o = convert(file.to_str().unwrap(), &out, &recipe()).unwrap();
    assert_eq!(o.notes.count(NoteKind::NoSearchableText), 1);
    assert!(WaxReader::open(&out).unwrap().contains("scan.pdf").unwrap());
    let v = build_report(&out);
    assert_eq!(warning(&v, "no_searchable_text"), 1);
    assert_eq!(v["skipped_count"], 0, "carried, so not skipped");
    assert_only_contract_codes(&v);
}

// ===========================================================================
// website capture
// ===========================================================================

#[test]
fn a_website_is_captured_politely_and_works_offline() {
    let base = serve(vec![
        ("/robots.txt", "text/plain", b"User-agent: *\nDisallow: /docs/private/\n".to_vec()),
        ("/docs/", "text/html", br#"<html lang="en"><head><title>Field Guide</title><link rel="stylesheet" href="/static/site.css"></head><body><h1>Field Guide</h1><a href="birds.html#robin">Birds</a> <a href="private/notes.html">private</a> <a href="https://elsewhere.example/x">elsewhere</a> <a href="/outside.html">outside the prefix</a> <a href="list.html?page=2">page 2</a> <a href="old.html">old</a></body></html>"#.to_vec()),
        ("/docs/birds.html", "text/html; charset=utf-8", br#"<html><head><title>Birds</title></head><body><h2 id="robin">Robin</h2><p>Robins sing at dawn.</p><img src="/static/robin.png"><a href="./">home</a></body></html>"#.to_vec()),
        ("/docs/private/notes.html", "text/html", b"<p>secret</p>".to_vec()),
        ("/docs/list.html?page=2", "text/html", b"<html><body><p>Second page of the list</p></body></html>".to_vec()),
        ("/docs/old.html", "redirect:/docs/birds.html", vec![]),
        ("/outside.html", "text/html", b"<p>outside</p>".to_vec()),
        ("/static/site.css", "text/css", b"body{background:url(bg.png)}".to_vec()),
        ("/static/bg.png", "image/png", png()),
        ("/static/robin.png", "image/png", png()),
    ]);
    let d = tempfile::tempdir().unwrap();
    let out = d.path().join("guide.wax");
    let o = convert(&format!("{base}/docs/"), &out, &recipe()).unwrap();
    assert_eq!(o.kind, SourceKind::Website);
    let r = WaxReader::open(&out).unwrap();
    assert_eq!(r.manifest()["entry_point"], "docs/index.html");
    assert_eq!(r.manifest()["name"], "Field Guide");
    for p in ["docs/index.html", "docs/birds.html", "static/site.css", "static/bg.png", "static/robin.png"] {
        assert!(r.contains(p).unwrap(), "missing {p}");
    }
    assert!(r.paths().any(|p| p.unwrap().starts_with("docs/list__q")), "query pages get their own file");
    assert!(!r.contains("docs/private/notes.html").unwrap(), "robots.txt is obeyed");
    assert!(!r.contains("outside.html").unwrap(), "pages outside the prefix are not followed");
    // links point at pack paths; other sites are left alone
    let home = String::from_utf8(r.read("docs/index.html").unwrap()).unwrap();
    assert!(home.contains(r#"href="/docs/birds.html#robin""#), "{home}");
    assert!(home.contains(r#"href="/static/site.css""#), "{home}");
    assert!(home.contains("https://elsewhere.example/x"));
    let birds = String::from_utf8(r.read("docs/birds.html").unwrap()).unwrap();
    assert!(birds.contains(r#"href="/docs/index.html""#), "{birds}");
    // a redirect becomes an alias
    assert_eq!(r.resolve("docs/old.html").unwrap().entry.path, "docs/birds.html");
    assert_eq!(r.search("robins", 5).unwrap()[0].path, "docs/birds.html");

    assert!(o.notes.count(NoteKind::UncapturedPage) >= 1);
    assert_eq!(o.notes.count(NoteKind::ExternalReference), 1);
    let report: serde_json::Value = serde_json::from_str(&fs::read_to_string(&o.import_report).unwrap()).unwrap();
    assert_eq!(report["url_map"][format!("{base}/docs/birds.html")], "docs/birds.html");
    let v = build_report(&out);
    assert_only_contract_codes(&v);
    // robots.txt-blocked page, and the out-of-prefix page is simply not followed
    assert_eq!(warning(&v, "uncaptured_page"), o.notes.count(NoteKind::UncapturedPage));
    assert_eq!(v["skipped_count"].as_u64().unwrap(), o.notes.count(NoteKind::UncapturedPage));
    assert_eq!(warning(&v, "external_reference"), 1, "one reference to elsewhere.example");
}

#[test]
fn a_crawl_stops_at_its_page_limit_and_says_so() {
    let base = serve(vec![
        ("/a.html", "text/html", br#"<a href="b.html">b</a><a href="c.html">c</a>"#.to_vec()),
        ("/b.html", "text/html", b"<p>b</p>".to_vec()),
        ("/c.html", "text/html", b"<p>c</p>".to_vec()),
    ]);
    let d = tempfile::tempdir().unwrap();
    let mut r = recipe();
    r.pack.name = Some("Limited".into());
    r.crawl.max_pages = Some(2);
    let o = convert(&format!("{base}/a.html"), &d.path().join("l.wax"), &r).unwrap();
    assert_eq!(o.entries, 3, "two pages plus the generated icon");
    assert!(o.notes.notes.iter().any(|n| n.detail.contains("page limit")));
    let v = build_report(&d.path().join("l.wax"));
    assert_eq!(warning(&v, "uncaptured_page"), 1, "c.html was never fetched");
    assert_eq!(v["skipped_count"], 1);
}

#[test]
fn with_no_limits_a_crawl_reaches_deep_pages_and_stops_on_endless_addresses() {
    let base = serve_fn(|target| {
        let html = |b: String| Some(("text/html".to_string(), b.into_bytes()));
        if target == "/index.html" {
            return html(r#"<a href="list/p1.html">list</a> <a href="cal?m=1">calendar</a> <a href="loop/">loop</a>"#.into());
        }
        if let Some(n) = target.strip_prefix("/list/p").and_then(|t| t.strip_suffix(".html")).and_then(|n| n.parse::<u32>().ok()) {
            let next = if n < 30 { format!(r#"<a href="p{}.html">next</a>"#, n + 1) } else { String::new() };
            return html(format!("<h1>Page {n}</h1>{next}"));
        }
        if let Some(m) = target.strip_prefix("/cal?m=").and_then(|m| m.parse::<u32>().ok()) {
            return html(format!(r#"<p>month {m}</p><a href="cal?m={}">next month</a>"#, m + 1));
        }
        if target.starts_with("/loop/") {
            return html(r#"<p>deeper</p><a href="x/">again</a>"#.into());
        }
        None
    });
    let d = tempfile::tempdir().unwrap();
    let mut r = recipe();
    r.pack.name = Some("No limits".into());
    assert_eq!((r.crawl.max_pages, r.crawl.max_depth), (None, None), "no limits unless set");
    let out = d.path().join("n.wax");
    let o = convert(&format!("{base}/index.html"), &out, &r).unwrap();
    let wr = WaxReader::open(&out).unwrap();
    assert!(wr.contains("list/p30.html").unwrap(), "30 clicks deep is still captured");
    let cal = wr.entries().filter_map(|e| e.ok()).filter(|e| e.path.starts_with("cal")).count();
    assert_eq!(cal, wss_core::importers::web::MAX_QUERY_VARIANTS, "a calendar is followed this far, then stopped");
    assert!(wr.contains("loop/x/x/x/index.html").unwrap() || wr.entries().filter_map(|e| e.ok()).any(|e| e.path.starts_with("loop/x/x/x")));
    assert!(!wr.entries().filter_map(|e| e.ok()).any(|e| e.path.starts_with("loop/x/x/x/x")), "a folder repeated a fourth time is not followed");
    let said: Vec<&str> = o.notes.notes.iter().map(|n| n.detail.as_str()).collect();
    assert!(said.iter().any(|d| d.contains("look like an endless set") && d.contains("/cal?")), "{said:?}");
    assert!(said.iter().any(|d| d.contains("look like an endless set") && d.contains("/loop/")), "{said:?}");
    assert!(!said.iter().any(|d| d.contains("page limit")));

    // a depth set by the person is kept to, and said
    let mut r = recipe();
    r.pack.name = Some("Shallow".into());
    r.crawl.max_depth = Some(3);
    let o = convert(&format!("{base}/index.html"), &d.path().join("s.wax"), &r).unwrap();
    let wr = WaxReader::open(d.path().join("s.wax")).unwrap();
    assert!(wr.contains("list/p3.html").unwrap() && !wr.contains("list/p4.html").unwrap(), "p3 is 3 clicks away, p4 is 4");
    assert!(o.notes.notes.iter().any(|n| n.detail.contains("more than 3 clicks")), "a depth limit is reported, not silent");
}

#[test]
fn big_files_stream_from_disk_on_a_website_and_in_a_folder() {
    // past the size where a file is staged as a file, not held in memory
    let big: Vec<u8> = (0..(wss_core::stage::FILE_AT as usize * 2 + 12345)).map(|i| (i * 31 % 251) as u8).collect();
    let page = br#"<!doctype html><title>Lectures</title><video src="talk.webm"></video>"#.to_vec();
    let base = serve(vec![("/index.html", "text/html", page.clone()), ("/talk.webm", "video/webm", big.clone())]);
    let d = tempfile::tempdir().unwrap();
    let mut r = recipe();
    r.pack.name = Some("Lectures".into());
    let out = d.path().join("w.wax");
    convert(&format!("{base}/index.html"), &out, &r).unwrap();
    let wr = WaxReader::open(&out).unwrap();
    assert_eq!(wr.read("talk.webm").unwrap(), big, "the video, byte for byte");
    assert_eq!(wr.entry("talk.webm").unwrap().compression, "none");
    assert!(String::from_utf8(wr.read("index.html").unwrap()).unwrap().contains(r#"src="/talk.webm""#));

    let src = d.path().join("folder");
    write(&src, "index.html", std::str::from_utf8(&page).unwrap());
    fs::write(src.join("talk.webm"), &big).unwrap();
    let out = d.path().join("f.wax");
    convert(src.to_str().unwrap(), &out, &recipe()).unwrap();
    assert_eq!(WaxReader::open(&out).unwrap().read("talk.webm").unwrap(), big);
}

/// ffmpeg, or `None` after a loud skip line (`WSS_REQUIRE_FFMPEG=1` makes a
/// missing ffmpeg a failure instead).
fn ffmpeg_or_skip(test: &str) -> Option<std::path::PathBuf> {
    match zim2wax::media::find_ffmpeg() {
        Some(f) => Some(f),
        None if std::env::var_os("WSS_REQUIRE_FFMPEG").is_some() => panic!("{test}: ffmpeg is required (WSS_REQUIRE_FFMPEG) but was not found"),
        None => {
            eprintln!("SKIPPED ({test}): ffmpeg not found; set WSS_FFMPEG or put it on PATH");
            None
        }
    }
}

/// A real 720p test video, `secs` long, made by ffmpeg.
fn make_video(ffmpeg: &Path, out: &Path, codec: &[&str]) {
    let ok = std::process::Command::new(ffmpeg)
        .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=duration=3:size=1280x720:rate=25", "-f", "lavfi", "-i", "sine=frequency=330:duration=3"])
        .args(codec)
        .arg(out)
        .status()
        .unwrap()
        .success();
    assert!(ok, "making {}", out.display());
}

fn video_height(ffmpeg: &Path, bytes: &[u8]) -> u32 {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("v");
    fs::write(&p, bytes).unwrap();
    let out = std::process::Command::new(ffmpeg).args(["-hide_banner", "-i"]).arg(&p).output().unwrap();
    let info = String::from_utf8_lossy(&out.stderr);
    let line = info.lines().find(|l| l.contains("Video:")).unwrap_or_else(|| panic!("no video stream: {info}"));
    let dims = line.split([' ', ',']).find(|w| w.contains('x') && w.split('x').all(|n| n.parse::<u32>().is_ok())).unwrap();
    dims.split('x').nth(1).unwrap().parse().unwrap()
}

#[test]
fn videos_can_be_made_smaller_reproducibly_and_a_broken_one_is_kept() {
    let Some(ff) = ffmpeg_or_skip("videos_can_be_made_smaller") else { return };
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("site");
    write(&src, "index.html", r#"<!doctype html><title>Clinic</title><video src="wash.webm"></video><video src="suture.mp4"></video><video src="broken.mp4"></video>"#);
    make_video(&ff, &src.join("wash.webm"), &["-c:v", "libvpx-vp9", "-b:v", "2M", "-c:a", "libopus"]);
    make_video(&ff, &src.join("suture.mp4"), &["-c:v", "libx264", "-b:v", "2M", "-c:a", "aac"]);
    write(&src, "broken.mp4", "not a video at all");
    let originals: Vec<Vec<u8>> = ["wash.webm", "suture.mp4"].iter().map(|f| fs::read(src.join(f)).unwrap()).collect();

    // off by default: carried as they are
    let plain = d.path().join("plain.wax");
    convert(src.to_str().unwrap(), &plain, &recipe()).unwrap();
    assert_eq!(WaxReader::open(&plain).unwrap().read("wash.webm").unwrap(), originals[0]);

    let mut r = recipe();
    r.build.smaller_videos = true;
    r.build.created_at = Some(1_764_892_800);
    r.build.archive_uuid = Some("6f0d1c7e-2b9a-4c11-8e33-5b1f7a9d2c44".into());
    let a = d.path().join("a.wax");
    let o = convert(src.to_str().unwrap(), &a, &r).unwrap();
    assert_eq!(o.videos_made_smaller, 2);
    let wr = WaxReader::open(&a).unwrap();
    for (i, path) in ["wash.webm", "suture.mp4"].iter().enumerate() {
        let small = wr.read(path).unwrap();
        assert!(small.len() < originals[i].len(), "{path}: {} is not smaller than {}", small.len(), originals[i].len());
        assert_eq!(video_height(&ff, &small), 480, "{path} is 480 lines");
        assert_eq!(wr.entry(path).unwrap().compression, "none");
    }
    assert_eq!(wr.entry("suture.mp4").unwrap().mime.as_deref(), Some("video/mp4"), "same type, same address");
    assert!(o.video_bytes_saved > 0);
    // a video ffmpeg cannot read is kept as it was, and said
    assert_eq!(wr.read("broken.mp4").unwrap(), b"not a video at all");
    assert_eq!(o.notes.count(NoteKind::TranscodeFailed), 1);
    assert_eq!(warning(&build_report(&a), "transcode_failed"), 1);
    assert_only_contract_codes(&build_report(&a));

    // the same source and ffmpeg give the same bytes
    let b = d.path().join("b.wax");
    convert(src.to_str().unwrap(), &b, &r).unwrap();
    assert_eq!(sha256_file(&a), sha256_file(&b), "two builds with smaller videos are byte-identical");
}

// ===========================================================================
// editions: refresh, update, rollback, gc
// ===========================================================================

#[test]
fn a_refresh_appends_only_what_changed_and_rolls_back_exactly() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("site");
    site(&src);
    write(&src, "old.html", "<html><head><title>Old</title></head><body><p>Obsolete trilobite page</p></body></html>");
    let pack = d.path().join("garden.wax");
    convert(src.to_str().unwrap(), &pack, &recipe()).unwrap();
    let first = sha256_file(&pack);
    let first_size = fs::metadata(&pack).unwrap().len();

    // Unchanged source: nothing to publish.
    let same = refresh(&pack, src.to_str().unwrap(), &recipe()).unwrap();
    assert!(!same.update.appended);
    assert_eq!(sha256_file(&pack), first);

    // Change one page, add one, remove one.
    write(&src, "plants/leaf.html", "<html><head><title>Leaves</title></head><body><h1>Leaves</h1><p>Stomata let leaves breathe.</p></body></html>");
    write(&src, "plants/root.html", "<html><head><title>Roots</title></head><body><p>Roots drink groundwater.</p></body></html>");
    fs::remove_file(src.join("old.html")).unwrap();
    let mut r = recipe();
    r.build.created_at = Some(CREATED_AT + 86_400);
    let out = refresh(&pack, src.to_str().unwrap(), &r).unwrap();
    let u = &out.update;
    assert!(u.appended);
    assert_eq!(u.diff.added, ["plants/root.html"]);
    assert_eq!(u.diff.changed, ["plants/leaf.html"]);
    assert_eq!(u.diff.removed, ["old.html"]);
    assert!(u.update_bytes < first_size, "boxes download the difference, not the pack");
    assert_eq!(u.segments, 2);
    assert!(u.cautions.is_empty(), "{:?}", u.cautions);

    let rd = WaxReader::open(&pack).unwrap();
    assert!(rd.prev_state_digest(1).is_some(), "the update says which edition it extends");
    assert!(!rd.contains("old.html").unwrap());
    assert!(rd.search("trilobite", 5).unwrap().is_empty(), "removed pages leave search");
    assert!(rd.search("chloroplasts", 5).unwrap().is_empty(), "changed pages are re-indexed");
    assert_eq!(rd.search("stomata", 5).unwrap()[0].path, "plants/leaf.html");
    assert_eq!(rd.search("groundwater", 5).unwrap()[0].path, "plants/root.html");
    assert!(rd.passages("plants/leaf.html").is_ok());
    assert!(manage::verify(&pack, None, false).unwrap().ok);
    drop(rd);

    // The update applied to a fresh build is the same as building fresh,
    // entry for entry.
    let fresh = d.path().join("fresh.wax");
    convert(src.to_str().unwrap(), &fresh, &r).unwrap();
    assert!(manage::diff(&pack, &fresh).unwrap().is_empty());

    // Roll back: byte for byte the first edition.
    manage::rollback(&pack).unwrap();
    assert_eq!(sha256_file(&pack), first);

    // Compact a two-segment pack into a new base edition.
    refresh(&pack, src.to_str().unwrap(), &r).unwrap();
    let g = manage::gc(&pack, None, false, false).unwrap();
    assert!(g.new_base_edition && g.segments_before == 2);
    assert_eq!(WaxReader::open(&pack).unwrap().segment_count(), 1);
    assert!(manage::diff(&pack, &fresh).unwrap().is_empty());
}

#[test]
fn a_refresh_records_a_new_manifest_only_with_a_newer_version() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("site");
    site(&src);
    let pack = d.path().join("p.wax");
    convert(src.to_str().unwrap(), &pack, &recipe()).unwrap();
    let before = sha256_file(&pack);

    // A manifest change without a newer version is refused, pack untouched.
    let mut r = recipe();
    r.pack.category = Some("reference".into());
    let e = refresh(&pack, src.to_str().unwrap(), &r).unwrap_err().to_string();
    assert!(e.contains("not newer") && e.contains("category"), "{e}");
    assert_eq!(sha256_file(&pack), before, "a refused update leaves the pack untouched");

    // With a newer version, the appended edition records the new manifest
    // (SPEC v0.13 §5.6.1), content changes and all.
    write(&src, "index.html", "<html lang=\"en\"><head><title>Garden Science</title></head><body><p>new</p></body></html>");
    r.pack.version = Some("2026.12.1".into());
    let u = refresh(&pack, src.to_str().unwrap(), &r).unwrap().update;
    assert!(u.appended);
    assert!(u.diff.manifest_changes.contains_key("version"), "{:?}", u.diff.manifest_changes);
    let m = WaxReader::open(&pack).unwrap().manifest().clone();
    assert_eq!(m["version"], "2026.12.1");
    assert_eq!(m["category"], "reference");
    assert!(manage::verify(&pack, None, false).unwrap().ok);

    // A manifest-only change (no content change) is still an edition.
    let mut r2 = r.clone();
    r2.pack.version = Some("2026.12.2".into());
    r2.pack.attribution = Some("Another School".into());
    let u = refresh(&pack, src.to_str().unwrap(), &r2).unwrap().update;
    assert!(u.appended, "{:?}", u.diff);
    assert_eq!(WaxReader::open(&pack).unwrap().manifest()["version"], "2026.12.2");

    // Rolling back restores the edition before it, manifest included.
    manage::rollback(&pack).unwrap();
    assert_eq!(WaxReader::open(&pack).unwrap().manifest()["version"], "2026.12.1");
    manage::rollback(&pack).unwrap();
    let m = WaxReader::open(&pack).unwrap().manifest().clone();
    assert_eq!(m["version"], "2026.11.1");
    assert_eq!(m["category"], "education");
}

#[test]
fn a_refresh_as_the_next_edition_numbers_it_only_when_something_changed() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("site");
    site(&src);
    let pack = d.path().join("p.wax");
    convert(src.to_str().unwrap(), &pack, &recipe()).unwrap();
    let before = sha256_file(&pack);
    let obs = wss_core::progress::Silent;

    // Nothing changed: nothing written, the edition stays.
    let u = wss_core::refresh_as(&pack, src.to_str().unwrap(), &recipe(), &obs, Some("2026.11.2")).unwrap().update;
    assert!(!u.appended && u.diff.manifest_changes.is_empty());
    assert_eq!(sha256_file(&pack), before);

    // A page changed: the update is the next edition, and its import report
    // replaces the pack's.
    fs::remove_file(wss_core::report::path_for(&pack)).ok();
    write(&src, "plants/leaf.html", "<html><head><title>Leaves</title></head><body><p>Stomata.</p></body></html>");
    let u = wss_core::refresh_as(&pack, src.to_str().unwrap(), &recipe(), &obs, Some("2026.11.2")).unwrap().update;
    assert!(u.appended);
    assert_eq!(u.diff.manifest_changes["version"], (Some("2026.11.1".into()), Some("2026.11.2".into())));
    assert_eq!(WaxReader::open(&pack).unwrap().manifest()["version"], "2026.11.2");
    assert!(wss_core::report::path_for(&pack).is_file());
    assert!(manage::verify(&pack, None, false).unwrap().ok);

    // Editions count up within a month and start again at .1 in a new one,
    // and never go backwards when the clock is behind the pack.
    let dec_2026 = 1_796_083_200; // 2026-12-01
    assert_eq!(manage::next_edition(Some("2026.12.3"), dec_2026), "2026.12.4");
    assert_eq!(manage::next_edition(Some("2026.11.3"), dec_2026), "2026.12.1");
    assert_eq!(manage::next_edition(Some("2027.01.1"), dec_2026), "2027.01.2");
    assert_eq!(manage::next_edition(None, dec_2026), "2026.12.1");
    assert_eq!(manage::next_edition(Some("2026.12.1"), 1_798_761_599), "2026.12.2"); // 2026-12-31 23:59:59
    assert_eq!(manage::next_edition(Some("2026.12.1"), 1_798_761_600), "2027.01.1");
}

#[test]
fn a_zim_refresh_carries_the_dictionary_and_appends_nothing_when_unchanged() {
    let d = tempfile::tempdir().unwrap();
    let mut r = recipe();
    r.pack.version = None;
    r.pack.attribution = None;
    r.pack.license = Some("CC-BY-SA-4.0".into());
    let zim = committed_zim("small-ns6.1.zim");
    let pack = d.path().join("z.wax");
    convert(zim.to_str().unwrap(), &pack, &r).unwrap();
    let u = refresh(&pack, zim.to_str().unwrap(), &r).unwrap().update;
    assert!(!u.appended, "{:?}", u.diff);
}

// ===========================================================================
// the command line
// ===========================================================================

#[test]
fn the_cli_converts_inspects_and_diffs_with_json() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("site");
    site(&src);
    let out = d.path().join("cli.wax");
    let recipe_file = d.path().join("wss.toml");
    let run = |args: &[&str]| {
        let o = std::process::Command::new(env!("CARGO_BIN_EXE_wss")).args(args).output().unwrap();
        assert!(o.status.success(), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap()
    };
    let json = run(&[
        "--json", "convert", src.to_str().unwrap(), "-o", out.to_str().unwrap(),
        "--category", "education", "--min-ram-bytes", "2147483648", "--min-storage-bytes", "34359738368",
        "--arch", "any", "--version", "2026.11.1", "--license", "CC-BY-4.0", "--attribution", "Test School",
        "--created-at", "1789000000", "--archive-uuid", UUID, "--save-recipe", recipe_file.to_str().unwrap(),
    ]);
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["kind"], "folder");
    assert_eq!(v["zstd_level"], 19);

    // The saved recipe rebuilds the same bytes.
    let again = d.path().join("again.wax");
    run(&["convert", src.to_str().unwrap(), "-o", again.to_str().unwrap(), "--recipe", recipe_file.to_str().unwrap()]);
    assert_eq!(sha256_file(&out), sha256_file(&again));

    let info: serde_json::Value = serde_json::from_str(&run(&["--json", "inspect", out.to_str().unwrap()])).unwrap();
    assert_eq!(info["manifest"]["name"], "Garden Science");
    let diff: serde_json::Value = serde_json::from_str(&run(&["--json", "diff", out.to_str().unwrap(), again.to_str().unwrap()])).unwrap();
    assert_eq!(diff["added"].as_array().unwrap().len() + diff["changed"].as_array().unwrap().len(), 0);
    assert!(run(&["verify", out.to_str().unwrap()]).starts_with("ok"));

    // Missing required flags fail with the question, not a guess.
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_wss"))
        .args(["convert", src.to_str().unwrap(), "-o", d.path().join("n.wax").to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("category is required"));
}

// ===========================================================================
// signing (in Rust; no outside program)
// ===========================================================================

#[test]
fn signed_builds_and_updates_verify() {
    let d = tempfile::tempdir().unwrap();
    let (sk, pk) = (d.path().join("k.key"), d.path().join("k.pub"));
    wax_builder::sign::write_unencrypted_keypair(&sk, &pk).unwrap();
    let src = d.path().join("site");
    site(&src);
    let pack = d.path().join("s.wax");
    let mut r = recipe();
    r.build.sign_key = Some(sk.clone());
    let o = convert(src.to_str().unwrap(), &pack, &r).unwrap();
    assert_eq!(o.signature_sidecar.as_deref(), Some(wax_builder::sign::sidecar_path(&pack).as_path()));
    let key = wax_builder::sign::PubKey::File(pk.clone());
    assert!(manage::verify(&pack, Some(&key), true).unwrap().ok);

    write(&src, "plants/new.html", "<p>new</p>");
    let u = refresh(&pack, src.to_str().unwrap(), &r).unwrap().update;
    assert!(u.signature_sidecar.is_some());
    assert!(manage::verify(&pack, Some(&key), true).unwrap().ok);

    // ZIM builds put their signature beside the published pack too.
    let mut zr = recipe();
    zr.pack.version = None;
    zr.pack.attribution = None;
    zr.build.sign_key = Some(sk);
    let zp = d.path().join("z.wax");
    convert(committed_zim("small-ns6.1.zim").to_str().unwrap(), &zp, &zr).unwrap();
    assert!(wax_builder::sign::sidecar_path(&zp).is_file());
    assert!(manage::verify(&zp, Some(&key), true).unwrap().ok);
}

// ===========================================================================
// live progress, stopping and the site check (for the desktop app)
// ===========================================================================

fn small_site() -> String {
    serve(vec![
        ("/robots.txt", "text/plain", b"User-agent: *\nDisallow: /docs/private/\nCrawl-delay: 0\n".to_vec()),
        ("/docs/", "text/html", br#"<html lang="en"><head><title>Field Guide</title></head><body><a href="a.html">a</a> <a href="b.html">b</a> <a href="private/x.html">x</a> <a href="https://elsewhere.example/">e</a> <a href="missing.html">m</a></body></html>"#.to_vec()),
        ("/docs/a.html", "text/html", b"<html><head><title>A</title></head><body><p>Alpha page</p></body></html>".to_vec()),
        ("/docs/b.html", "text/html", b"<html><head><title>B</title></head><body><p>Beta page</p></body></html>".to_vec()),
    ])
}

struct Recorder {
    events: std::sync::Mutex<Vec<wss_core::progress::Event>>,
    stop_after: Option<usize>,
}

impl wss_core::progress::Observer for Recorder {
    fn event(&self, e: wss_core::progress::Event) {
        self.events.lock().unwrap().push(e);
    }
    fn cancelled(&self) -> bool {
        let fetched = self.events.lock().unwrap().iter().filter(|e| matches!(e, wss_core::progress::Event::Fetched { .. })).count();
        self.stop_after.is_some_and(|n| fetched >= n)
    }
}

#[test]
fn an_observed_capture_reports_every_url_and_writes_the_same_bytes() {
    use wss_core::progress::{Event, Fetch, Phase};
    let base = small_site();
    let d = tempfile::tempdir().unwrap();
    let plain = d.path().join("plain.wax");
    convert(&format!("{base}/docs/"), &plain, &recipe()).unwrap();
    let rec = Recorder { events: Default::default(), stop_after: None };
    let watched = d.path().join("watched.wax");
    wss_core::convert_observed(&format!("{base}/docs/"), &watched, &recipe(), &rec).unwrap();
    assert_eq!(sha256_file(&plain), sha256_file(&watched), "observing changes nothing written");

    let ev = rec.events.into_inner().unwrap();
    let phases: Vec<Phase> = ev.iter().filter_map(|e| match e { Event::Phase { phase } => Some(*phase), _ => None }).collect();
    assert_eq!(phases, [Phase::Checking, Phase::Capturing, Phase::Linking, Phase::Building]);
    let fetched: Vec<(&str, &Fetch)> =
        ev.iter().filter_map(|e| match e { Event::Fetched { url, result, .. } => Some((url.as_str(), result)), _ => None }).collect();
    assert_eq!(fetched.len(), 5, "start, a, b, the robots-blocked page and the missing one: {fetched:?}");
    assert!(matches!(fetched[0].1, Fetch::Captured { path, .. } if path == "docs/index.html"));
    assert!(fetched.iter().any(|(u, f)| u.ends_with("private/x.html") && matches!(f, Fetch::Skipped { reason } if reason.contains("robots.txt"))));
    assert!(fetched.iter().any(|(u, f)| u.ends_with("missing.html") && matches!(f, Fetch::Skipped { reason } if reason.contains("404"))));
    match ev.iter().filter_map(|e| match e { Event::Fetched { done, queued, .. } => Some((*done, *queued)), _ => None }).last() {
        Some((done, queued)) => assert_eq!((done, queued), (5, 0)),
        None => unreachable!(),
    }
    assert!(matches!(ev.last(), Some(Event::Built { written, total }) if written == total && *total > 0));
}

#[test]
fn a_stopped_capture_leaves_nothing_behind() {
    let base = small_site();
    let d = tempfile::tempdir().unwrap();
    let out = d.path().join("stopped.wax");
    let rec = Recorder { events: Default::default(), stop_after: Some(2) };
    let e = wss_core::convert_observed(&format!("{base}/docs/"), &out, &recipe(), &rec).unwrap_err();
    assert!(wss_core::progress::is_cancelled(&e), "{e:#}");
    let left: Vec<_> = fs::read_dir(d.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert!(left.is_empty(), "nothing at or beside the output: {left:?}");
}

#[test]
fn a_site_check_reads_its_rules_and_start_page_only() {
    let base = small_site();
    let mut r = recipe();
    r.crawl.delay_ms = 500;
    let p = wss_core::importers::web::probe(&format!("{base}/docs/"), &r).unwrap();
    assert_eq!(p.title.as_deref(), Some("Field Guide"));
    assert_eq!(p.language.as_deref(), Some("en"));
    assert_eq!(p.path_prefix, "/docs/");
    assert!(p.has_robots_txt && p.start_allowed && p.problem.is_none());
    assert_eq!((p.site_delay_ms, p.delay_ms), (Some(0), 500));
    assert_eq!(p.links_in_scope, 3, "a, b and missing; the private page is disallowed");
    assert_eq!(p.links_elsewhere, 1);
    let blocked = wss_core::importers::web::probe(&format!("{base}/docs/private/x.html"), &r).unwrap();
    assert!(!blocked.start_allowed && blocked.problem.unwrap().contains("robots.txt"));
    let gone = wss_core::importers::web::probe(&format!("{base}/nothing/"), &r).unwrap();
    assert!(gone.problem.unwrap().contains("404"));
}

#[test]
fn a_site_check_reads_an_html_robots_txt_as_no_rules_and_names_sign_in_pages() {
    let base = serve(vec![
        ("/robots.txt", "text/html", b"<!doctype html><html><body>App</body></html>".to_vec()),
        ("/app/", "text/html", br#"<html><head><title>App</title></head><body><a href="a.html">a</a></body></html>"#.to_vec()),
        ("/private/", "redirect:/login?next=/private/", vec![]),
        ("/login?next=/private/", "text/html", b"<form>sign in</form>".to_vec()),
    ]);
    let p = wss_core::importers::web::probe(&format!("{base}/app/"), &recipe()).unwrap();
    assert!(!p.has_robots_txt && p.start_allowed && p.problem.is_none(), "{p:?}");
    let s = wss_core::importers::web::probe(&format!("{base}/private/"), &recipe()).unwrap();
    assert!(s.problem.unwrap().contains("sign-in page"));
    let u = |s: &str| url::Url::parse(s).unwrap();
    assert!(wss_core::importers::web::looks_like_sign_in(&u("https://accounts.google.com/o/oauth2")));
    assert!(!wss_core::importers::web::looks_like_sign_in(&u("https://example.org/blog/login-tips.html")));
}

#[test]
fn a_capture_can_leave_scripts_out_fetch_named_file_hosts_and_start_from_the_sitemap() {
    let pics = serve(vec![
        ("/robots.txt", "text/plain", b"User-agent: *\nDisallow: /private/\n".to_vec()),
        ("/img/heron.png", "image/png", png()),
        ("/private/x.png", "image/png", png()),
        ("/page.html", "text/html", b"<p>never followed</p>".to_vec()),
    ]);
    let pics_host = pics.trim_start_matches("http://").to_string();
    let base = serve(vec![
        ("/robots.txt", "text/plain", b"User-agent: *\nAllow: /\nSitemap: /maps/site.xml\n".to_vec()),
        ("/maps/site.xml", "application/xml", br#"<?xml version="1.0"?><sitemapindex><sitemap><loc>/maps/pages.xml</loc></sitemap></sitemapindex>"#.to_vec()),
        ("/maps/pages.xml", "application/xml", br#"<urlset><url><loc>/wiki/hidden.html</loc></url><url><loc>/other/out.html</loc></url></urlset>"#.to_vec()),
        ("/wiki/", "text/html", format!(r#"<html><head><title>Wetlands</title><script src="/js/app.js"></script><link rel="modulepreload" href="/js/m.js"></head><body><h1>Wetlands</h1><noscript><p>Shown without scripts</p></noscript><img src="{pics}/img/heron.png"><img src="{pics}/private/x.png"><a href="{pics}/page.html">pics page</a><a href="login-only.html">members</a><script>document.write("x")</script></body></html>"#).into_bytes()),
        ("/wiki/hidden.html", "text/plain", b"<!doctype html><html><head><title>Hidden</title></head><body><p>Only the sitemap lists this marsh page.</p></body></html>".to_vec()),
        ("/wiki/login-only.html", "redirect:/users/sign_in", vec![]),
        ("/users/sign_in", "text/html", b"<form>sign in</form>".to_vec()),
        ("/other/out.html", "text/html", b"<p>outside the part captured</p>".to_vec()),
        ("/js/app.js", "text/javascript", b"console.log(1)".to_vec()),
    ]);
    let d = tempfile::tempdir().unwrap();
    let out = d.path().join("w.wax");
    let mut r = recipe();
    r.crawl.leave_out_scripts = true;
    r.crawl.use_sitemap = true;
    r.crawl.file_hosts = vec![pics_host.clone()];
    let probe = wss_core::importers::web::probe(&format!("{base}/wiki/"), &r).unwrap();
    assert_eq!(probe.sitemap_pages, Some(1), "the sitemap index is followed; only the part captured counts");

    let o = convert(&format!("{base}/wiki/"), &out, &r).unwrap();
    let rd = WaxReader::open(&out).unwrap();
    let home = String::from_utf8(rd.read("wiki/index.html").unwrap()).unwrap();
    assert!(!home.contains("<script") && !home.contains("modulepreload"), "{home}");
    assert!(home.contains("<p>Shown without scripts</p>") && !home.contains("noscript"), "{home}");
    assert!(!rd.contains("js/app.js").unwrap());
    let heron = format!("_sites/{}/img/heron.png", pics_host.replace(':', "_"));
    assert!(rd.contains(&heron).unwrap(), "a named file host's picture is kept");
    assert!(home.contains(&format!("src=\"/{heron}\"")), "{home}");
    assert!(!rd.paths().any(|p| p.unwrap().contains("private")), "the file host's robots.txt is obeyed");
    assert!(!rd.paths().any(|p| p.unwrap().ends_with("page.html")), "pages on a file host are never followed");
    assert!(home.contains(&format!("{pics}/page.html")));
    assert!(!rd.contains("users/sign_in").unwrap(), "a sign-in page is not captured");
    let sign_in = o.notes.notes.iter().find(|n| n.item.ends_with("login-only.html")).expect("the sign-in redirect is reported");
    assert!(sign_in.detail.contains("sign-in page"), "{}", sign_in.detail);
    let left = o.notes.notes.iter().find(|n| n.kind == NoteKind::LeftOut).expect("scripts left out are reported");
    assert!(left.detail.starts_with("3 scripts"), "{}", left.detail);
    assert!(rd.contains("wiki/hidden.html").unwrap(), "a page only the sitemap lists is captured");
    assert!(!rd.contains("other/out.html").unwrap(), "sitemap pages outside the part captured are not");
    let hidden = rd.entry("wiki/hidden.html").unwrap();
    assert_eq!(hidden.mime.as_deref(), Some("text/html"), "a page served as plain text is still a page");
    assert_eq!(hidden.title.as_deref(), Some("Hidden"));
    assert_only_contract_codes(&build_report(&out));
}

fn browser_or_skip(test: &str) -> bool {
    match wss_core::importers::render::find_browser() {
        Some(_) => true,
        None if std::env::var_os("WSS_REQUIRE_BROWSER").is_some() => panic!("{test}: a browser is required (WSS_REQUIRE_BROWSER) but none was found"),
        None => {
            eprintln!("SKIPPED ({test}): no Chrome, Edge or Chromium found; set WSS_BROWSER or put one on PATH");
            false
        }
    }
}

#[test]
fn pages_built_by_scripts_are_saved_as_they_look() {
    if !browser_or_skip("pages_built_by_scripts_are_saved_as_they_look") {
        return;
    }
    let shell = |title: &str| {
        format!(
            r#"<!doctype html><html lang="en"><head><meta charset="windows-1252"><title>{title}</title><script src="/js/build.js"></script></head><body><div id="app"></div><noscript>You need to enable JavaScript to run this app.</noscript></body></html>"#
        )
        .into_bytes()
    };
    let base = serve(vec![
        ("/robots.txt", "text/plain", b"User-agent: *\nAllow: /\n".to_vec()),
        ("/guide/", "text/html", shell("Garden birds")),
        ("/guide/wren.html", "text/html", shell("Wren")),
        (
            "/js/build.js",
            "text/javascript",
            br#"addEventListener("DOMContentLoaded", () => setTimeout(() => {
  const here = location.pathname.endsWith("wren.html");
  document.getElementById("app").innerHTML = here
    ? "<h1>Wren</h1><p>The wren is small, brown and very loud for its size.</p>"
    : "<h1>Garden birds</h1><p>Robins, wrens and blackbirds visit gardens all year.</p><a href=\"wren.html\">Wren</a><img src=\"/img/wren.png\" alt=\"wren\">";
}, 200));"#
                .to_vec(),
        ),
        ("/img/wren.png", "image/png", png()),
    ]);
    let mut r = recipe();
    r.crawl.delay_ms = 0;

    // the site check sees the empty shell and what it shows once built
    let p = wss_core::importers::web::probe(&format!("{base}/guide/"), &r).unwrap();
    assert!(p.needs_scripts && p.browser.is_some(), "{p:?}");
    assert!(p.words_rendered.unwrap() >= 8, "{p:?}");

    // a plain capture keeps the shell
    let d = tempfile::tempdir().unwrap();
    let plain = d.path().join("plain.wax");
    convert(&format!("{base}/guide/"), &plain, &r).unwrap();
    let rd = WaxReader::open(&plain).unwrap();
    assert!(!rd.contains("guide/wren.html").unwrap(), "no link to follow in the shell");

    // as it looks: the built page, its link followed, its picture saved
    r.crawl.render_pages = true;
    let out = d.path().join("rendered.wax");
    let o = convert(&format!("{base}/guide/"), &out, &r).unwrap();
    let rd = WaxReader::open(&out).unwrap();
    let home = String::from_utf8(rd.read("guide/index.html").unwrap()).unwrap();
    assert!(home.contains("<h1>Garden birds</h1>") && home.contains("visit gardens all year"), "{home}");
    assert!(!home.contains("<script") && !home.contains("enable JavaScript"), "{home}");
    let utf8 = home.find("charset=\"utf-8\"").expect("saved as UTF-8 and says so");
    assert!(utf8 < home.find("windows-1252").unwrap(), "said before the page's own charset: {home}");
    let wren = String::from_utf8(rd.read("guide/wren.html").unwrap()).unwrap();
    assert!(wren.contains("very loud for its size"), "{wren}");
    assert!(rd.contains("img/wren.png").unwrap());
    assert!(!rd.contains("js/build.js").unwrap(), "the scripts that built the pages are not needed");
    assert_eq!(rd.entry("guide/wren.html").unwrap().title.as_deref(), Some("Wren"));
    assert!(o.notes.notes.iter().all(|n| n.kind != NoteKind::NotRendered), "{:?}", o.notes.notes);
    assert_only_contract_codes(&build_report(&out));
}

#[test]
fn the_site_check_reads_what_a_site_says_about_its_licence() {
    let base = serve(vec![
        ("/robots.txt", "text/plain", b"User-agent: *\nDisallow: /private/\n".to_vec()),
        ("/guide/", "text/html", br#"<!doctype html><title>Guide</title><h1>Garden birds</h1><p>Robins, wrens and blackbirds visit gardens all year.</p><a href="/private/licence.html">Licence (private)</a> <a href="/about/reuse.html">Reusing our pages</a>"#.to_vec()),
        ("/about/reuse.html", "text/html", "<p>Text is shared under the Creative Commons Attribution-ShareAlike 4.0 licence. © 2021–2024 Garden Club of Springfield. All rights reserved for videos.</p>".as_bytes().to_vec()),
        ("/private/licence.html", "text/html", b"<p>MIT License</p>".to_vec()),
        ("/closed/", "text/html", "<p>Clinical skills videos. © 2024 Medical Videos Ltd. All rights reserved.</p>".as_bytes().to_vec()),
    ]);
    let mut r = recipe();
    r.crawl.delay_ms = 0;
    let p = wss_core::importers::web::probe(&format!("{base}/guide/"), &r).unwrap();
    let l = &p.licence;
    assert_eq!(l.single(), Some("CC-BY-SA-4.0"), "read from the linked page, never the one robots.txt keeps out: {l:?}");
    assert!(l.licences[0].page.ends_with("/about/reuse.html"));
    assert_eq!(l.credit.as_deref(), Some("Garden Club of Springfield"));
    assert_eq!(l.pages_read.len(), 2);

    let closed = wss_core::importers::web::read_licence_page(&format!("{base}/closed/"), &r).unwrap();
    assert!(closed.all_rights_reserved && closed.single().is_none());
    assert!(wss_core::importers::web::read_licence_page(&format!("{base}/nothing.html"), &r).unwrap_err().to_string().contains("404"));
}

#[test]
fn a_stopped_capture_goes_on_where_it_stopped_and_writes_the_same_pack() {
    use std::sync::Arc;
    use wss_core::progress::Event;
    let hits: Arc<std::sync::Mutex<std::collections::BTreeMap<String, usize>>> = Default::default();
    let h = Arc::clone(&hits);
    let base = serve_fn(move |target| {
        *h.lock().unwrap().entry(target.to_string()).or_default() += 1;
        if target == "/robots.txt" {
            return Some(("text/plain".into(), b"User-agent: *\nAllow: /\n".to_vec()));
        }
        let n: usize = target.strip_prefix("/site/p")?.strip_suffix(".html")?.parse().ok()?;
        if n >= 12 {
            return None;
        }
        let links: String = (0..12).map(|i| format!(r#"<a href="p{i}.html">page {i}</a> "#)).collect();
        Some(("text/html".into(), format!("<html><head><title>Page {n}</title></head><body><h1>Page {n}</h1><p>Text of page {n}.</p>{links}</body></html>").into_bytes()))
    });
    let start = format!("{base}/site/p0.html");
    let mut r = recipe();
    r.crawl.delay_ms = 0;
    let d = tempfile::tempdir().unwrap();
    let plain = d.path().join("plain.wax");
    convert(&start, &plain, &r).unwrap();
    hits.lock().unwrap().clear();

    // stopped after 5 addresses, its progress kept
    let work = d.path().join("work");
    let out = d.path().join("kept.wax");
    let stop = Recorder { events: Default::default(), stop_after: Some(5) };
    let e = wss_core::convert_kept(&start, &out, &r, &stop, Some(&work)).unwrap_err();
    assert!(wss_core::progress::is_cancelled(&e));
    assert!(!out.exists(), "no pack yet");
    let saved = wss_core::importers::web::saved_capture(&work).expect("the capture is kept");
    assert_eq!((saved.captured, saved.queued), (5, 7), "{saved:?}");

    // the pace may change between runs
    let mut slower = r.clone();
    slower.crawl.delay_ms = 1;
    let goes_on = Recorder { events: Default::default(), stop_after: None };
    wss_core::convert_kept(&start, &out, &slower, &goes_on, Some(&work)).unwrap();
    let resumed = goes_on.events.lock().unwrap().iter().find_map(|e| match e {
        Event::Resumed { captured, queued } => Some((*captured, *queued)),
        _ => None,
    });
    assert_eq!(resumed, Some((5, 7)), "it went on from the checkpoint");
    assert_eq!(sha256_file(&plain), sha256_file(&out), "the same pack as a capture never stopped");
    for (path, n) in hits.lock().unwrap().iter().filter(|(p, _)| p.starts_with("/site/")) {
        assert_eq!(*n, 1, "{path} fetched once across both runs");
    }
    assert!(!work.exists(), "the kept capture is removed once the pack is written");

    // other crawl settings start from the beginning
    let stop = Recorder { events: Default::default(), stop_after: Some(3) };
    wss_core::convert_kept(&start, &out, &r, &stop, Some(&work)).unwrap_err();
    let mut other = r.clone();
    other.crawl.exclude = vec!["p11".into()];
    let fresh = Recorder { events: Default::default(), stop_after: None };
    wss_core::convert_kept(&start, &out, &other, &fresh, Some(&work)).unwrap();
    assert!(!fresh.events.lock().unwrap().iter().any(|e| matches!(e, Event::Resumed { .. })));
    assert!(!WaxReader::open(&out).unwrap().contains("site/p11.html").unwrap());
}

// ---------------------------------------------------------------- file check

#[test]
fn the_file_check_says_what_a_zim_states_and_what_it_leaves_out() {
    let c = wss_core::check::check_file(committed_zim("small-ns6.1.zim").to_str().unwrap()).unwrap();
    assert_eq!(c.kind, SourceKind::Zim);
    assert!(c.source_decides);
    assert_eq!(c.title.as_deref(), Some("Test ZIM file"));
    assert_eq!(c.edition.as_deref(), Some("2021.06.2"));
    assert_eq!(c.languages.as_deref(), Some("en"));
    assert_eq!(c.licence, None);
    assert!(c.notes.iter().any(|n| n.contains("doesn't state its licence")), "{:?}", c.notes);
    assert!(c.notes.iter().any(|n| n.contains("“N/A”")), "{:?}", c.notes);
    assert_eq!(c.counts[0], wss_core::check::Count { what: "pages", n: 1 });
    assert!(c.problems.is_empty(), "{:?}", c.problems);
}

#[test]
fn the_file_check_reads_a_books_details_and_its_copyright_page() {
    let d = tempfile::tempdir().unwrap();
    let book = d.path().join("garden.epub");
    std::fs::write(
        &book,
        common::epub(
            "Garden Book",
            Some("© 2024 Ada Writer"),
            &[("Copyright", "This book is shared under the Creative Commons Attribution-ShareAlike 4.0 licence."), ("One", "Seeds.")],
            &[],
        ),
    )
    .unwrap();
    let c = wss_core::check::check_file(book.to_str().unwrap()).unwrap();
    assert_eq!(c.kind, SourceKind::Epub);
    assert_eq!(c.title.as_deref(), Some("Garden Book"));
    assert_eq!(c.credit.as_deref(), Some("Ada Writer"));
    assert_eq!(c.licence.as_deref(), Some("© 2024 Ada Writer"), "the pack gets the rights line as the book states it");
    assert_eq!(c.licence_id, None);
    assert_eq!(c.clues.single(), Some("CC-BY-SA-4.0"));
    assert_eq!(c.clues.licences[0].page, "OEBPS/text/ch0.xhtml");
    assert!(c.counts.contains(&wss_core::check::Count { what: "chapters", n: 2 }));
}

#[test]
fn the_file_check_reads_a_pdfs_details_and_pages() {
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("notes.pdf");
    std::fs::write(&f, common::pdf("Field Notes", "Sam Grower", &["Licensed under CC BY 4.0", "Second page"])).unwrap();
    let c = wss_core::check::check_file(f.to_str().unwrap()).unwrap();
    assert_eq!(c.kind, SourceKind::Pdf);
    assert_eq!(c.title.as_deref(), Some("Field Notes"));
    assert_eq!(c.credit.as_deref(), Some("Sam Grower"));
    assert_eq!(c.licence, None, "a PDF states no licence the pack takes");
    assert_eq!(c.clues.single(), Some("CC-BY-4.0"));
    assert_eq!(c.clues.licences[0].page, "page 1");
    assert_eq!(c.counts, vec![wss_core::check::Count { what: "pages", n: 2 }]);
}

#[test]
fn a_zim_conversion_reports_its_steps_can_be_stopped_and_writes_the_same_bytes() {
    use wss_core::progress::{Event, Phase};
    let d = tempfile::tempdir().unwrap();
    let zim = committed_zim("small-ns6.1.zim");
    let mut r = recipe();
    r.pack.version = None;
    r.pack.attribution = None;
    r.pack.license = Some("CC-BY-SA-4.0".into());
    let plain = d.path().join("plain.wax");
    zim2wax::convert(&zim, &plain, &wss_core::importers::zim::options(&r).unwrap()).unwrap();

    let rec = Recorder { events: Default::default(), stop_after: None };
    let watched = d.path().join("watched.wax");
    wss_core::convert_observed(zim.to_str().unwrap(), &watched, &r, &rec).unwrap();
    assert_eq!(sha256_file(&plain), sha256_file(&watched), "watching changes nothing written");
    let ev = rec.events.into_inner().unwrap();
    let phases: Vec<Phase> = ev.iter().filter_map(|e| match e { Event::Phase { phase } => Some(*phase), _ => None }).collect();
    assert_eq!(phases, vec![Phase::Reading, Phase::Building]);
    assert!(ev.contains(&Event::Read { done: 16, total: 16 }), "{ev:?}");
    assert!(ev.iter().any(|e| matches!(e, Event::Built { written, total } if written == total && *total > 0)), "{ev:?}");

    // stopped: the error says so and nothing is left behind
    struct StopNow;
    impl wss_core::progress::Observer for StopNow {
        fn event(&self, _: Event) {}
        fn cancelled(&self) -> bool {
            true
        }
    }
    let stopped = d.path().join("stopped.wax");
    let err = wss_core::convert_observed(zim.to_str().unwrap(), &stopped, &r, &StopNow).unwrap_err();
    assert!(wss_core::progress::is_cancelled(&err), "{err:#}");
    let left: Vec<_> = fs::read_dir(d.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with("stopped")).collect();
    assert!(left.is_empty(), "{left:?}");
}
