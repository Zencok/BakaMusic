//! Pure-Rust read-only LevelDB reader (`.ldb`/`.sst` + `.log` WAL + `MANIFEST`).
//!
//! Designed specifically for non-destructive migration from Chromium/Electron
//! LevelDB directories (`Local Storage/leveldb` and `IndexedDB/*.indexeddb.leveldb`),
//! including databases using custom comparators (`idb_cmp1`) and even when the
//! legacy app holds the `LOCK` file.

use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::Path,
};

const TABLE_MAGIC: u64 = 0xdb47_7524_8b80_fb57;
const FOOTER_SIZE: usize = 48;
const WAL_BLOCK_SIZE: usize = 32_768;
const WAL_HEADER_SIZE: usize = 7;

#[derive(Debug, Clone)]
struct EntryVersion {
    seq: u64,
    is_put: bool,
    value: Vec<u8>,
}

/// Read all live `(user_key, value)` pairs from a LevelDB directory without modifying or locking it.
pub fn read_leveldb_dir(dir: &Path) -> Result<BTreeMap<Vec<u8>, Vec<u8>>, String> {
    if !dir.is_dir() {
        return Ok(BTreeMap::new());
    }

    let manifest_info = parse_manifest(dir).ok();
    let mut versions: BTreeMap<Vec<u8>, EntryVersion> = BTreeMap::new();

    let entries = fs::read_dir(dir)
        .map_err(|e| format!("failed to read leveldb dir {}: {e}", dir.display()))?;
    let mut table_files = Vec::new();
    let mut log_files = Vec::new();

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if let Some(stem) = name.strip_suffix(".ldb").or_else(|| name.strip_suffix(".sst")) {
            let num = stem.parse::<u64>().ok();
            if let Some(ref info) = manifest_info {
                if let Some(n) = num {
                    if !info.live_tables.is_empty() && !info.live_tables.contains(&n) {
                        continue;
                    }
                }
            }
            table_files.push(path);
        } else if let Some(stem) = name.strip_suffix(".log") {
            let num = stem.parse::<u64>().ok();
            if let Some(ref info) = manifest_info {
                if let (Some(n), Some(min_log)) = (num, info.log_number) {
                    if n < min_log {
                        continue;
                    }
                }
            }
            log_files.push(path);
        }
    }

    table_files.sort();
    log_files.sort();

    for path in &table_files {
        if let Ok(bytes) = fs::read(path) {
            let _ = scan_sstable(&bytes, &mut versions);
        }
    }

    for path in &log_files {
        if let Ok(bytes) = fs::read(path) {
            let _ = scan_wal_log(&bytes, &mut versions);
        }
    }

    let mut out = BTreeMap::new();
    for (k, v) in versions {
        if v.is_put {
            out.insert(k, v.value);
        }
    }
    Ok(out)
}

fn record_version(
    versions: &mut BTreeMap<Vec<u8>, EntryVersion>,
    user_key: Vec<u8>,
    seq: u64,
    is_put: bool,
    value: Vec<u8>,
) {
    match versions.get_mut(&user_key) {
        Some(existing) if existing.seq > seq => {}
        Some(existing) => {
            existing.seq = seq;
            existing.is_put = is_put;
            existing.value = value;
        }
        None => {
            versions.insert(
                user_key,
                EntryVersion {
                    seq,
                    is_put,
                    value,
                },
            );
        }
    }
}

struct ManifestInfo {
    live_tables: HashSet<u64>,
    log_number: Option<u64>,
}

