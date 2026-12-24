//! `<video>` and `<audio>` for scripts (HTML §4.8.11): the state machine behind
//! `HTMLMediaElement`, its events, and `new Audio()`.
//!
//! The realm neither downloads nor decodes. It tells the embedder what to do with
//! [`MediaCommand`]s ([`Realm::take_media`]) and learns what happened through
//! [`Realm::media_event`]. Every resource an element loads has a number, so that
//! events of an abandoned one are ignored.
//!
//! Playback with sound needs a user gesture (a click on the page) first; muted or
//! silent media may start by itself.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use boa_engine::object::FunctionObjectBuilder;
use boa_engine::object::builtins::{JsFunction, JsPromise};
use boa_engine::property::{Attribute, PropertyDescriptor};
use boa_engine::{
    Context, JsArgs, JsError, JsObject, JsResult, JsString, JsValue, NativeFunction, js_string,
};
use sinter_dom::{Document, MediaChange, NodeId};
use sinter_style::media::{MediaList, Viewport};

use crate::Realm;
use crate::events::{self, Target};
use crate::host::{
    arg_string, define_accessor, define_fn, define_value, host, js_str, object_with_proto, protos,
    report, resolve_url, this_node, to_string, type_error, with_doc, with_doc_mut, wrap,
};
use crate::webapi::dom_exception;

/// Whether media of some type can be played (`canPlayType()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CanPlay {
    #[default]
    No,
    /// The container is known, the codecs are not named.
    Maybe,
    Probably,
}

/// Answers [`CanPlay`] for a MIME type with optional `codecs` parameter.
pub type MediaSupport = fn(&str) -> CanPlay;

/// Work for the embedder's player of media element `node`.
#[derive(Debug, Clone, PartialEq)]
pub struct MediaCommand {
    pub node: NodeId,
    /// Number of the resource this is about, given back in [`Realm::media_event`].
    pub load: u32,
    pub op: MediaOp,
}

#[derive(Debug, Clone, PartialEq)]
pub enum MediaOp {
    /// Open a resource, paused at its start. `data` holds the content of a `blob:` URL.
    Load {
        url: String,
        data: Option<Arc<Vec<u8>>>,
    },
    /// Also starts again after [`MediaEvent::Ended`], which stops the player.
    Play,
    Pause,
    /// Continue from this time in seconds, keeping the playing state.
    Seek(f64),
    /// Output gain, 0 to 1 (0 when muted).
    Volume(f32),
    /// Drop the resource and its player.
    Unload,
}

/// What the user did with the media controls.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MediaAction {
    TogglePlay,
    /// Position in seconds.
    Seek(f64),
    /// 0 to 1; also unmutes.
    Volume(f64),
    ToggleMute,
}

/// What media controls show.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MediaState {
    pub paused: bool,
    /// Position in seconds.
    pub time: f64,
    /// `None` while unknown and for live streams.
    pub duration: Option<f64>,
    pub volume: f64,
    pub muted: bool,
    /// Nothing can be played.
    pub failed: bool,
}

/// What an embedder's player reports.
#[derive(Debug, Clone, PartialEq)]
pub enum MediaEvent {
    /// The resource was opened: duration in seconds (infinite for a live stream),
    /// picture size, and whether it has sound.
    Metadata {
        duration: f64,
        size: Option<(u32, u32)>,
        audio: bool,
    },
    /// Enough is decoded to start or resume.
    Ready,
    /// Playback ran out of data.
    Waiting,
    /// Playback position in seconds; about four times a second while playing.
    Time(f64),
    /// The last seek landed at this position.
    Seeked(f64),
    /// Playback reached the end.
    Ended,
    /// The resource cannot be fetched, or nothing here decodes it.
    Failed(String),
    /// Decoding broke down after the resource had been opened.
    Broken(String),
}

const NETWORK_EMPTY: u8 = 0;
const NETWORK_IDLE: u8 = 1;
const NETWORK_LOADING: u8 = 2;
const NETWORK_NO_SOURCE: u8 = 3;

const HAVE_NOTHING: u8 = 0;
const HAVE_METADATA: u8 = 1;
const HAVE_CURRENT_DATA: u8 = 2;
const HAVE_FUTURE_DATA: u8 = 3;
const HAVE_ENOUGH_DATA: u8 = 4;

const ERR_DECODE: u16 = 3;
const ERR_SRC_NOT_SUPPORTED: u16 = 4;

const ELEMENT_CONSTANTS: [(&str, u8); 9] = [
    ("NETWORK_EMPTY", NETWORK_EMPTY),
    ("NETWORK_IDLE", NETWORK_IDLE),
    ("NETWORK_LOADING", NETWORK_LOADING),
    ("NETWORK_NO_SOURCE", NETWORK_NO_SOURCE),
    ("HAVE_NOTHING", HAVE_NOTHING),
    ("HAVE_METADATA", HAVE_METADATA),
    ("HAVE_CURRENT_DATA", HAVE_CURRENT_DATA),
    ("HAVE_FUTURE_DATA", HAVE_FUTURE_DATA),
    ("HAVE_ENOUGH_DATA", HAVE_ENOUGH_DATA),
];

const ERROR_CONSTANTS: [(&str, u16); 4] = [
    ("MEDIA_ERR_ABORTED", 1),
    ("MEDIA_ERR_NETWORK", 2),
    ("MEDIA_ERR_DECODE", ERR_DECODE),
    ("MEDIA_ERR_SRC_NOT_SUPPORTED", ERR_SRC_NOT_SUPPORTED),
];

