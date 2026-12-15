//! Files screen: folder table, pagination, and the search/no-match states.

use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    label::Label,
    table::DataTable,
    v_flex,
};
use gpui_kit::{
    AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement, Styled, Window, div,
};

use crate::app::RunDriveApp;
use crate::components::state_views::{empty_block, error_block, loading_block};

pub fn render(
    app: &mut RunDriveApp,
    _window: &mut Window,
    cx: &mut Context<RunDriveApp>,
) -> AnyElement {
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
    let visible = browser.visible_items().len();
    let table = app.table().cloned();

    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;

    let mut content = div().flex().flex_col().size_full().gap_2().p_3();

    if loading && !has_items {
        content = content.child(loading_block("Loading this folder…", cx));
    } else if !has_items {
        content = content.child(match (has_drive, error.as_deref()) {
            (_, Some(message)) => v_flex()
                .size_full()
                .gap_3()
                .items_center()
                .justify_center()
                .child(error_block(message, cx))
                .child(
                    Button::new("retry-load")
                        .primary()
                        .label("Try again")
                        .on_click(cx.listener(|this, _, _window, cx| this.retry_load(cx))),
                )
                .into_any_element(),
            (false, None) => v_flex()
                .size_full()
                .gap_3()
                .items_center()
                .justify_center()
                .child(error_block(
                    "RunDrive could not open your OneDrive folder yet.",
                    cx,
                ))
                .child(
                    Button::new("retry-drive")
                        .primary()
                        .label("Try again")
                        .on_click(cx.listener(|this, _, _window, cx| this.retry_load(cx))),
                )
                .into_any_element(),
            (true, None) => empty_block(
                "This folder is empty",
                "Use Upload to add files, or New folder to organise this folder.",
                IconName::FolderOpen,
                cx,
            ),
        });
    } else {
        // Rows exist: show them even while refreshing so the list never blinks.
        // A failed page append retries that page, not the whole folder.
        if let Some(message) = error.as_deref() {
            content = content.child(retry_banner(
                message,
                "retry-banner",
                RunDriveApp::retry_load,
                cx,
            ));
        } else if let Some(message) = append_error.as_deref() {
            content = content.child(retry_banner(
                message,
                "retry-more-banner",
                RunDriveApp::retry_load_more,
                cx,
            ));
        } else if no_matches {
            content = content.child(empty_block(
                "No matches",
                "No item in this folder matches your search.",
                IconName::Search,
                cx,
            ));
        }

        if !no_matches {
            if let Some(table) = table {
                content = content.child(
                    div()
                        .id("files-table-host")
                        .flex_1()
                        .min_h_0()
                        .border_1()
                        .border_color(border)
                        .rounded_md()
                        .child(DataTable::new(&table).stripe(true).bordered(false)),
                );
            }
            content = content.child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(
                        Label::new(if searching {
                            format!("{visible} of {total} shown")
                        } else if total == 1 {
                            "1 item".to_string()
                        } else {
                            format!("{total} items")
                        })
                        .text_xs()
                        .text_color(muted),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("load-more")
                            .secondary()
                            .label(if loading_more {
                                "Loading…"
                            } else {
                                "Load more"
                            })
                            .loading(loading_more)
                            .disabled(!has_more || loading_more)
                            .on_click(cx.listener(|this, _, _window, cx| this.load_more(cx))),
                    ),
            );
        }
    }

    v_flex()
        .size_full()
        .min_h_0()
        .child(content)
        .into_any_element()
}

fn retry_banner(
    message: &str,
    button_id: &'static str,
    retry: fn(&mut RunDriveApp, &mut Context<RunDriveApp>),
    cx: &mut Context<RunDriveApp>,
) -> AnyElement {
    let danger = cx.theme().danger;
    h_flex()
        .gap_2()
        .items_center()
        .p_2()
        .rounded_md()
        .border_1()
        .border_color(danger)
        .child(Icon::new(IconName::CircleAlert).small().text_color(danger))
        .child(Label::new(message.to_string()).text_color(danger))
        .child(
            Button::new(button_id)
                .ghost()
                .label("Retry")
                .on_click(cx.listener(move |this, _, _window, cx| retry(this, cx))),
        )
        .into_any_element()
}
