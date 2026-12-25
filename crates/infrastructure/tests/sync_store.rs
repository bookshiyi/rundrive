use std::path::Path;

use chrono::{DateTime, Utc};
use rundrive_application::{SyncGateway, SyncStateStore};
use rundrive_domain::{
    AccountId, AppError, DeltaPage, DeltaToken, ItemId, ItemName, RemoteChange, RemoteItem,
    RemoteVersion, SyncItemKind,
};
use rundrive_infrastructure::graph::GraphClient;
use rundrive_infrastructure::sync::SqliteSyncStore;

fn account(raw: &str) -> AccountId {
    AccountId::new(raw).unwrap()
}

fn item_id(raw: &str) -> ItemId {
    ItemId::new(raw).unwrap()
}

fn item_name(raw: &str) -> ItemName {
    ItemName::new(raw).unwrap()
}

fn folder(id: &str, parent: Option<&str>, name: &str) -> RemoteItem {
    RemoteItem::new(
        item_id(id),
        parent.map(item_id),
        item_name(name),
        SyncItemKind::Folder,
        RemoteVersion::new(0, DateTime::<Utc>::UNIX_EPOCH, None, Some("folder".into())),
    )
}

fn file(id: &str, parent: Option<&str>, name: &str, ctag: &str, size: u64) -> RemoteItem {
    RemoteItem::new(
        item_id(id),
        parent.map(item_id),
        item_name(name),
        SyncItemKind::File,
        RemoteVersion::new(
            size,
            DateTime::<Utc>::UNIX_EPOCH,
            None,
            Some(ctag.to_string()),
        ),
    )
}

fn page(changes: Vec<RemoteChange>, delta: &str) -> DeltaPage {
    DeltaPage::new(
        changes,
        None,
        Some(DeltaToken::new(format!("https://graph.example/delta?{delta}")).unwrap()),
    )
}

fn tree() -> DeltaPage {
    page(
        vec![
            RemoteChange::Upsert(folder("root", None, "root")),
            RemoteChange::Upsert(folder("docs", Some("root"), "docs")),
            RemoteChange::Upsert(file("a", Some("docs"), "a.txt", "c1", 10)),
        ],
        "1",
    )
}

#[tokio::test]
async fn a_page_round_trips_items_and_the_cursor() {
    let store = SqliteSyncStore::open_in_memory().unwrap();
    store.apply_page(&tree(), &item_id("root")).await.unwrap();

    let items = store.load_items().await.unwrap();
    assert_eq!(items.len(), 3);
    let file = items.iter().find(|item| item.id == item_id("a")).unwrap();
    assert_eq!(file.name.as_ref().unwrap().as_str(), "a.txt");
    assert_eq!(file.kind, SyncItemKind::File);
    assert_eq!(file.revision, "c:c1");
    assert_eq!(file.parent_id.as_ref().unwrap().as_str(), "docs");
    assert_eq!(file.size, 10);

    let cursor = DeltaToken::new("https://graph.example/delta?1").unwrap();
    store.save_cursor(&cursor).await.unwrap();
    assert_eq!(
        store.load_cursor().await.unwrap().unwrap().as_str(),
        cursor.as_str()
    );
    store.clear_cursor().await.unwrap();
    assert!(store.load_cursor().await.unwrap().is_none());
}