/// Longest time the position is extrapolated past the last report, in seconds.
const MAX_EXTRAPOLATION: f64 = 1.0;

/// One media element.
#[derive(Debug)]
struct Media {
    load: u32,
    network: u8,
    ready: u8,
    error: Option<(u16, String)>,
    paused: bool,
    seeking: bool,
    /// The `autoplay` attribute still applies ("can autoplay flag").
    autoplaying: bool,
    /// Last reported position, and when, while it advances.
    position: f64,
    advancing: Option<Instant>,
    /// Where to start once the resource is open.
    start: f64,
    duration: f64,
    size: (u32, u32),
    has_audio: bool,
    volume: f64,
    muted: bool,
    current_src: String,
    /// A `Load` was sent for the current resource.
    sent: bool,
    /// Loading waits for `play()` (`preload=none`).
    deferred: bool,
    /// `<source>` children already tried for the current load.
    tried: Vec<NodeId>,
    /// Pending `play()` promises.
    promises: Vec<(JsFunction, JsFunction)>,
}

impl Media {
    fn new(muted: bool) -> Self {
        Media {
            load: 0,
            network: NETWORK_EMPTY,
            ready: HAVE_NOTHING,
            error: None,
            paused: true,
            seeking: false,
            autoplaying: true,
            position: 0.0,
            advancing: None,
            start: 0.0,
            duration: f64::NAN,
            size: (0, 0),
            has_audio: true,
            volume: 1.0,
            muted,
            current_src: String::new(),
            sent: false,
            deferred: false,
            tried: Vec::new(),
            promises: Vec::new(),
        }
    }

    /// Position now: between reports it moves with the clock.
    fn now(&self) -> f64 {
        let Some(since) = self.advancing else {
            return self.position;
        };
        let t = self.position + since.elapsed().as_secs_f64().min(MAX_EXTRAPOLATION);
        if self.duration.is_nan() {
            t
        } else {
            t.min(self.duration)
        }
    }

    fn set_position(&mut self, t: f64) {
        self.position = t;
        let moving = !self.paused && !self.seeking && self.ready >= HAVE_FUTURE_DATA;
        self.advancing = moving.then(Instant::now);
    }

    fn at_end(&self) -> bool {
        self.ready >= HAVE_METADATA && self.now() >= self.duration
    }

    fn gain(&self) -> f32 {
        if self.muted { 0.0 } else { self.volume as f32 }
    }
}

/// Media state of a realm.
#[derive(Debug, Default)]
pub(crate) struct State {
    elements: HashMap<NodeId, Media>,
    commands: Vec<MediaCommand>,
    support: Option<MediaSupport>,
    /// The user has clicked on this page (HTML "sticky activation").
    pub activated: bool,
}

/// Runs `f` on the state of `id`, creating it on first use.
fn media<R>(ctx: &Context, id: NodeId, f: impl FnOnce(&mut Media) -> R) -> R {
    let h = host(ctx);
    let mut h = h.borrow_mut();
    let h = &mut *h;
    let muted = h.doc.attr(id, "muted").is_some();
    f(h.media
        .elements
        .entry(id)
        .or_insert_with(|| Media::new(muted)))
}

/// Sends `op` to the player of `id`, if it has one.
fn command(ctx: &Context, id: NodeId, op: MediaOp) {
    let h = host(ctx);
    let mut h = h.borrow_mut();
    if let Some(m) = h.media.elements.get(&id)
        && m.sent
    {
        let load = m.load;
        h.media.commands.push(MediaCommand { node: id, load, op });
    }
}

/// Queues `f` as a task, dropped if the element starts another load before.
fn task(ctx: &mut Context, id: NodeId, f: fn(&mut Context, NodeId)) {
    let load = media(ctx, id, |m| m.load);
    let task = NativeFunction::from_copy_closure(move |_, _, ctx| {
        if media(ctx, id, |m| m.load) == load {
            f(ctx, id);
        }
        Ok(JsValue::undefined())
    })
    .to_js_function(ctx.realm());
    crate::window::queue_task(ctx, task.into());
}

fn queue_event(ctx: &mut Context, id: NodeId, load: Option<u32>, ty: &'static str) {
    let task = NativeFunction::from_copy_closure(move |_, _, ctx| {
        if load.is_none_or(|l| media(ctx, id, |m| m.load) == l) {
            fire(ctx, id, ty);
        }
        Ok(JsValue::undefined())
    })
    .to_js_function(ctx.realm());
    crate::window::queue_task(ctx, task.into());
}

/// Queues event `ty` of the current resource.
fn event(ctx: &mut Context, id: NodeId, ty: &'static str) {
    let load = media(ctx, id, |m| m.load);
    queue_event(ctx, id, Some(load), ty);
}

fn fire(ctx: &mut Context, id: NodeId, ty: &str) {
    let ev = events::make_event(ctx, ty, false, false, true);
    if let Err(e) = events::dispatch(ctx, Target::Node(id), &ev) {
        report(ctx, &e);
    }
}

type Promises = Vec<(JsFunction, JsFunction)>;

fn resolve(ctx: &mut Context, promises: Promises) {
    for (resolve, _) in promises {
        if let Err(e) = resolve.call(&JsValue::undefined(), &[], ctx) {
            report(ctx, &e);
        }
    }
}

fn reject(ctx: &mut Context, promises: Promises, name: &str, message: &str) {
    for (_, reject) in promises {
        let e = dom_exception(ctx, message, name);
        let done = e
            .into_opaque(ctx)
            .and_then(|e| reject.call(&JsValue::undefined(), &[e], ctx));
        if let Err(e) = done {
            report(ctx, &e);
        }
    }
}

