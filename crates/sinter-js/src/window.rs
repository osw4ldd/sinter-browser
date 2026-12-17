//! `window` globals: console, timers, location, navigator, storage, fetch
//! (WebCore `JSDOMWindow`, `DOMTimer`, `Location`, `Storage`, `FetchResponse`).

use std::time::{Duration, Instant};

use boa_engine::object::builtins::{JsArray, JsPromise};
use boa_engine::property::Attribute;
use boa_engine::{Context, JsArgs, JsObject, JsResult, JsString, JsValue, NativeFunction};

use crate::host::{
    Timer, arg_string, arg_string_or_empty, define_accessor, define_fn, define_hidden,
    define_value, host, js_str, log, object_with_proto, protos, resolve_url, to_string, type_error,
};
use crate::{FetchRequest, FetchResponse, events};

fn global_value(ctx: &mut Context, name: &str, v: JsValue) {
    let _ = ctx.register_global_property(
        JsString::from(name),
        v,
        Attribute::WRITABLE | Attribute::CONFIGURABLE,
    );
}

fn global_fn(
    ctx: &mut Context,
    name: &str,
    len: usize,
    f: fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>,
) {
    let global = ctx.global_object();
    define_fn(ctx, &global, name, len, NativeFunction::from_fn_ptr(f));
}

