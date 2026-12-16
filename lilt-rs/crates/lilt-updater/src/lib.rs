//! Ed25519-verified GitHub Releases self-updater for Lilt.

pub mod crypto;
pub mod install;
pub mod manifest;
pub mod power;

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ed25519_dalek::VerifyingKey;
use lilt_core::{LiltError, Result, UpdateProgress, UpdateRelease, UpdaterService};
use parking_lot::Mutex;
use tempfile::TempDir;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::crypto::{parse_public_key, parse_sha256sums, verify_bytes, DEFAULT_PUBLIC_KEY_BASE64};
use crate::install::{
    clean_update_leftovers, install_verified_artifact, refresh_uninstall_entry,
    relaunch_executable, stream_download_verified, validate_update_url, verify_downloaded_artifact,
};
use crate::manifest::{is_newer_version, plain_update_notes, GitHubRelease, UpdateManifest};
use crate::power::PowerResumeWatcher;

pub const DEFAULT_GITHUB_REPO: &str = "Amamiya23/Lilt";
pub const DEFAULT_APP_IDENTIFIER: &str = "dev.amamiya.qqmusic";
pub const INITIAL_CHECK_DELAY: Duration = Duration::from_secs(10);
pub const PERIODIC_CHECK_INTERVAL: Duration = Duration::from_secs(3600);

/// Configuration for `GithubUpdater`.
#[derive(Debug, Clone)]
pub struct UpdaterConfig {
    pub github_repo: String,
    pub app_identifier: String,
    pub public_key_base64: String,
    pub current_version: String,
    pub target: String,
    /// Optional override for API base URL (e.g. `http://127.0.0.1:<port>` in mock tests).
    pub api_base_url: String,
    /// Optional override for release download base URL (otherwise uses GitHub asset URLs).
    pub download_base_url: Option<String>,
    /// Installation directory to replace. Defaults to current executable's parent directory.
    pub install_dir: Option<PathBuf>,
    /// Executable path to relaunch after update. Defaults to `std::env::current_exe()`.
    pub executable_path: Option<PathBuf>,
    /// Allow updates in debug builds (used in tests); production checks `enabled` + directory writability.
    pub allow_dev: bool,
    /// Include GitHub prereleases when resolving latest release.
    pub include_prereleases: bool,
}

impl Default for UpdaterConfig {
    fn default() -> Self {
        Self {
            github_repo: DEFAULT_GITHUB_REPO.to_string(),
            app_identifier: DEFAULT_APP_IDENTIFIER.to_string(),
            public_key_base64: DEFAULT_PUBLIC_KEY_BASE64.to_string(),
            current_version: env!("CARGO_PKG_VERSION").to_string(),
            target: default_windows_target().to_string(),
            api_base_url: "https://api.github.com".to_string(),
            download_base_url: None,
            install_dir: None,
            executable_path: None,
            allow_dev: false,
            include_prereleases: false,
        }
    }
}

/// Returns the MyGo-compatible Windows target triple name (`windows-amd64` or `windows-arm64`).
pub fn default_windows_target() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "windows-arm64"
    } else {
        "windows-amd64"
    }
}

#[derive(Debug, Clone, Default)]
struct PendingSignatureMeta {
    signature2_by_url: BTreeMap<String, String>,
}

/// Production self-updater implementing `lilt_core::UpdaterService`.
pub struct GithubUpdater {
    config: UpdaterConfig,
    client: reqwest::Client,
    verifying_key: VerifyingKey,
    pending_meta: Mutex<PendingSignatureMeta>,
}

impl GithubUpdater {
    /// Creates a new updater using a custom `reqwest::Client` (e.g. proxy-aware client from `lilt-network`).
    pub fn new(config: UpdaterConfig, client: reqwest::Client) -> Result<Self> {
        let verifying_key = parse_public_key(&config.public_key_base64)?;
        Ok(Self {
            config,
            client,
            verifying_key,
            pending_meta: Mutex::new(PendingSignatureMeta::default()),
        })
    }

