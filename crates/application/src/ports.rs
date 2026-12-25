use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rundrive_domain::{
    Account, AccountId, Drive, DriveItem, FolderPage, ItemId, ItemName, RefreshToken, TransferId,
};

use crate::AppResult;
use crate::models::{CancelToken, ChunkOutcome, ListChildrenRequest, UploadSession};

/// An executor-agnostic background task.
pub type TaskFuture = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

/// Spawns background work on the injected runtime.
///
/// The application never names Tokio; `app` supplies the adapter.
pub trait TaskSpawner: Send + Sync {
    fn spawn(&self, task: TaskFuture);
}

/// Sleeps for the injected duration. Used for rate-limit resume timers.
pub trait Timer: Send + Sync {
    fn sleep(&self, duration: Duration) -> TaskFuture;
}

/// Interactive Authorization Code + PKCE flow and token refresh.
///
/// The gateway owns the token lifecycle: it installs access tokens, persists
/// the refresh token it actually holds for a newly signed-in account, and
/// persists any rotation performed by the token endpoint. Tokens never cross
/// this boundary.
#[async_trait]
pub trait AuthGateway: Send + Sync {
    /// Runs interactive sign-in and returns the session epoch it installed.
    async fn sign_in(&self) -> AppResult<u64>;
    /// Current session generation; changes on sign-in/sign-out so late
    /// completions can detect that the session moved on.
    fn session_epoch(&self) -> u64;
    async fn restore(&self, refresh_token: &RefreshToken) -> AppResult<()>;
    /// Saves the account metadata and the current refresh token together if
    /// `session_epoch` is still current. Sign-out serializes against this.
    async fn complete_sign_in(&self, account: &Account, session_epoch: u64) -> AppResult<()>;
    async fn sign_out(&self) -> AppResult<()>;
}

#[async_trait]
pub trait GraphGateway: Send + Sync {
    async fn get_me(&self) -> AppResult<Account>;
    async fn get_default_drive(&self) -> AppResult<Drive>;
    async fn list_children(&self, request: ListChildrenRequest) -> AppResult<FolderPage>;
    /// Streams the item content into `sink` and returns the byte count written.
    async fn download(
        &self,
        item_id: &ItemId,
        sink: &mut dyn DownloadSink,
        cancel: &CancelToken,
    ) -> AppResult<u64>;
    /// `data` is `Bytes` so a retried/duplicated request body does not copy a
    /// 10 MiB upload chunk.
    async fn upload_small(
        &self,
        parent_id: &ItemId,
        name: &ItemName,
        data: bytes::Bytes,
        cancel: &CancelToken,
    ) -> AppResult<DriveItem>;
    /// Like [`Self::upload_small`], reporting bytes handed to the request body
    /// as they are streamed. Gateways that cannot stream may use the default
    /// implementation and report completion after a successful upload.
    async fn upload_small_with_progress(
        &self,
        parent_id: &ItemId,
        name: &ItemName,
        data: bytes::Bytes,
        cancel: &CancelToken,
        progress: UploadProgress,
    ) -> AppResult<DriveItem> {
        let total = data.len() as u64;
        let item = self.upload_small(parent_id, name, data, cancel).await?;
        progress(total);
        Ok(item)
    }
    async fn create_upload_session(
        &self,
        parent_id: &ItemId,
        name: &ItemName,
        cancel: &CancelToken,
    ) -> AppResult<UploadSession>;
    async fn upload_chunk(
        &self,
        session: &UploadSession,
        offset: u64,
        total_bytes: u64,
        data: bytes::Bytes,
        cancel: &CancelToken,
    ) -> AppResult<ChunkOutcome>;
    async fn cancel_upload_session(
        &self,
        session: &UploadSession,
        cancel: &CancelToken,
    ) -> AppResult<()>;
    async fn create_folder(&self, parent_id: &ItemId, name: &ItemName) -> AppResult<DriveItem>;
}

#[async_trait]
pub trait SecretStore: Send + Sync {
    async fn save_refresh_token(
        &self,
        account_id: &AccountId,
        token: &RefreshToken,
    ) -> AppResult<()>;
    async fn load_refresh_token(&self, account_id: &AccountId) -> AppResult<Option<RefreshToken>>;
    /// Removes every RunDrive secret. The app supports one account, so sign-out
    /// must be able to clear credentials even if `account.json` is unreadable.
    async fn clear_refresh_tokens(&self) -> AppResult<()>;
}

