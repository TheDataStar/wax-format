//! Export (deltd API §6.7): one page, one section of a page, or one of my
//! reading lists, as a single HTML file or an EPUB 3 book, with every pack's
//! licence and attribution written into the file.
//!
//! * **What is exported is the page's readable text and its images** (the
//!   same reading of the page as reader mode, `reading::readable`), never its
//!   scripts or styles: an exported file runs nothing.
//! * **PDF is not built on the box yet.** The architecture doc's Q5 builds it
//!   "when its measured resources allow"; nothing has measured a PDF engine
//!   on the minimum spec, so the job returns the print-ready page instead and
//!   says so in `note`, as §6.7 asks.
//! * **Finished files are kept in memory only** (decided 2026-11-29, §10 #8):
//!   the newest [`KEEP_PER_PERSON`] per person, within [`KEEP_BYTES`] for the
//!   whole box, until `deltd` restarts. Nothing is written to the box's
//!   storage, which is what §10 #8 was worried about on a 32 GB box.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::Write;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Method, Response, StatusCode};
use serde::Serialize;
use serde_json::{json, Value};

use crate::api::{invalid, not_signed_in, session_token, Api, Problem};
use crate::library::Pack;
use crate::me::load_page;
use crate::personal::now_ms;
use crate::reading::{self, ReadableSection};
use crate::api::api_headers;
use crate::signin::{body_json, private_json, write_allowed, ConnInfo};

/// Finished files kept per person; the oldest goes first.
pub const KEEP_PER_PERSON: usize = 5;
/// Bytes of finished files kept for the whole box.
pub const KEEP_BYTES: usize = 64 << 20;
/// Largest single export.
pub const MAX_EXPORT_BYTES: usize = 32 << 20;
/// Largest image carried into an export, and all images together.
pub const MAX_IMAGE_BYTES: u64 = 2 << 20;
pub const MAX_IMAGES_BYTES: u64 = 16 << 20;

#[derive(Debug, Clone, Serialize)]
pub struct ExportJob {
    pub id: String,
    #[serde(skip)]
    pub owner: String,
    /// `running`, then `done` or `failed`.
    pub state: String,
    /// `html` or `epub`: what the file is.
    pub format: String,
    /// What was asked for, when that is not what was made (`pdf`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requested: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes: Option<usize>,
    /// Images left out: from another site, too large, or over the budget.
    pub images_left_out: usize,
    pub started_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<i64>,
    #[serde(skip)]
    file: Option<Arc<(Vec<u8>, &'static str, String)>>,
}

/// The box's export jobs and their files.
#[derive(Default)]
pub struct Exports {
    jobs: Mutex<BTreeMap<String, ExportJob>>,
    order: Mutex<VecDeque<String>>,
}

impl Exports {
    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, ExportJob>> {
        self.jobs.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// This person's job, or `None` (another person's answers the same).
    pub fn get(&self, owner: &str, id: &str) -> Option<ExportJob> {
        self.lock().get(id).filter(|j| j.owner == owner).cloned()
    }

    /// Drop every file this person made (they were removed from the box).
    pub fn forget(&self, owner: &str) {
        self.lock().retain(|_, j| j.owner != owner);
        let jobs = self.lock();
        self.order.lock().unwrap_or_else(|p| p.into_inner()).retain(|id| jobs.contains_key(id));
    }

    fn start(&self, owner: &str, format: &str, requested: Option<String>, note: Option<String>) -> String {
        let id = format!("x{}", crate::personal::new_id());
        let j = ExportJob {
            id: id.clone(),
            owner: owner.into(),
            state: "running".into(),
            format: format.into(),
            requested,
            note,
            error: None,
            bytes: None,
            images_left_out: 0,
            started_at: now_ms(),
            finished_at: None,
            file: None,
        };
        self.lock().insert(id.clone(), j);
        self.order.lock().unwrap_or_else(|p| p.into_inner()).push_back(id.clone());
        id
    }

    fn finish(&self, id: &str, r: Result<Built, String>) {
        let mut jobs = self.lock();
        if let Some(j) = jobs.get_mut(id) {
            j.finished_at = Some(now_ms());
            match r {
                Ok(b) => {
                    j.state = "done".into();
                    j.bytes = Some(b.bytes.len());
                    j.images_left_out = b.images_left_out;
                    j.file = Some(Arc::new((b.bytes, b.content_type, b.filename)));
                }
                Err(e) => {
                    j.state = "failed".into();
                    j.error = Some(e);
                }
            }
        }
        // keep the newest few per person, and the whole box within its budget
        let mut order = self.order.lock().unwrap_or_else(|p| p.into_inner());
        let mut per: BTreeMap<String, usize> = BTreeMap::new();
        let mut total = 0usize;
        let mut keep = VecDeque::new();
        for id in order.iter().rev() {
            let Some(j) = jobs.get(id) else { continue };
            let n = per.entry(j.owner.clone()).or_default();
            let size = j.bytes.unwrap_or(0);
            if j.state != "running" && (*n >= KEEP_PER_PERSON || total + size > KEEP_BYTES) {
                jobs.remove(id);
                continue;
            }
            *n += 1;
            total += size;
            keep.push_front(id.clone());
        }
        *order = keep;
    }
}

/// What an export holds: chapters (pages), each from one pack.
struct Chapter {
    title: String,
    pack: Arc<Pack>,
    sections: Vec<ReadableSection>,
}

struct Built {
    bytes: Vec<u8>,
    content_type: &'static str,
    filename: String,
    images_left_out: usize,
}

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            c if (c as u32) < 0x20 && c != '\n' && c != '\t' => {}
            c => o.push(c),
        }
    }
    o
}

