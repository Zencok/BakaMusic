# Native V2 plugin runtime

This independent Cargo workspace builds the Rust QuickJS plugin service used by
Electron. It never loads Node plugin code and has no sibling-checkout dependency.
Run `npm run build:plugin-runtime` from the application root. Rust 1.100.0 and a
native C/C++ toolchain are required. `npm run test:plugin-runtime` runs the actual
stdio service against trusted fixtures and a local HTTP server.

The JSON-RPC 2 protocol accepts health, prepareImport, inspect, load, invoke,
unload, clear and cancel. Every request has a string ID and object params. Frames are UTF-8 JSON
lines, bounded at 256 MiB; stdout contains only protocol responses. There are at
most 128 pending requests and four executing calls. Settings are immutable per
loaded host. Native shutdown retires active calls and background I/O.

The frozen V2 SDK includes authenticated sessions with lazy handshake, explicit
close and independently abortable requests. The parent application supplies its
installed version; the native runtime determines the desktop platform. Plugin
settings cannot override either value. Installing a package or opening a session
handle performs no session network request.

Apple HLS version 1 descriptors are handled natively after media resolution.
License and refresh callbacks retain the original provider generation. Supported
finite, byte-range AAC, ALAC and E-AC-3 tracks become seekable clear MP4 streams
without changing their encoded audio. Unload, replacement and account changes
revoke these streams. Session caches and workers are bounded; individual codec
decoding and device output remain the media player's responsibility.

`prepareImport` accepts `{source,kind?,id?,name?,locator?,variables?,enabled?,installedLx?,proxyUrl?}`.
`kind` is `auto`, `v2` or `lx`; explicit LX selection permits obfuscated scripts
without detection hints. Marked V2 documents always return `{source}` for strict
inspection, including malformed documents. They never fall back to LX execution.
An LX import returns `{source,id,originalId,manifest}`. The generated source embeds
the exact original LX string and adapts its event/callback API to V2 in QuickJS;
no Node VM, npm modules or old Baka/MusicFree host runs. Call `inspect` before
publishing either result.

The converted package installs its LX API, global aliases, immutable settings and
timer/buffer wrappers on its own actual QuickJS global object. Original scripts
run in a parameterless function so their own `const` bindings can use LX API
names. The module/exports facade and rejecting `require` stub also live on that
global object for packed-script lookups; the stub cannot load Node or npm modules.
Original scripts
can discover LX through indirect `eval`, `Function('return this')()`, free-variable
Function lookups and constructor chains. Each package owns a separate context;
ordinary V2 packages retain the lean environment. Native timers are captured
before wrappers are published so dynamic timeout calls remain cancellable.

The original install identity determines the stable generated ID. `installedLx`
rows contain `{id,name,enabled,variables}` so named updates retain saved identity,
settings and disabled state. An explicit `id` wins. Disabled originals compile
without running initialization; their `conversion.initializationVerified` is
false. Enabled originals initialize in a disposable observed host using supplied
variables and proxy settings. Import preparation has a 75 second outer deadline,
with a 65 second script initialization window. Converted LX invocations allow
startup and media requests to complete within a bounded 130 second call; ordinary
V2 calls retain their 30 second deadline. Cancellation, clear and process shutdown
retire temporary hosts and their HTTP/timers before any result can publish.

The adapter declares `lx.env = "desktop"` and follows the mobile LX event,
callback HTTP, Buffer helper and hashing/AES/RSA semantics. Cancelling a request
aborts its native transport and delivers one error callback. Nested media URL
results retain encryption keys and format metadata. Supported source and quality
declarations follow the mobile API. The converted V2 resolver exposes `musicUrl`;
mobile-only lyric/picture actions and interactive update/configuration windows
are not exposed. Validated update notices are sent to plugin logs.

Default requests use LX Desktop's Needle identity:
`Needle/3.2.0 (Node.js <version>; <platform> <arch>)`, populated from the embedding
Electron process. Script-supplied User-Agent headers override it regardless of
header casing. A standalone host without Node runtime information uses
`Needle/3.2.0`.

Global Buffer, zlib, packed-script evaluation and working multipart requests are
compatibility extensions. Ordinary V2 packages do not receive these globals.
Persistent background intervals follow the V2 call lifecycle. Known generated
LX wrappers refresh their adapter in memory without changing their saved source,
manifest, identity or variables. Arbitrary V2 scripts are never rewritten.
`scripts/lx-import-native.test.cjs` verifies these boundaries with unchanged and
packed eval/Function fixtures. Inspection/initialization is distinct from live
provider playback verification.

The public SDK exposes frozen `sdk.limits` values for this desktop host: source
32 MiB, HTTP response and byte operations 64 MiB each, plugin storage 256 MiB,
and JavaScript heap 1 GiB per plugin. These are capacities, not preallocated
memory. Storage counts UTF-8 keys and values together. The RPC frame bound is
a separate transport constraint.

Shared host and LX adaptations retain their upstream licenses and notices.
`UPSTREAM.json` records original paths, hashes and adaptation boundaries;
`licenses/` contains required attribution.

The build stages only the host platform executable plus license/provenance
material under `res/.service/plugin-v2/<platform>-<arch>/`. Target source and Cargo
artifacts are excluded from application packaging. `CARGO`, `CARGO_TARGET_DIR`,
`BAKA_PLUGIN_RUNTIME_TARGET`, `BAKA_PLUGIN_RUNTIME_PROFILE`, and the build script's
`--target`, `--platform`, `--arch`, `--profile` options support explicit toolchains
and build targets. Cross builds require matching target C/C++ tools; packaged
runtime smoke runs on the target OS/architecture.
