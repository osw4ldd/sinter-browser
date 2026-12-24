//! Web platform APIs implemented natively: base64 (`atob`/`btoa`),
//! `TextEncoder`/`TextDecoder`, `crypto`, `screen` and `Image`.

use boa_engine::class::{Class, ClassBuilder};
use boa_engine::object::builtins::{JsArrayBuffer, JsDataView, JsTypedArray, JsUint8Array};
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsData, JsError, JsNativeError, JsObject, JsResult, JsString, JsValue,
    NativeFunction, Trace, js_string,
};

use crate::host::{arg_string, define_accessor, define_fn, host, js_str, to_string, type_error};

/// Largest `crypto.getRandomValues` request (the Web Crypto quota).
const MAX_RANDOM: usize = 65_536;

/// A `DOMException` with `name` (falls back to an `Error` carrying the name).
pub(crate) fn dom_exception(ctx: &mut Context, message: &str, name: &str) -> JsError {
    let ctor = ctx
        .global_object()
        .get(js_string!("DOMException"), ctx)
        .ok()
        .and_then(|c| c.as_object());
    if let Some(ctor) = ctor
        && let Ok(e) = ctor.construct(&[js_str(message), js_str(name)], None, ctx)
    {
        return JsError::from_opaque(e.into());
    }
    JsNativeError::error()
        .with_message(format!("{name}: {message}"))
        .into()
}

/// JavaScript string to Rust, lone surrogates replaced by U+FFFD (USVString).
fn usv(v: &JsValue, ctx: &mut Context) -> JsResult<String> {
    Ok(v.to_string(ctx)?.to_std_string_lossy())
}

/// The bytes viewed by an `ArrayBuffer`, typed array or `DataView` (copied).
fn bytes_of(v: &JsValue, ctx: &mut Context) -> JsResult<Vec<u8>> {
    let Some(obj) = v.as_object() else {
        return if v.is_undefined() {
            Ok(Vec::new())
        } else {
            Err(type_error(
                "The provided value is not an ArrayBuffer or ArrayBufferView",
            ))
        };
    };
    let view = |buffer: JsValue, offset: usize, len: usize| -> JsResult<Vec<u8>> {
        let buf = buffer
            .as_object()
            .and_then(|b| JsArrayBuffer::from_object(b).ok())
            .ok_or_else(|| type_error("detached buffer"))?;
        let data = buf.data().ok_or_else(|| type_error("detached buffer"))?;
        Ok(data.get(offset..offset + len).unwrap_or_default().to_vec())
    };
    if let Ok(buf) = JsArrayBuffer::from_object(obj.clone()) {
        return Ok(buf.to_vec().unwrap_or_default());
    }
    if let Ok(ta) = JsTypedArray::from_object(obj.clone()) {
        let (b, o, l) = (ta.buffer(ctx)?, ta.byte_offset(ctx)?, ta.byte_length(ctx)?);
        return view(b, o, l);
    }
    if let Ok(dv) = JsDataView::from_object(obj) {
        let (b, o, l) = (dv.buffer(ctx)?, dv.byte_offset(ctx)?, dv.byte_length(ctx)?);
        return view(b, o as usize, l as usize);
    }
    Err(type_error(
        "The provided value is not an ArrayBuffer or ArrayBufferView",
    ))
}

// --- base64 -------------------------------------------------------------------

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn btoa(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let s = args.first().cloned().unwrap_or_default().to_string(ctx)?;
    let mut bytes = Vec::with_capacity(s.len());
    for unit in s.iter() {
        let Ok(b) = u8::try_from(unit) else {
            return Err(dom_exception(
                ctx,
                "The string to be encoded contains characters outside of the Latin1 range.",
                "InvalidCharacterError",
            ));
        };
        bytes.push(b);
    }
    Ok(js_str(&base64_encode(&bytes)))
}

