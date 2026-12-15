//! Generated legal AV3A frames decoded with production embedded assets.
use super::*;
use baka_av3a_core::FrameHeader;
pub(super) fn packet() -> Vec<u8> {
    fn put(bytes: &mut Vec<u8>, bits: &mut usize, value: u32, width: u8) {
        for bit in (0..width).rev() {
            if bits.is_multiple_of(8) {
                bytes.push(0);
            }
            bytes[*bits / 8] |= (((value >> bit) & 1) as u8) << (7 - *bits % 8);
            *bits += 1;
        }
    }
    let mut bytes = Vec::new();
    let mut bits = 0;
    let mut w = |value, width| put(&mut bytes, &mut bits, value, width);
    for (value, width) in [
        (0xfff, 12),
        (2, 4),
        (0, 1),
        (0, 3),
        (0, 3),
        (3, 4),
        (0, 8),
        (10, 7),
        (1, 2),
        (4, 4),
        (0, 8),
    ] {
        w(value, width);
    }
    w(0, 2);
    for _ in 0..12 {
        w(0, 2);
        for width in [8, 8, 7, 7, 6, 5, 5] {
            w(0, width);
        }
        w(0, 2);
    }
    w(0, 1);
    w(0, 4);
    for _ in 0..11 {
        w(6, 6);
    }
    for channel in 0..12 {
        let budget = if channel == 3 {
            20
        } else if channel == 0 {
            205
        } else {
            207
        };
        w(0, 1);
        w(73, 7);
        w(3, 3);
        w(2, 8);
        for _ in 0..budget {
            w(0, 8);
        }
    }
    w(0, 2);
    let crc = baka_av3a_core::payload_crc(&bytes[7..]);
    bytes[3] = (bytes[3] & 0xe0) | (crc >> 11) as u8;
    bytes[4] = (bytes[4] & 0x1f) | (((crc >> 8) as u8 & 7) << 5);
    bytes[6] = crc as u8;
    FrameHeader::validate_crc(&bytes).unwrap();
    bytes
}

fn atom(kind: &[u8; 4], body: Vec<u8>) -> Vec<u8> {
    [
        ((body.len() + 8) as u32).to_be_bytes().as_slice(),
        kind,
        &body,
    ]
    .concat()
}
fn words(v: &[u32]) -> Vec<u8> {
    v.iter().flat_map(|v| v.to_be_bytes()).collect()
}
fn mp4(raw: &[u8], edited: bool) -> Vec<u8> {
    let edits = if edited {
        Some((0, vec![(1024, 100, 0x10000)]))
    } else {
        None
    };
    mp4_edits(raw, 44100, edits)
}
type EditList = (u8, Vec<(u64, i64, u32)>);
fn mp4_edits(raw: &[u8], movie_scale: u32, edits: Option<EditList>) -> Vec<u8> {
    let ftyp = atom(b"ftyp", b"isom\0\0\0\0isom".to_vec());
    let count = raw.len() / packet().len();
    let mut entry = vec![0; 28];
    entry[6..8].copy_from_slice(&1u16.to_be_bytes());
    entry[16..20].copy_from_slice(&[0, 12, 0, 16]);
    entry[24..28].copy_from_slice(&(44100u32 << 16).to_be_bytes());
    let mut stsd = words(&[0, 1]);
    stsd.extend(atom(b"av3a", entry));
    let mut stbl = atom(b"stsd", stsd);
    stbl.extend(atom(
        b"stsz",
        words(&[0, packet().len() as u32, count as u32]),
    ));
    stbl.extend(atom(b"stco", words(&[0, 1, ftyp.len() as u32 + 8])));
    stbl.extend(atom(b"stsc", words(&[0, 1, 1, count as u32, 1])));
    stbl.extend(atom(b"stts", words(&[0, 1, count as u32, 1024])));
    let mut mdia = atom(b"hdlr", [&[0; 8][..], b"soun"].concat());
    mdia.extend(atom(
        b"mdhd",
        words(&[0, 0, 0, 44100, count as u32 * 1024, 0]),
    ));
    mdia.extend(atom(b"minf", atom(b"stbl", stbl)));
    let mut trak = atom(b"mdia", mdia);
    if let Some((version, entries)) = edits {
        let mut elst = vec![version, 0, 0, 0];
        elst.extend_from_slice(&(entries.len() as u32).to_be_bytes());
        for (duration, start, rate) in entries {
            if version == 0 {
                elst.extend_from_slice(&(duration as u32).to_be_bytes());
                elst.extend_from_slice(&(start as i32).to_be_bytes());
            } else {
                elst.extend_from_slice(&duration.to_be_bytes());
                elst.extend_from_slice(&start.to_be_bytes());
            }
            elst.extend_from_slice(&rate.to_be_bytes());
        }
        trak.extend(atom(b"edts", atom(b"elst", elst)));
    }
    let mut moov = atom(b"mvhd", words(&[0, 0, 0, movie_scale, 0, 0]));
    moov.extend(atom(b"trak", trak));
    [ftyp, atom(b"mdat", raw.to_vec()), atom(b"moov", moov)].concat()
}

