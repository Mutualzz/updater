#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod install;
mod layout;
mod platform;
mod splash;
mod update;

use log::{error, info, warn};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub enum SplashCmd {
    SetStatus(String),
    SetProgress(f64),
    HideProgress,
    SetAllowSkip(bool),
    BlockClose(bool),
    Close,
}

fn main() {
    let log_path = std::env::temp_dir().join("mutualzz-updater.log");
    let log_file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .unwrap_or_else(|_| panic!("Failed to open log file: {}", log_path.display()));

    env_logger::Builder::new()
        .filter_level(log::LevelFilter::Info)
        .target(env_logger::Target::Pipe(Box::new(log_file)))
        .init();

    #[cfg(windows)]
    platform::set_app_user_model_id();

    layout::ensure_data_dirs();
    if let Err(e) = layout::migrate_legacy_layout_if_needed() {
        warn!("Legacy layout migration failed: {}", e);
    }

    #[cfg(windows)]
    for runtime in [layout::Runtime::Electron, layout::Runtime::Rust] {
        if let Some(app_dir) = layout::resolve_runtime_app_dir(runtime) {
            let _ = layout::hoist_windows_update_exe(&app_dir);
        }
    }

    #[cfg(windows)]
    {
        if layout::layout_v2_marker().is_file() {
            let _ = install::register_windows_uninstall_entry();
        }
    }

    let args: Vec<String> = std::env::args().collect();
    let splash_fast = args.iter().any(|a| a == "--fast");

    let _lock = acquire_single_instance_lock();

    if args.iter().any(|a| a == "--uninstall") {
        #[cfg(windows)]
        {
            match install::run_uninstall() {
                Ok(()) => std::process::exit(0),
                Err(e) => {
                    error!("Uninstall failed: {}", e);
                    std::process::exit(1);
                }
            }
        }

        #[cfg(not(windows))]
        {
            error!("Uninstall is only supported on Windows");
            std::process::exit(1);
        }
    }

    if args.iter().any(|a| a == "--splash-test") {
        let (tx, rx) = std::sync::mpsc::channel::<SplashCmd>();
        let tick = if splash_fast { 8u64 } else { 30 };
        let pause = if splash_fast { 200u64 } else { 1000 };
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(pause / 2));
            let _ = tx.send(SplashCmd::SetStatus("Checking for updates...".into()));
            std::thread::sleep(std::time::Duration::from_millis(pause));
            for i in 0..=100 {
                let _ = tx.send(SplashCmd::SetProgress(i as f64));
                let _ = tx.send(SplashCmd::SetStatus(update::format_download_status(
                    i as f64,
                    8_000_000,
                    (i as u64) * 1_048_576 / 10,
                    10 * 1_048_576,
                )));
                std::thread::sleep(std::time::Duration::from_millis(tick));
            }
            std::thread::sleep(std::time::Duration::from_millis(pause / 2));
            let _ = tx.send(SplashCmd::SetStatus("Launching Mutualzz...".into()));
            let _ = tx.send(SplashCmd::HideProgress);
            std::thread::sleep(std::time::Duration::from_millis(pause));
            let _ = tx.send(SplashCmd::Close);
        });
        splash::run(rx, None);
        return;
    }

    if should_run_install(&args) {
        let install_args = if args.iter().any(|a| a == "--install") {
            args.clone()
        } else {
            vec![args[0].clone(), "--install".to_string()]
        };

        if let Some((zip_path, version)) = install::parse_install_args(&install_args) {
            info!(
                "--install mode: {} (version: {})",
                zip_path.display(),
                version
            );

            let (splash_tx, splash_rx) = std::sync::mpsc::channel::<SplashCmd>();
            let install_ok = Arc::new(AtomicBool::new(false));
            let install_ok_thread = install_ok.clone();

            std::thread::spawn(move || {
                let rt = tokio::runtime::Runtime::new().expect("Failed to create Tokio runtime");
                rt.block_on(async move {
                    match install::run_install(splash_tx.clone(), zip_path, version).await {
                        Ok(()) => {
                            install_ok_thread.store(true, Ordering::SeqCst);
                            let _ = splash_tx.send(SplashCmd::Close);
                        }
                        Err(e) => {
                            error!("Install failed: {}", e);
                            let _ = splash_tx
                                .send(SplashCmd::SetStatus(format!("Install failed: {}", e)));
                            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                            let _ = splash_tx.send(SplashCmd::Close);
                        }
                    }
                });
            });

            splash::run(splash_rx, None);

            if install_ok.load(Ordering::SeqCst) {
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x01000000;
                    const CREATE_NEW_PROCESS_GROUP: u32 = 0x00000200;

                    let update_exe = layout::bootstrapper_at_data_root();
                    std::process::Command::new(&update_exe)
                        .creation_flags(CREATE_BREAKAWAY_FROM_JOB | CREATE_NEW_PROCESS_GROUP)
                        .spawn()
                        .expect("Failed to launch Update.exe after install");
                    std::process::exit(0);
                }

                #[cfg(not(windows))]
                {
                    platform::exec_into_active_runtime();
                }
            }
        } else {
            error!("Install mode requested but no install package was found");
            let (splash_tx, splash_rx) = std::sync::mpsc::channel::<SplashCmd>();
            let _ = splash_tx.send(SplashCmd::SetStatus(
                "Install failed: package not found".into(),
            ));
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(2));
                let _ = splash_tx.send(SplashCmd::Close);
            });
            splash::run(splash_rx, None);
        }
        return;
    }

    info!("Mutualzz bootstrapper starting");
    update::seed_installed_versions_if_needed();

    let skip_launch = Arc::new(AtomicBool::new(false));
    let (splash_tx, splash_rx) = std::sync::mpsc::channel::<SplashCmd>();
    let splash_tx_async = splash_tx.clone();
    drop(splash_tx);
    let skip_async = skip_launch.clone();

    std::thread::spawn(move || {
        let _splash_release = SplashReleaseGuard(splash_tx_async.clone());
        let rt = tokio::runtime::Runtime::new().expect("Failed to create Tokio runtime");
        rt.block_on(async_main(splash_tx_async, skip_async));
    });

    splash::run(splash_rx, Some(skip_launch));
}

