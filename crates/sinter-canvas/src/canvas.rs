//! The bitmap with its state stack and current path, and the drawing model.

use std::collections::HashSet;
use std::sync::Arc;

use crate::color::{Color, mul255, scale, unpremultiply};
use crate::composite::CompositeOp;
use crate::geometry::{IRect, Pt, Transform, finite};
use crate::image::{Image, ImageData, canvas_len, encode_png};
use crate::paint::{Sampler, Style, Texture};
use crate::path::{Path, Radius};
use crate::raster::{Coverage, FillRule, Flatten, Shape, contains, fill_polys, flatten};
use crate::state::{LineCap, LineJoin, State, TextAlign, TextBaseline, TextDirection};
use crate::stroke::{Pen, outline};
use crate::{Error, alloc, shadow};

/// Nested `save` calls kept; more are ignored.
const MAX_SAVES: usize = 10_000;
/// Bytes of clip masks alive in the state stack.
const MAX_CLIP_BYTES: usize = 256 * 1024 * 1024;
/// Entries of a dash pattern.
const MAX_DASH_LIST: usize = 1024;
/// Bytes of the `font` attribute.
const MAX_FONT: usize = 1024;

/// A canvas element's bitmap and its 2D context.
#[derive(Debug, Clone)]
pub struct Canvas {
    width: u32,
    height: u32,
    /// Premultiplied RGBA. Shared with images made from the canvas until it changes.
    data: Arc<Vec<u8>>,
    state: State,
    saved: Vec<State>,
    /// The current path, in device space.
    path: Path,
}

/// The bitmap for writing, copied first if an [`Image`] still shares it.
fn unique(data: &mut Arc<Vec<u8>>) -> Result<&mut [u8], Error> {
    if Arc::get_mut(data).is_none() {
        let mut copy = alloc(data.len())?;
        copy.copy_from_slice(data);
        *data = Arc::new(copy);
    }
    match Arc::get_mut(data) {
        Some(v) => Ok(v),
        None => Err(Error::OutOfMemory),
    }
}

/// Where a shape is composited.
struct Target<'a> {
    pixels: &'a mut [u8],
    stride: usize,
    clip: Option<&'a Coverage>,
    op: CompositeOp,
}

impl Target<'_> {
    /// Composites `source` over `region`; `source` gives the premultiplied pixel.
    fn run(&mut self, region: IRect, mut source: impl FnMut(i32, i32) -> [u8; 4]) {
        let outside = self.op.affects_outside();
        for y in region.y0..region.y1 {
            let from = (y as usize * self.stride + region.x0 as usize) * 4;
            let row = &mut self.pixels[from..from + region.width() * 4];
            for (d, x) in row.as_chunks_mut::<4>().0.iter_mut().zip(region.x0..) {
                let clip = self.clip.map_or(255, |c| c.at(x, y));
                if clip == 0 {
                    continue;
                }
                let s = source(x, y);
                if s == [0; 4] && !outside {
                    continue;
                }
                let dst = *d;
                let out = if self.op == CompositeOp::SourceOver {
                    let s = scale(s, clip);
                    let keep = 255 - s[3];
                    std::array::from_fn(|i| s[i].saturating_add(mul255(dst[i], keep)))
                } else {
                    let r = self.op.blend(s, dst);
                    if clip == 255 {
                        r
                    } else {
                        std::array::from_fn(|i| {
                            mul255(r[i], clip).saturating_add(mul255(dst[i], 255 - clip))
                        })
                    }
                };
                *d = out;
            }
        }
    }
}

impl Canvas {
    /// A transparent canvas.
    ///
    /// # Errors
    /// If the size is over [`crate::MAX_SIDE`] or [`crate::MAX_AREA`], or memory is short.
    pub fn new(width: u32, height: u32) -> Result<Self, Error> {
        let data = alloc(canvas_len(width, height)?)?;
        Ok(Self {
            width,
            height,
            data: Arc::new(data),
            state: State::default(),
            saved: Vec::new(),
            path: Path::new(),
        })
    }

