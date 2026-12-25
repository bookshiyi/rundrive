use std::path::{Path, PathBuf};

use async_trait::async_trait;
use rundrive_application::{AppResult, DownloadSink};
use rundrive_domain::{AppError, LocalPath, TransferId};

use crate::fs::staged::{StagedWriter, open_new_private, sync_parent};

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
    writer: StagedWriter,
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
        Ok(Self {
            destination: destination.into_path_buf(),
            partial,
            writer: StagedWriter::new(file),
        })
    }

    async fn commit(&mut self, replace: bool) -> AppResult<()> {
        let writer = self.writer.take_for_commit()?;
        let flushed = StagedWriter::flush_writer(writer).await;
        let result = match flushed {
            Ok(()) if replace => tokio::fs::rename(&self.partial, &self.destination)
                .await
                .map_err(|error| {
                    AppError::Io(format!(
                        "could not commit {}: {error}",
                        self.destination.display()
                    ))
                }),
            Ok(()) => tokio::fs::hard_link(&self.partial, &self.destination)
                .await
                .map_err(|error| {
                    if error.kind() == std::io::ErrorKind::AlreadyExists {
                        AppError::Conflict(format!(
                            "{} appeared while syncing",
                            self.destination.display()
                        ))
                    } else {
                        AppError::Io(format!(
                            "could not commit {}: {error}",
                            self.destination.display()
                        ))
                    }
                })
                .map(|()| {
                    if let Err(error) = std::fs::remove_file(&self.partial)
                        && error.kind() != std::io::ErrorKind::NotFound
                    {
                        tracing::warn!(
                            path = %self.partial.display(),
                            error = %error,
                            "could not remove the staged file after linking it into place"
                        );
                    }
                }),
            Err(error) => Err(error),
        };
        if result.is_ok() {
            self.writer.mark_committed();
            sync_parent(&self.destination).await;
        } else {
            self.writer.mark_aborted();
            let _ = tokio::fs::remove_file(&self.partial).await;
        }
        result
    }
}

#[async_trait]
impl DownloadSink for PartialFile {
    async fn sync(&mut self) -> AppResult<()> {
        self.writer.sync().await
    }

    async fn write_chunk(&mut self, chunk: &[u8]) -> AppResult<()> {
        self.writer.write_chunk(chunk).await
    }

    async fn finish(&mut self) -> AppResult<()> {
        self.commit(true).await
    }

    async fn finish_new(&mut self) -> AppResult<()> {
        self.commit(false).await
    }

    async fn abort(&mut self) {
        if !self.writer.is_active() {
            return;
        }
        // Dropping the writer closes the handle before the unlink on Linux.
        self.writer.mark_aborted();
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
        if self.writer.is_active() {
            // `Drop` cannot await. Prefer the runtime so a dropped sink does not
            // block a worker; fall back to a synchronous unlink off-runtime.
            self.writer.mark_aborted();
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
