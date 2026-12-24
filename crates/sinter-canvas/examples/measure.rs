//! Times of common work at 1280x720: `cargo run --release -p sinter-canvas --example measure`.

use std::time::Instant;

use sinter_canvas::{Canvas, Color, FillRule, Image};

fn time(name: &str, mut work: impl FnMut()) {
    // The best of five: other work on the machine only ever adds time.
    let best = (0..5)
        .map(|_| {
            let start = Instant::now();
            work();
            start.elapsed()
        })
        .min()
        .unwrap_or_default();
    println!("{name:<28} {:>9.2} ms", best.as_secs_f64() * 1000.0);
}

fn main() {
    let mut c = Canvas::new(1280, 720).expect("canvas");
    let pixels: Vec<u8> = (0..1280 * 720 * 4).map(|i| (i % 251) as u8 | 3).collect();
    let image = Image::from_rgba(1280, 720, &pixels).expect("image");
    let at = |i: u32| (f64::from(i * 37 % 1200), f64::from(i * 53 % 650));
    c.set_fill_style(Color::rgba(20, 120, 220, 180));
    time("1000 rects 60x40", || {
        for i in 0..1000 {
            let (x, y) = at(i);
            c.fill_rect(x, y, 60.0, 40.0).expect("rect");
        }
    });
    let shape = |c: &mut Canvas, i: u32| {
        let (x, y) = at(i);
        c.begin_path();
        c.move_to(x, y);
        c.line_to(x + 40.0, y + 5.0);
        c.quadratic_curve_to(x + 50.0, y + 30.0, x + 20.0, y + 40.0);
        c.close_path();
    };
    time("1000 short paths, fill", || {
        for i in 0..1000 {
            shape(&mut c, i);
            c.fill(FillRule::NonZero).expect("fill");
        }
    });
    time("1000 short paths, stroke", || {
        for i in 0..1000 {
            shape(&mut c, i);
            c.stroke().expect("stroke");
        }
    });
    time("drawImage 1280x720", || {
        c.draw_image(&image, 0.0, 0.0).expect("image");
    });
    time("drawImage 640x360 scaled up", || {
        c.draw_image_cropped(&image, 0.0, 0.0, 640.0, 360.0, 0.0, 0.0, 1280.0, 720.0)
            .expect("image");
    });
}
