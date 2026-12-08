//! Automatic first-launch migration from legacy Electron v1 (`BakaMusic`) to Tauri v2.
//!
//! Migration is strictly **read-only** on the legacy directory and idempotent:
//! - Host layer (config, V2/LX plugins, plugin KV storage, theme packs, playback logs)
//!   migrates automatically on first startup before plugins restore.
//! - Renderer layer (Chromium `Local Storage` + `IndexedDB` for `musicSheetDB`,
//!   `userPerferenceDB`, and `listeningStatisticsDB`) is parsed in pure Rust and
//!   served once to `bootstrap.ts` before Dexie stores initialize.

pub mod idb;
pub mod leveldb;
pub mod v8_ssv;

use crate::state::AppState;
use baka_storage::{BakaStorage, StoredPlugin};
use idb::LegacyRendererSnapshot;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub const CONFIG_KEY_HOST_MIGRATED: &str = "legacy_v1.host_migrated";
pub const CONFIG_KEY_PLUGINS_MIGRATED: &str = "legacy_v1.plugins_migrated";
pub const CONFIG_KEY_RENDERER_MIGRATED: &str = "legacy_v1.renderer_migrated";
pub const CONFIG_KEY_MIGRATION_SUMMARY: &str = "legacy_v1.migration_summary";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyMigrationSummary {
    pub legacy_dir: Option<String>,
    pub host_migrated: bool,
    pub renderer_migrated: bool,
    pub config_keys_imported: usize,
    pub plugins_imported: usize,
    pub plugin_storages_copied: usize,
    pub themepacks_copied: usize,
    pub playback_logs_imported: usize,
}

/// Locate the legacy Electron v1 `userData` directory on Windows, macOS, or Linux.
pub fn discover_legacy_user_data_dir() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("BAKAMUSIC_LEGACY_DATA_DIR") {
        let p = PathBuf::from(explicit);
        if is_legacy_data_dir(&p) {
            return Some(p);
        }
    }

    let mut candidates = Vec::new();
    #[cfg(target_os = "windows")]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            candidates.push(PathBuf::from(&appdata).join("BakaMusic"));
            candidates.push(PathBuf::from(&appdata).join("bakamusic"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            let base = PathBuf::from(home).join("Library").join("Application Support");
            candidates.push(base.join("BakaMusic"));
            candidates.push(base.join("bakamusic"));
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
            candidates.push(PathBuf::from(&xdg).join("BakaMusic"));
            candidates.push(PathBuf::from(&xdg).join("bakamusic"));
        }
        if let Ok(home) = std::env::var("HOME") {
            let base = PathBuf::from(home).join(".config");
            candidates.push(base.join("BakaMusic"));
            candidates.push(base.join("bakamusic"));
        }
    }

    candidates.into_iter().find(|p| is_legacy_data_dir(p))
}

fn is_legacy_data_dir(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    dir.join("config.json").is_file()
        || dir.join("bakamusic-plugins-v2").is_dir()
        || dir.join("bakamusic-themepacks").is_dir()
        || dir.join("IndexedDB").is_dir()
}

