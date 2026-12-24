//! Theme selection: system, light, or dark.

use cpui::Appearance;

use crate::state::ThemeChoice;

/// Maps the persisted theme choice to CPUI's appearance mode.
///
/// CPUI follows the desktop appearance itself for [`Appearance::System`]; no
/// polling or platform code is needed here.
pub fn appearance(choice: ThemeChoice) -> Appearance {
    match choice {
        ThemeChoice::System => Appearance::System,
        ThemeChoice::Light => Appearance::Light,
        ThemeChoice::Dark => Appearance::Dark,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_choices_map_to_cpui_appearances() {
        assert_eq!(appearance(ThemeChoice::System), Appearance::System);
        assert_eq!(appearance(ThemeChoice::Light), Appearance::Light);
        assert_eq!(appearance(ThemeChoice::Dark), Appearance::Dark);
    }
}
