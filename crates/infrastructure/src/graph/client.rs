use std::future::Future;
use std::sync::Arc;

use async_trait::async_trait;
use futures_util::StreamExt;
use reqwest::StatusCode;
use reqwest::header::{CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, RETRY_AFTER};
use rundrive_application::{
    AppResult, CancelToken, ChunkOutcome, DownloadSink, GraphGateway, ListChildrenRequest,
    SyncGateway, UploadProgress, UploadSession,
};
use rundrive_domain::{
    Account, AppError, DeltaPage, DeltaToken, Drive, DriveItem, FolderPage, ItemId, ItemName,
};
use url::Url;

use crate::auth::TokenRefresher;
use crate::graph::dto::{
    ChildrenDto, ChunkProgressDto, DeltaDto, DriveDto, DriveRootDto, GraphErrorEnvelope, ItemDto,
    UploadSessionDto, UserDto,
};
use crate::graph::endpoints;
use crate::token::TokenManager;

pub const GRAPH_BASE_URL: &str = "https://graph.microsoft.com/v1.0";

/// Body chunk size for streaming a simple upload so the UI can show progress
/// before the response arrives.
const SIMPLE_UPLOAD_STREAM_CHUNK: usize = 64 * 1024;

pub struct GraphClient {
    http: reqwest::Client,
    tokens: Arc<TokenManager>,
    refresher: Arc<dyn TokenRefresher>,
    base: Url,
}

impl GraphClient {
    pub fn new(
        http: reqwest::Client,
        tokens: Arc<TokenManager>,
        refresher: Arc<dyn TokenRefresher>,
        base_url: impl AsRef<str>,
    ) -> AppResult<Self> {
        let base_url = base_url.as_ref().trim_end_matches('/');
        let base = Url::parse(base_url).map_err(|_| {
            AppError::Configuration("the Graph base URL is not a valid URL".to_string())
        })?;
        Ok(Self {
            http,
            tokens,
            refresher,
            base,
        })
    }

    fn base_url(&self) -> &str {
        self.base.as_str().trim_end_matches('/')
    }

    async fn send_authorized<F>(
        &self,
        cancel: &CancelToken,
        build: F,
    ) -> AppResult<reqwest::Response>
    where
        F: Fn() -> reqwest::RequestBuilder,
    {
        let mut refreshed = false;
        loop {
            if cancel.is_cancelled() {
                return Err(AppError::Cancelled);
            }
            let token = match self.tokens.access_token().await {
                Some(token) => token,
                None => {
                    if refreshed {
                        return Err(AppError::AuthRequired);
                    }
                    cancel_guard(cancel, self.refresher.refresh_access_token(None)).await?;
                    refreshed = true;
                    continue;
                }
            };
            let request = build().bearer_auth(&token);
            let response =
                cancel_guard(
                    cancel,
                    async move { request.send().await.map_err(map_reqwest) },
                )
                .await?;
            if response.status() == StatusCode::UNAUTHORIZED && !refreshed {
                refreshed = true;
                cancel_guard(
                    cancel,
                    self.refresher.refresh_access_token(Some(token.as_str())),
                )
                .await?;
                continue;
            }
            return check_status(response, cancel).await;
        }
    }

    /// A page token is an opaque URL produced by Graph. Following it with the
    /// bearer token would also hand the token to any host the token string
    /// names, so the scheme, host, and port must match the configured Graph
    /// base before a request is sent.
    fn ensure_trusted_page_url(&self, url: &str) -> AppResult<()> {
        let page = Url::parse(url)
            .map_err(|_| AppError::Protocol("the paging link is not a valid URL".to_string()))?;
        let base_path = self.base.path().trim_end_matches('/');
        let path_is_under_base = base_path.is_empty()
            || page.path() == base_path
            || page.path().starts_with(&format!("{base_path}/"));
        let trusted = page.scheme() == self.base.scheme()
            && page.host_str() == self.base.host_str()
            && page.port_or_known_default() == self.base.port_or_known_default()
            && page.username().is_empty()
            && page.password().is_none()
            && path_is_under_base;
        if trusted {
            Ok(())
        } else {
            tracing::warn!("refused to follow a paging link outside the Graph host");
            Err(AppError::Protocol(
                "refusing to follow a paging link outside the Graph host".to_string(),
            ))
        }
    }
}

