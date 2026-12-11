use crate::layout::Runtime;
use log::{info, warn};
use std::path::{Path, PathBuf};

fn exe_in_app_dir(app_dir: &Path) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let mac = app_dir
            .join("Mutualzz.app")
            .join("Contents")
            .join("MacOS")
            .join("MutualzzApp");
        if mac.is_file() {
            return Some(mac);
        }
        let flat = app_dir.join("Contents").join("MacOS").join("MutualzzApp");
        if flat.is_file() {
            return Some(flat);
        }
    }

    #[cfg(target_os = "windows")]
    {
        let exe = app_dir.join("mutualzz.exe");
        if exe.is_file() {
            return Some(exe);
        }
    }

    #[cfg(target_os = "linux")]
    {
        let bin = app_dir.join("mutualzz-bin");
        if bin.is_file() {
            return Some(bin);
        }
    }

    None
}

pub fn runtime_exe_path(runtime: Runtime) -> Option<PathBuf> {
    if let Ok(path) = std::env::var("UPDATER_ELECTRON_PATH") {
        return Some(PathBuf::from(path));
    }

    match runtime {
        Runtime::Electron => Some(electron_exe_path()),
        Runtime::Rust => crate::layout::resolve_runtime_app_dir(Runtime::Rust)
            .and_then(|app_dir| exe_in_app_dir(&app_dir)),
    }
}

fn electron_exe_path() -> PathBuf {
    if let Some(exe) = crate::layout::resolve_runtime_app_dir(Runtime::Electron)
        .and_then(|app_dir| exe_in_app_dir(&app_dir))
    {
        return exe;
    }

    if crate::layout::running_from_runtime(Runtime::Rust) {
        return missing_electron_path();
    }

    let bootstrapper = std::env::current_exe().expect("Cannot resolve bootstrapper path");
    let dir = bootstrapper.parent().expect("No parent dir");

    #[cfg(target_os = "macos")]
    return dir.join("MutualzzApp");

    #[cfg(target_os = "windows")]
    return dir.join("mutualzz.exe");

    #[cfg(target_os = "linux")]
    return install_dir().join("mutualzz-bin");
}

pub fn install_dir() -> PathBuf {
    if crate::layout::resolve_runtime_app_dir(Runtime::Electron).is_none()
        && crate::layout::running_from_runtime(Runtime::Rust)
    {
        return missing_electron_path();
    }
    if let Some(app_dir) = crate::layout::resolve_runtime_app_dir(Runtime::Electron) {
        #[cfg(target_os = "macos")]
        {
            let bundled = app_dir.join("Mutualzz.app");
            if bundled.is_dir() {
                return bundled;
            }
            return app_dir;
        }
        return app_dir;
    }

    let bootstrapper = std::env::current_exe().expect("Cannot resolve bootstrapper path");
    let dir = bootstrapper.parent().expect("No parent dir");

    #[cfg(target_os = "macos")]
    return dir
        .parent()
        .and_then(|p| p.parent())
        .expect("Cannot resolve .app root")
        .to_path_buf();

    #[cfg(target_os = "linux")]
    return dir.to_path_buf();

    #[cfg(target_os = "windows")]
    return dir.to_path_buf();
}

pub fn is_runtime_installed(runtime: Runtime) -> bool {
    match runtime {
        Runtime::Electron => electron_exe_path().is_file(),
        Runtime::Rust => crate::layout::resolve_runtime_app_dir(Runtime::Rust)
            .and_then(|app_dir| exe_in_app_dir(&app_dir))
            .is_some(),
    }
}

fn missing_electron_path() -> PathBuf {
    crate::layout::data_root().join("electron-not-installed")
}

pub fn launch_runtime() -> Runtime {
    launch_target().0
}

