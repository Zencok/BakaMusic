//! BakaMusic PC desktop host library (Tauri v2).

pub mod commands;
pub mod platform;
pub mod state;

use state::AppState;
use tauri::{
    Manager,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};

fn setup_tray(app: &tauri::App) -> tauri::Result<()> {
    let show_item = MenuItem::with_id(app, "show", "显示主窗口", true, None::<&str>)?;
    let lyrics_item = MenuItem::with_id(app, "toggle_lyrics", "切换桌面歌词", true, None::<&str>)?;
    let mini_item = MenuItem::with_id(app, "toggle_minimode", "切换迷你模式", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit", "退出 BakaMusic", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show_item, &lyrics_item, &mini_item, &quit_item])?;

    let mut builder = TrayIconBuilder::with_id("main-tray")
        .menu(&menu)
        .tooltip("BakaMusic")
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => {
                if let Some(win) = app.get_webview_window("main") {
                    let _ = win.show();
                    let _ = win.set_focus();
                }
            }
            "toggle_lyrics" => {
                if let Some(win) = app.get_webview_window("lyrics") {
                    if win.is_visible().unwrap_or(false) {
                        let _ = win.hide();
                    } else {
                        let _ = win.show();
                    }
                }
            }
            "toggle_minimode" => {
                if let Some(win) = app.get_webview_window("minimode") {
                    if win.is_visible().unwrap_or(false) {
                        let _ = win.hide();
                    } else {
                        let _ = win.show();
                    }
                }
            }
            "quit" => {
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                if let Some(win) = tray.app_handle().get_webview_window("main") {
                    let _ = win.show();
                    let _ = win.set_focus();
                }
            }
        });

    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    let _ = builder.build(app)?;
    Ok(())
}

pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let data_dir = app
                .path()
                .app_data_dir()
                .map_err(|e| std::io::Error::other(format!("failed to resolve app data dir: {e}")))?;
            let state = AppState::initialize(data_dir).map_err(std::io::Error::other)?;
            app.manage(state);

            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let state = handle.state::<AppState>();
                let _ = state.restore_enabled_plugins().await;
            });

            setup_tray(app)?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::app_info,
            commands::config_get_all,
            commands::config_set,
            commands::plugins_list,
            commands::plugins_inspect,
            commands::plugins_install,
            commands::plugins_uninstall,
            commands::plugins_invoke,
            commands::plugins_search,
            commands::playback_capabilities,
            commands::playback_snapshot,
            commands::playback_devices,
            commands::playback_command,
            commands::window_toggle,
            commands::window_set_lyrics_click_through,
        ])
        .run(tauri::generate_context!())
        .expect("error while running BakaMusic Tauri application");
}
