use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::model::{
    Decision, ItemFilter, ItemId, ItemKind, ItemState, JobId, JobKind, JobOptions, JobState,
    Settings,
};
use crate::paths::{wire_path, wire_paths};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub id: u64,
    pub cmd: Command,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum Command {
    Hello {
        client: String,
        version: String,
    },
    AddJob {
        kind: JobKind,
        #[serde(with = "wire_paths")]
        sources: Vec<PathBuf>,
        #[serde(with = "wire_path")]
        dest: PathBuf,
        options: Option<JobOptions>,
    },
    Pause {
        job: JobId,
    },
    Resume {
        job: JobId,
    },
    RetryNow {
        job: JobId,
    },
    StartNow {
        job: JobId,
    },
    Cancel {
        job: JobId,
    },
    RetryFailed {
        job: JobId,
    },
    Remove {
        job: JobId,
    },
    PauseAll,
    ResumeAll,
    ListJobs,
    Items {
        job: JobId,
        filter: ItemFilter,
        offset: u64,
        limit: u64,
    },
    Resolve {
        job: JobId,
        target: ResolveTarget,
        decision: Decision,
    },
    GetSettings,
    SetSettings {
        settings: Settings,
    },
    Subscribe,
    Shutdown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum ResolveTarget {
    Item { item: ItemId },
    AllConflicts,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum Response {
    Ok { id: u64, result: Reply },
    Err { id: u64, error: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum Reply {
    Hello { version: String },
    JobAdded { job: JobId },
    Jobs { jobs: Vec<JobSummary> },
    Items { items: Vec<ItemView>, total: u64 },
    Settings { settings: Settings },
    Done,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobSummary {
    pub id: JobId,
    pub kind: JobKind,
    #[serde(with = "wire_paths")]
    pub sources: Vec<PathBuf>,
    #[serde(with = "wire_path")]
    pub dest: PathBuf,
    pub state: JobState,
    pub scan_done: bool,
    pub files_total: u64,
    pub bytes_total: u64,
    pub files_done: u64,
    pub bytes_done: u64,
    pub files_failed: u64,
    pub conflicts: u64,
    pub rate: u64,
    pub eta_secs: Option<u64>,
    pub io: Option<IoSample>,
    pub active: Vec<ActiveFile>,
    pub created_at: i64,
    pub finished_at: Option<i64>,
}

/// What the running job's reads and writes did in the last window: bytes per second and how long each operation took.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IoSample {
    /// Unix milliseconds at which the window closed; a new value means a new sample.
    pub at: i64,
    pub read_bytes_per_sec: u64,
    pub write_bytes_per_sec: u64,
    /// `None` when no read finished in the window.
    pub read_ms: Option<Latency>,
    /// `None` when no write finished in the window.
    pub write_ms: Option<Latency>,
}

/// Milliseconds one read or write operation took: the average, the quickest and the slowest in the window.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Latency {
    pub avg_ms: f64,
    pub min_ms: f64,
    pub max_ms: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveFile {
    pub item: ItemId,
    pub name: String,
    pub size: u64,
    pub done: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemView {
    pub id: ItemId,
    #[serde(with = "wire_path")]
    pub rel: PathBuf,
    pub kind: ItemKind,
    pub size: u64,
    pub state: ItemState,
    pub error: Option<String>,
    pub existing: Option<Existing>,
    pub src_mtime: i64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Existing {
    pub size: u64,
    pub mtime: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum Event {
    Job { job: JobSummary },
    JobRemoved { job: JobId },
    Conflict { job: JobId, item: ItemView },
    Settings { settings: Settings },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventLine {
    pub event: Event,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ServerLine {
    Event(Box<EventLine>),
    Response(Response),
}
