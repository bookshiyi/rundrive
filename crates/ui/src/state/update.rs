use rundrive_application::{UpdateChannel, UpdateInfo};

// ---------------------------------------------------------------------------
// In-app updates
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UpdateStatus {
    /// No check has run yet, or an automatic check found nothing.
    #[default]
    Idle,
    Checking,
    Available,
    UpToDate,
    Downloading {
        downloaded: u64,
        total: Option<u64>,
    },
    Installed,
    CheckFailed(String),
    InstallFailed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateAction {
    /// A startup or manual check began. Manual failures stay visible; automatic
    /// failures are silent so a flaky network never blocks the app.
    CheckStarted {
        manual: bool,
        channel: UpdateChannel,
    },
    /// Async check results carry the generation that started them; results from
    /// a superseded check or channel are ignored.
    Available {
        generation: u64,
        info: UpdateInfo,
    },
    UpToDate {
        generation: u64,
    },
    CheckFailed {
        generation: u64,
        message: String,
    },
    InstallStarted,
    Progress {
        downloaded: u64,
        total: Option<u64>,
    },
    Installed,
    InstallFailed(String),
    /// The effective channel changed; stale results from the old channel are
    /// discarded and in-flight checks are invalidated.
    ChannelChanged(UpdateChannel),
}

/// Pure update view model: the effective channel, known release, current step,
/// and generation used to reject stale async check results.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateState {
    status: UpdateStatus,
    info: Option<UpdateInfo>,
    manual: bool,
    channel: UpdateChannel,
    generation: u64,
}

impl Default for UpdateState {
    fn default() -> Self {
        Self {
            status: UpdateStatus::Idle,
            info: None,
            manual: false,
            channel: UpdateChannel::Stable,
            generation: 0,
        }
    }
}

impl UpdateState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn status(&self) -> &UpdateStatus {
        &self.status
    }

    pub fn info(&self) -> Option<&UpdateInfo> {
        self.info.as_ref()
    }

    pub fn channel(&self) -> UpdateChannel {
        self.channel
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn is_busy(&self) -> bool {
        matches!(
            self.status,
            UpdateStatus::Checking | UpdateStatus::Downloading { .. } | UpdateStatus::Installed
        )
    }

    /// True once the archive is downloading or being put in place. Unlike
    /// [`is_busy`](Self::is_busy), this excludes a cheap manifest check.
    pub fn is_installing(&self) -> bool {
        matches!(
            self.status,
            UpdateStatus::Downloading { .. } | UpdateStatus::Installed
        )
    }

    pub fn can_check(&self) -> bool {
        !self.is_busy()
    }

    pub fn can_install(&self) -> bool {
        self.info.is_some() && !self.is_busy()
    }

    pub fn apply(&mut self, action: UpdateAction) {
        match action {
            UpdateAction::CheckStarted { manual, channel } => {
                self.channel = channel;
                self.generation = self.generation.wrapping_add(1);
                self.manual = manual;
                self.status = UpdateStatus::Checking;
            }
            UpdateAction::Available { generation, info } => {
                if generation != self.generation || info.channel() != self.channel {
                    return;
                }
                self.info = Some(info);
                self.status = UpdateStatus::Available;
                self.manual = false;
            }
            UpdateAction::UpToDate { generation } => {
                if generation != self.generation {
                    return;
                }
                self.info = None;
                self.status = if self.manual {
                    UpdateStatus::UpToDate
                } else {
                    UpdateStatus::Idle
                };
                self.manual = false;
            }
            UpdateAction::CheckFailed {
                generation,
                message,
            } => {
                if generation != self.generation {
                    return;
                }
                self.status = if self.manual {
                    UpdateStatus::CheckFailed(message)
                } else {
                    UpdateStatus::Idle
                };
                self.manual = false;
            }
            UpdateAction::InstallStarted => {
                self.manual = false;
                self.status = UpdateStatus::Downloading {
                    downloaded: 0,
                    total: None,
                };
            }
            UpdateAction::Progress { downloaded, total } => {
                if matches!(self.status, UpdateStatus::Downloading { .. }) {
                    self.status = UpdateStatus::Downloading { downloaded, total };
                }
            }
            UpdateAction::Installed => {
                self.status = UpdateStatus::Installed;
            }
            UpdateAction::InstallFailed(message) => {
                self.status = UpdateStatus::InstallFailed(message);
            }
            UpdateAction::ChannelChanged(channel) => {
                if self.is_installing() {
                    return;
                }
                self.channel = channel;
                self.generation = self.generation.wrapping_add(1);
                self.info = None;
                self.status = UpdateStatus::Idle;
                self.manual = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_progress_does_not_replace_a_terminal_install_status() {
        let mut state = UpdateState::new();
        state.apply(UpdateAction::InstallStarted);
        state.apply(UpdateAction::Progress {
            downloaded: 1,
            total: Some(4),
        });
        state.apply(UpdateAction::InstallFailed("boom".to_string()));
        state.apply(UpdateAction::Progress {
            downloaded: 2,
            total: Some(4),
        });
        assert_eq!(
            state.status(),
            &UpdateStatus::InstallFailed("boom".to_string())
        );

        let mut installed = UpdateState::new();
        installed.apply(UpdateAction::InstallStarted);
        installed.apply(UpdateAction::Installed);
        installed.apply(UpdateAction::Progress {
            downloaded: 4,
            total: Some(4),
        });
        assert_eq!(installed.status(), &UpdateStatus::Installed);
    }
}
