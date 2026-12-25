use std::io::Read;

use rundrive_application::{DownloadSink, LocalFileStore};
use rundrive_domain::{AppError, TransferId};
use rundrive_infrastructure::fs::partial::PartialFile;
use rundrive_infrastructure::local_files::LocalFiles;
use tempfile::tempdir;

fn transfer_id(raw: &str) -> TransferId {
    TransferId::new(raw).unwrap()
}

#[tokio::test]
async fn partial_file_writes_then_atomically_renames() {
    let dir = tempdir().unwrap();
    let destination = dir.path().join("report.pdf");
    let partial = destination.with_file_name("report.pdf.t1.partial");

    {
        let mut file = PartialFile::create(&destination, &transfer_id("t1"))
            .await
            .unwrap();
        file.write_chunk(b"abc").await.unwrap();
        file.write_chunk(b"def").await.unwrap();

        assert!(partial.exists(), "partial file exists before commit");
        assert!(!destination.exists(), "destination is not written early");

        file.finish().await.unwrap();
    }

    assert!(!partial.exists(), "partial file is removed after commit");
    assert_eq!(std::fs::read(&destination).unwrap(), b"abcdef");
}

#[tokio::test]
async fn aborting_a_partial_file_removes_only_the_partial() {
    let dir = tempdir().unwrap();
    let destination = dir.path().join("report.pdf");
    let partial = destination.with_file_name("report.pdf.t1.partial");

    let mut file = PartialFile::create(&destination, &transfer_id("t1"))
        .await
        .unwrap();
    file.write_chunk(b"abc").await.unwrap();
    file.abort().await;

    assert!(!partial.exists());
    assert!(!destination.exists());
}

#[tokio::test]
async fn two_transfers_to_one_destination_have_isolated_partials() {
    let dir = tempdir().unwrap();
    let destination = dir.path().join("report.pdf");
    let first = transfer_id("t1");
    let second = transfer_id("t2");

    let mut first_sink = PartialFile::create(&destination, &first).await.unwrap();
    let mut second_sink = PartialFile::create(&destination, &second).await.unwrap();
    let first_partial = destination.with_file_name("report.pdf.t1.partial");
    let second_partial = destination.with_file_name("report.pdf.t2.partial");

    assert_ne!(first_partial, second_partial);
    assert!(first_partial.exists());
    assert!(second_partial.exists());

    first_sink.write_chunk(b"first").await.unwrap();
    second_sink.write_chunk(b"second").await.unwrap();

    first_sink.abort().await;
    assert!(!first_partial.exists(), "aborting t1 removes only t1");
    assert!(second_partial.exists(), "t2 partial must survive t1 abort");

    second_sink.finish().await.unwrap();
    assert!(!second_partial.exists());
    assert_eq!(std::fs::read(&destination).unwrap(), b"second");

    // A later transfer can independently replace the same destination.
    let mut third_sink = PartialFile::create(&destination, &transfer_id("t3"))
        .await
        .unwrap();
    third_sink.write_chunk(b"third").await.unwrap();
    third_sink.finish().await.unwrap();
    assert_eq!(std::fs::read(&destination).unwrap(), b"third");
}

#[tokio::test]
async fn creating_a_partial_file_in_a_missing_directory_is_an_io_error() {
    let dir = tempdir().unwrap();
    let destination = dir.path().join("missing").join("report.pdf");
    let result = PartialFile::create(&destination, &transfer_id("t1")).await;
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
async fn local_files_open_source_seeks_to_an_absolute_offset() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("input.bin");
    std::fs::write(&path, b"abcdefgh").unwrap();

    let files = LocalFiles::new();
    let mut source = files.open_source(&path).await.unwrap();
    source.seek_to(5).await.unwrap();
    assert_eq!(source.read_chunk(3).await.unwrap(), b"fgh");
    source.seek_to(1).await.unwrap();
    assert_eq!(source.read_chunk(3).await.unwrap(), b"bcd");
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
    let mut sink = files
        .create_sink(&destination, &transfer_id("download-1"))
        .await
        .unwrap();
    sink.write_chunk(b"hello").await.unwrap();
    sink.finish().await.unwrap();

    let mut content = Vec::new();
    std::fs::File::open(&destination)
        .unwrap()
        .read_to_end(&mut content)
        .unwrap();
    assert_eq!(content, b"hello");
}

