use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use cap_std::fs::{Dir, OpenOptions};
use rundrive_application::{AppResult, DownloadSink};
use rundrive_domain::{AppError, LocalPath, TransferId};
use tokio::io::AsyncWriteExt;
use tokio::io::BufWriter;

enum SinkState {
    Open(BufWriter<tokio::fs::File>),
    /// `finish` is awaiting fsync/rename; Drop must still clean the partial.
    Closing,
    Committed,
    Aborted,
}

/// A staging file created and renamed beneath a capability directory.
///
/// Every path is relative to a `cap_std::fs::Dir`; on Linux cap-std resolves it
/// with `openat2(RESOLVE_BENEATH)`, so a symlinked parent cannot redirect the
/// write or the final rename outside the sync root.
pub struct ContainedPartialFile {
    dir: Arc<Dir>,
    partial: PathBuf,
    destination: PathBuf,
    state: SinkState,
}

impl ContainedPartialFile {
    pub fn create(
        dir: Arc<Dir>,
        root: &Path,
        destination: &Path,
        transfer_id: &TransferId,
    ) -> AppResult<Self> {
        let relative = destination
            .strip_prefix(root)
            .map_err(|_| AppError::Protocol("a sync path escaped the local root".to_string()))?;
        let parent = relative.parent().unwrap_or(Path::new("."));
        let parent = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        reject_symlink_components(dir.as_ref(), parent)?;
        dir.create_dir_all(parent).map_err(|error| {
            AppError::Io(format!("could not create {}: {error}", parent.display()))
        })?;

        let name = LocalPath::new(destination.to_path_buf())?
            .partial_path_for(transfer_id)?
            .file_name()
            .map(ToOwned::to_owned)
            .ok_or_else(|| AppError::Protocol("a sync path had no file name".to_string()))?;
        let partial = parent.join(name);

        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = dir.open_with(&partial, &options).map_err(|error| {
            AppError::Io(format!("could not create {}: {error}", partial.display()))
        })?;
        let file = tokio::fs::File::from_std(file.into_std());
        Ok(Self {
            dir,
            partial,
            destination: relative.to_path_buf(),
            state: SinkState::Open(BufWriter::new(file)),
        })
    }
}

impl ContainedPartialFile {
    async fn flush_staged(&mut self) -> AppResult<()> {
        let mut writer = match std::mem::replace(&mut self.state, SinkState::Closing) {
            SinkState::Open(writer) => writer,
            other => {
                self.state = other;
                return Err(AppError::Io(
                    "sync download target is already closed".to_string(),
                ));
            }
        };
        let flushed = match writer.flush().await {
            Ok(()) => writer.get_ref().sync_all().await,
            Err(error) => Err(error),
        };
        drop(writer);
        flushed.map_err(|error| AppError::Io(error.to_string()))
    }

    fn sync_committed_parent(&self) {
        let parent = self
            .destination
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        if let Ok(directory) = self.dir.open(parent) {
            let _ = directory.sync_all();
        }
    }

    fn record_commit_result(&mut self, result: AppResult<()>) -> AppResult<()> {
        if result.is_ok() {
            self.sync_committed_parent();
            self.state = SinkState::Committed;
        } else {
            self.state = SinkState::Aborted;
            let _ = self.dir.remove_file(&self.partial);
        }
        result
    }
}

#[async_trait]
impl DownloadSink for ContainedPartialFile {
    async fn write_chunk(&mut self, chunk: &[u8]) -> AppResult<()> {
        let SinkState::Open(writer) = &mut self.state else {
            return Err(AppError::Io(
                "sync download target is already closed".to_string(),
            ));
        };
        writer
            .write_all(chunk)
            .await
            .map_err(|error| AppError::Io(error.to_string()))
    }

    async fn sync(&mut self) -> AppResult<()> {
        let SinkState::Open(writer) = &mut self.state else {
            return Err(AppError::Io(
                "sync download target is already closed".to_string(),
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

    async fn finish(&mut self) -> AppResult<()> {
        if !matches!(self.state, SinkState::Open(_) | SinkState::Closing) {
            return Err(AppError::Io(
                "sync download target is already closed".to_string(),
            ));
        }
        let flushed = self.flush_staged().await;
        let result = match flushed {
            Ok(()) => {
                reject_symlink_parent_components(&self.dir, &self.destination).and_then(|()| {
                    self.dir
                        .rename(&self.partial, &self.dir, &self.destination)
                        .map_err(|error| {
                            AppError::Io(format!(
                                "could not commit {}: {error}",
                                self.destination.display()
                            ))
                        })
                })
            }
            Err(error) => Err(error),
        };
        self.record_commit_result(result)
    }

    async fn finish_new(&mut self) -> AppResult<()> {
        if !matches!(self.state, SinkState::Open(_) | SinkState::Closing) {
            return Err(AppError::Io(
                "sync download target is already closed".to_string(),
            ));
        }
        let flushed = self.flush_staged().await;
        let result = match flushed {
            Ok(()) => {
                reject_symlink_parent_components(&self.dir, &self.destination).and_then(|()| {
                    // A hard link creates the destination atomically and fails
                    // with AlreadyExists if a local file appeared after the
                    // engine's check, so that file is never silently replaced.
                    self.dir
                        .hard_link(&self.partial, &self.dir, &self.destination)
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
                        })?;
                    if let Err(error) = self.dir.remove_file(&self.partial)
                        && error.kind() != std::io::ErrorKind::NotFound
                    {
                        tracing::warn!(
                            path = %self.partial.display(),
                            error = %error,
                            "could not remove the staged sync file after linking it into place"
                        );
                    }
                    Ok(())
                })
            }
            Err(error) => Err(error),
        };
        self.record_commit_result(result)
    }

    async fn abort(&mut self) {
        if !matches!(self.state, SinkState::Open(_) | SinkState::Closing) {
            return;
        }
        self.state = SinkState::Aborted;
        let _ = self.dir.remove_file(&self.partial);
    }
}

impl Drop for ContainedPartialFile {
    fn drop(&mut self) {
        if matches!(self.state, SinkState::Open(_) | SinkState::Closing) {
            self.state = SinkState::Aborted;
            let _ = self.dir.remove_file(&self.partial);
        }
    }
}

/// Refuses any symlink component in `relative` (including the leaf).
pub(crate) fn reject_symlink_components(dir: &Dir, relative: &Path) -> AppResult<()> {
    let mut current = PathBuf::new();
    for component in relative.components() {
        current.push(component.as_os_str());
        match dir.symlink_metadata(&current) {
            Ok(metadata) if metadata.is_symlink() => {
                return Err(AppError::Conflict(format!(
                    "refusing to follow the symlink {}",
                    current.display()
                )));
            }
            Ok(_) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                break;
            }
            Err(error) => {
                return Err(AppError::Io(format!(
                    "could not inspect {}: {error}",
                    current.display()
                )));
            }
        }
    }
    Ok(())
}

/// Refuses symlink ancestors, but allows the leaf itself to be a symlink.
pub(crate) fn reject_symlink_parent_components(dir: &Dir, relative: &Path) -> AppResult<()> {
    if let Some(parent) = relative.parent()
        && !parent.as_os_str().is_empty()
    {
        reject_symlink_components(dir, parent)?;
    }
    Ok(())
}
