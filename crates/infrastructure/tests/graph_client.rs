use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use rundrive_application::{
    AppResult, CancelToken, ChunkOutcome, DownloadSink, GraphGateway, ListChildrenRequest,
    SyncGateway,
};
use rundrive_domain::{
    AppError, DeltaToken, ItemId, ItemName, PageToken, RefreshToken, RemoteChange, SyncItemKind,
};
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

#[async_trait]
impl DownloadSink for RecordingSink {
    async fn write_chunk(&mut self, chunk: &[u8]) -> AppResult<()> {
        self.bytes.extend_from_slice(chunk);
        Ok(())
    }

    async fn finish(&mut self) -> AppResult<()> {
        self.finished = true;
        Ok(())
    }

    async fn finish_new(&mut self) -> AppResult<()> {
        self.finish().await
    }

    async fn abort(&mut self) {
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
    async fn refresh_access_token(&self, _rejected: Option<&str>) -> AppResult<()> {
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
    )
    .unwrap();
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
        .and(query_param("$select", "id,displayName"))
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
}

#[tokio::test]
async fn get_default_drive_maps_the_quota_and_root_item() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/me/drive"))
        .and(query_param("$select", "quota"))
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

    assert_eq!(drive.root_item_id().as_str(), "root-item-1");
    assert_eq!(drive.quota().unwrap().total, 1000);
    assert_eq!(drive.quota().unwrap().remaining, 750);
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
            folder_id: None,
            page: page.next_page_token().cloned(),
        })
        .await
        .unwrap();
    assert_eq!(second.items()[0].name(), "second.pdf");
    assert!(second.next_page_token().is_none());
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
        .and(query_param("@microsoft.graph.conflictBehavior", "rename"))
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
            &ItemId::new("folder-1").unwrap(),
            &ItemName::new("hello world.txt").unwrap(),
            b"hello".to_vec().into(),
            &CancelToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(item.id().as_str(), "file-1");
    assert_eq!(item.name(), "hello world.txt");
    assert!(!item.is_folder());
}

#[tokio::test]
async fn simple_upload_streams_body_and_reports_cumulative_progress() {
    let server = MockServer::start().await;
    let data = vec![9u8; 1024 * 1024];
    Mock::given(method("PUT"))
        .and(path("/me/drive/items/folder-1:/big-small.bin:/content"))
        .and(header("content-length", data.len().to_string()))
        .and(wiremock::matchers::body_bytes(data.clone()))
        .respond_with(ResponseTemplate::new(201).set_body_json(item_json(
            "file-1",
            "big-small.bin",
            false,
        )))
        .expect(1)
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen_cb = seen.clone();
    let progress: rundrive_application::UploadProgress = Arc::new(move |sent| {
        seen_cb.lock().unwrap().push(sent);
    });
    client
        .upload_small_with_progress(
            &ItemId::new("folder-1").unwrap(),
            &ItemName::new("big-small.bin").unwrap(),
            data.clone().into(),
            &CancelToken::new(),
            progress,
        )
        .await
        .unwrap();

    let seen = seen.lock().unwrap().clone();
    assert!(!seen.is_empty(), "streaming upload must report progress");
    assert!(
        seen.windows(2).all(|pair| pair[0] < pair[1]),
        "progress must be strictly cumulative: {seen:?}"
    );
    assert_eq!(
        seen.last().copied(),
        Some(data.len() as u64),
        "the last report must cover the full body"
    );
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
            &ItemId::new("folder-1").unwrap(),
            &ItemName::new("big.bin").unwrap(),
            &CancelToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(session.expose_url(), upload_url);
}

