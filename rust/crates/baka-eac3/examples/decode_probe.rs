use baka_eac3::{NativeEac3Decoder, PcmFrame};
use std::io::Read;

fn accumulate(
    frame: PcmFrame,
    samples: &mut usize,
    peak: &mut f32,
) -> Result<(), Box<dyn std::error::Error>> {
    if !frame
        .interleaved_f32
        .iter()
        .all(|sample| sample.is_finite())
    {
        return Err("non-finite PCM".into());
    }
    *samples += frame.sample_count;
    *peak = frame
        .interleaved_f32
        .iter()
        .map(|s| s.abs())
        .fold(*peak, f32::max);
    Ok(())
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args_os()
        .nth(1)
        .ok_or("usage: decode_probe <raw.ec3>")?;
    let mut file = std::fs::File::open(path)?;
    let mut decoder = NativeEac3Decoder::new()?;
    let mut bytes = [0; 4096];
    let mut samples = 0;
    let mut peak = 0_f32;
    loop {
        let count = file.read(&mut bytes)?;
        if count == 0 {
            break;
        }
        decoder.push_bytes(&bytes[..count])?;
        while let Some(frame) = decoder.receive_frame() {
            accumulate(frame, &mut samples, &mut peak)?;
        }
    }
    decoder.finish()?;
    while let Some(frame) = decoder.receive_frame() {
        accumulate(frame, &mut samples, &mut peak)?;
    }
    let info = decoder.output_info().ok_or("no decoded PCM")?;
    if peak <= 0.0 {
        return Err("silent PCM".into());
    }
    println!(
        "{{\"rate\":{},\"channels\":{:?},\"isJoc\":{},\"sampleCount\":{},\"peak\":{},\"finite\":true,\"causalLatency\":{},\"presentationTrim\":{}}}",
        info.sample_rate,
        info.channel_labels,
        info.is_joc,
        samples,
        peak,
        info.latency_samples,
        info.presentation_trim_samples
    );
    Ok(())
}
