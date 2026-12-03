use crate::layout::Runtime;
use futures_util::StreamExt;
use log::{debug, info, warn};
use reqwest::header::{HeaderValue, RANGE};
use reqwest::Client;
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const LATEST_JSON_URL: &str = "https://proxy.mutualzz.com/releases/latest/latest.json";
const LATEST_RUST_JSON_URL: &str = "https://proxy.mutualzz.com/releases/rust/latest-rust.json";

fn manifest_url(runtime: Runtime) -> &'static str {
    match runtime {
        Runtime::Electron => LATEST_JSON_URL,
        Runtime::Rust => LATEST_RUST_JSON_URL,
    }
}

pub fn is_updater_older(installed: &str, candidate: &str) -> bool {
    match (
        Version::parse(installed.trim()),
        Version::parse(candidate.trim()),
    ) {
        (Ok(installed), Ok(candidate)) => candidate > installed,
        _ => installed.trim() != candidate.trim(),
    }
}

#[derive(Debug, Deserialize)]
pub struct UpdateManifest {
    pub version: String,
    #[serde(flatten)]
    pub platforms: serde_json::Value,
}

#[derive(Debug, Deserialize)]
struct AsarAsset {
    url: String,
    sha256: String,
}

#[derive(Debug, Deserialize)]
struct PlatformAsset {
    #[serde(default)]
    url: String,
    #[serde(default)]
    sha256: String,
    #[serde(rename = "packageUrl", default)]
    package_url: Option<String>,
    #[serde(rename = "packageSha256", default)]
    package_sha256: Option<String>,
    #[serde(rename = "setupUrl", default)]
    #[allow(dead_code)]
    setup_url: Option<String>,
    #[serde(rename = "setupSha256", default)]
    #[allow(dead_code)]
    setup_sha256: Option<String>,
    #[serde(rename = "electronVersion", default)]
    electron_version: Option<String>,
    #[serde(rename = "updaterVersion", default)]
    updater_version: Option<String>,
    #[serde(default)]
    asar: Option<AsarAsset>,
}

pub struct AsarUpdate {
    pub url: String,
    pub sha256: String,
}

impl UpdateManifest {
    fn asset_for_current_platform(&self) -> Option<PlatformAsset> {
        let obj = self.platforms.as_object()?;

        #[cfg(target_os = "macos")]
        {
            let asset = obj.get("osx")?.as_object()?.get("universal")?;
            return serde_json::from_value(asset.clone()).ok();
        }

        #[cfg(target_os = "windows")]
        {
            let asset = obj.get("win")?.as_object()?.get("x64")?;
            return serde_json::from_value(asset.clone()).ok();
        }

        #[cfg(target_os = "linux")]
        {
            let linux = obj.get("linux")?.as_object()?;
            let key = linux_package_key();
            let asset = linux
                .get(key)
                .or_else(|| linux.get("appimage"))
                .or_else(|| linux.get("debian"))?;
            return serde_json::from_value(asset.clone()).ok();
        }

        #[allow(unreachable_code)]
        None
    }

    pub fn electron_version_for_current_platform(&self) -> Option<String> {
        self.asset_for_current_platform()?.electron_version
    }

    pub fn updater_version_for_current_platform(&self) -> Option<String> {
        self.asset_for_current_platform()?.updater_version
    }