#[tokio::test]
async fn create_upload_session_rejects_malformed_or_credentialed_upload_urls() {
    for bad_url in [
        "not a url",
        "file:///tmp/upload-session",
        "https://user:secret@example.com/upload-session",
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(
                "/me/drive/items/folder-1:/big.bin:/createUploadSession",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "uploadUrl": bad_url,
                "expirationDateTime": "2026-12-13T13:00:00Z"
            })))
            .mount(&server)
            .await;
        let (client, _, _) = test_client(&server).await;
        let error = client
            .create_upload_session(
                &ItemId::new("folder-1").unwrap(),
                &ItemName::new("big.bin").unwrap(),
                &CancelToken::new(),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(error, AppError::Protocol(_)),
            "{bad_url:?} must be rejected as a protocol error, got {error:?}"
        );
    }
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
        .upload_chunk(
            &session,
            0,
            20,
            [0u8; 11].to_vec().into(),
            &CancelToken::new(),
        )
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
        .upload_chunk(
            &session,
            0,
            4,
            [0u8; 4].to_vec().into(),
            &CancelToken::new(),
        )
        .await
        .unwrap();

    match outcome {
        ChunkOutcome::Complete(item) => assert_eq!(item.id().as_str(), "file-9"),
        other => panic!("expected completion, got {other:?}"),
    }
}

#[tokio::test]
async fn an_empty_upload_chunk_is_rejected_before_the_request() {
    let server = MockServer::start().await;
    let (client, _, _) = test_client(&server).await;
    let session =
        rundrive_application::UploadSession::new(format!("{}/upload/session-1", server.uri()));

    let error = client
        .upload_chunk(&session, 0, 4, bytes::Bytes::new(), &CancelToken::new())
        .await
        .expect_err("empty chunks are not valid Content-Range requests");
    assert!(matches!(error, AppError::Protocol(_)));
    assert!(server.received_requests().await.unwrap().is_empty());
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
        client
            .upload_chunk(
                &session,
                0,
                4,
                [0u8; 4].to_vec().into(),
                &CancelToken::new()
            )
            .await,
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
    client
        .cancel_upload_session(&session, &CancelToken::new())
        .await
        .unwrap();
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
        .download(&ItemId::new("file-1").unwrap(), &mut sink, &cancel)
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
    )
    .unwrap();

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
        async fn refresh_access_token(&self, _rejected: Option<&str>) -> AppResult<()> {
            Err(AppError::AuthRequired)
        }
    }
    let client = GraphClient::new(
        reqwest::Client::new(),
        tokens,
        Arc::new(Failing),
        server.uri(),
    )
    .unwrap();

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
        async fn refresh_access_token(&self, _rejected: Option<&str>) -> AppResult<()> {
            Err(AppError::AuthRequired)
        }
    }
    let client = GraphClient::new(
        reqwest::Client::new(),
        tokens,
        Arc::new(Failing),
        server.uri(),
    )
    .unwrap();
    let mut sink = RecordingSink {
        bytes: Vec::new(),
        finished: false,
        aborted: false,
    };
    assert_eq!(
        client
            .download(
                &ItemId::new("file-1").unwrap(),
                &mut sink,
                &CancelToken::new()
            )
            .await,
        Err(AppError::AuthRequired)
    );
}

/// A refresher that must never be called: these tests install a valid token.
struct NeverRefresher;

#[async_trait]
impl TokenRefresher for NeverRefresher {
    async fn refresh_access_token(&self, _rejected: Option<&str>) -> AppResult<()> {
        Err(AppError::AuthRequired)
    }
}

async fn client_with_http(base: impl Into<String>, http: reqwest::Client) -> GraphClient {
    let tokens = Arc::new(TokenManager::new(Arc::new(
        rundrive_infrastructure::clock::SystemClock,
    )));
    tokens
        .set_tokens("access-1", Utc::now() + chrono::Duration::hours(1), None)
        .await;
    GraphClient::new(http, tokens, Arc::new(NeverRefresher), base.into()).unwrap()
}

fn recording_sink() -> RecordingSink {
    RecordingSink {
        bytes: Vec::new(),
        finished: false,
        aborted: false,
    }
}

/// Minimal HTTP/1.1 server that writes a body in chunks with a pause between
/// them. Total transfer time can exceed `read_timeout` while every gap stays
/// below it.
fn spawn_streaming_server(chunks: Vec<Vec<u8>>, delay: Duration) -> String {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let mut request = [0u8; 2048];
        let _ = std::io::Read::read(&mut stream, &mut request);
        let total: usize = chunks.iter().map(Vec::len).sum();
        if std::io::Write::write_all(
            &mut stream,
            format!("HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .is_err()
        {
            return;
        }
        for chunk in chunks {
            if std::io::Write::write_all(&mut stream, &chunk).is_err() {
                return;
            }
            let _ = std::io::Write::flush(&mut stream);
            std::thread::sleep(delay);
        }
    });
    format!("http://{address}")
}

