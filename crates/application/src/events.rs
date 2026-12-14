use rundrive_domain::{Account, Drive, Transfer};

/// Events emitted by use cases for the UI and the transfer queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppEvent {
    SignedIn {
        account: Account,
    },
    SessionRestored {
        account: Account,
    },
    SignedOut,
    DriveLoaded {
        drive: Drive,
    },
    TransferUpdated {
        transfer: Transfer,
    },
    /// The queue membership or running count changed; read `transfers()` for
    /// the authoritative list.
    TransferQueueChanged,
}
