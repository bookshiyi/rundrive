//! Pure view-model state for the whole window.
//!
//! Each screen owns a small reducer in its own module; [`UiState`] is the only
//! type the UI layer holds.

mod browser;
mod queue;
mod session;
mod settings;
mod update;

pub use browser::{BreadcrumbSegment, BrowserAction, BrowserState, FolderStatus};
pub use queue::{QueueAction, QueueState};
pub use session::{Screen, SessionStatus, UiSessionId};
pub use settings::{SettingsAction, SettingsState, ThemeChoice};
pub use update::{UpdateAction, UpdateState, UpdateStatus};

use rundrive_application::{AppEvent, TransferQueueStatus};
use rundrive_domain::{Account, AccountId, Drive, Transfer};

use crate::components::format::format_bytes;

// ---------------------------------------------------------------------------
// Top-level UI state
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiAction {
    RestoreStarted,
    RestoreFinished(Option<Account>),
    RestoreFailed(String),
    SignInStarted,
    SignInFinished(Account),
    SignOutStarted,
    SignedOut,
    SignedOutWithError(String),
    DriveLoaded {
        session_id: UiSessionId,
        account_id: AccountId,
        drive: Drive,
    },
    DriveLoadFailed {
        session_id: UiSessionId,
        account_id: AccountId,
        message: String,
    },
    TransferUpdated(Transfer),
    Failed(String),
    ShowScreen(Screen),
    /// Collapse the shell sidebar to icons, or expand it again.
    ToggleSidebar,
    Browser(BrowserAction),
    /// Re-read the authoritative queue on the foreground.
    QueueRefreshRequested,
    /// Authoritative queue snapshot tagged with the session that requested it.
    QueueRefreshed {
        session_id: UiSessionId,
        transfers: Vec<Transfer>,
        status: TransferQueueStatus,
    },
    /// Local, synchronous queue actions (not snapshots from another session).
    Queue(QueueAction),
    Settings(SettingsAction),
    Update(UpdateAction),
    DismissMessage,
}

/// Pure view-model state for the whole window.
///
/// Keeping reduction independent of the UI framework makes the state machine
/// unit-testable without a window, executor, or network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiState {
    session_id: UiSessionId,
    status: SessionStatus,
    drive: Option<Drive>,
    message: Option<String>,
    screen: Screen,
    sidebar_collapsed: bool,
    browser: BrowserState,
    queue: QueueState,
    settings: SettingsState,
    update: UpdateState,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            session_id: UiSessionId::default(),
            status: SessionStatus::Checking,
            drive: None,
            message: None,
            screen: Screen::Files,
            sidebar_collapsed: false,
            browser: BrowserState::new(),
            queue: QueueState::new(),
            settings: SettingsState::new(),
            update: UpdateState::new(),
        }
    }
}

impl UiState {
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    pub fn signed_out() -> Self {
        Self {
            status: SessionStatus::SignedOut,
            ..Self::default()
        }
    }

    /// Test/constructor helper for a ready browser with a signed-in account.
    pub fn signed_in(account: Account, drive: Drive) -> Self {
        let mut state = Self::default();
        let account_id = account.id().clone();
        state.apply(UiAction::RestoreFinished(Some(account)));
        let session_id = state.session_id();
        state.apply(UiAction::DriveLoaded {
            session_id,
            account_id,
            drive,
        });
        state
    }

    /// Id of the current session lifecycle. Async drive/queue results must
    /// carry the value that was current when they were requested.
    pub fn session_id(&self) -> UiSessionId {
        self.session_id
    }

    pub fn status(&self) -> &SessionStatus {
        &self.status
    }

    pub fn account(&self) -> Option<&Account> {
        match &self.status {
            SessionStatus::SignedIn(account) => Some(account),
            _ => None,
        }
    }

    pub fn drive(&self) -> Option<&Drive> {
        self.drive.as_ref()
    }

    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    pub fn screen(&self) -> Screen {
        self.screen
    }

