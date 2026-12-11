# AV3A decoder assets

`model.bin` contains the decoder model and `lsf.bin` contains the LSF codebooks.
The audio engine embeds both files with `include_bytes!`, so installed applications
and development builds use the same defaults without a separate resource download.

Custom asset paths can override these defaults through the decoder configuration
or `BAKA_AV3A_MODEL_PATH` and `BAKA_AV3A_LSF_PATH`. Invalid overrides return an
error. The decoder crate license applies to decoder code and does not establish
the license of these data files.
