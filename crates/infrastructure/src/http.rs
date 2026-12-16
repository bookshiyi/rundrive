//! Shared HTTP client configuration.
//!
//! Requests deliberately have **no total wall-clock timeout**. A single Graph
//! download can legitimately stream for hours, so capping total request time
//! would abort healthy transfers. Instead the client bounds:
//!
//! * `connect_timeout` — the TCP/TLS handshake.
//! * `read_timeout` — the longest gap between two successful reads (an idle
//!   timeout). A stalled server still fails promptly, while a server that
//!   keeps sending bytes is never cut off by an arbitrary total limit.
//!
//! HTTPS is enforced so a redirect cannot downgrade a token-bearing or
//! pre-authenticated request to cleartext.
//!
//! Metadata requests are bounded by `read_timeout` per read as well; they
//! cannot hang silently forever because every stalled read fails.

use std::time::Duration;

/// Maximum time allowed for the TCP/TLS handshake.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// Maximum idle gap between network reads.
pub const READ_TIMEOUT: Duration = Duration::from_secs(60);

/// Builds the shared reqwest client used for Graph, OAuth, and downloads.
fn client_builder(user_agent: impl Into<String>) -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .user_agent(user_agent.into())
        .https_only(true)
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
}

/// Builds the shared reqwest client used for Graph, OAuth, and downloads.
pub fn build_client(user_agent: impl Into<String>) -> Result<reqwest::Client, reqwest::Error> {
    client_builder(user_agent).build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_client_can_be_built_without_a_total_timeout() {
        let client = build_client("RunDrive/test").expect("client builds");
        // `reqwest::Client` exposes no timeout getters, so the regression guard
        // lives in the streaming tests in `tests/graph_client.rs`: a body that
        // takes longer than the read timeout in total still completes.
        drop(client);
        assert_eq!(CONNECT_TIMEOUT, Duration::from_secs(30));
        assert_eq!(READ_TIMEOUT, Duration::from_secs(60));
    }

    #[tokio::test]
    async fn plain_http_is_rejected_before_a_connection_is_attempted() {
        let client = build_client("RunDrive/test").expect("client builds");
        let error = client
            .get("http://127.0.0.1:9/")
            .send()
            .await
            .expect_err("https_only must reject plain HTTP");
        assert!(error.is_builder(), "{error}");
    }
}
