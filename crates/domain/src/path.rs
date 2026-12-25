use std::fmt;
use std::path::{Path, PathBuf};

use crate::error::DomainError;
use crate::transfer::TransferId;

const NAME_MAX_CHARS: usize = 255;

/// Returns the longest prefix of `value` that fits in `max_bytes` UTF-8 bytes.
pub(crate) fn truncate_utf8_to_bytes(value: &str, max_bytes: usize) -> &str {
    let end = value.floor_char_boundary(max_bytes.min(value.len()));
    &value[..end]
}

/// A validated OneDrive item name.
///
/// The same rules are used for uploads and for validating the leaf of a local
/// download path, so a remote name can never introduce a path separator or a
/// traversal segment.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ItemName(String);

impl ItemName {
    pub fn new(raw: impl Into<String>) -> Result<Self, DomainError> {
        let raw = raw.into();
        if raw.trim().is_empty() {
            return Err(DomainError::InvalidValue {
                field: "item name",
                reason: "must not be empty".to_string(),
            });
        }
        if raw == "." || raw == ".." {
            return Err(DomainError::InvalidValue {
                field: "item name",
                reason: "must not be a traversal segment".to_string(),
            });
        }
        if raw.contains('/') || raw.contains('\\') {
            return Err(DomainError::InvalidValue {
                field: "item name",
                reason: "must not contain path separators".to_string(),
            });
        }
        if raw.chars().any(char::is_control) {
            return Err(DomainError::InvalidValue {
                field: "item name",
                reason: "must not contain control characters".to_string(),
            });
        }
        if raw.chars().count() > NAME_MAX_CHARS {
            return Err(DomainError::InvalidValue {
                field: "item name",
                reason: format!("must be at most {NAME_MAX_CHARS} characters"),
            });
        }
        Ok(Self(raw))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_inner(self) -> String {
        self.0
    }

    /// Additional rules OneDrive applies to names created by the user.
    ///
    /// Listing stays permissive because the service may already contain names
    /// with these characters; uploads and folder creation must reject them
    /// before a request is attempted.
    pub fn validate_for_upload(&self) -> Result<(), DomainError> {
        const INVALID_CHARS: [char; 9] = ['"', '*', ':', '<', '>', '?', '/', '\\', '|'];
        if let Some(found) = self.0.chars().find(|c| INVALID_CHARS.contains(c)) {
            return Err(DomainError::InvalidValue {
                field: "item name",
                reason: format!("must not contain the character {found:?}"),
            });
        }
        if self.0.ends_with('.') || self.0.ends_with(' ') {
            return Err(DomainError::InvalidValue {
                field: "item name",
                reason: "must not end with a dot or space".to_string(),
            });
        }
        let stem = self
            .0
            .split_once('.')
            .map_or(self.0.as_str(), |(stem, _)| stem);
        let upper = stem.to_ascii_uppercase();
        let reserved = matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (upper.len() == 4
                && (upper.starts_with("COM") || upper.starts_with("LPT"))
                && upper.as_bytes()[3].is_ascii_digit()
                && upper.as_bytes()[3] != b'0');
        if reserved {
            return Err(DomainError::InvalidValue {
                field: "item name",
                reason: "must not be a reserved device name".to_string(),
            });
        }
        Ok(())
    }
}

impl fmt::Display for ItemName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A local filesystem path used as a download target or upload source.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LocalPath(PathBuf);

impl LocalPath {
    pub fn new(path: PathBuf) -> Result<Self, DomainError> {
        if path.as_os_str().is_empty() {
            return Err(DomainError::InvalidValue {
                field: "local path",
                reason: "must not be empty".to_string(),
            });
        }
        Ok(Self(path))
    }

    pub fn as_path(&self) -> &Path {
        &self.0
    }

    pub fn into_path_buf(self) -> PathBuf {
        self.0
    }

    /// Returns the unique sibling path used for streaming a download, e.g.
    /// `/tmp/report.pdf.download-1.partial`.
    ///
    /// Two transfers writing to the same destination must never share a
    /// partial file, otherwise aborting one deletes the other's in-progress
    /// bytes.
    pub fn partial_path_for(&self, transfer_id: &TransferId) -> Result<PathBuf, DomainError> {
        let Some(name) = self.0.file_name() else {
            return Err(DomainError::InvalidValue {
                field: "local path",
                reason: "must have a file name".to_string(),
            });
        };
        let id = transfer_id.as_str();
        if id.contains('/') || id.contains('\\') {
            return Err(DomainError::InvalidValue {
                field: "transfer id",
                reason: "must not contain path separators".to_string(),
            });
        }
        // The staging name must fit NAME_MAX even when the destination name is
        // at OneDrive's 255-character limit. The partial file is temporary; a
        // lossy truncation of a non-UTF-8 name is safe because the destination
        // itself is never rewritten.
        let suffix = format!(".{id}.partial");
        let max_base = 255usize.saturating_sub(suffix.len()).max(1);
        let base = name.to_string_lossy();
        let partial = format!("{}{suffix}", truncate_utf8_to_bytes(&base, max_base));
        Ok(self.0.with_file_name(partial))
    }
}

impl fmt::Display for LocalPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.to_string_lossy())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_path_is_unique_per_transfer() {
        let path = LocalPath::new(PathBuf::from("/tmp/report 2026.pdf")).unwrap();
        let first = TransferId::new("download-1").unwrap();
        let second = TransferId::new("download-2").unwrap();

        assert_eq!(
            path.partial_path_for(&first).unwrap(),
            PathBuf::from("/tmp/report 2026.pdf.download-1.partial")
        );
        assert_ne!(
            path.partial_path_for(&first).unwrap(),
            path.partial_path_for(&second).unwrap()
        );
    }

    #[test]
    fn a_partial_path_fits_name_max_for_a_255_character_name() {
        let name = "x".repeat(250);
        let path = LocalPath::new(PathBuf::from(format!("/tmp/{name}"))).unwrap();
        let partial = path
            .partial_path_for(&TransferId::new("rundrive-sync:1:2").unwrap())
            .unwrap();
        let file_name = partial.file_name().unwrap().to_string_lossy();
        assert!(file_name.len() <= 255, "{} bytes", file_name.len());
        assert!(file_name.ends_with(".rundrive-sync:1:2.partial"));
    }

    #[test]
    fn partial_path_requires_a_file_name_and_a_safe_transfer_id() {
        let id = TransferId::new("download-1").unwrap();
        let root = LocalPath::new(PathBuf::from("/")).unwrap();
        assert!(root.partial_path_for(&id).is_err());

        let path = LocalPath::new(PathBuf::from("/tmp/report.pdf")).unwrap();
        let unsafe_id = TransferId::new("download/1").unwrap();
        assert!(path.partial_path_for(&unsafe_id).is_err());
    }
}
