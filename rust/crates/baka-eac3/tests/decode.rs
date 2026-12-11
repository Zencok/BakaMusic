use baka_eac3::{NativeEac3Decoder, PcmFrame, validate_dec3};
fn decode(bytes: &[u8], chunk: usize) -> (Vec<PcmFrame>, baka_eac3::OutputInfo) {
    let mut decoder = NativeEac3Decoder::new().unwrap();
    let mut output = vec![];
    for bytes in bytes.chunks(chunk) {
        decoder.push_bytes(bytes).unwrap();
        while let Some(frame) = decoder.receive_frame() {
            output.push(frame);
        }
    }
    decoder.finish().unwrap();
    while let Some(frame) = decoder.receive_frame() {
        output.push(frame);
    }
    decoder.finish().unwrap();
    (output, decoder.output_info().unwrap())
}
#[test]
fn ordinary_tone_matches_independent_decoder_and_fragmentation() {
    let bytes = include_bytes!("fixtures/tone.eac3");
    let (frames, info) = decode(bytes, 97);
    assert!(!info.is_joc);
    assert_eq!(info.channel_labels, ["L", "R"]);
    let actual: Vec<_> = frames
        .iter()
        .flat_map(|f| f.interleaved_f32.iter().copied())
        .collect();
    let reference: Vec<_> = include_bytes!("fixtures/tone-reference.f32le")
        .chunks_exact(4)
        .map(|v| f32::from_le_bytes(v.try_into().unwrap()))
        .collect();
    assert_eq!(actual.len(), reference.len());
    let error = actual
        .iter()
        .zip(&reference)
        .map(|(a, b)| f64::from(a - b).powi(2))
        .sum::<f64>()
        / actual.len() as f64;
    assert!(error.sqrt() < 0.001, "reference RMS error {}", error.sqrt());
    assert!(actual.iter().any(|s| s.abs() > 0.01));
    assert_eq!(frames, decode(bytes, 1).0);
    for (i, frame) in frames.iter().enumerate() {
        assert_eq!(frame.pts_samples, i as i64 * 1536);
    }
}

#[test]
fn ordinary_surround_preserves_semantic_channels() {
    let (frames, info) = decode(include_bytes!("fixtures/surround.eac3"), 101);
    assert_eq!(info.channel_labels, ["L", "R", "C", "Ls", "Rs", "LFE"]);
    assert_eq!(info.presentation_trim_samples, 0);
    let actual: Vec<_> = frames
        .iter()
        .flat_map(|f| f.interleaved_f32.iter().copied())
        .collect();
    let reference: Vec<_> = include_bytes!("fixtures/surround-reference.f32le")
        .chunks_exact(4)
        .map(|v| f32::from_le_bytes(v.try_into().unwrap()))
        .collect();
    assert_eq!(actual.len(), reference.len());
    for (channel, reference_channel) in [0, 1, 2, 4, 5, 3].into_iter().enumerate() {
        let error = actual
            .as_chunks::<6>()
            .0
            .iter()
            .zip(reference.as_chunks::<6>().0.iter())
            .map(|(a, b)| f64::from(a[channel] - b[reference_channel]).powi(2))
            .sum::<f64>()
            / (actual.len() / 6) as f64;
        assert!(
            error.sqrt() < 0.001,
            "channel {} RMS {}",
            info.channel_labels[channel],
            error.sqrt()
        );
    }
}

#[test]
fn ingestion_and_output_are_bounded() {
    let mut decoder = NativeEac3Decoder::new().unwrap();
    assert!(
        decoder
            .push_bytes(&vec![0; baka_eac3::MAX_INPUT_BYTES + 1])
            .is_err()
    );
    assert!(decoder.receive_frame().is_none());
    decoder.reset().unwrap();
    let stream = include_bytes!("fixtures/tone.eac3");
    decoder.push_bytes(stream).unwrap();
    decoder.push_bytes(stream).unwrap();
    assert!(decoder.push_bytes(stream).is_err());
    assert!(decoder.receive_frame().is_none());
}

