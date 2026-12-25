//! Pure sync models and the read-only mirror planner.
//!
//! Nothing in this module performs IO. The state database and the Graph client
//! live in `application`/`infrastructure`; this module only describes what a
//! remote delta page means, what a local row looks like, and which steps should
//! run next.

use std::collections::{HashMap, HashSet};
use std::fmt;

use chrono::{DateTime, Utc};
use thiserror::Error;

use crate::error::DomainError;
use crate::ids::{ItemId, PageToken};
use crate::path::ItemName;

const DELTA_TOKEN_MAX_BYTES: usize = 256 * 1024;
const NAME_MAX_BYTES: usize = 255;
const CONTENT_HASH_MAX_CHARS: usize = 256;
/// Maximum number of non-root items a path walk may visit. The walk faults
/// with a cycle on the next item, preserving the historical `seen.len() > 4096`
/// guard.
const MAX_PATH_ITEMS: usize = 4097;

/// An opaque Graph delta cursor: either a `@odata.nextLink` or an
/// `@odata.deltaLink`.
///
/// The value is a full Graph URL carrying a service cursor. It is never parsed
/// or constructed by RunDrive, and `Debug` never prints it.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct DeltaToken(String);

impl DeltaToken {
    pub fn new(raw: impl Into<String>) -> Result<Self, DomainError> {
        let raw = raw.into();
        if raw.trim().is_empty() {
            return Err(DomainError::InvalidValue {
                field: "delta token",
                reason: "must not be empty".to_string(),
            });
        }
        if raw.chars().any(char::is_control) {
            return Err(DomainError::InvalidValue {
                field: "delta token",
                reason: "must not contain control characters".to_string(),
            });
        }
        if raw.len() > DELTA_TOKEN_MAX_BYTES {
            return Err(DomainError::InvalidValue {
                field: "delta token",
                reason: "is too long".to_string(),
            });
        }
        Ok(Self(raw))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for DeltaToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DeltaToken(<opaque>)")
    }
}

/// The base64 QuickXorHash Graph reports for a file.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct ContentHash(String);

impl ContentHash {
    pub fn new(raw: impl Into<String>) -> Result<Self, DomainError> {
        let raw = raw.into();
        if raw.is_empty() {
            return Err(DomainError::InvalidValue {
                field: "content hash",
                reason: "must not be empty".to_string(),
            });
        }
        if raw.chars().any(char::is_control) {
            return Err(DomainError::InvalidValue {
                field: "content hash",
                reason: "must not contain control characters".to_string(),
            });
        }
        if raw.chars().count() > CONTENT_HASH_MAX_CHARS {
            return Err(DomainError::InvalidValue {
                field: "content hash",
                reason: "is too long".to_string(),
            });
        }
        Ok(Self(raw))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ContentHash(<opaque>)")
    }
}

/// The remote version of one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteVersion {
    size: u64,
    mtime: DateTime<Utc>,
    hash: Option<ContentHash>,
    ctag: Option<String>,
}

impl RemoteVersion {
    pub fn new(
        size: u64,
        mtime: DateTime<Utc>,
        hash: Option<ContentHash>,
        ctag: Option<String>,
    ) -> Self {
        Self {
            size,
            mtime,
            hash,
            ctag,
        }
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn mtime(&self) -> DateTime<Utc> {
        self.mtime
    }

    pub fn hash(&self) -> Option<&ContentHash> {
        self.hash.as_ref()
    }

    pub fn ctag(&self) -> Option<&str> {
        self.ctag.as_deref()
    }

    /// The identity used to decide whether a local copy is current.
    ///
    /// `cTag` is the server's content tag; QuickXorHash is the fallback when a
    /// response omits it. Size and mtime are the last resort, because mtime has
    /// one-second precision and can change without content changing.
    pub fn revision(&self) -> String {
        if let Some(ctag) = &self.ctag {
            return format!("c:{ctag}");
        }
        if let Some(hash) = &self.hash {
            return format!("h:{}:{}", hash.as_str(), self.size);
        }
        format!("m:{}:{}", self.size, self.mtime.timestamp_millis())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SyncItemKind {
    File,
    Folder,
}

impl SyncItemKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Folder => "folder",
        }
    }
}

/// One item from a delta page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteItem {
    id: ItemId,
    parent_id: Option<ItemId>,
    name: ItemName,
    kind: SyncItemKind,
    version: RemoteVersion,
}

impl RemoteItem {
    pub fn new(
        id: ItemId,
        parent_id: Option<ItemId>,
        name: ItemName,
        kind: SyncItemKind,
        version: RemoteVersion,
    ) -> Self {
        Self {
            id,
            parent_id,
            name,
            kind,
            version,
        }
    }

    pub fn id(&self) -> &ItemId {
        &self.id
    }

    pub fn parent_id(&self) -> Option<&ItemId> {
        self.parent_id.as_ref()
    }

    pub fn name(&self) -> &ItemName {
        &self.name
    }

    pub fn kind(&self) -> SyncItemKind {
        self.kind
    }

    pub fn version(&self) -> &RemoteVersion {
        &self.version
    }