// ---------------------------------------------------------------------------
// Loading (HTML §4.8.11.5)
// ---------------------------------------------------------------------------

fn sources(d: &Document, id: NodeId) -> Vec<NodeId> {
    d.node(id)
        .children
        .iter()
        .copied()
        .filter(|&c| d.local_name(c) == Some("source"))
        .collect()
}

fn has_candidate(ctx: &Context, id: NodeId) -> bool {
    with_doc(ctx, |d| {
        d.attr(id, "src").is_some() || !sources(d, id).is_empty()
    })
}

/// The media element load algorithm: drops the current resource, picks a new one.
fn load(ctx: &mut Context, id: NodeId) {
    command(ctx, id, MediaOp::Unload);
    let (old_network, moved, promises) = media(ctx, id, |m| {
        let fresh = Media {
            load: m.load + 1,
            volume: m.volume,
            muted: m.muted,
            start: m.start,
            ..Media::new(m.muted)
        };
        let old = std::mem::replace(m, fresh);
        (old.network, old.position != 0.0, old.promises)
    });
    if matches!(old_network, NETWORK_LOADING | NETWORK_IDLE) {
        event(ctx, id, "abort");
    }
    if old_network != NETWORK_EMPTY {
        event(ctx, id, "emptied");
        if moved {
            event(ctx, id, "timeupdate");
        }
    }
    reject(ctx, promises, "AbortError", "The media was loaded again.");
    select(ctx, id);
}

/// The resource selection algorithm, whose first step waits for the script to end.
fn select(ctx: &mut Context, id: NodeId) {
    media(ctx, id, |m| m.network = NETWORK_NO_SOURCE);
    task(ctx, id, |ctx, id| {
        let src = with_doc(ctx, |d| d.attr(id, "src").map(str::to_owned));
        if !has_candidate(ctx, id) {
            media(ctx, id, |m| m.network = NETWORK_EMPTY);
            return;
        }
        media(ctx, id, |m| m.network = NETWORK_LOADING);
        fire(ctx, id, "loadstart");
        match src {
            None => next_source(ctx, id),
            Some(src) => match usable_url(ctx, &src) {
                Some(url) => fetch(ctx, id, url),
                None => source_failed(ctx, id, "The src attribute is empty or not a URL."),
            },
        }
    });
}

fn usable_url(ctx: &Context, src: &str) -> Option<String> {
    let src = src.trim();
    if src.is_empty() {
        return None;
    }
    resolve_url(ctx, src).map(|u| u.to_string())
}

/// Tries the next `<source>` child that could be playable.
fn next_source(ctx: &mut Context, id: NodeId) {
    let children = with_doc(ctx, |d| sources(d, id));
    for child in children {
        let new = media(ctx, id, |m| {
            let new = !m.tried.contains(&child);
            if new {
                m.tried.push(child);
            }
            new
        });
        if !new {
            continue;
        }
        let (src, ty, query) = with_doc(ctx, |d| {
            let attr = |name| d.attr(child, name).map(str::to_owned);
            (attr("src"), attr("type"), attr("media"))
        });
        let (width, height) = host(ctx).borrow().viewport;
        let url = src
            .and_then(|s| usable_url(ctx, &s))
            .filter(|_| ty.is_none_or(|t| can_play(ctx, &t) != CanPlay::No))
            .filter(|_| {
                query.is_none_or(|q| MediaList::parse(&q).matches(Viewport { width, height }))
            });
        match url {
            Some(url) => return fetch(ctx, id, url),
            None => queue_event(ctx, child, None, "error"),
        }
    }
    // Waits for another <source> to be added.
    media(ctx, id, |m| m.network = NETWORK_NO_SOURCE);
}

/// Asks the embedder for `url`, unless loading is put off until `play()`.
fn fetch(ctx: &mut Context, id: NodeId, url: String) {
    let (preload, autoplay) = with_doc(ctx, |d| {
        (preload_of(d, id), d.attr(id, "autoplay").is_some())
    });
    let wait = media(ctx, id, |m| {
        m.current_src = url;
        m.deferred = preload == "none" && !autoplay && m.paused;
        m.deferred
    });
    if wait {
        media(ctx, id, |m| m.network = NETWORK_IDLE);
        event(ctx, id, "suspend");
    } else {
        send_load(ctx, id);
    }
}

fn send_load(ctx: &mut Context, id: NodeId) {
    let (url, gain, paused) = media(ctx, id, |m| {
        m.network = NETWORK_LOADING;
        m.deferred = false;
        m.sent = true;
        (m.current_src.clone(), m.gain(), m.paused)
    });
    let mut data = None;
    if url.starts_with("blob:") {
        let Some(blob) = crate::blob::resolve_object_url(ctx, &url) else {
            media(ctx, id, |m| m.sent = false);
            return source_failed(ctx, id, "The blob: URL does not exist.");
        };
        data = Some(Arc::new(blob.bytes.to_vec()));
    }
    command(ctx, id, MediaOp::Load { url, data });
    if gain != 1.0 {
        command(ctx, id, MediaOp::Volume(gain));
    }
    if !paused {
        command(ctx, id, MediaOp::Play);
    }
}

