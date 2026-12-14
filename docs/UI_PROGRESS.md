# RunDrive MVP — UI progress

Status: Phase 4–7 UI implemented and user-accepted (remote browser, transfers,
settings, tray, collapsible sidebar). Automated checks pass; the user confirmed the
live sign-in, browse, transfer, restart, and sign-out flows.
Last updated: 2026-12-14
Owner: UI subagent. The core agent's log stays in `docs/PROGRESS.md`.

## What is implemented

### Phase 4 — remote browser

- `crates/ui` is now split into a pure reducer (`state.rs`), the GPUI root
  (`app.rs`), reusable pieces (`components/`), and one module per screen
  (`views/{onboarding,shell,files,transfers,settings}.rs`).
- Onboarding: app identity, sign-in, an inline error panel, and an explicit Quit
  button (the window can be reopened from the tray). A missing sign-in
  configuration shows a generic sentence (“Microsoft sign-in is not configured on
  this computer. See the RunDrive documentation.”); the GUI never names or
  explains configuration keys.
- Main shell: `Sidebar` (account control, My files, Transfers with an active
  count), `Toolbar` (Up, Refresh, Download, Upload, New folder, search input),
  `Breadcrumb`, `DataTable` (Name / Size / Modified, folder and file icons), and
  `StatusBar` (account, quota, queue summary).
- The sidebar menu has exactly two rows (My files, Transfers). Settings is reached
  by clicking the bottom account chip (expanded: avatar + account name, quota text
  below; collapsed: avatar icon with a “Settings” tooltip and accessible name).
  The control is a GPUI Kit `Button`, so keyboard activation works. The sidebar
  footer no longer has a Quit button — Quit stays in the tray menu and on
  onboarding — and signing out stays on the Settings screen.
- The sidebar collapses to an icon-only 48px rail with
  `SidebarCollapsible::Icon` + `Sidebar::collapsed(bool)` and a
  `SidebarToggleButton` whose accessible label switches between “Collapse sidebar”
  and “Expand sidebar”. Collapsed hides the title/tagline and the account/quota
  text, keeps the app icon, the two icon-only nav rows (the GPUI Kit menu supplies
  tooltips/aria labels), and the icon-only account/Settings control. There is no
  sidebar Quit button. The preference lives in `UiState::sidebar_collapsed` and is
  not persisted.
- Browser states: loading spinner, empty folder, no-search-match, error card with
  a Retry button, inline retry banner when a refresh/append fails but rows exist,
  and a “could not open your drive” state with its own retry.
- Pagination: the page token is kept in `BrowserState`; a visible “Load more”
  button appends the next page. `TableDelegate::has_more`/`load_more` are not used
  because the virtualised table can call the delegate while the app entity is being
  rendered; a visible button is the documented alternative.
- Double-click a folder to open it, double-click a file to start a download,
  single click selects (Download is enabled only for files).
- Search filters the current folder case-insensitively, trims whitespace, and
  shows “N of M shown”.

### Phase 5 — download / upload / new folder

- Download: `prompt_for_new_path` starting in the user's Downloads directory with
  the file name pre-filled; the chosen path becomes a `LocalPath`; the request is
  queued through `AppServices::enqueue_download`.
- Upload: `prompt_for_paths` (files, multiple); each path is validated with
  `ItemName`/`LocalPath` and queued through `enqueue_upload` into the current
  folder, or the drive root (`Drive::root_item_id()`) when the browser is at the
  root. Invalid names are reported in one notification instead of being silently
  dropped.
- New folder: a `Dialog` with a focused `InputState`; `ItemName::new` validation,
  then `create_folder` followed by `refresh_folder`. The search filter is cleared
  so the new folder is visible.
- The folder list refreshes when an upload completes, so new files appear without
  a manual Refresh.

### Phase 6 — transfer panel

- Transfers screen lists `AppServices::transfers()`: direction icon, name, state,
  `Progress` bar, percent, direction label, error text, Cancel (active rows) and
  Retry (failed/cancelled rows).
- Queue controls: Pause/Resume (`set_paused`), Clear finished (`clear_finished`),
  and a status line that distinguishes manual pause (`Paused`) from a rate-limit
  pause (`Rate limited until HH:MM:SS`) and shows the active count.
