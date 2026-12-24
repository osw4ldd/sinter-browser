//! `CanvasRenderingContext2D` (HTML §4.12.5.1): each member converts its arguments and
//! calls `sinter-canvas`.
//!
//! Text is not here yet. Its methods need the page's fonts, which only the embedder has:
//! it can hand glyph outlines as [`sinter_canvas::Path`]s to the realm, and [`on_canvas`]
//! with `Canvas::fill_outline` and `stroke_outline` draws them.

use std::cell::RefCell;
use std::rc::Rc;

use boa_engine::object::builtins::JsArray;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsObject, JsResult, JsValue, NativeFunction, Trace,
};
use sinter_canvas::{
    Canvas, Color, CompositeOp, Error, Gradient, Image, LineCap, LineJoin, Pattern, Repetition,
    State, Style, TextAlign, TextBaseline, TextDirection, Transform,
};
use sinter_dom::NodeId;
use sinter_style::css;

use crate::canvas::{Bitmap, bitmap, exception, reserve, security_error};
use crate::canvas_objects::{
    GradientObject, ImageDataObject, Method, PatternObject, class, done, fill_rule, finite,
    image_data, long, matrix_arg, matrix_object, native, need, nums, object, path_methods, path_of,
    pixels_of,
};
use crate::host::{
    define_accessor, define_value, host, js_str, node_of, to_string, type_error, with_doc,
};
use crate::image_element::{self, ImageStatus};
use crate::platform::items;
use crate::webapi::dom_exception;

/// `save()` calls that count; the core has the same limit with some room to spare.
const MAX_SAVES: usize = 9_000;
/// Colour texts remembered.
const MAX_COLORS: usize = 512;

/// The gradient or pattern objects in `fillStyle` and `strokeStyle`.
#[derive(Debug, Clone, Default, Trace, Finalize)]
struct Styles {
    fill: Option<JsObject>,
    stroke: Option<JsObject>,
}

/// A context object.
#[derive(Debug, Trace, Finalize, JsData)]
struct Context2d {
    /// The element. It has this object in a hidden property, so both live equally long.
    canvas: JsObject,
    #[unsafe_ignore_trace]
    bitmap: Rc<RefCell<Bitmap>>,
    styles: Styles,
    saved: Vec<Styles>,
    /// The epoch of the bitmap that `styles` and `saved` belong to.
    #[unsafe_ignore_trace]
    epoch: u32,
}

impl Context2d {
    /// Forgets the styles from before a reset.
    fn sync(&mut self) {
        let epoch = self.bitmap.borrow().epoch;
        if self.epoch != epoch {
            self.epoch = epoch;
            self.styles = Styles::default();
            self.saved.clear();
        }
    }
}

pub(crate) fn new_context(
    ctx: &mut Context,
    canvas: JsObject,
    bitmap: Rc<RefCell<Bitmap>>,
) -> JsResult<JsObject> {
    let epoch = bitmap.borrow().epoch;
    let data = Context2d {
        canvas,
        bitmap,
        styles: Styles::default(),
        saved: Vec::new(),
        epoch,
    };
    Ok(object(ctx, "CanvasRenderingContext2D", data))
}

fn with_context<R>(this: &JsValue, f: impl FnOnce(&mut Context2d) -> R) -> JsResult<R> {
    let o = this.as_object();
    let mut c = (o.as_ref())
        .and_then(|o| o.downcast_mut::<Context2d>())
        .ok_or_else(|| type_error("Illegal invocation"))?;
    c.sync();
    Ok(f(&mut c))
}

fn with_bitmap<R>(this: &JsValue, f: impl FnOnce(&mut Bitmap) -> R) -> JsResult<R> {
    with_context(this, |c| f(&mut c.bitmap.borrow_mut()))
}

/// Runs `f` on the canvas of the context `this`, for what changes no pixels.
fn on_canvas<R>(this: &JsValue, f: impl FnOnce(&mut Canvas) -> R) -> JsResult<R> {
    with_bitmap(this, |b| f(&mut b.canvas))
}

