use std::fmt;
use std::path::{Path, PathBuf};

use crate::error::DomainError;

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

    /// Returns the sibling path used for streaming writes, e.g.
    /// `/tmp/report.pdf.partial`.
    pub fn partial_path(&self) -> PathBuf {
        let mut name = self
            .0
            .file_name()
            .map(|n| n.to_os_string())
            .unwrap_or_default();
        name.push(".partial");
        self.0.with_file_name(name)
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
    fn partial_path_is_a_sibling_with_suffix() {
        let path = LocalPath::new(PathBuf::from("/tmp/report 2026.pdf")).unwrap();
        assert_eq!(
            path.partial_path(),
            PathBuf::from("/tmp/report 2026.pdf.partial")
        );
    }
}
