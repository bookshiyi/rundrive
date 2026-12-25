use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use chrono::{DateTime, Utc};
use rundrive_domain::{
    AppError, ItemId, ItemName, LocalPath, Transfer, TransferDirection, TransferId, TransferState,
};

use crate::events::AppEvent;
use crate::models::{CancelToken, DownloadRequest, TransferQueueStatus, UploadRequest};
use crate::ports::{Clock, EventSink, GraphGateway, LocalFileStore, TaskSpawner, Timer};
use crate::usecases::{DownloadFile, UploadFile};

/// The MVP queue runs at most three transfers at once.
pub const MAX_CONCURRENT_TRANSFERS: usize = 3;

/// Used when Graph returns `Busy` without a `Retry-After` value.
pub const DEFAULT_RATE_LIMIT_PAUSE_SECS: u64 = 5;

/// How many times a rate-limited transfer is requeued automatically.
pub const MAX_BUSY_AUTO_RETRIES: u8 = 3;

/// Upper bound so a malformed `Retry-After` cannot stall the queue forever.
pub(crate) const MAX_RATE_LIMIT_PAUSE_SECS: u64 = 60 * 60;

/// The sign-out suppression set only needs a short window; bound it so a
/// long-lived process cannot accumulate every id ever reset.
const MAX_RESET_IDS: usize = 1024;

/// Application-owned transfer queue.
///
/// The queue owns the transfer state, schedules work through an injected
/// `TaskSpawner`, and delegates the actual transfer to `DownloadFile` /
/// `UploadFile`. It never exposes Tokio, reqwest, or Graph types.
#[derive(Clone)]
pub struct TransferQueue {
    inner: Arc<Mutex<QueueState>>,
    graph: Arc<dyn GraphGateway>,
    local_files: Arc<dyn LocalFileStore>,
    event_sink: Arc<dyn EventSink>,
    clock: Arc<dyn Clock>,
    spawner: Arc<dyn TaskSpawner>,
    timer: Arc<dyn Timer>,
}

#[derive(Default)]
struct QueueState {
    jobs: Vec<Job>,
    running: usize,
    paused: bool,
    rate_limited_until: Option<DateTime<Utc>>,
    /// Ids cleared by `reset`; late auth failures for these jobs are still
    /// reported as `Cancelled` but must never be re-added to the queue.
    reset_ids: HashSet<TransferId>,
}

struct Job {
    id: TransferId,
    kind: JobKind,
    transfer: Transfer,
    active: bool,
    busy_retries: u8,
    cancel_requested: bool,
}

#[derive(Clone)]
enum JobKind {
    Download(DownloadRequest),
    Upload(UploadRequest),
}

impl JobKind {
    fn transfer_id(&self) -> &TransferId {
        match self {
            Self::Download(request) => &request.transfer_id,
            Self::Upload(request) => &request.transfer_id,
        }
    }

    fn direction(&self) -> TransferDirection {
        match self {
            Self::Download(_) => TransferDirection::Download,
            Self::Upload(_) => TransferDirection::Upload,
        }
    }

    fn item_id(&self) -> Option<ItemId> {
        match self {
            Self::Download(request) => Some(request.item_id.clone()),
            Self::Upload(_) => None,
        }
    }

    fn name(&self) -> &ItemName {
        match self {
            Self::Download(request) => &request.name,
            Self::Upload(request) => &request.name,
        }
    }

    fn initial_total(&self) -> u64 {
        match self {
            Self::Download(request) => request.size,
            Self::Upload(_) => 0,
        }
    }

    fn cancel(&self) -> &CancelToken {
        match self {
            Self::Download(request) => &request.cancel,
            Self::Upload(request) => &request.cancel,
        }
    }

    fn with_new_cancel(&self) -> Self {
        match self {
            Self::Download(request) => {
                let mut request = request.clone();
                request.cancel = CancelToken::new();
                Self::Download(request)
            }
            Self::Upload(request) => {
                let mut request = request.clone();
                request.cancel = CancelToken::new();
                Self::Upload(request)
            }
        }
    }
}

struct QueueEventSink {
    state: Arc<Mutex<QueueState>>,
    downstream: Arc<dyn EventSink>,
}

impl EventSink for QueueEventSink {
    fn emit(&self, mut event: AppEvent) {
        if let AppEvent::TransferUpdated { transfer } = &mut event {
            let mut state = lock_state(&self.state);
            if state.reset_ids.contains(transfer.id()) {
                // The job was cleared by sign-out. Drop its late progress,
                // cancellation, and failure events entirely: the UI has already
                // removed the row, and forwarding them could resurrect it after
                // a quick re-sign-in. `reset` emits QueueChanged separately.
                return;
            }
            if let Some(job) = state.jobs.iter_mut().find(|job| job.id == *transfer.id()) {
                // Once cancellation has been requested (especially on sign-out),
                // an auth/network failure must not surface as Failed.
                if job.cancel_requested && transfer.state() == TransferState::Failed {
                    let _ = transfer.cancel();
                }
                job.transfer = transfer.clone();
            }
            // Release the queue lock before invoking an injected downstream
            // sink: a sink that reads queue status must not deadlock, and a slow
            // sink must not block queue commands.
        }
        self.downstream.emit(event);
    }
}