    pub fn asar_update(&self, runtime: Runtime) -> Option<AsarUpdate> {
        if runtime == Runtime::Rust {
            return None;
        }

        #[cfg(target_os = "macos")]
        {
            return None;
        }

        #[cfg(target_os = "linux")]
        if std::env::var_os("APPIMAGE").is_some() {
            return None;
        }

        let asset = self.asset_for_current_platform()?;
        let asar = asset.asar?;
        let remote_electron = asset.electron_version?;
        let installed_electron = get_installed_electron_version();

        if installed_electron.is_empty() || remote_electron != installed_electron {
            return None;
        }

        if let Some(remote_updater) = asset.updater_version.as_deref() {
            #[cfg(target_os = "windows")]
            let installed_updater = get_installed_updater_version();
            #[cfg(not(target_os = "windows"))]
            let installed_updater = crate::layout::resolve_runtime_app_dir(Runtime::Electron)
                .and_then(|electron_dir| crate::layout::folder_updater_version(&electron_dir))
                .unwrap_or_else(get_installed_updater_version);
            if installed_updater.is_empty() || is_updater_older(&installed_updater, remote_updater)
            {
                info!(
                    "Updater version mismatch (installed={}, remote={}) — forcing full package",
                    if installed_updater.is_empty() {
                        "none"
                    } else {
                        installed_updater.as_str()
                    },
                    remote_updater
                );
                return None;
            }
        }

        Some(AsarUpdate {
            url: asar.url,
            sha256: asar.sha256,
        })
    }

    pub fn package_download_for_current_platform(
        &self,
        runtime: Runtime,
    ) -> Option<(String, String)> {
        let asset = self.asset_for_current_platform()?;
        if let (Some(url), Some(sha)) = (&asset.package_url, &asset.package_sha256) {
            if runtime == Runtime::Electron || (!url.is_empty() && !sha.is_empty()) {
                return Some((url.clone(), sha.clone()));
            }
        }
        if runtime == Runtime::Rust {
            return None;
        }
        if crate::layout::can_apply_full_zip() && !asset.url.is_empty() {
            return Some((asset.url.clone(), asset.sha256.clone()));
        }
        None
    }
}

#[cfg(target_os = "linux")]
pub fn linux_package_key() -> &'static str {
    if std::env::var_os("APPIMAGE").is_some() {
        return "appimage";
    }

    let os_release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let mut id = String::new();
    let mut id_like = String::new();

    for line in os_release.lines() {
        if let Some(value) = line.strip_prefix("ID=") {
            id = value.trim_matches('"').to_ascii_lowercase();
        } else if let Some(value) = line.strip_prefix("ID_LIKE=") {
            id_like = value.trim_matches('"').to_ascii_lowercase();
        }
    }

    let haystack = format!("{id} {id_like}");

    const ARCH_IDS: &[&str] = &[
        "arch",
        "archarm",
        "manjaro",
        "endeavouros",
        "garuda",
        "cachyos",
        "artix",
        "archcraft",
        "arcolinux",
    ];
    if ARCH_IDS.iter().any(|candidate| id == *candidate) || haystack.contains("arch") {
        return "pacman";
    }

    const RPM_IDS: &[&str] = &[
        "fedora",
        "rhel",
        "centos",
        "rocky",
        "almalinux",
        "ol",
        "opensuse",
        "opensuse-tumbleweed",
        "opensuse-leap",
        "sles",
        "mageia",
        "nobara",
    ];
    if RPM_IDS.iter().any(|candidate| id == *candidate)
        || haystack
            .split_whitespace()
            .any(|token| matches!(token, "fedora" | "rhel" | "centos" | "suse"))
    {
        return "rpm";
    }

    const DEBIAN_IDS: &[&str] = &[
        "debian",
        "ubuntu",
        "linuxmint",
        "pop",
        "elementary",
        "zorin",
        "kali",
        "raspbian",
        "neon",
        "tails",
    ];
    if DEBIAN_IDS.iter().any(|candidate| id == *candidate)
        || haystack.contains("debian")
        || haystack.contains("ubuntu")
    {
        return "debian";
    }

    "appimage"
}

pub fn get_installed_version(runtime: Runtime) -> String {
    std::fs::read_to_string(crate::layout::version_file_path(runtime))
        .unwrap_or_else(|_| "0.0.0".to_string())
        .trim()
        .to_string()
}

fn has_installed_version(runtime: Runtime) -> bool {
    std::fs::read_to_string(crate::layout::version_file_path(runtime))
        .map(|version| !version.trim().is_empty())
        .unwrap_or(false)
}

