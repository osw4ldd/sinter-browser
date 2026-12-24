//! JavaScript for sinter (JavaScriptCore + WebCore bindings counterpart).
//!
//! A [`Realm`] is one page's global environment: a `boa_engine` context with DOM,
//! event, timer, location, storage and fetch bindings. Engine types never leave this
//! crate, so the backend can be replaced without touching embedders (ARCHITECT
//! decision, 2026-12-16; see `docs/architecture.md`).
//!
//! Like WebKit, scripts run on the embedder's main thread. The realm does not own
//! the DOM: each entry point borrows the page's [`Document`] for its duration.
//! Network work (`fetch`) and navigation are requests the embedder drains and
//! performs, then reports back.
#![forbid(unsafe_code)]

mod blob;
mod canvas;
mod canvas2d;
mod canvas_objects;
mod cssom;
mod custom_elements;
mod dom;
mod events;
mod fetch_api;
mod geometry;
mod history;
mod host;
mod image_element;
mod interfaces;
mod media;
mod media_element;
pub mod modules;
mod observers;
mod perf;
mod platform;
mod profile;
mod range;
mod script_element;
mod targets;
mod traversal;
mod url_api;
mod webapi;
mod window;
mod xhr;

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use boa_engine::optimizer::OptimizerOptions;
use boa_engine::{Context, JsString, JsSymbol, JsValue, Source};
use sinter_dom::{Document, NodeId};

pub use crate::canvas::CanvasFrame;
use crate::events::Target;
use crate::host::{Host, HostRef, Protos, host, report};
pub use crate::image_element::{ImageHook, ImageRequest, ImageStatus, Picture};
pub use crate::media_element::{
    CanPlay, MediaAction, MediaCommand, MediaEvent, MediaOp, MediaState, MediaSupport,
};

/// Settings for a new realm.
#[derive(Debug, Clone)]
pub struct RealmOptions {
    /// Document URL (base for relative URLs, `location`, same-origin checks).
    pub url: String,
    pub user_agent: String,
    /// Viewport in CSS px (`innerWidth`/`innerHeight`).
    pub viewport: (f32, f32),
}

/// Who may read a script request's response (Fetch "request mode").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FetchMode {
    /// Cross-origin URLs are a network error.
    SameOrigin,
    /// Cross-origin responses must pass the CORS check.
    #[default]
    Cors,
    /// Cross-origin responses come back opaque (no status, headers or body).
    NoCors,
}

/// When a script request carries cookies (Fetch "credentials mode").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Credentials {
    Omit,
    /// Only to the document's own origin.
    #[default]
    SameOrigin,
    Include,
}

/// How much of a response a script may see (Fetch "response type").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ResponseType {
    /// Same-origin: every header but `Set-Cookie`.
    #[default]
    Basic,
    /// Cross-origin, CORS-approved: safelisted and exposed headers only.
    Cors,
    /// Cross-origin `no-cors`: nothing readable.
    Opaque,
}

/// A `fetch()` or XHR the embedder should perform (enforcing CORS) and
/// report with [`Realm::finish_fetch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchRequest {
    pub id: u32,
    pub url: String,
    pub method: String,
    pub body: Option<Vec<u8>>,
    pub headers: Vec<(String, String)>,
    /// ASCII serialization of the document's origin (`"null"` when opaque).
    pub origin: String,
    pub mode: FetchMode,
    pub credentials: Credentials,
    /// Loads a classic `<script>`: an opaque (no-cors) response keeps its body,
    /// which the realm runs without exposing it to scripts.
    pub script: bool,
}

/// Result of a [`FetchRequest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchResponse {
    pub url: String,
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub kind: ResponseType,
}

/// Element border boxes in document CSS px (`[x, y, width, height]`), from layout.
pub type Geometry = HashMap<NodeId, [f32; 4]>;

/// Styles and lays out a document; returns its boxes and scrollable size.
pub type LayoutHook = Rc<dyn Fn(&mut Document) -> (Arc<Geometry>, (f32, f32))>;