pub(crate) fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            B64[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// Forgiving base64 decode (HTML §8.3); `None` when the input is invalid.
fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut s: Vec<u8> = s
        .bytes()
        .filter(|b| !matches!(b, b'\t' | b'\n' | b'\x0c' | b'\r' | b' '))
        .collect();
    if s.len().is_multiple_of(4) {
        for _ in 0..2 {
            if s.last() == Some(&b'=') {
                s.pop();
            }
        }
    }
    if s.len() % 4 == 1 {
        return None;
    }
    let (mut out, mut acc, mut bits) = (Vec::with_capacity(s.len() * 3 / 4), 0u32, 0u32);
    for c in s {
        let v = B64.iter().position(|&x| x == c)? as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

fn atob(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let s = arg_string(args, 0, ctx)?;
    match base64_decode(&s) {
        // Each byte becomes one UTF-16 unit (a "binary string").
        Some(bytes) => {
            Ok(JsString::from(&bytes.iter().map(|&b| u16::from(b)).collect::<Vec<_>>()[..]).into())
        }
        None => Err(dom_exception(
            ctx,
            "The string to be decoded is not correctly encoded.",
            "InvalidCharacterError",
        )),
    }
}

// --- TextEncoder / TextDecoder ------------------------------------------------------

#[derive(Debug, Trace, Finalize, JsData)]
struct TextEncoder;

impl Class for TextEncoder {
    const NAME: &'static str = "TextEncoder";

    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Ok(TextEncoder)
    }

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        let realm = class.context().realm().clone();
        let encoding =
            NativeFunction::from_fn_ptr(|_, _, _| Ok(js_str("utf-8"))).to_js_function(&realm);
        class.accessor(
            js_string!("encoding"),
            Some(encoding),
            None,
            Attribute::CONFIGURABLE,
        );
        class.method(
            js_string!("encode"),
            0,
            NativeFunction::from_fn_ptr(|_, args, ctx| {
                let s = match args.first() {
                    Some(v) if !v.is_undefined() => usv(v, ctx)?,
                    _ => String::new(),
                };
                Ok(JsUint8Array::from_iter(s.into_bytes(), ctx)?.into())
            }),
        );
        class.method(
            js_string!("encodeInto"),
            2,
            NativeFunction::from_fn_ptr(|_, args, ctx| {
                let s = usv(&args.first().cloned().unwrap_or_default(), ctx)?;
                let dest = args
                    .get(1)
                    .and_then(JsValue::as_object)
                    .and_then(|o| JsUint8Array::from_object(o).ok())
                    .ok_or_else(|| type_error("encodeInto: destination must be a Uint8Array"))?;
                let room = dest.length(ctx)?;
                // Whole characters only, as the standard requires.
                let (mut read, mut written) = (0usize, 0usize);
                for ch in s.chars() {
                    let len = ch.len_utf8();
                    if written + len > room {
                        break;
                    }
                    let mut buf = [0u8; 4];
                    for (i, b) in ch.encode_utf8(&mut buf).bytes().enumerate() {
                        dest.set(written + i, b, true, ctx)?;
                    }
                    written += len;
                    read += ch.len_utf16();
                }
                let o = JsObject::with_object_proto(ctx.intrinsics());
                o.set(js_string!("read"), read, false, ctx)?;
                o.set(js_string!("written"), written, false, ctx)?;
                Ok(o.into())
            }),
        );
        Ok(())
    }
}

#[derive(Debug, Trace, Finalize, JsData)]
struct TextDecoder {
    fatal: bool,
    ignore_bom: bool,
}

impl Class for TextDecoder {
    const NAME: &'static str = "TextDecoder";

