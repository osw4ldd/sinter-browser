//! `<canvas>` elements (HTML §4.12.5): their bitmaps, `getContext`, `toDataURL` and
//! `toBlob`, the origin-clean flag, and what the embedder paints.
//!
//! The drawing itself is `sinter-canvas`; `canvas2d.rs` binds its context. It always
//! draws in software, so that reading pixels back says nothing about the machine.
//!
//! A bitmap belongs to its 2D context, which belongs to the element's wrapper. The realm
//! keeps the wrappers of all nodes, so [`sweep`] finds out which detached trees with
//! canvases (or decoded images) no script can reach any more, and forgets them.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};

use boa_engine::property::PropertyDescriptor;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsError, JsNativeError, JsObject, JsResult, JsSymbol,
    JsValue, NativeFunction, Trace,
};
use boa_gc::{Gc, WeakGc};
use sinter_canvas::{Canvas, Color, Error, Image};
use sinter_dom::NodeId;

use crate::events::Target;
use crate::host::{
    Host, arg_string, call_reporting, define_accessor, define_fn, host, js_str, protos, this_node,
    type_error, with_doc, with_doc_mut, wrap,
};
use crate::webapi::{base64_encode, dom_exception};
use crate::{Realm, blob, canvas2d};

/// Bytes of all canvas bitmaps and patterns of a page: 32 canvases the size of a full HD
/// screen. A canvas beyond that has no bitmap, like one that is too large.
const MAX_TOTAL: usize = 256 << 20;
/// Bytes in detached trees that make it worth looking for unreachable ones.
const SWEEP_AT: usize = 64 << 20;
/// Larger detached trees are left alone.
const MAX_TREE: usize = 10_000;

static NEXT_VERSION: AtomicU64 = AtomicU64::new(1);

/// The picture of a canvas, for the embedder to paint.
#[derive(Debug, Clone)]
pub struct CanvasFrame {
    /// Changes with every drawing operation, and is never the same for two canvases.
    pub version: u64,
    pub image: Image,
}

/// Bytes something holds, counted while it lives.
pub(crate) type Memory = Rc<Cell<usize>>;

/// Canvases of a realm.
#[derive(Debug, Default)]
pub(crate) struct State {
    /// Canvases with a context.
    pub entries: HashMap<NodeId, Rc<RefCell<Bitmap>>>,
    memory: Vec<Weak<Cell<usize>>>,
    /// Parsed colours by their text: pages set the same few again and again.
    pub colors: HashMap<String, Option<Color>>,
    pub protos: HashMap<&'static str, JsObject>,
    /// Bytes in detached trees that the last sweep had to keep.
    kept: usize,
    keys: Option<Keys>,
}

/// Hidden properties of wrappers.
#[derive(Debug, Clone)]
struct Keys {
    context: JsSymbol,
    tree: JsSymbol,
}

/// A canvas's bitmap and its context's state.
#[derive(Debug)]
pub(crate) struct Bitmap {
    pub canvas: Canvas,
    /// Scripts may read the pixels: nothing from another origin was drawn.
    pub clean: bool,
    /// `getContext("2d", { alpha: false })`: starts opaque black.
    pub opaque: bool,
    pub read_frequently: bool,
    /// There was no memory for the bitmap.
    pub lost: bool,
    /// Counts resets, which also clear what the context object keeps.
    pub epoch: u32,
    version: u64,
    dirty: bool,
    memory: Memory,
}

impl Bitmap {
    /// Notes that the pixels changed.
    pub fn touch(&mut self) {
        self.version = NEXT_VERSION.fetch_add(1, Ordering::Relaxed);
        self.dirty = true;
    }

    /// Runs a drawing operation. Running out of memory leaves the pixels as they are.
    pub fn draw(&mut self, f: impl FnOnce(&mut Canvas) -> Result<(), Error>) {
        let _ = f(&mut self.canvas);
        self.touch();
    }

    /// Fills a rectangle with black whatever the drawing state is, except for the
    /// transform and the clip: what `clearRect` means without an alpha channel.
    pub fn blacken(&mut self, x: f64, y: f64, w: f64, h: f64) {
        let c = &mut self.canvas;
        c.save();
        c.set_fill_style(Color::BLACK);
        c.set_global_alpha(1.0);
        c.set_global_composite_operation(sinter_canvas::CompositeOp::SourceOver);
        c.set_shadow_color(Color::TRANSPARENT);
        let _ = c.fill_rect(x, y, w, h);
        c.restore();
    }

