use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use rundrive_application::{AccountStore, AppResult, AuthGateway, GraphGateway, SecretStore};
use rundrive_domain::{Account, AccountId, AppError, RefreshToken};
use rundrive_infrastructure::auth::TokenRefresher;
use rundrive_infrastructure::auth::oauth::{OAuthClient, OAuthConfig};
use rundrive_infrastructure::clock::SystemClock;
use rundrive_infrastructure::graph::GraphClient;
use rundrive_infrastructure::token::TokenManager;
use wiremock::matchers::{body_string_contains, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn token_manager() -> Arc<TokenManager> {
    Arc::new(TokenManager::new(Arc::new(SystemClock)))
}

fn oauth_config(server: &MockServer) -> OAuthConfig {
    OAuthConfig::with_authority("public-client-id", server.uri())
}

#[derive(Default)]
struct FakeSecrets {
    token: tokio::sync::Mutex<Option<(AccountId, RefreshToken)>>,
}

#[async_trait]
impl SecretStore for FakeSecrets {
    async fn save_refresh_token(
        &self,
        account_id: &AccountId,
        token: &RefreshToken,
    ) -> AppResult<()> {
        *self.token.lock().await = Some((account_id.clone(), token.clone()));
        Ok(())
    }

    async fn load_refresh_token(&self, account_id: &AccountId) -> AppResult<Option<RefreshToken>> {
        let guard = self.token.lock().await;
        Ok(guard
            .as_ref()
            .filter(|(stored, _)| stored == account_id)
            .map(|(_, token)| token.clone()))
    }

    async fn clear_refresh_tokens(&self) -> AppResult<()> {
        *self.token.lock().await = None;
        Ok(())
    }
}

#[derive(Default)]
struct FakeAccounts {
    account: tokio::sync::Mutex<Option<Account>>,
}

impl FakeAccounts {
    fn with_account(account: Account) -> Self {
        Self {
            account: tokio::sync::Mutex::new(Some(account)),
        }
    }
}

#[async_trait]
impl AccountStore for FakeAccounts {
    async fn load(&self) -> AppResult<Option<Account>> {
        Ok(self.account.lock().await.clone())
    }

    async fn save(&self, account: &Account) -> AppResult<()> {
        *self.account.lock().await = Some(account.clone());
        Ok(())
    }

    async fn clear(&self) -> AppResult<()> {
        *self.account.lock().await = None;
        Ok(())
    }
}

fn account() -> Account {
    Account::new(
        AccountId::new("account-1").unwrap(),
        "Ada Lovelace".to_string(),
    )
    .unwrap()
}

fn client(
    server: &MockServer,
    tokens: Arc<TokenManager>,
    secrets: Arc<FakeSecrets>,
    accounts: FakeAccounts,
) -> OAuthClient {
    OAuthClient::new(
        reqwest::Client::new(),
        tokens,
        oauth_config(server),
        secrets,
        Arc::new(accounts),
    )
}

fn default_client(server: &MockServer, tokens: Arc<TokenManager>) -> OAuthClient {
    client(
        server,
        tokens,
        Arc::new(FakeSecrets::default()),
        FakeAccounts::default(),
    )
}

#[test]
fn production_config_uses_the_embedded_personal_registration() {
    let config = OAuthConfig::production();
    assert_eq!(
        config.authorize_url(),
        "https://login.microsoftonline.com/consumers/oauth2/v2.0/authorize"
    );
    assert_eq!(
        config.token_url(),
        "https://login.microsoftonline.com/consumers/oauth2/v2.0/token"
    );
}

#[test]
fn authorization_url_uses_pkce_state_and_least_privilege_scopes() {
    let config = OAuthConfig::with_authority(
        "public-client-id",
        "https://login.microsoftonline.com/consumers",
    );
    let client = OAuthClient::new(
        reqwest::Client::new(),
        token_manager(),
        config,
        Arc::new(FakeSecrets::default()),
        Arc::new(FakeAccounts::default()),
    );
    let start = client
        .begin_authorization("http://localhost:4321/callback")
        .unwrap();

    let url = start.url;
    assert_eq!(url.host_str(), Some("login.microsoftonline.com"));
    assert_eq!(url.path(), "/consumers/oauth2/v2.0/authorize");

    let params: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(params.get("client_id").unwrap(), "public-client-id");
    assert_eq!(params.get("response_type").unwrap(), "code");
    assert_eq!(params.get("code_challenge_method").unwrap(), "S256");
    assert!(!params.get("code_challenge").unwrap().is_empty());
    assert_eq!(params.get("state").unwrap(), &start.state);
    assert_eq!(
        params.get("redirect_uri").unwrap(),
        "http://localhost:4321/callback"
    );
    let scope = params.get("scope").unwrap();
    assert!(scope.contains("Files.ReadWrite"));
    assert!(scope.contains("offline_access"));
    assert!(scope.contains("User.Read"));
    assert!(!url.as_str().contains("client_secret"));
}

#[tokio::test]
async fn restoring_a_session_exchanges_the_refresh_token_and_rotates_it() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth2/v2.0/token"))
        .and(header("content-type", "application/x-www-form-urlencoded"))
        .and(body_string_contains("grant_type=refresh_token"))
        .and(body_string_contains("refresh_token=refresh-1"))
        .and(body_string_contains("client_id=public-client-id"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "token_type": "Bearer",
            "access_token": "access-9",
            "expires_in": 3600,
            "refresh_token": "refresh-9",
            "scope": "Files.ReadWrite offline_access User.Read"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let tokens = token_manager();
    let client = default_client(&server, tokens.clone());
    client
        .restore(&RefreshToken::new("refresh-1").unwrap())
        .await
        .unwrap();

    assert_eq!(tokens.access_token().await.unwrap(), "access-9");
    assert_eq!(
        tokens.refresh_token().await.unwrap().expose_secret(),
        "refresh-9"
    );
}

#[tokio::test]
async fn a_refresh_response_without_a_new_refresh_token_keeps_the_old_one() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth2/v2.0/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "token_type": "Bearer",
            "access_token": "access-9",
            "expires_in": 3600
        })))
        .mount(&server)
        .await;

    let tokens = token_manager();
    let client = default_client(&server, tokens.clone());
    client
        .restore(&RefreshToken::new("refresh-1").unwrap())
        .await
        .unwrap();

    assert_eq!(
        tokens.refresh_token().await.unwrap().expose_secret(),
        "refresh-1"
    );
}

