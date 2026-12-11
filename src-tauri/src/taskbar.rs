//! Native Windows taskbar thumbnail playback controls (`ITaskbarList3`) and
//! DWM iconic artwork thumbnails (`normal.taskbarThumb === "artwork"`).
//!
//! Replaces Electron's C++ `TaskbarThumbnailManager.node` with pure Rust Win32
//! DWM + WIC (Windows Imaging Component) for zero extra image crates.

use tauri::{AppHandle, WebviewWindow};

#[cfg(target_os = "windows")]
mod imp {
    use serde_json::json;
    use std::{
        ffi::c_void,
        sync::{Arc, Mutex, MutexGuard, OnceLock},
    };
    use tauri::{AppHandle, Emitter, WebviewWindow};
    use windows::{
        Win32::{
            Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
            Graphics::{
                Dwm::{
                    DWMWA_FORCE_ICONIC_REPRESENTATION, DWMWA_HAS_ICONIC_BITMAP,
                    DwmInvalidateIconicBitmaps, DwmSetIconicLivePreviewBitmap,
                    DwmSetIconicThumbnail, DwmSetWindowAttribute,
                },
                Gdi::{
                    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection,
                    DIB_RGB_COLORS, DeleteObject, HBITMAP,
                },
                Imaging::{
                    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, IWICImagingFactory,
                    WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant,
                    WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnLoad,
                },
            },
            System::Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            },
            UI::{
                Shell::{
                    DefSubclassProc, ITaskbarList3, RemoveWindowSubclass, SetWindowSubclass,
                    THB_FLAGS, THB_ICON, THB_TOOLTIP, THBF_ENABLED, THBN_CLICKED, THUMBBUTTON,
                    TaskbarList,
                },
                WindowsAndMessaging::{
                    CreateIconIndirect, GetClientRect, HICON, ICONINFO, RegisterWindowMessageW,
                    WM_COMMAND, WM_NCDESTROY,
                },
            },
        },
        core::PCWSTR,
    };

    const BUS_COMMAND_EVENT: &str = "baka://bus/command";
    const BTN_PREV: u32 = 1001;
    const BTN_PLAY_PAUSE: u32 = 1002;
    const BTN_NEXT: u32 = 1003;
    const WM_DWMSENDICONICTHUMBNAIL: u32 = 0x0323;
    const WM_DWMSENDICONICLIVEPREVIEWBITMAP: u32 = 0x0326;

    struct TaskbarState {
        app: AppHandle,
        hwnd: isize,
        taskbar_created_msg: u32,
        icon_prev: isize,
        icon_play: isize,
        icon_pause: isize,
        icon_next: isize,
        refreshes: RefreshQueue,
        artwork: Mutex<Artwork>,
    }

    enum Refresh {
        Playback(bool),
        TaskbarCreated,
        Artwork,
    }

    #[derive(Default)]
    struct PendingRefresh {
        scheduled: bool,
        playing: bool,
        buttons_dirty: bool,
        needs_add: bool,
        artwork_dirty: bool,
    }

    struct RefreshQueue(Mutex<PendingRefresh>);

    impl RefreshQueue {
        fn new() -> Self {
            Self(Mutex::new(PendingRefresh {
                needs_add: true,
                ..PendingRefresh::default()
            }))
        }

        fn pending(&self) -> MutexGuard<'_, PendingRefresh> {
            self.0.lock().unwrap_or_else(|error| error.into_inner())
        }

        fn request(&self, refresh: Refresh) -> bool {
            let mut pending = self.pending();
            match refresh {
                Refresh::Playback(playing) => {
                    if pending.playing == playing {
                        return false;
                    }
                    pending.playing = playing;
                    pending.buttons_dirty = true;
                }
                Refresh::TaskbarCreated => {
                    pending.buttons_dirty = true;
                    pending.needs_add = true;
                    pending.artwork_dirty = true;
                }
                Refresh::Artwork => pending.artwork_dirty = true,
            }
            !std::mem::replace(&mut pending.scheduled, true)
        }

        fn drain(
            &self,
            mut publish_buttons: impl FnMut(bool, bool) -> bool,
            mut publish_artwork: impl FnMut(),
        ) {
            loop {
                let (buttons, artwork) = {
                    let mut pending = self.pending();
                    if !pending.buttons_dirty && !pending.artwork_dirty {
                        pending.scheduled = false;
                        return;
                    }
                    let buttons = std::mem::take(&mut pending.buttons_dirty)
                        .then(|| (pending.playing, std::mem::take(&mut pending.needs_add)));
                    (buttons, std::mem::take(&mut pending.artwork_dirty))
                };
                if let Some((playing, add)) = buttons
                    && !publish_buttons(playing, add)
                    && add
                {
                    self.pending().needs_add = true;
                }
                if artwork {
                    publish_artwork();
                }
            }
        }
    }

    #[derive(Default)]
    struct Artwork {
        enabled: bool,
        bytes: Option<Arc<[u8]>>,
        url: Option<String>,
    }

    impl TaskbarState {
        fn request_refresh(&'static self, refresh: Refresh) {
            if !self.refreshes.request(refresh) {
                return;
            }
            if let Err(error) = self.app.run_on_main_thread(move || {
                self.refreshes.drain(
                    |playing, add| publish_buttons(self, playing, add),
                    || sync_dwm_iconic_attributes(self),
                );
            }) {
                self.refreshes.pending().scheduled = false;
                eprintln!("Failed to schedule taskbar refresh: {error}");
            }
        }

        fn preview(&self) -> Option<Arc<[u8]>> {
            let artwork = self
                .artwork
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if artwork.enabled {
                artwork.bytes.clone()
            } else {
                None
            }
        }
    }

    static STATE: OnceLock<TaskbarState> = OnceLock::new();

    fn to_wide_tooltip(text: &str) -> [u16; 260] {
        let mut buf = [0u16; 260];
        for (dst, ch) in buf.iter_mut().zip(text.encode_utf16()) {
            *dst = ch;
        }
        buf
    }

    /// Build a crisp 16×16 white vector-rasterized BGRA HICON for the taskbar toolbar.
    unsafe fn create_glyph_icon(kind: &str) -> HICON {
        const SIZE: i32 = 16;
        let mut pixels = [0u32; (SIZE * SIZE) as usize];

        let mut set_px = |x: i32, y: i32, alpha: u8| {
            if (0..SIZE).contains(&x) && (0..SIZE).contains(&y) {
                let a = alpha as u32;
                pixels[(y * SIZE + x) as usize] = (a << 24) | (a << 16) | (a << 8) | a;
            }
        };

        match kind {
            "play" => {
                for y in 3i32..=12 {
                    let dist = (y - 7).abs().min((y - 8).abs());
                    let span = (6 - dist).max(1);
                    for dx in 0..=span {
                        set_px(5 + dx, y, 255);
                    }
                }
            }
            "pause" => {
                for y in 3i32..=12 {
                    for x in [4, 5, 6, 9, 10, 11] {
                        set_px(x, y, 255);
                    }
                }
            }
            "prev" => {
                for y in 3i32..=12 {
                    set_px(3, y, 255);
                    set_px(4, y, 255);
                    let dist = (y - 7).abs().min((y - 8).abs());
                    let span = (5 - dist).max(0);
                    for dx in 0..=span {
                        set_px(12 - dx, y, 255);
                    }
                }
            }
            "next" => {
                for y in 3i32..=12 {
                    let dist = (y - 7).abs().min((y - 8).abs());
                    let span = (5 - dist).max(0);
                    for dx in 0..=span {
                        set_px(3 + dx, y, 255);
                    }
                    set_px(11, y, 255);
                    set_px(12, y, 255);
                }
            }
            _ => {}
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: SIZE,
                biHeight: -SIZE,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits: *mut c_void = std::ptr::null_mut();
        let Ok(color_bmp) =
            (unsafe { CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) })
        else {
            return HICON::default();
        };
        if !bits.is_null() {
            unsafe {
                std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u32, pixels.len());
            }
        }
        let mask_bmp: HBITMAP = unsafe { CreateBitmap(SIZE, SIZE, 1, 1, None) };
        let info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let icon = unsafe { CreateIconIndirect(&info) }.unwrap_or_default();
        unsafe {
            let _ = DeleteObject(color_bmp.into());
            let _ = DeleteObject(mask_bmp.into());
        }
        icon
    }

    /// Decode JPEG/PNG/WebP cover image bytes via Windows WIC and scale aspect-fit into a 32-bit BGRA HBITMAP.
    unsafe fn decode_artwork_to_hbitmap(raw: &[u8], max_w: u32, max_h: u32) -> Option<HBITMAP> {
        if raw.is_empty() || max_w == 0 || max_h == 0 {
            return None;
        }
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
            let stream = factory.CreateStream().ok()?;
            stream.InitializeFromMemory(raw).ok()?;
            let decoder = factory
                .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnLoad)
                .ok()?;
            let frame = decoder.GetFrame(0).ok()?;

            let mut src_w = 0u32;
            let mut src_h = 0u32;
            frame.GetSize(&mut src_w, &mut src_h).ok()?;
            if src_w == 0 || src_h == 0 {
                return None;
            }

            let scale = (max_w as f64 / src_w as f64).min(max_h as f64 / src_h as f64);
            let dst_w = ((src_w as f64 * scale).round() as u32).clamp(1, max_w);
            let dst_h = ((src_h as f64 * scale).round() as u32).clamp(1, max_h);

            let scaler = factory.CreateBitmapScaler().ok()?;
            scaler
                .Initialize(&frame, dst_w, dst_h, WICBitmapInterpolationModeFant)
                .ok()?;

            let converter = factory.CreateFormatConverter().ok()?;
            converter
                .Initialize(
                    &scaler,
                    &GUID_WICPixelFormat32bppBGRA,
                    WICBitmapDitherTypeNone,
                    None,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .ok()?;

            let stride = dst_w.checked_mul(4)?;
            let buf_size = stride.checked_mul(dst_h)? as usize;

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: dst_w as i32,
                    biHeight: -(dst_h as i32), // top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut bits: *mut c_void = std::ptr::null_mut();
            let hbmp = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
            if bits.is_null() {
                let _ = DeleteObject(hbmp.into());
                return None;
            }
            let slice = std::slice::from_raw_parts_mut(bits as *mut u8, buf_size);
            if converter
                .CopyPixels(std::ptr::null(), stride, slice)
                .is_err()
            {
                let _ = DeleteObject(hbmp.into());
                return None;
            }
            Some(hbmp)
        }
    }

    fn sync_dwm_iconic_attributes(state: &TaskbarState) {
        let enable = i32::from(state.preview().is_some());
        let hwnd = HWND(state.hwnd as *mut c_void);
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_FORCE_ICONIC_REPRESENTATION,
                (&enable as *const i32) as *const c_void,
                std::mem::size_of::<i32>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_HAS_ICONIC_BITMAP,
                (&enable as *const i32) as *const c_void,
                std::mem::size_of::<i32>() as u32,
            );
            let _ = DwmInvalidateIconicBitmaps(hwnd);
        }
    }

    fn publish_buttons(state: &TaskbarState, playing: bool, add: bool) -> bool {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let Ok(taskbar): Result<ITaskbarList3, _> =
                CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER)
            else {
                return false;
            };
            if taskbar.HrInit().is_err() {
                return false;
            }
            let hwnd = HWND(state.hwnd as *mut c_void);
            let play_icon = if playing {
                HICON(state.icon_pause as *mut c_void)
            } else {
                HICON(state.icon_play as *mut c_void)
            };
            let play_tip = if playing { "暂停" } else { "播放" };

            let buttons = [
                THUMBBUTTON {
                    dwMask: THB_ICON | THB_TOOLTIP | THB_FLAGS,
                    iId: BTN_PREV,
                    iBitmap: 0,
                    hIcon: HICON(state.icon_prev as *mut c_void),
                    szTip: to_wide_tooltip("上一首"),
                    dwFlags: THBF_ENABLED,
                },
                THUMBBUTTON {
                    dwMask: THB_ICON | THB_TOOLTIP | THB_FLAGS,
                    iId: BTN_PLAY_PAUSE,
                    iBitmap: 0,
                    hIcon: play_icon,
                    szTip: to_wide_tooltip(play_tip),
                    dwFlags: THBF_ENABLED,
                },
                THUMBBUTTON {
                    dwMask: THB_ICON | THB_TOOLTIP | THB_FLAGS,
                    iId: BTN_NEXT,
                    iBitmap: 0,
                    hIcon: HICON(state.icon_next as *mut c_void),
                    szTip: to_wide_tooltip("下一首"),
                    dwFlags: THBF_ENABLED,
                },
            ];

            if add && taskbar.ThumbBarAddButtons(hwnd, &buttons).is_ok() {
                return true;
            }
            taskbar.ThumbBarUpdateButtons(hwnd, &buttons).is_ok()
        }
    }

    unsafe extern "system" fn subclass_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        subclass: usize,
        _: usize,
    ) -> LRESULT {
        if msg == WM_NCDESTROY {
            unsafe {
                let _ = RemoveWindowSubclass(hwnd, Some(subclass_wndproc), subclass);
            }
        } else if let Some(state) = STATE.get() {
            if msg == state.taskbar_created_msg && msg != 0 {
                state.request_refresh(Refresh::TaskbarCreated);
            } else if matches!(
                msg,
                WM_DWMSENDICONICTHUMBNAIL | WM_DWMSENDICONICLIVEPREVIEWBITMAP
            ) && let Some(bytes) = state.preview()
            {
                let thumbnail = msg == WM_DWMSENDICONICTHUMBNAIL;
                let (width, height) = if thumbnail {
                    (
                        ((lparam.0 >> 16) & 0xffff) as u32,
                        (lparam.0 & 0xffff) as u32,
                    )
                } else {
                    let mut rect = RECT::default();
                    let _ = unsafe { GetClientRect(hwnd, &mut rect) };
                    (
                        (rect.right - rect.left).clamp(200, 640) as u32,
                        (rect.bottom - rect.top).clamp(200, 640) as u32,
                    )
                };
                if let Some(bitmap) = unsafe { decode_artwork_to_hbitmap(&bytes, width, height) } {
                    unsafe {
                        if thumbnail {
                            let _ = DwmSetIconicThumbnail(hwnd, bitmap, 0);
                        } else {
                            let _ = DwmSetIconicLivePreviewBitmap(hwnd, bitmap, None, 0);
                        }
                        let _ = DeleteObject(bitmap.into());
                    }
                    return LRESULT(0);
                }
            } else if msg == WM_COMMAND && ((wparam.0 >> 16) & 0xffff) as u32 == THBN_CLICKED {
                let command = match (wparam.0 & 0xffff) as u32 {
                    BTN_PREV => Some("SkipToPrevious"),
                    BTN_PLAY_PAUSE => Some("TogglePlayerState"),
                    BTN_NEXT => Some("SkipToNext"),
                    _ => None,
                };
                if let Some(command) = command {
                    let _ = state
                        .app
                        .emit(BUS_COMMAND_EVENT, json!({ "command": command }));
                    return LRESULT(0);
                }
            }
        }
        unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
    }

    pub fn attach(app: AppHandle, window: &WebviewWindow, artwork_mode: bool) {
        let Ok(raw_hwnd) = window.hwnd() else {
            return;
        };
        let hwnd = HWND(raw_hwnd.0 as *mut c_void);

        unsafe {
            let msg_name: Vec<u16> = "TaskbarButtonCreated\0".encode_utf16().collect();
            let taskbar_created_msg = RegisterWindowMessageW(PCWSTR(msg_name.as_ptr()));

            let icon_prev = create_glyph_icon("prev").0 as isize;
            let icon_play = create_glyph_icon("play").0 as isize;
            let icon_pause = create_glyph_icon("pause").0 as isize;
            let icon_next = create_glyph_icon("next").0 as isize;

            if let Err(error) = SetWindowSubclass(hwnd, Some(subclass_wndproc), 1, 0).ok() {
                eprintln!("Failed to attach taskbar controls: {error}");
                return;
            }
            let state = STATE.get_or_init(|| TaskbarState {
                app,
                hwnd: raw_hwnd.0 as isize,
                taskbar_created_msg,
                icon_prev,
                icon_play,
                icon_pause,
                icon_next,
                refreshes: RefreshQueue::new(),
                artwork: Mutex::new(Artwork {
                    enabled: artwork_mode,
                    ..Artwork::default()
                }),
            });
            state.request_refresh(Refresh::TaskbarCreated);
        }
    }

    pub fn update_playing(playing: bool) {
        if let Some(state) = STATE.get() {
            state.request_refresh(Refresh::Playback(playing));
        }
    }

    pub fn set_artwork_mode(enabled: bool) -> Option<String> {
        let state = STATE.get()?;
        let to_fetch = {
            let mut artwork = state
                .artwork
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if artwork.enabled == enabled {
                return None;
            }
            artwork.enabled = enabled;
            if enabled && artwork.bytes.is_none() {
                artwork.url.clone()
            } else {
                None
            }
        };
        state.request_refresh(Refresh::Artwork);
        to_fetch
    }

    pub fn should_fetch_artwork(url: &str) -> bool {
        let Some(state) = STATE.get() else {
            return false;
        };
        let (fetch, clear_preview) = {
            let mut artwork = state
                .artwork
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let mut clear_preview = false;
            if artwork.url.as_deref() != Some(url) {
                artwork.url = Some(url.to_owned());
                clear_preview = artwork.bytes.take().is_some() && artwork.enabled;
            }
            (artwork.enabled && artwork.bytes.is_none(), clear_preview)
        };
        if clear_preview {
            state.request_refresh(Refresh::Artwork);
        }
        fetch
    }

    pub fn set_artwork_bytes(url: Option<String>, bytes: Option<Vec<u8>>) {
        let Some(state) = STATE.get() else {
            return;
        };
        let bytes = bytes.map(Arc::from);
        {
            let mut artwork = state
                .artwork
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if url.is_some() && url != artwork.url {
                return;
            }
            let refresh = artwork.enabled && (artwork.bytes.is_some() || bytes.is_some());
            artwork.url = url;
            artwork.bytes = bytes;
            if !refresh {
                return;
            }
        }
        state.request_refresh(Refresh::Artwork);
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows::{
            Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, SendMessageW, WM_GETTEXTLENGTH, WS_EX_NOACTIVATE,
                WS_EX_TOOLWINDOW, WS_OVERLAPPEDWINDOW,
            },
            core::w,
        };

        #[test]
        fn playback_change_during_shell_publication_writes_the_newest_icon_last() {
            let queue = RefreshQueue::new();
            assert!(queue.request(Refresh::TaskbarCreated));
            assert!(!queue.request(Refresh::Playback(true)));
            let mut calls = Vec::new();
            let mut displayed_icon = None;
            queue.drain(
                |playing, add| {
                    if playing {
                        assert!(!queue.request(Refresh::Playback(true)));
                        assert!(!queue.request(Refresh::Playback(false)));
                    }
                    displayed_icon = Some(if playing { "pause" } else { "play" });
                    calls.push((playing, add));
                    true
                },
                || {},
            );
            assert_eq!(displayed_icon, Some("play"));
            assert_eq!(calls, [(true, true), (false, false)]);
            assert!(!queue.request(Refresh::Playback(false)));
        }

        #[test]
        fn artwork_change_between_dwm_attribute_writes_is_applied_after_invalidation() {
            let queue = RefreshQueue::new();
            assert!(queue.request(Refresh::Artwork));
            let mut enabled = true;
            let mut attributes = (false, false);
            let mut invalidations = Vec::new();
            queue.drain(
                |_, _| panic!("unexpected button refresh"),
                || {
                    let snapshot = enabled;
                    attributes.0 = snapshot;
                    if snapshot {
                        enabled = false;
                        assert!(!queue.request(Refresh::Artwork));
                        assert!(!queue.request(Refresh::Artwork));
                    }
                    attributes.1 = snapshot;
                    invalidations.push(attributes);
                },
            );
            assert_eq!(invalidations, [(true, true), (false, false)]);
        }

        #[test]
        fn explorer_recreation_forces_an_add_but_a_failed_add_waits_for_new_work() {
            let queue = RefreshQueue::new();
            let mut attempts = 0;
            assert!(queue.request(Refresh::TaskbarCreated));
            queue.drain(
                |_, add| {
                    assert!(add);
                    attempts += 1;
                    match attempts {
                        1 => {
                            assert!(!queue.request(Refresh::TaskbarCreated));
                            true
                        }
                        2 => false,
                        _ => panic!("failed add retried without new work"),
                    }
                },
                || {},
            );
            assert_eq!(attempts, 2);
            assert!(!queue.request(Refresh::Playback(false)));
            assert!(queue.request(Refresh::Playback(true)));
            queue.drain(
                |playing, add| {
                    assert!(playing && add);
                    attempts += 1;
                    true
                },
                || panic!("unexpected artwork refresh"),
            );
            assert_eq!(attempts, 3);
        }

        #[test]
        fn forwards_native_messages_even_before_taskbar_state_is_available() {
            unsafe {
                let hwnd = CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    w!("STATIC"),
                    w!("Playback"),
                    WS_OVERLAPPEDWINDOW,
                    0,
                    0,
                    100,
                    60,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap();
                SetWindowSubclass(hwnd, Some(subclass_wndproc), 1, 0)
                    .ok()
                    .unwrap();
                let length = SendMessageW(hwnd, WM_GETTEXTLENGTH, None, None);
                DestroyWindow(hwnd).unwrap();
                assert_eq!(length, LRESULT(8));
            }
        }
    }
}

