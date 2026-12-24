#![allow(dead_code)] // each test binary uses a part

use sinter_canvas::{Canvas, Color};

pub const RED: Color = Color::rgba(255, 0, 0, 255);
pub const GREEN: Color = Color::rgba(0, 255, 0, 255);
pub const BLUE: Color = Color::rgba(0, 0, 255, 255);
pub const WHITE: Color = Color::rgba(255, 255, 255, 255);
pub const CLEAR: [u8; 4] = [0; 4];

pub fn canvas(w: u32, h: u32) -> Canvas {
    Canvas::new(w, h).expect("canvas")
}

/// The straight RGBA of one pixel.
pub fn px(c: &Canvas, x: i32, y: i32) -> [u8; 4] {
    let d = c.get_image_data(x, y, 1, 1).expect("pixel").data;
    [d[0], d[1], d[2], d[3]]
}

pub fn alpha(c: &Canvas, x: i32, y: i32) -> u8 {
    px(c, x, y)[3]
}

pub fn near(a: [u8; 4], b: [u8; 4], tolerance: u8) -> bool {
    a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= tolerance)
}
