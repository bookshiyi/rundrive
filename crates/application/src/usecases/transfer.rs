use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use rundrive_domain::{AppError, Transfer, TransferDirection, TransferId, TransferState};

use crate::AppResult;
use crate::events::AppEvent;
use crate::models::{
    CancelToken, ChunkOutcome, DownloadRequest, SIMPLE_UPLOAD_LIMIT, UPLOAD_CHUNK_SIZE,
    UploadRequest, UploadResult, UploadSession,
};
use crate::ports::{
    Clock, DownloadSink, EventSink, GraphGateway, LocalFileStore, Timer, UploadProgress,
    UploadSource,
};

/// A rate-limited upload chunk is retried in place, so a single Graph throttle
/// does not throw away every byte already committed to the session.
const MAX_CHUNK_BUSY_RETRIES: u8 = 3;

fn emit_transfer(events: &dyn EventSink, transfer: &Transfer) {
    events.emit(AppEvent::TransferUpdated {
        transfer: transfer.clone(),
    });
}

fn average_bps(bytes: u64, elapsed: Duration) -> u64 {
    let seconds = elapsed.as_secs_f64();
    if seconds <= 0.0 {
        return 0;
    }
    (bytes as f64 / seconds).min(u64::MAX as f64).ceil() as u64
}

/// Smoothed bytes-per-second estimate from progress samples.
///
/// The first sample uses the average since the meter was created; later samples
/// are a 50/50 blend of the previous estimate and the interval rate, so single
/// bursty chunks do not make the displayed speed jump wildly.
#[derive(Debug, Clone, Copy)]
struct RateMeter {
    start: Instant,
    start_bytes: u64,
    last_at: Instant,
    last_bytes: u64,
    rate_bps: u64,
}

impl RateMeter {
    fn new(now: Instant) -> Self {
        Self::at(now, 0)
    }

    fn at(now: Instant, bytes_done: u64) -> Self {
        Self {
            start: now,
            start_bytes: bytes_done,
            last_at: now,
            last_bytes: bytes_done,
            rate_bps: 0,
        }
    }

    fn reset(&mut self, now: Instant) {
        *self = Self::new(now);
    }

    fn sample(&mut self, bytes_done: u64, now: Instant) -> u64 {
        if bytes_done < self.last_bytes {
            // An upload session moved its cursor backwards; restart measuring
            // from the new position instead of reporting the old rate.
            *self = Self::at(now, bytes_done);
            return 0;
        }
        let delta = bytes_done.saturating_sub(self.last_bytes);
        if delta == 0 {
            return self.rate_bps;
        }
        let interval = now.saturating_duration_since(self.last_at);
        let interval_rate = average_bps(delta, interval);
        if interval_rate > 0 {
            self.rate_bps = if self.rate_bps == 0 {
                interval_rate
            } else {
                (self.rate_bps.saturating_add(interval_rate)) / 2
            };
        } else if self.rate_bps == 0 {
            // The interval is too short to measure; fall back to the average
            // since the meter started rather than reporting a bogus burst.
            let since_start = bytes_done.saturating_sub(self.start_bytes);
            self.rate_bps = average_bps(since_start, now.saturating_duration_since(self.start));
        }
        // Always advance the baseline when bytes moved so a tiny/zero interval
        // cannot make the same delta count twice.
        self.last_at = now;
        self.last_bytes = bytes_done;
        self.rate_bps
    }
}

fn fail_transfer(events: &dyn EventSink, transfer: &mut Transfer, error: &AppError) {
    if transfer.state() == TransferState::Running {
        let _ = transfer.fail(error.to_string());
    }
    emit_transfer(events, transfer);
}

fn fail_transfer_with_message(events: &dyn EventSink, transfer: &mut Transfer, message: &str) {
    if transfer.state() == TransferState::Running {
        let _ = transfer.fail(message);
    }
    emit_transfer(events, transfer);
}

/// Downloads one remote file into a local target.
pub struct DownloadFile {
    graph: Arc<dyn GraphGateway>,
    local_files: Arc<dyn LocalFileStore>,
    events: Arc<dyn EventSink>,
}

impl DownloadFile {
    pub fn new(
        graph: Arc<dyn GraphGateway>,
        local_files: Arc<dyn LocalFileStore>,
        events: Arc<dyn EventSink>,
    ) -> Self {
        Self {
            graph,
            local_files,
            events,
        }
    }

