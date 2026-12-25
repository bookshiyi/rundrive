//! Transfers screen: queue controls and per-transfer progress.

use cpui::{IconName, Style, Ui};
use rundrive_domain::{Transfer, TransferState};

use crate::app::RunDriveApp;
use crate::components::format::{
    direction_label, format_bytes, format_progress_percent, format_speed,
};

pub fn render(app: &mut RunDriveApp, ui: &mut Ui<'_>) {
    let theme = ui.theme();
    let manually_paused = app.state().queue().status().manually_paused;
    let pause_label = app.state().queue().pause_button_label();
    let can_toggle_pause = app.state().queue().can_toggle_pause();
    let status_text = app.state().queue().status_text();
    let has_finished = app.state().queue().has_finished();
    let error = app.state().queue().last_error().map(str::to_string);
    let transfers: Vec<Transfer> = app.state().queue().transfers().to_vec();
    let active_count = app.state().queue().active_count();
    let overall_progress = app.state().queue().overall_progress();
    let (overall_done, overall_total) = app.state().queue().overall_bytes();
    let upload_speed = format_speed(app.state().queue().upload_speed_bps());
    let download_speed = format_speed(app.state().queue().download_speed_bps());
    let overall_speed = format_speed(app.state().queue().overall_speed_bps());

    ui.container(Style::column().fill()).children(|ui| {
        ui.container(
            Style::row()
                .w_fill()
                .gap(8.0)
                .items_center()
                .p(12.0)
                .border(1.0, theme.border),
        )
        .children(|ui| {
            ui.text("Transfers").text_size(18.0);
            ui.text(status_text)
                .text_sm()
                .text_color(theme.muted_foreground);
            ui.spacer();
            if ui
                .button(pause_label)
                .icon(if manually_paused {
                    IconName::Play
                } else {
                    IconName::Pause
                })
                .disabled(!can_toggle_pause)
                .clicked()
            {
                app.toggle_pause();
            }
            if ui
                .button("Clear finished")
                .ghost()
                .icon(IconName::Trash)
                .disabled(!has_finished)
                .clicked()
            {
                app.clear_finished();
            }
            if let Some(error) = error {
                ui.text(error).text_sm().text_color(theme.danger);
            }
        });

        if active_count > 0 {
            let overall_percent = format_progress_percent(overall_progress);
            let overall_bytes = if overall_total == 0 || overall_done > overall_total {
                format_bytes(overall_done)
            } else {
                format!(
                    "{} / {}",
                    format_bytes(overall_done),
                    format_bytes(overall_total)
                )
            };
            ui.container(
                Style::column()
                    .w_fill()
                    .gap(6.0)
                    .px(12.0)
                    .py(8.0)
                    .border(1.0, theme.border),
            )
            .children(|ui| {
                ui.row().w_fill().gap(8.0).items_center().children(|ui| {
                    ui.text("Overall").text_sm();
                    ui.text(format!(
                        "{overall_percent} · {overall_bytes} · {overall_speed} total"
                    ))
                    .text_sm()
                    .text_color(theme.muted_foreground);
                    ui.spacer();
                    ui.text(format!("↑ {upload_speed} · ↓ {download_speed}"))
                        .text_sm()
                        .text_color(theme.muted_foreground);
                });
                ui.progress(overall_progress)
                    .aria_label("Overall progress")
                    .aria_value(overall_percent)
                    .w_fill();
            });
        }

        ui.scroll().w_fill().h_fill().children(|ui| {
            ui.container(Style::column().w_fill().gap(8.0).p(12.0))
                .children(|ui| {
                    if transfers.is_empty() {
                        ui.container(
                            Style::column()
                                .w_fill()
                                .gap(8.0)
                                .items_center()
                                .justify_center()
                                .p(32.0),
                        )
                        .children(|ui| {
                            ui.icon(IconName::ArrowDown)
                                .size(24.0)
                                .text_color(theme.muted_foreground);
                            ui.text("No transfers yet")
                                .text_color(theme.muted_foreground);
                            ui.text("Downloads and uploads you start appear here.")
                                .text_sm()
                                .text_color(theme.muted_foreground);
                        });
                    } else {
                        for transfer in &transfers {
                            transfer_row(app, ui, transfer);
                        }
                    }
                });
        });
    });
}

fn transfer_row(app: &mut RunDriveApp, ui: &mut Ui<'_>, transfer: &Transfer) {
    let theme = ui.theme();
    let id = transfer.id().clone();
    let name = transfer.name().as_str().to_string();
    let cancel_label = format!("Cancel {name}");
    let retry_label = format!("Retry {name}");
    let state_label = transfer.state().to_string();
    let state_color = match transfer.state() {
        TransferState::Done => theme.success,
        TransferState::Failed | TransferState::Cancelled => theme.danger,
        _ => theme.muted_foreground,
    };
    let can_cancel = !transfer.state().is_terminal() && transfer.state() != TransferState::Failed;
    let can_retry = matches!(
        transfer.state(),
        TransferState::Failed | TransferState::Cancelled
    );
    let fraction = transfer.progress_fraction();
    let percent_text = format_progress_percent(fraction);
    let bytes_text =
        if transfer.bytes_total() == 0 || transfer.bytes_done() > transfer.bytes_total() {
            format_bytes(transfer.bytes_done())
        } else {
            format!(
                "{} / {}",
                format_bytes(transfer.bytes_done()),
                format_bytes(transfer.bytes_total())
            )
        };
    let mut detail = format!(
        "{} · {percent_text} · {bytes_text}",
        direction_label(transfer.direction())
    );
    if transfer.speed_bps() > 0 {
        detail.push_str(&format!(" · {}", format_speed(transfer.speed_bps())));
    }

    ui.container(
        Style::column()
            .w_fill()
            .gap(8.0)
            .p(12.0)
            .rounded(theme.radius)
            .border(1.0, theme.border),
    )
    .children(|ui| {
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.icon(match transfer.direction() {
                rundrive_domain::TransferDirection::Upload => IconName::ArrowUp,
                rundrive_domain::TransferDirection::Download => IconName::ArrowDown,
            })
            .size(14.0);
            ui.text(name.clone());
            ui.spacer();
            ui.text(state_label).text_sm().text_color(state_color);
        });
        ui.progress(fraction)
            .aria_label(format!("{name} progress"))
            .aria_value(percent_text.clone())
            .w_fill();
        ui.row().w_fill().gap(8.0).items_center().children(|ui| {
            ui.text(detail).text_sm().text_color(theme.muted_foreground);
            ui.spacer();
            if can_cancel
                && ui
                    .button("Cancel")
                    .aria_label(cancel_label)
                    .ghost()
                    .icon(IconName::Close)
                    .icon_only()
                    .tooltip("Cancel")
                    .clicked()
            {
                app.cancel_transfer(id.clone());
            }
            if can_retry
                && ui
                    .button("Retry")
                    .aria_label(retry_label)
                    .icon(IconName::RotateCcw)
                    .clicked()
            {
                app.retry_transfer(id.clone());
            }
        });
        if let Some(error) = transfer.error() {
            ui.text(error.to_string())
                .text_sm()
                .text_color(theme.danger);
        }
    });
}
