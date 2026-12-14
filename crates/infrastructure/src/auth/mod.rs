use async_trait::async_trait;
use rundrive_application::AppResult;

pub mod loopback;
pub mod oauth;

pub use loopback::{LoopbackCallback, LoopbackServer};
pub use oauth::{AuthorizationStart, OAuthClient, OAuthConfig, SCOPES};

/// Refreshes the in-memory access token from the stored refresh token.
///
/// Kept separate from `AuthGateway` so the Graph client can depend only on the
/// small operation it needs and tests can substitute a fake.
#[async_trait]
pub trait TokenRefresher: Send + Sync {
    async fn refresh_access_token(&self) -> AppResult<()>;
}