impl TransferQueue {
    pub fn new(
        graph: Arc<dyn GraphGateway>,
        local_files: Arc<dyn LocalFileStore>,
        events: Arc<dyn EventSink>,
        clock: Arc<dyn Clock>,
        spawner: Arc<dyn TaskSpawner>,
        timer: Arc<dyn Timer>,
    ) -> Self {
        let inner = Arc::new(Mutex::new(QueueState::default()));
        let event_sink: Arc<dyn EventSink> = Arc::new(QueueEventSink {
            state: inner.clone(),
            downstream: events.clone(),
        });
        Self {
            inner,
            graph,
            local_files,
            event_sink,
            clock,
            spawner,
            timer,
        }
    }

    pub fn enqueue_download(&self, request: DownloadRequest) -> TransferId {
        self.enqueue(JobKind::Download(request))
    }

    pub fn enqueue_upload(&self, request: UploadRequest) -> TransferId {
        self.enqueue(JobKind::Upload(request))
    }

    /// Queues a job and returns its id. Duplicate ids are ignored.
    fn enqueue(&self, kind: JobKind) -> TransferId {
        let id = kind.transfer_id().clone();
        let transfer = new_transfer(&kind, kind.initial_total());
        {
            let mut state = self.lock();
            if state.jobs.iter().any(|job| job.id == id) {
                return id;
            }
            state.jobs.push(Job {
                id: id.clone(),
                kind,
                transfer: transfer.clone(),
                active: false,
                busy_retries: 0,
                cancel_requested: false,
            });
        }
        self.event_sink.emit(AppEvent::TransferUpdated { transfer });
        self.emit_changed();
        self.pump();
        id
    }

    /// Requests cooperative cancellation. Queued and failed jobs become
    /// `Cancelled` immediately; running jobs stop at the next safe point.
    pub fn cancel_transfer(&self, id: &TransferId) -> bool {
        let mut changed = None;
        {
            let mut state = self.lock();
            let Some(job) = state.jobs.iter_mut().find(|job| job.id == *id) else {
                return false;
            };
            if job.active {
                job.cancel_requested = true;
                job.kind.cancel().cancel();
                return true;
            }
            if job.transfer.state().is_terminal() {
                return false;
            }
            if job.transfer.cancel().is_ok() {
                changed = Some(job.transfer.clone());
            }
        }
        if let Some(transfer) = changed {
            self.event_sink.emit(AppEvent::TransferUpdated { transfer });
            self.emit_changed();
        }
        true
    }

    /// Requeues a failed or cancelled job with a fresh cancel token and
    /// progress counters.
    pub fn retry_transfer(&self, id: &TransferId) -> bool {
        let transfer = {
            let mut state = self.lock();
            let Some(index) = state.jobs.iter().position(|job| job.id == *id) else {
                return false;
            };
            {
                let job = &state.jobs[index];
                if job.active
                    || !matches!(
                        job.transfer.state(),
                        TransferState::Failed | TransferState::Cancelled
                    )
                {
                    return false;
                }
            }
            if let JobKind::Download(request) = &state.jobs[index].kind {
                let destination = &request.destination;
                let conflict = state.jobs.iter().enumerate().any(|(other_index, other)| {
                    other_index != index
                        && other.transfer.state().is_active()
                        && matches!(
                            &other.kind,
                            JobKind::Download(other_request)
                                if &other_request.destination == destination
                        )
                });
                if conflict {
                    return false;
                }
            }
            let job = &mut state.jobs[index];
            job.busy_retries = 0;
            job.cancel_requested = false;
            job.kind = job.kind.with_new_cancel();
            let total = job.transfer.bytes_total();
            let kind = job.kind.clone();
            job.transfer = new_transfer(&kind, total);
            job.transfer.clone()
        };
        self.event_sink.emit(AppEvent::TransferUpdated { transfer });
        self.emit_changed();
        self.pump();
        true
    }

