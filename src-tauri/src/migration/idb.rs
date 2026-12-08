//! Pure-Rust Chromium `Local Storage` and `IndexedDB` extractors for legacy Electron v1.

use super::{
    leveldb::{read_leveldb_dir, read_varint},
    v8_ssv::{DecodedIdbValue, decode_idb_ssv, decode_idb_value},
};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyMusicSheetDb {
    pub sheets: Vec<Value>,
    pub music_store: Vec<Value>,
    pub sheet_music: Vec<Value>,
    pub local_music_store: Vec<Value>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyListeningStatisticsDb {
    pub meta: Vec<Value>,
    pub entries: Vec<Value>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyRendererSnapshot {
    pub local_storage: HashMap<String, String>,
    pub music_sheet_db: LegacyMusicSheetDb,
    pub user_preference_db: Vec<Value>,
    pub listening_statistics_db: LegacyListeningStatisticsDb,
}

impl LegacyRendererSnapshot {
    pub fn is_empty(&self) -> bool {
        self.local_storage.is_empty()
            && self.music_sheet_db.sheets.is_empty()
            && self.music_sheet_db.music_store.is_empty()
            && self.music_sheet_db.sheet_music.is_empty()
            && self.music_sheet_db.local_music_store.is_empty()
            && self.user_preference_db.is_empty()
            && self.listening_statistics_db.meta.is_empty()
            && self.listening_statistics_db.entries.is_empty()
    }
}

/// Extract Chromium `Local Storage` entries from `<legacy_dir>/Local Storage/leveldb`.
pub fn extract_local_storage(legacy_dir: &Path) -> Result<HashMap<String, String>, String> {
    let dir = legacy_dir.join("Local Storage").join("leveldb");
    let raw_map = read_leveldb_dir(&dir)?;

    let mut by_origin: HashMap<String, HashMap<String, String>> = HashMap::new();

    for (k, v) in raw_map {
        // Chromium LocalStorage key format: `_<origin>\x00<0x00=UTF16LE | 0x01=Latin1><key>`
        if k.first() != Some(&b'_') {
            continue;
        }
        let Some(sep) = k[1..].iter().position(|&b| b == 0) else {
            continue;
        };
        let origin = String::from_utf8_lossy(&k[1..1 + sep]).into_owned();
        let rest = &k[1 + sep + 1..];
        let Some(key_str) = decode_ls_string(rest) else {
            continue;
        };
        let Some(val_str) = decode_ls_string(&v) else {
            continue;
        };
        by_origin
            .entry(origin)
            .or_default()
            .insert(key_str, val_str);
    }

    // Prefer production Electron `file://` origin, then any `http://localhost*` dev origin.
    if let Some(prod) = by_origin.remove("file://") {
        if !prod.is_empty() {
            return Ok(prod);
        }
    }
    for (origin, map) in by_origin {
        if origin.starts_with("http://localhost") && !map.is_empty() {
            return Ok(map);
        }
    }
    Ok(HashMap::new())
}

fn decode_ls_string(raw: &[u8]) -> Option<String> {
    let (&enc, payload) = raw.split_first()?;
    match enc {
        0x00 => {
            let mut units = Vec::with_capacity(payload.len() / 2);
            for chunk in payload.chunks_exact(2) {
                units.push(u16::from_le_bytes([chunk[0], chunk[1]]));
            }
            Some(String::from_utf16_lossy(&units))
        }
        0x01 => {
            if let Ok(s) = std::str::from_utf8(payload) {
                Some(s.to_owned())
            } else {
                Some(payload.iter().map(|&b| b as char).collect())
            }
        }
        _ => None,
    }
}

/// Extract Dexie databases (`musicSheetDB`, `userPerferenceDB`, `listeningStatisticsDB`)
/// from `<legacy_dir>/IndexedDB/file__0.indexeddb.leveldb` (+ sibling `.blob` dir).
pub fn extract_indexed_db(
    legacy_dir: &Path,
) -> Result<(LegacyMusicSheetDb, Vec<Value>, LegacyListeningStatisticsDb), String> {
    let idb_root = legacy_dir.join("IndexedDB");
    let (leveldb_dir, blob_dir) = select_idb_origin_dirs(&idb_root);
    let Some(leveldb_dir) = leveldb_dir else {
        return Ok(Default::default());
    };

    let raw_map = read_leveldb_dir(&leveldb_dir)?;

    // Pass 1: Discover database IDs -> database names, object store names, and external blob map.
    let mut db_names: HashMap<u64, String> = HashMap::new();
    let mut store_names: HashMap<(u64, u64), String> = HashMap::new();
    let mut blob_entries: HashMap<(u64, u64, Vec<u8>), Vec<u64>> = HashMap::new();

    for (k, v) in &raw_map {
        let Some((prefix, rest)) = decode_key_prefix(k) else {
            continue;
        };
        if prefix.db_id == 0 && prefix.store_id == 0 && prefix.index_id == 0 {
            // Global metadata: 201 = DatabaseNameKey
            if rest.first() == Some(&201) {
                let mut pos = 1usize;
                let _origin = decode_string_with_length_utf16be(rest, &mut pos);
                if let Some(db_name) = decode_string_with_length_utf16be(rest, &mut pos) {
                    let mut vpos = 0usize;
                    if let Some(db_id) = read_varint(v, &mut vpos) {
                        db_names.insert(db_id, db_name);
                    }
                }
            }
        } else if prefix.db_id > 0 && prefix.store_id == 0 && prefix.index_id == 0 {
            // Database metadata: 50 = ObjectStoreMetaDataKey
            if rest.first() == Some(&50) {
                let mut pos = 1usize;
                if let Some(store_id) = read_varint(rest, &mut pos) {
                    if rest.get(pos) == Some(&0) {
                        // MetaType 0 = NAME (UTF-16BE)
                        let name = decode_utf16be(v);
                        store_names.insert((prefix.db_id, store_id), name);
                    }
                }
            }
        } else if prefix.db_id > 0 && prefix.store_id > 0 && prefix.index_id == 3 {
            // BlobEntryKey: maps (db_id, store_id, primary_key_bytes) -> list of blob numbers
            let numbers = parse_blob_entry_numbers(v);
            if !numbers.is_empty() {
                blob_entries.insert((prefix.db_id, prefix.store_id, rest.to_vec()), numbers);
            }
        }
    }

    // Pass 2: Extract ObjectStoreDataKey (index_id == 1) for target Dexie databases.
    let mut music_sheet_db = LegacyMusicSheetDb::default();
    let mut user_preference_db = Vec::new();
    let mut stats_db = LegacyListeningStatisticsDb::default();

    for (k, v) in &raw_map {
        let Some((prefix, rest)) = decode_key_prefix(k) else {
            continue;
        };
        if prefix.db_id == 0 || prefix.store_id == 0 || prefix.index_id != 1 {
            continue;
        }
        let Some(db_name) = db_names.get(&prefix.db_id) else {
            continue;
        };
        let Some(store_name) = store_names.get(&(prefix.db_id, prefix.store_id)) else {
            continue;
        };

        let is_target = matches!(
            (db_name.as_str(), store_name.as_str()),
            ("musicSheetDB", "sheets" | "musicStore" | "sheetMusic" | "localMusicStore")
                | ("userPerferenceDB", "perference")
                | ("listeningStatisticsDB", "meta" | "entries")
        );
        if !is_target {
            continue;
        }

        // Value format: varint(version) + SSV payload
        let mut vpos = 0usize;
        if read_varint(v, &mut vpos).is_none() {
            continue;
        }
        let payload = &v[vpos..];
        let decoded = match decode_idb_value(payload) {
            Ok(DecodedIdbValue::Json(val)) => Some(val),
            Ok(DecodedIdbValue::ExternalBlob { blob_index }) => {
                resolve_external_blob(
                    blob_dir.as_deref(),
                    prefix.db_id,
                    blob_entries
                        .get(&(prefix.db_id, prefix.store_id, rest.to_vec()))
                        .and_then(|nums| nums.get(blob_index).copied()),
                )
            }
            Err(_) => {
                // Fallback: some Chromium versions store empty inline payload when wrapped
                if payload.is_empty() {
                    resolve_external_blob(
                        blob_dir.as_deref(),
                        prefix.db_id,
                        blob_entries
                            .get(&(prefix.db_id, prefix.store_id, rest.to_vec()))
                            .and_then(|nums| nums.first().copied()),
                    )
                } else {
                    None
                }
            }
        };

        let Some(val) = decoded else {
            continue;
        };

        match (db_name.as_str(), store_name.as_str()) {
            ("musicSheetDB", "sheets") => music_sheet_db.sheets.push(val),
            ("musicSheetDB", "musicStore") => music_sheet_db.music_store.push(val),
            ("musicSheetDB", "sheetMusic") => music_sheet_db.sheet_music.push(val),
            ("musicSheetDB", "localMusicStore") => music_sheet_db.local_music_store.push(val),
            ("userPerferenceDB", "perference") => user_preference_db.push(val),
            ("listeningStatisticsDB", "meta") => stats_db.meta.push(val),
            ("listeningStatisticsDB", "entries") => stats_db.entries.push(val),
            _ => {}
        }
    }

    Ok((music_sheet_db, user_preference_db, stats_db))
}

fn select_idb_origin_dirs(idb_root: &Path) -> (Option<PathBuf>, Option<PathBuf>) {
    let prod_ldb = idb_root.join("file__0.indexeddb.leveldb");
    if prod_ldb.is_dir() {
        let prod_blob = idb_root.join("file__0.indexeddb.blob");
        return (
            Some(prod_ldb),
            prod_blob.is_dir().then_some(prod_blob),
        );
    }
    if let Ok(entries) = fs::read_dir(idb_root) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                    if let Some(stem) = name.strip_suffix(".indexeddb.leveldb") {
                        let blob = idb_root.join(format!("{stem}.indexeddb.blob"));
                        return (Some(p), blob.is_dir().then_some(blob));
                    }
                }
            }
        }
    }
    (None, None)
}

