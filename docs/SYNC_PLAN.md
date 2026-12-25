# RunDrive — sync engine plan

Status: S0 implemented and tested 2026-12-17; governance pass 2026-12-23; review fixes 2026-12-24
Last updated: 2026-12-24

This document is the executable plan for the independent OneDrive sync engine.
It is deliberately narrower than the research survey in
`docs/SYNC_ENGINE_RESEARCH.md`.

## 1. Decisions

| Question | Decision |
|---|---|
| Separate crate? | No, not yet. Use `domain::sync`, `application::sync`, `infrastructure::sync`. Split into `rundrive-sync` only when another product needs it. |
| Engine model | Local state database + pure step planner + conditional commits. No event log, no rclone wrapper. |
| State database | SQLite via `rusqlite` (bundled), WAL, one writer connection, schema version in `PRAGMA user_version`. mtime is set with `std::fs::FileTimes`; no `filetime` crate. |
| Change detection | Graph delta; item id is identity; path is derived from the current parent chain. |
| Real-time | S3: Graph Socket.IO endpoint with polling fallback. S0 is polling only. |
| Conflict policy | Always keep both copies; never overwrite a locally changed file without a backup. |
| Remote deletion | S0 keeps the local file and records a tombstone. Later phases quarantine, then optionally delete. |
| Deletion guard | No mass deletion without an explicit policy and a threshold; S0 deletes nothing locally. |
| Large files | Reuse the existing upload session and transfer queue; persist session URLs for restart recovery in S1. |
| UI | S0.5 adds a minimal status/trigger surface; the full sync UI is S3. The engine is exercised through `AppServices` and tests first. |

## 2. Module layout

```text
crates/domain/src/sync.rs
    DeltaToken, ContentHash, RemoteVersion, RemoteItem, RemoteChange,
    DeltaPage, SyncItemKind, SyncItem, PendingDir, PendingFile,
    MirrorStep, plan_mirror, path_key, revision, backup_name, backup_key

crates/application/src/sync/mod.rs
    pub mod engine;
    pub mod models;
    pub mod ports;

crates/application/src/sync/ports.rs
    SyncGateway, SyncStateStore, SyncLocalStore, SyncRunGate

crates/application/src/sync/engine.rs
    SyncEngine, SyncReport, run_once

crates/infrastructure/src/graph/{dto,client,endpoints}.rs
    delta DTOs, endpoint builders, GraphClient impl of SyncGateway

crates/infrastructure/src/sync/store.rs
    SqliteSyncStore

crates/infrastructure/src/sync/gate.rs
    TokioRunGate

crates/infrastructure/src/fs/{contained,partial,staged}.rs
    ContainedPartialFile / PartialFile sharing StagedWriter

crates/infrastructure/src/local_files.rs
    LocalFiles implements SyncLocalStore with cap-std Dir handles

crates/ui/src/state/sync.rs, views/sync.rs
    S3 only
```

Dependency direction stays `ui -> application -> domain`,
`infrastructure -> application -> domain`, `app -> all`.

## 3. Domain model

### 3.1 Remote

```rust
pub struct DeltaToken(String);       // opaque, max 256 KiB, Debug redacted
pub struct ContentHash(String);      // base64 QuickXorHash, max 256 chars
pub struct RemoteVersion {
    pub size: u64,
    pub mtime: DateTime<Utc>,
    pub hash: Option<ContentHash>,
    pub ctag: Option<String>,
}
pub enum SyncItemKind { File, Folder }
pub struct RemoteItem {
    pub id: ItemId,
    pub parent_id: Option<ItemId>,
    pub name: ItemName,
    pub kind: SyncItemKind,
    pub version: RemoteVersion,
}
pub enum RemoteChange {
    Upsert(RemoteItem),
    Delete { id: ItemId },
}
pub struct DeltaPage {
    pub changes: Vec<RemoteChange>,
    pub next_link: Option<PageToken>,
    pub delta_link: Option<DeltaToken>,
}
```

`RemoteItem::revision()` is the content identity used by the state DB:

