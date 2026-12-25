// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

use rundrive_application::UpdateChannel;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeChoice {
    pub fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "system" | "" => Some(Self::System),
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }

    pub fn all() -> [Self; 3] {
        [Self::System, Self::Light, Self::Dark]
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsAction {
    /// Initial load from the persisted settings store.
    Loaded {
        theme: ThemeChoice,
        update_channel: UpdateChannel,
    },
    ThemeChanged(ThemeChoice),
    UpdateChannelChanged(UpdateChannel),
    SaveRequested,
    /// The save finished for `theme` and `update_channel`; the user may already
    /// have picked another value.
    SaveSucceeded {
        theme: ThemeChoice,
        update_channel: UpdateChannel,
    },
    SaveFailed(String),
}

/// Settings the GUI may change: theme and update channel.
///
/// Sign-in configuration lives outside the GUI, so nothing here reads, edits, or
/// displays it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsState {
    theme: ThemeChoice,
    saved_theme: ThemeChoice,
    update_channel: UpdateChannel,
    saved_update_channel: UpdateChannel,
    save_error: Option<String>,
    note: Option<String>,
}

impl Default for SettingsState {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::System,
            saved_theme: ThemeChoice::System,
            update_channel: UpdateChannel::Stable,
            saved_update_channel: UpdateChannel::Stable,
            save_error: None,
            note: None,
        }
    }
}

impl SettingsState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn theme(&self) -> ThemeChoice {
        self.theme
    }

    pub fn update_channel(&self) -> UpdateChannel {
        self.update_channel
    }

    pub fn saved_update_channel(&self) -> UpdateChannel {
        self.saved_update_channel
    }

    /// Persisted preference: `None` follows the installed binary's build
    /// channel; only a non-default choice is stored explicitly.
    pub fn channel_preference(&self, build_channel: UpdateChannel) -> Option<UpdateChannel> {
        (self.update_channel != build_channel).then_some(self.update_channel)
    }

    pub fn is_dirty(&self) -> bool {
        self.theme != self.saved_theme || self.update_channel != self.saved_update_channel
    }

    pub fn save_error(&self) -> Option<&str> {
        self.save_error.as_deref()
    }

    pub fn note(&self) -> Option<&str> {
        self.note.as_deref()
    }

    pub fn apply(&mut self, action: SettingsAction) {
        match action {
            SettingsAction::Loaded {
                theme,
                update_channel,
            } => {
                self.theme = theme;
                self.saved_theme = theme;
                self.update_channel = update_channel;
                self.saved_update_channel = update_channel;
                self.save_error = None;
            }
            SettingsAction::ThemeChanged(theme) => {
                self.theme = theme;
                self.save_error = None;
                self.note = None;
            }
            SettingsAction::UpdateChannelChanged(update_channel) => {
                self.update_channel = update_channel;
                self.save_error = None;
                self.note = None;
            }
            SettingsAction::SaveRequested => {
                self.save_error = None;
            }
            SettingsAction::SaveSucceeded {
                theme,
                update_channel,
            } => {
                // The user may have changed values while the save ran; only
                // record what was actually written and re-derive the dirty flag.
                self.saved_theme = theme;
                self.saved_update_channel = update_channel;
                self.save_error = None;
                self.note = Some("Settings saved.".to_string());
            }
            SettingsAction::SaveFailed(message) => {
                self.save_error = Some(message);
                self.note = None;
            }
        }
    }
}
