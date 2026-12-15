use rundrive_domain::Transfer;

/// Asynchronous events emitted while transfers run.
///
/// Session and drive transitions are returned directly by their use cases; only
/// work that continues after a call returns needs an event channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppEvent {
    TransferUpdated {
        transfer: Transfer,
    },
    /// The queue membership or running count changed; read `transfers()` for
    /// the authoritative list.
    TransferQueueChanged,
}