/// The current resource is unusable: on to the next `<source>`, or give up.
fn source_failed(ctx: &mut Context, id: NodeId, message: &str) {
    command(ctx, id, MediaOp::Unload);
    media(ctx, id, |m| m.sent = false);
    if with_doc(ctx, |d| d.attr(id, "src").is_none()) {
        if let Some(child) = media(ctx, id, |m| m.tried.last().copied()) {
            queue_event(ctx, child, None, "error");
        }
        return next_source(ctx, id);
    }
    let promises = media(ctx, id, |m| {
        m.error = Some((ERR_SRC_NOT_SUPPORTED, message.to_owned()));
        m.network = NETWORK_NO_SOURCE;
        std::mem::take(&mut m.promises)
    });
    fire(ctx, id, "error");
    reject(ctx, promises, "NotSupportedError", message);
}

/// Reacts to DOM changes around media elements.
pub(crate) fn react(ctx: &mut Context, changes: Vec<MediaChange>) {
    for change in changes {
        match change {
            MediaChange::Source(id) => load(ctx, id),
            MediaChange::Inserted(id) => {
                if !has_candidate(ctx, id) {
                    continue;
                }
                match media(ctx, id, |m| {
                    (m.network, m.error.is_none(), m.tried.is_empty())
                }) {
                    (NETWORK_EMPTY, ..) => select(ctx, id),
                    // Out of sources until this one came.
                    (NETWORK_NO_SOURCE, true, false) => {
                        media(ctx, id, |m| m.network = NETWORK_LOADING);
                        task(ctx, id, next_source);
                    }
                    _ => {}
                }
            }
            // Moving an element is a removal and an insertion: look again later.
            MediaChange::Removed(id) => {
                if !media(ctx, id, |m| m.paused) {
                    task(ctx, id, |ctx, id| {
                        if !with_doc(ctx, |d| d.is_connected(id)) {
                            pause(ctx, id);
                        }
                    });
                }
            }
        }
    }
}

/// Starts loading the document's media elements that nothing has started yet.
pub(crate) fn start_all(ctx: &mut Context) {
    let all: Vec<NodeId> = with_doc(ctx, |d| {
        d.descendant_elements(NodeId::ROOT)
            .filter(|&n| d.is_media(n))
            .collect()
    });
    for id in all {
        if has_candidate(ctx, id) && media(ctx, id, |m| m.network) == NETWORK_EMPTY {
            select(ctx, id);
        }
    }
}

// ---------------------------------------------------------------------------
// Playback (HTML §4.8.11.8)
// ---------------------------------------------------------------------------

/// Whether playback may start without the user asking for it.
fn may_play(ctx: &Context, id: NodeId) -> bool {
    host(ctx).borrow().media.activated
        || media(ctx, id, |m| {
            m.gain() == 0.0 || (m.ready >= HAVE_METADATA && !m.has_audio)
        })
}

/// `play()` after its permission checks.
fn start(ctx: &mut Context, id: NodeId) {
    if media(ctx, id, |m| m.at_end()) {
        seek(ctx, id, 0.0);
    }
    let (was_paused, ready, network, deferred) = media(ctx, id, |m| {
        let was = std::mem::replace(&mut m.paused, false);
        m.autoplaying = false;
        m.set_position(m.position);
        (was, m.ready, m.network, m.deferred)
    });
    if was_paused {
        event(ctx, id, "play");
        if ready < HAVE_FUTURE_DATA {
            event(ctx, id, "waiting");
        }
    }
    if ready >= HAVE_FUTURE_DATA {
        let promises = media(ctx, id, |m| std::mem::take(&mut m.promises));
        if was_paused {
            event(ctx, id, "playing");
        }
        // The promises settle after the events above.
        media(ctx, id, |m| m.promises = promises);
        task(ctx, id, |ctx, id| {
            let settled = media(ctx, id, |m| {
                if m.paused {
                    Vec::new()
                } else {
                    std::mem::take(&mut m.promises)
                }
            });
            resolve(ctx, settled);
        });
    }
    if was_paused {
        command(ctx, id, MediaOp::Play);
    }
    if deferred {
        send_load(ctx, id);
    } else if network == NETWORK_EMPTY {
        select(ctx, id);
    }
}

fn pause(ctx: &mut Context, id: NodeId) {
    let promises = media(ctx, id, |m| {
        m.autoplaying = false;
        if m.paused {
            return None;
        }
        let now = m.now();
        m.paused = true;
        m.set_position(now);
        Some(std::mem::take(&mut m.promises))
    });
    let Some(promises) = promises else { return };
    event(ctx, id, "timeupdate");
    event(ctx, id, "pause");
    command(ctx, id, MediaOp::Pause);
    if !promises.is_empty() {
        let pending = promises;
        // Rejected after the events, like a task queued by the pause steps.
        media(ctx, id, |m| m.promises = pending);
        task(ctx, id, |ctx, id| {
            let pending = media(ctx, id, |m| std::mem::take(&mut m.promises));
            reject(
                ctx,
                pending,
                "AbortError",
                "The play() request was interrupted by a call to pause().",
            );
        });
    }
}

fn seek(ctx: &mut Context, id: NodeId, to: f64) {
    let to = media(ctx, id, |m| {
        let end = if m.duration.is_nan() { 0.0 } else { m.duration };
        let to = to.clamp(0.0, end);
        m.seeking = true;
        m.set_position(to);
        to
    });
    event(ctx, id, "seeking");
    command(ctx, id, MediaOp::Seek(to));
}

