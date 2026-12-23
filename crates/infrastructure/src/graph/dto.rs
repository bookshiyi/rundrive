use chrono::{DateTime, Utc};
use rundrive_application::AppResult;
use rundrive_domain::{
    AccountId, AppError, ContentHash, DeltaPage, DeltaToken, Drive, DriveItem, DriveQuota,
    FolderPage, ItemId, ItemKind, ItemName, PageToken, RemoteChange, RemoteItem, RemoteVersion,
    SyncItemKind, UserProfile,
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
    pub quota: Option<QuotaDto>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaDto {
    #[serde(default)]
    pub total: u64,
    #[serde(default)]
    pub remaining: u64,
}

impl DriveDto {
    pub fn into_domain(self, root_item_id: ItemId) -> AppResult<Drive> {
        Ok(Drive::new(
            root_item_id,
            self.quota
                .map(|quota| DriveQuota::new(quota.total, quota.remaining)),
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

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeltaDto {
    /// Kept as a `Value` so a malformed top-level `value` cannot fail the
    /// whole page. Items are parsed individually below.
    #[serde(default)]
    pub value: serde_json::Value,
    #[serde(rename = "@odata.nextLink", default)]
    pub next_link: Option<serde_json::Value>,
    #[serde(rename = "@odata.deltaLink", default)]
    pub delta_link: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeltaItemDto {
    pub id: Option<serde_json::Value>,
    pub name: Option<serde_json::Value>,
    pub size: Option<serde_json::Value>,
    pub last_modified_date_time: Option<serde_json::Value>,
    pub folder: Option<serde_json::Value>,
    pub file: Option<serde_json::Value>,
    pub deleted: Option<serde_json::Value>,
    pub parent_reference: Option<serde_json::Value>,
    pub c_tag: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileFacetDto {
    pub hashes: Option<FileHashesDto>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileHashesDto {
    pub quick_xor_hash: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParentReferenceDto {
    pub id: Option<String>,
}

impl DeltaDto {
    pub fn into_domain(self) -> AppResult<DeltaPage> {
        let values = self
            .value
            .as_array()
            .cloned()
            .ok_or_else(|| AppError::Protocol("the delta value is not an array".to_string()))?;
        let mut changes = Vec::with_capacity(values.len());
        for value in values {
            let item: DeltaItemDto = match serde_json::from_value(value) {
                Ok(item) => item,
                Err(error) => {
                    tracing::warn!(%error, "skipping a delta item with an unexpected shape");
                    continue;
                }
            };
            let id_raw = item
                .id
                .and_then(|value| value.as_str().map(str::to_string))
                .unwrap_or_default();
            let Ok(id) = ItemId::new(id_raw) else {
                tracing::warn!("skipping a delta item with a missing or invalid id");
                continue;
            };
            let deleted = item
                .deleted
                .as_ref()
                .is_some_and(|value| value.is_object() || value.as_bool() == Some(true));
            if deleted {
                changes.push(RemoteChange::Delete { id });
                continue;
            }

            let Some(name) = item
                .name
                .and_then(|value| value.as_str().map(str::to_string))
            else {
                tracing::warn!(item = %id, "skipping a non-tombstone delta item without a name");
                continue;
            };
            let Ok(name) = ItemName::new(name) else {
                tracing::warn!(item = %id, "skipping a delta item with an invalid name");
                continue;
            };
            // A malformed parent id becomes an orphan; the planner records a
            // fault instead of guessing a placement.
            let parent_id = item
                .parent_reference
                .and_then(|value| serde_json::from_value::<ParentReferenceDto>(value).ok())
                .and_then(|parent| parent.id)
                .and_then(|parent| ItemId::new(parent).ok());
            let kind = if item.folder.as_ref().is_some_and(|facet| facet.is_object()) {
                SyncItemKind::Folder
            } else {
                SyncItemKind::File
            };
            let hash = item
                .file
                .and_then(|value| serde_json::from_value::<FileFacetDto>(value).ok())
                .and_then(|file| file.hashes)
                .and_then(|hashes| hashes.quick_xor_hash)
                .and_then(|hash| ContentHash::new(hash).ok());
            let parsed_size = item.size.and_then(|value| {
                value
                    .as_u64()
                    .or_else(|| value.as_str().and_then(|raw| raw.parse().ok()))
            });
            if kind == SyncItemKind::File && parsed_size.is_none() {
                tracing::warn!(item = %id, "skipping a file without a usable size");
                continue;
            }
            let size = parsed_size.unwrap_or(0);
            let mtime = item
                .last_modified_date_time
                .and_then(|value| {
                    value
                        .as_str()
                        .and_then(|raw| DateTime::parse_from_rfc3339(raw).ok())
                })
                .map(|at| at.with_timezone(&Utc))
                .unwrap_or(DateTime::<Utc>::UNIX_EPOCH);
            let c_tag = item
                .c_tag
                .and_then(|value| value.as_str().map(str::to_string));
            let version = RemoteVersion::new(size, mtime, hash, c_tag);
            changes.push(RemoteChange::Upsert(RemoteItem::new(
                id, parent_id, name, kind, version,
            )));
        }

        // A malformed paging link must not stall every future sync. Prefer the
        // other link; if both are malformed the engine sees a page with neither
        // and reports a protocol error.
        let next_link = self.next_link.and_then(|link| {
            link.as_str().and_then(|link| {
                PageToken::new(link)
                    .map_err(|error| tracing::warn!(%error, "skipping an invalid nextLink"))
                    .ok()
            })
        });
        let delta_link = self.delta_link.and_then(|link| {
            link.as_str().and_then(|link| {
                DeltaToken::new(link)
                    .map_err(|error| tracing::warn!(%error, "skipping an invalid deltaLink"))
                    .ok()
            })
        });
        Ok(DeltaPage::new(changes, next_link, delta_link))
    }
}
