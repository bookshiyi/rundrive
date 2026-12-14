use std::sync::Arc;

use rundrive_domain::{Drive, DriveId, FolderPage, ItemId};

use crate::AppResult;
use crate::events::AppEvent;
use crate::models::ListChildrenRequest;
use crate::ports::{EventSink, GraphGateway};

/// Loads the signed-in user's default personal drive.
pub struct LoadDrive {
    graph: Arc<dyn GraphGateway>,
    events: Arc<dyn EventSink>,
}

impl LoadDrive {
    pub fn new(graph: Arc<dyn GraphGateway>, events: Arc<dyn EventSink>) -> Self {
        Self { graph, events }
    }

    pub async fn execute(&self) -> AppResult<Drive> {
        let drive = self.graph.get_default_drive().await?;
        self.events.emit(AppEvent::DriveLoaded {
            drive: drive.clone(),
        });
        Ok(drive)
    }
}

/// Loads one page of a remote folder. The page token is opaque and comes from
/// `@odata.nextLink`.
pub struct ListFolder {
    graph: Arc<dyn GraphGateway>,
}

impl ListFolder {
    pub fn new(graph: Arc<dyn GraphGateway>) -> Self {
        Self { graph }
    }

    pub async fn execute(&self, request: ListChildrenRequest) -> AppResult<FolderPage> {
        self.graph.list_children(request).await
    }
}

/// Explicit first-page reload, used by the refresh button.
pub struct RefreshFolder {
    graph: Arc<dyn GraphGateway>,
}

impl RefreshFolder {
    pub fn new(graph: Arc<dyn GraphGateway>) -> Self {
        Self { graph }
    }

    pub async fn execute(
        &self,
        drive_id: DriveId,
        folder_id: Option<ItemId>,
    ) -> AppResult<FolderPage> {
        self.graph
            .list_children(ListChildrenRequest {
                drive_id,
                folder_id,
                page: None,
            })
            .await
    }
}
