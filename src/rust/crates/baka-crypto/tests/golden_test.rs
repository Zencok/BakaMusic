//! 黄金向量回归：baka-crypto 必须逐字节复现参考 `qmc2.node` / `ence.node`
//! 的输出。向量文件由 `scripts/gen-crypto-vectors.cjs` 生成（放在 tests/ 下，
//! 与 Rust 同级的 vectors.json，运行时经 MANIFEST_DIR 读取）。

use baka_crypto::{CencDecoder, Qmc2Decoder, decrypt_ekey};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EKeyVec {
    input: String,
    out: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Qmc2Vec {
    key: String,
    key_hex: String,
    off: u64,
    len: u64,
    cipher: String,
    out: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CencRegion {
    rel: u64,
    len: u64,
    cipher: String,
    out: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CencInfoVec {
    ok: bool,
    error: String,
    header_size: u64,
    mdat_payload_size: u64,
    output_total_size: u64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CencVec {
    seed: u64,
    cek: String,
    ftyp: String,
    moov: String,
    mdat_payload_offset: u64,
    mdat_payload_size: u64,
    info: CencInfoVec,
    header: String,
    decrypt_regions: Vec<CencRegion>,
}

#[derive(Debug, Deserialize)]
struct Vectors {
    ekey: Vec<EKeyVec>,
    qmc2: Vec<Qmc2Vec>,
    cenc: Vec<CencVec>,
}

const MANIFEST_DIR: &str = env!("CARGO_MANIFEST_DIR");

fn load_vectors() -> Vectors {
    let path = format!("{MANIFEST_DIR}/tests/vectors.json");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read vectors.json at {path}: {e}"));
    serde_json::from_str(&text).unwrap()
}

fn hex(s: &str) -> Vec<u8> {
    assert!(s.len().is_multiple_of(2), "odd hex length: {}", s.len());
    let mut out = Vec::with_capacity(s.len() / 2);
    for i in (0..s.len()).step_by(2) {
        out.push(u8::from_str_radix(&s[i..i + 2], 16).unwrap());
    }
    out
}

fn hex_str(bytes: &[u8]) -> String {
    let mut s = String::new();
    for b in bytes {
        s.push_str(&format!("{:02x}", *b));
    }
    s
}

#[test]
fn ekey_vectors() {
    let parsed = load_vectors();
    assert!(
        parsed
            .ekey
            .iter()
            .any(|v| v.out.is_some() && v.input.starts_with("UVFNdXNpYyBFbmNWMixLZXk6")),
        "missing valid V2 coverage"
    );
    assert!(
        parsed
            .ekey
            .iter()
            .any(|v| v.out.is_some() && !v.input.starts_with("UVFNdXNpYyBFbmNWMixLZXk6")),
        "missing valid V1 coverage"
    );
    for (i, vec) in parsed.ekey.into_iter().enumerate() {
        let result = decrypt_ekey(&vec.input);
        match (result, vec.out) {
            (None, None) => {}
            (None, Some(expected)) => {
                panic!("ekey[{i}] returned None but reference gave {expected}");
            }
            (Some(bytes), None) => {
                panic!(
                    "ekey[{i}] gave {} but reference returned null",
                    hex_str(&bytes)
                );
            }
            (Some(bytes), Some(expected)) => {
                let actual = hex_str(&bytes);
                assert_eq!(
                    actual,
                    expected,
                    "ekey[{i}] mismatch; input head: {}",
                    &vec.input[..vec.input.len().min(16)],
                );
            }
        }
    }
}

#[test]
fn qmc2_stream_vectors() {
    let parsed = load_vectors();
    for (i, vec) in parsed.qmc2.into_iter().enumerate() {
        let key = hex(&vec.key_hex);
        let decoder = Qmc2Decoder::new(&key);
        let mut buf = hex(&vec.cipher);
        assert_eq!(buf.len() as u64, vec.len, "qmc2[{i}] cipher length");
        decoder.decrypt(vec.off as usize, &mut buf);
        let actual = hex_str(&buf);
        assert_eq!(
            actual, vec.out,
            "qmc2[{i}] key={} off={} len={} mismatch",
            vec.key, vec.off, vec.len,
        );
        for chunk_size in [1, 17, 127, 513] {
            let mut split = hex(&vec.cipher);
            for (index, chunk) in split.chunks_mut(chunk_size).enumerate() {
                decoder.decrypt(vec.off as usize + index * chunk_size, chunk);
            }
            assert_eq!(
                hex_str(&split),
                vec.out,
                "qmc2[{i}] chunk_size={chunk_size}"
            );
        }
    }
}

#[test]
fn cenc_vectors() {
    let parsed = load_vectors();
    for (i, vec) in parsed.cenc.into_iter().enumerate() {
        let ftyp = hex(&vec.ftyp);
        let moov = hex(&vec.moov);
        let cek = hex(&vec.cek);
        assert_eq!(cek.len(), 16, "cenc[{i}] cek must be 16 bytes");
        let cek_arr: [u8; 16] = cek.try_into().unwrap();
        let dec = CencDecoder::new(
            &ftyp,
            &moov,
            &cek_arr,
            vec.mdat_payload_offset,
            vec.mdat_payload_size,
        );
        let info = dec.info();
        assert_eq!(
            info.ok,
            vec.info.ok,
            "cenc[{i}] ok mismatch: {}",
            dec.error()
        );
        assert_eq!(
            info.error, vec.info.error,
            "cenc[{i}] seed={} error",
            vec.seed
        );
        assert_eq!(
            info.header_size, vec.info.header_size,
            "cenc[{i}] headerSize"
        );
        assert_eq!(
            info.mdat_payload_size, vec.info.mdat_payload_size,
            "cenc[{i}] mdatPayloadSize",
        );
        assert_eq!(
            info.output_total_size, vec.info.output_total_size,
            "cenc[{i}] outputTotalSize",
        );
        assert_eq!(
            hex_str(dec.header()),
            vec.header,
            "cenc[{i}] plaintext header"
        );

        for region in &vec.decrypt_regions {
            let mut cipher = hex(&region.cipher);
            dec.decrypt(region.rel, &mut cipher);
            let actual = hex_str(&cipher);
            assert_eq!(
                actual, region.out,
                "cenc[{i}] decrypt rel={} len={} mismatch",
                region.rel, region.len,
            );
            for chunk_size in [1, 17, 127] {
                let mut split = hex(&region.cipher);
                for (index, chunk) in split.chunks_mut(chunk_size).enumerate() {
                    dec.decrypt(region.rel + (index * chunk_size) as u64, chunk);
                }
                assert_eq!(hex_str(&split), region.out, "cenc[{i}] split={chunk_size}");
            }
        }
    }
}

#[test]
fn malformed_cenc_layouts_do_not_panic() {
    let fixture = load_vectors().cenc.remove(0);
    let moov = hex(&fixture.moov);
    let ftyp = hex(&fixture.ftyp);
    let key = hex(&fixture.cek).try_into().unwrap();
    for end in 0..moov.len() {
        let decoder = CencDecoder::new(
            &ftyp,
            &moov[..end],
            &key,
            fixture.mdat_payload_offset,
            fixture.mdat_payload_size,
        );
        assert!(!decoder.ok(), "truncation at {end}");
    }
    for index in 0..moov.len() {
        for byte in [0, 0xff] {
            let mut damaged = moov.clone();
            damaged[index] = byte;
            let decoder = CencDecoder::new(
                &ftyp,
                &damaged,
                &key,
                fixture.mdat_payload_offset,
                fixture.mdat_payload_size,
            );
            decoder.decrypt(0, &mut [0u8; 32]);
        }
    }
}
