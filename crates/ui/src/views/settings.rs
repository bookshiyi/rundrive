//! Settings screen: account, theme, update channel, updates, and about.
//!
//! Sign-in configuration (and how to change it) is documented outside the app
//! and is deliberately not shown here.

use cpui::{Style, Ui};

use crate::app::RunDriveApp;
use crate::components::format::format_bytes;
use crate::state::{ThemeChoice, UpdateStatus};
use rundrive_application::UpdateChannel;

fn channel_label(channel: UpdateChannel) -> &'static str {
    match channel {
        UpdateChannel::Stable => "Stable",
        UpdateChannel::Nightly => "Nightly",
    }
}

pub fn render(app: &mut RunDriveApp, ui: &mut Ui<'_>) {
    let theme = ui.theme();
    let account = app
        .state()
        .account()
        .map(|account| account.display_name().to_string())
        .unwrap_or_else(|| "Not signed in".to_string());
    let quota = app.state().quota_text().unwrap_or_default();
    let selected_theme = app.state().settings().theme();
    let dirty = app.state().settings().is_dirty();
    let save_error = app.state().settings().save_error().map(str::to_string);
    let note = app.state().settings().note().map(str::to_string);
    let version = app.environment().version.clone();
    let update_channel = app.state().settings().update_channel();
    let saved_update_channel = app.state().settings().saved_update_channel();
    let build_channel = app.environment().build_channel;
    let update_status = app.state().update().status().clone();
    let update_info = app.state().update().info().cloned();
    let available_channel = update_info
        .as_ref()
        .map(|info| info.channel())
        .unwrap_or(saved_update_channel);
    let switching_channel = available_channel != build_channel;
    let can_check = app.state().update().can_check();
    let can_install = app.state().update().can_install();

    let status_line = match &update_status {
        UpdateStatus::Idle => {
            format!(
                "RunDrive {version} is installed. Update channel: {}. Updates are checked at startup.",
                channel_label(saved_update_channel)
            )
        }
        UpdateStatus::Checking => "Checking for updates…".to_string(),
        UpdateStatus::Available => update_info
            .as_ref()
            .map(|info| {
                if switching_channel {
                    format!(
                        "{} version {} is available. Switching channels will install it.",
                        channel_label(info.channel()),
                        info.version()
                    )
                } else {
                    format!("Version {} is available.", info.version())
                }
            })
            .unwrap_or_else(|| "An update is available.".to_string()),
        UpdateStatus::UpToDate => format!(
            "You are up to date on the {} channel.",
            channel_label(saved_update_channel)
        ),
        UpdateStatus::Downloading { downloaded, total } => match total {
            Some(total) if *total > 0 => format!(
                "Downloading {} of {}…",
                format_bytes(*downloaded),
                format_bytes(*total)
            ),
            _ => format!("Downloading {}…", format_bytes(*downloaded)),
        },
        UpdateStatus::Installed => "Update installed. Restarting RunDrive…".to_string(),
        UpdateStatus::CheckFailed(error) => format!("Could not check for updates: {error}"),
        UpdateStatus::InstallFailed(error) => format!("Could not install the update: {error}"),
    };
    let status_color = match &update_status {
        UpdateStatus::CheckFailed(_) | UpdateStatus::InstallFailed(_) => theme.danger,
        _ => theme.muted_foreground,
    };

    let mut open_error: Option<String> = None;

    ui.scroll().fill().children(|ui| {
        ui.container(Style::column().w_fill().gap(12.0).p(16.0))
            .children(|ui| {
                // Account card.
                ui.container(
                    Style::column()
                        .w_fill()
                        .gap(8.0)
                        .p(16.0)
                        .rounded(theme.radius)
                        .border(1.0, theme.border),
                )
                .children(|ui| {
                    ui.heading("Account");
                    ui.row().gap(8.0).items_center().children(|ui| {
                        ui.icon(cpui::IconName::User)
                            .size(14.0)
                            .text_color(theme.muted_foreground);
                        ui.text(account.clone());
                    });
                    ui.text(quota.clone())
                        .text_sm()
                        .text_color(theme.muted_foreground);
                    if ui.button("Sign out").danger().clicked() {
                        app.sign_out();
                    }
                });

                // Theme card.
                ui.container(
                    Style::column()
                        .w_fill()
                        .gap(8.0)
                        .p(16.0)
                        .rounded(theme.radius)
                        .border(1.0, theme.border),
                )
                .children(|ui| {
                    ui.heading("Theme");
                    ui.text("System follows your desktop appearance.")
                        .text_sm()
                        .text_color(theme.muted_foreground);
                    ui.row().gap(8.0).children(|ui| {
                        for choice in ThemeChoice::all() {
                            let button = ui.button(choice.label()).small();
                            let button = if choice == selected_theme {
                                button.primary().aria_description("Selected theme")
                            } else {
                                button
                            };
                            if button.clicked() {
                                app.set_theme(choice);
                                ui.set_appearance(crate::theme::appearance(choice));
                            }
                        }
                    });
                    if let Some(error) = save_error.clone() {
                        ui.text(error).text_sm().text_color(theme.danger);
                    }
                    if let Some(note) = note.clone() {
                        ui.text(note).text_sm().text_color(theme.success);
                    }
                });

                // Updates card.
                ui.container(
                    Style::column()
                        .w_fill()
                        .gap(8.0)
                        .p(16.0)
                        .rounded(theme.radius)
                        .border(1.0, theme.border),
                )
                .children(|ui| {
                    ui.heading("Updates");
                    ui.text("Update channel").text_sm();
                    ui.row().gap(8.0).children(|ui| {
                        for choice in [UpdateChannel::Stable, UpdateChannel::Nightly] {
                            let button = ui
                                .button(channel_label(choice))
                                .small()
                                .disabled(!can_check);
                            let button = if choice == update_channel {
                                button.primary().aria_description("Selected update channel")
                            } else {
                                button
                            };
                            if button.clicked() {
                                app.set_update_channel(choice);
                            }
                        }
                    });
                    ui.text(
                        "Stable follows official releases; Nightly follows daily builds from the main branch and may be unstable. Switching channels installs the latest build of the target channel; its version may be lower.",
                    )
                    .text_sm()
                    .text_color(theme.muted_foreground);

                    ui.text(status_line.clone())
                        .text_sm()
                        .text_color(status_color);

                    if let UpdateStatus::Downloading { downloaded, total } = &update_status {
                        match total {
                            Some(total) => {
                                let fraction = if *total > 0 {
                                    *downloaded as f64 / *total as f64
                                } else {
                                    0.0
                                };
                                ui.progress(Some(fraction)).w_fill();
                            }
                            None => {
                                ui.progress(None).w_fill();
                            }
                        }
                    }

                    if let Some(info) = update_info.as_ref() {
                        if let Some(date) = info.date() {
                            ui.text(format!("Published {date}"))
                                .text_sm()
                                .text_color(theme.muted_foreground);
                        }
                        if let Some(url) = info.notes_url().map(str::to_string)
                            && ui.button("View release notes").small().clicked()
                            && let Err(error) = open::that_detached(&url)
                        {
                            open_error =
                                Some(format!("Could not open the release notes: {error}"));
                        }
                    }

                    ui.row().gap(8.0).children(|ui| {
                        if ui
                            .button("Check for updates")
                            .disabled(!can_check)
                            .clicked()
                        {
                            app.start_update_check(true);
                        }
                        if can_install
                            && ui
                                .button(if switching_channel {
                                    "Switch and update"
                                } else {
                                    "Download and update"
                                })
                                .primary()
                                .clicked()
                        {
                            app.install_update();
                        }
                    });
                });

                // About card.
                ui.container(
                    Style::column()
                        .w_fill()
                        .gap(4.0)
                        .p(16.0)
                        .rounded(theme.radius)
                        .border(1.0, theme.border),
                )
                .children(|ui| {
                    ui.text(format!("RunDrive {version}"));
                    ui.text("A Linux client that works with Microsoft OneDrive.")
                        .text_sm()
                        .text_color(theme.muted_foreground);
                    ui.text("Publisher: bookshiyi · License: MIT")
                        .text_sm()
                        .text_color(theme.muted_foreground);
                    ui.text("Not affiliated with, endorsed by, or sponsored by Microsoft.")
                        .text_sm()
                        .text_color(theme.muted_foreground);
                });

                ui.row().gap(8.0).justify_end().children(|ui| {
                    if ui
                        .button("Save settings")
                        .primary()
                        .disabled(!dirty)
                        .clicked()
                    {
                        app.save_settings();
                    }
                });
            });
    });

    if let Some(error) = open_error {
        app.report_failure(error);
    }
}
