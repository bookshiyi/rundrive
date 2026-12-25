use std::path::Path;

use rundrive_application::AppResult;
use rundrive_domain::AppError;
use tokio::io::{AsyncWriteExt, BufWriter};

enum SinkState {
    Open(BufWriter<tokio::fs::File>),
    /// A commit is awaiting fsync/rename; Drop must still clean the partial.
    Closing,
    Committed,
    Aborted,
}

/// Shared state machine for a staged download file.
///
/// A sink is writable only while open; a second commit after commit or abort is
/// an error, and callers decide how to remove the staging path after a failed
/// commit or when dropped.
pub(crate) struct StagedWriter {
    state: SinkState,
}

impl StagedWriter {
    pub(crate) fn new(file: std::fs::File) -> Self {
        Self {
            state: SinkState::Open(BufWriter::new(tokio::fs::File::from_std(file))),
        }
    }

    pub(crate) async fn write_chunk(&mut self, chunk: &[u8]) -> AppResult<()> {
        let SinkState::Open(writer) = &mut self.state else {
            return Err(AppError::Io(
                "download target is already closed".to_string(),
            ));
        };
        writer
            .write_all(chunk)
            .await
            .map_err(|error| AppError::Io(error.to_string()))
    }

    pub(crate) async fn sync(&mut self) -> AppResult<()> {
        let SinkState::Open(writer) = &mut self.state else {
            return Err(AppError::Io(
                "download target is already closed".to_string(),
            ));
        };
        writer
            .flush()
            .await
            .map_err(|error| AppError::Io(error.to_string()))?;
        writer
            .get_ref()
            .sync_all()
            .await
            .map_err(|error| AppError::Io(error.to_string()))
    }

    /// Takes the writer for commit, returning an error if the sink is no longer open.
    pub(crate) fn take_for_commit(&mut self) -> AppResult<BufWriter<tokio::fs::File>> {
        match std::mem::replace(&mut self.state, SinkState::Closing) {
            SinkState::Open(writer) => Ok(writer),
            other => {
                self.state = other;
                Err(AppError::Io(
                    "download target is already closed".to_string(),
                ))
            }
        }
    }

    /// Flushes and fsyncs the taken writer before the commit operation.
    pub(crate) async fn flush_writer(writer: BufWriter<tokio::fs::File>) -> AppResult<()> {
        let mut writer = writer;
        let result = match writer.flush().await {
            Ok(()) => writer.get_ref().sync_all().await,
            Err(error) => Err(error),
        };
        drop(writer);
        result.map_err(|error| AppError::Io(error.to_string()))
    }

    pub(crate) fn mark_committed(&mut self) {
        self.state = SinkState::Committed;
    }

    pub(crate) fn mark_aborted(&mut self) {
        self.state = SinkState::Aborted;
    }

    pub(crate) fn is_active(&self) -> bool {
        matches!(self.state, SinkState::Open(_) | SinkState::Closing)
    }
}

/// Opens a new private (`0600` on Unix) file, refusing an existing path.
pub(crate) fn open_new_private(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

/// Best-effort fsync of the parent directory after a commit.
pub(crate) async fn sync_parent(path: &Path) {
    if let Some(parent) = path.parent()
        && let Ok(dir) = tokio::fs::File::open(parent).await
    {
        let _ = dir.sync_all().await;
    }
}
