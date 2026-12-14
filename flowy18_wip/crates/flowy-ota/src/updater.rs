use crate::channel::ChannelConfig;
use crate::error::UpdateError;
use crate::hosts::host_allowed;
#[cfg(target_os = "macos")]
use crate::install_gate;
use crate::manifest::{self, Manifest};
use crate::mirrors;
use crate::package::PackageKind;
use crate::rollout;
use crate::verify;
use flowy_core::fs;
use reqwest::blocking::Client;
use reqwest::header::{HeaderMap, HeaderValue, RANGE};
use serde_json::Value;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Debug, Clone)]
pub struct AvailableUpdate {
    pub version: String,
    pub current_version: String,
    pub notes: Option<String>,
    pub release_date: Option<String>,
    pub download_url: String,
    pub signature: String,
}

#[derive(Debug, Clone)]
pub struct DownloadProgress {
    pub received: u64,
    pub total: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct ReadyPackage {
    pub version: String,
    pub(crate) path: PathBuf,
    pub(crate) kind: PackageKind,
}

impl ReadyPackage {
    /// Size of the retained package file; used by the download cache measure.
    #[must_use]
    pub fn retained_len(&self) -> u64 {
        fs::metadata(&self.path).map_or(0, |meta| meta.len())
    }

    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn for_host_test(version: impl Into<String>, path: PathBuf) -> Self {
        let kind = if cfg!(target_os = "windows") {
            PackageKind::WindowsSetup
        } else if cfg!(target_os = "macos") {
            PackageKind::MacAppArchive
        } else {
            PackageKind::LinuxAppImage
        };
        Self {
            version: version.into(),
            path,
            kind,
        }
    }
}

pub struct Updater {
    config: ChannelConfig,
    data_dir: PathBuf,
    http: Client,
    locale: Option<String>,
}

impl std::fmt::Debug for Updater {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Updater")
            .field("current_version", &self.config.current_version)
            .field("data_dir", &self.data_dir)
            .finish_non_exhaustive()
    }
}

/// Verified update ready for detached post-exit handoff from the main thread.
///
/// Stage 1 ([`Updater::prepare_install`]) performs disk preparation and
/// validation on a background thread without terminating the process. Stage 2
/// ([`PreparedInstall::spawn_after_exit`]) spawns a detached PID-waiting helper
/// right before the UI main thread calls `cx.quit()`, guaranteeing graceful
/// shutdown (`on_app_quit`, tray removal, automation/agent flush, and
/// `instance.lock` release) completes before the new version or installer runs.
#[derive(Debug, Clone)]
pub struct PreparedInstall {
    #[cfg(target_os = "macos")]
    app_bundle: PathBuf,
    #[cfg(target_os = "linux")]
    target: PathBuf,
    #[cfg(target_os = "windows")]
    installer: PathBuf,
    #[cfg(target_os = "windows")]
    kind: crate::windows_install::WindowsInstallerKind,
    #[cfg(not(any(
        target_os = "macos",
        target_os = "linux",
        target_os = "windows"
    )))]
    _unsupported: (),
}

impl PreparedInstall {
    /// Spawn a detached platform waiter that blocks until `parent_pid` exits
    /// and then launches the replaced bundle/AppImage or silent Windows
    /// installer. Never terminates the current process.
    pub fn spawn_after_exit(&self, parent_pid: u32) -> Result<(), UpdateError> {
        #[cfg(target_os = "macos")]
        {
            crate::unix_relaunch::spawn_macos_relaunch_after_exit(
                &self.app_bundle,
                parent_pid,
            )
        }
        #[cfg(target_os = "linux")]
        {
            crate::unix_relaunch::spawn_linux_relaunch_after_exit(
                &self.target,
                parent_pid,
            )
        }
        #[cfg(target_os = "windows")]
        {
            crate::windows_install::spawn_windows_installer_after_exit(
                &self.installer,
                self.kind,
                parent_pid,
            )
        }
        #[cfg(not(any(
            target_os = "macos",
            target_os = "linux",
            target_os = "windows"
        )))]
        {
            let _ = parent_pid;
            Err(UpdateError::PlatformUnsupported)
        }
    }
}

