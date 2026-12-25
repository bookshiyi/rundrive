use super::*;

impl RunDriveApp {
    // -----------------------------------------------------------------------
    // Settings
    // -----------------------------------------------------------------------

    pub(crate) fn set_theme(&mut self, theme: ThemeChoice) {
        self.state
            .apply(UiAction::Settings(SettingsAction::ThemeChanged(theme)));
        self.wake();
    }

    pub(crate) fn set_update_channel(&mut self, channel: UpdateChannel) {
        self.state
            .apply(UiAction::Settings(SettingsAction::UpdateChannelChanged(
                channel,
            )));
        self.wake();
    }

    pub(crate) fn save_settings(&mut self) {
        let Some(services) = self.services() else {
            return;
        };
        let Some(spawner) = self.spawner() else {
            return;
        };
        let theme = self.state.settings().theme();
        let update_channel = self.state.settings().update_channel();
        let update_channel_preference = self
            .state
            .settings()
            .channel_preference(self.environment.build_channel);
        let channel_changed = update_channel != self.state.settings().saved_update_channel();
        if channel_changed && self.state.update().is_busy() {
            self.state
                .apply(UiAction::Settings(SettingsAction::SaveFailed(
                    "An update is in progress; wait for it to finish before changing the update channel."
                        .to_string(),
                )));
            self.wake();
            return;
        }
        self.state
            .apply(UiAction::Settings(SettingsAction::SaveRequested));
        let sender = self.action_tx.clone();
        let waker = self.waker.clone();
        spawner.spawn(Box::pin(async move {
            let settings = AppSettings {
                theme: Some(theme.as_str().to_string()),
                update_channel: update_channel_preference,
            };
            let action = match tokio::task::spawn_blocking(move || {
                services.save_settings(&settings)
            })
            .await
            {
                Ok(Ok(())) => UiAction::Settings(SettingsAction::SaveSucceeded {
                    theme,
                    update_channel,
                }),
                Ok(Err(error)) => UiAction::Settings(SettingsAction::SaveFailed(error.to_string())),
                Err(error) => UiAction::Settings(SettingsAction::SaveFailed(format!(
                    "settings save task failed: {error}"
                ))),
            };
            if sender.send(action).is_ok()
                && let Some(waker) = &waker
            {
                waker.wake();
            }
        }));
    }
}