fn launch_target() -> (Runtime, PathBuf) {
    let runtime = crate::layout::read_active_runtime();
    if let Some(path) = runtime_exe_path(runtime) {
        return (runtime, path);
    }
    warn!(
        "No installed {:?} runtime found, launching Electron",
        runtime
    );
    if runtime != Runtime::Electron {
        if let Err(error) = crate::layout::set_active_runtime(Runtime::Electron) {
            warn!("Could not reset the runtime to Electron: {}", error);
        }
    }
    (Runtime::Electron, electron_exe_path())
}

const COUNTED_LAUNCH_FLAG: &str = "--counted-launch";
const LAUNCHED_BY_UPDATER_VARIABLE: &str = "MUTUALZZ_LAUNCHED_BY_UPDATER";
const RUST_INSTANCE_SOCKET: &str = "mutualzz-desktop.sock";

fn is_rust_primary_running() -> bool {
    use interprocess::local_socket::{prelude::*, GenericNamespaced, Stream};
    let Ok(name) = RUST_INSTANCE_SOCKET.to_ns_name::<GenericNamespaced>() else {
        return false;
    };
    Stream::connect(name).is_ok()
}

pub fn fall_back_from_crashing_rust() -> bool {
    if crate::layout::read_active_runtime() != Runtime::Rust {
        return false;
    }
    let launch_count = crate::layout::read_rust_launch_count();
    if !crate::layout::has_exhausted_rust_launches(launch_count) {
        return false;
    }
    if is_rust_primary_running() {
        info!("Rust is already running, keeping it");
        return false;
    }
    if !is_runtime_installed(Runtime::Electron) {
        warn!(
            "Rust failed to start {} times but Electron is not installed",
            launch_count
        );
        return false;
    }
    if let Err(error) = crate::layout::set_active_runtime(Runtime::Electron) {
        warn!("Could not fall back to Electron: {}", error);
        return false;
    }
    crate::layout::clear_rust_launch_count();
    warn!(
        "Rust failed to start {} times, switched back to Electron",
        launch_count
    );
    true
}

fn count_rust_launch(runtime: Runtime) {
    if runtime != Runtime::Rust {
        return;
    }
    let launch_count = crate::layout::read_rust_launch_count().saturating_add(1);
    if let Err(error) = crate::layout::write_rust_launch_count(launch_count) {
        warn!("Could not record the Rust launch: {}", error);
    }
}

pub fn exec_into_active_runtime() -> ! {
    let (runtime, executable_path) = launch_target();
    info!("Launching {:?}: {}", runtime, executable_path.display());
    count_rust_launch(runtime);
    let counted_flag = (runtime == Runtime::Rust).then_some(COUNTED_LAUNCH_FLAG);

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let links = forwarded_links();
        let err = std::process::Command::new(&executable_path)
            .args(counted_flag)
            .args(links)
            .env(LAUNCHED_BY_UPDATER_VARIABLE, "1")
            .exec();
        panic!("exec failed: {}", err);
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x01000000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x00000200;

        let dir = executable_path.parent().expect("No parent dir for the app");
        let links = forwarded_links();

        std::process::Command::new(&executable_path)
            .args(counted_flag)
            .args(links)
            .env(LAUNCHED_BY_UPDATER_VARIABLE, "1")
            .current_dir(dir)
            .creation_flags(CREATE_BREAKAWAY_FROM_JOB | CREATE_NEW_PROCESS_GROUP)
            .spawn()
            .expect("Failed to launch the app");
        std::process::exit(0);
    }
}

