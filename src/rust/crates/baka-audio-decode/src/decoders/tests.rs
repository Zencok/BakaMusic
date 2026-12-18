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

#[path = "av3a_generated_tests.rs"]
mod av3a_generated_tests;

#[test]
fn eac3_mp4_binds_configuration_and_rejects_inband_mismatch() {
    let bytes = include_bytes!("../../../baka-proxy/tests/fixtures/alac/tone-eac3.m4a");
    let mut decoder = open_decoder(memory(bytes), "tone.m4a", &Default::default()).unwrap();
    let channels = decoder.channels();
    let pcm = decode_all(decoder.as_mut()).unwrap();
    assert!(pcm.iter().any(|value| *value != 0.0));
    decoder.seek_secs(701.0 / 48000.0).unwrap();
    assert_eq!(decode_all(decoder.as_mut()).unwrap(), pcm[701 * channels..]);
    let mut changed = bytes.to_vec();
    let at = changed.windows(4).position(|s| s == b"dec3").unwrap() + 4;
    // fscod is the first two bits of the independent-substream descriptor.
    changed[at + 2] |= 0xc0;
    let error = open_decoder(memory(&changed), "bad.m4a", &Default::default())
        .err()
        .unwrap();
    assert_eq!(error.code, "EAC3_CONFIG_INVALID");
    let mut changed = bytes.to_vec();
    changed[at + 3] = (changed[at + 3] & 0xf1) | 2; // valid mono dec3, stereo in-band
    let error = open_decoder(memory(&changed), "mismatch.m4a", &Default::default())
        .err()
        .unwrap();
    assert_eq!(error.code, "EAC3_DECODE_FAILED");
}

#[test]
fn primed_pcm_observes_nested_cancellation_and_survives_zero_seek() {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
            let av3a = av3a_generated_tests::packet().repeat(4);
            let mut dsf = b"DSD ".to_vec();
            for value in [28u64, 92 + 8192, 0] {
                dsf.extend(value.to_le_bytes());
            }
            dsf.extend(b"fmt ");
            dsf.extend(52u64.to_le_bytes());
            for value in [1u32, 0, 1, 1, 2_822_400, 1, 65536, 0, 4096, 0] {
                dsf.extend(value.to_le_bytes());
            }
            dsf.extend(b"data");
            dsf.extend(8204u64.to_le_bytes());
            dsf.resize(92 + 8192, 0x69);
            for (name, bytes) in [
                ("tone.dsf", dsf.as_slice()),
                ("tone.av3a", av3a.as_slice()),
                (
                    "tone.wav",
                    include_bytes!("fixtures/ape-sine_32s_reference.wav").as_slice(),
                ),
                (
                    "tone.ogg",
                    include_bytes!("../../../../src/metadata/fixtures/tone.ogg").as_slice(),
                ),
                ("tone.flac", include_bytes!("fixtures/tone.flac").as_slice()),
                ("tone.mp3", include_bytes!("fixtures/tone.mp3").as_slice()),
                (
                    "tone.m4a",
                    include_bytes!("fixtures/tone-aac.m4a").as_slice(),
                ),
                (
                    "alac.m4a",
                    include_bytes!("fixtures/tone-alac.m4a").as_slice(),
                ),
                ("tone.opus", include_bytes!("fixtures/tone.opus").as_slice()),
                (
                    "tone.ape",
                    include_bytes!("fixtures/ape-multiframe_16s_c2000.ape").as_slice(),
                ),
                (
                    "tone.wv",
                    include_bytes!("fixtures/wavpack-stereo.wv").as_slice(),
                ),
                (
                    "tone.ac4",
                    include_bytes!("fixtures/ac4-six-frames.ac4").as_slice(),
                ),
                (
                    "tone.eac3",
                    include_bytes!("../../../baka-eac3/tests/fixtures/tone.eac3").as_slice(),
                ),
            ] {
                let session = Arc::new(AtomicBool::new(false));
                let source = memory(bytes)
                    .with_cancellation(session.clone())
                    .with_cancellation(Default::default());
                let mut decoder = open_decoder(source, name, &Default::default()).unwrap();
                session.store(true, std::sync::atomic::Ordering::Release);
                let mut out = vec![1.0];
                assert!(decoder.next_frame(&mut out).is_err(), "{name}");
                assert!(out.is_empty());

                let mut reference = open_decoder(memory(bytes), name, &Default::default()).unwrap();
                let expected = decode_all(reference.as_mut()).unwrap();
                let mut inner = open_unprimed(memory(bytes), name, &Default::default()).unwrap();
                assert!(inner.next_frame(&mut out).unwrap());
                let mut decoder = PrimedDecoder {
                    inner,
                    first: Some(out),
                    position: 0.0,
                };
                let token = Arc::new(AtomicBool::new(false));
                let retained = decoder.bind_range(token.clone());
                if matches!(name, "tone.ape" | "tone.mp3" | "tone.wav") {
                    assert!(retained);
                }
                assert_eq!(decoder.seek_secs(0.0).unwrap(), 0.0);
                assert!(decoder.first.is_some(), "{name} discarded primed PCM");
                if retained {
                    token.store(true, std::sync::atomic::Ordering::Release);
                    assert!(decoder.next_frame(&mut Vec::new()).is_err(), "{name}");
                    assert!(decoder.bind_range(Default::default()));
                }
                assert!(decode_all(&mut decoder).unwrap() == expected, "{name}");
                decoder
                    .seek_secs(701.0 / f64::from(decoder.sample_rate()))
                    .unwrap();
                assert!(
                    decode_all(&mut decoder).unwrap() == expected[701 * decoder.channels()..],
                    "{name}"
                );
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn primed_pcm_rejects_changed_file_before_delivery() {
    let path = std::env::temp_dir().join(format!("baka-primed-{}.flac", std::process::id()));
    let mut file = std::fs::File::create_new(&path).unwrap();
    std::io::Write::write_all(&mut file, include_bytes!("fixtures/tone.flac")).unwrap();
    let source = AudioSource::open(path.to_str().unwrap(), &Default::default()).unwrap();
    let mut decoder = open_decoder(source, "tone.flac", &Default::default()).unwrap();
    decoder.seek_secs(0.0).unwrap();
    file.set_len(0).unwrap();
    let mut out = vec![1.0];
    let result = decoder.next_frame(&mut out);
    drop(decoder);
    drop(file);
    std::fs::remove_file(path).unwrap();
    assert!(result.is_err());
    assert!(out.is_empty());
}