/// Accepts a TCP connection and closes it without any HTTP response, which
/// produces a reqwest error that would normally render the request URL.
fn spawn_dropping_server() -> String {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut request = [0u8; 2048];
            let _ = std::io::Read::read(&mut stream, &mut request);
        }
    });
    format!("http://{address}")
}

#[tokio::test]
async fn a_slow_body_is_not_cut_off_by_a_total_request_timeout() {
    // 8 chunks * 16 bytes, 150 ms apart: ~1.2 s of wall time.
    let base = spawn_streaming_server(vec![vec![b'x'; 16]; 8], Duration::from_millis(150));
    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .read_timeout(Duration::from_millis(500))
        .build()
        .unwrap();
    let client = client_with_http(base, http).await;
    let mut sink = recording_sink();

    let started = std::time::Instant::now();
    let bytes = client
        .download(
            &ItemId::new("file-1").unwrap(),
            &mut sink,
            &CancelToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(bytes, 128);
    assert_eq!(sink.bytes.len(), 128);
    assert!(
        started.elapsed() > Duration::from_millis(500),
        "the transfer must outlive the read timeout in total: {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn an_idle_body_is_cut_off_by_the_read_timeout() {
    let base = spawn_streaming_server(
        vec![vec![b'x'; 4], vec![b'y'; 4]],
        Duration::from_millis(1200),
    );
    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .read_timeout(Duration::from_millis(300))
        .build()
        .unwrap();
    let client = client_with_http(base, http).await;
    let mut sink = recording_sink();

    let result = client
        .download(
            &ItemId::new("file-1").unwrap(),
            &mut sink,
            &CancelToken::new(),
        )
        .await;

    assert!(matches!(result, Err(AppError::Network(_))), "{result:?}");
}

#[tokio::test]
async fn a_416_chunk_reports_the_next_offset_so_the_upload_can_resume() {
    let server = MockServer::start().await;
    Mock::given(method("PUT"))
        .and(path("/upload/session-1"))
        .respond_with(ResponseTemplate::new(416).set_body_json(serde_json::json!({
            "nextExpectedRanges": ["12345-"]
        })))
        .expect(1)
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let session =
        rundrive_application::UploadSession::new(format!("{}/upload/session-1", server.uri()));
    let outcome = client
        .upload_chunk(
            &session,
            0,
            20000,
            [0u8; 4].to_vec().into(),
            &CancelToken::new(),
        )
        .await
        .unwrap();

    assert_eq!(
        outcome,
        ChunkOutcome::InProgress {
            next_offset: Some(12345)
        }
    );
}

#[tokio::test]
async fn a_416_chunk_without_a_range_restarts_the_upload_session() {
    let server = MockServer::start().await;
    Mock::given(method("PUT"))
        .and(path("/upload/session-1"))
        .respond_with(ResponseTemplate::new(416))
        .expect(1)
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let session =
        rundrive_application::UploadSession::new(format!("{}/upload/session-1", server.uri()));

    assert_eq!(
        client
            .upload_chunk(
                &session,
                0,
                4,
                [0u8; 4].to_vec().into(),
                &CancelToken::new()
            )
            .await,
        Err(AppError::UploadSessionExpired)
    );
}

#[tokio::test]
async fn a_502_with_retry_after_maps_to_busy() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/me"))
        .respond_with(
            ResponseTemplate::new(502)
                .insert_header("Retry-After", "3")
                .set_body_json(serde_json::json!({
                    "error": { "code": "badGateway", "message": "upstream failed" }
                })),
        )
        .expect(1)
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    assert_eq!(
        client.get_me().await,
        Err(AppError::Busy {
            retry_after_secs: Some(3)
        })
    );
}

#[tokio::test]
async fn server_errors_500_and_504_map_to_busy_without_retry_after() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/me"))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/me/drive"))
        .respond_with(ResponseTemplate::new(504))
        .expect(1)
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    assert_eq!(
        client.get_me().await,
        Err(AppError::Busy {
            retry_after_secs: None
        })
    );
    assert_eq!(
        client.get_default_drive().await,
        Err(AppError::Busy {
            retry_after_secs: None
        })
    );
}

