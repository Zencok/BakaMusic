# Generated Vorbis fixture

`vorbis16.ogg` is original synthetic 16-channel audio, 8000 Hz, seven seconds,
FFmpeg/libvorbis quality 3, with no provider metadata. Channel `i` contains
`0.04*sin(2*PI*(211+70*i)*t)` plus a shared
`0.94*sin(2*PI*211*t)` during 3.00-3.04 seconds and
`0.94*cos(2*PI*211*t)` from 6.99 seconds through EOS. The shared bursts overload
the 16-to-12 fold and exercise linked gain, seek recovery and final lookahead.
Its encoded indices are deliberately consumed under the application's count
policy; the encoder's layout label is not independent speaker evidence.

`vorbis16-sparse.ogg` uses the same sine waves without the shared bursts.
Encode with `-q:a 1 -page_duration 8000000` to exercise page seeks that
cannot provide an early enough anchor for the limiter.

Regenerate the peak fixture in PowerShell:

```powershell
$expressions = 0..15 | ForEach-Object { "0.04*sin(2*PI*$(211 + 70 * $_)*t)+0.94*sin(2*PI*211*t)*between(t,3.0,3.04)+0.94*cos(2*PI*211*t)*gte(t,6.99)" }
$filter = "aevalsrc='" + ($expressions -join '|') + "':s=8000:d=7:c=16c"
ffmpeg -v warning -f lavfi -i $filter -c:a libvorbis -q:a 3 -map_metadata -1 -y vorbis16.ogg
```
