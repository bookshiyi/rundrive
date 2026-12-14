use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use oauth2::basic::{BasicClient, BasicErrorResponse, BasicTokenResponse};
use oauth2::{
    AuthUrl, AuthorizationCode, ClientId, CsrfToken, EndpointNotSet, EndpointSet,
    PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, RequestTokenError, Scope, TokenResponse,
    TokenUrl,
};
use rundrive_application::{AccountStore, AppResult, AuthGateway, AuthSession, SecretStore};
use rundrive_domain::{AppError, RefreshToken};
use tokio::sync::Mutex;
use url::Url;

use crate::auth::{TokenRefresher, loopback::LoopbackServer};
use crate::config::Config;
use crate::token::TokenManager;

pub const SCOPES: [&str; 3] = ["Files.ReadWrite", "offline_access", "User.Read"];
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthConfig {
    client_id: String,
    authority: String,
    scopes: Vec<String>,
}

impl OAuthConfig {
    pub fn from_config(config: &Config) -> AppResult<Self> {
        let Some(client_id) = config.client_id() else {
            return Err(AppError::Configuration(
                "client id is not configured; set client_id in config.toml or RUNDRIVE_CLIENT_ID",
            ));
        };
        Ok(Self::from_parts(client_id, config.tenant()))
    }

    pub fn from_parts(client_id: impl Into<String>, tenant: &str) -> Self {
        Self {
            client_id: client_id.into(),
            authority: format!("https://login.microsoftonline.com/{tenant}"),
            scopes: SCOPES.iter().map(|scope| scope.to_string()).collect(),
        }
    }

    /// Test/advanced override for the authority base URL.
    pub fn with_authority(client_id: impl Into<String>, authority: impl Into<String>) -> Self {
        Self {
            client_id: client_id.into(),
            authority: authority.into(),
            scopes: SCOPES.iter().map(|scope| scope.to_string()).collect(),
        }
    }

    pub fn client_id(&self) -> &str {
        &self.client_id
    }

    pub fn authorize_url(&self) -> String {
        format!(
            "{}/oauth2/v2.0/authorize",
            self.authority.trim_end_matches('/')
        )
    }

    pub fn token_url(&self) -> String {
        format!("{}/oauth2/v2.0/token", self.authority.trim_end_matches('/'))
    }

    pub fn scopes(&self) -> &[String] {
        &self.scopes
    }
}

/// PKCE material for one sign-in attempt.
pub struct AuthorizationStart {
    pub url: Url,
    pub state: String,
    pub pkce_verifier: PkceCodeVerifier,
}

type ConfiguredClient =
    BasicClient<EndpointSet, EndpointNotSet, EndpointNotSet, EndpointNotSet, EndpointSet>;

/// Why an access token is being refreshed.
enum RefreshIntent<'a> {
    /// Startup/session restore: skip if any valid access token is installed.
    Restore,
    /// Graph rejected this access token with a 401: refresh unless a peer
    /// already installed a different token while this caller waited.
    RejectedBefore { access_token: Option<&'a str> },
}

pub struct OAuthClient {
    http: reqwest::Client,
    tokens: Arc<TokenManager>,
    config: OAuthConfig,
    secrets: Arc<dyn SecretStore>,
    accounts: Arc<dyn AccountStore>,
    /// Serializes refresh-token exchanges. Access tokens are rotated by the
    /// token endpoint and a refresh token is single-use, so two concurrent
    /// refreshes racing would persist whichever response landed last (or
    /// invalidate each other). Waiting tasks re-check the token afterwards and
    /// skip the network call entirely.
    refresh_lock: Mutex<()>,
}

impl OAuthClient {
    pub fn new(
        http: reqwest::Client,
        tokens: Arc<TokenManager>,
        config: OAuthConfig,
        secrets: Arc<dyn SecretStore>,
        accounts: Arc<dyn AccountStore>,
    ) -> Self {
        Self {
            http,
            tokens,
            config,
            secrets,
            accounts,
            refresh_lock: Mutex::new(()),
        }
    }

    /// Builds an Authorization Code + PKCE URL. Kept public so the flow can be
    /// exercised without opening a browser.
    pub fn begin_authorization(&self, redirect_uri: &str) -> AppResult<AuthorizationStart> {
        let client = self.basic_client(Some(redirect_uri))?;
        let (pkce_challenge, pkce_verifier) = PkceCodeChallenge::new_random_sha256();
        let scopes = self
            .config
            .scopes()
            .iter()
            .map(|scope| Scope::new(scope.clone()))
            .collect::<Vec<_>>();
        let (url, state) = client
            .authorize_url(CsrfToken::new_random)
            .add_scopes(scopes)
            .set_pkce_challenge(pkce_challenge)
            .url();
        Ok(AuthorizationStart {
            url,
            state: state.secret().clone(),
            pkce_verifier,
        })
    }

