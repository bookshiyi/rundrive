use std::sync::Arc;

use rundrive_domain::{
    Account, Drive, DriveId, DriveItem, FolderPage, ItemId, ItemName, Transfer, TransferId,
};

use crate::AppResult;
use crate::models::{
    DownloadRequest, ListChildrenRequest, TransferQueueStatus, TransferSnapshot, UploadRequest,
    UploadResult,
};
use crate::ports::{
    AccountStore, AuthGateway, Clock, EventSink, GraphGateway, LocalFileStore, SecretStore,
    TaskSpawner, Timer,
};
use crate::transfer_queue::TransferQueue;
use crate::usecases::{
    CreateFolder, DownloadFile, ListFolder, LoadDrive, RefreshFolder, RestoreSession, SignIn,
    SignOut, TransferIdFactory, UploadFile,
};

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
    events: Arc<dyn EventSink>,
    local_files: Arc<dyn LocalFileStore>,
    queue: Arc<TransferQueue>,
    transfer_ids: TransferIdFactory,
}

impl AppServices {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        auth: Arc<dyn AuthGateway>,
        graph: Arc<dyn GraphGateway>,
        secrets: Arc<dyn SecretStore>,
        accounts: Arc<dyn AccountStore>,
        events: Arc<dyn EventSink>,
        local_files: Arc<dyn LocalFileStore>,
        clock: Arc<dyn Clock>,
        spawner: Arc<dyn TaskSpawner>,
        timer: Arc<dyn Timer>,
    ) -> Self {
        let queue = Arc::new(TransferQueue::new(
            graph.clone(),
            local_files.clone(),
            events.clone(),
            clock.clone(),
            spawner,
            timer,
        ));
        let transfer_ids = TransferIdFactory::new(clock.clone());
        Self {
            auth,
            graph,
            secrets,
            accounts,
            events,
            local_files,
            queue,
            transfer_ids,
        }
    }

    pub async fn sign_in(&self) -> AppResult<Account> {
        SignIn::new(
            self.auth.clone(),
            self.graph.clone(),
            self.secrets.clone(),
            self.accounts.clone(),
            self.events.clone(),
        )
        .execute()
        .await
    }

    pub async fn restore_session(&self) -> AppResult<Option<Account>> {
        RestoreSession::new(
            self.auth.clone(),
            self.secrets.clone(),
            self.accounts.clone(),
            self.events.clone(),
        )
        .execute()
        .await
    }

    pub async fn sign_out(&self) -> AppResult<()> {
        // Drop all queued/running rows before clearing credentials: queued jobs
        // cannot start, late failures are reported as Cancelled, and nothing
        // from the signed-out session is left visible.
        self.queue.reset();
        SignOut::new(
            self.auth.clone(),
            self.secrets.clone(),
            self.accounts.clone(),
            self.events.clone(),
        )
        .execute()
        .await
    }

    pub async fn load_drive(&self) -> AppResult<Drive> {
        LoadDrive::new(self.graph.clone(), self.events.clone())
            .execute()
            .await
    }

    pub async fn list_folder(&self, request: ListChildrenRequest) -> AppResult<FolderPage> {
        ListFolder::new(self.graph.clone()).execute(request).await
    }

    pub async fn refresh_folder(
        &self,
        drive_id: DriveId,
        folder_id: Option<ItemId>,
    ) -> AppResult<FolderPage> {
        RefreshFolder::new(self.graph.clone())
            .execute(drive_id, folder_id)
            .await
    }

    pub async fn download_file(&self, request: DownloadRequest) -> AppResult<Transfer> {
        DownloadFile::new(
            self.graph.clone(),
            self.local_files.clone(),
            self.events.clone(),
        )
        .execute(request)
        .await
    }

    pub async fn upload_file(&self, request: UploadRequest) -> AppResult<UploadResult> {
        UploadFile::new(
            self.graph.clone(),
            self.local_files.clone(),
            self.events.clone(),
        )
        .execute(request)
        .await
    }

    pub async fn create_folder(
        &self,
        drive_id: DriveId,
        parent_id: ItemId,
        name: ItemName,
    ) -> AppResult<DriveItem> {
        CreateFolder::new(self.graph.clone())
            .execute(drive_id, parent_id, name)
            .await
    }

    /// Returns a clone of the shared id factory. Clones keep the same counter,
    /// so the sequence never resets.
    pub fn transfer_ids(&self) -> TransferIdFactory {
        self.transfer_ids.clone()
    }

    /// Generates the next transfer id. Prefer this over holding a factory.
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

    pub fn transfers(&self) -> Vec<TransferSnapshot> {
        self.queue.transfers()
    }

    pub fn set_paused(&self, paused: bool) {
        self.queue.set_paused(paused);
    }

    pub fn is_paused(&self) -> bool {
        self.queue.is_paused()
    }

    pub fn queue_status(&self) -> TransferQueueStatus {
        self.queue.status()
    }

    /// Cancels all queued/running transfers, e.g. before sign-out.
    pub fn cancel_all_transfers(&self) -> usize {
        self.queue.cancel_all()
    }
}
