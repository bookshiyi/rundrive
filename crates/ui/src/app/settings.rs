use super::*;

impl RunDriveApp {
    // -----------------------------------------------------------------------
    // Settings
    // -----------------------------------------------------------------------

    pub(crate) fn set_theme(
        &mut self,
        theme: ThemeChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state
            .apply(UiAction::Settings(SettingsAction::ThemeChanged(theme)));
        crate::theme::apply(theme, Some(window), cx);
        cx.notify();
    }

    pub(crate) fn save_settings(&mut self, cx: &mut Context<Self>) {
        let Some(services) = self.services.clone() else {
            return;
        };
        let Some(spawner) = self.spawner.clone() else {
            return;
        };
        self.state
            .apply(UiAction::Settings(SettingsAction::SaveRequested));
        let theme = self.state.settings().theme();
        let Some(handle) = self.window_handle else {
            return;
        };
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel::<UiAction>();
        spawner.spawn(Box::pin(async move {
            let settings = AppSettings {
                theme: Some(theme.as_str().to_string()),
            };
            let action = match services.save_settings(&settings) {
                Ok(()) => UiAction::Settings(SettingsAction::SaveSucceeded { theme }),
                Err(error) => UiAction::Settings(SettingsAction::SaveFailed(error.to_string())),
            };
            let _ = sender.send(action);
        }));
        self.forward_actions(cx, handle, receiver);
    }
}