    /// The initial pixels, after the bitmap was made or reset.
    pub fn start_over(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        if self.opaque {
            let (w, h) = (self.canvas.width(), self.canvas.height());
            self.blacken(0.0, 0.0, f64::from(w), f64::from(h));
        }
        self.touch();
    }
}

fn total(h: &mut Host) -> usize {
    h.canvas.memory.retain(|m| m.strong_count() > 0);
    let live = h.canvas.memory.iter().filter_map(Weak::upgrade);
    live.map(|m| m.get()).sum()
}

/// Counts `bytes` against the page's limit until the result is dropped. `None` if they
/// do not fit even without the canvases that no script can reach.
pub(crate) fn reserve(ctx: &mut Context, bytes: usize) -> Option<Memory> {
    let fits =
        |ctx: &Context| total(&mut host(ctx).borrow_mut()).saturating_add(bytes) <= MAX_TOTAL;
    if !fits(ctx) {
        sweep(ctx);
        if !fits(ctx) {
            return None;
        }
    }
    let memory = Rc::new(Cell::new(bytes));
    let h = host(ctx);
    h.borrow_mut().canvas.memory.push(Rc::downgrade(&memory));
    Some(memory)
}

pub(crate) fn byte_len(w: u32, h: u32) -> usize {
    usize::try_from(u64::from(w) * u64::from(h) * 4).unwrap_or(usize::MAX)
}

/// Gives a canvas a bitmap of this size, transparent and in the initial state.
fn allocate(ctx: &mut Context, bitmap: &RefCell<Bitmap>, (w, h): (u32, u32)) {
    bitmap.borrow().memory.set(0);
    let memory = reserve(ctx, byte_len(w, h));
    let mut b = bitmap.borrow_mut();
    let fits = memory.is_some() && b.canvas.resize(w, h).is_ok();
    b.memory = memory.unwrap_or_default();
    if !fits {
        // The element keeps its size; drawing does nothing.
        let _ = b.canvas.resize(0, 0);
        b.memory.set(0);
    }
    b.lost = !fits;
    b.start_over();
}

/// Resets canvases whose `width` or `height` attribute was set or removed.
pub(crate) fn react(ctx: &mut Context, ids: Vec<NodeId>) {
    for id in ids {
        let entry = host(ctx).borrow().canvas.entries.get(&id).cloned();
        if let Some(bitmap) = entry {
            let size = with_doc(ctx, |d| d.canvas_size(id));
            allocate(ctx, &bitmap, size);
        }
    }
}

// --- Freeing unreachable canvases ---------------------------------------------------------------

/// Everything the realm holds for the nodes of one detached tree. During a sweep the
/// wrappers of the tree hold this and nothing else does, so it lives exactly if a script
/// can still reach one of them, and through it the others.
#[derive(Debug, Trace, Finalize)]
struct Tree {
    #[unsafe_ignore_trace]
    nodes: Vec<NodeId>,
    wrappers: Vec<(Raw, JsObject)>,
    /// The callbacks of each node's listeners, in the order of the realm's list.
    listeners: Vec<(Raw, Vec<JsValue>)>,
    handlers: Vec<(Raw, JsValue)>,
}

/// Data without references into the JavaScript heap.
#[derive(Debug, Clone, Trace, Finalize)]
struct Raw {
    #[unsafe_ignore_trace]
    node: NodeId,
    #[unsafe_ignore_trace]
    event: String,
}

#[derive(Debug, Trace, Finalize, JsData)]
struct TreeLink(Gc<Tree>);

/// The nodes of a tree, unless something besides scripts may hold on to one of them.
fn subtree(h: &Host, root: NodeId) -> Option<Vec<NodeId>> {
    let d = &h.doc;
    let mut nodes = vec![root];
    let mut at = 0;
    while let Some(&n) = nodes.get(at) {
        let name = d.local_name(n).unwrap_or_default();
        // Media plays on, scripts and images load, custom elements have reactions.
        let held = matches!(name, "video" | "audio" | "script" | "iframe" | "template")
            || name.contains('-')
            || h.images.is_busy(n);
        if held || nodes.len() > MAX_TREE || d.in_template(n) {
            return None;
        }
        nodes.extend(&d.node(n).children);
        at += 1;
    }
    Some(nodes)
}

