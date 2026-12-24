mod common;

use common::*;
use sinter_canvas::{
    Canvas, Color, CompositeOp, Error, FillRule, Gradient, Image, ImageData, Pattern, Repetition,
    Transform,
};

#[test]
fn fill_rect_exact() {
    let mut c = canvas(10, 10);
    assert_eq!(px(&c, 0, 0), CLEAR);
    c.set_fill_style(RED);
    c.fill_rect(2.0, 2.0, 4.0, 4.0).unwrap();
    assert_eq!(px(&c, 2, 2), [255, 0, 0, 255]);
    assert_eq!(px(&c, 5, 5), [255, 0, 0, 255]);
    assert_eq!(px(&c, 6, 6), CLEAR);
    // Half a pixel is half the coverage.
    c.fill_rect(7.5, 0.0, 1.0, 1.0).unwrap();
    assert_eq!(alpha(&c, 7, 0), 128);
    assert_eq!(alpha(&c, 8, 0), 128);
    c.fill_rect(0.0, 8.0, 0.0, 2.0).unwrap();
    c.fill_rect(0.0, 8.0, f64::NAN, 2.0).unwrap();
    assert_eq!(px(&c, 0, 8), CLEAR);
}

#[test]
fn global_alpha_and_source_over() {
    let mut c = canvas(4, 4);
    c.set_fill_style(BLUE);
    c.fill_rect(0.0, 0.0, 4.0, 4.0).unwrap();
    c.set_fill_style(RED);
    c.set_global_alpha(0.5);
    c.set_global_alpha(2.0);
    c.fill_rect(0.0, 0.0, 4.0, 4.0).unwrap();
    assert_eq!(px(&c, 1, 1), [128, 0, 127, 255]);
    let half = Color::rgba(0, 255, 0, 128);
    c.clear_rect(0.0, 0.0, 4.0, 4.0).unwrap();
    c.set_global_alpha(1.0);
    c.set_fill_style(half);
    c.fill_rect(0.0, 0.0, 4.0, 4.0).unwrap();
    assert_eq!(px(&c, 1, 1), [0, 255, 0, 128]);
    assert_eq!(&c.premultiplied_pixels()[..4], &[0, 128, 0, 128]);
}

#[test]
fn clear_rect_ignores_compositing() {
    let mut c = canvas(4, 4);
    c.fill_rect(0.0, 0.0, 4.0, 4.0).unwrap();
    c.set_global_alpha(0.1);
    c.set_global_composite_operation(CompositeOp::DestinationOver);
    c.set_shadow_color(RED);
    c.set_shadow_offset_x(1.0);
    c.clear_rect(1.0, 1.0, 2.0, 2.0).unwrap();
    assert_eq!(px(&c, 1, 1), CLEAR);
    assert_eq!(px(&c, 0, 0), [0, 0, 0, 255]);
}

/// Green over the left part, then red in the middle with `op`; returns the colours left
/// of the red rectangle, in the overlap, and right of the green one.
fn composite(op: CompositeOp) -> [[u8; 4]; 3] {
    let mut c = canvas(30, 1);
    c.set_fill_style(GREEN);
    c.fill_rect(0.0, 0.0, 20.0, 1.0).unwrap();
    c.set_global_composite_operation(op);
    c.set_fill_style(RED);
    c.fill_rect(10.0, 0.0, 20.0, 1.0).unwrap();
    [px(&c, 5, 0), px(&c, 15, 0), px(&c, 25, 0)]
}

#[test]
fn porter_duff_operators() {
    let (g, r, o) = ([0, 255, 0, 255], [255, 0, 0, 255], CLEAR);
    use CompositeOp as Op;
    for (op, expected) in [
        (Op::SourceOver, [g, r, r]),
        (Op::SourceIn, [o, r, o]),
        (Op::SourceOut, [o, o, r]),
        (Op::SourceAtop, [g, r, o]),
        (Op::DestinationOver, [g, g, r]),
        (Op::DestinationIn, [o, g, o]),
        (Op::DestinationOut, [g, o, o]),
        (Op::DestinationAtop, [o, g, r]),
        (Op::Lighter, [g, [255, 255, 0, 255], r]),
        (Op::Copy, [o, r, r]),
        (Op::Xor, [g, o, r]),
    ] {
        assert_eq!(composite(op), expected, "{}", op.name());
    }
}