/// A session-history change a script asked for; the embedder keeps the tab's list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryOp {
    /// `pushState`: a new entry for this document at this URL follows the current one.
    Push(String),
    /// `replaceState`: the current entry now has this URL.
    Replace(String),
    /// `history.go(delta)`, `back()` or `forward()`.
    Go(i32),
}

/// Script loop-iteration cap: stops runaway `while (true)` loops from freezing the UI.
const LOOP_LIMIT: u64 = 10_000_000;

/// The VM's value stack limit, in values. boa's default (10 240) is too small for
/// React's commit phase on deep trees. The stack is a heap vector, so a larger
/// limit costs no native stack.
const VALUE_STACK_LIMIT: usize = 1 << 20;

/// Nested calls a script may make, about as many as other browsers allow. boa's
/// default (512) is too small for pages built from nested components (YouTube).
///
/// Calls from script to script use no native stack, but calls that pass through
/// the host (an `innerHTML` setter that runs a custom element's callback) do: up
/// to about 4 KB per counted call in a debug build. The thread that runs a realm
/// therefore needs [`STACK_SIZE`].
const RECURSION_LIMIT: usize = 10_000;

/// Native stack, in bytes, for a thread that runs a [`Realm`].
pub const STACK_SIZE: usize = 64 << 20;
/// Timers run per [`Realm::run_timers`] call before yielding back to the embedder.
const TIMER_BUDGET: usize = 10_000;
/// Time after which [`Realm::run_timers`] starts no further timer, so that a page
/// with slow timers cannot hold the embedder; the rest run on the next call.
const TIMER_SLICE: std::time::Duration = std::time::Duration::from_secs(1);

/// One page's JavaScript environment.
/// One script of a page, in document order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageScript {
    Classic(String),
    /// A module script: external (`url` is where it came from) or inline.
    Module {
        url: Option<String>,
        source: String,
    },
}

/// A page's scripts with every module they import, fetched ahead of time.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageScripts {
    pub scripts: Vec<PageScript>,
    /// Imported module sources by absolute URL.
    pub modules: Vec<(String, String)>,
    /// The `<script>` element of each entry of `scripts`, when known
    /// (`document.currentScript`).
    pub nodes: Vec<Option<NodeId>>,
}

pub struct Realm {
    ctx: Context,
    host: Rc<RefCell<Host>>,
    modules: Rc<modules::PageModules>,
    /// Counter for naming inline module scripts.
    inline_modules: u32,
}

impl std::fmt::Debug for Realm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Realm")
            .field("host", &self.host.borrow())
            .finish_non_exhaustive()
    }
}

