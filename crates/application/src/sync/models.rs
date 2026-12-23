use chrono::{DateTime, Utc};

/// Metadata read from a local path by the sync engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalFileInfo {
    pub size: u64,
    pub mtime: DateTime<Utc>,
    pub is_dir: bool,
}

/// What one `run_once` call did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SyncReport {
    /// Files downloaded and committed.
    pub downloaded: usize,
    /// Directories created.
    pub dirs_created: usize,
    /// Existing local paths preserved as `.pre-sync-*` copies.
    pub backed_up: usize,
    /// Rows that could not be planned (orphan, cycle, missing name).
    pub faults: usize,
    /// Files that were planned but failed during download.
    pub failed: usize,
    /// Items tombstoned after repeated 404s (local files are kept).
    pub tombstoned: usize,
    /// True when a `410 Gone` forced a full delta rescan.
    pub resynced: bool,
    /// True when the account or sync root changed and the local state was reset.
    pub state_reset: bool,
    /// Steps left for the next run because of the per-run limit.
    pub deferred: usize,
}

impl SyncReport {
    pub fn is_clean(&self) -> bool {
        self.faults == 0 && self.failed == 0
    }
}

/// Bounds for one sync run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncOptions {
    /// Maximum number of mirror steps executed in one run.
    pub max_steps: usize,
}

impl Default for SyncOptions {
    fn default() -> Self {
        Self { max_steps: 1_000 }
    }
}

impl SyncOptions {
    pub fn new(max_steps: usize) -> Self {
        Self {
            max_steps: max_steps.max(1),
        }
    }
}
