//! `<img>` for scripts (HTML §4.8.4.3): loading, `load` and `error`, natural sizes, and
//! the pictures and video frames that a canvas draws.
//!
//! Two parties load pictures. The embedder's page loads those of its document as it lays
//! it out, and answers questions about them through the [`ImageHook`]. An element whose
//! address a script set, which may never enter the document, is loaded on request of the
//! realm: [`Realm::take_image_requests`] and [`Realm::finish_image`].

use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;

use boa_engine::{Context, JsArgs, JsObject, JsValue, NativeFunction};
use sinter_canvas::Image;
use sinter_dom::{CrossOrigin, Document, ImageKey, NodeId};

use crate::Realm;
use crate::blob::{Blob, resolve_object_url};
use crate::host::{define_accessor, host, protos, resolve_url, this_node, with_doc, with_doc_mut};
use crate::script_element::fire;

/// Converted pictures kept for the next `drawImage`.
const MAX_CONVERTED: usize = 64 << 20;

/// A decoded picture.
#[derive(Clone)]
pub struct Picture {
    /// Natural size in CSS pixels.
    pub size: (f32, f32),
    /// Scripts may read its pixels: it comes from the page's own origin, or its server
    /// allows the page to read it. `false` whenever that is not certain.
    pub clean: bool,
    /// Bytes it holds.
    pub bytes: usize,
    /// Tells pictures apart as long as this one exists, such as an address.
    pub id: usize,
    /// Its pixels in the form canvases use; `None` if there is no memory for them.
    pub pixels: Rc<dyn Fn() -> Option<Image>>,
}

impl fmt::Debug for Picture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Picture")
            .field("size", &self.size)
            .field("clean", &self.clean)
            .finish_non_exhaustive()
    }
}

/// How far a picture is.
#[derive(Debug, Clone)]
pub enum ImageStatus {
    /// It did not load, or never will.
    Broken,
    Loading,
    Ready(Picture),
}

/// Looks up a picture of the page by the address in its attribute.
pub type ImageHook = Rc<dyn Fn(&str, CrossOrigin) -> ImageStatus>;

/// A picture a script wants. The embedder answers with [`Realm::finish_image`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageRequest {
    pub key: ImageKey,
    /// The encoded picture, if it is a blob of the page: then nothing is to be fetched.
    pub data: Option<Vec<u8>>,
}

#[derive(Debug)]
enum Phase {
    /// No address.
    Empty,
    Loading,
    Broken,
    Ready(Picture),
}

/// An `<img>` whose address a script set.
#[derive(Debug)]
struct Entry {
    phase: Phase,
    key: Option<ImageKey>,
    /// Counts the addresses it had.
    serial: u32,
    /// A task will fire its event.
    event_queued: bool,
}

#[derive(Debug)]
struct Frame {
    load: u32,
    picture: Picture,
}

/// Images of a realm.
#[derive(Default)]
pub(crate) struct State {
    pub hook: Option<ImageHook>,
    entries: HashMap<NodeId, Entry>,
    /// Elements to look at once the script is done, which may set `crossOrigin` after
    /// `src`. A blob is kept from here on, as the page may revoke its address.
    dirty: Vec<(NodeId, Option<Blob>)>,
    requests: Vec<ImageRequest>,
    frames: HashMap<NodeId, Frame>,
    converted: Vec<(Picture, Image)>,
    /// The window's `load` event waits for images.
    pub load_deferred: bool,
}

impl State {
    /// Elements that hold a picture, and its bytes.
    pub fn sizes(&self) -> impl Iterator<Item = (NodeId, usize)> {
        self.entries.iter().filter_map(|(n, e)| match &e.phase {
            Phase::Ready(p) => Some((*n, p.bytes)),
            _ => None,
        })
    }

    pub fn bytes(&self) -> usize {
        self.sizes().map(|(_, b)| b).sum()
    }

    /// Whether an event will still fire at `node`, which keeps it alive.
    pub fn is_busy(&self, node: NodeId) -> bool {
        (self.entries.get(&node))
            .is_some_and(|e| e.event_queued || matches!(e.phase, Phase::Loading))
    }

    pub fn retain(&mut self, keep: impl Fn(NodeId) -> bool) {
        self.entries.retain(|n, _| keep(*n));
    }
}

