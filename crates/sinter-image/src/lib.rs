//! Image sniffing and decoding for sinter.
//!
//! WebCore counterpart: `platform/image-decoders` (`ImageDecoder`) and the image
//! MIME sniffing table. Decodes untrusted bytes into premultiplied BGRA8 pixels for
//! Direct2D bitmap upload, with dimension and allocation limits checked first.
//!
//! First draft written by Gemini 4 Neon (see `design/handoff/2026-12-17-image-decoder.md`),
//! reviewed and integrated by Claude Code.

#![forbid(unsafe_code)]

mod svg;

use std::fmt;
use std::io::Cursor;

use image::error::LimitErrorKind;
use image::{ImageError, ImageReader, Limits};

/// Maximum permitted image width or height in pixels.
const MAX_DIMENSION: u32 = 16_384;

/// Maximum permitted total pixel count (`width * height`).
const MAX_PIXELS: u64 = 64_000_000;

/// Maximum decoder memory allocation budget (512 MiB).
const MAX_ALLOC_BYTES: u64 = 512 * 1024 * 1024;

// WHATWG MIME Sniffing §6.1 magic byte patterns for supported image formats.
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
const PNG_IHDR_LEN: &[u8] = &[0, 0, 0, 13];
const PNG_IHDR_TYPE: &[u8] = b"IHDR";
const JPEG_SIGNATURE: &[u8] = &[0xFF, 0xD8, 0xFF];
const GIF87A_SIGNATURE: &[u8] = b"GIF87a";
const GIF89A_SIGNATURE: &[u8] = b"GIF89a";
const ICO_SIGNATURE: &[u8] = &[0x00, 0x00, 0x01, 0x00];
const WEBP_RIFF: &[u8] = b"RIFF";
const WEBP_HEADER: &[u8] = b"WEBPVP";

/// A decoded bitmap ready for Direct2D upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedImage {
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
    /// BGRA8, premultiplied alpha, row-major, stride = width * 4.
    pub pixels: Vec<u8>,
    /// Device pixels per CSS pixel: 1 for raster formats; SVG is rasterized at
    /// [`SVG_DENSITY`] so it stays sharp on high-DPI displays.
    pub density: u32,
}

impl DecodedImage {
    /// Natural size in CSS pixels, used for layout.
    #[must_use]
    pub fn natural_size(&self) -> (f32, f32) {
        let d = self.density.max(1) as f32;
        (self.width as f32 / d, self.height as f32 / d)
    }
}

/// Rasterization density of SVG images (covers displays up to 200 % scaling).
pub const SVG_DENSITY: u32 = 2;

/// Size of an SVG image that declares neither width/height nor a viewBox
/// (the HTML default object size).
const SVG_DEFAULT_SIZE: (f32, f32) = (300.0, 150.0);

/// Supported raster image formats identified by magic bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    /// Portable Network Graphics (`.png`).
    Png,
    /// Joint Photographic Experts Group (`.jpg`, `.jpeg`).
    Jpeg,
    /// Graphics Interchange Format (`.gif`).
    Gif,
    /// WebP image format (`.webp`).
    Webp,
    /// Windows icon (`.ico`); the largest entry is decoded.
    Ico,
}

impl ImageFormat {
    fn to_crate_format(self) -> image::ImageFormat {
        match self {
            Self::Png => image::ImageFormat::Png,
            Self::Jpeg => image::ImageFormat::Jpeg,
            Self::Gif => image::ImageFormat::Gif,
            Self::Webp => image::ImageFormat::WebP,
            Self::Ico => image::ImageFormat::Ico,
        }
    }
}

