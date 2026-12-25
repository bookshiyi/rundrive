use rundrive_application::TransferQueueStatus;
use rundrive_domain::{Transfer, TransferDirection, TransferState};

use crate::components::format::format_local_time;

// ---------------------------------------------------------------------------
// Transfer queue
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueAction {
    /// Authoritative refresh after reading `AppServices::transfers()`.
    Refreshed {
        transfers: Vec<Transfer>,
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
    transfers: Vec<Transfer>,
    status: TransferQueueStatus,
    last_error: Option<String>,
}

impl QueueState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn transfers(&self) -> &[Transfer] {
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
            .filter(|transfer| transfer.state().is_active())
            .count()
    }

    /// True when an update restart would interrupt work. Failed transfers stay
    /// retryable but do not block an update.
    pub fn has_active_transfers(&self) -> bool {
        self.active_count() > 0
    }

    pub fn has_finished(&self) -> bool {
        self.transfers
            .iter()
            .any(|transfer| transfer.state().is_terminal())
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

    /// Aggregate bytes across running transfers.
    ///
    /// Queued uploads do not know their size yet, so counting queued rows would
    /// make the overall total depend on the transfer direction.
    pub fn overall_bytes(&self) -> (u64, u64) {
        self.transfers
            .iter()
            .filter(|transfer| transfer.state() == TransferState::Running)
            .fold((0, 0), |(done, total), transfer| {
                (
                    done.saturating_add(transfer.bytes_done()),
                    total.saturating_add(transfer.bytes_total()),
                )
            })
    }

    /// Overall progress fraction in `0.0..=1.0` for running transfers.
    pub fn overall_progress(&self) -> f64 {
        let (done, total) = self.overall_bytes();
        if total == 0 {
            0.0
        } else {
            (done as f64 / total as f64).clamp(0.0, 1.0)
        }
    }

    /// Sum of running transfer speeds for one direction.
    pub fn speed_bps(&self, direction: TransferDirection) -> u64 {
        self.transfers
            .iter()
            .filter(|transfer| {
                transfer.state() == TransferState::Running && transfer.direction() == direction
            })
            .fold(0, |sum, transfer| sum.saturating_add(transfer.speed_bps()))
    }

    pub fn upload_speed_bps(&self) -> u64 {
        self.speed_bps(TransferDirection::Upload)
    }

    pub fn download_speed_bps(&self) -> u64 {
        self.speed_bps(TransferDirection::Download)
    }

    pub fn overall_speed_bps(&self) -> u64 {
        self.upload_speed_bps()
            .saturating_add(self.download_speed_bps())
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
                match self
                    .transfers
                    .iter_mut()
                    .find(|existing| existing.id() == transfer.id())
                {
                    Some(existing) => *existing = transfer,
                    None => self.transfers.push(transfer),
                }
            }
            QueueAction::FinishedCleared => {
                self.transfers
                    .retain(|transfer| !transfer.state().is_terminal());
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
