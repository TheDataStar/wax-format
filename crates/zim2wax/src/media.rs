//! Making videos smaller, by re-encoding them with `ffmpeg`.
//!
//! Optional, and off unless asked for: by default audio and video are carried
//! exactly as they are (see [`crate::convert::is_media_mime`]). When asked,
//! each WebM or MP4 video is re-encoded no taller than
//! [`VideoShrink::max_height`] in the same container, so its path, its type
//! and every link to it stay the same:
//!
//! * `video/webm`: VP9 video, Opus sound.
//! * `video/mp4`: H.264 video, AAC sound, the index moved to the front so a
//!   player can start before the whole file arrives.
//!
//! The smaller copy is kept only when it really is smaller; otherwise the
//! original stays. Other video kinds and all sound files are left as they
//! are. A video `ffmpeg` cannot read keeps its original too, and is counted
//! as `transcode_failed` (contract §11), never dropped.
//!
//! Output is made bit-exact (no encoder name, date or metadata written, one
//! thread per encoder), so the same video and the same `ffmpeg` give the same
//! bytes, which keeps builds reproducible and an unchanged source from
//! looking changed when a pack is captured again.
//!
//! `ffmpeg` is not bundled: it is found as `$WSS_FFMPEG`, else on `PATH`.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The height chosen when a person asks for smaller videos (2026-12-05,
/// under delegation): 480 lines plays well on a phone and is about a fifth of
/// the data of 1080p, which is what decides how many people a box's radio
/// can serve at once (`docs/base-addons-admin.md`).
pub const DEFAULT_MAX_HEIGHT: u32 = 480;

/// How to make videos smaller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoShrink {
    /// No video comes out taller than this; shorter ones keep their size.
    pub max_height: u32,
    /// The `ffmpeg` program.
    pub ffmpeg: PathBuf,
}

/// What happened to one video.
#[derive(Debug)]
pub enum Shrunk {
    /// A smaller copy, in a temporary file removed when this is dropped.
    Smaller(tempfile::NamedTempFile),
    /// Kept as it was: not a kind that is re-encoded, or the copy was not
    /// smaller.
    Kept,
    /// `ffmpeg` could not re-encode it; the original is kept.
    Failed(String),
}

/// `$WSS_FFMPEG`, else `ffmpeg` on `PATH`, if it runs.
pub fn find_ffmpeg() -> Option<PathBuf> {
    let candidate = std::env::var_os("WSS_FFMPEG").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("ffmpeg"));
    let ok = Command::new(&candidate)
        .arg("-version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    ok.then_some(candidate)
}

/// Whether `bare` (a lower-case mime type without parameters) is a video this
/// module re-encodes.
pub fn is_shrinkable(bare: &str) -> bool {
    matches!(bare, "video/webm" | "video/mp4")
}

impl VideoShrink {
    /// With [`DEFAULT_MAX_HEIGHT`] and the `ffmpeg` [`find_ffmpeg`] finds.
    pub fn with_found_ffmpeg() -> Option<Self> {
        find_ffmpeg().map(|ffmpeg| VideoShrink { max_height: DEFAULT_MAX_HEIGHT, ffmpeg })
    }

    /// Re-encode the video at `input` (of type `bare`) into a temporary file
    /// in `tmp_dir`.
    pub fn shrink(&self, input: &Path, bare: &str, tmp_dir: &Path) -> Shrunk {
        if !is_shrinkable(bare) {
            return Shrunk::Kept;
        }
        let ext = if bare == "video/webm" { ".webm" } else { ".mp4" };
        let out = match tempfile::Builder::new().prefix("shrink").suffix(ext).tempfile_in(tmp_dir) {
            Ok(f) => f,
            Err(e) => return Shrunk::Failed(format!("no room for the smaller copy: {e}")),
        };
        let scale = format!("scale=-2:'min({},ih)'", self.max_height);
        let mut cmd = Command::new(&self.ffmpeg);
        cmd.args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y", "-i"])
            .arg(input)
            .args(["-map", "0:v:0", "-map", "0:a:0?", "-map_metadata", "-1", "-map_chapters", "-1"])
            .args(["-fflags", "+bitexact", "-flags:v", "+bitexact", "-flags:a", "+bitexact"])
            .args(["-vf", &scale, "-pix_fmt", "yuv420p", "-threads", "1"]);
        if bare == "video/webm" {
            cmd.args(["-c:v", "libvpx-vp9", "-crf", "36", "-b:v", "0", "-row-mt", "0", "-deadline", "good", "-cpu-used", "2"])
                .args(["-c:a", "libopus", "-b:a", "64k", "-f", "webm"]);
        } else {
            cmd.args(["-c:v", "libx264", "-crf", "26", "-preset", "medium", "-profile:v", "main"])
                .args(["-c:a", "aac", "-b:a", "96k", "-movflags", "+faststart", "-f", "mp4"]);
        }
        cmd.arg(out.path());
        let result = cmd.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped()).output();
        let output = match result {
            Ok(o) => o,
            Err(e) => return Shrunk::Failed(format!("could not run {}: {e}", self.ffmpeg.display())),
        };
        if !output.status.success() {
            let why = String::from_utf8_lossy(&output.stderr);
            let why = why.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("ffmpeg failed").trim();
            return Shrunk::Failed(why.chars().take(200).collect());
        }
        let before = std::fs::metadata(input).map(|m| m.len()).unwrap_or(0);
        let after = std::fs::metadata(out.path()).map(|m| m.len()).unwrap_or(u64::MAX);
        if after == 0 || after >= before {
            return Shrunk::Kept;
        }
        Shrunk::Smaller(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_webm_and_mp4_are_reencoded() {
        assert!(is_shrinkable("video/webm") && is_shrinkable("video/mp4"));
        for m in ["video/ogg", "video/quicktime", "audio/ogg", "audio/mpeg", "image/png"] {
            assert!(!is_shrinkable(m), "{m}");
        }
        let s = VideoShrink { max_height: 480, ffmpeg: "ffmpeg".into() };
        let d = tempfile::tempdir().unwrap();
        assert!(matches!(s.shrink(Path::new("/nonexistent.ogv"), "video/ogg", d.path()), Shrunk::Kept));
    }
}
