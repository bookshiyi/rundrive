use std::fmt;

use crate::error::DomainError;
use crate::ids::{ItemId, validate_id};
use crate::path::ItemName;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TransferId(String);

impl TransferId {
    pub fn new(raw: impl Into<String>) -> Result<Self, DomainError> {
        let raw = raw.into();
        Ok(Self(validate_id(&raw, "transfer id", 128)?))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TransferId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TransferDirection {
    Upload,
    Download,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TransferState {
    Queued,
    Running,
    Failed,
    Done,
    Cancelled,
}

impl TransferState {
    /// Finished rows drop out of the active count and can be cleared.
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Cancelled)
    }

    /// Work that holds a queue slot or is waiting for one.
    ///
    /// `Failed` is retryable but not active: a failed row stays visible without
    /// counting as running work.
    pub fn is_active(self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }
}

impl fmt::Display for TransferState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Failed => "failed",
            Self::Done => "done",
            Self::Cancelled => "cancelled",
        };
        f.write_str(name)
    }
}

/// A single upload or download job.
///
/// The state machine is deliberately small and fully unit-tested; the
/// application layer is the only place allowed to drive it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transfer {
    id: TransferId,
    direction: TransferDirection,
    item_id: Option<ItemId>,
    name: ItemName,
    state: TransferState,
    bytes_done: u64,
    bytes_total: u64,
    speed_bps: u64,
    error: Option<String>,
}

impl Transfer {
    pub fn new(
        id: TransferId,
        direction: TransferDirection,
        item_id: Option<ItemId>,
        name: ItemName,
        bytes_total: u64,
    ) -> Self {
        Self {
            id,
            direction,
            item_id,
            name,
            state: TransferState::Queued,
            bytes_done: 0,
            bytes_total,
            speed_bps: 0,
            error: None,
        }
    }

    pub fn id(&self) -> &TransferId {
        &self.id
    }

    pub fn direction(&self) -> TransferDirection {
        self.direction
    }

    pub fn item_id(&self) -> Option<&ItemId> {
        self.item_id.as_ref()
    }

    pub fn name(&self) -> &ItemName {
        &self.name
    }

    pub fn state(&self) -> TransferState {
        self.state
    }

    pub fn bytes_done(&self) -> u64 {
        self.bytes_done
    }

