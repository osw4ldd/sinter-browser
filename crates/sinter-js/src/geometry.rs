//! Layout geometry for scripts (CSSOM View §6–7), read from the embedder's
//! last layout ([`crate::Realm::set_layout`]) or, when the document changed since,
//! from one made on the spot ([`crate::Realm::set_layout_hook`]).
//!
//! Supported: `getBoundingClientRect`, `getClientRects`, `offset*`, `client*`,
//! `scroll*` (document scrolling only), `scrollIntoView`, and `window.scrollX/Y`,
//! `scrollTo`, `scroll`, `scrollBy`. Element boxes are border boxes; `client*`
//! does not subtract borders or scrollbars.

use boa_engine::object::builtins::JsArray;
use boa_engine::{Context, JsArgs, JsObject, JsResult, JsString, JsValue, NativeFunction};
use sinter_dom::NodeId;
use std::sync::Arc;
use std::time::Instant;

use crate::host::{Host, define_accessor, define_fn, host, this_node, with_doc};

/// Border box of `id` in document px, if it was laid out.
fn rect_of(ctx: &Context, id: NodeId) -> Option<[f32; 4]> {
    host(ctx).borrow().boxes.get(&id).copied()
}

/// Records a layout and lets the observers compare.
pub(crate) fn set_layout(
    h: &mut Host,
    boxes: Arc<crate::Geometry>,
    scroll: (f32, f32),
    page_size: (f32, f32),
) {
    let new_boxes = h.layouts == 0 || !Arc::ptr_eq(&h.boxes, &boxes);
    let changed = new_boxes || h.scroll != scroll;
    h.layouts += u32::from(new_boxes);
    h.boxes = boxes;
    h.scroll = scroll;
    h.page_size = page_size;
    if changed {
        crate::observers::schedule(h);
    }
}

/// Lays out the document if it changed since the last layout, so that a script sees
/// the size of what it has just added.
///
/// A script that alternates changes and questions would spend all its time here, so
/// layouts take at most about half of the time for elements without a box and a fifth
/// for the others, which keep their last box meanwhile.
fn ensure_layout(ctx: &Context, id: NodeId) {
    let h = host(ctx);
    let h = &mut *h.borrow_mut();
    let generation = h.doc.generation();
    let Some(hook) = h.layout_hook.clone() else {
        return;
    };
    if let Some((laid_out, cost, end)) = h.forced_layout {
        let share = if h.boxes.contains_key(&id) { 4 } else { 1 };
        if laid_out == generation || end.elapsed() < cost * share {
            return;
        }
    }
    let connected = std::iter::successors(Some(id), |n| h.doc.node(*n).parent).last();
    if connected != Some(NodeId::ROOT) {
        return;
    }
    let start = Instant::now();
    let (boxes, page_size) = hook(&mut h.doc);
    set_layout(h, boxes, h.scroll, page_size);
    h.forced_layout = Some((generation, start.elapsed(), Instant::now()));
}

/// The element that scrolls the document: `<html>` (and `<body>`, as browsers
/// accept both for `scrollTop`).
fn is_document_scroller(ctx: &Context, id: NodeId) -> bool {
    with_doc(ctx, |d| {
        matches!(d.local_name(id), Some("html" | "body"))
            && d.parent_element(id)
                .is_none_or(|p| d.local_name(p) == Some("html"))
    })
}

fn is_root(ctx: &Context, id: NodeId) -> bool {
    with_doc(ctx, |d| {
        d.local_name(id) == Some("html") && d.parent_element(id).is_none()
    })
}

pub(crate) fn dom_rect(ctx: &mut Context, r: [f32; 4]) -> JsObject {
    let o = JsObject::with_object_proto(ctx.intrinsics());
    let class = ctx.global_object().get(JsString::from("DOMRect"), ctx);
    if let Some(class) = class.ok().and_then(|c| c.as_object())
        && let Ok(proto) = class.get(JsString::from("prototype"), ctx)
    {
        o.set_prototype(proto.as_object());
    }
    crate::range::fill_rect(ctx, &o, r.map(f64::from));
    o
}

