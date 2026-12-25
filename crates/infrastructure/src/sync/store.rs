use std::path::Path;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rundrive_application::{AppResult, SyncStateStore};
use rundrive_domain::{
    AccountId, AppError, DeltaPage, DeltaToken, ItemId, ItemName, RemoteChange, SyncItem,
    SyncItemKind,
};
use rusqlite::{Connection, OptionalExtension, params};

const SCHEMA_TABLES: &str = r#"
CREATE TABLE IF NOT EXISTS meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS items (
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
"#;

const SCHEMA_INDEXES: &str = r#"
CREATE INDEX IF NOT EXISTS items_parent ON items(parent_id);
CREATE INDEX IF NOT EXISTS items_pending_files
    ON items(kind, deleted, downloaded_revision);
CREATE INDEX IF NOT EXISTS items_pending_dirs
    ON items(kind, deleted, dir_ready_revision);
"#;

/// SQLite-backed sync state.
///
/// A single connection is shared behind a mutex and every operation runs on a
/// blocking task. No lock is held across an HTTP request; the caller applies a
/// page, then downloads, then marks the row.
struct SyncDb {
    connection: Mutex<Connection>,
    // Declared after the connection so the connection is dropped before the
    // lock is released.
    _lock: Option<std::fs::File>,
}

pub struct SqliteSyncStore {
    db: Arc<SyncDb>,
}

impl SqliteSyncStore {
    pub fn open(path: &Path) -> AppResult<Self> {
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent).map_err(|error| {
                AppError::Io(format!(
                    "could not create the sync state directory {}: {error}",
                    parent.display()
                ))
            })?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700)).map_err(
                    |error| {
                        AppError::Io(format!(
                            "could not restrict the sync state directory {}: {error}",
                            parent.display()
                        ))
                    },
                )?;
            }
        }
        let lock = acquire_lock(path)?;
        let connection = Connection::open(path).map_err(map_sql)?;
        let store = Self::from_connection(connection, Some(lock))?;
        // Enable WAL and migrate before chmodding: the pragma and schema setup
        // create the -wal/-shm sidecars, so hardening them afterwards covers
        // files that did not exist yet.
        harden_database_files(path)?;
        Ok(store)
    }

    pub fn open_in_memory() -> AppResult<Self> {
        let connection = Connection::open_in_memory().map_err(map_sql)?;
        Self::from_connection(connection, None)
    }

    fn from_connection(mut connection: Connection, lock: Option<std::fs::File>) -> AppResult<Self> {
        connection
            .execute_batch(
                "PRAGMA journal_mode = WAL;
                 PRAGMA foreign_keys = ON;
                 PRAGMA busy_timeout = 5000;",
            )
            .map_err(map_sql)?;
        migrate(&mut connection)?;
        Ok(Self {
            db: Arc::new(SyncDb {
                connection: Mutex::new(connection),
                _lock: lock,
            }),
        })
    }

    async fn call<T, F>(&self, operation: F) -> AppResult<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> AppResult<T> + Send + 'static,
    {
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            let mut connection = db
                .connection
                .lock()
                .map_err(|_| AppError::Other("the sync state lock was poisoned".to_string()))?;
            operation(&mut connection)
        })
        .await
        .map_err(|error| AppError::Io(format!("sync state task failed: {error}")))?
    }
}

#[cfg(unix)]
fn harden_database_files(path: &Path) -> AppResult<()> {
    use std::os::unix::fs::PermissionsExt;
    for suffix in ["", "-wal", "-shm"] {
        let candidate = if suffix.is_empty() {
            path.to_path_buf()
        } else {
            std::path::PathBuf::from(format!("{}{suffix}", path.display()))
        };
        match std::fs::set_permissions(&candidate, std::fs::Permissions::from_mode(0o600)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(AppError::Io(format!(
                    "could not restrict the sync state file {}: {error}",
                    candidate.display()
                )));
            }
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn harden_database_files(_path: &Path) -> AppResult<()> {
    Ok(())
}

fn acquire_lock(path: &Path) -> AppResult<std::fs::File> {
    let lock_path = path.with_extension("lock");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .map_err(|error| {
            AppError::Io(format!(
                "could not open the sync lock {}: {error}",
                lock_path.display()
            ))
        })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&lock_path, std::fs::Permissions::from_mode(0o600)).map_err(
            |error| {
                AppError::Io(format!(
                    "could not restrict the sync lock {}: {error}",
                    lock_path.display()
                ))
            },
        )?;
    }
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(lock),
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(AppError::Conflict(
                    "another RunDrive process is using the sync state".to_string(),
                ));
            }
            Err(std::fs::TryLockError::Error(error))
                if error.kind() == std::io::ErrorKind::Interrupted =>
            {
                continue;
            }
            Err(std::fs::TryLockError::Error(error)) => {
                return Err(AppError::Io(format!(
                    "could not lock the sync state: {error}"
                )));
            }
        }
    }
}

