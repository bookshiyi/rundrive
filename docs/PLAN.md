# RunDrive — Architecture & MVP Plan

Status: implemented (MVP); CPUI migration implementation and automated verification complete, remaining manual GUI checks tracked in docs/CPUI_MIGRATION_PLAN.md
Last updated: 2026-12-25

## 1. Product decisions

| Item | Decision |
|---|---|
| App name | RunDrive |
| Publisher | bookshiyi |
| License | MIT |
| Platform | Linux; Wayland and X11 via CPUI (MVP) |
| Account type | Personal Microsoft OneDrive only |
| Account count | One (MVP) |
| MVP mode | Plan C: remote browser + on-demand upload/download |
| Sync engine | Phase 2; independent subsystem documented in `docs/SYNC_PLAN.md` |
| Tray | Yes |
| Autostart | No (explicit non-goal) |
| Microsoft API | Microsoft Graph v1.0 only, no beta |
| OAuth | Authorization Code + PKCE, system browser + loopback |
| App registration | `PersonalMicrosoftAccount`, `consumers` authority |
| Scopes | `Files.ReadWrite offline_access User.Read` |

The app is for the user's own files. Do not position it as a backup/system-data tool.

## 2. UI stack

- **CPUI** (`cpui` 0.4.x) as the only UI framework; GPUI/GPUI Kit is removed.
- Official optional CPUI crates where needed: `cpui-desktop` for the tray and
  `cpui-test` for headless UI tests.
- Use CPUI types inside `crates/ui` only; domain and application stay
  UI-framework-free.
- CPUI's Linux support covers both Wayland and X11. Wayland-only is relaxed on
  the CPUI migration branch; no Windows/macOS target and no autostart.

### CPUI Cargo configuration

```toml
[dependencies]
cpui = "0.4.3"
cpui-desktop = "0.4.3"
```

`cpui-test = "0.4.3"` is a dev-dependency. Pin the 0.4.x line and commit
`Cargo.lock`. See `docs/cpui-integration.md` for verified APIs.

### Keyring async runtime

CPUI's Linux accessibility/notification dependencies use `zbus` with
`async-io`, while RunDrive uses `oo7` with `async-std`. Keep `oo7` on
`async-std` (not `tokio`) and verify the feature graph stays compatible when
upgrading CPUI.

### Linux build dependencies (Arch / Ubuntu equivalent)

Arch (CPUI uses both Wayland and X11 on Linux):

```bash
sudo pacman -S --needed base-devel pkgconf clang cmake lld fontconfig \
  wayland libxkbcommon libx11 libxcb libxkbcommon-x11 libxcursor libxi
```

Ubuntu/Debian (the same set CI installs):

```bash
sudo apt install -y build-essential pkg-config clang libclang-dev cmake lld \
  libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev libx11-dev \
  libx11-xcb-dev libxcb1-dev libxcursor-dev libxi-dev \
  libfontconfig1-dev libfreetype-dev
```

Runtime: no GPU driver is required (CPUI renders on the CPU); Wayland and X11
libraries (including `libXcursor` and `libXi`, which winit's X11 backend loads
dynamically); `xdg-desktop-portal` plus a desktop portal backend (or
zenity/kdialog) for file dialogs.

## 3. Why this MVP shape

A full bidirectional sync engine is a much larger project: delta cursors, local state DB, conflict resolution, file watching, crash recovery, and large-account performance.

Plan C gives a useful product quickly:

- browse the remote drive;
- download only what is needed;
- upload files into a folder;
- keep the architecture ready for a later sync engine.

Phase 2 models sync as a real subsystem: `domain::sync`, `application::sync`,
`infrastructure::sync`, and a later UI. It is still behind ports, so the remote
browser and the sync engine share the Graph client without sharing mutable UI
state. See `docs/SYNC_PLAN.md`.

## 4. Clean architecture layout

```text
rundrive/
  Cargo.toml                  # workspace
  crates/
    domain/                   # pure models, no IO, no serde, no CPUI
    application/              # use cases, ports, orchestration
    infrastructure/           # Graph, OAuth, keyring, HTTP, platform
    ui/                       # CPUI views and view models
    app/                      # composition root, main(), config
  docs/
  GOAL.md
  AGENTS.md
```

Dependency rule:

```text
ui ──────────────► application ──► domain
infrastructure ───► application ──► domain
app ─────────────► ui + infrastructure + application
```

Hard rules:

- `domain` must not depend on `serde`, `reqwest`, `rusqlite`, `cpui`, or `tokio`.
- `application` defines ports and use cases; it must not import `infrastructure` or `ui`.
- `infrastructure` implements ports; Graph DTOs stay here.
- `ui` must not call Graph directly or read tokens directly.
- `app` is the only crate allowed to wire concrete implementations.

## 5. Domain model (MVP)

