//! Dynamic `libmpv` FFI bindings via `libloading` (zero compile-time link requirement).

use baka_playback::{
    AudioOutputDevice, EngineKind, PlaybackCapabilities, PlaybackCommand, PlaybackError,
    PlaybackErrorKind, PlaybackSnapshot, PlaybackState,
};
use libloading::{Library, Symbol};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    ffi::{CStr, CString, c_char, c_double, c_int, c_ulong, c_void},
    path::{Path, PathBuf},
    ptr,
    time::{Duration, Instant},
};

const MPV_FORMAT_FLAG: c_int = 3;
const MPV_FORMAT_DOUBLE: c_int = 5;
const MPV_EVENT_NONE: c_int = 0;
const MPV_EVENT_SHUTDOWN: c_int = 1;
const MPV_EVENT_LOG_MESSAGE: c_int = 2;
const MPV_EVENT_END_FILE: c_int = 7;
const MPV_EVENT_FILE_LOADED: c_int = 8;
const MPV_END_FILE_REASON_EOF: c_int = 0;
const MPV_END_FILE_REASON_ERROR: c_int = 4;
const MPV_ERROR_OPTION_NOT_FOUND: c_int = -5;
const MPV_ERROR_PROPERTY_UNAVAILABLE: c_int = -10;
const MPV_ERROR_AO_INIT_FAILED: c_int = -14;

#[repr(C)]
struct MpvEvent {
    event_id: c_int,
    error: c_int,
    reply_userdata: u64,
    data: *mut c_void,
}

#[repr(C)]
struct MpvEventEndFile {
    reason: c_int,
    error: c_int,
    playlist_entry_id: i64,
    playlist_insert_id: i64,
    playlist_insert_num_entries: c_int,
}

#[repr(C)]
struct MpvEventLogMessage {
    prefix: *const c_char,
    level: *const c_char,
    text: *const c_char,
    log_level: c_int,
}

type FnClientApiVersion = unsafe extern "C" fn() -> c_ulong;
type FnCreate = unsafe extern "C" fn() -> *mut c_void;
type FnInitialize = unsafe extern "C" fn(*mut c_void) -> c_int;
type FnTerminateDestroy = unsafe extern "C" fn(*mut c_void);
type FnErrorString = unsafe extern "C" fn(c_int) -> *const c_char;
type FnFree = unsafe extern "C" fn(*mut c_void);
type FnSetOptionString =
    unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int;
type FnSetPropertyString =
    unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int;
type FnGetPropertyString = unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_char;
type FnGetProperty =
    unsafe extern "C" fn(*mut c_void, *const c_char, c_int, *mut c_void) -> c_int;
type FnCommand = unsafe extern "C" fn(*mut c_void, *const *const c_char) -> c_int;
type FnRequestLogMessages = unsafe extern "C" fn(*mut c_void, *const c_char) -> c_int;
type FnWaitEvent = unsafe extern "C" fn(*mut c_void, c_double) -> *const MpvEvent;

struct MpvApi {
    _lib: Library,
    client_api_version: FnClientApiVersion,
    create: FnCreate,
    initialize: FnInitialize,
    terminate_destroy: FnTerminateDestroy,
    error_string: FnErrorString,
    free: FnFree,
    set_option_string: FnSetOptionString,
    set_property_string: FnSetPropertyString,
    get_property_string: FnGetPropertyString,
    get_property: FnGetProperty,
    command: FnCommand,
    request_log_messages: FnRequestLogMessages,
    wait_event: FnWaitEvent,
}