/// Applies what the player reports.
fn on_event(ctx: &mut Context, id: NodeId, ev: MediaEvent) {
    match ev {
        MediaEvent::Metadata {
            duration,
            size,
            audio,
        } => {
            let start = media(ctx, id, |m| {
                m.ready = HAVE_METADATA;
                m.duration = duration;
                m.size = size.unwrap_or_default();
                m.has_audio = audio;
                std::mem::take(&mut m.start)
            });
            fire(ctx, id, "durationchange");
            if size.is_some() && is_video(ctx, id) {
                fire(ctx, id, "resize");
            }
            fire(ctx, id, "loadedmetadata");
            if start > 0.0 {
                seek(ctx, id, start);
            }
        }
        MediaEvent::Ready => on_ready(ctx, id),
        MediaEvent::Waiting => {
            let paused = media(ctx, id, |m| {
                let now = m.now();
                m.ready = HAVE_CURRENT_DATA;
                m.set_position(now);
                m.paused
            });
            if !paused {
                fire(ctx, id, "timeupdate");
                fire(ctx, id, "waiting");
            }
        }
        MediaEvent::Time(t) => {
            // A report from before a seek or a pause says nothing new.
            let stale = media(ctx, id, |m| {
                let stale = m.seeking || m.paused;
                if !stale {
                    m.set_position(t);
                }
                stale
            });
            if !stale {
                fire(ctx, id, "timeupdate");
            }
        }
        MediaEvent::Seeked(t) => {
            media(ctx, id, |m| {
                m.seeking = false;
                m.set_position(t);
            });
            fire(ctx, id, "timeupdate");
            fire(ctx, id, "seeked");
        }
        MediaEvent::Ended => {
            if with_doc(ctx, |d| d.attr(id, "loop").is_some()) {
                seek(ctx, id, 0.0);
                if !media(ctx, id, |m| m.paused) {
                    command(ctx, id, MediaOp::Play);
                }
                return;
            }
            let (was_playing, promises) = media(ctx, id, |m| {
                if m.duration.is_finite() {
                    m.position = m.duration;
                } else {
                    m.duration = m.now();
                    m.position = m.duration;
                }
                m.advancing = None;
                m.seeking = false;
                let was_playing = !std::mem::replace(&mut m.paused, true);
                (was_playing, std::mem::take(&mut m.promises))
            });
            fire(ctx, id, "timeupdate");
            if was_playing {
                fire(ctx, id, "pause");
            }
            fire(ctx, id, "ended");
            reject(ctx, promises, "AbortError", "The media ended.");
        }
        MediaEvent::Failed(message) => {
            if media(ctx, id, |m| m.ready) >= HAVE_METADATA {
                broken(ctx, id, message);
            } else {
                source_failed(ctx, id, &message);
            }
        }
        MediaEvent::Broken(message) => broken(ctx, id, message),
    }
}

fn on_ready(ctx: &mut Context, id: NodeId) {
    let (old, playing) = media(ctx, id, |m| {
        let old = std::mem::replace(&mut m.ready, HAVE_ENOUGH_DATA);
        m.network = NETWORK_IDLE;
        m.set_position(m.position);
        (old, !m.paused)
    });
    if old < HAVE_CURRENT_DATA {
        fire(ctx, id, "loadeddata");
    }
    if old < HAVE_FUTURE_DATA {
        fire(ctx, id, "canplay");
        if playing {
            fire(ctx, id, "playing");
            let promises = media(ctx, id, |m| std::mem::take(&mut m.promises));
            resolve(ctx, promises);
        }
    }
    if old < HAVE_ENOUGH_DATA {
        fire(ctx, id, "canplaythrough");
        fire(ctx, id, "suspend");
    }
    let wants = with_doc(ctx, |d| d.attr(id, "autoplay").is_some())
        && media(ctx, id, |m| m.autoplaying && m.paused);
    if wants && may_play(ctx, id) {
        start(ctx, id);
    }
}

fn broken(ctx: &mut Context, id: NodeId, message: String) {
    media(ctx, id, |m| {
        let now = m.now();
        m.error = Some((ERR_DECODE, message));
        m.network = NETWORK_IDLE;
        m.position = now;
        m.advancing = None;
    });
    fire(ctx, id, "error");
}

fn is_video(ctx: &Context, id: NodeId) -> bool {
    with_doc(ctx, |d| d.local_name(id) == Some("video"))
}

fn can_play(ctx: &Context, ty: &str) -> CanPlay {
    let support = host(ctx).borrow().media.support;
    match support {
        Some(f) if !ty.trim().is_empty() => f(ty),
        _ => CanPlay::No,
    }
}

fn preload_of(d: &Document, id: NodeId) -> &'static str {
    match d
        .attr(id, "preload")
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("none") => "none",
        Some("auto" | "") => "auto",
        _ => "metadata",
    }
}

impl Realm {
    /// Sets what `canPlayType()` and `<source type>` go by. Without it nothing is playable.
    pub fn set_media_support(&mut self, support: MediaSupport) {
        self.host.borrow_mut().media.support = Some(support);
    }

    /// Work for media players since the last call, in order.
    pub fn take_media(&mut self) -> Vec<MediaCommand> {
        std::mem::take(&mut self.host.borrow_mut().media.commands)
    }

    /// State of `node` for its controls.
    pub fn media_state(&self, node: NodeId) -> MediaState {
        let h = self.host.borrow();
        let state = |m: &Media| MediaState {
            paused: m.paused,
            time: m.now(),
            duration: Some(m.duration).filter(|d| d.is_finite()),
            volume: m.volume,
            muted: m.muted,
            failed: m.error.is_some(),
        };
        match h.media.elements.get(&node) {
            Some(m) => state(m),
            None => state(&Media::new(false)),
        }
    }