- `TransferQueueChanged` and `TransferUpdated` re-read the authoritative snapshot
  (`transfers()` + `queue_status()`) instead of trusting event payload ordering.

### Phase 7 — settings + tray

- Settings: account name + quota + sign out, theme (System / Light / Dark, applied
  immediately), and an About panel (version, publisher, MIT, “works with Microsoft
  OneDrive”, no-affiliation notice). Theme save errors and the “Settings saved.”
  note render under the Theme card so nothing is lost with the removed card. The
  screen is opened from the sidebar account chip.
- **The GUI shows no sign-in configuration at all.** How Microsoft sign-in is
  configured lives entirely outside the app; Settings has no client-id card, input,
  validation, or save path, and onboarding has no setup guide or config panel. An
  unconfigured build reports only “Microsoft sign-in is not configured on this
  computer. See the RunDrive documentation.” (`crates/app`'s stand-in auth returns
  that generic sentence, deliberately without any key names).
- Theme persists in `config.toml` (`theme = "system" | "light" | "dark"`) and is
  applied before the window opens. It is stored through the application
  `SettingsStore` + `AppSettings` port (`theme` is the only field) and the
  `TomlSettingsStore` implementation, which edits the file as a format-preserving
  TOML document so a hand-configured `client_id`, `tenant`, comments, and unknown
  keys survive a theme save byte-for-byte.
- Tray: `ksni` (pure Rust, StatusNotifierItem, no GTK) in the `app` crate. Menu:
  “Show RunDrive” and “Quit”. Callbacks only push `TrayAction` into an unbounded
  channel; a GPUI task maps them through the pure `map_tray_action` and either
  activates the stored window, reopens one, or calls `cx.quit()`.
  `QuitMode::Explicit` is used only when the tray actually started; otherwise the
  app falls back to `QuitMode::LastWindowClosed` so a failed tray cannot leave an
  unreachable process behind.

## Exact backend wiring

Everything goes through `AppServices` (never Graph/keyring/filesystem from the UI)
and is executed on the injected `TaskSpawner`. Results come back as `UiAction`s
through an unbounded channel that a GPUI task drains with
`AsyncApp::update_window` (so notifications can be pushed with a real `Window`).

| UI action | Call |
|---|---|
| startup / retry | `restore_session()`, `load_drive()` |
| sign in / sign out | `sign_in()`, `sign_out()` |
| open folder, navigate, retry | `list_folder(ListChildrenRequest { drive_id, folder_id, page })` |
| refresh / after upload | `refresh_folder(drive_id, folder_id)` |
| Load more | `list_folder` with the stored `PageToken` |
| download | `enqueue_download(DownloadRequest { …, transfer_id, cancel })` |
| upload | `enqueue_upload(UploadRequest { drive_id, parent_id, name, source, transfer_id, cancel })` |
| new folder | `create_folder(drive_id, parent_id, name)` then `refresh_folder` |
| queue panel | `transfers()`, `queue_status()`, `cancel_transfer`, `retry_transfer`, `clear_finished`, `set_paused`/`is_paused` |
| settings | `SettingsStore::load()` / `save()` (application port, composed in `app`) |

Events: the composition root forwards the infrastructure event channel into a
`tokio::sync::broadcast`, so a window that is closed and reopened from the tray
subscribes again instead of losing the queue updates.

### State model

`UiState` (pure, no GPUI) owns:

- `SessionStatus` (Checking / SignedOut / SigningIn / SignedIn / Error) — unchanged;
- `Screen` (Files / Transfers / Settings);
- `BrowserState`: navigation stack + breadcrumbs, items, next page token,
  `FolderStatus`, selection, search, appended-page error;
- `QueueState`: `Vec<TransferSnapshot>`, `QueueStatus`, last queue error, derived
  `active_count`, `has_finished`, `status_text`;
- `SettingsState`: theme, last saved theme, dirty flag, save error, note. Saving is
  theme-only; `can_save()` is just `dirty`.
- `UiState::sidebar_collapsed` (default `false`) with `UiAction::ToggleSidebar`.

`BrowserAction`, `QueueAction`, `SettingsAction`, and `UiAction` are the only way
state changes. `action_for_event` maps `AppEvent` to `UiAction`
(`TransferQueueChanged` has no payload; the view re-reads the snapshot).

