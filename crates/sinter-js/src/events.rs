//! DOM events: listener registry, `Event` objects and dispatch (DOM §2.9, simplified).
//!
//! Supported: capture/target/bubble phases over the node's ancestors and `window`,
//! `once`, `stopPropagation`, `stopImmediatePropagation`, `preventDefault`,
//! `on…` properties and `on…="…"` attributes.

use boa_engine::object::FunctionObjectBuilder;
use boa_engine::{Context, JsArgs, JsObject, JsResult, JsString, JsValue, NativeFunction, Source};
use sinter_dom::NodeId;

use crate::host::{
    arg_string, call_reporting, define_fn, host, js_str, node_of, object_with_proto, protos,
    report, with_doc, wrap,
};

/// Something listeners can be attached to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Target {
    Window,
    Node(NodeId),
}

#[derive(Debug, Clone)]
pub(crate) struct Listener {
    pub ty: String,
    pub callback: JsValue,
    pub capture: bool,
    pub once: bool,
}

impl Listener {
    /// Whether adding a listener with these would add this one again (DOM §2.7).
    fn is(&self, ty: &str, capture: bool, callback: &JsValue) -> bool {
        self.ty == ty && self.capture == capture && self.callback == *callback
    }
}

/// Event types that get an `on…` property on nodes and `window`.
pub(crate) const HANDLER_EVENTS: &[&str] = &[
    "click",
    "dblclick",
    "mousedown",
    "mouseup",
    "mouseover",
    "mouseout",
    "mousemove",
    "keydown",
    "keyup",
    "keypress",
    "input",
    "change",
    "submit",
    "focus",
    "blur",
    "load",
    "error",
    "scroll",
    "resize",
    "abort",
    "canplay",
    "canplaythrough",
    "durationchange",
    "emptied",
    "ended",
    "loadeddata",
    "loadedmetadata",
    "loadstart",
    "pause",
    "play",
    "playing",
    "progress",
    "ratechange",
    "seeked",
    "seeking",
    "stalled",
    "suspend",
    "timeupdate",
    "volumechange",
    "waiting",
];

pub(crate) fn target_of(ctx: &mut Context, this: &JsValue) -> Target {
    node_of(ctx, this).map_or(Target::Window, Target::Node)
}

fn target_value(ctx: &mut Context, t: Target) -> JsValue {
    match t {
        Target::Window => ctx.global_object().into(),
        Target::Node(id) => wrap(ctx, id),
    }
}

pub(crate) fn listener_options(ctx: &mut Context, v: &JsValue) -> JsResult<(bool, bool)> {
    if let Some(o) = v.as_object() {
        let capture = o.get(JsString::from("capture"), ctx)?.to_boolean();
        let once = o.get(JsString::from("once"), ctx)?.to_boolean();
        Ok((capture, once))
    } else {
        Ok((v.to_boolean(), false))
    }
}

/// `addEventListener(type, callback, options)` for nodes and `window`.
pub(crate) fn add_event_listener(
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let ty = arg_string(args, 0, ctx)?;
    let callback = args.get_or_undefined(1).clone();
    if callback.is_null_or_undefined() {
        return Ok(JsValue::undefined());
    }
    let (capture, once) = listener_options(ctx, args.get_or_undefined(2))?;
    let target = target_of(ctx, this);
    let h = host(ctx);
    let mut h = h.borrow_mut();
    let listeners = h.listeners.entry(target).or_default();
    if !listeners.iter().any(|l| l.is(&ty, capture, &callback)) {
        listeners.push(Listener {
            ty,
            callback,
            capture,
            once,
        });
    }
    Ok(JsValue::undefined())
}

pub(crate) fn remove_event_listener(
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let ty = arg_string(args, 0, ctx)?;
    let callback = args.get_or_undefined(1).clone();
    let (capture, _) = listener_options(ctx, args.get_or_undefined(2))?;
    let target = target_of(ctx, this);
    forget(ctx, target, &ty, capture, &callback);
    Ok(JsValue::undefined())
}

fn forget(ctx: &Context, target: Target, ty: &str, capture: bool, callback: &JsValue) {
    if let Some(listeners) = host(ctx).borrow_mut().listeners.get_mut(&target) {
        listeners.retain(|l| !l.is(ty, capture, callback));
    }
}

/// `dispatchEvent(event)`: returns `!defaultPrevented`.
pub(crate) fn dispatch_event_fn(
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let event = args
        .get_or_undefined(0)
        .as_object()
        .ok_or_else(|| crate::host::type_error("dispatchEvent needs an Event"))?;
    let target = target_of(ctx, this);
    dispatch(ctx, target, &event).map(JsValue::from)
}

