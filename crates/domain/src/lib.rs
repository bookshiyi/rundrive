//! Pure domain models for RunDrive.
//!
//! This crate has no IO, serde, HTTP, async-runtime, UI, or database
//! dependencies. Everything here is a plain value object or a state machine
//! that can be tested without a runtime.

pub mod error;
pub mod ids;
pub mod models;
pub mod path;
pub mod transfer;

pub use error::{AppError, DomainError};
pub use ids::{AccountId, DriveId, ItemId, PageToken, RefreshToken};
pub use models::{
    Account, AccountType, Drive, DriveItem, DriveQuota, FolderPage, ItemKind, UserProfile,
};
pub use path::{ItemName, LocalPath, RemotePath};
pub use transfer::{Transfer, TransferDirection, TransferId, TransferState};
