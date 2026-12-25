# GOAL: RunDrive

Status: MVP shipped on CPUI 0.4.x (Wayland and X11 supported); CPUI migration
implementation and automated verification complete, remaining manual GUI checks
tracked in `docs/CPUI_MIGRATION_PLAN.md`; sync engine S0 implemented and tested;
S0.5 UI trigger is next
Owner: bookshiyi
Last updated: 2026-12-25

## Completed engineering goal (CPUI migration, merged to `main` 2026-12-25)

The GPUI Kit / GPUI UI stack has been replaced with **CPUI 0.4.x** while keeping
product scope, architecture boundaries, behavior, and test coverage. The
authoritative plan is [`docs/CPUI_MIGRATION_PLAN.md`](docs/CPUI_MIGRATION_PLAN.md);
Linux desktop support now follows CPUI's supported backends (Wayland and X11).
Implementation and automated verification are complete; the recorded live smoke
covers the Wayland window render, tray registration, and D-Bus Quit, while the
remaining manual GUI checklist items are still pending.

## One-line goal

Ship a Linux desktop client (CPUI; Wayland and X11 supported) for a **single personal Microsoft OneDrive
account** that browses the remote drive, transfers files on demand, and keeps a
local folder in sync through a **safe, independently developed Rust sync engine**.

## Phase 1 — MVP (Plan C), shipped

The original MVP is complete and remains the product baseline:

- Personal OneDrive only (`consumers` authority, `Files.ReadWrite offline_access User.Read`).
- Single account.
- Remote file browser: root, folder navigation, breadcrumb, paginated children,
  refresh, loading/error states, file/folder metadata.
- On-demand download to a chosen path, `.partial` then atomic rename, progress,
  cancel, retry.
- On-demand upload: simple PUT for small files, resumable upload session for large
  files, progress, cancel, retry, create folder.
- Transfer queue: bounded concurrency, rate-limit pause, cancel/retry/clear.
- Tray icon, settings, theme, in-app updates from the static release manifest.
- Linux desktop via CPUI; both Wayland and X11 are supported. No autostart.

MVP definition of done is recorded in `docs/PROGRESS.md` and `docs/VERIFICATION.md`.

## Verification log

- 2026-12-14: the public client registration was configured for the build,
  Microsoft sign-in was completed, and root browsing was confirmed.
- 2026-12-14: tray StatusNotifierItem registered; `Activate` kept the process
  alive; DBusMenu `Quit` exited cleanly on Plasma 6 Wayland.
- 2026-12-14 (historical): automated suite 260 passed, 0 failed, 1 ignored; build succeeds;
  binary had no X11 library dependency at that time (Wayland-only; superseded
  by the CPUI migration, which supports Wayland and X11).
- 2026-12-14: user exercised download, small upload, large upload, create folder,
  restart/session restore, and sign-out; reported no major issues.
- 2026-12-14: GUI client-id surfaces removed; sidebar menu reduced to My files +
  Transfers; sidebar Sign out and Quit removed; account/avatar opens Settings;
  sidebar expansion/collapse and RunDrive rename verified.
- 2026-12-14: in-app updates landed as a follow-up PR (static release manifest,
  SHA-256 verification, binary replacement, restart) together with the CI,
  packaging, and release workflows.
- 2026-12-15: architecture review refactor: `app`/`state` module split, unified
  queue status, `AppDependencies`, dead domain metadata removal, async download
  sink, and docs consolidation.
- 2026-12-15: governance pass: single event path, single-drive contract, queue
  active-count and load-more fixes, in-place chunk retry, explicit partial-file
  state, one error surface, release-pipeline fixes, and architecture fitness
  tests.
- 2026-12-19: Linux-only CI with multi-format packaging, AUR publishing,
  Stable/Nightly in-app update channels, rolling Nightly workflow, shared
  packaging metadata, generation-guarded update checks, and expanded script
  tests. Real tagged/Nightly/AUR releases remain to be exercised.
- 2026-12-25: CPUI 0.4.3 migration: implementation and automated verification
  complete (workspace tests and packaging tests green; CPUI present, GPUI
  absent). Live Plasma Wayland smoke recorded the signed-in shell render, tray
  SNI registration, and clean D-Bus Quit; real portal dialogs, tray Show/reopen,
  close-with-tray, live theme switching, and X11 live checks remain pending
  manual verification.

