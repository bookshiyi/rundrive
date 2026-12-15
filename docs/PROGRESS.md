# RunDrive — progress

Status: MVP complete and shipped; architecture review applied 2026-12-15.
Last updated: 2026-12-15

This is the current status. The phase-by-phase TDD/change log is archived in
`docs/HISTORY.md`.

## Checklist

- [x] Phase 0: Wayland-only `gpui-kit` spike; no X11 backend; file dialog API; `oo7` smoke test
- [x] Phase 1: workspace skeleton (`domain`, `application`, `infrastructure`, `ui`, `app`)
- [x] Phase 2: OAuth PKCE + loopback + token persistence + restore/sign-out
- [x] Phase 3: Graph drive/children/pagination + download/upload/create-folder + drive root item id
- [x] Phase 3.5: transfer queue (3 concurrent, rate-limit pause, cancel/retry/clear-finished)
- [x] Phase 4: remote browser UI (shell, breadcrumb, file table, refresh, pagination, search)
- [x] Phase 5: download UI with save dialog, progress, cancel/retry
- [x] Phase 6: upload UI (simple + upload session), file picker, progress, create folder
- [x] Phase 7: tray, settings, error notifications, transfer panel, collapsible sidebar
- [x] Phase 8: manual Wayland verification with a real personal account
- [x] Post-MVP: in-app updates from the static GitHub release manifest
- [x] Architecture review: dead code/状态清理、模块拆分、门面收敛、文档去漂移

## What ships

- Personal OneDrive only, single account, Microsoft Graph v1.0.
- OAuth Authorization Code + PKCE via the system browser and a `127.0.0.1`
  loopback listener; refresh token in Secret Service (`oo7`), access token in
  memory only.
- Remote browser: root/nested folders, breadcrumb, `@odata.nextLink`
  pagination, refresh, selection, client-side search.
- On-demand download to a chosen path, streamed into a transfer-unique
  `.partial` file and atomically renamed; progress, cancel, retry.
- On-demand upload: simple PUT for files up to 10 MiB, resumable upload session
  above that; progress, cancel, retry, create folder.
- Transfer queue: 3 concurrent jobs, manual pause, `Retry-After` pause,
  bounded busy auto-retry, cancel/retry/clear-finished.
- Settings: theme only. `client_id`/`tenant` are hand-configured in
  `config.toml` or via `RUNDRIVE_CLIENT_ID`; the GUI never shows them and no
  client id is baked into the build.
- Tray (`ksni`): show/focus and quit. Missing StatusNotifier host falls back to
  closing the window and quitting.
- In-app updates: static `latest.json`, SHA-256 verification, binary
  replacement, restart. No GitHub API, no credentials.

## Workspace

```text
crates/domain          pure models and state machines; no serde/reqwest/tokio/gpui
crates/application     ports, use cases, transfer queue, AppServices facade
crates/infrastructure  Graph, OAuth, keyring, HTTP, filesystem, updates
crates/ui              GPUI Kit views and pure reducers
crates/app             composition root and main()
```

Dependency rule: `ui -> application -> domain`,
`infrastructure -> application -> domain`, `app -> all`. Only `app` wires
concrete implementations.

UI module layout:

```text
crates/ui/src/app/{mod,session,browser,transfers,queue,settings,updates,plumbing}.rs
crates/ui/src/state/{mod,session,browser,downloads,queue,settings,update}.rs
crates/ui/src/views/{onboarding,shell,files,transfers,settings}.rs
crates/ui/src/components/{files_table,format,state_views}.rs
```

## Verification

```bash
cargo fmt --all -- --check                              # exit 0
cargo check --workspace --all-targets                   # Finished
cargo clippy --workspace --all-targets -- -D warnings    # Finished
cargo test --workspace                                  # 260 passed, 0 failed, 1 ignored
cargo build -p rundrive                                 # Finished
ldd target/debug/rundrive | grep -i x11                  # no output
```

Test breakdown: app 4, application 51 (3 unit + 19 queue + 29 use-case),
domain 23 (9 unit + 14 integration), infrastructure 90 passed + 1 ignored,
ui 92 (38 unit + 54 reducer).

Wayland:

```text
XDG_SESSION_TYPE=wayland
cargo tree -i x11rb    # not in the graph
cargo tree -i x11-dl   # not in the graph
timeout 8 ./target/debug/rundrive
# tray started, Intel Vulkan adapter selected, Wayland window created
```

The only ignored test is the live Secret Service round-trip; run it with a
keyring daemon via
`cargo test -p rundrive-infrastructure --test stores -- --ignored`.

## Known gaps / decisions

- Live acceptance is complete: sign-in, browse, download, small upload,
  >10 MiB upload session, create folder, restart/session restore, and sign-out
  were exercised with a real personal account.
- Queue pauses stop starting new jobs; running jobs are not force-paused. Busy
  failures auto-requeue up to 3 times with `Retry-After`; there is no general
  exponential backoff or jitter.
- Download follows reqwest redirects and accepts direct `200` and `302`
  pre-authenticated responses; no separate 2027 migration path is exercised.
- `gpui-kit` emits a harmless placeholder-font warning; the theme resolves to an
  installed system font.
- `cargo tree` under the test profile shows `test-support` due to
  dev-dependency feature unification; release builds do not enable it.
