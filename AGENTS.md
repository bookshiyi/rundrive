# RunDrive — agent guide

## What this project is

RunDrive is a Linux desktop client for a **single personal Microsoft OneDrive account**. Phase 1 (Plan C: remote browser + on-demand upload/download) is shipped. Phase 2 adds an **independent, safe OneDrive sync engine** in this workspace; S0 (read-only mirror) is implemented and tested; the next slice is a minimal UI/trigger (S0.5). The engine must not wrap `rclone` or `abraunegg/onedrive`.

**CPUI migration (branch `cpui-migration`)**: the UI stack has been replaced from GPUI Kit/GPUI with **CPUI 0.4.x**; implementation and automated verification are complete, with remaining manual GUI checks tracked in `docs/CPUI_MIGRATION_PLAN.md`. CPUI's supported Linux targets (Wayland and X11) are used. See `docs/cpui-integration.md` for verified CPUI APIs and gaps.

Read these first:

- `GOAL.md` — definition of done, phases, and non-goals
- `docs/PLAN.md` — architecture, stack, API details
- `docs/SYNC_PLAN.md` — sync engine architecture, state schema, safety rules, S0–S3
- `docs/SYNC_ENGINE_RESEARCH.md` — upstream projects, licenses, Graph delta/Socket.IO facts
- `docs/CPUI_MIGRATION_PLAN.md` — active CPUI migration goal, phases, and acceptance criteria
- `docs/cpui-integration.md` — verified CPUI 0.4.x bootstrap/components/tray notes (replaces the old GPUI notes)
- `docs/VERIFICATION.md` — manual Wayland/X11/live-account verification checklist
- `docs/PROGRESS.md` — current status and next step
- `docs/HISTORY.md` — archived phase/TDD log (read only when you need history)

## Non-negotiable stack choices

- UI: **CPUI**, crate `cpui` 0.4.x, plus official optional crates where needed (`cpui-desktop` for tray/window integration, `cpui-test` for tests). GPUI/GPUI Kit and `ksni` are removed on this branch; do not add them back.
- Keep CPUI types inside `crates/ui`; `domain` and `application` stay UI-framework-free, and `infrastructure` never depends on the UI.
- Linux desktop support follows CPUI's supported backends: both Wayland and X11 are allowed on this migration branch. No Windows/macOS target, no autostart.
- In-app updates use `self_update` plus the static GitHub `latest.json` manifest
  (no GitHub API, no credentials); this is an accepted post-MVP feature.
- Microsoft Graph **v1.0 only**. Never call beta endpoints.
- Desktop OAuth is a public client. Never ship or request a client secret.
- Single account, personal account only, for this MVP.

## Workspace rules

```text
crates/domain          pure models; no serde/reqwest/tokio/cpui/sql
crates/application     use cases and port traits; no infrastructure/ui imports
crates/infrastructure  Graph, OAuth, HTTP, keyring, platform implementations
crates/ui              CPUI views and view models; no direct Graph/keyring
crates/app             composition root and main()
```

- `app` is the only crate that wires concrete implementations.
- Keep Graph JSON DTOs inside `infrastructure::graph`.
- Keep CPUI inside `ui`.
- The sync engine is a subsystem, not a new crate yet: pure models in
  `domain::sync`, ports/planner/engine in `application::sync`, SQLite/Graph
  adapters in `infrastructure::sync`, UI state in `ui`. Split it into a separate
  `rundrive-sync` crate only when it must be reused outside RunDrive.
- Prefer official/mature crates over hand-rolled implementations:
  - `oauth2` for OAuth, `reqwest` for HTTP
  - `oo7` or `keyring` for Secret Service
  - `cpui-desktop` for the tray (the old `ksni` integration is removed by this migration)
  - `rusqlite` for the sync state database; `std::fs::FileTimes` for mtime;
    `blake3` for the local content identity; `cap-std` for contained local IO
  - `notify` for file watching in S3; `rust_socketio` for Graph Socket.IO in S3
  - CPUI widgets and official optional CPUI crates for UI
  - CPUI's own file dialogs and notifications/toasts
- Do not add FUSE, selective sync, Files On-Demand, or multi-account support
  while the sync core is being built. Those are later product phases.
- Do not copy GPL-3.0 code from upstream OneDrive clients into this MIT project.
  Study their designs and write the implementation here.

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

CPUI dependency check (replaces the retired GPUI Wayland-only assertion):

```bash
cargo tree -i cpui --locked          # CPUI is in the dependency graph
! cargo tree -i gpui --locked        # GPUI must be gone
```

