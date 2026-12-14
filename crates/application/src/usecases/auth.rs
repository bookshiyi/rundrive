use std::sync::Arc;

use rundrive_domain::{Account, AccountType, AppError};

use crate::AppResult;
use crate::events::AppEvent;
use crate::ports::{AccountStore, AuthGateway, EventSink, GraphGateway, SecretStore};

/// Interactive browser sign-in followed by `/me` and credential persistence.
pub struct SignIn {
    auth: Arc<dyn AuthGateway>,
    graph: Arc<dyn GraphGateway>,
    secrets: Arc<dyn SecretStore>,
    accounts: Arc<dyn AccountStore>,
    events: Arc<dyn EventSink>,
}

impl SignIn {
    pub fn new(
        auth: Arc<dyn AuthGateway>,
        graph: Arc<dyn GraphGateway>,
        secrets: Arc<dyn SecretStore>,
        accounts: Arc<dyn AccountStore>,
        events: Arc<dyn EventSink>,
    ) -> Self {
        Self {
            auth,
            graph,
            secrets,
            accounts,
            events,
        }
    }

    pub async fn execute(&self) -> AppResult<Account> {
        let session = self.auth.sign_in().await?;
        let profile = self.graph.get_me().await?;
        let account = account_from_profile(profile)?;

        self.secrets
            .save_refresh_token(account.id(), &session.refresh_token)
            .await?;
        self.accounts.save(&account).await?;
        self.events.emit(AppEvent::SignedIn {
            account: account.clone(),
        });
        Ok(account)
    }
}

/// Restores a session from the JSON account store plus Secret Service.
pub struct RestoreSession {
    auth: Arc<dyn AuthGateway>,
    secrets: Arc<dyn SecretStore>,
    accounts: Arc<dyn AccountStore>,
    events: Arc<dyn EventSink>,
}

impl RestoreSession {
    pub fn new(
        auth: Arc<dyn AuthGateway>,
        secrets: Arc<dyn SecretStore>,
        accounts: Arc<dyn AccountStore>,
        events: Arc<dyn EventSink>,
    ) -> Self {
        Self {
            auth,
            secrets,
            accounts,
            events,
        }
    }

    /// Returns `None` when the user is not signed in. A stale account record
    /// whose secret is missing is cleared so the UI shows onboarding again.
    pub async fn execute(&self) -> AppResult<Option<Account>> {
        let Some(account) = self.accounts.load().await? else {
            return Ok(None);
        };
        let Some(refresh_token) = self.secrets.load_refresh_token(account.id()).await? else {
            self.accounts.clear().await?;
            return Ok(None);
        };

        let session = self.auth.restore(&refresh_token).await?;
        if session.refresh_token != refresh_token {
            self.secrets
                .save_refresh_token(account.id(), &session.refresh_token)
                .await?;
        }
        self.events.emit(AppEvent::SessionRestored {
            account: account.clone(),
        });
        Ok(Some(account))
    }
}

/// Clears the token, account metadata, and in-memory access token.
pub struct SignOut {
    auth: Arc<dyn AuthGateway>,
    secrets: Arc<dyn SecretStore>,
    accounts: Arc<dyn AccountStore>,
    events: Arc<dyn EventSink>,
}

impl SignOut {
    pub fn new(
        auth: Arc<dyn AuthGateway>,
        secrets: Arc<dyn SecretStore>,
        accounts: Arc<dyn AccountStore>,
        events: Arc<dyn EventSink>,
    ) -> Self {
        Self {
            auth,
            secrets,
            accounts,
            events,
        }
    }

    pub async fn execute(&self) -> AppResult<()> {
        let account = self.accounts.load().await?;
        let mut first_error = None;

        if let Some(account) = &account
            && let Err(error) = self.secrets.delete_refresh_token(account.id()).await
        {
            first_error = Some(error);
        }
        if let Err(error) = self.auth.sign_out().await {
            first_error.get_or_insert(error);
        }
        if let Err(error) = self.accounts.clear().await {
            first_error.get_or_insert(error);
        }

        self.events.emit(AppEvent::SignedOut);
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

fn account_from_profile(profile: rundrive_domain::UserProfile) -> AppResult<Account> {
    let account = Account::new(
        profile.id().clone(),
        profile.display_name().to_string(),
        AccountType::Personal,
        "consumers".to_string(),
    )?;
    if account.account_type() != AccountType::Personal {
        return Err(AppError::Other(
            "only personal accounts are supported".to_string(),
        ));
    }
    Ok(account)
}
