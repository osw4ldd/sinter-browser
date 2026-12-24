//! Platform-independent browser state: tabs, session history, navigation and
//! address-bar input interpretation.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use sinter_dom::Document;
use sinter_js::{
    FetchRequest, FetchResponse, HistoryOp, ImageRequest, ImageStatus, MediaCommand, MediaEvent,
    Picture, Realm, RealmOptions,
};
use sinter_net::{Diagnostics, Url};
use sinter_render::{Boxes, DecodedImage, ImageKey, NodeId, Page, ScriptImage, TextMeasurer};

use crate::loader::LoadedImage;

/// Key that page zoom is remembered under: the host, or the scheme for hostless URLs.
fn site_key(url: &str) -> Option<String> {
    let u = Url::parse(url).ok()?;
    Some(
        u.host_str()
            .map_or_else(|| u.scheme().to_owned(), str::to_owned),
    )
}

/// Built-in start page (favorites).
pub const START_URL: &str = crate::settings::START_PAGE;
/// Built-in about page.
pub const WELCOME_URL: &str = "sinter://welcome";

/// Search used when address-bar input is not a URL (no JavaScript needed, no tracking).
const SEARCH_URL: &str = "https://html.duckduckgo.com/html/?q=";

/// One session-history entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub url: String,
    pub scroll_y: f32,
    /// Load id of the document this entry shows (`0` until loaded). Entries a script
    /// added with `pushState` share their document's id, so moving between them is a
    /// same-document traversal instead of a load.
    pub doc: u64,
}

/// How a back/forward move is carried out.
#[derive(Debug)]
pub enum Traversal {
    /// The target entry needs a load.
    Load(LoadRequest),
    /// The shown document moved to one of its own entries (`popstate` fired).
    SameDocument(JsEffects),
}

/// How long timers run before the page is restyled and painted: at least 50 ms, and
/// twice as long as that work took last time, so scripts get most of the time.
pub fn timer_slice(last_update: std::time::Duration) -> std::time::Duration {
    use std::time::Duration;
    (last_update * 2).clamp(Duration::from_millis(50), Duration::from_millis(300))
}

/// Measures text for layouts that scripts ask for.
#[derive(Clone)]
pub struct Measurer(pub Rc<dyn TextMeasurer>);

impl std::fmt::Debug for Measurer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Measurer")
    }
}

/// A decoded image as canvases use it.
pub fn picture(image: Arc<DecodedImage>, clean: bool) -> Picture {
    Picture {
        size: image.natural_size(),
        clean,
        bytes: image.pixels.len(),
        id: Arc::as_ptr(&image) as usize,
        pixels: Rc::new(move || {
            let (w, h) = (image.width, image.height);
            sinter_canvas::Image::from_premultiplied_bgra(w, h, &image.pixels).ok()
        }),
    }
}

/// Serialized origin of the document at `url`; `"null"` when opaque.
pub fn origin_of(url: &str) -> String {
    Url::parse(url).map_or_else(|_| "null".into(), |u| u.origin().ascii_serialization())
}

/// Hands an image that finished loading to the page and to the scripts that wait for it.
/// Returns whether the layout changes.
pub fn deliver_image(
    page: &mut Option<Page>,
    realm: Option<&mut Realm>,
    measurer: Option<&Measurer>,
    key: &ImageKey,
    loaded: Option<LoadedImage>,
) -> bool {
    let Some(p) = page.as_mut() else {
        return false;
    };
    let of_page = p.awaits_image(key);
    let changed = of_page && {
        let clean = loaded.as_ref().is_some_and(|l| l.clean);
        p.set_image(key, loaded.as_ref().map(|l| l.image.clone()), clean)
    };
    if let Some(realm) = realm {
        enter(page, realm, measurer, |realm, doc| {
            let ok = loaded.is_some();
            realm.finish_image(doc, key, loaded.map(|l| picture(l.image, l.clean)));
            if of_page {
                realm.page_image_done(doc, key, ok);
            }
        });
    }
    changed
}

