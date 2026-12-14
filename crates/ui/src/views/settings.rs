//! Settings screen: account, theme, and about.
//!
//! This screen only owns the theme. Sign-in configuration (and how to change it)
//! is documented outside the app and is deliberately not shown here.

use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    label::Label,
    v_flex,
};
use gpui_kit::{
    AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement, Styled, Window,
};

use crate::app::RunDriveApp;
use crate::state::ThemeChoice;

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
    let load_error = app.state().settings().load_error().map(str::to_string);
    let save_error = app.state().settings().save_error().map(str::to_string);
    let note = app.state().settings().note().map(str::to_string);
    let version = app.environment().version.clone();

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
                .children(load_error.map(|error| {
                    Label::new(format!("Could not load settings: {error}"))
                        .id("settings-load-error")
                        .text_xs()
                        .text_color(danger)
                }))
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
