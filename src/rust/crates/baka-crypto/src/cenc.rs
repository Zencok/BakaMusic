//! CENC（cenc-aes-ctr）流式解密：AES-128 + MP4 box 解析 +
//! enca→mp4a 明文头重写 + 样本表 / 逐样本 IV 提取 + AES-CTR 解密。
//!
//! 逐字节移植自 BakaMusic `native/ence/src/*.{cpp,h}`，
//! 黄金向量见 `tests/vectors.json[].cenc`。

// ---------------------------------------------------------------------------
// AES-128 分组加密（仅加密方向——CTR 只需前向变换生成密钥流），
// 自 native/ence/src/aes.cpp
// ---------------------------------------------------------------------------

const SBOX: [u8; 256] = [
    0x63, 0x7c, 0x77, 0x7b, 0xf2, 0x6b, 0x6f, 0xc5, 0x30, 0x01, 0x67, 0x2b, 0xfe, 0xd7, 0xab, 0x76,
    0xca, 0x82, 0xc9, 0x7d, 0xfa, 0x59, 0x47, 0xf0, 0xad, 0xd4, 0xa2, 0xaf, 0x9c, 0xa4, 0x72, 0xc0,
    0xb7, 0xfd, 0x93, 0x26, 0x36, 0x3f, 0xf7, 0xcc, 0x34, 0xa5, 0xe5, 0xf1, 0x71, 0xd8, 0x31, 0x15,
    0x04, 0xc7, 0x23, 0xc3, 0x18, 0x96, 0x05, 0x9a, 0x07, 0x12, 0x80, 0xe2, 0xeb, 0x27, 0xb2, 0x75,
    0x09, 0x83, 0x2c, 0x1a, 0x1b, 0x6e, 0x5a, 0xa0, 0x52, 0x3b, 0xd6, 0xb3, 0x29, 0xe3, 0x2f, 0x84,
    0x53, 0xd1, 0x00, 0xed, 0x20, 0xfc, 0xb1, 0x5b, 0x6a, 0xcb, 0xbe, 0x39, 0x4a, 0x4c, 0x58, 0xcf,
    0xd0, 0xef, 0xaa, 0xfb, 0x43, 0x4d, 0x33, 0x85, 0x45, 0xf9, 0x02, 0x7f, 0x50, 0x3c, 0x9f, 0xa8,
    0x51, 0xa3, 0x40, 0x8f, 0x92, 0x9d, 0x38, 0xf5, 0xbc, 0xb6, 0xda, 0x21, 0x10, 0xff, 0xf3, 0xd2,
    0xcd, 0x0c, 0x13, 0xec, 0x5f, 0x97, 0x44, 0x17, 0xc4, 0xa7, 0x7e, 0x3d, 0x64, 0x5d, 0x19, 0x73,
    0x60, 0x81, 0x4f, 0xdc, 0x22, 0x2a, 0x90, 0x88, 0x46, 0xee, 0xb8, 0x14, 0xde, 0x5e, 0x0b, 0xdb,
    0xe0, 0x32, 0x3a, 0x0a, 0x49, 0x06, 0x24, 0x5c, 0xc2, 0xd3, 0xac, 0x62, 0x91, 0x95, 0xe4, 0x79,
    0xe7, 0xc8, 0x37, 0x6d, 0x8d, 0xd5, 0x4e, 0xa9, 0x6c, 0x56, 0xf4, 0xea, 0x65, 0x7a, 0xae, 0x08,
    0xba, 0x78, 0x25, 0x2e, 0x1c, 0xa6, 0xb4, 0xc6, 0xe8, 0xdd, 0x74, 0x1f, 0x4b, 0xbd, 0x8b, 0x8a,
    0x70, 0x3e, 0xb5, 0x66, 0x48, 0x03, 0xf6, 0x0e, 0x61, 0x35, 0x57, 0xb9, 0x86, 0xc1, 0x1d, 0x9e,
    0xe1, 0xf8, 0x98, 0x11, 0x69, 0xd9, 0x8e, 0x94, 0x9b, 0x1e, 0x87, 0xe9, 0xce, 0x55, 0x28, 0xdf,
    0x8c, 0xa1, 0x89, 0x0d, 0xbf, 0xe6, 0x42, 0x68, 0x41, 0x99, 0x2d, 0x0f, 0xb0, 0x54, 0xbb, 0x16,
];

fn xtime(x: u8) -> u8 {
    (x << 1) ^ ((x >> 7) * 0x1b)
}

const RCON: [u8; 10] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1b, 0x36];

pub struct Aes128 {
    round_keys: [u8; 176], // 11 轮 × 16 字节
}

impl Aes128 {
    pub fn new(key: &[u8; 16]) -> Self {
        let mut round_keys = [0u8; 176];
        for i in 0..16 {
            round_keys[i] = key[i];
        }

        for i in 1..=10 {
            let mut t = [
                round_keys[(i - 1) * 16 + 13],
                round_keys[(i - 1) * 16 + 14],
                round_keys[(i - 1) * 16 + 15],
                round_keys[(i - 1) * 16 + 12],
            ];
            for j in 0..4 {
                t[j] = SBOX[t[j] as usize];
            }
            t[0] ^= RCON[i - 1];

            let base = i * 16;
            for j in 0..4 {
                round_keys[base + j] = round_keys[(i - 1) * 16 + j] ^ t[j];
            }
            for j in 4..16 {
                round_keys[base + j] = round_keys[base + j - 4] ^ round_keys[(i - 1) * 16 + j];
            }
        }
        Self { round_keys }
    }

