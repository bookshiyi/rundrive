//! RunDrive composition root.
//!
//! This is the only place where concrete infrastructure, application services,
//! and the GPUI UI are wired together.

mod tray;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, QuitMode, TaskExt, TitlebarOptions, WindowBounds,
    WindowOptions, px, size,
};
use rundrive_application::{
    AccountStore, AppEvent, AppResult, AppServices, AuthGateway, Clock, SecretStore, SettingsStore,
    TaskSpawner, Timer,
};
use rundrive_domain::{AppError, RefreshToken};
use rundrive_infrastructure::auth::{OAuthClient, OAuthConfig, TokenRefresher};
use rundrive_infrastructure::clock::SystemClock;
use rundrive_infrastructure::config::{AppPaths, Config};
use rundrive_infrastructure::events::event_channel;
use rundrive_infrastructure::graph::{GRAPH_BASE_URL, GraphClient};
use rundrive_infrastructure::local_files::LocalFiles;
use rundrive_infrastructure::runtime::{BackendRuntime, TokioTimer};
use rundrive_infrastructure::settings::TomlSettingsStore;
use rundrive_infrastructure::stores::{JsonAccountStore, SecretServiceStore};
use rundrive_infrastructure::token::TokenManager;
use rundrive_infrastructure::update::GitHubUpdater;
use rundrive_ui::{RunDriveApp, ThemeChoice, UiCommand, UiEnvironment};

/// Shown in the GUI when this build has no usable sign-in configuration.
///
/// Deliberately generic: how sign-in is configured is documented outside the
/// app, and the window must not expose configuration details.
const SIGN_IN_NOT_CONFIGURED: &str =
    "Microsoft sign-in is not configured on this computer. See the RunDrive documentation.";

/// Stand-in auth used when the binary has no usable sign-in configuration. It
/// keeps the app launchable and surfaces a generic, actionable error instead of
/// panicking at startup.
struct MissingClientIdAuth;

#[async_trait]
impl AuthGateway for MissingClientIdAuth {
    async fn sign_in(&self) -> AppResult<rundrive_application::AuthSession> {
        Err(unconfigured_error())
    }

    async fn restore(
        &self,
        _refresh_token: &RefreshToken,
    ) -> AppResult<rundrive_application::AuthSession> {
        Err(unconfigured_error())
    }

    async fn sign_out(&self) -> AppResult<()> {
        Ok(())
    }
}

#[async_trait]
impl TokenRefresher for MissingClientIdAuth {
    async fn refresh_access_token(&self, _rejected_access_token: Option<&str>) -> AppResult<()> {
        Err(unconfigured_error())
    }
}

fn unconfigured_error() -> AppError {
    AppError::Other(SIGN_IN_NOT_CONFIGURED.to_string())
}