/// A script changed attribute `attr` of `id`: if that names another picture, it loads
/// when the script is done.
pub(crate) fn attribute_changed(ctx: &mut Context, id: NodeId, attr: &str) {
    let relevant = ["src", "srcset", "crossorigin"]
        .iter()
        .any(|a| attr.eq_ignore_ascii_case(a));
    if !relevant || with_doc(ctx, |d| d.local_name(id) != Some("img")) {
        return;
    }
    let source = with_doc(ctx, |d| d.image_source(id).map(str::to_owned));
    let blob = source
        .filter(|s| s.starts_with("blob:"))
        .and_then(|s| resolve_object_url(ctx, &s));
    let h = host(ctx);
    let images = &mut h.borrow_mut().images;
    let entry = images.entries.entry(id).or_insert(Entry {
        phase: Phase::Empty,
        key: None,
        serial: 0,
        event_queued: false,
    });
    entry.phase = Phase::Loading;
    entry.key = None;
    entry.serial = entry.serial.wrapping_add(1);
    images.dirty.retain(|(n, _)| *n != id);
    images.dirty.push((id, blob));
}

/// The absolute address of a picture the page may load.
fn allowed_url(ctx: &Context, raw: &str) -> Option<String> {
    let url = resolve_url(ctx, raw)?;
    let allowed = match url.scheme() {
        "http" | "https" | "data" => true,
        // Web pages must not reach local files.
        "file" => host(ctx).borrow().location.scheme() == "file",
        _ => false,
    };
    allowed.then(|| url.to_string())
}

/// Starts loading the pictures whose addresses the script that just ended has set.
pub(crate) fn start_loads(ctx: &mut Context) {
    let h = host(ctx);
    let dirty = std::mem::take(&mut h.borrow_mut().images.dirty);
    for (id, blob) in dirty {
        let (source, cors, named) = with_doc(ctx, |d| {
            let named = d.attr(id, "src").is_some() || d.attr(id, "srcset").is_some();
            let source = d.image_source(id).map(str::to_owned);
            (source, d.cross_origin(id), named)
        });
        let request = match (source, blob) {
            (Some(url), Some(blob)) => Some(ImageRequest {
                key: ImageKey::plain(url),
                data: Some(blob.bytes.to_vec()),
            }),
            (Some(raw), None) => allowed_url(ctx, &raw).map(|url| ImageRequest {
                key: ImageKey { url, cors },
                data: None,
            }),
            (None, _) => None,
        };
        let mut h = h.borrow_mut();
        let images = &mut h.images;
        let event = match request {
            None => {
                let phase = if named { Phase::Broken } else { Phase::Empty };
                set_phase(images, id, phase);
                named.then_some("error")
            }
            Some(request) => {
                let known = images.entries.values().find_map(|e| match &e.phase {
                    Phase::Ready(p) if e.key.as_ref() == Some(&request.key) => Some(p.clone()),
                    _ => None,
                });
                let asked = (images.entries.values())
                    .any(|e| e.key.as_ref() == Some(&request.key) && is_loading(e));
                if let Some(e) = images.entries.get_mut(&id) {
                    e.key = Some(request.key.clone());
                }
                match known {
                    Some(p) => {
                        set_phase(images, id, Phase::Ready(p));
                        Some("load")
                    }
                    None => {
                        if !asked {
                            images.requests.push(request);
                        }
                        None
                    }
                }
            }
        };
        drop(h);
        if let Some(ty) = event {
            queue_event(ctx, id, ty);
        }
    }
}

fn is_loading(e: &Entry) -> bool {
    matches!(e.phase, Phase::Loading)
}

fn set_phase(images: &mut State, id: NodeId, phase: Phase) {
    if let Some(e) = images.entries.get_mut(&id) {
        e.phase = phase;
    }
}

fn queue_event(ctx: &mut Context, id: NodeId, ty: &'static str) {
    let serial = {
        let h = host(ctx);
        let mut h = h.borrow_mut();
        let Some(e) = h.images.entries.get_mut(&id) else {
            return;
        };
        e.event_queued = true;
        e.serial
    };
    let task = NativeFunction::from_copy_closure(move |_, _, ctx| {
        let h = host(ctx);
        let current = match h.borrow_mut().images.entries.get_mut(&id) {
            Some(e) if e.serial == serial => {
                e.event_queued = false;
                true
            }
            _ => false,
        };
        if current {
            fire(ctx, id, ty);
        }
        Ok(JsValue::undefined())
    })
    .to_js_function(ctx.realm());
    crate::window::queue_task(ctx, task.into());
}

/// How far the picture of `<img>` element `id` is.
pub(crate) fn status(ctx: &Context, id: NodeId) -> ImageStatus {
    let h = host(ctx);
    let h = h.borrow();
    if let Some(e) = h.images.entries.get(&id) {
        return match &e.phase {
            Phase::Empty | Phase::Loading => ImageStatus::Loading,
            Phase::Broken => ImageStatus::Broken,
            Phase::Ready(p) => ImageStatus::Ready(p.clone()),
        };
    }
    let source = h.doc.image_source(id).map(str::to_owned);
    let cors = h.doc.cross_origin(id);
    let hook = h.images.hook.clone();
    drop(h);
    match (source, hook) {
        (Some(raw), Some(hook)) => hook(&raw, cors),
        _ => ImageStatus::Loading,
    }
}

