# Handoff: image decoder (2026-12-17)

Model: Gemini 4 Neon (High) via agy, headless, sandboxed, run in a scratch directory.
Scope change approved by the project owner on 2026-12-17: Gemini may write self-contained mechanical code; architecture and the final decision stay with Claude Code.

## Request

Write one self-contained Rust source file `image_decode.rs` (edition 2024) for a browser engine. Save it in the current directory. Do not create a Cargo project, do not run cargo, do not touch any other directory.

Purpose: decode image bytes fetched from the network into pixels that a Direct2D renderer uploads as a bitmap.

Dependency: the `image` crate, latest 0.25.x, used with `default-features = false, features = ["png", "jpeg", "gif", "webp"]`. State the exact Cargo.toml line in a comment at the top. No other dependencies.

Required public API (keep these names exactly):
```rust
pub struct DecodedImage { pub width: u32, pub height: u32, /// BGRA8, premultiplied alpha, row-major, stride = width * 4
    pub pixels: Vec<u8> }
#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum ImageFormat { Png, Jpeg, Gif, Webp, Bmp? -> NO, only the four }
pub fn sniff(bytes: &[u8]) -> Option<ImageFormat>;          // magic bytes only (WHATWG MIME sniffing for images), ignore Content-Type
pub fn decode(bytes: &[u8]) -> Result<DecodedImage, DecodeError>;
pub fn intrinsic_size(bytes: &[u8]) -> Option<(u32, u32)>;    // read dimensions from headers without full decode
#[derive(Debug)] pub enum DecodeError { Unsupported, TooLarge { width: u32, height: u32 }, Malformed(String) }  // impl Display + std::error::Error
```
Rules:
- `#![forbid(unsafe_code)]` compatible: no `unsafe` at all. No `unwrap`/`expect`/panics on any input (untrusted network data). No `println!`.
- Memory guard: reject images with width or height > 16384 or width*height > 64_000_000 BEFORE allocating the full buffer (check header dimensions first), return `TooLarge`. Also set `image::Limits` on the decoder (max_alloc 512 MiB).
- GIF / animated WebP: first frame only.
- Convert to RGBA8, then premultiply (`c = (c * a + 127) / 255`) and swap to BGRA.
- Doc comments in English on every public item; code must pass `cargo clippy -- -D warnings` (pedantic not required) and rustfmt style.
- Add a `#[cfg(test)] mod tests` with at least: sniffing each format from minimal headers, a decode of a tiny PNG and a tiny GIF built in the test from hand-written bytes (or encoded via `image` with its encoder features - if you need extra dev features, say so in the header comment), premultiplication correctness for a half-transparent pixel, TooLarge on a forged PNG header claiming 100000x100000, and garbage input returning an error.
Reply at the end with a short summary of design choices and anything you were unsure about.

## Response

Created [image_decode.rs] targeting Rust edition 2024 and `image = { version = "0.25.10", default-features = false, features = ["png", "jpeg", "gif", "webp"] }`.

### Design Choices

- **WHATWG MIME Sniffing (`sniff`)**: Matches strictly against the WHATWG MIME Sniffing §6.1 image pattern table at offset 0 (no skipped leading bytes, ignoring any external `Content-Type`): 8-byte PNG signature, 3-byte JPEG SOI+marker prefix (`FF D8 FF`), 6-byte `GIF87a`/`GIF89a`, and 14-byte `RIFF....WEBPVP`. Uses slice prefixes and `.get(8..14)` so no input can panic.
- **Two-stage Memory Guard (`intrinsic_size` / `decode`)**:
  - Header dimensions are parsed before allocating the pixel buffer and validated against `width == 0 || height == 0` (`Malformed`) and `width > 16_384 || height > 16_384 || width * height > 64_000_000` (`TooLarge { width, height }`).
  - PNG (`IHDR`) and GIF (Logical Screen Descriptor) headers are parsed directly with zero heap allocations so forged/truncated headers claiming huge dimensions (such as `100_000 x 100_000`) reliably return `TooLarge { width, height }` instead of tripping an internal codec allocation error or missing `IDAT` check first. JPEG and WebP delegate header reading to `image::ImageReader::with_format(...).into_dimensions()` with a 512 MiB `max_alloc` budget.
  - The decode pass sets `image::Limits` (`max_image_width = 16_384`, `max_image_height = 16_384`, `max_alloc = 512 MiB`) via `Limits::no_limits()` + field assignment, uses `ImageReader::with_format` (avoiding deprecated `image::io::Reader` / `image::io::Limits`), and re-checks the decoded `RgbaImage` dimensions and byte length.
- **First-Frame Decoding**: `ImageReader::decode()` invokes each codec's `ImageDecoder` implementation, returning only the first frame for animated GIF and animated WebP (and default image for APNG).
- **In-Place Premultiplied BGRA8 Conversion**: Converts `DynamicImage` via `into_rgba8().into_raw()` and transforms RGBA8 to premultiplied BGRA8 in-place without an extra buffer allocation, with fast paths for `a == 0` and `a == 255` and exact `((u16::from(c) * u16::from(a) + 127) / 255) as u8` arithmetic for translucent pixels.
- **Self-Contained Tests**: Builds valid RGBA8 PNGs (using uncompressed stored DEFLATE blocks with CRC-32 + Adler-32) and a two-frame GIF89a from hand-written bytes so no extra Cargo dev-dependency features are needed.

### Things Left Uncertain / Worth Noting

- **Compile & test execution skipped**: Per instructions, no Cargo project was created and `cargo test` / `cargo clippy` were not run, so the file was verified by inspection against `image` 0.25.10 docs rather than compiled locally.
- **EXIF orientation & color profiles**: `decode` and `intrinsic_size` intentionally do not apply EXIF orientation transforms or ICC color-space conversion (keeping both functions consistent in pixel dimensions and avoiding extra dependencies).
- **Oversized JPEG / WebP header reporting**: If a forged JPEG or WebP claims dimensions whose internal `into_dimensions()` check in `image` fails with `ImageError::Limits(InsufficientMemory)` before returning `(width, height)`, `read_dimensions_with_image` will map that error to `DecodeError::Malformed` rather than `TooLarge` (whereas PNG and GIF headers are parsed directly and always report `TooLarge { width, height }`).
- **PNG `IHDR` CRC in `intrinsic_size`**: `read_png_ihdr_dimensions` validates PNG signature, chunk length/type, and IHDR parameters without checking the IHDR CRC-32 so forged headers with mutated dimensions still report `TooLarge` cleanly; normal-sized PNGs with corrupt CRCs are rejected as `Malformed` by `PngDecoder` during `decode`.

## Claude Code review

- Compiled unchanged against image 0.25.10; all 6 tests pass.
- Fixed one clippy lint (`chunks_exact_to_as_chunks`) and replaced the header comment with crate docs.
- Checked: no `unsafe`, no panics on input, header dimensions validated before the pixel buffer is allocated, decoder `Limits` set.
- Integrated as the `safarust-image` crate.
