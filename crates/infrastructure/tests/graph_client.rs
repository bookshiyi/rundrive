use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use chrono::Utc;
use rundrive_application::{AppResult, CancelToken, ChunkOutcome, DownloadSink, GraphGateway};
use rundrive_domain::{AppError, DriveId, ItemId, ItemName, RefreshToken};
use rundrive_infrastructure::auth::TokenRefresher;
use rundrive_infrastructure::graph::GraphClient;
use rundrive_infrastructure::token::TokenManager;
use wiremock::matchers::{body_json, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

struct RecordingSink {
    bytes: Vec<u8>,
    finished: bool,
    aborted: bool,
}

impl DownloadSink for RecordingSink {
    fn write_chunk(&mut self, chunk: &[u8]) -> AppResult<()> {
        self.bytes.extend_from_slice(chunk);
        Ok(())
    }

    fn finish(&mut self) -> AppResult<()> {
        self.finished = true;
        Ok(())
    }

    fn abort(&mut self) {
        self.aborted = true;
    }
}

struct FakeRefresher {
    tokens: Arc<TokenManager>,
    calls: AtomicUsize,
    new_access_token: String,
}

impl FakeRefresher {
    fn new(tokens: Arc<TokenManager>, new_access_token: &str) -> Self {
        Self {
            tokens,
            calls: AtomicUsize::new(0),
            new_access_token: new_access_token.to_string(),
        }
    }
}

#[async_trait]
impl TokenRefresher for FakeRefresher {
    async fn refresh_access_token(&self) -> AppResult<()> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.tokens
            .set_tokens(
                &self.new_access_token,
                Utc::now() + chrono::Duration::hours(1),
                Some(RefreshToken::new("refresh-2").unwrap()),
            )
            .await;
        Ok(())
    }
}

async fn test_client(server: &MockServer) -> (GraphClient, Arc<FakeRefresher>, Arc<TokenManager>) {
    let tokens = Arc::new(TokenManager::new(Arc::new(
        rundrive_infrastructure::clock::SystemClock,
    )));
    tokens
        .set_tokens(
            "access-1",
            Utc::now() + chrono::Duration::hours(1),
            Some(RefreshToken::new("refresh-1").unwrap()),
        )
        .await;
    let refresher = Arc::new(FakeRefresher::new(tokens.clone(), "access-2"));
    let client = GraphClient::new(
        reqwest::Client::new(),
        tokens.clone(),
        refresher.clone(),
        server.uri(),
    );
    (client, refresher, tokens)
}

fn item_json(id: &str, name: &str, folder: bool) -> serde_json::Value {
    let mut value = serde_json::json!({
        "id": id,
        "name": name,
        "size": if folder { 0 } else { 12 },
        "lastModifiedDateTime": "2026-12-13T12:00:00Z",
        "eTag": "etag-1",
        "cTag": "ctag-1",
        "parentReference": { "id": "root" },
        "webUrl": "https://onedrive.example/item"
    });
    if folder {
        value["folder"] = serde_json::json!({ "childCount": 2 });
    } else {
        value["file"] = serde_json::json!({ "mimeType": "application/pdf" });
    }
    value
}

#[tokio::test]
async fn get_me_parses_the_profile_and_sends_a_bearer_token() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/me"))
        .and(query_param("$select", "id,displayName,userPrincipalName"))
        .and(header("authorization", "Bearer access-1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "account-1",
            "displayName": "Ada Lovelace",
            "userPrincipalName": "ada@example.com"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let profile = client.get_me().await.unwrap();

    assert_eq!(profile.id().as_str(), "account-1");
    assert_eq!(profile.display_name(), "Ada Lovelace");
    assert_eq!(profile.user_principal_name(), Some("ada@example.com"));
}

#[tokio::test]
async fn get_default_drive_maps_the_quota_and_root_item() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/me/drive"))
        .and(query_param("$select", "id,driveType,quota,owner"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "drive-1",
            "driveType": "personal",
            "quota": { "total": 1000, "used": 250, "remaining": 750 }
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/me/drive/root"))
        .and(query_param("$select", "id"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "root-item-1"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let drive = client.get_default_drive().await.unwrap();

    assert_eq!(drive.id().as_str(), "drive-1");
    assert_eq!(drive.drive_type(), "personal");
    assert_eq!(drive.root_item_id().as_str(), "root-item-1");
    assert_eq!(drive.quota().unwrap().total, 1000);
    assert_eq!(drive.quota().unwrap().used, 250);
}

#[tokio::test]
async fn root_item_id_is_parsed_and_returned_without_a_quota() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/me/drive"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "drive-1",
            "driveType": "personal"
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/me/drive/root"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "root-item-2"
        })))
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let drive = client.get_default_drive().await.unwrap();

    assert_eq!(drive.root_item_id().as_str(), "root-item-2");
    assert!(drive.quota().is_none());
}

