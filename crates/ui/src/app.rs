//! Root GPUI entity: composes the views, owns the services handle, and bridges
//! application events into the pure [`UiState`] reducer.
//!
//! The view never talks to Graph, the keyring, or the filesystem directly: every
//! backend call goes through `AppServices` on the injected `TaskSpawner`, and the
//! results come back as [`UiAction`] values.

use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::{
    ActiveTheme as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
    label::Label,
    notification::Notification,
    table::{TableEvent, TableState},
};
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Context, Entity, Focusable as _, IntoElement, ParentElement,
    PathPromptOptions, Render, Styled, Subscription, Window, div,
};
use rundrive_application::{
    AppEvent, AppServices, AppSettings, CancelToken, DownloadRequest, InstallOutcome,
    ListChildrenRequest, SettingsStore, TaskSpawner, UpdateGateway, UpdateProgress, UploadRequest,
};
use rundrive_domain::{DriveItem, ItemId, ItemName, LocalPath, TransferId};

use crate::components::files_table::FilesTableDelegate;
use crate::state::{
    BrowserAction, PendingDownloads, QueueAction, QueueStatus, Screen, SettingsAction, ThemeChoice,
    UiAction, UiState, UpdateAction,
};

/// One local file that passed the OneDrive name rules and may be enqueued.
#[derive(Debug, PartialEq, Eq)]
struct PlannedUpload {
    name: ItemName,
    source: LocalPath,
}

/// Local files split into enqueueable uploads and names to report as skipped.
#[derive(Debug, Default, PartialEq, Eq)]
struct UploadPlan {
    uploads: Vec<PlannedUpload>,
    invalid: Vec<String>,
}

/// Validates a name the app is about to create remotely.
///
/// `ItemName::new` stays permissive so existing remote names can be listed;
/// uploads and folders created by the user must also pass the stricter rules.
fn upload_item_name(raw: &str) -> Result<ItemName, rundrive_domain::DomainError> {
    let name = ItemName::new(raw)?;
    name.validate_for_upload()?;
    Ok(name)
}

/// Plans an upload batch without touching the transfer queue.
fn plan_uploads(paths: Vec<PathBuf>) -> UploadPlan {
    let mut plan = UploadPlan::default();
    for path in paths {
        let Some(file_name) = path
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_string)
        else {
            plan.invalid.push(path.display().to_string());
            continue;
        };
        let name = match upload_item_name(&file_name) {
            Ok(name) => name,
            Err(_) => {
                plan.invalid.push(file_name.to_string());
                continue;
            }
        };
        let source = match LocalPath::new(path) {
            Ok(source) => source,
            Err(_) => {
                plan.invalid.push(file_name.to_string());
                continue;
            }
        };
        plan.uploads.push(PlannedUpload { name, source });
    }
    plan
}

/// Static environment the UI needs but must not resolve itself.
#[derive(Clone)]
pub struct UiEnvironment {
    /// Directory the save dialog starts in.
    pub download_dir: PathBuf,
    /// Package version shown on the About panel.
    pub version: String,
    /// In-app updater, or `None` in tests and headless builds.
    pub updater: Option<Arc<dyn UpdateGateway>>,
}

impl fmt::Debug for UiEnvironment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UiEnvironment")
            .field("download_dir", &self.download_dir)
            .field("version", &self.version)
            .field("updater", &self.updater.is_some())
            .finish()
    }
}

impl Default for UiEnvironment {
    fn default() -> Self {
        Self {
            download_dir: std::env::temp_dir(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            updater: None,
        }
    }
}

pub struct RunDriveApp {
    state: UiState,
    services: Option<Arc<AppServices>>,
    spawner: Option<Arc<dyn TaskSpawner>>,
    settings_store: Option<Arc<dyn SettingsStore>>,
    events: Option<tokio::sync::broadcast::Receiver<AppEvent>>,
    environment: UiEnvironment,
    window_handle: Option<AnyWindowHandle>,
    table: Option<Entity<TableState<FilesTableDelegate>>>,
    search_input: Option<Entity<InputState>>,
    folder_input: Option<Entity<InputState>>,
    /// Destinations with a queued/running download, so two transfers never
    /// share one `.partial` file.
    pending_downloads: PendingDownloads,
    _subscriptions: Vec<Subscription>,
}

impl RunDriveApp {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        services: Arc<AppServices>,
        spawner: Arc<dyn TaskSpawner>,
        settings_store: Arc<dyn SettingsStore>,
        events: tokio::sync::broadcast::Receiver<AppEvent>,
        environment: UiEnvironment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut subscriptions = Vec::new();

