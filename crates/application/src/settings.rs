//! Persisted, non-secret user settings owned by the UI.
//!
//! Microsoft sign-in is compiled into the app, so it is not part of this port.

use async_trait::async_trait;

use crate::AppResult;
use crate::models::UpdateChannel;

/// Non-secret settings the app persists.
///
/// `None` means "use the default", so an empty settings file keeps the system
/// theme.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppSettings {
    /// `system`, `light`, or `dark`.
    pub theme: Option<String>,
    /// User-selected update channel; `None` follows the build's channel.
    pub update_channel: Option<UpdateChannel>,
}

/// Small config port so the UI stays free of file IO.
#[async_trait]
pub trait SettingsStore: Send + Sync {
    fn load(&self) -> AppResult<AppSettings>;
    fn save(&self, settings: &AppSettings) -> AppResult<()>;
}