pub async fn apply_update(
    runtime: Runtime,
    update_path: &Path,
    version: &str,
    electron_version: Option<&str>,
    updater_version: Option<&str>,
    activate: bool,
) -> anyhow::Result<()> {
    info!(
        "Applying {} for {:?} version {}",
        update_path.display(),
        runtime,
        version
    );

    let format = update_format(update_path);

    if runtime == Runtime::Rust && format != "zip" {
        return Err(anyhow::anyhow!(
            "Unsupported update format for the new app: {}",
            format
        ));
    }

    match format.as_str() {
        "asar" => {
            apply_asar_update(update_path, version).await?;
            finish_apply(Runtime::Electron, version, electron_version);
        }

        "zip" => {
            apply_zip_package(
                runtime,
                update_path,
                version,
                electron_version,
                updater_version,
                activate,
            )
            .await?;
        }

        #[cfg(target_os = "linux")]
        "AppImage" if !crate::layout::can_apply_full_zip() => {
            return Err(anyhow::anyhow!(
                "Full AppImage updates require the AppImage build. Download from mutualzz.com."
            ));
        }

        #[cfg(target_os = "linux")]
        "AppImage" => {
            apply_appimage(update_path, &install_dir()).await?;
            finish_apply(Runtime::Electron, version, electron_version);
            if let Some(updater_version) = updater_version {
                crate::update::raise_installed_updater_version(updater_version);
            }
            relaunch_bootstrapper();
        }

        #[cfg(target_os = "linux")]
        "deb" | "rpm" | "pacman" => {
            return Err(anyhow::anyhow!(
                "Package manager updates are not supported in-app. Use the AppImage build."
            ));
        }

        other => return Err(anyhow::anyhow!("Unknown update format: {}", other)),
    }

    Ok(())
}

fn finish_apply(runtime: Runtime, version: &str, electron_version: Option<&str>) {
    crate::update::set_installed_version(runtime, version);
    if runtime == Runtime::Electron {
        if let Some(ev) = electron_version {
            crate::update::set_installed_electron_version(ev);
        }
    }
    std::fs::write(
        crate::layout::just_updated_path(runtime),
        version.as_bytes(),
    )
    .ok();
    crate::update::cleanup_packages_dir(runtime);
}

pub async fn apply_zip_package(
    runtime: Runtime,
    zip_path: &Path,
    version: &str,
    electron_version: Option<&str>,
    updater_version: Option<&str>,
    activate: bool,
) -> anyhow::Result<()> {
    let dest = crate::layout::install_root(runtime, version);
    if dest.exists() {
        tokio::fs::remove_dir_all(&dest).await.ok();
    }

    extract_zip_package(zip_path, &dest).await?;
    if exe_in_app_dir(&dest).is_none() {
        tokio::fs::remove_dir_all(&dest).await.ok();
        anyhow::bail!("The {:?} package has no app to launch", runtime);
    }
    crate::layout::set_current_version(runtime, version);

    if activate {
        crate::layout::set_active_runtime(runtime)
            .map_err(|error| anyhow::anyhow!("Could not switch: {}", error))?;
    }

    finish_apply(runtime, version, electron_version);
    crate::layout::adopt_updater_from(&dest, updater_version);

    #[cfg(target_os = "windows")]
    {
        let _ = crate::install::rewrite_windows_shortcuts();
        let _ = crate::install::register_windows_uninstall_entry();
    }

    tokio::fs::remove_file(zip_path).await.ok();
    relaunch_bootstrapper();
}

pub async fn extract_zip_package(zip_path: &Path, dest: &Path) -> anyhow::Result<()> {
    use std::io::Read;
    use zip::ZipArchive;

    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    tokio::fs::create_dir_all(dest).await?;
    let file = std::fs::File::open(zip_path)?;
    let mut archive = ZipArchive::new(file)?;

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let raw_name = entry.name().to_string();
        let normalized = raw_name.replace('\\', "/");
        let is_dir = normalized.ends_with('/');
        #[cfg(unix)]
        let unix_mode = entry.unix_mode();

        #[cfg(unix)]
        let is_symlink = unix_mode
          .map(|mode| mode & 0o170000 == 0o120000)
          .unwrap_or(false);

        let Some(relative) = sanitize_zip_entry(&normalized) else {
            continue;
        };

        if is_apple_double(&relative) {
            continue;
        }

        let out_path = dest.join(&relative);

        if is_dir {
            tokio::fs::create_dir_all(&out_path).await.ok();
            continue;
        }

        if let Some(parent) = out_path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }

        #[cfg(unix)]
        if is_symlink {
          use std::os::unix::fs::symlink;

          let mut target = String::new();
          entry.read_to_string(&mut target)?;

          let target = target.trim_end_matches('\0');

          if Path::new(target).is_absolute() || target.split("/").any(|c| c == "..") {
            anyhow::bail!("Invalid symlink target: {}", target);
          }

          symlink(target, &out_path)?;

          continue;
        }

        let mut buffer = Vec::new();
        entry.read_to_end(&mut buffer)?;
        tokio::fs::write(&out_path, buffer).await?;

       #[cfg(unix)]
        {
            let mode = unix_mode.map(|mode| mode & 0o7777).or_else(|| {
                normalized
                    .contains("Contents/MacOS/")
                    .then_some(0o755)
            });
            if let Some(mode) = mode {
                tokio::fs::set_permissions(&out_path, std::fs::Permissions::from_mode(mode))
                    .await?;
            }
        }
    }

    info!("Extracted {} → {}", zip_path.display(), dest.display());
    Ok(())
}

