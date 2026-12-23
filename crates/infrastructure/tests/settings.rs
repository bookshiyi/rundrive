//! Contract tests for the TOML settings store.
//!
//! The store owns `theme` and `update_channel`, so saving settings must never
//! touch comments or future/unknown keys.

use rundrive_application::{AppSettings, SettingsStore, UpdateChannel};
use rundrive_infrastructure::settings::TomlSettingsStore;

fn store(dir: &tempfile::TempDir) -> TomlSettingsStore {
    TomlSettingsStore::new(dir.path().join("config.toml"))
}

#[test]
fn a_missing_config_file_loads_the_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let loaded = store(&dir).load().unwrap();
    assert_eq!(loaded, AppSettings::default());
    assert_eq!(loaded.theme, None);
}

#[test]
fn saved_theme_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    store
        .save(&AppSettings {
            theme: Some("dark".to_string()),
            update_channel: None,
        })
        .unwrap();

    assert_eq!(
        store.load().unwrap(),
        AppSettings {
            theme: Some("dark".to_string()),
            update_channel: None,
        }
    );
}

#[test]
fn saving_the_theme_preserves_comments_and_unknown_keys() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(
        &path,
        "# RunDrive settings\n\
         future_setting = \"keep me\"\n\
         # a comment\n\
         custom_key = 7\n",
    )
    .unwrap();
    let store = TomlSettingsStore::new(path.clone());

    store
        .save(&AppSettings {
            theme: Some("light".to_string()),
            update_channel: None,
        })
        .unwrap();

    let raw = std::fs::read_to_string(&path).unwrap();
    assert!(raw.contains("future_setting = \"keep me\""), "raw: {raw}");
    assert!(raw.contains("custom_key = 7"), "raw: {raw}");
    assert!(raw.contains("# a comment"), "comments must survive: {raw}");
    assert!(raw.contains("light"), "raw: {raw}");

    let loaded = store.load().unwrap();
    assert_eq!(loaded.theme.as_deref(), Some("light"));
}

#[test]
fn loading_ignores_keys_it_does_not_own() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "future_setting = \"ignored\"\ncustom_key = 7\n").unwrap();

    let loaded = TomlSettingsStore::new(path).load().unwrap();
    assert_eq!(loaded, AppSettings::default());
}

#[test]
fn an_empty_theme_clears_the_key() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let store = TomlSettingsStore::new(path.clone());
    store
        .save(&AppSettings {
            theme: Some("dark".to_string()),
            update_channel: None,
        })
        .unwrap();
    store
        .save(&AppSettings {
            theme: None,
            update_channel: None,
        })
        .unwrap();

    assert!(!std::fs::read_to_string(&path).unwrap().contains("theme"));
    assert_eq!(store.load().unwrap().theme, None);
}

#[test]
fn saved_update_channel_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    store
        .save(&AppSettings {
            theme: None,
            update_channel: Some(UpdateChannel::Nightly),
        })
        .unwrap();

    assert_eq!(
        store.load().unwrap().update_channel,
        Some(UpdateChannel::Nightly)
    );
}

#[test]
fn invalid_update_channel_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "update_channel = \"beta\"\n").unwrap();

    assert_eq!(
        TomlSettingsStore::new(path).load().unwrap().update_channel,
        None
    );
}

#[test]
fn saving_update_channel_preserves_theme_and_comments() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "# keep me\ntheme = \"dark\"\nfuture_setting = 1\n").unwrap();
    let store = TomlSettingsStore::new(path.clone());

    store
        .save(&AppSettings {
            theme: Some("dark".to_string()),
            update_channel: Some(UpdateChannel::Nightly),
        })
        .unwrap();

    let raw = std::fs::read_to_string(&path).unwrap();
    assert!(raw.contains("# keep me"), "raw: {raw}");
    assert!(raw.contains("future_setting = 1"), "raw: {raw}");
    let loaded = store.load().unwrap();
    assert_eq!(loaded.theme.as_deref(), Some("dark"));
    assert_eq!(loaded.update_channel, Some(UpdateChannel::Nightly));
}

#[test]
fn invalid_toml_is_reported_instead_of_panicking() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "theme = [unterminated").unwrap();
    let store = TomlSettingsStore::new(path);

    let error = store.load().unwrap_err();
    assert!(error.to_string().contains("config"), "{error}");
}

#[test]
fn saving_leaves_no_temporary_file_behind() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir);
    store
        .save(&AppSettings {
            theme: Some("system".to_string()),
            update_channel: None,
        })
        .unwrap();

    let names: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(names, vec!["config.toml".to_string()]);
}
