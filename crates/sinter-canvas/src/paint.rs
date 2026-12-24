//! Fill and stroke styles: colours, gradients, patterns, and the sampling of them.

use std::f64::consts::TAU;
use std::sync::{Arc, Mutex, PoisonError};

use crate::Error;
use crate::color::{Color, premultiply};
use crate::geometry::{Transform, finite};
use crate::image::Image;

/// Colour stops per gradient.
const MAX_STOPS: usize = 10_000;

#[derive(Debug, Clone, Copy)]
struct Stop {
    offset: f64,
    color: Color,
}

/// The geometry of a gradient.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Kind {
    Linear {
        x0: f64,
        y0: f64,
        x1: f64,
        y1: f64,
    },
    Radial {
        x0: f64,
        y0: f64,
        r0: f64,
        x1: f64,
        y1: f64,
        r1: f64,
    },
    Conic {
        start: f64,
        x: f64,
        y: f64,
    },
}

/// `CanvasGradient`. Clones share their colour stops, as the page's object does with the
/// styles it was assigned to.
#[derive(Debug, Clone)]
pub struct Gradient {
    kind: Kind,
    stops: Arc<Mutex<Vec<Stop>>>,
}

impl Gradient {
    fn new(kind: Kind) -> Self {
        Self {
            kind,
            stops: Arc::default(),
        }
    }

    /// `createLinearGradient`. `None` for a non-finite argument (the binding throws
    /// `TypeError`).
    #[must_use]
    pub fn linear(x0: f64, y0: f64, x1: f64, y1: f64) -> Option<Self> {
        finite(&[x0, y0, x1, y1]).then(|| Self::new(Kind::Linear { x0, y0, x1, y1 }))
    }

    /// `createRadialGradient`: between two circles.
    ///
    /// # Errors
    /// [`Error::IndexSize`] for a negative radius, [`Error::Range`] for a non-finite
    /// argument (`TypeError` in a page).
    pub fn radial(x0: f64, y0: f64, r0: f64, x1: f64, y1: f64, r1: f64) -> Result<Self, Error> {
        if !finite(&[x0, y0, r0, x1, y1, r1]) {
            return Err(Error::Range);
        }
        if r0 < 0.0 || r1 < 0.0 {
            return Err(Error::IndexSize);
        }
        Ok(Self::new(Kind::Radial {
            x0,
            y0,
            r0,
            x1,
            y1,
            r1,
        }))
    }

    /// `createConicGradient`: `start` is in radians, clockwise from the positive x axis.
    #[must_use]
    pub fn conic(start: f64, x: f64, y: f64) -> Option<Self> {
        finite(&[start, x, y]).then(|| Self::new(Kind::Conic { start, x, y }))
    }

    /// `addColorStop`. Stops at one offset keep the order they were added in.
    ///
    /// # Errors
    /// [`Error::IndexSize`] for an offset outside 0..1.
    pub fn add_color_stop(&self, offset: f64, color: Color) -> Result<(), Error> {
        if !(0.0..=1.0).contains(&offset) {
            return Err(Error::IndexSize);
        }
        let mut stops = self.stops.lock().unwrap_or_else(PoisonError::into_inner);
        if stops.len() < MAX_STOPS {
            let at = stops.partition_point(|s| s.offset <= offset);
            stops.insert(at, Stop { offset, color });
        }
        Ok(())
    }
}

/// How a pattern repeats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Repetition {
    /// `repeat`.
    #[default]
    Repeat,
    /// `repeat-x`.
    RepeatX,
    /// `repeat-y`.
    RepeatY,
    /// `no-repeat`.
    NoRepeat,
}

impl Repetition {
    /// Parses the argument of `createPattern`; anything else is a `SyntaxError`.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "" | "repeat" => Some(Self::Repeat),
            "repeat-x" => Some(Self::RepeatX),
            "repeat-y" => Some(Self::RepeatY),
            "no-repeat" => Some(Self::NoRepeat),
            _ => None,
        }
    }
}

/// `CanvasPattern`. Clones share their transform.
#[derive(Debug, Clone)]
pub struct Pattern {
    image: Image,
    repetition: Repetition,
    transform: Arc<Mutex<Transform>>,
}

impl Pattern {
    /// `createPattern`.
    #[must_use]
    pub fn new(image: Image, repetition: Repetition) -> Self {
        Self {
            image,
            repetition,
            transform: Arc::default(),
        }
    }

    /// `setTransform`; a non-finite matrix is ignored.
    pub fn set_transform(&self, t: Transform) {
        if t.is_finite() {
            *self
                .transform
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = t;
        }
    }
}