fn sanitize_zip_entry(normalized: &str) -> Option<std::path::PathBuf> {
    let trimmed = normalized.trim();
    let trimmed = trimmed.strip_prefix("./").unwrap_or(trimmed);
    if trimmed.is_empty() {
        return None;
    }

    let mut path = std::path::PathBuf::new();
    for component in trimmed.split('/') {
        if component.is_empty() || component == "." {
            continue;
        }
        if component == ".." {
            return None;
        }
        path.push(component);
    }

    if path.as_os_str().is_empty() {
        None
    } else {
        Some(path)
    }
}

fn is_apple_double(relative: &Path) -> bool {
    let in_macosx = relative
        .components()
        .next()
        .is_some_and(|c| c.as_os_str() == "__MACOSX");
    let dot_underscore = relative
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with("._"));
    in_macosx || dot_underscore
}

fn update_format(path: &std::path::Path) -> String {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    if name.ends_with(".appimage") {
        return "AppImage".to_string();
    }
    if name.ends_with(".deb") {
        return "deb".to_string();
    }
    if name.ends_with(".rpm") {
        return "rpm".to_string();
    }
    if name.ends_with(".pacman")
        || name.ends_with(".pkg.tar.zst")
        || name.ends_with(".pkg.tar.xz")
        || name.ends_with(".pkg.tar.gz")
    {
        return "pacman".to_string();
    }
    if name.ends_with(".zip") {
        return "zip".to_string();
    }
    if name.ends_with(".asar") {
        return "asar".to_string();
    }
    if name.ends_with(".dmg") {
        return "dmg".to_string();
    }

    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_string()
}

#[cfg(target_os = "linux")]
fn close_inherited_descriptors_on_exec() {
    let Ok(entries) = std::fs::read_dir("/proc/self/fd") else {
        return;
    };
    let descriptors: Vec<i32> = entries
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse::<i32>().ok())
        .filter(|descriptor| *descriptor > 2)
        .collect();

    for descriptor in descriptors {
        unsafe {
            let flags = libc::fcntl(descriptor, libc::F_GETFD);
            if flags >= 0 {
                libc::fcntl(descriptor, libc::F_SETFD, flags | libc::FD_CLOEXEC);
            }
        }
    }
}

#[cfg(unix)]
fn relaunch_bootstrapper() -> ! {
    #[cfg(target_os = "linux")]
    let executable = match std::env::var_os("APPIMAGE") {
        Some(appimage_path) => {
            close_inherited_descriptors_on_exec();
            PathBuf::from(appimage_path)
        }
        None => crate::layout::bootstrapper_at_data_root(),
    };

    #[cfg(not(target_os = "linux"))]
    let executable = crate::layout::bootstrapper_at_data_root();

    info!("Relaunching bootstrapper: {}", executable.display());
    std::thread::sleep(std::time::Duration::from_secs(1));
    use std::os::unix::process::CommandExt;
    let error = std::process::Command::new(&executable)
        .args(forwarded_links())
        .exec();
    log::error!("Failed to relaunch {}: {}", executable.display(), error);
    panic!("Failed to re-exec: {}", error);
}