/// Runs a drawing operation on the canvas of the context `this`.
fn draw(this: &JsValue, f: impl FnOnce(&mut Canvas) -> Result<(), Error>) -> JsResult<JsValue> {
    with_bitmap(this, |b| b.draw(f))?;
    Ok(JsValue::undefined())
}

fn state<R>(this: &JsValue, f: impl FnOnce(&State) -> R) -> JsResult<R> {
    on_canvas(this, |c| f(c.state()))
}

// --- Colours ------------------------------------------------------------------------------------

/// Parses a CSS colour. `currentcolor` is that of `element`, else black. System colours
/// have fixed values: a page could read the user's own back.
pub(crate) fn parse_color(ctx: &Context, text: &str, element: Option<NodeId>) -> Option<Color> {
    let h = host(ctx);
    if let Some(c) = h.borrow().canvas.colors.get(text) {
        return *c;
    }
    if text.trim().eq_ignore_ascii_case("currentcolor") {
        let own = element.and_then(|id| {
            let style = with_doc(ctx, |d| d.attr(id, "style").map(str::to_owned))?;
            let decls = css::parse_declaration_list(&style);
            let color = decls.iter().rev().find(|d| d.name == "color")?;
            convert(sinter_style::values::parse_color(color.value.first()?)?)
        });
        return Some(own.unwrap_or(Color::BLACK));
    }
    let color = parse_static_color(text);
    let mut h = h.borrow_mut();
    if h.canvas.colors.len() >= MAX_COLORS {
        h.canvas.colors.clear();
    }
    h.canvas.colors.insert(text.to_owned(), color);
    color
}

fn parse_static_color(text: &str) -> Option<Color> {
    if text.contains([';', '{', '}', '!']) {
        return None;
    }
    let decls = css::parse_declaration_list(&format!("color:{text}"));
    let [decl] = decls.as_slice() else {
        return None;
    };
    let [value] = decl.value.as_slice() else {
        return None;
    };
    convert(sinter_style::values::parse_color(value)?)
}

fn convert(c: sinter_style::Color) -> Option<Color> {
    use sinter_style::Color as Css;
    let hex = |v: u32| Color::rgba((v >> 16) as u8, (v >> 8) as u8, v as u8, 255);
    Some(match c {
        Css::Rgba { r, g, b, a } => Color::rgba(r, g, b, a),
        Css::Canvas | Css::AccentColorText => hex(0xff_ffff),
        Css::CanvasText => hex(0),
        Css::LinkText => hex(0x00_00ee),
        Css::AccentColor => hex(0x00_75ff),
        Css::GrayText => hex(0x80_8080),
        Css::ButtonFace => hex(0xf0_f0f0),
        Css::ButtonBorder => hex(0x76_7676),
        Css::LightDark {
            light: [r, g, b, a],
            ..
        } => Color::rgba(r, g, b, a),
        Css::CurrentColor => return None,
    })
}

/// HTML "serialization of a color".
fn serialize_color(c: Color) -> String {
    let Color { r, g, b, a } = c;
    if a == 255 {
        return format!("#{r:02x}{g:02x}{b:02x}");
    }
    // Two decimals if they stand for the same value, else three (CSSOM).
    let exact = f64::from(a) / 255.0;
    let short = (exact * 100.0).round() / 100.0;
    let alpha = if (short * 255.0).round() as u8 == a {
        short
    } else {
        (exact * 1000.0).round() / 1000.0
    };
    format!("rgba({r}, {g}, {b}, {alpha})")
}

// --- fillStyle and strokeStyle ------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Use {
    Fill,
    Stroke,
}

impl Use {
    fn slot(self, styles: &mut Styles) -> &mut Option<JsObject> {
        match self {
            Use::Fill => &mut styles.fill,
            Use::Stroke => &mut styles.stroke,
        }
    }