    /// 加密单个 16 字节分组。
    pub fn encrypt_block(&self, input: &[u8; 16], out: &mut [u8; 16]) {
        let mut s = [0u8; 16];
        for i in 0..16 {
            s[i] = input[i] ^ self.round_keys[i];
        }
        for round in 1..=9 {
            for i in 0..16 {
                s[i] = SBOX[s[i] as usize];
            }
            let mut t = [0u8; 16];
            t[0] = s[0];
            t[4] = s[4];
            t[8] = s[8];
            t[12] = s[12];
            t[1] = s[5];
            t[5] = s[9];
            t[9] = s[13];
            t[13] = s[1];
            t[2] = s[10];
            t[6] = s[14];
            t[10] = s[2];
            t[14] = s[6];
            t[3] = s[15];
            t[7] = s[3];
            t[11] = s[7];
            t[15] = s[11];
            for c in 0..4 {
                let base = c * 4;
                let a0 = t[base];
                let a1 = t[base + 1];
                let a2 = t[base + 2];
                let a3 = t[base + 3];
                t[base] = xtime(a0) ^ (xtime(a1) ^ a1) ^ a2 ^ a3;
                t[base + 1] = a0 ^ xtime(a1) ^ (xtime(a2) ^ a2) ^ a3;
                t[base + 2] = a0 ^ a1 ^ xtime(a2) ^ (xtime(a3) ^ a3);
                t[base + 3] = (xtime(a0) ^ a0) ^ a1 ^ a2 ^ xtime(a3);
            }
            for i in 0..16 {
                s[i] = t[i] ^ self.round_keys[round * 16 + i];
            }
        }
        // 最终轮（无 MixColumns）
        for i in 0..16 {
            s[i] = SBOX[s[i] as usize];
        }
        let mut t = [0u8; 16];
        t[0] = s[0];
        t[4] = s[4];
        t[8] = s[8];
        t[12] = s[12];
        t[1] = s[5];
        t[5] = s[9];
        t[9] = s[13];
        t[13] = s[1];
        t[2] = s[10];
        t[6] = s[14];
        t[10] = s[2];
        t[14] = s[6];
        t[3] = s[15];
        t[7] = s[3];
        t[11] = s[7];
        t[15] = s[11];
        for i in 0..16 {
            out[i] = t[i] ^ self.round_keys[160 + i];
        }
    }
}

// ---------------------------------------------------------------------------
// 大端读写
// ---------------------------------------------------------------------------

fn rd16(p: &[u8], off: usize) -> u16 {
    ((p[off] as u16) << 8) | p[off + 1] as u16
}

fn rd32(p: &[u8], off: usize) -> u32 {
    ((p[off] as u32) << 24)
        | ((p[off + 1] as u32) << 16)
        | ((p[off + 2] as u32) << 8)
        | p[off + 3] as u32
}

fn rd64(p: &[u8], off: usize) -> u64 {
    ((rd32(p, off) as u64) << 32) | rd32(p, off + 4) as u64
}

fn wr32(p: &mut [u8], off: usize, v: u32) {
    p[off] = (v >> 24) as u8;
    p[off + 1] = (v >> 16) as u8;
    p[off + 2] = (v >> 8) as u8;
    p[off + 3] = v as u8;
}

// ---------------------------------------------------------------------------
// MP4 box 视图与重写（自 native/ence/src/mp4.cpp）
// ---------------------------------------------------------------------------

/// 4 字符 tag 是否等于 `s`（小写字符串字面量）。
fn eq_fourcc(fourcc: &[u8; 4], s: &str) -> bool {
    let tag = s.as_bytes();
    fourcc[0] == tag[0] && fourcc[1] == tag[1] && fourcc[2] == tag[2] && fourcc[3] == tag[3]
}

struct BoxView {
    start: usize,     // 原始缓冲内 box 起始偏移
    size: u64,        // 含头的总 size
    header_size: u64, // 8 或 16
    payload: usize,   // 载荷起始偏移
    payload_size: u64,
    fourcc: [u8; 4],
}

/// 在 [buf] 的 [offset] 处解析一个 box。返回 (BoxView, 下一个 box 偏移)。
fn read_box(buf: &[u8], offset: usize) -> Option<(BoxView, usize)> {
    if offset > buf.len() || buf.len() - offset < 8 {
        return None;
    }
    let mut size = rd32(buf, offset) as u64;
    let mut header_size = 8u64;
    if size == 1 {
        if buf.len() - offset < 16 {
            return None;
        }
        size = rd64(buf, offset + 8);
        header_size = 16;
    } else if size == 0 {
        size = (buf.len() - offset) as u64;
    }
    if size < header_size || size > (buf.len() - offset) as u64 {
        return None;
    }
    let bv = BoxView {
        start: offset,
        size,
        header_size,
        payload: offset + header_size as usize,
        payload_size: size - header_size,
        fourcc: [
            buf[offset + 4],
            buf[offset + 5],
            buf[offset + 6],
            buf[offset + 7],
        ],
    };
    Some((bv, offset + size as usize))
}