#[tokio::test]
async fn an_untrusted_next_link_is_rejected_without_sending_a_request() {
    let server = MockServer::start().await;
    let (client, _, _) = test_client(&server).await;

    let result = client
        .list_children(ListChildrenRequest {
            folder_id: None,
            page: Some(PageToken::new("http://evil.example/next").unwrap()),
        })
        .await;

    assert!(matches!(result, Err(AppError::Protocol(_))), "{result:?}");
    assert!(
        server.received_requests().await.unwrap().is_empty(),
        "no bearer token may be sent to an untrusted host"
    );
}

#[tokio::test]
async fn upload_chunk_errors_do_not_leak_the_pre_authenticated_url() {
    let base = spawn_dropping_server();
    let client = client_with_http(format!("{base}/v1.0"), reqwest::Client::new()).await;
    let session = rundrive_application::UploadSession::new(format!(
        "{base}/upload/session-1?tempauth=SECRET"
    ));

    let error = client
        .upload_chunk(
            &session,
            0,
            4,
            [0u8; 4].to_vec().into(),
            &CancelToken::new(),
        )
        .await
        .unwrap_err()
        .to_string();

    assert!(!error.contains("SECRET"), "the SAS secret leaked: {error}");
    assert!(!error.contains("tempauth"), "the SAS URL leaked: {error}");
}

#[tokio::test]
async fn cancelling_an_upload_session_does_not_leak_the_pre_authenticated_url() {
    let base = spawn_dropping_server();
    let client = client_with_http(format!("{base}/v1.0"), reqwest::Client::new()).await;
    let session = rundrive_application::UploadSession::new(format!(
        "{base}/upload/session-1?tempauth=SECRET"
    ));

    let error = client
        .cancel_upload_session(&session, &CancelToken::new())
        .await
        .unwrap_err()
        .to_string();

    assert!(!error.contains("SECRET"), "the SAS secret leaked: {error}");
    assert!(!error.contains("tempauth"), "the SAS URL leaked: {error}");
}

#[tokio::test]
async fn a_download_redirect_failure_does_not_leak_the_pre_authenticated_url() {
    let secret_target = spawn_dropping_server();
    let server = MockServer::start().await;
    let location = format!("{secret_target}/download?tempauth=SECRET");
    Mock::given(method("GET"))
        .and(path("/me/drive/items/file-1/content"))
        .respond_with(ResponseTemplate::new(302).insert_header("Location", location.as_str()))
        .expect(1)
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let mut sink = recording_sink();
    let error = client
        .download(
            &ItemId::new("file-1").unwrap(),
            &mut sink,
            &CancelToken::new(),
        )
        .await
        .unwrap_err()
        .to_string();

    assert!(!error.contains("SECRET"), "the SAS secret leaked: {error}");
    assert!(!error.contains("tempauth"), "the SAS URL leaked: {error}");
}

#[tokio::test]
async fn delta_first_page_parses_items_hashes_and_tombstones() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/me/drive/root/delta"))
        .and(query_param("$top", "200"))
        .and(header("authorization", "Bearer access-1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "value": [
                { "id": "root", "name": "root", "folder": {}, "parentReference": {} },
                { "id": "docs", "name": "docs", "folder": {}, "parentReference": { "id": "root" } },
                {
                    "id": "a",
                    "name": "a.txt",
                    "size": 2,
                    "lastModifiedDateTime": "2026-12-13T12:00:00Z",
                    "file": { "hashes": { "quickXorHash": "hash-1" } },
                    "cTag": "ctag-1",
                    "parentReference": { "id": "docs" }
                },
                { "id": "gone", "deleted": {} }
            ],
            "@odata.deltaLink": "https://graph.example/v1.0/me/drive/root/delta?token=1"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let page = client.delta(None, &CancelToken::new()).await.unwrap();

    assert_eq!(page.changes().len(), 4);
    let root = match &page.changes()[0] {
        RemoteChange::Upsert(item) => item,
        other => panic!("expected an upsert, got {other:?}"),
    };
    assert_eq!(root.id().as_str(), "root");
    assert!(root.parent_id().is_none());
    assert_eq!(root.kind(), SyncItemKind::Folder);

    let file = match &page.changes()[2] {
        RemoteChange::Upsert(item) => item,
        other => panic!("expected an upsert, got {other:?}"),
    };
    assert_eq!(file.kind(), SyncItemKind::File);
    assert_eq!(file.parent_id().unwrap().as_str(), "docs");
    assert_eq!(file.version().hash().unwrap().as_str(), "hash-1");
    assert_eq!(file.version().ctag(), Some("ctag-1"));
    assert_eq!(file.revision(), "c:ctag-1");
    assert!(matches!(page.changes()[3], RemoteChange::Delete { .. }));
    assert_eq!(
        page.delta_link().unwrap().as_str(),
        "https://graph.example/v1.0/me/drive/root/delta?token=1"
    );
}

