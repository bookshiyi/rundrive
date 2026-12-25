//! Main shell: sidebar, toolbar, breadcrumb, content, status bar.

use cpui::{IconName, Key, Style, Ui};

use crate::app::RunDriveApp;
use crate::state::Screen;

pub fn render(app: &mut RunDriveApp, ui: &mut Ui<'_>) {
    let theme = ui.theme();
    ui.row()
        .fill()
        .items_stretch()
        .bg(theme.background)
        .children(|ui| {
            render_sidebar(app, ui);
            ui.container(Style::column().fill()).children(|ui| {
                render_toolbar(app, ui);
                if let Some(message) = app.state().message().map(str::to_string) {
                    render_message_banner(app, ui, &message);
                }
                let screen = app.state().screen();
                ui.container(Style::column().fill())
                    .children(|ui| match screen {
                        Screen::Files => crate::views::files::render(app, ui),
                        Screen::Transfers => crate::views::transfers::render(app, ui),
                        Screen::Settings => crate::views::settings::render(app, ui),
                    });
                render_status_bar(app, ui);
            });
        });
}

/// Dismissible banner for session-level messages while signed in.
fn render_message_banner(app: &mut RunDriveApp, ui: &mut Ui<'_>, message: &str) {
    let theme = ui.theme();
    ui.row()
        .w_fill()
        .items_center()
        .gap(8.0)
        .px(12.0)
        .py(8.0)
        .border(1.0, theme.border)
        .text_color(theme.muted_foreground)
        .children(|ui| {
            ui.text(message.to_string()).w_fill();
            if ui
                .button("Dismiss message")
                .ghost()
                .icon(IconName::Close)
                .icon_only()
                .tooltip("Dismiss")
                .clicked()
            {
                app.dismiss_message();
            }
        });
}