/// A file name from a title: letters, digits and dashes only.
fn file_stem(title: &str) -> String {
    let s: String = title
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let s: String = s.chars().take(60).collect();
    if s.is_empty() { "export".into() } else { s }
}

/// An image read out of its pack, if it may be carried.
struct Img {
    mime: String,
    bytes: Vec<u8>,
}

/// Read each section's images out of the pack, within the budgets. The key
/// is `(pack, path)`, so one image used twice is carried once.
fn gather_images(chapters: &[Chapter]) -> (BTreeMap<(String, String), Img>, usize) {
    let mut out = BTreeMap::new();
    let mut left_out = 0;
    let mut total = 0u64;
    for ch in chapters {
        for s in &ch.sections {
            for im in &s.images {
                let key = (ch.pack.archive_uuid.clone(), im.path.clone());
                if out.contains_key(&key) {
                    continue;
                }
                let got = ch.pack.readers.with(|r| -> Option<Img> {
                    let e = r.resolve(&im.path).ok()?.entry;
                    let mime = e.mime.clone().unwrap_or_default();
                    let base = mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
                    // SVG can carry script; it is left out like any other active content
                    if !base.starts_with("image/") || base == "image/svg+xml" || e.uncompressed_length > MAX_IMAGE_BYTES {
                        return None;
                    }
                    if total + e.uncompressed_length > MAX_IMAGES_BYTES {
                        return None;
                    }
                    let bytes = r.read(&e.path).ok()?;
                    Some(Img { mime: base, bytes })
                });
                match got {
                    Some(i) => {
                        total += i.bytes.len() as u64;
                        out.insert(key, i);
                    }
                    None => left_out += 1,
                }
            }
        }
    }
    (out, left_out)
}

fn ext_of(mime: &str) -> &'static str {
    match mime {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/avif" => "avif",
        _ => "img",
    }
}

/// Every pack's name, edition, licence and attribution (contract §11).
fn credits(chapters: &[Chapter]) -> Vec<BTreeMap<&'static str, String>> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for ch in chapters {
        if !seen.insert(ch.pack.archive_uuid.clone()) {
            continue;
        }
        let m = &ch.pack.manifest;
        let mut c = BTreeMap::new();
        c.insert("name", ch.pack.name().to_string());
        for (k, key) in [("version", "version"), ("license", "license"), ("attribution", "attribution"), ("source", "source_url")] {
            if let Some(v) = m.get(key).filter(|v| !v.trim().is_empty()) {
                c.insert(k, v.clone());
            }
        }
        c.insert("archive_uuid", ch.pack.archive_uuid.clone());
        out.push(c);
    }
    out
}

