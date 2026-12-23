# RunDrive — progress

Status: MVP implemented; architecture governance pass applied 2026-12-15;
Linux-only packaging, AUR pipeline, nightly builds, and update channels added
2026-12-19; dependencies refreshed to GPUI Kit 1.1.0 / official GPUI 0.3.0 on
2026-12-23.
No tagged release has been published yet.
Last updated: 2026-12-23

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
- [x] Phase 7: tray, settings, inline error surfaces, transfers screen, collapsible sidebar
- [x] Phase 8: manual Wayland verification with a real personal account
- [x] Post-MVP: in-app updates from the static GitHub release manifest
- [x] Architecture review: dead code/状态清理、模块拆分、门面收敛、文档去漂移
- [x] Governance 2026-12-15: single event path, single-drive contract, error-surface convergence, architecture fitness tests, release-pipeline fixes
- [x] Release 2026-12-19: removed Windows/macOS CI jobs, parallelized CI/release gates, added tar.gz/deb/rpm/Arch/AppImage packaging, and added AUR `rundrive-bin` publishing (`AUR_USERNAME`/`AUR_EMAIL`/`AUR_SSH_PRIVATE_KEY`)
- [x] Updates 2026-12-19: stable/nightly manifests with `self_update`, rolling `nightly` build/release workflow, and a persisted Stable/Nightly channel selector in Settings
- [x] Dependencies 2026-12-23: updated `gpui-kit` to 1.1.0 (official `gpui` 0.3.0), `sha2` to 0.11, tracing/toml_edit/tar patches, and aligned `oo7` with the GPUI async-std runtime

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
- Tray (`ksni`): show/focus and quit. Missing StatusNotifier host falls back to
  closing the window and quitting.
- In-app updates: static `latest.json` (stable + rolling `nightly` channel),
  SHA-256 verification, exact-version install, binary replacement, restart. No
  GitHub API, no credentials. Settings lets the user switch between Stable and
  Nightly; switching checks the target channel and can install a lower version.
- Nightly builds: daily gate on new `main` commits, injected
  `X.Y.Z-nightly.YYYYMMDD.RUN` version, rolling `nightly` pre-release with tar.gz
  archives and `latest.json`.
- Linux-only release pipeline: x86_64 + aarch64 tar.gz, `.deb`, `.rpm`, Arch
  `.pkg.tar.zst`, and AppImage; optional AUR `rundrive-bin` publish using the
  repository secrets `AUR_USERNAME`, `AUR_EMAIL`, and `AUR_SSH_PRIVATE_KEY`.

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
cargo check --workspace --all-targets --locked          # Finished
cargo clippy --workspace --all-targets --locked -D warnings  # Finished
RUSTDOCFLAGS='-D warnings' cargo doc --workspace --no-deps --locked  # Finished
cargo test --workspace --all-targets --locked           # 287 passed, 0 failed, 1 ignored
python3 -m unittest discover -s .github/packaging/tests -v  # 21 passed
cargo build -p rundrive --locked                        # Finished
ldd target/debug/rundrive | grep -i x11                  # no output
```

Test breakdown: app 10 (3 unit + 7 architecture), application 55 (3 unit +
18 queue + 34 use-case), domain 23 (9 unit + 14 integration), infrastructure
104 passed + 1 ignored, ui 95 (41 unit + 54 reducer); packaging scripts 21.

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
- The public client registration is compiled from `config/app.toml`; there is no
  runtime client-id override or user-facing registration step.
- The tray uses the freedesktop `folder` icon name, not a bundled asset.
- Pagination is button-driven: the virtualised table can call its delegate
  during the app entity's render, where a re-entrant `Entity::update` would
  borrow-conflict.
- Search filters loaded pages client-side; it does not query Graph.
- The `cx.on_window_closed` subscription is deliberately leaked so it outlives
  the startup closure; it is one small subscription.
- The update install path replaces the running binary, so a real packaged-archive
  install remains a manual check. No tag has been pushed, so the release
  workflow (checkout, packaging, manifest, digest verification) has not run
  end-to-end yet.
- AUR publishing uses the configured `AUR_USERNAME`, `AUR_EMAIL`, and
  `AUR_SSH_PRIVATE_KEY` repository secrets; it skips with a notice when the
  private key is empty. Optional `AUR_KNOWN_HOSTS` pins the host key; otherwise
  `ssh-keyscan` runs at publish time.
- AppImage bundles the binary, desktop file, and icon, but relies on the host
  Wayland/Vulkan/fontconfig stack (the same runtime dependencies as the
  packages); no bundled libraries are added.
- The `nightly.yml` schedule/manual workflow and channel-switch install path
  are covered by script/reducer tests (marker/gate, versioned manifest assets,
  archives-only packaging, manifest verification, state reducers) and local
  manifests, but no real `nightly` release or tagged stable release has been
  published yet. Nightly builds only provide tar.gz archives for the in-app
  updater, not deb/rpm/Arch packages.
- `cargo-deny` (advisories, licenses, duplicate versions) and `cargo-machete`
  (unused dependencies) are not wired into CI. Dependency hygiene is currently
  enforced by review plus the architecture test's explicit allowlists.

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
fn set_paused(&self, paused: bool);
fn queue_status(&self) -> TransferQueueStatus;
fn next_transfer_id(&self, prefix: &str) -> TransferId;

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

`AppServices::new(AppDependencies)` is the only constructor; `with_updater` and
`with_settings` attach the optional post-MVP ports. `sign_out` resets the queue
(cancelling queued/running work) before clearing credentials.

Events: `AppEvent::TransferUpdated { transfer }` upserts one row;
`AppEvent::TransferQueueChanged` triggers an authoritative `transfers()` refresh.
Session and drive transitions are returned directly by their use cases; there is
no second event copy. Signing out through `AppServices::sign_out()` is the only
supported teardown.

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
  maps `AUR_USERNAME`, `AUR_EMAIL`, and `AUR_SSH_PRIVATE_KEY` secrets and skips
  cleanly when the key is not configured.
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
- Tests: 21 packaging-script tests (shared metadata, manifest generation and
  verification, PKGBUILD, nightly marker/gate/version guards, AUR publish/SSH,
  install-tools checksums, archives-only and full package layouts, Nightly
  release upload/retention), application channel parsing/version tests,
  infrastructure channel/manifest/switch tests, TOML settings channel tests,
  and UI settings/update channel/generation reducer tests.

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
  new package/feature layout. `cargo fmt --all -- --check`, `cargo check`,
  `cargo clippy -D warnings`, `cargo doc -D warnings`, all workspace tests
  (including architecture), the 21 packaging tests, and the Wayland feature
  assertion pass locally.

## Next step

Push a real `v*` tag and exercise the release/update workflow end-to-end, then
add `cargo-deny`/`cargo-machete` once the license/duplicate policy is agreed.
Optional post-MVP polish: per-row ETA/speed, drag-and-drop upload, a custom tray
icon, desktop packaging polish, and a look at the deliberately leaked
`on_window_closed` subscription.
