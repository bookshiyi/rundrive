use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use rundrive_domain::{AppError, Transfer, TransferDirection, TransferId, TransferState};

use crate::AppResult;
use crate::events::AppEvent;
use crate::models::{
    ChunkOutcome, DownloadRequest, SIMPLE_UPLOAD_LIMIT, UPLOAD_CHUNK_SIZE, UploadRequest,
    UploadResult, UploadSession,
};
use crate::ports::{Clock, DownloadSink, EventSink, GraphGateway, LocalFileStore, UploadSource};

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
            self.emit(&transfer);
            return Err(AppError::Cancelled);
        }

        transfer.start()?;
        self.emit(&transfer);

        let mut sink = match self
            .local_files
            .create_sink(request.destination.as_path())
            .await
        {
            Ok(sink) => sink,
            Err(error) => {
                self.mark_failed(&mut transfer, &error);
                return Err(error);
            }
        };

        let result = {
            let mut progress = ProgressSink {
                inner: sink.as_mut(),
                transfer: &mut transfer,
                events: self.events.as_ref(),
                cancel: &request.cancel,
            };
            self.graph
                .download(
                    &request.drive_id,
                    &request.item_id,
                    &mut progress,
                    &request.cancel,
                )
                .await
        };

        match result {
            Ok(_) => {
                if let Err(error) = sink.finish() {
                    sink.abort();
                    self.mark_failed(&mut transfer, &error);
                    return Err(error);
                }
                transfer.complete()?;
                self.emit(&transfer);
                Ok(transfer)
            }
            Err(error) => {
                sink.abort();
                if error.is_cancelled() {
                    if transfer.state() == TransferState::Running {
                        transfer.cancel()?;
                        self.emit(&transfer);
                    }
                } else {
                    self.mark_failed(&mut transfer, &error);
                }
                Err(error)
            }
        }
    }

    fn mark_failed(&self, transfer: &mut Transfer, error: &AppError) {
        if transfer.state() == TransferState::Running {
            let _ = transfer.fail(error.to_string());
        }
        self.emit(transfer);
    }

    fn emit(&self, transfer: &Transfer) {
        self.events.emit(AppEvent::TransferUpdated {
            transfer: transfer.clone(),
        });
    }
}

struct ProgressSink<'a> {
    inner: &'a mut dyn DownloadSink,
    transfer: &'a mut Transfer,
    events: &'a dyn EventSink,
    cancel: &'a crate::models::CancelToken,
}

impl DownloadSink for ProgressSink<'_> {
    fn write_chunk(&mut self, chunk: &[u8]) -> AppResult<()> {
        if self.cancel.is_cancelled() {
            return Err(AppError::Cancelled);
        }
        self.inner.write_chunk(chunk)?;
        self.transfer.advance(chunk.len() as u64)?;
        self.events.emit(AppEvent::TransferUpdated {
            transfer: self.transfer.clone(),
        });
        Ok(())
    }

    fn finish(&mut self) -> AppResult<()> {
        self.inner.finish()
    }

    fn abort(&mut self) {
        self.inner.abort();
    }
}

/// Uploads one local file, choosing simple upload or an upload session based on
/// the file size.
pub struct UploadFile {
    graph: Arc<dyn GraphGateway>,
    local_files: Arc<dyn LocalFileStore>,
    events: Arc<dyn EventSink>,
}

