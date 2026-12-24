use super::*;

impl RunDriveApp {
    // -----------------------------------------------------------------------
    // Session
    // -----------------------------------------------------------------------

    pub(super) fn pump_events(&mut self, cx: &mut Context<Self>) {
        let Some(mut events) = self
            .backend
            .as_mut()
            .and_then(|backend| backend.events.take())
        else {
            return;
        };
        let Some(handle) = self.window_handle else {
            return;
        };
        cx.spawn(async move |this, cx| {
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
                let updated = cx.update_window(handle, |_, _window, cx| {
                    this.update(cx, |this, cx| {
                        for action in actions {
                            this.apply_ui_action(action, cx);
                        }
                    })
                    .is_ok()
                });
                if !matches!(updated, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn restore(&mut self, cx: &mut Context<Self>) {
        let Some(services) = self.services() else {
            return;
        };
        self.state.apply(UiAction::RestoreStarted);
        let session_id = self.state.session_id();
        cx.notify();
        self.spawn_actions(cx, async move {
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

    pub(crate) fn sign_in(&mut self, cx: &mut Context<Self>) {
        let Some(services) = self.services() else {
            return;
        };
        self.state.apply(UiAction::SignInStarted);
        let session_id = self.state.session_id();
        cx.notify();
        self.spawn_actions(cx, async move {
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

    pub(crate) fn sign_out(&mut self, cx: &mut Context<Self>) {
        let Some(services) = self.services() else {
            return;
        };
        self.state.apply(UiAction::SignOutStarted);
        cx.notify();
        self.spawn_actions(cx, async move {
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
