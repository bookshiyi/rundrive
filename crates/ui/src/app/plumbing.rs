use super::*;

impl RunDriveApp {
    // -----------------------------------------------------------------------
    // Plumbing
    // -----------------------------------------------------------------------

    /// Keeps the destination reservations in step with the queue.
    pub(super) fn reconcile_pending_downloads(&mut self, action: &UiAction) {
        match action {
            UiAction::Queue(QueueAction::Refreshed { transfers, .. }) => {
                self.pending_downloads.retain_live(transfers);
            }
            UiAction::TransferUpdated(transfer) => {
                if transfer.state().is_terminal() {
                    self.pending_downloads.release(transfer.id());
                }
            }
            UiAction::SignedOut => self.pending_downloads.clear(),
            _ => {}
        }
    }

    pub(super) fn spawn_actions<F>(&mut self, cx: &mut Context<Self>, future: F)
    where
        F: Future<Output = Vec<UiAction>> + Send + 'static,
    {
        let Some(spawner) = self.spawner() else {
            return;
        };
        let Some(handle) = self.window_handle else {
            return;
        };
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel::<UiAction>();
        spawner.spawn(Box::pin(async move {
            for action in future.await {
                if sender.send(action).is_err() {
                    break;
                }
            }
        }));
        self.forward_actions(cx, handle, receiver);
    }

    /// Applies actions produced off the GPUI thread back on the foreground.
    pub(super) fn forward_actions(
        &self,
        cx: &mut Context<Self>,
        handle: AnyWindowHandle,
        mut receiver: tokio::sync::mpsc::UnboundedReceiver<UiAction>,
    ) {
        cx.spawn(async move |this, cx| {
            while let Some(action) = receiver.recv().await {
                let updated = cx.update_window(handle, |_, _window, cx| {
                    this.update(cx, |this, cx| this.apply_ui_action(action, cx))
                        .is_ok()
                });
                if !matches!(updated, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn apply_ui_action(&mut self, action: UiAction, cx: &mut Context<Self>) {
        let load_first_page = matches!(action, UiAction::DriveLoaded(_));
        let update_installed = matches!(&action, UiAction::Update(UpdateAction::Installed));
        let saved_channel = match &action {
            UiAction::Settings(SettingsAction::SaveSucceeded { update_channel, .. }) => {
                Some(*update_channel)
            }
            _ => None,
        };
        let previous_saved_channel = self.state.settings().saved_update_channel();

        let browser_changed = matches!(
            action,
            UiAction::Browser(_) | UiAction::DriveLoaded(_) | UiAction::SignedOut
        );
        let finished_upload = match &action {
            UiAction::TransferUpdated(transfer) => {
                transfer.state() == rundrive_domain::TransferState::Done
                    && transfer.direction() == rundrive_domain::TransferDirection::Upload
            }
            _ => false,
        };

        self.reconcile_pending_downloads(&action);
        self.state.apply(action);

        if browser_changed {
            self.sync_table(cx);
        }
        if load_first_page && self.state.is_signed_in() {
            self.load_folder(cx);
        }
        if finished_upload && self.state.is_signed_in() && self.state.browser().has_drive() {
            self.refresh(cx);
        }
        if update_installed {
            self.schedule_restart(cx);
        }
        if let Some(channel) = saved_channel
            && channel != previous_saved_channel
        {
            self.state
                .apply(UiAction::Update(UpdateAction::ChannelChanged(channel)));
            self.start_update_check(true, cx);
        }

        cx.notify();
    }

    pub(super) fn sync_table(&mut self, cx: &mut Context<Self>) {
        let Some(table) = self.table.clone() else {
            return;
        };
        let rows: Vec<DriveItem> = self
            .state
            .browser()
            .visible_items()
            .into_iter()
            .cloned()
            .collect();
        let loading = self.state.browser().is_loading();
        table.update(cx, |table, cx| {
            let delegate = table.delegate_mut();
            delegate.set_items(rows);
            delegate.set_loading(loading);
            table.refresh(cx);
        });
    }

    pub(super) fn report_failure(&mut self, message: String, cx: &mut Context<Self>) {
        self.apply_ui_action(UiAction::Failed(message), cx);
    }
}
