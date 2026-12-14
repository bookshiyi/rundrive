//! Theme selection: system, light, or dark.

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{App, Window};

use crate::state::ThemeChoice;

/// Applies the user's theme choice to the global GPUI Kit theme.
pub fn apply(choice: ThemeChoice, window: Option<&mut Window>, cx: &mut App) {
    match choice {
        ThemeChoice::System => Theme::sync_system_appearance(window, cx),
        ThemeChoice::Light => Theme::change(ThemeMode::Light, window, cx),
        ThemeChoice::Dark => Theme::change(ThemeMode::Dark, window, cx),
    }
}
