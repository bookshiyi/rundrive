use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use cap_std::fs::{Dir, OpenOptions};
use rundrive_application::{AppResult, DownloadSink};
use rundrive_domain::{AppError, LocalPath, TransferId};

use crate::fs::staged::StagedWriter;

/// A staging file created and renamed beneath a capability directory.
///
/// Every path is relative to a `cap_std::fs::Dir`; on Linux cap-std resolves it
/// with `openat2(RESOLVE_BENEATH)`, so a symlinked parent cannot redirect the
/// write or the final rename outside the sync root.
pub struct ContainedPartialFile {
    dir: Arc<Dir>,
    partial: PathBuf,
    destination: PathBuf,
    writer: StagedWriter,
}

impl ContainedPartialFile {
    pub fn create(
        dir: Arc<Dir>,
        root: &Path,
        destination: &Path,
        transfer_id: &TransferId,
    ) -> AppResult<Self> {
        let relative = crate::fs::relative_path(root, destination)?;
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
        Ok(Self {
            dir,
            partial,
            destination: relative.to_path_buf(),
            writer: StagedWriter::new(file.into_std()),
        })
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
            self.writer.mark_committed();
        } else {
            self.writer.mark_aborted();
            let _ = self.dir.remove_file(&self.partial);
        }
        result
    }

    async fn commit(&mut self, replace: bool) -> AppResult<()> {
        let writer = self.writer.take_for_commit()?;
        let flushed = StagedWriter::flush_writer(writer).await;
        let result = match flushed {
            Ok(()) => {
                reject_symlink_parent_components(&self.dir, &self.destination).and_then(|()| {
                    if replace {
                        self.dir
                            .rename(&self.partial, &self.dir, &self.destination)
                            .map_err(|error| {
                                AppError::Io(format!(
                                    "could not commit {}: {error}",
                                    self.destination.display()
                                ))
                            })
                    } else {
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
                    }
                })
            }
            Err(error) => Err(error),
        };
        self.record_commit_result(result)
    }
}

#[async_trait]
impl DownloadSink for ContainedPartialFile {
    async fn write_chunk(&mut self, chunk: &[u8]) -> AppResult<()> {
        self.writer.write_chunk(chunk).await
    }

    async fn sync(&mut self) -> AppResult<()> {
        self.writer.sync().await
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
        self.writer.mark_aborted();
        let _ = self.dir.remove_file(&self.partial);
    }
}

impl Drop for ContainedPartialFile {
    fn drop(&mut self) {
        if self.writer.is_active() {
            self.writer.mark_aborted();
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
