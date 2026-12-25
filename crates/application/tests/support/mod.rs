#![allow(dead_code)]

//! In-memory fakes for application use-case tests.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, TimeZone, Utc};
use rundrive_application::{
    AccountStore, AppDependencies, AppEvent, AppResult, AppServices, AuthGateway, CancelToken,
    ChunkOutcome, Clock, DownloadSink, EventSink, GraphGateway, ListChildrenRequest,
    LocalFileStore, SecretStore, TaskFuture, TaskSpawner, Timer, UploadProgress, UploadSession,
    UploadSource,
};
use rundrive_domain::{
    Account, AccountId, AppError, Drive, DriveItem, DriveQuota, FolderPage, ItemId, ItemName,
    PageToken, RefreshToken, TransferId, TransferState,
};

pub fn test_time() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 13, 12, 0, 0).unwrap()
}

pub fn test_account() -> Account {
    Account::new(
        AccountId::new("account-1").unwrap(),
        "Ada Lovelace".to_string(),
    )
    .unwrap()
}

pub fn test_drive() -> Drive {
    Drive::new(
        ItemId::new("root-1").unwrap(),
        Some(DriveQuota::new(1000, 750)),
    )
}

pub fn test_item(name: &str, size: u64) -> DriveItem {
    DriveItem::file(
        ItemId::new("item-1").unwrap(),
        ItemName::new(name).unwrap(),
        size,
        test_time(),
    )
}

pub fn test_folder(name: &str) -> DriveItem {
    DriveItem::folder(
        ItemId::new("folder-1").unwrap(),
        ItemName::new(name).unwrap(),
        test_time(),
    )
}

pub struct FakeAuth {
    sign_in: Mutex<Option<AppResult<()>>>,
    current: Mutex<Option<RefreshToken>>,
    persisted: Mutex<Option<(AccountId, RefreshToken)>>,
    restore: Mutex<AppResult<()>>,
    session_epoch: AtomicU64,
    accounts: Mutex<Option<Arc<FakeAccounts>>>,
    pub restored_tokens: Mutex<Vec<RefreshToken>>,
    pub sign_out_called: AtomicBool,
}

impl Default for FakeAuth {
    fn default() -> Self {
        Self {
            sign_in: Mutex::new(None),
            current: Mutex::new(None),
            persisted: Mutex::new(None),
            restore: Mutex::new(Err(AppError::AuthRequired)),
            session_epoch: AtomicU64::new(0),
            accounts: Mutex::new(None),
            restored_tokens: Mutex::new(Vec::new()),
            sign_out_called: AtomicBool::new(false),
        }
    }
}

impl FakeAuth {
    pub fn with_sign_in(self, result: AppResult<()>, current: RefreshToken) -> Self {
        *self.sign_in.lock().unwrap() = Some(result);
        *self.current.lock().unwrap() = Some(current);
        self
    }

    pub fn with_accounts(self, accounts: Arc<FakeAccounts>) -> Self {
        *self.accounts.lock().unwrap() = Some(accounts);
        self
    }

    /// Simulates a rotation performed while `/me` ran.
    pub fn with_current_token(self, token: RefreshToken) -> Self {
        *self.current.lock().unwrap() = Some(token);
        self
    }

    pub fn with_restore(self, result: AppResult<()>) -> Self {
        *self.restore.lock().unwrap() = result;
        self
    }

    pub fn persisted_token(&self, account_id: &AccountId) -> Option<RefreshToken> {
        self.persisted
            .lock()
            .unwrap()
            .as_ref()
            .filter(|(persisted_for, _)| persisted_for == account_id)
            .map(|(_, token)| token.clone())
    }
}

#[async_trait]
impl AuthGateway for FakeAuth {
    async fn sign_in(&self) -> AppResult<u64> {
        self.sign_in
            .lock()
            .unwrap()
            .take()
            .unwrap_or_else(|| Err(AppError::Other("no fake sign-in configured".to_string())))?;
        Ok(self.session_epoch.fetch_add(1, Ordering::SeqCst) + 1)
    }

