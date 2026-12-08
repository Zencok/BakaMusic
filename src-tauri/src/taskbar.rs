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
        sync::{Mutex, OnceLock},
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
                    ITaskbarList3, THB_FLAGS, THB_ICON, THB_TOOLTIP, THBF_ENABLED, THUMBBUTTON,
                    TaskbarList,
                },
                WindowsAndMessaging::{
                    CallWindowProcW, CreateIconIndirect, GWLP_WNDPROC, GetClientRect, HICON,
                    ICONINFO, RegisterWindowMessageW, SetWindowLongPtrW, WM_COMMAND, WNDPROC,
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
        orig_wndproc: isize,
        taskbar_created_msg: u32,
        icon_prev: isize,
        icon_play: isize,
        icon_pause: isize,
        icon_next: isize,
        buttons_added: bool,
        is_playing: bool,
        artwork_mode: bool,
        artwork_bytes: Option<Vec<u8>>,
        artwork_url: Option<String>,
    }

    static STATE: OnceLock<Mutex<TaskbarState>> = OnceLock::new();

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
    unsafe fn decode_artwork_to_hbitmap(
        raw: &[u8],
        max_w: u32,
        max_h: u32,
    ) -> Option<HBITMAP> {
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
        let enable: i32 = if state.artwork_mode && state.artwork_bytes.is_some() {
            1
        } else {
            0
        };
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

    fn apply_buttons(state: &mut TaskbarState, force_add: bool) {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let Ok(taskbar): Result<ITaskbarList3, _> =
                CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER)
            else {
                return;
            };
            if taskbar.HrInit().is_err() {
                return;
            }
            let hwnd = HWND(state.hwnd as *mut c_void);
            let play_icon = if state.is_playing {
                HICON(state.icon_pause as *mut c_void)
            } else {
                HICON(state.icon_play as *mut c_void)
            };
            let play_tip = if state.is_playing { "暂停" } else { "播放" };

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

            if force_add || !state.buttons_added {
                if taskbar.ThumbBarAddButtons(hwnd, &buttons).is_ok() {
                    state.buttons_added = true;
                } else {
                    let _ = taskbar.ThumbBarUpdateButtons(hwnd, &buttons);
                }
            } else {
                let _ = taskbar.ThumbBarUpdateButtons(hwnd, &buttons);
            }
        }
    }

    unsafe extern "system" fn subclass_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let orig = if let Some(lock) = STATE.get() {
            if let Ok(mut st) = lock.lock() {
                if msg == st.taskbar_created_msg && st.taskbar_created_msg != 0 {
                    apply_buttons(&mut st, true);
                    sync_dwm_iconic_attributes(&st);
                } else if msg == WM_DWMSENDICONICTHUMBNAIL {
                    let max_w = ((lparam.0 >> 16) & 0xffff) as u32;
                    let max_h = (lparam.0 & 0xffff) as u32;
                    if let Some(ref bytes) = st.artwork_bytes {
                        if let Some(hbmp) =
                            unsafe { decode_artwork_to_hbitmap(bytes, max_w, max_h) }
                        {
                            unsafe {
                                let _ = DwmSetIconicThumbnail(hwnd, hbmp, 0);
                                let _ = DeleteObject(hbmp.into());
                            }
                            return LRESULT(0);
                        }
                    }
                } else if msg == WM_DWMSENDICONICLIVEPREVIEWBITMAP {
                    if let Some(ref bytes) = st.artwork_bytes {
                        let mut rect = RECT::default();
                        let _ = unsafe { GetClientRect(hwnd, &mut rect) };
                        let w = ((rect.right - rect.left).max(200) as u32).min(640);
                        let h = ((rect.bottom - rect.top).max(200) as u32).min(640);
                        if let Some(hbmp) = unsafe { decode_artwork_to_hbitmap(bytes, w, h) } {
                            unsafe {
                                let _ = DwmSetIconicLivePreviewBitmap(hwnd, hbmp, None, 0);
                                let _ = DeleteObject(hbmp.into());
                            }
                            return LRESULT(0);
                        }
                    }
                } else if msg == WM_COMMAND {
                    let cmd_id = (wparam.0 & 0xffff) as u32;
                    let bus_cmd = match cmd_id {
                        BTN_PREV => Some("SkipToPrevious"),
                        BTN_PLAY_PAUSE => Some("TogglePlayerState"),
                        BTN_NEXT => Some("SkipToNext"),
                        _ => None,
                    };
                    if let Some(command) = bus_cmd {
                        let _ = st.app.emit(BUS_COMMAND_EVENT, json!({ "command": command }));
                        return LRESULT(0);
                    }
                }
                st.orig_wndproc
            } else {
                0
            }
        } else {
            0
        };

        if orig != 0 {
            let prev: WNDPROC = unsafe { std::mem::transmute(orig) };
            unsafe { CallWindowProcW(prev, hwnd, msg, wparam, lparam) }
        } else {
            LRESULT(0)
        }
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

            let orig = SetWindowLongPtrW(
                hwnd,
                GWLP_WNDPROC,
                subclass_wndproc as *const () as isize,
            );

            let mut st = TaskbarState {
                app,
                hwnd: raw_hwnd.0 as isize,
                orig_wndproc: orig,
                taskbar_created_msg,
                icon_prev,
                icon_play,
                icon_pause,
                icon_next,
                buttons_added: false,
                is_playing: false,
                artwork_mode,
                artwork_bytes: None,
                artwork_url: None,
            };
            apply_buttons(&mut st, true);
            sync_dwm_iconic_attributes(&st);
            let _ = STATE.set(Mutex::new(st));
        }
    }

    pub fn update_playing(playing: bool) {
        if let Some(lock) = STATE.get() {
            if let Ok(mut st) = lock.lock() {
                if st.is_playing != playing {
                    st.is_playing = playing;
                    apply_buttons(&mut st, false);
                }
            }
        }
    }

    pub fn set_artwork_mode(enabled: bool) -> Option<String> {
        let mut to_fetch = None;
        if let Some(lock) = STATE.get() {
            if let Ok(mut st) = lock.lock() {
                if st.artwork_mode != enabled {
                    st.artwork_mode = enabled;
                    sync_dwm_iconic_attributes(&st);
                    if enabled && st.artwork_bytes.is_none() {
                        to_fetch = st.artwork_url.clone();
                    }
                }
            }
        }
        to_fetch
    }

    pub fn should_fetch_artwork(url: &str) -> bool {
        let Some(lock) = STATE.get() else {
            return false;
        };
        let Ok(mut st) = lock.lock() else {
            return false;
        };
        if !st.artwork_mode {
            st.artwork_url = Some(url.to_owned());
            return false;
        }
        st.artwork_url.as_deref() != Some(url) || st.artwork_bytes.is_none()
    }

    pub fn set_artwork_bytes(url: Option<String>, bytes: Option<Vec<u8>>) {
        if let Some(lock) = STATE.get() {
            if let Ok(mut st) = lock.lock() {
                st.artwork_url = url;
                st.artwork_bytes = bytes;
                sync_dwm_iconic_attributes(&st);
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
