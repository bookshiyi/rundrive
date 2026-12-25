//! CPUI views and pure view-model state for RunDrive.

#![recursion_limit = "1024"]

use std::sync::{Arc, OnceLock};

use cpui::{Bitmap, Options};
use rundrive_application::{AppEvent, AppServices, TaskSpawner};

pub mod app;
pub mod components;
pub mod state;
pub mod theme;
pub mod views;

pub use app::{RunDriveApp, UiEnvironment};
pub use state::{
    BrowserAction, BrowserState, FolderStatus, QueueAction, QueueState, Screen, SessionStatus,
    SettingsAction, SettingsState, ThemeChoice, UiAction, UiSessionId, UiState, UpdateAction,
    UpdateState, UpdateStatus,
};

/// Application identity shared by the window and the tray icon.
pub const APP_ID: &str = "io.github.bookshiyi.rundrive";

/// Everything the composition root builds before starting the CPUI event loop.
pub struct UiLaunch {
    /// Backend services used by foreground and background actions.
    pub services: Arc<AppServices>,
    /// Runtime spawner for async work; CPUI itself never runs a Tokio runtime.
    pub spawner: Arc<dyn TaskSpawner>,
    /// Broadcast receiver for transfer events from the backend.
    pub events: tokio::sync::broadcast::Receiver<AppEvent>,
    /// Static environment resolved from settings and paths.
    pub environment: UiEnvironment,
}

/// Decodes the embedded RunDrive application icon once for the window and tray.
pub(crate) fn app_icon() -> Option<Bitmap> {
    static APP_ICON: OnceLock<Option<Bitmap>> = OnceLock::new();
    APP_ICON
        .get_or_init(
            || match Bitmap::from_png(include_bytes!("../assets/rundrive.png")) {
                Ok(bitmap) => Some(bitmap),
                Err(error) => {
                    tracing::warn!(%error, "could not decode the RunDrive app icon");
                    None
                }
            },
        )
        .clone()
}

/// Builds the initial CPUI window options (also used when reopening from the tray).
pub(crate) fn main_window_options(theme: ThemeChoice) -> Options {
    let mut options = Options::new("RunDrive")
        .size(1120.0, 760.0)
        .centered()
        .app_id(APP_ID)
        .appearance(theme::appearance(theme));
    if let Some(icon) = app_icon() {
        options = options.icon(icon);
    }
    options
}

/// Starts the RunDrive CPUI application on the current thread.
///
/// The composition root builds the runtime, services, settings, and initial UI
/// environment; this entry point hides all CPUI types from `crates/app`.
pub fn run(launch: UiLaunch) -> Result<(), String> {
    let theme = launch.environment.theme;
    let app = RunDriveApp::new(
        launch.services,
        launch.spawner,
        launch.events,
        launch.environment,
    );
    cpui::run(main_window_options(theme), app).map_err(|error| {
        tracing::error!(%error, "the CPUI event loop failed");
        error.to_string()
    })
}
