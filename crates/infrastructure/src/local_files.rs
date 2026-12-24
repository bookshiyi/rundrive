use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Utc};

use async_trait::async_trait;
use rundrive_application::{
    AppResult, DownloadSink, LocalFileInfo, LocalFileStore, SyncLocalStore, UploadSource,
};
use rundrive_domain::{AppError, TransferId};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt, SeekFrom};

use crate::fs::contained::{
    ContainedPartialFile, reject_symlink_components, reject_symlink_parent_components,
};
use crate::fs::partial::PartialFile;

/// Local filesystem implementation of `LocalFileStore` and `SyncLocalStore`.
///
/// Sync roots are opened once as capability `Dir` handles and cached, so a
/// later path swap cannot redirect operations to a different directory.
#[derive(Clone, Default)]
pub struct LocalFiles {
    roots: Arc<Mutex<HashMap<PathBuf, Arc<cap_std::fs::Dir>>>>,
}

impl LocalFiles {
    pub fn new() -> Self {
        Self::default()
    }

    async fn root_dir(&self, root: &Path) -> AppResult<Arc<cap_std::fs::Dir>> {
        if let Some(dir) = self.roots.lock().unwrap().get(root).cloned() {
            return Ok(dir);
        }
        let root_path = root.to_path_buf();
        let open_path = root_path.clone();
        let dir = Arc::new(
            tokio::task::spawn_blocking(move || {
                cap_std::fs::Dir::open_ambient_dir(&open_path, cap_std::ambient_authority())
            })
            .await
            .map_err(|error| AppError::Io(format!("root open task failed: {error}")))?
            .map_err(|error| {
                AppError::Io(format!("could not open {}: {error}", root_path.display()))
            })?,
        );
        let mut roots = self.roots.lock().unwrap();
        Ok(roots
            .entry(root.to_path_buf())
            .or_insert_with(|| dir.clone())
            .clone())
    }
}

#[async_trait]
impl LocalFileStore for LocalFiles {
    async fn open_source(&self, path: &Path) -> AppResult<Box<dyn UploadSource>> {
        FileSource::open(path)
            .await
            .map(|source| Box::new(source) as Box<dyn UploadSource>)
    }

    async fn create_sink(
        &self,
        path: &Path,
        transfer_id: &TransferId,
    ) -> AppResult<Box<dyn DownloadSink>> {
        PartialFile::create(path, transfer_id)
            .await
            .map(|sink| Box::new(sink) as Box<dyn DownloadSink>)
    }
}

struct FileSource {
    file: tokio::fs::File,
    size: u64,
}

impl FileSource {
    async fn open(path: &Path) -> AppResult<Self> {
        let metadata = tokio::fs::metadata(path)
            .await
            .map_err(|error| AppError::Io(format!("could not stat {}: {error}", path.display())))?;
        let file = tokio::fs::File::open(path)
            .await
            .map_err(|error| AppError::Io(format!("could not open {}: {error}", path.display())))?;
        Ok(Self {
            file,
            size: metadata.len(),
        })
    }
}

#[async_trait]
impl UploadSource for FileSource {
    fn len(&self) -> u64 {
        self.size
    }

    async fn seek_to(&mut self, position: u64) -> AppResult<()> {
        self.file
            .seek(SeekFrom::Start(position))
            .await
            .map(|_| ())
            .map_err(|error| AppError::Io(error.to_string()))
    }

    async fn read_chunk(&mut self, max: usize) -> AppResult<Vec<u8>> {
        read_up_to(&mut self.file, max).await
    }
}

/// Fills the requested buffer unless EOF is reached.
///
/// A single `read` may return fewer bytes than requested for many reasons; an
/// upload chunk shorter than `max` is only valid at EOF, otherwise Graph's
/// 320 KiB alignment rules would be violated on the wire.
async fn read_up_to(reader: &mut (impl AsyncRead + Unpin), max: usize) -> AppResult<Vec<u8>> {
    let mut buffer = vec![0u8; max];
    let mut read = 0usize;
    while read < max {
        let count = reader
            .read(&mut buffer[read..])
            .await
            .map_err(|error| AppError::Io(error.to_string()))?;
        if count == 0 {
            break;
        }
        read += count;
    }
    buffer.truncate(read);
    Ok(buffer)
}

#[async_trait]
impl SyncLocalStore for LocalFiles {
    async fn create_root_dir(&self, path: &Path) -> AppResult<()> {
        tokio::fs::create_dir_all(path).await.map_err(|error| {
            AppError::Io(format!(
                "could not create the sync root {}: {error}",
                path.display()
            ))
        })
    }

    async fn create_dir_all(&self, root: &Path, path: &Path) -> AppResult<()> {
        let dir = self.root_dir(root).await?;
        let relative = relative_path(root, path)?.to_path_buf();
        let path = path.to_path_buf();
        tokio::task::spawn_blocking(move || {
            reject_symlink_components(&dir, &relative)?;
            dir.create_dir_all(&relative).map_err(|error| {
                AppError::Io(format!("could not create {}: {error}", path.display()))
            })
        })
        .await
        .map_err(|error| AppError::Io(format!("mkdir task failed: {error}")))?
    }

