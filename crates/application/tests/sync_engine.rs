use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rundrive_application::{
    AppResult, CancelToken, Clock, DownloadSink, LocalFileInfo, SyncEngine, SyncGateway,
    SyncLocalStore, SyncOptions, SyncRunGate, SyncRunGuard, SyncStateStore,
};
use rundrive_domain::{
    AccountId, AppError, DeltaPage, DeltaToken, ItemId, ItemName, PageToken, RemoteChange,
    RemoteItem, RemoteVersion, SyncItem, SyncItemKind, TransferId,
};
use tempfile::TempDir;
use tokio::sync::Notify;

fn account() -> AccountId {
    AccountId::new("account-1").unwrap()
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

#[derive(Default)]
struct MemoryStore {
    cursor: Mutex<Option<DeltaToken>>,
    items: Mutex<BTreeMap<ItemId, SyncItem>>,
    fail_apply: AtomicBool,
    identity: Mutex<Option<(String, String, String)>>,
    not_found: Mutex<HashMap<ItemId, u32>>,
    resync_pending: AtomicBool,
}

impl MemoryStore {
    fn fail_next_apply(&self) {
        self.fail_apply.store(true, Ordering::SeqCst);
    }
}

#[async_trait]
impl SyncStateStore for MemoryStore {
    async fn ensure_identity(
        &self,
        account_id: &AccountId,
        root_id: &ItemId,
        local_root: &Path,
    ) -> AppResult<bool> {
        let next = (
            account_id.as_str().to_string(),
            root_id.as_str().to_string(),
            local_root.to_string_lossy().to_string(),
        );
        let mut identity = self.identity.lock().unwrap();
        if identity.as_ref() == Some(&next) {
            return Ok(false);
        }
        *identity = Some(next);
        *self.cursor.lock().unwrap() = None;
        self.items.lock().unwrap().clear();
        self.not_found.lock().unwrap().clear();
        self.resync_pending.store(false, Ordering::SeqCst);
        Ok(true)
    }

    async fn load_cursor(&self) -> AppResult<Option<DeltaToken>> {
        Ok(self.cursor.lock().unwrap().clone())
    }

    async fn save_cursor(&self, cursor: &DeltaToken) -> AppResult<()> {
        *self.cursor.lock().unwrap() = Some(cursor.clone());
        Ok(())
    }

    async fn clear_cursor(&self) -> AppResult<()> {
        *self.cursor.lock().unwrap() = None;
        Ok(())
    }

    async fn begin_resync(&self) -> AppResult<()> {
        *self.cursor.lock().unwrap() = None;
        self.resync_pending.store(true, Ordering::SeqCst);
        Ok(())
    }

    async fn resync_pending(&self) -> AppResult<bool> {
        Ok(self.resync_pending.load(Ordering::SeqCst))
    }

    async fn finish_resync(&self, cursor: &DeltaToken) -> AppResult<()> {
        *self.cursor.lock().unwrap() = Some(cursor.clone());
        self.resync_pending.store(false, Ordering::SeqCst);
        Ok(())
    }

    async fn apply_page(&self, page: &DeltaPage, root_id: &ItemId) -> AppResult<()> {
        if self.fail_apply.swap(false, Ordering::SeqCst) {
            return Err(AppError::Io("injected apply failure".to_string()));
        }
        let mut items = self.items.lock().unwrap();
        for change in page.changes() {
            match change {
                RemoteChange::Upsert(item) => {
                    let revision = item.revision();
                    let previous = items.get(item.id()).cloned();
                    let preserved_parent = previous.as_ref().and_then(|p| p.parent_id.clone());
                    let (
                        downloaded_revision,
                        downloaded_size,
                        downloaded_mtime,
                        downloaded_path,
                        downloaded_local_hash,
                        dir_ready,
                    ) = match previous {
                        Some(previous) => (
                            previous.downloaded_revision,
                            previous.downloaded_size,
                            previous.downloaded_mtime,
                            previous.downloaded_path,
                            previous.downloaded_local_hash,
                            previous.dir_ready_revision,
                        ),
                        None => (None, None, None, None, None, None),
                    };
                    let parent = if item.id() == root_id {
                        None
                    } else {
                        item.parent_id().cloned().or(preserved_parent)
                    };
                    let mut row = SyncItem::new(
                        item.id().clone(),
                        parent,
                        Some(item.name().clone()),
                        item.kind(),
                        revision,
                        item.version().size(),
                        item.version().mtime(),
                    );
                    row.downloaded_revision = downloaded_revision;
                    row.downloaded_size = downloaded_size;
                    row.downloaded_mtime = downloaded_mtime;
                    row.downloaded_path = downloaded_path;
                    row.downloaded_local_hash = downloaded_local_hash;
                    row.dir_ready_revision = dir_ready;
                    self.not_found.lock().unwrap().remove(&row.id);
                    items.insert(row.id.clone(), row);
                }
                RemoteChange::Delete { id } => {
                    self.not_found.lock().unwrap().remove(id);
                    if let Some(row) = items.get_mut(id) {
                        row.deleted = true;
                        row.downloaded_revision = None;
                        row.downloaded_size = None;
                        row.downloaded_mtime = None;
                        row.downloaded_path = None;
                        row.downloaded_local_hash = None;
                        row.dir_ready_revision = None;
                        row.last_error = None;
                    } else {
                        items.insert(
                            id.clone(),
                            SyncItem::new(
                                id.clone(),
                                None,
                                None,
                                SyncItemKind::File,
                                "deleted".to_string(),
                                0,
                                DateTime::<Utc>::UNIX_EPOCH,
                            )
                            .deleted(),
                        );
                    }
                }
            }
        }
        Ok(())
    }

    async fn tombstone_unseen(&self, seen: &[ItemId]) -> AppResult<u32> {
        let seen: HashSet<&ItemId> = seen.iter().collect();
        let mut items = self.items.lock().unwrap();
        let mut not_found = self.not_found.lock().unwrap();
        let mut count = 0;
        for row in items.values_mut() {
            if !row.deleted && !seen.contains(&row.id) {
                row.deleted = true;
                row.downloaded_revision = None;
                row.downloaded_size = None;
                row.downloaded_mtime = None;
                row.downloaded_path = None;
                row.downloaded_local_hash = None;
                row.dir_ready_revision = None;
                row.last_error = None;
                not_found.remove(&row.id);
                count += 1;
            }
        }
        Ok(count)
    }

    async fn load_items(&self) -> AppResult<Vec<SyncItem>> {
        Ok(self.items.lock().unwrap().values().cloned().collect())
    }

    async fn mark_dir_ready_if_revision(&self, id: &ItemId, expected: &str) -> AppResult<bool> {
        let mut items = self.items.lock().unwrap();
        let Some(row) = items.get_mut(id) else {
            return Ok(false);
        };
        if row.revision != expected || row.deleted {
            return Ok(false);
        }
        row.dir_ready_revision = Some(expected.to_string());
        row.last_error = None;
        self.not_found.lock().unwrap().remove(id);
        Ok(true)
    }

    async fn mark_downloaded_if_revision(
        &self,
        id: &ItemId,
        expected: &str,
        size: u64,
        mtime: DateTime<Utc>,
        path: &str,
        local_hash: &str,
    ) -> AppResult<bool> {
        let mut items = self.items.lock().unwrap();
        let Some(row) = items.get_mut(id) else {
            return Ok(false);
        };
        if row.revision != expected || row.deleted {
            return Ok(false);
        }
        row.downloaded_revision = Some(expected.to_string());
        row.downloaded_size = Some(size);
        row.downloaded_mtime = Some(mtime);
        row.downloaded_path = Some(path.to_string());
        row.downloaded_local_hash = Some(local_hash.to_string());
        row.last_error = None;
        self.not_found.lock().unwrap().remove(id);
        Ok(true)
    }

    async fn record_not_found_if_revision(&self, id: &ItemId, expected: &str) -> AppResult<u32> {
        let mut items = self.items.lock().unwrap();
        let Some(row) = items.get_mut(id) else {
            return Ok(0);
        };
        if row.revision != expected || row.deleted {
            return Ok(0);
        }
        row.last_error = Some("the content is not available yet; will retry".to_string());
        drop(items);
        let mut counts = self.not_found.lock().unwrap();
        let count = counts.entry(id.clone()).or_default();
        *count = count.saturating_add(1);
        Ok(*count)
    }

    async fn mark_missing_if_revision(&self, id: &ItemId, expected: &str) -> AppResult<bool> {
        let mut items = self.items.lock().unwrap();
        let Some(row) = items.get_mut(id) else {
            return Ok(false);
        };
        if row.revision != expected || row.deleted {
            return Ok(false);
        }
        row.deleted = true;
        row.downloaded_revision = None;
        row.downloaded_size = None;
        row.downloaded_mtime = None;
        row.downloaded_path = None;
        row.downloaded_local_hash = None;
        row.dir_ready_revision = None;
        row.last_error = None;
        drop(items);
        self.not_found.lock().unwrap().remove(id);
        Ok(true)
    }

    async fn mark_failed(&self, id: &ItemId, error: &str) -> AppResult<()> {
        let error: String = error.chars().take(300).collect();
        if let Some(row) = self.items.lock().unwrap().get_mut(id) {
            row.last_error = Some(error);
        }
        Ok(())
    }

    async fn mark_failed_if_revision(
        &self,
        id: &ItemId,
        expected: &str,
        error: &str,
    ) -> AppResult<bool> {
        let error: String = error.chars().take(300).collect();
        let mut items = self.items.lock().unwrap();
        let Some(row) = items.get_mut(id) else {
            return Ok(false);
        };
        if row.revision != expected || row.deleted {
            return Ok(false);
        }
        row.last_error = Some(error);
        Ok(true)
    }
}

#[derive(Default)]
struct FakeGateway {
    pages: Mutex<VecDeque<AppResult<DeltaPage>>>,
    contents: Mutex<HashMap<ItemId, Vec<u8>>>,
    fail: Mutex<HashSet<ItemId>>,
    calls: Mutex<Vec<Option<String>>>,
    downloads: Mutex<Vec<ItemId>>,
    not_found: Mutex<HashSet<ItemId>>,
    reported_size: Mutex<HashMap<ItemId, u64>>,
}

impl FakeGateway {
    fn push_page(&self, page: DeltaPage) {
        self.pages.lock().unwrap().push_back(Ok(page));
    }

    fn push_error(&self, error: AppError) {
        self.pages.lock().unwrap().push_back(Err(error));
    }

    fn set_content(&self, id: ItemId, bytes: &[u8]) {
        self.contents.lock().unwrap().insert(id, bytes.to_vec());
    }

    fn fail_item(&self, id: ItemId) {
        self.fail.lock().unwrap().insert(id);
    }

    fn fail_not_found(&self, id: ItemId) {
        self.not_found.lock().unwrap().insert(id);
    }

    fn report_size(&self, id: ItemId, size: u64) {
        self.reported_size.lock().unwrap().insert(id, size);
    }

    fn calls(&self) -> Vec<Option<String>> {
        self.calls.lock().unwrap().clone()
    }

    fn downloads(&self) -> Vec<ItemId> {
        self.downloads.lock().unwrap().clone()
    }
}

#[async_trait]
impl SyncGateway for FakeGateway {
    async fn delta(
        &self,
        cursor: Option<&DeltaToken>,
        _cancel: &CancelToken,
    ) -> AppResult<DeltaPage> {
        self.calls
            .lock()
            .unwrap()
            .push(cursor.map(|token| token.as_str().to_string()));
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
        if self.not_found.lock().unwrap().contains(item_id) {
            return Err(AppError::NotFound("injected missing content".to_string()));
        }
        if self.fail.lock().unwrap().contains(item_id) {
            return Err(AppError::Network("injected download failure".to_string()));
        }
        let bytes = self
            .contents
            .lock()
            .unwrap()
            .get(item_id)
            .cloned()
            .unwrap_or_default();
        sink.write_chunk(&bytes).await?;
        Ok(self
            .reported_size
            .lock()
            .unwrap()
            .get(item_id)
            .copied()
            .unwrap_or(bytes.len() as u64))
    }
}

#[derive(Default)]
struct FakeLocal {
    fail_finish: Arc<AtomicBool>,
    fail_hash: Arc<AtomicBool>,
    hash_calls: Arc<std::sync::atomic::AtomicUsize>,
    fail_hash_on_call: Arc<Mutex<Option<usize>>>,
    fail_metadata_for: Arc<Mutex<Option<String>>>,
    hash_gate_armed: Arc<AtomicBool>,
    hash_gate_started: Arc<Notify>,
    hash_gate_release: Arc<Notify>,
}

struct FileSink {
    destination: PathBuf,
    bytes: Vec<u8>,
    fail_finish: Arc<AtomicBool>,
}

#[async_trait]
impl DownloadSink for FileSink {
    async fn write_chunk(&mut self, chunk: &[u8]) -> AppResult<()> {
        self.bytes.extend_from_slice(chunk);
        Ok(())
    }

    async fn finish(&mut self) -> AppResult<()> {
        if self.fail_finish.load(Ordering::SeqCst) {
            return Err(AppError::Io("injected finish failure".to_string()));
        }
        tokio::fs::write(&self.destination, &self.bytes)
            .await
            .map_err(|error| AppError::Io(error.to_string()))
    }

    async fn finish_new(&mut self) -> AppResult<()> {
        if tokio::fs::try_exists(&self.destination)
            .await
            .unwrap_or(false)
        {
            return Err(AppError::Conflict(format!(
                "{} appeared while syncing",
                self.destination.display()
            )));
        }
        self.finish().await
    }

    async fn abort(&mut self) {
        self.bytes.clear();
    }
}

#[async_trait]
impl SyncLocalStore for FakeLocal {
    async fn create_root_dir(&self, path: &Path) -> AppResult<()> {
        tokio::fs::create_dir_all(path).await.map_err(|error| {
            AppError::Io(format!(
                "could not create the sync root {}: {error}",
                path.display()
            ))
        })
    }

    async fn create_dir_all(&self, _root: &Path, path: &Path) -> AppResult<()> {
        tokio::fs::create_dir_all(path)
            .await
            .map_err(|error| AppError::Io(error.to_string()))
    }

    async fn canonicalize(&self, path: &Path) -> AppResult<PathBuf> {
        tokio::fs::canonicalize(path)
            .await
            .map_err(|error| AppError::Io(error.to_string()))
    }

    async fn read_dir_names(&self, _root: &Path, path: &Path) -> AppResult<Vec<String>> {
        let mut entries = tokio::fs::read_dir(path)
            .await
            .map_err(|error| AppError::Io(error.to_string()))?;
        let mut names = Vec::new();
        while let Some(entry) = entries
            .next_entry()
            .await
            .map_err(|error| AppError::Io(error.to_string()))?
        {
            names.push(entry.file_name().to_string_lossy().to_string());
        }
        Ok(names)
    }

    async fn hash_file(&self, _root: &Path, path: &Path) -> AppResult<String> {
        let call = self.hash_calls.fetch_add(1, Ordering::SeqCst) + 1;
        if self.fail_hash.load(Ordering::SeqCst)
            || *self.fail_hash_on_call.lock().unwrap() == Some(call)
        {
            return Err(AppError::Io("injected hash failure".to_string()));
        }
        if self.hash_gate_armed.swap(false, Ordering::SeqCst) {
            self.hash_gate_started.notify_one();
            self.hash_gate_release.notified().await;
        }
        let path = path.to_path_buf();
        tokio::task::spawn_blocking(move || {
            let bytes = std::fs::read(&path).map_err(|error| AppError::Io(error.to_string()))?;
            Ok(blake3::hash(&bytes).to_hex().to_string())
        })
        .await
        .map_err(|error| AppError::Io(error.to_string()))?
    }

    async fn write_file(&self, _root: &Path, path: &Path, contents: &[u8]) -> AppResult<()> {
        tokio::fs::write(path, contents)
            .await
            .map_err(|error| AppError::Io(error.to_string()))
    }

    async fn is_symlink(&self, _root: &Path, path: &Path) -> AppResult<bool> {
        match tokio::fs::symlink_metadata(path).await {
            Ok(metadata) => Ok(metadata.file_type().is_symlink()),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                Ok(false)
            }
            Err(error) => Err(AppError::Io(error.to_string())),
        }
    }

    async fn metadata(&self, _root: &Path, path: &Path) -> AppResult<Option<LocalFileInfo>> {
        if self.fail_metadata_for.lock().unwrap().as_deref()
            == path.file_name().and_then(|name| name.to_str())
        {
            return Err(AppError::Io("injected metadata failure".to_string()));
        }
        match tokio::fs::metadata(path).await {
            Ok(metadata) => Ok(Some(LocalFileInfo {
                size: metadata.len(),
                mtime: metadata
                    .modified()
                    .map(DateTime::<Utc>::from)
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
            Err(error) => Err(AppError::Io(error.to_string())),
        }
    }

    async fn create_sink(
        &self,
        _root: &Path,
        path: &Path,
        _transfer_id: &TransferId,
    ) -> AppResult<Box<dyn DownloadSink>> {
        Ok(Box::new(FileSink {
            destination: path.to_path_buf(),
            bytes: Vec::new(),
            fail_finish: self.fail_finish.clone(),
        }))
    }

    async fn rename(&self, _root: &Path, from: &Path, to: &Path) -> AppResult<()> {
        tokio::fs::rename(from, to)
            .await
            .map_err(|error| AppError::Io(error.to_string()))
    }

    async fn remove_file(&self, _root: &Path, path: &Path) -> AppResult<()> {
        match tokio::fs::remove_file(path).await {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(AppError::Io(error.to_string())),
        }
    }

    async fn set_mtime(&self, _root: &Path, path: &Path, mtime: DateTime<Utc>) -> AppResult<()> {
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .map_err(|error| AppError::Io(error.to_string()))?;
        let seconds = mtime.timestamp().max(0) as u64;
        let modified = UNIX_EPOCH + Duration::new(seconds, mtime.timestamp_subsec_nanos());
        file.set_times(std::fs::FileTimes::new().set_modified(modified))
            .map_err(|error| AppError::Io(error.to_string()))
    }
}

struct FixedClock(DateTime<Utc>);

impl Clock for FixedClock {
    fn now(&self) -> DateTime<Utc> {
        self.0
    }
}

fn harness_with_local() -> (
    SyncEngine,
    Arc<FakeGateway>,
    Arc<MemoryStore>,
    Arc<FakeLocal>,
    TempDir,
) {
    harness_with_options(100)
}

fn harness_with_options(
    max_steps: usize,
) -> (
    SyncEngine,
    Arc<FakeGateway>,
    Arc<MemoryStore>,
    Arc<FakeLocal>,
    TempDir,
) {
    let gateway = Arc::new(FakeGateway::default());
    let store = Arc::new(MemoryStore::default());
    let local = Arc::new(FakeLocal::default());
    let clock = Arc::new(FixedClock(SystemTime::UNIX_EPOCH.into()));
    let engine = SyncEngine::new(gateway.clone(), store.clone(), local.clone(), clock)
        .with_options(SyncOptions::new(max_steps));
    (engine, gateway, store, local, tempfile::tempdir().unwrap())
}

fn harness() -> (SyncEngine, Arc<FakeGateway>, Arc<MemoryStore>, TempDir) {
    let (engine, gateway, store, _local, dir) = harness_with_local();
    (engine, gateway, store, dir)
}

fn tree_page() -> DeltaPage {
    page(
        vec![
            RemoteChange::Upsert(folder("root", None, "root")),
            RemoteChange::Upsert(folder("docs", Some("root"), "docs")),
            RemoteChange::Upsert(file("a", Some("docs"), "a.txt", "c1", 2)),
        ],
        "1",
    )
}

#[tokio::test]
async fn first_sync_creates_folders_and_downloads_nested_files() {
    let (engine, gateway, store, dir) = harness();
    gateway.push_page(tree_page());
    gateway.set_content(item_id("a"), b"hi");

    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(report.downloaded, 1);
    assert_eq!(report.dirs_created, 1);
    assert_eq!(report.faults, 0);
    assert_eq!(report.failed, 0);
    assert_eq!(
        tokio::fs::read(dir.path().join("docs/a.txt"))
            .await
            .unwrap(),
        b"hi"
    );

    let items = store.load_items().await.unwrap();
    let downloaded = items.iter().find(|item| item.id == item_id("a")).unwrap();
    assert_eq!(downloaded.downloaded_revision.as_deref(), Some("c:c1"));
    assert_eq!(
        store.load_cursor().await.unwrap().unwrap().as_str(),
        "https://graph.example/delta?1"
    );
    assert!(dir.path().join(".rundrive-sync:root").exists());
}

#[tokio::test]
async fn an_upsert_without_a_parent_keeps_the_stored_parent() {
    let (engine, gateway, _store, dir) = harness();
    gateway.push_page(tree_page());
    gateway.set_content(item_id("a"), b"hi");
    engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    gateway.push_page(page(
        vec![RemoteChange::Upsert(file("a", None, "a.txt", "c2", 3))],
        "2",
    ));
    gateway.set_content(item_id("a"), b"new");
    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(report.faults, 0);
    assert_eq!(report.downloaded, 1);
    assert_eq!(
        tokio::fs::read(dir.path().join("docs/a.txt"))
            .await
            .unwrap(),
        b"new"
    );
}

#[tokio::test]
async fn a_second_run_with_no_changes_downloads_nothing() {
    let (engine, gateway, _store, dir) = harness();
    gateway.push_page(tree_page());
    gateway.set_content(item_id("a"), b"hi");
    engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    gateway.push_page(page(Vec::new(), "2"));
    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(report.downloaded, 0);
    assert_eq!(report.dirs_created, 0);
    assert_eq!(gateway.downloads().len(), 1);
}

#[tokio::test]
async fn a_remote_delete_keeps_the_local_file_in_s0() {
    let (engine, gateway, store, dir) = harness();
    gateway.push_page(tree_page());
    gateway.set_content(item_id("a"), b"hi");
    engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    gateway.push_page(page(vec![RemoteChange::Delete { id: item_id("a") }], "2"));
    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(report.downloaded, 0);
    assert_eq!(
        tokio::fs::read(dir.path().join("docs/a.txt"))
            .await
            .unwrap(),
        b"hi",
        "S0 must never delete a local file because the remote item disappeared"
    );
    let items = store.load_items().await.unwrap();
    assert!(
        items
            .iter()
            .find(|item| item.id == item_id("a"))
            .unwrap()
            .deleted
    );
}

#[tokio::test]
async fn an_untouched_synced_file_is_replaced_without_a_backup() {
    let (engine, gateway, _store, dir) = harness();
    gateway.push_page(tree_page());
    gateway.set_content(item_id("a"), b"hi");
    engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    gateway.push_page(page(
        vec![RemoteChange::Upsert(file(
            "a",
            Some("docs"),
            "a.txt",
            "c2",
            3,
        ))],
        "2",
    ));
    gateway.set_content(item_id("a"), b"new");
    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(report.downloaded, 1);
    assert_eq!(report.backed_up, 0);
    assert_eq!(
        tokio::fs::read(dir.path().join("docs/a.txt"))
            .await
            .unwrap(),
        b"new"
    );
    let mut entries = tokio::fs::read_dir(dir.path().join("docs")).await.unwrap();
    while let Some(entry) = entries.next_entry().await.unwrap() {
        assert!(
            !entry
                .file_name()
                .to_string_lossy()
                .starts_with("a.txt.pre-sync-"),
            "an untouched synced file must not be backed up on remote update"
        );
    }
}

#[tokio::test]
async fn a_failed_post_commit_hash_restores_an_unchanged_synced_file() {
    let (engine, gateway, _store, local, dir) = harness_with_local();
    gateway.push_page(tree_page());
    gateway.set_content(item_id("a"), b"hi");
    engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    // Call 2 is preserve_local's baseline hash (must succeed); call 3 is the
    // post-commit hash and fails.
    *local.fail_hash_on_call.lock().unwrap() = Some(3);
    gateway.push_page(page(
        vec![RemoteChange::Upsert(file(
            "a",
            Some("docs"),
            "a.txt",
            "c2",
            3,
        ))],
        "2",
    ));
    gateway.set_content(item_id("a"), b"new");
    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(report.failed, 1);
    assert_eq!(report.downloaded, 0);
    assert_eq!(
        tokio::fs::read(dir.path().join("docs/a.txt"))
            .await
            .unwrap(),
        b"hi",
        "a failed commit must restore the previous local file"
    );
    let mut entries = tokio::fs::read_dir(dir.path().join("docs")).await.unwrap();
    while let Some(entry) = entries.next_entry().await.unwrap() {
        assert!(
            !entry
                .file_name()
                .to_string_lossy()
                .starts_with("a.txt.pre-sync-"),
            "the rollback copy must not remain after restoring"
        );
    }
}

#[tokio::test]
async fn a_prefix_sibling_is_not_treated_as_a_crash_backup() {
    let (engine, gateway, _store, dir) = harness();
    gateway.push_page(tree_page());
    gateway.set_content(item_id("a"), b"hi");
    engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    let destination = dir.path().join("docs/a.txt");
    tokio::fs::remove_file(&destination).await.unwrap();
    let sibling = dir.path().join("docs/a.pre-sync-19700101000000");
    tokio::fs::write(&sibling, b"alias").await.unwrap();

    gateway.push_page(page(Vec::new(), "2"));
    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(report.downloaded, 1);
    assert_eq!(tokio::fs::read(&sibling).await.unwrap(), b"alias");
    assert_eq!(tokio::fs::read(&destination).await.unwrap(), b"hi");
}

#[tokio::test]
async fn a_locally_changed_file_is_backed_up_before_a_new_download() {
    let (engine, gateway, _store, dir) = harness();
    gateway.push_page(tree_page());
    gateway.set_content(item_id("a"), b"hi");
    engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    let destination = dir.path().join("docs/a.txt");
    tokio::fs::write(&destination, b"local edit").await.unwrap();

    gateway.push_page(page(
        vec![RemoteChange::Upsert(file(
            "a",
            Some("docs"),
            "a.txt",
            "c2",
            3,
        ))],
        "2",
    ));
    gateway.set_content(item_id("a"), b"new");
    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(report.downloaded, 1);
    assert_eq!(report.backed_up, 1);
    assert_eq!(tokio::fs::read(&destination).await.unwrap(), b"new");

    let mut backups = Vec::new();
    let mut entries = tokio::fs::read_dir(dir.path().join("docs")).await.unwrap();
    while let Some(entry) = entries.next_entry().await.unwrap() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with("a.txt.pre-sync-") {
            backups.push(entry.path());
        }
    }
    assert_eq!(backups.len(), 1);
    assert_eq!(tokio::fs::read(&backups[0]).await.unwrap(), b"local edit");
}

#[tokio::test]
async fn a_410_clears_the_cursor_and_rescans_once() {
    let (engine, gateway, store, dir) = harness();
    let old = DeltaToken::new("old-cursor").unwrap();
    let local = std::fs::canonicalize(dir.path()).unwrap();
    store
        .ensure_identity(&account(), &item_id("root"), &local)
        .await
        .unwrap();
    store.save_cursor(&old).await.unwrap();

    gateway.push_error(AppError::ResyncRequired);
    gateway.push_page(page(Vec::new(), "new"));

    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    assert!(report.resynced);
    assert_eq!(
        gateway.calls(),
        vec![Some("old-cursor".to_string()), None],
        "a 410 must clear the cursor and restart from scratch"
    );
    assert_eq!(
        store.load_cursor().await.unwrap().unwrap().as_str(),
        "https://graph.example/delta?new"
    );
}

#[tokio::test]
async fn a_410_resync_tombstones_rows_missing_from_the_rescan() {
    let (engine, gateway, store, dir) = harness();
    gateway.push_page(tree_page());
    gateway.set_content(item_id("a"), b"hi");
    engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    // The rescan no longer contains `a`; a new item now occupies its old path.
    gateway.push_error(AppError::ResyncRequired);
    gateway.push_page(page(
        vec![
            RemoteChange::Upsert(folder("root", None, "root")),
            RemoteChange::Upsert(folder("docs", Some("root"), "docs")),
            RemoteChange::Upsert(file("a2", Some("docs"), "a.txt", "c1", 3)),
        ],
        "2",
    ));
    gateway.set_content(item_id("a2"), b"new");

    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    assert!(report.resynced);
    assert_eq!(
        report.faults, 0,
        "the stale row must not duplicate the path"
    );
    assert_eq!(report.downloaded, 1);
    let items = store.load_items().await.unwrap();
    assert!(
        items
            .iter()
            .find(|item| item.id == item_id("a"))
            .unwrap()
            .deleted
    );
    assert!(
        !items
            .iter()
            .find(|item| item.id == item_id("a2"))
            .unwrap()
            .deleted
    );
    assert_eq!(
        tokio::fs::read(dir.path().join("docs/a.txt"))
            .await
            .unwrap(),
        b"new"
    );
}

#[tokio::test]
async fn an_interrupted_rescan_restarts_and_still_reconciles() {
    let (engine, gateway, store, dir) = harness();
    gateway.push_page(tree_page());
    gateway.set_content(item_id("a"), b"hi");
    engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    gateway.push_error(AppError::ResyncRequired);
    gateway.push_page(DeltaPage::new(
        vec![
            RemoteChange::Upsert(folder("root", None, "root")),
            RemoteChange::Upsert(folder("docs", Some("root"), "docs")),
        ],
        Some(PageToken::new("https://graph.example/delta?next").unwrap()),
        None,
    ));
    gateway.push_error(AppError::Network("offline".to_string()));
    let error = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap_err();
    assert!(matches!(error, AppError::Network(_)), "{error}");
    assert!(store.resync_pending().await.unwrap());

    gateway.push_page(page(
        vec![
            RemoteChange::Upsert(folder("root", None, "root")),
            RemoteChange::Upsert(folder("docs", Some("root"), "docs")),
            RemoteChange::Upsert(file("a2", Some("docs"), "a.txt", "c1", 3)),
        ],
        "2",
    ));
    gateway.set_content(item_id("a2"), b"new");
    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(
        gateway.calls().last(),
        Some(&None),
        "an interrupted rescan must restart from a cleared cursor"
    );
    assert_eq!(report.faults, 0);
    assert_eq!(report.tombstoned, 1);
    let items = store.load_items().await.unwrap();
    assert!(
        items
            .iter()
            .find(|item| item.id == item_id("a"))
            .unwrap()
            .deleted
    );
    assert!(
        !items
            .iter()
            .find(|item| item.id == item_id("a2"))
            .unwrap()
            .deleted
    );
}

#[tokio::test]
async fn a_page_without_next_or_delta_links_is_a_protocol_error_and_keeps_the_cursor() {
    let (engine, gateway, store, dir) = harness();
    let old = DeltaToken::new("old-cursor").unwrap();
    let local = std::fs::canonicalize(dir.path()).unwrap();
    store
        .ensure_identity(&account(), &item_id("root"), &local)
        .await
        .unwrap();
    store.save_cursor(&old).await.unwrap();
    gateway.push_page(DeltaPage::new(Vec::new(), None, None));

    let error = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap_err();

    assert!(matches!(error, AppError::Protocol(_)));
    assert_eq!(
        store.load_cursor().await.unwrap().unwrap().as_str(),
        "old-cursor"
    );
}

#[tokio::test]
async fn a_failed_download_marks_the_item_and_continues_with_the_rest() {
    let (engine, gateway, store, dir) = harness();
    gateway.push_page(page(
        vec![
            RemoteChange::Upsert(folder("root", None, "root")),
            RemoteChange::Upsert(file("a", Some("root"), "a.txt", "c1", 2)),
            RemoteChange::Upsert(file("b", Some("root"), "b.txt", "c1", 3)),
        ],
        "1",
    ));
    gateway.set_content(item_id("a"), b"aa");
    gateway.set_content(item_id("b"), b"bbb");
    gateway.fail_item(item_id("a"));

    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(report.downloaded, 1);
    assert_eq!(report.failed, 1);
    assert_eq!(
        tokio::fs::read(dir.path().join("b.txt")).await.unwrap(),
        b"bbb"
    );
    let items = store.load_items().await.unwrap();
    let failed = items.iter().find(|item| item.id == item_id("a")).unwrap();
    assert!(failed.last_error.is_some());
    assert!(failed.downloaded_revision.is_none());
    assert!(store.load_cursor().await.unwrap().is_some());
}

#[tokio::test]
async fn a_failed_page_does_not_advance_the_cursor() {
    let (engine, gateway, store, dir) = harness();
    let old = DeltaToken::new("old-cursor").unwrap();
    let local = std::fs::canonicalize(dir.path()).unwrap();
    store
        .ensure_identity(&account(), &item_id("root"), &local)
        .await
        .unwrap();
    store.save_cursor(&old).await.unwrap();
    store.fail_next_apply();
    gateway.push_page(page(Vec::new(), "new"));

    let error = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap_err();

    assert!(matches!(error, AppError::Io(_)));
    assert_eq!(
        store.load_cursor().await.unwrap().unwrap().as_str(),
        "old-cursor"
    );
}

#[tokio::test]
async fn the_engine_writes_nothing_when_the_local_root_cannot_be_created() {
    let (engine, gateway, _store, dir) = harness();
    gateway.push_page(page(Vec::new(), "1"));
    let file = dir.path().join("not-a-directory");
    tokio::fs::write(&file, b"x").await.unwrap();

    let error = engine
        .run_once(&account(), &item_id("root"), &file)
        .await
        .unwrap_err();

    assert!(matches!(error, AppError::Io(_)));
}

#[tokio::test]
async fn a_short_download_is_not_committed() {
    let (engine, gateway, store, dir) = harness();
    gateway.push_page(page(
        vec![
            RemoteChange::Upsert(folder("root", None, "root")),
            RemoteChange::Upsert(file("a", Some("root"), "a.txt", "c1", 5)),
        ],
        "1",
    ));
    gateway.set_content(item_id("a"), b"xx");

    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(report.downloaded, 0);
    assert_eq!(report.failed, 1);
    assert!(!dir.path().join("a.txt").exists());
    let items = store.load_items().await.unwrap();
    let failed = items.iter().find(|item| item.id == item_id("a")).unwrap();
    assert!(failed.downloaded_revision.is_none());
    assert!(failed.last_error.as_deref().unwrap().contains("bytes"));
}

#[tokio::test]
async fn a_failed_download_does_not_move_a_local_edit_aside() {
    let (engine, gateway, _store, dir) = harness();
    gateway.push_page(tree_page());
    gateway.set_content(item_id("a"), b"hi");
    engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    let destination = dir.path().join("docs/a.txt");
    tokio::fs::write(&destination, b"local edit").await.unwrap();
    gateway.push_page(page(
        vec![RemoteChange::Upsert(file(
            "a",
            Some("docs"),
            "a.txt",
            "c2",
            2,
        ))],
        "2",
    ));
    gateway.set_content(item_id("a"), b"v2");
    gateway.fail_item(item_id("a"));

    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(report.failed, 1);
    assert_eq!(
        tokio::fs::read(&destination).await.unwrap(),
        b"local edit",
        "a failed network transfer must leave the local file at its path"
    );
    let mut entries = tokio::fs::read_dir(dir.path().join("docs")).await.unwrap();
    while let Some(entry) = entries.next_entry().await.unwrap() {
        assert!(
            !entry
                .file_name()
                .to_string_lossy()
                .starts_with("a.txt.pre-sync-"),
            "no backup should be created before the bytes are committed"
        );
    }
}

#[tokio::test]
async fn a_folder_rename_copies_children_to_the_new_path() {
    let (engine, gateway, _store, dir) = harness();
    gateway.push_page(tree_page());
    gateway.set_content(item_id("a"), b"hi");
    engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    gateway.push_page(page(
        vec![RemoteChange::Upsert(folder(
            "docs",
            Some("root"),
            "documents",
        ))],
        "2",
    ));
    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(report.downloaded, 1);
    assert_eq!(
        tokio::fs::read(dir.path().join("documents/a.txt"))
            .await
            .unwrap(),
        b"hi"
    );
    assert!(
        dir.path().join("docs/a.txt").exists(),
        "S0 leaves the old copy in place; it never deletes local data"
    );
}

struct BlockingGateway {
    started: Notify,
    release: Notify,
}

#[async_trait]
impl SyncGateway for BlockingGateway {
    async fn delta(
        &self,
        _cursor: Option<&DeltaToken>,
        _cancel: &CancelToken,
    ) -> AppResult<DeltaPage> {
        self.started.notify_one();
        self.release.notified().await;
        Ok(page(Vec::new(), "1"))
    }

    async fn download_item(
        &self,
        _item_id: &ItemId,
        _sink: &mut dyn DownloadSink,
        _cancel: &CancelToken,
    ) -> AppResult<u64> {
        Ok(0)
    }
}

#[tokio::test]
async fn overlapping_runs_return_busy_instead_of_racing() {
    let gateway = Arc::new(BlockingGateway {
        started: Notify::new(),
        release: Notify::new(),
    });
    let store = Arc::new(MemoryStore::default());
    let local = Arc::new(FakeLocal::default());
    let clock = Arc::new(FixedClock(SystemTime::UNIX_EPOCH.into()));
    let engine = Arc::new(SyncEngine::new(gateway.clone(), store, local, clock));
    let dir = tempfile::tempdir().unwrap();
    let first_dir = dir.path().to_path_buf();
    let root = item_id("root");
    let first_root = root.clone();
    let first_engine = engine.clone();
    let first = tokio::spawn(async move {
        first_engine
            .run_once(&account(), &first_root, &first_dir)
            .await
    });

    gateway.started.notified().await;
    let second = engine.run_once(&account(), &root, dir.path()).await;
    assert!(matches!(second, Err(AppError::Busy { .. })), "{second:?}");

    gateway.release.notify_one();
    assert!(first.await.unwrap().is_ok());
}

#[tokio::test]
async fn steps_beyond_the_run_budget_are_reported_as_deferred() {
    let (engine, gateway, _store, _local, dir) = harness_with_options(1);
    gateway.push_page(tree_page());
    gateway.set_content(item_id("a"), b"hi");

    let first = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();
    assert_eq!(first.dirs_created, 1);
    assert_eq!(first.downloaded, 0);
    assert_eq!(first.deferred, 1);

    gateway.push_page(page(Vec::new(), "2"));
    let second = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();
    assert_eq!(second.downloaded, 1);
    assert_eq!(second.deferred, 0);
}

#[tokio::test]
async fn repairs_share_the_run_step_budget() {
    let (engine, gateway, _store, _local, dir) = harness_with_options(1);
    gateway.push_page(page(
        vec![
            RemoteChange::Upsert(folder("root", None, "root")),
            RemoteChange::Upsert(file("a", Some("root"), "a.txt", "c1", 2)),
            RemoteChange::Upsert(file("b", Some("root"), "b.txt", "c1", 2)),
        ],
        "1",
    ));
    gateway.set_content(item_id("a"), b"aa");
    gateway.set_content(item_id("b"), b"bb");
    let first = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();
    assert_eq!(first.downloaded, 1);
    assert_eq!(first.deferred, 1);

    gateway.push_page(page(Vec::new(), "2"));
    let second = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();
    assert_eq!(second.downloaded, 1);
    assert_eq!(second.deferred, 0);

    // Remove a locally and add c remotely: the planned download consumes the
    // single step and the repair of a is deferred to the next run.
    tokio::fs::remove_file(dir.path().join("a.txt"))
        .await
        .unwrap();
    gateway.push_page(page(
        vec![RemoteChange::Upsert(file(
            "c",
            Some("root"),
            "c.txt",
            "c1",
            2,
        ))],
        "3",
    ));
    gateway.set_content(item_id("c"), b"cc");
    let third = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();
    assert_eq!(third.downloaded, 1);
    assert_eq!(third.deferred, 1);
    assert!(!dir.path().join("a.txt").exists());

    gateway.push_page(page(Vec::new(), "4"));
    let fourth = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();
    assert_eq!(fourth.downloaded, 1);
    assert_eq!(fourth.deferred, 0);
    assert_eq!(
        tokio::fs::read(dir.path().join("a.txt")).await.unwrap(),
        b"aa"
    );
}

#[tokio::test]
async fn a_per_item_metadata_failure_does_not_abort_the_run() {
    let (engine, gateway, store, local, dir) = harness_with_local();
    *local.fail_metadata_for.lock().unwrap() = Some("a.txt".to_string());
    gateway.push_page(page(
        vec![
            RemoteChange::Upsert(folder("root", None, "root")),
            RemoteChange::Upsert(file("a", Some("root"), "a.txt", "c1", 2)),
            RemoteChange::Upsert(file("b", Some("root"), "b.txt", "c1", 2)),
        ],
        "1",
    ));
    gateway.set_content(item_id("a"), b"aa");
    gateway.set_content(item_id("b"), b"bb");

    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(report.failed, 1);
    assert_eq!(report.downloaded, 1);
    assert!(!dir.path().join("a.txt").exists());
    assert_eq!(
        tokio::fs::read(dir.path().join("b.txt")).await.unwrap(),
        b"bb"
    );
    let items = store.load_items().await.unwrap();
    let a = items.iter().find(|item| item.id == item_id("a")).unwrap();
    assert!(
        a.last_error
            .as_deref()
            .unwrap()
            .contains("metadata failure")
    );
}

#[tokio::test]
async fn a_per_item_metadata_failure_in_the_repair_pass_does_not_abort() {
    let (engine, gateway, store, local, dir) = harness_with_local();
    gateway.push_page(page(
        vec![
            RemoteChange::Upsert(folder("root", None, "root")),
            RemoteChange::Upsert(file("a", Some("root"), "a.txt", "c1", 2)),
            RemoteChange::Upsert(file("b", Some("root"), "b.txt", "c1", 2)),
        ],
        "1",
    ));
    gateway.set_content(item_id("a"), b"aa");
    gateway.set_content(item_id("b"), b"bb");
    engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    *local.fail_metadata_for.lock().unwrap() = Some("a.txt".to_string());
    gateway.push_page(page(Vec::new(), "2"));
    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(report.failed, 1);
    let items = store.load_items().await.unwrap();
    let a = items.iter().find(|item| item.id == item_id("a")).unwrap();
    assert!(
        a.last_error
            .as_deref()
            .unwrap()
            .contains("metadata failure")
    );
}

#[tokio::test]
async fn a_locally_deleted_file_is_restored_from_the_remote_copy() {
    let (engine, gateway, _store, dir) = harness();
    gateway.push_page(tree_page());
    gateway.set_content(item_id("a"), b"hi");
    engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    tokio::fs::remove_file(dir.path().join("docs/a.txt"))
        .await
        .unwrap();
    gateway.push_page(page(Vec::new(), "2"));
    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(report.downloaded, 1);
    assert_eq!(
        tokio::fs::read(dir.path().join("docs/a.txt"))
            .await
            .unwrap(),
        b"hi"
    );
}

#[tokio::test]
async fn a_locally_deleted_folder_is_recreated() {
    let (engine, gateway, _store, dir) = harness();
    gateway.push_page(page(
        vec![
            RemoteChange::Upsert(folder("root", None, "root")),
            RemoteChange::Upsert(folder("docs", Some("root"), "docs")),
        ],
        "1",
    ));
    engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    tokio::fs::remove_dir(dir.path().join("docs"))
        .await
        .unwrap();
    gateway.push_page(page(Vec::new(), "2"));
    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(report.dirs_created, 1);
    assert!(dir.path().join("docs").is_dir());
}

#[tokio::test]
async fn a_restored_item_is_downloaded_again_without_losing_the_local_copy() {
    let (engine, gateway, _store, dir) = harness();
    gateway.push_page(tree_page());
    gateway.set_content(item_id("a"), b"hi");
    engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    gateway.push_page(page(vec![RemoteChange::Delete { id: item_id("a") }], "2"));
    engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    gateway.push_page(page(
        vec![RemoteChange::Upsert(file(
            "a",
            Some("docs"),
            "a.txt",
            "c1",
            2,
        ))],
        "3",
    ));
    gateway.set_content(item_id("a"), b"hi");
    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(report.downloaded, 1);
    assert_eq!(report.backed_up, 1);
    assert_eq!(
        tokio::fs::read(dir.path().join("docs/a.txt"))
            .await
            .unwrap(),
        b"hi"
    );
}

#[tokio::test]
async fn a_same_size_same_second_local_edit_is_still_backed_up() {
    use std::fs::FileTimes;

    let (engine, gateway, _store, dir) = harness();
    gateway.push_page(tree_page());
    gateway.set_content(item_id("a"), b"hi");
    engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    let destination = dir.path().join("docs/a.txt");
    tokio::fs::write(&destination, b"HI").await.unwrap();
    let handle = std::fs::OpenOptions::new()
        .write(true)
        .open(&destination)
        .unwrap();
    handle
        .set_times(FileTimes::new().set_modified(UNIX_EPOCH + Duration::new(0, 1)))
        .unwrap();
    drop(handle);

    gateway.push_page(page(
        vec![RemoteChange::Upsert(file(
            "a",
            Some("docs"),
            "a.txt",
            "c2",
            2,
        ))],
        "2",
    ));
    gateway.set_content(item_id("a"), b"v2");
    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(report.backed_up, 1);
    assert_eq!(tokio::fs::read(&destination).await.unwrap(), b"v2");
    let mut entries = tokio::fs::read_dir(dir.path().join("docs")).await.unwrap();
    while let Some(entry) = entries.next_entry().await.unwrap() {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with("a.txt.pre-sync-")
        {
            assert_eq!(tokio::fs::read(entry.path()).await.unwrap(), b"HI");
            return;
        }
    }
    panic!("the local edit was not backed up");
}

#[tokio::test]
async fn a_404_is_retryable_and_keeps_the_local_file() {
    let (engine, gateway, store, dir) = harness();
    gateway.push_page(tree_page());
    gateway.set_content(item_id("a"), b"hi");
    engine
        .run_once(&account(), &item_id("root"), dir.path())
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
        "2",
    ));
    gateway.fail_not_found(item_id("a"));
    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(report.failed, 1);
    assert_eq!(
        tokio::fs::read(dir.path().join("docs/a.txt"))
            .await
            .unwrap(),
        b"hi"
    );
    let items = store.load_items().await.unwrap();
    assert!(
        !items
            .iter()
            .find(|item| item.id == item_id("a"))
            .unwrap()
            .deleted
    );
}

