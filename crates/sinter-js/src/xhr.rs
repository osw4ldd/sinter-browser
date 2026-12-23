//! `XMLHttpRequest` (XHR Living Standard, asynchronous subset).
//!
//! Requests go through the same embedder queue as `fetch()`, as CORS requests
//! (cookies cross-origin only with `withCredentials`). Synchronous requests
//! (`open(…, false)`) throw. Supported: `open`, `setRequestHeader`, `send`,
//! `abort`, `getResponseHeader`, `getAllResponseHeaders`, `responseType` `""`,
//! `"text"` and `"json"`, `on…` handlers and `addEventListener` for
//! `readystatechange`, `load`, `error`, `abort` and `loadend`. Progress events
//! and `upload` listeners are accepted but never fire.

use boa_engine::object::FunctionObjectBuilder;
use boa_engine::object::builtins::JsArray;
use boa_engine::property::Attribute;
use boa_engine::{Context, JsArgs, JsObject, JsResult, JsString, JsValue, NativeFunction};

use crate::host::{
    Pending, arg_string, call_reporting, define_fn, define_hidden, define_value, host, js_str, log,
    resolve_url, to_string, type_error,
};
use crate::{Credentials, FetchMode, FetchRequest, FetchResponse};

const UNSENT: u8 = 0;
const OPENED: u8 = 1;
const HEADERS_RECEIVED: u8 = 2;
const LOADING: u8 = 3;
const DONE: u8 = 4;

/// Request headers kept per request (bounds what a page can queue).
const MAX_HEADERS: usize = 64;

/// The internal state object of an XHR instance.
fn state(this: &JsValue, ctx: &mut Context) -> JsResult<(JsObject, JsObject)> {
    let xhr = this
        .as_object()
        .ok_or_else(|| type_error("Illegal invocation"))?;
    let data_key = host(ctx).borrow().data_key.clone();
    let st = xhr
        .get(data_key, ctx)?
        .as_object()
        .ok_or_else(|| type_error("Illegal invocation"))?;
    Ok((xhr, st))
}

fn get_str(o: &JsObject, name: &str, ctx: &mut Context) -> JsResult<String> {
    let v = o.get(JsString::from(name), ctx)?;
    if v.is_null_or_undefined() {
        Ok(String::new())
    } else {
        to_string(&v, ctx)
    }
}

fn set(o: &JsObject, name: &str, v: JsValue, ctx: &mut Context) -> JsResult<()> {
    o.set(JsString::from(name), v, false, ctx).map(|_| ())
}

/// Fires `ty` at the request: its `on<ty>` handler, then its listeners.
fn fire(ctx: &mut Context, xhr: &JsObject, st: &JsObject, ty: &str) {
    let ev = JsObject::with_object_proto(ctx.intrinsics());
    define_value(ctx, &ev, "type", js_str(ty));
    define_value(ctx, &ev, "target", xhr.clone().into());
    define_value(ctx, &ev, "currentTarget", xhr.clone().into());
    define_value(ctx, &ev, "lengthComputable", false.into());
    define_value(ctx, &ev, "loaded", 0.into());
    define_value(ctx, &ev, "total", 0.into());
    let this: JsValue = xhr.clone().into();
    let args = [JsValue::from(ev)];
    if let Ok(f) = xhr.get(JsString::from(format!("on{ty}").as_str()), ctx) {
        call_reporting(ctx, &f, &this, &args);
    }
    let listeners = st
        .get(JsString::from("listeners"), ctx)
        .ok()
        .and_then(|l| l.as_object())
        .and_then(|l| l.get(JsString::from(ty), ctx).ok())
        .and_then(|a| a.as_object())
        .and_then(|a| JsArray::from_object(a).ok());
    if let Some(list) = listeners {
        // Copy first: a listener may add or remove listeners.
        let len = list.length(ctx).unwrap_or(0);
        let fs: Vec<JsValue> = (0..len).filter_map(|i| list.get(i, ctx).ok()).collect();
        for f in fs {
            call_reporting(ctx, &f, &this, &args);
        }
    }
}

fn set_ready_state(ctx: &mut Context, xhr: &JsObject, st: &JsObject, rs: u8) {
    let _ = set(xhr, "readyState", rs.into(), ctx);
    fire(ctx, xhr, st, "readystatechange");
}