pub fn set_installed_version(runtime: Runtime, version: &str) {
    let path = crate::layout::version_file_path(runtime);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    std::fs::write(&path, version.as_bytes()).ok();
    info!("Wrote installed {:?} version: {}", runtime, version);
}

fn bundled_resource_path(name: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let exe_dir = exe.parent()?;

    #[cfg(target_os = "macos")]
    {
        let mac = crate::platform::install_dir()
            .join("Contents")
            .join("Resources")
            .join(name);
        if mac.is_file() {
            return Some(mac);
        }
    }

    let next_to_exe = exe_dir.join("resources").join(name);
    if next_to_exe.is_file() {
        return Some(next_to_exe);
    }

    let bare = exe_dir.join(name);
    if bare.is_file() {
        return Some(bare);
    }

    let in_install = crate::platform::install_dir()
        .join("resources")
        .join(name);
    if in_install.is_file() {
        return Some(in_install);
    }

    None
}

fn read_bundled_resource(name: &str) -> Option<String> {
    let path = bundled_resource_path(name)?;
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn seed_installed_versions_if_needed() {
    if !has_installed_version(Runtime::Electron) {
        let running_from_rust = std::env::current_exe()
            .ok()
            .and_then(|exe| crate::layout::runtime_of_path(&exe))
            == Some(Runtime::Rust);
        let version = if running_from_rust {
            crate::layout::resolve_runtime_app_dir(Runtime::Electron)
                .and_then(|app_dir| crate::layout::read_version_from_app_dir(&app_dir))
        } else {
            read_bundled_resource("app-version.txt")
        };
        if let Some(version) = version {
            set_installed_version(Runtime::Electron, &version);
        }
    }

    if !has_installed_version(Runtime::Rust) {
        if let Some(version) = crate::layout::resolve_runtime_app_dir(Runtime::Rust)
            .and_then(|app_dir| crate::layout::read_version_from_app_dir(&app_dir))
        {
            set_installed_version(Runtime::Rust, &version);
        }
    }

    if get_installed_electron_version().is_empty() {
        if let Some(ev) = read_bundled_resource("electron-runtime-version.txt") {
            set_installed_electron_version(&ev);
        }
    }

    if get_installed_updater_version().is_empty() {
        if let Some(uv) = read_bundled_resource("updater-runtime-version.txt") {
            set_installed_updater_version(&uv);
        }
    }
}

pub fn electron_version_file_path() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")))
        .join("Mutualzz")
        .join("electron-version.txt")
}

pub fn get_installed_electron_version() -> String {
    std::fs::read_to_string(electron_version_file_path())
        .unwrap_or_default()
        .trim()
        .to_string()
}

pub fn set_installed_electron_version(version: &str) {
    let path = electron_version_file_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    std::fs::write(&path, version.as_bytes()).ok();
    info!("Wrote installed Electron version: {}", version);
}

pub fn updater_version_file_path() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")))
        .join("Mutualzz")
        .join("updater-version.txt")
}

pub fn get_installed_updater_version() -> String {
    std::fs::read_to_string(updater_version_file_path())
        .unwrap_or_default()
        .trim()
        .to_string()
}

pub fn set_installed_updater_version(version: &str) {
    let path = updater_version_file_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    std::fs::write(&path, version.as_bytes()).ok();
    info!("Wrote installed updater version: {}", version);
}

#[cfg(not(target_os = "windows"))]
pub fn raise_installed_updater_version(version: &str) -> bool {
    let installed = get_installed_updater_version();
    if !installed.is_empty() && !is_updater_older(&installed, version) {
        info!(
            "Keeping installed updater version {} (offered {})",
            installed, version
        );
        return false;
    }
    set_installed_updater_version(version);
    true
}

pub fn cleanup_packages_dir(runtime: Runtime) {
    let dir = crate::layout::packages_dir(runtime);
    if !dir.is_dir() {
        return;
    }
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
    info!("Cleaned packages dir {}", dir.display());
}

