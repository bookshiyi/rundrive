# RunDrive — agent guide

## What this project is

RunDrive is a Wayland-only Linux desktop client for a **single personal Microsoft OneDrive account**. The MVP is a **remote file browser with on-demand upload/download** (Plan C). It is not a full sync client yet.

Read these first:

- `GOAL.md` — definition of done and non-goals
- `docs/PLAN.md` — architecture, stack, API details
- `docs/gpui-kit-integration.md` — verified GPUI Kit 1.x bootstrap/components/tray notes
- `docs/VERIFICATION.md` — manual Wayland/live-account verification checklist
- `docs/PROGRESS.md` — current status and next step
- `docs/HISTORY.md` — archived phase/TDD log (read only when you need history)

## Non-negotiable stack choices

- UI: **Longbridge GPUI Kit**, crate `gpui-kit` 1.1.x.
- GPUI engine: official `gpui` 0.3.0, pinned by `gpui-kit`.
- Do **not** add iamnbutler's `gpuikit`.
- Use GPUI types through `gpui_kit::*`; do not add a separate `gpui` dependency unless a direct API requires it.
- Wayland only: disable default features on `gpui-kit` and enable only `gpui-pre`, `component`, `assets`. In 1.x the `gpui-pre` feature name is retained and selects the official GPUI backend.
- No X11 feature, no autostart.
- In-app updates use `self_update` plus the static GitHub `latest.json` manifest
  (no GitHub API, no credentials); this is an accepted post-MVP feature.
- Microsoft Graph **v1.0 only**. Never call beta endpoints.
- Desktop OAuth is a public client. Never ship or request a client secret.
- Single account, personal account only, for this MVP.

## Workspace rules

```text
crates/domain          pure models; no serde/reqwest/tokio/gpui/sql
crates/application     use cases and port traits; no infrastructure/ui imports
crates/infrastructure  Graph, OAuth, HTTP, keyring, platform implementations
crates/ui              GPUI Kit views and view models; no direct Graph/keyring
crates/app             composition root and main()
```

- `app` is the only crate that wires concrete implementations.
- Keep Graph JSON DTOs inside `infrastructure::graph`.
- Keep GPUI/gpui-kit inside `ui`.
- Prefer official/mature crates over hand-rolled implementations:
  - `oauth2` for OAuth, `reqwest` for HTTP
  - `oo7` or `keyring` for Secret Service
  - `ksni` for the tray
  - GPUI Kit components for UI
  - GPUI's own file dialogs and notifications
- Do not add a full sync engine, delta cursor, FUSE, SQLite state DB, or multi-account support to this MVP.

## Build and test commands

```bash
cargo fmt --all
cargo check --workspace --all-targets --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
RUSTDOCFLAGS='-D warnings' cargo doc --workspace --no-deps --locked
cargo test --workspace --all-targets --locked
python3 -m unittest discover -s .github/packaging/tests -v
cargo run -p rundrive
```

Wayland check (the same assertion CI runs):

```bash
echo "$XDG_SESSION_TYPE"   # expected: wayland
tree="$(cargo tree -e features -i gpui_platform_linux --locked)"
grep -q 'gpui_platform_linux feature "wayland"' <<<"$tree"
! grep -q 'gpui_platform_linux feature "x11"' <<<"$tree"
```

The app should build without `libxkbcommon-x11`; the backend decision lives on
`gpui_platform_linux`.

## Code style

- Rust 2024 edition; use the latest stable toolchain (gpui-kit 1.x requires Rust 1.100+).
- `thiserror` for typed errors; avoid `anyhow` in domain/application public APIs.
- `tracing` for logs; never log tokens or authorization codes.
- Keep modules small and named by responsibility.
- Prefer newtypes for IDs and tokens.
- Add tests for non-trivial domain/application logic.
- Do not leave `TODO` comments without a corresponding item in `docs/PROGRESS.md`.

## TDD is mandatory

For every non-trivial piece of logic, write a failing test first, then the smallest implementation that passes, then refactor. Do not mark a feature done with “tests later”.

- Domain: unit tests for value objects, validation, state transitions, pagination tokens, path/name rules.
- Application: use-case tests with in-memory fake ports; cover success, cancellation, auth-expired, and error paths.
- Infrastructure: contract tests with `wiremock` (or `httpmock`) for Graph requests, pagination, 401→refresh, 429/`Retry-After`, upload session create/chunk/cancel, and 404 session restart.
- Filesystem: `tempfile` tests for `.partial` writes and atomic rename.
- UI: test view-model/state reduction where possible; add a GPUI Kit smoke test for app startup. Do not try to pixel-test the UI.
- Packaging/release scripts: test manifest generation/verification, PKGBUILD/update scripts, Nightly gate/markers, and package layouts with stubbed external tools in `.github/packaging/tests/test_packaging.py`.
- Async tests: use `#[tokio::test]`.
- No live Microsoft account is required for the test suite. Keep live integration tests opt-in and ignored by default.

If you inherit code without tests, add the missing tests before extending it. A red→green→refactor note belongs in `docs/PROGRESS.md`.

## Working process

1. Read `docs/PROGRESS.md` and pick the next unchecked item.
2. Write the failing test(s) for the slice.
3. Implement the smallest vertical slice; keep the app compiling.
4. Run fmt, check, clippy, and relevant tests.
5. Update `docs/PROGRESS.md` with what changed, what was verified, test names, and the next step.
6. If blocked by an external credential/API, implement the mock and leave a clear manual verification note.

## Security and legal

- App name: RunDrive. Publisher: bookshiyi.
- Do not use Microsoft/OneDrive logos or imply official affiliation.
- Description: “RunDrive is a Linux client that works with Microsoft OneDrive.”
- Store refresh tokens only in the OS keyring/Secret Service.
- Use least-privilege scopes: `Files.ReadWrite offline_access User.Read`.
- Do not position the app as a backup/system-data tool.