    pub fn bytes_total(&self) -> u64 {
        self.bytes_total
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Last measured transfer speed in bytes per second, or the final average
    /// speed for a completed transfer. Zero while queued or after a reset.
    pub fn speed_bps(&self) -> u64 {
        self.speed_bps
    }

    pub fn progress_percent(&self) -> u8 {
        if self.state == TransferState::Done {
            return 100;
        }
        if self.bytes_total == 0 {
            return 0;
        }
        (self.bytes_done.saturating_mul(100) / self.bytes_total).min(100) as u8
    }

    /// Unquantized progress fraction in `0.0..=1.0` for smooth progress bars.
    pub fn progress_fraction(&self) -> f64 {
        if self.state == TransferState::Done {
            return 1.0;
        }
        if self.bytes_total == 0 {
            return 0.0;
        }
        (self.bytes_done as f64 / self.bytes_total as f64).clamp(0.0, 1.0)
    }

    pub fn set_speed(&mut self, bytes_per_sec: u64) -> Result<(), DomainError> {
        if self.state != TransferState::Running {
            return Err(self.invalid_transition("set speed", self.state));
        }
        self.speed_bps = bytes_per_sec;
        Ok(())
    }

    pub fn start(&mut self) -> Result<(), DomainError> {
        match self.state {
            TransferState::Queued => {
                self.state = TransferState::Running;
                self.speed_bps = 0;
                self.error = None;
                Ok(())
            }
            from => Err(self.invalid_transition("start", from)),
        }
    }

    pub fn advance(&mut self, delta: u64) -> Result<(), DomainError> {
        if self.state != TransferState::Running {
            return Err(self.invalid_transition("advance", self.state));
        }
        let next = self
            .bytes_done
            .checked_add(delta)
            .ok_or_else(|| DomainError::InvalidValue {
                field: "transfer progress",
                reason: "byte counter overflowed".to_string(),
            })?;
        if next > self.bytes_total {
            return Err(DomainError::InvalidValue {
                field: "transfer progress",
                reason: "progress exceeds total size".to_string(),
            });
        }
        self.bytes_done = next;
        Ok(())
    }

    /// Resets progress to zero, e.g. when an upload session expired and the
    /// whole file must be sent again from offset 0.
    pub fn rewind(&mut self) -> Result<(), DomainError> {
        if self.state != TransferState::Running {
            return Err(self.invalid_transition("rewind", self.state));
        }
        self.bytes_done = 0;
        self.speed_bps = 0;
        Ok(())
    }

    /// Moves the progress cursor to an absolute byte offset.
    ///
    /// Upload sessions report the next byte range they expect, which can move
    /// forward or backward relative to the last chunk. Progress must follow that
    /// cursor instead of blindly counting bytes sent.
    pub fn set_progress(&mut self, bytes_done: u64) -> Result<(), DomainError> {
        if self.state != TransferState::Running {
            return Err(self.invalid_transition("set progress", self.state));
        }
        if bytes_done > self.bytes_total {
            return Err(DomainError::InvalidValue {
                field: "transfer progress",
                reason: "progress exceeds total size".to_string(),
            });
        }
        self.bytes_done = bytes_done;
        Ok(())
    }

    /// Advances download progress without enforcing the listing size.
    ///
    /// A remote file can grow between listing and download; the bytes actually
    /// streamed are authoritative for downloads. Uploads must stay strict and
    /// use [`Transfer::advance`].
    pub fn advance_saturating(&mut self, delta: u64) -> Result<(), DomainError> {
        if self.state != TransferState::Running {
            return Err(self.invalid_transition("advance", self.state));
        }
        if self.direction != TransferDirection::Download {
            return Err(DomainError::InvalidValue {
                field: "transfer progress",
                reason: "only downloads may exceed the listed size".to_string(),
            });
        }
        self.bytes_done = self.bytes_done.saturating_add(delta);
        Ok(())
    }

    pub fn fail(&mut self, message: impl Into<String>) -> Result<(), DomainError> {
        match self.state {
            TransferState::Queued | TransferState::Running => {
                self.state = TransferState::Failed;
                self.speed_bps = 0;
                self.error = Some(message.into());
                Ok(())
            }
            from => Err(self.invalid_transition("fail", from)),
        }
    }

    pub fn complete(&mut self) -> Result<(), DomainError> {
        match self.state {
            TransferState::Running => {
                self.state = TransferState::Done;
                self.bytes_done = self.bytes_total;
                self.error = None;
                Ok(())
            }
            from => Err(self.invalid_transition("complete", from)),
        }
    }

    /// Completes a transfer using the byte count actually transferred.
    ///
    /// Downloads may have streamed more bytes than the size reported when the
    /// folder was listed, so completion must not overwrite the real count with
    /// the stale total.
    pub fn complete_with_bytes(&mut self, bytes_done: u64) -> Result<(), DomainError> {
        match self.state {
            TransferState::Running => {
                self.state = TransferState::Done;
                self.bytes_done = bytes_done;
                self.error = None;
                Ok(())
            }
            from => Err(self.invalid_transition("complete", from)),
        }
    }

    pub fn cancel(&mut self) -> Result<(), DomainError> {
        match self.state {
            TransferState::Queued | TransferState::Running | TransferState::Failed => {
                self.state = TransferState::Cancelled;
                self.speed_bps = 0;
                Ok(())
            }
            from => Err(self.invalid_transition("cancel", from)),
        }
    }

    fn invalid_transition(&self, action: &'static str, from: TransferState) -> DomainError {
        DomainError::InvalidTransition { action, from }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn transfer(total: u64) -> Transfer {
        Transfer::new(
            TransferId::new("t").unwrap(),
            TransferDirection::Upload,
            None,
            ItemName::new("file.bin").unwrap(),
            total,
        )
    }

    #[test]
    fn failed_transfer_keeps_progress_and_cannot_restart_itself() {
        let mut transfer = transfer(10);
        transfer.start().unwrap();
        transfer.advance(4).unwrap();
        transfer.fail("boom").unwrap();
        assert_eq!(transfer.bytes_done(), 4);
        assert_eq!(transfer.state(), TransferState::Failed);
        assert!(transfer.start().is_err());
    }

    #[test]
    fn rewind_resets_progress_only_while_running() {
        let mut transfer = transfer(10);
        assert!(transfer.rewind().is_err(), "queued transfers cannot rewind");
        transfer.start().unwrap();
        transfer.advance(7).unwrap();
        transfer.rewind().unwrap();
        assert_eq!(transfer.bytes_done(), 0);
        assert_eq!(transfer.state(), TransferState::Running);
    }

    #[test]
    fn set_progress_moves_forward_or_backward_but_stays_within_total() {
        let mut transfer = transfer(10);
        transfer.start().unwrap();
        transfer.set_progress(6).unwrap();
        assert_eq!(transfer.bytes_done(), 6);
        transfer.set_progress(2).unwrap();
        assert_eq!(transfer.bytes_done(), 2);
        assert!(transfer.set_progress(11).is_err());
        assert_eq!(transfer.bytes_done(), 2);
    }

    #[test]
    fn downloads_may_complete_with_more_bytes_than_the_listed_size() {
        let mut transfer = Transfer::new(
            TransferId::new("d").unwrap(),
            TransferDirection::Download,
            None,
            ItemName::new("report.pdf").unwrap(),
            8,
        );
        transfer.start().unwrap();
        transfer.advance_saturating(12).unwrap();
        assert_eq!(transfer.bytes_done(), 12);
        transfer.complete_with_bytes(12).unwrap();
        assert_eq!(transfer.state(), TransferState::Done);
        assert_eq!(transfer.bytes_done(), 12);
        assert_eq!(transfer.bytes_total(), 8);
        assert_eq!(transfer.progress_percent(), 100);
    }

    #[test]
    fn uploads_cannot_use_the_saturating_download_path() {
        let mut transfer = transfer(8);
        transfer.start().unwrap();
        assert!(transfer.advance_saturating(12).is_err());
        assert_eq!(transfer.bytes_done(), 0);
    }

    #[test]
    fn progress_fraction_keeps_sub_percent_progress() {
        let mut transfer = transfer(1000);
        transfer.start().unwrap();
        transfer.advance(1).unwrap();
        assert_eq!(transfer.progress_percent(), 0);
        assert!((transfer.progress_fraction() - 0.001).abs() < 1e-9);
        transfer.complete().unwrap();
        assert_eq!(transfer.progress_fraction(), 1.0);
    }

    #[test]
    fn speed_is_set_only_while_running_and_cleared_when_progress_restarts_or_fails() {
        let mut failed = transfer(100);
        assert_eq!(failed.speed_bps(), 0);
        assert!(
            failed.set_speed(1024).is_err(),
            "queued transfers have no speed"
        );

        failed.start().unwrap();
        failed.set_speed(1024).unwrap();
        assert_eq!(failed.speed_bps(), 1024);

        failed.rewind().unwrap();
        assert_eq!(failed.speed_bps(), 0);

        failed.set_speed(512).unwrap();
        failed.fail("offline").unwrap();
        assert_eq!(failed.speed_bps(), 0);

        let mut completed = transfer(100);
        completed.start().unwrap();
        completed.set_speed(768).unwrap();
        completed.complete().unwrap();
        assert_eq!(
            completed.speed_bps(),
            768,
            "completed rows keep the last measured average speed"
        );
    }
}
