//! `fetch()`, `Headers`, `Request`, `Response` and `FormData` (Fetch and XHR
//! standards, simplified: request bodies are text; `Response` bodies are bytes).

use boa_engine::class::{Class, ClassBuilder};
use boa_engine::object::builtins::{JsArray, JsFunction, JsPromise};
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsError, JsNativeError, JsObject, JsResult, JsString,
    JsSymbol, JsValue, NativeFunction, Trace, js_string,
};

use crate::blob::{array_buffer, blob_of, buffer_source_bytes, new_blob, resolve_object_url};
use crate::host::{define_fn, host, js_str, node_of, resolve_url, type_error, with_doc};
use crate::url_api::UrlSearchParams;
use crate::{Credentials, FetchMode, FetchRequest, FetchResponse, ResponseType};

fn usv(v: &JsValue, ctx: &mut Context) -> JsResult<String> {
    Ok(v.to_string(ctx)?.to_std_string_lossy())
}

fn arg(args: &[JsValue], i: usize) -> JsValue {
    args.get(i).cloned().unwrap_or_default()
}

fn with<T: Class, R>(this: &JsValue, f: impl FnOnce(&mut T) -> R) -> JsResult<R> {
    let o = this
        .as_object()
        .ok_or_else(|| type_error("Illegal invocation"))?;
    let mut d = o
        .downcast_mut::<T>()
        .ok_or_else(|| type_error("Illegal invocation"))?;
    Ok(f(&mut d))
}

fn iterate(items: Vec<JsValue>, ctx: &mut Context) -> JsResult<JsValue> {
    JsArray::from_iter(items, ctx).values(ctx)
}

fn pair(k: &str, v: &str, ctx: &mut Context) -> JsValue {
    JsArray::from_iter([js_str(k), js_str(v)], ctx).into()
}

fn get(o: &JsObject, name: &str, ctx: &mut Context) -> JsResult<JsValue> {
    o.get(JsString::from(name), ctx)
}

/// Calls `globalThis[obj][method](...args)`.
fn call_global(obj: &str, method: &str, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let target = ctx.global_object().get(JsString::from(obj), ctx)?;
    let f = target
        .as_object()
        .ok_or_else(|| type_error(obj))?
        .get(JsString::from(method), ctx)?;
    f.as_callable()
        .ok_or_else(|| type_error(method))?
        .call(&target, args, ctx)
}

