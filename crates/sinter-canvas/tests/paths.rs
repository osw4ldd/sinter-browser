mod common;

use std::f64::consts::{FRAC_PI_2, PI, TAU};

use common::*;
use sinter_canvas::{Canvas, Error, FillRule, LineCap, LineJoin, Path, Radius, Transform};

/// Pixels with any paint, counted as area.
fn area(c: &Canvas) -> f64 {
    let data = c.premultiplied_pixels();
    data.chunks(4).map(|p| f64::from(p[3]) / 255.0).sum()
}

fn filled(build: impl FnOnce(&mut Canvas)) -> Canvas {
    let mut c = canvas(40, 40);
    build(&mut c);
    c.fill(FillRule::NonZero).unwrap();
    c
}

#[test]
fn move_line_close_fill() {
    let c = filled(|c| {
        c.move_to(10.0, 10.0);
        c.line_to(30.0, 10.0);
        c.line_to(30.0, 30.0);
        c.line_to(10.0, 30.0);
        c.close_path();
    });
    assert_eq!(px(&c, 10, 10), [0, 0, 0, 255]);
    assert_eq!(px(&c, 29, 29), [0, 0, 0, 255]);
    assert_eq!(px(&c, 30, 30), CLEAR);
    assert_eq!(px(&c, 9, 20), CLEAR);
    assert_eq!(area(&c), 400.0);
}

#[test]
fn line_to_without_subpath_only_moves() {
    let mut c = canvas(20, 20);
    c.set_line_width(4.0);
    c.line_to(5.0, 5.0);
    c.line_to(15.0, 5.0);
    c.stroke().unwrap();
    assert_eq!(alpha(&c, 10, 4), 255);
    assert_eq!(area(&c), 40.0);
}

#[test]
fn curves() {
    let c = filled(|c| {
        c.move_to(0.0, 40.0);
        c.quadratic_curve_to(20.0, -20.0, 40.0, 40.0);
    });
    // Area under a parabola: two thirds of base times height, the apex at y = 10.
    assert!((area(&c) - 800.0).abs() < 3.0, "{}", area(&c));
    let c = filled(|c| {
        c.move_to(0.0, 40.0);
        c.bezier_curve_to(0.0, 0.0, 40.0, 0.0, 40.0, 40.0);
    });
    // Area of this cubic over its chord: 0.6 * 40 * 40.
    assert!((area(&c) - 960.0).abs() < 3.0, "{}", area(&c));
}

#[test]
fn arcs_and_ellipses() {
    let c = filled(|c| c.arc(20.0, 20.0, 10.0, 0.0, TAU, false).unwrap());
    assert!((area(&c) - PI * 100.0).abs() < 4.0, "{}", area(&c));
    // Counterclockwise from 0 to a quarter turn is the other three quarters.
    let c = filled(|c| {
        c.move_to(20.0, 20.0);
        c.arc(20.0, 20.0, 10.0, 0.0, FRAC_PI_2, true).unwrap();
    });
    assert_eq!(alpha(&c, 25, 25), 0);
    assert_eq!(alpha(&c, 15, 15), 255);
    assert_eq!(alpha(&c, 25, 15), 255);
    let c = filled(|c| {
        c.ellipse(20.0, 20.0, 15.0, 5.0, FRAC_PI_2, 0.0, TAU, false)
            .unwrap();
    });
    assert_eq!(alpha(&c, 20, 32), 255);
    assert_eq!(alpha(&c, 30, 20), 0);
    let mut c = canvas(4, 4);
    assert_eq!(
        c.arc(0.0, 0.0, -1.0, 0.0, 1.0, false),
        Err(Error::IndexSize)
    );
    assert_eq!(c.arc(f64::NAN, 0.0, -1.0, 0.0, 1.0, false), Ok(()));
    assert_eq!(
        c.ellipse(0.0, 0.0, 1.0, -1.0, 0.0, 0.0, 1.0, false),
        Err(Error::IndexSize)
    );
}

#[test]
fn arc_to_rounds_a_corner() {
    let c = filled(|c| {
        c.move_to(0.0, 0.0);
        c.arc_to(40.0, 0.0, 40.0, 40.0, 20.0).unwrap();
        c.line_to(40.0, 40.0);
        c.line_to(0.0, 40.0);
    });
    // The square less the corner outside a quarter circle of radius 20.
    let expected = 1600.0 - (400.0 - PI * 100.0);
    assert!((area(&c) - expected).abs() < 3.0, "{}", area(&c));
    assert_eq!(alpha(&c, 39, 0), 0);
    let mut c = canvas(4, 4);
    c.move_to(0.0, 0.0);
    assert_eq!(c.arc_to(1.0, 0.0, 1.0, 1.0, -1.0), Err(Error::IndexSize));
}