#[test]
fn blend_modes() {
    let blend = |op: CompositeOp, below: Color, above: Color| {
        let mut c = canvas(1, 1);
        c.set_fill_style(below);
        c.fill_rect(0.0, 0.0, 1.0, 1.0).unwrap();
        c.set_global_composite_operation(op);
        c.set_fill_style(above);
        c.fill_rect(0.0, 0.0, 1.0, 1.0).unwrap();
        px(&c, 0, 0)
    };
    let below = Color::rgba(200, 100, 50, 255);
    let above = Color::rgba(100, 200, 0, 255);
    use CompositeOp as Op;
    for (op, rgb) in [
        (Op::Multiply, [78, 78, 0]),
        (Op::Screen, [222, 222, 50]),
        (Op::Overlay, [188, 157, 0]),
        (Op::Darken, [100, 100, 0]),
        (Op::Lighten, [200, 200, 50]),
        (Op::ColorDodge, [255, 255, 50]),
        (Op::ColorBurn, [115, 57, 0]),
        (Op::HardLight, [157, 188, 0]),
        (Op::SoftLight, [191, 133, 10]),
        (Op::Difference, [100, 100, 50]),
        (Op::Exclusion, [143, 143, 50]),
    ] {
        let got = blend(op, below, above);
        assert!(
            near(got, [rgb[0], rgb[1], rgb[2], 255], 1),
            "{}: {got:?}",
            op.name()
        );
    }
    // The non-separable modes keep the luminosity of one of the two.
    let lum = |p: [u8; 4]| 0.3 * f64::from(p[0]) + 0.59 * f64::from(p[1]) + 0.11 * f64::from(p[2]);
    let (lb, la) = (lum([200, 100, 50, 255]), lum([100, 200, 0, 255]));
    for op in [Op::Hue, Op::Saturation, Op::Color] {
        assert!(
            (lum(blend(op, below, above)) - lb).abs() < 2.0,
            "{}",
            op.name()
        );
    }
    assert!((lum(blend(Op::Luminosity, below, above)) - la).abs() < 2.0);
    // Over nothing, a blend mode is source-over.
    assert_eq!(
        blend(Op::Multiply, Color::TRANSPARENT, above),
        [100, 200, 0, 255]
    );
}

#[test]
fn operator_names() {
    assert_eq!(CompositeOp::ALL.len(), 26);
    for &op in CompositeOp::ALL {
        assert_eq!(CompositeOp::from_name(op.name()), Some(op));
    }
    assert_eq!(CompositeOp::from_name("plus"), None);
}

#[test]
fn whole_area_operators_stay_inside_the_clip() {
    let mut c = canvas(20, 1);
    c.fill_rect(0.0, 0.0, 20.0, 1.0).unwrap();
    c.rect(5.0, 0.0, 10.0, 1.0);
    c.clip(FillRule::NonZero).unwrap();
    c.set_global_composite_operation(CompositeOp::Copy);
    c.set_fill_style(RED);
    c.fill_rect(8.0, 0.0, 2.0, 1.0).unwrap();
    assert_eq!(alpha(&c, 0, 0), 255);
    assert_eq!(px(&c, 5, 0), CLEAR);
    assert_eq!(px(&c, 8, 0), [255, 0, 0, 255]);
    assert_eq!(alpha(&c, 19, 0), 255);
}

#[test]
fn clip_intersects_and_restores() {
    let mut c = canvas(20, 20);
    c.save();
    c.rect(0.0, 0.0, 10.0, 20.0);
    c.clip(FillRule::NonZero).unwrap();
    c.begin_path();
    c.rect(0.0, 0.0, 20.0, 10.0);
    c.clip(FillRule::NonZero).unwrap();
    c.fill_rect(0.0, 0.0, 20.0, 20.0).unwrap();
    assert_eq!(alpha(&c, 9, 9), 255);
    assert_eq!(alpha(&c, 10, 9), 0);
    assert_eq!(alpha(&c, 9, 10), 0);
    c.clear_rect(0.0, 0.0, 20.0, 20.0).unwrap();
    c.restore();
    c.fill_rect(0.0, 0.0, 20.0, 20.0).unwrap();
    assert_eq!(alpha(&c, 19, 19), 255);
    // An empty clip lets nothing through.
    c.clear_rect(0.0, 0.0, 20.0, 20.0).unwrap();
    c.begin_path();
    c.clip(FillRule::NonZero).unwrap();
    c.fill_rect(0.0, 0.0, 20.0, 20.0).unwrap();
    assert_eq!(alpha(&c, 5, 5), 0);
}

