//! Settings screen: account, theme, update channel, updates, and about.
//!
//! Sign-in configuration (and how to change it) is documented outside the app
//! and is deliberately not shown here.

use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    label::Label,
    progress::Progress,
    v_flex,
};
use gpui_kit::{
    AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement, Styled, Window,
};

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

pub fn render(
    app: &mut RunDriveApp,
    _window: &mut Window,
    cx: &mut Context<RunDriveApp>,
) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let danger = cx.theme().danger;
    let success = cx.theme().success;

    let account = app
        .state()
        .account()
        .map(|account| account.display_name().to_string())
        .unwrap_or_else(|| "Not signed in".to_string());
    let quota = app.state().quota_text().unwrap_or_default();
    let theme = app.state().settings().theme();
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

    let mut channel_buttons = h_flex().gap_2();
    for choice in [UpdateChannel::Stable, UpdateChannel::Nightly] {
        let active = choice == update_channel;
        let button = Button::new(format!("update-channel-{}", choice.key()))
            .label(channel_label(choice))
            .compact()
            .disabled(!can_check);
        let button = if active {
            button.primary()
        } else {
            button.secondary()
        };
        channel_buttons = channel_buttons.child(button.on_click(
            cx.listener(move |this, _, _window, cx| this.set_update_channel(choice, cx)),
        ));
    }

    let mut updates = v_flex()
        .gap_2()
        .p_4()
        .rounded_md()
        .border_1()
        .border_color(border)
        .child(Label::new("Updates").text_lg())
        .child(Label::new("Update channel").text_sm())
        .child(channel_buttons)
        .child(
            Label::new(
                "Stable follows official releases; Nightly follows daily builds from the main branch and may be unstable. Switching channels installs the latest build of the target channel; its version may be lower.",
            )
            .text_xs()
            .text_color(muted),
        );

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
        UpdateStatus::CheckFailed(_) | UpdateStatus::InstallFailed(_) => danger,
        _ => muted,
    };
    updates = updates.child(Label::new(status_line).text_xs().text_color(status_color));

    if let UpdateStatus::Downloading { downloaded, total } = update_status {
        let percent = total
            .filter(|total| *total > 0)
            .map(|total| (downloaded as f32 / total as f32) * 100.0)
            .unwrap_or(0.0);
        updates = updates.child(if total.is_some() {
            Progress::new("update-progress").value(percent).w_full()
        } else {
            Progress::new("update-progress").loading(true).w_full()
        });
    }

    if let Some(info) = update_info.as_ref() {
        if let Some(date) = info.date() {
            updates = updates.child(
                Label::new(format!("Published {date}"))
                    .text_xs()
                    .text_color(muted),
            );
        }
        if let Some(url) = info.notes_url().map(str::to_string) {
            updates = updates.child(
                Button::new("update-notes")
                    .compact()
                    .label("View release notes")
                    .on_click(move |_, _, cx| cx.open_url(&url)),
            );
        }
    }

    let mut update_buttons = h_flex().gap_2();
    update_buttons = update_buttons.child(
        Button::new("update-check")
            .secondary()
            .label("Check for updates")
            .disabled(!can_check)
            .on_click(cx.listener(|this, _, _window, cx| {
                this.start_update_check(true, cx);
            })),
    );
    if can_install {
        update_buttons = update_buttons.child(
            Button::new("update-install")
                .primary()
                .label(if switching_channel {
                    "Switch and update"
                } else {
                    "Download and update"
                })
                .on_click(cx.listener(|this, _, _window, cx| this.install_update(cx))),
        );
    }
    updates = updates.child(update_buttons);

    let about = v_flex()
        .gap_1()
        .p_4()
        .rounded_md()
        .border_1()
        .border_color(border)
        .child(Label::new(format!("RunDrive {version}")))
        .child(
            Label::new("A Linux client that works with Microsoft OneDrive.")
                .text_xs()
                .text_color(muted),
        )
        .child(
            Label::new("Publisher: bookshiyi · License: MIT")
                .text_xs()
                .text_color(muted),
        )
        .child(
            Label::new("Not affiliated with, endorsed by, or sponsored by Microsoft.")
                .text_xs()
                .text_color(muted),
        );

    let mut theme_buttons = h_flex().gap_2();
    for choice in ThemeChoice::all() {
        let active = choice == theme;
        let button = Button::new(format!("theme-{}", choice.as_str()))
            .label(choice.label())
            .compact();
        let button = if active {
            button.primary()
        } else {
            button.secondary()
        };
        theme_buttons =
            theme_buttons.child(button.on_click(
                cx.listener(move |this, _, window, cx| this.set_theme(choice, window, cx)),
            ));
    }

    v_flex()
        .id("settings-scroll")
        .size_full()
        .min_h_0()
        .overflow_y_scrollbar()
        .gap_3()
        .p_4()
        .child(
            v_flex()
                .gap_2()
                .p_4()
                .rounded_md()
                .border_1()
                .border_color(border)
                .child(Label::new("Account").text_lg())
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(Icon::new(IconName::CircleUser).small().text_color(muted))
                        .child(Label::new(account)),
                )
                .child(Label::new(quota).text_xs().text_color(muted))
                .child(
                    Button::new("settings-sign-out")
                        .danger()
                        .label("Sign out")
                        .on_click(cx.listener(|this, _, _window, cx| this.sign_out(cx))),
                ),
        )
        .child(
            v_flex()
                .gap_2()
                .p_4()
                .rounded_md()
                .border_1()
                .border_color(border)
                .child(Label::new("Theme").text_lg())
                .child(
                    Label::new("System follows your desktop appearance.")
                        .text_xs()
                        .text_color(muted),
                )
                .child(theme_buttons)
                .children(save_error.map(|error| {
                    Label::new(error)
                        .id("settings-save-error")
                        .text_xs()
                        .text_color(danger)
                }))
                .children(note.map(|note| {
                    Label::new(note)
                        .id("settings-save-note")
                        .text_xs()
                        .text_color(success)
                })),
        )
        .child(updates)
        .child(about)
        .child(
            h_flex().gap_2().justify_end().child(
                Button::new("settings-save")
                    .primary()
                    .label("Save settings")
                    .disabled(!dirty)
                    .on_click(cx.listener(|this, _, _window, cx| this.save_settings(cx))),
            ),
        )
        .into_any_element()
}
