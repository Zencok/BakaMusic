# Design

The adapter accepts source descriptors but never chooses a plugin from them.
The caller supplies the owning provider and its original request lease. License
and refresh calls preserve that ownership; audio requests receive no provider
credentials.

Playlist, container, sample and response sizes are bounded before allocation or
decryption. A finite playlist is indexed into a seekable MP4 while audio remains
encoded. The loopback endpoint serves byte ranges under an opaque random token.
It is not a general-purpose forwarding endpoint.

Expiry, LRU eviction, release, replacement, account changes and shutdown retire
sessions and their pending reads. Transport and decryption concurrency remain
bounded when consumers disconnect. The implementation and supported layout
constraints are described in [Apple streaming design](src/apple/DESIGN.md).

Tests use synthetic media and credentials. They establish byte preservation,
decryption and lifecycle behavior rather than provider access or device output.
