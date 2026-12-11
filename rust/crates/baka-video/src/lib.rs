//! Dolby Vision Profile 5/8 playback with native audio as the presentation clock.
//! Frames are GPU tone-mapped to SDR BT.709 RGBA8, never advertised as HDR output.
mod container;

use baka_audio_engine::{
    RustNativePlaybackBackend, decoders::DecoderRuntimeConfig, source::AudioSource,
};
use baka_dovi_core::{
    DoviGpuUniforms, DoviPipeline, OutputTarget, extract_rpu_nalus_from_hvcc_sample,
};
use baka_dovi_gpu::{DoviGpuRenderer, P010FrameView};
use baka_dovi_hwdec::{HevcDecoderConfig, open_native_hevc_decoder};
use baka_playback::{PlaybackBackend, PlaybackCommand, PlaybackSnapshot, PlaybackState};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    io::{Read, Seek, SeekFrom},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::Notify;

const MAX_PIXELS: u64 = 4096 * 2160;
static WORKERS: AtomicUsize = AtomicUsize::new(0);

/// Inspect actual MP4 configuration rather than trusting plugin quality labels.
/// Call from a blocking worker; HTTP input remains Range-based and bounded.
pub fn probe(url: &str, headers: &HashMap<String, String>) -> Result<bool, String> {
    let mut source = AudioSource::open(url, headers).map_err(|e| e.to_string())?;
    let head = source.peek_head(16).map_err(|e| e.to_string())?;
    if !matches!(head.get(4..8), Some(b"ftyp" | b"moov" | b"free" | b"wide")) {
        return Ok(false);
    }
    let total = source.byte_len();
    match container::metadata(&mut source, total) {
        Ok((track, _)) => Ok(track.dovi_config.is_some()),
        Err(error) if error.contains("no HEVC/Dolby Vision video track") => Ok(false),
        Err(error) => Err(error),
    }
}

