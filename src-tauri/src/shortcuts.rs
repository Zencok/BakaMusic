//! Global shortcut manager powered by tauri-plugin-global-shortcut.

use serde_json::json;
use std::{collections::HashMap, sync::Mutex};
use tauri::{AppHandle, Emitter};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

const BUS_COMMAND_EVENT: &str = "baka://bus/command";

#[derive(Default)]
pub struct ShortcutManager {
    registered: Mutex<HashMap<String, String>>,
}

fn command_for_shortcut_key(key: &str) -> Option<&'static str> {
    match key {
        "play/pause" => Some("TogglePlayerState"),
        "skip-next" => Some("SkipToNext"),
        "skip-previous" => Some("SkipToPrevious"),
        "volume-up" => Some("VolumeUp"),
        "volume-down" => Some("VolumeDown"),
        "toggle-desktop-lyric" => Some("ToggleDesktopLyric"),
        "like/dislike" => Some("ToggleFavorite"),
        "toggle-main-window-visible" => Some("ToggleMainWindowVisible"),
        _ => None,
    }
}

fn normalize_key_token(token: &str) -> String {
    match token.trim().to_ascii_lowercase().as_str() {
        "ctrl" | "control" => "Control".into(),
        "cmd" | "command" | "meta" | "super" => "Super".into(),
        "commandorcontrol" | "cmdorctrl" => "CommandOrControl".into(),
        "alt" | "option" => "Alt".into(),
        "shift" => "Shift".into(),
        "up" | "arrowup" => "ArrowUp".into(),
        "down" | "arrowdown" => "ArrowDown".into(),
        "left" | "arrowleft" => "ArrowLeft".into(),
        "right" | "arrowright" => "ArrowRight".into(),
        "space" | " " => "Space".into(),
        "enter" | "return" => "Enter".into(),
        "esc" | "escape" => "Escape".into(),
        "tab" => "Tab".into(),
        "backspace" => "Backspace".into(),
        "delete" | "del" => "Delete".into(),
        "plus" | "+" => "Plus".into(),
        other if other.len() == 1 => other.to_ascii_uppercase(),
        other => other.to_owned(),
    }
}

pub fn build_accelerator(keys: &[String]) -> Option<String> {
    let parts: Vec<String> = keys
        .iter()
        .map(|k| normalize_key_token(k))
        .filter(|k| !k.is_empty())
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("+"))
    }
}

impl ShortcutManager {
    pub fn register(
        &self,
        app: &AppHandle,
        key: &str,
        shortcut_keys: &[String],
    ) -> Result<(), String> {
        let Some(command) = command_for_shortcut_key(key) else {
            return Err(format!("Unknown shortcut action '{key}'"));
        };
        let Some(accel) = build_accelerator(shortcut_keys) else {
            return Err("Empty shortcut".into());
        };

        // Unregister any previous accelerator for this action key first.
        self.unregister(app, key);

        let app_clone = app.clone();
        let command_name = command.to_owned();
        app.global_shortcut()
            .on_shortcut(accel.as_str(), move |_app, _shortcut, event| {
                if event.state == ShortcutState::Pressed {
                    let _ = app_clone.emit(
                        BUS_COMMAND_EVENT,
                        json!({ "command": command_name }),
                    );
                }
            })
            .map_err(|e| format!("failed to register global shortcut '{accel}': {e}"))?;

        self.registered
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(key.to_owned(), accel);
        Ok(())
    }

    pub fn unregister(&self, app: &AppHandle, key: &str) {
        let prev = self
            .registered
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(key);
        if let Some(accel) = prev {
            let _ = app.global_shortcut().unregister(accel.as_str());
        }
    }

    pub fn unregister_all(&self, app: &AppHandle) {
        let keys: Vec<String> = self
            .registered
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .drain()
            .map(|(_, v)| v)
            .collect();
        for accel in keys {
            let _ = app.global_shortcut().unregister(accel.as_str());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_normalized_accelerators() {
        assert_eq!(
            build_accelerator(&["Ctrl".into(), "Alt".into(), "right".into()]).as_deref(),
            Some("Control+Alt+ArrowRight")
        );
        assert_eq!(
            build_accelerator(&["Shift".into(), "p".into()]).as_deref(),
            Some("Shift+P")
        );
        assert_eq!(build_accelerator(&[]), None);
    }
}
