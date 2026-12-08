//! Native Windows taskbar thumbnail playback controls (`ITaskbarList3`).
//!
//! Adds Previous / Play-Pause / Next buttons to the taskbar hover preview on
//! Windows and dispatches `baka://bus/command` events to the renderer. No-op on
//! macOS/Linux (which use Dock / MPRIS via `souvlaki`).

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
            Foundation::{HWND, LPARAM, LRESULT, WPARAM},
            Graphics::Gdi::{
                BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection,
                DIB_RGB_COLORS, DeleteObject, HBITMAP,
            },
            System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoInitializeEx, COINIT_APARTMENTTHREADED},
            UI::{
                Shell::{
                    ITaskbarList3, THBF_ENABLED, THB_FLAGS, THB_ICON, THB_TOOLTIP, THUMBBUTTON,
                    TaskbarList,
                },
                WindowsAndMessaging::{
                    CallWindowProcW, CreateIconIndirect, GWLP_WNDPROC, HICON, ICONINFO,
                    RegisterWindowMessageW, SetWindowLongPtrW, WM_COMMAND, WNDPROC,
                },
            },
        },
        core::PCWSTR,
    };

    const BUS_COMMAND_EVENT: &str = "baka://bus/command";
    const BTN_PREV: u32 = 1001;
    const BTN_PLAY_PAUSE: u32 = 1002;
    const BTN_NEXT: u32 = 1003;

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
                // Premultiplied white BGRA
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
                biHeight: -SIZE, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits: *mut c_void = std::ptr::null_mut();
        let Ok(color_bmp) = (unsafe {
            CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
        }) else {
            return HICON::default();
        };
        if !bits.is_null() {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    pixels.as_ptr(),
                    bits as *mut u32,
                    pixels.len(),
                );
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

    pub fn attach(app: AppHandle, window: &WebviewWindow) {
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
            };
            apply_buttons(&mut st, true);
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
}

pub fn attach_taskbar_controls(app: AppHandle, window: &WebviewWindow) {
    #[cfg(target_os = "windows")]
    imp::attach(app, window);
    #[cfg(not(target_os = "windows"))]
    let _ = (app, window);
}

pub fn update_playback_state(playing: bool) {
    #[cfg(target_os = "windows")]
    imp::update_playing(playing);
    #[cfg(not(target_os = "windows"))]
    let _ = playing;
}