/// Builds an `Event` object.
pub(crate) fn make_event(
    ctx: &mut Context,
    ty: &str,
    bubbles: bool,
    cancelable: bool,
    trusted: bool,
) -> JsObject {
    let proto = protos(ctx).event;
    let ev = object_with_proto(ctx, &proto);
    let since = host(ctx).borrow().started.elapsed().as_secs_f64() * 1000.0;
    let set = |ctx: &mut Context, k: &str, v: JsValue| {
        ev.create_data_property_or_throw(JsString::from(k), v, ctx)
            .expect("fresh event object");
    };
    set(ctx, "type", js_str(ty));
    set(ctx, "bubbles", bubbles.into());
    set(ctx, "cancelable", cancelable.into());
    set(ctx, "defaultPrevented", false.into());
    set(ctx, "isTrusted", trusted.into());
    set(ctx, "target", JsValue::null());
    set(ctx, "currentTarget", JsValue::null());
    set(ctx, "eventPhase", 0.into());
    set(ctx, "timeStamp", since.into());
    ev
}

/// `Event.prototype`.
pub(crate) fn event_proto(ctx: &mut Context) -> JsObject {
    let proto = JsObject::with_object_proto(ctx.intrinsics());
    define_fn(
        ctx,
        &proto,
        "preventDefault",
        0,
        NativeFunction::from_fn_ptr(|this, _, ctx| {
            if let Some(o) = this.as_object()
                && o.get(JsString::from("cancelable"), ctx)?.to_boolean()
            {
                o.set(JsString::from("defaultPrevented"), true, false, ctx)?;
            }
            Ok(JsValue::undefined())
        }),
    );
    define_fn(
        ctx,
        &proto,
        "stopPropagation",
        0,
        NativeFunction::from_fn_ptr(|this, _, ctx| set_stop(this, ctx, 1)),
    );
    define_fn(
        ctx,
        &proto,
        "stopImmediatePropagation",
        0,
        NativeFunction::from_fn_ptr(|this, _, ctx| set_stop(this, ctx, 2)),
    );
    define_fn(
        ctx,
        &proto,
        "initEvent",
        1,
        NativeFunction::from_fn_ptr(|this, args, ctx| {
            init_event(this, args, ctx)?;
            Ok(JsValue::undefined())
        }),
    );
    // `CustomEvent` shares this prototype.
    define_fn(
        ctx,
        &proto,
        "initCustomEvent",
        1,
        NativeFunction::from_fn_ptr(|this, args, ctx| {
            if let Some(ev) = init_event(this, args, ctx)? {
                let detail = args.get(3).cloned().unwrap_or(JsValue::null());
                ev.create_data_property_or_throw(JsString::from("detail"), detail, ctx)?;
            }
            Ok(JsValue::undefined())
        }),
    );
    for (name, value) in PHASES {
        crate::host::define_value(ctx, &proto, name, value.into());
    }
    proto
}

const PHASES: [(&str, i32); 4] = [
    ("NONE", 0),
    ("CAPTURING_PHASE", 1),
    ("AT_TARGET", 2),
    ("BUBBLING_PHASE", 3),
];