/// The pixels of a picture, converted once as long as it is in use.
pub(crate) fn pixels(ctx: &Context, picture: &Picture) -> Option<Image> {
    let h = host(ctx);
    {
        let converted = &mut h.borrow_mut().images.converted;
        if let Some(i) = converted.iter().position(|(p, _)| p.id == picture.id) {
            let hit = converted.remove(i);
            let image = hit.1.clone();
            converted.push(hit);
            return Some(image);
        }
    }
    let image = (picture.pixels)()?;
    let size = |i: &Image| i.premultiplied_pixels().len();
    if size(&image) <= MAX_CONVERTED {
        let converted = &mut h.borrow_mut().images.converted;
        converted.push((picture.clone(), image.clone()));
        // The least recently used ones are in front.
        let mut total: usize = converted.iter().map(|(_, i)| size(i)).sum();
        while total > MAX_CONVERTED {
            total -= size(&converted.remove(0).1);
        }
    }
    Some(image)
}

/// The frame a `<video>` shows, and whether scripts may read it.
pub(crate) fn video_frame(ctx: &mut Context, id: NodeId) -> Option<(Image, bool)> {
    let (load, picture) = {
        let h = host(ctx);
        let h = h.borrow();
        let f = h.images.frames.get(&id)?;
        (f.load, f.picture.clone())
    };
    let own = crate::media_element::plays_own_data(ctx, id, load)?;
    Some(((picture.pixels)()?, own && picture.clean))
}

// --- Events of the page's images ----------------------------------------------------------------

/// The document's `<img>` elements that the page loads.
fn page_images(ctx: &Context) -> Vec<NodeId> {
    let h = host(ctx);
    let h = h.borrow();
    let d = &h.doc;
    d.descendant_elements(NodeId::ROOT)
        .filter(|&n| d.local_name(n) == Some("img") && d.image_source(n).is_some())
        .filter(|n| !h.images.entries.contains_key(n))
        .collect()
}

/// Fires the events of the images that were done before the scripts ran.
pub(crate) fn fire_finished(ctx: &mut Context) {
    let hooked = host(ctx).borrow().images.hook.is_some();
    for id in page_images(ctx) {
        match status(ctx, id) {
            ImageStatus::Ready(_) => fire(ctx, id, "load"),
            ImageStatus::Broken => fire(ctx, id, "error"),
            // An embedder without images.
            ImageStatus::Loading if !hooked => fire(ctx, id, "load"),
            ImageStatus::Loading => {}
        }
    }
}

/// Whether the window's `load` event has to wait. It does so for images only in
/// documents with a canvas, whose scripts expect to draw them then; others get it
/// as soon as their scripts ran.
pub(crate) fn delays_load(ctx: &Context) -> bool {
    {
        let h = host(ctx);
        let h = h.borrow();
        if !h.doc.has_canvas() || h.images.hook.is_none() {
            return false;
        }
        let waits = |n: &NodeId| h.images.entries.get(n).is_some_and(is_loading);
        if h.images.entries.keys().any(waits) {
            return true;
        }
    }
    (page_images(ctx).into_iter()).any(|id| matches!(status(ctx, id), ImageStatus::Loading))
}

fn settle_load(ctx: &mut Context) {
    let deferred = host(ctx).borrow().images.load_deferred;
    if deferred && !delays_load(ctx) {
        host(ctx).borrow_mut().images.load_deferred = false;
        crate::finish_load(ctx);
    }
}

// --- The element's interface --------------------------------------------------------------------

/// `complete`.
pub(crate) fn complete(ctx: &Context, id: NodeId) -> bool {
    if let Some(e) = host(ctx).borrow().images.entries.get(&id) {
        return !is_loading(e);
    }
    let h = host(ctx);
    let waits = {
        let h = h.borrow();
        h.images.hook.is_some() && h.doc.image_source(id).is_some()
    };
    !waits || !matches!(status(ctx, id), ImageStatus::Loading)
}

/// `naturalWidth` and `naturalHeight`.
pub(crate) fn natural_size(ctx: &Context, id: NodeId) -> (u32, u32) {
    match status(ctx, id) {
        ImageStatus::Ready(p) => (p.size.0.round() as u32, p.size.1.round() as u32),
        _ => (0, 0),
    }
}

