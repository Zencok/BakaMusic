use super::*;
use std::io::Cursor;

fn check(name: &str, bytes: &[u8], fast: bool) {
    let open = || {
        SymphoniaAudioDecoder::open(AudioSource::Memory(Cursor::new(bytes.to_vec())), name).unwrap()
    };
    let mut reference = open();
    let mut linear = Vec::new();
    let mut pcm = Vec::new();
    while reference.next_frame(&mut pcm).unwrap() {
        linear.extend_from_slice(&pcm);
    }
    let channels = reference.channels();
    let total = linear.len() / channels;
    let rate = f64::from(reference.sample_rate());
    let mut decoder = open();
    for target in [total - 31, total / 3, total, total - 1, 0] {
        assert_eq!(
            decoder.seek_secs(target as f64 / rate).unwrap(),
            target as f64 / rate,
            "{name}"
        );
        if target == total - 31 {
            assert_eq!(decoder.seek_anchor > 0, fast, "{name}");
        }
        let mut offset = target * channels;
        while decoder.next_frame(&mut pcm).unwrap() {
            assert!(
                pcm == linear[offset..offset + pcm.len()],
                "{name} at {offset}"
            );
            offset += pcm.len();
        }
        assert_eq!(offset, linear.len());
    }
}

#[test]
fn exact_cold_and_repeated_seeks() {
    check("tone.flac", include_bytes!("fixtures/tone.flac"), true);
    check(
        "tone-alac.m4a",
        include_bytes!("fixtures/tone-alac.m4a"),
        true,
    );
    check(
        "tone-aac.m4a",
        include_bytes!("fixtures/tone-aac.m4a"),
        false,
    );
    check("tone.opus", include_bytes!("fixtures/tone.opus"), false);
}

#[test]
fn mp3_reservoir_preroll() {
    // Skip ID3 and Xing, repeating the eight complete MPEG audio frames.
    check(
        "long.mp3",
        &include_bytes!("fixtures/tone.mp3")[236..].repeat(32),
        true,
    );
}

#[test]
fn wave_pcm_seeks() {
    let len = 96_000u32;
    let mut bytes = b"RIFF".to_vec();
    bytes.extend((36 + len).to_le_bytes());
    bytes.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    bytes.extend(48_000u32.to_le_bytes());
    bytes.extend(len.to_le_bytes());
    bytes.extend(b"\x02\0\x10\0data");
    bytes.extend(len.to_le_bytes());
    bytes.extend((0..48_000u16).flat_map(u16::to_le_bytes));
    check("test.wav", &bytes, true);
}
#[test]
fn retained_seeks_match_linear_even_after_cancellation() {
    use std::sync::atomic::AtomicBool;
    for (name, bytes) in [
        ("tone.mp3", &include_bytes!("fixtures/tone.mp3")[..]),
        (
            "tone.wav",
            &include_bytes!("fixtures/ape-sine_32s_reference.wav")[..],
        ),
        ("tone-aac.m4a", &include_bytes!("fixtures/tone-aac.m4a")[..]),
        (
            "tone-alac.m4a",
            &include_bytes!("fixtures/tone-alac.m4a")[..],
        ),
        ("tone.flac", &include_bytes!("fixtures/tone.flac")[..]),
        (
            "tone.ogg",
            &include_bytes!("../../../../src/metadata/fixtures/tone.ogg")[..],
        ),
        ("tone.opus", &include_bytes!("fixtures/tone.opus")[..]),
    ] {
        let open = || {
            SymphoniaAudioDecoder::open(AudioSource::Memory(Cursor::new(bytes.to_vec())), name)
                .unwrap()
        };
        let mut reference = open();
        let mut linear = Vec::new();
        let mut pcm = Vec::new();
        while reference.next_frame(&mut pcm).unwrap() {
            linear.extend_from_slice(&pcm);
        }
        let channels = reference.channels();
        let total = linear.len() / channels;
        let rate = f64::from(reference.sample_rate());
        let mut decoder = open();
        assert!(decoder.next_frame(&mut pcm).unwrap());
        assert!(decoder.bind_range(Default::default()));
        let first = pcm.len() / channels;
        let middle = first + (total - first) / 2;
        for target in [middle, middle, first, total - 2, total] {
            decoder.seek_secs(target as f64 / rate).unwrap();
            let start = target * channels;
            assert_eq!(decoder.next_frame(&mut pcm).unwrap(), target < total);
            assert_eq!(pcm, linear[start..start + pcm.len()]);
        }
        assert_eq!(decoder.reopens, 0);
        assert!(decoder.bind_range(Arc::new(AtomicBool::new(true))));
        assert!(decoder.seek_secs(0.0).is_err());
        assert!(decoder.next_frame(&mut pcm).is_err());
        assert!(decoder.bind_range(Default::default()));
        decoder.seek_secs(0.0).unwrap();
        let mut back = Vec::new();
        while decoder.next_frame(&mut pcm).unwrap() {
            back.extend_from_slice(&pcm);
        }
        assert_eq!(back, linear);
        assert_eq!(decoder.reopens, 1);
        if name == "tone.flac" || name == "tone-alac.m4a" {
            assert!(decoder.bind_range(Arc::new(AtomicBool::new(true))));
            assert!(decoder.next_frame(&mut pcm).is_err());
            assert!(decoder.bind_range(Default::default()));
            let target = total - 31;
            decoder.seek_secs(target as f64 / rate).unwrap();
            assert!(decoder.seek_anchor > 0);
            assert!(decoder.next_frame(&mut pcm).unwrap());
            assert_eq!(pcm, linear[target * channels..]);
        }
    }
}
