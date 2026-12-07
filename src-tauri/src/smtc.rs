//! Native OS system media controls (Windows SMTC / macOS NowPlaying / Linux MPRIS).

use serde_json::json;
use souvlaki::{
    MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig,
};
use std::{sync::Mutex, time::Duration};
use tauri::{AppHandle, Emitter, WebviewWindow};

const BUS_COMMAND_EVENT: &str = "baka://bus/command";

pub struct MediaControlsBridge {
    controls: Mutex<Option<MediaControls>>,
}

impl Default for MediaControlsBridge {
    fn default() -> Self {
        Self {
            controls: Mutex::new(None),
        }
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
                let _ = app.emit(
                    BUS_COMMAND_EVENT,
                    json!({ "command": "SeekPlayback", "data": pos.as_secs_f64() }),
                );
            }
            _ => {}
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
        let mut guard = self.controls.lock().unwrap_or_else(|p| p.into_inner());
        let Some(controls) = guard.as_mut() else {
            return;
        };
        let duration = duration_secs
            .filter(|d| d.is_finite() && *d > 0.0)
            .map(Duration::from_secs_f64);
        let _ = controls.set_metadata(MediaMetadata {
            title,
            artist,
            album,
            cover_url,
            duration,
        });
    }

    pub fn set_playback(&self, state: &str, progress_secs: Option<f64>) {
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
}