/// Enters `realm` with the page's document. Meanwhile the rest of the page is lent to
/// the realm, which lays it out when a script asks for the size of an element, and looks
/// up its images.
pub fn enter<R>(
    page: &mut Option<Page>,
    realm: &mut Realm,
    measurer: Option<&Measurer>,
    f: impl FnOnce(&mut Realm, &mut Document) -> R,
) -> Option<R> {
    let Some(measurer) = measurer.cloned() else {
        return page.as_mut().map(|p| f(realm, p.document_mut()));
    };
    let mut lent = page.take()?;
    let mut doc = std::mem::take(lent.document_mut());
    let lent = Rc::new(RefCell::new(lent));
    let shared = lent.clone();
    realm.set_layout_hook(Some(Rc::new(move |doc: &mut Document| {
        let mut page = shared.borrow_mut();
        std::mem::swap(page.document_mut(), doc);
        let layout = page.layout_for_script(&*measurer.0);
        std::mem::swap(page.document_mut(), doc);
        layout
    })));
    let shared = lent.clone();
    realm.set_image_hook(Some(Rc::new(move |raw, cors| {
        match shared.borrow().script_image(raw, cors) {
            ScriptImage::Broken => ImageStatus::Broken,
            ScriptImage::Loading => ImageStatus::Loading,
            ScriptImage::Ready { image, clean } => ImageStatus::Ready(picture(image, clean)),
        }
    })));
    let result = f(realm, &mut doc);
    realm.set_layout_hook(None);
    realm.set_image_hook(None);
    // The hooks held the only other references.
    *page = Rc::into_inner(lent).map(RefCell::into_inner);
    if let Some(page) = page {
        *page.document_mut() = doc;
    }
    Some(result)
}

/// A browsing context.
#[derive(Debug)]
pub struct Tab {
    pub history: Vec<Entry>,
    pub index: usize,
    pub page: Option<Page>,
    pub title: Option<String>,
    /// Load in flight for this tab.
    pub pending: Option<u64>,
    /// Live scroll offset of the shown page.
    pub scroll_y: f32,
    /// How the shown page reached us (shield popover).
    pub diag: Option<Diagnostics>,
    /// The shown page's script realm (created on the UI thread after a load).
    pub realm: Option<Realm>,
    /// Set with the realm when its scripts may lay out the page.
    pub measurer: Option<Measurer>,
    /// Load id that produced the shown page (routes late fetch results).
    pub page_id: u64,
    /// Images of the shown page that are on their way.
    pub loading_images: HashSet<ImageKey>,
    /// Tells this tab from all others, also after it moved or loaded another page.
    pub id: u64,
}

/// What a script entry asks the embedder to do.
#[derive(Debug, Default)]
pub struct JsEffects {
    /// The DOM changed and was restyled: drop cached display lists.
    pub changed: bool,
    pub navigate: Option<String>,
    /// Session-history changes (`pushState`, `history.back()`, ...), in order.
    pub history: Vec<HistoryOp>,
    pub fetches: Vec<FetchRequest>,
    /// Document scroll offset a script asked for.
    pub scroll: Option<f32>,
    /// Focus change by a script: the element that has it now, if any.
    pub focus: Option<Option<NodeId>>,
    /// Work for the page's media players.
    pub media: Vec<MediaCommand>,
    /// Images that scripts want.
    pub images: Vec<ImageRequest>,
    /// Canvases with new pixels.
    pub canvases: Vec<NodeId>,
}

static NEXT_TAB: AtomicU64 = AtomicU64::new(1);

impl Tab {
    fn new(url: String) -> Self {
        Tab {
            history: vec![Entry {
                url,
                scroll_y: 0.0,
                doc: 0,
            }],
            index: 0,
            page: None,
            title: None,
            pending: None,
            scroll_y: 0.0,
            diag: None,
            realm: None,
            measurer: None,
            page_id: 0,
            loading_images: HashSet::new(),
            id: NEXT_TAB.fetch_add(1, Ordering::Relaxed),
        }
    }

    pub fn url(&self) -> &str {
        &self.history[self.index].url
    }

    /// Creates the page's realm, runs its scripts in order, then fires the load events.
    /// `layout` is the pre-script layout (boxes and document height), when known.
    pub fn start_scripts(
        &mut self,
        scripts: &sinter_js::PageScripts,
        user_agent: &str,
        viewport: (f32, f32),
        layout: Option<(Boxes, f32)>,
        measurer: Option<Measurer>,
    ) -> JsEffects {
        let url = self.url().to_owned();
        let Some(page) = self.page.as_mut() else {
            return JsEffects::default();
        };
        page.set_viewport(viewport.0, viewport.1);
        self.measurer = measurer;
        let mut realm = Realm::new(RealmOptions {
            url,
            user_agent: user_agent.to_owned(),
            viewport,
        });
        realm.set_media_support(crate::media::support);
        if let Some((boxes, height)) = layout {
            realm.set_layout(boxes, (0.0, self.scroll_y), (viewport.0, height));
        }
        self.realm = Some(realm);
        self.enter(|realm, doc| {
            realm.run_page_scripts(doc, scripts);
            realm.document_loaded(doc);
        });
        self.js_effects()
    }