fn resolve_external_blob(
    blob_dir: Option<&Path>,
    db_id: u64,
    blob_number: Option<u64>,
) -> Option<Value> {
    let blob_dir = blob_dir?;
    let num = blob_number?;
    let sub = format!("{:02x}", (num >> 8) & 0xff);
    let file_name = format!("{num:x}");
    let path = blob_dir.join(db_id.to_string()).join(sub).join(file_name);
    let bytes = fs::read(&path).ok()?;
    decode_idb_ssv(&bytes).ok()
}

/// Parse Chromium `BlobEntryKey` value (`IndexedDBExternalObject` list) and return blob numbers.
fn parse_blob_entry_numbers(raw: &[u8]) -> Vec<u64> {
    let mut numbers = Vec::new();
    let mut pos = 0usize;
    while pos < raw.len() {
        let obj_type = raw[pos];
        pos += 1;
        match obj_type {
            0 => {
                // Blob: varint(blob_number), string_with_len(mime_type), varint(size)
                let Some(num) = read_varint(raw, &mut pos) else {
                    break;
                };
                if decode_string_with_length_utf16be(raw, &mut pos).is_none() {
                    break;
                }
                if read_varint(raw, &mut pos).is_none() {
                    break;
                }
                numbers.push(num);
            }
            1 => {
                // File: varint(blob_number), string(mime), varint(size), string(file_name), varint(last_modified)
                let Some(num) = read_varint(raw, &mut pos) else {
                    break;
                };
                if decode_string_with_length_utf16be(raw, &mut pos).is_none() {
                    break;
                }
                if read_varint(raw, &mut pos).is_none() {
                    break;
                }
                if decode_string_with_length_utf16be(raw, &mut pos).is_none() {
                    break;
                }
                let _ = read_varint(raw, &mut pos);
                numbers.push(num);
            }
            _ => break,
        }
    }
    numbers
}

