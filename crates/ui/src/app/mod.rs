//! Root CPUI application: composes the views, owns the services handle, and
//! bridges application events into the pure [`UiState`] reducer.
//!
//! The view never talks to Graph, the keyring, or the filesystem directly: every
//! backend call goes through `AppServices` on the injected `TaskSpawner`, and the
//! results come back as [`UiAction`] values over a channel that wakes the CPUI
//! event loop.

use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use cpui::{App, AppControl, FileDialog, Response, Ui, Window};
use cpui_desktop::{Tray, TrayEvent, TrayItem, TrayMenu};
use rundrive_application::{
    AppEvent, AppServices, AppSettings, CancelToken, DownloadRequest, InstallOutcome,
    ListChildrenRequest, TaskSpawner, UpdateChannel, UpdateProgress, UploadRequest,
};
use rundrive_domain::{DriveItem, ItemId, ItemName, LocalPath, TransferId};

use crate::state::{
    BrowserAction, QueueAction, Screen, SessionStatus, SettingsAction, ThemeChoice, UiAction,
    UiState, UpdateAction,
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
#[derive(Clone, Debug)]
pub struct UiEnvironment {
    /// Directory the save dialog starts in.
    pub download_dir: PathBuf,
    /// Package version shown on the About panel.
    pub version: String,
    /// Theme parsed by the composition root before the window opens.
    pub theme: ThemeChoice,
    /// Channel this binary was built for (Nightly versions carry `-nightly.`).
    pub build_channel: UpdateChannel,
    /// Persisted update channel; `None` follows the build's channel.
    pub update_channel: Option<UpdateChannel>,
    /// False in development builds unless the composition root opts in; a
    /// debug binary must not replace itself by accident.
    pub updates_enabled: bool,
}

impl Default for UiEnvironment {
    fn default() -> Self {
        Self {
            download_dir: std::env::temp_dir(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            theme: ThemeChoice::System,
            build_channel: UpdateChannel::Stable,
            update_channel: None,
            updates_enabled: false,
        }
    }
}

/// Everything the window needs from the backend. Present exactly when the app
/// runs with a real composition root; headless tests have no backend at all.
struct Backend {
    services: Arc<AppServices>,
    spawner: Arc<dyn TaskSpawner>,
    events: Option<tokio::sync::broadcast::Receiver<AppEvent>>,
}

/// What the user picked in the tray menu or by clicking the tray icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    Show,
    Quit,
}

/// Menu id for the tray entry that shows or reopens the main window.
pub(crate) const TRAY_SHOW_ID: &str = "show";
/// Menu id for the tray entry that exits RunDrive.
pub(crate) const TRAY_QUIT_ID: &str = "quit";

/// Maps a CPUI desktop tray event to the pure RunDrive tray action.
pub(crate) fn tray_action_for_event(event: &TrayEvent) -> Option<TrayAction> {
    match event {
        TrayEvent::Clicked => Some(TrayAction::Show),
        TrayEvent::Menu(id) if id == TRAY_SHOW_ID => Some(TrayAction::Show),
        TrayEvent::Menu(id) if id == TRAY_QUIT_ID => Some(TrayAction::Quit),
        _ => None,
    }
}

/// Builds the RunDrive tray menu: Show RunDrive, separator, Quit.
pub(crate) fn tray_menu() -> TrayMenu {
    TrayMenu::new()
        .item(TrayItem::new(TRAY_SHOW_ID, "Show RunDrive"))
        .separator()
        .item(TrayItem::new(TRAY_QUIT_ID, "Quit"))
}

/// Whether reopening a closed window should retry a failed session restore.
///
/// Only a failed restore (`SessionStatus::Error`) is retried. A healthy signed-in
/// session, an in-flight check, and deliberate sign-out states are left alone.
pub(crate) fn should_retry_restore_on_reopen(status: &SessionStatus) -> bool {
    matches!(status, SessionStatus::Error(_))
}

/// Whether the app should exit now that a window may have closed.
///
/// With a tray icon the process stays alive with no window so the tray can
/// reopen it; without one closing the main window quits, like the old
/// `QuitMode::LastWindowClosed` fallback.
pub(crate) fn should_quit(tray_available: bool, windows_empty: bool) -> bool {
    !tray_available && windows_empty
}

/// Severity of a queued in-window notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToastTone {
    Success,
    Warning,
}

/// A notification waiting to be emitted by CPUI's toast overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ToastSpec {
    pub title: String,
    pub body: String,
    pub tone: ToastTone,
}

/// Key used for the save-download file dialog outcome.
pub(crate) const DOWNLOAD_DIALOG_KEY: &str = "download-save";
/// Key used for the upload file picker outcome.
pub(crate) const UPLOAD_DIALOG_KEY: &str = "upload-picker";

/// A file dialog request that must be issued from inside `Ui` on the trigger
/// frame, never on every frame.
pub(crate) struct FileDialogRequest {
    pub key: &'static str,
    pub dialog: FileDialog,
}

/// Test-only stand-in for the transfer/folder side of `AppServices`.
///
/// Headless UI tests have no composition root; this seam records the queue and
/// folder requests the app would have sent so dialog, toast, and reopen paths
/// can be exercised without any network or OS services.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct TestBackend {
    pub(crate) active_downloads: Vec<LocalPath>,
    pub(crate) downloads: Vec<DownloadRequest>,
    pub(crate) uploads: Vec<UploadRequest>,
    pub(crate) created_folders: Vec<(ItemId, ItemName)>,
    pub(crate) queue_refreshes: usize,
    pub(crate) restore_attempts: usize,
    pub(crate) folder_refreshes: usize,
    pub(crate) update_checks: usize,
    next_id: u64,
}

pub struct RunDriveApp {
    state: UiState,
    backend: Option<Backend>,
    environment: UiEnvironment,
    started: bool,
    waker: Option<cpui::Waker>,
    action_tx: tokio::sync::mpsc::UnboundedSender<UiAction>,
    action_rx: tokio::sync::mpsc::UnboundedReceiver<UiAction>,
    tray: Option<Tray>,
    tray_tried: bool,
    pub(crate) search_text: String,
    pub(crate) search_response: Option<Response>,
    new_folder_name: String,
    pending_download: Option<DriveItem>,
    pending_upload_parent: Option<ItemId>,
    pending_file_request: Option<FileDialogRequest>,
    pending_toasts: Vec<ToastSpec>,
    toast_seq: u64,
    #[cfg(test)]
    test_backend: Option<TestBackend>,
}

impl RunDriveApp {
    pub fn new(
        services: Arc<AppServices>,
        spawner: Arc<dyn TaskSpawner>,
        events: tokio::sync::broadcast::Receiver<AppEvent>,
        environment: UiEnvironment,
    ) -> Self {
        let mut state = UiState::new();
        let update_channel = environment
            .update_channel
            .unwrap_or(environment.build_channel);
        state.apply(UiAction::Settings(SettingsAction::Loaded {
            theme: environment.theme,
            update_channel,
        }));
        state.apply(UiAction::Update(UpdateAction::ChannelChanged(
            update_channel,
        )));

        let (action_tx, action_rx) = tokio::sync::mpsc::unbounded_channel();
        Self {
            state,
            backend: Some(Backend {
                services,
                spawner,
                events: Some(events),
            }),
            environment,
            started: false,
            waker: None,
            action_tx,
            action_rx,
            tray: None,
            tray_tried: false,
            search_text: String::new(),
            search_response: None,
            new_folder_name: String::new(),
            pending_download: None,
            pending_upload_parent: None,
            pending_file_request: None,
            pending_toasts: Vec::new(),
            toast_seq: 0,
            #[cfg(test)]
            test_backend: None,
        }
    }

    /// Stateless constructor used by the CPUI headless tests.
    #[cfg(test)]
    pub fn with_state(state: UiState) -> Self {
        let (action_tx, action_rx) = tokio::sync::mpsc::unbounded_channel();
        let search_text = state.browser().search().to_string();
        Self {
            state,
            backend: None,
            environment: UiEnvironment::default(),
            started: false,
            waker: None,
            action_tx,
            action_rx,
            tray: None,
            tray_tried: false,
            search_text,
            search_response: None,
            new_folder_name: String::new(),
            pending_download: None,
            pending_upload_parent: None,
            pending_file_request: None,
            pending_toasts: Vec::new(),
            toast_seq: 0,
            #[cfg(test)]
            test_backend: None,
        }
    }

    /// Enables the test-only transfer/folder seam on a headless app.
    #[cfg(test)]
    pub(crate) fn with_test_backend(mut self) -> Self {
        self.test_backend = Some(TestBackend::default());
        self
    }

    pub fn state(&self) -> &UiState {
        &self.state
    }

    #[cfg(test)]
    pub(crate) fn state_mut(&mut self) -> &mut UiState {
        &mut self.state
    }

    #[cfg(test)]
    pub(crate) fn action_sender(&self) -> tokio::sync::mpsc::UnboundedSender<UiAction> {
        self.action_tx.clone()
    }

    pub(crate) fn environment(&self) -> &UiEnvironment {
        &self.environment
    }

    /// False in headless tests, where no backend is wired.
    pub(crate) fn is_connected(&self) -> bool {
        self.backend.is_some()
    }

    pub(crate) fn services(&self) -> Option<Arc<AppServices>> {
        self.backend
            .as_ref()
            .map(|backend| backend.services.clone())
    }

