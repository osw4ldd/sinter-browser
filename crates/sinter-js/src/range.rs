//! `Range`, `Selection` and `DOMRect`.
//!
//! Ranges are not adjusted when the tree changes, and users cannot select page
//! text yet, so the selection only ever holds what scripts put into it.

use boa_engine::class::{Class, ClassBuilder};
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsObject, JsResult, JsString, JsValue, NativeFunction,
    Trace, js_string,
};
use sinter_dom::{Document, NodeId, NodeKind};

use crate::host::{
    arg_string, define_fn, define_value, host, js_str, node_of, type_error, with_doc, with_doc_mut,
    wrap,
};
use crate::webapi::dom_exception;

/// A boundary point: a node and a child index or UTF-16 offset.
type Point = (NodeId, usize);

/// The two ends of a range.
#[derive(Debug, Clone, Copy)]
struct Bounds {
    start: Point,
    end: Point,
}

#[derive(Debug, Trace, Finalize, JsData)]
struct Range(#[unsafe_ignore_trace] Bounds);

fn range_of(this: &JsValue) -> JsResult<Bounds> {
    this.as_object()
        .and_then(|o| o.downcast_ref::<Range>().map(|r| r.0))
        .ok_or_else(|| type_error("Illegal invocation"))
}

fn store(this: &JsValue, range: Bounds) {
    if let Some(o) = this.as_object()
        && let Some(mut r) = o.downcast_mut::<Range>()
    {
        r.0 = range;
    }
}

/// Largest offset in `id` (DOM "length" of a node).
fn length(d: &Document, id: NodeId) -> usize {
    match &d.node(id).kind {
        NodeKind::Text(t) | NodeKind::Comment(t) => t.encode_utf16().count(),
        _ => d.node(id).children.len(),
    }
}

/// `id`'s parent and its index in it.
fn place(d: &Document, id: NodeId) -> Option<Point> {
    let parent = d.node(id).parent?;
    let index = d.node(parent).children.iter().position(|&c| c == id)?;
    Some((parent, index))
}

/// Path of child indices from the root to `point`.
fn path(d: &Document, point: Point) -> Vec<usize> {
    let mut path = vec![point.1];
    let mut at = point.0;
    while let Some((parent, index)) = place(d, at) {
        path.push(index);
        at = parent;
    }
    path.reverse();
    path
}

/// Position of `a` relative to `b` in the same tree (DOM §5.2).
fn compare(d: &Document, a: Point, b: Point) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    if a.0 == b.0 {
        return a.1.cmp(&b.1);
    }
    let (pa, pb) = (path(d, a), path(d, b));
    let common = pa.iter().zip(&pb).take_while(|(x, y)| x == y).count();
    // A point (n, i) lies before everything inside child i of n.
    match (pa.get(common), pb.get(common)) {
        (Some(x), Some(y)) => x.cmp(y),
        (None, _) => Ordering::Less,
        (_, None) => Ordering::Greater,
    }
}

fn point_arg(args: &[JsValue], ctx: &mut Context) -> JsResult<Point> {
    let node = node_of(ctx, args.get_or_undefined(0))
        .ok_or_else(|| type_error("parameter 1 is not a Node"))?;
    let offset = args.get_or_undefined(1).to_u32(ctx)? as usize;
    if offset > with_doc(ctx, |d| length(d, node)) {
        return Err(dom_exception(
            ctx,
            "offset is out of range",
            "IndexSizeError",
        ));
    }
    Ok((node, offset))
}

/// The point before (`after == 0`) or after (1) the node argument.
fn beside(args: &[JsValue], after: usize, ctx: &mut Context) -> JsResult<Point> {
    let node = node_of(ctx, args.get_or_undefined(0))
        .ok_or_else(|| type_error("parameter 1 is not a Node"))?;
    match with_doc(ctx, |d| place(d, node)) {
        Some((parent, index)) => Ok((parent, index + after)),
        None => Err(dom_exception(
            ctx,
            "the node has no parent",
            "InvalidNodeTypeError",
        )),
    }
}

