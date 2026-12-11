# Native Dolby Vision video

Plays indexed single-layer Dolby Vision Profile 5/8 MP4 using the public
`baka-dovi` decoder, RPU pipeline and GPU renderer. Companion audio uses the
native Rust audio backend and supplies the presentation clock.

`Session::open` creates a bounded playback session; `command`, `snapshot`,
`frame` and `close` provide its lifecycle. `probe` inspects bounded MP4 metadata
without downloading media payloads. Ordinary MV playback uses the system WebView.

Current native output is SDR BT.709 RGBA8 up to 4096 by 2160 pixels, transferred
to a WebView canvas. HDR10 display output is not implemented. Hardware HEVC
availability depends on operating-system components and graphics drivers.
Linux hardware decoding uses the platform GStreamer/VA-API integration supplied
by the decoder. Unsupported profiles, missing audio and unavailable hardware
return explicit errors.

Run `cargo test -p baka-video`. Ignored hardware tests accept an authorized local
MP4 via `BAKA_DOVI_TEST_FILE`. `hardware_decode_tonemap_first_frame` requires HEVC
and a GPU; the full playback test additionally requires audio output. Optional
`BAKA_DOVI_TEST_RGBA_OUT` exports a raw frame and JSON dimensions for inspection.

See [design](DESIGN.md) for timing and transport constraints.