#[test]
fn generated_av3a_raw_and_edited_container_are_sample_exact() {
    let raw = packet().repeat(4);
    let mut decoder = open_decoder(memory(&raw), "opaque", &Default::default()).unwrap();
    assert_eq!(decoder.channels(), 12);
    assert_eq!(decoder.channel_mask(), Some(0x2d63f));
    let coded = decode_all(decoder.as_mut()).unwrap();
    assert_eq!(coded.len(), 4096 * 12);
    assert!(coded.iter().all(|s| s.is_finite()));
    assert!(coded.iter().any(|s| *s != 0.0));
    if let Some(directory) = std::env::var_os("BAKA_MEDIA_FIXTURE_OUTPUT") {
        let directory = std::path::PathBuf::from(directory);
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join("generated-714.av3a"), &raw).unwrap();
        std::fs::write(directory.join("generated-714.mp4"), mp4(&raw, false)).unwrap();
        std::fs::write(
            directory.join("generated-714.f32le"),
            coded
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect::<Vec<_>>(),
        )
        .unwrap();
    }
    for version in [0, 1] {
        let edits = vec![(117, -1, 0x10000), (1555, 100, 0x10000), (900, 20, 0x10000)];
        let bytes = mp4_edits(&raw, 44100, Some((version, edits)));
        let mut decoder =
            open_decoder(memory(&bytes), "generated.mp4", &Default::default()).unwrap();
        let mut expected = vec![0.0; 117 * 12];
        expected.extend_from_slice(&coded[100 * 12..1655 * 12]);
        expected.extend_from_slice(&coded[20 * 12..920 * 12]);
        let actual = decode_all(decoder.as_mut()).unwrap();
        assert_eq!(actual, expected);
        assert_eq!(decoder.duration_secs(), 2572.0 / 44100.0);
        for target in [0, 39, 119, 1301, 1700, 2300, 2572] {
            decoder.seek_secs(target as f64 / 44100.0).unwrap();
            assert_eq!(
                decode_all(decoder.as_mut()).unwrap(),
                expected[target * 12..]
            );
        }
    }
    let bytes = mp4(&raw, false);
    let mut decoder = open_decoder(memory(&bytes), "generated.mp4", &Default::default()).unwrap();
    assert_eq!(decode_all(decoder.as_mut()).unwrap(), coded);
}

#[test]
fn generated_av3a_bad_crc_and_nonunit_edits_fail() {
    let mut raw = packet().repeat(2);
    raw[8] ^= 1;
    assert!(open_decoder(memory(&raw), "generated.av3a", &Default::default()).is_err());
    let bytes = mp4_edits(
        &packet().repeat(2),
        44100,
        Some((0, vec![(1024, 0, 0x20000)])),
    );
    assert!(open_decoder(memory(&bytes), "generated.mp4", &Default::default()).is_err());
}

