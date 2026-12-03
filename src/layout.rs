use log::{info, warn};
use std::path::{Path, PathBuf};

pub fn data_root() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")))
        .join("Mutualzz")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Runtime {
    Electron,
    Rust,
}

impl Runtime {
    fn file_value(self) -> &'static str {
        match self {
            Self::Electron => "electron",
            Self::Rust => "rust",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "electron" => Some(Self::Electron),
            "rust" => Some(Self::Rust),
            _ => None,
        }
    }

    fn install_prefix(self) -> &'static str {
        match self {
            Self::Electron => "app",
            Self::Rust => "rust",
        }
    }

    fn current_file_name(self) -> &'static str {
        match self {
            Self::Electron => "current",
            Self::Rust => "current-rust",
        }
    }

    fn version_file_name(self) -> &'static str {
        match self {
            Self::Electron => "version.txt",
            Self::Rust => "rust-version.txt",
        }
    }

    fn just_updated_file_name(self) -> &'static str {
        match self {
            Self::Electron => "just-updated",
            Self::Rust => "just-updated-rust",
        }
    }
}

pub fn runtime_file_path() -> PathBuf {
    data_root().join("runtime.txt")
}

pub fn read_active_runtime() -> Runtime {
    std::fs::read_to_string(runtime_file_path())
        .ok()
        .and_then(|raw| Runtime::parse(&raw))
        .unwrap_or(Runtime::Electron)
}

pub fn set_active_runtime(runtime: Runtime) -> std::io::Result<()> {
    std::fs::create_dir_all(data_root())?;
    let path = runtime_file_path();
    let temporary = path.with_extension("txt.tmp");
    std::fs::write(&temporary, runtime.file_value())?;
    std::fs::rename(&temporary, &path)?;
    info!("Set active runtime: {:?}", runtime);
    Ok(())
}

pub const MAX_RUST_LAUNCH_ATTEMPTS: u32 = 3;

pub fn rust_launch_count_path() -> PathBuf {
    data_root().join("rust-launch-count")
}

pub fn read_rust_launch_count() -> u32 {
    std::fs::read_to_string(rust_launch_count_path())
        .ok()
        .and_then(|contents| contents.trim().parse().ok())
        .unwrap_or(0)
}

pub fn write_rust_launch_count(count: u32) -> std::io::Result<()> {
    std::fs::create_dir_all(data_root())?;
    let path = rust_launch_count_path();
    let temporary = path.with_extension("tmp");
    std::fs::write(&temporary, count.to_string())?;
    std::fs::rename(&temporary, &path)
}

pub fn clear_rust_launch_count() {
    match std::fs::remove_file(rust_launch_count_path()) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => warn!("Could not clear the Rust launch count: {}", error),
    }
}

pub fn has_exhausted_rust_launches(count: u32) -> bool {
    count >= MAX_RUST_LAUNCH_ATTEMPTS
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PendingAction {
    Switch,
    Update,
}

#[derive(Debug, serde::Deserialize)]
pub struct PendingRuntime {
    pub runtime: Runtime,
    pub action: PendingAction,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub artifact: Option<String>,
    #[serde(default)]
    pub updater_version: Option<String>,
    #[serde(default)]
    pub pid: Option<u32>,
}

const MAX_VERSION_LENGTH: usize = 64;
const MAX_ARTIFACT_LENGTH: usize = 128;

pub fn is_safe_version(version: &str) -> bool {
    !version.is_empty()
        && version.len() <= MAX_VERSION_LENGTH
        && semver::Version::parse(version).is_ok()
        && version.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '+')
        })
        && !version.contains("..")
}

pub fn is_safe_artifact_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_ARTIFACT_LENGTH
        && !name.starts_with('.')
        && !name.contains("..")
        && !name
            .chars()
            .any(|character| matches!(character, '/' | '\\' | ':' | '\0'))
}

pub fn pending_runtime_path() -> PathBuf {
    data_root().join("pending-runtime.json")
}

fn parse_pending_runtime(raw: &str) -> anyhow::Result<PendingRuntime> {
    let pending: PendingRuntime = serde_json::from_str(raw)?;
    if let Some(version) = pending.version.as_deref() {
        anyhow::ensure!(is_safe_version(version), "unsafe version {:?}", version);
    }
    if let Some(updater_version) = pending.updater_version.as_deref() {
        anyhow::ensure!(
            is_safe_version(updater_version),
            "unsafe updater version {:?}",
            updater_version
        );
    }
    if let Some(artifact) = pending.artifact.as_deref() {
        anyhow::ensure!(
            is_safe_artifact_name(artifact),
            "unsafe artifact {:?}",
            artifact
        );
    }
    Ok(pending)
}