    /// Creates an updater with a proxy-aware `reqwest::Client` (`lilt-network`) configured
    /// with an ASCII `User-Agent` and an HTTPS-only redirect policy (loopback HTTP allowed for tests).
    pub fn with_default_client(config: UpdaterConfig) -> Result<Self> {
        let resolver = lilt_network::default_resolver();
        let proxy = reqwest::Proxy::custom(move |url| match resolver.resolve_url(url) {
            Ok(found) => found,
            Err(err) => {
                warn!(error = %err, "ignoring invalid proxy configuration");
                None
            }
        });
        let redirect = reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 10 {
                return attempt.error("too many redirects");
            }
            if validate_update_url(attempt.url().as_str()).is_err() {
                return attempt.error("refusing redirect to non-HTTPS URL");
            }
            attempt.follow()
        });
        let client = reqwest::Client::builder()
            .user_agent("mygo-updater")
            .connect_timeout(Duration::from_secs(15))
            .redirect(redirect)
            .proxy(proxy)
            .build()
            .map_err(|e| LiltError::Network(format!("failed building HTTP client: {e}")))?;
        Self::new(config, client)
    }

    /// Removes `.old-*` leftovers left by previous self-replacing updates.
    pub fn clean_leftovers(&self) {
        if let Some(dir) = self.resolved_install_dir() {
            clean_update_leftovers(&dir);
        }
    }

    fn resolved_install_dir(&self) -> Option<PathBuf> {
        if let Some(dir) = &self.config.install_dir {
            return Some(dir.clone());
        }
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(PathBuf::from))
    }

    fn resolved_exe_path(&self) -> Result<PathBuf> {
        if let Some(exe) = &self.config.executable_path {
            return Ok(exe.clone());
        }
        std::env::current_exe().map_err(LiltError::Io)
    }

    async fn fetch_text(&self, raw_url: &str) -> Result<String> {
        let url = validate_update_url(raw_url)?;
        let resp = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|e| LiltError::Network(format!("request to {raw_url} failed: {e}")))?
            .error_for_status()
            .map_err(|e| LiltError::Network(format!("HTTP error from {raw_url}: {e}")))?;
        resp.text()
            .await
            .map_err(|e| LiltError::Network(format!("reading body from {raw_url} failed: {e}")))
    }

    async fn fetch_json<T: serde::de::DeserializeOwned>(&self, raw_url: &str) -> Result<T> {
        let body = self.fetch_text(raw_url).await?;
        serde_json::from_str(&body).map_err(LiltError::Json)
    }

    async fn fetch_latest_github_release(&self) -> Result<Option<GitHubRelease>> {
        let api_base = self.config.api_base_url.trim_end_matches('/');
        if !self.config.include_prereleases {
            let latest_url = format!("{api_base}/repos/{}/releases/latest", self.config.github_repo);
            let rel: GitHubRelease = self.fetch_json(&latest_url).await?;
            if rel.draft || rel.prerelease {
                return Ok(None);
            }
            return Ok(Some(rel));
        }

        let list_url = format!(
            "{api_base}/repos/{}/releases?per_page=20&page=1",
            self.config.github_repo
        );
        let releases: Vec<GitHubRelease> = self.fetch_json(&list_url).await?;
        let best = releases
            .into_iter()
            .filter(|r| !r.draft)
            .max_by(|a, b| {
                crate::manifest::compare_versions(&a.tag_name, &b.tag_name)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
        Ok(best)
    }

    async fn verify_optional_sha256sums(
        &self,
        release: &GitHubRelease,
    ) -> Result<BTreeMap<String, String>> {
        let sums_asset = release.assets.iter().find(|a| a.name == "SHA256SUMS");
        let Some(sums_asset) = sums_asset else {
            return Ok(BTreeMap::new());
        };
        let sums_body = self.fetch_text(&sums_asset.browser_download_url).await?;
        if let Some(sig_asset) = release.assets.iter().find(|a| a.name == "SHA256SUMS.sig") {
            let sig_b64 = self.fetch_text(&sig_asset.browser_download_url).await?;
            verify_bytes(&self.verifying_key, sums_body.as_bytes(), &sig_b64)?;
        }
        Ok(parse_sha256sums(&sums_body))
    }

    async fn check_via_manifest_asset(
        &self,
        release: &GitHubRelease,
        manifest_url: &str,
        sums: &BTreeMap<String, String>,
    ) -> Result<Option<UpdateRelease>> {
        let manifest: UpdateManifest = self.fetch_json(manifest_url).await?;
        if manifest.version.is_empty() || manifest.url.is_empty() {
            return Err(LiltError::Update("incomplete update manifest".into()));
        }
        if !is_newer_version(&manifest.version, &self.config.current_version)? {
            return Ok(None);
        }
        if manifest.signature2.is_empty() && manifest.signature.is_empty() {
            return Err(LiltError::Update(format!(
                "manifest for {} lacks Ed25519 signature",
                manifest.version
            )));
        }

        let asset_name = reqwest::Url::parse(&manifest.url)
            .ok()
            .and_then(|u| u.path_segments().and_then(|mut s| s.next_back()).map(str::to_string))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("lilt-{}-{}.zip", manifest.version, self.config.target));

        let sha256_hex = sums.get(&asset_name).cloned().unwrap_or_default();
        let published_at = manifest.parsed_date().or_else(|| {
            release
                .published_at
                .as_deref()
                .and_then(|s| DateTime_parse_opt(s))
        });

        let sig_for_dto = if !manifest.signature2.is_empty() {
            manifest.signature2.clone()
        } else {
            manifest.signature.clone()
        };
        if !manifest.signature2.is_empty() {
            self.pending_meta
                .lock()
                .signature2_by_url
                .insert(manifest.url.clone(), manifest.signature2.clone());
        }

        let raw_notes = manifest.notes_since(&self.config.current_version);
        let notes = plain_update_notes(&raw_notes);

        Ok(Some(UpdateRelease {
            version: manifest.version,
            notes,
            published_at,
            asset_name,
            download_url: manifest.url,
            sha256_hex,
            signature_base64: sig_for_dto,
            size_bytes: manifest.size,
        }))
    }
}

