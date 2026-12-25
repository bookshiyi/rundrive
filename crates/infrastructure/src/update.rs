//! In-app updates from the public GitHub release manifests.
//!
//! The updater reads the static `latest.json` published next to each GitHub
//! Release. Stable builds follow `releases/latest/download/latest.json`; nightly
//! builds follow the rolling `nightly` pre-release tag. It deliberately never
//! calls the GitHub API, so checking for updates needs no credentials and no
//! token. The manifest carries a SHA-256 digest for every archive;
//! `self_update` verifies it before replacing the running binary.
//!
//! Update notes are not maintained separately: the manifest's `notes_url`
//! points at that release's page.

use std::time::Duration;

use async_trait::async_trait;
use rundrive_application::{
    AppResult, InstallOutcome, UpdateChannel, UpdateGateway, UpdateInfo, UpdateProgress,
};
use rundrive_domain::AppError;
use url::Url;

/// Stable manifest: GitHub's `latest` release pointer tracks the newest tagged
/// stable release and ignores pre-releases.
const DEFAULT_STABLE_MANIFEST_URL: &str =
    "https://github.com/bookshiyi/rundrive/releases/latest/download/latest.json";

/// Nightly manifest: a fixed `nightly` pre-release tag whose assets are
/// overwritten by the scheduled workflow, so the URL stays stable.
const DEFAULT_NIGHTLY_MANIFEST_URL: &str =
    "https://github.com/bookshiyi/rundrive/releases/download/nightly/latest.json";

/// Keep manifest checks from hanging on a stalled connection; the user can retry.
const CHECK_TIMEOUT: Duration = Duration::from_secs(15);

/// Bounded total time for one archive download. It is not an idle timeout, so
/// it must be generous enough for a slow link (~20 MB at 200 kbit/s).
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(900);

/// Current binary version.
///
/// Nightly workflows inject `0.1.0-nightly.20261219.42` through
/// `RUNDRIVE_BUILD_VERSION`; ordinary builds fall back to `Cargo.toml`.
pub fn app_version() -> &'static str {
    option_env!("RUNDRIVE_BUILD_VERSION")
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(env!("CARGO_PKG_VERSION"))
}

/// Updates are enabled in release builds; debug builds only opt in explicitly
/// so a development binary does not replace itself by accident.
pub fn updates_enabled() -> bool {
    !cfg!(debug_assertions) || env_flag("RUNDRIVE_UPDATE_DEV")
}

fn env_flag(name: &str) -> bool {
    matches!(
        std::env::var(name).as_deref(),
        Ok("1") | Ok("true") | Ok("TRUE") | Ok("yes") | Ok("on")
    )
}

