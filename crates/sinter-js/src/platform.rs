//! `structuredClone`, `HTMLElement.prototype.dataset`, the observers
//! (`IntersectionObserver`, `ResizeObserver`, `MutationObserver`) and
//! `customElements`.

use boa_engine::object::builtins::{JsArray, JsFunction, JsPromise, JsProxy};
use boa_engine::property::PropertyDescriptor;
use boa_engine::{
    Context, Finalize, JsData, JsObject, JsResult, JsString, JsValue, NativeFunction, Trace,
    js_string,
};

use sinter_dom::{Mutation, NodeId};

use crate::host::{
    define_fn, host, js_str, node_of, report, type_error, with_doc, with_doc_mut, wrap, wrap_opt,
};
use crate::webapi::dom_exception;

fn arg(args: &[JsValue], i: usize) -> JsValue {
    args.get(i).cloned().unwrap_or_default()
}

fn global(name: &str, ctx: &mut Context) -> JsResult<JsValue> {
    ctx.global_object().get(JsString::from(name), ctx)
}

/// `obj[name](...args)`.
fn call_method(
    obj: &JsValue,
    name: &str,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let o = obj.as_object().ok_or_else(|| type_error(name))?;
    let f = o.get(JsString::from(name), ctx)?;
    f.as_callable()
        .ok_or_else(|| type_error(&format!("{name} is not a function")))?
        .call(obj, args, ctx)
}

/// `new globalThis[name](...args)`.
fn construct(name: &str, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let ctor = global(name, ctx)?;
    let ctor = ctor
        .as_object()
        .filter(JsObject::is_constructor)
        .ok_or_else(|| type_error(name))?;
    Ok(ctor.construct(args, None, ctx)?.into())
}

/// The items of an iterable, through `Array.from`.
fn items(v: &JsValue, ctx: &mut Context) -> JsResult<Vec<JsValue>> {
    let arr = call_method(&global("Array", ctx)?, "from", std::slice::from_ref(v), ctx)?;
    let arr = JsArray::from_object(arr.as_object().ok_or_else(|| type_error("Array.from"))?)?;
    (0..arr.length(ctx)?).map(|i| arr.get(i, ctx)).collect()
}

fn instance_of(v: &JsValue, ctor: &str, ctx: &mut Context) -> JsResult<bool> {
    let c = global(ctor, ctx)?;
    if !c.is_callable() {
        return Ok(false);
    }
    v.instance_of(&c, ctx)
}

// --- structuredClone -----------------------------------------------------------------

struct Cloner {
    /// Originals and their copies, for shared and cyclic references.
    seen: Vec<(JsObject, JsObject)>,
}

impl Cloner {
    fn fail(what: &str, ctx: &mut Context) -> boa_engine::JsError {
        dom_exception(
            ctx,
            &format!("{what} could not be cloned."),
            "DataCloneError",
        )
    }

    fn remember(&mut self, from: &JsObject, to: &JsValue) {
        if let Some(to) = to.as_object() {
            self.seen.push((from.clone(), to));
        }
    }

