# RunDrive — historical implementation log

> Archival. This file preserves the phase-by-phase TDD and change log that used
> to live in `docs/PROGRESS.md`. For current status, verification, known gaps,
> and next steps, read `docs/PROGRESS.md`.

# RunDrive MVP — progress

Status: MVP complete — implementation, automated verification, and user acceptance passed
Last updated: 2026-12-14

## Checklist

- [x] Phase 0: Wayland-only `gpui-kit` spike; verify no X11 backend; file dialog API; `oo7` compile smoke test
- [x] Phase 1: workspace skeleton (`domain`, `application`, `infrastructure`, `ui`, `app`)
- [x] Phase 2: OAuth PKCE + loopback + token persistence + restore/sign-out
- [x] Phase 3: Graph drive/children/pagination + download/upload/create-folder infrastructure + drive root item id
- [x] Phase 3.5: Transfer queue (3 concurrent, rate-limit pause, cancel/retry/clear-finished, snapshots/events)
- [x] Phase 4: Remote browser UI (shell, breadcrumb, file table, refresh, pagination, search) — implemented and tested
- [x] Phase 5: Download UI with save dialog, progress, cancel/retry — implemented and tested
- [x] Phase 6: Upload UI (simple + upload session), file picker, progress, create folder — implemented and tested
- [x] Phase 7: Tray, settings, error toasts, transfer-queue panel wiring — implemented and tested
- [x] Phase 8: Full manual Wayland verification — sign-in, browse, download/upload, large upload, create folder, restart restore, and sign-out confirmed by the user

## Current status

The workspace builds and the app opens a Wayland window with the tray running.
Session restore, interactive OAuth, Secret Service persistence, Graph browsing,
download, simple upload, resumable upload, create-folder, transfer queue,
onboarding, browser, transfers, settings, and tray are implemented. The product
name is now **RunDrive**; the Microsoft client id is config/env-only and is not
shown anywhere in the GUI; the sidebar collapses to an icon rail with a toggle
button, its menu is only My files + Transfers, and the account/avatar opens
Settings. Automated tests use fake ports/wiremock and headless GPUI frames. The
user has exercised sign-in, browse, download, small upload, large upload, create
folder, restart restore, and sign-out with no major issues.

Latest product changes:

- Display strings use **RunDrive**; lowercase crate, binary, config-dir, and
  Entra app-id identifiers are intentionally unchanged.
- The GUI displays no client-id information at all. Settings has no client-id
  card; onboarding has no client-id guide; the unconfigured case shows only a
  generic sign-in-configuration sentence.
- `SettingsStore` only owns `theme`; `TomlSettingsStore` preserves hand-written
  `client_id`, `tenant`, comments, and unknown keys when saving.
- Sidebar collapse state is pure UI state (`UiAction::ToggleSidebar`), defaults
  expanded, and is not persisted.
- Sidebar menu is only My files + Transfers. Sidebar Settings, Sign out, and Quit
  were removed; the account/avatar opens Settings, and Settings owns Sign out.
- In-app updates ship as a separate follow-up PR: the app checks the public
  static release manifest, verifies the archive SHA-256, replaces the running
  binary, and restarts. CI/packaging automation (`.github/`) ships with it.

Latest automated verification:

```text
cargo fmt --all -- --check                              FMT_OK
cargo check --workspace                                 CHECK_OK
cargo clippy --workspace --all-targets -- -D warnings    CLIPPY_OK
cargo test --workspace                                  see the verification section below
cargo build -p rundrive                                 BUILD_OK
ldd target/debug/rundrive | grep -i x11                  no output
timeout 12 ./target/debug/rundrive                      tray started, Intel Vulkan, window created
```

### Phase 0 spike

- Built `/tmp/opencode/spike` with:

  ```toml
  gpui-kit = { version = "0.13.0", default-features = false, features = [
      "gpui-pre", "component", "assets",
  ] }
  ```

- Verified `gpui_kit::application().with_assets(...).run(...)`, `gpui_kit::init`,
  `set_app_identity`, `set_quit_mode(QuitMode::Explicit)`, and
  `gpui_kit::open_window(...).detach_and_log_err(cx)`.
- Verified `cx.prompt_for_paths(PathPromptOptions { ... })` compiles on the
  pinned `gpui-pre` engine.
- Compiled an `oo7` 0.7.3 create/search/delete smoke binary.
- Wayland feature checks (see “Verification” below) show the Wayland backend
  and no `x11rb` / `x11-dl` / `libxkbcommon-x11`.
- The `x11` feature name on `gpui-pre` is present but only gates screen-capture
  configuration, as documented in `docs/gpui-kit-integration.md`.

## TDD log (red → green → refactor)

Every slice below started with failing tests. Test files are under
`crates/*/tests/` or module-level `#[cfg(test)]` blocks.

### Domain

- Red: initial `cargo test -p rundrive-domain` failed with missing `ids`,
  `models`, `path`, `transfer`, and `error` modules.
- Green: implemented IDs, item names, remote/local paths, `FolderPage`,
  `Account`/`Drive`/`DriveItem`, transfer state machine, typed errors.
