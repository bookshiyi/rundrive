//! Shared loading / empty / error blocks used by the browser and panels.

use cpui::{IconName, Style, Ui};

/// Centered spinner with a status line.
pub fn loading_block(ui: &mut Ui<'_>, text: &str) {
    ui.container(Style::column().fill().center().gap(12.0))
        .children(|ui| {
            ui.spinner();
            ui.text(text.to_string()).muted();
        });
}

/// Centered empty state with an icon, title, and description.
pub fn empty_block(ui: &mut Ui<'_>, title: &str, description: &str, icon: IconName) {
    ui.empty(title.to_string())
        .icon(icon)
        .description(description.to_string());
}

/// Inline error card; the caller appends the retry affordance.
pub fn error_block(ui: &mut Ui<'_>, message: &str) {
    let theme = ui.theme();
    ui.container(Style::column().gap(12.0).items_center().justify_center())
        .children(|ui| {
            ui.row().gap(8.0).items_center().children(|ui| {
                ui.icon(IconName::Error).size(14.0).text_color(theme.danger);
                ui.text("Something went wrong").text_color(theme.danger);
            });
            ui.container(Style::column().max_w(520.0)).children(|ui| {
                ui.text(message.to_string())
                    .text_color(theme.muted_foreground);
            });
        });
}
