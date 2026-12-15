use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use rundrive_application::{AccountStore, AppResult, SecretStore};
use rundrive_domain::{Account, AccountId, AccountType, AppError, RefreshToken};
use serde::{Deserialize, Serialize};
use tokio::sync::OnceCell;

const SERVICE_NAME: &str = "io.github.bookshiyi.rundrive";
const SECRET_LABEL: &str = "RunDrive OneDrive refresh token";

/// Non-secret account metadata stored as JSON.
#[derive(Debug, Clone)]
pub struct JsonAccountStore {
    path: PathBuf,
}

#[derive(Debug, Serialize, Deserialize)]
struct AccountRecord {
    id: String,
    display_name: String,
    account_type: String,
    tenant_id: String,
}

impl JsonAccountStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[async_trait]
impl AccountStore for JsonAccountStore {
    async fn load(&self) -> AppResult<Option<Account>> {
        let raw = match tokio::fs::read_to_string(&self.path).await {
            Ok(raw) => raw,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(AppError::Io(error.to_string())),
        };
        let record: AccountRecord = serde_json::from_str(&raw)
            .map_err(|error| AppError::Protocol(format!("invalid account.json: {error}")))?;
        let account_type = match record.account_type.as_str() {
            "personal" => AccountType::Personal,
            other => {
                return Err(AppError::Protocol(format!(
                    "unsupported account type in account.json: {other}"
                )));
            }
        };
        Ok(Some(Account::new(
            AccountId::new(record.id)?,
            record.display_name,
            account_type,
            record.tenant_id,
        )?))
    }

    async fn save(&self, account: &Account) -> AppResult<()> {
        let record = AccountRecord {
            id: account.id().as_str().to_string(),
            display_name: account.display_name().to_string(),
            account_type: account.account_type().to_string(),
            tenant_id: account.tenant_id().to_string(),
        };
        let raw = serde_json::to_vec_pretty(&record)
            .map_err(|error| AppError::Protocol(error.to_string()))?;
        if let Some(parent) = self.path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|error| AppError::Io(error.to_string()))?;
        }
        let temp = self.path.with_extension("json.tmp");
        tokio::fs::write(&temp, raw)
            .await
            .map_err(|error| AppError::Io(error.to_string()))?;
        tokio::fs::rename(&temp, &self.path)
            .await
            .map_err(|error| AppError::Io(error.to_string()))?;
        Ok(())
    }

    async fn clear(&self) -> AppResult<()> {
        match tokio::fs::remove_file(&self.path).await {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(AppError::Io(error.to_string())),
        }
    }
}

/// Refresh-token storage backed by Secret Service or the sandbox file portal
/// through `oo7`.
///
/// The keyring handle is opened lazily once and reused: `oo7::Keyring::new`
/// performs sandbox detection and opens the D-Bus/file backend, so rebuilding it
/// per operation is needless work and can re-prompt on a flaky portal.
#[derive(Clone, Default)]
pub struct SecretServiceStore {
    keyring: Arc<OnceCell<oo7::Keyring>>,
}

impl std::fmt::Debug for SecretServiceStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretServiceStore")
    }
}

impl SecretServiceStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn attributes(account_id: &AccountId) -> Vec<(String, String)> {
        vec![
            ("service".to_string(), SERVICE_NAME.to_string()),
            ("account".to_string(), account_id.as_str().to_string()),
        ]
    }

    async fn keyring(&self) -> AppResult<&oo7::Keyring> {
        self.keyring
            .get_or_try_init(|| async {
                oo7::Keyring::new()
                    .await
                    .map_err(|error| AppError::Io(format!("Secret Service unavailable: {error}")))
            })
            .await
    }
}

#[async_trait]
impl SecretStore for SecretServiceStore {
    async fn save_refresh_token(
        &self,
        account_id: &AccountId,
        token: &RefreshToken,
    ) -> AppResult<()> {
        let keyring = self.keyring().await?;
        let attributes = Self::attributes(account_id);
        keyring
            .create_item(
                SECRET_LABEL,
                &attributes,
                oo7::Secret::text(token.expose_secret()),
                true,
            )
            .await
            .map_err(|error| AppError::Io(format!("could not store refresh token: {error}")))
    }

    async fn load_refresh_token(&self, account_id: &AccountId) -> AppResult<Option<RefreshToken>> {
        let keyring = self.keyring().await?;
        let attributes = Self::attributes(account_id);
        let items = keyring
            .search_items(&attributes)
            .await
            .map_err(|error| AppError::Io(format!("could not search Secret Service: {error}")))?;
        let Some(item) = items.into_iter().next() else {
            return Ok(None);
        };
        let secret = item
            .secret()
            .await
            .map_err(|error| AppError::Io(format!("could not read refresh token: {error}")))?;
        let raw = secret
            .as_str()
            .ok_or_else(|| AppError::Protocol("stored secret is not text".to_string()))?;
        Ok(Some(RefreshToken::new(raw)?))
    }

    async fn delete_refresh_token(&self, account_id: &AccountId) -> AppResult<()> {
        let keyring = self.keyring().await?;
        let attributes = Self::attributes(account_id);
        keyring
            .delete(&attributes)
            .await
            .map_err(|error| AppError::Io(format!("could not delete refresh token: {error}")))
    }
}
