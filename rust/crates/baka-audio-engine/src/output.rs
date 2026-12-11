use baka_playback::{AudioOutputDevice, PlaybackError, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::{
    cell::UnsafeCell,
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Instant,
};

fn device_error(e: impl std::fmt::Display) -> PlaybackError {
    PlaybackError::new("AUDIO_DEVICE", e.to_string())
}

// Names plus occurrence index remain stable when unrelated devices are inserted.
fn devices() -> Result<Vec<(String, cpal::Device)>> {
    let mut counts = std::collections::HashMap::new();
    cpal::default_host()
        .output_devices()
        .map_err(device_error)?
        .map(|device| {
            let name = device.name().map_err(device_error)?;
            let count = counts.entry(name.clone()).or_insert(0usize);
            let id = format!("cpal:{name}:{}", *count);
            *count += 1;
            Ok((id, device))
        })
        .collect()
}

pub(crate) fn list_devices() -> Result<Vec<AudioOutputDevice>> {
    let default_name = cpal::default_host()
        .default_output_device()
        .and_then(|device| device.name().ok());
    let mut result = vec![AudioOutputDevice {
        id: "auto".into(),
        description: default_name.map_or_else(
            || "System Default".into(),
            |name| format!("System Default ({name})"),
        ),
        is_default: true,
    }];
    for (id, device) in devices()? {
        result.push(AudioOutputDevice {
            id,
            description: device.name().map_err(device_error)?,
            is_default: false,
        });
    }
    Ok(result)
}

/// Resolve saved mpv/WASAPI endpoint IDs to the current public CPAL device ID.
/// Callers should retain this ID so endpoint removal checks use the same namespace.
pub(crate) fn canonical_device_id(id: &str) -> Result<String> {
    #[cfg(windows)]
    if id.starts_with("wasapi/") {
        let name = crate::wasapi_exclusive::legacy_endpoint_name(id).map_err(device_error)?;
        let named = devices()?
            .into_iter()
            .map(|(id, device)| device.name().map(|name| (id, name)).map_err(device_error))
            .collect::<Result<Vec<_>>>()?;
        return unique_named_id(&named, &name);
    }
    Ok(id.to_owned())
}

#[cfg(any(windows, test))]
fn unique_named_id(named: &[(String, String)], name: &str) -> Result<String> {
    let mut matches = named.iter().filter(|(_, candidate)| candidate == name);
    let id = matches
        .next()
        .ok_or_else(|| device_error("Saved audio device is unavailable"))?;
    if matches.next().is_some() {
        return Err(device_error(
            "Saved audio device name is ambiguous; select an output device again",
        ));
    }
    Ok(id.0.clone())
}

#[derive(Clone, Copy, Default)]
struct Frame {
    samples: [f32; 2],
    start: f64,
    position: f64,
}
struct Clock {
    start: f64,
    end: f64,
    at: Instant,
    duration: f64,
}
#[derive(Clone, Copy)]
struct ClockSegment {
    epoch: u64,
    start: f64,
    end: f64,
    at: Instant,
    duration: f64,
}
impl Default for ClockSegment {
    fn default() -> Self {
        Self {
            epoch: 0,
            start: 0.0,
            end: 0.0,
            at: Instant::now(),
            duration: 0.0,
        }
    }
}

/// Lock-free single-producer/single-consumer PCM ring buffer with wait-free reset.
/// Producer updates `tail` and `discard_before`; the audio callback only updates `head`.
struct PcmRing {
    slots: Box<[UnsafeCell<Frame>]>,
    mask: usize,
    logical_cap: usize,
    head: AtomicU64,
    tail: AtomicU64,
    discard_before: AtomicU64,
}
// SAFETY: Slots in [head, tail) are read solely by the single audio callback consumer while
// slots outside [head, tail) are written solely by the single producer thread.
unsafe impl Sync for PcmRing {}

impl PcmRing {
    fn new(logical_cap: usize) -> Self {
        let logical_cap = logical_cap.max(1);
        let size = (logical_cap.saturating_mul(4))
            .max(4096)
            .next_power_of_two();
        let slots: Vec<UnsafeCell<Frame>> = (0..size)
            .map(|_| UnsafeCell::new(Frame::default()))
            .collect();
        Self {
            slots: slots.into_boxed_slice(),
            mask: size - 1,
            logical_cap,
            head: AtomicU64::new(0),
            tail: AtomicU64::new(0),
            discard_before: AtomicU64::new(0),
        }
    }
    fn queued(&self) -> usize {
        let head = self.head.load(Ordering::Acquire);
        let discard = self.discard_before.load(Ordering::Acquire);
        let tail = self.tail.load(Ordering::Acquire);
        tail.saturating_sub(head.max(discard)) as usize
    }
    fn push(&self, samples: &[f32], start: f64, seconds_per_frame: f64) -> usize {
        let tail = self.tail.load(Ordering::Relaxed);
        let head = self.head.load(Ordering::Acquire);
        let discard = self.discard_before.load(Ordering::Relaxed);
        let physical_free = self.slots.len().saturating_sub((tail - head) as usize);
        let logical_used = (tail - head.max(discard)) as usize;
        let logical_free = self.logical_cap.saturating_sub(logical_used);
        let count = (samples.len() / 2).min(physical_free).min(logical_free);
        for (i, s) in samples.as_chunks::<2>().0.iter().take(count).enumerate() {
            let idx = (tail + i as u64) as usize & self.mask;
            // SAFETY: `idx` lies strictly within [tail, tail + physical_free), disjoint from
            // the consumer's readable window [head, tail).
            unsafe {
                *self.slots[idx].get() = Frame {
                    samples: [s[0], s[1]],
                    start: start + i as f64 * seconds_per_frame,
                    position: start + (i + 1) as f64 * seconds_per_frame,
                };
            }
        }
        if count > 0 {
            self.tail.store(tail + count as u64, Ordering::Release);
        }
        count
    }
    fn clear(&self) {
        let tail = self.tail.load(Ordering::Relaxed);
        self.discard_before.store(tail, Ordering::Release);
    }
    fn pop_into<T: cpal::SizedSample + cpal::FromSample<f32>>(
        &self,
        playing: bool,
        data: &mut [T],
        channels: usize,
    ) -> Option<(f64, f64, usize)> {
        // Read `discard_before` before `tail` so Release-Acquire transitivity guarantees `tail >= discard`.
        let discard = self.discard_before.load(Ordering::Acquire);
        let tail = self.tail.load(Ordering::Acquire);
        let mut head = self.head.load(Ordering::Relaxed);
        let target_head = discard.min(tail);
        if head < target_head {
            head = target_head;
            self.head.store(head, Ordering::Release);
        }
        if !playing {
            return None;
        }
        let avail = tail.saturating_sub(head) as usize;
        if avail == 0 {
            return None;
        }
        let mut first = None;
        let mut last = 0.0;
        let mut count = 0usize;
        for (i, dest) in data.chunks_exact_mut(channels).take(avail).enumerate() {
            let idx = (head + i as u64) as usize & self.mask;
            // SAFETY: Consumer only reads indices < `tail` after Acquire load of `tail`.
            let frame = unsafe { *self.slots[idx].get() };
            first.get_or_insert(frame.start);
            last = frame.position;
            count += 1;
            if channels == 1 {
                dest[0] = T::from_sample((frame.samples[0] + frame.samples[1]) * 0.5);
            } else {
                dest[0] = T::from_sample(frame.samples[0]);
                dest[1] = T::from_sample(frame.samples[1]);
            }
        }
        if count > 0 {
            self.head.store(head + count as u64, Ordering::Release);
        }
        first.map(|start| (start, last, count))
    }
}

/// Lock-free SPSC telemetry queue from the audio callback to `OutputClock`.
struct ClockRing {
    slots: Box<[UnsafeCell<ClockSegment>]>,
    mask: usize,
    head: AtomicU64,
    tail: AtomicU64,
}
// SAFETY: Audio callback writes only to [tail, tail + free) and controller reads only < tail.
unsafe impl Sync for ClockRing {}

impl ClockRing {
    fn new(size_pow2: usize) -> Self {
        let size = size_pow2.max(32).next_power_of_two();
        let slots: Vec<UnsafeCell<ClockSegment>> = (0..size)
            .map(|_| UnsafeCell::new(ClockSegment::default()))
            .collect();
        Self {
            slots: slots.into_boxed_slice(),
            mask: size - 1,
            head: AtomicU64::new(0),
            tail: AtomicU64::new(0),
        }
    }
    fn push(&self, segment: ClockSegment) {
        let tail = self.tail.load(Ordering::Relaxed);
        let head = self.head.load(Ordering::Acquire);
        if (tail - head) as usize >= self.slots.len() {
            return;
        }
        let idx = tail as usize & self.mask;
        // SAFETY: Exclusive write to an empty ring slot by single audio callback producer.
        unsafe {
            *self.slots[idx].get() = segment;
        }
        self.tail.store(tail + 1, Ordering::Release);
    }
    fn drain(&self, mut apply: impl FnMut(ClockSegment)) {
        let mut head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        while head < tail {
            let idx = head as usize & self.mask;
            // SAFETY: Exclusive read of published segment below `tail`.
            let seg = unsafe { *self.slots[idx].get() };
            apply(seg);
            head += 1;
        }
        self.head.store(head, Ordering::Release);
    }
}
/// Device-timestamp segments preserve the currently audible buffer when a callback
/// schedules the next buffer ahead of it. The queue is bounded independently of PCM.
pub(crate) struct OutputClock {
    segments: VecDeque<Clock>,
    last: f64,
}
impl OutputClock {
    pub fn new(position: f64) -> Self {
        Self {
            segments: VecDeque::with_capacity(32),
            last: position,
        }
    }
    pub fn reset(&mut self, position: f64) {
        self.segments.clear();
        self.last = position;
    }
    pub fn position(&mut self) -> f64 {
        self.position_at(Instant::now())
    }
    fn position_at(&mut self, now: Instant) -> f64 {
        while let Some(segment) = self.segments.front() {
            if now < segment.at {
                break;
            }
            let elapsed = now.duration_since(segment.at).as_secs_f64();
            if elapsed < segment.duration {
                self.last = segment.start
                    + (segment.end - segment.start)
                        * (elapsed / segment.duration.max(f64::EPSILON));
                break;
            }
            self.last = segment.end;
            self.segments.pop_front();
        }
        self.last
    }
    pub fn schedule(&mut self, start: f64, end: f64, at: Instant, duration: f64) {
        self.position();
        if self.segments.len() == 32 {
            self.segments.pop_front();
        }
        self.segments.push_back(Clock {
            start,
            end,
            at,
            duration,
        });
    }
}
struct Shared {
    pcm: PcmRing,
    clock_ring: ClockRing,
    clock_epoch: AtomicU64,
    clock: Mutex<OutputClock>,
    playing: AtomicBool,
    has_failed: AtomicBool,
    failed: Mutex<Option<String>>,
}

/// Owned solely by the control thread; the realtime callback only consumes lock-free SPSC rings.
struct SharedOutput {
    _stream: cpal::Stream,
    shared: Arc<Shared>,
    pub rate: u32,
}
impl SharedOutput {
    pub fn open(id: &str, position: f64) -> Result<Self> {
        let canonical = canonical_device_id(id)?;
        let id = canonical.as_str();
        let device = if id == "auto" {
            cpal::default_host()
                .default_output_device()
                .ok_or_else(|| device_error("No default audio output device"))?
        } else {
            devices()?
                .into_iter()
                .find(|(key, _)| key == id)
                .map(|(_, d)| d)
                .ok_or_else(|| device_error("Selected audio device is unavailable"))?
        };
        let supported = device.default_output_config().map_err(device_error)?;
        let format = supported.sample_format();
        let config: cpal::StreamConfig = supported.into();
        if config.channels == 0 || config.sample_rate.0 == 0 {
            return Err(device_error("Invalid output format"));
        }
        let shared = Arc::new(Shared {
            pcm: PcmRing::new(config.sample_rate.0 as usize),
            clock_ring: ClockRing::new(512),
            clock_epoch: AtomicU64::new(0),
            clock: Mutex::new(OutputClock::new(position)),
            playing: AtomicBool::new(false),
            has_failed: AtomicBool::new(false),
            failed: Mutex::new(None),
        });
        let stream = match format {
            cpal::SampleFormat::F32 => build::<f32>(&device, &config, shared.clone()),
            cpal::SampleFormat::I16 => build::<i16>(&device, &config, shared.clone()),
            cpal::SampleFormat::U16 => build::<u16>(&device, &config, shared.clone()),
            cpal::SampleFormat::I32 => build::<i32>(&device, &config, shared.clone()),
            cpal::SampleFormat::F64 => build::<f64>(&device, &config, shared.clone()),
            _ => {
                return Err(device_error(format!(
                    "Unsupported device sample format: {format}"
                )));
            }
        }?;
        stream.play().map_err(device_error)?;
        Ok(Self {
            _stream: stream,
            shared,
            rate: config.sample_rate.0,
        })
    }
    fn sync_clock_for_epoch(&self, clock: &mut OutputClock, epoch: u64) {
        self.shared.clock_ring.drain(|seg| {
            if seg.epoch == epoch {
                clock.schedule(seg.start, seg.end, seg.at, seg.duration);
            }
        });
    }
    pub fn set_playing(&self, playing: bool) {
        if playing {
            self.shared.playing.store(true, Ordering::Release);
            return;
        }
        self.shared.playing.store(false, Ordering::Release);
        let prev_epoch = self.shared.clock_epoch.fetch_add(1, Ordering::AcqRel);
        let mut clock = self.shared.clock.lock().unwrap();
        self.sync_clock_for_epoch(&mut clock, prev_epoch);
        let position = clock.position();
        clock.reset(position);
    }
    pub fn position(&self) -> f64 {
        let mut clock = self.shared.clock.lock().unwrap();
        let epoch = self.shared.clock_epoch.load(Ordering::Acquire);
        self.sync_clock_for_epoch(&mut clock, epoch);
        clock.position()
    }
    pub fn queued(&self) -> usize {
        self.shared.pcm.queued()
    }
    pub fn capacity(&self) -> usize {
        self.rate as usize
    }
    pub fn push(&self, samples: &[f32], start: f64, seconds_per_frame: f64) -> usize {
        self.shared.pcm.push(samples, start, seconds_per_frame)
    }
    pub fn reset(&self, position: f64) {
        // Bump clock epoch before clearing PCM so any in-flight callback carrying the
        // old epoch cannot inject pre-seek timestamps after `reset`.
        self.shared.clock_epoch.fetch_add(1, Ordering::AcqRel);
        self.shared.pcm.clear();
        let mut clock = self.shared.clock.lock().unwrap();
        self.shared.clock_ring.drain(|_| {});
        clock.reset(position);
    }
    pub fn failure(&self) -> Option<String> {
        if !self.shared.has_failed.load(Ordering::Acquire) {
            return None;
        }
        self.shared.failed.lock().unwrap().take()
    }
    pub fn has_failed(&self) -> bool {
        self.shared.has_failed.load(Ordering::Acquire)
    }
}

fn build<T: cpal::SizedSample + cpal::FromSample<f32>>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    shared: Arc<Shared>,
) -> Result<cpal::Stream> {
    let errors = shared.clone();
    let channels = config.channels as usize;
    let rate = f64::from(config.sample_rate.0);
    device
        .build_output_stream(
            config,
            move |data: &mut [T], info| {
                data.fill(T::from_sample(0.0));
                let epoch = shared.clock_epoch.load(Ordering::Acquire);
                let playing = shared.playing.load(Ordering::Acquire);
                if let Some((first, last, count)) = shared.pcm.pop_into(playing, data, channels) {
                    let timestamp = info.timestamp();
                    let delay = timestamp
                        .playback
                        .duration_since(&timestamp.callback)
                        .unwrap_or_default();
                    shared.clock_ring.push(ClockSegment {
                        epoch,
                        start: first,
                        end: last,
                        at: Instant::now() + delay,
                        duration: count as f64 / rate,
                    });
                }
            },
            move |error| {
                *errors.failed.lock().unwrap() = Some(error.to_string());
                errors.has_failed.store(true, Ordering::Release);
            },
            None,
        )
        .map_err(device_error)
}

