# GPUI Kit 0.13.0 integration notes (Wayland)

Verified against the vendored crate sources and the GPUI Kit docs during the initial spike. This is the implementation reference for the `ui` crate.

## Manifest

```toml
[dependencies]
gpui-kit = { version = "0.13.0", default-features = false, features = [
    "gpui-pre", "component", "assets",
] }

[dev-dependencies]
gpui-kit = { version = "0.13.0", default-features = false, features = [
    "gpui-pre", "component", "assets", "test-support",
] }
```

- `gpui-kit` default features include `x11`; disabling defaults removes it.
- The official Wayland snippet on the website omits `"gpui-pre"`; that leaves the engine disabled. Keep the three features above.
- `gpui-pre` is the package name of the `gpui` dependency (`package = "gpui-pre"`, `version = "=0.3.16"`).
- Do not add the official `gpui` 0.3.0 crate separately.

## Bootstrap

```rust
use gpui_kit::component::{
    ActiveTheme as _,
    button::{Button, ButtonVariants as _},
    label::Label,
};
use gpui_kit::*;

struct RunDriveApp;

impl Render for RunDriveApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .p_6()
            .gap_3()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(Label::new("RunDrive"))
            .child(Button::new("open").primary().label("Open"))
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.set_app_identity("io.github.bookshiyi.rundrive", "RunDrive");
            cx.set_quit_mode(QuitMode::Explicit); // tray app: outlive the window

            let bounds = Bounds::centered(None, size(px(1100.), px(720.)), cx);
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("RunDrive".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                cx,
                |_window, cx| cx.new(|_cx| RunDriveApp),
            )
            .detach_and_log_err(cx);
        });
}
```

Important:

- `gpui_kit::init(cx)` once, before opening windows. It registers theme, dialog, sheet, notification, table, popover, tooltip and keyboard state.
- `gpui_kit::open_window` already wraps the view in `Root`. Do not wrap it again.
- `.with_assets(gpui_kit::assets::Assets)` is required for component icons.
- `QuitMode::Explicit` is required for a tray app; otherwise closing the last window exits.
- `open_window` returns a `Task`; use `.detach_and_log_err(cx)`, not `.expect()`.

## Existing UI components

| Need | Component |
|---|---|
| Sidebar/nav | `Sidebar`, `SidebarGroup`, `SidebarMenu`, `SidebarMenuItem`, `SidebarHeader/Footer` |
| Breadcrumb | `Breadcrumb`, `BreadcrumbItem` |
| File table | `TableState<D>` + `TableDelegate` + `DataTable` (virtualised) |
| Simple list | `ListState<D>` + `ListDelegate` + `List` |
| Folder tree | `TreeState` + `tree(state, render_item)` |
| Toolbar | `Toolbar`, `ToolbarGroup` |
| Search/input | `InputState` + `Input` |
| Dialog | `window.open_dialog`, `Dialog`, `AlertDialog` |
| Sheet/panel | `window.open_sheet(at)`, `Sheet` |
| Toast | `window.push_notification(Notification::…)` |
| Progress | `Progress`, `ProgressCircle`, `Spinner`, `Button::loading(bool)` |
| Status | `StatusBar`, `Empty`, `Skeleton`, `Kbd` |

Notes:

- `Sidebar::new(id)` requires an id in 0.13; `Sidebar::width(...)` does not exist (use style/sidebar width helpers).
- `Breadcrumb::child(impl Into<BreadcrumbItem>)`; last item is auto-styled.
- `TableDelegate` required methods: `columns_count`, `rows_count`, `column`, `render_td`; implement `cell_label` for accessibility.
- `TableEvent` includes `SelectRow`, `DoubleClickedRow`, `RightClickedRow`, `ColumnWidthsChanged`, etc.
- After changing table data call `table.refresh(cx)` / `cx.notify()`.

Still custom work: file-type icon mapping, human-readable size/date formatting, rename validation, drag-and-drop upload hints, batch download glue, mapping Graph `@odata.nextLink` to table paging.

## Async and event bridge

```rust
// UI side, once:
cx.spawn(async move |this, cx| {
    while let Some(event) = rx.recv().await {
        if this.update(cx, |this, cx| {
            this.apply(event);
            cx.notify();
        }).is_err() {
            break;
        }
    }
});
```

