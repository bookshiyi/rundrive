//! Persisted, non-secret user settings owned by the UI.
//!
//! The Microsoft client id is intentionally **not** part of this port: it can only
//! be configured by hand in `config.toml` or through `RUNDRIVE_CLIENT_ID`, and the
//! GUI never reads or writes it.

use async_trait::async_trait;

use crate::AppResult;

/// Non-secret settings the app persists.
///
/// `None` means "use the default", so an empty settings file keeps the system
/// theme.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppSettings {
    /// `system`, `light`, or `dark`.
    pub theme: Option<String>,
}

/// Small config port so the UI stays free of file IO.
#[async_trait]
pub trait SettingsStore: Send + Sync {
    fn load(&self) -> AppResult<AppSettings>;
    fn save(&self, settings: &AppSettings) -> AppResult<()>;
}
