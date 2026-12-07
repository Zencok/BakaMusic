//! Native Windows shell, shortcut (COM IShellLinkW), registry, and uninstall integration.

use std::path::{Path, PathBuf};

pub const APP_NAME: &str = "BakaMusic";
pub const APP_PUBLISHER: &str = "BakaMusic";
pub const APP_IDENTIFIER: &str = "cc.baka.music.desktop";
pub const APP_EXE_NAME: &str = "baka-music-desktop.exe";
pub const UNINSTALL_REG_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\BakaMusic";

pub fn default_install_dir() -> PathBuf {
    if let Some(local_app_data) = dirs::data_local_dir() {
        return local_app_data.join(APP_NAME);
    }
    PathBuf::from(r"C:\Program Files\BakaMusic")
}

pub fn user_data_dir() -> Option<PathBuf> {
    dirs::data_dir().map(|d| d.join(APP_IDENTIFIER))
}

pub fn start_menu_shortcut_path() -> Option<PathBuf> {
    dirs::data_dir().map(|d| {
        d.join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("BakaMusic.lnk")
    })
}

pub fn desktop_shortcut_path() -> Option<PathBuf> {
    dirs::desktop_dir().map(|d| d.join("BakaMusic.lnk"))
}

#[cfg(target_os = "windows")]
pub fn stop_running_instances() {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    for image in [APP_EXE_NAME, "baka-mpv-worker.exe"] {
        let _ = std::process::Command::new("taskkill")
            .args(["/F", "/IM", image])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
    std::thread::sleep(std::time::Duration::from_millis(250));
}

#[cfg(not(target_os = "windows"))]
pub fn stop_running_instances() {}

#[cfg(target_os = "windows")]
pub fn create_shortcut(target_exe: &Path, shortcut_path: &Path, description: &str) -> Result<(), String> {
    use windows::{
        Win32::System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize, IPersistFile,
        },
        Win32::UI::Shell::{IShellLinkW, ShellLink},
        core::{HSTRING, Interface, PCWSTR},
    };

    if let Some(parent) = shortcut_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("failed to create shortcut dir: {e}"))?;
    }

    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let should_uninit = hr.is_ok();

        let result: Result<(), String> = (|| {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("CoCreateInstance(ShellLink) failed: {e}"))?;
            let target_h = HSTRING::from(target_exe.as_os_str());
            link.SetPath(PCWSTR(target_h.as_ptr()))
                .map_err(|e| format!("SetPath failed: {e}"))?;
            if let Some(work_dir) = target_exe.parent() {
                let work_h = HSTRING::from(work_dir.as_os_str());
                let _ = link.SetWorkingDirectory(PCWSTR(work_h.as_ptr()));
            }
            let desc_h = HSTRING::from(description);
            let _ = link.SetDescription(PCWSTR(desc_h.as_ptr()));
            let _ = link.SetIconLocation(PCWSTR(target_h.as_ptr()), 0);

            let persist: IPersistFile = link
                .cast()
                .map_err(|e| format!("cast IPersistFile failed: {e}"))?;
            let link_h = HSTRING::from(shortcut_path.as_os_str());
            persist
                .Save(PCWSTR(link_h.as_ptr()), true)
                .map_err(|e| format!("IPersistFile::Save failed: {e}"))?;
            Ok(())
        })();

        if should_uninit {
            CoUninitialize();
        }
        result
    }
}

#[cfg(not(target_os = "windows"))]
pub fn create_shortcut(_target_exe: &Path, _shortcut_path: &Path, _description: &str) -> Result<(), String> {
    Ok(())
}

