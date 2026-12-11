use super::*;
use std::io::Cursor;

fn memory(bytes: &[u8]) -> AudioSource {
    AudioSource::Memory(Cursor::new(bytes.to_vec()))
}
fn decode_all(decoder: &mut dyn AudioDecoder) -> Result<Vec<f32>> {
    let mut all = Vec::new();
    let mut frame = Vec::new();
    while decoder.next_frame(&mut frame)? {
        all.extend_from_slice(&frame);
    }
    assert!(frame.is_empty());
    Ok(all)
}

#[test]
fn raw_eac3_seek_matches_linear_pcm_and_reports_real_layout() {
    for bytes in [
        include_bytes!("../../../baka-eac3/tests/fixtures/tone.eac3").as_slice(),
        include_bytes!("../../../baka-eac3/tests/fixtures/surround.eac3").as_slice(),
        include_bytes!("../../../baka-eac3/tests/fixtures/short-mono.eac3").as_slice(),
        include_bytes!("../../../baka-eac3/tests/fixtures/synthetic-joc.ec3").as_slice(),
    ] {
        let mut decoder = open_decoder(memory(bytes), "opaque", &Default::default()).unwrap();
        assert_eq!(decoder.position_secs(), 0.0);
        let channels = decoder.channels();
        assert_eq!(
            decoder.channel_mask().unwrap().count_ones() as usize,
            channels
        );
        let reference = decode_all(decoder.as_mut()).unwrap();
        assert!(reference.iter().all(|s| s.is_finite()));
        assert!(!reference.is_empty());
        assert!(
            (decoder.duration_secs() - reference.len() as f64 / channels as f64 / 48_000.0).abs()
                < 1e-8
        );
        let target = 701;
        let actual = decoder.seek_secs(target as f64 / 48_000.0).unwrap();
        assert!((actual - target as f64 / 48_000.0).abs() < 1e-10);
        assert_eq!(
            decode_all(decoder.as_mut()).unwrap(),
            reference[target * channels..]
        );
        decoder.seek_secs(0.0).unwrap();
        assert_eq!(decode_all(decoder.as_mut()).unwrap(), reference);
    }
}

#[test]
fn eac3_truncated_eof_is_reported_and_dts_sync_variants_are_rejected() {
    let mut decoder = eac3_dec::Eac3AudioDecoder::open_raw(memory(&[0x0b, 0x77])).unwrap();
    assert!(decode_all(&mut decoder).is_err());
    for magic in [
        [0x7f, 0xfe, 0x80, 0x01],
        [0xfe, 0x7f, 0x01, 0x80],
        [0x1f, 0xff, 0xe8, 0x00],
        [0xff, 0x1f, 0x00, 0xe8],
        [0x64, 0x58, 0x20, 0x25],
    ] {
        let error = open_decoder(memory(&magic), "opaque?x=1", &Default::default())
            .err()
            .unwrap();
        assert_eq!(error.code, "UNSUPPORTED_CODEC");
    }
    assert_eq!(
        open_decoder(
            memory(b""),
            "https://example.test/audio.DTS#x",
            &Default::default()
        )
        .err()
        .unwrap()
        .code,
        "UNSUPPORTED_CODEC"
    );
}

#[test]
fn semantic_surround_reorders_lfe_before_surround() {
    let labels = ["L", "R", "C", "Ls", "Rs", "LFE"].map(str::to_owned);
    let (mask, order) = eac3_dec::wave_order(&labels).unwrap();
    assert_eq!(mask, 0x60f);
    assert_eq!(order, [0, 1, 2, 5, 3, 4]);
}

#[test]
#[ignore = "requires a user-supplied AV3A media fixture"]
fn supplied_av3a_decodes_and_seek_matches_linear_pcm() {
    let path = std::env::var("BAKA_AV3A_TEST_STREAM").unwrap();
    let source = AudioSource::open(&path, &Default::default()).unwrap();
    let mut decoder = open_decoder(source, &path, &Default::default()).unwrap();
    let mut reference = Vec::new();
    let mut frame = Vec::new();
    // Bound runtime for full-length external fixtures.
    for _ in 0..8 {
        assert!(decoder.next_frame(&mut frame).unwrap());
        reference.extend_from_slice(&frame);
    }
    let channels = decoder.channels();
    assert_eq!(
        decoder.channel_mask().unwrap().count_ones() as usize,
        channels
    );
    decoder
        .seek_secs(1301.0 / f64::from(decoder.sample_rate()))
        .unwrap();
    let mut actual = Vec::new();
    while actual.len() < reference.len() - 1301 * channels {
        assert!(decoder.next_frame(&mut frame).unwrap());
        actual.extend_from_slice(&frame);
    }
    assert_eq!(
        &actual[..reference.len() - 1301 * channels],
        &reference[1301 * channels..]
    );
}

#[test]
fn mainstream_formats_decode_and_seek_to_linear_pcm() {
    for (name, bytes) in [
        ("tone.flac", include_bytes!("fixtures/tone.flac").as_slice()),
        ("tone.mp3", include_bytes!("fixtures/tone.mp3").as_slice()),
        (
            "tone-aac.m4a",
            include_bytes!("fixtures/tone-aac.m4a").as_slice(),
        ),
        (
            "tone-alac.m4a",
            include_bytes!("fixtures/tone-alac.m4a").as_slice(),
        ),
        ("tone.opus", include_bytes!("fixtures/tone.opus").as_slice()),
    ] {
        let mut decoder = open_decoder(memory(bytes), name, &Default::default()).unwrap();
        let rate = decoder.sample_rate();
        let channels = decoder.channels();
        let reference =
            decode_all(decoder.as_mut()).unwrap_or_else(|error| panic!("{name}: {error}"));
        assert!(reference.len() / channels > 701, "{name}");
        assert!(
            (decoder.position_secs() - reference.len() as f64 / channels as f64 / f64::from(rate))
                .abs()
                < 1e-6,
            "{name}"
        );
        decoder.seek_secs(701.0 / f64::from(rate)).unwrap();
        let actual = decode_all(decoder.as_mut())
            .unwrap_or_else(|error| panic!("{name} after seek: {error}"));
        assert_eq!(actual.len(), reference.len() - 701 * channels, "{name}");
        assert!(
            actual
                .iter()
                .zip(&reference[701 * channels..])
                .all(|(a, b)| a == b),
            "{name}: seek PCM differs from linear decode"
        );
    }
}

#[test]
fn raw_ac4_seeks_exactly_and_learns_duration_at_eof() {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
            let bytes = include_bytes!("fixtures/ac4-six-frames.ac4");
            let mut decoder =
                open_decoder(memory(bytes), "sample.ac4", &Default::default()).unwrap();
            let rate = decoder.sample_rate();
            let channels = decoder.channels();
            let reference = decode_all(decoder.as_mut()).unwrap();
            assert!(!reference.is_empty());
            assert!(
                (decoder.duration_secs()
                    - reference.len() as f64 / channels as f64 / f64::from(rate))
                .abs()
                    < 1e-8
            );
            decoder.seek_secs(701.0 / f64::from(rate)).unwrap();
            let actual = decode_all(decoder.as_mut()).unwrap();
            assert!(actual == reference[701 * channels..]);
        })
        .unwrap()
        .join()
        .unwrap();
}