    async fn canonicalize(&self, path: &Path) -> AppResult<std::path::PathBuf> {
        tokio::fs::canonicalize(path)
            .await
            .map_err(|error| AppError::Io(format!("could not resolve {}: {error}", path.display())))
    }

    async fn read_dir_names(&self, root: &Path, path: &Path) -> AppResult<Vec<String>> {
        let dir = self.root_dir(root).await?;
        let relative = relative_path(root, path)?.to_path_buf();
        let path = path.to_path_buf();
        tokio::task::spawn_blocking(move || {
            reject_symlink_components(&dir, &relative)?;
            let entries = dir.read_dir(&relative).map_err(|error| {
                AppError::Io(format!("could not read {}: {error}", path.display()))
            })?;
            let mut names = Vec::new();
            for entry in entries {
                let entry = entry
                    .map_err(|error| AppError::Io(format!("could not read an entry: {error}")))?;
                names.push(entry.file_name().to_string_lossy().to_string());
            }
            Ok(names)
        })
        .await
        .map_err(|error| AppError::Io(format!("read_dir task failed: {error}")))?
    }

    async fn hash_file(&self, root: &Path, path: &Path) -> AppResult<String> {
        let dir = self.root_dir(root).await?;
        let relative = relative_path(root, path)?.to_path_buf();
        let path = path.to_path_buf();
        tokio::task::spawn_blocking(move || {
            use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
            use std::io::Read;
            reject_symlink_components(&dir, &relative)?;
            let mut options = cap_std::fs::OpenOptions::new();
            options.read(true).follow(FollowSymlinks::No);
            let mut file = dir
                .open_with(&relative, &options)
                .map_err(|error| {
                    AppError::Io(format!("could not open {}: {error}", path.display()))
                })?
                .into_std();
            let mut hasher = blake3::Hasher::new();
            let mut buffer = [0u8; 64 * 1024];
            loop {
                let read = file.read(&mut buffer).map_err(|error| {
                    AppError::Io(format!("could not read {}: {error}", path.display()))
                })?;
                if read == 0 {
                    break;
                }
                hasher.update(&buffer[..read]);
            }
            Ok(hasher.finalize().to_hex().to_string())
        })
        .await
        .map_err(|error| AppError::Io(format!("hash task failed: {error}")))?
    }

    async fn write_file(&self, root: &Path, path: &Path, contents: &[u8]) -> AppResult<()> {
        let dir = self.root_dir(root).await?;
        let relative = relative_path(root, path)?.to_path_buf();
        let path = path.to_path_buf();
        let contents = contents.to_vec();
        tokio::task::spawn_blocking(move || {
            use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
            use std::io::Write;
            reject_symlink_components(&dir, &relative)?;
            let mut options = cap_std::fs::OpenOptions::new();
            options
                .write(true)
                .create(true)
                .truncate(true)
                .follow(FollowSymlinks::No);
            #[cfg(unix)]
            {
                use cap_std::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = dir
                .open_with(&relative, &options)
                .map_err(|error| {
                    AppError::Io(format!("could not write {}: {error}", path.display()))
                })?
                .into_std();
            file.write_all(&contents).map_err(|error| {
                AppError::Io(format!("could not write {}: {error}", path.display()))
            })
        })
        .await
        .map_err(|error| AppError::Io(format!("write task failed: {error}")))?
    }

    async fn is_symlink(&self, root: &Path, path: &Path) -> AppResult<bool> {
        let dir = self.root_dir(root).await?;
        let relative = relative_path(root, path)?.to_path_buf();
        let path = path.to_path_buf();
        tokio::task::spawn_blocking(move || {
            if let Some(parent) = relative.parent() {
                reject_symlink_components(&dir, parent)?;
            }
            match dir.symlink_metadata(&relative) {
                Ok(metadata) => Ok(metadata.is_symlink()),
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    ) =>
                {
                    Ok(false)
                }
                Err(error) => Err(AppError::Io(format!(
                    "could not inspect {}: {error}",
                    path.display()
                ))),
            }
        })
        .await
        .map_err(|error| AppError::Io(format!("symlink check task failed: {error}")))?
    }

