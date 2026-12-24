//! `IntersectionObserver` and `ResizeObserver`.
//!
//! After every layout and scroll the embedder reports, a timer task compares each
//! observed element with what was last delivered, and calls the observer with the
//! changes. An element without a box waits for the first layout after `observe()`,
//! since scripts often observe elements they have just added.
//!
//! Limits: sizes are border boxes (also as `contentRect`), and overflow clipping
//! between the target and the root is ignored. Without an embedder that lays out,
//! everything counts as visible.

use boa_engine::object::builtins::JsArray;
use boa_engine::property::PropertyDescriptor;
use boa_engine::{
    Context, Finalize, JsData, JsObject, JsResult, JsString, JsValue, NativeFunction, Trace,
    js_string,
};
use sinter_dom::NodeId;
use std::time::Instant;

use crate::geometry::dom_rect;
use crate::host::{Host, Timer, host, js_str, node_of, report, type_error};
use crate::platform::{
    arg, call_method, callback_arg, define_class, global, items, new_target_proto,
};

/// x, y, width, height.
type Rect = [f32; 4];

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Intersection,
    Resize,
}

/// What an observer was last told about a target.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Seen {
    /// Nothing yet; holds the layout count when the observation started.
    Nothing(u32),
    Size(f32, f32),
    /// Whether it intersects, and how many thresholds its visible share reaches.
    Visible(bool, usize),
}

#[derive(Debug, Trace, Finalize)]
struct Observation {
    target: JsObject,
    #[unsafe_ignore_trace]
    node: NodeId,
    #[unsafe_ignore_trace]
    seen: Seen,
}

#[derive(Debug, Trace, Finalize, JsData)]
struct Observer {
    callback: JsObject,
    targets: Vec<Observation>,
    /// The scroll container of an `IntersectionObserver`; `None` is the viewport.
    #[unsafe_ignore_trace]
    root: Option<NodeId>,
    /// `rootMargin`: top, right, bottom, left as (px, fraction of the root's size).
    #[unsafe_ignore_trace]
    margin: [(f32, f32); 4],
    #[unsafe_ignore_trace]
    thresholds: Vec<f32>,
    #[unsafe_ignore_trace]
    kind: Kind,
}

/// One change to deliver.
struct Change {
    target: JsObject,
    /// Relative to the viewport.
    rect: Rect,
    visible: Rect,
    ratio: f32,
    intersects: bool,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Intersection => "IntersectionObserver",
            Self::Resize => "ResizeObserver",
        }
    }

    fn entry_class(self) -> &'static str {
        match self {
            Self::Intersection => "IntersectionObserverEntry",
            Self::Resize => "ResizeObserverEntry",
        }
    }

    /// Members of the entry, `target` aside.
    fn entry_members(self) -> &'static [&'static str] {
        match self {
            Self::Intersection => &[
                "isIntersecting",
                "intersectionRatio",
                "boundingClientRect",
                "intersectionRect",
                "rootBounds",
                "time",
            ],
            Self::Resize => &[
                "contentRect",
                "borderBoxSize",
                "contentBoxSize",
                "devicePixelContentBoxSize",
            ],
        }
    }
}

fn observer_of(this: &JsValue) -> JsResult<JsObject> {
    this.as_object()
        .filter(|o| o.downcast_ref::<Observer>().is_some())
        .ok_or_else(|| type_error("Illegal invocation"))
}

/// Queues a check of all observers unless one is queued already.
pub(crate) fn schedule(h: &mut Host) {
    if h.observers.is_empty() || h.observer_check_queued {
        return;
    }
    h.observer_check_queued = true;
    h.next_timer += 1;
    let timer = Timer {
        due: Instant::now(),
        every: None,
        callback: h.observer_check.clone(),
        args: Vec::new(),
        nesting: 0,
        idle: None,
    };
    h.timers.insert(h.next_timer, timer);
}

/// The timer task: delivers what changed since the last check.
fn check(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let observers = {
        let h = host(ctx);
        let mut h = h.borrow_mut();
        h.observer_check_queued = false;
        h.observers.clone()
    };
    for observer in observers {
        let changes = changes(&observer, ctx);
        if !changes.is_empty()
            && let Err(e) = deliver(&observer, changes, ctx)
        {
            report(ctx, &e);
        }
    }
    Ok(JsValue::undefined())
}

