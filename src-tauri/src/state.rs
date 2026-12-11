//! Single-source-of-truth desktop application state owned by Rust.

use crate::{
    dlna::DlnaManager,
    downloader::DownloadManager,
    shortcuts::ShortcutManager,
    smtc::MediaControlsBridge,
    watcher::LocalMusicWatcher,
};
use baka_audio_engine::{RustNativePlaybackBackend, decoders::DecoderRuntimeConfig};
use baka_playback::{PlaybackCoordinator, PlaybackSnapshot};
use baka_plugin_service::{LoadPluginRequest, PluginDescriptor, PluginService};
use baka_storage::BakaStorage;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, Weak},
};
use tauri::{AppHandle, Emitter, Manager};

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
    pub(crate) playback_events: crate::playback_events::SnapshotRelay,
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
        let _ = baka_plugin_service::set_installed_app_version(Some(env!("CARGO_PKG_VERSION")));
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

        let snapshot_slot: Arc<Mutex<Weak<PlaybackCoordinator>>> =
            Arc::new(Mutex::new(Weak::new()));
        let slot_for_cb = snapshot_slot.clone();
        let handle_for_cb = app_handle.clone();
        let playback_events = crate::playback_events::SnapshotRelay::start(move |payload| {
            let _ = handle_for_cb.emit_str(EVENT_PLAYBACK_SNAPSHOT, payload);
        }).map_err(|error| format!("failed to start playback event worker: {error}"))?;
        let events_for_cb = playback_events.clone();
        let on_snapshot = Arc::new(move |snap: PlaybackSnapshot| {
            if let Some(coord) = slot_for_cb
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .upgrade()
            {
                if coord.publish_snapshot(snap.clone()) {
                    events_for_cb.publish(snap);
                }
            }
        });

        let mut av3a_asset_dirs = vec![data_dir.join("assets").join("av3a")];
        if let Ok(resources) = app_handle.path().resource_dir() {
            av3a_asset_dirs.push(resources.join("assets").join("av3a"));
            av3a_asset_dirs.push(resources.join("av3a"));
        }
        let backend = Arc::new(RustNativePlaybackBackend::new(
            DecoderRuntimeConfig { av3a_asset_dirs }, on_snapshot,
        ).map_err(|e| format!("failed to initialize native audio: {e}"))?);

        let playback = Arc::new(PlaybackCoordinator::new(backend));
        *snapshot_slot.lock().unwrap_or_else(|p| p.into_inner()) = Arc::downgrade(&playback);

        Ok(Self {
            data_dir,
            cache_dir,
            plugin_storage_root,
            themepacks_dir,
            storage,
            plugins,
            playback,
            playback_events,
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

    /// Return descriptors for ALL installed plugins (including disabled ones) so the
    /// Plugin Manager UI always renders them and honors `private.pluginMeta[id].disabled`.
    pub fn all_plugin_descriptors(&self) -> Vec<PluginDescriptor> {
        let Ok(stored) = self.storage.list_plugins() else {
            return self.plugins.list_loaded();
        };
        stored
            .into_iter()
            .map(|p| {
                let mut manifest = p.manifest;
                if let Some(obj) = manifest.as_object_mut() {
                    if !obj.contains_key("srcUrl") {
                        if let Some(url) = p.source_url.as_deref() {
                            if url.starts_with("http://") || url.starts_with("https://") {
                                obj.insert("srcUrl".into(), Value::String(url.to_owned()));
                            }
                        }
                    }
                }
                PluginDescriptor {
                    id: p.id,
                    manifest,
                    protocol_version: baka_plugin_service::PROTOCOL_VERSION,
                    runtime: baka_plugin_service::RUNTIME_NAME.into(),
                }
            })
            .collect()
    }

    pub async fn restore_enabled_plugins(&self) -> Result<usize, String> {
        let plugin_meta = self
            .storage
            .get_config("private.pluginMeta")
            .ok()
            .flatten();
        let stored = self
            .storage
            .list_plugins()
            .map_err(|e| format!("failed to list installed plugins: {e}"))?;

        let mut loaded = 0usize;
        for plugin in stored {
            let meta_entry = plugin_meta.as_ref().and_then(|m| {
                let display = plugin
                    .manifest
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or(&plugin.id);
                m.get(&plugin.id).or_else(|| m.get(display))
            });
            let meta_disabled = meta_entry
                .and_then(|e| e.get("disabled"))
                .and_then(Value::as_bool);
            let effective_enabled = match meta_disabled {
                Some(disabled) => !disabled,
                None => plugin.enabled,
            };
            if effective_enabled != plugin.enabled {
                let _ = self
                    .storage
                    .set_plugin_enabled(&plugin.id, effective_enabled);
            }

            if !effective_enabled {
                self.plugins.unload(&plugin.id);
                continue;
            }

            let meta_vars = meta_entry
                .and_then(|e| e.get("userVariables"))
                .filter(|v| v.is_object())
                .cloned();
            let settings = match meta_vars {
                Some(vars) if vars.as_object().is_some_and(|m| !m.is_empty()) => {
                    let _ = self.storage.update_plugin_settings(&plugin.id, &vars);
                    vars
                }
                _ => plugin.settings,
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