pub fn attach_taskbar_controls(app: AppHandle, window: &WebviewWindow, artwork_mode: bool) {
    #[cfg(target_os = "windows")]
    imp::attach(app, window, artwork_mode);
    #[cfg(not(target_os = "windows"))]
    let _ = (app, window, artwork_mode);
}

pub fn update_playback_state(playing: bool) {
    #[cfg(target_os = "windows")]
    imp::update_playing(playing);
    #[cfg(not(target_os = "windows"))]
    let _ = playing;
}

pub fn set_artwork_mode(enabled: bool, proxy_url: Option<String>) {
    #[cfg(target_os = "windows")]
    {
        if let Some(url) = imp::set_artwork_mode(enabled) {
            update_artwork_from_url(proxy_url, Some(url));
        }
    }
    #[cfg(not(target_os = "windows"))]
    let _ = (enabled, proxy_url);
}

pub fn update_artwork_from_url(proxy_url: Option<String>, cover_url: Option<String>) {
    #[cfg(target_os = "windows")]
    {
        let Some(url) = cover_url.filter(|u| u.starts_with("http://") || u.starts_with("https://"))
        else {
            imp::set_artwork_bytes(None, None);
            return;
        };
        if !imp::should_fetch_artwork(&url) {
            return;
        }
        tauri::async_runtime::spawn(async move {
            let Ok(client) = crate::downloader::build_http_client(proxy_url.as_deref()) else {
                return;
            };
            let Ok(resp) = client
                .get(&url)
                .timeout(std::time::Duration::from_secs(8))
                .send()
                .await
            else {
                return;
            };
            if !resp.status().is_success() {
                return;
            }
            if let Ok(bytes) = resp.bytes().await {
                if !bytes.is_empty() && bytes.len() <= 10 * 1024 * 1024 {
                    imp::set_artwork_bytes(Some(url), Some(bytes.to_vec()));
                }
            }
        });
    }
    #[cfg(not(target_os = "windows"))]
    let _ = (proxy_url, cover_url);
}