    /// Does what the user asked for with the controls of `node`, a user gesture.
    /// Scripts see the same events as if they had done it.
    pub fn media_action(&mut self, doc: &mut Document, node: NodeId, action: MediaAction) {
        self.host.borrow_mut().media.activated = true;
        self.enter_as(doc, Some(("event", "media")), |ctx| match action {
            MediaAction::TogglePlay => {
                if !media(ctx, node, |m| m.paused) {
                    pause(ctx, node);
                } else if media(ctx, node, |m| m.error.is_none()) {
                    start(ctx, node);
                }
            }
            MediaAction::Seek(t) => {
                if media(ctx, node, |m| m.ready) >= HAVE_METADATA {
                    seek(ctx, node, t);
                }
            }
            MediaAction::Volume(v) => {
                let v = v.clamp(0.0, 1.0);
                let changed = media(ctx, node, |m| {
                    let old = (m.volume, m.muted);
                    (m.volume, m.muted) = (v, false);
                    old != (v, false)
                });
                if changed {
                    volume_changed(ctx, node);
                }
            }
            MediaAction::ToggleMute => {
                media(ctx, node, |m| m.muted = !m.muted);
                volume_changed(ctx, node);
            }
        });
    }

    /// Reports what the player of `node` did with resource number `load`.
    pub fn media_event(&mut self, doc: &mut Document, node: NodeId, load: u32, ev: MediaEvent) {
        self.enter_as(doc, Some(("event", "media")), |ctx| {
            if media(ctx, node, |m| m.load == load && m.sent) {
                on_event(ctx, node, ev);
            }
        });
    }
}

/// Whether resource number `load` of `id` is part of the page itself (`data:`, `blob:`).
/// Others may have been redirected to another origin. `None` if it is no longer played.
pub(crate) fn plays_own_data(ctx: &mut Context, id: NodeId, load: u32) -> Option<bool> {
    media(ctx, id, |m| {
        let own = ["data:", "blob:"]
            .iter()
            .any(|s| m.current_src.starts_with(s));
        (m.load == load && m.sent).then_some(own)
    })
}

// ---------------------------------------------------------------------------
// Interfaces
// ---------------------------------------------------------------------------

/// The media element behind `this`.
fn element(ctx: &mut Context, this: &JsValue) -> JsResult<NodeId> {
    let id = this_node(ctx, this)?;
    if with_doc(ctx, |d| d.is_media(id)) {
        Ok(id)
    } else {
        Err(type_error("Illegal invocation"))
    }
}

type Get = fn(&mut Context, NodeId) -> JsResult<JsValue>;
type Set = fn(&mut Context, NodeId, &JsValue) -> JsResult<()>;

fn prop(ctx: &mut Context, proto: &JsObject, name: &str, get: Get, set: Option<Set>) {
    let get = NativeFunction::from_copy_closure(move |this, _, ctx| {
        let id = element(ctx, this)?;
        get(ctx, id)
    });
    let set = set.map(|set| {
        NativeFunction::from_copy_closure(move |this, args, ctx| {
            let id = element(ctx, this)?;
            set(ctx, id, args.get_or_undefined(0))?;
            Ok(JsValue::undefined())
        })
    });
    define_accessor(ctx, proto, name, get, set);
}

/// Boolean property `name` backed by content attribute `attr`.
fn bool_prop(ctx: &mut Context, proto: &JsObject, name: &str, attr: &'static str) {
    let get = NativeFunction::from_copy_closure(move |this, _, ctx| {
        let id = element(ctx, this)?;
        Ok(with_doc(ctx, |d| d.attr(id, attr).is_some()).into())
    });
    let set = NativeFunction::from_copy_closure(move |this, args, ctx| {
        let id = element(ctx, this)?;
        let on = args.get_or_undefined(0).to_boolean();
        with_doc_mut(ctx, |d| {
            if on {
                d.set_attr(id, attr, "");
            } else {
                d.remove_attr(id, attr);
            }
        });
        Ok(JsValue::undefined())
    });
    define_accessor(ctx, proto, name, get, Some(set));
}

/// Non-negative integer property backed by the content attribute of the same name.
fn size_prop(ctx: &mut Context, proto: &JsObject, name: &'static str) {
    let get = NativeFunction::from_copy_closure(move |this, _, ctx| {
        let id = element(ctx, this)?;
        let n = with_doc(ctx, |d| {
            let v = d.attr(id, name)?.trim();
            let digits = v.find(|c: char| !c.is_ascii_digit()).unwrap_or(v.len());
            v[..digits].parse::<u32>().ok()
        });
        Ok(n.unwrap_or(0).into())
    });
    let set = NativeFunction::from_copy_closure(move |this, args, ctx| {
        let id = element(ctx, this)?;
        let n = args.get_or_undefined(0).to_u32(ctx)?;
        with_doc_mut(ctx, |d| d.set_attr(id, name, &n.to_string()));
        Ok(JsValue::undefined())
    });
    define_accessor(ctx, proto, name, get, Some(set));
}

fn finite(v: &JsValue, ctx: &mut Context) -> JsResult<f64> {
    let n = v.to_number(ctx)?;
    if n.is_finite() {
        Ok(n)
    } else {
        Err(type_error("The provided value is not a finite number."))
    }
}

/// A `TimeRanges` of at most one range.
fn time_ranges(ctx: &mut Context, range: Option<(f64, f64)>) -> JsValue {
    let o = JsObject::with_object_proto(ctx.intrinsics());
    define_value(ctx, &o, "length", i32::from(range.is_some()).into());
    for (name, end) in [("start", false), ("end", true)] {
        let f = NativeFunction::from_copy_closure(move |_, args, ctx| {
            let i = args.get_or_undefined(0).to_u32(ctx)?;
            match range {
                Some((a, b)) if i == 0 => Ok((if end { b } else { a }).into()),
                _ => Err(dom_exception(
                    ctx,
                    "The index is not in the allowed range.",
                    "IndexSizeError",
                )),
            }
        });
        define_fn(ctx, &o, name, 1, f);
    }
    o.into()
}

