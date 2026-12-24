use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use oauth2::basic::{BasicClient, BasicErrorResponse, BasicTokenResponse};
use oauth2::{
    AuthUrl, AuthorizationCode, ClientId, CsrfToken, EndpointNotSet, EndpointSet,
    PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, RequestTokenError, Scope, TokenResponse,
    TokenUrl,
};
use rundrive_application::{AccountStore, AppResult, AuthGateway, SecretStore};
use rundrive_domain::{Account, AppError, RefreshToken};
use tokio::sync::Mutex;
use url::Url;

use crate::auth::{TokenRefresher, loopback::LoopbackServer};
use crate::token::TokenManager;

pub const SCOPES: [&str; 3] = ["Files.ReadWrite", "offline_access", "User.Read"];
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(300);

/// The application registration compiled into the binary.
///
/// This is source configuration, not user configuration: the packaged app never
/// reads a client id from the environment or the user's config directory.
const APP_CONFIG: &str = include_str!("../../../../config/app.toml");

#[derive(Debug, serde::Deserialize)]
struct AppConfigFile {
    client_id: String,
    tenant: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthConfig {
    client_id: String,
    authority: String,
    scopes: Vec<String>,
}

impl OAuthConfig {
    /// The fixed configuration used by the shipped application.
    pub fn production() -> Self {
        let file: AppConfigFile = toml::from_str(APP_CONFIG).expect("config/app.toml is valid");
        assert!(
            !file.client_id.trim().is_empty(),
            "config/app.toml must define a client id"
        );
        Self::with_authority(
            file.client_id,
            format!("https://login.microsoftonline.com/{}", file.tenant),
        )
    }

    /// Test override for the authority base URL.
    pub fn with_authority(client_id: impl Into<String>, authority: impl Into<String>) -> Self {
        Self {
            client_id: client_id.into(),
            authority: authority.into(),
            scopes: SCOPES.iter().map(|scope| scope.to_string()).collect(),
        }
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
    /// Set by sign-out while holding `refresh_lock`. A refresh that was already
    /// waiting must not resurrect credentials after the session ended.
    signed_out: AtomicBool,
    /// Incremented by sign-out so a sign-in that was already exchanging its
    /// code cannot install tokens after the session ended.
    session_epoch: AtomicU64,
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
            signed_out: AtomicBool::new(false),
            session_epoch: AtomicU64::new(0),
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
    /// listener. The gateway holds the tokens; the caller completes sign-in
    /// with the account it discovers next.
    pub async fn sign_in(&self) -> AppResult<u64> {
        let session_epoch = self.session_epoch.fetch_add(1, Ordering::AcqRel) + 1;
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
        let access_token = response.access_token().secret().to_string();
        self.install_signed_in_tokens(session_epoch, &access_token, expires_in, refresh_token)
            .await?;
        Ok(session_epoch)
    }

    /// Current session generation. Sign-in and sign-out advance it.
    pub fn session_epoch(&self) -> u64 {
        self.session_epoch.load(Ordering::Acquire)
    }

    /// Installs tokens from a completed interactive sign-in unless a sign-out
    /// happened while the browser flow was in progress.
    async fn install_signed_in_tokens(
        &self,
        session_epoch: u64,
        access_token: &str,
        expires_in: Duration,
        refresh_token: RefreshToken,
    ) -> AppResult<()> {
        let _guard = self.refresh_lock.lock().await;
        if self.session_epoch.load(Ordering::Acquire) != session_epoch {
            return Err(AppError::AuthRequired);
        }
        self.tokens
            .set_token_response(access_token, expires_in, Some(refresh_token))
            .await;
        self.signed_out.store(false, Ordering::Release);
        Ok(())
    }

    /// Refreshes an access token from a stored refresh token.
    ///
    /// Single-flight: concurrent callers serialize on `refresh_lock`, and a
    /// caller that finds an access token already installed by a peer skips the
    /// token endpoint. This is what keeps two 401-triggered refreshes down to
    /// one network exchange. A rotated refresh token is persisted here, so the
    /// caller only needs the account metadata.
    pub async fn restore(&self, refresh_token: &RefreshToken) -> AppResult<()> {
        self.refresh(refresh_token, RefreshIntent::Restore).await
    }

    async fn refresh(
        &self,
        refresh_token: &RefreshToken,
        intent: RefreshIntent<'_>,
    ) -> AppResult<()> {
        let _guard = self.refresh_lock.lock().await;
        if self.signed_out.load(Ordering::Acquire) {
            // sign-out won the race; never exchange or persist after it.
            return Err(AppError::AuthRequired);
        }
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
            return Ok(());
        }

        self.exchange(refresh_token).await
    }