    pub async fn execute(&self, request: DownloadRequest) -> AppResult<Transfer> {
        let mut transfer = Transfer::new(
            request.transfer_id.clone(),
            TransferDirection::Download,
            Some(request.item_id.clone()),
            request.name.clone(),
            request.size,
        );

        if request.cancel.is_cancelled() {
            transfer.cancel()?;
            emit_transfer(self.events.as_ref(), &transfer);
            return Err(AppError::Cancelled);
        }

        transfer.start()?;
        emit_transfer(self.events.as_ref(), &transfer);
        let download_started = Instant::now();

        let mut sink = match self
            .local_files
            .create_sink(request.destination.as_path(), &request.transfer_id)
            .await
        {
            Ok(sink) => sink,
            Err(error) => {
                fail_transfer(self.events.as_ref(), &mut transfer, &error);
                return Err(error);
            }
        };

        let result = {
            let now = Instant::now();
            let mut progress = ProgressSink {
                inner: sink.as_mut(),
                transfer: &mut transfer,
                events: self.events.as_ref(),
                cancel: &request.cancel,
                last_emitted_bytes: 0,
                last_emitted_at: now,
                rate: RateMeter::new(now),
            };
            self.graph
                .download(&request.item_id, &mut progress, &request.cancel)
                .await
        };

        match result {
            Ok(_) => {
                if request.cancel.is_cancelled() || transfer.state() != TransferState::Running {
                    sink.abort().await;
                    if transfer.state() == TransferState::Running {
                        transfer.cancel()?;
                        emit_transfer(self.events.as_ref(), &transfer);
                    }
                    return Err(AppError::Cancelled);
                }
                if let Err(error) = sink.finish().await {
                    sink.abort().await;
                    fail_transfer(self.events.as_ref(), &mut transfer, &error);
                    return Err(error);
                }
                // The wrapper counted the bytes actually written to the sink;
                // that is authoritative even if the listing size was stale.
                let actual = transfer.bytes_done();
                let average = average_bps(actual, download_started.elapsed());
                transfer.set_speed(average)?;
                transfer.complete_with_bytes(actual)?;
                emit_transfer(self.events.as_ref(), &transfer);
                Ok(transfer)
            }
            Err(error) => {
                sink.abort().await;
                if error.is_cancelled() || request.cancel.is_cancelled() {
                    if transfer.state() == TransferState::Running {
                        transfer.cancel()?;
                        emit_transfer(self.events.as_ref(), &transfer);
                    }
                    return Err(AppError::Cancelled);
                }
                fail_transfer(self.events.as_ref(), &mut transfer, &error);
                Err(error)
            }
        }
    }
}

/// Emits progress at most once per percent of progress or per 200 ms.
///
/// The final `Done`/`Failed`/`Cancelled` event is always emitted by the caller,
/// so suppressing an intermediate event never hides a terminal state.
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(200);

struct ProgressSink<'a> {
    inner: &'a mut dyn DownloadSink,
    transfer: &'a mut Transfer,
    events: &'a dyn EventSink,
    cancel: &'a crate::models::CancelToken,
    last_emitted_bytes: u64,
    last_emitted_at: Instant,
    rate: RateMeter,
}

impl ProgressSink<'_> {
    fn should_emit(&self) -> bool {
        let threshold = (self.transfer.bytes_total() / 100).max(1);
        self.transfer
            .bytes_done()
            .saturating_sub(self.last_emitted_bytes)
            >= threshold
            || self.last_emitted_at.elapsed() >= PROGRESS_EMIT_INTERVAL
    }
}

#[async_trait::async_trait]
impl DownloadSink for ProgressSink<'_> {
    async fn write_chunk(&mut self, chunk: &[u8]) -> AppResult<()> {
        if self.cancel.is_cancelled() {
            return Err(AppError::Cancelled);
        }
        self.inner.write_chunk(chunk).await?;
        // Downloads use the bytes actually streamed; the listing can be stale.
        self.transfer.advance_saturating(chunk.len() as u64)?;
        if self.should_emit() {
            let now = Instant::now();
            let bps = self.rate.sample(self.transfer.bytes_done(), now);
            self.transfer.set_speed(bps)?;
            self.last_emitted_bytes = self.transfer.bytes_done();
            self.last_emitted_at = now;
            self.events.emit(AppEvent::TransferUpdated {
                transfer: self.transfer.clone(),
            });
        }
        Ok(())
    }

    async fn sync(&mut self) -> AppResult<()> {
        self.inner.sync().await
    }

    async fn finish(&mut self) -> AppResult<()> {
        self.inner.finish().await
    }

    async fn finish_new(&mut self) -> AppResult<()> {
        self.inner.finish_new().await
    }

    async fn abort(&mut self) {
        self.inner.abort().await;
    }
}