/// Border box relative to the viewport (zero-sized when not rendered).
fn client_rect(ctx: &Context, id: NodeId) -> [f32; 4] {
    let (sx, sy) = host(ctx).borrow().scroll;
    rect_of(ctx, id).map_or([0.0; 4], |[x, y, w, h]| [x - sx, y - sy, w, h])
}

/// Clamps a requested document scroll offset to the scrollable range.
fn request_scroll(ctx: &Context, x: f32, y: f32) {
    let h = host(ctx);
    let mut h = h.borrow_mut();
    let max_x = (h.page_size.0 - h.viewport.0).max(0.0);
    let max_y = (h.page_size.1 - h.viewport.1).max(0.0);
    let to = (x.clamp(0.0, max_x), y.clamp(0.0, max_y));
    h.scroll = to;
    h.scroll_request = Some(to);
}

fn num(v: &JsValue, ctx: &mut Context) -> JsResult<Option<f32>> {
    if v.is_undefined() {
        return Ok(None);
    }
    let n = v.to_number(ctx)?;
    Ok(n.is_finite().then_some(n as f32))
}

/// `(x, y)` or `({left, top})` arguments; missing coordinates keep `current`.
fn scroll_args(args: &[JsValue], current: (f32, f32), ctx: &mut Context) -> JsResult<(f32, f32)> {
    if let Some(o) = args.get_or_undefined(0).as_object() {
        let left = num(&o.get(JsString::from("left"), ctx)?, ctx)?;
        let top = num(&o.get(JsString::from("top"), ctx)?, ctx)?;
        return Ok((left.unwrap_or(current.0), top.unwrap_or(current.1)));
    }
    let x = num(args.get_or_undefined(0), ctx)?;
    let y = num(args.get_or_undefined(1), ctx)?;
    Ok((x.unwrap_or(current.0), y.unwrap_or(current.1)))
}

type Metric = fn(&mut Context, NodeId) -> f64;

