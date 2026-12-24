use rundrive_domain::Account;

// ---------------------------------------------------------------------------
// Session
// ---------------------------------------------------------------------------

/// Monotonic id of the current session lifecycle.
///
/// It changes at every session start/teardown, so async results from a
/// previous session (even for the same account) cannot be mistaken for current
/// ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct UiSessionId(u64);

impl UiSessionId {
    pub(crate) fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionStatus {
    Checking,
    SignedOut,
    SigningIn,
    SignedIn(Account),
    Error(String),
    /// Local session state was cleared, but credential deletion reported an
    /// error that the user still needs to see.
    SignedOutWithError(String),
}

impl SessionStatus {
    pub fn error(&self) -> Option<&str> {
        match self {
            Self::Error(message) | Self::SignedOutWithError(message) => Some(message),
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
