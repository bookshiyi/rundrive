use std::path::Path;

use thiserror::Error;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, fmt};

#[derive(Debug, Error)]
pub enum LoggingError {
    #[error("could not create the log directory: {0}")]
    Directory(String),

    #[error("could not open the log file: {0}")]
    Appender(String),

    #[error("could not initialise tracing: {0}")]
    Init(String),
}

/// Keeps the non-blocking file writer alive for the process lifetime.
pub struct LoggingGuard {
    _file_guard: tracing_appender::non_blocking::WorkerGuard,
}

/// Initialises tracing to stderr and a daily file under `logs_dir`.
///
/// Tokens, authorization codes, and full download URLs must never be logged;
/// this function only controls the sinks and filter.
pub fn init(logs_dir: &Path, verbose: bool) -> Result<LoggingGuard, LoggingError> {
    std::fs::create_dir_all(logs_dir)
        .map_err(|error| LoggingError::Directory(error.to_string()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(logs_dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|error| LoggingError::Directory(error.to_string()))?;
    }
    let file_appender = tracing_appender::rolling::RollingFileAppender::builder()
        .rotation(tracing_appender::rolling::Rotation::DAILY)
        .filename_prefix("rundrive.log")
        .max_log_files(7)
        .build(logs_dir)
        .map_err(|error| LoggingError::Appender(error.to_string()))?;
    let (non_blocking, file_guard) = tracing_appender::non_blocking(file_appender);

    let default_filter = if verbose {
        "info,rundrive=debug,rundrive_application=debug,rundrive_domain=debug,rundrive_infrastructure=debug,rundrive_ui=debug"
    } else {
        "info,rundrive=info,rundrive_infrastructure=info"
    };
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_filter));

    tracing_subscriber::registry()
        .with(filter)
        .with(
            fmt::layer()
                .with_writer(non_blocking)
                .with_ansi(false)
                .with_target(true),
        )
        .with(fmt::layer().with_writer(std::io::stderr).with_target(true))
        .try_init()
        .map_err(|error| LoggingError::Init(error.to_string()))?;

    Ok(LoggingGuard {
        _file_guard: file_guard,
    })
}
