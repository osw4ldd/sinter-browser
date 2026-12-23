//! Background images (CSS Backgrounds 3, first layer only).
//!
//! `background-image` (`url()`, `linear-gradient()`), `background-size`,
//! `background-position`, `background-repeat`, and the `background` shorthand.
//! Only the first layer of a comma-separated list is used. Images are
//! positioned in, and clipped to, the padding box (`background-origin` and
//! `background-clip` are not supported).

use crate::css::{Declaration, Value};
use crate::values::{Color, Length, Units, parse_color, parse_length};

#[derive(Debug, Clone, PartialEq)]
pub enum BgImage {
    /// URL as written; relative URLs resolve against the document (stylesheet
    /// URLs are made absolute before parsing, see `sinter-render`).
    Url(String),
    /// `linear-gradient()`: direction in degrees (0 = to top, 90 = to right)
    /// and color stops with positions in 0..=1 (missing ones spread evenly).
    Linear {
        angle: f32,
        stops: Vec<(Color, f32)>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BgSize {
    Auto,
    Cover,
    Contain,
    /// Width and height (`Length::Auto` keeps the aspect ratio).
    Explicit(Length, Length),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Background {
    pub image: BgImage,
    pub size: BgSize,
    /// Horizontal and vertical offsets; percentages align the image's point with the box's.
    pub position: (Length, Length),
    /// Repeat horizontally, vertically.
    pub repeat: (bool, bool),
    /// The image is a mask: its opaque parts are painted in this color.
    pub tint: Option<Color>,
}

/// The mask image (`mask`, `mask-*`, also with `-webkit-`) over a background of `color`.
/// Only images are supported, not gradients or `url(#id)`; the mask applies to the
/// background color, not to the content. That covers the common use, icons.
pub(crate) fn mask(
    decls: &[&Declaration],
    color: Color,
    em: f32,
    units: &Units,
) -> Option<Background> {
    let renamed: Vec<Declaration> = decls
        .iter()
        .filter_map(|d| {
            let name = d.name.strip_prefix("-webkit-").unwrap_or(&d.name);
            let rest = name.strip_prefix("mask")?;
            Some(Declaration {
                name: format!("background{rest}"),
                ..(*d).clone()
            })
        })
        .collect();
    if renamed.is_empty() {
        return None;
    }
    let bg = from_declarations(&renamed.iter().collect::<Vec<_>>(), em, units)?;
    matches!(&bg.image, BgImage::Url(u) if !u.starts_with('#')).then_some(Background {
        tint: Some(color),
        ..bg
    })
}

#[derive(Default)]
struct Parts {
    image: Option<Option<BgImage>>,
    size: Option<BgSize>,
    position: Option<(Length, Length)>,
    repeat: Option<(bool, bool)>,
}

/// The background of an element from its cascaded declarations (last wins).
pub fn from_declarations(decls: &[&Declaration], em: f32, units: &Units) -> Option<Background> {
    let mut image = None;
    let mut size = BgSize::Auto;
    let mut position = (Length::Percent(0.0), Length::Percent(0.0));
    let mut repeat = (true, true);
    for d in decls {
        let layer = first_layer(&d.value);
        let parts = match d.name.as_str() {
            "background" => {
                // The shorthand resets every component it does not set.
                image = None;
                size = BgSize::Auto;
                position = (Length::Percent(0.0), Length::Percent(0.0));
                repeat = (true, true);
                shorthand(layer, em, units)
            }
            "background-image" => Parts {
                image: Some(layer.first().and_then(parse_image)),
                ..Parts::default()
            },
            "background-size" => Parts {
                size: parse_size(layer, em, units),
                ..Parts::default()
            },
            "background-position" => Parts {
                position: parse_position(layer, em, units),
                ..Parts::default()
            },
            "background-repeat" => Parts {
                repeat: layer.iter().find_map(parse_repeat),
                ..Parts::default()
            },
            _ => continue,
        };
        if let Some(i) = parts.image {
            image = i;
        }
        if let Some(s) = parts.size {
            size = s;
        }
        if let Some(p) = parts.position {
            position = p;
        }
        if let Some(r) = parts.repeat {
            repeat = r;
        }
    }
    Some(Background {
        image: image?,
        size,
        position,
        repeat,
        tint: None,
    })
}

fn first_layer(v: &[Value]) -> &[Value] {
    let end = v.iter().position(|x| *x == Value::Comma).unwrap_or(v.len());
    &v[..end]
}

fn shorthand(layer: &[Value], em: f32, units: &Units) -> Parts {
    let mut parts = Parts {
        image: Some(None),
        ..Parts::default()
    };
    let (before, after) = match layer.iter().position(|x| *x == Value::Slash) {
        Some(i) => (&layer[..i], Some(&layer[i + 1..])),
        None => (layer, None),
    };
    let mut pos: Vec<Value> = Vec::new();
    for x in before {
        if let Some(img) = parse_image(x) {
            parts.image = Some(Some(img));
        } else if let Some(r) = parse_repeat(x) {
            parts.repeat = Some(r);
        } else if is_position_token(x) {
            pos.push(x.clone());
        }
    }
    // The size follows the position after a slash; the position tokens may sit
    // right before it.
    if let Some(after) = after {
        let size_end = after
            .iter()
            .position(|x| !is_size_token(x))
            .unwrap_or(after.len());
        parts.size = parse_size(&after[..size_end], em, units);
        for x in &after[size_end..] {
            if let Some(img) = parse_image(x) {
                parts.image = Some(Some(img));
            } else if let Some(r) = parse_repeat(x) {
                parts.repeat = Some(r);
            }
        }
    }
    if !pos.is_empty() {
        parts.position = parse_position(&pos, em, units);
    }
    parts
}

fn is_position_token(x: &Value) -> bool {
    match x {
        Value::Ident(k) => matches!(k.as_str(), "left" | "right" | "center" | "top" | "bottom"),
        Value::Number(n) => *n == 0.0,
        Value::Percentage(_) | Value::Dimension(..) => true,
        _ => false,
    }
}

fn is_size_token(x: &Value) -> bool {
    matches!(x, Value::Ident(k) if matches!(k.as_str(), "cover" | "contain" | "auto"))
        || matches!(
            x,
            Value::Percentage(_) | Value::Dimension(..) | Value::Number(_)
        )
}

fn parse_image(x: &Value) -> Option<BgImage> {
    match x {
        Value::Function(f, args) if f == "url" => match args.first() {
            Some(Value::Str(u)) if !u.trim().is_empty() => Some(BgImage::Url(u.trim().to_owned())),
            _ => None,
        },
        Value::Function(f, args) if f == "linear-gradient" || f == "-webkit-linear-gradient" => {
            parse_linear(args, f.starts_with("-webkit"))
        }
        _ => None,
    }
}

fn parse_repeat(x: &Value) -> Option<(bool, bool)> {
    match x {
        Value::Ident(k) => match k.as_str() {
            "repeat" | "space" | "round" => Some((true, true)),
            "no-repeat" => Some((false, false)),
            "repeat-x" => Some((true, false)),
            "repeat-y" => Some((false, true)),
            _ => None,
        },
        _ => None,
    }
}

fn parse_size(v: &[Value], em: f32, units: &Units) -> Option<BgSize> {
    match v {
        [Value::Ident(k)] if k == "cover" => Some(BgSize::Cover),
        [Value::Ident(k)] if k == "contain" => Some(BgSize::Contain),
        [w] => Some(BgSize::Explicit(
            parse_length(w, em, units, true)?,
            Length::Auto,
        )),
        [w, h, ..] => Some(BgSize::Explicit(
            parse_length(w, em, units, true)?,
            parse_length(h, em, units, true)?,
        )),
        [] => None,
    }
}

fn parse_position(v: &[Value], em: f32, units: &Units) -> Option<(Length, Length)> {
    let (mut x, mut y) = (None, None);
    let mut loose: Vec<Length> = Vec::new();
    for t in v {
        match t {
            Value::Ident(k) => match k.as_str() {
                "left" => x = Some(Length::Percent(0.0)),
                "right" => x = Some(Length::Percent(1.0)),
                "top" => y = Some(Length::Percent(0.0)),
                "bottom" => y = Some(Length::Percent(1.0)),
                "center" => loose.push(Length::Percent(0.5)),
                _ => return None,
            },
            other => loose.push(parse_length(other, em, units, false)?),
        }
    }
    // Unkeyworded values fill x first, then y (`center` included).
    let mut loose = loose.into_iter();
    let x = x.or_else(|| loose.next()).unwrap_or(Length::Percent(0.5));
    let y = y.or_else(|| loose.next()).unwrap_or(Length::Percent(0.5));
    Some((x, y))
}

fn parse_linear(args: &[Value], webkit: bool) -> Option<BgImage> {
    let mut groups: Vec<&[Value]> = args.split(|x| *x == Value::Comma).collect();
    let mut angle = 180.0;
    if let Some(first) = groups.first() {
        let dir = match first {
            [Value::Dimension(n, u)] => match u.as_str() {
                "deg" => Some(*n),
                "turn" => Some(n * 360.0),
                "rad" => Some(n.to_degrees()),
                "grad" => Some(n * 0.9),
                _ => None,
            },
            [Value::Ident(to), rest @ ..] if to == "to" => side_angle(rest),
            // Prefixed syntax names the starting side instead of the target.
            rest if webkit && rest.iter().all(|x| matches!(x, Value::Ident(_))) => {
                side_angle(rest).map(|a| (a + 180.0) % 360.0)
            }
            _ => None,
        };
        if let Some(a) = dir {
            angle = if webkit && matches!(first, [Value::Dimension(..)]) {
                90.0 - a
            } else {
                a
            };
            groups.remove(0);
        }
    }
    let mut stops: Vec<(Color, Option<f32>)> = Vec::new();
    for g in groups {
        let color = g.iter().find_map(parse_color)?;
        let pos = g.iter().find_map(|x| match x {
            Value::Percentage(p) => Some(*p),
            Value::Number(n) if *n == 0.0 => Some(0.0),
            _ => None,
        });
        stops.push((color, pos));
    }
    if stops.len() < 2 {
        return None;
    }
    let n = stops.len() - 1;
    let stops = stops
        .iter()
        .enumerate()
        .map(|(i, (c, p))| (*c, p.unwrap_or(i as f32 / n as f32).clamp(0.0, 1.0)))
        .collect();
    Some(BgImage::Linear { angle, stops })
}

fn side_angle(sides: &[Value]) -> Option<f32> {
    let has = |s: &str| sides.iter().any(|x| matches!(x, Value::Ident(k) if k == s));
    Some(
        match (has("top"), has("bottom"), has("left"), has("right")) {
            (true, false, false, false) => 0.0,
            (true, false, false, true) => 45.0,
            (false, false, false, true) => 90.0,
            (false, true, false, true) => 135.0,
            (false, true, false, false) => 180.0,
            (false, true, true, false) => 225.0,
            (false, false, true, false) => 270.0,
            (true, false, true, false) => 315.0,
            _ => return None,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::parse_declaration_list;

    fn bg(css: &str) -> Option<Background> {
        let decls = parse_declaration_list(css);
        let refs: Vec<&Declaration> = decls.iter().collect();
        from_declarations(
            &refs,
            16.0,
            &Units {
                rem: 16.0,
                vw: 1000.0,
                vh: 800.0,
            },
        )
    }

    #[test]
    fn shorthand_and_longhands() {
        let b = bg("background: #fff url(a.png) no-repeat center / 16px 8px").expect("bg");
        assert_eq!(b.image, BgImage::Url("a.png".into()));
        assert_eq!(b.repeat, (false, false));
        assert_eq!(b.position, (Length::Percent(0.5), Length::Percent(0.5)));
        assert_eq!(b.size, BgSize::Explicit(Length::Px(16.0), Length::Px(8.0)));
        let b =
            bg("background-image: url('x.svg'); background-position: right 4px top").expect("bg");
        assert_eq!(b.position, (Length::Percent(1.0), Length::Percent(0.0)));
        assert!(bg("background: red").is_none());
        assert!(bg("background-image: url(a.png); background: blue").is_none());
    }

    #[test]
    fn linear_gradients() {
        let Some(Background {
            image: BgImage::Linear { angle, stops },
            ..
        }) = bg("background-image: linear-gradient(to right, red, blue 80%)")
        else {
            panic!("gradient");
        };
        assert_eq!(angle, 90.0);
        assert_eq!(
            stops.iter().map(|s| s.1).collect::<Vec<_>>(),
            vec![0.0, 0.8]
        );
        assert!(matches!(
            bg("background: linear-gradient(45deg, #000, #fff 50%, red)").map(|b| b.image),
            Some(BgImage::Linear { angle: 45.0, .. })
        ));
    }
}