    fn session_epoch(&self) -> u64 {
        self.session_epoch.load(Ordering::SeqCst)
    }

    async fn restore(&self, refresh_token: &RefreshToken) -> AppResult<()> {
        self.restored_tokens
            .lock()
            .unwrap()
            .push(refresh_token.clone());
        self.restore.lock().unwrap().clone()
    }

    async fn complete_sign_in(&self, account: &Account, expected_epoch: u64) -> AppResult<()> {
        if self.session_epoch() != expected_epoch {
            return Err(AppError::AuthRequired);
        }
        let token = self
            .current
            .lock()
            .unwrap()
            .clone()
            .ok_or(AppError::AuthRequired)?;
        let accounts = self.accounts.lock().unwrap().clone();
        if let Some(accounts) = accounts {
            accounts.save(account).await?;
        }
        *self.persisted.lock().unwrap() = Some((account.id().clone(), token));
        Ok(())
    }

    async fn sign_out(&self) -> AppResult<()> {
        self.sign_out_called.store(true, Ordering::SeqCst);
        self.session_epoch.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[derive(Default)]
pub struct FakeSecrets {
    tokens: Mutex<HashMap<AccountId, RefreshToken>>,
    pub clear_error: Mutex<Option<AppError>>,
}

impl FakeSecrets {
    pub fn with_token(self, account: &AccountId, token: RefreshToken) -> Self {
        self.tokens.lock().unwrap().insert(account.clone(), token);
        self
    }

    pub fn token(&self, account: &AccountId) -> Option<RefreshToken> {
        self.tokens.lock().unwrap().get(account).cloned()
    }
}

#[async_trait]
impl SecretStore for FakeSecrets {
    async fn save_refresh_token(
        &self,
        account_id: &AccountId,
        token: &RefreshToken,
    ) -> AppResult<()> {
        self.tokens
            .lock()
            .unwrap()
            .insert(account_id.clone(), token.clone());
        Ok(())
    }

    async fn load_refresh_token(&self, account_id: &AccountId) -> AppResult<Option<RefreshToken>> {
        Ok(self.tokens.lock().unwrap().get(account_id).cloned())
    }

    async fn clear_refresh_tokens(&self) -> AppResult<()> {
        self.tokens.lock().unwrap().clear();
        if let Some(err) = self.clear_error.lock().unwrap().clone() {
            return Err(err);
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct FakeAccounts {
    account: Mutex<Option<Account>>,
    load_error: Mutex<Option<AppError>>,
}

impl FakeAccounts {
    pub fn with_account(self, account: Account) -> Self {
        *self.account.lock().unwrap() = Some(account);
        self
    }

    pub fn with_load_error(self, error: AppError) -> Self {
        *self.load_error.lock().unwrap() = Some(error);
        self
    }

    pub fn get(&self) -> Option<Account> {
        self.account.lock().unwrap().clone()
    }
}

#[async_trait]
impl AccountStore for FakeAccounts {
    async fn load(&self) -> AppResult<Option<Account>> {
        if let Some(error) = self.load_error.lock().unwrap().clone() {
            return Err(error);
        }
        Ok(self.get())
    }

    async fn save(&self, account: &Account) -> AppResult<()> {
        *self.account.lock().unwrap() = Some(account.clone());
        Ok(())
    }

    async fn clear(&self) -> AppResult<()> {
        *self.account.lock().unwrap() = None;
        Ok(())
    }
}

#[derive(Default)]
pub struct FakeEvents {
    events: Mutex<Vec<AppEvent>>,
    notify: tokio::sync::Notify,
}

impl FakeEvents {
    pub fn events(&self) -> Vec<AppEvent> {
        self.events.lock().unwrap().clone()
    }

    pub async fn wait_for_transfer_state(
        &self,
        id: &TransferId,
        state: TransferState,
    ) -> Vec<AppEvent> {
        loop {
            let events = self.events();
            if transfer_states(&events, id).contains(&state) {
                return events;
            }
            self.notify.notified().await;
        }
    }

    pub async fn wait_for_transfer_progress(&self, id: &TransferId) -> Vec<AppEvent> {
        loop {
            let events = self.events();
            if events.iter().any(|event| {
                matches!(
                    event,
                    AppEvent::TransferUpdated { transfer }
                        if transfer.id() == id && transfer.bytes_done() > 0
                )
            }) {
                return events;
            }
            self.notify.notified().await;
        }
    }
}

pub fn transfer_states(events: &[AppEvent], id: &TransferId) -> Vec<TransferState> {
    events
        .iter()
        .filter_map(|event| match event {
            AppEvent::TransferUpdated { transfer } if transfer.id() == id => Some(transfer.state()),
            _ => None,
        })
        .collect()
}

impl EventSink for FakeEvents {
    fn emit(&self, event: AppEvent) {
        self.events.lock().unwrap().push(event);
        self.notify.notify_one();
    }
}

pub struct FakeClock {
    pub now: DateTime<Utc>,
}

impl Default for FakeClock {
    fn default() -> Self {
        Self { now: test_time() }
    }
}

impl Clock for FakeClock {
    fn now(&self) -> DateTime<Utc> {
        self.now
    }
}

/// Clock that tests can advance explicitly for rate-limit pauses.
pub struct ManualClock {
    now: Mutex<DateTime<Utc>>,
}

impl Default for ManualClock {
    fn default() -> Self {
        Self {
            now: Mutex::new(test_time()),
        }
    }
}

impl ManualClock {
    pub fn advance_seconds(&self, seconds: i64) {
        let mut now = self.now.lock().unwrap();
        *now += chrono::Duration::seconds(seconds);
    }
}

impl Clock for ManualClock {
    fn now(&self) -> DateTime<Utc> {
        *self.now.lock().unwrap()
    }
}

/// Spawner backed by the current Tokio test runtime.
#[derive(Default)]
pub struct TokioSpawner;

impl TaskSpawner for TokioSpawner {
    fn spawn(&self, task: TaskFuture) {
        tokio::spawn(task);
    }
}

/// Timer that only fires when the test explicitly releases it.
#[derive(Default)]
pub struct ManualTimer {
    sleeps: Arc<AtomicUsize>,
    started: Arc<tokio::sync::Notify>,
    wake: Arc<tokio::sync::Notify>,
}

impl ManualTimer {
    pub async fn wait_until_sleeping(&self, count: usize) {
        loop {
            if self.sleeps.load(Ordering::SeqCst) >= count {
                return;
            }
            self.started.notified().await;
        }
    }

    pub fn release(&self) {
        // `notify_one` stores a permit when the sleeper has not registered yet,
        // so a release racing with the start signal cannot be lost.
        self.wake.notify_one();
    }
}

impl Timer for ManualTimer {
    fn sleep(&self, _duration: std::time::Duration) -> TaskFuture {
        let sleeps = self.sleeps.clone();
        let wake = self.wake.clone();
        let started = self.started.clone();
        Box::pin(async move {
            sleeps.fetch_add(1, Ordering::SeqCst);
            started.notify_one();
            wake.notified().await;
        })
    }
}

/// Timer that completes instantly; for retry tests that must not sleep.
#[derive(Default)]
pub struct NoWaitTimer;

impl Timer for NoWaitTimer {
    fn sleep(&self, _duration: std::time::Duration) -> TaskFuture {
        Box::pin(async {})
    }
}

/// Real Tokio timer for AppServices integration tests.
#[derive(Default)]
pub struct TokioTimer;

impl Timer for TokioTimer {
    fn sleep(&self, duration: std::time::Duration) -> TaskFuture {
        Box::pin(tokio::time::sleep(duration))
    }
}

struct ActiveDownloadGuard<'a>(&'a AtomicUsize);

impl Drop for ActiveDownloadGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[derive(Clone, Default)]
pub struct RecordingSink {
    pub bytes: Vec<u8>,
    pub finished: bool,
    pub aborted: bool,
    pub write_error: Option<AppError>,
}

#[derive(Clone, Default)]
pub struct SharedSink(Arc<Mutex<RecordingSink>>);

impl SharedSink {
    pub fn snapshot(&self) -> RecordingSink {
        self.0.lock().unwrap().clone()
    }
}

#[async_trait]
impl DownloadSink for SharedSink {
    async fn write_chunk(&mut self, chunk: &[u8]) -> AppResult<()> {
        let mut sink = self.0.lock().unwrap();
        if let Some(err) = sink.write_error.clone() {
            return Err(err);
        }
        sink.bytes.extend_from_slice(chunk);
        Ok(())
    }

    async fn finish(&mut self) -> AppResult<()> {
        self.0.lock().unwrap().finished = true;
        Ok(())
    }

    async fn finish_new(&mut self) -> AppResult<()> {
        self.finish().await
    }

    async fn abort(&mut self) {
        self.0.lock().unwrap().aborted = true;
    }
}

#[derive(Default)]
pub struct FakeLocalFiles {
    files: Mutex<HashMap<PathBuf, Vec<u8>>>,
    pub sink: SharedSink,
    pub opened: Mutex<Vec<PathBuf>>,
    pub sinks_created: Mutex<Vec<PathBuf>>,
    pub sink_transfer_ids: Mutex<Vec<TransferId>>,
    pub source_seeks: Arc<Mutex<Vec<u64>>>,
}

impl FakeLocalFiles {
    pub fn with_source(self, path: impl Into<PathBuf>, data: Vec<u8>) -> Self {
        self.files.lock().unwrap().insert(path.into(), data);
        self
    }
}

struct VecSource {
    data: Vec<u8>,
    pos: usize,
    seeks: Arc<Mutex<Vec<u64>>>,
}

#[async_trait]
impl UploadSource for VecSource {
    fn len(&self) -> u64 {
        self.data.len() as u64
    }

    async fn seek_to(&mut self, position: u64) -> AppResult<()> {
        if position > self.data.len() as u64 {
            return Err(AppError::Io(format!(
                "fake source cannot seek past {}",
                self.data.len()
            )));
        }
        self.seeks.lock().unwrap().push(position);
        self.pos = position as usize;
        Ok(())
    }

    async fn read_chunk(&mut self, max: usize) -> AppResult<Vec<u8>> {
        let end = (self.pos + max).min(self.data.len());
        let chunk = self.data[self.pos..end].to_vec();
        self.pos = end;
        Ok(chunk)
    }
}

#[async_trait]
impl LocalFileStore for FakeLocalFiles {
    async fn open_source(&self, path: &std::path::Path) -> AppResult<Box<dyn UploadSource>> {
        self.opened.lock().unwrap().push(path.to_path_buf());
        let data = self
            .files
            .lock()
            .unwrap()
            .get(path)
            .cloned()
            .ok_or_else(|| AppError::NotFound(format!("fake source {}", path.display())))?;
        Ok(Box::new(VecSource {
            data,
            pos: 0,
            seeks: self.source_seeks.clone(),
        }))
    }

    async fn create_sink(
        &self,
        path: &std::path::Path,
        transfer_id: &TransferId,
    ) -> AppResult<Box<dyn DownloadSink>> {
        self.sinks_created.lock().unwrap().push(path.to_path_buf());
        self.sink_transfer_ids
            .lock()
            .unwrap()
            .push(transfer_id.clone());
        Ok(Box::new(self.sink.clone()))
    }
}

pub struct FakeGraph {
    pub profile: Account,
    pub drive: Drive,
    pub page: FolderPage,
    pub listed: Mutex<Vec<ListChildrenRequest>>,
    pub download_chunks: Mutex<Vec<Vec<u8>>>,
    pub download_error: Mutex<Option<AppError>>,
    pub fail_after_chunks: Mutex<Option<usize>>,
    pub cancel_after_chunks: Mutex<Option<(usize, CancelToken)>>,
    pub download_calls: AtomicUsize,
    pub download_item_ids: Mutex<Vec<ItemId>>,
    pub active_downloads: AtomicUsize,
    pub max_active_downloads: AtomicUsize,
    pub download_started: tokio::sync::Notify,
    pub download_gated: AtomicBool,
    pub download_release: tokio::sync::Semaphore,
    pub download_error_once: Mutex<Option<AppError>>,
    pub download_error_after_gate: Mutex<Option<AppError>>,
    pub download_pause_after_chunks: Mutex<Option<usize>>,
    pub download_resume: tokio::sync::Notify,
    pub upload_small_item: DriveItem,
    pub upload_small_calls: Mutex<Vec<(ItemName, Vec<u8>)>>,
    pub upload_small_error: Mutex<Option<AppError>>,
    pub retained_upload_progress: Mutex<Option<UploadProgress>>,
    pub upload_total: Mutex<u64>,
    pub chunk_outcomes: Mutex<VecDeque<AppResult<ChunkOutcome>>>,
    pub chunk_calls: Mutex<Vec<(u64, usize)>>,
    pub chunk_data: Mutex<Vec<(u64, Vec<u8>)>>,
    pub sessions_created: AtomicUsize,
    pub sessions_cancelled: AtomicUsize,
    pub session_cancel_token: Mutex<Option<CancelToken>>,
    pub cancel_after_upload_chunks: Mutex<Option<usize>>,
    pub folder_calls: Mutex<Vec<(ItemId, ItemName)>>,
    pub folder_result: DriveItem,
    pub me_error: Mutex<Option<AppError>>,
    pub drive_error: Mutex<Option<AppError>>,
    pub list_error: Mutex<Option<AppError>>,
}

impl FakeGraph {
    pub fn new(profile: Account, drive: Drive, item: DriveItem) -> Self {
        Self {
            profile,
            drive,
            page: FolderPage::new(vec![item.clone()], None),
            listed: Mutex::new(Vec::new()),
            download_chunks: Mutex::new(Vec::new()),
            download_error: Mutex::new(None),
            fail_after_chunks: Mutex::new(None),
            cancel_after_chunks: Mutex::new(None),
            download_calls: AtomicUsize::new(0),
            download_item_ids: Mutex::new(Vec::new()),
            active_downloads: AtomicUsize::new(0),
            max_active_downloads: AtomicUsize::new(0),
            download_started: tokio::sync::Notify::new(),
            download_gated: AtomicBool::new(false),
            download_release: tokio::sync::Semaphore::new(0),
            download_error_once: Mutex::new(None),
            download_error_after_gate: Mutex::new(None),
            download_pause_after_chunks: Mutex::new(None),
            download_resume: tokio::sync::Notify::new(),
            upload_small_item: item.clone(),
            upload_small_calls: Mutex::new(Vec::new()),
            upload_small_error: Mutex::new(None),
            retained_upload_progress: Mutex::new(None),
            upload_total: Mutex::new(0),
            chunk_outcomes: Mutex::new(VecDeque::new()),
            chunk_calls: Mutex::new(Vec::new()),
            chunk_data: Mutex::new(Vec::new()),
            sessions_created: AtomicUsize::new(0),
            sessions_cancelled: AtomicUsize::new(0),
            session_cancel_token: Mutex::new(None),
            cancel_after_upload_chunks: Mutex::new(None),
            folder_calls: Mutex::new(Vec::new()),
            folder_result: test_folder("New folder"),
            me_error: Mutex::new(None),
            drive_error: Mutex::new(None),
            list_error: Mutex::new(None),
        }
    }

    pub fn with_download_chunks(self, chunks: Vec<&[u8]>) -> Self {
        *self.download_chunks.lock().unwrap() = chunks.into_iter().map(|c| c.to_vec()).collect();
        self
    }

    pub fn with_chunk_outcomes(self, outcomes: Vec<AppResult<ChunkOutcome>>) -> Self {
        *self.chunk_outcomes.lock().unwrap() = outcomes.into();
        self
    }

    /// Makes downloads wait for `release_downloads`; queue tests use this to
    /// control concurrency. Use-case tests run ungated by default.
    pub fn gate_downloads(&self) {
        self.download_gated.store(true, Ordering::SeqCst);
    }

    pub fn release_downloads(&self, permits: usize) {
        self.download_release.add_permits(permits);
    }

    pub fn active_downloads(&self) -> usize {
        self.active_downloads.load(Ordering::SeqCst)
    }

    pub fn max_active_downloads(&self) -> usize {
        self.max_active_downloads.load(Ordering::SeqCst)
    }

    pub fn download_calls(&self) -> usize {
        self.download_calls.load(Ordering::SeqCst)
    }

    pub fn downloads_for(&self, item_id: &ItemId) -> usize {
        self.download_item_ids
            .lock()
            .unwrap()
            .iter()
            .filter(|id| *id == item_id)
            .count()
    }
}

#[async_trait]
impl GraphGateway for FakeGraph {
    async fn get_me(&self) -> AppResult<Account> {
        if let Some(err) = self.me_error.lock().unwrap().clone() {
            return Err(err);
        }
        Ok(self.profile.clone())
    }

    async fn get_default_drive(&self) -> AppResult<Drive> {
        if let Some(err) = self.drive_error.lock().unwrap().clone() {
            return Err(err);
        }
        Ok(self.drive.clone())
    }

    async fn list_children(&self, request: ListChildrenRequest) -> AppResult<FolderPage> {
        self.listed.lock().unwrap().push(request);
        if let Some(err) = self.list_error.lock().unwrap().clone() {
            return Err(err);
        }
        Ok(self.page.clone())
    }

    async fn download(
        &self,
        item_id: &ItemId,
        sink: &mut dyn DownloadSink,
        cancel: &CancelToken,
    ) -> AppResult<u64> {
        self.download_calls.fetch_add(1, Ordering::SeqCst);
        self.download_item_ids.lock().unwrap().push(item_id.clone());
        if let Some(err) = self.download_error_once.lock().unwrap().take() {
            return Err(err);
        }
        if let Some(err) = self.download_error.lock().unwrap().clone() {
            return Err(err);
        }

        let active = self.active_downloads.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_active_downloads
            .fetch_max(active, Ordering::SeqCst);
        self.download_started.notify_waiters();
        let _active_guard = ActiveDownloadGuard(&self.active_downloads);
        if self.download_gated.load(Ordering::SeqCst) {
            let permit = self.download_release.acquire().await.unwrap();
            permit.forget();
        }
        if let Some(err) = self.download_error_after_gate.lock().unwrap().take() {
            return Err(err);
        }

        let chunks = self.download_chunks.lock().unwrap().clone();
        let fail_after = *self.fail_after_chunks.lock().unwrap();
        let cancel_after = self.cancel_after_chunks.lock().unwrap().clone();
        let pause_after = *self.download_pause_after_chunks.lock().unwrap();
        let mut written = 0u64;
        for (index, chunk) in chunks.iter().enumerate() {
            if cancel.is_cancelled() {
                return Err(AppError::Cancelled);
            }
            sink.write_chunk(chunk).await?;
            written += chunk.len() as u64;
            if let Some((after, token)) = &cancel_after
                && index + 1 == *after
            {
                token.cancel();
            }
            if fail_after == Some(index + 1) {
                return Err(AppError::Network("connection reset".to_string()));
            }
            if pause_after == Some(index + 1) {
                self.download_resume.notified().await;
            }
        }
        Ok(written)
    }

    async fn upload_small(
        &self,
        _parent_id: &ItemId,
        name: &ItemName,
        data: bytes::Bytes,
        _cancel: &CancelToken,
    ) -> AppResult<DriveItem> {
        self.upload_small_calls
            .lock()
            .unwrap()
            .push((name.clone(), data.to_vec()));
        Ok(self.upload_small_item.clone())
    }

    async fn upload_small_with_progress(
        &self,
        parent_id: &ItemId,
        name: &ItemName,
        data: bytes::Bytes,
        cancel: &CancelToken,
        progress: UploadProgress,
    ) -> AppResult<DriveItem> {
        *self.retained_upload_progress.lock().unwrap() = Some(progress.clone());
        let total = data.len() as u64;
        if total > 1 {
            progress(total / 2);
        }
        if let Some(error) = self.upload_small_error.lock().unwrap().clone() {
            return Err(error);
        }
        progress(total);
        self.upload_small(parent_id, name, data, cancel).await
    }

    async fn create_upload_session(
        &self,
        _parent_id: &ItemId,
        _name: &ItemName,
        _cancel: &CancelToken,
    ) -> AppResult<UploadSession> {
        self.sessions_created.fetch_add(1, Ordering::SeqCst);
        Ok(UploadSession::new(format!(
            "https://upload.example/session-{}",
            self.sessions_created.load(Ordering::SeqCst)
        )))
    }

    async fn upload_chunk(
        &self,
        _session: &UploadSession,
        offset: u64,
        _total: u64,
        data: bytes::Bytes,
        _cancel: &CancelToken,
    ) -> AppResult<ChunkOutcome> {
        self.chunk_data
            .lock()
            .unwrap()
            .push((offset, data.to_vec()));
        let call_index = {
            let mut calls = self.chunk_calls.lock().unwrap();
            calls.push((offset, data.len()));
            calls.len()
        };
        if let Some(after) = *self.cancel_after_upload_chunks.lock().unwrap()
            && after == call_index
            && let Some(token) = self.session_cancel_token.lock().unwrap().as_ref()
        {
            token.cancel();
        }
        if let Some(queued) = self.chunk_outcomes.lock().unwrap().pop_front() {
            queued
        } else {
            let total = *self.upload_total.lock().unwrap();
            let end = offset + data.len() as u64;
            if total > 0 && end >= total {
                Ok(ChunkOutcome::Complete(self.upload_small_item.clone()))
            } else {
                Ok(ChunkOutcome::InProgress { next_offset: None })
            }
        }
    }

    async fn cancel_upload_session(
        &self,
        _session: &UploadSession,
        _cancel: &CancelToken,
    ) -> AppResult<()> {
        self.sessions_cancelled.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn create_folder(&self, parent_id: &ItemId, name: &ItemName) -> AppResult<DriveItem> {
        self.folder_calls
            .lock()
            .unwrap()
            .push((parent_id.clone(), name.clone()));
        Ok(self.folder_result.clone())
    }
}

pub fn page_token(raw: &str) -> PageToken {
    PageToken::new(raw).unwrap()
}

/// Builds `AppServices` for queue tests with fake auth/secret/account ports.
pub fn test_services(
    graph: Arc<FakeGraph>,
    local: Arc<FakeLocalFiles>,
    events: Arc<FakeEvents>,
    clock: Arc<ManualClock>,
    timer: Arc<ManualTimer>,
) -> AppServices {
    AppServices::new(AppDependencies {
        auth: Arc::new(FakeAuth::default()),
        graph,
        secrets: Arc::new(FakeSecrets::default()),
        accounts: Arc::new(FakeAccounts::default()),
        events,
        local_files: local,
        clock,
        spawner: Arc::new(TokioSpawner),
        timer,
    })
}

pub fn local_path(path: &str) -> rundrive_domain::LocalPath {
    rundrive_domain::LocalPath::new(PathBuf::from(path)).unwrap()
}