#[tokio::test]
async fn a_repeated_delta_cursor_is_a_protocol_error() {
    let (engine, gateway, _store, dir) = harness();
    let looping = || DeltaPage::new(Vec::new(), Some(PageToken::new("loop").unwrap()), None);
    gateway.push_page(looping());
    gateway.push_page(looping());

    let error = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap_err();

    assert!(matches!(error, AppError::Protocol(_)), "{error}");
}

#[tokio::test]
async fn a_gateway_that_lies_about_the_byte_count_is_not_committed() {
    let (engine, gateway, store, dir) = harness();
    gateway.push_page(page(
        vec![
            RemoteChange::Upsert(folder("root", None, "root")),
            RemoteChange::Upsert(file("a", Some("root"), "a.txt", "c1", 2)),
        ],
        "1",
    ));
    gateway.set_content(item_id("a"), b"x");
    gateway.report_size(item_id("a"), 2);

    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(report.downloaded, 0);
    assert_eq!(report.failed, 1);
    assert!(!dir.path().join("a.txt").exists());
    let items = store.load_items().await.unwrap();
    assert!(
        items
            .iter()
            .find(|item| item.id == item_id("a"))
            .unwrap()
            .downloaded_revision
            .is_none()
    );
}

#[tokio::test]
async fn a_failed_commit_restores_the_backed_up_local_file() {
    let (engine, gateway, _store, local, dir) = harness_with_local();
    gateway.push_page(tree_page());
    gateway.set_content(item_id("a"), b"hi");
    engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    let destination = dir.path().join("docs/a.txt");
    tokio::fs::write(&destination, b"local edit").await.unwrap();
    gateway.push_page(page(
        vec![RemoteChange::Upsert(file(
            "a",
            Some("docs"),
            "a.txt",
            "c2",
            2,
        ))],
        "2",
    ));
    gateway.set_content(item_id("a"), b"v2");
    local.fail_finish.store(true, Ordering::SeqCst);

    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(report.failed, 1);
    assert_eq!(tokio::fs::read(&destination).await.unwrap(), b"local edit");
    let mut entries = tokio::fs::read_dir(dir.path().join("docs")).await.unwrap();
    while let Some(entry) = entries.next_entry().await.unwrap() {
        assert!(
            !entry
                .file_name()
                .to_string_lossy()
                .starts_with("a.txt.pre-sync-"),
            "a restored backup must not remain"
        );
    }
}