fn main() {
    let paths = match AppPaths::discover() {
        Ok(paths) => paths,
        Err(error) => {
            eprintln!("RunDrive cannot resolve its XDG directories: {error}");
            return;
        }
    };
    let _logging_guard = match rundrive_infrastructure::logging::init(paths.logs_dir(), false) {
        Ok(guard) => Some(guard),
        Err(error) => {
            eprintln!("RunDrive could not initialise logging: {error}");
            None
        }
    };
    if let Err(error) = paths.ensure_directories() {
        tracing::warn!(%error, "could not create all RunDrive directories");
    }

    let config = match Config::load(paths.config_dir()) {
        Ok(config) => config,
        Err(error) => {
            tracing::warn!(%error, "falling back to default configuration");
            Config::from_toml_str("").expect("empty config is valid")
        }
    };

    let runtime = match BackendRuntime::start() {
        Ok(runtime) => Arc::new(runtime),
        Err(error) => {
            eprintln!("RunDrive could not start its background runtime: {error}");
            return;
        }
    };

    let spawner: Arc<dyn TaskSpawner> = runtime.clone();
    let timer: Arc<dyn Timer> = Arc::new(TokioTimer);
    let (event_sink, event_receiver) = event_channel();
    let services =
        match build_services_with_events(&config, &paths, event_sink, spawner.clone(), timer) {
            Ok(services) => Arc::new(services),
            Err(error) => {
                tracing::error!(%error, "could not build application services");
                eprintln!("RunDrive could not start: {error}");
                return;
            }
        };

    // Fan application events out to whichever window is open. A closed window
    // is dropped and a reopened one subscribes again.
    let (event_tx, _) = tokio::sync::broadcast::channel::<AppEvent>(256);
    let forward_tx = event_tx.clone();
    spawner.spawn(Box::pin(async move {
        let mut receiver = event_receiver;
        while let Some(event) = receiver.recv().await {
            let _ = forward_tx.send(event);
        }
    }));

    let settings_store: Arc<dyn SettingsStore> =
        Arc::new(TomlSettingsStore::new(paths.config_file()));
    let initial_settings = settings_store.load().unwrap_or_else(|error| {
        tracing::warn!(%error, "could not read settings; using defaults");
        rundrive_application::AppSettings::default()
    });
    let theme = ThemeChoice::parse(initial_settings.theme.as_deref().unwrap_or("system"))
        .unwrap_or_default();

    let environment = UiEnvironment {
        download_dir: download_directory(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        updater: Some(Arc::new(GitHubUpdater::new())),
    };

    let (tray_handle, tray_actions) = match tray::spawn_tray() {
        Ok((handle, actions)) => {
            tracing::info!("RunDrive tray started");
            (Some(handle), Some(actions))
        }
        Err(error) => {
            tracing::warn!(%error, "running without a tray icon; closing the window quits");
            (None, None)
        }
    };
    let quit_mode = if tray_handle.is_some() {
        QuitMode::Explicit
    } else {
        QuitMode::LastWindowClosed
    };

    let window_handle: Rc<RefCell<Option<AnyWindowHandle>>> = Rc::new(RefCell::new(None));
    let opener: Rc<dyn Fn(&mut gpui_kit::App)> = {
        let services = services.clone();
        let spawner = spawner.clone();
        let settings_store = settings_store.clone();
        let event_tx = event_tx.clone();
        let environment = environment.clone();
        let window_handle = window_handle.clone();
        Rc::new(move |cx: &mut gpui_kit::App| {
            open_main_window(
                cx,
                services.clone(),
                spawner.clone(),
                settings_store.clone(),
                event_tx.subscribe(),
                environment.clone(),
                window_handle.clone(),
            );
        })
    };

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_app_identity("io.github.bookshiyi.rundrive", "RunDrive");
            cx.set_quit_mode(quit_mode);
            rundrive_ui::theme::apply(theme, None, cx);

            {
                let window_handle = window_handle.clone();
                let subscription = cx.on_window_closed(move |_cx, _id| {
                    *window_handle.borrow_mut() = None;
                });
                // The observer must outlive this startup closure.
                std::mem::forget(subscription);
            }

            opener(cx);

            if let Some(actions) = tray_actions {
                let opener = opener.clone();
                let window_handle = window_handle.clone();
                cx.spawn(async move |cx: &mut gpui_kit::AsyncApp| {
                    // Dropping the handle stops the tray service, so it lives
                    // as long as this pump task does.
                    let _tray_handle = tray_handle;
                    let mut actions = actions;
                    while let Some(action) = actions.recv().await {
                        match rundrive_ui::tray::map_tray_action(action) {
                            UiCommand::ShowWindow => {
                                let handle = *window_handle.borrow();
                                match handle {
                                    Some(handle) => {
                                        let activated = handle.update(cx, |_, window, _| {
                                            window.activate_window();
                                            window.refresh();
                                        });
                                        if activated.is_err() {
                                            cx.update(|cx| opener(cx));
                                        }
                                    }
                                    None => cx.update(|cx| opener(cx)),
                                }
                            }
                            UiCommand::Quit => {
                                cx.update(|cx| cx.quit());
                                break;
                            }
                        }
                    }
                })
                .detach();
            }
        });
}

fn download_directory() -> PathBuf {
    directories::UserDirs::new()
        .and_then(|dirs| {
            dirs.download_dir()
                .map(std::path::Path::to_path_buf)
                .or_else(|| Some(dirs.home_dir().to_path_buf()))
        })
        .unwrap_or_else(std::env::temp_dir)
}

fn open_main_window(
    cx: &mut gpui_kit::App,
    services: Arc<AppServices>,
    spawner: Arc<dyn TaskSpawner>,
    settings_store: Arc<dyn SettingsStore>,
    events: tokio::sync::broadcast::Receiver<AppEvent>,
    environment: UiEnvironment,
    window_handle: Rc<RefCell<Option<AnyWindowHandle>>>,
) {
    let bounds = Bounds::centered(None, size(px(1120.), px(760.)), cx);
    gpui_kit::open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("RunDrive".into()),
                ..Default::default()
            }),
            ..Default::default()
        },
        cx,
        move |window, cx| {
            *window_handle.borrow_mut() = Some(window.window_handle());
            cx.new(|cx| {
                let mut app = RunDriveApp::new(
                    services,
                    spawner,
                    settings_store,
                    events,
                    environment,
                    window,
                    cx,
                );
                app.start(window, cx);
                app
            })
        },
    )
    .detach_and_log_err(cx);
}