impl Realm {
    pub fn new(options: RealmOptions) -> Self {
        let location = url::Url::parse(&options.url)
            .unwrap_or_else(|_| url::Url::parse("about:blank").expect("valid URL"));
        let host = Rc::new(RefCell::new(Host {
            doc: Document::default(),
            data_key: JsSymbol::new(Some(JsString::from("data"))).expect("symbol"),
            stop_key: JsSymbol::new(Some(JsString::from("stop"))).expect("symbol"),
            wrappers: HashMap::new(),
            protos: None,
            custom: custom_elements::State::default(),
            selection: None,
            all: None,
            listeners: HashMap::new(),
            handlers: HashMap::new(),
            attr_handlers: HashMap::new(),
            timers: BTreeMap::new(),
            next_timer: 0,
            history: vec![history::Entry {
                url: location.clone(),
                state: JsValue::null(),
            }],
            history_index: 0,
            history_ops: Vec::new(),
            location,
            location_object: None,
            user_agent: options.user_agent,
            viewport: options.viewport,
            started: Instant::now(),
            navigation: None,
            ready_state: "loading",
            loaded_at: [None; 2],
            local_storage: Vec::new(),
            session_storage: Vec::new(),
            fetches: Vec::new(),
            pending_fetches: HashMap::new(),
            current_script: None,
            perf_entries: Vec::new(),
            sheets: HashMap::new(),
            next_fetch: 0,
            console: Vec::new(),
            boxes: Arc::default(),
            timer_nesting: 0,
            in_idle_callback: false,
            layout_hook: None,
            forced_layout: None,
            layouts: 0,
            observers: Vec::new(),
            observer_check: JsValue::undefined(),
            observer_check_queued: false,
            scroll: (0.0, 0.0),
            page_size: options.viewport,
            scroll_request: None,
            focused: None,
            focus_request: None,
            media_watches: Vec::new(),
            media: media_element::State::default(),
            canvas: canvas::State::default(),
            images: image_element::State::default(),
            mutation_observers: Vec::new(),
            blob_urls: HashMap::new(),
            mutation_delivery_queued: false,
            profile: None,
        }));
        let modules = Rc::new(modules::PageModules::default());
        *modules.document_url.borrow_mut() = options.url.clone();
        let mut ctx = boa_engine::context::ContextBuilder::new()
            .module_loader(Rc::new(modules::Loader(modules.clone())))
            .build()
            .expect("JavaScript context");
        // Folding constants walks every function of a script before it runs, though most are
        // never called, and saves next to nothing in those that are.
        ctx.set_optimizer_options(OptimizerOptions::empty());
        ctx.runtime_limits_mut()
            .set_loop_iteration_limit(LOOP_LIMIT);
        ctx.runtime_limits_mut()
            .set_stack_size_limit(VALUE_STACK_LIMIT);
        ctx.runtime_limits_mut()
            .set_recursion_limit(RECURSION_LIMIT);
        ctx.insert_data(HostRef(host.clone()));
        let node = dom::node_proto(&mut ctx);
        let document = dom::document_proto(&mut ctx, &node);
        let interfaces =
            interfaces::build(&mut ctx, &node, &document).expect("interface prototypes");
        let protos = Protos {
            interfaces: Rc::new(interfaces),
            style: dom::style_proto(&mut ctx),
            token_list: dom::token_list_proto(&mut ctx),
            event: events::event_proto(&mut ctx),
        };
        host.borrow_mut().protos = Some(protos);
        window::install(&mut ctx);
        if let Err(e) = targets::install(&mut ctx) {
            host::report(&ctx, &e);
        }
        if let Err(e) = interfaces::install(&mut ctx) {
            host::report(&ctx, &e);
        }
        if let Err(e) = media_element::install(&mut ctx) {
            host::report(&ctx, &e);
        }
        image_element::install(&mut ctx);
        if let Err(e) = traversal::install(&mut ctx) {
            host::report(&ctx, &e);
        }
        if let Err(e) = range::install(&mut ctx) {
            host::report(&ctx, &e);
        }
        webapi::install(&mut ctx);
        url_api::install(&mut ctx);
        if let Err(e) = cssom::install(&mut ctx) {
            host::report(&ctx, &e);
        }
        if let Err(e) = blob::install(&mut ctx) {
            host::report(&ctx, &e);
        }
        fetch_api::install(&mut ctx);
        if let Err(e) = canvas::install(&mut ctx) {
            host::report(&ctx, &e);
        }
        if let Err(e) = platform::install(&mut ctx) {
            host::report(&ctx, &e);
        }
        Realm {
            ctx,
            host,
            modules,
            inline_modules: 0,
        }
    }

    /// Runs a page's scripts in document order (module scripts are deferred
    /// like every script here, so document order is their execution order).
    pub fn run_page_scripts(&mut self, doc: &mut Document, page: &PageScripts) {
        self.add_modules(page.modules.iter().cloned());
        for (i, s) in page.scripts.iter().enumerate() {
            match s {
                PageScript::Classic(src) => {
                    let node = page.nodes.get(i).copied().flatten();
                    let label = format!("script #{}", i + 1);
                    self.enter_as(doc, Some(("classic", &label)), |ctx| match node {
                        Some(node) => script_element::run(ctx, node, src, None),
                        None => {
                            if let Err(e) = ctx.eval(Source::from_bytes(src.as_bytes())) {
                                report(ctx, &e);
                            }
                        }
                    });
                }
                PageScript::Module { url, source } => self.run_module(doc, url.as_deref(), source),
            }
        }
    }

