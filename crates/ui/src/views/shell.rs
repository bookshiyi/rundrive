//! Main shell: sidebar, toolbar, breadcrumb, content, status bar.

use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::Input,
    label::Label,
    sidebar::{Sidebar, SidebarCollapsible, SidebarMenu, SidebarMenuItem, SidebarToggleButton},
    status_bar::StatusBar,
    toolbar::Toolbar,
    v_flex,
};
use gpui_kit::{
    AnyElement, Context, Entity, InteractiveElement as _, IntoElement, ParentElement, Styled,
    Window, div, px,
};

use crate::app::RunDriveApp;
use crate::state::Screen;

pub fn render(
    app: &mut RunDriveApp,
    window: &mut Window,
    cx: &mut Context<RunDriveApp>,
) -> AnyElement {
    let background = cx.theme().background;
    let border = cx.theme().border;

    let sidebar = render_sidebar(app, cx);
    let message = app.state().message().map(str::to_string);
    let content = match app.state().screen() {
        Screen::Files => crate::views::files::render(app, window, cx),
        Screen::Transfers => crate::views::transfers::render(app, cx),
        Screen::Settings => crate::views::settings::render(app, window, cx),
    };

    let mut main = v_flex()
        .flex_1()
        .min_w_0()
        .h_full()
        .border_l_1()
        .border_color(border)
        .child(render_toolbar(app, cx));
    if let Some(message) = message {
        main = main.child(render_message_banner(&message, cx));
    }
    main = main
        .child(div().flex_1().min_h_0().child(content))
        .child(render_status_bar(app, cx));

    h_flex()
        .size_full()
        .flex_row()
        .items_stretch()
        .bg(background)
        .child(sidebar)
        .child(main)
        .into_any_element()
}

/// Dismissible banner for session-level messages while signed in.
fn render_message_banner(message: &str, cx: &mut Context<RunDriveApp>) -> AnyElement {
    let border = cx.theme().border;
    let muted = cx.theme().muted_foreground;
    let entity = cx.entity();

    h_flex()
        .id("message-banner")
        .w_full()
        .items_center()
        .gap_2()
        .px_3()
        .py_2()
        .border_b_1()
        .border_color(border)
        .child(Label::new(message).flex_1().min_w_0())
        .child(
            Button::new("dismiss-message")
                .ghost()
                .icon(IconName::Close)
                .tooltip("Dismiss")
                .accessibility_label("Dismiss message")
                .on_click(move |_, _, cx| {
                    entity.update(cx, |this, cx| this.dismiss_message(cx));
                }),
        )
        .text_color(muted)
        .into_any_element()
}