impl Updater {
    pub fn new(
        config: ChannelConfig,
        data_dir: PathBuf,
        locale: Option<String>,
    ) -> Result<Self, UpdateError> {
        let http = flowy_net::configure(
            Client::builder()
                .timeout(FETCH_TIMEOUT)
                .user_agent(format!("flowy-ota/{}", config.current_version)),
        )
        .build()
        .map_err(|error| UpdateError::Network(error.to_string()))?;
        fs::create_dir_all(&data_dir)
            .map_err(|error| UpdateError::Install(error.to_string()))?;
        Ok(Self {
            config,
            data_dir,
            http,
            locale,
        })
    }

    pub fn check(&self) -> Result<Option<AvailableUpdate>, UpdateError> {
        let channel = mirrors::host_channel();
        let bucket = mirrors::region_bucket(None, self.locale.as_deref());
        let endpoints = mirrors::check_endpoints(&self.config, bucket, channel);
        let mut last_error = None;
        for endpoint in endpoints {
            match self.fetch_manifest(&endpoint) {
                Ok(manifest) => {
                    return self.available_from_manifest(manifest);
                }
                Err(error) => last_error = Some(error),
            }
        }
        Err(last_error.unwrap_or_else(|| {
            UpdateError::Network("no OTA endpoint responded".into())
        }))
    }

