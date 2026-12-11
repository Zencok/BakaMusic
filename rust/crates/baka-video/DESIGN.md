# Native video design

Metadata scanning seeks across top-level MP4 boxes and caps the moov allocation.
Samples are read through the same bounded Range source used by audio. Composition
timestamps preserve B-frame ordering; seek recreates the hardware decoder at the
preceding sync sample and resets RPU state before publishing the target frame.

The audio backend owns playback time. Video waits when ahead, drops late frames
and caps extrapolation when audio snapshots stall. RPU uniforms are matched by
presentation timestamp. Pending decoded frames and uniforms have explicit limits;
only the most recent rendered frame is retained for the consumer.

The GPU tone-maps P010 to SDR RGBA8. A random loopback token grants frame access;
frames use binary HTTP bodies rather than JSON arrays. The main window alone
creates, controls and closes sessions. Close interrupts pending audio startup,
fences commands and prevents late frame publication. GPU readback and canvas
transport add copies; sustained playback performance requires device validation.

Neither a successful first-frame test nor container recognition establishes HDR
output, continuous A/V synchronization or support for every source. Fragmented
and live video variants without a progressive sample index are rejected.
