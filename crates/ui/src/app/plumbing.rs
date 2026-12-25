use super::*;

impl RunDriveApp {
    // -----------------------------------------------------------------------
    // Plumbing
    // -----------------------------------------------------------------------

    /// Spawns async work on the existing runtime and forwards its results to the
    /// UI thread through the shared action channel, waking CPUI after each batch.
    pub(super) fn spawn_actions<F>(&mut self, future: F)
    where
        F: Future<Output = Vec<UiAction>> + Send + 'static,
    {
        let Some(spawner) = self.spawner() else {
            return;
        };
        let sender = self.action_tx.clone();
        let waker = self.waker.clone();
        spawner.spawn(Box::pin(async move {
            for action in future.await {
                if sender.send(action).is_err() {
                    break;
                }
                if let Some(waker) = &waker {
                    waker.wake();
                }
            }
        }));
    }

    pub(super) fn apply_ui_action(&mut self, action: UiAction) {
        if matches!(action, UiAction::QueueRefreshRequested) {
            self.refresh_queue();
            return;
        }
        let current_session = self.state.session_id();
        let load_first_page = matches!(
            &action,
            UiAction::DriveLoaded { session_id, account_id, .. }
                if *session_id == current_session
                    && self
                        .state
                        .account()
                        .is_some_and(|account| account.id() == account_id)
        );
        let session_ready = matches!(
            action,
            UiAction::RestoreFinished(Some(_)) | UiAction::SignInFinished(_)
        );
        let update_installed = matches!(&action, UiAction::Update(UpdateAction::Installed));
        let signed_out = matches!(
            &action,
            UiAction::SignedOut | UiAction::SignedOutWithError(_)
        );
        let saved_channel = match &action {
            UiAction::Settings(SettingsAction::SaveSucceeded { update_channel, .. }) => {
                Some(*update_channel)
            }
            _ => None,
        };
        let previous_saved_channel = self.state.settings().saved_update_channel();

        let finished_upload = match &action {
            UiAction::TransferUpdated(transfer) => {
                transfer.state() == rundrive_domain::TransferState::Done
                    && transfer.direction() == rundrive_domain::TransferDirection::Upload
            }
            UiAction::QueueRefreshed {
                session_id,
                transfers,
                ..
            } if *session_id == current_session && self.state.is_signed_in() => {
                let previous = self.state.queue().transfers();
                transfers.iter().any(|transfer| {
                    transfer.state() == rundrive_domain::TransferState::Done
                        && transfer.direction() == rundrive_domain::TransferDirection::Upload
                        && !previous.iter().any(|old| {
                            old.id() == transfer.id()
                                && old.state() == rundrive_domain::TransferState::Done
                        })
                })
            }
            _ => false,
        };

        self.state.apply(action);
        if signed_out {
            self.clear_transient_state();
        }

        if session_ready {
            // A reopened window (or a restored session) must show transfers that
            // were already running in the backend before it appeared.
            self.refresh_queue();
        }
        if load_first_page && self.state.is_signed_in() {
            self.load_folder();
        }
        if finished_upload && self.state.is_signed_in() && self.state.browser().has_drive() {
            self.refresh();
        }
        if update_installed {
            self.schedule_restart();
        }
        if let Some(channel) = saved_channel
            && channel != previous_saved_channel
        {
            self.state
                .apply(UiAction::Update(UpdateAction::ChannelChanged(channel)));
            self.start_update_check(true);
        }

        self.wake();
    }

    pub(crate) fn report_failure(&mut self, message: String) {
        self.apply_ui_action(UiAction::Failed(message));
    }
}
