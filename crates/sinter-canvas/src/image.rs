//! Image sources, `ImageData` and PNG encoding.

use std::sync::Arc;

use crate::color::{premultiply, unpremultiply};
use crate::{Error, MAX_AREA, MAX_SIDE, alloc};

/// Largest source image, the limit of the image decoder.
const MAX_IMAGE_AREA: u64 = 64_000_000;

fn byte_len(width: u32, height: u32, max_area: u64) -> Result<usize, Error> {
    let area = u64::from(width) * u64::from(height);
    if area > max_area {
        return Err(Error::TooLarge);
    }
    Ok(area as usize * 4)
}

/// An RGBA picture to draw: an image, a video frame or a canvas. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Image {
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// Premultiplied RGBA.
    pub(crate) data: Arc<Vec<u8>>,
}

impl Image {
    fn convert(
        width: u32,
        height: u32,
        source: &[u8],
        f: impl Fn([u8; 4]) -> [u8; 4],
    ) -> Result<Self, Error> {
        let len = byte_len(width, height, MAX_IMAGE_AREA)?;
        if source.len() != len {
            return Err(Error::InvalidData);
        }
        let mut data = alloc(len)?;
        let from = source.as_chunks::<4>().0;
        for (to, from) in data.as_chunks_mut::<4>().0.iter_mut().zip(from) {
            *to = f(*from);
        }
        Ok(Self {
            width,
            height,
            data: Arc::new(data),
        })
    }

    /// From RGBA rows with straight alpha.
    ///
    /// # Errors
    /// If the size is too large or does not match the data.
    pub fn from_rgba(width: u32, height: u32, rgba: &[u8]) -> Result<Self, Error> {
        Self::convert(width, height, rgba, premultiply)
    }

    /// From RGBA rows with premultiplied alpha.
    ///
    /// # Errors
    /// If the size is too large or does not match the data.
    pub fn from_premultiplied_rgba(width: u32, height: u32, rgba: &[u8]) -> Result<Self, Error> {
        Self::convert(width, height, rgba, |p| p)
    }

    /// From BGRA rows with premultiplied alpha, the form `sinter-image` decodes to.
    ///
    /// # Errors
    /// If the size is too large or does not match the data.
    pub fn from_premultiplied_bgra(width: u32, height: u32, bgra: &[u8]) -> Result<Self, Error> {
        Self::convert(width, height, bgra, |[b, g, r, a]| [r, g, b, a])
    }

    /// Width in pixels.
    #[must_use]
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels.
    #[must_use]
    pub fn height(&self) -> u32 {
        self.height
    }

    /// The pixels: RGBA rows with premultiplied alpha.
    #[must_use]
    pub fn premultiplied_pixels(&self) -> &[u8] {
        &self.data
    }

    /// The pixel at a position inside the image.
    pub(crate) fn texel(&self, x: u32, y: u32) -> [u8; 4] {
        let i = (y as usize * self.width as usize + x as usize) * 4;
        match self.data.get(i..i + 4) {
            Some(p) => [p[0], p[1], p[2], p[3]],
            None => [0; 4],
        }
    }
}

/// `ImageData`: RGBA rows with straight alpha.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageData {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// `width * height * 4` bytes; the page may change them.
    pub data: Vec<u8>,
}

impl ImageData {
    /// `createImageData(sw, sh)`: transparent black; negative sizes count as positive.
    ///
    /// # Errors
    /// [`Error::IndexSize`] for a size of zero, or if it is too large.
    pub fn new(sw: i32, sh: i32) -> Result<Self, Error> {
        if sw == 0 || sh == 0 {
            return Err(Error::IndexSize);
        }
        let (width, height) = (sw.unsigned_abs(), sh.unsigned_abs());
        let len = byte_len(width, height, MAX_AREA)?;
        Ok(Self {
            width,
            height,
            data: alloc(len)?,
        })
    }
}

/// Whether a canvas may have this size.
pub(crate) fn canvas_len(width: u32, height: u32) -> Result<usize, Error> {
    if width > MAX_SIDE || height > MAX_SIDE {
        return Err(Error::TooLarge);
    }
    byte_len(width, height, MAX_AREA)
}

/// Encodes premultiplied pixels as a PNG.
pub(crate) fn encode_png(width: u32, height: u32, premultiplied: &[u8]) -> Result<Vec<u8>, Error> {
    if width == 0 || height == 0 {
        return Err(Error::Empty);
    }
    let mut straight = alloc(premultiplied.len())?;
    let pixels = premultiplied.as_chunks::<4>().0;
    for (to, p) in straight.as_chunks_mut::<4>().0.iter_mut().zip(pixels) {
        *to = unpremultiply(*p);
    }
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|_| Error::InvalidData)?;
    writer
        .write_image_data(&straight)
        .map_err(|_| Error::InvalidData)?;
    writer.finish().map_err(|_| Error::InvalidData)?;
    Ok(out)
}
