//! `config.toml`-backed implementation of the application `SettingsStore` port.
//!
//! Only the `theme` and `update_channel` keys are owned here. Comments and
//! unknown keys must survive a settings save, so the file is edited as a
//! format-preserving TOML document rather than re-serialized from scratch. The
//! refresh token stays in Secret Service; sign-in is built into the binary.

use std::path::{Path, PathBuf};

use rundrive_application::{AppResult, AppSettings, SettingsStore, UpdateChannel};
use rundrive_domain::AppError;
use toml_edit::{DocumentMut, Item, value};

/// Reads and writes the `theme` and `update_channel` keys of `config.toml`.
#[derive(Debug, Clone)]
pub struct TomlSettingsStore {
    path: PathBuf,
}

impl TomlSettingsStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn read_document(&self) -> AppResult<DocumentMut> {
        match std::fs::read_to_string(&self.path) {
            Ok(raw) => raw.parse::<DocumentMut>().map_err(|error| {
                AppError::Protocol(format!("could not parse config.toml: {error}"))
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(DocumentMut::new()),
            Err(error) => Err(AppError::Io(format!(
                "could not read {}: {error}",
                self.path.display()
            ))),
        }
    }
}

impl SettingsStore for TomlSettingsStore {
    fn load(&self) -> AppResult<AppSettings> {
        let document = self.read_document()?;
        Ok(AppSettings {
            theme: normalized(document.get("theme").and_then(Item::as_str)),
            update_channel: document
                .get("update_channel")
                .and_then(Item::as_str)
                .and_then(UpdateChannel::parse),
        })
    }

    fn save(&self, settings: &AppSettings) -> AppResult<()> {
        let mut document = self.read_document()?;

        match normalized(settings.theme.as_deref()) {
            Some(theme) => {
                document["theme"] = value(theme);
            }
            None => {
                document.remove("theme");
            }
        }

        match settings.update_channel {
            Some(channel) => {
                document["update_channel"] = value(channel.key());
            }
            None => {
                document.remove("update_channel");
            }
        }

        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                AppError::Io(format!("could not create {}: {error}", parent.display()))
            })?;
        }

        let rendered = document.to_string();
        let temp_path = self.path.with_extension("toml.tmp");
        std::fs::write(&temp_path, rendered).map_err(|error| {
            AppError::Io(format!("could not write {}: {error}", temp_path.display()))
        })?;
        std::fs::rename(&temp_path, &self.path).map_err(|error| {
            let _ = std::fs::remove_file(&temp_path);
            AppError::Io(format!(
                "could not replace {}: {error}",
                self.path.display()
            ))
        })?;
        Ok(())
    }
}

fn normalized(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}