#[test]
fn save_restore_reset_and_resize() {
    let mut c = canvas(10, 10);
    c.save();
    c.set_fill_style(RED);
    c.set_line_width(5.0);
    c.set_global_alpha(0.5);
    c.translate(1.0, 1.0);
    c.restore();
    c.restore();
    let s = c.state();
    assert_eq!((s.line_width, s.global_alpha), (1.0, 1.0));
    assert_eq!(s.transform, Transform::IDENTITY);
    c.fill_rect(0.0, 0.0, 1.0, 1.0).unwrap();
    assert_eq!(px(&c, 0, 0), [0, 0, 0, 255]);
    c.set_line_width(-1.0);
    c.set_line_width(f64::INFINITY);
    c.set_miter_limit(0.0);
    c.set_shadow_blur(-2.0);
    assert_eq!(c.state().line_width, 1.0);
    assert_eq!((c.state().miter_limit, c.state().shadow_blur), (10.0, 0.0));
    c.set_line_width(3.0);
    c.reset();
    assert_eq!(c.state().line_width, 1.0);
    assert_eq!(px(&c, 0, 0), CLEAR);
    c.set_line_width(3.0);
    c.fill_rect(0.0, 0.0, 10.0, 10.0).unwrap();
    c.resize(10, 10).unwrap();
    assert_eq!((c.state().line_width, alpha(&c, 0, 0)), (1.0, 0));
}

#[test]
fn size_limits() {
    assert_eq!(Canvas::new(20_000, 1).err(), Some(Error::TooLarge));
    assert_eq!(Canvas::new(8192, 8192).err(), Some(Error::TooLarge));
    assert_eq!(Canvas::new(u32::MAX, u32::MAX).err(), Some(Error::TooLarge));
    let mut c = canvas(4, 4);
    assert_eq!(c.resize(100_000, 4), Err(Error::TooLarge));
    assert_eq!((c.width(), c.height()), (0, 0));
    c.fill_rect(0.0, 0.0, 10.0, 10.0).unwrap();
    assert_eq!(c.to_png(), Err(Error::Empty));
    assert_eq!(ImageData::new(100_000, 100_000), Err(Error::TooLarge));
}

#[test]
fn large_bitmaps_are_filled_in_tiles() {
    let mut c = canvas(16_384, 8);
    c.move_to(1.0, 1.0);
    c.line_to(16_383.0, 1.0);
    c.line_to(16_383.0, 7.0);
    c.line_to(1.0, 7.0);
    c.fill(FillRule::NonZero).unwrap();
    for x in [1, 4095, 4096, 4097, 8191, 8192, 16_382] {
        assert_eq!(alpha(&c, x, 4), 255, "x {x}");
    }
    assert_eq!(alpha(&c, 16_383, 4), 0);
}

fn row(c: &Canvas, xs: &[i32]) -> Vec<[u8; 4]> {
    xs.iter().map(|&x| px(c, x, 0)).collect()
}

#[test]
fn linear_gradient() {
    let g = Gradient::linear(0.5, 0.0, 100.5, 0.0).unwrap();
    let mut c = canvas(101, 1);
    c.set_fill_style(sinter_canvas::Style::Gradient(g.clone()));
    // Stops added after the assignment still count.
    g.add_color_stop(1.0, BLUE).unwrap();
    g.add_color_stop(0.0, RED).unwrap();
    assert_eq!(g.add_color_stop(1.5, RED), Err(Error::IndexSize));
    assert_eq!(g.add_color_stop(f64::NAN, RED), Err(Error::IndexSize));
    c.fill_rect(0.0, 0.0, 101.0, 1.0).unwrap();
    assert_eq!(
        row(&c, &[0, 50, 100]),
        [[255, 0, 0, 255], [128, 0, 128, 255], [0, 0, 255, 255]]
    );
    // Two stops at one offset make a hard edge; alpha is interpolated unpremultiplied.
    let g = Gradient::linear(0.0, 0.0, 100.0, 0.0).unwrap();
    g.add_color_stop(0.5, RED).unwrap();
    g.add_color_stop(0.5, Color::rgba(0, 0, 255, 0)).unwrap();
    g.add_color_stop(1.0, BLUE).unwrap();
    c.reset();
    c.set_fill_style(sinter_canvas::Style::Gradient(g));
    c.fill_rect(0.0, 0.0, 101.0, 1.0).unwrap();
    assert_eq!(px(&c, 49, 0), [255, 0, 0, 255]);
    assert!(alpha(&c, 50, 0) < 5);
    assert!((125..=130).contains(&alpha(&c, 75, 0)));
    // A gradient between one point paints nothing.
    c.reset();
    let g = Gradient::linear(1.0, 1.0, 1.0, 1.0).unwrap();
    g.add_color_stop(0.0, RED).unwrap();
    c.set_fill_style(sinter_canvas::Style::Gradient(g));
    c.fill_rect(0.0, 0.0, 101.0, 1.0).unwrap();
    assert_eq!(px(&c, 1, 0), CLEAR);
    assert!(Gradient::linear(f64::NAN, 0.0, 1.0, 1.0).is_none());
}

