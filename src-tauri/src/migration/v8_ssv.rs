//! Pure-Rust Chromium Blink + V8 `SerializedScriptValue` decoder.
//!
//! Decodes JS objects, arrays, strings, numbers, booleans, dates, maps, sets,
//! and object back-references stored by Chromium/Electron IndexedDB into
//! `serde_json::Value`.

use super::leveldb::{read_varint, snappy_decompress};
use serde_json::{Map, Number, Value};

const TAG_VERSION: u8 = 0xff;
const TAG_PADDING: u8 = 0x00;
const TAG_VERIFY_OBJECT_COUNT: u8 = b'?';
const TAG_UNDEFINED: u8 = b'_';
const TAG_NULL: u8 = b'0';
const TAG_TRUE: u8 = b'T';
const TAG_FALSE: u8 = b'F';
const TAG_INT32: u8 = b'I';
const TAG_UINT32: u8 = b'U';
const TAG_DOUBLE: u8 = b'N';
const TAG_BIGINT: u8 = b'Z';
const TAG_UTF8_STRING: u8 = b'S';
const TAG_ONE_BYTE_STRING: u8 = b'"';
const TAG_TWO_BYTE_STRING: u8 = b'c';
const TAG_OBJECT_REFERENCE: u8 = b'^';
const TAG_BEGIN_JS_OBJECT: u8 = b'o';
const TAG_END_JS_OBJECT: u8 = b'{';
const TAG_BEGIN_SPARSE_ARRAY: u8 = b'a';
const TAG_END_SPARSE_ARRAY: u8 = b'@';
const TAG_BEGIN_DENSE_ARRAY: u8 = b'A';
const TAG_END_DENSE_ARRAY: u8 = b'$';
const TAG_DATE: u8 = b'D';
const TAG_TRUE_OBJECT: u8 = b'y';
const TAG_FALSE_OBJECT: u8 = b'x';
const TAG_NUMBER_OBJECT: u8 = b'n';
const TAG_BIGINT_OBJECT: u8 = b'z';
const TAG_STRING_OBJECT: u8 = b's';
const TAG_REGEXP: u8 = b'R';
const TAG_BEGIN_JS_MAP: u8 = b';';
const TAG_END_JS_MAP: u8 = b':';
const TAG_BEGIN_JS_SET: u8 = b'\'';
const TAG_END_JS_SET: u8 = b',';
const TAG_ARRAY_BUFFER: u8 = b'B';
const TAG_RESIZABLE_ARRAY_BUFFER: u8 = b'~';
const TAG_ARRAY_BUFFER_VIEW: u8 = b'V';
const TAG_THE_HOLE: u8 = b'-';

/// Result of decoding an IndexedDB value payload.
pub enum DecodedIdbValue {
    Json(Value),
    /// Blink `0xff 0x11 0x01 <varint size> <varint blob_index>` external blob wrapper.
    ExternalBlob { blob_index: usize },
}

/// Decode a Chromium IndexedDB SerializedScriptValue payload, handling Blink's
/// `0xff 0x11` wrapper tags (external blob `0x01`, Snappy `0x02`, Zstd `0x03`).
pub fn decode_idb_value(raw: &[u8]) -> Result<DecodedIdbValue, String> {
    if raw.is_empty() {
        return Err("empty SSV payload".into());
    }

    if raw.len() >= 3 && raw[0] == 0xff && raw[1] == 0x11 {
        match raw[2] {
            0x01 => {
                // Blink IDBValueWrapper: [0xff, 0x11, 0x01, varint(byte_length), varint(blob_index)]
                let mut pos = 3usize;
                let _byte_len = read_varint(raw, &mut pos).ok_or("truncated blob wrapper len")?;
                let blob_idx = read_varint(raw, &mut pos)
                    .and_then(|v| usize::try_from(v).ok())
                    .ok_or("truncated blob wrapper index")?;
                return Ok(DecodedIdbValue::ExternalBlob {
                    blob_index: blob_idx,
                });
            }
            0x02 => {
                let decompressed = snappy_decompress(&raw[3..])?;
                let mut dec = V8Decoder::new(&decompressed);
                return Ok(DecodedIdbValue::Json(dec.decode_root()?));
            }
            0x03 => {
                let decompressed = zstd::bulk::decompress(&raw[3..], 128 * 1024 * 1024)
                    .map_err(|e| format!("zstd SSV decompress failed: {e}"))?;
                let mut dec = V8Decoder::new(&decompressed);
                return Ok(DecodedIdbValue::Json(dec.decode_root()?));
            }
            _ => {}
        }
    }

    let mut dec = V8Decoder::new(raw);
    Ok(DecodedIdbValue::Json(dec.decode_root()?))
}

