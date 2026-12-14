use std::io::Read;
use std::path::PathBuf;

use rundrive_application::{DownloadSink, LocalFileStore};
use rundrive_domain::AppError;
use rundrive_infrastructure::fs::partial::PartialFile;
use rundrive_infrastructure::local_files::LocalFiles;
use tempfile::tempdir;

#[test]
fn partial_file_writes_then_atomically_renames() {
    let dir = tempdir().unwrap();
    let destination = dir.path().join("report.pdf");
    let partial = destination.with_file_name("report.pdf.partial");

    {
        let mut file = PartialFile::create(&destination).unwrap();
        file.write_chunk(b"abc").unwrap();
        file.write_chunk(b"def").unwrap();

        assert!(partial.exists(), "partial file exists before commit");
        assert!(!destination.exists(), "destination is not written early");

        file.finish().unwrap();
    }

    assert!(!partial.exists(), "partial file is removed after commit");
    assert_eq!(std::fs::read(&destination).unwrap(), b"abcdef");
}

#[test]
fn aborting_a_partial_file_removes_only_the_partial() {
    let dir = tempdir().unwrap();
    let destination = dir.path().join("report.pdf");
    let partial = destination.with_file_name("report.pdf.partial");

    let mut file = PartialFile::create(&destination).unwrap();
    file.write_chunk(b"abc").unwrap();
    file.abort();

    assert!(!partial.exists());
    assert!(!destination.exists());
}

#[test]
fn creating_a_partial_file_in_a_missing_directory_is_an_io_error() {
    let dir = tempdir().unwrap();
    let destination = dir.path().join("missing").join("report.pdf");
    let result = PartialFile::create(&destination);
    assert!(matches!(result, Err(AppError::Io(_))));
}

#[tokio::test]
async fn local_files_open_source_reads_in_requested_chunks() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("input.bin");
    std::fs::write(&path, b"abcdefgh").unwrap();

    let files = LocalFiles::new();
    let mut source = files.open_source(&path).await.unwrap();
    assert_eq!(source.len(), 8);
    assert_eq!(source.read_chunk(3).await.unwrap(), b"abc");
    assert_eq!(source.read_chunk(3).await.unwrap(), b"def");
    assert_eq!(source.read_chunk(3).await.unwrap(), b"gh");
    assert!(source.read_chunk(3).await.unwrap().is_empty());
}

#[tokio::test]
async fn local_files_open_source_reports_missing_files() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("missing.bin");
    let files = LocalFiles::new();
    assert!(matches!(
        files.open_source(&path).await,
        Err(AppError::Io(_))
    ));
}

#[tokio::test]
async fn local_files_create_sink_produces_a_committable_file() {
    let dir = tempdir().unwrap();
    let destination = dir.path().join("downloaded.bin");
    let files = LocalFiles::new();
    let mut sink = files.create_sink(&destination).await.unwrap();
    sink.write_chunk(b"hello").unwrap();
    sink.finish().unwrap();

    let mut content = Vec::new();
    std::fs::File::open(&destination)
        .unwrap()
        .read_to_end(&mut content)
        .unwrap();
    assert_eq!(content, b"hello");
}

#[allow(dead_code)]
fn _path(_: PathBuf) {}

#[test]
fn failed_commit_removes_the_partial_file() {
    let dir = tempdir().unwrap();
    let destination = dir.path().join("target");
    std::fs::create_dir(&destination).unwrap();

    let mut file = PartialFile::create(&destination).unwrap();
    file.write_chunk(b"abc").unwrap();
    let result = file.finish();

    assert!(result.is_err(), "renaming onto a directory must fail");
    assert!(!dir.path().join("target.partial").exists());
    assert!(destination.is_dir());
}
