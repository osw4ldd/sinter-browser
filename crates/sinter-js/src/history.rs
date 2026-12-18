//! Session history of the page's own document (HTML §7.4): `history.pushState` and
//! `replaceState` add or rewrite entries without a load, and traversal between this
//! document's entries fires `popstate` (and `hashchange`). The embedder keeps the tab's
//! full history list; it learns about script changes through [`HistoryOp`]s and asks
//! for same-document traversal with `Realm::traverse_history`.

use boa_engine::{Context, JsObject, JsResult, JsString, JsValue, NativeFunction};
use url::Url;

use crate::HistoryOp;
use crate::events::{self, Target};
use crate::host::{
    define_accessor, define_fn, define_value, host, js_str, report, resolve_url, type_error,
};
use crate::webapi::dom_exception;

/// One entry of this document's history: its URL and serialized state.
#[derive(Debug, Clone)]
pub(crate) struct Entry {
    pub url: Url,
    pub state: JsValue,
}

fn arg(args: &[JsValue], i: usize) -> JsValue {
    args.get(i).cloned().unwrap_or_default()
}

/// The `history` object.
pub(crate) fn object(ctx: &mut Context) -> JsObject {
    let history = JsObject::with_object_proto(ctx.intrinsics());
    define_accessor(
        ctx,
        &history,
        "length",
        NativeFunction::from_fn_ptr(|_, _, ctx| {
            Ok(JsValue::from(host(ctx).borrow().history.len() as u32))
        }),
        None,
    );
    define_accessor(
        ctx,
        &history,
        "state",
        NativeFunction::from_fn_ptr(|_, _, ctx| {
            let h = host(ctx);
            let h = h.borrow();
            Ok(h.history[h.history_index].state.clone())
        }),
        None,
    );
    define_value(ctx, &history, "scrollRestoration", js_str("auto"));
    let methods: [(&str, usize, NativeFunction); 5] = [
        (
            "pushState",
            2,
            NativeFunction::from_fn_ptr(|_, args, ctx| add_entry(args, false, ctx)),
        ),
        (
            "replaceState",
            2,
            NativeFunction::from_fn_ptr(|_, args, ctx| add_entry(args, true, ctx)),
        ),
        (
            "back",
            0,
            NativeFunction::from_fn_ptr(|_, _, ctx| go(-1, ctx)),
        ),
        (
            "forward",
            0,
            NativeFunction::from_fn_ptr(|_, _, ctx| go(1, ctx)),
        ),
        (
            "go",
            0,
            NativeFunction::from_fn_ptr(|_, args, ctx| {
                let n = arg(args, 0).to_number(ctx)?;
                let delta = if n.is_finite() {
                    n.trunc().clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
                } else {
                    0
                };
                go(delta, ctx)
            }),
        ),
    ];
    for (name, len, f) in methods {
        define_fn(ctx, &history, name, len, f);
    }
    history
}

/// `pushState` / `replaceState` (HTML §7.4.3 "shared history push/replace state steps").
fn add_entry(args: &[JsValue], replace: bool, ctx: &mut Context) -> JsResult<JsValue> {
    let method = if replace { "replaceState" } else { "pushState" };
    let data = arg(args, 0);
    let state = if data.is_null_or_undefined() {
        JsValue::null()
    } else {
        let clone = ctx
            .global_object()
            .get(JsString::from("structuredClone"), ctx)?;
        clone
            .as_callable()
            .ok_or_else(|| type_error("structuredClone is missing"))?
            .call(&JsValue::undefined(), &[data], ctx)?
    };
    let current = host(ctx).borrow().location.clone();
    let url_arg = arg(args, 2);
    let url = if url_arg.is_null_or_undefined() {
        current.clone()
    } else {
        let href = url_arg.to_string(ctx)?.to_std_string_escaped();
        let Some(url) = resolve_url(ctx, &href) else {
            return Err(dom_exception(
                ctx,
                &format!("Failed to execute '{method}' on 'History': Invalid URL '{href}'"),
                "SecurityError",
            ));
        };
        url
    };
    if !may_rewrite(&current, &url) {
        return Err(dom_exception(
            ctx,
            &format!(
                "Failed to execute '{method}' on 'History': A history state object with URL \
                 '{url}' cannot be created in a document with origin '{}' and URL '{current}'.",
                current.origin().ascii_serialization()
            ),
            "SecurityError",
        ));
    }
    let h = host(ctx);
    let mut h = h.borrow_mut();
    let entry = Entry {
        url: url.clone(),
        state,
    };
    if replace {
        let i = h.history_index;
        h.history[i] = entry;
        h.history_ops.push(HistoryOp::Replace(url.to_string()));
    } else {
        let next = h.history_index + 1;
        h.history.truncate(next);
        h.history.push(entry);
        h.history_index = next;
        h.history_ops.push(HistoryOp::Push(url.to_string()));
    }
    h.location = url;
    Ok(JsValue::undefined())
}

/// Whether a document at `current` may show `url` without loading it (HTML §7.4.3
/// "can have its URL rewritten"): same origin, and for `file:` the same path.
fn may_rewrite(current: &Url, url: &Url) -> bool {
    if current.scheme() == "file" || url.scheme() == "file" {
        return url.scheme() == current.scheme() && url.path() == current.path();
    }
    current.origin() == url.origin() && current.origin().is_tuple()
}

/// `history.go(delta)`: the embedder owns the tab's list, so the traversal is a request.
/// `go(0)` reloads.
fn go(delta: i32, ctx: &mut Context) -> JsResult<JsValue> {
    let h = host(ctx);
    let mut h = h.borrow_mut();
    if delta == 0 {
        h.navigation = Some(h.location.to_string());
    } else {
        h.history_ops.push(HistoryOp::Go(delta));
    }
    Ok(JsValue::undefined())
}

/// Moves `delta` entries within this document and fires `popstate` (and `hashchange`
/// when only the fragment changed). `false` when the target is not one of its entries.
pub(crate) fn traverse(ctx: &mut Context, delta: i32) -> bool {
    let (old, new, state) = {
        let h = host(ctx);
        let mut h = h.borrow_mut();
        let target = h.history_index as i64 + i64::from(delta);
        let Some(target) = usize::try_from(target)
            .ok()
            .filter(|&t| t < h.history.len())
        else {
            return false;
        };
        h.history_index = target;
        let entry = h.history[target].clone();
        let old = std::mem::replace(&mut h.location, entry.url.clone());
        (old, entry.url, entry.state)
    };
    let popstate = events::make_event(ctx, "popstate", false, false, true);
    let mut fired = popstate
        .set(JsString::from("state"), state, false, ctx)
        .map(|_| ());
    if fired.is_ok() {
        fired = events::dispatch(ctx, Target::Window, &popstate).map(|_| ());
    }
    if let Err(e) = fired {
        report(ctx, &e);
    }
    let mut without_fragment = (old.clone(), new.clone());
    without_fragment.0.set_fragment(None);
    without_fragment.1.set_fragment(None);
    if old.fragment() != new.fragment() && without_fragment.0 == without_fragment.1 {
        let ev = events::make_event(ctx, "hashchange", false, false, true);
        let fired = ev
            .set(JsString::from("oldURL"), js_str(old.as_str()), false, ctx)
            .and_then(|_| ev.set(JsString::from("newURL"), js_str(new.as_str()), false, ctx))
            .and_then(|_| events::dispatch(ctx, Target::Window, &ev));
        if let Err(e) = fired {
            report(ctx, &e);
        }
    }
    true
}
