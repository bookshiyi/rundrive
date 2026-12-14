use std::net::{Ipv4Addr, Ipv6Addr, TcpStream};
use std::time::Duration;

use rundrive_infrastructure::auth::loopback::LoopbackServer;

#[tokio::test]
async fn loopback_delivers_the_authorization_code_and_state() {
    let server = LoopbackServer::start().unwrap();
    let redirect = server.redirect_uri().to_string();
    assert!(redirect.starts_with("http://localhost:"));
    assert!(redirect.ends_with("/callback"));

    let request = tokio::spawn(async move {
        reqwest::get(format!("{redirect}?code=auth-code&state=csrf-state"))
            .await
            .unwrap()
    });

    let callback = server.wait(Duration::from_secs(5)).await.unwrap();
    assert_eq!(callback.code.as_deref(), Some("auth-code"));
    assert_eq!(callback.state.as_deref(), Some("csrf-state"));
    assert!(callback.error.is_none());

    let response = request.await.unwrap();
    assert!(response.status().is_success());
    let body = response.text().await.unwrap();
    assert!(body.contains("RunDrive"));
}

#[tokio::test]
async fn loopback_ignores_a_non_callback_request_and_keeps_waiting() {
    let server = LoopbackServer::start().unwrap();
    let redirect = server.redirect_uri().to_string();
    let origin = redirect.trim_end_matches("/callback").to_string();

    let request = tokio::spawn(async move {
        let favicon = reqwest::get(format!("{origin}/favicon.ico")).await.unwrap();
        let callback = reqwest::get(format!("{redirect}?code=auth-code&state=csrf-state"))
            .await
            .unwrap();
        (favicon, callback)
    });

    let callback = server.wait(Duration::from_secs(5)).await.unwrap();
    assert_eq!(callback.code.as_deref(), Some("auth-code"));
    assert_eq!(callback.state.as_deref(), Some("csrf-state"));

    let (favicon, callback_response) = request.await.unwrap();
    assert_eq!(favicon.status(), reqwest::StatusCode::NOT_FOUND);
    assert!(callback_response.status().is_success());
}

#[tokio::test]
async fn loopback_surfaces_denied_consent() {
    let server = LoopbackServer::start().unwrap();
    let redirect = server.redirect_uri().to_string();

    let request = tokio::spawn(async move {
        reqwest::get(format!(
            "{redirect}?error=access_denied&error_description=User+cancelled"
        ))
        .await
        .unwrap()
    });

    let callback = server.wait(Duration::from_secs(5)).await.unwrap();
    assert!(callback.code.is_none());
    assert_eq!(callback.error.as_deref(), Some("access_denied"));
    assert_eq!(
        callback.error_description.as_deref(),
        Some("User cancelled")
    );
    request.await.unwrap();
}

#[test]
fn loopback_listener_is_ipv4_loopback_only() {
    let server = LoopbackServer::start().unwrap();
    let redirect = url::Url::parse(server.redirect_uri()).unwrap();
    assert_eq!(redirect.host_str(), Some("localhost"));
    assert_eq!(redirect.path(), "/callback");
    let port = redirect.port().unwrap();

    assert!(
        TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_ok(),
        "the listener must accept 127.0.0.1"
    );
    assert!(
        TcpStream::connect((Ipv6Addr::LOCALHOST, port)).is_err(),
        "the listener must not bind ::1"
    );
}

#[tokio::test]
async fn loopback_binds_an_ephemeral_port() {
    let first = LoopbackServer::start().unwrap();
    let second = LoopbackServer::start().unwrap();
    assert_ne!(first.redirect_uri(), second.redirect_uri());
}
