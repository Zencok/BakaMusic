//! Engine-agnostic playback protocol and generation-safe coordinator.
//!
//! Audio engines implement `PlaybackBackend` without changing frontend commands
//! or queue semantics. Load generations protect snapshots and stop requests.

use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use thiserror::Error;
use tokio::sync::watch;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, Serialize, Deserialize, Error)]
#[error("{message}")]
pub struct PlaybackError {
    pub code: String,
    pub message: String,
}

impl PlaybackError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

pub type Result<T> = std::result::Result<T, PlaybackError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EngineKind {
    Libmpv,
    RustNative,
    Stub,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlaybackState {
    None,
    Buffering,
    Playing,
    Paused,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlaybackErrorKind {
    Playback,
    AudioDevice,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackSnapshot {
    pub generation: u64,
    pub source_id: String,
    pub state: PlaybackState,
    pub current_time: f64,
    pub duration: f64,
    pub volume: f64,
    pub speed: f64,
    pub pitch_semitones: f64,
    pub loop_enabled: bool,
    #[serde(default)]
    pub ended: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<PlaybackErrorKind>,
    #[serde(default)]
    pub audio_device_removed: bool,
    #[serde(default)]
    pub audio_device_added: bool,
}

impl Default for PlaybackSnapshot {
    fn default() -> Self {
        Self {
            generation: 0,
            source_id: String::new(),
            state: PlaybackState::None,
            current_time: 0.0,
            duration: 0.0,
            volume: 1.0,
            speed: 1.0,
            pitch_semitones: 0.0,
            loop_enabled: false,
            ended: false,
            error: None,
            error_kind: None,
            audio_device_removed: false,
            audio_device_added: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "kebab-case")]
pub enum PlaybackCommand {
    Load {
        #[serde(rename = "sourceId")]
        source_id: String,
        url: String,
        #[serde(default)]
        headers: HashMap<String, String>,
    },
    Play {
        #[serde(rename = "sourceId")]
        source_id: String,
    },
    Pause {
        #[serde(rename = "sourceId")]
        source_id: String,
    },
    Stop {
        #[serde(rename = "sourceId")]
        source_id: String,
    },
    Seek {
        #[serde(rename = "sourceId")]
        source_id: String,
        seconds: f64,
    },
    Volume {
        #[serde(rename = "sourceId")]
        source_id: String,
        volume: f64,
    },
    Speed {
        #[serde(rename = "sourceId")]
        source_id: String,
        speed: f64,
    },
    Pitch {
        #[serde(rename = "sourceId")]
        source_id: String,
        semitones: f64,
    },
    Loop {
        #[serde(rename = "sourceId")]
        source_id: String,
        enabled: bool,
    },
    OutputDevice {
        #[serde(rename = "sourceId")]
        source_id: String,
        #[serde(rename = "deviceId")]
        device_id: String,
    },
    AudioExclusive {
        #[serde(rename = "sourceId")]
        source_id: String,
        enabled: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioOutputDevice {
    pub id: String,
    pub description: String,
    pub is_default: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackCapabilities {
    pub available: bool,
    pub engine: EngineKind,
    pub version: Option<String>,
    pub supports_exclusive: bool,
    pub supports_video: bool,
    pub decoders: Vec<String>,
}

pub trait PlaybackBackend: Send + Sync {
    fn capabilities(&self) -> PlaybackCapabilities;
    fn list_audio_devices(&self) -> BoxFuture<'_, Result<Vec<AudioOutputDevice>>>;
    fn execute(&self, generation: u64, command: PlaybackCommand) -> BoxFuture<'_, Result<PlaybackSnapshot>>;
}

/// Headless backend for protocol and coordinator tests.
pub struct StubPlaybackBackend;

impl PlaybackBackend for StubPlaybackBackend {
    fn capabilities(&self) -> PlaybackCapabilities {
        PlaybackCapabilities {
            available: false,
            engine: EngineKind::Stub,
            version: Some("stub-m0".into()),
            supports_exclusive: false,
            supports_video: false,
            decoders: vec![],
        }
    }

    fn list_audio_devices(&self) -> BoxFuture<'_, Result<Vec<AudioOutputDevice>>> {
        Box::pin(async {
            Ok(vec![AudioOutputDevice {
                id: "auto".into(),
                description: "System Default".into(),
                is_default: true,
            }])
        })
    }

    fn execute(
        &self,
        generation: u64,
        command: PlaybackCommand,
    ) -> BoxFuture<'_, Result<PlaybackSnapshot>> {
        Box::pin(async move {
            let mut snapshot = PlaybackSnapshot {
                generation,
                ..PlaybackSnapshot::default()
            };
            match command {
                PlaybackCommand::Load { source_id, .. } => {
                    snapshot.source_id = source_id;
                    snapshot.state = PlaybackState::Paused;
                }
                PlaybackCommand::Play { source_id } => {
                    snapshot.source_id = source_id;
                    snapshot.state = PlaybackState::Playing;
                }
                PlaybackCommand::Pause { source_id } => {
                    snapshot.source_id = source_id;
                    snapshot.state = PlaybackState::Paused;
                }
                PlaybackCommand::Stop { source_id } => {
                    snapshot.source_id = source_id;
                    snapshot.state = PlaybackState::None;
                }
                PlaybackCommand::Seek { source_id, seconds } => {
                    snapshot.source_id = source_id;
                    snapshot.current_time = seconds.max(0.0);
                }
                PlaybackCommand::Volume { source_id, volume } => {
                    snapshot.source_id = source_id;
                    snapshot.volume = volume.clamp(0.0, 1.0);
                }
                PlaybackCommand::Speed { source_id, speed } => {
                    snapshot.source_id = source_id;
                    snapshot.speed = speed.clamp(0.25, 4.0);
                }
                PlaybackCommand::Pitch {
                    source_id,
                    semitones,
                } => {
                    snapshot.source_id = source_id;
                    snapshot.pitch_semitones = semitones.clamp(-12.0, 12.0);
                }
                PlaybackCommand::Loop { source_id, enabled } => {
                    snapshot.source_id = source_id;
                    snapshot.loop_enabled = enabled;
                }
                PlaybackCommand::OutputDevice { source_id, .. }
                | PlaybackCommand::AudioExclusive { source_id, .. } => {
                    snapshot.source_id = source_id;
                }
            }
            Ok(snapshot)
        })
    }
}

pub struct PlaybackCoordinator {
    backend: Arc<dyn PlaybackBackend>,
    generation: AtomicU64,
    requested_source: Mutex<String>,
    snapshots: watch::Sender<PlaybackSnapshot>,
}

impl PlaybackCoordinator {
    pub fn new(backend: Arc<dyn PlaybackBackend>) -> Self {
        let (tx, _rx) = watch::channel(PlaybackSnapshot::default());
        Self {
            backend,
            generation: AtomicU64::new(0),
            requested_source: Mutex::new(String::new()),
            snapshots: tx,
        }
    }

    pub fn capabilities(&self) -> PlaybackCapabilities {
        self.backend.capabilities()
    }

    pub fn current_generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    pub fn snapshot(&self) -> PlaybackSnapshot {
        self.snapshots.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<PlaybackSnapshot> {
        self.snapshots.subscribe()
    }

    /// Publish an asynchronous snapshot emitted by the active backend (e.g. time progress, EOF, device hot-swap).
    /// Stale snapshots from older load generations are rejected automatically.
    pub fn publish_snapshot(&self, snapshot: PlaybackSnapshot) -> bool {
        let source = self.requested_source.lock().unwrap_or_else(|p| p.into_inner());
        if snapshot.generation != self.generation.load(Ordering::Acquire) || snapshot.source_id != *source {
            return false;
        }
        self.snapshots.send_replace(snapshot);
        true
    }

    pub async fn list_audio_devices(&self) -> Result<Vec<AudioOutputDevice>> {
        self.backend.list_audio_devices().await
    }

    pub async fn send(&self, command: PlaybackCommand) -> Result<PlaybackSnapshot> {
        let generation = {
            let mut source = self.requested_source.lock().unwrap_or_else(|p| p.into_inner());
            match &command {
                PlaybackCommand::Load { source_id, .. } => {
                    *source = source_id.clone();
                    self.generation.fetch_add(1, Ordering::AcqRel) + 1
                }
                PlaybackCommand::Stop { source_id } => {
                    if !source_id.is_empty() && *source != *source_id {
                        return Err(PlaybackError::new("STALE_GENERATION", "Stop belongs to an older source"));
                    }
                    *source = source_id.clone();
                    self.generation.fetch_add(1, Ordering::AcqRel) + 1
                }
                _ => self.generation.load(Ordering::Acquire),
            }
        };
        let next = self.backend.execute(generation, command).await?;
        self.publish_snapshot(next.clone());
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn monotonic_generation_guards_load_and_stop() {
        let coordinator = PlaybackCoordinator::new(Arc::new(StubPlaybackBackend));
        assert_eq!(coordinator.current_generation(), 0);

        let loaded = coordinator
            .send(PlaybackCommand::Load {
                source_id: "track-1".into(),
                url: "https://example.com/1.flac".into(),
                headers: HashMap::new(),
            })
            .await
            .unwrap();
        assert_eq!(loaded.generation, 1);
        assert_eq!(loaded.source_id, "track-1");

        let playing = coordinator
            .send(PlaybackCommand::Play {
                source_id: "track-1".into(),
            })
            .await
            .unwrap();
        assert_eq!(playing.generation, 1);
        assert_eq!(playing.state, PlaybackState::Playing);

        let stopped = coordinator
            .send(PlaybackCommand::Stop {
                source_id: "track-1".into(),
            })
            .await
            .unwrap();
        assert_eq!(stopped.generation, 2);
        assert_eq!(stopped.state, PlaybackState::None);
    }

    #[tokio::test]
    async fn retains_snapshot_without_subscribers_and_rejects_stale_stop_and_events() {
        let coordinator = PlaybackCoordinator::new(Arc::new(StubPlaybackBackend));
        for source_id in ["old", "new"] {
            coordinator.send(PlaybackCommand::Load { source_id: source_id.into(),
                url: "unused".into(), headers: HashMap::new() }).await.unwrap();
        }
        assert_eq!(coordinator.snapshot().source_id, "new");
        assert!(coordinator.send(PlaybackCommand::Stop { source_id: "old".into() }).await.is_err());
        assert_eq!(coordinator.current_generation(), 2);
        for (generation, source_id) in [(1, "old"), (2, "old"), (3, "new")] {
            assert!(!coordinator.publish_snapshot(PlaybackSnapshot { generation, source_id: source_id.into(),
                ..PlaybackSnapshot::default() }));
        }
        assert_eq!(coordinator.snapshot().generation, 2);
    }
}