/// A pre-authenticated upload URL uses a different host than Graph, so it
/// cannot be pinned to `GRAPH_BASE_URL`; it must still be a well-formed HTTP(S)
/// URL without embedded credentials. The shared production client enforces
/// HTTPS before any request is sent.
fn validate_upload_url(raw: &str) -> AppResult<()> {
    let url = Url::parse(raw)
        .map_err(|_| AppError::Protocol("the upload session URL is not a valid URL".to_string()))?;
    let scheme_ok = matches!(url.scheme(), "https" | "http");
    let no_credentials = url.username().is_empty() && url.password().is_none();
    if scheme_ok && url.host_str().is_some() && no_credentials {
        Ok(())
    } else {
        Err(AppError::Protocol(
            "the upload session URL has an unsupported scheme or credentials".to_string(),
        ))
    }
}

#[async_trait]
impl GraphGateway for GraphClient {
    async fn get_me(&self) -> AppResult<Account> {
        let url = endpoints::me(self.base_url());
        let cancel = CancelToken::new();
        let response = self
            .send_authorized(&cancel, || {
                self.http
                    .get(&url)
                    .query(&[("$select", endpoints::ME_SELECT)])
            })
            .await?;
        let dto: UserDto = decode_json(response, &cancel).await?;
        dto.into_domain()
    }

    async fn get_default_drive(&self) -> AppResult<Drive> {
        let cancel = CancelToken::new();
        let url = endpoints::drive(self.base_url());
        let response = self
            .send_authorized(&cancel, || {
                self.http
                    .get(&url)
                    .query(&[("$select", endpoints::DRIVE_SELECT)])
            })
            .await?;
        let dto: DriveDto = decode_json(response, &cancel).await?;

        // A separate root request is more stable than nested `$expand`
        // projection syntax across Graph versions.
        let root_url = endpoints::default_drive_root(self.base_url());
        let root_response = self
            .send_authorized(&cancel, || {
                self.http
                    .get(&root_url)
                    .query(&[("$select", endpoints::ROOT_SELECT)])
            })
            .await?;
        let root: DriveRootDto = decode_json(root_response, &cancel).await?;
        dto.into_domain(ItemId::new(root.id)?)
    }

    async fn list_children(&self, request: ListChildrenRequest) -> AppResult<FolderPage> {
        let cancel = CancelToken::new();
        let response = match &request.page {
            Some(page) => {
                let url = page.as_str().to_string();
                self.ensure_trusted_page_url(&url)?;
                self.send_authorized(&cancel, || self.http.get(&url))
                    .await?
            }
            None => {
                let url = match &request.folder_id {
                    Some(folder_id) => endpoints::item_children(self.base_url(), folder_id),
                    None => endpoints::root_children(self.base_url()),
                };
                self.send_authorized(&cancel, || {
                    self.http.get(&url).query(&[
                        ("$select", endpoints::ITEM_SELECT),
                        ("$top", endpoints::CHILDREN_TOP),
                    ])
                })
                .await?
            }
        };
        let dto: ChildrenDto = decode_json(response, &cancel).await?;
        dto.into_domain()
    }

    async fn download(
        &self,
        item_id: &ItemId,
        sink: &mut dyn DownloadSink,
        cancel: &CancelToken,
    ) -> AppResult<u64> {
        if cancel.is_cancelled() {
            return Err(AppError::Cancelled);
        }
        let url = endpoints::item_content(self.base_url(), item_id);
        let response = self.send_authorized(cancel, || self.http.get(&url)).await?;

        cancel_guard(cancel, async {
            let mut stream = response.bytes_stream();
            let mut written = 0u64;
            while let Some(chunk) = stream.next().await {
                if cancel.is_cancelled() {
                    return Err(AppError::Cancelled);
                }
                let chunk = chunk.map_err(map_reqwest)?;
                sink.write_chunk(&chunk).await?;
                written += chunk.len() as u64;
            }
            Ok(written)
        })
        .await
    }

    async fn upload_small(
        &self,
        parent_id: &ItemId,
        name: &ItemName,
        data: bytes::Bytes,
        cancel: &CancelToken,
    ) -> AppResult<DriveItem> {
        let progress: UploadProgress = Arc::new(|_| {});
        self.upload_small_with_progress(parent_id, name, data, cancel, progress)
            .await
    }

