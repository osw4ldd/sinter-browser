//! `Blob` and `File` (File API §3–4) with `URL.createObjectURL`: immutable bytes with a
//! MIME type. `fetch()` reads `blob:` URLs from this realm's store without the network.

use std::rc::Rc;

use boa_engine::class::{Class, ClassBuilder};
use boa_engine::object::builtins::{JsArrayBuffer, JsPromise};
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsData, JsObject, JsResult, JsString, JsSymbol, JsValue, NativeFunction,
    Trace, js_string,
};

use crate::host::{define_fn, host, js_str, type_error};

fn arg(args: &[JsValue], i: usize) -> JsValue {
    args.get(i).cloned().unwrap_or_default()
}

#[derive(Debug, Clone, Trace, Finalize, JsData)]
pub(crate) struct Blob {
    #[unsafe_ignore_trace]
    pub(crate) bytes: Rc<[u8]>,
    #[unsafe_ignore_trace]
    pub(crate) ty: String,
}

#[derive(Debug, Clone, Trace, Finalize, JsData)]
pub(crate) struct File {
    blob: Blob,
    #[unsafe_ignore_trace]
    name: String,
    #[unsafe_ignore_trace]
    last_modified: f64,
}

/// The bytes and type of a `Blob` or `File`.
pub(crate) fn blob_of(v: &JsValue) -> Option<Blob> {
    let o = v.as_object()?;
    if let Some(b) = o.downcast_ref::<Blob>() {
        return Some(b.clone());
    }
    o.downcast_ref::<File>().map(|f| f.blob.clone())
}

fn this_blob(this: &JsValue) -> JsResult<Blob> {
    blob_of(this).ok_or_else(|| type_error("Illegal invocation"))
}

/// A new `Blob` object.
pub(crate) fn new_blob(bytes: Vec<u8>, ty: &str, ctx: &mut Context) -> JsResult<JsObject> {
    Blob::from_data(
        Blob {
            bytes: bytes.into(),
            ty: normalize_type(ty),
        },
        ctx,
    )
}

/// A type is kept (lowercased) only when it is printable ASCII (File API §3.1).
fn normalize_type(ty: &str) -> String {
    if ty.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
        ty.to_ascii_lowercase()
    } else {
        String::new()
    }
}

/// The bytes of a `BufferSource` (`ArrayBuffer`, typed array or `DataView`).
pub(crate) fn buffer_source_bytes(o: &JsObject, ctx: &mut Context) -> JsResult<Option<Vec<u8>>> {
    if let Ok(buf) = JsArrayBuffer::from_object(o.clone()) {
        return Ok(Some(buf.to_vec().unwrap_or_default()));
    }
    let buffer = o.get(js_string!("buffer"), ctx)?;
    let Some(buf) = buffer
        .as_object()
        .and_then(|b| JsArrayBuffer::from_object(b.clone()).ok())
    else {
        return Ok(None);
    };
    let offset = o.get(js_string!("byteOffset"), ctx)?.to_number(ctx)?;
    let length = o.get(js_string!("byteLength"), ctx)?.to_number(ctx)?;
    let all = buf.to_vec().unwrap_or_default();
    let start = (offset.max(0.0) as usize).min(all.len());
    let end = start
        .saturating_add(length.max(0.0) as usize)
        .min(all.len());
    Ok(Some(all[start..end].to_vec()))
}

/// Concatenates `blobParts`: blobs, buffer sources and strings (as UTF-8).
fn bytes_of_parts(parts: &JsValue, ctx: &mut Context) -> JsResult<Vec<u8>> {
    if parts.is_undefined() {
        return Ok(Vec::new());
    }
    let Some(list) = parts.as_object() else {
        return Err(type_error(
            "Failed to construct 'Blob': The provided value cannot be converted to a sequence.",
        ));
    };
    let array_from = ctx
        .global_object()
        .get(js_string!("Array"), ctx)?
        .as_object()
        .ok_or_else(|| type_error("Array"))?
        .get(js_string!("from"), ctx)?;
    let array = array_from
        .as_callable()
        .ok_or_else(|| type_error("Array.from"))?
        .call(&JsValue::undefined(), &[list.into()], ctx)?;
    let array = array.as_object().ok_or_else(|| type_error("Array.from"))?;
    let len = array.get(js_string!("length"), ctx)?.to_length(ctx)?;
    let mut out = Vec::new();
    for i in 0..len {
        let part = array.get(i, ctx)?;
        if let Some(b) = blob_of(&part) {
            out.extend_from_slice(&b.bytes);
        } else if let Some(bytes) = match part.as_object() {
            Some(o) => buffer_source_bytes(&o, ctx)?,
            None => None,
        } {
            out.extend(bytes);
        } else {
            out.extend(part.to_string(ctx)?.to_std_string_lossy().into_bytes());
        }
    }
    Ok(out)
}