fn render_sidebar(app: &mut RunDriveApp, cx: &mut Context<RunDriveApp>) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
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

    let entity = cx.entity();
    let to_files = entity.clone();
    let to_transfers = entity.clone();
    let to_settings = entity.clone();
    let to_update = entity.clone();
    let toggle = entity;

    let update_control: Option<AnyElement> = if update_ready {
        let label = update_info
            .as_ref()
            .map(|info| format!("Update to v{}", info.version()))
            .unwrap_or_else(|| "Update available".to_string());
        let button = Button::new("sidebar-update")
            .ghost()
            .compact()
            .accessibility_label("Update RunDrive")
            .tooltip("Update available")
            .on_click(move |_, _, cx| {
                to_update.update(cx, |this, cx| this.show_screen(Screen::Settings, cx));
            });
        let button = if collapsed {
            button.icon(IconName::ArrowUp)
        } else {
            button
                .w_full()
                .justify_start()
                .child(Icon::new(IconName::ArrowUp).small())
                .child(div().min_w_0().truncate().child(label))
        };
        Some(button.into_any_element())
    } else if update_busy && !collapsed {
        Some(
            Label::new("Updating RunDrive…")
                .text_xs()
                .text_color(muted)
                .into_any_element(),
        )
    } else {
        None
    };

    // The Sidebar already pads its header/footer (px_3 expanded, px_2 collapsed),
    // so the content below must not add its own padding: the collapsed width is
    // 48px and text is hidden there to avoid overflow.
    let header: AnyElement = if collapsed {
        v_flex()
            .w_full()
            .items_center()
            .gap_1()
            .child(Icon::new(IconName::HardDrive).small().text_color(muted))
            .child(sidebar_toggle_button(toggle.clone(), true))
            .into_any_element()
    } else {
        h_flex()
            .w_full()
            .items_center()
            .gap_2()
            .child(Icon::new(IconName::HardDrive).small().text_color(muted))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(Label::new("RunDrive").text_lg())
                    .child(
                        Label::new("works with Microsoft OneDrive")
                            .text_xs()
                            .text_color(muted),
                    ),
            )
            .child(sidebar_toggle_button(toggle.clone(), false))
            .into_any_element()
    };

    let footer: AnyElement = if collapsed {
        v_flex()
            .w_full()
            .items_center()
            .pt_2()
            .border_t_1()
            .border_color(border)
            .children(update_control)
            .child(account_button(to_settings, None))
            .into_any_element()
    } else {
        v_flex()
            .gap_2()
            .pt_2()
            .border_t_1()
            .border_color(border)
            .children(update_control)
            .child(account_button(to_settings, Some(account)))
            .child(Label::new(quota).text_xs().text_color(muted))
            .into_any_element()
    };

    Sidebar::new("rundrive-sidebar")
        .collapsible(SidebarCollapsible::Icon)
        .collapsed(collapsed)
        .header(header)
        .child(
            SidebarMenu::new()
                .child(
                    SidebarMenuItem::new("My files")
                        .id("nav-files")
                        .icon(IconName::FolderClosed)
                        .active(screen == Screen::Files)
                        .on_click(move |_, window, cx| {
                            to_files.update(cx, |this, cx| {
                                if this.state().screen() == Screen::Files {
                                    this.navigate_root(window, cx);
                                } else {
                                    this.show_screen(Screen::Files, cx);
                                }
                            });
                        }),
                )
                .child(
                    SidebarMenuItem::new(if active_transfers > 0 {
                        format!("Transfers ({active_transfers})")
                    } else {
                        "Transfers".to_string()
                    })
                    .id("nav-transfers")
                    .icon(IconName::ArrowDown)
                    .active(screen == Screen::Transfers)
                    .on_click(move |_, _, cx| {
                        to_transfers.update(cx, |this, cx| this.show_screen(Screen::Transfers, cx));
                    }),
                ),
        )
        .footer(footer)
        .into_any_element()
}

/// Account chip (expanded) or avatar (collapsed): opens Settings.
///
/// A GPUI Kit `Button` keeps keyboard activation and gives the icon-only rail an
/// accessible name; the expanded variant shows the account name and truncates it.
fn account_button(entity: Entity<RunDriveApp>, account: Option<String>) -> Button {
    let button = Button::new("sidebar-account")
        .ghost()
        .accessibility_label("Settings")
        .tooltip("Settings")
        .on_click(move |_, _, cx| {
            entity.update(cx, |this, cx| this.show_screen(Screen::Settings, cx));
        });
    match account {
        Some(name) => button
            .compact()
            .w_full()
            .justify_start()
            .child(Icon::new(IconName::CircleUser).small())
            .child(div().min_w_0().truncate().child(name)),
        None => button.compact().icon(IconName::CircleUser),
    }
}

/// Panel toggle: icon-only, so it carries an explicit accessible name.
fn sidebar_toggle_button(entity: Entity<RunDriveApp>, collapsed: bool) -> SidebarToggleButton {
    SidebarToggleButton::new()
        .collapsed(collapsed)
        .accessibility_label(if collapsed {
            "Expand sidebar"
        } else {
            "Collapse sidebar"
        })
        .on_click(move |_, _, cx| {
            entity.update(cx, |this, cx| this.toggle_sidebar(cx));
        })
}

