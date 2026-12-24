//! Per-realm host state and the helpers every binding uses.
//!
//! The state lives in an `Rc<RefCell<Host>>` stored in the boa `Context`'s host
//! data, so native functions can be plain function pointers (no GC-traced captures).
//! Borrows are always short: never hold one across a call back into JavaScript.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use boa_engine::builtins::object::OrdinaryObject;
use boa_engine::object::FunctionObjectBuilder;
use boa_engine::object::builtins::JsFunction;
use boa_engine::property::PropertyDescriptor;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsError, JsNativeError, JsObject, JsResult, JsString,
    JsSymbol, JsValue, NativeFunction, Trace,
};
use sinter_dom::{Document, NodeId};
use url::Url;

use crate::events::{Listener, Target};
use crate::{FetchRequest, Geometry};

/// Prototypes created once per realm.
#[derive(Debug, Clone)]
pub(crate) struct Protos {
    pub interfaces: Rc<crate::interfaces::Prototypes>,
    pub style: JsObject,
    pub token_list: JsObject,
    pub event: JsObject,
}

#[derive(Debug)]
pub(crate) struct Timer {
    pub due: Instant,
    pub every: Option<Duration>,
    pub callback: JsValue,
    pub args: Vec<JsValue>,
    /// How many timers in a row set each other (HTML "timer nesting level").
    pub nesting: u8,
    pub idle: Option<Idle>,
}

/// What sets a `requestIdleCallback` apart from a timer.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Idle {
    /// When it runs even though other timers wait.
    pub timeout: Option<Instant>,
}

impl Timer {
    /// Whether due timers go first: true of idle callbacks, but not for longer than
    /// half a second, or a page that is always busy would never run them.
    pub fn waits_for_idle(&self, now: Instant) -> bool {
        const PATIENCE: Duration = Duration::from_millis(500);
        self.idle.is_some_and(|idle| {
            idle.timeout.is_none_or(|t| t > now)
                && now.saturating_duration_since(self.due) < PATIENCE
        })
    }
}

