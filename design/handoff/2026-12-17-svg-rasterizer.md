# Handoff: SVG rasterizer (2026-12-17)

Model: Gemini 4 Neon (High) via agy, headless, sandboxed, file tools only. Input: the existing `sinter-image/src/lib.rs` for context.

## Request

Write one self-contained Rust source file `svg.rs` (edition 2024) for a browser engine and save it in the current directory. Use only file-writing tools: do not run shell commands, do not run cargo, do not create a Cargo project, do not touch any other directory.

Context: `lib_context.rs` in this directory is the crate's existing `lib.rs` (raster decoding). Your file becomes `src/svg.rs`, a private module of that crate, declared as `mod svg;` in lib.rs. It may use `crate::{DecodedImage, DecodeError}` exactly as defined there (read the file; do not redefine them). DecodedImage.pixels is BGRA8, premultiplied alpha, stride = width * 4.

Dependency: `resvg`, latest 0.45.x (or newest release you know), with `default-features = false` (no text, no system fonts, no raster images, no memmap). State the exact Cargo.toml line in a comment at the top. Use `resvg::usvg` and `resvg::tiny_skia` re-exports; no other dependencies.

Required API (pub(crate) is fine, names exact):
```rust
/// True if the bytes look like an SVG document: after an optional UTF-8 BOM and whitespace, starts with `<svg` or with `<?xml`/`<!--`/`<!DOCTYPE svg` and contains `<svg` within the first 1024 bytes.
pub(crate) fn is_svg(bytes: &[u8]) -> bool;
/// Intrinsic size in CSS px from the root width/height attributes; if missing, from viewBox; if neither, None. Parse the tree with usvg.
pub(crate) fn svg_intrinsic_size(bytes: &[u8]) -> Option<(f32, f32)>;
/// Rasterize so the image fills exactly `width` x `height` device pixels (scale non-uniformly only as the SVG's preserveAspectRatio allows; usvg handles viewBox). 
pub(crate) fn rasterize_svg(bytes: &[u8], width: u32, height: u32) -> Result<DecodedImage, DecodeError>;
```
Rules:
- No `unsafe`, no `unwrap`/`expect`/indexing that can panic, no `println!`. Input is untrusted network data.
- Limits: reject input larger than 8 MiB (Malformed); reject width/height of 0 (Malformed) or above 8192 or area above 32_000_000 (TooLarge). Set usvg Options so no external files are loaded (resources_dir None) and nested images are ignored.
- tiny-skia pixmaps are RGBA premultiplied: convert to BGRA premultiplied by swapping R and B in place.
- Unit tests in a `#[cfg(test)] mod tests`: is_svg on svg/xml/png/html inputs; intrinsic size from width/height and from viewBox only; rasterize a 10x10 red rect into 20x20 and check a centre pixel is BGRA (0,0,255,255); zero size and oversize rejected; a malformed document returns Err without panicking.
- Rustdoc on every item, technical English.
Then write `reply.md` with: the Cargo.toml line, API summary, limitations, and anything you were unsure about in the resvg API.

## Response

# SVG Module Summary (`svg.rs`)

## `Cargo.toml` Dependency

```toml
resvg = { version = "0.45", default-features = false }
```

Using `"0.45"` resolves to the latest `0.45.x` patch release (e.g. `0.45.1`) with `text`, `system-fonts`, `memmap-fonts`, and `raster-images` disabled. Only the `resvg::usvg` and `resvg::tiny_skia` re-exports are used; no additional crates are required.

## API Summary

All items are `pub(crate)` in `svg.rs` and reuse `crate::{DecodedImage, DecodeError}` from `lib.rs`:

- `pub(crate) fn is_svg(bytes: &[u8]) -> bool`
  - Bounds inspection to the first 1024 bytes.
  - Strips an optional UTF-8 BOM (`0xEF 0xBB 0xBF`) and leading ASCII whitespace.
  - Returns `true` if the trimmed prefix starts with an `<svg` opening token (validating tag boundary so `<svgfoo>` is rejected), or starts with `<?xml`, `<!--`, or `<!DOCTYPE svg` (ASCII case-insensitive) and contains an `<svg` opening token within the first 1024 bytes.
- `pub(crate) fn svg_intrinsic_size(bytes: &[u8]) -> Option<(f32, f32)>`
  - Rejects inputs over 8 MiB, gzipped `.svgz`, and invalid UTF-8.
  - Parses the SVG with `usvg::Tree::from_str` using hardened options (`resources_dir = None`, no-op `ImageHrefResolver`).
  - Returns `Some((width, height))` in CSS px from the root `width`/`height` attributes, falling back to `viewBox`.
  - Probes with two distinct `Options::default_size` values (`100x100` and `200x300`) to detect when `usvg` fell back to `default_size` on either axis, returning `None` if neither definite `width`/`height` nor `viewBox` was supplied.
