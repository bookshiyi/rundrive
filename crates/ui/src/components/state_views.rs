//! Shared loading / empty / error blocks used by the browser and panels.

use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _,
    empty::{Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle},
    h_flex,
    label::Label,
    spinner::Spinner,
    v_flex,
};
use gpui_kit::{AnyElement, App, IntoElement, ParentElement, Styled, div};

/// Centered spinner with a status line.
pub fn loading_block(text: &str, cx: &App) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap_3()
        .child(Spinner::new().small())
        .child(Label::new(text.to_string()).text_color(muted))
        .into_any_element()
}

/// Centered empty state with an icon, title, and description.
pub fn empty_block(title: &str, description: &str, icon: IconName, cx: &App) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    Empty::new()
        .header(
            EmptyHeader::new()
                .media(
                    EmptyMedia::new()
                        .with_variant(gpui_kit::component::empty::EmptyMediaVariant::Icon)
                        .child(Icon::new(icon).small()),
                )
                .title(EmptyTitle::new().child(Label::new(title.to_string())))
                .description(EmptyDescription::new().child(Label::new(description.to_string()))),
        )
        .text_color(muted)
        .into_any_element()
}

/// Inline error card; the caller appends the retry affordance.
pub fn error_block(message: &str, cx: &App) -> AnyElement {
    let danger = cx.theme().danger;
    let muted = cx.theme().muted_foreground;
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap_3()
        .p_6()
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .text_color(danger)
                .child(Icon::new(IconName::CircleAlert).small())
                .child(Label::new("Something went wrong").text_color(danger)),
        )
        .child(
            div()
                .max_w(gpui_kit::px(520.))
                .child(Label::new(message.to_string()).text_color(muted)),
        )
        .into_any_element()
}