/// 在某 box 的载荷 [payload_off, payload_off+payload_size) 内找**第一个**指定
/// tag 的孩子 box。
fn find_child(buf: &[u8], payload_off: usize, payload_size: u64, tag: &str) -> Option<BoxView> {
    let mut offset = payload_off;
    let end = payload_off.checked_add(usize::try_from(payload_size).ok()?)?;
    let buf = buf.get(..end)?;
    while offset < end {
        let parsed = read_box(buf, offset)?;
        let (child, next) = parsed;
        if eq_fourcc(&child.fourcc, tag) {
            return Some(child);
        }
        if next <= offset {
            break;
        }
        offset = next;
    }
    None
}

/// AudioSampleEntry(version 0) 固定字段长度：SampleEntry(8) + AudioSampleEntry(20) = 28，
/// version 1 加 16、version 2 加 36。用于定位 enca 内部的 sinf 等孩子 box。
fn audio_sample_entry_header_len(payload_size: u64, payload: &[u8]) -> usize {
    if payload_size < 28 {
        return payload_size as usize;
    }
    let version = rd16(payload, 8);
    let mut base = 28u64;
    if version == 1 {
        base = 28 + 16;
    } else if version == 2 {
        base = 28 + 36;
    }
    if base > payload_size {
        base = payload_size;
    }
    base as usize
}

fn is_container(fourcc: &[u8; 4]) -> bool {
    eq_fourcc(fourcc, "moov")
        || eq_fourcc(fourcc, "trak")
        || eq_fourcc(fourcc, "mdia")
        || eq_fourcc(fourcc, "minf")
        || eq_fourcc(fourcc, "stbl")
}

fn is_deleted(fourcc: &[u8; 4]) -> bool {
    eq_fourcc(fourcc, "senc")
        || eq_fourcc(fourcc, "saiz")
        || eq_fourcc(fourcc, "saio")
        || eq_fourcc(fourcc, "sinf")
}

/// stco/co64 位置引用：明文头重写后要把块偏移改指到输出 mdat。
struct StcoRef {
    data_offset_in_out: usize, // 重建 moov 中首个块偏移条目的位置
    count: u32,
    is64: bool,
}

struct RewriteCtx {
    out: Vec<u8>,
    stco_refs: Vec<StcoRef>,
}

fn patch_size(out: &mut Vec<u8>, size_pos: usize) {
    let len = out.len() - size_pos;
    wr32(&mut out[..], size_pos, len as u32);
}

fn append_u32(out: &mut Vec<u8>, v: u32) {
    out.push((v >> 24) as u8);
    out.push((v >> 16) as u8);
    out.push((v >> 8) as u8);
    out.push(v as u8);
}

fn append_bytes(out: &mut Vec<u8>, src: &[u8], count: usize) {
    out.extend_from_slice(&src[..count.min(src.len())]);
}

fn emit_enca(buf: &[u8], b: &BoxView, ctx: &mut RewriteCtx) {
    let payload = &buf[b.payload..b.payload + b.payload_size as usize];
    let child_start = audio_sample_entry_header_len(b.payload_size, payload);

    // 从 sinf→frma 恢复原始 codec fourcc（默认 mp4a）。
    let mut fmt = *b"mp4a";
    if let Some(sinf) = find_child(
        buf,
        b.payload + child_start,
        b.payload_size - child_start as u64,
        "sinf",
    ) && let Some(frma) = find_child(buf, sinf.payload, sinf.payload_size, "frma")
        && frma.payload_size >= 4
    {
        fmt = [
            buf[frma.payload],
            buf[frma.payload + 1],
            buf[frma.payload + 2],
            buf[frma.payload + 3],
        ];
    }

    let size_pos = ctx.out.len();
    append_u32(&mut ctx.out, 0); // size 占位
    ctx.out.extend_from_slice(&fmt);
    append_bytes(&mut ctx.out, payload, child_start);

    let mut offset = b.payload + child_start;
    let end = b.payload + b.payload_size as usize;
    while offset < end {
        if let Some((c, next)) = read_box(buf, offset) {
            if !eq_fourcc(&c.fourcc, "sinf") {
                append_bytes(
                    &mut ctx.out,
                    &buf[c.start..c.start + c.size as usize],
                    c.size as usize,
                );
            }
            offset = next;
        } else {
            break;
        }
    }
    patch_size(&mut ctx.out, size_pos);
}

fn emit_stsd(buf: &[u8], b: &BoxView, ctx: &mut RewriteCtx) {
    let size_pos = ctx.out.len();
    append_u32(&mut ctx.out, 0);
    append_bytes(&mut ctx.out, &buf[b.start + 4..b.start + 8], 4); // 'stsd'
    append_bytes(&mut ctx.out, &buf[b.payload..b.payload + 8], 8); // version/flags + entry_count

    let mut offset = b.payload + 8;
    let end = b.payload + b.payload_size as usize;
    while offset < end {
        if let Some((e, next)) = read_box(buf, offset) {
            if eq_fourcc(&e.fourcc, "enca") {
                emit_enca(buf, &e, ctx);
            } else {
                append_bytes(
                    &mut ctx.out,
                    &buf[e.start..e.start + e.size as usize],
                    e.size as usize,
                );
            }
            offset = next;
        } else {
            break;
        }
    }
    patch_size(&mut ctx.out, size_pos);
}