struct KeyPrefix {
    db_id: u64,
    store_id: u64,
    index_id: u64,
}

fn decode_key_prefix(key: &[u8]) -> Option<(KeyPrefix, &[u8])> {
    let first = *key.first()?;
    let db_bytes = (((first >> 5) & 0x07) + 1) as usize;
    let store_bytes = (((first >> 2) & 0x07) + 1) as usize;
    let index_bytes = ((first & 0x03) + 1) as usize;
    if db_bytes > 8 || store_bytes > 8 || index_bytes > 8 {
        return None;
    }
    let total = 1 + db_bytes + store_bytes + index_bytes;
    if total > key.len() {
        return None;
    }
    let mut pos = 1usize;
    let db_id = read_le_uint(&key[pos..pos + db_bytes]);
    pos += db_bytes;
    let store_id = read_le_uint(&key[pos..pos + store_bytes]);
    pos += store_bytes;
    let index_id = read_le_uint(&key[pos..pos + index_bytes]);
    pos += index_bytes;
    Some((
        KeyPrefix {
            db_id,
            store_id,
            index_id,
        },
        &key[pos..],
    ))
}

fn read_le_uint(slice: &[u8]) -> u64 {
    let mut out = 0u64;
    for (i, &b) in slice.iter().enumerate() {
        out |= (b as u64) << (8 * i);
    }
    out
}

fn decode_string_with_length_utf16be(data: &[u8], pos: &mut usize) -> Option<String> {
    let char_count = usize::try_from(read_varint(data, pos)?).ok()?;
    let byte_len = char_count.checked_mul(2)?;
    let end = pos.checked_add(byte_len)?;
    if end > data.len() {
        return None;
    }
    let s = decode_utf16be(&data[*pos..end]);
    *pos = end;
    Some(s)
}

fn decode_utf16be(bytes: &[u8]) -> String {
    let mut units = Vec::with_capacity(bytes.len() / 2);
    for chunk in bytes.chunks_exact(2) {
        units.push(u16::from_be_bytes([chunk[0], chunk[1]]));
    }
    String::from_utf16_lossy(&units)
}