    pub fn download(
        &self,
        version: &str,
        on_progress: &mut dyn FnMut(DownloadProgress),
    ) -> Result<ReadyPackage, UpdateError> {
        let Some(update) = self.check()? else {
            return Err(UpdateError::NotReady);
        };
        if update.version != version {
            return Err(UpdateError::VersionMismatch {
                wanted: version.to_owned(),
                got: update.version,
            });
        }
        let url =
            self.select_artifact_url(&update.version, &update.download_url);
        ensure_allowed_url(&url)?;
        let kind = PackageKind::from_url(&url).ok_or_else(|| {
            UpdateError::Manifest("unknown package kind".into())
        })?;
        if !kind.matches_host() {
            return Err(UpdateError::PlatformUnsupported);
        }
        let bytes = self.download_bytes(&url, on_progress)?;
        verify::verify_bytes(self.config.pubkey, &update.signature, &bytes)?;
        let path = self.package_path(&update.version, kind);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| UpdateError::Install(error.to_string()))?;
        }
        crate_disk_commit(&path, &bytes)?;
        Ok(ReadyPackage {
            version: update.version,
            path,
            kind,
        })
    }

    /// Stage 1 of update installation: validate the package and perform any
    /// on-disk bundle/AppImage swap on a worker thread without exiting the
    /// process. Call [`PreparedInstall::spawn_after_exit`] and then request
    /// graceful main-thread quit (`cx.quit()`).
    pub fn prepare_install(
        &self,
        package: &ReadyPackage,
    ) -> Result<PreparedInstall, UpdateError> {
        let metadata = match fs::symlink_metadata(&package.path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(UpdateError::NotReady);
            }
            Err(error) => return Err(UpdateError::Install(error.to_string())),
        };
        if metadata.file_type().is_symlink() || !metadata.file_type().is_file()
        {
            return Err(UpdateError::Install(
                "update package must be a regular file".into(),
            ));
        }
        if let Some(parent) = package.path.parent()
            && !parent.as_os_str().is_empty()
        {
            let parent_meta = fs::symlink_metadata(parent)
                .map_err(|error| UpdateError::Install(error.to_string()))?;
            if parent_meta.file_type().is_symlink()
                || !parent_meta.file_type().is_dir()
            {
                return Err(UpdateError::Install(
                    "update package directory must not be a symlink".into(),
                ));
            }
        }
        if !package.kind.matches_host() {
            return Err(UpdateError::PlatformUnsupported);
        }
        match package.kind {
            PackageKind::MacAppArchive => {
                #[cfg(target_os = "macos")]
                {
                    let context = install_gate::install_context();
                    let app_bundle = crate::macos_swap::replace_app(
                        &package.path,
                        &context,
                    )?;
                    Ok(PreparedInstall { app_bundle })
                }
                #[cfg(not(target_os = "macos"))]
                {
                    Err(UpdateError::PlatformUnsupported)
                }
            }
            PackageKind::WindowsSetup | PackageKind::WindowsMsi => {
                #[cfg(target_os = "windows")]
                {
                    let (installer, kind) =
                        crate::windows_install::prepare_windows_install(
                            &package.path,
                            package.kind,
                        )?;
                    Ok(PreparedInstall { installer, kind })
                }
                #[cfg(not(target_os = "windows"))]
                {
                    Err(UpdateError::PlatformUnsupported)
                }
            }
            PackageKind::LinuxAppImage => {
                #[cfg(target_os = "linux")]
                {
                    let target =
                        crate::linux_install::replace_appimage(&package.path)?;
                    Ok(PreparedInstall { target })
                }
                #[cfg(not(target_os = "linux"))]
                {
                    Err(UpdateError::PlatformUnsupported)
                }
            }
        }
    }

    fn available_from_manifest(
        &self,
        manifest: Manifest,
    ) -> Result<Option<AvailableUpdate>, UpdateError> {
        if !manifest::is_newer(self.config.current_version, &manifest.version) {
            return Ok(None);
        }
        let rollout = rollout_percent(&manifest);
        if rollout < 100 {
            let install_id = rollout::load_or_create_install_id(&self.data_dir);
            if !rollout::device_in_rollout(
                &install_id,
                &manifest.version,
                rollout,
            ) {
                return Ok(None);
            }
        }
        let Some(artifact) = manifest::artifact_for_platform(&manifest) else {
            return Err(UpdateError::Manifest(format!(
                "no artifact for {}",
                manifest::platform_key()
            )));
        };
        Ok(Some(AvailableUpdate {
            version: manifest.version,
            current_version: self.config.current_version.to_owned(),
            notes: manifest.notes,
            release_date: manifest.pub_date,
            download_url: artifact.url,
            signature: artifact.signature,
        }))
    }

    fn fetch_manifest(&self, endpoint: &str) -> Result<Manifest, UpdateError> {
        ensure_allowed_url(endpoint)?;
        let started = Instant::now();
        let safe_url = flowy_net::sanitize_url_for_log(endpoint);
        let response =
            match self.http.get(endpoint).timeout(FETCH_TIMEOUT).send() {
                Ok(response) => response,
                Err(error) => {
                    let duration_ms =
                        u64::try_from(started.elapsed().as_millis())
                            .unwrap_or(u64::MAX);
                    tracing::warn!(
                        target: "flowy.ota",
                        url = %safe_url,
                        duration_ms,
                        is_timeout = error.is_timeout(),
                        is_connect = error.is_connect(),
                        error = %error,
                        "OTA manifest request failed"
                    );
                    return Err(UpdateError::Network(error.to_string()));
                }
            };
        let status = response.status().as_u16();
        let duration_ms =
            u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        if !response.status().is_success() {
            tracing::warn!(
                target: "flowy.ota",
                url = %safe_url,
                status,
                duration_ms,
                "OTA manifest request returned non-2xx"
            );
            return Err(UpdateError::Network(format!(
                "manifest status {}",
                response.status()
            )));
        }
        let final_url = response.url().clone();
        ensure_allowed_host(final_url.host_str())?;
        let manifest: Manifest = response
            .json()
            .map_err(|error| UpdateError::Manifest(error.to_string()))?;
        tracing::info!(
            target: "flowy.ota",
            url = %safe_url,
            status,
            version = %manifest.version,
            duration_ms,
            "OTA manifest fetched"
        );
        Ok(manifest)
    }

    fn select_artifact_url(&self, version: &str, download_url: &str) -> String {
        let Some(filename) = mirrors::artifact_filename(download_url) else {
            return download_url.to_owned();
        };
        let folder = mirrors::channel_folder_from_url(download_url)
            .unwrap_or_else(mirrors::host_channel);
        let candidates = mirrors::candidate_artifact_urls(
            &self.config,
            version,
            folder,
            &filename,
        );
        let client = flowy_net::configure(
            Client::builder()
                .timeout(PROBE_TIMEOUT)
                .user_agent("flowy-ota-probe"),
        )
        .build()
        .ok();
        let Some(client) = client else {
            return download_url.to_owned();
        };
        let mut samples = Vec::new();
        for (host, url) in &candidates {
            if let Some(bps) = probe_one(&client, url) {
                samples.push((*host, bps));
            }
        }
        if let Some(host) = mirrors::pick_fastest(&samples)
            && let Some((_, winner)) =
                candidates.iter().find(|(item, _)| *item == host)
        {
            return winner.clone();
        }
        download_url.to_owned()
    }

    fn download_bytes(
        &self,
        url: &str,
        on_progress: &mut dyn FnMut(DownloadProgress),
    ) -> Result<Vec<u8>, UpdateError> {
        let started = Instant::now();
        let safe_url = flowy_net::sanitize_url_for_log(url);
        tracing::info!(
            target: "flowy.ota",
            url = %safe_url,
            "OTA package download started"
        );
        let response = match self.http.get(url).timeout(DOWNLOAD_TIMEOUT).send()
        {
            Ok(response) => response,
            Err(error) => {
                let duration_ms = u64::try_from(started.elapsed().as_millis())
                    .unwrap_or(u64::MAX);
                tracing::warn!(
                    target: "flowy.ota",
                    url = %safe_url,
                    duration_ms,
                    is_timeout = error.is_timeout(),
                    is_connect = error.is_connect(),
                    error = %error,
                    "OTA package download failed"
                );
                return Err(UpdateError::Network(error.to_string()));
            }
        };
        let status = response.status().as_u16();
        if !response.status().is_success() {
            let duration_ms = u64::try_from(started.elapsed().as_millis())
                .unwrap_or(u64::MAX);
            tracing::warn!(
                target: "flowy.ota",
                url = %safe_url,
                status,
                duration_ms,
                "OTA package download returned non-2xx"
            );
            return Err(UpdateError::Network(format!(
                "download status {}",
                response.status()
            )));
        }
        ensure_allowed_host(response.url().host_str())?;
        let total = response.content_length();
        let mut reader = response;
        let mut bytes = Vec::new();
        let mut buffer = vec![0_u8; 64 * 1024];
        loop {
            let read = match reader.read(&mut buffer) {
                Ok(read) => read,
                Err(error) => {
                    let duration_ms =
                        u64::try_from(started.elapsed().as_millis())
                            .unwrap_or(u64::MAX);
                    tracing::warn!(
                        target: "flowy.ota",
                        url = %safe_url,
                        received_bytes = bytes.len(),
                        duration_ms,
                        error = %error,
                        "OTA package download stream interrupted"
                    );
                    return Err(UpdateError::Network(error.to_string()));
                }
            };
            if read == 0 {
                break;
            }
            bytes.extend_from_slice(&buffer[..read]);
            on_progress(DownloadProgress {
                received: bytes.len() as u64,
                total,
            });
        }
        let duration_ms =
            u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        tracing::info!(
            target: "flowy.ota",
            url = %safe_url,
            status,
            bytes = bytes.len(),
            duration_ms,
            "OTA package download completed"
        );
        Ok(bytes)
    }

    fn package_path(&self, version: &str, kind: PackageKind) -> PathBuf {
        self.data_dir
            .join("updates")
            .join(format!("package-{version}.{}", kind.extension()))
    }
}