/// Errors that can occur when decoding untrusted image bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    /// The byte stream does not match any supported image format or uses an
    /// unsupported codec feature.
    Unsupported,
    /// The image dimensions exceed the engine's safety limits.
    TooLarge {
        /// Declared or decoded image width in pixels.
        width: u32,
        /// Declared or decoded image height in pixels.
        height: u32,
    },
    /// The image header or payload is truncated, corrupt, or violates safety limits.
    Malformed(String),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported => write!(f, "unsupported image format"),
            Self::TooLarge { width, height } => {
                write!(f, "image dimensions {width}x{height} exceed safety limits")
            }
            Self::Malformed(reason) => write!(f, "malformed image data: {reason}"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// Identifies the image format strictly from magic bytes following the
/// WHATWG MIME Sniffing Standard (image type pattern matching table).
///
/// Any external `Content-Type` header is ignored, and no leading bytes are
/// skipped. Returns `None` if the prefix does not match PNG, JPEG, GIF, WebP or ICO.
#[must_use]
pub fn sniff(bytes: &[u8]) -> Option<ImageFormat> {
    if bytes.starts_with(PNG_SIGNATURE) {
        Some(ImageFormat::Png)
    } else if bytes.starts_with(JPEG_SIGNATURE) {
        Some(ImageFormat::Jpeg)
    } else if bytes.starts_with(GIF87A_SIGNATURE) || bytes.starts_with(GIF89A_SIGNATURE) {
        Some(ImageFormat::Gif)
    } else if bytes.starts_with(WEBP_RIFF) && bytes.get(8..14) == Some(WEBP_HEADER) {
        Some(ImageFormat::Webp)
    } else if bytes.starts_with(ICO_SIGNATURE) {
        Some(ImageFormat::Ico)
    } else {
        None
    }
}

/// Reads the intrinsic `(width, height)` in pixels from image headers without
/// performing a full pixel decode.
///
/// Returns `None` if the format is unsupported or the header is incomplete or
/// invalid.
#[must_use]
pub fn intrinsic_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if svg::is_svg(bytes) {
        let (w, h) = svg::svg_intrinsic_size(bytes).unwrap_or(SVG_DEFAULT_SIZE);
        return Some((w.ceil() as u32, h.ceil() as u32));
    }
    let format = sniff(bytes)?;
    read_dimensions(bytes, format).ok()
}

/// Decodes untrusted image bytes into premultiplied BGRA8 pixels suitable for
/// Direct2D bitmap upload.
///
/// For animated GIF and animated WebP inputs, only the first frame is decoded.
/// Header dimensions are validated before allocating the full pixel buffer, and
/// `image::Limits` is configured with a 512 MiB allocation ceiling.
///
/// # Errors
///
/// - [`DecodeError::Unsupported`] if magic-byte sniffing fails or the decoder
///   reports an unsupported format feature.
/// - [`DecodeError::TooLarge`] if `width > 16_384`, `height > 16_384`, or
///   `width * height > 64_000_000`.
/// - [`DecodeError::Malformed`] if the image data is corrupt, truncated, has a
///   zero dimension, or exceeds the decoder's memory budget.
pub fn decode(bytes: &[u8]) -> Result<DecodedImage, DecodeError> {
    if svg::is_svg(bytes) {
        return decode_svg(bytes);
    }
    let format = sniff(bytes).ok_or(DecodeError::Unsupported)?;
    let (header_width, header_height) = read_dimensions(bytes, format)?;
    check_dimensions(header_width, header_height)?;

    let mut reader = ImageReader::with_format(Cursor::new(bytes), format.to_crate_format());
    reader.limits(decoder_limits());

    let dynamic = reader
        .decode()
        .map_err(|err| map_image_error(err, header_width, header_height))?;

    let rgba = dynamic.into_rgba8();
    let width = rgba.width();
    let height = rgba.height();
    check_dimensions(width, height)?;

    let mut pixels = rgba.into_raw();
    let expected_len = expected_pixel_bytes(width, height)?;
    if pixels.len() != expected_len {
        return Err(DecodeError::Malformed(format!(
            "decoded buffer length mismatch: expected {expected_len} bytes, got {}",
            pixels.len()
        )));
    }

    rgba_to_premultiplied_bgra_in_place(&mut pixels);

    Ok(DecodedImage {
        width,
        height,
        pixels,
        density: 1,
    })
}