pub fn take_pending_runtime() -> Option<PendingRuntime> {
    let path = pending_runtime_path();
    if !path.exists() {
        return None;
    }
    let taken = path.with_extension("json.taken");
    if let Err(error) = std::fs::rename(&path, &taken) {
        warn!("Could not take {}: {}", path.display(), error);
        let _ = std::fs::remove_file(&path);
        return None;
    }
    let raw = std::fs::read_to_string(&taken);
    let _ = std::fs::remove_file(&taken);
    let raw = match raw {
        Ok(raw) => raw,
        Err(error) => {
            warn!("Could not read {}: {}", path.display(), error);
            return None;
        }
    };
    match parse_pending_runtime(&raw) {
        Ok(pending) => Some(pending),
        Err(error) => {
            warn!("Ignoring invalid {}: {}", path.display(), error);
            None
        }
    }
}

pub fn packages_dir(runtime: Runtime) -> PathBuf {
    let packages = data_root().join("packages");
    match runtime {
        Runtime::Electron => packages,
        Runtime::Rust => packages.join("rust"),
    }
}

pub fn current_file_path(runtime: Runtime) -> PathBuf {
    data_root().join(runtime.current_file_name())
}

pub fn version_file_path(runtime: Runtime) -> PathBuf {
    data_root().join(runtime.version_file_name())
}

pub fn just_updated_path(runtime: Runtime) -> PathBuf {
    data_root().join(runtime.just_updated_file_name())
}

pub fn pending_restart_path() -> PathBuf {
    data_root().join("pending-restart.json")
}

pub fn layout_v2_marker() -> PathBuf {
    data_root().join("layout-v2")
}

pub fn install_root(runtime: Runtime, version: &str) -> PathBuf {
    data_root().join(format!("{}-{}", runtime.install_prefix(), version.trim()))
}

pub fn read_current_version(runtime: Runtime) -> Option<String> {
    std::fs::read_to_string(current_file_path(runtime))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn set_current_version(runtime: Runtime, version: &str) {
    let root = data_root();
    std::fs::create_dir_all(&root).ok();
    std::fs::write(current_file_path(runtime), version.trim().as_bytes()).ok();
    info!("Set current {:?} version: {}", runtime, version.trim());
}

pub fn resolve_runtime_app_dir(runtime: Runtime) -> Option<PathBuf> {
    let version = read_current_version(runtime)?;
    let dir = install_root(runtime, &version);
    dir.is_dir().then_some(dir)
}

fn runtime_of_folder_name(folder_name: &str) -> Option<Runtime> {
    [Runtime::Electron, Runtime::Rust]
        .into_iter()
        .find(|runtime| folder_name.starts_with(&format!("{}-", runtime.install_prefix())))
}

pub fn runtime_of_path(path: &Path) -> Option<Runtime> {
    let root = data_root();
    let relative = path
        .strip_prefix(&root)
        .ok()
        .map(Path::to_path_buf)
        .or_else(|| {
            let canonical_root = std::fs::canonicalize(&root).ok()?;
            let canonical_path = std::fs::canonicalize(path).ok()?;
            canonical_path
                .strip_prefix(canonical_root)
                .ok()
                .map(Path::to_path_buf)
        })?;
    let folder_name = relative
        .components()
        .next()?
        .as_os_str()
        .to_str()?
        .to_string();
    runtime_of_folder_name(&folder_name)
}

pub fn folder_updater_version(app_dir: &Path) -> Option<String> {
    let path = app_resource_candidates(app_dir, "updater-runtime-version.txt")
        .into_iter()
        .skip(1)
        .find(|candidate| candidate.is_file())?;
    std::fs::read_to_string(path)
        .ok()
        .map(|version| version.trim().to_string())
        .filter(|version| !version.is_empty())
}

pub fn running_from_runtime(runtime: Runtime) -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|exe| runtime_of_path(&exe))
        == Some(runtime)
}