fn fragmented(raw: &[u8], hybrid: bool) -> Vec<u8> {
    let packet_size = packet().len();
    let count = raw.len() / packet_size;
    let ftyp = atom(b"ftyp", b"isom\0\0\0\0isom".to_vec());
    let mut entry = vec![0; 28];
    entry[6..8].copy_from_slice(&1u16.to_be_bytes());
    entry[16..20].copy_from_slice(&[0, 12, 0, 16]);
    entry[24..28].copy_from_slice(&(44100u32 << 16).to_be_bytes());
    let mut stsd = words(&[0, 1]);
    stsd.extend(atom(b"av3a", entry));
    let mut stbl = atom(b"stsd", stsd);
    let initial = usize::from(hybrid);
    stbl.extend(atom(
        b"stsz",
        words(&[
            0,
            if hybrid { packet_size as u32 } else { 0 },
            initial as u32,
        ]),
    ));
    stbl.extend(atom(
        b"stco",
        if hybrid {
            words(&[0, 1, ftyp.len() as u32 + 8])
        } else {
            words(&[0, 0])
        },
    ));
    stbl.extend(atom(
        b"stsc",
        words(if hybrid { &[0, 1, 1, 1, 1] } else { &[0, 0] }),
    ));
    stbl.extend(atom(
        b"stts",
        words(if hybrid { &[0, 1, 1, 1024] } else { &[0, 0] }),
    ));
    let mut mdia = atom(b"hdlr", [&[0; 8][..], b"soun"].concat());
    mdia.extend(atom(
        b"mdhd",
        words(&[0, 0, 0, 44100, count as u32 * 1024, 0]),
    ));
    mdia.extend(atom(b"minf", atom(b"stbl", stbl)));
    let mut trak = atom(b"tkhd", words(&[0, 0, 0, 1, 0, 0]));
    trak.extend(atom(b"mdia", mdia));
    let mut moov = atom(b"mvhd", words(&[0, 0, 0, 44100, 0, 0]));
    moov.extend(atom(b"trak", trak));
    moov.extend(atom(
        b"mvex",
        atom(b"trex", words(&[0, 1, 1, 1024, packet_size as u32, 0])),
    ));
    let mut out = ftyp;
    if hybrid {
        out.extend(atom(b"mdat", raw[..packet_size].to_vec()));
    }
    out.extend(atom(b"moov", moov));
    for index in initial..count {
        let fragment = |offset| {
            let mut traf = atom(b"tfhd", words(&[0x020000, 1]));
            traf.extend(atom(b"tfdt", words(&[0, index as u32 * 1024])));
            traf.extend(atom(b"trun", words(&[1, 1, offset])));
            atom(
                b"moof",
                [
                    atom(b"mfhd", words(&[0, index as u32 + 1])),
                    atom(b"traf", traf),
                ]
                .concat(),
            )
        };
        let size = fragment(0).len() as u32;
        out.extend(fragment(size + 8));
        out.extend(atom(
            b"mdat",
            raw[index * packet_size..(index + 1) * packet_size].to_vec(),
        ));
    }
    out
}
#[test]
fn generated_av3a_fragmented_and_hybrid_pcm_match_raw_history() {
    let raw = packet().repeat(4);
    let mut decoder = open_decoder(memory(&raw), "generated.av3a", &Default::default()).unwrap();
    // Unknown-duration raw streams still allow forward seeks before reaching EOF.
    decoder.seek_secs(39.0 / 44100.0).unwrap();
    let suffix = decode_all(decoder.as_mut()).unwrap();
    decoder.seek_secs(0.0).unwrap();
    let expected = decode_all(decoder.as_mut()).unwrap();
    assert_eq!(suffix, expected[39 * 12..]);
    for hybrid in [false, true] {
        let bytes = fragmented(&raw, hybrid);
        let mut decoder =
            open_decoder(memory(&bytes), "fragments.mp4", &Default::default()).unwrap();
        assert_eq!(decode_all(decoder.as_mut()).unwrap(), expected);
        decoder.seek_secs(1301.0 / 44100.0).unwrap();
        assert_eq!(decode_all(decoder.as_mut()).unwrap(), expected[1301 * 12..]);
    }
}

#[test]
fn generated_av3a_range_reuse_restores_exact_packet_state() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let bytes = mp4(&packet().repeat(5), false);
    let mut linear = open_decoder(memory(&bytes), "linear.mp4", &Default::default()).unwrap();
    let expected = decode_all(linear.as_mut()).unwrap();
    let mut decoder =
        super::super::av3a_mp4::Av3aMp4Decoder::open(memory(&bytes), &Default::default()).unwrap();
    let mut pcm = Vec::new();
    for target in [4101, 2079, 4097, 12] {
        let cancelled = Arc::new(AtomicBool::new(false));
        assert!(decoder.bind_range(cancelled.clone()));
        decoder.seek_secs(target as f64 / 44100.0).unwrap();
        let before = decoder.packet_decodes;
        assert!(decoder.next_frame(&mut pcm).unwrap());
        assert_eq!(pcm, expected[target * 12..(target * 12 + pcm.len())]);
        if target != 4101 {
            assert_eq!(decoder.packet_decodes - before, 1);
        }
        cancelled.store(true, Ordering::Release);
        decoder.seek_secs(0.0).unwrap();
        assert!(decoder.next_frame(&mut pcm).is_err());
        assert!(pcm.is_empty());
    }
}

