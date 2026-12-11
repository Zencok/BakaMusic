# Native audio engine

Implements `PlaybackBackend` with Rust audio decoding, Rubato sinc resampling,
channel-mask downmixing, independent WSOLA speed/pitch controls and device output.
The host receives state changes immediately and progress snapshots every 250 ms.

Use `RustNativePlaybackBackend::new(DecoderRuntimeConfig, callback)` and send the
commands defined by `baka-playback`. Construction does not require an output
device; loading audio reports device errors explicitly. Local files, file URLs
and HTTP(S) sources with custom headers share the decoder interface.

Mainstream formats use Symphonia and a Rust Opus decoder. Separate adapters handle
DSF/DFF/DST, E-AC-3/JOC, AC-4/A-JOC and AV3A. DTS is explicitly unsupported.
AV3A model weights and LSF codebooks are embedded from `res/av3a/` at compile time.
A configured asset directory, or `BAKA_AV3A_MODEL_PATH` and `BAKA_AV3A_LSF_PATH`,
can override the bundled assets.

Windows offers shared and WASAPI exclusive output. macOS and Linux use the CPAL
platform backend. Missing devices, unsupported formats and exclusive-access
failures are returned to callers. Already submitted hardware buffers can produce
a short latency when pausing or seeking.

Run `cargo test -p baka-audio-engine` for headless tests. The ignored `hardware_`
tests require a working default output and must run with `--test-threads=1`.
Raw elementary streams may have unknown duration until EOF and seek by replaying
decode history. Advanced MP4 adapters require a bounded indexed audio track;
Apple HLS is flattened by the streaming adapter before decoding.
Raw AV3A input is currently buffered with a 128 MiB limit; indexed MP4 input reads
bounded samples from the source.

See [design](DESIGN.md) for buffering and trust boundaries.