    /// Icons-only sidebar. Starts expanded and is not persisted.
    pub fn sidebar_collapsed(&self) -> bool {
        self.sidebar_collapsed
    }

    pub fn browser(&self) -> &BrowserState {
        &self.browser
    }

    pub fn queue(&self) -> &QueueState {
        &self.queue
    }

    pub fn settings(&self) -> &SettingsState {
        &self.settings
    }

    pub fn update(&self) -> &UpdateState {
        &self.update
    }

    pub fn is_busy(&self) -> bool {
        matches!(
            self.status,
            SessionStatus::Checking | SessionStatus::SigningIn
        )
    }

    pub fn is_signed_in(&self) -> bool {
        matches!(self.status, SessionStatus::SignedIn(_))
    }

    pub fn can_sign_in(&self) -> bool {
        matches!(
            self.status,
            SessionStatus::SignedOut
                | SessionStatus::Error(_)
                | SessionStatus::SignedOutWithError(_)
        )
    }

    fn bump_session(&mut self) {
        self.session_id = self.session_id.next();
    }

    fn reset_session(&mut self, status: SessionStatus) {
        self.bump_session();
        self.status = status;
        self.drive = None;
        self.message = None;
        self.screen = Screen::Files;
        self.browser.clear();
        self.queue.clear();
        // Settings are app-wide (theme) and survive sign-out.
    }

    pub fn status_text(&self) -> String {
        match &self.status {
            SessionStatus::Checking => "Checking your saved session…".to_string(),
            SessionStatus::SignedOut => {
                "Sign in to browse and transfer files in your OneDrive.".to_string()
            }
            SessionStatus::SigningIn => {
                "Waiting for Microsoft sign-in in your browser…".to_string()
            }
            SessionStatus::SignedIn(account) => {
                format!("Signed in as {}.", account.display_name())
            }
            SessionStatus::Error(_) => "Sign-in could not be completed.".to_string(),
            SessionStatus::SignedOutWithError(_) => {
                "Signed out locally, but saved credentials could not be fully removed.".to_string()
            }
        }
    }

    pub fn quota_text(&self) -> Option<String> {
        let quota = self.drive.as_ref()?.quota()?;
        Some(format!(
            "{} free of {}",
            format_bytes(quota.remaining),
            format_bytes(quota.total)
        ))
    }