#[tokio::test]
async fn an_unchanged_upsert_keeps_the_downloaded_state() {
    let store = SqliteSyncStore::open_in_memory().unwrap();
    let root = item_id("root");
    store
        .apply_page(
            &page(
                vec![
                    RemoteChange::Upsert(folder("root", None, "root")),
                    RemoteChange::Upsert(file("a", Some("root"), "a.txt", "c1", 10)),
                ],
                "1",
            ),
            &root,
        )
        .await
        .unwrap();
    let mtime = DateTime::<Utc>::UNIX_EPOCH;
    assert!(
        store
            .mark_downloaded_if_revision(&item_id("a"), "c:c1", 10, mtime, "a.txt", "local-hash")
            .await
            .unwrap()
    );

    // The same revision arrives again: the committed download stays valid.
    store
        .apply_page(
            &page(
                vec![RemoteChange::Upsert(file(
                    "a",
                    Some("root"),
                    "a.txt",
                    "c1",
                    10,
                ))],
                "2",
            ),
            &root,
        )
        .await
        .unwrap();
    let stored = store
        .load_items()
        .await
        .unwrap()
        .into_iter()
        .find(|item| item.id == item_id("a"))
        .unwrap();
    assert_eq!(stored.downloaded_revision.as_deref(), Some("c:c1"));
    assert_eq!(stored.downloaded_path.as_deref(), Some("a.txt"));
    assert_eq!(stored.downloaded_local_hash.as_deref(), Some("local-hash"));

    // A new revision keeps the last committed local baseline so the engine can
    // still tell an untouched synced file from a local edit before overwriting.
    store
        .apply_page(
            &page(
                vec![RemoteChange::Upsert(file(
                    "a",
                    Some("root"),
                    "a.txt",
                    "c2",
                    12,
                ))],
                "3",
            ),
            &root,
        )
        .await
        .unwrap();
    let stored = store
        .load_items()
        .await
        .unwrap()
        .into_iter()
        .find(|item| item.id == item_id("a"))
        .unwrap();
    assert_eq!(stored.downloaded_revision.as_deref(), Some("c:c1"));
    assert_eq!(stored.downloaded_path.as_deref(), Some("a.txt"));
    assert_eq!(stored.downloaded_local_hash.as_deref(), Some("local-hash"));
    assert_eq!(stored.revision, "c:c2");
}

#[tokio::test]
async fn interrupted_resync_marker_is_durable_and_cleared_on_finish() {
    let store = SqliteSyncStore::open_in_memory().unwrap();
    let cursor = DeltaToken::new("https://graph.example/delta?old").unwrap();
    store.save_cursor(&cursor).await.unwrap();
    assert!(!store.resync_pending().await.unwrap());

    store.begin_resync().await.unwrap();
    assert!(store.resync_pending().await.unwrap());
    assert!(store.load_cursor().await.unwrap().is_none());

    store.save_cursor(&cursor).await.unwrap();
    assert!(store.resync_pending().await.unwrap());

    let fresh = DeltaToken::new("https://graph.example/delta?new").unwrap();
    store.finish_resync(&fresh).await.unwrap();
    assert!(!store.resync_pending().await.unwrap());
    assert_eq!(
        store.load_cursor().await.unwrap().unwrap().as_str(),
        fresh.as_str()
    );
}

#[tokio::test]
async fn tombstone_unseen_only_marks_rows_missing_from_a_rescan() {
    let store = SqliteSyncStore::open_in_memory().unwrap();
    let root = item_id("root");
    let tree = page(
        vec![
            RemoteChange::Upsert(folder("root", None, "root")),
            RemoteChange::Upsert(file("a", Some("root"), "a.txt", "c1", 1)),
            RemoteChange::Upsert(file("b", Some("root"), "b.txt", "c1", 1)),
        ],
        "1",
    );
    store.apply_page(&tree, &root).await.unwrap();

    let changed = store
        .tombstone_unseen(&[root.clone(), item_id("a")])
        .await
        .unwrap();
    assert_eq!(changed, 1);

    let items = store.load_items().await.unwrap();
    let item = |raw: &str| items.iter().find(|item| item.id == item_id(raw)).unwrap();
    assert!(!item("root").deleted);
    assert!(!item("a").deleted);
    assert!(item("b").deleted);
}

#[tokio::test]
async fn a_delete_marks_a_tombstone_and_keeps_the_known_name() {
    let store = SqliteSyncStore::open_in_memory().unwrap();
    let root = item_id("root");
    store.apply_page(&tree(), &root).await.unwrap();

    store
        .apply_page(
            &page(vec![RemoteChange::Delete { id: item_id("a") }], "2"),
            &root,
        )
        .await
        .unwrap();

    let items = store.load_items().await.unwrap();
    let deleted = items.iter().find(|item| item.id == item_id("a")).unwrap();
    assert!(deleted.deleted);
    assert_eq!(deleted.name.as_ref().unwrap().as_str(), "a.txt");
    assert!(deleted.downloaded_revision.is_none());
    assert!(deleted.downloaded_path.is_none());
    assert!(deleted.downloaded_local_hash.is_none());
}

