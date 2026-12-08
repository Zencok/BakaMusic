//! Dynamic system tray menu, live tooltip, and macOS status-bar lyric integration.
//!
//! Mirrors legacy Electron `tray-manager/index.ts`:
//! - Dynamic tooltip (`title - artist` or `BakaMusic`)
//! - Current track header & platform (click -> open detail page)
//! - Play/Pause, Previous, Next
//! - Repeat mode radio submenu (Loop / Queue / Shuffle)
//! - Desktop lyric toggle + Lock/Unlock desktop lyric
//! - Mini mode toggle, Settings shortcut, Quit

use crate::{commands::EVENT_CONFIG_UPDATED, platform, state::AppState};
use serde_json::json;
use std::sync::{Mutex, OnceLock};
use tauri::{
    AppHandle, Emitter, Manager,
    menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};

const TRAY_ID: &str = "main-tray";
const BUS_COMMAND_EVENT: &str = "baka://bus/command";

#[derive(Debug, Clone)]
pub struct TrayViewState {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub platform: Option<String>,
    pub is_playing: bool,
    pub repeat_mode: String,
    pub desktop_lyric_enabled: bool,
    pub desktop_lyric_locked: bool,
    pub status_bar_lyric_enabled: bool,
}

impl Default for TrayViewState {
    fn default() -> Self {
        Self {
            title: None,
            artist: None,
            platform: None,
            is_playing: false,
            repeat_mode: "queue".into(),
            desktop_lyric_enabled: false,
            desktop_lyric_locked: false,
            status_bar_lyric_enabled: false,
        }
    }
}

static TRAY_STATE: OnceLock<Mutex<TrayViewState>> = OnceLock::new();

fn state_lock() -> &'static Mutex<TrayViewState> {
    TRAY_STATE.get_or_init(|| Mutex::new(TrayViewState::default()))
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let taken: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{taken}...")
    } else {
        taken
    }
}

fn sync_config_flags_from_storage(app: &AppHandle, st: &mut TrayViewState) {
    let storage = &app.state::<AppState>().storage;
    st.desktop_lyric_enabled = storage
        .get_config("lyric.enableDesktopLyric")
        .ok()
        .flatten()
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    st.desktop_lyric_locked = storage
        .get_config("lyric.lockLyric")
        .ok()
        .flatten()
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    st.status_bar_lyric_enabled = storage
        .get_config("lyric.enableStatusBarLyric")
        .ok()
        .flatten()
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
}

fn show_main_window(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
    }
}

