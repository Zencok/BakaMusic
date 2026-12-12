//! cargo run --release -p baka-audio-decode --example seek_pcm -- FILE ...
//! Measures decoder latency only. The reference pass warms the OS file cache.
use baka_audio_decode::{decoders::open_decoder, source::AudioSource};
use std::time::Instant;

fn main() {
    let files: Vec<_> = std::env::args().skip(1).collect();
    assert!(!files.is_empty(), "supply local audio files");
    for file in files {
        let open = || {
            open_decoder(
                AudioSource::open(&file, &Default::default()).unwrap(),
                &file,
                &Default::default(),
            )
            .unwrap()
        };
        let mut reference = open();
        let channels = reference.channels();
        let mut pcm = Vec::new();
        let mut frames = 0usize;
        while reference.next_frame(&mut pcm).unwrap() {
            frames += pcm.len() / channels;
        }
        drop(reference);
        assert!(frames > 0);
        let far = frames * 4 / 5;
        let targets = [
            far,
            far,
            far.saturating_sub(128),
            frames / 5,
            frames / 2,
            frames * 9 / 10,
        ];
        // Store only one reference frame per target, even for long tracks.
        let mut reference = open();
        let mut expected = vec![Vec::new(); targets.len()];
        let mut base = 0;
        while reference.next_frame(&mut pcm).unwrap() {
            let end = base + pcm.len() / channels;
            for (i, target) in targets.iter().copied().enumerate() {
                if (base..end).contains(&target) {
                    let start = (target - base) * channels;
                    expected[i].extend_from_slice(&pcm[start..start + channels]);
                }
            }
            base = end;
        }
        drop(reference);
        let start = Instant::now();
        let mut decoder = open();
        let prescan = decoder.duration_secs() == 0.0;
        if prescan {
            while decoder.next_frame(&mut pcm).unwrap() {}
            decoder.seek_secs(0.0).unwrap();
        }
        let retained = decoder.bind_range(Default::default());
        println!(
            "{} frames={frames} retained={retained} prescan={prescan} prepare_us={}",
            decoder.codec_name(),
            start.elapsed().as_micros()
        );
        let rate = f64::from(decoder.sample_rate());
        for (i, target) in targets.into_iter().enumerate() {
            let start = Instant::now();
            if retained {
                assert!(decoder.bind_range(Default::default()));
            }
            decoder.seek_secs(target as f64 / rate).unwrap();
            assert!(decoder.next_frame(&mut pcm).unwrap());
            let micros = start.elapsed().as_micros();
            assert_eq!(&pcm[..channels], expected[i], "frame {target}");
            println!(
                "  {} frame={target} first_pcm_us={micros}",
                ["far", "repeat", "near_back", "back", "forward", "forward"][i]
            );
        }
    }
}