/// A named read-only accessor over the native data of `T`.
type Getter<T> = (&'static str, fn(&T) -> JsValue);

/// Read-only accessors computed from the native data of `T`.
fn getters<T: Class>(class: &mut ClassBuilder<'_>, list: &[Getter<T>]) {
    let realm = class.context().realm().clone();
    for &(name, f) in list {
        let get = NativeFunction::from_copy_closure(move |this, _, _| with::<T, _>(this, |d| f(d)))
            .to_js_function(&realm);
        class.accessor(
            JsString::from(name),
            Some(get),
            None,
            Attribute::CONFIGURABLE,
        );
    }
}

/// Replaces the first entry named `k` and drops the others, or appends.
fn set_entry(list: &mut Vec<(String, String)>, k: String, v: String) {
    match list.iter().position(|(n, _)| *n == k) {
        Some(i) => {
            list[i].1 = v;
            let mut j = 0;
            list.retain(|(n, _)| {
                j += 1;
                j - 1 == i || *n != k
            });
        }
        None => list.push((k, v)),
    }
}

// --- Headers ------------------------------------------------------------------------

#[derive(Debug, Default, Trace, Finalize, JsData)]
pub(crate) struct Headers {
    /// Lower-case names, in insertion order.
    #[unsafe_ignore_trace]
    list: Vec<(String, String)>,
}

impl Headers {
    fn valid_name(n: &str) -> bool {
        !n.is_empty()
            && n.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
    }

    fn get(&self, name: &str) -> Option<String> {
        let vals: Vec<&str> = self
            .list
            .iter()
            .filter(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
            .collect();
        (!vals.is_empty()).then(|| vals.join(", "))
    }

    /// Sorted, combined entries (the iteration order of the standard).
    fn combined(&self) -> Vec<(String, String)> {
        let mut names: Vec<&String> = self.list.iter().map(|(k, _)| k).collect();
        names.sort();
        names.dedup();
        names
            .into_iter()
            .map(|n| (n.clone(), self.get(n).unwrap_or_default()))
            .collect()
    }

    /// A validated, normalized `(name, value)` entry.
    fn entry(k: &str, v: &str) -> JsResult<(String, String)> {
        let k = k.to_ascii_lowercase();
        if !Self::valid_name(&k) || v.contains(['\r', '\n', '\0']) {
            return Err(type_error(&format!("Invalid header '{k}'")));
        }
        Ok((k, v.trim_matches([' ', '\t']).to_owned()))
    }

    /// Header list from a `HeadersInit` (Headers, sequence of pairs or record).
    fn list_from(init: &JsValue, ctx: &mut Context) -> JsResult<Vec<(String, String)>> {
        if init.is_null_or_undefined() {
            return Ok(Vec::new());
        }
        let Some(obj) = init.as_object() else {
            return Err(type_error("Failed to construct 'Headers': invalid init"));
        };
        if let Some(h) = obj.downcast_ref::<Headers>() {
            return Ok(h.list.clone());
        }
        UrlSearchParams::pairs_from(init, ctx)?
            .iter()
            .map(|(k, v)| Self::entry(k, v))
            .collect()
    }

    fn object(list: Vec<(String, String)>, ctx: &mut Context) -> JsResult<JsObject> {
        Headers::from_data(Headers { list }, ctx)
    }
}

impl Class for Headers {
    const NAME: &'static str = "Headers";

    fn data_constructor(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<Self> {
        Ok(Headers {
            list: Self::list_from(&arg(args, 0), ctx)?,
        })
    }

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        let methods: [(&str, usize, NativeFunction); 9] = [
            (
                "append",
                2,
                NativeFunction::from_fn_ptr(|this, args, ctx| {
                    let e = Headers::entry(&usv(&arg(args, 0), ctx)?, &usv(&arg(args, 1), ctx)?)?;
                    with::<Headers, _>(this, |h| h.list.push(e))?;
                    Ok(JsValue::undefined())
                }),
            ),
            (
                "delete",
                1,
                NativeFunction::from_fn_ptr(|this, args, ctx| {
                    let k = usv(&arg(args, 0), ctx)?.to_ascii_lowercase();
                    with::<Headers, _>(this, |h| h.list.retain(|(n, _)| *n != k))?;
                    Ok(JsValue::undefined())
                }),
            ),
            (
                "get",
                1,
                NativeFunction::from_fn_ptr(|this, args, ctx| {
                    let k = usv(&arg(args, 0), ctx)?.to_ascii_lowercase();
                    with::<Headers, _>(this, |h| h.get(&k).map_or(JsValue::null(), |v| js_str(&v)))
                }),
            ),
            (
                "getSetCookie",
                0,
                NativeFunction::from_fn_ptr(|this, _, ctx| {
                    let v: Vec<JsValue> = with::<Headers, _>(this, |h| {
                        h.list
                            .iter()
                            .filter(|(k, _)| k == "set-cookie")
                            .map(|(_, v)| js_str(v))
                            .collect()
                    })?;
                    Ok(JsArray::from_iter(v, ctx).into())
                }),
            ),
            (
                "has",
                1,
                NativeFunction::from_fn_ptr(|this, args, ctx| {
                    let k = usv(&arg(args, 0), ctx)?.to_ascii_lowercase();
                    with::<Headers, _>(this, |h| h.list.iter().any(|(n, _)| *n == k).into())
                }),
            ),
            (
                "set",
                2,
                NativeFunction::from_fn_ptr(|this, args, ctx| {
                    let (k, v) =
                        Headers::entry(&usv(&arg(args, 0), ctx)?, &usv(&arg(args, 1), ctx)?)?;
                    with::<Headers, _>(this, |h| set_entry(&mut h.list, k, v))?;
                    Ok(JsValue::undefined())
                }),
            ),
            (
                "forEach",
                1,
                NativeFunction::from_fn_ptr(|this, args, ctx| {
                    let f = arg(args, 0);
                    let f = f
                        .as_callable()
                        .ok_or_else(|| type_error("forEach: callback is not a function"))?;
                    for (k, v) in with::<Headers, _>(this, |h| h.combined())? {
                        f.call(&arg(args, 1), &[js_str(&v), js_str(&k), this.clone()], ctx)?;
                    }
                    Ok(JsValue::undefined())
                }),
            ),
            (
                "keys",
                0,
                NativeFunction::from_fn_ptr(|this, _, ctx| {
                    let items = with::<Headers, _>(this, |h| {
                        h.combined().iter().map(|(k, _)| js_str(k)).collect()
                    })?;
                    iterate(items, ctx)
                }),
            ),
            (
                "values",
                0,
                NativeFunction::from_fn_ptr(|this, _, ctx| {
                    let items = with::<Headers, _>(this, |h| {
                        h.combined().iter().map(|(_, v)| js_str(v)).collect()
                    })?;
                    iterate(items, ctx)
                }),
            ),
        ];
        for (name, len, f) in methods {
            class.method(JsString::from(name), len, f);
        }
        let entries = NativeFunction::from_fn_ptr(|this, _, ctx| {
            let list = with::<Headers, _>(this, |h| h.combined())?;
            let items = list.iter().map(|(k, v)| pair(k, v, ctx)).collect();
            iterate(items, ctx)
        });
        class.method(js_string!("entries"), 0, entries.clone());
        class.method(JsSymbol::iterator(), 0, entries);
        Ok(())
    }
}

// --- FormData -------------------------------------------------------------------------

#[derive(Debug, Default, Trace, Finalize, JsData)]
pub(crate) struct FormData {
    #[unsafe_ignore_trace]
    list: Vec<(String, String)>,
}

impl FormData {
    /// The text entries of a `<form>`, in tree order (file inputs are left out).
    fn from_form(form: &JsValue, ctx: &mut Context) -> JsResult<Vec<(String, String)>> {
        let Some(form) = node_of(ctx, form) else {
            return Err(type_error(
                "Failed to construct 'FormData': parameter 1 is not of type 'HTMLFormElement'",
            ));
        };
        Ok(with_doc(ctx, |d| {
            let mut out = Vec::new();
            let mut stack = vec![form];
            while let Some(el) = stack.pop() {
                stack.extend(d.node(el).children.iter().rev());
                let (Some(tag), Some(name)) = (d.local_name(el), d.attr(el, "name")) else {
                    continue;
                };
                if name.is_empty() || d.attr(el, "disabled").is_some() {
                    continue;
                }
                let ty = d.attr(el, "type").unwrap_or("").to_ascii_lowercase();
                let value = match tag {
                    "input" => match ty.as_str() {
                        "submit" | "button" | "reset" | "image" | "file" => None,
                        "checkbox" | "radio" => d
                            .attr(el, "checked")
                            .map(|_| d.attr(el, "value").unwrap_or("on").to_owned()),
                        _ => Some(d.attr(el, "value").unwrap_or("").to_owned()),
                    },
                    "textarea" => Some(d.text_content(el)),
                    "select" => {
                        let options: Vec<_> = d
                            .elements()
                            .filter(|&o| {
                                d.local_name(o) == Some("option")
                                    && d.is_inclusive_descendant(o, el)
                            })
                            .collect();
                        options
                            .iter()
                            .find(|&&o| d.attr(o, "selected").is_some())
                            .or(options.first())
                            .map(|&o| {
                                d.attr(o, "value").map_or_else(
                                    || d.text_content(o).trim().to_owned(),
                                    str::to_owned,
                                )
                            })
                    }
                    _ => None,
                };
                if let Some(v) = value {
                    out.push((name.to_owned(), v));
                }
            }
            out
        }))
    }

    /// `multipart/form-data` body and its content type.
    fn multipart(list: &[(String, String)]) -> (String, String) {
        // FNV-1a of the entries: a stable boundary, lengthened until no entry contains it.
        let mut seed: u64 = 0xcbf2_9ce4_8422_2325;
        for (k, v) in list {
            for b in k.bytes().chain(v.bytes()) {
                seed = (seed ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
            }
        }
        let mut boundary = format!("----SinterFormBoundary{seed:016x}");
        while list
            .iter()
            .any(|(k, v)| k.contains(&boundary) || v.contains(&boundary))
        {
            boundary.push('x');
        }
        let esc = |s: &str| {
            s.replace('"', "%22")
                .replace('\r', "%0D")
                .replace('\n', "%0A")
        };
        let mut body = String::new();
        for (k, v) in list {
            body.push_str(&format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"\r\n\r\n{v}\r\n",
                esc(k)
            ));
        }
        body.push_str(&format!("--{boundary}--\r\n"));
        (body, format!("multipart/form-data; boundary={boundary}"))
    }
}

impl Class for FormData {
    const NAME: &'static str = "FormData";

    fn data_constructor(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<Self> {
        let form = arg(args, 0);
        Ok(FormData {
            list: if form.is_undefined() {
                Vec::new()
            } else {
                Self::from_form(&form, ctx)?
            },
        })
    }

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        let methods: [(&str, usize, NativeFunction); 9] = [
            (
                "append",
                2,
                NativeFunction::from_fn_ptr(|this, args, ctx| {
                    let (k, v) = (usv(&arg(args, 0), ctx)?, usv(&arg(args, 1), ctx)?);
                    with::<FormData, _>(this, |f| f.list.push((k, v)))?;
                    Ok(JsValue::undefined())
                }),
            ),
            (
                "delete",
                1,
                NativeFunction::from_fn_ptr(|this, args, ctx| {
                    let k = usv(&arg(args, 0), ctx)?;
                    with::<FormData, _>(this, |f| f.list.retain(|(n, _)| *n != k))?;
                    Ok(JsValue::undefined())
                }),
            ),
            (
                "get",
                1,
                NativeFunction::from_fn_ptr(|this, args, ctx| {
                    let k = usv(&arg(args, 0), ctx)?;
                    with::<FormData, _>(this, |f| {
                        f.list
                            .iter()
                            .find(|(n, _)| *n == k)
                            .map_or(JsValue::null(), |(_, v)| js_str(v))
                    })
                }),
            ),
            (
                "getAll",
                1,
                NativeFunction::from_fn_ptr(|this, args, ctx| {
                    let k = usv(&arg(args, 0), ctx)?;
                    let v: Vec<JsValue> = with::<FormData, _>(this, |f| {
                        f.list
                            .iter()
                            .filter(|(n, _)| *n == k)
                            .map(|(_, v)| js_str(v))
                            .collect()
                    })?;
                    Ok(JsArray::from_iter(v, ctx).into())
                }),
            ),
            (
                "has",
                1,
                NativeFunction::from_fn_ptr(|this, args, ctx| {
                    let k = usv(&arg(args, 0), ctx)?;
                    with::<FormData, _>(this, |f| f.list.iter().any(|(n, _)| *n == k).into())
                }),
            ),
            (
                "set",
                2,
                NativeFunction::from_fn_ptr(|this, args, ctx| {
                    let (k, v) = (usv(&arg(args, 0), ctx)?, usv(&arg(args, 1), ctx)?);
                    with::<FormData, _>(this, |f| set_entry(&mut f.list, k, v))?;
                    Ok(JsValue::undefined())
                }),
            ),
            (
                "forEach",
                1,
                NativeFunction::from_fn_ptr(|this, args, ctx| {
                    let cb = arg(args, 0);
                    let cb = cb
                        .as_callable()
                        .ok_or_else(|| type_error("forEach: callback is not a function"))?;
                    for (k, v) in with::<FormData, _>(this, |f| f.list.clone())? {
                        cb.call(&arg(args, 1), &[js_str(&v), js_str(&k), this.clone()], ctx)?;
                    }
                    Ok(JsValue::undefined())
                }),
            ),
            (
                "keys",
                0,
                NativeFunction::from_fn_ptr(|this, _, ctx| {
                    let items = with::<FormData, _>(this, |f| {
                        f.list.iter().map(|(k, _)| js_str(k)).collect()
                    })?;
                    iterate(items, ctx)
                }),
            ),
            (
                "values",
                0,
                NativeFunction::from_fn_ptr(|this, _, ctx| {
                    let items = with::<FormData, _>(this, |f| {
                        f.list.iter().map(|(_, v)| js_str(v)).collect()
                    })?;
                    iterate(items, ctx)
                }),
            ),
        ];
        for (name, len, f) in methods {
            class.method(JsString::from(name), len, f);
        }
        let entries = NativeFunction::from_fn_ptr(|this, _, ctx| {
            let list = with::<FormData, _>(this, |f| f.list.clone())?;
            let items = list.iter().map(|(k, v)| pair(k, v, ctx)).collect();
            iterate(items, ctx)
        });
        class.method(js_string!("entries"), 0, entries.clone());
        class.method(JsSymbol::iterator(), 0, entries);
        Ok(())
    }
}

// --- bodies ------------------------------------------------------------------------------

/// A body's bytes, with the content type it implies (Fetch "extract a body").
fn extract_body(v: &JsValue, ctx: &mut Context) -> JsResult<Option<(Vec<u8>, Option<String>)>> {
    if v.is_null_or_undefined() {
        return Ok(None);
    }
    if let Some(o) = v.as_object() {
        if let Some(p) = o.downcast_ref::<UrlSearchParams>() {
            let body = url::form_urlencoded::Serializer::new(String::new())
                .extend_pairs(p.list.iter().map(|(k, v)| (k.as_str(), v.as_str())))
                .finish();
            return Ok(Some((
                body.into_bytes(),
                Some("application/x-www-form-urlencoded;charset=UTF-8".to_owned()),
            )));
        }
        if let Some(f) = o.downcast_ref::<FormData>() {
            let (body, ty) = FormData::multipart(&f.list);
            return Ok(Some((body.into_bytes(), Some(ty))));
        }
        if let Some(b) = blob_of(v) {
            let ty = (!b.ty.is_empty()).then(|| b.ty.clone());
            return Ok(Some((b.bytes.to_vec(), ty)));
        }
        if let Some(bytes) = buffer_source_bytes(&o, ctx)? {
            return Ok(Some((bytes, None)));
        }
    }
    Ok(Some((
        usv(v, ctx)?.into_bytes(),
        Some("text/plain;charset=UTF-8".to_owned()),
    )))
}

/// A promise settled with `v`.
fn settled(v: JsResult<JsValue>, ctx: &mut Context) -> JsValue {
    match v {
        Ok(v) => JsPromise::resolve(v, ctx).map_or_else(|_| JsValue::undefined(), Into::into),
        Err(e) => JsPromise::reject(e, ctx).map_or_else(|_| JsValue::undefined(), Into::into),
    }
}

/// The `Content-Type` in a header list (empty when absent).
fn content_type(list: &[(String, String)]) -> String {
    list.iter()
        .find(|(k, _)| k == "content-type")
        .map(|(_, v)| v.clone())
        .unwrap_or_default()
}

/// `text()`, `json()`, `arrayBuffer()`, `bytes()` and `blob()` over a stored body;
/// `body` gives the bytes and the content type.
fn body_methods<T: Class>(class: &mut ClassBuilder<'_>, body: fn(&mut T) -> (Vec<u8>, String)) {
    let text = NativeFunction::from_copy_closure(move |this, _, ctx| {
        let b = with::<T, _>(this, body).map(|(b, _)| js_str(&String::from_utf8_lossy(&b)));
        Ok(settled(b, ctx))
    });
    let json = NativeFunction::from_copy_closure(move |this, _, ctx| {
        let v = with::<T, _>(this, body).and_then(|(b, _)| {
            call_global(
                "JSON",
                "parse",
                &[js_str(&String::from_utf8_lossy(&b))],
                ctx,
            )
        });
        Ok(settled(v, ctx))
    });
    let array_buffer_fn = NativeFunction::from_copy_closure(move |this, _, ctx| {
        let v = with::<T, _>(this, body).and_then(|(b, _)| array_buffer(&b, ctx));
        Ok(settled(v, ctx))
    });
    let bytes = NativeFunction::from_copy_closure(move |this, _, ctx| {
        let v = with::<T, _>(this, body)
            .and_then(|(b, _)| array_buffer(&b, ctx))
            .and_then(|buf| {
                let ctor = ctx.global_object().get(js_string!("Uint8Array"), ctx)?;
                let ctor = ctor.as_object().ok_or_else(|| type_error("Uint8Array"))?;
                Ok(ctor.construct(&[buf], None, ctx)?.into())
            });
        Ok(settled(v, ctx))
    });
    let blob = NativeFunction::from_copy_closure(move |this, _, ctx| {
        let v = with::<T, _>(this, body).and_then(|(b, ty)| Ok(new_blob(b, &ty, ctx)?.into()));
        Ok(settled(v, ctx))
    });
    class.method(js_string!("text"), 0, text);
    class.method(js_string!("json"), 0, json);
    class.method(js_string!("arrayBuffer"), 0, array_buffer_fn);
    class.method(js_string!("bytes"), 0, bytes);
    class.method(js_string!("blob"), 0, blob);
}

// --- Request ------------------------------------------------------------------------------

/// The parts of a request that `fetch()` and `new Request()` share.
#[derive(Debug, Clone, Trace, Finalize, JsData)]
pub(crate) struct Request {
    #[unsafe_ignore_trace]
    url: String,
    #[unsafe_ignore_trace]
    method: String,
    #[unsafe_ignore_trace]
    headers: Vec<(String, String)>,
    #[unsafe_ignore_trace]
    body: Option<String>,
    signal: Option<JsObject>,
    #[unsafe_ignore_trace]
    credentials: String,
    #[unsafe_ignore_trace]
    mode: String,
    /// The `headers` object handed to scripts (made on first use).
    headers_object: Option<JsObject>,
}

impl Request {
    /// Current header list: the live `Headers` object wins once scripts saw it.
    fn header_list(&self) -> Vec<(String, String)> {
        match self
            .headers_object
            .as_ref()
            .and_then(|o| o.downcast_ref::<Headers>().map(|h| h.list.clone()))
        {
            Some(list) => list,
            None => self.headers.clone(),
        }
    }

    fn parse(input: &JsValue, init: &JsValue, ctx: &mut Context) -> JsResult<Request> {
        let base = input
            .as_object()
            .and_then(|o| o.downcast_ref::<Request>().map(|r| r.clone()));
        let mut r = match base {
            Some(mut base) => {
                base.headers = base.header_list();
                base.headers_object = None;
                base
            }
            None => {
                let href = usv(input, ctx)?;
                let url = resolve_url(ctx, &href)
                    .ok_or_else(|| type_error(&format!("Failed to parse URL from {href}")))?;
                Request {
                    url: url.to_string(),
                    method: "GET".to_owned(),
                    headers: Vec::new(),
                    body: None,
                    signal: None,
                    credentials: "same-origin".to_owned(),
                    mode: "cors".to_owned(),
                    headers_object: None,
                }
            }
        };
        if let Some(init) = init.as_object() {
            let m = get(&init, "method", ctx)?;
            if !m.is_undefined() {
                let m = usv(&m, ctx)?;
                let up = m.to_ascii_uppercase();
                if matches!(up.as_str(), "CONNECT" | "TRACE" | "TRACK") {
                    return Err(type_error(&format!("'{m}' HTTP method is unsupported.")));
                }
                // Only the standard methods are normalized to upper case.
                r.method = if matches!(
                    up.as_str(),
                    "DELETE" | "GET" | "HEAD" | "OPTIONS" | "POST" | "PUT"
                ) {
                    up
                } else {
                    m
                };
            }
            let h = get(&init, "headers", ctx)?;
            if !h.is_undefined() {
                r.headers = Headers::list_from(&h, ctx)?;
            }
            if init.has_property(js_string!("body"), ctx)? {
                r.body = match extract_body(&get(&init, "body", ctx)?, ctx)? {
                    Some((body, ty)) => {
                        if let Some(ty) = ty
                            && !r.headers.iter().any(|(k, _)| k == "content-type")
                        {
                            r.headers.push(("content-type".to_owned(), ty));
                        }
                        // Request bodies travel as text for now.
                        Some(String::from_utf8_lossy(&body).into_owned())
                    }
                    None => None,
                };
            }
            if let Some(s) = get(&init, "signal", ctx)?.as_object() {
                r.signal = Some(s);
            }
            for (field, slot) in [("credentials", &mut r.credentials), ("mode", &mut r.mode)] {
                let v = get(&init, field, ctx)?;
                if !v.is_undefined() {
                    *slot = usv(&v, ctx)?;
                }
            }
        }
        if r.body.is_some() && matches!(r.method.as_str(), "GET" | "HEAD") {
            return Err(type_error("Request with GET/HEAD method cannot have body."));
        }
        if !matches!(r.mode.as_str(), "cors" | "no-cors" | "same-origin") {
            return Err(type_error(&format!(
                "Failed to construct 'Request': '{}' is not a valid request mode",
                r.mode
            )));
        }
        if !matches!(r.credentials.as_str(), "omit" | "same-origin" | "include") {
            return Err(type_error(&format!(
                "Failed to construct 'Request': '{}' is not a valid credentials mode",
                r.credentials
            )));
        }
        if r.mode == "no-cors" && !matches!(r.method.as_str(), "GET" | "HEAD" | "POST") {
            return Err(type_error(&format!(
                "'{}' is unsupported in no-cors mode.",
                r.method
            )));
        }
        Ok(r)
    }
}

impl Class for Request {
    const NAME: &'static str = "Request";
    const LENGTH: usize = 1;

    fn data_constructor(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<Self> {
        Request::parse(&arg(args, 0), &arg(args, 1), ctx)
    }

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        getters::<Request>(
            class,
            &[
                ("url", |r| js_str(&r.url)),
                ("method", |r| js_str(&r.method)),
                ("signal", |r| {
                    r.signal.clone().map_or(JsValue::null(), JsValue::from)
                }),
                ("credentials", |r| js_str(&r.credentials)),
                ("mode", |r| js_str(&r.mode)),
                ("bodyUsed", |_| false.into()),
            ],
        );
        let realm = class.context().realm().clone();
        let headers = NativeFunction::from_fn_ptr(|this, _, ctx| {
            let (existing, list) =
                with::<Request, _>(this, |r| (r.headers_object.clone(), r.headers.clone()))?;
            if let Some(o) = existing {
                return Ok(o.into());
            }
            let o = Headers::object(list, ctx)?;
            with::<Request, _>(this, |r| r.headers_object = Some(o.clone()))?;
            Ok(o.into())
        })
        .to_js_function(&realm);
        class.accessor(
            js_string!("headers"),
            Some(headers),
            None,
            Attribute::CONFIGURABLE,
        );
        body_methods::<Request>(class, |r| {
            (
                r.body.clone().unwrap_or_default().into_bytes(),
                content_type(&r.header_list()),
            )
        });
        class.method(
            js_string!("clone"),
            0,
            NativeFunction::from_fn_ptr(|this, _, ctx| {
                let r = Request::parse(this, &JsValue::undefined(), ctx)?;
                Ok(Request::from_data(r, ctx)?.into())
            }),
        );
        Ok(())
    }
}

// --- Response --------------------------------------------------------------------------------

#[derive(Debug, Trace, Finalize, JsData)]
pub(crate) struct Response {
    #[unsafe_ignore_trace]
    body: Vec<u8>,
    status: u16,
    #[unsafe_ignore_trace]
    status_text: String,
    #[unsafe_ignore_trace]
    url: String,
    #[unsafe_ignore_trace]
    kind: &'static str,
    headers: JsObject,
}

impl Response {
    fn new(
        body: Vec<u8>,
        status: u16,
        kind: &'static str,
        headers: Vec<(String, String)>,
        ctx: &mut Context,
    ) -> JsResult<Response> {
        Ok(Response {
            body,
            status,
            status_text: String::new(),
            url: String::new(),
            kind,
            headers: Headers::object(headers, ctx)?,
        })
    }
}

impl Class for Response {
    const NAME: &'static str = "Response";

    fn data_constructor(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<Self> {
        let body = extract_body(&arg(args, 0), ctx)?;
        let (mut status, mut status_text, mut headers) = (200u16, String::new(), Vec::new());
        if let Some(init) = arg(args, 1).as_object() {
            let s = get(&init, "status", ctx)?;
            if !s.is_undefined() {
                let n = s.to_number(ctx)?;
                if !(200.0..=599.0).contains(&n) {
                    return Err(JsNativeError::range()
                        .with_message("Failed to construct 'Response': status out of range")
                        .into());
                }
                status = n as u16;
            }
            let t = get(&init, "statusText", ctx)?;
            if !t.is_undefined() {
                status_text = usv(&t, ctx)?;
            }
            headers = Headers::list_from(&get(&init, "headers", ctx)?, ctx)?;
        }
        let (text, ty) = body.unwrap_or_default();
        if let Some(ty) = ty
            && !headers.iter().any(|(k, _)| k == "content-type")
        {
            headers.push(("content-type".to_owned(), ty));
        }
        let mut r = Response::new(text, status, "default", headers, ctx)?;
        r.status_text = status_text;
        Ok(r)
    }

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        getters::<Response>(
            class,
            &[
                ("status", |r| r.status.into()),
                ("ok", |r| (200..300).contains(&r.status).into()),
                ("statusText", |r| js_str(&r.status_text)),
                ("url", |r| js_str(&r.url)),
                ("type", |r| js_str(r.kind)),
                ("redirected", |_| false.into()),
                ("headers", |r| r.headers.clone().into()),
                ("bodyUsed", |_| false.into()),
            ],
        );
        body_methods::<Response>(class, |r| {
            let ty = r
                .headers
                .downcast_ref::<Headers>()
                .map(|h| content_type(&h.list))
                .unwrap_or_default();
            (r.body.clone(), ty)
        });
        class.method(
            js_string!("clone"),
            0,
            NativeFunction::from_fn_ptr(|this, _, ctx| {
                let (body, status, status_text, url, kind, headers) =
                    with::<Response, _>(this, |r| {
                        (
                            r.body.clone(),
                            r.status,
                            r.status_text.clone(),
                            r.url.clone(),
                            r.kind,
                            r.headers.clone(),
                        )
                    })?;
                let list = Headers::list_from(&headers.into(), ctx)?;
                let mut r = Response::new(body, status, kind, list, ctx)?;
                r.status_text = status_text;
                r.url = url;
                Ok(Response::from_data(r, ctx)?.into())
            }),
        );
        class.static_method(
            js_string!("json"),
            1,
            NativeFunction::from_fn_ptr(|_, args, ctx| {
                let text = call_global("JSON", "stringify", &[arg(args, 0)], ctx)?;
                let ctor = ctx.global_object().get(js_string!("Response"), ctx)?;
                let ctor = ctor.as_object().ok_or_else(|| type_error("Response"))?;
                let r = ctor.construct(&[text, arg(args, 1)], None, ctx)?;
                if let Some(resp) = r.downcast_ref::<Response>()
                    && let Some(mut h) = resp.headers.downcast_mut::<Headers>()
                {
                    set_entry(
                        &mut h.list,
                        "content-type".to_owned(),
                        "application/json".to_owned(),
                    );
                }
                Ok(r.into())
            }),
        );
        class.static_method(
            js_string!("error"),
            0,
            NativeFunction::from_fn_ptr(|_, _, ctx| {
                let r = Response::new(Vec::new(), 0, "error", Vec::new(), ctx)?;
                Ok(Response::from_data(r, ctx)?.into())
            }),
        );
        class.static_method(
            js_string!("redirect"),
            1,
            NativeFunction::from_fn_ptr(|_, args, ctx| {
                let href = usv(&arg(args, 0), ctx)?;
                let url = resolve_url(ctx, &href).ok_or_else(|| type_error("Invalid URL"))?;
                let status = match args.get(1) {
                    Some(s) if !s.is_undefined() => s.to_number(ctx)? as u16,
                    _ => 302,
                };
                if !matches!(status, 301 | 302 | 303 | 307 | 308) {
                    return Err(JsNativeError::range()
                        .with_message("Invalid status code")
                        .into());
                }
                let headers = vec![("location".to_owned(), url.to_string())];
                let r = Response::new(Vec::new(), status, "default", headers, ctx)?;
                Ok(Response::from_data(r, ctx)?.into())
            }),
        );
        Ok(())
    }
}

/// The `Response` for a finished network fetch.
pub(crate) fn make_response(ctx: &mut Context, r: &FetchResponse) -> JsResult<JsObject> {
    let headers = r
        .headers
        .iter()
        .map(|(k, v)| (k.to_ascii_lowercase(), v.clone()))
        .collect();
    let kind = match r.kind {
        ResponseType::Basic => "basic",
        ResponseType::Cors => "cors",
        ResponseType::Opaque => "opaque",
    };
    let mut resp = Response::new(r.body.clone().into_bytes(), r.status, kind, headers, ctx)?;
    resp.url = r.url.clone();
    Response::from_data(resp, ctx)
}

// --- fetch ---------------------------------------------------------------------------------

fn fetch(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (promise, resolvers) = JsPromise::new_pending(ctx);
    let reject = |e: JsError, ctx: &mut Context| -> JsResult<JsValue> {
        let e = e.into_opaque(ctx)?;
        resolvers.reject.call(&JsValue::undefined(), &[e], ctx)?;
        Ok(promise.clone().into())
    };
    let mut r = match Request::parse(args.get_or_undefined(0), args.get_or_undefined(1), ctx) {
        Ok(r) => r,
        Err(e) => return reject(e, ctx),
    };
    if let Some(signal) = &r.signal {
        if get(signal, "aborted", ctx)?.to_boolean() {
            let reason = get(signal, "reason", ctx)?;
            resolvers
                .reject
                .call(&JsValue::undefined(), &[reason], ctx)?;
            return Ok(promise.into());
        }
        // Reject when the signal aborts first; settling a promise twice is a no-op.
        let on_abort = NativeFunction::from_copy_closure_with_captures(
            |_, _, (reject, signal): &(JsFunction, JsObject), ctx| {
                let reason = signal.get(js_string!("reason"), ctx)?;
                reject.call(&JsValue::undefined(), &[reason], ctx)?;
                Ok(JsValue::undefined())
            },
            (resolvers.reject.clone(), signal.clone()),
        )
        .to_js_function(ctx.realm());
        let add = get(signal, "addEventListener", ctx)?;
        if let Some(add) = add.as_callable() {
            add.call(
                &signal.clone().into(),
                &[js_str("abort"), on_abort.into()],
                ctx,
            )?;
        }
    }
    let Ok(url) = url::Url::parse(&r.url) else {
        return reject(type_error("fetch: invalid URL"), ctx);
    };
    if url.scheme() == "blob" {
        // Object URLs are answered from this realm's store (Fetch §4.2 "scheme fetch").
        let blob = resolve_object_url(ctx, url.as_str()).filter(|_| r.method == "GET");
        let Some(blob) = blob else {
            return reject(type_error("Failed to fetch"), ctx);
        };
        let mut headers = vec![("content-length".to_owned(), blob.bytes.len().to_string())];
        if !blob.ty.is_empty() {
            headers.push(("content-type".to_owned(), blob.ty.clone()));
        }
        let mut resp = Response::new(blob.bytes.to_vec(), 200, "basic", headers, ctx)?;
        resp.url = url.to_string();
        let resp = Response::from_data(resp, ctx)?;
        resolvers
            .resolve
            .call(&JsValue::undefined(), &[resp.into()], ctx)?;
        return Ok(promise.into());
    }
    if !matches!(url.scheme(), "http" | "https") {
        return reject(
            type_error(&format!(
                "fetch: the URL scheme '{}' is not supported",
                url.scheme()
            )),
            ctx,
        );
    }
    let origin = host(ctx).borrow().location.origin().ascii_serialization();
    let mode = match r.mode.as_str() {
        "same-origin" => FetchMode::SameOrigin,
        "no-cors" => FetchMode::NoCors,
        _ => FetchMode::Cors,
    };
    let credentials = match r.credentials.as_str() {
        "omit" => Credentials::Omit,
        "include" => Credentials::Include,
        _ => Credentials::SameOrigin,
    };
    let h = host(ctx);
    let mut h = h.borrow_mut();
    h.next_fetch += 1;
    let id = h.next_fetch;
    h.fetches.push(FetchRequest {
        id,
        url: url.to_string(),
        method: std::mem::take(&mut r.method),
        body: r.body.take(),
        headers: std::mem::take(&mut r.headers),
        origin,
        mode,
        credentials,
        script: false,
    });
    h.pending_fetches.insert(
        id,
        crate::host::Pending::Promise(resolvers.resolve, resolvers.reject),
    );
    Ok(promise.into())
}

pub(crate) fn install(ctx: &mut Context) {
    let _ = ctx.register_global_class::<Headers>();
    let _ = ctx.register_global_class::<FormData>();
    let _ = ctx.register_global_class::<Request>();
    let _ = ctx.register_global_class::<Response>();
    let global = ctx.global_object();
    define_fn(ctx, &global, "fetch", 1, NativeFunction::from_fn_ptr(fetch));
}