#[allow(non_snake_case)]
fn DateTime_parse_opt(s: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|d| d.with_timezone(&chrono::Utc))
}

#[async_trait]
impl UpdaterService for GithubUpdater {
    fn enabled(&self) -> bool {
        if !self.config.allow_dev && cfg!(debug_assertions) {
            return false;
        }
        let Some(dir) = self.resolved_install_dir() else {
            return false;
        };
        match TempDir::new_in(&dir) {
            Ok(probe) => {
                drop(probe);
                true
            }
            Err(_) => false,
        }
    }

    async fn check(&self) -> Result<Option<UpdateRelease>> {
        if !self.enabled() {
            return Err(LiltError::Update(
                "updates are disabled for this build or install location is not writable".into(),
            ));
        }

        if let Some(base) = &self.config.download_base_url {
            let base = base.trim_end_matches('/');
            let manifest_name = format!("update-{}.json", self.config.target);
            let manifest_url = format!("{base}/{manifest_name}");
            let sums = match self.fetch_text(&format!("{base}/SHA256SUMS")).await {
                Ok(text) => {
                    if let Ok(sig) = self.fetch_text(&format!("{base}/SHA256SUMS.sig")).await {
                        verify_bytes(&self.verifying_key, text.as_bytes(), &sig)?;
                    }
                    parse_sha256sums(&text)
                }
                Err(_) => BTreeMap::new(),
            };
            let dummy_release = GitHubRelease::default();
            return self
                .check_via_manifest_asset(&dummy_release, &manifest_url, &sums)
                .await;
        }

        let Some(gh_release) = self.fetch_latest_github_release().await? else {
            return Ok(None);
        };
        let sums = self.verify_optional_sha256sums(&gh_release).await?;

        let manifest_name = format!("update-{}.json", self.config.target);
        if let Some(manifest_asset) = gh_release.assets.iter().find(|a| a.name == manifest_name) {
            return self
                .check_via_manifest_asset(&gh_release, &manifest_asset.browser_download_url, &sums)
                .await;
        }

        // Fallback: direct archive/installer asset + SHA256SUMS + <asset>.sig
        if !is_newer_version(&gh_release.tag_name, &self.config.current_version)? {
            return Ok(None);
        }
        let arch = if self.config.target.ends_with("arm64") {
            "arm64"
        } else {
            "amd64"
        };
        let preferred_names = [
            format!("lilt-{}-{}.zip", crate::manifest::strip_v(&gh_release.tag_name), self.config.target),
            format!("lilt-setup-{}-{arch}.exe", crate::manifest::strip_v(&gh_release.tag_name)),
        ];
        let asset = preferred_names
            .iter()
            .find_map(|name| gh_release.assets.iter().find(|a| &a.name == name))
            .ok_or_else(|| {
                LiltError::Update(format!(
                    "no Windows update asset found in release {}",
                    gh_release.tag_name
                ))
            })?;

        let sha256_hex = sums
            .get(&asset.name)
            .cloned()
            .ok_or_else(|| LiltError::Update(format!("SHA256SUMS missing entry for {}", asset.name)))?;
        let sig_asset = gh_release
            .assets
            .iter()
            .find(|a| a.name == format!("{}.sig", asset.name))
            .ok_or_else(|| LiltError::Update(format!("missing {}.sig in release", asset.name)))?;
        let signature_base64 = self.fetch_text(&sig_asset.browser_download_url).await?;

        Ok(Some(UpdateRelease {
            version: crate::manifest::strip_v(&gh_release.tag_name).to_string(),
            notes: plain_update_notes(&gh_release.body),
            published_at: gh_release
                .published_at
                .as_deref()
                .and_then(DateTime_parse_opt),
            asset_name: asset.name.clone(),
            download_url: asset.browser_download_url.clone(),
            sha256_hex,
            signature_base64: signature_base64.trim().to_string(),
            size_bytes: asset.size,
        }))
    }