    async fn upload_small_with_progress(
        &self,
        parent_id: &ItemId,
        name: &ItemName,
        data: bytes::Bytes,
        cancel: &CancelToken,
        progress: UploadProgress,
    ) -> AppResult<DriveItem> {
        let url = endpoints::simple_upload(self.base_url(), parent_id, name);
        let content_length = data.len();
        let response = self
            .send_authorized(cancel, move || {
                let progress = progress.clone();
                let stream_data = data.clone();
                let stream = futures_util::stream::unfold(
                    (stream_data, 0usize),
                    move |(chunk_data, offset)| {
                        let progress = progress.clone();
                        async move {
                            if offset >= chunk_data.len() {
                                return None;
                            }
                            let end = (offset + SIMPLE_UPLOAD_STREAM_CHUNK).min(chunk_data.len());
                            let chunk = chunk_data.slice(offset..end);
                            progress(end as u64);
                            Some((Ok::<_, std::io::Error>(chunk), (chunk_data, end)))
                        }
                    },
                );
                self.http
                    .put(&url)
                    // Match the upload-session and folder-create paths: an
                    // existing item is renamed instead of silently replaced.
                    .query(&[("@microsoft.graph.conflictBehavior", "rename")])
                    .header(CONTENT_TYPE, "application/octet-stream")
                    // Streaming bodies have no implicit length; Graph expects
                    // a fixed Content-Length for simple uploads.
                    .header(CONTENT_LENGTH, content_length)
                    .body(reqwest::Body::wrap_stream(stream))
            })
            .await?;
        let dto: ItemDto = decode_json(response, cancel).await?;
        dto.into_domain()
    }

    async fn create_upload_session(
        &self,
        parent_id: &ItemId,
        name: &ItemName,
        cancel: &CancelToken,
    ) -> AppResult<UploadSession> {
        let url = endpoints::create_upload_session(self.base_url(), parent_id, name);
        let body = serde_json::json!({
            "item": {
                "@microsoft.graph.conflictBehavior": "rename",
                "name": name.as_str(),
            }
        });
        let response = self
            .send_authorized(cancel, || self.http.post(&url).json(&body))
            .await?;
        let dto: UploadSessionDto = decode_json(response, cancel).await?;
        validate_upload_url(&dto.upload_url)?;
        Ok(UploadSession::new(dto.upload_url))
    }

    async fn upload_chunk(
        &self,
        session: &UploadSession,
        offset: u64,
        total_bytes: u64,
        data: bytes::Bytes,
        cancel: &CancelToken,
    ) -> AppResult<ChunkOutcome> {
        validate_upload_url(session.expose_url())?;
        if data.is_empty() {
            return Err(AppError::Protocol(
                "upload chunk must not be empty".to_string(),
            ));
        }
        let end = offset
            .checked_add(data.len() as u64 - 1)
            .ok_or_else(|| AppError::Protocol("chunk offset overflow".to_string()))?;
        let content_range = format!("bytes {offset}-{end}/{total_bytes}");
        let request = self
            .http
            .put(session.expose_url())
            .header(CONTENT_RANGE, content_range)
            .header(CONTENT_TYPE, "application/octet-stream")
            .body(data);
        let response =
            cancel_guard(cancel, async { request.send().await.map_err(map_reqwest) }).await?;
        match response.status() {
            StatusCode::NOT_FOUND => Err(AppError::UploadSessionExpired),
            // A 416 means the offset this client sent is no longer where the
            // session expects data (for example after a retry). Graph reports
            // the range that is still needed; resuming from it is cheaper than
            // throwing the whole session away.
            StatusCode::RANGE_NOT_SATISFIABLE => {
                match decode_json::<ChunkProgressDto>(response, cancel).await {
                    Ok(dto) => match dto.next_offset() {
                        Some(next_offset) => Ok(ChunkOutcome::InProgress {
                            next_offset: Some(next_offset),
                        }),
                        None => Err(AppError::UploadSessionExpired),
                    },
                    Err(AppError::Cancelled) => Err(AppError::Cancelled),
                    Err(_) => Err(AppError::UploadSessionExpired),
                }
            }
            status if status == StatusCode::ACCEPTED => {
                let dto: ChunkProgressDto = decode_json(response, cancel).await?;
                Ok(ChunkOutcome::InProgress {
                    next_offset: dto.next_offset(),
                })
            }
            status if status.is_success() => {
                let dto: ItemDto = decode_json(response, cancel).await?;
                Ok(ChunkOutcome::Complete(dto.into_domain()?))
            }
            _ => Err(error_from_response(response, cancel).await?),
        }
    }