fn construct(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let proto = ctx
        .global_object()
        .get(JsString::from("XMLHttpRequest"), ctx)?
        .as_object()
        .ok_or_else(|| type_error("XMLHttpRequest missing"))?
        .get(JsString::from("prototype"), ctx)?;
    let xhr = JsObject::with_object_proto(ctx.intrinsics());
    if let Some(p) = proto.as_object() {
        xhr.set_prototype(Some(p.clone()));
    }
    let st = JsObject::with_null_proto();
    for (k, v) in [
        ("method", js_str("GET")),
        ("url", js_str("")),
        ("id", 0.into()),
        ("aborted", false.into()),
    ] {
        st.set(JsString::from(k), v, false, ctx)?;
    }
    for k in ["headers", "responseHeaders", "listeners"] {
        st.set(JsString::from(k), JsObject::with_null_proto(), false, ctx)?;
    }
    let data_key = host(ctx).borrow().data_key.clone();
    define_hidden(ctx, &xhr, data_key, st.into());
    for (k, v) in [
        ("readyState", JsValue::from(UNSENT)),
        ("status", 0.into()),
        ("statusText", js_str("")),
        ("responseText", js_str("")),
        ("response", js_str("")),
        ("responseURL", js_str("")),
        ("responseType", js_str("")),
        ("responseXML", JsValue::null()),
        ("timeout", 0.into()),
        ("withCredentials", false.into()),
    ] {
        define_value(ctx, &xhr, k, v);
    }
    let upload = JsObject::with_object_proto(ctx.intrinsics());
    for name in ["addEventListener", "removeEventListener"] {
        define_fn(
            ctx,
            &upload,
            name,
            2,
            NativeFunction::from_fn_ptr(|_, _, _| Ok(JsValue::undefined())),
        );
    }
    define_value(ctx, &xhr, "upload", upload.into());
    Ok(xhr.into())
}

fn open(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (xhr, st) = state(this, ctx)?;
    let method = arg_string(args, 0, ctx)?.to_ascii_uppercase();
    let href = arg_string(args, 1, ctx)?;
    let asynchronous = args.get(2).is_none_or(JsValue::to_boolean);
    if !asynchronous {
        return Err(type_error(
            "synchronous XMLHttpRequest is not supported; use async requests",
        ));
    }
    let url = resolve_url(ctx, &href).ok_or_else(|| type_error("XMLHttpRequest: invalid URL"))?;
    set(&st, "method", js_str(&method), ctx)?;
    set(&st, "url", js_str(url.as_str()), ctx)?;
    set(&st, "id", 0.into(), ctx)?;
    set(&st, "aborted", false.into(), ctx)?;
    set(&st, "headers", JsObject::with_null_proto().into(), ctx)?;
    set_ready_state(ctx, &xhr, &st, OPENED);
    Ok(JsValue::undefined())
}

fn set_request_header(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (_, st) = state(this, ctx)?;
    let name = arg_string(args, 0, ctx)?.to_ascii_lowercase();
    let value = arg_string(args, 1, ctx)?;
    let headers = st
        .get(JsString::from("headers"), ctx)?
        .as_object()
        .ok_or_else(|| type_error("Illegal invocation"))?;
    if headers.own_property_keys(ctx)?.len() >= MAX_HEADERS {
        return Ok(JsValue::undefined());
    }
    let old = get_str(&headers, &name, ctx)?;
    let joined = if old.is_empty() {
        value
    } else {
        format!("{old}, {value}")
    };
    set(&headers, &name, js_str(&joined), ctx)?;
    Ok(JsValue::undefined())
}

fn fail(ctx: &mut Context, xhr: &JsObject, st: &JsObject, ty: &str) {
    let _ = set(xhr, "status", 0.into(), ctx);
    set_ready_state(ctx, xhr, st, DONE);
    fire(ctx, xhr, st, ty);
    fire(ctx, xhr, st, "loadend");
}

fn send(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (xhr, st) = state(this, ctx)?;
    let ready = xhr.get(JsString::from("readyState"), ctx)?.to_number(ctx)?;
    if ready != f64::from(OPENED) || st.get(JsString::from("id"), ctx)?.to_number(ctx)? != 0.0 {
        return Err(type_error("XMLHttpRequest: send() needs a fresh open()"));
    }
    let method = get_str(&st, "method", ctx)?;
    let url = get_str(&st, "url", ctx)?;
    let body = args.get_or_undefined(0);
    let extracted = if body.is_null_or_undefined() || matches!(method.as_str(), "GET" | "HEAD") {
        None
    } else {
        crate::fetch_api::extract_body(body, ctx)?
    };
    let mut headers = Vec::new();
    if let Some(hs) = st.get(JsString::from("headers"), ctx)?.as_object() {
        for k in hs.own_property_keys(ctx)? {
            let v = hs.get(k.clone(), ctx)?;
            headers.push((k.to_string(), to_string(&v, ctx)?));
        }
    }
    let body = extracted.map(|(bytes, ty)| {
        let has_type = headers
            .iter()
            .any(|(k, _): &(String, String)| k.eq_ignore_ascii_case("content-type"));
        if let Some(ty) = ty.filter(|_| !has_type) {
            headers.push(("content-type".to_owned(), ty));
        }
        bytes
    });
    let origin = host(ctx).borrow().location.origin().ascii_serialization();
    let with_credentials = xhr
        .get(JsString::from("withCredentials"), ctx)?
        .to_boolean();
    let id = {
        let h = host(ctx);
        let mut h = h.borrow_mut();
        h.next_fetch += 1;
        let id = h.next_fetch;
        h.fetches.push(FetchRequest {
            id,
            url,
            method,
            body,
            headers,
            origin,
            // XHR is always a CORS request; `withCredentials` sends cookies cross-origin.
            mode: FetchMode::Cors,
            credentials: if with_credentials {
                Credentials::Include
            } else {
                Credentials::SameOrigin
            },
            script: false,
        });
        h.pending_fetches.insert(id, Pending::Xhr(xhr.clone()));
        id
    };
    set(&st, "id", id.into(), ctx)?;
    Ok(JsValue::undefined())
}

