//! Contract tests for the TOML settings store.
//!
//! The store only owns the `theme` key. The Microsoft client id is configured by
//! hand in `config.toml`/`RUNDRIVE_CLIENT_ID`, so saving a theme must never touch
//! `client_id`, `tenant`, comments, or unknown keys.

use rundrive_application::{AppSettings, SettingsStore};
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
        })
        .unwrap();

    assert_eq!(
        store.load().unwrap(),
        AppSettings {
            theme: Some("dark".to_string()),
        }
    );
}

#[test]
fn saving_the_theme_preserves_a_hand_configured_client_id_tenant_and_comments() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(
        &path,
        "# RunDrive configuration\n\
         client_id = \"12345678-1234-1234-1234-123456789012\"\n\
         tenant = \"contoso.onmicrosoft.com\"\n\
         # keep me\n\
         custom_key = 7\n",
    )
    .unwrap();
    let store = TomlSettingsStore::new(path.clone());

    store
        .save(&AppSettings {
            theme: Some("light".to_string()),
        })
        .unwrap();

    let raw = std::fs::read_to_string(&path).unwrap();
    assert!(
        raw.contains("client_id = \"12345678-1234-1234-1234-123456789012\""),
        "the client id must survive a theme save: {raw}"
    );
    assert!(raw.contains("contoso.onmicrosoft.com"), "raw: {raw}");
    assert!(raw.contains("custom_key = 7"), "raw: {raw}");
    assert!(raw.contains("keep me"), "comments must survive: {raw}");
    assert!(raw.contains("light"), "raw: {raw}");

    let loaded = store.load().unwrap();
    assert_eq!(loaded.theme.as_deref(), Some("light"));
}

#[test]
fn loading_ignores_the_client_id_and_tenant_keys_it_no_longer_owns() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(
        &path,
        "client_id = \"12345678-1234-1234-1234-123456789012\"\ntenant = \"consumers\"\n",
    )
    .unwrap();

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
        })
        .unwrap();
    store.save(&AppSettings { theme: None }).unwrap();

    assert!(!std::fs::read_to_string(&path).unwrap().contains("theme"));
    assert_eq!(store.load().unwrap().theme, None);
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
        })
        .unwrap();

    let names: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(names, vec!["config.toml".to_string()]);
}
