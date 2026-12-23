//! Media queries (Media Queries Level 4, screen subset).
//!
//! Supported: media types `all`/`screen` (`print`, `speech` never match),
//! `only`, `not`, `and`, comma lists, `(min-/max-)width|height` with px, em
//! and rem (1em = 16px) or math functions of them, range syntax (`(width >= 600px)`,
//! `(400px < width <= 900px)`), `orientation`, `prefers-color-scheme`
//! (always light: pages are shown light), `prefers-reduced-motion`
//! (`no-preference`), `hover`/`any-hover` (`hover`), `pointer`/`any-pointer`
//! (`fine`), and `(min-)resolution`/`-webkit-min-device-pixel-ratio` (1x).
//! Anything else makes its query false, as the spec requires for unknown features.

use crate::calc;
use crate::css::parse_declaration_list;
use crate::values::{Length, Units};

/// The viewport a query is evaluated against, in CSS px.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    pub width: f32,
    pub height: f32,
}

/// A parsed media query list; matches when any query matches.
#[derive(Debug, Clone, PartialEq)]
pub struct MediaList(Vec<Query>);

#[derive(Debug, Clone, PartialEq)]
struct Query {
    negated: bool,
    /// `false` for media types that never match on screen.
    type_ok: bool,
    features: Vec<Feature>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Axis {
    Width,
    Height,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Feature {
    /// `lo <= axis <= hi` (open bounds as infinities; strictness folded in by ±0.01px).
    Range(Axis, f32, f32),
    Landscape(bool),
    Const(bool),
}

impl MediaList {
    /// Parses the prelude of an `@media` rule (or a `media=""` attribute).
    pub fn parse(text: &str) -> MediaList {
        let text = text.to_ascii_lowercase();
        if text.trim().is_empty() {
            return MediaList(vec![Query {
                negated: false,
                type_ok: true,
                features: Vec::new(),
            }]);
        }
        MediaList(
            split_top_level(&text)
                .iter()
                .map(|q| parse_query(q))
                .collect(),
        )
    }

    pub fn matches(&self, v: Viewport) -> bool {
        self.0.iter().any(|q| {
            let m = q.type_ok && q.features.iter().all(|f| f.matches(v));
            m != q.negated
        })
    }
}

impl Feature {
    fn matches(self, v: Viewport) -> bool {
        match self {
            Feature::Range(axis, lo, hi) => {
                let x = match axis {
                    Axis::Width => v.width,
                    Axis::Height => v.height,
                };
                x >= lo && x <= hi
            }
            Feature::Landscape(l) => (v.width >= v.height) == l,
            Feature::Const(b) => b,
        }
    }
}

fn split_top_level(s: &str) -> Vec<&str> {
    let (mut depth, mut start, mut out) = (0i32, 0usize, Vec::new());
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

fn parse_query(q: &str) -> Query {
    let mut query = Query {
        negated: false,
        type_ok: true,
        features: Vec::new(),
    };
    let mut rest = q.trim();
    while !rest.is_empty() {
        if let Some(inner) = rest.strip_prefix('(') {
            let Some(end) = matching_paren(inner) else {
                query.features.push(Feature::Const(false));
                break;
            };
            query.features.push(parse_feature(&inner[..end]));
            rest = inner[end + 1..].trim_start();
            continue;
        }
        let word_end = rest
            .find(|c: char| c.is_whitespace() || c == '(')
            .unwrap_or(rest.len());
        match &rest[..word_end] {
            "not" => query.negated = true,
            "only" | "and" | "all" | "screen" => {}
            // `or` between features is not supported: be conservative.
            _ => query.type_ok = false,
        }
        rest = rest[word_end..].trim_start();
    }
    query
}

fn matching_paren(s: &str) -> Option<usize> {
    let mut depth = 0;
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => return Some(i),
            ')' => depth -= 1,
            _ => {}
        }
    }
    None
}

fn length(v: &str) -> Option<f32> {
    let v = v.trim();
    if v.contains('(') {
        return math(v);
    }
    let split = v
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+'))
        .unwrap_or(v.len());
    let n: f32 = v[..split].parse().ok()?;
    match v[split..].trim() {
        "px" => Some(n),
        "em" | "rem" => Some(n * 16.0),
        "" if n == 0.0 => Some(0.0),
        _ => None,
    }
}

/// `calc()` and its like. Units of the viewport are not supported here.
fn math(v: &str) -> Option<f32> {
    let units = Units {
        rem: 16.0,
        vw: f32::NAN,
        vh: f32::NAN,
    };
    let declaration = parse_declaration_list(&format!("width: {v}"));
    let [value] = declaration.first()?.value.as_slice() else {
        return None;
    };
    match calc::length(value, 16.0, &units)? {
        Length::Px(px) => px.is_finite().then_some(px),
        _ => None,
    }
}

fn axis(name: &str) -> Option<Axis> {
    match name {
        "width" | "device-width" => Some(Axis::Width),
        "height" | "device-height" => Some(Axis::Height),
        _ => None,
    }
}

fn parse_feature(f: &str) -> Feature {
    let f = f.trim();
    if f.contains(['<', '>', '=']) && !f.contains(':') {
        return parse_range(f).unwrap_or(Feature::Const(false));
    }
    let (name, value) = match f.split_once(':') {
        Some((n, v)) => (n.trim(), Some(v.trim())),
        None => (f, None),
    };
    let bound = |prefix: &str| name.strip_prefix(prefix).and_then(axis);
    let inf = f32::INFINITY;
    match (name, value) {
        (_, Some(v)) if bound("min-").is_some() => length(v)
            .map(|l| Feature::Range(bound("min-").expect("checked"), l, inf))
            .unwrap_or(Feature::Const(false)),
        (_, Some(v)) if bound("max-").is_some() => length(v)
            .map(|l| Feature::Range(bound("max-").expect("checked"), -inf, l))
            .unwrap_or(Feature::Const(false)),
        (n, Some(v)) if axis(n).is_some() => length(v)
            .map(|l| Feature::Range(axis(n).expect("checked"), l, l))
            .unwrap_or(Feature::Const(false)),
        (n, None) if axis(n).is_some() => Feature::Const(true),
        ("orientation", Some(v)) => Feature::Landscape(v == "landscape"),
        ("prefers-color-scheme", Some(v)) => Feature::Const(v == "light"),
        ("prefers-reduced-motion", Some(v)) => Feature::Const(v == "no-preference"),
        ("hover" | "any-hover", v) => Feature::Const(v.is_none_or(|v| v == "hover")),
        ("pointer" | "any-pointer", v) => Feature::Const(v.is_none_or(|v| v == "fine")),
        ("color", _) | ("min-color", _) => Feature::Const(true),
        ("min-resolution", Some(v)) => {
            Feature::Const(matches!(v, "1dppx" | "1x" | "96dpi") || v.starts_with("0"))
        }
        ("-webkit-min-device-pixel-ratio" | "min--moz-device-pixel-ratio", Some(v)) => {
            Feature::Const(v.parse::<f32>().is_ok_and(|r| r <= 1.0))
        }
        _ => Feature::Const(false),
    }
}

/// Range syntax: `width >= 600px`, `600px < width`, `400px <= width < 900px`.
fn parse_range(f: &str) -> Option<Feature> {
    const EPS: f32 = 0.01;
    // Tokens: operands separated by comparison operators.
    let mut parts: Vec<&str> = Vec::new();
    let mut ops: Vec<&str> = Vec::new();
    let mut rest = f;
    while let Some(i) = rest.find(['<', '>', '=']) {
        parts.push(rest[..i].trim());
        let len = if rest[i + 1..].starts_with('=') { 2 } else { 1 };
        ops.push(&rest[i..i + len]);
        rest = &rest[i + len..];
    }
    parts.push(rest.trim());
    let ax = parts.iter().position(|p| axis(p).is_some())?;
    let a = axis(parts[ax])?;
    let (mut lo, mut hi) = (f32::NEG_INFINITY, f32::INFINITY);
    // Normalise each comparison to `left op right` with the axis on one side.
    for (k, op) in ops.iter().enumerate() {
        let (l, r) = (parts[k], parts[k + 1]);
        let (value, axis_left) = if k == ax {
            (length(r)?, true)
        } else if k + 1 == ax {
            (length(l)?, false)
        } else {
            return None;
        };
        // With the axis on the right, flip the operator.
        let op = match (*op, axis_left) {
            (o, true) => o,
            ("<", false) => ">",
            ("<=", false) => ">=",
            (">", false) => "<",
            (">=", false) => "<=",
            (o, false) => o,
        };
        match op {
            ">" => lo = lo.max(value + EPS),
            ">=" => lo = lo.max(value),
            "<" => hi = hi.min(value - EPS),
            "<=" => hi = hi.min(value),
            "=" => {
                lo = lo.max(value);
                hi = hi.min(value);
            }
            _ => return None,
        }
    }
    Some(Feature::Range(a, lo, hi))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(q: &str, w: f32) -> bool {
        MediaList::parse(q).matches(Viewport {
            width: w,
            height: 700.0,
        })
    }

    #[test]
    fn evaluates_common_queries() {
        assert!(m("", 500.0));
        assert!(m("screen", 500.0));
        assert!(!m("print", 500.0));
        assert!(m("print, screen and (min-width: 640px)", 700.0));
        assert!(!m("screen and (min-width: 640px)", 600.0));
        assert!(m("(max-width: 40em)", 640.0));
        assert!(!m("(max-width: 40em)", 641.0));
        assert!(m("not print", 500.0));
        assert!(!m("not screen and (min-width: 100px)", 500.0));
        assert!(m("(width >= 600px)", 600.0));
        assert!(!m("(width > 600px)", 600.0));
        assert!(m("(400px < width <= 900px)", 900.0));
        assert!(!m("(400px < width <= 900px)", 400.0));
        assert!(m("(prefers-color-scheme: light)", 500.0));
        assert!(!m("(prefers-color-scheme: dark)", 500.0));
        assert!(m("(orientation: landscape)", 900.0));
        assert!(!m("(unknown-feature)", 900.0));
        assert!(!m("(min-width: 10vw)", 900.0), "unsupported unit");
        // Wikipedia's narrow layout.
        let narrow = "screen and (max-width:calc(1120px - 1px))";
        assert!(m(narrow, 1119.0) && !m(narrow, 1120.0));
        assert!(m("(calc(10em + 40px) <= width < max(300px, 20em))", 319.0));
        assert!(!m("(calc(10em + 40px) <= width < max(300px, 20em))", 320.0));
        assert!(
            !m("(max-width: calc(100vw + 1px))", 900.0),
            "unsupported unit"
        );
        assert!(!m("(max-width: calc(100% + 1px))", 900.0), "no percentages");
    }
}