fn should_run_install(args: &[String]) -> bool {
    if args.iter().any(|a| a == "--install") {
        return install::parse_install_args(args).is_some();
    }

    #[cfg(target_os = "windows")]
    {
        let is_setup = std::env::current_exe()
            .ok()
            .and_then(|p| {
                p.file_stem()
                    .map(|s| s.to_string_lossy().to_ascii_lowercase())
            })
            .map(|name| name.contains("setup"))
            .unwrap_or(false);

        if is_setup && install::bundled_install_zip().is_some() {
            return true;
        }
    }

    false
}

fn acquire_single_instance_lock() -> Option<std::fs::File> {
    let lock_path = std::env::temp_dir().join("mutualzz-updater.lock");

    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        match std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .share_mode(0)
            .open(&lock_path)
        {
            Ok(f) => Some(f),
            Err(_) => {
                info!("Another updater instance is already running, exiting");
                std::process::exit(0);
            }
        }
    }

    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        match std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .open(&lock_path)
        {
            Ok(f) => {
                let rc = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
                if rc != 0 {
                    info!("Another updater instance is already running, exiting");
                    std::process::exit(0);
                }
                Some(f)
            }
            Err(e) => {
                warn!("Could not create lock file: {}", e);
                None
            }
        }
    }
}

async fn async_main(
    splash_tx: std::sync::mpsc::Sender<SplashCmd>,
    skip_launch: Arc<AtomicBool>,
) {
    let _ = splash_tx.send(SplashCmd::SetStatus("Checking for updates...".into()));

    handle_pending_runtime(&splash_tx).await;

    if platform::fall_back_from_crashing_rust() {
        let _ = splash_tx.send(SplashCmd::SetStatus(
            "Couldn't start the new Mutualzz, opening classic Mutualzz...".into(),
        ));
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }

    let runtime = platform::launch_runtime();
    info!("Active runtime: {:?}", runtime);

    let _ = splash_tx.send(SplashCmd::BlockClose(true));
    let staged_result = update::apply_staged_or_pending().await;
    let _ = splash_tx.send(SplashCmd::BlockClose(false));
    let applied_in_process = match staged_result {
        Ok(update::StagedApplyOutcome::AppliedInProcess) => true,
        Ok(update::StagedApplyOutcome::None) => false,
        Err(e) => {
            warn!("Staged apply failed: {}", e);
            let _ = splash_tx.send(SplashCmd::SetStatus(format!("Update failed: {}", e)));
            tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
            false
        }
    };

    let skip_check = if applied_in_process {
        true
    } else {
        let marker = layout::just_updated_path(runtime);
        if let Ok(marker_version) = std::fs::read_to_string(&marker) {
            let marker_ver = marker_version.trim();
            let installed = update::get_installed_version(runtime);
            std::fs::remove_file(&marker).ok();

            if marker_ver == installed {
                info!("Just updated to {} — skipping check", installed);
            } else {
                warn!(
                    "Stale marker (marker={}, installed={}) — checking anyway",
                    marker_ver, installed
                );
            }
            marker_ver == installed
        } else {
            false
        }
    };

    if skip_check {
        update::cleanup_update_temp(runtime);
        let _ = splash_tx.send(SplashCmd::SetStatus("Up to date!".into()));
    } else {
        let _ = splash_tx.send(SplashCmd::SetStatus("Checking for updates...".into()));

        match update::check_for_update(runtime).await {
            Ok(Some(manifest)) => {
                info!("Update available: {}", manifest.version);
                let version = manifest.version.clone();

                if let Some(asar) = manifest.asar_update(runtime) {
                    info!("Electron runtime unchanged — using fast asar update");
                    let tx = splash_tx.clone();

                    match update::download_asar_update(&asar, move |percent, bps, dl, total| {
                        let _ = tx.send(SplashCmd::SetProgress(percent));
                        let _ = tx.send(SplashCmd::SetStatus(update::format_download_status(
                            percent, bps, dl, total,
                        )));
                    })
                    .await
                    {
                        Ok(path) => {
                            info!("Asar update downloaded: {}", path.display());
                            let _ = splash_tx.send(SplashCmd::SetProgress(100.0));
                            let _ =
                                splash_tx.send(SplashCmd::SetStatus("Applying update...".into()));
                            let _ = splash_tx.send(SplashCmd::BlockClose(true));

                            let apply_result = platform::apply_asar_update(&path, &version).await;
                            let _ = splash_tx.send(SplashCmd::BlockClose(false));
                            match apply_result {
                                Ok(()) => {
                                    update::cleanup_update_temp(runtime);
                                }
                                Err(e) => {
                                    error!("Failed to apply asar update: {}", e);
                                    update::quarantine(&path);
                                    let _ = splash_tx.send(SplashCmd::SetStatus(format!(
                                        "Update failed: {}",
                                        e
                                    )));
                                    tokio::time::sleep(std::time::Duration::from_millis(1500))
                                        .await;
                                }
                            }
                        }
                        Err(e) => {
                            error!("Asar download failed: {}", e);
                            let _ = splash_tx
                                .send(SplashCmd::SetStatus(format!("Download failed: {}", e)));
                            tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
                        }
                    }
                } else if manifest
                    .package_download_for_current_platform(runtime)
                    .is_some()
                {
                    let electron_version = manifest.electron_version_for_current_platform();
                    let updater_version = manifest.updater_version_for_current_platform();
                    let tx = splash_tx.clone();

                    match update::download_update(
                        &manifest,
                        runtime,
                        move |percent, bps, dl, total| {
                            let _ = tx.send(SplashCmd::SetProgress(percent));
                            let _ = tx.send(SplashCmd::SetStatus(update::format_download_status(
                                percent, bps, dl, total,
                            )));
                        },
                    )
                    .await
                    {
                        Ok(path) => {
                            info!("Update downloaded: {}", path.display());
                            let _ = splash_tx.send(SplashCmd::SetProgress(100.0));
                            let _ =
                                splash_tx.send(SplashCmd::SetStatus("Applying update...".into()));
                            let _ = splash_tx.send(SplashCmd::BlockClose(true));

                            let apply_result = platform::apply_update(
                                runtime,
                                &path,
                                &version,
                                electron_version.as_deref(),
                                updater_version.as_deref(),
                                false,
                            )
                            .await;
                            let _ = splash_tx.send(SplashCmd::BlockClose(false));
                            match apply_result {
                                Ok(()) => {
                                    update::cleanup_update_temp(runtime);
                                }
                                Err(e) => {
                                    error!("Failed to apply update: {}", e);
                                    update::quarantine(&path);
                                    let _ = splash_tx.send(SplashCmd::SetStatus(format!(
                                        "Update failed: {}",
                                        e
                                    )));
                                    tokio::time::sleep(std::time::Duration::from_millis(1500))
                                        .await;
                                }
                            }
                        }
                        Err(e) => {
                            error!("Download failed: {}", e);
                            let _ = splash_tx
                                .send(SplashCmd::SetStatus(format!("Download failed: {}", e)));
                            tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
                        }
                    }
                } else {
                    warn!("No applicable update path for current platform");
                    let _ = splash_tx.send(SplashCmd::SetStatus("Up to date!".into()));
                }
            }
            Ok(None) => {
                info!("No update available");
                let _ = splash_tx.send(SplashCmd::SetStatus("Up to date!".into()));
            }
            Err(e) => {
                warn!("Update check failed: {}", e);
                skip_launch.store(false, Ordering::SeqCst);
                let _ = splash_tx.send(SplashCmd::SetAllowSkip(true));
                let _ = splash_tx.send(SplashCmd::SetStatus(
                    "Offline — hold Space to launch".into(),
                ));

                let deadline =
                    tokio::time::Instant::now() + std::time::Duration::from_millis(1800);
                while tokio::time::Instant::now() < deadline {
                    if skip_launch.load(Ordering::SeqCst) {
                        info!("User skipped offline update check");
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
                }

                let _ = splash_tx.send(SplashCmd::SetAllowSkip(false));
            }
        }
    }

    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    let _ = splash_tx.send(SplashCmd::SetStatus("Launching Mutualzz...".into()));
    let _ = splash_tx.send(SplashCmd::HideProgress);
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;

    #[cfg(windows)]
    {
        platform::exec_into_active_runtime();
    }

    #[cfg(not(windows))]
    {
        let _ = splash_tx.send(SplashCmd::Close);
        platform::exec_into_active_runtime();
    }
}

struct SplashReleaseGuard(std::sync::mpsc::Sender<SplashCmd>);

impl Drop for SplashReleaseGuard {
    fn drop(&mut self) {
        let _ = self.0.send(SplashCmd::BlockClose(false));
        if std::thread::panicking() {
            let _ = self.0.send(SplashCmd::Close);
        }
    }
}

fn switching_status(runtime: layout::Runtime) -> &'static str {
    match runtime {
        layout::Runtime::Rust => "Switching to the new Mutualzz...",
        layout::Runtime::Electron => "Switching to classic Mutualzz...",
    }
}