#[test]
fn rect_and_round_rect() {
    let c = filled(|c| {
        c.rect(30.0, 30.0, -20.0, -20.0);
    });
    assert_eq!(area(&c), 400.0);
    let c = filled(|c| {
        c.round_rect(0.0, 0.0, 40.0, 40.0, &[Radius::circle(10.0)])
            .unwrap();
    });
    let expected = 1600.0 - (4.0 - PI) * 100.0;
    assert!((area(&c) - expected).abs() < 3.0, "{}", area(&c));
    assert_eq!(alpha(&c, 0, 0), 0);
    // A negative width mirrors: the upper left radius stays at the given corner.
    let c = filled(|c| {
        let radii = [Radius::circle(15.0), Radius::circle(0.0)];
        c.round_rect(40.0, 0.0, -40.0, 40.0, &radii[..]).unwrap();
    });
    assert_eq!(alpha(&c, 39, 0), 0);
    assert_eq!(alpha(&c, 0, 0), 255);
    // Radii larger than the side shrink together.
    let c = filled(|c| {
        c.round_rect(0.0, 0.0, 40.0, 40.0, &[Radius::circle(1000.0)])
            .unwrap();
    });
    assert!((area(&c) - PI * 400.0).abs() < 4.0);
    let mut c = canvas(4, 4);
    let bad = [Radius::circle(-1.0)];
    assert_eq!(c.round_rect(0.0, 0.0, 1.0, 1.0, &bad), Err(Error::Range));
    assert_eq!(c.round_rect(0.0, 0.0, 1.0, 1.0, &[]), Err(Error::Range));
}

#[test]
fn fill_rules() {
    let mut c = canvas(30, 30);
    c.rect(0.0, 0.0, 30.0, 30.0);
    c.rect(10.0, 10.0, 10.0, 10.0);
    c.fill(FillRule::NonZero).unwrap();
    assert_eq!(alpha(&c, 15, 15), 255);
    c.reset();
    c.rect(0.0, 0.0, 30.0, 30.0);
    c.rect(10.0, 10.0, 10.0, 10.0);
    c.fill(FillRule::EvenOdd).unwrap();
    assert_eq!(alpha(&c, 15, 15), 0);
    assert_eq!(alpha(&c, 5, 5), 255);
}

#[test]
fn points_are_transformed_when_added() {
    let mut c = canvas(40, 40);
    c.translate(10.0, 10.0);
    c.rect(0.0, 0.0, 5.0, 5.0);
    c.reset_transform();
    c.scale(100.0, 100.0);
    c.fill(FillRule::NonZero).unwrap();
    assert_eq!(alpha(&c, 12, 12), 255);
    assert_eq!(area(&c), 25.0);
    assert_eq!(
        c.state().transform,
        Transform::new(100.0, 0.0, 0.0, 100.0, 0.0, 0.0)
    );
}

#[test]
fn transforms_compose() {
    let mut c = canvas(40, 40);
    c.translate(20.0, 0.0);
    c.rotate(FRAC_PI_2);
    c.scale(2.0, 1.0);
    c.transform(Transform::new(1.0, 0.0, 0.0, 1.0, 1.0, 0.0));
    c.fill_rect(0.0, 0.0, 5.0, 10.0).unwrap();
    // x runs down from y = 2 to 12, y runs left from x = 20 to 10.
    assert_eq!(alpha(&c, 10, 2), 255);
    assert_eq!(alpha(&c, 19, 11), 255);
    assert_eq!(alpha(&c, 20, 2), 0);
    assert_eq!(alpha(&c, 15, 12), 0);
    c.set_transform(Transform::IDENTITY);
    c.scale(f64::INFINITY, 1.0);
    c.translate(f64::NAN, 1.0);
    assert_eq!(c.state().transform, Transform::IDENTITY);
}

#[test]
fn path2d_and_add_path() {
    let mut square = Path::new();
    square.rect(0.0, 0.0, 10.0, 10.0);
    let mut path = Path::new();
    path.add_path(&square, Transform::IDENTITY);
    path.add_path(&square, Transform::new(1.0, 0.0, 0.0, 1.0, 20.0, 0.0));
    let mut c = canvas(40, 40);
    c.translate(0.0, 5.0);
    c.fill_path(&path, FillRule::NonZero).unwrap();
    assert_eq!(area(&c), 200.0);
    assert_eq!(alpha(&c, 25, 7), 255);
    assert_eq!(alpha(&c, 15, 7), 0);
}

