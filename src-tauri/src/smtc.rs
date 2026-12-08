//! Native OS system media controls (Windows SMTC / macOS NowPlaying / Linux MPRIS).
//!
//! Powered by pure-Rust `souvlaki`:
//! - Handles Play/Pause/Toggle/Stop/Next/Previous/SetPosition/Seek/SeekBy/SetVolume/Raise/Quit
//! - Caches remote (anti-hotlink safe) and local-track embedded artwork into local files
//!   so Windows SMTC, macOS NowPlaying, and Linux MPRIS reliably display cover art.

use crate::downloader::build_http_client;
use lofty::prelude::TaggedFileExt as _;
use serde_json::json;
use sha2::{Digest, Sha256};
use souvlaki::{
    MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig,
    SeekDirection,
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

const BUS_COMMAND_EVENT: &str = "baka://bus/command";
const DEFAULT_SEEK_STEP_SECS: f64 = 10.0;

#[derive(Debug, Clone, Default)]
struct CachedTrackMeta {
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    cover_url: Option<String>,
    duration_secs: Option<f64>,
}

pub struct MediaControlsBridge {
    controls: Mutex<Option<MediaControls>>,
    last_meta: Mutex<CachedTrackMeta>,
    last_progress: Arc<Mutex<f64>>,
    cover_generation: AtomicU64,
}

impl Default for MediaControlsBridge {
    fn default() -> Self {
        Self {
            controls: Mutex::new(None),
            last_meta: Mutex::new(CachedTrackMeta::default()),
            last_progress: Arc::new(Mutex::new(0.0)),
            cover_generation: AtomicU64::new(0),
        }
    }
}

fn path_to_souvlaki_file_url(path: &Path) -> String {
    // souvlaki on Windows trims "file://" and passes directly to StorageFile::GetFileFromPathAsync;
    // on Unix, absolute paths start with "/", so "file://" + "/a/b" == "file:///a/b".
    format!("file://{}", path.display())
}

fn detect_image_ext(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0x89, 0x50, 0x4e, 0x47]) {
        "png"
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        "webp"
    } else if bytes.starts_with(b"GIF8") {
        "gif"
    } else {
        "jpg"
    }
}

fn cache_cover_bytes(cache_dir: &Path, key: &str, bytes: &[u8]) -> Option<PathBuf> {
    if bytes.is_empty() || bytes.len() > 10 * 1024 * 1024 {
        return None;
    }
    let dir = cache_dir.join("smtc-cover");
    fs::create_dir_all(&dir).ok()?;
    let hash = format!("{:x}", Sha256::digest(key.as_bytes()));
    let ext = detect_image_ext(bytes);
    let target = dir.join(format!("{hash}.{ext}"));
    if !target.is_file() {
        let _ = fs::write(&target, bytes);
        prune_cover_cache(&dir, 32);
    }
    Some(target)
}

fn prune_cover_cache(dir: &Path, max_files: usize) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(PathBuf, std::time::SystemTime)> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if !p.is_file() {
                return None;
            }
            let modified = e.metadata().ok()?.modified().ok()?;
            Some((p, modified))
        })
        .collect();
    if files.len() <= max_files {
        return;
    }
    files.sort_by_key(|(_, mtime)| *mtime);
    let remove_count = files.len() - max_files;
    for (p, _) in files.into_iter().take(remove_count) {
        let _ = fs::remove_file(p);
    }
}

fn extract_embedded_cover_bytes(local_path: &Path) -> Option<Vec<u8>> {
    let tagged = lofty::read_from_path(local_path).ok()?;
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag())?;
    let pic = tag.pictures().first()?;
    let data = pic.data();
    if data.is_empty() {
        None
    } else {
        Some(data.to_vec())
    }
}