fn two_stops(g: &Gradient) -> sinter_canvas::Style {
    g.add_color_stop(0.0, RED).unwrap();
    g.add_color_stop(1.0, BLUE).unwrap();
    sinter_canvas::Style::Gradient(g.clone())
}

#[test]
fn radial_gradient() {
    let g = Gradient::radial(0.0, 0.5, 0.0, 0.0, 0.5, 100.0).unwrap();
    let mut c = canvas(101, 1);
    c.set_fill_style(two_stops(&g));
    c.fill_rect(0.0, 0.0, 101.0, 1.0).unwrap();
    assert!(near(px(&c, 50, 0), [126, 0, 129, 255], 2));
    assert_eq!(px(&c, 100, 0), [0, 0, 255, 255]);
    // Separate circles make a cone: nothing outside it.
    let g = Gradient::radial(20.0, 20.0, 5.0, 60.0, 20.0, 5.0).unwrap();
    let mut c = canvas(80, 40);
    c.set_fill_style(two_stops(&g));
    c.fill_rect(0.0, 0.0, 80.0, 40.0).unwrap();
    assert_eq!(px(&c, 40, 2), CLEAR);
    assert!(
        near(px(&c, 40, 19), [96, 0, 159, 255], 8),
        "{:?}",
        px(&c, 40, 19)
    );
    // Behind the first circle the only circles through a point are before offset 0.
    assert_eq!(px(&c, 2, 20), [255, 0, 0, 255]);
    assert_eq!(px(&c, 75, 19), [0, 0, 255, 255]);
    assert_eq!(
        Gradient::radial(0.0, 0.0, -1.0, 0.0, 0.0, 1.0).err(),
        Some(Error::IndexSize)
    );
}

#[test]
fn conic_gradient() {
    let g = Gradient::conic(0.0, 50.0, 50.0).unwrap();
    let mut c = canvas(100, 100);
    c.set_fill_style(two_stops(&g));
    c.fill_rect(0.0, 0.0, 100.0, 100.0).unwrap();
    // Clockwise from the positive x axis.
    assert!(near(px(&c, 90, 50), [254, 0, 1, 255], 3));
    assert!(near(px(&c, 50, 90), [191, 0, 64, 255], 3));
    assert!(near(px(&c, 10, 50), [127, 0, 128, 255], 3));
    assert!(near(px(&c, 50, 10), [64, 0, 191, 255], 3));
}

#[test]
fn gradients_follow_the_transform_at_painting() {
    let g = Gradient::linear(0.0, 0.0, 10.0, 0.0).unwrap();
    let mut c = canvas(100, 1);
    c.set_fill_style(two_stops(&g));
    c.rect(0.0, 0.0, 100.0, 1.0);
    c.scale(10.0, 1.0);
    c.fill(FillRule::NonZero).unwrap();
    assert!(near(px(&c, 50, 0), [126, 0, 129, 255], 3));
}

/// A 2x2 image: red, green, blue, white.
fn tiles() -> Image {
    let mut data = Vec::new();
    for c in [RED, GREEN, BLUE, WHITE] {
        data.extend([c.r, c.g, c.b, c.a]);
    }
    Image::from_rgba(2, 2, &data).unwrap()
}

