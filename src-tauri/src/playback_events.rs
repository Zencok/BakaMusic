//! Bounded snapshot delivery: serialization and WebView IPC never run on the
//! playback controller. Slow consumers coalesce progress, retaining terminal
//! events and the first snapshot of the current load generation.

use baka_playback::{PlaybackSnapshot, PlaybackState};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};

struct Queued {
    sequence: u64,
    snapshot: PlaybackSnapshot,
}

#[derive(Default)]
struct Pending {
    generation: Option<u64>,
    sequence: u64,
    first: Option<Queued>,
    latest: Option<Queued>,
    ended: Option<Queued>,
    error: Option<Queued>,
    device_added: bool,
    device_removed: bool,
}

impl Pending {
    fn push(&mut self, mut snapshot: PlaybackSnapshot) {
        if self
            .generation
            .is_some_and(|generation| snapshot.generation < generation)
        {
            return;
        }
        let new_generation = self.generation != Some(snapshot.generation);
        if new_generation {
            *self = Self {
                generation: Some(snapshot.generation),
                ..Self::default()
            };
        }
        self.sequence += 1;
        let sequence = self.sequence;
        self.device_added |= snapshot.audio_device_added;
        self.device_removed |= snapshot.audio_device_removed;
        snapshot.audio_device_added = false;
        snapshot.audio_device_removed = false;
        if new_generation {
            self.first = Some(Queued {
                sequence,
                snapshot: snapshot.clone(),
            });
        }
        if snapshot.ended && self.ended.is_none() {
            self.ended = Some(Queued {
                sequence,
                snapshot: snapshot.clone(),
            });
        }
        if snapshot.state == PlaybackState::Error && self.error.is_none() {
            self.error = Some(Queued {
                sequence,
                snapshot: snapshot.clone(),
            });
        }
        self.latest = Some(Queued { sequence, snapshot });
    }

    fn take(&mut self) -> [Option<Queued>; 4] {
        let mut batch = [
            self.first.take(),
            self.latest.take(),
            self.ended.take(),
            self.error.take(),
        ];
        batch.sort_by_key(|item| item.as_ref().map_or(u64::MAX, |item| item.sequence));
        let mut previous = None;
        for item in &mut batch {
            if let Some(sequence) = item.as_ref().map(|item| item.sequence) {
                if previous == Some(sequence) {
                    *item = None;
                } else {
                    previous = Some(sequence);
                }
            }
        }
        // A single callback can occupy several semantic slots. Attach one-shot
        // device flags only after collapsing those aliases to one notification.
        if let Some(latest) = batch.iter_mut().rev().find_map(Option::as_mut) {
            latest.snapshot.audio_device_added = std::mem::take(&mut self.device_added);
            latest.snapshot.audio_device_removed = std::mem::take(&mut self.device_removed);
        }
        batch
    }
}

#[derive(Clone)]
pub(crate) struct SnapshotRelay {
    pending: Arc<Mutex<Pending>>,
    wake: mpsc::SyncSender<()>,
    stopped: Arc<AtomicBool>,
}

impl SnapshotRelay {
    pub(crate) fn start(sink: impl Fn(String) + Send + 'static) -> std::io::Result<Self> {
        let pending = Arc::new(Mutex::new(Pending::default()));
        let (wake, receiver) = mpsc::sync_channel(1);
        let worker_pending = pending.clone();
        let stopped = Arc::new(AtomicBool::new(false));
        let worker_stopped = stopped.clone();
        std::thread::Builder::new()
            .name("playback-events".into())
            .spawn(move || {
                let mut previous = None;
                while receiver.recv().is_ok() {
                    if worker_stopped.load(Ordering::Acquire) {
                        break;
                    }
                    let batch = worker_pending
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .take();
                    for item in batch.into_iter().flatten() {
                        if worker_stopped.load(Ordering::Acquire) {
                            return;
                        }
                        // A load may supersede a batch while IPC is stalled.
                        if worker_pending
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .generation
                            != Some(item.snapshot.generation)
                        {
                            continue;
                        }
                        if let Ok(payload) = serde_json::to_string(&item.snapshot) {
                            if previous.as_ref() != Some(&payload) {
                                previous = Some(payload.clone());
                                sink(payload);
                            }
                        }
                    }
                }
            })?;
        Ok(Self {
            pending,
            wake,
            stopped,
        })
    }

    pub(crate) fn publish(&self, snapshot: PlaybackSnapshot) {
        let mut pending = self.pending.lock().unwrap_or_else(|p| p.into_inner());
        if self.stopped.load(Ordering::Acquire) {
            return;
        }
        pending.push(snapshot);
        drop(pending);
        // Only one wake-up is needed: the pending slots already own the data.
        let _ = self.wake.try_send(());
    }

    pub(crate) fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        self.pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        let _ = self.wake.try_send(());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn snapshot(generation: u64, current_time: f64) -> PlaybackSnapshot {
        PlaybackSnapshot {
            generation,
            source_id: format!("track-{generation}"),
            current_time,
            ..PlaybackSnapshot::default()
        }
    }