- Green tests (19): `account_id_trims_and_rejects_invalid_values`,
  `drive_and_item_ids_reject_empty_values`, `page_token_is_opaque_and_non_empty`,
  `item_name_rejects_path_traversal_and_separators`,
  `remote_path_is_normalized_and_never_escapes_root`, `local_path_is_validated`,
  `folder_page_exposes_pagination_state`,
  `account_requires_display_name_and_personal_type`,
  `drive_item_kind_helpers_work`, `drive_exposes_the_root_item_id`,
  `transfer_follows_the_documented_state_machine`,
  `transfer_cancellation_is_terminal_and_progress_is_saturating`,
  `invalid_transitions_are_rejected`, `app_error_display_is_safe_and_actionable`,
  plus unit tests for redacted tokens, `.partial` path, retry, resume, and busy
  messages.
- Refactor: replaced ad-hoc string checks with `ItemName` newtype validation;
  made `RefreshToken` redact `Debug` and deliberately omit `Display`.

### Application

- Red: tests initially failed to resolve the planned ports/use-case API
  (`LocalFileSource`, `TokenRefresher` placement, upload chunk signature).
- Green: added `GraphGateway`, `AuthGateway`, `SecretStore`, `AccountStore`,
  `EventSink`, `Clock`, `LocalFileStore`, `DownloadSink`, `UploadSource`, and
  use cases for sign-in/restore/sign-out, drive/folder, download, upload,
  create folder, plus `TransferIdFactory` and `AppServices` facade.
- Green tests (26): 3 port/model unit tests and 23 use-case tests with in-memory
  fakes, including:
  `sign_in_persists_account_and_refresh_token`,
  `sign_in_failure_does_not_persist_anything`,
  `restore_with_a_missing_secret_clears_the_stale_account`,
  `restore_refreshes_and_rotates_the_stored_token`,
  `sign_out_clears_local_state_even_if_secret_deletion_fails`,
  `download_success_streams_commits_and_marks_the_transfer_done`,
  `download_pre_cancelled_never_touches_the_network_or_disk`,
  `download_cancelled_mid_stream_aborts_without_committing`,
  `large_upload_uses_a_session_and_sequential_chunks`,
  `cancelling_a_session_upload_cancels_the_remote_session`,
  `expired_upload_session_restarts_from_zero_once`,
  `a_chunk_that_reports_no_progress_fails_with_a_protocol_error`.
- Red→green found by a test: mid-stream cancellation marked the transfer
  `Cancelled` internally but did not emit the final `TransferUpdated`; fixed by
  emitting after `cancel()`.
- Refactor: uploads re-open the source on session restart instead of relying on
  seek; cancellation is cooperative via `CancelToken`; progress is emitted from
  a wrapper sink.

### Infrastructure

- Red: Graph contract tests first failed because the test binary needed the
  `GraphGateway` trait in scope and the chunk API needed `total_bytes` for
  `Content-Range`; the API was corrected rather than weakening the test.
- Green: config/XDG paths, tracing, dedicated Tokio runtime, token manager,
  OAuth PKCE + loopback + refresh, Secret Service store, JSON account store,
  Graph client/DTO/endpoints, `.partial` filesystem sink, local file source,
  and event channel.
- Green tests (61 total, 1 ignored):
  - 4 unit tests: endpoint percent-encoding, trailing slashes, event channel,
    background runtime.
  - `tests/graph_client.rs` (23): `get_me_parses_the_profile_and_sends_a_bearer_token`,
    root/item children pagination, next-link reuse,
    `a_401_refreshes_once_and_retries_with_the_new_token`,
    `a_second_401_maps_to_auth_required_without_looping`,
    `a_429_maps_to_busy_with_retry_after`, status mapping,
    simple upload, upload-session create/chunk/cancel,
    `a_404_upload_chunk_means_the_session_expired`,
    `download_streams_to_the_sink`,
    `download_follows_a_302_to_a_pre_authenticated_url`,
    `download_cancellation_stops_the_stream`, create folder, missing-token
    refresh behavior, drive root item parsing (with and without quota).
  - `tests/oauth.rs` (6): authorization URL has PKCE/state/least-privilege
    scopes, refresh-token exchange and rotation, missing rotated token keeps the
    old one, `invalid_grant` → `AuthRequired`, token expiry/clear.
  - `tests/loopback.rs` (4): localhost callback code/state, denied consent,
    IPv4-loopback-only binding, ephemeral ports.
  - `tests/config.rs` (6): defaults, file parsing, env override, invalid tenant,
    real file/missing file, XDG paths.
  - `tests/filesystem.rs` (7): `.partial` write + commit, abort cleanup,
    missing-directory error, chunked source reads, sink commit, and
    `failed_commit_removes_the_partial_file` (red test first; fixed `finish` to
    delete the partial when rename fails).
  - `tests/stores.rs` (5, 1 ignored): JSON round-trip, corrupt JSON, atomic
    write without temp file, Secret Service attributes, live round-trip
    (`#[ignore]`, needs a keyring daemon).
