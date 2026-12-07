//! SQLite WAL persistence for desktop configuration, installed V2 plugins,
//! resolver bindings, playlists, favorites, local library, play history, and backup v3.

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    path::Path,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};
use thiserror::Error;

const SCHEMA_VERSION: i32 = 2;
pub const FAVORITES_PLAYLIST_ID: &str = "favorites";
pub const BACKUP_SCHEMA_VERSION: u32 = 3;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("database error: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid argument: {0}")]
    Invalid(String),
}

pub type Result<T> = std::result::Result<T, StorageError>;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredPlugin {
    pub id: String,
    pub source_code: String,
    pub manifest: Value,
    pub source_url: Option<String>,
    pub sha256: String,
    pub enabled: bool,
    pub sort_order: i64,
    pub settings: Value,
    pub installed_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolverBinding {
    pub provider_id: String,
    pub resolver_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredPlaylist {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub artwork: Option<String>,
    pub track_count: usize,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub id: i64,
    pub provider_id: String,
    pub track: Value,
    pub played_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupPlaylist {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub artwork: Option<String>,
    pub tracks: Vec<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupDocument {
    pub version: u32,
    pub exported_at: i64,
    pub config: Map<String, Value>,
    pub resolver_bindings: Vec<ResolverBinding>,
    pub playlists: Vec<BackupPlaylist>,
}

pub struct BakaStorage {
    conn: Mutex<Connection>,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn extract_track_key(track: &Value) -> Result<(String, String)> {
    let provider_id = track
        .get("platform")
        .or_else(|| track.get("providerId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| StorageError::Invalid("track missing platform/providerId".into()))?
        .to_owned();
    let id_val = track
        .get("id")
        .filter(|v| v.is_string() || v.is_number())
        .ok_or_else(|| StorageError::Invalid("track missing scalar id".into()))?;
    let id_json = serde_json::to_string(id_val)?;
    Ok((provider_id, id_json))
}

impl BakaStorage {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        let storage = Self {
            conn: Mutex::new(conn),
        };
        storage.initialize()?;
        Ok(storage)
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        let storage = Self {
            conn: Mutex::new(conn),
        };
        storage.initialize()?;
        Ok(storage)
    }

    fn initialize(&self) -> Result<()> {
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;

        let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 1 {
            conn.execute_batch(
                "
                CREATE TABLE IF NOT EXISTS app_config (
                    key TEXT PRIMARY KEY,
                    value_json TEXT NOT NULL,
                    updated_at INTEGER NOT NULL
                );
                CREATE TABLE IF NOT EXISTS installed_plugins (
                    id TEXT PRIMARY KEY,
                    source_code TEXT NOT NULL,
                    manifest_json TEXT NOT NULL,
                    source_url TEXT,
                    sha256 TEXT NOT NULL,
                    enabled INTEGER NOT NULL DEFAULT 1,
                    sort_order INTEGER NOT NULL DEFAULT 0,
                    settings_json TEXT NOT NULL DEFAULT '{}',
                    installed_at INTEGER NOT NULL
                );
                CREATE TABLE IF NOT EXISTS resolver_bindings (
                    provider_id TEXT PRIMARY KEY,
                    resolver_id TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS playlists (
                    id TEXT PRIMARY KEY,
                    title TEXT NOT NULL,
                    description TEXT,
                    artwork TEXT,
                    created_at INTEGER NOT NULL,
                    updated_at INTEGER NOT NULL
                );
                CREATE TABLE IF NOT EXISTS playlist_tracks (
                    playlist_id TEXT NOT NULL,
                    position INTEGER NOT NULL,
                    provider_id TEXT NOT NULL,
                    track_id_json TEXT NOT NULL,
                    track_json TEXT NOT NULL,
                    added_at INTEGER NOT NULL,
                    PRIMARY KEY (playlist_id, position),
                    FOREIGN KEY (playlist_id) REFERENCES playlists(id) ON DELETE CASCADE
                );
                CREATE TABLE IF NOT EXISTS play_history (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    provider_id TEXT NOT NULL,
                    track_id_json TEXT NOT NULL,
                    track_json TEXT NOT NULL,
                    played_at INTEGER NOT NULL
                );
                ",
            )?;
        }
        if version < SCHEMA_VERSION {
            conn.execute_batch(
                "
                CREATE TABLE IF NOT EXISTS local_folders (
                    path TEXT PRIMARY KEY,
                    added_at INTEGER NOT NULL
                );
                CREATE TABLE IF NOT EXISTS local_tracks (
                    id TEXT PRIMARY KEY,
                    local_path TEXT NOT NULL UNIQUE,
                    track_json TEXT NOT NULL,
                    modified_ms INTEGER NOT NULL
                );
                CREATE INDEX IF NOT EXISTS idx_playlist_tracks_lookup
                    ON playlist_tracks (playlist_id, provider_id, track_id_json);
                CREATE INDEX IF NOT EXISTS idx_play_history_time
                    ON play_history (played_at DESC);
                ",
            )?;
            let now = now_ms();
            conn.execute(
                "INSERT OR IGNORE INTO playlists (id, title, description, artwork, created_at, updated_at)
                 VALUES (?1, ?2, NULL, NULL, ?3, ?4)",
                params![FAVORITES_PLAYLIST_ID, "我喜欢", now, now],
            )?;
            conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        Ok(())
    }

    pub fn get_config(&self, key: &str) -> Result<Option<Value>> {
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        let raw: Option<String> = conn
            .query_row(
                "SELECT value_json FROM app_config WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()?;
        match raw {
            Some(text) => Ok(Some(serde_json::from_str(&text)?)),
            None => Ok(None),
        }
    }

    pub fn get_all_config(&self) -> Result<Map<String, Value>> {
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        let mut stmt = conn.prepare("SELECT key, value_json FROM app_config ORDER BY key ASC")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut map = Map::new();
        for row in rows {
            let (k, raw) = row?;
            map.insert(k, serde_json::from_str(&raw)?);
        }
        Ok(map)
    }

    pub fn set_config(&self, key: &str, value: &Value) -> Result<()> {
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        let raw = serde_json::to_string(value)?;
        conn.execute(
            "INSERT INTO app_config (key, value_json, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at",
            params![key, raw, now_ms()],
        )?;
        Ok(())
    }

    pub fn upsert_plugin(&self, plugin: &StoredPlugin) -> Result<()> {
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        let manifest_json = serde_json::to_string(&plugin.manifest)?;
        let settings_json = serde_json::to_string(&plugin.settings)?;
        conn.execute(
            "INSERT INTO installed_plugins
             (id, source_code, manifest_json, source_url, sha256, enabled, sort_order, settings_json, installed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(id) DO UPDATE SET
               source_code = excluded.source_code,
               manifest_json = excluded.manifest_json,
               source_url = COALESCE(excluded.source_url, installed_plugins.source_url),
               sha256 = excluded.sha256,
               enabled = excluded.enabled,
               sort_order = excluded.sort_order,
               settings_json = excluded.settings_json,
               installed_at = excluded.installed_at",
            params![
                plugin.id,
                plugin.source_code,
                manifest_json,
                plugin.source_url,
                plugin.sha256,
                if plugin.enabled { 1 } else { 0 },
                plugin.sort_order,
                settings_json,
                plugin.installed_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_plugin(&self, id: &str) -> Result<Option<StoredPlugin>> {
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        let row = conn
            .query_row(
                "SELECT id, source_code, manifest_json, source_url, sha256, enabled, sort_order, settings_json, installed_at
                 FROM installed_plugins WHERE id = ?1",
                params![id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, i64>(5)?,
                        row.get::<_, i64>(6)?,
                        row.get::<_, String>(7)?,
                        row.get::<_, i64>(8)?,
                    ))
                },
            )
            .optional()?;
        match row {
            Some((id, source_code, manifest_json, source_url, sha256, enabled, sort_order, settings_json, installed_at)) => {
                Ok(Some(StoredPlugin {
                    id,
                    source_code,
                    manifest: serde_json::from_str(&manifest_json)?,
                    source_url,
                    sha256,
                    enabled: enabled != 0,
                    sort_order,
                    settings: serde_json::from_str(&settings_json)?,
                    installed_at,
                }))
            }
            None => Ok(None),
        }
    }

    pub fn list_plugins(&self) -> Result<Vec<StoredPlugin>> {
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        let mut stmt = conn.prepare(
            "SELECT id, source_code, manifest_json, source_url, sha256, enabled, sort_order, settings_json, installed_at
             FROM installed_plugins
             ORDER BY sort_order ASC, id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, i64>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, i64>(8)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, source_code, manifest_json, source_url, sha256, enabled, sort_order, settings_json, installed_at) = row?;
            out.push(StoredPlugin {
                id,
                source_code,
                manifest: serde_json::from_str(&manifest_json)?,
                source_url,
                sha256,
                enabled: enabled != 0,
                sort_order,
                settings: serde_json::from_str(&settings_json)?,
                installed_at,
            });
        }
        Ok(out)
    }

    pub fn set_plugin_enabled(&self, id: &str, enabled: bool) -> Result<()> {
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        conn.execute(
            "UPDATE installed_plugins SET enabled = ?1 WHERE id = ?2",
            params![if enabled { 1 } else { 0 }, id],
        )?;
        Ok(())
    }

    pub fn update_plugin_settings(&self, id: &str, settings: &Value) -> Result<()> {
        if !settings.is_object() {
            return Err(StorageError::Invalid("plugin settings must be an object".into()));
        }
        let raw = serde_json::to_string(settings)?;
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        conn.execute(
            "UPDATE installed_plugins SET settings_json = ?1 WHERE id = ?2",
            params![raw, id],
        )?;
        Ok(())
    }

    pub fn delete_plugin(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        conn.execute("DELETE FROM installed_plugins WHERE id = ?1", params![id])?;
        conn.execute(
            "DELETE FROM resolver_bindings WHERE provider_id = ?1 OR resolver_id = ?1",
            params![id],
        )?;
        Ok(())
    }

    pub fn set_resolver_binding(&self, provider_id: &str, resolver_id: Option<&str>) -> Result<()> {
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        match resolver_id {
            Some(resolver) => {
                conn.execute(
                    "INSERT INTO resolver_bindings (provider_id, resolver_id) VALUES (?1, ?2)
                     ON CONFLICT(provider_id) DO UPDATE SET resolver_id = excluded.resolver_id",
                    params![provider_id, resolver],
                )?;
            }
            None => {
                conn.execute(
                    "DELETE FROM resolver_bindings WHERE provider_id = ?1",
                    params![provider_id],
                )?;
            }
        }
        Ok(())
    }

    pub fn get_resolver_binding(&self, provider_id: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        let result = conn
            .query_row(
                "SELECT resolver_id FROM resolver_bindings WHERE provider_id = ?1",
                params![provider_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(result)
    }

    pub fn list_resolver_bindings(&self) -> Result<Vec<ResolverBinding>> {
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        let mut stmt = conn.prepare(
            "SELECT provider_id, resolver_id FROM resolver_bindings ORDER BY provider_id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(ResolverBinding {
                provider_id: row.get(0)?,
                resolver_id: row.get(1)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn create_playlist(
        &self,
        id: &str,
        title: &str,
        description: Option<&str>,
        artwork: Option<&str>,
    ) -> Result<StoredPlaylist> {
        let now = now_ms();
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        conn.execute(
            "INSERT INTO playlists (id, title, description, artwork, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, title, description, artwork, now, now],
        )?;
        Ok(StoredPlaylist {
            id: id.into(),
            title: title.into(),
            description: description.map(str::to_owned),
            artwork: artwork.map(str::to_owned),
            track_count: 0,
            created_at: now,
            updated_at: now,
        })
    }

    pub fn rename_playlist(&self, id: &str, title: &str) -> Result<()> {
        if id == FAVORITES_PLAYLIST_ID {
            return Err(StorageError::Invalid("cannot rename built-in favorites playlist".into()));
        }
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        conn.execute(
            "UPDATE playlists SET title = ?1, updated_at = ?2 WHERE id = ?3",
            params![title, now_ms(), id],
        )?;
        Ok(())
    }

    pub fn delete_playlist(&self, id: &str) -> Result<()> {
        if id == FAVORITES_PLAYLIST_ID {
            return Err(StorageError::Invalid("cannot delete built-in favorites playlist".into()));
        }
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        conn.execute("DELETE FROM playlists WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn list_playlists(&self) -> Result<Vec<StoredPlaylist>> {
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        let mut stmt = conn.prepare(
            "SELECT p.id, p.title, p.description, p.artwork, p.created_at, p.updated_at,
                    (SELECT COUNT(*) FROM playlist_tracks pt WHERE pt.playlist_id = p.id) AS track_count
             FROM playlists p
             ORDER BY CASE WHEN p.id = 'favorites' THEN 0 ELSE 1 END, p.created_at ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(StoredPlaylist {
                id: row.get(0)?,
                title: row.get(1)?,
                description: row.get(2)?,
                artwork: row.get(3)?,
                created_at: row.get(4)?,
                updated_at: row.get(5)?,
                track_count: row.get::<_, i64>(6)? as usize,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn get_playlist_tracks(&self, playlist_id: &str) -> Result<Vec<Value>> {
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        let mut stmt = conn.prepare(
            "SELECT track_json FROM playlist_tracks WHERE playlist_id = ?1 ORDER BY position ASC",
        )?;
        let rows = stmt.query_map(params![playlist_id], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(serde_json::from_str(&row?)?);
        }
        Ok(out)
    }

    pub fn add_tracks_to_playlist(&self, playlist_id: &str, tracks: &[Value]) -> Result<usize> {
        let mut conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        let tx = conn.transaction()?;
        let mut next_pos: i64 = tx.query_row(
            "SELECT COALESCE(MAX(position) + 1, 0) FROM playlist_tracks WHERE playlist_id = ?1",
            params![playlist_id],
            |row| row.get(0),
        )?;
        let now = now_ms();
        let mut added = 0usize;
        for track in tracks {
            let (provider_id, track_id_json) = extract_track_key(track)?;
            let exists: Option<i64> = tx
                .query_row(
                    "SELECT position FROM playlist_tracks
                     WHERE playlist_id = ?1 AND provider_id = ?2 AND track_id_json = ?3 LIMIT 1",
                    params![playlist_id, provider_id, track_id_json],
                    |row| row.get(0),
                )
                .optional()?;
            if exists.is_some() {
                continue;
            }
            let raw = serde_json::to_string(track)?;
            tx.execute(
                "INSERT INTO playlist_tracks (playlist_id, position, provider_id, track_id_json, track_json, added_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![playlist_id, next_pos, provider_id, track_id_json, raw, now],
            )?;
            next_pos += 1;
            added += 1;
        }
        tx.execute(
            "UPDATE playlists SET updated_at = ?1 WHERE id = ?2",
            params![now, playlist_id],
        )?;
        tx.commit()?;
        Ok(added)
    }

    pub fn remove_track_from_playlist(
        &self,
        playlist_id: &str,
        provider_id: &str,
        track_id: &Value,
    ) -> Result<bool> {
        let track_id_json = serde_json::to_string(track_id)?;
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        let removed = conn.execute(
            "DELETE FROM playlist_tracks WHERE playlist_id = ?1 AND provider_id = ?2 AND track_id_json = ?3",
            params![playlist_id, provider_id, track_id_json],
        )?;
        if removed > 0 {
            conn.execute(
                "UPDATE playlists SET updated_at = ?1 WHERE id = ?2",
                params![now_ms(), playlist_id],
            )?;
        }
        Ok(removed > 0)
    }

    pub fn toggle_favorite(&self, track: &Value) -> Result<bool> {
        let (provider_id, track_id_json) = extract_track_key(track)?;
        let id_val: Value = serde_json::from_str(&track_id_json)?;
        if self.remove_track_from_playlist(FAVORITES_PLAYLIST_ID, &provider_id, &id_val)? {
            Ok(false)
        } else {
            self.add_tracks_to_playlist(FAVORITES_PLAYLIST_ID, std::slice::from_ref(track))?;
            Ok(true)
        }
    }

    pub fn record_play_history(&self, track: &Value, limit: usize) -> Result<()> {
        let (provider_id, track_id_json) = extract_track_key(track)?;
        let raw = serde_json::to_string(track)?;
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        conn.execute(
            "DELETE FROM play_history WHERE provider_id = ?1 AND track_id_json = ?2",
            params![provider_id, track_id_json],
        )?;
        conn.execute(
            "INSERT INTO play_history (provider_id, track_id_json, track_json, played_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![provider_id, track_id_json, raw, now_ms()],
        )?;
        conn.execute(
            "DELETE FROM play_history WHERE id NOT IN (
                SELECT id FROM play_history ORDER BY played_at DESC LIMIT ?1
             )",
            params![limit.max(1) as i64],
        )?;
        Ok(())
    }

    pub fn list_play_history(&self, limit: usize) -> Result<Vec<HistoryEntry>> {
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        let mut stmt = conn.prepare(
            "SELECT id, provider_id, track_json, played_at FROM play_history ORDER BY played_at DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit.max(1) as i64], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, provider_id, raw, played_at) = row?;
            out.push(HistoryEntry {
                id,
                provider_id,
                track: serde_json::from_str(&raw)?,
                played_at,
            });
        }
        Ok(out)
    }

    pub fn clear_play_history(&self) -> Result<()> {
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        conn.execute("DELETE FROM play_history", [])?;
        Ok(())
    }

    pub fn add_local_folder(&self, path: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        conn.execute(
            "INSERT OR IGNORE INTO local_folders (path, added_at) VALUES (?1, ?2)",
            params![path, now_ms()],
        )?;
        Ok(())
    }

    pub fn remove_local_folder(&self, path: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        conn.execute("DELETE FROM local_folders WHERE path = ?1", params![path])?;
        Ok(())
    }

    pub fn list_local_folders(&self) -> Result<Vec<String>> {
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        let mut stmt = conn.prepare("SELECT path FROM local_folders ORDER BY added_at ASC")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn replace_local_tracks(&self, tracks: &[Value]) -> Result<usize> {
        let mut conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM local_tracks", [])?;
        let mut count = 0usize;
        for track in tracks {
            let id = track
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| StorageError::Invalid("local track missing id".into()))?;
            let local_path = track
                .get("localPath")
                .and_then(Value::as_str)
                .ok_or_else(|| StorageError::Invalid("local track missing localPath".into()))?;
            let modified_ms = track
                .get("modifiedMs")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let raw = serde_json::to_string(track)?;
            tx.execute(
                "INSERT OR REPLACE INTO local_tracks (id, local_path, track_json, modified_ms)
                 VALUES (?1, ?2, ?3, ?4)",
                params![id, local_path, raw, modified_ms],
            )?;
            count += 1;
        }
        tx.commit()?;
        Ok(count)
    }

    pub fn list_local_tracks(&self) -> Result<Vec<Value>> {
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        let mut stmt = conn.prepare("SELECT track_json FROM local_tracks ORDER BY local_path ASC")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(serde_json::from_str(&row?)?);
        }
        Ok(out)
    }

    pub fn export_backup(&self) -> Result<BackupDocument> {
        let config = self.get_all_config()?;
        let resolver_bindings = self.list_resolver_bindings()?;
        let playlists_meta = self.list_playlists()?;
        let mut playlists = Vec::with_capacity(playlists_meta.len());
        for pl in playlists_meta {
            let tracks = self.get_playlist_tracks(&pl.id)?;
            playlists.push(BackupPlaylist {
                id: pl.id,
                title: pl.title,
                description: pl.description,
                artwork: pl.artwork,
                tracks,
            });
        }
        Ok(BackupDocument {
            version: BACKUP_SCHEMA_VERSION,
            exported_at: now_ms(),
            config,
            resolver_bindings,
            playlists,
        })
    }

    pub fn import_backup(&self, doc: &BackupDocument) -> Result<Value> {
        if doc.version != BACKUP_SCHEMA_VERSION {
            return Err(StorageError::Invalid(format!(
                "unsupported backup version {}",
                doc.version
            )));
        }
        for (k, v) in &doc.config {
            self.set_config(k, v)?;
        }
        for binding in &doc.resolver_bindings {
            self.set_resolver_binding(&binding.provider_id, Some(&binding.resolver_id))?;
        }
        let mut imported_playlists = 0usize;
        let mut imported_tracks = 0usize;
        let existing_ids: std::collections::HashSet<String> = self
            .list_playlists()?
            .into_iter()
            .map(|p| p.id)
            .collect();
        for pl in &doc.playlists {
            if !existing_ids.contains(&pl.id) {
                self.create_playlist(
                    &pl.id,
                    &pl.title,
                    pl.description.as_deref(),
                    pl.artwork.as_deref(),
                )?;
            }
            imported_tracks += self.add_tracks_to_playlist(&pl.id, &pl.tracks)?;
            imported_playlists += 1;
        }
        Ok(json!({
            "playlists": imported_playlists,
            "tracks": imported_tracks,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlists_favorites_history_and_backup_roundtrip_preserve_raw_ids() {
        let storage = BakaStorage::open_in_memory().unwrap();
        assert_eq!(storage.list_playlists().unwrap()[0].id, FAVORITES_PLAYLIST_ID);

        let wy_track = json!({"id": 186016, "platform": "cc.baka.wy", "title": "晴天", "artist": "周杰伦"});
        let qq_track = json!({"id": "0039MnYb0qxYhV", "platform": "cc.baka.qq", "title": "晴天", "artist": "周杰伦"});

        assert!(storage.toggle_favorite(&wy_track).unwrap());
        assert!(storage.toggle_favorite(&qq_track).unwrap());
        let favs = storage.get_playlist_tracks(FAVORITES_PLAYLIST_ID).unwrap();
        assert_eq!(favs.len(), 2);
        // Verify numeric vs string RawId scalar types survive SQLite roundtrip!
        assert!(favs[0]["id"].is_i64());
        assert!(favs[1]["id"].is_string());

        storage.record_play_history(&wy_track, 100).unwrap();
        assert_eq!(storage.list_play_history(10).unwrap().len(), 1);

        let backup = storage.export_backup().unwrap();
        let restored = BakaStorage::open_in_memory().unwrap();
        let summary = restored.import_backup(&backup).unwrap();
        assert_eq!(summary["tracks"], 2);
        let restored_favs = restored.get_playlist_tracks(FAVORITES_PLAYLIST_ID).unwrap();
        assert!(restored_favs[0]["id"].is_i64());
        assert!(restored_favs[1]["id"].is_string());
    }
}