/// Installs geometry members on the element prototype.
pub(crate) fn install_element(ctx: &mut Context, p: &JsObject) {
    define_fn(
        ctx,
        p,
        "getBoundingClientRect",
        0,
        NativeFunction::from_fn_ptr(|this, _, ctx| {
            let id = this_node(ctx, this)?;
            ensure_layout(ctx, id);
            let r = client_rect(ctx, id);
            Ok(dom_rect(ctx, r).into())
        }),
    );
    define_fn(
        ctx,
        p,
        "getClientRects",
        0,
        NativeFunction::from_fn_ptr(|this, _, ctx| {
            let id = this_node(ctx, this)?;
            ensure_layout(ctx, id);
            let rects: Vec<JsValue> = if rect_of(ctx, id).is_some() {
                let r = client_rect(ctx, id);
                vec![dom_rect(ctx, r).into()]
            } else {
                Vec::new()
            };
            Ok(JsArray::from_iter(rects, ctx).into())
        }),
    );
    define_fn(
        ctx,
        p,
        "scrollIntoView",
        0,
        NativeFunction::from_fn_ptr(|this, _, ctx| {
            let id = this_node(ctx, this)?;
            ensure_layout(ctx, id);
            if let Some([_, y, _, _]) = rect_of(ctx, id) {
                let x = host(ctx).borrow().scroll.0;
                request_scroll(ctx, x, y);
            }
            Ok(JsValue::undefined())
        }),
    );
    let metrics: [(&str, Metric); 6] = [
        ("offsetWidth", |ctx, id| {
            rect_of(ctx, id).map_or(0.0, |r| f64::from(r[2]))
        }),
        ("offsetHeight", |ctx, id| {
            rect_of(ctx, id).map_or(0.0, |r| f64::from(r[3]))
        }),
        // Relative to the initial containing block (offsetParent = <body>).
        ("offsetLeft", |ctx, id| {
            rect_of(ctx, id).map_or(0.0, |r| f64::from(r[0]))
        }),
        ("offsetTop", |ctx, id| {
            rect_of(ctx, id).map_or(0.0, |r| f64::from(r[1]))
        }),
        ("clientWidth", |ctx, id| {
            if is_root(ctx, id) {
                f64::from(host(ctx).borrow().viewport.0)
            } else {
                rect_of(ctx, id).map_or(0.0, |r| f64::from(r[2]))
            }
        }),
        ("clientHeight", |ctx, id| {
            if is_root(ctx, id) {
                f64::from(host(ctx).borrow().viewport.1)
            } else {
                rect_of(ctx, id).map_or(0.0, |r| f64::from(r[3]))
            }
        }),
    ];
    for (name, get) in metrics {
        define_accessor(
            ctx,
            p,
            name,
            NativeFunction::from_copy_closure(move |this, _, ctx| {
                let id = this_node(ctx, this)?;
                ensure_layout(ctx, id);
                // CSSOM View: these are integers.
                Ok(get(ctx, id).round().into())
            }),
            None,
        );
    }
    for (name, vertical) in [("scrollWidth", false), ("scrollHeight", true)] {
        define_accessor(
            ctx,
            p,
            name,
            NativeFunction::from_copy_closure(move |this, _, ctx| {
                let id = this_node(ctx, this)?;
                ensure_layout(ctx, id);
                let v = if is_document_scroller(ctx, id) {
                    let h = host(ctx);
                    let h = h.borrow();
                    let (s, vp) = (h.page_size, h.viewport);
                    if vertical {
                        s.1.max(vp.1)
                    } else {
                        s.0.max(vp.0)
                    }
                } else {
                    rect_of(ctx, id).map_or(0.0, |r| if vertical { r[3] } else { r[2] })
                };
                Ok(f64::from(v).round().into())
            }),
            None,
        );
    }
    for (name, vertical) in [("scrollLeft", false), ("scrollTop", true)] {
        define_accessor(
            ctx,
            p,
            name,
            NativeFunction::from_copy_closure(move |this, _, ctx| {
                let id = this_node(ctx, this)?;
                let v = if is_document_scroller(ctx, id) {
                    let s = host(ctx).borrow().scroll;
                    if vertical { s.1 } else { s.0 }
                } else {
                    0.0
                };
                Ok(f64::from(v).into())
            }),
            Some(NativeFunction::from_copy_closure(move |this, args, ctx| {
                let id = this_node(ctx, this)?;
                if is_document_scroller(ctx, id)
                    && let Some(v) = num(args.get_or_undefined(0), ctx)?
                {
                    let (x, y) = host(ctx).borrow().scroll;
                    if vertical {
                        request_scroll(ctx, x, v);
                    } else {
                        request_scroll(ctx, v, y);
                    }
                }
                Ok(JsValue::undefined())
            })),
        );
    }
}

/// Installs `scrollX`/`scrollY` and the scrolling methods on `window`.
pub(crate) fn install_window(ctx: &mut Context, global: &JsObject) {
    for (name, vertical) in [
        ("scrollX", false),
        ("pageXOffset", false),
        ("scrollY", true),
        ("pageYOffset", true),
    ] {
        define_accessor(
            ctx,
            global,
            name,
            NativeFunction::from_copy_closure(move |_, _, ctx| {
                let s = host(ctx).borrow().scroll;
                Ok(f64::from(if vertical { s.1 } else { s.0 }).into())
            }),
            None,
        );
    }
    for name in ["scrollTo", "scroll"] {
        define_fn(
            ctx,
            global,
            name,
            2,
            NativeFunction::from_fn_ptr(|_, args, ctx| {
                let current = host(ctx).borrow().scroll;
                let (x, y) = scroll_args(args, current, ctx)?;
                request_scroll(ctx, x, y);
                Ok(JsValue::undefined())
            }),
        );
    }
    define_fn(
        ctx,
        global,
        "scrollBy",
        2,
        NativeFunction::from_fn_ptr(|_, args, ctx| {
            let (sx, sy) = host(ctx).borrow().scroll;
            let (dx, dy) = scroll_args(args, (0.0, 0.0), ctx)?;
            request_scroll(ctx, sx + dx, sy + dy);
            Ok(JsValue::undefined())
        }),
    );
}