fn credits_html(chapters: &[Chapter], exported_at: &str) -> String {
    let mut h = String::from("<section class=\"credits\"><h2>Sources and licences</h2>");
    for c in credits(chapters) {
        h.push_str(&format!("<p><strong>{}</strong>", esc(&c["name"])));
        if let Some(v) = c.get("version") {
            h.push_str(&format!(", edition {}", esc(v)));
        }
        h.push_str("<br>");
        h.push_str(&format!("Licence: {}<br>", esc(c.get("license").map(String::as_str).unwrap_or("not stated in the pack"))));
        h.push_str(&format!("Attribution: {}", esc(c.get("attribution").map(String::as_str).unwrap_or("not stated in the pack"))));
        if let Some(s) = c.get("source") {
            h.push_str(&format!("<br>Source: {}", esc(s)));
        }
        h.push_str("</p>");
    }
    h.push_str(&format!("<p>Exported from a DeltOS box on {}.</p></section>", esc(exported_at)));
    h
}

fn body_html(ch: &Chapter, img_src: &dyn Fn(&str) -> Option<String>, xhtml: bool) -> String {
    let br = if xhtml { " /" } else { "" };
    let mut h = format!("<h1>{}</h1>", esc(&ch.title));
    for s in &ch.sections {
        if let Some(t) = &s.section.heading {
            let l = s.section.level.unwrap_or(2).clamp(2, 6);
            h.push_str(&format!("<h{l}>{}</h{l}>", esc(t)));
        }
        for p in &s.paragraphs {
            h.push_str(&format!("<p>{}</p>", esc(p)));
        }
        for im in &s.images {
            if let Some(src) = img_src(&im.path) {
                h.push_str(&format!("<p><img src=\"{}\" alt=\"{}\"{br}></p>", esc(&src), esc(&im.alt)));
            }
        }
    }
    h
}

const STYLE: &str = "body{font-family:Georgia,serif;max-width:40em;margin:2em auto;padding:0 1em;line-height:1.55;color:#1a1a1a;background:#fff}\
img{max-width:100%;height:auto}h1,h2,h3{line-height:1.2}.credits{margin-top:3em;border-top:1px solid #999;font-size:.9em}\
@media print{body{max-width:none;margin:0}article{break-after:page}}";

