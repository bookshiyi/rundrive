use rundrive_application::UpdateInfo;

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
    },
    Available(UpdateInfo),
    UpToDate,
    CheckFailed(String),
    InstallStarted,
    Progress {
        downloaded: u64,
        total: Option<u64>,
    },
    Installed,
    InstallFailed(String),
    /// The selected channel changed; stale results from the old channel are
    /// discarded before the new channel is checked.
    ChannelChanged,
}

/// Pure update view model: the known release, the current step, and whether a
/// failure came from a manual check.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UpdateState {
    status: UpdateStatus,
    info: Option<UpdateInfo>,
    manual: bool,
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
            UpdateAction::CheckStarted { manual } => {
                self.manual = manual;
                self.status = UpdateStatus::Checking;
            }
            UpdateAction::Available(info) => {
                self.info = Some(info);
                self.status = UpdateStatus::Available;
                self.manual = false;
            }
            UpdateAction::UpToDate => {
                // A previous "available" release is stale once the manifest no
                // longer lists it as newer.
                self.info = None;
                self.status = if self.manual {
                    UpdateStatus::UpToDate
                } else {
                    UpdateStatus::Idle
                };
                self.manual = false;
            }
            UpdateAction::CheckFailed(message) => {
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
                self.status = UpdateStatus::Downloading { downloaded, total };
            }
            UpdateAction::Installed => {
                self.status = UpdateStatus::Installed;
            }
            UpdateAction::InstallFailed(message) => {
                self.status = UpdateStatus::InstallFailed(message);
            }
            UpdateAction::ChannelChanged => {
                if !self.is_busy() {
                    self.info = None;
                    self.status = UpdateStatus::Idle;
                    self.manual = false;
                }
            }
        }
    }
}