    pub fn apply(&mut self, action: UiAction) {
        match action {
            UiAction::RestoreStarted => {
                self.bump_session();
                self.status = SessionStatus::Checking;
                self.message = None;
            }
            UiAction::RestoreFinished(Some(account)) => {
                // Do not bump here: the same restore flow immediately delivers
                // `DriveLoaded` tagged with the id captured at `RestoreStarted`.
                self.status = SessionStatus::SignedIn(account);
                self.message = None;
            }
            UiAction::RestoreFinished(None) => {
                self.bump_session();
                self.status = SessionStatus::SignedOut;
                self.message = None;
            }
            UiAction::RestoreFailed(message) => {
                self.bump_session();
                self.status = SessionStatus::Error(message);
                self.message = None;
            }
            UiAction::SignInStarted => {
                self.bump_session();
                self.status = SessionStatus::SigningIn;
                self.message = None;
            }
            UiAction::SignInFinished(account) => {
                // Do not bump here: the same sign-in flow immediately delivers
                // `DriveLoaded` tagged with the id captured at `SignInStarted`.
                self.status = SessionStatus::SignedIn(account);
                self.message = None;
            }
            UiAction::SignOutStarted => {
                // Invalidate any in-flight drive/queue work as soon as sign-out
                // begins, not only when cleanup finishes.
                self.bump_session();
                self.message = None;
            }
            UiAction::SignedOut => {
                self.reset_session(SessionStatus::SignedOut);
            }
            UiAction::SignedOutWithError(message) => {
                self.reset_session(SessionStatus::SignedOutWithError(message));
            }
            UiAction::DriveLoadFailed {
                session_id,
                account_id,
                message,
            } => {
                if session_id != self.session_id {
                    return;
                }
                let Some(current) = self.account() else {
                    return;
                };
                if current.id() != &account_id {
                    return;
                }
                self.message = Some(message);
            }
            UiAction::DriveLoaded {
                session_id,
                account_id,
                drive,
            } => {
                // A drive load can finish after sign-out and a quick sign-in,
                // even as the same account. Only accept a result for the
                // current session and account.
                if session_id != self.session_id {
                    return;
                }
                let Some(current) = self.account() else {
                    return;
                };
                if current.id() != &account_id {
                    return;
                }
                self.browser.set_drive(&drive);
                self.drive = Some(drive);
                self.message = None;
            }
            UiAction::TransferUpdated(transfer) => {
                // Late events from a queue reset arrive after sign-out; they must
                // not resurrect rows in the signed-out UI.
                if !self.is_signed_in() {
                    return;
                }
                self.queue.apply(QueueAction::Updated(transfer.clone()));
            }
            UiAction::Failed(message) => match self.status {
                SessionStatus::SignedIn(_) => {
                    self.message = Some(message);
                }
                _ => {
                    self.status = SessionStatus::Error(message);
                    self.message = None;
                }
            },
            UiAction::ShowScreen(screen) => self.screen = screen,
            UiAction::ToggleSidebar => self.sidebar_collapsed = !self.sidebar_collapsed,
            UiAction::Browser(action) => self.browser.apply(action),
            UiAction::QueueRefreshRequested => {}
            UiAction::QueueRefreshed {
                session_id,
                transfers,
                status,
            } => {
                if !self.is_signed_in() || session_id != self.session_id {
                    return;
                }
                self.queue
                    .apply(QueueAction::Refreshed { transfers, status });
            }
            UiAction::Queue(action) => {
                // Snapshots must go through `QueueRefreshed` so they carry the
                // session generation; only local actions are allowed here.
                if !self.is_signed_in() || matches!(&action, QueueAction::Refreshed { .. }) {
                    return;
                }
                self.queue.apply(action);
            }
            UiAction::Settings(action) => self.settings.apply(action),
            UiAction::Update(action) => self.update.apply(action),
            UiAction::DismissMessage => self.message = None,
        }
    }

    #[cfg(test)]
    pub fn apply_event(&mut self, event: &AppEvent) {
        if let Some(action) = action_for_event(event) {
            self.apply(action);
        }
    }
}

