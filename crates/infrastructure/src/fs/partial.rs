use std::path::{Path, PathBuf};

use async_trait::async_trait;
use rundrive_application::{AppResult, DownloadSink};
use rundrive_domain::{AppError, LocalPath, TransferId};
use tokio::fs::{File, OpenOptions};
use tokio::io::{AsyncWriteExt, BufWriter};

/// Downloads are streamed into a transfer-unique partial file and only renamed
/// after a successful `finish`. `abort` and `Drop` remove only that transfer's
/// partial file, so two downloads to the same destination cannot corrupt each
/// other.
pub struct PartialFile {
    destination: PathBuf,
    partial: PathBuf,
    writer: Option<BufWriter<File>>,
}

impl PartialFile {
    pub async fn create(destination: &Path, transfer_id: &TransferId) -> AppResult<Self> {
        let destination = LocalPath::new(destination.to_path_buf())?;
        let partial = destination.partial_path_for(transfer_id)?;
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&partial)
            .await
            .map_err(|error| {
                AppError::Io(format!("could not create {}: {error}", partial.display()))
            })?;
        Ok(Self {
            destination: destination.into_path_buf(),
            partial,
            writer: Some(BufWriter::new(file)),
        })
    }

    pub fn partial_path(&self) -> &Path {
        &self.partial
    }
}

#[async_trait]
impl DownloadSink for PartialFile {
    async fn write_chunk(&mut self, chunk: &[u8]) -> AppResult<()> {
        let writer = self
            .writer
            .as_mut()
            .ok_or_else(|| AppError::Io("download target is already closed".to_string()))?;
        writer
            .write_all(chunk)
            .await
            .map_err(|error| AppError::Io(error.to_string()))
    }

    async fn finish(&mut self) -> AppResult<()> {
        let Some(mut writer) = self.writer.take() else {
            return Ok(());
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
            sync_parent(&self.destination).await;
        } else {
            let _ = tokio::fs::remove_file(&self.partial).await;
        }
        result
    }

    async fn abort(&mut self) {
        self.writer.take();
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
        if self.writer.take().is_some() {
            // `Drop` cannot await. Prefer the runtime so a dropped sink does not
            // block a worker; fall back to a synchronous unlink off-runtime.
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