#[derive(Clone)]
pub struct Frame {
    pub id: u64,
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<[u8]>,
}
struct Clock {
    snapshot: PlaybackSnapshot,
    received: Instant,
}
#[derive(Clone, Copy, Default)]
struct Picture {
    visible: Option<bool>,
    visibility_serial: u64,
    epoch: u64,
    seek_revision: u64,
    target: Option<f64>,
}
impl Picture {
    fn restart(
        self,
        track: &baka_dovi_container::DoviTrack,
        pts: &[i64],
        audio_time: f64,
        last_pts: f64,
    ) -> (f64, usize) {
        let target = self.target.unwrap_or(audio_time).min(last_pts);
        (target, container::sync_before(track, pts, target))
    }
}
#[derive(Default)]
struct PresentationUpdates {
    revision: Mutex<u64>,
    renderer: Condvar,
    consumer: Notify,
}
impl PresentationUpdates {
    fn current(&self) -> u64 {
        *self.revision.lock().unwrap()
    }
    fn publish(&self) {
        let mut revision = self.revision.lock().unwrap();
        *revision = revision.wrapping_add(1);
        drop(revision);
        self.renderer.notify_one();
        self.consumer.notify_waiters();
    }
    fn park_renderer(&self, seen: u64) {
        drop(
            self.renderer
                .wait_while(self.revision.lock().unwrap(), |revision| *revision == seen)
                .unwrap(),
        );
    }
    async fn after(&self, seen: Option<u64>, canceled: &AtomicBool) -> Option<u64> {
        loop {
            let changed = self.consumer.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let revision = self.current();
            if canceled.load(Ordering::Acquire) {
                return None;
            }
            if Some(revision) != seen {
                return Some(revision);
            }
            changed.await;
        }
    }
}
struct Shared {
    clock: Mutex<Clock>,
    frame: Mutex<Option<Frame>>,
    fatal: Mutex<Option<String>>,
    picture: Mutex<Picture>,
    validated: AtomicBool,
    render_finished: AtomicBool,
    ready: AtomicU64,
    changed: Notify,
    presentation: PresentationUpdates,
    canceled: AtomicBool,
}
impl Shared {
    fn new(snapshot: PlaybackSnapshot) -> Self {
        Self {
            clock: Mutex::new(Clock {
                snapshot,
                received: Instant::now(),
            }),
            frame: Mutex::new(None),
            fatal: Mutex::new(None),
            picture: Mutex::new(Picture::default()),
            validated: AtomicBool::new(false),
            render_finished: AtomicBool::new(false),
            ready: AtomicU64::new(u64::MAX),
            changed: Notify::new(),
            presentation: PresentationUpdates::default(),
            canceled: AtomicBool::new(false),
        }
    }
    fn update_clock(&self, snapshot: PlaybackSnapshot) {
        *self.clock.lock().unwrap() = Clock {
            snapshot,
            received: Instant::now(),
        };
        if self.picture.lock().unwrap().visible == Some(true) {
            self.presentation.publish();
        }
    }
    fn visibility(&self, serial: u64, visible: bool) {
        let mut picture = self.picture.lock().unwrap();
        if serial <= picture.visibility_serial {
            return;
        }
        picture.visibility_serial = serial;
        if picture.visible == Some(visible) {
            return;
        }
        picture.visible = Some(visible);
        picture.epoch += 1;
        picture.target = None;
        *self.frame.lock().unwrap() = None;
        drop(picture);
        self.presentation.publish();
        self.changed.notify_waiters();
    }
    fn seek_picture(&self, seconds: f64) -> u64 {
        let mut picture = self.picture.lock().unwrap();
        picture.epoch += 1;
        picture.seek_revision += 1;
        picture.target = Some(seconds);
        let revision = picture.seek_revision;
        drop(picture);
        self.presentation.publish();
        revision
    }
    fn picture_ready(&self, revision: u64) -> bool {
        self.ready.load(Ordering::Acquire) == revision
            || (self.validated.load(Ordering::Acquire)
                && self.picture.lock().unwrap().visible == Some(false))
    }
    fn visible_picture(&self) -> Option<Picture> {
        let picture = *self.picture.lock().unwrap();
        (picture.visible == Some(true) && !self.canceled.load(Ordering::Acquire)).then_some(picture)
    }
    fn current_picture(&self, epoch: u64) -> bool {
        self.visible_picture()
            .is_some_and(|picture| picture.epoch == epoch)
    }
    fn publish_frame(&self, epoch: u64, frame: Frame, first: bool) -> bool {
        let picture = self.picture.lock().unwrap();
        if picture.epoch != epoch
            || picture.visible != Some(true)
            || self.canceled.load(Ordering::Acquire)
        {
            return false;
        }
        *self.frame.lock().unwrap() = Some(frame);
        if first {
            self.ready.store(picture.seek_revision, Ordering::Release);
            self.changed.notify_waiters();
        }
        drop(picture);
        self.presentation.publish();
        true
    }
    fn fail(&self, error: String) {
        *self.fatal.lock().unwrap() = Some(error);
        self.presentation.publish();
        self.changed.notify_waiters();
    }
    fn cancel(&self) {
        self.canceled.store(true, Ordering::Release);
        self.presentation.publish();
        self.changed.notify_waiters();
    }
    fn finish_render(&self) {
        self.render_finished.store(true, Ordering::Release);
        self.changed.notify_waiters();
    }
    async fn wait_for_render_exit(&self) {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if self.render_finished.load(Ordering::Acquire) {
                return;
            }
            changed.await;
        }
    }
    fn time(&self) -> (PlaybackState, f64) {
        let clock = self.clock.lock().unwrap();
        let extra = if clock.snapshot.state == PlaybackState::Playing {
            clock.received.elapsed().as_secs_f64().min(0.25) * clock.snapshot.speed
        } else {
            0.0
        };
        (clock.snapshot.state, clock.snapshot.current_time + extra)
    }
    fn render_time(&self, priming: bool, drained: bool) -> Option<f64> {
        let (state, time) = self.time();
        (!drained && (priming || state == PlaybackState::Playing)).then_some(time)
    }
}

