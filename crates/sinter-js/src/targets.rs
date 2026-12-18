//! `DOMException`, `EventTarget` (for objects that are not DOM nodes),
//! `AbortController`/`AbortSignal` and the `Event` subclasses (`MouseEvent`,
//! `KeyboardEvent`, ...).

use boa_engine::class::{Class, ClassBuilder};
use boa_engine::object::FunctionObjectBuilder;
use boa_engine::object::builtins::{JsArray, JsFunction};
use boa_engine::property::{Attribute, PropertyDescriptor};
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsError, JsObject, JsResult, JsString, JsSymbol, JsValue,
    NativeFunction, Trace, js_string,
};

use crate::events;
use crate::host::{call_reporting, js_str, type_error};
use crate::webapi::dom_exception;

fn arg(args: &[JsValue], i: usize) -> JsValue {
    args.get(i).cloned().unwrap_or_default()
}

/// The registered class `T`: `(constructor, prototype)`.
fn class_objects<T: Class>(ctx: &Context) -> Option<(JsObject, JsObject)> {
    ctx.get_global_class::<T>()
        .map(|c| (c.constructor(), c.prototype()))
}

// --- DOMException -----------------------------------------------------------------

#[derive(Debug, Trace, Finalize, JsData)]
struct DomException {
    #[unsafe_ignore_trace]
    message: String,
    #[unsafe_ignore_trace]
    name: String,
}

/// Legacy `code` values of the WebIDL standard.
fn legacy_code(name: &str) -> u16 {
    match name {
        "IndexSizeError" => 1,
        "HierarchyRequestError" => 3,
        "WrongDocumentError" => 4,
        "InvalidCharacterError" => 5,
        "NoModificationAllowedError" => 7,
        "NotFoundError" => 8,
        "NotSupportedError" => 9,
        "InvalidStateError" => 11,
        "SyntaxError" => 12,
        "InvalidModificationError" => 13,
        "NamespaceError" => 14,
        "InvalidAccessError" => 15,
        "TypeMismatchError" => 17,
        "SecurityError" => 18,
        "NetworkError" => 19,
        "AbortError" => 20,
        "URLMismatchError" => 21,
        "QuotaExceededError" => 22,
        "TimeoutError" => 23,
        "InvalidNodeTypeError" => 24,
        "DataCloneError" => 25,
        _ => 0,
    }
}

impl Class for DomException {
    const NAME: &'static str = "DOMException";

    fn data_constructor(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<Self> {
        let text = |v: JsValue, default: &str, ctx: &mut Context| -> JsResult<String> {
            Ok(if v.is_undefined() {
                default.to_owned()
            } else {
                v.to_string(ctx)?.to_std_string_lossy()
            })
        };
        Ok(DomException {
            message: text(arg(args, 0), "", ctx)?,
            name: text(arg(args, 1), "Error", ctx)?,
        })
    }

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        let realm = class.context().realm().clone();
        let getter = |f: fn(&DomException) -> JsValue| {
            NativeFunction::from_copy_closure(move |this, _, _| {
                let o = this
                    .as_object()
                    .ok_or_else(|| type_error("Illegal invocation"))?;
                let e = o
                    .downcast_ref::<DomException>()
                    .ok_or_else(|| type_error("Illegal invocation"))?;
                Ok(f(&e))
            })
            .to_js_function(&realm)
        };
        let name = getter(|e| js_str(&e.name));
        let message = getter(|e| js_str(&e.message));
        let code = getter(|e| legacy_code(&e.name).into());
        class.accessor(
            js_string!("name"),
            Some(name),
            None,
            Attribute::CONFIGURABLE,
        );
        class.accessor(
            js_string!("message"),
            Some(message),
            None,
            Attribute::CONFIGURABLE,
        );
        class.accessor(
            js_string!("code"),
            Some(code),
            None,
            Attribute::CONFIGURABLE,
        );
        class.property(
            JsSymbol::to_string_tag(),
            js_str("DOMException"),
            Attribute::CONFIGURABLE,
        );
        Ok(())
    }
}

// --- EventTarget -------------------------------------------------------------------

#[derive(Debug, Clone, Trace, Finalize)]
struct Listener {
    #[unsafe_ignore_trace]
    ty: String,
    callback: JsValue,
    #[unsafe_ignore_trace]
    capture: bool,
    #[unsafe_ignore_trace]
    once: bool,
}