    fn set(self, c: &mut Canvas, style: Style) {
        match self {
            Use::Fill => c.set_fill_style(style),
            Use::Stroke => c.set_stroke_style(style),
        }
    }
}

fn get_style(this: &JsValue, what: Use) -> JsResult<JsValue> {
    with_context(this, |c| {
        if let Some(o) = what.slot(&mut c.styles) {
            return o.clone().into();
        }
        let b = c.bitmap.borrow();
        let state = b.canvas.state();
        let style = match what {
            Use::Fill => &state.fill_style,
            Use::Stroke => &state.stroke_style,
        };
        js_str(&match style {
            Style::Color(c) => serialize_color(*c),
            _ => String::new(),
        })
    })
}

fn set_style(this: &JsValue, v: &JsValue, what: Use, ctx: &mut Context) -> JsResult<JsValue> {
    let object = v.as_object();
    let paint = object.as_ref().and_then(|o| {
        if let Some(g) = o.downcast_ref::<GradientObject>() {
            return Some((Style::Gradient(g.0.clone()), true));
        }
        let p = o.downcast_ref::<PatternObject>()?;
        Some((Style::Pattern(p.pattern.clone()), p.clean))
    });
    let (style, clean, keep) = match paint {
        Some((style, clean)) => (style, clean, object),
        None => {
            let text = to_string(v, ctx)?;
            let id = element(this, ctx)?;
            match parse_color(ctx, &text, id) {
                Some(c) => (Style::Color(c), true, None),
                None => return Ok(JsValue::undefined()),
            }
        }
    };
    with_context(this, |c| {
        *what.slot(&mut c.styles) = keep;
        let mut b = c.bitmap.borrow_mut();
        b.clean &= clean;
        what.set(&mut b.canvas, style);
    })?;
    Ok(JsValue::undefined())
}

/// The canvas element of a context.
fn element(this: &JsValue, ctx: &mut Context) -> JsResult<Option<NodeId>> {
    let canvas = with_context(this, |c| c.canvas.clone())?;
    Ok(node_of(ctx, &canvas.into()))
}

fn save(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    with_context(this, |c| {
        if c.saved.len() < MAX_SAVES {
            c.saved.push(c.styles.clone());
            c.bitmap.borrow_mut().canvas.save();
        }
    })?;
    Ok(JsValue::undefined())
}

fn restore(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    with_context(this, |c| {
        if let Some(s) = c.saved.pop() {
            c.styles = s;
            c.bitmap.borrow_mut().canvas.restore();
        }
    })?;
    Ok(JsValue::undefined())
}

// --- Drawing ------------------------------------------------------------------------------------

fn clear_rect(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let [x, y, w, h] = nums(args, "clearRect", ctx)?;
    with_bitmap(this, |b| {
        if b.opaque {
            b.blacken(x, y, w, h);
            b.touch();
        } else {
            b.draw(|c| c.clear_rect(x, y, w, h));
        }
    })?;
    Ok(JsValue::undefined())
}

/// `fill`, `clip`: `(fillRule)` or `(path, fillRule)`.
fn fill(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    match path_of(args.get_or_undefined(0)) {
        Some(path) => {
            let rule = fill_rule(args.get_or_undefined(1), ctx)?;
            draw(this, |c| c.fill_path(&path, rule))
        }
        None => {
            let rule = fill_rule(args.get_or_undefined(0), ctx)?;
            draw(this, |c| c.fill(rule))
        }
    }
}

fn clip(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let r = match path_of(args.get_or_undefined(0)) {
        Some(path) => {
            let rule = fill_rule(args.get_or_undefined(1), ctx)?;
            on_canvas(this, |c| c.clip_path(&path, rule))?
        }
        None => {
            let rule = fill_rule(args.get_or_undefined(0), ctx)?;
            on_canvas(this, |c| c.clip(rule))?
        }
    };
    done(r, ctx)
}

fn path_argument(args: &[JsValue]) -> JsResult<Option<sinter_canvas::Path>> {
    match args.first() {
        None => Ok(None),
        Some(v) => path_of(v)
            .map(Some)
            .ok_or_else(|| type_error("parameter 1 is not of type 'Path2D'")),
    }
}