#[test]
fn short_syncframes_and_dependents_emit_one_complete_interval() {
    for (bytes, expected_labels) in [
        (
            include_bytes!("fixtures/short-mono.eac3").as_slice(),
            vec!["C"],
        ),
        (
            include_bytes!("fixtures/short-dependent.eac3").as_slice(),
            vec!["L", "C"],
        ),
    ] {
        let mut decoder = NativeEac3Decoder::new().unwrap();
        for fragment in bytes.chunks(43) {
            decoder.push_bytes(fragment).unwrap();
            assert!(
                decoder.receive_frame().is_none(),
                "dependent boundary requires lookahead or EOF"
            );
        }
        decoder.finish().unwrap();
        let frame = decoder.receive_frame().unwrap();
        assert_eq!(frame.sample_count, 1536);
        assert_eq!(frame.channel_labels, expected_labels);
        assert_eq!(frame.pts_samples, 0);
        assert!(frame.interleaved_f32.iter().all(|s| s.is_finite()));
        assert!(decoder.receive_frame().is_none());
    }
}
#[test]
fn synthetic_joc_reconstructs_speaker_layout_and_tail() {
    let (frames, info) = decode(include_bytes!("fixtures/synthetic-joc.ec3"), 97);
    assert!(info.is_joc);
    assert_eq!(info.channel_labels.len(), 12);
    assert_eq!(info.latency_samples, 609);
    assert!(
        frames
            .iter()
            .all(|f| f.interleaved_f32.iter().all(|s| s.is_finite()))
    );
    assert_eq!(info.presentation_trim_samples, 32);
    assert_eq!(
        frames.iter().map(|f| f.sample_count).sum::<usize>(),
        128 * 1536 + 32
    );
    assert_eq!(
        frames,
        decode(include_bytes!("fixtures/synthetic-joc.ec3"), 7).0
    );
}
#[test]
fn truncation_fails_closed_and_reset_restarts_timeline() {
    let mut decoder = NativeEac3Decoder::new().unwrap();
    decoder.push_bytes(&[0x0b, 0x77]).unwrap();
    assert!(decoder.finish().is_err());
    assert!(
        decoder
            .push_bytes(include_bytes!("fixtures/tone.eac3"))
            .is_err()
    );
    decoder.reset().unwrap();
    decoder
        .push_bytes(include_bytes!("fixtures/tone.eac3"))
        .unwrap();
    assert_eq!(decoder.receive_frame().unwrap().pts_samples, 0);
}
#[test]
fn dec3_rejects_truncated_reserved_and_unsupported_configuration() {
    // data_rate=192, one independent, fscod=0, bsid=16, stereo.
    let valid = [6, 0, 32, 4, 0];
    let parsed = validate_dec3(&valid).unwrap();
    assert_eq!(parsed.channel_count, 2);
    for n in 0..valid.len() {
        assert!(validate_dec3(&valid[..n]).is_err());
    }
    let mut reserved = valid;
    reserved[4] |= 1;
    assert!(validate_dec3(&reserved).is_err());
    let mut rate = valid;
    rate[2] |= 0x40;
    assert!(validate_dec3(&rate).is_err());
}

#[test]
fn dec3_structure_preserves_profiles_for_system_decoder_admission() {
    use baka_eac3::validate_dec3_structure;
    // fscod=1 (44.1 kHz) is structurally valid, outside native scope.
    let non_native_rate = [6, 0, 0x60, 4, 0];
    // Two independent programmes, both individually well-formed.
    let multiple = [6, 1, 32, 4, 0, 32, 4, 0];
    let other_bsid = [6, 0, 30, 4, 0];
    for payload in [
        non_native_rate.as_slice(),
        multiple.as_slice(),
        other_bsid.as_slice(),
    ] {
        validate_dec3_structure(payload).unwrap();
        assert!(validate_dec3(payload).is_err());
        let boxed = [
            (payload.len() as u32 + 8).to_be_bytes().as_slice(),
            b"dec3",
            payload,
        ]
        .concat();
        validate_dec3_structure(&boxed).unwrap();
        let mut wrong_size = boxed;
        wrong_size[3] += 1;
        assert!(validate_dec3_structure(&wrong_size).is_err());
    }
    assert!(validate_dec3_structure(&[6, 0, 32, 4, 1]).is_err());
    assert!(validate_dec3_structure(&[6, 0, 0xe0, 4, 0]).is_err());
    assert!(validate_dec3_structure(&[6, 0, 32]).is_err());
    assert!(validate_dec3_structure(&[0; 257]).is_err());
}

#[test]
fn pinned_dec3_rejects_in_band_layout_and_profile_mismatches() {
    let config = validate_dec3(&[6, 0, 32, 4, 0]).unwrap();
    let bytes = include_bytes!("fixtures/tone.eac3");
    let size = openjoc_eac3::parse_syncframe_header(bytes)
        .unwrap()
        .frame_size;
    config.validate_access_unit(&bytes[..size]).unwrap();
    let mut decoder = NativeEac3Decoder::with_config(config).unwrap();
    decoder.push_bytes(bytes).unwrap();
    assert!(decoder.receive_frame().is_some());
    decoder.reset().unwrap();
    assert!(
        decoder
            .push_bytes(include_bytes!("fixtures/surround.eac3"))
            .is_err()
    );
    assert!(decoder.receive_frame().is_none());
    let joc = validate_dec3(&[6, 0, 32, 4, 0, 1, 1]).unwrap();
    assert!(joc.validate_access_unit(&bytes[..size]).is_err());
}

#[test]
#[ignore = "requires an explicitly supplied local media fixture"]
fn supplied_local_stream_decodes() {
    let bytes =
        std::fs::read(std::env::var("BAKA_EAC3_TEST_STREAM").expect("fixture path")).unwrap();
    let (frames, info) = decode(&bytes, 1024);
    let peak = frames
        .iter()
        .flat_map(|f| f.interleaved_f32.iter())
        .map(|s| s.abs())
        .fold(0_f32, f32::max);
    assert!(peak > 0.00001);
    eprintln!(
        "rate={} channels={:?} joc={} latency={} frames={} samples={} peak={}",
        info.sample_rate,
        info.channel_labels,
        info.is_joc,
        info.latency_samples,
        frames.len(),
        frames.iter().map(|f| f.sample_count).sum::<usize>(),
        peak
    );
}
