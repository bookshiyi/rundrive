use chrono::{DateTime, Utc};

use crate::error::DomainError;
use crate::ids::{AccountId, ItemId, PageToken};

/// The signed-in personal account.
///
/// RunDrive supports exactly one personal account, so the account type and
/// tenant are fixed protocol constants rather than per-account state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    id: AccountId,
    display_name: String,
}

impl Account {
    pub fn new(id: AccountId, display_name: String) -> Result<Self, DomainError> {
        Ok(Self {
            id,
            display_name: required_trimmed(display_name, "display name")?,
        })
    }

    pub fn id(&self) -> &AccountId {
        &self.id
    }

    pub fn display_name(&self) -> &str {
        &self.display_name
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserProfile {
    id: AccountId,
    display_name: String,
}

impl UserProfile {
    pub fn new(id: AccountId, display_name: String) -> Result<Self, DomainError> {
        Ok(Self {
            id,
            display_name: required_trimmed(display_name, "display name")?,
        })
    }

    pub fn id(&self) -> &AccountId {
        &self.id
    }

    pub fn display_name(&self) -> &str {
        &self.display_name
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DriveQuota {
    pub total: u64,
    pub remaining: u64,
}

impl DriveQuota {
    pub fn new(total: u64, remaining: u64) -> Self {
        Self { total, remaining }
    }
}

/// The signed-in user's default drive.
///
/// RunDrive addresses exactly one default personal drive (`/me/drive`), so the
/// remote drive id is not part of the model; the root item id is what uploads
/// and folder requests need.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drive {
    root_item_id: ItemId,
    quota: Option<DriveQuota>,
}

impl Drive {
    pub fn new(root_item_id: ItemId, quota: Option<DriveQuota>) -> Self {
        Self {
            root_item_id,
            quota,
        }
    }

    /// Item id of the drive root, usable as a parent for uploads and folders.
    pub fn root_item_id(&self) -> &ItemId {
        &self.root_item_id
    }

    pub fn quota(&self) -> Option<DriveQuota> {
        self.quota
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ItemKind {
    File,
    Folder,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveItem {
    id: ItemId,
    name: String,
    kind: ItemKind,
    size: u64,
    mtime: DateTime<Utc>,
}

impl DriveItem {
    pub fn new(id: ItemId, name: String, kind: ItemKind, size: u64, mtime: DateTime<Utc>) -> Self {
        Self {
            id,
            name,
            kind,
            size,
            mtime,
        }
    }

    pub fn folder(id: ItemId, name: crate::path::ItemName, mtime: DateTime<Utc>) -> Self {
        Self::new(id, name.into_inner(), ItemKind::Folder, 0, mtime)
    }

    pub fn file(id: ItemId, name: crate::path::ItemName, size: u64, mtime: DateTime<Utc>) -> Self {
        Self::new(id, name.into_inner(), ItemKind::File, size, mtime)
    }

    pub fn id(&self) -> &ItemId {
        &self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn kind(&self) -> ItemKind {
        self.kind
    }

    pub fn is_folder(&self) -> bool {
        self.kind == ItemKind::Folder
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn mtime(&self) -> DateTime<Utc> {
        self.mtime
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FolderPage {
    items: Vec<DriveItem>,
    next_page_token: Option<PageToken>,
}

impl FolderPage {
    pub fn new(items: Vec<DriveItem>, next_page_token: Option<PageToken>) -> Self {
        Self {
            items,
            next_page_token,
        }
    }

    pub fn items(&self) -> &[DriveItem] {
        &self.items
    }

    pub fn into_items(self) -> Vec<DriveItem> {
        self.items
    }

    pub fn next_page_token(&self) -> Option<&PageToken> {
        self.next_page_token.as_ref()
    }
}

fn required_trimmed(value: String, field: &'static str) -> Result<String, DomainError> {
    let value = value.trim().to_string();
    if value.is_empty() {
        return Err(DomainError::InvalidValue {
            field,
            reason: "must not be empty".to_string(),
        });
    }
    Ok(value)
}
