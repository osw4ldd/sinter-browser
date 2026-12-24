//! Every method with extreme arguments from a fixed seed: no panic, no endless work.

use sinter_canvas::*;

/// xorshift64*.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn num(&mut self) -> f64 {
        const ODD: [f64; 16] = [
            0.0,
            -0.0,
            1.0,
            -1.0,
            0.5,
            1e-300,
            -1e-12,
            1e7,
            -1e7,
            1e30,
            -1e300,
            f64::MAX,
            f64::MIN_POSITIVE,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ];
        match self.below(4) {
            0 => ODD[self.below(16) as usize],
            1 => f64::from_bits(self.next()),
            _ => self.below(1000) as f64 / 8.0 - 30.0,
        }
    }

    /// Mostly a sensible number, so that extremes mix with shapes that draw.
    fn mild(&mut self) -> f64 {
        if self.below(8) == 0 {
            self.num()
        } else {
            self.below(400) as f64 / 4.0 - 20.0
        }
    }

    fn int(&mut self) -> i32 {
        match self.below(4) {
            0 => [i32::MIN, i32::MAX, -1, 0, 1][self.below(5) as usize],
            1 => self.next() as i32,
            _ => self.below(200) as i32 - 100,
        }
    }

    fn color(&mut self) -> Color {
        let [r, g, b, a, ..] = self.next().to_le_bytes();
        Color::rgba(r, g, b, a)
    }

    fn transform(&mut self) -> Transform {
        let [a, b, c, d, e, f] = std::array::from_fn(|_| self.mild());
        Transform::new(a, b, c, d, e, f)
    }

    fn image(&mut self) -> Image {
        let (w, h) = (self.below(5) as u32, self.below(5) as u32);
        let data: Vec<u8> = (0..w * h * 4).map(|_| self.next() as u8).collect();
        Image::from_rgba(w, h, &data).unwrap()
    }

    fn style(&mut self) -> Style {
        match self.below(5) {
            0 => Style::Color(self.color()),
            1 => {
                let kind = [
                    Repetition::Repeat,
                    Repetition::RepeatX,
                    Repetition::NoRepeat,
                ];
                let p = Pattern::new(self.image(), kind[self.below(3) as usize]);
                p.set_transform(self.transform());
                Style::Pattern(p)
            }
            n => {
                let [a, b, c, d, e, f] = std::array::from_fn(|_| self.mild());
                let g = match n {
                    2 => Gradient::linear(a, b, c, d),
                    3 => Gradient::radial(a, b, c, d, e, f).ok(),
                    _ => Gradient::conic(a, b, c),
                };
                let Some(g) = g else {
                    return Style::Color(self.color());
                };
                for _ in 0..self.below(4) {
                    let offset = self.below(11) as f64 / 10.0;
                    let _ = g.add_color_stop(offset, self.color());
                    let _ = g.add_color_stop(self.num(), self.color());
                }
                Style::Gradient(g)
            }
        }
    }

    fn svg(&mut self) -> String {
        const PARTS: &[&str] = &[
            "M", "m", "L", "l", "H", "v", "C", "s", "Q", "t", "A", "a", "Z", "z", " ", ",", "-",
            ".", "e", "0", "1", "9", "1e400", "-1e30", "x", "é",
        ];
        let mut s = String::from("M0 0");
        for _ in 0..self.below(60) {
            s.push_str(PARTS[self.below(PARTS.len() as u64) as usize]);
        }
        s
    }
}

