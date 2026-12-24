//! Dashing and the outline of a stroke, as polygons that are filled with the nonzero rule.
//!
//! Everything happens in the user space of the pen; the caller maps the polygons to the
//! device. tiny-skia's stroker is not used: it works in `f32` on unclipped paths, gives up
//! on long dashed lines and offers no outline for `isPointInStroke`.

use std::f64::consts::{PI, TAU};

use crate::geometry::Pt;
use crate::raster::Poly;
use crate::state::{LineCap, LineJoin};

/// Dashes drawn by one stroke; the rest of a longer one is drawn solid.
const MAX_DASHES: usize = 100_000;
/// Points of one outline (32 MB). Round parts multiply the path's points; what does not
/// fit is left undrawn.
const MAX_OUTLINE_POINTS: usize = 2_000_000;

pub(crate) struct Pen<'a> {
    pub width: f64,
    pub cap: LineCap,
    pub join: LineJoin,
    pub miter_limit: f64,
    pub dash: &'a [f64],
    pub dash_offset: f64,
    /// Device pixels per user unit, for the fineness of round parts and dashes.
    pub scale: f64,
    /// Nothing outside this user space box can be seen.
    pub window: (Pt, Pt),
}

/// A dash, or a whole subpath. A dash of no length keeps its direction for the caps.
struct Run {
    poly: Poly,
    dir: Pt,
}

fn unit(a: Pt, b: Pt) -> Option<(Pt, f64)> {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len = dx.hypot(dy);
    (len > 0.0 && len.is_finite()).then(|| ((dx / len, dy / len), len))
}

/// The part of the segment `a + t·d`, `0 <= t <= len`, inside the window.
fn visible(a: Pt, d: Pt, len: f64, (min, max): (Pt, Pt)) -> Option<(f64, f64)> {
    let (mut t0, mut t1) = (0.0f64, len);
    for (from, dir, lo, hi) in [(a.0, d.0, min.0, max.0), (a.1, d.1, min.1, max.1)] {
        if dir == 0.0 {
            if from < lo || from > hi {
                return None;
            }
        } else {
            let (u, v) = ((lo - from) / dir, (hi - from) / dir);
            t0 = t0.max(u.min(v));
            t1 = t1.min(u.max(v));
        }
    }
    (t0 <= t1).then_some((t0, t1))
}

/// Splits subpaths into the "on" parts of the dash pattern.
fn dash(poly: &Poly, pen: &Pen<'_>, period: f64, count: &mut usize, out: &mut Vec<Run>) {
    let n = poly.pts.len();
    let segments = if poly.closed { n } else { n - 1 };
    let first_run = out.len();
    // Position in the pattern at the start of the current segment.
    let mut phase = pen.dash_offset.rem_euclid(period);
    let mut run: Option<Run> = None;
    let mut starts_on = false;
    let mut ends_on = false;
    for s in 0..segments {
        let (a, b) = (poly.pts[s], poly.pts[(s + 1) % n]);
        let Some((d, len)) = unit(a, b) else { continue };
        let at = |t: f64| (a.0 + d.0 * t, a.1 + d.1 * t);
        let seen = visible(a, d, len, pen.window);
        let advance = (phase + len.rem_euclid(period)).rem_euclid(period);
        let Some((t0, t1)) = seen else {
            out.extend(run.take());
            phase = advance;
            continue;
        };
        if t0 > 0.0 {
            out.extend(run.take());
        }
        // Find the pattern entry at `t0`.
        let mut rest = (phase + t0.rem_euclid(period)).rem_euclid(period);
        let mut index = 0;
        while rest >= pen.dash[index] && !(pen.dash[index] == 0.0 && rest == 0.0) {
            rest -= pen.dash[index];
            index += 1;
            if index == pen.dash.len() {
                index = 0;
                break;
            }
        }
        let mut remaining = (pen.dash[index] - rest).max(0.0);
        let mut t = t0;
        loop {
            let on = index % 2 == 0;
            let end = (t + remaining).min(t1);
            if on {
                if *count >= MAX_DASHES {
                    break;
                }
                let r = run.get_or_insert_with(|| {
                    *count += 1;
                    starts_on |= s == 0 && t == 0.0;
                    let mut poly = Poly::default();
                    poly.pts.push(at(t));
                    poly.corners.push(true);
                    Run { poly, dir: d }
                });
                if r.poly.pts.last() != Some(&at(end)) {
                    r.poly.pts.push(at(end));
                    r.poly.corners.push(end >= len && poly.corners[(s + 1) % n]);
                }
            }
            if t + remaining > t1 {
                ends_on = on && s + 1 == segments && t1 >= len;
                break;
            }
            // The entry is used up.
            t = end;
            if on {
                out.extend(run.take());
            }
            index = (index + 1) % pen.dash.len();
            remaining = pen.dash[index];
            if *count >= MAX_DASHES {
                break;
            }
        }
        if *count >= MAX_DASHES {
            // Out of budget: the rest of this segment stays solid.
            let mut poly = Poly::default();
            poly.pts.extend([at(t), at(t1)]);
            poly.corners.extend([true, true]);
            out.push(Run { poly, dir: d });
        }
        if t1 < len {
            out.extend(run.take());
        }
        phase = advance;
    }
    let last_open = run.is_some();
    out.extend(run.take());
    // A closed subpath that is on at both ends has one dash across its start.
    if poly.closed && starts_on && ends_on && last_open && out.len() > first_run + 1 {
        let head = out.remove(first_run);
        if let Some(tail) = out.last_mut() {
            tail.poly.pts.extend_from_slice(&head.poly.pts[1..]);
            tail.poly.corners.extend_from_slice(&head.poly.corners[1..]);
        }
    }
}