impl MpvApi {
    unsafe fn load(path: &Path) -> Result<Self, String> {
        let lib = unsafe { Library::new(path) }
            .map_err(|e| format!("failed to load libmpv at {}: {e}", path.display()))?;
        macro_rules! sym {
            ($name:literal, $ty:ty) => {{
                let s: Symbol<'_, $ty> = unsafe { lib.get($name) }
                    .map_err(|e| format!("missing libmpv symbol {:?}: {e}", $name))?;
                *s
            }};
        }
        let client_api_version = sym!(b"mpv_client_api_version\0", FnClientApiVersion);
        let create = sym!(b"mpv_create\0", FnCreate);
        let initialize = sym!(b"mpv_initialize\0", FnInitialize);
        let terminate_destroy = sym!(b"mpv_terminate_destroy\0", FnTerminateDestroy);
        let error_string = sym!(b"mpv_error_string\0", FnErrorString);
        let free = sym!(b"mpv_free\0", FnFree);
        let set_option_string = sym!(b"mpv_set_option_string\0", FnSetOptionString);
        let set_property_string = sym!(b"mpv_set_property_string\0", FnSetPropertyString);
        let get_property_string = sym!(b"mpv_get_property_string\0", FnGetPropertyString);
        let get_property = sym!(b"mpv_get_property\0", FnGetProperty);
        let command = sym!(b"mpv_command\0", FnCommand);
        let request_log_messages = sym!(b"mpv_request_log_messages\0", FnRequestLogMessages);
        let wait_event = sym!(b"mpv_wait_event\0", FnWaitEvent);

        Ok(Self {
            _lib: lib,
            client_api_version,
            create,
            initialize,
            terminate_destroy,
            error_string,
            free,
            set_option_string,
            set_property_string,
            get_property_string,
            get_property,
            command,
            request_log_messages,
            wait_event,
        })
    }
}

pub fn platform_library_relpath() -> &'static str {
    if cfg!(target_os = "windows") {
        "libmpv-2.dll"
    } else if cfg!(target_os = "macos") {
        "lib/libmpv.2.dylib"
    } else {
        "lib/libmpv.so.2"
    }
}

pub fn platform_arch_dir() -> String {
    let os = if cfg!(target_os = "windows") {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "x86_64") {
        "x64"
    } else if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        std::env::consts::ARCH
    };
    format!("{os}-{arch}")
}

