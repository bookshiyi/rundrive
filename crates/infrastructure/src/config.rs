use std::path::{Path, PathBuf};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum AppPathsError {
    #[error("could not create a RunDrive directory: {0}")]
    Io(String),

    #[error("could not resolve XDG directories")]
    Paths,
}

/// XDG directories used by RunDrive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    config_dir: PathBuf,
    data_dir: PathBuf,
    logs_dir: PathBuf,
}

impl AppPaths {
    pub fn discover() -> Result<Self, AppPathsError> {
        let project = directories::ProjectDirs::from("io.github", "bookshiyi", "RunDrive")
            .ok_or(AppPathsError::Paths)?;
        let data_dir = project.data_dir().to_path_buf();
        let logs_dir = project
            .state_dir()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| data_dir.clone())
            .join("logs");
        Ok(Self {
            config_dir: project.config_dir().to_path_buf(),
            data_dir,
            logs_dir,
        })
    }

    /// Wires roots for tests or portable installs. Logs live under `data_dir`
    /// because there is no XDG state root in this construction.
    pub fn with_roots(config_dir: PathBuf, data_dir: PathBuf) -> Self {
        let logs_dir = data_dir.join("logs");
        Self {
            config_dir,
            data_dir,
            logs_dir,
        }
    }

    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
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

    /// SQLite database holding delta cursors and the local sync state.
    pub fn sync_state_file(&self) -> PathBuf {
        self.data_dir.join("sync-state.sqlite3")
    }

    pub fn ensure_directories(&self) -> Result<(), AppPathsError> {
        for dir in [&self.config_dir, &self.data_dir, &self.logs_dir] {
            std::fs::create_dir_all(dir).map_err(|error| AppPathsError::Io(error.to_string()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
                    .map_err(|error| AppPathsError::Io(error.to_string()))?;
            }
        }
        Ok(())
    }
}
