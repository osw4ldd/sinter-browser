//! Computed value types and parsing of individual property values.

use crate::calc::{self, Calc};
use crate::css::Value;

/// Context for resolving font- and viewport-relative units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Units {
    /// Root element font size (`rem`).
    pub rem: f32,
    /// Viewport width and height in CSS px (`vw`, `vh`).
    pub vw: f32,
    pub vh: f32,
}

impl Units {
    pub const DEFAULT: Units = Units {
        rem: 16.0,
        vw: 1024.0,
        vh: 768.0,
    };
}

/// An sRGB color or a CSS system color resolved by the embedder at paint time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Color {
    Rgba {
        r: u8,
        g: u8,
        b: u8,
        a: u8,
    },
    /// CSS `Canvas`.
    Canvas,
    /// CSS `CanvasText`.
    CanvasText,
    /// CSS `LinkText`.
    LinkText,
    /// CSS `AccentColor`: the user's system accent.
    AccentColor,
    /// CSS `AccentColorText`: text on an `AccentColor` background.
    AccentColorText,
    /// CSS `GrayText`: secondary (de-emphasized) text.
    GrayText,
    /// CSS `ButtonFace`: subtle fill of controls and tiles over the canvas.
    ButtonFace,
    /// CSS `ButtonBorder`: hairline around controls.
    ButtonBorder,
    /// `currentcolor`; only exists during the cascade.
    CurrentColor,
    /// `light-dark(a, b)`: RGBA for the light and dark used color scheme.
    LightDark {
        light: [u8; 4],
        dark: [u8; 4],
    },
}

impl Color {
    pub const TRANSPARENT: Color = Color::Rgba {
        r: 0,
        g: 0,
        b: 0,
        a: 0,
    };

    pub fn is_transparent(self) -> bool {
        matches!(self, Color::Rgba { a: 0, .. })
    }
}

/// A length that may depend on the containing block (`%`) or be `auto`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Length {
    Px(f32),
    /// Fraction of the containing block width.
    Percent(f32),
    /// A math function that mixes both (`calc(100% - 20px)`).
    Calc(Calc),
    Auto,
}

impl Length {
    /// Resolves against containing-block width; `auto` → `None`.
    pub fn resolve(self, basis: f32) -> Option<f32> {
        match self {
            Length::Px(v) => Some(v),
            Length::Percent(p) => Some(p * basis),
            Length::Calc(c) => Some(c.resolve(basis)),
            Length::Auto => None,
        }
    }
}

/// Parses a length (`auto` allowed when `allow_auto`). `em` resolves against `em`.
pub fn parse_length(v: &Value, em: f32, rem: &Units, allow_auto: bool) -> Option<Length> {
    Some(match v {
        Value::Number(n) if *n == 0.0 => Length::Px(0.0),
        Value::Percentage(p) => Length::Percent(*p),
        Value::Ident(i) if allow_auto && i == "auto" => Length::Auto,
        Value::Dimension(n, unit) => Length::Px(n * unit_px(unit, em, rem)?),
        v => return calc::length(v, em, rem),
    })
}

/// Absolute length in px (no percentages/auto).
pub fn parse_px(v: &Value, em: f32, rem: &Units) -> Option<f32> {
    match parse_length(v, em, rem, false)? {
        Length::Px(p) => Some(p),
        _ => None,
    }
}

fn unit_px(unit: &str, em: f32, rem: &Units) -> Option<f32> {
    Some(match unit {
        "px" => 1.0,
        "em" => em,
        "rem" => rem.rem,
        "vw" => rem.vw / 100.0,
        "vh" => rem.vh / 100.0,
        "vmin" => rem.vw.min(rem.vh) / 100.0,
        "vmax" => rem.vw.max(rem.vh) / 100.0,
        "ex" | "ch" => em * 0.5,
        "pt" => 96.0 / 72.0,
        "pc" => 16.0,
        "in" => 96.0,
        "cm" => 96.0 / 2.54,
        "mm" => 96.0 / 25.4,
        "q" => 96.0 / 101.6,
        _ => return None,
    })
}