- `pub(crate) fn rasterize_svg(bytes: &[u8], width: u32, height: u32) -> Result<DecodedImage, DecodeError>`
  - Enforces safety limits before parsing or allocation:
    - `width == 0 || height == 0` -> `DecodeError::Malformed`
    - `width > 8192 || height > 8192 || width * height > 32_000_000` -> `DecodeError::TooLarge { width, height }`
    - `bytes.len() > 8 MiB` -> `DecodeError::Malformed`
  - Parses with hardened `usvg::Options` (`resources_dir = None`, both `resolve_data` and `resolve_string` returning `None` so external files and nested `<image>` elements are ignored).
  - Applies root `preserveAspectRatio` (defaulting to `xMidYMid meet`; non-uniform scaling only when `preserveAspectRatio="none"` is specified) on top of `usvg`'s `viewBox` normalization, renders via `resvg::render` into a `tiny_skia::Pixmap`, and swaps R and B in place to produce premultiplied BGRA8 pixels (`stride = width * 4`).

## Limitations

- **No text or nested images:** Because `resvg` is configured with `default-features = false` and a no-op `ImageHrefResolver`, `<text>` elements are not rendered and `<image>` elements (both external hrefs and `data:` URIs, including nested SVGs) are silently ignored.
- **No `.svgz` decompression:** Gzip-compressed SVG payloads (`\x1F\x8B`) are explicitly rejected as `DecodeError::Malformed` rather than passed to `usvg::Tree::from_data`, avoiding unbounded decompression bombs from untrusted network inputs.
- **Double parse in `svg_intrinsic_size`:** Because `usvg::Tree::size()` always produces a positive `Size` (falling back to `Options::default_size` when neither `width`/`height` nor `viewBox` is present), `svg_intrinsic_size` parses valid SVGs twice with distinct `default_size` values to distinguish an explicit size from a fallback.
- **Lightweight `preserveAspectRatio` attribute scan:** Since `usvg` 0.40+ removed `Tree::view_box` and `AspectRatio` from its public tree API, `rasterize_svg` scans the root `<svg ...>` start tag directly for `preserveAspectRatio`. It handles XML prologs (comments, PIs, `<!DOCTYPE ...>` with internal subsets) and quoted attributes, but does not decode XML character entities inside the `preserveAspectRatio` value or handle namespace-prefixed root tags such as `<svg:svg>`.
- **No CSS animations, scripts, or external stylesheets:** Only static SVG features supported by `usvg`/`resvg` are rendered.
- **SVG without `width`/`height` or `viewBox`:** When rasterized directly, `Options::default_size` is set to `(width, height)`, so percentage lengths resolve against the target viewport and user units map 1:1 to device pixels.

## Uncertainties in the `resvg` 0.45 API

Because `cargo` was not run, the following `resvg` 0.45.x API details should be verified on first compilation:

1. **`usvg::ImageHrefResolver` field types and lifetimes under `default-features = false`:**
   - `svg.rs` assumes `usvg::Options<'a>` has an explicit lifetime parameter (`&usvg::Options<'_>`), `usvg::ImageHrefResolver` is unconditionally available without `raster-images`, its fields are `resolve_data` and `resolve_string`, `resolve_data` takes `(&str, Arc<Vec<u8>>, &usvg::Options<'_>) -> Option<usvg::ImageKind>`, and `resolve_string` takes `(&str, &usvg::Options<'_>) -> Option<usvg::ImageKind>`.
   - If `resvg` 0.45 changed `Arc<Vec<u8>>` (for example to `Arc<[u8]>`) or removed the lifetime from `Options`, the signatures of `ignore_image_data` and `ignore_image_string` will need a one-line adjustment.
2. **`usvg::Tree::from_str` resolution of `viewBox`-only SVGs:**
   - `svg_intrinsic_size` relies on `usvg` resolving omitted `width`/`height` from `viewBox` independently of `Options::default_size`, and falling back to `Options::default_size` only when `viewBox` is also absent.
   - If a specific `0.45.x` release resolves `width="100%"` + `viewBox` against `default_size` instead of `viewBox`, the `viewbox_only` case in `intrinsic_size_from_width_height_viewbox_and_missing` will catch it immediately.
3. **`resvg::render` and `tiny_skia::Pixmap` signatures:**
   - Assumes `resvg::render(&tree, transform, &mut pixmap.as_mut())`, `tiny_skia::Transform::from_row(sx, ky, kx, sy, tx, ty)`, and `tiny_skia::Pixmap::take(self) -> Vec<u8>` remain unchanged in `resvg` 0.45 / `tiny-skia` 0.11.

## Claude Code review

- Did not compile as delivered: `str::get` was called with a single index instead of a range (3 places), and three test raw strings `r#"..."#` contained `"#ff0000` and closed early. Fixed mechanically.
- Logic fix: usvg 0.45 sizes an SVG without width/height/viewBox from its content bounding box, so the two-probe trick could not detect a missing size (its own test failed). Added an explicit check of the root tag's absolute `width`/`height` or `viewBox`, using Gemini's own start-tag scanner.
- Clippy: three findings fixed (struct-update for `usvg::Options`, `as_chunks_mut`, `?` in the tag scanner).
- Integration (Claude): `decode` routes SVG to `decode_svg`, rasterized at density 2 with a fallback to 1 above the size limits; `DecodedImage::density` and `natural_size()` keep layout in CSS px; unsized SVG uses 300x150; Accept header gains `image/svg+xml`.
- Security review: no `unsafe`, 8 MiB input cap, svgz rejected, no file or nested image loading, no text (no font access). 12 module tests plus 1 integration test pass; cargo deny passes.