fn parse_manifest(dir: &Path) -> Result<ManifestInfo, String> {
    let current = fs::read_to_string(dir.join("CURRENT"))
        .map_err(|e| format!("failed to read CURRENT: {e}"))?;
    let manifest_name = current.trim();
    if manifest_name.is_empty() {
        return Err("empty CURRENT".into());
    }
    let bytes = fs::read(dir.join(manifest_name))
        .map_err(|e| format!("failed to read {manifest_name}: {e}"))?;
    let records = read_wal_records(&bytes);

    let mut live_tables = HashSet::new();
    let mut log_number = None;

    for rec in records {
        let mut pos = 0usize;
        while pos < rec.len() {
            let Some(tag) = read_varint(&rec, &mut pos) else {
                break;
            };
            match tag {
                1 => {
                    // Comparator name (length-prefixed slice)
                    if skip_len_prefixed(&rec, &mut pos).is_none() {
                        break;
                    }
                }
                2 | 4 | 5 | 9 => {
                    // LogNumber(2), NextFileNumber(4), LastSequence(5), PrevLogNumber(9)
                    let Some(val) = read_varint(&rec, &mut pos) else {
                        break;
                    };
                    if tag == 2 {
                        log_number = Some(val);
                    }
                }
                3 => {
                    // CompactPointer: level (varint) + key (slice)
                    if read_varint(&rec, &mut pos).is_none()
                        || skip_len_prefixed(&rec, &mut pos).is_none()
                    {
                        break;
                    }
                }
                6 => {
                    // DeletedFile: level (varint) + file_number (varint)
                    if read_varint(&rec, &mut pos).is_none() {
                        break;
                    }
                    let Some(file_num) = read_varint(&rec, &mut pos) else {
                        break;
                    };
                    live_tables.remove(&file_num);
                }
                7 => {
                    // NewFile: level + file_number + file_size + smallest_key + largest_key
                    if read_varint(&rec, &mut pos).is_none() {
                        break;
                    }
                    let Some(file_num) = read_varint(&rec, &mut pos) else {
                        break;
                    };
                    if read_varint(&rec, &mut pos).is_none()
                        || skip_len_prefixed(&rec, &mut pos).is_none()
                        || skip_len_prefixed(&rec, &mut pos).is_none()
                    {
                        break;
                    }
                    live_tables.insert(file_num);
                }
                _ => break,
            }
        }
    }

    Ok(ManifestInfo {
        live_tables,
        log_number,
    })
}

fn scan_sstable(
    bytes: &[u8],
    versions: &mut BTreeMap<Vec<u8>, EntryVersion>,
) -> Result<(), String> {
    if bytes.len() < FOOTER_SIZE {
        return Err("sstable too small".into());
    }
    let footer = &bytes[bytes.len() - FOOTER_SIZE..];
    let magic = u64::from_le_bytes(footer[40..48].try_into().unwrap());
    if magic != TABLE_MAGIC {
        return Err("invalid sstable magic".into());
    }

    let mut fpos = 0usize;
    let _meta_handle = read_block_handle(footer, &mut fpos).ok_or("bad metaindex handle")?;
    let (index_off, index_size) =
        read_block_handle(footer, &mut fpos).ok_or("bad index handle")?;

    let index_block = read_block(bytes, index_off, index_size)?;
    let index_entries = parse_block_entries(&index_block);

    for (_k, handle_bytes) in index_entries {
        let mut hpos = 0usize;
        let Some((blk_off, blk_size)) = read_block_handle(&handle_bytes, &mut hpos) else {
            continue;
        };
        let Ok(data_block) = read_block(bytes, blk_off, blk_size) else {
            continue;
        };
        for (internal_key, value) in parse_block_entries(&data_block) {
            if internal_key.len() < 8 {
                continue;
            }
            let split = internal_key.len() - 8;
            let tag = u64::from_le_bytes(internal_key[split..].try_into().unwrap());
            let kind = (tag & 0xff) as u8;
            let seq = tag >> 8;
            let user_key = internal_key[..split].to_vec();
            match kind {
                1 => record_version(versions, user_key, seq, true, value),
                0 => record_version(versions, user_key, seq, false, Vec::new()),
                _ => {}
            }
        }
    }

    Ok(())
}

fn read_block(file: &[u8], offset: u64, size: u64) -> Result<Vec<u8>, String> {
    let start = usize::try_from(offset).map_err(|_| "offset overflow")?;
    let len = usize::try_from(size).map_err(|_| "size overflow")?;
    let end = start.checked_add(len).ok_or("block range overflow")?;
    if end + 5 > file.len() {
        return Err("block out of bounds".into());
    }
    let raw = &file[start..end];
    let compression = file[end];
    match compression {
        0 => Ok(raw.to_vec()),
        1 => snappy_decompress(raw),
        2 => zstd::bulk::decompress(raw, 64 * 1024 * 1024)
            .map_err(|e| format!("zstd decompress failed: {e}")),
        other => Err(format!("unsupported leveldb block compression type {other}")),
    }
}

