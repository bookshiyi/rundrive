use std::collections::HashSet;

use rundrive_application::TransferSnapshot;
use rundrive_domain::{LocalPath, TransferId};

// ---------------------------------------------------------------------------
// Download destinations
// ---------------------------------------------------------------------------

/// Remembers which destinations already have a queued/running download.
///
/// The queue exposes no destination, so the UI reserves it when enqueueing and
/// releases it when the transfer becomes terminal. This prevents two transfers
/// from sharing one `.partial` file; the backend also makes the partial path
/// unique per transfer id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PendingDownloads {
    entries: Vec<(LocalPath, TransferId)>,
}

impl PendingDownloads {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn contains(&self, destination: &LocalPath) -> bool {
        self.entries
            .iter()
            .any(|(existing, _)| existing == destination)
    }

    /// Reserves the destination. Returns `false` when it is already taken.
    pub fn reserve(&mut self, destination: &LocalPath, id: TransferId) -> bool {
        if self.contains(destination) {
            return false;
        }
        self.entries.push((destination.clone(), id));
        true
    }

    pub fn release(&mut self, id: &TransferId) {
        self.entries.retain(|(_, existing)| existing != id);
    }

    /// Drops reservations that are terminal or no longer in the queue.
    pub fn retain_live(&mut self, snapshots: &[TransferSnapshot]) {
        let live: HashSet<&TransferId> = snapshots
            .iter()
            .filter(|snapshot| !snapshot.state.is_terminal())
            .map(|snapshot| &snapshot.id)
            .collect();
        self.entries.retain(|(_, id)| live.contains(id));
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}