#[tokio::test]
async fn a_delete_for_an_unknown_item_inserts_a_nameless_tombstone() {
    let store = SqliteSyncStore::open_in_memory().unwrap();
    let root = item_id("root");
    store
        .apply_page(
            &page(
                vec![RemoteChange::Delete {
                    id: item_id("gone"),
                }],
                "1",
            ),
            &root,
        )
        .await
        .unwrap();

    let items = store.load_items().await.unwrap();
    let tombstone = items
        .iter()
        .find(|item| item.id == item_id("gone"))
        .unwrap();
    assert!(tombstone.deleted);
    assert!(tombstone.name.is_none());
}

#[tokio::test]
async fn conditional_marks_reject_a_changed_revision() {
    let store = SqliteSyncStore::open_in_memory().unwrap();
    let root = item_id("root");
    store.apply_page(&tree(), &root).await.unwrap();

    assert!(
        !store
            .mark_downloaded_if_revision(
                &item_id("a"),
                "c:stale",
                10,
                Utc::now(),
                "a.txt",
                "local-hash"
            )
            .await
            .unwrap()
    );
    assert!(
        !store
            .mark_dir_ready_if_revision(&item_id("docs"), "stale")
            .await
            .unwrap()
    );
    assert!(
        store
            .mark_dir_ready_if_revision(&item_id("docs"), "p:root\u{1f}docs")
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn a_missing_parent_stays_an_orphan() {
    let store = SqliteSyncStore::open_in_memory().unwrap();
    let root = item_id("root");
    store
        .apply_page(
            &page(
                vec![RemoteChange::Upsert(file("a", None, "a.txt", "c1", 1))],
                "1",
            ),
            &root,
        )
        .await
        .unwrap();

    let items = store.load_items().await.unwrap();
    let file = items.iter().find(|item| item.id == item_id("a")).unwrap();
    assert!(
        file.parent_id.is_none(),
        "a missing parent must not be guessed"
    );
}

#[tokio::test]
async fn a_file_database_persists_across_connections() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sync-state.sqlite3");
    {
        let store = SqliteSyncStore::open(&path).unwrap();
        store.apply_page(&tree(), &item_id("root")).await.unwrap();
        store
            .save_cursor(&DeltaToken::new("cursor-1").unwrap())
            .await
            .unwrap();
    }

    let store = SqliteSyncStore::open(&path).unwrap();
    assert_eq!(store.load_items().await.unwrap().len(), 3);
    assert_eq!(
        store.load_cursor().await.unwrap().unwrap().as_str(),
        "cursor-1"
    );
}

#[tokio::test]
async fn an_unsupported_schema_version_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sync-state.sqlite3");
    {
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch("PRAGMA user_version = 99;")
            .unwrap();
    }

    let error = match SqliteSyncStore::open(&path) {
        Ok(_) => panic!("a future schema must not be opened"),
        Err(error) => error,
    };
    assert!(matches!(error, AppError::Configuration(_)), "{error}");
}

#[tokio::test]
async fn mark_failed_is_visible_and_does_not_change_the_revision() {
    let store = SqliteSyncStore::open_in_memory().unwrap();
    let root = item_id("root");
    store.apply_page(&tree(), &root).await.unwrap();
    store
        .mark_failed(&item_id("a"), &"x".repeat(1_000))
        .await
        .unwrap();

    let items = store.load_items().await.unwrap();
    let file = items.iter().find(|item| item.id == item_id("a")).unwrap();
    assert_eq!(file.revision, "c:c1");
    assert!(file.last_error.as_ref().unwrap().chars().count() <= 300);
}

#[tokio::test]
async fn mark_failed_if_revision_does_not_overwrite_a_newer_revision() {
    let store = SqliteSyncStore::open_in_memory().unwrap();
    let root = item_id("root");
    store.apply_page(&tree(), &root).await.unwrap();
    assert!(
        store
            .mark_failed_if_revision(&item_id("a"), "c:c1", "first error")
            .await
            .unwrap()
    );
    store
        .apply_page(
            &page(
                vec![RemoteChange::Upsert(file("a", None, "a.txt", "c2", 12))],
                "2",
            ),
            &root,
        )
        .await
        .unwrap();
    assert!(
        !store
            .mark_failed_if_revision(&item_id("a"), "c:c1", "stale error")
            .await
            .unwrap()
    );
    let items = store.load_items().await.unwrap();
    let file = items.iter().find(|item| item.id == item_id("a")).unwrap();
    assert_eq!(file.revision, "c:c2");
    assert!(file.last_error.is_none());
}

