# RunDrive CPUI UI parity checklist (Phase 0B)

> Historical Phase 0B snapshot: the GPUI paths and `crates/app/src/tray.rs`
> named below were removed by the CPUI migration. See `docs/PROGRESS.md` and
> `docs/cpui-integration.md` for the current implementation.

Status: historical Phase 0B reference (migration merged in PR #10). Sources inspected: `crates/ui/src/{lib.rs,theme.rs}`,
`crates/ui/src/app/*.rs`, `crates/ui/src/views/*.rs`, `crates/ui/src/components/*.rs`,
`crates/ui/src/state/*.rs`, `crates/ui/tests/browser_ui_state.rs`,
`crates/app/src/{main.rs,tray.rs}`. No application source was changed.

Legend for assertion plans: "role/name" = CPUI accessibility role plus accessible
name; "state" = enabled/disabled/checked/selected/expanded state or bound `UiState`;
"text" = visible text presence/absence after an explicit render.

## 1. App lifecycle

| ID | Current behavior (source) | CPUI requirement | CPUI assertion plan / risk |
|---|---|---|---|
| L1 Startup composition | `crates/app/src/main.rs`: discovers `AppPaths`, initializes logging, ensures dirs, starts `BackendRuntime`, builds `AppServices` with `TomlSettingsStore` and `GitHubUpdater`, creates an `AppEvent` broadcast fan-out channel, loads persisted settings (theme + update channel), builds `UiEnvironment`, spawns ksni tray, opens app and main window. | Keep all service wiring in `app`; call a small `rundrive_ui` launch entry point. CPUI `App` owns `UiState` + optional `Backend`. Do not start Tokio inside CPUI; existing `TaskSpawner` remains. | Startup headless test constructs `RunDriveApp` with `backend: None`; no backend required for render. Watch `oo7` zbus/accesskit runtime compatibility (migration plan). |
| L2 Window title/size | `open_main_window`: centered 1120×760 window titled `"RunDrive"`; app identity `io.github.bookshiyi.rundrive`, `"RunDrive"` (tests use `io.github.bookshiyi.rundrive.test`). | CPUI `Options`/`Window` configured with title `RunDrive`, initial logical size 1120×760 centered; app id preserved where API allows. | Assert window title == "RunDrive" and initial size if harness exposes it; otherwise record in manual smoke checklist. Risk: CPUI may not expose centered bounds directly. |
| L3 Startup order | `RunDriveApp::start`: store window handle → `pump_events` → `restore` → `start_update_check(false)` (auto update check delayed 3s, silent failures). `new` seeds settings `Loaded` from environment and `Update::ChannelChanged`. | Same sequence on first render/launch: subscribe event pump, restore session, schedule delayed auto update check. Seed settings before first frame so theme/update channel are correct. | Assert `UiState.settings().theme()/update_channel()` initialized from environment; manual/headless test for auto check failure remaining `Idle`. |
| L4 Session restore | `restore` applies `RestoreStarted`, calls `services.restore_session()`, then `load_drive()`; emits `RestoreFinished(Some/None)`, `DriveLoaded`/`DriveLoadFailed`, `RestoreFailed`. While `Checking`, onboarding shows "Checking your saved session…" and no sign-in button. | Preserve exactly. Async results forwarded via mpsc + `cpui::Waker`; never hold state locks across await. | State assertions on `SessionStatus::{Checking,SignedOut,SignedIn,Error}`; CPUI headless test renders status text. Risk: lost wakeups/actions if `Waker` not called from background thread. |
| L5 Event pump | `pump_events` consumes `AppEvent` broadcast receiver: `TransferUpdated` → `UiAction::TransferUpdated`; `TransferQueueChanged` → `QueueRefreshRequested`; on `Lagged`, drops buffered events and requests `QueueRefreshRequested`; on `Closed`, stops. Foreground applies actions through `apply_ui_action`. | Keep broadcast fan-out in `app` (reopened window subscribes again). Forward action channel to CPUI foreground and wake UI each batch; stop cleanly when window closes/process quits. | Pure state test `action_for_event` covered indirectly; CPUI test can inject actions through the foreground channel/state. Risk: waker coalescing; draining queue each `ui`/`update`. |
| L6 Post-action side effects | `apply_ui_action`: `QueueRefreshRequested` refreshes queue; `DriveLoaded` for current session/account triggers first folder load; `RestoreFinished(Some)`/`SignInFinished` refresh queue; finished upload (event or snapshot transition) refreshes current folder; `UpdateAction::Installed` schedules restart after 800ms; successful settings save with changed channel applies `Update::ChannelChanged` + manual check; browser/session actions resync table; `cx.notify()`. | Preserve all side effects in immediate-mode action handler. Replace table push sync (`sync_table`) with deriving rows from `state.browser().visible_items()` per frame. | Assert state transitions and that a finished upload triggers refresh request; assert update channel save triggers new check. Risk: duplicate side effects if action processed during render; process actions once before drawing. |
| L7 Quit from window | With tray available, GPUI sets `QuitMode::Explicit`, so closing the last window keeps process/tray alive; tray Show reopens or activates/focuses window. Without tray (`tray::spawn_tray()` error) `QuitMode::LastWindowClosed`: closing window quits. Onboarding always has explicit Quit button (`cx.quit()`). | `cpui-desktop::Tray` lifecycle: Show menu/activation focuses existing or opens new main window; Quit exits app; no-tray fallback closes/quit with window. Explicit onboarding Quit exits and cleans up. | Manual/headless: tray action Show when window closed opens shell/onboarding; Quit exits. CPUI smoke: clicking "Quit" calls app exit. Risk: CPUI tray/window ownership may differ; may need `run_in_background` wrapper; `EventLoopProxy`/`Waker` for reopen. |
| L8 Close-window behavior | `cx.on_window_closed` clears stored window handle (`Rc<RefCell<Option<AnyWindowHandle>>>`), so next tray Show opens a fresh window with fresh `RunDriveApp` and re-subscribes events; old window dropped. | Clear stored window handle on close; tray Show opens a new window with freshly constructed `RunDriveApp` and event receiver; state rehydrates from services (queue refresh, session restore, update check). | Test/manual: close window with tray -> process stays; tray Show -> new window appears with session/transfers rehydrated; close without tray -> exits. Risk: CPUI close semantics and reopening on Wayland/X11. |
| L9 Sign-out | Settings "Sign out" calls `services.sign_out()`, emits `SignedOut` or `SignedOutWithError`; reducer resets session/drive/browser/queue/screen, bumps session generation, keeps settings + sidebar preference. Errors shown on onboarding (`SignedOutWithError`) and retryable. | Same; UI returns to onboarding after sign-out. Sign-out button `settings-sign-out`. | State assertions + onboarding renders cleanup error text and "Sign in with Microsoft". |
| L10 Update check at startup | `start_update_check(false)` only if updater present; failures silent for automatic checks; manual checks show "Updates are only available in packaged builds." / disabled dev message; 3-second delay for automatic check; generation guards stale results; channel mismatch ignored. | Preserve delayed auto check, silent auto failures, manual failure messages, generation/channel guards. | Headless test `manual_update_check_without_an_updater_reports_failure` asserts `CheckFailed` containing "packaged builds" when no updater. State tests cover auto/manual silence. |
| L11 Install + restart | `install_update`: blocks if any active transfer (authoritative `services.transfers()`), sets `InstallStarted`, streams `UpdateAction::Progress`, on `Installed` schedules restart after 800ms via `services.restart_for_update()`; failure sets `InstallFailed` and keeps install retryable. | Preserve, but replace GPUI `cx.background_executor().timer(800ms)` with runtime/tokio timer or CPUI timer; ensure app exits cleanly/execs new binary. | State tests cover install lifecycle; headless test asserts active transfers block install and failure keeps release visible. Risk: process replacement under CPUI event loop; tray drop/cleanup before exec. |
| L12 Theme apply | `theme::apply(choice, window, cx)` maps System→sync system appearance, Light/Dark→`ThemeMode`. Called before window opens (`None`) and on theme button click (`Some(window)`). | Map `ThemeChoice` to `cpui::Appearance::{System,Light,Dark}` and apply at startup + runtime via CPUI API. Keep `ThemeChoice` pure in `state`. | Assert `theme::appearance(choice)` mapping unit-testable; manual check theme switch. Risk: runtime appearance set API and whether system mode follows desktop changes. |

## 2. Onboarding

| ID | Current behavior (`views/onboarding.rs`) | CPUI requirement | Assertion plan / risk |
|---|---|---|---|
| O1 Identity/labels | Centered: title `RunDrive`; subtitle `A Linux client that works with Microsoft OneDrive.`; card with `status_text()`; footer `Personal Microsoft accounts only · MIT · publisher bookshiyi`. | Preserve all labels/copy. | Text assertions for each; role `heading`/text for title. |
| O2 Status texts | `UiState::status_text`: Checking "Checking your saved session…"; SignedOut "Sign in to browse and transfer files in your OneDrive."; SigningIn "Waiting for Microsoft sign-in in your browser…"; Error "Sign-in could not be completed."; SignedOutWithError "Signed out locally, but saved credentials could not be fully removed." | Preserve. | Assert per state via pure state tests already present + render assertion for signing-in/error. |
| O3 Sign-in button | Rendered only when `state.can_sign_in()` (SignedOut/Error/SignedOutWithError). Primary label `"Sign in with Microsoft"`; while busy label `"Signing in…"`, spinner/loading, disabled when `busy || !connected`; action `sign_in()`. | CPUI button with same accessible name dynamic; disabled/loading state. | Role button name "Sign in with Microsoft"; assert absent while Checking/SigningIn; disabled when no backend (headless) and busy. Risk: CPUI loading/disabled state mapping. |
| O4 Busy indicator | When `is_busy()`: spinner + muted text `"This can take a moment."`. | Preserve spinner/text. | Text assertion "This can take a moment." in Checking/SigningIn. |
| O5 Error display | When `status().error()` Some: bordered danger box with error text. Missing sign-in config produces generic `"Microsoft sign-in is not configured on this computer. See the RunDrive documentation."`. | Preserve exact generic message and danger styling semantics/role. | Assert error text visible; `onboarding_explains_a_missing_sign_in_configuration_generically`. |
| O6 Quit button | Ghost button label `"Quit"`, always present, calls quit. | CPUI quit action must exit event loop/app. | Role button name "Quit"; click invokes app exit (harness/manual). |
| O7 Client-id secrecy | No `client-id-guide` button/element; rendered text must never contain (case-insensitive) `client id`, `client_id`, `rundrive_client_id`, `~/.config/rundrive`. | Keep all onboarding/settings copy and help out of UI; never render client id/config path. | `onboarding_never_mentions_the_client_id`, `settings_screen_never_mentions_the_client_id_and_keeps_sign_out`; scan visible text/accessibility names. |

## 3. Shell / sidebar

| ID | Current behavior (`views/shell.rs`) | CPUI requirement | Assertion plan / risk |
|---|---|---|---|
| S1 Layout | Horizontal row: sidebar + main column (`border_l`); main = toolbar, optional message banner, content (`flex_1`), status bar. Background/foreground from theme. | Preserve layout intent; allow CPUI widgets. | State/render smoke; no pixel assertions. |
| S2 Sidebar expanded/collapsed | `Sidebar` collapsible icon mode, starts expanded (`sidebar_collapsed=false`), not persisted across restart, preserved across sign-out. Expanded header: drive icon, `RunDrive` + `works with Microsoft OneDrive`, toggle button. Collapsed header: drive icon + toggle button only. | Sidebar width ~48px icon rail when collapsed; labels hidden; rows stay mounted and clickable. CPUI must expose width measurement if assertion kept, else assert via layout/state + accessible names. | `the_shell_renders_expanded_and_collapsed`, `the_sidebar_menu_has_only_files_and_transfers`, `the_account_control_opens_settings_expanded_and_collapsed`; pure tests 21–24. Risk: sidebar width assertions (expanded row >100px, collapsed 0<w<=48px) need CPUI bounds/measurement API. |
| S3 Nav items | Only `My files` (`nav-files`, folder icon, active on Files; clicking when already on Files calls `navigate_root`) and `Transfers` (`nav-transfers`, arrow icon, label `Transfers` or `Transfers (N)` where N = active count, active on Transfers, clicking calls `show_screen(Transfers)` which refreshes queue). No `nav-settings`, no `nav-sign-out`, no `quit` in sidebar. | Preserve exact two items, labels/count, active state, click behavior; Settings only via account control. | Assert roles `My files`, `Transfers` / `Transfers (N)`; assert no Settings/Quit nav/button; state screen changes; `navigate_root` when clicking My files on Files. Risk: accessible names for nav item IDs vs labels. |
| S4 Sidebar toggle | `SidebarToggleButton` accessibility label `"Collapse sidebar"` expanded / `"Expand sidebar"` collapsed; click applies `ToggleSidebar`. | CPUI icon button with same accessible names; toggles `UiState.sidebar_collapsed`. | Assert button name; click toggles state and renders both directions. |
| S5 Footer account control | Expanded: update control (if any), account chip with icon + display name truncated, quota text `"{remaining} free of {total}"` (or `Quota unavailable`). Collapsed: update control, avatar-only button; button always `accessibility_label("Settings")`, tooltip "Settings"; click `show_screen(Settings)`; collapsed width <=48px. | Same accessible name `"Settings"` expanded and collapsed; account display name visible expanded; quota visible expanded. | Test asserts label contains "Settings" both modes, collapsed width <=48, click → Settings preserving collapsed, screen transitions. Risk: accessibility name of custom icon button. |
| S6 Update indicators | Sidebar: if `update().can_install()`, button `sidebar-update` accessibility `"Update RunDrive"` tooltip "Update available"; expanded text `Update to v{version}` (or "Update available") + arrow-up icon; collapsed icon-only; click opens Settings. If installing and expanded: muted `"Updating RunDrive…"`. Else none. | Preserve ready/updating indicators and click to Settings. | Assert button name/state and text in expanded; click → Settings. |
| S7 Message banner | If `state.message()` Some: banner beneath toolbar with message text and dismiss button `dismiss-message`, accessibility `"Dismiss message"`, tooltip "Dismiss"; click `DismissMessage`. | Preserve banner, text, dismiss. | Test asserts banner/text present, click removes banner and `state.message().is_none()`. |
| S8 Toolbar actions | `go-up` ghost icon (disabled if !can_go_up, tooltip "Up one folder"); `refresh` ghost icon (tooltip "Refresh", loading indicator while folder loading, disabled if !signed_in); spacing; `download` secondary labeled "Download" (disabled unless selected item is a file); `upload` secondary "Upload" (disabled if !signed_in); `new-folder` secondary "New folder" (disabled if !signed_in). Then flex spacer with breadcrumb; search input width 220 small with placeholder `"Search this folder"` (only if search input exists; production yes). | Preserve labels/tooltips/disabled logic. CPUI toolbar buttons with accessible names. | Assert button names/enabled states for selection, folder, signed in/out. Risk: icon-only buttons need explicit accessible labels in CPUI. |
| S9 Breadcrumb | Trailing `Breadcrumb` items from `browser().breadcrumbs()`, starts `My files`; last segment disabled; earlier segments clickable → `navigate_to(index)` (truncates stack, clears items/selection/search, loads folder). Folder icon prefix. | Preserve clickable ancestors and non-clickable current. | Assert breadcrumb names; click ancestor changes browser stack/current folder. Risk: CPUI breadcrumb/button role naming. |
| S10 Search input | GPUI `InputState` placeholder `"Search this folder"`, `clean_on_escape`; `InputEvent::Change` → `search_changed(value)` → `BrowserAction::SearchChanged`, resync table. On navigation and after create folder, input value cleared explicitly via `set_value("", ...)`. | CPUI text input state bound to `browser().search()` (or a small UI field) with change callback updating state, placeholder preserved, Escape clears; reset on navigation/create-folder. | Test type/clear updates state; navigation clears field. Risk: CPUI text input event API, programmatic clear/reset, focus. |
| S11 Status bar | Left: account icon + account display name. Right: queue summary text (`summary_text()`), quota (if non-empty) with drive icon, and if queue error Some: muted error text + `dismiss-queue-error` icon button accessibility `"Dismiss transfer error"` tooltip "Dismiss" → `dismiss_queue_error`. | Preserve text/items/dismiss. | Test `the_queue_error_is_dismissible_from_the_status_bar`: assert button present, click clears `queue.last_error()`. |
| S12 Screen routing | `Screen::Files` → files view, `Transfers` → transfers view, `Settings` → settings view; signed-in shell vs onboarding selected by `state.is_signed_in()`. | Preserve. | Assert switching screens keeps browser state (pure test 36). |

## 4. Files screen

| ID | Current behavior (`views/files.rs`, `app/browser.rs`, `state/browser.rs`) | CPUI requirement | Assertion plan / risk |
|---|---|---|---|
| F1 Loading state | If `is_loading()` and no items: centered spinner + `"Loading this folder…"`. If items exist, table stays mounted while refreshing (no blink). | Preserve; use CPUI spinner/text block. | Render assertion loading text; refresh keeps rows. |
| F2 Root error state | No items, `has_drive=false`, no error: error block title `"Something went wrong"` + message `"RunDrive could not open your OneDrive folder yet."` + primary `"Try again"` (`retry-drive`) → `retry_load()` (reloads drive). | Preserve title/message/button. | Assert text and button; click triggers reload drive (backend test or state-level). |
| F3 Load error state | No items, error Some: error block `"Something went wrong"` + error message + primary `"Try again"` (`retry-load`) → `retry_load()` (loads folder if no items). | Preserve. | Assert text/retry action. |
| F4 Empty folder | Drive loaded, no items, no error: empty block icon FolderOpen, title `"This folder is empty"`, description `"Use Upload to add files, or New folder to organise this folder."`. | Preserve. | Assert text. |
| F5 Rows present refresh error | Items exist and browser `error()` Some: inline danger retry banner with message + ghost `"Retry"` button id `retry-banner` → `retry_load()` (refresh). | Preserve banner above table; rows remain visible. | Assert message + Retry; click refreshes. |
| F6 Append error | Items exist, no browser error, `append_error()` Some (next page failed): same banner id `retry-more-banner` → `retry_load_more()` (repeats failed page, keeps appended rows). | Preserve distinct retry-more behavior. | Assert banner and that retry calls load_more; state tests keep existing items. |
| F7 No matches | Items exist, no errors, `has_no_matches()`: empty block icon Search, title `"No matches"`, description `"No item in this folder matches your search."`; table/footer hidden while no_matches. Underlying `items()` unchanged; `visible_items()` empty. | Preserve; hide/omit table host and footer when no matches. | Assert text; assert table rows not rendered / count 0 while search no match, restoring search brings rows back. |
| F8 Table host | Container `files-table-host` bordered rounded; `DataTable` stripe true bordered false, fed by `FilesTableDelegate` snapshot (items + loading flag) refreshed on browser changes. | CPUI table using rows directly from state (`visible_items()`), columns Name/Size/Modified, striped appearance. Preserve selection + double-click. | Row-count assertions from table widget accessibility/rows or rendered cells; risk: CPUI table row discovery API. |
| F9 Footer/count | Under table: text `"{visible} of {total} shown"` when searching; `"1 item"` if total==1 else `"{total} items"`; spacer; secondary `"Load more"` button id `load-more`, label `"Loading…"` + loading state while `loading_more`, disabled when `!has_more || loading_more`; click `load_more`. | Preserve count and button states. | Assert count text for 0/1/N/search; button disabled when no next page, loading text while in-flight; click appends page. |
| F10 Navigation/actions | `go-up` disabled at root; `navigate_up`; breadcrumb navigate; row double-click: folder → `navigate_into(id,name)` (pushes breadcrumb, loads), file → save dialog download; row select → `BrowserAction::Select(Some(id))` mapped from visible row index; clear selection → `Select(None)`; `Download` only enabled for selected non-folder and prompts save; after navigation selection cleared, search input cleared, table resynced, folder loaded. | Preserve index→visible item→id mapping (filtered search index must map to visible row). | Tests: selection on filtered row selects correct id; double-click folder changes `current_folder_id`/breadcrumbs; double-click file invokes save dialog flow. Risk: CPUI table event row indices vs visible filtered rows. |
| F11 Refresh retention | Refresh uses `RefreshStarted` keeping rows, table loading flag; stale generations ignored. Finished upload triggers refresh. | Preserve. | Pure tests 10, 12–16; smoke refresh keeps rows visible. |
| F12 Search count | `visible_items` case-insensitive substring on item name; count line shows visible of total; no match state. | Preserve. | Pure tests 19–20 and render count assertion. |

## 5. Transfers screen

| ID | Current behavior (`views/transfers.rs`, `state/queue.rs`) | CPUI requirement | Assertion plan / risk |
|---|---|---|---|
| T1 Header | Row: `Transfers` heading, muted small `status_text()` (e.g. `Idle`, `Paused`, `{n} transferring`, `Queued`, `Rate limited until HH:MM:SS`), spacer, `queue-toggle` secondary button with play/pause icon, label `pause_button_label()` (`Pause`/`Resume`/`Rate limited`), disabled when `!can_toggle_pause()`; `queue-clear` ghost button icon Delete label `"Clear finished"`, disabled when `!has_finished()`; if `last_error()` Some: danger small error label appended to header. | Preserve labels, state-dependent disable, icons semantically. | Test `the_transfer_pause_control_disables_itself_while_rate_limited`: rate limited disabled + label contains "Rate limited"; manual paused enabled + label contains "Resume". |
| T2 Controls | `toggle_pause` ignores clicks when `!can_toggle_pause`; writes `next_manual_pause()` to services + `PauseChanged`; `clear_finished` calls services + `FinishedCleared`. | Preserve; do not clear rate-limit state on manual toggle. | Pure tests 30–35. |
| T3 Empty state | When no transfers: centered arrow-down icon, `"No transfers yet"`, small `"Downloads and uploads you start appear here."`. | Preserve. | Assert text. |
| T4 Transfer row | Card list: icon by direction (upload arrow-up/download arrow-down), file name, state label (`Transfer::state().to_string()`), colored success for Done, danger for Failed/Cancelled, muted otherwise; progress bar `transfer-progress-{id}` value `progress_percent()/100` small; footer direction glyph+label from `direction_label` (`↑ Upload`/`↓ Download`) + ` · {percent}%`; actions right-aligned: cancel icon button `cancel-transfer-{index}` tooltip `"Cancel"` when not terminal and not Failed; retry secondary button `retry-transfer-{index}` label `"Retry"` when Failed or Cancelled; error text danger if `transfer.error()` Some. | Preserve row fields/actions and percent. CPUI progress widget accessible value optional. | Assert row names, state/percent text, progress value/percent, cancel/retry presence per state, error text. Risk: CPUI progress accessibility exposure and row enumeration. |
| T5 Scrolling | Transfer list in `overflow_y_scrollbar` id `transfer-list`, content `p-3 gap-2`. | CPUI scroll container. | Assert all rows reachable (harness scroll if needed); no pixel check. |

## 6. Settings

| ID | Current behavior (`views/settings.rs`) | CPUI requirement | Assertion plan / risk |
|---|---|---|---|
| ST1 Layout | Scroll view id `settings-scroll`, gap/padding; cards: Account, Theme, Updates, About; final right-aligned `settings-save` primary `"Save settings"` disabled when `!is_dirty()`. | Preserve card order/content, scrolling, Save button state. | Assert labels/cards, save disabled/enabled on dirty. |
| ST2 Account card | Heading `"Account"`, user icon + display name (or `"Not signed in"`), quota text (may be empty), danger button `settings-sign-out` `"Sign out"` → `sign_out()`. | Preserve. | Test asserts `settings-sign-out` exists; never mentions client id/config path. |
| ST3 Theme card | Heading `"Theme"`, hint `"System follows your desktop appearance."`, three compact buttons `theme-system`, `theme-light`, `theme-dark`, labels `System`/`Light`/`Dark`; active is primary, inactive secondary; click `set_theme(choice)` (state `ThemeChanged`, applies appearance, notify). Below: save error label id `settings-save-error` danger; OR note label id `settings-save-note` success. | Preserve button names/labels/active styling semantics, error/note placement. | Test `settings_shows_a_theme_save_error` asserts "disk full"; `settings_shows_a_theme_save_note` asserts "Settings saved."; `theme-dark` present; assert active selection if CPUI exposes selected/pressed state. |
| ST4 Update channel | Heading `"Updates"`, `"Update channel"`, compact buttons `update-channel-stable`/`update-channel-nightly` labels Stable/Nightly, disabled when `!can_check()` (update busy), active primary; click `set_update_channel(choice)` → state `UpdateChannelChanged`; explanatory text `"Stable follows official releases; Nightly follows daily builds from the main branch and may be unstable. Switching channels installs the latest build of the target channel; its version may be lower."` | Preserve. | Test asserts both channel controls exist; assert disabled while checking/downloading; active state. |
| ST5 Update status/progress | Status line derived from `update().status()`: Idle: `"RunDrive {version} is installed. Update channel: {saved}. Updates are checked at startup."`; Checking `"Checking for updates…"`; Available: switching channel (`available_channel != build_channel`) → `"{Channel} version {v} is available. Switching channels will install it."` else `"Version {v} is available."` fallback `"An update is available."`; UpToDate `"You are up to date on the {saved} channel."`; Downloading total>0 `"Downloading {bytes} of {total}…"`, unknown total `"Downloading {downloaded}…"`; Installed `"Update installed. Restarting RunDrive…"`; CheckFailed `"Could not check for updates: {error}"`; InstallFailed `"Could not install the update: {error}"`; failure text danger, else muted. Downloading shows progress bar id `update-progress`: determinate `percent` if total Some (note: code passes percent 0..100 to `.value`, verify CPUI expects 0..1), indeterminate loading if total None. | Preserve strings and failure danger styling; CPUI progress normalized properly. | Test `the_settings_screen_renders_an_available_update` asserts Available + `can_install`; add render text assertions for each status if harness allows. Risk: CPUI progress range API. |
| ST6 Release info/actions | If `update_info` Some: optional `"Published {date}"`; optional button `update-notes` compact `"View release notes"` opens URL via system browser (no token/secret URL logging); buttons row: `update-check` secondary `"Check for updates"` disabled `!can_check()` → manual check; if `can_install()`: `update-install` primary label `"Switch and update"` when switching channel else `"Download and update"` → `install_update`. | Preserve labels and URL opening; CPUI `open_url`/xdg-open equivalent. | Assert button names/states and click invokes actions; manual smoke release notes opens browser. Risk: URL opener dependency. |
| ST7 About card | Text `"RunDrive {version}"`, `"A Linux client that works with Microsoft OneDrive."`, `"Publisher: bookshiyi · License: MIT"`, `"Not affiliated with, endorsed by, or sponsored by Microsoft."` | Preserve exact copy. | Text assertions. |
| ST8 Save settings | `save_settings`: if update channel changed and update busy → `SaveFailed("An update is in progress; wait for it to finish before changing the update channel.")`; else `SaveRequested`, spawn blocking `services.save_settings({theme, update_channel preference})`; success emits `SaveSucceeded{theme, update_channel}` (shows note/dirty recalculated) → if saved channel differs previous, applies `Update::ChannelChanged` + manual check; failure `SaveFailed(message)`. | Preserve. Replace `spawn_blocking` bridging with existing `TaskSpawner`/channel+waker. | Pure tests 40–51; smoke error/note tests. |

## 7. Dialogs and notifications

| ID | Current behavior | CPUI requirement | Assertion plan / risk |
|---|---|---|---|
| D1 Save download dialog | `download_selected` for selected file (or double-click file) → `prompt_download`: GPUI `prompt_for_new_path(download_dir, Some(file_name))`; result `Ok(Some(path))` → enqueue download; `Ok(None)` cancel no-op; `Err` → `report_failure("The save dialog failed: {error}")`; dialog channel closed logs warn. `enqueue_download`: validates `LocalPath`/`ItemName` (errors -> message banner), checks authoritative `services.has_active_download(destination)` → warning notification title `"Already downloading"` text `"A download to this file is already queued or running. Wait for it to finish or choose another destination."`; otherwise enqueues and shows success toast title `"Download queued"` text `"Downloading {name}."`. | CPUI `FileDialog` save single path starting at `environment.download_dir`, suggested file name; preserve cancel/error/distribution. Duplicate check preserved. | Headless test with backend None skips dialog; manual/GUI test with injected dialog result: cancel no queue; error shows message banner; duplicate raises warning; success toast + queue entry. Risk: CPUI file dialog cancellation/error result shape and async result delivery/focus loss. |
| D2 Upload picker | `prompt_upload`: requires connected + `upload_parent_id`; GPUI `prompt_for_paths(PathPromptOptions{files:true,directories:false,multiple:true,prompt:"Upload to OneDrive"})`; `Ok(Some(paths))` non-empty → `enqueue_uploads`; `Ok(_)` no-op; `Err` → `report_failure("The file picker failed: {error}")`. `enqueue_uploads`: `plan_uploads` validates each filename via `upload_item_name` (ItemName::new + validate_for_upload) and LocalPath; invalid collected; enqueue valid via `services.enqueue_upload`; logs warns for invalid; notifications: all invalid `(0,count)` warning title `"Nothing uploaded"` `"{count} file(s) were skipped: the name is not valid in OneDrive."`; all valid success title `"Upload"` `"{queued} upload(s) queued."`; mixed warning title `"Upload"` `"{queued} upload(s) queued, {count} skipped (invalid name)."`; `(0,0)` none. | CPUI `FileDialog` open multi-select files only, directories false, title/prompt "Upload to OneDrive"; preserve result handling and toasts. | Pure tests `an_invalid_upload_name_is_reported_as_skipped_not_enqueued`, `folder_names_use_the_stricter_upload_rules`. GUI flow test: queued counts and warning. Risk: CPUI multi-file dialog API/cancel distinction. |
| D3 New folder dialog | `open_new_folder_dialog`: requires signed in and upload parent; GPUI modal dialog title `"New folder"`, body `"Create a folder in the current folder."`, text input placeholder `"Folder name"`, `clean_on_escape`, `submit_on_enter(true)`, initial focus set to input on first frame; footer `new-folder-cancel` ghost `"Cancel"` (closes dialog), `new-folder-create` primary `"Create"` (reads input value, closes dialog, calls `create_folder(value)`). Enter submits (via input submit config), Escape cleans/closes semantics via GPUI dialog. `create_folder`: validates `upload_item_name`; invalid → `report_failure("Invalid folder name: {error}")`; clears search input; `RefreshStarted`; spawns `services.create_folder(parent_id,name)` then `refresh_folder(Some(parent_id))`; create error → `LoadFailed("Could not create {name}: {error}")`; refresh error → `LoadFailed(error)`. | CPUI dialog with equivalent title/body/input/footer, initial input focus on open, Enter submits, Escape cancels/closes, Cancel closes without creating, Create validates and closes then creates/refreshes. | Headless/GUI test: open dialog shows title/input; initial focus is input; Escape closes no create; Cancel closes; invalid name shows banner; valid create triggers refresh. Risk: CPUI dialog focus-on-open, Escape/submit semantics, text input read value on submit; modal event routing. |
| D4 Notifications/toasts | GPUI `window.push_notification(Notification::success/warning(...).title(...), cx)`; success/warning toast titles and bodies as listed in D1/D2. No toast for validation errors in `create_folder` (goes to session message banner). | CPUI toast equivalent; preserve severity/title/body and dismiss behavior if exposed. | Headless test can assert notification model/state or toast accessibility name; manual check visible toast auto-dismiss/close. Risk: CPUI toast API lifetimes/queueing and test observability. |

## 8. Helper formatting and shared state views

| ID | Current behavior (`components/format.rs`, `components/state_views.rs`) | CPUI requirement | Assertion plan |
|---|---|---|---|
| H1 `format_bytes` | `<1024` → `"{n} B"`; binary units KiB/MiB/GiB/TiB/PiB with one decimal. | Keep pure helper unchanged. | Unit tests 5 remain untouched. |
| H2 `format_modified` | Local time `%Y-%m-%d %H:%M`. | Unchanged. | Unit test. |
| H3 `format_local_time` | Local time `%H:%M:%S` for rate-limit status. | Unchanged. | Covered via queue status tests. |
| H4 `size_label` | Folder `"—"`, file `format_bytes(size)`. | Unchanged. | Unit test. |
| H5 `direction_label` | Upload `"↑ Upload"`, Download `"↓ Download"`. | Unchanged. | Unit test. |
| H6 `loading_block` | Centered small spinner + muted text. | CPUI equivalent drawing helper (spinner + label). | Smoke via files loading. |
| H7 `empty_block` | Centered icon (variant icon) + title + description in muted color. | CPUI equivalent empty widget helper. | Smoke via files empty/no-match. |
| H8 `error_block` | Centered danger icon CircleAlert + `"Something went wrong"` + muted max-width message. | CPUI equivalent error helper. | Smoke via files errors. |
| H9 FilesTableDelegate | Holds snapshot items/loading; columns: 0 `name` "Name" width 420, 1 `size` "Size" right width 110, 2 `modified` "Modified" width 170; cell rendering icons folder-closed/file-text, truncation, muted size/modified, cell_label for accessibility; empty renderer `"Nothing here yet"` / `"This folder is empty."`; loading flag. | Replace GPUI delegate with CPUI table model/rows derived from `BrowserState`; preserve columns/labels/order/formatting and accessibility cell labels. | Smoke test rows count/height/visibility; format unit tests unchanged. |

## 9. Mapping of the 16 `#[gpui_kit::test]` tests

All tests live in `crates/ui/src/app/mod.rs`; helpers: `init`, `signed_in_state`,
`draw_frame`, `rendered_text`, `assert_no_client_id_text`. Every test constructs
`RunDriveApp::with_state(...)` (backend `None`, no window handle) and renders.

| # | Exact test name | What it asserts now | Equivalent CPUI assertion plan | CPUI API dependency / risk |
|---|---|---|---|---|
| 1 | `onboarding_window_renders_without_a_backend` | Draws signed-out onboarding with no backend; reads state back: `can_sign_in()` true, `status() == SignedOut`. | Headless CPUI harness builds app with signed-out state and no backend; assert onboarding render succeeds, "Sign in with Microsoft" button present, state assertions `can_sign_in()` and `SignedOut`. | CPUI headless app construction without backend; startup/render API. |
| 2 | `the_settings_screen_renders_an_available_update` | State with Available update on Settings; draws; asserts `update.status() == Available` and `can_install()`. | CPUI harness on Settings with Available update; assert state Available + `can_install()`, render and assert "Version 9.9.9 is available." and "Download and update" button (unless switching channel). | Render/state sync; accessible button name; no GPUI state readback API needed. |
| 3 | `the_shell_renders_expanded_and_collapsed` | Expanded: `sidebar-account` found, `quit` absent, state not collapsed, exactly 2 `sidebar-item` rows each width >100px. Toggle via state_mut + notify, redraw: collapsed true, screen Files, account present, 2 rows each 0<width<=48px. Toggle back: renders, not collapsed, table row count 2. | CPUI harness: expanded shows Settings account control, no Quit in shell, My files + Transfers items present and expanded width >100px; toggle sidebar control; collapsed keeps Settings control and both nav items, width <=48px; expand again; rows still present (2). | Sidebar width measurement/bounds API, table row discovery, custom state mutation + redraw/notify, accessible names for toggle/account/nav items. Highest layout risk. |
| 4 | `onboarding_never_mentions_the_client_id` | Signed-out onboarding draw; `client-id-guide` absent; visible text contains none of `client id`, `client_id`, `rundrive_client_id`, `~/.config/rundrive` (case-insensitive). | Render onboarding in CPUI; scan visible text and accessibility names for same needles; assert no control named/identifying client id guide. | CPUI text/accessibility tree query; ensure hidden/help content not exposed in accessibility tree. |
| 5 | `onboarding_explains_a_missing_sign_in_configuration_generically` | Signed-out state with `UiAction::Failed("Microsoft sign-in is not configured on this computer. See the RunDrive documentation.")`; draw; visible text contains `"Microsoft sign-in is not configured on this computer"` and no client-id needles. | Render onboarding with same `SessionStatus::Error`; assert generic error text visible and still no client-id text; assert "Try again"-equivalent sign-in button still available. | Error text traversal in CPUI harness; accessibility/text query. |
| 6 | `settings_screen_never_mentions_the_client_id_and_keeps_sign_out` | Signed-in Settings; visible text lacks client-id needles; controls `settings-sign-out`, `theme-dark`, `update-channel-stable`, `update-channel-nightly` all exist. | CPUI Settings render: assert buttons by role/name (Sign out, Dark, Stable, Nightly) or stable accessible IDs; assert no client-id text/names. | Stable accessible names/IDs in CPUI; text/accessibility traversal over scroll container. |
| 7 | `settings_shows_a_theme_save_error` | Signed-in Settings with `SettingsAction::SaveFailed("disk full")`; draw frame; visible text contains `"disk full"` (error under theme card). | CPUI Settings with same state; assert "disk full" visible (text/alert role) and no save note simultaneously. | Text traversal for scrolled card; ensure error rendered below fold only if harness can scroll; risk scroll visibility. |
| 8 | `settings_shows_a_theme_save_note` | Signed-in Settings with `SaveSucceeded{System,Stable}`; draw; visible text contains `"Settings saved."`. | CPUI Settings with same state; assert "Settings saved." visible (status/text) and save button disabled (not dirty). | Scroll/text query; status role optional. |
| 9 | `the_session_message_banner_is_visible_and_dismissible` | Signed-in state with `UiAction::Failed("OneDrive is unreachable")`; banner button `dismiss-message` exists and visible text contains message; click `dismiss-message`; redraw; `state.message()` None and `dismiss-message` absent. | CPUI signed-in shell: assert banner text "OneDrive is unreachable" and dismiss button (accessible name "Dismiss message"); click it; assert state message None and banner removed after redraw. | CPUI click action dispatch, accessible name for icon button, redraw/state sync. |
| 10 | `the_queue_error_is_dismissible_from_the_status_bar` | Signed-in state with `QueueAction::Failed("cancel failed")`; status bar has `dismiss-queue-error`; click; redraw; `state.queue().last_error()` None. | CPUI shell status bar: assert transfer error text "cancel failed" and dismiss button accessible "Dismiss transfer error"; click; assert error cleared and button gone. | Status bar layout may wrap/hide; accessible naming for icon button; click/re-render. |
| 11 | `the_transfer_pause_control_disables_itself_while_rate_limited` | On Transfers with rate-limited status: `queue-toggle` disabled, label contains "Rate limited". Then manually paused status: not disabled, label contains "Resume". | CPUI Transfers: assert queue toggle role/button disabled and name "Rate limited" under rate limit; then assert enabled and name "Resume" under manual pause. | CPUI disabled state + dynamic accessible name; label updates after state mutation/redraw. |
| 12 | `the_sidebar_menu_has_only_files_and_transfers` | Registered paths include `nav-files`, `nav-transfers`; exclude `nav-settings`, `nav-sign-out`; exactly 2 `sidebar-item`; no `quit`; no visible line exactly "Quit" or "Settings". | CPUI shell: assert nav controls My files and Transfers present (accessible IDs/names), only 2 nav entries; assert no Settings nav item, no Quit button, and no standalone "Quit"/"Settings" text labels in sidebar (Settings only as account control accessible name/tooltip, not visible text). | Accessible tree path/ID support or role+name enumeration; avoid tooltip text counting as painted label. |
| 13 | `the_account_control_opens_settings_expanded_and_collapsed` | Expanded: `sidebar-account` label contains "Settings"; click changes screen to Settings. Set Files + collapsed; redraw: account label contains "Settings", bounds width <=48px; click changes screen to Settings and state remains collapsed. | CPUI shell: account control accessible name "Settings" both modes; click -> `Screen::Settings`; collapsed mode control width <=48px and remains collapsed after navigation. | Accessible name vs tooltip; bounds/width API for collapsed avatar; click dispatch. |
| 14 | `transfers_and_settings_screens_render` | Signed-in state, add one Download transfer `report.pdf` (100 bytes), show Transfers draw, then show Settings draw; final screen Settings. Catches render panics. | CPUI harness: render Transfers with one transfer and Settings; assert screen Settings, transfer row/name present in Transfers render and settings cards present, no panic. | CPUI render path for progress bar/list/scroll; widget construction panics. |
| 15 | `manual_update_check_without_an_updater_reports_failure` | Signed-out app no backend; call `start_update_check(true, cx)`; assert update status `CheckFailed(msg)` where msg contains "packaged builds". | CPUI app no backend: invoke manual check action; assert `CheckFailed` contains "packaged builds"; render Settings shows "Could not check for updates: …packaged builds". | Update action method must be callable from CPUI app without GPUI context; harness action invocation. |
| 16 | `signed_in_shell_renders_the_file_table` | Signed-in shell with 2 items; draw; `row-0`, `row-1` visible with height >0; table row count 2; state browser items len 2; signed in. | CPUI shell: assert two file rows discovered and visible with nonzero height; rows named Documents/report.pdf; table row count 2; state items 2, signed in. | CPUI table row discovery/visibility/bounds; accessible row/cell names; height query may not be exposed -> fall back to visible+count. |

## 10. Pure state/unit tests that must remain untouched

Do not rewrite these tests when migrating UI; they do not depend on GPUI (except
`app/mod.rs` two pure tests which should stay as plain `#[test]`). Total pure UI
tests: 84.

### 10.1 `crates/ui/src/state/mod.rs` (25, `#[test]`)
`initial_state_is_checking_and_not_actionable`,
`restore_without_account_moves_to_onboarding`,
`restore_with_account_signs_in_and_shows_the_account`,
`sign_in_transitions_through_signing_in`,
`sign_in_failure_is_visible_and_retryable`,
`drive_load_failure_keeps_the_signed_in_session`,
`drive_is_loaded_and_cleared_on_sign_out`,
`transfer_events_are_exposed_for_the_status_bar`,
`queue_changed_events_do_not_disturb_session_or_drive_state`,
`signing_out_clears_session_and_drive_state`,
`a_drive_loaded_after_sign_out_is_ignored`,
`a_stale_drive_load_failure_after_sign_out_is_ignored`,
`a_stale_same_account_drive_loaded_after_quick_re_sign_in_is_ignored`,
`a_stale_same_account_drive_failure_after_quick_re_sign_in_is_ignored`,
`a_stale_queue_snapshot_after_a_session_transition_is_ignored`,
`a_sign_out_cleanup_failure_is_visible_and_retryable`,
`a_drive_loaded_for_a_previous_account_is_ignored`,
`an_available_update_is_installed_in_place`,
`automatic_check_failures_stay_silent_but_manual_ones_show`,
`a_manual_up_to_date_check_is_reported`,
`install_failure_keeps_the_release_visible_for_a_retry`,
`changing_the_update_channel_clears_a_stale_release`,
`channel_change_during_a_check_invalidates_the_old_result`,
`a_result_from_the_wrong_channel_is_ignored`,
`active_transfers_block_an_update_but_failed_ones_do_not`.

### 10.2 `crates/ui/src/components/format.rs` (5, `#[test]`)
`bytes_below_one_kib_are_shown_verbatim`,
`larger_sizes_use_binary_units`,
`folders_have_no_size_and_files_do`,
`modified_dates_are_human_readable`,
`direction_labels_are_readable`.

### 10.3 `crates/ui/src/app/mod.rs` pure tests (2, plain `#[test]`)
`an_invalid_upload_name_is_reported_as_skipped_not_enqueued`,
`folder_names_use_the_stricter_upload_rules`.
Keep `upload_item_name` and `plan_uploads` behavior and these tests; move only if
module layout requires, with identical names/assertions.

### 10.4 `crates/ui/tests/browser_ui_state.rs` (53, `#[test]`)
`breadcrumbs_start_at_the_root`,
`navigating_into_a_folder_pushes_a_breadcrumb`,
`navigate_up_pops_one_level`,
`navigating_to_a_breadcrumb_truncates_the_stack`,
`navigation_clears_items_selection_and_pagination`,
`load_success_replaces_items_and_records_the_next_page`,
`an_empty_folder_is_loaded_with_no_items`,
`append_page_extends_items_and_updates_the_token`,
`append_failure_keeps_the_existing_items`,
`refresh_keeps_rows_visible_and_clears_the_error_state`,
`load_failure_is_visible_and_retryable`,
`a_stale_root_response_after_navigating_is_ignored`,
`a_stale_append_from_folder_a_after_navigating_to_b_is_ignored`,
`stale_failure_and_append_failure_are_ignored`,
`navigation_invalidates_the_in_flight_generation`,
`loading_a_new_drive_invalidates_any_previous_generation`,
`selection_is_stored_and_resolved_to_an_item`,
`a_reload_clears_a_selection_that_no_longer_exists`,
`search_filters_the_current_folder_case_insensitively`,
`search_without_matches_keeps_the_items_and_reports_no_matches`,
`the_sidebar_starts_expanded`,
`toggling_the_sidebar_collapses_and_expands_it`,
`collapsing_the_sidebar_preserves_navigation_and_browser_state`,
`signing_out_keeps_the_sidebar_preference`,
`queue_progress_updates_replace_the_matching_transfer`,
`queue_updates_append_unknown_transfers`,
`duplicate_completion_events_are_idempotent`,
`cancel_and_retry_are_reflected_from_snapshots`,
`clear_finished_keeps_failed_and_active_transfers`,
`pause_toggle_updates_the_queue_status_and_label`,
`a_rate_limited_queue_reports_the_reason`,
`queue_errors_are_surfaced`,
`a_queue_error_is_cleared_by_the_next_refresh_and_can_be_dismissed`,
`the_pause_control_follows_manual_pause_and_yields_to_rate_limits`,
`resuming_manually_never_clears_an_active_rate_limit`,
`screens_switch_without_losing_browser_state`,
`signing_out_resets_the_browser_queue_and_screen`,
`loading_the_drive_seeds_the_browser_root`,
`a_failed_browser_load_while_signed_in_stays_in_the_shell`,
`settings_load_adopts_the_persisted_theme`,
`changing_the_theme_marks_settings_dirty_and_savable`,
`reverting_a_theme_change_clears_the_dirty_flag`,
`a_failed_save_keeps_the_pending_theme_and_reports_the_error`,
`a_successful_save_clears_the_previous_error_and_note`,
`theme_choices_cycle_through_their_labels`,
`a_save_that_finishes_after_another_theme_change_keeps_the_newer_choice_dirty`,
`a_late_save_does_not_revert_the_choice_in_the_other_order`,
`settings_load_adopts_the_persisted_update_channel`,
`changing_the_update_channel_marks_settings_dirty_until_saved`,
`channel_preference_stays_follow_build_when_matching_the_build_channel`,
`a_failed_channel_save_keeps_the_pending_choice_dirty`,
`a_signed_out_ui_ignores_late_transfer_events_and_queue_refreshes`.

### 10.5 Other tests outside `crates/ui` that must keep passing
`crates/app/src/main.rs` tests (`services_wire_with_the_built_in_client`,
`a_broken_sync_database_does_not_brick_the_app`,
`services_require_a_valid_account_store_path`,
`the_tray_actions_are_the_two_menu_entries`), plus workspace domain/application/
infrastructure tests. `the_tray_actions_are_the_two_menu_entries` imports
`TrayAction` from `tray.rs`; if tray moves into `ui`/`cpui-desktop`, keep an
equivalent pure test or move the action enum where the test remains valid.

## 11. GPUI coupling to remove (inventory)

- `crates/ui/src/lib.rs`: module doc says GPUI Kit; no types. Keep re-exports and
  public `rundrive_ui::run(...)` entry point planned in Phase 1.
- `crates/ui/src/theme.rs`: `gpui_kit::component::{Theme, ThemeMode}`, `App`,
  `Window`, `window: Option<&mut Window>`, `cx: &mut App`; replace with
  `ThemeChoice -> cpui::Appearance` and CPUI runtime application.
- `crates/ui/src/app/mod.rs`:
  - imports `gpui_kit::component::{ActiveTheme, WindowExt, button, input, label,
    notification, table}` and `gpui_kit::{AppContext, Context, Entity, Focusable,
    IntoElement, ParentElement, PathPromptOptions, Render, Styled, Subscription,
    Window, div}`;
  - struct fields `window_handle: Option<AnyWindowHandle>`,
    `table: Entity<TableState<FilesTableDelegate>>`,
    `search_input: Option<Entity<InputState>>`,
    `_subscriptions: Vec<Subscription>`;
  - `new` creates GPUI `InputState` + subscribes `InputEvent::Change`, creates
    `TableState` entity + subscribes `TableEvent`; `with_state` test constructor;
    `render` impl `Render` returning `impl IntoElement`; `start` captures window
    handle, pumps events, restores, update checks;
  - test helpers `table_row_count(&gpui_kit::App)`, `table()`, `search_input()`,
    `draw_frame`, `rendered_text`, GPUI test setup `gpui_kit::init`,
    `set_app_identity`, `TestAppContext`, `add_window_view`, `TestWindowExt`.
  - Remove GPUI entities/subscriptions/window handles; derive table rows from
    `BrowserState::visible_items()` each frame; own plain search string or CPUI
    input state; keep `with_state`-equivalent headless constructor (`backend:
    None`) for CPUI tests.
- `crates/ui/src/app/plumbing.rs`: `cx.spawn`, `forward_actions` with
  `cx.update_window(handle, ...)`, `cx.notify()`; replace with channel +
  `cpui::Waker` + drain in `ui`/action handler.
- `crates/ui/src/app/session.rs`: `cx.spawn(async move |this, cx| ...)` +
  `cx.update_window(handle, ...)`; replace with `TaskSpawner` future delivering
  actions over channel + wake. Keep `Lagged` drop-and-refresh logic and event
  broadcast receiver.
- `crates/ui/src/app/browser.rs`: `table.clear_selection(cx)`,
  `search.set_value("", window, cx)`, `sync_table(cx)`, `Window`/`Context` params
  in navigation and `on_table_event`/`activate_item`; replace with plain state
  mutations and CPUI input state reset; table row events become CPUI table
  callbacks mapping visible row index -> `DriveItem`/id.
- `crates/ui/src/app/transfers.rs`: `cx.prompt_for_new_path`,
  `cx.prompt_for_paths(PathPromptOptions)`, `cx.spawn_in(window, ...)`,
  `window.push_notification(Notification::...)`, `window.open_dialog` with
  `InputState`/`focus_handle`/`window.close_dialog`/`Label`/`Input`/`Button`/`div`;
  replace with CPUI `FileDialog`, toast API, CPUI dialog + input. Preserve
  validation, duplicate download check, notifications, refresh-after-create.
- `crates/ui/src/app/queue.rs`: `cx.notify()` only; replace with CPUI redraw/wake.
  Keep `can_toggle_pause` guard.
- `crates/ui/src/app/settings.rs`: `crate::theme::apply(theme, Some(window), cx)`,
  `cx.notify()`, `forward_actions`; replace with CPUI appearance application and
  waker plumbing. Keep `spawn_blocking` save semantics.
- `crates/ui/src/app/updates.rs`: `cx.notify()`, `cx.background_executor().timer`
  in `schedule_restart`, `this.update(cx, ...)`; replace with tokio timer/task and
  CPUI waker. Keep 3s auto-check delay, 800ms restart delay, active-transfer guard.
- `crates/ui/src/components/files_table.rs`: entire `TableDelegate` impl,
  `gpui_kit::{AnyElement, App, Context, IntoElement, ParentElement, Styled, Window,
  div, px}`, `Icon`, `Empty`, `TableState`. Replace with CPUI table/row drawing;
  keep `COLUMN_SIZE=1`, `COLUMN_MODIFIED=2`, `COLUMN_COUNT=3` naming/order and
  formatting/accessibility cell text.
- `crates/ui/src/components/state_views.rs`: `gpui_kit::{AnyElement, App,
  IntoElement, ParentElement, Styled, div}`, `Icon`, `Empty`, `Spinner`, `Label`.
  Replace with CPUI helpers taking CPUI theme/ui context.
- `crates/ui/src/views/{onboarding,shell,files,transfers,settings}.rs`: all GPUI
  element builders/widgets (`Button`, `Label`, `Input`, `Sidebar`, `SidebarMenu`,
  `SidebarMenuItem`, `SidebarToggleButton`, `Toolbar`, `Breadcrumb`,
  `StatusBar`, `DataTable`, `Progress`, `Empty`, `Spinner`, `Icon`, `IconName`,
  `v_flex/h_flex`, `cx.theme()`, `cx.entity()`, `cx.listener`, `cx.open_url`,
  `cx.quit`, `overflow_y_scrollbar`); replace with CPUI immediate-mode `Ui` calls,
  preserving labels/IDs/accessibility names and callbacks.
- `crates/app/src/main.rs`: imports `gpui_kit::{AnyWindowHandle, AppContext,
  Bounds, QuitMode, TaskExt, TitlebarOptions, WindowBounds, WindowOptions, px,
  size}`, `mod tray`, `tray::spawn_tray`, `gpui_kit::application().with_assets...
  .run`, window open/close observer, `QuitMode`, tray pump; replace with CPUI
  launch entry point + `cpui-desktop` tray/window lifecycle (likely tray moves
  into `ui`). Keep service construction, settings load, download dir, broadcast
  event fan-out, logging, and sync-db failure fallback.
- `crates/app/src/tray.rs`: `ksni` adapter (`Handle`, `Tray`, `StandardItem`,
  `ToolTip`); replace with `cpui-desktop::Tray`; preserve Show/Quit actions,
  app id/title/icon/tooltip text, and tray-unavailable fallback.
- Test harness: `gpui_kit::TestAppContext`, `gpui_kit::test::TestWindowExt`,
  `window.try_find/find/find_all/click`, `registered_paths`, `element.bounds()/
  disabled()/label()/visible()`, `base::test_support::texts`,
  `render_frame`; replace with `cpui-test::Harness` equivalents (role/name/
  state/text/bounds) or local offscreen helper.
- `crates/ui/Cargo.toml` / workspace Cargo.toml / `Cargo.lock`: remove `gpui-kit`
  (and `ksni`); add `cpui`, `cpui-desktop`, dev `cpui-test` 0.4.3. Check other
  architecture/packaging tests for GPUI references (Phase 3).
- Docs/comments: `lib.rs` doc, module docs mentioning GPUI (`state/mod.rs`,
  `app/mod.rs`, `components/format.rs`, `components/mod.rs`, `files_table.rs`),
  `main.rs`/`tray.rs` docs.

## 12. Risky migration points for implementers

1. **Tray + window lifecycle (highest risk).** Old model: ksni thread sends
   `TrayAction::{Show,Quit}`; GPUI foreground owns opener and `AnyWindowHandle`;
   `QuitMode::Explicit` with tray keeps process alive after closing last window;
   `on_window_closed` clears handle; Show activates+refreshes existing or opens a
   fresh window; no tray → `LastWindowClosed`. CPUI `cpui-desktop::Tray` may require
   `run_in_background`, a different proxy/waker, or explicit close handling. Verify
   reopen/focus/close on both Wayland and X11. Test both close-with-tray and
   no-tray fallback; ensure reopening re-subscribes event broadcast, refreshes
   queue, restores session, re-runs update check. Ensure app exit on Quit drops
   tray/runtime cleanly (required for installer restart/exec).
2. **Action pump / waker correctness.** `forward_actions` and `pump_events` use
   `cx.spawn` + `cx.update_window(handle, ...)`; `spawn_actions` returns early if
   no window handle. In CPUI, results are mpsc + stored `Waker`; must wake from
   Tokio threads, drain all pending actions before/at each `ui()` frame, avoid lost
   actions when window recreated (create a fresh receiver per window or keep
   actions queued), handle `Lagged` by discard + `QueueRefreshRequested`, and stop
   tasks on close without applying stale session results (`session_id` guards
   remain in `UiState`).
3. **File dialog result flow.** GPUI returns a oneshot receiver resolved on UI
   thread; cancellation `Ok(None)`/`Ok(None)` silently ignored, errors become
   session message banner (`"The save dialog failed: ..."`, `"The file picker
   failed: ..."`). CPUI `FileDialog` save/open/multi-select result shape,
   cancellation vs error, portal/zenity/kdialog failures, and thread delivery may
   differ. Preserve suggested filename, starting download dir, multiple files,
   directories=false, prompt text "Upload to OneDrive". Dialog close while
   pending must log and drop safely.
4. **Table row discovery, selection, double-click.** GPUI `TableState` reports
   `SelectRow(row)`, `DoubleClickedRow(row)`, `ClearSelection`; app maps row index
   into `browser().visible_items().get(row)` then id. CPUI table must report rows
   in visible/filtered order, not underlying `items()` order; double-click folder
   navigates, double-click file opens save dialog; selection updates
   `BrowserAction::Select`, and clear selection sets `None`. Tests discover rows via
   `ElementId::NamedInteger("row", n)`/cell labels; CPUI harness needs role/name
   row discovery (e.g. row/cell accessible names or stable IDs). Avoid pixel
   snapshots.
5. **Search input entity vs CPUI input.** GPUI `InputState` had `clean_on_escape`,
   placeholder, change subscription, and programmatic `set_value("")` after
   navigation/create-folder; `after_navigation` uses `window`. CPUI immediate-mode
   text input may have different change/enter/escape events, focus handling, and
   clear/reset semantics. Ensure: placeholder "Search this folder", Escape clears
   (clears filter and field), clearing field on navigation/create-folder, case-
   insensitive filter, and no-match state hides table/footer.
6. **New-folder dialog focus/submit/escape.** GPUI dialog focuses input on first
   frame via `Cell`, `submit_on_enter(true)`, `clean_on_escape()`, buttons close
   dialog; Create reads input value then closes and invokes `create_folder`.
   CPUI dialog must focus text input on open (testable via harness focused state),
   Enter triggers Create/submit, Escape closes/cancels without creating, Cancel
   closes, Create closes and validates (invalid -> "Invalid folder name: ..."
   banner, not a toast). Verify focus does not stay on hidden background widgets.
7. **Toast vs banner behavior.** GPUI notifications are window-scoped transient
   toasts for download/upload outcomes and duplicate download warning; validation
   errors (download LocalPath/ItemName, create folder invalid name, dialog errors)
   and browser errors go to session `message` banner / status. Do not accidentally
   route dialog failures to toasts or drop duplicate-check warning; preserve
   titles/bodies exactly. Check CPUI toast API async lifetime and whether toasts
   survive screen switches/redraws.
8. **Sidebar collapse width assertions.** Tests assert expanded nav row width
   >100px, collapsed width in (0,48px], account control collapsed <=48px,
   2 rows mounted both modes, account accessible name contains "Settings" even
   collapsed. CPUI layout/bounds retrieval may differ or not report exact widths in
   headless harness; prefer semantic/state/accessibility assertions with a manual
   width check, or use CPUI's measured bounds if reliably available. Keep sidebar
   state pure (`UiState.sidebar_collapsed`) untouched.
9. **Accessibility names / stable IDs.** CPUI tests should not depend on GPUI
   `ElementId` paths. Define accessible roles/names/labels for: Sign in with
   Microsoft, Quit, My files, Transfers (incl. count), Settings account control
   (expanded+collapsed), Collapse/Expand sidebar, update sidebar button, refresh/
   upload/download/new folder, search, Retry, Load more, queue toggle/clear,
   cancel/retry transfer, theme/update channel buttons, Save settings, Sign out,
   dismiss message/queue error, dialog buttons/input. Preserve text assertions for
   client-id secrecy on all visible text/accessibility names.
10. **Settings scroll + progress semantics.** Settings content is inside
    `settings-scroll`; tests querying text may need scrolling in CPUI. Update
    progress in GPUI passes percent 0..100 to `.value` while queue progress passes
    0..1; confirm CPUI progress normalization and accessible value. Preserve all
    exact status strings (Idle/Available/UpToDate/Downloading/Installed/
    CheckFailed/InstallFailed, channel switching wording).
11. **Update install restart and timers.** Restart uses 800ms timer after
    `UpdateAction::Installed`, runs `services.restart_for_update()` which execs new
    binary; failure surfaces `InstallFailed`. Automatic startup check delays 3s.
    Ensure CPUI/Tokio timers work without a window/async executor leak, and
    installer doesn't restart mid-transfer (authoritative services check).
12. **Theme application timing.** Startup applies theme before window with
    `window=None`; runtime click applies with window. CPUI appearance may need to
    be set on `Options` before launch and updated via app/window handle during
    runtime; verify System follows desktop and no stale window theme after switch.
13. **Event text/state parity traps.** `rendered_text` deduplicates frames and only
    checks presence/absence; CPUI tests must check presence/absence similarly, not
    counts. Sidebar test asserts no visible line exactly `"Settings"`/`"Quit"` —
    keep Settings only as accessible name/tooltip on account control. Files table
    smoke test expects 2 rows from `signed_in_state` (`Documents` folder,
    `report.pdf` file) and `table_row_count == 2`; derive rows from state without
    needing a `sync_table` entity.

## 13. Counts and Phase 1–3 acceptance summary

- Screens/areas inventoried: app lifecycle 12 items, onboarding 7, shell/sidebar
  12, files 12, transfers 5, settings 8, dialogs/notifications 4, helpers/state
  views 9 = **69 behavior checklist items** plus **16 GPUI smoke tests** mapped
  one-to-one (rows 1–16 in section 9) = **85 checklist rows**.
- Pure UI tests to preserve untouched: **84** (25 state reducer + 5 format + 2 app
  pure upload-name + 52 browser_ui_state integration tests), plus existing
  `crates/app` and workspace tests.
- Phase 1–2 acceptance: every item above renders in CPUI and every control keeps
  its label/accessible name, state-dependent disabled/loading/active state, and
  action side effects; no GPUI types remain in `ui`/`app`/tests.
- Phase 3 acceptance: the 16 GPUI smoke tests are replaced by CPUI headless tests
  with the equivalent role/name/state/text assertions in section 9; pure tests
  from section 10 pass unchanged; architecture/CI/packaging checked separately per
  migration plan.
