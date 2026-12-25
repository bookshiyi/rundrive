# RunDrive — progress

Status: MVP shipped; sync engine S0 (read-only mirror) implemented and tested;
Linux-only packaging, AUR pipeline, nightly builds, and update channels added
2026-12-19; governance passes through 2026-12-24, Nightly AUR publishing on
2026-12-24, and a CPUI migration governance review on 2026-12-25.
**CPUI migration (merged to `main` in PR #10, 2026-12-25)**: the UI stack is
now CPUI 0.4.3 (Wayland and X11 on Linux; GPUI/GPUI Kit and ksni removed).
Implementation and automated verification are complete; the live smoke so far
covers the Wayland window render, tray registration, and D-Bus Quit, while the
remaining manual GUI checks are still pending (see
`docs/CPUI_MIGRATION_PLAN.md` Phase 4). No tagged release has been published
yet.
Last updated: 2026-12-26

This is the current status. The phase-by-phase TDD/change log is archived in
`docs/HISTORY.md`.

## Transfer progress and speed (2026-12-26)

- **Progress bar no longer stuck near zero:** added
  `Transfer::progress_fraction()` (unquantized `0.0..=1.0`) and the transfer row
  now renders that fraction instead of the whole-percent
  `progress_percent() as f64 / 100.0`; percentages below 10% keep one decimal
  (`format_progress_percent`), incomplete progress never rounds up to `100%`,
  and tiny nonzero progress shows `<0.1%`.
- **Smooth progress for simple uploads:** `GraphGateway` gained
  `upload_small_with_progress` with a default completion-reporting fallback.
  `GraphClient` streams the simple-PUT body in 64 KiB chunks (preserving
  `Content-Length` and the single-request body), reports cumulative bytes, and
  `UploadFile` throttles those reports into `TransferUpdated` events with a
  measured speed. A closed flag under the progress lock prevents late callbacks
  from emitting Running updates after Done/Failed/Cancelled.
- **Per-transfer speed:** `Transfer` carries `speed_bps` (`set_speed` while
  running, average retained on Done, cleared on rewind/fail/cancel).
  `RateMeter` in the transfer use cases smooths interval samples, handles
  zero/too-short intervals, slow sub-1 B/s transfers, and rewind resets;
  downloads, upload sessions, and streamed simple uploads all report speed.
- **UI overall/directional display:** transfers screen shows an overall panel
  (smooth progress bar with `Overall progress` accessible name, bytes, combined
  speed, and upload/download directional speeds) while running transfers exist;
  each row shows direction, percent, bytes done/total, and per-file speed (or
  the completed average). The status bar shows active directional speeds,
  overall speed, and overall percent. Overall aggregation covers Running
  transfers so queued uploads (whose size is unknown until opened) do not skew
  the total; directional speeds sum running transfers only.
- **Subagent review pass (2026-12-26):** an independent review of the diff found
  and we fixed: missing `Content-Length` on streamed simple uploads (plus a
  body/header wiremock assertion); potential late simple-upload progress events
  after terminal state; queued-transfer overall-progress asymmetry and
  `done > total` display; RateMeter rewind/zero-interval baseline issues;
  progress-percent boundary rounding; and the default
  `upload_small_with_progress` fallback not reporting completion. Added tests
  for late callbacks, partial-progress failure, streamed body integrity,
  sub-1 B/s/zero-interval rate samples, and percent boundaries.
- **New/updated tests:** `progress_fraction_keeps_sub_percent_progress`,
  `speed_is_set_only_while_running_and_cleared_when_progress_restarts_or_fails`,
  `download_progress_updates_carry_a_measured_speed`,
  `small_upload_emits_streamed_progress_and_speed`,
  `a_failed_simple_upload_keeps_partial_progress`,
  `a_late_simple_upload_progress_callback_cannot_resurrect_a_done_transfer`,
  `rate_meter_uses_average_then_smooths_interval_samples`,
  `rate_meter_restarts_when_progress_rewinds`,
  `rate_meter_handles_zero_intervals_and_slow_transfers`,
  `simple_upload_streams_body_and_reports_cumulative_progress`,
  `queue_aggregates_overall_progress_and_directional_speeds`,
  `speeds_are_human_readable`, `small_progress_percentages_keep_one_decimal`,
  `transfer_row_uses_smooth_progress_and_shows_per_file_speed`, and
  `transfers_screen_shows_overall_progress_and_directional_speeds`.
- **Verification:** fmt, check, clippy (`-D warnings`), doc (`-D warnings`), full
  workspace tests, and packaging tests passed (see Verification below).

## CPUI migration goal (merged; remaining manual GUI checks)

- [x] CPUI migration plan written: `docs/CPUI_MIGRATION_PLAN.md`; AGENTS.md and GOAL.md updated to the CPUI stack
- [x] Phase 0A: verified CPUI 0.4.3 integration notes (`docs/cpui-integration.md`) — probe compiled and 10 cpui-test tests passed; no URL API, file dialog/tray gaps documented
- [x] Phase 0B: UI behavior / 16-test parity checklist (`docs/CPUI_UI_PARITY_CHECKLIST.md`) — 69 behavior items, 16 GPUI tests mapped, 84 pure UI tests retained
- [x] Phase 1: dependencies + CPUI app shell + async bridge + tray + dialogs + theme
- [x] Phase 2: views and components rewritten for CPUI
- [x] Phase 3: CPUI tests, architecture/CI/packaging/docs
- [x] Phase 4 automated verification (fmt/check/clippy/doc/tests/packaging pass; live smoke recorded for Wayland signed-in shell render, tray SNI registration, and D-Bus Quit exit)
- [ ] Phase 4 remaining manual GUI checks (real portal save/open/new-folder dialogs, tray Show/reopen, close-with-tray lifecycle, live theme switch, and X11 live checks; dialogs/theme/transfer controls are covered by headless CPUI tests)

## Repository review pass (2026-12-25)

Full-repository audit (docs, architecture, dependencies/packaging/CI, sync/tests)
with subagents; landed fixes:

- **Sync safety:** the generation check now runs immediately after gate
  acquisition (before root creation/marker writes) and before every per-item
  durable failure write through a conditional `mark_failed_if_revision`;
  `sqlite` migrations heal a database claiming v5 with missing tables.
- **Duplication/hand-rolled code:** extracted `StagedWriter` + private-file and
  parent-fsync helpers shared by `PartialFile`/`ContainedPartialFile`;
  required explicit `DownloadSink::finish_new`; moved UTF-8-safe backup
  formatting/parsing into domain using `floor_char_boundary`; shared
  `truncate_chars`, URL validation, private-dir creation, path-containment helper
  and transfer failure/event helpers; BLAKE3 now uses `std::io::copy`;
  `Retry-After` HTTP dates use `httpdate`; sync transfer ids use the injected
  clock plus a sequence; the home directory is injected instead of read from
  the process environment; loopback parses the callback URL once; local file
  source opens before stat; UI ignores late update progress after a terminal
  state; `open::that_detached` is used for browser launch.
- **Dependencies/packaging:** `self_update` uses its `ureq` backend instead of a
  second `reqwest` major (dropping `reqwest 0.13` from the build graph) and the
  redundant `archive-tar` feature; `check-version.sh` now uses `tomllib` and
  derives workspace member names; `metadata.py` exposes `update-targets` for
  `version-archives.sh`; Nightly package step receives `RUNDRIVE_BUILD_VERSION`;
  packaging docs/env table and installed file locations updated.
- **Docs drift:** updated CPUI migration status (merged PR #10), current test
  counts, historical banners, sync schema/port/helper descriptions, clippy
  commands, `open::that_detached`, Nightly asset retention, update override
  semantics, `RUST_LOG` debug logging, and app-registration config keys.
- **Tests:** added domain backup-key round-trip, backup collision, conditional
  failure mark, v5-missing-tables repair, late update-progress, and metadata
  CLI tests.

Verification for this pass: fmt/check/clippy/doc/tests/packaging all pass;
502 tests passed, 1 ignored; packaging 39 passed; architecture 14 passed.

## CPUI Phase 3 support (2026-12-25)

- `crates/app/tests/architecture.rs` guards the CPUI boundary: the workspace
  pins `cpui`, `cpui-desktop`, and `cpui-test` to 0.4.3 and `Cargo.lock` locks
  the CPUI crate family to 0.4.3; only `crates/ui` declares CPUI crates (via
  `{ workspace = true }`), `app` keeps CPUI types behind the `rundrive_ui`
  launch entry, and every boundary allowlist checks shipped and dev/build/target
  dependency tables separately. The manifest scan catches renamed `package =`
  aliases and `[patch]`/`[replace]` entries, and forbids residual
  `gpui`/`gpui-kit`/`ksni` anywhere. The retired Wayland-only feature assertion
  is removed (CPUI supports Wayland and X11).
- Packaging tests pass (`python3 -m unittest discover -s
  .github/packaging/tests -v`). Architecture tests pass (`cargo test -p
  rundrive --test architecture --locked`).
- Per follow-up request on 2026-12-25, the separate third-party notice file
  and its packaging references were removed; packages ship `LICENSE` only.

## CPUI migration governance pass (2026-12-25)

Evidence-driven review across UI architecture, core layers, dependencies,
security/reliability, tests/CI/packaging, and docs. Landed fixes:

- **CPUI lifecycle:** startup uses `cpui::run` so window creation failures
  propagate instead of leaving a headless process; tray reopen refreshes the
  queue, reloads the current folder, re-runs the automatic update check, and
  retries only a failed restore; sign-out/close share transient dialog/draft
  cleanup and late dialog outcomes cannot move onboarding into `Error`; toolbar
  actions are disabled until a drive exists; toasts use unique keys; file dialog
  wildcard outcomes report failure instead of silent cancel; settings edits
  clear stale save errors; the app icon is decoded once; release notes open
  detached from the UI thread.
- **Sync/transfer safety:** sync downloads fsync staging before preserving the
  local file, re-check cancellation before durable commits, roll back a
  cancelled post-commit download, and use no-replace hard-link commit when no
  backup exists; overlapping sign-out barriers are reference-counted; user
  download partials use `create_new` + `0600` so planted symlinks are refused;
  the transfer queue pumps queued new-session jobs when a reset task releases
  its slot; SQLite sidecars/lock file are hardened after WAL setup, and the
  state lock now uses `std::fs::File::try_lock` (removed `libc` and the only
  unsafe block).
- **Trust boundary/ops:** upload-session URLs reject malformed/credentialed
  values; update manifests require HTTPS, a valid SHA-256 digest, validated
  asset/notes URLs, and re-validate the exact version on install (signature
  verification remains a documented gap); config/data/log directories are
  private (`0700`) with 7-day log retention; XDG failure exits nonzero.
- **Packaging/release:** packages add the X11 runtime libraries `libXcursor`
  and `libXi`; the desktop entry is `io.github.bookshiyi.rundrive.desktop` with
  matching `StartupWMClass`; `check-version.sh` verifies workspace versions in
  `Cargo.lock`; Nightly publishing is gated on the integrity workflow.
- **Fitness/tests/docs:** architecture tests added infrastructure dependency
  allowlists, CPUI-free state/pure-format source checks, CPUI-family pinning,
  and source scans for retired GPUI/ksni references; added regression tests for
  overlapping sign-out barriers, cancel-during-hash rollback, reset-slot
  pumping, partial symlink refusal, contained no-replace commit, private DB
  sidecars, upload URL validation, update digest/URL validation, sign-out
  cleanup, reopen refresh/update-check, no-drive toolbar disabling, and
  settings error clearing; packaging tests cover X11 runtime deps, desktop
  identity, and lockfile version checks. Docs updated for CPUI/X11 deps,
  desktop/app identity, sync parent contract, and historical snapshots.

## CPUI review-fix pass (2026-12-25)

- Fixed architecture fitness false negatives: `assert_only` checks shipped
  dependencies and dev/build/target tables against separate allowlists;
  `infrastructure_never_depends_on_the_ui` scans all dependency tables;
  `cpui-desktop`/`cpui-test` are forbidden outside `ui`; and the manifest scan
  resolves renamed `package =` aliases plus `[patch]`/`[replace]` entries.
- Synced build docs/CI/packaging with CPUI's Wayland+X11 Linux support:
  added `libx11-xcb-dev` to README/PLAN Ubuntu packages, removed
  Wayland-only wording from workflow comments and release notes, and clarified
  the Linux package layout paths in `INSTALL.txt`.
- Updated active status/docs to reflect CPUI implementation complete with
  automated verification passing while the remaining manual GUI checks (real
  portal dialogs, tray Show/reopen, close-with-tray, live theme switch, X11)
  stay pending; refreshed `docs/cpui-integration.md` with verified workspace
  zbus/ashpd runtime facts.
- Fixed UI review findings: Escape now clears the focused search field/filter
  (`search_escape_clears_the_query_and_filter_while_focused`); the file
  double-click test now injects a dialog `Chosen` result through a test-only
  backend seam and asserts the queued download; added upload multi-select,
  duplicate-download, valid new-folder create, blocked-install, and exact tray
  menu tests; transfer rows expose unique action/progress accessible names;
  hidden selected items under search are not downloadable; blank table clicks
  clear selection; close clears pending toasts; tray reopen refreshes the queue
  and retries only a failed session restore; stale GPUI comments removed.
- Checkpoint verification at this pass: fmt/check/clippy/doc/tests/packaging
  passed; 477 tests passed, 1 ignored; packaging 31 passed; architecture 11
  passed (superseded by the Verification section below).

## Checklist

- [x] Phase 0: Wayland-only `gpui-kit` spike; no X11 backend; file dialog API; `oo7` smoke test
- [x] Phase 1: workspace skeleton (`domain`, `application`, `infrastructure`, `ui`, `app`)
- [x] Phase 2: OAuth PKCE + loopback + token persistence + restore/sign-out
- [x] Phase 3: Graph drive/children/pagination + download/upload/create-folder + drive root item id
- [x] Phase 3.5: transfer queue (3 concurrent, rate-limit pause, cancel/retry/clear-finished)
- [x] Phase 4: remote browser UI (shell, breadcrumb, file table, refresh, pagination, search)
- [x] Phase 5: download UI with save dialog, progress, cancel/retry
- [x] Phase 6: upload UI (simple + upload session), file picker, progress, create folder
- [x] Phase 7: tray, settings, inline error surfaces, transfers screen, collapsible sidebar
- [x] Phase 8: manual Wayland verification with a real personal account
- [x] Post-MVP: in-app updates from the static GitHub release manifest
- [x] Architecture review: dead code/状态清理、模块拆分、门面收敛、文档去漂移
- [x] Governance 2026-12-15: single event path, single-drive contract, error-surface convergence, architecture fitness tests, release-pipeline fixes
- [x] Release 2026-12-19: removed Windows/macOS CI jobs, parallelized CI/release gates, added tar.gz/deb/rpm/Arch/AppImage packaging, and added AUR `rundrive-bin` publishing (`AUR_USERNAME`/`AUR_EMAIL`/`AUR_SSH_PRIVATE_KEY`)
- [x] Updates 2026-12-19: stable/nightly manifests with `self_update`, rolling `nightly` build/release workflow, and a persisted Stable/Nightly channel selector in Settings
- [x] Dependencies 2026-12-23: updated `gpui-kit` to 1.1.0 (official `gpui` 0.3.0), `sha2` to 0.11, tracing/toml_edit/tar patches, and aligned `oo7` with the GPUI async-std runtime
- [x] Governance 2026-12-23: sync baseline/resync/backup/cancel fixes, OAuth session epoch, queue-owned download reservations, UI rehydration, dead-code/schema cleanup, atomic writes, packaging/doc drift
- [x] Review fixes 2026-12-24: network cancellation, UI session generation, LocalFiles spawn_blocking, memoized planner paths, AUR host-key fail-closed
- [x] Release 2026-12-24: Nightly runs daily at UTC 00:00 and publishes `rundrive-nightly-bin` to AUR; stable `rundrive-bin` AUR publish remains tag-only (`v*`)
- [x] Sync S0: pure models/planner, Graph delta, SQLite state, read-only local mirror, overwrite backups
- [ ] Sync S0 real-account read-only rehearsal (requires explicit user approval; tests use fake Graph)
- [ ] Sync S1: local scan + guarded uploads
- [ ] Sync S2: bidirectional planner, conflicts, crash recovery
- [ ] Sync S3: inotify + Graph Socket.IO notifications + sync UI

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
  bounded busy auto-retry, cancel/retry/clear-finished. A rate-limited upload
  chunk is retried in place, so the session and its committed bytes survive.
- Settings: theme and update channel. The Microsoft registration is compiled into the binary
  from `config/app.toml`; users do not configure a client id.
- Tray (`cpui-desktop`): show/focus and quit. Missing StatusNotifier host falls back to
  closing the window and quitting.
- In-app updates: static `latest.json` (stable + rolling `nightly` channel),
  SHA-256 verification, exact-version install, binary replacement, restart. No
  GitHub API, no credentials. Settings lets the user switch between Stable and
  Nightly; switching checks the target channel and can install a lower version.
- Nightly builds: daily UTC 00:00 gate on new `main` commits (on the fixed
  `nightly` rolling pre-release), injected `X.Y.Z-nightly.YYYYMMDD.RUN` version,
  tar.gz archives, `latest.json`, and AUR `rundrive-nightly-bin` publishing
  using the repository secrets `AUR_USERNAME`, `AUR_EMAIL`,
  `AUR_SSH_PRIVATE_KEY`, and pinned host key `AUR_KNOWN_HOSTS`.
- Linux-only release pipeline: x86_64 + aarch64 tar.gz, `.deb`, `.rpm`, Arch
  `.pkg.tar.zst`, and AppImage; stable AUR `rundrive-bin` publishing runs only
  for pushed `v*` tags.
- Sync engine S0: Graph delta cursor + SQLite state, read-only remote→local
  mirror, parent-before-child directory creation, `.partial` downloads, local
  overwrite backups, remote deletion tombstones (no local delete), `410` rescan.
  The engine is wired into `AppServices` but is not yet started by the UI; no
  background sync or uploads are enabled.

## Workspace

```text
crates/domain          pure models and state machines; no serde/reqwest/tokio/cpui
crates/application     ports, use cases, transfer queue, AppServices facade
crates/infrastructure  Graph, OAuth, keyring, HTTP, filesystem, updates
crates/ui              CPUI views and pure reducers
crates/app             composition root and main()
```

Dependency rule: `ui -> application -> domain`,
`infrastructure -> application -> domain`, `app -> all`. Only `app` wires
concrete implementations.

UI module layout:

```text
crates/ui/src/app/{mod,session,browser,transfers,queue,settings,updates,plumbing}.rs
crates/ui/src/state/{mod,session,browser,queue,settings,update}.rs
crates/ui/src/views/{onboarding,shell,files,transfers,settings}.rs
crates/ui/src/components/{files_table,format,state_views}.rs
```

## Verification

```bash
cargo fmt --all -- --check                              # exit 0
cargo check --workspace --all-targets --locked          # Finished
cargo clippy --workspace --all-targets --locked -- -D warnings  # Finished
RUSTDOCFLAGS='-D warnings' cargo doc --workspace --no-deps --locked  # Finished
cargo test --workspace --all-targets --locked           # 517 passed, 0 failed, 1 ignored
python3 -m unittest discover -s .github/packaging/tests -v  # 39 passed
cargo build -p rundrive --locked                        # Finished
cargo tree -i cpui --locked                             # cpui 0.4.3 present
! cargo tree -i gpui --locked                           # gpui gone
```

Test breakdown: app 17 (3 unit + 14 architecture), application 126 (12 unit +
52 sync + 22 queue + 40 use-case), domain 52 (38 unit + 14 integration),
infrastructure 179 passed + 1 ignored (29 unit + 3 config + 14 filesystem + 54
graph + 5 loopback + 14 oauth + 10 settings + 5 stores + 6 sync_integration + 13
sync_local + 26 sync_store), ui 143 (89 unit + 54 reducer); packaging scripts
39. Total: 517 passed, 0 failed, 1 ignored.

Linux desktop (Wayland and X11 via CPUI):

```text
XDG_SESSION_TYPE=wayland
cargo tree -i cpui     # cpui 0.4.3 present (cpui-desktop/cpui-test)
cargo tree -i gpui     # package not found
timeout 8 ./target/debug/rundrive
# CPUI window created; see Phase 4 smoke note
```

CPUI live smoke (2026-12-25, Plasma Wayland): the window rendered the real
signed-in shell (sidebar, toolbar, file table with 21 items, status bar) at
1120x760. The tray registered as
`org.kde.StatusNotifierItem-<pid>-1` with tooltip `RunDrive` and menu
`Show RunDrive` / separator / `Quit`; invoking the D-Bus `Quit` menu event
exited with status 0. A second concurrent RunDrive instance logs the expected
sync-state flock warning and disables the sync engine; normal single-instance
runs are unaffected.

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
- CPUI renders on the CPU and needs no GPU driver; Linux builds use both the
  Wayland and X11 backends supported by CPUI.
- `cpui-test` is a dev-dependency; release builds do not include it.
- The public client registration is compiled from `config/app.toml`; there is no
  runtime client-id override or user-facing registration step.
- The tray and window icon use the embedded RunDrive PNG bitmap.
- Pagination is button-driven; CPUI's virtualised table has no built-in
  paging, so the explicit "Load more" action remains.
- Search filters loaded pages client-side; it does not query Graph.
- The CPUI file dialog reports `Unavailable` without an error detail string;
  RunDrive shows a generic "system file dialog is unavailable" banner.
- CPUI has no URL-opening API, so release notes use `open::that_detached` from
  the existing `open` crate.
- The update install path replaces the running binary, so a real packaged-archive
  install remains a manual check. No tag has been pushed, so the release
  workflow (checkout, packaging, manifest, digest verification) has not run
  end-to-end yet.
- AUR publishing uses the configured `AUR_USERNAME`, `AUR_EMAIL`,
  `AUR_SSH_PRIVATE_KEY`, and `AUR_KNOWN_HOSTS` repository secrets; it skips with
  a notice when the private key is empty. When a key is configured,
  `AUR_KNOWN_HOSTS` must pin the host key or the job fails closed; there is no
  `ssh-keyscan` fallback. Nightly publishes `rundrive-nightly-bin`; stable
  `rundrive-bin` publishes only from pushed `v*` tags.
- AppImage bundles the binary, desktop file, and icon, but relies on the host
  Wayland/X11/fontconfig stack (the same runtime dependencies as the packages);
  no bundled libraries are added.
- The `nightly.yml` schedule/manual workflow and channel-switch install path
  are covered by script/reducer tests (marker/gate, versioned manifest assets,
  archives-only packaging, manifest verification, state reducers) and local
  manifests, but no real `nightly` release or tagged stable release has been
  published yet. Nightly builds only provide tar.gz archives for the in-app
  updater (plus the `rundrive-nightly-bin` AUR PKGBUILD pointing at them), not
  deb/rpm/standalone Arch packages.
- `cargo-deny` (advisories, licenses, duplicate versions) and `cargo-machete`
  (unused dependencies) are not wired into CI. Dependency hygiene is currently
  enforced by review plus the architecture test's explicit allowlists.
- Governance follow-ups deliberately not taken in the 2026-12-25 pass:
  release signature verification (only HTTPS + SHA-256 manifest validation is
  enforced); GitHub Actions are tagged rather than SHA-pinned and runners use
  `ubuntu-latest`; the OAuth refresh mutex is still held across
  network/keyring calls; UI file filtering still runs per frame; a panicking
  background task can leave a UI status pending; the sync planner/store remain
  full-snapshot S0 implementations pending a 100k-item benchmark.
- CPUI is Apache-2.0 and ships a NOTICE file. The separate third-party notice
  file was removed from packaging on 2026-12-25 by explicit follow-up request;
  the CPUI redistribution/NOTICE obligation must be resolved before publishing
  the first tagged release (see `docs/cpui-integration.md` and
  `docs/CPUI_MIGRATION_PLAN.md`).

## AppServices API

```rust
// session and browsing
async fn sign_in(&self) -> AppResult<Account>;
async fn restore_session(&self) -> AppResult<Option<Account>>;
async fn sign_out(&self) -> AppResult<()>;
async fn load_drive(&self) -> AppResult<Drive>;
async fn list_folder(&self, request: ListChildrenRequest) -> AppResult<FolderPage>;
async fn refresh_folder(&self, folder_id: Option<ItemId>) -> AppResult<FolderPage>;
async fn create_folder(&self, parent_id: ItemId, name: ItemName) -> AppResult<DriveItem>;

// transfer queue
fn enqueue_download(&self, request: DownloadRequest) -> TransferId;
fn enqueue_upload(&self, request: UploadRequest) -> TransferId;
fn cancel_transfer(&self, id: &TransferId) -> bool;
fn retry_transfer(&self, id: &TransferId) -> bool;
fn clear_finished(&self) -> usize;
fn transfers(&self) -> Vec<Transfer>;
fn has_active_download(&self, destination: &LocalPath) -> bool;
fn set_paused(&self, paused: bool);
fn queue_status(&self) -> TransferQueueStatus;
fn next_transfer_id(&self, prefix: &str) -> TransferId;

// sync (optional port; S0, not started automatically)
async fn run_sync_once(&self, root_id: &ItemId, local_root: &Path) -> AppResult<SyncReport>;
fn cancel_sync(&self);

// updates and settings (optional ports)
async fn check_for_update(
    &self,
    channel: UpdateChannel,
    manual: bool,
) -> AppResult<Option<UpdateInfo>>;
async fn install_update(
    &self,
    channel: UpdateChannel,
    version: &str,
    progress: UpdateProgress,
) -> AppResult<InstallOutcome>;
fn restart_for_update(&self) -> AppResult<()>;
fn load_settings(&self) -> AppResult<AppSettings>;
fn save_settings(&self, settings: &AppSettings) -> AppResult<()>;
```

`AppServices::new(AppDependencies)` is the only constructor; `with_updater`,
`with_settings`, and `with_sync` attach the optional post-MVP ports. `sign_out`
holds the sync sign-out barrier (cancelling and waiting for an in-flight run),
then resets the queue before clearing credentials.

Events: `AppEvent::TransferUpdated { transfer }` upserts one row;
`AppEvent::TransferQueueChanged` triggers an authoritative `transfers()` refresh.
Session and drive transitions are returned directly by their use cases; there is
no second event copy. Signing out through `AppServices::sign_out()` is the only
supported teardown; it cancels and waits for an in-flight sync run.

## Historical change log (2026-12-14 → 2026-12-25)

> Archived snapshots: statements below describe the tree at the time of each
> pass (including the pre-CPUI GPUI/Wayland-only era). Current status is in the
> sections above; `docs/HISTORY.md` holds the earlier phase log.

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
  upstream message strings; the runtime update manifest override is debug-only
  (a compile-time override is still honored for the Stable manifest).
- The tray vocabulary lives in `app`; the duplicate UI enum/mapping is gone.
- `docs/UI_TASKS.md` and `docs/UI_PROGRESS.md` were removed as stale
  duplicates; current status is here, history is in `docs/HISTORY.md`.

## Governance pass (2026-12-15)

The second pass removed duplicate facts and latent failure modes rather than
adding layers. Behavior changes are limited to the queue active count, the
load-more retry, chunk retry, error surfaces, and stricter error classification.

- **One event path.** `AppEvent` now carries only transfer progress. `SignIn`,
  `RestoreSession`, `LoadDrive`, and `SignOut` no longer take an `EventSink`;
  the UI applies their return values. This deleted the duplicate `DriveLoaded`
  reduction, `BrowserState::load_in_flight`, and `is_load_in_flight_for`.
- **One drive, no phantom id.** `DriveId` and every request `drive_id` were
  removed. Graph always addresses `/me/drive`; `Drive` is root item id + quota.
  `create_upload_session` also lost its unused total-bytes parameter.
- **Minimal account state.** `Account` is id + display name. The constant
  account type/tenant and `DriveQuota.used` were removed; old `account.json`
  files still parse (serde ignores unknown fields).
- **One token owner.** Sign-in persists the current token *after* `/me`, so a
  rotation during the profile call cannot be overwritten by the stale token.
  `restore` returns `()` and the gateway persists rotation; sign-out serializes
  with refresh so a late exchange cannot resurrect the session.
- **One registration source.** The public client id and tenant live in
  `config/app.toml` and are embedded with `include_str!`; there is no runtime
  environment or user-config override, and users never register a Microsoft app.
- **One queue model.** `TransferSnapshot` was deleted; the queue returns the
  domain `Transfer` it already owns. `TransferState::is_active` now backs both
  `active_count` and `has_active_transfers`, so a failed row no longer counts as
  active forever in the sidebar.
- **One error surface.** Generic error toasts were removed. Session, folder,
  queue, settings, and update failures each have one in-place surface. A failed
  page append retries that page instead of refreshing the whole folder.
- **Reliability.** `PartialFile` has an explicit open/committed/aborted state;
  a second commit or a write after close is an error, not a silent success, and
  a rejected second commit preserves the committed state. A rate-limited upload
  chunk is retried in place (bounded, cancellation-aware) so the session and
  committed bytes survive. Sign-out stops auth and clears the service's secrets
  even when `account.json` is unreadable, drops late events for reset jobs, and
  keeps old tasks holding their concurrency slots until they finish. Requests
  are HTTPS-only.
  `invalid_client` and sibling registration errors are configuration errors,
  not sign-in loops.
- **Release pipeline.** The publish job now checks out the repo before running
  its own scripts; `verify_manifest.py` downloads each asset and checks its
  SHA-256 against the manifest; `package.sh` normalizes mtimes and gzip headers.
- **Fitness functions.** `crates/app/tests/architecture.rs` asserts crate
  dependency direction across normal and target tables, forbids test-only leaks
  of UI/infrastructure crates, scans every `gpui-kit` declaration for x11 or
  default features, and has a parser test for table/target manifest forms.
- **Dead code.** Removed `TransferQueue::cancel_all`, `Transfer::retry`,
  `TokenManager::expires_at`, `PartialFile::partial_path`,
  `FolderPage::has_more`, `AppPaths::cache_dir`, `BrowserState::select`,
  the duplicate `UpdateState::has_known_update`, cached `dirty`/`is_current`
  flags, the unreachable table empty-hint, and the dead theme-apply branch.
- Docs: PLAN now matches the code; HISTORY is chronological only; README no
  longer claims a published release; build dependencies match CI.

## Release pipeline 2026-12-19

- `build.yml` matrix is Linux-only: `x86_64-unknown-linux-gnu` and
  `aarch64-unknown-linux-gnu`; Windows/macOS experimental jobs were deleted.
- CI runs integrity and both debug builds in parallel; the release workflow runs
  integrity, tag verification, and release builds in parallel, then gates
  publishing on all three.
- `linux/package.sh` produces the portable tar.gz plus `.deb`, `.rpm`, Arch
  `.pkg.tar.zst`, and AppImage for each architecture. `linux/install-tools.sh`
  installs pinned nfpm 2.49.2 and appimagetool 1.9.1 with SHA-256 checks.
- `aur/gen_pkgbuild.py` generates `PKGBUILD` and `.SRCINFO` for `rundrive-bin`
  from the tar.gz hashes; `aur/publish.sh` pushes them to AUR. The `aur` job
  maps `AUR_USERNAME`, `AUR_EMAIL`, `AUR_SSH_PRIVATE_KEY`, and
  `AUR_KNOWN_HOSTS` secrets; it skips cleanly when the key is not configured and
  fails closed when the key is set without a pinned host key.
- Packaging script tests live in `.github/packaging/tests/test_packaging.py`
  and run in `integrity.yml`.

## Update channels and nightly (2026-12-19)

- `UpdateChannel` (Stable/Nightly) is an application model; `UpdateGateway`
  takes the channel and a `manual` flag for checks, and installs the exact
  version the user confirmed. `RUNDRIVE_BUILD_VERSION` injects nightly versions
  and determines the default build channel.
- `GitHubUpdater` resolves stable vs nightly manifests, rejects a manifest from
  the wrong channel, and prompts cross-channel switches on manual checks even
  when the target version is lower.
- Settings persists `update_channel` in `config.toml` alongside `theme`;
  changing and saving it clears stale update info, checks the target channel
  immediately, and blocks channel changes while an update is active.
- `nightly.yml` runs daily (and on manual dispatch), gates on new `main`
  commits via a marker in the `nightly` Release body, builds archives-only,
  publishes/verifies the rolling `nightly` Release, then marks the commit.
- Tests: 26 packaging-script tests (shared metadata including CLI args, manifest
  generation and verification, PKGBUILD, nightly marker/gate/version guards, AUR
  publish/SSH host-key pinning, install-tools checksums, archives-only and full
  package layouts, Nightly release upload/retention), application channel
  parsing/version tests,
  infrastructure channel/manifest/switch tests, TOML settings channel tests,
  and UI settings/update channel/generation reducer tests.

## Nightly AUR (2026-12-24)

- `nightly.yml` now runs at UTC 00:00 (`cron: "0 0 * * *"`), renames archives
  through `nightly/version-archives.sh`, publishes the rolling `nightly`
  pre-release, then publishes `rundrive-nightly-bin` to AUR from the same
  versioned tar.gz assets. The build-commit marker is written by a separate
  `mark` job only after both the GitHub Nightly Release and AUR succeed, so a
  failed AUR push does not suppress the next day's retry.
- `aur/gen_pkgbuild.py` derives package identity from the version: stable
  `X.Y.Z` -> `rundrive-bin` with `vX.Y.Z` source URLs; nightly
  `X.Y.Z-nightly.YYYYMMDD.RUN` -> `rundrive-nightly-bin` with Arch-valid
  `pkgver=X.Y.Z.nightly.YYYYMMDD.RUN` and versioned `nightly` tag asset URLs.
  `metadata.py` owns `AUR_NIGHTLY_PKGNAME`.
- `release.yml` still runs only on `v*` tags; its stable `rundrive-bin` AUR job
  publishes only when a `v*` tag is pushed.
- Tests: `GenPkgbuildTests.test_generates_nightly_pkgbuild_for_rolling_release`,
  `NightlyVersionArchivesTests.test_renames_unversioned_archives_once`,
  `test_missing_archive_fails`, `test_invalid_nightly_version_fails`; packaging
  suite 30 passed. No live AUR push was performed.

## Structural review fixes (2026-12-19)

- Update results now carry `UpdateChannel`; `UpdateInfo` owns the channel and
  `UpdateState` tracks a check generation. Stale results and results from a
  different channel are ignored, and `ChannelChanged` invalidates an in-flight
  check.
- `update_channel = None` again means “follow the build channel”: the UI stores
  no explicit override when the selected channel equals the build channel.
- Packaging metadata is centralized in `.github/packaging/metadata.py` for
  targets, dependencies, file layout and tarball file lists; nfpm config,
  AppImage layout, PKGBUILD and manifest scripts consume the same source.
- Nightly releases use versioned assets, keep the previous version as a grace
  period, and share `release/verify-url.sh` for post-publish verification.
- HTTP `User-Agent` uses the injected build version; `UpdateChannel::label`
  was removed from the application model in favor of UI labels; manifest
  overrides always validate the channel.
- Packaging/release scripts now have 21 tests covering full package layout with
  fake tools, AUR publish paths, SSH setup, install-tools checksum failure,
  Nightly new/existing release flows and manifest verification.
- Docs (`VERIFICATION.md`, `PLAN.md`, README, AGENTS, packaging README and
  GOAL) were synchronized with the new channels, Nightly, packaging and AUR
  behavior.

## Dependency refresh (2026-12-23)

- `gpui-kit` 1.1.0 now selects the official `gpui` 0.3.0 family through the
  retained `gpui-pre` feature; the existing UI code compiled unchanged.
- `oo7` now uses the `async-std` feature to match `gpui_platform_linux`.
  Keeping `oo7` on `tokio` enabled both `ashpd` runtimes and failed the build
  with "can't enable both async-io & tokio".
- Wayland-only CI now asserts `gpui_platform_linux` has `wayland` and no `x11`;
  `x11rb` / `x11-dl` remain absent from the dependency graph.
- Updated AGENTS, PLAN, gpui-kit integration notes, and VERIFICATION for the
  new package/feature layout. `cargo fmt --all --check`, `cargo check`,
  `cargo clippy --workspace --all-targets --locked -- -D warnings`,
  `RUSTDOCFLAGS='-D warnings' cargo doc --workspace --no-deps --locked`, all workspace tests
  (including architecture), the 21 packaging tests, and the Wayland feature
  assertion pass locally.

## Governance pass (2026-12-23)

A third evidence-driven governance pass reviewed the whole workspace and fixed
correctness/safety issues while removing duplicate state, dead fields, and
drift:

- **Sync overwrite baseline.** Upserts keep the last committed `downloaded_*`
  baseline across revision changes, so unchanged synced files no longer keep a
  `.pre-sync-*` backup on every remote update; a temporary rollback copy is
  removed after a successful conditional commit and restored on failure.
- **410 resync reconciliation.** A completed rescan tombstones live rows not
  seen (local files untouched), preventing stale rows from faulting duplicate
  paths after a deleted-and-recreated item. The `resync_pending` marker is
  durable, so an interrupted rescan restarts from a clear cursor and still
  reconciles. Schema bumped to v5 for the table shape cleanup (old v4
  databases migrate transparently). Covered in the store and engine tests.
- **Crash-backup recovery.** Only generated `.pre-sync-<timestamp>[-attempt]`
  names for the same item are considered, sorted numerically; unrelated
  prefixed siblings are never moved.
- **OAuth/session safety.** Sign-in and sign-out advance a session epoch; a
  late token exchange, account-save or refresh-token write is rejected
  (`complete_sign_in` saves account metadata and the refresh token together
  under the auth lock, serialized with sign-out). Queue download commits
  re-check cancellation, and sign-out cleanup failures are surfaced to the
  user with a dedicated status instead of only logged.
- **One download reservation owner.** Deleted the UI `PendingDownloads` mirror;
  `TransferQueue::has_active_download` is authoritative, survives window
  close/reopen, and the window rehydrates its queue view on session restore.
  Broadcast lag now resynchronizes the snapshot; update install checks the
  queue directly.
- **Stale account guard.** `DriveLoaded` carries the account id and is ignored
  if the session changed.
- **Queue lock scope.** Downstream event sinks are called after releasing the
  queue mutex.
- **Sync safety/robustness.** Deleted-folder descendants are skipped rather
  than faulted; `SyncEngine::cancel` bumps generation so a run waiting on the
  gate cannot miss cancellation; local root creation goes through
  `SyncLocalStore`; symlink rejection is centralized and applied to rename;
  per-item metadata failures mark the item failed instead of aborting the run;
  `.partial` cleanup survives a dropped `finish`.
- **Cleanup.** Removed duplicate `UserProfile` (use `Account`), dead sync
  model fields/helpers, unused UI table option/input field, unified SQLite
  schema migration, and shared an atomic unique-temp writer for settings and
  account JSON. Packaging metadata now owns the AUR package/repo/targets; the
  packaging test fake had dead duplicate code removed.
- **Docs.** Synchronized README AUR secrets, PLAN, SYNC_PLAN (local_root
  identity, schema, resync behavior), SYNC_ENGINE_RESEARCH status, and
  dependency/workspace manifests.
- **Fitness function.** The architecture test now also forbids direct
  `std::fs`/`tokio::fs` use (including grouped imports and ignoring comments)
  in `domain` and `application` source.
- **Independent review pass.** Addressed the reviewers' findings: exact
  generated backup-name matching, durable interrupted-rescan recovery, rollback
  retention for unchanged synced files, OAuth epoch/lock coverage through
  account+secret completion, queue retry destination conflict check, UI lag
  drain before snapshot and upload refresh from snapshot, manual update
  preflight failure visibility, `DriveLoadFailed` account guard, atomic write
  permissions/cleanup/fsync/parent-dir, legacy v4 schema test, and packaging
  metadata/known-hosts test coverage.

### Second review-fix pass (2026-12-24)

- **Cooperative network cancellation.** `CancelToken` is now wakeable without
  adding a runtime dependency to `application`; Graph delta, download,
  upload-session create/chunk/cancel and simple upload requests race against
  cancellation, and streamed bodies stop promptly. Metadata requests without a
  caller token remain bounded by HTTP timeouts.
- **UI session generation.** `UiSessionId` bumps on session transitions and
  tags drive results/failures and authoritative queue snapshots, rejecting
  stale same-account results after fast sign-out/re-sign-in.
- **LocalFiles off async workers.** Blocking cap-std operations move into
  `spawn_blocking` without holding the root cache mutex across awaits.
- **Planner memoization.** `plan_mirror` resolves parent chains once per item
  with iterative memoization; deep/shared trees avoid repeated walking while
  preserving fault/path/order semantics (1000-depth and guard-boundary tests).
- **AUR fail-closed host pinning.** `setup-ssh.sh` requires `AUR_KNOWN_HOSTS`
  and `StrictHostKeyChecking yes`; no `ssh-keyscan` fallback. `metadata.py`
  `tarball-files` accepts 0/1 optional arg.

Verification: `cargo fmt --all -- --check`, `cargo check --workspace
--all-targets --locked`, `cargo clippy --workspace --all-targets --locked --
-D warnings`, `cargo doc` with `-D warnings`, `cargo test --workspace
--all-targets --locked` (443 passed, 0 failed, 1 ignored), and the 26 packaging
script tests all pass.

Remaining known limitations: malformed delta items are still skipped with a
warning rather than persisted as per-item faults; generic `TransferUpdated`/
`Failed` UI events remain guarded only by signed-in state (drive results and
queue snapshots are session-tagged); the S0 planner still loads the full
snapshot per run; a few tiny cap-std file operations in
`ContainedPartialFile::finish` remain synchronous; metadata Graph methods
without caller tokens are timeout-bound; `cargo-deny`/`cargo-machete` and pinned
CI action SHAs remain follow-ups; no live-account rehearsal was run.

## Sync S0 (2026-12-17)

Implemented in `domain::sync`, `application::sync`, and `infrastructure::sync`:

- `DeltaToken`, `ContentHash`, `RemoteVersion`, `RemoteChange`, `DeltaPage`,
  `SyncItem`, `PendingDir`, `PendingFile`, `MirrorStep`, `PlanFault`.
- Pure `plan_mirror`: parent directories before files, one step per item,
  orphan/cycle/missing-name faults, root skipped.
- `SyncEngine::run_once`: single-flight guard (`Busy` on overlap), delta paging,
  cursor saved per page, `410` clears the cursor and rescans once, a page without
  a next/delta link is a protocol error, downloads are committed through
  `.partial` only after the byte count matches the delta size, conditional marks
  reject a row that changed during the download.
- Local overwrite safety: a file that differs from the last downloaded path,
  size, and full-precision mtime is renamed to `<name>.pre-sync-<timestamp>`
  immediately before the atomic commit; a stored BLAKE3 of the committed bytes
  catches an edit that preserves size and mtime. A failed download restores it
  and leaves the original at its path.
- Folder renames copy children to the new path even when their content revision
  is unchanged (the persisted `downloaded_path` participates in planning). S0
  leaves the old copy in place; it never moves or deletes local data.
- Remote deletes only set a tombstone; S0 never deletes a local file.
- A malformed delta item or paging link is skipped with a warning instead of
  stalling every future sync.
- A path whose parent resolves outside the sync root (for example through a
  symlinked folder) is rejected at every component before anything is created;
  a symlinked leaf folder is refused too.
- Duplicate target paths (corrupt state or a malformed response) fault both
  rows instead of letting one item overwrite another.
- `SqliteSyncStore`: WAL, schema version 5 (v1→v5 migration), account/root/local_root
  identity reset, `flock` single-process guard, upsert/tombstone, revision-preserving
  downloaded state, conditional marks, one writer connection behind
  `spawn_blocking`.
- `LocalFiles` implements `SyncLocalStore` through `cap-std` `Dir` handles:
  every sync path is relative to the canonical root and resolved with
  `openat2(RESOLVE_BENEATH)` on Linux, closing the parent-symlink TOCTOU.
- `ContainedPartialFile` stages and renames through the same directory handle.
- `TokioRunGate` serializes runs; `sign_out` cancels and waits for the in-flight
  run to leave the gate before clearing credentials.
- `GraphClient::delta`: no `$select` (delta must return the deleted facet,
  `parentReference`, and file hashes), `$top=200`, trusted-link check, `410`
  maps to `AppError::ResyncRequired`.
- `AppServices::with_sync`, `run_sync_once`, `cancel_sync`; the composition root
  wires `SqliteSyncStore` + `SyncEngine` but does not start a background task.

New tests: `application/tests/sync_engine.rs` (33), domain sync tests,
`infrastructure/tests/graph_client.rs` (48 total, 12 delta),
`infrastructure/tests/sync_store.rs` (24, including v0/v1/v2/v3/v4→v5 migration, non-UTF-8 identity
reset, `flock`, parent preservation, oversized-size skip, corrupt-row skip,
private permissions),
`infrastructure/tests/sync_local.rs` (10, including O_NOFOLLOW, BLAKE3, and root
handle caching),
`infrastructure/tests/sync_integration.rs` (6, including depth-1/depth-2 symlink
escape, leaf-symlink replacement, in-root symlink parent, and staging-name collision).

S0 limitations to address next:

- The planner loads every row into memory; measure at 100k items before S1.
- The mirror runs sequentially and is capped at 1000 steps per run.
- Symlinked files at a destination are replaced (the link is not followed), but
  other special files are not specially handled.
- A malformed delta item is skipped with a log warning rather than persisted as
  a per-item `last_error`.
- A corrupt SQLite row is skipped with a warning; the skipped row is not repaired
  automatically.
- A crash between the backup rename and the atomic commit is recovered on the
  next attempt: if the destination is missing, the newest sibling
  `.pre-sync-*` is restored before retrying.
- The state database is opened eagerly at startup. RunDrive's own `flock` fails
  fast; an external SQLite writer can still delay the open by the 5 s busy
  timeout.
- `-wal`/`-shm` are chmod'ed 0600 best-effort on open; a sidecar created later
  relies on the 0700 directory.
- `cap-std` uses `openat2(RESOLVE_BENEATH)` on Linux 5.6+; older kernels fall
  back to a userspace component walk (not atomic against a same-directory
  racer). Existing symlink components (including in-root aliases) are refused
  before writes, but a concurrent swap after the check remains a residual
  race; cap-std still prevents escaping the root. Root `Dir` handles are cached
  per process, so a later path swap cannot redirect sync IO.
- A 404 is retried up to 3 times, then the row is tombstoned (the local file is
  kept); a later delta upsert revives it.
- A top-level non-array `value` is a protocol error (cursor not advanced);
  genuinely invalid JSON still fails the page. Per-item malformed
  `mtime`/`cTag`/`file`/`parentReference` values are tolerated/skipped.
- The UI/trigger is still missing, so the engine is only reachable through
  `AppServices::run_sync_once` and tests.
- No local watcher, no Socket.IO notifications, no sync UI, no background task.
- No uploads and no local deletion propagation yet.
- A live-account rehearsal has not been run; all automated tests use fake Graph
  and temporary directories.
- Sign-out is guarded by a held `SyncSignOutGuard` (reference-counted for
  overlapping barriers); a run started before it is cancelled and re-checks
  cancellation before each durable commit, and the gate still waits for the run
  to leave before credentials are cleared.

## Sync review passes (2026-12-17)

Independent read-only reviews of S0 found and we fixed:

- a short/truncated body could be committed as the current revision — the
  engine now compares the written byte count with the delta size and aborts;
- a symlinked folder could create directories outside the root before the
  containment check — every component is now checked with `symlink_metadata`
  before creation, for any depth and for the leaf;
- a locally edited file was moved aside before the network transfer — the
  staging file is now written first, the backup is made immediately before the
  atomic commit, and a failed commit restores it;
- folder renames left the new directory empty — `downloaded_path` is persisted
  and part of the pending decision;
- a missing `parentReference` was guessed into the root and two rows could
  share a path — a missing parent is now an orphan fault and duplicate target
  paths fault both rows;
- overlapping runs could race — `run_once` is single-flight and returns `Busy`;
- a malformed delta item or paging link stalled all future syncs — malformed
  items/links are skipped with a warning and the page continues;
- a corrupt sync database prevented the whole app from starting — the
  composition root now disables the engine and keeps the browser running;
- a second process could race the same state/root — the state database now takes
  an exclusive `flock`;
- an account or sync-root change could reuse the old delta cursor/rows — the
  identity is persisted in `meta` and a change clears items/cursor;
- a non-empty directory could be mirrored by accident — a dedicated
  `.rundrive-sync:root` marker is required;
- a numeric-string delta size failed JSON decode — it is accepted; a
  `deleted: false` facet no longer tombstones a live item; each delta item is
  parsed independently (a non-array top-level `value` was later made a
  protocol error);
- a successful response body was unbounded and a decode error could echo a
  pre-auth URL — responses are capped at 8 MiB and decoded without the URL;
- a 404 on a persisted delta cursor could wedge forever — it maps to
  `ResyncRequired`;
- a CJK name over 255 UTF-8 bytes downloaded fully then failed at rename — the
  planner faults such names before any bytes are transferred;
- the local root was not part of the identity — `account_id`, `root_id`, and the
  canonical `local_root` are all in `meta`;
- a post-commit hash failure could leave the engine's own output to be backed up
  every run — the new copy is removed and re-downloaded;
- `/`, `$HOME`, relative paths, and `..` roots are refused;
- a hash/decode/trusted-link edge case could expose a pre-auth URL or read
  through a leaf symlink — `O_NOFOLLOW` and URL-free decode errors are used;
- v2→v4 migration missed `not_found_count` — fixed and tested with v0/v1/v2/v3
  fixtures;
- identity ignored a changed canonical local root — fixed and tested;
- `$HOME` was not actually refused and IO used the raw root — canonical root is
  now used for all operations and home/root are refused;
- sign-out could release the gate before credentials were cleared — a held
  `SyncSignOutGuard` now covers the whole sign-out, and a generation check runs
  before every page commit, download commit, and per-item durable write;
- repair downloads bypassed `max_steps` and a file replacing a synced folder
  aborted the run — repairs share the step budget and type conflicts are
  per-item failures;
- a post-commit hash failure left the backup orphaned — the backup is restored
  at the original path;
- a non-array top-level delta `value` advanced the cursor silently — it is now
  a protocol error;
- malformed per-item `mtime`/`cTag`/`file`/`parentReference` are parsed
  leniently or skipped per item;
- `ContainedPartialFile` now fsyncs the directory after rename.
- a remote item whose name looked like a staging file could be truncated by a
  later download — sync staging names now contain `:` (forbidden in OneDrive
  names) and such remote names are faulted;
- a 404 is retried three times and then tombstoned without deleting the local
  file; a later delta upsert revives it;
- a same-size, same-second local edit could be overwritten without a backup —
  mtime comparison is full precision;
- a locally deleted file/folder was never restored — current rows are stat'ed
  and repaired;
- a post-commit size mismatch could be marked current — the committed file is
  checked again and removed/restored on mismatch;
- a `finish` failure after the backup rename had no test — restore is tested;
- a repeated delta cursor could re-apply the same page 100k times — now a
  protocol error;
- malformed delta items/links and an HTTP-date `Retry-After` are handled;
- trusted links reject userinfo, paths outside the configured Graph base, and
  prefix lookalikes such as `/v1.0evil`;
- the state DB (and WAL/SHM sidecars) and its directory are created private
  (0600/0700), and mtime is set with `O_NOFOLLOW`.

## Next step

S0.5: add a minimal sync surface (choose a local root, preview the planned
steps, start one read-only pass) and run a read-only rehearsal against the real
account only after the user explicitly approves it. Then S1 local uploads.
Push a real `v*` tag and exercise the release/update workflow end-to-end, then
add `cargo-deny`/`cargo-machete` once the license/duplicate policy is agreed.
Optional post-MVP polish: per-row ETA/speed, drag-and-drop upload, a custom tray
icon, and desktop packaging polish.
