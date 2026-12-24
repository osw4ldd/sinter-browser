//! The objects a canvas context works with: `Path2D`, `ImageData`, `CanvasGradient`,
//! `CanvasPattern` and the matrix of `getTransform()`, and the conversion of arguments
//! (Web IDL) they share with the context.

use boa_engine::object::builtins::{JsArrayBuffer, JsUint8ClampedArray};
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsString, JsSymbol,
    JsValue, NativeFunction, Trace, js_string,
};
use sinter_canvas::{Error, FillRule, Gradient, Path, Pattern, Radius, Transform};

use crate::canvas::{Memory, exception};
use crate::canvas2d::parse_color;
use crate::host::{
    arg_string, define_accessor, define_fn, define_hidden, host, js_str, to_string,
    type_error,
};
use crate::platform::{define_class, items, new_target_proto};
use crate::profile;
use crate::webapi::dom_exception;

pub(crate) type Method = fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>;

// --- Arguments ----------------------------------------------------------------------------------

pub(crate) fn need(args: &[JsValue], n: usize, what: &str) -> JsResult<()> {
    if args.len() < n {
        let given = args.len();
        return Err(type_error(&format!(
            "{what}: {n} arguments required, but only {given} present"
        )));
    }
    Ok(())
}

/// The first `N` arguments as `unrestricted double`s.
pub(crate) fn nums<const N: usize>(
    args: &[JsValue],
    what: &str,
    ctx: &mut Context,
) -> JsResult<[f64; N]> {
    need(args, N, what)?;
    let mut out = [0.0; N];
    for (to, v) in out.iter_mut().zip(args) {
        *to = v.to_number(ctx)?;
    }
    Ok(out)
}

/// The first `N` arguments as `double`s, which must be finite.
pub(crate) fn finite<const N: usize>(
    args: &[JsValue],
    what: &str,
    ctx: &mut Context,
) -> JsResult<[f64; N]> {
    let out = nums(args, what, ctx)?;
    if out.iter().all(|v| v.is_finite()) {
        Ok(out)
    } else {
        Err(type_error(&format!("{what}: a value is not finite")))
    }
}

/// `[EnforceRange] long`.
pub(crate) fn long(v: &JsValue, ctx: &mut Context) -> JsResult<i32> {
    let n = v.to_number(ctx)?.trunc();
    if n >= f64::from(i32::MIN) && n <= f64::from(i32::MAX) {
        Ok(n as i32)
    } else {
        Err(type_error("the value is outside the range of a 'long'"))
    }
}

/// `[EnforceRange] unsigned long`.
fn unsigned_long(v: &JsValue, ctx: &mut Context) -> JsResult<u32> {
    let n = v.to_number(ctx)?.trunc();
    if n >= 0.0 && n <= f64::from(u32::MAX) {
        Ok(n as u32)
    } else {
        Err(type_error(
            "the value is outside the range of an 'unsigned long'",
        ))
    }
}

pub(crate) fn fill_rule(v: &JsValue, ctx: &mut Context) -> JsResult<FillRule> {
    if v.is_undefined() {
        return Ok(FillRule::NonZero);
    }
    match to_string(v, ctx)?.as_str() {
        "nonzero" => Ok(FillRule::NonZero),
        "evenodd" => Ok(FillRule::EvenOdd),
        s => Err(type_error(&format!("'{s}' is not a CanvasFillRule"))),
    }
}

/// The result of a method that returns nothing. Running out of memory is not an error of
/// the page.
pub(crate) fn done(r: Result<(), Error>, ctx: &mut Context) -> JsResult<JsValue> {
    match r {
        Err(e @ (Error::IndexSize | Error::Range | Error::InvalidData)) => Err(exception(ctx, e)),
        _ => Ok(JsValue::undefined()),
    }
}

