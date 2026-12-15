# RunDrive — Architecture & MVP Plan

Status: implemented (MVP); post-MVP in-app updates added 2026-12-14
Last updated: 2026-12-14

## 1. Product decisions

| Item | Decision |
|---|---|
| App name | RunDrive |
| Publisher | bookshiyi |
| License | MIT |
| Platform | Linux, Wayland only (MVP) |
| Account type | Personal Microsoft OneDrive only |
| Account count | One (MVP) |
| MVP mode | Plan C: remote browser + on-demand upload/download |
| Sync engine | Not in MVP; ports and boundaries kept for a future phase |
| Tray | Yes |
| Autostart | No (explicit non-goal) |
| Microsoft API | Microsoft Graph v1.0 only, no beta |
| OAuth | Authorization Code + PKCE, system browser + loopback |
| App registration | `PersonalMicrosoftAccount`, `consumers` authority |
| Scopes | `Files.ReadWrite offline_access User.Read` |

The app is for the user's own files. Do not position it as a backup/system-data tool.

## 2. UI stack

- **Longbridge GPUI Kit** (`gpui-kit` 0.13.x), not iamnbutler's `gpuikit`.
- GPUI Kit currently pins **`gpui-pre` 0.3.16**, a Zed GPUI snapshot published on crates.io.
- Do **not** add the official `gpui` 0.3.0 crate separately. Mixing `gpui-pre` and `gpui` creates duplicate `App`/`Window` types.
- Use `gpui_kit::*` for GPUI APIs and `gpui_kit::component::*` for styled components.
- Use GPUI Kit's own default assets and components where possible.

### Wayland-only Cargo configuration

```toml
[dependencies]
gpui-kit = { version = "0.13.0", default-features = false, features = [
    "gpui-pre",
    "component",
    "assets",
] }
```

Why:

- default features include `x11`; `default-features = false` removes it;
- `gpui-pre` explicitly enables the GPUI engine and its platform crates;
- `component` and `assets` provide the styled component library and icons.

Verify with:

```bash
cargo tree -e features | grep -E 'gpui-pre-linux|x11|wayland'
```

Expected: Wayland backend present, no `x11` feature.

### Linux build dependencies (Arch / Ubuntu equivalent)

Arch:

```bash
sudo pacman -S --needed base-devel pkgconf fontconfig wayland libxkbcommon \
  vulkan-icd-loader
```

Ubuntu/Debian:

```bash
sudo apt install -y build-essential pkg-config libfontconfig-dev \
  libwayland-dev libxkbcommon-dev libvulkan1
```

Runtime: a working Vulkan or OpenGL driver; `xdg-desktop-portal` plus a desktop portal backend for file dialogs.

## 3. Why this MVP shape

A full bidirectional sync engine is a much larger project: delta cursors, local state DB, conflict resolution, file watching, crash recovery, and large-account performance.

Plan C gives a useful product quickly:

- browse the remote drive;
- download only what is needed;
- upload files into a folder;
- keep the architecture ready for a later sync engine.

The clean architecture keeps `SyncService` as a future application service rather than baking sync assumptions into the UI or Graph layer.

## 4. Clean architecture layout

```text
rundrive/
  Cargo.toml                  # workspace
  crates/
    domain/                   # pure models, no IO, no serde, no GPUI
    application/              # use cases, ports, orchestration
    infrastructure/           # Graph, OAuth, keyring, HTTP, platform
    ui/                       # GPUI Kit views and view models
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

- `domain` must not depend on `serde`, `reqwest`, `rusqlite`, `gpui`, or `tokio`.
- `application` defines ports and use cases; it must not import `infrastructure` or `ui`.
- `infrastructure` implements ports; Graph DTOs stay here.
- `ui` must not call Graph directly or read tokens directly.
- `app` is the only crate allowed to wire concrete implementations.

## 5. Domain model (MVP)

```text
AccountId, DriveId, ItemId        # newtypes
Account { id, display_name, account_type, tenant_id }
Drive { id, root_item_id, quota }
DriveItem {
  id, name, kind, size, mtime,
}
LocalPath
Transfer { id, item_id, direction, state, bytes_done, bytes_total }
TransferState = Queued | Running | Failed | Done | Cancelled
AppError / DomainError
```

For the remote browser, the domain also needs a small `FolderPage` value:

```text
FolderPage { items, next_page_token }
```

`next_page_token` is the opaque `@odata.nextLink` URL. Keep it out of the domain if possible by representing it as `PageToken(String)`.

## 6. Application ports

Keep the port surface small. These are the only external boundaries for MVP:

```rust
trait GraphGateway {
    async fn get_me(&self) -> Result<UserProfile>;
    async fn get_default_drive(&self) -> Result<Drive>;
    async fn list_children(&self, drive_id, folder_id, page: Option<PageToken>)
        -> Result<FolderPage>;
    async fn download(&self, drive_id, item_id, sink) -> Result<DownloadResult>;
    async fn upload_small(&self, drive_id, parent_id, name, data)
        -> Result<DriveItem>;
    async fn create_upload_session(&self, drive_id, parent_id, name, size)
        -> Result<UploadSession>;
    async fn upload_chunk(&self, session, offset, bytes) -> Result<ChunkResult>;
    async fn cancel_upload_session(&self, session) -> Result<()>;
    async fn create_folder(&self, drive_id, parent_id, name) -> Result<DriveItem>;
}