### Transfer id generation (fixed)

The UI initially worked around a collision: `AppServices::transfer_ids()` built a
new `TransferIdFactory` per call, so two requests made in the same millisecond
could produce the same id. This is fixed in the application layer:

- `AppServices` owns one shared sequence;
- the UI uses `AppServices::next_transfer_id("download" | "upload")`;
- `TransferIdFactory` clones share an `Arc<AtomicU64>` counter;
- a test covers same-millisecond uniqueness.

## TDD log (red → green → refactor)

The reducer tests were written first and failed to compile
(`unresolved imports BrowserState/QueueState/…`), then the reducers were
implemented until green. One test-authoring bug was fixed rather than weakening the
code: the `TransferState::Queued` fixture accidentally started the transfer.

Red → green for the follow-up product changes:

- **Removing GUI client-id editing.** The settings tests were rewritten first
  (`SettingsAction::Loaded { theme }` only) and failed to compile because the
  variant still carried `client_id`; the client-id validation tests were deleted.
  The infrastructure tests were rewritten to assert that saving a theme preserves
  a hand-configured `client_id`, `tenant`, a custom key, and a comment — the old
  `toml::Table` round-trip dropped comments, so `TomlSettingsStore` now edits a
  `toml_edit::DocumentMut`.
- **Collapsible sidebar.** Four reducer tests were written first and failed with
  “no method `sidebar_collapsed`/variant `ToggleSidebar`”, then the state and the
  view were implemented until green. The GPUI smoke test additionally measures the
  laid-out `sidebar-item` rows: two rows wider than 100px when expanded, two rows
  between 0 and 48px when collapsed, with the account control present in both
  modes.
- **Removing all remaining client-id UI text and the sidebar sign-out item.** The
  new tests were written first and failed on the guide button, the settings copy,
  the row counts, and the `nav-sign-out` path. They scan every visible string of
  the drawn screen (`gpui_base::test_support::texts`) for
  `client id`/`client_id`/`RUNDRIVE_CLIENT_ID`/`~/.config/rundrive`, check the
  `client-id-guide` button is gone, and check `settings-sign-out` still exists.
- **Sidebar navigation cleanup.** The tests were written first and failed on the
  three-row menu, the `nav-settings` path, the painted “Quit”, and the missing
  `sidebar-account` control. `the_sidebar_menu_has_only_files_and_transfers`
  asserts exactly two `sidebar-item` rows, `nav-files`/`nav-transfers` registered,
  `nav-settings`/`nav-sign-out` absent, no `quit` control, and no painted “Quit”
  or “Settings” line. `the_account_control_opens_settings_expanded_and_collapsed`
  asserts the control exists in both modes with an accessible name containing
  “Settings”, that it fits the 48px rail when collapsed, and that clicking it
  switches to the Settings screen.

Later, a real defect was found while wiring the UI: reusing
`services.transfer_ids()` per file produced colliding ids (see above).

Test counts (all in this change):

- `crates/ui/tests/browser_ui_state.rs` — 39 reducer tests: breadcrumbs,
  navigate into/up/to-index, navigation clearing items/selection/pagination, load
  success/empty/error, append page success/failure, refresh keeping rows and
  clearing errors, retryable errors, selection and reconcile-on-reload, search
  filter/no-match, sidebar default/toggle/preserve-navigation/preference-across-sign-out,
  queue progress upsert/duplicate completion/cancel-retry/clear
  finished/pause/rate-limit/error, screen switching, sign-out reset, drive seeding,
  theme load/dirty/revert/save/failure, a successful save clearing a previous
  error, theme labels, event reduction, `QueueStatus` conversion. Client-id
  validation tests were removed with the GUI editor.
- `crates/ui` unit tests (28): 10 onboarding/session reducers,
  `components::format` (5: byte units, folder size dash, dates, direction labels),
  `tray` (2: Show/Quit mapping), GPUI frame tests (11):
  `onboarding_window_renders_without_a_backend`,
  `signed_in_shell_renders_the_file_table` (table rows have real height),
  `the_shell_renders_expanded_and_collapsed` (48px rail, account control usable),
  `transfers_and_settings_screens_render` (three transfer rows + settings),
  `onboarding_never_mentions_the_client_id`,
  `onboarding_explains_a_missing_sign_in_configuration_generically`,
  `settings_screen_never_mentions_the_client_id_and_keeps_sign_out`,
  `settings_shows_a_theme_save_error`, `settings_shows_a_theme_save_note`,
  `the_sidebar_menu_has_only_files_and_transfers`,
  `the_account_control_opens_settings_expanded_and_collapsed`.