    /// Drops every job and resets pause/rate-limit counters. Used on sign-out.
    ///
    /// Active transfers are asked to stop cooperatively, but their rows are
    /// removed immediately: no queued work from the previous session may start,
    /// and late terminal events are ignored rather than re-adding a row.
    pub fn reset(&self) -> usize {
        let removed = {
            let mut state = self.lock();
            let removed = state.jobs.len();
            let ids: Vec<TransferId> = state.jobs.iter().map(|job| job.id.clone()).collect();
            for job in &mut state.jobs {
                job.cancel_requested = true;
                job.kind.cancel().cancel();
            }
            // The suppression set only needs a short window around sign-out.
            // Bound it so a long-lived process cannot accumulate every id ever
            // reset across many sessions.
            if state.reset_ids.len() + ids.len() > MAX_RESET_IDS {
                state.reset_ids.clear();
            }
            state.reset_ids.extend(ids);
            state.jobs.clear();
            // Keep `running`: old tasks still hold concurrency slots until they
            // finish. Their `finish_job` call finds no row and decrements it.
            state.paused = false;
            state.rate_limited_until = None;
            removed
        };
        if removed > 0 {
            self.emit_changed();
        }
        removed
    }

    /// Removes completed and cancelled jobs. Failed jobs stay visible for retry.
    pub fn clear_finished(&self) -> usize {
        let removed = {
            let mut state = self.lock();
            let before = state.jobs.len();
            state
                .jobs
                .retain(|job| job.active || !job.transfer.state().is_terminal());
            before - state.jobs.len()
        };
        if removed > 0 {
            self.emit_changed();
        }
        removed
    }

    pub fn transfers(&self) -> Vec<Transfer> {
        self.lock()
            .jobs
            .iter()
            .map(|job| job.transfer.clone())
            .collect()
    }

    /// True while a queued or running transfer is targeting `destination`.
    ///
    /// The queue is the single source of truth for this check, so a reopened
    /// window cannot enqueue a second download to a destination that is still
    /// in progress.
    pub fn has_active_download(&self, destination: &LocalPath) -> bool {
        self.lock().jobs.iter().any(|job| {
            job.transfer.state().is_active()
                && matches!(
                    &job.kind,
                    JobKind::Download(request) if &request.destination == destination
                )
        })
    }

    pub fn set_paused(&self, paused: bool) {
        let changed = {
            let mut state = self.lock();
            if state.paused == paused {
                false
            } else {
                state.paused = paused;
                true
            }
        };
        if changed {
            self.emit_changed();
            if !paused {
                self.pump();
            }
        }
    }

    pub fn status(&self) -> TransferQueueStatus {
        let state = self.lock();
        let now = self.clock.now();
        let rate_limited_until = state.rate_limited_until.filter(|until| *until > now);
        TransferQueueStatus {
            manually_paused: state.paused,
            rate_limited_until,
            running: state.running,
            max_concurrent: MAX_CONCURRENT_TRANSFERS,
        }
    }

    fn pump(&self) {
        let starts =
            {
                let mut state = self.lock();
                if state.paused {
                    return;
                }
                let now = self.clock.now();
                if let Some(until) = state.rate_limited_until {
                    if until > now {
                        return;
                    }
                    state.rate_limited_until = None;
                }

                let mut starts = Vec::new();
                while state.running < MAX_CONCURRENT_TRANSFERS {
                    let Some(index) = state.jobs.iter().position(|job| {
                        !job.active && job.transfer.state() == TransferState::Queued
                    }) else {
                        break;
                    };
                    let (id, kind) = {
                        let job = &mut state.jobs[index];
                        job.active = true;
                        (job.id.clone(), job.kind.clone())
                    };
                    state.running += 1;
                    starts.push((id, kind));
                }
                starts
            };

        if starts.is_empty() {
            return;
        }
        for (id, kind) in starts {
            let this = self.clone();
            self.spawner.spawn(Box::pin(async move {
                this.run_job(id, kind).await;
            }));
        }
        self.emit_changed();
    }

    async fn run_job(self, id: TransferId, kind: JobKind) {
        let sink = self.event_sink.clone();
        let result = match kind {
            JobKind::Download(request) => {
                DownloadFile::new(self.graph.clone(), self.local_files.clone(), sink)
                    .execute(request)
                    .await
                    .map(|_| ())
            }
            JobKind::Upload(request) => UploadFile::new(
                self.graph.clone(),
                self.local_files.clone(),
                sink,
                self.timer.clone(),
            )
            .execute(request)
            .await
            .map(|_| ()),
        };
        self.finish_job(&id, result.err());
    }