/// Roots of the detached trees that hold bitmaps, and their bytes in all.
fn detached(h: &Host) -> (HashSet<NodeId>, usize) {
    let canvases = (h.canvas.entries.iter()).map(|(n, b)| (*n, b.borrow().memory.get()));
    let mut roots = HashSet::new();
    let mut bytes = 0;
    for (node, size) in canvases.chain(h.images.sizes()) {
        let root = h.doc.root_of(node);
        if root != NodeId::ROOT {
            roots.insert(root);
            bytes += size;
        }
    }
    (roots, bytes)
}

/// Runs [`sweep`] when detached trees hold much more than after the last time.
pub(crate) fn sweep_if_worthwhile(ctx: &mut Context) {
    let h = host(ctx);
    {
        let mut h = h.borrow_mut();
        if total(&mut h) + h.images.bytes() < SWEEP_AT {
            return;
        }
        let (_, bytes) = detached(&h);
        h.canvas.kept = h.canvas.kept.min(bytes);
        if bytes < SWEEP_AT.max(h.canvas.kept.saturating_mul(2)) {
            return;
        }
    }
    sweep(ctx);
    let mut h = h.borrow_mut();
    h.canvas.kept = detached(&h).1;
}

/// Forgets the detached trees with bitmaps that no script can reach.
fn sweep(ctx: &mut Context) {
    let h = host(ctx);
    let mut taken = HashSet::new();
    let weak: Vec<WeakGc<Tree>> = {
        let mut h = h.borrow_mut();
        let h = &mut *h;
        let Some(key) = h.canvas.keys.as_ref().map(|k| k.tree.clone()) else {
            return;
        };
        let (roots, _) = detached(h);
        let trees = roots.into_iter().filter_map(|r| subtree(h, r));
        let trees: Vec<_> = trees.collect();
        taken.extend(trees.iter().flatten().copied());
        (trees.into_iter())
            .map(|nodes| take_tree(h, nodes, &key))
            .collect()
    };
    if weak.is_empty() {
        return;
    }
    boa_gc::force_collect();
    let mut h = h.borrow_mut();
    let h = &mut *h;
    for tree in &weak {
        if let Some(tree) = tree.upgrade() {
            put_back(h, &tree);
            for n in &tree.nodes {
                taken.remove(n);
            }
        }
    }
    // What was not put back is gone.
    h.canvas.entries.retain(|n, _| !taken.contains(n));
    h.images.retain(|n| !taken.contains(&n));
    // Its listeners can never run again.
    h.listeners
        .retain(|t, _| !matches!(t, Target::Node(n) if taken.contains(n)));
}

fn take_tree(h: &mut Host, nodes: Vec<NodeId>, key: &JsSymbol) -> WeakGc<Tree> {
    let members: HashSet<NodeId> = nodes.iter().copied().collect();
    let raw = |node, event: &str| Raw {
        node,
        event: event.to_owned(),
    };
    let wrappers: Vec<_> = (nodes.iter())
        .filter_map(|n| Some((raw(*n, ""), h.wrappers.remove(n)?)))
        .collect();
    let listeners = (nodes.iter())
        .filter_map(|n| {
            let list = h.listeners.get_mut(&Target::Node(*n))?;
            let callbacks = list.iter_mut().map(|l| std::mem::take(&mut l.callback));
            Some((raw(*n, ""), callbacks.collect()))
        })
        .collect();
    let mut handlers = Vec::new();
    h.handlers.retain(|(target, event), f| match target {
        Target::Node(n) if members.contains(n) => {
            handlers.push((raw(*n, event), f.clone()));
            false
        }
        _ => true,
    });
    // Compiled from the attribute again when needed.
    h.attr_handlers.retain(|(n, _), _| !members.contains(n));
    let tree = Gc::new(Tree {
        nodes,
        wrappers,
        listeners,
        handlers,
    });
    let link = JsObject::from_proto_and_data(None, TreeLink(tree.clone()));
    for (_, w) in &tree.wrappers {
        set_hidden(w, key, link.clone().into());
    }
    WeakGc::new(&tree)
}

fn put_back(h: &mut Host, tree: &Gc<Tree>) {
    let key = h.canvas.keys.as_ref().map(|k| k.tree.clone());
    for (raw, w) in &tree.wrappers {
        if let Some(key) = &key {
            set_hidden(w, key, JsValue::undefined());
        }
        h.wrappers.insert(raw.node, w.clone());
    }
    for (raw, callbacks) in &tree.listeners {
        let list = h.listeners.get_mut(&Target::Node(raw.node));
        for (l, f) in list.into_iter().flatten().zip(callbacks) {
            l.callback = f.clone();
        }
    }
    for (raw, f) in &tree.handlers {
        let key = (Target::Node(raw.node), raw.event.clone());
        h.handlers.insert(key, f.clone());
    }
}