#[derive(Debug, Default, Trace, Finalize, JsData)]
pub(crate) struct EventTarget {
    listeners: Vec<Listener>,
}

/// Runs `f` on the listener list of a script-made target (`EventTarget`,
/// `AbortSignal`); `None` for other objects (DOM nodes, `window`).
fn listeners<R>(this: &JsValue, f: impl FnOnce(&mut Vec<Listener>) -> R) -> Option<R> {
    let o = this.as_object()?;
    if let Some(mut t) = o.downcast_mut::<EventTarget>() {
        return Some(f(&mut t.listeners));
    }
    if let Some(mut s) = o.downcast_mut::<AbortSignal>() {
        return Some(f(&mut s.listeners));
    }
    None
}

fn add_listener(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let ty = arg(args, 0).to_string(ctx)?.to_std_string_lossy();
    let callback = arg(args, 1);
    if !callback.is_object() {
        return Ok(JsValue::undefined());
    }
    let (capture, once) = events::listener_options(ctx, args.get_or_undefined(2))?;
    let l = Listener {
        ty,
        callback,
        capture,
        once,
    };
    let added = listeners(this, |list| {
        let dup = list
            .iter()
            .any(|x| x.ty == l.ty && x.capture == l.capture && x.callback == l.callback);
        if !dup {
            list.push(l);
        }
    });
    match added {
        Some(()) => Ok(JsValue::undefined()),
        None => events::add_event_listener(this, args, ctx),
    }
}

fn remove_listener(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let ty = arg(args, 0).to_string(ctx)?.to_std_string_lossy();
    let callback = arg(args, 1);
    let (capture, _) = events::listener_options(ctx, args.get_or_undefined(2))?;
    let removed = listeners(this, |list| {
        list.retain(|x| !(x.ty == ty && x.capture == capture && x.callback == callback));
    });
    match removed {
        Some(()) => Ok(JsValue::undefined()),
        None => events::remove_event_listener(this, args, ctx),
    }
}

/// Dispatches `ev` at a script-made target: `on<type>`, then the listeners.
fn dispatch_at(this: &JsValue, ev: &JsObject, ctx: &mut Context) -> JsResult<bool> {
    let ty = ev
        .get(js_string!("type"), ctx)?
        .to_string(ctx)?
        .to_std_string_lossy();
    ev.set(js_string!("target"), this.clone(), false, ctx)?;
    ev.set(js_string!("currentTarget"), this.clone(), false, ctx)?;
    ev.set(js_string!("eventPhase"), 2, false, ctx)?;
    let event: JsValue = ev.clone().into();
    if let Some(o) = this.as_object() {
        let handler = o.get(JsString::from(format!("on{ty}")), ctx)?;
        call_reporting(ctx, &handler, this, std::slice::from_ref(&event));
    }
    let snapshot = listeners(this, |list| {
        list.iter()
            .filter(|l| l.ty == ty)
            .cloned()
            .collect::<Vec<_>>()
    })
    .unwrap_or_default();
    for l in snapshot {
        if events::stop_level(ctx, ev) >= 2 {
            break;
        }
        // A listener removed by an earlier one is skipped; `once` ones go before the call.
        let live = listeners(this, |list| {
            let at = list
                .iter()
                .position(|x| x.ty == l.ty && x.capture == l.capture && x.callback == l.callback);
            if let Some(i) = at
                && l.once
            {
                list.remove(i);
            }
            at.is_some()
        })
        .unwrap_or(false);
        if !live {
            continue;
        }
        if l.callback.is_callable() {
            call_reporting(ctx, &l.callback, this, std::slice::from_ref(&event));
        } else if let Some(o) = l.callback.as_object() {
            let handle = o.get(js_string!("handleEvent"), ctx)?;
            call_reporting(ctx, &handle, &l.callback, std::slice::from_ref(&event));
        }
    }
    ev.set(js_string!("currentTarget"), JsValue::null(), false, ctx)?;
    ev.set(js_string!("eventPhase"), 0, false, ctx)?;
    Ok(!ev.get(js_string!("defaultPrevented"), ctx)?.to_boolean())
}

