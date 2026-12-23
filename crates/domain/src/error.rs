use thiserror::Error;

use crate::transfer::TransferState;

/// Validation and state-machine errors that originate inside the domain.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DomainError {
    #[error("{0} must not be empty")]
    EmptyId(&'static str),

    #[error("invalid {field}: {reason}")]
    InvalidValue { field: &'static str, reason: String },

    #[error("invalid transfer transition: {action} from {from}")]
    InvalidTransition {
        action: &'static str,
        from: TransferState,
    },
}

/// Errors surfaced by the application ports and use cases.
///
/// Infrastructure maps transport-specific failures into these variants so the
/// application and UI never need to know about `reqwest`, `oo7`, or Graph
/// status codes.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AppError {
    #[error(transparent)]
    Domain(#[from] DomainError),

    #[error("sign in required")]
    AuthRequired,

    #[error("not signed in")]
    NotSignedIn,

    #[error("permission denied: {0}")]
    PermissionDenied(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("the delta cursor is no longer valid; a full rescan is required")]
    ResyncRequired,

    #[error("conflict: {0}")]
    Conflict(String),

    #[error("OneDrive storage quota exceeded")]
    QuotaExceeded,

    #[error("the upload session expired")]
    UploadSessionExpired,

    #[error("{}", busy_message(*retry_after_secs))]
    Busy { retry_after_secs: Option<u64> },

    #[error("network error: {0}")]
    Network(String),

    #[error("i/o error: {0}")]
    Io(String),

    #[error("operation cancelled")]
    Cancelled,

    #[error("configuration error: {0}")]
    Configuration(String),

    #[error("unexpected server response: {0}")]
    Protocol(String),

    #[error("{0}")]
    Unsupported(&'static str),

    #[error("{0}")]
    Other(String),
}

fn busy_message(retry_after_secs: Option<u64>) -> String {
    match retry_after_secs {
        Some(seconds) => format!("service busy; retry after {seconds}s"),
        None => "service busy; retry later".to_string(),
    }
}

impl AppError {
    pub fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancelled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_message_includes_retry_after_when_present() {
        assert_eq!(
            AppError::Busy {
                retry_after_secs: Some(30)
            }
            .to_string(),
            "service busy; retry after 30s"
        );
        assert_eq!(
            AppError::Busy {
                retry_after_secs: None
            }
            .to_string(),
            "service busy; retry later"
        );
    }
}