/// Rasterizes an SVG at [`SVG_DENSITY`] device pixels per CSS pixel, falling
/// back to density 1 when the dense bitmap would exceed the size limits.
fn decode_svg(bytes: &[u8]) -> Result<DecodedImage, DecodeError> {
    let (w, h) = svg::svg_intrinsic_size(bytes).unwrap_or(SVG_DEFAULT_SIZE);
    let size = |d: u32| {
        (
            (w * d as f32).ceil().max(1.0) as u32,
            (h * d as f32).ceil().max(1.0) as u32,
        )
    };
    let (dw, dh) = size(SVG_DENSITY);
    match svg::rasterize_svg(bytes, dw, dh) {
        Ok(img) => Ok(DecodedImage {
            density: SVG_DENSITY,
            ..img
        }),
        Err(DecodeError::TooLarge { .. }) => {
            let (w1, h1) = size(1);
            svg::rasterize_svg(bytes, w1, h1)
        }
        Err(e) => Err(e),
    }
}

fn header_limits() -> Limits {
    let mut limits = Limits::no_limits();
    limits.max_alloc = Some(MAX_ALLOC_BYTES);
    limits
}

fn decoder_limits() -> Limits {
    let mut limits = Limits::no_limits();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(MAX_ALLOC_BYTES);
    limits
}

fn check_dimensions(width: u32, height: u32) -> Result<(), DecodeError> {
    if width == 0 || height == 0 {
        return Err(DecodeError::Malformed(format!(
            "image has zero dimension ({width}x{height})"
        )));
    }
    let pixels = u64::from(width).saturating_mul(u64::from(height));
    if width > MAX_DIMENSION || height > MAX_DIMENSION || pixels > MAX_PIXELS {
        return Err(DecodeError::TooLarge { width, height });
    }
    Ok(())
}

fn expected_pixel_bytes(width: u32, height: u32) -> Result<usize, DecodeError> {
    let bytes = u64::from(width)
        .checked_mul(u64::from(height))
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or(DecodeError::TooLarge { width, height })?;

    usize::try_from(bytes).map_err(|_| DecodeError::TooLarge { width, height })
}

fn read_dimensions(bytes: &[u8], format: ImageFormat) -> Result<(u32, u32), DecodeError> {
    match format {
        ImageFormat::Png => read_png_ihdr_dimensions(bytes),
        ImageFormat::Gif => match read_gif_lsd_dimensions(bytes)? {
            Some(dims) => Ok(dims),
            None => read_dimensions_with_image(bytes, format),
        },
        ImageFormat::Jpeg | ImageFormat::Webp | ImageFormat::Ico => {
            read_dimensions_with_image(bytes, format)
        }
    }
}

/// Parses width and height directly from the mandatory leading PNG `IHDR` chunk
/// without allocating memory or requiring subsequent `IDAT` chunks.
fn read_png_ihdr_dimensions(bytes: &[u8]) -> Result<(u32, u32), DecodeError> {
    if bytes.len() < 33 {
        return Err(DecodeError::Malformed("truncated PNG header".to_owned()));
    }
    if bytes.get(8..12) != Some(PNG_IHDR_LEN) || bytes.get(12..16) != Some(PNG_IHDR_TYPE) {
        return Err(DecodeError::Malformed(
            "PNG missing valid leading IHDR chunk".to_owned(),
        ));
    }

    let width = read_be_u32(bytes, 16)
        .ok_or_else(|| DecodeError::Malformed("truncated PNG width".to_owned()))?;
    let height = read_be_u32(bytes, 20)
        .ok_or_else(|| DecodeError::Malformed("truncated PNG height".to_owned()))?;

    let ihdr_fields = bytes
        .get(24..29)
        .ok_or_else(|| DecodeError::Malformed("truncated PNG IHDR fields".to_owned()))?;
    let &[bit_depth, color_type, compression, filter, interlace] = ihdr_fields else {
        return Err(DecodeError::Malformed(
            "truncated PNG IHDR fields".to_owned(),
        ));
    };

    let valid_color_depth = matches!(
        (color_type, bit_depth),
        (0, 1 | 2 | 4 | 8 | 16) | (2 | 4 | 6, 8 | 16) | (3, 1 | 2 | 4 | 8)
    );
    if !valid_color_depth || compression != 0 || filter != 0 || interlace > 1 {
        return Err(DecodeError::Malformed(
            "invalid PNG IHDR parameters".to_owned(),
        ));
    }
    if width == 0 || height == 0 {
        return Err(DecodeError::Malformed(format!(
            "PNG has zero dimension ({width}x{height})"
        )));
    }

    Ok((width, height))
}

