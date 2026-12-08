//! Domain-scoped Tauri v2 commands with explicit per-window caller checks.

use crate::{
    dlna::{DlnaCommand, DlnaDeviceInfo, DlnaSnapshot},
    downloader::{self, DownloadFileRequest, FetchedCoverImage, PostprocessPayload},
    platform,
    state::{AppState, EVENT_NOW_PLAYING, EVENT_PLAYBACK_SNAPSHOT, NowPlayingState},
    themepack::{self, ThemeContents},
    updater::{self, UpdateCheckResult},
    webdav::{self, WebdavConnection},
};
use std::collections::HashMap;
use baka_local_music::scan_directory;
use baka_playback::{
    AudioOutputDevice, PlaybackCapabilities, PlaybackCommand, PlaybackSnapshot,
};
use baka_plugin_service::{
    LoadPluginRequest, PluginDescriptor, PluginServiceError, SearchRequest,
    remote_fetch::fetch_remote_plugins,
};
use baka_storage::{BackupDocument, HistoryEntry, ResolverBinding, StoredPlaylist, StoredPlugin};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};

pub const EVENT_PLUGINS_UPDATED: &str = "baka://plugins/updated";
pub const EVENT_CONFIG_UPDATED: &str = "baka://config/updated";
pub const EVENT_LIBRARY_UPDATED: &str = "baka://library/updated";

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

fn plugin_err_to_cmd(e: PluginServiceError) -> CommandError {
    CommandError::new(e.failure_code.unwrap_or(e.code), e.message)
}

fn is_public_cc_baka_id(id: &str) -> bool {
    let Some(slug) = id.strip_prefix("cc.baka.") else {
        return false;
    };
    let mut chars = slug.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_lowercase()
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn manifest_has_capability(manifest: &Value, cap: &str) -> bool {
    manifest
        .get("capabilities")
        .and_then(Value::as_array)
        .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some(cap)))
}

fn validate_resolver_binding(
    state: &AppState,
    provider_id: &str,
    resolver_id: &str,
    enforce_public_policy: bool,
) -> CmdResult<()> {
    let provider = state
        .storage
        .get_plugin(provider_id)
        .map_err(|e| CommandError::new("storage_error", e.to_string()))?
        .ok_or_else(|| {
            CommandError::new(
                "permission_denied",
                "The selected provider is not installed",
            )
        })?;
    if !provider.enabled {
        return Err(CommandError::new(
            "permission_denied",
            "The selected provider is disabled",
        ));
    }
    let provider_kind = provider
        .manifest
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("provider");
    let source_id = provider
        .manifest
        .get("sourceId")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if enforce_public_policy
        && (provider_kind != "provider"
            || !is_public_cc_baka_id(&provider.id)
            || source_id.is_empty()
            || !manifest_has_capability(&provider.manifest, "media.prepare"))
    {
        return Err(CommandError::new(
            "permission_denied",
            "Only public cc.baka providers with media.prepare support resolver binding",
        ));
    }

    let resolver = state
        .storage
        .get_plugin(resolver_id)
        .map_err(|e| CommandError::new("storage_error", e.to_string()))?
        .ok_or_else(|| {
            CommandError::new(
                "permission_denied",
                "The selected resolver is unavailable for this music source",
            )
        })?;
    let resolver_kind = resolver
        .manifest
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("");
    let supports_source = resolver
        .manifest
        .get("sources")
        .and_then(Value::as_array)
        .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some(source_id)));
    if !resolver.enabled
        || resolver_kind != "resolver"
        || !manifest_has_capability(&resolver.manifest, "media.resolve")
        || source_id.is_empty()
        || !supports_source
    {
        return Err(CommandError::new(
            "permission_denied",
            "The selected resolver is unavailable for this music source",
        ));
    }
    Ok(())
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