fn dispatch_event(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    if listeners(this, |_| ()).is_none() {
        return events::dispatch_event_fn(this, args, ctx);
    }
    let ev = arg(args, 0).as_object().ok_or_else(|| {
        type_error("Failed to execute 'dispatchEvent': parameter 1 is not of type 'Event'")
    })?;
    Ok(dispatch_at(this, &ev, ctx)?.into())
}

/// `addEventListener`, `removeEventListener` and `dispatchEvent`.
fn target_methods(class: &mut ClassBuilder<'_>) {
    class.method(
        js_string!("addEventListener"),
        2,
        NativeFunction::from_fn_ptr(add_listener),
    );
    class.method(
        js_string!("removeEventListener"),
        2,
        NativeFunction::from_fn_ptr(remove_listener),
    );
    class.method(
        js_string!("dispatchEvent"),
        1,
        NativeFunction::from_fn_ptr(dispatch_event),
    );
}

impl Class for EventTarget {
    const NAME: &'static str = "EventTarget";

    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Ok(EventTarget::default())
    }

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        target_methods(class);
        Ok(())
    }
}

// --- AbortSignal / AbortController ---------------------------------------------------------

#[derive(Debug, Trace, Finalize, JsData)]
pub(crate) struct AbortSignal {
    listeners: Vec<Listener>,
    #[unsafe_ignore_trace]
    aborted: bool,
    reason: JsValue,
}

impl AbortSignal {
    fn create(ctx: &mut Context) -> JsResult<JsObject> {
        AbortSignal::from_data(
            AbortSignal {
                listeners: Vec::new(),
                aborted: false,
                reason: JsValue::undefined(),
            },
            ctx,
        )
    }

    /// Signals abort with `reason` (an `AbortError` when undefined); fires `abort` once.
    fn abort(signal: &JsObject, reason: JsValue, ctx: &mut Context) -> JsResult<()> {
        if signal
            .downcast_ref::<AbortSignal>()
            .is_none_or(|s| s.aborted)
        {
            return Ok(());
        }
        let reason = if reason.is_undefined() {
            dom_exception(ctx, "signal is aborted without reason", "AbortError").into_opaque(ctx)?
        } else {
            reason
        };
        if let Some(mut s) = signal.downcast_mut::<AbortSignal>() {
            s.aborted = true;
            s.reason = reason;
        }
        let ev = events::make_event(ctx, "abort", false, false, true);
        dispatch_at(&signal.clone().into(), &ev, ctx)?;
        Ok(())
    }

    fn state(this: &JsValue) -> JsResult<(bool, JsValue)> {
        let o = this
            .as_object()
            .ok_or_else(|| type_error("Illegal invocation"))?;
        let s = o
            .downcast_ref::<AbortSignal>()
            .ok_or_else(|| type_error("Illegal invocation"))?;
        Ok((s.aborted, s.reason.clone()))
    }

    /// Native function that aborts `target` with the reason of `source`.
    fn follow(target: &JsObject, source: &JsObject, ctx: &mut Context) -> JsFunction {
        NativeFunction::from_copy_closure_with_captures(
            |_, _, (target, source): &(JsObject, JsObject), ctx| {
                let (_, reason) = AbortSignal::state(&source.clone().into())?;
                AbortSignal::abort(target, reason, ctx)?;
                Ok(JsValue::undefined())
            },
            (target.clone(), source.clone()),
        )
        .to_js_function(ctx.realm())
    }
}