    /// The current revision for both files and folders.
    ///
    /// A folder's identity is its placement (parent + name), so a rename
    /// invalidates the local directory even though the folder has no content.
    pub fn revision(&self) -> String {
        match self.kind {
            SyncItemKind::File => self.version.revision(),
            SyncItemKind::Folder => placement_revision(self.parent_id.as_ref(), &self.name),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteChange {
    Upsert(RemoteItem),
    Delete { id: ItemId },
}

/// One page of a Graph delta response.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DeltaPage {
    changes: Vec<RemoteChange>,
    next_link: Option<PageToken>,
    delta_link: Option<DeltaToken>,
}

impl DeltaPage {
    pub fn new(
        changes: Vec<RemoteChange>,
        next_link: Option<PageToken>,
        delta_link: Option<DeltaToken>,
    ) -> Self {
        Self {
            changes,
            next_link,
            delta_link,
        }
    }

    pub fn changes(&self) -> &[RemoteChange] {
        &self.changes
    }

    pub fn next_link(&self) -> Option<&PageToken> {
        self.next_link.as_ref()
    }

    pub fn delta_link(&self) -> Option<&DeltaToken> {
        self.delta_link.as_ref()
    }
}

/// A persisted row in the local sync state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncItem {
    pub id: ItemId,
    pub parent_id: Option<ItemId>,
    /// `None` only for a tombstone whose name was never known.
    pub name: Option<ItemName>,
    pub kind: SyncItemKind,
    /// The current remote revision (content for files, placement for folders).
    pub revision: String,
    pub size: u64,
    pub mtime: DateTime<Utc>,
    pub deleted: bool,
    pub downloaded_revision: Option<String>,
    pub downloaded_size: Option<u64>,
    pub downloaded_mtime: Option<DateTime<Utc>>,
    /// The relative path (components joined with `/`) of the committed copy.
    /// A folder rename changes this without changing the file revision, so the
    /// planner must copy the file to the new path.
    pub downloaded_path: Option<String>,
    /// BLAKE3 of the committed local bytes. Used to detect a local edit that
    /// preserves the size and mtime.
    pub downloaded_local_hash: Option<String>,
    pub dir_ready_revision: Option<String>,
    pub last_error: Option<String>,
}

impl SyncItem {
    pub fn new(
        id: ItemId,
        parent_id: Option<ItemId>,
        name: Option<ItemName>,
        kind: SyncItemKind,
        revision: String,
        size: u64,
        mtime: DateTime<Utc>,
    ) -> Self {
        Self {
            id,
            parent_id,
            name,
            kind,
            revision,
            size,
            mtime,
            deleted: false,
            downloaded_revision: None,
            downloaded_size: None,
            downloaded_mtime: None,
            downloaded_path: None,
            downloaded_local_hash: None,
            dir_ready_revision: None,
            last_error: None,
        }
    }

    pub fn with_downloaded(mut self, revision: String, size: u64, mtime: DateTime<Utc>) -> Self {
        self.downloaded_revision = Some(revision);
        self.downloaded_size = Some(size);
        self.downloaded_mtime = Some(mtime);
        self
    }

    pub fn with_downloaded_path(mut self, path: impl Into<String>) -> Self {
        self.downloaded_path = Some(path.into());
        self
    }

    pub fn with_dir_ready(mut self, revision: String) -> Self {
        self.dir_ready_revision = Some(revision);
        self
    }

    pub fn deleted(mut self) -> Self {
        self.deleted = true;
        self
    }
}

/// A folder that still needs its local directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingDir {
    pub id: ItemId,
    pub path: Vec<ItemName>,
    pub revision: String,
}

/// A file that still needs to be downloaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingFile {
    pub id: ItemId,
    pub path: Vec<ItemName>,
    pub revision: String,
    pub size: u64,
    pub mtime: DateTime<Utc>,
}

/// An item the state database believes is already materialized.
///
/// The engine re-checks these against the local filesystem so a file deleted
/// locally (or lost with a disk) is restored on the next run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentItem {
    pub id: ItemId,
    pub path: Vec<ItemName>,
    pub kind: SyncItemKind,
    pub revision: String,
    pub size: u64,
    pub mtime: DateTime<Utc>,
}

/// One action the S0 engine can execute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MirrorStep {
    EnsureDir(PendingDir),
    Download(PendingFile),
}

