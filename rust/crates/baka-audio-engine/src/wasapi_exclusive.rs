//! Exclusive WASAPI output. COM interfaces remain on their owning render thread.
use crate::output::OutputClock;
use baka_playback::{PlaybackError, Result};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use windows::Win32::{Media::Audio::*, System::Com::*};

#[derive(Clone, Copy)]
struct Frame {
    samples: [f32; 2],
    position: f64,
}
struct State {
    queue: VecDeque<Frame>,
    playing: bool,
    revision: u64,
    clock: OutputClock,
    failure: Option<String>,
    has_failed: bool,
}
#[derive(Default)]
struct RenderWake {
    pending: Mutex<bool>,
    ready: Condvar,
}
impl RenderWake {
    fn notify(&self) {
        *self.pending.lock().unwrap() = true;
        self.ready.notify_one();
    }
    fn wait(&self, timeout: Option<Duration>) {
        let mut pending = self.pending.lock().unwrap();
        if !*pending {
            pending = match timeout {
                Some(timeout) => self.ready.wait_timeout(pending, timeout).unwrap().0,
                None => self.ready.wait_while(pending, |pending| !*pending).unwrap(),
            };
        }
        *pending = false;
    }
}
pub(crate) struct ExclusiveOutput {
    state: Arc<Mutex<State>>,
    wake: Arc<RenderWake>,
    shutdown: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
    pub rate: u32,
}
impl Drop for ExclusiveOutput {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        self.wake.notify();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
impl ExclusiveOutput {
    pub fn open(id: &str, position: f64) -> Result<Self> {
        let state = Arc::new(Mutex::new(State {
            queue: VecDeque::new(),
            playing: false,
            revision: 0,
            clock: OutputClock::new(position),
            failure: None,
            has_failed: false,
        }));
        let shutdown = Arc::new(AtomicBool::new(false));
        let wake = Arc::new(RenderWake::default());
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let render_state = state.clone();
        let render_shutdown = shutdown.clone();
        let render_wake = wake.clone();
        let id = id.to_owned();
        let thread = thread::Builder::new()
            .name("baka-wasapi-exclusive".into())
            .spawn(move || {
                // SAFETY: every COM object and its buffers are created, used and dropped
                // on this thread; InitializeEx is balanced after the objects are dropped.
                let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok() };
                if let Err(error) = initialized {
                    let _ = ready_tx.send(Err(error.to_string()));
                    return;
                }
                let result = unsafe {
                    render(
                        &id,
                        &render_state,
                        &render_shutdown,
                        &render_wake,
                        &ready_tx,
                    )
                };
                if let Err(error) = result {
                    let message = format!("WASAPI exclusive output: {error}");
                    let _ = ready_tx.try_send(Err(message.clone()));
                    let mut state = render_state.lock().unwrap();
                    state.failure = Some(message);
                    state.has_failed = true;
                }
                unsafe {
                    CoUninitialize();
                }
            })
            .map_err(|e| PlaybackError::new("AUDIO_DEVICE", e.to_string()))?;
        match ready_rx.recv() {
            Ok(Ok(rate)) => Ok(Self {
                state,
                wake,
                shutdown,
                thread: Some(thread),
                rate,
            }),
            result => {
                shutdown.store(true, Ordering::Release);
                wake.notify();
                let _ = thread.join();
                Err(PlaybackError::new(
                    "AUDIO_EXCLUSIVE",
                    match result {
                        Ok(Err(error)) => error,
                        _ => "Exclusive output thread closed".into(),
                    },
                ))
            }
        }
    }
    pub fn set_playing(&self, playing: bool) {
        let mut state = self.state.lock().unwrap();
        if !playing && state.playing {
            let at = state.clock.position();
            state.clock.reset(at);
        }
        state.playing = playing;
        self.wake.notify();
    }
    pub fn position(&self) -> f64 {
        self.state.lock().unwrap().clock.position()
    }
    pub fn queued(&self) -> usize {
        self.state.lock().unwrap().queue.len()
    }
    pub fn capacity(&self) -> usize {
        self.rate as usize
    }
    pub fn push(&self, samples: &[f32], start: f64, seconds_per_frame: f64) -> usize {
        let mut state = self.state.lock().unwrap();
        let count = (samples.len() / 2).min(self.capacity().saturating_sub(state.queue.len()));
        state.queue.extend(
            samples
                .as_chunks::<2>()
                .0
                .iter()
                .take(count)
                .enumerate()
                .map(|(i, samples)| Frame {
                    samples: [samples[0], samples[1]],
                    position: start + (i + 1) as f64 * seconds_per_frame,
                }),
        );
        count
    }
    pub fn reset(&self, position: f64) {
        let mut state = self.state.lock().unwrap();
        state.queue.clear();
        state.clock.reset(position);
        state.revision = state.revision.wrapping_add(1);
        self.wake.notify();
    }
    pub fn failure(&self) -> Option<String> {
        self.state.lock().unwrap().failure.take()
    }
    pub fn has_failed(&self) -> bool {
        self.state.lock().unwrap().has_failed
    }
}

