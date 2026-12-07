use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct JobId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ItemId(pub i64);

impl fmt::Display for JobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl fmt::Display for ItemId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    Copy,
    Move,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitReason {
    DestinationUnreachable,
    SourceUnreachable,
    DestinationChanged,
    DiskFull,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum JobState {
    Queued,
    Running,
    Paused,
    Waiting {
        reason: WaitReason,
        since: i64,
        retry_at: i64,
    },
    Done,
    DoneWithErrors,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobEvent {
    Schedule,
    Pause,
    Resume,
    Wait {
        reason: WaitReason,
        now: i64,
        retry_at: i64,
    },
    ProbePassed,
    Finish {
        any_failed: bool,
    },
    Cancel,
    RetryFailed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadTransition(pub String);

impl fmt::Display for BadTransition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BadTransition {}

impl JobState {
    /// The one place that decides which job state follows which event.
    pub fn on(self, event: JobEvent) -> Result<JobState, BadTransition> {
        use JobEvent as E;
        use JobState as S;
        let next = match (self, event) {
            (S::Queued, E::Schedule) => S::Running,
            (S::Queued | S::Running | S::Waiting { .. }, E::Pause) => S::Paused,
            (S::Paused, E::Resume) => S::Queued,
            (
                S::Queued | S::Running | S::Waiting { .. },
                E::Wait {
                    reason,
                    now,
                    retry_at,
                },
            ) => S::Waiting {
                reason,
                since: match self {
                    S::Waiting { since, .. } => since,
                    _ => now,
                },
                retry_at,
            },
            (S::Waiting { .. }, E::ProbePassed) => S::Running,
            (S::Running, E::Finish { any_failed }) => {
                if any_failed {
                    S::DoneWithErrors
                } else {
                    S::Done
                }
            }
            (S::Queued | S::Running | S::Paused | S::Waiting { .. }, E::Cancel) => S::Cancelled,
            (S::DoneWithErrors, E::RetryFailed) => S::Queued,
            _ => {
                return Err(BadTransition(format!(
                    "a {} job cannot take {event:?}",
                    self.name()
                )));
            }
        };
        Ok(next)
    }

    pub fn name(self) -> &'static str {
        match self {
            JobState::Queued => "queued",
            JobState::Running => "running",
            JobState::Paused => "paused",
            JobState::Waiting { .. } => "waiting",
            JobState::Done => "done",
            JobState::DoneWithErrors => "done with errors",
            JobState::Cancelled => "cancelled",
        }
    }

    pub fn is_finished(self) -> bool {
        matches!(
            self,
            JobState::Done | JobState::DoneWithErrors | JobState::Cancelled
        )
    }

    pub fn is_unfinished_work(self) -> bool {
        matches!(
            self,
            JobState::Queued | JobState::Running | JobState::Waiting { .. }
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    File,
    Dir,
    Symlink,
}

impl ItemKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ItemKind::File => "file",
            ItemKind::Dir => "dir",
            ItemKind::Symlink => "symlink",
        }
    }

    pub fn parse(text: &str) -> Option<ItemKind> {
        Some(match text {
            "file" => ItemKind::File,
            "dir" => ItemKind::Dir,
            "symlink" => ItemKind::Symlink,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemState {
    Pending,
    Copying,
    Conflict,
    Verifying,
    Done,
    SourceDeleted,
    Skipped,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemEvent {
    Start,
    FoundConflict,
    Decided { copy: bool },
    BeginVerify,
    Complete,
    DeleteSource,
    GiveUp,
    Skip,
    RetryFailed,
}

impl ItemState {
    pub const ALL: [ItemState; 8] = [
        ItemState::Pending,
        ItemState::Copying,
        ItemState::Conflict,
        ItemState::Verifying,
        ItemState::Done,
        ItemState::SourceDeleted,
        ItemState::Skipped,
        ItemState::Failed,
    ];

    /// The one place that decides which item state follows which event.
    pub fn on(self, event: ItemEvent) -> Result<ItemState, BadTransition> {
        use ItemEvent as E;
        use ItemState as S;
        let next = match (self, event) {
            (S::Pending, E::Start) => S::Copying,
            (S::Pending | S::Copying, E::FoundConflict) => S::Conflict,
            (S::Conflict, E::Decided { copy: true }) => S::Copying,
            (S::Conflict, E::Decided { copy: false }) => S::Skipped,
            (S::Copying, E::BeginVerify) => S::Verifying,
            (S::Copying | S::Verifying, E::Complete) => S::Done,
            (S::Done, E::DeleteSource) => S::SourceDeleted,
            (S::Pending | S::Copying | S::Verifying, E::GiveUp) => S::Failed,
            (S::Pending | S::Conflict, E::Skip) => S::Skipped,
            (S::Failed, E::RetryFailed) => S::Pending,
            _ => {
                return Err(BadTransition(format!(
                    "a {} item cannot take {event:?}",
                    self.as_str()
                )));
            }
        };
        Ok(next)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ItemState::Pending => "pending",
            ItemState::Copying => "copying",
            ItemState::Conflict => "conflict",
            ItemState::Verifying => "verifying",
            ItemState::Done => "done",
            ItemState::SourceDeleted => "source_deleted",
            ItemState::Skipped => "skipped",
            ItemState::Failed => "failed",
        }
    }

    pub fn parse(text: &str) -> Option<ItemState> {
        ItemState::ALL.into_iter().find(|s| s.as_str() == text)
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            ItemState::Done | ItemState::SourceDeleted | ItemState::Skipped | ItemState::Failed
        )
    }

    pub fn is_processed(self) -> bool {
        matches!(
            self,
            ItemState::Done | ItemState::SourceDeleted | ItemState::Skipped
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Overwrite,
    Skip,
    KeepBoth,
    OverwriteIfNewer,
}

impl Decision {
    pub fn as_str(self) -> &'static str {
        match self {
            Decision::Overwrite => "overwrite",
            Decision::Skip => "skip",
            Decision::KeepBoth => "keep_both",
            Decision::OverwriteIfNewer => "overwrite_if_newer",
        }
    }

    pub fn parse(text: &str) -> Option<Decision> {
        Some(match text {
            "overwrite" => Decision::Overwrite,
            "skip" => Decision::Skip,
            "keep_both" => Decision::KeepBoth,
            "overwrite_if_newer" => Decision::OverwriteIfNewer,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verify {
    Size,
    Hash,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobOptions {
    pub verify: Verify,
    pub on_conflict: Option<Decision>,
    #[serde(default = "enabled")]
    pub skip_identical: bool,
}

fn enabled() -> bool {
    true
}

impl JobOptions {
    pub fn default_for(kind: JobKind, settings: &Settings) -> JobOptions {
        JobOptions {
            verify: match kind {
                JobKind::Copy => settings.verify_copies,
                JobKind::Move => Verify::Hash,
            },
            on_conflict: None,
            skip_identical: settings.skip_identical,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub small_workers: u32,
    pub large_workers: u32,
    pub bandwidth_limit: Option<u64>,
    pub verify_copies: Verify,
    pub notify_on_finish: bool,
    #[serde(default = "enabled")]
    pub skip_identical: bool,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            small_workers: 32,
            large_workers: 2,
            bandwidth_limit: None,
            verify_copies: Verify::Size,
            notify_on_finish: true,
            skip_identical: true,
        }
    }
}

/// One entry under a source root, as stored in the journal.
#[derive(Debug, Clone)]
pub struct Item {
    pub id: ItemId,
    pub job: JobId,
    pub root_idx: u32,
    pub rel: PathBuf,
    pub kind: ItemKind,
    pub size: u64,
    pub mtime_ns: i64,
    pub state: ItemState,
    pub bytes_done: u64,
    pub dest_rel: Option<PathBuf>,
    pub decision: Option<Decision>,
    pub attempts: u32,
    pub error: Option<String>,
    pub hash: Option<[u8; 16]>,
}

/// An item found by the scanner, before the journal gave it an id.
#[derive(Debug, Clone)]
pub struct ScannedItem {
    pub root_idx: u32,
    pub rel: PathBuf,
    pub kind: ItemKind,
    pub size: u64,
    pub mtime_ns: i64,
    pub failure: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemFilter {
    All,
    Conflicts,
    Failed,
    Active,
}
