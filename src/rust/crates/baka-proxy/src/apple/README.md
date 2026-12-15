# Apple audio streaming

SAMPLE-AES playback for `apple-hls` version 1 descriptors. Business API calls
belong to the registered plugin through `KeyProvider`. The adapter returns a
seekable loopback MP4 containing the original encoded AAC, ALAC or E-AC-3
samples. The desktop media player handles decoding and audio output.

`playlist.rs` validates finite byte-range playlists; `prepare.rs` indexes bounded
fragment headers; `mp4.rs` and `mp4/` rebuild clear MP4 sample tables; `mod.rs`
validates AES-128-CBC keys and decrypts samples with a 24 MiB fragment cache;
`session.rs` serves HTTP Range requests with bounded workers and cancellation.

Run `cargo test -p baka-proxy --lib` for synthetic crypto, packet preservation,
Range, refresh and revocation checks. Synthetic tests do not establish playback
compatibility with an actual provider or device. See DESIGN.md for layout limits.