fn emit_stco_like(buf: &[u8], b: &BoxView, ctx: &mut RewriteCtx) {
    let start_in_out = ctx.out.len();
    append_bytes(
        &mut ctx.out,
        &buf[b.start..b.start + b.size as usize],
        b.size as usize,
    );
    let count = if b.payload_size >= 8 {
        rd32(buf, b.payload + 4)
    } else {
        0
    };
    ctx.stco_refs.push(StcoRef {
        data_offset_in_out: start_in_out + b.header_size as usize + 8,
        count,
        is64: eq_fourcc(&b.fourcc, "co64"),
    });
}

fn emit_container(buf: &[u8], b: &BoxView, ctx: &mut RewriteCtx) {
    let size_pos = ctx.out.len();
    append_u32(&mut ctx.out, 0);
    append_bytes(&mut ctx.out, &buf[b.start + 4..b.start + 8], 4); // type

    let mut offset = b.payload;
    let end = b.payload + b.payload_size as usize;
    while offset < end {
        if let Some((c, next)) = read_box(buf, offset) {
            emit_box(buf, &c, ctx);
            offset = next;
        } else {
            break;
        }
    }
    patch_size(&mut ctx.out, size_pos);
}

fn emit_box(buf: &[u8], b: &BoxView, ctx: &mut RewriteCtx) {
    if is_deleted(&b.fourcc) {
        return;
    }
    if is_container(&b.fourcc) {
        emit_container(buf, b, ctx);
    } else if eq_fourcc(&b.fourcc, "stsd") {
        emit_stsd(buf, b, ctx);
    } else if eq_fourcc(&b.fourcc, "stco") || eq_fourcc(&b.fourcc, "co64") {
        emit_stco_like(buf, b, ctx);
    } else {
        append_bytes(
            &mut ctx.out,
            &buf[b.start..b.start + b.size as usize],
            b.size as usize,
        );
    }
}

// ---------------------------------------------------------------------------
// 样本表 + 逐样本 IV 解析（自 native/ence/src/mp4.cpp 后半段）
// ---------------------------------------------------------------------------

struct SubSample {
    clear_bytes: u32,
    encrypted_bytes: u32,
}

struct SampleInfo {
    mdat_rel_offset: u64, // mdat 载荷内的偏移（== 输出 mdat 偏移）
    size: u32,
    iv: [u8; 16], // 短 IV 零扩展
    has_subsamples: bool,
    subsamples: Vec<SubSample>,
}

struct CencParse {
    ok: bool,
    error: &'static str,
    samples: Vec<SampleInfo>,
    mdat_payload_size: u64,
    plaintext_header: Vec<u8>,
    header_size: u64,
    output_total_size: u64,
}

/// 定位含加密音频采样条目（stsd→enca）的 stbl。
/// 返回的 BoxView 偏移相对 [buf] 全数组（与后续 find_child 基准一致）。
fn find_encrypted_stbl(buf: &[u8], payload_off: usize, payload_size: u64) -> Option<BoxView> {
    let mut offset = payload_off;
    let end = payload_off + payload_size as usize;
    while offset < end {
        if let Some((trak, next)) = read_box(buf, offset) {
            if eq_fourcc(&trak.fourcc, "trak")
                && let Some(mdia) = find_child(buf, trak.payload, trak.payload_size, "mdia")
                && let Some(minf) = find_child(buf, mdia.payload, mdia.payload_size, "minf")
                && let Some(stbl) = find_child(buf, minf.payload, minf.payload_size, "stbl")
                && let Some(stsd) = find_child(buf, stbl.payload, stbl.payload_size, "stsd")
                && stsd.payload_size >= 8
                && find_child(buf, stsd.payload + 8, stsd.payload_size - 8, "enca").is_some()
            {
                return Some(stbl);
            }
            offset = next;
        } else {
            break;
        }
    }
    None
}

/// 从 tenc 解析 IV 大小 + 常量 IV。
fn parse_tenc(
    buf: &[u8],
    stbl: &BoxView,
    iv_size: &mut u8,
    const_iv: &mut [u8; 16],
    const_iv_size: &mut usize,
) -> bool {
    *iv_size = 0;
    *const_iv_size = 0;
    if let Some(stsd) = find_child(buf, stbl.payload, stbl.payload_size, "stsd")
        && stsd.payload_size >= 8
        && let Some(enca) = find_child(buf, stsd.payload + 8, stsd.payload_size - 8, "enca")
    {
        let child_start = audio_sample_entry_header_len(
            enca.payload_size,
            &buf[enca.payload..enca.payload + enca.payload_size as usize],
        );
        if let Some(sinf) = find_child(
            buf,
            enca.payload + child_start,
            enca.payload_size - child_start as u64,
            "sinf",
        ) && let Some(schi) = find_child(buf, sinf.payload, sinf.payload_size, "schi")
            && let Some(tenc) = find_child(buf, schi.payload, schi.payload_size, "tenc")
            && tenc.payload_size >= 24
        {
            let t = tenc.payload;
            *iv_size = buf[t + 7];
            if *iv_size == 0 {
                // 常量 IV 紧随 KID
                if tenc.payload_size >= 25 {
                    let n = buf[t + 24] as usize;
                    if n <= 16 && tenc.payload_size >= 25 + n as u64 {
                        *const_iv_size = n;
                        *const_iv = [0u8; 16];
                        for k in 0usize..n {
                            const_iv[k] = buf[t + 25 + k];
                        }
                    }
                }
            }
            return true;
        }
    }
    false
}