/// Reads the Logical Screen Descriptor dimensions from a GIF header.
///
/// Returns `Ok(None)` if either logical screen dimension is zero so the caller
/// can fall back to the full decoder header parser.
fn read_gif_lsd_dimensions(bytes: &[u8]) -> Result<Option<(u32, u32)>, DecodeError> {
    if bytes.len() < 13 {
        return Err(DecodeError::Malformed("truncated GIF header".to_owned()));
    }
    let width = read_le_u16(bytes, 6)
        .ok_or_else(|| DecodeError::Malformed("truncated GIF width".to_owned()))?;
    let height = read_le_u16(bytes, 8)
        .ok_or_else(|| DecodeError::Malformed("truncated GIF height".to_owned()))?;

    if width == 0 || height == 0 {
        return Ok(None);
    }
    Ok(Some((u32::from(width), u32::from(height))))
}

fn read_dimensions_with_image(
    bytes: &[u8],
    format: ImageFormat,
) -> Result<(u32, u32), DecodeError> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format.to_crate_format());
    reader.limits(header_limits());

    let (width, height) = reader
        .into_dimensions()
        .map_err(|err| DecodeError::Malformed(err.to_string()))?;

    if width == 0 || height == 0 {
        return Err(DecodeError::Malformed(format!(
            "image has zero dimension ({width}x{height})"
        )));
    }

    Ok((width, height))
}

fn read_be_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let slice = bytes.get(offset..end)?;
    let arr: [u8; 4] = slice.try_into().ok()?;
    Some(u32::from_be_bytes(arr))
}

fn read_le_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let end = offset.checked_add(2)?;
    let slice = bytes.get(offset..end)?;
    let arr: [u8; 2] = slice.try_into().ok()?;
    Some(u16::from_le_bytes(arr))
}

fn map_image_error(err: ImageError, width: u32, height: u32) -> DecodeError {
    match err {
        ImageError::Unsupported(_) => DecodeError::Unsupported,
        ImageError::Limits(limit_err) => {
            if limit_err.kind() == LimitErrorKind::DimensionError {
                DecodeError::TooLarge { width, height }
            } else {
                DecodeError::Malformed(limit_err.to_string())
            }
        }
        other => DecodeError::Malformed(other.to_string()),
    }
}

#[inline]
fn premultiply_channel(channel: u8, alpha: u8) -> u8 {
    // Maximum intermediate value is 255 * 255 + 127 = 65_152 <= u16::MAX,
    // and the quotient is at most 255 <= u8::MAX.
    ((u16::from(channel) * u16::from(alpha) + 127) / 255) as u8
}