/// `event.initEvent(type, bubbles, cancelable)` (DOM §2.9). Returns the event,
/// or `None` when it is being dispatched and must not change.
pub(crate) fn init_event(
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<Option<JsObject>> {
    let ev = this
        .as_object()
        .ok_or_else(|| crate::host::type_error("Illegal invocation"))?;
    let ty = arg_string(args, 0, ctx)?;
    if ev
        .get(JsString::from("eventPhase"), ctx)?
        .as_number()
        .is_some_and(|p| p != 0.0)
    {
        return Ok(None);
    }
    for (key, value) in [
        ("type", js_str(&ty)),
        ("bubbles", args.get_or_undefined(1).to_boolean().into()),
        ("cancelable", args.get_or_undefined(2).to_boolean().into()),
        ("defaultPrevented", false.into()),
        ("isTrusted", false.into()),
        ("target", JsValue::null()),
    ] {
        ev.create_data_property_or_throw(JsString::from(key), value, ctx)?;
    }
    let stop = host(ctx).borrow().stop_key.clone();
    ev.set(stop, 0, false, ctx)?;
    Ok(Some(ev))
}

/// `document.createEvent(interface)`: an event to be set up with `init*Event`.
pub(crate) fn create_event(ctx: &mut Context, interface: &str) -> JsResult<JsValue> {
    let class = match interface.to_ascii_lowercase().as_str() {
        "event" | "events" | "htmlevents" | "svgevents" => "Event",
        "customevent" => "CustomEvent",
        "uievent" | "uievents" => "UIEvent",
        "mouseevent" | "mouseevents" => "MouseEvent",
        "keyboardevent" => "KeyboardEvent",
        "focusevent" => "FocusEvent",
        "hashchangeevent" => "HashChangeEvent",
        _ => {
            return Err(crate::webapi::dom_exception(
                ctx,
                &format!("createEvent: '{interface}' is not supported"),
                "NotSupportedError",
            ));
        }
    };
    if matches!(class, "Event" | "CustomEvent") {
        return event_constructor(&JsValue::undefined(), &[js_str("")], ctx);
    }
    let ctor = ctx.global_object().get(JsString::from(class), ctx)?;
    let ctor = ctor
        .as_object()
        .ok_or_else(|| crate::host::type_error(class))?;
    Ok(ctor.construct(&[js_str("")], None, ctx)?.into())
}

fn set_stop(this: &JsValue, ctx: &mut Context, level: u8) -> JsResult<JsValue> {
    if let Some(o) = this.as_object() {
        let key = host(ctx).borrow().stop_key.clone();
        let cur = o.get(key.clone(), ctx)?.as_number().unwrap_or(0.0);
        o.set(key, f64::from(level).max(cur), false, ctx)?;
    }
    Ok(JsValue::undefined())
}

pub(crate) fn stop_level(ctx: &mut Context, ev: &JsObject) -> u8 {
    let key = host(ctx).borrow().stop_key.clone();
    ev.get(key, ctx)
        .ok()
        .and_then(|v| v.as_number())
        .unwrap_or(0.0) as u8
}

/// `new Event(type, init)` / `new CustomEvent(type, init)`.
pub(crate) fn event_constructor(
    _this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let ty = arg_string(args, 0, ctx)?;
    let init = args.get_or_undefined(1);
    let (mut bubbles, mut cancelable, mut detail) = (false, false, JsValue::null());
    if let Some(o) = init.as_object() {
        bubbles = o.get(JsString::from("bubbles"), ctx)?.to_boolean();
        cancelable = o.get(JsString::from("cancelable"), ctx)?.to_boolean();
        detail = o.get(JsString::from("detail"), ctx)?;
    }
    let ev = make_event(ctx, &ty, bubbles, cancelable, false);
    ev.create_data_property_or_throw(JsString::from("detail"), detail, ctx)?;
    Ok(ev.into())
}

/// Compiled `on<type>="…"` attribute handler of a node, cached per source text.
fn attribute_handler(ctx: &mut Context, id: NodeId, ty: &str) -> Option<JsValue> {
    let src = with_doc(ctx, |d| d.attr(id, &format!("on{ty}")).map(str::to_owned))?;
    let key = (id, ty.to_owned());
    if let Some((cached_src, f)) = host(ctx).borrow().attr_handlers.get(&key)
        && *cached_src == src
    {
        return Some(f.clone());
    }
    let code = format!("(function (event) {{\n{src}\n}})");
    match ctx.eval(Source::from_bytes(code.as_bytes())) {
        Ok(f) => {
            host(ctx)
                .borrow_mut()
                .attr_handlers
                .insert(key, (src, f.clone()));
            Some(f)
        }
        Err(e) => {
            report(ctx, &e);
            None
        }
    }
}

fn invoke(ctx: &mut Context, target: Target, ev: &JsObject, ty: &str, phase: u8) {
    let current = target_value(ctx, target);
    let _ = ev.set(JsString::from("currentTarget"), current.clone(), false, ctx);
    let _ = ev.set(JsString::from("eventPhase"), phase, false, ctx);
    // Phase 1 = capturing, 2 = at target, 3 = bubbling.
    let snapshot: Vec<Listener> = host(ctx)
        .borrow()
        .listeners
        .get(&target)
        .into_iter()
        .flatten()
        .filter(|l| {
            l.ty == ty
                && match phase {
                    1 => l.capture,
                    3 => !l.capture,
                    _ => true,
                }
        })
        .cloned()
        .collect();
    let ev_val: JsValue = ev.clone().into();
    for l in snapshot {
        if l.once {
            forget(ctx, target, &l.ty, l.capture, &l.callback);
        }
        if l.callback.as_callable().is_some() {
            call_reporting(ctx, &l.callback, &current, std::slice::from_ref(&ev_val));
        } else if let Some(o) = l.callback.as_object() {
            match o.get(JsString::from("handleEvent"), ctx) {
                Ok(f) => call_reporting(ctx, &f, &l.callback, std::slice::from_ref(&ev_val)),
                Err(e) => report(ctx, &e),
            }
        }
        if stop_level(ctx, ev) >= 2 {
            return;
        }
    }
    if phase == 1 {
        return;
    }
    // Event handler (property, else content attribute).
    let prop = host(ctx)
        .borrow()
        .handlers
        .get(&(target, ty.to_owned()))
        .cloned();
    let handler = match (prop, target) {
        (Some(h), _) => Some(h),
        (None, Target::Node(id)) => attribute_handler(ctx, id, ty),
        (None, Target::Window) => None,
    };
    if let Some(h) = handler
        && let Some(f) = h.as_callable()
    {
        let args = std::slice::from_ref(&ev_val);
        match crate::profile::script(ctx, |ctx| f.call(&current, args, ctx)) {
            // `return false` cancels the event (HTML §8.1.8.1).
            Ok(v) if v.as_boolean() == Some(false) => {
                let _ = ev.set(JsString::from("defaultPrevented"), true, false, ctx);
            }
            Ok(_) => {}
            Err(e) => report(ctx, &e),
        }
    }
}

/// Dispatches `ev` at `target`. Returns `true` unless `preventDefault()` was called.
pub(crate) fn dispatch(ctx: &mut Context, target: Target, ev: &JsObject) -> JsResult<bool> {
    let ty = ev.get(JsString::from("type"), ctx)?.to_string(ctx)?;
    let ty = ty.to_std_string_escaped();
    let bubbles = ev.get(JsString::from("bubbles"), ctx)?.to_boolean();
    let target_val = target_value(ctx, target);
    ev.set(JsString::from("target"), target_val, false, ctx)?;

    // Propagation path: target, ancestors, then window when connected.
    let mut path = vec![target];
    if let Target::Node(id) = target {
        let (ancestors, connected) = with_doc(ctx, |d| {
            let mut v = Vec::new();
            let mut cur = d.node(id).parent;
            while let Some(p) = cur {
                v.push(p);
                cur = d.node(p).parent;
            }
            (v, d.is_connected(id))
        });
        path.extend(ancestors.into_iter().map(Target::Node));
        // The document has no parent for `load` (DOM §4.5): `window` hears only its own.
        if connected && ty != "load" {
            path.push(Target::Window);
        }
    }

    for &t in path[1..].iter().rev() {
        invoke(ctx, t, ev, &ty, 1);
        if stop_level(ctx, ev) > 0 {
            return finish(ctx, ev);
        }
    }
    invoke(ctx, target, ev, &ty, 2);
    if bubbles {
        for &t in &path[1..] {
            if stop_level(ctx, ev) > 0 {
                break;
            }
            invoke(ctx, t, ev, &ty, 3);
        }
    }
    finish(ctx, ev)
}

fn finish(ctx: &mut Context, ev: &JsObject) -> JsResult<bool> {
    ev.set(JsString::from("currentTarget"), JsValue::null(), false, ctx)?;
    ev.set(JsString::from("eventPhase"), 0, false, ctx)?;
    Ok(!ev
        .get(JsString::from("defaultPrevented"), ctx)?
        .to_boolean())
}

/// Defines `on<type>` accessors for every [`HANDLER_EVENTS`] entry on `obj`.
pub(crate) fn define_handler_props(ctx: &mut Context, obj: &JsObject) {
    for &ty in HANDLER_EVENTS {
        let get = NativeFunction::from_copy_closure(move |this, _, ctx| {
            let t = target_of(ctx, this);
            Ok(host(ctx)
                .borrow()
                .handlers
                .get(&(t, ty.to_owned()))
                .cloned()
                .unwrap_or(JsValue::null()))
        });
        let set = NativeFunction::from_copy_closure(move |this, args, ctx| {
            let t = target_of(ctx, this);
            let v = args.get_or_undefined(0).clone();
            let h = host(ctx);
            let mut h = h.borrow_mut();
            if v.as_callable().is_some() {
                h.handlers.insert((t, ty.to_owned()), v);
            } else {
                h.handlers.remove(&(t, ty.to_owned()));
            }
            Ok(JsValue::undefined())
        });
        crate::host::define_accessor(ctx, obj, &format!("on{ty}"), get, Some(set));
    }
}

/// Global `Event`/`CustomEvent` constructors.
pub(crate) fn install_constructors(ctx: &mut Context) {
    let realm = ctx.realm().clone();
    let proto = protos(ctx).event;
    for name in ["Event", "CustomEvent"] {
        let ctor =
            FunctionObjectBuilder::new(&realm, NativeFunction::from_fn_ptr(event_constructor))
                .name(JsString::from(name))
                .length(1)
                .constructor(true)
                .build();
        let _ = ctor.set(JsString::from("prototype"), proto.clone(), false, ctx);
        for (phase, value) in PHASES {
            crate::host::define_value(ctx, &ctor, phase, value.into());
        }
        let _ = ctx.register_global_property(
            JsString::from(name),
            ctor,
            boa_engine::property::Attribute::all(),
        );
    }
}
