use super::super::{DecoderRuntimeConfig, open_decoder};
use super::*;
use std::{
    io::Cursor,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const DATA: &[u8] = include_bytes!("fixtures/vorbis16.ogg");

#[test]
fn seek_matches_linear_through_peaks_and_eos() {
    let cancelled = Arc::new(AtomicBool::new(false));
    let source =
        AudioSource::Memory(Cursor::new(DATA.to_vec())).with_cancellation(cancelled.clone());
    let mut decoder =
        open_decoder(source, "no-extension", &DecoderRuntimeConfig::default()).unwrap();
    assert_eq!(decoder.channels(), 12);
    assert_eq!(decoder.channel_mask(), Some(0x2d63f));
    assert_eq!(decoder.sample_rate(), 8000);
    assert_eq!(decoder.duration_secs(), 7.0);
    let mut pcm = Vec::new();
    let mut out = Vec::new();
    while decoder.next_frame(&mut out).unwrap() {
        pcm.extend_from_slice(&out);
    }
    assert_eq!(pcm.len(), 56000 * 12);
    assert!(pcm.iter().all(|s| s.abs() <= 0.999));
    assert!(pcm.iter().any(|s| s.abs() > 0.99));
    for frame in [55200, 800, 2001, 24200, 35000, 1, 16001, 55999, 56000, 0] {
        let t = frame as f64 / 8000.0;
        assert_eq!(decoder.seek_secs(t).unwrap(), t);
        let mut pos = frame * 12;
        while pos < pcm.len() && pos < (frame + 1300) * 12 {
            assert!(decoder.next_frame(&mut out).unwrap());
            assert!(!out.is_empty());
            assert!(out == pcm[pos..pos + out.len()], "seek to {frame} at {pos}");
            pos += out.len();
        }
        if pos == pcm.len() {
            assert!(!decoder.next_frame(&mut out).unwrap());
        }
    }
    cancelled.store(true, Ordering::Release);
    assert!(decoder.next_frame(&mut out).is_err());
    assert!(decoder.seek_secs(0.0).is_err());
}

#[test]
fn supported_channel_counts_and_valid_eos() {
    let mut head = DATA[..64].to_vec();
    assert!(matches_header(&head));
    head[39] = 12;
    assert!(matches_header(&head));
    head[39] = 2;
    assert!(!matches_header(&head));
    let mut corrupt = DATA.to_vec();
    *corrupt.last_mut().unwrap() ^= 1;
    assert!(Vorbis16::open(AudioSource::Memory(Cursor::new(corrupt))).is_err());
}

#[test]
fn sparse_pages_seek_with_full_limiter_history() {
    let bytes = include_bytes!("fixtures/vorbis16-sparse.ogg");
    let mut decoder = Vorbis16::open(AudioSource::Memory(Cursor::new(bytes.to_vec()))).unwrap();
    let mut pcm = Vec::new();
    let mut out = Vec::new();
    while decoder.next_frame(&mut out).unwrap() {
        pcm.extend_from_slice(&out);
    }
    for frame in [48868, 43750, 55999] {
        decoder.seek_secs(frame as f64 / 8000.0).unwrap();
        assert!(decoder.next_frame(&mut out).unwrap());
        let start = frame * 12;
        assert!(out == pcm[start..start + out.len()]);
    }
}

#[test]
fn retained_ranges_reuse_initial_headers_and_recover_after_cancel() {
    let session = Arc::new(AtomicBool::new(false));
    let source = AudioSource::Memory(Cursor::new(DATA.to_vec())).with_cancellation(session.clone());
    let mut inner = Vorbis16::open(source).unwrap();
    let mut pcm = Vec::new();
    assert!(inner.next_frame(&mut pcm).unwrap());
    let mut decoder = super::super::PrimedDecoder {
        inner: Box::new(inner),
        first: Some(pcm),
        position: 0.0,
    };
    let request = Arc::new(AtomicBool::new(false));
    assert!(decoder.bind_range(request.clone()));
    decoder.seek_secs(0.0).unwrap();
    assert!(decoder.first.is_some());
    let mut first = Vec::new();
    assert!(decoder.next_frame(&mut first).unwrap());
    request.store(true, Ordering::Release);
    assert!(decoder.seek_secs(5.0).is_err());
    assert!(decoder.bind_range(Default::default()));
    decoder.seek_secs(0.0).unwrap();
    let mut again = Vec::new();
    assert!(decoder.next_frame(&mut again).unwrap());
    assert_eq!(first, again);
    session.store(true, Ordering::Release);
    assert!(decoder.bind_range(Default::default()));
    assert!(decoder.seek_secs(0.0).is_err());
}

// Three seconds of 300 Hz at 8 kHz, amplitude 0.01 * (channel + 1).
#[test]
fn native_twelve_channels_preserve_packet_order_and_seek() {
    let data = include_bytes!("fixtures/vorbis12.ogg");
    let source = AudioSource::Memory(Cursor::new(data.to_vec()));
    let mut decoder = open_decoder(source, "pro.mgg", &DecoderRuntimeConfig::default()).unwrap();
    assert_eq!(decoder.channels(), 12);
    assert_eq!(decoder.channel_mask(), Some(0x2d63f));
    let mut raw = OggStreamReader::new(Cursor::new(data)).unwrap();
    let mut pcm = Vec::new();
    let mut out = Vec::new();
    while let Some(packet) = raw.read_dec_packet_generic::<Vec<Vec<f32>>>().unwrap() {
        for i in 0..packet[0].len() {
            pcm.extend(packet.iter().map(|channel| channel[i]));
        }
    }
    pcm.truncate(24000 * 12);
    assert_eq!(pcm.len(), 24000 * 12);
    for frame in [0, 17000, 23999, 800, 24000] {
        decoder.seek_secs(frame as f64 / 8000.0).unwrap();
        let mut pos = frame * 12;
        while decoder.next_frame(&mut out).unwrap() {
            assert!(out == pcm[pos..pos + out.len()], "PCM mismatch at {pos}");
            pos += out.len();
        }
        assert_eq!(pos, pcm.len());
    }
}