fn today() -> String {
    // UTC date from the box's clock, without a date library
    let days = now_ms().div_euclid(86_400_000);
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Days since 1970-01-01 to a calendar date (Howard Hinnant's algorithm).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn lang_of(chapters: &[Chapter]) -> String {
    chapters
        .first()
        .and_then(|c| c.pack.languages().into_iter().next())
        .filter(|l| l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') && !l.is_empty())
        .unwrap_or_else(|| "und".into())
}

fn build_html(title: &str, chapters: &[Chapter], print: bool) -> Built {
    use base64::Engine as _;
    let (imgs, left_out) = gather_images(chapters);
    let mut h = format!(
        "<!doctype html><html lang=\"{}\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>{}</title><style>{STYLE}</style></head><body>",
        esc(&lang_of(chapters)),
        esc(title)
    );
    for ch in chapters {
        let src = |path: &str| {
            imgs.get(&(ch.pack.archive_uuid.clone(), path.to_string()))
                .map(|i| format!("data:{};base64,{}", i.mime, base64::engine::general_purpose::STANDARD.encode(&i.bytes)))
        };
        h.push_str("<article>");
        h.push_str(&body_html(ch, &src, false));
        h.push_str("</article>");
    }
    h.push_str(&credits_html(chapters, &today()));
    if print {
        h.push_str("<p class=\"credits\">Print this page, or save it as PDF from the browser's print menu.</p>");
    }
    h.push_str("</body></html>");
    Built { bytes: h.into_bytes(), content_type: "text/html; charset=utf-8", filename: format!("{}.html", file_stem(title)), images_left_out: left_out }
}

fn xhtml_doc(title: &str, lang: &str, body: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<!DOCTYPE html>\n<html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\" xml:lang=\"{lang}\" lang=\"{lang}\"><head><meta charset=\"utf-8\" /><title>{}</title><link rel=\"stylesheet\" href=\"style.css\" /></head><body>{body}</body></html>",
        esc(title)
    )
}

fn build_epub(title: &str, chapters: &[Chapter]) -> Result<Built, String> {
    use zip::write::SimpleFileOptions;
    let (imgs, left_out) = gather_images(chapters);
    let lang = esc(&lang_of(chapters));
    let mut names: BTreeMap<(String, String), String> = BTreeMap::new();
    for (i, (k, im)) in imgs.iter().enumerate() {
        names.insert(k.clone(), format!("img/{i}.{}", ext_of(&im.mime)));
    }
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let deflated = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let e = |e: zip::result::ZipError| e.to_string();
    let w = |e: std::io::Error| e.to_string();
    // the EPUB rule: "mimetype" first, uncompressed
    z.start_file("mimetype", stored).map_err(e)?;
    z.write_all(b"application/epub+zip").map_err(w)?;
    z.start_file("META-INF/container.xml", deflated).map_err(e)?;
    z.write_all(
        b"<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<container version=\"1.0\" xmlns=\"urn:oasis:names:tc:opendocument:xmlns:container\"><rootfiles><rootfile full-path=\"OEBPS/content.opf\" media-type=\"application/oebps-package+xml\"/></rootfiles></container>",
    )
    .map_err(w)?;
    z.start_file("OEBPS/style.css", deflated).map_err(e)?;
    z.write_all(STYLE.as_bytes()).map_err(w)?;
    let mut manifest = String::from(
        "<item id=\"nav\" href=\"nav.xhtml\" media-type=\"application/xhtml+xml\" properties=\"nav\"/><item id=\"css\" href=\"style.css\" media-type=\"text/css\"/>",
    );
    let mut spine = String::new();
    let mut nav = String::new();
    for (n, ch) in chapters.iter().enumerate() {
        let src = |path: &str| names.get(&(ch.pack.archive_uuid.clone(), path.to_string())).cloned();
        let doc = xhtml_doc(&ch.title, &lang, &body_html(ch, &src, true));
        z.start_file(format!("OEBPS/c{n}.xhtml"), deflated).map_err(e)?;
        z.write_all(doc.as_bytes()).map_err(w)?;
        manifest.push_str(&format!("<item id=\"c{n}\" href=\"c{n}.xhtml\" media-type=\"application/xhtml+xml\"/>"));
        spine.push_str(&format!("<itemref idref=\"c{n}\"/>"));
        nav.push_str(&format!("<li><a href=\"c{n}.xhtml\">{}</a></li>", esc(&ch.title)));
    }
    let credits_doc = xhtml_doc("Sources and licences", &lang, &credits_html(chapters, &today()).replace("<br>", "<br />"));
    z.start_file("OEBPS/credits.xhtml", deflated).map_err(e)?;
    z.write_all(credits_doc.as_bytes()).map_err(w)?;
    manifest.push_str("<item id=\"credits\" href=\"credits.xhtml\" media-type=\"application/xhtml+xml\"/>");
    spine.push_str("<itemref idref=\"credits\"/>");
    nav.push_str("<li><a href=\"credits.xhtml\">Sources and licences</a></li>");
    for (i, (k, im)) in imgs.iter().enumerate() {
        z.start_file(format!("OEBPS/{}", names[k]), stored).map_err(e)?;
        z.write_all(&im.bytes).map_err(w)?;
        manifest.push_str(&format!("<item id=\"i{i}\" href=\"{}\" media-type=\"{}\"/>", names[k], esc(&im.mime)));
    }
    let nav_doc = xhtml_doc(title, &lang, &format!("<nav epub:type=\"toc\" id=\"toc\"><h1>{}</h1><ol>{nav}</ol></nav>", esc(title)));
    z.start_file("OEBPS/nav.xhtml", deflated).map_err(e)?;
    z.write_all(nav_doc.as_bytes()).map_err(w)?;
    let rights: Vec<String> = credits(chapters)
        .iter()
        .map(|c| format!("{}: {} ({})", c["name"], c.get("license").map(String::as_str).unwrap_or("licence not stated"), c.get("attribution").map(String::as_str).unwrap_or("attribution not stated")))
        .collect();
    let modified = format!("{}T00:00:00Z", today());
    let opf = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<package xmlns=\"http://www.idpf.org/2007/opf\" version=\"3.0\" unique-identifier=\"uid\" xml:lang=\"{lang}\"><metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><dc:identifier id=\"uid\">urn:uuid:{}</dc:identifier><dc:title>{}</dc:title><dc:language>{lang}</dc:language><dc:rights>{}</dc:rights><meta property=\"dcterms:modified\">{modified}</meta></metadata><manifest>{manifest}</manifest><spine>{spine}</spine></package>",
        uuid_v4(),
        esc(title),
        esc(&rights.join("; "))
    );
    z.start_file("OEBPS/content.opf", deflated).map_err(e)?;
    z.write_all(opf.as_bytes()).map_err(w)?;
    let bytes = z.finish().map_err(e)?.into_inner();
    Ok(Built { bytes, content_type: "application/epub+zip", filename: format!("{}.epub", file_stem(title)), images_left_out: left_out })
}

