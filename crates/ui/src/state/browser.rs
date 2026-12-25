use rundrive_domain::{Drive, DriveItem, ItemId, PageToken};

// ---------------------------------------------------------------------------
// Remote browser
// ---------------------------------------------------------------------------

pub const ROOT_FOLDER_NAME: &str = "My files";

/// One breadcrumb entry: the drive root (`id == None`) or a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreadcrumbSegment {
    pub id: Option<ItemId>,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum FolderStatus {
    /// Nothing loaded yet (signed out or before the first request).
    #[default]
    Idle,
    Loading,
    Loaded,
    Error(String),
}

/// Reducer actions for the remote browser.
///
/// Every load action carries the generation it belongs to. Navigation bumps the
/// generation, so a response that arrives for a folder the user already left is
/// ignored instead of overwriting the current folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserAction {
    /// First page load for the current folder.
    LoadStarted {
        generation: u64,
    },
    LoadSucceeded {
        generation: u64,
        items: Vec<DriveItem>,
        next_page: Option<PageToken>,
    },
    LoadFailed {
        generation: u64,
        message: String,
    },
    /// Refresh of the current folder; keeps existing rows visible.
    RefreshStarted {
        generation: u64,
    },
    /// Next page append (pagination).
    MoreStarted {
        generation: u64,
    },
    MoreSucceeded {
        generation: u64,
        items: Vec<DriveItem>,
        next_page: Option<PageToken>,
    },
    MoreFailed {
        generation: u64,
        message: String,
    },
    NavigateRoot,
    NavigateInto {
        id: ItemId,
        name: String,
    },
    NavigateUp,
    /// Jump to a breadcrumb index (`0` is the drive root).
    NavigateTo(usize),
    Select(Option<ItemId>),
    SearchChanged(String),
}

/// Pure view model for the remote file browser.
///
/// It owns the navigation stack, the loaded page, selection, the client-side
/// search filter, and the loading/error states. The view translates actions into
/// `AppServices` calls; this type never performs IO.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BrowserState {
    root_item_id: Option<ItemId>,
    stack: Vec<BreadcrumbSegment>,
    items: Vec<DriveItem>,
    next_page: Option<PageToken>,
    status: FolderStatus,
    loading_more: bool,
    append_error: Option<String>,
    selected: Option<ItemId>,
    search: String,
    /// Monotonic id of the current folder view. Navigation and drive changes
    /// bump it; responses tagged with an older id are stale.
    load_generation: u64,
}

impl BrowserState {
    pub fn new() -> Self {
        Self {
            stack: vec![BreadcrumbSegment {
                id: None,
                name: ROOT_FOLDER_NAME.to_string(),
            }],
            ..Self::default()
        }
    }

    /// Seeds the default drive's root item, used as the upload/folder parent.
    ///
    /// A drive load invalidates any folder response still in flight.
    pub fn set_drive(&mut self, drive: &Drive) {
        self.root_item_id = Some(drive.root_item_id().clone());
        self.loading_more = false;
        self.append_error = None;
        self.invalidate_load();
    }

    pub fn clear(&mut self) {
        // Keep the generation monotonic so a response from the previous session
        // cannot land in the fresh browser state.
        let generation = self.load_generation;
        *self = Self::new();
        self.load_generation = generation;
        self.invalidate_load();
    }

    /// True once the signed-in user's default drive has been loaded.
    pub fn has_drive(&self) -> bool {
        self.root_item_id.is_some()
    }

    /// Id that the next load response must carry.
    pub fn generation(&self) -> u64 {
        self.load_generation
    }

    /// Id to tag the next request with. Callers use this before applying
    /// [`BrowserAction::LoadStarted`].
    pub fn next_generation(&self) -> u64 {
        self.load_generation.saturating_add(1)
    }

    pub fn root_item_id(&self) -> Option<&ItemId> {
        self.root_item_id.as_ref()
    }

    /// The current folder id, or `None` for the drive root.
    pub fn current_folder_id(&self) -> Option<&ItemId> {
        self.stack.last().and_then(|crumb| crumb.id.as_ref())
    }

    /// Parent id for uploads and folder creation: the current folder, falling
    /// back to the drive root item.
    pub fn upload_parent_id(&self) -> Option<&ItemId> {
        self.current_folder_id().or(self.root_item_id.as_ref())
    }

    pub fn breadcrumbs(&self) -> Vec<BreadcrumbSegment> {
        self.stack.clone()
    }

    pub fn can_go_up(&self) -> bool {
        self.stack.len() > 1
    }

    pub fn status(&self) -> &FolderStatus {
        &self.status
    }

    pub fn is_loading(&self) -> bool {
        matches!(self.status, FolderStatus::Loading)
    }

    pub fn error(&self) -> Option<&str> {
        match &self.status {
            FolderStatus::Error(message) => Some(message),
            _ => None,
        }
    }

    pub fn items(&self) -> &[DriveItem] {
        &self.items
    }

