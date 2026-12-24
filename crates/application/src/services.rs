use std::path::Path;
use std::sync::Arc;

use rundrive_domain::{
    Account, AppError, Drive, DriveItem, FolderPage, ItemId, ItemName, LocalPath, Transfer,
    TransferId,
};

use crate::AppResult;
use crate::models::{
    DownloadRequest, InstallOutcome, ListChildrenRequest, TransferQueueStatus, UpdateChannel,
    UpdateInfo, UploadRequest,
};
use crate::ports::{
    AccountStore, AuthGateway, Clock, EventSink, GraphGateway, LocalFileStore, SecretStore,
    TaskSpawner, Timer, UpdateGateway, UpdateProgress,
};
use crate::settings::{AppSettings, SettingsStore};
use crate::sync::{SyncEngine, SyncReport};
use crate::transfer_queue::TransferQueue;
use crate::usecases::{
    CreateFolder, ListFolder, LoadDrive, RefreshFolder, RestoreSession, SignIn, SignOut,
    TransferIdFactory,
};

/// The concrete ports wired by the composition root.
///
/// Grouping them keeps `AppServices::new` from taking nine positional
/// arguments; tests can fill the irrelevant ports with in-memory fakes.
pub struct AppDependencies {
    pub auth: Arc<dyn AuthGateway>,
    pub graph: Arc<dyn GraphGateway>,
    pub secrets: Arc<dyn SecretStore>,
    pub accounts: Arc<dyn AccountStore>,
    pub events: Arc<dyn EventSink>,
    pub local_files: Arc<dyn LocalFileStore>,
    pub clock: Arc<dyn Clock>,
    pub spawner: Arc<dyn TaskSpawner>,
    pub timer: Arc<dyn Timer>,
}

/// Composition-facing facade used by the UI.
///
/// The UI holds this type and calls methods; it never sees Graph DTOs, HTTP
/// clients, or keyring handles.
#[derive(Clone)]
pub struct AppServices {
    auth: Arc<dyn AuthGateway>,
    graph: Arc<dyn GraphGateway>,
    secrets: Arc<dyn SecretStore>,
    accounts: Arc<dyn AccountStore>,
    queue: Arc<TransferQueue>,
    transfer_ids: TransferIdFactory,
    updater: Option<Arc<dyn UpdateGateway>>,
    settings: Option<Arc<dyn SettingsStore>>,
    sync: Option<Arc<SyncEngine>>,
}

impl AppServices {
    pub fn new(dependencies: AppDependencies) -> Self {
        let AppDependencies {
            auth,
            graph,
            secrets,
            accounts,
            events,
            local_files,
            clock,
            spawner,
            timer,
        } = dependencies;
        let queue = Arc::new(TransferQueue::new(
            graph.clone(),
            local_files,
            events.clone(),
            clock.clone(),
            spawner,
            timer,
        ));
        let transfer_ids = TransferIdFactory::new(clock);
        Self {
            auth,
            graph,
            secrets,
            accounts,
            queue,
            transfer_ids,
            updater: None,
            settings: None,
            sync: None,
        }
    }

    /// Attaches the in-app updater. Tests and headless builds leave it absent.
    pub fn with_updater(mut self, updater: Arc<dyn UpdateGateway>) -> Self {
        self.updater = Some(updater);
        self
    }

    /// Attaches the settings store used by the Settings screen.
    pub fn with_settings(mut self, settings: Arc<dyn SettingsStore>) -> Self {
        self.settings = Some(settings);
        self
    }

    /// Attaches the sync engine. The UI starts it explicitly; constructing the
    /// services never touches the user's drive.
    pub fn with_sync(mut self, sync: Arc<SyncEngine>) -> Self {
        self.sync = Some(sync);
        self
    }

    /// Runs one read-only mirror pass over `root_id` into `local_root`.
    pub async fn run_sync_once(
        &self,
        root_id: &ItemId,
        local_root: &Path,
    ) -> AppResult<SyncReport> {
        let sync = self
            .sync
            .as_ref()
            .ok_or(AppError::Unsupported("the sync engine is not configured"))?;
        let account = self.accounts.load().await?.ok_or(AppError::NotSignedIn)?;
        sync.run_once(account.id(), root_id, local_root).await
    }

    /// Requests cancellation of the current sync pass.
    pub fn cancel_sync(&self) {
        if let Some(sync) = &self.sync {
            sync.cancel();
        }
    }

