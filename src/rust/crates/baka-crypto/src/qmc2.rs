//! QMC2 解密：ekey V1/V2 → QQ-TEA 解出原始密钥，再按密钥长度选择
//! MapL（keyLen ≤ 300）或 RC4（keyLen > 300）流模式解密文件字节。
//!
//! 逐字节移植自 BakaMusic `native/qmc2/src/*.{cpp,h}`，
//! 黄金向量见 `tests/vectors.json[].qmc2`。

// ---------------------------------------------------------------------------
// QQ 自定义 TEA（16 轮双 IV CBC），自 native/qmc2/src/tea.cpp
// ---------------------------------------------------------------------------

const TEA_ROUNDS: u32 = 16;
const TEA_DELTA: u32 = 0x9e37_79b9;
const TEA_SALT_LEN: usize = 2;
const TEA_ZERO_LEN: usize = 7;
const TEA_FIXED_PADDING_LEN: usize = 1 + TEA_SALT_LEN + TEA_ZERO_LEN; // 10

fn read_u32_be(buf: &[u8], off: usize) -> u32 {
    ((buf[off] as u32) << 24)
        | ((buf[off + 1] as u32) << 16)
        | ((buf[off + 2] as u32) << 8)
        | buf[off + 3] as u32
}

fn write_u32_be(buf: &mut [u8], off: usize, v: u32) {
    buf[off] = (v >> 24) as u8;
    buf[off + 1] = (v >> 16) as u8;
    buf[off + 2] = (v >> 8) as u8;
    buf[off + 3] = v as u8;
}

fn ecb_single_round(value: u32, sum: u32, key1: u32, key2: u32) -> u32 {
    let left = (value << 4).wrapping_add(key1);
    let right = (value >> 5).wrapping_add(key2);
    let mid = sum.wrapping_add(value);
    left ^ mid ^ right
}

fn decrypt_block(y: &mut u32, z: &mut u32, key_words: &[u32; 4]) {
    let mut sum = TEA_DELTA.wrapping_mul(TEA_ROUNDS);
    for _ in 0..TEA_ROUNDS {
        let tmp1 = ecb_single_round(*y, sum, key_words[2], key_words[3]);
        *z = z.wrapping_sub(tmp1);
        let tmp0 = ecb_single_round(*z, sum, key_words[0], key_words[1]);
        *y = y.wrapping_sub(tmp0);
        sum = sum.wrapping_sub(TEA_DELTA);
    }
}

/// 解密 TEA 密文，strip 头对齐填充 / salt / 尾零后返回内容；失败返回 None。
fn tc_tea_decrypt(cipher: &[u8], key16: &[u8; 16]) -> Option<Vec<u8>> {
    if !cipher.len().is_multiple_of(8) || cipher.len() < TEA_FIXED_PADDING_LEN {
        return None;
    }
    let key_words = [
        read_u32_be(key16, 0),
        read_u32_be(key16, 4),
        read_u32_be(key16, 8),
        read_u32_be(key16, 12),
    ];
    let mut plain = vec![0u8; cipher.len()];

    let mut iv1_hi = 0u32;
    let mut iv1_lo = 0u32;
    let mut iv2_hi = 0u32;
    let mut iv2_lo = 0u32;

    for off in (0..cipher.len()).step_by(8) {
        let c_hi = read_u32_be(cipher, off);
        let c_lo = read_u32_be(cipher, off + 4);
        let x_hi = c_hi ^ iv2_hi;
        let x_lo = c_lo ^ iv2_lo;
        let mut d_hi = x_hi;
        let mut d_lo = x_lo;
        decrypt_block(&mut d_hi, &mut d_lo, &key_words);
        let p_hi = d_hi ^ iv1_hi;
        let p_lo = d_lo ^ iv1_lo;
        write_u32_be(&mut plain, off, p_hi);
        write_u32_be(&mut plain, off + 4, p_lo);
        iv1_hi = c_hi;
        iv1_lo = c_lo;
        iv2_hi = d_hi;
        iv2_lo = d_lo;
    }

    let pad_size = (plain[0] & 0x07) as usize;
    let start = 1 + pad_size + TEA_SALT_LEN;
    let end = cipher.len() - TEA_ZERO_LEN;
    for byte in &plain[end..] {
        if *byte != 0 {
            return None;
        }
    }
    if end <= start {
        return None;
    }
    Some(plain[start..end].to_vec())
}

