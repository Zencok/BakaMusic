//! NDJSON IPC frames between Tauri host and isolated `baka-mpv-worker` process.

use baka_playback::{
    AudioOutputDevice, PlaybackCapabilities, PlaybackCommand, PlaybackError, PlaybackSnapshot,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum WorkerRequestBody {
    Capabilities,
    ListDevices,
    Command {
        generation: u64,
        command: PlaybackCommand,
    },
    Shutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerRequest {
    pub id: u64,
    pub body: WorkerRequestBody,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum WorkerReplyPayload {
    Capabilities(PlaybackCapabilities),
    Devices { devices: Vec<AudioOutputDevice> },
    Snapshot(PlaybackSnapshot),
    Ack,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum WorkerMessage {
    Reply {
        id: u64,
        result: Result<WorkerReplyPayload, PlaybackError>,
    },
    Event {
        snapshot: PlaybackSnapshot,
    },
}
