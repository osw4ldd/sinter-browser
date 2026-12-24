//! Custom elements (HTML §4.13): the registry, element upgrades and the
//! `connectedCallback`, `disconnectedCallback` and `attributeChangedCallback`
//! reactions. Customized built-in elements (`is="…"`) are not supported.
//!
//! `sinter-dom` records the tree and attribute changes that matter; [`react`]
//! runs the callbacks right after the DOM operation that caused them.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use boa_engine::object::builtins::{JsArray, JsFunction, JsPromise};
use boa_engine::{
    Context, JsArgs, JsObject, JsResult, JsString, JsValue, NativeFunction, js_string,
};
use sinter_dom::{CustomChange, NodeId, NodeKind};

use crate::host::{
    arg_string, call_reporting, host, js_str, node_of, report, type_error, with_doc, with_doc_mut,
    wrap,
};
use crate::webapi::dom_exception;

/// One `customElements.define` call.
#[derive(Debug)]
struct Definition {
    name: String,
    constructor: JsObject,
    connected: JsValue,
    disconnected: JsValue,
    attribute_changed: JsValue,
    observed: HashSet<String>,
    /// Elements being upgraded; `None` once their constructor took them over.
    upgrading: RefCell<Vec<Option<NodeId>>>,
}

/// Registry state of a realm.
#[derive(Debug, Default)]
pub(crate) struct State {
    by_name: HashMap<String, Rc<Definition>>,
    all: Vec<Rc<Definition>>,
    /// `whenDefined` promises still waiting.
    waiting: HashMap<String, (JsPromise, JsFunction)>,
    /// Upgraded elements.
    custom: HashMap<NodeId, Rc<Definition>>,
    /// Elements whose constructor threw; they are not tried again.
    failed: HashSet<NodeId>,
}

