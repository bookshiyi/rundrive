use std::path::Path;

use rundrive_infrastructure::config::{Config, ConfigError};

#[test]
fn config_defaults_to_consumers_without_a_client_id() {
    let config = Config::from_toml_str("").unwrap();
    assert!(config.client_id().is_none());
    assert_eq!(config.tenant(), "consumers");
    assert_eq!(
        config.authority_url(),
        "https://login.microsoftonline.com/consumers"
    );
}

#[test]
fn config_parses_client_id_and_tenant() {
    let config = Config::from_toml_str(
        r#"
        client_id = "public-client-id"
        tenant = "common"
        "#,
    )
    .unwrap();
    assert_eq!(config.client_id(), Some("public-client-id"));
    assert_eq!(config.tenant(), "common");
}

#[test]
fn environment_client_id_overrides_the_file() {
    let config = Config::from_toml_str("client_id = \"file-id\"").unwrap();
    let config = config.with_client_id_override(Some("env-id".to_string()));
    assert_eq!(config.client_id(), Some("env-id"));

    let config = config.with_client_id_override(Some("   ".to_string()));
    assert_eq!(
        config.client_id(),
        Some("env-id"),
        "blank overrides are ignored instead of clearing a valid id"
    );
}

#[test]
fn invalid_tenant_is_rejected() {
    let result = Config::from_toml_str("tenant = \"not a tenant\"");
    assert!(matches!(result, Err(ConfigError::InvalidTenant(_))));
    let result = Config::from_toml_str("tenant = \"\"");
    assert!(matches!(result, Err(ConfigError::InvalidTenant(_))));
}

#[test]
fn config_loads_from_a_real_file_and_tolerates_a_missing_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "client_id = \"disk-id\"\n").unwrap();

    let config = Config::from_file(&path).unwrap();
    assert_eq!(config.client_id(), Some("disk-id"));

    let config = Config::from_file(Path::new("/nonexistent/rundrive/config.toml")).unwrap();
    assert!(config.client_id().is_none());
}

#[test]
fn paths_resolve_rundrive_directories() {
    let paths = rundrive_infrastructure::config::AppPaths::discover().unwrap();
    assert!(paths.config_dir().ends_with("rundrive"));
    assert!(paths.data_dir().ends_with("rundrive"));
    assert!(paths.cache_dir().ends_with("rundrive"));
    assert!(paths.logs_dir().ends_with("logs"));
}
