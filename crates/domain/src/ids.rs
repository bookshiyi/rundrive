use std::fmt;

use crate::error::DomainError;

const ACCOUNT_ID_MAX: usize = 128;
const DRIVE_ID_MAX: usize = 512;
const ITEM_ID_MAX: usize = 1024;
const PAGE_TOKEN_MAX: usize = 8192;
const REFRESH_TOKEN_MAX: usize = 16 * 1024;

pub(crate) fn validate_id(
    raw: &str,
    field: &'static str,
    max: usize,
) -> Result<String, DomainError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(DomainError::EmptyId(field));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(DomainError::InvalidValue {
            field,
            reason: "must not contain control characters".to_string(),
        });
    }
    if trimmed.chars().count() > max {
        return Err(DomainError::InvalidValue {
            field,
            reason: format!("must be at most {max} characters"),
        });
    }
    Ok(trimmed.to_string())
}

macro_rules! string_id {
    ($name:ident, $field:literal, $max:ident) => {
        #[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(String);

        impl $name {
            pub fn new(raw: impl Into<String>) -> Result<Self, DomainError> {
                let raw = raw.into();
                Ok(Self(validate_id(&raw, $field, $max)?))
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }

            pub fn into_inner(self) -> String {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({:?})", stringify!($name), self.0)
            }
        }
    };
}

string_id!(AccountId, "account id", ACCOUNT_ID_MAX);
string_id!(DriveId, "drive id", DRIVE_ID_MAX);
string_id!(ItemId, "item id", ITEM_ID_MAX);

/// Opaque `@odata.nextLink` page cursor.
///
/// The domain never parses or constructs pagination URLs; it only carries the
/// opaque token between the application layer and the Graph gateway.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct PageToken(String);

impl PageToken {
    pub fn new(raw: impl Into<String>) -> Result<Self, DomainError> {
        let raw = raw.into();
        Ok(Self(validate_id(&raw, "page token", PAGE_TOKEN_MAX)?))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_inner(self) -> String {
        self.0
    }
}

impl fmt::Display for PageToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for PageToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("PageToken").field(&"<opaque>").finish()
    }
}

/// Refresh token stored only in the OS keyring / Secret Service.
///
/// `Debug` never exposes the secret, and `Display` is intentionally not
/// implemented so a token cannot be interpolated into a log line by accident.
#[derive(Clone, PartialEq, Eq)]
pub struct RefreshToken(String);

impl RefreshToken {
    pub fn new(raw: impl Into<String>) -> Result<Self, DomainError> {
        let raw = raw.into();
        if raw.trim().is_empty() {
            return Err(DomainError::EmptyId("refresh token"));
        }
        if raw.chars().any(char::is_control) {
            return Err(DomainError::InvalidValue {
                field: "refresh token",
                reason: "must not contain control characters".to_string(),
            });
        }
        if raw.len() > REFRESH_TOKEN_MAX {
            return Err(DomainError::InvalidValue {
                field: "refresh token",
                reason: "token is too long".to_string(),
            });
        }
        Ok(Self(raw))
    }

    /// Exposes the raw token for the secret store only.
    pub fn expose_secret(&self) -> &str {
        &self.0
    }

    /// Keeps `expose_secret` explicit at call sites that intentionally move it.
    pub fn into_secret(self) -> String {
        self.0
    }
}

impl fmt::Debug for RefreshToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RefreshToken(<redacted>)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_token_debug_is_redacted() {
        let token = RefreshToken::new("super-secret").unwrap();
        let debug = format!("{token:?}");
        assert!(!debug.contains("super-secret"));
        assert!(debug.contains("redacted"));
    }
}
