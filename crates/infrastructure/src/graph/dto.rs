use chrono::{DateTime, Utc};
use rundrive_application::AppResult;
use rundrive_domain::{
    AccountId, Drive, DriveId, DriveItem, DriveQuota, FolderPage, ItemId, ItemKind, ItemName,
    PageToken, UserProfile,
};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserDto {
    pub id: String,
    pub display_name: String,
}

impl UserDto {
    pub fn into_domain(self) -> AppResult<UserProfile> {
        Ok(UserProfile::new(
            AccountId::new(self.id)?,
            self.display_name,
        )?)
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveDto {
    pub id: String,
    pub quota: Option<QuotaDto>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaDto {
    #[serde(default)]
    pub total: u64,
    #[serde(default)]
    pub used: u64,
    #[serde(default)]
    pub remaining: u64,
}

impl DriveDto {
    pub fn into_domain(self, root_item_id: ItemId) -> AppResult<Drive> {
        Ok(Drive::new(
            DriveId::new(self.id)?,
            root_item_id,
            self.quota
                .map(|quota| DriveQuota::new(quota.total, quota.used, quota.remaining)),
        ))
    }
}

#[derive(Debug, Deserialize)]
pub struct DriveRootDto {
    pub id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemDto {
    pub id: String,
    pub name: String,
    pub size: Option<u64>,
    pub last_modified_date_time: Option<DateTime<Utc>>,
    pub folder: Option<serde_json::Value>,
}

impl ItemDto {
    pub fn into_domain(self) -> AppResult<DriveItem> {
        let id = ItemId::new(self.id)?;
        let name = ItemName::new(self.name)?;
        let kind = if self.folder.is_some() {
            ItemKind::Folder
        } else {
            ItemKind::File
        };
        Ok(DriveItem::new(
            id,
            name.into_inner(),
            kind,
            self.size.unwrap_or(0),
            // A missing timestamp is shown as the epoch, not as "now", so a
            // partial Graph response cannot make an old item look fresh.
            self.last_modified_date_time
                .unwrap_or(DateTime::<Utc>::UNIX_EPOCH),
        ))
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChildrenDto {
    #[serde(default)]
    pub value: Vec<ItemDto>,
    #[serde(rename = "@odata.nextLink")]
    pub next_link: Option<String>,
}

impl ChildrenDto {
    pub fn into_domain(self) -> AppResult<FolderPage> {
        let mut items = Vec::with_capacity(self.value.len());
        for item in self.value {
            items.push(item.into_domain()?);
        }
        let next_page_token = match self.next_link {
            Some(link) => Some(PageToken::new(link)?),
            None => None,
        };
        Ok(FolderPage::new(items, next_page_token))
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadSessionDto {
    pub upload_url: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChunkProgressDto {
    #[serde(default)]
    pub next_expected_ranges: Vec<String>,
}

impl ChunkProgressDto {
    pub fn next_offset(&self) -> Option<u64> {
        let range = self.next_expected_ranges.first()?;
        let start = range.split('-').next()?;
        start.parse::<u64>().ok()
    }
}

#[derive(Debug, Deserialize)]
pub struct GraphErrorEnvelope {
    pub error: Option<GraphErrorBody>,
}

#[derive(Debug, Deserialize)]
pub struct GraphErrorBody {
    pub code: Option<String>,
    pub message: Option<String>,
}
