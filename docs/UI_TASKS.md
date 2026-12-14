# RunDrive MVP — UI implementation tasks

Reference: `docs/gpui-kit-integration.md`, `docs/PLAN.md`, `GOAL.md`.

## Global setup

- `ui` crate depends on `application`, `domain`, and `gpui-kit` (Wayland-only features).
- Bootstrap in `crates/app/src/main.rs`:
  - `gpui_kit::application().with_assets(gpui_kit::assets::Assets).run(|cx| { ... })`
  - `gpui_kit::init(cx)` once
  - `cx.set_app_identity("io.github.bookshiyi.rundrive", "RunDrive")`
  - `cx.set_quit_mode(QuitMode::Explicit)`
  - `gpui_kit::open_window(...)` (already wraps `Root`)
- Theme: `Theme::sync_system_appearance(None, cx)`; use `cx.theme()` tokens.
- No X11 feature; no autostart.
- Use GPUI Kit components; do not hand-roll buttons/inputs/dialogs/tables.

## Screen 1: Onboarding

State:

```text
CheckingSession
SigningIn
Ready
Failed(message)
```

UI:

- App name + one-line description.
- “Sign in with Microsoft” primary button.
- Status label / spinner while the browser flow runs.
- Error panel with Retry and “Open app registration guide” (opens docs URL or shows a dialog).
- If sign-in is not configured, show a generic setup message instead of a broken sign-in; do not mention client ids in the GUI.
- On success: load drive, switch to Main.

TDD:

- View-model transitions: checking → signing in → ready/failed.
- Retry resets the error state.
- Missing sign-in configuration produces a setup state, not a panic, and no client-id text.

## Screen 2: Main shell

Layout:

```text
Sidebar | Toolbar (back/up, breadcrumb, refresh, upload, new folder, search)
        | File table / list
        | Status bar (account, quota, transfers)
```

Components:

- `Sidebar`, `SidebarHeader`, `SidebarMenu`, `SidebarMenuItem`.
- `Toolbar`, `Button`, `Input`.
- `Breadcrumb`, `BreadcrumbItem`.
- `DataTable` with `TableState<FilesDelegate>`.
- `StatusBar`.

States:

```text
Loading
Loaded(items, next_page)
Empty
Error(message)
```

Behaviors:

- Double-click folder → navigate into it.
- Double-click file → download (or open action).
- Single select → enable download/delete actions.
- Breadcrumb click → navigate to ancestor.
- Back/up → parent folder.
- Refresh → reload current folder.
- “Load more” / automatic paging when `@odata.nextLink` exists.
- Search filters the current folder client-side for MVP.
- Upload button → file picker, enqueue uploads into current folder.
- New folder button → dialog with `InputState`, create folder.
- Status bar shows account display name, quota used/total, active transfers.

TDD:

- View-model: navigation stack, breadcrumb derivation, pagination append, selection, search filter.
- Table delegate: row/column counts, labels, double-click event mapping.
- Error state clears on successful refresh.

## Screen 3: Transfers

Use a sheet or bottom panel.

Rows:

- name, direction (↑/↓), progress, state, cancel/retry.
- completed items can be cleared.

Behaviors:

- Cancel sends a command; state becomes Cancelling/Cancelled.
- Retry requeues failed transfers.
- Progress updates come from application events; no direct HTTP in UI.
- Use `Progress`/`Spinner` and `Button::loading`.

TDD:

- View-model reduces progress events, cancellation, failure, retry.
- Duplicate completion events are idempotent.

## Screen 4: Settings

- Account: display name, sign out.
- Client ID override (text input + save); explain restart may be required.
- Theme: system/light/dark.
- About: RunDrive version, publisher bookshiyi, MIT, “works with Microsoft OneDrive”, no affiliation notice.

TDD:

- Theme save/dirty state; the GUI does not display or edit the client id.
- Sign-out clears account state and returns to onboarding.

## Tray (`ksni`)

- Icon + menu: “Show RunDrive”, “Quit”.
- `QuitMode::Explicit`.
- Store `Option<AnyWindowHandle>`; clear on `on_window_closed`.
- Show: activate existing window; if none, open a new one.
- Quit: `cx.quit()`; stop Tokio runtime and tray handle in `on_app_quit`.
- Wayland: activate may only mark the window as demanding attention; do not promise forced focus.

TDD:

- Tray action mapping is a pure function: Show/Quit → UI command.
- No GPUI pixel tests.

## UI acceptance criteria

- App opens under Wayland with no X11 backend.
- Onboarding → signed-in shell works with a personal account.
- Browse root and nested folders; pagination works.
- Download a file to a chosen path; progress and cancel work.
- Upload one/multiple files to the current folder; large upload uses session.
- Tray show/quit works.
- Errors produce a toast/dialog and a retry path.
- `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test` pass.