1. `ctag` when present (content tag);
2. otherwise `hash + size`;
3. otherwise `size + mtime`.

For folders the state DB uses a placement revision (`parent_id + name`) so a
rename forces a new directory, without treating folder content as a file.

### 3.2 Local state

```rust
pub struct SyncItem {
    pub id: ItemId,
    pub parent_id: Option<ItemId>,
    pub name: Option<ItemName>, // None only for a nameless tombstone
    pub kind: SyncItemKind,
    pub revision: String,
    pub size: u64,
    pub mtime: DateTime<Utc>,
    pub deleted: bool,
    pub downloaded_revision: Option<String>,
    pub downloaded_size: Option<u64>,
    pub downloaded_mtime: Option<DateTime<Utc>>,
    pub downloaded_path: Option<String>, // committed relative path
    pub downloaded_local_hash: Option<String>, // BLAKE3 of committed bytes
    pub dir_ready_revision: Option<String>,
    pub last_error: Option<String>,
}
```

A file is pending when `deleted = false`, `kind = File`, and either
`downloaded_revision != revision` or `downloaded_path != current path`.
A folder is pending when `deleted = false`, `kind = Folder`, and
`dir_ready_revision != revision` (the revision is the placement revision).

### 3.3 Safety helpers

- Path derivation walks parent ids, detects cycles/orphans, and returns the
  validated name segments below the root during planning (`relative_path` is a
  test-only reference wrapper for the same algorithm). It never uses a remote
  `path` string.
- `backup_name(name, kind, timestamp, attempt)` returns
  `<name>.pre-sync-<YYYYMMDDHHMMSS>` (or `.pre-sync-dir-...`), never
  overwriting an existing backup: attempt 1 appends `-2`, attempt 2 `-3`, ...
- `ItemName` already rejects `/`, `\`, `.`, `..`, control characters, and
  names longer than 255 characters. The sync path builder reuses it.

## 4. SQLite schema (version 5)

```sql
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;