unsafe fn endpoint(enumerator: &IMMDeviceEnumerator, id: &str) -> windows::core::Result<IMMDevice> {
    if id == "auto" {
        return unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) };
    }
    if let Some(endpoint_id) = id.strip_prefix("wasapi/") {
        if endpoint_id.is_empty() || endpoint_id.contains('\0') {
            return Err(windows::core::Error::from(
                windows::Win32::Foundation::E_INVALIDARG,
            ));
        }
        let wide: Vec<u16> = endpoint_id
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        return unsafe { enumerator.GetDevice(windows::core::PCWSTR(wide.as_ptr())) };
    }
    let Some((name, index)) = id.strip_prefix("cpal:").and_then(|s| s.rsplit_once(':')) else {
        return Err(windows::core::Error::new(
            windows::Win32::Foundation::E_INVALIDARG,
            "Invalid output device ID",
        ));
    };
    let index: usize = index
        .parse()
        .map_err(|_| windows::core::Error::from(windows::Win32::Foundation::E_INVALIDARG))?;
    let devices = unsafe { enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)? };
    let mut occurrence = 0;
    for i in 0..unsafe { devices.GetCount()? } {
        let device = unsafe { devices.Item(i)? };
        let store = unsafe { device.OpenPropertyStore(STGM_READ)? };
        let property = unsafe {
            store.GetValue(&windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName)?
        };
        let friendly = property.to_string();
        if friendly == name {
            if occurrence == index {
                return Ok(device);
            }
            occurrence += 1;
        }
    }
    Err(windows::core::Error::new(
        windows::Win32::Foundation::E_FAIL,
        "Selected audio device is unavailable",
    ))
}

/// Resolve a legacy saved endpoint on this thread without allowing COM objects to escape.
pub(crate) fn legacy_endpoint_name(id: &str) -> windows::core::Result<String> {
    // CPAL may already have initialized this thread in either apartment model.
    let initialization = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok() };
    let uninitialize = match initialization {
        Ok(()) => true,
        Err(error) if error.code() == windows::Win32::Foundation::RPC_E_CHANGED_MODE => false,
        Err(error) => return Err(error),
    };
    let result = (|| {
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
        let device = unsafe { endpoint(&enumerator, id)? };
        let store = unsafe { device.OpenPropertyStore(STGM_READ)? };
        let property = unsafe {
            store.GetValue(&windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName)?
        };
        Ok(property.to_string())
    })();
    if uninitialize {
        unsafe {
            CoUninitialize();
        }
    }
    result
}