    async fn download_and_install(
        &self,
        release: &UpdateRelease,
        on_progress: Arc<dyn Fn(UpdateProgress) + Send + Sync>,
    ) -> Result<()> {
        let install_dir = self
            .resolved_install_dir()
            .ok_or_else(|| LiltError::Update("unable to determine install directory".into()))?;
        fs::create_dir_all(&install_dir)?;

        let work = TempDir::new_in(&install_dir)
            .or_else(|_| TempDir::new())
            .map_err(LiltError::Io)?;
        let artifact_path = work.path().join(&release.asset_name);

        let (_bytes, digest) = stream_download_verified(
            &self.client,
            &release.download_url,
            release.size_bytes,
            &artifact_path,
            &on_progress,
        )
        .await?;

        let sig2 = self
            .pending_meta
            .lock()
            .signature2_by_url
            .get(&release.download_url)
            .cloned();

        verify_downloaded_artifact(
            &self.verifying_key,
            &self.config.app_identifier,
            &self.config.target,
            release,
            &digest,
            sig2.as_deref(),
        )?;

        let running_exe_name = self
            .resolved_exe_path()
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()));

        install_verified_artifact(
            &artifact_path,
            &release.asset_name,
            &install_dir,
            running_exe_name.as_deref(),
        )?;

        if let Err(err) = refresh_uninstall_entry(
            &install_dir,
            &self.config.app_identifier,
            &release.version,
        ) {
            warn!(error = %err, "failed to refresh Windows uninstall registry version");
        }

        Ok(())
    }

    fn relaunch(&self) -> Result<()> {
        let exe = self.resolved_exe_path()?;
        relaunch_executable(&exe, &[])
    }
}

/// Schedules periodic update checks: 10s after startup, hourly thereafter, and 10s after `WM_POWERBROADCAST` resume.
pub struct UpdateScheduler {
    shutdown: Arc<Notify>,
    reset_to_initial: Arc<Notify>,
    task: Option<JoinHandle<()>>,
    power_watcher: Option<PowerResumeWatcher>,
}

impl UpdateScheduler {
    /// Starts the background update check loop and Windows `WM_POWERBROADCAST` resume watcher.
    pub fn start(
        updater: Arc<dyn UpdaterService>,
        on_update_found: Arc<dyn Fn(UpdateRelease) + Send + Sync>,
    ) -> Self {
        Self::start_with_delays(
            updater,
            INITIAL_CHECK_DELAY,
            PERIODIC_CHECK_INTERVAL,
            on_update_found,
        )
    }

    /// Starts the background update check loop with custom delays (useful for deterministic tests).
    pub fn start_with_delays(
        updater: Arc<dyn UpdaterService>,
        initial_delay: Duration,
        periodic_interval: Duration,
        on_update_found: Arc<dyn Fn(UpdateRelease) + Send + Sync>,
    ) -> Self {
        let shutdown = Arc::new(Notify::new());
        let reset_to_initial = Arc::new(Notify::new());

        let reset_clone = Arc::clone(&reset_to_initial);
        let power_watcher = PowerResumeWatcher::start(Arc::new(move || {
            debug!("WM_POWERBROADCAST resume detected; rescheduling update check");
            reset_clone.notify_one();
        }))
        .map_err(|err| {
            warn!(error = %err, "failed to start WM_POWERBROADCAST resume watcher");
            err
        })
        .ok();

        let shutdown_task = Arc::clone(&shutdown);
        let reset_task = Arc::clone(&reset_to_initial);
        let task = tokio::spawn(async move {
            let mut wait_duration = initial_delay;
            loop {
                tokio::select! {
                    _ = shutdown_task.notified() => break,
                    _ = reset_task.notified() => {
                        wait_duration = initial_delay;
                        continue;
                    }
                    _ = tokio::time::sleep(wait_duration) => {
                        wait_duration = periodic_interval;
                        if !updater.enabled() {
                            continue;
                        }
                        match updater.check().await {
                            Ok(Some(release)) => {
                                info!(version = %release.version, "update available");
                                on_update_found(release);
                            }
                            Ok(None) => debug!("application is up to date"),
                            Err(err) => warn!(error = %err, "background update check failed"),
                        }
                    }
                }
            }
        });

        Self {
            shutdown,
            reset_to_initial,
            task: Some(task),
            power_watcher,
        }
    }