    async fn cancel_upload_session(
        &self,
        session: &UploadSession,
        cancel: &CancelToken,
    ) -> AppResult<()> {
        validate_upload_url(session.expose_url())?;
        let response = cancel_guard(cancel, async {
            self.http
                .delete(session.expose_url())
                .send()
                .await
                .map_err(map_reqwest)
        })
        .await?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(());
        }
        check_status(response, cancel).await.map(|_| ())
    }

    async fn create_folder(&self, parent_id: &ItemId, name: &ItemName) -> AppResult<DriveItem> {
        let url = endpoints::create_folder(self.base_url(), parent_id);
        let body = serde_json::json!({
            "name": name.as_str(),
            "folder": {},
            "@microsoft.graph.conflictBehavior": "rename"
        });
        let cancel = CancelToken::new();
        let response = self
            .send_authorized(&cancel, || self.http.post(&url).json(&body))
            .await?;
        let dto: ItemDto = decode_json(response, &cancel).await?;
        dto.into_domain()
    }
}

#[async_trait]
impl SyncGateway for GraphClient {
    async fn delta(
        &self,
        cursor: Option<&DeltaToken>,
        cancel: &CancelToken,
    ) -> AppResult<DeltaPage> {
        if cancel.is_cancelled() {
            return Err(AppError::Cancelled);
        }
        let (url, first) = match cursor {
            Some(token) => {
                self.ensure_trusted_page_url(token.as_str())?;
                (token.as_str().to_string(), false)
            }
            None => (endpoints::root_delta(self.base_url()), true),
        };
        let response = match self
            .send_authorized(cancel, || {
                let request = self.http.get(&url);
                if first {
                    // Do not project the delta feed: the response must include
                    // the `deleted` facet, `parentReference`, and file hashes.
                    request.query(&[("$top", endpoints::CHILDREN_TOP)])
                } else {
                    request
                }
            })
            .await
        {
            Ok(response) => response,
            // A stale cursor is reported as 404 by some drive endpoints. Treat
            // it exactly like 410 so the engine can restart from scratch.
            Err(AppError::NotFound(_)) if !first => return Err(AppError::ResyncRequired),
            Err(error) => return Err(error),
        };
        let dto: DeltaDto = decode_json(response, cancel).await?;
        dto.into_domain()
    }

    async fn download_item(
        &self,
        item_id: &ItemId,
        sink: &mut dyn DownloadSink,
        cancel: &CancelToken,
    ) -> AppResult<u64> {
        <Self as GraphGateway>::download(self, item_id, sink, cancel).await
    }
}

/// Successful Graph responses are bounded before they are buffered. Error
/// bodies have their own, smaller cap in `graph_error_detail`.
const RESPONSE_BODY_LIMIT: usize = 8 * 1024 * 1024;

/// Polls `future` until it finishes or the token is cancelled. Dropping the
/// future on cancellation aborts the in-flight reqwest request or response
/// stream instead of waiting for a read timeout.
async fn cancel_guard<T, F>(cancel: &CancelToken, future: F) -> AppResult<T>
where
    F: Future<Output = AppResult<T>>,
{
    if cancel.is_cancelled() {
        return Err(AppError::Cancelled);
    }
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(AppError::Cancelled),
        result = future => result,
    }
}