pub struct Session {
    shared: Arc<Shared>,
    audio: RustNativePlaybackBackend,
    source_id: String,
    commands: tokio::sync::Mutex<()>,
}
impl Session {
    pub fn open(
        source_id: String,
        url: String,
        headers: HashMap<String, String>,
        volume: f64,
        config: DecoderRuntimeConfig,
    ) -> Result<Arc<Self>, String> {
        Self::open_with_surface(source_id, url, headers, volume, config, Some(true))
    }
    pub fn open_with_surface(
        source_id: String,
        url: String,
        headers: HashMap<String, String>,
        volume: f64,
        config: DecoderRuntimeConfig,
        visible: Option<bool>,
    ) -> Result<Arc<Self>, String> {
        if WORKERS.fetch_add(1, Ordering::AcqRel) >= 2 {
            WORKERS.fetch_sub(1, Ordering::AcqRel);
            return Err("Previous native video decoder is still stopping".into());
        }
        let shared = Arc::new(Shared::new(PlaybackSnapshot {
            source_id: source_id.clone(),
            state: PlaybackState::Buffering,
            ..Default::default()
        }));
        shared.picture.lock().unwrap().visible = visible;
        let callback = shared.clone();
        let audio = match RustNativePlaybackBackend::new(
            config,
            Arc::new(move |snapshot| callback.update_clock(snapshot)),
        ) {
            Ok(audio) => audio,
            Err(error) => {
                WORKERS.fetch_sub(1, Ordering::AcqRel);
                return Err(error.to_string());
            }
        };
        let session = Arc::new(Self {
            shared: shared.clone(),
            audio,
            source_id,
            commands: tokio::sync::Mutex::new(()),
        });
        let video_url = url.clone();
        let video_headers = headers.clone();
        if let Err(error) = std::thread::Builder::new()
            .name("baka-dovi-video".into())
            .spawn(move || {
                struct Permit<'a>(&'a Shared);
                impl Drop for Permit<'_> {
                    fn drop(&mut self) {
                        WORKERS.fetch_sub(1, Ordering::AcqRel);
                        self.0.finish_render();
                    }
                }
                let _permit = Permit(&shared);
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    render(&shared, &video_url, &video_headers)
                }));
                match result {
                    Ok(Err(error)) => shared.fail(error),
                    Err(_) => shared.fail("Native Dolby Vision renderer panicked".into()),
                    _ => {}
                }
            })
        {
            WORKERS.fetch_sub(1, Ordering::AcqRel);
            return Err(error.to_string());
        }
        let startup = session.clone();
        tokio::spawn(async move {
            let _guard = startup.commands.lock().await;
            let result = async {
                startup.wait_ready(0).await?;
                startup
                    .execute(PlaybackCommand::Load {
                        source_id: startup.source_id.clone(),
                        url,
                        headers,
                    })
                    .await?;
                if startup.shared.canceled.load(Ordering::Acquire) {
                    return Err("Video session closed".into());
                }
                startup
                    .execute(PlaybackCommand::Volume {
                        source_id: startup.source_id.clone(),
                        volume,
                    })
                    .await?;
                startup
                    .execute(PlaybackCommand::Play {
                        source_id: startup.source_id.clone(),
                    })
                    .await?;
                Ok::<_, String>(())
            }
            .await;
            if let Err(error) = result {
                if !startup.shared.canceled.load(Ordering::Acquire) {
                    startup.shared.fail(error);
                }
            }
        });
        let monitor = session.clone();
        tokio::spawn(async move {
            loop {
                let changed = monitor.shared.changed.notified();
                tokio::pin!(changed);
                changed.as_mut().enable();
                if monitor.shared.canceled.load(Ordering::Acquire) {
                    break;
                }
                if monitor.shared.fatal.lock().unwrap().is_some() {
                    let _ = monitor
                        .execute(PlaybackCommand::Stop {
                            source_id: monitor.source_id.clone(),
                        })
                        .await;
                    break;
                }
                changed.await;
            }
        });
        Ok(session)
    }
    async fn execute(&self, command: PlaybackCommand) -> Result<(), String> {
        if !matches!(command, PlaybackCommand::Stop { .. }) {
            if self.shared.canceled.load(Ordering::Acquire) {
                return Err("Video session closed".into());
            }
            if let Some(error) = self.shared.fatal.lock().unwrap().clone() {
                return Err(error);
            }
        }
        self.audio
            .execute(1, command)
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    async fn wait_ready(&self, revision: u64) -> Result<(), String> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(45);
        loop {
            let changed = self.shared.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if self.shared.canceled.load(Ordering::Acquire) {
                return Err("Video session closed".into());
            }
            if let Some(error) = self.shared.fatal.lock().unwrap().clone() {
                return Err(error);
            }
            if self.shared.picture_ready(revision) {
                return Ok(());
            }
            tokio::time::timeout_at(deadline, changed)
                .await
                .map_err(|_| "Timed out preparing native video frame")?;
        }
    }
    pub fn snapshot(&self) -> PlaybackSnapshot {
        let mut snapshot = self.shared.clock.lock().unwrap().snapshot.clone();
        if let Some(error) = self.shared.fatal.lock().unwrap().clone() {
            snapshot.state = PlaybackState::Error;
            snapshot.error = Some(error);
        }
        snapshot
    }
    pub fn frame(&self) -> Option<Frame> {
        self.shared.frame.lock().unwrap().clone()
    }
    pub fn set_visibility(
        &self,
        source_id: &str,
        serial: u64,
        visible: bool,
    ) -> Result<(), String> {
        if source_id != self.source_id || self.shared.canceled.load(Ordering::Acquire) {
            return Err("Native video visibility belongs to an inactive source".into());
        }
        self.shared.visibility(serial, visible);
        Ok(())
    }
    pub async fn presentation_after(&self, seen: Option<u64>) -> Option<u64> {
        self.shared
            .presentation
            .after(seen, &self.shared.canceled)
            .await
    }
    pub async fn command(&self, command: PlaybackCommand) -> Result<(), String> {
        let _guard = self.commands.lock().await;
        if self.shared.canceled.load(Ordering::Acquire) {
            return Err("Video session closed".into());
        }
        match command {
            PlaybackCommand::Seek { source_id, seconds } => {
                if source_id != self.source_id || !seconds.is_finite() {
                    return Err("Invalid video seek".into());
                }
                let playing = self.snapshot().state == PlaybackState::Playing;
                self.execute(PlaybackCommand::Pause {
                    source_id: source_id.clone(),
                })
                .await?;
                self.execute(PlaybackCommand::Seek {
                    source_id: source_id.clone(),
                    seconds,
                })
                .await?;
                let revision = self.shared.seek_picture(self.snapshot().current_time);
                self.wait_ready(revision).await?;
                if playing {
                    self.execute(PlaybackCommand::Play { source_id }).await?;
                }
                Ok(())
            }
            PlaybackCommand::Play { ref source_id }
            | PlaybackCommand::Pause { ref source_id }
            | PlaybackCommand::Volume { ref source_id, .. }
            | PlaybackCommand::Speed { ref source_id, .. }
                if source_id == &self.source_id =>
            {
                self.execute(command).await
            }
            _ => Err("Unsupported native video command".into()),
        }
    }
    pub async fn close(&self) {
        self.shared.cancel();
        // Stop interrupts pending audio load/seek replies before waiting for the
        // startup/command guard. A second stop fences any already-submitted work.
        let _ = self
            .execute(PlaybackCommand::Stop {
                source_id: self.source_id.clone(),
            })
            .await;
        let _guard = self.commands.lock().await;
        let _ = self
            .execute(PlaybackCommand::Stop {
                source_id: self.source_id.clone(),
            })
            .await;
        *self.shared.frame.lock().unwrap() = None;
        self.shared.wait_for_render_exit().await;
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.shared.cancel();
    }
}