fn flag_is_true(storage: &BakaStorage, key: &str) -> bool {
    storage
        .get_config(key)
        .ok()
        .flatten()
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

/// Step 1 (synchronous in `AppState::initialize`): migrate `config.json`, `themepacks`,
/// `plugin-storage-v2`, and `plugin-playback-log.ndjson` from legacy Electron v1.
pub fn migrate_host_files_if_needed(
    storage: &BakaStorage,
    plugin_storage_root: &Path,
    themepacks_dir: &Path,
    playback_logs: &mut Vec<Value>,
) -> LegacyMigrationSummary {
    if flag_is_true(storage, CONFIG_KEY_HOST_MIGRATED) {
        return read_saved_summary(storage);
    }

    let Some(legacy_dir) = discover_legacy_user_data_dir() else {
        return LegacyMigrationSummary::default();
    };

    let mut summary = LegacyMigrationSummary {
        legacy_dir: Some(legacy_dir.to_string_lossy().into_owned()),
        host_migrated: true,
        renderer_migrated: flag_is_true(storage, CONFIG_KEY_RENDERER_MIGRATED),
        ..Default::default()
    };

    // 1. Copy installed theme packs (non-destructive)
    let legacy_themes = legacy_dir.join("bakamusic-themepacks");
    if legacy_themes.is_dir() {
        if let Ok(entries) = fs::read_dir(&legacy_themes) {
            for entry in entries.flatten() {
                let src = entry.path();
                if !src.is_dir() {
                    continue;
                }
                let Some(name) = src.file_name() else {
                    continue;
                };
                let dst = themepacks_dir.join(name);
                if !dst.exists() && copy_dir_recursive(&src, &dst).is_ok() {
                    summary.themepacks_copied += 1;
                }
            }
        }
    }

    // 2. Copy plugin KV/session SQLite stores (preserving login states & cookies)
    let legacy_plugin_storage = legacy_dir.join("bakamusic-plugin-storage-v2");
    if legacy_plugin_storage.is_dir() {
        if let Ok(entries) = fs::read_dir(&legacy_plugin_storage) {
            for entry in entries.flatten() {
                let src = entry.path();
                if !src.is_file() {
                    continue;
                }
                let Some(name) = src.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if !name.ends_with(".sqlite3") {
                    continue;
                }
                let dst = plugin_storage_root.join(name);
                if !dst.exists() && fs::copy(&src, &dst).is_ok() {
                    summary.plugin_storages_copied += 1;
                }
            }
        }
    }

    // 3. Import legacy config.json into SQLite app_config (rewriting legacy theme paths)
    let config_path = legacy_dir.join("config.json");
    if let Ok(raw) = fs::read_to_string(&config_path) {
        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&raw) {
            let legacy_themes_str = legacy_themes.to_string_lossy().into_owned();
            let new_themes_str = themepacks_dir.to_string_lossy().into_owned();

            for (key, mut value) in map {
                if key == "$schema-version" {
                    continue;
                }
                rewrite_legacy_paths(&mut value, &legacy_themes_str, &new_themes_str);
                // Only write keys not already explicitly set in v2
                let already_set = storage.get_config(&key).ok().flatten().is_some();
                if !already_set && storage.set_config(&key, &value).is_ok() {
                    summary.config_keys_imported += 1;
                }
            }

            // Sync resolver bindings table
            if let Ok(Some(Value::Object(bindings))) =
                storage.get_config("private.pluginResolverBindings")
            {
                for (provider_id, resolver_val) in bindings {
                    if let Some(resolver_id) = resolver_val.as_str() {
                        let _ = storage.set_resolver_binding(&provider_id, Some(resolver_id));
                    }
                }
            }

            // Sync local music watch dirs table
            if let Ok(Some(Value::Array(dirs))) = storage.get_config("localMusic.watchDir") {
                for dir in dirs {
                    if let Some(path) = dir.as_str() {
                        if !path.trim().is_empty() {
                            let _ = storage.add_local_folder(path);
                        }
                    }
                }
            }
        }
    }

    // 4. Import recent playback diagnostic logs (last 500 NDJSON lines)
    let log_path = legacy_dir.join("plugin-playback-log.ndjson");
    if let Ok(raw) = fs::read_to_string(&log_path) {
        let mut parsed: Vec<Value> = raw
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
            .collect();
        if parsed.len() > 500 {
            let drain = parsed.len() - 500;
            parsed.drain(0..drain);
        }
        summary.playback_logs_imported = parsed.len();
        playback_logs.extend(parsed);
    }

    let _ = storage.set_config(CONFIG_KEY_HOST_MIGRATED, &json!(true));
    save_summary(storage, &summary);
    summary
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyIntegrityMeta {
    package_id: Option<String>,
    source_url: Option<String>,
}

/// Step 2 (async at startup right before `restore_enabled_plugins`):
/// import legacy `bakamusic-plugins-v2/*.js` into `installed_plugins` table via QuickJS inspect.
pub async fn migrate_legacy_plugins_if_needed(state: &AppState) -> usize {
    if flag_is_true(&state.storage, CONFIG_KEY_PLUGINS_MIGRATED) {
        return 0;
    }
    let Some(legacy_dir) = discover_legacy_user_data_dir() else {
        return 0;
    };
    let plugins_dir = legacy_dir.join("bakamusic-plugins-v2");
    if !plugins_dir.is_dir() {
        let _ = state
            .storage
            .set_config(CONFIG_KEY_PLUGINS_MIGRATED, &json!(true));
        return 0;
    }

    let existing_ids: HashMap<String, ()> = state
        .storage
        .list_plugins()
        .unwrap_or_default()
        .into_iter()
        .map(|p| (p.id, ()))
        .collect();

    let plugin_meta = state
        .storage
        .get_config("private.pluginMeta")
        .ok()
        .flatten();

    let mut js_files: Vec<PathBuf> = fs::read_dir(&plugins_dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("js"))
        })
        .collect();
    js_files.sort();

    let mut imported = 0usize;
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);

    for (idx, js_path) in js_files.into_iter().enumerate() {
        let Ok(code) = fs::read_to_string(&js_path) else {
            continue;
        };
        if code.trim().is_empty() {
            continue;
        }
        let integrity_path = PathBuf::from(format!("{}.integrity.json", js_path.display()));
        let integrity = fs::read_to_string(&integrity_path)
            .ok()
            .and_then(|s| serde_json::from_str::<LegacyIntegrityMeta>(&s).ok());

        let Ok(descriptor) = state.plugins.inspect(&code, json!({})).await else {
            continue;
        };
        let manifest = descriptor.manifest;
        let plugin_id = integrity
            .as_ref()
            .and_then(|m| m.package_id.clone())
            .filter(|s| !s.is_empty())
            .or_else(|| (!descriptor.id.is_empty()).then_some(descriptor.id))
            .or_else(|| {
                manifest
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| format!("legacy-plugin-{idx}"));

        if existing_ids.contains_key(&plugin_id) {
            continue;
        }

        let display_name = manifest
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(&plugin_id);

        // Match pluginMeta by either packageId or display name (v1 keyed pluginMeta by display name)
        let meta_entry = plugin_meta.as_ref().and_then(|m| {
            m.get(&plugin_id)
                .or_else(|| m.get(display_name))
        });
        let disabled = meta_entry
            .and_then(|e| e.get("disabled"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let sort_order = meta_entry
            .and_then(|e| e.get("order"))
            .and_then(Value::as_i64)
            .unwrap_or(idx as i64);
        let user_vars = meta_entry
            .and_then(|e| e.get("userVariables"))
            .filter(|v| v.is_object())
            .cloned()
            .unwrap_or_else(|| json!({}));

        let sha256 = format!("{:x}", Sha256::digest(code.as_bytes()));
        let record = StoredPlugin {
            id: plugin_id,
            source_code: code,
            manifest,
            source_url: integrity.and_then(|m| m.source_url),
            sha256,
            enabled: !disabled,
            sort_order,
            settings: user_vars,
            installed_at: now_ms,
        };
        if state.storage.upsert_plugin(&record).is_ok() {
            imported += 1;
        }
    }

    let _ = state
        .storage
        .set_config(CONFIG_KEY_PLUGINS_MIGRATED, &json!(true));
    let mut summary = read_saved_summary(&state.storage);
    summary.plugins_imported = summary.plugins_imported.max(imported);
    save_summary(&state.storage, &summary);
    imported
}

/// Step 3 (invoked by renderer `bootstrap.ts` before initializing Dexie stores):
/// extract legacy Chromium `Local Storage` + `IndexedDB` snapshot in pure Rust.
pub fn read_pending_renderer_snapshot(
    storage: &BakaStorage,
    force: bool,
) -> Result<Option<LegacyRendererSnapshot>, String> {
    if !force && flag_is_true(storage, CONFIG_KEY_RENDERER_MIGRATED) {
        return Ok(None);
    }
    let Some(legacy_dir) = discover_legacy_user_data_dir() else {
        return Ok(None);
    };

    let local_storage = idb::extract_local_storage(&legacy_dir).unwrap_or_default();
    let (music_sheet_db, user_preference_db, listening_statistics_db) =
        idb::extract_indexed_db(&legacy_dir).unwrap_or_default();

    let snapshot = LegacyRendererSnapshot {
        local_storage,
        music_sheet_db,
        user_preference_db,
        listening_statistics_db,
    };
    if snapshot.is_empty() {
        let _ = storage.set_config(CONFIG_KEY_RENDERER_MIGRATED, &json!(true));
        return Ok(None);
    }
    Ok(Some(snapshot))
}

pub fn mark_renderer_migrated(storage: &BakaStorage) {
    let _ = storage.set_config(CONFIG_KEY_RENDERER_MIGRATED, &json!(true));
    let mut summary = read_saved_summary(storage);
    summary.renderer_migrated = true;
    save_summary(storage, &summary);
}

pub fn read_saved_summary(storage: &BakaStorage) -> LegacyMigrationSummary {
    storage
        .get_config(CONFIG_KEY_MIGRATION_SUMMARY)
        .ok()
        .flatten()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

fn save_summary(storage: &BakaStorage, summary: &LegacyMigrationSummary) {
    if let Ok(val) = serde_json::to_value(summary) {
        let _ = storage.set_config(CONFIG_KEY_MIGRATION_SUMMARY, &val);
    }
}

fn rewrite_legacy_paths(val: &mut Value, old_prefix: &str, new_prefix: &str) {
    match val {
        Value::String(s) => {
            if !old_prefix.is_empty() && s.contains(old_prefix) {
                *s = s.replace(old_prefix, new_prefix);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                rewrite_legacy_paths(item, old_prefix, new_prefix);
            }
        }
        Value::Object(map) => {
            for (_, v) in map.iter_mut() {
                rewrite_legacy_paths(v, old_prefix, new_prefix);
            }
        }
        _ => {}
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    for entry in fs::read_dir(src).map_err(|e| e.to_string())?.flatten() {
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else if from.is_file() {
            fs::copy(&from, &to).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// Optional read-only smoke test against a real legacy Electron v1 data directory when present.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_legacy_themepack_paths_recursively() {
        let mut val = json!({
            "path": r"C:\Users\Demo\AppData\Roaming\BakaMusic\bakamusic-themepacks\abc",
            "nested": [r"C:\Users\Demo\AppData\Roaming\BakaMusic\bakamusic-themepacks\xyz\index.css"]
        });
        rewrite_legacy_paths(
            &mut val,
            r"C:\Users\Demo\AppData\Roaming\BakaMusic\bakamusic-themepacks",
            r"C:\Users\Demo\AppData\Roaming\cc.baka.music.desktop\themepacks",
        );
        assert_eq!(
            val["path"],
            r"C:\Users\Demo\AppData\Roaming\cc.baka.music.desktop\themepacks\abc"
        );
    }

    #[test]
    fn parses_real_legacy_appdata_readonly_if_present() {
        let Some(legacy_dir) = discover_legacy_user_data_dir() else {
            return;
        };
        let ls = idb::extract_local_storage(&legacy_dir).unwrap();
        let (sheets, prefs, stats) = idb::extract_indexed_db(&legacy_dir).unwrap();
        println!(
            "[legacy-v1-readonly] ls_keys={} sheets={} musicStore={} sheetMusic={} localMusic={} prefs={} statsMeta={} statsEntries={}",
            ls.len(),
            sheets.sheets.len(),
            sheets.music_store.len(),
            sheets.sheet_music.len(),
            sheets.local_music_store.len(),
            prefs.len(),
            stats.meta.len(),
            stats.entries.len(),
        );
        // Also verify host file migration into an isolated temp/in-memory target (read-only on legacy dir)
        let tmp = std::env::temp_dir().join(format!("baka-migrate-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let p_storage = tmp.join("plugin-storage-v2");
        let p_themes = tmp.join("themepacks");
        fs::create_dir_all(&p_storage).unwrap();
        fs::create_dir_all(&p_themes).unwrap();
        let mem_db = BakaStorage::open_in_memory().unwrap();
        let mut logs = Vec::new();
        let summary = migrate_host_files_if_needed(&mem_db, &p_storage, &p_themes, &mut logs);
        println!(
            "[legacy-v1-host-test] config={} pluginStorages={} themepacks={} logs={}",
            summary.config_keys_imported,
            summary.plugin_storages_copied,
            summary.themepacks_copied,
            summary.playback_logs_imported,
        );
        assert!(summary.host_migrated);
        assert!(summary.config_keys_imported > 0);
        // Second call must be idempotent
        let summary2 = migrate_host_files_if_needed(&mem_db, &p_storage, &p_themes, &mut logs);
        assert_eq!(summary2.config_keys_imported, summary.config_keys_imported);
        let _ = fs::remove_dir_all(&tmp);

        // Verify we parsed non-empty records if legacy DB has data
        assert!(
            !ls.is_empty()
                || !sheets.sheets.is_empty()
                || !prefs.is_empty()
                || !stats.entries.is_empty(),
            "expected at least one decoded record from legacy directory {}",
            legacy_dir.display()
        );
    }
}
