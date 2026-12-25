//! RunDrive composition root.
//!
//! This is the only place where concrete infrastructure, application services,
//! and the CPUI UI are wired together.

use std::path::PathBuf;
use std::sync::Arc;

use rundrive_application::{
    AccountStore, AppDependencies, AppEvent, AppResult, AppServices, AuthGateway, Clock,
    SecretStore, SettingsStore, SyncEngine, SyncGateway, SyncLocalStore, TaskSpawner, Timer,
    UpdateChannel,
};
use rundrive_domain::AppError;
use rundrive_infrastructure::auth::{OAuthClient, OAuthConfig, TokenRefresher};
use rundrive_infrastructure::clock::SystemClock;
use rundrive_infrastructure::config::AppPaths;
use rundrive_infrastructure::events::event_channel;
use rundrive_infrastructure::graph::{GRAPH_BASE_URL, GraphClient};
use rundrive_infrastructure::local_files::LocalFiles;
use rundrive_infrastructure::runtime::{BackendRuntime, TokioTimer};
use rundrive_infrastructure::settings::TomlSettingsStore;
use rundrive_infrastructure::stores::{JsonAccountStore, SecretServiceStore};
use rundrive_infrastructure::sync::{SqliteSyncStore, TokioRunGate};
use rundrive_infrastructure::token::TokenManager;
use rundrive_infrastructure::update::{GitHubUpdater, app_version, updates_enabled};
use rundrive_ui::{ThemeChoice, UiEnvironment, UiLaunch};