CPUI may use Wayland and X11 libraries on Linux; keep Linux packaging and CI
in sync with `docs/cpui-integration.md` and the packaging tests.

## Sync engine rules

- The user's real OneDrive holds personal data. Automated tests use fake Graph
  responses (`wiremock`) and `tempfile` directories. Live-account tests are
  opt-in, read-only by default, and must never log contents, tokens,
  authorization codes, or pre-authenticated URLs.
- Default safety rule: **never delete local user data because of a remote
  deletion**. S0 records the tombstone and keeps the local file. Later phases
  move items to a quarantine/trash first.
- Before overwriting an existing local file, compare path, size, full-precision
  mtime, and the stored BLAKE3. If it changed locally, preserve it as a
  conflict/backup copy first.
- One SQLite writer connection; WAL mode; every page/step is a transaction.
  Never hold the database lock across an HTTP request.
- The state database is bound to one account, root, and canonical local path in
  `meta`; a change clears rows/cursor but never touches local files. The
  database is protected by an exclusive `flock` for the process lifetime.
- Sign-out increments a run generation and waits on the run gate; a sync run
  that started before sign-out must not apply a page or commit after it.
- Local sync IO goes through `cap-std` `Dir` handles rooted at the canonical
  sync root; never write a remote-derived path with a bare `std::fs` call.
- A sync root must be an empty directory or carry the `.rundrive-sync:root`
  marker. Never mirror into `/`, `$HOME`, or an existing populated directory.
- The planner is a pure function over a bounded snapshot. Every step carries the
  row versions it was planned from and commits conditionally; a mismatch writes
  nothing and the next plan decides.
- Treat `@odata.nextLink` and `@odata.deltaLink` as opaque and validate their
  host before sending a bearer token. Handle `410 Gone` by clearing the cursor
  and doing a full rescan; never treat “not seen” as “deleted” during the first
  enumeration.
- Track items by Graph item id, not by path. Folder renames do not return their
  descendants in delta, so paths are derived from the current parent chain.

## Code style

- Rust 2024 edition; use the latest stable toolchain (the workspace declares MSRV Rust 1.100+; CPUI 0.4.x requires 1.89+).
- `thiserror` for typed errors; avoid `anyhow` in domain/application public APIs.
- `tracing` for logs; never log tokens or authorization codes.
- Keep modules small and named by responsibility.
- Prefer newtypes for IDs and tokens.
- Add tests for non-trivial domain/application logic.
- Do not leave `TODO` comments without a corresponding item in `docs/PROGRESS.md`.

## TDD is mandatory

For every non-trivial piece of logic, write a failing test first, then the smallest implementation that passes, then refactor. Do not mark a feature done with “tests later”.

- Domain: unit tests for value objects, validation, state transitions, pagination tokens, path/name rules; sync path derivation, revisions, and planner decisions.
- Application: use-case tests with in-memory fake ports; cover success, cancellation, auth-expired, and error paths; sync tests cover delta paging, 410 resync, cursor persistence, remote deletion safety, and local overwrite backups.
- Infrastructure: contract tests with `wiremock` (or `httpmock`) for Graph requests, pagination, 401→refresh, 429/`Retry-After`, upload session create/chunk/cancel, 404 session restart, and delta pages/nextLink/deltaLink/410.
- Filesystem: `tempfile` tests for `.partial` writes, atomic rename, and sync downloads that preserve an existing local file.
- SQLite: `tempfile` database tests for schema migration, upsert/tombstone, path derivation, pending queries, and conditional marks.
- UI: test view-model/state reduction where possible; add a CPUI headless smoke test for app startup. Do not try to pixel-test the UI.
- Packaging/release scripts: test manifest generation/verification, PKGBUILD/update scripts, Nightly gate/markers, and package layouts with stubbed external tools in `.github/packaging/tests/test_packaging.py`.
- Sync planner: table-driven cases for each local/cloud/synced state cell, enumeration tests for item relations, and seeded random convergence tests.
- Async tests: use `#[tokio::test]`.
- No live Microsoft account is required for the test suite. Keep live integration tests opt-in and ignored by default.

If you inherit code without tests, add the missing tests before extending it. A red→green→refactor note belongs in `docs/PROGRESS.md`.

## Working process

1. Read `docs/SYNC_PLAN.md` and `docs/PROGRESS.md` and pick the next unchecked item.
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
- The sync engine must never log file contents, tokens, authorization codes, or
  pre-authenticated URLs. Real-account sync tests are opt-in and read-only until
  the user explicitly approves a write test.
- Do not copy GPL-3.0 code from upstream OneDrive clients into this MIT project.
- Do not position the app as a backup/system-data tool.
