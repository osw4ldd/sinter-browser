//! Decodes media files completely and prints what was in them:
//! `cargo run -p sinter-media --example probe -- file…`

use std::sync::Arc;
use std::time::Instant;

fn probe(path: &str) -> Result<String, Box<dyn std::error::Error>> {
    let started = Instant::now();
    let mut decoder = sinter_media::open(Arc::new(std::fs::read(path)?))?;
    let info = *decoder.info();
    let (mut frames, mut samples, mut size) = (0, 0, (0, 0));
    let mut corner = [0; 4];
    while let Some(f) = decoder.next_video()? {
        frames += 1;
        size = (f.width, f.height);
        corner.copy_from_slice(&f.pixels[f.pixels.len() - 4..]);
    }
    decoder.seek(0.0)?;
    while let Some(c) = decoder.next_audio()? {
        samples += c.samples.len();
    }
    Ok(format!(
        "{info:?}\n  {frames} frames of {size:?}, last pixel {corner:?}, {samples} samples, {:?}",
        started.elapsed()
    ))
}

fn main() {
    for path in std::env::args().skip(1) {
        match probe(&path) {
            Ok(report) => println!("{path}: {report}"),
            Err(e) => println!("{path}: error: {e}"),
        }
    }
}
