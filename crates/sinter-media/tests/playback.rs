//! Plays the test clip on the real output device, at volume 0.
#![cfg(windows)]

use std::sync::{Arc, mpsc::channel};
use std::time::{Duration, Instant};

use sinter_media::player::{Command, Player, PlayerEvent};

#[test]
fn pictures_keep_time_with_the_sound_device() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/clip.mp4");
    let bytes = std::fs::read(path).unwrap();
    let (tx, events) = channel();
    let player = Player::new(
        Box::new(move || Ok(Arc::new(bytes))),
        Box::new(sinter_media::speakers),
        move |e| drop(tx.send((e, Instant::now()))),
    );
    // Muted before anything plays.
    player.send(Command::Volume(0.0));
    player.send(Command::Play);

    let mut started = None;
    let mut off = Vec::new();
    loop {
        let (e, at) = events.recv_timeout(Duration::from_secs(10)).unwrap();
        match e {
            PlayerEvent::Frame => {
                let frame = player.take_frame().unwrap();
                // Clock offset relative to the first picture after the start.
                if frame.time > 0.0 {
                    let zero = *started.get_or_insert(at - Duration::from_secs_f64(frame.time));
                    off.push(at.duration_since(zero).as_secs_f64() - frame.time);
                }
            }
            PlayerEvent::Ended => break,
            PlayerEvent::Failed(m) | PlayerEvent::Broken(m) => panic!("{m}"),
            _ => {}
        }
    }
    let worst = off.iter().fold(0.0f64, |a, b| a.max(b.abs()));
    println!(
        "{} pictures, at most {:.0} ms off",
        off.len(),
        worst * 1000.0
    );
    assert!(off.len() >= 40, "{} of 49 shown", off.len());
    assert!(worst < 0.1, "{worst}");
}
