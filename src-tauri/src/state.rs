//! Single-source-of-truth desktop application state owned by Rust.

use baka_playback::{PlaybackCoordinator, StubPlaybackBackend};
use baka_plugin_service::{LoadPluginRequest, PluginService};
use baka_storage::BakaStorage;
use std::{path::PathBuf, sync::Arc};

pub struct AppState {
    pub data_dir: PathBuf,
    pub plugin_storage_root: PathBuf,
    pub storage: Arc<BakaStorage>,
    pub plugins: Arc<PluginService>,
    pub playback: Arc<PlaybackCoordinator>,
}

impl AppState {
    pub fn initialize(data_dir: PathBuf) -> Result<Self, String> {
        let db_path = data_dir.join("bakamusic.sqlite3");
        let plugin_storage_root = data_dir.join("plugin-storage-v2");
        std::fs::create_dir_all(&plugin_storage_root)
            .map_err(|e| format!("failed to prepare plugin storage dir: {e}"))?;

        let storage = Arc::new(
            BakaStorage::open(&db_path)
                .map_err(|e| format!("failed to open sqlite storage: {e}"))?,
        );
        let plugins = Arc::new(PluginService::new());
        let playback = Arc::new(PlaybackCoordinator::new(Arc::new(StubPlaybackBackend)));

        Ok(Self {
            data_dir,
            plugin_storage_root,
            storage,
            plugins,
            playback,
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
                    proxy_url: None,
                })
                .await;
            if result.is_ok() {
                loaded += 1;
            }
        }
        Ok(loaded)
    }
}
