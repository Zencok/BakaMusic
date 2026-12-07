//! Platform desktop integration hooks.
//!
//! Windows is the M0-M4 primary target; macOS and Linux implementations plug into
//! the same module boundaries in M6.

use tauri::WebviewWindow;

pub fn set_lyrics_click_through(window: &WebviewWindow, ignore: bool) -> Result<(), String> {
    window
        .set_ignore_cursor_events(ignore)
        .map_err(|e| format!("failed to update cursor click-through: {e}"))
}