struct SimpleUploadProgress {
    transfer: Transfer,
    rate: RateMeter,
    last_emitted_bytes: u64,
    last_emitted_at: Instant,
    closed: bool,
}

/// Uploads one local file, choosing simple upload or an upload session based on
/// the file size.
pub struct UploadFile {
    graph: Arc<dyn GraphGateway>,
    local_files: Arc<dyn LocalFileStore>,
    events: Arc<dyn EventSink>,
    timer: Arc<dyn Timer>,
}

impl UploadFile {
    pub fn new(
        graph: Arc<dyn GraphGateway>,
        local_files: Arc<dyn LocalFileStore>,
        events: Arc<dyn EventSink>,
        timer: Arc<dyn Timer>,
    ) -> Self {
        Self {
            graph,
            local_files,
            events,
            timer,
        }
    }

    pub async fn execute(&self, request: UploadRequest) -> AppResult<UploadResult> {
        if request.cancel.is_cancelled() {
            let mut transfer = Transfer::new(
                request.transfer_id.clone(),
                TransferDirection::Upload,
                None,
                request.name.clone(),
                0,
            );
            transfer.cancel()?;
            emit_transfer(self.events.as_ref(), &transfer);
            return Err(AppError::Cancelled);
        }

        request.name.validate_for_upload()?;

        let mut source = self
            .local_files
            .open_source(request.source.as_path())
            .await?;
        let total = source.len();
        let mut transfer = Transfer::new(
            request.transfer_id.clone(),
            TransferDirection::Upload,
            None,
            request.name.clone(),
            total,
        );
        transfer.start()?;
        emit_transfer(self.events.as_ref(), &transfer);

        if total <= SIMPLE_UPLOAD_LIMIT {
            self.simple_upload(&request, source.as_mut(), &mut transfer)
                .await
        } else {
            self.session_upload(&request, source, &mut transfer).await
        }
    }

    async fn simple_upload(
        &self,
        request: &UploadRequest,
        source: &mut dyn UploadSource,
        transfer: &mut Transfer,
    ) -> AppResult<UploadResult> {
        let total = transfer.bytes_total();
        let mut data = Vec::with_capacity(total as usize);
        while data.len() < total as usize {
            if request.cancel.is_cancelled() {
                transfer.cancel()?;
                emit_transfer(self.events.as_ref(), transfer);
                return Err(AppError::Cancelled);
            }
            let max = (total as usize - data.len()).min(UPLOAD_CHUNK_SIZE);
            let chunk = source.read_chunk(max).await?;
            if chunk.is_empty() {
                break;
            }
            if chunk.len() > max {
                return self.protocol_failure(
                    transfer,
                    "upload source returned more bytes than requested",
                );
            }
            data.extend_from_slice(&chunk);
        }
        if data.len() as u64 != total {
            return self.protocol_failure(transfer, "upload source ended before the reported size");
        }
        if request.cancel.is_cancelled() {
            transfer.cancel()?;
            emit_transfer(self.events.as_ref(), transfer);
            return Err(AppError::Cancelled);
        }

        let now = Instant::now();
        let progress_state = Arc::new(Mutex::new(SimpleUploadProgress {
            transfer: transfer.clone(),
            rate: RateMeter::new(now),
            last_emitted_bytes: 0,
            last_emitted_at: now,
            closed: false,
        }));
        let events = self.events.clone();
        let callback_state = progress_state.clone();
        let progress: UploadProgress = Arc::new(move |sent| {
            let Ok(mut state) = callback_state.lock() else {
                return;
            };
            if state.closed || state.transfer.state() != TransferState::Running {
                return;
            }
            let sent = sent.min(total);
            if sent <= state.transfer.bytes_done() || state.transfer.set_progress(sent).is_err() {
                return;
            }
            let now = Instant::now();
            let threshold = (total / 100).max(1);
            if sent.saturating_sub(state.last_emitted_bytes) >= threshold
                || state.last_emitted_at.elapsed() >= PROGRESS_EMIT_INTERVAL
            {
                let bps = state.rate.sample(sent, now);
                let _ = state.transfer.set_speed(bps);
                state.last_emitted_bytes = sent;
                state.last_emitted_at = now;
                // Emit while holding the progress lock so a terminal event
                // cannot slip ahead of this Running update.
                events.emit(AppEvent::TransferUpdated {
                    transfer: state.transfer.clone(),
                });
            }
        });

        let upload_started = Instant::now();
        let result = self
            .graph
            .upload_small_with_progress(
                &request.parent_id,
                &request.name,
                data.into(),
                &request.cancel,
                progress,
            )
            .await;
        if let Ok(mut state) = progress_state.lock() {
            state.closed = true;
            if transfer.state() == TransferState::Running {
                let done = state.transfer.bytes_done();
                if done > transfer.bytes_done() {
                    let _ = transfer.set_progress(done);
                }
                if state.transfer.speed_bps() > 0 {
                    let _ = transfer.set_speed(state.transfer.speed_bps());
                }
            }
        }
        match result {
            Ok(item) => {
                let average = average_bps(total, upload_started.elapsed());
                transfer.set_speed(average)?;
                transfer.complete()?;
                emit_transfer(self.events.as_ref(), transfer);
                Ok(UploadResult {
                    item,
                    transfer: transfer.clone(),
                })
            }
            Err(error) => {
                if error.is_cancelled() {
                    if transfer.state() == TransferState::Running {
                        transfer.cancel()?;
                        emit_transfer(self.events.as_ref(), transfer);
                    }
                } else {
                    fail_transfer(self.events.as_ref(), transfer, &error);
                }
                Err(error)
            }
        }
    }