fn changes(observer: &JsObject, ctx: &Context) -> Vec<Change> {
    let Some(mut guard) = observer.downcast_mut::<Observer>() else {
        return Vec::new();
    };
    let o = &mut *guard;
    let host = host(ctx);
    let viewport = {
        let (w, h) = host.borrow().viewport;
        [0.0, 0.0, w, h]
    };
    let layouts = host.borrow().layouts;
    // The box of an element relative to the viewport.
    let box_of = |node: NodeId| -> Option<Rect> {
        let h = host.borrow();
        let [x, y, w, height] = *h.boxes.get(&node)?;
        Some([x - h.scroll.0, y - h.scroll.1, w, height])
    };
    let root = match o.root {
        Some(el) => box_of(el),
        None => Some(viewport),
    };
    let root = root.map(|r| expand(r, &o.margin));
    let mut out = Vec::new();
    for t in &mut o.targets {
        let rect = box_of(t.node);
        if let (None, Seen::Nothing(since)) = (rect, t.seen)
            && layouts > 0
            && layouts <= since
        {
            continue;
        }
        let r = rect.unwrap_or_default();
        let (seen, visible, ratio, intersects) = match o.kind {
            Kind::Resize => {
                // An element without a box is reported once it gets one.
                if layouts > 0 && r[2] + r[3] == 0.0 && matches!(t.seen, Seen::Nothing(_)) {
                    continue;
                }
                (Seen::Size(r[2], r[3]), r, 1.0, true)
            }
            Kind::Intersection => {
                let part = match (rect, root) {
                    _ if layouts == 0 => Some(r),
                    (Some(r), Some(root)) => intersection(r, root),
                    _ => None,
                };
                let area = r[2] * r[3];
                let ratio = match part {
                    Some(p) if area > 0.0 => (p[2] * p[3] / area).min(1.0),
                    Some(_) => 1.0,
                    None => 0.0,
                };
                let reached = o.thresholds.iter().filter(|t| **t <= ratio).count();
                let reached = if part.is_some() { reached } else { 0 };
                let seen = Seen::Visible(part.is_some(), reached);
                (seen, part.unwrap_or_default(), ratio, part.is_some())
            }
        };
        if t.seen != seen {
            t.seen = seen;
            out.push(Change {
                target: t.target.clone(),
                rect: r,
                visible,
                ratio,
                intersects,
            });
        }
    }
    out
}

fn expand([x, y, w, h]: Rect, margin: &[(f32, f32); 4]) -> Rect {
    let px = |i: usize, size: f32| margin[i].0 + margin[i].1 * size;
    let (top, right, bottom, left) = (px(0, h), px(1, w), px(2, h), px(3, w));
    [x - left, y - top, w + left + right, h + top + bottom]
}

/// The common part of two boxes; touching edges count.
fn intersection(a: Rect, b: Rect) -> Option<Rect> {
    let (x, y) = (a[0].max(b[0]), a[1].max(b[1]));
    let w = (a[0] + a[2]).min(b[0] + b[2]) - x;
    let h = (a[1] + a[3]).min(b[1] + b[3]) - y;
    (w >= 0.0 && h >= 0.0).then_some([x, y, w, h])
}

