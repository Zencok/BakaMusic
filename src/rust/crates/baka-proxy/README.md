# Native media adapter

Consumes V2 Apple HLS version 1 descriptors through a provider-owned license
callback and exposes clear, seekable loopback MP4 streams. It preserves encoded
AAC, ALAC and E-AC-3 samples; decoding and device output belong to the player.

Finite playlists, fragment indexing, AES-128-CBC key validation, HTTP byte ranges,
refresh and revocation are implemented in `src/apple/`. Sessions and workers are
bounded. Least-recently-used sessions are retired at capacity.

Run `cargo test -p baka-proxy --lib` for synthetic decryption, packet preservation,
range and lifecycle tests. These tests do not establish provider or device
playback compatibility. See [design](src/apple/DESIGN.md) for supported layouts
and [attribution](src/apple/KUNYIN_LICENSE).
