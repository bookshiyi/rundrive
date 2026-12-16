use std::sync::Arc;

use rundrive_domain::{DriveItem, ItemId, ItemName};

use crate::AppResult;
use crate::ports::GraphGateway;

pub struct CreateFolder {
    graph: Arc<dyn GraphGateway>,
}

impl CreateFolder {
    pub fn new(graph: Arc<dyn GraphGateway>) -> Self {
        Self { graph }
    }

    pub async fn execute(&self, parent_id: ItemId, name: ItemName) -> AppResult<DriveItem> {
        name.validate_for_upload()?;
        self.graph.create_folder(&parent_id, &name).await
    }
}