    pub(crate) fn spawner(&self) -> Option<Arc<dyn TaskSpawner>> {
        self.backend.as_ref().map(|backend| backend.spawner.clone())
    }

    /// True when a real backend or the headless test seam can accept queue work.
    fn can_use_transfer_backend(&self) -> bool {
        #[cfg(test)]
        let test_seam = self.test_backend.is_some();
        #[cfg(not(test))]
        let test_seam = false;
        self.backend.is_some() || test_seam
    }

    fn has_active_download_in_queue(&self, destination: &LocalPath) -> bool {
        if let Some(services) = self.services() {
            return services.has_active_download(destination);
        }
        #[cfg(test)]
        if let Some(seam) = &self.test_backend {
            return seam.active_downloads.iter().any(|path| path == destination);
        }
        false
    }

    fn next_transfer_id_for(&mut self, prefix: &str) -> Option<TransferId> {
        if let Some(services) = self.services() {
            return Some(services.next_transfer_id(prefix));
        }
        #[cfg(test)]
        if let Some(seam) = &mut self.test_backend {
            seam.next_id += 1;
            return TransferId::new(format!("{prefix}-{}", seam.next_id)).ok();
        }
        None
    }

    fn enqueue_download_request(&mut self, request: DownloadRequest) {
        if let Some(services) = self.services() {
            services.enqueue_download(request);
            return;
        }
        #[cfg(test)]
        if let Some(seam) = &mut self.test_backend {
            seam.downloads.push(request);
            return;
        }
        drop(request);
    }

    fn enqueue_upload_request(&mut self, request: UploadRequest) {
        if let Some(services) = self.services() {
            services.enqueue_upload(request);
            return;
        }
        #[cfg(test)]
        if let Some(seam) = &mut self.test_backend {
            seam.uploads.push(request);
            return;
        }
        drop(request);
    }

    /// Queues a transient in-window notification for the next CPUI overlay pass.
    pub(crate) fn queue_toast(
        &mut self,
        title: impl Into<String>,
        body: impl Into<String>,
        tone: ToastTone,
    ) {
        self.pending_toasts.push(ToastSpec {
            title: title.into(),
            body: body.into(),
            tone,
        });
    }

    /// Requests a CPUI redraw/update when the event loop is running.
    pub(crate) fn wake(&self) {
        if let Some(waker) = &self.waker {
            waker.wake();
        }
    }

    fn sync_search_from_state(&mut self) {
        let current = self.state.browser().search();
        if self.search_text != current {
            self.search_text.clear();
            self.search_text.push_str(current);
        }
    }

    fn ensure_started(&mut self, app: &mut AppControl<'_>) -> bool {
        if self.started {
            return false;
        }
        self.started = true;
        let waker = app.waker();
        self.waker = Some(waker.clone());
        self.pump_events();
        self.restore();
        self.start_update_check(false);
        self.ensure_tray(&waker);
        true
    }

    fn ensure_tray(&mut self, waker: &cpui::Waker) {
        if self.tray_tried {
            return;
        }
        self.tray_tried = true;
        let Some(icon) = crate::app_icon() else {
            tracing::warn!(
                "could not decode the app icon; tray unavailable; closing the last window quits"
            );
            return;
        };
        match Tray::new(crate::APP_ID, &icon) {
            Ok(tray) => {
                tray.wake_with(waker.clone());
                tray.set_tooltip("RunDrive");
                tray.set_menu(&tray_menu());
                self.tray = Some(tray);
            }
            Err(error) => {
                tracing::warn!(%error, "tray unavailable; closing the last window quits");
            }
        }
    }

    fn show_or_open_main(&mut self, app: &mut AppControl<'_>) {
        if app.windows().contains(&Window::MAIN) {
            app.focus_window(Window::MAIN);
        } else {
            app.open_window(
                Window::MAIN,
                crate::main_window_options(self.state.settings().theme()),
            );
            self.on_main_window_reopened();
        }
    }

    /// Refreshes window-local data after a closed main window is reopened from the tray.
    ///
    /// A healthy signed-in session is preserved; only the authoritative queue is
    /// re-read. A failed initial session restore is retried instead of leaving
    /// onboarding stuck on the old error.
    pub(crate) fn on_main_window_reopened(&mut self) {
        if self.state.is_signed_in() {
            self.refresh_queue();
            if self.state.browser().has_drive() {
                self.refresh();
            }
        }
        self.start_update_check(false);
        if should_retry_restore_on_reopen(self.state.status()) {
            self.restore();
        }
    }

    /// Drops pending dialog, draft, and toast state that belongs to the
    /// current window/session.
    fn clear_transient_state(&mut self) {
        self.pending_download = None;
        self.pending_upload_parent = None;
        self.pending_file_request = None;
        self.pending_toasts.clear();
        self.search_response = None;
        self.new_folder_name.clear();
    }

    fn drain_tray_events(&mut self, app: &mut AppControl<'_>) {
        let events: Vec<_> = self.tray.iter().flat_map(Tray::events).collect();
        for event in events {
            match tray_action_for_event(&event) {
                Some(TrayAction::Show) => self.show_or_open_main(app),
                Some(TrayAction::Quit) => {
                    app.quit();
                    return;
                }
                None => {}
            }
        }
    }

    /// Drains every queued background action and applies it to the pure state.
    ///
    /// Shared by `update` and `ui`: the CPUI test harness only calls `ui`, while
    /// the real event loop runs `update` before every redraw and even with no
    /// window open. `try_recv` makes repeated calls idempotent.
    pub(crate) fn drain_actions(&mut self) {
        while let Ok(action) = self.action_rx.try_recv() {
            self.apply_ui_action(action);
        }
    }

    fn poll_file_dialogs(&mut self, ui: &mut Ui<'_>) {
        if !self.state.is_signed_in() {
            self.pending_download = None;
            self.pending_upload_parent = None;
            self.pending_file_request = None;
            return;
        }
        if let Some(outcome) = ui.file_dialog_outcome(DOWNLOAD_DIALOG_KEY) {
            let result = super::app::transfers::SaveDialogResult::from_outcome(outcome);
            if let Some(item) = self.pending_download.take() {
                self.finish_download_prompt(item, result);
            }
        }
        if let Some(outcome) = ui.file_dialog_outcome(UPLOAD_DIALOG_KEY) {
            let result = super::app::transfers::UploadDialogResult::from_outcome(outcome);
            if let Some(parent_id) = self.pending_upload_parent.take() {
                self.finish_upload_prompt(parent_id, result);
            }
        }
    }

    fn flush_pending_file_dialog(&mut self, ui: &mut Ui<'_>) {
        if let Some(request) = self.pending_file_request.take() {
            ui.show_file_dialog(request.key, request.dialog);
        }
    }

    fn flush_toasts(&mut self, ui: &mut Ui<'_>) {
        for toast in std::mem::take(&mut self.pending_toasts) {
            self.toast_seq = self.toast_seq.wrapping_add(1);
            let card = ui
                .toast(&toast.title)
                .description(&toast.body)
                .key(self.toast_seq);
            match toast.tone {
                ToastTone::Success => {
                    card.success();
                }
                ToastTone::Warning => {
                    card.warning();
                }
            }
        }
    }

    fn render_new_folder_dialog(&mut self, ui: &mut Ui<'_>) {
        if !self.state.is_signed_in() {
            self.new_folder_name.clear();
            if ui.is_dialog_open("new-folder") {
                ui.close_dialog("new-folder");
            }
            return;
        }
        let mut create = false;
        let mut cancel = false;
        ui.dialog("new-folder").title("New folder").children(|ui| {
            ui.text("Create a folder in the current folder.");
            let submitted = ui.field("Folder name").children(|ui| {
                ui.text_input(&mut self.new_folder_name)
                    .placeholder("Folder name")
                    .autofocus()
                    .submitted()
            });
            ui.row().w_fill().justify_end().gap(8.0).children(|ui| {
                cancel = ui.button("Cancel").ghost().clicked();
                create = ui.button("Create").primary().clicked();
            });
            create |= submitted;
        });
        if ui.dialog_dismissed("new-folder") {
            self.new_folder_name.clear();
            return;
        }
        if create {
            let value = std::mem::take(&mut self.new_folder_name);
            ui.close_dialog("new-folder");
            self.create_folder(value);
        } else if cancel {
            self.new_folder_name.clear();
            ui.close_dialog("new-folder");
        }
    }
}

mod browser;
mod plumbing;
mod queue;
mod session;
mod settings;
mod transfers;
mod updates;

impl App for RunDriveApp {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.drain_actions();
        self.poll_file_dialogs(ui);
        self.sync_search_from_state();
        ui.set_appearance(crate::theme::appearance(self.state.settings().theme()));

        let signed_in = self.state.is_signed_in();
        let theme = ui.theme();
        ui.container(cpui::Style::column().fill().bg(theme.background))
            .text_color(theme.foreground)
            .children(|ui| {
                if signed_in {
                    crate::views::shell::render(self, ui);
                } else {
                    crate::views::onboarding::render(self, ui);
                }
            });