fn rgba_to_premultiplied_bgra_in_place(pixels: &mut [u8]) {
    for chunk in pixels
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .map(|c| c.as_mut_slice())
    {
        if let [c0, c1, c2, c3] = chunk {
            let r = *c0;
            let g = *c1;
            let b = *c2;
            let a = *c3;
            match a {
                0 => {
                    *c0 = 0;
                    *c1 = 0;
                    *c2 = 0;
                }
                255 => {
                    *c0 = b;
                    *c1 = g;
                    *c2 = r;
                }
                _ => {
                    *c0 = premultiply_channel(b, a);
                    *c1 = premultiply_channel(g, a);
                    *c2 = premultiply_channel(r, a);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFF_u32;
        for &byte in data {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }

    fn adler32(data: &[u8]) -> u32 {
        const MOD_ADLER: u32 = 65_521;
        let mut s1: u32 = 1;
        let mut s2: u32 = 0;
        for &byte in data {
            s1 = (s1 + u32::from(byte)) % MOD_ADLER;
            s2 = (s2 + s1) % MOD_ADLER;
        }
        (s2 << 16) | s1
    }

    fn push_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
        let len = u32::try_from(data.len()).unwrap_or(0);
        out.extend_from_slice(&len.to_be_bytes());
        let crc_start = out.len();
        out.extend_from_slice(chunk_type);
        out.extend_from_slice(data);
        let crc = crc32(&out[crc_start..]);
        out.extend_from_slice(&crc.to_be_bytes());
    }

    /// Builds a valid uncompressed RGBA8 PNG from raw pixels using a single
    /// stored DEFLATE block (no encoder feature required).
    fn build_rgba_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
        let row_bytes = (width as usize) * 4;
        assert_eq!(rgba.len(), row_bytes * (height as usize));

        let mut raw = Vec::with_capacity((row_bytes + 1) * (height as usize));
        for row in rgba.chunks_exact(row_bytes) {
            raw.push(0); // Filter type 0 (None)
            raw.extend_from_slice(row);
        }

        let raw_len = u16::try_from(raw.len()).unwrap_or(0);
        assert_eq!(usize::from(raw_len), raw.len());

        let mut zlib = Vec::with_capacity(2 + 5 + raw.len() + 4);
        zlib.extend_from_slice(&[0x78, 0x01]); // Zlib header: deflate, 32K window
        zlib.push(0x01); // BFINAL=1, BTYPE=00 (stored)
        zlib.extend_from_slice(&raw_len.to_le_bytes());
        zlib.extend_from_slice(&(!raw_len).to_le_bytes());
        zlib.extend_from_slice(&raw);
        zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

        let mut png = Vec::new();
        png.extend_from_slice(PNG_SIGNATURE);

        let mut ihdr = [0_u8; 13];
        ihdr[0..4].copy_from_slice(&width.to_be_bytes());
        ihdr[4..8].copy_from_slice(&height.to_be_bytes());
        ihdr[8] = 8; // Bit depth
        ihdr[9] = 6; // Color type: RGBA
        push_png_chunk(&mut png, b"IHDR", &ihdr);
        push_png_chunk(&mut png, b"IDAT", &zlib);
        push_png_chunk(&mut png, b"IEND", &[]);
        png
    }

    /// Builds a structurally valid PNG header claiming arbitrary dimensions
    /// without allocating pixel data.
    fn build_forged_png_header(width: u32, height: u32) -> Vec<u8> {
        let mut png = Vec::new();
        png.extend_from_slice(PNG_SIGNATURE);

        let mut ihdr = [0_u8; 13];
        ihdr[0..4].copy_from_slice(&width.to_be_bytes());
        ihdr[4..8].copy_from_slice(&height.to_be_bytes());
        ihdr[8] = 8;
        ihdr[9] = 6;
        push_png_chunk(&mut png, b"IHDR", &ihdr);
        push_png_chunk(&mut png, b"IDAT", &[]);
        push_png_chunk(&mut png, b"IEND", &[]);
        png
    }

    #[test]
    fn sniff_supported_and_unsupported_formats() {
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\n"), Some(ImageFormat::Png));
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF]), Some(ImageFormat::Jpeg));
        assert_eq!(sniff(b"GIF87a"), Some(ImageFormat::Gif));
        assert_eq!(sniff(b"GIF89a"), Some(ImageFormat::Gif));
        assert_eq!(
            sniff(b"RIFF\x24\x00\x00\x00WEBPVP"),
            Some(ImageFormat::Webp)
        );
        assert_eq!(
            sniff(b"RIFF\x00\x00\x00\x00WEBPVP8X"),
            Some(ImageFormat::Webp)
        );

        // Unsupported or truncated signatures must return None.
        assert_eq!(sniff(&[]), None);
        assert_eq!(sniff(b"\x89PNG\r\n\x1a"), None);
        assert_eq!(sniff(&[0xFF, 0xD8]), None);
        assert_eq!(sniff(b"GIF99a"), None);
        assert_eq!(sniff(b"RIFF\x00\x00\x00\x00WEBP"), None);
        assert_eq!(sniff(b"RIFF\x00\x00\x00\x00WAVEfmt "), None);
        assert_eq!(sniff(b"BM\x00\x00\x00\x00"), None);
        assert_eq!(sniff(&[0x00, 0x00, 0x02, 0x00]), None, "cursor file");
        assert_eq!(
            sniff(&[0x00, 0x00, 0x01, 0x00, 0x01]),
            Some(ImageFormat::Ico)
        );
        assert_eq!(sniff(b" \x89PNG\r\n\x1a\n"), None);
    }

    #[test]
    fn decode_tiny_png() {
        // 2x1 PNG: opaque (R=255, G=128, B=0, A=255) and transparent (R=255, G=255, B=255, A=0).
        let png = build_rgba_png(2, 1, &[255, 128, 0, 255, 255, 255, 255, 0]);
        assert_eq!(sniff(&png), Some(ImageFormat::Png));
        assert_eq!(intrinsic_size(&png), Some((2, 1)));

        let decoded = match decode(&png) {
            Ok(img) => img,
            Err(err) => panic!("expected tiny PNG to decode, got error: {err}"),
        };
        assert_eq!(decoded.width, 2);
        assert_eq!(decoded.height, 1);
        assert_eq!(decoded.pixels, vec![0, 128, 255, 255, 0, 0, 0, 0]);
    }

    #[test]
    fn premultiply_half_transparent_pixel() {
        // Test both exact formula (c * a + 127) / 255 and BGRA channel ordering:
        // Pixel 0: RGBA(200, 100, 50, 128) -> BGRA(25, 50, 100, 128)
        // Pixel 1: RGBA(255, 127, 1, 128)  -> BGRA(1, 64, 128, 128) (exercises +127 rounding)
        let png = build_rgba_png(2, 1, &[200, 100, 50, 128, 255, 127, 1, 128]);
        let decoded = match decode(&png) {
            Ok(img) => img,
            Err(err) => panic!("expected half-transparent PNG to decode, got error: {err}"),
        };
        assert_eq!(decoded.width, 2);
        assert_eq!(decoded.height, 1);
        assert_eq!(decoded.pixels, vec![25, 50, 100, 128, 1, 64, 128, 128]);
    }

    #[test]
    fn decode_tiny_gif_and_first_frame_only() {
        // Hand-written 1x1 GIF89a with two frames:
        // Frame 1 = palette index 0 (Red: 255, 0, 0)
        // Frame 2 = palette index 1 (Blue: 0, 0, 255)
        let gif: &[u8] = &[
            // Header: "GIF89a"
            b'G', b'I', b'F', b'8', b'9', b'a',
            // Logical Screen Descriptor: 1x1, GCT present (2 entries)
            0x01, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00, // Global Color Table: [Red, Blue]
            0xFF, 0x00, 0x00, 0x00, 0x00, 0xFF,
            // Frame 1 Graphic Control Extension (100ms delay)
            0x21, 0xF9, 0x04, 0x00, 0x0A, 0x00, 0x00, 0x00,
            // Frame 1 Image Descriptor: 1x1 at (0, 0)
            0x2C, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00,
            // Frame 1 LZW data: min_code_size=2, codes [Clear(4), 0, EOI(5)]
            0x02, 0x02, 0x44, 0x01, 0x00,
            // Frame 2 Graphic Control Extension (100ms delay)
            0x21, 0xF9, 0x04, 0x00, 0x0A, 0x00, 0x00, 0x00,
            // Frame 2 Image Descriptor: 1x1 at (0, 0)
            0x2C, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00,
            // Frame 2 LZW data: min_code_size=2, codes [Clear(4), 1, EOI(5)]
            0x02, 0x02, 0x4C, 0x01, 0x00, // Trailer
            0x3B,
        ];

        assert_eq!(sniff(gif), Some(ImageFormat::Gif));
        assert_eq!(intrinsic_size(gif), Some((1, 1)));

        let decoded = match decode(gif) {
            Ok(img) => img,
            Err(err) => panic!("expected tiny GIF to decode, got error: {err}"),
        };
        assert_eq!(decoded.width, 1);
        assert_eq!(decoded.height, 1);
        // First frame is Red (R=255, G=0, B=0, A=255) -> BGRA [0, 0, 255, 255].
        assert_eq!(decoded.pixels, vec![0, 0, 255, 255]);
    }

    #[test]
    fn reject_too_large_forged_png_headers() {
        let forged = build_forged_png_header(100_000, 100_000);
        assert_eq!(intrinsic_size(&forged), Some((100_000, 100_000)));
        assert_eq!(
            decode(&forged),
            Err(DecodeError::TooLarge {
                width: 100_000,
                height: 100_000,
            })
        );

        // Within per-axis limit (<= 16_384) but exceeds total pixel limit (> 64_000_000).
        let over_pixel_budget = build_forged_png_header(10_000, 10_000);
        assert_eq!(
            decode(&over_pixel_budget),
            Err(DecodeError::TooLarge {
                width: 10_000,
                height: 10_000,
            })
        );
    }

    #[test]
    fn reject_garbage_and_corrupt_inputs() {
        assert_eq!(decode(&[]), Err(DecodeError::Unsupported));
        assert_eq!(intrinsic_size(&[]), None);

        let garbage = b"definitely not a valid image payload";
        assert_eq!(decode(garbage), Err(DecodeError::Unsupported));
        assert_eq!(intrinsic_size(garbage), None);

        let corrupt_png = b"\x89PNG\r\n\x1a\nnot a valid ihdr chunk at all!!";
        assert!(matches!(
            decode(corrupt_png),
            Err(DecodeError::Malformed(_))
        ));
        assert_eq!(intrinsic_size(corrupt_png), None);

        let corrupt_jpeg = &[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x01, 0xFF];
        assert!(matches!(
            decode(corrupt_jpeg),
            Err(DecodeError::Malformed(_))
        ));

        let err = DecodeError::TooLarge {
            width: 100_000,
            height: 100_000,
        };
        let as_std_error: &dyn std::error::Error = &err;
        assert!(!as_std_error.to_string().is_empty());
    }

    #[test]
    fn svg_decodes_at_double_density() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="8"><rect width="12" height="8" fill="#00f"/></svg>"##;
        assert_eq!(intrinsic_size(svg), Some((12, 8)));
        let img = decode(svg).expect("svg decodes");
        assert_eq!((img.width, img.height, img.density), (24, 16, SVG_DENSITY));
        assert_eq!(img.natural_size(), (12.0, 8.0));
        assert_eq!(&img.pixels[..4], &[255, 0, 0, 255], "blue in BGRA");
        let unsized_svg = br#"<svg xmlns="http://www.w3.org/2000/svg"><circle r="5"/></svg>"#;
        assert_eq!(
            decode(unsized_svg).expect("svg").natural_size(),
            (300.0, 150.0)
        );
    }
}