pub(crate) struct Host {
    /// The page's DOM, swapped in for the duration of each entry into the realm.
    pub doc: Document,
    /// Hidden property holding internal data.
    pub data_key: JsSymbol,
    pub stop_key: JsSymbol,
    pub wrappers: HashMap<NodeId, JsObject>,
    pub protos: Option<Protos>,
    pub custom: crate::custom_elements::State,
    /// The `Range` in the document's selection.
    pub selection: Option<JsObject>,
    /// `document.all`, always the same object.
    pub all: Option<JsObject>,
    /// By target, in the order they were added.
    pub listeners: HashMap<Target, Vec<Listener>>,
    /// `onclick = fn` style handlers, keyed by target and event type.
    pub handlers: HashMap<(crate::events::Target, String), JsValue>,
    /// Compiled `onclick="…"` attributes: (source, function).
    pub attr_handlers: HashMap<(NodeId, String), (String, JsValue)>,
    pub timers: BTreeMap<u32, Timer>,
    pub next_timer: u32,
    /// This document's session-history entries and the current one.
    pub history: Vec<crate::history::Entry>,
    pub history_index: usize,
    pub history_ops: Vec<crate::HistoryOp>,
    pub location: Url,
    pub location_object: Option<JsObject>,
    pub user_agent: String,
    pub viewport: (f32, f32),
    pub started: Instant,
    pub navigation: Option<String>,
    pub ready_state: &'static str,
    /// When `DOMContentLoaded` and `load` had been dispatched, in ms since `started`.
    pub loaded_at: [Option<f64>; 2],
    pub local_storage: Vec<(String, String)>,
    pub session_storage: Vec<(String, String)>,
    pub fetches: Vec<FetchRequest>,
    pub pending_fetches: HashMap<u32, Pending>,
    /// The `<script>` element whose code is running (`document.currentScript`).
    pub current_script: Option<NodeId>,
    /// User Timing marks and measures.
    pub perf_entries: Vec<crate::perf::Entry>,
    /// `CSSStyleSheet` objects of `<style>` elements.
    pub sheets: HashMap<NodeId, JsObject>,
    pub next_fetch: u32,
    pub console: Vec<String>,
    /// Border boxes from the embedder's last layout, in document px.
    pub boxes: Arc<Geometry>,
    /// Nesting level of the timer that is running; 0 outside timers.
    pub timer_nesting: u8,
    /// An idle callback is running.
    pub in_idle_callback: bool,
    /// Lays out the document as it is now; set while the embedder can.
    pub layout_hook: Option<crate::LayoutHook>,
    /// Document generation of the last layout made for a script, how long that
    /// layout took and when it ended.
    pub forced_layout: Option<(u64, Duration, Instant)>,
    /// How many different layouts the embedder has provided.
    pub layouts: u32,
    /// `IntersectionObserver`s and `ResizeObserver`s with targets, the function that
    /// checks them, and whether a timer for it is queued.
    pub observers: Vec<JsObject>,
    pub observer_check: JsValue,
    pub observer_check_queued: bool,
    /// Document scroll offset (x, y) and scrollable size (width, height).
    pub scroll: (f32, f32),
    pub page_size: (f32, f32),
    /// `scrollTo()` asked for this document offset.
    pub scroll_request: Option<(f32, f32)>,
    /// Element with the focus, if not the body.
    pub focused: Option<NodeId>,
    /// Where a script moved the focus, until the embedder takes it.
    pub focus_request: Option<Option<NodeId>>,
    /// `matchMedia()` lists with `change` listeners.
    pub media_watches: Vec<crate::media::Watch>,
    /// `<video>` and `<audio>` elements.
    pub media: crate::media_element::State,
    pub canvas: crate::canvas::State,
    pub images: crate::image_element::State,
    /// `MutationObserver`s with at least one registration.
    pub mutation_observers: Vec<JsObject>,
    /// Blobs behind `blob:` URLs from `URL.createObjectURL`.
    pub blob_urls: HashMap<String, crate::blob::Blob>,
    /// A delivery microtask is queued for `mutation_observers`.
    pub mutation_delivery_queued: bool,
    /// Script profiler; `None` unless enabled.
    pub profile: Option<Box<crate::profile::Profile>>,
}

/// Who waits for a request the embedder performs.
#[derive(Debug)]
pub(crate) enum Pending {
    /// A `fetch()` promise's resolve and reject functions.
    Promise(JsFunction, JsFunction),
    /// An `XMLHttpRequest` object.
    Xhr(JsObject),
    /// An inserted external `<script>` element and its URL.
    Script(NodeId, String),
}

impl std::fmt::Debug for Host {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Host")
            .field("location", &self.location.as_str())
            .field("listeners", &self.listeners.len())
            .field("timers", &self.timers.len())
            .finish_non_exhaustive()
    }
}

/// Host data entry in the boa context.
#[derive(Debug, Clone)]
pub(crate) struct HostRef(pub Rc<RefCell<Host>>);

pub(crate) fn host(ctx: &Context) -> Rc<RefCell<Host>> {
    ctx.get_data::<HostRef>()
        .expect("realm host data")
        .0
        .clone()
}

pub(crate) fn protos(ctx: &Context) -> Protos {
    host(ctx)
        .borrow()
        .protos
        .clone()
        .expect("protos initialized")
}

pub(crate) fn with_doc<R>(ctx: &Context, f: impl FnOnce(&Document) -> R) -> R {
    let h = host(ctx);
    let h = h.borrow();
    f(&h.doc)
}