trait SecretStore {
    async fn save_refresh_token(&self, account_id, token) -> Result<()>;
    async fn load_refresh_token(&self, account_id) -> Result<Option<String>>;
    async fn delete_refresh_token(&self, account_id) -> Result<()>;
}

trait AccountStore {
    async fn load(&self) -> Result<Option<Account>>;
    async fn save(&self, account: &Account) -> Result<()>;
    async fn clear(&self) -> Result<()>;
}

trait EventSink {
    fn emit(&self, event: AppEvent);
}

trait Clock { fn now(&self) -> DateTime<Utc>; }
```

Post-MVP additions: `LocalFileStore` (download sinks / upload sources),
`TaskSpawner` and `Timer` (executor/clock injection for the queue), and
`UpdateGateway` (in-app updates).

Use `async-trait` if the trait must be used as `dyn`. If a port never needs dynamic dispatch, prefer native `async fn` in traits to reduce dependencies.

## 7. Use cases

```text
RestoreSession
SignIn
SignOut
LoadDrive
ListFolder
RefreshFolder
DownloadFile
UploadFiles
CreateFolder
CancelTransfer
RetryTransfer
```

`TransferService` owns the transfer queue. It should be a single actor/task:

- commands come in through an `mpsc` channel;
- progress and completion go out through `EventSink`;
- concurrency limit is 3 for the MVP;
- 429/503/509 pauses the queue and honors `Retry-After`; busy failures are
  auto-requeued up to 3 times (no general exponential backoff yet).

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
GET  /v1.0/me?$select=id,displayName,userPrincipalName
GET  /v1.0/me/drive?$select=id,driveType,quota,owner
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
id,name,size,lastModifiedDateTime,eTag,cTag,folder,file,parentReference,webUrl
```

Use `@odata.nextLink` as the opaque page token. Do not construct pagination URLs by hand.

For downloads, follow the 302 to the pre-authenticated URL or use `@microsoft.graph.downloadUrl`. Always tolerate both 302 and direct 200 responses because Microsoft is retiring pre-authenticated URLs in 2027. Personal accounts are not affected, but the abstraction should be ready.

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

- rustls TLS;
- connection pooling;
- sane timeouts;
- `User-Agent: RunDrive/<version>`;
- request-id logging.

All HTTP work runs on a dedicated Tokio runtime in a background thread. GPUI has its own executors and is not a Tokio reactor. Bridge through channels.

### 8.4 Credentials

Use `oo7` for Secret Service / Flatpak portal support:

- service: `io.github.bookshiyi.rundrive`;
- attribute: `account=<account-id>`;
- label: `RunDrive OneDrive refresh token`;
- store only the refresh token; access token in memory.

If `oo7` integration causes trouble, fall back to `keyring` 4.x with the Linux native feature. Do not store tokens in plaintext config.

### 8.5 Persistence

For Plan C, a full SQLite state database is not required. Keep a small JSON `account.json` under XDG config/data with non-secret account metadata, and store the refresh token in Secret Service.

Implement `AccountStore` as `JsonAccountStore` now. A future `SqliteAccountStore`/sync store can replace it without touching the UI.

Use `directories` or `xdg` to resolve:

```text
config: ~/.config/rundrive
data:   ~/.local/share/rundrive
cache:  ~/.cache/rundrive
logs:   ~/.local/state/rundrive/logs
```

Config file `config.toml` supports:

```toml
client_id = "..."          # required public client id; no default is baked in
tenant = "consumers"       # consumers | common | tenant-id
```

No public client id ships with the build. Users register their own public
client and set `client_id` or `RUNDRIVE_CLIENT_ID`; the README documents the
steps.

## 9. UI plan (GPUI Kit)

Use GPUI Kit components rather than hand-rolling controls.

### Screens

1. **Onboarding / Sign-in**
   - app name, short description;
   - “Sign in with Microsoft” button;
   - status text while browser flow runs;
   - error panel with retry;
   - after success, load drive and open the browser.

2. **Main shell**
   - sidebar: My files, Transfers; account/avatar opens Settings; no sidebar Sign out or Quit;
   - toolbar: back/up, breadcrumb, refresh, upload, new folder;
   - content: file/folder table or list;
   - right/bottom panel or dialog: transfer queue;
   - status bar: connection state, active transfers, last error.