    async fn session_upload(
        &self,
        request: &UploadRequest,
        mut source: Box<dyn UploadSource>,
        transfer: &mut Transfer,
    ) -> AppResult<UploadResult> {
        let total = transfer.bytes_total();
        let mut session = match self
            .graph
            .create_upload_session(&request.parent_id, &request.name, &request.cancel)
            .await
        {
            Ok(session) => session,
            Err(error) => {
                if error.is_cancelled() {
                    if transfer.state() == TransferState::Running {
                        transfer.cancel()?;
                        emit_transfer(self.events.as_ref(), transfer);
                    }
                } else {
                    fail_transfer(self.events.as_ref(), transfer, &error);
                }
                return Err(error);
            }
        };

        let mut upload_started = Instant::now();
        let mut rate = RateMeter::new(upload_started);
        let mut offset = 0u64;
        let mut restarted = false;
        let mut rewinds = 0u8;
        // One chunk per iteration for a healthy session, plus one full replay
        // after a restart. A server that keeps asking for the same or an
        // ever-earlier range must fail instead of spinning forever.
        let max_iterations = (total / UPLOAD_CHUNK_SIZE as u64)
            .saturating_mul(2)
            .saturating_add(32);
        let mut iterations = 0u64;
        loop {
            iterations += 1;
            if iterations > max_iterations {
                self.cancel_session(&session).await;
                return self.protocol_failure(transfer, "upload session made no progress");
            }
            if request.cancel.is_cancelled() {
                self.cancel_session(&session).await;
                transfer.cancel()?;
                emit_transfer(self.events.as_ref(), transfer);
                return Err(AppError::Cancelled);
            }
            if offset >= total {
                self.cancel_session(&session).await;
                return self.protocol_failure(transfer, "upload session did not report completion");
            }

            // Graph reports the absolute range it expects, which may differ
            // from the previous chunk end. Seek before every read so the bytes
            // in Content-Range always match the source position.
            if let Err(error) = source.seek_to(offset).await {
                self.cancel_session(&session).await;
                fail_transfer(self.events.as_ref(), transfer, &error);
                return Err(error);
            }

            let remaining = (total - offset) as usize;
            let max = remaining.min(UPLOAD_CHUNK_SIZE);
            let chunk = match source.read_chunk(max).await {
                Ok(chunk) => chunk,
                Err(error) => {
                    self.cancel_session(&session).await;
                    fail_transfer(self.events.as_ref(), transfer, &error);
                    return Err(error);
                }
            };
            if chunk.is_empty() {
                self.cancel_session(&session).await;
                return self
                    .protocol_failure(transfer, "upload source ended before the reported size");
            }
            if chunk.len() > max {
                self.cancel_session(&session).await;
                return self.protocol_failure(
                    transfer,
                    "upload source returned more bytes than requested",
                );
            }

            let chunk_len = chunk.len() as u64;
            let outcome = self
                .upload_chunk_with_retry(&session, offset, total, chunk.into(), &request.cancel)
                .await;
            let outcome = match outcome {
                Ok(outcome) => outcome,
                Err(AppError::UploadSessionExpired) if !restarted => {
                    restarted = true;
                    self.cancel_session(&session).await;
                    match self
                        .graph
                        .create_upload_session(&request.parent_id, &request.name, &request.cancel)
                        .await
                    {
                        Ok(new_session) => session = new_session,
                        Err(error) => {
                            if error.is_cancelled() {
                                if transfer.state() == TransferState::Running {
                                    transfer.cancel()?;
                                    emit_transfer(self.events.as_ref(), transfer);
                                }
                            } else {
                                fail_transfer(self.events.as_ref(), transfer, &error);
                            }
                            return Err(error);
                        }
                    }
                    source = match self.local_files.open_source(request.source.as_path()).await {
                        Ok(source) => source,
                        Err(error) => {
                            self.cancel_session(&session).await;
                            fail_transfer(self.events.as_ref(), transfer, &error);
                            return Err(error);
                        }
                    };
                    offset = 0;
                    if let Err(error) = transfer.rewind() {
                        let error: AppError = error.into();
                        self.cancel_session(&session).await;
                        fail_transfer(self.events.as_ref(), transfer, &error);
                        return Err(error);
                    }
                    upload_started = Instant::now();
                    rate.reset(upload_started);
                    continue;
                }
                Err(error) => {
                    self.cancel_session(&session).await;
                    if error.is_cancelled() {
                        if transfer.state() == TransferState::Running {
                            transfer.cancel()?;
                            emit_transfer(self.events.as_ref(), transfer);
                        }
                    } else {
                        fail_transfer(self.events.as_ref(), transfer, &error);
                    }
                    return Err(error);
                }
            };

            match outcome {
                ChunkOutcome::Complete(item) => {
                    let average = average_bps(total, upload_started.elapsed());
                    transfer.set_speed(average)?;
                    transfer.complete()?;
                    emit_transfer(self.events.as_ref(), transfer);
                    return Ok(UploadResult {
                        item,
                        transfer: transfer.clone(),
                    });
                }
                ChunkOutcome::InProgress { next_offset } => {
                    let next = match next_offset {
                        Some(next) => next,
                        None => offset + chunk_len,
                    };
                    // `next == offset` means the server made no progress and
                    // retrying the same range forever would loop.
                    if next == offset || next > total {
                        self.cancel_session(&session).await;
                        return self.protocol_failure(
                            transfer,
                            "upload session reported an invalid next offset",
                        );
                    }
                    if next < offset {
                        rewinds += 1;
                        if rewinds > 4 {
                            self.cancel_session(&session).await;
                            return self.protocol_failure(
                                transfer,
                                "upload session kept rewinding progress",
                            );
                        }
                    }
                    offset = next;
                    if let Err(error) = transfer.set_progress(next) {
                        let error: AppError = error.into();
                        self.cancel_session(&session).await;
                        fail_transfer(self.events.as_ref(), transfer, &error);
                        return Err(error);
                    }
                    let bps = rate.sample(next, Instant::now());
                    if let Err(error) = transfer.set_speed(bps) {
                        let error: AppError = error.into();
                        self.cancel_session(&session).await;
                        fail_transfer(self.events.as_ref(), transfer, &error);
                        return Err(error);
                    }
                    emit_transfer(self.events.as_ref(), transfer);
                }
            }
        }
    }

