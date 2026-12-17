//! SVG sniffing, intrinsic sizing, and rasterization for sinter.
//!
//! Cargo.toml dependency (no text, system fonts, memmap fonts, or raster images):
//! ```toml
//! resvg = { version = "0.45", default-features = false }
//! ```
//!
//! Parses untrusted SVG byte streams with [`resvg::usvg`] using hardened options
//! (no filesystem access and no nested `<image>` resolution) and rasterizes them
//! via [`resvg::render`] into premultiplied BGRA8 [`DecodedImage`] buffers.

use std::sync::Arc;

use resvg::tiny_skia;
use resvg::usvg;

use crate::{DecodeError, DecodedImage};

/// Maximum permitted raw SVG input size in bytes (8 MiB).
const MAX_SVG_BYTES: usize = 8 * 1024 * 1024;

/// Maximum permitted rasterization width or height in device pixels.
const MAX_SVG_DIMENSION: u32 = 8_192;

/// Maximum permitted rasterization area (`width * height`) in device pixels.
const MAX_SVG_AREA: u64 = 32_000_000;

/// Maximum leading byte window scanned by [`is_svg`].
const SNIFF_WINDOW_BYTES: usize = 1024;

/// UTF-8 Byte Order Mark prefix.
const UTF8_BOM: &[u8] = b"\xEF\xBB\xBF";

/// Gzip magic header rejected to prevent unbounded `.svgz` decompression.
const GZIP_SIGNATURE: &[u8] = &[0x1F, 0x8B];

/// First probe `default_size` used by [`svg_intrinsic_size`] to test whether
/// `usvg` derived document dimensions from the SVG itself.
const PROBE_SIZE_A: (f32, f32) = (100.0, 100.0);

/// Second probe `default_size` (distinct on both axes from [`PROBE_SIZE_A`])
/// used by [`svg_intrinsic_size`] to detect fallback to `Options::default_size`.
const PROBE_SIZE_B: (f32, f32) = (200.0, 300.0);

/// Alignment along a single axis for SVG `preserveAspectRatio`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AlignAxis {
    /// Align minimum coordinate (`xMin` / `YMin`).
    Min,
    /// Center along the axis (`xMid` / `YMid`).
    Mid,
    /// Align maximum coordinate (`xMax` / `YMax`).
    Max,
}

/// Scaling mode for uniform SVG `preserveAspectRatio` alignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MeetOrSlice {
    /// Scale uniformly so the entire viewport fits inside the target (`meet`).
    Meet,
    /// Scale uniformly so the target is completely covered (`slice`).
    Slice,
}

/// Parsed root `<svg>` `preserveAspectRatio` directive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PreserveAspectRatio {
    /// Non-uniform scaling to fill the target viewport (`none`).
    None,
    /// Uniform scaling with axis alignment and `meet`/`slice` behavior.
    Align {
        /// Horizontal alignment.
        x: AlignAxis,
        /// Vertical alignment.
        y: AlignAxis,
        /// Whether to fit within (`Meet`) or cover (`Slice`) the target.
        mode: MeetOrSlice,
    },
}

impl Default for PreserveAspectRatio {
    /// Returns the SVG specification default (`xMidYMid meet`).
    fn default() -> Self {
        Self::Align {
            x: AlignAxis::Mid,
            y: AlignAxis::Mid,
            mode: MeetOrSlice::Meet,
        }
    }
}

/// True if the bytes look like an SVG document: after an optional UTF-8 BOM and
/// whitespace, starts with `<svg` or with `<?xml`/`<!--`/`<!DOCTYPE svg` and
/// contains `<svg` within the first 1024 bytes.
#[must_use]
pub(crate) fn is_svg(bytes: &[u8]) -> bool {
    let head_len = bytes.len().min(SNIFF_WINDOW_BYTES);
    let Some(head) = bytes.get(..head_len) else {
        return false;
    };
    let without_bom = head.strip_prefix(UTF8_BOM).unwrap_or(head);
    let trimmed = trim_ascii_whitespace_start(without_bom);

    if starts_with_svg_tag(trimmed) {
        return true;
    }

    let has_allowed_prolog = trimmed.starts_with(b"<?xml")
        || trimmed.starts_with(b"<!--")
        || starts_with_doctype_svg(trimmed);

    has_allowed_prolog && contains_svg_tag(trimmed)
}

