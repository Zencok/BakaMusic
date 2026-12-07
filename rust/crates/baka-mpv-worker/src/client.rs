//! Host-side client implementing `PlaybackBackend` over the crash-isolated `baka-mpv-worker` binary.

use crate::{
    mpv_ffi::discover_mpv_library,
    protocol::{WorkerMessage, WorkerReplyPayload, WorkerRequest, WorkerRequestBody},
};
use baka_playback::{
    AudioOutputDevice, BoxFuture, EngineKind, PlaybackBackend, PlaybackCapabilities,
    PlaybackCommand, PlaybackError, PlaybackSnapshot,
};
use std::{
    collections::HashMap,
    path::PathBuf,
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, Command},
    sync::{Mutex as AsyncMutex, oneshot},
};

type SnapshotCallback = Arc<dyn Fn(PlaybackSnapshot) + Send + Sync>;

struct ActiveWorker {
    child: Child,
    stdin: AsyncMutex<ChildStdin>,
}

pub struct MpvProcessBackend {
    worker_exe: PathBuf,
    mpv_dir: PathBuf,
    capabilities: Mutex<PlaybackCapabilities>,
    active: AsyncMutex<Option<Arc<ActiveWorker>>>,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Result<WorkerReplyPayload, PlaybackError>>>>>,
    seq: AtomicU64,
    on_snapshot: SnapshotCallback,
}

