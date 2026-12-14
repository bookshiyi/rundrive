use chrono::{DateTime, Utc};
use rundrive_application::{AppEvent, TransferQueueStatus, TransferSnapshot, UpdateInfo};
use rundrive_domain::{
    Account, Drive, DriveId, DriveItem, ItemId, LocalPath, PageToken, Transfer, TransferId,
    TransferState,
};

use crate::components::format::{format_bytes, format_local_time};

// ---------------------------------------------------------------------------
// Session
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionStatus {
    Checking,
    SignedOut,
    SigningIn,
    SignedIn(Account),
    Error(String),
}

impl SessionStatus {
    pub fn error(&self) -> Option<&str> {
        match self {
            Self::Error(message) => Some(message),
            _ => None,
        }
    }
}

/// Which screen the shell shows next to the sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Screen {
    #[default]
    Files,
    Transfers,
    Settings,
}

// ---------------------------------------------------------------------------
// Remote browser
// ---------------------------------------------------------------------------

pub const ROOT_FOLDER_NAME: &str = "My files";

/// One breadcrumb entry: the drive root (`id == None`) or a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreadcrumbSegment {
    pub id: Option<ItemId>,
    pub name: String,
    pub is_current: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum FolderStatus {
    /// Nothing loaded yet (signed out or before the first request).
    #[default]
    Idle,
    Loading,
    Loaded,
    Empty,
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
/// The folder request the browser is currently waiting for.
#[derive(Debug, Clone, PartialEq, Eq)]
struct InFlightLoad {
    generation: u64,
    drive_id: Option<DriveId>,
    folder_id: Option<ItemId>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BrowserState {
    drive_id: Option<DriveId>,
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
    load_in_flight: Option<InFlightLoad>,
}

impl BrowserState {
    pub fn new() -> Self {
        Self {
            stack: vec![BreadcrumbSegment {
                id: None,
                name: ROOT_FOLDER_NAME.to_string(),
                is_current: true,
            }],
            ..Self::default()
        }
    }

    /// Seeds the drive identity used to build folder requests.
    ///
    /// A drive change invalidates any folder request still in flight.
    pub fn set_drive(&mut self, drive: &Drive) {
        // Re-applying the same drive (the restore action and the DriveLoaded
        // event both do) must not invalidate the load it just started.
        let changed = self.drive_id.as_ref() != Some(drive.id());
        self.drive_id = Some(drive.id().clone());
        self.root_item_id = Some(drive.root_item_id().clone());
        if changed {
            self.invalidate_load();
        }
    }

    pub fn clear(&mut self) {
        // Keep the generation monotonic so a response from the previous session
        // cannot land in the fresh browser state.
        let generation = self.load_generation;
        *self = Self::new();
        self.load_generation = generation;
        self.invalidate_load();
    }

    pub fn drive_id(&self) -> Option<&DriveId> {
        self.drive_id.as_ref()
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

    /// True while the given folder request is being awaited.
    ///
    /// The app uses this to collapse duplicate requests (for example the restore
    /// path and the `DriveLoaded` event both asking for the root page).
    pub fn is_load_in_flight_for(&self, drive_id: &DriveId, folder_id: Option<&ItemId>) -> bool {
        self.load_in_flight.as_ref().is_some_and(|load| {
            load.drive_id.as_ref() == Some(drive_id) && load.folder_id.as_ref() == folder_id
        })
    }

    pub fn root_item_id(&self) -> Option<&ItemId> {
        self.root_item_id.as_ref()
    }

    /// The current folder id, or `None` for the drive root.
    pub fn current_folder_id(&self) -> Option<&ItemId> {
        self.stack.last().and_then(|crumb| crumb.id.as_ref())
    }

    pub fn current_folder_name(&self) -> &str {
        self.stack
            .last()
            .map(|crumb| crumb.name.as_str())
            .unwrap_or(ROOT_FOLDER_NAME)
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

    pub fn depth(&self) -> usize {
        self.stack.len()
    }

    pub fn status(&self) -> &FolderStatus {
        &self.status
    }

    pub fn is_loading(&self) -> bool {
        matches!(self.status, FolderStatus::Loading)
    }

    pub fn is_empty(&self) -> bool {
        matches!(self.status, FolderStatus::Empty)
    }

    pub fn is_retryable(&self) -> bool {
        matches!(self.status, FolderStatus::Error(_) | FolderStatus::Empty)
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

    pub fn select(&mut self, id: Option<ItemId>) {
        self.selected = id;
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
            BrowserAction::LoadStarted { generation } => {
                // A load started before a navigation must not move the current
                // view backwards to an older generation.
                if generation < self.load_generation {
                    return;
                }
                self.load_generation = generation;
                self.status = FolderStatus::Loading;
                self.append_error = None;
                self.mark_load_in_flight(generation);
            }
            BrowserAction::RefreshStarted { generation } => {
                if generation < self.load_generation {
                    return;
                }
                // Keep rows on screen so a refresh does not flash an empty list.
                self.load_generation = generation;
                self.status = FolderStatus::Loading;
                self.append_error = None;
                self.mark_load_in_flight(generation);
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
                self.load_in_flight = None;
                self.status = if self.items.is_empty() {
                    FolderStatus::Empty
                } else {
                    FolderStatus::Loaded
                };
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
                self.load_in_flight = None;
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
                self.stack.push(BreadcrumbSegment {
                    id: Some(id),
                    name,
                    is_current: true,
                });
                self.mark_current();
                self.begin_navigation();
            }
            BrowserAction::NavigateUp => {
                if self.can_go_up() {
                    self.stack.pop();
                    self.mark_current();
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
        self.mark_current();
        self.begin_navigation();
    }

    fn mark_current(&mut self) {
        let last = self.stack.len().saturating_sub(1);
        for (index, crumb) in self.stack.iter_mut().enumerate() {
            crumb.is_current = index == last;
        }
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
        self.load_in_flight = None;
    }

    fn mark_load_in_flight(&mut self, generation: u64) {
        self.load_in_flight = Some(InFlightLoad {
            generation,
            drive_id: self.drive_id.clone(),
            folder_id: self.current_folder_id().cloned(),
        });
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

// ---------------------------------------------------------------------------
// Download destinations
// ---------------------------------------------------------------------------

/// Remembers which destinations already have a queued/running download.
///
/// The queue exposes no destination, so the UI reserves it when enqueueing and
/// releases it when the transfer becomes terminal. This prevents two transfers
/// from sharing one `.partial` file; the backend also makes the partial path
/// unique per transfer id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PendingDownloads {
    entries: Vec<(LocalPath, TransferId)>,
}

impl PendingDownloads {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn contains(&self, destination: &LocalPath) -> bool {
        self.entries
            .iter()
            .any(|(existing, _)| existing == destination)
    }

    /// Reserves the destination. Returns `false` when it is already taken.
    pub fn reserve(&mut self, destination: &LocalPath, id: TransferId) -> bool {
        if self.contains(destination) {
            return false;
        }
        self.entries.push((destination.clone(), id));
        true
    }

    pub fn release(&mut self, id: &TransferId) {
        self.entries.retain(|(_, existing)| existing != id);
    }

    /// Drops reservations that are terminal or no longer in the queue.
    pub fn retain_live(&mut self, snapshots: &[TransferSnapshot]) {
        self.entries.retain(|(_, id)| {
            snapshots
                .iter()
                .find(|snapshot| &snapshot.id == id)
                .is_some_and(|snapshot| !snapshot.state.is_terminal())
        });
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

// ---------------------------------------------------------------------------
// Transfer queue
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueStatus {
    pub paused: bool,
    pub manually_paused: bool,
    pub rate_limited_until: Option<DateTime<Utc>>,
    pub running: usize,
    pub max_concurrent: usize,
}

impl Default for QueueStatus {
    fn default() -> Self {
        Self {
            paused: false,
            manually_paused: false,
            rate_limited_until: None,
            running: 0,
            max_concurrent: rundrive_application::MAX_CONCURRENT_TRANSFERS,
        }
    }
}

impl From<TransferQueueStatus> for QueueStatus {
    fn from(status: TransferQueueStatus) -> Self {
        Self {
            paused: status.paused,
            manually_paused: status.manually_paused,
            rate_limited_until: status.rate_limited_until,
            running: status.running,
            max_concurrent: status.max_concurrent,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueAction {
    /// Authoritative refresh after reading `AppServices::transfers()`.
    Refreshed {
        transfers: Vec<TransferSnapshot>,
        status: QueueStatus,
    },
    /// A single `AppEvent::TransferUpdated`; upserts by transfer id.
    Updated(Transfer),
    /// `clear_finished()` ran; drop done/cancelled rows.
    FinishedCleared,
    PauseChanged(bool),
    Failed(String),
    DismissedError,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QueueState {
    transfers: Vec<TransferSnapshot>,
    status: QueueStatus,
    last_error: Option<String>,
}

impl QueueState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn transfers(&self) -> &[TransferSnapshot] {
        &self.transfers
    }

    pub fn status(&self) -> &QueueStatus {
        &self.status
    }

    pub fn is_paused(&self) -> bool {
        self.status.paused
    }

    pub fn is_rate_limited(&self) -> bool {
        self.status.rate_limited_until.is_some()
    }

    /// Label for the queue pause button.
    ///
    /// A rate-limited queue is paused by the server, not by the user, and the
    /// button cannot clear that, so it says so instead of offering "Resume".
    pub fn pause_button_label(&self) -> &'static str {
        if self.is_rate_limited() {
            "Rate limited"
        } else if self.status.manually_paused {
            "Resume"
        } else {
            "Pause"
        }
    }

    /// False while the pause is owned by a rate limit rather than the user.
    pub fn can_toggle_pause(&self) -> bool {
        !self.is_rate_limited()
    }

    /// The manual pause value a toggle should write.
    pub fn next_manual_pause(&self) -> bool {
        !self.status.manually_paused
    }

    pub fn active_count(&self) -> usize {
        self.transfers
            .iter()
            .filter(|transfer| !transfer.state.is_terminal())
            .count()
    }

    /// True when an update restart would interrupt work (queued, running, or
    /// paused transfers). Failed transfers do not block an update.
    pub fn has_active_transfers(&self) -> bool {
        self.transfers.iter().any(|transfer| {
            !matches!(
                transfer.state,
                TransferState::Done | TransferState::Cancelled | TransferState::Failed
            )
        })
    }

    pub fn has_finished(&self) -> bool {
        self.transfers.iter().any(|transfer| {
            matches!(
                transfer.state,
                TransferState::Done | TransferState::Cancelled
            )
        })
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn status_text(&self) -> String {
        if let Some(until) = self.status.rate_limited_until {
            return format!("Rate limited until {}", format_local_time(until));
        }
        if self.status.manually_paused {
            return "Paused".to_string();
        }
        if self.status.running > 0 {
            return format!("{} transferring", self.status.running);
        }
        if self.active_count() > 0 {
            return "Queued".to_string();
        }
        "Idle".to_string()
    }

    pub fn summary_text(&self) -> String {
        let active = self.active_count();
        if active == 0 {
            return self.status_text();
        }
        format!("{active} active · {}", self.status_text())
    }

    pub fn clear(&mut self) {
        self.transfers.clear();
        self.last_error = None;
        self.status = QueueStatus::default();
    }

    pub fn apply(&mut self, action: QueueAction) {
        match action {
            QueueAction::Refreshed { transfers, status } => {
                self.transfers = transfers;
                self.status = status;
                // A successful read proves the previous action's error is over.
                self.last_error = None;
            }
            QueueAction::Updated(transfer) => {
                let snapshot = TransferSnapshot::from(&transfer);
                match self
                    .transfers
                    .iter_mut()
                    .find(|existing| existing.id == snapshot.id)
                {
                    Some(existing) => *existing = snapshot,
                    None => self.transfers.push(snapshot),
                }
            }
            QueueAction::FinishedCleared => {
                self.transfers
                    .retain(|transfer| !transfer.state.is_terminal());
            }
            QueueAction::PauseChanged(paused) => {
                // Only the manual half changes: an active rate limit still keeps
                // the queue paused until the authoritative refresh says otherwise.
                self.status.manually_paused = paused;
                self.status.paused = paused || self.is_rate_limited();
            }
            QueueAction::Failed(message) => self.last_error = Some(message),
            QueueAction::DismissedError => self.last_error = None,
        }
    }

    /// Removes one transfer (after the queue reports it was cleared).
    pub fn remove(&mut self, id: &TransferId) {
        self.transfers.retain(|transfer| &transfer.id != id);
    }
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeChoice {
    pub fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "system" | "" => Some(Self::System),
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }

    pub fn all() -> [Self; 3] {
        [Self::System, Self::Light, Self::Dark]
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsAction {
    /// Initial load from the persisted settings store.
    Loaded {
        theme: ThemeChoice,
    },
    ThemeChanged(ThemeChoice),
    /// Reading the persisted settings failed; this is not a save failure.
    LoadFailed(String),
    SaveRequested,
    /// The save finished for `theme`; the user may already have picked another.
    SaveSucceeded {
        theme: ThemeChoice,
    },
    SaveFailed(String),
}

/// Settings the GUI may change: the theme, nothing else.
///
/// Sign-in configuration lives outside the GUI, so nothing here reads, edits, or
/// displays it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsState {
    theme: ThemeChoice,
    saved_theme: ThemeChoice,
    dirty: bool,
    loaded: bool,
    load_error: Option<String>,
    save_error: Option<String>,
    note: Option<String>,
}

impl Default for SettingsState {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::System,
            saved_theme: ThemeChoice::System,
            dirty: false,
            loaded: false,
            load_error: None,
            save_error: None,
            note: None,
        }
    }
}

impl SettingsState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn theme(&self) -> ThemeChoice {
        self.theme
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn load_error(&self) -> Option<&str> {
        self.load_error.as_deref()
    }

    pub fn save_error(&self) -> Option<&str> {
        self.save_error.as_deref()
    }

    pub fn note(&self) -> Option<&str> {
        self.note.as_deref()
    }

    /// True when there is an unsaved theme change to persist.
    pub fn can_save(&self) -> bool {
        self.dirty
    }

    pub fn apply(&mut self, action: SettingsAction) {
        match action {
            SettingsAction::Loaded { theme } => {
                self.theme = theme;
                self.saved_theme = theme;
                self.dirty = false;
                self.loaded = true;
                self.load_error = None;
                self.save_error = None;
            }
            SettingsAction::ThemeChanged(theme) => {
                self.theme = theme;
                self.dirty = theme != self.saved_theme;
                self.note = None;
            }
            SettingsAction::LoadFailed(message) => {
                self.load_error = Some(message);
                self.note = None;
            }
            SettingsAction::SaveRequested => {
                self.save_error = None;
            }
            SettingsAction::SaveSucceeded { theme } => {
                // The user may have changed the theme while the save ran; only
                // record what was actually written and re-derive the dirty flag.
                self.saved_theme = theme;
                self.dirty = self.theme != self.saved_theme;
                self.save_error = None;
                self.note = Some("Settings saved.".to_string());
            }
            SettingsAction::SaveFailed(message) => {
                self.save_error = Some(message);
                self.note = None;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// In-app updates
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UpdateStatus {
    /// No check has run yet, or an automatic check found nothing.
    #[default]
    Idle,
    Checking,
    Available,
    UpToDate,
    Downloading {
        downloaded: u64,
        total: Option<u64>,
    },
    Installed,
    CheckFailed(String),
    InstallFailed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateAction {
    /// A startup or manual check began. Manual failures stay visible; automatic
    /// failures are silent so a flaky network never blocks the app.
    CheckStarted {
        manual: bool,
    },
    Available(UpdateInfo),
    UpToDate,
    CheckFailed(String),
    InstallStarted,
    Progress {
        downloaded: u64,
        total: Option<u64>,
    },
    Installed,
    InstallFailed(String),
}

/// Pure update view model: the known release, the current step, and whether a
/// failure came from a manual check.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UpdateState {
    status: UpdateStatus,
    info: Option<UpdateInfo>,
    manual: bool,
}

impl UpdateState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn status(&self) -> &UpdateStatus {
        &self.status
    }

    pub fn info(&self) -> Option<&UpdateInfo> {
        self.info.as_ref()
    }

    /// A known release, unless a check or install is currently running.
    pub fn has_known_update(&self) -> bool {
        self.info.is_some() && !self.is_busy()
    }

    pub fn is_busy(&self) -> bool {
        matches!(
            self.status,
            UpdateStatus::Checking | UpdateStatus::Downloading { .. } | UpdateStatus::Installed
        )
    }

    /// True once the archive is downloading or being put in place. Unlike
    /// [`is_busy`](Self::is_busy), this excludes a cheap manifest check.
    pub fn is_installing(&self) -> bool {
        matches!(
            self.status,
            UpdateStatus::Downloading { .. } | UpdateStatus::Installed
        )
    }

    pub fn can_check(&self) -> bool {
        !self.is_busy()
    }

    pub fn can_install(&self) -> bool {
        self.info.is_some() && !self.is_busy()
    }

    pub fn apply(&mut self, action: UpdateAction) {
        match action {
            UpdateAction::CheckStarted { manual } => {
                self.manual = manual;
                self.status = UpdateStatus::Checking;
            }
            UpdateAction::Available(info) => {
                self.info = Some(info);
                self.status = UpdateStatus::Available;
                self.manual = false;
            }
            UpdateAction::UpToDate => {
                // A previous "available" release is stale once the manifest no
                // longer lists it as newer.
                self.info = None;
                self.status = if self.manual {
                    UpdateStatus::UpToDate
                } else {
                    UpdateStatus::Idle
                };
                self.manual = false;
            }
            UpdateAction::CheckFailed(message) => {
                self.status = if self.manual {
                    UpdateStatus::CheckFailed(message)
                } else {
                    UpdateStatus::Idle
                };
                self.manual = false;
            }
            UpdateAction::InstallStarted => {
                self.manual = false;
                self.status = UpdateStatus::Downloading {
                    downloaded: 0,
                    total: None,
                };
            }
            UpdateAction::Progress { downloaded, total } => {
                self.status = UpdateStatus::Downloading { downloaded, total };
            }
            UpdateAction::Installed => {
                self.status = UpdateStatus::Installed;
            }
            UpdateAction::InstallFailed(message) => {
                self.status = UpdateStatus::InstallFailed(message);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Top-level UI state
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiAction {
    RestoreStarted,
    RestoreFinished(Option<Account>),
    RestoreFailed(String),
    SignInStarted,
    SignInFinished(Account),
    SignOutStarted,
    SignedOut,
    DriveLoaded(Drive),
    TransferUpdated(Transfer),
    Failed(String),
    ShowScreen(Screen),
    /// Collapse the shell sidebar to icons, or expand it again.
    ToggleSidebar,
    Browser(BrowserAction),
    Queue(QueueAction),
    Settings(SettingsAction),
    Update(UpdateAction),
    DismissMessage,
}

/// Pure view-model state for the whole window.
///
/// Keeping reduction independent of GPUI makes the state machine unit-testable
/// without a window, executor, or network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiState {
    status: SessionStatus,
    drive: Option<Drive>,
    transfer: Option<Transfer>,
    message: Option<String>,
    screen: Screen,
    sidebar_collapsed: bool,
    browser: BrowserState,
    queue: QueueState,
    settings: SettingsState,
    update: UpdateState,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            status: SessionStatus::Checking,
            drive: None,
            transfer: None,
            message: None,
            screen: Screen::Files,
            sidebar_collapsed: false,
            browser: BrowserState::new(),
            queue: QueueState::new(),
            settings: SettingsState::new(),
            update: UpdateState::new(),
        }
    }
}

impl UiState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn signed_out() -> Self {
        Self {
            status: SessionStatus::SignedOut,
            ..Self::default()
        }
    }

    /// Test/constructor helper for a ready browser with a signed-in account.
    pub fn signed_in(account: Account, drive: Drive) -> Self {
        let mut state = Self::default();
        state.apply(UiAction::RestoreFinished(Some(account)));
        state.apply(UiAction::DriveLoaded(drive));
        state
    }

    pub fn status(&self) -> &SessionStatus {
        &self.status
    }

    pub fn account(&self) -> Option<&Account> {
        match &self.status {
            SessionStatus::SignedIn(account) => Some(account),
            _ => None,
        }
    }

    pub fn drive(&self) -> Option<&Drive> {
        self.drive.as_ref()
    }

    pub fn transfer(&self) -> Option<&Transfer> {
        self.transfer.as_ref()
    }

    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    pub fn screen(&self) -> Screen {
        self.screen
    }

    /// Icons-only sidebar. Starts expanded and is not persisted.
    pub fn sidebar_collapsed(&self) -> bool {
        self.sidebar_collapsed
    }

    pub fn browser(&self) -> &BrowserState {
        &self.browser
    }

    pub fn browser_mut(&mut self) -> &mut BrowserState {
        &mut self.browser
    }

    pub fn queue(&self) -> &QueueState {
        &self.queue
    }

    pub fn settings(&self) -> &SettingsState {
        &self.settings
    }

    pub fn settings_mut(&mut self) -> &mut SettingsState {
        &mut self.settings
    }

    pub fn update(&self) -> &UpdateState {
        &self.update
    }

    pub fn update_mut(&mut self) -> &mut UpdateState {
        &mut self.update
    }

    pub fn is_busy(&self) -> bool {
        matches!(
            self.status,
            SessionStatus::Checking | SessionStatus::SigningIn
        )
    }

    pub fn is_signed_in(&self) -> bool {
        matches!(self.status, SessionStatus::SignedIn(_))
    }

    pub fn can_sign_in(&self) -> bool {
        matches!(
            self.status,
            SessionStatus::SignedOut | SessionStatus::Error(_)
        )
    }

    pub fn status_text(&self) -> String {
        match &self.status {
            SessionStatus::Checking => "Checking your saved session…".to_string(),
            SessionStatus::SignedOut => {
                "Sign in to browse and transfer files in your OneDrive.".to_string()
            }
            SessionStatus::SigningIn => {
                "Waiting for Microsoft sign-in in your browser…".to_string()
            }
            SessionStatus::SignedIn(account) => {
                format!("Signed in as {}.", account.display_name())
            }
            SessionStatus::Error(message) => format!("Something went wrong: {message}"),
        }
    }

    pub fn quota_text(&self) -> Option<String> {
        let quota = self.drive.as_ref()?.quota()?;
        Some(format!(
            "{} free of {}",
            format_bytes(quota.remaining),
            format_bytes(quota.total)
        ))
    }

    pub fn apply(&mut self, action: UiAction) {
        match action {
            UiAction::RestoreStarted => {
                self.status = SessionStatus::Checking;
                self.message = None;
            }
            UiAction::RestoreFinished(Some(account)) => {
                self.status = SessionStatus::SignedIn(account);
                self.message = None;
            }
            UiAction::RestoreFinished(None) => {
                self.status = SessionStatus::SignedOut;
                self.message = None;
            }
            UiAction::RestoreFailed(message) => {
                self.status = SessionStatus::Error(message);
                self.message = None;
            }
            UiAction::SignInStarted => {
                self.status = SessionStatus::SigningIn;
                self.message = None;
            }
            UiAction::SignInFinished(account) => {
                self.status = SessionStatus::SignedIn(account);
                self.message = None;
            }
            UiAction::SignOutStarted => {
                self.message = None;
            }
            UiAction::SignedOut => {
                self.status = SessionStatus::SignedOut;
                self.drive = None;
                self.transfer = None;
                self.message = None;
                self.screen = Screen::Files;
                self.browser.clear();
                self.queue.clear();
                // Settings are app-wide (theme) and survive sign-out.
            }
            UiAction::DriveLoaded(drive) => {
                self.browser.set_drive(&drive);
                self.drive = Some(drive);
                self.message = None;
            }
            UiAction::TransferUpdated(transfer) => {
                // Late events from a queue reset arrive after sign-out; they must
                // not resurrect rows in the signed-out UI.
                if !self.is_signed_in() {
                    return;
                }
                self.queue.apply(QueueAction::Updated(transfer.clone()));
                self.transfer = Some(transfer);
            }
            UiAction::Failed(message) => match self.status {
                SessionStatus::SignedIn(_) => {
                    self.message = Some(message);
                }
                _ => {
                    self.status = SessionStatus::Error(message);
                    self.message = None;
                }
            },
            UiAction::ShowScreen(screen) => self.screen = screen,
            UiAction::ToggleSidebar => self.sidebar_collapsed = !self.sidebar_collapsed,
            UiAction::Browser(action) => self.browser.apply(action),
            UiAction::Queue(action) => {
                // The queue snapshot is only meaningful for a signed-in session.
                if !self.is_signed_in() {
                    return;
                }
                self.queue.apply(action);
            }
            UiAction::Settings(action) => self.settings.apply(action),
            UiAction::Update(action) => self.update.apply(action),
            UiAction::DismissMessage => self.message = None,
        }
    }

    pub fn apply_event(&mut self, event: &AppEvent) {
        if let Some(action) = action_for_event(event) {
            self.apply(action);
        }
    }
}

/// Maps an application event to a UI action.
///
/// `TransferQueueChanged` has no payload: the view re-reads the authoritative
/// queue snapshot through `AppServices::transfers()`.
pub fn action_for_event(event: &AppEvent) -> Option<UiAction> {
    match event {
        AppEvent::SignedIn { account } => Some(UiAction::SignInFinished(account.clone())),
        AppEvent::SessionRestored { account } => {
            Some(UiAction::RestoreFinished(Some(account.clone())))
        }
        AppEvent::SignedOut => Some(UiAction::SignedOut),
        AppEvent::DriveLoaded { drive } => Some(UiAction::DriveLoaded(drive.clone())),
        AppEvent::TransferUpdated { transfer } => Some(UiAction::TransferUpdated(transfer.clone())),
        AppEvent::TransferQueueChanged => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rundrive_domain::{
        AccountId, AccountType, DriveQuota, ItemId, ItemName, TransferDirection, TransferId,
    };

    fn account() -> Account {
        Account::new(
            AccountId::new("account-1").unwrap(),
            "Ada Lovelace".to_string(),
            AccountType::Personal,
            "consumers".to_string(),
        )
        .unwrap()
    }

    fn drive() -> Drive {
        Drive::new(
            DriveId::new("drive-1").unwrap(),
            "personal".to_string(),
            ItemId::new("root-1").unwrap(),
            Some(DriveQuota::new(100, 10, 90)),
        )
    }

    #[test]
    fn initial_state_is_checking_and_not_actionable() {
        let state = UiState::new();
        assert_eq!(state.status(), &SessionStatus::Checking);
        assert!(state.is_busy());
        assert!(!state.can_sign_in());
        assert!(state.account().is_none());
    }

    #[test]
    fn restore_without_account_moves_to_onboarding() {
        let mut state = UiState::new();
        state.apply(UiAction::RestoreFinished(None));
        assert_eq!(state.status(), &SessionStatus::SignedOut);
        assert!(state.can_sign_in());
        assert!(!state.is_signed_in());
    }

    #[test]
    fn restore_with_account_signs_in_and_shows_the_account() {
        let mut state = UiState::new();
        state.apply(UiAction::RestoreFinished(Some(account())));
        assert!(state.is_signed_in());
        assert_eq!(state.account().unwrap(), &account());
        assert!(state.status_text().contains("Ada Lovelace"));
    }

    #[test]
    fn sign_in_transitions_through_signing_in() {
        let mut state = UiState::signed_out();
        state.apply(UiAction::SignInStarted);
        assert_eq!(state.status(), &SessionStatus::SigningIn);
        assert!(state.is_busy());
        assert!(!state.can_sign_in());

        state.apply(UiAction::SignInFinished(account()));
        assert!(state.is_signed_in());
        assert!(!state.is_busy());
    }

    #[test]
    fn sign_in_failure_is_visible_and_retryable() {
        let mut state = UiState::signed_out();
        state.apply(UiAction::SignInStarted);
        state.apply(UiAction::Failed("browser was closed".to_string()));
        assert!(matches!(state.status(), SessionStatus::Error(_)));
        assert!(state.can_sign_in());
        assert!(state.status_text().contains("browser was closed"));
    }

    #[test]
    fn drive_load_failure_keeps_the_signed_in_session() {
        let mut state = UiState::new();
        state.apply(UiAction::RestoreFinished(Some(account())));
        state.apply(UiAction::Failed("offline".to_string()));
        assert!(state.is_signed_in());
        assert_eq!(state.message(), Some("offline"));
    }

    #[test]
    fn drive_is_loaded_and_cleared_on_sign_out() {
        let mut state = UiState::new();
        state.apply(UiAction::RestoreFinished(Some(account())));
        state.apply(UiAction::DriveLoaded(drive()));
        assert_eq!(state.drive().unwrap(), &drive());
        assert_eq!(state.quota_text().as_deref(), Some("90 B free of 100 B"));

        state.apply(UiAction::SignedOut);
        assert_eq!(state.status(), &SessionStatus::SignedOut);
        assert!(state.drive().is_none());
        assert!(state.account().is_none());
    }

    #[test]
    fn transfer_events_are_exposed_for_the_status_bar() {
        let mut state = UiState::new();
        state.apply(UiAction::RestoreFinished(Some(account())));
        let transfer = Transfer::new(
            TransferId::new("t1").unwrap(),
            TransferDirection::Download,
            Some(ItemId::new("i1").unwrap()),
            ItemName::new("report.pdf").unwrap(),
            100,
        );
        state.apply_event(&AppEvent::TransferUpdated {
            transfer: transfer.clone(),
        });
        assert_eq!(state.transfer(), Some(&transfer));
    }

    #[test]
    fn queue_changed_events_do_not_disturb_session_state() {
        let mut state = UiState::new();
        state.apply_event(&AppEvent::SessionRestored { account: account() });
        state.apply_event(&AppEvent::TransferQueueChanged);
        assert!(state.is_signed_in());
        assert!(state.drive().is_none());
    }

    #[test]
    fn application_events_reduce_through_the_same_state_machine() {
        let mut state = UiState::new();
        state.apply_event(&AppEvent::SessionRestored { account: account() });
        assert!(state.is_signed_in());
        state.apply_event(&AppEvent::DriveLoaded { drive: drive() });
        assert!(state.drive().is_some());
        state.apply_event(&AppEvent::SignedOut);
        assert!(!state.is_signed_in());
    }

    fn update_info() -> UpdateInfo {
        UpdateInfo::new(
            "0.2.0",
            Some("2026-12-14T00:00:00Z".to_string()),
            Some("https://github.com/bookshiyi/rundrive/releases/tag/v0.2.0".to_string()),
        )
    }

    #[test]
    fn an_available_update_is_installed_in_place() {
        let mut state = UiState::new();
        state.apply(UiAction::Update(UpdateAction::CheckStarted {
            manual: true,
        }));
        assert_eq!(state.update().status(), &UpdateStatus::Checking);
        assert!(!state.update().can_check());

        state.apply(UiAction::Update(UpdateAction::Available(update_info())));
        assert_eq!(state.update().status(), &UpdateStatus::Available);
        assert!(state.update().has_known_update());
        assert!(state.update().can_install());

        state.apply(UiAction::Update(UpdateAction::InstallStarted));
        assert!(matches!(
            state.update().status(),
            UpdateStatus::Downloading { downloaded: 0, .. }
        ));
        assert!(!state.update().can_install());

        state.apply(UiAction::Update(UpdateAction::Progress {
            downloaded: 50,
            total: Some(100),
        }));
        assert_eq!(
            state.update().status(),
            &UpdateStatus::Downloading {
                downloaded: 50,
                total: Some(100)
            }
        );

        state.apply(UiAction::Update(UpdateAction::Installed));
        assert_eq!(state.update().status(), &UpdateStatus::Installed);
        assert!(state.update().is_busy());
    }

    #[test]
    fn automatic_check_failures_stay_silent_but_manual_ones_show() {
        let mut state = UiState::new();
        state.apply(UiAction::Update(UpdateAction::CheckStarted {
            manual: false,
        }));
        state.apply(UiAction::Update(UpdateAction::CheckFailed(
            "offline".to_string(),
        )));
        assert_eq!(state.update().status(), &UpdateStatus::Idle);

        state.apply(UiAction::Update(UpdateAction::CheckStarted {
            manual: true,
        }));
        state.apply(UiAction::Update(UpdateAction::CheckFailed(
            "offline".to_string(),
        )));
        assert_eq!(
            state.update().status(),
            &UpdateStatus::CheckFailed("offline".to_string())
        );
        assert!(state.update().can_check());
    }

    #[test]
    fn a_manual_up_to_date_check_is_reported() {
        let mut state = UiState::new();
        state.apply(UiAction::Update(UpdateAction::CheckStarted {
            manual: false,
        }));
        state.apply(UiAction::Update(UpdateAction::Available(update_info())));
        state.apply(UiAction::Update(UpdateAction::CheckStarted {
            manual: true,
        }));
        state.apply(UiAction::Update(UpdateAction::UpToDate));
        assert_eq!(state.update().status(), &UpdateStatus::UpToDate);
        assert!(state.update().info().is_none());
        assert!(!state.update().has_known_update());
    }

    #[test]
    fn install_failure_keeps_the_release_visible_for_a_retry() {
        let mut state = UiState::new();
        state.apply(UiAction::Update(UpdateAction::Available(update_info())));
        state.apply(UiAction::Update(UpdateAction::InstallStarted));
        state.apply(UiAction::Update(UpdateAction::InstallFailed(
            "not writable".to_string(),
        )));
        assert_eq!(
            state.update().status(),
            &UpdateStatus::InstallFailed("not writable".to_string())
        );
        assert!(state.update().has_known_update());
        assert!(state.update().can_install());
    }

    #[test]
    fn active_transfers_block_an_update_but_failed_ones_do_not() {
        fn transfer(id: &str) -> Transfer {
            Transfer::new(
                TransferId::new(id).unwrap(),
                TransferDirection::Upload,
                None,
                ItemName::new("file.bin").unwrap(),
                10,
            )
        }

        let mut queue = QueueState::new();
        let mut running = transfer("t1");
        running.start().unwrap();
        queue.apply(QueueAction::Updated(running));
        assert!(queue.has_active_transfers());

        queue.clear();
        let mut failed = transfer("t2");
        failed.start().unwrap();
        failed.fail("offline").unwrap();
        queue.apply(QueueAction::Updated(failed));
        assert!(!queue.has_active_transfers());

        queue.clear();
        let mut done = transfer("t3");
        done.start().unwrap();
        done.complete().unwrap();
        queue.apply(QueueAction::Updated(done));
        assert!(!queue.has_active_transfers());
    }
}
