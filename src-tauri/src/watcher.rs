//! Real-time local music folder watcher powered by `notify` + `baka-local-music`.

use baka_local_music::probe_audio_file;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde_json::Value;
use std::{
    collections::HashSet,
    path::PathBuf,
    sync::Mutex,
};
use tauri::{AppHandle, Emitter};

pub const EVENT_LOCAL_WATCHER_ADD: &str = "baka://local-watcher/add";
pub const EVENT_LOCAL_WATCHER_REMOVE: &str = "baka://local-watcher/remove";

struct WatcherInner {
    watcher: RecommendedWatcher,
    dirs: HashSet<PathBuf>,
}

#[derive(Default)]
pub struct LocalMusicWatcher {
    inner: Mutex<Option<WatcherInner>>,
}

impl LocalMusicWatcher {
    fn handle_event(app: &AppHandle, event: Event) {
        match event.kind {
            EventKind::Create(_) | EventKind::Modify(_) => {
                let mut added: Vec<Value> = Vec::new();
                for path in event.paths {
                    if let Some(meta) = probe_audio_file(&path) {
                        if let Ok(val) = serde_json::to_value(meta) {
                            added.push(val);
                        }
                    }
                }
                if !added.is_empty() {
                    let _ = app.emit(EVENT_LOCAL_WATCHER_ADD, added);
                }
            }
            EventKind::Remove(_) => {
                let removed: Vec<String> = event
                    .paths
                    .into_iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect();
                if !removed.is_empty() {
                    let _ = app.emit(EVENT_LOCAL_WATCHER_REMOVE, removed);
                }
            }
            _ => {}
        }
    }

    pub fn setup(&self, app: AppHandle, dirs: Vec<String>) -> Result<(), String> {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let app_clone = app.clone();
        let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
            if let Ok(event) = res {
                Self::handle_event(&app_clone, event);
            }
        })
        .map_err(|e| format!("failed to initialize file watcher: {e}"))?;

        let mut active_dirs = HashSet::new();
        for dir in dirs {
            let p = PathBuf::from(dir.trim());
            if p.is_dir() && watcher.watch(&p, RecursiveMode::Recursive).is_ok() {
                active_dirs.insert(p);
            }
        }
        *guard = Some(WatcherInner {
            watcher,
            dirs: active_dirs,
        });
        Ok(())
    }

    pub fn change_paths(
        &self,
        app: AppHandle,
        add_paths: Vec<String>,
        remove_paths: Vec<String>,
    ) -> Result<(), String> {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if guard.is_none() {
            drop(guard);
            return self.setup(app, add_paths);
        }
        if let Some(inner) = guard.as_mut() {
            for dir in remove_paths {
                let p = PathBuf::from(dir.trim());
                if inner.dirs.remove(&p) {
                    let _ = inner.watcher.unwatch(&p);
                }
            }
            for dir in add_paths {
                let p = PathBuf::from(dir.trim());
                if p.is_dir()
                    && !inner.dirs.contains(&p)
                    && inner.watcher.watch(&p, RecursiveMode::Recursive).is_ok()
                {
                    inner.dirs.insert(p);
                }
            }
        }
        Ok(())
    }

    pub fn close(&self) {
        *self.inner.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }
}
