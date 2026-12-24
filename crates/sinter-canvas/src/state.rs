//! The drawing state that `save` and `restore` keep.

use std::sync::Arc;

use crate::color::Color;
use crate::composite::CompositeOp;
use crate::geometry::Transform;
use crate::paint::Style;
use crate::raster::Coverage;

macro_rules! keywords {
    ($(#[$doc:meta])* $ty:ident { $($variant:ident = $name:literal,)* }) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
        #[allow(missing_docs)] // the variants are the standard's keywords
        pub enum $ty {
            #[default]
            $($variant,)*
        }

        impl $ty {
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

keywords!(/// `lineCap`.
    LineCap { Butt = "butt", Round = "round", Square = "square", });
keywords!(/// `lineJoin`.
    LineJoin { Miter = "miter", Round = "round", Bevel = "bevel", });
keywords!(/// `textAlign`.
    TextAlign { Start = "start", End = "end", Left = "left", Right = "right", Center = "center", });
keywords!(/// `textBaseline`.
    TextBaseline { Alphabetic = "alphabetic", Top = "top", Hanging = "hanging",
        Middle = "middle", Ideographic = "ideographic", Bottom = "bottom", });
keywords!(/// `direction`.
    TextDirection { Inherit = "inherit", Ltr = "ltr", Rtl = "rtl", });

/// The attributes of the context. Read them through [`crate::Canvas::state`]; they are
/// set through the methods of the canvas, which check the values.
#[derive(Debug, Clone)]
pub struct State {
    /// The current transformation matrix.
    pub transform: Transform,
    /// `fillStyle`.
    pub fill_style: Style,
    /// `strokeStyle`.
    pub stroke_style: Style,
    /// `globalAlpha`.
    pub global_alpha: f64,
    /// `globalCompositeOperation`.
    pub composite: CompositeOp,
    /// `lineWidth`.
    pub line_width: f64,
    /// `lineCap`.
    pub line_cap: LineCap,
    /// `lineJoin`.
    pub line_join: LineJoin,
    /// `miterLimit`.
    pub miter_limit: f64,
    /// `getLineDash()`.
    pub line_dash: Arc<[f64]>,
    /// `lineDashOffset`.
    pub line_dash_offset: f64,
    /// `shadowColor`.
    pub shadow_color: Color,
    /// `shadowBlur`.
    pub shadow_blur: f64,
    /// `shadowOffsetX`.
    pub shadow_offset_x: f64,
    /// `shadowOffsetY`.
    pub shadow_offset_y: f64,
    /// `imageSmoothingEnabled`.
    pub image_smoothing: bool,
    /// `font`, kept for the text step.
    pub font: Arc<str>,
    /// `textAlign`.
    pub text_align: TextAlign,
    /// `textBaseline`.
    pub text_baseline: TextBaseline,
    /// `direction`.
    pub direction: TextDirection,
    /// The clipping region; `None` is the whole bitmap.
    pub(crate) clip: Option<Arc<Coverage>>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            transform: Transform::IDENTITY,
            fill_style: Style::default(),
            stroke_style: Style::default(),
            global_alpha: 1.0,
            composite: CompositeOp::SourceOver,
            line_width: 1.0,
            line_cap: LineCap::Butt,
            line_join: LineJoin::Miter,
            miter_limit: 10.0,
            line_dash: Arc::from([]),
            line_dash_offset: 0.0,
            shadow_color: Color::TRANSPARENT,
            shadow_blur: 0.0,
            shadow_offset_x: 0.0,
            shadow_offset_y: 0.0,
            image_smoothing: true,
            font: Arc::from("10px sans-serif"),
            text_align: TextAlign::Start,
            text_baseline: TextBaseline::Alphabetic,
            direction: TextDirection::Inherit,
            clip: None,
        }
    }
}
