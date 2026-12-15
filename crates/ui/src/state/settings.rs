// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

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
    },
    ThemeChanged(ThemeChoice),
    SaveRequested,
    /// The save finished for `theme`; the user may already have picked another.
    SaveSucceeded {
        theme: ThemeChoice,
    },
    SaveFailed(String),
}

/// Settings the GUI may change: the theme, nothing else.
///
/// Sign-in configuration lives outside the GUI, so nothing here reads, edits, or
/// displays it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsState {
    theme: ThemeChoice,
    saved_theme: ThemeChoice,
    dirty: bool,
    save_error: Option<String>,
    note: Option<String>,
}

impl Default for SettingsState {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::System,
            saved_theme: ThemeChoice::System,
            dirty: false,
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

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn save_error(&self) -> Option<&str> {
        self.save_error.as_deref()
    }

    pub fn note(&self) -> Option<&str> {
        self.note.as_deref()
    }

    pub fn apply(&mut self, action: SettingsAction) {
        match action {
            SettingsAction::Loaded { theme } => {
                self.theme = theme;
                self.saved_theme = theme;
                self.dirty = false;
                self.save_error = None;
            }
            SettingsAction::ThemeChanged(theme) => {
                self.theme = theme;
                self.dirty = theme != self.saved_theme;
                self.note = None;
            }
            SettingsAction::SaveRequested => {
                self.save_error = None;
            }
            SettingsAction::SaveSucceeded { theme } => {
                // The user may have changed the theme while the save ran; only
                // record what was actually written and re-derive the dirty flag.
                self.saved_theme = theme;
                self.dirty = self.theme != self.saved_theme;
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
