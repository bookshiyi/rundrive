//! GPUI Kit views and pure view-model state for RunDrive.

#![recursion_limit = "1024"]

pub mod app;
pub mod components;
pub mod state;
pub mod theme;
pub mod tray;
pub mod views;

pub use app::{RunDriveApp, UiEnvironment};
pub use rundrive_application::TaskSpawner;
pub use state::{
    BrowserAction, BrowserState, FolderStatus, PendingDownloads, QueueAction, QueueState,
    QueueStatus, Screen, SessionStatus, SettingsAction, SettingsState, ThemeChoice, UiAction,
    UiState, UpdateAction, UpdateState, UpdateStatus,
};
pub use tray::{TrayAction, UiCommand};