fn stroke(this: &JsValue, args: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    match path_argument(args)? {
        Some(path) => draw(this, |c| c.stroke_path(&path)),
        None => draw(this, Canvas::stroke),
    }
}

fn is_point_in_path(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let path = path_of(args.get_or_undefined(0));
    let args = &args[usize::from(path.is_some())..];
    let [x, y] = nums(args, "isPointInPath", ctx)?;
    let rule = fill_rule(args.get_or_undefined(2), ctx)?;
    let inside = on_canvas(this, |c| match &path {
        Some(p) => c.is_point_in_path2d(p, x, y, rule),
        None => c.is_point_in_path(x, y, rule),
    })?;
    Ok(inside.into())
}

fn is_point_in_stroke(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let path = path_of(args.get_or_undefined(0));
    let args = &args[usize::from(path.is_some())..];
    let [x, y] = nums(args, "isPointInStroke", ctx)?;
    let inside = on_canvas(this, |c| match &path {
        Some(p) => c.is_point_in_stroke2d(p, x, y),
        None => c.is_point_in_stroke(x, y),
    })?;
    Ok(inside.into())
}

// --- Transforms and dashes ----------------------------------------------------------------------

fn set_transform(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let m = if args.len() <= 1 {
        matrix_arg(args.get_or_undefined(0), ctx)?
    } else {
        let [a, b, c, d, e, f] = nums(args, "setTransform", ctx)?;
        Transform::new(a, b, c, d, e, f)
    };
    on_canvas(this, |c| c.set_transform(m))?;
    Ok(JsValue::undefined())
}

fn set_line_dash(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    need(args, 1, "setLineDash")?;
    if !args[0].is_object() {
        return Err(type_error("setLineDash: parameter 1 is not a sequence"));
    }
    let list = items(&args[0], ctx)?;
    let list = (list.iter())
        .map(|v| v.to_number(ctx))
        .collect::<JsResult<Vec<f64>>>()?;
    on_canvas(this, |c| c.set_line_dash(&list))?;
    Ok(JsValue::undefined())
}

fn get_line_dash(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let dash = state(this, |s| s.line_dash.clone())?;
    Ok(JsArray::from_iter(dash.iter().map(|v| JsValue::from(*v)), ctx).into())
}

// --- Gradients, patterns and images -------------------------------------------------------------

fn gradient(ctx: &mut Context, g: Option<Gradient>) -> JsResult<JsValue> {
    let g = g.ok_or_else(|| type_error("a value is not finite"))?;
    Ok(object(ctx, "CanvasGradient", GradientObject(g)).into())
}

fn linear_gradient(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    with_context(this, |_| ())?;
    let [x0, y0, x1, y1] = finite(args, "createLinearGradient", ctx)?;
    gradient(ctx, Gradient::linear(x0, y0, x1, y1))
}

fn radial_gradient(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    with_context(this, |_| ())?;
    let [x0, y0, r0, x1, y1, r1] = finite(args, "createRadialGradient", ctx)?;
    let g = Gradient::radial(x0, y0, r0, x1, y1, r1).map_err(|e| exception(ctx, e))?;
    gradient(ctx, Some(g))
}

fn conic_gradient(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    with_context(this, |_| ())?;
    let [start, x, y] = finite(args, "createConicGradient", ctx)?;
    gradient(ctx, Gradient::conic(start, x, y))
}

/// Something to draw.
struct Source {
    image: Image,
    /// Its size in CSS pixels, the unit of the arguments.
    size: (f64, f64),
    /// Scripts may read its pixels.
    clean: bool,
}

impl Source {
    /// Image pixels per CSS pixel.
    fn density(&self) -> (f64, f64) {
        (
            f64::from(self.image.width()) / self.size.0,
            f64::from(self.image.height()) / self.size.1,
        )
    }
}