impl MediaControlsBridge {
    pub fn attach(&self, app: AppHandle, main_window: &WebviewWindow) {
        #[cfg(target_os = "windows")]
        let hwnd = main_window
            .hwnd()
            .ok()
            .map(|h| h.0 as *mut std::ffi::c_void);
        #[cfg(not(target_os = "windows"))]
        let hwnd: Option<*mut std::ffi::c_void> = {
            let _ = main_window;
            None
        };

        let config = PlatformConfig {
            dbus_name: "bakamusic",
            display_name: "BakaMusic",
            hwnd,
        };

        let Ok(mut controls) = MediaControls::new(config) else {
            return;
        };

        let progress_ref = self.last_progress.clone();
        let attach_result = controls.attach(move |event: MediaControlEvent| match event {
            MediaControlEvent::Toggle => {
                let _ = app.emit(BUS_COMMAND_EVENT, json!({ "command": "TogglePlayerState" }));
            }
            MediaControlEvent::Play => {
                let _ = app.emit(BUS_COMMAND_EVENT, json!({ "command": "ResumePlayback" }));
            }
            MediaControlEvent::Pause | MediaControlEvent::Stop => {
                let _ = app.emit(BUS_COMMAND_EVENT, json!({ "command": "PausePlayback" }));
            }
            MediaControlEvent::Next => {
                let _ = app.emit(BUS_COMMAND_EVENT, json!({ "command": "SkipToNext" }));
            }
            MediaControlEvent::Previous => {
                let _ = app.emit(BUS_COMMAND_EVENT, json!({ "command": "SkipToPrevious" }));
            }
            MediaControlEvent::SetPosition(MediaPosition(pos)) => {
                let secs = pos.as_secs_f64();
                *progress_ref.lock().unwrap_or_else(|p| p.into_inner()) = secs;
                let _ = app.emit(
                    BUS_COMMAND_EVENT,
                    json!({ "command": "SeekPlayback", "data": secs }),
                );
            }
            MediaControlEvent::Seek(direction) => {
                let cur = *progress_ref.lock().unwrap_or_else(|p| p.into_inner());
                let next = match direction {
                    SeekDirection::Forward => cur + DEFAULT_SEEK_STEP_SECS,
                    SeekDirection::Backward => (cur - DEFAULT_SEEK_STEP_SECS).max(0.0),
                };
                *progress_ref.lock().unwrap_or_else(|p| p.into_inner()) = next;
                let _ = app.emit(
                    BUS_COMMAND_EVENT,
                    json!({ "command": "SeekPlayback", "data": next }),
                );
            }
            MediaControlEvent::SeekBy(direction, delta) => {
                let cur = *progress_ref.lock().unwrap_or_else(|p| p.into_inner());
                let step = delta.as_secs_f64();
                let next = match direction {
                    SeekDirection::Forward => cur + step,
                    SeekDirection::Backward => (cur - step).max(0.0),
                };
                *progress_ref.lock().unwrap_or_else(|p| p.into_inner()) = next;
                let _ = app.emit(
                    BUS_COMMAND_EVENT,
                    json!({ "command": "SeekPlayback", "data": next }),
                );
            }
            MediaControlEvent::SetVolume(vol) => {
                let clamped = vol.clamp(0.0, 1.0);
                let _ = app.emit(
                    BUS_COMMAND_EVENT,
                    json!({ "command": "SetPlaybackVolume", "data": clamped }),
                );
                #[cfg(all(unix, not(target_os = "macos")))]
                {
                    let state = app.state::<crate::state::AppState>();
                    state.smtc.set_mpris_volume(clamped);
                }
            }
            MediaControlEvent::Raise => {
                if let Some(win) = app.get_webview_window("main") {
                    let _ = win.show();
                    let _ = win.unminimize();
                    let _ = win.set_focus();
                }
            }
            MediaControlEvent::Quit => {
                app.exit(0);
            }
            MediaControlEvent::OpenUri(uri) => {
                let trimmed = uri.trim();
                if !trimmed.is_empty() {
                    let _ = app.emit("baka://app/open-file", json!({ "path": trimmed }));
                }
            }
        });

        if attach_result.is_ok() {
            *self.controls.lock().unwrap_or_else(|p| p.into_inner()) = Some(controls);
        }
    }

    pub fn set_metadata(
        &self,
        title: Option<&str>,
        artist: Option<&str>,
        album: Option<&str>,
        cover_url: Option<&str>,
        duration_secs: Option<f64>,
    ) {
        let meta = {
            let mut cached = self.last_meta.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(t) = title {
                cached.title = Some(t.to_owned());
            }
            if let Some(a) = artist {
                cached.artist = Some(a.to_owned());
            }
            if let Some(al) = album {
                cached.album = Some(al.to_owned());
            }
            if let Some(c) = cover_url {
                cached.cover_url = (!c.trim().is_empty()).then(|| c.to_owned());
            } else if title.is_some() {
                cached.cover_url = None;
            }
            if let Some(d) = duration_secs.filter(|d| d.is_finite() && *d > 0.0) {
                cached.duration_secs = Some(d);
            }
            cached.clone()
        };
        self.apply_cached_metadata(&meta);
    }

