//! The conversion pipeline: ZIM in, `.wax` out (Track B §4, §20).
//!
//! ```text
//! open ZIM ─► plan (classify every dirent) ─► resolve redirects ─► read + rewrite
//!          ─► derive manifest ─► wax_builder::build_from_entries ─► build report
//! ```
//!
//! Every dirent gets exactly one [`Fate`]. Content that is emitted is
//! addressable by its `(namespace, url)` so that in-document references can be
//! rewritten to the canonical path (§20).

use crate::lang::languages_field;
use crate::paths::{bare_mime, canonicalize, is_article_mime, Disposition};
use crate::png::placeholder_icon;
use crate::rewrite::{rewrite_css, rewrite_html};
use anyhow::{anyhow, bail, Context, Result};
use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use wax_builder::config::{ManifestConfig, ARCHES, CATEGORIES, GPU_MODES};
use wax_builder::{BuildContext, EntryMeta, PackStream, Warnings, WriteOptions, WriteReport};
use wax_core::Compression;
use zim::{MimeType, Namespace, Target, Zim};

/// Canonical path of the extracted illustration (§20).
pub const ICON_PATH: &str = "_assets/icon.png";

/// Warning codes this converter emits into the §11 build report.
///
/// Contract §11 pins a **closed** vocabulary; a builder must not ship a code
/// that is not on it. The nine below are the ones this converter emits. Conditions this
/// converter detects that have no pinned code are folded into the nearest one
/// ([`warn::INVALID_PATH`] for a canonical-path collision) or kept out of the
/// report and surfaced only in [`ConvertStats`].
pub mod warn {
    /// An entry was skipped because v0 does not carry its media type.
    /// References to it are left intact.
    pub const UNSUPPORTED_MIMETYPE: &str = "unsupported_mimetype";
    /// A redirect chain closed on itself and was dropped.
    pub const REDIRECT_CYCLE: &str = "redirect_cycle";
    /// A redirect's terminus does not exist and was dropped.
    pub const REDIRECT_DANGLING: &str = "redirect_dangling";
    /// A source path could not be canonicalized into a valid pack path and was
    /// dropped. Also covers two dirents canonicalizing to the same path (the
    /// later one is dropped) until the Contract lists a distinct code.
    pub const INVALID_PATH: &str = "invalid_path";
    /// A source path collided with a reserved prefix (`_assets/`, `_meta/`).
    pub const RESERVED_PREFIX_COLLISION: &str = "reserved_prefix_collision";
    /// The source stated no license and the operator supplied one. Always
    /// accompanies `license_review_required`.
    pub const LICENSE_OPERATOR_SUPPLIED: &str = "license_operator_supplied";
    /// The source carried neither Creator nor Publisher and the operator
    /// supplied the credit line.
    pub const ATTRIBUTION_OPERATOR_SUPPLIED: &str = "attribution_operator_supplied";
    /// The source carried no illustration and a placeholder was generated.
    pub const ICON_GENERATED: &str = "icon_generated";
    /// *(2026-12-05)* Making a video smaller was asked for and failed; the
    /// original was carried instead.
    pub const TRANSCODE_FAILED: &str = "transcode_failed";
}

/// The `(namespace, url) → dirent index` map hrefs resolve through, kept in a
/// temporary SQLite file rather than a `HashMap` so that heap does not grow
/// with the number of dirents (Track A §18: ~210 bytes per dirent in a map
/// is ~1.3 GB at full-Wikipedia scale, which a 512 MB box cannot hold). A
/// lookup is one indexed point query.
struct DirentIndex {
    _tmp: tempfile::NamedTempFile,
    conn: rusqlite::Connection,
}

impl DirentIndex {
    fn create() -> Result<Self> {
        let tmp = tempfile::Builder::new().suffix(".dirents").tempfile()?;
        let conn = rusqlite::Connection::open(tmp.path())?;
        conn.execute_batch(
            "PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF;
             CREATE TABLE d (ns INTEGER NOT NULL, url TEXT NOT NULL, idx INTEGER NOT NULL,
                             PRIMARY KEY (ns, url)) WITHOUT ROWID;
             BEGIN;",
        )?;
        Ok(DirentIndex { _tmp: tmp, conn })
    }
    fn insert(&self, ns: u8, url: &str, idx: u32) -> Result<()> {
        let mut st = self
            .conn
            .prepare_cached("INSERT OR IGNORE INTO d (ns, url, idx) VALUES (?1, ?2, ?3)")?;
        st.execute(rusqlite::params![ns as i64, url, idx as i64])?;
        Ok(())
    }
    fn seal(&self) -> Result<()> {
        self.conn.execute_batch("COMMIT")?;
        Ok(())
    }
    fn lookup(&self, ns: u8, url: &str) -> Option<u32> {
        let mut st = self
            .conn
            .prepare_cached("SELECT idx FROM d WHERE ns = ?1 AND url = ?2")
            .ok()?;
        st.query_row(rusqlite::params![ns as i64, url], |r| r.get::<_, i64>(0))
            .ok()
            .map(|i| i as u32)
    }
}

/// A canonical path is usable only if it is already in SPEC §6.1's stored
/// form: `normalize_path` must accept it *and* leave it unchanged, because the
/// href resolver and the manifest look entries up by this exact string.
fn is_valid_wax_path(p: &str) -> bool {
    wax_core::writer::normalize_path(p).map(|n| n == p).unwrap_or(false)
}

/// Mimetypes zim2wax converts. Everything else is [`warn::UNSUPPORTED_MIMETYPE`].
/// "Text + image" plus what a page needs to render: stylesheets, scripts,
/// fonts, JSON/XML data, subtitles (text), and since 2026-12-04 audio and
/// video, carried as they are (see [`is_media_mime`]).
pub fn is_supported_mime(bare: &str) -> bool {
    bare.starts_with("text/")
        || bare.starts_with("image/")
        || bare.starts_with("font/")
        || is_media_mime(bare)
        || matches!(
            bare,
            "application/javascript"
                | "application/x-javascript"
                | "application/ecmascript"
                | "application/json"
                | "application/ld+json"
                | "application/xml"
                | "application/xhtml+xml"
                | "application/rss+xml"
                | "application/atom+xml"
                | "application/font-woff"
                | "application/font-woff2"
                | "application/x-font-woff"
                | "application/x-font-ttf"
                | "application/x-font-opentype"
                | "application/vnd.ms-fontobject"
                | "application/manifest+json"
                | "image/svg+xml"
        )
}

/// Audio and video. Carried verbatim (`compression = "none"`): they are
/// already compressed, and a box serves them in byte ranges straight from the
/// pack, so a player can seek without the whole file in memory. Nothing is
/// re-encoded; a smaller copy for slow radios is a later, separate step.
pub fn is_media_mime(bare: &str) -> bool {
    bare.starts_with("audio/") || bare.starts_with("video/") || bare == "application/ogg"
}