fn ensure_column(
    connection: &Connection,
    table: &str,
    column: &str,
    declaration: &str,
) -> AppResult<()> {
    let mut statement = connection
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(map_sql)?;
    let mut exists = false;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(map_sql)?;
    for name in rows {
        if name.map_err(map_sql)? == column {
            exists = true;
            break;
        }
    }
    drop(statement);
    if !exists {
        connection
            .execute(
                &format!("ALTER TABLE {table} ADD COLUMN {column} {declaration}"),
                [],
            )
            .map_err(map_sql)?;
    }
    Ok(())
}

const SCHEMA_VERSION: i64 = 5;

fn migrate(connection: &mut Connection) -> AppResult<()> {
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(map_sql)?;
    if version == SCHEMA_VERSION {
        return Ok(());
    }
    if !(0..=SCHEMA_VERSION).contains(&version) {
        return Err(AppError::Configuration(format!(
            "sync state schema version {version} is not supported"
        )));
    }
    let transaction = connection.transaction().map_err(map_sql)?;
    // Every older version heals to the same schema idempotently: a legacy
    // database may already contain an `items` table with a stale version and a
    // missing column, so ensure all columns rather than branching per version.
    transaction.execute_batch(SCHEMA_TABLES).map_err(map_sql)?;
    for (column, declaration) in [
        ("downloaded_revision", "TEXT"),
        ("downloaded_size", "INTEGER"),
        ("downloaded_mtime", "TEXT"),
        ("downloaded_path", "TEXT"),
        ("downloaded_local_hash", "TEXT"),
        ("dir_ready_revision", "TEXT"),
        ("last_error", "TEXT"),
        ("not_found_count", "INTEGER NOT NULL DEFAULT 0"),
    ] {
        ensure_column(&transaction, "items", column, declaration)?;
    }
    transaction.execute_batch(SCHEMA_INDEXES).map_err(map_sql)?;
    transaction
        .pragma_update(None, "user_version", SCHEMA_VERSION)
        .map_err(map_sql)?;
    transaction.commit().map_err(map_sql)?;
    Ok(())
}

#[async_trait]
impl SyncStateStore for SqliteSyncStore {
    async fn ensure_identity(
        &self,
        account_id: &AccountId,
        root_id: &ItemId,
        local_root: &Path,
    ) -> AppResult<bool> {
        let account = account_id.as_str().to_string();
        let root = root_id.as_str().to_string();
        let local = encode_local_root(local_root);
        self.call(move |connection| {
            let transaction = connection.transaction().map_err(map_sql)?;
            let existing_account: Option<String> = transaction
                .query_row(
                    "SELECT value FROM meta WHERE key = 'account_id'",
                    [],
                    |row| row.get(0),
                )
                .optional()
                .map_err(map_sql)?;
            let existing_root: Option<String> = transaction
                .query_row("SELECT value FROM meta WHERE key = 'root_id'", [], |row| {
                    row.get(0)
                })
                .optional()
                .map_err(map_sql)?;
            let existing_local: Option<String> = transaction
                .query_row(
                    "SELECT value FROM meta WHERE key = 'local_root'",
                    [],
                    |row| row.get(0),
                )
                .optional()
                .map_err(map_sql)?;

            let changed = existing_account.as_deref() != Some(account.as_str())
                || existing_root.as_deref() != Some(root.as_str())
                || existing_local.as_deref() != Some(local.as_str());
            if changed {
                transaction
                    .execute("DELETE FROM items", [])
                    .map_err(map_sql)?;
                transaction
                    .execute(
                        "DELETE FROM meta WHERE key IN ('delta_link', 'resync_pending')",
                        [],
                    )
                    .map_err(map_sql)?;
                for (key, value) in [
                    ("account_id", &account),
                    ("root_id", &root),
                    ("local_root", &local),
                ] {
                    transaction
                        .execute(
                            "INSERT INTO meta (key, value) VALUES (?1, ?2)
                             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                            params![key, value],
                        )
                        .map_err(map_sql)?;
                }
            }
            transaction.commit().map_err(map_sql)?;
            Ok(changed)
        })
        .await
    }

