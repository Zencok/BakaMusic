//! Pure-Rust local audio scanner and metadata reader (replaces legacy C++ taglib.node).

use lofty::{
    file::{AudioFile, TaggedFileExt},
    probe::Probe,
    tag::Accessor,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};
use thiserror::Error;
use walkdir::WalkDir;

const SUPPORTED_EXTENSIONS: &[&str] = &[
    "mp3", "flac", "m4a", "mp4", "aac", "ogg", "opus", "wav", "ape", "wv", "aiff", "aif", "dsf",
    "dff",
];

#[derive(Debug, Error)]
pub enum LocalMusicError {
    #[error("directory does not exist: {0}")]
    MissingDirectory(PathBuf),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, LocalMusicError>;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalTrackMeta {
    pub id: String,
    pub platform: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: f64,
    pub local_path: String,
    pub file_size: u64,
    pub modified_ms: i64,
    pub sample_rate: Option<u32>,
    pub bitrate: Option<u32>,
    pub bit_depth: Option<u32>,
    pub extension: String,
}

fn is_supported_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .is_some_and(|ext| SUPPORTED_EXTENSIONS.contains(&ext.as_str()))
}

fn stable_local_id(path: &Path) -> String {
    let normalized = path.to_string_lossy().replace('\\', "/");
    let digest = Sha256::digest(normalized.as_bytes());
    let hex: String = digest.iter().take(12).map(|b| format!("{b:02x}")).collect();
    format!("local:{hex}")
}

fn dsd_tag(path: &Path, metadata: &baka_dsd::DsdMetadata) -> Option<id3::Tag> {
    const LIMIT: u64 = 1024 * 1024;
    let bytes = if let Some(bytes) = &metadata.id3_bytes {
        bytes.clone()
    } else {
        let mut file = std::fs::File::open(path).ok()?;
        file.seek(SeekFrom::Start(metadata.id3_offset?)).ok()?;
        let mut bytes = Vec::new();
        file.take(LIMIT).read_to_end(&mut bytes).ok()?;
        bytes
    };
    if bytes.len() < 10 || &bytes[..3] != b"ID3" || bytes[6..10].iter().any(|b| b & 0x80 != 0) {
        return None;
    }
    let size = bytes[6..10]
        .iter()
        .fold(0usize, |size, b| (size << 7) | *b as usize);
    if size + 10 > bytes.len() || size + 10 > LIMIT as usize {
        return None;
    }
    id3::Tag::read_from2(std::io::Cursor::new(bytes)).ok()
}

pub fn probe_audio_file(path: &Path) -> Option<LocalTrackMeta> {
    if !path.is_file() || !is_supported_audio(path) {
        return None;
    }
    let metadata = std::fs::metadata(path).ok()?;
    let modified_ms = metadata
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);

    let fallback_title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Unknown Track")
        .to_owned();
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    let mut title = fallback_title;
    let mut artist = String::from("未知歌手");
    let mut album = String::new();
    let mut duration = 0.0;
    let mut sample_rate = None;
    let mut bitrate = None;
    let mut bit_depth = None;

    if matches!(extension.as_str(), "dsf" | "dff")
        && let Ok(dsd) = baka_dsd::probe_dsd_file(path)
    {
        duration = dsd.duration_secs;
        sample_rate = Some(dsd.dsd_rate);
        bitrate = Some((dsd.dsd_rate / 1000) * u32::from(dsd.channels));
        bit_depth = Some(1);
        if let Some(tag) = dsd_tag(path, &dsd) {
            use id3::TagLike;
            if let Some(value) = tag.title().map(str::trim).filter(|value| !value.is_empty()) {
                title = value.to_owned();
            }
            if let Some(value) = tag
                .artist()
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                artist = value.to_owned();
            }
            if let Some(value) = tag.album().map(str::trim).filter(|value| !value.is_empty()) {
                album = value.to_owned();
            }
        }
    }

    if let Ok(reader) = Probe::open(path)
        && let Ok(tagged) = reader.read()
    {
        let props = tagged.properties();
        if bit_depth.is_none() {
            bit_depth = props.bit_depth().map(u32::from);
        }
        if duration <= 0.0 {
            duration = props.duration().as_secs_f64();
        }
        if sample_rate.is_none() {
            sample_rate = props.sample_rate();
        }
        if bitrate.is_none() {
            bitrate = props.audio_bitrate();
        }

        if let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) {
            if let Some(t) = tag.title() {
                let trimmed = t.trim();
                if !trimmed.is_empty() {
                    title = trimmed.to_owned();
                }
            }
            if let Some(a) = tag.artist() {
                let trimmed = a.trim();
                if !trimmed.is_empty() {
                    artist = trimmed.to_owned();
                }
            }
            if let Some(al) = tag.album() {
                let trimmed = al.trim();
                if !trimmed.is_empty() {
                    album = trimmed.to_owned();
                }
            }
        }
    }

    Some(LocalTrackMeta {
        id: stable_local_id(path),
        platform: "local".into(),
        title,
        artist,
        album,
        duration,
        local_path: path.to_string_lossy().into_owned(),
        file_size: metadata.len(),
        modified_ms,
        sample_rate,
        bitrate,
        bit_depth,
        extension,
    })
}

pub fn scan_directory(dir: &Path, max_files: usize) -> Result<Vec<LocalTrackMeta>> {
    if !dir.is_dir() {
        return Err(LocalMusicError::MissingDirectory(dir.to_path_buf()));
    }
    let mut items = Vec::new();
    for entry in WalkDir::new(dir)
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        if items.len() >= max_files {
            break;
        }
        let path = entry.path();
        if let Some(meta) = probe_audio_file(path) {
            items.push(meta);
        }
    }
    items.sort_by(|a, b| a.local_path.cmp(&b.local_path));
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_dsf_and_dff_properties_and_embedded_id3() {
        use id3::TagLike;
        let mut tag = id3::Tag::new();
        tag.set_title("DSD title");
        tag.set_artist("DSD artist");
        tag.set_album("DSD album");
        let mut bytes = Vec::new();
        tag.write_to(&mut bytes, id3::Version::Id3v24).unwrap();
        let channels = vec![vec![0x69; 8192], vec![0x69; 8192]];
        let dir = tempfile::tempdir().unwrap();
        for (extension, media) in [
            (
                "dsf",
                dsd_file::dsf::build_dsf(2_822_400, &channels, Some(&bytes)),
            ),
            (
                "dff",
                dsd_file::dff::build_dff(2_822_400, &channels, Some(&bytes)),
            ),
        ] {
            let path = dir.path().join(format!("track.{extension}"));
            std::fs::write(&path, media).unwrap();
            let meta = probe_audio_file(&path).unwrap();
            assert_eq!(
                (
                    meta.title.as_str(),
                    meta.artist.as_str(),
                    meta.album.as_str()
                ),
                ("DSD title", "DSD artist", "DSD album")
            );
            assert_eq!(meta.sample_rate, Some(2_822_400));
            assert_eq!(meta.bit_depth, Some(1));
            assert!(meta.duration > 0.02);
        }
    }

    #[test]
    fn scans_supported_audio_files_and_ignores_others() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("song.mp3"), b"not-a-real-mp3").unwrap();
        std::fs::write(dir.path().join("notes.txt"), b"ignore me").unwrap();

        let tracks = scan_directory(dir.path(), 100).unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].title, "song");
        assert_eq!(tracks[0].platform, "local");
        assert_eq!(tracks[0].extension, "mp3");
    }
}
