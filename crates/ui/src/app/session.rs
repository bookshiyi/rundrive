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
        let services = self.services();
        let Some(handle) = self.window_handle else {
            return;
        };
        cx.spawn(async move |this, cx| {
            loop {
                let event = match events.recv().await {
                    Ok(event) => event,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::warn!(skipped, "UI event stream lagged");
                        continue;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                };
                let mut actions: Vec<UiAction> =
                    crate::state::action_for_event(&event).into_iter().collect();
                if let Some(services) = services.as_ref()
                    && matches!(event, AppEvent::TransferQueueChanged)
                {
                    actions.push(UiAction::Queue(QueueAction::Refreshed {
                        transfers: services.transfers(),
                        status: services.queue_status(),
                    }));
                }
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
        cx.notify();
        self.spawn_actions(cx, async move {
            match services.restore_session().await {
                Ok(Some(account)) => {
                    let mut actions = vec![UiAction::RestoreFinished(Some(account))];
                    match services.load_drive().await {
                        Ok(drive) => actions.push(UiAction::DriveLoaded(drive)),
                        Err(error) => actions.push(UiAction::Failed(error.to_string())),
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
        cx.notify();
        self.spawn_actions(cx, async move {
            match services.sign_in().await {
                Ok(account) => {
                    let mut actions = vec![UiAction::SignInFinished(account)];
                    match services.load_drive().await {
                        Ok(drive) => actions.push(UiAction::DriveLoaded(drive)),
                        Err(error) => actions.push(UiAction::Failed(error.to_string())),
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
            if let Err(error) = services.sign_out().await {
                // Local credentials are cleared even when a remote/secret step
                // fails. Treating that as a failed sign-out would strand the UI
                // half-signed-in, so log the best-effort failure and continue.
                tracing::warn!(error = %error, "sign-out reported an error");
            }
            vec![UiAction::SignedOut]
        });
    }
}
