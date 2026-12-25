//! Application layer: ports and use cases.
//!
//! This crate must not import infrastructure or UI crates. It orchestrates
//! domain models through the ports defined in [`ports`].

pub mod events;
pub mod models;
pub mod ports;
pub mod services;
pub mod settings;
pub mod sync;
pub mod transfer_queue;
pub mod usecases;

pub type AppResult<T> = Result<T, rundrive_domain::AppError>;

pub use events::AppEvent;
pub use models::{
    CancelToken, ChunkOutcome, DownloadRequest, InstallOutcome, ListChildrenRequest,
    SIMPLE_UPLOAD_LIMIT, TransferQueueStatus, UPLOAD_CHUNK_SIZE, UpdateChannel, UpdateInfo,
    UploadRequest, UploadResult, UploadSession,
};
pub use ports::{
    AccountStore, AuthGateway, Clock, DownloadSink, EventSink, GraphGateway, LocalFileStore,
    SecretStore, TaskFuture, TaskSpawner, Timer, UpdateGateway, UpdateProgress, UploadProgress,
    UploadSource,
};
pub use services::{AppDependencies, AppServices};
pub use settings::{AppSettings, SettingsStore};
pub use sync::{
    LocalFileInfo, SyncEngine, SyncGateway, SyncLocalStore, SyncOptions, SyncReport, SyncRunGate,
    SyncRunGuard, SyncStateStore,
};
pub use transfer_queue::{
    DEFAULT_RATE_LIMIT_PAUSE_SECS, MAX_BUSY_AUTO_RETRIES, MAX_CONCURRENT_TRANSFERS, TransferQueue,
};
pub use usecases::*;