Conceptual sketch (current field names and signatures live in
`crates/domain/src/` and `crates/application/src/ports.rs`):

```text
AccountId, ItemId                 # newtypes
Account { id, display_name }
Drive { root_item_id, quota }
DriveQuota { total, remaining }
DriveItem { id, name, kind, size, mtime }
ItemName, LocalPath
Transfer { id, item_id: Option<ItemId>, direction, name, state, bytes_done, bytes_total, error }
TransferState = Queued | Running | Failed | Done | Cancelled
AppError / DomainError
```

The MVP is single-account and single-default-drive, so the account type, tenant,
and remote drive id are protocol constants rather than domain state. Every Graph
request addresses `/me/drive`; the root item id is the only identity uploads and
folder requests need.

For the remote browser, the domain also needs a small `FolderPage` value:

```text
FolderPage { items, next_page_token }
```

`next_page_token` is the opaque `@odata.nextLink` URL, represented as
`PageToken(String)`.

## 6. Application ports

Keep the port surface small. These are the only external boundaries for MVP
(conceptual sketch; async methods take a `&CancelToken` in the current
`ports.rs`, and `AuthGateway` is also a port):

```rust
trait GraphGateway {
    async fn get_me(&self) -> Result<Account>;
    async fn get_default_drive(&self) -> Result<Drive>;
    async fn list_children(&self, request: ListChildrenRequest)
        -> Result<FolderPage>;
    async fn download(&self, item_id, sink: &mut dyn DownloadSink, cancel)
        -> Result<u64>;
    async fn upload_small(&self, parent_id, name, data: Bytes)
        -> Result<DriveItem>;
    async fn create_upload_session(&self, parent_id, name)
        -> Result<UploadSession>;
    async fn upload_chunk(&self, session, offset, total, data: Bytes)
        -> Result<ChunkOutcome>;
    async fn cancel_upload_session(&self, session) -> Result<()>;
    async fn create_folder(&self, parent_id, name) -> Result<DriveItem>;
}

trait SecretStore {
    async fn save_refresh_token(&self, account_id, token) -> Result<()>;
    async fn load_refresh_token(&self, account_id) -> Result<Option<RefreshToken>>;
    async fn clear_refresh_tokens(&self) -> Result<()>;
}

trait AccountStore {
    async fn load(&self) -> Result<Option<Account>>;
    async fn save(&self, account: &Account) -> Result<()>;
    async fn clear(&self) -> Result<()>;
}

trait EventSink { fn emit(&self, event: AppEvent); }
trait Clock { fn now(&self) -> DateTime<Utc>; }
```

Additional ports: `LocalFileStore` (download sinks / upload sources),
`TaskSpawner` and `Timer` (executor/timer injection for the queue), and
`UpdateGateway` (in-app updates with an explicit `UpdateChannel` and exact
version). `UpdateInfo` owns its source channel; UI check results carry a
generation so stale async results are discarded.

`AppEvent` carries only asynchronous transfer facts (`TransferUpdated`,
`TransferQueueChanged`). Sign-in, restore, drive load, and sign-out return their
results directly from their use cases; there is no second event copy of those
facts.

All ports are used through `dyn`, so `async-trait` is required for the async
ones.

## 7. Use cases

```text
RestoreSession
SignIn
SignOut
LoadDrive
ListFolder
RefreshFolder
DownloadFile
UploadFile
CreateFolder
TransferIdFactory
```

`TransferQueue` owns transfer state and scheduling behind one mutex; it is not a
separate async actor:

- `enqueue_*`, `cancel_transfer`, `retry_transfer`, `clear_finished`,
  `set_paused`, `status`, and `transfers` are plain synchronous commands;
- work is spawned through the injected `TaskSpawner`;
- progress and completion go out through `EventSink`;
- concurrency limit is 3 for the MVP;
- 429/5xx pauses the queue and honors `Retry-After`; busy failures are
  auto-requeued up to 3 times (no general exponential backoff yet);
- a large upload retries a rate-limited chunk in place, so the session and its
  committed bytes survive a throttle.

The UI never owns a `reqwest::Client` or a token.

## 8. Infrastructure

### 8.1 OAuth

Use the `oauth2` crate 5.x:

- Authorization Code + PKCE (`S256`);
- loopback redirect `http://localhost:<ephemeral-port>/callback` (listener binds `127.0.0.1`);
- `open` crate or `xdg-open` to launch the system browser;
- local HTTP listener for the callback (use a small mature crate; do not hand-roll HTTP parsing);
- validate `state`;
- exchange code for access + refresh token;
- refresh token stored via `SecretStore`;
- access token kept in memory only;
- on 401, refresh once and retry the request once.

Microsoft details:

