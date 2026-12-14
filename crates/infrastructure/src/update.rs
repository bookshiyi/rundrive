//! In-app updates from the public GitHub release manifest.
//!
//! The updater reads the static `latest.json` published next to each GitHub
//! Release. It deliberately never calls the GitHub API, so checking for updates
//! needs no credentials and no token. The manifest carries a SHA-256 digest for
//! every archive; `self_update` verifies it before replacing the running binary.
//!
//! Update notes are not maintained separately: the manifest's `notes_url`
//! points at that release's page.

use std::time::Duration;

use async_trait::async_trait;
use rundrive_application::{AppResult, InstallOutcome, UpdateGateway, UpdateInfo, UpdateProgress};
use rundrive_domain::AppError;

/// Stable URL served by GitHub for the newest release's manifest.
const DEFAULT_MANIFEST_URL: &str =
    "https://github.com/bookshiyi/rundrive/releases/latest/download/latest.json";

/// Keep manifest checks from hanging on a stalled connection; the user can retry.
const CHECK_TIMEOUT: Duration = Duration::from_secs(15);

/// The release archive is roughly 20 MB, so allow a slow connection to finish.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);

/// Resolves the manifest URL.
///
/// `RUNDRIVE_UPDATE_MANIFEST` can point local development at a test manifest,
/// but only in debug builds or when `RUNDRIVE_UPDATE_DEV` is explicitly set, so
/// a release install cannot be redirected by a stray environment variable.
pub fn manifest_url() -> String {
    let allow_runtime_override = cfg!(debug_assertions) || env_flag("RUNDRIVE_UPDATE_DEV");
    let runtime = std::env::var("RUNDRIVE_UPDATE_MANIFEST").ok();
    resolve_manifest_url(
        runtime.as_deref(),
        option_env!("RUNDRIVE_UPDATE_MANIFEST"),
        allow_runtime_override,
    )
}

fn resolve_manifest_url(
    runtime: Option<&str>,
    compile_time: Option<&str>,
    allow_runtime_override: bool,
) -> String {
    let clean = |value: &str| {
        let value = value.trim();
        (!value.is_empty()).then(|| value.to_string())
    };

    if allow_runtime_override && let Some(url) = runtime.and_then(clean) {
        return url;
    }
    if let Some(url) = compile_time.and_then(clean) {
        return url;
    }
    DEFAULT_MANIFEST_URL.to_string()
}

fn env_flag(name: &str) -> bool {
    matches!(
        std::env::var(name).as_deref(),
        Ok("1") | Ok("true") | Ok("TRUE") | Ok("yes") | Ok("on")
    )
}

/// Checks the manifest and installs the archive for the current target.
///
/// `self_update`'s manifest backend picks the asset by target-triple substring,
/// downloads it, verifies the manifest digest, extracts `rundrive`, and replaces
/// the running executable.
#[derive(Clone, Debug)]
pub struct GitHubUpdater {
    manifest_url: String,
    current_version: String,
    /// Test-only override; production always replaces the running executable.
    bin_install_path: Option<std::path::PathBuf>,
}

impl Default for GitHubUpdater {
    fn default() -> Self {
        Self {
            manifest_url: manifest_url(),
            current_version: env!("CARGO_PKG_VERSION").to_string(),
            bin_install_path: None,
        }
    }
}

impl GitHubUpdater {
    pub fn new() -> Self {
        Self::default()
    }

    /// Constructor for tests and local development; `current_version` is the
    /// version the running binary should compare itself against.
    pub fn with_manifest_url(manifest_url: impl Into<String>, current_version: &str) -> Self {
        Self {
            manifest_url: manifest_url.into(),
            current_version: current_version.to_string(),
            bin_install_path: None,
        }
    }

    #[cfg(test)]
    fn with_install_path(mut self, path: impl Into<std::path::PathBuf>) -> Self {
        self.bin_install_path = Some(path.into());
        self
    }

    fn builder(&self, timeout: Duration) -> self_update::backends::manifest::UpdateBuilder {
        let mut builder = self_update::backends::manifest::Update::configure();
        builder
            .manifest_url(&self.manifest_url)
            .bin_name("rundrive")
            .current_version(&self.current_version)
            .timeout(timeout)
            .unattended();
        if let Some(path) = self.bin_install_path.as_ref() {
            builder.bin_install_path(path);
        }
        builder
    }

    fn check_blocking(&self) -> AppResult<Option<UpdateInfo>> {
        let updater = self
            .builder(CHECK_TIMEOUT)
            .build()
            .map_err(describe_error)?;
        let release = updater.is_update_available().map_err(describe_error)?;
        Ok(release.map(|release| {
            UpdateInfo::new(
                release.version().to_string(),
                (!release.date().is_empty()).then(|| release.date().to_string()),
                release.release_notes_url().map(str::to_string),
            )
        }))
    }