// SAFETY: caller owns a COM apartment and no interface or native pointer escapes.
unsafe fn render(
    id: &str,
    shared: &Arc<Mutex<State>>,
    shutdown: &AtomicBool,
    wake: &RenderWake,
    ready: &mpsc::SyncSender<std::result::Result<u32, String>>,
) -> windows::core::Result<()> {
    let enumerator: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
    let device = unsafe { endpoint(&enumerator, id)? };
    let mut client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None)? };
    let mix = unsafe { client.GetMixFormat()? };
    let preferred_rate = unsafe { (*mix).nSamplesPerSec };
    unsafe {
        CoTaskMemFree(Some(mix.cast()));
    }
    let mut chosen = None;
    for rate in [preferred_rate, 48_000, 44_100, 96_000] {
        for bits in [32, 16] {
            let format = WAVEFORMATEX {
                wFormatTag: if bits == 32 { 3 } else { 1 },
                nChannels: 2,
                nSamplesPerSec: rate,
                nAvgBytesPerSec: rate * 2 * u32::from(bits / 8),
                nBlockAlign: 2 * (bits / 8),
                wBitsPerSample: bits,
                cbSize: 0,
            };
            if unsafe { client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, &format, None) }
                .is_ok()
            {
                chosen = Some(format);
                break;
            }
        }
        if chosen.is_some() {
            break;
        }
    }
    let format = chosen.ok_or_else(|| {
        windows::core::Error::new(
            AUDCLNT_E_UNSUPPORTED_FORMAT,
            "No supported stereo exclusive format",
        )
    })?;
    let mut period = 0;
    unsafe {
        client.GetDevicePeriod(None, Some(&mut period))?;
    }
    let duration = period.max(100_000); // At least 10 ms; periodic exclusive mode.
    let initialization = unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_EXCLUSIVE,
            0,
            duration,
            duration,
            &format,
            None,
        )
    };
    if let Err(error) = initialization {
        if error.code() != AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED {
            return Err(error);
        }
        let frames = unsafe { client.GetBufferSize()? };
        let aligned =
            (10_000_000.0 * f64::from(frames) / f64::from(format.nSamplesPerSec)).round() as i64;
        client = unsafe { device.Activate(CLSCTX_ALL, None)? };
        unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_EXCLUSIVE,
                0,
                aligned,
                aligned,
                &format,
                None,
            )?;
        }
    }
    let rate = format.nSamplesPerSec;
    let capacity = unsafe { client.GetBufferSize()? };
    let renderer: IAudioRenderClient = unsafe { client.GetService()? };
    let _ = ready.send(Ok(rate));
    let mut started = false;
    let mut revision = 0;
    while !shutdown.load(Ordering::Acquire) {
        let playing;
        {
            let mut state = shared.lock().unwrap();
            playing = state.playing;
            if state.revision != revision {
                if started {
                    unsafe {
                        client.Stop()?;
                    }
                    started = false;
                }
                unsafe {
                    client.Reset()?;
                }
                revision = state.revision;
            }
            if !state.playing {
                if started {
                    unsafe {
                        client.Stop()?;
                    }
                    started = false;
                }
            } else {
                let padding = unsafe { client.GetCurrentPadding()? };
                let count = capacity
                    .saturating_sub(padding)
                    .min(state.queue.len() as u32);
                if count > 0 {
                    let data = unsafe { renderer.GetBuffer(count)? };
                    let mut first = None;
                    let mut last = state.clock.position();
                    for i in 0..count as usize {
                        let frame = state.queue.pop_front().unwrap();
                        first.get_or_insert(frame.position);
                        last = frame.position;
                        for (c, value) in frame.samples.iter().enumerate() {
                            let sample = if value.is_finite() {
                                value.clamp(-1.0, 1.0)
                            } else {
                                0.0
                            };
                            if format.wBitsPerSample == 32 {
                                unsafe {
                                    data.cast::<f32>().add(i * 2 + c).write_unaligned(sample);
                                }
                            } else {
                                unsafe {
                                    data.cast::<i16>()
                                        .add(i * 2 + c)
                                        .write_unaligned((sample * i16::MAX as f32).round() as i16);
                                }
                            }
                        }
                    }
                    unsafe {
                        renderer.ReleaseBuffer(count, 0)?;
                    }
                    let first = first.unwrap();
                    let step = if count > 1 {
                        (last - first) / f64::from(count - 1)
                    } else {
                        0.0
                    };
                    state.clock.schedule(
                        first - step,
                        last,
                        Instant::now()
                            + Duration::from_secs_f64(f64::from(padding) / f64::from(rate)),
                        f64::from(count) / f64::from(rate),
                    );
                }
                if !started {
                    unsafe {
                        client.Start()?;
                    }
                    started = true;
                }
            }
        }
        // Paused devices require no padding queries or periodic wakeups. Keep
        // the established polling cadence while playing; commands interrupt it.
        wake.wait(playing.then_some(Duration::from_millis(2)));
    }
    if started {
        unsafe {
            client.Stop()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paused_render_wait_retains_notifications_and_has_no_polling_wakeups() {
        let wake = Arc::new(RenderWake::default());
        let renderer_wake = wake.clone();
        let (progress, observed) = mpsc::channel();
        // Deliberately notify before the render thread enters its wait.
        wake.notify();
        let renderer = thread::spawn(move || {
            renderer_wake.wait(None);
            progress.send("early notification").unwrap();
            renderer_wake.wait(None);
            progress.send("shutdown notification").unwrap();
        });
        let early = observed.recv_timeout(Duration::from_secs(1));
        let while_paused = observed.recv_timeout(Duration::from_millis(80));
        // This wakes a paused render thread when its owner drops the output.
        wake.notify();
        let shutdown = observed.recv_timeout(Duration::from_secs(1));
        renderer.join().unwrap();
        assert_eq!(early.unwrap(), "early notification");
        assert_eq!(while_paused, Err(mpsc::RecvTimeoutError::Timeout));
        assert_eq!(shutdown.unwrap(), "shutdown notification");
    }
}
