# RunDrive CPUI migration plan

Status: implementation and automated verification complete; merged to `main`
in PR #10 (2026-12-25); manual GUI checklist partially recorded — see Phase 4
status below
Branch: `cpui-migration` (merged)
Owner: bookshiyi
Started: 2026-12-25

## Goal

Replace **GPUI Kit / GPUI** with **CPUI 0.4.x** as RunDrive's only UI framework,
preserving every shipped RunDrive behavior while keeping the existing layered
architecture and automated test coverage.

This was the development goal for the migration branch; it is merged and kept
as the implementation record. Each phase below was a checkpoint; update this
file and `docs/PROGRESS.md` when a phase lands.

### Definition of done

1. No `gpui`, `gpui-kit`, or GPUI-specific types remain in `Cargo.toml`,
   `Cargo.lock`, `crates/ui`, `crates/app`, tests, CI, or packaging.
2. RunDrive builds and runs on Linux with CPUI 0.4.x (`cpui`, and the official
   optional crates needed by the app). Wayland and X11 are both supported;
   the pre-migration Wayland-only constraint was relaxed.
3. All shipped user-facing behavior is preserved:
   - onboarding / Microsoft sign-in / quit;
   - file browser: navigation, breadcrumb, search, pagination, refresh,
     empty/loading/error states, selection;
   - download with save dialog, upload with file picker, create-folder dialog;
   - transfer queue: progress, pause/resume, cancel, retry, clear finished;
   - tray: show/focus, quit, close-window lifecycle matching the old app;
   - settings: account, theme (system/light/dark), update channel, updates,
     sign-out, release notes, about;
   - in-window notifications/toasts and session/queue banners;
   - in-app updater and release manifest behavior unchanged.
4. Existing pure UI state/reducer code and its tests remain intact; the 16
   GPUI smoke tests are replaced by CPUI headless smoke tests with equivalent
   assertions.
5. `cargo fmt --all`, `cargo check --workspace --all-targets --locked`,
   `cargo clippy --workspace --all-targets --locked -- -D warnings`,
   `cargo doc --workspace --no-deps --locked`, `cargo test --workspace
   --all-targets --locked`, and the packaging Python tests pass.
6. Architecture fitness tests enforce the new boundary (CPUI only in `ui`, no
   GPUI anywhere), packaging and CI match CPUI's Linux dependencies, and docs
   describe CPUI rather than GPUI.
7. A manual GUI smoke check is recorded in `docs/VERIFICATION.md` and
   `docs/PROGRESS.md` (window renders, sign-in flow visible, tray, dialogs,
   navigation, transfer controls, theme switch).
   **Status (2026-12-25): partially recorded.** Recorded so far: Wayland window
   render of the signed-in shell, tray StatusNotifierItem registration, and
   clean D-Bus `Quit`. Still pending manual verification: real portal dialogs
   (save/open/new-folder), tray Show/reopen, close-window-with-tray behavior,
   live theme switching, and X11 live checks. Do not mark the full manual GUI
   checklist complete until those are exercised.

### Explicit non-goals

- No product scope changes (still single personal OneDrive account, Graph
  v1.0, no FUSE, no autostart, no multi-account, no business/SharePoint).
- No redesign of the UI beyond what CPUI widgets require. Keep labels, layout
  intent, and behavior recognizable.
- Do not migrate sync engine phases S1–S3 in this branch.
- Do not rewrite domain/application/infrastructure business logic.
- Do not add pixel-snapshot tests as the default; use role/name/state assertions
  like the current suite.

## Key decisions

### UI framework

- Workspace dependency: `cpui = "0.4.3"`, `cpui-desktop = "0.4.3"` for the
  tray (its `SingleInstance` helper is available but not enabled yet), and
  dev-dependency `cpui-test = "0.4.3"`.
- Commit `Cargo.lock`; stay on the 0.4.x line for this migration and keep
  CPUI API usage localized in `crates/ui`.
- Remove `gpui-kit` entirely. Remove `ksni` once the tray is on
  `cpui-desktop` (preferred); keep no dead fallback dependency.
- Remove `gpui`/GPUI Kit-specific profile/docs/tests. Keep `oo7` runtime
  compatibility under review (CPUI's zbus/accesskit and `oo7` must not enable
  conflicting async runtimes).

### Architecture target

```text
crates/ui
  lib.rs                 CPUI entry point / re-exports
  theme.rs               ThemeChoice -> cpui::Appearance
  app/
    mod.rs               RunDriveApp implements cpui::App; owns UiState + backend
    plumbing.rs          Tokio TaskSpawner -> UiAction channel + cpui::Waker
    session.rs           session/auth actions
    browser.rs           drive/folder/navigation actions
    transfers.rs         transfer/dialog actions
    queue.rs             queue actions
    settings.rs          theme/settings/update-channel actions
    updates.rs           update check/install actions
  state/                 unchanged pure reducers (no CPUI imports)
  views/                 immediate-mode drawing functions using cpui::Ui
  components/            reusable CPUI drawing helpers / table formatting
crates/app
  main.rs                build services/runtime, call rundrive_ui::run(...)
  tray handling moves into ui (cpui-desktop tray needs the CPUI event loop)
```

