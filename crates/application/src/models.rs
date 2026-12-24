use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::task::{Context, Poll, Waker};

use chrono::{DateTime, Utc};
use rundrive_domain::{DriveItem, ItemId, ItemName, LocalPath, PageToken, Transfer, TransferId};

/// Which update channel the user follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum UpdateChannel {
    /// Official tagged releases only.
    #[default]
    Stable,
    /// Rolling daily builds from the main branch.
    Nightly,
}

impl UpdateChannel {
    pub const fn key(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Nightly => "nightly",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "stable" => Some(Self::Stable),
            "nightly" => Some(Self::Nightly),
            _ => None,
        }
    }

    /// Derives the build channel from the binary version.
    ///
    /// Nightly builds inject a `-nightly.YYYYMMDD.RUN` pre-release segment, so
    /// the version string is the single source of truth for the channel.
    pub fn from_version(version: &str) -> Self {
        let without_build = version.split('+').next().unwrap_or(version);
        let prerelease = without_build.split_once('-').map(|(_, rest)| rest);
        if prerelease.is_some_and(|pre| pre.starts_with("nightly.")) {
            Self::Nightly
        } else {
            Self::Stable
        }
    }
}

/// A newer release advertised by an update channel's manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInfo {
    channel: UpdateChannel,
    version: String,
    date: Option<String>,
    notes_url: Option<String>,
}

impl UpdateInfo {
    pub fn new(
        channel: UpdateChannel,
        version: impl Into<String>,
        date: Option<String>,
        notes_url: Option<String>,
    ) -> Self {
        Self {
            channel,
            version: version.into(),
            date,
            notes_url,
        }
    }

    pub fn channel(&self) -> UpdateChannel {
        self.channel
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn date(&self) -> Option<&str> {
        self.date.as_deref()
    }

    pub fn notes_url(&self) -> Option<&str> {
        self.notes_url.as_deref()
    }
}

/// What happened after a requested update install.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallOutcome {
    Installed,
    UpToDate,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListChildrenRequest {
    pub folder_id: Option<ItemId>,
    pub page: Option<PageToken>,
}

/// Cooperative cancellation handle shared with infrastructure network work.
///
/// Clones share one state. Cancelling is idempotent, and [`cancelled`] returns
/// an executor-agnostic future that wakes promptly when `cancel` is called, so
/// adapters can abort an in-flight request or body stream without polling.
///
/// [`cancelled`]: CancelToken::cancelled
#[derive(Clone, Default)]
pub struct CancelToken(Arc<CancelState>);

#[derive(Default)]
struct CancelState {
    cancelled: AtomicBool,
    next_waiter_id: AtomicU64,
    waiters: Mutex<Vec<(u64, Waker)>>,
}

impl fmt::Debug for CancelToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("CancelToken")
            .field(&self.is_cancelled())
            .finish()
    }
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        // Store the flag before taking the waiter lock: a waiter that
        // registers after this store rechecks the flag under the lock and
        // resolves immediately instead of missing the wake-up.
        self.0.cancelled.store(true, Ordering::Release);
        let waiters = {
            let mut waiters = self
                .0
                .waiters
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::take(&mut *waiters)
        };
        for (_, waker) in waiters {
            waker.wake();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::Acquire)
    }

    /// Resolves immediately when already cancelled, otherwise when `cancel`
    /// is called. Dropping the future unregisters its waker.
    pub fn cancelled(&self) -> impl Future<Output = ()> + '_ {
        CancelWaiter {
            token: self,
            waiter_id: None,
        }
    }
}

struct CancelWaiter<'a> {
    token: &'a CancelToken,
    waiter_id: Option<u64>,
}

impl Future for CancelWaiter<'_> {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.token.is_cancelled() {
            return Poll::Ready(());
        }
        let waiter_id = match self.waiter_id {
            Some(id) => id,
            None => {
                let id = self.token.0.next_waiter_id.fetch_add(1, Ordering::Relaxed);
                self.waiter_id = Some(id);
                id
            }
        };
        let mut waiters = self
            .token
            .0
            .waiters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Recheck after locking: `cancel` sets the flag before draining the
        // list, so either we see the flag here or we are in the list it drains.
        if self.token.is_cancelled() {
            return Poll::Ready(());
        }
        if let Some((_, waker)) = waiters.iter_mut().find(|(id, _)| *id == waiter_id) {
            if !waker.will_wake(cx.waker()) {
                *waker = cx.waker().clone();
            }
        } else {
            waiters.push((waiter_id, cx.waker().clone()));
        }
        Poll::Pending
    }
}

impl Drop for CancelWaiter<'_> {
    fn drop(&mut self) {
        if let Some(waiter_id) = self.waiter_id
            && let Ok(mut waiters) = self.token.0.waiters.lock()
        {
            waiters.retain(|(id, _)| *id != waiter_id);
        }
    }
}

#[derive(Debug, Clone)]
pub struct DownloadRequest {
    pub item_id: ItemId,
    pub name: ItemName,
    pub size: u64,
    pub destination: LocalPath,
    pub transfer_id: TransferId,
    pub cancel: CancelToken,
}