#[tokio::test]
async fn root_children_are_paginated_and_mapped_to_domain_items() {
    let server = MockServer::start().await;
    let next_link = format!("{}/next-page", server.uri());
    Mock::given(method("GET"))
        .and(path("/me/drive/root/children"))
        .and(query_param("$top", "200"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "value": [
                item_json("folder-1", "Documents", true),
                item_json("file-1", "report.pdf", false)
            ],
            "@odata.nextLink": next_link
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/next-page"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "value": [ item_json("file-2", "second.pdf", false) ]
        })))
        .expect(1)
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let page = client
        .list_children(rundrive_application::ListChildrenRequest {
            drive_id: DriveId::new("drive-1").unwrap(),
            folder_id: None,
            page: None,
        })
        .await
        .unwrap();

    assert_eq!(page.items().len(), 2);
    assert_eq!(page.items()[0].name(), "Documents");
    assert!(page.items()[0].is_folder());
    assert_eq!(page.items()[1].size(), 12);
    assert_eq!(page.next_page_token().unwrap().as_str(), next_link);

    let second = client
        .list_children(rundrive_application::ListChildrenRequest {
            drive_id: DriveId::new("drive-1").unwrap(),
            folder_id: None,
            page: page.next_page_token().cloned(),
        })
        .await
        .unwrap();
    assert_eq!(second.items()[0].name(), "second.pdf");
    assert!(!second.has_more());
}

#[tokio::test]
async fn item_children_uses_the_folder_scoped_endpoint() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/me/drive/items/folder-1/children"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "value": []
        })))
        .expect(1)
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let page = client
        .list_children(rundrive_application::ListChildrenRequest {
            drive_id: DriveId::new("drive-1").unwrap(),
            folder_id: Some(ItemId::new("folder-1").unwrap()),
            page: None,
        })
        .await
        .unwrap();
    assert!(page.items().is_empty());
}

#[tokio::test]
async fn a_401_refreshes_once_and_retries_with_the_new_token() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/me"))
        .and(header("authorization", "Bearer access-1"))
        .respond_with(ResponseTemplate::new(401).set_body_json(serde_json::json!({
            "error": { "code": "InvalidAuthenticationToken", "message": "expired" }
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/me"))
        .and(header("authorization", "Bearer access-2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "account-1",
            "displayName": "Ada Lovelace"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let (client, refresher, tokens) = test_client(&server).await;
    let profile = client.get_me().await.unwrap();

    assert_eq!(profile.display_name(), "Ada Lovelace");
    assert_eq!(refresher.calls.load(Ordering::SeqCst), 1);
    assert_eq!(tokens.access_token().await.unwrap(), "access-2");
}

#[tokio::test]
async fn a_second_401_maps_to_auth_required_without_looping() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/me"))
        .respond_with(ResponseTemplate::new(401).set_body_json(serde_json::json!({
            "error": { "code": "InvalidAuthenticationToken", "message": "expired" }
        })))
        .expect(2)
        .mount(&server)
        .await;

    let (client, refresher, _) = test_client(&server).await;
    let result = client.get_me().await;

    assert_eq!(result, Err(AppError::AuthRequired));
    assert_eq!(refresher.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_429_maps_to_busy_with_retry_after() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/me"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("Retry-After", "7")
                .set_body_json(serde_json::json!({
                    "error": { "code": "activityLimitReached", "message": "slow down" }
                })),
        )
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let result = client.get_me().await;

    assert_eq!(
        result,
        Err(AppError::Busy {
            retry_after_secs: Some(7)
        })
    );
}

#[tokio::test]
async fn a_503_without_retry_after_maps_to_busy() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/me"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    assert_eq!(
        client.get_me().await,
        Err(AppError::Busy {
            retry_after_secs: None
        })
    );
}

#[tokio::test]
async fn status_codes_map_to_typed_errors() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/me"))
        .respond_with(ResponseTemplate::new(403))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/me/drive"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/me/drive/items/folder-1/children"))
        .respond_with(ResponseTemplate::new(507))
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    assert!(matches!(
        client.get_me().await,
        Err(AppError::PermissionDenied(_))
    ));
    assert!(matches!(
        client.get_default_drive().await,
        Err(AppError::NotFound(_))
    ));
    assert_eq!(
        client
            .create_folder(
                &DriveId::new("drive-1").unwrap(),
                &ItemId::new("folder-1").unwrap(),
                &ItemName::new("Reports").unwrap(),
            )
            .await,
        Err(AppError::QuotaExceeded)
    );
}