impl Class for AbortSignal {
    const NAME: &'static str = "AbortSignal";

    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(type_error("Illegal constructor"))
    }

    fn object_constructor(
        instance: &JsObject<Self>,
        _: &[JsValue],
        ctx: &mut Context,
    ) -> JsResult<()> {
        instance
            .clone()
            .upcast()
            .set(js_string!("onabort"), JsValue::null(), false, ctx)?;
        Ok(())
    }

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        target_methods(class);
        let realm = class.context().realm().clone();
        let aborted =
            NativeFunction::from_fn_ptr(|this, _, _| Ok(AbortSignal::state(this)?.0.into()))
                .to_js_function(&realm);
        let reason = NativeFunction::from_fn_ptr(|this, _, _| Ok(AbortSignal::state(this)?.1))
            .to_js_function(&realm);
        class.accessor(
            js_string!("aborted"),
            Some(aborted),
            None,
            Attribute::CONFIGURABLE,
        );
        class.accessor(
            js_string!("reason"),
            Some(reason),
            None,
            Attribute::CONFIGURABLE,
        );
        class.method(
            js_string!("throwIfAborted"),
            0,
            NativeFunction::from_fn_ptr(|this, _, _| match AbortSignal::state(this)? {
                (true, reason) => Err(JsError::from_opaque(reason)),
                _ => Ok(JsValue::undefined()),
            }),
        );
        class.static_method(
            js_string!("abort"),
            0,
            NativeFunction::from_fn_ptr(|_, args, ctx| {
                let s = AbortSignal::create(ctx)?;
                AbortSignal::abort(&s, arg(args, 0), ctx)?;
                Ok(s.into())
            }),
        );
        class.static_method(
            js_string!("timeout"),
            1,
            NativeFunction::from_fn_ptr(|_, args, ctx| {
                let ms = arg(args, 0).to_number(ctx)?;
                let s = AbortSignal::create(ctx)?;
                let fire = NativeFunction::from_copy_closure_with_captures(
                    |_, _, s: &JsObject, ctx| {
                        let reason = dom_exception(ctx, "signal timed out", "TimeoutError")
                            .into_opaque(ctx)?;
                        AbortSignal::abort(s, reason, ctx)?;
                        Ok(JsValue::undefined())
                    },
                    s.clone(),
                )
                .to_js_function(ctx.realm());
                let set_timeout = ctx.global_object().get(js_string!("setTimeout"), ctx)?;
                if let Some(f) = set_timeout.as_callable() {
                    f.call(&JsValue::undefined(), &[fire.into(), ms.into()], ctx)?;
                }
                Ok(s.into())
            }),
        );
        class.static_method(
            js_string!("any"),
            1,
            NativeFunction::from_fn_ptr(|_, args, ctx| {
                let result = AbortSignal::create(ctx)?;
                let array = ctx.global_object().get(js_string!("Array"), ctx)?;
                let list = array
                    .as_object()
                    .ok_or_else(|| type_error("Array"))?
                    .get(js_string!("from"), ctx)?
                    .as_callable()
                    .ok_or_else(|| type_error("Array.from"))?
                    .call(&array, &[arg(args, 0)], ctx)?;
                let list = JsArray::from_object(
                    list.as_object().ok_or_else(|| type_error("Array.from"))?,
                )?;
                for i in 0..list.length(ctx)? {
                    let source = list
                        .get(i, ctx)?
                        .as_object()
                        .filter(|o| o.downcast_ref::<AbortSignal>().is_some())
                        .ok_or_else(|| type_error("AbortSignal.any: not an AbortSignal"))?;
                    let (aborted, reason) = AbortSignal::state(&source.clone().into())?;
                    if aborted {
                        AbortSignal::abort(&result, reason, ctx)?;
                        break;
                    }
                    let follow = AbortSignal::follow(&result, &source, ctx);
                    listeners(&source.into(), |l| {
                        l.push(Listener {
                            ty: "abort".to_owned(),
                            callback: follow.into(),
                            capture: false,
                            once: true,
                        });
                    });
                }
                Ok(result.into())
            }),
        );
        Ok(())
    }
}

#[derive(Debug, Trace, Finalize, JsData)]
struct AbortController {
    signal: JsObject,
}

impl Class for AbortController {
    const NAME: &'static str = "AbortController";

    fn data_constructor(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<Self> {
        Ok(AbortController {
            signal: AbortSignal::create(ctx)?,
        })
    }

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        let realm = class.context().realm().clone();
        let signal_of = |this: &JsValue| -> JsResult<JsObject> {
            let o = this
                .as_object()
                .ok_or_else(|| type_error("Illegal invocation"))?;
            let c = o
                .downcast_ref::<AbortController>()
                .ok_or_else(|| type_error("Illegal invocation"))?;
            Ok(c.signal.clone())
        };
        let signal =
            NativeFunction::from_copy_closure(move |this, _, _| Ok(signal_of(this)?.into()))
                .to_js_function(&realm);
        class.accessor(
            js_string!("signal"),
            Some(signal),
            None,
            Attribute::CONFIGURABLE,
        );
        class.method(
            js_string!("abort"),
            0,
            NativeFunction::from_copy_closure(move |this, args, ctx| {
                AbortSignal::abort(&signal_of(this)?, arg(args, 0), ctx)?;
                Ok(JsValue::undefined())
            }),
        );
        Ok(())
    }
}

