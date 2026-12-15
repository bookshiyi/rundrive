use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use rundrive_application::Clock;
use rundrive_domain::RefreshToken;
use tokio::sync::RwLock;

/// In-memory access token plus the refresh token needed to renew it.
///
/// Access tokens never touch disk. Refresh tokens are persisted by
/// `SecretStore`, not here.
pub struct TokenManager {
    clock: Arc<dyn Clock>,
    inner: RwLock<Option<TokenSet>>,
}

#[derive(Clone)]
struct TokenSet {
    access_token: String,
    expires_at: DateTime<Utc>,
    refresh_token: Option<RefreshToken>,
}

impl TokenManager {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            inner: RwLock::new(None),
        }
    }

    pub async fn set_tokens(
        &self,
        access_token: &str,
        expires_at: DateTime<Utc>,
        refresh_token: Option<RefreshToken>,
    ) {
        *self.inner.write().await = Some(TokenSet {
            access_token: access_token.to_string(),
            expires_at,
            refresh_token,
        });
    }

    /// Convenience for OAuth responses that provide `expires_in`.
    pub async fn set_token_response(
        &self,
        access_token: &str,
        expires_in: std::time::Duration,
        refresh_token: Option<RefreshToken>,
    ) {
        let expires_at = self.clock.now()
            + Duration::from_std(expires_in).unwrap_or_else(|error| {
                tracing::warn!(%error, "token expiry is out of range; using one hour");
                Duration::hours(1)
            });
        self.set_tokens(access_token, expires_at, refresh_token)
            .await;
    }

    /// Returns a token only when it is still valid with a small safety margin.
    pub async fn access_token(&self) -> Option<String> {
        let guard = self.inner.read().await;
        let tokens = guard.as_ref()?;
        let now = self.clock.now();
        if tokens.expires_at > now + Duration::seconds(30) {
            Some(tokens.access_token.clone())
        } else {
            None
        }
    }

    pub async fn refresh_token(&self) -> Option<RefreshToken> {
        self.inner
            .read()
            .await
            .as_ref()
            .and_then(|tokens| tokens.refresh_token.clone())
    }

    pub async fn expires_at(&self) -> Option<DateTime<Utc>> {
        self.inner
            .read()
            .await
            .as_ref()
            .map(|tokens| tokens.expires_at)
    }

    pub async fn clear(&self) {
        *self.inner.write().await = None;
    }
}

impl std::fmt::Debug for TokenManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TokenManager(<redacted>)")
    }
}