#[tokio::test]
async fn a_database_claiming_the_current_version_without_tables_is_repaired() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sync-state.sqlite3");
    {
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch("PRAGMA user_version = 5;")
            .unwrap();
    }

    let store = SqliteSyncStore::open(&path).unwrap();
    let root = item_id("root");
    store.apply_page(&tree(), &root).await.unwrap();
    assert_eq!(store.load_items().await.unwrap().len(), 3);
}

#[tokio::test]
async fn a_version_one_database_is_migrated_with_new_columns() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sync-state.sqlite3");
    {
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE items (
                    cloud_id TEXT PRIMARY KEY,
                    parent_id TEXT,
                    name TEXT,
                    kind TEXT NOT NULL,
                    revision TEXT NOT NULL,
                    size INTEGER NOT NULL,
                    mtime TEXT NOT NULL,
                    hash TEXT,
                    ctag TEXT,
                    deleted INTEGER NOT NULL DEFAULT 0,
                    downloaded_revision TEXT,
                    downloaded_size INTEGER,
                    downloaded_mtime TEXT,
                    dir_ready_revision TEXT,
                    last_error TEXT
                 );
                 PRAGMA user_version = 1;",
            )
            .unwrap();
    }

    let store = SqliteSyncStore::open(&path).unwrap();
    assert!(store.load_cursor().await.unwrap().is_none());
    let root = item_id("root");
    store.apply_page(&tree(), &root).await.unwrap();
    assert!(
        store
            .mark_downloaded_if_revision(
                &item_id("a"),
                "c:c1",
                10,
                DateTime::<Utc>::UNIX_EPOCH,
                "a.txt",
                "local-hash",
            )
            .await
            .unwrap()
    );
    let items = store.load_items().await.unwrap();
    let file = items.iter().find(|item| item.id == item_id("a")).unwrap();
    assert_eq!(file.downloaded_path.as_deref(), Some("a.txt"));
}

// Keep the imports honest: `SyncGateway` and `GraphClient` are the production
// implementations the composition root will wire, and this test fails to
// compile if the trait is accidentally removed from the public surface.
#[allow(dead_code)]
fn _graph_client_implements_the_sync_gateway(client: &GraphClient) {
    fn assert_sync<T: SyncGateway>(_: &T) {}
    assert_sync(client);
}

#[tokio::test]
async fn a_parent_is_preserved_when_an_upsert_omits_it() {
    let store = SqliteSyncStore::open_in_memory().unwrap();
    let root = item_id("root");
    store.apply_page(&tree(), &root).await.unwrap();
    store
        .apply_page(
            &page(
                vec![RemoteChange::Upsert(file("a", None, "a.txt", "c2", 12))],
                "2",
            ),
            &root,
        )
        .await
        .unwrap();

    let items = store.load_items().await.unwrap();
    let file = items.iter().find(|item| item.id == item_id("a")).unwrap();
    assert_eq!(file.parent_id.as_ref().unwrap().as_str(), "docs");
}

#[tokio::test]
async fn an_oversized_size_is_skipped_without_failing_the_page() {
    let store = SqliteSyncStore::open_in_memory().unwrap();
    let root = item_id("root");
    store
        .apply_page(
            &page(
                vec![
                    RemoteChange::Upsert(folder("root", None, "root")),
                    RemoteChange::Upsert(file("huge", Some("root"), "huge.bin", "c1", u64::MAX)),
                    RemoteChange::Upsert(file("ok", Some("root"), "ok.txt", "c1", 1)),
                ],
                "1",
            ),
            &root,
        )
        .await
        .unwrap();

    let items = store.load_items().await.unwrap();
    assert!(items.iter().any(|item| item.id == item_id("ok")));
    assert!(!items.iter().any(|item| item.id == item_id("huge")));
}

#[tokio::test]
async fn a_corrupt_row_is_skipped_instead_of_breaking_the_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sync-state.sqlite3");
    let store = SqliteSyncStore::open(&path).unwrap();
    store.apply_page(&tree(), &item_id("root")).await.unwrap();

    let raw = rusqlite::Connection::open(&path).unwrap();
    raw.execute(
        "UPDATE items SET mtime = 'garbage' WHERE cloud_id = 'a'",
        [],
    )
    .unwrap();

    let items = store.load_items().await.unwrap();
    assert_eq!(items.len(), 2);
    assert!(!items.iter().any(|item| item.id == item_id("a")));
}

