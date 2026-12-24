//! `performance`: `now`, `timeOrigin` and User Timing (`mark`, `measure`,
//! `getEntries*`, `clearMarks`/`clearMeasures`) and `timing`. No resource, navigation or
//! paint entries are recorded.

use boa_engine::object::builtins::JsArray;
use boa_engine::{Context, JsArgs, JsObject, JsResult, JsString, JsValue, NativeFunction};

use crate::host::{define_fn, define_value, host, js_str};
use crate::webapi::dom_exception;

/// A User Timing entry.
#[derive(Debug, Clone)]
pub(crate) struct Entry {
    name: String,
    mark: bool,
    start: f64,
    duration: f64,
    detail: JsValue,
}

/// Milliseconds since the page started (`performance.now()`).
pub(crate) fn now(ctx: &Context) -> f64 {
    host(ctx).borrow().started.elapsed().as_secs_f64() * 1000.0
}

fn entry_object(ctx: &mut Context, e: &Entry) -> JsResult<JsValue> {
    let o = JsObject::with_object_proto(ctx.intrinsics());
    o.set(JsString::from("name"), js_str(&e.name), false, ctx)?;
    let ty = if e.mark { "mark" } else { "measure" };
    o.set(JsString::from("entryType"), js_str(ty), false, ctx)?;
    o.set(JsString::from("startTime"), e.start, false, ctx)?;
    o.set(JsString::from("duration"), e.duration, false, ctx)?;
    o.set(JsString::from("detail"), e.detail.clone(), false, ctx)?;
    Ok(o.into())
}

fn list(ctx: &mut Context, filter: impl Fn(&Entry) -> bool) -> JsResult<JsValue> {
    let mut entries: Vec<Entry> = host(ctx)
        .borrow()
        .perf_entries
        .iter()
        .filter(|e| filter(e))
        .cloned()
        .collect();
    entries.sort_by(|a, b| a.start.total_cmp(&b.start));
    let out = JsArray::new(ctx)?;
    for e in &entries {
        let v = entry_object(ctx, e)?;
        out.push(v, ctx)?;
    }
    Ok(out.into())
}

fn type_matches(e: &Entry, ty: &str) -> bool {
    match ty {
        "mark" => e.mark,
        "measure" => !e.mark,
        _ => false,
    }
}

const LEGACY_TIMING: &[&str] = &[
    "navigationStart",
    "unloadEventStart",
    "unloadEventEnd",
    "redirectStart",
    "redirectEnd",
    "fetchStart",
    "domainLookupStart",
    "domainLookupEnd",
    "connectStart",
    "connectEnd",
    "secureConnectionStart",
    "requestStart",
    "responseStart",
    "responseEnd",
    "domLoading",
    "domInteractive",
    "domContentLoadedEventStart",
    "domContentLoadedEventEnd",
    "domComplete",
    "loadEventStart",
    "loadEventEnd",
];

/// A mark name or a time stamp, as `measure` takes them.
fn time_of(ctx: &mut Context, v: &JsValue) -> JsResult<f64> {
    if v.is_number() {
        return Ok(v.as_number().unwrap_or(0.0));
    }
    let name = v.to_string(ctx)?.to_std_string_lossy();
    let found = host(ctx)
        .borrow()
        .perf_entries
        .iter()
        .rev()
        .find(|e| e.mark && e.name == name)
        .map(|e| e.start);
    // Legacy `PerformanceTiming` names (User Timing §3.1.2): all page-load
    // milestones are taken as the time origin.
    if found.is_none() && LEGACY_TIMING.contains(&name.as_str()) {
        return Ok(0.0);
    }
    found.ok_or_else(|| {
        dom_exception(
            ctx,
            &format!("The mark '{name}' does not exist."),
            "SyntaxError",
        )
    })
}

fn get(ctx: &mut Context, o: &JsValue, key: &str) -> JsResult<JsValue> {
    match o.as_object() {
        Some(o) => o.get(JsString::from(key), ctx),
        None => Ok(JsValue::undefined()),
    }
}

fn mark(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let name = args
        .get_or_undefined(0)
        .to_string(ctx)?
        .to_std_string_lossy();
    let opts = args.get_or_undefined(1).clone();
    let start = get(ctx, &opts, "startTime")?;
    let start = if start.is_undefined() {
        now(ctx)
    } else {
        start.to_number(ctx)?
    };
    let detail = get(ctx, &opts, "detail")?;
    let detail = if detail.is_undefined() {
        JsValue::null()
    } else {
        crate::platform::clone_value(&detail, ctx)?
    };
    let e = Entry {
        name,
        mark: true,
        start,
        duration: 0.0,
        detail,
    };
    host(ctx).borrow_mut().perf_entries.push(e.clone());
    entry_object(ctx, &e)
}

fn measure(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let name = args
        .get_or_undefined(0)
        .to_string(ctx)?
        .to_std_string_lossy();
    let second = args.get_or_undefined(1).clone();
    let (start, end, detail) = if second.is_object() {
        let s = get(ctx, &second, "start")?;
        let e = get(ctx, &second, "end")?;
        let d = get(ctx, &second, "duration")?;
        let detail = get(ctx, &second, "detail")?;
        let start = if s.is_undefined() {
            None
        } else {
            Some(time_of(ctx, &s)?)
        };
        let end = if e.is_undefined() {
            None
        } else {
            Some(time_of(ctx, &e)?)
        };
        let (start, end) = match (start, end, d.is_undefined()) {
            (Some(s), None, false) => (s, s + d.to_number(ctx)?),
            (None, Some(e), false) => (e - d.to_number(ctx)?, e),
            (s, e, _) => (s.unwrap_or(0.0), e.unwrap_or_else(|| now(ctx))),
        };
        (start, end, detail)
    } else {
        let start = if second.is_undefined() {
            0.0
        } else {
            time_of(ctx, &second)?
        };
        let third = args.get_or_undefined(2).clone();
        let end = if third.is_undefined() {
            now(ctx)
        } else {
            time_of(ctx, &third)?
        };
        (start, end, JsValue::undefined())
    };
    let detail = if detail.is_undefined() {
        JsValue::null()
    } else {
        crate::platform::clone_value(&detail, ctx)?
    };
    let e = Entry {
        name,
        mark: false,
        start,
        duration: end - start,
        detail,
    };
    host(ctx).borrow_mut().perf_entries.push(e.clone());
    entry_object(ctx, &e)
}