/// Sets an internal property, also of a frozen object.
fn set_hidden(o: &JsObject, key: &JsSymbol, value: JsValue) {
    o.insert_property(
        key.clone(),
        PropertyDescriptor::builder()
            .value(value)
            .writable(false)
            .enumerable(false)
            .configurable(false)
            .build(),
    );
}

// --- The element's interface --------------------------------------------------------------------

fn this_canvas(ctx: &mut Context, this: &JsValue) -> JsResult<NodeId> {
    let id = this_node(ctx, this)?;
    if with_doc(ctx, |d| d.local_name(id) == Some("canvas")) {
        Ok(id)
    } else {
        Err(type_error("Illegal invocation"))
    }
}

/// The bitmap of a canvas with a context.
pub(crate) fn bitmap(ctx: &Context, id: NodeId) -> Option<Rc<RefCell<Bitmap>>> {
    host(ctx).borrow().canvas.entries.get(&id).cloned()
}

/// `getContext(kind, options)`.
fn get_context(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = this_canvas(ctx, this)?;
    if args.is_empty() {
        return Err(type_error("getContext: 1 argument required"));
    }
    if arg_string(args, 0, ctx)? != "2d" {
        return Ok(JsValue::null());
    }
    let wrapper = wrap(ctx, id)
        .as_object()
        .ok_or_else(|| type_error("Illegal invocation"))?;
    let key = host(ctx)
        .borrow()
        .canvas
        .keys
        .as_ref()
        .map(|k| k.context.clone())
        .ok_or_else(|| type_error("no canvas support"))?;
    let known = wrapper
        .borrow()
        .properties()
        .get(&key.clone().into())
        .and_then(|p| p.value().cloned());
    if let Some(known) = known {
        return Ok(known);
    }
    let (mut opaque, mut read_frequently) = (false, false);
    if let Some(o) = args.get_or_undefined(1).as_object() {
        let alpha = o.get(boa_engine::js_string!("alpha"), ctx)?;
        opaque = !alpha.is_undefined() && !alpha.to_boolean();
        read_frequently = o
            .get(boa_engine::js_string!("willReadFrequently"), ctx)?
            .to_boolean();
    }
    let canvas = Canvas::new(0, 0).map_err(|e| exception(ctx, e))?;
    let bitmap = Rc::new(RefCell::new(Bitmap {
        canvas,
        clean: true,
        opaque,
        read_frequently,
        lost: false,
        epoch: 0,
        version: 0,
        dirty: false,
        memory: Memory::default(),
    }));
    let size = with_doc(ctx, |d| d.canvas_size(id));
    allocate(ctx, &bitmap, size);
    let context = canvas2d::new_context(ctx, wrapper.clone(), bitmap.clone())?;
    set_hidden(&wrapper, &key, context.clone().into());
    host(ctx).borrow_mut().canvas.entries.insert(id, bitmap);
    Ok(context.into())
}

/// A core error as the exception the standard names.
pub(crate) fn exception(ctx: &mut Context, e: Error) -> JsError {
    let message = e.to_string();
    match e {
        Error::IndexSize => dom_exception(ctx, &message, "IndexSizeError"),
        Error::InvalidData | Error::Empty => dom_exception(ctx, &message, "InvalidStateError"),
        Error::Range | Error::TooLarge | Error::OutOfMemory => {
            JsNativeError::range().with_message(message).into()
        }
    }
}

pub(crate) fn security_error(ctx: &mut Context, what: &str) -> JsError {
    let message = format!("{what}: the canvas has been tainted by cross-origin data");
    dom_exception(ctx, &message, "SecurityError")
}

/// The canvas as a PNG, `None` without pixels. Throws if scripts may not read it.
fn png(ctx: &mut Context, id: NodeId, what: &str) -> JsResult<Option<Vec<u8>>> {
    if let Some(b) = bitmap(ctx, id) {
        let b = b.borrow();
        if !b.clean {
            return Err(security_error(ctx, what));
        }
        return Ok(b.canvas.to_png().ok());
    }
    let (w, h) = with_doc(ctx, |d| d.canvas_size(id));
    Ok(Canvas::new(w, h).and_then(|c| c.to_png()).ok())
}