    fn finish_job(&self, id: &TransferId, error: Option<AppError>) {
        let now = self.clock.now();
        let mut changed_transfer = None;
        let mut schedule_resume = None;
        {
            let mut state = self.lock();
            let Some(index) = state.jobs.iter().position(|job| job.id == *id) else {
                // The row was removed by sign-out reset; the task still held a
                // concurrency slot, so release it now that the task is done and
                // let the status bar see the new running count.
                state.running = state.running.saturating_sub(1);
                drop(state);
                self.emit_changed();
                // A queued transfer from the new session may now fit into the
                // slot the old session's task was holding.
                self.pump();
                return;
            };
            // Idempotent: a duplicate completion callback must not release a
            // second concurrency slot or emit a second terminal event.
            if !state.jobs[index].active {
                return;
            }
            state.jobs[index].active = false;
            state.running = state.running.saturating_sub(1);
            let cancel_requested = state.jobs[index].cancel_requested;
            let error = match error {
                Some(error) if cancel_requested && !error.is_cancelled() => {
                    Some(AppError::Cancelled)
                }
                other => other,
            };

            match error {
                Some(AppError::Cancelled) => {
                    let job = &mut state.jobs[index];
                    if !job.transfer.state().is_terminal() {
                        let _ = job.transfer.cancel();
                        changed_transfer = Some(job.transfer.clone());
                    }
                }
                Some(AppError::Busy { retry_after_secs }) => {
                    let pause_secs = retry_after_secs
                        .unwrap_or(DEFAULT_RATE_LIMIT_PAUSE_SECS)
                        .min(MAX_RATE_LIMIT_PAUSE_SECS);
                    let until = now + chrono::Duration::seconds(pause_secs as i64);
                    state.rate_limited_until = Some(match state.rate_limited_until {
                        Some(existing) if existing > until => existing,
                        _ => until,
                    });
                    {
                        let job = &mut state.jobs[index];
                        job.busy_retries = job.busy_retries.saturating_add(1);
                        if job.busy_retries <= MAX_BUSY_AUTO_RETRIES {
                            let total = job.transfer.bytes_total();
                            let kind = job.kind.clone();
                            job.transfer = new_transfer(&kind, total);
                            changed_transfer = Some(job.transfer.clone());
                        } else if job.transfer.state() != TransferState::Failed {
                            fail_if_active(
                                &mut job.transfer,
                                AppError::Busy { retry_after_secs }.to_string(),
                            );
                            changed_transfer = Some(job.transfer.clone());
                        }
                    }
                    schedule_resume = state.rate_limited_until;
                }
                Some(other) => {
                    let job = &mut state.jobs[index];
                    if !job.transfer.state().is_terminal() {
                        fail_if_active(&mut job.transfer, other.to_string());
                        changed_transfer = Some(job.transfer.clone());
                    }
                }
                None => {
                    let job = &mut state.jobs[index];
                    if job.transfer.state() != TransferState::Done {
                        if job.transfer.state() == TransferState::Queued {
                            let _ = job.transfer.start();
                        }
                        if job.transfer.state() == TransferState::Running {
                            let _ = job.transfer.complete();
                        }
                        changed_transfer = Some(job.transfer.clone());
                    }
                }
            }
            state.jobs[index].cancel_requested = false;
        }

        if let Some(transfer) = changed_transfer {
            self.event_sink.emit(AppEvent::TransferUpdated { transfer });
        }
        if let Some(until) = schedule_resume {
            self.schedule_resume(until);
        }
        self.emit_changed();
        self.pump();
    }

    fn schedule_resume(&self, until: DateTime<Utc>) {
        let delay = (until - self.clock.now())
            .to_std()
            .unwrap_or(Duration::ZERO);
        let sleep = self.timer.sleep(delay);
        let this = self.clone();
        self.spawner.spawn(Box::pin(async move {
            sleep.await;
            this.wake_from_rate_limit();
        }));
    }

    fn wake_from_rate_limit(&self) {
        let now = self.clock.now();
        {
            let mut state = self.lock();
            if let Some(until) = state.rate_limited_until
                && until <= now
            {
                state.rate_limited_until = None;
            }
        }
        self.emit_changed();
        self.pump();
    }

    fn emit_changed(&self) {
        self.event_sink.emit(AppEvent::TransferQueueChanged);
    }

    fn lock(&self) -> MutexGuard<'_, QueueState> {
        lock_state(&self.inner)
    }
}

fn lock_state(state: &Mutex<QueueState>) -> MutexGuard<'_, QueueState> {
    // A panic while holding the queue lock must not poison every later call and
    // take the whole app down with it. The queue is internal, and recovering the
    // guard keeps `enqueue`/`status`/event delivery working after a bad job.
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn new_transfer(kind: &JobKind, total: u64) -> Transfer {
    Transfer::new(
        kind.transfer_id().clone(),
        kind.direction(),
        kind.item_id(),
        kind.name().clone(),
        total,
    )
}

fn fail_if_active(transfer: &mut Transfer, message: String) {
    if transfer.state().is_active()
        && let Err(error) = transfer.fail(message)
    {
        tracing::warn!(%error, "could not mark a transfer as failed");
    }
}