/// The corner radii of `roundRect`.
pub(crate) fn radii(v: &JsValue, ctx: &mut Context) -> JsResult<Vec<Radius>> {
    fn one(v: &JsValue, ctx: &mut Context) -> JsResult<Radius> {
        let Some(o) = v.as_object() else {
            return Ok(Radius::circle(v.to_number(ctx)?));
        };
        let mut side = |name| match o.get(name, ctx)? {
            v if v.is_undefined() => Ok(0.0),
            v => v.to_number(ctx),
        };
        Ok(Radius {
            x: side(js_string!("x"))?,
            y: side(js_string!("y"))?,
        })
    }
    if v.is_undefined() {
        return Ok(vec![Radius::circle(0.0)]);
    }
    let list = match v.as_object() {
        Some(o) if !o.get(JsSymbol::iterator(), ctx)?.is_null_or_undefined() => items(v, ctx)?,
        _ => vec![v.clone()],
    };
    if !(1..=4).contains(&list.len()) {
        return Err(JsNativeError::range()
            .with_message("roundRect: one to four radii are required")
            .into());
    }
    list.iter().map(|r| one(r, ctx)).collect()
}

/// The methods of `CanvasPath`, for the context's current path and for `Path2D`.
/// `$on(this, f)` runs `f` on the path of `this`.
macro_rules! path_methods {
    ($on:path) => {{
        use boa_engine::{JsArgs, JsValue};
        use $crate::canvas_objects::{Method, done, nums, radii};
        let methods: [(&'static str, usize, Method); 10] = [
            ("closePath", 0, |this, _, _| {
                $on(this, |p| p.close_path())?;
                Ok(JsValue::undefined())
            }),
            ("moveTo", 2, |this, args, ctx| {
                let [x, y] = nums(args, "moveTo", ctx)?;
                $on(this, |p| p.move_to(x, y))?;
                Ok(JsValue::undefined())
            }),
            ("lineTo", 2, |this, args, ctx| {
                let [x, y] = nums(args, "lineTo", ctx)?;
                $on(this, |p| p.line_to(x, y))?;
                Ok(JsValue::undefined())
            }),
            ("quadraticCurveTo", 4, |this, args, ctx| {
                let [cx, cy, x, y] = nums(args, "quadraticCurveTo", ctx)?;
                $on(this, |p| p.quadratic_curve_to(cx, cy, x, y))?;
                Ok(JsValue::undefined())
            }),
            ("bezierCurveTo", 6, |this, args, ctx| {
                let [ax, ay, bx, by, x, y] = nums(args, "bezierCurveTo", ctx)?;
                $on(this, |p| p.bezier_curve_to(ax, ay, bx, by, x, y))?;
                Ok(JsValue::undefined())
            }),
            ("arc", 5, |this, args, ctx| {
                let [x, y, r, start, end] = nums(args, "arc", ctx)?;
                let ccw = args.get_or_undefined(5).to_boolean();
                let r = $on(this, |p| p.arc(x, y, r, start, end, ccw))?;
                done(r, ctx)
            }),
            ("arcTo", 5, |this, args, ctx| {
                let [x1, y1, x2, y2, r] = nums(args, "arcTo", ctx)?;
                let r = $on(this, |p| p.arc_to(x1, y1, x2, y2, r))?;
                done(r, ctx)
            }),
            ("ellipse", 7, |this, args, ctx| {
                let [x, y, rx, ry, turn, start, end] = nums(args, "ellipse", ctx)?;
                let ccw = args.get_or_undefined(7).to_boolean();
                let r = $on(this, |p| p.ellipse(x, y, rx, ry, turn, start, end, ccw))?;
                done(r, ctx)
            }),
            ("rect", 4, |this, args, ctx| {
                let [x, y, w, h] = nums(args, "rect", ctx)?;
                $on(this, |p| p.rect(x, y, w, h))?;
                Ok(JsValue::undefined())
            }),
            ("roundRect", 4, |this, args, ctx| {
                let [x, y, w, h] = nums(args, "roundRect", ctx)?;
                let radii = radii(args.get_or_undefined(4), ctx)?;
                let r = $on(this, |p| p.round_rect(x, y, w, h, &radii))?;
                done(r, ctx)
            }),
        ];
        methods
    }};
}
pub(crate) use path_methods;

// --- Classes ------------------------------------------------------------------------------------

/// A native method that shows up in profiles.
pub(crate) fn native(name: &'static str, f: Method) -> NativeFunction {
    NativeFunction::from_copy_closure(move |this, args, ctx| {
        profile::native(ctx, name, "", |ctx| f(this, args, ctx))
    })
}

/// Defines the global class `name` and returns its prototype, which [`object`] finds again.
pub(crate) fn class(
    ctx: &mut Context,
    name: &'static str,
    length: usize,
    constructor: Option<Method>,
    methods: &[(&'static str, usize, Method)],
) -> JsResult<JsObject> {
    let constructor = NativeFunction::from_fn_ptr(
        constructor.unwrap_or(|_, _, _| Err(type_error("Illegal constructor"))),
    );
    let methods = (methods.iter())
        .map(|&(name, len, f)| (name, len, native(name, f)))
        .collect();
    define_class(ctx, name, length, constructor, methods)?;
    let proto = ctx
        .global_object()
        .get(JsString::from(name), ctx)?
        .as_object()
        .ok_or_else(|| type_error(name))?
        .get(js_string!("prototype"), ctx)?
        .as_object()
        .ok_or_else(|| type_error(name))?;
    register(ctx, name, &proto);
    Ok(proto)
}

fn register(ctx: &mut Context, name: &'static str, proto: &JsObject) {
    define_hidden(ctx, proto, JsSymbol::to_string_tag(), js_str(name));
    let h = host(ctx);
    h.borrow_mut().canvas.protos.insert(name, proto.clone());
}

/// A new object of a class made by [`class`].
pub(crate) fn object<T: boa_engine::object::NativeObject>(
    ctx: &Context,
    name: &str,
    data: T,
) -> JsObject {
    let proto = host(ctx).borrow().canvas.protos.get(name).cloned();
    JsObject::from_proto_and_data(proto, data)
}

fn getter(ctx: &mut Context, proto: &JsObject, name: &'static str, f: Method) {
    define_accessor(ctx, proto, name, NativeFunction::from_fn_ptr(f), None);
}

// --- Path2D -------------------------------------------------------------------------------------

#[derive(Debug, Trace, Finalize, JsData)]
struct Path2D(#[unsafe_ignore_trace] Path);

/// The path of a `Path2D` object.
pub(crate) fn path_of(v: &JsValue) -> Option<Path> {
    let o = v.as_object()?;
    o.downcast_ref::<Path2D>().map(|p| p.0.clone())
}

fn on_path<R>(this: &JsValue, f: impl FnOnce(&mut Path) -> R) -> JsResult<R> {
    let o = this.as_object();
    let mut p = (o.as_ref())
        .and_then(|o| o.downcast_mut::<Path2D>())
        .ok_or_else(|| type_error("Illegal invocation"))?;
    Ok(f(&mut p.0))
}

fn new_path(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let proto = new_target_proto(this, "Path2D", ctx)?;
    let v = args.get_or_undefined(0);
    let path = match path_of(v) {
        Some(p) => p,
        None if v.is_undefined() => Path::new(),
        None => Path::from_svg(&to_string(v, ctx)?),
    };
    Ok(JsObject::from_proto_and_data(proto, Path2D(path)).into())
}

fn add_path(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let other = path_of(args.get_or_undefined(0))
        .ok_or_else(|| type_error("addPath: parameter 1 is not of type 'Path2D'"))?;
    let m = matrix_arg(args.get_or_undefined(1), ctx)?;
    if m.is_finite() {
        on_path(this, |p| p.add_path(&other, m))?;
    }
    Ok(JsValue::undefined())
}

// --- ImageData ----------------------------------------------------------------------------------

/// `ImageData`: `data` is the array the page sees and writes to.
#[derive(Debug, Trace, Finalize, JsData)]
pub(crate) struct ImageDataObject {
    #[unsafe_ignore_trace]
    pub size: (u32, u32),
    data: JsObject,
}

/// An `ImageData` object with these pixels.
pub(crate) fn image_data(
    ctx: &mut Context,
    pixels: sinter_canvas::ImageData,
) -> JsResult<JsObject> {
    let data = clamped_array(&pixels.data, ctx)?;
    let size = (pixels.width, pixels.height);
    Ok(object(ctx, "ImageData", ImageDataObject { size, data }))
}

fn clamped_array(bytes: &[u8], ctx: &mut Context) -> JsResult<JsObject> {
    let buffer = JsArrayBuffer::new(bytes.len(), ctx)?;
    if let Some(mut d) = buffer.data_mut() {
        d.copy_from_slice(bytes);
    }
    Ok(JsUint8ClampedArray::from_array_buffer(buffer, ctx)?.into())
}

/// The pixels of an `ImageData` as they are now.
pub(crate) fn pixels_of(v: &JsValue, ctx: &mut Context) -> JsResult<sinter_canvas::ImageData> {
    let (size, data) = v
        .as_object()
        .and_then(|o| {
            let d = o.downcast_ref::<ImageDataObject>()?;
            Some((d.size, d.data.clone()))
        })
        .ok_or_else(|| type_error("parameter 1 is not of type 'ImageData'"))?;
    let array = JsUint8ClampedArray::from_object(data)?;
    let (offset, len) = (array.byte_offset(ctx)?, array.byte_length(ctx)?);
    let buffer = array.buffer(ctx)?.as_object();
    let bytes = buffer
        .and_then(|b| JsArrayBuffer::from_object(b).ok())
        .and_then(|b| Some(b.data()?.get(offset..offset.checked_add(len)?)?.to_vec()))
        .filter(|b| !b.is_empty());
    let Some(data) = bytes else {
        let message = "the image data has been detached";
        return Err(dom_exception(ctx, message, "InvalidStateError"));
    };
    Ok(sinter_canvas::ImageData {
        width: size.0,
        height: size.1,
        data,
    })
}

/// `new ImageData(width, height)` and `new ImageData(array, width[, height])`.
fn new_image_data(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let proto = new_target_proto(this, "ImageData", ctx)?;
    need(args, 2, "ImageData")?;
    let make = |size, data| {
        JsValue::from(JsObject::from_proto_and_data(
            proto,
            ImageDataObject { size, data },
        ))
    };
    let Some(array) = args[0].as_object() else {
        let (w, h) = (
            unsigned_long(&args[0], ctx)?,
            unsigned_long(&args[1], ctx)?,
        );
        let sides = (i32::try_from(w), i32::try_from(h));
        let blank = match sides {
            (Ok(w), Ok(h)) => sinter_canvas::ImageData::new(w, h),
            _ => Err(Error::TooLarge),
        };
        let blank = blank.map_err(|e| exception(ctx, e))?;
        return Ok(make((w, h), clamped_array(&blank.data, ctx)?));
    };
    let array = JsUint8ClampedArray::from_object(array)
        .map_err(|_| type_error("ImageData: parameter 1 is not of type 'Uint8ClampedArray'"))?;
    let width = unsigned_long(&args[1], ctx)?;
    let height = match args.get_or_undefined(2) {
        v if v.is_undefined() => None,
        v => Some(unsigned_long(v, ctx)?),
    };
    let len = array.byte_length(ctx)?;
    if len == 0 || len % 4 != 0 {
        let message = "the input data length is not a multiple of 4";
        return Err(dom_exception(ctx, message, "InvalidStateError"));
    }
    let pixels = len / 4;
    let rows = pixels.checked_div(width as usize).unwrap_or(0);
    let fits = width != 0
        && pixels % width as usize == 0
        && height.is_none_or(|h| h as usize == rows);
    match u32::try_from(rows) {
        Ok(rows) if fits => Ok(make((width, rows), array.into())),
        _ => {
            let message = "the input data does not fit the size";
            Err(dom_exception(ctx, message, "IndexSizeError"))
        }
    }
}

fn install_image_data(ctx: &mut Context) -> JsResult<()> {
    fn get(this: &JsValue, f: fn(&ImageDataObject) -> JsValue) -> JsResult<JsValue> {
        this.as_object()
            .and_then(|o| o.downcast_ref::<ImageDataObject>().map(|d| f(&d)))
            .ok_or_else(|| type_error("Illegal invocation"))
    }
    let proto = class(ctx, "ImageData", 2, Some(new_image_data), &[])?;
    getter(ctx, &proto, "width", |this, _, _| {
        get(this, |d| d.size.0.into())
    });
    getter(ctx, &proto, "height", |this, _, _| {
        get(this, |d| d.size.1.into())
    });
    getter(ctx, &proto, "data", |this, _, _| {
        get(this, |d| d.data.clone().into())
    });
    getter(ctx, &proto, "colorSpace", |this, _, _| {
        get(this, |_| js_str("srgb"))
    });
    Ok(())
}

// --- CanvasGradient and CanvasPattern -----------------------------------------------------------

#[derive(Debug, Trace, Finalize, JsData)]
pub(crate) struct GradientObject(#[unsafe_ignore_trace] pub Gradient);

#[derive(Debug, Trace, Finalize, JsData)]
pub(crate) struct PatternObject {
    #[unsafe_ignore_trace]
    pub pattern: Pattern,
    /// Canvases painted with it stay readable.
    #[unsafe_ignore_trace]
    pub clean: bool,
    /// CSS pixels per image pixel.
    #[unsafe_ignore_trace]
    pub scale: (f64, f64),
    /// Counts the image against the page's limit.
    #[unsafe_ignore_trace]
    pub _memory: Memory,
}

impl PatternObject {
    pub fn set_transform(&self, m: Transform) {
        let (sx, sy) = self.scale;
        let own = Transform::new(sx, 0.0, 0.0, sy, 0.0, 0.0);
        self.pattern.set_transform(m.multiply(&own));
    }
}

fn add_color_stop(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let gradient = this
        .as_object()
        .and_then(|o| o.downcast_ref::<GradientObject>().map(|g| g.0.clone()))
        .ok_or_else(|| type_error("Illegal invocation"))?;
    need(args, 2, "addColorStop")?;
    let [offset] = finite(args, "addColorStop", ctx)?;
    let text = arg_string(args, 1, ctx)?;
    if !(0.0..=1.0).contains(&offset) {
        return Err(exception(ctx, Error::IndexSize));
    }
    let Some(color) = parse_color(ctx, &text, None) else {
        let message = format!("addColorStop: '{text}' is not a color");
        return Err(dom_exception(ctx, &message, "SyntaxError"));
    };
    done(gradient.add_color_stop(offset, color), ctx)
}

fn set_pattern_transform(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let m = matrix_arg(args.get_or_undefined(0), ctx)?;
    let o = this.as_object();
    let p = (o.as_ref())
        .and_then(|o| o.downcast_ref::<PatternObject>())
        .ok_or_else(|| type_error("Illegal invocation"))?;
    if m.is_finite() {
        p.set_transform(m);
    }
    Ok(JsValue::undefined())
}

// --- The matrix ---------------------------------------------------------------------------------

/// What `getTransform()` returns: the two-dimensional part of `DOMMatrix`. It is no
/// global class, so that scripts do not take it for the whole one.
#[derive(Debug, Trace, Finalize, JsData)]
struct Matrix(#[unsafe_ignore_trace] Transform);

/// Component `i` of `[a, b, c, d, e, f]`.
fn component(m: &mut Transform, i: usize) -> &mut f64 {
    match i {
        0 => &mut m.a,
        1 => &mut m.b,
        2 => &mut m.c,
        3 => &mut m.d,
        4 => &mut m.e,
        _ => &mut m.f,
    }
}

const COMPONENTS: [(&str, &str); 6] = [
    ("a", "m11"),
    ("b", "m12"),
    ("c", "m21"),
    ("d", "m22"),
    ("e", "m41"),
    ("f", "m42"),
];

/// A `DOMMatrix2DInit` argument; missing members are those of the identity.
pub(crate) fn matrix_arg(v: &JsValue, ctx: &mut Context) -> JsResult<Transform> {
    let mut m = Transform::IDENTITY;
    if v.is_null_or_undefined() {
        return Ok(m);
    }
    let o = v
        .as_object()
        .ok_or_else(|| type_error("the value is not of type 'DOMMatrix2DInit'"))?;
    if let Some(m) = o.downcast_ref::<Matrix>() {
        return Ok(m.0);
    }
    for (i, (short, long)) in COMPONENTS.into_iter().enumerate() {
        let mut given = None;
        for name in [short, long] {
            let v = o.get(JsString::from(name), ctx)?;
            if v.is_undefined() {
                continue;
            }
            let n = v.to_number(ctx)?;
            // Zero equals negative zero, and NaN itself (SameValueZero).
            if given.is_some_and(|g: f64| g != n && !(g.is_nan() && n.is_nan())) {
                return Err(type_error(&format!("'{short}' and '{long}' differ")));
            }
            given = Some(n);
        }
        if let Some(n) = given {
            *component(&mut m, i) = n;
        }
    }
    Ok(m)
}

pub(crate) fn matrix_object(ctx: &Context, m: Transform) -> JsValue {
    object(ctx, "DOMMatrix", Matrix(m)).into()
}

fn on_matrix<R>(this: &JsValue, f: impl FnOnce(&mut Transform) -> R) -> JsResult<R> {
    let o = this.as_object();
    let mut m = (o.as_ref())
        .and_then(|o| o.downcast_mut::<Matrix>())
        .ok_or_else(|| type_error("Illegal invocation"))?;
    Ok(f(&mut m.0))
}

/// Number argument `i`, or `default` if it is missing.
fn number_or(args: &[JsValue], i: usize, default: f64, ctx: &mut Context) -> JsResult<f64> {
    match args.get_or_undefined(i) {
        v if v.is_undefined() => Ok(default),
        v => v.to_number(ctx),
    }
}

/// What a method of the matrix multiplies it with.
type Factor = fn(&[JsValue], &mut Context) -> JsResult<Transform>;

fn install_matrix(ctx: &mut Context) -> JsResult<()> {
    let proto = JsObject::with_object_proto(ctx.intrinsics());
    for (i, (short, long)) in COMPONENTS.into_iter().enumerate() {
        for name in [short, long] {
            let get = NativeFunction::from_copy_closure(move |this, _, _| {
                Ok(on_matrix(this, |m| *component(m, i))?.into())
            });
            let set = NativeFunction::from_copy_closure(move |this, args, ctx| {
                let n = args.get_or_undefined(0).to_number(ctx)?;
                on_matrix(this, |m| *component(m, i) = n)?;
                Ok(JsValue::undefined())
            });
            define_accessor(ctx, &proto, name, get, Some(set));
        }
    }
    getter(ctx, &proto, "is2D", |this, _, _| {
        on_matrix(this, |_| true.into())
    });
    getter(ctx, &proto, "isIdentity", |this, _, _| {
        on_matrix(this, |m| (*m == Transform::IDENTITY).into())
    });

    let factors: [(&'static str, &'static str, Factor); 4] = [
        ("multiply", "multiplySelf", |args, ctx| {
            matrix_arg(args.get_or_undefined(0), ctx)
        }),
        ("translate", "translateSelf", |args, ctx| {
            let (x, y) = (number_or(args, 0, 0.0, ctx)?, number_or(args, 1, 0.0, ctx)?);
            Ok(Transform::new(1.0, 0.0, 0.0, 1.0, x, y))
        }),
        ("scale", "scaleSelf", |args, ctx| {
            let x = number_or(args, 0, 1.0, ctx)?;
            let y = number_or(args, 1, x, ctx)?;
            // The third argument is a depth; the origin follows it.
            let (ox, oy) = (number_or(args, 3, 0.0, ctx)?, number_or(args, 4, 0.0, ctx)?);
            Ok(Transform::new(x, 0.0, 0.0, y, ox - ox * x, oy - oy * y))
        }),
        ("rotate", "rotateSelf", |args, ctx| {
            // One angle turns in the plane; of three it is the last. In degrees.
            let last = if args.len() >= 3 { 2 } else { 0 };
            let (s, c) = number_or(args, last, 0.0, ctx)?.to_radians().sin_cos();
            Ok(Transform::new(c, s, -s, c, 0.0, 0.0))
        }),
    ];
    for (name, name_self, factor) in factors {
        let copy = NativeFunction::from_copy_closure(move |this, args, ctx| {
            let by = factor(args, ctx)?;
            let m = on_matrix(this, |m| m.multiply(&by))?;
            Ok(matrix_object(ctx, m))
        });
        define_fn(ctx, &proto, name, 1, copy);
        let in_place = NativeFunction::from_copy_closure(move |this, args, ctx| {
            let by = factor(args, ctx)?;
            on_matrix(this, |m| *m = m.multiply(&by))?;
            Ok(this.clone())
        });
        define_fn(ctx, &proto, name_self, 1, in_place);
    }
    fn inverse(m: &Transform) -> Transform {
        let none = f64::NAN;
        m.inverse()
            .unwrap_or(Transform::new(none, none, none, none, none, none))
    }
    let others: [(&'static str, usize, Method); 4] = [
        ("inverse", 0, |this, _, ctx| {
            let m = on_matrix(this, |m| inverse(m))?;
            Ok(matrix_object(ctx, m))
        }),
        ("invertSelf", 0, |this, _, _| {
            on_matrix(this, |m| *m = inverse(m))?;
            Ok(this.clone())
        }),
        ("transformPoint", 0, |this, args, ctx| {
            let point = args.get_or_undefined(0).as_object();
            let mut at = [0.0; 2];
            for (to, name) in at.iter_mut().zip([js_string!("x"), js_string!("y")]) {
                if let Some(o) = &point {
                    let v = o.get(name, ctx)?;
                    *to = number_or(&[v], 0, 0.0, ctx)?;
                }
            }
            let [x, y] = at;
            let (x, y) = on_matrix(this, |m| {
                (m.a * x + m.c * y + m.e, m.b * x + m.d * y + m.f)
            })?;
            let out = JsObject::with_object_proto(ctx.intrinsics());
            for (name, v) in [("x", x), ("y", y), ("z", 0.0), ("w", 1.0)] {
                crate::host::define_value(ctx, &out, name, v.into());
            }
            Ok(out.into())
        }),
        ("toString", 0, |this, _, _| {
            let m = on_matrix(this, |m| *m)?;
            let v = [m.a, m.b, m.c, m.d, m.e, m.f].map(|v| JsValue::from(v).display().to_string());
            Ok(js_str(&format!("matrix({})", v.join(", "))))
        }),
    ];
    for (name, len, f) in others {
        define_fn(ctx, &proto, name, len, NativeFunction::from_fn_ptr(f));
    }
    register(ctx, "DOMMatrix", &proto);
    Ok(())
}

pub(crate) fn install(ctx: &mut Context) -> JsResult<()> {
    let mut path = path_methods!(on_path).to_vec();
    path.push(("addPath", 1, add_path));
    class(ctx, "Path2D", 0, Some(new_path), &path)?;
    install_image_data(ctx)?;
    let stop: [(&'static str, usize, Method); 1] = [("addColorStop", 2, add_color_stop)];
    class(ctx, "CanvasGradient", 0, None, &stop)?;
    let turn: [(&'static str, usize, Method); 1] = [("setTransform", 0, set_pattern_transform)];
    class(ctx, "CanvasPattern", 0, None, &turn)?;
    install_matrix(ctx)
}