fn sha256_hex(input: &str) -> String {
    Sha256::digest(input.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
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
    assert_window(&window, &["main", "lyrics", "minimode"])?;
    if key.trim().is_empty() || key.len() > 256 {
        return Err(CommandError::new("invalid_params", "Invalid config key"));
    }
    state
        .storage
        .set_config(&key, &value)
        .map_err(|e| CommandError::new("storage_error", e.to_string()))?;
    let _ = app.emit(EVENT_CONFIG_UPDATED, json!({ "key": key, "value": value }));

    if key == "shortCut.enableGlobal" && value == Value::Bool(false) {
        state.shortcuts.unregister_all(&app);
    }

    if key == "lyric.lockLyric" {
        if let Some(locked) = value.as_bool() {
            if let Some(lyrics) = app.get_webview_window("lyrics") {
                let _ = platform::set_lyrics_click_through(&lyrics, locked);
            }
        }
        crate::tray::rebuild_tray(&app);
    } else if key == "lyric.enableDesktopLyric" || key == "lyric.enableStatusBarLyric" {
        crate::tray::rebuild_tray(&app);
    } else if key == "normal.taskbarThumb" {
        crate::taskbar::set_artwork_mode(
            value.as_str() == Some("artwork"),
            state.configured_proxy_url(),
        );
    }

    if key == "private.pluginMeta" || key.starts_with("network.proxy.") {
        let app_clone = app.clone();
        tauri::async_runtime::spawn(async move {
            let app_state = app_clone.state::<AppState>();
            let _ = app_state.restore_enabled_plugins().await;
            let _ = app_clone.emit(EVENT_PLUGINS_UPDATED, app_state.all_plugin_descriptors());
        });
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Plugins & V2 capability invocation
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledPluginSummary {
    pub id: String,
    pub manifest: Value,
    pub source_url: Option<String>,
    pub enabled: bool,
    pub loaded: bool,
    pub sort_order: i64,
    pub settings: Value,
    pub installed_at: i64,
}

#[tauri::command]
pub fn plugins_list(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> CmdResult<Vec<PluginDescriptor>> {
    assert_window(&window, &["main"])?;
    Ok(state.all_plugin_descriptors())
}

#[tauri::command]
pub fn plugins_list_installed(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> CmdResult<Vec<InstalledPluginSummary>> {
    assert_window(&window, &["main"])?;
    let loaded_ids: std::collections::HashSet<String> = state
        .plugins
        .list_loaded()
        .into_iter()
        .map(|d| d.id)
        .collect();
    let stored = state
        .storage
        .list_plugins()
        .map_err(|e| CommandError::new("storage_error", e.to_string()))?;
    Ok(stored
        .into_iter()
        .map(|p| InstalledPluginSummary {
            loaded: loaded_ids.contains(&p.id),
            id: p.id,
            manifest: p.manifest,
            source_url: p.source_url,
            enabled: p.enabled,
            sort_order: p.sort_order,
            settings: p.settings,
            installed_at: p.installed_at,
        })
        .collect())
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
    #[serde(default)]
    pub kind: Option<String>,
}

async fn install_single_source(
    state: &AppState,
    raw_code: String,
    source_url: Option<String>,
    settings: Value,
    kind: Option<String>,
) -> CmdResult<PluginDescriptor> {
    let prepared = state
        .plugins
        .prepare_import(&json!({
            "source": raw_code,
            "kind": kind.unwrap_or_else(|| "auto".into()),
            "locator": source_url,
            "proxyUrl": state.configured_proxy_url(),
        }))
        .await
        .map_err(|e| CommandError::new(e.code, e.message))?;

    let final_code = prepared
        .get("source")
        .and_then(Value::as_str)
        .ok_or_else(|| CommandError::new("plugin_import", "Import returned invalid source"))?
        .to_owned();

    let inspected = state
        .plugins
        .inspect(&final_code, settings.clone())
        .await
        .map_err(|e| CommandError::new(e.code, e.message))?;

    let existing = state.storage.get_plugin(&inspected.id).ok().flatten();
    let effective_enabled = existing.as_ref().map(|p| p.enabled).unwrap_or(true);
    let effective_sort_order = existing.as_ref().map(|p| p.sort_order).unwrap_or(0);
    let effective_settings = if settings.as_object().is_some_and(|m| !m.is_empty()) {
        settings
    } else if let Some(prev) = existing.as_ref() {
        prev.settings.clone()
    } else {
        settings
    };
    let effective_source_url = source_url
        .or_else(|| {
            inspected
                .manifest
                .get("srcUrl")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .or_else(|| existing.and_then(|p| p.source_url));

    let descriptor = if effective_enabled {
        state
            .plugins
            .load(LoadPluginRequest {
                plugin_id: inspected.id.clone(),
                code: final_code.clone(),
                settings: effective_settings.clone(),
                storage_root: state.plugin_storage_root.clone(),
                proxy_url: state.configured_proxy_url(),
            })
            .await
            .map_err(plugin_err_to_cmd)?
    } else {
        inspected
    };

    state
        .storage
        .upsert_plugin(&StoredPlugin {
            id: descriptor.id.clone(),
            source_code: final_code.clone(),
            manifest: descriptor.manifest.clone(),
            source_url: effective_source_url,
            sha256: sha256_hex(&final_code),
            enabled: effective_enabled,
            sort_order: effective_sort_order,
            settings: effective_settings,
            installed_at: now_ms(),
        })
        .map_err(|e| CommandError::new("storage_error", e.to_string()))?;

    Ok(descriptor)
}

#[tauri::command]
pub async fn plugins_install(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    input: InstallPluginInput,
) -> CmdResult<PluginDescriptor> {
    assert_window(&window, &["main"])?;
    let descriptor = install_single_source(
        &state,
        input.code,
        input.source_url,
        input.settings.unwrap_or_else(|| json!({})),
        input.kind,
    )
    .await?;
    let _ = app.emit(EVENT_PLUGINS_UPDATED, state.all_plugin_descriptors());
    Ok(descriptor)
}

#[tauri::command]
pub async fn plugins_install_remote(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    url: String,
    kind: Option<String>,
) -> CmdResult<Vec<PluginDescriptor>> {
    assert_window(&window, &["main"])?;
    let proxy = state.configured_proxy_url();
    let sources = fetch_remote_plugins(&url, proxy.as_deref())
        .await
        .map_err(|msg| CommandError::new("remote_fetch", msg))?;
    let mut installed = Vec::new();
    let mut last_err = None;
    for src in sources {
        match install_single_source(&state, src.code, Some(src.url), json!({}), kind.clone()).await {
            Ok(desc) => installed.push(desc),
            Err(err) => last_err = Some(err),
        }
    }
    let _ = app.emit(EVENT_PLUGINS_UPDATED, state.all_plugin_descriptors());
    if installed.is_empty() {
        return Err(last_err.unwrap_or_else(|| {
            CommandError::new("remote_fetch", "No valid plugins found at remote URL")
        }));
    }
    Ok(installed)
}

#[tauri::command]
pub async fn plugins_set_enabled(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    plugin_id: String,
    enabled: bool,
) -> CmdResult<()> {
    assert_window(&window, &["main"])?;
    state
        .storage
        .set_plugin_enabled(&plugin_id, enabled)
        .map_err(|e| CommandError::new("storage_error", e.to_string()))?;
    if enabled {
        if let Some(stored) = state
            .storage
            .get_plugin(&plugin_id)
            .map_err(|e| CommandError::new("storage_error", e.to_string()))?
        {
            state
                .plugins
                .load(LoadPluginRequest {
                    plugin_id: stored.id,
                    code: stored.source_code,
                    settings: stored.settings,
                    storage_root: state.plugin_storage_root.clone(),
                    proxy_url: state.configured_proxy_url(),
                })
                .await
                .map_err(plugin_err_to_cmd)?;
        }
    } else {
        state.plugins.unload(&plugin_id);
    }
    let _ = app.emit(EVENT_PLUGINS_UPDATED, state.all_plugin_descriptors());
    Ok(())
}

#[tauri::command]
pub async fn plugins_update_settings(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    plugin_id: String,
    settings: Value,
) -> CmdResult<()> {
    assert_window(&window, &["main"])?;
    state
        .storage
        .update_plugin_settings(&plugin_id, &settings)
        .map_err(|e| CommandError::new("storage_error", e.to_string()))?;
    if let Some(stored) = state
        .storage
        .get_plugin(&plugin_id)
        .map_err(|e| CommandError::new("storage_error", e.to_string()))?
    {
        if stored.enabled {
            state
                .plugins
                .load(LoadPluginRequest {
                    plugin_id: stored.id,
                    code: stored.source_code,
                    settings: stored.settings,
                    storage_root: state.plugin_storage_root.clone(),
                    proxy_url: state.configured_proxy_url(),
                })
                .await
                .map_err(plugin_err_to_cmd)?;
        }
    }
    let _ = app.emit(EVENT_PLUGINS_UPDATED, state.all_plugin_descriptors());
    Ok(())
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
    let _ = app.emit(EVENT_PLUGINS_UPDATED, state.all_plugin_descriptors());
    Ok(())
}

#[tauri::command]
pub fn plugins_list_bindings(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> CmdResult<Vec<ResolverBinding>> {
    assert_window(&window, &["main"])?;
    state
        .storage
        .list_resolver_bindings()
        .map_err(|e| CommandError::new("storage_error", e.to_string()))
}

#[tauri::command]
pub fn plugins_set_binding(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    provider_id: String,
    resolver_id: Option<String>,
) -> CmdResult<()> {
    assert_window(&window, &["main"])?;
    if let Some(res_id) = resolver_id.as_deref() {
        validate_resolver_binding(&state, &provider_id, res_id, true)?;
    }
    state
        .storage
        .set_resolver_binding(&provider_id, resolver_id.as_deref())
        .map_err(|e| CommandError::new("storage_error", e.to_string()))?;
    let mut binding_map = Map::new();
    for entry in state.storage.list_resolver_bindings().unwrap_or_default() {
        binding_map.insert(entry.provider_id, Value::String(entry.resolver_id));
    }
    let map_val = Value::Object(binding_map);
    let _ = state
        .storage
        .set_config("private.pluginResolverBindings", &map_val);
    let _ = app.emit(
        EVENT_CONFIG_UPDATED,
        json!({ "key": "private.pluginResolverBindings", "value": map_val }),
    );
    let _ = app.emit(EVENT_PLUGINS_UPDATED, state.all_plugin_descriptors());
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
        .map_err(plugin_err_to_cmd)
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
        .map_err(plugin_err_to_cmd)
}

#[tauri::command]
pub async fn plugins_resolve_media(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    provider_id: String,
    entity: Value,
    quality: String,
) -> CmdResult<Value> {
    assert_window(&window, &["main"])?;
    let binding = state
        .storage
        .get_resolver_binding(&provider_id)
        .map_err(|e| CommandError::new("storage_error", e.to_string()))?;
    if let Some(res_id) = binding.as_deref() {
        validate_resolver_binding(&state, &provider_id, res_id, false)?;
    }
    let plugin_name = state
        .plugins
        .list_loaded()
        .into_iter()
        .find(|d| d.id == provider_id)
        .and_then(|d| {
            d.manifest
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| provider_id.clone());
    let started = std::time::Instant::now();
    let call_id = format!("resolve-{}-{}", provider_id, now_ms());

    state.append_playback_log(
        &app,
        json!({
            "id": format!("{call_id}-req"),
            "callId": call_id,
            "timestamp": now_ms(),
            "kind": "plugin",
            "pluginHash": provider_id,
            "pluginName": plugin_name,
            "platform": provider_id,
            "level": "info",
            "phase": "request",
            "quality": quality,
            "message": format!("media.resolve ({quality})"),
        }),
    );

    let res = state
        .plugins
        .resolve_media(
            &provider_id,
            binding.as_deref(),
            entity,
            quality.clone(),
            state.configured_proxy_url(),
        )
        .await;
    let duration_ms = started.elapsed().as_millis() as u64;

    match res {
        Ok(val) => {
            state.append_playback_log(
                &app,
                json!({
                    "id": format!("{call_id}-ok"),
                    "callId": call_id,
                    "timestamp": now_ms(),
                    "kind": "plugin",
                    "pluginHash": provider_id,
                    "pluginName": plugin_name,
                    "platform": provider_id,
                    "level": "info",
                    "phase": "success",
                    "quality": quality,
                    "durationMs": duration_ms,
                    "message": "Resolved media source",
                }),
            );
            Ok(val)
        }
        Err(e) => {
            let safe_msg = baka_logging::redact(&e.message);
            state.append_playback_log(
                &app,
                json!({
                    "id": format!("{call_id}-err"),
                    "callId": call_id,
                    "timestamp": now_ms(),
                    "kind": "plugin",
                    "pluginHash": provider_id,
                    "pluginName": plugin_name,
                    "platform": provider_id,
                    "level": "error",
                    "phase": "error",
                    "quality": quality,
                    "durationMs": duration_ms,
                    "message": safe_msg,
                }),
            );
            Err(plugin_err_to_cmd(e))
        }
    }
}

#[tauri::command]
pub fn plugins_playback_logs_list(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> CmdResult<Vec<Value>> {
    assert_window(&window, &["main"])?;
    Ok(state
        .playback_logs
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone())
}

#[tauri::command]
pub fn plugins_playback_logs_clear(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> CmdResult<()> {
    assert_window(&window, &["main"])?;
    state
        .playback_logs
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clear();
    Ok(())
}

// ---------------------------------------------------------------------------
// Playlists, favorites, play history, local music, backup v3
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn playlists_list(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> CmdResult<Vec<StoredPlaylist>> {
    assert_window(&window, &["main"])?;
    state
        .storage
        .list_playlists()
        .map_err(|e| CommandError::new("storage_error", e.to_string()))
}

#[tauri::command]
pub fn playlists_create(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    title: String,
    description: Option<String>,
) -> CmdResult<StoredPlaylist> {
    assert_window(&window, &["main"])?;
    let trimmed = title.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err(CommandError::new("invalid_params", "Invalid playlist title"));
    }
    let id = format!("pl-{}", now_ms());
    let created = state
        .storage
        .create_playlist(&id, trimmed, description.as_deref(), None)
        .map_err(|e| CommandError::new("storage_error", e.to_string()))?;
    let _ = app.emit(EVENT_LIBRARY_UPDATED, json!({ "kind": "playlists" }));
    Ok(created)
}

#[tauri::command]
pub fn playlists_rename(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    playlist_id: String,
    title: String,
) -> CmdResult<()> {
    assert_window(&window, &["main"])?;
    state
        .storage
        .rename_playlist(&playlist_id, title.trim())
        .map_err(|e| CommandError::new("storage_error", e.to_string()))?;
    let _ = app.emit(EVENT_LIBRARY_UPDATED, json!({ "kind": "playlists" }));
    Ok(())
}

#[tauri::command]
pub fn playlists_delete(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    playlist_id: String,
) -> CmdResult<()> {
    assert_window(&window, &["main"])?;
    state
        .storage
        .delete_playlist(&playlist_id)
        .map_err(|e| CommandError::new("storage_error", e.to_string()))?;
    let _ = app.emit(EVENT_LIBRARY_UPDATED, json!({ "kind": "playlists" }));
    Ok(())
}

#[tauri::command]
pub fn playlists_tracks(
    window: WebviewWindow,
    state: State<'_, AppState>,
    playlist_id: String,
) -> CmdResult<Vec<Value>> {
    assert_window(&window, &["main"])?;
    state
        .storage
        .get_playlist_tracks(&playlist_id)
        .map_err(|e| CommandError::new("storage_error", e.to_string()))
}

#[tauri::command]
pub fn playlists_add_tracks(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    playlist_id: String,
    tracks: Vec<Value>,
) -> CmdResult<usize> {
    assert_window(&window, &["main"])?;
    let count = state
        .storage
        .add_tracks_to_playlist(&playlist_id, &tracks)
        .map_err(|e| CommandError::new("storage_error", e.to_string()))?;
    let _ = app.emit(EVENT_LIBRARY_UPDATED, json!({ "kind": "playlists", "playlistId": playlist_id }));
    Ok(count)
}

#[tauri::command]
pub fn playlists_remove_track(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    playlist_id: String,
    provider_id: String,
    track_id: Value,
) -> CmdResult<bool> {
    assert_window(&window, &["main"])?;
    let removed = state
        .storage
        .remove_track_from_playlist(&playlist_id, &provider_id, &track_id)
        .map_err(|e| CommandError::new("storage_error", e.to_string()))?;
    let _ = app.emit(EVENT_LIBRARY_UPDATED, json!({ "kind": "playlists", "playlistId": playlist_id }));
    Ok(removed)
}

#[tauri::command]
pub fn favorites_toggle(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    track: Value,
) -> CmdResult<bool> {
    assert_window(&window, &["main"])?;
    let added = state
        .storage
        .toggle_favorite(&track)
        .map_err(|e| CommandError::new("storage_error", e.to_string()))?;
    let _ = app.emit(EVENT_LIBRARY_UPDATED, json!({ "kind": "favorites" }));
    Ok(added)
}

#[tauri::command]
pub fn history_record(
    window: WebviewWindow,
    state: State<'_, AppState>,
    track: Value,
) -> CmdResult<()> {
    assert_window(&window, &["main"])?;
    state
        .storage
        .record_play_history(&track, 200)
        .map_err(|e| CommandError::new("storage_error", e.to_string()))
}

#[tauri::command]
pub fn history_list(
    window: WebviewWindow,
    state: State<'_, AppState>,
    limit: Option<usize>,
) -> CmdResult<Vec<HistoryEntry>> {
    assert_window(&window, &["main"])?;
    state
        .storage
        .list_play_history(limit.unwrap_or(100))
        .map_err(|e| CommandError::new("storage_error", e.to_string()))
}

#[tauri::command]
pub fn history_clear(window: WebviewWindow, state: State<'_, AppState>) -> CmdResult<()> {
    assert_window(&window, &["main"])?;
    state
        .storage
        .clear_play_history()
        .map_err(|e| CommandError::new("storage_error", e.to_string()))
}

#[tauri::command]
pub fn local_folders_list(window: WebviewWindow, state: State<'_, AppState>) -> CmdResult<Vec<String>> {
    assert_window(&window, &["main"])?;
    state
        .storage
        .list_local_folders()
        .map_err(|e| CommandError::new("storage_error", e.to_string()))
}

#[tauri::command]
pub fn local_folders_add(
    window: WebviewWindow,
    state: State<'_, AppState>,
    folder_path: String,
) -> CmdResult<()> {
    assert_window(&window, &["main"])?;
    let path = PathBuf::from(folder_path.trim());
    if !path.is_dir() {
        return Err(CommandError::new("invalid_params", "Directory does not exist"));
    }
    state
        .storage
        .add_local_folder(&path.to_string_lossy())
        .map_err(|e| CommandError::new("storage_error", e.to_string()))
}

#[tauri::command]
pub fn local_folders_remove(
    window: WebviewWindow,
    state: State<'_, AppState>,
    folder_path: String,
) -> CmdResult<()> {
    assert_window(&window, &["main"])?;
    state
        .storage
        .remove_local_folder(&folder_path)
        .map_err(|e| CommandError::new("storage_error", e.to_string()))
}

#[tauri::command]
pub async fn local_tracks_scan(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> CmdResult<Vec<Value>> {
    assert_window(&window, &["main"])?;
    let folders = state
        .storage
        .list_local_folders()
        .map_err(|e| CommandError::new("storage_error", e.to_string()))?;
    let scanned = tokio::task::spawn_blocking(move || {
        let mut all = Vec::new();
        for dir in folders {
            if let Ok(items) = scan_directory(&PathBuf::from(dir), 50_000) {
                for item in items {
                    if let Ok(v) = serde_json::to_value(item) {
                        all.push(v);
                    }
                }
            }
        }
        all
    })
    .await
    .map_err(|e| CommandError::new("scan_error", e.to_string()))?;

    state
        .storage
        .replace_local_tracks(&scanned)
        .map_err(|e| CommandError::new("storage_error", e.to_string()))?;
    let _ = app.emit(EVENT_LIBRARY_UPDATED, json!({ "kind": "local" }));
    Ok(scanned)
}

#[tauri::command]
pub fn local_tracks_list(window: WebviewWindow, state: State<'_, AppState>) -> CmdResult<Vec<Value>> {
    assert_window(&window, &["main"])?;
    state
        .storage
        .list_local_tracks()
        .map_err(|e| CommandError::new("storage_error", e.to_string()))
}

#[tauri::command]
pub fn backup_export(window: WebviewWindow, state: State<'_, AppState>) -> CmdResult<BackupDocument> {
    assert_window(&window, &["main"])?;
    state
        .storage
        .export_backup()
        .map_err(|e| CommandError::new("storage_error", e.to_string()))
}

#[tauri::command]
pub fn backup_import(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    document: BackupDocument,
) -> CmdResult<Value> {
    assert_window(&window, &["main"])?;
    let summary = state
        .storage
        .import_backup(&document)
        .map_err(|e| CommandError::new("storage_error", e.to_string()))?;
    let _ = app.emit(EVENT_LIBRARY_UPDATED, json!({ "kind": "backup" }));
    Ok(summary)
}

// ---------------------------------------------------------------------------
// Playback & cross-window now-playing sync
// ---------------------------------------------------------------------------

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
pub fn playback_get_now_playing(state: State<'_, AppState>) -> NowPlayingState {
    state
        .now_playing
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
}

#[tauri::command]
pub fn playback_publish_now_playing(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    payload: NowPlayingState,
) -> CmdResult<()> {
    assert_window(&window, &["main"])?;
    *state.now_playing.lock().unwrap_or_else(|p| p.into_inner()) = payload.clone();
    let _ = app.emit(EVENT_NOW_PLAYING, &payload);
    Ok(())
}

// ---------------------------------------------------------------------------
// Window controls
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn window_toggle(app: AppHandle, window: WebviewWindow, label: String) -> CmdResult<bool> {
    assert_window(&window, &["main", "minimode"])?;
    if !matches!(label.as_str(), "lyrics" | "minimode" | "main") {
        return Err(CommandError::new("invalid_params", "Unknown window label"));
    }
    let target = if let Some(existing) = app.get_webview_window(&label) {
        existing
    } else if label != "main" {
        crate::ensure_aux_window(&app, &label)
            .map_err(|e| CommandError::new("window_error", e))?
    } else {
        return Err(CommandError::new("window_missing", "Window 'main' not found"));
    };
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
    let Some(lyrics) = app.get_webview_window("lyrics") else {
        return Ok(());
    };
    platform::set_lyrics_click_through(&lyrics, ignore)
        .map_err(|e| CommandError::new("window_error", e))
}

#[tauri::command]
pub fn window_set_visible(
    app: AppHandle,
    window: WebviewWindow,
    label: String,
    visible: bool,
) -> CmdResult<bool> {
    assert_window(&window, &["main", "lyrics", "minimode"])?;
    if !matches!(label.as_str(), "lyrics" | "minimode" | "main") {
        return Err(CommandError::new("invalid_params", "Unknown window label"));
    }
    let target = match app.get_webview_window(&label) {
        Some(existing) => existing,
        None if !visible => return Ok(false),
        None if label != "main" => crate::ensure_aux_window(&app, &label)
            .map_err(|e| CommandError::new("window_error", e))?,
        None => {
            return Err(CommandError::new(
                "window_missing",
                format!("Window '{label}' not found"),
            ));
        }
    };
    if visible {
        target
            .show()
            .map_err(|e| CommandError::new("window_error", e.to_string()))?;
        let _ = target.unminimize();
        if label == "main" {
            let _ = target.set_focus();
        }
        Ok(true)
    } else {
        target
            .hide()
            .map_err(|e| CommandError::new("window_error", e.to_string()))?;
        Ok(false)
    }
}

#[tauri::command]
pub fn app_exit(app: AppHandle, window: WebviewWindow) -> CmdResult<()> {
    assert_window(&window, &["main"])?;
    app.exit(0);
    Ok(())
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppPaths {
    pub user_data: String,
    pub temp: String,
    pub downloads: String,
    pub res: String,
    pub home: String,
    pub music: String,
    pub documents: String,
    pub desktop: String,
    pub pictures: String,
    pub videos: String,
    pub logs: String,
}

#[tauri::command]
pub fn app_paths(app: AppHandle) -> AppPaths {
    let resolver = app.path();
    let p = |r: tauri::Result<PathBuf>| {
        r.ok()
            .map(|v| v.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let user_data = p(resolver.app_data_dir());
    let temp = std::env::temp_dir().to_string_lossy().into_owned();
    let downloads = p(resolver.download_dir());
    let res = p(resolver.resource_dir());
    let home = p(resolver.home_dir());
    let music = p(resolver.audio_dir());
    let documents = p(resolver.document_dir());
    let desktop = p(resolver.desktop_dir());
    let pictures = p(resolver.picture_dir());
    let videos = p(resolver.video_dir());
    let logs = p(resolver.app_log_dir());
    AppPaths {
        user_data,
        temp,
        downloads,
        res,
        home,
        music,
        documents,
        desktop,
        pictures,
        videos,
        logs,
    }
}

#[tauri::command]
pub fn shell_open_external(window: WebviewWindow, url: String) -> CmdResult<()> {
    assert_window(&window, &["main", "lyrics", "minimode"])?;
    let trimmed = url.trim();
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err(CommandError::new(
            "invalid_params",
            "Only http:// and https:// URLs may be opened externally",
        ));
    }
    #[cfg(target_os = "windows")]
    {
        let mut cmd = std::process::Command::new("cmd");
        cmd.args(["/C", "start", "", trimmed]);
        cmd.spawn()
            .map_err(|e| CommandError::new("shell_error", e.to_string()))?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(trimmed)
            .spawn()
            .map_err(|e| CommandError::new("shell_error", e.to_string()))?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(trimmed)
            .spawn()
            .map_err(|e| CommandError::new("shell_error", e.to_string()))?;
    }
    Ok(())
}

#[tauri::command]
pub fn shell_open_path(window: WebviewWindow, path: String) -> CmdResult<()> {
    assert_window(&window, &["main"])?;
    let target = PathBuf::from(path.trim());
    if !target.exists() {
        return Err(CommandError::new("not_found", "Target path does not exist"));
    }
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer")
            .arg(&target)
            .spawn()
            .map_err(|e| CommandError::new("shell_error", e.to_string()))?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(&target)
            .spawn()
            .map_err(|e| CommandError::new("shell_error", e.to_string()))?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(&target)
            .spawn()
            .map_err(|e| CommandError::new("shell_error", e.to_string()))?;
    }
    Ok(())
}

#[tauri::command]
pub fn shell_show_in_folder(window: WebviewWindow, path: String) -> CmdResult<bool> {
    assert_window(&window, &["main"])?;
    let target = PathBuf::from(path.trim());
    if !target.exists() {
        return Ok(false);
    }
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer")
            .arg(format!("/select,{}", target.to_string_lossy()))
            .spawn()
            .map_err(|e| CommandError::new("shell_error", e.to_string()))?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .args(["-R", &target.to_string_lossy()])
            .spawn()
            .map_err(|e| CommandError::new("shell_error", e.to_string()))?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let parent = target.parent().unwrap_or(&target);
        std::process::Command::new("xdg-open")
            .arg(parent)
            .spawn()
            .map_err(|e| CommandError::new("shell_error", e.to_string()))?;
    }
    Ok(true)
}

#[tauri::command]
pub fn fs_read_text(window: WebviewWindow, path: String) -> CmdResult<String> {
    assert_window(&window, &["main"])?;
    std::fs::read_to_string(&path).map_err(|e| CommandError::new("fs_error", e.to_string()))
}

#[tauri::command]
pub fn fs_write_text(window: WebviewWindow, path: String, content: String) -> CmdResult<()> {
    assert_window(&window, &["main"])?;
    let p = PathBuf::from(&path);
    if let Some(parent) = p.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(&p, content).map_err(|e| CommandError::new("fs_error", e.to_string()))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FsStatResult {
    pub exists: bool,
    pub is_file: bool,
    pub is_dir: bool,
}

#[tauri::command]
pub fn fs_stat(window: WebviewWindow, path: String) -> CmdResult<FsStatResult> {
    assert_window(&window, &["main"])?;
    let p = PathBuf::from(&path);
    Ok(FsStatResult {
        exists: p.exists(),
        is_file: p.is_file(),
        is_dir: p.is_dir(),
    })
}

#[tauri::command]
pub fn fs_remove(window: WebviewWindow, path: String) -> CmdResult<bool> {
    assert_window(&window, &["main"])?;
    let p = PathBuf::from(&path);
    if !p.exists() {
        return Ok(false);
    }
    let res = if p.is_dir() {
        std::fs::remove_dir_all(&p)
    } else {
        std::fs::remove_file(&p)
    };
    res.map(|_| true)
        .map_err(|e| CommandError::new("fs_error", e.to_string()))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DialogFilterInput {
    pub name: String,
    pub extensions: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DialogOpenInput {
    pub title: Option<String>,
    pub default_path: Option<String>,
    #[serde(default)]
    pub filters: Vec<DialogFilterInput>,
    #[serde(default)]
    pub directory: bool,
    #[serde(default)]
    pub multiple: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DialogOpenResult {
    pub canceled: bool,
    pub file_paths: Vec<String>,
}

#[tauri::command]
pub async fn dialog_open(
    window: WebviewWindow,
    options: DialogOpenInput,
) -> CmdResult<DialogOpenResult> {
    assert_window(&window, &["main"])?;
    tokio::task::spawn_blocking(move || {
        let mut dialog = rfd::FileDialog::new();
        if let Some(title) = options.title.as_deref() {
            dialog = dialog.set_title(title);
        }
        if let Some(path) = options.default_path.as_deref() {
            let p = PathBuf::from(path);
            if p.is_dir() {
                dialog = dialog.set_directory(p);
            } else if let Some(parent) = p.parent() {
                if parent.is_dir() {
                    dialog = dialog.set_directory(parent);
                }
            }
        }
        for filter in &options.filters {
            let exts: Vec<&str> = filter.extensions.iter().map(String::as_str).collect();
            if !exts.is_empty() && !exts.contains(&"*") {
                dialog = dialog.add_filter(&filter.name, &exts);
            }
        }
        let paths: Vec<PathBuf> = if options.directory {
            if options.multiple {
                dialog.pick_folders().unwrap_or_default()
            } else {
                dialog.pick_folder().into_iter().collect()
            }
        } else if options.multiple {
            dialog.pick_files().unwrap_or_default()
        } else {
            dialog.pick_file().into_iter().collect()
        };
        let file_paths: Vec<String> = paths
            .into_iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        DialogOpenResult {
            canceled: file_paths.is_empty(),
            file_paths,
        }
    })
    .await
    .map_err(|e| CommandError::new("dialog_error", e.to_string()))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DialogSaveInput {
    pub title: Option<String>,
    pub default_path: Option<String>,
    #[serde(default)]
    pub filters: Vec<DialogFilterInput>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DialogSaveResult {
    pub canceled: bool,
    pub file_path: Option<String>,
}

#[tauri::command]
pub async fn dialog_save(
    window: WebviewWindow,
    options: DialogSaveInput,
) -> CmdResult<DialogSaveResult> {
    assert_window(&window, &["main"])?;
    tokio::task::spawn_blocking(move || {
        let mut dialog = rfd::FileDialog::new();
        if let Some(title) = options.title.as_deref() {
            dialog = dialog.set_title(title);
        }
        if let Some(path) = options.default_path.as_deref() {
            let p = PathBuf::from(path);
            if let Some(parent) = p.parent() {
                if parent.is_dir() {
                    dialog = dialog.set_directory(parent);
                }
            }
            if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                dialog = dialog.set_file_name(name);
            }
        }
        for filter in &options.filters {
            let exts: Vec<&str> = filter.extensions.iter().map(String::as_str).collect();
            if !exts.is_empty() && !exts.contains(&"*") {
                dialog = dialog.add_filter(&filter.name, &exts);
            }
        }
        match dialog.save_file() {
            Some(path) => DialogSaveResult {
                canceled: false,
                file_path: Some(path.to_string_lossy().into_owned()),
            },
            None => DialogSaveResult {
                canceled: true,
                file_path: None,
            },
        }
    })
    .await
    .map_err(|e| CommandError::new("dialog_error", e.to_string()))
}

#[tauri::command]
pub async fn plugins_install_local_file(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    file_path: String,
    kind: Option<String>,
) -> CmdResult<PluginDescriptor> {
    assert_window(&window, &["main"])?;
    let code = std::fs::read_to_string(&file_path)
        .map_err(|e| CommandError::new("fs_error", e.to_string()))?;
    let descriptor = install_single_source(&state, code, Some(file_path), json!({}), kind).await?;
    let _ = app.emit(EVENT_PLUGINS_UPDATED, state.all_plugin_descriptors());
    Ok(descriptor)
}

#[tauri::command]
pub fn plugins_uninstall_all(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> CmdResult<()> {
    assert_window(&window, &["main"])?;
    let stored = state
        .storage
        .list_plugins()
        .map_err(|e| CommandError::new("storage_error", e.to_string()))?;
    for plugin in stored {
        state.plugins.unload(&plugin.id);
        let _ = state.storage.delete_plugin(&plugin.id);
    }
    let _ = app.emit(EVENT_PLUGINS_UPDATED, state.all_plugin_descriptors());
    Ok(())
}

#[tauri::command]
pub async fn plugins_update_all(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> CmdResult<Vec<PluginDescriptor>> {
    assert_window(&window, &["main"])?;
    let stored = state
        .storage
        .list_plugins()
        .map_err(|e| CommandError::new("storage_error", e.to_string()))?;
    let proxy = state.configured_proxy_url();
    let mut updated = Vec::new();
    for plugin in stored {
        let candidate_url = plugin
            .source_url
            .as_deref()
            .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
            .or_else(|| {
                plugin
                    .manifest
                    .get("srcUrl")
                    .and_then(Value::as_str)
                    .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
            });
        let Some(url) = candidate_url else {
            continue;
        };
        if let Ok(sources) = fetch_remote_plugins(url, proxy.as_deref()).await {
            for src in sources {
                if let Ok(desc) = install_single_source(
                    &state,
                    src.code,
                    Some(src.url),
                    plugin.settings.clone(),
                    None,
                )
                .await
                {
                    updated.push(desc);
                }
            }
        }
    }
    let _ = app.emit(EVENT_PLUGINS_UPDATED, state.all_plugin_descriptors());
    Ok(updated)
}

#[tauri::command]
pub async fn local_scan_paths(
    window: WebviewWindow,
    dirs: Vec<String>,
) -> CmdResult<Vec<Value>> {
    assert_window(&window, &["main"])?;
    tokio::task::spawn_blocking(move || {
        let mut all = Vec::new();
        for dir in dirs {
            if let Ok(items) = scan_directory(&PathBuf::from(dir), 50_000) {
                for item in items {
                    if let Ok(v) = serde_json::to_value(item) {
                        all.push(v);
                    }
                }
            }
        }
        all
    })
    .await
    .map_err(|e| CommandError::new("scan_error", e.to_string()))
}

// ---------------------------------------------------------------------------
// Native Downloader, Cover Fetch, Audio Tagging (lofty)
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn download_file(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    request: DownloadFileRequest,
) -> CmdResult<String> {
    assert_window(&window, &["main"])?;
    let proxy = state.configured_proxy_url();
    downloader::download_file(app, &state.downloads, proxy, request)
        .await
        .map_err(|e| CommandError::new("download_error", e))
}

#[tauri::command]
pub fn download_abort(
    window: WebviewWindow,
    state: State<'_, AppState>,
    task_id: String,
) -> CmdResult<bool> {
    assert_window(&window, &["main"])?;
    Ok(state.downloads.cancel(&task_id))
}

#[tauri::command]
pub async fn download_probe_size(
    window: WebviewWindow,
    state: State<'_, AppState>,
    url: String,
    headers: Option<HashMap<String, String>>,
    user_agent: Option<String>,
) -> CmdResult<Option<u64>> {
    assert_window(&window, &["main"])?;
    let proxy = state.configured_proxy_url();
    downloader::probe_media_size(proxy, url, headers, user_agent)
        .await
        .map_err(|e| CommandError::new("download_error", e))
}

#[tauri::command]
pub async fn download_fetch_cover(
    window: WebviewWindow,
    state: State<'_, AppState>,
    url: String,
) -> CmdResult<FetchedCoverImage> {
    assert_window(&window, &["main"])?;
    let proxy = state.configured_proxy_url();
    downloader::fetch_cover_image(proxy, url)
        .await
        .map_err(|e| CommandError::new("cover_error", e))
}

#[tauri::command]
pub async fn download_postprocess(
    window: WebviewWindow,
    payload: PostprocessPayload,
) -> CmdResult<()> {
    assert_window(&window, &["main"])?;
    tokio::task::spawn_blocking(move || downloader::postprocess_downloaded_file(payload))
        .await
        .map_err(|e| CommandError::new("tag_error", e.to_string()))?
        .map_err(|e| CommandError::new("tag_error", e))
}

#[tauri::command]
pub async fn download_overwrite_lyric(
    window: WebviewWindow,
    file_path: String,
    lyric_content: String,
) -> CmdResult<()> {
    assert_window(&window, &["main"])?;
    tokio::task::spawn_blocking(move || {
        downloader::overwrite_embedded_lyric(&file_path, &lyric_content)
    })
    .await
    .map_err(|e| CommandError::new("tag_error", e.to_string()))?
    .map_err(|e| CommandError::new("tag_error", e))
}

#[tauri::command]
pub async fn download_transcode(
    window: WebviewWindow,
    file_path: String,
    options: baka_mpv_worker::transcode::TranscodeOptions,
) -> CmdResult<baka_mpv_worker::transcode::TranscodeResult> {
    assert_window(&window, &["main"])?;
    use baka_mpv_worker::transcode::{
        TranscodeResult, build_output_path, is_mp4_family_container, probe_mp4_audio_codec,
        resolve_transcode_target,
    };

    let input_path = PathBuf::from(&file_path);
    if !input_path.is_file() || options.mode != "auto" || !is_mp4_family_container(&input_path) {
        return Ok(TranscodeResult {
            file_path,
            transcoded: false,
            codec_name: None,
            format: None,
            error: None,
        });
    }

    let probe_path = input_path.clone();
    let codec_name = tokio::task::spawn_blocking(move || probe_mp4_audio_codec(&probe_path))
        .await
        .ok()
        .flatten();

    let Some(target) = resolve_transcode_target(&input_path, codec_name.as_deref(), &options)
    else {
        return Ok(TranscodeResult {
            file_path,
            transcoded: false,
            codec_name,
            format: None,
            error: None,
        });
    };

    let Some(worker_exe) = baka_mpv_worker::discover_worker_executable() else {
        return Ok(TranscodeResult {
            file_path,
            transcoded: false,
            codec_name,
            format: None,
            error: Some("baka-mpv-worker executable not found for transcoding".into()),
        });
    };
    let Some(mpv_lib) = baka_mpv_worker::discover_mpv_library() else {
        return Ok(TranscodeResult {
            file_path,
            transcoded: false,
            codec_name,
            format: None,
            error: Some("libmpv runtime not found for transcoding".into()),
        });
    };
    let mpv_dir = mpv_lib
        .parent()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));

    let final_output = build_output_path(&input_path, target.extension);
    let temp_output = PathBuf::from(format!(
        "{}.transcoding.{}",
        final_output.to_string_lossy(),
        target.extension
    ));
    let _ = tokio::fs::remove_file(&temp_output).await;

    let mut cmd = tokio::process::Command::new(&worker_exe);
    cmd.env("BAKAMUSIC_MPV_DIR", &mpv_dir)
        .arg("--transcode")
        .arg(&input_path)
        .arg(&temp_output)
        .arg(target.format)
        .arg(target.encoder)
        .arg(&target.encoder_options);
    #[cfg(target_os = "macos")]
    {
        let existing = std::env::var("DYLD_LIBRARY_PATH").unwrap_or_default();
        let combined = if existing.is_empty() {
            mpv_dir.to_string_lossy().into_owned()
        } else {
            format!("{}:{existing}", mpv_dir.display())
        };
        cmd.env("DYLD_LIBRARY_PATH", combined);
    }
    #[cfg(target_os = "linux")]
    {
        let existing = std::env::var("LD_LIBRARY_PATH").unwrap_or_default();
        let combined = if existing.is_empty() {
            mpv_dir.to_string_lossy().into_owned()
        } else {
            format!("{}:{existing}", mpv_dir.display())
        };
        cmd.env("LD_LIBRARY_PATH", combined);
    }
    #[cfg(target_os = "windows")]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let output = match cmd.output().await {
        Ok(o) => o,
        Err(err) => {
            let _ = tokio::fs::remove_file(&temp_output).await;
            return Ok(TranscodeResult {
                file_path,
                transcoded: false,
                codec_name,
                format: Some(target.format.to_owned()),
                error: Some(format!("failed to spawn transcode worker: {err}")),
            });
        }
    };

    if !output.status.success() {
        let _ = tokio::fs::remove_file(&temp_output).await;
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Ok(TranscodeResult {
            file_path,
            transcoded: false,
            codec_name,
            format: Some(target.format.to_owned()),
            error: Some(if stderr.is_empty() {
                format!("transcode worker exited with {}", output.status)
            } else {
                stderr
            }),
        });
    }

    let valid_size = tokio::fs::metadata(&temp_output)
        .await
        .map(|m| m.len() > 0)
        .unwrap_or(false);
    if !valid_size {
        let _ = tokio::fs::remove_file(&temp_output).await;
        return Ok(TranscodeResult {
            file_path,
            transcoded: false,
            codec_name,
            format: Some(target.format.to_owned()),
            error: Some("transcode produced empty output".into()),
        });
    }

    if final_output.exists() && final_output != input_path {
        let _ = tokio::fs::remove_file(&final_output).await;
    }
    if let Err(err) = tokio::fs::rename(&temp_output, &final_output).await {
        let _ = tokio::fs::remove_file(&temp_output).await;
        return Ok(TranscodeResult {
            file_path,
            transcoded: false,
            codec_name,
            format: Some(target.format.to_owned()),
            error: Some(format!("failed to finalize transcoded file: {err}")),
        });
    }

    if options.delete_source && final_output != input_path {
        let _ = tokio::fs::remove_file(&input_path).await;
    }

    Ok(TranscodeResult {
        file_path: final_output.to_string_lossy().into_owned(),
        transcoded: true,
        codec_name,
        format: Some(target.format.to_owned()),
        error: None,
    })
}

// ---------------------------------------------------------------------------
// ThemePacks (.mftheme)
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn themepack_list(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> CmdResult<Vec<Value>> {
    assert_window(&window, &["main"])?;
    themepack::load_theme_packs(&state.themepacks_dir)
        .map_err(|e| CommandError::new("themepack_error", e))
}

#[tauri::command]
pub fn themepack_read_contents(
    window: WebviewWindow,
    state: State<'_, AppState>,
    theme_path: String,
) -> CmdResult<ThemeContents> {
    assert_window(&window, &["main"])?;
    themepack::read_theme_contents(&state.themepacks_dir, &theme_path)
        .map_err(|e| CommandError::new("themepack_error", e))
}

#[tauri::command]
pub async fn themepack_install_local(
    window: WebviewWindow,
    state: State<'_, AppState>,
    archive_path: String,
) -> CmdResult<Value> {
    assert_window(&window, &["main"])?;
    let root = state.themepacks_dir.clone();
    tokio::task::spawn_blocking(move || themepack::install_theme_pack_local(&root, &archive_path))
        .await
        .map_err(|e| CommandError::new("themepack_error", e.to_string()))?
        .map_err(|e| CommandError::new("themepack_error", e))
}

#[tauri::command]
pub async fn themepack_install_remote(
    window: WebviewWindow,
    state: State<'_, AppState>,
    remote_url: String,
) -> CmdResult<Value> {
    assert_window(&window, &["main"])?;
    let root = state.themepacks_dir.clone();
    let proxy = state.configured_proxy_url();
    themepack::install_theme_pack_remote(root, proxy, remote_url)
        .await
        .map_err(|e| CommandError::new("themepack_error", e))
}

#[tauri::command]
pub fn themepack_uninstall(
    window: WebviewWindow,
    state: State<'_, AppState>,
    theme_path: String,
) -> CmdResult<()> {
    assert_window(&window, &["main"])?;
    themepack::uninstall_theme_pack(&state.themepacks_dir, &theme_path)
        .map_err(|e| CommandError::new("themepack_error", e))
}

// ---------------------------------------------------------------------------
// WebDAV Backup & Restore
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn webdav_backup(
    window: WebviewWindow,
    state: State<'_, AppState>,
    connection: WebdavConnection,
    data: String,
) -> CmdResult<()> {
    assert_window(&window, &["main"])?;
    let proxy = state.configured_proxy_url();
    webdav::backup_to_webdav(proxy, connection, data)
        .await
        .map_err(|e| CommandError::new("webdav_error", e))
}

#[tauri::command]
pub async fn webdav_restore(
    window: WebviewWindow,
    state: State<'_, AppState>,
    connection: WebdavConnection,
) -> CmdResult<Option<String>> {
    assert_window(&window, &["main"])?;
    let proxy = state.configured_proxy_url();
    webdav::restore_from_webdav(proxy, connection)
        .await
        .map_err(|e| CommandError::new("webdav_error", e))
}

// ---------------------------------------------------------------------------
// Global Shortcuts & Windows SMTC
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn shortcut_register(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    key: String,
    keys: Vec<String>,
) -> CmdResult<()> {
    assert_window(&window, &["main"])?;
    state
        .shortcuts
        .register(&app, &key, &keys)
        .map_err(|e| CommandError::new("shortcut_error", e))
}

#[tauri::command]
pub fn shortcut_unregister(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    key: String,
) -> CmdResult<()> {
    assert_window(&window, &["main"])?;
    state.shortcuts.unregister(&app, &key);
    Ok(())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SmtcUpdateInput {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub platform: Option<String>,
    pub cover_url: Option<String>,
    pub local_path: Option<String>,
    pub duration: Option<f64>,
    pub state: Option<String>,
    pub progress: Option<f64>,
    pub volume: Option<f64>,
    pub repeat_mode: Option<String>,
    pub lyric_text: Option<String>,
}

#[tauri::command]
pub fn smtc_update(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    payload: SmtcUpdateInput,
) -> CmdResult<()> {
    assert_window(&window, &["main"])?;
    if payload.title.is_some()
        || payload.artist.is_some()
        || payload.album.is_some()
        || payload.cover_url.is_some()
        || payload.duration.is_some()
    {
        state.smtc.set_metadata(
            payload.title.as_deref(),
            payload.artist.as_deref(),
            payload.album.as_deref(),
            payload.cover_url.as_deref(),
            payload.duration,
        );
    }
    if payload.cover_url.is_some() || payload.local_path.is_some() || payload.title.is_some() {
        let proxy = state.configured_proxy_url();
        state.smtc.resolve_and_cache_cover(
            app.clone(),
            state.cache_dir.clone(),
            proxy.clone(),
            payload.cover_url.clone(),
            payload.local_path.clone(),
        );
        crate::taskbar::update_artwork_from_url(proxy, payload.cover_url.clone());
    }
    if let Some(vol) = payload.volume {
        state.smtc.set_mpris_volume(vol);
    }
    let is_playing = payload.state.as_deref().map(|s| s == "playing");
    if let Some(playback_state) = payload.state.as_deref() {
        state.smtc.set_playback(playback_state, payload.progress);
        crate::taskbar::update_playback_state(playback_state == "playing");
    }
    crate::tray::update_playback_info(
        &app,
        payload.title.as_deref(),
        payload.artist.as_deref(),
        payload.platform.as_deref(),
        is_playing,
        payload.repeat_mode.as_deref(),
        payload.lyric_text.as_deref(),
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Native Window Material (Windows Acrylic / macOS Vibrancy)
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn window_set_material(
    window: WebviewWindow,
    enabled: bool,
    scheme: Option<String>,
) -> CmdResult<bool> {
    assert_window(&window, &["main"])?;
    #[cfg(target_os = "windows")]
    {
        if enabled {
            let tint = if scheme.as_deref() == Some("dark") {
                Some((18, 24, 42, 190))
            } else {
                Some((244, 247, 255, 195))
            };
            Ok(window_vibrancy::apply_acrylic(&window, tint).is_ok())
        } else {
            let _ = window_vibrancy::clear_acrylic(&window);
            Ok(false)
        }
    }
    #[cfg(target_os = "macos")]
    {
        let _ = scheme;
        if enabled {
            Ok(window_vibrancy::apply_vibrancy(
                &window,
                window_vibrancy::NSVisualEffectMaterial::HudWindow,
                None,
                None,
            )
            .is_ok())
        } else {
            Ok(false)
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = (enabled, scheme);
        Ok(false)
    }
}

// ---------------------------------------------------------------------------
// Local Music Real-Time Watcher (notify)
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn watcher_setup(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    dirs: Vec<String>,
) -> CmdResult<()> {
    assert_window(&window, &["main"])?;
    state
        .watcher
        .setup(app, dirs)
        .map_err(|e| CommandError::new("watcher_error", e))
}

#[tauri::command]
pub fn watcher_change_paths(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    add_paths: Vec<String>,
    remove_paths: Vec<String>,
) -> CmdResult<()> {
    assert_window(&window, &["main"])?;
    state
        .watcher
        .change_paths(app, add_paths, remove_paths)
        .map_err(|e| CommandError::new("watcher_error", e))
}

#[tauri::command]
pub fn watcher_close(window: WebviewWindow, state: State<'_, AppState>) -> CmdResult<()> {
    assert_window(&window, &["main"])?;
    state.watcher.close();
    Ok(())
}

// ---------------------------------------------------------------------------
// DLNA / UPnP LAN Casting
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn dlna_discover(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> CmdResult<Vec<DlnaDeviceInfo>> {
    assert_window(&window, &["main"])?;
    state
        .dlna
        .discover()
        .await
        .map_err(|e| CommandError::new("dlna_error", e))
}

#[tauri::command]
pub async fn dlna_command(
    window: WebviewWindow,
    state: State<'_, AppState>,
    command: DlnaCommand,
) -> CmdResult<Option<DlnaSnapshot>> {
    assert_window(&window, &["main"])?;
    state
        .dlna
        .execute(command)
        .await
        .map_err(|e| CommandError::new("dlna_error", e))
}

// ---------------------------------------------------------------------------
// Cache Management
// ---------------------------------------------------------------------------

fn dir_size_bytes(path: &std::path::Path) -> u64 {
    let mut total = 0u64;
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                total = total.saturating_add(dir_size_bytes(&p));
            } else if let Ok(meta) = entry.metadata() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

#[tauri::command]
pub fn app_cache_size(window: WebviewWindow, state: State<'_, AppState>) -> CmdResult<u64> {
    assert_window(&window, &["main"])?;
    Ok(dir_size_bytes(&state.cache_dir))
}

#[tauri::command]
pub fn app_clear_cache(window: WebviewWindow, state: State<'_, AppState>) -> CmdResult<()> {
    assert_window(&window, &["main"])?;
    if state.cache_dir.exists() {
        let _ = std::fs::remove_dir_all(&state.cache_dir);
        let _ = std::fs::create_dir_all(&state.cache_dir);
    }
    Ok(())
}

#[tauri::command]
pub async fn app_check_update(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> CmdResult<UpdateCheckResult> {
    assert_window(&window, &["main"])?;
    let proxy = state.configured_proxy_url();
    Ok(updater::check_github_update(proxy).await)
}

#[tauri::command]
pub async fn proxy_register_qmc2(
    window: WebviewWindow,
    state: State<'_, AppState>,
    url: String,
    ekey: String,
    headers: Option<HashMap<String, String>>,
) -> CmdResult<String> {
    assert_window(&window, &["main"])?;
    state
        .plugins
        .register_qmc2_stream(
            url,
            &ekey,
            headers.unwrap_or_default(),
            state.configured_proxy_url(),
        )
        .await
        .map_err(plugin_err_to_cmd)
}

#[tauri::command]
pub async fn proxy_register_cenc(
    window: WebviewWindow,
    state: State<'_, AppState>,
    url: String,
    cek: String,
    headers: Option<HashMap<String, String>>,
) -> CmdResult<String> {
    assert_window(&window, &["main"])?;
    state
        .plugins
        .register_cenc_stream(
            url,
            &cek,
            headers.unwrap_or_default(),
            state.configured_proxy_url(),
        )
        .await
        .map_err(plugin_err_to_cmd)
}

// ---------------------------------------------------------------------------
// Legacy Electron v1 -> Tauri v2 Automatic Migration
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn migration_get_pending_renderer_data(
    window: WebviewWindow,
    state: State<'_, AppState>,
    force: Option<bool>,
) -> CmdResult<Option<crate::migration::idb::LegacyRendererSnapshot>> {
    assert_window(&window, &["main"])?;
    let storage = state.storage.clone();
    let force_flag = force.unwrap_or(false);
    tokio::task::spawn_blocking(move || {
        crate::migration::read_pending_renderer_snapshot(&storage, force_flag)
    })
    .await
    .map_err(|e| CommandError::new("migration_error", e.to_string()))?
    .map_err(|e| CommandError::new("migration_error", e))
}

#[tauri::command]
pub fn migration_mark_renderer_done(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> CmdResult<()> {
    assert_window(&window, &["main"])?;
    crate::migration::mark_renderer_migrated(&state.storage);
    Ok(())
}

#[tauri::command]
pub fn migration_status(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> CmdResult<crate::migration::LegacyMigrationSummary> {
    assert_window(&window, &["main"])?;
    Ok(crate::migration::read_saved_summary(&state.storage))
}

// ---------------------------------------------------------------------------
// Local Track Probe, Sidecar/Embedded Lyrics & OS Recycle Bin Trash
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn local_read_track(
    window: WebviewWindow,
    file_path: String,
) -> CmdResult<Option<Value>> {
    assert_window(&window, &["main"])?;
    tokio::task::spawn_blocking(move || {
        let path = PathBuf::from(&file_path);
        baka_local_music::probe_audio_file(&path).and_then(|meta| serde_json::to_value(meta).ok())
    })
    .await
    .map_err(|e| CommandError::new("local_error", e.to_string()))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalLyricResult {
    pub raw_lrc: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub translation: Option<String>,
    pub format: String,
}

fn detect_sidecar_lyric_format(ext: &str) -> &'static str {
    match ext {
        "ttml" | "xml" => "ttml",
        "alrc" => "lrc-a2",
        "yrc" => "yrc",
        "qrc" => "qrc",
        "eslrc" => "eslrc",
        "lyl" => "lyl",
        "lys" => "lys",
        "lqe" => "lqe",
        "lrc" => "lrc",
        _ => "plain",
    }
}

#[tauri::command]
pub async fn local_read_lyric(
    window: WebviewWindow,
    file_path: String,
) -> CmdResult<Option<LocalLyricResult>> {
    assert_window(&window, &["main"])?;
    tokio::task::spawn_blocking(move || {
        use lofty::{prelude::TaggedFileExt as _, tag::ItemKey};

        let audio_path = PathBuf::from(&file_path);
        if !audio_path.is_file() {
            return None;
        }
        let stem = audio_path.file_stem()?.to_string_lossy().into_owned();
        let parent = audio_path.parent()?;

        const SIDECAR_EXTS: &[&str] = &[
            "ttml", "xml", "lqe", "lys", "yrc", "qrc", "alrc", "eslrc", "lyl", "lrc", "txt",
        ];
        for ext in SIDECAR_EXTS {
            for candidate in [
                parent.join(format!("{stem}.{ext}")),
                parent.join(format!("{stem}.{}", ext.to_ascii_uppercase())),
            ] {
                if candidate.is_file() {
                    if let Ok(content) = std::fs::read_to_string(&candidate) {
                        let trimmed = content.trim();
                        if !trimmed.is_empty() {
                            return Some(LocalLyricResult {
                                raw_lrc: trimmed.to_owned(),
                                translation: None,
                                format: detect_sidecar_lyric_format(ext).to_owned(),
                            });
                        }
                    }
                }
            }
        }

        // Fallback to embedded audio tag lyrics (ID3 USLT / Vorbis LYRICS / MP4 ©lyr)
        let tagged = lofty::read_from_path(&audio_path).ok()?;
        let tag = tagged.primary_tag().or_else(|| tagged.first_tag())?;
        let raw = tag.get_string(&ItemKey::Lyrics)?.trim();
        if raw.is_empty() {
            return None;
        }
        Some(LocalLyricResult {
            raw_lrc: raw.to_owned(),
            translation: None,
            format: if raw.contains("<tt") { "ttml" } else { "lrc" }.to_owned(),
        })
    })
    .await
    .map_err(|e| CommandError::new("local_error", e.to_string()))
}

#[tauri::command]
pub async fn fs_trash(window: WebviewWindow, path: String) -> CmdResult<bool> {
    assert_window(&window, &["main"])?;
    tokio::task::spawn_blocking(move || trash_to_os_recycle_bin(&path))
        .await
        .map_err(|e| CommandError::new("fs_error", e.to_string()))?
        .map_err(|e| CommandError::new("fs_error", e))
}

fn trash_to_os_recycle_bin(path: &str) -> Result<bool, String> {
    let p = PathBuf::from(path);
    if !p.exists() {
        return Ok(false);
    }

    #[cfg(target_os = "windows")]
    {
        use windows::{
            Win32::UI::Shell::{
                FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
                SHFILEOPSTRUCTW, SHFileOperationW,
            },
            core::PCWSTR,
        };
        let mut wide: Vec<u16> = path.encode_utf16().collect();
        wide.push(0);
        wide.push(0); // double-null terminated
        let mut op = SHFILEOPSTRUCTW {
            wFunc: FO_DELETE,
            pFrom: PCWSTR(wide.as_ptr()),
            fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI).0 as u16,
            ..Default::default()
        };
        let rc = unsafe { SHFileOperationW(&mut op) };
        if rc == 0 && !op.fAnyOperationsAborted.as_bool() {
            return Ok(true);
        }
        return Err(format!("failed to move path to Recycle Bin (code {rc})"));
    }

    #[cfg(target_os = "macos")]
    {
        let escaped = path.replace('\\', "\\\\").replace('"', "\\\"");
        let status = std::process::Command::new("osascript")
            .args([
                "-e",
                &format!("tell application \"Finder\" to delete POSIX file \"{escaped}\""),
            ])
            .status()
            .map_err(|e| format!("failed to move file to Trash: {e}"))?;
        if status.success() {
            return Ok(true);
        }
        return Err(format!("Finder Trash exited with {status}"));
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let status = std::process::Command::new("gio")
            .args(["trash", path])
            .status()
            .map_err(|e| format!("failed to invoke gio trash: {e}"))?;
        if status.success() {
            return Ok(true);
        }
        return Err(format!("gio trash exited with {status}"));
    }
}