/// A value of `fillStyle` or `strokeStyle`.
#[derive(Debug, Clone)]
pub enum Style {
    /// A CSS colour.
    Color(Color),
    /// A gradient.
    Gradient(Gradient),
    /// A pattern.
    Pattern(Pattern),
}

impl Default for Style {
    fn default() -> Self {
        Self::Color(Color::BLACK)
    }
}

impl From<Color> for Style {
    fn from(c: Color) -> Self {
        Self::Color(c)
    }
}

/// An image read at any position.
pub(crate) struct Texture {
    pub image: Image,
    /// Device pixels to image pixels.
    pub map: Transform,
    /// The part that may be read, `(x0, y0, x1, y1)` in image pixels, not repeated axes.
    pub crop: (f64, f64, f64, f64),
    pub repeat: (bool, bool),
    /// Whether positions outside the crop are transparent (patterns) or take the edge
    /// pixel (`drawImage`).
    pub decal: bool,
    pub smooth: bool,
}

impl Texture {
    fn fetch(&self, x: f64, y: f64) -> [u8; 4] {
        let axis = |v: f64, lo: f64, hi: f64, size: u32, repeat: bool| {
            if repeat {
                return Some(v.rem_euclid(f64::from(size)) as u32);
            }
            let (first, last) = (lo.floor(), (hi.ceil() - 1.0).max(lo.floor()));
            if self.decal && (v < first || v > last) {
                return None;
            }
            Some((v.clamp(first, last) as u32).min(size - 1))
        };
        let (x0, y0, x1, y1) = self.crop;
        match (
            axis(x, x0, x1, self.image.width, self.repeat.0),
            axis(y, y0, y1, self.image.height, self.repeat.1),
        ) {
            (Some(x), Some(y)) => self.image.texel(x.min(self.image.width - 1), y),
            _ => [0; 4],
        }
    }

    /// For an image drawn at its own size on whole pixels: where in the image the
    /// canvas pixel (0, 0) is, and the columns and rows that may be read.
    pub fn whole_pixels(&self) -> Option<(i64, i64, [i64; 4])> {
        let m = self.map;
        let (x0, y0, x1, y1) = self.crop;
        let values = [m.e, m.f, x0, y0, x1, y1];
        let plain = (m.a, m.b, m.c, m.d) == (1.0, 0.0, 0.0, 1.0)
            && self.repeat == (false, false)
            && !self.decal
            && values.iter().all(|v| v.fract() == 0.0 && v.abs() < 1e12);
        plain.then(|| {
            let crop = [x0 as i64, y0 as i64, x1 as i64, y1 as i64];
            (m.e as i64, m.f as i64, crop)
        })
    }

    fn sample(&self, px: f64, py: f64) -> [u8; 4] {
        let (u, v) = self.map.apply((px, py));
        if !u.is_finite() || !v.is_finite() || self.image.width == 0 || self.image.height == 0 {
            return [0; 4];
        }
        if !self.smooth {
            return self.fetch(u.floor(), v.floor());
        }
        // Bilinear between the four nearest pixel centres.
        let (u, v) = (u - 0.5, v - 0.5);
        let (x, y) = (u.floor(), v.floor());
        let (fx, fy) = (
            ((u - x) * 256.0 + 0.5) as u32,
            ((v - y) * 256.0 + 0.5) as u32,
        );
        if fx == 0 && fy == 0 {
            return self.fetch(x, y);
        }
        let (x0, y0, x1, y1) = self.crop;
        // Away from the edges, which is nearly everywhere, the four are read directly.
        let p = if x >= x0.ceil() && x + 2.0 <= x1 && y >= y0.ceil() && y + 2.0 <= y1 {
            let (x, y) = (x as u32, y as u32);
            [
                self.image.texel(x, y),
                self.image.texel(x + 1, y),
                self.image.texel(x, y + 1),
                self.image.texel(x + 1, y + 1),
            ]
        } else {
            [
                self.fetch(x, y),
                self.fetch(x + 1.0, y),
                self.fetch(x, y + 1.0),
                self.fetch(x + 1.0, y + 1.0),
            ]
        };
        std::array::from_fn(|i| {
            let top = u32::from(p[0][i]) * (256 - fx) + u32::from(p[1][i]) * fx;
            let bottom = u32::from(p[2][i]) * (256 - fx) + u32::from(p[3][i]) * fx;
            ((top * (256 - fy) + bottom * fy + 32_768) >> 16) as u8
        })
    }
}

/// A style ready to be read per pixel.
pub(crate) enum Sampler {
    Solid([u8; 4]),
    Gradient {
        kind: Kind,
        stops: Vec<(f64, [f64; 4])>,
        /// Device pixels to the user space of the gradient.
        map: Transform,
    },
    Texture(Box<Texture>),
}