const NAMED: &[(&str, u32)] = &[
    ("black", 0x000000),
    ("silver", 0xc0c0c0),
    ("gray", 0x808080),
    ("grey", 0x808080),
    ("white", 0xffffff),
    ("maroon", 0x800000),
    ("red", 0xff0000),
    ("purple", 0x800080),
    ("fuchsia", 0xff00ff),
    ("magenta", 0xff00ff),
    ("green", 0x008000),
    ("lime", 0x00ff00),
    ("olive", 0x808000),
    ("yellow", 0xffff00),
    ("navy", 0x000080),
    ("blue", 0x0000ff),
    ("teal", 0x008080),
    ("aqua", 0x00ffff),
    ("cyan", 0x00ffff),
    ("orange", 0xffa500),
    ("darkgray", 0xa9a9a9),
    ("darkgrey", 0xa9a9a9),
    ("lightgray", 0xd3d3d3),
    ("lightgrey", 0xd3d3d3),
    ("dimgray", 0x696969),
    ("dimgrey", 0x696969),
    ("gainsboro", 0xdcdcdc),
    ("whitesmoke", 0xf5f5f5),
    ("darkred", 0x8b0000),
    ("darkgreen", 0x006400),
    ("darkblue", 0x00008b),
    ("lightblue", 0xadd8e6),
    ("steelblue", 0x4682b4),
    ("royalblue", 0x4169e1),
    ("dodgerblue", 0x1e90ff),
    ("skyblue", 0x87ceeb),
    ("cornflowerblue", 0x6495ed),
    ("midnightblue", 0x191970),
    ("slategray", 0x708090),
    ("slategrey", 0x708090),
    ("lightyellow", 0xffffe0),
    ("gold", 0xffd700),
    ("goldenrod", 0xdaa520),
    ("crimson", 0xdc143c),
    ("tomato", 0xff6347),
    ("coral", 0xff7f50),
    ("salmon", 0xfa8072),
    ("pink", 0xffc0cb),
    ("hotpink", 0xff69b4),
    ("brown", 0xa52a2a),
    ("chocolate", 0xd2691e),
    ("tan", 0xd2b48c),
    ("beige", 0xf5f5dc),
    ("ivory", 0xfffff0),
    ("linen", 0xfaf0e6),
    ("lavender", 0xe6e6fa),
    ("indigo", 0x4b0082),
    ("violet", 0xee82ee),
    ("orchid", 0xda70d6),
    ("seagreen", 0x2e8b57),
    ("forestgreen", 0x228b22),
    ("limegreen", 0x32cd32),
    ("lightgreen", 0x90ee90),
    ("aliceblue", 0xf0f8ff),
    ("ghostwhite", 0xf8f8ff),
    ("honeydew", 0xf0fff0),
    ("mintcream", 0xf5fffa),
    ("azure", 0xf0ffff),
    ("snow", 0xfffafa),
    ("seashell", 0xfff5ee),
    ("oldlace", 0xfdf5e6),
    ("rebeccapurple", 0x663399),
    ("darkorange", 0xff8c00),
    ("firebrick", 0xb22222),
    ("darkslategray", 0x2f4f4f),
    ("antiquewhite", 0xfaebd7),
    ("aquamarine", 0x7fffd4),
    ("bisque", 0xffe4c4),
    ("blanchedalmond", 0xffebcd),
    ("blueviolet", 0x8a2be2),
    ("burlywood", 0xdeb887),
    ("cadetblue", 0x5f9ea0),
    ("chartreuse", 0x7fff00),
    ("cornsilk", 0xfff8dc),
    ("darkcyan", 0x008b8b),
    ("darkgoldenrod", 0xb8860b),
    ("darkkhaki", 0xbdb76b),
    ("darkmagenta", 0x8b008b),
    ("darkolivegreen", 0x556b2f),
    ("darkorchid", 0x9932cc),
    ("darksalmon", 0xe9967a),
    ("darkseagreen", 0x8fbc8f),
    ("darkslateblue", 0x483d8b),
    ("darkslategrey", 0x2f4f4f),
    ("darkturquoise", 0x00ced1),
    ("darkviolet", 0x9400d3),
    ("deeppink", 0xff1493),
    ("deepskyblue", 0x00bfff),
    ("floralwhite", 0xfffaf0),
    ("greenyellow", 0xadff2f),
    ("indianred", 0xcd5c5c),
    ("khaki", 0xf0e68c),
    ("lavenderblush", 0xfff0f5),
    ("lawngreen", 0x7cfc00),
    ("lemonchiffon", 0xfffacd),
    ("lightcoral", 0xf08080),
    ("lightcyan", 0xe0ffff),
    ("lightgoldenrodyellow", 0xfafad2),
    ("lightpink", 0xffb6c1),
    ("lightsalmon", 0xffa07a),
    ("lightseagreen", 0x20b2aa),
    ("lightskyblue", 0x87cefa),
    ("lightslategray", 0x778899),
    ("lightslategrey", 0x778899),
    ("lightsteelblue", 0xb0c4de),
    ("mediumaquamarine", 0x66cdaa),
    ("mediumblue", 0x0000cd),
    ("mediumorchid", 0xba55d3),
    ("mediumpurple", 0x9370db),
    ("mediumseagreen", 0x3cb371),
    ("mediumslateblue", 0x7b68ee),
    ("mediumspringgreen", 0x00fa9a),
    ("mediumturquoise", 0x48d1cc),
    ("mediumvioletred", 0xc71585),
    ("mistyrose", 0xffe4e1),
    ("moccasin", 0xffe4b5),
    ("navajowhite", 0xffdead),
    ("olivedrab", 0x6b8e23),
    ("orangered", 0xff4500),
    ("palegoldenrod", 0xeee8aa),
    ("palegreen", 0x98fb98),
    ("paleturquoise", 0xafeeee),
    ("palevioletred", 0xdb7093),
    ("papayawhip", 0xffefd5),
    ("peachpuff", 0xffdab9),
    ("peru", 0xcd853f),
    ("plum", 0xdda0dd),
    ("powderblue", 0xb0e0e6),
    ("rosybrown", 0xbc8f8f),
    ("saddlebrown", 0x8b4513),
    ("sandybrown", 0xf4a460),
    ("sienna", 0xa0522d),
    ("slateblue", 0x6a5acd),
    ("springgreen", 0x00ff7f),
    ("thistle", 0xd8bfd8),
    ("turquoise", 0x40e0d0),
    ("wheat", 0xf5deb3),
    ("yellowgreen", 0x9acd32),
];