fn render_sidebar(app: &mut RunDriveApp, ui: &mut Ui<'_>) {
    let theme = ui.theme();
    let screen = app.state().screen();
    let collapsed = app.state().sidebar_collapsed();
    let account = app
        .state()
        .account()
        .map(|account| account.display_name().to_string())
        .unwrap_or_else(|| "OneDrive".to_string());
    let quota = app
        .state()
        .quota_text()
        .unwrap_or_else(|| "Quota unavailable".to_string());
    let active_transfers = app.state().queue().active_count();
    let update_info = app.state().update().info().cloned();
    let update_ready = app.state().update().can_install();
    let update_busy = app.state().update().is_installing();

    let style = if collapsed {
        Style::column()
            .h_fill()
            .w(48.0)
            .py(8.0)
            .px(4.0)
            .gap(8.0)
            .border(1.0, theme.border)
            .bg(theme.background)
    } else {
        Style::column()
            .h_fill()
            .w(240.0)
            .p(8.0)
            .gap(8.0)
            .border(1.0, theme.border)
            .bg(theme.background)
    };

    ui.container(style).children(|ui| {
        // Header: drive icon, identity, and the collapse/expand toggle.
        if collapsed {
            ui.container(Style::column().w_fill().items_center().gap(4.0))
                .children(|ui| {
                    ui.icon(IconName::HardDrive)
                        .size(14.0)
                        .text_color(theme.muted_foreground);
                    if sidebar_toggle(ui, true) {
                        app.toggle_sidebar();
                    }
                });
        } else {
            ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                ui.icon(IconName::HardDrive)
                    .size(14.0)
                    .text_color(theme.muted_foreground);
                ui.container(Style::column().w_fill().gap(2.0))
                    .children(|ui| {
                        ui.text("RunDrive").text_size(18.0).font_semibold();
                        ui.text("works with Microsoft OneDrive")
                            .text_sm()
                            .text_color(theme.muted_foreground);
                    });
                if sidebar_toggle(ui, false) {
                    app.toggle_sidebar();
                }
            });
        }

        // Navigation: only My files and Transfers. Settings lives on the account control.
        let mut current = screen;
        let files_clicked = ui
            .sidebar_item(&mut current, Screen::Files, "My files")
            .icon(IconName::Folder)
            .response()
            .clicked();
        if files_clicked {
            if screen == Screen::Files {
                app.navigate_root();
            } else {
                app.show_screen(Screen::Files);
            }
        }
        let transfers_label = if active_transfers > 0 {
            format!("Transfers ({active_transfers})")
        } else {
            "Transfers".to_string()
        };
        let mut current = app.state().screen();
        let transfers_clicked = ui
            .sidebar_item(&mut current, Screen::Transfers, transfers_label)
            .icon(IconName::ArrowDown)
            .response()
            .clicked();
        if transfers_clicked {
            app.show_screen(Screen::Transfers);
        }

        ui.spacer();

        // Footer: update indicator, account control, quota.
        let footer_style = if collapsed {
            Style::column().w_fill().items_center().gap(8.0)
        } else {
            Style::column().w_fill().gap(8.0)
        };
        ui.container(footer_style).children(|ui| {
            if update_ready {
                let label = update_info
                    .as_ref()
                    .map(|info| format!("Update to v{}", info.version()))
                    .unwrap_or_else(|| "Update available".to_string());
                let clicked = if collapsed {
                    ui.button("Update RunDrive")
                        .ghost()
                        .icon(IconName::ArrowUp)
                        .icon_only()
                        .tooltip("Update available")
                        .clicked()
                } else {
                    ui.button(label)
                        .ghost()
                        .icon(IconName::ArrowUp)
                        .aria_label("Update RunDrive")
                        .tooltip("Update available")
                        .w_fill()
                        .clicked()
                };
                if clicked {
                    app.show_screen(Screen::Settings);
                }
            } else if update_busy && !collapsed {
                ui.text("Updating RunDrive…")
                    .text_sm()
                    .text_color(theme.muted_foreground);
            }

            let settings_clicked = if collapsed {
                ui.button("Settings")
                    .ghost()
                    .icon(IconName::User)
                    .icon_only()
                    .tooltip("Settings")
                    .clicked()
            } else {
                ui.button(account)
                    .ghost()
                    .icon(IconName::User)
                    .aria_label("Settings")
                    .tooltip("Settings")
                    .w_fill()
                    .clicked()
            };
            if settings_clicked {
                app.show_screen(Screen::Settings);
            }

            if !collapsed {
                ui.text(quota).text_sm().text_color(theme.muted_foreground);
            }
        });
    });
}

fn sidebar_toggle(ui: &mut Ui<'_>, collapsed: bool) -> bool {
    let label = if collapsed {
        "Expand sidebar"
    } else {
        "Collapse sidebar"
    };
    ui.button(label)
        .ghost()
        .icon(if collapsed {
            IconName::Sidebar
        } else {
            IconName::SidebarCollapsed
        })
        .icon_only()
        .tooltip(label)
        .clicked()
}