fn main() {
    let paths = match AppPaths::discover() {
        Ok(paths) => paths,
        Err(error) => {
            eprintln!("RunDrive cannot resolve its XDG directories: {error}");
            std::process::exit(1);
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

    let runtime = match BackendRuntime::start() {
        Ok(runtime) => Arc::new(runtime),
        Err(error) => {
            eprintln!("RunDrive could not start its background runtime: {error}");
            std::process::exit(1);
        }
    };

    let spawner: Arc<dyn TaskSpawner> = runtime.clone();
    let timer: Arc<dyn Timer> = Arc::new(TokioTimer);
    let settings_store: Arc<dyn SettingsStore> =
        Arc::new(TomlSettingsStore::new(paths.config_file()));
    let (event_sink, event_receiver) = event_channel();
    let services = match build_services_with_events(&paths, event_sink, spawner.clone(), timer) {
        Ok(services) => Arc::new(services.with_settings(settings_store)),
        Err(error) => {
            tracing::error!(%error, "could not build application services");
            eprintln!("RunDrive could not start: {error}");
            std::process::exit(1);
        }
    };

    // Fan application events out to the UI. The CPUI app keeps one receiver for
    // its lifetime, including while only the tray icon is left.
    let (event_tx, event_rx) = tokio::sync::broadcast::channel::<AppEvent>(256);
    let forward_tx = event_tx.clone();
    spawner.spawn(Box::pin(async move {
        let mut receiver = event_receiver;
        while let Some(event) = receiver.recv().await {
            let _ = forward_tx.send(event);
        }
    }));

    let initial_settings = services.load_settings().unwrap_or_else(|error| {
        tracing::warn!(%error, "could not read settings; using defaults");
        rundrive_application::AppSettings::default()
    });
    let theme = ThemeChoice::parse(initial_settings.theme.as_deref().unwrap_or("system"))
        .unwrap_or_default();

    let version = app_version().to_string();
    let environment = UiEnvironment {
        download_dir: download_directory(),
        build_channel: UpdateChannel::from_version(&version),
        version,
        theme,
        update_channel: initial_settings.update_channel,
        updates_enabled: updates_enabled(),
    };

    let launch = UiLaunch {
        services,
        spawner,
        events: event_rx,
        environment,
    };
    if let Err(error) = rundrive_ui::run(launch) {
        eprintln!("RunDrive could not start its window: {error}");
        std::process::exit(1);
    }
}

fn download_directory() -> PathBuf {
    directories::UserDirs::new()
        .map(|dirs| {
            dirs.download_dir().map_or_else(
                || dirs.home_dir().to_path_buf(),
                std::path::Path::to_path_buf,
            )
        })
        .unwrap_or_else(std::env::temp_dir)
}

fn build_services_with_events(
    paths: &AppPaths,
    event_sink: Arc<rundrive_infrastructure::events::ChannelEventSink>,
    spawner: Arc<dyn TaskSpawner>,
    timer: Arc<dyn Timer>,
) -> AppResult<AppServices> {
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    // No total request timeout: a download may stream for hours. Connect and
    // read (idle) timeouts still bound a stalled server.
    let user_agent = format!("RunDrive/{}", app_version());
    let http = rundrive_infrastructure::http::build_client(&user_agent)
        .map_err(|error| AppError::Network(error.to_string()))?;

    let secrets: Arc<dyn SecretStore> = Arc::new(SecretServiceStore::new());
    let accounts: Arc<dyn AccountStore> = Arc::new(JsonAccountStore::new(paths.account_file()));

    let tokens = Arc::new(TokenManager::new(clock.clone()));
    let oauth = Arc::new(OAuthClient::new(
        http.clone(),
        tokens.clone(),
        OAuthConfig::production(),
        secrets.clone(),
        accounts.clone(),
    ));
    let auth: Arc<dyn AuthGateway> = oauth.clone();
    let refresher: Arc<dyn TokenRefresher> = oauth;

    let graph_client = Arc::new(GraphClient::new(http, tokens, refresher, GRAPH_BASE_URL)?);
    let graph: Arc<dyn rundrive_application::GraphGateway> = graph_client.clone();
    let sync_gateway: Arc<dyn SyncGateway> = graph_client;
    let local_files = Arc::new(LocalFiles::new());
    let sync_local: Arc<dyn SyncLocalStore> = local_files.clone();
    let sync = match SqliteSyncStore::open(&paths.sync_state_file()) {
        Ok(store) => {
            let mut engine =
                SyncEngine::new(sync_gateway, Arc::new(store), sync_local, clock.clone())
                    .with_gate(Arc::new(TokioRunGate::new()));
            if let Some(home) =
                directories::UserDirs::new().map(|dirs| dirs.home_dir().to_path_buf())
            {
                engine = engine.with_home_dir(home);
            }
            Some(Arc::new(engine))
        }
        Err(error) => {
            // A corrupt or future-version sync database must not prevent the
            // file browser from starting. The engine stays disabled and can be
            // rebuilt from the next delta run after the database is removed.
            tracing::warn!(%error, "sync engine disabled: could not open the state database");
            None
        }
    };

    let services = AppServices::new(AppDependencies {
        auth,
        graph,
        secrets,
        accounts,
        events: event_sink,
        local_files,
        clock,
        spawner,
        timer,
    })
    .with_updater(Arc::new(GitHubUpdater::new()));
    Ok(match sync {
        Some(sync) => services.with_sync(sync),
        None => services,
    })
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

    fn test_services(paths: &AppPaths) -> AppResult<AppServices> {
        let (sink, _receiver) = event_channel();
        build_services_with_events(paths, sink, Arc::new(NoopSpawner), Arc::new(TokioTimer))
    }

    #[test]
    fn services_wire_with_the_built_in_client() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_roots(dir.path().join("config"), dir.path().join("data"));
        assert!(test_services(&paths).is_ok());
    }

    #[test]
    fn a_broken_sync_database_does_not_brick_the_app() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_roots(dir.path().join("config"), dir.path().join("data"));
        std::fs::create_dir_all(paths.data_dir()).unwrap();
        std::fs::write(paths.sync_state_file(), b"not a sqlite database").unwrap();

        let services = test_services(&paths).expect("the app must start without sync");
        let error = block_on(services.run_sync_once(
            &rundrive_domain::ItemId::new("root").unwrap(),
            &dir.path().join("mirror"),
        ))
        .unwrap_err();
        assert!(matches!(error, AppError::Unsupported(_)), "{error}");
    }

    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(future)
    }

    #[test]
    fn services_require_a_valid_account_store_path() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_roots(dir.path().join("config"), dir.path().join("data"));
        assert!(
            JsonAccountStore::new(paths.account_file())
                .path()
                .ends_with("account.json")
        );
    }
}