pub fn quarantine(artifact: &Path) {
    let in_electron_packages =
        artifact.parent() == Some(crate::layout::packages_dir(Runtime::Electron).as_path());
    if in_electron_packages {
        match std::fs::remove_file(artifact) {
            Ok(()) => warn!("Removed failed package {}", artifact.display()),
            Err(error) => warn!("Could not remove {}: {}", artifact.display(), error),
        }
        return;
    }
    let mut failed_name = artifact.as_os_str().to_owned();
    failed_name.push(".failed");
    match std::fs::rename(artifact, &failed_name) {
        Ok(()) => warn!("Quarantined {}", artifact.display()),
        Err(error) => {
            warn!("Could not quarantine {}: {}", artifact.display(), error);
            let _ = std::fs::remove_file(artifact);
        }
    }
}

pub fn cleanup_update_temp(runtime: Runtime) {
    cleanup_packages_dir(runtime);
}

pub async fn check_for_update(runtime: Runtime) -> anyhow::Result<Option<UpdateManifest>> {
    let manifest = fetch_manifest(runtime).await?;

    let remote = Version::parse(&manifest.version)?;
    let installed = get_installed_version(runtime);
    let current = Version::parse(&installed)?;

    debug!("Remote: {}, installed: {}", remote, current);

    if remote > current {
        Ok(Some(manifest))
    } else {
        Ok(None)
    }
}

pub async fn fetch_manifest(runtime: Runtime) -> anyhow::Result<UpdateManifest> {
    let client = Client::builder()
        .timeout(std::time::Duration::from_secs(8))
        .build()?;

    let manifest: UpdateManifest = client
        .get(manifest_url(runtime))
        .header("Cache-Control", "no-cache")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    anyhow::ensure!(
        crate::layout::is_safe_version(&manifest.version),
        "Invalid version in the update manifest: {:?}",
        manifest.version
    );
    Ok(manifest)
}

pub fn format_download_status(percent: f64, bps: u64, downloaded: u64, total: u64) -> String {
    let mb_dl = downloaded as f64 / 1_048_576.0;
    let speed = bps as f64 / 1_048_576.0;

    if total > 0 {
        let mb_total = total as f64 / 1_048_576.0;
        let eta = if bps > 0 && downloaded < total {
            let secs = (total - downloaded) / bps.max(1);
            format!("  ·  {}", format_eta(secs))
        } else {
            String::new()
        };
        format!("Downloading... {percent:.0}%  ({mb_dl:.1}/{mb_total:.1} MB){eta}")
    } else {
        format!("Downloading... {mb_dl:.1} MB ({speed:.1} MB/s)")
    }
}

fn format_eta(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s left")
    } else if secs < 3600 {
        format!("{}m {}s left", secs / 60, secs % 60)
    } else {
        format!("{}h {}m left", secs / 3600, (secs % 3600) / 60)
    }
}

async fn hash_existing_prefix(path: &Path, hasher: &mut Sha256) -> anyhow::Result<u64> {
    let mut file = tokio::fs::File::open(path).await?;
    let mut buf = vec![0u8; 1024 * 256];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    Ok(total)
}