/// Sets one end, collapsing the range when the ends would cross or lie in
/// different trees.
fn set_end_point(this: &JsValue, point: Point, start: bool, ctx: &Context) -> JsResult<JsValue> {
    let mut r = range_of(this)?;
    let other = if start { r.end } else { r.start };
    let keeps_order = with_doc(ctx, |d| {
        let order = compare(d, point, other);
        d.root_of(point.0) == d.root_of(other.0)
            && if start { order.is_le() } else { order.is_ge() }
    });
    if start || !keeps_order {
        r.start = point;
    }
    if !start || !keeps_order {
        r.end = point;
    }
    store(this, r);
    Ok(JsValue::undefined())
}

/// Text between the ends.
fn text(d: &Document, r: Bounds) -> String {
    let slice = |t: &str, from: usize, to: usize| {
        let units: Vec<u16> = t
            .encode_utf16()
            .skip(from)
            .take(to - from.min(to))
            .collect();
        String::from_utf16_lossy(&units)
    };
    let mut out = String::new();
    let mut stack = vec![d.root_of(r.start.0)];
    while let Some(id) = stack.pop() {
        if let NodeKind::Text(t) = &d.node(id).kind {
            let len = length(d, id);
            let from = if id == r.start.0 { r.start.1 } else { 0 };
            let to = if id == r.end.0 { r.end.1 } else { len };
            if compare(d, (id, len), r.start).is_ge() && compare(d, (id, 0), r.end).is_le() {
                out.push_str(&slice(t, from, to));
            }
        }
        stack.extend(d.node(id).children.iter().rev());
    }
    out
}

fn common_ancestor(d: &Document, r: Bounds) -> NodeId {
    let mut at = r.start.0;
    while !d.is_inclusive_descendant(r.end.0, at) {
        match d.node(at).parent {
            Some(p) => at = p,
            None => break,
        }
    }
    at
}

fn insert_node(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let r = range_of(this)?;
    let new = node_of(ctx, args.get_or_undefined(0))
        .ok_or_else(|| type_error("insertNode: parameter 1 is not a Node"))?;
    with_doc_mut(ctx, |d| {
        let (parent, before) = match d.node(r.start.0).kind.clone() {
            // Split the text at the start point.
            NodeKind::Text(t) => {
                let units: Vec<u16> = t.encode_utf16().collect();
                let (head, tail) = units.split_at(r.start.1);
                let rest = d.create_text(&String::from_utf16_lossy(tail));
                let parent = d.node(r.start.0).parent?;
                let next = d.next_sibling(r.start.0);
                d.set_text_content(r.start.0, &String::from_utf16_lossy(head));
                d.insert_before(parent, rest, next).ok()?;
                (parent, Some(rest))
            }
            _ => {
                let children = &d.node(r.start.0).children;
                (r.start.0, children.get(r.start.1).copied())
            }
        };
        let nodes = if d.local_name(new) == Some(sinter_dom::FRAGMENT) {
            d.node(new).children.clone()
        } else {
            vec![new]
        };
        for n in nodes {
            d.insert_before(parent, n, before).ok()?;
        }
        Some(())
    })
    .map(|()| JsValue::undefined())
    .ok_or_else(|| type_error("HierarchyRequestError"))
}

const CONSTANTS: [(&str, i32); 4] = [
    ("START_TO_START", 0),
    ("START_TO_END", 1),
    ("END_TO_END", 2),
    ("END_TO_START", 3),
];

type Getter = fn(Bounds, &mut Context) -> JsValue;
type RangeMethod = fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>;

const GETTERS: [(&str, Getter); 6] = [
    ("startContainer", |r, ctx| wrap(ctx, r.start.0)),
    ("startOffset", |r, _| r.start.1.into()),
    ("endContainer", |r, ctx| wrap(ctx, r.end.0)),
    ("endOffset", |r, _| r.end.1.into()),
    ("collapsed", |r, _| (r.start == r.end).into()),
    ("commonAncestorContainer", |r, ctx| {
        let id = with_doc(ctx, |d| common_ancestor(d, r));
        wrap(ctx, id)
    }),
];