- Test adjustment (not a behavior weakening): the OAuth refresh contract test no
  longer asserts `scope` on the refresh-token request because RFC 6749 refresh
  requests do not carry scope; least-privilege scopes are still asserted on the
  authorization URL. The `.partial` test no longer reads the destination before
  `finish` because `BufWriter` intentionally buffers; the committed bytes are
  asserted after `finish`.

### OAuth loopback redirect host

- Red: loopback tests failed because `LoopbackServer` returned
  `http://127.0.0.1:<port>/callback` while the registration requires the
  `localhost` host form.
- Green: the redirect is now `http://localhost:<port>/callback`; the listener
  still binds explicitly to `127.0.0.1`. The path remains `/callback`, which is
  the part Entra matches exactly (the port is ignored for localhost desktop
  redirect URIs). Updated the server comment and the onboarding registration
  guide to specify `http://localhost/callback`.
- Tests: `loopback_delivers_the_authorization_code_and_state` now asserts the
  `http://localhost:` prefix and uses the returned URI; added
  `loopback_listener_is_ipv4_loopback_only` (connect succeeds on `127.0.0.1`,
  fails on `::1`); `loopback_binds_an_ephemeral_port` is unchanged.
- OAuth authorization tests now use a `http://localhost:4321/callback` redirect
  to mirror the production host form.

### Drive root item id

- Red: domain test `drive_exposes_the_root_item_id` failed because `Drive::new`
  still took three arguments and `root_item_id()` did not exist. Graph contract
  tests for the root lookup were added before the client change.
- Green: `Drive` now carries `root_item_id: ItemId`, exposed with
  `Drive::root_item_id()`. Uploads and create-folder can use it as the parent id
  for the drive root, so the UI no longer needs to invent a root item id.
- Graph uses a second request, `GET /me/drive/root?$select=id`, rather than a
  nested `$expand=root($select=id)`. It is one extra request but avoids fragile
  projection syntax and keeps the existing drive/quota query unchanged.
- Green tests: `drive_exposes_the_root_item_id`,
  `get_default_drive_maps_the_quota_and_root_item`, and
  `root_item_id_is_parsed_and_returned_without_a_quota` (missing quota still
  yields a valid root id).
- Fakes/helpers (`test_drive`, UI state test drive, Graph DTO mapping) were
  updated to include `root-1` / `root-item-*`.

### Transfer queue (Phase 3.5)

- Red: `transfer_queue.rs` tests failed with unresolved `TransferQueue`,
  `TransferQueueStatus`, `TaskSpawner`, `Timer`, and `TaskFuture`.
- Green: added an application-owned `TransferQueue` with:
  - synchronous UI API (`enqueue_*`, `cancel_transfer`, `retry_transfer`,
    `clear_finished`, `transfers`, `set_paused`, `status`);
  - max 3 concurrent jobs;
  - jobs delegated to the existing `DownloadFile` / `UploadFile` use cases, with
    a queue-owned `EventSink` capturing their progress and terminal states;
  - global pause on `AppError::Busy { retry_after_secs }` from Graph 429/503/509
    (default 5 s when `Retry-After` is absent), with an injected `Timer` and
    capped automatic requeue (3 attempts);
  - cooperative cancellation via each request's `CancelToken`; queued/failed
    jobs become `Cancelled` immediately, running jobs stop at the next safe
    point and abort their `.partial` sink;
  - retry with a fresh cancel token, clear-finished, and `TransferSnapshot`
    reads that never expose Tokio/reqwest/Graph types.
- Green tests (18, `crates/application/tests/transfer_queue.rs`):
  `queue_emits_queued_running_progress_and_done_in_order`,
  `concurrency_is_capped_at_three`,
  `cancel_before_start_never_touches_the_network_or_disk`,
  `cancel_during_run_is_cooperative_and_aborts_the_partial_file`,
  `retry_requeues_a_failed_transfer_and_preserves_its_identity`,
  `cancelled_transfers_can_be_retried_with_a_fresh_cancel_token`,
  `clear_finished_removes_only_done_and_cancelled_jobs`,
  `busy_error_pauses_the_whole_queue_until_retry_after_and_auto_retries`,
  `busy_without_retry_after_uses_the_default_pause`,
  `manual_pause_blocks_new_starts_until_resumed`,
  `uploads_run_through_the_same_queue_and_simple_upload_path`,
  `a_job_that_fails_before_emitting_events_is_still_marked_failed_and_frees_its_slot`,
  `app_services_exposes_the_queue_api_without_transport_types`,
  `cancel_all_cancels_queued_jobs_without_starting_them`,
  `cancel_all_cooperatively_aborts_a_running_download`,
  `sign_out_cancels_running_transfers_without_emitting_failed`,
  `app_services_transfer_ids_share_a_sequence_within_the_same_millisecond`,
  `unknown_ids_and_invalid_operations_are_ignored`.
- Refactor: queue state is guarded by a short-held `std::sync::Mutex`; execution
  uses the injected `TaskSpawner`, rate-limit resume uses the injected `Timer`,
  and `AppServices::new` constructs the queue once. `clear_finished` never
  removes a still-active terminal job, so a concurrency slot cannot leak.