#[tokio::test]
async fn the_filesystem_root_is_refused() {
    let (engine, gateway, _store, _dir) = harness();
    let error = engine
        .run_once(&account(), &item_id("root"), Path::new("/"))
        .await
        .unwrap_err();
    assert!(matches!(error, AppError::Configuration(_)), "{error}");
    assert!(gateway.calls().is_empty());
}

#[tokio::test]
async fn a_non_empty_root_without_a_marker_is_refused() {
    let (engine, gateway, _store, dir) = harness();
    tokio::fs::write(dir.path().join("user.txt"), b"do not touch")
        .await
        .unwrap();

    let error = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap_err();

    assert!(matches!(error, AppError::Configuration(_)), "{error}");
    assert!(gateway.calls().is_empty());
    assert_eq!(
        tokio::fs::read(dir.path().join("user.txt")).await.unwrap(),
        b"do not touch"
    );
}

#[tokio::test]
async fn a_same_size_same_mtime_local_edit_is_caught_by_the_content_hash() {
    use std::fs::FileTimes;

    let (engine, gateway, _store, dir) = harness();
    gateway.push_page(tree_page());
    gateway.set_content(item_id("a"), b"hi");
    engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    let destination = dir.path().join("docs/a.txt");
    tokio::fs::write(&destination, b"HI").await.unwrap();
    let handle = std::fs::OpenOptions::new()
        .write(true)
        .open(&destination)
        .unwrap();
    handle
        .set_times(FileTimes::new().set_modified(UNIX_EPOCH))
        .unwrap();
    drop(handle);

    gateway.push_page(page(
        vec![RemoteChange::Upsert(file(
            "a",
            Some("docs"),
            "a.txt",
            "c2",
            2,
        ))],
        "2",
    ));
    gateway.set_content(item_id("a"), b"v2");
    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(report.backed_up, 1);
    assert_eq!(tokio::fs::read(&destination).await.unwrap(), b"v2");
    let mut entries = tokio::fs::read_dir(dir.path().join("docs")).await.unwrap();
    while let Some(entry) = entries.next_entry().await.unwrap() {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with("a.txt.pre-sync-")
        {
            assert_eq!(tokio::fs::read(entry.path()).await.unwrap(), b"HI");
            return;
        }
    }
    panic!("the same-size/same-mtime edit was not backed up");
}

