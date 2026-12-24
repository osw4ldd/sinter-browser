//! Flattening, clipping to the bitmap, coverage and hit testing.

use tiny_skia::{IntSize, Mask, PathBuilder};

use crate::geometry::{IRect, Pt, Transform, finite};
use crate::path::{Path, Seg};
use crate::{Error, alloc};

/// The fill rule of `fill`, `clip` and `isPointInPath`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FillRule {
    /// Inside where the winding number is not zero.
    #[default]
    NonZero,
    /// Inside where the winding number is odd.
    EvenOdd,
}

/// Flattened points per path; enough for any picture, small enough to stay quick.
const MAX_POINTS: usize = 500_000;
/// Points per curve.
const MAX_CURVE_POINTS: usize = 4096;
/// tiny-skia rasterises at most 8191 pixels at once.
const TILE: i32 = 4096;

/// One flattened subpath.
#[derive(Debug, Clone, Default)]
pub(crate) struct Poly {
    pub pts: Vec<Pt>,
    /// Whether a point is a vertex of the path, where the line join applies, and not
    /// one made by flattening a curve.
    pub corners: Vec<bool>,
    pub closed: bool,
}

impl Poly {
    fn push(&mut self, p: Pt, corner: bool) {
        // Zero-length segments are pruned, as the standard asks.
        if self.pts.last() == Some(&p) {
            if corner && let Some(c) = self.corners.last_mut() {
                *c = true;
            }
        } else {
            self.pts.push(p);
            self.corners.push(corner);
        }
    }
}

/// How curves are turned into lines.
pub(crate) struct Flatten {
    /// Allowed distance from the curve.
    pub tolerance: f64,
    /// Curves outside this box become their chords. Winding numbers inside stay the
    /// same. `None` keeps lengths right, which dashes need.
    pub window: Option<(Pt, Pt)>,
}

struct Curve<'a> {
    poly: &'a mut Poly,
    how: &'a Flatten,
    budget: usize,
}

impl Curve<'_> {
    fn cubic(&mut self, p: [Pt; 4], depth: u32) {
        let outside = self.how.window.is_some_and(|(min, max)| {
            p.iter().all(|q| q.0 < min.0)
                || p.iter().all(|q| q.0 > max.0)
                || p.iter().all(|q| q.1 < min.1)
                || p.iter().all(|q| q.1 > max.1)
        });
        // Distance of the control points from where a straight line would have them.
        let off = |c: Pt, t: f64| {
            (c.0 - (p[0].0 + (p[3].0 - p[0].0) * t))
                .abs()
                .max((c.1 - (p[0].1 + (p[3].1 - p[0].1) * t)).abs())
        };
        let error = off(p[1], 1.0 / 3.0).max(off(p[2], 2.0 / 3.0));
        if outside || depth >= 32 || self.budget == 0 || error <= self.how.tolerance {
            self.poly.push(p[3], false);
            self.budget = self.budget.saturating_sub(1);
            return;
        }
        let mid = |a: Pt, b: Pt| ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
        let (a, b, c) = (mid(p[0], p[1]), mid(p[1], p[2]), mid(p[2], p[3]));
        let (d, e) = (mid(a, b), mid(b, c));
        let m = mid(d, e);
        self.cubic([p[0], a, d, m], depth + 1);
        self.cubic([m, e, c, p[3]], depth + 1);
    }
}

/// Flattens a path into subpaths. Open subpaths of one point are dropped.
pub(crate) fn flatten(path: &Path, how: &Flatten) -> Vec<Poly> {
    let mut out = Vec::new();
    let mut poly = Poly::default();
    let mut points = 0;
    let mut finish = |poly: &mut Poly, points: &mut usize| {
        let mut p = std::mem::take(poly);
        if p.closed && p.pts.len() > 1 && p.pts.first() == p.pts.last() {
            p.pts.pop();
            p.corners.pop();
        }
        *points += p.pts.len();
        if p.pts.len() > 1 {
            out.push(p);
        }
    };
    for &seg in &path.segs {
        if points + poly.pts.len() >= MAX_POINTS {
            break;
        }
        let last = poly.pts.last().copied().unwrap_or_default();
        let budget = MAX_CURVE_POINTS.min(MAX_POINTS - points - poly.pts.len());
        match seg {
            Seg::Move(p) => {
                finish(&mut poly, &mut points);
                poly.push(p, true);
            }
            Seg::Line(p) => poly.push(p, true),
            Seg::Quad(c, p) => {
                let third = |a: Pt| {
                    (
                        a.0 + (c.0 - a.0) * (2.0 / 3.0),
                        a.1 + (c.1 - a.1) * (2.0 / 3.0),
                    )
                };
                Curve {
                    poly: &mut poly,
                    how,
                    budget,
                }
                .cubic([last, third(last), third(p), p], 0);
                if let Some(c) = poly.corners.last_mut() {
                    *c = true;
                }
            }
            Seg::Cubic(c, d, p) => {
                Curve {
                    poly: &mut poly,
                    how,
                    budget,
                }
                .cubic([last, c, d, p], 0);
                if let Some(c) = poly.corners.last_mut() {
                    *c = true;
                }
            }
            Seg::Close => poly.closed = true,
        }
    }
    finish(&mut poly, &mut points);
    out
}

