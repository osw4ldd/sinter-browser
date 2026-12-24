//! `Path2D` and the path building methods shared with the context's current path.
//!
//! Every method takes the matrix to apply as points are added: the identity for a
//! `Path2D`, the current transform for the context's path, as the standard asks. Arcs
//! become cubic curves first, which an affine transform keeps exact.

use std::f64::consts::{FRAC_PI_2, TAU};

use crate::geometry::{Pt, Transform, finite};
use crate::{Error, svg};

/// Segments beyond this are dropped, so that a page cannot grow a path without end.
const MAX_SEGMENTS: usize = 1_000_000;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Seg {
    Move(Pt),
    Line(Pt),
    Quad(Pt, Pt),
    Cubic(Pt, Pt, Pt),
    Close,
}

/// One corner of a `roundRect`: the two radii of its quarter ellipse.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Radius {
    /// Horizontal radius.
    pub x: f64,
    /// Vertical radius.
    pub y: f64,
}

impl Radius {
    /// A circular corner.
    #[must_use]
    pub const fn circle(r: f64) -> Self {
        Self { x: r, y: r }
    }
}

/// A list of subpaths (`Path2D`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Path {
    pub(crate) segs: Vec<Seg>,
    /// First point of the open subpath; `None` while there is no subpath.
    start: Option<Pt>,
    last: Pt,
}

impl Path {
    /// An empty path.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Parses SVG path data (`new Path2D("M…")`), keeping what precedes the first error.
    #[must_use]
    pub fn from_svg(data: &str) -> Self {
        svg::parse(data)
    }

