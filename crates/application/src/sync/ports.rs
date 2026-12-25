use std::path::{Path, PathBuf};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rundrive_domain::{AccountId, DeltaPage, DeltaToken, ItemId, SyncItem, TransferId};

use crate::AppResult;
use crate::models::CancelToken;
use crate::ports::DownloadSink;
use crate::sync::models::LocalFileInfo;

/// Held for the duration of one sync run. Dropping it releases the gate.
pub trait SyncRunGuard: Send + Sync {}

/// Serializes runs and lets sign-out wait for an in-flight run to finish.
#[async_trait]
pub trait SyncRunGate: Send + Sync {
    async fn acquire(&self) -> Box<dyn SyncRunGuard>;

    /// Waits until no run holds the gate. Callers should request cancellation
    /// first so the run reaches its next boundary promptly.
    async fn wait_idle(&self);
}

/// The Graph surface the sync engine needs.
///
/// This is deliberately narrower than [`crate::ports::GraphGateway`]: a fake
/// sync gateway only has to implement delta paging and a content download.
#[async_trait]
pub trait SyncGateway: Send + Sync {
    /// Fetches one delta page.
    ///
    /// `cursor` is either `None` (start a full enumeration), a `nextLink`
    /// returned by a previous page, or a persisted `deltaLink`. The gateway
    /// treats it as opaque and validates it before sending a bearer token.
    async fn delta(
        &self,
        cursor: Option<&DeltaToken>,
        cancel: &CancelToken,
    ) -> AppResult<DeltaPage>;

    /// Streams one item's content into `sink`.
    async fn download_item(
        &self,
        item_id: &ItemId,
        sink: &mut dyn DownloadSink,
        cancel: &CancelToken,
    ) -> AppResult<u64>;
}

/// The persistent sync state.
///
/// Implementations may use SQLite or an in-memory map. The application only
/// depends on these operations, never on a database handle.
#[async_trait]
pub trait SyncStateStore: Send + Sync {
    /// Binds the state database to one account, one root, and one canonical
    /// local sync root.
    ///
    /// The first call initializes the binding. A different identity clears the
    /// items and the delta cursor (local files are untouched) and returns
    /// `true`.
    async fn ensure_identity(
        &self,
        account_id: &AccountId,
        root_id: &ItemId,
        local_root: &Path,
    ) -> AppResult<bool>;

    async fn load_cursor(&self) -> AppResult<Option<DeltaToken>>;

    async fn save_cursor(&self, cursor: &DeltaToken) -> AppResult<()>;

    async fn clear_cursor(&self) -> AppResult<()>;

    /// Starts a full rescan caused by `410 Gone`: clears the cursor and records
    /// a durable pending marker until [`finish_resync`](Self::finish_resync).
    async fn begin_resync(&self) -> AppResult<()>;

    async fn resync_pending(&self) -> AppResult<bool>;

    /// Completes a rescan: saves the new delta cursor and clears the pending
    /// marker in one transaction.
    async fn finish_resync(&self, cursor: &DeltaToken) -> AppResult<()>;

    /// Applies one delta page transactionally.
    ///
    /// `root_id` is the configured drive root. A new non-root item whose
    /// `parentReference` is missing stays an orphan (`parent_id = NULL`) and is
    /// reported by the planner; it is never guessed into the root. An update
    /// whose delta entry omits the parent keeps the stored parent.
    async fn apply_page(&self, page: &DeltaPage, root_id: &ItemId) -> AppResult<()>;

    /// Tombstones live rows whose ids were not returned by a complete rescan.
    ///
    /// Used only after a `410 Gone` resync has finished enumerating the drive;
    /// an initial enumeration never treats "not seen" as deleted. Local files
    /// are never touched.
    async fn tombstone_unseen(&self, seen: &[ItemId]) -> AppResult<u32>;

    /// Loads the complete state snapshot used by the pure planner.
    async fn load_items(&self) -> AppResult<Vec<SyncItem>>;

    /// Marks a directory ready only if the row still has `expected` revision.
    /// Returns `false` when the row changed meanwhile.
    async fn mark_dir_ready_if_revision(&self, id: &ItemId, expected: &str) -> AppResult<bool>;

    /// Marks a file downloaded only if the row still has `expected` revision.
    /// Returns `false` when the row changed meanwhile.
    async fn mark_downloaded_if_revision(
        &self,
        id: &ItemId,
        expected: &str,
        size: u64,
        mtime: DateTime<Utc>,
        path: &str,
        local_hash: &str,
    ) -> AppResult<bool>;

    /// Increments the 404 counter for a row and returns the new count.
    /// `0` means the row changed or is already deleted.
    async fn record_not_found_if_revision(&self, id: &ItemId, expected: &str) -> AppResult<u32>;

    /// Records a tombstone after repeated 404s. The local file is untouched.
    async fn mark_missing_if_revision(&self, id: &ItemId, expected: &str) -> AppResult<bool>;

    /// Records a per-item failure without failing the whole run.
    async fn mark_failed(&self, id: &ItemId, error: &str) -> AppResult<()>;

    /// Records a failure only if the row still has `expected` revision.
    /// Returns `false` when the row changed or was deleted meanwhile.
    async fn mark_failed_if_revision(
        &self,
        id: &ItemId,
        expected: &str,
        error: &str,
    ) -> AppResult<bool>;
}

/// The local filesystem operations the mirror needs.
///
/// The existing [`crate::ports::LocalFileStore`] remains responsible for
/// transfer sources and sinks; this port adds the directory and metadata
/// operations that are specific to sync.
#[async_trait]
pub trait SyncLocalStore: Send + Sync {
    /// Creates the configured sync root before it is canonicalized.
    async fn create_root_dir(&self, path: &Path) -> AppResult<()>;

    async fn create_dir_all(&self, root: &Path, path: &Path) -> AppResult<()>;

    /// Resolves the trusted root itself. Sync paths are resolved beneath it by
    /// the implementation.
    async fn canonicalize(&self, path: &Path) -> AppResult<PathBuf>;

    async fn read_dir_names(&self, root: &Path, path: &Path) -> AppResult<Vec<String>>;

    async fn write_file(&self, root: &Path, path: &Path, contents: &[u8]) -> AppResult<()>;

    async fn is_symlink(&self, root: &Path, path: &Path) -> AppResult<bool>;

    async fn metadata(&self, root: &Path, path: &Path) -> AppResult<Option<LocalFileInfo>>;

    /// BLAKE3 of the file contents, used only for local identity.
    async fn hash_file(&self, root: &Path, path: &Path) -> AppResult<String>;

    /// Creates a staging file beneath `root`; the returned sink renames it into
    /// place with directory-relative operations.
    async fn create_sink(
        &self,
        root: &Path,
        path: &Path,
        transfer_id: &TransferId,
    ) -> AppResult<Box<dyn DownloadSink>>;

    async fn rename(&self, root: &Path, from: &Path, to: &Path) -> AppResult<()>;

    async fn remove_file(&self, root: &Path, path: &Path) -> AppResult<()>;

    async fn set_mtime(&self, root: &Path, path: &Path, mtime: DateTime<Utc>) -> AppResult<()>;
}