    /// Setting `width` or `height`, even to the same value: a transparent bitmap and the
    /// initial state.
    ///
    /// # Errors
    /// As [`Canvas::new`]; the canvas is then 0 by 0.
    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), Error> {
        // Freed first, so that both bitmaps are never alive at once.
        self.width = 0;
        self.height = 0;
        self.data = Arc::default();
        self.state = State::default();
        self.saved = Vec::new();
        self.path = Path::new();
        self.data = Arc::new(alloc(canvas_len(width, height)?)?);
        self.width = width;
        self.height = height;
        Ok(())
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

    /// The bitmap: RGBA rows with premultiplied alpha.
    #[must_use]
    pub fn premultiplied_pixels(&self) -> &[u8] {
        &self.data
    }

    /// The bitmap with straight alpha.
    ///
    /// # Errors
    /// If memory is short.
    pub fn pixels(&self) -> Result<Vec<u8>, Error> {
        let mut out = alloc(self.data.len())?;
        let pixels = self.data.as_chunks::<4>().0;
        for (to, p) in out.as_chunks_mut::<4>().0.iter_mut().zip(pixels) {
            *to = unpremultiply(*p);
        }
        Ok(out)
    }

    /// The bitmap as a source for `drawImage` and `createPattern`, also of this canvas.
    /// Nothing is copied until the canvas changes.
    #[must_use]
    pub fn to_image(&self) -> Image {
        Image {
            width: self.width,
            height: self.height,
            data: Arc::clone(&self.data),
        }
    }

    /// The bitmap as a PNG, for `toDataURL` and `toBlob`.
    ///
    /// # Errors
    /// [`Error::Empty`] without pixels.
    pub fn to_png(&self) -> Result<Vec<u8>, Error> {
        encode_png(self.width, self.height, &self.data)
    }

    /// The current values of the attributes.
    #[must_use]
    pub fn state(&self) -> &State {
        &self.state
    }

    // --- State ---

    /// `save`.
    pub fn save(&mut self) {
        if self.saved.len() < MAX_SAVES {
            self.saved.push(self.state.clone());
        }
    }

    /// `restore`; without a saved state it does nothing.
    pub fn restore(&mut self) {
        if let Some(s) = self.saved.pop() {
            self.state = s;
        }
    }

    /// `reset`: transparent bitmap, no path, initial state.
    pub fn reset(&mut self) {
        match Arc::get_mut(&mut self.data) {
            Some(d) => d.fill(0),
            // An image still shows the old bitmap.
            None => match alloc(self.data.len()) {
                Ok(d) => self.data = Arc::new(d),
                Err(_) => {
                    self.width = 0;
                    self.height = 0;
                    self.data = Arc::default();
                }
            },
        }
        self.state = State::default();
        self.saved = Vec::new();
        self.path = Path::new();
    }

    // --- Attributes ---

    /// `fillStyle`.
    pub fn set_fill_style(&mut self, style: impl Into<Style>) {
        self.state.fill_style = style.into();
    }

    /// `strokeStyle`.
    pub fn set_stroke_style(&mut self, style: impl Into<Style>) {
        self.state.stroke_style = style.into();
    }

    /// `globalAlpha`; values outside 0..1 are ignored.
    pub fn set_global_alpha(&mut self, v: f64) {
        if (0.0..=1.0).contains(&v) {
            self.state.global_alpha = v;
        }
    }

    /// `globalCompositeOperation`.
    pub fn set_global_composite_operation(&mut self, op: CompositeOp) {
        self.state.composite = op;
    }

    /// `lineWidth`; only positive finite values count.
    pub fn set_line_width(&mut self, v: f64) {
        if v > 0.0 && v.is_finite() {
            self.state.line_width = v;
        }
    }

    /// `lineCap`.
    pub fn set_line_cap(&mut self, v: LineCap) {
        self.state.line_cap = v;
    }

    /// `lineJoin`.
    pub fn set_line_join(&mut self, v: LineJoin) {
        self.state.line_join = v;
    }

    /// `miterLimit`; only positive finite values count.
    pub fn set_miter_limit(&mut self, v: f64) {
        if v > 0.0 && v.is_finite() {
            self.state.miter_limit = v;
        }
    }

    /// `setLineDash`: a list with a negative or non-finite entry is ignored, one of odd
    /// length is doubled. Only the first 1024 entries are kept.
    pub fn set_line_dash(&mut self, segments: &[f64]) {
        if segments.iter().any(|v| !v.is_finite() || *v < 0.0) {
            return;
        }
        let mut list = segments[..segments.len().min(MAX_DASH_LIST)].to_vec();
        if list.len() % 2 == 1 {
            list.extend_from_within(..);
        }
        self.state.line_dash = list.into();
    }

    /// `lineDashOffset`.
    pub fn set_line_dash_offset(&mut self, v: f64) {
        if v.is_finite() {
            self.state.line_dash_offset = v;
        }
    }

    /// `shadowColor`.
    pub fn set_shadow_color(&mut self, c: Color) {
        self.state.shadow_color = c;
    }

    /// `shadowBlur`; negative and non-finite values are ignored.
    pub fn set_shadow_blur(&mut self, v: f64) {
        if v >= 0.0 && v.is_finite() {
            self.state.shadow_blur = v;
        }
    }

    /// `shadowOffsetX`.
    pub fn set_shadow_offset_x(&mut self, v: f64) {
        if v.is_finite() {
            self.state.shadow_offset_x = v;
        }
    }

    /// `shadowOffsetY`.
    pub fn set_shadow_offset_y(&mut self, v: f64) {
        if v.is_finite() {
            self.state.shadow_offset_y = v;
        }
    }

    /// `imageSmoothingEnabled`.
    pub fn set_image_smoothing_enabled(&mut self, v: bool) {
        self.state.image_smoothing = v;
    }

    /// `font`, already checked by the binding.
    pub fn set_font(&mut self, font: &str) {
        if font.len() <= MAX_FONT {
            self.state.font = font.into();
        }
    }

    /// `textAlign`.
    pub fn set_text_align(&mut self, v: TextAlign) {
        self.state.text_align = v;
    }

    /// `textBaseline`.
    pub fn set_text_baseline(&mut self, v: TextBaseline) {
        self.state.text_baseline = v;
    }

    /// `direction`.
    pub fn set_direction(&mut self, v: TextDirection) {
        self.state.direction = v;
    }

    // --- Transform ---

    fn apply(&mut self, m: Transform) {
        if m.is_finite() {
            self.state.transform = self.state.transform.multiply(&m);
        }
    }

    /// `scale`.
    pub fn scale(&mut self, x: f64, y: f64) {
        self.apply(Transform::new(x, 0.0, 0.0, y, 0.0, 0.0));
    }

    /// `rotate`, clockwise in radians.
    pub fn rotate(&mut self, angle: f64) {
        let (s, c) = angle.sin_cos();
        self.apply(Transform::new(c, s, -s, c, 0.0, 0.0));
    }

    /// `translate`.
    pub fn translate(&mut self, x: f64, y: f64) {
        self.apply(Transform::new(1.0, 0.0, 0.0, 1.0, x, y));
    }

    /// `transform`.
    pub fn transform(&mut self, m: Transform) {
        self.apply(m);
    }

    /// `setTransform`.
    pub fn set_transform(&mut self, m: Transform) {
        if m.is_finite() {
            self.state.transform = m;
        }
    }

    /// `resetTransform`.
    pub fn reset_transform(&mut self) {
        self.state.transform = Transform::IDENTITY;
    }

    // --- Current path ---

    /// `beginPath`.
    pub fn begin_path(&mut self) {
        self.path = Path::new();
    }

    /// `closePath`.
    pub fn close_path(&mut self) {
        self.path.close_t();
    }

    /// `moveTo`.
    pub fn move_to(&mut self, x: f64, y: f64) {
        self.path.move_to_t(&self.state.transform, x, y);
    }

    /// `lineTo`.
    pub fn line_to(&mut self, x: f64, y: f64) {
        self.path.line_to_t(&self.state.transform, x, y);
    }

    /// `quadraticCurveTo`.
    pub fn quadratic_curve_to(&mut self, cpx: f64, cpy: f64, x: f64, y: f64) {
        self.path.quadratic_t(&self.state.transform, cpx, cpy, x, y);
    }

    /// `bezierCurveTo`.
    pub fn bezier_curve_to(&mut self, c1x: f64, c1y: f64, c2x: f64, c2y: f64, x: f64, y: f64) {
        self.path
            .bezier_t(&self.state.transform, c1x, c1y, c2x, c2y, x, y);
    }

    /// `arc`.
    ///
    /// # Errors
    /// [`Error::IndexSize`] for a negative radius.
    pub fn arc(
        &mut self,
        x: f64,
        y: f64,
        r: f64,
        start: f64,
        end: f64,
        ccw: bool,
    ) -> Result<(), Error> {
        self.path
            .ellipse_t(&self.state.transform, x, y, r, r, 0.0, start, end, ccw)
    }

    /// `ellipse`.
    ///
    /// # Errors
    /// [`Error::IndexSize`] for a negative radius.
    #[allow(clippy::too_many_arguments)] // the arguments of ellipse
    pub fn ellipse(
        &mut self,
        x: f64,
        y: f64,
        rx: f64,
        ry: f64,
        rotation: f64,
        start: f64,
        end: f64,
        ccw: bool,
    ) -> Result<(), Error> {
        let t = &self.state.transform;
        self.path
            .ellipse_t(t, x, y, rx, ry, rotation, start, end, ccw)
    }

    /// `arcTo`.
    ///
    /// # Errors
    /// [`Error::IndexSize`] for a negative radius.
    pub fn arc_to(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, r: f64) -> Result<(), Error> {
        self.path.arc_to_t(&self.state.transform, x1, y1, x2, y2, r)
    }

    /// `rect`.
    pub fn rect(&mut self, x: f64, y: f64, w: f64, h: f64) {
        self.path.rect_t(&self.state.transform, x, y, w, h);
    }

    /// `roundRect`.
    ///
    /// # Errors
    /// [`Error::Range`] for bad radii.
    pub fn round_rect(
        &mut self,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        radii: &[Radius],
    ) -> Result<(), Error> {
        self.path
            .round_rect_t(&self.state.transform, x, y, w, h, radii)
    }

    // --- Drawing model ---

    fn bounds(&self) -> IRect {
        IRect {
            x0: 0,
            y0: 0,
            x1: self.width as i32,
            y1: self.height as i32,
        }
    }

    /// The part of the bitmap drawing can change.
    fn clip_bounds(&self) -> IRect {
        let b = self.bounds();
        self.state.clip.as_ref().map_or(b, |c| b.intersect(&c.rect))
    }

    /// Composites a shape filled with `sampler`, and its shadow.
    fn draw(&mut self, shape: Shape, sampler: &Sampler) -> Result<(), Error> {
        let limit = self.clip_bounds();
        if limit.is_empty() {
            return Ok(());
        }
        let op = self.state.composite;
        let alpha = self.state.global_alpha;
        let shadow = self.shadow_layer(&shape, sampler, limit)?;
        let cov = shape.coverage(limit)?;
        let region = if op.affects_outside() {
            limit
        } else {
            cov.rect
        };
        let stride = self.width as usize;
        let mut target = Target {
            pixels: unique(&mut self.data)?,
            stride,
            clip: self.state.clip.as_deref(),
            op,
        };
        // The shadow goes under the shape, both with the current operator.
        if let Some((layer, color)) = shadow {
            let over = if op.affects_outside() {
                limit
            } else {
                layer.rect
            };
            target.run(over, |x, y| scale(color, layer.at(x, y)));
        }
        let solid = match sampler {
            Sampler::Solid(c) => Some(scale(*c, (alpha * 255.0 + 0.5) as u8)),
            _ => None,
        };
        // The common case, without a test per pixel.
        if let Some(c) = solid
            && op == CompositeOp::SourceOver
            && target.clip.is_none()
        {
            for y in cov.rect.y0..cov.rect.y1 {
                let Some(mask) = cov.row(y) else { continue };
                let from = (y as usize * stride + cov.rect.x0 as usize) * 4;
                let row = &mut target.pixels[from..from + mask.len() * 4];
                for (d, &m) in row.as_chunks_mut::<4>().0.iter_mut().zip(mask) {
                    if m == 0 {
                        continue;
                    }
                    let s = scale(c, m);
                    if s[3] == 255 {
                        *d = s;
                    } else {
                        let keep = 255 - s[3];
                        for (d, s) in d.iter_mut().zip(s) {
                            *d = s.saturating_add(mul255(*d, keep));
                        }
                    }
                }
            }
            return Ok(());
        }
        let factor = (alpha * 255.0 + 0.5) as u32;
        // An image at its own size, as video frames are drawn.
        if let Sampler::Texture(t) = sampler
            && let Some((dx, dy, [x0, y0, x1, y1])) = t.whole_pixels()
            && op == CompositeOp::SourceOver
            && target.clip.is_none()
            && factor == 255
        {
            for y in cov.rect.y0..cov.rect.y1 {
                let Some(mask) = cov.row(y) else { continue };
                let from = (y as usize * stride + cov.rect.x0 as usize) * 4;
                let row = &mut target.pixels[from..from + mask.len() * 4];
                let sy = (i64::from(y) + dy).clamp(y0, y1 - 1) as u32;
                let pixels = row.as_chunks_mut::<4>().0;
                for ((d, &m), x) in pixels.iter_mut().zip(mask).zip(cov.rect.x0..) {
                    let sx = (i64::from(x) + dx).clamp(x0, x1 - 1) as u32;
                    let s = scale(t.image.texel(sx, sy), m);
                    if s[3] == 255 {
                        *d = s;
                    } else {
                        let keep = 255 - s[3];
                        *d = std::array::from_fn(|i| s[i].saturating_add(mul255(d[i], keep)));
                    }
                }
            }
            return Ok(());
        }
        target.run(region, |x, y| {
            let m = cov.at(x, y);
            if m == 0 {
                return [0; 4];
            }
            match solid {
                Some(c) => scale(c, m),
                None => {
                    let s = sampler.sample(f64::from(x) + 0.5, f64::from(y) + 0.5);
                    scale(s, ((u32::from(m) * factor + 127) / 255) as u8)
                }
            }
        });
        Ok(())
    }

    /// The blurred alpha of the shape's shadow and the premultiplied shadow colour.
    fn shadow_layer(
        &self,
        shape: &Shape,
        sampler: &Sampler,
        limit: IRect,
    ) -> Result<Option<(Coverage, [u8; 4])>, Error> {
        let s = &self.state;
        let (dx, dy, blur) = (s.shadow_offset_x, s.shadow_offset_y, s.shadow_blur);
        if s.shadow_color.a == 0
            || s.composite == CompositeOp::Copy
            || (dx == 0.0 && dy == 0.0 && blur == 0.0)
        {
            return Ok(None);
        }
        let (_, reach) = shadow::boxes(blur);
        let mut moved = match shape {
            Shape::Polys(p, r) => Shape::Polys(p.clone(), *r),
            Shape::Rect(a, b) => Shape::Rect(*a, *b),
        };
        moved.translate(dx, dy);
        let around = limit.inflate(reach);
        let bounds = moved.bounds(around);
        if bounds.is_empty() {
            return Ok(None);
        }
        let area = bounds.inflate(reach).intersect(&around);
        let cov = moved.coverage(area)?;
        let mut data = alloc(area.area())?;
        let alpha = (s.global_alpha * 255.0 + 0.5) as u8;
        for (row, y) in data.chunks_exact_mut(area.width()).zip(area.y0..) {
            for (v, x) in row.iter_mut().zip(area.x0..) {
                let m = cov.at(x, y);
                if m != 0 {
                    let a = sampler.sample(f64::from(x) + 0.5 - dx, f64::from(y) + 0.5 - dy)[3];
                    *v = mul255(mul255(a, m), alpha);
                }
            }
        }
        shadow::blur(&mut data, area.width(), blur)?;
        // Only the part that can be seen is composited.
        let layer = Coverage { rect: area, data };
        let seen = area.intersect(&limit);
        let mut cut = alloc(seen.area())?;
        if !seen.is_empty() {
            for (row, y) in cut.chunks_exact_mut(seen.width()).zip(seen.y0..) {
                for (v, x) in row.iter_mut().zip(seen.x0..) {
                    *v = layer.at(x, y);
                }
            }
        }
        Ok(Some((
            Coverage {
                rect: seen,
                data: cut,
            },
            s.shadow_color.premultiplied(),
        )))
    }

    fn paint(&mut self, shape: Shape, stroke: bool) -> Result<(), Error> {
        let s = &self.state;
        let style = if stroke {
            &s.stroke_style
        } else {
            &s.fill_style
        };
        match Sampler::new(style, &s.transform, s.image_smoothing) {
            Some(sampler) => self.draw(shape, &sampler),
            None => Ok(()),
        }
    }

    // --- Rectangles ---

    /// `fillRect`.
    ///
    /// # Errors
    /// If memory is short.
    pub fn fill_rect(&mut self, x: f64, y: f64, w: f64, h: f64) -> Result<(), Error> {
        if !finite(&[x, y, w, h]) || w == 0.0 || h == 0.0 {
            return Ok(());
        }
        self.paint(Shape::rect(&self.state.transform, x, y, w, h), false)
    }

    /// `strokeRect`; it leaves the current path alone.
    ///
    /// # Errors
    /// If memory is short.
    pub fn stroke_rect(&mut self, x: f64, y: f64, w: f64, h: f64) -> Result<(), Error> {
        if !finite(&[x, y, w, h]) || (w == 0.0 && h == 0.0) {
            return Ok(());
        }
        let t = self.state.transform;
        let mut path = Path::new();
        if w == 0.0 || h == 0.0 {
            path.move_to_t(&t, x, y);
            path.line_to_t(&t, x + w, y + h);
        } else {
            path.rect_t(&t, x, y, w, h);
        }
        self.stroke_device(&path)
    }

    /// `clearRect`: transparent black inside the clip, whatever the state's compositing.
    ///
    /// # Errors
    /// If memory is short.
    pub fn clear_rect(&mut self, x: f64, y: f64, w: f64, h: f64) -> Result<(), Error> {
        if !finite(&[x, y, w, h]) || w == 0.0 || h == 0.0 {
            return Ok(());
        }
        let cov = Shape::rect(&self.state.transform, x, y, w, h).coverage(self.clip_bounds())?;
        let stride = self.width as usize;
        let mut target = Target {
            pixels: unique(&mut self.data)?,
            stride,
            clip: self.state.clip.as_deref(),
            op: CompositeOp::DestinationOut,
        };
        target.run(cov.rect, |x, y| [0, 0, 0, cov.at(x, y)]);
        Ok(())
    }

    // --- Paths ---

    fn fill_device(&mut self, path: &Path, rule: FillRule) -> Result<(), Error> {
        let polys = fill_polys(path, self.bounds().inflate(self.shadow_reach()));
        self.paint(Shape::Polys(polys, rule), false)
    }

    /// How far outside the bitmap a shape can be and still cast a shadow on it.
    fn shadow_reach(&self) -> i32 {
        let s = &self.state;
        if s.shadow_color.a == 0 {
            return 0;
        }
        let offset = s.shadow_offset_x.abs().max(s.shadow_offset_y.abs());
        offset.min(1e8) as i32 + shadow::boxes(s.shadow_blur).1 + 1
    }

    /// `fill()`.
    ///
    /// # Errors
    /// If memory is short.
    pub fn fill(&mut self, rule: FillRule) -> Result<(), Error> {
        let path = std::mem::take(&mut self.path);
        let result = self.fill_device(&path, rule);
        self.path = path;
        result
    }

    /// `fill(path)`.
    ///
    /// # Errors
    /// If memory is short.
    pub fn fill_path(&mut self, path: &Path, rule: FillRule) -> Result<(), Error> {
        self.fill_outline(path, Transform::IDENTITY, rule)
    }

    /// Fills `path` under `extra` and then the current transform, for glyph outlines.
    /// Gradients and patterns stay in the current user space.
    ///
    /// # Errors
    /// If memory is short.
    pub fn fill_outline(
        &mut self,
        path: &Path,
        extra: Transform,
        rule: FillRule,
    ) -> Result<(), Error> {
        let device = path.transformed(&self.state.transform.multiply(&extra));
        self.fill_device(&device, rule)
    }

    /// The polygons of the stroke of a device space path, in device space. Only what
    /// can show inside `target` is kept.
    fn stroke_polys(&self, path: &Path, target: (Pt, Pt)) -> Vec<Vec<Pt>> {
        let s = &self.state;
        let t = s.transform;
        // The pen lives in user space: go there and back.
        let Some(inv) = t.inverse() else {
            return Vec::new();
        };
        let scale = t.max_scale();
        if !scale.is_finite() || scale == 0.0 {
            return Vec::new();
        }
        let reach = s.line_width / 2.0 * s.miter_limit.max(1.5);
        let corners = [
            target.0,
            (target.1.0, target.0.1),
            target.1,
            (target.0.0, target.1.1),
        ]
        .map(|p| inv.apply(p));
        let mut min = (f64::INFINITY, f64::INFINITY);
        let mut max = (f64::NEG_INFINITY, f64::NEG_INFINITY);
        for p in corners {
            min = (min.0.min(p.0), min.1.min(p.1));
            max = (max.0.max(p.0), max.1.max(p.1));
        }
        let window = (
            (min.0 - reach, min.1 - reach),
            (max.0 + reach, max.1 + reach),
        );
        let user = path.transformed(&inv);
        let dashed = !s.line_dash.is_empty();
        let polys = flatten(
            &user,
            &Flatten {
                tolerance: 0.1 / scale,
                window: (!dashed).then_some(window),
            },
        );
        let pen = Pen {
            width: s.line_width,
            cap: s.line_cap,
            join: s.line_join,
            miter_limit: s.miter_limit,
            dash: &s.line_dash,
            dash_offset: s.line_dash_offset,
            scale,
            window,
        };
        let mut out = outline(&polys, &pen);
        for p in out.iter_mut().flatten() {
            *p = t.apply(*p);
        }
        out.retain(|poly| poly.iter().all(|p| finite(&[p.0, p.1])));
        out
    }

    fn stroke_device(&mut self, path: &Path) -> Result<(), Error> {
        let area = self.bounds().inflate(self.shadow_reach().saturating_add(1));
        let polys = self.stroke_polys(
            path,
            (
                (f64::from(area.x0), f64::from(area.y0)),
                (f64::from(area.x1), f64::from(area.y1)),
            ),
        );
        self.paint(Shape::Polys(polys, FillRule::NonZero), true)
    }

    /// `stroke()`.
    ///
    /// # Errors
    /// If memory is short.
    pub fn stroke(&mut self) -> Result<(), Error> {
        let path = std::mem::take(&mut self.path);
        let result = self.stroke_device(&path);
        self.path = path;
        result
    }

    /// `stroke(path)`.
    ///
    /// # Errors
    /// If memory is short.
    pub fn stroke_path(&mut self, path: &Path) -> Result<(), Error> {
        self.stroke_outline(path, Transform::IDENTITY)
    }

    /// Strokes `path` under `extra` with the pen of the current transform, for
    /// `strokeText`: `extra` scales the glyphs, not the line width.
    ///
    /// # Errors
    /// If memory is short.
    pub fn stroke_outline(&mut self, path: &Path, extra: Transform) -> Result<(), Error> {
        let device = path.transformed(&self.state.transform.multiply(&extra));
        self.stroke_device(&device)
    }

    // --- Clip and hit testing ---

    fn clip_device(&mut self, path: &Path, rule: FillRule) -> Result<(), Error> {
        let limit = self.clip_bounds();
        let polys = fill_polys(path, self.bounds());
        let mut cov = Shape::Polys(polys, rule).coverage(limit)?;
        if let Some(old) = &self.state.clip {
            let rect = cov.rect;
            if !rect.is_empty() {
                // The new mask lies within the old one.
                let skip = (rect.x0 - old.rect.x0) as usize;
                for (row, y) in cov.data.chunks_exact_mut(rect.width()).zip(rect.y0..) {
                    let Some(before) = old.row(y) else { continue };
                    for (v, &o) in row.iter_mut().zip(&before[skip..]) {
                        *v = mul255(*v, o);
                    }
                }
            }
        }
        // Each saved state may hold a mask of its own.
        let mut seen = HashSet::new();
        let held: usize = self
            .saved
            .iter()
            .filter_map(|s| s.clip.as_ref())
            .filter(|c| seen.insert(Arc::as_ptr(c)))
            .map(|c| c.data.len())
            .sum();
        if held + cov.data.len() > MAX_CLIP_BYTES {
            return Err(Error::OutOfMemory);
        }
        self.state.clip = Some(Arc::new(cov));
        Ok(())
    }

    /// `clip()`: intersects the clip with the current path.
    ///
    /// # Errors
    /// If memory is short; the clip is then unchanged.
    pub fn clip(&mut self, rule: FillRule) -> Result<(), Error> {
        let path = std::mem::take(&mut self.path);
        let result = self.clip_device(&path, rule);
        self.path = path;
        result
    }

    /// `clip(path)`.
    ///
    /// # Errors
    /// If memory is short.
    pub fn clip_path(&mut self, path: &Path, rule: FillRule) -> Result<(), Error> {
        self.clip_device(&path.transformed(&self.state.transform), rule)
    }

    fn device_contains(path: &Path, x: f64, y: f64, rule: FillRule) -> bool {
        if !finite(&[x, y]) {
            return false;
        }
        let polys = flatten(
            path,
            &Flatten {
                tolerance: 0.01,
                window: Some(((x - 1.0, y - 1.0), (x + 1.0, y + 1.0))),
            },
        );
        contains(polys.iter().map(|p| p.pts.as_slice()), (x, y), rule)
    }

    /// `isPointInPath(x, y)`: the point is in canvas pixels, not transformed.
    #[must_use]
    pub fn is_point_in_path(&self, x: f64, y: f64, rule: FillRule) -> bool {
        Self::device_contains(&self.path, x, y, rule)
    }

    /// `isPointInPath(path, x, y)`.
    #[must_use]
    pub fn is_point_in_path2d(&self, path: &Path, x: f64, y: f64, rule: FillRule) -> bool {
        Self::device_contains(&path.transformed(&self.state.transform), x, y, rule)
    }

    fn device_stroke_contains(&self, path: &Path, x: f64, y: f64) -> bool {
        if !finite(&[x, y]) {
            return false;
        }
        let polys = self.stroke_polys(path, ((x - 1.0, y - 1.0), (x + 1.0, y + 1.0)));
        contains(polys.iter().map(Vec::as_slice), (x, y), FillRule::NonZero)
    }

    /// `isPointInStroke(x, y)`.
    #[must_use]
    pub fn is_point_in_stroke(&self, x: f64, y: f64) -> bool {
        self.device_stroke_contains(&self.path, x, y)
    }

    /// `isPointInStroke(path, x, y)`.
    #[must_use]
    pub fn is_point_in_stroke2d(&self, path: &Path, x: f64, y: f64) -> bool {
        self.device_stroke_contains(&path.transformed(&self.state.transform), x, y)
    }

    // --- Images ---

    /// `drawImage(image, dx, dy)`.
    ///
    /// # Errors
    /// If memory is short.
    pub fn draw_image(&mut self, image: &Image, dx: f64, dy: f64) -> Result<(), Error> {
        let (w, h) = (f64::from(image.width), f64::from(image.height));
        self.draw_image_cropped(image, 0.0, 0.0, w, h, dx, dy, w, h)
    }

    /// `drawImage(image, dx, dy, dw, dh)`.
    ///
    /// # Errors
    /// If memory is short.
    pub fn draw_image_scaled(
        &mut self,
        image: &Image,
        dx: f64,
        dy: f64,
        dw: f64,
        dh: f64,
    ) -> Result<(), Error> {
        let (w, h) = (f64::from(image.width), f64::from(image.height));
        self.draw_image_cropped(image, 0.0, 0.0, w, h, dx, dy, dw, dh)
    }

    /// `drawImage(image, sx, sy, sw, sh, dx, dy, dw, dh)`. Negative sizes move the
    /// origin and do not mirror; a source rectangle reaching outside the image is cut,
    /// and the destination with it.
    ///
    /// # Errors
    /// If memory is short.
    #[allow(clippy::too_many_arguments)] // the arguments of drawImage
    pub fn draw_image_cropped(
        &mut self,
        image: &Image,
        sx: f64,
        sy: f64,
        sw: f64,
        sh: f64,
        dx: f64,
        dy: f64,
        dw: f64,
        dh: f64,
    ) -> Result<(), Error> {
        if !finite(&[sx, sy, sw, sh, dx, dy, dw, dh]) || sw == 0.0 || sh == 0.0 {
            return Ok(());
        }
        let normal = |p: f64, s: f64| (p.min(p + s), s.abs());
        let ((sx, sw), (sy, sh)) = (normal(sx, sw), normal(sy, sh));
        let ((dx, dw), (dy, dh)) = (normal(dx, dw), normal(dy, dh));
        let (iw, ih) = (f64::from(image.width), f64::from(image.height));
        let (x0, y0) = (sx.max(0.0), sy.max(0.0));
        let (x1, y1) = ((sx + sw).min(iw), (sy + sh).min(ih));
        if x1 <= x0 || y1 <= y0 || dw == 0.0 || dh == 0.0 {
            return Ok(());
        }
        let (kx, ky) = (dw / sw, dh / sh);
        let (dx, dy) = (dx + (x0 - sx) * kx, dy + (y0 - sy) * ky);
        let (dw, dh) = ((x1 - x0) * kx, (y1 - y0) * ky);
        let t = self.state.transform;
        // Image pixels to device pixels, and back for sampling.
        let to_user = Transform::new(kx, 0.0, 0.0, ky, dx - x0 * kx, dy - y0 * ky);
        let Some(map) = t.multiply(&to_user).inverse() else {
            return Ok(());
        };
        let sampler = Sampler::Texture(Box::new(Texture {
            image: image.clone(),
            map,
            crop: (x0, y0, x1, y1),
            repeat: (false, false),
            decal: false,
            smooth: self.state.image_smoothing,
        }));
        self.draw(Shape::rect(&t, dx, dy, dw, dh), &sampler)
    }

    // --- Pixels ---

    /// `getImageData(sx, sy, sw, sh)`; pixels outside the canvas are transparent black.
    ///
    /// # Errors
    /// [`Error::IndexSize`] for a size of zero, or if it is too large.
    pub fn get_image_data(&self, sx: i32, sy: i32, sw: i32, sh: i32) -> Result<ImageData, Error> {
        let mut out = ImageData::new(sw, sh)?;
        let start = |p: i32, s: i32| i64::from(p) + i64::from(s.min(0));
        let (left, top) = (start(sx, sw), start(sy, sh));
        let x0 = left.max(0);
        let x1 = (left + i64::from(out.width)).min(i64::from(self.width));
        let y0 = top.max(0);
        let y1 = (top + i64::from(out.height)).min(i64::from(self.height));
        for y in y0..y1 {
            for x in x0..x1 {
                let from = (y as usize * self.width as usize + x as usize) * 4;
                let to = ((y - top) as usize * out.width as usize + (x - left) as usize) * 4;
                let p = &self.data[from..from + 4];
                out.data[to..to + 4].copy_from_slice(&unpremultiply([p[0], p[1], p[2], p[3]]));
            }
        }
        Ok(out)
    }

    /// `putImageData(data, dx, dy)`: replaces pixels, ignoring the state.
    ///
    /// # Errors
    /// [`Error::InvalidData`] if the data's length does not fit its size.
    pub fn put_image_data(&mut self, data: &ImageData, dx: i32, dy: i32) -> Result<(), Error> {
        let (w, h) = (i64::from(data.width), i64::from(data.height));
        self.put(data, dx, dy, (0, 0, w, h))
    }

    /// `putImageData` with a dirty rectangle, in the coordinates of the data.
    ///
    /// # Errors
    /// As [`Canvas::put_image_data`].
    #[allow(clippy::too_many_arguments)] // the arguments of putImageData
    pub fn put_image_data_dirty(
        &mut self,
        data: &ImageData,
        dx: i32,
        dy: i32,
        dirty_x: i32,
        dirty_y: i32,
        dirty_width: i32,
        dirty_height: i32,
    ) -> Result<(), Error> {
        let normal = |p: i32, s: i32| {
            let (p, s) = (i64::from(p), i64::from(s));
            (p.min(p + s), s.abs())
        };
        let (x, w) = normal(dirty_x, dirty_width);
        let (y, h) = normal(dirty_y, dirty_height);
        self.put(data, dx, dy, (x, y, w, h))
    }

    fn put(
        &mut self,
        data: &ImageData,
        dx: i32,
        dy: i32,
        (x, y, w, h): (i64, i64, i64, i64),
    ) -> Result<(), Error> {
        let expected = u64::from(data.width) * u64::from(data.height);
        if expected.checked_mul(4) != Some(data.data.len() as u64) {
            return Err(Error::InvalidData);
        }
        let (dx, dy) = (i64::from(dx), i64::from(dy));
        // The dirty rectangle within the data, then within the canvas.
        let x0 = x.max(0).max(-dx);
        let y0 = y.max(0).max(-dy);
        let x1 = (x + w)
            .min(i64::from(data.width))
            .min(i64::from(self.width) - dx);
        let y1 = (y + h)
            .min(i64::from(data.height))
            .min(i64::from(self.height) - dy);
        if x1 <= x0 || y1 <= y0 {
            return Ok(());
        }
        let width = self.width as usize;
        let pixels = unique(&mut self.data)?;
        for row in y0..y1 {
            for col in x0..x1 {
                let from = (row as usize * data.width as usize + col as usize) * 4;
                let to = ((row + dy) as usize * width + (col + dx) as usize) * 4;
                let p = &data.data[from..from + 4];
                pixels[to..to + 4]
                    .copy_from_slice(&crate::color::premultiply([p[0], p[1], p[2], p[3]]));
            }
        }
        Ok(())
    }
}