#[derive(Debug, Clone)]
pub struct UploadRequest {
    pub parent_id: ItemId,
    pub name: ItemName,
    pub source: LocalPath,
    pub transfer_id: TransferId,
    pub cancel: CancelToken,
}

/// A pre-authenticated Graph upload session URL.
///
/// The URL is itself a bearer capability; `Debug` redacts it so it cannot leak
/// into logs.
#[derive(Clone, PartialEq, Eq)]
pub struct UploadSession {
    upload_url: String,
}

impl UploadSession {
    pub fn new(upload_url: impl Into<String>) -> Self {
        Self {
            upload_url: upload_url.into(),
        }
    }

    /// Exposes the upload URL for the Graph client only.
    pub fn expose_url(&self) -> &str {
        &self.upload_url
    }
}

impl fmt::Debug for UploadSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("UploadSession(<redacted>)")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChunkOutcome {
    InProgress { next_offset: Option<u64> },
    Complete(DriveItem),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadResult {
    pub item: DriveItem,
    pub transfer: Transfer,
}

/// Read-only queue status for the UI status bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferQueueStatus {
    pub manually_paused: bool,
    pub rate_limited_until: Option<DateTime<Utc>>,
    pub running: usize,
    pub max_concurrent: usize,
}

impl Default for TransferQueueStatus {
    fn default() -> Self {
        Self {
            manually_paused: false,
            rate_limited_until: None,
            running: 0,
            max_concurrent: crate::transfer_queue::MAX_CONCURRENT_TRANSFERS,
        }
    }
}

impl TransferQueueStatus {
    /// True when a manual pause or an active rate-limit pause is in effect.
    pub fn is_paused(&self) -> bool {
        self.manually_paused || self.rate_limited_until.is_some()
    }
}

/// Files at or below this size use a single `PUT .../content` request.
pub const SIMPLE_UPLOAD_LIMIT: u64 = 10 * 1024 * 1024;

/// Chunk size for resumable uploads. 10 MiB is a multiple of 320 KiB, as
/// required by the Graph upload-session API.
pub const UPLOAD_CHUNK_SIZE: usize = 10 * 1024 * 1024;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_channel_keys_round_trip() {
        for channel in [UpdateChannel::Stable, UpdateChannel::Nightly] {
            assert_eq!(UpdateChannel::parse(channel.key()), Some(channel));
        }
        assert_eq!(
            UpdateChannel::parse(" Nightly\n"),
            Some(UpdateChannel::Nightly)
        );
        assert_eq!(UpdateChannel::parse("beta"), None);
    }

    #[test]
    fn build_channel_is_derived_from_the_version() {
        assert_eq!(UpdateChannel::from_version("0.1.0"), UpdateChannel::Stable);
        assert_eq!(
            UpdateChannel::from_version("0.1.0-nightly.20261219.42"),
            UpdateChannel::Nightly
        );
        assert_eq!(
            UpdateChannel::from_version("0.1.0-beta-nightly.1"),
            UpdateChannel::Stable
        );
        assert_eq!(
            UpdateChannel::from_version("0.1.0+meta-nightly.1"),
            UpdateChannel::Stable
        );
    }

    #[test]
    fn upload_chunk_size_is_a_multiple_of_320_kib() {
        const GRAPH_GRANULARITY: usize = 320 * 1024;
        assert_eq!(UPLOAD_CHUNK_SIZE % GRAPH_GRANULARITY, 0);
    }

    #[test]
    fn cancel_token_is_shared_between_clones() {
        let token = CancelToken::new();
        let clone = token.clone();
        assert!(!clone.is_cancelled());
        token.cancel();
        assert!(clone.is_cancelled());
    }

    #[test]
    fn cancelling_a_token_is_idempotent() {
        let token = CancelToken::new();
        token.cancel();
        token.cancel();
        assert!(token.is_cancelled());
    }

    #[tokio::test]
    async fn cancelled_future_wakes_when_another_clone_cancels() {
        let token = CancelToken::new();
        let canceller = token.clone();
        let wait = tokio::spawn(async move {
            canceller.cancelled().await;
            canceller.is_cancelled()
        });
        tokio::task::yield_now().await;
        token.cancel();
        let observed = tokio::time::timeout(std::time::Duration::from_secs(1), wait)
            .await
            .expect("cancelled future did not wake promptly")
            .unwrap();
        assert!(observed);
    }

    #[tokio::test]
    async fn cancelled_future_resolves_immediately_for_a_cancelled_token() {
        let token = CancelToken::new();
        token.cancel();
        tokio::time::timeout(std::time::Duration::from_secs(1), token.cancelled())
            .await
            .expect("an already-cancelled token must resolve immediately");
    }

    #[test]
    fn upload_session_debug_is_redacted() {
        let session = UploadSession::new("https://upload.example/secret-session");
        let debug = format!("{session:?}");
        assert!(!debug.contains("secret-session"));
    }
}