    fn enter<R>(&mut self, f: impl FnOnce(&mut Realm, &mut Document) -> R) -> Option<R> {
        let realm = self.realm.as_mut()?;
        enter(&mut self.page, realm, self.measurer.as_ref(), f)
    }

    /// Restyles after script work and collects the realm's requests.
    pub fn js_effects(&mut self) -> JsEffects {
        let here = self.url().to_owned();
        let (Some(page), Some(realm)) = (self.page.as_mut(), self.realm.as_mut()) else {
            return JsEffects::default();
        };
        realm.take_console(); // already echoed to stderr
        let changed = page.refresh();
        if changed {
            self.title = page.title();
        }
        JsEffects {
            changed,
            // Scripts reach what the page's links reach.
            navigate: realm
                .take_navigation()
                .and_then(|url| resolve_link(&here, &url)),
            history: realm.take_history(),
            fetches: realm.take_fetches(),
            scroll: realm.take_scroll().map(|(_, y)| y),
            focus: realm.take_focus(),
            media: realm.take_media(),
            images: realm.take_image_requests(),
            canvases: realm.take_canvas_changes(),
        }
    }

    /// Origin that images of the shown page are loaded for, which decides whether its
    /// scripts may read them. Not that of [`Tab::url`]: while another page is loading,
    /// that is already its address, and the scripts shown must not pass for it.
    pub fn image_origin(&self) -> String {
        self.realm
            .as_ref()
            .map_or_else(|| "null".into(), Realm::origin)
    }

    /// An image arrived. Returns whether the layout changes.
    pub fn finish_image(&mut self, key: &ImageKey, loaded: Option<LoadedImage>) -> bool {
        self.loading_images.remove(key);
        let measurer = self.measurer.as_ref();
        deliver_image(&mut self.page, self.realm.as_mut(), measurer, key, loaded)
    }

    /// The player of `node` shows a new frame.
    pub fn set_video_frame(&mut self, node: NodeId, load: u32, image: Arc<DecodedImage>) {
        if let Some(realm) = self.realm.as_mut() {
            realm.set_video_frame(node, load, Some(picture(image, true)));
        }
    }

    /// Fires a trusted DOM event; `false` when a listener prevented the default.
    pub fn fire(&mut self, target: NodeId, ty: &str, cancelable: bool) -> bool {
        self.enter(|realm, doc| realm.fire(doc, target, ty, cancelable))
            .unwrap_or(true)
    }

    /// Gives scripts the latest layout (boxes, scroll offset, document size).
    pub fn set_layout(&mut self, boxes: Boxes, page_size: (f32, f32)) {
        if let Some(realm) = self.realm.as_mut() {
            realm.set_layout(boxes, (0.0, self.scroll_y), page_size);
        }
    }

    /// Reports a viewport change to scripts (`resize`, media query `change`).
    /// Returns their effects when the size actually changed.
    pub fn set_viewport(&mut self, width: f32, height: f32) -> Option<JsEffects> {
        let realm = self.realm.as_ref()?;
        if realm.viewport() == (width, height) {
            return None;
        }
        self.enter(|realm, doc| realm.set_viewport(doc, width, height));
        Some(self.js_effects())
    }

    /// Dispatches a click; `false` when a listener prevented the default action.
    pub fn click(&mut self, target: NodeId) -> bool {
        self.enter(|realm, doc| realm.click(doc, target))
            .unwrap_or(true)
    }

    pub fn next_timer(&self) -> Option<Instant> {
        self.realm.as_ref().and_then(Realm::next_timer)
    }

    pub fn run_timers(&mut self, slice: std::time::Duration) {
        self.enter(|realm, doc| realm.run_due_timers(doc, slice));
    }

    pub fn finish_fetch(&mut self, id: u32, result: Result<FetchResponse, String>) {
        self.enter(|realm, doc| realm.finish_fetch(doc, id, result));
    }

    /// The user did something with the controls of `node`.
    pub fn media_action(&mut self, node: NodeId, action: sinter_js::MediaAction) {
        self.enter(|realm, doc| realm.media_action(doc, node, action));
    }