fn abort(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (xhr, st) = state(this, ctx)?;
    let id = st.get(JsString::from("id"), ctx)?.to_number(ctx)?;
    if id > 0.0 && !st.get(JsString::from("aborted"), ctx)?.to_boolean() {
        set(&st, "aborted", true.into(), ctx)?;
        host(ctx).borrow_mut().pending_fetches.remove(&(id as u32));
        fail(ctx, &xhr, &st, "abort");
        set(&xhr, "readyState", UNSENT.into(), ctx)?;
    }
    Ok(JsValue::undefined())
}

fn get_response_header(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (_, st) = state(this, ctx)?;
    let name = arg_string(args, 0, ctx)?.to_ascii_lowercase();
    let hs = st
        .get(JsString::from("responseHeaders"), ctx)?
        .as_object()
        .ok_or_else(|| type_error("Illegal invocation"))?;
    let v = hs.get(JsString::from(name.as_str()), ctx)?;
    Ok(if v.is_undefined() { JsValue::null() } else { v })
}

fn get_all_response_headers(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (_, st) = state(this, ctx)?;
    let hs = st
        .get(JsString::from("responseHeaders"), ctx)?
        .as_object()
        .ok_or_else(|| type_error("Illegal invocation"))?;
    let mut out = String::new();
    for k in hs.own_property_keys(ctx)? {
        let v = to_string(&hs.get(k.clone(), ctx)?, ctx)?;
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    Ok(js_str(&out))
}

fn listeners_for(st: &JsObject, ty: &str, ctx: &mut Context) -> JsResult<JsArray> {
    let all = st
        .get(JsString::from("listeners"), ctx)?
        .as_object()
        .ok_or_else(|| type_error("Illegal invocation"))?;
    let v = all.get(JsString::from(ty), ctx)?;
    if let Some(a) = v.as_object().and_then(|o| JsArray::from_object(o).ok()) {
        return Ok(a);
    }
    let a = JsArray::new(ctx)?;
    all.set(JsString::from(ty), a.clone(), false, ctx)?;
    Ok(a)
}

fn add_event_listener(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (_, st) = state(this, ctx)?;
    let ty = arg_string(args, 0, ctx)?;
    let f = args.get_or_undefined(1).clone();
    if !f.is_callable() {
        return Ok(JsValue::undefined());
    }
    let list = listeners_for(&st, &ty, ctx)?;
    let len = list.length(ctx)?;
    for i in 0..len {
        if list.get(i, ctx)?.strict_equals(&f) {
            return Ok(JsValue::undefined());
        }
    }
    list.push(f, ctx)?;
    Ok(JsValue::undefined())
}

fn remove_event_listener(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let (_, st) = state(this, ctx)?;
    let ty = arg_string(args, 0, ctx)?;
    let f = args.get_or_undefined(1).clone();
    let list = listeners_for(&st, &ty, ctx)?;
    let len = list.length(ctx)?;
    let kept: Vec<JsValue> = (0..len)
        .filter_map(|i| list.get(i, ctx).ok())
        .filter(|l| !l.strict_equals(&f))
        .collect();
    let fresh = JsArray::from_iter(kept, ctx);
    let all = st
        .get(JsString::from("listeners"), ctx)?
        .as_object()
        .ok_or_else(|| type_error("Illegal invocation"))?;
    all.set(JsString::from(ty.as_str()), fresh, false, ctx)?;
    Ok(JsValue::undefined())
}

/// Completes a request the embedder performed.
pub(crate) fn finish(ctx: &mut Context, xhr: &JsObject, result: Result<FetchResponse, String>) {
    let data_key = host(ctx).borrow().data_key.clone();
    let Some(st) = xhr.get(data_key, ctx).ok().and_then(|v| v.as_object()) else {
        return;
    };
    if st
        .get(JsString::from("aborted"), ctx)
        .is_ok_and(|v| v.to_boolean())
    {
        return;
    }
    let r = match result {
        Ok(r) => r,
        Err(msg) => {
            log(ctx, format!("warning: XMLHttpRequest failed: {msg}"));
            fail(ctx, xhr, &st, "error");
            return;
        }
    };
    let hs = JsObject::with_null_proto();
    for (k, v) in &r.headers {
        let k = k.to_ascii_lowercase();
        let _ = hs.set(JsString::from(k.as_str()), js_str(v), false, ctx);
    }
    let _ = set(&st, "responseHeaders", hs.into(), ctx);
    let _ = set(xhr, "status", r.status.into(), ctx);
    let _ = set(xhr, "statusText", js_str(status_text(r.status)), ctx);
    let _ = set(xhr, "responseURL", js_str(&r.url), ctx);
    set_ready_state(ctx, xhr, &st, HEADERS_RECEIVED);
    let ty = get_str(xhr, "responseType", ctx).unwrap_or_default();
    let mime = r
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
        .map_or("", |(_, v)| v.as_str());
    let text = decode(&r.body, mime);
    let _ = set(xhr, "responseText", js_str(&text), ctx);
    let response = match ty.as_str() {
        "json" => parse_json(ctx, &text),
        "arraybuffer" => crate::blob::array_buffer(&r.body, ctx).unwrap_or_default(),
        "blob" => crate::blob::new_blob(r.body.clone(), mime, ctx)
            .map_or_else(|_| JsValue::null(), Into::into),
        _ => js_str(&text),
    };
    let _ = set(xhr, "response", response, ctx);
    set_ready_state(ctx, xhr, &st, LOADING);
    set_ready_state(ctx, xhr, &st, DONE);
    fire(ctx, xhr, &st, "load");
    fire(ctx, xhr, &st, "loadend");
}

/// `JSON.parse(text)`, or `null` when it is not JSON (as the standard requires).
fn parse_json(ctx: &mut Context, text: &str) -> JsValue {
    let parse = ctx
        .global_object()
        .get(JsString::from("JSON"), ctx)
        .ok()
        .and_then(|j| j.as_object())
        .and_then(|j| j.get(JsString::from("parse"), ctx).ok());
    parse
        .as_ref()
        .and_then(JsValue::as_callable)
        .and_then(|f| f.call(&JsValue::undefined(), &[js_str(text)], ctx).ok())
        .unwrap_or_else(JsValue::null)
}

fn status_text(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "",
    }
}