fn render_toolbar(app: &mut RunDriveApp, cx: &mut Context<RunDriveApp>) -> AnyElement {
    let border = cx.theme().border;
    let can_go_up = app.state().browser().can_go_up();
    let loading = app.state().browser().is_loading();
    let selected_file = app
        .state()
        .browser()
        .selected_item()
        .map(|item| !item.is_folder())
        .unwrap_or(false);
    let signed_in = app.state().is_signed_in();

    let breadcrumb = render_breadcrumb(app, cx);
    let search = app.search_input().cloned();

    let mut bar = Toolbar::new("files-toolbar").content(
        h_flex()
            .gap_1()
            .items_center()
            .child(
                Button::new("go-up")
                    .ghost()
                    .icon(IconName::ArrowUp)
                    .tooltip("Up one folder")
                    .disabled(!can_go_up)
                    .on_click(cx.listener(|this, _, window, cx| this.navigate_up(window, cx))),
            )
            .child(
                Button::new("refresh")
                    .ghost()
                    .icon(IconName::RefreshCw)
                    .tooltip("Refresh")
                    .loading(loading)
                    .disabled(!signed_in)
                    .on_click(cx.listener(|this, _, _window, cx| this.refresh(cx))),
            )
            .child(div().w(px(8.)))
            .child(
                Button::new("download")
                    .secondary()
                    .icon(IconName::ArrowDown)
                    .label("Download")
                    .disabled(!selected_file)
                    .on_click(
                        cx.listener(|this, _, window, cx| this.download_selected(window, cx)),
                    ),
            )
            .child(
                Button::new("upload")
                    .secondary()
                    .icon(IconName::ArrowUp)
                    .label("Upload")
                    .disabled(!signed_in)
                    .on_click(cx.listener(|this, _, window, cx| this.prompt_upload(window, cx))),
            )
            .child(
                Button::new("new-folder")
                    .secondary()
                    .icon(IconName::FolderOpen)
                    .label("New folder")
                    .disabled(!signed_in)
                    .on_click(
                        cx.listener(|this, _, window, cx| this.open_new_folder_dialog(window, cx)),
                    ),
            ),
    );

    bar = bar.content(
        h_flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_2()
            .px_2()
            .child(breadcrumb),
    );

    if let Some(search) = search {
        bar = bar.content(div().w(px(220.)).child(Input::new(&search).small()));
    }

    v_flex()
        .w_full()
        .border_b_1()
        .border_color(border)
        .child(bar)
        .into_any_element()
}

fn render_breadcrumb(app: &mut RunDriveApp, cx: &mut Context<RunDriveApp>) -> AnyElement {
    use gpui_kit::component::breadcrumb::{Breadcrumb, BreadcrumbItem};

    let muted = cx.theme().muted_foreground;
    let crumbs = app.state().browser().breadcrumbs();
    let entity = cx.entity();

    let last = crumbs.len().saturating_sub(1);
    let mut crumb = Breadcrumb::new();
    for (index, segment) in crumbs.iter().enumerate() {
        let item = if index == last {
            BreadcrumbItem::new(segment.name.clone()).disabled(true)
        } else {
            let entity = entity.clone();
            BreadcrumbItem::new(segment.name.clone()).on_click(move |_, window, cx| {
                entity.update(cx, |this, cx| this.navigate_to(index, window, cx));
            })
        };
        crumb = crumb.child(item);
    }

    h_flex()
        .gap_1()
        .items_center()
        .text_color(muted)
        .child(Icon::new(IconName::FolderOpen).small())
        .child(crumb)
        .into_any_element()
}

fn render_status_bar(app: &mut RunDriveApp, cx: &mut Context<RunDriveApp>) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let account = app
        .state()
        .account()
        .map(|account| account.display_name().to_string())
        .unwrap_or_default();
    let quota = app.state().quota_text().unwrap_or_default();
    let queue = app.state().queue();
    let queue_text = queue.summary_text();
    let error = queue.last_error().map(str::to_string);

    let mut bar = StatusBar::new()
        .left(
            h_flex()
                .gap_2()
                .items_center()
                .child(Icon::new(IconName::CircleUser).small())
                .child(Label::new(account)),
        )
        .right(Label::new(queue_text));

    if !quota.is_empty() {
        bar = bar.right(
            h_flex()
                .gap_1()
                .items_center()
                .child(Icon::new(IconName::HardDrive).small())
                .child(Label::new(quota)),
        );
    }
    if let Some(error) = error {
        let entity = cx.entity();
        bar = bar.right(
            h_flex()
                .gap_1()
                .items_center()
                .child(Label::new(error).text_color(muted))
                .child(
                    Button::new("dismiss-queue-error")
                        .ghost()
                        .icon(IconName::Close)
                        .tooltip("Dismiss")
                        .accessibility_label("Dismiss transfer error")
                        .on_click(move |_, _, cx| {
                            entity.update(cx, |this, cx| this.dismiss_queue_error(cx));
                        }),
                ),
        );
    }

    bar.into_any_element()
}