pub fn adopt_updater_from(app_dir: &Path, offered_version: Option<&str>) {
    #[cfg(target_os = "windows")]
    {
        let _ = offered_version;
        if let Err(error) = hoist_windows_update_exe(app_dir) {
            warn!("Failed to hoist the bootstrapper: {}", error);
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        let version =
            folder_updater_version(app_dir).or_else(|| offered_version.map(str::to_string));
        if let Some(version) = version {
            crate::update::raise_installed_updater_version(&version);
        }
    }
}

fn folder_bootstrapper(app_dir: &Path) -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    let bootstrapper = folder_updater_exe(app_dir);

    #[cfg(target_os = "macos")]
    let bootstrapper = Some(
        app_dir
            .join("Mutualzz.app")
            .join("Contents")
            .join("MacOS")
            .join("Mutualzz"),
    )
    .filter(|path| path.is_file());

    #[cfg(target_os = "linux")]
    let bootstrapper = Some(app_dir.join("updater")).filter(|path| path.is_file());

    bootstrapper
}

fn pick_newest<T>(candidates: Vec<(T, Option<semver::Version>)>) -> Option<T> {
    let mut newest: Option<(T, Option<semver::Version>)> = None;
    for candidate in candidates {
        let is_newer = newest
            .as_ref()
            .map_or(true, |(_, newest_version)| candidate.1 > *newest_version);
        if is_newer {
            newest = Some(candidate);
        }
    }
    newest.map(|(value, _)| value)
}

fn newest_installed_bootstrapper() -> Option<PathBuf> {
    let parse = |version: String| semver::Version::parse(version.trim()).ok();
    let mut candidates: Vec<(PathBuf, Option<semver::Version>)> = Vec::new();

    #[cfg(target_os = "windows")]
    {
        let data_root_updater = data_root().join("Update.exe");
        if data_root_updater.is_file() {
            candidates.push((
                data_root_updater,
                parse(crate::update::get_installed_updater_version()),
            ));
        }
    }

    let active = read_active_runtime();
    let other = match active {
        Runtime::Electron => Runtime::Rust,
        Runtime::Rust => Runtime::Electron,
    };
    for runtime in [active, other] {
        let Some(app_dir) = resolve_runtime_app_dir(runtime) else {
            continue;
        };
        if let Some(bootstrapper) = folder_bootstrapper(&app_dir) {
            candidates.push((
                bootstrapper,
                folder_updater_version(&app_dir).and_then(parse),
            ));
        }
    }

    pick_newest(candidates)
}

pub fn bootstrapper_at_data_root() -> PathBuf {
    #[cfg(target_os = "windows")]
    return data_root().join("Update.exe");

    #[cfg(target_os = "macos")]
    return newest_installed_bootstrapper()
        .unwrap_or_else(|| std::env::current_exe().unwrap_or_else(|_| PathBuf::from("Mutualzz")));

    #[cfg(target_os = "linux")]
    return newest_installed_bootstrapper()
        .unwrap_or_else(|| std::env::current_exe().unwrap_or_else(|_| PathBuf::from("updater")));
}

pub fn legacy_flat_install_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        if let Some(local) = dirs::data_local_dir() {
            let legacy = local.join("Programs").join("Mutualzz");
            if legacy.is_dir() {
                return Some(legacy);
            }
        }
    }
    None
}

pub fn migrate_legacy_layout_if_needed() -> anyhow::Result<()> {
    if layout_v2_marker().is_file() {
        return Ok(());
    }

    if resolve_runtime_app_dir(Runtime::Electron).is_some() {
        std::fs::write(layout_v2_marker(), b"2").ok();
        return Ok(());
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(legacy) = legacy_flat_install_dir() {
            let version = crate::update::get_installed_version(Runtime::Electron);
            if version.is_empty() || version == "0.0.0" {
                return Ok(());
            }

            let dest = install_root(Runtime::Electron, &version);
            if dest.exists() {
                set_current_version(Runtime::Electron, &version);
                std::fs::write(layout_v2_marker(), b"2").ok();
                #[cfg(target_os = "windows")]
                {
                    if let Err(e) = crate::install::rewrite_windows_shortcuts() {
                        warn!("Failed to rewrite shortcuts after migration: {}", e);
                    }
                    let _ = crate::install::register_windows_uninstall_entry();
                }
                return Ok(());
            }

            info!(
                "Migrating legacy install {} → {}",
                legacy.display(),
                dest.display()
            );
            std::fs::create_dir_all(data_root()).ok();
            copy_dir_recursive(&legacy, &dest)?;
            set_current_version(Runtime::Electron, &version);

            let update_src = legacy.join("Update.exe");
            let update_dst = data_root().join("Update.exe");
            if update_src.is_file() && !update_dst.exists() {
                std::fs::copy(&update_src, &update_dst).ok();
            }
            let updater_src = legacy.join("updater.exe");
            if updater_src.is_file() && !update_dst.exists() {
                std::fs::copy(&updater_src, &update_dst).ok();
            }

            std::fs::write(layout_v2_marker(), b"2").ok();
            info!("Legacy layout migration complete");

            #[cfg(target_os = "windows")]
            {
                if let Err(e) = crate::install::rewrite_windows_shortcuts() {
                    warn!("Failed to rewrite shortcuts after migration: {}", e);
                }
                let _ = crate::install::register_windows_uninstall_entry();
            }
        }
    }

    Ok(())
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else {
            std::fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone)]