fn clean(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

fn resolve_manifest_url(
    channel: UpdateChannel,
    runtime_override: Option<&str>,
    compile_time_override: Option<&str>,
    allow_runtime_override: bool,
) -> String {
    if allow_runtime_override && let Some(url) = clean(runtime_override) {
        return url.to_string();
    }
    match channel {
        UpdateChannel::Stable => clean(compile_time_override)
            .unwrap_or(DEFAULT_STABLE_MANIFEST_URL)
            .to_string(),
        UpdateChannel::Nightly => DEFAULT_NIGHTLY_MANIFEST_URL.to_string(),
    }
}

/// Resolves the manifest URL for a channel.
///
/// Runtime `RUNDRIVE_UPDATE_MANIFEST` is accepted only in debug builds; a
/// shipped release build must never be redirectable through its environment.
fn manifest_for_channel(channel: UpdateChannel) -> String {
    let allow_runtime_override = cfg!(debug_assertions);
    let runtime = allow_runtime_override
        .then(|| std::env::var("RUNDRIVE_UPDATE_MANIFEST").ok())
        .flatten();
    resolve_manifest_url(
        channel,
        runtime.as_deref(),
        option_env!("RUNDRIVE_UPDATE_MANIFEST"),
        allow_runtime_override,
    )
}

/// Ordinary updates only prompt when the version is newer. Channel switches
/// may lower the version (nightly → stable), so they prompt on manual checks.
fn should_prompt_update(
    is_update: bool,
    target: UpdateChannel,
    build: UpdateChannel,
    manual: bool,
) -> bool {
    is_update || (manual && target != build)
}

/// Checks the manifest and installs the archive for the current target.
///
/// `self_update`'s manifest backend picks the asset by target-triple substring,
/// downloads it, verifies the manifest digest, extracts `rundrive`, and replaces
/// the running executable.
#[derive(Clone, Debug)]
pub struct GitHubUpdater {
    /// Test-only fixed manifest URL; production resolves per channel.
    manifest_override: Option<String>,
    current_version: String,
    /// Test-only override; production always replaces the running executable.
    bin_install_path: Option<std::path::PathBuf>,
}

impl Default for GitHubUpdater {
    fn default() -> Self {
        Self {
            manifest_override: None,
            current_version: app_version().to_string(),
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
            manifest_override: Some(manifest_url.into()),
            current_version: current_version.to_string(),
            bin_install_path: None,
        }
    }

    #[cfg(test)]
    fn with_install_path(mut self, path: impl Into<std::path::PathBuf>) -> Self {
        self.bin_install_path = Some(path.into());
        self
    }

    fn manifest_for(&self, channel: UpdateChannel) -> String {
        match self.manifest_override.as_ref() {
            Some(url) => url.clone(),
            None => manifest_for_channel(channel),
        }
    }

    fn builder(
        &self,
        manifest_url: &str,
        timeout: Duration,
    ) -> self_update::backends::manifest::UpdateBuilder {
        let mut builder = self_update::backends::manifest::Update::configure();
        builder
            .manifest_url(manifest_url)
            .bin_name("rundrive")
            .current_version(&self.current_version)
            .timeout(timeout)
            .unattended();
        if let Some(path) = self.bin_install_path.as_ref() {
            builder.bin_install_path(path);
        }
        builder
    }

    fn build_channel(&self) -> UpdateChannel {
        UpdateChannel::from_version(&self.current_version)
    }

    fn allow_local_http(&self) -> bool {
        self.manifest_override.is_some() || cfg!(debug_assertions)
    }

    fn validate_release(
        &self,
        release: &self_update::Release,
        channel: UpdateChannel,
        manifest_url: &str,
    ) -> AppResult<()> {
        if UpdateChannel::from_version(release.version()) != channel {
            return Err(AppError::Protocol(format!(
                "The update manifest returned version {}, which does not belong to the {} channel.",
                release.version(),
                channel.key()
            )));
        }
        let target = self_update::get_target();
        let asset = release.asset_for(target, None).ok_or_else(|| {
            AppError::Protocol(format!(
                "The update manifest has no asset for this platform ({target})."
            ))
        })?;
        validate_digest(asset.digest())?;
        let asset_url = resolve_asset_url(manifest_url, asset.download_url())?;
        validate_download_url(&asset_url, self.allow_local_http())?;
        if let Some(notes_url) = release.release_notes_url() {
            validate_notes_url(notes_url)?;
        }
        Ok(())
    }

    fn check_blocking(
        &self,
        channel: UpdateChannel,
        manual: bool,
    ) -> AppResult<Option<UpdateInfo>> {
        let manifest_url = self.manifest_for(channel);
        validate_manifest_url(&manifest_url, self.allow_local_http())?;
        let updater = self
            .builder(&manifest_url, CHECK_TIMEOUT)
            .build()
            .map_err(describe_error)?;

        // Read the latest release first instead of only is_update_available():
        // a cross-channel switch can be a downgrade and still needs to show the
        // target version.
        let releases = updater.get_latest_release().map_err(describe_error)?;
        let release = releases.latest().ok_or_else(|| {
            AppError::Protocol("The update manifest lists no release.".to_string())
        })?;
        self.validate_release(release, channel, &manifest_url)?;
        let version = release.version();

        let is_update = releases.is_update_available().map_err(describe_error)?;
        if !should_prompt_update(is_update, channel, self.build_channel(), manual) {
            return Ok(None);
        }

        Ok(Some(UpdateInfo::new(
            channel,
            version.to_string(),
            (!release.date().is_empty()).then(|| release.date().to_string()),
            release.release_notes_url().map(str::to_string),
        )))
    }

    fn install_blocking(
        &self,
        channel: UpdateChannel,
        version: &str,
        progress: UpdateProgress,
    ) -> AppResult<InstallOutcome> {
        let manifest_url = self.manifest_for(channel);
        validate_manifest_url(&manifest_url, self.allow_local_http())?;
        let mut builder = self.builder(&manifest_url, DOWNLOAD_TIMEOUT);
        // Install exactly the release the user confirmed; channel switches may
        // target a lower version than the installed build.
        builder.release_tag(version);
        builder.progress_callback(move |downloaded, total| progress(downloaded, total));
        let updater = builder.build().map_err(describe_error)?;
        let releases = updater.get_latest_release().map_err(describe_error)?;
        let release = releases
            .all()
            .iter()
            .find(|release| release.version() == version)
            .ok_or_else(|| {
                AppError::Protocol(format!(
                    "The update manifest no longer lists version {version}."
                ))
            })?;
        self.validate_release(release, channel, &manifest_url)?;
        let status = updater.update().map_err(describe_error)?;
        Ok(if status.is_updated() {
            InstallOutcome::Installed
        } else {
            InstallOutcome::UpToDate
        })
    }
}

fn is_loopback(host: Option<&str>) -> bool {
    matches!(host, Some("127.0.0.1" | "localhost" | "::1" | "[::1]"))
}

fn validate_manifest_url(raw: &str, allow_local_http: bool) -> AppResult<()> {
    let url = Url::parse(raw)
        .map_err(|_| AppError::Protocol("the update manifest URL is not valid".to_string()))?;
    let no_credentials = url.username().is_empty() && url.password().is_none();
    let scheme_ok = url.scheme() == "https"
        || (allow_local_http && url.scheme() == "http" && is_loopback(url.host_str()));
    if no_credentials && url.host_str().is_some() && scheme_ok {
        Ok(())
    } else {
        Err(AppError::Protocol(
            "the update manifest URL must use HTTPS without credentials".to_string(),
        ))
    }
}

fn resolve_asset_url(manifest_url: &str, asset_url: &str) -> AppResult<String> {
    let absolute = Url::parse(asset_url)
        .ok()
        .or_else(|| Url::parse(manifest_url).ok()?.join(asset_url).ok())
        .ok_or_else(|| AppError::Protocol("the update asset URL is not a valid URL".to_string()))?;
    Ok(absolute.to_string())
}

fn validate_download_url(raw: &str, allow_local_http: bool) -> AppResult<()> {
    let url = Url::parse(raw)
        .map_err(|_| AppError::Protocol("the update asset URL is not valid".to_string()))?;
    let no_credentials = url.username().is_empty() && url.password().is_none();
    let scheme_ok = url.scheme() == "https"
        || (allow_local_http && url.scheme() == "http" && is_loopback(url.host_str()));
    if no_credentials && url.host_str().is_some() && scheme_ok {
        Ok(())
    } else {
        Err(AppError::Protocol(
            "the update asset URL must use HTTPS without credentials".to_string(),
        ))
    }
}

fn validate_notes_url(raw: &str) -> AppResult<()> {
    let url = Url::parse(raw)
        .map_err(|_| AppError::Protocol("the release notes URL is not valid".to_string()))?;
    let no_credentials = url.username().is_empty() && url.password().is_none();
    if url.scheme() == "https" && url.host_str().is_some() && no_credentials {
        Ok(())
    } else {
        Err(AppError::Protocol(
            "the release notes URL must use HTTPS without credentials".to_string(),
        ))
    }
}

fn validate_digest(digest: Option<&str>) -> AppResult<()> {
    let Some(digest) = digest else {
        return Err(AppError::Protocol(
            "the update manifest asset has no SHA-256 digest".to_string(),
        ));
    };
    let Some(hex) = digest.strip_prefix("sha256:") else {
        return Err(AppError::Protocol(
            "the update manifest asset digest is not SHA-256".to_string(),
        ));
    };
    if hex.len() != 64 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(AppError::Protocol(
            "the update manifest asset digest is malformed".to_string(),
        ));
    }
    Ok(())
}