    /// Whether the path has no subpath.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.segs.is_empty()
    }

    fn full(&self) -> bool {
        self.segs.len() >= MAX_SEGMENTS
    }

    fn raw_move(&mut self, p: Pt) {
        if self.full() || !finite(&[p.0, p.1]) {
            return;
        }
        // A subpath of one point draws nothing, so a new one may replace it.
        if let Some(Seg::Move(last)) = self.segs.last_mut() {
            *last = p;
        } else {
            self.segs.push(Seg::Move(p));
        }
        self.start = Some(p);
        self.last = p;
    }

    fn raw(&mut self, seg: Seg) {
        let (ok, end) = match seg {
            Seg::Line(p) => (finite(&[p.0, p.1]), p),
            Seg::Quad(c, p) => (finite(&[c.0, c.1, p.0, p.1]), p),
            Seg::Cubic(c, d, p) => (finite(&[c.0, c.1, d.0, d.1, p.0, p.1]), p),
            Seg::Move(_) | Seg::Close => return,
        };
        if ok && !self.full() {
            self.segs.push(seg);
            self.last = end;
        }
    }

    /// "Ensure there is a subpath" for the point `p`; returns whether it was just made.
    fn ensure(&mut self, p: Pt) -> bool {
        let none = self.start.is_none();
        if none {
            self.raw_move(p);
        }
        none
    }

    /// The last point as the caller sees it, under the matrix `m`.
    fn last_in(&self, m: &Transform) -> Option<Pt> {
        self.start?;
        Some(m.inverse()?.apply(self.last))
    }

    pub(crate) fn move_to_t(&mut self, m: &Transform, x: f64, y: f64) {
        if finite(&[x, y]) {
            self.raw_move(m.apply((x, y)));
        }
    }

    pub(crate) fn line_to_t(&mut self, m: &Transform, x: f64, y: f64) {
        if finite(&[x, y]) {
            let p = m.apply((x, y));
            if !self.ensure(p) {
                self.raw(Seg::Line(p));
            }
        }
    }

    pub(crate) fn quadratic_t(&mut self, m: &Transform, cpx: f64, cpy: f64, x: f64, y: f64) {
        if finite(&[cpx, cpy, x, y]) {
            let c = m.apply((cpx, cpy));
            self.ensure(c);
            self.raw(Seg::Quad(c, m.apply((x, y))));
        }
    }

    #[allow(clippy::too_many_arguments)] // the arguments of bezierCurveTo
    pub(crate) fn bezier_t(
        &mut self,
        m: &Transform,
        c1x: f64,
        c1y: f64,
        c2x: f64,
        c2y: f64,
        x: f64,
        y: f64,
    ) {
        if finite(&[c1x, c1y, c2x, c2y, x, y]) {
            let c1 = m.apply((c1x, c1y));
            self.ensure(c1);
            self.raw(Seg::Cubic(c1, m.apply((c2x, c2y)), m.apply((x, y))));
        }
    }

    pub(crate) fn close_t(&mut self) {
        let Some(start) = self.start else { return };
        if !self.full() {
            self.segs.push(Seg::Close);
            self.raw_move(start);
        }
    }

    /// Adds an elliptical arc of `sweep` radians, joined to the path by a line.
    #[allow(clippy::too_many_arguments)] // the arguments of ellipse
    fn elliptic(
        &mut self,
        m: &Transform,
        center: Pt,
        rx: f64,
        ry: f64,
        rotation: f64,
        start: f64,
        sweep: f64,
    ) {
        let (sin, cos) = rotation.sin_cos();
        let map = |u: f64, v: f64| {
            m.apply((
                center.0 + rx * u * cos - ry * v * sin,
                center.1 + rx * u * sin + ry * v * cos,
            ))
        };
        let (s0, c0) = start.sin_cos();
        let first = map(c0, s0);
        if !self.ensure(first) {
            self.raw(Seg::Line(first));
        }
        // A cubic is off by about 2.7e-4 of the radius over a quarter turn and the error
        // falls with the sixth power of the angle: big arcs get more pieces.
        let radius = rx.max(ry) * m.max_scale();
        let fineness = (radius * 2.7e-4 / 0.05).powf(1.0 / 6.0).clamp(1.0, 64.0);
        let n = (sweep.abs() / FRAC_PI_2 * fineness).ceil();
        if n.is_nan() || n < 1.0 {
            return;
        }
        let n = n.min(256.0) as usize;
        let step = sweep / n as f64;
        let k = 4.0 / 3.0 * (step / 4.0).tan();
        let mut a0 = start;
        for _ in 0..n {
            let a1 = a0 + step;
            let (s0, c0) = a0.sin_cos();
            let (s1, c1) = a1.sin_cos();
            self.raw(Seg::Cubic(
                map(c0 - k * s0, s0 + k * c0),
                map(c1 + k * s1, s1 - k * c1),
                map(c1, s1),
            ));
            a0 = a1;
        }
    }

    #[allow(clippy::too_many_arguments)] // the arguments of ellipse
    pub(crate) fn ellipse_t(
        &mut self,
        m: &Transform,
        x: f64,
        y: f64,
        rx: f64,
        ry: f64,
        rotation: f64,
        start: f64,
        end: f64,
        counterclockwise: bool,
    ) -> Result<(), Error> {
        if !finite(&[x, y, rx, ry, rotation, start, end]) {
            return Ok(());
        }
        if rx < 0.0 || ry < 0.0 {
            return Err(Error::IndexSize);
        }
        // A whole turn or more in the drawing direction is the whole circumference.
        let turn = if counterclockwise {
            start - end
        } else {
            end - start
        };
        let turn = if turn >= TAU {
            TAU
        } else {
            turn.rem_euclid(TAU)
        };
        let sweep = if counterclockwise { -turn } else { turn };
        self.elliptic(m, (x, y), rx, ry, rotation, start.rem_euclid(TAU), sweep);
        Ok(())
    }

    pub(crate) fn arc_to_t(
        &mut self,
        m: &Transform,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        radius: f64,
    ) -> Result<(), Error> {
        if !finite(&[x1, y1, x2, y2, radius]) {
            return Ok(());
        }
        self.ensure(m.apply((x1, y1)));
        if radius < 0.0 {
            return Err(Error::IndexSize);
        }
        let p0 = self.last_in(m);
        let Some(p0) = p0 else {
            self.line_to_t(m, x1, y1);
            return Ok(());
        };
        let (ux, uy) = (p0.0 - x1, p0.1 - y1);
        let (vx, vy) = (x2 - x1, y2 - y1);
        let (lu, lv) = (ux.hypot(uy), vx.hypot(vy));
        let (ux, uy, vx, vy) = (ux / lu, uy / lu, vx / lv, vy / lv);
        let cross = ux * vy - uy * vx;
        // Coincident or collinear points, or no radius: a straight line to the corner.
        if radius == 0.0 || lu == 0.0 || lv == 0.0 || cross.is_nan() || cross.abs() < 1e-9 {
            self.line_to_t(m, x1, y1);
            return Ok(());
        }
        let half = (ux * vx + uy * vy).clamp(-1.0, 1.0).acos() / 2.0;
        let along = radius / half.tan();
        let to_center = radius / half.sin();
        let (bx, by) = (ux + vx, uy + vy);
        let bl = bx.hypot(by);
        let center = (x1 + bx / bl * to_center, y1 + by / bl * to_center);
        let t0 = (x1 + ux * along, y1 + uy * along);
        let t1 = (x1 + vx * along, y1 + vy * along);
        let a0 = (t0.1 - center.1).atan2(t0.0 - center.0);
        let a1 = (t1.1 - center.1).atan2(t1.0 - center.0);
        // The shorter way round between the two tangent points.
        let mut sweep = (a1 - a0).rem_euclid(TAU);
        if sweep > TAU / 2.0 {
            sweep -= TAU;
        }
        self.elliptic(m, center, radius, radius, 0.0, a0, sweep);
        Ok(())
    }

    pub(crate) fn rect_t(&mut self, m: &Transform, x: f64, y: f64, w: f64, h: f64) {
        if !finite(&[x, y, w, h]) {
            return;
        }
        self.raw_move(m.apply((x, y)));
        for p in [(x + w, y), (x + w, y + h), (x, y + h)] {
            self.raw(Seg::Line(m.apply(p)));
        }
        self.close_t();
    }

    pub(crate) fn round_rect_t(
        &mut self,
        m: &Transform,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        radii: &[Radius],
    ) -> Result<(), Error> {
        if !finite(&[x, y, w, h]) || radii.iter().any(|r| !finite(&[r.x, r.y])) {
            return Ok(());
        }
        if radii.iter().any(|r| r.x < 0.0 || r.y < 0.0) {
            return Err(Error::Range);
        }
        // Upper left, upper right, lower right, lower left.
        let mut c = match *radii {
            [a] => [a; 4],
            [a, b] => [a, b, a, b],
            [a, b, d] => [a, b, d, b],
            [a, b, d, e] => [a, b, d, e],
            _ => return Err(Error::Range),
        };
        let (aw, ah) = (w.abs(), h.abs());
        let ratio = |side: f64, sum: f64| if sum > side { side / sum } else { 1.0 };
        let scale = ratio(aw, c[0].x + c[1].x)
            .min(ratio(aw, c[3].x + c[2].x))
            .min(ratio(ah, c[0].y + c[3].y))
            .min(ratio(ah, c[1].y + c[2].y));
        for r in &mut c {
            r.x *= scale;
            r.y *= scale;
        }
        // Built for a positive size; negative sizes mirror it, which also turns it round.
        let (sx, sy) = (1f64.copysign(w), 1f64.copysign(h));
        let local = Transform::new(sx, 0.0, 0.0, sy, x, y);
        let t = m.multiply(&local);
        self.raw_move(t.apply((c[0].x, 0.0)));
        let corners = [
            ((aw - c[1].x, c[1].y), c[1], -FRAC_PI_2),
            ((aw - c[2].x, ah - c[2].y), c[2], 0.0),
            ((c[3].x, ah - c[3].y), c[3], FRAC_PI_2),
            ((c[0].x, c[0].y), c[0], 2.0 * FRAC_PI_2),
        ];
        for (center, r, from) in corners {
            self.elliptic(&t, center, r.x, r.y, 0.0, from, FRAC_PI_2);
        }
        self.close_t();
        self.raw_move(m.apply((x, y)));
        Ok(())
    }

    pub(crate) fn add_path_t(&mut self, other: &Self, t: &Transform) {
        if !t.is_finite() {
            return;
        }
        for &seg in &other.segs {
            match seg {
                Seg::Move(p) => self.raw_move(t.apply(p)),
                Seg::Line(p) => self.raw(Seg::Line(t.apply(p))),
                Seg::Quad(c, p) => self.raw(Seg::Quad(t.apply(c), t.apply(p))),
                Seg::Cubic(c, d, p) => self.raw(Seg::Cubic(t.apply(c), t.apply(d), t.apply(p))),
                Seg::Close => self.close_t(),
            }
        }
    }

    pub(crate) fn transformed(&self, t: &Transform) -> Self {
        let mut out = Self::new();
        out.add_path_t(self, t);
        out
    }

    /// `moveTo`.
    pub fn move_to(&mut self, x: f64, y: f64) {
        self.move_to_t(&Transform::IDENTITY, x, y);
    }

    /// `lineTo`.
    pub fn line_to(&mut self, x: f64, y: f64) {
        self.line_to_t(&Transform::IDENTITY, x, y);
    }

    /// `quadraticCurveTo`.
    pub fn quadratic_curve_to(&mut self, cpx: f64, cpy: f64, x: f64, y: f64) {
        self.quadratic_t(&Transform::IDENTITY, cpx, cpy, x, y);
    }

    /// `bezierCurveTo`.
    pub fn bezier_curve_to(&mut self, c1x: f64, c1y: f64, c2x: f64, c2y: f64, x: f64, y: f64) {
        self.bezier_t(&Transform::IDENTITY, c1x, c1y, c2x, c2y, x, y);
    }

    /// `arc`.
    ///
    /// # Errors
    /// [`Error::IndexSize`] for a negative radius.
    pub fn arc(
        &mut self,
        x: f64,
        y: f64,
        r: f64,
        start: f64,
        end: f64,
        ccw: bool,
    ) -> Result<(), Error> {
        self.ellipse_t(&Transform::IDENTITY, x, y, r, r, 0.0, start, end, ccw)
    }

    /// `ellipse`.
    ///
    /// # Errors
    /// [`Error::IndexSize`] for a negative radius.
    #[allow(clippy::too_many_arguments)] // the arguments of ellipse
    pub fn ellipse(
        &mut self,
        x: f64,
        y: f64,
        rx: f64,
        ry: f64,
        rotation: f64,
        start: f64,
        end: f64,
        ccw: bool,
    ) -> Result<(), Error> {
        self.ellipse_t(
            &Transform::IDENTITY,
            x,
            y,
            rx,
            ry,
            rotation,
            start,
            end,
            ccw,
        )
    }

    /// `arcTo`.
    ///
    /// # Errors
    /// [`Error::IndexSize`] for a negative radius.
    pub fn arc_to(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, r: f64) -> Result<(), Error> {
        self.arc_to_t(&Transform::IDENTITY, x1, y1, x2, y2, r)
    }

    /// `rect`.
    pub fn rect(&mut self, x: f64, y: f64, w: f64, h: f64) {
        self.rect_t(&Transform::IDENTITY, x, y, w, h);
    }

    /// `roundRect`, with one to four corner radii in the order of CSS `border-radius`.
    ///
    /// # Errors
    /// [`Error::Range`] for a negative radius or a list of another length.
    pub fn round_rect(
        &mut self,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        radii: &[Radius],
    ) -> Result<(), Error> {
        self.round_rect_t(&Transform::IDENTITY, x, y, w, h, radii)
    }

    /// `closePath`.
    pub fn close_path(&mut self) {
        self.close_t();
    }

    /// `addPath`: appends `other` under `transform`.
    pub fn add_path(&mut self, other: &Self, transform: Transform) {
        self.add_path_t(other, &transform);
    }
}