        let search_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search this folder")
                .clean_on_escape()
        });
        subscriptions.push(
            cx.subscribe(&search_input, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = input.read(cx).value().to_string();
                    this.search_changed(value, cx);
                }
            }),
        );

        let table = cx.new(|cx| TableState::new(FilesTableDelegate::new(), window, cx));
        subscriptions.push(cx.subscribe_in(
            &table,
            window,
            |this, _, event: &TableEvent, window, cx| {
                this.on_table_event(event, window, cx);
            },
        ));

        Self {
            state: UiState::new(),
            services: Some(services),
            spawner: Some(spawner),
            settings_store: Some(settings_store),
            events: Some(events),
            environment,
            window_handle: None,
            table: Some(table),
            search_input: Some(search_input),
            folder_input: None,
            pending_downloads: PendingDownloads::new(),
            _subscriptions: subscriptions,
        }
    }

    /// Stateless constructor used by the GPUI smoke tests.
    pub fn with_state(state: UiState, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let table = cx.new(|cx| TableState::new(FilesTableDelegate::new(), window, cx));
        let mut app = Self {
            state,
            services: None,
            spawner: None,
            settings_store: None,
            events: None,
            environment: UiEnvironment::default(),
            window_handle: None,
            table: Some(table),
            search_input: None,
            folder_input: None,
            pending_downloads: PendingDownloads::new(),
            _subscriptions: Vec::new(),
        };
        app.sync_table(cx);
        app
    }

    pub fn state(&self) -> &UiState {
        &self.state
    }

    #[cfg(test)]
    pub(crate) fn state_mut(&mut self) -> &mut UiState {
        &mut self.state
    }

    #[cfg(test)]
    pub(crate) fn table_row_count(&self, cx: &gpui_kit::App) -> usize {
        self.table
            .as_ref()
            .map(|table| table.read(cx).delegate().items().len())
            .unwrap_or(0)
    }

    pub(crate) fn environment(&self) -> &UiEnvironment {
        &self.environment
    }

    pub(crate) fn search_input(&self) -> Option<&Entity<InputState>> {
        self.search_input.as_ref()
    }

    pub(crate) fn table(&self) -> Option<&Entity<TableState<FilesTableDelegate>>> {
        self.table.as_ref()
    }

    /// False in headless tests, where no backend is wired.
    pub(crate) fn is_connected(&self) -> bool {
        self.services.is_some()
    }

    /// Captures the window handle, starts the event pump, and restores the session.
    pub fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.window_handle = Some(window.window_handle());
        self.pump_events(cx);
        self.load_settings(cx);
        self.restore(cx);
        self.start_update_check(false, cx);
    }

    // -----------------------------------------------------------------------
    // Session
    // -----------------------------------------------------------------------

    fn pump_events(&mut self, cx: &mut Context<Self>) {
        let Some(mut events) = self.events.take() else {
            return;
        };
        let services = self.services.clone();
        let Some(handle) = self.window_handle else {
            return;
        };
        cx.spawn(async move |this, cx| {
            loop {
                let event = match events.recv().await {
                    Ok(event) => event,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::warn!(skipped, "UI event stream lagged");
                        continue;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                };
                let mut actions: Vec<UiAction> =
                    crate::state::action_for_event(&event).into_iter().collect();
                if let Some(services) = services.as_ref()
                    && matches!(
                        event,
                        AppEvent::TransferQueueChanged | AppEvent::TransferUpdated { .. }
                    )
                {
                    actions.push(UiAction::Queue(QueueAction::Refreshed {
                        transfers: services.transfers(),
                        status: QueueStatus::from(services.queue_status()),
                    }));
                }
                let updated = cx.update_window(handle, |_, window, cx| {
                    this.update(cx, |this, cx| {
                        for action in actions {
                            this.apply_ui_action(action, window, cx);
                        }
                    })
                    .is_ok()
                });
                if !matches!(updated, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    fn restore(&mut self, cx: &mut Context<Self>) {
        let Some(services) = self.services.clone() else {
            return;
        };
        self.state.apply(UiAction::RestoreStarted);
        cx.notify();
        self.spawn_actions(cx, async move {
            match services.restore_session().await {
                Ok(Some(account)) => {
                    let mut actions = vec![UiAction::RestoreFinished(Some(account))];
                    match services.load_drive().await {
                        Ok(drive) => actions.push(UiAction::DriveLoaded(drive)),
                        Err(error) => actions.push(UiAction::Failed(error.to_string())),
                    }
                    actions
                }
                Ok(None) => vec![UiAction::RestoreFinished(None)],
                Err(error) => vec![UiAction::RestoreFailed(error.to_string())],
            }
        });
    }

    pub(crate) fn sign_in(&mut self, cx: &mut Context<Self>) {
        let Some(services) = self.services.clone() else {
            return;
        };
        self.state.apply(UiAction::SignInStarted);
        cx.notify();
        self.spawn_actions(cx, async move {
            match services.sign_in().await {
                Ok(account) => {
                    let mut actions = vec![UiAction::SignInFinished(account)];
                    match services.load_drive().await {
                        Ok(drive) => actions.push(UiAction::DriveLoaded(drive)),
                        Err(error) => actions.push(UiAction::Failed(error.to_string())),
                    }
                    actions
                }
                Err(error) => vec![UiAction::Failed(error.to_string())],
            }
        });
    }

    pub(crate) fn sign_out(&mut self, cx: &mut Context<Self>) {
        let Some(services) = self.services.clone() else {
            return;
        };
        self.state.apply(UiAction::SignOutStarted);
        cx.notify();
        self.spawn_actions(cx, async move {
            if let Err(error) = services.sign_out().await {
                tracing::warn!(error = %error, "sign-out reported an error");
            }
            vec![UiAction::SignedOut]
        });
    }

    // -----------------------------------------------------------------------
    // Browser
    // -----------------------------------------------------------------------

    pub(crate) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.state.apply(UiAction::ToggleSidebar);
        cx.notify();
    }

    pub(crate) fn dismiss_message(&mut self, cx: &mut Context<Self>) {
        self.state.apply(UiAction::DismissMessage);
        cx.notify();
    }

    pub(crate) fn show_screen(&mut self, screen: Screen, cx: &mut Context<Self>) {
        self.state.apply(UiAction::ShowScreen(screen));
        if screen == Screen::Transfers {
            // Re-read the authoritative queue in case events were missed.
            self.refresh_queue(cx);
        }
        cx.notify();
    }

    fn load_first_page(&mut self, cx: &mut Context<Self>, refresh: bool) {
        let Some(services) = self.services.clone() else {
            return;
        };
        let Some(drive_id) = self.state.browser().drive_id().cloned() else {
            return;
        };
        let folder_id = self.state.browser().current_folder_id().cloned();
        // Restore/sign-in can trigger the root load twice (returned action plus
        // the DriveLoaded event); the second request must not be sent.
        if self
            .state
            .browser()
            .is_load_in_flight_for(&drive_id, folder_id.as_ref())
        {
            return;
        }
        let generation = self.state.browser().next_generation();
        self.state.apply(UiAction::Browser(if refresh {
            BrowserAction::RefreshStarted { generation }
        } else {
            BrowserAction::LoadStarted { generation }
        }));
        self.sync_table(cx);
        cx.notify();
        self.spawn_actions(cx, async move {
            let result = if refresh {
                services.refresh_folder(drive_id, folder_id).await
            } else {
                services
                    .list_folder(ListChildrenRequest {
                        drive_id,
                        folder_id,
                        page: None,
                    })
                    .await
            };
            match result {
                Ok(page) => {
                    let next_page = page.next_page_token().cloned();
                    vec![UiAction::Browser(BrowserAction::LoadSucceeded {
                        generation,
                        items: page.into_items(),
                        next_page,
                    })]
                }
                Err(error) => vec![UiAction::Browser(BrowserAction::LoadFailed {
                    generation,
                    message: error.to_string(),
                })],
            }
        });
    }

    pub(crate) fn load_folder(&mut self, cx: &mut Context<Self>) {
        self.load_first_page(cx, false);
    }

    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        self.load_first_page(cx, true);
    }

    pub(crate) fn retry_load(&mut self, cx: &mut Context<Self>) {
        if self.state.browser().drive_id().is_none() {
            self.reload_drive(cx);
        } else if self.state.browser().items().is_empty() {
            self.load_first_page(cx, false);
        } else {
            self.load_first_page(cx, true);
        }
    }

    fn reload_drive(&mut self, cx: &mut Context<Self>) {
        let Some(services) = self.services.clone() else {
            return;
        };
        self.spawn_actions(cx, async move {
            match services.load_drive().await {
                Ok(drive) => vec![UiAction::DriveLoaded(drive)],
                Err(error) => vec![UiAction::Failed(error.to_string())],
            }
        });
    }

    pub(crate) fn load_more(&mut self, cx: &mut Context<Self>) {
        let Some(services) = self.services.clone() else {
            return;
        };
        let Some(drive_id) = self.state.browser().drive_id().cloned() else {
            return;
        };
        let folder_id = self.state.browser().current_folder_id().cloned();
        let Some(page) = self.state.browser().next_page().cloned() else {
            return;
        };
        if self.state.browser().is_loading_more() {
            return;
        }
        let generation = self.state.browser().generation();
        self.state
            .apply(UiAction::Browser(BrowserAction::MoreStarted { generation }));
        self.sync_table(cx);
        cx.notify();
        self.spawn_actions(cx, async move {
            match services
                .list_folder(ListChildrenRequest {
                    drive_id,
                    folder_id,
                    page: Some(page),
                })
                .await
            {
                Ok(page) => {
                    let next_page = page.next_page_token().cloned();
                    vec![UiAction::Browser(BrowserAction::MoreSucceeded {
                        generation,
                        items: page.into_items(),
                        next_page,
                    })]
                }
                Err(error) => vec![UiAction::Browser(BrowserAction::MoreFailed {
                    generation,
                    message: error.to_string(),
                })],
            }
        });
    }

    pub(crate) fn navigate_root(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state
            .apply(UiAction::Browser(BrowserAction::NavigateRoot));
        self.after_navigation(window, cx);
    }

    pub(crate) fn navigate_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.state.browser().can_go_up() {
            return;
        }
        self.state
            .apply(UiAction::Browser(BrowserAction::NavigateUp));
        self.after_navigation(window, cx);
    }

    pub(crate) fn navigate_into(
        &mut self,
        id: ItemId,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state
            .apply(UiAction::Browser(BrowserAction::NavigateInto { id, name }));
        self.after_navigation(window, cx);
    }

    pub(crate) fn navigate_to(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state
            .apply(UiAction::Browser(BrowserAction::NavigateTo(index)));
        self.after_navigation(window, cx);
    }

    fn after_navigation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(table) = self.table.clone() {
            table.update(cx, |table, cx| table.clear_selection(cx));
        }
        if let Some(search) = self.search_input.clone() {
            search.update(cx, |search, cx| search.set_value("", window, cx));
        }
        self.sync_table(cx);
        self.load_folder(cx);
    }

    fn search_changed(&mut self, value: String, cx: &mut Context<Self>) {
        self.state
            .apply(UiAction::Browser(BrowserAction::SearchChanged(value)));
        self.sync_table(cx);
        cx.notify();
    }

    fn on_table_event(&mut self, event: &TableEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            TableEvent::SelectRow(row) => {
                let id = self
                    .state
                    .browser()
                    .visible_items()
                    .get(*row)
                    .map(|item| item.id().clone());
                self.state
                    .apply(UiAction::Browser(BrowserAction::Select(id)));
                cx.notify();
            }
            TableEvent::DoubleClickedRow(row) => {
                let item = self
                    .state
                    .browser()
                    .visible_items()
                    .get(*row)
                    .map(|item| (*item).clone());
                if let Some(item) = item {
                    self.activate_item(item, window, cx);
                }
            }
            TableEvent::ClearSelection => {
                self.state
                    .apply(UiAction::Browser(BrowserAction::Select(None)));
                cx.notify();
            }
            _ => {}
        }
    }

    fn activate_item(&mut self, item: DriveItem, window: &mut Window, cx: &mut Context<Self>) {
        if item.is_folder() {
            self.navigate_into(item.id().clone(), item.name().to_string(), window, cx);
        } else {
            self.prompt_download(item, window, cx);
        }
    }

    // -----------------------------------------------------------------------
    // Download / upload / new folder
    // -----------------------------------------------------------------------

    pub(crate) fn download_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.state.browser().selected_item().cloned() else {
            return;
        };
        if item.is_folder() {
            return;
        }
        self.prompt_download(item, window, cx);
    }

    fn prompt_download(&mut self, item: DriveItem, window: &mut Window, cx: &mut Context<Self>) {
        if self.services.is_none() {
            return;
        }
        let directory = self.environment.download_dir.clone();
        let suggested = item.name().to_string();
        let receiver = cx.prompt_for_new_path(&directory, Some(&suggested));
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(result) = receiver.await {
                let result = result.map_err(|error| error.to_string());
                this.update_in(cx, |this, window, cx| {
                    this.finish_download_prompt(item, result, window, cx);
                })
                .ok();
            }
        })
        .detach();
    }

    fn finish_download_prompt(
        &mut self,
        item: DriveItem,
        result: Result<Option<PathBuf>, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(Some(path)) => self.enqueue_download(item, path, window, cx),
            Ok(None) => {}
            Err(error) => {
                self.report_failure(format!("The save dialog failed: {error}"), window, cx)
            }
        }
    }

    fn enqueue_download(
        &mut self,
        item: DriveItem,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(services) = self.services.clone() else {
            return;
        };
        let Some(drive_id) = self.state.browser().drive_id().cloned() else {
            return;
        };
        let destination = match LocalPath::new(path) {
            Ok(path) => path,
            Err(error) => {
                self.report_failure(error.to_string(), window, cx);
                return;
            }
        };
        let name = match ItemName::new(item.name()) {
            Ok(name) => name,
            Err(error) => {
                self.report_failure(error.to_string(), window, cx);
                return;
            }
        };
        let transfer_id = services.next_transfer_id("download");
        // Two transfers would stream into the same `.partial` file. The backend
        // also makes that path unique per transfer id, but the UI still refuses
        // an identical destination while one is queued or running.
        if !self
            .pending_downloads
            .reserve(&destination, transfer_id.clone())
        {
            window.push_notification(
                Notification::warning(
                    "A download to this file is already queued or running. Wait for it to finish or choose another destination.",
                )
                .title("Already downloading"),
                cx,
            );
            return;
        }
        let request = DownloadRequest {
            drive_id,
            item_id: item.id().clone(),
            name,
            size: item.size(),
            destination,
            transfer_id,
            cancel: CancelToken::new(),
        };
        services.enqueue_download(request);
        self.refresh_queue(cx);
        window.push_notification(
            Notification::success(format!("Downloading {}.", item.name())).title("Download queued"),
            cx,
        );
    }

    pub(crate) fn prompt_upload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.services.is_none() {
            return;
        }
        let Some(parent_id) = self.state.browser().upload_parent_id().cloned() else {
            return;
        };
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Upload to OneDrive".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(result) = receiver.await {
                this.update_in(cx, |this, window, cx| match result {
                    Ok(Some(paths)) if !paths.is_empty() => {
                        this.enqueue_uploads(paths, parent_id, window, cx)
                    }
                    Ok(_) => {}
                    Err(error) => {
                        this.report_failure(format!("The file picker failed: {error}"), window, cx)
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    fn enqueue_uploads(
        &mut self,
        paths: Vec<PathBuf>,
        parent_id: ItemId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(services) = self.services.clone() else {
            return;
        };
        let Some(drive_id) = self.state.browser().drive_id().cloned() else {
            return;
        };
        let plan = plan_uploads(paths);
        let queued = plan.uploads.len();
        for upload in plan.uploads {
            services.enqueue_upload(UploadRequest {
                drive_id: drive_id.clone(),
                parent_id: parent_id.clone(),
                name: upload.name,
                source: upload.source,
                transfer_id: services.next_transfer_id("upload"),
                cancel: CancelToken::new(),
            });
        }
        for name in &plan.invalid {
            tracing::warn!(name = %name, "skipped an upload with an invalid name");
        }
        match (queued, plan.invalid.len()) {
            (0, 0) => {}
            (0, count) => window.push_notification(
                Notification::warning(format!(
                    "{count} file(s) were skipped: the name is not valid in OneDrive."
                ))
                .title("Nothing uploaded"),
                cx,
            ),
            (queued, 0) => window.push_notification(
                Notification::success(format!("{queued} upload(s) queued.")).title("Upload"),
                cx,
            ),
            (queued, count) => window.push_notification(
                Notification::warning(format!(
                    "{queued} upload(s) queued, {count} skipped (invalid name)."
                ))
                .title("Upload"),
                cx,
            ),
        }
        self.refresh_queue(cx);
    }

    pub(crate) fn open_new_folder_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.state.is_signed_in() || self.state.browser().upload_parent_id().is_none() {
            return;
        }
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Folder name")
                .clean_on_escape()
                .submit_on_enter(true)
        });
        self.folder_input = Some(input.clone());
        let entity = cx.entity();
        let initial_focus = std::cell::Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            let app = entity.clone();
            let input = input.clone();
            let input_for_ok = input.clone();
            if initial_focus.replace(false) {
                let handle = input.read(cx).focus_handle(cx);
                handle.focus(window, cx);
            }
            dialog
                .title("New folder")
                .child(Label::new("Create a folder in the current folder."))
                .child(Input::new(&input))
                .footer(
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .justify_end()
                        .child(
                            Button::new("new-folder-cancel")
                                .ghost()
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("new-folder-create")
                                .primary()
                                .label("Create")
                                .on_click(move |_, window, cx| {
                                    let value = input_for_ok.read(cx).value().to_string();
                                    window.close_dialog(cx);
                                    app.update(cx, |app, cx| {
                                        app.create_folder(value, window, cx);
                                    });
                                }),
                        ),
                )
        });
    }

    fn create_folder(&mut self, raw_name: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(services) = self.services.clone() else {
            return;
        };
        let Some(drive_id) = self.state.browser().drive_id().cloned() else {
            return;
        };
        let Some(parent_id) = self.state.browser().upload_parent_id().cloned() else {
            return;
        };
        let name = match upload_item_name(&raw_name) {
            Ok(name) => name,
            Err(error) => {
                self.report_failure(format!("Invalid folder name: {error}"), window, cx);
                return;
            }
        };
        self.folder_input = None;
        if let Some(search) = self.search_input.clone() {
            search.update(cx, |search, cx| search.set_value("", window, cx));
        }
        let generation = self.state.browser().next_generation();
        self.state
            .apply(UiAction::Browser(BrowserAction::RefreshStarted {
                generation,
            }));
        self.sync_table(cx);
        self.spawn_actions(cx, async move {
            if let Err(error) = services
                .create_folder(drive_id.clone(), parent_id.clone(), name.clone())
                .await
            {
                return vec![UiAction::Browser(BrowserAction::LoadFailed {
                    generation,
                    message: format!("Could not create {}: {error}", name.as_str()),
                })];
            }
            match services.refresh_folder(drive_id, Some(parent_id)).await {
                Ok(page) => {
                    let next_page = page.next_page_token().cloned();
                    vec![UiAction::Browser(BrowserAction::LoadSucceeded {
                        generation,
                        items: page.into_items(),
                        next_page,
                    })]
                }
                Err(error) => vec![UiAction::Browser(BrowserAction::LoadFailed {
                    generation,
                    message: error.to_string(),
                })],
            }
        });
    }

    // -----------------------------------------------------------------------
    // Transfers
    // -----------------------------------------------------------------------

    pub(crate) fn refresh_queue(&mut self, cx: &mut Context<Self>) {
        let Some(services) = self.services.clone() else {
            return;
        };
        self.state.apply(UiAction::Queue(QueueAction::Refreshed {
            transfers: services.transfers(),
            status: QueueStatus::from(services.queue_status()),
        }));
        cx.notify();
    }

    pub(crate) fn cancel_transfer(&mut self, id: TransferId, cx: &mut Context<Self>) {
        let Some(services) = self.services.clone() else {
            return;
        };
        if !services.cancel_transfer(&id) {
            self.state.apply(UiAction::Queue(QueueAction::Failed(
                "That transfer can no longer be cancelled.".to_string(),
            )));
        }
        self.refresh_queue(cx);
    }

    pub(crate) fn retry_transfer(&mut self, id: TransferId, cx: &mut Context<Self>) {
        let Some(services) = self.services.clone() else {
            return;
        };
        if !services.retry_transfer(&id) {
            self.state.apply(UiAction::Queue(QueueAction::Failed(
                "That transfer cannot be retried.".to_string(),
            )));
        }
        self.refresh_queue(cx);
    }

    pub(crate) fn clear_finished(&mut self, cx: &mut Context<Self>) {
        let Some(services) = self.services.clone() else {
            return;
        };
        services.clear_finished();
        self.state
            .apply(UiAction::Queue(QueueAction::FinishedCleared));
        self.refresh_queue(cx);
    }

    pub(crate) fn toggle_pause(&mut self, cx: &mut Context<Self>) {
        let Some(services) = self.services.clone() else {
            return;
        };
        // Drive the button from the manual pause only. `is_paused()` also covers
        // a rate-limit pause, which this control must not pretend to clear.
        if !self.state.queue().can_toggle_pause() {
            return;
        }
        let paused = self.state.queue().next_manual_pause();
        services.set_paused(paused);
        self.state
            .apply(UiAction::Queue(QueueAction::PauseChanged(paused)));
        self.refresh_queue(cx);
    }

    pub(crate) fn dismiss_queue_error(&mut self, cx: &mut Context<Self>) {
        self.state
            .apply(UiAction::Queue(QueueAction::DismissedError));
        cx.notify();
    }

    // -----------------------------------------------------------------------
    // Settings
    // -----------------------------------------------------------------------

    fn load_settings(&mut self, cx: &mut Context<Self>) {
        let Some(store) = self.settings_store.clone() else {
            return;
        };
        let Some(spawner) = self.spawner.clone() else {
            return;
        };
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel::<UiAction>();
        spawner.spawn(Box::pin(async move {
            let action = match store.load() {
                Ok(settings) => UiAction::Settings(SettingsAction::Loaded {
                    theme: ThemeChoice::parse(settings.theme.as_deref().unwrap_or("system"))
                        .unwrap_or_default(),
                }),
                Err(error) => UiAction::Settings(SettingsAction::LoadFailed(error.to_string())),
            };
            let _ = sender.send(action);
        }));
        let Some(handle) = self.window_handle else {
            return;
        };
        cx.spawn(async move |this, cx| {
            while let Some(action) = receiver.recv().await {
                let updated = cx.update_window(handle, |_, window, cx| {
                    this.update(cx, |this, cx| this.apply_ui_action(action, window, cx))
                        .is_ok()
                });
                if !matches!(updated, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    pub(crate) fn set_theme(
        &mut self,
        theme: ThemeChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state
            .apply(UiAction::Settings(SettingsAction::ThemeChanged(theme)));
        crate::theme::apply(theme, Some(window), cx);
        cx.notify();
    }

    pub(crate) fn save_settings(&mut self, cx: &mut Context<Self>) {
        let Some(store) = self.settings_store.clone() else {
            return;
        };
        let Some(spawner) = self.spawner.clone() else {
            return;
        };
        self.state
            .apply(UiAction::Settings(SettingsAction::SaveRequested));
        let theme = self.state.settings().theme();
        let Some(handle) = self.window_handle else {
            return;
        };
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel::<UiAction>();
        spawner.spawn(Box::pin(async move {
            let settings = AppSettings {
                theme: Some(theme.as_str().to_string()),
            };
            let action = match store.save(&settings) {
                Ok(()) => UiAction::Settings(SettingsAction::SaveSucceeded { theme }),
                Err(error) => UiAction::Settings(SettingsAction::SaveFailed(error.to_string())),
            };
            let _ = sender.send(action);
        }));
        cx.spawn(async move |this, cx| {
            while let Some(action) = receiver.recv().await {
                let updated = cx.update_window(handle, |_, window, cx| {
                    this.update(cx, |this, cx| this.apply_ui_action(action, window, cx))
                        .is_ok()
                });
                if !matches!(updated, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    // -----------------------------------------------------------------------
    // Updates
    // -----------------------------------------------------------------------

    /// Checks the release manifest. Automatic checks are delayed so startup
    /// traffic does not compete with session restore; automatic failures stay
    /// silent and retry on the next launch.
    pub(crate) fn start_update_check(&mut self, manual: bool, cx: &mut Context<Self>) {
        let Some(updater) = self.environment.updater.clone() else {
            if manual {
                self.state.apply(UiAction::Update(UpdateAction::CheckFailed(
                    "Updates are only available in packaged builds.".to_string(),
                )));
                cx.notify();
            }
            return;
        };
        if !self.state.update().can_check() {
            return;
        }
        // Never let a development build replace itself unless explicitly asked.
        if cfg!(debug_assertions) && !env_flag("RUNDRIVE_UPDATE_DEV") {
            if manual {
                self.state.apply(UiAction::Update(UpdateAction::CheckFailed(
                    "Update checks are disabled in development builds.".to_string(),
                )));
                cx.notify();
            }
            return;
        }

        self.state
            .apply(UiAction::Update(UpdateAction::CheckStarted { manual }));
        cx.notify();

        self.spawn_actions(cx, async move {
            if !manual {
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
            match updater.check().await {
                Ok(Some(info)) => vec![UiAction::Update(UpdateAction::Available(info))],
                Ok(None) => vec![UiAction::Update(UpdateAction::UpToDate)],
                Err(error) => vec![UiAction::Update(UpdateAction::CheckFailed(
                    error.to_string(),
                ))],
            }
        });
    }

    /// Downloads and installs the known release, streaming progress into the UI.
    /// A successful install restarts the app after a short delay.
    pub(crate) fn install_update(&mut self, cx: &mut Context<Self>) {
        let Some(updater) = self.environment.updater.clone() else {
            return;
        };
        if !self.state.update().can_install() {
            return;
        }
        // Replacing the binary restarts the process, so let queued/running
        // transfers finish instead of silently losing them.
        if self.state.queue().has_active_transfers() {
            self.state
                .apply(UiAction::Update(UpdateAction::InstallFailed(
                    "Wait for active transfers to finish, or cancel them, before updating."
                        .to_string(),
                )));
            cx.notify();
            return;
        }
        let (Some(spawner), Some(handle)) = (self.spawner.clone(), self.window_handle) else {
            return;
        };

        self.state
            .apply(UiAction::Update(UpdateAction::InstallStarted));
        cx.notify();

        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel::<UiAction>();
        let progress_sender = sender.clone();
        let progress: UpdateProgress = Arc::new(move |downloaded, total| {
            let _ = progress_sender.send(UiAction::Update(UpdateAction::Progress {
                downloaded,
                total,
            }));
        });
        spawner.spawn(Box::pin(async move {
            let action = match updater.install(progress).await {
                Ok(InstallOutcome::Installed) => UpdateAction::Installed,
                Ok(InstallOutcome::UpToDate) => UpdateAction::UpToDate,
                Err(error) => UpdateAction::InstallFailed(error.to_string()),
            };
            let _ = sender.send(UiAction::Update(action));
        }));

        cx.spawn(async move |this, cx| {
            while let Some(action) = receiver.recv().await {
                let updated = cx.update_window(handle, |_, window, cx| {
                    this.update(cx, |this, cx| this.apply_ui_action(action, window, cx))
                        .is_ok()
                });
                if !matches!(updated, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    fn schedule_restart(&self, cx: &mut Context<Self>) {
        let Some(updater) = self.environment.updater.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(800))
                .await;
            // Execs the new binary on success; only a failure returns here.
            if let Err(error) = updater.restart() {
                let message = error.to_string();
                let _ = this.update(cx, |app, cx| {
                    app.state
                        .apply(UiAction::Update(UpdateAction::InstallFailed(message)));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    // -----------------------------------------------------------------------
    // Plumbing
    // -----------------------------------------------------------------------

    /// Keeps the destination reservations in step with the queue.
    fn reconcile_pending_downloads(&mut self, action: &UiAction) {
        match action {
            UiAction::Queue(QueueAction::Refreshed { transfers, .. }) => {
                self.pending_downloads.retain_live(transfers);
            }
            UiAction::TransferUpdated(transfer) => {
                if transfer.state().is_terminal() {
                    self.pending_downloads.release(transfer.id());
                }
            }
            UiAction::SignedOut => self.pending_downloads.clear(),
            _ => {}
        }
    }

    fn spawn_actions<F>(&mut self, cx: &mut Context<Self>, future: F)
    where
        F: Future<Output = Vec<UiAction>> + Send + 'static,
    {
        let Some(spawner) = self.spawner.clone() else {
            return;
        };
        let Some(handle) = self.window_handle else {
            return;
        };
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel::<UiAction>();
        spawner.spawn(Box::pin(async move {
            for action in future.await {
                if sender.send(action).is_err() {
                    break;
                }
            }
        }));
        cx.spawn(async move |this, cx| {
            while let Some(action) = receiver.recv().await {
                let updated = cx.update_window(handle, |_, window, cx| {
                    this.update(cx, |this, cx| this.apply_ui_action(action, window, cx))
                        .is_ok()
                });
                if !matches!(updated, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    fn apply_ui_action(&mut self, action: UiAction, window: &mut Window, cx: &mut Context<Self>) {
        let notification = action_notification(&action);

        let load_first_page = matches!(action, UiAction::DriveLoaded(_));
        let update_installed = matches!(&action, UiAction::Update(UpdateAction::Installed));

        if let UiAction::Settings(SettingsAction::Loaded { theme }) = &action {
            crate::theme::apply(*theme, Some(window), cx);
        }

        let browser_changed = matches!(
            action,
            UiAction::Browser(_) | UiAction::DriveLoaded(_) | UiAction::SignedOut
        );
        let finished_upload = match &action {
            UiAction::TransferUpdated(transfer) => {
                transfer.state() == rundrive_domain::TransferState::Done
                    && transfer.direction() == rundrive_domain::TransferDirection::Upload
            }
            _ => false,
        };

        self.reconcile_pending_downloads(&action);
        self.state.apply(action);

        if browser_changed && self.state.is_signed_in() {
            self.sync_table(cx);
        }
        if load_first_page && self.state.is_signed_in() {
            self.load_folder(cx);
        }
        if finished_upload && self.state.is_signed_in() && self.state.browser().drive_id().is_some()
        {
            self.refresh(cx);
        }
        if update_installed {
            self.schedule_restart(cx);
        }

        if let Some((title, message)) = notification {
            window.push_notification(Notification::error(message).title(title), cx);
        }
        cx.notify();
    }

    fn sync_table(&mut self, cx: &mut Context<Self>) {
        let Some(table) = self.table.clone() else {
            return;
        };
        let rows: Vec<DriveItem> = self
            .state
            .browser()
            .visible_items()
            .into_iter()
            .cloned()
            .collect();
        let loading = self.state.browser().is_loading();
        let hint = if self.state.browser().is_searching() {
            Some("No items match your search.".to_string())
        } else {
            None
        };
        table.update(cx, |table, cx| {
            let delegate = table.delegate_mut();
            delegate.set_items(rows);
            delegate.set_loading(loading);
            delegate.set_empty_hint(hint);
            table.refresh(cx);
        });
    }

    fn report_failure(&mut self, message: String, window: &mut Window, cx: &mut Context<Self>) {
        self.state.apply(UiAction::Failed(message.clone()));
        window.push_notification(
            Notification::error(message).title("Something went wrong"),
            cx,
        );
        cx.notify();
    }
}

/// User-facing notification for an action, if it reports a failure.
fn action_notification(action: &UiAction) -> Option<(&'static str, String)> {
    match action {
        UiAction::Failed(message) => Some(("Something went wrong", message.clone())),
        UiAction::Browser(BrowserAction::LoadFailed { message, .. }) => {
            Some(("Could not load this folder", message.clone()))
        }
        UiAction::Browser(BrowserAction::MoreFailed { message, .. }) => {
            Some(("Could not load more files", message.clone()))
        }
        UiAction::Queue(QueueAction::Failed(message)) => {
            Some(("Transfer action failed", message.clone()))
        }
        UiAction::Settings(SettingsAction::LoadFailed(message)) => {
            Some(("Could not load settings", message.clone()))
        }
        UiAction::Settings(SettingsAction::SaveFailed(message)) => {
            Some(("Could not save settings", message.clone()))
        }
        UiAction::Update(UpdateAction::InstallFailed(message)) => {
            Some(("Could not update RunDrive", message.clone()))
        }
        _ => None,
    }
}

fn env_flag(name: &str) -> bool {
    matches!(
        std::env::var(name).as_deref(),
        Ok("1") | Ok("true") | Ok("TRUE") | Ok("yes") | Ok("on")
    )
}

impl Render for RunDriveApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let background = cx.theme().background;
        let foreground = cx.theme().foreground;
        let signed_in = self.state.is_signed_in();

        let content = if signed_in {
            crate::views::shell::render(self, window, cx)
        } else {
            crate::views::onboarding::render(self, window, cx)
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(background)
            .text_color(foreground)
            .child(content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::SessionStatus;

    fn init(cx: &mut gpui_kit::App) {
        gpui_kit::init(cx);
        cx.set_app_identity("io.github.bookshiyi.rundrive.test", "RunDrive");
    }

    fn signed_in_state() -> UiState {
        let account = rundrive_domain::Account::new(
            rundrive_domain::AccountId::new("account-1").unwrap(),
            "Ada Lovelace".to_string(),
            rundrive_domain::AccountType::Personal,
            "consumers".to_string(),
        )
        .unwrap();
        let drive = rundrive_domain::Drive::new(
            rundrive_domain::DriveId::new("drive-1").unwrap(),
            "personal".to_string(),
            rundrive_domain::ItemId::new("root-1").unwrap(),
            Some(rundrive_domain::DriveQuota::new(100, 10, 90)),
        );
        let mut state = UiState::signed_in(account, drive);
        let generation = state.browser().generation();
        state.apply(UiAction::Browser(BrowserAction::LoadSucceeded {
            generation,
            items: vec![
                rundrive_domain::DriveItem::folder(
                    rundrive_domain::ItemId::new("f1").unwrap(),
                    None,
                    rundrive_domain::ItemName::new("Documents").unwrap(),
                    chrono::Utc::now(),
                ),
                rundrive_domain::DriveItem::file(
                    rundrive_domain::ItemId::new("i1").unwrap(),
                    None,
                    rundrive_domain::ItemName::new("report.pdf").unwrap(),
                    1024,
                    chrono::Utc::now(),
                ),
            ],
            next_page: None,
        }));
        state
    }

    #[gpui_kit::test]
    fn onboarding_window_renders_without_a_backend(cx: &mut gpui_kit::TestAppContext) {
        cx.update(init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            RunDriveApp::with_state(UiState::signed_out(), window, cx)
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });

        let state = view.read_with(cx, |view, _| view.state().clone());
        assert!(state.can_sign_in());
        assert_eq!(state.status(), &SessionStatus::SignedOut);
    }

    #[gpui_kit::test]
    fn the_settings_screen_renders_an_available_update(cx: &mut gpui_kit::TestAppContext) {
        cx.update(init);
        let mut state = signed_in_state();
        state.apply(UiAction::Update(UpdateAction::Available(
            rundrive_application::UpdateInfo::new(
                "9.9.9",
                Some("2026-12-14T00:00:00Z".to_string()),
                Some("https://github.com/bookshiyi/rundrive/releases/tag/v9.9.9".to_string()),
            ),
        )));
        state.apply(UiAction::ShowScreen(Screen::Settings));

        let (view, cx) =
            cx.add_window_view(|window, cx| RunDriveApp::with_state(state, window, cx));
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });

        let update = view.read_with(cx, |view, _| view.state().update().clone());
        assert_eq!(update.status(), &crate::state::UpdateStatus::Available);
        assert!(update.can_install());
    }

    #[gpui_kit::test]
    fn the_shell_renders_expanded_and_collapsed(cx: &mut gpui_kit::TestAppContext) {
        cx.update(init);
        let (view, cx) =
            cx.add_window_view(|window, cx| RunDriveApp::with_state(signed_in_state(), window, cx));

        cx.update(|window, cx| {
            use gpui_kit::test::TestWindowExt as _;
            window.draw(cx).clear(cx);
            assert!(
                window.try_find("sidebar-account").is_some(),
                "the expanded footer keeps the account control"
            );
            assert!(
                window.try_find("quit").is_none(),
                "quit lives in the tray and onboarding, not the sidebar"
            );
            assert!(!view.read(cx).state().sidebar_collapsed());
            let rows = window.find_all("sidebar-item");
            assert_eq!(rows.len(), 2, "two navigation rows");
            assert!(
                rows.iter()
                    .all(|row| row.bounds().size.width > gpui_kit::px(100.)),
                "expanded rows are wide enough to show labels: {:?}",
                rows.iter().map(|row| row.bounds()).collect::<Vec<_>>()
            );
        });

        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.state_mut().apply(UiAction::ToggleSidebar);
                cx.notify();
            });
            window.draw(cx).clear(cx);
        });

        cx.update(|window, cx| {
            use gpui_kit::test::TestWindowExt as _;
            let state = view.read(cx).state();
            assert!(state.sidebar_collapsed());
            assert_eq!(state.screen(), Screen::Files);
            assert!(
                window.try_find("sidebar-account").is_some(),
                "the icon-only footer must keep the account control when collapsed"
            );
            let rows = window.find_all("sidebar-item");
            assert_eq!(rows.len(), 2, "navigation stays mounted when collapsed");
            assert!(
                rows.iter().all(|row| {
                    let width = row.bounds().size.width;
                    width > gpui_kit::px(0.) && width <= gpui_kit::px(48.)
                }),
                "collapsed rows must fit the icon-only 48px sidebar: {:?}",
                rows.iter().map(|row| row.bounds()).collect::<Vec<_>>()
            );
        });

        // Expanding again must render without panic and keep the table rows.
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.state_mut().apply(UiAction::ToggleSidebar);
                cx.notify();
            });
            window.draw(cx).clear(cx);
            assert!(!view.read(cx).state().sidebar_collapsed());
        });
        assert_eq!(view.read_with(cx, |view, cx| view.table_row_count(cx)), 2);
    }

    /// Completes a frame, invalidating cached facts so text is recorded afresh.
    fn draw_frame(window: &mut gpui_kit::Window, cx: &mut gpui_kit::App) {
        use gpui_kit::test::TestWindowExt as _;
        window.render_frame(cx);
    }

    /// Every distinct piece of text painted so far, one per line.
    ///
    /// The recorder keeps earlier frames of the same window, so this is only used
    /// to assert presence or absence of text, never its exact count.
    fn rendered_text(window: &gpui_kit::Window) -> String {
        let mut seen: Vec<String> = Vec::new();
        for text in gpui_kit::base::test_support::texts(window) {
            if text.visible() && !seen.iter().any(|existing| existing == text.text()) {
                seen.push(text.text().to_string());
            }
        }
        seen.join("\n")
    }

    fn assert_no_client_id_text(text: &str, where_: &str) {
        let lowered = text.to_lowercase();
        for needle in [
            "client id",
            "client_id",
            "rundrive_client_id",
            "~/.config/rundrive",
        ] {
            assert!(
                !lowered.contains(needle),
                "{where_} must not mention {needle:?}; rendered:\n{text}"
            );
        }
    }

    #[gpui_kit::test]
    fn onboarding_never_mentions_the_client_id(cx: &mut gpui_kit::TestAppContext) {
        cx.update(init);
        let (_view, cx) = cx.add_window_view(|window, cx| {
            RunDriveApp::with_state(UiState::signed_out(), window, cx)
        });
        cx.update(|window, cx| {
            use gpui_kit::test::TestWindowExt as _;
            window.draw(cx).clear(cx);
            assert!(
                window.try_find("client-id-guide").is_none(),
                "the onboarding guide button is removed"
            );
            assert_no_client_id_text(&rendered_text(window), "onboarding");
        });
    }

    #[gpui_kit::test]
    fn onboarding_explains_a_missing_sign_in_configuration_generically(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(init);
        let mut state = UiState::signed_out();
        state.apply(UiAction::Failed(
            "Microsoft sign-in is not configured on this computer. See the RunDrive documentation."
                .to_string(),
        ));
        let (_view, cx) =
            cx.add_window_view(|window, cx| RunDriveApp::with_state(state, window, cx));
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let text = rendered_text(window);
            assert!(
                text.contains("Microsoft sign-in is not configured on this computer"),
                "the setup failure is explained; rendered:\n{text}"
            );
            assert_no_client_id_text(&text, "onboarding");
        });
    }

    #[gpui_kit::test]
    fn settings_screen_never_mentions_the_client_id_and_keeps_sign_out(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(init);
        let (view, cx) =
            cx.add_window_view(|window, cx| RunDriveApp::with_state(signed_in_state(), window, cx));
        cx.update(|window, cx| {
            use gpui_kit::test::TestWindowExt as _;
            view.update(cx, |view, cx| {
                view.state_mut()
                    .apply(UiAction::ShowScreen(Screen::Settings));
                cx.notify();
            });
            window.draw(cx).clear(cx);

            assert_no_client_id_text(&rendered_text(window), "settings");
            assert!(
                window.try_find("settings-sign-out").is_some(),
                "settings keeps the sign-out button"
            );
            assert!(
                window.try_find("theme-dark").is_some(),
                "settings keeps the theme controls"
            );
        });
    }

    #[gpui_kit::test]
    fn settings_shows_a_theme_save_error(cx: &mut gpui_kit::TestAppContext) {
        cx.update(init);
        let mut state = signed_in_state();
        state.apply(UiAction::ShowScreen(Screen::Settings));
        state.apply(UiAction::Settings(SettingsAction::SaveFailed(
            "disk full".to_string(),
        )));
        let (_view, cx) =
            cx.add_window_view(|window, cx| RunDriveApp::with_state(state, window, cx));
        cx.update(|window, cx| {
            draw_frame(window, cx);
            let text = rendered_text(window);
            assert!(
                text.contains("disk full"),
                "the save error stays visible under the theme card; rendered:\n{text}"
            );
        });
    }

    #[gpui_kit::test]
    fn settings_shows_a_theme_save_note(cx: &mut gpui_kit::TestAppContext) {
        cx.update(init);
        let mut state = signed_in_state();
        state.apply(UiAction::ShowScreen(Screen::Settings));
        state.apply(UiAction::Settings(SettingsAction::SaveSucceeded {
            theme: ThemeChoice::System,
        }));
        let (_view, cx) =
            cx.add_window_view(|window, cx| RunDriveApp::with_state(state, window, cx));
        cx.update(|window, cx| {
            draw_frame(window, cx);
            let text = rendered_text(window);
            assert!(
                text.contains("Settings saved."),
                "the save note stays visible under the theme card; rendered:\n{text}"
            );
        });
    }

    #[test]
    fn an_invalid_upload_name_is_reported_as_skipped_not_enqueued() {
        let plan = plan_uploads(vec![
            PathBuf::from("/tmp/report.pdf"),
            PathBuf::from("/tmp/a:b.txt"),
            PathBuf::from("/tmp/CON.txt"),
            PathBuf::from("/tmp/trailing."),
        ]);

        assert_eq!(
            plan.uploads.len(),
            1,
            "only the valid file may be enqueued: {plan:?}"
        );
        assert_eq!(plan.uploads[0].name.as_str(), "report.pdf");
        assert_eq!(
            plan.invalid,
            vec![
                "a:b.txt".to_string(),
                "CON.txt".to_string(),
                "trailing.".to_string()
            ],
            "OneDrive-invalid names go into the skipped bucket"
        );
    }

    #[test]
    fn folder_names_use_the_stricter_upload_rules() {
        assert_eq!(upload_item_name("Documents").unwrap().as_str(), "Documents");
        assert!(upload_item_name("a:b").is_err());
        assert!(upload_item_name("folder.").is_err());
        assert!(upload_item_name("CON").is_err());
    }

    #[test]
    fn a_settings_load_failure_is_not_reported_as_a_save_failure() {
        let load = UiAction::Settings(SettingsAction::LoadFailed("unreadable".to_string()));
        assert_eq!(
            action_notification(&load),
            Some(("Could not load settings", "unreadable".to_string()))
        );

        let save = UiAction::Settings(SettingsAction::SaveFailed("disk full".to_string()));
        assert_eq!(
            action_notification(&save),
            Some(("Could not save settings", "disk full".to_string()))
        );
    }

    #[gpui_kit::test]
    fn the_session_message_banner_is_visible_and_dismissible(cx: &mut gpui_kit::TestAppContext) {
        cx.update(init);
        let mut state = signed_in_state();
        state.apply(UiAction::Failed("OneDrive is unreachable".to_string()));
        let (view, cx) =
            cx.add_window_view(|window, cx| RunDriveApp::with_state(state, window, cx));

        cx.update(|window, cx| {
            use gpui_kit::test::TestWindowExt as _;
            draw_frame(window, cx);
            assert!(
                window.try_find("dismiss-message").is_some(),
                "the signed-in message is painted as a banner"
            );
            assert!(rendered_text(window).contains("OneDrive is unreachable"));

            window.click("dismiss-message", cx);
            draw_frame(window, cx);

            assert!(view.read(cx).state().message().is_none());
            assert!(
                window.try_find("dismiss-message").is_none(),
                "dismissing the banner removes it"
            );
        });
    }

    #[gpui_kit::test]
    fn the_queue_error_is_dismissible_from_the_status_bar(cx: &mut gpui_kit::TestAppContext) {
        cx.update(init);
        let mut state = signed_in_state();
        state.apply(UiAction::Queue(QueueAction::Failed(
            "cancel failed".to_string(),
        )));
        let (view, cx) =
            cx.add_window_view(|window, cx| RunDriveApp::with_state(state, window, cx));

        cx.update(|window, cx| {
            use gpui_kit::test::TestWindowExt as _;
            draw_frame(window, cx);
            assert!(window.try_find("dismiss-queue-error").is_some());
            window.click("dismiss-queue-error", cx);
            draw_frame(window, cx);
            assert!(view.read(cx).state().queue().last_error().is_none());
        });
    }

    #[gpui_kit::test]
    fn the_transfer_pause_control_disables_itself_while_rate_limited(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(init);
        let mut state = signed_in_state();
        state.apply(UiAction::ShowScreen(Screen::Transfers));
        state.apply(UiAction::Queue(QueueAction::Refreshed {
            transfers: vec![],
            status: QueueStatus {
                paused: true,
                manually_paused: false,
                rate_limited_until: Some(chrono::Utc::now() + chrono::Duration::seconds(60)),
                running: 0,
                max_concurrent: 3,
            },
        }));
        let (view, cx) =
            cx.add_window_view(|window, cx| RunDriveApp::with_state(state, window, cx));

        cx.update(|window, cx| {
            use gpui_kit::test::TestWindowExt as _;
            draw_frame(window, cx);
            let control = window.find("queue-toggle");
            assert_eq!(
                control.disabled(),
                Some(true),
                "resume cannot clear a rate-limit pause"
            );
            assert!(
                control
                    .label()
                    .is_some_and(|label| label.contains("Rate limited")),
                "the label explains why it is disabled: {:?}",
                control.label()
            );
        });

        // A manual pause is still a normal toggle.
        cx.update(|window, cx| {
            use gpui_kit::test::TestWindowExt as _;
            view.update(cx, |view, cx| {
                view.state_mut()
                    .apply(UiAction::Queue(QueueAction::Refreshed {
                        transfers: vec![],
                        status: QueueStatus {
                            paused: true,
                            manually_paused: true,
                            rate_limited_until: None,
                            running: 0,
                            max_concurrent: 3,
                        },
                    }));
                cx.notify();
            });
            draw_frame(window, cx);
            let control = window.find("queue-toggle");
            assert_ne!(control.disabled(), Some(true));
            assert!(
                control
                    .label()
                    .is_some_and(|label| label.contains("Resume")),
                "a manual pause offers Resume: {:?}",
                control.label()
            );
        });
    }

    #[gpui_kit::test]
    fn the_sidebar_menu_has_only_files_and_transfers(cx: &mut gpui_kit::TestAppContext) {
        cx.update(init);
        let (_view, cx) =
            cx.add_window_view(|window, cx| RunDriveApp::with_state(signed_in_state(), window, cx));
        cx.update(|window, cx| {
            use gpui_kit::test::TestWindowExt as _;
            draw_frame(window, cx);

            let paths = gpui_kit::base::test_support::registered_paths(window);
            assert!(paths.contains("nav-files"), "{paths}");
            assert!(paths.contains("nav-transfers"), "{paths}");
            assert!(
                !paths.contains("nav-settings"),
                "Settings is reached from the account control, not the menu: {paths}"
            );
            assert!(!paths.contains("nav-sign-out"), "{paths}");

            assert_eq!(
                window.find_all("sidebar-item").len(),
                2,
                "My files and Transfers only"
            );
            assert!(
                window.try_find("quit").is_none(),
                "the sidebar no longer owns a quit control"
            );

            let text = rendered_text(window);
            assert!(
                !text.lines().any(|line| line.trim() == "Quit"),
                "no Quit label is painted in the sidebar; rendered:\n{text}"
            );
            assert!(
                !text.lines().any(|line| line.trim() == "Settings"),
                "the settings entry is not painted in the sidebar; rendered:\n{text}"
            );
        });
    }

    #[gpui_kit::test]
    fn the_account_control_opens_settings_expanded_and_collapsed(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(init);
        let (view, cx) =
            cx.add_window_view(|window, cx| RunDriveApp::with_state(signed_in_state(), window, cx));

        cx.update(|window, cx| {
            use gpui_kit::test::TestWindowExt as _;
            draw_frame(window, cx);
            let control = window.find("sidebar-account");
            assert!(
                control
                    .label()
                    .is_some_and(|label| label.contains("Settings")),
                "the expanded account control needs an accessible name: {:?}",
                control.label()
            );
            window.click("sidebar-account", cx);
            assert_eq!(view.read(cx).state().screen(), Screen::Settings);
        });

        cx.update(|window, cx| {
            use gpui_kit::test::TestWindowExt as _;
            view.update(cx, |view, cx| {
                view.state_mut().apply(UiAction::ShowScreen(Screen::Files));
                view.state_mut().apply(UiAction::ToggleSidebar);
                cx.notify();
            });
            draw_frame(window, cx);

            let control = window.find("sidebar-account");
            assert!(
                control
                    .label()
                    .is_some_and(|label| label.contains("Settings")),
                "the collapsed avatar needs an accessible name: {:?}",
                control.label()
            );
            assert!(
                control.bounds().size.width <= gpui_kit::px(48.),
                "the collapsed avatar must fit the icon rail: {:?}",
                control.bounds()
            );
            window.click("sidebar-account", cx);
            assert_eq!(view.read(cx).state().screen(), Screen::Settings);
            assert!(view.read(cx).state().sidebar_collapsed());
        });
    }

    #[gpui_kit::test]
    fn transfers_and_settings_screens_render(cx: &mut gpui_kit::TestAppContext) {
        cx.update(init);
        let (view, cx) =
            cx.add_window_view(|window, cx| RunDriveApp::with_state(signed_in_state(), window, cx));
        let transfer = rundrive_domain::Transfer::new(
            rundrive_domain::TransferId::new("t1").unwrap(),
            rundrive_domain::TransferDirection::Download,
            None,
            rundrive_domain::ItemName::new("report.pdf").unwrap(),
            100,
        );
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.state_mut().apply(UiAction::TransferUpdated(transfer));
                view.state_mut()
                    .apply(UiAction::ShowScreen(Screen::Transfers));
                cx.notify();
            });
            window.draw(cx).clear(cx);

            view.update(cx, |view, cx| {
                view.state_mut()
                    .apply(UiAction::ShowScreen(Screen::Settings));
                cx.notify();
            });
            window.draw(cx).clear(cx);
        });

        assert_eq!(
            view.read_with(cx, |view, _| view.state().screen()),
            Screen::Settings
        );
    }

    #[gpui_kit::test]
    fn signed_in_shell_renders_the_file_table(cx: &mut gpui_kit::TestAppContext) {
        cx.update(init);
        let (view, cx) =
            cx.add_window_view(|window, cx| RunDriveApp::with_state(signed_in_state(), window, cx));
        cx.update(|window, cx| {
            use gpui_kit::test::TestWindowExt as _;
            window.draw(cx).clear(cx);
            for row in 0..2u64 {
                let row = window.find(gpui_kit::ElementId::NamedInteger("row".into(), row));
                assert!(
                    row.visible() && row.bounds().size.height > gpui_kit::px(0.0),
                    "table rows must be laid out with a real height: {:?}",
                    row.bounds()
                );
            }
        });

        cx.update(|_, cx| {
            assert_eq!(
                view.read(cx).table_row_count(cx),
                2,
                "the table must show the loaded folder"
            );
            let state = view.read(cx).state();
            assert_eq!(state.browser().items().len(), 2);
            assert!(state.is_signed_in());
        });
    }
}
