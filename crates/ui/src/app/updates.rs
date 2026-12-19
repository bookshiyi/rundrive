use super::*;

impl RunDriveApp {
    // -----------------------------------------------------------------------
    // Updates
    // -----------------------------------------------------------------------

    /// Checks the release manifest. Automatic checks are delayed so startup
    /// traffic does not compete with session restore; automatic failures stay
    /// silent and retry on the next launch.
    pub(crate) fn start_update_check(&mut self, manual: bool, cx: &mut Context<Self>) {
        let Some(services) = self.services() else {
            if manual {
                let generation = self.state.update().generation();
                self.state
                    .apply(UiAction::Update(UpdateAction::CheckFailed {
                        generation,
                        message: "Updates are only available in packaged builds.".to_string(),
                    }));
                cx.notify();
            }
            return;
        };
        if !services.has_updater() {
            if manual {
                let generation = self.state.update().generation();
                self.state
                    .apply(UiAction::Update(UpdateAction::CheckFailed {
                        generation,
                        message: "Updates are only available in packaged builds.".to_string(),
                    }));
                cx.notify();
            }
            return;
        }
        if !self.state.update().can_check() {
            return;
        }
        // Never let a development build replace itself unless explicitly asked.
        if !self.environment.updates_enabled {
            if manual {
                let generation = self.state.update().generation();
                self.state
                    .apply(UiAction::Update(UpdateAction::CheckFailed {
                        generation,
                        message: "Update checks are disabled in development builds.".to_string(),
                    }));
                cx.notify();
            }
            return;
        }

        let channel = self.state.update().channel();
        self.state
            .apply(UiAction::Update(UpdateAction::CheckStarted {
                manual,
                channel,
            }));
        let generation = self.state.update().generation();
        cx.notify();

        self.spawn_actions(cx, async move {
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

    /// Downloads and installs the known release, streaming progress into the UI.
    /// A successful install restarts the app after a short delay.
    pub(crate) fn install_update(&mut self, cx: &mut Context<Self>) {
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
        // transfers finish instead of silently losing them.
        if self.state.queue().has_active_transfers() {
            self.state
                .apply(UiAction::Update(UpdateAction::InstallFailed(
                    "Wait for active transfers to finish, or cancel them, before updating."
                        .to_string(),
                )));
            cx.notify();
            return;
        }
        let (Some(spawner), Some(handle)) = (self.spawner(), self.window_handle) else {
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
        cx.notify();

        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel::<UiAction>();
        let progress_sender = sender.clone();
        let progress: UpdateProgress = Arc::new(move |downloaded, total| {
            let _ = progress_sender.send(UiAction::Update(UpdateAction::Progress {
                downloaded,
                total,
            }));
        });
        spawner.spawn(Box::pin(async move {
            let action = match services.install_update(channel, &version, progress).await {
                Ok(InstallOutcome::Installed) => UpdateAction::Installed,
                Ok(InstallOutcome::UpToDate) => UpdateAction::UpToDate { generation },
                Err(error) => UpdateAction::InstallFailed(error.to_string()),
            };
            let _ = sender.send(UiAction::Update(action));
        }));

        self.forward_actions(cx, handle, receiver);
    }

    pub(super) fn schedule_restart(&self, cx: &mut Context<Self>) {
        let Some(services) = self.services() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(800))
                .await;
            // Execs the new binary on success; only a failure returns here.
            if let Err(error) = services.restart_for_update() {
                let message = error.to_string();
                let _ = this.update(cx, |app, cx| {
                    app.state
                        .apply(UiAction::Update(UpdateAction::InstallFailed(message)));
                    cx.notify();
                });
            }
        })
        .detach();
    }
}
