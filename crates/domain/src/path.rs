use std::fmt;
use std::path::{Path, PathBuf};

use crate::error::DomainError;
use crate::transfer::TransferId;

const NAME_MAX_CHARS: usize = 255;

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
        let stem = self.0.split('.').next().unwrap_or(&self.0);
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

/// Absolute remote path made of validated segments.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct RemotePath {
    segments: Vec<ItemName>,
}

impl RemotePath {
    pub fn root() -> Self {
        Self {
            segments: Vec::new(),
        }
    }

    pub fn parse(raw: &str) -> Result<Self, DomainError> {
        if raw.is_empty() {
            return Err(DomainError::InvalidValue {
                field: "remote path",
                reason: "must not be empty".to_string(),
            });
        }
        if raw == "/" {
            return Ok(Self::root());
        }
        if !raw.starts_with('/') {
            return Err(DomainError::InvalidValue {
                field: "remote path",
                reason: "must be absolute".to_string(),
            });
        }
        let trimmed = raw.trim_end_matches('/');
        let mut segments = Vec::new();
        for segment in trimmed.split('/').skip(1) {
            segments.push(ItemName::new(segment)?);
        }
        Ok(Self { segments })
    }

    pub fn from_segments(segments: Vec<ItemName>) -> Self {
        Self { segments }
    }

    pub fn is_root(&self) -> bool {
        self.segments.is_empty()
    }

    pub fn segments(&self) -> &[ItemName] {
        &self.segments
    }

    pub fn child(&self, name: &ItemName) -> Self {
        let mut segments = self.segments.clone();
        segments.push(name.clone());
        Self { segments }
    }

    pub fn parent(&self) -> Option<Self> {
        if self.is_root() {
            return None;
        }
        let mut segments = self.segments.clone();
        segments.pop();
        Some(Self { segments })
    }

    pub fn name(&self) -> Option<&ItemName> {
        self.segments.last()
    }
}

impl fmt::Display for RemotePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.segments.is_empty() {
            return f.write_str("/");
        }
        for segment in &self.segments {
            write!(f, "/{segment}")?;
        }
        Ok(())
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

    pub fn file_name(&self) -> Option<&str> {
        self.0.file_name().and_then(|name| name.to_str())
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
        let mut partial = name.to_os_string();
        partial.push(".");
        partial.push(id);
        partial.push(".partial");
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
    fn partial_path_requires_a_file_name_and_a_safe_transfer_id() {
        let id = TransferId::new("download-1").unwrap();
        let root = LocalPath::new(PathBuf::from("/")).unwrap();
        assert!(root.partial_path_for(&id).is_err());

        let path = LocalPath::new(PathBuf::from("/tmp/report.pdf")).unwrap();
        let unsafe_id = TransferId::new("download/1").unwrap();
        assert!(path.partial_path_for(&unsafe_id).is_err());
    }
}