pub fn discover_worker_executable() -> Option<PathBuf> {
    let exe_name = if cfg!(target_os = "windows") {
        "baka-mpv-worker.exe"
    } else {
        "baka-mpv-worker"
    };
    if let Ok(explicit) = std::env::var("BAKAMUSIC_MPV_WORKER_BIN") {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(cur) = std::env::current_exe() {
        if let Some(dir) = cur.parent() {
            for candidate in [
                dir.join(exe_name),
                dir.join("resources").join(exe_name),
                dir.join("binaries").join(exe_name),
            ] {
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
            if let Some(parent) = dir.parent() {
                for candidate in [
                    parent.join(exe_name),
                    parent.join("Resources").join("resources").join(exe_name),
                    parent.join("Resources").join(exe_name),
                    parent.join("lib").join("BakaMusic").join("resources").join(exe_name),
                    parent
                        .join("lib")
                        .join("baka-music-desktop")
                        .join("resources")
                        .join(exe_name),
                ] {
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
            }
        }
    }
    None
}

impl MpvProcessBackend {
    /// Returns `Some(MpvProcessBackend)` when both `libmpv` runtime and `baka-mpv-worker` binary exist.
    pub fn try_discover(on_snapshot: SnapshotCallback) -> Option<Self> {
        let mpv_lib = discover_mpv_library()?;
        let mpv_dir = mpv_lib.parent()?.to_path_buf();
        let worker_exe = discover_worker_executable()?;
        Some(Self::new(worker_exe, mpv_dir, on_snapshot))
    }

    pub fn new(worker_exe: PathBuf, mpv_dir: PathBuf, on_snapshot: SnapshotCallback) -> Self {
        Self {
            worker_exe,
            mpv_dir,
            capabilities: Mutex::new(PlaybackCapabilities {
                available: true,
                engine: EngineKind::Libmpv,
                version: None,
                supports_exclusive: cfg!(target_os = "windows"),
                supports_video: true,
                decoders: vec![],
            }),
            active: AsyncMutex::new(None),
            pending: Arc::new(Mutex::new(HashMap::new())),
            seq: AtomicU64::new(0),
            on_snapshot,
        }
    }

    async fn ensure_worker(&self) -> Result<Arc<ActiveWorker>, PlaybackError> {
        let mut guard = self.active.lock().await;
        if let Some(existing) = guard.as_ref() {
            return Ok(existing.clone());
        }

        let mut cmd = Command::new(&self.worker_exe);
        cmd.env("BAKAMUSIC_MPV_DIR", &self.mpv_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(target_os = "macos")]
        {
            let existing = std::env::var("DYLD_LIBRARY_PATH").unwrap_or_default();
            let combined = if existing.is_empty() {
                self.mpv_dir.to_string_lossy().into_owned()
            } else {
                format!("{}:{existing}", self.mpv_dir.display())
            };
            cmd.env("DYLD_LIBRARY_PATH", combined);
        }
        #[cfg(target_os = "linux")]
        {
            let existing = std::env::var("LD_LIBRARY_PATH").unwrap_or_default();
            let combined = if existing.is_empty() {
                self.mpv_dir.to_string_lossy().into_owned()
            } else {
                format!("{}:{existing}", self.mpv_dir.display())
            };
            cmd.env("LD_LIBRARY_PATH", combined);
        }
        #[cfg(target_os = "windows")]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd.spawn().map_err(|e| {
            PlaybackError::new(
                "worker_spawn_failed",
                format!("failed to spawn {}: {e}", self.worker_exe.display()),
            )
        })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| PlaybackError::new("worker_io", "missing worker stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| PlaybackError::new("worker_io", "missing worker stdout"))?;

        let worker = Arc::new(ActiveWorker {
            child,
            stdin: AsyncMutex::new(stdin),
        });
        *guard = Some(worker.clone());

        let pending = self.pending.clone();
        let on_snapshot = self.on_snapshot.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if line.trim().is_empty() {
                    continue;
                }
                match serde_json::from_str::<WorkerMessage>(&line) {
                    Ok(WorkerMessage::Reply { id, result }) => {
                        if let Some(tx) = pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&id)
                        {
                            let _ = tx.send(result);
                        }
                    }
                    Ok(WorkerMessage::Event { snapshot }) => {
                        on_snapshot(snapshot);
                    }
                    Err(_) => {}
                }
            }
            let mut map = pending.lock().unwrap_or_else(|p| p.into_inner());
            for (_, tx) in map.drain() {
                let _ = tx.send(Err(PlaybackError::new(
                    "worker_exited",
                    "libmpv worker process exited unexpectedly",
                )));
            }
        });

        Ok(worker)
    }

    async fn rpc(&self, body: WorkerRequestBody) -> Result<WorkerReplyPayload, PlaybackError> {
        let worker = self.ensure_worker().await?;
        let id = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id, tx);

        let frame = serde_json::to_string(&WorkerRequest { id, body })
            .map_err(|e| PlaybackError::new("encode_error", e.to_string()))?;

        let write_res = {
            let mut stdin = worker.stdin.lock().await;
            stdin.write_all(frame.as_bytes()).await.and_then(|_| Ok(()))
        };
        if let Err(err) = write_res {
            self.pending
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&id);
            *self.active.lock().await = None;
            return Err(PlaybackError::new("worker_write", err.to_string()));
        }
        {
            let mut stdin = worker.stdin.lock().await;
            if let Err(err) = stdin.write_all(b"\n").await {
                *self.active.lock().await = None;
                return Err(PlaybackError::new("worker_write", err.to_string()));
            }
            let _ = stdin.flush().await;
        }

        match rx.await {
            Ok(Ok(reply)) => Ok(reply),
            Ok(Err(err)) => {
                if err.code == "worker_exited" {
                    *self.active.lock().await = None;
                }
                Err(err)
            }
            Err(_) => {
                *self.active.lock().await = None;
                Err(PlaybackError::new("worker_dropped", "worker response dropped"))
            }
        }
    }

    pub async fn refresh_capabilities(&self) -> Result<PlaybackCapabilities, PlaybackError> {
        match self.rpc(WorkerRequestBody::Capabilities).await? {
            WorkerReplyPayload::Capabilities(caps) => {
                *self.capabilities.lock().unwrap_or_else(|p| p.into_inner()) = caps.clone();
                Ok(caps)
            }
            _ => Err(PlaybackError::new("protocol_error", "unexpected reply")),
        }
    }
}

impl Drop for MpvProcessBackend {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.active.try_lock() {
            if let Some(worker) = guard.take() {
                if let Ok(mut inner) = Arc::try_unwrap(worker) {
                    let _ = inner.child.start_kill();
                }
            }
        }
    }
}

impl PlaybackBackend for MpvProcessBackend {
    fn capabilities(&self) -> PlaybackCapabilities {
        self.capabilities
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    fn list_audio_devices(&self) -> BoxFuture<'_, Result<Vec<AudioOutputDevice>, PlaybackError>> {
        Box::pin(async {
            match self.rpc(WorkerRequestBody::ListDevices).await? {
                WorkerReplyPayload::Devices { devices } => Ok(devices),
                _ => Err(PlaybackError::new("protocol_error", "unexpected reply")),
            }
        })
    }

    fn execute(
        &self,
        generation: u64,
        command: PlaybackCommand,
    ) -> BoxFuture<'_, Result<PlaybackSnapshot, PlaybackError>> {
        Box::pin(async move {
            match self
                .rpc(WorkerRequestBody::Command {
                    generation,
                    command,
                })
                .await?
            {
                WorkerReplyPayload::Snapshot(snapshot) => Ok(snapshot),
                _ => Err(PlaybackError::new("protocol_error", "unexpected reply")),
            }
        })
    }
}