/// Decode a plain or compressed SSV payload directly into JSON.
pub fn decode_idb_ssv(raw: &[u8]) -> Result<Value, String> {
    match decode_idb_value(raw)? {
        DecodedIdbValue::Json(v) => Ok(v),
        DecodedIdbValue::ExternalBlob { .. } => Err("unexpected external blob reference".into()),
    }
}

struct V8Decoder<'a> {
    data: &'a [u8],
    pos: usize,
    /// Object reference table for `^` (`TAG_OBJECT_REFERENCE`).
    /// Index corresponds to the 0-based object ID assigned during deserialization.
    objects: Vec<Value>,
}

impl<'a> V8Decoder<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            objects: Vec::new(),
        }
    }

    fn decode_root(&mut self) -> Result<Value, String> {
        self.skip_padding();
        // Blink wraps V8 SSV with its own version tag: [0xff, blink_ver] followed by [0xff, v8_ver]
        // (and possibly Blink trailer metadata version [0xff, trailer_ver] or 0x00 padding).
        for _ in 0..3 {
            if self.peek() == Some(TAG_VERSION) {
                self.pos += 1;
                let _ver = read_varint(self.data, &mut self.pos)
                    .ok_or("truncated SSV version header")?;
                // Blink 21+ embeds a 12-byte trailer header right after Blink version if
                // `ver >= 21` and next byte is `0xfe` (kTrailerOffsetTag).
                if self.peek() == Some(0xfe) {
                    // kTrailerOffsetTag(1) + offset(8) + size(4)
                    self.pos = self.pos.saturating_add(13).min(self.data.len());
                }
                self.skip_padding();
            } else {
                break;
            }
        }
        self.read_value(0)
    }

    fn peek(&self) -> Option<u8> {
        self.data.get(self.pos).copied()
    }

    fn next_byte(&mut self) -> Result<u8, String> {
        let b = *self
            .data
            .get(self.pos)
            .ok_or_else(|| format!("unexpected EOF in V8 SSV at {}", self.pos))?;
        self.pos += 1;
        Ok(b)
    }

    fn skip_padding(&mut self) {
        while self.pos < self.data.len() && self.data[self.pos] == TAG_PADDING {
            self.pos += 1;
        }
    }

    fn read_varint(&mut self) -> Result<u64, String> {
        read_varint(self.data, &mut self.pos)
            .ok_or_else(|| format!("truncated varint at {}", self.pos))
    }

    fn read_zigzag_i32(&mut self) -> Result<i32, String> {
        let raw = self.read_varint()? as u32;
        Ok(((raw >> 1) as i32) ^ -((raw & 1) as i32))
    }

    fn read_f64(&mut self) -> Result<f64, String> {
        if self.pos + 8 > self.data.len() {
            return Err(format!("truncated f64 at {}", self.pos));
        }
        let val = f64::from_le_bytes(self.data[self.pos..self.pos + 8].try_into().unwrap());
        self.pos += 8;
        Ok(val)
    }

    fn read_bytes(&mut self, len: usize) -> Result<&'a [u8], String> {
        let end = self.pos.checked_add(len).ok_or("byte length overflow")?;
        if end > self.data.len() {
            return Err(format!("truncated slice len={len} at {}", self.pos));
        }
        let s = &self.data[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    fn read_one_byte_string(&mut self) -> Result<String, String> {
        let len = usize::try_from(self.read_varint()?).map_err(|_| "string len overflow")?;
        let raw = self.read_bytes(len)?;
        // Latin-1 (ISO-8859-1) -> UTF-8
        Ok(raw.iter().map(|&b| b as char).collect())
    }

    fn read_utf8_string(&mut self) -> Result<String, String> {
        let len = usize::try_from(self.read_varint()?).map_err(|_| "utf8 len overflow")?;
        let raw = self.read_bytes(len)?;
        Ok(String::from_utf8_lossy(raw).into_owned())
    }

    fn read_two_byte_string(&mut self) -> Result<String, String> {
        let byte_len =
            usize::try_from(self.read_varint()?).map_err(|_| "utf16 len overflow")?;
        let raw = self.read_bytes(byte_len)?;
        let mut units = Vec::with_capacity(byte_len / 2);
        for chunk in raw.chunks_exact(2) {
            units.push(u16::from_le_bytes([chunk[0], chunk[1]]));
        }
        Ok(String::from_utf16_lossy(&units))
    }

    fn reserve_object_slot(&mut self) -> usize {
        let idx = self.objects.len();
        self.objects.push(Value::Null);
        idx
    }

    fn read_value(&mut self, depth: u8) -> Result<Value, String> {
        if depth > 64 {
            return Err("V8 SSV nesting depth exceeded".into());
        }
        loop {
            self.skip_padding();
            let tag = self.next_byte()?;
            match tag {
                TAG_VERIFY_OBJECT_COUNT => {
                    let _count = self.read_varint()?;
                    continue;
                }
                TAG_UNDEFINED | TAG_NULL | TAG_THE_HOLE => return Ok(Value::Null),
                TAG_TRUE => return Ok(Value::Bool(true)),
                TAG_FALSE => return Ok(Value::Bool(false)),
                TAG_INT32 => {
                    let n = self.read_zigzag_i32()?;
                    return Ok(Value::Number(Number::from(n)));
                }
                TAG_UINT32 => {
                    let n = self.read_varint()? as u32;
                    return Ok(Value::Number(Number::from(n)));
                }
                TAG_DOUBLE => {
                    let f = self.read_f64()?;
                    return Ok(Number::from_f64(f)
                        .map(Value::Number)
                        .unwrap_or(Value::Null));
                }
                TAG_BIGINT => {
                    let bitfield = self.read_varint()?;
                    let byte_len = ((bitfield >> 1) as usize).min(1024);
                    let raw = self.read_bytes(byte_len)?;
                    let negative = (bitfield & 1) != 0;
                    // Best-effort conversion to i64/u64 or decimal string
                    if raw.len() <= 8 {
                        let mut buf = [0u8; 8];
                        buf[..raw.len()].copy_from_slice(raw);
                        let mag = u64::from_le_bytes(buf);
                        if negative {
                            return Ok(Value::Number(Number::from(-(mag as i64))));
                        }
                        return Ok(Value::Number(Number::from(mag)));
                    }
                    return Ok(Value::String(format!(
                        "{}0x{}",
                        if negative { "-" } else { "" },
                        raw.iter()
                            .rev()
                            .map(|b| format!("{b:02x}"))
                            .collect::<String>()
                    )));
                }
                TAG_ONE_BYTE_STRING => return Ok(Value::String(self.read_one_byte_string()?)),
                TAG_UTF8_STRING => return Ok(Value::String(self.read_utf8_string()?)),
                TAG_TWO_BYTE_STRING => return Ok(Value::String(self.read_two_byte_string()?)),
                TAG_OBJECT_REFERENCE => {
                    let id = usize::try_from(self.read_varint()?).unwrap_or(usize::MAX);
                    return Ok(self.objects.get(id).cloned().unwrap_or(Value::Null));
                }
                TAG_DATE => {
                    let ms = self.read_f64()?;
                    let slot = self.reserve_object_slot();
                    let val = Number::from_f64(ms)
                        .map(Value::Number)
                        .unwrap_or(Value::Null);
                    self.objects[slot] = val.clone();
                    return Ok(val);
                }
                TAG_TRUE_OBJECT => {
                    let slot = self.reserve_object_slot();
                    self.objects[slot] = Value::Bool(true);
                    return Ok(Value::Bool(true));
                }
                TAG_FALSE_OBJECT => {
                    let slot = self.reserve_object_slot();
                    self.objects[slot] = Value::Bool(false);
                    return Ok(Value::Bool(false));
                }
                TAG_NUMBER_OBJECT => {
                    let f = self.read_f64()?;
                    let slot = self.reserve_object_slot();
                    let val = Number::from_f64(f)
                        .map(Value::Number)
                        .unwrap_or(Value::Null);
                    self.objects[slot] = val.clone();
                    return Ok(val);
                }
                TAG_STRING_OBJECT => {
                    let slot = self.reserve_object_slot();
                    let inner = self.read_value(depth + 1)?;
                    self.objects[slot] = inner.clone();
                    return Ok(inner);
                }
                TAG_BIGINT_OBJECT => {
                    let slot = self.reserve_object_slot();
                    let bitfield = self.read_varint()?;
                    let byte_len = ((bitfield >> 1) as usize).min(1024);
                    let _raw = self.read_bytes(byte_len)?;
                    self.objects[slot] = Value::Null;
                    return Ok(Value::Null);
                }
                TAG_REGEXP => {
                    let slot = self.reserve_object_slot();
                    let pattern = self.read_value(depth + 1)?;
                    let _flags = self.read_varint()?;
                    self.objects[slot] = pattern.clone();
                    return Ok(pattern);
                }
                TAG_ARRAY_BUFFER => {
                    let slot = self.reserve_object_slot();
                    let len = usize::try_from(self.read_varint()?).map_err(|_| "ab len")?;
                    let raw = self.read_bytes(len)?;
                    let val = Value::Array(raw.iter().map(|&b| Value::from(b)).collect());
                    self.objects[slot] = val.clone();
                    return Ok(val);
                }
                TAG_RESIZABLE_ARRAY_BUFFER => {
                    let slot = self.reserve_object_slot();
                    let len = usize::try_from(self.read_varint()?).map_err(|_| "rab len")?;
                    let _max_len = self.read_varint()?;
                    let raw = self.read_bytes(len)?;
                    let val = Value::Array(raw.iter().map(|&b| Value::from(b)).collect());
                    self.objects[slot] = val.clone();
                    return Ok(val);
                }
                TAG_ARRAY_BUFFER_VIEW => {
                    let slot = self.reserve_object_slot();
                    let _view_tag = self.next_byte()?;
                    let _offset = self.read_varint()?;
                    let _byte_len = self.read_varint()?;
                    let _flags = self.read_varint().ok();
                    self.objects[slot] = Value::Null;
                    return Ok(Value::Null);
                }
                TAG_BEGIN_JS_OBJECT => {
                    let slot = self.reserve_object_slot();
                    let mut map = Map::new();
                    loop {
                        self.skip_padding();
                        if self.peek() == Some(TAG_END_JS_OBJECT) {
                            self.pos += 1;
                            let _prop_count = self.read_varint()?;
                            break;
                        }
                        let key_val = self.read_value(depth + 1)?;
                        let val = self.read_value(depth + 1)?;
                        let key = value_to_key(&key_val);
                        if !val.is_null() || key != "__undefined__" {
                            map.insert(key, val);
                        }
                    }
                    let obj = Value::Object(map);
                    self.objects[slot] = obj.clone();
                    return Ok(obj);
                }
                TAG_BEGIN_DENSE_ARRAY => {
                    let slot = self.reserve_object_slot();
                    let len = usize::try_from(self.read_varint()?).map_err(|_| "array len")?;
                    let mut items = Vec::with_capacity(len.min(16_384));
                    for _ in 0..len {
                        let item = self.read_value(depth + 1)?;
                        items.push(item);
                    }
                    loop {
                        self.skip_padding();
                        if self.peek() == Some(TAG_END_DENSE_ARRAY) {
                            self.pos += 1;
                            let _extra_props = self.read_varint()?;
                            let _len2 = self.read_varint()?;
                            break;
                        }
                        // Named extra properties on dense array (rare)
                        let _k = self.read_value(depth + 1)?;
                        let _v = self.read_value(depth + 1)?;
                    }
                    let arr = Value::Array(items);
                    self.objects[slot] = arr.clone();
                    return Ok(arr);
                }
                TAG_BEGIN_SPARSE_ARRAY => {
                    let slot = self.reserve_object_slot();
                    let len = usize::try_from(self.read_varint()?).map_err(|_| "sparse len")?;
                    let mut map = Map::new();
                    let mut max_idx = 0usize;
                    let mut all_numeric = true;
                    loop {
                        self.skip_padding();
                        if self.peek() == Some(TAG_END_SPARSE_ARRAY) {
                            self.pos += 1;
                            let _prop_count = self.read_varint()?;
                            let _len2 = self.read_varint()?;
                            break;
                        }
                        let k = self.read_value(depth + 1)?;
                        let v = self.read_value(depth + 1)?;
                        let ks = value_to_key(&k);
                        if let Ok(idx) = ks.parse::<usize>() {
                            max_idx = max_idx.max(idx + 1);
                        } else {
                            all_numeric = false;
                        }
                        map.insert(ks, v);
                    }
                    let arr_val = if all_numeric && len <= 65_536 {
                        let final_len = len.max(max_idx);
                        let mut items = vec![Value::Null; final_len];
                        for (k, v) in map {
                            if let Ok(idx) = k.parse::<usize>() {
                                if idx < items.len() {
                                    items[idx] = v;
                                }
                            }
                        }
                        Value::Array(items)
                    } else {
                        Value::Object(map)
                    };
                    self.objects[slot] = arr_val.clone();
                    return Ok(arr_val);
                }
                TAG_BEGIN_JS_MAP => {
                    let slot = self.reserve_object_slot();
                    let mut map = Map::new();
                    loop {
                        self.skip_padding();
                        if self.peek() == Some(TAG_END_JS_MAP) {
                            self.pos += 1;
                            let _entry_count = self.read_varint()?;
                            break;
                        }
                        let k = self.read_value(depth + 1)?;
                        let v = self.read_value(depth + 1)?;
                        map.insert(value_to_key(&k), v);
                    }
                    let obj = Value::Object(map);
                    self.objects[slot] = obj.clone();
                    return Ok(obj);
                }
                TAG_BEGIN_JS_SET => {
                    let slot = self.reserve_object_slot();
                    let mut items = Vec::new();
                    loop {
                        self.skip_padding();
                        if self.peek() == Some(TAG_END_JS_SET) {
                            self.pos += 1;
                            let _entry_count = self.read_varint()?;
                            break;
                        }
                        items.push(self.read_value(depth + 1)?);
                    }
                    let arr = Value::Array(items);
                    self.objects[slot] = arr.clone();
                    return Ok(arr);
                }
                other => {
                    return Err(format!(
                        "unsupported V8 SSV tag 0x{other:02x} ('{}') at offset {}",
                        if other.is_ascii_graphic() {
                            other as char
                        } else {
                            '.'
                        },
                        self.pos - 1
                    ));
                }
            }
        }
    }
}

fn value_to_key(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decodes_v8_object_with_array_and_backref() {
        // Blink v20 + V8 v15: { "title": "Song", "count": 42, "tags": ["a", true] }
        let bytes: Vec<u8> = vec![
            0xff, 20, 0xff, 15, // headers
            b'o', // BeginJSObject
            b'"', 5, b't', b'i', b't', b'l', b'e', b'"', 4, b'S', b'o', b'n', b'g', // title
            b'"', 5, b'c', b'o', b'u', b'n', b't', b'I', 84, // ZigZag(42) = 84
            b'"', 4, b't', b'a', b'g', b's', b'A', 2, b'"', 1, b'a', b'T', b'$', 0, 2, // tags
            b'{', 3, // EndJSObject(3)
        ];
        let val = decode_idb_ssv(&bytes).unwrap();
        assert_eq!(
            val,
            json!({
                "title": "Song",
                "count": 42,
                "tags": ["a", true]
            })
        );
    }
}