fn deliver(observer: &JsObject, changes: Vec<Change>, ctx: &mut Context) -> JsResult<()> {
    let (callback, kind) = {
        let Some(o) = observer.downcast_ref::<Observer>() else {
            return Ok(());
        };
        (o.callback.clone(), o.kind)
    };
    let class = global(kind.entry_class(), ctx)?;
    let proto = class
        .as_object()
        .map(|c| c.get(js_string!("prototype"), ctx))
        .transpose()?
        .and_then(|p| p.as_object());
    let proto = proto.unwrap_or_else(|| ctx.intrinsics().constructors().object().prototype());
    let mut entries: Vec<JsValue> = Vec::new();
    for c in changes {
        let rect: JsValue = dom_rect(ctx, c.rect).into();
        let entry = JsObject::with_null_proto();
        entry.set_prototype(Some(proto.clone()));
        let set = |k: &str, v: JsValue, ctx: &mut Context| {
            entry.create_data_property_or_throw(JsString::from(k), v, ctx)
        };
        set("target", c.target.into(), ctx)?;
        match kind {
            Kind::Intersection => {
                let now = call_method(&global("performance", ctx)?, "now", &[], ctx)?;
                let visible = dom_rect(ctx, c.visible).into();
                set("isIntersecting", c.intersects.into(), ctx)?;
                set("intersectionRatio", f64::from(c.ratio).into(), ctx)?;
                set("boundingClientRect", rect, ctx)?;
                set("intersectionRect", visible, ctx)?;
                set("rootBounds", JsValue::null(), ctx)?;
                set("time", now, ctx)?;
            }
            Kind::Resize => {
                let size = JsObject::with_object_proto(ctx.intrinsics());
                for (k, v) in [("inlineSize", c.rect[2]), ("blockSize", c.rect[3])] {
                    size.set(JsString::from(k), f64::from(v), false, ctx)?;
                }
                let sizes: JsValue = JsArray::from_iter([size.into()], ctx).into();
                set("contentRect", rect, ctx)?;
                for k in [
                    "borderBoxSize",
                    "contentBoxSize",
                    "devicePixelContentBoxSize",
                ] {
                    set(k, sizes.clone(), ctx)?;
                }
            }
        }
        entries.push(entry.into());
    }
    let entries = JsArray::from_iter(entries, ctx);
    let this: JsValue = observer.clone().into();
    callback.call(&this, &[entries.into(), this.clone()], ctx)?;
    Ok(())
}

fn observe(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let observer = observer_of(this)?;
    let target = arg(args, 0)
        .as_object()
        .ok_or_else(|| type_error("observe: target must be an Element"))?;
    let node = node_of(ctx, &arg(args, 0))
        .ok_or_else(|| type_error("observe: target must be an Element"))?;
    let host = host(ctx);
    let mut h = host.borrow_mut();
    if let Some(mut o) = observer.downcast_mut::<Observer>() {
        if o.targets
            .iter()
            .any(|t| JsObject::equals(&t.target, &target))
        {
            return Ok(JsValue::undefined());
        }
        o.targets.push(Observation {
            target,
            node,
            seen: Seen::Nothing(h.layouts),
        });
    }
    if !h.observers.iter().any(|o| JsObject::equals(o, &observer)) {
        h.observers.push(observer);
    }
    schedule(&mut h);
    Ok(JsValue::undefined())
}

/// Stops observing the targets `gone` accepts; an idle observer is forgotten.
fn stop(this: &JsValue, gone: impl Fn(&JsObject) -> bool, ctx: &Context) -> JsResult<JsValue> {
    let observer = observer_of(this)?;
    let idle = observer.downcast_mut::<Observer>().is_none_or(|mut o| {
        o.targets.retain(|t| !gone(&t.target));
        o.targets.is_empty()
    });
    if idle {
        let h = host(ctx);
        let mut h = h.borrow_mut();
        h.observers.retain(|o| !JsObject::equals(o, &observer));
    }
    Ok(JsValue::undefined())
}

fn unobserve(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let target = arg(args, 0).as_object();
    stop(
        this,
        |t| target.as_ref().is_some_and(|x| JsObject::equals(t, x)),
        ctx,
    )
}

fn disconnect(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    stop(this, |_| true, ctx)
}

fn no_records(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok(JsArray::new(ctx)?.into())
}

/// `rootMargin`: one to four lengths in px or percent, as in `margin`.
fn parse_margin(text: &str) -> Option<[(f32, f32); 4]> {
    let sides: Option<Vec<(f32, f32)>> = text
        .split_ascii_whitespace()
        .map(|t| {
            if let Some(p) = t.strip_suffix('%') {
                p.parse().ok().map(|p: f32| (0.0, p / 100.0))
            } else if let Some(p) = t.strip_suffix("px") {
                p.parse().ok().map(|p| (p, 0.0))
            } else {
                (t == "0").then_some((0.0, 0.0))
            }
        })
        .collect();
    Some(match sides?[..] {
        [] => [(0.0, 0.0); 4],
        [a] => [a; 4],
        [a, b] => [a, b, a, b],
        [a, b, c] => [a, b, c, b],
        [a, b, c, d] => [a, b, c, d],
        _ => return None,
    })
}