    /// Reports what the player of `node` did to scripts.
    pub fn media_event(&mut self, node: NodeId, load: u32, ev: MediaEvent) {
        self.enter(|realm, doc| realm.media_event(doc, node, load, ev));
    }

    pub fn can_go_back(&self) -> bool {
        self.index > 0
    }

    pub fn can_go_forward(&self) -> bool {
        self.index + 1 < self.history.len()
    }

    pub fn is_loading(&self) -> bool {
        self.pending.is_some()
    }

    /// Title for tab buttons: document title, else host, else URL.
    pub fn display_title(&self) -> String {
        match &self.title {
            Some(t) => t.clone(),
            None if self.url() == START_URL => "Start Page".to_owned(),
            None => display_host(self.url()),
        }
    }
}

/// A request for the embedder to load `url` and report back with `id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadRequest {
    pub id: u64,
    pub url: String,
    /// A form's POST body; `None` loads `url` with GET.
    pub post: Option<Submission>,
}

/// A POST form submission and the origin of the page that sent it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Submission {
    pub post: sinter_render::forms::Post,
    /// Serialized origin of the submitting page (`Origin` header).
    pub origin: String,
}

#[derive(Debug)]
pub struct Browser {
    pub tabs: Vec<Tab>,
    pub active: usize,
    next_id: u64,
    /// Page zoom remembered per site (host), like Safari; absent means 100 %.
    zoom: HashMap<String, f32>,
}

impl Browser {
    pub fn new(url: String) -> (Self, LoadRequest) {
        let mut b = Browser {
            tabs: vec![Tab::new(url)],
            active: 0,
            next_id: 1,
            zoom: HashMap::new(),
        };
        let req = b.request(0);
        (b, req)
    }

    /// Zoom of the active tab's site (1.0 = 100 %).
    pub fn zoom(&self) -> f32 {
        site_key(self.tab().url())
            .and_then(|k| self.zoom.get(&k).copied())
            .unwrap_or(1.0)
    }

    /// Sets the zoom for the active tab's site; 100 % forgets the site.
    pub fn set_zoom(&mut self, zoom: f32) {
        let Some(key) = site_key(self.tab().url()) else {
            return;
        };
        if (zoom - 1.0).abs() < 0.005 {
            self.zoom.remove(&key);
        } else {
            self.zoom.insert(key, zoom);
        }
    }

    pub fn tab(&self) -> &Tab {
        &self.tabs[self.active]
    }