- `domain` and `application` must not depend on CPUI.
- `infrastructure` must not depend on CPUI or `rundrive-ui`.
- `ui` may depend on `rundrive-application`, `rundrive-domain`, `chrono`,
  `tracing`, `tokio`, `cpui`, `cpui-desktop`, and `open` (CPUI has no URL
  opener API); no infrastructure crates.
- `app` remains the only composition root. CPUI runtime calls live behind a
  small `rundrive_ui` launch entry point so `app` does not need UI framework
  types beyond that entry point (or, if `cpui::Options` is needed there, add
  `cpui` to `app` and update the architecture test explicitly).
- Immediate mode mapping:
  - `RunDriveApp` owns `UiState`, `UiEnvironment`, optional `Backend`.
  - `ui(&mut self, ui: &mut cpui::Ui<'_>)` drains pending `UiAction`s, applies
    the pure reducer, and draws the active screen directly from state.
  - Async work still runs through the existing `TaskSpawner`; results go over a
    channel and call a stored `cpui::Waker`. No Tokio runtime inside CPUI.
  - Headless tests use `RunDriveApp` with `backend: None` or the CPUI harness.

### Linux / packaging decision

- CPUI supports both Wayland and X11 on Linux. RunDrive no longer enforces
  Wayland-only or "no X11 libraries".
- Update CI and packaging to CPUI's actual Linux requirements (including
  `libX11`, `libxcb`, `libxkbcommon-x11`, `libwayland-client` as confirmed by
  the CPUI build/package docs); remove Vulkan/GPUI-only requirements if they are
  no longer needed. Verify whether dev headers are required to compile.
- Keep `xdg-desktop-portal` for file dialogs.
- Distribution ships the project `LICENSE`; the separate third-party notice
  file was removed on 2026-12-25 per follow-up request. Review CPUI's
  Apache-2.0 redistribution/NOTICE obligations before publishing a release.

## Phase plan and subagent assignments

Work happened on the `cpui-migration` branch (now merged). Read this plan as
the migration record and update `docs/PROGRESS.md` with what changed and
verified.

### Phase 0 — API inventory and parity checklist (parallel, docs only)

**0A — CPUI integration notes**

- Inspect CPUI 0.4.3 crate sources/docs (prefer vendored cargo registry sources
  after `cargo fetch`/temporary probe; do not guess APIs).
- Write `docs/cpui-integration.md` covering verified, runnable snippets for:
  - `App` trait, `Options`, `run` vs `run_in_background`, `AppControl`,
    `Window`, `Ui`;
  - `Waker` and background-thread wakeups;
  - `FileDialog` save/open/multi-select, cancellation and errors;
  - `Table` single/multi-selection, double-click, keyboard, row rendering;
  - `Dialog`/`AlertDialog`/text input submit/escape/focus behavior;
  - Toast/in-window notifications;
  - `cpui-desktop` `Tray` lifecycle, showing/reopening/hiding a window on
    Wayland/X11, and quit handling;
  - `cpui_test::Harness` widget roles/names, click/type/keyboard helpers;
  - theme/appearance (`System`/`Light`/`Dark`) and how to set at runtime;
  - opening external URLs (release notes), icons/assets, accessibility labels.
- Verify a minimal CPUI app compiles and a minimal `cpui-test` harness test
  runs in a temporary project or temporary test, and record exact dependency
  versions/features.
- Do not edit application source files in this phase.

**0B — UI behavior and test parity checklist**

- Read the current views/app/state and the 16 `#[gpui_kit::test]` smoke tests.
- Write `docs/CPUI_UI_PARITY_CHECKLIST.md` mapping every screen/control/state
  and each existing GPUI smoke test to its required CPUI behavior and planned
  role/name/state assertion.
- List any CPUI gaps or risky interactions that the implementation subagents
  must handle (especially tray/window lifecycle, save/open dialogs, table
  selection/double-click, notifications, update install flow).
- Do not edit application source files in this phase.

### Phase 1 — Dependencies, CPUI app shell, async bridge, tray, theme

- Update workspace and crate manifests:
  - remove `gpui-kit` (workspace, `ui`, `app`);
  - add `cpui`, `cpui-desktop`, `cpui-test` at the verified 0.4.3 versions;
  - remove `ksni` if no longer used; remove Vulkan-only packaging assumptions
    later in Phase 3.
- Rewrite `crates/ui/src/lib.rs`, `theme.rs`, `app/mod.rs`, `app/plumbing.rs`
  and the other `app/*.rs` modules for CPUI:
  - `RunDriveApp` implements `cpui::App` and keeps `UiState` + existing action
    methods;
  - async forwarding uses channel + `cpui::Waker`, no GPUI types;
  - theme choice maps to `cpui::Appearance`;
  - dialogs (save download, upload picker, new folder) use CPUI FileDialog and
    Dialog APIs;
  - notifications use CPUI Toast or equivalent;
  - tray uses `cpui-desktop::Tray` with equivalent Show/Quit and window-close
    lifecycle; if CPUI requires `run_in_background`/a wrapper, implement it
    cleanly and document the choice in `docs/cpui-integration.md`.
