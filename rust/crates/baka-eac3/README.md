# E-AC-3 speaker PCM adapter

This Rust module decodes complete 48 kHz E-AC-3 programmes into finite,
channel-labelled interleaved float PCM. Ordinary programmes retain their channel
locations. Supported JOC programmes use explicit 7.1.4 speaker reconstruction.
Unsupported object metadata is an error rather than a base-only fallback.

Create `NativeEac3Decoder`, feed bounded fragments with `push_bytes`, and consume
all `receive_frame` output after each push. Call `finish` at EOF, then receive
the remaining output. `reset` discards decoder history and restarts timestamps.
`output_info` provides the semantic channel order and causal delay. Timestamps
start at zero and do not subtract delay. Ordinary PCM follows the codec sample
timeline; callers must distinguish inherent codec delay from additional renderer
delay when applying container timestamps. Container edit lists remain the
caller's responsibility.

Use `validate_dec3_structure` for bounded container syntax checks before system
playback. It validates box framing, reserved fields and extension syntax without
limiting sample rates or programme profiles to this native adapter. Success does
not guarantee that a system decoder supports the stream. `validate_dec3` instead
checks the native decoder's supported profile and returns the configuration for
`NativeEac3Decoder::with_config`.

The module does not recover original authored objects or promise proprietary
renderer equivalence. Other sample rates, multiple programmes, unsupported coding
tools and layout changes require an explicit error or a fresh decoder.

OpenJOC 0.21.0 is used under Apache-2.0. See
`LICENSE-APACHE-2.0` and `NOTICE`.