#[tokio::test]
async fn a_rotated_refresh_token_is_persisted_and_used_by_a_later_restore() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth2/v2.0/token"))
        .and(body_string_contains("refresh_token=refresh-1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "token_type": "Bearer",
            "access_token": "access-9",
            "expires_in": 3600,
            "refresh_token": "refresh-9"
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/oauth2/v2.0/token"))
        .and(body_string_contains("refresh_token=refresh-9"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "token_type": "Bearer",
            "access_token": "access-10",
            "expires_in": 3600,
            "refresh_token": "refresh-10"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let tokens = token_manager();
    let secrets = Arc::new(FakeSecrets::default());
    let account = account();
    let accounts = FakeAccounts::with_account(account.clone());
    let client = client(&server, tokens.clone(), secrets.clone(), accounts);

    client
        .restore(&RefreshToken::new("refresh-1").unwrap())
        .await
        .unwrap();
    assert_eq!(
        secrets
            .load_refresh_token(account.id())
            .await
            .unwrap()
            .unwrap()
            .expose_secret(),
        "refresh-9"
    );

    // Simulate a restart: the access token is gone and the caller reloads the
    // rotated token from Secret Service.
    tokens.clear().await;
    let stored = secrets
        .load_refresh_token(account.id())
        .await
        .unwrap()
        .unwrap();
    client.restore(&stored).await.unwrap();
    assert_eq!(
        tokens.refresh_token().await.unwrap().expose_secret(),
        "refresh-10"
    );
    assert_eq!(tokens.access_token().await.unwrap(), "access-10");
}

#[tokio::test]
async fn concurrent_restores_call_the_token_endpoint_once() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth2/v2.0/token"))
        .and(body_string_contains("refresh_token=refresh-1"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(Duration::from_millis(150))
                .set_body_json(serde_json::json!({
                    "token_type": "Bearer",
                    "access_token": "access-9",
                    "expires_in": 3600,
                    "refresh_token": "refresh-9"
                })),
        )
        .expect(1)
        .mount(&server)
        .await;

    let tokens = token_manager();
    let client = default_client(&server, tokens.clone());
    let refresh_token = RefreshToken::new("refresh-1").unwrap();

    let (first, second) = tokio::join!(
        client.restore(&refresh_token),
        client.restore(&refresh_token)
    );
    first.unwrap();
    second.unwrap();
    assert_eq!(
        tokens.refresh_token().await.unwrap().expose_secret(),
        "refresh-9"
    );
}

#[tokio::test]
async fn two_concurrent_401s_refresh_once_and_both_succeed() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/me"))
        .and(header("authorization", "Bearer access-1"))
        .respond_with(ResponseTemplate::new(401).set_body_json(serde_json::json!({
            "error": { "code": "InvalidAuthenticationToken", "message": "expired" }
        })))
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/me"))
        .and(header("authorization", "Bearer access-2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "account-1",
            "displayName": "Ada Lovelace"
        })))
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/oauth2/v2.0/token"))
        .and(body_string_contains("refresh_token=refresh-1"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(Duration::from_millis(200))
                .set_body_json(serde_json::json!({
                    "token_type": "Bearer",
                    "access_token": "access-2",
                    "expires_in": 3600,
                    "refresh_token": "refresh-2"
                })),
        )
        .expect(1)
        .mount(&server)
        .await;

    let tokens = token_manager();
    tokens
        .set_tokens(
            "access-1",
            Utc::now() + chrono::Duration::hours(1),
            Some(RefreshToken::new("refresh-1").unwrap()),
        )
        .await;
    let oauth = Arc::new(client(
        &server,
        tokens.clone(),
        Arc::new(FakeSecrets::default()),
        FakeAccounts::with_account(account()),
    ));
    let graph = GraphClient::new(reqwest::Client::new(), tokens, oauth, server.uri()).unwrap();

    let (first, second) = tokio::join!(graph.get_me(), graph.get_me());
    assert_eq!(first.unwrap().display_name(), "Ada Lovelace");
    assert_eq!(second.unwrap().display_name(), "Ada Lovelace");
}

#[tokio::test]
async fn invalid_grant_maps_to_auth_required() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth2/v2.0/token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({
            "error": "invalid_grant",
            "error_description": "AADSTS70000: refresh token expired"
        })))
        .mount(&server)
        .await;

    let client = default_client(&server, token_manager());
    let result = client
        .restore(&RefreshToken::new("refresh-1").unwrap())
        .await;

    assert_eq!(result, Err(AppError::AuthRequired));
}

