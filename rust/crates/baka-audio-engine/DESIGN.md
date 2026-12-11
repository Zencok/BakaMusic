# Audio engine design

A control thread owns the output stream and processes commands. Decoder workers
perform blocking source reads independently, so stalled HTTP I/O cannot prevent
stop, pause or a newer load. Four live decoder workers bound abandoned reads;
HTTP operations have finite timeouts. Sessions and seek revisions reject stale
PCM and completion events before publication.

Decoded PCM enters a bounded queue after channel-aware downmixing, WSOLA and a
band-limited sinc resampler. Output timestamps schedule bounded clock segments;
progress follows device consumption rather than decoder read-ahead. Seeking and
device changes clear queued PCM, reset DSP history and resume from the audible
position. Settings and device commands remain valid before a source is loaded.

HTTP Range replies must match their requested offsets, total sizes and body
lengths. Servers ignoring Range are accepted only within a bounded fallback
size. MP4 metadata, sample counts and offsets are checked before allocation or
reads. Malformed media and missing codec assets fail explicitly. TLS uses an
explicit cryptographic provider and validated roots.

Windows COM objects remain on their owning threads. Endpoint notification
callbacks set atomic flags; the control thread performs reopening and publishes
one-shot device changes. Device enumeration also provides a polling fallback.
The realtime shared callback consumes PCM without waiting on a producer lock.

The backend is linked into the host. Rust memory safety does not isolate a
third-party codec panic or GPU/driver failure from the application process.
Hardware output and each target platform require separate runtime validation.