/// Maps an asynchronous application event to a UI action.
///
/// Session and drive transitions arrive as return values from `AppServices`, so
/// only transfer progress flows through this channel. `TransferQueueChanged`
/// carries no payload: the foreground re-reads the authoritative snapshot.
pub fn action_for_event(event: &AppEvent) -> Option<UiAction> {
    match event {
        AppEvent::TransferUpdated { transfer } => Some(UiAction::TransferUpdated(transfer.clone())),
        AppEvent::TransferQueueChanged => Some(UiAction::QueueRefreshRequested),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rundrive_application::{UpdateChannel, UpdateInfo};
    use rundrive_domain::{AccountId, DriveQuota, ItemId, ItemName, TransferDirection, TransferId};

    fn account() -> Account {
        Account::new(
            AccountId::new("account-1").unwrap(),
            "Ada Lovelace".to_string(),
        )
        .unwrap()
    }

    fn drive() -> Drive {
        Drive::new(
            ItemId::new("root-1").unwrap(),
            Some(DriveQuota::new(100, 90)),
        )
    }

    #[test]
    fn initial_state_is_checking_and_not_actionable() {
        let state = UiState::new();
        assert_eq!(state.status(), &SessionStatus::Checking);
        assert!(state.is_busy());
        assert!(!state.can_sign_in());
        assert!(state.account().is_none());
    }

    #[test]
    fn restore_without_account_moves_to_onboarding() {
        let mut state = UiState::new();
        state.apply(UiAction::RestoreFinished(None));
        assert_eq!(state.status(), &SessionStatus::SignedOut);
        assert!(state.can_sign_in());
        assert!(!state.is_signed_in());
    }

    #[test]
    fn restore_with_account_signs_in_and_shows_the_account() {
        let mut state = UiState::new();
        state.apply(UiAction::RestoreFinished(Some(account())));
        assert!(state.is_signed_in());
        assert_eq!(state.account().unwrap(), &account());
        assert!(state.status_text().contains("Ada Lovelace"));
    }

    #[test]
    fn sign_in_transitions_through_signing_in() {
        let mut state = UiState::signed_out();
        state.apply(UiAction::SignInStarted);
        assert_eq!(state.status(), &SessionStatus::SigningIn);
        assert!(state.is_busy());
        assert!(!state.can_sign_in());

        state.apply(UiAction::SignInFinished(account()));
        assert!(state.is_signed_in());
        assert!(!state.is_busy());
    }

    #[test]
    fn sign_in_failure_is_visible_and_retryable() {
        let mut state = UiState::signed_out();
        state.apply(UiAction::SignInStarted);
        state.apply(UiAction::Failed("browser was closed".to_string()));
        assert_eq!(state.status().error(), Some("browser was closed"));
        assert!(state.can_sign_in());
        assert!(state.status_text().contains("could not be completed"));
    }

    #[test]
    fn drive_load_failure_keeps_the_signed_in_session() {
        let mut state = UiState::new();
        state.apply(UiAction::RestoreFinished(Some(account())));
        state.apply(UiAction::Failed("offline".to_string()));
        assert!(state.is_signed_in());
        assert_eq!(state.message(), Some("offline"));
    }

    #[test]
    fn drive_is_loaded_and_cleared_on_sign_out() {
        let mut state = UiState::new();
        state.apply(UiAction::RestoreFinished(Some(account())));
        let session_id = state.session_id();
        state.apply(UiAction::DriveLoaded {
            session_id,
            account_id: account().id().clone(),
            drive: drive(),
        });
        assert_eq!(state.drive().unwrap(), &drive());
        assert_eq!(state.quota_text().as_deref(), Some("90 B free of 100 B"));

        state.apply(UiAction::SignedOut);
        assert_eq!(state.status(), &SessionStatus::SignedOut);
        assert!(state.drive().is_none());
        assert!(state.account().is_none());
    }

    #[test]
    fn transfer_events_are_exposed_for_the_status_bar() {
        let mut state = UiState::new();
        state.apply(UiAction::RestoreFinished(Some(account())));
        let transfer = Transfer::new(
            TransferId::new("t1").unwrap(),
            TransferDirection::Download,
            Some(ItemId::new("i1").unwrap()),
            ItemName::new("report.pdf").unwrap(),
            100,
        );
        state.apply_event(&AppEvent::TransferUpdated {
            transfer: transfer.clone(),
        });
        assert_eq!(state.queue().transfers().len(), 1);
        assert_eq!(state.queue().transfers()[0].id(), transfer.id());
    }

    #[test]
    fn queue_changed_events_do_not_disturb_session_or_drive_state() {
        let mut state = UiState::signed_in(account(), drive());
        state.apply_event(&AppEvent::TransferQueueChanged);
        assert!(state.is_signed_in());
        assert_eq!(state.drive().unwrap(), &drive());
    }

    #[test]
    fn signing_out_clears_session_and_drive_state() {
        let mut state = UiState::signed_in(account(), drive());
        state.apply(UiAction::SignedOut);
        assert!(!state.is_signed_in());
        assert!(state.drive().is_none());
    }

    #[test]
    fn a_drive_loaded_after_sign_out_is_ignored() {
        let mut state = UiState::signed_in(account(), drive());
        let session_id = state.session_id();
        state.apply(UiAction::SignedOut);
        state.apply(UiAction::DriveLoaded {
            session_id,
            account_id: account().id().clone(),
            drive: drive(),
        });
        assert!(state.drive().is_none());
        assert!(!state.browser().has_drive());
    }

    #[test]
    fn a_stale_drive_load_failure_after_sign_out_is_ignored() {
        let mut state = UiState::signed_in(account(), drive());
        let session_id = state.session_id();
        let account_id = account().id().clone();
        state.apply(UiAction::SignedOut);
        state.apply(UiAction::DriveLoadFailed {
            session_id,
            account_id,
            message: "offline".to_string(),
        });
        assert_eq!(state.status(), &SessionStatus::SignedOut);
        assert!(state.message().is_none());
    }

    #[test]
    fn a_stale_same_account_drive_loaded_after_quick_re_sign_in_is_ignored() {
        let mut state = UiState::signed_in(account(), drive());
        state.apply(UiAction::SignOutStarted);
        let stale_session = state.session_id();
        state.apply(UiAction::SignedOut);
        state.apply(UiAction::SignInStarted);
        state.apply(UiAction::SignInFinished(account()));
        assert_ne!(stale_session, state.session_id());

        state.apply(UiAction::DriveLoaded {
            session_id: stale_session,
            account_id: account().id().clone(),
            drive: drive(),
        });

        assert!(state.drive().is_none());
        assert!(!state.browser().has_drive());

        state.apply(UiAction::DriveLoaded {
            session_id: state.session_id(),
            account_id: account().id().clone(),
            drive: drive(),
        });
        assert_eq!(state.drive().unwrap(), &drive());
    }

    #[test]
    fn a_stale_same_account_drive_failure_after_quick_re_sign_in_is_ignored() {
        let mut state = UiState::new();
        state.apply(UiAction::SignInStarted);
        let stale_session = state.session_id();
        state.apply(UiAction::SignInFinished(account()));
        state.apply(UiAction::SignedOut);
        state.apply(UiAction::SignInStarted);
        state.apply(UiAction::SignInFinished(account()));
        assert_ne!(stale_session, state.session_id());

        state.apply(UiAction::DriveLoadFailed {
            session_id: stale_session,
            account_id: account().id().clone(),
            message: "offline".to_string(),
        });
        assert!(state.message().is_none());

        state.apply(UiAction::DriveLoadFailed {
            session_id: state.session_id(),
            account_id: account().id().clone(),
            message: "offline".to_string(),
        });
        assert_eq!(state.message(), Some("offline"));
    }

    #[test]
    fn a_stale_queue_snapshot_after_a_session_transition_is_ignored() {
        use rundrive_application::TransferQueueStatus;
        use rundrive_domain::{ItemName, TransferDirection, TransferId};

        let transfer = || {
            let mut transfer = Transfer::new(
                TransferId::new("t1").unwrap(),
                TransferDirection::Download,
                None,
                ItemName::new("report.pdf").unwrap(),
                100,
            );
            transfer.start().unwrap();
            transfer.advance(10).unwrap();
            transfer
        };
        let status = || TransferQueueStatus {
            manually_paused: false,
            running: 0,
            max_concurrent: 3,
            rate_limited_until: None,
        };

        let mut state = UiState::new();
        state.apply(UiAction::RestoreFinished(Some(account())));
        let stale_session = state.session_id();
        state.apply(UiAction::SignedOut);
        state.apply(UiAction::SignInStarted);
        state.apply(UiAction::SignInFinished(account()));
        assert_ne!(stale_session, state.session_id());

        state.apply(UiAction::QueueRefreshed {
            session_id: stale_session,
            transfers: vec![transfer()],
            status: status(),
        });
        assert!(state.queue().transfers().is_empty());

        state.apply(UiAction::QueueRefreshed {
            session_id: state.session_id(),
            transfers: vec![transfer()],
            status: status(),
        });
        assert_eq!(state.queue().transfers().len(), 1);
    }

    #[test]
    fn a_sign_out_cleanup_failure_is_visible_and_retryable() {
        let mut state = UiState::signed_in(account(), drive());
        state.apply(UiAction::SignedOutWithError(
            "could not clear keyring".to_string(),
        ));
        assert!(!state.is_signed_in());
        assert!(state.drive().is_none());
        assert!(state.can_sign_in());
        assert_eq!(state.status().error(), Some("could not clear keyring"));
        assert!(state.status_text().contains("Signed out locally"));
    }

    #[test]
    fn a_drive_loaded_for_a_previous_account_is_ignored() {
        let mut state = UiState::new();
        state.apply(UiAction::RestoreFinished(Some(account())));
        let session_id = state.session_id();
        let other = AccountId::new("account-2").unwrap();
        state.apply(UiAction::DriveLoaded {
            session_id,
            account_id: other,
            drive: drive(),
        });
        assert!(state.drive().is_none());
        assert!(!state.browser().has_drive());
    }

    fn update_info_for(channel: UpdateChannel) -> UpdateInfo {
        UpdateInfo::new(
            channel,
            "0.2.0",
            Some("2026-12-14T00:00:00Z".to_string()),
            Some("https://github.com/bookshiyi/rundrive/releases/tag/v0.2.0".to_string()),
        )
    }

    fn update_info() -> UpdateInfo {
        update_info_for(UpdateChannel::Stable)
    }

    fn start_check(state: &mut UiState, manual: bool) -> u64 {
        let channel = state.update().channel();
        state.apply(UiAction::Update(UpdateAction::CheckStarted {
            manual,
            channel,
        }));
        state.update().generation()
    }

    #[test]
    fn an_available_update_is_installed_in_place() {
        let mut state = UiState::new();
        let generation = start_check(&mut state, true);
        assert_eq!(state.update().status(), &UpdateStatus::Checking);
        assert!(!state.update().can_check());

        state.apply(UiAction::Update(UpdateAction::Available {
            generation,
            info: update_info(),
        }));
        assert_eq!(state.update().status(), &UpdateStatus::Available);
        assert!(state.update().can_install());

        state.apply(UiAction::Update(UpdateAction::InstallStarted));
        assert!(matches!(
            state.update().status(),
            UpdateStatus::Downloading { downloaded: 0, .. }
        ));
        assert!(!state.update().can_install());

        state.apply(UiAction::Update(UpdateAction::Progress {
            downloaded: 50,
            total: Some(100),
        }));
        assert_eq!(
            state.update().status(),
            &UpdateStatus::Downloading {
                downloaded: 50,
                total: Some(100)
            }
        );

        state.apply(UiAction::Update(UpdateAction::Installed));
        assert_eq!(state.update().status(), &UpdateStatus::Installed);
        assert!(state.update().is_busy());
    }

    #[test]
    fn automatic_check_failures_stay_silent_but_manual_ones_show() {
        let mut state = UiState::new();
        let generation = start_check(&mut state, false);
        state.apply(UiAction::Update(UpdateAction::CheckFailed {
            generation,
            message: "offline".to_string(),
        }));
        assert_eq!(state.update().status(), &UpdateStatus::Idle);

        let generation = start_check(&mut state, true);
        state.apply(UiAction::Update(UpdateAction::CheckFailed {
            generation,
            message: "offline".to_string(),
        }));
        assert_eq!(
            state.update().status(),
            &UpdateStatus::CheckFailed("offline".to_string())
        );
        assert!(state.update().can_check());
    }

    #[test]
    fn a_manual_up_to_date_check_is_reported() {
        let mut state = UiState::new();
        let generation = start_check(&mut state, false);
        state.apply(UiAction::Update(UpdateAction::Available {
            generation,
            info: update_info(),
        }));
        let generation = start_check(&mut state, true);
        state.apply(UiAction::Update(UpdateAction::UpToDate { generation }));
        assert_eq!(state.update().status(), &UpdateStatus::UpToDate);
        assert!(state.update().info().is_none());
        assert!(!state.update().can_install());
    }

    #[test]
    fn install_failure_keeps_the_release_visible_for_a_retry() {
        let mut state = UiState::new();
        state.apply(UiAction::Update(UpdateAction::Available {
            generation: state.update().generation(),
            info: update_info(),
        }));
        state.apply(UiAction::Update(UpdateAction::InstallStarted));
        state.apply(UiAction::Update(UpdateAction::InstallFailed(
            "not writable".to_string(),
        )));
        assert_eq!(
            state.update().status(),
            &UpdateStatus::InstallFailed("not writable".to_string())
        );
        assert!(state.update().can_install());
    }

    #[test]
    fn changing_the_update_channel_clears_a_stale_release() {
        let mut state = UiState::new();
        state.apply(UiAction::Update(UpdateAction::Available {
            generation: state.update().generation(),
            info: update_info(),
        }));
        assert!(state.update().info().is_some());

        state.apply(UiAction::Update(UpdateAction::ChannelChanged(
            UpdateChannel::Nightly,
        )));
        assert_eq!(state.update().status(), &UpdateStatus::Idle);
        assert!(state.update().info().is_none());
        assert_eq!(state.update().channel(), UpdateChannel::Nightly);
        assert!(state.update().can_check());
    }

    #[test]
    fn channel_change_during_a_check_invalidates_the_old_result() {
        let mut state = UiState::new();
        let old_generation = start_check(&mut state, true);
        assert!(state.update().is_busy());

        state.apply(UiAction::Update(UpdateAction::ChannelChanged(
            UpdateChannel::Nightly,
        )));
        assert_eq!(state.update().status(), &UpdateStatus::Idle);
        assert!(state.update().can_check());

        state.apply(UiAction::Update(UpdateAction::Available {
            generation: old_generation,
            info: update_info_for(UpdateChannel::Stable),
        }));
        assert_eq!(state.update().status(), &UpdateStatus::Idle);
        assert!(state.update().info().is_none());

        let generation = start_check(&mut state, true);
        state.apply(UiAction::Update(UpdateAction::Available {
            generation,
            info: update_info_for(UpdateChannel::Nightly),
        }));
        assert_eq!(state.update().status(), &UpdateStatus::Available);
        assert_eq!(
            state.update().info().map(|info| info.channel()),
            Some(UpdateChannel::Nightly)
        );
    }

    #[test]
    fn a_result_from_the_wrong_channel_is_ignored() {
        let mut state = UiState::new();
        let generation = start_check(&mut state, true);
        state.apply(UiAction::Update(UpdateAction::Available {
            generation,
            info: update_info_for(UpdateChannel::Nightly),
        }));
        assert_eq!(state.update().status(), &UpdateStatus::Checking);
        assert!(state.update().info().is_none());
    }

    #[test]
    fn active_transfers_block_an_update_but_failed_ones_do_not() {
        fn transfer(id: &str) -> Transfer {
            Transfer::new(
                TransferId::new(id).unwrap(),
                TransferDirection::Upload,
                None,
                ItemName::new("file.bin").unwrap(),
                10,
            )
        }

        let mut queue = QueueState::new();
        let mut running = transfer("t1");
        running.start().unwrap();
        queue.apply(QueueAction::Updated(running));
        assert!(queue.has_active_transfers());
        assert_eq!(queue.active_count(), 1);

        queue.clear();
        let mut failed = transfer("t2");
        failed.start().unwrap();
        failed.fail("offline").unwrap();
        queue.apply(QueueAction::Updated(failed));
        assert!(!queue.has_active_transfers());
        assert_eq!(
            queue.active_count(),
            0,
            "a failed row is retryable but not active; the badge must not count it"
        );

        queue.clear();
        let mut done = transfer("t3");
        done.start().unwrap();
        done.complete().unwrap();
        queue.apply(QueueAction::Updated(done));
        assert!(!queue.has_active_transfers());
        assert_eq!(queue.active_count(), 0);
    }
}