#[tokio::test]
async fn invalid_client_is_a_configuration_error_not_a_sign_in_loop() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth2/v2.0/token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({
            "error": "invalid_client",
            "error_description": "AADSTS700016: application not found in the directory"
        })))
        .mount(&server)
        .await;

    let client = default_client(&server, token_manager());
    let result = client
        .restore(&RefreshToken::new("refresh-1").unwrap())
        .await;

    assert!(
        matches!(result, Err(AppError::Configuration(_))),
        "{result:?}"
    );
}

#[tokio::test]
async fn temporarily_unavailable_is_busy_not_auth_required() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth2/v2.0/token"))
        .respond_with(ResponseTemplate::new(503).set_body_json(serde_json::json!({
            "error": "temporarily_unavailable",
            "error_description": "AADSTS90033: The service is temporarily unavailable"
        })))
        .mount(&server)
        .await;

    let client = default_client(&server, token_manager());
    let result = client
        .restore(&RefreshToken::new("refresh-1").unwrap())
        .await;

    assert_eq!(
        result,
        Err(AppError::Busy {
            retry_after_secs: None
        })
    );
    assert!(!matches!(&result, Err(AppError::AuthRequired)));
}

#[tokio::test]
async fn a_503_with_an_unparseable_body_is_a_network_error_not_auth_required() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth2/v2.0/token"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;

    let client = default_client(&server, token_manager());
    let result = client
        .restore(&RefreshToken::new("refresh-1").unwrap())
        .await;

    assert!(matches!(result, Err(AppError::Network(_))), "{result:?}");
    assert!(!matches!(&result, Err(AppError::AuthRequired)));
}