#[tokio::test]
async fn a_hash_failure_removes_the_new_copy_instead_of_backing_it_up() {
    let (engine, gateway, _store, local, dir) = harness_with_local();
    local.fail_hash.store(true, Ordering::SeqCst);
    gateway.push_page(tree_page());
    gateway.set_content(item_id("a"), b"hi");

    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();
    assert_eq!(report.failed, 1);
    assert!(!dir.path().join("docs/a.txt").exists());

    local.fail_hash.store(false, Ordering::SeqCst);
    gateway.push_page(page(Vec::new(), "2"));
    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();
    assert_eq!(report.downloaded, 1);
    assert_eq!(report.backed_up, 0);
    assert_eq!(
        tokio::fs::read(dir.path().join("docs/a.txt"))
            .await
            .unwrap(),
        b"hi"
    );
}

#[tokio::test]
async fn a_relative_or_parent_directory_root_is_refused() {
    let (engine, gateway, _store, _dir) = harness();
    for path in [Path::new("relative"), Path::new("../mirror")] {
        let error = engine
            .run_once(&account(), &item_id("root"), path)
            .await
            .unwrap_err();
        assert!(matches!(error, AppError::Configuration(_)), "{error}");
    }
    assert!(gateway.calls().is_empty());
}

#[tokio::test]
async fn repeated_404s_tombstone_without_deleting_the_local_file() {
    let (engine, gateway, store, dir) = harness();
    gateway.push_page(tree_page());
    gateway.set_content(item_id("a"), b"hi");
    engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();
    gateway.fail_not_found(item_id("a"));
    gateway.push_page(page(
        vec![RemoteChange::Upsert(file(
            "a",
            Some("docs"),
            "a.txt",
            "c2",
            2,
        ))],
        "2",
    ));

    let mut reports = Vec::new();
    for attempt in 0..3 {
        if attempt > 0 {
            gateway.push_page(page(Vec::new(), &format!("{}", attempt + 2)));
        }
        reports.push(
            engine
                .run_once(&account(), &item_id("root"), dir.path())
                .await
                .unwrap(),
        );
    }

    assert_eq!(reports[0].failed, 1);
    assert_eq!(reports[1].failed, 1);
    assert_eq!(reports[2].failed, 0);
    assert_eq!(reports[2].tombstoned, 1);
    assert_eq!(
        tokio::fs::read(dir.path().join("docs/a.txt"))
            .await
            .unwrap(),
        b"hi"
    );
    let items = store.load_items().await.unwrap();
    assert!(
        items
            .iter()
            .find(|item| item.id == item_id("a"))
            .unwrap()
            .deleted
    );
}