// ---------------------------------------------------------------------------
// RC4（state 随机化后连续生成密钥流），自 native/qmc2/src/rc4.cpp
// ---------------------------------------------------------------------------

pub struct Rc4 {
    state: Vec<u8>,
    i: usize,
    j: usize,
}

impl Rc4 {
    pub fn new(key: &[u8]) -> Self {
        let n = key.len();
        let mut state = Vec::with_capacity(n);
        for i in 0..n {
            state.push((i & 0xff) as u8);
        }
        let mut j = 0usize;
        for i in 0..n {
            j = (j + state[i] as usize + key[i % n] as usize) % n;
            state.swap(i, j);
        }
        Self { state, i: 0, j: 0 }
    }

    fn generate(&mut self) -> u8 {
        let n = self.state.len();
        self.i = (self.i + 1) % n;
        self.j = (self.j + self.state[self.i] as usize) % n;
        let ni = self.state[self.i];
        let nj = self.state[self.j];
        self.state[self.i] = nj;
        self.state[self.j] = ni;
        let index = (self.state[self.i] as usize + self.state[self.j] as usize) % n;
        self.state[index]
    }

    /// 逐字节 XOR 生成密钥流（buf 原地改写）。
    pub fn derive(&mut self, buf: &mut [u8]) {
        if self.state.is_empty() {
            return;
        }
        for k in buf {
            *k ^= self.generate();
        }
    }
}

// ---------------------------------------------------------------------------
// 自定义 Base64（跳过空白 / `=` / 非法字符），自 native/qmc2/src/ekey.cpp
// ---------------------------------------------------------------------------

/// 流式 base64 解码：与 C++ `B64_DECODE_TABLE` 的跳过语义逐字节一致。
fn base64_decode(input: &[u8]) -> Vec<u8> {
    let mut result = Vec::with_capacity((input.len() * 3) / 4);
    let mut accum = 0u32;
    let mut bits = 0u32;
    for c in input {
        let val = match *c {
            b'A'..=b'Z' => (*c - b'A') as u32,
            b'a'..=b'z' => (*c - b'a') as u32 + 26,
            b'0'..=b'9' => (*c - b'0') as u32 + 52,
            b'+' => 62,
            b'/' => 63,
            _ => continue, // 空白 / '=' / 非法 → 跳过
        };
        accum = (accum << 6) | val;
        bits = bits.wrapping_add(6);
        if bits >= 8 {
            bits = bits.wrapping_sub(8);
            result.push(((accum >> bits) & 0xff) as u8);
        }
    }
    result
}

// ---------------------------------------------------------------------------
// ekey 解密，自 native/qmc2/src/ekey.cpp
// ---------------------------------------------------------------------------

const EKEY_V2_PREFIX: &str = "UVFNdXNpYyBFbmNWMixLZXk6";

const EKEY_V2_KEY1: [u8; 16] = [
    0x33, 0x38, 0x36, 0x5a, 0x4a, 0x59, 0x21, 0x40, 0x23, 0x2a, 0x24, 0x25, 0x5e, 0x26, 0x29, 0x28,
];

const EKEY_V2_KEY2: [u8; 16] = [
    0x2a, 0x2a, 0x23, 0x21, 0x28, 0x23, 0x24, 0x25, 0x26, 0x5e, 0x61, 0x31, 0x63, 0x5a, 0x2c, 0x54,
];

fn make_simple_key(len: usize) -> Vec<u8> {
    let mut result = Vec::with_capacity(len);
    for i in 0..len {
        let value = 106.0 + i as f64 * 0.1;
        let scaled = value.tan().abs() * 100.0;
        result.push(((scaled.floor() as i64) & 0xff) as u8);
    }
    result
}

fn decrypt_ekey_v1(bytes: &[u8]) -> Option<Vec<u8>> {
    let decoded = base64_decode(bytes);
    if decoded.len() < 12 {
        return None;
    }
    let simple_key = make_simple_key(8);
    let mut tea_key = [0u8; 16];
    for i in 0..8 {
        tea_key[i * 2] = simple_key[i];
        tea_key[i * 2 + 1] = decoded[i];
    }
    let recovered = tc_tea_decrypt(&decoded[8..], &tea_key)?;
    let mut result = Vec::with_capacity(8 + recovered.len());
    result.extend_from_slice(&decoded[..8]);
    result.extend_from_slice(&recovered);
    Some(result)
}