#[cfg(unix)]
#[tokio::test]
async fn the_state_file_and_its_directory_are_private() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data/sync-state.sqlite3");
    let _store = SqliteSyncStore::open(&path).unwrap();

    let file_mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    let dir_mode = std::fs::metadata(path.parent().unwrap())
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(file_mode, 0o600);
    assert_eq!(dir_mode, 0o700);
    for suffix in ["-wal", "-shm"] {
        let sidecar = std::path::PathBuf::from(format!("{}{suffix}", path.display()));
        if sidecar.exists() {
            let mode = std::fs::metadata(&sidecar).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{} must be private", sidecar.display());
        }
    }
    let lock_mode = std::fs::metadata(path.with_extension("lock"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(lock_mode, 0o600);
}

#[tokio::test]
async fn a_changed_account_or_root_resets_items_and_the_cursor() {
    let store = SqliteSyncStore::open_in_memory().unwrap();
    let root = item_id("root");

    assert!(
        store
            .ensure_identity(&account("account-1"), &root, Path::new("/mirror"))
            .await
            .unwrap()
    );
    store.apply_page(&tree(), &root).await.unwrap();
    store
        .save_cursor(&DeltaToken::new("cursor-1").unwrap())
        .await
        .unwrap();

    assert!(
        !store
            .ensure_identity(&account("account-1"), &root, Path::new("/mirror"))
            .await
            .unwrap()
    );
    assert_eq!(store.load_items().await.unwrap().len(), 3);

    assert!(
        store
            .ensure_identity(&account("account-2"), &root, Path::new("/mirror"))
            .await
            .unwrap()
    );
    assert!(store.load_items().await.unwrap().is_empty());
    assert!(store.load_cursor().await.unwrap().is_none());

    store.apply_page(&tree(), &root).await.unwrap();
    assert!(
        store
            .ensure_identity(
                &account("account-2"),
                &item_id("root-2"),
                Path::new("/mirror")
            )
            .await
            .unwrap()
    );
    assert!(store.load_items().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_second_process_cannot_open_the_state_database() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sync-state.sqlite3");
    let first = SqliteSyncStore::open(&path).unwrap();

    let error = match SqliteSyncStore::open(&path) {
        Ok(_) => panic!("a second lock must be refused"),
        Err(error) => error,
    };
    assert!(matches!(error, AppError::Conflict(_)), "{error}");

    drop(first);
    SqliteSyncStore::open(&path).expect("the lock is released when the store is dropped");
}

#[tokio::test]
async fn a_legacy_table_with_user_version_zero_is_repaired() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sync-state.sqlite3");
    {
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE items (
                    cloud_id TEXT PRIMARY KEY,
                    parent_id TEXT,
                    name TEXT,
                    kind TEXT NOT NULL,
                    revision TEXT NOT NULL,
                    size INTEGER NOT NULL,
                    mtime TEXT NOT NULL,
                    hash TEXT,
                    ctag TEXT,
                    deleted INTEGER NOT NULL DEFAULT 0
                 );
                 PRAGMA user_version = 0;",
            )
            .unwrap();
    }

    let store = SqliteSyncStore::open(&path).unwrap();
    store.apply_page(&tree(), &item_id("root")).await.unwrap();
    assert!(
        store
            .mark_downloaded_if_revision(
                &item_id("a"),
                "c:c1",
                10,
                DateTime::<Utc>::UNIX_EPOCH,
                "a.txt",
                "local-hash",
            )
            .await
            .unwrap()
    );
    assert_eq!(store.load_items().await.unwrap().len(), 3);
}