fn volume_changed(ctx: &mut Context, id: NodeId) {
    let gain = media(ctx, id, |m| m.gain());
    event(ctx, id, "volumechange");
    command(ctx, id, MediaOp::Volume(gain));
}

fn play(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = element(ctx, this)?;
    let (promise, resolvers) = JsPromise::new_pending(ctx);
    let functions = vec![(resolvers.resolve, resolvers.reject)];
    if !may_play(ctx, id) {
        reject(
            ctx,
            functions,
            "NotAllowedError",
            "play() with sound needs a user gesture first.",
        );
    } else if media(ctx, id, |m| {
        matches!(m.error, Some((ERR_SRC_NOT_SUPPORTED, _)))
    }) {
        reject(
            ctx,
            functions,
            "NotSupportedError",
            "The element has no supported sources.",
        );
    } else {
        media(ctx, id, |m| m.promises.extend(functions));
        start(ctx, id);
    }
    Ok(promise.into())
}

fn install_element(ctx: &mut Context, proto: &JsObject) {
    for (attr, name) in [
        ("loop", "loop"),
        ("autoplay", "autoplay"),
        ("controls", "controls"),
        ("muted", "defaultMuted"),
    ] {
        bool_prop(ctx, proto, name, attr);
    }
    let p = proto;
    prop(
        ctx,
        p,
        "paused",
        |ctx, id| Ok(media(ctx, id, |m| m.paused).into()),
        None,
    );
    prop(
        ctx,
        p,
        "seeking",
        |ctx, id| Ok(media(ctx, id, |m| m.seeking).into()),
        None,
    );
    prop(
        ctx,
        p,
        "readyState",
        |ctx, id| Ok(media(ctx, id, |m| m.ready).into()),
        None,
    );
    prop(
        ctx,
        p,
        "networkState",
        |ctx, id| Ok(media(ctx, id, |m| m.network).into()),
        None,
    );
    prop(
        ctx,
        p,
        "duration",
        |ctx, id| Ok(media(ctx, id, |m| m.duration).into()),
        None,
    );
    prop(
        ctx,
        p,
        "ended",
        |ctx, id| {
            let looping = with_doc(ctx, |d| d.attr(id, "loop").is_some());
            Ok((!looping && media(ctx, id, |m| m.at_end())).into())
        },
        None,
    );
    prop(
        ctx,
        p,
        "currentSrc",
        |ctx, id| Ok(js_str(&media(ctx, id, |m| m.current_src.clone()))),
        None,
    );
    prop(
        ctx,
        p,
        "currentTime",
        |ctx, id| {
            Ok(media(ctx, id, |m| {
                if m.ready == HAVE_NOTHING {
                    m.start
                } else {
                    m.now()
                }
            })
            .into())
        },
        Some(|ctx, id, v| {
            let t = finite(v, ctx)?;
            if media(ctx, id, |m| m.ready) == HAVE_NOTHING {
                media(ctx, id, |m| m.start = t.max(0.0));
            } else {
                seek(ctx, id, t);
            }
            Ok(())
        }),
    );
    prop(
        ctx,
        p,
        "volume",
        |ctx, id| Ok(media(ctx, id, |m| m.volume).into()),
        Some(|ctx, id, v| {
            let volume = finite(v, ctx)?;
            if !(0.0..=1.0).contains(&volume) {
                return Err(dom_exception(
                    ctx,
                    "The volume is outside the range [0, 1].",
                    "IndexSizeError",
                ));
            }
            if media(ctx, id, |m| std::mem::replace(&mut m.volume, volume)) != volume {
                volume_changed(ctx, id);
            }
            Ok(())
        }),
    );
    prop(
        ctx,
        p,
        "muted",
        |ctx, id| Ok(media(ctx, id, |m| m.muted).into()),
        Some(|ctx, id, v| {
            let muted = v.to_boolean();
            if media(ctx, id, |m| std::mem::replace(&mut m.muted, muted)) != muted {
                volume_changed(ctx, id);
            }
            Ok(())
        }),
    );
    prop(
        ctx,
        p,
        "preload",
        |ctx, id| Ok(js_str(with_doc(ctx, |d| preload_of(d, id)))),
        Some(|ctx, id, v| {
            let s = to_string(v, ctx)?;
            with_doc_mut(ctx, |d| d.set_attr(id, "preload", &s));
            Ok(())
        }),
    );
    // Only normal speed is supported; HTML lets a browser refuse other rates.
    for name in ["playbackRate", "defaultPlaybackRate"] {
        prop(
            ctx,
            p,
            name,
            |_, _| Ok(1.into()),
            Some(|ctx, _, v| {
                if finite(v, ctx)? == 1.0 {
                    return Ok(());
                }
                Err(dom_exception(
                    ctx,
                    "Only a playback rate of 1 is supported.",
                    "NotSupportedError",
                ))
            }),
        );
    }
    let ranges: Get = |ctx, id| {
        let end = media(ctx, id, |m| {
            (m.ready >= HAVE_METADATA && m.duration.is_finite()).then_some(m.duration)
        });
        Ok(time_ranges(ctx, end.map(|e| (0.0, e))))
    };
    prop(ctx, p, "seekable", ranges, None);
    prop(ctx, p, "buffered", ranges, None);
    prop(ctx, p, "error", media_error, None);

    define_fn(ctx, p, "play", 0, NativeFunction::from_fn_ptr(play));
    define_fn(
        ctx,
        p,
        "pause",
        0,
        NativeFunction::from_fn_ptr(|this, _, ctx| {
            let id = element(ctx, this)?;
            pause(ctx, id);
            Ok(JsValue::undefined())
        }),
    );
    define_fn(
        ctx,
        p,
        "load",
        0,
        NativeFunction::from_fn_ptr(|this, _, ctx| {
            let id = element(ctx, this)?;
            load(ctx, id);
            Ok(JsValue::undefined())
        }),
    );
    define_fn(
        ctx,
        p,
        "canPlayType",
        1,
        NativeFunction::from_fn_ptr(|this, args, ctx| {
            element(ctx, this)?;
            let ty = arg_string(args, 0, ctx)?;
            Ok(js_str(match can_play(ctx, &ty) {
                CanPlay::No => "",
                CanPlay::Maybe => "maybe",
                CanPlay::Probably => "probably",
            }))
        }),
    );
}