async fn download_and_verify<F>(
    runtime: Runtime,
    url: &str,
    sha256_expected: &str,
    mut on_progress: F,
) -> anyhow::Result<PathBuf>
where
    F: FnMut(f64, u64, u64, u64),
{
    let client = Client::builder()
        .timeout(std::time::Duration::from_secs(300))
        .build()?;

    let tmp_dir = crate::layout::packages_dir(runtime);
    tokio::fs::create_dir_all(&tmp_dir).await?;

    let file_name = url
        .split('/')
        .last()
        .and_then(|s| s.split('?').next())
        .filter(|s| !s.is_empty())
        .unwrap_or("update");
    let dest = tmp_dir.join(file_name);
    let partial = tmp_dir.join(format!("{file_name}.partial"));

    let mut hasher = Sha256::new();
    let mut downloaded: u64 = 0;
    let mut resume = false;

    if partial.is_file() {
        match hash_existing_prefix(&partial, &mut hasher).await {
            Ok(existing) if existing > 0 => {
                downloaded = existing;
                resume = true;
                info!(
                    "Resuming download from {} bytes ({})",
                    existing,
                    partial.display()
                );
            }
            _ => {
                warn!("Discarding unreadable partial {}", partial.display());
                let _ = tokio::fs::remove_file(&partial).await;
                hasher = Sha256::new();
                downloaded = 0;
            }
        }
    }

    if dest.is_file() {
        let _ = tokio::fs::remove_file(&dest).await;
    }

    let mut request = client.get(url);
    if resume && downloaded > 0 {
        request = request.header(
            RANGE,
            HeaderValue::from_str(&format!("bytes={downloaded}-"))?,
        );
    }

    let response = request.send().await?;
    let status = response.status();

    if resume && status == reqwest::StatusCode::PARTIAL_CONTENT {
    } else if status.is_success() {
        if resume {
            warn!("Server ignored resume request — restarting download");
            let _ = tokio::fs::remove_file(&partial).await;
            hasher = Sha256::new();
            downloaded = 0;
            resume = false;
        }
    } else {
        return Err(anyhow::anyhow!("HTTP {status}"));
    }

    let content_length = response.content_length().unwrap_or(0);
    let total = if status == reqwest::StatusCode::PARTIAL_CONTENT {
        downloaded + content_length
    } else if content_length > 0 {
        content_length
    } else {
        0
    };

    let mut file = if resume && downloaded > 0 {
        tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&partial)
            .await?
    } else {
        tokio::fs::File::create(&partial).await?
    };

    let mut stream = response.bytes_stream();
    let start = std::time::Instant::now();
    let started_bytes = downloaded;

    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        hasher.update(&chunk);
        downloaded += chunk.len() as u64;
        file.write_all(&chunk).await?;

        let elapsed = start.elapsed().as_secs_f64().max(0.001);
        let bps = ((downloaded - started_bytes) as f64 / elapsed) as u64;
        let percent = if total > 0 {
            (downloaded as f64 / total as f64) * 100.0
        } else {
            0.0
        };
        on_progress(percent, bps, downloaded, total);
    }

    file.flush().await?;
    drop(file);

    let hash = hex::encode(hasher.finalize());
    if hash != sha256_expected {
        let _ = tokio::fs::remove_file(&partial).await;
        return Err(anyhow::anyhow!(
            "Checksum mismatch: expected {}, got {}",
            sha256_expected,
            hash
        ));
    }

    tokio::fs::rename(&partial, &dest).await?;
    Ok(dest)
}

pub async fn download_update<F>(
    manifest: &UpdateManifest,
    runtime: Runtime,
    on_progress: F,
) -> anyhow::Result<PathBuf>
where
    F: FnMut(f64, u64, u64, u64),
{
    let (url, sha256) = manifest
        .package_download_for_current_platform(runtime)
        .ok_or_else(|| anyhow::anyhow!("No package for current platform"))?;

    info!("Downloading {:?} package: {}", runtime, url);
    let dest = download_and_verify(runtime, &url, &sha256, on_progress).await?;
    info!("Package download verified: {}", dest.display());
    Ok(dest)
}

pub enum StagedApplyOutcome {
    None,
    AppliedInProcess,
}