    fn install_blocking(&self, progress: UpdateProgress) -> AppResult<InstallOutcome> {
        let mut builder = self.builder(DOWNLOAD_TIMEOUT);
        builder.progress_callback(move |downloaded, total| progress(downloaded, total));
        let updater = builder.build().map_err(describe_error)?;
        let status = updater.update().map_err(describe_error)?;
        Ok(if status.is_updated() {
            InstallOutcome::Installed
        } else {
            InstallOutcome::UpToDate
        })
    }
}

#[async_trait]
impl UpdateGateway for GitHubUpdater {
    async fn check(&self) -> AppResult<Option<UpdateInfo>> {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.check_blocking())
            .await
            .map_err(join_error)?
    }

    async fn install(&self, progress: UpdateProgress) -> AppResult<InstallOutcome> {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.install_blocking(progress))
            .await
            .map_err(join_error)?
    }

    fn restart(&self) -> AppResult<()> {
        // On success this execs the new binary on Unix (or spawns it and exits
        // on Windows), so only the failure path returns.
        let error = match self_update::restart::restart() {
            Ok(never) => match never {},
            Err(error) => error,
        };
        Err(describe_error(error))
    }
}

fn join_error(error: tokio::task::JoinError) -> AppError {
    AppError::Other(format!("The update task could not run: {error}"))
}

