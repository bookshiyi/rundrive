use async_trait::async_trait;
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use rundrive_domain::{
    AccountId, AppError, DeltaToken, ItemId, ItemName, MirrorStep, PendingDir, PendingFile,
    SyncItem, SyncItemKind, TransferId, backup_name, plan_mirror,
};

use crate::AppResult;
use crate::models::CancelToken;
use crate::ports::Clock;
use crate::sync::models::{SyncOptions, SyncReport};
use crate::sync::ports::{SyncGateway, SyncLocalStore, SyncRunGate, SyncRunGuard, SyncStateStore};

/// S0 read-only mirror engine.
///
/// The engine owns no UI and no HTTP client. It walks the Graph delta feed,
/// applies pages to the state store, plans mirror steps with the pure planner,
/// and executes them against a local root.
pub struct SyncEngine {
    gateway: Arc<dyn SyncGateway>,
    store: Arc<dyn SyncStateStore>,
    local: Arc<dyn SyncLocalStore>,
    clock: Arc<dyn Clock>,
    options: SyncOptions,
    cancel: Arc<Mutex<CancelToken>>,
    running: AtomicBool,
    generation: AtomicU64,
    signing_out: AtomicBool,
    gate: Arc<dyn SyncRunGate>,
}

impl SyncEngine {
    pub fn new(
        gateway: Arc<dyn SyncGateway>,
        store: Arc<dyn SyncStateStore>,
        local: Arc<dyn SyncLocalStore>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            gateway,
            store,
            local,
            clock,
            options: SyncOptions::default(),
            cancel: Arc::new(Mutex::new(CancelToken::new())),
            running: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            signing_out: AtomicBool::new(false),
            gate: Arc::new(NoopGate),
        }
    }

    pub fn with_options(mut self, options: SyncOptions) -> Self {
        self.options = options;
        self
    }

    pub fn with_gate(mut self, gate: Arc<dyn SyncRunGate>) -> Self {
        self.gate = gate;
        self
    }

    /// Requests cancellation of the current run. A new run starts uncancelled.
    pub fn cancel(&self) {
        if let Ok(token) = self.cancel.lock() {
            token.cancel();
        }
    }

    /// Cancels and waits for the current run to leave the gate.
    pub async fn cancel_and_wait(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.cancel();
        self.gate.wait_idle().await;
    }

    /// Starts a sign-out barrier: new runs are rejected, the current run is
    /// cancelled, and the returned guard holds the gate until credentials have
    /// been cleared. Dropping the guard re-opens the engine.
    pub async fn begin_sign_out(&self) -> SyncSignOutGuard<'_> {
        self.signing_out.store(true, Ordering::Release);
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.cancel();
        let guard = self.gate.acquire().await;
        SyncSignOutGuard {
            engine: self,
            _guard: guard,
        }
    }

    fn is_stale(&self, token: &CancelToken, generation: u64) -> bool {
        token.is_cancelled() || self.generation.load(Ordering::Acquire) != generation
    }

    /// Runs one delta pass followed by one bounded mirror pass.
    ///
    /// `root_id` is the Graph id of the drive root. Subtree delta is a later
    /// endpoint; S0 always enumerates the whole drive. `local_root` is the local
    /// directory that mirrors it.
    pub async fn run_once(
        &self,
        account_id: &AccountId,
        root_id: &ItemId,
        local_root: &Path,
    ) -> AppResult<SyncReport> {
        if !local_root.is_absolute()
            || local_root
                .components()
                .any(|component| matches!(component, Component::ParentDir))
        {
            return Err(AppError::Configuration(
                "the sync root must be an absolute path without `..`".to_string(),
            ));
        }
        if local_root.parent().is_none() {
            return Err(AppError::Configuration(
                "refusing to use the filesystem root as the sync root".to_string(),
            ));
        }
        let generation = self.generation.load(Ordering::Acquire);
        let was_signing_out = self.signing_out.load(Ordering::Acquire);
        if self
            .running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(AppError::Busy {
                retry_after_secs: None,
            });
        }
        let _running = RunningGuard(&self.running);
        let _run_guard = self.gate.acquire().await;
        if was_signing_out || self.generation.load(Ordering::Acquire) != generation {
            return Err(AppError::Cancelled);
        }

        let token = CancelToken::new();
        if let Ok(mut current) = self.cancel.lock() {
            *current = token.clone();
        }

        std::fs::create_dir_all(local_root).map_err(|error| {
            AppError::Io(format!(
                "could not create the sync root {}: {error}",
                local_root.display()
            ))
        })?;
        let canonical_root = self.local.canonicalize(local_root).await?;
        if canonical_root.parent().is_none() {
            return Err(AppError::Configuration(
                "refusing to use the filesystem root as the sync root".to_string(),
            ));
        }
        if let Some(home) = std::env::var_os("HOME")
            && let Ok(home) = self.local.canonicalize(Path::new(&home)).await
            && canonical_root == home
        {
            return Err(AppError::Configuration(
                "refusing to use the home directory as the sync root".to_string(),
            ));
        }
        let local_root = canonical_root.as_path();
        let entries = self.local.read_dir_names(local_root, local_root).await?;
        if entries.is_empty() {
            self.local
                .write_file(
                    local_root,
                    &local_root.join(SYNC_ROOT_MARKER),
                    b"RunDrive sync root\n",
                )
                .await?;
        } else if !entries.iter().any(|name| name == SYNC_ROOT_MARKER) {
            return Err(AppError::Configuration(format!(
                "the sync root {} is not empty and has no {SYNC_ROOT_MARKER} marker",
                local_root.display()
            )));
        }
        if self.is_stale(&token, generation) {
            return Err(AppError::Cancelled);
        }

        let mut report = SyncReport {
            state_reset: self
                .store
                .ensure_identity(account_id, root_id, &canonical_root)
                .await?,
            ..Default::default()
        };
        self.collect_delta(root_id, &token, generation, &mut report)
            .await?;

        let items = self.store.load_items().await?;
        let plan = plan_mirror(root_id, &items);
        report.faults = plan.faults.len();
        for fault in &plan.faults {
            self.store.mark_failed(&fault.id, &fault.message).await?;
        }

        let index: HashMap<&ItemId, &SyncItem> =
            items.iter().map(|item| (&item.id, item)).collect();
        let current = plan.current;

        let mut steps = plan.steps;
        let total = steps.len();
        if total > self.options.max_steps {
            report.deferred = total - self.options.max_steps;
            steps.truncate(self.options.max_steps);
        }
        let planned_steps = steps.len();
        let mut repair_budget = self.options.max_steps.saturating_sub(planned_steps);

        for step in steps {
            if self.is_stale(&token, generation) {
                return Err(AppError::Cancelled);
            }
            match step {
                MirrorStep::EnsureDir(dir) => {
                    self.ensure_dir(&dir, local_root, &mut report).await?;
                }
                MirrorStep::Download(file) => {
                    let row = index.get(&file.id).copied().ok_or_else(|| {
                        AppError::Protocol(format!(
                            "the planner returned a download for unknown item {}",
                            file.id
                        ))
                    })?;
                    self.download(&file, row, local_root, &token, generation, &mut report)
                        .await?;
                }
            }
        }

        // The state database can be current while the disk is not: the user may
        // have deleted a file, a restore may have failed, or a crash may have
        // lost the destination. Stat every current row and repair a miss.
        for item in current {
            if self.is_stale(&token, generation) {
                return Err(AppError::Cancelled);
            }
            let destination = join_path(local_root, &item.path);
            match item.kind {
                SyncItemKind::Folder => {
                    match self.local.metadata(local_root, &destination).await? {
                        Some(info) if info.is_dir => {}
                        Some(_) => {
                            self.store
                                .mark_failed(&item.id, "a file is in the way of a synced folder")
                                .await?;
                            report.failed += 1;
                        }
                        None => {
                            if repair_budget == 0 {
                                report.deferred += 1;
                                continue;
                            }
                            repair_budget -= 1;
                            let dir = PendingDir {
                                id: item.id,
                                path: item.path,
                                revision: item.revision,
                            };
                            self.ensure_dir(&dir, local_root, &mut report).await?;
                        }
                    }
                }
                SyncItemKind::File => {
                    let info = self.local.metadata(local_root, &destination).await?;
                    if info.is_none() {
                        if repair_budget == 0 {
                            report.deferred += 1;
                            continue;
                        }
                        repair_budget -= 1;
                        let row = index.get(&item.id).copied().ok_or_else(|| {
                            AppError::Protocol(format!(
                                "the planner returned a repair for unknown item {}",
                                item.id
                            ))
                        })?;
                        let file = PendingFile {
                            id: item.id,
                            path: item.path,
                            revision: item.revision,
                            size: item.size,
                            mtime: item.mtime,
                        };
                        self.download(&file, row, local_root, &token, generation, &mut report)
                            .await?;
                    } else if info.is_some_and(|info| info.is_dir) {
                        self.store
                            .mark_failed(&item.id, "a directory is in the way")
                            .await?;
                        report.failed += 1;
                    }
                }
            }
        }

        Ok(report)
    }

    async fn collect_delta(
        &self,
        root_id: &ItemId,
        token: &CancelToken,
        generation: u64,
        report: &mut SyncReport,
    ) -> AppResult<()> {
        let mut resynced = false;
        let mut pages = 0usize;
        let mut seen = HashSet::new();

        loop {
            if self.is_stale(token, generation) {
                return Err(AppError::Cancelled);
            }
            if pages >= 100_000 {
                return Err(AppError::Protocol(
                    "delta pagination did not terminate".to_string(),
                ));
            }
            pages += 1;

            let cursor = self.store.load_cursor().await?;
            if let Some(cursor) = &cursor
                && !seen.insert(cursor.as_str().to_string())
            {
                return Err(AppError::Protocol(
                    "the delta cursor repeated without advancing".to_string(),
                ));
            }
            match self.gateway.delta(cursor.as_ref()).await {
                Ok(page) => {
                    if self.is_stale(token, generation) {
                        return Err(AppError::Cancelled);
                    }
                    self.store.apply_page(&page, root_id).await?;
                    match (page.next_link(), page.delta_link()) {
                        (Some(next), _) => {
                            let cursor = DeltaToken::new(next.as_str())?;
                            self.store.save_cursor(&cursor).await?;
                        }
                        (None, Some(delta)) => {
                            self.store.save_cursor(delta).await?;
                            return Ok(());
                        }
                        (None, None) => {
                            return Err(AppError::Protocol(
                                "delta page had neither a nextLink nor a deltaLink".to_string(),
                            ));
                        }
                    }
                }
                Err(AppError::ResyncRequired) => {
                    if resynced {
                        return Err(AppError::ResyncRequired);
                    }
                    resynced = true;
                    report.resynced = true;
                    seen.clear();
                    self.store.clear_cursor().await?;
                }
                Err(error) => return Err(error),
            }
        }
    }

    async fn ensure_dir(
        &self,
        dir: &PendingDir,
        local_root: &Path,
        report: &mut SyncReport,
    ) -> AppResult<()> {
        let path = join_path(local_root, &dir.path);
        if let Err(error) = self.local.create_dir_all(local_root, &path).await {
            self.store.mark_failed(&dir.id, &error.to_string()).await?;
            report.failed += 1;
            return Ok(());
        }
        if self
            .store
            .mark_dir_ready_if_revision(&dir.id, &dir.revision)
            .await?
        {
            report.dirs_created += 1;
        }
        Ok(())
    }

    async fn download(
        &self,
        file: &PendingFile,
        row: &SyncItem,
        local_root: &Path,
        token: &CancelToken,
        generation: u64,
        report: &mut SyncReport,
    ) -> AppResult<()> {
        let destination = join_path(local_root, &file.path);
        let parent = destination.parent().unwrap_or(local_root);

        if let Err(error) = self.local.create_dir_all(local_root, parent).await {
            self.store.mark_failed(&file.id, &error.to_string()).await?;
            report.failed += 1;
            return Ok(());
        }

        // A crash between the backup rename and the atomic commit leaves the
        // destination missing and the user's file under `.pre-sync-*`. Restore
        // it before retrying so a failed network transfer still leaves the
        // original file at its path.
        if self
            .local
            .metadata(local_root, &destination)
            .await?
            .is_none()
            && let Some(backup) = self
                .find_latest_backup(local_root, &file.path, &destination)
                .await?
        {
            self.local.rename(local_root, &backup, &destination).await?;
        }

        let transfer_id = sync_transfer_id()?;
        let mut sink = match self
            .local
            .create_sink(local_root, &destination, &transfer_id)
            .await
        {
            Ok(sink) => sink,
            Err(error) => {
                self.store.mark_failed(&file.id, &error.to_string()).await?;
                report.failed += 1;
                return Ok(());
            }
        };

        let written = match self
            .gateway
            .download_item(&file.id, sink.as_mut(), token)
            .await
        {
            Ok(written) => written,
            Err(AppError::NotFound(_)) => {
                sink.abort().await;
                // Retry transient 404s. After a few consecutive misses, tombstone
                // the row (the local file stays) so a deletion that happened
                // during a 410 gap cannot retry forever.
                let count = self
                    .store
                    .record_not_found_if_revision(&file.id, &file.revision)
                    .await?;
                if count >= MAX_NOT_FOUND_RETRIES
                    && self
                        .store
                        .mark_missing_if_revision(&file.id, &file.revision)
                        .await?
                {
                    report.tombstoned += 1;
                } else {
                    self.store
                        .mark_failed(&file.id, "the content is not available yet; will retry")
                        .await?;
                    report.failed += 1;
                }
                return Ok(());
            }
            Err(error) => {
                sink.abort().await;
                if matches!(
                    error,
                    AppError::AuthRequired | AppError::Cancelled | AppError::Busy { .. }
                ) {
                    return Err(error);
                }
                self.store.mark_failed(&file.id, &error.to_string()).await?;
                report.failed += 1;
                return Ok(());
            }
        };

        if self.is_stale(token, generation) {
            sink.abort().await;
            return Err(AppError::Cancelled);
        }

        // A short body must never be committed as the current revision. The
        // next delta page carries the new size/revision and retries cleanly.
        if written != file.size {
            sink.abort().await;
            self.store
                .mark_failed(
                    &file.id,
                    &format!(
                        "the server sent {written} bytes but the item size is {}",
                        file.size
                    ),
                )
                .await?;
            report.failed += 1;
            return Ok(());
        }

        // Preserve the local copy only after the bytes are in the staging file:
        // a network failure must not move the user's file aside.
        let backup = match self
            .preserve_local(file, row, local_root, &destination)
            .await
        {
            Ok(backup) => backup,
            Err(error) => {
                sink.abort().await;
                self.store.mark_failed(&file.id, &error.to_string()).await?;
                report.failed += 1;
                return Ok(());
            }
        };

        if let Err(error) = sink.finish().await {
            sink.abort().await;
            if let Some(backup) = &backup
                && let Err(restore) = self.local.rename(local_root, backup, &destination).await
            {
                tracing::warn!(
                    backup = %backup.display(),
                    destination = %destination.display(),
                    error = %restore,
                    "could not restore the local file after a failed commit"
                );
            }
            self.store.mark_failed(&file.id, &error.to_string()).await?;
            report.failed += 1;
            return Ok(());
        }
        if backup.is_some() {
            report.backed_up += 1;
        }

        let committed = match self.local.metadata(local_root, &destination).await? {
            Some(info) => info,
            None => {
                self.store
                    .mark_failed(&file.id, "the downloaded file is missing")
                    .await?;
                report.failed += 1;
                return Ok(());
            }
        };
        // Do not trust the gateway's own byte count alone: a misbehaving
        // transport could report the expected length after a short write.
        if committed.size != file.size {
            if let Some(backup) = &backup {
                if let Err(error) = self.local.rename(local_root, backup, &destination).await {
                    tracing::warn!(
                        backup = %backup.display(),
                        destination = %destination.display(),
                        error = %error,
                        "could not restore the local file after a size mismatch"
                    );
                }
            } else {
                self.local.remove_file(local_root, &destination).await?;
            }
            self.store
                .mark_failed(
                    &file.id,
                    &format!(
                        "the committed file is {} bytes but the item size is {}",
                        committed.size, file.size
                    ),
                )
                .await?;
            report.failed += 1;
            return Ok(());
        }
        if let Err(error) = self
            .local
            .set_mtime(local_root, &destination, file.mtime)
            .await
        {
            tracing::warn!(
                path = %destination.display(),
                error = %error,
                "could not set the synced file mtime; using the actual local time"
            );
        }
        let info = match self.local.metadata(local_root, &destination).await? {
            Some(info) => info,
            None => {
                self.store
                    .mark_failed(&file.id, "the downloaded file is missing")
                    .await?;
                report.failed += 1;
                return Ok(());
            }
        };
        let local_hash = match self.local.hash_file(local_root, &destination).await {
            Ok(hash) => hash,
            Err(error) => {
                if let Some(backup) = &backup {
                    if let Err(restore) = self.local.rename(local_root, backup, &destination).await
                    {
                        tracing::warn!(
                            backup = %backup.display(),
                            destination = %destination.display(),
                            error = %restore,
                            "could not restore the local file after a hash failure"
                        );
                    }
                } else {
                    let _ = self.local.remove_file(local_root, &destination).await;
                }
                self.store.mark_failed(&file.id, &error.to_string()).await?;
                report.failed += 1;
                return Ok(());
            }
        };
        if self
            .store
            .mark_downloaded_if_revision(
                &file.id,
                &file.revision,
                info.size,
                info.mtime,
                &rundrive_domain::path_key(&file.path),
                &local_hash,
            )
            .await?
        {
            report.downloaded += 1;
        } else {
            // The remote changed while the bytes were in flight. The next plan
            // sees the newer revision and downloads again.
            self.store
                .mark_failed(&file.id, "the item changed during download")
                .await?;
            report.failed += 1;
        }

        Ok(())
    }

    async fn find_latest_backup(
        &self,
        local_root: &Path,
        path: &[ItemName],
        destination: &Path,
    ) -> AppResult<Option<PathBuf>> {
        let Some(name) = path.last() else {
            return Ok(None);
        };
        let Some(parent) = destination.parent() else {
            return Ok(None);
        };
        let prefix = format!("{}.pre-sync-", name.as_str());
        let names = self.local.read_dir_names(local_root, parent).await?;
        let latest = names
            .into_iter()
            .filter(|candidate| candidate.starts_with(&prefix))
            .max();
        let Some(latest) = latest else {
            return Ok(None);
        };
        let candidate = parent.join(latest);
        if self
            .local
            .metadata(local_root, &candidate)
            .await?
            .is_some_and(|info| info.is_dir)
        {
            return Ok(None);
        }
        Ok(Some(candidate))
    }

    /// Preserves a local file that differs from the last committed download.
    ///
    /// Returns the backup path when a backup was created. A file that matches
    /// the recorded path, downloaded size, and mtime is considered unchanged
    /// and may be replaced directly.
    async fn preserve_local(
        &self,
        file: &PendingFile,
        row: &SyncItem,
        local_root: &Path,
        destination: &Path,
    ) -> AppResult<Option<PathBuf>> {
        let is_symlink = self.local.is_symlink(local_root, destination).await?;
        let Some(info) = self.local.metadata(local_root, destination).await? else {
            return Ok(None);
        };
        if info.is_dir {
            return Err(AppError::Conflict(format!(
                "a directory already exists at {}",
                destination.display()
            )));
        }

        let current_path = rundrive_domain::path_key(&file.path);
        let fast_match = !is_symlink
            && row.downloaded_path.as_deref() == Some(current_path.as_str())
            && row.downloaded_revision.is_some()
            && row.downloaded_size == Some(info.size)
            && row
                .downloaded_mtime
                .is_some_and(|mtime| mtime == info.mtime);
        if fast_match && let Some(stored) = row.downloaded_local_hash.as_deref() {
            match self.local.hash_file(local_root, destination).await {
                Ok(hash) if hash == stored => return Ok(None),
                Ok(_) => {}
                Err(error) => tracing::warn!(
                    path = %destination.display(),
                    error = %error,
                    "could not hash the local file; it will be backed up"
                ),
            }
        }

        let name = file
            .path
            .last()
            .ok_or_else(|| AppError::Protocol("a download step had an empty path".to_string()))?;
        let now = self.clock.now();
        for attempt in 0..10_000 {
            let candidate =
                destination.with_file_name(backup_name(name, SyncItemKind::File, now, attempt));
            if self.local.metadata(local_root, &candidate).await?.is_none() {
                self.local
                    .rename(local_root, destination, &candidate)
                    .await?;
                return Ok(Some(candidate));
            }
        }
        Err(AppError::Conflict(
            "could not find a free backup name for a local file".to_string(),
        ))
    }
}