fn option_string(options: &JsValue, key: &str, ctx: &mut Context) -> JsResult<Option<String>> {
    let Some(o) = options.as_object() else {
        return Ok(None);
    };
    let v = o.get(JsString::from(key), ctx)?;
    if v.is_undefined() {
        Ok(None)
    } else {
        Ok(Some(v.to_string(ctx)?.to_std_string_lossy()))
    }
}

/// `slice()` index (File API §3.3.1): negative counts from the end, clamped to `size`.
fn relative(v: &JsValue, default: usize, size: usize, ctx: &mut Context) -> JsResult<usize> {
    if v.is_undefined() {
        return Ok(default);
    }
    let n = v.to_integer_or_infinity(ctx)?;
    Ok(match n {
        boa_engine::value::IntegerOrInfinity::NegativeInfinity => 0,
        boa_engine::value::IntegerOrInfinity::PositiveInfinity => size,
        boa_engine::value::IntegerOrInfinity::Integer(i) if i < 0 => {
            size.saturating_sub(i.unsigned_abs() as usize)
        }
        boa_engine::value::IntegerOrInfinity::Integer(i) => (i as usize).min(size),
    })
}

fn resolved(v: JsResult<JsValue>, ctx: &mut Context) -> JsValue {
    match v {
        Ok(v) => JsPromise::resolve(v, ctx).map_or_else(|_| JsValue::undefined(), Into::into),
        Err(e) => JsPromise::reject(e, ctx).map_or_else(|_| JsValue::undefined(), Into::into),
    }
}

pub(crate) fn array_buffer(bytes: &[u8], ctx: &mut Context) -> JsResult<JsValue> {
    let buf = JsArrayBuffer::new(bytes.len(), ctx)?;
    if let Some(mut d) = buf.data_mut() {
        d.copy_from_slice(bytes);
    }
    Ok(buf.into())
}

impl Class for Blob {
    const NAME: &'static str = "Blob";
    const LENGTH: usize = 0;

    fn data_constructor(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<Self> {
        let bytes = bytes_of_parts(&arg(args, 0), ctx)?;
        let ty = option_string(&arg(args, 1), "type", ctx)?.unwrap_or_default();
        Ok(Blob {
            bytes: bytes.into(),
            ty: normalize_type(&ty),
        })
    }

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        let realm = class.context().realm().clone();
        let size = NativeFunction::from_fn_ptr(|this, _, _| {
            Ok(JsValue::from(this_blob(this)?.bytes.len() as f64))
        });
        let ty = NativeFunction::from_fn_ptr(|this, _, _| Ok(js_str(&this_blob(this)?.ty)));
        for (name, f) in [("size", size), ("type", ty)] {
            class.accessor(
                JsString::from(name),
                Some(f.to_js_function(&realm)),
                None,
                Attribute::CONFIGURABLE | Attribute::ENUMERABLE,
            );
        }
        class.method(
            js_string!("slice"),
            0,
            NativeFunction::from_fn_ptr(|this, args, ctx| {
                let b = this_blob(this)?;
                let size = b.bytes.len();
                let start = relative(&arg(args, 0), 0, size, ctx)?;
                let end = relative(&arg(args, 1), size, size, ctx)?.max(start);
                let ty = match arg(args, 2) {
                    v if v.is_undefined() => String::new(),
                    v => v.to_string(ctx)?.to_std_string_lossy(),
                };
                Ok(new_blob(b.bytes[start..end].to_vec(), &ty, ctx)?.into())
            }),
        );
        class.method(
            js_string!("text"),
            0,
            NativeFunction::from_fn_ptr(|this, _, ctx| {
                let v = this_blob(this).map(|b| js_str(&String::from_utf8_lossy(&b.bytes)));
                Ok(resolved(v, ctx))
            }),
        );
        class.method(
            js_string!("arrayBuffer"),
            0,
            NativeFunction::from_fn_ptr(|this, _, ctx| {
                let v = this_blob(this).and_then(|b| array_buffer(&b.bytes, ctx));
                Ok(resolved(v, ctx))
            }),
        );
        class.method(
            js_string!("bytes"),
            0,
            NativeFunction::from_fn_ptr(|this, _, ctx| {
                let v = this_blob(this)
                    .and_then(|b| array_buffer(&b.bytes, ctx))
                    .and_then(|buf| {
                        let ctor = ctx.global_object().get(js_string!("Uint8Array"), ctx)?;
                        let ctor = ctor.as_object().ok_or_else(|| type_error("Uint8Array"))?;
                        Ok(ctor.construct(&[buf], None, ctx)?.into())
                    });
                Ok(resolved(v, ctx))
            }),
        );
        class.property(
            JsSymbol::to_string_tag(),
            js_str("Blob"),
            Attribute::CONFIGURABLE,
        );
        Ok(())
    }
}