/// A valid custom element name (simplified): a lower-case ASCII letter first and a hyphen.
fn valid_name(name: &str) -> bool {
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

fn invalid_name(ctx: &mut Context, name: &str) -> boa_engine::JsError {
    dom_exception(
        ctx,
        &format!("'{name}' is not a valid custom element name"),
        "SyntaxError",
    )
}

fn define(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let name = arg_string(args, 0, ctx)?;
    let constructor = args
        .get_or_undefined(1)
        .as_object()
        .filter(JsObject::is_constructor)
        .ok_or_else(|| {
            type_error("customElements.define: the second argument must be a constructor")
        })?;
    if !valid_name(&name) {
        return Err(invalid_name(ctx, &name));
    }
    let taken = {
        let h = host(ctx);
        let h = h.borrow();
        h.custom.by_name.contains_key(&name)
            || h.custom.all.iter().any(|d| d.constructor == constructor)
    };
    if taken {
        return Err(dom_exception(
            ctx,
            &format!("'{name}' or its constructor has already been defined"),
            "NotSupportedError",
        ));
    }
    let proto = constructor
        .get(js_string!("prototype"), ctx)?
        .as_object()
        .ok_or_else(|| type_error("customElements.define: prototype is not an object"))?;
    let callback = |key: &str, ctx: &mut Context| -> JsResult<JsValue> {
        let f = proto.get(JsString::from(key), ctx)?;
        if !f.is_undefined() && !f.is_callable() {
            return Err(type_error(&format!("{key} is not a function")));
        }
        Ok(f)
    };
    let connected = callback("connectedCallback", ctx)?;
    let disconnected = callback("disconnectedCallback", ctx)?;
    let attribute_changed = callback("attributeChangedCallback", ctx)?;
    let mut observed = HashSet::new();
    if attribute_changed.is_callable()
        && let Some(list) = constructor
            .get(js_string!("observedAttributes"), ctx)?
            .as_object()
    {
        let list = JsArray::from_object(list)?;
        for i in 0..list.length(ctx)? {
            let v = list.get(i, ctx)?;
            observed.insert(v.to_string(ctx)?.to_std_string_lossy());
        }
    }
    let definition = Rc::new(Definition {
        name: name.clone(),
        constructor: constructor.clone(),
        connected,
        disconnected,
        attribute_changed,
        observed,
        upgrading: RefCell::default(),
    });
    let (candidates, waiting) = {
        let h = host(ctx);
        let mut h = h.borrow_mut();
        h.custom.by_name.insert(name.clone(), definition.clone());
        h.custom.all.push(definition.clone());
        h.doc.track_custom_elements();
        let found: Vec<NodeId> = h
            .doc
            .elements()
            .filter(|&e| h.doc.local_name(e) == Some(name.as_str()))
            .collect();
        (found, h.custom.waiting.remove(&name))
    };
    for id in candidates {
        upgrade(ctx, id, &definition);
    }
    if let Some((_, resolve)) = waiting {
        resolve.call(&JsValue::undefined(), &[constructor.into()], ctx)?;
    }
    Ok(JsValue::undefined())
}

fn get(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let name = arg_string(args, 0, ctx)?;
    let h = host(ctx);
    let h = h.borrow();
    Ok(h.custom
        .by_name
        .get(&name)
        .map_or(JsValue::undefined(), |d| d.constructor.clone().into()))
}

fn get_name(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let definition = args
        .get_or_undefined(0)
        .as_object()
        .and_then(|c| definition_of(ctx, &c));
    Ok(definition.map_or(JsValue::null(), |d| js_str(&d.name)))
}

fn when_defined(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let name = arg_string(args, 0, ctx)?;
    if !valid_name(&name) {
        let e = invalid_name(ctx, &name);
        return Ok(JsPromise::reject(e, ctx)?.into());
    }
    let (defined, waiting) = {
        let h = host(ctx);
        let h = h.borrow();
        (
            h.custom.by_name.get(&name).map(|d| d.constructor.clone()),
            h.custom.waiting.get(&name).map(|(p, _)| p.clone()),
        )
    };
    if let Some(ctor) = defined {
        return Ok(JsPromise::resolve(ctor, ctx)?.into());
    }
    if let Some(p) = waiting {
        return Ok(p.into());
    }
    let (promise, resolvers) = JsPromise::new_pending(ctx);
    host(ctx)
        .borrow_mut()
        .custom
        .waiting
        .insert(name, (promise.clone(), resolvers.resolve));
    Ok(promise.into())
}

fn definition_of(ctx: &Context, constructor: &JsObject) -> Option<Rc<Definition>> {
    host(ctx)
        .borrow()
        .custom
        .all
        .iter()
        .find(|d| d.constructor == *constructor)
        .cloned()
}

/// `HTMLElement()` (HTML §3.2.3): only custom element classes may call it. It
/// returns the element being upgraded, or a new one for `new MyElement()`.
pub(crate) fn html_constructor(
    this: &JsValue,
    _: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    // As a constructor, `this` is `new.target`.
    let illegal = || type_error("Illegal constructor");
    let new_target = this.as_object().ok_or_else(illegal)?;
    let definition = definition_of(ctx, &new_target).ok_or_else(illegal)?;
    let proto = new_target
        .get(js_string!("prototype"), ctx)?
        .as_object()
        .ok_or_else(illegal)?;
    let current = definition
        .upgrading
        .borrow_mut()
        .last_mut()
        .map(Option::take);
    let id = match current {
        Some(Some(id)) => id,
        Some(None) => {
            return Err(dom_exception(
                ctx,
                "This instance is already constructed",
                "InvalidStateError",
            ));
        }
        None => {
            let id = with_doc_mut(ctx, |d| d.create_element(&definition.name));
            host(ctx).borrow_mut().custom.custom.insert(id, definition);
            id
        }
    };
    let element = wrap(ctx, id);
    if let Some(o) = element.as_object() {
        o.set_prototype(Some(proto));
    }
    Ok(element)
}

/// Upgrades element `id` (HTML §4.13.5), then reports its observed attributes
/// and, when connected, calls `connectedCallback`.
fn upgrade(ctx: &mut Context, id: NodeId, definition: &Rc<Definition>) {
    let (attributes, connected) = {
        let h = host(ctx);
        let h = h.borrow();
        if h.custom.custom.contains_key(&id) || h.custom.failed.contains(&id) {
            return;
        }
        let attributes = match &h.doc.node(id).kind {
            NodeKind::Element { attrs, .. } => attrs
                .iter()
                .filter(|a| definition.observed.contains(&a.name))
                .cloned()
                .collect(),
            _ => Vec::new(),
        };
        (attributes, h.doc.is_connected(id))
    };
    definition.upgrading.borrow_mut().push(Some(id));
    let result =
        crate::profile::script(ctx, |ctx| definition.constructor.construct(&[], None, ctx));
    definition.upgrading.borrow_mut().pop();
    let result = result.and_then(|o| {
        if node_of(ctx, &o.into()) == Some(id) {
            Ok(())
        } else {
            Err(type_error(
                "custom element constructor returned another object",
            ))
        }
    });
    let h = host(ctx);
    if let Err(e) = result {
        h.borrow_mut().custom.failed.insert(id);
        report(ctx, &e);
        return;
    }
    h.borrow_mut().custom.custom.insert(id, definition.clone());
    for a in attributes {
        attribute_changed(ctx, id, definition, &a.name, None, Some(&a.value));
    }
    if connected {
        call(ctx, id, &definition.connected, &[]);
    }
}

fn call(ctx: &mut Context, id: NodeId, callback: &JsValue, args: &[JsValue]) {
    if callback.is_callable() {
        let this = wrap(ctx, id);
        call_reporting(ctx, callback, &this, args);
    }
}

fn attribute_changed(
    ctx: &mut Context,
    id: NodeId,
    definition: &Definition,
    name: &str,
    old: Option<&str>,
    new: Option<&str>,
) {
    let value = |v: Option<&str>| v.map_or(JsValue::null(), js_str);
    let args = [js_str(name), value(old), value(new), JsValue::null()];
    call(ctx, id, &definition.attribute_changed, &args);
}

/// Runs the reactions to recorded changes.
pub(crate) fn react(ctx: &mut Context, changes: Vec<CustomChange>) {
    let custom = |ctx: &Context, id: NodeId| host(ctx).borrow().custom.custom.get(&id).cloned();
    for change in changes {
        match change {
            CustomChange::Connected(ids) => {
                for id in ids {
                    match custom(ctx, id) {
                        Some(d) => call(ctx, id, &d.connected, &[]),
                        None => try_upgrade(ctx, id),
                    }
                }
            }
            CustomChange::Disconnected(ids) => {
                for id in ids {
                    if let Some(d) = custom(ctx, id) {
                        call(ctx, id, &d.disconnected, &[]);
                    }
                }
            }
            CustomChange::Attribute {
                target,
                name,
                old_value,
                new_value,
            } => {
                if let Some(d) = custom(ctx, target)
                    && d.observed.contains(&name)
                {
                    let (old, new) = (old_value.as_deref(), new_value.as_deref());
                    attribute_changed(ctx, target, &d, &name, old, new);
                }
            }
        }
    }
}

/// Upgrades `id` if its name is defined.
fn try_upgrade(ctx: &mut Context, id: NodeId) {
    let definition = {
        let h = host(ctx);
        let h = h.borrow();
        h.doc
            .local_name(id)
            .and_then(|n| h.custom.by_name.get(n))
            .cloned()
    };
    if let Some(d) = definition {
        upgrade(ctx, id, &d);
    }
}

/// Upgrades the defined elements in the subtree of `root` (new, cloned or
/// imported nodes and `customElements.upgrade`).
pub(crate) fn upgrade_subtree(ctx: &mut Context, root: NodeId) {
    if host(ctx).borrow().custom.all.is_empty() {
        return;
    }
    for id in with_doc(ctx, |d| d.custom_named(&[root])) {
        try_upgrade(ctx, id);
    }
}

pub(crate) fn install(ctx: &mut Context) -> JsResult<()> {
    crate::platform::define_class(
        ctx,
        "CustomElementRegistry",
        0,
        NativeFunction::from_fn_ptr(|_, _, _| Err(type_error("Illegal constructor"))),
        vec![
            ("define", 2, NativeFunction::from_fn_ptr(define)),
            ("get", 1, NativeFunction::from_fn_ptr(get)),
            ("getName", 1, NativeFunction::from_fn_ptr(get_name)),
            ("whenDefined", 1, NativeFunction::from_fn_ptr(when_defined)),
            (
                "upgrade",
                1,
                NativeFunction::from_fn_ptr(|_, args, ctx| {
                    if let Some(root) = node_of(ctx, args.get_or_undefined(0)) {
                        upgrade_subtree(ctx, root);
                    }
                    Ok(JsValue::undefined())
                }),
            ),
        ],
    )?;
    let global = ctx.global_object();
    let class = global.get(js_string!("CustomElementRegistry"), ctx)?;
    let proto = class
        .as_object()
        .ok_or_else(|| type_error("CustomElementRegistry"))?
        .get(js_string!("prototype"), ctx)?
        .as_object();
    let registry = JsObject::with_object_proto(ctx.intrinsics());
    registry.set_prototype(proto);
    global.set(js_string!("customElements"), registry, false, ctx)?;
    Ok(())
}