pub struct PendingRestart {
    pub version: String,
    pub artifact: String,
    #[serde(default)]
    pub electron_version: Option<String>,
    #[serde(default)]
    pub updater_version: Option<String>,
}

pub fn read_pending_restart() -> Option<PendingRestart> {
    let raw = std::fs::read_to_string(pending_restart_path()).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn clear_pending_restart() {
    let _ = std::fs::remove_file(pending_restart_path());
}

fn app_resource_candidates(app_dir: &Path, name: &str) -> [PathBuf; 4] {
    [
        app_dir.join(name),
        app_dir.join("resources").join(name),
        app_dir
            .join("Mutualzz.app")
            .join("Contents")
            .join("Resources")
            .join(name),
        app_dir.join("Contents").join("Resources").join(name),
    ]
}

pub fn read_version_from_app_dir(app_dir: &Path) -> Option<String> {
    let path = app_resource_candidates(app_dir, "app-version.txt")
        .into_iter()
        .find(|candidate| candidate.is_file())?;
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s != "0.0.0")
}

pub fn find_staged_package() -> Option<PathBuf> {
    let packages = packages_dir(Runtime::Electron);
    if !packages.is_dir() {
        return None;
    }

    let mut candidates: Vec<(PathBuf, std::time::SystemTime)> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&packages) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() {
                let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
                if name.ends_with(".partial") || name.ends_with(".failed") {
                    continue;
                }
                if let Ok(modified) = entry.metadata().and_then(|m| m.modified()) {
                    candidates.push((path, modified));
                }
            }
        }
    }

    candidates
        .sort_by_key(|(_, modified)| *modified);
    candidates.pop().map(|(path, _)| path)
}

#[cfg(target_os = "linux")]
pub fn can_apply_full_zip() -> bool {
    if std::env::var_os("APPIMAGE").is_some() {
        return true;
    }
    if resolve_runtime_app_dir(Runtime::Electron).is_some() {
        return true;
    }
    false
}

#[cfg(not(target_os = "linux"))]
pub fn can_apply_full_zip() -> bool {
    true
}

pub fn ensure_data_dirs() {
    let _ = std::fs::create_dir_all(packages_dir(Runtime::Electron));
    let _ = std::fs::create_dir_all(data_root());
}

#[cfg(target_os = "windows")]
pub fn bootstrapper_relaunch_path() -> PathBuf {
    newest_installed_bootstrapper().unwrap_or_else(bootstrapper_at_data_root)
}

#[cfg(target_os = "windows")]
fn folder_updater_exe(app_dir: &Path) -> Option<PathBuf> {
    [app_dir.join("Update.exe"), app_dir.join("updater.exe")]
        .into_iter()
        .find(|candidate| candidate.is_file())
}

#[cfg(target_os = "windows")]
fn file_sha256(path: &Path) -> Option<Vec<u8>> {
    use sha2::{Digest, Sha256};
    std::fs::read(path)
        .ok()
        .map(|bytes| Sha256::digest(&bytes).to_vec())
}

#[cfg(target_os = "windows")]
fn matches_an_installed_updater(dest: &Path, version: &str) -> bool {
    let Ok(dest_size) = std::fs::metadata(dest).map(|metadata| metadata.len()) else {
        return false;
    };
    let mut dest_hash: Option<Option<Vec<u8>>> = None;
    [Runtime::Electron, Runtime::Rust]
        .into_iter()
        .filter_map(resolve_runtime_app_dir)
        .filter(|app_dir| folder_updater_version(app_dir).as_deref() == Some(version))
        .filter_map(|app_dir| folder_updater_exe(&app_dir))
        .filter(|updater_exe| {
            std::fs::metadata(updater_exe).is_ok_and(|metadata| metadata.len() == dest_size)
        })
        .any(|updater_exe| {
            let dest_hash = dest_hash.get_or_insert_with(|| file_sha256(dest));
            dest_hash.is_some() && *dest_hash == file_sha256(&updater_exe)
        })
}