#[tokio::test]
async fn delta_follows_a_next_link_with_the_bearer_token() {
    let server = MockServer::start().await;
    let next = format!("{}/next-page?token=abc", server.uri());
    Mock::given(method("GET"))
        .and(path("/me/drive/root/delta"))
        .and(header("authorization", "Bearer access-1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "value": [],
            "@odata.nextLink": next
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/next-page"))
        .and(query_param("token", "abc"))
        .and(header("authorization", "Bearer access-1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "value": [],
            "@odata.deltaLink": format!("{}/delta?token=def", server.uri())
        })))
        .expect(1)
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let first = client.delta(None, &CancelToken::new()).await.unwrap();
    let next = DeltaToken::new(first.next_link().unwrap().as_str()).unwrap();
    assert!(first.delta_link().is_none());

    let second = client
        .delta(Some(&next), &CancelToken::new())
        .await
        .unwrap();
    assert!(second.delta_link().is_some());
}

#[tokio::test]
async fn delta_refuses_a_link_to_another_host_before_sending_a_token() {
    let server = MockServer::start().await;
    let (client, _, _) = test_client(&server).await;
    let token = DeltaToken::new("https://evil.example/delta?token=1").unwrap();

    let error = client
        .delta(Some(&token), &CancelToken::new())
        .await
        .unwrap_err();
    assert!(matches!(error, AppError::Protocol(_)), "{error}");
}

#[tokio::test]
async fn delta_410_maps_to_resync_required() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/me/drive/root/delta"))
        .respond_with(ResponseTemplate::new(410).set_body_json(serde_json::json!({
            "error": {
                "code": "resyncChangesApplyDifferences",
                "message": "resync required"
            }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let error = client.delta(None, &CancelToken::new()).await.unwrap_err();
    assert!(matches!(error, AppError::ResyncRequired), "{error}");
}

#[tokio::test]
async fn delta_skips_a_malformed_item_without_stalling_the_page() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/me/drive/root/delta"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "value": [
                { "id": "x", "folder": {} },
                { "id": "ok", "name": "ok.txt", "size": 1, "file": {} }
            ],
            "@odata.deltaLink": "https://graph.example/v1.0/me/drive/root/delta?token=1"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let page = client.delta(None, &CancelToken::new()).await.unwrap();
    assert_eq!(page.changes().len(), 1);
    assert!(matches!(page.changes()[0], RemoteChange::Upsert(_)));
    assert!(page.delta_link().is_some());
}

#[tokio::test]
async fn delta_skips_an_item_without_an_id() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/me/drive/root/delta"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "value": [{ "name": "x", "file": {} }],
            "@odata.deltaLink": "https://graph.example/v1.0/me/drive/root/delta?token=1"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let page = client.delta(None, &CancelToken::new()).await.unwrap();
    assert!(page.changes().is_empty());
    assert!(page.delta_link().is_some());
}

#[tokio::test]
async fn delta_refuses_a_link_with_userinfo() {
    let server = MockServer::start().await;
    let (client, _, _) = test_client(&server).await;
    let link = format!(
        "{}/delta?token=1",
        server.uri().replace("http://", "http://user@")
    );
    let token = DeltaToken::new(link).unwrap();

    let error = client
        .delta(Some(&token), &CancelToken::new())
        .await
        .unwrap_err();
    assert!(matches!(error, AppError::Protocol(_)), "{error}");
}

