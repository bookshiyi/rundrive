use rundrive_domain::Account;

// ---------------------------------------------------------------------------
// Session
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionStatus {
    Checking,
    SignedOut,
    SigningIn,
    SignedIn(Account),
    Error(String),
}

impl SessionStatus {
    pub fn error(&self) -> Option<&str> {
        match self {
            Self::Error(message) => Some(message),
            _ => None,
        }
    }
}

/// Which screen the shell shows next to the sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Screen {
    #[default]
    Files,
    Transfers,
    Settings,
}