    async fn metadata(&self, root: &Path, path: &Path) -> AppResult<Option<LocalFileInfo>> {
        let dir = self.root_dir(root).await?;
        let relative = relative_path(root, path)?.to_path_buf();
        let path = path.to_path_buf();
        tokio::task::spawn_blocking(move || {
            if let Some(parent) = relative.parent() {
                reject_symlink_components(&dir, parent)?;
            }
            match dir.symlink_metadata(&relative) {
                Ok(metadata) => Ok(Some(LocalFileInfo {
                    size: metadata.len(),
                    mtime: metadata
                        .modified()
                        .ok()
                        .map(|time| DateTime::<Utc>::from(time.into_std()))
                        .unwrap_or(DateTime::<Utc>::UNIX_EPOCH),
                    is_dir: metadata.is_dir(),
                })),
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    ) =>
                {
                    Ok(None)
                }
                Err(error) => Err(AppError::Io(format!(
                    "could not stat {}: {error}",
                    path.display()
                ))),
            }
        })
        .await
        .map_err(|error| AppError::Io(format!("metadata task failed: {error}")))?
    }

    async fn create_sink(
        &self,
        root: &Path,
        path: &Path,
        transfer_id: &TransferId,
    ) -> AppResult<Box<dyn DownloadSink>> {
        let dir = self.root_dir(root).await?;
        let root = root.to_path_buf();
        let path = path.to_path_buf();
        let transfer_id = transfer_id.clone();
        tokio::task::spawn_blocking(move || {
            ContainedPartialFile::create(dir, &root, &path, &transfer_id)
                .map(|sink| Box::new(sink) as Box<dyn DownloadSink>)
        })
        .await
        .map_err(|error| AppError::Io(format!("download sink task failed: {error}")))?
    }

    async fn rename(&self, root: &Path, from: &Path, to: &Path) -> AppResult<()> {
        let dir = self.root_dir(root).await?;
        let from_relative = relative_path(root, from)?.to_path_buf();
        let to_relative = relative_path(root, to)?.to_path_buf();
        let from = from.to_path_buf();
        let to = to.to_path_buf();
        tokio::task::spawn_blocking(move || {
            reject_symlink_parent_components(&dir, &from_relative)?;
            reject_symlink_parent_components(&dir, &to_relative)?;
            dir.rename(&from_relative, &dir, &to_relative)
                .map_err(|error| {
                    AppError::Io(format!(
                        "could not rename {} to {}: {error}",
                        from.display(),
                        to.display()
                    ))
                })
        })
        .await
        .map_err(|error| AppError::Io(format!("rename task failed: {error}")))?
    }

    async fn remove_file(&self, root: &Path, path: &Path) -> AppResult<()> {
        let dir = self.root_dir(root).await?;
        let relative = relative_path(root, path)?.to_path_buf();
        let path = path.to_path_buf();
        tokio::task::spawn_blocking(move || {
            if let Some(parent) = relative.parent() {
                reject_symlink_components(&dir, parent)?;
            }
            match dir.remove_file(&relative) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(AppError::Io(format!(
                    "could not remove {}: {error}",
                    path.display()
                ))),
            }
        })
        .await
        .map_err(|error| AppError::Io(format!("remove task failed: {error}")))?
    }

    async fn set_mtime(&self, root: &Path, path: &Path, mtime: DateTime<Utc>) -> AppResult<()> {
        let dir = self.root_dir(root).await?;
        let relative = relative_path(root, path)?.to_path_buf();
        let path = path.to_path_buf();
        tokio::task::spawn_blocking(move || {
            use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
            reject_symlink_components(&dir, &relative)?;
            let mut options = cap_std::fs::OpenOptions::new();
            options.read(true).follow(FollowSymlinks::No);
            let file = dir
                .open_with(&relative, &options)
                .map_err(|error| {
                    AppError::Io(format!("could not open {}: {error}", path.display()))
                })?
                .into_std();
            let seconds = mtime.timestamp();
            let nanos = mtime.timestamp_subsec_nanos();
            let modified = if seconds < 0 {
                SystemTime::UNIX_EPOCH
            } else {
                SystemTime::UNIX_EPOCH + Duration::new(seconds as u64, nanos)
            };
            file.set_times(std::fs::FileTimes::new().set_modified(modified))
                .map_err(|error| {
                    AppError::Io(format!(
                        "could not set the mtime of {}: {error}",
                        path.display()
                    ))
                })
        })
        .await
        .map_err(|error| AppError::Io(format!("mtime task failed: {error}")))?
    }
}

fn relative_path<'a>(root: &Path, path: &'a Path) -> AppResult<&'a Path> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| AppError::Protocol("a sync path escaped the local root".to_string()))?;
    Ok(if relative.as_os_str().is_empty() {
        Path::new(".")
    } else {
        relative
    })
}

#[cfg(test)]
mod tests {
    use std::pin::Pin;
    use std::task::{Context, Poll};

    use tokio::io::{AsyncRead, ReadBuf};

    use super::*;

    /// Reader that returns at most one byte per `poll_read`.
    struct OneByteReader {
        data: Vec<u8>,
        pos: usize,
    }

    impl AsyncRead for OneByteReader {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buffer: &mut ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            if self.pos < self.data.len() && buffer.remaining() > 0 {
                let byte = self.data[self.pos];
                buffer.put_slice(&[byte]);
                self.pos += 1;
            }
            Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn read_up_to_fills_chunks_except_at_eof() {
        let mut reader = OneByteReader {
            data: (0..10).collect(),
            pos: 0,
        };

        assert_eq!(read_up_to(&mut reader, 4).await.unwrap(), b"\0\x01\x02\x03");
        assert_eq!(
            read_up_to(&mut reader, 4).await.unwrap(),
            b"\x04\x05\x06\x07"
        );
        assert_eq!(read_up_to(&mut reader, 4).await.unwrap(), b"\x08\x09");
        assert!(read_up_to(&mut reader, 4).await.unwrap().is_empty());
    }
}
