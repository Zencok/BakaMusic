# Design and trust boundaries

The host supplies the owning registered plugin; descriptor data cannot select
another plugin. Key callbacks and media requests retain its generation and the
original workspace request guard. API credentials do not enter audio HTTP
requests. Template JSON is size, base64 and register validated before Temari.

Supported input is one audio track using AAC, ALAC, E-AC-3 or AC-4, a finite playlist
with byte-range segments and optional explicit MAP, SAMPLE-AES
streaming-keydelivery, key changes, tfhd/trun/trex sample metadata, senc/PIFF
subsamples and coherent tfdt timelines. Master, live and discontinuous playlists,
encryption pattern skipping, unbounded boxes, multiple tracks and incompatible
sample descriptions fail explicitly. Up to sixteen protected descriptions may
share one validated clear audio configuration. Fragment and default description
indexes must remain within that input table.

The output is a flat, seekable MP4 with clear sample descriptions and rebuilt
sample tables. AAC, ALAC, E-AC-3 and AC-4 packets retain their encoding; there is no PCM
conversion or decoder dependency. E-AC-3 configuration validation checks bounded
dec3 syntax; AC-4 retains its bounded opaque dac4 configuration. Playback profile
support belongs to the Rust audio decoder.
Container edit lists support one rate-1 entry. Fragmented zero-duration edits are
materialized while preserving the media offset; incompatible timelines fail.

Preparation reads initialization data and bounded fragment header windows rather
than every audio payload. Playlist, initialization, fragment, sample and sample
count limits bound allocations. Full fragment reads verify the indexed layout
before decryption. Signed media failures 401/403/410 refresh once through the
same plugin. Replacement header, codec, length and sample layout must match.
Media URLs and protection metadata may change while the published layout stays
fixed. Decrypted fragments use a 24 MiB cache; no disk or full-track PCM cache is
created.

Random loopback tokens scope HTTP GET/HEAD and single byte ranges to each
session. Sessions expire after thirty minutes of inactivity, with at most 64
registered sessions; registration at capacity retires the least recently used
session so track changes continue to work. Four workers and two queued chunks per response bound
streaming work. A separate four-job decryption budget is acquired before fragment
download and remains owned by the blocking closure until it exits, including
after its HTTP consumer disconnects. Detached jobs cannot free capacity while
retaining fragment buffers. Cancellation and session retirement are checked
before allocation, between samples and subsamples, and before returning output;
each indivisible decrypt call is bounded by the 1 MiB sample limit.
Dropped consumers cancel pending virtual reads. Provider or
workspace revocation and session retirement are checked during preparation and
streaming on a 25 ms polling interval, including stalled upstream reads. Checks
also surround network admission, callbacks, sample decryption and publication.
Configuration changes retire existing sessions.

Synthetic tests verify the pinned Temari reference output, encoded packet byte
preservation, HTTP ranges, refresh and revocation. They do not establish actual
provider compatibility or device audio output. Providers may expose unsupported
playlist or MP4 variants; initial template failures are returned directly.

Source behavior reference: kunyin a76f2f353be1508bc92ac68654a27885709c0dbe,
FairplayMp4.kt, AppleHlsPlaylist.kt, AppleInitSegment.kt, AppleMoovBuilder.kt and
AppleTrackIndexer.kt. Copyright (c) 2026 ikunshare, MIT: KUNYIN_LICENSE.
Temari is vendored separately with its own license and pinned provenance.
