//! BakaMusic PC desktop host library (Tauri v2).

pub mod commands;
pub mod dlna;
pub mod downloader;
pub mod migration;
pub mod platform;
pub mod shortcuts;
pub mod smtc;
pub mod state;
pub mod taskbar;
pub mod themepack;
pub mod updater;
pub mod watcher;
pub mod webdav;

use serde_json::json;
use state::AppState;
use tauri::{
    AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};

fn dispatch_cli_args(app: &AppHandle, args: &[String]) {
    for raw in args.iter().skip(1) {
        let arg = raw.trim();
        if arg.is_empty() || arg.starts_with('-') {
            continue;
        }
        if arg.starts_with("bakamusic://") {
            if let Ok(url) = reqwest::Url::parse(arg) {
                let mut platform = None;
                let mut id = None;
                let mut quality = None;
                for (k, v) in url.query_pairs() {
                    match k.as_ref() {
                        "platform" => platform = Some(v.into_owned()),
                        "id" => id = Some(v.into_owned()),
                        "quality" => quality = Some(v.into_owned()),
                        _ => {}
                    }
                }
                if let (Some(p), Some(i)) = (platform, id) {
                    let _ = app.emit(
                        "baka://bus/command",
                        json!({
                            "command": "PlayMusicById",
                            "data": { "platform": p, "id": i, "quality": quality },
                        }),
                    );
                }
            }
        } else if std::path::Path::new(arg).exists() {
            let _ = app.emit("baka://app/open-file", json!({ "path": arg }));
        }
    }
}