fn format_args(args: &[JsValue], ctx: &mut Context) -> String {
    args.iter()
        .map(|a| match a.as_string() {
            Some(s) => s.to_std_string_escaped(),
            None if a.is_object() && a.as_callable().is_none() => {
                // Plain objects: JSON when possible, like browser consoles' collapsed view.
                json_stringify(a, ctx).unwrap_or_else(|| a.display().to_string())
            }
            None => a.display().to_string(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn json_stringify(v: &JsValue, ctx: &mut Context) -> Option<String> {
    let json = ctx.global_object().get(JsString::from("JSON"), ctx).ok()?;
    let f = json
        .as_object()?
        .get(JsString::from("stringify"), ctx)
        .ok()?;
    let out = f
        .as_callable()?
        .call(&json, std::slice::from_ref(v), ctx)
        .ok()?;
    out.as_string().map(|s| s.to_std_string_escaped())
}

fn install_console(ctx: &mut Context) {
    let console = JsObject::with_object_proto(ctx.intrinsics());
    for (name, level) in [
        ("log", ""),
        ("info", ""),
        ("debug", ""),
        ("warn", "warning: "),
        ("error", "error: "),
        ("trace", ""),
    ] {
        let f = NativeFunction::from_copy_closure(move |_, args, ctx| {
            let line = format!("{level}{}", format_args(args, ctx));
            log(ctx, line);
            Ok(JsValue::undefined())
        });
        define_fn(ctx, &console, name, 0, f);
    }
    for name in [
        "group", "groupEnd", "time", "timeEnd", "table", "assert", "count",
    ] {
        define_fn(
            ctx,
            &console,
            name,
            0,
            NativeFunction::from_fn_ptr(|_, _, _| Ok(JsValue::undefined())),
        );
    }
    global_value(ctx, "console", console.into());
}

// ---------------------------------------------------------------------------
// Timers (HTML §8.6)
// ---------------------------------------------------------------------------

fn add_timer(ctx: &mut Context, args: &[JsValue], repeat: bool, min_ms: f64) -> JsResult<JsValue> {
    let callback = args.get_or_undefined(0).clone();
    let delay = args.get_or_undefined(1).to_number(ctx)?;
    let delay = if delay.is_finite() {
        delay.max(min_ms)
    } else {
        min_ms
    };
    let dur = Duration::from_secs_f64(delay / 1000.0);
    let h = host(ctx);
    let mut h = h.borrow_mut();
    h.next_timer += 1;
    let id = h.next_timer;
    h.timers.insert(
        id,
        Timer {
            due: Instant::now() + dur,
            every: repeat.then_some(dur.max(Duration::from_millis(4))),
            callback,
            args: args.iter().skip(2).cloned().collect(),
        },
    );
    Ok(id.into())
}

fn install_timers(ctx: &mut Context) {
    global_fn(ctx, "setTimeout", 1, |_, args, ctx| {
        add_timer(ctx, args, false, 0.0)
    });
    global_fn(ctx, "setInterval", 1, |_, args, ctx| {
        add_timer(ctx, args, true, 4.0)
    });
    global_fn(ctx, "requestAnimationFrame", 1, |_, args, ctx| {
        add_timer(
            ctx,
            &[args.get_or_undefined(0).clone(), 16.into()],
            false,
            16.0,
        )
    });
    global_fn(ctx, "requestIdleCallback", 1, |_, args, ctx| {
        add_timer(
            ctx,
            &[args.get_or_undefined(0).clone(), 50.into()],
            false,
            50.0,
        )
    });
    fn clear(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
        let id = args.get_or_undefined(0).to_u32(ctx)?;
        host(ctx).borrow_mut().timers.remove(&id);
        Ok(JsValue::undefined())
    }
    for name in [
        "clearTimeout",
        "clearInterval",
        "cancelAnimationFrame",
        "cancelIdleCallback",
    ] {
        global_fn(ctx, name, 1, clear);
    }
    global_fn(ctx, "queueMicrotask", 1, |_, args, ctx| {
        let cb = args.get_or_undefined(0).clone();
        let Some(f) = cb.as_callable() else {
            return Err(type_error("queueMicrotask needs a function"));
        };
        let f = boa_engine::object::builtins::JsFunction::from_object(f)
            .ok_or_else(|| type_error("queueMicrotask needs a function"))?;
        let p = JsPromise::resolve(JsValue::undefined(), ctx)?;
        let _ = p.then(Some(f), None, ctx);
        Ok(JsValue::undefined())
    });
}

/// Runs the timer `id` (already removed or rescheduled by the caller).
pub(crate) fn fire_timer(ctx: &mut Context, callback: &JsValue, args: &[JsValue]) {
    let global: JsValue = ctx.global_object().into();
    if callback.as_callable().is_some() {
        crate::host::call_reporting(ctx, callback, &global, args);
    } else if let Some(code) = callback.as_string() {
        let code = code.to_std_string_escaped();
        if let Err(e) = ctx.eval(boa_engine::Source::from_bytes(code.as_bytes())) {
            crate::host::report(ctx, &e);
        }
    }
}

// ---------------------------------------------------------------------------
// location, navigator, history, storage
// ---------------------------------------------------------------------------

type UrlPart = fn(&url::Url) -> String;

fn navigate(ctx: &mut Context, href: &str) -> JsResult<()> {
    let url = resolve_url(ctx, href).ok_or_else(|| type_error("invalid URL"))?;
    if matches!(url.scheme(), "javascript") {
        return Ok(());
    }
    host(ctx).borrow_mut().navigation = Some(url.to_string());
    Ok(())
}

fn install_location(ctx: &mut Context) {
    let loc = JsObject::with_object_proto(ctx.intrinsics());
    let parts: [(&str, UrlPart); 9] = [
        ("protocol", |u| format!("{}:", u.scheme())),
        ("host", |u| match u.port() {
            Some(p) => format!("{}:{p}", u.host_str().unwrap_or("")),
            None => u.host_str().unwrap_or("").to_owned(),
        }),
        ("hostname", |u| u.host_str().unwrap_or("").to_owned()),
        ("port", |u| {
            u.port().map(|p| p.to_string()).unwrap_or_default()
        }),
        ("pathname", |u| u.path().to_owned()),
        ("search", |u| {
            u.query().map(|q| format!("?{q}")).unwrap_or_default()
        }),
        ("hash", |u| {
            u.fragment().map(|f| format!("#{f}")).unwrap_or_default()
        }),
        ("origin", |u| u.origin().ascii_serialization()),
        ("href", |u| u.to_string()),
    ];
    for (name, part) in parts {
        let get = NativeFunction::from_copy_closure(move |_, _, ctx| {
            Ok(js_str(&part(&host(ctx).borrow().location)))
        });
        let set = (name == "href").then(|| {
            NativeFunction::from_fn_ptr(|_, args, ctx| {
                let s = arg_string(args, 0, ctx)?;
                navigate(ctx, &s)?;
                Ok(JsValue::undefined())
            })
        });
        define_accessor(ctx, &loc, name, get, set);
    }
    for name in ["assign", "replace"] {
        define_fn(
            ctx,
            &loc,
            name,
            1,
            NativeFunction::from_fn_ptr(|_, args, ctx| {
                let s = arg_string(args, 0, ctx)?;
                navigate(ctx, &s)?;
                Ok(JsValue::undefined())
            }),
        );
    }
    define_fn(
        ctx,
        &loc,
        "reload",
        0,
        NativeFunction::from_fn_ptr(|_, _, ctx| {
            let here = host(ctx).borrow().location.to_string();
            host(ctx).borrow_mut().navigation = Some(here);
            Ok(JsValue::undefined())
        }),
    );
    define_fn(
        ctx,
        &loc,
        "toString",
        0,
        NativeFunction::from_fn_ptr(|_, _, ctx| Ok(js_str(host(ctx).borrow().location.as_str()))),
    );
    host(ctx).borrow_mut().location_object = Some(loc.clone());
    // `window.location = url` navigates.
    let global = ctx.global_object();
    define_accessor(
        ctx,
        &global,
        "location",
        NativeFunction::from_fn_ptr(|_, _, ctx| {
            Ok(host(ctx)
                .borrow()
                .location_object
                .clone()
                .map_or(JsValue::undefined(), Into::into))
        }),
        Some(NativeFunction::from_fn_ptr(|_, args, ctx| {
            let s = arg_string(args, 0, ctx)?;
            navigate(ctx, &s)?;
            Ok(JsValue::undefined())
        })),
    );
}

fn install_navigator(ctx: &mut Context) {
    let nav = JsObject::with_object_proto(ctx.intrinsics());
    let ua = host(ctx).borrow().user_agent.clone();
    define_value(ctx, &nav, "userAgent", js_str(&ua));
    define_value(ctx, &nav, "appName", js_str("Netscape"));
    define_value(
        ctx,
        &nav,
        "appVersion",
        js_str(ua.trim_start_matches("Mozilla/")),
    );
    define_value(ctx, &nav, "platform", js_str("Win32"));
    define_value(ctx, &nav, "vendor", js_str(""));
    define_value(ctx, &nav, "language", js_str("en-US"));
    let langs = JsArray::from_iter([js_str("en-US"), js_str("en")], ctx);
    define_value(ctx, &nav, "languages", langs.into());
    define_value(ctx, &nav, "onLine", true.into());
    define_value(ctx, &nav, "cookieEnabled", false.into());
    define_value(ctx, &nav, "hardwareConcurrency", 4.into());
    define_value(ctx, &nav, "maxTouchPoints", 0.into());
    define_value(ctx, &nav, "webdriver", false.into());
    global_value(ctx, "navigator", nav.into());

    let history = JsObject::with_object_proto(ctx.intrinsics());
    define_value(ctx, &history, "length", 1.into());
    define_value(ctx, &history, "state", JsValue::null());
    for name in ["pushState", "replaceState", "back", "forward", "go"] {
        define_fn(
            ctx,
            &history,
            name,
            0,
            NativeFunction::from_fn_ptr(|_, _, _| Ok(JsValue::undefined())),
        );
    }
    global_value(ctx, "history", history.into());
}

fn storage_of(h: &mut crate::host::Host, local: bool) -> &mut Vec<(String, String)> {
    if local {
        &mut h.local_storage
    } else {
        &mut h.session_storage
    }
}

fn install_storage(ctx: &mut Context) {
    for (name, local) in [("localStorage", true), ("sessionStorage", false)] {
        let st = JsObject::with_object_proto(ctx.intrinsics());
        define_fn(
            ctx,
            &st,
            "getItem",
            1,
            NativeFunction::from_copy_closure(move |_, args, ctx| {
                let k = arg_string(args, 0, ctx)?;
                let h = host(ctx);
                let mut h = h.borrow_mut();
                Ok(storage_of(&mut h, local)
                    .iter()
                    .find(|(key, _)| *key == k)
                    .map_or(JsValue::null(), |(_, v)| js_str(v)))
            }),
        );
        define_fn(
            ctx,
            &st,
            "setItem",
            2,
            NativeFunction::from_copy_closure(move |_, args, ctx| {
                let (k, v) = (arg_string(args, 0, ctx)?, arg_string(args, 1, ctx)?);
                let h = host(ctx);
                let mut h = h.borrow_mut();
                let s = storage_of(&mut h, local);
                match s.iter_mut().find(|(key, _)| *key == k) {
                    Some(e) => e.1 = v,
                    None => s.push((k, v)),
                }
                Ok(JsValue::undefined())
            }),
        );
        define_fn(
            ctx,
            &st,
            "removeItem",
            1,
            NativeFunction::from_copy_closure(move |_, args, ctx| {
                let k = arg_string(args, 0, ctx)?;
                storage_of(&mut host(ctx).borrow_mut(), local).retain(|(key, _)| *key != k);
                Ok(JsValue::undefined())
            }),
        );
        define_fn(
            ctx,
            &st,
            "clear",
            0,
            NativeFunction::from_copy_closure(move |_, _, ctx| {
                storage_of(&mut host(ctx).borrow_mut(), local).clear();
                Ok(JsValue::undefined())
            }),
        );
        define_fn(
            ctx,
            &st,
            "key",
            1,
            NativeFunction::from_copy_closure(move |_, args, ctx| {
                let i = args.get_or_undefined(0).to_u32(ctx)? as usize;
                let h = host(ctx);
                let mut h = h.borrow_mut();
                Ok(storage_of(&mut h, local)
                    .get(i)
                    .map_or(JsValue::null(), |(k, _)| js_str(k)))
            }),
        );
        define_accessor(
            ctx,
            &st,
            "length",
            NativeFunction::from_copy_closure(move |_, _, ctx| {
                Ok((storage_of(&mut host(ctx).borrow_mut(), local).len() as u32).into())
            }),
            None,
        );
        global_value(ctx, name, st.into());
    }
}

// ---------------------------------------------------------------------------
// fetch (same-origin only until CORS is implemented)
// ---------------------------------------------------------------------------

fn fetch(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let input = args.get_or_undefined(0);
    let href = match input.as_object() {
        Some(o) if o.has_property(JsString::from("url"), ctx)? => {
            to_string(&o.get(JsString::from("url"), ctx)?, ctx)?
        }
        _ => to_string(input, ctx)?,
    };
    let (mut method, mut body, mut headers) = ("GET".to_owned(), None, Vec::new());
    if let Some(init) = args.get_or_undefined(1).as_object() {
        let m = init.get(JsString::from("method"), ctx)?;
        if !m.is_undefined() {
            method = to_string(&m, ctx)?.to_ascii_uppercase();
        }
        let b = init.get(JsString::from("body"), ctx)?;
        if !b.is_null_or_undefined() {
            body = Some(to_string(&b, ctx)?);
        }
        if let Some(hs) = init.get(JsString::from("headers"), ctx)?.as_object() {
            for key in hs.own_property_keys(ctx)? {
                let v = hs.get(key.clone(), ctx)?;
                headers.push((key.to_string(), to_string(&v, ctx)?));
            }
        }
    }
    let (promise, resolvers) = JsPromise::new_pending(ctx);
    let url = resolve_url(ctx, &href);
    let here = host(ctx).borrow().location.origin();
    let Some(url) = url else {
        let err = type_error("fetch: invalid URL").into_opaque(ctx)?;
        resolvers.reject.call(&JsValue::undefined(), &[err], ctx)?;
        return Ok(promise.into());
    };
    if url.origin() != here {
        // Without CORS, a cross-origin read with the user's cookies would leak data.
        let err = type_error("fetch: cross-origin requests are not supported yet (no CORS)")
            .into_opaque(ctx)?;
        resolvers.reject.call(&JsValue::undefined(), &[err], ctx)?;
        return Ok(promise.into());
    }
    let h = host(ctx);
    let mut h = h.borrow_mut();
    h.next_fetch += 1;
    let id = h.next_fetch;
    h.fetches.push(FetchRequest {
        id,
        url: url.to_string(),
        method,
        body,
        headers,
    });
    h.pending_fetches.insert(
        id,
        crate::host::Pending::Promise(resolvers.resolve, resolvers.reject),
    );
    Ok(promise.into())
}

pub(crate) fn response_proto(ctx: &mut Context) -> JsObject {
    let p = JsObject::with_object_proto(ctx.intrinsics());
    fn body(this: &JsValue, ctx: &mut Context) -> JsResult<String> {
        let key = host(ctx).borrow().data_key.clone();
        let o = this
            .as_object()
            .ok_or_else(|| type_error("Illegal invocation"))?;
        to_string(&o.get(key, ctx)?, ctx)
    }
    define_fn(
        ctx,
        &p,
        "text",
        0,
        NativeFunction::from_fn_ptr(|this, _, ctx| {
            let b = body(this, ctx)?;
            Ok(JsPromise::resolve(js_str(&b), ctx)?.into())
        }),
    );
    define_fn(
        ctx,
        &p,
        "json",
        0,
        NativeFunction::from_fn_ptr(|this, _, ctx| {
            let b = body(this, ctx)?;
            let json = ctx.global_object().get(JsString::from("JSON"), ctx)?;
            let parse = json
                .as_object()
                .ok_or_else(|| type_error("JSON missing"))?
                .get(JsString::from("parse"), ctx)?;
            let parsed = parse
                .as_callable()
                .ok_or_else(|| type_error("JSON.parse missing"))?
                .call(&json, &[js_str(&b)], ctx);
            Ok(match parsed {
                Ok(v) => JsPromise::resolve(v, ctx)?.into(),
                Err(e) => {
                    let e = e.into_opaque(ctx)?;
                    JsPromise::reject(boa_engine::JsError::from_opaque(e), ctx)?.into()
                }
            })
        }),
    );
    p
}

pub(crate) fn headers_proto(ctx: &mut Context) -> JsObject {
    let p = JsObject::with_object_proto(ctx.intrinsics());
    fn lookup(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
        let name = arg_string(args, 0, ctx)?.to_ascii_lowercase();
        let key = host(ctx).borrow().data_key.clone();
        let o = this
            .as_object()
            .ok_or_else(|| type_error("Illegal invocation"))?;
        let map = o.get(key, ctx)?;
        let v = map
            .as_object()
            .map(|m| m.get(JsString::from(name.as_str()), ctx))
            .transpose()?
            .unwrap_or_default();
        Ok(if v.is_undefined() { JsValue::null() } else { v })
    }
    define_fn(ctx, &p, "get", 1, NativeFunction::from_fn_ptr(lookup));
    define_fn(
        ctx,
        &p,
        "has",
        1,
        NativeFunction::from_fn_ptr(|this, args, ctx| {
            Ok((!lookup(this, args, ctx)?.is_null()).into())
        }),
    );
    p
}

/// Builds a `Response` for a finished fetch.
pub(crate) fn make_response(ctx: &mut Context, r: &FetchResponse) -> JsResult<JsObject> {
    let pr = protos(ctx);
    let key = host(ctx).borrow().data_key.clone();
    let resp = object_with_proto(ctx, &pr.response);
    define_value(ctx, &resp, "status", r.status.into());
    define_value(ctx, &resp, "ok", (200..300).contains(&r.status).into());
    define_value(ctx, &resp, "statusText", js_str(""));
    define_value(ctx, &resp, "url", js_str(&r.url));
    define_value(ctx, &resp, "redirected", false.into());
    define_hidden(ctx, &resp, key.clone(), js_str(&r.body));
    let headers = object_with_proto(ctx, &pr.headers);
    let map = JsObject::with_null_proto();
    for (k, v) in &r.headers {
        map.set(
            JsString::from(k.to_ascii_lowercase().as_str()),
            js_str(v),
            false,
            ctx,
        )?;
    }
    define_hidden(ctx, &headers, key, map.into());
    define_value(ctx, &resp, "headers", headers.into());
    Ok(resp)
}

// ---------------------------------------------------------------------------
// Everything else
// ---------------------------------------------------------------------------

fn install_misc(ctx: &mut Context) {
    let global = ctx.global_object();
    for name in ["window", "self", "top", "parent", "frames"] {
        global_value(ctx, name, global.clone().into());
    }
    global_fn(ctx, "alert", 1, |_, args, ctx| {
        let s = arg_string_or_empty(args, 0, ctx)?;
        log(ctx, format!("alert: {s}"));
        Ok(JsValue::undefined())
    });
    global_fn(ctx, "confirm", 1, |_, args, ctx| {
        let s = arg_string_or_empty(args, 0, ctx)?;
        log(ctx, format!("confirm (answered no): {s}"));
        Ok(false.into())
    });
    global_fn(ctx, "prompt", 1, |_, args, ctx| {
        let s = arg_string_or_empty(args, 0, ctx)?;
        log(ctx, format!("prompt (cancelled): {s}"));
        Ok(JsValue::null())
    });
    global_fn(ctx, "fetch", 1, fetch);
    global_fn(ctx, "addEventListener", 2, events::add_event_listener);
    global_fn(ctx, "removeEventListener", 2, events::remove_event_listener);
    global_fn(ctx, "dispatchEvent", 1, events::dispatch_event_fn);
    events::define_handler_props(ctx, &global);
    crate::geometry::install_window(ctx, &global);
    for name in ["focus", "blur", "print", "postMessage"] {
        define_fn(
            ctx,
            &global,
            name,
            0,
            NativeFunction::from_fn_ptr(|_, _, _| Ok(JsValue::undefined())),
        );
    }
    for (name, get) in [
        (
            "innerWidth",
            (|ctx: &mut Context| f64::from(host(ctx).borrow().viewport.0))
                as fn(&mut Context) -> f64,
        ),
        ("innerHeight", |ctx| {
            f64::from(host(ctx).borrow().viewport.1)
        }),
        ("outerWidth", |ctx| f64::from(host(ctx).borrow().viewport.0)),
        ("outerHeight", |ctx| {
            f64::from(host(ctx).borrow().viewport.1)
        }),
    ] {
        define_accessor(
            ctx,
            &global,
            name,
            NativeFunction::from_copy_closure(move |_, _, ctx| Ok(get(ctx).into())),
            None,
        );
    }
    global_value(ctx, "devicePixelRatio", 1.into());
    global_value(ctx, "isSecureContext", true.into());
    global_value(
        ctx,
        "origin",
        js_str(&host(ctx).borrow().location.origin().ascii_serialization()),
    );

    let perf = JsObject::with_object_proto(ctx.intrinsics());
    define_fn(
        ctx,
        &perf,
        "now",
        0,
        NativeFunction::from_fn_ptr(|_, _, ctx| {
            Ok((host(ctx).borrow().started.elapsed().as_secs_f64() * 1000.0).into())
        }),
    );
    for name in ["mark", "measure"] {
        define_fn(
            ctx,
            &perf,
            name,
            0,
            NativeFunction::from_fn_ptr(|_, _, _| Ok(JsValue::undefined())),
        );
    }
    global_value(ctx, "performance", perf.into());

    global_fn(ctx, "matchMedia", 1, crate::media::match_media);
    // Inline styles only (no computed values reach scripts yet).
    global_fn(ctx, "getComputedStyle", 1, |_, args, ctx| {
        let el = args.get_or_undefined(0);
        let o = el
            .as_object()
            .ok_or_else(|| type_error("getComputedStyle needs an Element"))?;
        o.get(JsString::from("style"), ctx)
    });
}

/// Installs every window global. Prototypes must already be in the host.
pub(crate) fn install(ctx: &mut Context) {
    install_console(ctx);
    install_timers(ctx);
    install_location(ctx);
    install_navigator(ctx);
    install_storage(ctx);
    install_misc(ctx);
    let doc = crate::host::wrap(ctx, sinter_dom::NodeId::ROOT);
    global_value(ctx, "document", doc);
    events::install_constructors(ctx);
    crate::xhr::install(ctx);
    crate::dom::install_interface_objects(ctx);
}