- `crates/infrastructure/tests/settings.rs` — 7: defaults for a missing file,
  theme round-trip, theme save preserving `client_id`/`tenant`/custom key/comment,
  loading ignoring keys the store no longer owns, clearing the theme, invalid TOML
  error, no temporary file left behind.
- `crates/app` — 4 (3 existing + `the_tray_action_mapping_reaches_the_ui_commands`);
  `unconfigured_auth_reports_a_generic_error_without_configuration_details` now
  asserts the GUI-facing sentence names no configuration keys.

## Verification (exact commands, current tree)

```bash
cargo fmt --all
cargo fmt --all -- --check                 # exit 0
cargo check --workspace                    # Finished
cargo clippy --workspace --all-targets -- -D warnings   # Finished, no warnings
cargo test --workspace                     # 195 passed, 0 failed, 1 ignored
cargo build -p rundrive                    # Finished
```

Test breakdown after this change: app 4, application 44 (3 unit + 18 queue + 23
use cases), domain 19, infrastructure 62 (61 passed + 1 ignored), ui 67
(28 unit + 39 reducer), plus doc tests with no items. Total: 195 passed,
0 failed, 1 ignored. This navigation slice contributes the two sidebar tests and
the updated row-count assertions.

Wayland:

```bash
echo "$XDG_SESSION_TYPE"                                    # wayland
cargo tree -e features -p gpui-pre-linux -f "{p} {f}"
# gpui-pre-linux … ashpd,calloop-wayland-source,wayland,wayland-backend,
# wayland-client,wayland-cursor,wayland-protocols,xkbcommon   (no x11rb)
cargo tree -i x11rb                                         # not in the graph
ldd target/debug/rundrive | grep -i x11                     # empty
timeout 15 ./target/debug/rundrive                          # exit 124
```

Runtime log of the smoke run: `RunDrive tray started`, Intel Vulkan adapter
selected, Wayland window created, no panic. At the time of that isolated smoke
run no client id was configured; the user later configured a public client id in
`config.toml`, signed in successfully, and confirmed the remote file listing.
The GPUI Kit placeholder-font warning is unchanged and harmless.

## Known gaps / decisions

- **Live sign-in and file listing are confirmed.** Download, small upload,
  >10 MiB upload session, create folder, restart/session restore, sign-out, and
  sign-out-during-transfer still need the manual pass in
  `docs/VERIFICATION.md`. The UI paths are otherwise exercised with fakes and
  headless frames.
- **Pagination is button-driven.** `TableDelegate::has_more`/`load_more` stay
  unused on purpose: the virtualised table can call the delegate during the app
  entity's own render, where `Entity::update` would be a re-entrant borrow.
- **Search is client-side** over the loaded pages, as scoped for the MVP; it does
  not query Graph.
- **Transfers is a screen, not a sheet.** The sidebar entry is the panel; a
  bottom sheet can be added later without touching the reducer.
- **No drag-and-drop upload, no rename/delete, no batch download** — out of MVP.
- **Tray icon is the freedesktop `folder` icon name**, not a custom RunDrive
  asset; a bundled icon would need an `icon_pixmap` (ARGB32) or an installed theme
  icon. Wayland activation remains best-effort (no forced focus), as documented.
- **Tray tooltip is static.** The tray handle must outlive the app, so it is moved
  into the tray pump task; pushing live queue text into the tooltip would need a
  channel from the UI to that task.
- **`cx.on_window_closed` subscription is deliberately leaked** (`mem::forget`) so
  it outlives the startup closure; it must clear the stored `AnyWindowHandle` for
  the rest of the process lifetime.
- **Sign-in configuration is entirely outside the GUI.** The window shows no
  client-id card, path, environment variable, or precedence text; a missing
  configuration is reported with one generic sentence. `config.toml` changes still
  need a restart because `OAuthClient` is built before the UI starts, and
  `RUNDRIVE_CLIENT_ID` still overrides the file — that is documented in
  `docs/microsoft-app-registration.md`, not in the app.
