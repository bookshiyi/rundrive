use std::sync::Arc;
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
    Clock, DownloadSink, EventSink, GraphGateway, LocalFileStore, Timer, UploadSource,
};

/// A rate-limited upload chunk is retried in place, so a single Graph throttle
/// does not throw away every byte already committed to the session.
const MAX_CHUNK_BUSY_RETRIES: u8 = 3;

fn emit_transfer(events: &dyn EventSink, transfer: &Transfer) {
    events.emit(AppEvent::TransferUpdated {
        transfer: transfer.clone(),
    });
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
            let mut progress = ProgressSink {
                inner: sink.as_mut(),
                transfer: &mut transfer,
                events: self.events.as_ref(),
                cancel: &request.cancel,
                last_emitted_bytes: 0,
                last_emitted_at: Instant::now(),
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
            self.last_emitted_bytes = self.transfer.bytes_done();
            self.last_emitted_at = Instant::now();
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
            transfer.advance(chunk.len() as u64)?;
            emit_transfer(self.events.as_ref(), transfer);
        }
        if data.len() as u64 != total {
            return self.protocol_failure(transfer, "upload source ended before the reported size");
        }
        if request.cancel.is_cancelled() {
            transfer.cancel()?;
            emit_transfer(self.events.as_ref(), transfer);
            return Err(AppError::Cancelled);
        }

        match self
            .graph
            .upload_small(
                &request.parent_id,
                &request.name,
                data.into(),
                &request.cancel,
            )
            .await
        {
            Ok(item) => {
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
