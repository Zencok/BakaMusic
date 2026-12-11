# DSD design

Container readers identify DSF, plain DFF and DST-compressed DFF by magic and
validated headers. DSD channel data feeds per-channel decimators; the public
interface produces interleaved PCM with the same channel order.

Seek reopens and decodes from the beginning to restore DST and FIR history,
then discards PCM up to the requested position. Cost grows with the target time.
EOF drains filter history and caps
output to the declared sample count. Invalid rates, layouts, truncated payloads
and DST failures are reported to the caller.

Embedded ID3 data belongs to metadata scanning; it is not interpreted as audio.
Inputs are untrusted and container errors must remain recoverable.