#[cfg(windows)]
fn relaunch_bootstrapper() -> ! {
    let exe = crate::layout::bootstrapper_relaunch_path();
    use std::os::windows::process::CommandExt;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x01000000;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x00000200;

    info!("Relaunching bootstrapper: {}", exe.display());
    std::thread::sleep(std::time::Duration::from_secs(1));
    std::process::Command::new(&exe)
        .args(forwarded_links())
        .creation_flags(CREATE_BREAKAWAY_FROM_JOB | CREATE_NEW_PROCESS_GROUP)
        .spawn()
        .inspect_err(|error| log::error!("Failed to relaunch {}: {}", exe.display(), error))
        .expect("Failed to relaunch bootstrapper");
    std::process::exit(0);
}

const PROCESS_END_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

#[cfg(target_os = "macos")]
fn own_app_bundle() -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?;
    let executable = std::fs::canonicalize(&executable).unwrap_or(executable);
    executable
        .ancestors()
        .find(|ancestor| {
            ancestor
                .extension()
                .is_some_and(|extension| extension == "app")
        })
        .map(Path::to_path_buf)
}

fn is_mutualzz_executable(executable: &Path) -> bool {
    let root = crate::layout::data_root();
    let root = std::fs::canonicalize(&root).unwrap_or(root);
    let executable = std::fs::canonicalize(executable).unwrap_or_else(|_| executable.to_path_buf());

    #[cfg(target_os = "macos")]
    if own_app_bundle().is_some_and(|bundle| executable.starts_with(bundle)) {
        return true;
    }

    #[cfg(windows)]
    {
        let root = root.to_string_lossy().to_lowercase();
        let executable = executable.to_string_lossy().to_lowercase();
        Path::new(&executable).starts_with(Path::new(&root))
    }

    #[cfg(not(windows))]
    executable.starts_with(&root)
}

#[cfg(target_os = "linux")]
fn process_executable(pid: u32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/exe")).ok()
}

#[cfg(target_os = "macos")]
fn process_executable(pid: u32) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let mut buffer = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let length = unsafe {
        libc::proc_pidpath(
            pid as libc::c_int,
            buffer.as_mut_ptr().cast(),
            buffer.len() as u32,
        )
    };
    if length <= 0 {
        return None;
    }
    buffer.truncate(length as usize);
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(&buffer)))
}

#[cfg(unix)]
async fn wait_for_process_exit(pid: u32, timeout: std::time::Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let alive = unsafe { libc::kill(pid as libc::pid_t, 0) } == 0
            || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
        if !alive {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

#[cfg(unix)]
pub async fn close_process(pid: u32, grace: std::time::Duration) -> bool {
    if wait_for_process_exit(pid, grace).await {
        return true;
    }
    let executable = process_executable(pid);
    if !executable.as_deref().is_some_and(is_mutualzz_executable) {
        warn!(
            "Process {} is not a Mutualzz app ({:?}), leaving it running",
            pid, executable
        );
        return false;
    }
    warn!(
        "Mutualzz (pid {}) did not close in {:?}, ending it",
        pid, grace
    );
    if unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) } != 0 {
        warn!(
            "Could not end pid {}: {}",
            pid,
            std::io::Error::last_os_error()
        );
    }
    wait_for_process_exit(pid, PROCESS_END_TIMEOUT).await
}