        self.render_new_folder_dialog(ui);
        self.flush_toasts(ui);
        self.flush_pending_file_dialog(ui);
    }

    fn close_requested(&mut self, _window: Window) -> bool {
        // A dialog belongs to the window. If it is closed while a picker is open,
        // drop the pending request so a reopened window is not permanently busy.
        self.clear_transient_state();
        true
    }

    fn update(&mut self, app: &mut AppControl<'_>) {
        let started_now = self.ensure_started(app);
        self.drain_actions();
        self.drain_tray_events(app);
        if !started_now && should_quit(self.tray.is_some(), app.windows().is_empty()) {
            app.quit();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::SessionStatus;
    use cpui::Key;
    use cpui_test::{Harness, Role, Setup};
    use rundrive_application::TransferQueueStatus;

    fn signed_in_state() -> UiState {
        let account = rundrive_domain::Account::new(
            rundrive_domain::AccountId::new("account-1").unwrap(),
            "Ada Lovelace".to_string(),
        )
        .unwrap();
        let drive = rundrive_domain::Drive::new(
            rundrive_domain::ItemId::new("root-1").unwrap(),
            Some(rundrive_domain::DriveQuota::new(100, 90)),
        );
        let mut state = UiState::signed_in(account, drive);
        let generation = state.browser().generation();
        state.apply(UiAction::Browser(BrowserAction::LoadSucceeded {
            generation,
            items: vec![
                rundrive_domain::DriveItem::folder(
                    rundrive_domain::ItemId::new("f1").unwrap(),
                    rundrive_domain::ItemName::new("Documents").unwrap(),
                    chrono::Utc::now(),
                ),
                rundrive_domain::DriveItem::file(
                    rundrive_domain::ItemId::new("i1").unwrap(),
                    rundrive_domain::ItemName::new("report.pdf").unwrap(),
                    1024,
                    chrono::Utc::now(),
                ),
            ],
            next_page: None,
        }));
        state
    }

    fn new_harness(app: RunDriveApp) -> Harness<RunDriveApp> {
        // Match the real window size so toolbar/status-bar controls stay on screen.
        Harness::with(Setup::new().size(1120.0, 760.0), app)
    }

    fn harness(state: UiState) -> Harness<RunDriveApp> {
        new_harness(RunDriveApp::with_state(state))
    }

    /// Visible painted text (excluding accessible-only names such as tooltips and
    /// aria labels on buttons).
    fn visible_text<A: App>(harness: &Harness<A>) -> String {
        use cpui::accesskit::Role as AriaRole;
        let tree = harness.ctx.accessibility();
        let mut seen: Vec<String> = Vec::new();
        for (_, node) in tree.nodes {
            if !matches!(
                node.role(),
                AriaRole::Label | AriaRole::Heading | AriaRole::Link
            ) {
                continue;
            }
            for text in [node.label(), node.value()].into_iter().flatten() {
                let text = text.trim();
                if !text.is_empty() && !seen.iter().any(|existing| existing == text) {
                    seen.push(text.to_string());
                }
            }
        }
        seen.join("\n")
    }

    fn status_descriptions(harness: &Harness<RunDriveApp>) -> Vec<String> {
        harness
            .all(Role::Status)
            .iter()
            .filter_map(|element| element.node.description().map(str::to_string))
            .collect()
    }

    /// Every distinct piece of visible text and accessibility name currently drawn.
    fn rendered_text<A: App>(harness: &Harness<A>) -> String {
        let tree = harness.ctx.accessibility();
        let mut seen: Vec<String> = Vec::new();
        for (_, node) in tree.nodes {
            for text in [
                node.label(),
                node.value(),
                node.description(),
                node.placeholder(),
            ]
            .into_iter()
            .flatten()
            {
                let text = text.trim();
                if !text.is_empty() && !seen.iter().any(|existing| existing == text) {
                    seen.push(text.to_string());
                }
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

    #[test]
    fn onboarding_window_renders_without_a_backend() {
        let mut harness = harness(UiState::signed_out());
        harness.frame();
        assert!(
            harness
                .find(Role::Button, "Sign in with Microsoft")
                .is_some()
        );
        assert!(harness.find(Role::Button, "Quit").is_some());
        let state = harness.app.state();
        assert!(state.can_sign_in());
        assert_eq!(state.status(), &SessionStatus::SignedOut);
    }

    #[test]
    fn the_settings_screen_renders_an_available_update() {
        let mut state = signed_in_state();
        state.apply(UiAction::Update(UpdateAction::Available {
            generation: state.update().generation(),
            info: rundrive_application::UpdateInfo::new(
                UpdateChannel::Stable,
                "9.9.9",
                Some("2026-12-14T00:00:00Z".to_string()),
                Some("https://github.com/bookshiyi/rundrive/releases/tag/v9.9.9".to_string()),
            ),
        }));
        state.apply(UiAction::ShowScreen(Screen::Settings));
        let mut harness = harness(state);
        harness.frame();

        let update = harness.app.state().update().clone();
        assert_eq!(update.status(), &crate::state::UpdateStatus::Available);
        assert!(update.can_install());
        assert!(harness.find(Role::Button, "Download and update").is_some());
        assert!(
            harness
                .find(Role::Label, "Version 9.9.9 is available.")
                .is_some()
                || rendered_text(&harness).contains("Version 9.9.9 is available.")
        );
    }

    #[test]
    fn the_shell_renders_expanded_and_collapsed() {
        let mut harness = harness(signed_in_state());
        harness.frame();
        assert!(
            harness.find(Role::Button, "Settings").is_some(),
            "the expanded footer keeps the account control"
        );
        assert!(
            harness.find(Role::Button, "Quit").is_none(),
            "quit lives in the tray and onboarding, not the sidebar"
        );
        assert!(!harness.app.state().sidebar_collapsed());
        let rows = [
            harness.get(Role::Link, "My files"),
            harness.get(Role::Link, "Transfers"),
        ];
        assert!(
            rows.iter().all(|row| row.rect().w > 100.0),
            "expanded rows are wide enough to show labels: {:?}",
            rows.iter().map(|row| row.rect()).collect::<Vec<_>>()
        );

        harness.app.state_mut().apply(UiAction::ToggleSidebar);
        harness.frame();
        let state = harness.app.state();
        assert!(state.sidebar_collapsed());
        assert_eq!(state.screen(), Screen::Files);
        assert!(
            harness.find(Role::Button, "Settings").is_some(),
            "the icon-only footer must keep the account control when collapsed"
        );
        let rows = [
            harness.get(Role::Link, "My files"),
            harness.get(Role::Link, "Transfers"),
        ];
        assert!(
            rows.iter().all(|row| {
                let width = row.rect().w;
                width > 0.0 && width <= 48.0
            }),
            "collapsed rows must fit the icon-only 48px sidebar: {:?}",
            rows.iter().map(|row| row.rect()).collect::<Vec<_>>()
        );

        harness.app.state_mut().apply(UiAction::ToggleSidebar);
        harness.frame();
        assert!(!harness.app.state().sidebar_collapsed());
        assert_eq!(harness.app.state().browser().items().len(), 2);
        assert!(harness.find(Role::Label, "Documents").is_some());
        assert!(harness.find(Role::Label, "report.pdf").is_some());
    }

    #[test]
    fn onboarding_never_mentions_the_client_id() {
        let mut harness = harness(UiState::signed_out());
        harness.frame();
        assert!(
            harness
                .find(Role::Button, "Sign in with Microsoft")
                .is_some()
        );
        assert_no_client_id_text(&rendered_text(&harness), "onboarding");
    }

    #[test]
    fn onboarding_explains_a_missing_sign_in_configuration_generically() {
        let mut state = UiState::signed_out();
        state.apply(UiAction::Failed(
            "Microsoft sign-in is not configured on this computer. See the RunDrive documentation."
                .to_string(),
        ));
        let mut harness = harness(state);
        harness.frame();
        let text = rendered_text(&harness);
        assert!(
            text.contains("Microsoft sign-in is not configured on this computer"),
            "the setup failure is explained; rendered:\n{text}"
        );
        assert_no_client_id_text(&text, "onboarding");
    }

    #[test]
    fn settings_screen_never_mentions_the_client_id_and_keeps_sign_out() {
        let mut state = signed_in_state();
        state.apply(UiAction::ShowScreen(Screen::Settings));
        let mut harness = harness(state);
        harness.frame();

        assert_no_client_id_text(&rendered_text(&harness), "settings");
        assert!(
            harness.find(Role::Button, "Sign out").is_some(),
            "settings keeps the sign-out button"
        );
        assert!(
            harness.find(Role::Button, "Dark").is_some(),
            "settings keeps the theme controls"
        );
        assert!(
            harness.find(Role::Button, "Stable").is_some()
                && harness.find(Role::Button, "Nightly").is_some(),
            "settings exposes the stable/nightly update channel selector"
        );
    }

    #[test]
    fn settings_shows_a_theme_save_error() {
        let mut state = signed_in_state();
        state.apply(UiAction::ShowScreen(Screen::Settings));
        state.apply(UiAction::Settings(SettingsAction::SaveFailed(
            "disk full".to_string(),
        )));
        let mut harness = harness(state);
        harness.frame();
        let text = rendered_text(&harness);
        assert!(
            text.contains("disk full"),
            "the save error stays visible under the theme card; rendered:\n{text}"
        );
    }

    #[test]
    fn settings_shows_a_theme_save_note() {
        let mut state = signed_in_state();
        state.apply(UiAction::ShowScreen(Screen::Settings));
        state.apply(UiAction::Settings(SettingsAction::SaveSucceeded {
            theme: ThemeChoice::System,
            update_channel: UpdateChannel::Stable,
        }));
        let mut harness = harness(state);
        harness.frame();
        let text = rendered_text(&harness);
        assert!(
            text.contains("Settings saved."),
            "the save note stays visible under the theme card; rendered:\n{text}"
        );
        let save = harness.get(Role::Button, "Save settings");
        assert!(save.node.is_disabled());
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
    fn the_session_message_banner_is_visible_and_dismissible() {
        let mut state = signed_in_state();
        state.apply(UiAction::Failed("OneDrive is unreachable".to_string()));
        let mut harness = harness(state);
        harness.frame();
        assert!(
            harness.find(Role::Button, "Dismiss message").is_some(),
            "the signed-in message is painted as a banner"
        );
        assert!(rendered_text(&harness).contains("OneDrive is unreachable"));

        harness.click(Role::Button, "Dismiss message");
        harness.frame();

        assert!(harness.app.state().message().is_none());
        assert!(
            harness.find(Role::Button, "Dismiss message").is_none(),
            "dismissing the banner removes it"
        );
    }

    #[test]
    fn the_queue_error_is_dismissible_from_the_status_bar() {
        let mut state = signed_in_state();
        state.apply(UiAction::Queue(QueueAction::Failed(
            "cancel failed".to_string(),
        )));
        let mut harness = harness(state);
        harness.frame();
        assert!(
            harness
                .find(Role::Button, "Dismiss transfer error")
                .is_some()
        );
        harness.click(Role::Button, "Dismiss transfer error");
        harness.frame();
        assert!(harness.app.state().queue().last_error().is_none());
        assert!(
            harness
                .find(Role::Button, "Dismiss transfer error")
                .is_none()
        );
    }

    #[test]
    fn the_transfer_pause_control_disables_itself_while_rate_limited() {
        let mut state = signed_in_state();
        state.apply(UiAction::ShowScreen(Screen::Transfers));
        let session_id = state.session_id();
        state.apply(UiAction::QueueRefreshed {
            session_id,
            transfers: vec![],
            status: TransferQueueStatus {
                manually_paused: false,
                rate_limited_until: Some(chrono::Utc::now() + chrono::Duration::seconds(60)),
                running: 0,
                max_concurrent: 3,
            },
        });
        let mut harness = harness(state);
        harness.frame();
        let control = harness.get(Role::Button, "Rate limited");
        assert!(
            control.node.is_disabled(),
            "resume cannot clear a rate-limit pause"
        );

        let session_id = harness.app.state().session_id();
        harness.app.state_mut().apply(UiAction::QueueRefreshed {
            session_id,
            transfers: vec![],
            status: TransferQueueStatus {
                manually_paused: true,
                rate_limited_until: None,
                running: 0,
                max_concurrent: 3,
            },
        });
        harness.frame();
        let control = harness.get(Role::Button, "Resume");
        assert!(!control.node.is_disabled());
    }

    #[test]
    fn the_sidebar_menu_has_only_files_and_transfers() {
        let mut harness = harness(signed_in_state());
        harness.frame();

        assert!(harness.find(Role::Link, "My files").is_some());
        assert!(harness.find(Role::Link, "Transfers").is_some());
        assert!(
            harness.find(Role::Link, "Settings").is_none(),
            "Settings is reached from the account control, not the menu"
        );
        assert!(harness.find(Role::Link, "Sign out").is_none());
        let links = harness.all(Role::Link);
        assert_eq!(links.len(), 2, "My files and Transfers only");
        assert!(
            harness.find(Role::Button, "Quit").is_none(),
            "the sidebar no longer owns a quit control"
        );

        let text = visible_text(&harness);
        assert!(
            !text.lines().any(|line| line.trim() == "Quit"),
            "no Quit label is painted in the sidebar; rendered:\n{text}"
        );
        assert!(
            !text.lines().any(|line| line.trim() == "Settings"),
            "the settings entry is not painted in the sidebar; rendered:\n{text}"
        );
    }

    #[test]
    fn the_account_control_opens_settings_expanded_and_collapsed() {
        let mut harness = harness(signed_in_state());
        harness.frame();
        assert!(harness.find(Role::Button, "Settings").is_some());
        harness.click(Role::Button, "Settings");
        assert_eq!(harness.app.state().screen(), Screen::Settings);

        harness
            .app
            .state_mut()
            .apply(UiAction::ShowScreen(Screen::Files));
        harness.app.state_mut().apply(UiAction::ToggleSidebar);
        harness.frame();

        let control = harness.get(Role::Button, "Settings");
        assert!(
            control.rect().w <= 48.0,
            "the collapsed avatar must fit the icon rail: {:?}",
            control.rect()
        );
        harness.click(Role::Button, "Settings");
        assert_eq!(harness.app.state().screen(), Screen::Settings);
        assert!(harness.app.state().sidebar_collapsed());
    }

    #[test]
    fn transfers_and_settings_screens_render() {
        let mut state = signed_in_state();
        let transfer = rundrive_domain::Transfer::new(
            rundrive_domain::TransferId::new("t1").unwrap(),
            rundrive_domain::TransferDirection::Download,
            None,
            rundrive_domain::ItemName::new("report.pdf").unwrap(),
            100,
        );
        state.apply(UiAction::TransferUpdated(transfer));
        state.apply(UiAction::ShowScreen(Screen::Transfers));
        let mut harness = harness(state);
        harness.frame();
        assert!(rendered_text(&harness).contains("report.pdf"));
        assert!(rendered_text(&harness).contains("↓ Download · 0%"));

        harness
            .app
            .state_mut()
            .apply(UiAction::ShowScreen(Screen::Settings));
        harness.frame();
        assert_eq!(harness.app.state().screen(), Screen::Settings);
        let text = rendered_text(&harness);
        assert!(text.contains("Updates"));
        assert!(text.contains("Publisher: bookshiyi · License: MIT"));
    }

    #[test]
    fn manual_update_check_without_an_updater_reports_failure() {
        let mut app = RunDriveApp::with_state(signed_in_state());
        app.start_update_check(true);
        let update = app.state().update().clone();
        assert!(
            matches!(update.status(), crate::state::UpdateStatus::CheckFailed(message)
                if message.contains("packaged builds")),
            "{:?}",
            update.status()
        );
        app.state_mut()
            .apply(UiAction::ShowScreen(Screen::Settings));
        let mut harness = new_harness(app);
        harness.frame();
        assert!(rendered_text(&harness).contains("Could not check for updates:"));
        assert!(rendered_text(&harness).contains("packaged builds"));
    }

    #[test]
    fn signed_in_shell_renders_the_file_table() {
        let mut harness = harness(signed_in_state());
        harness.frame();
        let rows = harness.all(Role::Row);
        assert_eq!(rows.len(), 2, "the table must show the loaded folder");
        assert!(
            rows.iter().all(|row| row.rect().h > 0.0),
            "table rows must be laid out with a real height: {:?}",
            rows.iter().map(|row| row.rect()).collect::<Vec<_>>()
        );
        assert!(harness.find(Role::Label, "Documents").is_some());
        assert!(harness.find(Role::Label, "report.pdf").is_some());
        let state = harness.app.state();
        assert_eq!(state.browser().items().len(), 2);
        assert!(state.is_signed_in());
    }

    // -----------------------------------------------------------------------
    // Migration helper tests
    // -----------------------------------------------------------------------

    #[test]
    fn tray_events_map_to_show_and_quit_actions() {
        assert_eq!(
            tray_action_for_event(&TrayEvent::Clicked),
            Some(TrayAction::Show)
        );
        assert_eq!(
            tray_action_for_event(&TrayEvent::Menu("show".to_string())),
            Some(TrayAction::Show)
        );
        assert_eq!(
            tray_action_for_event(&TrayEvent::Menu("quit".to_string())),
            Some(TrayAction::Quit)
        );
        assert_eq!(
            tray_action_for_event(&TrayEvent::Menu("other".to_string())),
            None
        );
    }

    #[test]
    fn the_tray_menu_shows_and_quits() {
        let expected = TrayMenu::new()
            .item(TrayItem::new("show", "Show RunDrive"))
            .separator()
            .item(TrayItem::new("quit", "Quit"));
        assert_eq!(tray_menu(), expected);
    }

    #[test]
    fn reopening_a_closed_window_refreshes_the_queue_without_resetting_signed_in() {
        let mut app = RunDriveApp::with_state(signed_in_state()).with_test_backend();
        app.environment.updates_enabled = true;
        let session_id = app.state().session_id();
        let account = app.state().account().cloned();
        app.on_main_window_reopened();
        assert!(app.state().is_signed_in());
        assert_eq!(app.state().session_id(), session_id);
        assert_eq!(app.state().account().cloned(), account);
        let seam = app.test_backend.as_ref().unwrap();
        assert_eq!(seam.queue_refreshes, 1);
        assert_eq!(seam.restore_attempts, 0);
        assert_eq!(seam.folder_refreshes, 1);
        assert_eq!(seam.update_checks, 1);
    }

    #[test]
    fn reopening_after_a_failed_restore_retries_the_session_restore() {
        let mut state = UiState::signed_out();
        state.apply(UiAction::Failed("restore failed".to_string()));
        assert!(should_retry_restore_on_reopen(state.status()));
        let mut app = RunDriveApp::with_state(state).with_test_backend();
        let session_id = app.state().session_id();
        app.on_main_window_reopened();
        let seam = app.test_backend.as_ref().unwrap();
        assert_eq!(seam.restore_attempts, 1);
        assert_eq!(seam.queue_refreshes, 0);
        assert_eq!(app.state().status(), &SessionStatus::Checking);
        assert_ne!(app.state().session_id(), session_id);
    }

    #[test]
    fn reopening_does_not_retry_signed_out_or_in_flight_sessions() {
        for state in [UiState::signed_out(), UiState::new()] {
            assert!(!should_retry_restore_on_reopen(state.status()));
            let mut app = RunDriveApp::with_state(state).with_test_backend();
            app.on_main_window_reopened();
            let seam = app.test_backend.as_ref().unwrap();
            assert_eq!(seam.restore_attempts, 0);
            assert_eq!(seam.queue_refreshes, 0);
        }

        let mut signed_out_with_error = UiState::new();
        signed_out_with_error.apply(UiAction::SignedOutWithError("keyring".to_string()));
        assert!(!should_retry_restore_on_reopen(
            signed_out_with_error.status()
        ));

        let mut signing_in = UiState::signed_out();
        signing_in.apply(UiAction::SignInStarted);
        assert!(!should_retry_restore_on_reopen(signing_in.status()));

        let mut checking = UiState::new();
        checking.apply(UiAction::RestoreStarted);
        assert!(!should_retry_restore_on_reopen(checking.status()));

        assert!(!should_retry_restore_on_reopen(signed_in_state().status()));
    }

    #[test]
    fn closing_the_last_window_quits_only_without_a_tray() {
        assert!(should_quit(false, true));
        assert!(!should_quit(true, true));
        assert!(!should_quit(false, false));
        assert!(!should_quit(true, false));
    }

    #[test]
    fn the_app_allows_closing_the_main_window_without_quitting_directly() {
        let mut app = RunDriveApp::with_state(signed_in_state());
        assert!(app.close_requested(cpui::Window::MAIN));
    }

    fn seed_pending_dialog_state(app: &mut RunDriveApp) {
        app.pending_download = Some(app.state().browser().items()[1].clone());
        app.pending_upload_parent = Some(app.state().browser().items()[0].id().clone());
        app.pending_file_request = Some(FileDialogRequest {
            key: UPLOAD_DIALOG_KEY,
            dialog: FileDialog::open_files(),
        });
        app.queue_toast("Queued", "Body", ToastTone::Success);
        app.new_folder_name = "draft".to_string();
    }

    fn assert_no_pending_dialog_state(app: &RunDriveApp) {
        assert!(app.pending_download.is_none());
        assert!(app.pending_upload_parent.is_none());
        assert!(app.pending_file_request.is_none());
        assert!(app.pending_toasts.is_empty());
        assert!(app.new_folder_name.is_empty());
    }

    #[test]
    fn closing_a_window_clears_pending_dialogs_and_drafts() {
        let mut app = RunDriveApp::with_state(signed_in_state());
        seed_pending_dialog_state(&mut app);

        assert!(app.close_requested(cpui::Window::MAIN));
        assert_no_pending_dialog_state(&app);
    }

    #[test]
    fn signing_out_clears_pending_dialogs_and_ignores_late_dialog_failures() {
        let mut app = RunDriveApp::with_state(signed_in_state()).with_test_backend();
        seed_pending_dialog_state(&mut app);
        app.sign_out();
        assert_no_pending_dialog_state(&app);
        assert!(app.state().is_signed_in());

        seed_pending_dialog_state(&mut app);
        app.apply_ui_action(UiAction::SignedOut);
        assert_no_pending_dialog_state(&app);
        assert!(!app.state().is_signed_in());

        let item = rundrive_domain::DriveItem::file(
            rundrive_domain::ItemId::new("i1").unwrap(),
            rundrive_domain::ItemName::new("report.pdf").unwrap(),
            1024,
            chrono::Utc::now(),
        );
        app.finish_download_prompt(item, crate::app::transfers::SaveDialogResult::Unavailable);
        let parent = rundrive_domain::ItemId::new("root-1").unwrap();
        app.finish_upload_prompt(
            parent,
            crate::app::transfers::UploadDialogResult::Unavailable,
        );
        assert_eq!(app.state().status(), &SessionStatus::SignedOut);
        assert!(app.state().message().is_none());
    }

    #[test]
    fn signed_in_without_a_drive_disables_browser_actions() {
        let account = rundrive_domain::Account::new(
            rundrive_domain::AccountId::new("account-1").unwrap(),
            "Ada Lovelace".to_string(),
        )
        .unwrap();
        let mut state = UiState::new();
        state.apply(UiAction::RestoreFinished(Some(account)));
        assert!(state.is_signed_in());
        assert!(!state.browser().has_drive());
        let mut harness = harness(state);
        harness.frame();
        for label in ["Refresh", "Upload", "New folder"] {
            assert!(
                harness.get(Role::Button, label).node.is_disabled(),
                "{label} must stay disabled until the drive is loaded"
            );
        }
    }

    #[test]
    fn file_dialog_outcomes_distinguish_choice_cancel_and_unavailable() {
        use crate::app::transfers::{SaveDialogResult, UploadDialogResult};
        use cpui::FileDialogOutcome;

        let paths = [PathBuf::from("/tmp/report.pdf")];
        assert_eq!(
            SaveDialogResult::from_outcome(FileDialogOutcome::Chosen(&paths)),
            SaveDialogResult::Chosen(PathBuf::from("/tmp/report.pdf"))
        );
        assert_eq!(
            SaveDialogResult::from_outcome(FileDialogOutcome::Cancelled),
            SaveDialogResult::Cancelled
        );
        assert_eq!(
            SaveDialogResult::from_outcome(FileDialogOutcome::Unavailable),
            SaveDialogResult::Unavailable
        );
        assert_eq!(
            UploadDialogResult::from_outcome(FileDialogOutcome::Chosen(&paths)),
            UploadDialogResult::Chosen(vec![PathBuf::from("/tmp/report.pdf")])
        );
        assert_eq!(
            UploadDialogResult::from_outcome(FileDialogOutcome::Cancelled),
            UploadDialogResult::Cancelled
        );
        assert_eq!(
            UploadDialogResult::from_outcome(FileDialogOutcome::Unavailable),
            UploadDialogResult::Unavailable
        );
    }

    #[test]
    fn upload_dialog_outcome_unavailable_reports_failure_and_cancel_is_ignored() {
        use crate::app::transfers::UploadDialogResult;
        let mut app = RunDriveApp::with_state(signed_in_state());
        let parent = app.state().browser().upload_parent_id().cloned().unwrap();
        app.finish_upload_prompt(parent.clone(), UploadDialogResult::Cancelled);
        assert!(app.state().message().is_none());
        app.finish_upload_prompt(parent, UploadDialogResult::Unavailable);
        assert!(
            app.state()
                .message()
                .unwrap_or_default()
                .starts_with("The file picker failed:")
        );
    }

    #[test]
    fn file_dialogs_are_requested_without_a_transfer_backend() {
        let mut download_app = RunDriveApp::with_state(signed_in_state());
        let item = download_app.state().browser().visible_items()[1].clone();
        download_app.prompt_download(item);
        assert!(download_app.pending_file_request.is_some());
        assert!(download_app.pending_download.is_some());

        let mut upload_app = RunDriveApp::with_state(signed_in_state());
        upload_app.prompt_upload();
        assert!(upload_app.pending_file_request.is_some());
        assert!(upload_app.pending_upload_parent.is_some());
    }

    #[test]
    fn same_title_toasts_remain_distinct_cards() {
        let mut app = RunDriveApp::with_state(signed_in_state());
        app.queue_toast("Upload", "first batch", ToastTone::Success);
        app.queue_toast("Upload", "second batch", ToastTone::Success);
        let mut harness = new_harness(app);
        harness.frame();
        let descriptions = status_descriptions(&harness);
        assert!(descriptions.contains(&"first batch".to_string()));
        assert!(descriptions.contains(&"second batch".to_string()));
    }

    #[test]
    fn queued_toasts_are_shown_by_the_cpui_overlay() {
        let mut app = RunDriveApp::with_state(signed_in_state());
        app.queue_toast(
            "Download queued",
            "Downloading report.pdf.",
            ToastTone::Success,
        );
        app.queue_toast(
            "Already downloading",
            "Wait for it to finish.",
            ToastTone::Warning,
        );
        assert_eq!(app.pending_toasts.len(), 2);
        let mut harness = new_harness(app);
        harness.frame();
        let status = harness.get(Role::Status, "Download queued");
        assert_eq!(status.node.description(), Some("Downloading report.pdf."));
        assert!(harness.find(Role::Status, "Already downloading").is_some());
        assert!(harness.app.pending_toasts.is_empty());
    }

    #[test]
    fn background_actions_are_drained_by_the_ui_frame() {
        let mut harness = new_harness(RunDriveApp::with_state(signed_in_state()));
        harness.frame();
        let sender = harness.app.action_sender();
        sender
            .send(UiAction::Failed("OneDrive is unreachable".to_string()))
            .unwrap();
        harness.frame();
        assert_eq!(
            harness.app.state().message(),
            Some("OneDrive is unreachable")
        );
        assert!(rendered_text(&harness).contains("OneDrive is unreachable"));
    }

    #[test]
    fn onboarding_quit_button_requests_app_exit() {
        let mut harness = new_harness(RunDriveApp::with_state(UiState::signed_out()));
        harness.frame();
        let output = harness.click(Role::Button, "Quit");
        assert!(output.quit);
    }

    #[test]
    fn files_table_selection_maps_the_visible_row_to_the_selected_item() {
        let mut state = signed_in_state();
        state.apply(UiAction::Browser(BrowserAction::SearchChanged(
            "report".to_string(),
        )));
        let mut harness = harness(state);
        harness.frame();
        assert!(harness.find(Role::Label, "Documents").is_none());
        harness.click(Role::Label, "report.pdf");
        assert_eq!(
            harness
                .app
                .state()
                .browser()
                .selected_id()
                .map(|id| id.as_str()),
            Some("i1")
        );
        let row = harness.only(Role::Row);
        assert_eq!(row.node.is_selected(), Some(true));
    }

    #[test]
    fn hidden_selected_item_is_not_downloadable_under_search() {
        let mut harness = harness(signed_in_state());
        harness.frame();
        harness.click(Role::Label, "report.pdf");
        harness.frame();
        assert_eq!(
            harness
                .app
                .state()
                .browser()
                .selected_id()
                .map(|id| id.as_str()),
            Some("i1")
        );
        assert!(!harness.get(Role::Button, "Download").node.is_disabled());

        harness.click(Role::TextInput, "Search this folder");
        harness.type_text("Documents");
        harness.frame();
        assert!(harness.find(Role::Label, "report.pdf").is_none());
        assert_eq!(harness.all(Role::Row).len(), 1);
        assert!(
            harness.get(Role::Button, "Download").node.is_disabled(),
            "Download must be disabled when search hides the selected file"
        );
        harness.app.download_selected();
        harness.frame();
        assert!(harness.app.pending_download.is_none());
        assert!(harness.output().file_dialog.is_none());

        // Clearing the filter makes the preserved selection actionable again.
        harness.click(Role::TextInput, "Search this folder");
        harness.key(Key::Escape);
        harness.frame();
        assert_eq!(harness.app.state().browser().search(), "");
        assert!(!harness.get(Role::Button, "Download").node.is_disabled());
    }

    #[test]
    fn clicking_the_table_blank_area_clears_selection() {
        let mut harness = harness(signed_in_state());
        harness.frame();
        harness.click(Role::Label, "report.pdf");
        harness.frame();
        assert_eq!(
            harness
                .app
                .state()
                .browser()
                .selected_id()
                .map(|id| id.as_str()),
            Some("i1")
        );
        let table = harness.only(Role::Table).rect();
        assert!(table.h > 80.0, "the table needs blank space below the rows");
        harness.click_at((table.x + table.w / 2.0, table.y + table.h - 8.0));
        harness.frame();
        assert!(
            harness.app.state().browser().selected_id().is_none(),
            "clicking the empty area inside the table clears the selection"
        );
        assert!(
            harness
                .all(Role::Row)
                .iter()
                .all(|row| row.node.is_selected() == Some(false))
        );
    }

    #[test]
    fn files_table_double_click_opens_folders_and_requests_downloads() {
        let mut state = signed_in_state();
        state.apply(UiAction::Browser(BrowserAction::SearchChanged(
            "Documents".to_string(),
        )));
        let mut folder_harness = harness(state);
        folder_harness.frame();
        folder_harness.double_click(Role::Label, "Documents");
        folder_harness.frame();
        let browser = folder_harness.app.state().browser();
        assert_eq!(
            browser.current_folder_id().map(|id| id.as_str()),
            Some("f1")
        );
        assert_eq!(browser.breadcrumbs().len(), 2);
        assert_eq!(browser.search(), "");

        let mut file_state = signed_in_state();
        file_state.apply(UiAction::Browser(BrowserAction::SearchChanged(
            "report".to_string(),
        )));
        let mut file_harness = new_harness(RunDriveApp::with_state(file_state).with_test_backend());
        file_harness.frame();
        let output = file_harness.double_click(Role::Label, "report.pdf");
        let (dialog_id, dialog) = output
            .file_dialog
            .clone()
            .expect("activating a file must request a save dialog");
        assert_eq!(dialog.kind, cpui::FileDialogKind::SaveFile);
        assert_eq!(dialog.file_name.as_deref(), Some("report.pdf"));
        assert_eq!(
            dialog.directory.as_ref(),
            Some(&app_download_dir(&file_harness))
        );
        assert_eq!(
            file_harness
                .app
                .pending_download
                .as_ref()
                .map(|item| item.name().to_string()),
            Some("report.pdf".to_string())
        );

        let destination = PathBuf::from("/tmp/opencode/report.pdf");
        file_harness.ctx.input.file_dialog = Some((dialog_id, vec![destination.clone()]));
        file_harness.frame();

        assert!(file_harness.app.pending_download.is_none());
        let seam = file_harness.app.test_backend.as_ref().unwrap();
        assert_eq!(seam.downloads.len(), 1);
        assert_eq!(seam.downloads[0].name.as_str(), "report.pdf");
        assert_eq!(seam.downloads[0].item_id.as_str(), "i1");
        assert_eq!(
            seam.downloads[0].destination.as_path(),
            destination.as_path()
        );
        let toast = file_harness.get(Role::Status, "Download queued");
        assert_eq!(toast.node.description(), Some("Downloading report.pdf."));
    }

    #[test]
    fn upload_picker_queues_multiple_files_and_reports_skipped_counts() {
        let mut harness =
            new_harness(RunDriveApp::with_state(signed_in_state()).with_test_backend());
        harness.frame();

        let output = harness.click(Role::Button, "Upload");
        let (dialog_id, dialog) = output
            .file_dialog
            .clone()
            .expect("Upload must request the multi-file picker");
        assert_eq!(dialog.kind, cpui::FileDialogKind::OpenFiles);
        assert_eq!(dialog.title.as_deref(), Some("Upload to OneDrive"));
        harness.frame();
        assert!(
            harness.output().file_dialog.is_none(),
            "the picker request is issued once"
        );

        let chosen = vec![
            PathBuf::from("/tmp/opencode/report.pdf"),
            PathBuf::from("/tmp/opencode/notes.txt"),
            PathBuf::from("/tmp/opencode/a:b.txt"),
        ];
        harness.ctx.input.file_dialog = Some((dialog_id, chosen));
        harness.frame();
        let seam = harness.app.test_backend.as_ref().unwrap();
        let names: Vec<_> = seam.uploads.iter().map(|u| u.name.as_str()).collect();
        assert_eq!(names, vec!["report.pdf", "notes.txt"]);
        assert!(harness.app.pending_upload_parent.is_none());
        assert!(
            status_descriptions(&harness)
                .contains(&"2 upload(s) queued, 1 skipped (invalid name).".to_string())
        );

        // All-invalid batch reports "Nothing uploaded" and queues nothing.
        let output = harness.click(Role::Button, "Upload");
        let dialog_id = output.file_dialog.as_ref().expect("second upload picker").0;
        harness.ctx.input.file_dialog =
            Some((dialog_id, vec![PathBuf::from("/tmp/opencode/a:b.txt")]));
        harness.frame();
        assert_eq!(harness.app.test_backend.as_ref().unwrap().uploads.len(), 2);
        let toast = harness.get(Role::Status, "Nothing uploaded");
        assert_eq!(
            toast.node.description(),
            Some("1 file(s) were skipped: the name is not valid in OneDrive.")
        );

        // All-valid batch reports the queued count.
        let output = harness.click(Role::Button, "Upload");
        let dialog_id = output.file_dialog.as_ref().expect("third upload picker").0;
        harness.ctx.input.file_dialog = Some((
            dialog_id,
            vec![
                PathBuf::from("/tmp/opencode/one.txt"),
                PathBuf::from("/tmp/opencode/two.txt"),
            ],
        ));
        harness.frame();
        assert_eq!(harness.app.test_backend.as_ref().unwrap().uploads.len(), 4);
        assert!(status_descriptions(&harness).contains(&"2 upload(s) queued.".to_string()));
        assert!(
            status_descriptions(&harness).contains(&"Nothing uploaded".to_string())
                || rendered_text(&harness).contains("Nothing uploaded")
        );

        // Cancelling and unavailable pickers do not enqueue anything.
        let output = harness.click(Role::Button, "Upload");
        let dialog_id = output.file_dialog.as_ref().expect("fourth upload picker").0;
        harness.ctx.input.file_dialog = Some((dialog_id, vec![]));
        harness.frame();
        assert_eq!(harness.app.test_backend.as_ref().unwrap().uploads.len(), 4);
        assert!(harness.app.state().message().is_none());

        let output = harness.click(Role::Button, "Upload");
        let dialog_id = output.file_dialog.as_ref().expect("fifth upload picker").0;
        harness.ctx.input.file_dialog_unavailable = Some(dialog_id);
        harness.frame();
        assert_eq!(harness.app.test_backend.as_ref().unwrap().uploads.len(), 4);
        assert!(
            harness
                .app
                .state()
                .message()
                .unwrap_or_default()
                .starts_with("The file picker failed:")
        );
    }

    #[test]
    fn duplicate_download_destination_warns_instead_of_enqueueing() {
        let mut app = RunDriveApp::with_state(signed_in_state()).with_test_backend();
        let destination = PathBuf::from("/tmp/opencode/report.pdf");
        app.test_backend
            .as_mut()
            .unwrap()
            .active_downloads
            .push(rundrive_domain::LocalPath::new(destination.clone()).unwrap());
        let mut harness = new_harness(app);
        harness.frame();
        harness.click(Role::Label, "report.pdf");
        harness.frame();

        let output = harness.click(Role::Button, "Download");
        let dialog_id = output
            .file_dialog
            .as_ref()
            .expect("Download must request the save dialog")
            .0;
        harness.ctx.input.file_dialog = Some((dialog_id, vec![destination.clone()]));
        harness.frame();
        assert!(
            harness
                .app
                .test_backend
                .as_ref()
                .unwrap()
                .downloads
                .is_empty()
        );
        let toast = harness.get(Role::Status, "Already downloading");
        assert_eq!(
            toast.node.description(),
            Some(
                "A download to this file is already queued or running. Wait for it to finish or choose another destination."
            )
        );

        // Once the destination is free again the same choice queues normally.
        harness
            .app
            .test_backend
            .as_mut()
            .unwrap()
            .active_downloads
            .clear();
        let output = harness.click(Role::Button, "Download");
        let dialog_id = output.file_dialog.as_ref().expect("second save dialog").0;
        harness.ctx.input.file_dialog = Some((dialog_id, vec![destination]));
        harness.frame();
        assert_eq!(
            harness.app.test_backend.as_ref().unwrap().downloads.len(),
            1
        );
        assert!(harness.find(Role::Status, "Download queued").is_some());
    }

    #[test]
    fn new_folder_dialog_opens_with_focus_cancels_and_validates() {
        let mut harness = new_harness(RunDriveApp::with_state(signed_in_state()));
        harness.frame();
        let out = harness.click(Role::Button, "New folder");
        assert!(!out.quit);
        harness.frame();
        assert!(harness.find(Role::Dialog, "New folder").is_some());
        assert_eq!(
            harness.focused().and_then(|e| e.name().map(str::to_string)),
            Some("Folder name".to_string()),
            "the folder name input takes focus when the dialog opens"
        );
        assert!(
            harness
                .find(Role::Label, "Create a folder in the current folder.")
                .is_some()
        );

        harness.click(Role::Button, "Cancel");
        harness.frame();
        assert!(harness.find(Role::Dialog, "New folder").is_none());

        harness.click(Role::Button, "New folder");
        harness.frame();
        harness.key(Key::Escape);
        harness.frame();
        assert!(harness.find(Role::Dialog, "New folder").is_none());
        assert!(harness.app.new_folder_name.is_empty());

        harness.click(Role::Button, "New folder");
        harness.frame();
        harness.type_text("a:b");
        harness.key(Key::Enter);
        harness.frame();
        assert!(harness.find(Role::Dialog, "New folder").is_none());
        let message = harness
            .app
            .state()
            .message()
            .unwrap_or_default()
            .to_string();
        assert!(
            message.contains("Invalid folder name:"),
            "invalid names keep the existing create-folder error path: {message}"
        );
        assert!(
            rendered_text(&harness).contains("Invalid folder name:"),
            "the invalid name is shown in the session message banner"
        );
    }

    #[test]
    fn new_folder_dialog_valid_create_clears_search_and_starts_folder_creation() {
        let mut state = signed_in_state();
        state.apply(UiAction::Browser(BrowserAction::SearchChanged(
            "report".to_string(),
        )));
        let mut harness = new_harness(RunDriveApp::with_state(state).with_test_backend());
        harness.frame();
        harness.click(Role::Button, "New folder");
        harness.frame();
        harness.type_text("Docs");
        let output = harness.click(Role::Button, "Create");
        assert!(!output.quit);
        harness.frame();
        assert!(harness.find(Role::Dialog, "New folder").is_none());
        assert!(harness.app.state().message().is_none());
        assert_eq!(harness.app.search_text, "");
        assert_eq!(harness.app.state().browser().search(), "");
        assert_eq!(
            harness.app.state().browser().status(),
            &crate::state::FolderStatus::Loading
        );
        assert_eq!(harness.all(Role::Row).len(), 2);
        let seam = harness.app.test_backend.as_ref().unwrap();
        assert_eq!(seam.created_folders.len(), 1);
        assert_eq!(seam.created_folders[0].0.as_str(), "root-1");
        assert_eq!(seam.created_folders[0].1.as_str(), "Docs");
    }

    #[test]
    fn settings_theme_buttons_update_state_and_appearance() {
        let mut state = signed_in_state();
        state.apply(UiAction::ShowScreen(Screen::Settings));
        let mut harness = harness(state);
        let mut light = cpui::Theme::light();
        light.motion = 0.0;
        let mut dark = cpui::Theme::dark();
        dark.motion = 0.0;
        harness.ctx.set_themes(light, dark);
        harness.frame();
        harness.click(Role::Button, "Dark");
        harness.frame();
        assert_eq!(harness.app.state().settings().theme(), ThemeChoice::Dark);
        assert!(harness.ctx.theme().is_dark());
        harness.click(Role::Button, "Light");
        harness.frame();
        assert_eq!(harness.app.state().settings().theme(), ThemeChoice::Light);
        assert!(!harness.ctx.theme().is_dark());
    }

    #[test]
    fn settings_shows_update_failure_and_blocked_install_copy() {
        use crate::app::updates::{
            install_block_message, install_blocked_by_active_transfers_message,
        };
        assert_eq!(
            install_block_message(false),
            None,
            "an idle queue must not block installation"
        );
        assert_eq!(
            install_block_message(true),
            Some("Wait for active transfers to finish, or cancel them, before updating.")
        );

        let mut state = signed_in_state();
        state.apply(UiAction::ShowScreen(Screen::Settings));
        state.apply(UiAction::Update(UpdateAction::InstallFailed(
            "not writable".to_string(),
        )));
        let mut failed_harness = harness(state);
        failed_harness.frame();
        let text = rendered_text(&failed_harness);
        assert!(text.contains("Could not install the update: not writable"));

        let mut blocked = signed_in_state();
        blocked.apply(UiAction::ShowScreen(Screen::Settings));
        blocked.apply(UiAction::Update(UpdateAction::InstallFailed(
            install_blocked_by_active_transfers_message().to_string(),
        )));
        let mut blocked_harness = harness(blocked);
        blocked_harness.frame();
        let text = rendered_text(&blocked_harness);
        assert!(
            text.contains("Wait for active transfers to finish, or cancel them, before updating.")
        );
    }

    #[test]
    fn settings_marks_the_active_theme_and_channel_for_assistive_tech() {
        let mut state = signed_in_state();
        state.apply(UiAction::ShowScreen(Screen::Settings));
        let mut harness = harness(state);
        harness.frame();
        assert_eq!(
            harness.get(Role::Button, "System").node.description(),
            Some("Selected theme")
        );
        assert_eq!(harness.get(Role::Button, "Dark").node.description(), None);
        assert_eq!(
            harness.get(Role::Button, "Stable").node.description(),
            Some("Selected update channel")
        );
        assert_eq!(
            harness.get(Role::Button, "Nightly").node.description(),
            None
        );

        harness.click(Role::Button, "Dark");
        harness.frame();
        assert_eq!(
            harness.get(Role::Button, "Dark").node.description(),
            Some("Selected theme")
        );
        assert_eq!(harness.get(Role::Button, "System").node.description(), None);

        harness.click(Role::Button, "Nightly");
        harness.frame();
        assert_eq!(
            harness.get(Role::Button, "Nightly").node.description(),
            Some("Selected update channel")
        );
        assert_eq!(harness.get(Role::Button, "Stable").node.description(), None);
    }

    #[test]
    fn files_loading_empty_error_and_no_match_states_render() {
        let mut loading = signed_in_state();
        loading.apply(UiAction::Browser(BrowserAction::NavigateInto {
            id: rundrive_domain::ItemId::new("sub").unwrap(),
            name: "Sub".to_string(),
        }));
        let mut loading_harness = harness(loading);
        loading_harness.frame();
        assert!(rendered_text(&loading_harness).contains("Loading this folder…"));

        let mut refreshing = signed_in_state();
        let generation = refreshing.browser().generation();
        refreshing.apply(UiAction::Browser(BrowserAction::RefreshStarted {
            generation: generation + 1,
        }));
        let mut refresh_harness = harness(refreshing);
        refresh_harness.frame();
        // Existing rows stay mounted while refreshing.
        assert_eq!(refresh_harness.all(Role::Row).len(), 2);

        let mut empty = signed_in_state();
        let generation = empty.browser().generation();
        empty.apply(UiAction::Browser(BrowserAction::LoadSucceeded {
            generation,
            items: vec![],
            next_page: None,
        }));
        let mut empty_harness = harness(empty);
        empty_harness.frame();
        assert!(rendered_text(&empty_harness).contains("This folder is empty"));

        let mut failed = signed_in_state();
        failed.apply(UiAction::Browser(BrowserAction::NavigateInto {
            id: rundrive_domain::ItemId::new("sub").unwrap(),
            name: "Sub".to_string(),
        }));
        let generation = failed.browser().generation();
        failed.apply(UiAction::Browser(BrowserAction::LoadFailed {
            generation,
            message: "network down".to_string(),
        }));
        let mut failed_harness = harness(failed);
        failed_harness.frame();
        let text = rendered_text(&failed_harness);
        assert!(text.contains("Something went wrong"));
        assert!(text.contains("network down"));
        assert!(failed_harness.find(Role::Button, "Try again").is_some());

        let mut search = signed_in_state();
        search.apply(UiAction::Browser(BrowserAction::SearchChanged(
            "missing".to_string(),
        )));
        let mut search_harness = harness(search);
        search_harness.frame();
        let text = rendered_text(&search_harness);
        assert!(text.contains("No matches"));
        assert_eq!(search_harness.all(Role::Row).len(), 0);
    }

    #[test]
    fn search_input_filters_and_clears_on_navigation() {
        let mut harness = harness(signed_in_state());
        harness.frame();
        let input = harness.get(Role::TextInput, "Search this folder");
        assert!(input.node.placeholder().is_some());
        harness.click(Role::TextInput, "Search this folder");
        harness.type_text("report");
        harness.frame();
        assert_eq!(harness.app.state().browser().search(), "report");
        assert_eq!(harness.all(Role::Row).len(), 1);
        harness.click(Role::Link, "My files");
        harness.frame();
        assert_eq!(harness.app.state().browser().search(), "");
        assert_eq!(harness.app.search_text, "");
    }

    #[test]
    fn search_escape_clears_the_query_and_filter_while_focused() {
        let mut harness = harness(signed_in_state());
        harness.frame();
        harness.click(Role::TextInput, "Search this folder");
        harness.type_text("report");
        harness.frame();
        assert_eq!(harness.app.state().browser().search(), "report");
        assert_eq!(harness.all(Role::Row).len(), 1);

        harness.key(Key::Escape);
        harness.frame();
        assert_eq!(harness.app.search_text, "");
        assert_eq!(harness.app.state().browser().search(), "");
        assert_eq!(
            harness
                .get(Role::TextInput, "Search this folder")
                .node
                .value(),
            Some("")
        );
        assert_eq!(harness.all(Role::Row).len(), 2);

        // Escape keeps the input usable: typing continues to filter normally.
        harness.type_text("Documents");
        harness.frame();
        assert_eq!(harness.app.state().browser().search(), "Documents");
        assert_eq!(harness.all(Role::Row).len(), 1);

        // Escape while the table has focus must not clear the search.
        harness.click(Role::Label, "Documents");
        harness.frame();
        harness.key(Key::Escape);
        harness.frame();
        assert_eq!(harness.app.state().browser().search(), "Documents");
        assert_eq!(harness.all(Role::Row).len(), 1);
    }

    #[test]
    fn save_dialog_outcome_unavailable_is_reported_and_cancel_is_ignored() {
        let mut app = RunDriveApp::with_state(signed_in_state());
        let item = app.state().browser().visible_items()[1].clone();
        app.pending_download = Some(item.clone());
        app.pending_file_request = Some(FileDialogRequest {
            key: DOWNLOAD_DIALOG_KEY,
            dialog: FileDialog::save_file()
                .directory(app.environment.download_dir.clone())
                .file_name(item.name().to_string()),
        });
        let mut harness = new_harness(app);
        let (dialog_id, dialog) = harness
            .output()
            .file_dialog
            .clone()
            .expect("the queued save dialog is requested once");
        assert_eq!(dialog.file_name.as_deref(), Some("report.pdf"));
        assert_eq!(dialog.directory.as_ref(), Some(&app_download_dir(&harness)));
        // The request is consumed: a second frame does not ask for it again.
        harness.frame();
        assert!(harness.output().file_dialog.is_none());

        // Inject an unavailable outcome for the pending save item.
        harness.app.pending_download = Some(item.clone());
        harness.ctx.input.file_dialog_unavailable = Some(dialog_id);
        harness.frame();
        assert!(
            harness
                .app
                .state()
                .message()
                .unwrap_or_default()
                .contains("The save dialog failed:")
        );
        assert!(rendered_text(&harness).contains("The save dialog failed:"));

        // Inject a cancellation: no message and no queued transfer.
        harness.app.state_mut().apply(UiAction::DismissMessage);
        harness.app.pending_download = Some(item);
        harness.ctx.input.file_dialog_unavailable = None;
        harness.ctx.input.file_dialog = Some((dialog_id, vec![]));
        harness.frame();
        assert!(harness.app.state().message().is_none());
    }

    fn app_download_dir(harness: &Harness<RunDriveApp>) -> PathBuf {
        harness.app.environment.download_dir.clone()
    }

    #[test]
    fn transfer_pause_and_clear_controls_reflect_queue_state() {
        let mut state = signed_in_state();
        state.apply(UiAction::ShowScreen(Screen::Transfers));
        let mut transfer = rundrive_domain::Transfer::new(
            rundrive_domain::TransferId::new("t1").unwrap(),
            rundrive_domain::TransferDirection::Upload,
            None,
            rundrive_domain::ItemName::new("notes.txt").unwrap(),
            100,
        );
        transfer.start().unwrap();
        transfer.fail("offline").unwrap();
        state.apply(UiAction::TransferUpdated(transfer));
        let mut harness = harness(state);
        harness.frame();
        let text = rendered_text(&harness);
        assert!(text.contains("notes.txt"));
        assert!(text.contains("failed"));
        assert!(harness.find(Role::Button, "Retry notes.txt").is_some());
        assert!(harness.find(Role::Button, "Clear finished").is_some());
        assert!(harness.find(Role::Button, "Pause").is_some());
    }

    #[test]
    fn transfer_rows_have_unique_action_and_progress_accessible_names() {
        let mut state = signed_in_state();
        state.apply(UiAction::ShowScreen(Screen::Transfers));
        let mut active = rundrive_domain::Transfer::new(
            rundrive_domain::TransferId::new("t1").unwrap(),
            rundrive_domain::TransferDirection::Download,
            None,
            rundrive_domain::ItemName::new("report.pdf").unwrap(),
            100,
        );
        active.start().unwrap();
        active.advance(25).unwrap();
        let mut failed = rundrive_domain::Transfer::new(
            rundrive_domain::TransferId::new("t2").unwrap(),
            rundrive_domain::TransferDirection::Upload,
            None,
            rundrive_domain::ItemName::new("notes.txt").unwrap(),
            100,
        );
        failed.start().unwrap();
        failed.fail("offline").unwrap();
        state.apply(UiAction::TransferUpdated(active));
        state.apply(UiAction::TransferUpdated(failed));

        let mut harness = harness(state);
        harness.frame();
        assert!(harness.find(Role::Button, "Cancel report.pdf").is_some());
        assert!(harness.find(Role::Button, "Cancel notes.txt").is_none());
        assert!(harness.find(Role::Button, "Retry notes.txt").is_some());
        assert!(harness.find(Role::Button, "Retry report.pdf").is_none());
        assert!(harness.find(Role::Button, "Cancel").is_none());
        assert!(harness.find(Role::Button, "Retry").is_none());

        let progress = harness.get(Role::ProgressIndicator, "report.pdf progress");
        assert_eq!(progress.node.value(), Some("25%"));
        assert_eq!(progress.node.numeric_value(), Some(0.25));
        let progress = harness.get(Role::ProgressIndicator, "notes.txt progress");
        assert_eq!(progress.node.value(), Some("0%"));
    }

    #[test]
    fn transfer_row_uses_smooth_progress_and_shows_per_file_speed() {
        let mut state = signed_in_state();
        state.apply(UiAction::ShowScreen(Screen::Transfers));
        let mut active = rundrive_domain::Transfer::new(
            rundrive_domain::TransferId::new("t1").unwrap(),
            rundrive_domain::TransferDirection::Download,
            None,
            rundrive_domain::ItemName::new("huge.bin").unwrap(),
            1000,
        );
        active.start().unwrap();
        active.advance(5).unwrap();
        active.set_speed(1536).unwrap();
        state.apply(UiAction::TransferUpdated(active));

        let mut harness = harness(state);
        harness.frame();
        let progress = harness.get(Role::ProgressIndicator, "huge.bin progress");
        assert_eq!(progress.node.value(), Some("0.5%"));
        assert!(
            (progress.node.numeric_value().unwrap() - 0.005).abs() < 1e-9,
            "the bar must not be quantized to whole percent"
        );
        let text = rendered_text(&harness);
        assert!(text.contains("1.5 KiB/s"), "{text}");
        assert!(text.contains("5 B / 1000 B"), "{text}");
    }

    #[test]
    fn transfers_screen_shows_overall_progress_and_directional_speeds() {
        let mut state = signed_in_state();
        state.apply(UiAction::ShowScreen(Screen::Transfers));
        let mut download = rundrive_domain::Transfer::new(
            rundrive_domain::TransferId::new("t1").unwrap(),
            rundrive_domain::TransferDirection::Download,
            None,
            rundrive_domain::ItemName::new("report.pdf").unwrap(),
            1000,
        );
        download.start().unwrap();
        download.advance(250).unwrap();
        download.set_speed(2048).unwrap();
        let mut upload = rundrive_domain::Transfer::new(
            rundrive_domain::TransferId::new("t2").unwrap(),
            rundrive_domain::TransferDirection::Upload,
            None,
            rundrive_domain::ItemName::new("notes.txt").unwrap(),
            1000,
        );
        upload.start().unwrap();
        upload.advance(750).unwrap();
        upload.set_speed(1024).unwrap();
        state.apply(UiAction::TransferUpdated(download));
        state.apply(UiAction::TransferUpdated(upload));

        let mut harness = harness(state);
        harness.frame();
        let overall = harness.get(Role::ProgressIndicator, "Overall progress");
        assert_eq!(overall.node.value(), Some("50%"));
        assert!((overall.node.numeric_value().unwrap() - 0.5).abs() < 1e-9);
        let text = rendered_text(&harness);
        assert!(text.contains("2.0 KiB/s"), "{text}");
        assert!(text.contains("1.0 KiB/s"), "{text}");
        assert!(text.contains("3.0 KiB/s"), "{text}");
        assert!(text.contains("↑"), "{text}");
        assert!(text.contains("↓"), "{text}");
    }
}