#[async_trait]
impl UpdateGateway for GitHubUpdater {
    async fn check(&self, channel: UpdateChannel, manual: bool) -> AppResult<Option<UpdateInfo>> {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.check_blocking(channel, manual))
            .await
            .map_err(join_error)?
    }

    async fn install(
        &self,
        channel: UpdateChannel,
        version: &str,
        progress: UpdateProgress,
    ) -> AppResult<InstallOutcome> {
        let this = self.clone();
        let version = version.to_string();
        tokio::task::spawn_blocking(move || this.install_blocking(channel, &version, progress))
            .await
            .map_err(join_error)?
    }

    fn restart(&self) -> AppResult<()> {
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
            { "name": "rundrive-x86_64-unknown-linux-gnu.tar.gz", "url": "rundrive-x86_64-unknown-linux-gnu.tar.gz", "digest": "sha256:0000000000000000000000000000000000000000000000000000000000000000" },
            { "name": "rundrive-aarch64-unknown-linux-gnu.tar.gz", "url": "rundrive-aarch64-unknown-linux-gnu.tar.gz", "digest": "sha256:1111111111111111111111111111111111111111111111111111111111111111" }
          ]
        }
      ]
    }"#;

    const NIGHTLY_MANIFEST: &str = r#"{
      "schema": 1,
      "releases": [
        {
          "version": "0.2.6-nightly.20261218.7",
          "date": "2026-12-18T00:00:00Z",
          "notes_url": "https://github.com/bookshiyi/rundrive/releases/tag/nightly",
          "assets": [
            { "name": "rundrive-x86_64-unknown-linux-gnu.tar.gz", "url": "rundrive-x86_64-unknown-linux-gnu.tar.gz", "digest": "sha256:0000000000000000000000000000000000000000000000000000000000000000" },
            { "name": "rundrive-aarch64-unknown-linux-gnu.tar.gz", "url": "rundrive-aarch64-unknown-linux-gnu.tar.gz", "digest": "sha256:1111111111111111111111111111111111111111111111111111111111111111" }
          ]
        }
      ]
    }"#;

    #[test]
    fn update_urls_and_digests_enforce_https_and_sha256() {
        assert!(validate_manifest_url("https://github.com/a/b/latest.json", false).is_ok());
        assert!(validate_manifest_url("http://github.com/a/b/latest.json", false).is_err());
        assert!(validate_manifest_url("http://127.0.0.1:1/latest.json", true).is_ok());
        assert!(validate_manifest_url("https://user:pass@github.com/latest.json", false).is_err());
        assert!(validate_download_url("https://example.com/app.tar.gz", false).is_ok());
        assert!(validate_download_url("http://example.com/app.tar.gz", false).is_err());
        assert!(validate_notes_url("https://github.com/a/b/releases/tag/v1").is_ok());
        assert!(validate_notes_url("file:///tmp/notes").is_err());
        assert!(validate_digest(Some(&format!("sha256:{}", "a".repeat(64)))).is_ok());
        assert!(validate_digest(None).is_err());
        assert!(validate_digest(Some("sha256:00")).is_err());
        assert!(validate_digest(Some("md5:abcd")).is_err());
    }

    #[tokio::test]
    async fn check_rejects_a_manifest_asset_without_a_digest() {
        let server = MockServer::start().await;
        let manifest = MANIFEST
            .replace(
                "\"digest\": \"sha256:0000000000000000000000000000000000000000000000000000000000000000\"",
                "\"digest\": null",
            )
            .replace(
                "\"digest\": \"sha256:1111111111111111111111111111111111111111111111111111111111111111\"",
                "\"digest\": null",
            );
        Mock::given(method("GET"))
            .and(path("/latest.json"))
            .respond_with(ResponseTemplate::new(200).set_body_string(manifest))
            .mount(&server)
            .await;
        let updater =
            GitHubUpdater::with_manifest_url(format!("{}/latest.json", server.uri()), "0.1.0");
        let error = updater
            .check(UpdateChannel::Stable, true)
            .await
            .expect_err("an asset without a digest must be rejected");
        assert!(error.to_string().contains("digest"), "{error}");
    }

    #[tokio::test]
    async fn install_rejects_a_manifest_asset_without_a_digest_before_replacing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let install_path = dir.path().join("rundrive");
        std::fs::write(&install_path, b"old binary").expect("seed old binary");
        let server = MockServer::start().await;
        let target = target_triple();
        let manifest = serde_json::json!({
            "schema": 1,
            "releases": [{
                "version": "0.2.0",
                "date": "2026-12-14T00:00:00Z",
                "notes_url": "https://github.com/bookshiyi/rundrive/releases/tag/v0.2.0",
                "assets": [{
                    "name": format!("rundrive-{target}.tar.gz"),
                    "url": format!("{}/rundrive-{target}.tar.gz", server.uri()),
                }],
            }],
        })
        .to_string();
        Mock::given(method("GET"))
            .and(path("/latest.json"))
            .respond_with(ResponseTemplate::new(200).set_body_string(manifest))
            .mount(&server)
            .await;
        let updater =
            GitHubUpdater::with_manifest_url(format!("{}/latest.json", server.uri()), "0.1.0")
                .with_install_path(&install_path);
        let progress: UpdateProgress = Arc::new(|_, _| {});
        let error = updater
            .install(UpdateChannel::Stable, "0.2.0", progress)
            .await
            .expect_err("install must refuse an asset without a digest");
        assert!(error.to_string().contains("digest"), "{error}");
        assert_eq!(std::fs::read(&install_path).unwrap(), b"old binary");
    }

    #[test]
    fn each_channel_has_its_own_manifest() {
        assert_eq!(
            resolve_manifest_url(UpdateChannel::Stable, None, None, true),
            DEFAULT_STABLE_MANIFEST_URL
        );
        assert_eq!(
            resolve_manifest_url(UpdateChannel::Nightly, None, None, true),
            DEFAULT_NIGHTLY_MANIFEST_URL
        );
        assert_eq!(
            resolve_manifest_url(
                UpdateChannel::Stable,
                Some("  http://localhost/manifest.json  "),
                None,
                true
            ),
            "http://localhost/manifest.json"
        );
    }

    #[test]
    fn runtime_override_is_only_used_when_allowed() {
        assert_eq!(
            resolve_manifest_url(
                UpdateChannel::Stable,
                Some("http://localhost/manifest.json"),
                None,
                true
            ),
            "http://localhost/manifest.json"
        );
        assert_eq!(
            resolve_manifest_url(
                UpdateChannel::Stable,
                Some("http://localhost/manifest.json"),
                None,
                false
            ),
            DEFAULT_STABLE_MANIFEST_URL
        );
    }

    #[test]
    fn compile_time_manifest_is_used_before_the_default() {
        assert_eq!(
            resolve_manifest_url(
                UpdateChannel::Stable,
                None,
                Some("https://example.test/latest.json"),
                false
            ),
            "https://example.test/latest.json"
        );
        // Nightly always uses the fixed rolling tag unless a dev runtime
        // override is active.
        assert_eq!(
            resolve_manifest_url(
                UpdateChannel::Nightly,
                None,
                Some("https://example.test/latest.json"),
                false
            ),
            DEFAULT_NIGHTLY_MANIFEST_URL
        );
        assert_eq!(
            resolve_manifest_url(UpdateChannel::Stable, Some("   "), None, true),
            DEFAULT_STABLE_MANIFEST_URL
        );
    }

    #[test]
    fn the_defaults_are_the_public_github_manifests() {
        assert_eq!(
            DEFAULT_STABLE_MANIFEST_URL.trim(),
            "https://github.com/bookshiyi/rundrive/releases/latest/download/latest.json"
        );
        assert_eq!(
            DEFAULT_NIGHTLY_MANIFEST_URL.trim(),
            "https://github.com/bookshiyi/rundrive/releases/download/nightly/latest.json"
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

    #[test]
    fn nightly_versions_sort_below_stable_but_increase_daily() {
        use self_update::version::bump_is_greater;

        assert!(!bump_is_greater("0.2.6", "0.2.6-nightly.20261218.7").unwrap());
        assert!(bump_is_greater("0.2.6-nightly.20261217.1", "0.2.6-nightly.20261218.7").unwrap());
    }

    #[test]
    fn only_prompt_auto_checks_for_upgrades() {
        use UpdateChannel::{Nightly, Stable};

        for manual in [false, true] {
            assert!(should_prompt_update(true, Stable, Stable, manual));
            assert!(!should_prompt_update(false, Stable, Stable, manual));
            assert!(should_prompt_update(true, Nightly, Nightly, manual));
            assert!(!should_prompt_update(false, Nightly, Nightly, manual));
        }

        assert!(should_prompt_update(true, Nightly, Stable, false));
        assert!(should_prompt_update(true, Stable, Nightly, false));

        assert!(should_prompt_update(false, Stable, Nightly, true));
        assert!(should_prompt_update(false, Nightly, Stable, true));
        assert!(!should_prompt_update(false, Stable, Nightly, false));
        assert!(!should_prompt_update(false, Nightly, Stable, false));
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
            .check(UpdateChannel::Stable, false)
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
        assert_eq!(
            updater
                .check(UpdateChannel::Stable, true)
                .await
                .expect("check should succeed"),
            None
        );
    }

    #[tokio::test]
    async fn check_rejects_a_manifest_from_the_wrong_channel() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/nightly.json"))
            .respond_with(ResponseTemplate::new(200).set_body_string(MANIFEST))
            .mount(&server)
            .await;

        let updater =
            GitHubUpdater::with_manifest_url(format!("{}/nightly.json", server.uri()), "0.1.0");
        let error = updater
            .check(UpdateChannel::Nightly, true)
            .await
            .expect_err("stable manifest must not be accepted for nightly");
        assert!(error.to_string().contains("does not belong"), "{error}");
    }

    #[tokio::test]
    async fn switching_channels_prompts_even_when_the_version_is_lower() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/nightly.json"))
            .respond_with(ResponseTemplate::new(200).set_body_string(NIGHTLY_MANIFEST))
            .mount(&server)
            .await;

        let updater =
            GitHubUpdater::with_manifest_url(format!("{}/nightly.json", server.uri()), "0.2.6");
        assert_eq!(
            updater
                .check(UpdateChannel::Nightly, false)
                .await
                .expect("automatic check"),
            None
        );
        let info = updater
            .check(UpdateChannel::Nightly, true)
            .await
            .expect("manual switch check")
            .expect("switch candidate");
        assert_eq!(info.version(), "0.2.6-nightly.20261218.7");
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
        let error = updater
            .check(UpdateChannel::Stable, true)
            .await
            .expect_err("404 must fail");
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

        let outcome = updater
            .install(UpdateChannel::Stable, "0.2.0", progress)
            .await
            .expect("install succeeds");
        assert_eq!(outcome, InstallOutcome::Installed);
        assert_eq!(
            std::fs::read(&install_path).expect("read installed binary"),
            payload
        );
        assert!(downloaded.load(Ordering::SeqCst) > 0);
    }
}