#[async_trait]
pub trait AccountStore: Send + Sync {
    async fn load(&self) -> AppResult<Option<Account>>;
    async fn save(&self, account: &Account) -> AppResult<()>;
    async fn clear(&self) -> AppResult<()>;
}

pub trait EventSink: Send + Sync {
    fn emit(&self, event: crate::AppEvent);
}

/// Receives download progress from an update install.
///
/// `total` is `None` when the server does not advertise a content length.
pub type UpdateProgress = Arc<dyn Fn(u64, Option<u64>) + Send + Sync>;

/// Receives cumulative bytes handed to the HTTP body while a small upload is
/// sent. May be called from a background runtime thread and must be cheap.
pub type UploadProgress = Arc<dyn Fn(u64) + Send + Sync>;

/// Checks the release manifest and installs the current platform's package.
///
/// The implementation downloads over HTTPS and replaces the running binary; it
/// never uses the GitHub API, so checking for updates needs no credentials.
#[async_trait]
pub trait UpdateGateway: Send + Sync {
    /// `manual` also surfaces cross-channel switches whose target version is
    /// lower than the installed build (for example nightly → stable).
    async fn check(
        &self,
        channel: crate::models::UpdateChannel,
        manual: bool,
    ) -> AppResult<Option<crate::models::UpdateInfo>>;
    /// Installs the exact version shown to the user from `channel`'s manifest,
    /// so channel switches can downgrade or reinstall the same base version.
    async fn install(
        &self,
        channel: crate::models::UpdateChannel,
        version: &str,
        progress: UpdateProgress,
    ) -> AppResult<crate::models::InstallOutcome>;
    /// Relaunches the updated binary. On success this does not return.
    fn restart(&self) -> AppResult<()>;
}

pub trait Clock: Send + Sync {
    fn now(&self) -> DateTime<Utc>;
}

/// Writes downloaded bytes to a target. Implementations own `.partial` handling
/// and the atomic rename in `finish`.
///
/// The methods are async so disk writes and `fsync` do not block a Tokio worker
/// thread while the download streams.
#[async_trait]
pub trait DownloadSink: Send {
    async fn write_chunk(&mut self, chunk: &[u8]) -> AppResult<()>;
    /// Flushes and fsyncs the staged bytes without moving them into place.
    ///
    /// The sync engine calls this before preserving an existing local file so
    /// a slow disk flush cannot widen the window in which a concurrently
    /// created destination could be overwritten.
    async fn sync(&mut self) -> AppResult<()> {
        Ok(())
    }
    async fn finish(&mut self) -> AppResult<()>;
    /// Commits the staged bytes only when the destination does not exist yet,
    /// returning `AppError::Conflict` if a file appeared during the download.
    async fn finish_new(&mut self) -> AppResult<()>;
    async fn abort(&mut self);
}

/// Sequential reader used by uploads. Implementations must be bounded by
/// `max`; returning an empty vector signals end of file.
#[allow(clippy::len_without_is_empty)] // EOF is signalled by an empty read.
#[async_trait]
pub trait UploadSource: Send {
    fn len(&self) -> u64;

    /// Repositions the next read to an absolute byte offset.
    ///
    /// Upload sessions may report a next expected range that is behind or
    /// ahead of the previous chunk, so sequential reads alone are not enough.
    async fn seek_to(&mut self, position: u64) -> AppResult<()>;

    async fn read_chunk(&mut self, max: usize) -> AppResult<Vec<u8>>;
}

/// Local filesystem boundary for download targets and upload sources.
#[async_trait]
pub trait LocalFileStore: Send + Sync {
    async fn open_source(&self, path: &Path) -> AppResult<Box<dyn UploadSource>>;

    /// Creates a download sink whose staging file is unique per transfer.
    async fn create_sink(
        &self,
        path: &Path,
        transfer_id: &TransferId,
    ) -> AppResult<Box<dyn DownloadSink>>;
}
