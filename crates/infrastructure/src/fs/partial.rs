use std::path::{Path, PathBuf};

use async_trait::async_trait;
use rundrive_application::{AppResult, DownloadSink};
use rundrive_domain::{AppError, LocalPath, TransferId};
use tokio::fs::File;
use tokio::io::{AsyncWriteExt, BufWriter};

enum SinkState {
    Open(BufWriter<File>),
    /// `finish` is awaiting flush/fsync/rename; Drop must still clean the partial.
    Closing,
    Committed,
    Aborted,
}

/// Downloads are streamed into a transfer-unique partial file and only renamed
/// after a successful `finish`. `abort` and `Drop` remove only that transfer's
/// partial file, so two downloads to the same destination cannot corrupt each
/// other.
///
/// The state machine is explicit: a sink is writable only while open, and a
/// second `finish` after commit or abort is an error rather than a silent
/// success. `abort` itself is idempotent.
pub struct PartialFile {
    destination: PathBuf,
    partial: PathBuf,
    state: SinkState,
}

impl PartialFile {
    pub async fn create(destination: &Path, transfer_id: &TransferId) -> AppResult<Self> {
        let destination = LocalPath::new(destination.to_path_buf())?;
        let partial = destination.partial_path_for(transfer_id)?;
        // `create_new` (O_CREAT|O_EXCL) refuses to follow a pre-existing file
        // or symlink at the predictable partial path. A leftover regular file
        // from a failed transfer is unlinked and retried once so retrying the
        // same transfer id can recover; symlinks and directories are refused.
        let file = match open_new_private(&partial) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                let metadata = std::fs::symlink_metadata(&partial).map_err(|error| {
                    AppError::Io(format!("could not inspect {}: {error}", partial.display()))
                })?;
                if !metadata.file_type().is_file() {
                    return Err(AppError::Io(format!(
                        "could not create {}: an existing symlink or non-file is in the way",
                        partial.display()
                    )));
                }
                std::fs::remove_file(&partial).map_err(|error| {
                    AppError::Io(format!(
                        "could not remove stale partial {}: {error}",
                        partial.display()
                    ))
                })?;
                open_new_private(&partial).map_err(|error| {
                    AppError::Io(format!("could not create {}: {error}", partial.display()))
                })?
            }
            Err(error) => {
                return Err(AppError::Io(format!(
                    "could not create {}: {error}",
                    partial.display()
                )));
            }
        };
        let file = File::from_std(file);
        Ok(Self {
            destination: destination.into_path_buf(),
            partial,
            state: SinkState::Open(BufWriter::new(file)),
        })
    }
}

fn open_new_private(partial: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(partial)
}

#[async_trait]
impl DownloadSink for PartialFile {
    async fn sync(&mut self) -> AppResult<()> {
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

    async fn write_chunk(&mut self, chunk: &[u8]) -> AppResult<()> {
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

    async fn finish(&mut self) -> AppResult<()> {
        let mut writer = match std::mem::replace(&mut self.state, SinkState::Closing) {
            SinkState::Open(writer) => writer,
            other => {
                // Preserve Committed/Aborted; a rejected second finish must not
                // silently turn a committed sink back into an aborted one.
                self.state = other;
                return Err(AppError::Io(
                    "download target is already closed".to_string(),
                ));
            }
        };
        let flushed = match writer.flush().await {
            Ok(()) => writer.get_ref().sync_all().await,
            Err(error) => Err(error),
        };
        drop(writer);
        let result = match flushed {
            Ok(()) => tokio::fs::rename(&self.partial, &self.destination)
                .await
                .map_err(|error| {
                    AppError::Io(format!(
                        "could not commit {}: {error}",
                        self.destination.display()
                    ))
                }),
            Err(error) => Err(AppError::Io(error.to_string())),
        };
        if result.is_ok() {
            self.state = SinkState::Committed;
            sync_parent(&self.destination).await;
        } else {
            self.state = SinkState::Aborted;
            let _ = tokio::fs::remove_file(&self.partial).await;
        }
        result
    }

    async fn abort(&mut self) {
        if !matches!(self.state, SinkState::Open(_) | SinkState::Closing) {
            return;
        }
        // Dropping the writer closes the handle before the unlink on Linux.
        self.state = SinkState::Aborted;
        if let Err(error) = tokio::fs::remove_file(&self.partial).await
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(
                path = %self.partial.display(),
                error = %error,
                "could not remove partial download"
            );
        }
    }
}

impl Drop for PartialFile {
    fn drop(&mut self) {
        if matches!(self.state, SinkState::Open(_) | SinkState::Closing) {
            // `Drop` cannot await. Prefer the runtime so a dropped sink does not
            // block a worker; fall back to a synchronous unlink off-runtime.
            self.state = SinkState::Aborted;
            let partial = self.partial.clone();
            match tokio::runtime::Handle::try_current() {
                Ok(handle) => {
                    handle.spawn(async move {
                        let _ = tokio::fs::remove_file(partial).await;
                    });
                }
                Err(_) => {
                    let _ = std::fs::remove_file(&self.partial);
                }
            }
        }
    }
}

async fn sync_parent(path: &Path) {
    if let Some(parent) = path.parent()
        && let Ok(dir) = File::open(parent).await
    {
        let _ = dir.sync_all().await;
    }
}