/// HTML "check the usability of the image argument". `None`: nothing to draw yet.
fn source(ctx: &mut Context, v: &JsValue) -> JsResult<Option<Source>> {
    let node = node_of(ctx, v);
    let name = node.and_then(|n| with_doc(ctx, |d| d.local_name(n).map(str::to_owned)));
    let (Some(node), Some(name)) = (node, name) else {
        return Err(not_an_image());
    };
    match name.as_str() {
        "canvas" => canvas_source(ctx, node),
        "img" => match image_element::status(ctx, node) {
            ImageStatus::Broken => {
                let message = "the image is in the 'broken' state";
                Err(dom_exception(ctx, message, "InvalidStateError"))
            }
            ImageStatus::Loading => Ok(None),
            ImageStatus::Ready(picture) => {
                let (w, h) = picture.size;
                if w <= 0.0 || h <= 0.0 {
                    return Ok(None);
                }
                let clean = picture.clean;
                let image = image_element::pixels(ctx, &picture);
                Ok(image.map(|image| Source {
                    image,
                    size: (f64::from(w), f64::from(h)),
                    clean,
                }))
            }
        },
        "video" => Ok(
            image_element::video_frame(ctx, node).map(|(image, clean)| Source {
                size: (f64::from(image.width()), f64::from(image.height())),
                image,
                clean,
            }),
        ),
        _ => Err(not_an_image()),
    }
}

fn not_an_image() -> boa_engine::JsError {
    type_error(
        "parameter 1 is not of type '(HTMLImageElement or HTMLCanvasElement or HTMLVideoElement)'",
    )
}

fn canvas_source(ctx: &mut Context, node: NodeId) -> JsResult<Option<Source>> {
    let (w, h) = with_doc(ctx, |d| d.canvas_size(node));
    if w == 0 || h == 0 {
        let message = "the canvas has a width or height of 0";
        return Err(dom_exception(ctx, message, "InvalidStateError"));
    }
    let (image, clean) = match bitmap(ctx, node) {
        Some(b) => {
            let b = b.borrow();
            (b.canvas.to_image(), b.clean)
        }
        // Blank, but some operators clear what is below.
        None => match Canvas::new(w, h) {
            Ok(c) => (c.to_image(), true),
            Err(_) => return Ok(None),
        },
    };
    let size = (f64::from(image.width()), f64::from(image.height()));
    Ok((size.0 > 0.0).then_some(Source { image, size, clean }))
}

fn draw_image(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    with_context(this, |_| ())?;
    let numbers = args.get(1..).unwrap_or_default();
    let (from, to) = match args.len() {
        0..=2 => {
            need(args, 3, "drawImage")?;
            return Ok(JsValue::undefined());
        }
        3 | 4 => {
            let [x, y] = nums(numbers, "drawImage", ctx)?;
            (None, (x, y, None))
        }
        5..=8 => {
            let [x, y, w, h] = nums(numbers, "drawImage", ctx)?;
            (None, (x, y, Some((w, h))))
        }
        _ => {
            let [sx, sy, sw, sh, x, y, w, h] = nums(numbers, "drawImage", ctx)?;
            (Some([sx, sy, sw, sh]), (x, y, Some((w, h))))
        }
    };
    let Some(src) = source(ctx, &args[0])? else {
        return Ok(JsValue::undefined());
    };
    let (x, y, size) = to;
    let (w, h) = size.unwrap_or(src.size);
    let (kx, ky) = src.density();
    let [sx, sy, sw, sh] = from.unwrap_or([0.0, 0.0, src.size.0, src.size.1]);
    with_bitmap(this, |b| {
        // Before anything is drawn, whatever becomes of it.
        b.clean &= src.clean;
        b.draw(|c| {
            c.draw_image_cropped(&src.image, sx * kx, sy * ky, sw * kx, sh * ky, x, y, w, h)
        });
    })?;
    Ok(JsValue::undefined())
}

