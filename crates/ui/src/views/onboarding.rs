//! Onboarding: app identity and sign-in.
//!
//! How the Microsoft sign-in is configured is documented outside the GUI; this
//! screen only explains a generic setup failure and never names configuration
//! details.

use cpui::{Style, Ui};

use crate::app::RunDriveApp;

pub fn render(app: &mut RunDriveApp, ui: &mut Ui<'_>) {
    let theme = ui.theme();
    let busy = app.state().is_busy();
    let can_sign_in = app.state().can_sign_in();
    let status_text = app.state().status_text();
    let error = app.state().status().error().map(str::to_string);
    let connected = app.is_connected();

    ui.container(
        Style::column()
            .fill()
            .items_center()
            .justify_center()
            .gap(20.0)
            .p(32.0),
    )
    .children(|ui| {
        ui.title("RunDrive");
        ui.text("A Linux client that works with Microsoft OneDrive.")
            .text_color(theme.muted_foreground);
        ui.container(
            Style::column()
                .w_fill()
                .max_w(620.0)
                .gap(16.0)
                .p(24.0)
                .rounded(theme.radius_lg)
                .border(1.0, theme.border),
        )
        .children(|ui| {
            ui.container(Style::column().w_fill().gap(12.0))
                .children(|ui| {
                    ui.text(status_text);
                    if busy {
                        ui.row().gap(8.0).items_center().children(|ui| {
                            ui.spinner();
                            ui.text("This can take a moment.")
                                .text_color(theme.muted_foreground);
                        });
                    }
                    if let Some(error) = error {
                        ui.container(
                            Style::column()
                                .w_fill()
                                .gap(8.0)
                                .p(12.0)
                                .rounded(theme.radius)
                                .border(1.0, theme.danger),
                        )
                        .children(|ui| {
                            ui.text(error).text_color(theme.danger);
                        });
                    }
                });
            ui.row()
                .w_fill()
                .gap(8.0)
                .justify_center()
                .flex_wrap()
                .children(|ui| {
                    if can_sign_in {
                        let label = if busy {
                            "Signing in…"
                        } else {
                            "Sign in with Microsoft"
                        };
                        if ui
                            .button(label)
                            .primary()
                            .loading(busy)
                            .disabled(busy || !connected)
                            .clicked()
                        {
                            app.sign_in();
                        }
                    }
                    if ui.button("Quit").ghost().clicked() {
                        ui.quit();
                    }
                });
        });
        ui.text("Personal Microsoft accounts only · MIT · publisher bookshiyi")
            .text_sm()
            .text_color(theme.muted_foreground);
    });
}