fn rgb(hex: u32, a: u8) -> Color {
    Color::Rgba {
        r: (hex >> 16) as u8,
        g: (hex >> 8) as u8,
        b: hex as u8,
        a,
    }
}

/// Parses a `<color>`.
pub fn parse_color(v: &Value) -> Option<Color> {
    match v {
        Value::Ident(name) => match name.as_str() {
            "transparent" => Some(Color::TRANSPARENT),
            "currentcolor" => Some(Color::CurrentColor),
            "canvas" | "window" | "field" => Some(Color::Canvas),
            "canvastext" | "windowtext" | "fieldtext" | "buttontext" => Some(Color::CanvasText),
            "linktext" => Some(Color::LinkText),
            "accentcolor" | "highlight" | "selecteditem" => Some(Color::AccentColor),
            "accentcolortext" | "highlighttext" | "selecteditemtext" => {
                Some(Color::AccentColorText)
            }
            "graytext" => Some(Color::GrayText),
            "buttonface" => Some(Color::ButtonFace),
            "buttonborder" => Some(Color::ButtonBorder),
            n => NAMED
                .iter()
                .find(|(k, _)| *k == n)
                .map(|&(_, hex)| rgb(hex, 255)),
        },
        Value::Hash(h) => parse_hex(h),
        Value::Function(f, args) if matches!(f.as_str(), "rgb" | "rgba") => parse_rgb_fn(args),
        Value::Function(f, args) if matches!(f.as_str(), "hsl" | "hsla") => parse_hsl_fn(args),
        Value::Function(f, args) if f == "light-dark" => {
            let mut parts = args.split(|a| *a == Value::Comma);
            let rgba = |c: Option<Color>| match c {
                Some(Color::Rgba { r, g, b, a }) => Some([r, g, b, a]),
                _ => None,
            };
            let light = rgba(parts.next().and_then(|p| p.first()).and_then(parse_color))?;
            let dark = rgba(parts.next().and_then(|p| p.first()).and_then(parse_color))?;
            Some(Color::LightDark { light, dark })
        }
        _ => None,
    }
}

fn parse_hex(h: &str) -> Option<Color> {
    let digits: Vec<u8> = h
        .chars()
        .map(|c| c.to_digit(16).map(|d| d as u8))
        .collect::<Option<_>>()?;
    let pair = |i: usize| digits[i] * 16 + digits[i + 1];
    let dbl = |i: usize| digits[i] * 17;
    Some(match digits.len() {
        3 => Color::Rgba {
            r: dbl(0),
            g: dbl(1),
            b: dbl(2),
            a: 255,
        },
        4 => Color::Rgba {
            r: dbl(0),
            g: dbl(1),
            b: dbl(2),
            a: dbl(3),
        },
        6 => Color::Rgba {
            r: pair(0),
            g: pair(2),
            b: pair(4),
            a: 255,
        },
        8 => Color::Rgba {
            r: pair(0),
            g: pair(2),
            b: pair(4),
            a: pair(6),
        },
        _ => return None,
    })
}

/// Splits function arguments (legacy comma syntax or modern space + `/ alpha`).
fn components(args: &[Value]) -> (Vec<&Value>, Option<&Value>) {
    let mut main = Vec::new();
    let mut alpha = None;
    let mut after_slash = false;
    for a in args {
        match a {
            Value::Comma => {}
            Value::Slash => after_slash = true,
            v if after_slash => alpha = Some(v),
            v => main.push(v),
        }
    }
    if main.len() == 4 && alpha.is_none() {
        alpha = main.pop();
    }
    (main, alpha)
}