fn create_pattern(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    with_context(this, |_| ())?;
    need(args, 2, "createPattern")?;
    let name = if args[1].is_null() {
        String::new()
    } else {
        to_string(&args[1], ctx)?
    };
    let src = source(ctx, &args[0])?;
    let Some(repetition) = Repetition::from_name(&name) else {
        let message = format!("createPattern: '{name}' is not a repetition");
        return Err(dom_exception(ctx, &message, "SyntaxError"));
    };
    let Some(src) = src else {
        return Ok(JsValue::null());
    };
    let bytes = src.image.premultiplied_pixels().len();
    let Some(memory) = reserve(ctx, bytes) else {
        return Err(exception(ctx, Error::OutOfMemory));
    };
    let (kx, ky) = src.density();
    let p = PatternObject {
        clean: src.clean,
        scale: (1.0 / kx, 1.0 / ky),
        pattern: Pattern::new(src.image, repetition),
        _memory: memory,
    };
    p.set_transform(Transform::IDENTITY);
    Ok(object(ctx, "CanvasPattern", p).into())
}

// --- Pixels -------------------------------------------------------------------------------------

/// `createImageData(imageData)` or `createImageData(width, height)`.
fn create_image_data(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    with_context(this, |_| ())?;
    need(args, 1, "createImageData")?;
    let like =
        (args[0].as_object()).and_then(|o| o.downcast_ref::<ImageDataObject>().map(|d| d.size));
    let (w, h) = match like {
        Some((w, h)) => (
            i32::try_from(w).unwrap_or(i32::MAX),
            i32::try_from(h).unwrap_or(i32::MAX),
        ),
        None => {
            need(args, 2, "createImageData")?;
            (long(&args[0], ctx)?, long(&args[1], ctx)?)
        }
    };
    let blank = sinter_canvas::ImageData::new(w, h).map_err(|e| exception(ctx, e))?;
    Ok(image_data(ctx, blank)?.into())
}

fn get_image_data(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    need(args, 4, "getImageData")?;
    let mut at = [0; 4];
    for (to, v) in at.iter_mut().zip(args) {
        *to = long(v, ctx)?;
    }
    let [x, y, w, h] = at;
    if w == 0 || h == 0 {
        return Err(exception(ctx, Error::IndexSize));
    }
    let pixels = with_bitmap(this, |b| {
        b.clean.then(|| b.canvas.get_image_data(x, y, w, h))
    })?;
    match pixels {
        None => Err(security_error(ctx, "getImageData")),
        Some(Err(e)) => Err(exception(ctx, e)),
        Some(Ok(pixels)) => Ok(image_data(ctx, pixels)?.into()),
    }
}

fn put_image_data(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    need(args, 3, "putImageData")?;
    if (4..7).contains(&args.len()) {
        need(args, 7, "putImageData")?;
    }
    let mut at = [0; 6];
    for (to, v) in at.iter_mut().zip(&args[1..]) {
        *to = long(v, ctx)?;
    }
    let pixels = pixels_of(&args[0], ctx)?;
    let [x, y, dx, dy, dw, dh] = at;
    let r = with_bitmap(this, |b| {
        let r = if args.len() >= 7 {
            (b.canvas).put_image_data_dirty(&pixels, x, y, dx, dy, dw, dh)
        } else {
            b.canvas.put_image_data(&pixels, x, y)
        };
        b.touch();
        r
    })?;
    done(r, ctx)
}

// --- The rest -----------------------------------------------------------------------------------

fn context_attributes(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (alpha, frequently) = with_bitmap(this, |b| (!b.opaque, b.read_frequently))?;
    let o = JsObject::with_object_proto(ctx.intrinsics());
    define_value(ctx, &o, "alpha", alpha.into());
    define_value(ctx, &o, "colorSpace", js_str("srgb"));
    define_value(ctx, &o, "desynchronized", false.into());
    define_value(ctx, &o, "willReadFrequently", frequently.into());
    Ok(o.into())
}