/// 解析加密 moov（moov box 完整字节）并重建明文头。
fn parse_and_rewrite(
    ftyp: &[u8],
    moov: &[u8],
    mdat_payload_file_offset: u64,
    mdat_payload_size: u64,
    _cek: &[u8; 16],
) -> CencParse {
    let mut res = CencParse {
        ok: false,
        error: "",
        samples: Vec::new(),
        mdat_payload_size,
        plaintext_header: Vec::new(),
        header_size: 0,
        output_total_size: 0,
    };

    if moov.len() > 32 * 1024 * 1024
        || ftyp.len() > 32 * 1024 * 1024
        || !valid_boxes(moov, 0)
        || mdat_payload_size > u32::MAX as u64 - 8
        || mdat_payload_file_offset
            .checked_add(mdat_payload_size)
            .is_none()
    {
        res.error = "invalid or unsupported MP4 layout";
        return res;
    }

    if let Some((moov_box, _)) = read_box(moov, 0)
        && eq_fourcc(&moov_box.fourcc, "moov")
    {
        if let Some(stbl) = find_encrypted_stbl(moov, moov_box.payload, moov_box.payload_size) {
            let mut iv_size = 0u8;
            let mut const_iv = [0u8; 16];
            let mut const_iv_size = 0usize;
            let has_tenc = parse_tenc(moov, &stbl, &mut iv_size, &mut const_iv, &mut const_iv_size);
            if !has_tenc
                || ![0, 8, 16].contains(&iv_size)
                || (iv_size == 0 && ![8, 16].contains(&const_iv_size))
            {
                res.error = "unsupported CENC IV size";
                return res;
            }

            let has_stco = find_child(moov, stbl.payload, stbl.payload_size, "stco").is_some();
            let has_co64 = find_child(moov, stbl.payload, stbl.payload_size, "co64").is_some();
            let stsz = find_child(moov, stbl.payload, stbl.payload_size, "stsz");
            let stsc = find_child(moov, stbl.payload, stbl.payload_size, "stsc");
            if stsz.is_none() || stsc.is_none() || (!has_stco && !has_co64) {
                res.error = "missing sample table (stsz/stsc/stco)";
                return res;
            }
            let chunk_box = if has_stco {
                find_child(moov, stbl.payload, stbl.payload_size, "stco").unwrap()
            } else {
                find_child(moov, stbl.payload, stbl.payload_size, "co64").unwrap()
            };
            let is64 = !has_stco;

            // --- stsz: 样本大小 ---
            let stsz_box = stsz.unwrap();
            if stsz_box.payload_size < 12 {
                res.error = "bad stsz";
                return res;
            }
            let uniform_size = rd32(moov, stsz_box.payload + 4);
            let sample_count = rd32(moov, stsz_box.payload + 8) as usize;
            if sample_count > 1_000_000 {
                res.error = "sample count exceeds limit";
                return res;
            }
            let mut sizes = vec![0u32; sample_count];
            if uniform_size != 0 {
                sizes.fill(uniform_size);
            } else {
                if stsz_box.payload_size < 12 + 4u64 * sample_count as u64 {
                    res.error = "truncated stsz";
                    return res;
                }
                for i in 0usize..sample_count {
                    sizes[i] = rd32(moov, stsz_box.payload + 12 + 4 * i);
                }
            }

            // --- stco/co64: 块偏移 ---
            if chunk_box.payload_size < 8 {
                res.error = "bad stco";
                return res;
            }
            let chunk_count = rd32(moov, chunk_box.payload + 4) as usize;
            if chunk_count > 1_000_000 {
                res.error = "chunk count exceeds limit";
                return res;
            }
            let need = 8 + chunk_count as u64 * (if is64 { 8 } else { 4 });
            if chunk_box.payload_size < need {
                res.error = "truncated stco";
                return res;
            }
            let mut chunk_offsets = vec![0u64; chunk_count];
            for i in 0usize..chunk_count {
                chunk_offsets[i] = if is64 {
                    rd64(moov, chunk_box.payload + 8 + 8 * i)
                } else {
                    rd32(moov, chunk_box.payload + 8 + 4 * i) as u64
                };
            }

            // --- stsc: 每块样本数 ---
            let stsc_box = stsc.unwrap();
            if stsc_box.payload_size < 8 {
                res.error = "bad stsc";
                return res;
            }
            let stsc_count = rd32(moov, stsc_box.payload + 4) as usize;
            if stsc_box.payload_size < 8 + 12u64 * stsc_count as u64 {
                res.error = "truncated stsc";
                return res;
            }
            let mut samples_per_chunk = vec![0u32; chunk_count];
            for e in 0usize..stsc_count {
                let first_chunk = rd32(moov, stsc_box.payload + 8 + 12 * e).max(1);
                let spc = rd32(moov, stsc_box.payload + 8 + 12 * e + 4);
                let last_chunk = if e + 1 < stsc_count {
                    rd32(moov, stsc_box.payload + 8 + 12 * (e + 1))
                } else {
                    chunk_count as u32 + 1
                };
                if last_chunk <= first_chunk {
                    res.error = "invalid stsc chunk order";
                    return res;
                }
                let last = (last_chunk - 1).min(chunk_count as u32);
                for ch in first_chunk..=last {
                    samples_per_chunk[ch as usize - 1] = spc;
                }
            }

            // --- 逐样本绝对文件偏移 ---
            let mut sample_abs = vec![0u64; sample_count];
            let mut sample_idx = 0usize;
            for c in 0usize..chunk_count {
                if sample_idx >= sample_count {
                    break;
                }
                let mut off = chunk_offsets[c];
                for _ in 0usize..samples_per_chunk[c] as usize {
                    if sample_idx >= sample_count {
                        break;
                    }
                    sample_abs[sample_idx] = off;
                    let Some(next) = off.checked_add(sizes[sample_idx] as u64) else {
                        res.error = "sample offset overflow";
                        return res;
                    };
                    if off < mdat_payload_file_offset
                        || next > mdat_payload_file_offset + mdat_payload_size
                    {
                        res.error = "sample lies outside mdat";
                        return res;
                    }
                    off = next;
                    sample_idx += 1;
                }
            }

            if sample_idx != sample_count {
                res.error = "incomplete sample table";
                return res;
            }
            if sample_abs
                .windows(2)
                .enumerate()
                .any(|(i, offsets)| offsets[0] + sizes[i] as u64 > offsets[1])
            {
                res.error = "sample offsets are not ordered";
                return res;
            }

            // --- senc: 逐样本 IV / subsample ---
            let senc = find_child(moov, stbl.payload, stbl.payload_size, "senc");
            res.samples = Vec::with_capacity(sample_count);
            for i in 0usize..sample_count {
                let mut s = SampleInfo {
                    mdat_rel_offset: sample_abs[i].wrapping_sub(mdat_payload_file_offset),
                    size: sizes[i],
                    iv: [0u8; 16],
                    has_subsamples: false,
                    subsamples: Vec::new(),
                };
                if iv_size == 0 && const_iv_size > 0 {
                    s.iv = const_iv;
                }
                res.samples.push(s);
            }

            if let Some(senc_box) = senc {
                if senc_box.payload_size < 8 {
                    res.error = "truncated senc";
                    return res;
                }
                let iv_len = iv_size as usize;
                if iv_len > 0 {
                    let mut offset = senc_box.payload + 8;
                    if senc_box.payload_size >= 8 {
                        let flags = rd32(moov, senc_box.payload) & 0x00ff_ffff;
                        let senc_count = rd32(moov, senc_box.payload + 4) as usize;
                        if senc_count != sample_count || flags & !2 != 0 {
                            res.error = "unsupported senc flags or sample count";
                            return res;
                        }
                        let n = senc_count.min(sample_count);
                        let use_sub = (flags & 0x0000_02) != 0;
                        let end = senc_box.payload + senc_box.payload_size as usize;
                        for i in 0usize..n {
                            if end - offset < iv_len {
                                res.error = "truncated senc IV";
                                return res;
                            }
                            res.samples[i].iv = [0u8; 16];
                            for k in 0usize..iv_len {
                                res.samples[i].iv[k] = moov[offset + k];
                            }
                            offset += iv_len;
                            if use_sub {
                                if end - offset < 2 {
                                    res.error = "truncated senc subsamples";
                                    return res;
                                }
                                let sub_count = rd16(moov, offset) as usize;
                                offset += 2;
                                res.samples[i].has_subsamples = true;
                                for _ in 0usize..sub_count {
                                    if end - offset < 6 {
                                        res.error = "truncated senc subsample";
                                        return res;
                                    }
                                    res.samples[i].subsamples.push(SubSample {
                                        clear_bytes: rd16(moov, offset) as u32,
                                        encrypted_bytes: rd32(moov, offset + 2),
                                    });
                                    offset += 6;
                                }
                                if res.samples[i]
                                    .subsamples
                                    .iter()
                                    .map(|s| s.clear_bytes as u64 + s.encrypted_bytes as u64)
                                    .sum::<u64>()
                                    > res.samples[i].size as u64
                                {
                                    res.error = "subsamples exceed sample size";
                                    return res;
                                }
                            }
                        }
                    }
                }
            } else if !(iv_size == 0 && const_iv_size > 0) {
                res.error = "senc not found (saiz/saio fallback not implemented)";
                return res;
            }

            // --- 重建明文 moov ---
            let mut ctx = RewriteCtx {
                out: Vec::new(),
                stco_refs: Vec::new(),
            };
            emit_box(moov, &moov_box, &mut ctx);

            // --- 明文头：ftyp + 重写 moov + mdat box 头 ---
            let mdat_box_size = mdat_payload_size + 8; // 32-bit mdat 头（音频 < 4GB）
            res.header_size = ftyp.len() as u64 + ctx.out.len() as u64 + 8;
            res.output_total_size = res.header_size + mdat_payload_size;

            // 修正 stco/co64：指向输出 mdat 的对应块。
            for r in &ctx.stco_refs {
                for i in 0usize..r.count as usize {
                    let slot = r.data_offset_in_out + i * (if r.is64 { 8 } else { 4 });
                    let old_off = if r.is64 {
                        rd64(&ctx.out[..], slot)
                    } else {
                        rd32(&ctx.out[..], slot) as u64
                    };
                    let Some(new_off) = old_off
                        .checked_sub(mdat_payload_file_offset)
                        .and_then(|relative| res.header_size.checked_add(relative))
                    else {
                        res.error = "invalid chunk offset";
                        return res;
                    };
                    if !r.is64 && new_off > u32::MAX as u64 {
                        res.error = "chunk offset exceeds stco capacity";
                        return res;
                    }
                    if r.is64 {
                        wr32(&mut ctx.out[..], slot, (new_off >> 32) as u32);
                        wr32(&mut ctx.out[..], slot + 4, new_off as u32);
                    } else {
                        wr32(&mut ctx.out[..], slot, new_off as u32);
                    }
                }
            }

            res.plaintext_header = Vec::with_capacity(res.header_size as usize);
            res.plaintext_header.extend_from_slice(ftyp);
            res.plaintext_header.extend_from_slice(&ctx.out[..]);
            append_u32(&mut res.plaintext_header, mdat_box_size as u32);
            res.plaintext_header.extend_from_slice(b"mdat");

            res.ok = true;
            return res;
        }
        res.error = "no encrypted audio track (stsd->enca) found";
        return res;
    }
    res.error = "invalid moov box";
    res
}