fn construct(this: &JsValue, args: &[JsValue], kind: Kind, ctx: &mut Context) -> JsResult<JsValue> {
    let proto = new_target_proto(this, kind.name(), ctx)?;
    let mut observer = Observer {
        callback: callback_arg(args, kind.name())?,
        targets: Vec::new(),
        root: None,
        margin: Default::default(),
        thresholds: Vec::new(),
        kind,
    };
    if kind == Kind::Resize {
        return Ok(JsObject::from_proto_and_data(proto, observer).into());
    }
    let options = arg(args, 1).as_object();
    let opt = |k: &str, ctx: &mut Context| -> JsResult<JsValue> {
        match &options {
            Some(o) => o.get(JsString::from(k), ctx),
            None => Ok(JsValue::undefined()),
        }
    };
    let root = opt("root", ctx)?.as_object();
    let margin = match opt("rootMargin", ctx)? {
        m if m.is_undefined() => "0px".to_owned(),
        m => m.to_string(ctx)?.to_std_string_lossy(),
    };
    let threshold = opt("threshold", ctx)?;
    let thresholds = if threshold.as_object().is_some_and(|o| o.is_array()) {
        items(&threshold, ctx)?
    } else if threshold.is_undefined() {
        vec![0.into()]
    } else {
        vec![threshold]
    };
    for t in &thresholds {
        observer.thresholds.push(t.to_number(ctx)? as f32);
    }
    observer.margin = parse_margin(&margin).ok_or_else(|| {
        crate::webapi::dom_exception(
            ctx,
            "rootMargin must be in pixels or percent",
            "SyntaxError",
        )
    })?;
    // The document as root means the viewport.
    observer.root = root
        .clone()
        .and_then(|r| node_of(ctx, &r.into()))
        .filter(|n| crate::host::with_doc(ctx, |d| d.local_name(*n).is_some()));
    let obj = JsObject::from_proto_and_data(proto, observer);
    let thresholds: JsValue = JsArray::from_iter(thresholds, ctx).into();
    for (k, v) in [
        ("root", root.map_or_else(JsValue::null, Into::into)),
        ("rootMargin", js_str(&margin)),
        ("thresholds", thresholds),
    ] {
        obj.define_property_or_throw(
            JsString::from(k),
            PropertyDescriptor::builder()
                .value(v)
                .writable(false)
                .enumerable(true)
                .configurable(true),
            ctx,
        )?;
    }
    Ok(obj.into())
}

pub(crate) fn install(ctx: &mut Context) -> JsResult<()> {
    let check = NativeFunction::from_fn_ptr(check).to_js_function(ctx.realm());
    host(ctx).borrow_mut().observer_check = check.into();
    for kind in [Kind::Intersection, Kind::Resize] {
        let name = kind.entry_class();
        let illegal = NativeFunction::from_fn_ptr(|_, _, _| Err(type_error("Illegal constructor")));
        define_class(ctx, name, 0, illegal, Vec::new())?;
        // Polyfills look for the members on the prototype (`"intersectionRatio" in
        // IntersectionObserverEntry.prototype`) and replace the observer without them.
        let class = global(name, ctx)?.to_object(ctx)?;
        let proto = class.get(js_string!("prototype"), ctx)?.to_object(ctx)?;
        for member in ["target"].iter().chain(kind.entry_members()) {
            let none = NativeFunction::from_fn_ptr(|_, _, _| Ok(JsValue::undefined()));
            crate::host::define_accessor(ctx, &proto, member, none, None);
        }
        let mut methods = vec![
            ("observe", 1, NativeFunction::from_fn_ptr(observe)),
            ("unobserve", 1, NativeFunction::from_fn_ptr(unobserve)),
            ("disconnect", 0, NativeFunction::from_fn_ptr(disconnect)),
        ];
        let constructor = match kind {
            Kind::Intersection => {
                methods.push(("takeRecords", 0, NativeFunction::from_fn_ptr(no_records)));
                NativeFunction::from_fn_ptr(|this, args, ctx| {
                    construct(this, args, Kind::Intersection, ctx)
                })
            }
            Kind::Resize => NativeFunction::from_fn_ptr(|this, args, ctx| {
                construct(this, args, Kind::Resize, ctx)
            }),
        };
        define_class(ctx, kind.name(), 1, constructor, methods)?;
    }
    Ok(())
}