/// Turns transport/install failures into a short, actionable message.
fn describe_error(error: self_update::Error) -> AppError {
    let message = match &error {
        self_update::Error::AppTranslocated { .. } => {
            "RunDrive is running from a quarantined copy. Move it to a normal folder and try again."
                .to_string()
        }
        self_update::Error::InstallPathNotWritable { path, .. } => format!(
            "RunDrive is installed in {}, which this user cannot write to. Reinstall with the same permissions or update manually.",
            path.display()
        ),
        self_update::Error::NotFound { url, .. } => {
            format!("The update download was not found at {url}.")
        }
        self_update::Error::Unauthorized { status, url, .. } => {
            format!("The update download was rejected ({status}) at {url}.")
        }
        self_update::Error::RateLimited { .. } => {
            "GitHub is rate limiting update checks. Try again later.".to_string()
        }
        self_update::Error::HttpStatus { status, url, .. } => {
            format!("The update server returned HTTP {status} for {url}.")
        }
        self_update::Error::NoReleaseFound { target, .. } => match target {
            Some(target) => format!("The release has no package for this platform ({target})."),
            None => "The release manifest does not list a downloadable package.".to_string(),
        },
        self_update::Error::ChecksumMismatch { .. } => {
            "The downloaded update failed its checksum check and was not installed.".to_string()
        }
        self_update::Error::Io(error) => {
            let mut message = format!("The update could not be written: {error}");
            match error.kind() {
                std::io::ErrorKind::PermissionDenied => {
                    message.push_str(" Try reinstalling RunDrive for this user.");
                }
                std::io::ErrorKind::NotFound => {
                    message.push_str(" Check that the RunDrive executable still exists.");
                }
                _ => {}
            }
            message
        }
        _ => error.to_string(),
    };
    AppError::Other(message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const MANIFEST: &str = r#"{
      "schema": 1,
      "releases": [
        {
          "version": "0.2.0",
          "date": "2026-12-14T00:00:00Z",
          "notes_url": "https://github.com/bookshiyi/rundrive/releases/tag/v0.2.0",
          "assets": [
            { "name": "rundrive-x86_64-unknown-linux-gnu.tar.gz", "url": "rundrive-x86_64-unknown-linux-gnu.tar.gz", "digest": "sha256:00" },
            { "name": "rundrive-aarch64-unknown-linux-gnu.tar.gz", "url": "rundrive-aarch64-unknown-linux-gnu.tar.gz", "digest": "sha256:01" }
          ]
        }
      ]
    }"#;

    fn clean(value: &str) -> String {
        value.trim().to_string()
    }

    #[test]
    fn runtime_override_is_only_used_when_allowed() {
        assert_eq!(
            resolve_manifest_url(Some("http://localhost/manifest.json"), None, true),
            "http://localhost/manifest.json"
        );
        assert_eq!(
            resolve_manifest_url(Some("http://localhost/manifest.json"), None, false),
            DEFAULT_MANIFEST_URL
        );
    }

    #[test]
    fn compile_time_manifest_is_used_before_the_default() {
        assert_eq!(
            resolve_manifest_url(None, Some("https://example.test/latest.json"), false),
            "https://example.test/latest.json"
        );
        assert_eq!(
            resolve_manifest_url(Some("   "), None, true),
            DEFAULT_MANIFEST_URL
        );
    }

    #[test]
    fn the_default_is_the_public_github_release_manifest() {
        assert_eq!(
            clean(DEFAULT_MANIFEST_URL),
            "https://github.com/bookshiyi/rundrive/releases/latest/download/latest.json"
        );
    }

    #[test]
    fn manifest_selects_the_linux_asset_for_each_target() {
        let releases = self_update::backends::manifest::parse_manifest(
            MANIFEST,
            "https://example.test/latest.json",
        )
        .expect("manifest should parse");
        let release = releases.first().expect("one release");

        assert_eq!(release.version(), "0.2.0");
        assert_eq!(
            release.release_notes_url(),
            Some("https://github.com/bookshiyi/rundrive/releases/tag/v0.2.0")
        );

        for target in ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"] {
            let asset = release
                .asset_for(target, None)
                .unwrap_or_else(|| panic!("missing asset for {target}"));
            assert_eq!(asset.name(), format!("rundrive-{target}.tar.gz"));
        }
    }

    #[tokio::test]
    async fn check_reports_a_newer_release_from_the_manifest() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/latest.json"))
            .respond_with(ResponseTemplate::new(200).set_body_string(MANIFEST))
            .mount(&server)
            .await;

        let updater =
            GitHubUpdater::with_manifest_url(format!("{}/latest.json", server.uri()), "0.1.0");
        let info = updater
            .check()
            .await
            .expect("check should succeed")
            .expect("a newer release");

        assert_eq!(info.version(), "0.2.0");
        assert_eq!(info.date(), Some("2026-12-14T00:00:00Z"));
        assert_eq!(
            info.notes_url(),
            Some("https://github.com/bookshiyi/rundrive/releases/tag/v0.2.0")
        );
    }

    #[tokio::test]
    async fn check_reports_up_to_date_when_the_manifest_matches() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/latest.json"))
            .respond_with(ResponseTemplate::new(200).set_body_string(MANIFEST))
            .mount(&server)
            .await;

        let updater =
            GitHubUpdater::with_manifest_url(format!("{}/latest.json", server.uri()), "0.2.0");
        assert_eq!(updater.check().await.expect("check should succeed"), None);
    }

    #[tokio::test]
    async fn check_reports_a_missing_manifest_as_an_error() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/latest.json"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;

        let updater =
            GitHubUpdater::with_manifest_url(format!("{}/latest.json", server.uri()), "0.1.0");
        let error = updater.check().await.expect_err("404 must fail");
        assert!(error.to_string().contains("not found"), "{error}");
    }

    fn target_triple() -> String {
        format!("{}-unknown-linux-gnu", std::env::consts::ARCH)
    }

    fn write_archive(path: &std::path::Path, name: &str, payload: &[u8]) {
        let file = std::fs::File::create(path).expect("create archive");
        let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
        let mut builder = tar::Builder::new(encoder);
        let mut header = tar::Header::new_gnu();
        header.set_size(payload.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        builder
            .append_data(&mut header, name, std::io::Cursor::new(payload))
            .expect("append binary");
        builder
            .into_inner()
            .expect("finish tar")
            .finish()
            .expect("finish gzip");
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        use sha2::Digest as _;
        sha2::Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    #[tokio::test]
    async fn install_downloads_verifies_and_replaces_the_binary() {
        use std::sync::atomic::{AtomicU64, Ordering};

        let dir = tempfile::tempdir().expect("tempdir");
        let install_path = dir.path().join("rundrive");
        std::fs::write(&install_path, b"old binary").expect("seed old binary");

        let payload = b"#!/bin/sh\necho updated RunDrive\n";
        let archive_path = dir.path().join("update.tar.gz");
        write_archive(&archive_path, "rundrive", payload);
        let archive_bytes = std::fs::read(&archive_path).expect("read archive");
        let digest = sha256_hex(&archive_bytes);

        let target = target_triple();
        let archive_name = format!("rundrive-{target}.tar.gz");

        let server = MockServer::start().await;
        let manifest = serde_json::json!({
            "schema": 1,
            "releases": [{
                "version": "0.2.0",
                "date": "2026-12-14T00:00:00Z",
                "notes_url": "https://github.com/bookshiyi/rundrive/releases/tag/v0.2.0",
                "assets": [{
                    "name": archive_name,
                    "url": format!("{}/{}", server.uri(), archive_name),
                    "digest": format!("sha256:{digest}"),
                }],
            }],
        })
        .to_string();

        Mock::given(method("GET"))
            .and(path("/latest.json"))
            .respond_with(ResponseTemplate::new(200).set_body_string(manifest))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/{archive_name}")))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(archive_bytes))
            .mount(&server)
            .await;

        let updater =
            GitHubUpdater::with_manifest_url(format!("{}/latest.json", server.uri()), "0.1.0")
                .with_install_path(&install_path);

        let downloaded = Arc::new(AtomicU64::new(0));
        let progress_downloaded = downloaded.clone();
        let progress: UpdateProgress = Arc::new(move |downloaded, _total| {
            progress_downloaded.store(downloaded, Ordering::SeqCst);
        });

        let outcome = updater.install(progress).await.expect("install succeeds");
        assert_eq!(outcome, InstallOutcome::Installed);
        assert_eq!(
            std::fs::read(&install_path).expect("read installed binary"),
            payload
        );
        assert!(downloaded.load(Ordering::SeqCst) > 0);
    }
}