impl Sampler {
    /// `None` when the style paints nothing at all.
    pub fn new(style: &Style, ctm: &Transform, smooth: bool) -> Option<Self> {
        Some(match style {
            Style::Color(c) => Self::Solid(c.premultiplied()),
            Style::Gradient(g) => {
                match g.kind {
                    Kind::Linear { x0, y0, x1, y1 } if x0 == x1 && y0 == y1 => return None,
                    Kind::Radial {
                        x0,
                        y0,
                        r0,
                        x1,
                        y1,
                        r1,
                    } if x0 == x1 && y0 == y1 && r0 == r1 => return None,
                    _ => {}
                }
                let stops: Vec<_> = g
                    .stops
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .iter()
                    .map(|s| {
                        let c = [s.color.r, s.color.g, s.color.b, s.color.a];
                        (s.offset, c.map(f64::from))
                    })
                    .collect();
                // No stops is transparent black, which some operators still paint.
                if stops.is_empty() {
                    return Some(Self::Solid([0; 4]));
                }
                Self::Gradient {
                    kind: g.kind,
                    stops,
                    map: ctm.inverse()?,
                }
            }
            Style::Pattern(p) => {
                let pattern = *p.transform.lock().unwrap_or_else(PoisonError::into_inner);
                let map = ctm.multiply(&pattern).inverse()?;
                let (w, h) = (f64::from(p.image.width), f64::from(p.image.height));
                Self::Texture(Box::new(Texture {
                    image: p.image.clone(),
                    map,
                    crop: (0.0, 0.0, w, h),
                    repeat: (
                        matches!(p.repetition, Repetition::Repeat | Repetition::RepeatX),
                        matches!(p.repetition, Repetition::Repeat | Repetition::RepeatY),
                    ),
                    decal: true,
                    smooth,
                }))
            }
        })
    }

    /// The premultiplied colour at a device position (a pixel's centre).
    pub fn sample(&self, x: f64, y: f64) -> [u8; 4] {
        match self {
            Self::Solid(c) => *c,
            Self::Texture(t) => t.sample(x, y),
            Self::Gradient { kind, stops, map } => {
                let p = map.apply((x, y));
                match offset_at(*kind, p) {
                    Some(t) => color_at(stops, t),
                    None => [0; 4],
                }
            }
        }
    }
}

/// The gradient offset of a point, `None` where nothing is painted.
fn offset_at(kind: Kind, (x, y): (f64, f64)) -> Option<f64> {
    let t = match kind {
        Kind::Linear { x0, y0, x1, y1 } => {
            let (dx, dy) = (x1 - x0, y1 - y0);
            ((x - x0) * dx + (y - y0) * dy) / (dx * dx + dy * dy)
        }
        Kind::Radial {
            x0,
            y0,
            r0,
            x1,
            y1,
            r1,
        } => {
            // The largest t with |p - c(t)| = r(t) and r(t) > 0.
            let (ex, ey, er) = (x1 - x0, y1 - y0, r1 - r0);
            let (px, py) = (x - x0, y - y0);
            let a = ex * ex + ey * ey - er * er;
            let b = px * ex + py * ey + r0 * er;
            let c = px * px + py * py - r0 * r0;
            let real = |t: f64| t.is_finite() && r0 + t * er > 0.0;
            if a.abs() <= 1e-12 * (ex * ex + ey * ey + er * er) {
                let t = c / (2.0 * b);
                return real(t).then_some(t);
            }
            let disc = b * b - a * c;
            if disc < 0.0 {
                return None;
            }
            let root = disc.sqrt();
            let (u, v) = ((b + root) / a, (b - root) / a);
            let (high, low) = (u.max(v), u.min(v));
            return if real(high) {
                Some(high)
            } else {
                real(low).then_some(low)
            };
        }
        Kind::Conic {
            start,
            x: cx,
            y: cy,
        } => ((y - cy).atan2(x - cx) - start).rem_euclid(TAU) / TAU,
    };
    t.is_finite().then_some(t)
}

/// Stops are interpolated without premultiplying, as the standard says.
fn color_at(stops: &[(f64, [f64; 4])], t: f64) -> [u8; 4] {
    let next = stops.partition_point(|s| s.0 <= t);
    let c = if next == 0 {
        stops[0].1
    } else if next == stops.len() {
        stops[next - 1].1
    } else {
        let (a, b) = (stops[next - 1], stops[next]);
        let f = (t - a.0) / (b.0 - a.0);
        std::array::from_fn(|i| a.1[i] + (b.1[i] - a.1[i]) * f)
    };
    premultiply(c.map(|v| (v + 0.5) as u8))
}