// Validate child bounds before the table parser and header rewriter index bytes.
fn valid_boxes(buf: &[u8], depth: usize) -> bool {
    if depth > 16 {
        return false;
    }
    let mut offset = 0;
    while offset < buf.len() {
        let Some((b, next)) = read_box(buf, offset) else {
            return false;
        };
        let payload = &buf[b.payload..next];
        let child = if is_container(&b.fourcc)
            || eq_fourcc(&b.fourcc, "sinf")
            || eq_fourcc(&b.fourcc, "schi")
        {
            Some(payload)
        } else if eq_fourcc(&b.fourcc, "stsd") {
            if payload.len() < 8 {
                return false;
            }
            Some(&payload[8..])
        } else if eq_fourcc(&b.fourcc, "enca") {
            if payload.len() < 28 {
                return false;
            }
            Some(&payload[audio_sample_entry_header_len(b.payload_size, payload)..])
        } else {
            None
        };
        if child.is_some_and(|bytes| !valid_boxes(bytes, depth + 1)) {
            return false;
        }
        if eq_fourcc(&b.fourcc, "stco") || eq_fourcc(&b.fourcc, "co64") {
            if payload.len() < 8 {
                return false;
            }
            let stride = if eq_fourcc(&b.fourcc, "co64") { 8 } else { 4 };
            if 8 + rd32(payload, 4) as u64 * stride > payload.len() as u64 {
                return false;
            }
        }
        offset = next;
    }
    true
}