fn build_services_with_events(
    config: &Config,
    paths: &AppPaths,
    event_sink: Arc<rundrive_infrastructure::events::ChannelEventSink>,
    spawner: Arc<dyn TaskSpawner>,
    timer: Arc<dyn Timer>,
) -> AppResult<AppServices> {
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    // No total request timeout: a download may stream for hours. Connect and
    // read (idle) timeouts still bound a stalled server.
    let http = rundrive_infrastructure::http::build_client(concat!(
        "RunDrive/",
        env!("CARGO_PKG_VERSION")
    ))
    .map_err(|error| AppError::Network(error.to_string()))?;

    let secrets: Arc<dyn SecretStore> = Arc::new(SecretServiceStore::new());
    let accounts: Arc<dyn AccountStore> = Arc::new(JsonAccountStore::new(paths.account_file()));

    let tokens = Arc::new(TokenManager::new(clock.clone()));
    let auth: Arc<dyn AuthGateway>;
    let refresher: Arc<dyn TokenRefresher>;
    match OAuthConfig::from_config(config) {
        Ok(oauth_config) => {
            let oauth = Arc::new(OAuthClient::new(
                http.clone(),
                tokens.clone(),
                oauth_config,
                secrets.clone(),
                accounts.clone(),
            ));
            auth = oauth.clone();
            refresher = oauth;
        }
        Err(error) => {
            tracing::warn!(%error, "OAuth is not configured; sign-in will explain how to fix it");
            let missing = Arc::new(MissingClientIdAuth);
            auth = missing.clone();
            refresher = missing;
        }
    }

    let graph = Arc::new(GraphClient::new(http, tokens, refresher, GRAPH_BASE_URL));
    let local_files = Arc::new(LocalFiles::new());

    Ok(AppServices::new(
        auth,
        graph,
        secrets,
        accounts,
        event_sink,
        local_files,
        clock,
        spawner,
        timer,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rundrive_application::TaskFuture;

    #[derive(Default)]
    struct NoopSpawner;

    impl TaskSpawner for NoopSpawner {
        fn spawn(&self, _task: TaskFuture) {}
    }

    fn test_services(config: &Config, paths: &AppPaths) -> AppResult<AppServices> {
        let (sink, _receiver) = event_channel();
        build_services_with_events(
            config,
            paths,
            sink,
            Arc::new(NoopSpawner),
            Arc::new(TokioTimer),
        )
    }

    #[tokio::test]
    async fn unconfigured_auth_reports_a_generic_error_without_configuration_details() {
        let auth = MissingClientIdAuth;
        assert_eq!(auth.sign_in().await, Err(unconfigured_error()));
        assert_eq!(
            auth.refresh_access_token(None).await,
            Err(unconfigured_error())
        );
        assert_eq!(auth.sign_out().await, Ok(()));

        let message = unconfigured_error().to_string();
        assert!(
            message.contains("Microsoft sign-in is not configured on this computer"),
            "{message}"
        );
        assert!(
            message.contains("See the RunDrive documentation"),
            "{message}"
        );
        let lowered = message.to_lowercase();
        for needle in [
            "client id",
            "client_id",
            "rundrive_client_id",
            "config.toml",
        ] {
            assert!(
                !lowered.contains(needle),
                "the GUI-facing error must not mention {needle:?}: {message}"
            );
        }
    }

    #[test]
    fn services_wire_without_a_client_id() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_roots(
            dir.path().join("config"),
            dir.path().join("data"),
            dir.path().join("cache"),
        );
        let config = Config::from_toml_str("").unwrap();
        assert!(test_services(&config, &paths).is_ok());
    }

    #[test]
    fn services_require_a_valid_account_store_path() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_roots(
            dir.path().join("config"),
            dir.path().join("data"),
            dir.path().join("cache"),
        );
        assert!(
            JsonAccountStore::new(paths.account_file())
                .path()
                .ends_with("account.json")
        );
    }

    #[test]
    fn the_tray_action_mapping_reaches_the_ui_commands() {
        use rundrive_ui::TrayAction;
        assert_eq!(
            rundrive_ui::tray::map_tray_action(TrayAction::Quit),
            UiCommand::Quit
        );
        assert_eq!(
            rundrive_ui::tray::map_tray_action(TrayAction::Show),
            UiCommand::ShowWindow
        );
    }
}