#[test]
fn svg_path_data() {
    let mut c = canvas(40, 40);
    let path = Path::from_svg("M10,10 h20 v20 H10z m2 2 l0 16 16 0 0-16z");
    c.fill_path(&path, FillRule::EvenOdd).unwrap();
    assert_eq!(area(&c), 400.0 - 256.0);
    // Arc flags may touch the next number.
    let path = Path::from_svg("M10 20a10 10 0 1120 0a10 10 0 11-20 0");
    let mut c = canvas(40, 40);
    c.fill_path(&path, FillRule::NonZero).unwrap();
    assert!((area(&c) - PI * 100.0).abs() < 4.0, "{}", area(&c));
    let smooth = Path::from_svg("M0 20C0 0 20 0 20 20S40 40 40 20M0 0Q5 5 10 0T20 0");
    assert!(!smooth.is_empty());
    // What precedes an error is kept.
    let path = Path::from_svg("M0 0H10V10H0Z M20 20 L junk");
    let mut c = canvas(40, 40);
    c.fill_path(&path, FillRule::NonZero).unwrap();
    assert_eq!(area(&c), 100.0);
    assert!(Path::from_svg("L 1 1").is_empty());
}

#[test]
fn stroke_width_and_caps() {
    let line = |cap| {
        let mut c = canvas(40, 40);
        c.set_line_width(10.0);
        c.set_line_cap(cap);
        c.move_to(10.0, 20.0);
        c.line_to(30.0, 20.0);
        c.stroke().unwrap();
        c
    };
    let c = line(LineCap::Butt);
    assert_eq!(area(&c), 200.0);
    assert_eq!(alpha(&c, 10, 15), 255);
    assert_eq!(alpha(&c, 9, 20), 0);
    let c = line(LineCap::Square);
    assert_eq!(area(&c), 300.0);
    let c = line(LineCap::Round);
    assert!((area(&c) - (200.0 + PI * 25.0)).abs() < 3.0, "{}", area(&c));
}

#[test]
fn joins_and_miter_limit() {
    let corner = |join, limit| {
        let mut c = canvas(40, 40);
        c.set_line_width(10.0);
        c.set_line_join(join);
        c.set_miter_limit(limit);
        c.move_to(5.0, 30.0);
        c.line_to(30.0, 30.0);
        c.line_to(30.0, 5.0);
        c.stroke().unwrap();
        c
    };
    assert_eq!(alpha(&corner(LineJoin::Miter, 10.0), 34, 34), 255);
    assert_eq!(alpha(&corner(LineJoin::Bevel, 10.0), 34, 34), 0);
    assert_eq!(alpha(&corner(LineJoin::Round, 10.0), 34, 34), 0);
    assert_eq!(alpha(&corner(LineJoin::Round, 10.0), 32, 32), 255);
    // A right angle has a miter ratio of 1.414.
    assert_eq!(alpha(&corner(LineJoin::Miter, 1.4), 34, 34), 0);
}

#[test]
fn pen_follows_the_transform() {
    let mut c = canvas(40, 40);
    c.move_to(20.0, 0.0);
    c.line_to(20.0, 40.0);
    c.scale(8.0, 1.0);
    c.stroke().unwrap();
    assert_eq!(area(&c), 8.0 * 40.0);
}

#[test]
fn dashes_and_offset() {
    let mut c = canvas(40, 10);
    c.set_line_width(2.0);
    c.set_line_dash(&[6.0, 4.0]);
    c.move_to(0.0, 5.0);
    c.line_to(40.0, 5.0);
    c.stroke().unwrap();
    for x in 0..40 {
        assert_eq!(alpha(&c, x, 4), if x % 10 < 6 { 255 } else { 0 }, "x {x}");
    }
    c.clear_rect(0.0, 0.0, 40.0, 10.0).unwrap();
    c.set_line_dash_offset(3.0);
    c.stroke().unwrap();
    for x in 0..40 {
        assert_eq!(
            alpha(&c, x, 4),
            if (x + 3) % 10 < 6 { 255 } else { 0 },
            "x {x}"
        );
    }
    c.set_line_dash(&[1.0, -1.0]);
    assert_eq!(*c.state().line_dash, [6.0, 4.0]);
    c.set_line_dash(&[1.0, 2.0, 3.0]);
    assert_eq!(*c.state().line_dash, [1.0, 2.0, 3.0, 1.0, 2.0, 3.0]);
}