#[tokio::test]
async fn committing_twice_is_an_error_and_never_reports_a_phantom_success() {
    let dir = tempdir().unwrap();
    let destination = dir.path().join("report.pdf");

    let mut file = PartialFile::create(&destination, &transfer_id("t1"))
        .await
        .unwrap();
    file.write_chunk(b"first").await.unwrap();
    file.finish().await.unwrap();

    assert!(matches!(file.finish().await, Err(AppError::Io(_))));
    assert_eq!(std::fs::read(&destination).unwrap(), b"first");
}

#[tokio::test]
async fn aborting_a_committed_sink_does_not_delete_the_destination() {
    let dir = tempdir().unwrap();
    let destination = dir.path().join("report.pdf");

    let mut file = PartialFile::create(&destination, &transfer_id("t1"))
        .await
        .unwrap();
    file.write_chunk(b"first").await.unwrap();
    file.finish().await.unwrap();
    file.abort().await;

    assert_eq!(std::fs::read(&destination).unwrap(), b"first");
}

#[tokio::test]
async fn a_closed_sink_rejects_more_writes() {
    let dir = tempdir().unwrap();
    let destination = dir.path().join("report.pdf");

    let mut committed = PartialFile::create(&destination, &transfer_id("t1"))
        .await
        .unwrap();
    committed.finish().await.unwrap();
    assert!(matches!(
        committed.write_chunk(b"late").await,
        Err(AppError::Io(_))
    ));

    let mut aborted = PartialFile::create(&destination, &transfer_id("t2"))
        .await
        .unwrap();
    aborted.abort().await;
    assert!(matches!(
        aborted.write_chunk(b"late").await,
        Err(AppError::Io(_))
    ));
    assert!(matches!(aborted.finish().await, Err(AppError::Io(_))));
}

#[tokio::test]
async fn a_stale_regular_partial_is_replaced_on_retry() {
    let dir = tempdir().unwrap();
    let destination = dir.path().join("report.pdf");
    let partial = destination.with_file_name("report.pdf.t1.partial");
    std::fs::write(&partial, b"stale bytes").unwrap();

    let mut sink = PartialFile::create(&destination, &transfer_id("t1"))
        .await
        .unwrap();
    sink.write_chunk(b"fresh").await.unwrap();
    sink.finish().await.unwrap();
    assert_eq!(std::fs::read(&destination).unwrap(), b"fresh");
    assert!(!partial.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn a_symlink_at_the_partial_path_is_not_followed() {
    use std::os::unix::fs::symlink;

    let dir = tempdir().unwrap();
    let destination = dir.path().join("report.pdf");
    let victim = dir.path().join("victim.txt");
    std::fs::write(&victim, b"keep me").unwrap();
    let partial = destination.with_file_name("report.pdf.t1.partial");
    symlink(&victim, &partial).unwrap();

    let result = PartialFile::create(&destination, &transfer_id("t1")).await;
    assert!(
        matches!(result, Err(AppError::Io(_))),
        "a planted symlink at the partial path must be refused"
    );
    assert_eq!(std::fs::read(&victim).unwrap(), b"keep me");
}

#[tokio::test]
async fn failed_commit_removes_the_partial_file() {
    let dir = tempdir().unwrap();
    let destination = dir.path().join("target");
    std::fs::create_dir(&destination).unwrap();

    let mut file = PartialFile::create(&destination, &transfer_id("t1"))
        .await
        .unwrap();
    file.write_chunk(b"abc").await.unwrap();
    let result = file.finish().await;

    assert!(result.is_err(), "renaming onto a directory must fail");
    assert!(!dir.path().join("target.t1.partial").exists());
    assert!(destination.is_dir());
}