/// Locate the platform `libmpv` dynamic library from env, executable siblings, or dev workspace.
pub fn discover_mpv_library() -> Option<PathBuf> {
    let rel = platform_library_relpath();
    let rel_filename = Path::new(rel)
        .file_name()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(rel));
    let plat = platform_arch_dir();

    if let Ok(explicit_dir) = std::env::var("BAKAMUSIC_MPV_DIR") {
        let dir = PathBuf::from(explicit_dir);
        if dir.is_file() {
            return Some(dir);
        }
        for candidate in [dir.join(rel), dir.join(&rel_filename)] {
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    let mut search_roots = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            search_roots.push(dir.to_path_buf());
            if let Some(parent) = dir.parent() {
                search_roots.push(parent.to_path_buf());
                if let Some(grand) = parent.parent() {
                    search_roots.push(grand.to_path_buf());
                }
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        search_roots.push(cwd);
    }

    let sub_candidates = [
        PathBuf::from("resources/mpv").join(&plat),
        PathBuf::from("Resources/resources/mpv").join(&plat),
        PathBuf::from("Resources/mpv").join(&plat),
        PathBuf::from("lib/BakaMusic/resources/mpv").join(&plat),
        PathBuf::from("lib/baka-music-desktop/resources/mpv").join(&plat),
        PathBuf::from("resources").join(&plat),
        PathBuf::from("res/.runtime/mpv").join(&plat),
        PathBuf::from("runtime/mpv").join(&plat),
        PathBuf::from("mpv").join(&plat),
        PathBuf::from("mpv"),
    ];

    for root in search_roots {
        for sub in &sub_candidates {
            let base = root.join(sub);
            for suffix in [Path::new(rel), rel_filename.as_path()] {
                let candidate = base.join(suffix);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

pub struct MpvEngine {
    api: MpvApi,
    handle: *mut c_void,
    capabilities: PlaybackCapabilities,
    generation: u64,
    source_id: String,
    volume: f64,
    speed: f64,
    pitch_semitones: f64,
    loop_enabled: bool,
    pending_seek: Option<f64>,
    ended_pending: bool,
    last_error: Option<String>,
    last_error_kind: Option<PlaybackErrorKind>,
    last_ao_error: String,
    known_devices: Option<HashSet<String>>,
    last_device_probe: Instant,
    device_removed_pending: bool,
    device_added_pending: bool,
}

// MpvEngine is confined to one dedicated worker thread.
unsafe impl Send for MpvEngine {}

impl MpvEngine {
    pub fn open(library_path: &Path) -> Result<Self, String> {
        let api = unsafe { MpvApi::load(library_path)? };
        let handle = unsafe { (api.create)() };
        if handle.is_null() {
            return Err("mpv_create returned null".into());
        }

        let mut engine = Self {
            api,
            handle,
            capabilities: PlaybackCapabilities {
                available: false,
                engine: EngineKind::Libmpv,
                version: None,
                supports_exclusive: cfg!(target_os = "windows"),
                supports_video: true,
                decoders: vec![],
            },
            generation: 0,
            source_id: String::new(),
            volume: 1.0,
            speed: 1.0,
            pitch_semitones: 0.0,
            loop_enabled: false,
            pending_seek: None,
            ended_pending: false,
            last_error: None,
            last_error_kind: None,
            last_ao_error: String::new(),
            known_devices: None,
            last_device_probe: Instant::now() - Duration::from_secs(10),
            device_removed_pending: false,
            device_added_pending: false,
        };

        let mut options: Vec<(&str, &str)> = vec![
            ("config", "no"),
            ("load-scripts", "no"),
            ("terminal", "no"),
            ("idle", "yes"),
            ("keep-open", "yes"),
            ("pause", "yes"),
            ("video", "no"),
            ("audio-display", "no"),
            ("autoload-files", "no"),
            ("audio-pitch-correction", "yes"),
            ("input-default-bindings", "no"),
            ("input-vo-keyboard", "no"),
            ("osc", "no"),
        ];

        if std::env::var("BAKAMUSIC_SMOKE_AUDIO_OUTPUT").as_deref() == Ok("null") {
            options.push(("ao", "null"));
        } else if cfg!(target_os = "windows") {
            options.push(("ao", "wasapi"));
        }

        for (name, val) in options {
            engine.set_option_best_effort(name, val)?;
        }

        let init_code = unsafe { (engine.api.initialize)(engine.handle) };
        engine.check_code(init_code, "mpv_initialize")?;

        let warn_c = CString::new("warn").unwrap();
        let _ = unsafe { (engine.api.request_log_messages)(engine.handle, warn_c.as_ptr()) };

        let _api_ver = unsafe { (engine.api.client_api_version)() };
        let version = engine.get_string_property("mpv-version");
        let decoders = engine.probe_decoders();
        engine.capabilities = PlaybackCapabilities {
            available: true,
            engine: EngineKind::Libmpv,
            version,
            supports_exclusive: cfg!(target_os = "windows"),
            supports_video: true,
            decoders,
        };

        Ok(engine)
    }

    pub fn capabilities(&self) -> PlaybackCapabilities {
        self.capabilities.clone()
    }

    pub fn list_audio_devices(&self) -> Vec<AudioOutputDevice> {
        let mut devices = Vec::new();
        if let Some(raw) = self.get_string_property("audio-device-list") {
            if let Ok(Value::Array(entries)) = serde_json::from_str::<Value>(&raw) {
                for entry in entries {
                    let Some(id) = entry.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    if id.is_empty() {
                        continue;
                    }
                    let description = entry
                        .get("description")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(id)
                        .to_owned();
                    devices.push(AudioOutputDevice {
                        id: id.to_owned(),
                        description,
                        is_default: id == "auto",
                    });
                }
            }
        }
        if !devices.iter().any(|d| d.id == "auto") {
            devices.insert(
                0,
                AudioOutputDevice {
                    id: "auto".into(),
                    description: "System Default".into(),
                    is_default: true,
                },
            );
        }
        devices
    }

    pub fn execute(
        &mut self,
        generation: u64,
        command: PlaybackCommand,
    ) -> Result<PlaybackSnapshot, PlaybackError> {
        self.generation = generation;
        let map_err = |msg: String| PlaybackError::new("mpv_error", msg);

        match command {
            PlaybackCommand::Load {
                source_id,
                url,
                headers,
            } => {
                self.source_id = source_id;
                self.last_error = None;
                self.last_error_kind = None;
                self.last_ao_error.clear();
                self.ended_pending = false;
                self.pending_seek = None;
                self.apply_headers(&headers).map_err(map_err)?;
                self.set_property("pause", "yes").map_err(map_err)?;
                self.run_command(&["loadfile", &url, "replace"])
                    .map_err(map_err)?;
            }
            PlaybackCommand::Play { source_id } => {
                if !source_id.is_empty() {
                    self.source_id = source_id;
                }
                self.last_error = None;
                self.last_error_kind = None;
                self.ended_pending = false;
                self.set_property("pause", "no").map_err(map_err)?;
            }
            PlaybackCommand::Pause { source_id } => {
                if !source_id.is_empty() {
                    self.source_id = source_id;
                }
                self.set_property("pause", "yes").map_err(map_err)?;
            }
            PlaybackCommand::Stop { source_id } => {
                self.source_id = source_id;
                self.ended_pending = false;
                self.pending_seek = None;
                self.last_error = None;
                self.last_error_kind = None;
                self.run_command(&["stop"]).map_err(map_err)?;
            }
            PlaybackCommand::Seek { source_id, seconds } => {
                if !source_id.is_empty() {
                    self.source_id = source_id;
                }
                let clamped = seconds.max(0.0);
                let code = self.set_property_raw("time-pos", &clamped.to_string());
                if code == MPV_ERROR_PROPERTY_UNAVAILABLE {
                    self.pending_seek = Some(clamped);
                } else {
                    self.check_code(code, "seek").map_err(map_err)?;
                    self.pending_seek = None;
                }
            }
            PlaybackCommand::Volume { source_id, volume } => {
                if !source_id.is_empty() {
                    self.source_id = source_id;
                }
                self.volume = volume.clamp(0.0, 1.0);
                self.set_property("volume", &format!("{:.2}", self.volume * 100.0))
                    .map_err(map_err)?;
            }
            PlaybackCommand::Speed { source_id, speed } => {
                if !source_id.is_empty() {
                    self.source_id = source_id;
                }
                self.speed = speed.clamp(0.25, 4.0);
                self.set_property("speed", &format!("{:.4}", self.speed))
                    .map_err(map_err)?;
            }
            PlaybackCommand::Pitch {
                source_id,
                semitones,
            } => {
                if !source_id.is_empty() {
                    self.source_id = source_id;
                }
                let rounded = semitones.round().clamp(-12.0, 12.0);
                self.pitch_semitones = rounded;
                let filter = if rounded == 0.0 {
                    String::new()
                } else {
                    format!("lavfi=[rubberband=pitch={:.8}]", 2f64.powf(rounded / 12.0))
                };
                self.set_property("af", &filter).map_err(map_err)?;
            }
            PlaybackCommand::Loop { source_id, enabled } => {
                if !source_id.is_empty() {
                    self.source_id = source_id;
                }
                self.loop_enabled = enabled;
                self.set_property("loop-file", if enabled { "inf" } else { "no" })
                    .map_err(map_err)?;
            }
            PlaybackCommand::OutputDevice {
                source_id,
                device_id,
            } => {
                if !source_id.is_empty() {
                    self.source_id = source_id;
                }
                self.set_property("audio-device", &device_id)
                    .map_err(map_err)?;
            }
            PlaybackCommand::AudioExclusive { source_id, enabled } => {
                if !source_id.is_empty() {
                    self.source_id = source_id;
                }
                if cfg!(target_os = "windows") {
                    self.set_property("audio-exclusive", if enabled { "yes" } else { "no" })
                        .map_err(map_err)?;
                }
            }
        }

        self.drain_events();
        Ok(self.snapshot())
    }

    pub fn drain_events(&mut self) -> bool {
        let mut changed = false;
        loop {
            let ev_ptr = unsafe { (self.api.wait_event)(self.handle, 0.0) };
            if ev_ptr.is_null() {
                break;
            }
            let ev = unsafe { &*ev_ptr };
            match ev.event_id {
                MPV_EVENT_NONE => break,
                MPV_EVENT_SHUTDOWN => {
                    changed = true;
                    break;
                }
                MPV_EVENT_FILE_LOADED => {
                    changed = true;
                    if let Some(seek) = self.pending_seek.take() {
                        let _ = self.set_property_raw("time-pos", &seek.to_string());
                    }
                }
                MPV_EVENT_END_FILE => {
                    changed = true;
                    if !ev.data.is_null() {
                        let end = unsafe { &*(ev.data as *const MpvEventEndFile) };
                        if end.reason == MPV_END_FILE_REASON_EOF {
                            self.ended_pending = true;
                        } else if end.reason == MPV_END_FILE_REASON_ERROR {
                            let is_ao = end.error == MPV_ERROR_AO_INIT_FAILED
                                || self.last_ao_error.contains("AUDCLNT_E_");
                            self.last_error_kind = Some(if is_ao {
                                PlaybackErrorKind::AudioDevice
                            } else {
                                PlaybackErrorKind::Playback
                            });
                            self.last_error = Some(self.mpv_error_string(end.error));
                        }
                    }
                }
                MPV_EVENT_LOG_MESSAGE => {
                    if !ev.data.is_null() {
                        let log = unsafe { &*(ev.data as *const MpvEventLogMessage) };
                        let prefix = unsafe {
                            if log.prefix.is_null() {
                                ""
                            } else {
                                CStr::from_ptr(log.prefix).to_str().unwrap_or("")
                            }
                        };
                        let text = unsafe {
                            if log.text.is_null() {
                                ""
                            } else {
                                CStr::from_ptr(log.text).to_str().unwrap_or("")
                            }
                        };
                        if prefix.contains("ao") || text.contains("AUDCLNT_E_") {
                            self.last_ao_error = text.trim().to_owned();
                        }
                    }
                }
                _ => {}
            }
        }

        if !self.source_id.is_empty() && self.last_device_probe.elapsed() >= Duration::from_secs(1) {
            self.last_device_probe = Instant::now();
            let current: HashSet<String> = self
                .list_audio_devices()
                .into_iter()
                .map(|d| d.id)
                .collect();
            if let Some(prev) = &self.known_devices {
                if prev.difference(&current).next().is_some() {
                    self.device_removed_pending = true;
                    changed = true;
                }
                if current.difference(prev).next().is_some() {
                    self.device_added_pending = true;
                    changed = true;
                }
            }
            self.known_devices = Some(current);
        }

        changed
    }

    pub fn snapshot(&mut self) -> PlaybackSnapshot {
        let idle = self.get_flag_property("idle-active", true);
        let paused = self.get_flag_property("pause", true);
        let paused_for_cache = self.get_flag_property("paused-for-cache", false);
        let eof_reached = self.get_flag_property("eof-reached", false);
        let current_time = self.get_double_property("time-pos", 0.0).max(0.0);
        let duration = self.get_double_property("duration", 0.0).max(0.0);

        let ended = self.ended_pending || eof_reached;
        self.ended_pending = false;

        let state = if self.last_error.is_some() {
            PlaybackState::Error
        } else if idle && self.source_id.is_empty() {
            PlaybackState::None
        } else if paused_for_cache {
            PlaybackState::Buffering
        } else if paused {
            PlaybackState::Paused
        } else {
            PlaybackState::Playing
        };

        let audio_device_removed = std::mem::take(&mut self.device_removed_pending);
        let audio_device_added = std::mem::take(&mut self.device_added_pending);

        PlaybackSnapshot {
            generation: self.generation,
            source_id: self.source_id.clone(),
            state,
            current_time,
            duration,
            volume: self.volume,
            speed: self.speed,
            pitch_semitones: self.pitch_semitones,
            loop_enabled: self.loop_enabled,
            ended,
            error: self.last_error.clone(),
            error_kind: self.last_error_kind,
            audio_device_removed,
            audio_device_added,
        }
    }

    fn apply_headers(&self, headers: &HashMap<String, String>) -> Result<(), String> {
        let escaped: Vec<String> = headers
            .iter()
            .map(|(k, v)| {
                format!("{k}: {v}")
                    .replace('\\', "\\\\")
                    .replace(',', "\\,")
            })
            .collect();
        self.set_property("http-header-fields", &escaped.join(","))
    }

    fn probe_decoders(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(raw) = self.get_string_property("decoder-list") {
            if let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&raw) {
                for item in items {
                    for key in ["codec", "driver"] {
                        if let Some(name) = item.get(key).and_then(Value::as_str) {
                            if matches!(
                                name,
                                "ac4" | "eac3" | "flac" | "alac" | "aac" | "mp3" | "opus"
                            ) && !out.iter().any(|existing| existing == name)
                            {
                                out.push(name.to_owned());
                            }
                        }
                    }
                }
            }
        }
        out
    }

    fn set_option_best_effort(&self, name: &str, value: &str) -> Result<(), String> {
        let cname = CString::new(name).map_err(|_| "invalid option name".to_owned())?;
        let cval = CString::new(value).map_err(|_| "invalid option value".to_owned())?;
        let code = unsafe { (self.api.set_option_string)(self.handle, cname.as_ptr(), cval.as_ptr()) };
        if code == MPV_ERROR_OPTION_NOT_FOUND && matches!(name, "load-scripts" | "osc") {
            return Ok(());
        }
        self.check_code(code, name)
    }

    fn set_property_raw(&self, name: &str, value: &str) -> c_int {
        let Ok(cname) = CString::new(name) else {
            return -1;
        };
        let Ok(cval) = CString::new(value) else {
            return -1;
        };
        unsafe { (self.api.set_property_string)(self.handle, cname.as_ptr(), cval.as_ptr()) }
    }

    fn set_property(&self, name: &str, value: &str) -> Result<(), String> {
        let code = self.set_property_raw(name, value);
        self.check_code(code, name)
    }

    fn run_command(&self, args: &[&str]) -> Result<(), String> {
        let cstrings: Vec<CString> = args
            .iter()
            .map(|a| CString::new(*a).map_err(|_| "invalid mpv command arg".to_owned()))
            .collect::<Result<_, _>>()?;
        let mut ptrs: Vec<*const c_char> = cstrings.iter().map(|s| s.as_ptr()).collect();
        ptrs.push(ptr::null());
        let code = unsafe { (self.api.command)(self.handle, ptrs.as_ptr()) };
        self.check_code(code, args.first().copied().unwrap_or("command"))
    }

    fn get_string_property(&self, name: &str) -> Option<String> {
        let cname = CString::new(name).ok()?;
        let raw = unsafe { (self.api.get_property_string)(self.handle, cname.as_ptr()) };
        if raw.is_null() {
            return None;
        }
        let text = unsafe { CStr::from_ptr(raw).to_string_lossy().into_owned() };
        unsafe { (self.api.free)(raw as *mut c_void) };
        Some(text)
    }

    fn get_flag_property(&self, name: &str, fallback: bool) -> bool {
        let Ok(cname) = CString::new(name) else {
            return fallback;
        };
        let mut out: c_int = 0;
        let code = unsafe {
            (self.api.get_property)(
                self.handle,
                cname.as_ptr(),
                MPV_FORMAT_FLAG,
                (&mut out as *mut c_int).cast(),
            )
        };
        if code >= 0 { out != 0 } else { fallback }
    }

    fn get_double_property(&self, name: &str, fallback: f64) -> f64 {
        let Ok(cname) = CString::new(name) else {
            return fallback;
        };
        let mut out: c_double = 0.0;
        let code = unsafe {
            (self.api.get_property)(
                self.handle,
                cname.as_ptr(),
                MPV_FORMAT_DOUBLE,
                (&mut out as *mut c_double).cast(),
            )
        };
        if code >= 0 && out.is_finite() {
            out
        } else {
            fallback
        }
    }

    fn mpv_error_string(&self, code: c_int) -> String {
        let ptr = unsafe { (self.api.error_string)(code) };
        if ptr.is_null() {
            format!("mpv error {code}")
        } else {
            unsafe { CStr::from_ptr(ptr).to_string_lossy().into_owned() }
        }
    }

    fn check_code(&self, code: c_int, context: &str) -> Result<(), String> {
        if code < 0 {
            Err(format!("{context}: {}", self.mpv_error_string(code)))
        } else {
            Ok(())
        }
    }
}

impl Drop for MpvEngine {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { (self.api.terminate_destroy)(self.handle) };
            self.handle = ptr::null_mut();
        }
    }
}

/// Offline transcode of an audio file using libmpv's built-in encoding mode (`o`/`of`/`oac`).
pub fn transcode_with_libmpv(
    lib_path: &Path,
    input: &Path,
    output: &Path,
    format: &str,
    encoder: &str,
    encoder_opts: &str,
) -> Result<(), String> {
    let api = unsafe { MpvApi::load(lib_path)? };
    let handle = unsafe { (api.create)() };
    if handle.is_null() {
        return Err("mpv_create returned null".into());
    }

    struct HandleGuard {
        api: MpvApi,
        handle: *mut c_void,
    }
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                unsafe { (self.api.terminate_destroy)(self.handle) };
                self.handle = ptr::null_mut();
            }
        }
    }

    let guard = HandleGuard { api, handle };

    let set_opt = |k: &str, v: &str| -> Result<(), String> {
        let ck = CString::new(k).map_err(|_| format!("invalid option key {k}"))?;
        let cv = CString::new(v).map_err(|_| format!("invalid option value for {k}"))?;
        let rc = unsafe { (guard.api.set_option_string)(guard.handle, ck.as_ptr(), cv.as_ptr()) };
        if rc < 0 {
            let ptr = unsafe { (guard.api.error_string)(rc) };
            let msg = if ptr.is_null() {
                format!("mpv error {rc}")
            } else {
                unsafe { CStr::from_ptr(ptr).to_string_lossy().into_owned() }
            };
            Err(format!("set_option({k}={v}): {msg}"))
        } else {
            Ok(())
        }
    };

    set_opt("vo", "null")?;
    set_opt("vid", "no")?;
    set_opt("audio-display", "no")?;
    set_opt("terminal", "no")?;
    set_opt("config", "no")?;
    set_opt("load-scripts", "no")?;
    set_opt("ytdl", "no")?;
    set_opt("pause", "no")?;
    set_opt("o", &output.to_string_lossy())?;
    set_opt("of", format)?;
    set_opt("oac", encoder)?;
    if !encoder_opts.trim().is_empty() {
        set_opt("oacopts", encoder_opts.trim())?;
    }

    let init_rc = unsafe { (guard.api.initialize)(guard.handle) };
    if init_rc < 0 {
        return Err(format!("mpv_initialize failed for transcode ({init_rc})"));
    }

    let warn_c = CString::new("warn").unwrap();
    let _ = unsafe { (guard.api.request_log_messages)(guard.handle, warn_c.as_ptr()) };

    let c_cmd = CString::new("loadfile").unwrap();
    let c_input =
        CString::new(input.to_string_lossy().as_bytes()).map_err(|_| "invalid input path")?;
    let c_mode = CString::new("replace").unwrap();
    let argv = [c_cmd.as_ptr(), c_input.as_ptr(), c_mode.as_ptr(), ptr::null()];
    let cmd_rc = unsafe { (guard.api.command)(guard.handle, argv.as_ptr()) };
    if cmd_rc < 0 {
        return Err(format!("mpv loadfile failed ({cmd_rc})"));
    }

    let mut last_log = String::new();
    let deadline = Instant::now() + Duration::from_secs(300);
    while Instant::now() < deadline {
        let ev_ptr = unsafe { (guard.api.wait_event)(guard.handle, 0.25) };
        if ev_ptr.is_null() {
            continue;
        }
        let ev = unsafe { &*ev_ptr };
        match ev.event_id {
            MPV_EVENT_LOG_MESSAGE => {
                if !ev.data.is_null() {
                    let msg = unsafe { &*(ev.data as *const MpvEventLogMessage) };
                    if !msg.text.is_null() {
                        let text = unsafe { CStr::from_ptr(msg.text).to_string_lossy() }
                            .trim()
                            .to_owned();
                        if !text.is_empty() {
                            last_log = text;
                        }
                    }
                }
            }
            MPV_EVENT_END_FILE => {
                if !ev.data.is_null() {
                    let end = unsafe { &*(ev.data as *const MpvEventEndFile) };
                    if end.reason == MPV_END_FILE_REASON_ERROR {
                        let detail = if last_log.is_empty() {
                            format!("libmpv transcode error ({})", end.error)
                        } else {
                            format!("libmpv transcode error ({}): {last_log}", end.error)
                        };
                        return Err(detail);
                    }
                }
                return Ok(());
            }
            MPV_EVENT_SHUTDOWN => {
                return Ok(());
            }
            _ => {}
        }
    }

    Err("libmpv transcode timed out after 300s".into())
}