/// Intrinsic size in CSS px from the root `width`/`height` attributes; if
/// missing, from `viewBox`; if neither, `None`. Parses the tree with `usvg`.
///
/// Returns `None` if the input exceeds 8 MiB, is not valid UTF-8 SVG markup, or
/// does not define a definite intrinsic size on both axes.
#[must_use]
pub(crate) fn svg_intrinsic_size(bytes: &[u8]) -> Option<(f32, f32)> {
    let text = validate_svg_input(bytes).ok()?;

    // usvg falls back to the content's bounding box (or `default_size`) when the
    // root has no size, so require an explicit absolute width/height or a viewBox.
    let attrs = find_svg_start_tag_attrs(text)?;
    let absolute = |name: &str| {
        find_attribute_value(attrs, name).is_some_and(|v| !v.trim_ascii_end().ends_with('%'))
    };
    if !(absolute("width") && absolute("height"))
        && find_attribute_value(attrs, "viewBox").is_none()
    {
        return None;
    }

    let opts_a = build_usvg_options(PROBE_SIZE_A)?;
    let tree_a = usvg::Tree::from_str(text, &opts_a).ok()?;
    let size_a = tree_a.size();

    let opts_b = build_usvg_options(PROBE_SIZE_B)?;
    let tree_b = usvg::Tree::from_str(text, &opts_b).ok()?;
    let size_b = tree_b.size();

    let width = size_a.width();
    let height = size_a.height();
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return None;
    }

    // `usvg` always substitutes `Options::default_size` when neither definite
    // `width`/`height` nor `viewBox` supplies an axis length. Comparing two
    // distinct `default_size` probes detects any fallback to `default_size`.
    if width.to_bits() != size_b.width().to_bits() || height.to_bits() != size_b.height().to_bits()
    {
        return None;
    }

    Some((width, height))
}

/// Rasterizes an SVG document so the output buffer is exactly `width` x `height`
/// device pixels in premultiplied BGRA8 format.
///
/// Scales non-uniformly only when the root `<svg>` element permits it via
/// `preserveAspectRatio="none"`; otherwise applies the root element's
/// `preserveAspectRatio` alignment (defaulting to `xMidYMid meet`) while `usvg`
/// handles `viewBox` normalization.
///
/// # Errors
///
/// - [`DecodeError::TooLarge`] if `width > 8192`, `height > 8192`, or
///   `width * height > 32_000_000`.
/// - [`DecodeError::Malformed`] if `width` or `height` is `0`, `bytes` exceeds
///   8 MiB, `bytes` is invalid or malformed SVG markup, or pixmap allocation
///   fails.
pub(crate) fn rasterize_svg(
    bytes: &[u8],
    width: u32,
    height: u32,
) -> Result<DecodedImage, DecodeError> {
    check_target_dimensions(width, height)?;
    let text = validate_svg_input(bytes)?;

    let target_default = (width as f32, height as f32);
    let options = build_usvg_options(target_default).ok_or_else(|| {
        DecodeError::Malformed(format!("invalid SVG target dimensions ({width}x{height})"))
    })?;

    let tree = usvg::Tree::from_str(text, &options)
        .map_err(|err| DecodeError::Malformed(format!("SVG parse failed: {err}")))?;

    let aspect = parse_root_preserve_aspect_ratio(text);
    let transform = compute_render_transform(tree.size(), width, height, aspect)?;

    let expected_len = expected_pixel_bytes(width, height)?;
    let mut pixmap = tiny_skia::Pixmap::new(width, height).ok_or_else(|| {
        DecodeError::Malformed(format!("failed to allocate {width}x{height} SVG pixmap"))
    })?;

    resvg::render(&tree, transform, &mut pixmap.as_mut());

    let mut pixels = pixmap.take();
    if pixels.len() != expected_len {
        return Err(DecodeError::Malformed(format!(
            "rasterized SVG buffer length mismatch: expected {expected_len} bytes, got {}",
            pixels.len()
        )));
    }

    rgba_to_bgra_in_place(&mut pixels);

    Ok(DecodedImage {
        width,
        height,
        pixels,
        density: 1,
    })
}