#[test]
fn dots_from_empty_dashes() {
    let mut c = canvas(40, 10);
    c.set_line_width(4.0);
    c.set_line_cap(LineCap::Round);
    c.set_line_dash(&[0.0, 10.0]);
    c.move_to(5.0, 5.0);
    c.line_to(36.0, 5.0);
    c.stroke().unwrap();
    assert_eq!(alpha(&c, 15, 5), 255);
    assert_eq!(alpha(&c, 10, 5), 0);
}

#[test]
fn tiny_and_huge_dashed_lines_end() {
    let mut c = canvas(100, 100);
    for dash in [[1e-9, 1e-9], [0.1, 0.1], [1.0, 1e300]] {
        c.set_line_dash(&dash);
        c.begin_path();
        c.move_to(-1e12, 50.0);
        c.line_to(1e12, 50.0);
        c.stroke().unwrap();
    }
    assert!(alpha(&c, 50, 50) > 0);
}

#[test]
fn zero_length_subpaths_draw_nothing() {
    let mut c = canvas(20, 20);
    c.set_line_width(10.0);
    c.set_line_cap(LineCap::Round);
    c.move_to(10.0, 10.0);
    c.close_path();
    c.line_to(10.0, 10.0);
    c.stroke().unwrap();
    assert_eq!(area(&c), 0.0);
}

#[test]
fn point_in_path() {
    let mut c = canvas(10, 10);
    c.translate(100.0, 100.0);
    c.rect(0.0, 0.0, 10.0, 10.0);
    // The point is in canvas pixels, wherever the bitmap ends.
    assert!(c.is_point_in_path(105.0, 105.0, FillRule::NonZero));
    assert!(c.is_point_in_path(100.0, 105.0, FillRule::NonZero));
    assert!(!c.is_point_in_path(5.0, 5.0, FillRule::NonZero));
    assert!(!c.is_point_in_path(f64::NAN, 5.0, FillRule::NonZero));
    let mut path = Path::new();
    path.arc(0.0, 0.0, 10.0, 0.0, TAU, false).unwrap();
    assert!(c.is_point_in_path2d(&path, 109.0, 100.0, FillRule::NonZero));
    assert!(!c.is_point_in_path2d(&path, 108.0, 108.0, FillRule::NonZero));
}

#[test]
fn point_in_stroke() {
    let mut c = canvas(10, 10);
    c.set_line_width(10.0);
    c.move_to(0.0, 50.0);
    c.line_to(100.0, 50.0);
    assert!(c.is_point_in_stroke(50.0, 54.0));
    assert!(c.is_point_in_stroke(50.0, 55.0));
    assert!(!c.is_point_in_stroke(50.0, 56.0));
    c.set_line_dash(&[10.0, 10.0]);
    assert!(c.is_point_in_stroke(25.0, 50.0));
    assert!(!c.is_point_in_stroke(15.0, 50.0));
    let path = Path::from_svg("M0 0H100");
    assert!(c.is_point_in_stroke2d(&path, 5.0, 2.0));
}

#[test]
fn outlines_take_an_extra_transform() {
    let glyph = Path::from_svg("M0 0H1V1H0Z");
    let big = Transform::new(10.0, 0.0, 0.0, 10.0, 5.0, 5.0);
    let mut c = canvas(40, 40);
    c.fill_outline(&glyph, big, FillRule::NonZero).unwrap();
    assert_eq!(area(&c), 100.0);
    c.reset();
    c.set_line_width(2.0);
    c.stroke_outline(&glyph, big).unwrap();
    // The line width is not scaled with the glyph.
    assert_eq!(area(&c), 12.0 * 12.0 - 8.0 * 8.0);
}

#[test]
fn huge_shapes_are_cut_exactly() {
    let mut c = canvas(20, 20);
    c.move_to(-1e30, -1e30);
    c.line_to(1e30, 1e30);
    c.line_to(-1e30, 1e30);
    c.fill(FillRule::NonZero).unwrap();
    assert_eq!(alpha(&c, 2, 15), 255);
    assert_eq!(alpha(&c, 15, 2), 0);
    c.reset();
    c.arc(10.0, 1e7 + 10.0, 1e7, 0.0, TAU, false).unwrap();
    c.fill(FillRule::NonZero).unwrap();
    assert_eq!(alpha(&c, 10, 12), 255);
    assert_eq!(alpha(&c, 10, 8), 0);
}