/// One random call. `n` picks every method in turn often enough.
fn step(r: &mut Rng, c: &mut Canvas, path: &mut Path) {
    let n = r.below(62);
    let [a, b, d, e, f, g, h, i] = std::array::from_fn(|_| r.mild());
    let flag = r.below(2) == 0;
    let rule = if flag {
        FillRule::NonZero
    } else {
        FillRule::EvenOdd
    };
    let radii: Vec<Radius> = (0..r.below(6))
        .map(|_| Radius {
            x: r.mild(),
            y: r.mild(),
        })
        .collect();
    match n {
        0 => c.save(),
        1 => c.restore(),
        2 => c.set_fill_style(r.style()),
        3 => c.set_stroke_style(r.style()),
        4 => c.set_global_alpha(r.below(11) as f64 / 10.0),
        5 => c.set_global_composite_operation(CompositeOp::ALL[r.below(26) as usize]),
        6 => c.set_line_width(r.mild()),
        7 => {
            c.set_line_cap([LineCap::Butt, LineCap::Round, LineCap::Square][r.below(3) as usize]);
            c.set_line_join(
                [LineJoin::Miter, LineJoin::Round, LineJoin::Bevel][r.below(3) as usize],
            );
            c.set_miter_limit(r.num());
        }
        8 => {
            let list: Vec<f64> = (0..r.below(5)).map(|_| r.mild().abs()).collect();
            c.set_line_dash(&list);
            c.set_line_dash_offset(r.num());
        }
        9 => c.set_shadow_color(r.color()),
        10 => {
            c.set_shadow_blur(r.mild());
            c.set_shadow_offset_x(r.mild());
            c.set_shadow_offset_y(r.mild());
        }
        11 => c.set_image_smoothing_enabled(flag),
        12 => {
            c.set_font("12px x");
            c.set_text_align(TextAlign::Center);
            c.set_text_baseline(TextBaseline::Top);
            c.set_direction(TextDirection::Rtl);
        }
        13 => c.scale(a, b),
        14 => c.rotate(r.num()),
        15 => c.translate(a, b),
        16 => c.transform(r.transform()),
        17 => c.set_transform(r.transform()),
        18 => c.reset_transform(),
        19 => c.begin_path(),
        20 => c.close_path(),
        21 => c.move_to(a, b),
        22 => c.line_to(a, b),
        23 => c.quadratic_curve_to(a, b, d, e),
        24 => c.bezier_curve_to(a, b, d, e, f, g),
        25 => {
            let _ = c.arc(a, b, d, e, f, flag);
        }
        26 => {
            let _ = c.ellipse(a, b, d, e, f, g, h, flag);
        }
        27 => {
            let _ = c.arc_to(a, b, d, e, f);
        }
        28 => c.rect(a, b, d, e),
        29 => {
            let _ = c.round_rect(a, b, d, e, &radii);
        }
        30 => c.fill_rect(a, b, d, e).unwrap(),
        31 => c.stroke_rect(a, b, d, e).unwrap(),
        32 => c.clear_rect(a, b, d, e).unwrap(),
        33 => c.fill(rule).unwrap(),
        34 => c.stroke().unwrap(),
        35 => c.clip(rule).unwrap(),
        36 => c.fill_path(path, rule).unwrap(),
        37 => c.stroke_path(path).unwrap(),
        38 => c.clip_path(path, rule).unwrap(),
        39 => c.fill_outline(path, r.transform(), rule).unwrap(),
        40 => c.stroke_outline(path, r.transform()).unwrap(),
        41 => {
            let _ = c.is_point_in_path(a, r.num(), rule);
            let _ = c.is_point_in_path2d(path, a, b, rule);
        }
        42 => {
            let _ = c.is_point_in_stroke(a, r.num());
            let _ = c.is_point_in_stroke2d(path, a, b);
        }
        43 => c.draw_image(&r.image(), a, b).unwrap(),
        44 => c.draw_image_scaled(&r.image(), a, b, d, e).unwrap(),
        45 => c
            .draw_image_cropped(&r.image(), a, b, d, e, f, g, h, i)
            .unwrap(),
        46 => {
            let own = c.to_image();
            c.draw_image(&own, a, b).unwrap();
        }
        47 => {
            let _ = c.get_image_data(r.int(), r.int(), r.int(), r.int());
        }
        48 => {
            if let Ok(data) = ImageData::new(r.int() % 40, r.int() % 40) {
                c.put_image_data(&data, r.int(), r.int()).unwrap();
                c.put_image_data_dirty(&data, r.int(), r.int(), r.int(), r.int(), r.int(), r.int())
                    .unwrap();
            }
        }
        49 => path.move_to(a, b),
        50 => path.line_to(a, b),
        51 => path.quadratic_curve_to(a, b, d, e),
        52 => path.bezier_curve_to(a, b, d, e, f, g),
        53 => {
            let _ = path.arc(a, b, d, e, f, flag);
            let _ = path.ellipse(a, b, d, e, f, g, h, flag);
        }
        54 => {
            let _ = path.arc_to(a, b, d, e, f);
            path.rect(a, b, d, e);
            let _ = path.round_rect(a, b, d, e, &radii);
            path.close_path();
        }
        55 => {
            let copy = path.clone();
            path.add_path(&copy, r.transform());
        }
        56 => *path = Path::from_svg(&r.svg()),
        57 if r.below(4) == 0 => *path = Path::new(),
        58 if r.below(8) == 0 => c.reset(),
        59 if r.below(8) == 0 => {
            let w = [0, 1, 37, 64, 20_000, u32::MAX][r.below(6) as usize];
            let h = [0, 1, 29, 64][r.below(4) as usize];
            let _ = c.resize(w, h);
        }
        60 => {
            let _ = c.pixels();
        }
        61 if r.below(16) == 0 => {
            let _ = c.to_png();
        }
        _ => {}
    }
    // Paths grow without end otherwise, and each draw would cost more than the last.
    if r.below(12) == 0 {
        c.begin_path();
        *path = Path::new();
    }
}

#[test]
fn random_extreme_arguments() {
    let mut r = Rng(0x5173_7465_7200_0001);
    let mut c = Canvas::new(64, 64).unwrap();
    let mut path = Path::new();
    // Few enough for an unoptimized build.
    for i in 0..16_000 {
        step(&mut r, &mut c, &mut path);
        if i % 500 == 0 {
            c = Canvas::new(64, 64).unwrap();
        }
    }
}

#[test]
fn deep_save_and_clip_stacks_are_bounded() {
    let mut c = Canvas::new(2048, 2048).unwrap();
    let mut refused = false;
    for _ in 0..70 {
        c.save();
        c.rect(0.0, 0.0, 2048.0, 2048.0);
        refused |= c.clip(FillRule::NonZero).is_err();
    }
    assert!(refused, "clip masks have no budget");
    let mut c = Canvas::new(1, 1).unwrap();
    for _ in 0..1_000_000 {
        c.save();
    }
}

#[test]
fn enormous_paths_end() {
    let mut c = Canvas::new(256, 256).unwrap();
    for i in 0..20_000 {
        let v = f64::from(i);
        c.bezier_curve_to(1e30, -1e30, -1e30, v, v % 256.0, (v * 7.0) % 256.0);
    }
    c.fill(FillRule::EvenOdd).unwrap();
    c.stroke().unwrap();
    c.set_line_width(1e300);
    c.stroke().unwrap();
}