/// Validates input byte length, rejects gzipped `.svgz`, validates UTF-8, and
/// strips an optional leading UTF-8 BOM.
fn validate_svg_input(bytes: &[u8]) -> Result<&str, DecodeError> {
    if bytes.len() > MAX_SVG_BYTES {
        return Err(DecodeError::Malformed(format!(
            "SVG input size {} exceeds {} byte limit",
            bytes.len(),
            MAX_SVG_BYTES
        )));
    }
    if bytes.starts_with(GZIP_SIGNATURE) {
        return Err(DecodeError::Malformed(
            "compressed SVGZ input is not supported".to_owned(),
        ));
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|err| DecodeError::Malformed(format!("SVG input is not valid UTF-8: {err}")))?;
    Ok(text.strip_prefix('\u{FEFF}').unwrap_or(text))
}

/// Validates requested rasterization dimensions against zero, per-axis, and
/// total pixel area limits.
fn check_target_dimensions(width: u32, height: u32) -> Result<(), DecodeError> {
    if width == 0 || height == 0 {
        return Err(DecodeError::Malformed(format!(
            "SVG rasterization target has zero dimension ({width}x{height})"
        )));
    }
    let area = u64::from(width).saturating_mul(u64::from(height));
    if width > MAX_SVG_DIMENSION || height > MAX_SVG_DIMENSION || area > MAX_SVG_AREA {
        return Err(DecodeError::TooLarge { width, height });
    }
    Ok(())
}

/// Computes the expected BGRA8 byte length (`width * height * 4`) with overflow
/// checks.
fn expected_pixel_bytes(width: u32, height: u32) -> Result<usize, DecodeError> {
    let byte_count = u64::from(width)
        .checked_mul(u64::from(height))
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or(DecodeError::TooLarge { width, height })?;

    usize::try_from(byte_count).map_err(|_| DecodeError::TooLarge { width, height })
}

/// Image data-URI resolver that discards all embedded raster and SVG images.
fn ignore_image_data(
    _mime: &str,
    _data: Arc<Vec<u8>>,
    _opts: &usvg::Options<'_>,
) -> Option<usvg::ImageKind> {
    None
}

/// Image href resolver that discards all external and relative `<image>` links.
fn ignore_image_string(_href: &str, _opts: &usvg::Options<'_>) -> Option<usvg::ImageKind> {
    None
}

/// Constructs hardened `usvg::Options` with `resources_dir` disabled and a
/// no-op image href resolver so untrusted SVGs cannot read files or embed
/// nested images.
fn build_usvg_options(default_size: (f32, f32)) -> Option<usvg::Options<'static>> {
    let default_size = usvg::Size::from_wh(default_size.0, default_size.1)?;
    Some(usvg::Options {
        resources_dir: None,
        default_size,
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(ignore_image_data),
            resolve_string: Box::new(ignore_image_string),
        },
        ..usvg::Options::default()
    })
}

/// Computes the `tiny_skia::Transform` mapping `tree_size` into the
/// `target_width` x `target_height` pixmap according to `aspect`.
fn compute_render_transform(
    tree_size: usvg::Size,
    target_width: u32,
    target_height: u32,
    aspect: PreserveAspectRatio,
) -> Result<tiny_skia::Transform, DecodeError> {
    let src_w = tree_size.width();
    let src_h = tree_size.height();
    if !src_w.is_finite() || !src_h.is_finite() || src_w <= 0.0 || src_h <= 0.0 {
        return Err(DecodeError::Malformed(
            "SVG tree has non-positive or non-finite size".to_owned(),
        ));
    }

    let dst_w = target_width as f32;
    let dst_h = target_height as f32;
    let sx = dst_w / src_w;
    let sy = dst_h / src_h;
    if !sx.is_finite() || !sy.is_finite() || sx <= 0.0 || sy <= 0.0 {
        return Err(DecodeError::Malformed(
            "SVG scale transform is non-positive or non-finite".to_owned(),
        ));
    }

    let transform = match aspect {
        PreserveAspectRatio::None => tiny_skia::Transform::from_scale(sx, sy),
        PreserveAspectRatio::Align { x, y, mode } => {
            let scale = match mode {
                MeetOrSlice::Meet => sx.min(sy),
                MeetOrSlice::Slice => sx.max(sy),
            };
            let tx = align_offset(dst_w, src_w * scale, x);
            let ty = align_offset(dst_h, src_h * scale, y);
            tiny_skia::Transform::from_row(scale, 0.0, 0.0, scale, tx, ty)
        }
    };

    Ok(transform)
}