fn decrypt_ekey_v2(bytes: &[u8]) -> Option<Vec<u8>> {
    let prefix = EKEY_V2_PREFIX.as_bytes();
    let payload = if bytes.starts_with(prefix) {
        &bytes[prefix.len()..]
    } else {
        bytes
    };
    let mut data = base64_decode(payload);
    if data.is_empty() {
        return None;
    }
    data = tc_tea_decrypt(&data, &EKEY_V2_KEY1)?;
    data = tc_tea_decrypt(&data, &EKEY_V2_KEY2)?;
    let mut end = data.len();
    while end > 0 && data[end - 1] == 0 {
        end -= 1;
    }
    decrypt_ekey_v1(&data[..end])
}

/// 解密 ekey（base64 字符串）为原始密钥字节；失败（解密不合法）返回 None。
/// 注意：V2 的密钥内容是任意字节，内部按 latin1 字节语义处理，**不能**先转成
/// 字符串再 base64（非 UTF-8 字节会被损失性替换破坏）。
pub fn decrypt_ekey(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    if bytes.starts_with(EKEY_V2_PREFIX.as_bytes()) {
        decrypt_ekey_v2(bytes)
    } else {
        decrypt_ekey_v1(bytes)
    }
}

// ---------------------------------------------------------------------------
// QMC2Decoder，自 native/qmc2/src/qmc2.cpp
// ---------------------------------------------------------------------------

const FIRST_SEGMENT_SIZE: usize = 0x80; // 128
const OTHER_SEGMENT_SIZE: usize = 0x1400; // 5120
const RC4_STREAM_CACHE_SIZE: usize = 0x1400 + 512;
const V1_KEY_SIZE: usize = 128;
const V1_OFFSET_BOUNDARY: usize = 0x7fff;
const INDEX_OFFSET: usize = 71214;

enum Mode {
    MapL,
    RC4,
}

fn calculate_qmc_hash(key: &[u8]) -> u32 {
    let mut hash = 1u32;
    for &value in key {
        let v = value as u32;
        if v == 0 {
            continue;
        }
        // 先 64 位乘再截断，避免溢出截断前破坏比较（与 C++ 注释一致）。
        let next64 = (hash as u64).wrapping_mul(v as u64);
        let next = (next64 & 0xffffffff) as u32;
        if next == 0 || next <= hash {
            break;
        }
        hash = next;
    }
    hash
}

fn get_segment_key(id: i64, seed: i32, hash: u32) -> i64 {
    if seed == 0 {
        return 0;
    }
    let denominator = ((id + 1) * seed as i64) as f64;
    let result = (hash as f64 / denominator) * 100.0;
    result.floor() as i64
}

fn key_compress(long_key: &[u8]) -> Vec<u8> {
    if long_key.is_empty() {
        return Vec::new();
    }
    let key_len = long_key.len();
    let mut result = vec![0u8; V1_KEY_SIZE];
    for i in 0..V1_KEY_SIZE {
        let index = (i * i + INDEX_OFFSET) % key_len;
        let k = long_key[index];
        let shift = ((index + 4) % 8) as u32;
        let left_shift = ((k as u32) << shift) & 0xff;
        let right_shift = ((k as u32) >> shift) & 0xff;
        result[i] = (left_shift | right_shift) as u8;
    }
    result
}

fn qmc1_transform(compressed_key: &[u8], value: u8, offset: usize) -> u8 {
    let mut off = offset;
    if off > V1_OFFSET_BOUNDARY {
        off %= V1_OFFSET_BOUNDARY;
    }
    value ^ compressed_key[off % V1_KEY_SIZE]
}

/// QMC2 流解密器。RC4 密钥流在构造时预生成，`decrypt` 是无状态纯函数。
pub struct Qmc2Decoder {
    mode: Mode,
    key: Vec<u8>,            // RC4 模式的原密钥
    compressed_key: Vec<u8>, // MapL 模式的压缩密钥（128 字节）
    key_stream: Vec<u8>,     // RC4 模式预缓存的密钥流
    hash: u32,
}

