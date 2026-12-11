# Decoder contract

Framing uses the native six-block access-unit parser. The final independent
frame is retained until a following independent header or EOF proves no dependent
frame follows. Short syncframes are grouped to 1536 samples with their dependent
programme sets. Input staging is bounded by the upstream maximum AU plus eight
lookahead bytes, and the output queue is bounded to sixteen frames.

Complete-AU inspection selects the ordinary decoder only after confirmed absence
of JOC metadata. The JOC session uses strict-or-observed metadata validation and
the fixed 7.1.4 speaker layout. PCM is validated before publication. Layout or
mode changes fail closed; errors discard queued output and require reset.

The ordinary decoder preserves semantic full-band locations and appends the
separately retained LFE plane. Calibration uses upstream dialnorm and line DRC.
The base transform has 256 samples of inherent causal delay; ordinary output is
compared directly against FFmpeg without synthetic trimming or padding. The JOC
session reports total causal latency separately from the added 32-sample
linked-gain output delay and matching EOF tail. Trim only
`presentation_trim_samples` when preserving coded duration; trimming the total
609-sample causal delay would discard programme samples. Seeking
requires caller-owned replay/preroll and container timeline handling.

`validate_dec3` accepts either a bounded payload or one complete box. The native
parser validates reserved fields and extensions; the adapter admits one 48 kHz
programme with bounded topology. In-band AU admission remains authoritative for
whether JOC reconstruction is present and supported. `with_config` additionally
pins every AU's rate, JOC presence/complexity, independent bsid/acmod/LFE and
dependent count/channel locations to the container descriptors. Reset preserves
this pin. Raw elementary streams can use `new` without container descriptors.

Tests use a generated 997 Hz stereo E-AC-3 tone and an independent FFmpeg float
reference, arbitrary fragment boundaries, fail-closed reset, malformed `dec3`,
and the upstream synthetic JOC fixture. These are host codec tests and do not
establish device playback, authored-object fidelity or all real-stream support.