    pub async fn sign_in(&self) -> AppResult<Account> {
        SignIn::new(self.auth.clone(), self.graph.clone())
            .execute()
            .await
    }

    pub async fn restore_session(&self) -> AppResult<Option<Account>> {
        RestoreSession::new(
            self.auth.clone(),
            self.secrets.clone(),
            self.accounts.clone(),
        )
        .execute()
        .await
    }

    pub async fn sign_out(&self) -> AppResult<()> {
        // Hold the sign-out barrier across credential clearing: new runs see
        // `signing_out` and reject, and the in-flight run has already left.
        let _sync_guard = match &self.sync {
            Some(sync) => Some(sync.begin_sign_out().await),
            None => None,
        };
        self.queue.reset();
        SignOut::new(
            self.auth.clone(),
            self.secrets.clone(),
            self.accounts.clone(),
        )
        .execute()
        .await
    }

    pub async fn load_drive(&self) -> AppResult<Drive> {
        LoadDrive::new(self.graph.clone()).execute().await
    }

    pub async fn list_folder(&self, request: ListChildrenRequest) -> AppResult<FolderPage> {
        ListFolder::new(self.graph.clone()).execute(request).await
    }

    pub async fn refresh_folder(&self, folder_id: Option<ItemId>) -> AppResult<FolderPage> {
        RefreshFolder::new(self.graph.clone())
            .execute(folder_id)
            .await
    }

    pub async fn create_folder(&self, parent_id: ItemId, name: ItemName) -> AppResult<DriveItem> {
        CreateFolder::new(self.graph.clone())
            .execute(parent_id, name)
            .await
    }

    /// Generates the next transfer id. The sequence is shared for the lifetime
    /// of the service, so ids never collide across rapid requests.
    pub fn next_transfer_id(&self, prefix: &str) -> TransferId {
        self.transfer_ids.next(prefix)
    }

    /// Queues a download and returns its id.
    pub fn enqueue_download(&self, request: DownloadRequest) -> TransferId {
        self.queue.enqueue_download(request)
    }

    /// Queues an upload and returns its id.
    pub fn enqueue_upload(&self, request: UploadRequest) -> TransferId {
        self.queue.enqueue_upload(request)
    }

    pub fn cancel_transfer(&self, id: &TransferId) -> bool {
        self.queue.cancel_transfer(id)
    }

    pub fn retry_transfer(&self, id: &TransferId) -> bool {
        self.queue.retry_transfer(id)
    }

    pub fn clear_finished(&self) -> usize {
        self.queue.clear_finished()
    }

    pub fn transfers(&self) -> Vec<Transfer> {
        self.queue.transfers()
    }

    pub fn has_active_download(&self, destination: &LocalPath) -> bool {
        self.queue.has_active_download(destination)
    }

    pub fn set_paused(&self, paused: bool) {
        self.queue.set_paused(paused);
    }

    pub fn queue_status(&self) -> TransferQueueStatus {
        self.queue.status()
    }

    pub fn has_updater(&self) -> bool {
        self.updater.is_some()
    }

    fn updater(&self) -> AppResult<&dyn UpdateGateway> {
        self.updater.as_deref().ok_or(AppError::Unsupported(
            "in-app updates are only available in packaged builds",
        ))
    }

    pub async fn check_for_update(
        &self,
        channel: UpdateChannel,
        manual: bool,
    ) -> AppResult<Option<UpdateInfo>> {
        self.updater()?.check(channel, manual).await
    }

    pub async fn install_update(
        &self,
        channel: UpdateChannel,
        version: &str,
        progress: UpdateProgress,
    ) -> AppResult<InstallOutcome> {
        self.updater()?.install(channel, version, progress).await
    }

    pub fn restart_for_update(&self) -> AppResult<()> {
        self.updater()?.restart()
    }

    fn settings_store(&self) -> AppResult<&dyn SettingsStore> {
        self.settings.as_deref().ok_or(AppError::Unsupported(
            "settings storage is not wired in this build",
        ))
    }

    pub fn load_settings(&self) -> AppResult<AppSettings> {
        self.settings_store()?.load()
    }

    pub fn save_settings(&self, settings: &AppSettings) -> AppResult<()> {
        self.settings_store()?.save(settings)
    }
}
