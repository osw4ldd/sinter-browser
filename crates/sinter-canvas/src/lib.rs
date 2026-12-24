//! The drawing core of the HTML canvas 2D context.
//!
//! WebCore counterpart: `CanvasRenderingContext2DBase`, `CanvasPath`, `CanvasGradient`
//! and `CanvasPattern`. It follows the HTML standard's "2D rendering context" and knows
//! nothing about JavaScript, the DOM or the window system: a binding maps each method and
//! attribute to one call here. Every argument comes from a page, so all of them are treated
//! as hostile: non-finite numbers are ignored, sizes are limited and nothing panics.
//!
//! tiny-skia rasterises coverage; geometry is flattened and clipped to the bitmap here
//! first, so it only ever sees small coordinates. Shading and compositing are done here,
//! because the standard needs gradients and whole-area operators tiny-skia lacks.

#![forbid(unsafe_code)]

mod canvas;
mod color;
mod composite;
mod geometry;
mod image;
mod paint;
mod path;
mod raster;
mod shadow;
mod state;
mod stroke;
mod svg;

use std::fmt;

pub use canvas::Canvas;
pub use color::Color;
pub use composite::CompositeOp;
pub use geometry::Transform;
pub use image::{Image, ImageData};
pub use paint::{Gradient, Pattern, Repetition, Style};
pub use path::{Path, Radius};
pub use raster::FillRule;
pub use state::{LineCap, LineJoin, State, TextAlign, TextBaseline, TextDirection};

/// Longest side of a canvas. Coordinates stay exact and the same limit as for decoded
/// images applies, so any canvas can be shown.
pub const MAX_SIDE: u32 = 16_384;

/// Largest canvas area in pixels (4096 x 4096, a 64 MiB bitmap). It holds a 4K screen
/// twice over, while a clip, a shadow or a copy of it still fits a small machine.
pub const MAX_AREA: u64 = 4096 * 4096;

/// Why an operation failed. The binding turns these into DOM exceptions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// `IndexSizeError`: negative radius, colour stop outside 0..1, empty image data.
    IndexSize,
    /// `RangeError`: bad radii of `roundRect`.
    Range,
    /// Larger than [`MAX_SIDE`], [`MAX_AREA`] or another limit.
    TooLarge,
    /// The memory could not be allocated.
    OutOfMemory,
    /// Pixel data whose length does not fit its size.
    InvalidData,
    /// The bitmap has no pixels, so it cannot be encoded (`toDataURL` gives `"data:,"`).
    Empty,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::IndexSize => "index or size out of range",
            Self::Range => "value out of range",
            Self::TooLarge => "size exceeds the canvas limits",
            Self::OutOfMemory => "out of memory",
            Self::InvalidData => "pixel data does not match its size",
            Self::Empty => "the bitmap is empty",
        })
    }
}

impl std::error::Error for Error {}

/// A zeroed buffer, or an error where `vec!` would abort the process.
fn alloc(len: usize) -> Result<Vec<u8>, Error> {
    let mut v = Vec::new();
    v.try_reserve_exact(len).map_err(|_| Error::OutOfMemory)?;
    v.resize(len, 0);
    Ok(v)
}