const METHODS: &[(&str, usize, Method)] = &[
    ("save", 0, save),
    ("restore", 0, restore),
    ("reset", 0, |this, _, _| {
        with_bitmap(this, |b| {
            b.canvas.reset();
            b.start_over();
        })?;
        Ok(JsValue::undefined())
    }),
    ("isContextLost", 0, |this, _, _| {
        Ok(with_bitmap(this, |b| b.lost)?.into())
    }),
    ("getContextAttributes", 0, context_attributes),
    ("scale", 2, |this, args, ctx| {
        let [x, y] = nums(args, "scale", ctx)?;
        on_canvas(this, |c| c.scale(x, y))?;
        Ok(JsValue::undefined())
    }),
    ("rotate", 1, |this, args, ctx| {
        let [angle] = nums(args, "rotate", ctx)?;
        on_canvas(this, |c| c.rotate(angle))?;
        Ok(JsValue::undefined())
    }),
    ("translate", 2, |this, args, ctx| {
        let [x, y] = nums(args, "translate", ctx)?;
        on_canvas(this, |c| c.translate(x, y))?;
        Ok(JsValue::undefined())
    }),
    ("transform", 6, |this, args, ctx| {
        let [a, b, c, d, e, f] = nums(args, "transform", ctx)?;
        on_canvas(this, |canvas| {
            canvas.transform(Transform::new(a, b, c, d, e, f));
        })?;
        Ok(JsValue::undefined())
    }),
    ("setTransform", 0, set_transform),
    ("getTransform", 0, |this, _, ctx| {
        let m = state(this, |s| s.transform)?;
        Ok(matrix_object(ctx, m))
    }),
    ("resetTransform", 0, |this, _, _| {
        on_canvas(this, Canvas::reset_transform)?;
        Ok(JsValue::undefined())
    }),
    ("clearRect", 4, clear_rect),
    ("fillRect", 4, |this, args, ctx| {
        let [x, y, w, h] = nums(args, "fillRect", ctx)?;
        draw(this, |c| c.fill_rect(x, y, w, h))
    }),
    ("strokeRect", 4, |this, args, ctx| {
        let [x, y, w, h] = nums(args, "strokeRect", ctx)?;
        draw(this, |c| c.stroke_rect(x, y, w, h))
    }),
    ("beginPath", 0, |this, _, _| {
        on_canvas(this, Canvas::begin_path)?;
        Ok(JsValue::undefined())
    }),
    ("fill", 0, fill),
    ("stroke", 0, stroke),
    ("clip", 0, clip),
    ("isPointInPath", 2, is_point_in_path),
    ("isPointInStroke", 2, is_point_in_stroke),
    ("setLineDash", 1, set_line_dash),
    ("getLineDash", 0, get_line_dash),
    ("createLinearGradient", 4, linear_gradient),
    ("createRadialGradient", 6, radial_gradient),
    ("createConicGradient", 3, conic_gradient),
    ("createPattern", 2, create_pattern),
    ("drawImage", 3, draw_image),
    ("createImageData", 1, create_image_data),
    ("getImageData", 4, get_image_data),
    ("putImageData", 3, put_image_data),
];

fn attribute(
    ctx: &mut Context,
    proto: &JsObject,
    name: &'static str,
    get: fn(&JsValue) -> JsResult<JsValue>,
    set: fn(&JsValue, &JsValue, &mut Context) -> JsResult<JsValue>,
) {
    let get = NativeFunction::from_copy_closure(move |this, _, _| get(this));
    let set = NativeFunction::from_copy_closure(move |this, args, ctx| {
        set(this, args.get_or_undefined(0), ctx)
    });
    define_accessor(ctx, proto, name, get, Some(set));
}