    fn clone(&mut self, v: &JsValue, ctx: &mut Context) -> JsResult<JsValue> {
        if v.is_symbol() {
            return Err(Self::fail("Symbol", ctx));
        }
        let Some(o) = v.as_object() else {
            return Ok(v.clone());
        };
        if o.is_callable() {
            return Err(Self::fail("Function", ctx));
        }
        if let Some((_, copy)) = self
            .seen
            .iter()
            .find(|(from, _)| JsObject::equals(from, &o))
        {
            return Ok(copy.clone().into());
        }
        // Blobs are immutable: the copy shares their bytes.
        if let Some(b) = crate::blob::blob_of(v) {
            return Ok(crate::blob::new_blob(b.bytes.to_vec(), &b.ty, ctx)?.into());
        }
        if o.is_array() {
            let out = JsArray::new(ctx)?;
            self.remember(&o, &out.clone().into());
            let len = o.get(js_string!("length"), ctx)?.to_length(ctx)?;
            for i in 0..len {
                let x = self.clone(&o.get(i, ctx)?, ctx)?;
                out.set(i, x, true, ctx)?;
            }
            return Ok(out.into());
        }
        let out = if instance_of(v, "Date", ctx)? {
            let t = call_method(v, "getTime", &[], ctx)?;
            construct("Date", &[t], ctx)?
        } else if instance_of(v, "RegExp", ctx)? {
            let source = o.get(js_string!("source"), ctx)?;
            let flags = o.get(js_string!("flags"), ctx)?;
            construct("RegExp", &[source, flags], ctx)?
        } else if instance_of(v, "ArrayBuffer", ctx)? {
            call_method(v, "slice", &[0.into()], ctx)?
        } else if call_method(
            &global("ArrayBuffer", ctx)?,
            "isView",
            std::slice::from_ref(v),
            ctx,
        )?
        .to_boolean()
        {
            let buffer = o.get(js_string!("buffer"), ctx)?;
            let start = o.get(js_string!("byteOffset"), ctx)?.to_number(ctx)?;
            let len = o.get(js_string!("byteLength"), ctx)?.to_number(ctx)?;
            let copy = call_method(&buffer, "slice", &[start.into(), (start + len).into()], ctx)?;
            let ctor = o.get(js_string!("constructor"), ctx)?;
            ctor.as_object()
                .filter(JsObject::is_constructor)
                .ok_or_else(|| Self::fail("ArrayBufferView", ctx))?
                .construct(&[copy], None, ctx)?
                .into()
        } else if instance_of(v, "Map", ctx)? {
            let out = construct("Map", &[], ctx)?;
            self.remember(&o, &out);
            for entry in items(v, ctx)? {
                let e = entry.as_object().ok_or_else(|| type_error("Map entry"))?;
                let k = self.clone(&e.get(0, ctx)?, ctx)?;
                let x = self.clone(&e.get(1, ctx)?, ctx)?;
                call_method(&out, "set", &[k, x], ctx)?;
            }
            return Ok(out);
        } else if instance_of(v, "Set", ctx)? {
            let out = construct("Set", &[], ctx)?;
            self.remember(&o, &out);
            for x in items(v, ctx)? {
                let x = self.clone(&x, ctx)?;
                call_method(&out, "add", &[x], ctx)?;
            }
            return Ok(out);
        } else if instance_of(v, "Error", ctx)? {
            // Standard error types keep their constructor; anything else becomes `Error`.
            let name = o
                .get(js_string!("name"), ctx)?
                .to_string(ctx)?
                .to_std_string_lossy();
            let kind = match name.as_str() {
                "EvalError" | "RangeError" | "ReferenceError" | "SyntaxError" | "TypeError"
                | "URIError" => name.as_str(),
                _ => "Error",
            };
            let message = o.get(js_string!("message"), ctx)?;
            construct(kind, &[message], ctx)?
        } else if node_of(ctx, v).is_some() {
            return Err(Self::fail("Node", ctx));
        } else {
            let object_proto = ctx.intrinsics().constructors().object().prototype();
            let plain = match o.prototype() {
                None => true,
                Some(p) => JsObject::equals(&p, &object_proto),
            };
            if !plain {
                let tag = call_method(
                    &object_proto.get(js_string!("toString"), ctx)?,
                    "call",
                    std::slice::from_ref(v),
                    ctx,
                )?
                .to_string(ctx)?
                .to_std_string_lossy();
                return Err(Self::fail(&tag, ctx));
            }
            let out = JsObject::with_object_proto(ctx.intrinsics());
            self.remember(&o, &out.clone().into());
            for key in items(
                &call_method(
                    &global("Object", ctx)?,
                    "keys",
                    std::slice::from_ref(v),
                    ctx,
                )?,
                ctx,
            )? {
                let k = key.to_string(ctx)?;
                let x = self.clone(&o.get(k.clone(), ctx)?, ctx)?;
                out.create_data_property_or_throw(k, x, ctx)?;
            }
            return Ok(out.into());
        };
        self.remember(&o, &out);
        Ok(out)
    }
}

fn structured_clone(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    clone_value(&arg(args, 0), ctx)
}

/// The structured clone of `v` (`postMessage`, `structuredClone`).
pub(crate) fn clone_value(v: &JsValue, ctx: &mut Context) -> JsResult<JsValue> {
    Cloner { seen: Vec::new() }.clone(v, ctx)
}

// --- dataset -------------------------------------------------------------------------------

/// Proxy target of an element's `dataset`: holds the element.
#[derive(Debug, Trace, Finalize, JsData)]
struct DatasetTarget {
    element: JsObject,
}

