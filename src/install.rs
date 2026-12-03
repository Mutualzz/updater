use crate::layout;
use crate::platform;
use crate::SplashCmd;
#[cfg(target_os = "windows")]
use log::warn;
use log::{error, info};
#[cfg(target_os = "windows")]
use std::path::Path;
use std::path::PathBuf;

pub async fn run_install(
    splash_tx: std::sync::mpsc::Sender<SplashCmd>,
    zip_path: PathBuf,
    version: String,
) -> anyhow::Result<()> {
    let _ = splash_tx.send(SplashCmd::SetStatus("Installing Mutualzz...".into()));

    layout::ensure_data_dirs();
    let dest = layout::install_root(layout::Runtime::Electron, &version);

    if dest.exists() {
        let _ = tokio::fs::remove_dir_all(&dest).await;
    }

    let _ = splash_tx.send(SplashCmd::SetStatus("Extracting files...".into()));
    platform::extract_zip_package(&zip_path, &dest).await?;

    let version = layout::read_version_from_app_dir(&dest).unwrap_or(version);

    layout::set_current_version(layout::Runtime::Electron, &version);

    #[cfg(target_os = "windows")]
    layout::hoist_windows_update_exe(&dest)?;

    #[cfg(not(target_os = "windows"))]
    {
        let offered_updater = read_resource_version("updater-runtime-version.txt")
            .or_else(|| read_bundled_resource_from_dir(&dest, "updater-runtime-version.txt"));
        layout::adopt_updater_from(&dest, offered_updater.as_deref());
    }

    if let Some(ev) = read_resource_version("electron-runtime-version.txt") {
        crate::update::set_installed_electron_version(&ev);
    } else if let Some(ev) = read_bundled_resource_from_dir(&dest, "electron-runtime-version.txt") {
        crate::update::set_installed_electron_version(&ev);
    }
    crate::update::set_installed_version(layout::Runtime::Electron, &version);

    #[cfg(target_os = "windows")]
    {
        rewrite_windows_shortcuts()?;
        register_windows_uninstall_entry()?;
    }

    std::fs::write(layout::layout_v2_marker(), b"2").ok();
    std::fs::write(
        layout::just_updated_path(layout::Runtime::Electron),
        version.as_bytes(),
    )
    .ok();

    let _ = splash_tx.send(SplashCmd::SetProgress(100.0));
    let _ = splash_tx.send(SplashCmd::SetStatus("Launching Mutualzz...".into()));

    info!("Install complete for version {}", version);
    Ok(())
}

fn read_resource_version(name: &str) -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    for candidate in [dir.join("resources").join(name), dir.join(name)] {
        if candidate.is_file() {
            return std::fs::read_to_string(candidate)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
        }
    }
    None
}

fn read_bundled_resource_from_dir(dir: &std::path::Path, name: &str) -> Option<String> {
    for candidate in [dir.join("resources").join(name), dir.join(name)] {
        if candidate.is_file() {
            return std::fs::read_to_string(candidate)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
        }
    }
    None
}

