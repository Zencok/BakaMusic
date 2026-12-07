//! Domain-scoped Tauri v2 commands with explicit per-window caller checks.

use crate::{platform, state::AppState};
use baka_playback::{
    AudioOutputDevice, PlaybackCapabilities, PlaybackCommand, PlaybackSnapshot,
};
use baka_plugin_service::{LoadPluginRequest, PluginDescriptor, SearchRequest};
use baka_storage::StoredPlugin;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};

pub const EVENT_PLUGINS_UPDATED: &str = "baka://plugins/updated";
pub const EVENT_PLAYBACK_SNAPSHOT: &str = "baka://playback/snapshot";
pub const EVENT_CONFIG_UPDATED: &str = "baka://config/updated";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandError {
    pub code: String,
    pub message: String,
}

impl CommandError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: baka_logging::redact(&message.into()),
        }
    }

    pub fn forbidden(window_label: &str) -> Self {
        Self::new(
            "forbidden_window",
            format!("Window '{window_label}' is not permitted to invoke this command"),
        )
    }
}

pub type CmdResult<T> = Result<T, CommandError>;

fn assert_window(window: &WebviewWindow, allowed: &[&str]) -> CmdResult<()> {
    let label = window.label();
    if allowed.contains(&label) {
        Ok(())
    } else {
        Err(CommandError::forbidden(label))
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub name: String,
    pub version: String,
    pub platform: String,
    pub arch: String,
    pub runtime: String,
    pub window_label: String,
}

#[tauri::command]
pub fn app_info(window: WebviewWindow) -> AppInfo {
    AppInfo {
        name: "BakaMusic".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        platform: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        runtime: baka_plugin_service::RUNTIME_NAME.into(),
        window_label: window.label().to_owned(),
    }
}

#[tauri::command]
pub fn config_get_all(state: State<'_, AppState>) -> CmdResult<Map<String, Value>> {
    state
        .storage
        .get_all_config()
        .map_err(|e| CommandError::new("storage_error", e.to_string()))
}

#[tauri::command]
pub fn config_set(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    key: String,
    value: Value,
) -> CmdResult<()> {
    assert_window(&window, &["main"])?;
    if key.trim().is_empty() || key.len() > 256 {
        return Err(CommandError::new("invalid_params", "Invalid config key"));
    }
    state
        .storage
        .set_config(&key, &value)
        .map_err(|e| CommandError::new("storage_error", e.to_string()))?;
    let _ = app.emit(EVENT_CONFIG_UPDATED, json!({ "key": key, "value": value }));
    Ok(())
}

#[tauri::command]
pub fn plugins_list(window: WebviewWindow, state: State<'_, AppState>) -> CmdResult<Vec<PluginDescriptor>> {
    assert_window(&window, &["main"])?;
    Ok(state.plugins.list_loaded())
}

#[tauri::command]
pub async fn plugins_inspect(
    window: WebviewWindow,
    state: State<'_, AppState>,
    code: String,
    settings: Option<Value>,
) -> CmdResult<PluginDescriptor> {
    assert_window(&window, &["main"])?;
    state
        .plugins
        .inspect(&code, settings.unwrap_or_else(|| json!({})))
        .await
        .map_err(|e| CommandError::new(e.code, e.message))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallPluginInput {
    pub code: String,
    #[serde(default)]
    pub source_url: Option<String>,
    #[serde(default)]
    pub settings: Option<Value>,
}

#[tauri::command]
pub async fn plugins_install(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    input: InstallPluginInput,
) -> CmdResult<PluginDescriptor> {
    assert_window(&window, &["main"])?;
    let settings = input.settings.unwrap_or_else(|| json!({}));
    let inspected = state
        .plugins
        .inspect(&input.code, settings.clone())
        .await
        .map_err(|e| CommandError::new(e.code, e.message))?;

    let descriptor = state
        .plugins
        .load(LoadPluginRequest {
            plugin_id: inspected.id.clone(),
            code: input.code.clone(),
            settings: settings.clone(),
            storage_root: state.plugin_storage_root.clone(),
            proxy_url: None,
        })
        .await
        .map_err(|e| CommandError::new(e.code, e.message))?;

    let digest: String = Sha256::digest(input.code.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);

    state
        .storage
        .upsert_plugin(&StoredPlugin {
            id: descriptor.id.clone(),
            source_code: input.code,
            manifest: descriptor.manifest.clone(),
            source_url: input.source_url,
            sha256: digest,
            enabled: true,
            sort_order: 0,
            settings,
            installed_at: now_ms,
        })
        .map_err(|e| CommandError::new("storage_error", e.to_string()))?;

    let _ = app.emit(EVENT_PLUGINS_UPDATED, state.plugins.list_loaded());
    Ok(descriptor)
}

#[tauri::command]
pub fn plugins_uninstall(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    plugin_id: String,
) -> CmdResult<()> {
    assert_window(&window, &["main"])?;
    state.plugins.unload(&plugin_id);
    state
        .storage
        .delete_plugin(&plugin_id)
        .map_err(|e| CommandError::new("storage_error", e.to_string()))?;
    let _ = app.emit(EVENT_PLUGINS_UPDATED, state.plugins.list_loaded());
    Ok(())
}

#[tauri::command]
pub async fn plugins_invoke(
    window: WebviewWindow,
    state: State<'_, AppState>,
    plugin_id: String,
    capability: String,
    request: Value,
) -> CmdResult<Value> {
    assert_window(&window, &["main"])?;
    state
        .plugins
        .invoke(&plugin_id, &capability, request)
        .await
        .map_err(|e| CommandError::new(e.code, e.message))
}

#[tauri::command]
pub async fn plugins_search(
    window: WebviewWindow,
    state: State<'_, AppState>,
    request: SearchRequest,
) -> CmdResult<Value> {
    assert_window(&window, &["main"])?;
    state
        .plugins
        .search(request)
        .await
        .map_err(|e| CommandError::new(e.code, e.message))
}

#[tauri::command]
pub fn playback_capabilities(state: State<'_, AppState>) -> PlaybackCapabilities {
    state.playback.capabilities()
}

#[tauri::command]
pub fn playback_snapshot(state: State<'_, AppState>) -> PlaybackSnapshot {
    state.playback.snapshot()
}

#[tauri::command]
pub async fn playback_devices(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> CmdResult<Vec<AudioOutputDevice>> {
    assert_window(&window, &["main"])?;
    state
        .playback
        .list_audio_devices()
        .await
        .map_err(|e| CommandError::new(e.code, e.message))
}

#[tauri::command]
pub async fn playback_command(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    command: PlaybackCommand,
) -> CmdResult<PlaybackSnapshot> {
    assert_window(&window, &["main", "minimode"])?;
    let snapshot = state
        .playback
        .send(command)
        .await
        .map_err(|e| CommandError::new(e.code, e.message))?;
    let _ = app.emit(EVENT_PLAYBACK_SNAPSHOT, &snapshot);
    Ok(snapshot)
}

#[tauri::command]
pub fn window_toggle(app: AppHandle, window: WebviewWindow, label: String) -> CmdResult<bool> {
    assert_window(&window, &["main", "minimode"])?;
    if !matches!(label.as_str(), "lyrics" | "minimode" | "main") {
        return Err(CommandError::new("invalid_params", "Unknown window label"));
    }
    let target = app
        .get_webview_window(&label)
        .ok_or_else(|| CommandError::new("window_missing", format!("Window '{label}' not found")))?;
    let visible = target
        .is_visible()
        .map_err(|e| CommandError::new("window_error", e.to_string()))?;
    if visible {
        target
            .hide()
            .map_err(|e| CommandError::new("window_error", e.to_string()))?;
        Ok(false)
    } else {
        target
            .show()
            .map_err(|e| CommandError::new("window_error", e.to_string()))?;
        if label == "main" {
            let _ = target.set_focus();
        }
        Ok(true)
    }
}

#[tauri::command]
pub fn window_set_lyrics_click_through(
    app: AppHandle,
    window: WebviewWindow,
    ignore: bool,
) -> CmdResult<()> {
    assert_window(&window, &["main", "lyrics"])?;
    let lyrics = app
        .get_webview_window("lyrics")
        .ok_or_else(|| CommandError::new("window_missing", "Lyrics window not found"))?;
    platform::set_lyrics_click_through(&lyrics, ignore)
        .map_err(|e| CommandError::new("window_error", e))
}
