//! Phase 1 crash-isolated `libmpv` playback worker and backend client.

pub mod client;
pub mod mpv_ffi;
pub mod protocol;
pub mod transcode;

pub use client::{MpvProcessBackend, discover_worker_executable};
pub use mpv_ffi::{MpvEngine, discover_mpv_library, transcode_with_libmpv};

#[cfg(test)]
mod tests {
    use super::*;
    use baka_playback::{EngineKind, PlaybackCommand, PlaybackState};

    #[test]
    fn protocol_reply_variants_roundtrip_json() {
        let msg = protocol::WorkerMessage::Reply {
            id: 2,
            result: Ok(protocol::WorkerReplyPayload::Devices {
                devices: vec![baka_playback::AudioOutputDevice {
                    id: "auto".into(),
                    description: "Default".into(),
                    is_default: true,
                }],
            }),
        };
        let encoded = serde_json::to_string(&msg).unwrap();
        let decoded: protocol::WorkerMessage = serde_json::from_str(&encoded).unwrap();
        match decoded {
            protocol::WorkerMessage::Reply { id, result } => {
                assert_eq!(id, 2);
                assert!(matches!(result, Ok(protocol::WorkerReplyPayload::Devices { .. })));
            }
            _ => panic!("expected reply"),
        }
    }

    #[test]
    fn real_libmpv_opens_lists_devices_and_accepts_commands_when_installed() {
        let Some(lib_path) = discover_mpv_library() else {
            // CI environments without downloaded libmpv runtime skip gracefully.
            return;
        };
        let mut engine = MpvEngine::open(&lib_path).expect("open real libmpv");
        let caps = engine.capabilities();
        assert!(caps.available);
        assert_eq!(caps.engine, EngineKind::Libmpv);
        assert!(caps.version.is_some());

        let devices = engine.list_audio_devices();
        assert!(devices.iter().any(|d| d.id == "auto"));

        let snap = engine
            .execute(
                1,
                PlaybackCommand::Volume {
                    source_id: String::new(),
                    volume: 0.75,
                },
            )
            .unwrap();
        assert_eq!(snap.generation, 1);
        assert_eq!(snap.state, PlaybackState::None);
        assert!((snap.volume - 0.75).abs() < 1e-6);

        let snap2 = engine
            .execute(
                1,
                PlaybackCommand::Pitch {
                    source_id: String::new(),
                    semitones: 2.0,
                },
            )
            .unwrap();
        assert!((snap2.pitch_semitones - 2.0).abs() < 1e-6);
    }
}