#[cfg(target_os = "windows")]
pub fn rewrite_windows_shortcuts() -> anyhow::Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x08000000;

    let update_exe = layout::data_root().join("Update.exe");
    let update = update_exe.to_string_lossy();
    let mutualzz = active_app_icon(&update_exe);

    let desktop = dirs::desktop_dir().unwrap_or_else(|| layout::data_root());
    let desktop_lnk = desktop.join("Mutualzz.lnk");
    let start_menu = dirs::data_local_dir()
        .unwrap_or_else(|| layout::data_root())
        .join("Programs")
        .join("Mutualzz");
    std::fs::create_dir_all(&start_menu).ok();
    let start_lnk = start_menu.join("Mutualzz.lnk");

    let ps = format!(
        r#"
$WshShell = New-Object -ComObject WScript.Shell
$desktop = '{desktop}'
$start = '{start}'
$target = '{update}'
$icon = '{icon}'
$d = $WshShell.CreateShortcut($desktop)
$d.TargetPath = $target
$d.IconLocation = $icon
$d.Save()
$s = $WshShell.CreateShortcut($start)
$s.TargetPath = $target
$s.IconLocation = $icon
$s.Save()
"#,
        desktop = desktop_lnk.to_string_lossy().replace('\'', "''"),
        start = start_lnk.to_string_lossy().replace('\'', "''"),
        update = update.replace('\'', "''"),
        icon = mutualzz.to_string_lossy().replace('\'', "''"),
    );

    let status = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &ps,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .status()?;

    if !status.success() {
        error!("Shortcut creation returned {:?}", status.code());
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn active_app_icon(update_exe: &std::path::Path) -> PathBuf {
    let electron_exe = || {
        layout::resolve_runtime_app_dir(layout::Runtime::Electron)
            .map(|app_dir| app_dir.join("mutualzz.exe"))
            .filter(|path| path.is_file())
    };
    let active = platform::launch_runtime();
    layout::resolve_runtime_app_dir(active)
        .map(|app_dir| app_dir.join("mutualzz.exe"))
        .filter(|path| path.is_file())
        .or_else(electron_exe)
        .unwrap_or_else(|| update_exe.to_path_buf())
}

#[cfg(target_os = "windows")]
fn active_display_version() -> Option<String> {
    let active = platform::launch_runtime();
    layout::read_current_version(active)
        .or_else(|| layout::read_current_version(layout::Runtime::Electron))
}

#[cfg(any(target_os = "windows", test))]
fn normalize_registry_data(value_type: &str, data: &str) -> String {
    if value_type == "REG_DWORD" {
        let digits = data
            .trim()
            .trim_start_matches("0x")
            .trim_start_matches("0X");
        if let Ok(number) = u32::from_str_radix(digits, 16) {
            return number.to_string();
        }
    }
    data.trim().to_string()
}

#[cfg(any(target_os = "windows", test))]
fn parse_registry_query(output: &str) -> std::collections::HashMap<String, String> {
    output
        .lines()
        .filter(|line| line.starts_with("    "))
        .filter_map(|line| {
            let mut parts = line.trim_start().splitn(3, "    ");
            let name = parts.next()?.trim();
            let value_type = parts.next()?.trim();
            let data = parts.next().unwrap_or("");
            Some((name.to_string(), normalize_registry_data(value_type, data)))
        })
        .collect()
}

#[cfg(target_os = "windows")]
fn read_uninstall_entry() -> std::collections::HashMap<String, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x08000000;

    std::process::Command::new("reg")
        .args(["query", UNINSTALL_REG_KEY])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| parse_registry_query(&String::from_utf8_lossy(&output.stdout)))
        .unwrap_or_default()
}

#[cfg(target_os = "windows")]
const UNINSTALL_REG_KEY: &str =
    r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Mutualzz";