fn parse_block_entries(block: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
    if block.len() < 4 {
        return Vec::new();
    }
    let num_restarts = u32::from_le_bytes(block[block.len() - 4..].try_into().unwrap()) as usize;
    let restarts_bytes = num_restarts.saturating_mul(4).saturating_add(4);
    if restarts_bytes > block.len() {
        return Vec::new();
    }
    let limit = block.len() - restarts_bytes;
    let mut pos = 0usize;
    let mut prev_key: Vec<u8> = Vec::new();
    let mut out = Vec::new();

    while pos < limit {
        let Some(shared) = read_varint(block, &mut pos).and_then(|v| usize::try_from(v).ok())
        else {
            break;
        };
        let Some(non_shared) = read_varint(block, &mut pos).and_then(|v| usize::try_from(v).ok())
        else {
            break;
        };
        let Some(val_len) = read_varint(block, &mut pos).and_then(|v| usize::try_from(v).ok())
        else {
            break;
        };
        if shared > prev_key.len() || pos + non_shared + val_len > limit {
            break;
        }
        let mut key = Vec::with_capacity(shared + non_shared);
        key.extend_from_slice(&prev_key[..shared]);
        key.extend_from_slice(&block[pos..pos + non_shared]);
        pos += non_shared;
        let val = block[pos..pos + val_len].to_vec();
        pos += val_len;
        prev_key = key.clone();
        out.push((key, val));
    }
    out
}

fn scan_wal_log(
    bytes: &[u8],
    versions: &mut BTreeMap<Vec<u8>, EntryVersion>,
) -> Result<(), String> {
    for batch in read_wal_records(bytes) {
        if batch.len() < 12 {
            continue;
        }
        let mut seq = u64::from_le_bytes(batch[0..8].try_into().unwrap());
        let count = u32::from_le_bytes(batch[8..12].try_into().unwrap());
        let mut pos = 12usize;

        for _ in 0..count {
            if pos >= batch.len() {
                break;
            }
            let kind = batch[pos];
            pos += 1;
            match kind {
                1 => {
                    let Some(k) = read_len_prefixed(&batch, &mut pos) else {
                        break;
                    };
                    let Some(v) = read_len_prefixed(&batch, &mut pos) else {
                        break;
                    };
                    record_version(versions, k.to_vec(), seq, true, v.to_vec());
                    seq = seq.saturating_add(1);
                }
                0 => {
                    let Some(k) = read_len_prefixed(&batch, &mut pos) else {
                        break;
                    };
                    record_version(versions, k.to_vec(), seq, false, Vec::new());
                    seq = seq.saturating_add(1);
                }
                _ => break,
            }
        }
    }
    Ok(())
}

fn read_wal_records(bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut records = Vec::new();
    let mut current: Option<Vec<u8>> = None;
    let mut block_start = 0usize;

    while block_start < bytes.len() {
        let block_end = (block_start + WAL_BLOCK_SIZE).min(bytes.len());
        let mut pos = block_start;
        while pos + WAL_HEADER_SIZE <= block_end {
            let len = u16::from_le_bytes([bytes[pos + 4], bytes[pos + 5]]) as usize;
            let rec_type = bytes[pos + 6];
            pos += WAL_HEADER_SIZE;
            if pos + len > block_end {
                break;
            }
            let payload = &bytes[pos..pos + len];
            pos += len;
            match rec_type {
                0 => break, // zero-filled trailer
                1 => {
                    // Full
                    current = None;
                    records.push(payload.to_vec());
                }
                2 => {
                    // First
                    current = Some(payload.to_vec());
                }
                3 => {
                    // Middle
                    if let Some(ref mut buf) = current {
                        buf.extend_from_slice(payload);
                    }
                }
                4 => {
                    // Last
                    if let Some(mut buf) = current.take() {
                        buf.extend_from_slice(payload);
                        records.push(buf);
                    }
                }
                _ => {
                    current = None;
                    break;
                }
            }
        }
        block_start += WAL_BLOCK_SIZE;
    }

    records
}

fn read_block_handle(data: &[u8], pos: &mut usize) -> Option<(u64, u64)> {
    let offset = read_varint(data, pos)?;
    let size = read_varint(data, pos)?;
    Some((offset, size))
}