/// Create `lyrics` or `minimode` windows lazily on first use instead of spawning
/// three WebView2 processes at cold start.
pub fn ensure_aux_window(app: &AppHandle, label: &str) -> Result<WebviewWindow, String> {
    if let Some(existing) = app.get_webview_window(label) {
        return Ok(existing);
    }
    match label {
        "lyrics" => WebviewWindowBuilder::new(app, "lyrics", WebviewUrl::App("lyrics.html".into()))
            .title("BakaMusic Lyrics")
            .inner_size(860.0, 140.0)
            .min_inner_size(420.0, 88.0)
            .resizable(true)
            .decorations(false)
            .transparent(true)
            .always_on_top(true)
            .skip_taskbar(true)
            .shadow(false)
            .visible(false)
            .build()
            .map_err(|e| format!("failed to create lyrics window: {e}")),
        "minimode" => {
            WebviewWindowBuilder::new(app, "minimode", WebviewUrl::App("minimode.html".into()))
                .title("BakaMusic Mini")
                .inner_size(360.0, 104.0)
                .resizable(false)
                .decorations(false)
                .transparent(true)
                .always_on_top(true)
                .skip_taskbar(true)
                .visible(false)
                .build()
                .map_err(|e| format!("failed to create minimode window: {e}"))
        }
        _ => Err(format!("Unknown auxiliary window label '{label}'")),
    }
}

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
                    let _ = win.unminimize();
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
                } else if let Ok(win) = ensure_aux_window(app, "lyrics") {
                    let _ = win.show();
                }
            }
            "toggle_minimode" => {
                if let Some(win) = app.get_webview_window("minimode") {
                    if win.is_visible().unwrap_or(false) {
                        let _ = win.hide();
                    } else {
                        let _ = win.show();
                    }
                } else if let Ok(win) = ensure_aux_window(app, "minimode") {
                    let _ = win.show();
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
                    let _ = win.unminimize();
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
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            if let Some(win) = app.get_webview_window("main") {
                let _ = win.show();
                let _ = win.unminimize();
                let _ = win.set_focus();
            }
            dispatch_cli_args(app, &args);
        }))
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .setup(|app| {
            let data_dir = app
                .path()
                .app_data_dir()
                .map_err(|e| std::io::Error::other(format!("failed to resolve app data dir: {e}")))?;
            let state = AppState::initialize(data_dir, app.handle().clone())
                .map_err(std::io::Error::other)?;

            if let Some(main_win) = app.get_webview_window("main") {
                state.smtc.attach(app.handle().clone(), &main_win);
                taskbar::attach_taskbar_controls(app.handle().clone(), &main_win);
            }

            app.manage(state);

            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let state = handle.state::<AppState>();
                let _ = migration::migrate_legacy_plugins_if_needed(&state).await;
                if let Some(mpv) = state.mpv_backend.clone() {
                    let _ = mpv.refresh_capabilities().await;
                }
                let _ = state.restore_enabled_plugins().await;
                let _ = handle.emit(commands::EVENT_PLUGINS_UPDATED, state.plugins.list_loaded());
            });

            setup_tray(app)?;
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "main" {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    let close_behavior = window
                        .app_handle()
                        .state::<AppState>()
                        .storage
                        .get_config("normal.closeBehavior")
                        .ok()
                        .flatten()
                        .and_then(|v| v.as_str().map(str::to_owned))
                        .unwrap_or_else(|| "minimize".into());
                    if close_behavior != "exit_app" {
                        api.prevent_close();
                        let _ = window.hide();
                    }
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::app_info,
            commands::config_get_all,
            commands::config_set,
            commands::plugins_list,
            commands::plugins_list_installed,
            commands::plugins_inspect,
            commands::plugins_install,
            commands::plugins_install_remote,
            commands::plugins_set_enabled,
            commands::plugins_update_settings,
            commands::plugins_uninstall,
            commands::plugins_list_bindings,
            commands::plugins_set_binding,
            commands::plugins_invoke,
            commands::plugins_search,
            commands::plugins_resolve_media,
            commands::plugins_playback_logs_list,
            commands::plugins_playback_logs_clear,
            commands::playlists_list,
            commands::playlists_create,
            commands::playlists_rename,
            commands::playlists_delete,
            commands::playlists_tracks,
            commands::playlists_add_tracks,
            commands::playlists_remove_track,
            commands::favorites_toggle,
            commands::history_record,
            commands::history_list,
            commands::history_clear,
            commands::local_folders_list,
            commands::local_folders_add,
            commands::local_folders_remove,
            commands::local_tracks_scan,
            commands::local_tracks_list,
            commands::backup_export,
            commands::backup_import,
            commands::playback_capabilities,
            commands::playback_snapshot,
            commands::playback_devices,
            commands::playback_command,
            commands::playback_get_now_playing,
            commands::playback_publish_now_playing,
            commands::window_toggle,
            commands::window_set_lyrics_click_through,
            commands::window_set_visible,
            commands::app_exit,
            commands::app_paths,
            commands::shell_open_external,
            commands::shell_open_path,
            commands::shell_show_in_folder,
            commands::fs_read_text,
            commands::fs_write_text,
            commands::fs_stat,
            commands::fs_remove,
            commands::dialog_open,
            commands::dialog_save,
            commands::plugins_install_local_file,
            commands::plugins_uninstall_all,
            commands::plugins_update_all,
            commands::local_scan_paths,
            commands::download_file,
            commands::download_abort,
            commands::download_probe_size,
            commands::download_fetch_cover,
            commands::download_postprocess,
            commands::download_overwrite_lyric,
            commands::download_transcode,
            commands::themepack_list,
            commands::themepack_read_contents,
            commands::themepack_install_local,
            commands::themepack_install_remote,
            commands::themepack_uninstall,
            commands::webdav_backup,
            commands::webdav_restore,
            commands::shortcut_register,
            commands::shortcut_unregister,
            commands::smtc_update,
            commands::window_set_material,
            commands::watcher_setup,
            commands::watcher_change_paths,
            commands::watcher_close,
            commands::dlna_discover,
            commands::dlna_command,
            commands::app_cache_size,
            commands::app_clear_cache,
            commands::app_check_update,
            commands::proxy_register_qmc2,
            commands::proxy_register_cenc,
            commands::migration_get_pending_renderer_data,
            commands::migration_mark_renderer_done,
            commands::migration_status,
        ])
        .run(tauri::generate_context!())
        .expect("error while running BakaMusic Tauri application");
}