    fn apply_cached_metadata(&self, meta: &CachedTrackMeta) {
        let mut guard = self.controls.lock().unwrap_or_else(|p| p.into_inner());
        let Some(controls) = guard.as_mut() else {
            return;
        };
        let duration = meta
            .duration_secs
            .filter(|d| d.is_finite() && *d > 0.0)
            .map(Duration::from_secs_f64);
        let _ = controls.set_metadata(MediaMetadata {
            title: meta.title.as_deref(),
            artist: meta.artist.as_deref(),
            album: meta.album.as_deref(),
            cover_url: meta.cover_url.as_deref(),
            duration,
        });
    }

    /// Asynchronously resolve anti-hotlink remote cover URLs or embedded local audio cover art
    /// into a local cached file so Windows SMTC / macOS NowPlaying / Linux MPRIS always show artwork.
    pub fn resolve_and_cache_cover(
        &self,
        app: AppHandle,
        cache_dir: PathBuf,
        proxy_url: Option<String>,
        remote_url: Option<String>,
        local_path: Option<String>,
    ) {
        let cover_gen = self.cover_generation.fetch_add(1, Ordering::SeqCst) + 1;
        tauri::async_runtime::spawn(async move {
            let cached_file: Option<PathBuf> = if let Some(url) = remote_url
                .as_deref()
                .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
            {
                let key = format!("url:{url}");
                let cached = tokio::task::spawn_blocking({
                    let cache_dir = cache_dir.clone();
                    let key = key.clone();
                    move || {
                        let hash = format!("{:x}", Sha256::digest(key.as_bytes()));
                        let dir = cache_dir.join("smtc-cover");
                        for ext in ["jpg", "png", "webp", "gif"] {
                            let p = dir.join(format!("{hash}.{ext}"));
                            if p.is_file() {
                                return Some(p);
                            }
                        }
                        None
                    }
                })
                .await
                .ok()
                .flatten();

                if cached.is_some() {
                    cached
                } else if let Ok(client) = build_http_client(proxy_url.as_deref()) {
                    if let Ok(resp) = client
                        .get(url)
                        .header("User-Agent", "Mozilla/5.0 BakaMusic/2.0")
                        .timeout(Duration::from_secs(8))
                        .send()
                        .await
                    {
                        if resp.status().is_success() {
                            if let Ok(bytes) = resp.bytes().await {
                                let raw = bytes.to_vec();
                                tokio::task::spawn_blocking(move || {
                                    cache_cover_bytes(&cache_dir, &key, &raw)
                                })
                                .await
                                .ok()
                                .flatten()
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else if let Some(path_str) = local_path.filter(|p| !p.trim().is_empty()) {
                let p = PathBuf::from(&path_str);
                tokio::task::spawn_blocking(move || {
                    let bytes = extract_embedded_cover_bytes(&p)?;
                    cache_cover_bytes(&cache_dir, &format!("local:{}", p.display()), &bytes)
                })
                .await
                .ok()
                .flatten()
            } else {
                None
            };

            let Some(file_path) = cached_file else {
                return;
            };
            let state = app.state::<crate::state::AppState>();
            if state.smtc.cover_generation.load(Ordering::SeqCst) != cover_gen {
                return;
            }
            let file_url = path_to_souvlaki_file_url(&file_path);
            let meta = {
                let mut cached = state
                    .smtc
                    .last_meta
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                cached.cover_url = Some(file_url);
                cached.clone()
            };
            state.smtc.apply_cached_metadata(&meta);
        });
    }

    pub fn set_playback(&self, state: &str, progress_secs: Option<f64>) {
        if let Some(p) = progress_secs.filter(|p| p.is_finite() && *p >= 0.0) {
            *self.last_progress.lock().unwrap_or_else(|e| e.into_inner()) = p;
        }
        let mut guard = self.controls.lock().unwrap_or_else(|p| p.into_inner());
        let Some(controls) = guard.as_mut() else {
            return;
        };
        let progress = progress_secs
            .filter(|p| p.is_finite() && *p >= 0.0)
            .map(|p| MediaPosition(Duration::from_secs_f64(p)));
        let playback = match state {
            "playing" | "buffering" => MediaPlayback::Playing { progress },
            "paused" => MediaPlayback::Paused { progress },
            _ => MediaPlayback::Stopped,
        };
        let _ = controls.set_playback(playback);
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    pub fn set_mpris_volume(&self, volume: f64) {
        let mut guard = self.controls.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(controls) = guard.as_mut() {
            let _ = controls.set_volume(volume.clamp(0.0, 1.0));
        }
    }

    #[cfg(not(all(unix, not(target_os = "macos"))))]
    pub fn set_mpris_volume(&self, _volume: f64) {}
}
