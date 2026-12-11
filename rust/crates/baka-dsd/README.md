# DSD decoding

Provides `DsdPcmDecoder`, `probe_dsd_file` and `probe_dsd_reader` for Sony DSF and
Philips DSDIFF files, including uncompressed DSD and losslessly compressed DST.
The decoder combines `dsd-file`, `dsd-dst` and `dsd2pcm` without C codec libraries.

The streaming API returns interleaved floating-point PCM with 32-fold decimation;
the DSD64 output is 88.2 kHz.
Metadata includes native rate, channels, duration and available embedded ID3 data.
Seek restores the decoder/FIR history and trims to the requested PCM position.

Run `cargo test -p baka-dsd`. See [design](DESIGN.md) for conversion behavior.
