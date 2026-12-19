use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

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

/// Cooperative cancellation flag shared with the infrastructure streaming loop.
#[derive(Debug, Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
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
    fn upload_session_debug_is_redacted() {
        let session = UploadSession::new("https://upload.example/secret-session");
        let debug = format!("{session:?}");
        assert!(!debug.contains("secret-session"));
    }
}
