use crate::{
    decoders::{AudioDecoder, DecoderRuntimeConfig, open_decoder},
    dsp::{StereoDsp, downmix_with_mask},
    output::{Output, canonical_device_id, list_devices},
    source::AudioSource,
};
use baka_playback::{
    AudioOutputDevice, BoxFuture, EngineKind, PlaybackBackend, PlaybackCapabilities,
    PlaybackCommand, PlaybackError, PlaybackErrorKind, PlaybackSnapshot, PlaybackState, Result,
};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

type Reply = oneshot::Sender<Result<PlaybackSnapshot>>;
type SnapshotCallback = Arc<dyn Fn(PlaybackSnapshot) + Send + Sync>;
enum Request {
    Execute(u64, PlaybackCommand, Reply),
    Devices(oneshot::Sender<Result<Vec<AudioOutputDevice>>>),
    Shutdown,
}
enum Job {
    Decode(u64),
    Seek(u64, f64),
}
enum Decoded {
    Ready {
        rate: u32,
        duration: f64,
    },
    Pcm {
        samples: Vec<f32>,
        rate: u32,
        channels: usize,
        mask: Option<u32>,
    },
    Seeked(f64),
    Eof(f64),
    Failed(PlaybackError),
}
const MAX_INFLIGHT_DECODES: usize = 3;

struct Event {
    session: u64,
    revision: u64,
    from_job: bool,
    result: Decoded,
}
#[derive(Default)]
struct MailboxQueue {
    requests: VecDeque<Request>,
    events: VecDeque<Event>,
    notification_pending: bool,
}
struct ControllerMailbox {
    queue: Mutex<MailboxQueue>,
    ready: Condvar,
}
impl ControllerMailbox {
    fn new() -> Self {
        Self {
            queue: Mutex::new(MailboxQueue::default()),
            ready: Condvar::new(),
        }
    }
    fn send_request(&self, request: Request) {
        self.queue.lock().unwrap().requests.push_back(request);
        self.ready.notify_one();
    }
    fn send_event(&self, event: Event) {
        self.queue.lock().unwrap().events.push_back(event);
        self.ready.notify_one();
    }
    fn notify(&self) {
        // Device flags live outside this queue. Retain the wake under the same
        // mutex used by pop_batch so a notification immediately before wait is
        // not lost while an idle controller has no periodic timeout.
        self.queue.lock().unwrap().notification_pending = true;
        self.ready.notify_one();
    }
    fn pop_batch(
        &self,
        timeout: Option<Duration>,
        requests: &mut Vec<Request>,
        events: &mut Vec<Event>,
    ) {
        let mut guard = self.queue.lock().unwrap();
        if guard.requests.is_empty() && guard.events.is_empty() && !guard.notification_pending {
            match timeout {
                Some(dur) if !dur.is_zero() => {
                    guard = self.ready.wait_timeout(guard, dur).unwrap().0;
                }
                None => {
                    guard = self.ready.wait(guard).unwrap();
                }
                Some(_) => {}
            }
        }
        guard.notification_pending = false;
        requests.extend(guard.requests.drain(..));
        events.extend(guard.events.drain(..));
    }
}
struct Worker {
    commands: mpsc::SyncSender<Job>,
    cancelled: Arc<AtomicBool>,
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

/// Constructing the backend starts its control thread but does not require an audio device.
/// Decoder I/O runs separately so stalled HTTP reads cannot block stop/load/control commands.
pub struct RustNativePlaybackBackend {
    mailbox: Arc<ControllerMailbox>,
}
impl RustNativePlaybackBackend {
    pub fn new(config: DecoderRuntimeConfig, on_snapshot: SnapshotCallback) -> Result<Self> {
        let mailbox = Arc::new(ControllerMailbox::new());
        let worker_mailbox = mailbox.clone();
        thread::Builder::new()
            .name("baka-audio-output".into())
            .spawn(move || {
                Controller::new(config, on_snapshot, worker_mailbox.clone()).run(worker_mailbox);
            })
            .map_err(|e| PlaybackError::new("AUDIO_THREAD", e.to_string()))?;
        Ok(Self { mailbox })
    }
}
impl Drop for RustNativePlaybackBackend {
    fn drop(&mut self) {
        self.mailbox.send_request(Request::Shutdown);
    }
}
impl PlaybackBackend for RustNativePlaybackBackend {
    fn capabilities(&self) -> PlaybackCapabilities {
        PlaybackCapabilities {
            available: true,
            engine: EngineKind::RustNative,
            version: Some(env!("CARGO_PKG_VERSION").into()),
            supports_exclusive: cfg!(windows),
            supports_video: false,
            decoders: ["symphonia", "dsd", "eac3", "ac4", "av3a"]
                .into_iter()
                .map(String::from)
                .collect(),
        }
    }
    fn list_audio_devices(&self) -> BoxFuture<'_, Result<Vec<AudioOutputDevice>>> {
        Box::pin(async move {
            let (tx, rx) = oneshot::channel();
            self.mailbox.send_request(Request::Devices(tx));
            rx.await.map_err(|_| closed())?
        })
    }
    fn execute(
        &self,
        generation: u64,
        command: PlaybackCommand,
    ) -> BoxFuture<'_, Result<PlaybackSnapshot>> {
        Box::pin(async move {
            let (tx, rx) = oneshot::channel();
            self.mailbox
                .send_request(Request::Execute(generation, command, tx));
            rx.await.map_err(|_| closed())?
        })
    }
}
fn closed() -> PlaybackError {
    PlaybackError::new("AUDIO_THREAD", "Audio control thread is unavailable")
}
fn superseded() -> PlaybackError {
    PlaybackError::new("STALE_GENERATION", "Playback request was superseded")
}