fn clear(ctx: &mut Context, args: &[JsValue], marks: bool) -> JsResult<JsValue> {
    let name = args.get_or_undefined(0);
    let name = if name.is_undefined() {
        None
    } else {
        Some(name.to_string(ctx)?.to_std_string_lossy())
    };
    host(ctx)
        .borrow_mut()
        .perf_entries
        .retain(|e| e.mark != marks || name.as_ref().is_some_and(|n| *n != e.name));
    Ok(JsValue::undefined())
}

/// Notes that `DOMContentLoaded` (0) or `load` (1) has been dispatched.
pub(crate) fn record_loaded(ctx: &Context, event: usize) {
    let at = now(ctx);
    host(ctx).borrow_mut().loaded_at[event] = Some(at);
}

/// `performance.timing` (Navigation Timing Level 1), in ms since the Unix epoch.
/// The realm starts after the page arrived and network phases are not passed to
/// it, so every phase before `DOMContentLoaded` reads as the time origin. Phases
/// that did not happen (yet) are 0.
fn timing(ctx: &mut Context, origin: f64) -> JsObject {
    let timing = JsObject::with_object_proto(ctx.intrinsics());
    for name in [
        "navigationStart",
        "fetchStart",
        "domainLookupStart",
        "domainLookupEnd",
        "connectStart",
        "connectEnd",
        "requestStart",
        "responseStart",
        "responseEnd",
        "domLoading",
    ] {
        define_value(ctx, &timing, name, origin.into());
    }
    for name in [
        "unloadEventStart",
        "unloadEventEnd",
        "redirectStart",
        "redirectEnd",
        "secureConnectionStart",
    ] {
        define_value(ctx, &timing, name, 0.into());
    }
    for (name, event) in [
        ("domInteractive", 0),
        ("domContentLoadedEventStart", 0),
        ("domContentLoadedEventEnd", 0),
        ("domComplete", 1),
        ("loadEventStart", 1),
        ("loadEventEnd", 1),
    ] {
        let get = NativeFunction::from_copy_closure(move |_, _, ctx| {
            let at = host(ctx).borrow().loaded_at[event];
            Ok(at.map_or(0.0, |ms| (origin + ms).floor()).into())
        });
        crate::host::define_accessor(ctx, &timing, name, get, None);
    }
    timing
}

/// The `performance` object.
pub(crate) fn object(ctx: &mut Context) -> JsObject {
    let perf = JsObject::with_object_proto(ctx.intrinsics());
    define_fn(
        ctx,
        &perf,
        "now",
        0,
        NativeFunction::from_fn_ptr(|_, _, ctx| Ok(now(ctx).into())),
    );
    let origin = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64() * 1000.0)
        - now(ctx);
    define_value(ctx, &perf, "timeOrigin", origin.into());
    let timing = timing(ctx, origin.floor());
    define_value(ctx, &perf, "timing", timing.into());
    define_fn(ctx, &perf, "mark", 1, NativeFunction::from_fn_ptr(mark));
    define_fn(
        ctx,
        &perf,
        "measure",
        1,
        NativeFunction::from_fn_ptr(measure),
    );
    define_fn(
        ctx,
        &perf,
        "getEntries",
        0,
        NativeFunction::from_fn_ptr(|_, _, ctx| list(ctx, |_| true)),
    );
    define_fn(
        ctx,
        &perf,
        "getEntriesByType",
        1,
        NativeFunction::from_fn_ptr(|_, args, ctx| {
            let ty = args
                .get_or_undefined(0)
                .to_string(ctx)?
                .to_std_string_lossy();
            list(ctx, |e| type_matches(e, &ty))
        }),
    );
    define_fn(
        ctx,
        &perf,
        "getEntriesByName",
        1,
        NativeFunction::from_fn_ptr(|_, args, ctx| {
            let name = args
                .get_or_undefined(0)
                .to_string(ctx)?
                .to_std_string_lossy();
            let ty = args.get_or_undefined(1);
            let ty = if ty.is_undefined() {
                None
            } else {
                Some(ty.to_string(ctx)?.to_std_string_lossy())
            };
            list(ctx, |e| {
                e.name == name && ty.as_deref().is_none_or(|t| type_matches(e, t))
            })
        }),
    );
    define_fn(
        ctx,
        &perf,
        "clearMarks",
        0,
        NativeFunction::from_fn_ptr(|_, args, ctx| clear(ctx, args, true)),
    );
    define_fn(
        ctx,
        &perf,
        "clearMeasures",
        0,
        NativeFunction::from_fn_ptr(|_, args, ctx| clear(ctx, args, false)),
    );
    define_fn(
        ctx,
        &perf,
        "clearResourceTimings",
        0,
        NativeFunction::from_fn_ptr(|_, _, _| Ok(JsValue::undefined())),
    );
    perf
}