/// Computes the translation offset along one axis for `preserveAspectRatio`.
fn align_offset(target: f32, scaled: f32, axis: AlignAxis) -> f32 {
    match axis {
        AlignAxis::Min => 0.0,
        AlignAxis::Mid => (target - scaled) * 0.5,
        AlignAxis::Max => target - scaled,
    }
}

/// Converts premultiplied RGBA8 pixels to premultiplied BGRA8 in place by
/// swapping the red and blue channels of each 4-byte pixel.
fn rgba_to_bgra_in_place(pixels: &mut [u8]) {
    for [r, _g, b, _a] in pixels.as_chunks_mut::<4>().0 {
        std::mem::swap(r, b);
    }
}

/// Strips leading ASCII whitespace bytes from a slice.
fn trim_ascii_whitespace_start(mut bytes: &[u8]) -> &[u8] {
    while let Some((&first, rest)) = bytes.split_first() {
        if first.is_ascii_whitespace() {
            bytes = rest;
        } else {
            break;
        }
    }
    bytes
}

/// Returns `true` if `bytes` begins with an `<svg` element opening token.
fn starts_with_svg_tag(bytes: &[u8]) -> bool {
    let Some(rest) = bytes.strip_prefix(b"<svg") else {
        return false;
    };
    match rest.first() {
        None => true,
        Some(&b) => b.is_ascii_whitespace() || b == b'>' || b == b'/' || b == b':',
    }
}

/// Returns `true` if `bytes` begins with `<!DOCTYPE svg` (ASCII
/// case-insensitive, allowing one or more ASCII whitespace bytes between
/// `<!DOCTYPE` and `svg`).
fn starts_with_doctype_svg(bytes: &[u8]) -> bool {
    let Some(prefix) = bytes.get(..9) else {
        return false;
    };
    if !prefix.eq_ignore_ascii_case(b"<!DOCTYPE") {
        return false;
    }
    let Some(after_doctype) = bytes.get(9..) else {
        return false;
    };
    let trimmed = trim_ascii_whitespace_start(after_doctype);
    if trimmed.len() == after_doctype.len() {
        return false;
    }
    let Some(svg_tok) = trimmed.get(..3) else {
        return false;
    };
    if !svg_tok.eq_ignore_ascii_case(b"svg") {
        return false;
    }
    match trimmed.get(3) {
        None => true,
        Some(&b) => b.is_ascii_whitespace() || b == b'>' || b == b'[',
    }
}

/// Returns `true` if an `<svg` opening token appears anywhere in `bytes`.
fn contains_svg_tag(mut bytes: &[u8]) -> bool {
    while let Some(pos) = bytes.iter().position(|&b| b == b'<') {
        let Some(candidate) = bytes.get(pos..) else {
            return false;
        };
        if starts_with_svg_tag(candidate) {
            return true;
        }
        let Some(next) = candidate.get(1..) else {
            return false;
        };
        bytes = next;
    }
    false
}

/// Returns `true` if `s` starts with ASCII `prefix` ignoring ASCII case.
fn starts_with_ascii_case_insensitive(s: &str, prefix: &str) -> bool {
    s.as_bytes()
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
}

/// Parses the root `<svg>` element's `preserveAspectRatio` attribute, falling
/// back to the SVG default (`xMidYMid meet`) when absent or invalid.
fn parse_root_preserve_aspect_ratio(text: &str) -> PreserveAspectRatio {
    let Some(attrs) = find_svg_start_tag_attrs(text) else {
        return PreserveAspectRatio::default();
    };
    let Some(value) = find_attribute_value(attrs, "preserveAspectRatio") else {
        return PreserveAspectRatio::default();
    };
    parse_preserve_aspect_ratio_value(value)
}

