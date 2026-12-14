use std::path::Path;

use async_trait::async_trait;
use rundrive_application::{AppResult, DownloadSink, LocalFileStore, UploadSource};
use rundrive_domain::AppError;
use tokio::io::AsyncReadExt;

use crate::fs::partial::PartialFile;

/// Local filesystem implementation of `LocalFileStore`.
#[derive(Debug, Clone, Copy, Default)]
pub struct LocalFiles;

impl LocalFiles {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl LocalFileStore for LocalFiles {
    async fn open_source(&self, path: &Path) -> AppResult<Box<dyn UploadSource>> {
        FileSource::open(path)
            .await
            .map(|source| Box::new(source) as Box<dyn UploadSource>)
    }

    async fn create_sink(&self, path: &Path) -> AppResult<Box<dyn DownloadSink>> {
        PartialFile::create(path).map(|sink| Box::new(sink) as Box<dyn DownloadSink>)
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

    async fn read_chunk(&mut self, max: usize) -> AppResult<Vec<u8>> {
        let mut buffer = vec![0u8; max];
        let read = self
            .file
            .read(&mut buffer)
            .await
            .map_err(|error| AppError::Io(error.to_string()))?;
        buffer.truncate(read);
        Ok(buffer)
    }
}