    #[test]
    fn progress_is_bounded_and_terminal_events_keep_their_order() {
        let mut pending = Pending::default();
        pending.push(snapshot(1, 0.0));
        for time in 1..100_000 {
            pending.push(snapshot(1, f64::from(time)));
        }
        pending.push(PlaybackSnapshot {
            ended: true,
            ..snapshot(1, 100_000.0)
        });
        pending.push(PlaybackSnapshot {
            state: PlaybackState::Error,
            ended: true,
            error: Some("device failed".into()),
            ..snapshot(1, 100_000.0)
        });
        pending.push(PlaybackSnapshot {
            audio_device_removed: true,
            ..snapshot(1, 100_000.0)
        });
        pending.push(snapshot(1, 100_001.0));
        let batch: Vec<_> = pending.take().into_iter().flatten().collect();
        assert_eq!(batch.len(), 4);
        assert_eq!(batch[0].snapshot.current_time, 0.0);
        assert!(batch[1].snapshot.ended);
        assert_ne!(batch[1].snapshot.state, PlaybackState::Error);
        assert_eq!(batch[2].snapshot.state, PlaybackState::Error);
        assert_eq!(batch[3].snapshot.current_time, 100_001.0);
        assert!(batch[3].snapshot.audio_device_removed);
        assert!(pending.take().iter().all(Option::is_none));
    }

    #[test]
    fn newer_load_replaces_stale_pending_events_and_retains_its_first_frame() {
        let mut pending = Pending::default();
        pending.push(PlaybackSnapshot {
            ended: true,
            ..snapshot(1, 50.0)
        });
        pending.push(snapshot(2, 0.0));
        pending.push(snapshot(2, 1.0));
        pending.push(snapshot(1, 100.0));
        let batch: Vec<_> = pending.take().into_iter().flatten().collect();
        assert_eq!(batch.len(), 2);
        assert!(batch.iter().all(|item| item.snapshot.generation == 2));
        assert_eq!(batch[0].snapshot.current_time, 0.0);
        assert_eq!(batch[1].snapshot.current_time, 1.0);
    }

    #[test]
    fn one_callback_with_terminal_and_device_flags_yields_one_notification() {
        for terminal in [
            PlaybackSnapshot {
                state: PlaybackState::Error,
                error: Some("device removed".into()),
                audio_device_removed: true,
                ..snapshot(1, 0.0)
            },
            PlaybackSnapshot {
                ended: true,
                audio_device_added: true,
                ..snapshot(1, 0.0)
            },
        ] {
            let mut pending = Pending::default();
            pending.push(terminal.clone());
            let batch: Vec<_> = pending.take().into_iter().flatten().collect();
            assert_eq!(batch.len(), 1);
            assert_eq!(
                serde_json::to_value(&batch[0].snapshot).unwrap(),
                serde_json::to_value(&terminal).unwrap()
            );
        }
    }

    #[test]
    fn repeated_identical_callbacks_emit_only_once() {
        let (delivered, observed) = mpsc::channel();
        let relay = SnapshotRelay::start(move |payload| {
            let _ = delivered.send(payload);
        })
        .unwrap();
        relay.publish(snapshot(1, 0.0));
        observed.recv_timeout(Duration::from_secs(2)).unwrap();
        relay.publish(snapshot(1, 0.0));
        relay.publish(snapshot(1, 0.0));
        relay.publish(snapshot(1, 1.0));
        let next: PlaybackSnapshot =
            serde_json::from_str(&observed.recv_timeout(Duration::from_secs(2)).unwrap()).unwrap();
        assert_eq!(next.current_time, 1.0);
        assert!(observed.try_recv().is_err());
    }

    #[test]
    fn explicit_stop_releases_sink_even_while_relay_clones_are_alive() {
        struct DropProbe(mpsc::Sender<()>);
        impl Drop for DropProbe {
            fn drop(&mut self) {
                let _ = self.0.send(());
            }
        }
        let (released, observed) = mpsc::channel();
        let probe = DropProbe(released);
        let relay = SnapshotRelay::start(move |_| {
            let _ = &probe;
        })
        .unwrap();
        let live_clone = relay.clone();
        relay.stop();
        observed
            .recv_timeout(Duration::from_secs(2))
            .expect("stopping must release a sink holding the application manager");
        live_clone.publish(snapshot(1, 0.0));
        assert!(
            live_clone
                .pending
                .lock()
                .unwrap()
                .take()
                .iter()
                .all(Option::is_none)
        );
    }

    #[test]
    fn blocked_ipc_sink_does_not_block_snapshot_publication() {
        let (entered, ready) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        let (delivered, observed) = mpsc::channel();
        let first = std::sync::atomic::AtomicBool::new(true);
        let relay = SnapshotRelay::start(move |payload| {
            if first.swap(false, std::sync::atomic::Ordering::Relaxed) {
                entered.send(()).unwrap();
                blocked.recv().unwrap();
            }
            delivered.send(payload).unwrap();
        })
        .unwrap();
        relay.publish(snapshot(1, 0.0));
        ready.recv_timeout(Duration::from_secs(2)).unwrap();
        let started = Instant::now();
        for time in 1..=100_000 {
            relay.publish(snapshot(1, f64::from(time)));
        }
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_secs(2),
            "producer waited on the blocked sink: {elapsed:?}"
        );
        release.send(()).unwrap();
        let initial: PlaybackSnapshot =
            serde_json::from_str(&observed.recv_timeout(Duration::from_secs(2)).unwrap()).unwrap();
        let latest: PlaybackSnapshot =
            serde_json::from_str(&observed.recv_timeout(Duration::from_secs(2)).unwrap()).unwrap();
        assert_eq!(initial.current_time, 0.0);
        assert_eq!(latest.current_time, 100_000.0);
        eprintln!("100000 publications with blocked IPC sink: {elapsed:?}; pending slots <= 4");
    }
}