- Graph already exposed `AppError::Busy { retry_after_secs }` for 429/503/509
  (including `Retry-After`); no error-type change was needed.

### Transfer id sequence and sign-out cancellation

- Red: queue tests failed because `TransferQueue::cancel_all` did not exist, and
  the id test failed because `AppServices::next_transfer_id` did not exist.
- Green: `TransferIdFactory` is cloneable and its counter is an
  `Arc<AtomicU64>`. `AppServices` owns one factory for its lifetime;
  `transfer_ids()` returns a clone sharing the sequence, and
  `next_transfer_id(prefix)` is the preferred UI call. The UI no longer stores
  its own factory and uses `services.next_transfer_id("download" | "upload")`.
- Green: `TransferQueue::cancel_all` cancels queued jobs immediately and requests
  cooperative cancellation for active jobs. `AppServices::sign_out` calls it
  before clearing credentials. A per-job `cancel_requested` flag makes the queue
  convert late auth/network failures into `Cancelled`, so sign-out never leaks a
  `Failed` event caused by a missing token. `clear_finished` semantics are
  unchanged, and it still refuses to remove active jobs.
- New tests: `cancel_all_cancels_queued_jobs_without_starting_them`,
  `cancel_all_cooperatively_aborts_a_running_download`,
  `sign_out_cancels_running_transfers_without_emitting_failed`,
  `app_services_transfer_ids_share_a_sequence_within_the_same_millisecond`.

### UI

- Red: `#[gpui_kit::test]` hit recursion because `gpui_kit::*` re-exports the
  GPUI `test` macro under `test-support`, shadowing Rust’s built-in `#[test]`.
- Green: explicit GPUI Kit imports in `ui::view`, pure `UiState` reducer tests,
  and a headless `onboarding_window_renders_without_a_backend` smoke test.
- Green tests (11): 10 state-machine tests (initial checking, restore outcomes,
  sign-in transitions/failure, drive failure keeps session, sign-out clears
  state, transfer events, queue-changed no-op, `AppEvent` reduction) + 1 GPUI
  smoke test.
- Refactor: backend work is bridged through `TaskSpawner`; no Tokio/Graph/keyring
  access from the view. The view only uses `AppServices`, `Label`, `Button`,
  and theme tokens.

### App

- Green tests (3): missing-client-id auth reports `Configuration`; services
  wire without a client id; account store path is the expected `account.json`.
- Composition root wires `oo7`, `reqwest`, `OAuthClient`, `GraphClient`,
  `JsonAccountStore`, `LocalFiles`, `EventSink` channel, dedicated runtime, and
  the GPUI window.

## Verification (exact commands)

```bash
cargo fmt --all
cargo fmt --all -- --check          # exit 0
cargo check --workspace             # Finished
cargo clippy --workspace --all-targets -- -D warnings   # Finished, no warnings
cargo test --workspace              # current count: see "Review refactor" below
```

Test breakdown: app 4, application 51 (3 unit + 19 queue + 29 use-case),
domain 23 (9 unit + 14 integration), infrastructure 90 passed + 1 ignored,
ui 92 (38 unit + 54 reducer).

Wayland checks:

```bash
echo "$XDG_SESSION_TYPE"
# wayland

cargo tree -e features -p gpui-pre-linux -f "{p} {f}"
# gpui-pre-linux v0.3.16 ... wayland,wayland-backend,wayland-client,...
# (includes xkbcommon; no x11rb)

cargo tree -e features -p gpui-pre-platform -f "{p} {f}"
# gpui-pre-platform v0.3.16 ... wayland

cargo tree -i x11rb    # package not found
cargo tree -i x11-dl   # package not found
ldd target/debug/rundrive | grep -i x11   # no matches
```

Runtime smoke:

```bash
cargo build -p rundrive
timeout 12 ./target/debug/rundrive
# exit 124 (killed by timeout after the window stayed open)
# log: GPUI selected Intel Vulkan adapter, created the Wayland window
```

The process stayed alive with a visible window; no XWayland requirement was
observed. The expected startup warning is the missing public client id:
`OAuth is not configured; sign-in will explain how to fix it`.

Tray live verification over D-Bus (no Microsoft account needed):

```text
SNI name: org.kde.StatusNotifierItem-<pid>-1
Id: io.github.bookshiyi.rundrive
IconName: folder
Title: RunDrive
Activate(0,0) -> ()
process still alive
com.canonical.dbusmenu.GetLayout -> ids 1=Show RunDrive, 2=separator, 3=Quit
Event(3, "clicked") -> ()
process exited cleanly
```

The tray item was registered with `org.kde.StatusNotifierWatcher`; both the
left-click Show path and the Quit menu path were exercised against the real
Plasma Wayland session.

## Known gaps / decisions

- Live acceptance is complete: sign-in, browse, download, small upload, >10 MiB
  upload session, create folder, restart/session restore, and sign-out were
  exercised with a real personal account (see `GOAL.md`).
- Secret Service round-trip test is `#[ignore]`d; it needs a running keyring
  daemon (and Flatpak portal in a sandbox). Run with
  `cargo test -p rundrive-infrastructure --test stores -- --ignored`.