    /// Authorization Code + PKCE via the system browser and a loopback
    /// listener. Returns the refresh token that the caller persists.
    pub async fn sign_in(&self) -> AppResult<AuthSession> {
        let loopback = LoopbackServer::start()?;
        let redirect_uri = loopback.redirect_uri().to_string();
        let start = self.begin_authorization(&redirect_uri)?;

        open::that(start.url.as_str()).map_err(|error| {
            AppError::Other(format!("could not open the system browser: {error}"))
        })?;

        let callback = loopback.wait(SIGN_IN_TIMEOUT).await?;
        if let Some(error) = callback.error {
            tracing::warn!(
                error = %error,
                description = %callback.error_description.unwrap_or_default(),
                "OAuth authorization was not granted"
            );
            return Err(AppError::AuthRequired);
        }
        if callback.state.as_deref() != Some(start.state.as_str()) {
            tracing::warn!("OAuth state mismatch");
            return Err(AppError::AuthRequired);
        }
        let code = callback
            .code
            .ok_or_else(|| AppError::Protocol("authorization code missing".to_string()))?;

        let client = self.basic_client(Some(&redirect_uri))?;
        let response = client
            .exchange_code(AuthorizationCode::new(code))
            .set_pkce_verifier(start.pkce_verifier)
            .request_async(&self.http)
            .await
            .map_err(map_oauth_error)?;
        self.store_token_response(response).await
    }

    /// Refreshes an access token from a stored refresh token.
    ///
    /// Single-flight: concurrent callers serialize on `refresh_lock`, and a
    /// caller that finds an access token already installed by a peer skips the
    /// token endpoint. This is what keeps two 401-triggered refreshes down to
    /// one network exchange.
    pub async fn restore(&self, refresh_token: &RefreshToken) -> AppResult<AuthSession> {
        self.refresh(refresh_token, RefreshIntent::Restore).await
    }

    async fn refresh(
        &self,
        refresh_token: &RefreshToken,
        intent: RefreshIntent<'_>,
    ) -> AppResult<AuthSession> {
        let _guard = self.refresh_lock.lock().await;
        let current = self.tokens.access_token().await;
        let refreshed_by_peer = match intent {
            RefreshIntent::Restore => current.is_some(),
            // A 401 rejects the token that was actually sent. If the installed
            // token is still the same one, Graph's clock or revocation state
            // disagrees with ours and a refresh is required; if it changed, a
            // peer already resolved the rejection.
            RefreshIntent::RejectedBefore { access_token } => {
                current.is_some() && current.as_deref() != access_token
            }
        };
        if refreshed_by_peer {
            let current_refresh = self
                .tokens
                .refresh_token()
                .await
                .unwrap_or_else(|| refresh_token.clone());
            return Ok(AuthSession {
                refresh_token: current_refresh,
            });
        }

        self.exchange(refresh_token).await
    }

    async fn exchange(&self, refresh_token: &RefreshToken) -> AppResult<AuthSession> {
        let client = self.basic_client(None)?;
        let oauth_refresh = oauth2::RefreshToken::new(refresh_token.expose_secret().to_string());
        let response = client
            .exchange_refresh_token(&oauth_refresh)
            .request_async(&self.http)
            .await
            .map_err(map_oauth_error)?;

        let rotated = response
            .refresh_token()
            .map(|token| RefreshToken::new(token.secret().clone()))
            .transpose()?;
        let persisted = rotated.clone();
        let session = self
            .store_standard_response(response, rotated.unwrap_or_else(|| refresh_token.clone()))
            .await?;

        if let Some(rotated) = persisted
            && rotated != *refresh_token
        {
            self.persist_rotated_token(&rotated).await;
        }
        Ok(session)
    }

    /// Stores a rotated refresh token for the signed-in account. Failure to
    /// persist is logged rather than failing the refresh: the access token is
    /// already usable and the old token normally remains valid until rotation
    /// is acknowledged again.
    async fn persist_rotated_token(&self, refresh_token: &RefreshToken) {
        let account = match self.accounts.load().await {
            Ok(Some(account)) => account,
            Ok(None) => {
                tracing::debug!("no account record; not persisting the rotated refresh token");
                return;
            }
            Err(error) => {
                tracing::warn!(%error, "could not load the account to persist a refresh token");
                return;
            }
        };
        match self
            .secrets
            .save_refresh_token(account.id(), refresh_token)
            .await
        {
            Ok(()) => tracing::debug!("persisted a rotated refresh token"),
            Err(error) => {
                tracing::warn!(%error, "could not persist the rotated refresh token");
            }
        }
    }

    pub async fn sign_out(&self) -> AppResult<()> {
        self.tokens.clear().await;
        Ok(())
    }