/// Flattens a device space path for filling inside `bounds`.
pub(crate) fn fill_polys(path: &Path, bounds: IRect) -> Vec<Vec<Pt>> {
    let window = (
        (f64::from(bounds.x0) - 1.0, f64::from(bounds.y0) - 1.0),
        (f64::from(bounds.x1) + 1.0, f64::from(bounds.y1) + 1.0),
    );
    flatten(
        path,
        &Flatten {
            tolerance: 0.1,
            window: Some(window),
        },
    )
    .into_iter()
    .map(|p| p.pts)
    .collect()
}

/// The four corners of a rectangle under a transform.
pub(crate) fn quad(m: &Transform, x: f64, y: f64, w: f64, h: f64) -> Vec<Pt> {
    [(x, y), (x + w, y), (x + w, y + h), (x, y + h)]
        .into_iter()
        .map(|p| m.apply(p))
        .collect()
}

/// What is painted, in device space.
pub(crate) enum Shape {
    Polys(Vec<Vec<Pt>>, FillRule),
    /// A rectangle along the axes, whose coverage is computed exactly.
    Rect(Pt, Pt),
}

impl Shape {
    /// The shape of a rectangle under `m`.
    pub fn rect(m: &Transform, x: f64, y: f64, w: f64, h: f64) -> Self {
        let pts = quad(m, x, y, w, h);
        if m.keeps_axes() && pts.iter().all(|p| finite(&[p.0, p.1])) {
            let (a, b) = (pts[0], pts[2]);
            Self::Rect((a.0.min(b.0), a.1.min(b.1)), (a.0.max(b.0), a.1.max(b.1)))
        } else {
            Self::Polys(vec![pts], FillRule::NonZero)
        }
    }

    pub fn translate(&mut self, dx: f64, dy: f64) {
        match self {
            Self::Polys(polys, _) => {
                for p in polys.iter_mut().flatten() {
                    *p = (p.0 + dx, p.1 + dy);
                }
            }
            Self::Rect(a, b) => {
                *a = (a.0 + dx, a.1 + dy);
                *b = (b.0 + dx, b.1 + dy);
            }
        }
    }

    /// The pixels the shape may touch, no further than `limit`.
    pub fn bounds(&self, limit: IRect) -> IRect {
        match self {
            Self::Rect(a, b) => IRect::around(*a, *b, &limit),
            Self::Polys(polys, _) => {
                let mut min = (f64::INFINITY, f64::INFINITY);
                let mut max = (f64::NEG_INFINITY, f64::NEG_INFINITY);
                for p in polys.iter().flatten() {
                    min = (min.0.min(p.0), min.1.min(p.1));
                    max = (max.0.max(p.0), max.1.max(p.1));
                }
                if min.0 > max.0 || min.1 > max.1 {
                    IRect::EMPTY
                } else {
                    IRect::around(min, max, &limit)
                }
            }
        }
    }

    /// Antialiased coverage inside `limit`.
    pub fn coverage(&self, limit: IRect) -> Result<Coverage, Error> {
        let rect = self.bounds(limit);
        let mut data = alloc(rect.area())?;
        if !rect.is_empty() {
            match self {
                Self::Rect(a, b) => rect_coverage(*a, *b, rect, &mut data),
                Self::Polys(polys, rule) => polys_coverage(polys, *rule, rect, &mut data)?,
            }
        }
        Ok(Coverage { rect, data })
    }
}

/// Coverage bytes of a pixel rectangle; zero outside it.
#[derive(Debug)]
pub(crate) struct Coverage {
    pub rect: IRect,
    pub data: Vec<u8>,
}

impl Coverage {
    /// The row `y` between `x0` and `x1`, if it lies wholly inside.
    pub fn row(&self, y: i32) -> Option<&[u8]> {
        if y < self.rect.y0 || y >= self.rect.y1 {
            return None;
        }
        let w = self.rect.width();
        let from = (y - self.rect.y0) as usize * w;
        self.data.get(from..from + w)
    }

    pub fn at(&self, x: i32, y: i32) -> u8 {
        if !self.rect.contains(x, y) {
            return 0;
        }
        self.row(y).map_or(0, |r| r[(x - self.rect.x0) as usize])
    }
}

