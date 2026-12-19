# GOAL: RunDrive MVP

Status: implementation, automated verification, and user acceptance passed;
no tagged release has been published yet
Owner: bookshiyi
Last updated: 2026-12-19

## One-line goal

Ship a Wayland-only Linux desktop client for a **single personal Microsoft OneDrive account** that can browse the remote drive and upload/download files on demand, with a clean, long-term-maintainable architecture.

## MVP scope (Plan C)

- Personal OneDrive only (`consumers` authority, `Files.ReadWrite offline_access User.Read`).
- Single account.
- Remote file browser:
  - root folder, folder navigation, breadcrumb
  - paginated children listing
  - refresh, loading and error states
  - file/folder metadata (name, size, modified time)
- On-demand download:
  - choose destination via system file dialog
  - progress, cancel, retry
  - write to `.partial` then atomically rename
- On-demand upload:
  - choose one or more local files via system file dialog
  - upload into the current remote folder
  - simple upload for small files, resumable upload session for large files
  - progress, cancel, retry
  - create folder (nice-to-have; include if low risk)
- Tray icon:
  - show/focus main window
  - quit
- Settings:
  - signed-in account, sign out
  - theme
  - about / version
  - no client-id information is displayed or configurable in the GUI; the
    registration is compiled into the binary
- Wayland only. No X11 fallback.
- No autostart.

## Definition of done

1. `cargo build` succeeds on the current Linux/Wayland machine.
2. `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` pass.
3. `cargo test --workspace` passes; non-trivial logic is covered by tests written TDD-style.
4. App launches under Wayland and opens a window without XWayland.
5. A personal OneDrive account can sign in through the system browser and the token survives restart.
6. User can browse folders, download a file to a chosen path, and upload a file to the current folder.
7. A large upload (>10 MiB) uses an upload session and survives a simulated interruption where practical.
8. Tray icon can show/focus the window and quit the app.
9. `docs/PROGRESS.md` reflects completed work, test coverage, and known gaps.

## Verification log

- 2026-12-14: the public client registration was configured for the build,
  Microsoft sign-in was completed, and root browsing was confirmed.
- 2026-12-14: tray StatusNotifierItem registered; `Activate` kept the process
  alive; DBusMenu `Quit` exited cleanly on Plasma 6 Wayland.
- 2026-12-14 (historical): automated suite 260 passed, 0 failed, 1 ignored; build succeeds;
  binary has no X11 library dependency.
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

## Explicit non-goals for this MVP

- OneDrive for Business / SharePoint
- shared folders / `remoteItem`
- multiple accounts
- full local sync engine / delta cursor / background sync
- FUSE / virtual filesystem
- selective sync
- sharing links, versions, recycle bin
- autostart
- Windows / macOS / X11
- beta Microsoft Graph APIs

## Product/legal constraints

- App name: **RunDrive**
- Publisher: **bookshiyi**
- Description wording: “RunDrive is a Linux client that works with Microsoft OneDrive.”
- Do not use Microsoft/OneDrive logos or imply official affiliation.
- Use Microsoft Graph v1.0 only. Do not call beta endpoints.
- Desktop OAuth is a public client: **never ship a client secret**.
- Do not use OneDrive for system backup data; this app is for the user's own files.

## Working agreement for agents

- Read `AGENTS.md` and `docs/PLAN.md` before coding.
- Work in small vertical slices; keep the app runnable.
- Prefer existing official APIs and mature crates over hand-rolled implementations.
- Update `docs/PROGRESS.md` after each meaningful milestone.
- If a requirement is ambiguous, choose the smallest reversible option and record it in `docs/PROGRESS.md`.
- Do not add autostart, business accounts, FUSE, or a full sync engine to this MVP.
