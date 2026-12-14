//! Transfers screen: queue controls and per-transfer progress.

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
    AnyElement, Context, ElementId, InteractiveElement as _, IntoElement, ParentElement, Styled,
    div,
};
use rundrive_application::TransferSnapshot;
use rundrive_domain::TransferState;

use crate::app::RunDriveApp;
use crate::components::format::direction_label;

pub fn render(app: &mut RunDriveApp, cx: &mut Context<RunDriveApp>) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let danger = cx.theme().danger;

    let manually_paused = app.state().queue().status().manually_paused;
    let pause_label = app.state().queue().pause_button_label();
    let can_toggle_pause = app.state().queue().can_toggle_pause();
    let status_text = app.state().queue().status_text();
    let has_finished = app.state().queue().has_finished();
    let error = app.state().queue().last_error().map(str::to_string);
    let transfers: Vec<TransferSnapshot> = app.state().queue().transfers().to_vec();

    let mut header = h_flex()
        .gap_2()
        .items_center()
        .p_3()
        .border_b_1()
        .border_color(border)
        .child(Label::new("Transfers").text_lg())
        .child(Label::new(status_text).text_xs().text_color(muted))
        .child(div().flex_1())
        .child(
            Button::new("queue-toggle")
                .secondary()
                .icon(if manually_paused {
                    IconName::Play
                } else {
                    IconName::Pause
                })
                .label(pause_label)
                .disabled(!can_toggle_pause)
                .on_click(cx.listener(|this, _, _window, cx| this.toggle_pause(cx))),
        )
        .child(
            Button::new("queue-clear")
                .ghost()
                .icon(IconName::Delete)
                .label("Clear finished")
                .disabled(!has_finished)
                .on_click(cx.listener(|this, _, _window, cx| this.clear_finished(cx))),
        );

    if let Some(error) = error {
        header = header.child(Label::new(error).text_xs().text_color(danger));
    }

    let mut list = v_flex().gap_2().p_3();
    if transfers.is_empty() {
        list = list.child(
            v_flex()
                .gap_2()
                .items_center()
                .justify_center()
                .p_8()
                .child(Icon::new(IconName::ArrowDown).size_6().text_color(muted))
                .child(Label::new("No transfers yet").text_color(muted))
                .child(
                    Label::new("Downloads and uploads you start appear here.")
                        .text_xs()
                        .text_color(muted),
                ),
        );
    } else {
        for (index, transfer) in transfers.iter().enumerate() {
            list = list.child(transfer_row(index, transfer, cx));
        }
    }

    v_flex()
        .size_full()
        .min_h_0()
        .child(header)
        .child(
            div()
                .id("transfer-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scrollbar()
                .child(list),
        )
        .into_any_element()
}

fn transfer_row(
    index: usize,
    transfer: &TransferSnapshot,
    cx: &mut Context<RunDriveApp>,
) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let danger = cx.theme().danger;
    let success = cx.theme().success;
    let id = transfer.id.clone();

    let state_label = transfer.state.to_string();
    let state_color = match transfer.state {
        TransferState::Done => success,
        TransferState::Failed | TransferState::Cancelled => danger,
        _ => muted,
    };

    let can_cancel = !transfer.state.is_terminal() && transfer.state != TransferState::Failed;
    let can_retry = matches!(
        transfer.state,
        TransferState::Failed | TransferState::Cancelled
    );

    let mut actions = h_flex().gap_1().justify_end();
    if can_cancel {
        let target = id.clone();
        actions = actions.child(
            Button::new(format!("cancel-transfer-{index}"))
                .ghost()
                .icon(IconName::Close)
                .tooltip("Cancel")
                .on_click(cx.listener(move |this, _, _window, cx| {
                    this.cancel_transfer(target.clone(), cx)
                })),
        );
    }
    if can_retry {
        let target = id.clone();
        actions =
            actions.child(
                Button::new(format!("retry-transfer-{index}"))
                    .secondary()
                    .icon(IconName::RotateCw)
                    .label("Retry")
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        this.retry_transfer(target.clone(), cx)
                    })),
            );
    }

    let mut row = v_flex()
        .gap_2()
        .p_3()
        .rounded_md()
        .border_1()
        .border_color(border)
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .child(
                    Icon::new(match transfer.direction {
                        rundrive_domain::TransferDirection::Upload => IconName::ArrowUp,
                        rundrive_domain::TransferDirection::Download => IconName::ArrowDown,
                    })
                    .small(),
                )
                .child(Label::new(transfer.name.as_str().to_string()))
                .child(div().flex_1())
                .child(Label::new(state_label).text_xs().text_color(state_color)),
        )
        .child(
            Progress::new(ElementId::Name(
                format!("transfer-progress-{}", transfer.id.as_str()).into(),
            ))
            .value(transfer.progress_percent as f32 / 100.0)
            .small(),
        )
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .child(
                    Label::new(format!(
                        "{} · {}%",
                        direction_label(matches!(
                            transfer.direction,
                            rundrive_domain::TransferDirection::Upload
                        )),
                        transfer.progress_percent
                    ))
                    .text_xs()
                    .text_color(muted),
                )
                .child(div().flex_1())
                .child(actions),
        );

    if let Some(error) = transfer.error.as_deref() {
        row = row.child(Label::new(error.to_string()).text_xs().text_color(danger));
    }

    row.into_any_element()
}