    async fn load_cursor(&self) -> AppResult<Option<DeltaToken>> {
        self.call(|connection| {
            let value: Option<String> = connection
                .query_row(
                    "SELECT value FROM meta WHERE key = 'delta_link'",
                    [],
                    |row| row.get(0),
                )
                .optional()
                .map_err(map_sql)?;
            value
                .map(DeltaToken::new)
                .transpose()
                .map_err(AppError::from)
        })
        .await
    }

    async fn save_cursor(&self, cursor: &DeltaToken) -> AppResult<()> {
        let value = cursor.as_str().to_string();
        self.call(move |connection| {
            connection
                .execute(
                    "INSERT INTO meta (key, value) VALUES ('delta_link', ?1)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    params![value],
                )
                .map_err(map_sql)?;
            Ok(())
        })
        .await
    }

    async fn clear_cursor(&self) -> AppResult<()> {
        self.call(|connection| {
            connection
                .execute("DELETE FROM meta WHERE key = 'delta_link'", [])
                .map_err(map_sql)?;
            Ok(())
        })
        .await
    }

    async fn begin_resync(&self) -> AppResult<()> {
        self.call(|connection| {
            let transaction = connection.transaction().map_err(map_sql)?;
            transaction
                .execute("DELETE FROM meta WHERE key = 'delta_link'", [])
                .map_err(map_sql)?;
            transaction
                .execute(
                    "INSERT INTO meta (key, value) VALUES ('resync_pending', '1')
                     ON CONFLICT(key) DO UPDATE SET value = '1'",
                    [],
                )
                .map_err(map_sql)?;
            transaction.commit().map_err(map_sql)?;
            Ok(())
        })
        .await
    }

    async fn resync_pending(&self) -> AppResult<bool> {
        self.call(|connection| {
            let value: Option<String> = connection
                .query_row(
                    "SELECT value FROM meta WHERE key = 'resync_pending'",
                    [],
                    |row| row.get(0),
                )
                .optional()
                .map_err(map_sql)?;
            Ok(value.is_some())
        })
        .await
    }

    async fn finish_resync(&self, cursor: &DeltaToken) -> AppResult<()> {
        let value = cursor.as_str().to_string();
        self.call(move |connection| {
            let transaction = connection.transaction().map_err(map_sql)?;
            transaction
                .execute(
                    "INSERT INTO meta (key, value) VALUES ('delta_link', ?1)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    params![value],
                )
                .map_err(map_sql)?;
            transaction
                .execute("DELETE FROM meta WHERE key = 'resync_pending'", [])
                .map_err(map_sql)?;
            transaction.commit().map_err(map_sql)?;
            Ok(())
        })
        .await
    }