#[cfg(target_os = "windows")]
pub fn register_uninstall_entry(
    install_dir: &Path,
    version: &str,
    estimated_kb: u32,
) -> Result<(), String> {
    use winreg::{RegKey, enums::HKEY_CURRENT_USER};

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (key, _) = hkcu
        .create_subkey(UNINSTALL_REG_SUBKEY)
        .map_err(|e| format!("failed to create uninstall registry key: {e}"))?;

    let app_exe = install_dir.join(APP_EXE_NAME);
    let uninst_exe = install_dir.join("uninstall.exe");
    let uninstall_cmd = format!("\"{}\" --uninstall", uninst_exe.display());

    key.set_value("DisplayName", &APP_NAME)
        .map_err(|e| e.to_string())?;
    key.set_value("DisplayVersion", &version)
        .map_err(|e| e.to_string())?;
    key.set_value("Publisher", &APP_PUBLISHER)
        .map_err(|e| e.to_string())?;
    key.set_value("DisplayIcon", &format!("{},0", app_exe.display()))
        .map_err(|e| e.to_string())?;
    key.set_value("InstallLocation", &install_dir.to_string_lossy().as_ref())
        .map_err(|e| e.to_string())?;
    key.set_value("UninstallString", &uninstall_cmd)
        .map_err(|e| e.to_string())?;
    key.set_value("QuietUninstallString", &format!("{uninstall_cmd} --quiet"))
        .map_err(|e| e.to_string())?;
    key.set_value("EstimatedSize", &estimated_kb)
        .map_err(|e| e.to_string())?;
    key.set_value("NoModify", &1u32).map_err(|e| e.to_string())?;
    key.set_value("NoRepair", &1u32).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn register_uninstall_entry(_install_dir: &Path, _version: &str, _estimated_kb: u32) -> Result<(), String> {
    Ok(())
}

#[cfg(target_os = "windows")]
pub fn register_url_protocol(install_dir: &Path) -> Result<(), String> {
    use winreg::{RegKey, enums::HKEY_CURRENT_USER};

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let (proto, _) = hkcu
        .create_subkey(r"Software\Classes\bakamusic")
        .map_err(|e| format!("failed to register bakamusic:// protocol: {e}"))?;
    proto
        .set_value("", &"URL:BakaMusic Protocol")
        .map_err(|e| e.to_string())?;
    proto
        .set_value("URL Protocol", &"")
        .map_err(|e| e.to_string())?;

    let app_exe = install_dir.join(APP_EXE_NAME);
    let (icon_key, _) = proto
        .create_subkey("DefaultIcon")
        .map_err(|e| e.to_string())?;
    icon_key
        .set_value("", &format!("\"{}\",0", app_exe.display()))
        .map_err(|e| e.to_string())?;

    let (cmd_key, _) = proto
        .create_subkey(r"shell\open\command")
        .map_err(|e| e.to_string())?;
    cmd_key
        .set_value("", &format!("\"{}\" \"%1\"", app_exe.display()))
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn register_url_protocol(_install_dir: &Path) -> Result<(), String> {
    Ok(())
}

#[cfg(target_os = "windows")]
pub fn unregister_system_entries() {
    use winreg::{RegKey, enums::HKEY_CURRENT_USER};

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let _ = hkcu.delete_subkey_all(UNINSTALL_REG_SUBKEY);
    let _ = hkcu.delete_subkey_all(r"Software\Classes\bakamusic");
}

#[cfg(not(target_os = "windows"))]
pub fn unregister_system_entries() {}

#[cfg(target_os = "windows")]
pub fn launch_installed_app(install_dir: &Path) -> Result<(), String> {
    let exe = install_dir.join(APP_EXE_NAME);
    std::process::Command::new(&exe)
        .current_dir(install_dir)
        .spawn()
        .map_err(|e| format!("failed to launch {}: {e}", exe.display()))?;
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn launch_installed_app(_install_dir: &Path) -> Result<(), String> {
    Ok(())
}

#[cfg(target_os = "windows")]
pub fn schedule_self_cleanup(install_dir: &Path) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let dir_str = install_dir.to_string_lossy();
    let script = format!("ping 127.0.0.1 -n 2 > nul & rmdir /S /Q \"{dir_str}\"");
    let _ = std::process::Command::new("cmd")
        .args(["/C", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}

#[cfg(not(target_os = "windows"))]
pub fn schedule_self_cleanup(_install_dir: &Path) {}

#[cfg(target_os = "windows")]
pub fn apply_modern_window_style(window: &tao::window::Window) {
    use tao::platform::windows::WindowExtWindows;
    use windows::Win32::{
        Foundation::HWND,
        Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute},
    };

    let hwnd = HWND(window.hwnd() as *mut std::ffi::c_void);
    let pref = DWMWCP_ROUND;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&pref as *const _) as *const std::ffi::c_void,
            std::mem::size_of_val(&pref) as u32,
        );
    }
    let _ = window_vibrancy::apply_acrylic(window, Some((18, 24, 42, 200)));
}

#[cfg(not(target_os = "windows"))]
pub fn apply_modern_window_style(_window: &tao::window::Window) {}
