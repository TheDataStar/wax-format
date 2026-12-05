//! A build running in the background, and what the window polls to show it.
//!
//! The window asks [`Job::snapshot`] a few times a second with the last row
//! number it has, and gets the counters plus only the newer rows, so a crawl
//! of thousands of pages never sends the whole list twice. Rows past
//! [`KEPT_ROWS`] are dropped from memory (the full account is the import
//! report written beside the pack).

use serde::Serialize;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use wss_core::progress::{Event, Fetch, Observer, Phase};

use crate::project::{now, BuildSummary};

/// Rows kept for the live list.
pub const KEPT_ROWS: usize = 500;
/// Rows sent in one snapshot.
pub const ROWS_PER_SNAPSHOT: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Running,
    Done,
    Failed,
    Stopped,
}

/// One URL (or file) in the live list.
#[derive(Debug, Clone, Serialize)]
pub struct Row {
    pub seq: u64,
    pub url: String,
    pub depth: usize,
    #[serde(flatten)]
    pub result: Fetch,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Counts {
    /// URLs taken off the queue.
    pub done: u64,
    /// URLs still waiting.
    pub queued: u64,
    pub captured: u64,
    pub duplicates: u64,
    pub skipped: u64,
    /// Bytes fetched and stored.
    pub bytes: u64,
    /// Pages (HTML) among the captured.
    pub pages: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct LimitHit {
    pub limit: usize,
    pub left: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Snapshot {
    pub id: String,
    pub project: String,
    pub status: JobStatus,
    pub phase: Option<Phase>,
    pub started_at: u64,
    pub finished_at: Option<u64>,
    pub counts: Counts,
    pub built: Option<(u64, u64)>,
    /// Items of a file read so far (a ZIM's directory), out of how many.
    pub read: Option<(u64, u64)>,
    /// Videos made smaller so far, out of how many.
    pub videos: Option<(u64, u64)>,
    pub limit: Option<LimitHit>,
    /// Files already saved when this capture went on from where an earlier
    /// one stopped.
    pub resumed: Option<u64>,
    pub rows: Vec<Row>,
    /// The newest row number; pass it back as `since`.
    pub last_seq: u64,
    pub error: Option<String>,
    pub summary: Option<BuildSummary>,
}

struct State {
    status: JobStatus,
    phase: Option<Phase>,
    finished_at: Option<u64>,
    counts: Counts,
    built: Option<(u64, u64)>,
    read: Option<(u64, u64)>,
    videos: Option<(u64, u64)>,
    limit: Option<LimitHit>,
    resumed: Option<u64>,
    rows: VecDeque<Row>,
    seq: u64,
    error: Option<String>,
    summary: Option<BuildSummary>,
}

pub struct Job {
    pub id: String,
    pub project: String,
    pub started_at: u64,
    cancel: AtomicBool,
    state: Mutex<State>,
}

impl Job {
    pub fn new(id: String, project: String) -> Job {
        Job {
            id,
            project,
            started_at: now(),
            cancel: AtomicBool::new(false),
            state: Mutex::new(State {
                status: JobStatus::Running,
                phase: None,
                finished_at: None,
                counts: Counts::default(),
                built: None,
                read: None,
                videos: None,
                limit: None,
                resumed: None,
                rows: VecDeque::new(),
                seq: 0,
                error: None,
                summary: None,
            }),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn stop(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    pub fn is_running(&self) -> bool {
        self.state().status == JobStatus::Running
    }

    pub fn source_bytes(&self) -> u64 {
        self.state().counts.bytes
    }

    pub fn finish(&self, status: JobStatus, error: Option<String>, summary: Option<BuildSummary>) {
        let mut s = self.state();
        s.status = status;
        s.error = error;
        s.summary = summary;
        s.finished_at = Some(now());
    }

    pub fn snapshot(&self, since: u64) -> Snapshot {
        let s = self.state();
        Snapshot {
            id: self.id.clone(),
            project: self.project.clone(),
            status: s.status,
            phase: s.phase,
            started_at: self.started_at,
            finished_at: s.finished_at,
            counts: s.counts.clone(),
            built: s.built,
            read: s.read,
            videos: s.videos,
            limit: s.limit.clone(),
            resumed: s.resumed,
            rows: s.rows.iter().filter(|r| r.seq > since).take(ROWS_PER_SNAPSHOT).cloned().collect(),
            last_seq: s.seq,
            error: s.error.clone(),
            summary: s.summary.clone(),
        }
    }
}

fn is_page(mime: &str) -> bool {
    let m = mime.split(';').next().unwrap_or("").trim();
    m == "text/html" || m == "application/xhtml+xml"
}

impl Observer for Job {
    fn event(&self, e: Event) {
        let mut s = self.state();
        match e {
            Event::Phase { phase } => s.phase = Some(phase),
            Event::LimitReached { limit, left } => s.limit = Some(LimitHit { limit, left }),
            Event::Built { written, total } => s.built = Some((written, total)),
            Event::Videos { done, total } => s.videos = Some((done, total)),
            Event::Read { done, total } => s.read = Some((done, total)),
            Event::Resumed { captured, queued } => {
                s.resumed = Some(captured);
                s.counts.captured = captured;
                s.counts.queued = queued;
            }
            Event::Fetched { url, depth, done, queued, result } => {
                s.counts.done = done;
                s.counts.queued = queued;
                match &result {
                    Fetch::Captured { mime, bytes, .. } => {
                        s.counts.captured += 1;
                        s.counts.bytes += bytes;
                        if is_page(mime) {
                            s.counts.pages += 1;
                        }
                    }
                    Fetch::Duplicate { .. } => s.counts.duplicates += 1,
                    Fetch::Skipped { .. } => s.counts.skipped += 1,
                }
                s.seq += 1;
                let seq = s.seq;
                s.rows.push_back(Row { seq, url, depth, result });
                while s.rows.len() > KEPT_ROWS {
                    s.rows.pop_front();
                }
            }
        }
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }
}
