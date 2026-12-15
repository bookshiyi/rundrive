use rundrive_application::{TransferQueueStatus, TransferSnapshot};
use rundrive_domain::{Transfer, TransferState};

use crate::components::format::format_local_time;

// ---------------------------------------------------------------------------
// Transfer queue
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueAction {
    /// Authoritative refresh after reading `AppServices::transfers()`.
    Refreshed {
        transfers: Vec<TransferSnapshot>,
        status: TransferQueueStatus,
    },
    /// A single `AppEvent::TransferUpdated`; upserts by transfer id.
    Updated(Transfer),
    /// `clear_finished()` ran; drop done/cancelled rows.
    FinishedCleared,
    PauseChanged(bool),
    Failed(String),
    DismissedError,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QueueState {
    transfers: Vec<TransferSnapshot>,
    status: TransferQueueStatus,
    last_error: Option<String>,
}

impl QueueState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn transfers(&self) -> &[TransferSnapshot] {
        &self.transfers
    }

    pub fn status(&self) -> &TransferQueueStatus {
        &self.status
    }

    pub fn is_paused(&self) -> bool {
        self.status.is_paused()
    }

    pub fn is_rate_limited(&self) -> bool {
        self.status.rate_limited_until.is_some()
    }

    /// Label for the queue pause button.
    ///
    /// A rate-limited queue is paused by the server, not by the user, and the
    /// button cannot clear that, so it says so instead of offering "Resume".
    pub fn pause_button_label(&self) -> &'static str {
        if self.is_rate_limited() {
            "Rate limited"
        } else if self.status.manually_paused {
            "Resume"
        } else {
            "Pause"
        }
    }

    /// False while the pause is owned by a rate limit rather than the user.
    pub fn can_toggle_pause(&self) -> bool {
        !self.is_rate_limited()
    }

    /// The manual pause value a toggle should write.
    pub fn next_manual_pause(&self) -> bool {
        !self.status.manually_paused
    }

    pub fn active_count(&self) -> usize {
        self.transfers
            .iter()
            .filter(|transfer| !transfer.state.is_terminal())
            .count()
    }

    /// True when an update restart would interrupt work (queued, running, or
    /// paused transfers). Failed transfers do not block an update.
    pub fn has_active_transfers(&self) -> bool {
        self.transfers.iter().any(|transfer| {
            !matches!(
                transfer.state,
                TransferState::Done | TransferState::Cancelled | TransferState::Failed
            )
        })
    }

    pub fn has_finished(&self) -> bool {
        self.transfers.iter().any(|transfer| {
            matches!(
                transfer.state,
                TransferState::Done | TransferState::Cancelled
            )
        })
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn status_text(&self) -> String {
        if let Some(until) = self.status.rate_limited_until {
            return format!("Rate limited until {}", format_local_time(until));
        }
        if self.status.manually_paused {
            return "Paused".to_string();
        }
        if self.status.running > 0 {
            return format!("{} transferring", self.status.running);
        }
        if self.active_count() > 0 {
            return "Queued".to_string();
        }
        "Idle".to_string()
    }

    pub fn summary_text(&self) -> String {
        let active = self.active_count();
        if active == 0 {
            return self.status_text();
        }
        format!("{active} active · {}", self.status_text())
    }

    pub fn clear(&mut self) {
        self.transfers.clear();
        self.last_error = None;
        self.status = TransferQueueStatus::default();
    }

    pub fn apply(&mut self, action: QueueAction) {
        match action {
            QueueAction::Refreshed { transfers, status } => {
                self.transfers = transfers;
                self.status = status;
                // A successful read proves the previous action's error is over.
                self.last_error = None;
            }
            QueueAction::Updated(transfer) => {
                let snapshot = TransferSnapshot::from(&transfer);
                match self
                    .transfers
                    .iter_mut()
                    .find(|existing| existing.id == snapshot.id)
                {
                    Some(existing) => *existing = snapshot,
                    None => self.transfers.push(snapshot),
                }
            }
            QueueAction::FinishedCleared => {
                self.transfers
                    .retain(|transfer| !transfer.state.is_terminal());
            }
            QueueAction::PauseChanged(paused) => {
                // Only the manual half changes: an active rate limit still keeps
                // the queue paused until the authoritative refresh says otherwise.
                self.status.manually_paused = paused;
            }
            QueueAction::Failed(message) => self.last_error = Some(message),
            QueueAction::DismissedError => self.last_error = None,
        }
    }
}
