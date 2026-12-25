use chrono::{DateTime, TimeZone, Utc};
use rundrive_application::SyncLocalStore;
use rundrive_domain::{AppError, TransferId};
use rundrive_infrastructure::local_files::LocalFiles;

#[tokio::test]
async fn creates_directories_and_reports_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("a/b");
    let files = LocalFiles::new();

    assert!(files.metadata(dir.path(), &target).await.unwrap().is_none());
    files.create_dir_all(dir.path(), &target).await.unwrap();
    let metadata = files.metadata(dir.path(), &target).await.unwrap().unwrap();
    assert!(metadata.is_dir);
}

#[tokio::test]
async fn a_sink_commits_an_atomic_destination() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("a.txt");
    tokio::fs::write(&target, b"old").await.unwrap();
    let files = LocalFiles::new();
    let transfer_id = TransferId::new("sync-1").unwrap();

    let mut sink = files
        .create_sink(dir.path(), &target, &transfer_id)
        .await
        .unwrap();
    sink.write_chunk(b"hello ").await.unwrap();
    sink.write_chunk(b"world").await.unwrap();
    sink.finish().await.unwrap();

    assert_eq!(tokio::fs::read(&target).await.unwrap(), b"hello world");
    assert!(
        files
            .metadata(dir.path(), &dir.path().join("a.txt.sync-1.partial"))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn finish_new_refuses_to_replace_a_file_created_during_the_download() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("a.txt");
    let files = LocalFiles::new();
    let transfer_id = TransferId::new("sync-1").unwrap();

    let mut sink = files
        .create_sink(dir.path(), &target, &transfer_id)
        .await
        .unwrap();
    sink.write_chunk(b"remote").await.unwrap();
    tokio::fs::write(&target, b"local newcomer").await.unwrap();
    let error = sink
        .finish_new()
        .await
        .expect_err("finish_new must not replace a concurrently created file");
    assert!(matches!(error, AppError::Conflict(_)), "{error}");
    assert_eq!(tokio::fs::read(&target).await.unwrap(), b"local newcomer");
    assert!(
        files
            .metadata(dir.path(), &dir.path().join("a.txt.sync-1.partial"))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn a_second_finish_on_a_committed_sink_keeps_its_destination() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("a.txt");
    let files = LocalFiles::new();
    let transfer_id = TransferId::new("sync-1").unwrap();
    let mut sink = files
        .create_sink(dir.path(), &target, &transfer_id)
        .await
        .unwrap();
    sink.write_chunk(b"committed").await.unwrap();
    sink.finish_new().await.unwrap();
    assert!(sink.finish_new().await.is_err());
    assert_eq!(tokio::fs::read(&target).await.unwrap(), b"committed");
    sink.abort().await;
    assert_eq!(tokio::fs::read(&target).await.unwrap(), b"committed");
}

#[tokio::test]
async fn rename_and_mtime_are_applied_to_the_destination() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.txt");
    let target = dir.path().join("target.txt");
    tokio::fs::write(&source, b"x").await.unwrap();
    let files = LocalFiles::new();

    files.rename(dir.path(), &source, &target).await.unwrap();
    let at = Utc.with_ymd_and_hms(2026, 12, 17, 2, 0, 0).unwrap();
    files.set_mtime(dir.path(), &target, at).await.unwrap();

    let metadata = files.metadata(dir.path(), &target).await.unwrap().unwrap();
    assert_eq!(metadata.mtime.timestamp(), at.timestamp());
}

#[cfg(unix)]
#[tokio::test]
async fn rename_refuses_a_symlink_parent_in_the_root() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("real")).unwrap();
    std::fs::write(dir.path().join("source.txt"), b"x").unwrap();
    symlink("real", dir.path().join("alias")).unwrap();
    let files = LocalFiles::new();

    let error = files
        .rename(
            dir.path(),
            &dir.path().join("source.txt"),
            &dir.path().join("alias/target.txt"),
        )
        .await
        .unwrap_err();
    assert!(matches!(error, AppError::Conflict(_)), "{error}");
    assert!(!dir.path().join("real/target.txt").exists());
}

#[tokio::test]
async fn a_missing_path_is_reported_as_absent_not_as_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let files = LocalFiles::new();
    assert!(
        files
            .metadata(dir.path(), &dir.path().join("missing.txt"))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn a_file_in_the_way_is_an_io_error() {
    let dir = tempfile::tempdir().unwrap();
    let files = LocalFiles::new();
    let not_a_directory = dir.path().join("file");
    tokio::fs::write(&not_a_directory, b"x").await.unwrap();

    let error = files
        .create_dir_all(dir.path(), &not_a_directory.join("child"))
        .await
        .unwrap_err();
    assert!(matches!(error, AppError::Io(_)), "{error}");
}

#[tokio::test]
async fn setting_an_epoch_mtime_does_not_underflow() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("epoch.txt");
    tokio::fs::write(&target, b"x").await.unwrap();
    let files = LocalFiles::new();

    files
        .set_mtime(dir.path(), &target, DateTime::<Utc>::UNIX_EPOCH)
        .await
        .unwrap();
    let metadata = files.metadata(dir.path(), &target).await.unwrap().unwrap();
    assert_eq!(metadata.mtime.timestamp(), 0);
}

#[cfg(unix)]
#[tokio::test]
async fn symlinks_are_distinguished_from_regular_paths() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target");
    let link = dir.path().join("link");
    tokio::fs::write(&target, b"x").await.unwrap();
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let files = LocalFiles::new();

    assert!(files.is_symlink(dir.path(), &link).await.unwrap());
    assert!(!files.is_symlink(dir.path(), &target).await.unwrap());
    assert!(
        !files
            .is_symlink(dir.path(), &dir.path().join("missing"))
            .await
            .unwrap()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn set_mtime_refuses_a_symlink_leaf() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target.txt");
    let link = dir.path().join("link.txt");
    tokio::fs::write(&target, b"x").await.unwrap();
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let before = std::fs::metadata(&target).unwrap().modified().unwrap();
    let files = LocalFiles::new();

    let error = files
        .set_mtime(dir.path(), &link, DateTime::<Utc>::UNIX_EPOCH)
        .await
        .unwrap_err();
    assert!(
        matches!(error, AppError::Conflict(_) | AppError::Io(_)),
        "{error}"
    );
    let after = std::fs::metadata(&target).unwrap().modified().unwrap();
    assert_eq!(before, after);
}

#[tokio::test]
async fn hash_file_matches_blake3_of_the_contents() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.bin");
    tokio::fs::write(&path, b"hello").await.unwrap();
    let files = LocalFiles::new();

    assert_eq!(
        files.hash_file(dir.path(), &path).await.unwrap(),
        blake3::hash(b"hello").to_hex().to_string()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_cached_root_handle_is_not_redirected_by_a_later_symlink_swap() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    let old_root = dir.path().join("old-root");
    let outside = tempfile::tempdir().unwrap();

    std::fs::create_dir_all(&root).unwrap();
    let files = LocalFiles::new();
    files
        .write_file(&root, &root.join("a.txt"), b"old")
        .await
        .unwrap();
    std::fs::rename(&root, &old_root).unwrap();
    std::fs::write(outside.path().join("a.txt"), b"outside").unwrap();
    symlink(outside.path(), &root).unwrap();

    files
        .write_file(&root, &root.join("a.txt"), b"new")
        .await
        .unwrap();
    assert_eq!(std::fs::read(old_root.join("a.txt")).unwrap(), b"new");
    assert_eq!(
        std::fs::read(outside.path().join("a.txt")).unwrap(),
        b"outside"
    );
}