#[test]
fn pattern_repetition() {
    let paint = |repetition| {
        let mut c = canvas(6, 6);
        c.set_fill_style(sinter_canvas::Style::Pattern(Pattern::new(
            tiles(),
            repetition,
        )));
        c.fill_rect(0.0, 0.0, 6.0, 6.0).unwrap();
        c
    };
    let c = paint(Repetition::Repeat);
    assert_eq!(px(&c, 4, 4), [255, 0, 0, 255]);
    assert_eq!(px(&c, 5, 5), [255, 255, 255, 255]);
    let c = paint(Repetition::RepeatX);
    assert_eq!(px(&c, 5, 1), [255, 255, 255, 255]);
    assert_eq!(px(&c, 0, 2), CLEAR);
    let c = paint(Repetition::RepeatY);
    assert_eq!(px(&c, 1, 5), [255, 255, 255, 255]);
    assert_eq!(px(&c, 2, 0), CLEAR);
    let c = paint(Repetition::NoRepeat);
    assert_eq!(px(&c, 1, 0), [0, 255, 0, 255]);
    assert_eq!(px(&c, 2, 2), CLEAR);
    assert_eq!(Repetition::from_name(""), Some(Repetition::Repeat));
    assert_eq!(Repetition::from_name("both"), None);
}

#[test]
fn pattern_transform() {
    let pattern = Pattern::new(tiles(), Repetition::Repeat);
    let mut c = canvas(8, 8);
    c.set_fill_style(sinter_canvas::Style::Pattern(pattern.clone()));
    pattern.set_transform(Transform::new(4.0, 0.0, 0.0, 4.0, 0.0, 0.0));
    c.set_image_smoothing_enabled(false);
    c.fill_rect(0.0, 0.0, 8.0, 8.0).unwrap();
    assert_eq!(px(&c, 3, 3), [255, 0, 0, 255]);
    assert_eq!(px(&c, 4, 0), [0, 255, 0, 255]);
    assert_eq!(px(&c, 0, 4), [0, 0, 255, 255]);
}

#[test]
fn draw_image_exact() {
    let mut c = canvas(8, 8);
    c.draw_image(&tiles(), 1.0, 1.0).unwrap();
    assert_eq!(px(&c, 1, 1), [255, 0, 0, 255]);
    assert_eq!(px(&c, 2, 2), [255, 255, 255, 255]);
    assert_eq!(px(&c, 3, 3), CLEAR);
    assert_eq!(px(&c, 0, 0), CLEAR);
}

#[test]
fn draw_image_scaled_with_and_without_smoothing() {
    let mut c = canvas(8, 8);
    c.set_image_smoothing_enabled(false);
    c.draw_image_scaled(&tiles(), 0.0, 0.0, 8.0, 8.0).unwrap();
    assert_eq!(px(&c, 3, 3), [255, 0, 0, 255]);
    assert_eq!(px(&c, 4, 3), [0, 255, 0, 255]);
    c.reset();
    c.draw_image_scaled(&tiles(), 0.0, 0.0, 8.0, 8.0).unwrap();
    // Smoothing mixes between pixel centres and holds the edge outside them.
    assert_eq!(px(&c, 0, 0), [255, 0, 0, 255]);
    assert_eq!(px(&c, 7, 7), [255, 255, 255, 255]);
    let mid = px(&c, 3, 0);
    assert!(mid[0] > 90 && mid[1] > 90 && mid[3] == 255, "{mid:?}");
}

#[test]
fn draw_image_source_rectangles() {
    let mut c = canvas(8, 8);
    c.set_image_smoothing_enabled(false);
    // Only the right column, stretched.
    c.draw_image_cropped(&tiles(), 1.0, 0.0, 1.0, 2.0, 0.0, 0.0, 4.0, 4.0)
        .unwrap();
    assert_eq!(px(&c, 0, 0), [0, 255, 0, 255]);
    assert_eq!(px(&c, 3, 3), [255, 255, 255, 255]);
    // Negative sizes move the origin without mirroring.
    c.reset();
    c.draw_image_cropped(&tiles(), 2.0, 2.0, -2.0, -2.0, 2.0, 2.0, -2.0, -2.0)
        .unwrap();
    assert_eq!(px(&c, 0, 0), [255, 0, 0, 255]);
    assert_eq!(px(&c, 1, 1), [255, 255, 255, 255]);
    // Half outside the image: the destination is cut in the same proportion.
    c.reset();
    c.set_image_smoothing_enabled(false);
    c.draw_image_cropped(&tiles(), -2.0, 0.0, 4.0, 2.0, 0.0, 0.0, 8.0, 4.0)
        .unwrap();
    assert_eq!(px(&c, 3, 0), CLEAR);
    assert_eq!(px(&c, 4, 0), [255, 0, 0, 255]);
    assert_eq!(px(&c, 7, 3), [255, 255, 255, 255]);
    c.reset();
    c.draw_image_cropped(&tiles(), 0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 8.0, 8.0)
        .unwrap();
    c.draw_image_cropped(&tiles(), 9.0, 9.0, 1.0, 1.0, 0.0, 0.0, 8.0, 8.0)
        .unwrap();
    assert!(c.premultiplied_pixels().iter().all(|&v| v == 0));
}

