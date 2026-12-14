use std::sync::Arc;

use chrono::Utc;
use rundrive_domain::{AppError, RefreshToken};
use rundrive_infrastructure::auth::oauth::{OAuthClient, OAuthConfig};
use rundrive_infrastructure::clock::SystemClock;
use rundrive_infrastructure::token::TokenManager;
use wiremock::matchers::{body_string_contains, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn token_manager() -> Arc<TokenManager> {
    Arc::new(TokenManager::new(Arc::new(SystemClock)))
}

fn oauth_config(server: &MockServer) -> OAuthConfig {
    OAuthConfig::with_authority("public-client-id", server.uri())
}

#[test]
fn authorization_url_uses_pkce_state_and_least_privilege_scopes() {
    let config = OAuthConfig::from_parts("public-client-id", "consumers");
    let client = OAuthClient::new(reqwest::Client::new(), token_manager(), config);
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

#[test]
fn oauth_config_requires_a_client_id() {
    let result = OAuthConfig::from_config(
        &rundrive_infrastructure::config::Config::from_toml_str("").unwrap(),
    );
    assert_eq!(
        result.err(),
        Some(AppError::Configuration(
            "client id is not configured; set client_id in config.toml or RUNDRIVE_CLIENT_ID"
        ))
    );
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
    let client = OAuthClient::new(
        reqwest::Client::new(),
        tokens.clone(),
        oauth_config(&server),
    );
    let session = client
        .restore(&RefreshToken::new("refresh-1").unwrap())
        .await
        .unwrap();

    assert_eq!(session.refresh_token.expose_secret(), "refresh-9");
    assert_eq!(tokens.access_token().await.unwrap(), "access-9");
    assert_eq!(
        tokens.refresh_token().await.unwrap().expose_secret(),
        "refresh-9"
    );
    assert!(tokens.expires_at().await.unwrap() > Utc::now());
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
    let client = OAuthClient::new(reqwest::Client::new(), tokens, oauth_config(&server));
    let session = client
        .restore(&RefreshToken::new("refresh-1").unwrap())
        .await
        .unwrap();

    assert_eq!(session.refresh_token.expose_secret(), "refresh-1");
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

    let client = OAuthClient::new(
        reqwest::Client::new(),
        token_manager(),
        oauth_config(&server),
    );
    let result = client
        .restore(&RefreshToken::new("refresh-1").unwrap())
        .await;

    assert_eq!(result, Err(AppError::AuthRequired));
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
    assert!(tokens.expires_at().await.is_none());
}