fn rollout_percent(manifest: &Manifest) -> u8 {
    let value = match &manifest.rollout {
        Some(value) => value.clone(),
        None => return 100,
    };
    let wrapped = Value::Object({
        let mut map = serde_json::Map::new();
        map.insert("rollout".into(), value);
        map
    });
    rollout::parse_rollout_percent(&wrapped)
}

fn probe_one(client: &Client, url: &str) -> Option<u64> {
    ensure_allowed_url(url).ok()?;
    let start = Instant::now();
    let mut headers = HeaderMap::new();
    headers.insert(
        RANGE,
        HeaderValue::from_str(&format!("bytes=0-{}", mirrors::PROBE_RANGE_END))
            .ok()?,
    );
    let response = client.get(url).headers(headers).send().ok()?;
    if !(response.status().is_success() || response.status().as_u16() == 206) {
        return None;
    }
    ensure_allowed_host(response.url().host_str()).ok()?;
    let bytes = response.bytes().ok()?;
    let bps = mirrors::probe_bps(bytes.len() as u64, start.elapsed());
    tracing::debug!(
        target: "flowy.ota",
        url = %flowy_net::sanitize_url_for_log(url),
        bytes = bytes.len(),
        bps = bps.unwrap_or(0),
        duration_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX),
        "OTA mirror probe completed"
    );
    bps
}

