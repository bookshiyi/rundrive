use std::fmt;

use chrono::{DateTime, Utc};

use crate::error::DomainError;
use crate::ids::{AccountId, DriveId, ItemId, PageToken};

/// OneDrive account type. The MVP only supports personal accounts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AccountType {
    Personal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    id: AccountId,
    display_name: String,
    account_type: AccountType,
    tenant_id: String,
}

impl Account {
    pub fn new(
        id: AccountId,
        display_name: String,
        account_type: AccountType,
        tenant_id: String,
    ) -> Result<Self, DomainError> {
        let display_name = display_name.trim().to_string();
        if display_name.is_empty() {
            return Err(DomainError::InvalidValue {
                field: "display name",
                reason: "must not be empty".to_string(),
            });
        }
        let tenant_id = tenant_id.trim().to_string();
        if tenant_id.is_empty() {
            return Err(DomainError::InvalidValue {
                field: "tenant id",
                reason: "must not be empty".to_string(),
            });
        }
        Ok(Self {
            id,
            display_name,
            account_type,
            tenant_id,
        })
    }

    pub fn id(&self) -> &AccountId {
        &self.id
    }

    pub fn display_name(&self) -> &str {
        &self.display_name
    }

    pub fn account_type(&self) -> AccountType {
        self.account_type
    }

    pub fn tenant_id(&self) -> &str {
        &self.tenant_id
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserProfile {
    id: AccountId,
    display_name: String,
    user_principal_name: Option<String>,
}

impl UserProfile {
    pub fn new(
        id: AccountId,
        display_name: String,
        user_principal_name: Option<String>,
    ) -> Result<Self, DomainError> {
        let display_name = display_name.trim().to_string();
        if display_name.is_empty() {
            return Err(DomainError::InvalidValue {
                field: "display name",
                reason: "must not be empty".to_string(),
            });
        }
        Ok(Self {
            id,
            display_name,
            user_principal_name,
        })
    }

    pub fn id(&self) -> &AccountId {
        &self.id
    }

    pub fn display_name(&self) -> &str {
        &self.display_name
    }

    pub fn user_principal_name(&self) -> Option<&str> {
        self.user_principal_name.as_deref()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DriveQuota {
    pub total: u64,
    pub used: u64,
    pub remaining: u64,
}

impl DriveQuota {
    pub fn new(total: u64, used: u64, remaining: u64) -> Self {
        Self {
            total,
            used,
            remaining,
        }
    }

    pub fn used_percent(self) -> u8 {
        if self.total == 0 {
            return 0;
        }
        ((self.used.saturating_mul(100) / self.total).min(100)) as u8
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drive {
    id: DriveId,
    drive_type: String,
    root_item_id: ItemId,
    quota: Option<DriveQuota>,
}

impl Drive {
    pub fn new(
        id: DriveId,
        drive_type: String,
        root_item_id: ItemId,
        quota: Option<DriveQuota>,
    ) -> Self {
        Self {
            id,
            drive_type,
            root_item_id,
            quota,
        }
    }

    pub fn id(&self) -> &DriveId {
        &self.id
    }

    pub fn drive_type(&self) -> &str {
        &self.drive_type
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
    parent_id: Option<ItemId>,
    name: String,
    kind: ItemKind,
    size: u64,
    mtime: DateTime<Utc>,
    etag: Option<String>,
    ctag: Option<String>,
    web_url: Option<String>,
}

impl DriveItem {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: ItemId,
        parent_id: Option<ItemId>,
        name: String,
        kind: ItemKind,
        size: u64,
        mtime: DateTime<Utc>,
        etag: Option<String>,
        ctag: Option<String>,
        web_url: Option<String>,
    ) -> Self {
        Self {
            id,
            parent_id,
            name,
            kind,
            size,
            mtime,
            etag,
            ctag,
            web_url,
        }
    }

    pub fn folder(
        id: ItemId,
        parent_id: Option<ItemId>,
        name: crate::path::ItemName,
        mtime: DateTime<Utc>,
    ) -> Self {
        Self::new(
            id,
            parent_id,
            name.into_inner(),
            ItemKind::Folder,
            0,
            mtime,
            None,
            None,
            None,
        )
    }

    pub fn file(
        id: ItemId,
        parent_id: Option<ItemId>,
        name: crate::path::ItemName,
        size: u64,
        mtime: DateTime<Utc>,
    ) -> Self {
        Self::new(
            id,
            parent_id,
            name.into_inner(),
            ItemKind::File,
            size,
            mtime,
            None,
            None,
            None,
        )
    }

    pub fn id(&self) -> &ItemId {
        &self.id
    }

    pub fn parent_id(&self) -> Option<&ItemId> {
        self.parent_id.as_ref()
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

    pub fn is_file(&self) -> bool {
        self.kind == ItemKind::File
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn mtime(&self) -> DateTime<Utc> {
        self.mtime
    }

    pub fn etag(&self) -> Option<&str> {
        self.etag.as_deref()
    }

    pub fn ctag(&self) -> Option<&str> {
        self.ctag.as_deref()
    }

    pub fn web_url(&self) -> Option<&str> {
        self.web_url.as_deref()
    }

    pub fn with_metadata(
        mut self,
        etag: Option<String>,
        ctag: Option<String>,
        web_url: Option<String>,
    ) -> Self {
        self.etag = etag;
        self.ctag = ctag;
        self.web_url = web_url;
        self
    }

    pub fn with_parent(mut self, parent_id: Option<ItemId>) -> Self {
        self.parent_id = parent_id;
        self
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

    pub fn has_more(&self) -> bool {
        self.next_page_token.is_some()
    }
}

impl fmt::Display for AccountType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Personal => f.write_str("personal"),
        }
    }
}