enum Driver {
    Shared(SharedOutput),
    #[cfg(windows)]
    Exclusive(crate::wasapi_exclusive::ExclusiveOutput),
}
pub(crate) struct Output {
    driver: Driver,
    pub rate: u32,
}
macro_rules! delegate {
    ($self:ident, $method:ident $(, $arg:expr)*) => {
        match &$self.driver {
            Driver::Shared(output) => output.$method($($arg),*),
            #[cfg(windows)]
            Driver::Exclusive(output) => output.$method($($arg),*),
        }
    };
}
impl Output {
    pub fn open(id: &str, position: f64, exclusive: bool) -> Result<Self> {
        if exclusive {
            #[cfg(windows)]
            {
                let output = crate::wasapi_exclusive::ExclusiveOutput::open(id, position)?;
                return Ok(Self {
                    rate: output.rate,
                    driver: Driver::Exclusive(output),
                });
            }
            #[cfg(not(windows))]
            {
                return Err(PlaybackError::new(
                    "UNSUPPORTED_EXCLUSIVE",
                    "Exclusive output requires Windows WASAPI",
                ));
            }
        }
        let output = SharedOutput::open(id, position)?;
        Ok(Self {
            rate: output.rate,
            driver: Driver::Shared(output),
        })
    }
    pub fn set_playing(&self, playing: bool) {
        delegate!(self, set_playing, playing);
    }
    pub fn position(&self) -> f64 {
        delegate!(self, position)
    }
    pub fn queued(&self) -> usize {
        delegate!(self, queued)
    }
    pub fn capacity(&self) -> usize {
        delegate!(self, capacity)
    }
    pub fn push(&self, samples: &[f32], start: f64, step: f64) -> usize {
        delegate!(self, push, samples, start, step)
    }
    pub fn reset(&self, position: f64) {
        delegate!(self, reset, position);
    }
    pub fn failure(&self) -> Option<String> {
        delegate!(self, failure)
    }
    pub fn has_failed(&self) -> bool {
        delegate!(self, has_failed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn saved_endpoint_name_mapping_requires_one_exact_match() {
        let devices = vec![
            ("cpal:Speaker:0".into(), "Speaker".into()),
            ("cpal:Headphones:0".into(), "Headphones".into()),
        ];
        assert_eq!(
            unique_named_id(&devices, "Headphones").unwrap(),
            "cpal:Headphones:0"
        );
        assert!(unique_named_id(&devices, "missing").is_err());
        let duplicate = [
            devices[0].clone(),
            ("cpal:Speaker:1".into(), "Speaker".into()),
        ];
        assert!(unique_named_id(&duplicate, "Speaker").is_err());
    }
    #[test]
    fn clock_waits_for_scheduled_hardware_buffers_and_freezes_on_reset() {
        let at = Instant::now() + std::time::Duration::from_secs(1);
        let mut clock = OutputClock::new(0.0);
        clock.schedule(0.0, 1.0, at, 1.0);
        clock.schedule(1.0, 2.0, at + std::time::Duration::from_secs(1), 1.0);
        assert_eq!(
            clock.position_at(at - std::time::Duration::from_millis(1)),
            0.0
        );
        assert!((clock.position_at(at + std::time::Duration::from_millis(500)) - 0.5).abs() < 1e-6);
        assert!(
            (clock.position_at(at + std::time::Duration::from_millis(1500)) - 1.5).abs() < 1e-6
        );
        clock.reset(1.5);
        assert_eq!(
            clock.position_at(at + std::time::Duration::from_secs(5)),
            1.5
        );
    }
    #[test]
    fn lock_free_pcm_and_clock_rings_preserve_order_and_epoch_reset() {
        let ring = PcmRing::new(4);
        let pushed = ring.push(
            &[0.1, -0.1, 0.2, -0.2, 0.3, -0.3, 0.4, -0.4, 0.5, -0.5],
            1.0,
            0.25,
        );
        assert_eq!(pushed, 4);
        assert_eq!(ring.queued(), 4);

        let mut out = vec![0.0f32; 4];
        let popped = ring.pop_into(true, &mut out, 2).unwrap();
        assert_eq!(popped.2, 2);
        assert_eq!(out, vec![0.1, -0.1, 0.2, -0.2]);
        assert_eq!(ring.queued(), 2);

        ring.clear();
        assert_eq!(ring.queued(), 0);
        assert!(ring.pop_into(false, &mut out, 2).is_none());
        assert_eq!(ring.push(&[0.9, -0.9], 10.0, 0.25), 1);
        let popped_after_clear = ring.pop_into(true, &mut out, 2).unwrap();
        assert_eq!(popped_after_clear.2, 1);
        assert_eq!(&out[..2], &[0.9, -0.9]);

        let clock_ring = ClockRing::new(32);
        let now = Instant::now();
        clock_ring.push(ClockSegment {
            epoch: 1,
            start: 0.0,
            end: 0.5,
            at: now,
            duration: 0.5,
        });
        clock_ring.push(ClockSegment {
            epoch: 2,
            start: 5.0,
            end: 5.5,
            at: now,
            duration: 0.5,
        });
        let mut applied = Vec::new();
        clock_ring.drain(|seg| {
            if seg.epoch == 2 {
                applied.push(seg.start);
            }
        });
        assert_eq!(applied, vec![5.0]);
    }
    #[test]
    fn six_hour_simulated_output_clock_does_not_accumulate_queue_or_drift() {
        // A virtual 48 Hz device keeps this deterministic and fast while exercising
        // PCM ring wraparound, backpressure, callback telemetry and clock pruning.
        // The controller always preloads one second; the clock must follow only
        // the buffer consumed by the virtual device, never that read-ahead data.
        let pcm = PcmRing::new(48);
        let telemetry = ClockRing::new(512);
        let mut clock = OutputClock::new(0.0);
        let samples = [0.25; 96];
        let mut buffer = [0.0f32; 96];
        let origin = Instant::now() + std::time::Duration::from_secs(1);
        for second in 0..6 * 60 * 60 {
            let start = f64::from(second);
            assert_eq!(pcm.push(&samples, start, 1.0 / 48.0), 48);
            assert_eq!(pcm.push(&samples, start + 1.0, 1.0 / 48.0), 0);
            let (first, last, count) = pcm.pop_into(true, &mut buffer, 2).unwrap();
            assert_eq!(count, 48);
            assert_eq!(pcm.queued(), 0);
            assert_eq!(buffer, samples);
            let at = origin + std::time::Duration::from_secs(second as u64);
            telemetry.push(ClockSegment {
                epoch: 0,
                start: first,
                end: last,
                at,
                duration: 1.0,
            });
            telemetry.drain(|segment| {
                clock.schedule(segment.start, segment.end, segment.at, segment.duration);
            });
            // Match controller progress publication at 250 ms intervals.
            for quarter in 0..=4 {
                let position =
                    clock.position_at(at + std::time::Duration::from_millis(quarter * 250));
                assert!((position - (start + quarter as f64 * 0.25)).abs() < 1e-8);
            }
            assert!(clock.segments.is_empty());
            assert_eq!(
                telemetry.head.load(Ordering::Relaxed),
                telemetry.tail.load(Ordering::Relaxed)
            );
        }
        assert_eq!(clock.last, 21_600.0);
    }
}