impl UploadFile {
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
            self.emit(&transfer);
            return Err(AppError::Cancelled);
        }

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
        self.emit(&transfer);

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
                self.emit(transfer);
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
            self.emit(transfer);
        }
        if data.len() as u64 != total {
            return self.protocol_failure(transfer, "upload source ended before the reported size");
        }
        if request.cancel.is_cancelled() {
            transfer.cancel()?;
            self.emit(transfer);
            return Err(AppError::Cancelled);
        }

        match self
            .graph
            .upload_small(&request.drive_id, &request.parent_id, &request.name, data)
            .await
        {
            Ok(item) => {
                transfer.complete()?;
                self.emit(transfer);
                Ok(UploadResult {
                    item,
                    transfer: transfer.clone(),
                })
            }
            Err(error) => {
                self.mark_failed(transfer, &error);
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
            .create_upload_session(&request.drive_id, &request.parent_id, &request.name, total)
            .await
        {
            Ok(session) => session,
            Err(error) => {
                self.mark_failed(transfer, &error);
                return Err(error);
            }
        };

        let mut offset = 0u64;
        let mut restarted = false;
        loop {
            if request.cancel.is_cancelled() {
                self.cancel_session(&session).await;
                transfer.cancel()?;
                self.emit(transfer);
                return Err(AppError::Cancelled);
            }
            if offset >= total {
                self.cancel_session(&session).await;
                return self.protocol_failure(transfer, "upload session did not report completion");
            }

            let remaining = (total - offset) as usize;
            let max = remaining.min(UPLOAD_CHUNK_SIZE);
            let chunk = source.read_chunk(max).await?;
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

            let outcome = self
                .graph
                .upload_chunk(&session, offset, total, &chunk)
                .await;
            let outcome = match outcome {
                Ok(outcome) => outcome,
                Err(AppError::UploadSessionExpired) if !restarted => {
                    restarted = true;
                    self.cancel_session(&session).await;
                    match self
                        .graph
                        .create_upload_session(
                            &request.drive_id,
                            &request.parent_id,
                            &request.name,
                            total,
                        )
                        .await
                    {
                        Ok(new_session) => session = new_session,
                        Err(error) => {
                            self.mark_failed(transfer, &error);
                            return Err(error);
                        }
                    }
                    source = self
                        .local_files
                        .open_source(request.source.as_path())
                        .await?;
                    offset = 0;
                    continue;
                }
                Err(error) => {
                    self.cancel_session(&session).await;
                    self.mark_failed(transfer, &error);
                    return Err(error);
                }
            };

            transfer.advance(chunk.len() as u64)?;

            match outcome {
                ChunkOutcome::Complete(item) => {
                    transfer.complete()?;
                    self.emit(transfer);
                    return Ok(UploadResult {
                        item,
                        transfer: transfer.clone(),
                    });
                }
                ChunkOutcome::InProgress { next_offset } => {
                    let next = match next_offset {
                        Some(next) => next,
                        None => offset + chunk.len() as u64,
                    };
                    if next <= offset || next > total {
                        self.cancel_session(&session).await;
                        return self.protocol_failure(
                            transfer,
                            "upload session reported an invalid next offset",
                        );
                    }
                    offset = next;
                    self.emit(transfer);
                }
            }
        }
    }

    fn protocol_failure(&self, transfer: &mut Transfer, message: &str) -> AppResult<UploadResult> {
        let error = AppError::Protocol(message.to_string());
        if transfer.state() == TransferState::Running {
            let _ = transfer.fail(message);
        }
        self.emit(transfer);
        Err(error)
    }

    fn mark_failed(&self, transfer: &mut Transfer, error: &AppError) {
        if transfer.state() == TransferState::Running {
            let _ = transfer.fail(error.to_string());
        }
        self.emit(transfer);
    }

    fn emit(&self, transfer: &Transfer) {
        self.events.emit(AppEvent::TransferUpdated {
            transfer: transfer.clone(),
        });
    }

    async fn cancel_session(&self, session: &UploadSession) {
        if let Err(error) = self.graph.cancel_upload_session(session).await {
            tracing::warn!(error = %error, "failed to cancel upload session");
        }
    }
}

/// Generates short, unique transfer ids for the transfer queue.
///
/// Clones share the same counter, so holding a factory (or calling
/// `AppServices::transfer_ids`) never resets the sequence.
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
        let prefix = if prefix.is_empty() {
            "transfer"
        } else {
            prefix
        };
        let sequence = self.counter.fetch_add(1, Ordering::Relaxed);
        let raw = format!(
            "{prefix}-{}-{sequence}",
            self.clock.now().timestamp_millis()
        );
        TransferId::new(raw).unwrap_or_else(|_| {
            TransferId::new(format!("transfer-{sequence}")).expect("id is valid")
        })
    }
}