- **Settings and sign-out moved one click deeper.** The sidebar menu has two items
  (My files, Transfers); Settings opens from the account chip, and that screen owns
  Sign out. Quit is only in the tray menu and on onboarding, so without a
  StatusNotifier host the window close (`QuitMode::LastWindowClosed` fallback) is
  the remaining exit path.
- **Settings are app-wide and survive sign-out** (theme only now), while the
  browser and queue reset.
- **Sidebar collapsed state is not persisted** (MVP decision): it resets to
  expanded on every launch and survives sign-out within a session. Collapsing is
  instant because no sidebar width is set explicitly, so GPUI Kit uses its static
  48px icon rail instead of the animated wrapper.
- **Narrow text is hidden, not truncated, when collapsed.** The Sidebar owns the
  padding (px_3 expanded, px_2 collapsed), so the header/footer content adds none;
  collapsed shows an app icon plus the panel-left toggle and never renders the
  title, tagline, account name, or quota.
- **Sign-out cancels queued/running transfers** through
  `AppServices::sign_out()`; late auth failures after cancellation are converted
  to `Cancelled`, not `Failed`. `cancel_all_transfers()` is also available.
- **Theme is applied on click but persisted only on Save.** Reasonable, but worth
  revisiting if users expect instant persistence.
- No git commit was made.

## Files changed

New:

- `crates/ui/src/app.rs` — GPUI root entity, prompts, queue commands, settings IO
  via the port, action plumbing (replaces `crates/ui/src/view.rs`)
- `crates/ui/src/theme.rs`, `crates/ui/src/tray.rs`
- `crates/ui/src/components/{mod,files_table,format,state_views}.rs`
- `crates/ui/src/views/{mod,onboarding,shell,files,transfers,settings}.rs`
- `crates/ui/tests/browser_ui_state.rs`
- `crates/application/src/settings.rs`
- `crates/infrastructure/src/settings.rs`, `crates/infrastructure/tests/settings.rs`
- `crates/app/src/tray.rs`
- `docs/UI_PROGRESS.md` (this file)

Modified:

- `crates/ui/src/lib.rs` — module layout and re-exports
- `crates/ui/src/state.rs` — browser/queue/settings/screen reducers, `action_for_event`
  (existing session tests kept); settings are theme-only and `UiState` owns
  `sidebar_collapsed` + `UiAction::ToggleSidebar`
- `crates/ui/src/views/shell.rs` — collapsible sidebar header/footer, two-item menu
  (My files, Transfers), account chip/avatar button that opens Settings, Quit
  removed from the footer
- `crates/ui/src/views/settings.rs` — the client-id card is gone entirely (no
  input, path, env var, validation, or save path); save errors/notes moved under
  the Theme card
- `crates/ui/src/views/onboarding.rs` — the setup guide dialog, guide button, and
  missing-client-id panel are removed
- `crates/ui/src/app.rs` — removed the client-id input/subscription/`client_id_changed`,
  added `toggle_sidebar`, plus the frame tests that scan painted text and sidebar
  paths
- `crates/app/src/main.rs` — unconfigured sign-in error is the generic
  “Microsoft sign-in is not configured on this computer. See the RunDrive
  documentation.” sentence (no configuration keys), with its test updated
- `crates/ui/Cargo.toml` — `chrono`
- `crates/application/src/lib.rs` — `settings` module + `AppSettings`/`SettingsStore`
- `crates/infrastructure/src/lib.rs` — `settings` module
- `crates/app/src/main.rs` — event bus, settings store, theme at startup, tray,
  window handle tracking, 1120×760 window; `UiEnvironment::client_id_from_env`
  removed
- `crates/app/Cargo.toml` — `directories`, `ksni`
- `Cargo.toml` — workspace `ksni` and `toml_edit` dependencies
- `crates/infrastructure/Cargo.toml` — `toml_edit`
- Deleted: `crates/ui/src/view.rs`

## Next steps

MVP is accepted. Optional post-MVP polish: transfer sheet with per-row ETA,
drag-and-drop upload, a custom tray icon, and packaging/desktop integration.
