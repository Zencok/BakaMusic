//! Pure-Rust local audio scanner and metadata reader (replaces legacy C++ taglib.node).

use lofty::{
    file::{AudioFile, TaggedFileExt},
    probe::Probe,
    tag::Accessor,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};
use thiserror::Error;
use walkdir::WalkDir;

const SUPPORTED_EXTENSIONS: &[&str] = &[
    "mp3", "flac", "m4a", "mp4", "aac", "ogg", "opus", "wav", "ape", "wv", "aiff", "aif",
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

    if let Ok(reader) = Probe::open(path) {
        if let Ok(tagged) = reader.read() {
            let props = tagged.properties();
            duration = props.duration().as_secs_f64();
            sample_rate = props.sample_rate();
            bitrate = props.audio_bitrate();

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
