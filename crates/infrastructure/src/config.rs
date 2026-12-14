use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;
use thiserror::Error;

use rundrive_application::Clock;

/// Default public client id placeholder.
///
/// Open-source users can register their own public client and set
/// `client_id` in `config.toml` or `RUNDRIVE_CLIENT_ID`. No client secret is
/// ever used or accepted.
pub const PLACEHOLDER_CLIENT_ID: &str = "";

pub const DEFAULT_TENANT: &str = "consumers";
pub const CLIENT_ID_ENV: &str = "RUNDRIVE_CLIENT_ID";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    client_id: Option<String>,
    tenant: String,
}

#[derive(Debug, Default, Deserialize)]
struct ConfigFile {
    client_id: Option<String>,
    tenant: Option<String>,
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("could not read config: {0}")]
    Io(String),

    #[error("could not parse config: {0}")]
    Parse(String),

    #[error("invalid tenant: {0:?}")]
    InvalidTenant(String),

    #[error("could not resolve XDG directories")]
    Paths,
}

impl Config {
    pub fn from_toml_str(raw: &str) -> Result<Self, ConfigError> {
        let file: ConfigFile =
            toml::from_str(raw).map_err(|error| ConfigError::Parse(error.to_string()))?;
        let tenant = file.tenant.unwrap_or_else(|| DEFAULT_TENANT.to_string());
        validate_tenant(&tenant)?;
        let client_id = normalize_optional(file.client_id.or_else(|| {
            let placeholder = PLACEHOLDER_CLIENT_ID.trim();
            (!placeholder.is_empty()).then(|| placeholder.to_string())
        }));
        Ok(Self { client_id, tenant })
    }

    pub fn from_file(path: &Path) -> Result<Self, ConfigError> {
        match std::fs::read_to_string(path) {
            Ok(raw) => Self::from_toml_str(&raw),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self::from_toml_str(""),
            Err(error) => Err(ConfigError::Io(error.to_string())),
        }
    }

    /// Loads `config.toml` from `config_dir` and applies the environment
    /// override. The environment is read here only; parsing stays pure so it
    /// is testable.
    pub fn load(config_dir: &Path) -> Result<Self, ConfigError> {
        let config = Self::from_file(&config_dir.join("config.toml"))?;
        Ok(config.with_client_id_override(std::env::var(CLIENT_ID_ENV).ok()))
    }

    pub fn with_client_id_override(mut self, value: Option<String>) -> Self {
        if let Some(value) = normalize_optional(value) {
            self.client_id = Some(value);
        }
        self
    }

    pub fn client_id(&self) -> Option<&str> {
        self.client_id.as_deref()
    }

    pub fn tenant(&self) -> &str {
        &self.tenant
    }

    pub fn authority_url(&self) -> String {
        format!("https://login.microsoftonline.com/{}", self.tenant)
    }
}

fn normalize_optional(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn validate_tenant(tenant: &str) -> Result<(), ConfigError> {
    let valid = !tenant.is_empty()
        && tenant.len() <= 64
        && tenant
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '.');
    if valid {
        Ok(())
    } else {
        Err(ConfigError::InvalidTenant(tenant.to_string()))
    }
}

/// XDG directories used by RunDrive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    config_dir: PathBuf,
    data_dir: PathBuf,
    cache_dir: PathBuf,
    logs_dir: PathBuf,
}

impl AppPaths {
    pub fn discover() -> Result<Self, ConfigError> {
        let project = directories::ProjectDirs::from("io.github", "bookshiyi", "RunDrive")
            .ok_or(ConfigError::Paths)?;
        let data_dir = project.data_dir().to_path_buf();
        let cache_dir = project.cache_dir().to_path_buf();
        let logs_dir = project
            .state_dir()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| data_dir.clone())
            .join("logs");
        Ok(Self {
            config_dir: project.config_dir().to_path_buf(),
            data_dir,
            cache_dir,
            logs_dir,
        })
    }

    pub fn with_roots(config_dir: PathBuf, data_dir: PathBuf, cache_dir: PathBuf) -> Self {
        let logs_dir = data_dir.join("logs");
        Self {
            config_dir,
            data_dir,
            cache_dir,
            logs_dir,
        }
    }

    /// Wires a root for tests or portable installs.
    pub fn with_logs(mut self, logs_dir: PathBuf) -> Self {
        self.logs_dir = logs_dir;
        self
    }

    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    pub fn logs_dir(&self) -> &Path {
        &self.logs_dir
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    pub fn account_file(&self) -> PathBuf {
        self.data_dir.join("account.json")
    }

    pub fn ensure_directories(&self) -> Result<(), ConfigError> {
        for dir in [
            &self.config_dir,
            &self.data_dir,
            &self.cache_dir,
            &self.logs_dir,
        ] {
            std::fs::create_dir_all(dir).map_err(|error| ConfigError::Io(error.to_string()))?;
        }
        Ok(())
    }
}

/// Helper for code that needs to stamp time without depending on `Utc::now`
/// directly in application code.
pub fn now(clock: &dyn Clock) -> chrono::DateTime<chrono::Utc> {
    clock.now()
}

/// Shared clock for the composition root.
pub fn system_clock() -> Arc<dyn Clock> {
    Arc::new(crate::clock::SystemClock)
}