- Rewrite `crates/app/src/main.rs` to build services/runtime and launch the
  CPUI app; remove `crates/app/src/tray.rs` if the tray moved to `ui`.
- Keep the app compiling as far as possible; coordinate with Phase 2 on the
  view function signatures.

### Phase 2 — Views and components rewrite

- Rewrite `crates/ui/src/components/{state_views,files_table}.rs` and
  `crates/ui/src/views/{onboarding,files,shell,transfers,settings}.rs` using
  CPUI widgets and immediate-mode patterns.
- Preserve:
  - all visible text/labels and empty/loading/error/retry states;
  - sidebar expanded/collapsed behavior and navigation (My files, Transfers,
    Settings via account);
  - toolbar actions, breadcrumb, search field, pagination/load-more;
  - transfer row progress/state/actions and queue controls;
  - settings cards, theme buttons, update channel buttons, update progress,
    sign-out, release notes link, about text;
  - accessibility names/roles needed by CPUI tests.
- Add local CPUI-specific drawing helpers rather than leaking CPUI types into
  state/application layers.
- Update state tests only if a public state type genuinely must change; prefer
  keeping the reducer untouched.

### Phase 3 — Tests, architecture fitness, CI, packaging, docs

- Replace the 16 `#[gpui_kit::test]` tests in `crates/ui/src/app/mod.rs` with
  CPUI headless tests (`cpui-test` or a local harness/offscreen helper). Keep
  equivalent coverage: onboarding without backend, settings update states,
  shell expanded/collapsed, onboarding client-id secrecy, settings errors/notes,
  message/queue banners, sidebar menu, sidebar toggle, transfers/settings
  render, update failure, file table rows.
- Update `crates/app/tests/architecture.rs`:
  - allowed dependencies become CPUI equivalents (no `gpui-kit`, no `ksni`);
  - remove GPUI Wayland-only feature test; add CPUI dependency boundary test and
    ensure no GPUI references remain.
- Update `.github/workflows/{ci,build,integrity,nightly,release}.yml` and
  packaging scripts/tests:
  - remove GPUI Wayland-only cargo tree assertion;
  - update Linux build/runtime dependencies for CPUI (verify actual needs,
    including X11/xcb/xkbcommon-x11 and Wayland);
  - remove Vulkan dependency if CPUI no longer needs it; update
    `.github/packaging/metadata.py` and `test_packaging.py`;
  - keep the project `LICENSE` in distribution (the separate third-party
    notice file was removed on 2026-12-25 per follow-up request).
- Update docs:
  - replace `docs/gpui-kit-integration.md` with `docs/cpui-integration.md`
    and remove stale GPUI links;
  - update `AGENTS.md`, `GOAL.md`, `docs/PLAN.md`, `docs/VERIFICATION.md`,
    `README.md`, `docs/PROGRESS.md` (keep `HISTORY.md` as historical archive);
  - record the CPUI decision and Wayland-only relaxation.
- Run the full verification matrix and document results.

### Phase 4 — Final audit and live smoke check

**Status (2026-12-25):** implementation and automated verification are complete:
the workspace builds and the automated suite (including architecture and
packaging tests) passes, and `cargo tree` shows CPUI 0.4.3 with no GPUI. The
live smoke recorded so far covers the Plasma Wayland window render of the real
signed-in shell, tray SNI registration, and D-Bus `Quit` exiting cleanly. Still
pending manual verification: real portal file dialogs (save/open/new-folder),
tray `Show RunDrive` reopening/focusing a closed window, close-window-with-tray
lifecycle, live theme switching (System/Light/Dark), and live X11 checks.

- `grep` audit for any remaining `gpui`/`gpui-kit` references in active source,
  manifests, CI, packaging, or docs (historical archive excepted).
- Build in a clean-ish environment and check `cargo tree` includes `cpui` and
  not `gpui`; check the binary starts and creates a window where a display is
  available.
- Manual verification checklist: onboarding, navigation/breadcrumb/search,
  download save dialog, upload picker, new folder dialog, transfer controls,
  settings/theme/update UI, tray show/quit, close-window behavior.
- Update `docs/PROGRESS.md` with test names/counts, manual notes, and any
  remaining follow-up.

## Risks and watch items

- CPUI is 0.4.x and moves quickly: pin the version, read its vendored sources,
  avoid relying on undocumented behavior, and keep API-specific code isolated
  in `crates/ui`.
- CPUI tray/window lifecycle differs from GPUI: verify close-with-tray,
  reopen/focus on Wayland and X11, and quit cleanup before polishing.
- Wayland/X11 support is intentional; do not reintroduce Wayland-only CI
  assertions unless the product decision changes again.
- File dialogs use portal/zenity/kdialog; preserve error reporting when a
  dialog fails or is cancelled.
- Immediate-mode redraws depend on `Waker`; ensure background results always
  wake the UI and are drained on `ui`/`update` without lost actions.
- Keep the user's real OneDrive data safe: no logging of contents/tokens/auth
  codes and no live account required for automated tests.
