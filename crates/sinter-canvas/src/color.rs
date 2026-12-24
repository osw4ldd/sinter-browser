//! Colours and the premultiplied byte arithmetic used everywhere.

/// A colour with straight (not premultiplied) alpha. The binding parses CSS into this.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Color {
    /// Red.
    pub r: u8,
    /// Green.
    pub g: u8,
    /// Blue.
    pub b: u8,
    /// Alpha.
    pub a: u8,
}

impl Color {
    /// Opaque black, the initial fill and stroke style.
    pub const BLACK: Self = Self::rgba(0, 0, 0, 255);
    /// Transparent black, the initial shadow colour.
    pub const TRANSPARENT: Self = Self::rgba(0, 0, 0, 0);

    /// From straight components.
    #[must_use]
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub(crate) fn premultiplied(self) -> [u8; 4] {
        premultiply([self.r, self.g, self.b, self.a])
    }
}

/// `a * b / 255`, rounded.
pub(crate) fn mul255(a: u8, b: u8) -> u8 {
    let t = u32::from(a) * u32::from(b) + 128;
    ((t + (t >> 8)) >> 8) as u8
}

pub(crate) fn scale(p: [u8; 4], by: u8) -> [u8; 4] {
    if by == 255 {
        return p;
    }
    p.map(|c| mul255(c, by))
}

pub(crate) fn premultiply([r, g, b, a]: [u8; 4]) -> [u8; 4] {
    [mul255(r, a), mul255(g, a), mul255(b, a), a]
}

pub(crate) fn unpremultiply([r, g, b, a]: [u8; 4]) -> [u8; 4] {
    if a == 0 {
        return [0; 4];
    }
    let f = |c: u8| ((u32::from(c) * 255 + u32::from(a) / 2) / u32::from(a)).min(255) as u8;
    [f(r), f(g), f(b), a]
}