/// `width` and `height`: as laid out, else as the attributes say, else the natural size.
fn define_side(ctx: &mut Context, proto: &JsObject, name: &'static str) {
    let get = NativeFunction::from_copy_closure(move |this, _, ctx| {
        let id = this_node(ctx, this)?;
        let side = usize::from(name == "height");
        let shown = host(ctx).borrow().boxes.get(&id).copied();
        if let Some(b) = shown {
            return Ok((b[2 + side].round() as u32).into());
        }
        let given = with_doc(ctx, |d| {
            let v = d.attr(id, name)?.trim();
            let end = v.find(|c: char| !c.is_ascii_digit()).unwrap_or(v.len());
            v[..end].parse::<u32>().ok()
        });
        let natural = natural_size(ctx, id);
        Ok(given.unwrap_or([natural.0, natural.1][side]).into())
    });
    let set = NativeFunction::from_copy_closure(move |this, args, ctx| {
        let id = this_node(ctx, this)?;
        let n = args.get_or_undefined(0).to_u32(ctx)?;
        with_doc_mut(ctx, |d| d.set_attr(id, name, &n.to_string()));
        Ok(JsValue::undefined())
    });
    define_accessor(ctx, proto, name, get, Some(set));
}

pub(crate) fn install(ctx: &mut Context) {
    let proto = protos(ctx).interfaces.named("HTMLImageElement");
    define_side(ctx, &proto, "width");
    define_side(ctx, &proto, "height");
}

// --- For the embedder ---------------------------------------------------------------------------

impl Realm {
    /// Lets scripts see the pictures the page itself loads. With a hook, the embedder
    /// reports each of them to [`Realm::page_image_done`].
    pub fn set_image_hook(&mut self, hook: Option<ImageHook>) {
        self.host.borrow_mut().images.hook = hook;
    }

    /// Pictures that scripts want since the last call.
    pub fn take_image_requests(&mut self) -> Vec<ImageRequest> {
        std::mem::take(&mut self.host.borrow_mut().images.requests)
    }

    /// Answers an [`ImageRequest`]: the picture, or `None` if it failed.
    pub fn finish_image(&mut self, doc: &mut Document, key: &ImageKey, picture: Option<Picture>) {
        let mut nodes: Vec<NodeId> = {
            let images = &mut self.host.borrow_mut().images;
            let waiting = |e: &Entry| is_loading(e) && e.key.as_ref() == Some(key);
            let entries = images.entries.iter_mut().filter(|(_, e)| waiting(e));
            entries
                .map(|(n, e)| {
                    e.phase = match &picture {
                        Some(p) => Phase::Ready(p.clone()),
                        None => Phase::Broken,
                    };
                    e.event_queued = true;
                    *n
                })
                .collect()
        };
        if nodes.is_empty() {
            return;
        }
        nodes.sort_by_key(|n| n.raw());
        let ty = if picture.is_some() { "load" } else { "error" };
        self.enter_as(doc, Some(("event", "image")), |ctx| {
            for id in nodes {
                // A listener before may have set another address.
                let current = {
                    let h = host(ctx);
                    let mut h = h.borrow_mut();
                    h.images.entries.get_mut(&id).is_some_and(|e| {
                        e.event_queued = false;
                        e.key.as_ref() == Some(key)
                    })
                };
                if current {
                    fire(ctx, id, ty);
                }
            }
            settle_load(ctx);
        });
    }

    /// The page finished loading picture `key` of its document, or gave up. The image
    /// hook must already know.
    pub fn page_image_done(&mut self, doc: &mut Document, key: &ImageKey, loaded: bool) {
        if self.host.borrow().ready_state == "loading" {
            // `document_loaded` fires the event.
            return;
        }
        self.enter_as(doc, Some(("event", "image")), |ctx| {
            let ty = if loaded { "load" } else { "error" };
            for id in page_images(ctx) {
                let same = with_doc(ctx, |d| {
                    d.cross_origin(id) == key.cors
                        && (d.image_source(id))
                            .and_then(|raw| allowed_url(ctx, raw))
                            .is_some_and(|u| u == key.url)
                });
                if same {
                    fire(ctx, id, ty);
                }
            }
            settle_load(ctx);
        });
    }

    /// The frame that `<video>` element `node` shows, from its load number `load`; `None`
    /// when it has none any more.
    pub fn set_video_frame(&mut self, node: NodeId, load: u32, picture: Option<Picture>) {
        let frames = &mut self.host.borrow_mut().images.frames;
        match picture {
            Some(picture) => frames.insert(node, Frame { load, picture }),
            None => frames.remove(&node),
        };
    }

    /// Whether the page has a canvas that could draw images and videos.
    pub fn has_canvas(doc: &Document) -> bool {
        doc.has_canvas()
    }
}