/// Runs `f` on the document, then runs custom element reactions and hands
/// recorded mutations to `MutationObserver`s.
pub(crate) fn with_doc_mut<R>(ctx: &mut Context, f: impl FnOnce(&mut Document) -> R) -> R {
    let (r, mutations, custom, scripts, media, canvases) = {
        let h = host(ctx);
        let mut h = h.borrow_mut();
        let r = f(&mut h.doc);
        (
            r,
            h.doc.take_mutations(),
            h.doc.take_custom_changes(),
            h.doc.take_inserted_scripts(),
            h.doc.take_media_changes(),
            h.doc.take_canvas_changes(),
        )
    };
    if !mutations.is_empty() {
        crate::platform::queue_mutations(ctx, mutations);
    }
    if !custom.is_empty() {
        crate::custom_elements::react(ctx, custom);
    }
    if !media.is_empty() {
        crate::media_element::react(ctx, media);
    }
    if !canvases.is_empty() {
        crate::canvas::react(ctx, canvases);
    }
    if !scripts.is_empty() {
        crate::script_element::prepare_inserted(ctx, scripts);
    }
    r
}

pub(crate) fn log(ctx: &Context, line: String) {
    eprintln!("[js] {line}");
    host(ctx).borrow_mut().console.push(line);
}

/// Reports an exception that escaped a script, listener or timer.
pub(crate) fn report(ctx: &Context, err: &JsError) {
    let line = format!("Uncaught {err}");
    if let Some(p) = host(ctx).borrow_mut().profile.as_mut() {
        p.record_error(&line);
    }
    log(ctx, line);
}

pub(crate) fn js_str(s: &str) -> JsValue {
    JsValue::from(JsString::from(s))
}

pub(crate) fn to_string(v: &JsValue, ctx: &mut Context) -> JsResult<String> {
    Ok(v.to_string(ctx)?.to_std_string_escaped())
}

pub(crate) fn arg_string(args: &[JsValue], i: usize, ctx: &mut Context) -> JsResult<String> {
    to_string(args.get_or_undefined(i), ctx)
}

/// `null`/`undefined` become `""` (DOM `[LegacyNullToEmptyString]`).
pub(crate) fn arg_string_or_empty(
    args: &[JsValue],
    i: usize,
    ctx: &mut Context,
) -> JsResult<String> {
    let v = args.get_or_undefined(i);
    if v.is_null_or_undefined() {
        Ok(String::new())
    } else {
        to_string(v, ctx)
    }
}

pub(crate) fn type_error(msg: &str) -> JsError {
    JsNativeError::typ().with_message(msg.to_owned()).into()
}

pub(crate) fn syntax_error(msg: &str) -> JsError {
    JsNativeError::syntax().with_message(msg.to_owned()).into()
}

/// Defines a non-enumerable method.
pub(crate) fn define_fn(
    ctx: &mut Context,
    obj: &JsObject,
    name: &str,
    length: usize,
    f: NativeFunction,
) {
    let realm = ctx.realm().clone();
    let func = FunctionObjectBuilder::new(&realm, f)
        .name(JsString::from(name))
        .length(length)
        .build();
    obj.define_property_or_throw(
        JsString::from(name),
        PropertyDescriptor::builder()
            .value(func)
            .writable(true)
            .enumerable(false)
            .configurable(true),
        ctx,
    )
    .expect("define method on fresh object");
}

/// Defines an accessor property (read-only when `set` is `None`).
pub(crate) fn define_accessor(
    ctx: &mut Context,
    obj: &JsObject,
    name: &str,
    get: NativeFunction,
    set: Option<NativeFunction>,
) {
    let realm = ctx.realm().clone();
    let g = FunctionObjectBuilder::new(&realm, get)
        .name(JsString::from(format!("get {name}").as_str()))
        .build();
    let s: JsValue = match set {
        Some(set) => FunctionObjectBuilder::new(&realm, set)
            .name(JsString::from(format!("set {name}").as_str()))
            .length(1)
            .build()
            .into(),
        None => JsValue::undefined(),
    };
    obj.define_property_or_throw(
        JsString::from(name),
        PropertyDescriptor::builder()
            .get(g)
            .set(s)
            .enumerable(true)
            .configurable(true),
        ctx,
    )
    .expect("define accessor on fresh object");
}