/// Training-sample bounds (SPEC v0.10 section 5.9). These cap the converter
/// memory regardless of archive size -- a representative sample is what zstd
/// needs, not the corpus, which is how A2e stays memory-bounded.
const DICT_SAMPLE_MAX: usize = 2048;
const DICT_SAMPLE_BYTES: usize = 16 * 1024 * 1024;
/// Each sample is truncated to this before training. zstd learns from the
/// *variety* of samples, not their length, so an uncapped budget spent on a few
/// huge documents buys a worse dictionary than the same bytes spent on many
/// small ones -- and on an archive of very large articles it can exhaust the
/// budget before the minimum-sample floor is even met, silently skipping the
/// dictionary. Measured: en_100 averages 549 KB per article and collected just
/// 31 samples before this cap existed.
const DICT_SAMPLE_EACH: usize = 64 * 1024;

/// Below this there is not enough text for a dictionary to pay for itself.
const DICT_MIN_SAMPLES: usize = 32;

/// Compression per entry: already-entropy-coded formats verbatim, text zstd,
/// and text against the shared dictionary once the pack carries one.
/// Same policy as wax-builder's extension list, keyed on mimetype instead.
///
/// The dictionary is spent only where Directive 04 measured it paying — many
/// small, similar text documents. Media that is already entropy-coded (JPEG,
/// PNG, WebP, GIF, AVIF, WOFF/WOFF2) is stored verbatim: the 2026-11-20 run
/// (ADR-0003) measured zstd/brotli/xz saving 0.00–0.03% on it. Binary formats
/// that are *not* entropy-coded — TrueType/OpenType fonts — are framed as
/// plain zstd: 108 TTF/OTF fonts measured 54% (zstd-3) to 60% (zstd-19)
/// smaller. They get no dictionary, which is trained on text. Other
/// uncompressed binaries (BMP, TIFF, EOT, ICO) are plausible but unmeasured,
/// so they stay verbatim until a run shows the gain.
fn compression_for(bare: &str, use_dict: bool) -> Compression {
    let text = if use_dict {
        Compression::ZstdDict
    } else {
        Compression::Zstd
    };
    if bare == "image/svg+xml" {
        // Markup despite the image/ prefix, so it benefits like any other text.
        return text;
    }
    if matches!(
        bare,
        "font/ttf"
            | "font/otf"
            | "font/sfnt"
            | "font/collection"
            | "application/x-font-ttf"
            | "application/x-font-opentype"
            | "application/x-font-truetype"
    ) {
        return Compression::Zstd;
    }
    if bare.starts_with("image/")
        || bare.starts_with("font/")
        || bare.starts_with("application/font")
        || bare.starts_with("application/x-font")
        || bare == "application/vnd.ms-fontobject"
        || is_media_mime(bare)
    {
        Compression::None
    } else {
        text
    }
}

/// What the operator supplies. `category` and the resource requirement have no source in
/// a ZIM (§20) and are required; nothing is defaulted.
#[derive(Debug, Clone)]
pub struct ConvertOptions {
    pub category: String,
    /// Contract §2.3. A ZIM states nothing about the resources its content
    /// needs, so the operator declares them.
    pub min_ram_bytes: i64,
    pub min_storage_bytes: i64,
    pub arch: String,
    pub gpu: Option<String>,
    /// Used **only** when the ZIM carries no `License` metadata. Real Wikipedia
    /// ZIMs (mwoffliner 1.17) omit it, and Contract §11 makes a blank license
    /// a hard failure — so without this the flagship content cannot convert.
    /// Never overrides a license the ZIM does state. Flagged in the B1 summary.
    pub license_if_absent: Option<String>,
    /// Used **only** when the ZIM carries neither `Creator` nor `Publisher`
    /// (Track B §20; Contract §11). Never overrides a credit the ZIM states.
    pub attribution_if_absent: Option<String>,
    pub created_at: Option<u64>,
    pub archive_uuid: Option<[u8; 16]>,
    pub sign_key: Option<PathBuf>,
    /// Previous edition whose shared dictionary this conversion carries forward
    /// (SPEC v0.10 §5.9). `None` trains a fresh one, which is correct only for
    /// a first edition — retraining on a later one reframes every entry.
    pub carry_dictionary_from: Option<PathBuf>,
    /// Build the embedded search index (SPEC §5.7): every HTML article's
    /// title and visible text. On by default in the CLI; see
    /// [`search_tokenizer_for`] for the packs it is not built for.
    pub search_index: bool,
    /// zstd level for compressed entries. `None` keeps wax-core's default
    /// (3). ADR-0003 recommends 19 for off-box builds; the Wax Service Shell
    /// passes it.
    pub zstd_level: Option<i32>,
    /// Make videos smaller ([`crate::media`]). `None`: carried as they are.
    pub video: Option<crate::media::VideoShrink>,
}

/// What the conversion did about the embedded search index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchIndexOutcome {
    /// Built with this tokenizer, over this many articles.
    Built { tokenizer: String, documents: u64 },
    /// Not asked for (`--no-search-index`).
    NotRequested,
    /// Not built, for the stated reason. The pack is still served; search
    /// reports it as unavailable (SPEC §5.7).
    Withheld { reason: String },
}

/// The tokenizer the index for a pack in `languages` is built with, or why
/// none is built.
///
/// Every pack, whatever its language, is indexed with `wax-bigram-16` (SPEC
/// v0.13 §5.7.2): `unicode61` underneath, so every box reproduces it, with
/// the text folded first (`ß` finds `ss`, full-width finds half-width) and
/// Chinese, Japanese and Korean runs cut into two-character pieces. Until
/// v0.13 a CJK pack was built without an index, because neither built-in
/// tokenizer could answer CJK queries under `detail=none`; that gap is
/// closed, so nothing is withheld any more. The `Err` arm stays for a
/// future language the format cannot yet index.
pub fn search_tokenizer_for(languages: Option<&str>) -> std::result::Result<&'static str, String> {
    let _ = languages;
    Ok(wax_core::tokenize::WAX_BIGRAM)
}

impl ConvertOptions {
    /// Fail early on the two operator-supplied enums, with the Contract's
    /// domains in the message, before any ZIM work is done.
    pub fn validate(&self) -> Result<()> {
        if !CATEGORIES.contains(&self.category.as_str()) {
            bail!(
                "--category {:?} is not permitted; must be one of: {} (Contract §11)",
                self.category,
                CATEGORIES.join(", ")
            );
        }
        if !ARCHES.contains(&self.arch.as_str()) {
            bail!(
                "--arch {:?} is not permitted; must be one of: {} (Contract §2.3). \
                 Converted web content is normally architecture-independent: `any`.",
                self.arch,
                ARCHES.join(", ")
            );
        }
        if let Some(g) = self.gpu.as_deref() {
            if !GPU_MODES.contains(&g) {
                bail!(
                    "--gpu {g:?} is not permitted; must be one of: {} (Contract §2.3). \
                     Omit the flag entirely when an accelerator is irrelevant.",
                    GPU_MODES.join(", ")
                );
            }
        }
        for (flag, v) in [
            ("--min-ram-bytes", self.min_ram_bytes),
            ("--min-storage-bytes", self.min_storage_bytes),
        ] {
            if v <= 0 {
                bail!(
                    "{flag} is {v}; it must be a positive byte count. A floor of zero \
                     gates nothing (Contract §2.3)."
                );
            }
        }
        Ok(())
    }
}