3. **Transfer queue**
   - filename, direction, progress, speed (optional), cancel/retry;
   - completed items can be cleared.

4. **Settings**
   - account, theme, about;
   - sign out;
   - no client-id information is displayed in the GUI; configuration is via `config.toml`/`RUNDRIVE_CLIENT_ID` only.

5. **Tray**
   - “Show RunDrive”
   - “Quit”
   - use `ksni` (pure Rust StatusNotifierItem); GNOME needs the AppIndicator extension, KDE works out of the box.
   - tray callbacks run on their own thread; forward actions to the GPUI foreground via a channel.

### State and async patterns

- Use `Entity<AppState>` / view models; call `cx.notify()` after updates.
- `cx.spawn` for foreground tasks that await channel messages and update entities.
- `cx.background_spawn` for CPU work only.
- Never block the UI thread on HTTP, keyring, or file IO.
- Map domain/application read models to UI row types; do not render raw Graph DTOs.

### File dialogs

Use GPUI's platform file dialog APIs (`prompt_for_paths`, `prompt_for_new_path`). On Linux these use the XDG desktop portal. If the pinned `gpui-pre` API differs, wrap it in `ui::platform::FileDialog` and use `ashpd` directly as a fallback.

## 10. Error handling and UX

- Every network call has a user-visible failure path: toast + retry.
- Distinguish:
  - auth expired/revoked -> sign-in again;
  - 403 -> permission/admin message;
  - 404 -> item no longer exists, refresh folder;
  - 429/503/509 -> “busy, retrying in …”;
  - 507 -> quota exceeded;
  - network offline -> retry later.
- Log request-id and endpoint on failure; never log tokens.
- Cancellation must be cooperative and leave no half-written target file.

## 11. Security

- Public client + PKCE; no client secret.
- Validate OAuth `state`.
- Bind loopback listener to `127.0.0.1` only.
- Store refresh token in Secret Service.
- Do not log tokens, authorization codes, or full download URLs.
- Sanitize remote names before using them in local paths (even on download, the save dialog supplies the path; still validate).
- Limit file sizes and stream to disk; do not load large files into memory.
- Use `rustls`; keep dependencies audited (`cargo-deny` in CI later).

## 12. Testing strategy (TDD)

Development is test-driven: write a failing test first, implement the smallest change that passes, then refactor. “Tests later” is not acceptable for non-trivial logic.

- Domain unit tests: path/name handling, transfer state transitions, pagination token wrapper.
- Application tests with fake ports: sign-in restore, list/refresh, upload/download dispatch, cancellation, auth-expired, and error paths.
- Infrastructure contract tests with `wiremock` (or `httpmock`):
  - children page with `@odata.nextLink`;
  - 401 then refresh;
  - 429 with `Retry-After`;
  - upload session create/chunk/complete/cancel;
  - 404 upload session restart.
- Filesystem tests with `tempfile`: `.partial` writes and atomic rename.
- UI: test view-model/state reduction where possible; add a GPUI Kit smoke test for startup. Do not pixel-test the UI.
- Async tests: `#[tokio::test]`.
- Optional manual integration test against a real personal OneDrive test account, ignored by default. Never commit tokens.
- Update `docs/PROGRESS.md` with red→green→refactor notes and the test names that cover each feature.

## 13. Implementation order

1. **Spike**: compile a Wayland-only `gpui-kit` hello world; verify no x11; open a file dialog; confirm `oo7` works.
2. **Workspace skeleton**: five crates, shared error/result types, CI-friendly formatting.
3. **OAuth + account**: sign in, token persistence, restore, sign out.
4. **Graph read**: drive + children + pagination; in-memory folder cache.
5. **UI browser**: onboarding, shell, breadcrumb, file table, refresh.
6. **Download**: save dialog, queue, progress, cancel/retry, atomic write.
7. **Upload**: file picker, simple upload, session upload, progress, cancel/retry, create folder.
8. **Tray + settings + polish**: tray actions, about, error toasts, logging.
9. **Verification**: fmt, clippy, tests, manual Wayland run, update progress docs.

## 14. Non-goals / future phases

Future, not in this MVP:

- delta-based sync engine and local state DB;
- full local folder sync;
- selective sync;
- FUSE virtual filesystem;
- business/SharePoint;
- shared folders;
- multiple accounts;
- sharing links, versions, recycle bin;
- autostart;
- Windows/macOS.

Shipped after the MVP: in-app updates from a static GitHub release manifest
(`self_update`, SHA-256 verification, binary replacement, restart). See
`docs/PROGRESS.md`.

The clean architecture leaves room for these via new application services and infrastructure implementations, without rewriting the UI or domain.