#[tokio::test]
async fn delta_refuses_a_same_host_path_outside_the_base() {
    let server = MockServer::start().await;
    let client = client_with_http(format!("{}/v1.0", server.uri()), reqwest::Client::new()).await;
    let token = DeltaToken::new(format!("{}/other", server.uri())).unwrap();

    let error = client
        .delta(Some(&token), &CancelToken::new())
        .await
        .unwrap_err();
    assert!(matches!(error, AppError::Protocol(_)), "{error}");
}

#[tokio::test]
async fn retry_after_accepts_an_http_date() {
    let server = MockServer::start().await;
    let retry_at =
        httpdate::fmt_http_date(std::time::SystemTime::now() + std::time::Duration::from_secs(30));
    Mock::given(method("GET"))
        .and(path("/me"))
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", retry_at.as_str()))
        .expect(1)
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let error = client.get_me().await.unwrap_err();
    match error {
        AppError::Busy {
            retry_after_secs: Some(seconds),
        } => assert!(seconds <= 30, "{seconds}"),
        other => panic!("expected a dated Busy error, got {other:?}"),
    }
}

#[tokio::test]
async fn delta_refuses_a_path_that_only_prefixes_the_base() {
    let server = MockServer::start().await;
    let client = client_with_http(format!("{}/v1.0", server.uri()), reqwest::Client::new()).await;
    let token = DeltaToken::new(format!("{}/v1.0evil", server.uri())).unwrap();

    let error = client
        .delta(Some(&token), &CancelToken::new())
        .await
        .unwrap_err();
    assert!(matches!(error, AppError::Protocol(_)), "{error}");
}

#[tokio::test]
async fn delta_accepts_a_numeric_string_size() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/me/drive/root/delta"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "value": [{ "id": "a", "name": "a.txt", "size": "12", "file": {} }],
            "@odata.deltaLink": "https://graph.example/v1.0/me/drive/root/delta?token=1"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let page = client.delta(None, &CancelToken::new()).await.unwrap();
    let item = match &page.changes()[0] {
        RemoteChange::Upsert(item) => item,
        other => panic!("expected an upsert, got {other:?}"),
    };
    assert_eq!(item.version().size(), 12);
}

#[tokio::test]
async fn retry_after_ms_header_is_rounded_up() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/me"))
        .respond_with(ResponseTemplate::new(429).insert_header("x-ms-retry-after-ms", "1500"))
        .expect(1)
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let error = client.get_me().await.unwrap_err();
    assert!(
        matches!(
            error,
            AppError::Busy {
                retry_after_secs: Some(2)
            }
        ),
        "{error}"
    );
}

#[tokio::test]
async fn delta_rejects_a_non_array_value() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/me/drive/root/delta"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "value": "not-an-array",
            "@odata.deltaLink": "https://graph.example/v1.0/me/drive/root/delta?token=1"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let error = client.delta(None, &CancelToken::new()).await.unwrap_err();
    assert!(matches!(error, AppError::Protocol(_)), "{error}");
}

#[tokio::test]
async fn delta_tolerates_a_malformed_mtime_and_ctag_per_item() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/me/drive/root/delta"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "value": [
                {
                    "id": "a",
                    "name": "a.txt",
                    "size": 1,
                    "file": {},
                    "lastModifiedDateTime": 12345,
                    "cTag": 5
                },
                {
                    "id": "b",
                    "name": "b.txt",
                    "size": 2,
                    "file": {},
                    "lastModifiedDateTime": "2026-12-13T12:00:00Z",
                    "cTag": "c2"
                }
            ],
            "@odata.deltaLink": "https://graph.example/v1.0/me/drive/root/delta?token=1"
        })))
        .expect(1)
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let page = client.delta(None, &CancelToken::new()).await.unwrap();
    assert_eq!(page.changes().len(), 2);
    let first = match &page.changes()[0] {
        RemoteChange::Upsert(item) => item,
        other => panic!("expected an upsert, got {other:?}"),
    };
    assert_eq!(first.version().mtime(), chrono::DateTime::<Utc>::UNIX_EPOCH);
    assert!(first.version().ctag().is_none());
    let second = match &page.changes()[1] {
        RemoteChange::Upsert(item) => item,
        other => panic!("expected an upsert, got {other:?}"),
    };
    assert_eq!(second.version().ctag(), Some("c2"));
}