fn downloading_status(runtime: layout::Runtime) -> &'static str {
    match runtime {
        layout::Runtime::Rust => "Downloading the new Mutualzz...",
        layout::Runtime::Electron => "Downloading classic Mutualzz...",
    }
}

async fn show_error(splash_tx: &std::sync::mpsc::Sender<SplashCmd>, status: String) {
    let _ = splash_tx.send(SplashCmd::BlockClose(false));
    let _ = splash_tx.send(SplashCmd::HideProgress);
    let _ = splash_tx.send(SplashCmd::SetStatus(status));
    tokio::time::sleep(std::time::Duration::from_millis(2000)).await;
}

async fn handle_pending_runtime(splash_tx: &std::sync::mpsc::Sender<SplashCmd>) {
    let Some(pending) = layout::take_pending_runtime() else {
        return;
    };
    info!("Pending runtime request: {:?}", pending);
    if let Some(pid) = pending.pid {
        let _ = splash_tx.send(SplashCmd::SetStatus(
            "Waiting for Mutualzz to close...".into(),
        ));
        if !platform::wait_for_process_exit(pid, std::time::Duration::from_secs(20)).await {
            warn!("Mutualzz (pid {}) did not close, skipping the request", pid);
            return;
        }
    }
    match pending.action {
        layout::PendingAction::Update => apply_pending_runtime_update(&pending, splash_tx).await,
        layout::PendingAction::Switch => switch_runtime(pending.runtime, splash_tx).await,
    }
}