#[cfg(target_os = "windows")]
const HOIST_BUSY_RETRIES: u32 = 20;
#[cfg(target_os = "windows")]
const HOIST_BUSY_DELAY: std::time::Duration = std::time::Duration::from_millis(150);

#[cfg(target_os = "windows")]
pub fn hoist_windows_update_exe(app_dir: &Path) -> anyhow::Result<bool> {
    let candidates = [app_dir.join("Update.exe"), app_dir.join("updater.exe")];
    let dest = data_root().join("Update.exe");
    std::fs::create_dir_all(data_root())?;

    let source_version = folder_updater_version(app_dir);
    let installed_version = crate::update::get_installed_updater_version();
    if dest.is_file() && !installed_version.is_empty() {
        let should_copy = match source_version.as_deref() {
            None => false,
            Some(source) if crate::update::is_updater_older(&installed_version, source) => true,
            Some(source) if crate::update::is_updater_older(source, &installed_version) => false,
            Some(source) => !matches_an_installed_updater(&dest, source),
        };
        if !should_copy {
            info!(
                "Keeping bootstrapper {} (folder {} has {})",
                installed_version,
                app_dir.display(),
                source_version.as_deref().unwrap_or("no version")
            );
            return Ok(false);
        }
    }

    let current_exe = std::env::current_exe().ok();
    if same_path(current_exe.as_deref(), Some(&dest)) {
        info!("Skipping bootstrapper hoist while Update.exe is running");
        return Ok(false);
    }

    for src in candidates {
        if !src.is_file() {
            continue;
        }

        if same_path(Some(&src), Some(&dest)) {
            return Ok(false);
        }

        let mut attempts_left = HOIST_BUSY_RETRIES;
        loop {
            match std::fs::copy(&src, &dest) {
                Ok(_) => {
                    info!("Hoisted bootstrapper to {}", dest.display());
                    if let Some(version) = source_version.as_deref() {
                        crate::update::set_installed_updater_version(version);
                    }
                    return Ok(true);
                }
                Err(err) if err.raw_os_error() == Some(32) && attempts_left > 0 => {
                    attempts_left -= 1;
                    std::thread::sleep(HOIST_BUSY_DELAY);
                }
                Err(err) if err.raw_os_error() == Some(32) => {
                    warn!(
                        "Bootstrapper is in use; {} will be hoisted on the next launch",
                        dest.display()
                    );
                    return Ok(false);
                }
                Err(err) => return Err(err.into()),
            }
        }
    }

    warn!("No Update.exe found in {}", app_dir.display());
    Ok(false)
}

