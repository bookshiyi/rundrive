use std::path::Path;

use async_trait::async_trait;
use rundrive_application::{AppResult, DownloadSink, LocalFileStore, UploadSource};
use rundrive_domain::{AppError, TransferId};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt, SeekFrom};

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
