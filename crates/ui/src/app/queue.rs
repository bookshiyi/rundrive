use super::*;

impl RunDriveApp {
    // -----------------------------------------------------------------------
    // Transfers
    // -----------------------------------------------------------------------

    pub(crate) fn refresh_queue(&mut self, cx: &mut Context<Self>) {
        let Some(services) = self.services() else {
            return;
        };
        let session_id = self.state.session_id();
        self.apply_ui_action(
            UiAction::QueueRefreshed {
                session_id,
                transfers: services.transfers(),
                status: services.queue_status(),
            },
            cx,
        );
    }

    pub(crate) fn cancel_transfer(&mut self, id: TransferId, cx: &mut Context<Self>) {
        let Some(services) = self.services() else {
            return;
        };
        if !services.cancel_transfer(&id) {
            self.state.apply(UiAction::Queue(QueueAction::Failed(
                "That transfer can no longer be cancelled.".to_string(),
            )));
        }
        cx.notify();
    }

    pub(crate) fn retry_transfer(&mut self, id: TransferId, cx: &mut Context<Self>) {
        let Some(services) = self.services() else {
            return;
        };
        if !services.retry_transfer(&id) {
            self.state.apply(UiAction::Queue(QueueAction::Failed(
                "That transfer cannot be retried.".to_string(),
            )));
        }
        cx.notify();
    }

    pub(crate) fn clear_finished(&mut self, cx: &mut Context<Self>) {
        let Some(services) = self.services() else {
            return;
        };
        services.clear_finished();
        self.state
            .apply(UiAction::Queue(QueueAction::FinishedCleared));
        cx.notify();
    }

    pub(crate) fn toggle_pause(&mut self, cx: &mut Context<Self>) {
        let Some(services) = self.services() else {
            return;
        };
        // Drive the button from the manual pause only. `is_paused()` also covers
        // a rate-limit pause, which this control must not pretend to clear.
        if !self.state.queue().can_toggle_pause() {
            return;
        }
        let paused = self.state.queue().next_manual_pause();
        services.set_paused(paused);
        self.state
            .apply(UiAction::Queue(QueueAction::PauseChanged(paused)));
        cx.notify();
    }

    pub(crate) fn dismiss_queue_error(&mut self, cx: &mut Context<Self>) {
        self.state
            .apply(UiAction::Queue(QueueAction::DismissedError));
        cx.notify();
    }
}
