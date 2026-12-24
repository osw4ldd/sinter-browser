//! The compositing operators and blend modes of Compositing and Blending Level 1.

use crate::color::mul255;

macro_rules! operators {
    ($($variant:ident = $name:literal,)*) => {
        /// A value of `globalCompositeOperation`.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
        #[allow(missing_docs)] // the variants are the standard's names
        pub enum CompositeOp {
            #[default]
            $($variant,)*
        }

        impl CompositeOp {
            /// Every operator.
            pub const ALL: &'static [Self] = &[$(Self::$variant,)*];

            /// The attribute's value.
            #[must_use]
            pub fn name(self) -> &'static str {
                match self { $(Self::$variant => $name,)* }
            }

            /// Parses the attribute's value; the setter ignores anything else.
            #[must_use]
            pub fn from_name(name: &str) -> Option<Self> {
                match name { $($name => Some(Self::$variant),)* _ => None }
            }
        }
    };
}

operators! {
    SourceOver = "source-over",
    SourceIn = "source-in",
    SourceOut = "source-out",
    SourceAtop = "source-atop",
    DestinationOver = "destination-over",
    DestinationIn = "destination-in",
    DestinationOut = "destination-out",
    DestinationAtop = "destination-atop",
    Lighter = "lighter",
    Copy = "copy",
    Xor = "xor",
    Multiply = "multiply",
    Screen = "screen",
    Overlay = "overlay",
    Darken = "darken",
    Lighten = "lighten",
    ColorDodge = "color-dodge",
    ColorBurn = "color-burn",
    HardLight = "hard-light",
    SoftLight = "soft-light",
    Difference = "difference",
    Exclusion = "exclusion",
    Hue = "hue",
    Saturation = "saturation",
    Color = "color",
    Luminosity = "luminosity",
}

impl CompositeOp {
    /// Whether a transparent source changes the destination, so that the whole clip
    /// area has to be visited.
    pub(crate) fn affects_outside(self) -> bool {
        matches!(
            self,
            Self::SourceIn
                | Self::SourceOut
                | Self::DestinationIn
                | Self::DestinationAtop
                | Self::Copy
        )
    }

    /// Combines premultiplied pixels.
    pub(crate) fn blend(self, s: [u8; 4], d: [u8; 4]) -> [u8; 4] {
        let (sa, da) = (s[3], d[3]);
        let (fa, fb) = match self {
            Self::SourceOver => (255, 255 - sa),
            Self::SourceIn => (da, 0),
            Self::SourceOut => (255 - da, 0),
            Self::SourceAtop => (da, 255 - sa),
            Self::DestinationOver => (255 - da, 255),
            Self::DestinationIn => (0, sa),
            Self::DestinationOut => (0, 255 - sa),
            Self::DestinationAtop => (255 - da, sa),
            Self::Lighter => (255, 255),
            Self::Copy => (255, 0),
            Self::Xor => (255 - da, 255 - sa),
            _ => return self.mix(s, d),
        };
        std::array::from_fn(|i| mul255(s[i], fa).saturating_add(mul255(d[i], fb)))
    }

    /// Blend mode followed by source-over.
    fn mix(self, s: [u8; 4], d: [u8; 4]) -> [u8; 4] {
        if s[3] == 0 {
            return d;
        }
        if d[3] == 0 {
            return s;
        }
        let f = |v: u8| f32::from(v) / 255.0;
        let (sa, da) = (f(s[3]), f(d[3]));
        let cs: [f32; 3] = std::array::from_fn(|i| (f(s[i]) / sa).min(1.0));
        let cb: [f32; 3] = std::array::from_fn(|i| (f(d[i]) / da).min(1.0));
        let b = match self {
            Self::Hue => set_lum(set_sat(cs, sat(cb)), lum(cb)),
            Self::Saturation => set_lum(set_sat(cb, sat(cs)), lum(cb)),
            Self::Color => set_lum(cs, lum(cb)),
            Self::Luminosity => set_lum(cb, lum(cs)),
            _ => std::array::from_fn(|i| self.channel(cb[i], cs[i])),
        };
        let byte = |v: f32| (v * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        let mut out = [0; 4];
        for i in 0..3 {
            out[i] = byte(sa * (1.0 - da) * cs[i] + sa * da * b[i] + (1.0 - sa) * da * cb[i]);
        }
        out[3] = byte(sa + da * (1.0 - sa));
        out
    }

    /// The separable modes, `B(Cb, Cs)`.
    fn channel(self, cb: f32, cs: f32) -> f32 {
        let screen = |a: f32, b: f32| a + b - a * b;
        let hard = |a: f32, b: f32| {
            if b <= 0.5 {
                a * 2.0 * b
            } else {
                screen(a, 2.0 * b - 1.0)
            }
        };
        match self {
            Self::Multiply => cb * cs,
            Self::Screen => screen(cb, cs),
            Self::Overlay => hard(cs, cb),
            Self::Darken => cb.min(cs),
            Self::Lighten => cb.max(cs),
            Self::ColorDodge => {
                if cb == 0.0 {
                    0.0
                } else if cs >= 1.0 {
                    1.0
                } else {
                    (cb / (1.0 - cs)).min(1.0)
                }
            }
            Self::ColorBurn => {
                if cb >= 1.0 {
                    1.0
                } else if cs == 0.0 {
                    0.0
                } else {
                    1.0 - ((1.0 - cb) / cs).min(1.0)
                }
            }
            Self::HardLight => hard(cb, cs),
            Self::SoftLight => {
                if cs <= 0.5 {
                    cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb)
                } else {
                    let d = if cb <= 0.25 {
                        ((16.0 * cb - 12.0) * cb + 4.0) * cb
                    } else {
                        cb.sqrt()
                    };
                    cb + (2.0 * cs - 1.0) * (d - cb)
                }
            }
            Self::Difference => (cb - cs).abs(),
            Self::Exclusion => cb + cs - 2.0 * cb * cs,
            _ => cs,
        }
    }
}

fn lum(c: [f32; 3]) -> f32 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}

fn set_lum(c: [f32; 3], l: f32) -> [f32; 3] {
    let d = l - lum(c);
    let mut c = c.map(|v| v + d);
    let l = lum(c);
    let min = c[0].min(c[1]).min(c[2]);
    let max = c[0].max(c[1]).max(c[2]);
    if min < 0.0 {
        c = c.map(|v| l + (v - l) * l / (l - min));
    }
    if max > 1.0 {
        c = c.map(|v| l + (v - l) * (1.0 - l) / (max - l));
    }
    c
}

fn sat(c: [f32; 3]) -> f32 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}

fn set_sat(c: [f32; 3], s: f32) -> [f32; 3] {
    let min = c[0].min(c[1]).min(c[2]);
    let range = sat(c);
    if range > 0.0 {
        c.map(|v| (v - min) * s / range)
    } else {
        [0.0; 3]
    }
}