fn build_menu(app: &AppHandle, st: &TrayViewState) -> tauri::Result<Menu<tauri::Wry>> {
    let menu = Menu::new(app)?;
    let has_track = st.title.as_deref().is_some_and(|t| !t.trim().is_empty());

    if has_track {
        let title = st.title.as_deref().unwrap_or("未知歌曲");
        let full_name = match st.artist.as_deref().filter(|a| !a.trim().is_empty()) {
            Some(artist) => format!("{title} - {artist}"),
            None => title.to_owned(),
        };
        let track_item = MenuItem::with_id(
            app,
            "track_info",
            truncate_chars(&full_name, 16),
            true,
            None::<&str>,
        )?;
        menu.append(&track_item)?;

        if let Some(plat) = st.platform.as_deref().filter(|p| !p.trim().is_empty()) {
            let plat_item = MenuItem::with_id(
                app,
                "track_platform",
                format!("音源: {plat}"),
                true,
                None::<&str>,
            )?;
            menu.append(&plat_item)?;
        }
    } else {
        let empty_item = MenuItem::with_id(
            app,
            "no_track",
            "暂无正在播放的音乐",
            false,
            None::<&str>,
        )?;
        menu.append(&empty_item)?;
    }

    let play_label = if !has_track {
        "播放 / 暂停"
    } else if st.is_playing {
        "暂停"
    } else {
        "播放"
    };
    let toggle_play = MenuItem::with_id(app, "toggle_play", play_label, has_track, None::<&str>)?;
    let prev_track = MenuItem::with_id(app, "prev_track", "上一首", has_track, None::<&str>)?;
    let next_track = MenuItem::with_id(app, "next_track", "下一首", has_track, None::<&str>)?;
    menu.append(&toggle_play)?;
    menu.append(&prev_track)?;
    menu.append(&next_track)?;

    // Repeat mode submenu
    let repeat_loop = CheckMenuItem::with_id(
        app,
        "repeat_loop",
        "单曲循环",
        true,
        st.repeat_mode == "loop",
        None::<&str>,
    )?;
    let repeat_queue = CheckMenuItem::with_id(
        app,
        "repeat_queue",
        "列表循环",
        true,
        st.repeat_mode != "loop" && st.repeat_mode != "shuffle",
        None::<&str>,
    )?;
    let repeat_shuffle = CheckMenuItem::with_id(
        app,
        "repeat_shuffle",
        "随机播放",
        true,
        st.repeat_mode == "shuffle",
        None::<&str>,
    )?;
    let repeat_submenu = Submenu::with_items(
        app,
        "播放模式",
        true,
        &[&repeat_loop, &repeat_queue, &repeat_shuffle],
    )?;
    menu.append(&repeat_submenu)?;

    menu.append(&PredefinedMenuItem::separator(app)?)?;

    let lyric_label = if st.desktop_lyric_enabled {
        "关闭桌面歌词"
    } else {
        "打开桌面歌词"
    };
    let toggle_lyrics = MenuItem::with_id(app, "toggle_lyrics", lyric_label, true, None::<&str>)?;
    menu.append(&toggle_lyrics)?;

    if st.desktop_lyric_enabled {
        let lock_label = if st.desktop_lyric_locked {
            "解锁桌面歌词"
        } else {
            "锁定桌面歌词"
        };
        let lock_lyrics =
            MenuItem::with_id(app, "toggle_lock_lyrics", lock_label, true, None::<&str>)?;
        menu.append(&lock_lyrics)?;
    }

    let toggle_mini = MenuItem::with_id(app, "toggle_minimode", "切换迷你模式", true, None::<&str>)?;
    menu.append(&toggle_mini)?;

    menu.append(&PredefinedMenuItem::separator(app)?)?;

    let show_main = MenuItem::with_id(app, "show", "显示主窗口", true, None::<&str>)?;
    let settings = MenuItem::with_id(app, "open_settings", "设置", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "退出 BakaMusic", true, None::<&str>)?;
    menu.append(&show_main)?;
    menu.append(&settings)?;
    menu.append(&quit)?;

    Ok(menu)
}

fn format_tooltip(st: &TrayViewState) -> String {
    if let Some(title) = st.title.as_deref().filter(|t| !t.trim().is_empty()) {
        if let Some(artist) = st.artist.as_deref().filter(|a| !a.trim().is_empty()) {
            return format!("{title} - {artist}");
        }
        return title.to_owned();
    }
    "BakaMusic".to_owned()
}

pub fn rebuild_tray(app: &AppHandle) {
    let snapshot = {
        let mut st = state_lock().lock().unwrap_or_else(|p| p.into_inner());
        sync_config_flags_from_storage(app, &mut st);
        st.clone()
    };
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    if let Ok(menu) = build_menu(app, &snapshot) {
        let _ = tray.set_menu(Some(menu));
    }
    let _ = tray.set_tooltip(Some(format_tooltip(&snapshot)));
}