#[tokio::test]
async fn simple_upload_puts_the_content_and_parses_the_item() {
    let server = MockServer::start().await;
    Mock::given(method("PUT"))
        .and(path("/me/drive/items/folder-1:/hello%20world.txt:/content"))
        .and(header("authorization", "Bearer access-1"))
        .and(header("content-type", "application/octet-stream"))
        .respond_with(ResponseTemplate::new(201).set_body_json(item_json(
            "file-1",
            "hello world.txt",
            false,
        )))
        .expect(1)
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let item = client
        .upload_small(
            &DriveId::new("drive-1").unwrap(),
            &ItemId::new("folder-1").unwrap(),
            &ItemName::new("hello world.txt").unwrap(),
            b"hello".to_vec(),
        )
        .await
        .unwrap();

    assert_eq!(item.id().as_str(), "file-1");
    assert_eq!(item.name(), "hello world.txt");
    assert!(!item.is_folder());
}

#[tokio::test]
async fn create_upload_session_posts_the_item_metadata() {
    let server = MockServer::start().await;
    let upload_url = format!("{}/upload/session-1", server.uri());
    Mock::given(method("POST"))
        .and(path(
            "/me/drive/items/folder-1:/big.bin:/createUploadSession",
        ))
        .and(body_json(serde_json::json!({
            "item": {
                "@microsoft.graph.conflictBehavior": "rename",
                "name": "big.bin"
            }
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "uploadUrl": upload_url,
            "expirationDateTime": "2026-12-13T13:00:00Z"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let session = client
        .create_upload_session(
            &DriveId::new("drive-1").unwrap(),
            &ItemId::new("folder-1").unwrap(),
            &ItemName::new("big.bin").unwrap(),
            2000,
        )
        .await
        .unwrap();

    assert_eq!(session.expose_url(), upload_url);
}

#[tokio::test]
async fn upload_chunk_sends_content_range_and_parses_progress() {
    let server = MockServer::start().await;
    Mock::given(method("PUT"))
        .and(path("/upload/session-1"))
        .and(header("content-range", "bytes 0-10/20"))
        .respond_with(ResponseTemplate::new(202).set_body_json(serde_json::json!({
            "expirationDateTime": "2026-12-13T13:00:00Z",
            "nextExpectedRanges": ["11-19"]
        })))
        .expect(1)
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let session =
        rundrive_application::UploadSession::new(format!("{}/upload/session-1", server.uri()));
    let outcome = client
        .upload_chunk(&session, 0, 20, &[0u8; 11])
        .await
        .unwrap();

    assert_eq!(
        outcome,
        ChunkOutcome::InProgress {
            next_offset: Some(11)
        }
    );
}

#[tokio::test]
async fn upload_chunk_completion_parses_the_drive_item() {
    let server = MockServer::start().await;
    Mock::given(method("PUT"))
        .and(path("/upload/session-1"))
        .respond_with(
            ResponseTemplate::new(201).set_body_json(item_json("file-9", "big.bin", false)),
        )
        .expect(1)
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let session =
        rundrive_application::UploadSession::new(format!("{}/upload/session-1", server.uri()));
    let outcome = client
        .upload_chunk(&session, 0, 4, &[0u8; 4])
        .await
        .unwrap();

    match outcome {
        ChunkOutcome::Complete(item) => assert_eq!(item.id().as_str(), "file-9"),
        other => panic!("expected completion, got {other:?}"),
    }
}

#[tokio::test]
async fn a_404_upload_chunk_means_the_session_expired() {
    let server = MockServer::start().await;
    Mock::given(method("PUT"))
        .and(path("/upload/session-1"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let session =
        rundrive_application::UploadSession::new(format!("{}/upload/session-1", server.uri()));
    assert_eq!(
        client.upload_chunk(&session, 0, 4, &[0u8; 4]).await,
        Err(AppError::UploadSessionExpired)
    );
}

#[tokio::test]
async fn cancelling_an_upload_session_deletes_it() {
    let server = MockServer::start().await;
    Mock::given(method("DELETE"))
        .and(path("/upload/session-1"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let session =
        rundrive_application::UploadSession::new(format!("{}/upload/session-1", server.uri()));
    client.cancel_upload_session(&session).await.unwrap();
}

#[tokio::test]
async fn download_streams_to_the_sink() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/me/drive/items/file-1/content"))
        .and(header("authorization", "Bearer access-1"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"hello world".to_vec()))
        .expect(1)
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let mut sink = RecordingSink {
        bytes: Vec::new(),
        finished: false,
        aborted: false,
    };
    let bytes = client
        .download(
            &DriveId::new("drive-1").unwrap(),
            &ItemId::new("file-1").unwrap(),
            &mut sink,
            &CancelToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(bytes, 11);
    assert_eq!(sink.bytes, b"hello world");
}

#[tokio::test]
async fn download_follows_a_302_to_a_pre_authenticated_url() {
    let server = MockServer::start().await;
    let redirect = format!("{}/download/redirected", server.uri());
    Mock::given(method("GET"))
        .and(path("/me/drive/items/file-1/content"))
        .respond_with(ResponseTemplate::new(302).insert_header("Location", redirect.as_str()))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/download/redirected"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"redirected".to_vec()))
        .expect(1)
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let mut sink = RecordingSink {
        bytes: Vec::new(),
        finished: false,
        aborted: false,
    };
    let bytes = client
        .download(
            &DriveId::new("drive-1").unwrap(),
            &ItemId::new("file-1").unwrap(),
            &mut sink,
            &CancelToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(bytes, 10);
    assert_eq!(sink.bytes, b"redirected");
}

#[tokio::test]
async fn download_cancellation_stops_the_stream() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/me/drive/items/file-1/content"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![1u8; 1024 * 128]))
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let cancel = CancelToken::new();
    cancel.cancel();
    let mut sink = RecordingSink {
        bytes: Vec::new(),
        finished: false,
        aborted: false,
    };
    let result = client
        .download(
            &DriveId::new("drive-1").unwrap(),
            &ItemId::new("file-1").unwrap(),
            &mut sink,
            &cancel,
        )
        .await;

    assert_eq!(result, Err(AppError::Cancelled));
}

#[tokio::test]
async fn create_folder_posts_name_and_folder_facet() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/me/drive/items/parent-1/children"))
        .and(body_json(serde_json::json!({
            "name": "Reports",
            "folder": {},
            "@microsoft.graph.conflictBehavior": "rename"
        })))
        .respond_with(
            ResponseTemplate::new(201).set_body_json(item_json("folder-9", "Reports", true)),
        )
        .expect(1)
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let item = client
        .create_folder(
            &DriveId::new("drive-1").unwrap(),
            &ItemId::new("parent-1").unwrap(),
            &ItemName::new("Reports").unwrap(),
        )
        .await
        .unwrap();

    assert!(item.is_folder());
    assert_eq!(item.name(), "Reports");
}

#[tokio::test]
async fn missing_access_token_triggers_a_refresh_before_the_request() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/me"))
        .and(header("authorization", "Bearer access-2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "account-1",
            "displayName": "Ada Lovelace"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let tokens = Arc::new(TokenManager::new(Arc::new(
        rundrive_infrastructure::clock::SystemClock,
    )));
    let refresher = Arc::new(FakeRefresher::new(tokens.clone(), "access-2"));
    let client = GraphClient::new(
        reqwest::Client::new(),
        tokens,
        refresher.clone(),
        server.uri(),
    );

    client.get_me().await.unwrap();
    assert_eq!(refresher.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn refresh_that_cannot_obtain_a_token_surfaces_auth_required() {
    let server = MockServer::start().await;
    let tokens = Arc::new(TokenManager::new(Arc::new(
        rundrive_infrastructure::clock::SystemClock,
    )));
    struct Failing;
    #[async_trait]
    impl TokenRefresher for Failing {
        async fn refresh_access_token(&self) -> AppResult<()> {
            Err(AppError::AuthRequired)
        }
    }
    let client = GraphClient::new(
        reqwest::Client::new(),
        tokens,
        Arc::new(Failing),
        server.uri(),
    );

    assert_eq!(client.get_me().await, Err(AppError::AuthRequired));
}

#[tokio::test]
async fn download_is_not_attempted_when_the_token_is_missing() {
    let server = MockServer::start().await;
    let tokens = Arc::new(TokenManager::new(Arc::new(
        rundrive_infrastructure::clock::SystemClock,
    )));
    struct Failing;
    #[async_trait]
    impl TokenRefresher for Failing {
        async fn refresh_access_token(&self) -> AppResult<()> {
            Err(AppError::AuthRequired)
        }
    }
    let client = GraphClient::new(
        reqwest::Client::new(),
        tokens,
        Arc::new(Failing),
        server.uri(),
    );
    let mut sink = RecordingSink {
        bytes: Vec::new(),
        finished: false,
        aborted: false,
    };
    assert_eq!(
        client
            .download(
                &DriveId::new("drive-1").unwrap(),
                &ItemId::new("file-1").unwrap(),
                &mut sink,
                &CancelToken::new()
            )
            .await,
        Err(AppError::AuthRequired)
    );
}