/// `fooBar` → `data-foo-bar`; `None` for names the standard rejects.
fn data_attr(prop: &str) -> Option<String> {
    if prop
        .as_bytes()
        .windows(2)
        .any(|w| w[0] == b'-' && w[1].is_ascii_lowercase())
    {
        return None;
    }
    let mut out = String::from("data-");
    for c in prop.chars() {
        if c.is_ascii_uppercase() {
            out.push('-');
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    Some(out)
}

/// `data-foo-bar` → `fooBar`.
fn data_prop(attr: &str) -> Option<String> {
    let rest = attr.strip_prefix("data-")?;
    let mut out = String::new();
    let mut chars = rest.chars().peekable();
    while let Some(c) = chars.next() {
        match chars.peek() {
            Some(&n) if c == '-' && n.is_ascii_lowercase() => {
                out.push(n.to_ascii_uppercase());
                chars.next();
            }
            _ => out.push(c),
        }
    }
    Some(out)
}

/// `(element, attribute name)` for a trap's `(target, property)` arguments.
fn dataset_key(args: &[JsValue]) -> Option<(JsValue, String)> {
    let target = arg(args, 0).as_object()?;
    let element: JsValue = target
        .downcast_ref::<DatasetTarget>()?
        .element
        .clone()
        .into();
    let prop = arg(args, 1);
    let name = prop.as_string()?.to_std_string_lossy();
    Some((element, data_attr(&name)?))
}

fn dataset_get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let Some((el, attr)) = dataset_key(args) else {
        return Ok(JsValue::undefined());
    };
    if call_method(&el, "hasAttribute", &[js_str(&attr)], ctx)?.to_boolean() {
        call_method(&el, "getAttribute", &[js_str(&attr)], ctx)
    } else {
        Ok(JsValue::undefined())
    }
}

fn dataset_set(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let Some((el, attr)) = dataset_key(args) else {
        return Err(dom_exception(
            ctx,
            "invalid dataset property name",
            "SyntaxError",
        ));
    };
    let value = arg(args, 2).to_string(ctx)?;
    call_method(&el, "setAttribute", &[js_str(&attr), value.into()], ctx)?;
    Ok(true.into())
}

fn dataset_has(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let Some((el, attr)) = dataset_key(args) else {
        return Ok(false.into());
    };
    call_method(&el, "hasAttribute", &[js_str(&attr)], ctx)
}

fn dataset_delete(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    if let Some((el, attr)) = dataset_key(args) {
        call_method(&el, "removeAttribute", &[js_str(&attr)], ctx)?;
    }
    Ok(true.into())
}

fn dataset_keys(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let target = arg(args, 0)
        .as_object()
        .ok_or_else(|| type_error("dataset"))?;
    let el: JsValue = target
        .downcast_ref::<DatasetTarget>()
        .ok_or_else(|| type_error("dataset"))?
        .element
        .clone()
        .into();
    let names = items(&call_method(&el, "getAttributeNames", &[], ctx)?, ctx)?;
    let mut keys = Vec::new();
    for n in names {
        let n = n.to_string(ctx)?.to_std_string_lossy();
        if let Some(p) = data_prop(&n)
            && !keys.contains(&p)
        {
            keys.push(p);
        }
    }
    Ok(JsArray::from_iter(keys.iter().map(|k| js_str(k)), ctx).into())
}

fn dataset_descriptor(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let value = dataset_get(&JsValue::undefined(), args, ctx)?;
    if value.is_undefined() {
        return Ok(JsValue::undefined());
    }
    let d = JsObject::with_object_proto(ctx.intrinsics());
    d.set(js_string!("value"), value, false, ctx)?;
    for flag in ["writable", "enumerable", "configurable"] {
        d.set(JsString::from(flag), true, false, ctx)?;
    }
    Ok(d.into())
}

/// `element.dataset`: a proxy over the element's `data-*` attributes.
fn dataset(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let Some(id) = node_of(ctx, this) else {
        return Ok(JsValue::undefined());
    };
    if with_doc(ctx, |d| d.local_name(id).is_none()) {
        return Ok(JsValue::undefined());
    }
    let element = this.as_object().ok_or_else(|| type_error("dataset"))?;
    let target = JsObject::from_proto_and_data(None, DatasetTarget { element });
    let proxy: JsProxy = JsProxy::builder(target)
        .get(dataset_get)
        .set(dataset_set)
        .has(dataset_has)
        .delete_property(dataset_delete)
        .own_keys(dataset_keys)
        .get_own_property_descriptor(dataset_descriptor)
        .build(ctx)?;
    Ok(proxy.into())
}

fn install_dataset(ctx: &mut Context) -> JsResult<()> {
    let Some(proto) = global("HTMLElement", ctx)?
        .as_object()
        .map(|c| c.get(js_string!("prototype"), ctx))
        .transpose()?
        .and_then(|p| p.as_object())
    else {
        return Ok(());
    };
    let getter = NativeFunction::from_fn_ptr(dataset).to_js_function(ctx.realm());
    proto.define_property_or_throw(
        js_string!("dataset"),
        PropertyDescriptor::builder()
            .get(getter)
            .enumerable(true)
            .configurable(true),
        ctx,
    )?;
    Ok(())
}

// --- Observers ---------------------------------------------------------------------------
// There is no live layout feedback yet: IntersectionObserver reports every target as
// fully visible once, and ResizeObserver reports each target's size once.

#[derive(Debug, Clone, Copy, PartialEq)]
enum ObserverKind {
    Intersection,
    Resize,
}

#[derive(Debug, Trace, Finalize, JsData)]
struct Observer {
    callback: JsObject,
    targets: Vec<JsObject>,
    #[unsafe_ignore_trace]
    kind: ObserverKind,
}

fn observer_of(this: &JsValue) -> JsResult<JsObject> {
    this.as_object()
        .filter(|o| o.downcast_ref::<Observer>().is_some())
        .ok_or_else(|| type_error("Illegal invocation"))
}

/// The one report an observer makes for `target` after `observe`.
fn report_once(observer: &JsObject, target: &JsObject, ctx: &mut Context) -> JsResult<()> {
    let (live, callback, kind) = {
        let Some(o) = observer.downcast_ref::<Observer>() else {
            return Ok(());
        };
        (
            o.targets.iter().any(|t| JsObject::equals(t, target)),
            o.callback.clone(),
            o.kind,
        )
    };
    if !live {
        return Ok(());
    }
    let el: JsValue = target.clone().into();
    let rect = call_method(&el, "getBoundingClientRect", &[], ctx)?;
    let entry = JsObject::with_object_proto(ctx.intrinsics());
    let set = |k: &str, v: JsValue, ctx: &mut Context| entry.set(JsString::from(k), v, false, ctx);
    set("target", el, ctx)?;
    match kind {
        ObserverKind::Intersection => {
            let now = call_method(&global("performance", ctx)?, "now", &[], ctx)?;
            set("isIntersecting", true.into(), ctx)?;
            set("intersectionRatio", 1.into(), ctx)?;
            set("boundingClientRect", rect.clone(), ctx)?;
            set("intersectionRect", rect, ctx)?;
            set("rootBounds", JsValue::null(), ctx)?;
            set("time", now, ctx)?;
        }
        ObserverKind::Resize => {
            let r = rect.as_object().ok_or_else(|| type_error("rect"))?;
            let size = JsObject::with_object_proto(ctx.intrinsics());
            size.set(
                js_string!("inlineSize"),
                r.get(js_string!("width"), ctx)?,
                false,
                ctx,
            )?;
            size.set(
                js_string!("blockSize"),
                r.get(js_string!("height"), ctx)?,
                false,
                ctx,
            )?;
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
    let entries = JsArray::from_iter([entry.into()], ctx);
    callback.call(
        &observer.clone().into(),
        &[entries.into(), observer.clone().into()],
        ctx,
    )?;
    Ok(())
}

fn observe(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let observer = observer_of(this)?;
    let target = arg(args, 0)
        .as_object()
        .ok_or_else(|| type_error("observe: target must be an Element"))?;
    {
        let Some(mut o) = observer.downcast_mut::<Observer>() else {
            return Ok(JsValue::undefined());
        };
        if o.targets.iter().any(|t| JsObject::equals(t, &target)) {
            return Ok(JsValue::undefined());
        }
        o.targets.push(target.clone());
    }
    let fire = NativeFunction::from_copy_closure_with_captures(
        |_, _, (observer, target): &(JsObject, JsObject), ctx| {
            report_once(observer, target, ctx)?;
            Ok(JsValue::undefined())
        },
        (observer, target),
    )
    .to_js_function(ctx.realm());
    let set_timeout = global("setTimeout", ctx)?;
    if let Some(f) = set_timeout.as_callable() {
        f.call(&JsValue::undefined(), &[fire.into(), 0.into()], ctx)?;
    }
    Ok(JsValue::undefined())
}

fn unobserve(this: &JsValue, args: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let observer = observer_of(this)?;
    if let (Some(target), Some(mut o)) = (
        arg(args, 0).as_object(),
        observer.downcast_mut::<Observer>(),
    ) {
        o.targets.retain(|t| !JsObject::equals(t, &target));
    }
    Ok(JsValue::undefined())
}

fn disconnect(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    if let Some(mut o) = observer_of(this)?.downcast_mut::<Observer>() {
        o.targets.clear();
    }
    Ok(JsValue::undefined())
}

fn no_records(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok(JsArray::new(ctx)?.into())
}

/// `new.target.prototype` of a native constructor call (`this` is `new.target`).
fn new_target_proto(this: &JsValue, name: &str, ctx: &mut Context) -> JsResult<JsObject> {
    let new_target = this
        .as_object()
        .filter(JsObject::is_constructor)
        .ok_or_else(|| {
            type_error(&format!(
                "Failed to construct '{name}': Please use the 'new' operator"
            ))
        })?;
    new_target
        .get(js_string!("prototype"), ctx)?
        .as_object()
        .ok_or_else(|| type_error(name))
}

fn callback_arg(args: &[JsValue], name: &str) -> JsResult<JsObject> {
    arg(args, 0)
        .as_object()
        .filter(JsObject::is_callable)
        .ok_or_else(|| type_error(&format!("{name}: callback must be a function")))
}

fn construct_observer(
    this: &JsValue,
    args: &[JsValue],
    kind: ObserverKind,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let name = match kind {
        ObserverKind::Intersection => "IntersectionObserver",
        ObserverKind::Resize => "ResizeObserver",
    };
    let proto = new_target_proto(this, name, ctx)?;
    let callback = callback_arg(args, name)?;
    let obj = JsObject::from_proto_and_data(
        proto,
        Observer {
            callback,
            targets: Vec::new(),
            kind,
        },
    );
    if kind == ObserverKind::Intersection {
        let options = arg(args, 1).as_object();
        let opt = |k: &str, ctx: &mut Context| -> JsResult<JsValue> {
            match &options {
                Some(o) => o.get(JsString::from(k), ctx),
                None => Ok(JsValue::undefined()),
            }
        };
        let root = opt("root", ctx)?;
        let margin = opt("rootMargin", ctx)?;
        let threshold = opt("threshold", ctx)?;
        let root = if root.is_undefined() {
            JsValue::null()
        } else {
            root
        };
        let margin = if margin.is_undefined() {
            js_str("0px")
        } else {
            margin.to_string(ctx)?.into()
        };
        let thresholds = if threshold.as_object().is_some_and(|o| o.is_array()) {
            items(&threshold, ctx)?
        } else if threshold.is_undefined() {
            vec![0.into()]
        } else {
            vec![threshold]
        };
        let thresholds: JsValue = JsArray::from_iter(thresholds, ctx).into();
        for (k, v) in [
            ("root", root),
            ("rootMargin", margin),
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
    }
    Ok(obj.into())
}

/// Defines `globalThis[name]` as a constructor with `methods` on its prototype.
fn define_class(
    ctx: &mut Context,
    name: &str,
    length: usize,
    constructor: NativeFunction,
    methods: Vec<(&str, usize, NativeFunction)>,
) -> JsResult<()> {
    let proto = JsObject::with_object_proto(ctx.intrinsics());
    for (m, len, f) in methods {
        define_fn(ctx, &proto, m, len, f);
    }
    let ctor: JsObject = boa_engine::object::FunctionObjectBuilder::new(ctx.realm(), constructor)
        .name(JsString::from(name))
        .length(length)
        .constructor(true)
        .build()
        .into();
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
    ctx.global_object()
        .set(JsString::from(name), ctor, false, ctx)?;
    Ok(())
}

fn install_observers(ctx: &mut Context) -> JsResult<()> {
    let methods = |intersection: bool| {
        let mut m = vec![
            ("observe", 1, NativeFunction::from_fn_ptr(observe)),
            ("unobserve", 1, NativeFunction::from_fn_ptr(unobserve)),
            ("disconnect", 0, NativeFunction::from_fn_ptr(disconnect)),
        ];
        if intersection {
            m.push(("takeRecords", 0, NativeFunction::from_fn_ptr(no_records)));
        }
        m
    };
    define_class(
        ctx,
        "IntersectionObserver",
        1,
        NativeFunction::from_fn_ptr(|this, args, ctx| {
            construct_observer(this, args, ObserverKind::Intersection, ctx)
        }),
        methods(true),
    )?;
    define_class(
        ctx,
        "ResizeObserver",
        1,
        NativeFunction::from_fn_ptr(|this, args, ctx| {
            construct_observer(this, args, ObserverKind::Resize, ctx)
        }),
        methods(false),
    )?;
    define_class(
        ctx,
        "MutationObserver",
        1,
        NativeFunction::from_fn_ptr(construct_mutation_observer),
        vec![
            ("observe", 1, NativeFunction::from_fn_ptr(mutation_observe)),
            (
                "disconnect",
                0,
                NativeFunction::from_fn_ptr(mutation_disconnect),
            ),
            (
                "takeRecords",
                0,
                NativeFunction::from_fn_ptr(mutation_take_records),
            ),
        ],
    )
}

// --- MutationObserver ------------------------------------------------------------------------
// Mutations are recorded by the document (`sinter_dom::Mutation`), matched against observer
// registrations as they happen (so a later move of the target does not change who is told),
// and delivered to callbacks in one microtask (DOM §4.3).

#[derive(Debug, Clone, Default)]
struct MutationOptions {
    child_list: bool,
    attributes: bool,
    character_data: bool,
    subtree: bool,
    attribute_old_value: bool,
    character_data_old_value: bool,
    attribute_filter: Option<Vec<String>>,
}

impl MutationOptions {
    /// Whether these options ask for `m`; `Some(true)` when they also want its old value.
    fn wants(&self, m: &Mutation) -> Option<bool> {
        match m {
            Mutation::ChildList { .. } => self.child_list.then_some(false),
            Mutation::Attribute { name, .. } => (self.attributes
                && self
                    .attribute_filter
                    .as_ref()
                    .is_none_or(|f| f.iter().any(|n| n == name)))
            .then_some(self.attribute_old_value),
            Mutation::CharacterData { .. } => {
                self.character_data.then_some(self.character_data_old_value)
            }
        }
    }
}

#[derive(Debug, Trace, Finalize, JsData)]
struct MutationObserverData {
    callback: JsObject,
    #[unsafe_ignore_trace]
    registrations: Vec<(NodeId, MutationOptions)>,
    /// Queued records, each with whether its old value is reported.
    #[unsafe_ignore_trace]
    records: Vec<(Mutation, bool)>,
}

fn mutation_target(m: &Mutation) -> NodeId {
    match m {
        Mutation::ChildList { target, .. }
        | Mutation::Attribute { target, .. }
        | Mutation::CharacterData { target, .. } => *target,
    }
}

/// Queues `mutations` on the observers registered for them and schedules delivery.
pub(crate) fn queue_mutations(ctx: &mut Context, mutations: Vec<Mutation>) {
    let h = host(ctx);
    let observers = h.borrow().mutation_observers.clone();
    let mut queued = false;
    for m in &mutations {
        let target = mutation_target(m);
        for obs in &observers {
            let Some(mut o) = obs.downcast_mut::<MutationObserverData>() else {
                continue;
            };
            // One record per observer, with the old value if any matching registration wants it.
            let mut want: Option<bool> = None;
            for (node, opts) in &o.registrations {
                let applies = *node == target
                    || (opts.subtree
                        && with_doc(ctx, |d| d.is_inclusive_descendant(target, *node)));
                if applies && let Some(old) = opts.wants(m) {
                    want = Some(want.unwrap_or(false) || old);
                }
            }
            if let Some(old) = want {
                o.records.push((m.clone(), old));
                queued = true;
            }
        }
    }
    if !queued || std::mem::replace(&mut h.borrow_mut().mutation_delivery_queued, true) {
        return;
    }
    let deliver = NativeFunction::from_fn_ptr(|_, _, ctx| {
        deliver_mutations(ctx);
        Ok(JsValue::undefined())
    })
    .to_js_function(ctx.realm());
    let scheduled = JsPromise::resolve(JsValue::undefined(), ctx)
        .and_then(|p| p.then(Some(deliver), None, ctx));
    if let Err(e) = scheduled {
        h.borrow_mut().mutation_delivery_queued = false;
        report(ctx, &e);
    }
}

fn deliver_mutations(ctx: &mut Context) {
    let h = host(ctx);
    h.borrow_mut().mutation_delivery_queued = false;
    let observers = h.borrow().mutation_observers.clone();
    for obs in observers {
        let (callback, records) = {
            let Some(mut o) = obs.downcast_mut::<MutationObserverData>() else {
                continue;
            };
            (o.callback.clone(), std::mem::take(&mut o.records))
        };
        if records.is_empty() {
            continue;
        }
        let list = record_list(ctx, records);
        if let Err(e) = callback.call(&obs.clone().into(), &[list, obs.clone().into()], ctx) {
            report(ctx, &e);
        }
    }
}

fn record_list(ctx: &mut Context, records: Vec<(Mutation, bool)>) -> JsValue {
    let values: Vec<JsValue> = records
        .into_iter()
        .map(|(m, old)| record_object(ctx, m, old).into())
        .collect();
    JsArray::from_iter(values, ctx).into()
}

/// A `MutationRecord` (DOM §4.3.5) as a plain object.
fn record_object(ctx: &mut Context, m: Mutation, with_old: bool) -> JsObject {
    let nodes = |ctx: &mut Context, ids: Vec<NodeId>| -> JsValue {
        let values: Vec<JsValue> = ids.into_iter().map(|id| wrap(ctx, id)).collect();
        JsArray::from_iter(values, ctx).into()
    };
    let (kind, target, added, removed, prev, next, name, old) = match m {
        Mutation::ChildList {
            target,
            added,
            removed,
            previous_sibling,
            next_sibling,
        } => (
            "childList",
            target,
            added,
            removed,
            previous_sibling,
            next_sibling,
            None,
            None,
        ),
        Mutation::Attribute {
            target,
            name,
            old_value,
        } => (
            "attributes",
            target,
            Vec::new(),
            Vec::new(),
            None,
            None,
            Some(name),
            old_value.filter(|_| with_old),
        ),
        Mutation::CharacterData { target, old_value } => (
            "characterData",
            target,
            Vec::new(),
            Vec::new(),
            None,
            None,
            None,
            with_old.then_some(old_value),
        ),
    };
    let fields = [
        ("type", js_str(kind)),
        ("target", wrap(ctx, target)),
        ("addedNodes", nodes(ctx, added)),
        ("removedNodes", nodes(ctx, removed)),
        ("previousSibling", wrap_opt(ctx, prev)),
        ("nextSibling", wrap_opt(ctx, next)),
        (
            "attributeName",
            name.map_or(JsValue::null(), |n| js_str(&n)),
        ),
        ("attributeNamespace", JsValue::null()),
        ("oldValue", old.map_or(JsValue::null(), |v| js_str(&v))),
    ];
    let record = JsObject::with_object_proto(ctx.intrinsics());
    for (k, v) in fields {
        let _ = record.set(JsString::from(k), v, false, ctx);
    }
    record
}

fn mutation_observer_of(this: &JsValue) -> JsResult<JsObject> {
    this.as_object()
        .filter(|o| o.downcast_ref::<MutationObserverData>().is_some())
        .ok_or_else(|| type_error("Illegal invocation"))
}

fn construct_mutation_observer(
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let proto = new_target_proto(this, "MutationObserver", ctx)?;
    let callback = callback_arg(args, "MutationObserver")?;
    Ok(JsObject::from_proto_and_data(
        proto,
        MutationObserverData {
            callback,
            registrations: Vec::new(),
            records: Vec::new(),
        },
    )
    .into())
}

fn mutation_options(v: &JsValue, ctx: &mut Context) -> JsResult<MutationOptions> {
    const ERR: &str = "Failed to execute 'observe' on 'MutationObserver': ";
    let get = |k: &str, ctx: &mut Context| -> JsResult<JsValue> {
        match v.as_object() {
            Some(o) => o.get(JsString::from(k), ctx),
            None => Ok(JsValue::undefined()),
        }
    };
    let flag = |k: &str, ctx: &mut Context| -> JsResult<Option<bool>> {
        let v = get(k, ctx)?;
        Ok((!v.is_undefined()).then(|| v.to_boolean()))
    };
    let attributes = flag("attributes", ctx)?;
    let character_data = flag("characterData", ctx)?;
    let attribute_old_value = flag("attributeOldValue", ctx)?.unwrap_or(false);
    let character_data_old_value = flag("characterDataOldValue", ctx)?.unwrap_or(false);
    let filter = get("attributeFilter", ctx)?;
    let attribute_filter = if filter.is_undefined() {
        None
    } else {
        let mut names = Vec::new();
        for n in items(&filter, ctx)? {
            names.push(n.to_string(ctx)?.to_std_string_escaped());
        }
        Some(names)
    };
    let wants_attributes = attribute_old_value || attribute_filter.is_some();
    if attributes == Some(false) && wants_attributes {
        return Err(type_error(&format!(
            "{ERR}The options object may only set 'attributeOldValue' or 'attributeFilter' \
             when 'attributes' is true or not present."
        )));
    }
    if character_data == Some(false) && character_data_old_value {
        return Err(type_error(&format!(
            "{ERR}The options object may only set 'characterDataOldValue' when \
             'characterData' is true or not present."
        )));
    }
    let options = MutationOptions {
        child_list: flag("childList", ctx)?.unwrap_or(false),
        attributes: attributes.unwrap_or(wants_attributes),
        character_data: character_data.unwrap_or(character_data_old_value),
        subtree: flag("subtree", ctx)?.unwrap_or(false),
        attribute_old_value,
        character_data_old_value,
        attribute_filter,
    };
    if !(options.child_list || options.attributes || options.character_data) {
        return Err(type_error(&format!(
            "{ERR}The options object must set at least one of 'attributes', 'characterData', \
             or 'childList' to true."
        )));
    }
    Ok(options)
}

fn mutation_observe(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let observer = mutation_observer_of(this)?;
    let target = node_of(ctx, &arg(args, 0)).ok_or_else(|| {
        type_error(
            "Failed to execute 'observe' on 'MutationObserver': parameter 1 is not of type 'Node'.",
        )
    })?;
    let options = mutation_options(&arg(args, 1), ctx)?;
    if let Some(mut o) = observer.downcast_mut::<MutationObserverData>() {
        match o.registrations.iter_mut().find(|(n, _)| *n == target) {
            Some(r) => r.1 = options,
            None => o.registrations.push((target, options)),
        }
    }
    let h = host(ctx);
    let mut h = h.borrow_mut();
    if !h
        .mutation_observers
        .iter()
        .any(|o| JsObject::equals(o, &observer))
    {
        h.mutation_observers.push(observer);
    }
    h.doc.record_mutations(true);
    Ok(JsValue::undefined())
}

fn mutation_disconnect(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let observer = mutation_observer_of(this)?;
    if let Some(mut o) = observer.downcast_mut::<MutationObserverData>() {
        o.registrations.clear();
        o.records.clear();
    }
    let h = host(ctx);
    let mut h = h.borrow_mut();
    h.mutation_observers
        .retain(|o| !JsObject::equals(o, &observer));
    if h.mutation_observers.is_empty() {
        h.doc.record_mutations(false);
    }
    Ok(JsValue::undefined())
}

fn mutation_take_records(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let observer = mutation_observer_of(this)?;
    let records = observer
        .downcast_mut::<MutationObserverData>()
        .map(|mut o| std::mem::take(&mut o.records))
        .unwrap_or_default();
    Ok(record_list(ctx, records))
}

// --- DOMParser -------------------------------------------------------------------------------

/// `DOMParser.parseFromString` (HTML §8.5.1). Every supported type is parsed as HTML: there
/// is no XML parser yet, so XML documents lose case and namespace information.
fn parse_from_string(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let source = arg(args, 0).to_string(ctx)?.to_std_string_lossy();
    let ty = arg(args, 1).to_string(ctx)?.to_std_string_lossy();
    if !matches!(
        ty.as_str(),
        "text/html" | "text/xml" | "application/xml" | "application/xhtml+xml" | "image/svg+xml"
    ) {
        return Err(type_error(&format!(
            "Failed to execute 'parseFromString' on 'DOMParser': The provided value '{ty}' is \
             not a valid enum value of type DOMParserSupportedType."
        )));
    }
    let doc = with_doc_mut(ctx, |d| d.parse_detached(&source));
    Ok(wrap(ctx, doc))
}

fn install_dom_parser(ctx: &mut Context) -> JsResult<()> {
    define_class(
        ctx,
        "DOMParser",
        0,
        NativeFunction::from_fn_ptr(|this, _, ctx| {
            let proto = new_target_proto(this, "DOMParser", ctx)?;
            let obj = JsObject::with_object_proto(ctx.intrinsics());
            obj.set_prototype(Some(proto));
            Ok(obj.into())
        }),
        vec![(
            "parseFromString",
            2,
            NativeFunction::from_fn_ptr(parse_from_string),
        )],
    )
}

// --- customElements --------------------------------------------------------------------------

#[derive(Debug, Default, Trace, Finalize, JsData)]
struct Registry {
    defined: Vec<(String, JsObject)>,
    /// `whenDefined` promises still waiting: `(name, resolve)`.
    waiting: Vec<(String, JsFunction)>,
}

fn registry<R>(this: &JsValue, f: impl FnOnce(&mut Registry) -> R) -> JsResult<R> {
    let o = this
        .as_object()
        .ok_or_else(|| type_error("Illegal invocation"))?;
    let mut r = o
        .downcast_mut::<Registry>()
        .ok_or_else(|| type_error("Illegal invocation"))?;
    Ok(f(&mut r))
}

/// A valid custom element name (simplified): a lower-case ASCII letter first and a hyphen.
fn valid_element_name(name: &str) -> bool {
    const RESERVED: &[&str] = &[
        "annotation-xml",
        "color-profile",
        "font-face",
        "font-face-src",
        "font-face-uri",
        "font-face-format",
        "font-face-name",
        "missing-glyph",
    ];
    name.starts_with(|c: char| c.is_ascii_lowercase())
        && name.contains('-')
        && !name.chars().any(|c| c.is_ascii_uppercase())
        && !RESERVED.contains(&name)
}

fn ce_define(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let name = arg(args, 0).to_string(ctx)?.to_std_string_lossy();
    let ctor = arg(args, 1)
        .as_object()
        .filter(JsObject::is_constructor)
        .ok_or_else(|| {
            type_error("customElements.define: the second argument must be a constructor")
        })?;
    if !valid_element_name(&name) {
        return Err(dom_exception(
            ctx,
            &format!("'{name}' is not a valid custom element name"),
            "SyntaxError",
        ));
    }
    let resolved = registry(this, |r| {
        if r.defined
            .iter()
            .any(|(n, c)| *n == name || JsObject::equals(c, &ctor))
        {
            return None;
        }
        r.defined.push((name.clone(), ctor.clone()));
        let (ready, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut r.waiting)
            .into_iter()
            .partition(|(n, _)| *n == name);
        r.waiting = rest;
        Some(ready)
    })?;
    let Some(ready) = resolved else {
        return Err(dom_exception(
            ctx,
            &format!("'{name}' has already been defined"),
            "NotSupportedError",
        ));
    };
    for (_, resolve) in ready {
        resolve.call(&JsValue::undefined(), &[ctor.clone().into()], ctx)?;
    }
    Ok(JsValue::undefined())
}

fn ce_get(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let name = arg(args, 0).to_string(ctx)?.to_std_string_lossy();
    registry(this, |r| {
        r.defined
            .iter()
            .find(|(n, _)| *n == name)
            .map_or(JsValue::undefined(), |(_, c)| c.clone().into())
    })
}

fn ce_get_name(this: &JsValue, args: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let Some(ctor) = arg(args, 0).as_object() else {
        return Ok(JsValue::null());
    };
    registry(this, |r| {
        r.defined
            .iter()
            .find(|(_, c)| JsObject::equals(c, &ctor))
            .map_or(JsValue::null(), |(n, _)| js_str(n))
    })
}

fn ce_when_defined(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let name = arg(args, 0).to_string(ctx)?.to_std_string_lossy();
    if !valid_element_name(&name) {
        let e = dom_exception(
            ctx,
            &format!("'{name}' is not a valid custom element name"),
            "SyntaxError",
        );
        return Ok(JsPromise::reject(e, ctx)?.into());
    }
    let found = registry(this, |r| {
        r.defined
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, c)| c.clone())
    })?;
    if let Some(ctor) = found {
        return Ok(JsPromise::resolve(ctor, ctx)?.into());
    }
    let (promise, resolvers) = JsPromise::new_pending(ctx);
    registry(this, |r| r.waiting.push((name, resolvers.resolve)))?;
    Ok(promise.into())
}

fn install_custom_elements(ctx: &mut Context) -> JsResult<()> {
    let proto = ctx.intrinsics().constructors().object().prototype();
    let reg = JsObject::from_proto_and_data(proto, Registry::default());
    let methods: [(&str, usize, NativeFunction); 5] = [
        ("define", 2, NativeFunction::from_fn_ptr(ce_define)),
        ("get", 1, NativeFunction::from_fn_ptr(ce_get)),
        ("getName", 1, NativeFunction::from_fn_ptr(ce_get_name)),
        (
            "whenDefined",
            1,
            NativeFunction::from_fn_ptr(ce_when_defined),
        ),
        (
            "upgrade",
            1,
            NativeFunction::from_fn_ptr(|_, _, _| Ok(JsValue::undefined())),
        ),
    ];
    for (name, len, f) in methods {
        define_fn(ctx, &reg, name, len, f);
    }
    ctx.global_object()
        .set(js_string!("customElements"), reg, false, ctx)?;
    Ok(())
}

// --- install -------------------------------------------------------------------------------------

pub(crate) fn install(ctx: &mut Context) -> JsResult<()> {
    let global = ctx.global_object();
    define_fn(
        ctx,
        &global,
        "structuredClone",
        1,
        NativeFunction::from_fn_ptr(structured_clone),
    );
    install_dataset(ctx)?;
    install_observers(ctx)?;
    install_dom_parser(ctx)?;
    install_custom_elements(ctx)
}