fn same_path(left: Option<&Path>, right: Option<&Path>) -> bool {
    match (left, right) {
        (Some(a), Some(b)) => {
            if a == b {
                return true;
            }
            match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
                (Ok(a), Ok(b)) => a == b,
                _ => false,
            }
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        has_exhausted_rust_launches, is_safe_artifact_name, is_safe_version, parse_pending_runtime,
        pick_newest, runtime_of_folder_name, PendingAction, Runtime,
    };

    #[test]
    fn picks_the_newest_bootstrapper_and_keeps_the_first_on_ties() {
        let version = |raw: &str| semver::Version::parse(raw).ok();
        assert_eq!(
            pick_newest(vec![
                ("data-root", version("3.0.0")),
                ("active", version("3.1.0")),
                ("other", version("3.0.5")),
            ]),
            Some("active")
        );
        assert_eq!(
            pick_newest(vec![
                ("data-root", version("3.1.0")),
                ("active", version("3.1.0"))
            ]),
            Some("data-root")
        );
        assert_eq!(
            pick_newest(vec![("data-root", None), ("active", version("3.0.0"))]),
            Some("active")
        );
        assert_eq!(pick_newest::<&str>(vec![]), None);
    }

    #[test]
    fn parses_a_pending_switch_and_update() {
        let switch = parse_pending_runtime(r#"{"runtime":"rust","action":"switch"}"#).unwrap();
        assert_eq!(switch.runtime, Runtime::Rust);
        assert_eq!(switch.action, PendingAction::Switch);

        let update = parse_pending_runtime(
            r#"{"runtime":"rust","action":"update","version":"7.0.1","artifact":"MutualzzRust-7.0.1.zip","updater_version":"3.0.0"}"#,
        )
        .unwrap();
        assert_eq!(update.action, PendingAction::Update);
        assert_eq!(update.artifact.as_deref(), Some("MutualzzRust-7.0.1.zip"));
    }

    #[test]
    fn rejects_pending_files_that_escape_the_packages_folder() {
        for artifact in [
            "../evil.zip",
            "..\\evil.zip",
            "C:evil.zip",
            "sub/evil.zip",
            "/etc/passwd",
            ".hidden",
            "",
        ] {
            let raw = format!(
                r#"{{"runtime":"rust","action":"update","version":"7.0.1","artifact":{:?}}}"#,
                artifact
            );
            assert!(parse_pending_runtime(&raw).is_err(), "{artifact}");
        }
        assert!(parse_pending_runtime(
            r#"{"runtime":"rust","action":"update","version":"../../x","artifact":"a.zip"}"#
        )
        .is_err());
        assert!(parse_pending_runtime(r#"{"runtime":"tauri","action":"switch"}"#).is_err());
        assert!(parse_pending_runtime("not json").is_err());
    }

    #[test]
    fn safe_names_and_versions() {
        assert!(is_safe_version("7.0.0-beta.10+build.5"));
        assert!(!is_safe_version("7.0.0/../x"));
        assert!(!is_safe_version("7.0.0."));
        assert!(!is_safe_version("7.0"));
        assert!(is_safe_artifact_name("MutualzzRust-7.0.0-beta.1.zip"));
        assert!(!is_safe_artifact_name("a..zip"));
    }

    #[test]
    fn tells_runtime_folders_apart() {
        assert_eq!(
            runtime_of_folder_name("app-6.38.1"),
            Some(Runtime::Electron)
        );
        assert_eq!(
            runtime_of_folder_name("rust-7.0.0-beta.1"),
            Some(Runtime::Rust)
        );
        assert_eq!(runtime_of_folder_name("packages"), None);
        assert_eq!(runtime_of_folder_name("Update.exe"), None);
    }

    #[test]
    fn parses_runtime_names() {
        assert_eq!(Runtime::parse("rust"), Some(Runtime::Rust));
        assert_eq!(Runtime::parse(" Rust\n"), Some(Runtime::Rust));
        assert_eq!(Runtime::parse("electron"), Some(Runtime::Electron));
        assert_eq!(Runtime::parse(""), None);
        assert_eq!(Runtime::parse("tauri"), None);
    }

    #[test]
    fn electron_file_names_stay_the_same() {
        assert_eq!(Runtime::Electron.install_prefix(), "app");
        assert_eq!(Runtime::Electron.current_file_name(), "current");
        assert_eq!(Runtime::Electron.version_file_name(), "version.txt");
        assert_eq!(Runtime::Electron.just_updated_file_name(), "just-updated");
    }

    #[test]
    fn rust_files_never_collide_with_electron() {
        assert_ne!(
            Runtime::Rust.install_prefix(),
            Runtime::Electron.install_prefix()
        );
        assert_ne!(
            Runtime::Rust.current_file_name(),
            Runtime::Electron.current_file_name()
        );
        assert_ne!(
            Runtime::Rust.version_file_name(),
            Runtime::Electron.version_file_name()
        );
        assert_ne!(
            Runtime::Rust.just_updated_file_name(),
            Runtime::Electron.just_updated_file_name()
        );
    }

    #[test]
    fn rust_falls_back_after_three_unhealthy_launches() {
        assert!(!has_exhausted_rust_launches(0));
        assert!(!has_exhausted_rust_launches(2));
        assert!(has_exhausted_rust_launches(3));
        assert!(has_exhausted_rust_launches(7));
    }

    #[test]
    fn pending_update_carries_the_requesting_pid() {
        let pending = parse_pending_runtime(
            r#"{"runtime":"rust","action":"update","version":"7.1.0","artifact":"mutualzz-7.1.0.zip","updater_version":null,"pid":42}"#,
        )
        .expect("valid request");
        assert_eq!(pending.pid, Some(42));
        assert_eq!(pending.updater_version, None);
    }
}