- No public client id ships with the build; users register their own and set
  `client_id`/`RUNDRIVE_CLIENT_ID`.
- The tray uses the freedesktop `folder` icon name, not a bundled asset.
- Pagination is button-driven: the virtualised table can call its delegate
  during the app entity's render, where a re-entrant `Entity::update` would
  borrow-conflict.
- Search filters loaded pages client-side; it does not query Graph.
- The `cx.on_window_closed` subscription is deliberately leaked so it outlives
  the startup closure; it is one small subscription.
- The update install path replaces the running binary, so a real packaged-archive
  install remains a manual check.

## AppServices API

```rust
// session and browsing
async fn sign_in(&self) -> AppResult<Account>;
async fn restore_session(&self) -> AppResult<Option<Account>>;
async fn sign_out(&self) -> AppResult<()>;
async fn load_drive(&self) -> AppResult<Drive>;
async fn list_folder(&self, request: ListChildrenRequest) -> AppResult<FolderPage>;
async fn refresh_folder(&self, drive_id: DriveId, folder_id: Option<ItemId>) -> AppResult<FolderPage>;
async fn create_folder(&self, drive_id: DriveId, parent_id: ItemId, name: ItemName) -> AppResult<DriveItem>;

// transfer queue
fn enqueue_download(&self, request: DownloadRequest) -> TransferId;
fn enqueue_upload(&self, request: UploadRequest) -> TransferId;
fn cancel_transfer(&self, id: &TransferId) -> bool;
fn retry_transfer(&self, id: &TransferId) -> bool;
fn clear_finished(&self) -> usize;
fn transfers(&self) -> Vec<TransferSnapshot>;
fn set_paused(&self, paused: bool);
fn queue_status(&self) -> TransferQueueStatus;
fn next_transfer_id(&self, prefix: &str) -> TransferId;

// updates and settings (optional ports)
async fn check_for_update(&self) -> AppResult<Option<UpdateInfo>>;
async fn install_update(&self, progress: UpdateProgress) -> AppResult<InstallOutcome>;
fn restart_for_update(&self) -> AppResult<()>;
fn load_settings(&self) -> AppResult<AppSettings>;
fn save_settings(&self, settings: &AppSettings) -> AppResult<()>;
```

`AppServices::new(AppDependencies)` is the only constructor; `with_updater` and
`with_settings` attach the optional post-MVP ports. `sign_out` resets the queue
(cancelling queued/running work) before clearing credentials.

Events: `AppEvent::TransferUpdated { transfer }` upserts one row;
`AppEvent::TransferQueueChanged` triggers an authoritative snapshot refresh.
Signing out through `AppServices::sign_out()` is the only supported teardown.

## Architecture review (2026-12-14 → 15)

The review removed drift, dead code, and defensive fallbacks. Behavior changes
are limited to the bounded upload loop, the async download sink, rejecting
empty upload chunks, and logging (rather than displaying) a settings load
failure at startup.

- `RunDriveApp` and `UiState` were split into the modules above; no production
  file owns more than one screen's logic.
- `AppServices::new` takes an `AppDependencies` struct instead of nine
  positional arguments; `with_updater` / `with_settings` attach the optional
  post-MVP ports.
- Failure presentation goes through one `apply_ui_action` path: `report_failure`
  no longer pushes its own second notification.
- The UI reuses the application `TransferQueueStatus` (no duplicate UI model,
  no lossy `paused` projection). `paused` is derived by `is_paused()`.
- Update/settings ports are owned by `AppServices`; the UI holds one facade.
  There is no pass-through update use-case layer.
- `TransferQueue` reuses one `QueueEventSink`; UI refreshes snapshots only on
  `TransferQueueChanged`, and queue commands do not force an extra refresh.
- Domain models dropped write-only metadata (`DriveItem` etag/ctag/webUrl/
  parent id, `Drive.drive_type`, `UserProfile` UPN) and the unreachable
  `Paused` transfer state.
- `DownloadSink` is async (`tokio::fs`), so `.partial` writes/`fsync` do not
  block a Tokio worker.
- Upload sessions are bounded against non-advancing/rewinding offsets;
  `TransferIdFactory` sanitizes caller prefixes; the queue mutex recovers from
  poisoning. The queue fails a queued or running transfer through the domain
  state machine instead of hand-starting it first.
- `DownloadSink` drops clean up the staging file on the runtime when one is
  available; `PendingDownloads` reconciles with a live-id set instead of a
  quadratic scan.
- `GraphClient` validates its base URL once and stores a parsed `Url`; Graph
  error bodies are capped at 4 KiB; OAuth error classification does not match
  upstream message strings; the update manifest override is debug-only.
- The tray vocabulary lives in `app`; the duplicate UI enum/mapping is gone.
- `docs/UI_TASKS.md` and `docs/UI_PROGRESS.md` were removed as stale
  duplicates; current status is here, history is in `docs/HISTORY.md`.

## Next step

`main` is the shipping baseline (`bf44407`, then `25f89b0`, `6765f90`), with the
architecture review on top. Optional post-MVP polish: per-row ETA/speed, a
transfer sheet, drag-and-drop upload, a custom tray icon, packaging/desktop
integration, and a look at the deliberately leaked `on_window_closed`
subscription.