fn ensure_allowed_url(url: &str) -> Result<(), UpdateError> {
    let parsed = reqwest::Url::parse(url)
        .map_err(|error| UpdateError::Network(error.to_string()))?;
    ensure_allowed_host(parsed.host_str())
}

fn ensure_allowed_host(host: Option<&str>) -> Result<(), UpdateError> {
    let Some(host) = host else {
        return Err(UpdateError::Network("missing host".into()));
    };
    if host_allowed(host) {
        Ok(())
    } else {
        Err(UpdateError::Network(format!("host not allowed: {host}")))
    }
}

fn crate_disk_commit(path: &Path, bytes: &[u8]) -> Result<(), UpdateError> {
    flowy_core::persistence::atomic_write_durable(path, bytes)
        .map_err(|error| UpdateError::Install(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_path_nests_under_updates() {
        let updater = Updater {
            config: ChannelConfig::allo("1.8.0"),
            data_dir: PathBuf::from("/tmp/flowy-ota-test"),
            http: Client::new(),
            locale: None,
        };
        assert!(
            updater
                .package_path("1.9.0", PackageKind::WindowsSetup)
                .ends_with("updates/package-1.9.0.exe")
        );
    }

    #[test]
    fn no_production_process_exit_in_flowy_ota() {
        fn visit(dir: &Path) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if flowy_core::fs::is_dir(&path) {
                    visit(&path);
                    continue;
                }
                if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
                    continue;
                }
                let content = fs::read_to_string(&path).unwrap();
                let mut in_test_mod = false;
                for (line_no, raw_line) in content.lines().enumerate() {
                    let trimmed = raw_line.trim();
                    if trimmed == "#[cfg(test)]" {
                        in_test_mod = true;
                    }
                    if in_test_mod {
                        continue;
                    }
                    let code = trimmed.split("//").next().unwrap_or("").trim();
                    assert!(
                        !code.contains("process::exit(")
                            && !code.contains("::exit("),
                        "production source {}:{} must not call process::exit directly",
                        path.display(),
                        line_no + 1
                    );
                }
            }
        }
        visit(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"));
    }

    #[test]
    fn prepare_install_rejects_missing_and_directory_paths() {
        let dir = tempfile::tempdir().unwrap();
        let updater = Updater {
            config: ChannelConfig::allo("1.8.0"),
            data_dir: dir.path().to_path_buf(),
            http: Client::new(),
            locale: None,
        };
        let host_kind = if cfg!(target_os = "windows") {
            PackageKind::WindowsSetup
        } else if cfg!(target_os = "macos") {
            PackageKind::MacAppArchive
        } else {
            PackageKind::LinuxAppImage
        };

        let missing = ReadyPackage {
            version: "1.9.0".into(),
            path: dir.path().join("missing.pkg"),
            kind: host_kind,
        };
        assert!(matches!(
            updater.prepare_install(&missing),
            Err(UpdateError::NotReady)
        ));

        let directory = ReadyPackage {
            version: "1.9.0".into(),
            path: dir.path().to_path_buf(),
            kind: host_kind,
        };
        assert!(matches!(
            updater.prepare_install(&directory),
            Err(UpdateError::Install(_))
        ));
    }
}