    /// Supplies fetched module sources by absolute URL (see [`modules`]).
    pub fn add_modules(&mut self, sources: impl IntoIterator<Item = (String, String)>) {
        self.modules.add_sources(sources);
    }

    /// Runs a module script: the external module at `url` (`source` is its
    /// text), or an inline one when `url` is `None`. Imports are served from
    /// [`Realm::add_modules`]; errors go to the console.
    pub fn run_module(&mut self, doc: &mut Document, url: Option<&str>, source: &str) {
        let url = match url {
            Some(u) => u.to_owned(),
            None => {
                self.inline_modules += 1;
                // Inline modules resolve imports against the document URL; the
                // fragment only keeps their records apart.
                let base = self.modules.document_url.borrow().clone();
                let mut u = url::Url::parse(&base)
                    .unwrap_or_else(|_| url::Url::parse("about:blank").expect("valid URL"));
                u.set_fragment(Some(&format!("inline-module-{}", self.inline_modules)));
                u.to_string()
            }
        };
        let modules = self.modules.clone();
        let promise = self.enter_as(doc, Some(("module", &url)), |ctx| {
            match modules.record(&url, source, ctx) {
                Ok(m) => Some(m.load_link_evaluate(ctx)),
                Err(e) => {
                    report(ctx, &e);
                    None
                }
            }
        });
        if let Some(p) = promise
            && let boa_engine::builtins::promise::PromiseState::Rejected(err) = p.state()
        {
            let err = boa_engine::JsError::from_opaque(err);
            report(&self.ctx, &err);
        }
    }

    /// Runs `f` with `doc` lent to the realm, then drains the microtask queue.
    fn enter<R>(&mut self, doc: &mut Document, f: impl FnOnce(&mut Context) -> R) -> R {
        self.enter_as(doc, None, f)
    }