    pub fn visible_items(&self) -> Vec<&DriveItem> {
        let needle = self.search.trim().to_lowercase();
        self.items
            .iter()
            .filter(|item| needle.is_empty() || item.name().to_lowercase().contains(&needle))
            .collect()
    }

    pub fn next_page(&self) -> Option<&PageToken> {
        self.next_page.as_ref()
    }

    pub fn has_more(&self) -> bool {
        self.next_page.is_some()
    }

    pub fn is_loading_more(&self) -> bool {
        self.loading_more
    }

    pub fn append_error(&self) -> Option<&str> {
        self.append_error.as_deref()
    }

    pub fn selected_id(&self) -> Option<&ItemId> {
        self.selected.as_ref()
    }

    pub fn selected_item(&self) -> Option<&DriveItem> {
        let selected = self.selected.as_ref()?;
        self.items.iter().find(|item| item.id() == selected)
    }

    /// The selected item only while it is visible under the active search filter.
    ///
    /// Actions such as Download must not operate on a selection hidden by search.
    pub fn selected_visible_item(&self) -> Option<&DriveItem> {
        let selected = self.selected.as_ref()?;
        self.visible_items()
            .into_iter()
            .find(|item| item.id() == selected)
    }

    pub fn search(&self) -> &str {
        &self.search
    }

    pub fn is_searching(&self) -> bool {
        !self.search.trim().is_empty()
    }

    pub fn has_no_matches(&self) -> bool {
        self.is_searching() && self.visible_items().is_empty()
    }

    pub fn apply(&mut self, action: BrowserAction) {
        match action {
            BrowserAction::LoadStarted { generation }
            | BrowserAction::RefreshStarted { generation } => {
                // A load started before a navigation must not move the current
                // view backwards to an older generation. A refresh keeps rows on
                // screen so it does not flash an empty list.
                if generation < self.load_generation {
                    return;
                }
                self.load_generation = generation;
                self.status = FolderStatus::Loading;
                self.append_error = None;
            }
            BrowserAction::LoadSucceeded {
                generation,
                items,
                next_page,
            } => {
                if !self.is_current_load(generation) {
                    return;
                }
                self.items = items;
                self.next_page = next_page;
                self.loading_more = false;
                self.append_error = None;
                self.status = FolderStatus::Loaded;
                self.reconcile_selection();
            }
            BrowserAction::LoadFailed {
                generation,
                message,
            } => {
                if !self.is_current_load(generation) {
                    return;
                }
                self.status = FolderStatus::Error(message);
                self.loading_more = false;
            }
            BrowserAction::MoreStarted { generation } => {
                if !self.is_current_load(generation) {
                    return;
                }
                self.loading_more = true;
                self.append_error = None;
            }
            BrowserAction::MoreSucceeded {
                generation,
                items,
                next_page,
            } => {
                if !self.is_current_load(generation) {
                    return;
                }
                self.items.extend(items);
                self.next_page = next_page;
                self.loading_more = false;
                self.append_error = None;
                if !self.items.is_empty() {
                    self.status = FolderStatus::Loaded;
                }
            }
            BrowserAction::MoreFailed {
                generation,
                message,
            } => {
                if !self.is_current_load(generation) {
                    return;
                }
                self.loading_more = false;
                self.append_error = Some(message);
            }
            BrowserAction::NavigateRoot => self.navigate_to(0),
            BrowserAction::NavigateInto { id, name } => {
                self.stack.push(BreadcrumbSegment { id: Some(id), name });
                self.begin_navigation();
            }
            BrowserAction::NavigateUp => {
                if self.can_go_up() {
                    self.stack.pop();
                    self.begin_navigation();
                }
            }
            BrowserAction::NavigateTo(index) => self.navigate_to(index),
            BrowserAction::Select(id) => {
                self.selected = id.filter(|id| self.items.iter().any(|item| item.id() == id));
            }
            BrowserAction::SearchChanged(search) => self.search = search,
        }
    }

    fn navigate_to(&mut self, index: usize) {
        if index >= self.stack.len() || index + 1 == self.stack.len() {
            return;
        }
        self.stack.truncate(index + 1);
        self.begin_navigation();
    }

    fn begin_navigation(&mut self) {
        self.items.clear();
        self.next_page = None;
        self.loading_more = false;
        self.append_error = None;
        self.selected = None;
        self.search.clear();
        self.status = FolderStatus::Loading;
        self.invalidate_load();
    }

    /// Invalidates in-flight responses and records the new generation.
    fn invalidate_load(&mut self) {
        self.load_generation = self.load_generation.saturating_add(1);
    }

    fn is_current_load(&self, generation: u64) -> bool {
        generation == self.load_generation
    }

    fn reconcile_selection(&mut self) {
        if let Some(selected) = self.selected.as_ref()
            && !self.items.iter().any(|item| item.id() == selected)
        {
            self.selected = None;
        }
    }
}
