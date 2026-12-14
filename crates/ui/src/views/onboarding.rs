//! Onboarding: app identity and sign-in.
//!
//! How the Microsoft sign-in is configured is documented outside the GUI; this
//! screen only explains a generic setup failure and never names configuration
//! details.

use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    label::Label,
    spinner::Spinner,
    v_flex,
};
use gpui_kit::{AnyElement, Context, IntoElement, ParentElement, Styled, Window, div, px};

use crate::app::RunDriveApp;

pub fn render(
    app: &mut RunDriveApp,
    _window: &mut Window,
    cx: &mut Context<RunDriveApp>,
) -> AnyElement {
    let background = cx.theme().background;
    let foreground = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let danger = cx.theme().danger;
    let border = cx.theme().border;

    let busy = app.state().is_busy();
    let can_sign_in = app.state().can_sign_in();
    let status_text = app.state().status_text();
    let error = app.state().status().error().map(str::to_string);
    let connected = app.is_connected();

    let mut actions = div().flex().flex_row().gap_2().justify_center().flex_wrap();
    if can_sign_in {
        actions = actions.child(
            Button::new("sign-in")
                .primary()
                .label(if busy {
                    "Signing in…"
                } else {
                    "Sign in with Microsoft"
                })
                .loading(busy)
                .disabled(busy || !connected)
                .on_click(cx.listener(|this, _, _window, cx| this.sign_in(cx))),
        );
    }
    actions = actions.child(
        Button::new("quit")
            .ghost()
            .label("Quit")
            .on_click(|_, _, cx| cx.quit()),
    );

    let mut card = v_flex().gap_3().child(Label::new(status_text));
    if busy {
        card = card.child(
            div()
                .flex()
                .flex_row()
                .gap_2()
                .items_center()
                .child(Spinner::new().small())
                .child(Label::new("This can take a moment.").text_color(muted)),
        );
    }
    if let Some(error) = error {
        card = card.child(
            v_flex()
                .gap_2()
                .p_3()
                .rounded_md()
                .border_1()
                .border_color(danger)
                .child(Label::new(error).text_color(danger)),
        );
    }
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_5()
        .p_8()
        .bg(background)
        .text_color(foreground)
        .child(Label::new("RunDrive").text_2xl())
        .child(Label::new("A Linux client that works with Microsoft OneDrive.").text_color(muted))
        .child(
            div()
                .max_w(px(620.))
                .w_full()
                .flex()
                .flex_col()
                .gap_4()
                .p_6()
                .rounded_lg()
                .border_1()
                .border_color(border)
                .child(card)
                .child(actions),
        )
        .child(
            Label::new("Personal Microsoft accounts only · MIT · publisher bookshiyi")
                .text_xs()
                .text_color(muted),
        )
        .into_any_element()
}