fn alpha_u8(v: Option<&Value>) -> Option<u8> {
    Some(match v {
        None => 255,
        Some(Value::Number(n)) => (n.clamp(0.0, 1.0) * 255.0).round() as u8,
        Some(Value::Percentage(p)) => (p.clamp(0.0, 1.0) * 255.0).round() as u8,
        _ => return None,
    })
}

fn parse_rgb_fn(args: &[Value]) -> Option<Color> {
    let (c, alpha) = components(args);
    if c.len() != 3 {
        return None;
    }
    let ch = |v: &Value| -> Option<u8> {
        Some(match v {
            Value::Number(n) => n.clamp(0.0, 255.0).round() as u8,
            Value::Percentage(p) => (p.clamp(0.0, 1.0) * 255.0).round() as u8,
            _ => return None,
        })
    };
    Some(Color::Rgba {
        r: ch(c[0])?,
        g: ch(c[1])?,
        b: ch(c[2])?,
        a: alpha_u8(alpha)?,
    })
}

fn parse_hsl_fn(args: &[Value]) -> Option<Color> {
    let (c, alpha) = components(args);
    if c.len() != 3 {
        return None;
    }
    let h = match c[0] {
        Value::Number(n) => *n,
        Value::Dimension(n, u) if u == "deg" => *n,
        Value::Dimension(n, u) if u == "turn" => n * 360.0,
        _ => return None,
    };
    let frac = |v: &Value| match v {
        Value::Percentage(p) => Some(p.clamp(0.0, 1.0)),
        Value::Number(n) => Some((n / 100.0).clamp(0.0, 1.0)),
        _ => None,
    };
    let (s, l) = (frac(c[1])?, frac(c[2])?);
    let f = |n: f32| {
        let k = (n + h.rem_euclid(360.0) / 30.0) % 12.0;
        let a = s * l.min(1.0 - l);
        ((l - a * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)) * 255.0).round() as u8
    };
    Some(Color::Rgba {
        r: f(0.0),
        g: f(8.0),
        b: f(4.0),
        a: alpha_u8(alpha)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors() {
        let red = Color::Rgba {
            r: 255,
            g: 0,
            b: 0,
            a: 255,
        };
        assert_eq!(parse_color(&Value::Ident("red".into())), Some(red));
        assert_eq!(parse_color(&Value::Hash("f00".into())), Some(red));
        assert_eq!(
            parse_color(&Value::Hash("ff000080".into())),
            Some(Color::Rgba {
                r: 255,
                g: 0,
                b: 0,
                a: 128
            })
        );
        let f = |args| Value::Function("hsl".into(), args);
        assert_eq!(
            parse_color(&f(vec![
                Value::Number(0.0),
                Value::Percentage(1.0),
                Value::Percentage(0.5)
            ])),
            Some(red)
        );
        assert_eq!(parse_color(&Value::Hash("zz".into())), None);
    }

    #[test]
    fn lengths() {
        assert_eq!(
            parse_length(
                &Value::Dimension(2.0, "em".into()),
                10.0,
                &Units::DEFAULT,
                false
            ),
            Some(Length::Px(20.0))
        );
        assert_eq!(
            parse_length(
                &Value::Dimension(12.0, "pt".into()),
                10.0,
                &Units::DEFAULT,
                false
            ),
            Some(Length::Px(16.0))
        );
        assert_eq!(
            parse_length(&Value::Ident("auto".into()), 10.0, &Units::DEFAULT, true),
            Some(Length::Auto)
        );
        assert_eq!(
            parse_length(&Value::Number(5.0), 10.0, &Units::DEFAULT, false),
            None
        );
    }
}

#[cfg(test)]
mod viewport_tests {
    use super::*;

    #[test]
    fn viewport_units_and_light_dark() {
        let u = Units {
            rem: 16.0,
            vw: 1000.0,
            vh: 800.0,
        };
        assert_eq!(
            parse_length(&Value::Dimension(25.0, "vh".into()), 16.0, &u, false),
            Some(Length::Px(200.0))
        );
        assert_eq!(
            parse_length(&Value::Dimension(10.0, "vw".into()), 16.0, &u, false),
            Some(Length::Px(100.0))
        );
        let f = Value::Function(
            "light-dark".into(),
            vec![
                Value::Hash("eee".into()),
                Value::Comma,
                Value::Hash("222".into()),
            ],
        );
        assert_eq!(
            parse_color(&f),
            Some(Color::LightDark {
                light: [0xee, 0xee, 0xee, 255],
                dark: [0x22, 0x22, 0x22, 255]
            })
        );
    }
}