- `cx.spawn` runs on the GPUI foreground thread and can update entities.
- `cx.background_spawn` requires `Send + 'static`; use for CPU/disk work.
- The Tokio runtime lives in `infrastructure` on its own thread(s). Send results over a channel and drain them in a GPUI task.
- `tokio::sync` channels do not need a Tokio reactor; `tokio::time`/IO must stay inside `rt.spawn`.
- Keep `Subscription`s in a struct field; dropping them unsubscribes.

## File dialogs and notifications

These are GPUI APIs re-exported through `gpui_kit::*`:

```rust
let rx = cx.prompt_for_paths(PathPromptOptions {
    files: true,
    directories: false,
    multiple: true,
    prompt: Some("Upload to OneDrive".into()),
});
cx.spawn(async move |this, cx| {
    if let Ok(Ok(Some(paths))) = rx.await {
        this.update(cx, |this, cx| this.enqueue_uploads(paths, cx)).ok();
    }
});
```

- `prompt_for_paths`, `prompt_for_new_path`; Linux uses the XDG portal via `ashpd`.
- `show_system_notification(SystemNotification { tag, title, body, actions })`.
- Prefer `window.push_notification(Notification::…, cx)` inside the window; it activates the originating window on click.
- `gpui_kit::init(cx)` installs the global notification response handler; do not install another.
- Linux notifications need a session notification daemon; tag replacement/retraction is not implemented.

## Tray (`ksni`) and window show/quit

GPUI 0.3.16 has no map/unmap or hide API. The safe pattern:

1. `QuitMode::Explicit`.
2. Store `Option<AnyWindowHandle>` in a global; clear it in `cx.on_window_closed`.
3. Tray thread (`ksni`) → channel → one `cx.spawn` pump on the foreground.
4. Show: if handle exists, `window.activate_window(); window.refresh();`; otherwise `open_window` again.
5. Close/hide: let the user close the window (`remove_window`), app stays alive.
6. Quit: `cx.quit()`; in `on_app_quit`, stop the Tokio runtime and `ksni` handle.

Wayland caveat: `activate_window()` uses an activation token; without a recent seat serial the compositor may mark the window as demanding attention instead of focusing it. `ksni` exposes `current_xdg_activation_token()`, but `gpui-pre` 0.3.16 has no API to inject it at runtime. Treat tray “Show” as best-effort; do not rely on forced focus.

## Wayland verification

Do not use `cargo tree -e features | grep x11` as the only check. `gpui-pre` itself has a feature named `x11` that gates only screen-capture config, so it can appear even when the X11 backend is absent.

Use:

```bash
cargo tree -e features -p gpui-pre-linux -f "{p} {f}"
cargo tree -e features -p gpui-pre-platform -f "{p} {f}"
echo "$XDG_SESSION_TYPE"   # wayland
```

Expected: `wayland` present, no `x11rb` / `libxkbcommon-x11` link requirement.

## Testing support

`gpui-kit` with `test-support` provides:

- `#[gpui_kit::test]`
- `TestAppContext`
- `TestWindowExt`
- `ElementSnapshot`

Startup smoke shape:

```rust
#[gpui_kit::test]
fn app_starts_and_renders(cx: &mut gpui_kit::TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_app_identity("test.rundrive", "RunDrive");
    });
    let (view, cx) = cx.add_window_view(|window, cx| RunDriveApp::new(window, cx));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    // Assert view-model state, not pixels.
    let _ = view;
}
```

Use notification assertions via `cx.shown_system_notifications()` / `simulate_system_notification_response(..)`.

## Gotchas

1. Rust ≥ 1.100.
2. Never add official `gpui` 0.3.0; duplicate `App`/`Window`/`Entity` types.
3. Do not double-wrap in `Root`; `open_window` handles it.
4. Overlay hosts need `gpui_kit::init(cx)` and windows opened through `gpui_kit::open_window`.
5. Create child entities (`InputState`, etc.) before opening a dialog/sheet; dialog builders may re-run.
6. The table is virtualised; render only visible cells and refresh after data changes.
7. Wayland: no map/unmap, no guaranteed programmatic raise; `minimize_window` has no inverse.
8. Debug GPUI builds are slow; add the `[profile.dev.package]` opt-level overrides from the installation guide.
9. Icons require assets; without `.with_assets(...)` they render blank.