#[tokio::test]
async fn token_manager_hides_expired_tokens_and_can_be_cleared() {
    let tokens = token_manager();
    tokens
        .set_tokens(
            "access-expired",
            Utc::now() - chrono::Duration::seconds(1),
            Some(RefreshToken::new("refresh-1").unwrap()),
        )
        .await;
    assert!(tokens.access_token().await.is_none());
    assert!(tokens.refresh_token().await.is_some());

    tokens
        .set_tokens("access-live", Utc::now() + chrono::Duration::hours(1), None)
        .await;
    assert_eq!(tokens.access_token().await.unwrap(), "access-live");
    assert!(tokens.refresh_token().await.is_none());

    tokens.clear().await;
    assert!(tokens.access_token().await.is_none());
}

#[tokio::test]
async fn persisting_the_current_token_writes_what_the_gateway_holds() {
    let server = MockServer::start().await;
    let tokens = token_manager();
    let secrets = Arc::new(FakeSecrets::default());
    let account = account();
    let accounts = FakeAccounts::with_account(account.clone());
    let client = client(&server, tokens.clone(), secrets.clone(), accounts);

    tokens
        .set_tokens(
            "access-1",
            Utc::now() + chrono::Duration::hours(1),
            Some(RefreshToken::new("refresh-current").unwrap()),
        )
        .await;

    client
        .complete_sign_in(&account, client.session_epoch())
        .await
        .unwrap();

    assert_eq!(
        secrets
            .load_refresh_token(account.id())
            .await
            .unwrap()
            .unwrap()
            .expose_secret(),
        "refresh-current"
    );
}

#[tokio::test]
async fn sign_out_prevents_a_late_refresh_from_resurrecting_the_session() {
    let server = MockServer::start().await;
    let tokens = token_manager();
    let secrets = Arc::new(FakeSecrets::default());
    let account = account();
    let accounts = FakeAccounts::with_account(account.clone());
    let client = client(&server, tokens.clone(), secrets, accounts);

    tokens
        .set_tokens(
            "access-1",
            Utc::now() + chrono::Duration::hours(1),
            Some(RefreshToken::new("refresh-1").unwrap()),
        )
        .await;
    client.sign_out().await.unwrap();

    // A request that read the token just before sign-out still holds it.
    tokens
        .set_tokens(
            "access-1",
            Utc::now() + chrono::Duration::hours(1),
            Some(RefreshToken::new("refresh-1").unwrap()),
        )
        .await;
    assert_eq!(
        client.refresh_access_token(None).await,
        Err(AppError::AuthRequired)
    );
    assert_eq!(
        client.complete_sign_in(&account, 0).await,
        Err(AppError::AuthRequired),
        "a late sign-in persistence must not write after sign-out"
    );
    assert!(
        server.received_requests().await.unwrap().is_empty(),
        "no token exchange may run after sign-out"
    );
}