    /// Triggers an immediate reset of the check timer to `initial_delay` (e.g. for simulated resume).
    pub fn notify_resume(&self) {
        self.reset_to_initial.notify_one();
    }

    /// Stops the scheduler and Windows power broadcast listener cleanly.
    pub async fn shutdown(mut self) {
        self.shutdown.notify_waiters();
        if let Some(watcher) = self.power_watcher.take() {
            watcher.stop();
        }
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for UpdateScheduler {
    fn drop(&mut self) {
        self.shutdown.notify_waiters();
        if let Some(watcher) = self.power_watcher.take() {
            watcher.stop();
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
    use ed25519_dalek::{Signer, SigningKey};
    use sha2::{Digest, Sha256};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    use zip::write::SimpleFileOptions;

    use super::*;
    use crate::crypto::UpdateFileStatement;
    use crate::manifest::{extract_version_notes, filter_changelog_for_manifest};
    use crate::power::{is_power_resume_wparam, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND};

    fn test_signing_key() -> SigningKey {
        SigningKey::from_bytes(&[7u8; 32])
    }

    fn build_zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut cursor);
            for (name, data) in entries {
                zw.start_file(*name, SimpleFileOptions::default()).unwrap();
                zw.write_all(data).unwrap();
            }
            zw.finish().unwrap();
        }
        cursor.into_inner()
    }

    #[test]
    fn parses_real_mygo_json_public_key_and_verifies_statements() {
        let mygo_key = parse_public_key(DEFAULT_PUBLIC_KEY_BASE64).unwrap();
        assert_eq!(mygo_key.as_bytes().len(), 32);

        let signing = test_signing_key();
        let pub_b64 = BASE64.encode(signing.verifying_key().to_bytes());
        let parsed = parse_public_key(&pub_b64).unwrap();

        let payload = b"hello lilt update archive";
        let digest: [u8; 32] = Sha256::digest(payload).into();
        let stmt = UpdateFileStatement {
            app: DEFAULT_APP_IDENTIFIER,
            kind: "archive",
            target: "windows-amd64",
            version: "0.8.0",
            from: "",
        };
        let sig2 = BASE64.encode(signing.sign(&stmt.format_bytes(&digest)).to_bytes());

        let rel = UpdateRelease {
            version: "0.8.0".into(),
            notes: "notes".into(),
            published_at: None,
            asset_name: "lilt-0.8.0-windows-amd64.zip".into(),
            download_url: "https://example.com/a.zip".into(),
            sha256_hex: hex::encode(digest),
            signature_base64: sig2.clone(),
            size_bytes: payload.len() as u64,
        };
        verify_downloaded_artifact(
            &parsed,
            DEFAULT_APP_IDENTIFIER,
            "windows-amd64",
            &rel,
            &digest,
            Some(&sig2),
        )
        .unwrap();

        // Wrong target must fail signature2 statement verification
        assert!(verify_downloaded_artifact(
            &parsed,
            DEFAULT_APP_IDENTIFIER,
            "windows-arm64",
            &rel,
            &digest,
            Some(&sig2),
        )
        .is_err());

        // Tampered signature must fail
        assert!(verify_downloaded_artifact(
            &parsed,
            DEFAULT_APP_IDENTIFIER,
            "windows-amd64",
            &rel,
            &digest,
            Some(&BASE64.encode([0u8; 64])),
        )
        .is_err());
    }

    #[test]
    fn changelog_filtering_and_plain_notes_match_go() {
        let md = "\
## 0.7.0

- 全新重设计搜索页面
- **播放更顺畅**

> 感谢 @someone

### 下载指南

| arch | link |
| --- | --- |
| amd64 | [exe](https://example.com) |

## 0.6.3

- 旧版本
";
        let filtered = filter_changelog_for_manifest(md);
        assert!(!filtered.contains("下载指南"));
        assert!(!filtered.contains("感谢"));
        assert!(filtered.contains("全新重设计搜索页面"));

        let notes = extract_version_notes(&filtered, "0.7.0").unwrap();
        let plain = plain_update_notes(&notes);
        assert_eq!(plain, "• 全新重设计搜索页面\n• 播放更顺畅");
    }

    #[test]
    fn power_resume_wparam_detection() {
        assert!(is_power_resume_wparam(PBT_APMRESUMESUSPEND));
        assert!(is_power_resume_wparam(PBT_APMRESUMEAUTOMATIC));
        assert!(!is_power_resume_wparam(0x0004)); // PBT_APMSUSPEND
    }

    #[tokio::test]
    async fn mock_server_full_check_verify_and_install_zip_flow() {
        let server = MockServer::start().await;
        let signing = test_signing_key();
        let pub_b64 = BASE64.encode(signing.verifying_key().to_bytes());

        let zip_bytes = build_zip_bytes(&[
            ("lilt.exe", b"new-binary-v0.8.0"),
            ("README.md", b"Lilt 0.8.0"),
        ]);
        let digest: [u8; 32] = Sha256::digest(&zip_bytes).into();
        let sha_hex = hex::encode(digest);

        let target = default_windows_target();
        let zip_name = format!("lilt-0.8.0-{target}.zip");
        let zip_url = format!("{}/downloads/{zip_name}", server.uri());
        let manifest_name = format!("update-{target}.json");

        let stmt = UpdateFileStatement {
            app: DEFAULT_APP_IDENTIFIER,
            kind: "archive",
            target,
            version: "0.8.0",
            from: "",
        };
        let sig_raw = BASE64.encode(signing.sign(&digest).to_bytes());
        let sig2 = BASE64.encode(signing.sign(&stmt.format_bytes(&digest)).to_bytes());

        let sha256sums = format!("{sha_hex}  {zip_name}\n");
        let sha256sums_sig = BASE64.encode(signing.sign(sha256sums.as_bytes()).to_bytes());

        let manifest_json = serde_json::json!({
            "version": "0.8.0",
            "notes": "- **新增** 自动更新测试\n- 修复问题",
            "date": "2026-12-16T00:00:00Z",
            "url": zip_url,
            "size": zip_bytes.len(),
            "signature": sig_raw,
            "signature2": sig2,
        });

        let release_json = serde_json::json!({
            "tag_name": "v0.8.0",
            "body": "v0.8.0",
            "draft": false,
            "prerelease": false,
            "published_at": "2026-12-16T00:00:00Z",
            "assets": [
                {
                    "name": manifest_name,
                    "browser_download_url": format!("{}/downloads/{manifest_name}", server.uri()),
                    "size": 512
                },
                {
                    "name": "SHA256SUMS",
                    "browser_download_url": format!("{}/downloads/SHA256SUMS", server.uri()),
                    "size": sha256sums.len()
                },
                {
                    "name": "SHA256SUMS.sig",
                    "browser_download_url": format!("{}/downloads/SHA256SUMS.sig", server.uri()),
                    "size": sha256sums_sig.len()
                }
            ]
        });

        Mock::given(method("GET"))
            .and(path("/repos/Amamiya23/Lilt/releases/latest"))
            .respond_with(ResponseTemplate::new(200).set_body_json(&release_json))
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path(format!("/downloads/{manifest_name}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(&manifest_json))
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path("/downloads/SHA256SUMS"))
            .respond_with(ResponseTemplate::new(200).set_body_string(&sha256sums))
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path("/downloads/SHA256SUMS.sig"))
            .respond_with(ResponseTemplate::new(200).set_body_string(&sha256sums_sig))
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path(format!("/downloads/{zip_name}")))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(zip_bytes))
            .mount(&server)
            .await;

        let install_dir = tempfile::tempdir().unwrap();
        fs::write(install_dir.path().join("lilt.exe"), b"old-binary-v0.7.0").unwrap();
        fs::write(install_dir.path().join("user-data.json"), b"keep-me").unwrap();

        let cfg = UpdaterConfig {
            public_key_base64: pub_b64,
            current_version: "0.7.0".into(),
            api_base_url: server.uri(),
            install_dir: Some(install_dir.path().to_path_buf()),
            executable_path: Some(install_dir.path().join("lilt.exe")),
            allow_dev: true,
            ..Default::default()
        };
        let updater = GithubUpdater::with_default_client(cfg).unwrap();
        assert!(updater.enabled());

        let release = updater.check().await.unwrap().expect("should find 0.8.0");
        assert_eq!(release.version, "0.8.0");
        assert_eq!(release.sha256_hex, sha_hex);
        assert!(release.notes.contains("• 新增 自动更新测试"));

        let progress_calls = Arc::new(AtomicUsize::new(0));
        let last_fraction = Arc::new(Mutex::new(0.0f32));
        let pc = Arc::clone(&progress_calls);
        let lf = Arc::clone(&last_fraction);

        updater
            .download_and_install(
                &release,
                Arc::new(move |p| {
                    pc.fetch_add(1, Ordering::SeqCst);
                    *lf.lock() = p.fraction;
                }),
            )
            .await
            .unwrap();

        assert!(progress_calls.load(Ordering::SeqCst) >= 1);
        assert!((*last_fraction.lock() - 1.0).abs() < f32::EPSILON);
        assert_eq!(
            fs::read(install_dir.path().join("lilt.exe")).unwrap(),
            b"new-binary-v0.8.0"
        );
        assert_eq!(
            fs::read(install_dir.path().join("README.md")).unwrap(),
            b"Lilt 0.8.0"
        );
        // User data file not listed in update manifest must survive.
        assert_eq!(
            fs::read(install_dir.path().join("user-data.json")).unwrap(),
            b"keep-me"
        );
    }

