//! `window` globals: console, timers, location, navigator, storage, fetch
//! (WebCore `JSDOMWindow`, `DOMTimer`, `Location`, `Storage`, `FetchResponse`).

use std::time::{Duration, Instant};

use boa_engine::object::builtins::{JsArray, JsPromise};
use boa_engine::property::Attribute;
use boa_engine::{Context, JsArgs, JsObject, JsResult, JsString, JsValue, NativeFunction};

use crate::events;
use crate::host::{
    Idle, Timer, arg_string, arg_string_or_empty, define_accessor, define_fn, define_value, host,
    js_str, log, resolve_url, type_error,
};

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
            // Errors print as `Name: message` and their stack, as consoles do.
            None if a
                .as_object()
                .is_some_and(|o| o.is::<boa_engine::builtins::error::Error>()) =>
            {
                let o = a.as_object().expect("checked");
                let text = |k: &str, ctx: &mut Context| {
                    o.get(JsString::from(k), ctx)
                        .ok()
                        .filter(|v| !v.is_undefined())
                        .and_then(|v| v.to_string(ctx).ok())
                        .map(|s| s.to_std_string_escaped())
                        .unwrap_or_default()
                };
                let head = format!("{}: {}", text("name", ctx), text("message", ctx));
                match text("stack", ctx) {
                    s if s.is_empty() => head,
                    s if s.starts_with(&head) => s,
                    s => format!("{head}\n{s}"),
                }
            }
            None if a.is_object() && a.as_callable().is_none() => {
                // Plain objects: JSON when possible, like browser consoles' collapsed view;
                // objects without enumerable data show their class and property names.
                match json_stringify(a, ctx) {
                    Some(j) if j == "{}" => describe(a, ctx),
                    Some(j) => j,
                    None => a.display().to_string(),
                }
            }
            None => a.display().to_string(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// `Class {a, b}` for an object whose JSON is empty (events, class instances).
fn describe(v: &JsValue, ctx: &mut Context) -> String {
    let Some(o) = v.as_object() else {
        return v.display().to_string();
    };
    let class = o
        .get(JsString::from("constructor"), ctx)
        .ok()
        .and_then(|c| c.as_object())
        .and_then(|c| c.get(JsString::from("name"), ctx).ok())
        .and_then(|n| n.as_string().map(|s| s.to_std_string_escaped()))
        .unwrap_or_else(|| "Object".to_owned());
    let keys = o
        .own_property_keys(ctx)
        .map(|ks| {
            ks.iter()
                .map(|k| k.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    let msg = o
        .get(JsString::from("message"), ctx)
        .ok()
        .and_then(|m| m.as_string().map(|s| s.to_std_string_escaped()));
    match msg {
        Some(m) => format!("{class} {{{keys}}}: {m}"),
        None => format!("{class} {{{keys}}}"),
    }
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

/// Timers in a chain of `setTimeout` that may have no delay (HTML §8.6).
const MAX_FAST_NESTING: u8 = 5;

fn add_timer(ctx: &mut Context, args: &[JsValue], repeat: bool, min_ms: f64) -> JsResult<JsValue> {
    let callback = args.get_or_undefined(0).clone();
    let delay = args.get_or_undefined(1).to_number(ctx)?;
    let delay = if delay.is_finite() {
        delay.max(min_ms)
    } else {
        min_ms
    };
    let h = host(ctx);
    let mut h = h.borrow_mut();
    let nesting = h.timer_nesting.saturating_add(1);
    // Scripts that poll with `setTimeout(f, 0)` would otherwise keep a core busy.
    let delay = if nesting > MAX_FAST_NESTING {
        delay.max(4.0)
    } else {
        delay
    };
    let dur = Duration::from_secs_f64(delay / 1000.0);
    h.next_timer += 1;
    let id = h.next_timer;
    h.timers.insert(
        id,
        Timer {
            due: Instant::now() + dur,
            every: repeat.then_some(dur.max(Duration::from_millis(4))),
            callback,
            args: args.iter().skip(2).cloned().collect(),
            nesting,
            idle: None,
        },
    );
    Ok(id.into())
}

/// How long an idle period lasts at most (Cooperative Scheduling, §5.1).
const IDLE_PERIOD: Duration = Duration::from_millis(50);

/// `requestIdleCallback()`: runs when no timer is due, or once the `timeout` option
/// has passed. A callback that asks again from inside one waits for the next period.
fn add_idle_callback(ctx: &mut Context, args: &[JsValue]) -> JsResult<JsValue> {
    let callback = args.get_or_undefined(0).clone();
    if callback.as_callable().is_none() {
        return Err(type_error("requestIdleCallback needs a function"));
    }
    let timeout = match args.get_or_undefined(1).as_object() {
        Some(options) => options
            .get(boa_engine::js_string!("timeout"), ctx)?
            .to_number(ctx)?,
        None => 0.0,
    };
    let now = Instant::now();
    let timeout = (timeout > 0.0 && timeout.is_finite())
        .then(|| now + Duration::from_secs_f64((timeout / 1000.0).min(86_400.0)));
    let h = host(ctx);
    let mut h = h.borrow_mut();
    let next_period = if h.in_idle_callback {
        now + IDLE_PERIOD
    } else {
        now
    };
    h.next_timer += 1;
    let id = h.next_timer;
    h.timers.insert(
        id,
        Timer {
            due: timeout.map_or(next_period, |t| t.min(next_period)),
            every: None,
            callback,
            args: Vec::new(),
            nesting: 0,
            idle: Some(Idle { timeout }),
        },
    );
    Ok(id.into())
}

/// The `IdleDeadline` passed to an idle callback that starts now.
pub(crate) fn idle_deadline(ctx: &mut Context, idle: Idle) -> JsValue {
    let now = Instant::now();
    let timed_out = idle.timeout.is_some_and(|t| t <= now);
    let end = if timed_out {
        now
    } else {
        let h = host(ctx);
        let h = h.borrow();
        let timer = h.timers.values().filter(|t| t.idle.is_none());
        let next = timer.map(|t| t.due).min();
        next.map_or(now + IDLE_PERIOD, |t| t.min(now + IDLE_PERIOD))
    };
    let remaining = NativeFunction::from_copy_closure(move |_, _, _| {
        let left = end.saturating_duration_since(Instant::now());
        Ok((left.as_secs_f64() * 1000.0).into())
    });
    boa_engine::object::ObjectInitializer::new(ctx)
        .function(remaining, boa_engine::js_string!("timeRemaining"), 0)
        .property(
            boa_engine::js_string!("didTimeout"),
            timed_out,
            boa_engine::property::Attribute::all(),
        )
        .build()
        .into()
}

/// Queues `callback` as a task (a zero-delay timer), as `postMessage` does.
pub(crate) fn queue_task(ctx: &mut Context, callback: JsValue) {
    let h = host(ctx);
    let nesting = std::mem::take(&mut h.borrow_mut().timer_nesting);
    let _ = add_timer(ctx, &[callback, 0.into()], false, 0.0);
    h.borrow_mut().timer_nesting = nesting;
}

fn install_timers(ctx: &mut Context) {
    global_fn(ctx, "setTimeout", 1, |_, args, ctx| {
        add_timer(ctx, args, false, 0.0)
    });
    global_fn(ctx, "setInterval", 1, |_, args, ctx| {
        add_timer(ctx, args, true, 4.0)
    });
    global_fn(ctx, "requestAnimationFrame", 1, |_, args, ctx| {
        let callback = args.get_or_undefined(0).clone();
        if !callback.is_callable() {
            return Err(type_error("requestAnimationFrame needs a function"));
        }
        // It gets the time of its frame, on the clock of `performance.now()`.
        let frame = NativeFunction::from_copy_closure_with_captures(
            |this, _, callback: &JsValue, ctx| {
                let time = crate::perf::now(ctx);
                crate::host::call_reporting(ctx, callback, this, &[time.into()]);
                Ok(JsValue::undefined())
            },
            callback,
        )
        .to_js_function(ctx.realm());
        add_timer(ctx, &[frame.into(), 16.into()], false, 16.0)
    });
    global_fn(ctx, "requestIdleCallback", 1, |_, args, ctx| {
        add_idle_callback(ctx, args)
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

    let history = crate::history::object(ctx);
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

    let perf = crate::perf::object(ctx);
    global_value(ctx, "performance", perf.into());

    let css = JsObject::with_object_proto(ctx.intrinsics());
    let supports = NativeFunction::from_fn_ptr(|_, args, ctx| {
        let first = arg_string(args, 0, ctx)?;
        Ok(match args.get(1) {
            Some(_) => {
                let value = arg_string(args, 1, ctx)?;
                sinter_style::supports::declaration(&first, &value)
            }
            None => sinter_style::supports::condition(&first),
        }
        .into())
    });
    crate::host::define_fn(ctx, &css, "supports", 2, supports);
    let escape = NativeFunction::from_fn_ptr(|_, args, ctx| {
        let s = arg_string(args, 0, ctx)?;
        Ok(js_str(&escape_ident(&s)))
    });
    crate::host::define_fn(ctx, &css, "escape", 1, escape);
    global_value(ctx, "CSS", css.into());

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

/// `CSS.escape` (CSSOM "serialize an identifier").
fn escape_ident(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for (i, c) in s.chars().enumerate() {
        let leading_digit = c.is_ascii_digit() && (i == 0 || i == 1 && s.starts_with('-'));
        match c {
            '\0' => out.push('\u{FFFD}'),
            '\u{1}'..='\u{1F}' | '\u{7F}' => out += &format!("\\{:x} ", c as u32),
            c if leading_digit => out += &format!("\\{:x} ", c as u32),
            '-' if s.len() == 1 => out += "\\-",
            c if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') || !c.is_ascii() => {
                out.push(c);
            }
            c => {
                out.push('\\');
                out.push(c);
            }
        }
    }
    out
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
}