/// Locates the attribute substring inside the root `<svg ...>` start tag after
/// skipping any XML comments, processing instructions, and `<!DOCTYPE ...>`.
fn find_svg_start_tag_attrs(mut rest: &str) -> Option<&str> {
    loop {
        rest = rest.trim_ascii_start();
        if let Some(after_comment) = rest.strip_prefix("<!--") {
            let end = after_comment.find("-->")?;
            rest = after_comment.get(end.checked_add(3)?..)?;
        } else if let Some(after_pi) = rest.strip_prefix("<?") {
            let end = after_pi.find("?>")?;
            rest = after_pi.get(end.checked_add(2)?..)?;
        } else if starts_with_ascii_case_insensitive(rest, "<!DOCTYPE") {
            rest = skip_doctype(rest)?;
        } else {
            let after_tag = rest.strip_prefix("<svg")?;
            let next_byte = after_tag.as_bytes().first().copied()?;
            if !next_byte.is_ascii_whitespace() && next_byte != b'>' && next_byte != b'/' {
                return None;
            }
            return extract_start_tag_body(after_tag);
        }
    }
}

/// Advances past a `<!DOCTYPE ...>` declaration, respecting quoted strings and
/// nested `[...]` internal subsets.
fn skip_doctype(s: &str) -> Option<&str> {
    let mut quote: Option<u8> = None;
    let mut bracket_depth: usize = 0;

    for (idx, &b) in s.as_bytes().iter().enumerate() {
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'[' => bracket_depth = bracket_depth.saturating_add(1),
            b']' => bracket_depth = bracket_depth.saturating_sub(1),
            b'>' if bracket_depth == 0 => {
                let next = idx.checked_add(1)?;
                return s.get(next..);
            }
            _ => {}
        }
    }
    None
}

/// Extracts the attribute portion of an opening tag up to its unquoted `>`
/// (stripping a trailing `/` on self-closing tags).
fn extract_start_tag_body(after_tag: &str) -> Option<&str> {
    let mut quote: Option<u8> = None;
    for (idx, &b) in after_tag.as_bytes().iter().enumerate() {
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'>' => {
                let body = after_tag.get(..idx)?;
                return Some(body.strip_suffix('/').unwrap_or(body));
            }
            _ => {}
        }
    }
    None
}

/// Scans an XML start-tag attribute list for an attribute named `target` and
/// returns its unquoted value slice.
fn find_attribute_value<'a>(mut attrs: &'a str, target: &str) -> Option<&'a str> {
    loop {
        attrs = attrs.trim_ascii_start();
        if attrs.is_empty() {
            return None;
        }

        let name_end = attrs
            .as_bytes()
            .iter()
            .position(|&b| b.is_ascii_whitespace() || b == b'=' || b == b'/')
            .unwrap_or(attrs.len());
        if name_end == 0 {
            return None;
        }

        let name = attrs.get(..name_end)?;
        attrs = attrs.get(name_end..)?.trim_ascii_start();
        let after_eq = attrs.strip_prefix('=')?.trim_ascii_start();
        let quote = after_eq.as_bytes().first().copied()?;
        if quote != b'"' && quote != b'\'' {
            return None;
        }

        let after_quote = after_eq.get(1..)?;
        let value_end = after_quote.as_bytes().iter().position(|&b| b == quote)?;
        let value = after_quote.get(..value_end)?;
        if name == target {
            return Some(value);
        }

        attrs = after_quote.get(value_end.checked_add(1)?..)?;
    }
}