pub fn update_playback_info(
    app: &AppHandle,
    title: Option<&str>,
    artist: Option<&str>,
    platform: Option<&str>,
    is_playing: Option<bool>,
    repeat_mode: Option<&str>,
    lyric_text: Option<&str>,
) {
    let mut changed = false;
    let status_bar_enabled;
    {
        let mut st = state_lock().lock().unwrap_or_else(|p| p.into_inner());
        if let Some(t) = title {
            let next = (!t.trim().is_empty()).then(|| t.to_owned());
            if st.title != next {
                st.title = next;
                changed = true;
            }
        }
        if let Some(a) = artist {
            let next = (!a.trim().is_empty()).then(|| a.to_owned());
            if st.artist != next {
                st.artist = next;
                changed = true;
            }
        }
        if let Some(p) = platform {
            let next = (!p.trim().is_empty()).then(|| p.to_owned());
            if st.platform != next {
                st.platform = next;
                changed = true;
            }
        }
        if let Some(playing) = is_playing {
            if st.is_playing != playing {
                st.is_playing = playing;
                changed = true;
            }
        }
        if let Some(mode) = repeat_mode {
            if !mode.is_empty() && st.repeat_mode != mode {
                st.repeat_mode = mode.to_owned();
                changed = true;
            }
        }
        status_bar_enabled = st.status_bar_lyric_enabled;
    }

    if changed {
        rebuild_tray(app);
    }

    #[cfg(target_os = "macos")]
    if let Some(text) = lyric_text {
        if let Some(tray) = app.tray_by_id(TRAY_ID) {
            if status_bar_enabled && !text.trim().is_empty() {
                let _ = tray.set_title(Some(format!(" {text}")));
            } else {
                let _ = tray.set_title(Some(""));
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (lyric_text, status_bar_enabled);
}

pub fn setup_tray(app: &tauri::App) -> tauri::Result<()> {
    let handle = app.handle().clone();
    let initial = {
        let mut st = state_lock().lock().unwrap_or_else(|p| p.into_inner());
        sync_config_flags_from_storage(&handle, &mut st);
        st.clone()
    };
    let menu = build_menu(&handle, &initial)?;

    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .menu(&menu)
        .tooltip(format_tooltip(&initial))
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => show_main_window(app),
            "track_info" | "track_platform" => {
                show_main_window(app);
                let _ = app.emit(
                    BUS_COMMAND_EVENT,
                    json!({ "command": "OpenMusicDetailPage" }),
                );
            }
            "toggle_play" => {
                let _ = app.emit(
                    BUS_COMMAND_EVENT,
                    json!({ "command": "TogglePlayerState" }),
                );
            }
            "prev_track" => {
                let _ = app.emit(BUS_COMMAND_EVENT, json!({ "command": "SkipToPrevious" }));
            }
            "next_track" => {
                let _ = app.emit(BUS_COMMAND_EVENT, json!({ "command": "SkipToNext" }));
            }
            "repeat_loop" | "repeat_queue" | "repeat_shuffle" => {
                let mode = match event.id.as_ref() {
                    "repeat_loop" => "loop",
                    "repeat_shuffle" => "shuffle",
                    _ => "queue",
                };
                let _ = app.emit(
                    BUS_COMMAND_EVENT,
                    json!({ "command": "SetRepeatMode", "data": mode }),
                );
                update_playback_info(app, None, None, None, None, Some(mode), None);
            }
            "toggle_lyrics" => {
                let storage = &app.state::<AppState>().storage;
                let currently_enabled = storage
                    .get_config("lyric.enableDesktopLyric")
                    .ok()
                    .flatten()
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let next = !currently_enabled;
                let _ = storage.set_config("lyric.enableDesktopLyric", &json!(next));
                let _ = app.emit(
                    EVENT_CONFIG_UPDATED,
                    json!({ "key": "lyric.enableDesktopLyric", "value": next }),
                );
                if next {
                    if let Ok(win) = crate::ensure_aux_window(app, "lyrics") {
                        let _ = win.show();
                    }
                } else if let Some(win) = app.get_webview_window("lyrics") {
                    let _ = win.hide();
                }
                rebuild_tray(app);
            }
            "toggle_lock_lyrics" => {
                let storage = &app.state::<AppState>().storage;
                let currently_locked = storage
                    .get_config("lyric.lockLyric")
                    .ok()
                    .flatten()
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let next = !currently_locked;
                let _ = storage.set_config("lyric.lockLyric", &json!(next));
                let _ = app.emit(
                    EVENT_CONFIG_UPDATED,
                    json!({ "key": "lyric.lockLyric", "value": next }),
                );
                if let Some(win) = app.get_webview_window("lyrics") {
                    let _ = platform::set_lyrics_click_through(&win, next);
                }
                rebuild_tray(app);
            }
            "toggle_minimode" => {
                let storage = &app.state::<AppState>().storage;
                let visible_now = if let Some(win) = app.get_webview_window("minimode") {
                    if win.is_visible().unwrap_or(false) {
                        let _ = win.hide();
                        false
                    } else {
                        let _ = win.show();
                        true
                    }
                } else if let Ok(win) = crate::ensure_aux_window(app, "minimode") {
                    let _ = win.show();
                    true
                } else {
                    false
                };
                let _ = storage.set_config("private.minimode", &json!(visible_now));
            }
            "open_settings" => {
                show_main_window(app);
                let _ = app.emit(
                    BUS_COMMAND_EVENT,
                    json!({ "command": "Navigate", "data": "/main/setting" }),
                );
            }
            "quit" => {
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            let should_show = if cfg!(target_os = "linux") {
                matches!(
                    event,
                    TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    }
                )
            } else {
                matches!(
                    event,
                    TrayIconEvent::DoubleClick {
                        button: MouseButton::Left,
                        ..
                    } | TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    }
                )
            };
            if should_show {
                show_main_window(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    let _ = builder.build(app)?;
    Ok(())
}
