//! Platform desktop integration hooks (Windows / macOS / Linux).

use tauri::WebviewWindow;

pub fn set_lyrics_click_through(window: &WebviewWindow, ignore: bool) -> Result<(), String> {
    window
        .set_ignore_cursor_events(ignore)
        .map_err(|e| format!("failed to update cursor click-through: {e}"))
}

/// Returns `true` when another application (game, fullscreen video, presentation)
/// holds exclusive/fullscreen focus so desktop lyrics should temporarily yield Z-order.
pub fn is_fullscreen_app_active() -> bool {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::UI::Shell::{
            QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
            SHQueryUserNotificationState,
        };
        if let Ok(state) = unsafe { SHQueryUserNotificationState() } {
            return state == QUNS_BUSY
                || state == QUNS_RUNNING_D3D_FULL_SCREEN
                || state == QUNS_PRESENTATION_MODE;
        }
        false
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}