type Native = fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>;

/// Installs the `XMLHttpRequest` constructor.
pub(crate) fn install(ctx: &mut Context) {
    let proto = JsObject::with_object_proto(ctx.intrinsics());
    let methods: [(&str, usize, Native); 8] = [
        ("open", 2, open),
        ("setRequestHeader", 2, set_request_header),
        ("send", 0, send),
        ("abort", 0, abort),
        ("getResponseHeader", 1, get_response_header),
        ("getAllResponseHeaders", 0, get_all_response_headers),
        ("addEventListener", 2, add_event_listener),
        ("removeEventListener", 2, remove_event_listener),
    ];
    for (name, len, f) in methods {
        define_fn(ctx, &proto, name, len, NativeFunction::from_fn_ptr(f));
    }
    define_fn(
        ctx,
        &proto,
        "overrideMimeType",
        1,
        NativeFunction::from_fn_ptr(|_, _, _| Ok(JsValue::undefined())),
    );
    let realm = ctx.realm().clone();
    let ctor = FunctionObjectBuilder::new(&realm, NativeFunction::from_fn_ptr(construct))
        .name(JsString::from("XMLHttpRequest"))
        .length(0)
        .constructor(true)
        .build();
    for (name, v) in [
        ("UNSENT", UNSENT),
        ("OPENED", OPENED),
        ("HEADERS_RECEIVED", HEADERS_RECEIVED),
        ("LOADING", LOADING),
        ("DONE", DONE),
    ] {
        define_value(ctx, &proto, name, v.into());
        let _ = ctor.set(JsString::from(name), v, false, ctx);
    }
    let _ = ctor.set(JsString::from("prototype"), proto.clone(), false, ctx);
    let _ = proto.set(JsString::from("constructor"), ctor.clone(), false, ctx);
    let _ = ctx.register_global_property(JsString::from("XMLHttpRequest"), ctor, Attribute::all());
}

/// Text of a response in the charset its `Content-Type` names, else UTF-8.
fn decode(body: &[u8], mime: &str) -> String {
    let encoding = mime
        .split(';')
        .find_map(|p| p.trim().strip_prefix("charset="))
        .and_then(|label| encoding_rs::Encoding::for_label(label.trim_matches('"').as_bytes()))
        .unwrap_or(encoding_rs::UTF_8);
    encoding.decode(body).0.into_owned()
}