const METHODS: [(&str, usize, RangeMethod); 17] = [
    ("setStart", 2, |this, args, ctx| {
        let p = point_arg(args, ctx)?;
        set_end_point(this, p, true, ctx)
    }),
    ("setEnd", 2, |this, args, ctx| {
        let p = point_arg(args, ctx)?;
        set_end_point(this, p, false, ctx)
    }),
    ("setStartBefore", 1, |this, args, ctx| {
        let p = beside(args, 0, ctx)?;
        set_end_point(this, p, true, ctx)
    }),
    ("setStartAfter", 1, |this, args, ctx| {
        let p = beside(args, 1, ctx)?;
        set_end_point(this, p, true, ctx)
    }),
    ("setEndBefore", 1, |this, args, ctx| {
        let p = beside(args, 0, ctx)?;
        set_end_point(this, p, false, ctx)
    }),
    ("setEndAfter", 1, |this, args, ctx| {
        let p = beside(args, 1, ctx)?;
        set_end_point(this, p, false, ctx)
    }),
    ("selectNode", 1, |this, args, ctx| {
        range_of(this)?;
        let (start, end) = (beside(args, 0, ctx)?, beside(args, 1, ctx)?);
        store(this, Bounds { start, end });
        Ok(JsValue::undefined())
    }),
    ("selectNodeContents", 1, |this, args, ctx| {
        range_of(this)?;
        let node = node_of(ctx, args.get_or_undefined(0))
            .ok_or_else(|| type_error("parameter 1 is not a Node"))?;
        let end = (node, with_doc(ctx, |d| length(d, node)));
        store(
            this,
            Bounds {
                start: (node, 0),
                end,
            },
        );
        Ok(JsValue::undefined())
    }),
    ("collapse", 0, |this, args, _| {
        let mut r = range_of(this)?;
        if args.get_or_undefined(0).to_boolean() {
            r.end = r.start;
        } else {
            r.start = r.end;
        }
        store(this, r);
        Ok(JsValue::undefined())
    }),
    ("cloneRange", 0, |this, _, ctx| {
        let r = range_of(this)?;
        Ok(Range::from_data(Range(r), ctx)?.into())
    }),
    ("detach", 0, |_, _, _| Ok(JsValue::undefined())),
    ("compareBoundaryPoints", 2, |this, args, ctx| {
        let mine = range_of(this)?;
        let other = range_of(args.get_or_undefined(1))?;
        let (a, b) = match args.get_or_undefined(0).to_u32(ctx)? {
            0 => (mine.start, other.start),
            1 => (mine.end, other.start),
            2 => (mine.end, other.end),
            3 => (mine.start, other.end),
            _ => {
                return Err(dom_exception(
                    ctx,
                    "unknown comparison type",
                    "NotSupportedError",
                ));
            }
        };
        Ok((with_doc(ctx, |d| compare(d, a, b)) as i32).into())
    }),
    ("createContextualFragment", 1, |this, args, ctx| {
        range_of(this)?;
        let html = arg_string(args, 0, ctx)?;
        let id = with_doc_mut(ctx, |d| {
            let fragment = d.create_element(sinter_dom::FRAGMENT);
            let tmp = d.create_element("div");
            d.set_inner_html(tmp, &html);
            for c in d.node(tmp).children.clone() {
                let _ = d.append_child(fragment, c);
            }
            fragment
        });
        Ok(wrap(ctx, id))
    }),
    ("insertNode", 1, insert_node),
    ("toString", 0, |this, _, ctx| {
        let r = range_of(this)?;
        Ok(js_str(&with_doc(ctx, |d| text(d, r))))
    }),
    // Boxes are known per element, so both report the common ancestor's.
    ("getBoundingClientRect", 0, |this, _, ctx| {
        range_box(this, "getBoundingClientRect", ctx)
    }),
    ("getClientRects", 0, |this, _, ctx| {
        range_box(this, "getClientRects", ctx)
    }),
];

fn range_box(this: &JsValue, method: &str, ctx: &mut Context) -> JsResult<JsValue> {
    let r = range_of(this)?;
    let element = with_doc(ctx, |d| {
        let id = common_ancestor(d, r);
        if d.is_element(id) {
            Some(id)
        } else {
            d.parent_element(id)
        }
    });
    let id = element.unwrap_or(NodeId::ROOT);
    let element = wrap(ctx, id).to_object(ctx)?;
    match element.get(JsString::from(method), ctx)?.as_callable() {
        Some(f) => f.call(&element.into(), &[], ctx),
        None => Ok(crate::geometry::dom_rect(ctx, [0.0; 4]).into()),
    }
}