async fn apply_pending_runtime_update(
    pending: &layout::PendingRuntime,
    splash_tx: &std::sync::mpsc::Sender<SplashCmd>,
) {
    let (Some(version), Some(artifact)) = (pending.version.as_deref(), pending.artifact.as_deref())
    else {
        warn!("Pending update without a version or artifact");
        return;
    };
    let artifact_path = layout::packages_dir(pending.runtime).join(artifact);
    if !artifact_path.is_file() {
        warn!(
            "Pending update artifact is missing: {}",
            artifact_path.display()
        );
        return;
    }

    let _ = splash_tx.send(SplashCmd::SetStatus("Applying update...".into()));
    let _ = splash_tx.send(SplashCmd::BlockClose(true));
    let result = platform::apply_update(
        pending.runtime,
        &artifact_path,
        version,
        None,
        pending.updater_version.as_deref(),
        false,
    )
    .await;
    let _ = splash_tx.send(SplashCmd::BlockClose(false));
    if let Err(error) = result {
        error!("Pending update failed: {}", error);
        update::quarantine(&artifact_path);
        show_error(splash_tx, format!("Update failed: {}", error)).await;
    }
}

async fn download_runtime(
    runtime: layout::Runtime,
    splash_tx: &std::sync::mpsc::Sender<SplashCmd>,
) -> anyhow::Result<(std::path::PathBuf, update::UpdateManifest)> {
    let manifest = update::fetch_manifest(runtime).await?;
    let progress_tx = splash_tx.clone();
    let path = update::download_update(
        &manifest,
        runtime,
        move |percent, bps, downloaded, total| {
            let _ = progress_tx.send(SplashCmd::SetProgress(percent));
            let _ = progress_tx.send(SplashCmd::SetStatus(update::format_download_status(
                percent, bps, downloaded, total,
            )));
        },
    )
    .await?;
    Ok((path, manifest))
}