    async fn exchange(&self, refresh_token: &RefreshToken) -> AppResult<()> {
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
        self.install_response(response, rotated.unwrap_or_else(|| refresh_token.clone()))
            .await?;

        if let Some(rotated) = persisted
            && rotated != *refresh_token
        {
            self.persist_rotated_token(&rotated).await;
        }
        Ok(())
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

    /// Saves the account metadata and the current refresh token together.
    ///
    /// Called after the sign-in flow discovers the account, so it writes the
    /// token that survived any rotation during `/me`. Sign-out advances the
    /// session epoch under `refresh_lock`, so a late completion is rejected
    /// rather than resurrecting credentials or writing across a new session.
    async fn complete_sign_in(&self, account: &Account, expected_epoch: u64) -> AppResult<()> {
        let _guard = self.refresh_lock.lock().await;
        if self.signed_out.load(Ordering::Acquire)
            || self.session_epoch.load(Ordering::Acquire) != expected_epoch
        {
            return Err(AppError::AuthRequired);
        }
        let refresh_token = self
            .tokens
            .refresh_token()
            .await
            .ok_or(AppError::AuthRequired)?;
        self.accounts.save(account).await?;
        self.secrets
            .save_refresh_token(account.id(), &refresh_token)
            .await
    }

    pub async fn sign_out(&self) -> AppResult<()> {
        let _guard = self.refresh_lock.lock().await;
        self.signed_out.store(true, Ordering::Release);
        self.session_epoch.fetch_add(1, Ordering::AcqRel);
        self.tokens.clear().await;
        Ok(())
    }

    fn basic_client(&self, redirect_uri: Option<&str>) -> AppResult<ConfiguredClient> {
        let auth_url = AuthUrl::new(self.config.authorize_url())
            .map_err(|_| AppError::Configuration("invalid OAuth authorize URL".to_string()))?;
        let token_url = TokenUrl::new(self.config.token_url())
            .map_err(|_| AppError::Configuration("invalid OAuth token URL".to_string()))?;
        let mut client = BasicClient::new(ClientId::new(self.config.client_id.clone()))
            .set_auth_uri(auth_url)
            .set_token_uri(token_url);
        if let Some(redirect_uri) = redirect_uri {
            let redirect = RedirectUrl::new(redirect_uri.to_string())
                .map_err(|_| AppError::Configuration("invalid OAuth redirect URL".to_string()))?;
            client = client.set_redirect_uri(redirect);
        }
        Ok(client)
    }

    async fn install_response(
        &self,
        response: BasicTokenResponse,
        refresh_token: RefreshToken,
    ) -> AppResult<()> {
        let expires_in = response
            .expires_in()
            .unwrap_or_else(|| Duration::from_secs(3600));
        self.tokens
            .set_token_response(
                response.access_token().secret(),
                expires_in,
                Some(refresh_token),
            )
            .await;
        Ok(())
    }
}

#[async_trait]
impl AuthGateway for OAuthClient {
    async fn sign_in(&self) -> AppResult<u64> {
        OAuthClient::sign_in(self).await
    }

    fn session_epoch(&self) -> u64 {
        OAuthClient::session_epoch(self)
    }

    async fn restore(&self, refresh_token: &RefreshToken) -> AppResult<()> {
        OAuthClient::restore(self, refresh_token).await
    }