#[cfg(target_os = "windows")]
pub fn register_windows_uninstall_entry() -> anyhow::Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x08000000;

    let Some(version) = active_display_version() else {
        return Ok(());
    };
    let version = version.as_str();
    let install_dir = layout::data_root();
    let update_exe = install_dir.join("Update.exe");
    let icon = active_app_icon(&update_exe);
    let existing = read_uninstall_entry();

    let uninstall = format!(
        "\"{}\" --uninstall",
        update_exe.to_string_lossy().replace('"', "\\\"")
    );

    let entries: [(&str, &str, &str); 8] = [
        ("DisplayName", "REG_SZ", "Mutualzz"),
        ("DisplayVersion", "REG_SZ", version),
        ("Publisher", "REG_SZ", "Mutualzz"),
        ("InstallLocation", "REG_SZ", &install_dir.to_string_lossy()),
        ("DisplayIcon", "REG_SZ", &icon.to_string_lossy()),
        ("UninstallString", "REG_SZ", &uninstall),
        ("NoModify", "REG_DWORD", "1"),
        ("NoRepair", "REG_DWORD", "1"),
    ];

    for (name, value_type, data) in entries {
        if existing.get(name).map(String::as_str)
            == Some(normalize_registry_data(value_type, data).as_str())
        {
            continue;
        }
        let status = std::process::Command::new("reg")
            .args([
                "add",
                UNINSTALL_REG_KEY,
                "/v",
                name,
                "/t",
                value_type,
                "/d",
                data,
                "/f",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .status()?;

        if !status.success() {
            error!("Uninstall registry write failed for {} ({:?})", name, status.code());
        }
    }

    Ok(())
}

#[cfg(target_os = "windows")]
pub fn run_uninstall() -> anyhow::Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x08000000;

    let root = layout::data_root();
    let desktop = dirs::desktop_dir().unwrap_or_else(|| layout::data_root());
    let desktop_lnk = desktop.join("Mutualzz.lnk");
    let start_menu = dirs::data_local_dir()
        .unwrap_or_else(|| layout::data_root())
        .join("Programs")
        .join("Mutualzz");
    let quote = |path: &Path| path.to_string_lossy().replace('\'', "''");

    let ps = format!(
        r#"
$root = '{root}'
Get-Process -ErrorAction SilentlyContinue |
    Where-Object {{ $_.Id -ne {pid} -and $_.Path -and $_.Path.StartsWith($root + '\', [System.StringComparison]::OrdinalIgnoreCase) }} |
    Stop-Process -Force -PassThru -ErrorAction SilentlyContinue |
    Wait-Process -Timeout 5 -ErrorAction SilentlyContinue
Remove-Item -LiteralPath '{desktop}' -Force -ErrorAction SilentlyContinue
Remove-Item -LiteralPath '{start}' -Recurse -Force -ErrorAction SilentlyContinue
"#,
        root = quote(&root),
        pid = std::process::id(),
        desktop = quote(&desktop_lnk),
        start = quote(&start_menu),
    );

    let _ = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &ps,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .status();

    let registry_deletes: [&[&str]; 3] = [
        &[
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
            "/v",
            "Mutualzz",
            "/f",
        ],
        &[r"HKCU\Software\Classes\mutualzz", "/f"],
        &[UNINSTALL_REG_KEY, "/f"],
    ];
    for arguments in registry_deletes {
        let _ = std::process::Command::new("reg")
            .arg("delete")
            .args(arguments)
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }

    if let Some(roaming) = dirs::config_dir() {
        for name in ["Mutualzz", "mutualzz-desktop"] {
            let folder = roaming.join(name);
            if folder.exists() {
                if let Err(error) = std::fs::remove_dir_all(&folder) {
                    warn!("Could not remove {}: {}", folder.display(), error);
                }
            }
        }
    }

    let running_from_root = std::env::current_exe()
        .map(|exe| path_is_within(&exe, &root))
        .unwrap_or(false);
    if running_from_root {
        schedule_root_removal(&root)?;
    } else if root.exists() {
        std::fs::remove_dir_all(&root)?;
    }

    info!("Uninstall complete");
    Ok(())
}

#[cfg(target_os = "windows")]
fn path_is_within(path: &Path, folder: &Path) -> bool {
    let canonical = |candidate: &Path| {
        std::fs::canonicalize(candidate).unwrap_or_else(|_| candidate.to_path_buf())
    };
    canonical(path).starts_with(canonical(folder))
}

#[cfg(target_os = "windows")]
fn schedule_root_removal(root: &Path) -> anyhow::Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x08000000;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x01000000;

    let command_line = format!(
        "/d /c ping -n 3 127.0.0.1 >nul & rmdir /s /q \"{}\"",
        root.display()
    );
    let working_dir = std::env::temp_dir();
    let spawn = |flags: u32| {
        std::process::Command::new("cmd.exe")
            .raw_arg(&command_line)
            .current_dir(&working_dir)
            .creation_flags(flags)
            .spawn()
    };
    spawn(CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB)
        .or_else(|_| spawn(CREATE_NO_WINDOW))
        .map_err(|error| {
            anyhow::anyhow!(
                "Could not schedule removal of {}: {}",
                root.display(),
                error
            )
        })?;
    Ok(())
}

pub fn bundled_install_zip() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    for name in ["Mutualzz-win.zip", "install.zip"] {
        let path = dir.join(name);
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

pub fn parse_install_args(args: &[String]) -> Option<(PathBuf, String)> {
    let zip = args
        .iter()
        .position(|a| a == "--install")
        .and_then(|pos| args.get(pos + 1))
        .map(PathBuf::from)
        .or_else(bundled_install_zip)?;

    let version = args
        .iter()
        .position(|a| a == "--version")
        .and_then(|p| args.get(p + 1))
        .cloned()
        .or_else(|| read_resource_version("app-version.txt"))
        .filter(|v| v != "0.0.0")
        .unwrap_or_else(|| "0.0.0".to_string());

    Some((zip, version))
}

#[cfg(test)]
mod tests {
    use super::parse_registry_query;

    #[test]
    fn reads_the_values_reg_query_prints() {
        let output = "\r\nHKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Mutualzz\r\n    DisplayName    REG_SZ    Mutualzz\r\n    DisplayIcon    REG_SZ    C:\\Users\\Some One\\AppData\\Local\\Mutualzz\\rust-7.0.0\\mutualzz.exe\r\n    NoModify    REG_DWORD    0x1\r\n    UninstallString    REG_SZ    \"C:\\Mutualzz\\Update.exe\" --uninstall\r\n\r\n";
        let values = parse_registry_query(output);
        assert_eq!(
            values.get("DisplayName").map(String::as_str),
            Some("Mutualzz")
        );
        assert_eq!(
            values.get("DisplayIcon").map(String::as_str),
            Some("C:\\Users\\Some One\\AppData\\Local\\Mutualzz\\rust-7.0.0\\mutualzz.exe")
        );
        assert_eq!(values.get("NoModify").map(String::as_str), Some("1"));
        assert_eq!(
            values.get("UninstallString").map(String::as_str),
            Some("\"C:\\Mutualzz\\Update.exe\" --uninstall")
        );
        assert_eq!(values.len(), 4);
    }
}