// --- Event subclasses -----------------------------------------------------------------------

/// Default value of an event field.
#[derive(Clone, Copy)]
enum Def {
    Null,
    Num(f64),
    Bool(bool),
    Str(&'static str),
}

impl Def {
    fn value(self) -> JsValue {
        match self {
            Def::Null => JsValue::null(),
            Def::Num(n) => n.into(),
            Def::Bool(b) => b.into(),
            Def::Str(s) => js_str(s),
        }
    }
}

const MODIFIERS: &[(&str, Def)] = &[
    ("ctrlKey", Def::Bool(false)),
    ("shiftKey", Def::Bool(false)),
    ("altKey", Def::Bool(false)),
    ("metaKey", Def::Bool(false)),
];

/// `(name, parent index, own fields)`; a class without a parent extends `Event`.
type EventClass = (
    &'static str,
    Option<usize>,
    &'static [&'static [(&'static str, Def)]],
);

const EVENT_CLASSES: &[EventClass] = &[
    (
        "UIEvent",
        None,
        &[&[("view", Def::Null), ("detail", Def::Num(0.0))]],
    ),
    (
        "MouseEvent",
        Some(0),
        &[
            MODIFIERS,
            &[
                ("screenX", Def::Num(0.0)),
                ("screenY", Def::Num(0.0)),
                ("clientX", Def::Num(0.0)),
                ("clientY", Def::Num(0.0)),
                ("pageX", Def::Num(0.0)),
                ("pageY", Def::Num(0.0)),
                ("offsetX", Def::Num(0.0)),
                ("offsetY", Def::Num(0.0)),
                ("movementX", Def::Num(0.0)),
                ("movementY", Def::Num(0.0)),
                ("button", Def::Num(0.0)),
                ("buttons", Def::Num(0.0)),
                ("relatedTarget", Def::Null),
            ],
        ],
    ),
    (
        "PointerEvent",
        Some(1),
        &[&[
            ("pointerId", Def::Num(0.0)),
            ("width", Def::Num(1.0)),
            ("height", Def::Num(1.0)),
            ("pressure", Def::Num(0.0)),
            ("pointerType", Def::Str("mouse")),
            ("isPrimary", Def::Bool(true)),
        ]],
    ),
    (
        "WheelEvent",
        Some(1),
        &[&[
            ("deltaX", Def::Num(0.0)),
            ("deltaY", Def::Num(0.0)),
            ("deltaZ", Def::Num(0.0)),
            ("deltaMode", Def::Num(0.0)),
        ]],
    ),
    (
        "KeyboardEvent",
        Some(0),
        &[
            MODIFIERS,
            &[
                ("key", Def::Str("")),
                ("code", Def::Str("")),
                ("location", Def::Num(0.0)),
                ("repeat", Def::Bool(false)),
                ("isComposing", Def::Bool(false)),
                ("keyCode", Def::Num(0.0)),
                ("charCode", Def::Num(0.0)),
                ("which", Def::Num(0.0)),
            ],
        ],
    ),
    ("FocusEvent", Some(0), &[&[("relatedTarget", Def::Null)]]),
    (
        "InputEvent",
        Some(0),
        &[&[
            ("data", Def::Null),
            ("inputType", Def::Str("")),
            ("isComposing", Def::Bool(false)),
        ]],
    ),
    (
        "ErrorEvent",
        None,
        &[&[
            ("message", Def::Str("")),
            ("filename", Def::Str("")),
            ("lineno", Def::Num(0.0)),
            ("colno", Def::Num(0.0)),
            ("error", Def::Null),
        ]],
    ),
    ("PopStateEvent", None, &[&[("state", Def::Null)]]),
    (
        "HashChangeEvent",
        None,
        &[&[("oldURL", Def::Str("")), ("newURL", Def::Str(""))]],
    ),
    (
        "ProgressEvent",
        None,
        &[&[
            ("lengthComputable", Def::Bool(false)),
            ("loaded", Def::Num(0.0)),
            ("total", Def::Num(0.0)),
        ]],
    ),
];

/// Fields of class `i` and its ancestors, ancestors first.
fn event_fields(i: usize) -> Vec<(&'static str, Def)> {
    let (_, parent, own) = EVENT_CLASSES[i];
    let mut out = parent.map(event_fields).unwrap_or_default();
    out.extend(own.iter().flat_map(|group| group.iter().copied()));
    out
}

/// Constructor of `EVENT_CLASSES[i]`: an `Event` with the class prototype and fields.
fn construct_event(
    i: usize,
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let name = EVENT_CLASSES[i].0;
    // As a constructor, `this` is `new.target`.
    let Some(new_target) = this.as_object().filter(JsObject::is_constructor) else {
        return Err(type_error(&format!(
            "Failed to construct '{name}': Please use the 'new' operator"
        )));
    };
    let ev = events::event_constructor(&JsValue::undefined(), args, ctx)?;
    let ev = ev.as_object().ok_or_else(|| type_error("Event"))?;
    let proto = match new_target.get(js_string!("prototype"), ctx)?.as_object() {
        Some(p) => p,
        None => ctx
            .global_object()
            .get(JsString::from(name), ctx)?
            .as_object()
            .ok_or_else(|| type_error(name))?
            .get(js_string!("prototype"), ctx)?
            .as_object()
            .ok_or_else(|| type_error(name))?,
    };
    ev.set_prototype(Some(proto));
    let init = arg(args, 1).as_object();
    for (field, default) in event_fields(i) {
        let key = JsString::from(field);
        let value = match &init {
            Some(o) if o.has_property(key.clone(), ctx)? => o.get(key.clone(), ctx)?,
            _ => default.value(),
        };
        ev.create_data_property_or_throw(key, value, ctx)?;
    }
    Ok(ev.into())
}

fn install_event_classes(ctx: &mut Context) -> JsResult<()> {
    let global = ctx.global_object();
    let event = global
        .get(js_string!("Event"), ctx)?
        .as_object()
        .ok_or_else(|| type_error("Event"))?;
    let event_proto = event
        .get(js_string!("prototype"), ctx)?
        .as_object()
        .ok_or_else(|| type_error("Event.prototype"))?;
    let mut made: Vec<(JsObject, JsObject)> = Vec::new();
    for (i, &(name, parent, _)) in EVENT_CLASSES.iter().enumerate() {
        let (parent_ctor, parent_proto) = match parent {
            Some(p) => made[p].clone(),
            None => (event.clone(), event_proto.clone()),
        };
        let proto = JsObject::with_object_proto(ctx.intrinsics());
        proto.set_prototype(Some(parent_proto));
        let ctor: JsObject = FunctionObjectBuilder::new(
            ctx.realm(),
            NativeFunction::from_copy_closure(move |this, args, ctx| {
                construct_event(i, this, args, ctx)
            }),
        )
        .name(JsString::from(name))
        .length(2)
        .constructor(true)
        .build()
        .into();
        ctor.set_prototype(Some(parent_ctor));
        ctor.define_property_or_throw(
            js_string!("prototype"),
            PropertyDescriptor::builder()
                .value(proto.clone())
                .writable(false)
                .enumerable(false)
                .configurable(false),
            ctx,
        )?;
        proto.define_property_or_throw(
            js_string!("constructor"),
            PropertyDescriptor::builder()
                .value(ctor.clone())
                .writable(true)
                .enumerable(false)
                .configurable(true),
            ctx,
        )?;
        global.set(JsString::from(name), ctor.clone(), false, ctx)?;
        made.push((ctor, proto));
    }
    Ok(())
}

// --- install -----------------------------------------------------------------------------------

pub(crate) fn install(ctx: &mut Context) -> JsResult<()> {
    ctx.register_global_class::<DomException>()?;
    ctx.register_global_class::<EventTarget>()?;
    ctx.register_global_class::<AbortSignal>()?;
    ctx.register_global_class::<AbortController>()?;
    // DOMException.prototype → Error.prototype; AbortSignal → EventTarget.
    let error_proto = ctx.intrinsics().constructors().error().prototype();
    if let Some((_, proto)) = class_objects::<DomException>(ctx) {
        proto.set_prototype(Some(error_proto));
    }
    if let (Some((target, target_proto)), Some((signal, signal_proto))) = (
        class_objects::<EventTarget>(ctx),
        class_objects::<AbortSignal>(ctx),
    ) {
        signal.set_prototype(Some(target));
        signal_proto.set_prototype(Some(target_proto));
    }
    install_event_classes(ctx)?;
    Ok(())
}
