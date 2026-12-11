//! Native audio playback with bounded buffering and independent device/control and decoder threads.
mod backend;
pub mod decoders;
#[cfg(windows)]
mod device_notifications;
pub mod dsp;
pub mod mp4_track;
mod output;
pub mod source;
#[cfg(windows)]
mod wasapi_exclusive;

pub use backend::RustNativePlaybackBackend;