#[cfg(windows)]
pub async fn close_process(pid: u32, grace: std::time::Duration) -> bool {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
        PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
        PROCESS_TERMINATE,
    };
    let milliseconds =
        |duration: std::time::Duration| u32::try_from(duration.as_millis()).unwrap_or(u32::MAX);
    tokio::task::spawn_blocking(move || unsafe {
        let mut can_end = true;
        let mut process = OpenProcess(
            PROCESS_SYNCHRONIZE | PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        );
        if process.is_null() {
            can_end = false;
            process = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        }
        if process.is_null() {
            return true;
        }
        let closed = if WaitForSingleObject(process, milliseconds(grace)) == WAIT_OBJECT_0 {
            true
        } else if !can_end {
            warn!("Mutualzz (pid {}) did not close and cannot be ended", pid);
            false
        } else {
            let mut buffer = vec![0u16; 32_768];
            let mut length = buffer.len() as u32;
            let executable = (QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                buffer.as_mut_ptr(),
                &mut length,
            ) != 0)
                .then(|| PathBuf::from(std::ffi::OsString::from_wide(&buffer[..length as usize])));
            if !executable.as_deref().is_some_and(is_mutualzz_executable) {
                warn!(
                    "Process {} is not a Mutualzz app ({:?}), leaving it running",
                    pid, executable
                );
                false
            } else {
                warn!(
                    "Mutualzz (pid {}) did not close in {:?}, ending it",
                    pid, grace
                );
                if TerminateProcess(process, 1) == 0 {
                    warn!(
                        "Could not end pid {}: {}",
                        pid,
                        std::io::Error::last_os_error()
                    );
                }
                WaitForSingleObject(process, milliseconds(PROCESS_END_TIMEOUT)) == WAIT_OBJECT_0
            }
        };
        CloseHandle(process);
        closed
    })
    .await
    .unwrap_or(false)
}

fn forwarded_links() -> impl Iterator<Item = String> {
    std::env::args().filter(|argument| argument.starts_with("mutualzz://"))
}

pub fn asar_dest_path() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        return install_dir()
            .join("Contents")
            .join("Resources")
            .join("app.asar");
    }

    #[cfg(not(target_os = "macos"))]
    {
        install_dir().join("resources").join("app.asar")
    }
}

pub async fn apply_asar_update(asar_path: &std::path::Path, version: &str) -> anyhow::Result<()> {
    let dest = asar_dest_path();

    info!(
        "Hot-swapping asar {} → {}",
        asar_path.display(),
        dest.display()
    );

    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent).await.ok();
    }

    let tmp = dest.with_extension("asar.new");
    tokio::fs::copy(asar_path, &tmp).await?;
    tokio::fs::rename(&tmp, &dest).await?;
    tokio::fs::remove_file(asar_path).await.ok();

    crate::update::set_installed_version(Runtime::Electron, version);
    std::fs::write(
        crate::layout::just_updated_path(Runtime::Electron),
        version.as_bytes(),
    )
    .ok();
    info!("Asar hot-swap applied");
    Ok(())
}

#[cfg(windows)]
pub fn set_app_user_model_id() {
    use std::os::windows::ffi::OsStrExt;

    let wide: Vec<u16> = std::ffi::OsStr::new("com.mutualzz.app")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    #[link(name = "shell32")]
    extern "system" {
        fn SetCurrentProcessExplicitAppUserModelID(app_id: *const u16) -> i32;
    }

    unsafe {
        SetCurrentProcessExplicitAppUserModelID(wide.as_ptr());
    }
}

#[cfg(target_os = "linux")]
async fn apply_appimage(
    appimage_path: &std::path::Path,
    _install_dir: &std::path::Path,
) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    use tokio::fs;

    let dest = match std::env::var("APPIMAGE") {
        Ok(current_appimage) => PathBuf::from(current_appimage),
        Err(_) => {
            return Err(anyhow::anyhow!(
                "AppImage update requires running from an AppImage"
            ));
        }
    };

    let tmp = dest.with_extension("update.AppImage");
    fs::copy(appimage_path, &tmp).await?;

    let mut perms = fs::metadata(&tmp).await?.permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&tmp, perms).await?;

    fs::rename(&tmp, &dest).await?;

    fs::remove_file(appimage_path).await.ok();
    info!("Linux AppImage applied to {}", dest.display());
    Ok(())
}
