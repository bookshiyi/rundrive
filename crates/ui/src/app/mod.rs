//! Root GPUI entity: composes the views, owns the services handle, and bridges
//! application events into the pure [`UiState`] reducer.
//!
//! The view never talks to Graph, the keyring, or the filesystem directly: every
//! backend call goes through `AppServices` on the injected `TaskSpawner`, and the
//! results come back as [`UiAction`] values.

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
    ListChildrenRequest, TaskSpawner, UpdateChannel, UpdateProgress, UploadRequest,
};
use rundrive_domain::{DriveItem, ItemId, ItemName, LocalPath, TransferId};

use crate::components::files_table::FilesTableDelegate;
use crate::state::{
    BrowserAction, QueueAction, Screen, SettingsAction, ThemeChoice, UiAction, UiState,
    UpdateAction,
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

pub struct RunDriveApp {
    state: UiState,
    backend: Option<Backend>,
    environment: UiEnvironment,
    window_handle: Option<AnyWindowHandle>,
    table: Entity<TableState<FilesTableDelegate>>,
    search_input: Option<Entity<InputState>>,
    _subscriptions: Vec<Subscription>,
}

impl RunDriveApp {
    pub fn new(
        services: Arc<AppServices>,
        spawner: Arc<dyn TaskSpawner>,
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

        Self {
            state,
            backend: Some(Backend {
                services,
                spawner,
                events: Some(events),
            }),
            environment,
            window_handle: None,
            table,
            search_input: Some(search_input),
            _subscriptions: subscriptions,
        }
    }

    /// Stateless constructor used by the GPUI smoke tests.
    #[cfg(test)]
    pub fn with_state(state: UiState, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let table = cx.new(|cx| TableState::new(FilesTableDelegate::new(), window, cx));
        let mut app = Self {
            state,
            backend: None,
            environment: UiEnvironment::default(),
            window_handle: None,
            table,
            search_input: None,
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
        self.table.read(cx).delegate().items().len()
    }

    pub(crate) fn environment(&self) -> &UiEnvironment {
        &self.environment
    }

    pub(crate) fn search_input(&self) -> Option<&Entity<InputState>> {
        self.search_input.as_ref()
    }

    pub(crate) fn table(&self) -> &Entity<TableState<FilesTableDelegate>> {
        &self.table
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

    /// Captures the window handle, starts the event pump, and restores the session.
    pub fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.window_handle = Some(window.window_handle());
        self.pump_events(cx);
        self.restore(cx);
        self.start_update_check(false, cx);
    }
}

mod browser;
mod plumbing;
mod queue;
mod session;
mod settings;
mod transfers;
mod updates;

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
    use rundrive_application::TransferQueueStatus;

    fn init(cx: &mut gpui_kit::App) {
        gpui_kit::init(cx);
        cx.set_app_identity("io.github.bookshiyi.rundrive.test", "RunDrive");
    }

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
            assert!(
                window.try_find("update-channel-stable").is_some()
                    && window.try_find("update-channel-nightly").is_some(),
                "settings exposes the stable/nightly update channel selector"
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
            update_channel: UpdateChannel::Stable,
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
                let session_id = view.state().session_id();
                view.state_mut().apply(UiAction::QueueRefreshed {
                    session_id,
                    transfers: vec![],
                    status: TransferQueueStatus {
                        manually_paused: true,
                        rate_limited_until: None,
                        running: 0,
                        max_concurrent: 3,
                    },
                });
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
    fn manual_update_check_without_an_updater_reports_failure(cx: &mut gpui_kit::TestAppContext) {
        cx.update(init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            RunDriveApp::with_state(UiState::signed_out(), window, cx)
        });
        view.update(cx, |view, cx| {
            view.start_update_check(true, cx);
        });
        let update = view.read_with(cx, |view, _| view.state().update().clone());
        assert!(
            matches!(update.status(), crate::state::UpdateStatus::CheckFailed(message)
                if message.contains("packaged builds")),
            "{:?}",
            update.status()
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