impl Class for File {
    const NAME: &'static str = "File";
    const LENGTH: usize = 2;

    fn data_constructor(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<Self> {
        if args.len() < 2 {
            return Err(type_error(
                "Failed to construct 'File': 2 arguments required, but only fewer present.",
            ));
        }
        let bytes = bytes_of_parts(&arg(args, 0), ctx)?;
        let name = arg(args, 1).to_string(ctx)?.to_std_string_lossy();
        let options = arg(args, 2);
        let ty = option_string(&options, "type", ctx)?.unwrap_or_default();
        let last_modified = match options.as_object() {
            Some(o) => {
                let v = o.get(js_string!("lastModified"), ctx)?;
                if v.is_undefined() {
                    None
                } else {
                    Some(v.to_number(ctx)?.trunc())
                }
            }
            None => None,
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |d| d.as_millis() as f64);
        Ok(File {
            blob: Blob {
                bytes: bytes.into(),
                ty: normalize_type(&ty),
            },
            name,
            last_modified: last_modified.unwrap_or(now),
        })
    }

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        let realm = class.context().realm().clone();
        let with_file = |this: &JsValue, f: fn(&File) -> JsValue| -> JsResult<JsValue> {
            this.as_object()
                .and_then(|o| o.downcast_ref::<File>().map(|d| f(&d)))
                .ok_or_else(|| type_error("Illegal invocation"))
        };
        let name = NativeFunction::from_copy_closure(move |this, _, _| {
            with_file(this, |f| js_str(&f.name))
        });
        let last_modified = NativeFunction::from_copy_closure(move |this, _, _| {
            with_file(this, |f| f.last_modified.into())
        });
        let relative_path =
            NativeFunction::from_copy_closure(move |this, _, _| with_file(this, |_| js_str("")));
        for (key, f) in [
            ("name", name),
            ("lastModified", last_modified),
            ("webkitRelativePath", relative_path),
        ] {
            class.accessor(
                JsString::from(key),
                Some(f.to_js_function(&realm)),
                None,
                Attribute::CONFIGURABLE | Attribute::ENUMERABLE,
            );
        }
        class.property(
            JsSymbol::to_string_tag(),
            js_str("File"),
            Attribute::CONFIGURABLE,
        );
        Ok(())
    }
}

/// The blob stored for a `blob:` URL by `URL.createObjectURL`.
pub(crate) fn resolve_object_url(ctx: &Context, url: &str) -> Option<Blob> {
    host(ctx).borrow().blob_urls.get(url).cloned()
}

pub(crate) fn install(ctx: &mut Context) -> JsResult<()> {
    ctx.register_global_class::<Blob>()?;
    ctx.register_global_class::<File>()?;
    // File extends Blob.
    let blob = ctx
        .get_global_class::<Blob>()
        .ok_or_else(|| type_error("Blob"))?;
    let file = ctx
        .get_global_class::<File>()
        .ok_or_else(|| type_error("File"))?;
    file.prototype().set_prototype(Some(blob.prototype()));
    file.constructor().set_prototype(Some(blob.constructor()));

    let url = ctx.global_object().get(js_string!("URL"), ctx)?;
    let url = url.as_object().ok_or_else(|| type_error("URL"))?;
    define_fn(
        ctx,
        &url,
        "createObjectURL",
        1,
        NativeFunction::from_fn_ptr(|_, args, ctx| {
            let blob = blob_of(&arg(args, 0)).ok_or_else(|| {
                type_error(
                    "Failed to execute 'createObjectURL' on 'URL': parameter 1 is not of type 'Blob'.",
                )
            })?;
            let crypto = ctx.global_object().get(js_string!("crypto"), ctx)?;
            let uuid = crypto
                .as_object()
                .ok_or_else(|| type_error("crypto"))?
                .get(js_string!("randomUUID"), ctx)?
                .as_callable()
                .ok_or_else(|| type_error("randomUUID"))?
                .call(&crypto, &[], ctx)?
                .to_string(ctx)?
                .to_std_string_lossy();
            let h = host(ctx);
            let mut h = h.borrow_mut();
            let href = format!("blob:{}/{uuid}", h.location.origin().ascii_serialization());
            h.blob_urls.insert(href.clone(), blob);
            Ok(js_str(&href))
        }),
    );
    define_fn(
        ctx,
        &url,
        "revokeObjectURL",
        1,
        NativeFunction::from_fn_ptr(|_, args, ctx| {
            let href = arg(args, 0).to_string(ctx)?.to_std_string_lossy();
            host(ctx).borrow_mut().blob_urls.remove(&href);
            Ok(JsValue::undefined())
        }),
    );
    Ok(())
}
