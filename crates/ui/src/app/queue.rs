use super::*;

impl RunDriveApp {
    // -----------------------------------------------------------------------
    // Transfers
    // -----------------------------------------------------------------------

    pub(crate) fn refresh_queue(&mut self) {
        let Some(services) = self.services() else {
            #[cfg(test)]
            if let Some(seam) = &mut self.test_backend {
                seam.queue_refreshes += 1;
            }
            return;
        };
        let session_id = self.state.session_id();
        self.apply_ui_action(UiAction::QueueRefreshed {
            session_id,
            transfers: services.transfers(),
            status: services.queue_status(),
        });
    }

    pub(crate) fn cancel_transfer(&mut self, id: TransferId) {
        let Some(services) = self.services() else {
            return;
        };
        if !services.cancel_transfer(&id) {
            self.state.apply(UiAction::Queue(QueueAction::Failed(
                "That transfer can no longer be cancelled.".to_string(),
            )));
        }
        self.wake();
    }

    pub(crate) fn retry_transfer(&mut self, id: TransferId) {
        let Some(services) = self.services() else {
            return;
        };
        if !services.retry_transfer(&id) {
            self.state.apply(UiAction::Queue(QueueAction::Failed(
                "That transfer cannot be retried.".to_string(),
            )));
        }
        self.wake();
    }

    pub(crate) fn clear_finished(&mut self) {
        let Some(services) = self.services() else {
            return;
        };
        services.clear_finished();
        self.state
            .apply(UiAction::Queue(QueueAction::FinishedCleared));
        self.wake();
    }

    pub(crate) fn toggle_pause(&mut self) {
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
        self.wake();
    }

    pub(crate) fn dismiss_queue_error(&mut self) {
        self.state
            .apply(UiAction::Queue(QueueAction::DismissedError));
        self.wake();
    }
}