/// Parses an SVG `preserveAspectRatio` attribute value per SVG 1.1 §7.8.
fn parse_preserve_aspect_ratio_value(value: &str) -> PreserveAspectRatio {
    let mut parts = value.split_ascii_whitespace();
    let Some(mut align_token) = parts.next() else {
        return PreserveAspectRatio::default();
    };
    if align_token == "defer" {
        let Some(next) = parts.next() else {
            return PreserveAspectRatio::default();
        };
        align_token = next;
    }

    if align_token == "none" {
        return PreserveAspectRatio::None;
    }

    let (x, y) = match align_token {
        "xMinYMin" => (AlignAxis::Min, AlignAxis::Min),
        "xMidYMin" => (AlignAxis::Mid, AlignAxis::Min),
        "xMaxYMin" => (AlignAxis::Max, AlignAxis::Min),
        "xMinYMid" => (AlignAxis::Min, AlignAxis::Mid),
        "xMidYMid" => (AlignAxis::Mid, AlignAxis::Mid),
        "xMaxYMid" => (AlignAxis::Max, AlignAxis::Mid),
        "xMinYMax" => (AlignAxis::Min, AlignAxis::Max),
        "xMidYMax" => (AlignAxis::Mid, AlignAxis::Max),
        "xMaxYMax" => (AlignAxis::Max, AlignAxis::Max),
        _ => return PreserveAspectRatio::default(),
    };

    let mode = match parts.next() {
        None | Some("meet") => MeetOrSlice::Meet,
        Some("slice") => MeetOrSlice::Slice,
        Some(_) => return PreserveAspectRatio::default(),
    };

    if parts.next().is_some() {
        return PreserveAspectRatio::default();
    }

    PreserveAspectRatio::Align { x, y, mode }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies `is_svg` across SVG, XML, PNG, and HTML byte prefixes.
    #[test]
    fn sniff_svg_xml_png_and_html_inputs() {
        assert!(is_svg(b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>"));
        assert!(is_svg(
            b"\xEF\xBB\xBF  \n\t<svg width=\"10\" height=\"10\"/>"
        ));
        assert!(is_svg(
            b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<svg viewBox=\"0 0 10 10\"/>"
        ));
        assert!(is_svg(
            b"<!-- comment --><svg xmlns=\"http://www.w3.org/2000/svg\"/>"
        ));
        assert!(is_svg(
            b"<!DOCTYPE svg PUBLIC \"-//W3C//DTD SVG 1.1//EN\" \"http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd\"><svg/>"
        ));

        // Non-SVG XML, PNG, HTML (including inline `<svg>`), and empty inputs.
        assert!(!is_svg(b""));
        assert!(!is_svg(b"<?xml version=\"1.0\"?><rss version=\"2.0\"/>"));
        assert!(!is_svg(b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR"));
        assert!(!is_svg(
            b"<!DOCTYPE html><html><body><svg></svg></body></html>"
        ));
        assert!(!is_svg(b"<html><body><svg></svg></body></html>"));
        assert!(!is_svg(b"<svgfoo></svgfoo>"));

        // `<svg` beyond the 1024-byte sniffing window must return false.
        let mut far_svg = Vec::with_capacity(1100);
        far_svg.extend_from_slice(b"<!-- ");
        far_svg.resize(1030, b' ');
        far_svg.extend_from_slice(b" --><svg/>");
        assert!(!is_svg(&far_svg));
    }

    /// Verifies intrinsic sizing from explicit `width`/`height`, from `viewBox`
    /// only, and `None` when neither is present.
    #[test]
    fn intrinsic_size_from_width_height_viewbox_and_missing() {
        let with_wh = br#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="80"><rect width="120" height="80"/></svg>"#;
        assert_eq!(svg_intrinsic_size(with_wh), Some((120.0, 80.0)));

        let with_probe_matching_wh =
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100"/>"#;
        assert_eq!(
            svg_intrinsic_size(with_probe_matching_wh),
            Some((100.0, 100.0))
        );

        let viewbox_only = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 32"><rect width="64" height="32"/></svg>"#;
        assert_eq!(svg_intrinsic_size(viewbox_only), Some((64.0, 32.0)));

        let neither =
            br#"<svg xmlns="http://www.w3.org/2000/svg"><rect width="10" height="10"/></svg>"#;
        assert_eq!(svg_intrinsic_size(neither), None);

        let percent_without_viewbox =
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="100%" height="100%"/>"#;
        assert_eq!(svg_intrinsic_size(percent_without_viewbox), None);
    }

    /// Rasterizes a 10x10 red rectangle into 20x20 and verifies the centre
    /// pixel is premultiplied BGRA `(0, 0, 255, 255)`.
    #[test]
    fn rasterize_red_rect_to_bgra() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect x="0" y="0" width="10" height="10" fill="#ff0000"/></svg>"##;

        let decoded = match rasterize_svg(svg, 20, 20) {
            Ok(img) => img,
            Err(err) => panic!("expected red rect SVG to rasterize, got error: {err}"),
        };

        assert_eq!(decoded.width, 20);
        assert_eq!(decoded.height, 20);
        assert_eq!(decoded.pixels.len(), 20 * 20 * 4);

        let centre_offset = (10 * 20 + 10) * 4;
        assert_eq!(
            decoded.pixels.get(centre_offset..centre_offset + 4),
            Some([0, 0, 255, 255].as_slice())
        );
    }

    /// Verifies that non-uniform scaling occurs only when permitted by
    /// `preserveAspectRatio="none"`.
    #[test]
    fn rasterize_respects_preserve_aspect_ratio() {
        let meet_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect width="10" height="10" fill="#ff0000"/></svg>"##;
        let meet_img = match rasterize_svg(meet_svg, 40, 20) {
            Ok(img) => img,
            Err(err) => panic!("expected default meet SVG to rasterize, got error: {err}"),
        };
        // Default `xMidYMid meet` centers a 20x20 red square inside 40x20.
        let left_margin = (10 * 40 + 2) * 4;
        let centre = (10 * 40 + 20) * 4;
        assert_eq!(
            meet_img.pixels.get(left_margin..left_margin + 4),
            Some([0, 0, 0, 0].as_slice())
        );
        assert_eq!(
            meet_img.pixels.get(centre..centre + 4),
            Some([0, 0, 255, 255].as_slice())
        );

        let none_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10" preserveAspectRatio="none"><rect width="10" height="10" fill="#ff0000"/></svg>"##;
        let none_img = match rasterize_svg(none_svg, 40, 20) {
            Ok(img) => img,
            Err(err) => panic!("expected preserveAspectRatio=none SVG to rasterize: {err}"),
        };
        assert_eq!(
            none_img.pixels.get(left_margin..left_margin + 4),
            Some([0, 0, 255, 255].as_slice())
        );
    }

    /// Verifies rejection of zero dimensions, dimensions above 8192, pixel area
    /// above 32_000_000, and raw SVG inputs larger than 8 MiB.
    #[test]
    fn reject_zero_oversize_and_overlong_inputs() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"/>"#;

        assert!(matches!(
            rasterize_svg(svg, 0, 10),
            Err(DecodeError::Malformed(_))
        ));
        assert!(matches!(
            rasterize_svg(svg, 10, 0),
            Err(DecodeError::Malformed(_))
        ));
        assert_eq!(
            rasterize_svg(svg, 8_193, 1),
            Err(DecodeError::TooLarge {
                width: 8_193,
                height: 1,
            })
        );
        assert_eq!(
            rasterize_svg(svg, 1, 8_193),
            Err(DecodeError::TooLarge {
                width: 1,
                height: 8_193,
            })
        );
        // Each axis is <= 8192, but 6000 * 6000 = 36_000_000 > 32_000_000.
        assert_eq!(
            rasterize_svg(svg, 6_000, 6_000),
            Err(DecodeError::TooLarge {
                width: 6_000,
                height: 6_000,
            })
        );

        let oversized_input = vec![b' '; MAX_SVG_BYTES + 1];
        assert!(matches!(
            rasterize_svg(&oversized_input, 10, 10),
            Err(DecodeError::Malformed(_))
        ));
        assert_eq!(svg_intrinsic_size(&oversized_input), None);
    }

    /// Verifies malformed, truncated, non-UTF-8, and compressed inputs return
    /// `Err` without panicking.
    #[test]
    fn malformed_documents_return_err_without_panicking() {
        let malformed_cases: &[&[u8]] = &[
            b"",
            b"<svg><unclosed>",
            b"<html><body>not an svg</body></html>",
            b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"0\" height=\"0\"/>",
            &[0xFF, 0xFE, 0x00, 0x01],
            &[0x1F, 0x8B, 0x08, 0x00, 0x00],
        ];

        for &case in malformed_cases {
            assert!(matches!(
                rasterize_svg(case, 16, 16),
                Err(DecodeError::Malformed(_))
            ));
            assert_eq!(svg_intrinsic_size(case), None);
        }
    }
}
