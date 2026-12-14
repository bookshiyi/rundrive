use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use rundrive_application::{AppResult, DownloadSink};
use rundrive_domain::{AppError, LocalPath, TransferId};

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
    pub fn create(destination: &Path, transfer_id: &TransferId) -> AppResult<Self> {
        let destination = LocalPath::new(destination.to_path_buf())?;
        let partial = destination.partial_path_for(transfer_id)?;
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&partial)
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

impl rundrive_application::DownloadSink for PartialFile {
    fn write_chunk(&mut self, chunk: &[u8]) -> AppResult<()> {
        let writer = self
            .writer
            .as_mut()
            .ok_or_else(|| AppError::Io("download target is already closed".to_string()))?;
        writer
            .write_all(chunk)
            .map_err(|error| AppError::Io(error.to_string()))
    }

    fn finish(&mut self) -> AppResult<()> {
        let Some(mut writer) = self.writer.take() else {
            return Ok(());
        };
        let flushed = writer
            .flush()
            .map_err(|error| AppError::Io(error.to_string()))
            .and_then(|_| {
                writer
                    .get_ref()
                    .sync_all()
                    .map_err(|error| AppError::Io(error.to_string()))
            });
        drop(writer);
        let result = flushed.and_then(|_| {
            std::fs::rename(&self.partial, &self.destination).map_err(|error| {
                AppError::Io(format!(
                    "could not commit {}: {error}",
                    self.destination.display()
                ))
            })
        });
        if result.is_ok() {
            sync_parent(&self.destination);
        } else {
            let _ = std::fs::remove_file(&self.partial);
        }
        result
    }

    fn abort(&mut self) {
        self.writer.take();
        if let Err(error) = std::fs::remove_file(&self.partial)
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
        if self.writer.is_some() {
            self.abort();
        }
    }
}

fn sync_parent(path: &Path) {
    if let Some(parent) = path.parent()
        && let Ok(dir) = File::open(parent)
    {
        let _ = dir.sync_all();
    }
}