// ---------------------------------------------------------------------------
// CencDecoder（自 native/ence/src/cenc_decoder.cpp）
// ---------------------------------------------------------------------------

/// 16 字节大端计数器原地加 [add]。
fn incr_counter(c: &mut [u8; 16], add: u64) {
    let mut carry = 0u32;
    let mut remaining = add;
    for i in (0..16).rev() {
        let sum = c[i] as u64 + (remaining & 0xff) + carry as u64;
        c[i] = (sum & 0xff) as u8;
        carry = (sum >> 8) as u32;
        remaining >>= 8;
        if remaining == 0 && carry == 0 {
            break;
        }
    }
}

/// 把 [out] 与 AES-CTR 密钥流异或。iv 是 16 字节计数器种子，
/// ks_offset 是该样本内密钥流字节偏移。
fn ctr_xor(aes: &Aes128, iv: &[u8; 16], ks_offset: u64, out: &mut [u8]) {
    let block_idx = ks_offset / 16;
    let intra = (ks_offset % 16) as usize;

    let mut counter = *iv;
    incr_counter(&mut counter, block_idx);

    let mut ks = [0u8; 16];
    aes.encrypt_block(&counter, &mut ks);
    let mut ks_pos = intra;

    for i in 0usize..out.len() {
        if ks_pos == 16 {
            incr_counter(&mut counter, 1);
            aes.encrypt_block(&counter, &mut ks);
            ks_pos = 0;
        }
        out[i] ^= ks[ks_pos];
        ks_pos += 1;
    }
}