fn uuid_v4() -> String {
    let mut b = [0u8; 16];
    getrandom::getrandom(&mut b).expect("the system's random source");
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

fn guest() -> Problem {
    Problem::new(StatusCode::FORBIDDEN, "guest_not_allowed", "Guest cannot keep anything on the box.")
}
fn job_not_found() -> Problem {
    Problem::new(StatusCode::NOT_FOUND, "job_not_found", "No such job.")
}

impl Api {
    /// `/exports...`, and `GET /jobs/{id}` for an export's own job; `None`
    /// for any other path.
    pub(crate) async fn exports(
        &self,
        method: &Method,
        segs: &[&str],
        headers: &HeaderMap,
        body: &[u8],
        conn: &ConnInfo,
    ) -> Option<Response<Body>> {
        let allow = |a: &'static str| {
            let mut r = Problem::new(StatusCode::METHOD_NOT_ALLOWED, "invalid_request", "Method not allowed.").response();
            r.headers_mut().insert(header::ALLOW, HeaderValue::from_static(a));
            r
        };
        let r = match (segs, method.as_str()) {
            (["exports"], "POST") => self.export_start(headers, body, conn).await,
            (["exports"], _) => return Some(allow("POST")),
            (["exports", id], "GET") => self.export_state(id, headers, conn),
            (["exports", _], _) => return Some(allow("GET")),
            (["exports", id, "file"], "GET") => self.export_file(id, headers),
            (["exports", _, "file"], _) => return Some(allow("GET")),
            // an export's job, on the one jobs endpoint (§3 rule 8); others are shelld's
            (["jobs", id], "GET") if id.starts_with('x') => self.export_state(id, headers, conn),
            _ => return None,
        };
        Some(r.unwrap_or_else(Problem::response))
    }

    fn export_owner(&self, headers: &HeaderMap) -> Result<crate::identity::Session, Problem> {
        let token = session_token(headers).ok_or_else(not_signed_in)?;
        let s = self.ident.session_by_token(&token).ok_or_else(not_signed_in)?;
        if s.guest {
            return Err(guest());
        }
        Ok(s)
    }

    fn export_state(&self, id: &str, headers: &HeaderMap, conn: &ConnInfo) -> Result<Response<Body>, Problem> {
        let s = self.export_owner(headers)?;
        let j = self.exports.get(&s.profile_id, id).ok_or_else(job_not_found)?;
        Ok(private_json(StatusCode::OK, &serde_json::to_value(&j).unwrap(), conn, vec![]))
    }

    fn export_file(&self, id: &str, headers: &HeaderMap) -> Result<Response<Body>, Problem> {
        let s = self.export_owner(headers)?;
        let j = self.exports.get(&s.profile_id, id).ok_or_else(job_not_found)?;
        let Some(f) = j.file else {
            return Err(Problem::new(StatusCode::CONFLICT, "invalid_request", "The file is not ready.").detail(j.state));
        };
        let mut r = Response::builder().status(StatusCode::OK);
        let h = r.headers_mut().unwrap();
        api_headers(h);
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static(f.1));
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{}\"", f.2)) {
            h.insert(header::CONTENT_DISPOSITION, v);
        }
        Ok(r.body(Body::from(f.0.clone())).unwrap())
    }

    /// `POST /exports` `{format, pack, path, section?}` or `{format, list_id}`.
    async fn export_start(&self, headers: &HeaderMap, body: &[u8], conn: &ConnInfo) -> Result<Response<Body>, Problem> {
        let s = self.export_owner(headers)?;
        write_allowed(headers, conn, &self.webos_host, Some(&s))?;
        let b = body_json(headers, body)?;
        let format = b.get("format").and_then(Value::as_str).unwrap_or("");
        let (made, print, requested, note) = match format {
            "html" => ("html", false, None, None),
            "epub" => ("epub", false, None, None),
            "pdf" => (
                "html",
                true,
                Some("pdf".to_string()),
                Some("PDF is not made on this box yet: no PDF engine has been measured on its hardware. This is a print-ready page; print it or save it as PDF from the browser.".to_string()),
            ),
            _ => return Err(invalid("format must be html, epub or pdf")),
        };
        let snap = self.lib.snapshot();
        let mut chapters = Vec::new();
        let title;
        if let Some(list_id) = b.get("list_id").and_then(Value::as_str) {
            let store = self.personal.clone().ok_or_else(|| invalid("this server keeps no reading lists"))?;
            let (who, id) = (s.profile_id.clone(), list_id.to_string());
            let list = tokio::task::spawn_blocking(move || store.list(&who, &id))
                .await
                .map_err(|_| Problem::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", "Something went wrong."))?
                .map_err(|e| Problem::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", "Something went wrong.").detail(e.to_string()))?
                .ok_or_else(|| Problem::new(StatusCode::NOT_FOUND, "item_not_found", "No such list."))?;
            if list.items.is_empty() {
                return Err(invalid("the list is empty"));
            }
            for it in &list.items {
                // a page whose pack is gone or no longer visible is left out, not fatal
                let Ok(p) = self.find(&snap, &s, &it.pack) else { continue };
                let p = Arc::clone(p);
                let Ok(page) = load_page(Arc::clone(&p), it.path.clone(), true).await else { continue };
                let sections = reading::readable(&page.content, page.passages.as_deref(), &page.path);
                chapters.push(Chapter { title: page.title, pack: p, sections });
            }
            if chapters.is_empty() {
                return Err(invalid("none of the list's pages can be read now"));
            }
            title = list.name;
        } else {
            let pack = b.get("pack").and_then(Value::as_str).ok_or_else(|| invalid("pack and path, or list_id, are required"))?;
            let path = b.get("path").and_then(Value::as_str).filter(|v| !v.is_empty()).ok_or_else(|| invalid("path is required"))?;
            let p = Arc::clone(self.find(&snap, &s, pack)?);
            let page = load_page(Arc::clone(&p), path.to_string(), true).await?;
            let mut sections = reading::readable(&page.content, page.passages.as_deref(), &page.path);
            let mut t = page.title.clone();
            match b.get("section") {
                None | Some(Value::Null) => {}
                Some(v) => {
                    let n = v.as_u64().ok_or_else(|| invalid("section must be a passage ordinal"))?;
                    let one = sections
                        .into_iter()
                        .find(|x| x.section.ordinal == Some(n as u32))
                        .ok_or_else(|| invalid("no such section on this page"))?;
                    if let Some(h) = &one.section.heading {
                        t = format!("{} — {}", page.title, h);
                    }
                    sections = vec![one];
                }
            }
            chapters.push(Chapter { title: page.title, pack: p, sections });
            title = t;
        }
        let id = self.exports.start(&s.profile_id, made, requested, note);
        let (exports, jid) = (Arc::clone(&self.exports), id.clone());
        tokio::task::spawn_blocking(move || {
            let r = if made == "epub" { build_epub(&title, &chapters) } else { Ok(build_html(&title, &chapters, print)) };
            let r = r.and_then(|b| {
                if b.bytes.len() > MAX_EXPORT_BYTES {
                    Err(format!("the export would be {} bytes, more than the {MAX_EXPORT_BYTES} allowed", b.bytes.len()))
                } else {
                    Ok(b)
                }
            });
            exports.finish(&jid, r);
        });
        let mut r = private_json(StatusCode::ACCEPTED, &json!({ "job": id }), conn, vec![]);
        if let Ok(l) = HeaderValue::from_str(&format!("/api/v1/jobs/{id}")) {
            r.headers_mut().insert(header::LOCATION, l);
        }
        Ok(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_dates_are_plain() {
        assert_eq!(file_stem("Water cycle: part 1/2"), "Water-cycle-part-1-2");
        assert_eq!(file_stem("…"), "export");
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_786), (2026, 11, 29));
        assert_eq!(esc("<a href=\"x\">&'"), "&lt;a href=&quot;x&quot;&gt;&amp;&#39;");
    }
}