    fn basic_client(&self, redirect_uri: Option<&str>) -> AppResult<ConfiguredClient> {
        let auth_url = AuthUrl::new(self.config.authorize_url())
            .map_err(|_| AppError::Configuration("invalid OAuth authorize URL"))?;
        let token_url = TokenUrl::new(self.config.token_url())
            .map_err(|_| AppError::Configuration("invalid OAuth token URL"))?;
        let mut client = BasicClient::new(ClientId::new(self.config.client_id.clone()))
            .set_auth_uri(auth_url)
            .set_token_uri(token_url);
        if let Some(redirect_uri) = redirect_uri {
            let redirect = RedirectUrl::new(redirect_uri.to_string())
                .map_err(|_| AppError::Configuration("invalid OAuth redirect URL"))?;
            client = client.set_redirect_uri(redirect);
        }
        Ok(client)
    }

    async fn store_token_response(&self, response: BasicTokenResponse) -> AppResult<AuthSession> {
        let refresh_token = response
            .refresh_token()
            .map(|token| RefreshToken::new(token.secret().clone()))
            .transpose()?
            .ok_or_else(|| {
                AppError::Protocol(
                    "token response did not include a refresh token; check the offline_access scope"
                        .to_string(),
                )
            })?;
        let expires_in = response
            .expires_in()
            .unwrap_or_else(|| Duration::from_secs(3600));
        self.tokens
            .set_token_response(
                response.access_token().secret(),
                expires_in,
                Some(refresh_token.clone()),
            )
            .await;
        Ok(AuthSession { refresh_token })
    }

    async fn store_standard_response(
        &self,
        response: BasicTokenResponse,
        refresh_token: RefreshToken,
    ) -> AppResult<AuthSession> {
        let expires_in = response
            .expires_in()
            .unwrap_or_else(|| Duration::from_secs(3600));
        self.tokens
            .set_token_response(
                response.access_token().secret(),
                expires_in,
                Some(refresh_token.clone()),
            )
            .await;
        Ok(AuthSession { refresh_token })
    }
}

#[async_trait]
impl AuthGateway for OAuthClient {
    async fn sign_in(&self) -> AppResult<AuthSession> {
        OAuthClient::sign_in(self).await
    }

    async fn restore(&self, refresh_token: &RefreshToken) -> AppResult<AuthSession> {
        OAuthClient::restore(self, refresh_token).await
    }

    async fn sign_out(&self) -> AppResult<()> {
        OAuthClient::sign_out(self).await
    }
}

#[async_trait]
impl TokenRefresher for OAuthClient {
    async fn refresh_access_token(&self, rejected_access_token: Option<&str>) -> AppResult<()> {
        let refresh_token = self
            .tokens
            .refresh_token()
            .await
            .ok_or(AppError::AuthRequired)?;
        self.refresh(
            &refresh_token,
            RefreshIntent::RejectedBefore {
                access_token: rejected_access_token,
            },
        )
        .await?;
        Ok(())
    }
}

/// OAuth error codes that mean the stored grant is unusable and the user has
/// to sign in again.
const AUTH_ERROR_CODES: [&str; 9] = [
    "invalid_request",
    "invalid_client",
    "invalid_grant",
    "invalid_scope",
    "unauthorized_client",
    "unsupported_grant_type",
    "consent_required",
    "interaction_required",
    "login_required",
];

/// OAuth error codes that describe a temporarily unavailable authorization
/// server rather than a broken grant.
const TRANSIENT_ERROR_CODES: [&str; 4] = [
    "temporarily_unavailable",
    "server_error",
    "slow_down",
    "request_timeout",
];

fn map_oauth_error<RE>(error: RequestTokenError<RE, BasicErrorResponse>) -> AppError
where
    RE: std::error::Error + 'static,
{
    match error {
        RequestTokenError::ServerResponse(response) => {
            let code = response.error().as_ref();
            tracing::warn!(error_code = %code, "OAuth token endpoint rejected the request");
            if AUTH_ERROR_CODES.contains(&code) {
                AppError::AuthRequired
            } else if TRANSIENT_ERROR_CODES.contains(&code) {
                AppError::Busy {
                    retry_after_secs: None,
                }
            } else {
                AppError::Protocol(format!("OAuth token endpoint returned error {code:?}"))
            }
        }
        RequestTokenError::Request(error) => AppError::Network(error.to_string()),
        // A 5xx with an empty or HTML body lands here because the status code
        // is not exposed by the `oauth2` crate. Treat it as a transient server
        // failure rather than asking the user to sign in again.
        RequestTokenError::Parse(_, _) => {
            AppError::Network("could not parse the OAuth token response".to_string())
        }
        RequestTokenError::Other(message) => {
            if message.contains("empty error response")
                || message.contains("unexpected response Content-Type")
            {
                AppError::Network(format!(
                    "OAuth token endpoint returned no usable response: {message}"
                ))
            } else {
                AppError::Protocol(message)
            }
        }
    }
}