struct Controller {
    config: DecoderRuntimeConfig,
    callback: SnapshotCallback,
    snapshot: PlaybackSnapshot,
    output: Option<Output>,
    device_id: String,
    exclusive: bool,
    worker: Option<Worker>,
    mailbox: Arc<ControllerMailbox>,
    workers: Arc<AtomicUsize>,
    session: u64,
    revision: u64,
    inflight: usize,
    seeking_revision: Option<u64>,
    loaded: bool,
    eof: bool,
    playing: bool,
    pending_reply: Option<Reply>,
    seek: Option<f64>,
    dsp: Option<StereoDsp>,
    stereo_scratch: Vec<f32>,
    dsp_scratch: Vec<f32>,
    pending: Vec<f32>,
    pending_offset: usize,
    pending_step: f64,
    cursor: f64,
    devices: Vec<String>,
    default_device: String,
}
impl Controller {
    fn new(
        config: DecoderRuntimeConfig,
        callback: SnapshotCallback,
        mailbox: Arc<ControllerMailbox>,
    ) -> Self {
        Self {
            config,
            callback,
            snapshot: PlaybackSnapshot::default(),
            output: None,
            device_id: "auto".into(),
            exclusive: false,
            worker: None,
            mailbox,
            workers: Arc::new(AtomicUsize::new(0)),
            session: 0,
            revision: 0,
            inflight: 0,
            seeking_revision: None,
            loaded: false,
            eof: false,
            playing: false,
            pending_reply: None,
            seek: None,
            dsp: None,
            stereo_scratch: Vec::new(),
            dsp_scratch: Vec::new(),
            pending: Vec::new(),
            pending_offset: 0,
            pending_step: 0.0,
            cursor: 0.0,
            devices: Vec::new(),
            default_device: String::new(),
        }
    }
    fn append_pending(&mut self) {
        if self.dsp_scratch.is_empty() {
            return;
        }
        if self.pending_offset >= self.pending.len() {
            self.pending.clear();
            self.pending_offset = 0;
            std::mem::swap(&mut self.pending, &mut self.dsp_scratch);
            return;
        }
        if self.pending_offset > 0 {
            self.pending.drain(..self.pending_offset);
            self.pending_offset = 0;
        }
        self.pending.extend_from_slice(&self.dsp_scratch);
    }
    fn publish(&mut self) {
        if let Some(output) = &self.output {
            self.snapshot.current_time = output.position();
        }
        (self.callback)(self.snapshot.clone());
        self.snapshot.audio_device_added = false;
        self.snapshot.audio_device_removed = false;
    }
    fn cancel_reply(&mut self) {
        if let Some(reply) = self.pending_reply.take() {
            let _ = reply.send(Err(superseded()));
        }
    }
    fn clear(&mut self, position: f64) {
        self.pending.clear();
        self.pending_offset = 0;
        self.dsp_scratch.clear();
        self.cursor = position;
        self.eof = false;
        if let Some(dsp) = &mut self.dsp {
            dsp.reset();
        }
        if let Some(output) = &self.output {
            output.reset(position);
        }
        self.snapshot.current_time = position;
        self.snapshot.ended = false;
    }
    fn fail(&mut self, error: PlaybackError, device: bool) {
        self.playing = false;
        if let Some(output) = &self.output {
            output.set_playing(false);
        }
        self.snapshot.state = PlaybackState::Error;
        self.snapshot.error = Some(error.message.clone());
        self.snapshot.error_kind = Some(if device {
            PlaybackErrorKind::AudioDevice
        } else {
            PlaybackErrorKind::Playback
        });
        if let Some(reply) = self.pending_reply.take() {
            let _ = reply.send(Err(error));
        }
        self.publish();
    }
    fn configure_dsp(&mut self, rate: u32) {
        let mut dsp = StereoDsp::new(rate, self.output.as_ref().unwrap().rate);
        dsp.set_volume(self.snapshot.volume);
        dsp.set_speed(self.snapshot.speed);
        dsp.set_pitch_semitones(self.snapshot.pitch_semitones);
        self.dsp = Some(dsp);
    }
    fn change_output(&mut self, id: String, exclusive: bool) -> Result<()> {
        let id = if id.is_empty() || id == "default" {
            "auto".to_owned()
        } else {
            id
        };
        let id = canonical_device_id(&id)?;
        if exclusive && !cfg!(windows) {
            return Err(PlaybackError::new(
                "UNSUPPORTED_EXCLUSIVE",
                "Exclusive output requires Windows WASAPI",
            ));
        }
        if self.output.is_none() && id == "auto" {
            self.device_id = id;
            self.exclusive = exclusive;
            return Ok(());
        }
        let position = self
            .output
            .as_ref()
            .map_or(self.snapshot.current_time, Output::position);
        // Release the previous endpoint before acquiring an exclusive stream.
        self.output = None;
        self.cancel_reply();
        self.clear(position);
        if self.loaded {
            self.revision += 1;
            self.seek = Some(position);
        }
        let result = match Output::open(&id, position, exclusive) {
            Ok(output) => {
                self.output = Some(output);
                self.device_id = id;
                self.exclusive = exclusive;
                Ok(())
            }
            Err(error) => {
                match Output::open(&self.device_id, position, self.exclusive) {
                    Ok(output) => self.output = Some(output),
                    Err(restore) => {
                        self.fail(restore, true);
                    }
                }
                Err(error)
            }
        };
        if let Some(output) = &self.output {
            if let Some(dsp) = &mut self.dsp {
                dsp.set_output_rate(output.rate);
            }
            output.set_playing(self.playing);
            if result.is_ok() {
                self.snapshot.error = None;
                self.snapshot.error_kind = None;
                self.snapshot.state = if self.playing {
                    PlaybackState::Playing
                } else if self.loaded {
                    PlaybackState::Paused
                } else {
                    PlaybackState::None
                };
            }
        }
        result
    }
    fn command(&mut self, generation: u64, command: PlaybackCommand, reply: Reply) {
        if generation < self.snapshot.generation {
            let _ = reply.send(Err(superseded()));
            return;
        }
        let source = match &command {
            PlaybackCommand::Load { source_id, .. }
            | PlaybackCommand::Play { source_id }
            | PlaybackCommand::Pause { source_id }
            | PlaybackCommand::Stop { source_id }
            | PlaybackCommand::Seek { source_id, .. }
            | PlaybackCommand::Volume { source_id, .. }
            | PlaybackCommand::Speed { source_id, .. }
            | PlaybackCommand::Pitch { source_id, .. }
            | PlaybackCommand::Loop { source_id, .. }
            | PlaybackCommand::OutputDevice { source_id, .. }
            | PlaybackCommand::AudioExclusive { source_id, .. } => source_id,
        };
        if matches!(command, PlaybackCommand::Stop { .. })
            && !source.is_empty()
            && !self.snapshot.source_id.is_empty()
            && source != &self.snapshot.source_id
        {
            let _ = reply.send(Err(superseded()));
            return;
        }
        if !matches!(
            command,
            PlaybackCommand::Load { .. } | PlaybackCommand::Stop { .. }
        ) && (generation != self.snapshot.generation
            || (!source.is_empty() && source != &self.snapshot.source_id))
        {
            let _ = reply.send(Err(superseded()));
            return;
        }
        let result = match command {
            PlaybackCommand::Load {
                source_id,
                url,
                headers,
            } => {
                self.cancel_reply();
                self.worker = None;
                self.session += 1;
                self.revision = 0;
                self.inflight = 0;
                self.seeking_revision = None;
                self.loaded = false;
                self.playing = false;
                self.seek = None;
                if let Some(output) = &self.output {
                    output.set_playing(false);
                }
                self.clear(0.0);
                self.snapshot.generation = generation;
                self.snapshot.source_id = source_id;
                self.snapshot.state = PlaybackState::Buffering;
                self.snapshot.duration = 0.0;
                self.snapshot.error = None;
                self.snapshot.error_kind = None;
                match spawn_decoder(
                    self.session,
                    url,
                    headers,
                    self.config.clone(),
                    self.mailbox.clone(),
                    self.workers.clone(),
                ) {
                    Ok(worker) => {
                        self.worker = Some(worker);
                        self.pending_reply = Some(reply);
                        self.publish();
                        return;
                    }
                    Err(e) => Err(e),
                }
            }
            PlaybackCommand::Stop { source_id } => {
                self.cancel_reply();
                self.worker = None;
                self.session += 1;
                self.loaded = false;
                self.inflight = 0;
                self.seeking_revision = None;
                self.playing = false;
                self.seek = None;
                if let Some(output) = &self.output {
                    output.set_playing(false);
                }
                self.clear(0.0);
                self.snapshot.generation = generation;
                self.snapshot.source_id = source_id;
                self.snapshot.state = PlaybackState::None;
                self.snapshot.error = None;
                self.snapshot.error_kind = None;
                Ok(())
            }
            PlaybackCommand::Play { .. } => {
                if self.worker.is_none() {
                    Err(PlaybackError::new(
                        "NO_SOURCE",
                        "Load an audio source first",
                    ))
                } else {
                    if self.snapshot.ended {
                        self.revision += 1;
                        self.seek = Some(0.0);
                        self.clear(0.0);
                    }
                    self.playing = true;
                    if let Some(output) = &self.output {
                        output.set_playing(true);
                    }
                    self.snapshot.state = if self.loaded {
                        PlaybackState::Playing
                    } else {
                        PlaybackState::Buffering
                    };
                    Ok(())
                }
            }
            PlaybackCommand::Pause { .. } => {
                self.playing = false;
                if let Some(output) = &self.output {
                    output.set_playing(false);
                }
                self.snapshot.state = PlaybackState::Paused;
                Ok(())
            }
            PlaybackCommand::Seek { seconds, .. } => {
                if !seconds.is_finite() {
                    Err(PlaybackError::new(
                        "INVALID_ARGUMENT",
                        "Seek time must be finite",
                    ))
                } else if !self.loaded {
                    Err(PlaybackError::new("NO_SOURCE", "Audio source is not ready"))
                } else {
                    self.cancel_reply();
                    self.revision += 1;
                    self.seek = Some(seconds.max(0.0));
                    self.clear(seconds.max(0.0));
                    self.pending_reply = Some(reply);
                    return;
                }
            }
            PlaybackCommand::Volume { volume, .. } => {
                if !volume.is_finite() {
                    Err(PlaybackError::new(
                        "INVALID_ARGUMENT",
                        "Volume must be finite",
                    ))
                } else {
                    self.snapshot.volume = volume.clamp(0.0, 1.0);
                    if let Some(dsp) = &mut self.dsp {
                        dsp.set_volume(self.snapshot.volume);
                    }
                    Ok(())
                }
            }
            PlaybackCommand::Speed { speed, .. } => {
                if !speed.is_finite() {
                    Err(PlaybackError::new(
                        "INVALID_ARGUMENT",
                        "Speed must be finite",
                    ))
                } else {
                    self.snapshot.speed = speed.clamp(0.25, 4.0);
                    if let Some(dsp) = &mut self.dsp {
                        dsp.set_speed(self.snapshot.speed);
                    }
                    Ok(())
                }
            }
            PlaybackCommand::Pitch { semitones, .. } => {
                if !semitones.is_finite() {
                    Err(PlaybackError::new(
                        "INVALID_ARGUMENT",
                        "Pitch must be finite",
                    ))
                } else {
                    self.snapshot.pitch_semitones = semitones.clamp(-12.0, 12.0);
                    if let Some(dsp) = &mut self.dsp {
                        dsp.set_pitch_semitones(self.snapshot.pitch_semitones);
                    }
                    Ok(())
                }
            }
            PlaybackCommand::Loop { enabled, .. } => {
                self.snapshot.loop_enabled = enabled;
                Ok(())
            }
            PlaybackCommand::AudioExclusive { enabled, .. } => {
                if enabled == self.exclusive {
                    Ok(())
                } else {
                    self.change_output(self.device_id.clone(), enabled)
                }
            }
            PlaybackCommand::OutputDevice { device_id, .. } => {
                let requested = if device_id.is_empty() || device_id == "default" {
                    "auto"
                } else {
                    device_id.as_str()
                };
                canonical_device_id(requested).and_then(|id| {
                    // The frontend reapplies its saved device after each load.
                    // Reopening an already active endpoint would discard the PCM
                    // queue and seek the decoder again. Device notifications still
                    // call change_output directly to force a real endpoint reopen.
                    if id == self.device_id
                        && self
                            .output
                            .as_ref()
                            .is_some_and(|output| !output.has_failed())
                        && self.snapshot.error_kind != Some(PlaybackErrorKind::AudioDevice)
                    {
                        Ok(())
                    } else {
                        self.change_output(id, self.exclusive)
                    }
                })
            }
        };
        if let Err(error) = &result
            && matches!(self.snapshot.state, PlaybackState::Buffering)
            && self.worker.is_none()
        {
            self.fail(error.clone(), false);
        }
        self.publish();
        let _ = reply.send(result.map(|()| self.snapshot.clone()));
    }
    fn event(&mut self, event: Event) {
        if event.session != self.session {
            return;
        }
        if event.from_job {
            self.inflight = self.inflight.saturating_sub(1);
        }
        if event.revision != self.revision {
            return;
        }
        match event.result {
            Decoded::Ready { rate, duration } => {
                if self.output.is_none() {
                    match Output::open(&self.device_id, 0.0, self.exclusive) {
                        Ok(output) => self.output = Some(output),
                        Err(e) => {
                            self.worker = None;
                            self.fail(e, true);
                            return;
                        }
                    }
                }
                self.configure_dsp(rate);
                self.loaded = true;
                self.snapshot.duration = duration;
                self.snapshot.state = if self.playing {
                    PlaybackState::Playing
                } else {
                    PlaybackState::Paused
                };
                self.output.as_ref().unwrap().set_playing(self.playing);
                self.publish();
                if let Some(reply) = self.pending_reply.take() {
                    let _ = reply.send(Ok(self.snapshot.clone()));
                }
            }
            Decoded::Pcm {
                samples,
                rate,
                channels,
                mask,
            } => {
                self.stereo_scratch.clear();
                downmix_with_mask(&samples, channels, mask, &mut self.stereo_scratch);
                if let Some(dsp) = &mut self.dsp {
                    dsp.set_rates(rate, self.output.as_ref().unwrap().rate);
                    if let Err(error) = dsp.process(&self.stereo_scratch, &mut self.dsp_scratch) {
                        self.worker = None;
                        self.loaded = false;
                        self.fail(error, false);
                        return;
                    }
                    self.append_pending();
                    self.pending_step =
                        self.snapshot.speed / f64::from(self.output.as_ref().unwrap().rate);
                }
            }
            Decoded::Seeked(position) => {
                self.seeking_revision = None;
                self.clear(position);
                self.publish();
                if let Some(reply) = self.pending_reply.take() {
                    let _ = reply.send(Ok(self.snapshot.clone()));
                }
            }
            Decoded::Eof(duration) => {
                if self.eof {
                    return;
                }
                if duration.is_finite() && duration > 0.0 {
                    self.snapshot.duration = duration;
                }
                self.eof = true;
                if let Some(dsp) = &mut self.dsp {
                    if let Err(error) = dsp.finish(&mut self.dsp_scratch) {
                        self.worker = None;
                        self.loaded = false;
                        self.fail(error, false);
                        return;
                    }
                    self.append_pending();
                }
                self.pending_step =
                    self.snapshot.speed / f64::from(self.output.as_ref().unwrap().rate);
            }
            Decoded::Failed(e) => {
                self.seeking_revision = None;
                self.worker = None;
                self.loaded = false;
                self.fail(e, false);
            }
        }
    }
    fn pump(&mut self) {
        if let Some(output) = &self.output {
            if let Some(message) = output.failure() {
                self.snapshot.audio_device_removed = true;
                self.fail(PlaybackError::new("AUDIO_DEVICE", message), true);
                return;
            }
            if self.pending_offset < self.pending.len() {
                let step = self.pending_step;
                let count = output.push(&self.pending[self.pending_offset..], self.cursor, step);
                self.pending_offset += count * 2;
                self.cursor += count as f64 * step;
                if self.pending_offset >= self.pending.len() {
                    self.pending.clear();
                    self.pending_offset = 0;
                }
            }
        }
        if !self.loaded {
            return;
        }
        let Some(worker) = &self.worker else {
            return;
        };
        if let Some(seconds) = self.seek.take() {
            if worker
                .commands
                .try_send(Job::Seek(self.revision, seconds))
                .is_ok()
            {
                self.inflight += 1;
                self.seeking_revision = Some(self.revision);
            } else {
                self.seek = Some(seconds);
            }
            return;
        }
        if self.seeking_revision.is_some() {
            return;
        }
        if self.eof {
            if self.pending_offset >= self.pending.len()
                && let Some(output) = &self.output
                && output.queued() == 0
                && output.position() + 0.0001 >= self.cursor
            {
                if self.snapshot.loop_enabled {
                    self.revision += 1;
                    self.seek = Some(0.0);
                } else if !self.snapshot.ended {
                    self.snapshot.ended = true;
                    self.snapshot.state = PlaybackState::Paused;
                    self.playing = false;
                    output.set_playing(false);
                    self.publish();
                }
            }
            return;
        }
        let Some(output) = &self.output else {
            return;
        };
        let buffered_frames =
            output.queued() + self.pending.len().saturating_sub(self.pending_offset) / 2;
        let capacity = output.capacity();
        while self.inflight < MAX_INFLIGHT_DECODES
            && buffered_frames.saturating_add(self.inflight * 1024) < capacity
        {
            match worker.commands.try_send(Job::Decode(self.revision)) {
                Ok(()) => self.inflight += 1,
                Err(_) => break,
            }
        }
    }
    fn run(mut self, mailbox: Arc<ControllerMailbox>) {
        #[cfg(windows)]
        let notifications = {
            let wake_mailbox = mailbox.clone();
            crate::device_notifications::DeviceNotifications::start(Arc::new(move || {
                wake_mailbox.notify();
            }))
            .ok()
        };
        #[cfg(windows)]
        let poll_devices = notifications.is_none();
        #[cfg(not(windows))]
        let poll_devices = true;
        let mut published = Instant::now();
        let mut scanned = Instant::now();
        let mut requests = Vec::new();
        let mut events = Vec::new();
        let mut next_timeout: Option<Duration> = None;
        loop {
            mailbox.pop_batch(next_timeout, &mut requests, &mut events);
            let mut shutdown = false;
            for req in requests.drain(..) {
                match req {
                    Request::Execute(generation, command, reply) => {
                        self.command(generation, command, reply);
                    }
                    Request::Devices(reply) => {
                        let _ = reply.send(list_devices());
                    }
                    Request::Shutdown => {
                        shutdown = true;
                        break;
                    }
                }
            }
            if shutdown {
                break;
            }
            for event in events.drain(..) {
                self.event(event);
            }
            #[cfg(windows)]
            if let Some(notifications) = &notifications {
                use crate::device_notifications::{ADDED, DEFAULT_CHANGED, REMOVED};
                let flags = notifications.take();
                if flags != 0 {
                    self.snapshot.audio_device_added = flags & ADDED != 0;
                    self.snapshot.audio_device_removed = flags & REMOVED != 0;
                    if flags & DEFAULT_CHANGED != 0 && self.device_id == "auto" && self.loaded {
                        if let Err(error) = self.change_output("auto".into(), self.exclusive) {
                            self.fail(error, true);
                        }
                    } else if flags & REMOVED != 0
                        && self.loaded
                        && self.device_id != "auto"
                        && let Ok(devices) = list_devices()
                        && !devices.iter().any(|device| device.id == self.device_id)
                    {
                        self.fail(
                            PlaybackError::new(
                                "AUDIO_DEVICE",
                                "Selected audio output device was removed",
                            ),
                            true,
                        );
                    }
                    self.publish();
                }
            }
            self.pump();
            let snapshot_interval = Duration::from_millis(250);
            if self.playing && published.elapsed() >= snapshot_interval {
                self.publish();
                published = Instant::now();
            }
            if poll_devices && scanned.elapsed() >= Duration::from_secs(1) {
                if let Ok(devices) = list_devices() {
                    let default_device = devices
                        .iter()
                        .find(|device| device.id == "auto")
                        .map(|device| device.description.clone())
                        .unwrap_or_default();
                    let ids: Vec<_> = devices.into_iter().map(|d| d.id).collect();
                    if !self.devices.is_empty() {
                        self.snapshot.audio_device_added =
                            ids.iter().any(|id| !self.devices.contains(id));
                        self.snapshot.audio_device_removed =
                            self.devices.iter().any(|id| !ids.contains(id));
                        if self.snapshot.audio_device_added || self.snapshot.audio_device_removed {
                            self.publish();
                        }
                    }
                    if !self.default_device.is_empty()
                        && default_device != self.default_device
                        && self.device_id == "auto"
                        && self.loaded
                        && let Err(error) = self.change_output("auto".into(), self.exclusive)
                    {
                        self.fail(error, true);
                    }
                    if self.loaded && self.device_id != "auto" && !ids.contains(&self.device_id) {
                        self.fail(
                            PlaybackError::new(
                                "AUDIO_DEVICE",
                                "Selected audio output device was removed",
                            ),
                            true,
                        );
                    }
                    self.devices = ids;
                    self.default_device = default_device;
                }
                scanned = Instant::now();
            }

            let draining_eof = self.playing && self.eof && !self.snapshot.ended;
            let until_snapshot = snapshot_interval.saturating_sub(published.elapsed());
            let mut wait: Option<Duration> =
                if self.playing && self.pending_offset < self.pending.len() {
                    Some(Duration::from_millis(10).min(until_snapshot))
                } else if draining_eof {
                    let remaining_frames = self.output.as_ref().map_or(0, Output::queued);
                    let tail_threshold = self.output.as_ref().map_or(0, |o| o.rate as usize / 10);
                    let drain_poll = if remaining_frames <= tail_threshold {
                        Duration::from_millis(10)
                    } else {
                        until_snapshot
                    };
                    Some(drain_poll.min(until_snapshot).max(Duration::from_millis(1)))
                } else if self.playing {
                    Some(until_snapshot.max(Duration::from_millis(1)))
                } else {
                    None
                };
            if poll_devices {
                let until_scan = Duration::from_secs(1).saturating_sub(scanned.elapsed());
                wait = Some(wait.map_or(until_scan, |w| w.min(until_scan)));
            }
            next_timeout = wait;
        }
        self.cancel_reply();
    }
}

