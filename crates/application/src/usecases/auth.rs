use std::sync::Arc;

use rundrive_domain::Account;

use crate::AppResult;
use crate::ports::{AccountStore, AuthGateway, GraphGateway, SecretStore};

/// Interactive browser sign-in followed by `/me` and credential persistence.
pub struct SignIn {
    auth: Arc<dyn AuthGateway>,
    graph: Arc<dyn GraphGateway>,
    accounts: Arc<dyn AccountStore>,
}

impl SignIn {
    pub fn new(
        auth: Arc<dyn AuthGateway>,
        graph: Arc<dyn GraphGateway>,
        accounts: Arc<dyn AccountStore>,
    ) -> Self {
        Self {
            auth,
            graph,
            accounts,
        }
    }

    pub async fn execute(&self) -> AppResult<Account> {
        self.auth.sign_in().await?;
        let profile = self.graph.get_me().await?;
        let account = account_from_profile(profile)?;

        // `/me` may have rotated the refresh token (for example after a 401),
        // so persist the token the gateway actually holds *after* the call.
        self.accounts.save(&account).await?;
        self.auth.persist_refresh_token(account.id()).await?;
        Ok(account)
    }
}

/// Restores a session from the JSON account store plus Secret Service.
pub struct RestoreSession {
    auth: Arc<dyn AuthGateway>,
    secrets: Arc<dyn SecretStore>,
    accounts: Arc<dyn AccountStore>,
}

impl RestoreSession {
    pub fn new(
        auth: Arc<dyn AuthGateway>,
        secrets: Arc<dyn SecretStore>,
        accounts: Arc<dyn AccountStore>,
    ) -> Self {
        Self {
            auth,
            secrets,
            accounts,
        }
    }

    /// Returns `None` when the user is not signed in. A stale account record
    /// whose secret is missing is cleared so the UI shows onboarding again.
    ///
    /// The auth gateway owns refresh-token rotation and its persistence.
    pub async fn execute(&self) -> AppResult<Option<Account>> {
        let Some(account) = self.accounts.load().await? else {
            return Ok(None);
        };
        let Some(refresh_token) = self.secrets.load_refresh_token(account.id()).await? else {
            self.accounts.clear().await?;
            return Ok(None);
        };

        self.auth.restore(&refresh_token).await?;
        Ok(Some(account))
    }
}

/// Clears the token, account metadata, and in-memory access token.
pub struct SignOut {
    auth: Arc<dyn AuthGateway>,
    secrets: Arc<dyn SecretStore>,
    accounts: Arc<dyn AccountStore>,
}

impl SignOut {
    pub fn new(
        auth: Arc<dyn AuthGateway>,
        secrets: Arc<dyn SecretStore>,
        accounts: Arc<dyn AccountStore>,
    ) -> Self {
        Self {
            auth,
            secrets,
            accounts,
        }
    }

    pub async fn execute(&self) -> AppResult<()> {
        let mut first_error = None;

        // Stop an in-flight refresh before clearing credentials: a refresh
        // that wins the race would otherwise persist a new token after
        // sign-out. Clearing the service's secrets does not depend on readable
        // account metadata, so a corrupt account.json cannot keep a session.
        if let Err(error) = self.auth.sign_out().await {
            first_error = Some(error);
        }
        if let Err(error) = self.secrets.clear_refresh_tokens().await {
            first_error.get_or_insert(error);
        }
        if let Err(error) = self.accounts.clear().await {
            first_error.get_or_insert(error);
        }

        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

fn account_from_profile(profile: rundrive_domain::UserProfile) -> AppResult<Account> {
    Ok(Account::new(
        profile.id().clone(),
        profile.display_name().to_string(),
    )?)
}