- authority: `https://login.microsoftonline.com/consumers`;
- authorize: `/oauth2/v2.0/authorize`;
- token: `/oauth2/v2.0/token`;
- scopes: `Files.ReadWrite`, `offline_access`, `User.Read`;
- redirect URI registered as `http://localhost/callback` under “Mobile and desktop applications”; Entra ignores the port but matches the path exactly;
- public client; no client secret.

### 8.2 Graph client

Centralize all URLs in `infrastructure::graph::endpoints`. Never scatter strings.

Endpoints for MVP:

```text
GET  /v1.0/me?$select=id,displayName
GET  /v1.0/me/drive?$select=quota
GET  /v1.0/me/drive/root?$select=id                         # root item id
GET  /v1.0/me/drive/root/children?$select=...&$top=200
GET  /v1.0/me/drive/items/{item-id}/children?$select=...&$top=200
GET  /v1.0/me/drive/items/{item-id}/content
PUT  /v1.0/me/drive/items/{parent-id}:/{name}:/content   # simple upload
POST /v1.0/me/drive/items/{parent-id}:/{name}:/createUploadSession
PUT  {uploadUrl}                                          # chunks
POST /v1.0/me/drive/items/{parent-id}/children            # create folder
```

Use `$select` to limit payloads:

```text
id,name,size,lastModifiedDateTime,folder
```

Use `@odata.nextLink` as the opaque page token. Do not construct pagination URLs by hand. A page link is followed only when its scheme, host, and port match the configured Graph base URL, so a bearer token is never sent to another host.

For downloads, follow the 302 to the pre-authenticated URL or use the direct 200 body. Personal accounts are not affected by the 2027 pre-authenticated URL retirement, but both responses are handled.

For large uploads:

- threshold: 10 MiB;
- chunk size: 10 MiB, multiple of 320 KiB;
- max request: 60 MiB;
- sequential chunks;
- resume via `nextExpectedRanges` if the session survives;
- 404 means the session is gone: restart from zero;
- cancel by deleting the upload session.

### 8.3 HTTP

Use one `reqwest::Client` with:

- rustls TLS and HTTPS-only requests (no cleartext downgrade);
- connection pooling;
- a 30 s connect timeout and a 60 s read/idle timeout, with **no total
  request timeout** so a long download can stream for hours;
- `User-Agent: RunDrive/<build-version>` (Nightly builds use the injected version).

All HTTP work runs on a dedicated Tokio runtime in a background thread. CPUI runs its UI on the main thread and is not a Tokio reactor. Bridge through channels and wake the CPUI event loop with a `Waker`.

### 8.4 Credentials

Use `oo7` for Secret Service / Flatpak portal support:

- service: `io.github.bookshiyi.rundrive`;
- attribute: `account=<account-id>`;
- label: `RunDrive OneDrive refresh token`;
- store only the refresh token; access token in memory.

If `oo7` integration causes trouble, fall back to `keyring` 4.x with the Linux native feature. Do not store tokens in plaintext config.

### 8.5 Persistence

Plan C keeps a small JSON `account.json` under XDG data with the account id
and display name, and stores the refresh token in Secret Service. Phase 2 adds
a separate SQLite sync state database (`sync-state.sqlite3`, WAL, schema v5)
behind the sync ports; see `docs/SYNC_PLAN.md`.

Use `directories` or `xdg` to resolve:

```text
config: ~/.config/rundrive
data:   ~/.local/share/rundrive
logs:   ~/.local/state/rundrive/logs
```

`config.toml` under the XDG config directory only stores UI settings:
`theme` and an optional `update_channel` override (absence follows the build channel).

The Microsoft registration is source configuration in `config/app.toml`,
compiled into the binary with `include_str!`; it is never read from the user's
config directory or environment.

## 9. UI plan (CPUI)

Use CPUI widgets and immediate-mode drawing rather than hand-rolling controls.
The pure `UiState` reducer stays framework-independent.

### Screens

1. **Onboarding / Sign-in**
   - app name, short description;
   - “Sign in with Microsoft” button;
   - status text while browser flow runs;
   - error panel with retry;
   - after success, load drive and open the browser.

2. **Main shell**
   - sidebar: My files, Transfers; account/avatar opens Settings; no sidebar Sign out or Quit;
   - toolbar: up, breadcrumb, refresh, download, upload, new folder, search;
   - content: virtualised file/folder table;
   - status bar: account, quota, active transfers, last error.

3. **Transfers screen**
   - filename, direction, progress percentage, cancel/retry;
   - queue pause/resume and rate-limit state;
   - completed/cancelled rows can be cleared; failed rows remain retryable.

4. **Settings**
   - account, theme, update channel, updates/update status, release notes, about;
   - sign out;
   - no client-id information is displayed or configurable in the GUI; the
     registration is compiled into the binary.