fn rect_coverage(a: Pt, b: Pt, rect: IRect, data: &mut [u8]) {
    let overlap = |from: f64, to: f64, i: i32| {
        (to.min(f64::from(i) + 1.0) - from.max(f64::from(i))).clamp(0.0, 1.0)
    };
    let columns: Vec<f64> = (rect.x0..rect.x1).map(|x| overlap(a.0, b.0, x)).collect();
    for (row, y) in data.chunks_exact_mut(rect.width()).zip(rect.y0..) {
        let oy = overlap(a.1, b.1, y);
        for (v, ox) in row.iter_mut().zip(&columns) {
            *v = (ox * oy * 255.0 + 0.5) as u8;
        }
    }
}

/// Sutherland–Hodgman against one side of the window. It keeps the winding numbers of
/// every point on the inner side.
fn clip_side(input: &[Pt], out: &mut Vec<Pt>, axis: usize, limit: f64, keep_above: bool) {
    out.clear();
    let get = |p: Pt| if axis == 0 { p.0 } else { p.1 };
    let inside = |p: Pt| {
        if keep_above {
            get(p) >= limit
        } else {
            get(p) <= limit
        }
    };
    let Some(mut a) = input.last().copied() else {
        return;
    };
    for &b in input {
        if inside(a) != inside(b) {
            let t = ((limit - get(a)) / (get(b) - get(a))).clamp(0.0, 1.0);
            let other = |u: f64, v: f64| u * (1.0 - t) + v * t;
            out.push(if axis == 0 {
                (limit, other(a.1, b.1))
            } else {
                (other(a.0, b.0), limit)
            });
        }
        if inside(b) {
            out.push(b);
        }
        a = b;
    }
}

fn polys_coverage(
    polys: &[Vec<Pt>],
    rule: FillRule,
    rect: IRect,
    data: &mut [u8],
) -> Result<(), Error> {
    let rule = match rule {
        FillRule::NonZero => tiny_skia::FillRule::Winding,
        FillRule::EvenOdd => tiny_skia::FillRule::EvenOdd,
    };
    let (mut a, mut b) = (Vec::new(), Vec::new());
    let mut top = rect.y0;
    while top < rect.y1 {
        let height = TILE.min(rect.y1 - top);
        let mut left = rect.x0;
        while left < rect.x1 {
            let width = TILE.min(rect.x1 - left);
            let (ox, oy) = (f64::from(left), f64::from(top));
            let mut builder = PathBuilder::new();
            for poly in polys {
                clip_side(poly, &mut a, 0, ox - 1.0, true);
                clip_side(&a, &mut b, 0, ox + f64::from(width) + 1.0, false);
                clip_side(&b, &mut a, 1, oy - 1.0, true);
                clip_side(&a, &mut b, 1, oy + f64::from(height) + 1.0, false);
                if b.len() < 3 {
                    continue;
                }
                let local = |p: &Pt| ((p.0 - ox) as f32, (p.1 - oy) as f32);
                let (x, y) = local(&b[0]);
                builder.move_to(x, y);
                for p in &b[1..] {
                    let (x, y) = local(p);
                    builder.line_to(x, y);
                }
                builder.close();
            }
            if let Some(path) = builder.finish() {
                let size =
                    IntSize::from_wh(width as u32, height as u32).ok_or(Error::InvalidData)?;
                let mut mask = Mask::from_vec(alloc(width as usize * height as usize)?, size)
                    .ok_or(Error::InvalidData)?;
                mask.fill_path(&path, rule, true, tiny_skia::Transform::identity());
                let stride = rect.width();
                for (i, row) in mask.data().chunks_exact(width as usize).enumerate() {
                    let from = ((top - rect.y0) as usize + i) * stride + (left - rect.x0) as usize;
                    data[from..from + width as usize].copy_from_slice(row);
                }
            }
            left += width;
        }
        top += height;
    }
    Ok(())
}

/// Whether `p` is inside the polygons or on their outline.
pub(crate) fn contains<'a>(
    polys: impl IntoIterator<Item = &'a [Pt]>,
    p: Pt,
    rule: FillRule,
) -> bool {
    let mut winding = 0i64;
    for poly in polys {
        let Some(mut a) = poly.last().copied() else {
            continue;
        };
        for &b in poly {
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let len = dx.hypot(dy);
            let cross = dx * (p.1 - a.1) - dy * (p.0 - a.0);
            if len > 0.0 && (cross / len).abs() < 1e-7 {
                let along = (dx * (p.0 - a.0) + dy * (p.1 - a.1)) / len;
                if along >= -1e-7 && along <= len + 1e-7 {
                    return true;
                }
            }
            if a.1 <= p.1 && b.1 > p.1 && cross > 0.0 {
                winding += 1;
            } else if b.1 <= p.1 && a.1 > p.1 && cross < 0.0 {
                winding -= 1;
            }
            a = b;
        }
    }
    match rule {
        FillRule::NonZero => winding != 0,
        FillRule::EvenOdd => winding % 2 != 0,
    }
}