    /// [`Realm::enter`] that, when profiling, records `f` as an entry of the
    /// given kind and label and the microtask drain as its own `microtasks` entry.
    fn enter_as<R>(
        &mut self,
        doc: &mut Document,
        what: Option<(&'static str, &str)>,
        f: impl FnOnce(&mut Context) -> R,
    ) -> R {
        std::mem::swap(doc, &mut self.host.borrow_mut().doc);
        // Changes made outside the realm (parser, embedder) are not reported to observers.
        self.host.borrow_mut().doc.take_mutations();
        let profiling = profile::enabled(&self.ctx);
        let start = profiling.then(Instant::now);
        let r = f(&mut self.ctx);
        if let (Some(start), Some((kind, label))) = (start, what) {
            profile::entry(&self.ctx, kind, label, start.elapsed());
        }
        self.drain_jobs(what.map_or("", |(_, l)| l));
        self.finish_entry();
        std::mem::swap(doc, &mut self.host.borrow_mut().doc);
        r
    }

    /// Drains the microtask queue, reporting errors and timing it when profiling.
    fn drain_jobs(&mut self, label: &str) {
        let start = profile::enabled(&self.ctx).then(Instant::now);
        if let Err(e) = self.ctx.run_jobs() {
            report(&self.ctx, &e);
        }
        if let Some(start) = start {
            profile::entry(&self.ctx, "microtasks", label, start.elapsed());
        }
    }

    /// Notes the document size while the realm still holds the document.
    fn finish_entry(&mut self) {
        image_element::start_loads(&mut self.ctx);
        canvas::sweep_if_worthwhile(&mut self.ctx);
        let mut h = self.host.borrow_mut();
        let nodes = h.doc.len();
        if let Some(p) = h.profile.as_mut() {
            p.nodes = nodes;
        }
    }

    /// Starts recording a script profile (see [`Realm::take_profile`]).
    pub fn enable_profile(&mut self) {
        self.host.borrow_mut().profile = Some(Box::default());
    }

    /// The profile recorded since [`Realm::enable_profile`] as JSON, ending the
    /// recording. `None` when profiling was off.
    pub fn take_profile(&mut self) -> Option<String> {
        let mut h = self.host.borrow_mut();
        let p = h.profile.take()?;
        Some(p.to_json(h.wrappers.len()))
    }

    /// Runs a classic script; exceptions go to the console.
    pub fn run_script(&mut self, doc: &mut Document, source: &str) {
        self.run_classic(doc, source, "classic", "eval");
    }

    fn run_classic(&mut self, doc: &mut Document, source: &str, kind: &'static str, label: &str) {
        self.enter_as(doc, Some((kind, label)), |ctx| {
            if let Err(e) = ctx.eval(Source::from_bytes(source.as_bytes())) {
                report(ctx, &e);
            }
        });
    }

    /// Evaluates `source` and returns the result as display text (tests, devtools).
    pub fn eval(&mut self, doc: &mut Document, source: &str) -> Result<String, String> {
        self.enter(doc, |ctx| {
            ctx.eval(Source::from_bytes(source.as_bytes()))
                .map(|v| match v.as_string() {
                    Some(s) => s.to_std_string_escaped(),
                    None => v.display().to_string(),
                })
                .map_err(|e| e.to_string())
        })
    }

    /// Parsing finished: `DOMContentLoaded`, then `load` (all subresources are
    /// fetched before scripts run, so both fire together).
    pub fn document_loaded(&mut self, doc: &mut Document) {
        self.enter_as(doc, Some(("load", "DOMContentLoaded+load")), |ctx| {
            host(ctx).borrow_mut().ready_state = "interactive";
            media_element::start_all(ctx);
            let ev = events::make_event(ctx, "DOMContentLoaded", true, false, true);
            let _ = events::dispatch(ctx, Target::Node(NodeId::ROOT), &ev);
            perf::record_loaded(ctx, 0);
            image_element::fire_finished(ctx);
            if image_element::delays_load(ctx) {
                host(ctx).borrow_mut().images.load_deferred = true;
            } else {
                finish_load(ctx);
            }
        });
    }

    /// A user click on `target`. Returns `false` if a listener called `preventDefault()`.
    pub fn click(&mut self, doc: &mut Document, target: NodeId) -> bool {
        self.host.borrow_mut().media.activated = true;
        self.enter_as(doc, Some(("event", "click")), |ctx| {
            dispatch_click(ctx, target)
        })
    }

    /// Earliest pending timer.
    pub fn next_timer(&self) -> Option<Instant> {
        self.host.borrow().timers.values().map(|t| t.due).min()
    }

    /// Fires the timers due at `now`, which may lie ahead (for tests); bounded per call.
    pub fn run_timers(&mut self, doc: &mut Document, now: Instant) {
        self.run_timers_until(doc, TIMER_SLICE, || now);
    }

    /// Fires timers as they come due, also those they set themselves, and starts no
    /// further one after `slice`.
    pub fn run_due_timers(&mut self, doc: &mut Document, slice: std::time::Duration) {
        self.run_timers_until(doc, slice, Instant::now);
    }

    fn run_timers_until(
        &mut self,
        doc: &mut Document,
        slice: std::time::Duration,
        clock: impl Fn() -> Instant,
    ) {
        self.enter(doc, |ctx| {
            let started = Instant::now();
            for _ in 0..TIMER_BUDGET {
                if started.elapsed() >= slice {
                    break;
                }
                let now = clock();
                let next = {
                    let h = host(ctx);
                    let mut h = h.borrow_mut();
                    let Some((&id, _)) = h
                        .timers
                        .iter()
                        .filter(|(_, t)| t.due <= now)
                        .min_by_key(|(id, t)| (t.waits_for_idle(now), t.due, **id))
                    else {
                        break;
                    };
                    let t = h.timers.remove(&id).expect("present");
                    let fired = (t.callback.clone(), t.args.clone(), id, t.idle);
                    h.timer_nesting = t.nesting;
                    h.in_idle_callback = t.idle.is_some();
                    if let Some(every) = t.every {
                        h.timers.insert(
                            id,
                            host::Timer {
                                due: now + every,
                                ..t
                            },
                        );
                    }
                    fired
                };
                let start = profile::enabled(ctx).then(Instant::now);
                match next.3 {
                    Some(idle) => {
                        let deadline = window::idle_deadline(ctx, idle);
                        window::fire_timer(ctx, &next.0, &[deadline]);
                    }
                    None => window::fire_timer(ctx, &next.0, &next.1),
                }
                let label = format!("timer #{}", next.2);
                if let Some(start) = start {
                    profile::entry(ctx, "timer", &label, start.elapsed());
                }
                let start = start.map(|_| Instant::now());
                if let Err(e) = ctx.run_jobs() {
                    report(ctx, &e);
                }
                if let Some(start) = start {
                    profile::entry(ctx, "microtasks", &label, start.elapsed());
                }
                let h = host(ctx);
                let mut h = h.borrow_mut();
                h.timer_nesting = 0;
                h.in_idle_callback = false;
            }
        });
    }

    /// Navigation requested by script (`location.href = …`, link `click()`).
    pub fn take_navigation(&mut self) -> Option<String> {
        self.host.borrow_mut().navigation.take()
    }

    /// Session-history changes scripts made since the last call, in order.
    pub fn take_history(&mut self) -> Vec<HistoryOp> {
        std::mem::take(&mut self.host.borrow_mut().history_ops)
    }

    /// Moves `delta` entries within this document's own history (entries it created
    /// with `pushState`) and fires `popstate`. `false` when there is no such entry,
    /// and the embedder should load the target instead.
    pub fn traverse_history(&mut self, doc: &mut Document, delta: i32) -> bool {
        self.enter_as(doc, Some(("event", "popstate")), |ctx| {
            history::traverse(ctx, delta)
        })
    }

    /// `fetch()` calls waiting for the embedder.
    pub fn take_fetches(&mut self) -> Vec<FetchRequest> {
        std::mem::take(&mut self.host.borrow_mut().fetches)
    }

    /// Settles fetch `id`: resolves its promise or completes its `XMLHttpRequest`.
    pub fn finish_fetch(
        &mut self,
        doc: &mut Document,
        id: u32,
        result: Result<FetchResponse, String>,
    ) {
        let Some(pending) = self.host.borrow_mut().pending_fetches.remove(&id) else {
            return;
        };
        if let host::Pending::Script(node, url) = pending {
            let label = format!("script {url}");
            self.enter_as(doc, Some(("classic", &label)), |ctx| match result {
                Ok(r) if r.status == 0 || (200..300).contains(&r.status) => {
                    let source = String::from_utf8_lossy(&r.body);
                    script_element::run(ctx, node, &source, Some(&url));
                    script_element::fire(ctx, node, "load");
                }
                _ => script_element::fire(ctx, node, "error"),
            });
            return;
        }
        let label = format!("fetch #{id}");
        self.enter_as(doc, Some(("fetch", &label)), |ctx| {
            let outcome = match (pending, result) {
                (host::Pending::Xhr(x), result) => {
                    xhr::finish(ctx, &x, result);
                    Ok(JsValue::undefined())
                }
                (host::Pending::Promise(resolve, _), Ok(r)) => fetch_api::make_response(ctx, &r)
                    .and_then(|resp| resolve.call(&JsValue::undefined(), &[resp.into()], ctx)),
                (host::Pending::Promise(_, reject), Err(msg)) => {
                    host::type_error(&format!("fetch failed: {msg}"))
                        .into_opaque(ctx)
                        .and_then(|e| reject.call(&JsValue::undefined(), &[e], ctx))
                }
                // Settled above.
                (host::Pending::Script(..), _) => Ok(JsValue::undefined()),
            };
            if let Err(e) = outcome {
                report(ctx, &e);
            }
        });
    }

    /// Console lines logged since the last call.
    pub fn take_console(&mut self) -> Vec<String> {
        std::mem::take(&mut self.host.borrow_mut().console)
    }

    /// Serialized origin of the document, `"null"` when opaque.
    pub fn origin(&self) -> String {
        self.host.borrow().location.origin().ascii_serialization()
    }

    /// Viewport in CSS px, as scripts see it.
    pub fn viewport(&self) -> (f32, f32) {
        self.host.borrow().viewport
    }

    /// The viewport changed: updates `innerWidth`/`innerHeight`, re-evaluates
    /// watched media queries (`change` events) and fires `resize`.
    pub fn set_viewport(&mut self, doc: &mut Document, width: f32, height: f32) {
        {
            let mut h = self.host.borrow_mut();
            if h.viewport == (width, height) {
                return;
            }
            h.viewport = (width, height);
        }
        self.enter_as(doc, Some(("event", "resize")), |ctx| {
            media::viewport_changed(ctx);
            let ev = events::make_event(ctx, "resize", false, false, true);
            if let Err(e) = events::dispatch(ctx, Target::Window, &ev) {
                report(ctx, &e);
            }
        });
    }

    /// Hands scripts the embedder's latest layout: element boxes, the document
    /// scroll offset and the scrollable size (all document CSS px). Boxes are a
    /// snapshot: DOM changes made since are not reflected until the next layout.
    /// Observers report what changed from the next timers.
    pub fn set_layout(&mut self, boxes: Arc<Geometry>, scroll: (f32, f32), page_size: (f32, f32)) {
        geometry::set_layout(&mut self.host.borrow_mut(), boxes, scroll, page_size);
    }

    /// Lets scripts lay out the document they are changing: `hook` is called when one
    /// asks for the size or position of an element. `None` leaves them the last layout.
    pub fn set_layout_hook(&mut self, hook: Option<LayoutHook>) {
        self.host.borrow_mut().layout_hook = hook;
    }

    /// Document scroll offset requested by `scrollTo()`/`scrollBy()`/`scrollTop = …`.
    pub fn take_scroll(&mut self) -> Option<(f32, f32)> {
        self.host.borrow_mut().scroll_request.take()
    }

    /// Focus change by `focus()` or `blur()`: the element that has it now, if any. Its
    /// events have been fired.
    pub fn take_focus(&mut self) -> Option<Option<NodeId>> {
        self.host.borrow_mut().focus_request.take()
    }

    /// Fires a trusted event of type `ty` at `target` (form `input`, `change`,
    /// `submit`, …). `focus` and `blur` move the focus and do not bubble, others do.
    /// Returns `false` if a listener called `preventDefault()`.
    pub fn fire(&mut self, doc: &mut Document, target: NodeId, ty: &str, cancelable: bool) -> bool {
        self.enter_as(doc, Some(("event", ty)), |ctx| {
            let focused = host(ctx).borrow().focused;
            match ty {
                "focus" => move_focus(ctx, Some(target)),
                "blur" if focused == Some(target) => move_focus(ctx, None),
                "blur" => {}
                _ => {
                    let bubbles = !matches!(ty, "load" | "error");
                    return fire_trusted(ctx, target, ty, bubbles, cancelable);
                }
            }
            true
        })
    }
}

/// The window's `load` event.
pub(crate) fn finish_load(ctx: &mut Context) {
    host(ctx).borrow_mut().ready_state = "complete";
    let ev = events::make_event(ctx, "load", false, false, true);
    let _ = events::dispatch(ctx, Target::Window, &ev);
    perf::record_loaded(ctx, 1);
}

fn fire_trusted(
    ctx: &mut Context,
    target: NodeId,
    ty: &str,
    bubbles: bool,
    cancelable: bool,
) -> bool {
    let ev = events::make_event(ctx, ty, bubbles, cancelable, true);
    match events::dispatch(ctx, Target::Node(target), &ev) {
        Ok(v) => v,
        Err(e) => {
            report(ctx, &e);
            true
        }
    }
}

/// Moves the focus to `to` (`None`: to the body) and fires the events for it.
fn move_focus(ctx: &mut Context, to: Option<NodeId>) {
    let old = std::mem::replace(&mut host(ctx).borrow_mut().focused, to);
    if old == to {
        return;
    }
    if let Some(old) = old {
        fire_trusted(ctx, old, "blur", false, false);
        fire_trusted(ctx, old, "focusout", true, false);
    }
    // A listener may have moved the focus on.
    if let Some(new) = to.filter(|_| host(ctx).borrow().focused == to) {
        fire_trusted(ctx, new, "focus", false, false);
        fire_trusted(ctx, new, "focusin", true, false);
    }
}

/// `element.focus()`.
pub(crate) fn script_focus(ctx: &mut Context, el: NodeId) {
    if host::with_doc(ctx, |d| is_focusable(d, el)) {
        move_focus(ctx, Some(el));
        let h = host(ctx);
        let mut h = h.borrow_mut();
        h.focus_request = Some(h.focused);
    }
}

/// `element.blur()`.
pub(crate) fn script_blur(ctx: &mut Context, el: NodeId) {
    if host(ctx).borrow().focused == Some(el) {
        move_focus(ctx, None);
        let h = host(ctx);
        let mut h = h.borrow_mut();
        h.focus_request = Some(h.focused);
    }
}

/// Whether `el` can have the focus (HTML "focusable area", without looking at its boxes).
fn is_focusable(d: &Document, el: NodeId) -> bool {
    if !d.is_connected(el) {
        return false;
    }
    let control = match d.local_name(el) {
        Some("input") => !d
            .attr(el, "type")
            .is_some_and(|t| t.eq_ignore_ascii_case("hidden")),
        Some("textarea" | "select" | "button") => true,
        Some("a" | "area") if d.attr(el, "href").is_some() => return true,
        Some("iframe" | "summary") => return true,
        _ => false,
    };
    if control {
        return d.attr(el, "disabled").is_none();
    }
    d.attr(el, "tabindex")
        .is_some_and(|t| t.trim().parse::<i32>().is_ok())
        || d.attr(el, "contenteditable")
            .is_some_and(|c| !c.eq_ignore_ascii_case("false"))
}

/// Dispatches a trusted click and performs the link activation default action.
pub(crate) fn dispatch_click(ctx: &mut Context, target: NodeId) -> bool {
    let ev = events::make_event(ctx, "click", true, true, true);
    match events::dispatch(ctx, Target::Node(target), &ev) {
        Ok(v) => v,
        Err(e) => {
            report(ctx, &e);
            true
        }
    }
}

/// `element.click()`: like a user click, plus following the enclosing link.
pub(crate) fn click(ctx: &mut Context, target: NodeId) {
    if dispatch_click(ctx, target) {
        let href = host::with_doc(ctx, |d| {
            let mut cur = Some(target);
            while let Some(c) = cur {
                if d.local_name(c) == Some("a")
                    && let Some(h) = d.attr(c, "href")
                {
                    return Some(h.to_owned());
                }
                cur = d.parent_element(c);
            }
            None
        });
        if let Some(h) = href
            && let Some(u) = host::resolve_url(ctx, &h)
            && u.scheme() != "javascript"
        {
            host(ctx).borrow_mut().navigation = Some(u.to_string());
        }
    }
}

#[cfg(test)]
mod canvas_tests;
#[cfg(test)]
mod tests;