#[tokio::test]
async fn delta_cancellation_aborts_a_stalled_response_body() {
    // The server sends headers and a partial body, then stalls. Without
    // cooperative cancellation decode_json would wait for the read timeout.
    let base = spawn_streaming_server(vec![vec![b'x'; 4]; 4], Duration::from_secs(2));
    let client = client_with_http(base, reqwest::Client::new()).await;
    let cancel = CancelToken::new();
    let handle = {
        let cancel = cancel.clone();
        tokio::spawn(async move { client.delta(None, &cancel).await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    let started = std::time::Instant::now();
    cancel.cancel();
    let result = tokio::time::timeout(Duration::from_millis(500), handle)
        .await
        .expect("delta did not stop promptly after cancellation")
        .unwrap();
    assert_eq!(result, Err(AppError::Cancelled));
    assert!(started.elapsed() < Duration::from_millis(500));
}

#[tokio::test]
async fn upload_chunk_cancellation_aborts_an_in_flight_request() {
    let server = MockServer::start().await;
    Mock::given(method("PUT"))
        .and(path("/upload/session-1"))
        .respond_with(
            ResponseTemplate::new(202)
                .set_delay(Duration::from_secs(5))
                .set_body_json(serde_json::json!({
                    "nextExpectedRanges": ["4-"]
                })),
        )
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let session =
        rundrive_application::UploadSession::new(format!("{}/upload/session-1", server.uri()));
    let cancel = CancelToken::new();
    let handle = {
        let cancel = cancel.clone();
        tokio::spawn(async move {
            client
                .upload_chunk(&session, 0, 4, [0u8; 4].to_vec().into(), &cancel)
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    let started = std::time::Instant::now();
    cancel.cancel();
    let result = tokio::time::timeout(Duration::from_millis(500), handle)
        .await
        .expect("upload chunk did not stop promptly after cancellation")
        .unwrap();
    assert_eq!(result, Err(AppError::Cancelled));
    assert!(started.elapsed() < Duration::from_millis(500));
}

#[tokio::test]
async fn upload_small_cancellation_aborts_an_in_flight_request() {
    let server = MockServer::start().await;
    Mock::given(method("PUT"))
        .and(path("/me/drive/items/folder-1:/hello.txt:/content"))
        .respond_with(
            ResponseTemplate::new(201)
                .set_delay(Duration::from_secs(5))
                .set_body_json(item_json("file-1", "hello.txt", false)),
        )
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let cancel = CancelToken::new();
    let handle = {
        let cancel = cancel.clone();
        tokio::spawn(async move {
            client
                .upload_small(
                    &ItemId::new("folder-1").unwrap(),
                    &ItemName::new("hello.txt").unwrap(),
                    b"hello".to_vec().into(),
                    &cancel,
                )
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    let started = std::time::Instant::now();
    cancel.cancel();
    let result = tokio::time::timeout(Duration::from_millis(500), handle)
        .await
        .expect("simple upload did not stop promptly after cancellation")
        .unwrap();
    assert_eq!(result, Err(AppError::Cancelled));
    assert!(started.elapsed() < Duration::from_millis(500));
}

#[tokio::test]
async fn cancel_upload_session_is_not_sent_when_already_cancelled() {
    let server = MockServer::start().await;
    Mock::given(method("DELETE"))
        .and(path("/upload/session-1"))
        .respond_with(ResponseTemplate::new(204))
        .expect(0)
        .mount(&server)
        .await;

    let (client, _, _) = test_client(&server).await;
    let session =
        rundrive_application::UploadSession::new(format!("{}/upload/session-1", server.uri()));
    let cancel = CancelToken::new();
    cancel.cancel();
    assert_eq!(
        client.cancel_upload_session(&session, &cancel).await,
        Err(AppError::Cancelled)
    );
    assert!(server.received_requests().await.unwrap().is_empty());
}