    pub fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
    }

    fn request(&mut self, tab: usize) -> LoadRequest {
        let id = self.next_id;
        self.next_id += 1;
        self.tabs[tab].pending = Some(id);
        LoadRequest {
            id,
            url: self.tabs[tab].url().to_owned(),
            post: None,
        }
    }

    pub fn new_tab(&mut self, url: String) -> LoadRequest {
        self.tabs.push(Tab::new(url));
        self.active = self.tabs.len() - 1;
        self.request(self.active)
    }

    /// Closes tab `i`. Returns `true` when no tabs remain.
    pub fn close_tab(&mut self, i: usize) -> bool {
        if i >= self.tabs.len() {
            return false;
        }
        self.tabs.remove(i);
        if self.tabs.is_empty() {
            return true;
        }
        if i < self.active || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
        false
    }

    pub fn select(&mut self, i: usize) {
        if i < self.tabs.len() {
            self.active = i;
        }
    }

    pub fn select_relative(&mut self, delta: isize) {
        let n = self.tabs.len() as isize;
        self.active = (self.active as isize + delta).rem_euclid(n) as usize;
    }

    fn save_scroll(&mut self) {
        let t = self.tab_mut();
        let y = t.scroll_y;
        let i = t.index;
        t.history[i].scroll_y = y;
    }

    /// Navigates the active tab, dropping forward history.
    pub fn navigate(&mut self, url: String) -> LoadRequest {
        self.navigate_tab(self.active, url)
    }

    /// Navigates tab `i` (script navigations can come from background tabs).
    pub fn navigate_tab(&mut self, i: usize, url: String) -> LoadRequest {
        let t = &mut self.tabs[i];
        let idx = t.index;
        t.history[idx].scroll_y = t.scroll_y;
        t.history.truncate(idx + 1);
        t.history.push(Entry {
            url,
            scroll_y: 0.0,
            doc: 0,
        });
        t.index += 1;
        self.request(i)
    }

    /// Navigates tab `i` by sending a form's POST. The history entry keeps only
    /// the URL: going back or reloading fetches it again with GET.
    pub fn submit_tab(&mut self, i: usize, sub: Submission) -> LoadRequest {
        let mut req = self.navigate_tab(i, sub.post.url.clone());
        req.post = Some(sub);
        req
    }

    /// Moves tab `i` by `delta` history entries; `None` when there is no such entry.
    pub fn go(&mut self, i: usize, delta: i32) -> Option<Traversal> {
        let t = &mut self.tabs[i];
        let target = usize::try_from(t.index as i64 + i64::from(delta))
            .ok()
            .filter(|&n| n < t.history.len())?;
        let idx = t.index;
        t.history[idx].scroll_y = t.scroll_y;
        let doc = t.history[idx].doc;
        if doc != 0
            && t.history[target].doc == doc
            && t.pending.is_none()
            && t.enter(|realm, doc| realm.traverse_history(doc, delta)) == Some(true)
        {
            t.index = target;
            t.scroll_y = t.history[target].scroll_y;
            return Some(Traversal::SameDocument(t.js_effects()));
        }
        t.index = target;
        Some(Traversal::Load(self.request(i)))
    }

    /// Records what a script did to tab `i`'s session history. `Go` moves are returned
    /// for the caller to carry out, in order.
    pub fn script_history(&mut self, i: usize, ops: Vec<HistoryOp>) -> Vec<i32> {
        let t = &mut self.tabs[i];
        let mut moves = Vec::new();
        for op in ops {
            let idx = t.index;
            match op {
                HistoryOp::Push(url) => {
                    t.history[idx].scroll_y = t.scroll_y;
                    let doc = t.history[idx].doc;
                    t.history.truncate(idx + 1);
                    t.history.push(Entry {
                        url,
                        scroll_y: t.scroll_y,
                        doc,
                    });
                    t.index += 1;
                }
                HistoryOp::Replace(url) => t.history[idx].url = url,
                HistoryOp::Go(delta) => moves.push(delta),
            }
        }
        moves
    }

    pub fn reload(&mut self) -> LoadRequest {
        self.save_scroll();
        self.request(self.active)
    }

    /// Delivers a finished load. Stale results (superseded requests) are ignored.
    /// Returns the tab index that changed.
    pub fn finish(
        &mut self,
        id: u64,
        final_url: String,
        page: Page,
        diag: Option<Diagnostics>,
    ) -> Option<usize> {
        let i = self.tabs.iter().position(|t| t.pending == Some(id))?;
        let t = &mut self.tabs[i];
        t.pending = None;
        let idx = t.index;
        t.history[idx].url = final_url;
        t.history[idx].doc = id;
        t.title = page.title();
        t.scroll_y = t.history[idx].scroll_y;
        t.page = Some(page);
        t.diag = diag;
        t.realm = None;
        t.page_id = id;
        t.loading_images.clear();
        Some(i)
    }
}

fn upgrade_to_https(mut url: Url) -> Url {
    if url.scheme() == "http" {
        let _ = url.set_scheme("https");
    }
    url
}

fn percent_encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Turns address-bar input into a URL: explicit URLs (HTTP upgraded to HTTPS),
/// local paths, bare hostnames, otherwise a web search.
pub fn interpret_input(input: &str) -> String {
    interpret_input_with(input, SEARCH_URL)
}

/// [`interpret_input`] with a search engine's query URL prefix.
pub fn interpret_input_with(input: &str, search_prefix: &str) -> String {
    let s = input.trim();
    if s.starts_with("sinter:") {
        return s.to_owned();
    }
    // `://settings` is short for `sinter://settings`.
    if s.len() > 3 && s.starts_with("://") {
        return format!("sinter{s}");
    }
    if let Ok(u) = Url::parse(s)
        && matches!(u.scheme(), "https" | "http" | "file")
    {
        return upgrade_to_https(u).to_string();
    }
    let b = s.as_bytes();
    if b.len() > 2
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && (b[2] == b'\\' || b[2] == b'/')
        && let Ok(u) = Url::from_file_path(s)
    {
        return u.to_string();
    }
    let host_like = !s.contains(char::is_whitespace)
        && (s.contains('.') || s.starts_with("localhost"))
        && !s.starts_with('.')
        && !s.ends_with('.');
    if host_like && let Ok(u) = Url::parse(&format!("https://{s}")) {
        return u.to_string();
    }
    format!("{search_prefix}{}", percent_encode_query(s))
}