    async fn complete_sign_in(&self, account: &Account, session_epoch: u64) -> AppResult<()> {
        OAuthClient::complete_sign_in(self, account, session_epoch).await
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
const AUTH_ERROR_CODES: [&str; 5] = [
    "invalid_grant",
    "unauthorized_client",
    "consent_required",
    "interaction_required",
    "login_required",
];

/// OAuth error codes caused by how this build is registered or configured.
/// Retrying sign-in cannot fix them, so they must not surface as "sign in
/// required".
const CONFIGURATION_ERROR_CODES: [&str; 4] = [
    "invalid_request",
    "invalid_client",
    "invalid_scope",
    "unsupported_grant_type",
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
            } else if CONFIGURATION_ERROR_CODES.contains(&code) {
                AppError::Configuration(format!(
                    "Microsoft rejected the app registration or request ({code})"
                ))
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
        RequestTokenError::Other(message) => AppError::Network(format!(
            "OAuth token endpoint returned no usable response: {message}"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rundrive_domain::{Account, AccountId};

    #[derive(Default)]
    struct NoopSecrets;

    #[async_trait]
    impl SecretStore for NoopSecrets {
        async fn save_refresh_token(
            &self,
            _account_id: &AccountId,
            _token: &RefreshToken,
        ) -> AppResult<()> {
            Ok(())
        }

        async fn load_refresh_token(
            &self,
            _account_id: &AccountId,
        ) -> AppResult<Option<RefreshToken>> {
            Ok(None)
        }

        async fn clear_refresh_tokens(&self) -> AppResult<()> {
            Ok(())
        }
    }

    #[derive(Default)]
    struct NoopAccounts;

    #[async_trait]
    impl AccountStore for NoopAccounts {
        async fn load(&self) -> AppResult<Option<Account>> {
            Ok(None)
        }

        async fn save(&self, _account: &Account) -> AppResult<()> {
            Ok(())
        }

        async fn clear(&self) -> AppResult<()> {
            Ok(())
        }
    }

    fn test_client(tokens: Arc<TokenManager>) -> OAuthClient {
        OAuthClient::new(
            reqwest::Client::new(),
            tokens,
            OAuthConfig::with_authority("client-id", "https://example.invalid"),
            Arc::new(NoopSecrets),
            Arc::new(NoopAccounts),
        )
    }

    fn token_manager() -> Arc<TokenManager> {
        Arc::new(TokenManager::new(Arc::new(crate::clock::SystemClock)))
    }

    #[tokio::test]
    async fn sign_out_during_sign_in_discards_late_tokens() {
        let tokens = token_manager();
        let client = test_client(tokens.clone());
        let epoch = client.session_epoch.load(Ordering::Acquire);

        client.sign_out().await.unwrap();
        let result = client
            .install_signed_in_tokens(
                epoch,
                "access",
                Duration::from_secs(60),
                RefreshToken::new("refresh").unwrap(),
            )
            .await;

        assert_eq!(result, Err(AppError::AuthRequired));
        assert!(tokens.access_token().await.is_none());
    }

    #[tokio::test]
    async fn complete_sign_in_rejects_a_stale_epoch() {
        let tokens = token_manager();
        tokens
            .set_tokens(
                "access",
                chrono::Utc::now() + chrono::Duration::hours(1),
                Some(RefreshToken::new("refresh").unwrap()),
            )
            .await;
        let client = test_client(tokens);
        let account = Account::new(AccountId::new("account-1").unwrap(), "Ada".into()).unwrap();
        let stale = client.session_epoch();
        client.sign_out().await.unwrap();

        assert_eq!(
            client.complete_sign_in(&account, stale).await,
            Err(AppError::AuthRequired)
        );
    }

    #[tokio::test]
    async fn sign_in_after_sign_out_installs_tokens_and_reopens_refresh() {
        let tokens = token_manager();
        let client = test_client(tokens.clone());
        client.sign_out().await.unwrap();
        let epoch = client.session_epoch.load(Ordering::Acquire);

        client
            .install_signed_in_tokens(
                epoch,
                "access",
                Duration::from_secs(60),
                RefreshToken::new("refresh").unwrap(),
            )
            .await
            .unwrap();

        assert!(tokens.access_token().await.is_some());
        assert!(!client.signed_out.load(Ordering::Acquire));
    }
}
