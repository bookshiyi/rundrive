use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rundrive_application::{
    AppResult, CancelToken, Clock, DownloadSink, SyncEngine, SyncGateway, SyncStateStore,
};
use rundrive_domain::{
    AccountId, AppError, DeltaPage, DeltaToken, ItemId, ItemName, RemoteChange, RemoteItem,
    RemoteVersion, SyncItemKind,
};
use rundrive_infrastructure::local_files::LocalFiles;
use rundrive_infrastructure::sync::SqliteSyncStore;

fn account() -> AccountId {
    AccountId::new("account-1").unwrap()
}

fn id(raw: &str) -> ItemId {
    ItemId::new(raw).unwrap()
}

fn name(raw: &str) -> ItemName {
    ItemName::new(raw).unwrap()
}

fn folder(id: &str, parent: Option<&str>, raw_name: &str) -> RemoteItem {
    RemoteItem::new(
        self::id(id),
        parent.map(self::id),
        name(raw_name),
        SyncItemKind::Folder,
        RemoteVersion::new(0, DateTime::<Utc>::UNIX_EPOCH, None, Some("folder".into())),
    )
}

fn file(id: &str, parent: Option<&str>, raw_name: &str, ctag: &str, size: u64) -> RemoteItem {
    RemoteItem::new(
        self::id(id),
        parent.map(self::id),
        name(raw_name),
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

#[derive(Default)]
struct FakeGateway {
    pages: Mutex<VecDeque<AppResult<DeltaPage>>>,
    contents: Mutex<HashMap<ItemId, Vec<u8>>>,
    downloads: Mutex<Vec<ItemId>>,
}

impl FakeGateway {
    fn push_page(&self, page: DeltaPage) {
        self.pages.lock().unwrap().push_back(Ok(page));
    }

    fn set_content(&self, id: ItemId, bytes: &[u8]) {
        self.contents.lock().unwrap().insert(id, bytes.to_vec());
    }

    fn downloads(&self) -> Vec<ItemId> {
        self.downloads.lock().unwrap().clone()
    }
}

#[async_trait]
impl SyncGateway for FakeGateway {
    async fn delta(
        &self,
        _cursor: Option<&DeltaToken>,
        _cancel: &CancelToken,
    ) -> AppResult<DeltaPage> {
        self.pages
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Err(AppError::Protocol("no fake delta page".to_string())))
    }

    async fn download_item(
        &self,
        item_id: &ItemId,
        sink: &mut dyn DownloadSink,
        _cancel: &CancelToken,
    ) -> AppResult<u64> {
        self.downloads.lock().unwrap().push(item_id.clone());
        let bytes = self
            .contents
            .lock()
            .unwrap()
            .get(item_id)
            .cloned()
            .unwrap_or_default();
        sink.write_chunk(&bytes).await?;
        Ok(bytes.len() as u64)
    }
}

struct FixedClock(DateTime<Utc>);

impl Clock for FixedClock {
    fn now(&self) -> DateTime<Utc> {
        self.0
    }
}

#[tokio::test]
async fn real_store_and_local_files_mirror_and_preserve_data() {
    let gateway = Arc::new(FakeGateway::default());
    let store = Arc::new(SqliteSyncStore::open_in_memory().unwrap());
    let local = Arc::new(LocalFiles::new());
    let clock = Arc::new(FixedClock(SystemTime::UNIX_EPOCH.into()));
    let engine = SyncEngine::new(gateway.clone(), store.clone(), local, clock);
    let dir = tempfile::tempdir().unwrap();
    let root = id("root");

    gateway.push_page(page(
        vec![
            RemoteChange::Upsert(folder("root", None, "root")),
            RemoteChange::Upsert(folder("docs", Some("root"), "docs")),
            RemoteChange::Upsert(file("a", Some("docs"), "a.txt", "c1", 2)),
        ],
        "1",
    ));
    gateway.set_content(id("a"), b"v1");

    let report = engine
        .run_once(&account(), &root, dir.path())
        .await
        .unwrap();
    assert_eq!(report.downloaded, 1);
    assert_eq!(
        tokio::fs::read(dir.path().join("docs/a.txt"))
            .await
            .unwrap(),
        b"v1"
    );

    // A no-op delta pass must not download again.
    gateway.push_page(page(Vec::new(), "2"));
    let report = engine
        .run_once(&account(), &root, dir.path())
        .await
        .unwrap();
    assert_eq!(report.downloaded, 0);
    assert_eq!(gateway.downloads().len(), 1);

    // A local edit must be preserved before the new remote content lands.
    tokio::fs::write(dir.path().join("docs/a.txt"), b"local edit")
        .await
        .unwrap();
    gateway.push_page(page(
        vec![RemoteChange::Upsert(file(
            "a",
            Some("docs"),
            "a.txt",
            "c2",
            2,
        ))],
        "3",
    ));
    gateway.set_content(id("a"), b"v2");
    let report = engine
        .run_once(&account(), &root, dir.path())
        .await
        .unwrap();
    assert_eq!(report.backed_up, 1);
    assert_eq!(
        tokio::fs::read(dir.path().join("docs/a.txt"))
            .await
            .unwrap(),
        b"v2"
    );

    let mut backup = None;
    let mut entries = tokio::fs::read_dir(dir.path().join("docs")).await.unwrap();
    while let Some(entry) = entries.next_entry().await.unwrap() {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with("a.txt.pre-sync-")
        {
            backup = Some(entry.path());
        }
    }
    let backup = backup.expect("the local edit must be preserved");
    assert_eq!(tokio::fs::read(&backup).await.unwrap(), b"local edit");

    // S0 never deletes a local file on a remote deletion.
    gateway.push_page(page(vec![RemoteChange::Delete { id: id("a") }], "4"));
    let report = engine
        .run_once(&account(), &root, dir.path())
        .await
        .unwrap();
    assert_eq!(report.downloaded, 0);
    assert_eq!(
        tokio::fs::read(dir.path().join("docs/a.txt"))
            .await
            .unwrap(),
        b"v2"
    );
    let stored = store
        .load_items()
        .await
        .unwrap()
        .into_iter()
        .find(|item| item.id == id("a"))
        .unwrap();
    assert!(stored.deleted);
}

#[cfg(unix)]
#[tokio::test]
async fn a_symlinked_folder_cannot_escape_the_sync_root() {
    use std::os::unix::fs::symlink;

    let gateway = Arc::new(FakeGateway::default());
    let store = Arc::new(SqliteSyncStore::open_in_memory().unwrap());
    let local = Arc::new(LocalFiles::new());
    let clock = Arc::new(FixedClock(SystemTime::UNIX_EPOCH.into()));
    let engine = SyncEngine::new(gateway.clone(), store, local, clock);
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(".rundrive-sync:root"), b"marker").unwrap();

    symlink(outside.path(), dir.path().join("docs")).unwrap();
    gateway.push_page(page(
        vec![
            RemoteChange::Upsert(folder("root", None, "root")),
            RemoteChange::Upsert(folder("docs", Some("root"), "docs")),
            RemoteChange::Upsert(file("a", Some("docs"), "a.txt", "c1", 1)),
        ],
        "1",
    ));
    gateway.set_content(id("a"), b"x");

    let report = engine
        .run_once(&account(), &id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(report.downloaded, 0);
    assert_eq!(
        report.failed, 2,
        "both the folder step and the file step are refused"
    );
    assert!(!outside.path().join("a.txt").exists());
    assert!(gateway.downloads().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn a_symlinked_parent_cannot_escape_at_depth_two() {
    use std::os::unix::fs::symlink;

    let gateway = Arc::new(FakeGateway::default());
    let store = Arc::new(SqliteSyncStore::open_in_memory().unwrap());
    let local = Arc::new(LocalFiles::new());
    let clock = Arc::new(FixedClock(SystemTime::UNIX_EPOCH.into()));
    let engine = SyncEngine::new(gateway.clone(), store, local, clock);
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(".rundrive-sync:root"), b"marker").unwrap();

    symlink(outside.path(), dir.path().join("docs")).unwrap();
    gateway.push_page(page(
        vec![
            RemoteChange::Upsert(folder("root", None, "root")),
            RemoteChange::Upsert(folder("docs", Some("root"), "docs")),
            RemoteChange::Upsert(folder("sub", Some("docs"), "sub")),
            RemoteChange::Upsert(file("a", Some("sub"), "a.txt", "c1", 1)),
        ],
        "1",
    ));
    gateway.set_content(id("a"), b"x");

    let report = engine
        .run_once(&account(), &id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(report.downloaded, 0);
    assert!(report.failed >= 1);
    assert!(!outside.path().join("sub").exists());
    assert!(gateway.downloads().is_empty());
}

#[tokio::test]
async fn a_remote_name_that_looks_like_a_staging_file_is_faulted() {
    let gateway = Arc::new(FakeGateway::default());
    let store = Arc::new(SqliteSyncStore::open_in_memory().unwrap());
    let local = Arc::new(LocalFiles::new());
    let clock = Arc::new(FixedClock(SystemTime::UNIX_EPOCH.into()));
    let engine = SyncEngine::new(gateway.clone(), store, local, clock);
    let dir = tempfile::tempdir().unwrap();
    let root = id("root");

    gateway.push_page(page(
        vec![
            RemoteChange::Upsert(folder("root", None, "root")),
            RemoteChange::Upsert(file("a", Some("root"), "a.txt", "c1", 1)),
            RemoteChange::Upsert(file(
                "lookalike",
                Some("root"),
                "a.txt.rundrive-sync:1.partial",
                "c1",
                1,
            )),
        ],
        "1",
    ));
    gateway.set_content(id("a"), b"x");
    gateway.set_content(id("lookalike"), b"y");

    let report = engine
        .run_once(&account(), &root, dir.path())
        .await
        .unwrap();

    assert_eq!(report.downloaded, 1);
    assert_eq!(report.faults, 1);
    assert!(dir.path().join("a.txt").exists());
    assert!(!dir.path().join("a.txt.rundrive-sync:1.partial").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn a_leaf_symlink_is_replaced_without_touching_its_target() {
    use std::os::unix::fs::symlink;

    let gateway = Arc::new(FakeGateway::default());
    let store = Arc::new(SqliteSyncStore::open_in_memory().unwrap());
    let local = Arc::new(LocalFiles::new());
    let clock = Arc::new(FixedClock(SystemTime::UNIX_EPOCH.into()));
    let engine = SyncEngine::new(gateway.clone(), store, local, clock);
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let target = outside.path().join("secret.txt");
    std::fs::write(&target, b"do not touch").unwrap();
    symlink(&target, dir.path().join("a.txt")).unwrap();
    std::fs::write(dir.path().join(".rundrive-sync:root"), b"marker").unwrap();

    gateway.push_page(page(
        vec![
            RemoteChange::Upsert(folder("root", None, "root")),
            RemoteChange::Upsert(file("a", Some("root"), "a.txt", "c1", 1)),
        ],
        "1",
    ));
    gateway.set_content(id("a"), b"x");

    let report = engine
        .run_once(&account(), &id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(report.downloaded, 1);
    assert_eq!(std::fs::read(&target).unwrap(), b"do not touch");
    assert_eq!(std::fs::read(dir.path().join("a.txt")).unwrap(), b"x");
}

#[cfg(unix)]
#[tokio::test]
async fn an_in_root_symlink_parent_is_refused() {
    use std::os::unix::fs::symlink;

    let gateway = Arc::new(FakeGateway::default());
    let store = Arc::new(SqliteSyncStore::open_in_memory().unwrap());
    let local = Arc::new(LocalFiles::new());
    let clock = Arc::new(FixedClock(SystemTime::UNIX_EPOCH.into()));
    let engine = SyncEngine::new(gateway.clone(), store, local, clock);
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("real")).unwrap();
    std::fs::write(dir.path().join("real/victim.txt"), b"victim").unwrap();
    symlink("real", dir.path().join("alias")).unwrap();
    std::fs::write(dir.path().join(".rundrive-sync:root"), b"marker").unwrap();

    gateway.push_page(page(
        vec![
            RemoteChange::Upsert(folder("root", None, "root")),
            RemoteChange::Upsert(folder("alias", Some("root"), "alias")),
            RemoteChange::Upsert(file("victim", Some("alias"), "victim.txt", "c1", 1)),
        ],
        "1",
    ));
    gateway.set_content(id("victim"), b"x");

    let report = engine
        .run_once(&account(), &id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(report.downloaded, 0);
    assert!(report.failed >= 1);
    assert_eq!(
        std::fs::read(dir.path().join("real/victim.txt")).unwrap(),
        b"victim"
    );
    assert!(gateway.downloads().is_empty());
}
