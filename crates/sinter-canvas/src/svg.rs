//! SVG path data (SVG 2 §9), for `new Path2D("M…")`.

use std::f64::consts::TAU;

use crate::geometry::{Pt, Transform};
use crate::path::Path;

struct Scanner<'a> {
    s: &'a [u8],
    i: usize,
}

impl Scanner<'_> {
    fn skip(&mut self) {
        while matches!(
            self.s.get(self.i),
            Some(b' ' | b'\t' | b'\n' | b'\r' | 0x0c | b',')
        ) {
            self.i += 1;
        }
    }

    fn digits(&mut self) -> usize {
        let from = self.i;
        while self.s.get(self.i).is_some_and(u8::is_ascii_digit) {
            self.i += 1;
        }
        self.i - from
    }

    fn sign(&mut self) {
        if matches!(self.s.get(self.i), Some(b'+' | b'-')) {
            self.i += 1;
        }
    }

    fn number(&mut self) -> Option<f64> {
        self.skip();
        let from = self.i;
        self.sign();
        let mut count = self.digits();
        if self.s.get(self.i) == Some(&b'.') {
            self.i += 1;
            count += self.digits();
        }
        if count == 0 {
            return None;
        }
        if matches!(self.s.get(self.i), Some(b'e' | b'E')) {
            let before = self.i;
            self.i += 1;
            self.sign();
            if self.digits() == 0 {
                self.i = before;
            }
        }
        let text = std::str::from_utf8(&self.s[from..self.i]).ok()?;
        text.parse().ok().filter(|v: &f64| v.is_finite())
    }

    /// An arc flag is one character and may touch what follows.
    fn flag(&mut self) -> Option<bool> {
        self.skip();
        let f = match self.s.get(self.i) {
            Some(b'0') => false,
            Some(b'1') => true,
            _ => return None,
        };
        self.i += 1;
        Some(f)
    }

    fn numbers<const N: usize>(&mut self) -> Option<[f64; N]> {
        let mut out = [0.0; N];
        for v in &mut out {
            *v = self.number()?;
        }
        Some(out)
    }
}

pub(crate) fn parse(data: &str) -> Path {
    let mut path = Path::new();
    let mut sc = Scanner {
        s: data.as_bytes(),
        i: 0,
    };
    let id = Transform::IDENTITY;
    let (mut cur, mut start): (Pt, Pt) = ((0.0, 0.0), (0.0, 0.0));
    // Last control point, for the reflection of `S` and `T`.
    let mut cubic: Option<Pt> = None;
    let mut quad: Option<Pt> = None;
    let mut command = 0u8;
    loop {
        sc.skip();
        let Some(&c) = sc.s.get(sc.i) else { break };
        if c.is_ascii_alphabetic() {
            sc.i += 1;
            // Path data starts with a move.
            if command == 0 && !matches!(c, b'M' | b'm') {
                break;
            }
            command = c;
        } else if command == 0 || matches!(command, b'Z' | b'z') {
            break;
        }
        let o = if command.is_ascii_lowercase() {
            cur
        } else {
            (0.0, 0.0)
        };
        let (mut new_cubic, mut new_quad) = (None, None);
        let ok = (|| {
            match command.to_ascii_uppercase() {
                b'M' => {
                    let [x, y] = sc.numbers()?;
                    cur = (o.0 + x, o.1 + y);
                    start = cur;
                    path.move_to_t(&id, cur.0, cur.1);
                    // More pairs after a move are lines.
                    command = if command == b'm' { b'l' } else { b'L' };
                }
                b'L' => {
                    let [x, y] = sc.numbers()?;
                    cur = (o.0 + x, o.1 + y);
                    path.line_to_t(&id, cur.0, cur.1);
                }
                b'H' => {
                    cur.0 = o.0 + sc.number()?;
                    path.line_to_t(&id, cur.0, cur.1);
                }
                b'V' => {
                    cur.1 = o.1 + sc.number()?;
                    path.line_to_t(&id, cur.0, cur.1);
                }
                b'C' | b'S' => {
                    let c1 = if command.eq_ignore_ascii_case(&b'C') {
                        let [x, y] = sc.numbers()?;
                        (o.0 + x, o.1 + y)
                    } else {
                        cubic.map_or(cur, |c| (2.0 * cur.0 - c.0, 2.0 * cur.1 - c.1))
                    };
                    let [x2, y2, x, y] = sc.numbers()?;
                    let c2 = (o.0 + x2, o.1 + y2);
                    cur = (o.0 + x, o.1 + y);
                    path.bezier_t(&id, c1.0, c1.1, c2.0, c2.1, cur.0, cur.1);
                    new_cubic = Some(c2);
                }
                b'Q' | b'T' => {
                    let c1 = if command.eq_ignore_ascii_case(&b'Q') {
                        let [x, y] = sc.numbers()?;
                        (o.0 + x, o.1 + y)
                    } else {
                        quad.map_or(cur, |c| (2.0 * cur.0 - c.0, 2.0 * cur.1 - c.1))
                    };
                    let [x, y] = sc.numbers()?;
                    cur = (o.0 + x, o.1 + y);
                    path.quadratic_t(&id, c1.0, c1.1, cur.0, cur.1);
                    new_quad = Some(c1);
                }
                b'A' => {
                    let [rx, ry, rotation] = sc.numbers()?;
                    let large = sc.flag()?;
                    let sweep = sc.flag()?;
                    let [x, y] = sc.numbers()?;
                    let end = (o.0 + x, o.1 + y);
                    arc(&mut path, cur, end, (rx, ry), rotation, large, sweep);
                    cur = end;
                }
                b'Z' => {
                    path.close_t();
                    cur = start;
                }
                _ => return None,
            }
            Some(())
        })();
        if ok.is_none() {
            break;
        }
        (cubic, quad) = (new_cubic, new_quad);
    }
    path
}

