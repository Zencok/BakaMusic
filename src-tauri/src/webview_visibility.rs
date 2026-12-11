use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};
use tauri::{
    Webview, Wry,
    plugin::{Builder, TauriPlugin},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    UI::{
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::{
            GA_ROOT, GetAncestor, IsIconic, IsWindowVisible, WM_NCDESTROY, WM_SIZE,
            WM_WINDOWPOSCHANGED,
        },
    },
};

type Observer = Rc<dyn Fn(bool)>;

thread_local! {
    static OBSERVERS: RefCell<HashMap<*mut std::ffi::c_void, Observer>> = RefCell::new(HashMap::new());
}

fn sync(hwnd: HWND) {
    let observer = OBSERVERS.with_borrow(|observers| observers.get(&hwnd.0).cloned());
    if let Some(observer) = observer {
        observer(unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() });
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    subclass: usize,
    _: usize,
) -> LRESULT {
    match message {
        WM_SIZE | WM_WINDOWPOSCHANGED => sync(hwnd),
        WM_NCDESTROY => {
            unsafe {
                let _ = RemoveWindowSubclass(hwnd, Some(window_proc), subclass);
            }
            let observer = OBSERVERS.with_borrow_mut(|observers| observers.remove(&hwnd.0));
            drop(observer);
        }
        _ => {}
    }
    unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
}

fn observe(
    hwnd: HWND,
    apply: impl Fn(bool) -> windows::core::Result<()> + 'static,
) -> windows::core::Result<()> {
    unsafe {
        SetWindowSubclass(hwnd, Some(window_proc), 1, 0).ok()?;
    }
    let last = Cell::new(None);
    let observer: Observer = Rc::new(move |visible| {
        if last.replace(Some(visible)) != Some(visible)
            && let Err(error) = apply(visible)
        {
            last.set(None);
            eprintln!("Failed to update WebView visibility: {error}");
        }
    });
    OBSERVERS.with_borrow_mut(|observers| observers.insert(hwnd.0, observer));
    sync(hwnd);
    Ok(())
}

fn attach(view: tauri::webview::PlatformWebview) -> windows::core::Result<()> {
    let controller = view.controller();
    let mut parent = HWND::default();
    let host = unsafe {
        controller.ParentWindow(&mut parent)?;
        GetAncestor(parent, GA_ROOT)
    };
    observe(host, move |visible| unsafe {
        controller.SetIsVisible(visible)
    })
}

pub(super) fn plugin() -> TauriPlugin<Wry> {
    Builder::new("webview-visibility")
        .on_webview_ready(|webview: Webview<Wry>| {
            if let Err(error) = webview.with_webview(|view| {
                if let Err(error) = attach(view) {
                    eprintln!("Failed to observe window visibility: {error}");
                }
            }) {
                eprintln!("Failed to access WebView for visibility tracking: {error}");
            }
        })
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::{
        Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, SW_HIDE, SW_RESTORE, SW_SHOWMINNOACTIVE,
            SW_SHOWNOACTIVATE, ShowWindow, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_OVERLAPPEDWINDOW,
        },
        core::w,
    };

    #[test]
    fn follows_real_window_visibility_without_duplicates() {
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("STATIC"),
                None,
                WS_OVERLAPPEDWINDOW,
                -32000,
                -32000,
                100,
                60,
                None,
                None,
                None,
                None,
            )
            .unwrap()
        };
        let events = Rc::new(RefCell::new(Vec::new()));
        let observed = events.clone();
        observe(hwnd, move |visible| {
            observed.borrow_mut().push(visible);
            Ok(())
        })
        .unwrap();
        unsafe {
            for command in [
                SW_SHOWNOACTIVATE,
                SW_SHOWMINNOACTIVE,
                SW_RESTORE,
                SW_HIDE,
                SW_HIDE,
                SW_SHOWNOACTIVATE,
                SW_HIDE,
            ] {
                let _ = ShowWindow(hwnd, command);
            }
            DestroyWindow(hwnd).unwrap();
        }
        assert_eq!(
            &*events.borrow(),
            &[false, true, false, true, false, true, false]
        );
        assert_eq!(Rc::strong_count(&events), 1);
    }
}