    async fn apply_page(&self, page: &DeltaPage, root_id: &ItemId) -> AppResult<()> {
        let page = page.clone();
        let root_id = root_id.clone();
        self.call(move |connection| {
            let transaction = connection.transaction().map_err(map_sql)?;
            for change in page.changes() {
                match change {
                    RemoteChange::Upsert(item) => {
                        let is_root = item.id() == &root_id;
                        let parent_id = if is_root {
                            None
                        } else {
                            item.parent_id().map(|parent| parent.as_str().to_string())
                        };
                        let Ok(size) = i64::try_from(item.version().size()) else {
                            tracing::warn!(
                                item = %item.id(),
                                size = item.version().size(),
                                "skipping a sync item whose size does not fit SQLite"
                            );
                            continue;
                        };
                        transaction
                            .execute(
                                "INSERT INTO items
                                   (cloud_id, parent_id, name, kind, revision, size, mtime,
                                    deleted)
                                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0)
                                 ON CONFLICT(cloud_id) DO UPDATE SET
                                   parent_id = COALESCE(excluded.parent_id, items.parent_id),
                                   name = excluded.name,
                                   kind = excluded.kind,
                                   revision = excluded.revision,
                                   size = excluded.size,
                                   mtime = excluded.mtime,
                                   deleted = 0,
                                   last_error = NULL,
                                   not_found_count = 0",
                                params![
                                    item.id().as_str(),
                                    parent_id,
                                    item.name().as_str(),
                                    item.kind().as_str(),
                                    item.revision(),
                                    size,
                                    item.version().mtime().to_rfc3339(),
                                ],
                            )
                            .map_err(map_sql)?;
                    }
                    RemoteChange::Delete { id } => {
                        let changed = transaction
                            .execute(
                                "UPDATE items SET
                                   deleted = 1,
                                   downloaded_revision = NULL,
                                   downloaded_size = NULL,
                                   downloaded_mtime = NULL,
                                   downloaded_path = NULL,
                                   downloaded_local_hash = NULL,
                                   dir_ready_revision = NULL,
                                   last_error = NULL,
                                   not_found_count = 0
                                 WHERE cloud_id = ?1",
                                params![id.as_str()],
                            )
                            .map_err(map_sql)?;
                        if changed == 0 {
                            transaction
                                .execute(
                                    "INSERT INTO items
                                       (cloud_id, parent_id, name, kind, revision, size,
                                        mtime, deleted)
                                     VALUES (?1, NULL, NULL, 'file', 'deleted', 0, ?2, 1)",
                                    params![id.as_str(), DateTime::<Utc>::UNIX_EPOCH.to_rfc3339()],
                                )
                                .map_err(map_sql)?;
                        }
                    }
                }
            }
            transaction.commit().map_err(map_sql)?;
            Ok(())
        })
        .await
    }

    async fn tombstone_unseen(&self, seen: &[ItemId]) -> AppResult<u32> {
        let seen: Vec<String> = seen.iter().map(|id| id.as_str().to_string()).collect();
        self.call(move |connection| {
            let transaction = connection.transaction().map_err(map_sql)?;
            transaction
                .execute_batch(
                    "CREATE TEMP TABLE IF NOT EXISTS resync_seen (
                         cloud_id TEXT PRIMARY KEY
                     );
                     DELETE FROM resync_seen;",
                )
                .map_err(map_sql)?;
            {
                let mut statement = transaction
                    .prepare("INSERT OR IGNORE INTO resync_seen (cloud_id) VALUES (?1)")
                    .map_err(map_sql)?;
                for id in &seen {
                    statement.execute(params![id]).map_err(map_sql)?;
                }
            }
            let changed = transaction
                .execute(
                    "UPDATE items SET
                       deleted = 1,
                       downloaded_revision = NULL,
                       downloaded_size = NULL,
                       downloaded_mtime = NULL,
                       downloaded_path = NULL,
                       downloaded_local_hash = NULL,
                       dir_ready_revision = NULL,
                       last_error = NULL,
                       not_found_count = 0
                     WHERE deleted = 0
                       AND cloud_id NOT IN (SELECT cloud_id FROM resync_seen)",
                    [],
                )
                .map_err(map_sql)?;
            transaction
                .execute("DELETE FROM resync_seen", [])
                .map_err(map_sql)?;
            transaction.commit().map_err(map_sql)?;
            Ok(changed as u32)
        })
        .await
    }

    async fn load_items(&self) -> AppResult<Vec<SyncItem>> {
        self.call(|connection| {
            let mut statement = connection
                .prepare(
                    "SELECT cloud_id, parent_id, name, kind, revision, size, mtime,
                            deleted, downloaded_revision, downloaded_size,
                            downloaded_mtime, downloaded_path, downloaded_local_hash,
                            dir_ready_revision, last_error
                     FROM items",
                )
                .map_err(map_sql)?;
            let rows = statement
                .query_map([], |row| {
                    Ok(RawItem {
                        cloud_id: row.get(0)?,
                        parent_id: row.get(1)?,
                        name: row.get(2)?,
                        kind: row.get(3)?,
                        revision: row.get(4)?,
                        size: row.get(5)?,
                        mtime: row.get(6)?,
                        deleted: row.get(7)?,
                        downloaded_revision: row.get(8)?,
                        downloaded_size: row.get(9)?,
                        downloaded_mtime: row.get(10)?,
                        downloaded_path: row.get(11)?,
                        downloaded_local_hash: row.get(12)?,
                        dir_ready_revision: row.get(13)?,
                        last_error: row.get(14)?,
                    })
                })
                .map_err(map_sql)?;

            let mut items = Vec::new();
            for row in rows {
                let raw = match row {
                    Ok(raw) => raw,
                    Err(error) => {
                        tracing::warn!(%error, "skipping an unreadable sync state row");
                        continue;
                    }
                };
                match raw.into_domain() {
                    Ok(item) => items.push(item),
                    Err(error) => {
                        tracing::warn!(%error, "skipping a corrupt sync state row");
                    }
                }
            }
            Ok(items)
        })
        .await
    }

    async fn mark_dir_ready_if_revision(&self, id: &ItemId, expected: &str) -> AppResult<bool> {
        let id = id.as_str().to_string();
        let expected = expected.to_string();
        self.call(move |connection| {
            let changed = connection
                .execute(
                    "UPDATE items
                     SET dir_ready_revision = ?2, last_error = NULL, not_found_count = 0
                     WHERE cloud_id = ?1 AND revision = ?2 AND deleted = 0",
                    params![id, expected],
                )
                .map_err(map_sql)?;
            Ok(changed == 1)
        })
        .await
    }

    async fn mark_downloaded_if_revision(
        &self,
        id: &ItemId,
        expected: &str,
        size: u64,
        mtime: DateTime<Utc>,
        path: &str,
        local_hash: &str,
    ) -> AppResult<bool> {
        let id = id.as_str().to_string();
        let expected = expected.to_string();
        let size = i64::try_from(size)
            .map_err(|_| AppError::Protocol("item size does not fit SQLite".to_string()))?;
        let mtime = mtime.to_rfc3339();
        let path = path.to_string();
        let local_hash = local_hash.to_string();
        self.call(move |connection| {
            let changed = connection
                .execute(
                    "UPDATE items
                     SET downloaded_revision = ?2,
                         downloaded_size = ?3,
                         downloaded_mtime = ?4,
                         downloaded_path = ?5,
                         downloaded_local_hash = ?6,
                         last_error = NULL,
                         not_found_count = 0
                     WHERE cloud_id = ?1 AND revision = ?2 AND deleted = 0",
                    params![id, expected, size, mtime, path, local_hash],
                )
                .map_err(map_sql)?;
            Ok(changed == 1)
        })
        .await
    }

    async fn record_not_found_if_revision(&self, id: &ItemId, expected: &str) -> AppResult<u32> {
        let id = id.as_str().to_string();
        let expected = expected.to_string();
        self.call(move |connection| {
            let transaction = connection.transaction().map_err(map_sql)?;
            let changed = transaction
                .execute(
                    "UPDATE items
                     SET not_found_count = not_found_count + 1,
                         last_error = 'the content is not available yet; will retry'
                     WHERE cloud_id = ?1 AND revision = ?2 AND deleted = 0",
                    params![id, expected],
                )
                .map_err(map_sql)?;
            if changed == 0 {
                transaction.commit().map_err(map_sql)?;
                return Ok(0);
            }
            let count: i64 = transaction
                .query_row(
                    "SELECT not_found_count FROM items WHERE cloud_id = ?1",
                    params![id],
                    |row| row.get(0),
                )
                .map_err(map_sql)?;
            transaction.commit().map_err(map_sql)?;
            Ok(u32::try_from(count).unwrap_or(u32::MAX))
        })
        .await
    }

    async fn mark_missing_if_revision(&self, id: &ItemId, expected: &str) -> AppResult<bool> {
        let id = id.as_str().to_string();
        let expected = expected.to_string();
        self.call(move |connection| {
            let changed = connection
                .execute(
                    "UPDATE items
                     SET deleted = 1,
                         downloaded_revision = NULL,
                         downloaded_size = NULL,
                         downloaded_mtime = NULL,
                         downloaded_path = NULL,
                         downloaded_local_hash = NULL,
                         dir_ready_revision = NULL,
                         not_found_count = 0,
                         last_error = NULL
                     WHERE cloud_id = ?1 AND revision = ?2 AND deleted = 0",
                    params![id, expected],
                )
                .map_err(map_sql)?;
            Ok(changed == 1)
        })
        .await
    }

    async fn mark_failed(&self, id: &ItemId, error: &str) -> AppResult<()> {
        let id = id.as_str().to_string();
        let error = truncate(error, 300);
        self.call(move |connection| {
            connection
                .execute(
                    "UPDATE items SET last_error = ?2 WHERE cloud_id = ?1",
                    params![id, error],
                )
                .map_err(map_sql)?;
            Ok(())
        })
        .await
    }
}