fn install_attributes(ctx: &mut Context, proto: &JsObject) {
    let canvas = NativeFunction::from_fn_ptr(|this, _, _| {
        Ok(with_context(this, |c| c.canvas.clone())?.into())
    });
    define_accessor(ctx, proto, "canvas", canvas, None);
    attribute(
        ctx,
        proto,
        "fillStyle",
        |this| get_style(this, Use::Fill),
        |this, v, ctx| set_style(this, v, Use::Fill, ctx),
    );
    attribute(
        ctx,
        proto,
        "strokeStyle",
        |this| get_style(this, Use::Stroke),
        |this, v, ctx| set_style(this, v, Use::Stroke, ctx),
    );
    // Numbers; the core ignores the values the standard ignores.
    macro_rules! numbers {
        ($($name:literal, $field:ident, $set:ident;)*) => {$(
            attribute(
                ctx,
                proto,
                $name,
                |this| Ok(state(this, |s| s.$field)?.into()),
                |this, v, ctx| {
                    let n = v.to_number(ctx)?;
                    on_canvas(this, |c| c.$set(n))?;
                    Ok(JsValue::undefined())
                },
            );
        )*};
    }
    numbers! {
        "globalAlpha", global_alpha, set_global_alpha;
        "lineWidth", line_width, set_line_width;
        "miterLimit", miter_limit, set_miter_limit;
        "lineDashOffset", line_dash_offset, set_line_dash_offset;
        "shadowBlur", shadow_blur, set_shadow_blur;
        "shadowOffsetX", shadow_offset_x, set_shadow_offset_x;
        "shadowOffsetY", shadow_offset_y, set_shadow_offset_y;
    }
    // Keywords; others are ignored.
    macro_rules! keywords {
        ($($name:literal, $field:ident, $set:ident, $ty:ident;)*) => {$(
            attribute(
                ctx,
                proto,
                $name,
                |this| Ok(js_str(state(this, |s| s.$field.name())?)),
                |this, v, ctx| {
                    if let Some(k) = $ty::from_name(&to_string(v, ctx)?) {
                        on_canvas(this, |c| c.$set(k))?;
                    }
                    Ok(JsValue::undefined())
                },
            );
        )*};
    }
    keywords! {
        "globalCompositeOperation", composite, set_global_composite_operation, CompositeOp;
        "lineCap", line_cap, set_line_cap, LineCap;
        "lineJoin", line_join, set_line_join, LineJoin;
        "textAlign", text_align, set_text_align, TextAlign;
        "textBaseline", text_baseline, set_text_baseline, TextBaseline;
        "direction", direction, set_direction, TextDirection;
    }
    attribute(
        ctx,
        proto,
        "shadowColor",
        |this| Ok(js_str(&serialize_color(state(this, |s| s.shadow_color)?))),
        |this, v, ctx| {
            let text = to_string(v, ctx)?;
            let id = element(this, ctx)?;
            if let Some(color) = parse_color(ctx, &text, id) {
                on_canvas(this, |c| c.set_shadow_color(color))?;
            }
            Ok(JsValue::undefined())
        },
    );
    attribute(
        ctx,
        proto,
        "imageSmoothingEnabled",
        |this| Ok(state(this, |s| s.image_smoothing)?.into()),
        |this, v, _| {
            on_canvas(this, |c| c.set_image_smoothing_enabled(v.to_boolean()))?;
            Ok(JsValue::undefined())
        },
    );
    attribute(
        ctx,
        proto,
        "font",
        |this| Ok(js_str(&state(this, |s| s.font.clone())?)),
        |this, v, ctx| {
            let font = to_string(v, ctx)?;
            let font = font.split_whitespace().collect::<Vec<_>>().join(" ");
            let one = !font.contains([';', '{', '}', '!']);
            if one && sinter_style::supports::declaration("font", &font) {
                on_canvas(this, |c| c.set_font(&font))?;
            }
            Ok(JsValue::undefined())
        },
    );
}

pub(crate) fn install(ctx: &mut Context) -> JsResult<()> {
    let name = "CanvasRenderingContext2D";
    let proto = class(ctx, name, 0, None, METHODS)?;
    for (name, len, f) in path_methods!(on_canvas) {
        crate::host::define_fn(ctx, &proto, name, len, native(name, f));
    }
    install_attributes(ctx, &proto);
    Ok(())
}