5. **Tray**
   - “Show RunDrive”
   - “Quit”
   - use `cpui-desktop::Tray` (StatusNotifierItem on Linux); GNOME needs the AppIndicator extension, KDE works out of the box.
   - tray events are polled in CPUI's `App::update` and combined with the main window lifecycle.

### State and async patterns

- `RunDriveApp` implements `cpui::App`; pure `UiState` reducers own screen state
  and are unit-tested without CPUI.
- Backend work runs on the injected `TaskSpawner` and returns `UiAction`s over a
  channel; call the stored `cpui::Waker` after sending results and drain the
  channel on `ui`/`update`.
- Never block the UI thread on HTTP, keyring, or file IO.
- The UI reads domain/application view models only; Graph DTOs stay in
  infrastructure.

### File dialogs

Use CPUI's built-in file dialog APIs (`FileDialog`). On Linux these use the
XDG desktop portal, zenity, or kdialog depending on what is available.

## 10. Error handling and UX

- Every failure has exactly one in-place surface: the session/onboarding error,
  the folder error banner, the queue error line, or the settings/update status.
  There is no second generic error toast that duplicates the same message.
- Distinguish:
  - auth expired/revoked -> sign-in again;
  - invalid client/scope/request -> configuration error, not a sign-in loop;
  - 403 -> permission/admin message;
  - 404 -> item no longer exists, refresh folder;
  - 429/5xx -> “busy, retrying in …”;
  - 507 -> quota exceeded;
  - network offline -> retry later.
- Never log tokens, authorization codes, or pre-authenticated URLs.
- Cancellation is cooperative and leaves no half-written target file.

## 11. Security

- Public client + PKCE; no client secret.
- Validate OAuth `state`.
- Bind loopback listener to `127.0.0.1` only.
- Store refresh token in Secret Service.
- Do not log tokens, authorization codes, or full download URLs.
- Sanitize remote names before using them in local paths (even on download, the save dialog supplies the path; still validate).
- Limit file sizes and stream to disk; do not load large files into memory.
- Use `rustls` and enforce HTTPS-only requests.
- Crate-dependency boundaries are enforced by `crates/app/tests/architecture.rs`.
- `cargo-deny` (advisories/licenses/duplicates) is not wired up yet.

## 12. Testing strategy (TDD)

Development is test-driven: write a failing test first, implement the smallest change that passes, then refactor. “Tests later” is not acceptable for non-trivial logic.

- Domain unit tests: path/name handling, transfer state transitions, pagination token wrapper.
- Application tests with fake ports: sign-in restore, list/refresh, upload/download dispatch, cancellation, auth-expired, and error paths.
- Infrastructure contract tests with `wiremock`:
  - children page with `@odata.nextLink`;
  - 401 then one refresh, including concurrent single-flight;
  - 429 with `Retry-After` and 5xx mapping;
  - upload session create/chunk/complete/cancel, 416 resume, 404 restart;
  - untrusted paging links and pre-authenticated URL redaction.
- Filesystem tests with `tempfile`: `.partial` writes, atomic rename, abort, and
  the closed-sink state machine.
- UI: pure reducer tests plus headless CPUI smoke tests via `cpui-test`. Do not
  pixel-test by default.
- Architecture fitness tests assert crate dependency direction, the CPUI-only
  UI boundary (`cpui`/`cpui-desktop` only in `ui`), and that no GPUI/GPUI Kit or
  `ksni` dependencies remain in any manifest.
- Async tests: `#[tokio::test]`.
- Optional manual integration test against a real personal OneDrive account,
  ignored by default. Never commit tokens.
- Packaging/release scripts are covered by `.github/packaging/tests/test_packaging.py`
  with stubbed `nfpm`/`appimagetool`/`gh`/`git`/`curl` (manifest generation and
  verification, shared metadata, PKGBUILD/AUR setup, Nightly gate/markers and
  rolling release retention).
- Current red→green detail lives in `docs/HISTORY.md`; status and gaps live in
  `docs/PROGRESS.md`.

## 13. Non-goals / future phases

Phase 2 (in progress, see `docs/SYNC_PLAN.md`):

- delta-based read-only mirror (S0) — implemented and tested;
- local uploads (S1), bidirectional sync and conflicts (S2);
- real-time notifications and sync UI (S3).

Still future/not in the sync core:

- selective sync;
- FUSE virtual filesystem / Files On-Demand;
- business/SharePoint;
- shared folders;
- multiple accounts;
- sharing links, versions, recycle bin;
- autostart;
- Windows/macOS.

Shipped after the MVP: in-app updates from static GitHub release manifests on
Stable and Nightly channels (`self_update`, SHA-256 verification, exact-version
install, binary replacement, restart), with a persisted channel selector in
Settings. See `docs/PROGRESS.md`.

The clean architecture leaves room for these via new application services and infrastructure implementations, without rewriting the UI or domain.