/// Where a redirect chain ends: the terminus dirent, or the warning code for
/// why it was dropped.
type ChainOutcome = std::result::Result<u32, &'static str>;

/// Per-dirent outcome of planning. Deliberately string-free (8 bytes): the
/// canonical path is recomputed from the dirent when it is emitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    /// Content to emit; canonical path derived from the dirent at emission.
    Content,
    /// A redirect dirent, not yet resolved.
    Redirect { target_idx: u32 },
    /// A redirect whose chain ends at this content dirent.
    Resolved { terminus: u32 },
    /// Not emitted. `Some(code)` raises that build-report warning; `None` is a
    /// by-design non-emission (`X/`, `W/`) that is counted in stats only.
    Skipped(Option<&'static str>),
}

/// Everything derived from the ZIM's `M/` metadata that the manifest needs.
#[derive(Debug, Clone, Default)]
pub struct Derived {
    pub name: String,
    pub version: String,
    pub attribution: String,
    pub license: String,
    pub languages: Option<String>,
    pub entry_point: String,
    /// `Some(key)` when an `Illustration_*` metadata entry supplied the icon.
    pub icon_source: Option<String>,
}

/// Conversion counts beyond what the build report carries.
#[derive(Debug, Clone, Default)]
pub struct ConvertStats {
    pub dirents: usize,
    pub content_emitted: usize,
    pub redirects_emitted: usize,
    pub hrefs_rewritten: usize,
    pub bytes_in: u64,
    /// `X/` search-index dirents, not copied by design (Track B §4). Not a
    /// warning: nothing was lost that WAX could have used.
    pub search_index_entries: usize,
    /// Articles given a passage table (SPEC v0.13 §5.10).
    pub passage_entries: usize,
    /// `W/` well-known dirents, not copied by design (the main page reaches
    /// the manifest through `entry_point`).
    pub wellknown_entries: usize,
    /// Two dirents canonicalized to the same path; reported as `invalid_path`.
    pub path_collisions: usize,
    /// `Language` had no BCP-47 mapping; `languages` omitted. Observable in
    /// the manifest rather than the report.
    pub language_unmapped: bool,
    /// Videos replaced by a smaller copy, and the bytes that saved.
    pub videos_made_smaller: usize,
    pub video_bytes_saved: u64,
}

#[derive(Debug)]
pub struct ConvertReport {
    pub search: SearchIndexOutcome,
    pub write: WriteReport,
    pub derived: Derived,
    pub stats: ConvertStats,
    pub warnings: Warnings,
}

fn mime_str(m: &MimeType) -> Option<&str> {
    match m {
        MimeType::Type(s) => Some(s.as_str()),
        _ => None,
    }
}

fn metadata_string(z: &Zim, key: &str) -> Result<Option<String>> {
    match z.metadata(key)? {
        Some(c) => {
            let v = c.to_vec()?;
            Ok(Some(String::from_utf8_lossy(&v).trim().to_string()).filter(|s| !s.is_empty()))
        }
        None => Ok(None),
    }
}

/// ZIM `Date` (`YYYY-MM-DD`) → CalVer `YYYY.MM.D` (Contract §11: a reformat,
/// not a computation — the zero-padded month carries straight across; the day
/// becomes the release counter, unpadded, starting at 1).
pub fn calver_from_zim_date(date: &str) -> Result<String> {
    let date = date.trim();
    let parts: Vec<&str> = date.split('-').collect();
    let [y, m, d] = parts.as_slice() else {
        bail!("ZIM Date {date:?} is not YYYY-MM-DD");
    };
    if y.len() != 4 || m.len() != 2 || d.len() != 2 || !parts.iter().all(|p| p.bytes().all(|b| b.is_ascii_digit())) {
        bail!("ZIM Date {date:?} is not YYYY-MM-DD");
    }
    let day: u32 = d.parse().unwrap_or(0);
    if day == 0 {
        bail!("ZIM Date {date:?} has day 00; CalVer's release counter starts at 1");
    }
    let v = format!("{y}.{m}.{day}");
    wax_builder::config::check_calver(&v).map_err(|e| anyhow!("derived version {v:?} is not CalVer: {e}"))?;
    Ok(v)
}

/// Run the conversion.
///
/// Memory discipline (Track A §18): the only per-dirent heap state is an
/// 8-byte [`Fate`] (plus a 12-byte emission-order tuple per content entry);
/// the `(namespace, url) → index` map hrefs resolve through lives in a temp
/// SQLite file ([`DirentIndex`]). Canonical paths, titles and mimetypes are
/// re-read from the dirent when needed; content is emitted in cluster order
/// with one decompressed cluster resident; index rows go into SQLite as they
/// are produced. Heap therefore stays flat in the archive's byte size and
/// grows only ~20 bytes per dirent.
/// Builds to a sibling `.partial` and renames on success, so a failed or killed
/// conversion never leaves something at the output path that looks like a pack.
///
/// Directive 01 measured the alternative: an OOM-killed conversion left
/// **2,186,196,595 bytes** with a zero header sitting exactly where a real pack
/// would be. SPEC §7 meant it could never *verify* — the header is written last
/// — but nothing removed it, and a few of those fill a disk.
///
/// An `Err` return cleans up the partial archive and its build report. A process
/// killed outright (OOM, SIGKILL) cannot run cleanup at all, which is exactly
/// why the output path goes untouched until the work has succeeded: what
/// survives a kill is an obviously-incomplete `.partial`, not a counterfeit.
/// A step of a ZIM conversion, for a window that shows it as it happens.
/// Counts are dirents (planning) or entries (writing); `total` is known
/// before the step starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Reading the ZIM's directory: no content is touched.
    Planning { done: u64, total: u64 },
    /// Reading a sample of the text to train the compression dictionary.
    Sampling,
    /// Compressing and writing content entries.
    Writing { done: u64, total: u64 },
    /// Writing the other names pages go by (redirects).
    Redirects,
    /// Finishing the search index and the pack's tables.
    Finishing,
}

/// Watches a conversion: told each step, asked whether to stop. Watching
/// changes nothing about the bytes written.
pub trait Watch: Sync {
    fn step(&self, s: Step);
    /// Asked every few hundred entries; `true` stops the conversion with
    /// [`Stopped`], leaving nothing at the output path.
    fn stop(&self) -> bool {
        false
    }
}

struct Unwatched;
impl Watch for Unwatched {
    fn step(&self, _: Step) {}
}

/// The error a conversion stopped by its [`Watch`] ends with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stopped;
impl std::fmt::Display for Stopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("stopped before it finished; nothing was written")
    }
}
impl std::error::Error for Stopped {}

