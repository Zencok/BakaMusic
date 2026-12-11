//! BakaMusic PC desktop host library (Tauri v2).

pub mod commands;
pub mod dlna;
pub mod downloader;
pub mod dovi;
pub mod migration;
pub mod platform;
mod playback_events;
pub mod shortcuts;
pub mod smtc;
pub mod state;
pub mod taskbar;
pub mod themepack;
pub mod transcode;
pub mod tray;
pub mod updater;
pub mod video;
pub mod watcher;
pub mod webdav;
#[cfg(windows)]
mod webview_visibility;

use serde_json::json;
use state::AppState;
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder, WindowEvent,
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

fn read_saved_size(
    storage: &baka_storage::BakaStorage,
    key: &str,
    min_w: f64,
    min_h: f64,
    max_w: f64,
    max_h: f64,
) -> Option<(f64, f64)> {
    let val = storage.get_config(key).ok().flatten()?;
    let w = val.get("width").and_then(|v| v.as_f64())?;
    let h = val.get("height").and_then(|v| v.as_f64())?;
    if !w.is_finite() || !h.is_finite() || w < min_w || h < min_h {
        return None;
    }
    Some((w.clamp(min_w, max_w), h.clamp(min_h, max_h)))
}

fn read_saved_position(storage: &baka_storage::BakaStorage, key: &str) -> Option<(f64, f64)> {
    let val = storage.get_config(key).ok().flatten()?;
    let x = val.get("x").and_then(|v| v.as_f64())?;
    let y = val.get("y").and_then(|v| v.as_f64())?;
    if !x.is_finite() || !y.is_finite() || x < -4000.0 || x > 8000.0 || y < -2000.0 || y > 4000.0 {
        return None;
    }
    Some((x, y))
}

fn resolve_data_dir(app: &tauri::App) -> Result<std::path::PathBuf, std::io::Error> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let portable = dir.join("portable");
            if portable.is_dir() {
                return Ok(portable.join("userData"));
            }
        }
    }
    app.path()
        .app_data_dir()
        .map_err(|e| std::io::Error::other(format!("failed to resolve app data dir: {e}")))
}

/// Create `lyrics` or `minimode` windows lazily on first use instead of spawning
/// three WebView2 processes at cold start. Mini mode is prepared after startup.
fn ensure_aux_window(app: &AppHandle, label: &str) -> Result<WebviewWindow, String> {
    // Preparation and a user request can race; build each auxiliary window once.
    static CREATION: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = CREATION.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(existing) = app.get_webview_window(label) {
        return Ok(existing);
    }
    let storage = &app.state::<AppState>().storage;
    match label {
        "lyrics" => {
            let (w, h) = read_saved_size(storage, "private.lyricWindowSize", 420.0, 88.0, 2560.0, 600.0)
                .unwrap_or((940.0, 180.0));
            let mut builder = WebviewWindowBuilder::new(app, "lyrics", WebviewUrl::App("lyrics.html".into()))
                .title("BakaMusic Lyrics")
                .inner_size(w, h)
                .min_inner_size(420.0, 88.0)
                .resizable(true)
                .decorations(false)
                .transparent(true)
                .always_on_top(true)
                .skip_taskbar(true)
                .shadow(false)
                .visible(false);
            if let Some((x, y)) = read_saved_position(storage, "private.lyricWindowPosition") {
                builder = builder.position(x, y);
            }
            let win = builder
                .build()
                .map_err(|e| format!("failed to create lyrics window: {e}"))?;
            let locked = storage
                .get_config("lyric.lockLyric")
                .ok()
                .flatten()
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if locked {
                let _ = platform::set_lyrics_click_through(&win, true);
            }
            Ok(win)
        }
        "minimode" => {
            let mut builder =
                WebviewWindowBuilder::new(app, "minimode", WebviewUrl::App("minimode.html".into()))
                    .title("BakaMusic Mini")
                    .inner_size(360.0, 104.0)
                    .resizable(false)
                    .decorations(false)
                    .transparent(true)
                    .background_color(tauri::window::Color(0, 0, 0, 0))
                    .shadow(false)
                    .always_on_top(true)
                    .skip_taskbar(true)
                    .visible(false);
            if let Some((x, y)) = read_saved_position(storage, "private.minimodeWindowPosition") {
                builder = builder.position(x, y);
            }
            builder
                .build()
                .map_err(|e| format!("failed to create minimode window: {e}"))
        }
        _ => Err(format!("Unknown auxiliary window label '{label}'")),
    }
}