/// A row that cannot be planned safely (orphan, cycle, missing name).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanFault {
    pub id: ItemId,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MirrorPlan {
    pub steps: Vec<MirrorStep>,
    pub faults: Vec<PlanFault>,
    /// Items that are current according to the state database and should be
    /// checked against the local filesystem before the run is called clean.
    pub current: Vec<CurrentItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SyncPathError {
    #[error("item {0} is an orphan: its parent is missing from the state database")]
    Orphan(ItemId),
    #[error("item {0} is inside a deleted folder")]
    DeletedAncestor(ItemId),
    #[error("item {0} is part of a parent cycle")]
    Cycle(ItemId),
    #[error("item {0} has no name")]
    MissingName(ItemId),
    #[error("item {id} has a name that cannot be represented locally: {reason}")]
    InvalidName { id: ItemId, reason: String },
}

/// Plans the S0 read-only mirror.
///
/// The function is pure: it receives the complete, bounded state snapshot and
/// returns ordered steps plus faults. Directories are created before files, and
/// parents before children, so a step never depends on a later step.
pub fn plan_mirror(root: &ItemId, items: &[SyncItem]) -> MirrorPlan {
    let index: HashMap<&ItemId, &SyncItem> = items.iter().map(|item| (&item.id, item)).collect();
    let mut bases: HashMap<ItemId, NodeBase> = HashMap::new();
    let mut stack = Vec::new();
    let mut stack_pos = HashMap::new();
    let mut resolved = Vec::new();
    let mut faults = Vec::new();

    for item in items {
        if item.deleted || &item.id == root {
            continue;
        }
        ensure_base(
            &item.id,
            root,
            &index,
            &mut bases,
            &mut stack,
            &mut stack_pos,
        );
        let base = bases
            .get(&item.id)
            .expect("base resolution must memoize the queried item");
        match resolve_item_path(&item.id, root, &index, base) {
            Ok(path) => resolved.push((item, path)),
            // Descendants of a tombstoned folder stay local in S0; skipping
            // them keeps the report clean until the folder is revived.
            Err(SyncPathError::DeletedAncestor(_)) => {}
            Err(error) => faults.push(PlanFault {
                id: item.id.clone(),
                message: error.to_string(),
            }),
        }
    }

    // Two rows must never be written to one path. A corrupt state database or
    // a malformed delta response can otherwise make one item overwrite another
    // while both rows are marked current. Count every resolved item, not only
    // the pending ones.
    let mut path_counts: HashMap<String, usize> = HashMap::new();
    for (_, path) in &resolved {
        *path_counts.entry(path_key(path)).or_default() += 1;
    }
    let duplicates: HashSet<String> = path_counts
        .into_iter()
        .filter_map(|(path, count)| (count > 1).then_some(path))
        .collect();
    if !duplicates.is_empty() {
        resolved.retain(|(item, path)| {
            let key = path_key(path);
            if duplicates.contains(&key) {
                faults.push(PlanFault {
                    id: item.id.clone(),
                    message: format!("duplicate target path {key}"),
                });
                false
            } else {
                true
            }
        });
    }

    let mut dirs = Vec::new();
    let mut files = Vec::new();
    let mut current = Vec::new();

    for (item, path) in resolved {
        match item.kind {
            SyncItemKind::Folder => {
                if item.dir_ready_revision.as_deref() != Some(item.revision.as_str()) {
                    dirs.push(PendingDir {
                        id: item.id.clone(),
                        path,
                        revision: item.revision.clone(),
                    });
                } else {
                    current.push(CurrentItem {
                        id: item.id.clone(),
                        path,
                        kind: SyncItemKind::Folder,
                        revision: item.revision.clone(),
                        size: 0,
                        mtime: item.mtime,
                    });
                }
            }
            SyncItemKind::File => {
                let current_path = path_key(&path);
                if item.downloaded_revision.as_deref() != Some(item.revision.as_str())
                    || item.downloaded_path.as_deref() != Some(current_path.as_str())
                {
                    files.push(PendingFile {
                        id: item.id.clone(),
                        path,
                        revision: item.revision.clone(),
                        size: item.size,
                        mtime: item.mtime,
                    });
                } else {
                    current.push(CurrentItem {
                        id: item.id.clone(),
                        path,
                        kind: SyncItemKind::File,
                        revision: item.revision.clone(),
                        size: item.size,
                        mtime: item.mtime,
                    });
                }
            }
        }
    }

    dirs.sort_by(|left, right| {
        left.path
            .len()
            .cmp(&right.path.len())
            .then_with(|| left.path.cmp(&right.path))
    });
    files.sort_by(|left, right| left.path.cmp(&right.path));

    let mut steps = Vec::with_capacity(dirs.len() + files.len());
    steps.extend(dirs.into_iter().map(MirrorStep::EnsureDir));
    steps.extend(files.into_iter().map(MirrorStep::Download));
    MirrorPlan {
        steps,
        faults,
        current,
    }
}

/// The parent-chain outcome for one item, memoized before applying the walk
/// depth guard for a particular query.
#[derive(Debug, Clone)]
enum NodeBase {
    /// The chain reaches the sync root after this many non-root items.
    Root { depth: usize },
    /// The chain terminates at a locally invalid/missing item this many steps
    /// above the queried item.
    Error {
        error: SyncPathError,
        distance: usize,
    },
    /// The chain repeats `entry` this many steps above the queried item.
    Cycle { entry: ItemId, distance: usize },
}

enum LocalNode {
    Error(SyncPathError),
    Valid { parent: ItemId },
}

/// Classifies one item without looking at its parent chain. Ordering matches
/// the original per-walk checks: existence, deletion, name presence, name
/// validity, then parent presence.
fn classify_local(id: &ItemId, index: &HashMap<&ItemId, &SyncItem>) -> LocalNode {
    let Some(item) = index.get(id) else {
        return LocalNode::Error(SyncPathError::Orphan(id.clone()));
    };
    if item.deleted {
        return LocalNode::Error(SyncPathError::DeletedAncestor(id.clone()));
    }
    let Some(name) = item.name.as_ref() else {
        return LocalNode::Error(SyncPathError::MissingName(id.clone()));
    };
    if let Err(error) = name.validate_for_upload() {
        return LocalNode::Error(SyncPathError::InvalidName {
            id: id.clone(),
            reason: error.to_string(),
        });
    }
    // ItemName caps characters, but ext4's NAME_MAX is bytes. A 90-char CJK
    // name is 270 bytes and would fail only at the final rename.
    if name.as_str().len() > NAME_MAX_BYTES {
        return LocalNode::Error(SyncPathError::InvalidName {
            id: id.clone(),
            reason: "the UTF-8 name is longer than 255 bytes".to_string(),
        });
    }
    let Some(parent) = item.parent_id.as_ref() else {
        return LocalNode::Error(SyncPathError::Orphan(id.clone()));
    };
    LocalNode::Valid {
        parent: parent.clone(),
    }
}

/// Walks from `start` up its parent chain until it hits a memoized node, the
/// root, a local fault, or a cycle, then unwinds once to memoize every node on
/// the newly discovered path.
fn ensure_base(
    start: &ItemId,
    root: &ItemId,
    index: &HashMap<&ItemId, &SyncItem>,
    memo: &mut HashMap<ItemId, NodeBase>,
    stack: &mut Vec<ItemId>,
    stack_pos: &mut HashMap<ItemId, usize>,
) {
    if memo.contains_key(start) {
        return;
    }

    stack.clear();
    stack_pos.clear();
    let mut current = start.clone();

    loop {
        if let Some(base) = memo.get(&current).cloned() {
            unwind_stack(stack, memo, base);
            return;
        }
        if &current == root {
            let base = NodeBase::Root { depth: 0 };
            memo.insert(current.clone(), base.clone());
            unwind_stack(stack, memo, base);
            return;
        }
        if let Some(&position) = stack_pos.get(&current) {
            // `current` is already on the active stack, so `stack[position..]`
            // is the cycle. Each member reports itself as the repeated item,
            // while a tail leading into the cycle reports the entry item.
            let cycle_len = stack.len() - position;
            for node in &stack[position..] {
                memo.insert(
                    node.clone(),
                    NodeBase::Cycle {
                        entry: node.clone(),
                        distance: cycle_len,
                    },
                );
            }
            let cycle_entry = stack[position].clone();
            let base = memo
                .get(&cycle_entry)
                .expect("cycle nodes were just memoized")
                .clone();
            stack.truncate(position);
            unwind_stack(stack, memo, base);
            return;
        }

        match classify_local(&current, index) {
            LocalNode::Error(error) => {
                let base = NodeBase::Error { error, distance: 0 };
                memo.insert(current.clone(), base.clone());
                unwind_stack(stack, memo, base);
                return;
            }
            LocalNode::Valid { parent } => {
                stack_pos.insert(current.clone(), stack.len());
                stack.push(current.clone());
                current = parent;
            }
        }
    }
}

fn unwind_stack(
    stack: &mut Vec<ItemId>,
    memo: &mut HashMap<ItemId, NodeBase>,
    mut parent_base: NodeBase,
) {
    while let Some(node) = stack.pop() {
        let base = match parent_base {
            NodeBase::Root { depth } => NodeBase::Root {
                depth: depth.saturating_add(1),
            },
            NodeBase::Error { error, distance } => NodeBase::Error {
                error,
                distance: distance.saturating_add(1),
            },
            NodeBase::Cycle { entry, distance } => NodeBase::Cycle {
                entry,
                distance: distance.saturating_add(1),
            },
        };
        memo.insert(node, base.clone());
        parent_base = base;
    }
}

/// Applies the bounded-walk rule to a memoized base outcome and builds the path
/// only for successful items. This is the only per-item walk, and its cost is
/// proportional to the emitted path itself.
fn resolve_item_path(
    id: &ItemId,
    root: &ItemId,
    index: &HashMap<&ItemId, &SyncItem>,
    base: &NodeBase,
) -> Result<Vec<ItemName>, SyncPathError> {
    match base {
        NodeBase::Root { depth } => {
            if *depth > MAX_PATH_ITEMS {
                return Err(SyncPathError::Cycle(ancestor_at(id, index, MAX_PATH_ITEMS)));
            }
            let mut path = Vec::with_capacity(*depth);
            let mut current = id;
            for _ in 0..*depth {
                let item = index
                    .get(current)
                    .expect("resolved path must stay within validated items");
                let name = item
                    .name
                    .as_ref()
                    .expect("resolved path items must have validated names");
                path.push(name.clone());
                current = item
                    .parent_id
                    .as_ref()
                    .expect("resolved path items must have validated parents");
            }
            debug_assert_eq!(current, root);
            path.reverse();
            Ok(path)
        }
        NodeBase::Error { error, distance } => {
            if *distance < MAX_PATH_ITEMS {
                Err(error.clone())
            } else {
                Err(SyncPathError::Cycle(ancestor_at(id, index, MAX_PATH_ITEMS)))
            }
        }
        NodeBase::Cycle { entry, distance } => {
            if *distance < MAX_PATH_ITEMS {
                Err(SyncPathError::Cycle(entry.clone()))
            } else {
                Err(SyncPathError::Cycle(ancestor_at(id, index, MAX_PATH_ITEMS)))
            }
        }
    }
}

/// Returns the item reached after exactly `steps` parent links. Callers only
/// use this when the chain has been validated for that many steps.
fn ancestor_at(id: &ItemId, index: &HashMap<&ItemId, &SyncItem>, steps: usize) -> ItemId {
    let mut current = id.clone();
    for _ in 0..steps {
        let item = index
            .get(&current)
            .expect("depth-guard ancestor chain must be validated");
        current = item
            .parent_id
            .clone()
            .expect("depth-guard ancestor chain must have a parent");
    }
    current
}

/// Derives the path below the sync root from the current parent chain.
///
/// This intentionally ignores any remote `path` string: delta does not return
/// one for descendants after a folder rename, and a cached path would go stale.
#[cfg(test)]
fn relative_path(
    id: &ItemId,
    root: &ItemId,
    index: &HashMap<&ItemId, &SyncItem>,
) -> Result<Vec<ItemName>, SyncPathError> {
    let mut memo = HashMap::new();
    let mut stack = Vec::new();
    let mut stack_pos = HashMap::new();
    ensure_base(id, root, index, &mut memo, &mut stack, &mut stack_pos);
    let base = memo
        .get(id)
        .expect("base resolution must memoize the queried item");
    resolve_item_path(id, root, index, base)
}

/// Stable key for a relative path. Item names cannot contain `/`, so the
/// joined form is unambiguous and safe to persist.
pub fn path_key(path: &[ItemName]) -> String {
    path.iter()
        .map(ItemName::as_str)
        .collect::<Vec<_>>()
        .join("/")
}

fn placement_revision(parent_id: Option<&ItemId>, name: &ItemName) -> String {
    match parent_id {
        Some(parent) => format!("p:{parent}\u{1f}{name}"),
        None => format!("r:{name}"),
    }
}

/// Builds the name used to preserve a local file or directory before an
/// overwrite. `attempt` 0 has no suffix; later attempts append `-2`, `-3`, ...
pub fn backup_name(name: &ItemName, kind: SyncItemKind, at: DateTime<Utc>, attempt: u32) -> String {
    let suffix = match kind {
        SyncItemKind::File => "pre-sync",
        SyncItemKind::Folder => "pre-sync-dir",
    };
    let timestamp = at.format("%Y%m%d%H%M%S");
    let tail = if attempt == 0 {
        format!("{suffix}-{timestamp}")
    } else {
        format!("{suffix}-{timestamp}-{}", attempt + 1)
    };
    let max_base = 255usize.saturating_sub(tail.len() + 1).max(1);
    let raw = name.as_str();
    format!(
        "{}.{tail}",
        crate::path::truncate_utf8_to_bytes(raw, max_base)
    )
}

/// Parses a generated backup name for `name` into a sortable key.
///
/// The generated form is `<base>.pre-sync-<YYYYMMDDHHMMSS>[-<attempt>]` where
/// `<base>` is `name` or its exact byte-safe truncation for long names.
/// Unrelated siblings such as `report.pre-sync-...` or
/// `report.pdf.pre-sync-notes` are ignored.
pub fn backup_key(candidate: &str, name: &str) -> Option<(u64, u32)> {
    const MARKER: &str = ".pre-sync-";
    for (index, _) in candidate.match_indices(MARKER) {
        let tail = &candidate[index + MARKER.len()..];
        let (timestamp, attempt_suffix) = match tail.split_once('-') {
            Some((timestamp, suffix)) => (timestamp, Some(suffix)),
            None => (tail, None),
        };
        if timestamp.len() != 14 || !timestamp.bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }
        let attempt = match attempt_suffix {
            None => 1,
            Some(suffix)
                if !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit()) =>
            {
                let attempt: u32 = suffix.parse().ok()?;
                if attempt < 2 || suffix != attempt.to_string() {
                    continue;
                }
                attempt
            }
            Some(_) => continue,
        };
        let suffix_tail = match attempt_suffix {
            None => format!("pre-sync-{timestamp}"),
            Some(suffix) => format!("pre-sync-{timestamp}-{suffix}"),
        };
        let max_base = 255usize.saturating_sub(suffix_tail.len() + 1).max(1);
        let base = crate::path::truncate_utf8_to_bytes(name, max_base);
        let expected = format!("{base}.{suffix_tail}");
        if candidate != expected {
            continue;
        }
        let timestamp: u64 = timestamp.parse().ok()?;
        return Some((timestamp, attempt));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::ItemId;

    fn item_id(raw: &str) -> ItemId {
        ItemId::new(raw).unwrap()
    }

    fn name(raw: &str) -> ItemName {
        ItemName::new(raw).unwrap()
    }

    fn version(size: u64, ctag: Option<&str>) -> RemoteVersion {
        RemoteVersion::new(
            size,
            DateTime::<Utc>::UNIX_EPOCH,
            None,
            ctag.map(ToString::to_string),
        )
    }

    fn file(
        id: &str,
        parent: Option<&str>,
        name_raw: &str,
        revision: &str,
        downloaded: Option<&str>,
    ) -> SyncItem {
        let mut item = SyncItem::new(
            item_id(id),
            parent.map(item_id),
            Some(name(name_raw)),
            SyncItemKind::File,
            revision.to_string(),
            10,
            DateTime::<Utc>::UNIX_EPOCH,
        );
        if let Some(downloaded) = downloaded {
            item = item.with_downloaded(downloaded.to_string(), 10, DateTime::<Utc>::UNIX_EPOCH);
        }
        item
    }

    fn folder(
        id: &str,
        parent: Option<&str>,
        name_raw: &str,
        revision: &str,
        ready: Option<&str>,
    ) -> SyncItem {
        let mut item = SyncItem::new(
            item_id(id),
            parent.map(item_id),
            Some(name(name_raw)),
            SyncItemKind::Folder,
            revision.to_string(),
            0,
            DateTime::<Utc>::UNIX_EPOCH,
        );
        if let Some(ready) = ready {
            item = item.with_dir_ready(ready.to_string());
        }
        item
    }

    #[test]
    fn delta_token_debug_is_opaque() {
        let token =
            DeltaToken::new("https://graph.microsoft.com/v1.0/me/drive/root/delta?token=secret")
                .unwrap();
        let debug = format!("{token:?}");
        assert!(!debug.contains("secret"));
        assert!(debug.contains("opaque"));
    }

    #[test]
    fn revision_prefers_ctag_then_hash_then_mtime() {
        let ctag = RemoteVersion::new(
            10,
            DateTime::<Utc>::UNIX_EPOCH,
            Some(ContentHash::new("hash").unwrap()),
            Some("c1".to_string()),
        );
        assert_eq!(ctag.revision(), "c:c1");

        let hash = RemoteVersion::new(
            10,
            DateTime::<Utc>::UNIX_EPOCH,
            Some(ContentHash::new("hash").unwrap()),
            None,
        );
        assert_eq!(hash.revision(), "h:hash:10");

        let mtime = RemoteVersion::new(10, DateTime::<Utc>::UNIX_EPOCH, None, None);
        assert_eq!(mtime.revision(), "m:10:0");
    }

    #[test]
    fn folder_revision_tracks_placement_not_content() {
        let item = RemoteItem::new(
            item_id("f"),
            Some(item_id("parent")),
            name("docs"),
            SyncItemKind::Folder,
            version(0, None),
        );
        assert_eq!(item.revision(), "p:parent\u{1f}docs");
        assert_ne!(
            item.revision(),
            RemoteItem::new(
                item_id("f"),
                Some(item_id("other")),
                name("docs"),
                SyncItemKind::Folder,
                version(0, None),
            )
            .revision()
        );
    }

    #[test]
    fn planner_orders_parent_directories_before_files() {
        let root = item_id("root");
        let items = vec![
            folder("a", Some("root"), "a", "p:root\u{1f}a", None),
            folder("b", Some("a"), "b", "p:a\u{1f}b", None),
            file("c", Some("b"), "c.txt", "c:1", None),
        ];
        let plan = plan_mirror(&root, &items);
        assert_eq!(plan.faults, Vec::new());
        assert_eq!(
            plan.steps,
            vec![
                MirrorStep::EnsureDir(PendingDir {
                    id: item_id("a"),
                    path: vec![name("a")],
                    revision: "p:root\u{1f}a".to_string(),
                }),
                MirrorStep::EnsureDir(PendingDir {
                    id: item_id("b"),
                    path: vec![name("a"), name("b")],
                    revision: "p:a\u{1f}b".to_string(),
                }),
                MirrorStep::Download(PendingFile {
                    id: item_id("c"),
                    path: vec![name("a"), name("b"), name("c.txt")],
                    revision: "c:1".to_string(),
                    size: 10,
                    mtime: DateTime::<Utc>::UNIX_EPOCH,
                }),
            ]
        );
    }

    #[test]
    fn planner_skips_items_that_are_already_current() {
        let root = item_id("root");
        let items = vec![
            folder(
                "a",
                Some("root"),
                "a",
                "p:root\u{1f}a",
                Some("p:root\u{1f}a"),
            ),
            file("b", Some("a"), "b.txt", "c:1", Some("c:1")).with_downloaded_path("a/b.txt"),
        ];
        let plan = plan_mirror(&root, &items);
        assert!(plan.steps.is_empty());
        assert!(plan.faults.is_empty());
    }

    #[test]
    fn a_path_change_schedules_a_copy_even_when_the_content_is_current() {
        let root = item_id("root");
        let mut item = file("a", Some("root"), "a.txt", "c:1", Some("c:1"));
        item.downloaded_path = Some("old/a.txt".to_string());
        let plan = plan_mirror(&root, &[item]);
        assert_eq!(plan.steps.len(), 1);
        match &plan.steps[0] {
            MirrorStep::Download(file) => {
                assert_eq!(path_key(&file.path), "a.txt");
            }
            other => panic!("expected a download, got {other:?}"),
        }
    }

    #[test]
    fn path_key_joins_validated_segments() {
        let path = vec![name("a"), name("b.txt")];
        assert_eq!(path_key(&path), "a/b.txt");
    }

    #[test]
    fn deleted_items_are_never_planned_or_deleted() {
        let root = item_id("root");
        let items = vec![file("gone", Some("root"), "gone.txt", "c:1", None).deleted()];
        let plan = plan_mirror(&root, &items);
        assert!(plan.steps.is_empty());
        assert!(plan.faults.is_empty());
    }

    #[test]
    fn two_items_never_share_one_target_path() {
        let root = item_id("root");
        let items = vec![
            file("a", Some("root"), "same.txt", "c:1", None),
            file("b", Some("root"), "same.txt", "c:2", None),
        ];
        let plan = plan_mirror(&root, &items);
        assert!(plan.steps.is_empty());
        assert_eq!(plan.faults.len(), 2);
        assert!(
            plan.faults
                .iter()
                .all(|fault| fault.message.contains("duplicate"))
        );
    }

    #[test]
    fn descendants_of_a_deleted_folder_are_skipped_not_faulted() {
        let root = item_id("root");
        let items = vec![
            folder("docs", Some("root"), "docs", "p:root\u{1f}docs", None).deleted(),
            file("a", Some("docs"), "a.txt", "c:1", None),
        ];
        let plan = plan_mirror(&root, &items);
        assert!(plan.steps.is_empty());
        assert!(plan.faults.is_empty());
    }

    #[test]
    fn an_orphan_is_reported_and_never_given_a_path() {
        let root = item_id("root");
        let items = vec![file("lost", Some("missing"), "lost.txt", "c:1", None)];
        let plan = plan_mirror(&root, &items);
        assert!(plan.steps.is_empty());
        assert_eq!(plan.faults.len(), 1);
        assert_eq!(plan.faults[0].id, item_id("lost"));
    }

    #[test]
    fn a_parent_cycle_is_reported() {
        let root = item_id("root");
        let items = vec![
            folder("a", Some("b"), "a", "p:b\u{1f}a", None),
            folder("b", Some("a"), "b", "p:a\u{1f}b", None),
        ];
        let plan = plan_mirror(&root, &items);
        assert!(plan.steps.is_empty());
        assert_eq!(plan.faults.len(), 2);
    }

    #[test]
    fn a_name_longer_than_name_max_in_bytes_is_faulted() {
        let root = item_id("root");
        let cjk = "中".repeat(90);
        let items = vec![file("a", Some("root"), &cjk, "c:1", None)];
        let plan = plan_mirror(&root, &items);
        assert!(plan.steps.is_empty());
        assert_eq!(plan.faults.len(), 1);
        assert!(plan.faults[0].message.contains("255 bytes"));
    }

    #[test]
    fn a_name_onedrive_cannot_represent_locally_is_faulted() {
        let root = item_id("root");
        let items = vec![file("a", Some("root"), "a:b.txt", "c:1", None)];
        let plan = plan_mirror(&root, &items);
        assert!(plan.steps.is_empty());
        assert_eq!(plan.faults.len(), 1);
        assert!(plan.faults[0].message.contains("cannot be represented"));
    }

    #[test]
    fn a_tombstone_without_a_name_is_ignored() {
        let root = item_id("root");
        let items = vec![
            SyncItem::new(
                item_id("gone"),
                Some(root.clone()),
                None,
                SyncItemKind::File,
                "c:1".to_string(),
                0,
                DateTime::<Utc>::UNIX_EPOCH,
            )
            .deleted(),
        ];
        let plan = plan_mirror(&root, &items);
        assert!(plan.steps.is_empty());
        assert!(plan.faults.is_empty());
    }

    #[test]
    fn deep_parent_chain_resolves_iteratively_and_stays_fast() {
        const DEPTH: usize = 1000;
        let root = item_id("root");
        let mut items = Vec::with_capacity(DEPTH + 1);
        for level in 1..=DEPTH {
            let id = format!("d{level}");
            let parent_id = if level == 1 {
                "root".to_string()
            } else {
                format!("d{}", level - 1)
            };
            let name_raw = format!("level{level}");
            let revision = format!("p:{parent_id}\u{1f}{name_raw}");
            items.push(folder(
                &id,
                Some(parent_id.as_str()),
                &name_raw,
                &revision,
                None,
            ));
        }
        let leaf_parent = format!("d{DEPTH}");
        items.push(file("leaf", Some(&leaf_parent), "leaf.txt", "c:1", None));

        let started = std::time::Instant::now();
        let plan = plan_mirror(&root, &items);
        let elapsed = started.elapsed();

        assert!(plan.faults.is_empty());
        assert_eq!(plan.steps.len(), DEPTH + 1);
        match &plan.steps[0] {
            MirrorStep::EnsureDir(dir) => {
                assert_eq!(dir.id, item_id("d1"));
                assert_eq!(dir.path, vec![name("level1")]);
            }
            other => panic!("expected the shallowest directory first, got {other:?}"),
        }
        match plan.steps.last().unwrap() {
            MirrorStep::Download(file) => {
                assert_eq!(file.id, item_id("leaf"));
                assert_eq!(file.path.len(), DEPTH + 1);
                assert_eq!(file.path.first(), Some(&name("level1")));
                assert_eq!(file.path[DEPTH - 1], name(&format!("level{DEPTH}")));
                assert_eq!(file.path[DEPTH], name("leaf.txt"));
            }
            other => panic!("expected the deep file last, got {other:?}"),
        }
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "deep chain planning took {elapsed:?}"
        );
    }

    #[test]
    fn shared_parent_chain_is_reused_for_many_children() {
        const DEPTH: usize = 250;
        const CHILDREN: usize = 200;
        let root = item_id("root");
        let mut items = Vec::with_capacity(DEPTH + CHILDREN);
        let mut previous = "root".to_string();
        for level in 1..=DEPTH {
            let id = format!("d{level}");
            let name_raw = format!("level{level}");
            let revision = format!("p:{previous}\u{1f}{name_raw}");
            items.push(folder(
                &id,
                Some(previous.as_str()),
                &name_raw,
                &revision,
                None,
            ));
            previous = id;
        }
        for child in 0..CHILDREN {
            let id = format!("child{child}");
            let name_raw = format!("file{child:03}.txt");
            items.push(file(
                &id,
                Some(previous.as_str()),
                &name_raw,
                &format!("c:{child}"),
                None,
            ));
        }

        let plan = plan_mirror(&root, &items);
        assert!(plan.faults.is_empty());
        assert_eq!(plan.steps.len(), DEPTH + CHILDREN);
        match &plan.steps[DEPTH] {
            MirrorStep::Download(file) => {
                assert_eq!(file.id, item_id("child0"));
                assert_eq!(file.path.len(), DEPTH + 1);
                assert_eq!(file.path.first(), Some(&name("level1")));
                assert_eq!(file.path[DEPTH - 1], name(&format!("level{DEPTH}")));
                assert_eq!(file.path[DEPTH], name("file000.txt"));
            }
            other => panic!("expected the first file after all directories, got {other:?}"),
        }
        match plan.steps.last().unwrap() {
            MirrorStep::Download(file) => {
                assert_eq!(file.id, item_id("child199"));
                assert_eq!(file.path[DEPTH], name("file199.txt"));
            }
            other => panic!("expected the last file, got {other:?}"),
        }
    }

    #[test]
    fn cycle_faults_report_the_repeated_item_for_each_queried_row() {
        let root = item_id("root");
        let items = vec![
            folder("a", Some("b"), "a", "p:b\u{1f}a", None),
            folder("b", Some("a"), "b", "p:a\u{1f}b", None),
            file("tail", Some("a"), "tail.txt", "c:1", None),
            file("other_tail", Some("a"), "other.txt", "c:2", None),
            file("healthy", Some("root"), "healthy.txt", "c:3", None),
        ];
        let plan = plan_mirror(&root, &items);
        assert_eq!(
            plan.faults
                .iter()
                .map(|fault| (fault.id.clone(), fault.message.clone()))
                .collect::<Vec<_>>(),
            vec![
                (item_id("a"), "item a is part of a parent cycle".to_string()),
                (item_id("b"), "item b is part of a parent cycle".to_string()),
                (
                    item_id("tail"),
                    "item a is part of a parent cycle".to_string()
                ),
                (
                    item_id("other_tail"),
                    "item a is part of a parent cycle".to_string()
                ),
            ]
        );
        assert_eq!(plan.steps.len(), 1);
        match &plan.steps[0] {
            MirrorStep::Download(file) => assert_eq!(file.id, item_id("healthy")),
            other => panic!("expected the healthy file to remain planned, got {other:?}"),
        }
    }

    #[test]
    fn orphan_faults_keep_the_queried_row_and_the_offending_id_in_the_message() {
        let root = item_id("root");
        let items = vec![
            file("lost", Some("missing"), "lost.txt", "c:1", None),
            file("child", Some("lost"), "child.txt", "c:2", None),
        ];
        let plan = plan_mirror(&root, &items);
        assert!(plan.steps.is_empty());
        assert_eq!(
            plan.faults,
            vec![
                PlanFault {
                    id: item_id("lost"),
                    message:
                        "item missing is an orphan: its parent is missing from the state database"
                            .to_string(),
                },
                PlanFault {
                    id: item_id("child"),
                    message:
                        "item missing is an orphan: its parent is missing from the state database"
                            .to_string(),
                },
            ]
        );
    }

    #[test]
    fn missing_and_invalid_name_faults_propagate_to_descendants() {
        let root = item_id("root");
        let nameless = SyncItem::new(
            item_id("noname"),
            Some(root.clone()),
            None,
            SyncItemKind::Folder,
            "p:root".to_string(),
            0,
            DateTime::<Utc>::UNIX_EPOCH,
        );
        let items = vec![
            nameless,
            file("child", Some("noname"), "child.txt", "c:1", None),
            folder("invalid", Some("root"), "a:b", "p:root", None),
            file("invalid_child", Some("invalid"), "kid.txt", "c:2", None),
        ];
        let plan = plan_mirror(&root, &items);
        assert!(plan.steps.is_empty());
        assert_eq!(
            plan.faults
                .iter()
                .map(|fault| fault.id.clone())
                .collect::<Vec<_>>(),
            vec![
                item_id("noname"),
                item_id("child"),
                item_id("invalid"),
                item_id("invalid_child"),
            ]
        );
        assert_eq!(plan.faults[0].message, "item noname has no name");
        assert_eq!(plan.faults[1].message, "item noname has no name");
        assert!(
            plan.faults[2]
                .message
                .starts_with("item invalid has a name that cannot be represented locally:")
        );
        assert_eq!(plan.faults[2].message, plan.faults[3].message);
    }

    #[test]
    fn nested_descendants_of_deleted_folders_are_skipped_but_local_faults_still_report() {
        let root = item_id("root");
        let items = vec![
            folder("docs", Some("root"), "docs", "p:root\u{1f}docs", None).deleted(),
            folder("sub", Some("docs"), "sub", "p:docs\u{1f}sub", None),
            file("leaf", Some("sub"), "leaf.txt", "c:1", None),
            file("bad", Some("docs"), "bad:name", "c:2", None),
            file("healthy", Some("root"), "healthy.txt", "c:3", None),
        ];
        let plan = plan_mirror(&root, &items);
        assert_eq!(plan.faults.len(), 1);
        assert_eq!(plan.faults[0].id, item_id("bad"));
        assert!(plan.faults[0].message.contains("cannot be represented"));
        assert_eq!(plan.steps.len(), 1);
        match &plan.steps[0] {
            MirrorStep::Download(file) => assert_eq!(file.id, item_id("healthy")),
            other => panic!("expected only the healthy file to be planned, got {other:?}"),
        }
    }

    #[test]
    fn duplicate_paths_under_a_shared_chain_fault_both_rows() {
        let root = item_id("root");
        let items = vec![
            folder("a", Some("root"), "a", "p:root\u{1f}a", None),
            folder("b", Some("a"), "b", "p:a\u{1f}b", None),
            file("f1", Some("b"), "dup.txt", "c:1", None),
            file("f2", Some("b"), "dup.txt", "c:2", None),
            file("unique", Some("b"), "unique.txt", "c:3", None),
        ];
        let plan = plan_mirror(&root, &items);
        assert_eq!(
            plan.faults,
            vec![
                PlanFault {
                    id: item_id("f1"),
                    message: "duplicate target path a/b/dup.txt".to_string(),
                },
                PlanFault {
                    id: item_id("f2"),
                    message: "duplicate target path a/b/dup.txt".to_string(),
                },
            ]
        );
        assert_eq!(plan.steps.len(), 3);
        assert!(matches!(plan.steps[0], MirrorStep::EnsureDir(_)));
        assert!(matches!(plan.steps[1], MirrorStep::EnsureDir(_)));
        match &plan.steps[2] {
            MirrorStep::Download(file) => assert_eq!(file.id, item_id("unique")),
            other => panic!("expected only the unique file download, got {other:?}"),
        }
    }

    #[test]
    fn max_depth_guard_preserves_the_old_boundary() {
        let root = item_id("root");
        let mut items = Vec::with_capacity(MAX_PATH_ITEMS + 1);
        let mut parent = root.clone();
        for depth in 1..=MAX_PATH_ITEMS + 1 {
            let id = item_id(&format!("n{depth}"));
            let name_raw = format!("n{depth}");
            let revision = format!("p:{}\u{1f}{name_raw}", parent.as_str());
            items.push(folder(
                id.as_str(),
                Some(parent.as_str()),
                &name_raw,
                &revision,
                None,
            ));
            parent = id;
        }
        let index: HashMap<&ItemId, &SyncItem> =
            items.iter().map(|item| (&item.id, item)).collect();

        let at_limit = item_id(&format!("n{MAX_PATH_ITEMS}"));
        let path = relative_path(&at_limit, &root, &index).unwrap();
        assert_eq!(path.len(), MAX_PATH_ITEMS);
        assert_eq!(path.first(), Some(&name("n1")));
        assert_eq!(path.last(), Some(&name(&format!("n{MAX_PATH_ITEMS}"))));

        let over_limit = item_id(&format!("n{}", MAX_PATH_ITEMS + 1));
        assert_eq!(
            relative_path(&over_limit, &root, &index).unwrap_err(),
            SyncPathError::Cycle(item_id("n1"))
        );
    }

    #[test]
    fn backup_names_fit_name_max_for_a_255_character_name() {
        let long = ItemName::new("x".repeat(250)).unwrap();
        let backup = backup_name(&long, SyncItemKind::File, DateTime::<Utc>::UNIX_EPOCH, 0);
        assert!(backup.len() <= 255, "{} bytes", backup.len());
    }

    #[test]
    fn backup_names_are_stable_and_collision_suffixed() {
        let at = DateTime::<Utc>::UNIX_EPOCH;
        assert_eq!(
            backup_name(&name("report.pdf"), SyncItemKind::File, at, 0),
            "report.pdf.pre-sync-19700101000000"
        );
        assert_eq!(
            backup_name(&name("report.pdf"), SyncItemKind::File, at, 1),
            "report.pdf.pre-sync-19700101000000-2"
        );
        assert_eq!(
            backup_name(&name("docs"), SyncItemKind::Folder, at, 0),
            "docs.pre-sync-dir-19700101000000"
        );
    }

    #[test]
    fn backup_key_round_trips_long_and_multibyte_names() {
        let at = DateTime::<Utc>::UNIX_EPOCH;
        for raw in [
            "report.pdf".to_string(),
            "x".repeat(250),
            "报告".repeat(100),
        ] {
            let item_name = name(&raw);
            for attempt in [0, 1, 9] {
                let candidate = backup_name(&item_name, SyncItemKind::File, at, attempt);
                assert!(candidate.len() <= 255);
                assert_eq!(
                    backup_key(&candidate, item_name.as_str()),
                    Some((19700101000000, attempt + 1)),
                    "candidate: {candidate}"
                );
            }
        }
        assert_eq!(backup_key("report.pdf.pre-sync-notes", "report.pdf"), None);
    }
}