/// Resolves a link `href` against the document URL. Returns `None` for links the
/// browser does not navigate (`javascript:`, `mailto:`, fragment-only).
pub fn resolve_link(base: &str, href: &str) -> Option<String> {
    let href = href.trim();
    if href.is_empty() || href.starts_with('#') {
        return None;
    }
    let base = Url::parse(base).ok()?;
    let url = base.join(href).ok()?;
    match url.scheme() {
        "https" | "http" => Some(upgrade_to_https(url).to_string()),
        // Web pages must not reach local files (or, on Windows, network shares).
        "file" if base.scheme() == "file" => Some(url.to_string()),
        // Built-in pages (and their settings links) are reachable only from
        // built-in pages, so web content cannot change settings.
        "sinter" if base.scheme() == "sinter" => Some(url.to_string()),
        _ => None,
    }
}

/// What Safari's smart search field shows when not editing: the host without `www.`.
pub fn display_host(url: &str) -> String {
    if url.starts_with("sinter:") {
        return String::new();
    }
    match Url::parse(url) {
        Ok(u) if u.scheme() == "file" => u
            .path_segments()
            .and_then(|mut s| s.next_back().map(str::to_owned))
            .unwrap_or_else(|| url.to_owned()),
        Ok(u) => u
            .host_str()
            .map(|h| h.trim_start_matches("www.").to_owned())
            .unwrap_or_else(|| url.to_owned()),
        Err(_) => url.to_owned(),
    }
}

/// Contents of the shield popover: how the current page reached the browser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionReport {
    pub headline: &'static str,
    pub rows: Vec<(&'static str, String)>,
    /// Bypassed blocking attempts, in order.
    pub notes: Vec<String>,
}