#[test]
fn a_canvas_draws_itself_as_it_was() {
    let mut c = canvas(4, 1);
    c.set_fill_style(RED);
    c.fill_rect(0.0, 0.0, 1.0, 1.0).unwrap();
    let before = c.to_image();
    c.draw_image(&before, 1.0, 0.0).unwrap();
    assert_eq!(alpha(&c, 1, 0), 255);
    assert_eq!(alpha(&c, 2, 0), 0);
    c.reset();
    let mut other = canvas(4, 1);
    other.draw_image(&before, 0.0, 0.0).unwrap();
    assert_eq!(alpha(&other, 0, 0), 255);
    assert_eq!(alpha(&other, 1, 0), 0);
}

#[test]
fn image_sources() {
    let bgra = Image::from_premultiplied_bgra(1, 1, &[10, 20, 30, 255]).unwrap();
    let mut c = canvas(1, 1);
    c.draw_image(&bgra, 0.0, 0.0).unwrap();
    assert_eq!(px(&c, 0, 0), [30, 20, 10, 255]);
    assert_eq!((bgra.width(), bgra.height()), (1, 1));
    assert_eq!(
        Image::from_rgba(2, 2, &[0; 4]).err(),
        Some(Error::InvalidData)
    );
    assert_eq!(
        Image::from_rgba(100_000, 100_000, &[]).err(),
        Some(Error::TooLarge)
    );
}

#[test]
fn hard_shadow() {
    let mut c = canvas(20, 20);
    c.set_fill_style(RED);
    c.set_shadow_color(Color::rgba(0, 0, 255, 128));
    c.set_shadow_offset_x(10.0);
    c.set_shadow_offset_y(10.0);
    // Offsets are not transformed.
    c.scale(2.0, 2.0);
    c.fill_rect(0.0, 0.0, 2.0, 2.0).unwrap();
    assert_eq!(px(&c, 0, 0), [255, 0, 0, 255]);
    assert_eq!(px(&c, 10, 10), [0, 0, 255, 128]);
    assert_eq!(px(&c, 14, 14), CLEAR);
    // A shape off the canvas still casts its shadow onto it.
    c.reset();
    c.set_shadow_color(BLUE);
    c.set_shadow_offset_x(100.0);
    c.fill_rect(-95.0, 0.0, 5.0, 5.0).unwrap();
    assert_eq!(px(&c, 7, 2), [0, 0, 255, 255]);
    // No shadow with copy.
    c.reset();
    c.set_shadow_color(BLUE);
    c.set_shadow_offset_x(5.0);
    c.set_global_composite_operation(CompositeOp::Copy);
    c.fill_rect(0.0, 0.0, 2.0, 2.0).unwrap();
    assert_eq!(px(&c, 6, 0), CLEAR);
}

#[test]
fn blurred_shadow() {
    let mut c = canvas(60, 60);
    c.set_shadow_color(BLUE);
    c.set_shadow_blur(10.0);
    c.set_shadow_offset_x(0.0);
    c.set_fill_style(RED);
    c.fill_rect(20.0, 20.0, 20.0, 20.0).unwrap();
    assert_eq!(px(&c, 30, 30), [255, 0, 0, 255]);
    // Half way down at the edge, falling off outwards.
    let (near_edge, far) = (alpha(&c, 40, 30), alpha(&c, 46, 30));
    assert!((80..150).contains(&near_edge), "{near_edge}");
    assert!(far > 0 && far < near_edge, "{far}");
    assert_eq!(alpha(&c, 58, 30), 0);
    assert_eq!(alpha(&c, 19, 30), alpha(&c, 40, 30));
    c.set_shadow_blur(1e300);
    c.fill_rect(20.0, 20.0, 20.0, 20.0).unwrap();
}

