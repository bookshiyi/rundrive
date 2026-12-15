use rundrive_application::{AccountStore, SecretStore};
use rundrive_domain::{Account, AccountId, AppError, RefreshToken};
use rundrive_infrastructure::stores::{JsonAccountStore, SecretServiceStore};

fn account() -> Account {
    Account::new(
        AccountId::new("account-1").unwrap(),
        "Ada Lovelace".to_string(),
    )
    .unwrap()
}

#[tokio::test]
async fn json_account_store_round_trips_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let store = JsonAccountStore::new(dir.path().join("account.json"));

    assert!(store.load().await.unwrap().is_none());
    store.save(&account()).await.unwrap();
    assert_eq!(store.load().await.unwrap(), Some(account()));
    store.clear().await.unwrap();
    assert!(store.load().await.unwrap().is_none());
}

#[tokio::test]
async fn legacy_account_json_with_extra_metadata_still_loads() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("account.json");
    std::fs::write(
        &path,
        r#"{
            "id": "account-1",
            "display_name": "Ada Lovelace",
            "account_type": "personal",
            "tenant_id": "consumers"
        }"#,
    )
    .unwrap();

    let store = JsonAccountStore::new(path.clone());
    assert_eq!(store.load().await.unwrap(), Some(account()));

    // A rewrite drops the retired fields without touching the identity.
    store.save(&account()).await.unwrap();
    let raw = std::fs::read_to_string(&path).unwrap();
    assert!(!raw.contains("account_type"));
    assert!(!raw.contains("tenant_id"));
}

#[tokio::test]
async fn json_account_store_reports_corrupt_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("account.json");
    std::fs::write(&path, "{not-json").unwrap();
    let store = JsonAccountStore::new(path);

    assert!(matches!(store.load().await, Err(AppError::Protocol(_))));
}

#[tokio::test]
async fn json_account_store_writes_atomically_without_leaving_a_temp_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("account.json");
    let store = JsonAccountStore::new(path.clone());
    store.save(&account()).await.unwrap();

    assert!(path.exists());
    assert!(!dir.path().join("account.json.tmp").exists());
    let raw = std::fs::read_to_string(&path).unwrap();
    assert!(raw.contains("account-1"));
    assert!(!raw.contains("refresh"));
}

#[test]
fn secret_service_attributes_are_scoped_to_the_service_and_account() {
    let attributes = SecretServiceStore::attributes(&AccountId::new("account-1").unwrap());
    assert_eq!(
        attributes
            .iter()
            .find(|(key, _)| *key == "service")
            .map(|(_, value)| value.as_str()),
        Some("io.github.bookshiyi.rundrive")
    );
    assert_eq!(
        attributes
            .iter()
            .find(|(key, _)| *key == "account")
            .map(|(_, value)| value.as_str()),
        Some("account-1")
    );
}

#[tokio::test]
#[ignore = "requires a running Secret Service / keyring daemon"]
async fn secret_service_round_trip() {
    let store = SecretServiceStore::new();
    let account = AccountId::new("rundrive-test-account").unwrap();
    let token = RefreshToken::new("refresh-test").unwrap();

    store.save_refresh_token(&account, &token).await.unwrap();
    assert_eq!(
        store
            .load_refresh_token(&account)
            .await
            .unwrap()
            .unwrap()
            .expose_secret(),
        "refresh-test"
    );
    store.clear_refresh_tokens().await.unwrap();
    assert!(store.load_refresh_token(&account).await.unwrap().is_none());
}