- The queue stops starting new jobs during a manual or rate-limit pause; running
  jobs are not force-paused. Busy failures auto-requeue up to 3 times; other
  network failures wait for manual retry. There is no general exponential
  backoff or jitter.
- Download follows reqwest redirects and accepts both direct `200` and `302`
  pre-authenticated responses; no separate 2027 migration path is exercised.
- `gpui-kit` emits a harmless warning for its placeholder font family during
  startup; the theme resolves to an installed system font.
- `cargo tree` under the test profile shows `test-support` because dev-dependency
  feature unification; release/binary builds do not enable it.
- App registration/client id setup is documented in `README.md` and
  `docs/microsoft-app-registration.md`. No client id is baked into the build.
  Do not commit tokens or a client secret.
- The tray is implemented with `ksni`; `QuitMode::Explicit` is used only when the
  tray actually started, otherwise the app falls back to `LastWindowClosed`. A
  missing StatusNotifier host is reported and does not strand the process.
- The `cx.on_window_closed` subscription is deliberately leaked so it outlives
  the startup closure; it is a single small subscription.
- Pagination is button-driven on purpose: the virtualised table can call its
  delegate during the app entity's own render, where `Entity::update` would be a
  re-entrant borrow.
- Search filters the loaded pages client-side; it does not query Graph.
- The tray icon is the freedesktop `folder` icon name, not a bundled RunDrive
  asset.

## UI transfer-queue API

`AppServices` exposes:

```rust
fn enqueue_download(&self, request: DownloadRequest) -> TransferId;
fn enqueue_upload(&self, request: UploadRequest) -> TransferId;
fn cancel_transfer(&self, id: &TransferId) -> bool;
fn retry_transfer(&self, id: &TransferId) -> bool;
fn clear_finished(&self) -> usize;
fn transfers(&self) -> Vec<TransferSnapshot>;
fn set_paused(&self, paused: bool);
fn queue_status(&self) -> TransferQueueStatus;
fn next_transfer_id(&self, prefix: &str) -> TransferId;
```

Signing out through `AppServices::sign_out()` resets the queue (cancelling
queued/running work) before clearing credentials. The UI should keep using that
method rather than clearing services itself.

`AppServices::new` takes the injected `TaskSpawner` and `Timer` in addition to
the existing ports; only the `app` composition root wires those adapters. The
optional in-app updater is attached with `with_updater(...)`.

For root-folder operations, use `Drive::root_item_id()` as the `parent_id` for
`CreateFolder` and upload requests. The UI already receives the drive through
`LoadDrive` / `AppEvent::DriveLoaded`.

`DownloadRequest` / `UploadRequest` carry `transfer_id` and `CancelToken`;
generate ids with `AppServices::next_transfer_id("download" | "upload")`.
Events arrive as `AppEvent::TransferUpdated { transfer }` for
queued/running/progress/failed/done/cancelled transitions plus
`AppEvent::TransferQueueChanged` whenever membership or queue status changes.
The UI reads `transfers()` only after a queue-changed event; `TransferUpdated`
upserts the single row. `TransferQueueStatus` carries `manually_paused`,
`rate_limited_until`, `running`, and `max_concurrent`; its `is_paused()` helper
derives the combined pause state.

### Transfer/filesystem/domain review fixes

- Upload-session restart now rewinds progress (`Transfer::rewind`) and cancels
  the expired session on every early-return path. Test:
  `expired_session_mid_upload_rewinds_progress_and_cancels_the_old_session`
  (3 chunks, second restart, exactly 2 sessions, 1 cancellation, final
  `bytes_done == total`).
- `UploadSource::seek_to(u64)` was added and `FileSource` implements it with
  `AsyncSeekExt::seek`. Session uploads seek to the absolute Graph
  `next_offset` before each read and move progress with
  `Transfer::set_progress`, so behind-cursor ranges rewind and ahead ranges
  skip. Test: `upload_session_seeks_the_source_to_the_range_requested_by_graph`
  records seek positions and validates each sent buffer against
  `Content-Range` offsets.
- Download staging is now unique per transfer
  (`LocalPath::partial_path_for(&TransferId)`,
  `LocalFileStore::create_sink(path, transfer_id)`,
  `PartialFile::create(path, transfer_id)`). Tests:
  `two_transfers_to_one_destination_have_isolated_partials` and
  `partial_path_is_unique_per_transfer`.
- `FileSource::read_chunk` fills the whole requested buffer unless EOF; short
  underlying reads no longer break 320 KiB chunk alignment. Unit test:
  `read_up_to_fills_chunks_except_at_eof` (one byte per underlying read).
- Downloads use `Transfer::advance_saturating` and
  `Transfer::complete_with_bytes` for a stale listing size; uploads stay
  strict. Test:
  `download_larger_than_the_listing_completes_with_the_actual_byte_count`
  (listed 8, streamed 12).
- `TransferQueue::reset` (called by `AppServices::sign_out`) cancels active
  tokens, clears every row, and resets pause/rate-limit/running state. Late
  auth failures for reset ids are converted to `Cancelled` and never re-added.
  Tests: extended `sign_out_cancels_running_transfers_without_emitting_failed`
  plus `sign_out_resets_the_queue_and_never_starts_old_queued_jobs`.