async fn decode_json<T: serde::de::DeserializeOwned>(
    response: reqwest::Response,
    cancel: &CancelToken,
) -> AppResult<T> {
    if cancel.is_cancelled() {
        return Err(AppError::Cancelled);
    }
    if let Some(length) = response.content_length()
        && length > RESPONSE_BODY_LIMIT as u64
    {
        return Err(AppError::Protocol(
            "the Graph response is too large".to_string(),
        ));
    }
    let body = cancel_guard(cancel, async {
        let mut stream = response.bytes_stream();
        let mut body = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(map_reqwest)?;
            if body.len() + chunk.len() > RESPONSE_BODY_LIMIT {
                return Err(AppError::Protocol(
                    "the Graph response is too large".to_string(),
                ));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    })
    .await?;
    serde_json::from_slice(&body)
        .map_err(|_| AppError::Protocol("could not decode Graph response".to_string()))
}

async fn check_status(
    response: reqwest::Response,
    cancel: &CancelToken,
) -> AppResult<reqwest::Response> {
    if response.status().is_success() {
        return Ok(response);
    }
    Err(error_from_response(response, cancel).await?)
}

async fn error_from_response(
    response: reqwest::Response,
    cancel: &CancelToken,
) -> AppResult<AppError> {
    let status = response.status();
    let retry_after_ms = response
        .headers()
        .get("x-ms-retry-after-ms")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .map(|milliseconds| milliseconds.div_ceil(1000));
    let retry_after = retry_after_ms.or_else(|| {
        response
            .headers()
            .get(RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| {
                value.parse::<u64>().ok().or_else(|| {
                    httpdate::parse_http_date(value).ok().map(|at| {
                        at.duration_since(std::time::SystemTime::now())
                            .map(|duration| duration.as_secs())
                            .unwrap_or(0)
                    })
                })
            })
    });

    Ok(match status {
        StatusCode::UNAUTHORIZED => AppError::AuthRequired,
        status
            if status == StatusCode::TOO_MANY_REQUESTS
                || status == StatusCode::INTERNAL_SERVER_ERROR
                || status == StatusCode::BAD_GATEWAY
                || status == StatusCode::SERVICE_UNAVAILABLE
                || status == StatusCode::GATEWAY_TIMEOUT
                || status.as_u16() == 509 =>
        {
            AppError::Busy {
                retry_after_secs: retry_after,
            }
        }
        StatusCode::INSUFFICIENT_STORAGE => AppError::QuotaExceeded,
        StatusCode::FORBIDDEN => {
            AppError::PermissionDenied(graph_error_detail(response, cancel).await?)
        }
        StatusCode::GONE => AppError::ResyncRequired,
        StatusCode::NOT_FOUND => AppError::NotFound(graph_error_detail(response, cancel).await?),
        StatusCode::CONFLICT => AppError::Conflict(graph_error_detail(response, cancel).await?),
        _ => AppError::Protocol(format!(
            "Graph request failed with HTTP {status}: {}",
            graph_error_detail(response, cancel).await?
        )),
    })
}

/// Reads at most [`ERROR_BODY_LIMIT`] bytes of an error body so a large or
/// garbage response cannot be buffered in full.
const ERROR_BODY_LIMIT: usize = 4 * 1024;

async fn graph_error_detail(
    response: reqwest::Response,
    cancel: &CancelToken,
) -> AppResult<String> {
    let body = cancel_guard(cancel, async {
        let mut stream = response.bytes_stream();
        let mut body = Vec::new();
        while let Some(chunk) = stream.next().await {
            let Ok(chunk) = chunk else { break };
            let remaining = ERROR_BODY_LIMIT.saturating_sub(body.len());
            if remaining == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
            if body.len() >= ERROR_BODY_LIMIT {
                break;
            }
        }
        Ok(body)
    })
    .await?;
    let body = String::from_utf8_lossy(&body);
    let parsed = serde_json::from_str::<GraphErrorEnvelope>(&body).ok();
    if let Some(error) = parsed.and_then(|envelope| envelope.error) {
        let code = error.code.unwrap_or_else(|| "unknown".to_string());
        let message = error.message.unwrap_or_default();
        let detail = format!("{code}: {message}");
        return Ok(crate::text::truncate_chars(&detail, 300));
    }
    Ok(crate::text::truncate_chars(body.trim(), 300))
}

fn map_reqwest(error: reqwest::Error) -> AppError {
    // Pre-authenticated download/upload URLs (`tempauth`, SAS tokens) embed a
    // bearer-like secret in the query string. `reqwest::Error` renders the
    // request URL in `Display`, so strip it before the error can reach
    // `Transfer.error`, the UI, or the logs.
    let error = error.without_url();
    if error.is_timeout() {
        AppError::Network("request timed out".to_string())
    } else if error.is_connect() {
        AppError::Network("could not connect to the server".to_string())
    } else {
        AppError::Network(error.to_string())
    }
}