struct SlowGateway {
    delay: Duration,
}

#[async_trait]
impl SyncGateway for SlowGateway {
    async fn delta(
        &self,
        _cursor: Option<&DeltaToken>,
        _cancel: &CancelToken,
    ) -> AppResult<DeltaPage> {
        tokio::time::sleep(self.delay).await;
        Ok(page(Vec::new(), "1"))
    }

    async fn download_item(
        &self,
        _item_id: &ItemId,
        _sink: &mut dyn DownloadSink,
        _cancel: &CancelToken,
    ) -> AppResult<u64> {
        Ok(0)
    }
}

struct CancelAwareDeltaGateway {
    started: Notify,
    observed_cancel: AtomicBool,
}

#[async_trait]
impl SyncGateway for CancelAwareDeltaGateway {
    async fn delta(
        &self,
        _cursor: Option<&DeltaToken>,
        cancel: &CancelToken,
    ) -> AppResult<DeltaPage> {
        self.started.notify_one();
        cancel.cancelled().await;
        self.observed_cancel.store(true, Ordering::SeqCst);
        Err(AppError::Cancelled)
    }

    async fn download_item(
        &self,
        _item_id: &ItemId,
        _sink: &mut dyn DownloadSink,
        _cancel: &CancelToken,
    ) -> AppResult<u64> {
        Ok(0)
    }
}