    /// Sends one chunk, retrying the same range while Graph reports `Busy`.
    ///
    /// The session is preserved, so a throttle after several committed chunks
    /// cannot cause the whole file to be uploaded again. Once the bounded
    /// retries are exhausted the error is surfaced to the queue, which pauses
    /// all transfers and applies the normal rate-limit policy.
    async fn upload_chunk_with_retry(
        &self,
        session: &UploadSession,
        offset: u64,
        total: u64,
        data: bytes::Bytes,
        cancel: &CancelToken,
    ) -> AppResult<ChunkOutcome> {
        let mut retries = 0u8;
        loop {
            // A retry pause is a cancellation point: never send the chunk again
            // after the user has cancelled the transfer.
            if cancel.is_cancelled() {
                return Err(AppError::Cancelled);
            }
            match self
                .graph
                .upload_chunk(session, offset, total, data.clone(), cancel)
                .await
            {
                Err(AppError::Busy { retry_after_secs }) if retries < MAX_CHUNK_BUSY_RETRIES => {
                    let pause_secs = retry_after_secs
                        .unwrap_or(crate::transfer_queue::DEFAULT_RATE_LIMIT_PAUSE_SECS);
                    if pause_secs > crate::transfer_queue::MAX_RATE_LIMIT_PAUSE_SECS {
                        // A pause beyond the queue's own cap: let the queue
                        // apply its policy instead of retrying before the
                        // server's window.
                        return Err(AppError::Busy { retry_after_secs });
                    }
                    retries += 1;
                    tracing::info!(
                        retry = retries,
                        pause_secs,
                        "rate limited while uploading a chunk; retrying in place"
                    );
                    // Sleep in short steps so cancellation is observed within
                    // a second instead of after a long Retry-After pause.
                    let mut remaining = pause_secs;
                    while remaining > 0 {
                        if cancel.is_cancelled() {
                            return Err(AppError::Cancelled);
                        }
                        let step = remaining.min(1);
                        self.timer.sleep(Duration::from_secs(step)).await;
                        remaining -= step;
                    }
                }
                other => return other,
            }
        }
    }

