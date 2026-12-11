//! WASAPI endpoint notifications. The COM callback only sets flags; it never opens a device.
use std::{
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
        mpsc,
    },
    thread,
};
use windows::{
    Win32::{Foundation::PROPERTYKEY, Media::Audio::*, System::Com::*},
    core::{PCWSTR, implement},
};

pub(crate) const ADDED: u8 = 1;
pub(crate) const REMOVED: u8 = 2;
pub(crate) const DEFAULT_CHANGED: u8 = 4;

pub(crate) type WakeCallback = Arc<dyn Fn() + Send + Sync>;

#[implement(IMMNotificationClient)]
struct Notifications {
    flags: Arc<AtomicU8>,
    wake: WakeCallback,
}
impl IMMNotificationClient_Impl for Notifications_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, state: DEVICE_STATE) -> windows::core::Result<()> {
        self.flags.fetch_or(
            if state == DEVICE_STATE_ACTIVE {
                ADDED
            } else {
                REMOVED
            },
            Ordering::Release,
        );
        (self.wake)();
        Ok(())
    }
    fn OnDeviceAdded(&self, _: &PCWSTR) -> windows::core::Result<()> {
        self.flags.fetch_or(ADDED, Ordering::Release);
        (self.wake)();
        Ok(())
    }
    fn OnDeviceRemoved(&self, _: &PCWSTR) -> windows::core::Result<()> {
        self.flags.fetch_or(REMOVED, Ordering::Release);
        (self.wake)();
        Ok(())
    }
    fn OnDefaultDeviceChanged(
        &self,
        flow: EDataFlow,
        role: ERole,
        _: &PCWSTR,
    ) -> windows::core::Result<()> {
        if flow == eRender && role == eMultimedia {
            self.flags.fetch_or(DEFAULT_CHANGED, Ordering::Release);
            (self.wake)();
        }
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> windows::core::Result<()> {
        Ok(())
    }
}

pub(crate) struct DeviceNotifications {
    flags: Arc<AtomicU8>,
    stop: mpsc::Sender<()>,
    thread: Option<thread::JoinHandle<()>>,
}
impl DeviceNotifications {
    pub fn start(wake: WakeCallback) -> std::result::Result<Self, String> {
        let flags = Arc::new(AtomicU8::new(0));
        let callback_flags = flags.clone();
        let (stop, stopped) = mpsc::channel();
        let (ready, initialized) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("baka-audio-notifications".into())
            .spawn(move || {
                // SAFETY: the apartment, enumerator and subscription have the same owner
                // thread and are released in reverse order. Callbacks own only an atomic.
                if let Err(error) = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok() } {
                    let _ = ready.send(Err(error.to_string()));
                    return;
                }
                let registration = (|| -> windows::core::Result<()> {
                    let enumerator: IMMDeviceEnumerator =
                        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
                    let callback: IMMNotificationClient = Notifications {
                        flags: callback_flags,
                        wake,
                    }
                    .into();
                    unsafe {
                        enumerator.RegisterEndpointNotificationCallback(&callback)?;
                    }
                    let _ = ready.send(Ok(()));
                    let _ = stopped.recv();
                    unsafe {
                        enumerator.UnregisterEndpointNotificationCallback(&callback)?;
                    }
                    Ok(())
                })();
                if let Err(error) = registration {
                    let _ = ready.try_send(Err(error.to_string()));
                }
                unsafe {
                    CoUninitialize();
                }
            })
            .map_err(|e| e.to_string())?;
        match initialized.recv() {
            Ok(Ok(())) => Ok(Self {
                flags,
                stop,
                thread: Some(thread),
            }),
            result => {
                let _ = stop.send(());
                let _ = thread.join();
                Err(match result {
                    Ok(Err(error)) => error,
                    _ => "Audio endpoint notification thread closed".into(),
                })
            }
        }
    }
    pub fn take(&self) -> u8 {
        self.flags.swap(0, Ordering::AcqRel)
    }
}
impl Drop for DeviceNotifications {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