pub async fn apply_staged_or_pending() -> anyhow::Result<StagedApplyOutcome> {
    crate::layout::ensure_data_dirs();

    if let Some(pending) = crate::layout::read_pending_restart() {
        crate::layout::clear_pending_restart();
        if !crate::layout::is_safe_artifact_name(&pending.artifact)
            || !crate::layout::is_safe_version(&pending.version)
        {
            warn!(
                "Ignoring unsafe pending restart: {:?} {:?}",
                pending.artifact, pending.version
            );
        } else {
            let artifact = crate::layout::packages_dir(Runtime::Electron).join(&pending.artifact);
            if artifact.is_file() {
                info!("Applying pending restart package: {}", artifact.display());
                if let Err(error) = crate::platform::apply_update(
                    Runtime::Electron,
                    &artifact,
                    &pending.version,
                    pending.electron_version.as_deref(),
                    pending.updater_version.as_deref(),
                    false,
                )
                .await
                {
                    quarantine(&artifact);
                    return Err(error);
                }
                return Ok(StagedApplyOutcome::AppliedInProcess);
            }
        }
    }

    if let Some(staged) = crate::layout::find_staged_package() {
        if let Ok(manifest) = fetch_manifest(Runtime::Electron).await {
            let version = manifest.version.clone();
            let electron = manifest.electron_version_for_current_platform();
            let updater = manifest.updater_version_for_current_platform();
            info!("Applying staged package: {}", staged.display());
            if let Err(error) = crate::platform::apply_update(
                Runtime::Electron,
                &staged,
                &version,
                electron.as_deref(),
                updater.as_deref(),
                false,
            )
            .await
            {
                quarantine(&staged);
                return Err(error);
            }
            return Ok(StagedApplyOutcome::AppliedInProcess);
        }
    }

    Ok(StagedApplyOutcome::None)
}

pub async fn download_asar_update<F>(asar: &AsarUpdate, on_progress: F) -> anyhow::Result<PathBuf>
where
    F: FnMut(f64, u64, u64, u64),
{
    info!("Downloading asar update: {}", asar.url);
    let dest = download_and_verify(Runtime::Electron, &asar.url, &asar.sha256, on_progress).await?;
    info!("Asar download verified: {}", dest.display());
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::{is_updater_older, Runtime, UpdateManifest};

    #[test]
    fn updater_is_older_only_when_the_candidate_is_newer() {
        assert!(is_updater_older("2.2.8", "3.0.0"));
        assert!(is_updater_older("3.0.0-beta.9", "3.0.0-beta.10"));
        assert!(!is_updater_older("3.0.0", "3.0.0"));
        assert!(!is_updater_older("3.0.1", "3.0.0"));
        assert!(is_updater_older("", "3.0.0"));
    }

    fn manifest(asset: serde_json::Value) -> UpdateManifest {
        serde_json::from_value(serde_json::json!({
            "version": "7.0.1",
            "win": { "x64": asset.clone() },
            "osx": { "universal": asset.clone() },
            "linux": { "appimage": asset.clone(), "debian": asset }
        }))
        .unwrap()
    }

    #[test]
    fn rust_manifests_need_a_full_package() {
        let package_only = manifest(serde_json::json!({
            "packageUrl": "https://proxy.mutualzz.com/releases/rust/MutualzzRust-7.0.1.zip",
            "packageSha256": "abc"
        }));
        assert_eq!(
            package_only.package_download_for_current_platform(Runtime::Rust),
            Some((
                "https://proxy.mutualzz.com/releases/rust/MutualzzRust-7.0.1.zip".to_string(),
                "abc".to_string()
            ))
        );

        let empty_hash = manifest(serde_json::json!({
            "packageUrl": "https://proxy.mutualzz.com/releases/rust/MutualzzRust-7.0.1.zip",
            "packageSha256": ""
        }));
        assert_eq!(
            empty_hash.package_download_for_current_platform(Runtime::Rust),
            None
        );

        let installer_only = manifest(serde_json::json!({
            "url": "https://proxy.mutualzz.com/releases/rust/Setup.exe",
            "sha256": "abc"
        }));
        assert_eq!(
            installer_only.package_download_for_current_platform(Runtime::Rust),
            None
        );
    }

    #[test]
    fn rust_never_takes_the_asar_path() {
        let with_asar = manifest(serde_json::json!({
            "packageUrl": "https://proxy.mutualzz.com/a.zip",
            "packageSha256": "abc",
            "electronVersion": "39.0.0",
            "asar": { "url": "https://proxy.mutualzz.com/app.asar", "sha256": "def" }
        }));
        assert!(with_asar.asar_update(Runtime::Rust).is_none());
    }
}