pub fn connection_report(url: &str, diag: Option<&Diagnostics>) -> ConnectionReport {
    use sinter_net::Method;
    let simple = |headline, detail: &str| ConnectionReport {
        headline,
        rows: vec![("Source", detail.to_owned())],
        notes: Vec::new(),
    };
    if url.starts_with("sinter:") {
        return simple("Built-in page", "Bundled with Sinter");
    }
    if url.starts_with("file:") {
        return simple("Local file", "Read from this computer");
    }
    let Some(d) = diag else {
        return simple("Not connected", "The page could not be loaded");
    };
    if d.cached && d.method.is_none() {
        return simple("Secure connection", "Served from cache");
    }
    let method = d.method.unwrap_or(Method::Direct);
    let headline = if !d.failed.is_empty() {
        "Connected on a fallback route"
    } else if d.ech_accepted {
        "Server name encrypted"
    } else {
        "Secure connection"
    };
    let mut rows = vec![("Route", method.label().to_owned())];
    if let Some(dns) = d.dns {
        rows.push(("DNS", format!("{dns} (encrypted)")));
    }
    rows.push((
        "Server",
        d.remote.map_or_else(
            || "Reached through the proxy".to_owned(),
            |a| a.ip().to_string(),
        ),
    ));
    let proto = match d.alpn.as_deref() {
        Some("h2") => "HTTP/2",
        _ => "HTTP/1.1",
    };
    rows.push((
        "Protocol",
        format!("{} · {proto}", d.tls_version.unwrap_or("TLS")),
    ));
    let name = match method {
        _ if d.ech_accepted => "Encrypted (ECH)",
        Method::Fragmented | Method::FragmentedEch => "Split across TLS records",
        Method::Proxy => "Visible to the proxy only",
        _ => "Visible to the network",
    };
    rows.push(("Server name", name.to_owned()));
    if d.cached {
        rows.push(("Source", "Cache (revalidated)".to_owned()));
    }
    let notes = d
        .failed
        .iter()
        .map(|(m, k)| format!("{m} failed: {}", k.label()))
        .collect();
    ConnectionReport {
        headline,
        rows,
        notes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page() -> Page {
        Page::new("<title>T</title>")
    }

    #[test]
    fn push_state_entries_traverse_without_loading() {
        let (mut b, r0) = Browser::new("https://a.test/".into());
        b.finish(r0.id, "https://a.test/".into(), page(), None);
        let scripts = sinter_js::PageScripts {
            scripts: vec![sinter_js::PageScript::Classic(
                "var pops = []; addEventListener('popstate', e => pops.push(e.state)); \
                 history.pushState(2, '', '/two'); history.pushState(3, '', '/three'); \
                 history.back()"
                    .into(),
            )],
            ..Default::default()
        };
        let fx = b
            .tab_mut()
            .start_scripts(&scripts, "test", (800.0, 600.0), None, None);
        let moves = b.script_history(0, fx.history);
        assert_eq!(moves, vec![-1], "history.back() is the embedder's move");
        assert_eq!(b.tab().url(), "https://a.test/three");
        assert_eq!(b.tab().history.len(), 3);
        // The pushed entries share the loaded document: no load, popstate instead.
        let Some(Traversal::SameDocument(_)) = b.go(0, -1) else {
            panic!("same-document traversal");
        };
        assert_eq!(b.tab().url(), "https://a.test/two");
        assert!(b.tab().pending.is_none());
        let Some(Traversal::SameDocument(_)) = b.go(0, -1) else {
            panic!("back to the loaded entry");
        };
        assert_eq!(b.tab().url(), "https://a.test/");
        // A new navigation is another document: going back to it loads again.
        let r1 = b.navigate("https://b.test/".into());
        b.finish(r1.id, "https://b.test/".into(), page(), None);
        assert!(matches!(b.go(0, -1), Some(Traversal::Load(_))));
    }

    #[test]
    fn history_back_forward_and_truncation() {
        let (mut b, r0) = Browser::new("https://a.test/".into());
        b.finish(r0.id, "https://a.test/".into(), page(), None);
        let r1 = b.navigate("https://b.test/".into());
        b.finish(r1.id, "https://b.test/".into(), page(), None);
        assert!(b.tab().can_go_back() && !b.tab().can_go_forward());
        b.tab_mut().scroll_y = 120.0;
        let Some(Traversal::Load(back)) = b.go(b.active, -1) else {
            panic!("going back to another document loads it");
        };
        assert_eq!(back.url, "https://a.test/");
        assert_eq!(b.tab().history[1].scroll_y, 120.0, "scroll saved on leave");
        let r = b.navigate("https://c.test/".into());
        assert_eq!(r.url, "https://c.test/");
        assert_eq!(b.tab().history.len(), 2, "forward entry dropped");
    }

    #[test]
    fn stale_loads_are_ignored_and_redirects_recorded() {
        let (mut b, r0) = Browser::new("https://a.test/".into());
        let r1 = b.reload();
        assert_eq!(b.finish(r0.id, "x".into(), page(), None), None);
        assert_eq!(
            b.finish(r1.id, "https://a.test/home".into(), page(), None),
            Some(0)
        );
        assert_eq!(b.tab().url(), "https://a.test/home");
        assert_eq!(b.tab().title.as_deref(), Some("T"));
        assert!(!b.tab().is_loading());
    }

    #[test]
    fn tabs_open_close_select() {
        let (mut b, _) = Browser::new(START_URL.into());
        b.new_tab(START_URL.into());
        b.new_tab(START_URL.into());
        assert_eq!(b.active, 2);
        b.select(0);
        assert!(!b.close_tab(1));
        assert_eq!((b.tabs.len(), b.active), (2, 0));
        b.select_relative(-1);
        assert_eq!(b.active, 1);
        assert!(!b.close_tab(1));
        assert_eq!(b.active, 0);
        assert!(b.close_tab(0));
    }

    #[test]
    fn input_interpretation() {
        assert_eq!(interpret_input("example.com"), "https://example.com/");
        assert_eq!(
            interpret_input("http://example.com/a"),
            "https://example.com/a"
        );
        assert_eq!(
            interpret_input("rust lang"),
            "https://html.duckduckgo.com/html/?q=rust+lang"
        );
        assert_eq!(
            interpret_input("c++"),
            "https://html.duckduckgo.com/html/?q=c%2B%2B"
        );
        assert_eq!(interpret_input("sinter://welcome"), "sinter://welcome");
        assert_eq!(interpret_input(" ://settings "), "sinter://settings");
        assert!(interpret_input(r"C:\pages\a.html").starts_with("file:///C:/pages/a.html"));
    }

    #[test]
    fn shield_report() {
        use sinter_net::Method;
        use sinter_net::session::BlockKind;
        assert_eq!(connection_report(START_URL, None).headline, "Built-in page");
        assert_eq!(
            connection_report("https://a.test/", None).headline,
            "Not connected"
        );
        let d = Diagnostics {
            method: Some(Method::FragmentedEch),
            dns: Some("Cloudflare DoH"),
            remote: Some("104.18.6.137:443".parse().unwrap()),
            tls_version: Some("TLS 1.3"),
            alpn: Some("h2".into()),
            ech_accepted: true,
            failed: vec![(Method::Ech, BlockKind::Reset)],
            cached: false,
            reused: false,
        };
        let r = connection_report("https://a.test/", Some(&d));
        assert_eq!(r.headline, "Connected on a fallback route");
        assert!(r.rows.contains(&("Server name", "Encrypted (ECH)".into())));
        assert!(r.rows.contains(&("Protocol", "TLS 1.3 · HTTP/2".into())));
        assert_eq!(
            r.notes,
            vec!["Encrypted Client Hello failed: connection reset"]
        );
    }

    #[test]
    fn links_and_hosts() {
        assert_eq!(
            resolve_link("https://a.test/x/y", "../z").as_deref(),
            Some("https://a.test/z")
        );
        assert_eq!(
            resolve_link("https://a.test/", "http://b.test/").as_deref(),
            Some("https://b.test/")
        );
        assert_eq!(resolve_link("https://a.test/", "#top"), None);
        assert_eq!(resolve_link("https://a.test/", "mailto:x@y.z"), None);
        assert_eq!(display_host("https://www.example.com/a?b"), "example.com");
        assert_eq!(display_host(START_URL), "");
    }

    #[test]
    fn zoom_is_remembered_per_site() {
        let (mut b, _) = Browser::new("https://example.com/a".into());
        assert_eq!(b.zoom(), 1.0);
        b.set_zoom(1.5);
        b.navigate("https://example.com/b".into());
        assert_eq!(b.zoom(), 1.5, "same host keeps its zoom");
        b.navigate("https://other.org/".into());
        assert_eq!(b.zoom(), 1.0);
        b.go(b.active, -1);
        assert_eq!(b.zoom(), 1.5);
        b.set_zoom(1.0);
        assert_eq!(b.zoom(), 1.0);
    }

    #[test]
    fn sinter_links_only_from_builtin_pages() {
        assert_eq!(
            resolve_link("sinter://start", "sinter://settings/set?ech=off").as_deref(),
            Some("sinter://settings/set?ech=off")
        );
        assert_eq!(
            resolve_link("https://evil.example/", "sinter://settings/set?ech=off"),
            None
        );
        assert_eq!(resolve_link("file:///C:/a.html", "sinter://settings"), None);
        for url in ["file:///C:/secret.txt", "file://evil.example/share"] {
            assert_eq!(resolve_link("https://evil.example/", url), None);
        }
        assert_eq!(
            resolve_link("file:///C:/a.html", "b.html").as_deref(),
            Some("file:///C:/b.html")
        );
        assert_eq!(
            interpret_input_with("rust lang", "https://www.mojeek.com/search?q="),
            "https://www.mojeek.com/search?q=rust+lang"
        );
    }

    #[test]
    fn images_belong_to_the_shown_page_while_another_loads() {
        let (mut b, first) = Browser::new("https://evil.test/".into());
        assert_eq!(b.tab().image_origin(), "null", "no scripts yet");
        b.finish(first.id, "https://evil.test/".into(), Page::new(""), None);
        let scripts = sinter_js::PageScripts::default();
        b.tab_mut()
            .start_scripts(&scripts, "test", (800.0, 600.0), None, None);
        b.navigate("https://bank.test/".into());
        assert_eq!(b.tab().url(), "https://bank.test/");
        assert_eq!(b.tab().image_origin(), "https://evil.test");
    }

    #[test]
    fn scripts_can_measure_what_they_add() {
        let (mut b, _) = Browser::new("https://example.com/".into());
        let t = b.tab_mut();
        t.page = Some(Page::new("<body style='margin:0'><div id=a></div>"));
        let scripts = sinter_js::PageScripts::default();
        let measurer = Measurer(Rc::new(sinter_render::ApproxMeasurer));
        t.start_scripts(&scripts, "test", (800.0, 600.0), None, Some(measurer));
        let width = t.enter(|realm, doc| {
            realm.eval(
                doc,
                "const d = document.createElement('div'); d.style.width = '50%';
                 const before = d.offsetWidth;
                 document.getElementById('a').append(d);
                 before + ' ' + d.offsetWidth + ' ' + document.body.clientWidth",
            )
        });
        assert_eq!(width, Some(Ok("0 400 800".to_owned())));
        // The shell hears about the change although styles are up to date.
        assert!(t.js_effects().changed);
        assert!(!t.js_effects().changed);
    }
}