## Phase 2 — Independent OneDrive sync engine (current)

Build a dedicated sync subsystem on top of the existing Graph and transfer
infrastructure. It is a first-class application service, not a fork of another
client and not a wrapper around `rclone` or `abraunegg/onedrive`.

### Scope

- **S0 — read-only mirror (remote → local).** Delta cursor, local state database,
  download new/changed files, create folders, keep local user data on remote
  deletion. This phase is deliberately non-destructive.
- **S1 — local uploads.** New/modified local files upload through the existing
  simple-upload and upload-session paths. Local deletions are guarded and
  explicitly confirmed; no silent mass deletion.
- **S2 — bidirectional sync.** Three-version item model, pure planner, conditional
  commits, conflict copies, folder moves/renames, crash recovery.
- **S3 — real-time and polish.** Local file watching, Graph Socket.IO change
  notifications with polling fallback, sync status UI, pause/resume, conflict list.

### Definition of done (sync engine)

1. A single configured sync root mirrors the remote drive without reading user
   file contents into logs, tests, or third-party services.
2. Delta pagination, `410 Gone` resync, `429 Retry-After`, network loss, and
   process restart are covered by automated tests with fake Graph responses.
3. A remote deletion never deletes a local file in S0; later phases require an
   explicit, test-covered policy and a quarantine/trash step.
4. A local file that differs from the last downloaded version is preserved before
   an overwrite (backup/quarantine), never silently replaced.
5. The S0 planner is a pure function with unit/table/path tests; the S2 planner
   adds enumeration and random convergence tests. Every sync step commits
   conditionally against the row versions it was planned from.
6. `cargo fmt --all --check`, `cargo check --workspace --all-targets --locked`,
   `cargo clippy --workspace --all-targets --locked -- -D warnings`,
   `RUSTDOCFLAGS='-D warnings' cargo doc --workspace --no-deps --locked`, and
   `cargo test --workspace --all-targets --locked` pass.
7. `docs/PROGRESS.md` records each slice, its tests, and the next step.

### Explicit non-goals (until the sync core is stable)

- OneDrive for Business / SharePoint, shared folders / `remoteItem`.
- Multiple accounts.
- FUSE / virtual filesystem / Files On-Demand.
- Selective sync.
- Sharing links, versions, recycle bin UI.
- Autostart.
- Windows / macOS (Linux Wayland and X11 are both supported by CPUI).
- Beta Microsoft Graph APIs.

## Product/legal constraints

- App name: **RunDrive**. Publisher: **bookshiyi**.
- Do not use Microsoft/OneDrive logos or imply official affiliation.
- Description wording: “RunDrive is a Linux client that works with Microsoft OneDrive.”
- Use Microsoft Graph v1.0 only. Do not call beta endpoints.
- Desktop OAuth is a public client: **never ship a client secret**.
- Store refresh tokens only in the OS keyring/Secret Service.
- Use least-privilege scopes: `Files.ReadWrite offline_access User.Read`.
- Do not use OneDrive for system backup data; this app is for the user's own files.
- Do not copy GPL-2.0/GPL-3.0 code (for example from `abraunegg/onedrive`,
  `KOneDrive`, `onedriver`, Nextcloud Desktop, or Unison) into this MIT project.
  Their designs may be studied.
- The user's real OneDrive contains personal data. Automated tests must use fake
  Graph responses and temporary directories; live tests are opt-in, read-only by
  default, and never log file contents, tokens, authorization codes, or
  pre-authenticated URLs.

## Working agreement for agents

- Read `AGENTS.md`, `docs/PLAN.md`, `docs/SYNC_PLAN.md`, and `docs/PROGRESS.md`
  before coding.
- Work in small vertical slices; keep the app runnable and every test green.
- Prefer official APIs, the standard library, and mature crates over hand-rolled
  implementations.
- Update `docs/PROGRESS.md` after each meaningful milestone.
- If a requirement is ambiguous, choose the smallest reversible option and record
  it in `docs/PROGRESS.md`.
- Do not add autostart, business accounts, FUSE, selective sync, or multi-account
  support while the sync core is being built.
