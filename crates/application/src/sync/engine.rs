use async_trait::async_trait;
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use rundrive_domain::{
    AccountId, AppError, DeltaToken, ItemId, ItemName, MirrorStep, PendingDir, PendingFile,
    SyncItem, SyncItemKind, TransferId, backup_key, backup_name, plan_mirror,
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
    home_dir: Option<PathBuf>,
    cancel: Arc<Mutex<CancelToken>>,
    running: AtomicBool,
    generation: AtomicU64,
    signing_out: AtomicUsize,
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
            home_dir: None,
            cancel: Arc::new(Mutex::new(CancelToken::new())),
            running: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            signing_out: AtomicUsize::new(0),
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

    /// Sets the user's home directory, which the sync root must never be.
    pub fn with_home_dir(mut self, home: impl Into<PathBuf>) -> Self {
        self.home_dir = Some(home.into());
        self
    }

    /// Requests cancellation of the current run. A new run starts uncancelled.
    pub fn cancel(&self) {
        // Hold the token lock while advancing generation and cancelling the
        // token: a concurrently starting run cannot load the new generation and
        // install a fresh token before the old token is cancelled.
        if let Ok(token) = self.cancel.lock() {
            self.generation.fetch_add(1, Ordering::AcqRel);
            token.cancel();
        }
    }

    /// Cancels and waits for the current run to leave the gate.
    pub async fn cancel_and_wait(&self) {
        self.cancel();
        self.gate.wait_idle().await;
    }

    /// Starts a sign-out barrier: new runs are rejected, the current run is
    /// cancelled, and the returned guard holds the gate until credentials have
    /// been cleared. Dropping the guard re-opens the engine.
    pub async fn begin_sign_out(&self) -> SyncSignOutGuard<'_> {
        // Count overlapping barriers so dropping the first guard cannot reopen
        // the engine while a second sign-out is still waiting for the gate. The
        // ticket also decrements if this future is cancelled while waiting.
        let ticket = SignOutCount::new(&self.signing_out);
        self.cancel();
        let guard = self.gate.acquire().await;
        SyncSignOutGuard {
            _count: ticket,
            _guard: guard,
        }
    }

    fn is_stale(&self, token: &CancelToken, generation: u64) -> bool {
        token.is_cancelled() || self.generation.load(Ordering::Acquire) != generation
    }

    fn ensure_current(&self, token: &CancelToken, generation: u64) -> AppResult<()> {
        if self.is_stale(token, generation) {
            Err(AppError::Cancelled)
        } else {
            Ok(())
        }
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
        let was_signing_out = self.signing_out.load(Ordering::Acquire) > 0;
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
        self.ensure_current(&token, generation)?;

        self.local.create_root_dir(local_root).await?;
        let canonical_root = self.local.canonicalize(local_root).await?;
        if canonical_root.parent().is_none() {
            return Err(AppError::Configuration(
                "refusing to use the filesystem root as the sync root".to_string(),
            ));
        }
        if let Some(home) = self.home_dir.as_deref()
            && let Ok(home) = self.local.canonicalize(home).await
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
        self.ensure_current(&token, generation)?;
        let plan = plan_mirror(root_id, &items);
        report.faults = plan.faults.len();
        for fault in &plan.faults {
            self.ensure_current(&token, generation)?;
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
                    self.ensure_dir(&dir, local_root, &token, generation, &mut report)
                        .await?;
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
            let info = match self.local.metadata(local_root, &destination).await {
                Ok(info) => info,
                Err(error) => {
                    self.fail_item(
                        &item.id,
                        &item.revision,
                        &error.to_string(),
                        &token,
                        generation,
                        &mut report,
                    )
                    .await?;
                    continue;
                }
            };
            match item.kind {
                SyncItemKind::Folder => match info {
                    Some(info) if info.is_dir => {}
                    Some(_) => {
                        self.fail_item(
                            &item.id,
                            &item.revision,
                            "a file is in the way of a synced folder",
                            &token,
                            generation,
                            &mut report,
                        )
                        .await?;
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
                        self.ensure_dir(&dir, local_root, &token, generation, &mut report)
                            .await?;
                    }
                },
                SyncItemKind::File => {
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
                        self.fail_item(
                            &item.id,
                            &item.revision,
                            "a directory is in the way",
                            &token,
                            generation,
                            &mut report,
                        )
                        .await?;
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
        let mut resync_seen: Option<HashSet<ItemId>> = if self.store.resync_pending().await? {
            // A previous rescan was interrupted. Restart it from scratch so the
            // seen set covers the complete drive before reconciling.
            self.ensure_current(token, generation)?;
            self.store.clear_cursor().await?;
            Some(HashSet::new())
        } else {
            None
        };
        let mut pages = 0usize;
        let mut seen_cursors = HashSet::new();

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
                && !seen_cursors.insert(cursor.as_str().to_string())
            {
                return Err(AppError::Protocol(
                    "the delta cursor repeated without advancing".to_string(),
                ));
            }
            match self.gateway.delta(cursor.as_ref(), token).await {
                Ok(page) => {
                    self.ensure_current(token, generation)?;
                    self.store.apply_page(&page, root_id).await?;
                    self.ensure_current(token, generation)?;
                    if let Some(seen) = resync_seen.as_mut() {
                        for change in page.changes() {
                            match change {
                                rundrive_domain::RemoteChange::Upsert(item) => {
                                    seen.insert(item.id().clone());
                                }
                                rundrive_domain::RemoteChange::Delete { id } => {
                                    seen.insert(id.clone());
                                }
                            }
                        }
                    }
                    match (page.next_link(), page.delta_link()) {
                        (Some(next), _) => {
                            let cursor = DeltaToken::new(next.as_str())?;
                            self.store.save_cursor(&cursor).await?;
                        }
                        (None, Some(delta)) => {
                            if let Some(mut seen) = resync_seen.take() {
                                seen.insert(root_id.clone());
                                let seen: Vec<ItemId> = seen.into_iter().collect();
                                report.tombstoned +=
                                    self.store.tombstone_unseen(&seen).await? as usize;
                                self.ensure_current(token, generation)?;
                                self.store.finish_resync(delta).await?;
                            } else {
                                self.store.save_cursor(delta).await?;
                            }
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
                    seen_cursors.clear();
                    resync_seen = Some(HashSet::new());
                    self.ensure_current(token, generation)?;
                    self.store.begin_resync().await?;
                }
                Err(error) => return Err(error),
            }
        }
    }

    async fn ensure_dir(
        &self,
        dir: &PendingDir,
        local_root: &Path,
        token: &CancelToken,
        generation: u64,
        report: &mut SyncReport,
    ) -> AppResult<()> {
        self.ensure_current(token, generation)?;
        let path = join_path(local_root, &dir.path);
        if let Err(error) = self.local.create_dir_all(local_root, &path).await {
            self.fail_item(
                &dir.id,
                &dir.revision,
                &error.to_string(),
                token,
                generation,
                report,
            )
            .await?;
            return Ok(());
        }
        self.ensure_current(token, generation)?;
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

        self.ensure_current(token, generation)?;
        if let Err(error) = self.local.create_dir_all(local_root, parent).await {
            self.fail_item(
                &file.id,
                &file.revision,
                &error.to_string(),
                token,
                generation,
                report,
            )
            .await?;
            return Ok(());
        }

        // A crash between the backup rename and the atomic commit leaves the
        // destination missing and the user's file under `.pre-sync-*`. Restore
        // it before retrying so a failed network transfer still leaves the
        // original file at its path.
        self.ensure_current(token, generation)?;
        if let Err(error) = self
            .restore_crash_backup(file, local_root, &destination)
            .await
        {
            self.fail_item(
                &file.id,
                &file.revision,
                &error.to_string(),
                token,
                generation,
                report,
            )
            .await?;
            return Ok(());
        }

        self.ensure_current(token, generation)?;
        let transfer_id = self.transfer_id()?;
        let mut sink = match self
            .local
            .create_sink(local_root, &destination, &transfer_id)
            .await
        {
            Ok(sink) => sink,
            Err(error) => {
                self.fail_item(
                    &file.id,
                    &file.revision,
                    &error.to_string(),
                    token,
                    generation,
                    report,
                )
                .await?;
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
                self.ensure_current(token, generation)?;
                // Retry transient 404s. After a few consecutive misses, tombstone
                // the row (the local file stays) so a deletion that happened
                // during a 410 gap cannot retry forever.
                let count = self
                    .store
                    .record_not_found_if_revision(&file.id, &file.revision)
                    .await?;
                self.ensure_current(token, generation)?;
                if count >= MAX_NOT_FOUND_RETRIES
                    && self
                        .store
                        .mark_missing_if_revision(&file.id, &file.revision)
                        .await?
                {
                    report.tombstoned += 1;
                } else {
                    // record_not_found_if_revision already recorded the retry error.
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
                self.fail_item(
                    &file.id,
                    &file.revision,
                    &error.to_string(),
                    token,
                    generation,
                    report,
                )
                .await?;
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
            self.fail_item(
                &file.id,
                &file.revision,
                &format!(
                    "the server sent {written} bytes but the item size is {}",
                    file.size
                ),
                token,
                generation,
                report,
            )
            .await?;
            return Ok(());
        }

        // Flush and fsync the staged bytes before touching the destination so a
        // slow disk flush cannot widen the overwrite race window.
        if let Err(error) = sink.sync().await {
            sink.abort().await;
            self.fail_item(
                &file.id,
                &file.revision,
                &error.to_string(),
                token,
                generation,
                report,
            )
            .await?;
            return Ok(());
        }

        // Preserve the local copy only after the bytes are fsynced in staging:
        // a network failure must not move the user's file aside.
        self.ensure_current(token, generation)?;
        let backup = match self
            .preserve_local(file, row, local_root, &destination)
            .await
        {
            Ok(backup) => backup,
            Err(error) => {
                sink.abort().await;
                self.fail_item(
                    &file.id,
                    &file.revision,
                    &error.to_string(),
                    token,
                    generation,
                    report,
                )
                .await?;
                return Ok(());
            }
        };
        if self.is_stale(token, generation) {
            sink.abort().await;
            self.restore_local_backup(local_root, &destination, backup.as_ref())
                .await;
            return Err(AppError::Cancelled);
        }

        let committed = match &backup {
            Some(_) => sink.finish().await,
            None => sink.finish_new().await,
        };
        if let Err(error) = committed {
            sink.abort().await;
            self.restore_local_backup(local_root, &destination, backup.as_ref())
                .await;
            self.fail_item(
                &file.id,
                &file.revision,
                &error.to_string(),
                token,
                generation,
                report,
            )
            .await?;
            return Ok(());
        }
        if self.is_stale(token, generation) {
            self.rollback_destination(local_root, &destination, backup.as_ref(), "cancel")
                .await;
            return Err(AppError::Cancelled);
        }

        let committed = match self.local.metadata(local_root, &destination).await {
            Ok(Some(info)) => info,
            Ok(None) => {
                self.rollback_destination(local_root, &destination, backup.as_ref(), "missing")
                    .await;
                self.fail_item(
                    &file.id,
                    &file.revision,
                    "the downloaded file is missing",
                    token,
                    generation,
                    report,
                )
                .await?;
                return Ok(());
            }
            Err(error) => {
                self.rollback_destination(local_root, &destination, backup.as_ref(), "stat")
                    .await;
                self.fail_item(
                    &file.id,
                    &file.revision,
                    &error.to_string(),
                    token,
                    generation,
                    report,
                )
                .await?;
                return Ok(());
            }
        };
        // Do not trust the gateway's own byte count alone: a misbehaving
        // transport could report the expected length after a short write.
        if committed.size != file.size {
            self.rollback_destination(local_root, &destination, backup.as_ref(), "size")
                .await;
            self.fail_item(
                &file.id,
                &file.revision,
                &format!(
                    "the committed file is {} bytes but the item size is {}",
                    committed.size, file.size
                ),
                token,
                generation,
                report,
            )
            .await?;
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
        let info = match self.local.metadata(local_root, &destination).await {
            Ok(Some(info)) => info,
            Ok(None) => {
                self.rollback_destination(local_root, &destination, backup.as_ref(), "missing")
                    .await;
                self.fail_item(
                    &file.id,
                    &file.revision,
                    "the downloaded file is missing",
                    token,
                    generation,
                    report,
                )
                .await?;
                return Ok(());
            }
            Err(error) => {
                self.rollback_destination(local_root, &destination, backup.as_ref(), "stat")
                    .await;
                self.fail_item(
                    &file.id,
                    &file.revision,
                    &error.to_string(),
                    token,
                    generation,
                    report,
                )
                .await?;
                return Ok(());
            }
        };
        let local_hash = match self.local.hash_file(local_root, &destination).await {
            Ok(hash) => hash,
            Err(error) => {
                self.rollback_destination(local_root, &destination, backup.as_ref(), "hash")
                    .await;
                self.fail_item(
                    &file.id,
                    &file.revision,
                    &error.to_string(),
                    token,
                    generation,
                    report,
                )
                .await?;
                return Ok(());
            }
        };
        if self.is_stale(token, generation) {
            self.rollback_destination(local_root, &destination, backup.as_ref(), "cancel")
                .await;
            return Err(AppError::Cancelled);
        }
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
            match backup.as_ref() {
                Some(backup) if backup.user_edited => report.backed_up += 1,
                Some(backup) => {
                    if let Err(error) = self.local.remove_file(local_root, &backup.path).await {
                        tracing::warn!(
                            backup = %backup.path.display(),
                            error = %error,
                            "could not remove the temporary rollback copy of an unchanged file"
                        );
                    }
                }
                None => {}
            }
        } else {
            // The remote changed while the bytes were in flight. The next plan
            // sees the newer revision and downloads again.
            self.rollback_destination(local_root, &destination, backup.as_ref(), "revision change")
                .await;
            self.fail_item(
                &file.id,
                &file.revision,
                "the item changed during download",
                token,
                generation,
                report,
            )
            .await?;
        }

        Ok(())
    }

    async fn fail_item(
        &self,
        id: &ItemId,
        revision: &str,
        error: &str,
        token: &CancelToken,
        generation: u64,
        report: &mut SyncReport,
    ) -> AppResult<()> {
        self.ensure_current(token, generation)?;
        self.store
            .mark_failed_if_revision(id, revision, error)
            .await?;
        report.failed += 1;
        Ok(())
    }

    async fn restore_local_backup(
        &self,
        local_root: &Path,
        destination: &Path,
        backup: Option<&LocalBackup>,
    ) {
        let Some(backup) = backup else {
            return;
        };
        if let Err(error) = self
            .local
            .rename(local_root, &backup.path, destination)
            .await
        {
            tracing::warn!(
                backup = %backup.path.display(),
                destination = %destination.display(),
                error = %error,
                "could not restore the local file after a failed commit"
            );
        }
    }

    async fn rollback_destination(
        &self,
        local_root: &Path,
        destination: &Path,
        backup: Option<&LocalBackup>,
        phase: &str,
    ) {
        if backup.is_some() {
            self.restore_local_backup(local_root, destination, backup)
                .await;
        } else if let Err(error) = self.local.remove_file(local_root, destination).await {
            tracing::warn!(
                path = %destination.display(),
                phase,
                error = %error,
                "could not remove an uncommitted downloaded file"
            );
        }
    }

    async fn restore_crash_backup(
        &self,
        file: &PendingFile,
        local_root: &Path,
        destination: &Path,
    ) -> AppResult<()> {
        if self
            .local
            .metadata(local_root, destination)
            .await?
            .is_none()
            && let Some(backup) = self
                .find_latest_backup(local_root, &file.path, destination)
                .await?
        {
            self.local.rename(local_root, &backup, destination).await?;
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
        let names = self.local.read_dir_names(local_root, parent).await?;
        let mut candidates: Vec<((u64, u32), String)> = names
            .into_iter()
            .filter_map(|candidate| {
                backup_key(&candidate, name.as_str()).map(|key| (key, candidate))
            })
            .collect();
        candidates.sort_by_key(|(key, _)| *key);
        for (_, latest) in candidates.into_iter().rev() {
            let candidate = parent.join(latest);
            if self
                .local
                .metadata(local_root, &candidate)
                .await?
                .is_some_and(|info| info.is_dir)
            {
                continue;
            }
            return Ok(Some(candidate));
        }
        Ok(None)
    }

    /// Preserves an existing local file before the atomic commit.
    ///
    /// An untouched synced file is moved to a temporary rollback copy that is
    /// removed after a successful conditional commit; an edited file keeps its
    /// `.pre-sync-*` backup. Both are restored if validation or the conditional
    /// mark fails.
    async fn preserve_local(
        &self,
        file: &PendingFile,
        row: &SyncItem,
        local_root: &Path,
        destination: &Path,
    ) -> AppResult<Option<LocalBackup>> {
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
        let user_edited = if fast_match && let Some(stored) = row.downloaded_local_hash.as_deref() {
            match self.local.hash_file(local_root, destination).await {
                Ok(hash) => hash != stored,
                Err(error) => {
                    tracing::warn!(
                        path = %destination.display(),
                        error = %error,
                        "could not hash the local file; it will be backed up"
                    );
                    true
                }
            }
        } else {
            true
        };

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
                return Ok(Some(LocalBackup {
                    path: candidate,
                    user_edited,
                }));
            }
        }
        Err(AppError::Conflict(
            "could not find a free backup name for a local file".to_string(),
        ))
    }

    fn transfer_id(&self) -> AppResult<TransferId> {
        let nanos = self.clock.now().timestamp_nanos_opt().unwrap_or_default();
        let sequence = SYNC_TRANSFER_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        Ok(TransferId::new(format!(
            "rundrive-sync:{}:{nanos}:{sequence}",
            std::process::id()
        ))?)
    }
}

/// A local file preserved before commit. `user_edited` backups are kept; a
/// rollback copy of an unchanged synced file is removed after a successful
/// conditional commit.
struct LocalBackup {
    path: PathBuf,
    user_edited: bool,
}

/// A local marker that makes a sync root explicit. The `:` is forbidden in
/// OneDrive item names, so a remote item can never collide with it.
const SYNC_ROOT_MARKER: &str = ".rundrive-sync:root";

/// How many consecutive 404s turn a ghost row into a tombstone. A transient
/// 404 is retried first; the local file is never deleted by S0.
const MAX_NOT_FOUND_RETRIES: u32 = 3;

/// Sequence that keeps staging transfer ids unique within one process.
static SYNC_TRANSFER_SEQUENCE: AtomicU64 = AtomicU64::new(1);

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

struct SignOutCount<'a>(&'a AtomicUsize);

impl<'a> SignOutCount<'a> {
    fn new(counter: &'a AtomicUsize) -> Self {
        counter.fetch_add(1, Ordering::AcqRel);
        Self(counter)
    }
}

impl Drop for SignOutCount<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

pub struct SyncSignOutGuard<'a> {
    _count: SignOutCount<'a>,
    _guard: Box<dyn SyncRunGuard>,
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