/// Defines a plain data property.
pub(crate) fn define_value(ctx: &mut Context, obj: &JsObject, name: &str, value: JsValue) {
    obj.define_property_or_throw(
        JsString::from(name),
        PropertyDescriptor::builder()
            .value(value)
            .writable(true)
            .enumerable(true)
            .configurable(true),
        ctx,
    )
    .expect("define value on fresh object");
}

/// Defines a hidden, read-only property under an internal symbol.
pub(crate) fn define_hidden(ctx: &mut Context, obj: &JsObject, key: JsSymbol, value: JsValue) {
    obj.define_property_or_throw(
        key,
        PropertyDescriptor::builder()
            .value(value)
            .writable(false)
            .enumerable(false)
            .configurable(false),
        ctx,
    )
    .expect("define hidden on fresh object");
}

/// Plain object with the given prototype. Objects of one prototype share a shape, without which
/// the engine could not cache any property access on them.
pub(crate) fn object_with_proto(ctx: &mut Context, proto: &JsObject) -> JsObject {
    JsObject::from_proto_and_data_with_shared_shape(ctx.root_shape(), proto.clone(), OrdinaryObject)
        .upcast()
}

/// Native data of the objects that stand for a node: wrappers, style declarations, class lists.
#[derive(Debug, Trace, Finalize, JsData)]
struct NodeRef(#[unsafe_ignore_trace] NodeId);

/// Object of `proto` bound to node `id`.
pub(crate) fn bound(ctx: &mut Context, proto: &JsObject, id: NodeId) -> JsObject {
    JsObject::from_proto_and_data_with_shared_shape(ctx.root_shape(), proto.clone(), NodeRef(id))
        .upcast()
}

/// JS wrapper for a node; the same object is returned for the same node.
pub(crate) fn wrap(ctx: &mut Context, id: NodeId) -> JsValue {
    let h = host(ctx);
    if let Some(o) = h.borrow().wrappers.get(&id) {
        return o.clone().into();
    }
    let proto = {
        let h = h.borrow();
        let p = h.protos.as_ref().expect("protos initialized");
        if id == NodeId::ROOT {
            p.interfaces.named("HTMLDocument")
        } else {
            p.interfaces.of(&h.doc, id)
        }
    };
    let obj = bound(ctx, &proto, id);
    h.borrow_mut().wrappers.insert(id, obj.clone());
    obj.into()
}

pub(crate) fn wrap_opt(ctx: &mut Context, id: Option<NodeId>) -> JsValue {
    id.map_or(JsValue::null(), |id| wrap(ctx, id))
}

/// Node behind a wrapper (or a style/classList object bound to one).
pub(crate) fn node_of(ctx: &mut Context, v: &JsValue) -> Option<NodeId> {
    let id = v.as_object()?.downcast_ref::<NodeRef>()?.0;
    with_doc(ctx, |d| d.node_id(id.raw()))
}

pub(crate) fn this_node(ctx: &mut Context, this: &JsValue) -> JsResult<NodeId> {
    node_of(ctx, this).ok_or_else(|| type_error("Illegal invocation"))
}

/// Calls a callable value, reporting (not propagating) exceptions.
pub(crate) fn call_reporting(ctx: &mut Context, f: &JsValue, this: &JsValue, args: &[JsValue]) {
    if let Some(func) = f.as_callable()
        && let Err(e) = crate::profile::script(ctx, |ctx| func.call(this, args, ctx))
    {
        report(ctx, &e);
    }
}

/// Resolves `href` against the document URL.
pub(crate) fn resolve_url(ctx: &Context, href: &str) -> Option<Url> {
    host(ctx).borrow().location.join(href.trim()).ok()
}