impl Class for Range {
    const NAME: &'static str = "Range";

    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Ok(Range(Bounds {
            start: (NodeId::ROOT, 0),
            end: (NodeId::ROOT, 0),
        }))
    }

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        let realm = class.context().realm().clone();
        for (name, get) in GETTERS {
            let f = NativeFunction::from_copy_closure(move |this, _, ctx| {
                Ok(get(range_of(this)?, ctx))
            })
            .to_js_function(&realm);
            class.accessor(JsString::from(name), Some(f), None, Attribute::CONFIGURABLE);
        }
        for (name, len, f) in METHODS {
            class.method(JsString::from(name), len, NativeFunction::from_fn_ptr(f));
        }
        for (name, value) in CONSTANTS {
            class.property(JsString::from(name), value, Attribute::ENUMERABLE);
            class.static_property(JsString::from(name), value, Attribute::ENUMERABLE);
        }
        Ok(())
    }
}

/// `document.createRange()`.
pub(crate) fn create(ctx: &mut Context) -> JsResult<JsValue> {
    let point = (NodeId::ROOT, 0);
    let range = Bounds {
        start: point,
        end: point,
    };
    Ok(Range::from_data(Range(range), ctx)?.into())
}

// --- Selection -------------------------------------------------------------------------------

fn selected(ctx: &Context) -> Option<(JsObject, Bounds)> {
    let o = host(ctx).borrow().selection.clone()?;
    let r = o.downcast_ref::<Range>().map(|r| r.0)?;
    Some((o, r))
}

/// The document's `Selection` object.
fn selection(ctx: &mut Context) -> JsResult<JsObject> {
    let class = ctx.global_object().get(js_string!("Selection"), ctx)?;
    let proto = match class.as_object() {
        Some(c) => c.get(js_string!("prototype"), ctx)?.as_object(),
        None => None,
    };
    let o = JsObject::with_object_proto(ctx.intrinsics());
    o.set_prototype(proto);
    Ok(o)
}

/// `getSelection()`.
pub(crate) fn get_selection(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let key = host(ctx).borrow().data_key.clone();
    ctx.global_object()
        .get(js_string!("Selection"), ctx)?
        .to_object(ctx)?
        .get(js_string!("prototype"), ctx)?
        .to_object(ctx)?
        .get(key, ctx)
}