- `ItemName::validate_for_upload` rejects `" * : < > ? / \ |`, trailing dot or
  space, and reserved device names without tightening listing parsing.
  `UploadFile` and `CreateFolder` call it. Tests:
  `listing_names_stay_permissive_but_uploads_reject_onedrive_rules`,
  `invalid_upload_names_are_rejected_before_touching_disk_or_network`,
  `create_folder_rejects_names_that_are_invalid_for_onedrive`.
- Download progress events are throttled to ~1% or 200 ms while terminal events
  are always emitted. Test: `download_progress_is_throttled_but_always_reports_completion`
  (1000 one-byte chunks produce <200 updates and a final `Done`).

Verification: `cargo check -p rundrive-domain -p rundrive-application -p
rundrive-infrastructure --all-targets`, targeted tests (domain 25,
application 51, infrastructure 81 passed + 1 ignored) and targeted clippy are
green. Full-workspace
fmt/check was blocked by concurrent UI/auth edits in this checkout, not by these
crates.

### UI review fixes

All slices started with failing reducer/UI tests; files touched are
`crates/ui/src/{app,state,lib}.rs`, `crates/ui/src/views/{shell,transfers,settings}.rs`,
and `crates/ui/tests/browser_ui_state.rs`.

- Stale folder responses no longer overwrite the current folder.
  `BrowserState` keeps a monotonic load generation plus an in-flight
  drive/folder record; navigation, drive changes, and `clear()` invalidate it.
  `LoadStarted/LoadSucceeded/LoadFailed/RefreshStarted/MoreStarted/MoreSucceeded/MoreFailed`
  carry the generation and stale actions change nothing (items, next page,
  status, selection). Tests:
  `a_stale_root_response_after_navigating_is_ignored`,
  `a_stale_append_from_folder_a_after_navigating_to_b_is_ignored`,
  `stale_failure_and_append_failure_are_ignored`,
  `navigation_invalidates_the_in_flight_generation`,
  `loading_a_new_drive_invalidates_any_previous_generation`,
  `re_loading_the_same_drive_does_not_invalidate_the_root_request`.
- Duplicate restore/sign-in root reads are collapsed. `load_first_page` skips a
  request already in flight for the same drive/folder, and re-applying the same
  `DriveLoaded` (returned action + event) no longer invalidates it. Tests:
  `one_in_flight_load_blocks_a_duplicate_for_the_same_folder`,
  `re_loading_the_same_drive_does_not_invalidate_the_root_request`.
- Downloads to an identical destination are rejected while one is queued or
  running, via the pure `PendingDownloads` reservation helper; the warning says
  a download to that file is already active. `retain_live` reconciles with the
  authoritative queue and sign-out clears it. Tests:
  `a_second_download_to_the_same_destination_is_rejected_until_the_first_finishes`,
  `pending_destinations_are_reconciled_with_the_authoritative_queue`.
  Backend dependency documented: the queue snapshot has no destination, so the
  UI relies on its reservation until the transfer is terminal. The backend now
  also uses `LocalPath::partial_path_for(&TransferId)` so `.partial` files are
  unique per transfer regardless.
- Late cancelled events cannot resurrect queue rows after sign-out:
  `TransferUpdated` and every `QueueAction` are ignored while not signed in, and
  `QueueState::clear()` resets rows, error, and status. Test:
  `a_signed_out_ui_ignores_late_transfer_events_and_queue_refreshes`.
- Queue errors no longer stick: `QueueAction::Refreshed` clears `last_error`, and
  the status bar has a dismiss button (`dismiss-queue-error`). Tests:
  `a_queue_error_is_cleared_by_the_next_refresh_and_can_be_dismissed`,
  `the_queue_error_is_dismissible_from_the_status_bar`.
- Settings save race is fixed: `SaveSucceeded { theme }` records exactly the
  saved theme and re-derives `dirty = current != saved`. Tests:
  `a_save_that_finishes_after_another_theme_change_keeps_the_newer_choice_dirty`,
  `a_late_save_does_not_revert_the_choice_in_the_other_order`.
- The transfer pause button follows `manually_paused`, is labelled/disabled
  "Rate limited" during a rate-limit pause, and `PauseChanged` no longer clears
  `rate_limited_until`. Tests:
  `the_pause_control_follows_manual_pause_and_yields_to_rate_limits`,
  `resuming_manually_never_clears_an_active_rate_limit`,
  `the_transfer_pause_control_disables_itself_while_rate_limited`.
- Settings load failure has its own `SettingsAction::LoadFailed` /
  `SettingsState::load_error` and the notification says "Could not load
  settings" instead of "Could not save settings". Tests:
  `a_settings_load_failure_is_distinct_from_a_save_failure`,
  `a_settings_load_failure_is_not_reported_as_a_save_failure`.
  *(Superseded by the architecture review below: settings are loaded once in
  the composition root, and the UI no longer has a load-failure path.)*