#[test]
fn image_data_round_trip() {
    let mut c = canvas(4, 4);
    let mut data = ImageData::new(-2, 2).unwrap();
    assert_eq!((data.width, data.height), (2, 2));
    data.data.copy_from_slice(&[
        10, 20, 30, 255, 40, 50, 60, 128, 70, 80, 90, 0, 255, 255, 255, 255,
    ]);
    // Neither transform, clip nor compositing applies.
    c.translate(10.0, 10.0);
    c.set_global_alpha(0.0);
    c.begin_path();
    c.clip(FillRule::NonZero).unwrap();
    c.put_image_data(&data, 1, 1).unwrap();
    let back = c.get_image_data(1, 1, 2, 2).unwrap();
    assert_eq!(back.data[..4], [10, 20, 30, 255]);
    assert!(near(
        back.data[4..8].try_into().unwrap(),
        [40, 50, 60, 128],
        1
    ));
    assert_eq!(back.data[8..12], [0, 0, 0, 0]);
    assert_eq!(c.pixels().unwrap()[20..24], [10, 20, 30, 255]);
}

#[test]
fn image_data_outside_the_canvas() {
    let mut c = canvas(2, 2);
    c.fill_rect(0.0, 0.0, 2.0, 2.0).unwrap();
    let data = c.get_image_data(3, 3, -4, -4).unwrap();
    assert_eq!((data.width, data.height), (4, 4));
    let opaque: Vec<usize> = (0..16).filter(|i| data.data[i * 4 + 3] == 255).collect();
    assert_eq!(opaque, [5, 6, 9, 10]);
    assert_eq!(c.get_image_data(0, 0, 0, 1), Err(Error::IndexSize));
    assert!(c.get_image_data(i32::MIN, i32::MAX, 1, 1).is_ok());
    assert_eq!(
        c.get_image_data(0, 0, i32::MIN, i32::MIN),
        Err(Error::TooLarge)
    );
}

#[test]
fn put_image_data_dirty_rectangle() {
    let mut red = ImageData::new(4, 4).unwrap();
    for p in red.data.chunks_mut(4) {
        p.copy_from_slice(&[255, 0, 0, 255]);
    }
    let mut c = canvas(4, 4);
    c.put_image_data_dirty(&red, 0, 0, 3, 3, -2, -2).unwrap();
    assert_eq!(alpha(&c, 1, 1), 255);
    assert_eq!(alpha(&c, 2, 2), 255);
    assert_eq!(alpha(&c, 3, 3), 0);
    assert_eq!(alpha(&c, 0, 0), 0);
    c.put_image_data_dirty(&red, i32::MAX, i32::MIN, i32::MIN, 0, i32::MAX, 1)
        .unwrap();
    red.data.pop();
    assert_eq!(c.put_image_data(&red, 0, 0), Err(Error::InvalidData));
}

#[test]
fn png_round_trip() {
    let mut c = canvas(3, 2);
    c.set_fill_style(Color::rgba(200, 100, 50, 128));
    c.fill_rect(0.0, 0.0, 1.0, 1.0).unwrap();
    let file = c.to_png().unwrap();
    let decoder = png::Decoder::new(std::io::Cursor::new(file));
    let mut reader = decoder.read_info().unwrap();
    let mut buf = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut buf).unwrap();
    assert_eq!((info.width, info.height), (3, 2));
    assert_eq!(buf, c.pixels().unwrap());
}

#[test]
fn draw_image_at_its_own_size_matches_the_general_path() {
    let data: Vec<u8> = (0..6 * 5 * 4).map(|i| (i * 7 % 256) as u8).collect();
    let image = Image::from_rgba(6, 5, &data).unwrap();
    // A clip around everything takes the general path.
    let draw = |clip: bool| {
        let mut c = canvas(8, 8);
        c.set_fill_style(BLUE);
        c.fill_rect(0.0, 0.0, 8.0, 8.0).unwrap();
        if clip {
            c.rect(0.0, 0.0, 8.0, 8.0);
            c.clip(FillRule::NonZero).unwrap();
        }
        c.draw_image_cropped(&image, 1.0, 1.0, 4.0, 3.0, 3.0, 2.0, 4.0, 3.0)
            .unwrap();
        c.draw_image(&image, -2.0, 5.0).unwrap();
        c.pixels().unwrap()
    };
    assert_eq!(draw(false), draw(true));
}
