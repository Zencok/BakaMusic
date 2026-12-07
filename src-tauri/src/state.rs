//! Single-source-of-truth desktop application state owned by Rust.

use baka_mpv_worker::MpvProcessBackend;
use baka_playback::{PlaybackBackend, PlaybackCoordinator, PlaybackSnapshot, StubPlaybackBackend};
use baka_plugin_service::{LoadPluginRequest, PluginService};
use baka_storage::BakaStorage;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tauri::{AppHandle, Emitter};

pub const EVENT_PLAYBACK_SNAPSHOT: &str = "baka://playback/snapshot";
pub const EVENT_NOW_PLAYING: &str = "baka://playback/now-playing";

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
    pub plugin_storage_root: PathBuf,
    pub storage: Arc<BakaStorage>,
    pub plugins: Arc<PluginService>,
    pub playback: Arc<PlaybackCoordinator>,
    pub now_playing: Mutex<NowPlayingState>,
}

impl AppState {
    pub fn initialize(data_dir: PathBuf, app_handle: AppHandle) -> Result<Self, String> {
        let db_path = data_dir.join("bakamusic.sqlite3");
        let plugin_storage_root = data_dir.join("plugin-storage-v2");
        std::fs::create_dir_all(&plugin_storage_root)
            .map_err(|e| format!("failed to prepare plugin storage dir: {e}"))?;

        let storage = Arc::new(
            BakaStorage::open(&db_path)
                .map_err(|e| format!("failed to open sqlite storage: {e}"))?,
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

        let backend: Arc<dyn PlaybackBackend> =
            if let Some(mpv) = MpvProcessBackend::try_discover(on_snapshot) {
                Arc::new(mpv)
            } else {
                Arc::new(StubPlaybackBackend)
            };

        let playback = Arc::new(PlaybackCoordinator::new(backend));
        *snapshot_slot.lock().unwrap_or_else(|p| p.into_inner()) = Some(playback.clone());

        Ok(Self {
            data_dir,
            plugin_storage_root,
            storage,
            plugins,
            playback,
            now_playing: Mutex::new(NowPlayingState::default()),
        })
    }

    pub async fn restore_enabled_plugins(&self) -> Result<usize, String> {
        let stored = self
            .storage
            .list_plugins()
            .map_err(|e| format!("failed to list installed plugins: {e}"))?;
        let mut loaded = 0usize;
        for plugin in stored.into_iter().filter(|p| p.enabled) {
            let result = self
                .plugins
                .load(LoadPluginRequest {
                    plugin_id: plugin.id.clone(),
                    code: plugin.source_code,
                    settings: plugin.settings,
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
        self.storage
            .get_config("network.proxy.url")
            .ok()
            .flatten()
            .and_then(|v| v.as_str().map(str::trim).map(str::to_owned))
            .filter(|s| !s.is_empty())
    }
}