/// How often (in entries or dirents) a watcher hears and is asked to stop.
const WATCH_EVERY: u64 = 256;

pub fn convert(zim_path: &Path, output: &Path, opts: &ConvertOptions) -> Result<ConvertReport> {
    convert_watched(zim_path, output, opts, &Unwatched)
}

/// [`convert`], told each step and asked whether to stop.
pub fn convert_watched(zim_path: &Path, output: &Path, opts: &ConvertOptions, watch: &dyn Watch) -> Result<ConvertReport> {
    let mut partial = output.as_os_str().to_os_string();
    partial.push(".partial");
    let partial = PathBuf::from(partial);
    let partial_report = report_sibling(&partial);

    // Never inherit a previous run's leftovers.
    let _ = std::fs::remove_file(&partial);
    let _ = std::fs::remove_file(&partial_report);

    match convert_inner(zim_path, &partial, opts, watch) {
        Ok(mut report) => {
            std::fs::rename(&partial, output)
                .with_context(|| format!("publishing {}", output.display()))?;
            let final_report = report_sibling(output);
            if partial_report.exists() {
                // The report was written while the archive was still the
                // `.partial`; name the published file in it (Contract §11:
                // `archive_filename` is the archive's file name).
                let text = std::fs::read_to_string(&partial_report)?;
                let mut v: serde_json::Value = serde_json::from_str(&text)
                    .with_context(|| format!("reading {}", partial_report.display()))?;
                if let Some(name) = output.file_name() {
                    v["archive_filename"] = serde_json::Value::String(name.to_string_lossy().into_owned());
                }
                std::fs::write(&final_report, serde_json::to_string_pretty(&v)? + "\n")
                    .with_context(|| format!("publishing {}", final_report.display()))?;
                std::fs::remove_file(&partial_report)?;
            }
            report.write.archive = output.to_path_buf();
            report.write.report_path = final_report;
            // The signature was made on the partial file (the digest does not
            // cover the file name), so its sidecar moves with the archive;
            // left behind, it would sit beside a file that no longer exists.
            if let Some(sig) = report.write.sidecar.take() {
                let dest = wax_builder::sign::sidecar_path(output);
                std::fs::rename(&sig, &dest).with_context(|| format!("publishing {}", dest.display()))?;
                report.write.sidecar = Some(dest);
            }
            Ok(report)
        }
        Err(e) => {
            let _ = std::fs::remove_file(&partial);
            let _ = std::fs::remove_file(&partial_report);
            let _ = std::fs::remove_file(wax_builder::sign::sidecar_path(&partial));
            Err(e)
        }
    }
}

/// `wax-builder` writes the build report beside the archive under this name.
fn report_sibling(archive: &Path) -> PathBuf {
    let mut p = archive.as_os_str().to_os_string();
    p.push(".build-report.json");
    PathBuf::from(p)
}