async fn switch_runtime(target: layout::Runtime, splash_tx: &std::sync::mpsc::Sender<SplashCmd>) {
    layout::clear_rust_launch_count();
    if platform::is_runtime_installed(target) {
        let _ = splash_tx.send(SplashCmd::SetStatus(switching_status(target).into()));
        if let Err(error) = layout::set_active_runtime(target) {
            error!("Could not switch runtime: {}", error);
            show_error(splash_tx, format!("Couldn't switch: {}", error)).await;
            return;
        }
        #[cfg(windows)]
        {
            let _ = install::rewrite_windows_shortcuts();
            let _ = install::register_windows_uninstall_entry();
        }
        return;
    }

    let _ = splash_tx.send(SplashCmd::SetStatus(downloading_status(target).into()));
    let (package_path, manifest) = match download_runtime(target, splash_tx).await {
        Ok(downloaded) => downloaded,
        Err(error) => {
            error!("Could not download {:?}: {}", target, error);
            show_error(splash_tx, format!("Couldn't switch: {}", error)).await;
            return;
        }
    };

    let _ = splash_tx.send(SplashCmd::HideProgress);
    let _ = splash_tx.send(SplashCmd::SetStatus(switching_status(target).into()));
    let _ = splash_tx.send(SplashCmd::BlockClose(true));

    let electron_version = manifest.electron_version_for_current_platform();
    let updater_version = manifest.updater_version_for_current_platform();
    let result = platform::apply_update(
        target,
        &package_path,
        &manifest.version,
        electron_version.as_deref(),
        updater_version.as_deref(),
        true,
    )
    .await;
    let _ = splash_tx.send(SplashCmd::BlockClose(false));
    if let Err(error) = result {
        error!("Could not install {:?}: {}", target, error);
        update::quarantine(&package_path);
        show_error(splash_tx, format!("Couldn't switch: {}", error)).await;
    }
}
