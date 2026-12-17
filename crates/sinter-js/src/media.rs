//! `window.matchMedia()` (CSSOM View §4.2), evaluated with the style engine's
//! media query matcher against the realm's viewport.
//!
//! `MediaQueryList` objects report live `matches`. Lists with `change` listeners
//! (`addEventListener("change")`, `addListener`, `onchange`) are re-evaluated when
//! the embedder reports a new viewport ([`crate::Realm::set_viewport`]).

use boa_engine::{Context, JsArgs, JsObject, JsResult, JsString, JsValue, NativeFunction};
use sinter_style::media::{MediaList, Viewport};

use crate::host::{
    arg_string, call_reporting, define_accessor, define_fn, define_value, host, js_str, to_string,
    type_error,
};

/// Lists with listeners kept per realm (bounds memory for pages that loop on
/// `matchMedia`).
const MAX_WATCHES: usize = 256;

/// A `MediaQueryList` someone listens to.
#[derive(Debug)]
pub(crate) struct Watch {
    list: JsObject,
    query: MediaList,
    matches: bool,
    listeners: Vec<JsValue>,
    onchange: JsValue,
}

fn evaluate(ctx: &Context, query: &MediaList) -> bool {
    let (width, height) = host(ctx).borrow().viewport;
    query.matches(Viewport { width, height })
}

fn list_of(this: &JsValue) -> JsResult<JsObject> {
    this.as_object()
        .ok_or_else(|| type_error("Illegal invocation"))
}

fn media_of(this: &JsValue, ctx: &mut Context) -> JsResult<String> {
    to_string(&list_of(this)?.get(JsString::from("media"), ctx)?, ctx)
}

/// Runs `f` on the watch for `this`, creating it (when room is left) if `create`.
fn with_watch(
    this: &JsValue,
    create: bool,
    ctx: &mut Context,
    f: impl FnOnce(&mut Watch),
) -> JsResult<()> {
    let list = list_of(this)?;
    let query = MediaList::parse(&media_of(this, ctx)?);
    let matches = evaluate(ctx, &query);
    let h = host(ctx);
    let mut h = h.borrow_mut();
    let found = h
        .media_watches
        .iter()
        .position(|w| JsObject::equals(&w.list, &list));
    let index = match found {
        Some(i) => i,
        None if create && h.media_watches.len() < MAX_WATCHES => {
            h.media_watches.push(Watch {
                list,
                query,
                matches,
                listeners: Vec::new(),
                onchange: JsValue::null(),
            });
            h.media_watches.len() - 1
        }
        None => return Ok(()),
    };
    f(&mut h.media_watches[index]);
    Ok(())
}

fn add_listener(this: &JsValue, callback: JsValue, ctx: &mut Context) -> JsResult<()> {
    if !callback.is_callable() {
        return Ok(());
    }
    with_watch(this, true, ctx, |w| {
        if !w.listeners.iter().any(|l| l.strict_equals(&callback)) {
            w.listeners.push(callback);
        }
    })
}

/// `matchMedia(query)`.
pub(crate) fn match_media(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let q = arg_string(args, 0, ctx)?;
    let mql = JsObject::with_object_proto(ctx.intrinsics());
    define_value(ctx, &mql, "media", js_str(q.trim()));
    define_accessor(
        ctx,
        &mql,
        "onchange",
        NativeFunction::from_fn_ptr(|this, _, ctx| {
            let mut v = JsValue::null();
            with_watch(this, false, ctx, |w| v = w.onchange.clone())?;
            Ok(v)
        }),
        Some(NativeFunction::from_fn_ptr(|this, args, ctx| {
            let f = args.get_or_undefined(0).clone();
            let f = if f.is_callable() { f } else { JsValue::null() };
            with_watch(this, true, ctx, |w| w.onchange = f)?;
            Ok(JsValue::undefined())
        })),
    );
    define_accessor(
        ctx,
        &mql,
        "matches",
        NativeFunction::from_fn_ptr(|this, _, ctx| {
            let query = MediaList::parse(&media_of(this, ctx)?);
            Ok(evaluate(ctx, &query).into())
        }),
        None,
    );
    define_fn(
        ctx,
        &mql,
        "addListener",
        1,
        NativeFunction::from_fn_ptr(|this, args, ctx| {
            add_listener(this, args.get_or_undefined(0).clone(), ctx)?;
            Ok(JsValue::undefined())
        }),
    );
    define_fn(
        ctx,
        &mql,
        "addEventListener",
        2,
        NativeFunction::from_fn_ptr(|this, args, ctx| {
            if arg_string(args, 0, ctx)? == "change" {
                add_listener(this, args.get_or_undefined(1).clone(), ctx)?;
            }
            Ok(JsValue::undefined())
        }),
    );
    for (name, at) in [("removeListener", 0usize), ("removeEventListener", 1)] {
        define_fn(
            ctx,
            &mql,
            name,
            1,
            NativeFunction::from_copy_closure(move |this, args, ctx| {
                let callback = args.get_or_undefined(at).clone();
                with_watch(this, false, ctx, |w| {
                    w.listeners.retain(|l| !l.strict_equals(&callback));
                })?;
                Ok(JsValue::undefined())
            }),
        );
    }
    define_fn(
        ctx,
        &mql,
        "dispatchEvent",
        1,
        NativeFunction::from_fn_ptr(|_, _, _| Ok(true.into())),
    );
    Ok(mql.into())
}

/// Re-evaluates watched lists after a viewport change and fires `change`.
pub(crate) fn viewport_changed(ctx: &mut Context) {
    let (width, height) = host(ctx).borrow().viewport;
    let v = Viewport { width, height };
    let changed: Vec<(JsObject, bool, Vec<JsValue>, JsValue)> = {
        let h = host(ctx);
        let mut h = h.borrow_mut();
        h.media_watches
            .iter_mut()
            .filter_map(|w| {
                let now = w.query.matches(v);
                (now != w.matches).then(|| {
                    w.matches = now;
                    (w.list.clone(), now, w.listeners.clone(), w.onchange.clone())
                })
            })
            .collect()
    };
    for (list, matches, listeners, onchange) in changed {
        let ev = JsObject::with_object_proto(ctx.intrinsics());
        define_value(ctx, &ev, "type", js_str("change"));
        define_value(ctx, &ev, "matches", matches.into());
        let media = list.get(JsString::from("media"), ctx).unwrap_or_default();
        define_value(ctx, &ev, "media", media);
        define_value(ctx, &ev, "target", list.clone().into());
        define_value(ctx, &ev, "currentTarget", list.clone().into());
        let this: JsValue = list.clone().into();
        for l in &listeners {
            call_reporting(ctx, l, &this, &[ev.clone().into()]);
        }
        call_reporting(ctx, &onchange, &this, &[ev.into()]);
    }
}