    fn protocol_failure(&self, transfer: &mut Transfer, message: &str) -> AppResult<UploadResult> {
        let error = AppError::Protocol(message.to_string());
        fail_transfer_with_message(self.events.as_ref(), transfer, message);
        Err(error)
    }

    async fn cancel_session(&self, session: &UploadSession) {
        // Cleanup runs after the user's token has already been cancelled (or
        // after a protocol failure). A fresh token lets the DELETE actually
        // release the remote session instead of being aborted immediately.
        let cleanup_cancel = CancelToken::new();
        if let Err(error) = self
            .graph
            .cancel_upload_session(session, &cleanup_cancel)
            .await
        {
            tracing::warn!(error = %error, "failed to cancel upload session");
        }
    }
}

/// Generates short, unique transfer ids for the transfer queue.
///
/// Clones share the same counter, so the sequence never resets.
#[derive(Clone)]
pub struct TransferIdFactory {
    clock: Arc<dyn Clock>,
    counter: Arc<AtomicU64>,
}

impl TransferIdFactory {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            counter: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn next(&self, prefix: &str) -> TransferId {
        // The prefix is caller-supplied; sanitize it so the generated id always
        // fits the domain limit instead of silently falling back to a different
        // id when a long or malformed prefix is passed.
        let mut prefix: String = prefix
            .chars()
            .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
            .take(32)
            .collect();
        if prefix.is_empty() {
            prefix.push_str("transfer");
        }
        let sequence = self.counter.fetch_add(1, Ordering::Relaxed);
        let raw = format!(
            "{prefix}-{}-{sequence}",
            self.clock.now().timestamp_millis()
        );
        TransferId::new(raw).expect("generated transfer id is within the domain limits")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_meter_uses_average_then_smooths_interval_samples() {
        let start = Instant::now();
        let mut meter = RateMeter::new(start);
        assert_eq!(meter.sample(1_000, start + Duration::from_secs(1)), 1_000);
        assert_eq!(
            meter.sample(4_000, start + Duration::from_secs(2)),
            2_000,
            "3000 B/s interval blended 50/50 with the previous 1000 B/s estimate"
        );
        assert_eq!(
            meter.sample(4_000, start + Duration::from_secs(3)),
            2_000,
            "no new bytes keeps the previous estimate"
        );

        meter.reset(start + Duration::from_secs(4));
        assert_eq!(meter.sample(500, start + Duration::from_secs(5)), 500);
    }

    #[test]
    fn rate_meter_restarts_when_progress_rewinds() {
        let start = Instant::now();
        let mut meter = RateMeter::new(start);
        assert_eq!(meter.sample(1_000, start + Duration::from_secs(1)), 1_000);
        assert_eq!(meter.sample(100, start + Duration::from_secs(2)), 0);
        assert_eq!(meter.sample(600, start + Duration::from_secs(3)), 500);
    }

    #[test]
    fn rate_meter_handles_zero_intervals_and_slow_transfers() {
        let start = Instant::now();
        let mut meter = RateMeter::new(start);
        assert_eq!(meter.sample(100, start), 0);
        assert_eq!(
            meter.sample(200, start + Duration::from_secs(1)),
            100,
            "baseline advances even when the first interval was too short"
        );

        let mut slow = RateMeter::new(start);
        assert_eq!(
            slow.sample(1, start + Duration::from_secs(10)),
            1,
            "sub-1 B/s transfers keep a positive rounded rate"
        );
    }
}