struct Outline<'a> {
    pen: &'a Pen<'a>,
    half: f64,
    out: Vec<Vec<Pt>>,
    points: usize,
}

impl Outline<'_> {
    fn seen(&self, pts: &[Pt]) -> bool {
        let (min, max) = self.pen.window;
        !(pts.iter().all(|p| p.0 < min.0)
            || pts.iter().all(|p| p.0 > max.0)
            || pts.iter().all(|p| p.1 < min.1)
            || pts.iter().all(|p| p.1 > max.1))
    }

    fn full(&self) -> bool {
        self.points >= MAX_OUTLINE_POINTS
    }

    /// Adds a polygon with positive area, so that overlaps only add up.
    fn push(&mut self, mut pts: Vec<Pt>) {
        if self.full() || !self.seen(&pts) {
            return;
        }
        let o = pts[0];
        let area: f64 = pts
            .windows(2)
            .map(|w| (w[0].0 - o.0) * (w[1].1 - o.1) - (w[1].0 - o.0) * (w[0].1 - o.1))
            .sum();
        if area < 0.0 {
            pts.reverse();
        }
        self.points += pts.len();
        self.out.push(pts);
    }

    /// Points of the circle round `c` from angle `from` over `sweep`.
    fn arc(&self, pts: &mut Vec<Pt>, c: Pt, from: f64, sweep: f64) {
        let radius = self.half * self.pen.scale;
        // Chords within a tenth of a pixel of the circle.
        let step = 2.0 * (1.0 - 0.1 / radius.max(0.2)).acos();
        let n = (sweep.abs() / step).ceil().clamp(1.0, 256.0) as usize;
        for i in 0..=n {
            let (s, cos) = (from + sweep * i as f64 / n as f64).sin_cos();
            pts.push((c.0 + cos * self.half, c.1 + s * self.half));
        }
    }

    /// The end of a line at `p`, pointing in `d`.
    fn cap(&mut self, p: Pt, d: Pt) {
        let h = self.half;
        let n = (-d.1 * h, d.0 * h);
        match self.pen.cap {
            LineCap::Butt => {}
            LineCap::Square => {
                let e = (d.0 * h, d.1 * h);
                self.push(vec![
                    (p.0 + n.0, p.1 + n.1),
                    (p.0 + n.0 + e.0, p.1 + n.1 + e.1),
                    (p.0 - n.0 + e.0, p.1 - n.1 + e.1),
                    (p.0 - n.0, p.1 - n.1),
                ]);
            }
            LineCap::Round => {
                let mut pts = Vec::new();
                self.arc(&mut pts, p, d.1.atan2(d.0) - PI / 2.0, PI);
                self.push(pts);
            }
        }
    }

    fn join(&mut self, p: Pt, d0: Pt, d1: Pt, corner: bool) {
        let h = self.half;
        let cross = d0.0 * d1.1 - d0.1 * d1.0;
        let dot = d0.0 * d1.0 + d0.1 * d1.1;
        // The outer side of the turn.
        let side = if cross > 0.0 { -h } else { h };
        let n0 = (-d0.1 * side, d0.0 * side);
        let n1 = (-d1.1 * side, d1.0 * side);
        let a = (p.0 + n0.0, p.1 + n0.1);
        let b = (p.0 + n1.0, p.1 + n1.1);
        let join = if corner {
            self.pen.join
        } else {
            LineJoin::Round
        };
        // Below a tenth of a pixel every join looks like a bevel.
        let gap = h * self.pen.scale * (1.0 - ((1.0 + dot) / 2.0).max(0.0).sqrt());
        match join {
            LineJoin::Round if gap > 0.1 => {
                let from = n0.1.atan2(n0.0);
                let mut sweep = (n1.1.atan2(n1.0) - from).rem_euclid(TAU);
                if sweep > PI {
                    sweep -= TAU;
                }
                // Turning back: go round the far end.
                if cross.abs() < 1e-12 && dot < 0.0 {
                    let ahead = (-n0.1) * d0.0 + n0.0 * d0.1;
                    sweep = if ahead > 0.0 { PI } else { -PI };
                }
                let mut pts = vec![p];
                self.arc(&mut pts, p, from, sweep);
                self.push(pts);
            }
            // The miter length over the width is 1 / cos(half the turn).
            LineJoin::Miter
                if (2.0 / (1.0 + dot)).sqrt() <= self.pen.miter_limit && dot > -1.0 + 1e-12 =>
            {
                let m = (
                    p.0 + (n0.0 + n1.0) / (1.0 + dot),
                    p.1 + (n0.1 + n1.1) / (1.0 + dot),
                );
                self.push(vec![p, a, m, b]);
            }
            _ => self.push(vec![p, a, b]),
        }
    }

    fn run(&mut self, run: &Run) {
        let pts = &run.poly.pts;
        let n = pts.len();
        if n < 2 || (n == 2 && pts[0] == pts[1]) {
            // A dash of no length shows only its caps.
            if let Some(&p) = pts.first() {
                self.cap(p, run.dir);
                self.cap(p, (-run.dir.0, -run.dir.1));
            }
            return;
        }
        let closed = run.poly.closed;
        let segments = if closed { n } else { n - 1 };
        let h = self.half;
        let mut first: Option<Pt> = None;
        let mut prev: Option<Pt> = None;
        for s in 0..segments {
            let (a, b) = (pts[s], pts[(s + 1) % n]);
            let Some((d, _)) = unit(a, b) else { continue };
            let o = (-d.1 * h, d.0 * h);
            self.push(vec![
                (a.0 + o.0, a.1 + o.1),
                (b.0 + o.0, b.1 + o.1),
                (b.0 - o.0, b.1 - o.1),
                (a.0 - o.0, a.1 - o.1),
            ]);
            match prev {
                Some(p) => self.join(a, p, d, run.poly.corners[s]),
                None => first = Some(d),
            }
            prev = Some(d);
        }
        let (Some(first), Some(last)) = (first, prev) else {
            return;
        };
        if closed {
            self.join(pts[0], last, first, run.poly.corners[0]);
        } else {
            self.cap(pts[0], (-first.0, -first.1));
            self.cap(pts[n - 1], last);
        }
    }
}

/// The polygons covering the stroke of the flattened subpaths.
pub(crate) fn outline(polys: &[Poly], pen: &Pen<'_>) -> Vec<Vec<Pt>> {
    let period: f64 = pen.dash.iter().sum();
    // Dashes far below a pixel look like a solid line and would take forever.
    let dashed = period.is_finite() && period * pen.scale >= 1.0 / 16.0;
    let mut runs = Vec::new();
    let mut count = 0;
    let mut outline = Outline {
        pen,
        half: pen.width / 2.0,
        out: Vec::new(),
        points: 0,
    };
    for poly in polys {
        if outline.full() {
            break;
        }
        if dashed {
            dash(poly, pen, period, &mut count, &mut runs);
            for r in runs.drain(..) {
                outline.run(&r);
            }
        } else {
            outline.run(&Run {
                poly: poly.clone(),
                dir: (1.0, 0.0),
            });
        }
    }
    outline.out
}