    fn data_constructor(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<Self> {
        let label = match args.first() {
            Some(v) if !v.is_undefined() => to_string(v, ctx)?,
            _ => "utf-8".to_owned(),
        };
        if !matches!(
            label.trim().to_ascii_lowercase().as_str(),
            "utf-8" | "utf8" | "unicode-1-1-utf-8"
        ) {
            return Err(JsNativeError::range()
                .with_message(format!(
                    "The encoding label provided ('{label}') is not supported."
                ))
                .into());
        }
        let flag = |name: &str, ctx: &mut Context| -> JsResult<bool> {
            Ok(match args.get(1).and_then(JsValue::as_object) {
                Some(o) => o.get(JsString::from(name), ctx)?.to_boolean(),
                None => false,
            })
        };
        Ok(TextDecoder {
            fatal: flag("fatal", ctx)?,
            ignore_bom: flag("ignoreBOM", ctx)?,
        })
    }

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        let realm = class.context().realm().clone();
        let getter = |f: fn(&TextDecoder) -> JsValue| {
            NativeFunction::from_copy_closure(move |this, _, _| {
                let o = this
                    .as_object()
                    .ok_or_else(|| type_error("Illegal invocation"))?;
                let d = o
                    .downcast_ref::<TextDecoder>()
                    .ok_or_else(|| type_error("Illegal invocation"))?;
                Ok(f(&d))
            })
            .to_js_function(&realm)
        };
        let encoding = getter(|_| js_str("utf-8"));
        let fatal = getter(|d| d.fatal.into());
        let bom = getter(|d| d.ignore_bom.into());
        class.accessor(
            js_string!("encoding"),
            Some(encoding),
            None,
            Attribute::CONFIGURABLE,
        );
        class.accessor(
            js_string!("fatal"),
            Some(fatal),
            None,
            Attribute::CONFIGURABLE,
        );
        class.accessor(
            js_string!("ignoreBOM"),
            Some(bom),
            None,
            Attribute::CONFIGURABLE,
        );
        class.method(
            js_string!("decode"),
            0,
            NativeFunction::from_fn_ptr(|this, args, ctx| {
                let (fatal, ignore_bom) = {
                    let o = this
                        .as_object()
                        .ok_or_else(|| type_error("Illegal invocation"))?;
                    let d = o
                        .downcast_ref::<TextDecoder>()
                        .ok_or_else(|| type_error("Illegal invocation"))?;
                    (d.fatal, d.ignore_bom)
                };
                let bytes = bytes_of(&args.first().cloned().unwrap_or_default(), ctx)?;
                let bytes = match bytes.strip_prefix(b"\xef\xbb\xbf") {
                    Some(rest) if !ignore_bom => rest,
                    _ => &bytes[..],
                };
                // Rust's lossy decoding replaces maximal invalid subparts, like the Encoding standard.
                let text = if fatal {
                    std::str::from_utf8(bytes)
                        .map_err(|_| type_error("The encoded data was not valid utf-8"))?
                        .to_owned()
                } else {
                    String::from_utf8_lossy(bytes).into_owned()
                };
                Ok(js_str(&text))
            }),
        );
        Ok(())
    }
}

// --- crypto ------------------------------------------------------------------------

fn random_bytes(n: usize) -> JsResult<Vec<u8>> {
    let mut buf = vec![0u8; n];
    getrandom::fill(&mut buf).map_err(|e| {
        JsError::from(JsNativeError::error().with_message(format!("no secure random source: {e}")))
    })?;
    Ok(buf)
}

fn get_random_values(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    use boa_engine::builtins::typed_array::TypedArrayKind as K;
    let arg = args.first().cloned().unwrap_or_default();
    let ta = arg
        .as_object()
        .and_then(|o| JsTypedArray::from_object(o).ok())
        .filter(|t| {
            matches!(
                t.kind(),
                Some(
                    K::Int8
                        | K::Uint8
                        | K::Uint8Clamped
                        | K::Int16
                        | K::Uint16
                        | K::Int32
                        | K::Uint32
                        | K::BigInt64
                        | K::BigUint64
                )
            )
        });
    let Some(ta) = ta else {
        return Err(dom_exception(
            ctx,
            "The provided ArrayBufferView is not an integer array.",
            "TypeMismatchError",
        ));
    };
    let (offset, len) = (ta.byte_offset(ctx)?, ta.byte_length(ctx)?);
    if len > MAX_RANDOM {
        return Err(dom_exception(
            ctx,
            "The ArrayBufferView's byte length exceeds 65536.",
            "QuotaExceededError",
        ));
    }
    let bytes = random_bytes(len)?;
    let buffer = ta
        .buffer(ctx)?
        .as_object()
        .and_then(|b| JsArrayBuffer::from_object(b).ok())
        .ok_or_else(|| type_error("detached buffer"))?;
    if let Some(mut data) = buffer.data_mut()
        && let Some(dest) = data.get_mut(offset..offset + len)
    {
        dest.copy_from_slice(&bytes);
    }
    Ok(arg)
}

