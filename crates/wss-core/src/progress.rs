//! Live progress and stopping, for a front end that shows a conversion as it
//! happens (the desktop app's capture screen).
//!
//! The command line converts silently and needs none of this, so it passes
//! [`Silent`]. A window passes its own [`Observer`]: every event is a plain
//! `Serialize` value it can forward as it is, and [`Observer::cancelled`] is
//! asked between pages, so "Stop" takes effect within one request.
//!
//! Events describe what happened; they never decide anything. A conversion
//! observed or not writes the same bytes (tested).

use serde::Serialize;

/// The steps of a conversion, in order. Not every source has every step: a
/// website is captured, a folder or a book is read, and only a website has
/// its links pointed at the pack afterwards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Reading robots.txt and the start page's site rules.
    Checking,
    /// Fetching pages and the files they need (websites).
    Capturing,
    /// Reading a file or folder source (folder, EPUB, PDF, ZIM).
    Reading,
    /// Pointing every captured link at its place in the pack (websites).
    Linking,
    /// Making videos smaller, when asked for.
    Videos,
    /// Compressing, indexing for search and writing the pack.
    Building,
}

/// What happened to one URL the crawl took off its queue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Fetch {
    /// Stored in the pack at `path`.
    Captured { path: String, mime: String, bytes: u64 },
    /// Fetched, but it was the same content as a page already stored (a
    /// redirect to it, or a second address for it).
    Duplicate { path: String },
    /// Not stored; `reason` is the plain words also written to the report.
    Skipped { reason: String },
}

/// One thing a front end can show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    Phase { phase: Phase },
    /// One URL done. `done` counts URLs taken off the queue so far, `queued`
    /// the ones still waiting.
    Fetched { url: String, depth: usize, done: u64, queued: u64, result: Fetch },
    /// The crawl reached its page limit with `left` URLs still queued.
    LimitReached { limit: usize, left: u64 },
    /// Entries written while building (sent every few hundred entries and at
    /// the end), out of `total` staged.
    Built { written: u64, total: u64 },
    /// Items of a file read so far, out of `total` (a ZIM's directory).
    Read { done: u64, total: u64 },
    /// Videos made smaller so far (or kept), out of `total`.
    Videos { done: u64, total: u64 },
    /// A kept capture goes on from where it stopped: `captured` files were
    /// already saved and `queued` addresses are still waiting.
    Resumed { captured: u64, queued: u64 },
}

/// Receives events and answers "should I stop?".
pub trait Observer: Sync {
    fn event(&self, e: Event);
    /// Asked between pages and between building steps. Answering `true`
    /// ends the conversion with [`Cancelled`]; nothing is left at the
    /// output path.
    fn cancelled(&self) -> bool {
        false
    }
}

/// The observer for callers that want neither events nor stopping.
pub struct Silent;

impl Observer for Silent {
    fn event(&self, _: Event) {}
}

/// The error a stopped conversion ends with, so a front end can tell "you
/// stopped it" from "it failed".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("stopped before it finished; nothing was written")
    }
}

impl std::error::Error for Cancelled {}

/// Bail with [`Cancelled`] when the observer asks to stop.
pub fn check(obs: &dyn Observer) -> anyhow::Result<()> {
    if obs.cancelled() {
        return Err(Cancelled.into());
    }
    Ok(())
}

/// Whether `e` (anywhere in its chain) is a [`Cancelled`].
pub fn is_cancelled(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.downcast_ref::<Cancelled>().is_some())
}