/// A local marker that makes a sync root explicit. The `:` is forbidden in
/// OneDrive item names, so a remote item can never collide with it.
const SYNC_ROOT_MARKER: &str = ".rundrive-sync:root";

/// How many consecutive 404s turn a ghost row into a tombstone. A transient
/// 404 is retried first; the local file is never deleted by S0.
const MAX_NOT_FOUND_RETRIES: u32 = 3;

/// A transfer id that a remote item name cannot collide with.
///
/// OneDrive forbids `:` in names and the planner rejects such names, so the
/// staging file `name.rundrive-sync:<pid>:<nanos>.partial` is unaddressable by
/// a remote item.
fn sync_transfer_id() -> AppResult<TransferId> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    Ok(TransferId::new(format!(
        "rundrive-sync:{}:{nanos}",
        std::process::id()
    ))?)
}

struct NoopGate;

#[async_trait]
impl SyncRunGate for NoopGate {
    async fn acquire(&self) -> Box<dyn SyncRunGuard> {
        Box::new(NoopGuard)
    }

    async fn wait_idle(&self) {}
}

struct NoopGuard;

impl SyncRunGuard for NoopGuard {}

pub struct SyncSignOutGuard<'a> {
    engine: &'a SyncEngine,
    _guard: Box<dyn SyncRunGuard>,
}

impl Drop for SyncSignOutGuard<'_> {
    fn drop(&mut self) {
        self.engine.signing_out.store(false, Ordering::Release);
    }
}

struct RunningGuard<'a>(&'a AtomicBool);

impl Drop for RunningGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn join_path(root: &Path, segments: &[ItemName]) -> PathBuf {
    let mut path = root.to_path_buf();
    for segment in segments {
        path.push(segment.as_str());
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_path_appends_validated_segments() {
        let root = Path::new("/tmp/rundrive");
        let path = join_path(
            root,
            &[ItemName::new("a").unwrap(), ItemName::new("b.txt").unwrap()],
        );
        assert_eq!(path, Path::new("/tmp/rundrive/a/b.txt"));
    }
}