fn install_video(ctx: &mut Context, proto: &JsObject) {
    prop(
        ctx,
        proto,
        "videoWidth",
        |ctx, id| Ok(media(ctx, id, |m| m.size.0).into()),
        None,
    );
    prop(
        ctx,
        proto,
        "videoHeight",
        |ctx, id| Ok(media(ctx, id, |m| m.size.1).into()),
        None,
    );
    size_prop(ctx, proto, "width");
    size_prop(ctx, proto, "height");
    bool_prop(ctx, proto, "playsInline", "playsinline");
    prop(
        ctx,
        proto,
        "poster",
        |ctx, id| {
            let raw = with_doc(ctx, |d| d.attr(id, "poster").map(str::to_owned));
            Ok(js_str(&raw.map_or(String::new(), |r| {
                resolve_url(ctx, &r).map_or(r, |u| u.to_string())
            })))
        },
        Some(|ctx, id, v| {
            let s = to_string(v, ctx)?;
            with_doc_mut(ctx, |d| d.set_attr(id, "poster", &s));
            Ok(())
        }),
    );
}

/// `element.error`: a `MediaError`, or `null`.
fn media_error(ctx: &mut Context, id: NodeId) -> JsResult<JsValue> {
    let Some((code, message)) = media(ctx, id, |m| m.error.clone()) else {
        return Ok(JsValue::null());
    };
    let class = ctx.global_object().get(js_string!("MediaError"), ctx)?;
    let proto = class
        .as_object()
        .ok_or_else(|| type_error("MediaError"))?
        .get(js_string!("prototype"), ctx)?
        .as_object()
        .ok_or_else(|| type_error("MediaError"))?;
    let o = object_with_proto(ctx, &proto);
    define_value(ctx, &o, "code", code.into());
    define_value(ctx, &o, "message", js_str(&message));
    Ok(o.into())
}

/// `new Audio(url)`: an `<audio preload=auto>` outside the document.
fn audio_constructor(
    new_target: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    if new_target.is_undefined() {
        return Err(type_error("Audio must be called with new"));
    }
    let id = with_doc_mut(ctx, |d| {
        let id = d.create_element("audio");
        d.set_attr(id, "preload", "auto");
        id
    });
    if !args.get_or_undefined(0).is_undefined() {
        let src = arg_string(args, 0, ctx)?;
        with_doc_mut(ctx, |d| d.set_attr(id, "src", &src));
    }
    Ok(wrap(ctx, id))
}

/// Installs the members of `HTMLMediaElement`, `HTMLVideoElement`, `MediaError` and `Audio`.
pub(crate) fn install(ctx: &mut Context) -> JsResult<()> {
    let all = protos(ctx).interfaces;
    let base = all.named("HTMLMediaElement");
    install_element(ctx, &base);
    install_video(ctx, &all.named("HTMLVideoElement"));
    let global = ctx.global_object();
    let class = |ctx: &mut Context, name: &str| -> JsResult<JsObject> {
        global
            .get(JsString::from(name), ctx)?
            .as_object()
            .ok_or_else(|| type_error(name))
    };
    let element = class(ctx, "HTMLMediaElement")?;
    for (name, value) in ELEMENT_CONSTANTS {
        define_value(ctx, &base, name, value.into());
        define_value(ctx, &element, name, value.into());
    }
    crate::platform::define_class(
        ctx,
        "MediaError",
        0,
        NativeFunction::from_fn_ptr(|_, _, _| {
            Err::<JsValue, JsError>(type_error("Illegal constructor"))
        }),
        Vec::new(),
    )?;
    let error = class(ctx, "MediaError")?;
    let error_proto = error.get(js_string!("prototype"), ctx)?;
    for (name, value) in ERROR_CONSTANTS {
        define_value(ctx, &error, name, value.into());
        if let Some(p) = error_proto.as_object() {
            define_value(ctx, &p, name, value.into());
        }
    }
    let audio =
        FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(audio_constructor))
            .name(js_string!("Audio"))
            .constructor(true)
            .build();
    audio.define_property_or_throw(
        js_string!("prototype"),
        PropertyDescriptor::builder()
            .value(all.named("HTMLAudioElement"))
            .writable(false)
            .enumerable(false)
            .configurable(false),
        ctx,
    )?;
    ctx.register_global_property(
        js_string!("Audio"),
        audio,
        Attribute::WRITABLE | Attribute::CONFIGURABLE,
    )
}

#[cfg(test)]
mod tests;
