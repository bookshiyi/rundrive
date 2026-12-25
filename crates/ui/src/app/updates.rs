use super::*;

/// Copy shown when an update install is blocked by active transfers.
pub(crate) fn install_blocked_by_active_transfers_message() -> &'static str {
    "Wait for active transfers to finish, or cancel them, before updating."
}

/// Returns the blocked-install copy only while active transfers are present.
pub(crate) fn install_block_message(has_active_transfers: bool) -> Option<&'static str> {
    has_active_transfers.then(install_blocked_by_active_transfers_message)
}

impl RunDriveApp {
    // -----------------------------------------------------------------------
    // Updates
    // -----------------------------------------------------------------------

    /// Checks the release manifest. Automatic checks are delayed so startup
    /// traffic does not compete with session restore; automatic failures stay
    /// silent and retry on the next launch.
    pub(crate) fn start_update_check(&mut self, manual: bool) {
        let can_check = self.state.update().can_check();
        let Some(services) = self.services().filter(|services| services.has_updater()) else {
            #[cfg(test)]
            if can_check && let Some(seam) = &mut self.test_backend {
                seam.update_checks += 1;
            }
            self.fail_update_check(manual, "Updates are only available in packaged builds.");
            return;
        };
        if !can_check {
            return;
        }
        // Never let a development build replace itself unless explicitly asked.
        if !self.environment.updates_enabled {
            self.fail_update_check(manual, "Update checks are disabled in development builds.");
            return;
        }

        let channel = self.state.update().channel();
        self.state
            .apply(UiAction::Update(UpdateAction::CheckStarted {
                manual,
                channel,
            }));
        let generation = self.state.update().generation();
        self.wake();

        self.spawn_actions(async move {
            if !manual {
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
            match services.check_for_update(channel, manual).await {
                Ok(Some(info)) => vec![UiAction::Update(UpdateAction::Available {
                    generation,
                    info,
                })],
                Ok(None) => vec![UiAction::Update(UpdateAction::UpToDate { generation })],
                Err(error) => vec![UiAction::Update(UpdateAction::CheckFailed {
                    generation,
                    message: error.to_string(),
                })],
            }
        });
    }

    fn fail_update_check(&mut self, manual: bool, message: &str) {
        if !manual {
            return;
        }
        let channel = self.state.update().channel();
        self.state
            .apply(UiAction::Update(UpdateAction::CheckStarted {
                manual: true,
                channel,
            }));
        let generation = self.state.update().generation();
        self.state
            .apply(UiAction::Update(UpdateAction::CheckFailed {
                generation,
                message: message.to_string(),
            }));
        self.wake();
    }

    /// Downloads and installs the known release, streaming progress into the UI.
    /// A successful install restarts the app after a short delay.
    pub(crate) fn install_update(&mut self) {
        let Some(services) = self.services() else {
            return;
        };
        if !services.has_updater() {
            return;
        }
        if !self.state.update().can_install() {
            return;
        }
        // Replacing the binary restarts the process, so let queued/running
        // transfers finish instead of silently losing them. Query the queue
        // directly so a stale UI snapshot can never restart mid-transfer.
        let has_active_transfers = services
            .transfers()
            .iter()
            .any(|transfer| transfer.state().is_active());
        if let Some(message) = install_block_message(has_active_transfers) {
            self.state
                .apply(UiAction::Update(UpdateAction::InstallFailed(
                    message.to_string(),
                )));
            self.wake();
            return;
        }
        let Some(spawner) = self.spawner() else {
            return;
        };

        let Some(info) = self.state.update().info().cloned() else {
            return;
        };
        let channel = info.channel();
        let version = info.version().to_string();
        let generation = self.state.update().generation();
        self.state
            .apply(UiAction::Update(UpdateAction::InstallStarted));
        self.wake();

        let sender = self.action_tx.clone();
        let waker = self.waker.clone();
        let progress_sender = sender.clone();
        let progress_waker = waker.clone();
        let progress: UpdateProgress = Arc::new(move |downloaded, total| {
            let action = UiAction::Update(UpdateAction::Progress { downloaded, total });
            if progress_sender.send(action).is_ok()
                && let Some(waker) = &progress_waker
            {
                waker.wake();
            }
        });
        spawner.spawn(Box::pin(async move {
            let action = match services.install_update(channel, &version, progress).await {
                Ok(InstallOutcome::Installed) => UpdateAction::Installed,
                Ok(InstallOutcome::UpToDate) => UpdateAction::UpToDate { generation },
                Err(error) => UpdateAction::InstallFailed(error.to_string()),
            };
            if sender.send(UiAction::Update(action)).is_ok()
                && let Some(waker) = &waker
            {
                waker.wake();
            }
        }));
    }

    pub(super) fn schedule_restart(&mut self) {
        let Some(services) = self.services() else {
            return;
        };
        let Some(spawner) = self.spawner() else {
            return;
        };
        let sender = self.action_tx.clone();
        let waker = self.waker.clone();
        spawner.spawn(Box::pin(async move {
            tokio::time::sleep(Duration::from_millis(800)).await;
            // Execs the new binary on success; only a failure returns here.
            if let Err(error) = services.restart_for_update() {
                let action = UiAction::Update(UpdateAction::InstallFailed(error.to_string()));
                if sender.send(action).is_ok()
                    && let Some(waker) = &waker
                {
                    waker.wake();
                }
            }
        }));
    }
}