    #[tokio::test]
    async fn mock_server_rejects_bad_signature_and_zip_slip() {
        let server = MockServer::start().await;
        let signing = test_signing_key();
        let pub_b64 = BASE64.encode(signing.verifying_key().to_bytes());
        let zip_bytes = build_zip_bytes(&[("../evil.txt", b"pwn")]);
        let digest: [u8; 32] = Sha256::digest(&zip_bytes).into();
        let target = default_windows_target();
        let stmt = UpdateFileStatement {
            app: DEFAULT_APP_IDENTIFIER,
            kind: "archive",
            target,
            version: "0.8.0",
            from: "",
        };
        let sig2 = BASE64.encode(signing.sign(&stmt.format_bytes(&digest)).to_bytes());

        Mock::given(method("GET"))
            .and(path("/bad.zip"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(zip_bytes.clone()))
            .mount(&server)
            .await;

        let install_dir = tempfile::tempdir().unwrap();
        fs::write(install_dir.path().join("lilt.exe"), b"orig").unwrap();

        let cfg = UpdaterConfig {
            public_key_base64: pub_b64,
            current_version: "0.7.0".into(),
            install_dir: Some(install_dir.path().to_path_buf()),
            allow_dev: true,
            ..Default::default()
        };
        let updater = GithubUpdater::with_default_client(cfg).unwrap();

        // 1. Bad signature fails before extraction
        let bad_sig_rel = UpdateRelease {
            version: "0.8.0".into(),
            notes: String::new(),
            published_at: None,
            asset_name: "bad.zip".into(),
            download_url: format!("{}/bad.zip", server.uri()),
            sha256_hex: hex::encode(digest),
            signature_base64: BASE64.encode([1u8; 64]),
            size_bytes: zip_bytes.len() as u64,
        };
        let err = updater
            .download_and_install(&bad_sig_rel, Arc::new(|_| {}))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("signature"));

        // 2. Valid signature but zip-slip archive fails during extraction without overwriting lilt.exe
        let zip_slip_rel = UpdateRelease {
            signature_base64: sig2,
            ..bad_sig_rel
        };
        let err = updater
            .download_and_install(&zip_slip_rel, Arc::new(|_| {}))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("unsafe path"));
        assert_eq!(fs::read(install_dir.path().join("lilt.exe")).unwrap(), b"orig");