fn convert_inner(zim_path: &Path, output: &Path, opts: &ConvertOptions, watch: &dyn Watch) -> Result<ConvertReport> {
    let tick = |s: Step| -> Result<()> {
        watch.step(s);
        if watch.stop() {
            return Err(Stopped.into());
        }
        Ok(())
    };
    opts.validate()?;
    let z = Zim::new(zim_path).with_context(|| format!("opening ZIM {}", zim_path.display()))?;
    let mut warnings = Warnings::new();
    let mut stats = ConvertStats::default();

    // ------------------------------------------------------------------
    // 1. Plan: classify every dirent (metadata only; no blob is touched).
    // ------------------------------------------------------------------
    let mut fates: Vec<Fate> = Vec::new();
    let dirents = DirentIndex::create()?;

    let dirent_total = z.header.article_count as u64;
    tick(Step::Planning { done: 0, total: dirent_total })?;
    for (idx, e) in z.iterate_by_urls().enumerate() {
        let e = e.with_context(|| format!("reading dirent #{idx}"))?;
        if idx as u64 % (WATCH_EVERY * 16) == 0 && idx > 0 {
            tick(Step::Planning { done: idx as u64, total: dirent_total })?;
        }
        let idx = idx as u32;
        stats.dirents += 1;
        dirents.insert(e.namespace.as_byte(), &e.url, idx)?;

        let fate = match e.target {
            Some(Target::Redirect(t)) => Fate::Redirect { target_idx: t },
            _ => {
                let mime = mime_str(&e.mime_type).map(bare_mime);
                match canonicalize(e.namespace, &e.url, mime.as_deref().unwrap_or("")) {
                    Disposition::SearchIndex => {
                        stats.search_index_entries += 1;
                        Fate::Skipped(None)
                    }
                    Disposition::WellKnown => {
                        stats.wellknown_entries += 1;
                        Fate::Skipped(None)
                    }
                    Disposition::ReservedPrefixCollision => {
                        Fate::Skipped(Some(warn::RESERVED_PREFIX_COLLISION))
                    }
                    Disposition::Emit(_) if !mime.as_deref().is_some_and(is_supported_mime) => {
                        Fate::Skipped(Some(warn::UNSUPPORTED_MIMETYPE))
                    }
                    Disposition::Emit(path) => {
                        if !is_valid_wax_path(&path) {
                            Fate::Skipped(Some(warn::INVALID_PATH))
                        } else {
                            Fate::Content
                        }
                    }
                }
            }
        };
        if let Fate::Skipped(Some(code)) = &fate {
            warnings.bump(code);
        }
        fates.push(fate);
    }
    dirents.seal()?;

    // ------------------------------------------------------------------
    // 2. Redirects: find each chain's terminus; drop cycles and dangling (§20).
    //
    // Walked against the original classification, so dropping one redirect
    // never reclassifies a chain through it. Only the terminus index is kept.
    // ------------------------------------------------------------------
    // Chains are walked against a snapshot of the classification (8 bytes per
    // dirent) so that dropping one redirect never reclassifies a chain through
    // it; results are written into the live table.
    let snapshot: Vec<Fate> = fates.clone();
    for idx in 0..fates.len() {
        let Fate::Redirect { target_idx } = snapshot[idx] else { continue };
        let mut seen: HashSet<u32> = HashSet::new();
        seen.insert(idx as u32);
        let mut cur = target_idx;
        let outcome: ChainOutcome = loop {
            if !seen.insert(cur) {
                break Err(warn::REDIRECT_CYCLE);
            }
            match snapshot.get(cur as usize) {
                Some(Fate::Redirect { target_idx }) => cur = *target_idx,
                Some(Fate::Content) => break Ok(cur),
                Some(Fate::Resolved { terminus }) => break Ok(*terminus),
                Some(Fate::Skipped(_)) | None => break Err(warn::REDIRECT_DANGLING),
            }
        };
        match outcome {
            Ok(terminus) => {
                // the alias lands where its target's mime would put it; an
                // alias in X/ or W/ is not content
                let alias = z.get_by_url_index(idx as u32)?;
                let terminus_mime = bare_mime(mime_str(&z.get_by_url_index(terminus)?.mime_type).unwrap_or(""));
                match canonicalize(alias.namespace, &alias.url, &terminus_mime) {
                    Disposition::Emit(p) if is_valid_wax_path(&p) => {
                        fates[idx] = Fate::Resolved { terminus };
                    }
                    Disposition::Emit(_) => {
                        warnings.bump(warn::INVALID_PATH);
                        fates[idx] = Fate::Skipped(Some(warn::INVALID_PATH));
                    }
                    Disposition::ReservedPrefixCollision => {
                        warnings.bump(warn::RESERVED_PREFIX_COLLISION);
                        fates[idx] = Fate::Skipped(Some(warn::RESERVED_PREFIX_COLLISION));
                    }
                    Disposition::SearchIndex | Disposition::WellKnown => {
                        stats.wellknown_entries += 1;
                        fates[idx] = Fate::Skipped(None);
                    }
                }
            }
            Err(code) => {
                warnings.bump(code);
                fates[idx] = Fate::Skipped(Some(code));
            }
        }
    }
    drop(snapshot);

    // Canonical path of an emitted dirent, recomputed from the dirent.
    let canonical_of = |idx: u32| -> Result<Option<String>> {
        let d = match fates.get(idx as usize) {
            Some(Fate::Content) => z.get_by_url_index(idx)?,
            Some(Fate::Resolved { terminus }) => {
                let alias = z.get_by_url_index(idx)?;
                let tm = bare_mime(mime_str(&z.get_by_url_index(*terminus)?.mime_type).unwrap_or(""));
                return Ok(match canonicalize(alias.namespace, &alias.url, &tm) {
                    Disposition::Emit(p) => Some(p),
                    _ => None,
                });
            }
            _ => return Ok(None),
        };
        let m = bare_mime(mime_str(&d.mime_type).unwrap_or(""));
        Ok(match canonicalize(d.namespace, &d.url, &m) {
            Disposition::Emit(p) => Some(p),
            _ => None,
        })
    };
    // Resolver for href rewriting: (ns, url) -> emitted canonical path.
    // Redirect aliases resolve to the alias path (wax-core follows the one hop).
    // Hrefs repeat heavily (the same targets are linked from thousands of
    // pages), so a small cache in front of the SQLite lookup removes most of
    // them. It is *bounded*: at HREF_CACHE_CAP entries it is cleared, so it is
    // a constant ~10 MB, never a function of the archive.
    const HREF_CACHE_CAP: usize = 65_536;
    let href_cache: std::cell::RefCell<std::collections::HashMap<(u8, String), Option<String>>> =
        std::cell::RefCell::new(std::collections::HashMap::with_capacity(HREF_CACHE_CAP));
    let resolver = |ns: Namespace, url: &str| -> Option<String> {
        let key = (ns.as_byte(), url.to_string());
        if let Some(hit) = href_cache.borrow().get(&key) {
            return hit.clone();
        }
        let v = dirents
            .lookup(ns.as_byte(), url)
            .and_then(|i| canonical_of(i).ok().flatten());
        let mut c = href_cache.borrow_mut();
        if c.len() >= HREF_CACHE_CAP {
            c.clear();
        }
        c.insert(key, v.clone());
        v
    };

    // ------------------------------------------------------------------
    // 3. Manifest derivations (§20) — needed before the pack is opened.
    // ------------------------------------------------------------------
    let name = metadata_string(&z, "Title")?
        .ok_or_else(|| anyhow!("ZIM has no Title metadata; manifest.name is required (Contract §11)"))?;

    let version = calver_from_zim_date(
        &metadata_string(&z, "Date")?
            .ok_or_else(|| anyhow!("ZIM has no Date metadata; manifest.version is required (Contract §11)"))?,
    )?;

    let attribution = match metadata_string(&z, "Creator")?.or(metadata_string(&z, "Publisher")?) {
        Some(a) => a,
        None => match &opts.attribution_if_absent {
            Some(a) if !a.trim().is_empty() => {
                warnings.bump(warn::ATTRIBUTION_OPERATOR_SUPPLIED);
                a.trim().to_string()
            }
            _ => bail!(
                "ZIM carries neither Creator nor Publisher metadata, and attribution is \
                 required (Contract §11 — CC-BY compliance depends on the credit line). \
                 Pass --attribution <credit line> to state it (used only because the ZIM \
                 has none)."
            ),
        },
    };

    let mut license_operator_supplied = false;
    let license = match metadata_string(&z, "License")? {
        Some(l) => l,
        None => match &opts.license_if_absent {
            Some(l) if !l.trim().is_empty() => {
                license_operator_supplied = true;
                warnings.bump(warn::LICENSE_OPERATOR_SUPPLIED);
                l.trim().to_string()
            }
            _ => String::new(),
        },
    };
    if license.trim().is_empty() {
        bail!(
            "ZIM has no License metadata and a blank license is a hard build failure \
             (Contract §11). Current Wikipedia ZIMs omit it: pass --license <SPDX id or \
             text> to state the license the ZIM left out (it is used only because the \
             ZIM has none, and the pack is always routed to license review)."
        );
    }

    let mut languages = None;
    if let Some(l) = metadata_string(&z, "Language")? {
        languages = languages_field(&l);
        if languages.is_none() {
            stats.language_unmapped = true;
        }
    }

    // entry_point ← main page, through redirects, must be emitted content.
    let main = z
        .main_page()?
        .ok_or_else(|| anyhow!("ZIM has no main page; manifest.entry_point is required (Contract §11)"))?;
    let main = z.resolve(main)?;
    let entry_point = resolver(main.namespace, &main.url).ok_or_else(|| {
        anyhow!(
            "ZIM main page {}/{} was not emitted (skipped or unsupported); entry_point \
             cannot be derived",
            main.namespace.as_byte() as char,
            main.url
        )
    })?;

    // icon ← Illustration_*, else a legacy favicon, else a placeholder (§20).
    let (icon_bytes, icon_source) = find_illustration(&z)?;
    if icon_source.is_none() {
        warnings.bump(warn::ICON_GENERATED);
    }
    let derived = Derived {
        name,
        version,
        attribution,
        license,
        languages,
        entry_point,
        icon_source,
    };

    let manifest = ManifestConfig {
        name: Some(derived.name.clone()),
        icon: Some(ICON_PATH.to_string()),
        category: Some(opts.category.clone()),
        license: Some(derived.license.clone()),
        attribution: Some(derived.attribution.clone()),
        version: Some(derived.version.clone()),
        min_ram_bytes: Some(opts.min_ram_bytes),
        min_storage_bytes: Some(opts.min_storage_bytes),
        arch: Some(opts.arch.clone()),
        gpu: opts.gpu.clone(),
        entry_point: Some(derived.entry_point.clone()),
        languages: derived.languages.clone(),
        ..ManifestConfig::default()
    };

    // ------------------------------------------------------------------
    // 4. Stream: open the pack, then emit every dirent in url order.
    // ------------------------------------------------------------------
    let mut pack = PackStream::create(
        output,
        &manifest,
        &WriteOptions {
            created_at: opts.created_at,
            sign_key: opts.sign_key.clone(),
            archive_uuid: opts.archive_uuid,
        },
        BuildContext {
            builder_version: Some(format!("zim2wax {}", env!("CARGO_PKG_VERSION"))),
            warnings: Warnings::new(),
            skipped_count: 0,
            force_license_review: license_operator_supplied,
        },
    )
    .with_context(|| format!("creating {}", output.display()))?;
    if let Some(level) = opts.zstd_level {
        pack.set_zstd_level(level)?;
    }

    // Search index (SPEC §5.7): the tokenizer is declared before any document.
    let mut search = if !opts.search_index {
        SearchIndexOutcome::NotRequested
    } else {
        match search_tokenizer_for(derived.languages.as_deref()) {
            Ok(tok) => {
                pack.set_search_tokenizer(tok)?;
                SearchIndexOutcome::Built {
                    tokenizer: tok.to_string(),
                    documents: 0,
                }
            }
            Err(reason) => SearchIndexOutcome::Withheld { reason },
        }
    };

    // The icon goes in first so a source entry at the same path is the one
    // that loses the collision.
    pack.add_entry(
        EntryMeta::new(ICON_PATH).mime("image/png").compression(Compression::None),
        &mut io::Cursor::new(icon_bytes),
    )?;

    // Content is emitted in (cluster, blob) order so each cluster is
    // decompressed exactly once and only one decompressed cluster is resident
    // at a time. Url order would re-decompress a cluster for every blob in it
    // and dominate the runtime. Order is still a pure function of the ZIM, so
    // rebuilds stay byte-identical.
    let mut content_order: Vec<(u32, u32, u32)> = Vec::new(); // (cluster, blob, idx)
    for (idx, fate) in fates.iter().enumerate() {
        if let Fate::Content = fate {
            let e = z.get_by_url_index(idx as u32)?;
            if let Some(Target::Cluster(c, b)) = e.target {
                content_order.push((c, b, idx as u32));
            }
        }
    }
    content_order.sort_unstable();

    // ------------------------------------------------------------------
    // 4a. Pass one: a bounded, deterministically-ordered training sample.
    //
    // A2e's memory bound is the constraint here, not the pass count. zstd needs
    // a *representative* sample, not the corpus, so this holds at most
    // DICT_SAMPLE_BYTES of samples however large the archive is — peak memory
    // stays flat as the source grows, which is the property Directive 01
    // measured and this must not regress.
    //
    // Order is a pure function of the ZIM: content_order is already sorted, and
    // the stride derives from a count over it. SPEC §5.9 requires exactly that,
    // because zstd's trainer is deterministic per sequence but not
    // order-independent.
    // ------------------------------------------------------------------
    tick(Step::Planning { done: dirent_total, total: dirent_total })?;
    tick(Step::Sampling)?;
    let mut dict_samples: Vec<Vec<u8>> = Vec::new();
    let mut dict_sample_bytes = 0usize;
    {
        // Cheap pre-count: dirent reads only, no cluster decompression.
        let mut text_total = 0usize;
        for &(_, _, idx) in &content_order {
            let e = z.get_by_url_index(idx)?;
            let bare = bare_mime(mime_str(&e.mime_type).unwrap_or(""));
            if is_article_mime(&bare) || bare == "text/css" {
                text_total += 1;
            }
        }

        if text_total >= DICT_MIN_SAMPLES {
            let stride = (text_total / DICT_SAMPLE_MAX).max(1);
            let mut seen_text = 0usize;
            let mut sample_cluster: Option<(u32, zim::Cluster<'_>)> = None;
            for (n, &(cluster_idx, blob_idx, idx)) in content_order.iter().enumerate() {
                if n as u64 % WATCH_EVERY == 0 && n > 0 && watch.stop() {
                    return Err(Stopped.into());
                }
                if dict_samples.len() >= DICT_SAMPLE_MAX || dict_sample_bytes >= DICT_SAMPLE_BYTES {
                    break;
                }
                let e = z.get_by_url_index(idx)?;
                let bare = bare_mime(mime_str(&e.mime_type).unwrap_or(""));
                if !(is_article_mime(&bare) || bare == "text/css") {
                    continue;
                }
                let take = seen_text % stride == 0;
                seen_text += 1;
                if !take {
                    continue;
                }
                let Disposition::Emit(_) = canonicalize(e.namespace, &e.url, &bare) else {
                    continue;
                };
                if sample_cluster.as_ref().map(|(c, _)| *c) != Some(cluster_idx) {
                    sample_cluster = Some((cluster_idx, z.get_cluster(cluster_idx)?));
                }
                let cluster = &sample_cluster.as_ref().expect("just set").1;
                let guard = cluster.read()?;
                let bytes: &[u8] = guard.blob(blob_idx)?;

                // Sample what will actually be stored — post-rewrite — so the
                // dictionary is trained on the bytes it must compress.
                let text = String::from_utf8_lossy(bytes);
                let (out, _) = if bare == "text/css" {
                    rewrite_css(&text, e.namespace, &e.url, &resolver)
                } else {
                    rewrite_html(&text, e.namespace, &e.url, &resolver)
                };
                let mut body = out.into_bytes();
                if body.is_empty() {
                    continue;
                }
                body.truncate(DICT_SAMPLE_EACH);
                dict_sample_bytes += body.len();
                dict_samples.push(body);
            }
        }
    }

    // A dictionary is only worth storing where it pays. Directive 04 measured
    // 2.35x on small text and essentially nothing on already-compressed media,
    // so an archive with too little text does not get one and its entries stay
    // plain-framed. The writer decides per content; nothing is forced.
    // A later edition carries the previous one's dictionary forward rather than
    // retraining. Retraining reframes every entry, so the update would ship the
    // whole archive instead of only what changed — the property that made this
    // codec win (SPEC v0.10 §5.9).
    let use_dict = match opts.carry_dictionary_from.as_deref() {
        Some(prior) => {
            let prev = wax_core::WaxReader::open(prior)
                .with_context(|| format!("opening previous edition {}", prior.display()))?;
            match prev.dictionary() {
                Some(d) => {
                    pack.carry_dictionary(d)?;
                    eprintln!(
                        "  dictionary   : carried forward from {} ({} KiB)",
                        prior.display(),
                        d.len() / 1024
                    );
                    true
                }
                None => {
                    eprintln!(
                        "  dictionary   : none — {} carries none to carry forward",
                        prior.display()
                    );
                    false
                }
            }
        }
        None if dict_samples.len() >= DICT_MIN_SAMPLES => {
            pack.train_dictionary(dict_samples.iter().map(|s| s.as_slice()))?;
            eprintln!(
                "  dictionary   : trained from {} samples ({} KiB, capped at {} KiB each)",
                dict_samples.len(),
                dict_sample_bytes / 1024,
                DICT_SAMPLE_EACH / 1024
            );
            true
        }
        None => {
            eprintln!(
                "  dictionary   : none — only {} text samples, below the {} needed to pay",
                dict_samples.len(),
                DICT_MIN_SAMPLES
            );
            false
        }
    };
    drop(dict_samples);

    let mut current: Option<(u32, zim::Cluster<'_>)> = None;
    let content_total = content_order.len() as u64;
    tick(Step::Writing { done: 0, total: content_total })?;
    for (n, &(cluster_idx, blob_idx, idx)) in content_order.iter().enumerate() {
        if n as u64 % WATCH_EVERY == 0 && n > 0 {
            tick(Step::Writing { done: n as u64, total: content_total })?;
        }
        let e = z.get_by_url_index(idx)?;
        let bare = bare_mime(mime_str(&e.mime_type).unwrap_or(""));
        let Disposition::Emit(path) = canonicalize(e.namespace, &e.url, &bare) else {
            continue;
        };
        if pack.has_path(&path)? {
            stats.path_collisions += 1;
            warnings.bump(warn::INVALID_PATH);
            continue;
        }
        if current.as_ref().map(|(c, _)| *c) != Some(cluster_idx) {
            current = Some((cluster_idx, z.get_cluster(cluster_idx)?));
        }
        let cluster = &current.as_ref().expect("just set").1;
        let guard = cluster.read()?;
        let bytes: &[u8] = guard.blob(blob_idx)?;

        let title = entry_title(&e, &bare);
        let index_path = path.clone();
        let mut meta = EntryMeta::new(path).compression(compression_for(&bare, use_dict));
        if let Some(m) = mime_str(&e.mime_type) {
            meta = meta.mime(m);
        }
        if let Some(t) = &title {
            meta = meta.title(t.clone());
        }
        stats.bytes_in += bytes.len() as u64;

        if is_article_mime(&bare) || bare == "text/css" {
            // one document at a time: decode, rewrite, stream
            let text = String::from_utf8_lossy(bytes);
            let (out, rs) = if bare == "text/css" {
                rewrite_css(&text, e.namespace, &e.url, &resolver)
            } else {
                rewrite_html(&text, e.namespace, &e.url, &resolver)
            };
            stats.hrefs_rewritten += rs.rewritten;
            drop(text);
            if is_article_mime(&bare) && bare != "text/css" {
                // Passages (SPEC v0.13 §5.10): cut along headings of the bytes
                // exactly as stored, so citations name the same spans on
                // every build of this source.
                pack.index_passages(&index_path, out.as_bytes())?;
                stats.passage_entries += 1;
            }
            if is_article_mime(&bare) && matches!(search, SearchIndexOutcome::Built { .. }) {
                let body = crate::text::html_to_text(&out);
                // An empty ZIM title means "the url is the title" (ZIM format),
                // and search results need one to show.
                let shown = title.clone().unwrap_or_else(|| e.url.to_string());
                pack.index_text(&index_path, Some(&shown), &body)?;
            }
            pack.add_entry(meta, &mut io::Cursor::new(out.into_bytes()))?;
        } else if let Some(v) = opts.video.as_ref().filter(|_| crate::media::is_shrinkable(&bare)) {
            let tmp_dir = output.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
            let mut src = tempfile::NamedTempFile::new_in(tmp_dir)?;
            io::Write::write_all(&mut src, bytes)?;
            match v.shrink(src.path(), &bare, tmp_dir) {
                crate::media::Shrunk::Smaller(small) => {
                    let len = std::fs::metadata(small.path())?.len();
                    stats.videos_made_smaller += 1;
                    stats.video_bytes_saved += bytes.len() as u64 - len;
                    pack.add_entry(meta, &mut std::fs::File::open(small.path())?)?;
                }
                crate::media::Shrunk::Kept => pack.add_entry(meta, &mut &bytes[..]).map(|_| ())?,
                crate::media::Shrunk::Failed(why) => {
                    eprintln!("  video kept as it is, could not make it smaller: {index_path}: {why}");
                    warnings.bump(warn::TRANSCODE_FAILED);
                    pack.add_entry(meta, &mut &bytes[..])?;
                }
            }
        } else {
            // zero-copy from the decompressed cluster
            pack.add_entry(meta, &mut &bytes[..])?;
        }
        stats.content_emitted += 1;
    }
    drop(current);
    drop(content_order);

    tick(Step::Writing { done: content_total, total: content_total })?;
    tick(Step::Redirects)?;
    // Redirects (no blob) in url order.
    for (idx, fate) in fates.iter().enumerate() {
        let Fate::Resolved { terminus } = *fate else { continue };
        let (Some(alias), Some(target)) = (canonical_of(idx as u32)?, canonical_of(terminus)?) else {
            continue;
        };
        if pack.has_path(&alias)? {
            stats.path_collisions += 1;
            warnings.bump(warn::INVALID_PATH);
            continue;
        }
        let e = z.get_by_url_index(idx as u32)?;
        let title = entry_title(&e, "text/html");
        pack.add_redirect(alias, target, title)?;
        stats.redirects_emitted += 1;
    }

    // skipped_count = source items dropped for a warned reason (§11's example:
    // 1204 skipped ↔ unsupported_mimetype 1204). By-design non-emission of X/
    // and W/ is not a drop and is not counted.
    let skipped = warnings.count(warn::UNSUPPORTED_MIMETYPE)
        + warnings.count(warn::REDIRECT_CYCLE)
        + warnings.count(warn::REDIRECT_DANGLING)
        + warnings.count(warn::RESERVED_PREFIX_COLLISION)
        + warnings.count(warn::INVALID_PATH);
    *pack.warnings_mut() = warnings.clone();
    pack.set_skipped(skipped);

    if let SearchIndexOutcome::Built { documents, .. } = &mut search {
        *documents = pack.indexed_count();
    }
    tick(Step::Finishing)?;
    let write = pack
        .finish()
        .with_context(|| format!("building {}", output.display()))?;

    Ok(ConvertReport {
        search,
        write,
        derived,
        stats,
        warnings,
    })
}

/// A dirent's title for `entries.title`. Empty → none. Track B §20: for a
/// non-article, a title of exactly `"null"` is mwoffliner's placeholder and is
/// treated as absent; an article titled "Null" survives.
fn entry_title(e: &zim::DirectoryEntry, bare: &str) -> Option<String> {
    let t = e.title.trim();
    if t.is_empty() || (!is_article_mime(bare) && t == "null") {
        None
    } else {
        Some(t.to_string())
    }
}

/// The icon bytes and where they came from. Order: `Illustration_48x48@1`,
/// any other `Illustration_*` metadata entry, a legacy `-/favicon`, and
/// finally the generated placeholder (§20).
fn find_illustration(z: &Zim) -> Result<(Vec<u8>, Option<String>)> {
    let mut keys = z.metadata_keys()?;
    keys.sort();
    let preferred = "Illustration_48x48@1";
    let candidates: Vec<String> = std::iter::once(preferred.to_string())
        .chain(keys.into_iter().filter(|k| k.starts_with("Illustration_") && k != preferred))
        .collect();
    for k in candidates {
        if let Some(c) = z.metadata(&k)? {
            let bytes = c.to_vec()?;
            if !bytes.is_empty() {
                return Ok((bytes, Some(format!("M/{k}"))));
            }
        }
    }
    // legacy scheme: "-/favicon" (often a redirect to I/favicon.png)
    if let Some(fav) = z.get_by_path(Namespace::Layout, "favicon")? {
        let fav = z.resolve(fav)?;
        if let Some(c) = z.entry_content(&fav)? {
            let bytes = c.to_vec()?;
            if !bytes.is_empty() {
                return Ok((bytes, Some(format!("{}/{}", fav.namespace.as_byte() as char, fav.url))));
            }
        }
    }
    Ok((placeholder_icon(), None))
}

/// Read-only look at what a conversion *would* derive, for `zim2wax probe`.
pub struct Probe {
    pub version: (u16, u16),
    pub dirents: u32,
    pub metadata: BTreeMap<String, String>,
    pub main_page: Option<String>,
    pub derived_version: Result<String>,
    pub languages: Option<String>,
    pub illustration: Option<String>,
    /// Every MIME type the ZIM holds (its MIME list, read from the header,
    /// not by walking entries).
    pub mime_types: Vec<String>,
    /// Front articles (the ZIM's title-ordered article list), when it has one.
    pub articles: Option<u64>,
}

pub fn probe(zim_path: &Path) -> Result<Probe> {
    let z = Zim::new(zim_path).with_context(|| format!("opening ZIM {}", zim_path.display()))?;
    let mut metadata = BTreeMap::new();
    for k in z.metadata_keys()? {
        if k.starts_with("Illustration_") {
            continue;
        }
        if let Some(v) = metadata_string(&z, &k)? {
            metadata.insert(k, v);
        }
    }
    let main_page = match z.main_page()? {
        Some(m) => {
            let m = z.resolve(m)?;
            Some(format!("{}/{}", m.namespace.as_byte() as char, m.url))
        }
        None => None,
    };
    let derived_version = match metadata.get("Date") {
        Some(d) => calver_from_zim_date(d),
        None => Err(anyhow!("no Date metadata")),
    };
    let languages = metadata.get("Language").and_then(|l| languages_field(l));
    let illustration = find_illustration(&z)?.1;
    let articles = match z.article_list_by_title() {
        Ok(Some(l)) => l.len().ok().map(|n| n as u64),
        _ => None,
    };
    Ok(Probe {
        mime_types: z.mime_table.clone(),
        articles,
        version: (z.header.version_major, z.header.version_minor),
        dirents: z.header.article_count,
        metadata,
        main_page,
        derived_version,
        languages,
        illustration,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calver_from_zim_date_reformats() {
        assert_eq!(calver_from_zim_date("2026-08-20").unwrap(), "2026.08.20");
        assert_eq!(calver_from_zim_date("2020-11-05").unwrap(), "2020.11.5", "day unpadded");
        assert_eq!(calver_from_zim_date("2021-06-02").unwrap(), "2021.06.2");
        assert!(calver_from_zim_date("2026-8-20").is_err());
        assert!(calver_from_zim_date("2026-13-01").is_err());
        assert!(calver_from_zim_date("2026-08-00").is_err());
        assert!(calver_from_zim_date("2026-08").is_err());
        assert!(calver_from_zim_date("20260820").is_err());
    }

    #[test]
    fn compression_policy_media() {
        // Entropy-coded media: verbatim (ADR-0003: codecs save <0.1%).
        for m in ["image/webp", "image/png", "image/jpeg", "image/gif", "image/avif", "font/woff", "font/woff2", "application/font-woff2", "application/vnd.ms-fontobject", "video/webm", "video/mp4", "audio/ogg", "audio/mpeg", "application/ogg"] {
            assert_eq!(compression_for(m, true), Compression::None, "{m}");
        }
        // Not entropy-coded: plain zstd, never the text dictionary.
        for m in ["font/ttf", "font/otf", "application/x-font-ttf", "application/x-font-opentype"] {
            assert_eq!(compression_for(m, true), Compression::Zstd, "{m}");
            assert_eq!(compression_for(m, false), Compression::Zstd, "{m}");
        }
        // Text and SVG: the dictionary when the pack has one.
        for m in ["text/html", "text/css", "application/javascript", "image/svg+xml"] {
            assert_eq!(compression_for(m, true), Compression::ZstdDict, "{m}");
            assert_eq!(compression_for(m, false), Compression::Zstd, "{m}");
        }
    }

    #[test]
    fn supported_mime_scope() {
        for m in ["text/html", "text/css", "text/vtt", "image/webp", "image/svg+xml", "application/javascript", "font/woff2", "video/webm", "video/mp4", "application/ogg", "audio/mpeg"] {
            assert!(is_supported_mime(m), "{m}");
        }
        for m in ["application/pdf", "application/octet-stream+xapian", "application/zip"] {
            assert!(!is_supported_mime(m), "{m}");
        }
    }

    #[test]
    fn option_validation_uses_contract_enums() {
        let mut o = ConvertOptions {
            category: "reference".into(),
            min_ram_bytes: 2 * 1024 * 1024 * 1024,
            min_storage_bytes: 32 * 1024 * 1024 * 1024,
            arch: "any".into(),
            gpu: None,
            license_if_absent: None,
            attribution_if_absent: None,
            created_at: None,
            archive_uuid: None,
            sign_key: None,
            carry_dictionary_from: None,
            search_index: true,
            zstd_level: None,
            video: None,
        };
        assert!(o.validate().is_ok());

        o.category = "science".into();
        assert!(o.validate().unwrap_err().to_string().contains("--category"));
        o.category = "reference".into();

        // A retired board tier is no longer a hardware vocabulary anywhere.
        o.arch = "pi_5".into();
        let e = o.validate().unwrap_err().to_string();
        assert!(e.contains("--arch") && e.contains("pi_5"), "{e}");
        o.arch = "any".into();

        // A Deployment Profile is still a different axis.
        o.arch = "Kiosk".into();
        assert!(o.validate().is_err());
        o.arch = "any".into();

        // gpu is a closed set when present.
        o.gpu = Some("maybe".into());
        let e = o.validate().unwrap_err().to_string();
        assert!(e.contains("--gpu"), "{e}");
        o.gpu = Some("preferred".into());
        assert!(o.validate().is_ok());

        // A floor of zero gates nothing.
        o.min_ram_bytes = 0;
        let e = o.validate().unwrap_err().to_string();
        assert!(e.contains("--min-ram-bytes"), "{e}");
    }
}

#[cfg(test)]
mod search_tokenizer_tests {
    use super::search_tokenizer_for;

    #[test]
    fn every_language_gets_wax_bigram_16() {
        for l in [None, Some("en,fr"), Some("ar"), Some("zh"), Some("ja"), Some("ko"), Some("en,zh-Hans")] {
            assert_eq!(search_tokenizer_for(l), Ok("wax-bigram-16"), "{l:?}");
        }
    }
}
