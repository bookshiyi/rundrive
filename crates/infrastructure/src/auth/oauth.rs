use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use oauth2::basic::{BasicClient, BasicTokenResponse};
use oauth2::{
    AuthUrl, AuthorizationCode, ClientId, CsrfToken, EndpointNotSet, EndpointSet,
    PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, RequestTokenError, Scope, TokenResponse,
    TokenUrl,
};
use rundrive_application::{AppResult, AuthGateway, AuthSession};
use rundrive_domain::{AppError, RefreshToken};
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

pub struct OAuthClient {
    http: reqwest::Client,
    tokens: Arc<TokenManager>,
    config: OAuthConfig,
}

impl OAuthClient {
    pub fn new(http: reqwest::Client, tokens: Arc<TokenManager>, config: OAuthConfig) -> Self {
        Self {
            http,
            tokens,
            config,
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
    pub async fn restore(&self, refresh_token: &RefreshToken) -> AppResult<AuthSession> {
        let client = self.basic_client(None)?;
        let oauth_refresh = oauth2::RefreshToken::new(refresh_token.expose_secret().to_string());
        let response = client
            .exchange_refresh_token(&oauth_refresh)
            .request_async(&self.http)
            .await
            .map_err(map_oauth_error)?;

        let rotated = match response.refresh_token() {
            Some(token) => Some(RefreshToken::new(token.secret().clone())?),
            None => None,
        };
        self.store_standard_response(response, rotated.unwrap_or_else(|| refresh_token.clone()))
            .await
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
    async fn refresh_access_token(&self) -> AppResult<()> {
        let refresh_token = self
            .tokens
            .refresh_token()
            .await
            .ok_or(AppError::AuthRequired)?;
        self.restore(&refresh_token).await?;
        Ok(())
    }
}

fn map_oauth_error<RE, T>(error: RequestTokenError<RE, T>) -> AppError
where
    RE: std::error::Error + 'static,
    T: oauth2::ErrorResponse + 'static,
{
    match error {
        RequestTokenError::ServerResponse(response) => {
            tracing::warn!(error = %response, "OAuth token endpoint rejected the request");
            AppError::AuthRequired
        }
        RequestTokenError::Request(error) => AppError::Network(error.to_string()),
        RequestTokenError::Parse(_, _) => {
            AppError::Protocol("could not parse the OAuth token response".to_string())
        }
        RequestTokenError::Other(message) => AppError::Protocol(message),
    }
}
