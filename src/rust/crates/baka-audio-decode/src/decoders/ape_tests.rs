use super::*;
use std::{
    io::Cursor,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const MULTIFRAME: &[u8] = include_bytes!("fixtures/ape-multiframe_16s_c2000.ape");
fn source(bytes: &[u8]) -> AudioSource {
    AudioSource::Memory(Cursor::new(bytes.to_vec()))
}
fn decode_all(decoder: &mut ApeAudioDecoder) -> Vec<f32> {
    let mut all = Vec::new();
    let mut frame = Vec::new();
    while decoder.next_frame(&mut frame).unwrap() {
        all.extend_from_slice(&frame);
    }
    assert!(frame.is_empty());
    all
}
fn hash(samples: &[f32]) -> u64 {
    samples
        .iter()
        .flat_map(|s| s.to_le_bytes())
        .fold(0xcbf29ce484222325, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
        })
}

#[test]
fn ape_real_compressed_pcm_matches_independent_reference() {
    // Full-output float hashes from FFmpeg's independent APE decoder. The 32-bit
    // reference is the upstream encoder's source WAV (FFmpeg cannot decode it).
    let reference_wav = include_bytes!("fixtures/ape-sine_32s_reference.wav");
    assert_eq!(&reference_wav[..4], b"RIFF");
    assert_eq!(&reference_wav[36..40], b"data");
    let mut reference_pcm = Vec::new();
    pcm_to_f32(&reference_wav[44..], 32, &mut reference_pcm);
    assert_eq!(hash(&reference_pcm), 0x64487af7e3744105);
    for (data, samples, expected) in [
        (MULTIFRAME, 264600, 0x164493ab46ffdbd5),
        (
            include_bytes!("fixtures/ape-short_16s_c2000.ape").as_slice(),
            512,
            0x3a5fd3d2680f3017,
        ),
        (
            include_bytes!("fixtures/ape-sine_8s_c2000.ape").as_slice(),
            88200,
            0xcf6db3573c0f1a95,
        ),
        (
            include_bytes!("fixtures/ape-sine_24s_c2000.ape").as_slice(),
            88200,
            0x506345cf56adf305,
        ),
        (
            include_bytes!("fixtures/ape-sine_32s_c2000.ape").as_slice(),
            88200,
            0x64487af7e3744105,
        ),
    ] {
        let mut decoder = ApeAudioDecoder::open(source(data)).unwrap();
        assert_eq!(decoder.codec_name(), "ape");
        assert_eq!(decoder.position_secs(), 0.0);
        let all = decode_all(&mut decoder);
        assert_eq!(all.len(), samples);
        assert_eq!(hash(&all), expected);
        assert_eq!(decoder.position_secs(), decoder.duration_secs());
    }
}

#[test]
fn ape_exact_seeks_cross_frame_boundaries_and_eof() {
    let mut decoder = ApeAudioDecoder::open(source(MULTIFRAME)).unwrap();
    let all = decode_all(&mut decoder);
    for target in [0, 13, 73727, 73728, 73729, 120000, 1, 132299, 132300, 0] {
        let actual = decoder.seek_secs(target as f64 / 44100.0).unwrap();
        assert_eq!(actual, target as f64 / 44100.0);
        assert_eq!(decode_all(&mut decoder), all[target * 2..]);
    }
    assert_eq!(
        decoder.seek_secs(f64::MAX).unwrap(),
        decoder.duration_secs()
    );
    assert_eq!(decoder.seek_secs(-20.0).unwrap(), 0.0);
    for invalid in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(decoder.seek_secs(invalid).is_err());
    }
}

#[test]
fn ape_mono_and_pcm_extrema_are_scaled_correctly() {
    let mut decoder =
        ApeAudioDecoder::open(source(include_bytes!("fixtures/ape-sine_16m_c2000.ape"))).unwrap();
    assert_eq!(decoder.channels(), 1);
    assert_eq!(decoder.channel_mask(), Some(4));
    assert_eq!(decode_all(&mut decoder).len(), 44100);
    for (bits, bytes, expected) in [
        (8, vec![0, 128, 255], vec![-1.0, 0.0, 127.0 / 128.0]),
        (
            16,
            vec![0, 128, 0, 0, 255, 127],
            vec![-1.0, 0.0, 32767.0 / 32768.0],
        ),
        (
            24,
            vec![0, 0, 128, 0, 0, 0, 255, 255, 127],
            vec![-1.0, 0.0, 8388607.0 / 8388608.0],
        ),
        (
            32,
            vec![0, 0, 0, 128, 0, 0, 0, 0, 255, 255, 255, 127],
            vec![-1.0, 0.0, 1.0],
        ),
    ] {
        let mut output = Vec::new();
        pcm_to_f32(&bytes, bits, &mut output);
        assert_eq!(output, expected);
    }
}

#[test]
fn ape_rejects_truncation_malicious_counts_offsets_and_modes() {
    for length in [0, 4, 51, 75, 100, MULTIFRAME.len() - 1] {
        assert!(ApeAudioDecoder::open(source(&MULTIFRAME[..length])).is_err());
    }
    for (offset, value) in [
        (8, 0),
        (8, u32::MAX),
        (12, 0),
        (16, u32::MAX),
        (20, u32::MAX),
        (24, u32::MAX),
        (32, u32::MAX),
        (56, u32::MAX),
        (60, 0),
        (64, 0),
        (64, u32::MAX),
        (72, 0),
        (76, 0),
        (80, 0),
    ] {
        let mut bytes = MULTIFRAME.to_vec();
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        assert!(
            ApeAudioDecoder::open(source(&bytes)).is_err(),
            "offset {offset}, value {value}"
        );
    }
    for (offset, value) in [
        (4, 3970u16),
        (54, 0x1000),
        (54, 0x200),
        (54, 0x800),
        (68, 12),
        (70, 32),
    ] {
        let mut bytes = MULTIFRAME.to_vec();
        bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
        assert!(ApeAudioDecoder::open(source(&bytes)).is_err());
    }
    let mut corrupt = MULTIFRAME.to_vec();
    corrupt[2000] ^= 0xff;
    let mut decoder = ApeAudioDecoder::open(source(&corrupt)).unwrap();
    assert!(decoder.next_frame(&mut Vec::new()).is_err());
}

#[test]
fn ape_cancellation_applies_to_open_decode_and_eof_seek() {
    let cancelled = Arc::new(AtomicBool::new(true));
    assert!(
        ApeAudioDecoder::open(source(MULTIFRAME).with_cancellation(cancelled.clone())).is_err()
    );
    cancelled.store(false, Ordering::Release);
    let mut decoder =
        ApeAudioDecoder::open(source(MULTIFRAME).with_cancellation(cancelled.clone())).unwrap();
    decoder.next_frame(&mut Vec::new()).unwrap();
    cancelled.store(true, Ordering::Release);
    assert!(decoder.next_frame(&mut Vec::new()).is_err());
    assert!(decoder.seek_secs(decoder.duration_secs()).is_err());
}

#[test]
fn ape_trailing_tags_do_not_expand_last_frame() {
    let mut tagged = MULTIFRAME.to_vec();
    tagged.extend_from_slice(&vec![0; 17 * 1024 * 1024]);
    let mut decoder = ApeAudioDecoder::open(source(&tagged)).unwrap();
    assert_eq!(hash(&decode_all(&mut decoder)), 0x164493ab46ffdbd5);
}