#[tokio::test]
async fn repeated_not_found_counts_tombstone_and_reset_on_upsert() {
    let store = SqliteSyncStore::open_in_memory().unwrap();
    let root = item_id("root");
    store.apply_page(&tree(), &root).await.unwrap();

    assert_eq!(
        store
            .record_not_found_if_revision(&item_id("a"), "c:c1")
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        store
            .record_not_found_if_revision(&item_id("a"), "c:c1")
            .await
            .unwrap(),
        2
    );
    assert!(
        store
            .mark_missing_if_revision(&item_id("a"), "c:c1")
            .await
            .unwrap()
    );
    let items = store.load_items().await.unwrap();
    assert!(
        items
            .iter()
            .find(|item| item.id == item_id("a"))
            .unwrap()
            .deleted
    );

    store.apply_page(&tree(), &root).await.unwrap();
    assert_eq!(
        store
            .record_not_found_if_revision(&item_id("a"), "c:c1")
            .await
            .unwrap(),
        1,
        "an upsert resets the 404 counter"
    );
}

fn legacy_items_schema(extra_columns: &str) -> String {
    format!(
        "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE items (
            cloud_id TEXT PRIMARY KEY,
            parent_id TEXT,
            name TEXT,
            kind TEXT NOT NULL,
            revision TEXT NOT NULL,
            size INTEGER NOT NULL,
            mtime TEXT NOT NULL,
            hash TEXT,
            ctag TEXT,
            deleted INTEGER NOT NULL DEFAULT 0,
            downloaded_revision TEXT,
            downloaded_size INTEGER,
            downloaded_mtime TEXT,
            {extra_columns}
            dir_ready_revision TEXT,
            last_error TEXT
         );"
    )
}

#[tokio::test]
async fn a_version_two_database_gains_local_hash_and_not_found_count() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sync-state.sqlite3");
    {
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(&format!(
                "{} PRAGMA user_version = 2;",
                legacy_items_schema("downloaded_path TEXT,")
            ))
            .unwrap();
    }

    let store = SqliteSyncStore::open(&path).unwrap();
    let root = item_id("root");
    store.apply_page(&tree(), &root).await.unwrap();
    assert_eq!(
        store
            .record_not_found_if_revision(&item_id("a"), "c:c1")
            .await
            .unwrap(),
        1
    );
    assert!(
        store
            .mark_downloaded_if_revision(
                &item_id("a"),
                "c:c1",
                10,
                DateTime::<Utc>::UNIX_EPOCH,
                "a.txt",
                "local-hash",
            )
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn a_version_four_database_with_legacy_hash_columns_still_opens() {
    // Existing v4 databases may still carry the old nullable hash/ctag columns;
    // opening them under schema v5 must ignore those extra columns.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sync-state.sqlite3");
    {
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(&format!(
                "{} PRAGMA user_version = 4;",
                legacy_items_schema(
                    "downloaded_path TEXT, downloaded_local_hash TEXT, not_found_count INTEGER NOT NULL DEFAULT 0,"
                )
            ))
            .unwrap();
    }

    let store = SqliteSyncStore::open(&path).unwrap();
    let root = item_id("root");
    store.apply_page(&tree(), &root).await.unwrap();
    let items = store.load_items().await.unwrap();
    assert!(items.iter().any(|item| item.id == item_id("a")));
    assert!(
        store
            .save_cursor(&DeltaToken::new("cursor").unwrap())
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn a_version_three_database_gains_not_found_count() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sync-state.sqlite3");
    {
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(&format!(
                "{} PRAGMA user_version = 3;",
                legacy_items_schema("downloaded_path TEXT, downloaded_local_hash TEXT,")
            ))
            .unwrap();
    }

    let store = SqliteSyncStore::open(&path).unwrap();
    let root = item_id("root");
    store.apply_page(&tree(), &root).await.unwrap();
    assert_eq!(
        store
            .record_not_found_if_revision(&item_id("a"), "c:c1")
            .await
            .unwrap(),
        1
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_non_utf8_local_root_has_a_distinct_identity() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join(OsString::from_vec(b"root-\xff".to_vec()));
    let second = dir.path().join(OsString::from_vec(b"root-\xfe".to_vec()));
    std::fs::create_dir_all(&first).unwrap();
    std::fs::create_dir_all(&second).unwrap();
    let store = SqliteSyncStore::open_in_memory().unwrap();
    let root = item_id("root");

    assert!(
        store
            .ensure_identity(&account("account-1"), &root, &first)
            .await
            .unwrap()
    );
    assert!(
        !store
            .ensure_identity(&account("account-1"), &root, &first)
            .await
            .unwrap()
    );
    assert!(
        store
            .ensure_identity(&account("account-1"), &root, &second)
            .await
            .unwrap()
    );
}