fn install_selection(ctx: &mut Context) -> JsResult<()> {
    let set = |ctx: &Context, range: Option<JsObject>| host(ctx).borrow_mut().selection = range;
    crate::platform::define_class(
        ctx,
        "Selection",
        0,
        NativeFunction::from_fn_ptr(|_, _, _| Err(type_error("Illegal constructor"))),
        vec![
            (
                "getRangeAt",
                1,
                NativeFunction::from_fn_ptr(|_, args, ctx| {
                    let index = args.get_or_undefined(0).to_u32(ctx)?;
                    match selected(ctx) {
                        Some((o, _)) if index == 0 => Ok(o.into()),
                        _ => Err(dom_exception(ctx, "no such range", "IndexSizeError")),
                    }
                }),
            ),
            (
                "addRange",
                1,
                NativeFunction::from_copy_closure(move |_, args, ctx| {
                    range_of(args.get_or_undefined(0))?;
                    if selected(ctx).is_none() {
                        set(ctx, args.get_or_undefined(0).as_object());
                    }
                    Ok(JsValue::undefined())
                }),
            ),
            (
                "removeAllRanges",
                0,
                NativeFunction::from_copy_closure(move |_, _, ctx| {
                    set(ctx, None);
                    Ok(JsValue::undefined())
                }),
            ),
            (
                "empty",
                0,
                NativeFunction::from_copy_closure(move |_, _, ctx| {
                    set(ctx, None);
                    Ok(JsValue::undefined())
                }),
            ),
            (
                "toString",
                0,
                NativeFunction::from_fn_ptr(|_, _, ctx| {
                    let range = selected(ctx).map(|(_, r)| r);
                    let s = range.map(|r| with_doc(ctx, |d| text(d, r)));
                    Ok(js_str(&s.unwrap_or_default()))
                }),
            ),
        ],
    )?;
    let object = selection(ctx)?;
    let proto = object
        .prototype()
        .ok_or_else(|| type_error("Selection.prototype"))?;
    type Read = fn(Option<Bounds>, &mut Context) -> JsValue;
    let reads: [(&str, Read); 7] = [
        ("rangeCount", |r, _| i32::from(r.is_some()).into()),
        ("isCollapsed", |r, _| {
            r.is_none_or(|r| r.start == r.end).into()
        }),
        ("type", |r, _| {
            js_str(match r {
                None => "None",
                Some(r) if r.start == r.end => "Caret",
                Some(_) => "Range",
            })
        }),
        ("anchorNode", |r, ctx| {
            r.map_or(JsValue::null(), |r| wrap(ctx, r.start.0))
        }),
        ("anchorOffset", |r, _| r.map_or(0, |r| r.start.1).into()),
        ("focusNode", |r, ctx| {
            r.map_or(JsValue::null(), |r| wrap(ctx, r.end.0))
        }),
        ("focusOffset", |r, _| r.map_or(0, |r| r.end.1).into()),
    ];
    for (name, read) in reads {
        let get = NativeFunction::from_copy_closure(move |_, _, ctx| {
            let range = selected(ctx).map(|(_, r)| r);
            Ok(read(range, ctx))
        });
        crate::host::define_accessor(ctx, &proto, name, get, None);
    }
    let key = host(ctx).borrow().data_key.clone();
    crate::host::define_hidden(ctx, &proto, key, object.into());
    let global = ctx.global_object();
    let get = NativeFunction::from_fn_ptr(get_selection);
    define_fn(ctx, &global, "getSelection", 0, get);
    Ok(())
}

// --- DOMRect ---------------------------------------------------------------------------------

/// `DOMRect` and its read-only parent share one shape: plain data properties.
fn install_rects(ctx: &mut Context) -> JsResult<()> {
    for name in ["DOMRectReadOnly", "DOMRect"] {
        let construct = NativeFunction::from_copy_closure(move |this, args, ctx| {
            let proto = crate::platform::new_target_proto(this, name, ctx)?;
            let mut v = [0.0; 4];
            for (i, v) in v.iter_mut().enumerate() {
                if !args.get_or_undefined(i).is_undefined() {
                    *v = args[i].to_number(ctx)?;
                }
            }
            let o = JsObject::with_object_proto(ctx.intrinsics());
            o.set_prototype(Some(proto));
            fill_rect(ctx, &o, v);
            Ok(o.into())
        });
        let to_json = NativeFunction::from_fn_ptr(|this, _, ctx| {
            let from = this.to_object(ctx)?;
            let o = JsObject::with_object_proto(ctx.intrinsics());
            for key in RECT_KEYS {
                let v = from.get(JsString::from(key), ctx)?;
                define_value(ctx, &o, key, v);
            }
            Ok(o.into())
        });
        crate::platform::define_class(ctx, name, 0, construct, vec![("toJSON", 0, to_json)])?;
    }
    Ok(())
}

const RECT_KEYS: [&str; 8] = [
    "x", "y", "width", "height", "top", "right", "bottom", "left",
];

/// Defines the members of a `DOMRect` for `[x, y, width, height]`.
pub(crate) fn fill_rect(ctx: &mut Context, o: &JsObject, [x, y, w, h]: [f64; 4]) {
    let (right, bottom) = (x + w, y + h);
    let values = [
        x,
        y,
        w,
        h,
        y.min(bottom),
        x.max(right),
        y.max(bottom),
        x.min(right),
    ];
    for (key, v) in RECT_KEYS.into_iter().zip(values) {
        define_value(ctx, o, key, v.into());
    }
}

pub(crate) fn install(ctx: &mut Context) -> JsResult<()> {
    ctx.register_global_class::<Range>()?;
    install_selection(ctx)?;
    install_rects(ctx)
}