fn read_len_prefixed<'a>(data: &'a [u8], pos: &mut usize) -> Option<&'a [u8]> {
    let len = usize::try_from(read_varint(data, pos)?).ok()?;
    let end = pos.checked_add(len)?;
    if end > data.len() {
        return None;
    }
    let slice = &data[*pos..end];
    *pos = end;
    Some(slice)
}

fn skip_len_prefixed(data: &[u8], pos: &mut usize) -> Option<()> {
    read_len_prefixed(data, pos).map(|_| ())
}

pub fn read_varint(data: &[u8], pos: &mut usize) -> Option<u64> {
    let mut result = 0u64;
    let mut shift = 0u32;
    while *pos < data.len() && shift <= 63 {
        let b = data[*pos];
        *pos += 1;
        result |= ((b & 0x7f) as u64) << shift;
        if (b & 0x80) == 0 {
            return Some(result);
        }
        shift += 7;
    }
    None
}

/// Pure-Rust Snappy raw block decompressor (Google Snappy specification).
pub fn snappy_decompress(input: &[u8]) -> Result<Vec<u8>, String> {
    let mut pos = 0usize;
    let expected_len = read_varint(input, &mut pos)
        .and_then(|v| usize::try_from(v).ok())
        .ok_or("snappy: invalid uncompressed length")?;
    if expected_len > 128 * 1024 * 1024 {
        return Err("snappy: uncompressed length exceeds safety cap".into());
    }
    let mut out = Vec::with_capacity(expected_len);

    while pos < input.len() {
        let tag = input[pos];
        pos += 1;
        match tag & 0x03 {
            0 => {
                // Literal
                let extra = (tag >> 2) as usize;
                let len = if extra < 60 {
                    extra + 1
                } else {
                    let count_bytes = extra - 59; // 1..=4
                    if pos + count_bytes > input.len() {
                        return Err("snappy: truncated literal length".into());
                    }
                    let mut n = 0usize;
                    for i in 0..count_bytes {
                        n |= (input[pos + i] as usize) << (8 * i);
                    }
                    pos += count_bytes;
                    n + 1
                };
                if pos + len > input.len() {
                    return Err("snappy: truncated literal payload".into());
                }
                out.extend_from_slice(&input[pos..pos + len]);
                pos += len;
            }
            1 => {
                // Copy with 1-byte offset
                if pos >= input.len() {
                    return Err("snappy: truncated copy-1".into());
                }
                let len = (((tag >> 2) & 0x07) as usize) + 4;
                let offset = (((tag & 0xe0) as usize) << 3) | (input[pos] as usize);
                pos += 1;
                snappy_copy(&mut out, offset, len)?;
            }
            2 => {
                // Copy with 2-byte offset
                if pos + 2 > input.len() {
                    return Err("snappy: truncated copy-2".into());
                }
                let len = ((tag >> 2) as usize) + 1;
                let offset = u16::from_le_bytes([input[pos], input[pos + 1]]) as usize;
                pos += 2;
                snappy_copy(&mut out, offset, len)?;
            }
            3 => {
                // Copy with 4-byte offset
                if pos + 4 > input.len() {
                    return Err("snappy: truncated copy-4".into());
                }
                let len = ((tag >> 2) as usize) + 1;
                let offset =
                    u32::from_le_bytes([input[pos], input[pos + 1], input[pos + 2], input[pos + 3]])
                        as usize;
                pos += 4;
                snappy_copy(&mut out, offset, len)?;
            }
            _ => unreachable!(),
        }
    }

    if out.len() != expected_len {
        return Err(format!(
            "snappy: length mismatch (expected {expected_len}, got {})",
            out.len()
        ));
    }
    Ok(out)
}

fn snappy_copy(out: &mut Vec<u8>, offset: usize, len: usize) -> Result<(), String> {
    if offset == 0 || offset > out.len() {
        return Err(format!("snappy: invalid back-reference offset {offset}"));
    }
    let start = out.len() - offset;
    for i in 0..len {
        let b = out[start + i];
        out.push(b);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decompresses_snappy_literal_and_copy() {
        // "abcabcabc" => length 9, literal 3 "abc", copy-1 offset 3 len 6
        let compressed = [9u8, (2 << 2) | 0, b'a', b'b', b'c', ((6 - 4) << 2) | 1, 3];
        let out = snappy_decompress(&compressed).unwrap();
        assert_eq!(out, b"abcabcabc");
    }
}