        // 3. Insecure HTTP non-loopback URL rejected
        assert!(validate_update_url("http://example.com/update.zip").is_err());
        assert!(validate_update_url("https://github.com/Amamiya23/Lilt/releases").is_ok());
    }

    #[tokio::test]
    async fn scheduler_fires_on_initial_delay_and_resume() {
        let server = MockServer::start().await;
        let signing = test_signing_key();
        let pub_b64 = BASE64.encode(signing.verifying_key().to_bytes());
        let target = default_windows_target();
        let manifest_name = format!("update-{target}.json");

        let manifest_json = serde_json::json!({
            "version": "0.9.0",
            "notes": "Scheduled update",
            "url": format!("{}/pkg.zip", server.uri()),
            "size": 10,
            "signature2": "AAAA"
        });
        Mock::given(method("GET"))
            .and(path(format!("/feed/{manifest_name}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(&manifest_json))
            .mount(&server)
            .await;

        let install_dir = tempfile::tempdir().unwrap();
        let updater = Arc::new(
            GithubUpdater::with_default_client(UpdaterConfig {
                public_key_base64: pub_b64,
                current_version: "0.7.0".into(),
                download_base_url: Some(format!("{}/feed", server.uri())),
                install_dir: Some(install_dir.path().to_path_buf()),
                allow_dev: true,
                ..Default::default()
            })
            .unwrap(),
        );

        let hits = Arc::new(AtomicUsize::new(0));
        let hits_cb = Arc::clone(&hits);
        let scheduler = UpdateScheduler::start_with_delays(
            updater,
            Duration::from_millis(40),
            Duration::from_secs(60),
            Arc::new(move |rel| {
                if rel.version == "0.9.0" {
                    hits_cb.fetch_add(1, Ordering::SeqCst);
                }
            }),
        );

        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(hits.load(Ordering::SeqCst) >= 1);

        scheduler.notify_resume();
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(hits.load(Ordering::SeqCst) >= 2);

        scheduler.shutdown().await;
    }

    #[tokio::test]
    async fn fallback_installer_exe_sig_verifies_with_installer_kind() {
        let server = MockServer::start().await;
        let signing = test_signing_key();
        let pub_b64 = BASE64.encode(signing.verifying_key().to_bytes());

        let exe_bytes = b"MZ-fake-nsis-installer-0.8.0";
        let digest: [u8; 32] = Sha256::digest(exe_bytes).into();
        let sha_hex = hex::encode(digest);

        let target = default_windows_target();
        let arch = if target.ends_with("arm64") {
            "arm64"
        } else {
            "amd64"
        };
        let exe_name = format!("lilt-setup-0.8.0-{arch}.exe");
        let sig_name = format!("{exe_name}.sig");

        let installer_stmt = UpdateFileStatement {
            app: DEFAULT_APP_IDENTIFIER,
            kind: "installer",
            target,
            version: "0.8.0",
            from: "",
        };
        let sig_installer = BASE64.encode(signing.sign(&installer_stmt.format_bytes(&digest)).to_bytes());

        let archive_stmt = UpdateFileStatement {
            app: DEFAULT_APP_IDENTIFIER,
            kind: "archive",
            target,
            version: "0.8.0",
            from: "",
        };
        let sig_archive = BASE64.encode(signing.sign(&archive_stmt.format_bytes(&digest)).to_bytes());

        let sha256sums = format!("{sha_hex}  {exe_name}\n");
        let sha256sums_sig = BASE64.encode(signing.sign(sha256sums.as_bytes()).to_bytes());

        let release_json = serde_json::json!({
            "tag_name": "v0.8.0",
            "body": "- Installer fallback test",
            "draft": false,
            "prerelease": false,
            "published_at": "2026-12-16T00:00:00Z",
            "assets": [
                {
                    "name": exe_name,
                    "browser_download_url": format!("{}/downloads/{exe_name}", server.uri()),
                    "size": exe_bytes.len()
                },
                {
                    "name": sig_name,
                    "browser_download_url": format!("{}/downloads/{sig_name}", server.uri()),
                    "size": sig_installer.len()
                },
                {
                    "name": "SHA256SUMS",
                    "browser_download_url": format!("{}/downloads/SHA256SUMS", server.uri()),
                    "size": sha256sums.len()
                },
                {
                    "name": "SHA256SUMS.sig",
                    "browser_download_url": format!("{}/downloads/SHA256SUMS.sig", server.uri()),
                    "size": sha256sums_sig.len()
                }
            ]
        });

        Mock::given(method("GET"))
            .and(path("/repos/Amamiya23/Lilt/releases/latest"))
            .respond_with(ResponseTemplate::new(200).set_body_json(&release_json))
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path("/downloads/SHA256SUMS"))
            .respond_with(ResponseTemplate::new(200).set_body_string(&sha256sums))
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path("/downloads/SHA256SUMS.sig"))
            .respond_with(ResponseTemplate::new(200).set_body_string(&sha256sums_sig))
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path(format!("/downloads/{sig_name}")))
            .respond_with(ResponseTemplate::new(200).set_body_string(&sig_installer))
            .mount(&server)
            .await;

        let install_dir = tempfile::tempdir().unwrap();
        let updater = GithubUpdater::with_default_client(UpdaterConfig {
            public_key_base64: pub_b64.clone(),
            current_version: "0.7.0".into(),
            api_base_url: server.uri(),
            install_dir: Some(install_dir.path().to_path_buf()),
            allow_dev: true,
            ..Default::default()
        })
        .unwrap();

        let release = updater
            .check()
            .await
            .unwrap()
            .expect("should resolve fallback .exe release");
        assert_eq!(release.asset_name, exe_name);
        assert_eq!(release.signature_base64, sig_installer);

        let vk = parse_public_key(&pub_b64).unwrap();
        verify_downloaded_artifact(
            &vk,
            DEFAULT_APP_IDENTIFIER,
            target,
            &release,
            &digest,
            None,
        )
        .unwrap();

        // An archive-kind signature must NOT verify for an .exe installer artifact.
        let wrong_kind_rel = UpdateRelease {
            signature_base64: sig_archive,
            ..release
        };
        assert!(verify_downloaded_artifact(
            &vk,
            DEFAULT_APP_IDENTIFIER,
            target,
            &wrong_kind_rel,
            &digest,
            None,
        )
        .is_err());
    }
}
