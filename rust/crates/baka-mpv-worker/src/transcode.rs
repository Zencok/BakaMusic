//! Pure-Rust MP4/ISOBMFF `stsd` audio codec probe and download transcode policy.

use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

const MP4_EXTENSIONS: &[&str] = &["mp4", "m4a", "m4b", "m4r"];
const PRESERVED_CODECS: &[&str] = &[
    "ac4", "ac3", "eac3", "eac3_core", "truehd", "mlp", "dts", "dtshd", "dts_hd",
];
const LOSSLESS_CODECS: &[&str] = &["flac", "alac", "wavpack", "tta", "ape", "monkeys audio"];

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscodeOptions {
    pub mode: String,
    #[serde(default = "default_bitrate")]
    pub mp3_bitrate: String,
    #[serde(default = "default_true")]
    pub delete_source: bool,
}

fn default_bitrate() -> String {
    "v0".into()
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscodeResult {
    pub file_path: String,
    pub transcoded: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codec_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscodeTarget {
    pub format: &'static str,
    pub extension: &'static str,
    pub encoder: &'static str,
    pub encoder_options: String,
    pub lossless: bool,
}

pub fn is_mp4_family_container(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .is_some_and(|ext| MP4_EXTENSIONS.contains(&ext.as_str()))
}

pub fn resolve_transcode_target(
    path: &Path,
    codec_name: Option<&str>,
    options: &TranscodeOptions,
) -> Option<TranscodeTarget> {
    if options.mode != "auto" || !is_mp4_family_container(path) {
        return None;
    }
    let codec = codec_name?.trim().to_ascii_lowercase();
    if codec.is_empty() || PRESERVED_CODECS.contains(&codec.as_str()) {
        return None;
    }
    if LOSSLESS_CODECS.contains(&codec.as_str()) || codec.starts_with("pcm_") {
        return Some(TranscodeTarget {
            format: "flac",
            extension: "flac",
            encoder: "flac",
            encoder_options: String::new(),
            lossless: true,
        });
    }
    let bitrate_opt = match options.mp3_bitrate.as_str() {
        "192k" => "b=192k",
        "256k" => "b=256k",
        "320k" => "b=320k",
        _ => "q=0",
    };
    Some(TranscodeTarget {
        format: "mp3",
        extension: "mp3",
        encoder: "libmp3lame",
        encoder_options: bitrate_opt.to_owned(),
        lossless: false,
    })
}

fn map_fourcc_to_codec(fourcc: &[u8; 4]) -> Option<&'static str> {
    match fourcc {
        b"fLaC" => Some("flac"),
        b"alac" => Some("alac"),
        b"ac-4" | b"dac4" => Some("ac4"),
        b"ec-3" => Some("eac3"),
        b"ac-3" => Some("ac3"),
        b"mlpa" => Some("truehd"),
        b"dtsc" | b"dtsh" | b"dtsl" | b"dtse" => Some("dts"),
        b"mp4a" => Some("aac"),
        b"Opus" => Some("opus"),
        b".mp3" => Some("mp3"),
        b"lpcm" | b"twos" | b"sowt" | b"in24" | b"in32" | b"fl32" | b"fl64" => Some("pcm_s16le"),
        _ => None,
    }
}

fn scan_mp4_boxes(file: &mut File, start: u64, end: u64, depth: u8) -> Option<String> {
    if depth > 8 || start + 8 > end {
        return None;
    }
    let mut pos = start;
    let mut hdr = [0u8; 8];
    let mut ext = [0u8; 8];

    while pos + 8 <= end {
        file.seek(SeekFrom::Start(pos)).ok()?;
        file.read_exact(&mut hdr).ok()?;
        let size32 = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as u64;
        let box_type = [hdr[4], hdr[5], hdr[6], hdr[7]];

        let (box_size, header_len) = if size32 == 1 {
            if pos + 16 > end {
                break;
            }
            file.read_exact(&mut ext).ok()?;
            let s64 = u64::from_be_bytes(ext);
            (s64, 16u64)
        } else if size32 == 0 {
            (end - pos, 8u64)
        } else {
            (size32, 8u64)
        };

        if box_size < header_len || pos + box_size > end {
            break;
        }
        let body_start = pos + header_len;
        let body_end = pos + box_size;

        if &box_type == b"stsd" {
            // FullBox: 4 bytes version/flags + 4 bytes entry_count
            if body_start + 16 <= body_end {
                file.seek(SeekFrom::Start(body_start + 4)).ok()?;
                let mut count_buf = [0u8; 4];
                file.read_exact(&mut count_buf).ok()?;
                let entry_count = u32::from_be_bytes(count_buf).min(16);
                let mut entry_pos = body_start + 8;
                for _ in 0..entry_count {
                    if entry_pos + 8 > body_end {
                        break;
                    }
                    file.seek(SeekFrom::Start(entry_pos)).ok()?;
                    file.read_exact(&mut hdr).ok()?;
                    let entry_size = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as u64;
                    let fourcc = [hdr[4], hdr[5], hdr[6], hdr[7]];
                    if let Some(codec) = map_fourcc_to_codec(&fourcc) {
                        return Some(codec.to_owned());
                    }
                    if entry_size < 8 {
                        break;
                    }
                    entry_pos = entry_pos.saturating_add(entry_size);
                }
            }
        } else if matches!(
            &box_type,
            b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" | b"edts"
        ) {
            if let Some(found) = scan_mp4_boxes(file, body_start, body_end, depth + 1) {
                return Some(found);
            }
        }

        pos = body_end;
    }
    None
}

/// Fast pure-Rust probe of the primary audio codec inside an MP4/M4A container.
pub fn probe_mp4_audio_codec(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len < 16 {
        return None;
    }
    scan_mp4_boxes(&mut file, 0, len, 0)
}

pub fn build_output_path(input: &Path, new_ext: &str) -> PathBuf {
    input.with_extension(new_ext)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn mp4_box(fourcc: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let size = (8 + body.len()) as u32;
        let mut out = Vec::with_capacity(size as usize);
        out.extend_from_slice(&size.to_be_bytes());
        out.extend_from_slice(fourcc);
        out.extend_from_slice(body);
        out
    }

    fn build_minimal_mp4_with_codec(sample_fourcc: &[u8; 4]) -> Vec<u8> {
        let sample_entry = mp4_box(sample_fourcc, &[0u8; 16]);
        let mut stsd_body = vec![0u8; 4]; // version/flags
        stsd_body.extend_from_slice(&1u32.to_be_bytes());
        stsd_body.extend_from_slice(&sample_entry);
        let stsd = mp4_box(b"stsd", &stsd_body);
        let stbl = mp4_box(b"stbl", &stsd);
        let minf = mp4_box(b"minf", &stbl);
        let mdia = mp4_box(b"mdia", &minf);
        let trak = mp4_box(b"trak", &mdia);
        let moov = mp4_box(b"moov", &trak);
        let ftyp = mp4_box(b"ftyp", b"M4A \x00\x00\x00\x00M4A isom");
        let mut out = ftyp;
        out.extend_from_slice(&moov);
        out
    }

    #[test]
    fn probes_mp4_codecs_and_enforces_transcode_policy() {
        let tmp = std::env::temp_dir().join(format!("baka-mp4-probe-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp);

        let auto_v0 = TranscodeOptions {
            mode: "auto".into(),
            mp3_bitrate: "v0".into(),
            delete_source: true,
        };

        for (fourcc, expected_codec, expected_fmt) in [
            (b"fLaC", "flac", Some("flac")),
            (b"alac", "alac", Some("flac")),
            (b"mp4a", "aac", Some("mp3")),
            (b"ac-4", "ac4", None),
            (b"ec-3", "eac3", None),
        ] {
            let p = tmp.join(format!("sample_{}.m4a", expected_codec));
            let mut f = File::create(&p).unwrap();
            f.write_all(&build_minimal_mp4_with_codec(fourcc)).unwrap();
            drop(f);

            let probed = probe_mp4_audio_codec(&p);
            assert_eq!(probed.as_deref(), Some(expected_codec));

            let target = resolve_transcode_target(&p, probed.as_deref(), &auto_v0);
            assert_eq!(target.as_ref().map(|t| t.format), expected_fmt);
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