- `UiState::message` is now a dismissible banner in the shell
  (`DismissMessage`); the existing notification stays. Test:
  `the_session_message_banner_is_visible_and_dismissible`.
- Upload and New Folder names now call `ItemName::validate_for_upload()`.
  Invalid upload names go into the existing skipped bucket without reaching
  `enqueue_upload`; folder creation reports the existing failure notification.
  Tests: `an_invalid_upload_name_is_reported_as_skipped_not_enqueued`,
  `folder_names_use_the_stricter_upload_rules`.

UI review verification: `cargo fmt --all`, `cargo check --workspace`,
`cargo clippy --workspace --all-targets -- -D warnings`, and
`cargo test --workspace` are green after the backend
transfer/auth changes landed.

## In-app updates (2026-12-14)

Reference implementation: `repos/cam4u` (`src/update.rs`, `src/app/update.rs`,
release manifest generation). Ported to the workspace layering:

- `application`: `UpdateGateway` port plus `UpdateInfo`, `InstallOutcome`, and
  `UpdateProgress`; no HTTP or filesystem types leak into the trait.
- `infrastructure::update`: `GitHubUpdater` reads the public static manifest at
  `https://github.com/bookshiyi/rundrive/releases/latest/download/latest.json`,
  selects the target-triple archive, verifies its SHA-256, replaces the running
  binary, and can exec the updated binary. It never calls the GitHub API.
  `RUNDRIVE_UPDATE_MANIFEST` is honoured only in debug builds or with
  `RUNDRIVE_UPDATE_DEV`.
- `ui`: `UpdateState`/`UpdateAction` reduce checking, available, progress,
  installed, and failure states. A small sidebar entry appears when a release is
  known; Settings has the update card (release notes, progress, retry). Startup
  checks are delayed by 3 s and automatic failures stay silent. Development
  builds skip checks unless `RUNDRIVE_UPDATE_DEV` is set; a successful install
  restarts after 800 ms.
- `app`: wires `GitHubUpdater` into `UiEnvironment`.
- Release pipeline: `gen_manifest.py` writes `latest.json` (schema 1, absolute
  asset URLs, SHA-256 digests, release-page `notes_url`), `release.yml` uploads
  it with the archives, and `verify-published.sh` checks the stable URL after
  publishing.

Tests added:

- `infrastructure::update::tests::manifest_selects_the_linux_asset_for_each_target`
- `infrastructure::update::tests::check_reports_a_newer_release_from_the_manifest`
- `infrastructure::update::tests::check_reports_up_to_date_when_the_manifest_matches`
- `infrastructure::update::tests::check_reports_a_missing_manifest_as_an_error`
- `infrastructure::update::tests::runtime_override_is_only_used_when_allowed`
- `infrastructure::update::tests::compile_time_manifest_is_used_before_the_default`
- `infrastructure::update::tests::the_default_is_the_public_github_release_manifest`
- `infrastructure::update::tests::install_downloads_verifies_and_replaces_the_binary`
- `ui::state::tests::an_available_update_is_installed_in_place`
- `ui::state::tests::automatic_check_failures_stay_silent_but_manual_ones_show`
- `ui::state::tests::a_manual_up_to_date_check_is_reported`
- `ui::state::tests::install_failure_keeps_the_release_visible_for_a_retry`
- `ui::state::tests::active_transfers_block_an_update_but_failed_ones_do_not`
- `ui::app::tests::the_settings_screen_renders_an_available_update`

Manual script check: `gen_manifest.py` over two fake tar.gz archives wrote
schema-1 `latest.json` with version `0.2.0`, both asset names, and the tag page
`notes_url`.

Verified locally (offline cargo after the new crates were cached):

```text
cargo fmt --all -- --check                              FMT_OK
cargo check --workspace --offline --locked              CHECK_OK
cargo clippy --workspace --all-targets --offline -- -D warnings  CLIPPY_OK
cargo test --workspace --offline                         209 passed (intermediate run)
python3 gen_manifest.py over fake archives               latest.json OK
```

Not yet verified: downloading/installing a real release archive in a packaged
build (it replaces the running executable, so it stays a manual check), and the
new release-workflow steps on GitHub-hosted runners.

## Rebase onto the reviewed MVP (2026-12-14)

PR #2 (the reviewed MVP) was squash-merged to `main` first, then this branch was
rebuilt on top of it so the PR diff is update-only instead of a full app
snapshot. The port used a 3-way patch from the original update branch; only
`README.md`, `crates/ui/src/app.rs`, and `crates/ui/src/lib.rs` needed manual
conflicts, and the update card/notification wiring now follows the reviewed
`action_notification` and `PendingDownloads` code.

Doc corrections made during the port: `GOAL.md` no longer lists auto-update as a
non-goal or claims the feature was removed, `README.md` keeps the update section
plus the CI/packaging section, and the test counts reflect the merged tree.

Verification on the rebased branch:

```text
cargo fmt --all -- --check                              FMT_OK
cargo check --workspace                                 CHECK_OK
cargo clippy --workspace --all-targets -- -D warnings    CLIPPY_OK
cargo test --workspace                                  260 passed, 0 failed, 1 ignored
```