CREATE TABLE meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE items (
    cloud_id            TEXT PRIMARY KEY,
    parent_id           TEXT,
    name                TEXT,
    kind                TEXT NOT NULL CHECK (kind IN ('file', 'folder')),
    revision            TEXT NOT NULL,
    size                INTEGER NOT NULL,
    mtime               TEXT NOT NULL,
    deleted             INTEGER NOT NULL DEFAULT 0,
    downloaded_revision TEXT,
    downloaded_size     INTEGER,
    downloaded_mtime    TEXT,
    downloaded_path     TEXT,
    downloaded_local_hash TEXT,
    dir_ready_revision  TEXT,
    last_error          TEXT,
    not_found_count     INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX items_parent ON items(parent_id);
CREATE INDEX items_pending_files
    ON items(kind, deleted, downloaded_revision);
CREATE INDEX items_pending_dirs
    ON items(kind, deleted, dir_ready_revision);
```

`meta` keys: `delta_link`, `account_id`, `root_id`, `local_root` (the canonical
sync root), and an optional `resync_pending` marker. The schema version is
stored in `PRAGMA user_version` (v1→v2 adds `downloaded_path`, v2→v3 adds
`downloaded_local_hash`, v3→v4 adds `not_found_count`; v5 fresh schemas omit
the legacy `hash`/`ctag` columns, while existing v4 tables may keep them and
they are ignored). Every supported schema version idempotently ensures
`meta`/`items`/columns/indexes exist, including a database claiming v5. The first run binds the database to one
account, one root, and one canonical local root; a different account, root, or
local root clears the items and cursor (local files are untouched) and forces a
full rescan.

Rules:

- `apply_page` runs in one transaction per page. Upsert keeps the
  `downloaded_*` baseline across revision changes; the planner schedules a new
  download because `downloaded_revision != revision`, and the preserved
  baseline lets overwrite protection distinguish an untouched synced file from
  a local edit.
- After a `410` resync completes, `tombstone_unseen` marks live rows that the
  full enumeration did not return as deleted (local files stay). An initial
  enumeration never applies this rule.
- A delete is an `UPDATE ... SET deleted = 1` (insert a tombstone if the item is
  new). The local file is not touched in S0.
- `save_cursor` is called after each successfully applied page (the stored
  value is the next `nextLink`, then the final `deltaLink`). A crash repeats at
  most the page that was in flight, which is idempotent.
- `mark_downloaded_if_revision` and `mark_dir_ready_if_revision` are conditional:
  they write only when the row still has the expected revision. A mismatch
  returns `false` and the next run plans again.
- The DB lock is never held across an HTTP request. The store uses a short
  transaction and returns owned rows.

Path derivation:

S0 loads the complete `items` snapshot and derives each path in Rust with
parent-chain resolution + `path_key`. This keeps one tested algorithm and avoids SQL
string building. It is O(items) per run; measure it at 100k items before S1 and
move to a recursive CTE or a materialized path only if the profile requires it.

## 5. S0 engine loop

```text
run_once(account_id, root_id, local_root):
    ensure local_root exists
    identity_reset = store.ensure_identity(account_id, root_id, local_root)  // before delta
    loop:
        page = gateway.delta(cursor)
        store.apply_page(page, root_id)
        if page.next_link: cursor = next_link; continue
        if page.delta_link: store.save_cursor(delta_link); break
        if neither: return Protocol error (do not save a cursor)
    on 410:
        store.begin_resync()  // clears cursor + durable resync_pending marker
        if this was already a resync: return the error
        cursor = None; collect seen item ids during the full rescan
        after the rescan deltaLink:
            tombstone live rows not seen (local files untouched)
            store.finish_resync(deltaLink)
        retry the loop once
    at run start, if store.resync_pending():
        clear any saved nextLink and restart the full rescan

    items  = store.load_items()
    plan   = plan_mirror(root_id, &items)  // pure, tested
    steps  = plan.steps
    current = plan.current                 // rows the DB thinks are materialized

    for step in steps:
        match EnsureDir: local.create_dir_all; store.mark_dir_ready_if_revision
        match Download:
            destination = local_root.join(step.path)
            ensure every parent component is contained and not a symlink
            sink = local.create_sink(destination, unique_transfer_id)
            gateway.download_item(id, sink, cancel)
            reject a written byte count that differs from the delta size
            preserve local file if it differs from downloaded_*
            sink.finish()
            compare the committed size; restore/remove on mismatch
            local.set_mtime(destination, remote mtime)
            local_hash = local.hash_file(destination)
            store.mark_downloaded_if_revision(..., path, local_hash)

    for item in current:
        stat the derived path
        missing file -> Download step again
        missing directory -> EnsureDir step again
        file where a directory is expected -> mark_failed
```

Properties:

- The loop is sequential in S0. S1/S2 can run downloads through the existing
  bounded transfer queue.
- A failed download is recorded in `last_error` and retried on the next run.
  The cursor is already saved, so the retry is driven by the pending row.
- A remote deletion in S0 only sets `deleted = 1`; the local file stays.
- If path derivation fails (cycle, orphan, invalid name), the row is marked with
  an error and skipped; it is never given an unsafe path.

### 5.1 Overwrite protection

Before downloading to `destination`:

1. If no local file exists: proceed.
2. If the row has `downloaded_*` and the local size/mtime equal them: the file
   is unchanged since the last download; proceed.
3. Otherwise: download into the staging file first, then rename the existing
   path to `backup_name(...)` immediately before the atomic commit. A network
   or size failure never moves the user's file. This covers a user editing a
   file between two sync runs, and a first sync into a non-empty directory.
   When path, size, and full-precision mtime all match, the engine also checks
   the stored BLAKE3 of the local bytes; a mismatch forces a backup.

The backup is kept; S0 never deletes it. A later phase can add a retention rule.

### 5.2 Failure handling

| Failure | Behavior |
|---|---|
| `410 Gone` | clear cursor, full rescan once; tombstone live rows missing from the rescan (local files kept) |
| `429` / 5xx | stop this run, keep cursor at the last complete page set, retry later |
| `401` | propagate `AuthRequired`; the auth layer handles refresh |
| invalid delta item | skip it with a warning; the page continues (a per-item `last_error` is a follow-up) |
| 404 on content | retry; after 3 consecutive misses tombstone the row, keep the local file |
| local disk full / permission | mark the file failed, keep going with other files if possible |
| name/path invalid | mark the item failed, skip |
| local type conflict (file where folder is expected) | mark failed, do not delete |

## 6. Planner

S0 uses `plan_mirror`, a pure function:

```rust
pub fn plan_mirror(root: &ItemId, items: &[SyncItem]) -> MirrorPlan
```

Rules:

- directories before files, parents before children;
- at most one step per item;
- files with a pending revision are downloaded in path order;
- no step for deleted rows.

S2 replaces it with `plan_sync(input) -> Vec<SyncStep>` using the three-version
model from the research document. The S0 data model already carries `revision`,
`downloaded_revision`, and `dir_ready_revision`, which map to that model.

## 7. Graph contract

New endpoint builders in `infrastructure::graph::endpoints`:

```text
GET /me/drive/root/delta
GET /me/drive/items/{item-id}/delta          # later, for scoped sync
```

Delta requests:

- first run: no token;
- later runs: the persisted `@odata.deltaLink`;
- paging: the `@odata.nextLink` from the previous page;
- validate every link with the same scheme/host/port check used by
  `list_children`; never send a bearer token to another host;
- no `$select` on delta: the response must include the `deleted` facet,
  `parentReference`, and `file.hashes`; `$select` is not used for the delta feed
  so a facet cannot be dropped by a projection;
- `$top=200`;
- do not use the `deltaExcludeParent` header because the planner needs
  `parentReference.id`.

DTO mapping:

- `deleted` facet → `RemoteChange::Delete`;
- `folder` present → `SyncItemKind::Folder`;
- `file.hashes.quickXorHash` → `ContentHash`;
- `parentReference.id` → parent; missing parent on the root is `None`; a new
  non-root item with a missing parent is stored as `NULL` and becomes a planner
  fault, never a guessed placement; an update that omits `parentReference`
  keeps the previously stored parent (`COALESCE`) instead of orphaning it;
- missing `name` on a delete is fine; the store keeps the previous name;
- missing `lastModifiedDateTime` is the epoch, not “now”.

`410 Gone` maps to `AppError::ResyncRequired`. The response may contain a
`Location` header with a fresh nextLink, but S0 ignores it and starts a clean
full enumeration; that is the conservative path.

## 8. Ports

```rust
#[async_trait]
pub trait SyncGateway: Send + Sync {
    async fn delta(
        &self,
        cursor: Option<&DeltaToken>,
        cancel: &CancelToken,
    ) -> AppResult<DeltaPage>;
    async fn download_item(
        &self,
        item_id: &ItemId,
        sink: &mut dyn DownloadSink,
        cancel: &CancelToken,
    ) -> AppResult<u64>;
}

#[async_trait]
pub trait SyncStateStore: Send + Sync {
    async fn ensure_identity(
        &self,
        account_id: &AccountId,
        root_id: &ItemId,
        local_root: &Path,
    ) -> AppResult<bool>;
    async fn load_cursor(&self) -> AppResult<Option<DeltaToken>>;
    async fn save_cursor(&self, cursor: &DeltaToken) -> AppResult<()>;
    async fn clear_cursor(&self) -> AppResult<()>;
    async fn begin_resync(&self) -> AppResult<()>;
    async fn resync_pending(&self) -> AppResult<bool>;
    async fn finish_resync(&self, cursor: &DeltaToken) -> AppResult<()>;
    async fn apply_page(&self, page: &DeltaPage, root_id: &ItemId) -> AppResult<()>;
    async fn tombstone_unseen(&self, seen: &[ItemId]) -> AppResult<u32>;
    async fn load_items(&self) -> AppResult<Vec<SyncItem>>;
    async fn mark_dir_ready_if_revision(
        &self,
        id: &ItemId,
        expected: &str,
    ) -> AppResult<bool>;
    async fn mark_downloaded_if_revision(
        &self,
        id: &ItemId,
        expected: &str,
        size: u64,
        mtime: DateTime<Utc>,
        path: &str,
        local_hash: &str,
    ) -> AppResult<bool>;
    async fn record_not_found_if_revision(&self, id: &ItemId, expected: &str) -> AppResult<u32>;
    async fn mark_missing_if_revision(&self, id: &ItemId, expected: &str) -> AppResult<bool>;
    async fn mark_failed(&self, id: &ItemId, error: &str) -> AppResult<()>;
}

#[async_trait]
pub trait SyncLocalStore: Send + Sync {
    async fn create_root_dir(&self, path: &Path) -> AppResult<()>;
    async fn create_dir_all(&self, root: &Path, path: &Path) -> AppResult<()>;
    async fn canonicalize(&self, path: &Path) -> AppResult<PathBuf>;
    async fn is_symlink(&self, root: &Path, path: &Path) -> AppResult<bool>;
    async fn metadata(&self, root: &Path, path: &Path) -> AppResult<Option<LocalFileInfo>>;
    async fn read_dir_names(&self, root: &Path, path: &Path) -> AppResult<Vec<String>>;
    async fn write_file(&self, root: &Path, path: &Path, contents: &[u8]) -> AppResult<()>;
    async fn hash_file(&self, root: &Path, path: &Path) -> AppResult<String>;
    async fn create_sink(
        &self,
        root: &Path,
        path: &Path,
        transfer_id: &TransferId,
    ) -> AppResult<Box<dyn DownloadSink>>;
    async fn rename(&self, root: &Path, from: &Path, to: &Path) -> AppResult<()>;
    async fn remove_file(&self, root: &Path, path: &Path) -> AppResult<()>;
    async fn set_mtime(&self, root: &Path, path: &Path, mtime: DateTime<Utc>) -> AppResult<()>;
}

#[async_trait]
pub trait SyncRunGate: Send + Sync {
    async fn acquire(&self) -> Box<dyn SyncRunGuard>;
    async fn wait_idle(&self);
}
```

`SyncGateway` is implemented by `GraphClient`; `SyncLocalStore` by
`LocalFiles`; `SyncStateStore` by `SqliteSyncStore`.

## 9. Phases

### S0 — read-only mirror (implemented 2026-12-17)

- [x] domain sync models + path/revision/backup tests
- [x] application ports + `plan_mirror` + `SyncEngine::run_once` with fakes
- [x] Graph delta endpoint + wiremock contract tests
- [x] SQLite store + tempfile tests
- [x] `SyncLocalStore` implementation + tempfile tests
- [x] `AppServices::with_sync` and composition-root wiring
- [x] `cargo fmt/check/clippy/doc/test` green
- [x] `docs/PROGRESS.md` updated
- [ ] live-account read-only rehearsal (explicit user approval required)
- [ ] UI surface for choosing a sync root and starting a pass

S0 is complete when a fake drive with nested folders, new files, modified files,
a remote deletion, a 410 resync, and a locally modified destination mirrors
correctly and preserves the local file/backup.

### S1 — uploads

- local scan (mtime + size + hash) → pending uploads;
- new file → simple PUT / upload session;
- modified file → conditional update (`If-Match` cTag where available);
- local delete → remote delete only after an explicit confirmation and a
  threshold guard;
- persist upload session URL + committed bytes;
- reuse `TransferQueue` for concurrency and rate limits.

### S2 — bidirectional

- three-version rows and the pure planner;
- folders, moves, renames, name clashes;
- conflict copies, step memory, conditional commits;
- randomized convergence and crash-injection tests.

### S3 — real-time and UI

- `notify` watcher with self-event filtering and overflow rescan;
- Graph `GET /me/drive/root/subscriptions/socketIo` + `rust_socketio`;
- polling fallback (60 s while connected, 5 min otherwise);
- sync status page, pause/resume, conflict list;
- tray status.

## 10. Testing plan

| Layer | Tests |
|---|---|
| domain | `DeltaToken` redaction; revision precedence; path cycles/orphans; backup naming; `plan_mirror` ordering |
| application | fake gateway + in-memory store + tempdir: first sync, incremental, deletion stays local, 410 rescan, cursor after pages, failed download retry, local backup, short body rejected, folder rename, single-flight, local-delete repair, bounded 404 retry/tombstone, repeated cursor, post-commit size mismatch, failed-commit restore, sign-out gate |
| Graph | wiremock: first delta, nextLink, deltaLink, 410→ResyncRequired, untrusted host/userinfo/path, deleted facet, missing name/id, QuickXorHash mapping, HTTP-date Retry-After |
| SQLite | migration (v0/v1/v2/v3/v4→v5 plus a v5 database with missing tables), upsert preserves the downloaded baseline and parent COALESCE, tombstone, resync marker, orphan parent, oversized-size skip, corrupt-row skip, private file/dir modes, conditional mark/failure, bounded 404 counter |
| local | cap-std tempdir: create dirs, contained partial commit, backup rename, set mtime, symlink detection/escape, nofollow mtime |
| app | services wire without a live account |

No test may contact `graph.microsoft.com`. There is no sync live test yet; a
future read-only rehearsal must be opt-in (ignored by default) and must never log
tokens, URLs, or file contents.

## 11. Acceptance criteria for S0

1. A fake delta page with `root/folder/file.txt` creates `folder/` and downloads
   `file.txt` into the configured local root.
2. A second run with a deltaLink and no changes performs no download.
3. A changed `ctag` downloads the new content.
4. A remote `deleted` change leaves the local file in place and marks the row.
5. A path whose parent resolves outside the sync root (symlink) is rejected at
   every component, at any depth, before any bytes are written.
6. A `410 Gone` clears the cursor and performs a full rescan.
7. A local file modified after the last download is renamed to a
   `.pre-sync-<timestamp>` backup before the atomic commit; a failed transfer
   leaves the local file at its original path.
8. A failed page does not advance the cursor.
9. A revision change during a download prevents the conditional mark and the
   next run downloads the newer revision.
10. A short/truncated body is rejected before commit and leaves no destination.
11. A path change caused by a folder rename copies the child to the new path.
12. Two rows with one target path fault instead of overwriting each other.
13. A second concurrent `run_once` returns `Busy` without touching the disk.
14. A second process cannot open the state database (`flock`); the lock is
    released on drop.
15. A different account, root, or canonical local root clears the rows/cursor
    and forces a full rescan; the local files remain.
16. A non-empty root without the `.rundrive-sync:root` marker is refused.
17. A numeric-string delta size is accepted.
18. `cargo test --workspace --all-targets --locked` and
    `cargo clippy --workspace --all-targets --locked -- -D warnings` pass.

## 12. Open questions

- Whether to store a materialized path for large drives; S0 loads the snapshot
  and derives paths in Rust, which should be measured at 100k items before S1.
- A crash between the preserve rename and the commit is recovered by restoring
  the newest exact generated `.pre-sync-<timestamp>[-attempt]` sibling when the
  destination is missing; a full startup scan for orphaned backups is still
  future work.
- Older kernels without `openat2` fall back to cap-std's userspace resolver;
  it is not atomic against a same-directory racer. Current Linux targets
  (including Wayland and X11) use `openat2`. Existing symlink components are
  refused, but a concurrent swap
  between the component check and the cap-std operation is still a residual
  race inside the root.

- Whether S1 should upload mtime changes as content changes; Graph creates a new
  version for a mtime update, so the default is “content hash changes only”.
- Whether to use `quickxorhash` or implement the 160-bit hash locally. The crate
  is small and MIT/Apache; validate it against known OneDrive vectors before
  using it for conflict detection.
- Whether Socket.IO notifications are stable enough to enable by default; keep
  polling as the fallback and make the socket optional.
