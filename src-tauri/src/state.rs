//! Single-source-of-truth desktop application state owned by Rust.

use crate::{
    dlna::DlnaManager,
    downloader::DownloadManager,
    shortcuts::ShortcutManager,
    smtc::MediaControlsBridge,
    watcher::LocalMusicWatcher,
};
use baka_mpv_worker::MpvProcessBackend;
use baka_playback::{PlaybackBackend, PlaybackCoordinator, PlaybackSnapshot, StubPlaybackBackend};
use baka_plugin_service::{LoadPluginRequest, PluginService};
use baka_storage::BakaStorage;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tauri::{AppHandle, Emitter};

pub const EVENT_PLAYBACK_SNAPSHOT: &str = "baka://playback/snapshot";
pub const EVENT_NOW_PLAYING: &str = "baka://playback/now-playing";
pub const EVENT_PLAYBACK_LOG: &str = "baka://plugins/playback-log";
const PLAYBACK_LOG_LIMIT: usize = 500;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NowPlayingState {
    pub track: Option<Value>,
    pub lyrics: Option<Value>,
    pub current_lyric_line: Option<String>,
    pub current_lyric_translation: Option<String>,
}

pub struct AppState {
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub plugin_storage_root: PathBuf,
    pub themepacks_dir: PathBuf,
    pub storage: Arc<BakaStorage>,
    pub plugins: Arc<PluginService>,
    pub playback: Arc<PlaybackCoordinator>,
    pub mpv_backend: Option<Arc<MpvProcessBackend>>,
    pub downloads: DownloadManager,
    pub watcher: LocalMusicWatcher,
    pub dlna: DlnaManager,
    pub smtc: MediaControlsBridge,
    pub shortcuts: ShortcutManager,
    pub now_playing: Mutex<NowPlayingState>,
    pub playback_logs: Mutex<Vec<Value>>,
}

impl AppState {
    pub fn initialize(data_dir: PathBuf, app_handle: AppHandle) -> Result<Self, String> {
        let db_path = data_dir.join("bakamusic.sqlite3");
        let cache_dir = data_dir.join("cache");
        let plugin_storage_root = data_dir.join("plugin-storage-v2");
        let themepacks_dir = data_dir.join("themepacks");
        std::fs::create_dir_all(&cache_dir)
            .map_err(|e| format!("failed to prepare cache dir: {e}"))?;
        std::fs::create_dir_all(&plugin_storage_root)
            .map_err(|e| format!("failed to prepare plugin storage dir: {e}"))?;
        std::fs::create_dir_all(&themepacks_dir)
            .map_err(|e| format!("failed to prepare themepacks dir: {e}"))?;

        let storage = Arc::new(
            BakaStorage::open(&db_path)
                .map_err(|e| format!("failed to open sqlite storage: {e}"))?,
        );
        let mut initial_playback_logs = Vec::new();
        let _ = crate::migration::migrate_host_files_if_needed(
            &storage,
            &plugin_storage_root,
            &themepacks_dir,
            &mut initial_playback_logs,
        );
        let plugins = Arc::new(PluginService::new());

        let snapshot_slot: Arc<Mutex<Option<Arc<PlaybackCoordinator>>>> =
            Arc::new(Mutex::new(None));
        let slot_for_cb = snapshot_slot.clone();
        let handle_for_cb = app_handle.clone();
        let on_snapshot = Arc::new(move |snap: PlaybackSnapshot| {
            if let Some(coord) = slot_for_cb
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .as_ref()
            {
                coord.publish_snapshot(snap.clone());
            }
            let _ = handle_for_cb.emit(EVENT_PLAYBACK_SNAPSHOT, &snap);
        });

        let (backend, mpv_backend): (Arc<dyn PlaybackBackend>, Option<Arc<MpvProcessBackend>>) =
            if let Some(mpv) = MpvProcessBackend::try_discover(on_snapshot) {
                let arc = Arc::new(mpv);
                (arc.clone(), Some(arc))
            } else {
                (Arc::new(StubPlaybackBackend), None)
            };

        let playback = Arc::new(PlaybackCoordinator::new(backend));
        *snapshot_slot.lock().unwrap_or_else(|p| p.into_inner()) = Some(playback.clone());

        Ok(Self {
            data_dir,
            cache_dir,
            plugin_storage_root,
            themepacks_dir,
            storage,
            plugins,
            playback,
            mpv_backend,
            downloads: DownloadManager::default(),
            watcher: LocalMusicWatcher::default(),
            dlna: DlnaManager::default(),
            smtc: MediaControlsBridge::default(),
            shortcuts: ShortcutManager::default(),
            now_playing: Mutex::new(NowPlayingState::default()),
            playback_logs: Mutex::new(initial_playback_logs),
        })
    }

