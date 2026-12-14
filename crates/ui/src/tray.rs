//! Tray vocabulary shared by the platform adapter and the GPUI foreground.
//!
//! The mapping is a pure function so it can be tested without a tray, a
//! window, or a StatusNotifier host.

/// What the user picked in the tray menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    Show,
    Quit,
}

/// What the GPUI foreground should do about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiCommand {
    /// Activate the existing window, or open a new one when it was closed.
    ShowWindow,
    /// Quit the process.
    Quit,
}

pub fn map_tray_action(action: TrayAction) -> UiCommand {
    match action {
        TrayAction::Show => UiCommand::ShowWindow,
        TrayAction::Quit => UiCommand::Quit,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_show_activates_the_window() {
        assert_eq!(map_tray_action(TrayAction::Show), UiCommand::ShowWindow);
    }

    #[test]
    fn tray_quit_quits_the_process() {
        assert_eq!(map_tray_action(TrayAction::Quit), UiCommand::Quit);
    }
}