impl Qmc2Decoder {
    pub fn new(raw_key: &[u8]) -> Self {
        if raw_key.len() <= 300 {
            Self {
                mode: Mode::MapL,
                key: Vec::new(),
                compressed_key: key_compress(raw_key),
                key_stream: Vec::new(),
                hash: 0,
            }
        } else {
            let hash = calculate_qmc_hash(raw_key);
            let mut key_stream = vec![0u8; RC4_STREAM_CACHE_SIZE];
            let mut rc4 = Rc4::new(raw_key);
            rc4.derive(&mut key_stream);
            Self {
                mode: Mode::RC4,
                key: raw_key.to_vec(),
                compressed_key: Vec::new(),
                key_stream,
                hash,
            }
        }
    }

    /// 从文件偏移 [offset] 起原地解密 [buf]。
    pub fn decrypt(&self, offset: usize, buf: &mut [u8]) {
        match self.mode {
            Mode::MapL => self.decrypt_map_l(offset, buf),
            Mode::RC4 => self.decrypt_rc4(offset, buf),
        }
    }

    fn decrypt_map_l(&self, start_offset: usize, buf: &mut [u8]) {
        let ck = &self.compressed_key;
        if ck.is_empty() {
            return;
        }
        for i in 0..buf.len() {
            buf[i] = qmc1_transform(ck, buf[i], start_offset + i);
        }
    }

    fn decrypt_rc4(&self, start_offset: usize, buf: &mut [u8]) {
        let k = &self.key;
        let ks = &self.key_stream;
        let n = k.len();
        let hash = self.hash;
        let buf_len = buf.len();

        // 前 128 字节（头区）：逐字节按段密钥 XOR。
        let process_first = |data: &mut [u8], data_len: usize, off: usize| {
            for i in 0..data_len {
                let current = off + i;
                let seed = k[current % n] as i32;
                let idx = get_segment_key(current as i64, seed, hash);
                // 负模补正，与 Kotlin 行为一致。
                let mut r = idx % n as i64;
                if r < 0 {
                    r += n as i64;
                }
                data[i] ^= k[r as usize];
            }
        };
        // 段内：用预缓存密钥流按 skip 偏移 XOR。
        let process_other = |data: &mut [u8], data_len: usize, off: usize| {
            let id = (off / OTHER_SEGMENT_SIZE) as i64;
            let block_offset = off % OTHER_SEGMENT_SIZE;
            let seed = k[(id % n as i64) as usize] as i32;
            let skip = (get_segment_key(id, seed, hash) & 0x1ff) as usize;
            for i in 0..data_len {
                let stream_idx = skip + block_offset + i;
                if stream_idx < ks.len() {
                    data[i] ^= ks[stream_idx];
                }
            }
        };

        let mut offset = start_offset;
        let mut position = 0usize;

        if offset < FIRST_SEGMENT_SIZE {
            let len = (FIRST_SEGMENT_SIZE - offset).min(buf_len);
            if len > 0 {
                process_first(&mut buf[position..position + len], len, offset);
                position += len;
                offset += len;
            }
        }
        if offset >= FIRST_SEGMENT_SIZE && !offset.is_multiple_of(OTHER_SEGMENT_SIZE) {
            let excess = offset % OTHER_SEGMENT_SIZE;
            let alignment = (OTHER_SEGMENT_SIZE - excess).min(buf_len - position);
            if alignment > 0 {
                process_other(&mut buf[position..position + alignment], alignment, offset);
                position += alignment;
                offset += alignment;
            }
        }
        while position < buf_len {
            let segment = OTHER_SEGMENT_SIZE.min(buf_len - position);
            process_other(&mut buf[position..position + segment], segment, offset);
            position += segment;
            offset += segment;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_ekey_is_rejected() {
        assert!(decrypt_ekey("").is_none());
    }

    #[test]
    fn base64_skips_whitespace_and_invalid() {
        assert_eq!(
            base64_decode(b"++++////"),
            [0xfb, 0xef, 0xbe, 0xff, 0xff, 0xff]
        );
        // base64("hello") = "aGVsbG8="；跳过 '='、CR、LF。
        let out = base64_decode(b"aGVsbG8=\r\n");
        assert_eq!(String::from_utf8(out).unwrap(), "hello");
        // 非法字符跳过（C++ 表为 -1）：'!' 与 '=' 跳过，'x' 是有效字符。
        let out = base64_decode(b"aGVsbG8=!!x");
        assert_eq!(out.len(), 6);
    }

    #[test]
    fn rc4_derive_xors_keystream() {
        let mut buf = [0xaa_u8; 64];
        let before = buf;
        Rc4::new(b"key").derive(&mut buf);
        assert_ne!(buf, before);
    }
}