struct RawItem {
    cloud_id: String,
    parent_id: Option<String>,
    name: Option<String>,
    kind: String,
    revision: String,
    size: i64,
    mtime: String,
    deleted: i64,
    downloaded_revision: Option<String>,
    downloaded_size: Option<i64>,
    downloaded_mtime: Option<String>,
    downloaded_path: Option<String>,
    downloaded_local_hash: Option<String>,
    dir_ready_revision: Option<String>,
    last_error: Option<String>,
}

impl RawItem {
    fn into_domain(self) -> AppResult<SyncItem> {
        let kind = match self.kind.as_str() {
            "file" => SyncItemKind::File,
            "folder" => SyncItemKind::Folder,
            other => {
                return Err(AppError::Protocol(format!(
                    "unknown stored item kind {other:?}"
                )));
            }
        };
        let size = u64::try_from(self.size)
            .map_err(|_| AppError::Protocol("stored item size is negative".to_string()))?;
        let downloaded_size = self
            .downloaded_size
            .map(|size| {
                u64::try_from(size)
                    .map_err(|_| AppError::Protocol("stored download size is negative".to_string()))
            })
            .transpose()?;
        let mut item = SyncItem::new(
            ItemId::new(self.cloud_id)?,
            self.parent_id.map(ItemId::new).transpose()?,
            self.name.map(ItemName::new).transpose()?,
            kind,
            self.revision,
            size,
            parse_mtime(&self.mtime)?,
        );
        item.deleted = self.deleted != 0;
        item.downloaded_revision = self.downloaded_revision;
        item.downloaded_size = downloaded_size;
        item.downloaded_mtime = self
            .downloaded_mtime
            .as_deref()
            .map(parse_mtime)
            .transpose()?;
        item.downloaded_path = self.downloaded_path;
        item.downloaded_local_hash = self.downloaded_local_hash;
        item.dir_ready_revision = self.dir_ready_revision;
        item.last_error = self.last_error;
        Ok(item)
    }
}

fn encode_local_root(path: &Path) -> String {
    #[cfg(unix)]
    {
        use std::fmt::Write;
        use std::os::unix::ffi::OsStrExt;
        let bytes = path.as_os_str().as_bytes();
        let mut encoded = String::with_capacity(4 + bytes.len() * 2);
        encoded.push_str("hex:");
        for byte in bytes {
            let _ = write!(encoded, "{byte:02x}");
        }
        encoded
    }
    #[cfg(not(unix))]
    {
        format!("str:{}", path.to_string_lossy())
    }
}

fn parse_mtime(raw: &str) -> AppResult<DateTime<Utc>> {
    Ok(DateTime::parse_from_rfc3339(raw)
        .map_err(|error| AppError::Protocol(format!("invalid stored mtime: {error}")))?
        .with_timezone(&Utc))
}

fn truncate(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        value.to_string()
    } else {
        value.chars().take(max).collect()
    }
}

fn map_sql(error: rusqlite::Error) -> AppError {
    AppError::Io(format!("sync state database error: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_keeps_at_most_the_limit() {
        assert_eq!(truncate("abcdef", 3), "abc");
        assert_eq!(truncate("ab", 3), "ab");
    }
}
