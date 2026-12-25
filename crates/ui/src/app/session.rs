use super::*;

impl RunDriveApp {
    // -----------------------------------------------------------------------
    // Session
    // -----------------------------------------------------------------------

    pub(super) fn pump_events(&mut self) {
        let Some(mut events) = self
            .backend
            .as_mut()
            .and_then(|backend| backend.events.take())
        else {
            return;
        };
        let Some(spawner) = self.spawner() else {
            return;
        };
        let sender = self.action_tx.clone();
        let waker = self.waker.clone();
        spawner.spawn(Box::pin(async move {
            'events: loop {
                let actions: Vec<UiAction> = match events.recv().await {
                    Ok(event) => crate::state::action_for_event(&event).into_iter().collect(),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::warn!(skipped, "UI event stream lagged; resyncing the queue");
                        // Discard buffered older events before taking the
                        // authoritative snapshot, otherwise retained progress
                        // updates could be applied after (and rewind) it.
                        loop {
                            match events.try_recv() {
                                Ok(_)
                                | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {}
                                Err(tokio::sync::broadcast::error::TryRecvError::Empty) => break,
                                Err(tokio::sync::broadcast::error::TryRecvError::Closed) => {
                                    break 'events;
                                }
                            }
                        }
                        vec![UiAction::QueueRefreshRequested]
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                };
                for action in actions {
                    if sender.send(action).is_err() {
                        break 'events;
                    }
                    if let Some(waker) = &waker {
                        waker.wake();
                    }
                }
            }
        }));
    }

    pub(super) fn restore(&mut self) {
        let Some(services) = self.services() else {
            #[cfg(test)]
            if let Some(seam) = &mut self.test_backend {
                seam.restore_attempts += 1;
                self.state.apply(UiAction::RestoreStarted);
            }
            return;
        };
        self.state.apply(UiAction::RestoreStarted);
        let session_id = self.state.session_id();
        self.wake();
        self.spawn_actions(async move {
            match services.restore_session().await {
                Ok(Some(account)) => {
                    let account_id = account.id().clone();
                    let mut actions = vec![UiAction::RestoreFinished(Some(account))];
                    match services.load_drive().await {
                        Ok(drive) => actions.push(UiAction::DriveLoaded {
                            session_id,
                            account_id,
                            drive,
                        }),
                        Err(error) => actions.push(UiAction::DriveLoadFailed {
                            session_id,
                            account_id,
                            message: error.to_string(),
                        }),
                    }
                    actions
                }
                Ok(None) => vec![UiAction::RestoreFinished(None)],
                Err(error) => vec![UiAction::RestoreFailed(error.to_string())],
            }
        });
    }

    pub(crate) fn sign_in(&mut self) {
        let Some(services) = self.services() else {
            return;
        };
        self.state.apply(UiAction::SignInStarted);
        let session_id = self.state.session_id();
        self.wake();
        self.spawn_actions(async move {
            match services.sign_in().await {
                Ok(account) => {
                    let account_id = account.id().clone();
                    let mut actions = vec![UiAction::SignInFinished(account)];
                    match services.load_drive().await {
                        Ok(drive) => actions.push(UiAction::DriveLoaded {
                            session_id,
                            account_id,
                            drive,
                        }),
                        Err(error) => actions.push(UiAction::DriveLoadFailed {
                            session_id,
                            account_id,
                            message: error.to_string(),
                        }),
                    }
                    actions
                }
                Err(error) => vec![UiAction::Failed(error.to_string())],
            }
        });
    }

    pub(crate) fn sign_out(&mut self) {
        self.clear_transient_state();
        let Some(services) = self.services() else {
            return;
        };
        self.state.apply(UiAction::SignOutStarted);
        self.wake();
        self.spawn_actions(async move {
            match services.sign_out().await {
                Ok(()) => vec![UiAction::SignedOut],
                Err(error) => {
                    // Local in-memory state is already cleared. Surface the
                    // cleanup failure so the user knows saved credentials may
                    // still exist instead of claiming a clean sign-out.
                    tracing::warn!(error = %error, "sign-out reported an error");
                    vec![UiAction::SignedOutWithError(format!(
                        "Signed out locally, but saved credentials could not be fully removed: {error}"
                    ))]
                }
            }
        });
    }
}