/// Endpoint to centre parameterisation (SVG 2 appendix B.2.4).
fn arc(
    path: &mut Path,
    from: Pt,
    to: Pt,
    radii: (f64, f64),
    degrees: f64,
    large: bool,
    sweep: bool,
) {
    let id = Transform::IDENTITY;
    let (mut rx, mut ry) = (radii.0.abs(), radii.1.abs());
    if from == to {
        return;
    }
    if rx == 0.0 || ry == 0.0 {
        path.line_to_t(&id, to.0, to.1);
        return;
    }
    let phi = degrees.rem_euclid(360.0).to_radians();
    let (sin, cos) = phi.sin_cos();
    let (hx, hy) = ((from.0 - to.0) / 2.0, (from.1 - to.1) / 2.0);
    let x = cos * hx + sin * hy;
    let y = -sin * hx + cos * hy;
    // Radii too small to reach the end point are scaled up.
    let lambda = (x / rx).powi(2) + (y / ry).powi(2);
    if lambda > 1.0 {
        let s = lambda.sqrt();
        rx *= s;
        ry *= s;
    }
    let (u, v) = (x / rx, y / ry);
    let d = u * u + v * v;
    let mut k = ((1.0 - d) / d).max(0.0).sqrt();
    if large == sweep {
        k = -k;
    }
    let (cxp, cyp) = (k * rx * v, -k * ry * u);
    let cx = cos * cxp - sin * cyp + (from.0 + to.0) / 2.0;
    let cy = sin * cxp + cos * cyp + (from.1 + to.1) / 2.0;
    let a0 = ((y - cyp) / ry).atan2((x - cxp) / rx);
    let a1 = ((-y - cyp) / ry).atan2((-x - cxp) / rx);
    let mut delta = (a1 - a0).rem_euclid(TAU);
    if !sweep {
        delta -= TAU;
    }
    if ![cx, cy, rx, ry, a0, delta].iter().all(|v| v.is_finite()) {
        path.line_to_t(&id, to.0, to.1);
        return;
    }
    // `ellipse` takes end angles; an exact sweep of a whole turn cannot arise here.
    let _ = path.ellipse_t(&id, cx, cy, rx, ry, phi, a0, a0 + delta, !sweep);
}