    pub fn append_playback_log(&self, app: &AppHandle, entry: Value) {
        {
            let mut logs = self.playback_logs.lock().unwrap_or_else(|p| p.into_inner());
            logs.push(entry.clone());
            if logs.len() > PLAYBACK_LOG_LIMIT {
                let overflow = logs.len() - PLAYBACK_LOG_LIMIT;
                logs.drain(0..overflow);
            }
        }
        let _ = app.emit(EVENT_PLAYBACK_LOG, entry);
    }

    pub fn get_plugin_user_variables(&self, plugin_id: &str) -> Value {
        let meta = self
            .storage
            .get_config("private.pluginMeta")
            .ok()
            .flatten();
        if let Some(vars) = meta
            .as_ref()
            .and_then(|m| m.get(plugin_id))
            .and_then(|p| p.get("userVariables"))
            .filter(|v| v.is_object())
        {
            return vars.clone();
        }
        json!({})
    }

    pub async fn restore_enabled_plugins(&self) -> Result<usize, String> {
        let stored = self
            .storage
            .list_plugins()
            .map_err(|e| format!("failed to list installed plugins: {e}"))?;
        let mut loaded = 0usize;
        for plugin in stored.into_iter().filter(|p| p.enabled) {
            let meta_vars = self.get_plugin_user_variables(&plugin.id);
            let settings = if meta_vars
                .as_object()
                .map(|m| !m.is_empty())
                .unwrap_or(false)
            {
                meta_vars
            } else {
                plugin.settings
            };
            let result = self
                .plugins
                .load(LoadPluginRequest {
                    plugin_id: plugin.id.clone(),
                    code: plugin.source_code,
                    settings,
                    storage_root: self.plugin_storage_root.clone(),
                    proxy_url: self.configured_proxy_url(),
                })
                .await;
            if result.is_ok() {
                loaded += 1;
            }
        }
        Ok(loaded)
    }

    pub fn configured_proxy_url(&self) -> Option<String> {
        let enabled = self
            .storage
            .get_config("network.proxy.enabled")
            .ok()
            .flatten()
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !enabled {
            return None;
        }
        if let Some(url) = self
            .storage
            .get_config("network.proxy.url")
            .ok()
            .flatten()
            .and_then(|v| v.as_str().map(str::trim).map(str::to_owned))
            .filter(|s| !s.is_empty())
        {
            return Some(url);
        }
        let host = self
            .storage
            .get_config("network.proxy.host")
            .ok()
            .flatten()
            .and_then(|v| v.as_str().map(str::trim).map(str::to_owned))
            .filter(|s| !s.is_empty())?;
        let port = self
            .storage
            .get_config("network.proxy.port")
            .ok()
            .flatten()
            .and_then(|v| match v {
                Value::String(s) => Some(s.trim().to_owned()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
            .filter(|s| !s.is_empty());
        let user = self
            .storage
            .get_config("network.proxy.username")
            .ok()
            .flatten()
            .and_then(|v| v.as_str().map(str::trim).map(str::to_owned))
            .filter(|s| !s.is_empty());
        let pass = self
            .storage
            .get_config("network.proxy.password")
            .ok()
            .flatten()
            .and_then(|v| v.as_str().map(str::trim).map(str::to_owned))
            .unwrap_or_default();

        let (scheme, clean_host) = if let Some((s, rest)) = host.split_once("://") {
            (s.to_owned(), rest.to_owned())
        } else {
            ("http".to_owned(), host)
        };
        let auth = match user {
            Some(u) => format!("{u}:{pass}@"),
            None => String::new(),
        };
        let host_port = match port {
            Some(p) if !clean_host.contains(':') => format!("{clean_host}:{p}"),
            _ => clean_host,
        };
        Some(format!("{scheme}://{auth}{host_port}"))
    }
}
