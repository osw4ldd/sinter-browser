//! Decodes the generated clips in `testdata` with the system's codecs.
#![cfg(windows)]

use std::io;
use std::sync::Arc;

use sinter_media::{ByteSource, Decoder, MediaError, Support, can_play, open};

const CLIP: &[u8] = include_bytes!("../testdata/clip.mp4");
const TONE: &[u8] = include_bytes!("../testdata/tone.mp3");

fn clip() -> Box<dyn Decoder> {
    open(Arc::new(CLIP.to_vec())).expect("clip opens")
}

#[test]
fn reports_what_the_clip_contains() {
    let d = clip();
    let info = d.info();
    let duration = info.duration.expect("duration");
    assert!((1.9..2.2).contains(&duration), "{duration}");
    let video = info.video.expect("video");
    assert_eq!((video.width, video.height), (320, 180));
    let audio = info.audio.expect("audio");
    assert_eq!((audio.rate, audio.channels), (44_100, 2));
}

#[test]
fn decodes_every_picture_in_order() {
    let mut d = clip();
    let mut times = Vec::new();
    let mut first = None;
    while let Some(f) = d.next_video().expect("decodes") {
        assert_eq!((f.width, f.height), (320, 180));
        assert_eq!(f.pixels.len(), 320 * 180 * 4);
        times.push(f.time);
        first.get_or_insert(f);
    }
    assert_eq!(times.len(), 50, "2 s at 25 fps");
    assert!(times.windows(2).all(|w| w[0] < w[1]));
    // ffmpeg's test pattern has saturated colours in vertical bars, right side up:
    // the frame must be opaque and colourful, not black or grey.
    let first = first.expect("a frame");
    assert!(first.pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
    let vivid = first
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[..3].iter().max().unwrap() - p[..3].iter().min().unwrap() > 150)
        .count();
    assert!(vivid > 320 * 180 / 4, "{vivid} saturated pixels");
}

#[test]
fn decodes_sound() {
    for (bytes, seconds) in [(CLIP, 2.0), (TONE, 1.0)] {
        let mut d = open(Arc::new(bytes.to_vec())).expect("opens");
        let audio = d.info().audio.expect("audio");
        let mut n = 0;
        let mut peak = 0f32;
        while let Some(c) = d.next_audio().expect("decodes") {
            n += c.samples.len();
            peak = c.samples.iter().fold(peak, |m, s| m.max(s.abs()));
        }
        let length = n as f64 / f64::from(audio.rate) / f64::from(audio.channels);
        assert!((length - seconds).abs() < 0.15, "{length} s");
        assert!((0.05..=1.0).contains(&peak), "peak {peak}");
    }
}

#[test]
fn seeks_to_the_picture_shown_at_a_time() {
    let mut d = clip();
    d.seek(1.5).expect("seeks");
    let f = d.next_video().unwrap().expect("a frame");
    assert!((f.time - 1.48).abs() < 0.045, "{}", f.time);
    let a = d.next_audio().unwrap().expect("sound");
    assert!((a.time - 1.5).abs() < 0.1, "{}", a.time);
    d.seek(0.0).expect("seeks back");
    assert!(d.next_video().unwrap().expect("a frame").time < 0.01);
}

#[test]
fn unusable_resources_are_errors() {
    let open = |bytes: Vec<u8>| open(Arc::new(bytes)).map(|_| ()).unwrap_err();
    assert!(matches!(open(Vec::new()), MediaError::Format));
    assert!(matches!(open(b"<asx></asx>".to_vec()), MediaError::Format));
    let mut broken = CLIP[..64].to_vec();
    broken.resize(4096, 7);
    let e = open(broken);
    assert!(matches!(e, MediaError::Decoder(_)));
    // Scripts can read this text: it must not give away the system's language.
    assert!(e.to_string().contains("0x"), "{e}");

    struct Offline;
    impl ByteSource for Offline {
        fn size(&self) -> u64 {
            1000
        }
        fn read_at(&self, _: u64, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("offline"))
        }
    }
    let e = sinter_media::open(Arc::new(Offline))
        .map(|_| ())
        .unwrap_err();
    assert!(matches!(e, MediaError::Read(_)));
}

#[test]
fn can_play_asks_the_system() {
    // H.264, AAC and MP3 come with every Windows 11 edition that has media support.
    assert_eq!(
        can_play("video/mp4; codecs=\"avc1.42E01E, mp4a.40.2\""),
        Support::Yes
    );
    assert_eq!(can_play("audio/mpeg"), Support::Maybe);
    assert_eq!(can_play("video/mp4; codecs=\"nope\""), Support::No);
    assert_eq!(can_play("video/x-unknown"), Support::No);
    for ty in [
        "video/webm; codecs=vp9",
        "video/webm; codecs=vp8",
        "audio/webm; codecs=opus",
        "video/mp4; codecs=av01.0.04M.08",
        "video/mp4; codecs=hvc1.1.6.L93.B0",
        "audio/flac",
        "audio/ogg; codecs=vorbis",
    ] {
        println!("{ty}: {:?}", can_play(ty));
    }
}
