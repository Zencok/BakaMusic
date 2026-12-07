//! Isolated `baka-mpv-worker` binary speaking NDJSON over stdio.

use baka_mpv_worker::{
    MpvEngine, discover_mpv_library,
    protocol::{WorkerMessage, WorkerReplyPayload, WorkerRequest, WorkerRequestBody},
};
use baka_playback::{PlaybackError, PlaybackState};
use std::{
    io::{self, BufRead, Write},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

fn emit(msg: &WorkerMessage) {
    if let Ok(line) = serde_json::to_string(msg) {
        let mut out = io::stdout().lock();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }
}

fn main() {
    let Some(lib_path) = discover_mpv_library() else {
        eprintln!("baka-mpv-worker: libmpv library not found");
        std::process::exit(2);
    };
    let mut engine = match MpvEngine::open(&lib_path) {
        Ok(engine) => engine,
        Err(err) => {
            eprintln!("baka-mpv-worker: failed to initialize libmpv: {err}");
            std::process::exit(3);
        }
    };

    let (tx, rx) = mpsc::channel::<WorkerRequest>();
    thread::spawn(move || {
        let stdin = io::stdin();
        for line in stdin.lock().lines().map_while(Result::ok) {
            if line.trim().is_empty() {
                continue;
            }
            if let Ok(req) = serde_json::from_str::<WorkerRequest>(&line) {
                if tx.send(req).is_err() {
                    break;
                }
            }
        }
    });

    let mut last_tick = Instant::now();
    loop {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(req) => {
                let id = req.id;
                match req.body {
                    WorkerRequestBody::Capabilities => emit(&WorkerMessage::Reply {
                        id,
                        result: Ok(WorkerReplyPayload::Capabilities(engine.capabilities())),
                    }),
                    WorkerRequestBody::ListDevices => emit(&WorkerMessage::Reply {
                        id,
                        result: Ok(WorkerReplyPayload::Devices {
                            devices: engine.list_audio_devices(),
                        }),
                    }),
                    WorkerRequestBody::Command {
                        generation,
                        command,
                    } => {
                        let result = engine
                            .execute(generation, command)
                            .map(WorkerReplyPayload::Snapshot);
                        emit(&WorkerMessage::Reply { id, result });
                    }
                    WorkerRequestBody::Shutdown => {
                        emit(&WorkerMessage::Reply {
                            id,
                            result: Ok(WorkerReplyPayload::Ack),
                        });
                        break;
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        let changed = engine.drain_events();
        let periodic = last_tick.elapsed() >= Duration::from_millis(200);
        if changed || periodic {
            let snap = engine.snapshot();
            if changed || snap.state == PlaybackState::Playing || snap.state == PlaybackState::Buffering {
                emit(&WorkerMessage::Event { snapshot: snap });
                last_tick = Instant::now();
            }
        }
    }

    let _ = PlaybackError::new("shutdown", "worker exiting");
}