/// 解密某个样本内的 [from_within, to_within) 区域。
fn decrypt_sample_region(
    aes: &Aes128,
    s: &SampleInfo,
    from_within: u64,
    to_within: u64,
    out: &mut [u8],
) {
    if !s.has_subsamples {
        ctr_xor(
            aes,
            &s.iv,
            from_within,
            &mut out[..(to_within - from_within) as usize],
        );
        return;
    }
    // 子样本布局：clear / encrypted 交替，只有加密字节消耗密钥流。
    let mut pos = 0u64;
    let mut ks_offset = 0u64;
    for sub in &s.subsamples {
        pos += sub.clear_bytes as u64;
        let enc_start = pos;
        let enc_end = pos + sub.encrypted_bytes as u64;
        let a = from_within.max(enc_start);
        let b = to_within.min(enc_end);
        if a < b {
            ctr_xor(
                aes,
                &s.iv,
                ks_offset + (a - enc_start),
                &mut out[(a - from_within) as usize..(b - from_within) as usize],
            );
        }
        ks_offset += sub.encrypted_bytes as u64;
        pos = enc_end;
        if pos >= to_within {
            break;
        }
    }
}

/// 流式解密器：`decrypt` 是无状态纯函数，可任意偏移 / 并发调用。
pub struct CencDecoder {
    samples: Vec<SampleInfo>,
    aes: Aes128,
    header: Vec<u8>,
    header_size: u64,
    mdat_payload_size: u64,
    output_total_size: u64,
    ok: bool,
    error: &'static str,
}

impl CencDecoder {
    pub fn new(
        ftyp: &[u8],
        moov: &[u8],
        cek: &[u8; 16],
        mdat_payload_file_offset: u64,
        mdat_payload_size: u64,
    ) -> Self {
        let parsed =
            parse_and_rewrite(ftyp, moov, mdat_payload_file_offset, mdat_payload_size, cek);
        Self {
            samples: parsed.samples,
            aes: Aes128::new(cek),
            header: parsed.plaintext_header,
            header_size: parsed.header_size,
            mdat_payload_size: parsed.mdat_payload_size,
            output_total_size: parsed.output_total_size,
            ok: parsed.ok,
            error: parsed.error,
        }
    }

    pub fn ok(&self) -> bool {
        self.ok
    }
    pub fn error(&self) -> &'static str {
        self.error
    }
    pub fn header(&self) -> &[u8] {
        &self.header
    }
    pub fn header_size(&self) -> u64 {
        self.header_size
    }
    pub fn output_total_size(&self) -> u64 {
        self.output_total_size
    }

    /// 原地解密 mdat 载荷 [mdat_rel_offset, mdat_rel_offset+len)（相对输出 mdat 的偏移）。
    pub fn decrypt(&self, mdat_rel_offset: u64, buf: &mut [u8]) {
        if !self.ok || buf.is_empty() {
            return;
        }
        let req_start = mdat_rel_offset;
        let req_end = mdat_rel_offset.saturating_add(buf.len() as u64);
        let samples = &self.samples;

        // 二分定位首个末端 > req_start 的样本。
        let mut lo = 0usize;
        let mut hi = samples.len();
        while lo < hi {
            let mid = (lo + hi) >> 1;
            if samples[mid].mdat_rel_offset + samples[mid].size as u64 <= req_start {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }

        for i in lo..samples.len() {
            let s = &samples[i];
            if s.mdat_rel_offset >= req_end {
                break;
            }
            let s_start = s.mdat_rel_offset;
            let s_end = s_start + s.size as u64;
            let a = req_start.max(s_start);
            let b = req_end.min(s_end);
            if a < b {
                decrypt_sample_region(
                    &self.aes,
                    s,
                    a - s_start,
                    b - s_start,
                    &mut buf[(a - req_start) as usize..(b - req_start) as usize],
                );
            }
        }
    }
}

/// 便于代理层一次性取走解码摘要。
pub struct CencInfo {
    pub ok: bool,
    pub error: &'static str,
    pub header_size: u64,
    pub mdat_payload_size: u64,
    pub output_total_size: u64,
}

impl CencDecoder {
    pub fn info(&self) -> CencInfo {
        CencInfo {
            ok: self.ok,
            error: self.error,
            header_size: self.header_size,
            mdat_payload_size: self.mdat_payload_size,
            output_total_size: self.output_total_size,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aes_known_answer() {
        // NIST FIPS-197 Appendix B：key 000102..0f, block 001122..ff
        let key: [u8; 16] = [
            0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d,
            0x0e, 0x0f,
        ];
        let input: [u8; 16] = [
            0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
            0xee, 0xff,
        ];
        let expected: [u8; 16] = [
            0x69, 0xc4, 0xe0, 0xd8, 0x6a, 0x7b, 0x04, 0x30, 0xd8, 0xcd, 0xb7, 0x80, 0x70, 0xb4,
            0xc5, 0x5a,
        ];
        let mut out = [0u8; 16];
        Aes128::new(&key).encrypt_block(&input, &mut out);
        assert_eq!(out, expected);
    }

    #[test]
    fn counter_incr_simple() {
        let mut c = [0u8; 16];
        incr_counter(&mut c, 1);
        assert_eq!(c[15], 1);
        incr_counter(&mut c, 255);
        assert_eq!(c[14], 1);
        assert_eq!(c[15], 0);
    }
}