fn verify_release_assets<R: tauri::Runtime>(context: &tauri::Context<R>) -> Result<serde_json::Value, String> {
    if tauri::is_dev() {
        return Err("This executable uses a development server instead of embedded assets".into());
    }
    let pages = ["index.html", "lyrics.html", "minimode.html"];
    for page in pages {
        let bytes = context.assets().get(&page.into())
            .ok_or_else(|| format!("Missing embedded page: {page}"))?;
        let html = std::str::from_utf8(&bytes).map_err(|e| e.to_string())?;
        if html.contains("@vite/client") || html.contains("localhost:1420") {
            return Err(format!("Development entry embedded in {page}"));
        }
        let mut scripts = 0;
        for asset in html.split('"').filter(|part| part.starts_with("/assets/")) {
            if asset.ends_with(".js") { scripts += 1; }
            if context.assets().get(&asset.into()).is_none_or(|bytes| bytes.is_empty()) {
                return Err(format!("Missing embedded asset referenced by {page}: {asset}"));
            }
        }
        if scripts == 0 {
            return Err(format!("No production scripts embedded for {page}"));
        }
    }
    Ok(json!({ "production": true, "assets": pages }))
}

pub fn run() {
    let context = tauri::generate_context!();
    let args: Vec<_> = std::env::args_os().collect();
    if let Some(index) = args.iter().position(|arg| arg == "--verify-release-assets") {
        let result = (|| -> Result<(), String> {
            let report_path = args.get(index + 1).ok_or("Missing release verification report path")?;
            let report = verify_release_assets(&context)?;
            std::fs::write(report_path, serde_json::to_vec(&report).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())
        })();
        if let Err(error) = result {
            eprintln!("Release asset verification failed: {error}");
            std::process::exit(1);
        }
        return;
    }
    let builder = tauri::Builder::default();
    #[cfg(windows)]
    let builder = builder.plugin(webview_visibility::plugin());
    builder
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
            let data_dir = resolve_data_dir(app)?;
            let state = AppState::initialize(data_dir, app.handle().clone())
                .map_err(std::io::Error::other)?;

            let artwork_thumb_mode = state
                .storage
                .get_config("normal.taskbarThumb")
                .ok()
                .flatten()
                .and_then(|v| v.as_str().map(|s| s == "artwork"))
                .unwrap_or(false);
            let saved_main_size =
                read_saved_size(&state.storage, "private.mainWindowSize", 900.0, 600.0, 3840.0, 2160.0);
            let restore_minimode = state
                .storage
                .get_config("private.minimode")
                .ok()
                .flatten()
                .and_then(|v| v.as_bool())
                .unwrap_or(false);

            if let Some(main_win) = app.get_webview_window("main") {
                if let Some((w, h)) = saved_main_size {
                    let _ = main_win.set_size(LogicalSize::new(w, h));
                }
                state.smtc.attach(app.handle().clone(), &main_win);
                taskbar::attach_taskbar_controls(
                    app.handle().clone(),
                    &main_win,
                    artwork_thumb_mode,
                );
            }

            app.manage(state);

            if restore_minimode {
                let handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    if let Err(error) = commands::change_window_visibility(handle, "minimode".into(), Some(true)).await {
                        eprintln!("Failed to restore mini mode: {}", error.message);
                    }
                });
            }

            // Pay the WebView cold-start cost in the background, after the main
            // window starts. Keep it hidden; visibility remains user controlled.
            let mini_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                let result = tauri::async_runtime::spawn_blocking(move || {
                    ensure_aux_window(&mini_handle, "minimode")
                }).await;
                match result {
                    Ok(Ok(_)) => {}
                    Ok(Err(error)) => eprintln!("Failed to prepare mini mode: {error}"),
                    Err(error) => eprintln!("Mini mode preparation failed: {error}"),
                }
            });

            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let state = handle.state::<AppState>();
                let _ = migration::migrate_legacy_plugins_if_needed(&state).await;
                let _ = state.restore_enabled_plugins().await;
                let _ = handle.emit(commands::EVENT_PLUGINS_UPDATED, state.all_plugin_descriptors());
            });

            // Windows fullscreen app/game guard: drop desktop lyric always-on-top during fullscreen
            #[cfg(target_os = "windows")]
            {
                let fs_handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    let mut was_suppressed = false;
                    let mut interval =
                        tokio::time::interval(std::time::Duration::from_secs(1));
                    loop {
                        interval.tick().await;
                        let Some(lyrics_win) = fs_handle.get_webview_window("lyrics") else {
                            was_suppressed = false;
                            continue;
                        };
                        if !lyrics_win.is_visible().unwrap_or(false) {
                            was_suppressed = false;
                            continue;
                        }
                        let suppressed = platform::is_fullscreen_app_active();
                        if suppressed != was_suppressed {
                            was_suppressed = suppressed;
                            let _ = lyrics_win.set_always_on_top(!suppressed);
                        }
                    }
                });
            }

            tray::setup_tray(app)?;
            Ok(())
        })
        .on_window_event(|window, event| {
            let label = window.label();
            match event {
                WindowEvent::CloseRequested { api, .. } if label == "main" => {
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
                WindowEvent::Resized(phys_size) => {
                    let scale = window.scale_factor().unwrap_or(1.0).max(0.5);
                    let logical: LogicalSize<f64> = phys_size.to_logical(scale);
                    if label == "main"
                        && !window.is_minimized().unwrap_or(false)
                        && !window.is_maximized().unwrap_or(false)
                        && logical.width >= 800.0
                        && logical.height >= 500.0
                    {
                        let _ = window.app_handle().state::<AppState>().storage.set_config(
                            "private.mainWindowSize",
                            &json!({
                                "width": logical.width.round() as i64,
                                "height": logical.height.round() as i64,
                            }),
                        );
                    } else if label == "lyrics"
                        && logical.width >= 420.0
                        && logical.height >= 88.0
                    {
                        let _ = window.app_handle().state::<AppState>().storage.set_config(
                            "private.lyricWindowSize",
                            &json!({
                                "width": logical.width.round() as i64,
                                "height": logical.height.round() as i64,
                            }),
                        );
                    }
                }
                WindowEvent::Moved(phys_pos) => {
                    if label == "lyrics" || label == "minimode" {
                        let scale = window.scale_factor().unwrap_or(1.0).max(0.5);
                        let logical: LogicalPosition<f64> = phys_pos.to_logical(scale);
                        if logical.x > -3000.0 && logical.y > -2000.0 {
                            let key = if label == "lyrics" {
                                "private.lyricWindowPosition"
                            } else {
                                "private.minimodeWindowPosition"
                            };
                            let _ = window.app_handle().state::<AppState>().storage.set_config(
                                key,
                                &json!({
                                    "x": logical.x.round() as i64,
                                    "y": logical.y.round() as i64,
                                }),
                            );
                        }
                    }
                }
                _ => {}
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
            video::video_proxy_register,
            video::video_proxy_release,
            dovi::dovi_open,
            dovi::dovi_probe,
            dovi::dovi_command,
            dovi::dovi_close,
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
            commands::local_read_track,
            commands::local_read_lyric,
            commands::fs_trash,
        ])
        .build(context)
        .expect("error while building BakaMusic Tauri application")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                if let Some(state) = app.try_state::<AppState>() {
                    state.playback_events.stop();
                }
            }
        });
}