/// `toDataURL(type, quality)`: always PNG, the one type the standard requires.
fn to_data_url(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = this_canvas(ctx, this)?;
    Ok(js_str(&match png(ctx, id, "toDataURL")? {
        Some(png) => format!("data:image/png;base64,{}", base64_encode(&png)),
        None => "data:,".to_owned(),
    }))
}

/// `toBlob(callback, type, quality)`.
fn to_blob(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = this_canvas(ctx, this)?;
    let callback = args.get_or_undefined(0).clone();
    if !callback.is_callable() {
        return Err(type_error("toBlob: parameter 1 is not a function"));
    }
    let result = match png(ctx, id, "toBlob")? {
        Some(png) => blob::new_blob(png, "image/png", ctx)?.into(),
        None => JsValue::null(),
    };
    let task = NativeFunction::from_copy_closure_with_captures(
        |_, _, (callback, result), ctx| {
            let args = std::slice::from_ref(result);
            call_reporting(ctx, callback, &JsValue::undefined(), args);
            Ok(JsValue::undefined())
        },
        (callback, result),
    )
    .to_js_function(ctx.realm());
    crate::window::queue_task(ctx, task.into());
    Ok(JsValue::undefined())
}

/// `width` or `height` of a canvas.
fn define_side(ctx: &mut Context, proto: &JsObject, name: &'static str) {
    let get = NativeFunction::from_copy_closure(move |this, _, ctx| {
        let id = this_canvas(ctx, this)?;
        let (w, h) = with_doc(ctx, |d| d.canvas_size(id));
        Ok(if name == "width" { w } else { h }.into())
    });
    let set = NativeFunction::from_copy_closure(move |this, args, ctx| {
        let id = this_canvas(ctx, this)?;
        let n = args.get_or_undefined(0).to_u32(ctx)?;
        let default = if name == "width" { 300 } else { 150 };
        let n = if n > i32::MAX as u32 { default } else { n };
        with_doc_mut(ctx, |d| d.set_attr(id, name, &n.to_string()));
        Ok(JsValue::undefined())
    });
    define_accessor(ctx, proto, name, get, Some(set));
}

pub(crate) fn install(ctx: &mut Context) -> JsResult<()> {
    let key = |name: &str| {
        JsSymbol::new(Some(boa_engine::JsString::from(name))).ok_or_else(|| type_error("symbol"))
    };
    let keys = Keys {
        context: key("context")?,
        tree: key("tree")?,
    };
    host(ctx).borrow_mut().canvas.keys = Some(keys);
    let proto = protos(ctx).interfaces.named("HTMLCanvasElement");
    define_side(ctx, &proto, "width");
    define_side(ctx, &proto, "height");
    let methods: [(&str, usize, NativeFunction); 3] = [
        ("getContext", 1, NativeFunction::from_fn_ptr(get_context)),
        ("toDataURL", 0, NativeFunction::from_fn_ptr(to_data_url)),
        ("toBlob", 1, NativeFunction::from_fn_ptr(to_blob)),
    ];
    for (name, len, f) in methods {
        define_fn(ctx, &proto, name, len, f);
    }
    crate::canvas_objects::install(ctx)?;
    canvas2d::install(ctx)
}

// --- For the embedder ---------------------------------------------------------------------------

impl Realm {
    /// Canvases drawn to or reset since the last call. They need a repaint where they
    /// are visible, but no layout.
    pub fn take_canvas_changes(&mut self) -> Vec<NodeId> {
        let h = self.host.borrow();
        let changed = |b: &RefCell<Bitmap>| std::mem::take(&mut b.borrow_mut().dirty);
        (h.canvas.entries.iter())
            .filter_map(|(n, b)| changed(b).then_some(*n))
            .collect()
    }

    /// What canvas `node` shows, `None` while it is blank. Drop the picture soon: the
    /// canvas has to copy its bitmap to draw on while someone else holds it.
    pub fn canvas_frame(&self, node: NodeId) -> Option<CanvasFrame> {
        let h = self.host.borrow();
        let b = h.canvas.entries.get(&node)?.borrow();
        (b.canvas.width() > 0 && b.canvas.height() > 0).then(|| CanvasFrame {
            version: b.version,
            image: b.canvas.to_image(),
        })
    }
}