Merged as `bf44407` after the Linux integrity and x86_64/aarch64 build jobs
passed. The Windows experimental leg still fails because `ashpd` (GPUI's portal
dependency) is Linux-only; it is `continue-on-error` and does not gate.

## Next step

`main` is the shipping baseline (`bf44407` for the merged MVP + updates, then
`25f89b0` docs and `6765f90` dependency bumps). The architecture review below
runs on top of that baseline.

Optional post-MVP polish: transfer sheet with per-row ETA, drag-and-drop upload,
a custom tray icon, packaging/desktop integration, and a review of the
deliberately leaked `on_window_closed` subscription.

## Architecture review refactor (2026-12-14)

A whole-repository review removed drift, dead code, and defensive fallbacks.
Behavior changes are limited to the bounded upload loop, the async download
sink, rejecting empty upload chunks, and logging (rather than displaying) a
settings load failure at startup.

Structure:

- `crates/ui/src/app.rs` was split into `app/{mod,session,browser,transfers,queue,settings,updates,plumbing}.rs`;
  `crates/ui/src/state.rs` was split into
  `state/{mod,session,browser,downloads,queue,settings,update}.rs`.
  `RunDriveApp` and `UiState` remain the only types the GPUI layer holds.
- The tray vocabulary moved into `crates/app/src/tray.rs`; the duplicate
  `ui::tray` enums/mapping and their duplicate test are gone.
- Update orchestration stays in `AppServices` (`check_for_update` /
  `install_update` / `restart_for_update`) over an optional `UpdateGateway`;
  no pass-through use-case layer. `UiEnvironment` no longer carries a gateway.
- `TransferQueue` now reuses its single `QueueEventSink` instead of allocating
  one per job. UI queue refresh happens only on `TransferQueueChanged`;
  `TransferUpdated` upserts one row, halving snapshot clones per progress tick.
  Queue command handlers no longer force an extra snapshot refresh; they apply
  local reducer state and let the backend event reconcile.
- `SettingsStore` is attached to `AppServices` (`with_settings`); the startup
  theme travels through `UiEnvironment`, so persisted settings are read and
  applied once by the composition root instead of twice.

Dead code and shims removed:

- Domain: `RemotePath`, `TransferState::Paused` / `Transfer::pause`,
  `DriveItem::{is_file,with_metadata,with_parent}`, `DriveQuota::used_percent`,
  `LocalPath::file_name`, unused `into_inner`/`into_secret`, `AppError::is_auth_error`.
- Application: `OpaquePageToken`, the duplicate `TransferSnapshot` alias,
  `AppServices::{download_file,upload_file,transfer_ids,is_paused,cancel_all_transfers}`,
  `UploadSource::is_empty`, the unreachable personal-account check.
- Infrastructure: `Config::{authority_url,with_logs}`, `config::now`,
  `config::system_clock`, the empty client-id placeholder, `endpoints::drive_root`,
  the public `client_builder`, the unused `UploadSessionDto.expiration_date_time`
  and `ItemDto.file`, and the per-operation `oo7::Keyring` rebuild (now cached).
- UI: `UiState::transfer`, the duplicate UI `QueueStatus` model (the UI now
  reuses `TransferQueueStatus`), `InFlightLoad::generation`, `QueueState::remove`,
  `SettingsState::{can_save,is_loaded,load_error}` and
  `SettingsAction::LoadFailed` (settings load failure is logged by the
  composition root), unused browser accessors and
  `UiState::{browser_mut,settings_mut,update_mut}`.
- Domain: also dropped the write-only `DriveItem::{parent_id, etag, ctag, web_url}`
  and `Drive::drive_type` / `UserProfile::user_principal_name`.

Robustness fixes:

- Upload sessions are bounded: a server that keeps requesting the same or an
  ever-earlier range now fails with `Protocol` instead of looping forever.
- `TransferIdFactory::next` sanitizes the caller prefix instead of silently
  substituting a different id.
- The transfer-queue mutex recovers from poisoning instead of panicking every
  later caller.
- `DownloadSink` is async, so `.partial` writes and `fsync` no longer block a
  Tokio worker thread. `PartialFile` uses `tokio::fs` and the atomic rename is
  unchanged.
- Graph error bodies are capped at 4 KiB and only read for statuses that show
  the detail; the Graph base URL is validated once at construction and stored as
  a parsed `Url`; empty upload chunks are rejected before a request is built.
- OAuth error classification no longer matches dependency message strings; the
  update manifest override is debug-only.
- The queue's sign-out suppression set is capped so a long-lived process cannot
  grow it without bound.

Docs:

- `docs/UI_TASKS.md` and `docs/UI_PROGRESS.md` were removed as stale duplicates;
  `docs/PROGRESS.md` is the single implementation log.
- `docs/PLAN.md` now matches the shipped stack: 3 concurrent transfers,
  Retry-After handling instead of exponential backoff, no baked-in client id,
  `UpdateGateway`/`TaskSpawner`/`Timer`/`LocalFileStore` in the port list, and
  in-app updates no longer listed as a non-goal.

Run the verification block above after this review.
