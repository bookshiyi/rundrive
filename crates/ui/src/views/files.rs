//! Files screen: folder table, pagination, and the search/no-match states.

use cpui::{IconName, Style, Ui};
use rundrive_domain::DriveItem;

use crate::app::RunDriveApp;
use crate::components::files_table::{files_table, selected_row_index};
use crate::components::state_views::{empty_block, error_block, loading_block};

pub fn render(app: &mut RunDriveApp, ui: &mut Ui<'_>) {
    let theme = ui.theme();
    let browser = app.state().browser();
    let has_drive = browser.has_drive();
    let loading = browser.is_loading();
    let loading_more = browser.is_loading_more();
    let has_items = !browser.items().is_empty();
    let has_more = browser.has_more();
    let error = browser.error().map(str::to_string);
    let append_error = browser.append_error().map(str::to_string);
    let searching = browser.is_searching();
    let no_matches = browser.has_no_matches();
    let total = browser.items().len();
    let visible_items: Vec<DriveItem> = browser.visible_items().into_iter().cloned().collect();
    let selected_id = browser.selected_id().cloned();
    let visible = visible_items.len();

    ui.container(Style::column().fill().gap(8.0).p(12.0))
        .children(|ui| {
            if loading && !has_items {
                loading_block(ui, "Loading this folder…");
            } else if !has_items {
                ui.container(
                    Style::column()
                        .fill()
                        .gap(12.0)
                        .items_center()
                        .justify_center(),
                )
                .children(|ui| match (has_drive, error.as_deref()) {
                    (_, Some(message)) => {
                        error_block(ui, message);
                        if ui.button("Try again").primary().clicked() {
                            app.retry_load();
                        }
                    }
                    (false, None) => {
                        error_block(ui, "RunDrive could not open your OneDrive folder yet.");
                        if ui.button("Try again").primary().clicked() {
                            app.retry_load();
                        }
                    }
                    (true, None) => {
                        empty_block(
                            ui,
                            "This folder is empty",
                            "Use Upload to add files, or New folder to organise this folder.",
                            IconName::FolderOpen,
                        );
                    }
                });
            } else {
                // Rows exist: show them even while refreshing so the list never blinks.
                // A failed page append retries that page, not the whole folder.
                if let Some(message) = error.as_deref() {
                    retry_banner(app, ui, message, RunDriveApp::retry_load);
                } else if let Some(message) = append_error.as_deref() {
                    retry_banner(app, ui, message, RunDriveApp::retry_load_more);
                } else if no_matches {
                    empty_block(
                        ui,
                        "No matches",
                        "No item in this folder matches your search.",
                        IconName::Search,
                    );
                }

                if !no_matches {
                    // CPUI's Table draws its own rounded border; wrapping it in
                    // another bordered box would double the frame.
                    ui.container(Style::column().fill()).children(|ui| {
                        let mut selected_row =
                            selected_row_index(&visible_items, selected_id.as_ref());
                        let response = files_table(ui, &visible_items, &mut selected_row);
                        if response.changed() {
                            let id = selected_row
                                .and_then(|row| visible_items.get(row))
                                .map(|item| item.id().clone());
                            app.select_visible_row(id);
                        }
                        if let Some(row) = response.activated()
                            && let Some(item) = visible_items.get(row).cloned()
                        {
                            app.activate_item(item);
                        } else if response.response().clicked()
                            && response.hovered().is_none()
                            && selected_id.is_some()
                        {
                            // A click on the empty area inside the table clears
                            // the selection (TableResponse covers the whole frame).
                            app.select_visible_row(None);
                        }
                    });
                    ui.row().w_fill().gap(12.0).items_center().children(|ui| {
                        let count = if searching {
                            format!("{visible} of {total} shown")
                        } else if total == 1 {
                            "1 item".to_string()
                        } else {
                            format!("{total} items")
                        };
                        ui.text(count).text_sm().text_color(theme.muted_foreground);
                        ui.spacer();
                        if ui
                            .button(if loading_more {
                                "Loading…"
                            } else {
                                "Load more"
                            })
                            .loading(loading_more)
                            .disabled(!has_more || loading_more)
                            .clicked()
                        {
                            app.load_more();
                        }
                    });
                }
            }
        });
}

fn retry_banner(
    app: &mut RunDriveApp,
    ui: &mut Ui<'_>,
    message: &str,
    retry: fn(&mut RunDriveApp),
) {
    let theme = ui.theme();
    ui.row()
        .w_fill()
        .gap(8.0)
        .items_center()
        .p(8.0)
        .rounded(theme.radius)
        .border(1.0, theme.danger)
        .children(|ui| {
            ui.icon(IconName::Error).size(14.0).text_color(theme.danger);
            ui.text(message.to_string()).text_color(theme.danger);
            if ui.button("Retry").ghost().clicked() {
                retry(app);
            }
        });
}