#[test]
fn generated_av3a_raw_and_mp4_revisit_between_sparse_checkpoints() {
    use super::super::av3a_dec::Av3aAudioDecoder;
    // Four packets between sparse checkpoints. Decode a short reference prefix.
    let raw = packet().repeat(100);
    let mut linear = Av3aAudioDecoder::open_raw(memory(&raw), &Default::default()).unwrap();
    let mut expected = Vec::new();
    let mut pcm = Vec::new();
    for _ in 0..10 {
        assert!(linear.next_frame(&mut pcm).unwrap());
        expected.extend_from_slice(&pcm);
    }
    for mut decoder in [
        Av3aAudioDecoder::open_raw(memory(&raw), &Default::default()).unwrap(),
        Av3aAudioDecoder::open(memory(&mp4(&raw, false)), &Default::default()).unwrap(),
    ] {
        for (packet, work) in [(7, 7), (3, 4), (7, 1), (3, 1)] {
            assert!(decoder.bind_range(Default::default()));
            let target = packet * 1024 + 13;
            decoder.seek_secs(target as f64 / 44100.0).unwrap();
            let before = decoder.packet_decodes;
            assert!(decoder.next_frame(&mut pcm).unwrap());
            assert_eq!(decoder.packet_decodes - before, work);
            let end = (packet + 1) * 1024 * 12;
            assert_eq!(pcm, expected[target * 12..end]);
            assert!(decoder.next_frame(&mut pcm).unwrap());
            assert_eq!(pcm, expected[end..end + 1024 * 12]);
        }
    }
}

#[test]
fn generated_av3a_failed_range_preserves_prior_checkpoint() {
    let mut raw = packet().repeat(4);
    raw[packet().len() * 2 + 8] ^= 1;
    let bytes = mp4(&raw, false);
    let mut decoder = open_decoder(memory(&bytes), "failed.mp4", &Default::default()).unwrap();
    assert!(decoder.bind_range(Default::default()));
    let mut pcm = Vec::new();
    let mut expected = Vec::new();
    decoder.seek_secs(1024.0 / 44100.0).unwrap();
    assert!(decoder.next_frame(&mut expected).unwrap());
    assert!(decoder.next_frame(&mut pcm).is_err());
    assert!(pcm.is_empty());
    decoder.seek_secs(0.0).unwrap();
    assert!(decoder.next_frame(&mut pcm).unwrap());
    assert!(decoder.next_frame(&mut pcm).unwrap());
    assert_eq!(pcm, expected);
}

#[test]
fn distant_av3a_seek_bounds_preroll_and_trims_the_target_packet() {
    use super::super::av3a_dec::Av3aAudioDecoder;
    let raw = packet().repeat(8192);
    // Identical packets allow a short reference for a fresh eight-packet preroll.
    let mut reference = Av3aAudioDecoder::open_raw(memory(&raw), &Default::default()).unwrap();
    let mut expected = Vec::new();
    for _ in 0..9 {
        assert!(reference.next_frame(&mut expected).unwrap());
    }
    let mut following = Vec::new();
    assert!(reference.next_frame(&mut following).unwrap());
    for mut decoder in [
        Av3aAudioDecoder::open_raw(memory(&raw), &Default::default()).unwrap(),
        Av3aAudioDecoder::open(memory(&mp4(&raw, false)), &Default::default()).unwrap(),
    ] {
        let mut pcm = Vec::new();
        for (packet, work) in [(8000, 9), (1200, 9), (8000, 1)] {
            let target = packet * 1024 + 37;
            let seconds = target as f64 / 44100.0;
            assert_eq!(decoder.seek_secs(seconds).unwrap(), seconds);
            let before = decoder.packet_decodes;
            assert!(decoder.next_frame(&mut pcm).unwrap());
            assert_eq!(decoder.packet_decodes - before, work);
            assert_eq!(pcm, expected[37 * 12..]);
            assert!(decoder.next_frame(&mut pcm).unwrap());
            assert_eq!(pcm, following);
        }
    }
}