fn random_uuid(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let mut b = random_bytes(16)?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Ok(js_str(&format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    )))
}

// --- install -----------------------------------------------------------------------

pub(crate) fn install(ctx: &mut Context) {
    let global = ctx.global_object();
    define_fn(ctx, &global, "btoa", 1, NativeFunction::from_fn_ptr(btoa));
    define_fn(ctx, &global, "atob", 1, NativeFunction::from_fn_ptr(atob));
    let _ = ctx.register_global_class::<TextEncoder>();
    let _ = ctx.register_global_class::<TextDecoder>();

    let crypto = JsObject::with_object_proto(ctx.intrinsics());
    define_fn(
        ctx,
        &crypto,
        "getRandomValues",
        1,
        NativeFunction::from_fn_ptr(get_random_values),
    );
    define_fn(
        ctx,
        &crypto,
        "randomUUID",
        0,
        NativeFunction::from_fn_ptr(random_uuid),
    );
    let _ = global.set(js_string!("crypto"), crypto, false, ctx);

    let screen = JsObject::with_object_proto(ctx.intrinsics());
    let size = |i: usize| {
        NativeFunction::from_copy_closure(move |_, _, ctx| {
            let v = host(ctx).borrow().viewport;
            Ok(JsValue::from(
                f64::from(if i == 0 { v.0 } else { v.1 }).round(),
            ))
        })
    };
    for (name, i) in [
        ("width", 0),
        ("height", 1),
        ("availWidth", 0),
        ("availHeight", 1),
    ] {
        define_accessor(ctx, &screen, name, size(i), None);
    }
    for (name, v) in [
        ("colorDepth", 24),
        ("pixelDepth", 24),
        ("availLeft", 0),
        ("availTop", 0),
    ] {
        let _ = screen.set(JsString::from(name), v, false, ctx);
    }
    let orientation = JsObject::with_object_proto(ctx.intrinsics());
    let _ = orientation.set(js_string!("type"), js_str("landscape-primary"), false, ctx);
    let _ = orientation.set(js_string!("angle"), 0, false, ctx);
    let _ = screen.set(js_string!("orientation"), orientation, false, ctx);
    let _ = global.set(js_string!("screen"), screen, false, ctx);

    // `new Image(w, h)`: an `<img>` element (the constructor returns it).
    let image = boa_engine::object::FunctionObjectBuilder::new(
        ctx.realm(),
        NativeFunction::from_fn_ptr(|_, args, ctx| {
            let doc = ctx.global_object().get(js_string!("document"), ctx)?;
            let create = doc
                .as_object()
                .ok_or_else(|| type_error("no document"))?
                .get(js_string!("createElement"), ctx)?;
            let img = create
                .as_callable()
                .ok_or_else(|| type_error("no createElement"))?
                .call(&doc, &[js_str("img")], ctx)?;
            if let Some(o) = img.as_object() {
                let set_attr = o.get(js_string!("setAttribute"), ctx)?;
                for (name, v) in [("width", args.first()), ("height", args.get(1))] {
                    if let (Some(v), Some(f)) =
                        (v.filter(|v| !v.is_undefined()), set_attr.as_callable())
                    {
                        let v = v.to_string(ctx)?;
                        f.call(&img, &[js_str(name), v.into()], ctx)?;
                    }
                }
            }
            Ok(img)
        }),
    )
    .name(js_string!("Image"))
    .length(2)
    .constructor(true)
    .build();
    let _ = global.set(js_string!("Image"), image, false, ctx);
}