fn render(shared: &Shared, url: &str, headers: &HashMap<String, String>) -> Result<(), String> {
    if shared.canceled.load(Ordering::Acquire) {
        return Ok(());
    }
    let mut source = AudioSource::open(url, headers).map_err(|e| e.to_string())?;
    let total = source.byte_len();
    let (track, pts) = container::metadata(&mut source, total)?;
    if track.samples.is_empty() {
        return Err("Native Dolby Vision requires an indexed progressive MP4".into());
    }
    let config = track
        .dovi_config
        .ok_or("Video has no Dolby Vision configuration")?;
    if !matches!(config.dv_profile, 5 | 8) || config.el_present_flag {
        return Err("Native video supports single-layer Dolby Vision Profile 5 and 8".into());
    }
    if track.companion_audio.is_empty() {
        return Err("Native video currently requires a companion audio track".into());
    }
    if u64::from(track.width) * u64::from(track.height) > MAX_PIXELS {
        return Err("Native SDR frame transport supports up to 4096 × 2160 pixels".into());
    }
    let decoder_config = || HevcDecoderConfig {
        width: track.width.into(),
        height: track.height.into(),
        hvcc: track.hvcc_bytes.clone(),
        nal_length_size: track.nal_length_size as u8,
        full_range: config.dv_profile == 5,
    };
    if shared.canceled.load(Ordering::Acquire) {
        return Ok(());
    }
    shared.validated.store(true, Ordering::Release);
    shared.changed.notify_waiters();
    let last_pts = pts.iter().copied().max().unwrap_or(0) as f64 / 10_000_000.0;
    let mut decoder = None;
    let mut gpu = None;
    let mut pipeline = DoviPipeline::new();
    let mut uniforms = BTreeMap::<i64, DoviGpuUniforms>::new();
    let mut queue = VecDeque::new();
    let mut input = 0usize;
    let mut epoch = None;
    let mut target = 0.0;
    let mut first = true;
    let mut flushed = false;
    let mut frame_id = 0u64;
    let mut sample = Vec::new();
    loop {
        let seen = shared.presentation.current();
        if shared.canceled.load(Ordering::Acquire) {
            return Ok(());
        }
        let Some(picture) = shared.visible_picture() else {
            if epoch.take().is_some() {
                decoder = None;
                queue.clear();
                uniforms.clear();
            }
            shared.presentation.park_renderer(seen);
            continue;
        };
        if Some(picture.epoch) != epoch {
            epoch = Some(picture.epoch);
            first = true;
            decoder = Some(open_native_hevc_decoder(decoder_config()).map_err(|e| e.to_string())?);
            pipeline.reset();
            uniforms.clear();
            queue.clear();
            flushed = false;
            (target, input) = picture.restart(&track, &pts, shared.time().1, last_pts);
            continue;
        }
        let decoder = decoder.as_mut().unwrap();
        let Some(clock) = shared.render_time(first, flushed && queue.is_empty()) else {
            shared.presentation.park_renderer(seen);
            continue;
        };
        if queue.is_empty() {
            if let Some(entry) = track.samples.get(input) {
                if entry.size as usize > container::MAX_SAMPLE
                    || entry
                        .offset
                        .checked_add(entry.size as u64)
                        .is_none_or(|end| end > total)
                {
                    return Err("Video sample exceeds bounded source extent".into());
                }
                sample.resize(entry.size as usize, 0);
                source
                    .seek(SeekFrom::Start(entry.offset))
                    .map_err(|e| e.to_string())?;
                source.read_exact(&mut sample).map_err(|e| e.to_string())?;
                if !shared.current_picture(picture.epoch) {
                    continue;
                }
                for rpu in extract_rpu_nalus_from_hvcc_sample(&sample, track.nal_length_size) {
                    pipeline.push_rpu_nalu(rpu).map_err(|e| e.to_string())?;
                }
                let uniform = pipeline
                    .build_gpu_uniforms(OutputTarget::SdrBt709 { peak_nits: 203.0 })
                    .ok_or("Video sample has no reusable Dolby Vision RPU metadata")?;
                uniforms.insert(pts[input], uniform);
                if uniforms.len() > 128 {
                    return Err("Hardware decoder retained too many pending frames".into());
                }
                queue.extend(
                    decoder
                        .push_access_unit(&sample, pts[input])
                        .map_err(|e| e.to_string())?,
                );
                input += 1;
            } else {
                queue.extend(decoder.flush().map_err(|e| e.to_string())?);
                flushed = true;
            }
            if queue.len() > 64 {
                return Err("Hardware decoder returned too many frames".into());
            }
            continue;
        }
        let decoded = queue.front().unwrap();
        let seconds = decoded.pts as f64 / 10_000_000.0;
        if seconds + 0.001 < target || (!first && seconds < clock - 0.12) {
            let discarded = queue.pop_front().unwrap();
            uniforms.remove(&discarded.pts);
            decoder.recycle_frame(discarded);
            continue;
        }
        if !first && seconds > clock + 0.015 {
            std::thread::sleep(Duration::from_millis(3));
            continue;
        }
        let decoded = queue.pop_front().unwrap();
        if decoded.width != u32::from(track.width) || decoded.height != u32::from(track.height) {
            return Err("Video dimensions changed during decoding".into());
        }
        let uniform = uniforms
            .remove(&decoded.pts)
            .ok_or("Decoded frame has no matching Dolby Vision metadata timestamp")?;
        let mut rgba = Vec::new();
        if !shared.current_picture(picture.epoch) {
            decoder.recycle_frame(decoded);
            continue;
        }
        if gpu.is_none() {
            gpu = Some(
                DoviGpuRenderer::new_headless(wgpu::TextureFormat::Rgba8Unorm)
                    .map_err(|e| e.to_string())?,
            );
            if !shared.current_picture(picture.epoch) {
                decoder.recycle_frame(decoded);
                continue;
            }
        }
        let gpu = gpu.as_mut().unwrap();
        gpu.render_to_rgba8_into(
            &P010FrameView {
                width: decoded.width,
                height: decoded.height,
                y_plane: &decoded.y_plane,
                y_stride_px: decoded.y_stride_px,
                uv_plane: &decoded.uv_plane,
                uv_stride_px: decoded.uv_stride_px,
            },
            &uniform,
            &mut rgba,
        )
        .map_err(|e| e.to_string())?;
        frame_id += 1;
        let published = shared.publish_frame(
            picture.epoch,
            Frame {
                id: frame_id,
                width: decoded.width,
                height: decoded.height,
                rgba: rgba.into(),
            },
            first,
        );
        decoder.recycle_frame(decoded);
        if published {
            first = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn audio_clock_extrapolates_only_while_playing_and_caps_stale_snapshots() {
        let shared = Shared::new(PlaybackSnapshot {
            state: PlaybackState::Playing,
            current_time: 5.0,
            speed: 2.0,
            ..Default::default()
        });
        shared.clock.lock().unwrap().received = Instant::now() - Duration::from_secs(2);
        assert_eq!(shared.time().1, 5.5);
        shared.clock.lock().unwrap().snapshot.state = PlaybackState::Paused;
        assert_eq!(shared.time().1, 5.0);
    }
    #[tokio::test]
    async fn presentation_waits_for_changes_and_close_even_if_notifications_race() {
        use std::task::{Context, Poll, Waker};

        let shared = Shared::new(PlaybackSnapshot::default());
        shared.picture.lock().unwrap().visible = Some(true);
        let next = |seen| shared.presentation.after(seen, &shared.canceled);
        let mut context = Context::from_waker(Waker::noop());
        assert_eq!(next(None).await, Some(0));
        let mut pending = std::pin::pin!(next(Some(0)));
        assert_eq!(pending.as_mut().poll(&mut context), Poll::Pending);
        shared.update_clock(PlaybackSnapshot {
            state: PlaybackState::Paused,
            ..Default::default()
        });
        assert_eq!(pending.as_mut().poll(&mut context), Poll::Ready(Some(1)));
        shared.presentation.publish();
        assert_eq!(next(Some(1)).await, Some(2));
        let mut pending = std::pin::pin!(next(Some(2)));
        assert_eq!(pending.as_mut().poll(&mut context), Poll::Pending);
        shared.cancel();
        assert_eq!(pending.as_mut().poll(&mut context), Poll::Ready(None));
        assert_eq!(next(None).await, None);
        shared.presentation.park_renderer(2);
    }
    #[test]
    fn close_before_worker_start_skips_source_and_device_open() {
        let shared = Shared::new(PlaybackSnapshot::default());
        shared.cancel();
        assert_eq!(render(&shared, "", &HashMap::new()), Ok(()));
    }
    #[test]
    fn hidden_picture_skips_work_and_restarts_at_audio_time_without_replaying_the_gap() {
        let shared = Shared::new(PlaybackSnapshot::default());
        let frame = || Frame {
            id: 1,
            width: 1,
            height: 1,
            rgba: Arc::from([0; 4]),
        };
        assert!(shared.visible_picture().is_none());
        shared.visibility(1, false);
        assert!(!shared.picture_ready(0));
        shared.validated.store(true, Ordering::Release);
        assert!(shared.picture_ready(0));
        shared.visibility(2, true);
        let previous = shared.visible_picture().unwrap();
        assert!(shared.publish_frame(previous.epoch, frame(), true));
        shared.visibility(3, false);
        assert!(shared.frame.lock().unwrap().is_none());
        assert!(!shared.current_picture(previous.epoch));
        assert!(!shared.publish_frame(previous.epoch, frame(), true));
        let seek = shared.seek_picture(10.0);
        assert!(shared.picture_ready(seek));
        let idle = shared.presentation.current();
        shared.update_clock(PlaybackSnapshot {
            state: PlaybackState::Playing,
            current_time: 120.0,
            speed: 0.0,
            ..Default::default()
        });
        assert!(shared.visible_picture().is_none());
        assert_eq!(shared.presentation.current(), idle);
        shared.visibility(5, true);
        shared.visibility(4, false);
        let resumed = shared.visible_picture().unwrap();
        assert_eq!(shared.time(), (PlaybackState::Playing, 120.0));
        assert!(resumed.target.is_none());
        assert!(!shared.publish_frame(previous.epoch, frame(), true));
        assert!(shared.publish_frame(resumed.epoch, frame(), true));
        assert!(shared.picture_ready(seek));
        shared.cancel();
        assert!(!shared.publish_frame(resumed.epoch, frame(), false));
    }
    #[tokio::test]
    async fn cancellation_does_not_acknowledge_close_until_render_resources_have_exited() {
        use std::task::{Context, Poll, Waker};

        let shared = Shared::new(PlaybackSnapshot::default());
        shared.cancel();
        let mut close = std::pin::pin!(shared.wait_for_render_exit());
        let mut context = Context::from_waker(Waker::noop());
        assert_eq!(close.as_mut().poll(&mut context), Poll::Pending);
        shared.finish_render();
        assert_eq!(close.as_mut().poll(&mut context), Poll::Ready(()));
        shared.wait_for_render_exit().await;
    }
    #[test]
    fn paused_decoder_primes_a_seek_but_never_feeds_a_drained_queue() {
        let shared = Shared::new(PlaybackSnapshot {
            state: PlaybackState::Paused,
            current_time: 4.0,
            ..Default::default()
        });
        assert_eq!(shared.render_time(false, false), None);
        assert_eq!(shared.render_time(true, false), Some(4.0));
        shared.update_clock(PlaybackSnapshot {
            state: PlaybackState::Playing,
            ..Default::default()
        });
        assert!(shared.render_time(false, false).is_some());
        assert_eq!(shared.render_time(false, true), None);
    }
    #[test]
    #[ignore = "Requires BAKA_DOVI_TEST_FILE and a native HEVC decoder and GPU; no audio output needed"]
    fn hardware_decode_tonemap_first_frame() {
        let started = Instant::now();
        let path = std::env::var("BAKA_DOVI_TEST_FILE")
            .expect("Set BAKA_DOVI_TEST_FILE to an authorized Profile 5/8 MP4");
        let mut source = AudioSource::open(&path, &HashMap::new()).unwrap();
        let total = source.byte_len();
        let (track, pts) = container::metadata(&mut source, total).unwrap();
        let profile = track.dovi_config.unwrap().dv_profile;
        assert!(matches!(profile, 5 | 8));
        let mut decoder = open_native_hevc_decoder(HevcDecoderConfig {
            width: track.width.into(),
            height: track.height.into(),
            hvcc: track.hvcc_bytes.clone(),
            nal_length_size: track.nal_length_size as u8,
            full_range: profile == 5,
        })
        .unwrap();
        let mut pipeline = DoviPipeline::new();
        let mut uniforms = BTreeMap::new();
        let mut decoded = None;
        for (index, sample) in track.samples.iter().take(256).enumerate() {
            if sample.offset + sample.size as u64 > total {
                break;
            }
            assert!(sample.size as usize <= container::MAX_SAMPLE);
            source.seek(SeekFrom::Start(sample.offset)).unwrap();
            let mut bytes = vec![0; sample.size as usize];
            source.read_exact(&mut bytes).unwrap();
            for rpu in extract_rpu_nalus_from_hvcc_sample(&bytes, track.nal_length_size) {
                pipeline.push_rpu_nalu(rpu).unwrap();
            }
            if let Some(uniform) =
                pipeline.build_gpu_uniforms(OutputTarget::SdrBt709 { peak_nits: 203.0 })
            {
                uniforms.insert(pts[index], uniform);
            }
            if let Some(frame) = decoder
                .push_access_unit(&bytes, pts[index])
                .unwrap()
                .into_iter()
                .next()
            {
                decoded = Some(frame);
                break;
            }
        }
        let frame = decoded.expect("No complete decoded frame within the resident fixture prefix");
        let decode_elapsed = started.elapsed();
        let uniform = uniforms
            .get(&frame.pts)
            .expect("Decoded timestamp must match source RPU metadata");
        let mut gpu = DoviGpuRenderer::new_headless(wgpu::TextureFormat::Rgba8Unorm).unwrap();
        let render_started = Instant::now();
        let rgba = gpu
            .render_to_rgba8(
                &P010FrameView {
                    width: frame.width,
                    height: frame.height,
                    y_plane: &frame.y_plane,
                    y_stride_px: frame.y_stride_px,
                    uv_plane: &frame.uv_plane,
                    uv_stride_px: frame.uv_stride_px,
                },
                uniform,
            )
            .unwrap();
        assert_eq!(rgba.len(), frame.width as usize * frame.height as usize * 4);
        assert!(
            rgba.chunks_exact(4)
                .any(|pixel| pixel[0] != pixel[1] || pixel[1] != pixel[2])
        );
        assert!(rgba.chunks_exact(4).all(|pixel| pixel[3] == 255));
        if let Some(output) = std::env::var_os("BAKA_DOVI_TEST_RGBA_OUT") {
            let output = std::path::PathBuf::from(output);
            if let Some(parent) = output.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(&output, &rgba).unwrap();
            std::fs::write(
                output.with_extension("json"),
                format!(
                    "{{\"width\":{},\"height\":{},\"format\":\"RGBA8 SDR BT.709\"}}",
                    frame.width, frame.height
                ),
            )
            .unwrap();
        }
        let first_render_elapsed = render_started.elapsed();
        let repeated_started = Instant::now();
        let mut repeated = Vec::new();
        for _ in 0..8 {
            gpu.render_to_rgba8_into(
                &P010FrameView {
                    width: frame.width,
                    height: frame.height,
                    y_plane: &frame.y_plane,
                    y_stride_px: frame.y_stride_px,
                    uv_plane: &frame.uv_plane,
                    uv_stride_px: frame.uv_stride_px,
                },
                uniform,
                &mut repeated,
            )
            .unwrap();
        }
        assert_eq!(repeated, rgba);
        println!(
            "Native Dolby Vision Profile {profile}: {}x{} frame decoded using {} and tone-mapped to SDR BT.709 with {}",
            frame.width,
            frame.height,
            decoder.backend_name(),
            gpu.adapter_info().name
        );
        println!(
            "Local prefix decode {:?}; first GPU render/readback {:?}; repeated GPU render/readback mean {:.2} ms (same frame, excludes HTTP/canvas and audio)",
            decode_elapsed,
            first_render_elapsed,
            repeated_started.elapsed().as_secs_f64() * 1000.0 / 8.0
        );
    }
    #[tokio::test]
    #[ignore = "Requires BAKA_DOVI_TEST_FILE and native HEVC hardware, GPU and audio output"]
    async fn hardware_sdr_frames_pause_seek_speed_and_close() {
        let path = std::env::var("BAKA_DOVI_TEST_FILE")
            .expect("Set BAKA_DOVI_TEST_FILE to an authorized Profile 5/8 MP4");
        assert!(probe(&path, &HashMap::new()).unwrap());
        let source = "dovi-hardware-fixture".to_owned();
        let session = Session::open(
            source.clone(),
            path,
            HashMap::new(),
            0.0,
            Default::default(),
        )
        .unwrap();
        tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                let snapshot = session.snapshot();
                assert!(snapshot.error.is_none(), "{:?}", snapshot.error);
                if snapshot.state == PlaybackState::Playing && session.frame().is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let frame = session.frame().unwrap();
        assert_eq!(
            frame.rgba.len(),
            frame.width as usize * frame.height as usize * 4
        );
        assert!(
            frame
                .rgba
                .chunks_exact(4)
                .any(|pixel| pixel[0] != pixel[1] || pixel[1] != pixel[2])
        );
        session
            .command(PlaybackCommand::Pause {
                source_id: source.clone(),
            })
            .await
            .unwrap();
        let paused = session.snapshot().current_time;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!((session.snapshot().current_time - paused).abs() < 0.05);
        session
            .command(PlaybackCommand::Seek {
                source_id: source.clone(),
                seconds: 0.5,
            })
            .await
            .unwrap();
        session
            .command(PlaybackCommand::Speed {
                source_id: source.clone(),
                speed: 1.5,
            })
            .await
            .unwrap();
        session
            .command(PlaybackCommand::Play { source_id: source })
            .await
            .unwrap();
        assert_eq!(session.snapshot().speed, 1.5);
        session.close().await;
        assert!(session.frame().is_none());
    }
}