fn spawn_decoder(
    session: u64,
    url: String,
    headers: std::collections::HashMap<String, String>,
    config: DecoderRuntimeConfig,
    mailbox: Arc<ControllerMailbox>,
    workers: Arc<AtomicUsize>,
) -> Result<Worker> {
    // Sources have finite HTTP timeouts; cap abandoned, blocked readers during rapid track changes.
    if workers.fetch_add(1, Ordering::AcqRel) >= 4 {
        workers.fetch_sub(1, Ordering::AcqRel);
        return Err(PlaybackError::new(
            "SOURCE_BUSY",
            "Previous audio reads are still closing; retry shortly",
        ));
    }
    let (commands, jobs) = mpsc::sync_channel(8);
    let cancelled = Arc::new(AtomicBool::new(false));
    let stop = cancelled.clone();
    let count = workers.clone();
    if let Err(e) = thread::Builder::new()
        .name("baka-audio-decode".into())
        // AC-4 transform initialization uses large fixed scratch arrays.
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            struct Permit(Arc<AtomicUsize>);
            impl Drop for Permit {
                fn drop(&mut self) {
                    self.0.fetch_sub(1, Ordering::AcqRel);
                }
            }
            let _permit = Permit(count);
            let send = |revision, from_job, result| {
                if !stop.load(Ordering::Acquire) {
                    mailbox.send_event(Event {
                        session,
                        revision,
                        from_job,
                        result,
                    });
                }
            };
            let opened = AudioSource::open(&url, &headers)
                .map_err(|e| PlaybackError::new("SOURCE_IO", e.to_string()))
                .and_then(|source| open_decoder(source, &url, &config));
            let mut decoder: Box<dyn AudioDecoder> = match opened {
                Ok(decoder) => decoder,
                Err(e) => {
                    send(0, false, Decoded::Failed(e));
                    return;
                }
            };
            send(
                0,
                false,
                Decoded::Ready {
                    rate: decoder.sample_rate(),
                    duration: decoder.duration_secs(),
                },
            );
            while !stop.load(Ordering::Acquire) {
                let Ok(job) = jobs.recv() else {
                    break;
                };
                if stop.load(Ordering::Acquire) {
                    break;
                }
                match job {
                    Job::Decode(revision) => {
                        let mut samples = Vec::new();
                        let result = match decoder.next_frame(&mut samples) {
                            Ok(true) => Decoded::Pcm {
                                samples,
                                rate: decoder.sample_rate(),
                                channels: decoder.channels(),
                                mask: decoder.channel_mask(),
                            },
                            Ok(false) => Decoded::Eof(decoder.duration_secs()),
                            Err(e) => Decoded::Failed(e),
                        };
                        send(revision, true, result);
                    }
                    Job::Seek(revision, seconds) => send(
                        revision,
                        true,
                        match decoder.seek_secs(seconds) {
                            Ok(position) => Decoded::Seeked(position),
                            Err(e) => Decoded::Failed(e),
                        },
                    ),
                }
            }
        })
    {
        workers.fetch_sub(1, Ordering::AcqRel);
        return Err(PlaybackError::new("AUDIO_THREAD", e.to_string()));
    }
    Ok(Worker {
        commands,
        cancelled,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn device_notification_before_idle_wait_is_not_lost() {
        let mailbox = Arc::new(ControllerMailbox::new());
        mailbox.notify();
        let worker_mailbox = mailbox.clone();
        let (finished, completion) = mpsc::channel();
        let thread = thread::spawn(move || {
            worker_mailbox.pop_batch(None, &mut Vec::new(), &mut Vec::new());
            finished.send(()).unwrap();
        });
        let notified = completion.recv_timeout(Duration::from_millis(500)).is_ok();
        if !notified {
            mailbox.send_request(Request::Shutdown);
        }
        thread.join().unwrap();
        assert!(
            notified,
            "idle controller lost an already published device notification"
        );
    }
    #[tokio::test]
    async fn stale_commands_and_exclusive_are_explicit_errors() {
        let backend =
            RustNativePlaybackBackend::new(DecoderRuntimeConfig::default(), Arc::new(|_| {}))
                .unwrap();
        backend
            .execute(
                2,
                PlaybackCommand::Stop {
                    source_id: "new".into(),
                },
            )
            .await
            .unwrap();
        let error = backend
            .execute(
                1,
                PlaybackCommand::Play {
                    source_id: "old".into(),
                },
            )
            .await
            .unwrap_err();
        assert_eq!(error.code, "STALE_GENERATION");
        assert_eq!(backend.capabilities().supports_exclusive, cfg!(windows));
        let fresh =
            RustNativePlaybackBackend::new(DecoderRuntimeConfig::default(), Arc::new(|_| {}))
                .unwrap();
        for device_id in ["", "default", "auto"] {
            fresh
                .execute(
                    0,
                    PlaybackCommand::OutputDevice {
                        source_id: "".into(),
                        device_id: device_id.into(),
                    },
                )
                .await
                .unwrap();
        }
        #[cfg(not(windows))]
        {
            let error = backend
                .execute(
                    2,
                    PlaybackCommand::AudioExclusive {
                        source_id: "new".into(),
                        enabled: true,
                    },
                )
                .await
                .unwrap_err();
            assert_eq!(error.code, "UNSUPPORTED_EXCLUSIVE");
        }
    }
    #[test]
    fn stale_source_stop_and_late_decoder_events_cannot_replace_active_source() {
        let mut controller = Controller::new(
            DecoderRuntimeConfig::default(),
            Arc::new(|_| {}),
            Arc::new(ControllerMailbox::new()),
        );
        controller.snapshot.generation = 3;
        controller.snapshot.source_id = "active".into();
        controller.session = 7;
        let (tx, mut rx) = oneshot::channel();
        controller.command(
            4,
            PlaybackCommand::Stop {
                source_id: "old".into(),
            },
            tx,
        );
        assert_eq!(rx.try_recv().unwrap().unwrap_err().code, "STALE_GENERATION");
        controller.event(Event {
            session: 6,
            revision: 0,
            from_job: false,
            result: Decoded::Failed(PlaybackError::new("IO", "late failure")),
        });
        assert_eq!(controller.snapshot.generation, 3);
        assert_eq!(controller.snapshot.source_id, "active");
        assert!(controller.snapshot.error.is_none());
    }
    #[tokio::test]
    async fn stop_is_responsive_while_source_http_open_is_blocked() {
        use std::io::Read;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (accepted_tx, accepted_rx) = oneshot::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut bytes = [0; 4096];
            let _ = socket.read(&mut bytes);
            let _ = accepted_tx.send(());
            let _ = release_rx.recv_timeout(Duration::from_secs(3));
        });
        let backend = Arc::new(
            RustNativePlaybackBackend::new(DecoderRuntimeConfig::default(), Arc::new(|_| {}))
                .unwrap(),
        );
        let loading = backend.clone();
        let task = tokio::spawn(async move {
            loading
                .execute(
                    1,
                    PlaybackCommand::Load {
                        source_id: "blocked".into(),
                        url: format!("http://{address}/track.wav"),
                        headers: Default::default(),
                    },
                )
                .await
        });
        tokio::time::timeout(Duration::from_secs(3), accepted_rx)
            .await
            .unwrap()
            .unwrap();
        let stopped = tokio::time::timeout(
            Duration::from_millis(500),
            backend.execute(
                2,
                PlaybackCommand::Stop {
                    source_id: "blocked".into(),
                },
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(stopped.state, PlaybackState::None);
        assert_eq!(task.await.unwrap().unwrap_err().code, "STALE_GENERATION");
        release_tx.send(()).unwrap();
        server.join().unwrap();
    }
    async fn hardware_probe(exclusive: bool) {
        use std::io::Write;
        let path = std::env::temp_dir().join(format!(
            "baka-audio-probe-{}-{}.wav",
            std::process::id(),
            exclusive
        ));
        let mut file = std::fs::File::create(&path).unwrap();
        let frames = 48_000u32 * 2;
        let bytes = frames * 4;
        file.write_all(b"RIFF").unwrap();
        file.write_all(&(36 + bytes).to_le_bytes()).unwrap();
        file.write_all(b"WAVEfmt ").unwrap();
        file.write_all(&16u32.to_le_bytes()).unwrap();
        file.write_all(&1u16.to_le_bytes()).unwrap();
        file.write_all(&2u16.to_le_bytes()).unwrap();
        file.write_all(&48_000u32.to_le_bytes()).unwrap();
        file.write_all(&192_000u32.to_le_bytes()).unwrap();
        file.write_all(&4u16.to_le_bytes()).unwrap();
        file.write_all(&16u16.to_le_bytes()).unwrap();
        file.write_all(b"data").unwrap();
        file.write_all(&bytes.to_le_bytes()).unwrap();
        for index in 0..frames {
            let value =
                ((index as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 1024.0) as i16;
            file.write_all(&value.to_le_bytes()).unwrap();
            file.write_all(&value.to_le_bytes()).unwrap();
        }
        drop(file);
        let latest = Arc::new(std::sync::Mutex::new(PlaybackSnapshot::default()));
        let sink = latest.clone();
        let backend = RustNativePlaybackBackend::new(
            DecoderRuntimeConfig::default(),
            Arc::new(move |snapshot| {
                *sink.lock().unwrap() = snapshot;
            }),
        )
        .unwrap();
        if exclusive {
            backend
                .execute(
                    0,
                    PlaybackCommand::AudioExclusive {
                        source_id: "".into(),
                        enabled: true,
                    },
                )
                .await
                .unwrap();
        }
        let source = "probe".to_owned();
        backend
            .execute(
                1,
                PlaybackCommand::Load {
                    source_id: source.clone(),
                    url: path.to_string_lossy().into(),
                    headers: Default::default(),
                },
            )
            .await
            .unwrap();
        backend
            .execute(
                1,
                PlaybackCommand::Play {
                    source_id: source.clone(),
                },
            )
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(400)).await;
        let paused = backend
            .execute(
                1,
                PlaybackCommand::Pause {
                    source_id: source.clone(),
                },
            )
            .await
            .unwrap();
        assert!(
            paused.current_time > 0.05 && paused.current_time < 1.0,
            "hardware clock did not progress: {}",
            paused.current_time
        );
        tokio::time::sleep(Duration::from_millis(150)).await;
        let paused_again = backend
            .execute(
                1,
                PlaybackCommand::Pause {
                    source_id: source.clone(),
                },
            )
            .await
            .unwrap();
        assert!((paused.current_time - paused_again.current_time).abs() < 0.01);
        let seeked = backend
            .execute(
                1,
                PlaybackCommand::Seek {
                    source_id: source.clone(),
                    seconds: 1.8,
                },
            )
            .await
            .unwrap();
        assert!((seeked.current_time - 1.8).abs() < 0.1);
        backend
            .execute(
                1,
                PlaybackCommand::Play {
                    source_id: source.clone(),
                },
            )
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                {
                    let snapshot = latest.lock().unwrap();
                    assert!(
                        snapshot.error.is_none(),
                        "hardware playback failed: {:?}",
                        snapshot.error
                    );
                    if snapshot.ended {
                        break;
                    }
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("EOF was not published after hardware drain");
        backend
            .execute(2, PlaybackCommand::Stop { source_id: source })
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn unity_ratio_controller_does_not_publish_idle_snapshots_and_pipelines_eof() {
        let count = Arc::new(AtomicUsize::new(0));
        let seen = count.clone();
        let backend = RustNativePlaybackBackend::new(
            DecoderRuntimeConfig::default(),
            Arc::new(move |_| {
                seen.fetch_add(1, Ordering::Relaxed);
            }),
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(320));
        assert_eq!(count.load(Ordering::Relaxed), 0);
        drop(backend);
    }
    #[tokio::test]
    #[ignore = "Requires a real output device; run explicitly"]
    async fn hardware_shared_play_pause_seek_and_eof() {
        hardware_probe(false).await;
    }
    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "Requires a Windows output device supporting WASAPI exclusive mode"]
    async fn hardware_exclusive_play_pause_seek_and_eof() {
        hardware_probe(true).await;
    }
}
