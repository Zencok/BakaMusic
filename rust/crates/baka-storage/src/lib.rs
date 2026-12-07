//! SQLite WAL persistence for desktop configuration, installed V2 plugins,
//! resolver bindings, playlists, and play history.

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    path::Path,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};
use thiserror::Error;

const SCHEMA_VERSION: i32 = 1;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("database error: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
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

pub struct BakaStorage {
    conn: Mutex<Connection>,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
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
        if version < SCHEMA_VERSION {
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

    pub fn get_all_config(&self) -> Result<serde_json::Map<String, Value>> {
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        let mut stmt = conn.prepare("SELECT key, value_json FROM app_config ORDER BY key ASC")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut map = serde_json::Map::new();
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
               source_url = excluded.source_url,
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

    pub fn list_playlists(&self) -> Result<Vec<StoredPlaylist>> {
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        let mut stmt = conn.prepare(
            "SELECT p.id, p.title, p.description, p.artwork, p.created_at, p.updated_at,
                    (SELECT COUNT(*) FROM playlist_tracks pt WHERE pt.playlist_id = p.id) AS track_count
             FROM playlists p
             ORDER BY p.created_at ASC",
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn config_plugins_and_playlists_roundtrip() {
        let storage = BakaStorage::open_in_memory().unwrap();
        storage
            .set_config("normal.language", &json!("zh-CN"))
            .unwrap();
        assert_eq!(
            storage.get_config("normal.language").unwrap(),
            Some(json!("zh-CN"))
        );

        let plugin = StoredPlugin {
            id: "cc.baka.qq".into(),
            source_code: "// @baka-provider 2".into(),
            manifest: json!({"id": "cc.baka.qq", "name": "QQ音乐"}),
            source_url: Some("https://example.com/qq.js".into()),
            sha256: "abc".into(),
            enabled: true,
            sort_order: 0,
            settings: json!({}),
            installed_at: 1000,
        };
        storage.upsert_plugin(&plugin).unwrap();
        assert_eq!(storage.list_plugins().unwrap().len(), 1);

        storage
            .set_resolver_binding("cc.baka.qq", Some("org.baka.lx.sample"))
            .unwrap();
        assert_eq!(storage.list_resolver_bindings().unwrap().len(), 1);

        let pl = storage
            .create_playlist("favorites", "我喜欢", None, None)
            .unwrap();
        assert_eq!(pl.id, "favorites");
        assert_eq!(storage.list_playlists().unwrap().len(), 1);

        storage.delete_plugin("cc.baka.qq").unwrap();
        assert!(storage.list_plugins().unwrap().is_empty());
        assert!(storage.list_resolver_bindings().unwrap().is_empty());
    }
}