fn render_toolbar(app: &mut RunDriveApp, ui: &mut Ui<'_>) {
    let theme = ui.theme();
    let can_go_up = app.state().browser().can_go_up();
    let loading = app.state().browser().is_loading();
    let selected_file = app
        .state()
        .browser()
        .selected_visible_item()
        .map(|item| !item.is_folder())
        .unwrap_or(false);
    let signed_in = app.state().is_signed_in();
    let can_browse = signed_in && app.state().browser().has_drive();
    let crumbs = app.state().browser().breadcrumbs();

    ui.container(
        Style::row()
            .w_fill()
            .items_center()
            .gap(4.0)
            .px(8.0)
            .py(6.0)
            .border(1.0, theme.border),
    )
    .children(|ui| {
        if ui
            .button("Up one folder")
            .ghost()
            .icon(IconName::ArrowUp)
            .icon_only()
            .tooltip("Up one folder")
            .disabled(!can_go_up)
            .clicked()
        {
            app.navigate_up();
        }
        if ui
            .button("Refresh")
            .ghost()
            .icon(IconName::Refresh)
            .icon_only()
            .tooltip("Refresh")
            .loading(loading)
            .disabled(!can_browse)
            .clicked()
        {
            app.refresh();
        }
        ui.container(Style::row().w(8.0));
        if ui
            .button("Download")
            .icon(IconName::Download)
            .disabled(!selected_file)
            .clicked()
        {
            app.download_selected();
        }
        if ui
            .button("Upload")
            .icon(IconName::Upload)
            .disabled(!can_browse)
            .clicked()
        {
            app.prompt_upload();
        }
        let new_folder = ui
            .button("New folder")
            .icon(IconName::FolderPlus)
            .disabled(!can_browse)
            .clicked();
        if new_folder {
            app.open_new_folder_dialog(ui);
        }

        ui.spacer();
        let navigate_to = ui.row().gap(6.0).items_center().children(|ui| {
            ui.icon(IconName::FolderOpen)
                .size(14.0)
                .text_color(theme.muted_foreground);
            ui.breadcrumb().children(|path| {
                let last = crumbs.len().saturating_sub(1);
                let mut navigate = None;
                for (index, segment) in crumbs.iter().enumerate() {
                    if index == last {
                        path.current(segment.name.clone());
                    } else if path.item(segment.name.clone()).clicked() {
                        navigate = Some(index);
                    }
                }
                navigate
            })
        });
        if let Some(index) = navigate_to {
            app.navigate_to(index);
        }

        // CPUI's TextInput consumes Escape by clearing focus before its response
        // is checked. Handle Escape first, while the previous frame's focused
        // search response still matches the current focus, and take the key so
        // the input keeps focus for further typing.
        if let Some(previous) = app.search_response
            && ui.key_pressed_on(&previous, Key::Escape)
            && ui.take_key(Key::Escape)
        {
            app.search_text.clear();
            app.search_changed(String::new());
        }
        let search = ui
            .text_input(&mut app.search_text)
            .placeholder("Search this folder")
            .small()
            .w(220.0)
            .icon(IconName::Search)
            .aria_label("Search this folder")
            .response();
        app.search_response = Some(search);
        if search.changed() {
            let value = app.search_text.clone();
            app.search_changed(value);
        }
    });
}

fn render_status_bar(app: &mut RunDriveApp, ui: &mut Ui<'_>) {
    let theme = ui.theme();
    let account = app
        .state()
        .account()
        .map(|account| account.display_name().to_string())
        .unwrap_or_default();
    let quota = app.state().quota_text().unwrap_or_default();
    let queue = app.state().queue();
    let queue_text = queue.summary_text();
    let error = queue.last_error().map(str::to_string);
    let overall_speed = if queue.active_count() > 0 {
        Some(format!(
            "↑ {} · ↓ {} · {} · {}",
            crate::components::format::format_speed(queue.upload_speed_bps()),
            crate::components::format::format_speed(queue.download_speed_bps()),
            crate::components::format::format_speed(queue.overall_speed_bps()),
            crate::components::format::format_progress_percent(queue.overall_progress()),
        ))
    } else {
        None
    };

    ui.container(
        Style::row()
            .w_fill()
            .items_center()
            .gap(8.0)
            .px(12.0)
            .py(6.0)
            .border(1.0, theme.border),
    )
    .children(|ui| {
        ui.icon(IconName::User)
            .size(14.0)
            .text_color(theme.muted_foreground);
        ui.text(account);
        ui.spacer();
        if let Some(overall_speed) = overall_speed {
            ui.text(overall_speed)
                .text_sm()
                .text_color(theme.muted_foreground);
        }
        ui.text(queue_text).text_sm();
        if !quota.is_empty() {
            ui.icon(IconName::HardDrive)
                .size(14.0)
                .text_color(theme.muted_foreground);
            ui.text(quota).text_sm();
        }
        if let Some(error) = error {
            ui.text(error).text_sm().text_color(theme.muted_foreground);
            if ui
                .button("Dismiss transfer error")
                .ghost()
                .icon(IconName::Close)
                .icon_only()
                .tooltip("Dismiss")
                .clicked()
            {
                app.dismiss_queue_error();
            }
        }
    });
}