#[tokio::test]
async fn cancel_stops_an_in_flight_delta_request_promptly() {
    let gateway = Arc::new(CancelAwareDeltaGateway {
        started: Notify::new(),
        observed_cancel: AtomicBool::new(false),
    });
    let store = Arc::new(MemoryStore::default());
    let local = Arc::new(FakeLocal::default());
    let clock = Arc::new(FixedClock(SystemTime::UNIX_EPOCH.into()));
    let engine = Arc::new(SyncEngine::new(gateway.clone(), store, local, clock));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let run = {
        let engine = engine.clone();
        let root = item_id("root");
        tokio::spawn(async move { engine.run_once(&account(), &root, &path).await })
    };

    gateway.started.notified().await;
    engine.cancel();
    let result = tokio::time::timeout(Duration::from_millis(500), run)
        .await
        .expect("cancel did not stop the in-flight delta request promptly")
        .unwrap();
    assert!(matches!(result, Err(AppError::Cancelled)), "{result:?}");
    assert!(gateway.observed_cancel.load(Ordering::SeqCst));
}

#[tokio::test]
async fn cancel_and_wait_stops_a_run_that_started_before_the_gate_wait() {
    let gateway = Arc::new(SlowGateway {
        delay: Duration::from_millis(50),
    });
    let store = Arc::new(MemoryStore::default());
    let local = Arc::new(FakeLocal::default());
    let clock = Arc::new(FixedClock(SystemTime::UNIX_EPOCH.into()));
    let engine = Arc::new(
        SyncEngine::new(gateway, store, local, clock).with_gate(Arc::new(TestGate::new())),
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let run = {
        let engine = engine.clone();
        let root = item_id("root");
        tokio::spawn(async move { engine.run_once(&account(), &root, &path).await })
    };

    tokio::time::sleep(Duration::from_millis(10)).await;
    engine.cancel_and_wait().await;
    let result = run.await.unwrap();
    assert!(matches!(result, Err(AppError::Cancelled)), "{result:?}");
}

#[tokio::test]
async fn a_hash_failure_restores_the_local_backup() {
    let (engine, gateway, _store, local, dir) = harness_with_local();
    gateway.push_page(tree_page());
    gateway.set_content(item_id("a"), b"hi");
    engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    let destination = dir.path().join("docs/a.txt");
    tokio::fs::write(&destination, b"local edit").await.unwrap();
    gateway.push_page(page(
        vec![RemoteChange::Upsert(file(
            "a",
            Some("docs"),
            "a.txt",
            "c2",
            2,
        ))],
        "2",
    ));
    gateway.set_content(item_id("a"), b"v2");
    local.fail_hash.store(true, Ordering::SeqCst);

    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(report.failed, 1);
    assert_eq!(
        tokio::fs::read(&destination).await.unwrap(),
        b"local edit",
        "the backed-up user file must be restored at its original path"
    );
}

#[tokio::test]
async fn the_home_directory_is_refused() {
    let (engine, gateway, _store, _local, home) = harness_with_local();
    let engine = engine.with_home_dir(home.path());
    let error = engine
        .run_once(&account(), &item_id("root"), home.path())
        .await
        .unwrap_err();
    assert!(matches!(error, AppError::Configuration(_)), "{error}");
    assert!(gateway.calls().is_empty());
    assert!(
        tokio::fs::read_dir(home.path())
            .await
            .unwrap()
            .next_entry()
            .await
            .unwrap()
            .is_none(),
        "the home directory must not be touched"
    );
}

#[tokio::test]
async fn a_file_replacing_a_synced_folder_does_not_abort_the_run() {
    let (engine, gateway, _store, dir) = harness();
    gateway.push_page(tree_page());
    gateway.set_content(item_id("a"), b"hi");
    engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    tokio::fs::remove_dir_all(dir.path().join("docs"))
        .await
        .unwrap();
    tokio::fs::write(dir.path().join("docs"), b"local file")
        .await
        .unwrap();
    gateway.push_page(page(Vec::new(), "2"));
    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    assert!(report.failed >= 1);
    assert_eq!(
        tokio::fs::read(dir.path().join("docs")).await.unwrap(),
        b"local file"
    );
}

struct TestGate {
    lock: Arc<tokio::sync::Mutex<()>>,
}

struct TestRunGuard {
    _guard: tokio::sync::OwnedMutexGuard<()>,
}

impl SyncRunGuard for TestRunGuard {}

#[async_trait]
impl SyncRunGate for TestGate {
    async fn acquire(&self) -> Box<dyn SyncRunGuard> {
        Box::new(TestRunGuard {
            _guard: self.lock.clone().lock_owned().await,
        })
    }

    async fn wait_idle(&self) {
        let _guard = self.lock.lock().await;
    }
}

impl TestGate {
    fn new() -> Self {
        Self {
            lock: Arc::new(tokio::sync::Mutex::new(())),
        }
    }
}

#[tokio::test]
async fn a_run_started_after_cancel_is_not_cancelled() {
    let (engine, gateway, _store, dir) = harness();
    engine.cancel();
    gateway.push_page(tree_page());
    gateway.set_content(item_id("a"), b"hi");

    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(report.downloaded, 1);
}

#[tokio::test]
async fn cancel_while_waiting_for_the_gate_cancels_the_run() {
    let gateway = Arc::new(SlowGateway {
        delay: Duration::from_millis(5),
    });
    let store = Arc::new(MemoryStore::default());
    let local = Arc::new(FakeLocal::default());
    let clock = Arc::new(FixedClock(SystemTime::UNIX_EPOCH.into()));
    let gate = Arc::new(TestGate::new());
    let engine = Arc::new(SyncEngine::new(gateway, store, local, clock).with_gate(gate.clone()));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let held = gate.acquire().await;
    let run = {
        let engine = engine.clone();
        let root = item_id("root");
        tokio::spawn(async move { engine.run_once(&account(), &root, &path).await })
    };
    tokio::time::sleep(Duration::from_millis(10)).await;
    engine.cancel();
    drop(held);
    let result = run.await.unwrap();
    assert!(matches!(result, Err(AppError::Cancelled)), "{result:?}");
}

#[tokio::test]
async fn a_sign_out_barrier_rejects_new_runs_until_it_drops() {
    let gateway = Arc::new(SlowGateway {
        delay: Duration::from_millis(20),
    });
    let store = Arc::new(MemoryStore::default());
    let local = Arc::new(FakeLocal::default());
    let clock = Arc::new(FixedClock(SystemTime::UNIX_EPOCH.into()));
    let engine = Arc::new(
        SyncEngine::new(gateway, store, local, clock).with_gate(Arc::new(TestGate::new())),
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let barrier = engine.begin_sign_out().await;
    let run = {
        let engine = engine.clone();
        let root = item_id("root");
        tokio::spawn(async move { engine.run_once(&account(), &root, &path).await })
    };
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert!(
        !run.is_finished(),
        "a new run must wait behind the sign-out barrier"
    );
    drop(barrier);
    let result = run.await.unwrap();
    assert!(matches!(result, Err(AppError::Cancelled)), "{result:?}");
}

#[tokio::test]
async fn overlapping_sign_out_barriers_stay_closed_until_every_guard_drops() {
    let gateway = Arc::new(SlowGateway {
        delay: Duration::from_millis(20),
    });
    let store = Arc::new(MemoryStore::default());
    let local = Arc::new(FakeLocal::default());
    let clock = Arc::new(FixedClock(SystemTime::UNIX_EPOCH.into()));
    let engine = Arc::new(
        SyncEngine::new(gateway, store, local, clock).with_gate(Arc::new(TestGate::new())),
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();

    let first = engine.begin_sign_out().await;
    let (holding_tx, holding_rx) = tokio::sync::oneshot::channel();
    let second = {
        let engine = engine.clone();
        tokio::spawn(async move {
            let _guard = engine.begin_sign_out().await;
            let _ = holding_tx.send(());
            tokio::time::sleep(Duration::from_millis(50)).await;
        })
    };
    drop(first);
    holding_rx.await.unwrap();

    let run = {
        let engine = engine.clone();
        let root = item_id("root");
        tokio::spawn(async move { engine.run_once(&account(), &root, &path).await })
    };
    let result = run.await.unwrap();
    assert!(
        matches!(result, Err(AppError::Cancelled)),
        "a run started while a second sign-out barrier is active must be rejected: {result:?}"
    );
    second.await.unwrap();
}

#[tokio::test]
async fn dropping_a_waiting_sign_out_future_releases_its_barrier_count() {
    let gateway = Arc::new(SlowGateway {
        delay: Duration::from_millis(5),
    });
    let store = Arc::new(MemoryStore::default());
    let local = Arc::new(FakeLocal::default());
    let clock = Arc::new(FixedClock(SystemTime::UNIX_EPOCH.into()));
    let gate = Arc::new(TestGate::new());
    let engine = Arc::new(SyncEngine::new(gateway, store, local, clock).with_gate(gate.clone()));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();

    let held = gate.acquire().await;
    let timed_out = tokio::time::timeout(Duration::from_millis(10), engine.begin_sign_out()).await;
    assert!(timed_out.is_err(), "the barrier waits for the held gate");
    drop(held);

    let result = engine.run_once(&account(), &item_id("root"), &path).await;
    assert!(
        result.is_ok(),
        "a cancelled begin_sign_out must not leave the engine permanently closed: {result:?}"
    );
}

#[tokio::test]
async fn cancelling_during_the_post_commit_hash_rolls_back_the_download() {
    let gateway = Arc::new(FakeGateway::default());
    let store = Arc::new(MemoryStore::default());
    let local = Arc::new(FakeLocal::default());
    let clock = Arc::new(FixedClock(SystemTime::UNIX_EPOCH.into()));
    let engine = Arc::new(SyncEngine::new(
        gateway.clone(),
        store.clone(),
        local.clone(),
        clock,
    ));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    gateway.push_page(tree_page());
    gateway.set_content(item_id("a"), b"hi");
    local.hash_gate_armed.store(true, Ordering::SeqCst);

    let run = {
        let engine = engine.clone();
        let root = item_id("root");
        let path = path.clone();
        tokio::spawn(async move { engine.run_once(&account(), &root, &path).await })
    };
    local.hash_gate_started.notified().await;
    engine.cancel();
    local.hash_gate_release.notify_one();
    let result = run.await.unwrap();
    assert!(matches!(result, Err(AppError::Cancelled)), "{result:?}");

    let items = store.load_items().await.unwrap();
    let downloaded = items.iter().find(|item| item.id == item_id("a")).unwrap();
    assert!(
        downloaded.downloaded_revision.is_none(),
        "the cancelled run must not mark the download as committed"
    );
    assert!(
        !path.join("docs/a.txt").exists(),
        "the uncommitted destination must be rolled back"
    );
}

#[tokio::test]
async fn an_unrelated_prefixed_sibling_is_not_treated_as_a_crash_backup() {
    let (engine, gateway, _store, dir) = harness();
    gateway.push_page(tree_page());
    gateway.set_content(item_id("a"), b"hi");
    engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    let destination = dir.path().join("docs/a.txt");
    tokio::fs::remove_file(&destination).await.unwrap();
    let unrelated = dir.path().join("docs/a.txt.pre-sync-notes");
    tokio::fs::write(&unrelated, b"user notes").await.unwrap();

    gateway.push_page(page(Vec::new(), "2"));
    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(report.downloaded, 1);
    assert_eq!(tokio::fs::read(&unrelated).await.unwrap(), b"user notes");
    assert_eq!(tokio::fs::read(&destination).await.unwrap(), b"hi");
}

#[tokio::test]
async fn an_existing_backup_collision_uses_the_next_attempt_suffix() {
    let (engine, gateway, _store, dir) = harness();
    gateway.push_page(tree_page());
    gateway.set_content(item_id("a"), b"hi");
    engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    let destination = dir.path().join("docs/a.txt");
    tokio::fs::write(&destination, b"local edit").await.unwrap();
    let existing = dir.path().join("docs/a.txt.pre-sync-19700101000000");
    tokio::fs::write(&existing, b"older backup").await.unwrap();

    gateway.push_page(page(
        vec![RemoteChange::Upsert(file(
            "a",
            Some("docs"),
            "a.txt",
            "c2",
            2,
        ))],
        "2",
    ));
    gateway.set_content(item_id("a"), b"v2");
    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(report.downloaded, 1);
    assert_eq!(report.backed_up, 1);
    assert_eq!(tokio::fs::read(&existing).await.unwrap(), b"older backup");
    assert_eq!(
        tokio::fs::read(dir.path().join("docs/a.txt.pre-sync-19700101000000-2"))
            .await
            .unwrap(),
        b"local edit"
    );
    assert_eq!(tokio::fs::read(&destination).await.unwrap(), b"v2");
}

#[tokio::test]
async fn crash_recovery_picks_the_numeric_latest_attempt() {
    let (engine, gateway, _store, dir) = harness();
    gateway.push_page(tree_page());
    gateway.set_content(item_id("a"), b"hi");
    engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    let destination = dir.path().join("docs/a.txt");
    tokio::fs::remove_file(&destination).await.unwrap();
    let older = dir.path().join("docs/a.txt.pre-sync-19700101000000-9");
    let newer = dir.path().join("docs/a.txt.pre-sync-19700101000000-10");
    tokio::fs::write(&older, b"older").await.unwrap();
    tokio::fs::write(&newer, b"newer").await.unwrap();

    gateway.push_page(page(
        vec![RemoteChange::Upsert(file(
            "a",
            Some("docs"),
            "a.txt",
            "c2",
            2,
        ))],
        "2",
    ));
    gateway.set_content(item_id("a"), b"v2");
    gateway.fail_item(item_id("a"));
    engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(tokio::fs::read(&destination).await.unwrap(), b"newer");
    assert_eq!(tokio::fs::read(&older).await.unwrap(), b"older");
}

#[tokio::test]
async fn a_backup_from_a_crash_is_restored_before_a_retry() {
    let (engine, gateway, _store, dir) = harness();
    gateway.push_page(tree_page());
    gateway.set_content(item_id("a"), b"hi");
    engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    let destination = dir.path().join("docs/a.txt");
    tokio::fs::write(&destination, b"local edit").await.unwrap();
    let backup = dir.path().join("docs/a.txt.pre-sync-19700101000000");
    tokio::fs::rename(&destination, &backup).await.unwrap();

    gateway.push_page(page(
        vec![RemoteChange::Upsert(file(
            "a",
            Some("docs"),
            "a.txt",
            "c2",
            2,
        ))],
        "2",
    ));
    gateway.fail_item(item_id("a"));
    let report = engine
        .run_once(&account(), &item_id("root"), dir.path())
        .await
        .unwrap();

    assert_eq!(report.failed, 1);
    assert_eq!(
        tokio::fs::read(&destination).await.unwrap(),
        b"local edit",
        "the backup must be restored at the original path even if the retry fails"
    );
    assert!(!backup.exists());
}
