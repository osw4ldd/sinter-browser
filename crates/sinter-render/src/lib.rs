//! Display list generation for sinter.
//!
//! WebKit counterpart: `RenderLayer` painting into `GraphicsContext`
//! (`Source/WebCore/platform/graphics`) and the display-list recorder.
//!
//! The engine emits a backend-neutral [`DisplayList`]; the shell rasterizes it
//! (Direct2D/DirectWrite on Windows today, wgpu/WebRender later).
#![forbid(unsafe_code)]

pub mod forms;
mod inline_svg;
pub mod text_index;
pub mod video;
pub mod webfont;

use std::collections::HashMap;
use std::sync::Arc;

use sinter_dom::Document;
pub use sinter_dom::{CrossOrigin, ElementState, ImageKey, NodeId};
pub use sinter_image::DecodedImage;
use sinter_layout::{Anchor, BoxKind, ImageSizes, LayoutBox, LayoutEnv};
pub use sinter_layout::{ApproxMeasurer, FontSpec, Rect, TextMeasurer};
use sinter_style::background::{Background, BgImage, BgSize};
pub use sinter_style::fonts::FamilyId;
pub use sinter_style::{Color, ColorScheme, FontFamily};
use sinter_style::{Length, StyledDocument, StyledKind, StyledNode};

/// One paint command, in CSS px relative to the document origin.
#[derive(Debug, Clone, PartialEq)]
pub enum DisplayItem {
    Rect {
        rect: Rect,
        color: Color,
        /// Corner radius in px (0 = square).
        radius: f32,
        /// Element whose box this paints.
        node: Option<NodeId>,
    },
    /// Rounded border stroked inside `rect` (square borders are `Rect` sides).
    Border {
        rect: Rect,
        width: f32,
        color: Color,
        radius: f32,
        node: Option<NodeId>,
    },
    Text {
        rect: Rect,
        text: String,
        font: FontSpec,
        color: Color,
        underline: bool,
        link: Option<NodeId>,
        /// Text node the run comes from (hit testing).
        node: Option<NodeId>,
        /// Whether the pointer can hit the run.
        hit: bool,
    },
    /// Paints nothing: the box of `node`, which the pointer can hit whether or not
    /// anything of it is visible.
    Hit {
        rect: Rect,
        node: NodeId,
    },
    /// Decoded image scaled into `rect`.
    Image {
        rect: Rect,
        image: ImageRef,
        /// Paint the image's opaque parts in this color (mask images).
        tint: Option<Color>,
        node: Option<NodeId>,
    },
    /// Box of a `<video>` element. The embedder paints the current frame into it,
    /// or the poster while there is none (see [`video::contain`]).
    Video {
        rect: Rect,
        node: NodeId,
        poster: Option<ImageRef>,
    },
    /// Bitmap of a `<canvas>` element, stretched over `rect`. The embedder looks it up
    /// when it paints, so that drawing needs a repaint but no layout.
    Canvas {
        rect: Rect,
        node: NodeId,
    },
    /// `linear-gradient()` filling `rect`: angle in degrees (0 = to top,
    /// 90 = to right) and color stops at 0..=1 along the gradient line.
    Gradient {
        rect: Rect,
        angle: f32,
        stops: Vec<(Color, f32)>,
        radius: f32,
    },
    /// Items up to the matching [`DisplayItem::PopClip`] are clipped to `rect`.
    PushClip {
        rect: Rect,
    },
    PopClip,
    /// Items up to the matching [`DisplayItem::PopOffset`] move vertically by
    /// an amount that depends on scrolling (see [`View::dy`]).
    PushOffset {
        offset: Offset,
    },
    PopOffset,
    /// Items up to the matching [`DisplayItem::PopOpacity`] are painted as one
    /// group with this opacity. At 0 they are invisible but still clickable.
    PushOpacity {
        opacity: f32,
    },
    PopOpacity,
}

/// A scroll-dependent vertical shift of part of the display list.
#[derive(Debug, Clone, PartialEq)]
pub enum Offset {
    /// `position: fixed`: follows the document scroll position.
    Viewport,
    /// `position: sticky` box `rect` inside containing block `bounds`.
    Sticky {
        rect: Rect,
        top: Option<f32>,
        bottom: Option<f32>,
        bounds: Rect,
    },
    /// Content of scroll container `node`, scrollable by up to `max` px.
    Scroll { node: NodeId, max: f32 },
}

/// Scroll state the offsets depend on.
#[derive(Debug, Clone, Copy, Default)]
pub struct View<'a> {
    /// Document scroll position in CSS px.
    pub scroll_y: f32,
    /// Viewport height in CSS px.
    pub height: f32,
    /// Scroll positions of scroll containers.
    pub scrolls: Option<&'a HashMap<NodeId, f32>>,
}

impl View<'_> {
    /// Vertical shift for `offset` in CSS px.
    pub fn dy(&self, offset: &Offset) -> f32 {
        match offset {
            Offset::Viewport => self.scroll_y,
            Offset::Sticky {
                rect,
                top,
                bottom,
                bounds,
            } => {
                let mut dy: f32 = 0.0;
                if let Some(t) = top {
                    // Push down to stay `t` below the viewport top, but not past
                    // the bottom of the containing block.
                    let want = self.scroll_y + t - rect.y;
                    let room = (bounds.y + bounds.height - rect.y - rect.height).max(0.0);
                    dy = want.clamp(0.0, room);
                }
                if let Some(b) = bottom
                    && dy == 0.0
                {
                    let want = self.scroll_y + self.height - b - rect.y - rect.height;
                    let room = (rect.y - bounds.y).max(0.0);
                    dy = want.clamp(-room, 0.0);
                }
                dy
            }
            Offset::Scroll { node, max } => {
                let s = self
                    .scrolls
                    .and_then(|m| m.get(node))
                    .copied()
                    .unwrap_or(0.0);
                -s.clamp(0.0, max.max(0.0))
            }
        }
    }
}

/// Shared decoded pixels; equality is identity (same decoded image).
#[derive(Clone)]
pub struct ImageRef(pub Arc<DecodedImage>);

impl PartialEq for ImageRef {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl std::fmt::Debug for ImageRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ImageRef({}x{})", self.0.width, self.0.height)
    }
}

/// Load state of a web font URL.
#[derive(Debug, Clone)]
enum FontEntry {
    Loading,
    Ready(Arc<Vec<u8>>),
    Failed,
}

/// A loaded `@font-face` font, as sfnt data.
#[derive(Debug, Clone)]
pub struct WebFont {
    /// Lower-cased family name the page uses for it.
    pub family: String,
    pub weight: (u16, u16),
    pub italic: bool,
    /// URL it came from (identifies the file).
    pub url: String,
    pub data: Arc<Vec<u8>>,
}

/// Load state of an image URL.
#[derive(Debug, Clone)]
enum ImageEntry {
    Loading,
    /// The picture, and whether scripts may read its pixels.
    Ready(ImageRef, bool),
    Failed,
}

/// What a page knows about a picture a script wants to draw.
#[derive(Debug, Clone)]
pub enum ScriptImage {
    /// It did not load, or never will.
    Broken,
    Loading,
    Ready {
        image: Arc<DecodedImage>,
        /// It comes from the page's own origin, or its server lets the page read it.
        clean: bool,
    },
}

/// Ordered paint commands (painter's algorithm) plus document metrics.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DisplayList {
    pub items: Vec<DisplayItem>,
    /// Total document height in CSS px (for scrolling).
    pub height: f32,
    /// Element border boxes in document px (`[x, y, width, height]`), for script
    /// geometry queries. Filled by [`Page::layout`]; empty otherwise.
    pub boxes: Arc<HashMap<NodeId, [f32; 4]>>,
}

impl DisplayList {
    /// Vertical shift of every item under `view` (same length as `items`).
    pub fn offsets(&self, view: &View<'_>) -> Vec<f32> {
        let mut stack: Vec<f32> = Vec::new();
        let mut out = Vec::with_capacity(self.items.len());
        for item in &self.items {
            let base = stack.last().copied().unwrap_or(0.0);
            out.push(base);
            match item {
                DisplayItem::PushOffset { offset } => stack.push(base + view.dy(offset)),
                DisplayItem::PopOffset => {
                    stack.pop();
                }
                _ => {}
            }
        }
        out
    }

    /// Whether the box of one of the canvases `nodes` is within the viewport.
    pub fn shows_canvas(&self, nodes: &[NodeId], view: &View<'_>) -> bool {
        let dys = self.offsets(view);
        self.items.iter().zip(dys).any(|(item, dy)| {
            matches!(item, DisplayItem::Canvas { rect, node }
                if nodes.contains(node)
                    && rect.y + dy < view.scroll_y + view.height
                    && rect.y + rect.height + dy > view.scroll_y)
        })
    }

    /// Items whose clip contains document point (`x`, `y`), in paint order,
    /// each with the point moved into the item's own coordinates (offsets
    /// undone) for testing against its rect.
    pub fn hittable(&self, x: f32, y: f32, view: &View<'_>) -> Vec<(f32, f32, &DisplayItem)> {
        let dys = self.offsets(view);
        let mut stack: Vec<bool> = Vec::new();
        let mut out = Vec::new();
        for (item, dy) in self.items.iter().zip(dys) {
            let y = y - dy;
            match item {
                DisplayItem::PushClip { rect } => {
                    let outer = stack.last().copied().unwrap_or(true);
                    stack.push(outer && contains(rect, x, y));
                }
                DisplayItem::PopClip => {
                    stack.pop();
                }
                DisplayItem::PushOffset { .. }
                | DisplayItem::PopOffset
                | DisplayItem::PushOpacity { .. }
                | DisplayItem::PopOpacity => {}
                _ if stack.last().copied().unwrap_or(true) => out.push((x, y, item)),
                _ => {}
            }
        }
        out
    }

    /// Scroll containers under document point (`x`, `y`), innermost first,
    /// as (node, current position, maximum).
    pub fn scrollers_at(&self, x: f32, y: f32, view: &View<'_>) -> Vec<(NodeId, f32, f32)> {
        let dys = self.offsets(view);
        let mut clips: Vec<Option<Rect>> = Vec::new();
        let mut out = Vec::new();
        for (item, dy) in self.items.iter().zip(dys) {
            match item {
                DisplayItem::PushClip { rect } => clips.push(Some(Rect {
                    y: rect.y + dy,
                    ..*rect
                })),
                DisplayItem::PopClip => {
                    clips.pop();
                }
                DisplayItem::PushOffset {
                    offset: Offset::Scroll { node, max },
                } if clips
                    .last()
                    .copied()
                    .flatten()
                    .is_some_and(|r| contains(&r, x, y)) =>
                {
                    let at = -view.dy(&Offset::Scroll {
                        node: *node,
                        max: *max,
                    });
                    out.push((*node, at, *max));
                }
                _ => {}
            }
        }
        out.reverse();
        out
    }
}

fn contains(r: &Rect, x: f32, y: f32) -> bool {
    x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height
}

/// What painting needs besides the layout tree.
pub struct Resources<'a> {
    /// Decoded image of an `<img>` element.
    pub image: &'a dyn Fn(NodeId) -> Option<ImageRef>,
    /// `<video>` elements, with their poster if it is loaded.
    pub video: &'a dyn Fn(NodeId) -> Option<Option<ImageRef>>,
    /// Whether an element is a `<canvas>`.
    pub canvas: &'a dyn Fn(NodeId) -> bool,
    /// Background `i` of the styled document and its decoded image, if loaded.
    pub background: &'a dyn Fn(u32) -> Option<(Background, Option<ImageRef>)>,
}

impl std::fmt::Debug for Resources<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Resources")
    }
}

type Images<'a> = &'a Resources<'a>;

/// Rewrites relative `url(…)` references in `css` against `base`.
fn absolutize_css_urls(css: &str, base: &url::Url) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(i) = rest.find("url(") {
        out.push_str(&rest[..i + 4]);
        rest = &rest[i + 4..];
        let trimmed = rest.trim_start();
        let quote = trimmed.chars().next().filter(|c| *c == '"' || *c == '\'');
        let body = match quote {
            Some(_) => &trimmed[1..],
            None => trimmed,
        };
        let end = match quote {
            Some(q) => body.find(q),
            None => body.find(')'),
        };
        let Some(end) = end else { break };
        let raw = &body[..end];
        let skip = rest.len() - body.len() + end + usize::from(quote.is_some());
        let absolute = if raw.starts_with("data:") || raw.starts_with('#') {
            raw.to_owned()
        } else {
            base.join(raw.trim())
                .map_or_else(|_| raw.to_owned(), |u| u.to_string())
        };
        // Re-quote so characters like `)` in the URL stay safe.
        out.push('"');
        out.push_str(&absolute.replace('"', "%22"));
        out.push('"');
        rest = &rest[skip..];
    }
    out.push_str(rest);
    out
}

/// Most tiles painted for one repeating background (keeps huge pages bounded).
const MAX_TILES: usize = 400;

/// Paints a background image or gradient into the padding box `area`.
fn paint_background(
    bg: &Background,
    image: Option<ImageRef>,
    area: Rect,
    radius: f32,
    node: Option<NodeId>,
    out: &mut Vec<DisplayItem>,
) {
    if area.width <= 0.0 || area.height <= 0.0 {
        return;
    }
    match (&bg.image, image) {
        (BgImage::Linear { angle, stops }, _) => out.push(DisplayItem::Gradient {
            rect: area,
            angle: *angle,
            stops: stops.clone(),
            radius,
        }),
        (BgImage::Url(_), Some(image)) => {
            let (iw, ih) = image.0.natural_size();
            if iw <= 0.0 || ih <= 0.0 {
                return;
            }
            let (w, h) = match bg.size {
                BgSize::Auto => (iw, ih),
                BgSize::Cover => {
                    let k = (area.width / iw).max(area.height / ih);
                    (iw * k, ih * k)
                }
                BgSize::Contain => {
                    let k = (area.width / iw).min(area.height / ih);
                    (iw * k, ih * k)
                }
                BgSize::Explicit(lw, lh) => match (lw.resolve(area.width), lh.resolve(area.height))
                {
                    (Some(w), Some(h)) => (w, h),
                    (Some(w), None) => (w, w * ih / iw),
                    (None, Some(h)) => (h * iw / ih, h),
                    (None, None) => (iw, ih),
                },
            };
            if w < 0.5 || h < 0.5 {
                return;
            }
            let offset = |l: Length, free: f32| match l {
                Length::Percent(p) => free * p,
                other => other.resolve(free).unwrap_or(0.0),
            };
            let x0 = area.x + offset(bg.position.0, area.width - w);
            let y0 = area.y + offset(bg.position.1, area.height - h);
            // Tiles cover the area from the first one at or before its start edge.
            let span = |start: f32, origin: f32, size: f32, extent: f32, repeat: bool| {
                if !repeat {
                    return vec![origin];
                }
                let first = origin - ((origin - start) / size).ceil() * size;
                let n = ((start + extent - first) / size).ceil().max(1.0) as usize;
                (0..n.min(MAX_TILES))
                    .map(|i| first + i as f32 * size)
                    .collect()
            };
            let xs = span(area.x, x0, w, area.width, bg.repeat.0);
            let ys = span(area.y, y0, h, area.height, bg.repeat.1);
            out.push(DisplayItem::PushClip { rect: area });
            for y in ys.iter().take(MAX_TILES) {
                for x in xs.iter().take(MAX_TILES / ys.len().max(1)) {
                    out.push(DisplayItem::Image {
                        rect: Rect {
                            x: *x,
                            y: *y,
                            width: w,
                            height: h,
                        },
                        image: image.clone(),
                        tint: bg.tint,
                        node,
                    });
                }
            }
            out.push(DisplayItem::PopClip);
        }
        (BgImage::Url(_), None) => {}
    }
}

/// Padding box of a clipping block.
fn clip_rect(b: &LayoutBox) -> Option<Rect> {
    match &b.kind {
        BoxKind::Block {
            clip: true,
            border_width: w,
            ..
        } => Some(Rect {
            x: b.rect.x + w[3],
            y: b.rect.y + w[0],
            width: (b.rect.width - w[1] - w[3]).max(0.0),
            height: (b.rect.height - w[0] - w[2]).max(0.0),
        }),
        _ => None,
    }
}

fn layer_of(b: &LayoutBox) -> Option<i32> {
    match &b.kind {
        BoxKind::Block { layer, .. } => *layer,
        _ => None,
    }
}

/// Paints a stacking context (CSS 2 Appendix E, simplified): the box itself,
/// then positioned descendants with negative `z-index`, then the in-flow
/// content, then the other positioned descendants in `z-index` order (tree
/// order among equals). Every positioned box starts its own context.
///
/// A clipping box clips its whole context; positioned descendants of an
/// unpositioned clipping box escape its clip (they paint with their context).
fn paint(b: &LayoutBox, parent: Rect, images: Images<'_>, out: &mut Vec<DisplayItem>) {
    let anchored = anchor_offset(b, parent);
    if let Some(offset) = anchored.clone() {
        out.push(DisplayItem::PushOffset { offset });
    }
    let opacity = match b.kind {
        BoxKind::Block { opacity, .. } => opacity,
        _ => 1.0,
    };
    if opacity < 1.0 {
        out.push(DisplayItem::PushOpacity { opacity });
    }
    paint_self(b, images, out);
    let mut flow = Vec::new();
    let mut layers: Vec<(i32, &LayoutBox, Rect)> = Vec::new();
    for c in &b.children {
        paint_flow(c, b.rect, images, &mut flow, &mut layers);
    }
    layers.sort_by_key(|(z, ..)| *z);
    let clip = clip_rect(b);
    if let Some(rect) = clip {
        out.push(DisplayItem::PushClip { rect });
    }
    let scroll = clip.and_then(|c| scroll_offset(b, c));
    if let Some(offset) = scroll.clone() {
        out.push(DisplayItem::PushOffset { offset });
    }
    let split = layers.partition_point(|(z, ..)| *z < 0);
    for (_, l, p) in &layers[..split] {
        paint(l, *p, images, out);
    }
    out.append(&mut flow);
    for (_, l, p) in &layers[split..] {
        paint(l, *p, images, out);
    }
    if scroll.is_some() {
        out.push(DisplayItem::PopOffset);
    }
    if clip.is_some() {
        out.push(DisplayItem::PopClip);
    }
    if opacity < 1.0 {
        out.push(DisplayItem::PopOpacity);
    }
    if anchored.is_some() {
        out.push(DisplayItem::PopOffset);
    }
}

/// Offset for a fixed or sticky box (`parent`: its containing block).
fn anchor_offset(b: &LayoutBox, parent: Rect) -> Option<Offset> {
    match &b.kind {
        BoxKind::Block {
            anchor: Anchor::Viewport,
            ..
        } => Some(Offset::Viewport),
        BoxKind::Block {
            anchor: Anchor::Sticky { top, bottom },
            ..
        } if top.is_some() || bottom.is_some() => Some(Offset::Sticky {
            rect: b.rect,
            top: *top,
            bottom: *bottom,
            bounds: parent,
        }),
        _ => None,
    }
}

/// Offset for the content of a scroll container clipped to `clip`.
fn scroll_offset(b: &LayoutBox, clip: Rect) -> Option<Offset> {
    match &b.kind {
        BoxKind::Block {
            scroller: true,
            node: Some(node),
            ..
        } => {
            let bottom = b.children.iter().map(extent).fold(clip.y, f32::max);
            let max = bottom - clip.y - clip.height;
            (max > 0.5).then_some(Offset::Scroll { node: *node, max })
        }
        _ => None,
    }
}

/// Lowest bottom edge in a subtree.
fn extent(b: &LayoutBox) -> f32 {
    b.children
        .iter()
        .map(extent)
        .fold(b.rect.y + b.rect.height, f32::max)
}

/// Paints an in-flow box and its subtree, deferring positioned boxes to `layers`.
fn paint_flow<'b>(
    b: &'b LayoutBox,
    parent: Rect,
    images: Images<'_>,
    out: &mut Vec<DisplayItem>,
    layers: &mut Vec<(i32, &'b LayoutBox, Rect)>,
) {
    if let Some(z) = layer_of(b) {
        layers.push((z, b, parent));
        return;
    }
    // A scroll container keeps its positioned descendants inside its
    // scrolling content, so it paints as its own context.
    if matches!(b.kind, BoxKind::Block { scroller: true, .. }) {
        paint(b, parent, images, out);
        return;
    }
    paint_self(b, images, out);
    let clip = clip_rect(b);
    if let Some(rect) = clip {
        out.push(DisplayItem::PushClip { rect });
    }
    for c in &b.children {
        paint_flow(c, b.rect, images, out, layers);
    }
    if clip.is_some() {
        out.push(DisplayItem::PopClip);
    }
}

/// The box's own background, borders, text run or image.
fn paint_self(b: &LayoutBox, images: Images<'_>, out: &mut Vec<DisplayItem>) {
    match &b.kind {
        BoxKind::Image { node, hit } => {
            if *hit {
                out.push(DisplayItem::Hit {
                    rect: b.rect,
                    node: *node,
                });
            }
            if let Some(poster) = (images.video)(*node) {
                out.push(DisplayItem::Video {
                    rect: b.rect,
                    node: *node,
                    poster,
                });
            } else if (images.canvas)(*node) {
                out.push(DisplayItem::Canvas {
                    rect: b.rect,
                    node: *node,
                });
            } else if let Some(image) = (images.image)(*node)
                && b.rect.width > 0.0
                && b.rect.height > 0.0
            {
                out.push(DisplayItem::Image {
                    rect: b.rect,
                    image,
                    tint: None,
                    node: Some(*node),
                });
            }
        }
        BoxKind::Block {
            background,
            border_width: w,
            border_color: c,
            radius,
            node,
            hit,
            background_image,
            ..
        } => {
            if let Some(node) = node.filter(|_| *hit) {
                out.push(DisplayItem::Hit { rect: b.rect, node });
            }
            if !background.is_transparent() {
                out.push(DisplayItem::Rect {
                    rect: b.rect,
                    color: *background,
                    radius: *radius,
                    node: *node,
                });
            }
            if let Some((bg, image)) = background_image.and_then(|i| (images.background)(i)) {
                let r = b.rect;
                let area = Rect {
                    x: r.x + w[3],
                    y: r.y + w[0],
                    width: r.width - w[1] - w[3],
                    height: r.height - w[0] - w[2],
                };
                paint_background(&bg, image, area, *radius, *node, out);
            }
            let r = b.rect;
            if *radius > 0.0 {
                // Rounded corners: one stroke using the top edge's width and color.
                if w[0] > 0.0 && !c[0].is_transparent() {
                    out.push(DisplayItem::Border {
                        rect: r,
                        width: w[0],
                        color: c[0],
                        radius: *radius,
                        node: *node,
                    });
                }
            }
            let sides = [
                Rect {
                    x: r.x,
                    y: r.y,
                    width: r.width,
                    height: w[0],
                },
                Rect {
                    x: r.x + r.width - w[1],
                    y: r.y,
                    width: w[1],
                    height: r.height,
                },
                Rect {
                    x: r.x,
                    y: r.y + r.height - w[2],
                    width: r.width,
                    height: w[2],
                },
                Rect {
                    x: r.x,
                    y: r.y,
                    width: w[3],
                    height: r.height,
                },
            ];
            for (i, rect) in sides.into_iter().enumerate() {
                if *radius == 0.0 && w[i] > 0.0 && !c[i].is_transparent() {
                    out.push(DisplayItem::Rect {
                        rect,
                        color: c[i],
                        radius: 0.0,
                        node: *node,
                    });
                }
            }
        }
        BoxKind::Text {
            text,
            font,
            color,
            underline,
            link,
            node,
            hit,
        } => out.push(DisplayItem::Text {
            rect: b.rect,
            text: text.clone(),
            font: *font,
            color: *color,
            underline: *underline,
            link: *link,
            node: *node,
            hit: *hit,
        }),
    }
}

/// Builds the display list for a layout tree (images are skipped).
pub fn build_display_list(root: &LayoutBox) -> DisplayList {
    build_display_list_with(root, &|_| None)
}

/// Builds the display list with images and backgrounds from `res`.
pub fn build_display_list_full(root: &LayoutBox, res: &Resources<'_>) -> DisplayList {
    let mut items = Vec::new();
    paint(root, root.rect, res, &mut items);
    DisplayList {
        items,
        height: root.rect.height,
        boxes: Arc::default(),
    }
}

/// Builds the display list, resolving image boxes through `images`.
pub fn build_display_list_with(
    root: &LayoutBox,
    images: &dyn Fn(NodeId) -> Option<ImageRef>,
) -> DisplayList {
    let res = Resources {
        image: images,
        video: &|_| None,
        canvas: &|_| false,
        background: &|_| None,
    };
    let mut items = Vec::new();
    paint(root, root.rect, &res, &mut items);
    DisplayList {
        items,
        height: root.rect.height,
        boxes: Arc::default(),
    }
}

/// A classic script found in the document (WebKit: `ScriptElement`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptRef {
    pub node: NodeId,
    /// Raw `src` attribute for external scripts.
    pub src: Option<String>,
    /// Inline source (empty for external scripts).
    pub text: String,
    /// `type=module`.
    pub module: bool,
}

/// Whether a `<script type=…>` is a classic script we execute.
fn is_classic_script(doc: &Document, id: NodeId) -> bool {
    let ty = doc
        .attr(id, "type")
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    // Modules are supported, so `nomodule` fallbacks are skipped as in browsers.
    matches!(
        ty.as_str(),
        "" | "text/javascript"
            | "application/javascript"
            | "application/ecmascript"
            | "text/ecmascript"
    ) && doc.attr(id, "nomodule").is_none()
}

fn is_module_script(doc: &Document, id: NodeId) -> bool {
    doc.attr(id, "type")
        .is_some_and(|t| t.trim().eq_ignore_ascii_case("module"))
}

/// Border boxes of elements, in document px.
pub type Boxes = Arc<HashMap<NodeId, [f32; 4]>>;

/// A parsed and styled page; layout is redone per viewport width.
#[derive(Debug, Clone)]
pub struct Page {
    doc: Document,
    styled: StyledDocument,
    viewport: (f32, f32),
    /// Fetched external stylesheets keyed by their `<link>` element.
    sheets: HashMap<NodeId, String>,
    /// Document generation the styled tree was built from.
    styled_generation: u64,
    /// Styles were resolved during a script; the next [`Page::refresh`] reports it.
    refreshed: bool,
    /// Document URL, for resolving image sources.
    base: Option<url::Url>,
    images: HashMap<ImageKey, ImageEntry>,
    /// Inline `<svg>` drawings by element, and the decoded ones by document
    /// (icons repeat, and restyling usually leaves them unchanged).
    drawings: HashMap<NodeId, ImageRef>,
    decoded_svgs: HashMap<String, Option<ImageRef>>,
    /// Web font files by URL: `None` while loading or after failing.
    fonts: HashMap<String, FontEntry>,
    /// Picture sizes of `<video>` elements with a loaded video.
    videos: HashMap<NodeId, (f32, f32)>,
}

struct PageImages<'a>(&'a Page);

impl ImageSizes for PageImages<'_> {
    fn natural_size(&self, node: NodeId) -> Option<(f32, f32)> {
        if self.0.is_media(node) {
            return Some(self.0.video_box(node));
        }
        if self.0.is_canvas(node) {
            let (w, h) = self.0.doc.canvas_size(node);
            return Some((w as f32, h as f32));
        }
        let image = self.0.image_for(node)?;
        Some(image.0.natural_size())
    }
}

impl Page {
    /// Parses HTML and resolves styles.
    pub fn new(html: &str) -> Self {
        let doc = Document::parse_html(html);
        let styled = sinter_style::resolve(&doc);
        let mut page = Page {
            styled_generation: doc.generation(),
            doc,
            styled,
            viewport: (1024.0, 768.0),
            sheets: HashMap::new(),
            refreshed: false,
            base: None,
            images: HashMap::new(),
            drawings: HashMap::new(),
            decoded_svgs: HashMap::new(),
            fonts: HashMap::new(),
            videos: HashMap::new(),
        };
        page.draw_inline_svgs();
        page
    }

    /// Rasterizes the inline `<svg>` elements of the current styled tree.
    fn draw_inline_svgs(&mut self) {
        let mut old = std::mem::take(&mut self.decoded_svgs);
        self.drawings.clear();
        for (node, xml) in inline_svg::collect(&self.doc, &self.styled.root) {
            let image = match self.decoded_svgs.get(&xml) {
                Some(i) => i.clone(),
                None => {
                    let i = old.remove(&xml).unwrap_or_else(|| {
                        let decoded = sinter_image::decode(xml.as_bytes()).ok()?;
                        Some(ImageRef(Arc::new(decoded)))
                    });
                    self.decoded_svgs.insert(xml, i.clone());
                    i
                }
            };
            if let Some(i) = image {
                self.drawings.insert(node, i);
            }
        }
    }

    /// Sets the document URL used to resolve image sources.
    pub fn set_base_url(&mut self, url: &str) {
        self.base = url::Url::parse(url).ok();
    }

    /// The picture of an `<img>` element (`src`, else the first `srcset` candidate).
    pub fn image_key(&self, node: NodeId) -> Option<ImageKey> {
        Some(ImageKey {
            url: self.absolute_url(self.doc.image_source(node)?)?,
            cors: self.doc.cross_origin(node),
        })
    }

    fn is_canvas(&self, node: NodeId) -> bool {
        self.doc.local_name(node) == Some("canvas")
    }

    /// Images referenced by the document that have not been requested yet;
    /// they are marked as loading.
    pub fn take_image_requests(&mut self) -> Vec<ImageKey> {
        let wanted: Vec<ImageKey> = self
            .doc
            .elements()
            .filter_map(|e| match self.doc.local_name(e)? {
                "img" => self.image_key(e),
                "video" => self.poster_url(e).map(ImageKey::plain),
                _ => None,
            })
            .chain(
                self.styled
                    .backgrounds
                    .iter()
                    .filter_map(|b| match &b.image {
                        BgImage::Url(u) => self.absolute_url(u).map(ImageKey::plain),
                        BgImage::Linear { .. } => None,
                    }),
            )
            .collect();
        let mut out = Vec::new();
        for key in wanted {
            if !self.images.contains_key(&key) {
                self.images.insert(key.clone(), ImageEntry::Loading);
                out.push(key);
            }
        }
        out
    }

    /// Web font URLs the page's `@font-face` rules need that have not been
    /// requested yet (one per rule: its first source not known to fail).
    pub fn take_font_requests(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        for face in &self.styled.font_faces {
            let next = face
                .sources
                .iter()
                .filter_map(|s| self.absolute_url(s))
                .find(|u| !matches!(self.fonts.get(u), Some(FontEntry::Failed)));
            if let Some(url) = next
                && !self.fonts.contains_key(&url)
            {
                self.fonts.insert(url.clone(), FontEntry::Loading);
                out.push(url);
            }
        }
        out
    }

    /// Stores a fetched font file (`None` = failed to download). Returns
    /// whether it is usable (text must be measured again).
    pub fn set_font(&mut self, url: &str, data: Option<Vec<u8>>) -> bool {
        let entry = match data.as_deref().and_then(webfont::to_sfnt) {
            Some(sfnt) => FontEntry::Ready(Arc::new(sfnt)),
            None => FontEntry::Failed,
        };
        let ready = matches!(entry, FontEntry::Ready(_));
        self.fonts.insert(url.to_owned(), entry);
        ready
    }

    /// Loaded web fonts, one per `@font-face` rule whose file is ready.
    pub fn web_fonts(&self) -> Vec<WebFont> {
        self.styled
            .font_faces
            .iter()
            .filter_map(|face| {
                face.sources.iter().find_map(|s| {
                    let url = self.absolute_url(s)?;
                    match self.fonts.get(&url) {
                        Some(FontEntry::Ready(data)) => Some(WebFont {
                            family: face.family.clone(),
                            weight: face.weight,
                            italic: face.italic,
                            url,
                            data: Arc::clone(data),
                        }),
                        _ => None,
                    }
                })
            })
            .collect()
    }

    /// Stores a fetched image (`None` = failed); `clean`: scripts may read its pixels.
    /// Returns whether layout changes.
    pub fn set_image(
        &mut self,
        key: &ImageKey,
        image: Option<Arc<DecodedImage>>,
        clean: bool,
    ) -> bool {
        let entry = match image {
            Some(i) => ImageEntry::Ready(ImageRef(i), clean),
            None => ImageEntry::Failed,
        };
        let ready = matches!(entry, ImageEntry::Ready(..));
        self.images.insert(key.clone(), entry);
        ready
    }

    /// Whether the page asked for this image and still waits for it.
    pub fn awaits_image(&self, key: &ImageKey) -> bool {
        matches!(self.images.get(key), Some(ImageEntry::Loading))
    }

    /// The picture behind address `raw` of the document, for a script.
    pub fn script_image(&self, raw: &str, cors: CrossOrigin) -> ScriptImage {
        let Some(url) = self.absolute_url(raw) else {
            return ScriptImage::Broken;
        };
        match self.images.get(&ImageKey { url, cors }) {
            Some(ImageEntry::Ready(i, clean)) => ScriptImage::Ready {
                image: Arc::clone(&i.0),
                clean: *clean,
            },
            Some(ImageEntry::Failed) => ScriptImage::Broken,
            // Not asked for yet, which happens as soon as the script is done.
            Some(ImageEntry::Loading) | None => ScriptImage::Loading,
        }
    }

    fn image_for(&self, node: NodeId) -> Option<ImageRef> {
        if let Some(i) = self.drawings.get(&node) {
            return Some(i.clone());
        }
        self.ready_image(&self.image_key(node)?)
    }

    fn ready_image(&self, key: &ImageKey) -> Option<ImageRef> {
        match self.images.get(key)? {
            ImageEntry::Ready(i, _) => Some(i.clone()),
            ImageEntry::Loading | ImageEntry::Failed => None,
        }
    }

    /// Absolute URL of an image reference (document-relative); `data:` included.
    fn absolute_url(&self, raw: &str) -> Option<String> {
        let url = match &self.base {
            Some(base) => base.join(raw.trim()).ok()?,
            None => url::Url::parse(raw.trim()).ok()?,
        };
        let allowed = match url.scheme() {
            "http" | "https" | "data" => true,
            // Web pages must not reach local files (or, on Windows, network shares).
            "file" => self.base.as_ref().is_none_or(|b| b.scheme() == "file"),
            _ => false,
        };
        allowed.then(|| url.to_string())
    }

    pub fn document(&self) -> &Document {
        &self.doc
    }

    /// Mutable DOM access for scripts; call [`Page::refresh`] afterwards.
    pub fn document_mut(&mut self) -> &mut Document {
        &mut self.doc
    }

    /// Re-resolves styles if the DOM changed since the last resolution.
    /// Returns whether it did (callers should drop cached display lists).
    pub fn refresh(&mut self) -> bool {
        let refreshed = std::mem::take(&mut self.refreshed);
        if self.doc.generation() == self.styled_generation {
            return refreshed;
        }
        self.restyle();
        true
    }

    /// Element boxes and page size of the current DOM, for a script that asks for them
    /// while it runs (CSSOM View "forced layout").
    pub fn layout_for_script(&mut self, measurer: &dyn TextMeasurer) -> (Boxes, (f32, f32)) {
        self.refreshed |= self.refresh();
        let (root, boxes) = self.layout_boxes(self.viewport.0, measurer);
        (boxes, (self.viewport.0, root.rect.height))
    }

    /// Classic and module scripts to run, in document order.
    pub fn scripts(&self) -> Vec<ScriptRef> {
        self.doc
            .elements()
            .filter(|&e| {
                self.doc.local_name(e) == Some("script")
                    && (is_classic_script(&self.doc, e) || is_module_script(&self.doc, e))
            })
            .map(|e| ScriptRef {
                node: e,
                src: self.doc.attr(e, "src").map(str::to_owned),
                text: self.doc.text_content(e),
                module: is_module_script(&self.doc, e),
            })
            .collect()
    }

    /// Element at document point (`x`, `y`): the topmost text run's parent element or
    /// box, seen or not, else `<body>`.
    pub fn element_at(
        &self,
        list: &DisplayList,
        x: f32,
        y: f32,
        view: &View<'_>,
    ) -> Option<NodeId> {
        let hit = list
            .hittable(x, y, view)
            .into_iter()
            .rev()
            .find_map(|(x, y, item)| match item {
                DisplayItem::Text {
                    rect,
                    node: Some(node),
                    hit: true,
                    ..
                }
                | DisplayItem::Hit { rect, node }
                    if contains(rect, x, y) =>
                {
                    Some(*node)
                }
                _ => None,
            });
        // Text runs report their text node; events target its parent element.
        hit.and_then(|n| {
            if self.doc.is_element(n) {
                Some(n)
            } else {
                self.doc.parent_element(n)
            }
        })
        .filter(|&n| self.doc.is_connected(n))
        .or_else(|| self.doc.find_element("body"))
    }

    /// `<link rel=stylesheet>` elements to fetch, with their raw `href`.
    pub fn stylesheet_links(&self) -> Vec<(NodeId, String)> {
        sinter_style::stylesheet_links(&self.doc)
    }

    /// Supplies fetched stylesheet text and re-resolves styles.
    pub fn set_stylesheets(&mut self, sheets: HashMap<NodeId, String>) {
        // `url()` in a stylesheet is relative to the stylesheet, not the document.
        self.sheets = sheets
            .into_iter()
            .map(|(link, text)| {
                let base = self.doc.attr(link, "href").and_then(|h| match &self.base {
                    Some(b) => b.join(h.trim()).ok(),
                    None => url::Url::parse(h.trim()).ok(),
                });
                let text = match base {
                    Some(b) => absolutize_css_urls(&text, &b),
                    None => text,
                };
                (link, text)
            })
            .collect();
        self.restyle();
    }

    /// Whether any style rule follows `:hover`, `:focus`… (when not, the
    /// embedder can skip tracking the pointer's element).
    pub fn has_state_rules(&self) -> bool {
        !self.styled.state_rules.is_empty()
    }

    /// Updates the pointer/focus state; restyles only when some rule's match
    /// changes. Returns whether it did (callers should drop cached display lists).
    pub fn set_interaction(&mut self, state: sinter_dom::ElementState) -> bool {
        let old = self.doc.state();
        let rules = std::mem::take(&mut self.styled.state_rules);
        let changed = rules.affected(&mut self.doc, old, state);
        self.styled.state_rules = rules;
        if changed {
            self.restyle();
        }
        changed
    }

    fn restyle(&mut self) {
        let (w, h) = self.viewport;
        self.styled = sinter_style::resolve_with_sheets(&self.doc, w, h, &self.sheets);
        self.styled_generation = self.doc.generation();
        self.doc
            .set_style_inputs(std::mem::take(&mut self.styled.inputs));
        self.draw_inline_svgs();
    }

    /// Updates the viewport used for `vw`/`vh`; re-resolves styles when it changed.
    /// Returns whether anything changed (callers should drop cached display lists).
    pub fn set_viewport(&mut self, width: f32, height: f32) -> bool {
        if (self.viewport.0 - width).abs() < 0.5 && (self.viewport.1 - height).abs() < 0.5 {
            return false;
        }
        self.viewport = (width, height);
        self.restyle();
        true
    }

    /// `<title>` text, whitespace-collapsed.
    pub fn title(&self) -> Option<String> {
        let t = self.doc.find_element("title")?;
        let s = self
            .doc
            .text_content(t)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        (!s.is_empty()).then_some(s)
    }

    pub fn color_scheme(&self) -> ColorScheme {
        self.styled.color_scheme
    }

    /// Canvas background propagated from the root element, else `<body>` (CSS Backgrounds §2.11.2).
    pub fn canvas_background(&self) -> Option<Color> {
        let html = element_child(&self.styled.root, "html")?;
        if !html.style.background.is_transparent() {
            return Some(html.style.background);
        }
        let body = element_child(html, "body")?;
        (!body.style.background.is_transparent()).then_some(body.style.background)
    }

    /// Raw `href` of the hyperlink element `link`.
    pub fn href(&self, link: NodeId) -> Option<&str> {
        self.doc.attr(link, "href")
    }

    /// `href` of the link at document point (`x`, `y`), if any: that of the element
    /// there or its nearest ancestor with one.
    pub fn link_at(&self, list: &DisplayList, x: f32, y: f32, view: &View<'_>) -> Option<&str> {
        let mut at = self.element_at(list, x, y, view);
        while let Some(el) = at {
            if matches!(self.doc.local_name(el), Some("a" | "area"))
                && let Some(href) = self.href(el)
            {
                return Some(href);
            }
            at = self.doc.parent_element(el);
        }
        None
    }

    fn layout_boxes(&self, viewport_width: f32, measurer: &dyn TextMeasurer) -> (LayoutBox, Boxes) {
        let env = LayoutEnv {
            viewport: (viewport_width, self.viewport.1),
            measurer,
            images: &PageImages(self),
        };
        let root = sinter_layout::layout_with(&self.styled.root, &env);
        let boxes = Arc::new(element_boxes(&root, &self.doc));
        (root, boxes)
    }

    /// Lays out and paints at `viewport_width` CSS px.
    pub fn layout(&self, viewport_width: f32, measurer: &dyn TextMeasurer) -> DisplayList {
        let (root, boxes) = self.layout_boxes(viewport_width, measurer);
        let background = |i: u32| {
            let bg = self.styled.backgrounds.get(i as usize)?.clone();
            let image = match &bg.image {
                BgImage::Url(u) => self.ready_image(&ImageKey::plain(self.absolute_url(u)?)),
                BgImage::Linear { .. } => None,
            };
            Some((bg, image))
        };
        let mut list = build_display_list_full(
            &root,
            &Resources {
                image: &|n| self.image_for(n),
                video: &|n| self.is_media(n).then(|| self.poster(n)),
                canvas: &|n| self.is_canvas(n),
                background: &background,
            },
        );
        list.boxes = boxes;
        list
    }
}

fn union(out: &mut HashMap<NodeId, [f32; 4]>, node: NodeId, r: &sinter_layout::Rect) {
    let add = [r.x, r.y, r.width, r.height];
    out.entry(node)
        .and_modify(|[x, y, w, h]| {
            let (x2, y2) = (
                (*x + *w).max(add[0] + add[2]),
                (*y + *h).max(add[1] + add[3]),
            );
            *x = x.min(add[0]);
            *y = y.min(add[1]);
            *w = x2 - *x;
            *h = y2 - *y;
        })
        .or_insert(add);
}

/// Border boxes per element: block and image boxes directly, inline elements as
/// the union of their text runs.
fn element_boxes(root: &LayoutBox, doc: &Document) -> HashMap<NodeId, [f32; 4]> {
    fn blocks(b: &LayoutBox, out: &mut HashMap<NodeId, [f32; 4]>) {
        match &b.kind {
            BoxKind::Block { node: Some(n), .. } | BoxKind::Image { node: n, .. } => {
                union(out, *n, &b.rect);
            }
            _ => {}
        }
        for c in &b.children {
            blocks(c, out);
        }
    }
    fn runs(
        b: &LayoutBox,
        doc: &Document,
        has_block: &dyn Fn(NodeId) -> bool,
        out: &mut HashMap<NodeId, [f32; 4]>,
    ) {
        if let BoxKind::Text { node: Some(n), .. } = &b.kind
            && !doc.is_element(*n)
        {
            let mut cur = doc.parent_element(*n);
            while let Some(e) = cur {
                if has_block(e) {
                    break;
                }
                union(out, e, &b.rect);
                cur = doc.parent_element(e);
            }
        }
        for c in &b.children {
            runs(c, doc, has_block, out);
        }
    }
    let mut block_boxes = HashMap::new();
    blocks(root, &mut block_boxes);
    let mut inline = HashMap::new();
    runs(root, doc, &|n| block_boxes.contains_key(&n), &mut inline);
    block_boxes.extend(inline);
    block_boxes
}

fn element_child<'a>(n: &'a StyledNode, tag: &str) -> Option<&'a StyledNode> {
    n.children
        .iter()
        .find(|c| matches!(&c.kind, StyledKind::Element(t) if t == tag))
}

/// Full pipeline: parse → style → layout → display list.
pub fn render_html(html: &str, viewport_width: f32, measurer: &dyn TextMeasurer) -> DisplayList {
    Page::new(html).layout(viewport_width, measurer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello_world_pipeline() {
        let list = render_html("<h1>Hello, sinter!</h1>", 800.0, &ApproxMeasurer);
        let painted = |i: &&DisplayItem| !matches!(i, DisplayItem::Hit { .. });
        let painted: Vec<_> = list.items.iter().filter(painted).collect();
        assert_eq!(painted.len(), 1);
        let DisplayItem::Text {
            text, font, color, ..
        } = painted[0]
        else {
            panic!()
        };
        assert_eq!(text, "Hello, sinter!");
        assert_eq!((font.size, font.weight), (32.0, 700));
        assert_eq!(*color, Color::CanvasText);
    }

    #[test]
    fn backgrounds_borders_and_canvas() {
        let page = Page::new(
            "<title> My  page </title><style>body{background:#eee} div{border:1px solid red;background:white}</style><div>x</div>",
        );
        assert_eq!(page.title().as_deref(), Some("My page"));
        assert_eq!(
            page.canvas_background(),
            Some(Color::Rgba {
                r: 0xee,
                g: 0xee,
                b: 0xee,
                a: 255
            })
        );
        let list = page.layout(800.0, &ApproxMeasurer);
        let rects = list
            .items
            .iter()
            .filter(|i| matches!(i, DisplayItem::Rect { .. }))
            .count();
        assert_eq!(rects, 2 + 4); // body bg, div bg, 4 border sides
        assert!(list.height > 0.0);
    }

    #[test]
    fn external_stylesheets_apply_in_document_order() {
        let html = "<link rel=stylesheet href=a.css><link rel=stylesheet media=print href=p.css>\
                    <style>p{color:red}</style><link rel='Stylesheet' href=b.css><p>x</p>";
        let mut page = Page::new(html);
        let links = page.stylesheet_links();
        assert_eq!(
            links.iter().map(|(_, h)| h.as_str()).collect::<Vec<_>>(),
            ["a.css", "b.css"]
        );
        let text_color = |p: &Page| {
            let list = p.layout(400.0, &ApproxMeasurer);
            list.items.iter().find_map(|i| match i {
                DisplayItem::Text { color, .. } => Some(*color),
                _ => None,
            })
        };
        let sheets = links.iter().map(|(id, h)| {
            (
                *id,
                if h == "a.css" {
                    "p{color:blue}"
                } else {
                    "p{color:lime}"
                }
                .to_owned(),
            )
        });
        page.set_stylesheets(sheets.collect());
        assert_eq!(
            text_color(&page),
            Some(Color::Rgba {
                r: 0,
                g: 255,
                b: 0,
                a: 255
            }),
            "b.css comes after <style>"
        );
    }

    #[test]
    fn scripts_dom_changes_and_hit_testing() {
        let mut page = Page::new(
            "<p id=t>hello</p><script>a()</script><script src=x.js></script>\
             <script type=module>m()</script><script type=text/plain>no</script>\
             <script nomodule>legacy()</script>",
        );
        let scripts = page.scripts();
        assert_eq!(scripts.len(), 3, "nomodule and text/plain are skipped");
        assert_eq!(scripts[0].text, "a()");
        assert_eq!(scripts[1].src.as_deref(), Some("x.js"));
        assert!(!scripts[1].module && scripts[2].module);
        assert_eq!(scripts[2].text, "m()");

        let list = page.layout(400.0, &ApproxMeasurer);
        let rect = list.items.iter().find_map(|i| match i {
            DisplayItem::Text { rect, .. } => Some(*rect),
            _ => None,
        });
        let r = rect.unwrap();
        let p = page.document().element_by_id("t");
        assert_eq!(
            page.element_at(&list, r.x + 1.0, r.y + 1.0, &View::default()),
            p
        );
        assert_eq!(
            page.element_at(&list, 399.0, 300.0, &View::default()),
            page.document().find_element("body")
        );

        assert!(!page.refresh());
        let p = p.unwrap();
        page.document_mut().set_text_content(p, "changed");
        assert!(page.refresh());
        let list = page.layout(400.0, &ApproxMeasurer);
        assert!(
            list.items
                .iter()
                .any(|i| matches!(i, DisplayItem::Text { text, .. } if text == "changed"))
        );
    }

    #[test]
    fn hover_restyles_only_when_a_rule_changes() {
        let mut page = Page::new(
            "<style>a:hover{color:rgb(255,0,0)}</style><p>go <a href=/n>next</a> <b>x</b></p>",
        );
        assert!(page.has_state_rules());
        let a = page.document().find_element("a").unwrap();
        let b = page.document().find_element("b").unwrap();
        let color_of = |page: &Page, word: &str| {
            page.layout(800.0, &ApproxMeasurer)
                .items
                .iter()
                .find_map(|i| match i {
                    DisplayItem::Text { text, color, .. } if text == word => Some(*color),
                    _ => None,
                })
                .expect("text run")
        };
        let before = color_of(&page, "next");
        let hover = |n| ElementState {
            hover: Some(n),
            ..ElementState::default()
        };
        assert!(page.set_interaction(hover(a)));
        assert_ne!(color_of(&page, "next"), before);
        assert!(!page.set_interaction(hover(a)), "same state");
        assert!(page.set_interaction(hover(b)), "left the link");
        assert_eq!(color_of(&page, "next"), before);
        assert!(
            !page.set_interaction(ElementState::default()),
            "b has no rule"
        );

        let mut plain = Page::new("<p><a href=/n>next</a></p>");
        assert!(
            !plain.has_state_rules() || {
                // The UA sheet may style states; hovering a link alone must not restyle.
                let a = plain.document().find_element("a").unwrap();
                !plain.set_interaction(hover(a))
            }
        );
    }

    #[test]
    fn link_hit_testing() {
        let page = Page::new("<p>go <a href=\"/next\">next page</a> now</p>");
        let list = page.layout(800.0, &ApproxMeasurer);
        let link = list.items.iter().find_map(|i| match i {
            DisplayItem::Text {
                rect,
                link: Some(_),
                text,
                ..
            } => Some((rect, text.clone())),
            _ => None,
        });
        let (r, text) = link.expect("a link run");
        assert_eq!(text, "next page");
        assert_eq!(
            page.link_at(&list, r.x + 1.0, r.y + 1.0, &View::default()),
            Some("/next")
        );
        assert_eq!(page.link_at(&list, 9.0, r.y + 1.0, &View::default()), None);
    }

    fn canvas_rect(page: &Page) -> Option<Rect> {
        let list = page.layout(800.0, &ApproxMeasurer);
        assert!(
            !(list.items.iter()).any(|i| matches!(i, DisplayItem::Text { .. })),
            "fallback content is not shown"
        );
        list.items.iter().find_map(|i| match i {
            DisplayItem::Canvas { rect, .. } => Some(*rect),
            _ => None,
        })
    }

    #[test]
    fn canvas_boxes_have_the_size_of_the_bitmap_or_of_css() {
        let size = |attrs: &str| {
            let html = format!("<body style='margin:0'><canvas {attrs}>old browser</canvas>");
            let r = canvas_rect(&Page::new(&html))?;
            Some((r.width, r.height))
        };
        assert_eq!(size(""), Some((300.0, 150.0)));
        assert_eq!(size("width=40 height=20"), Some((40.0, 20.0)));
        // The attributes are the natural size, not a style: the ratio holds.
        assert_eq!(
            size("width=600 height=300 style='width:300px'"),
            Some((300.0, 150.0))
        );
        assert_eq!(
            size("width=600 height=300 style='width:100px;height:90px'"),
            Some((100.0, 90.0))
        );
        assert_eq!(
            size("width=1600 height=800 style='max-width:100%'"),
            Some((800.0, 400.0))
        );
        assert_eq!(size("width=0 height=20").map(|s| s.0), Some(0.0));
        assert_eq!(size("style='display:none'"), None);
    }

    #[test]
    fn only_canvases_in_view_ask_for_a_repaint() {
        let page = Page::new(
            "<body style='margin:0'><canvas id=a style='display:block'></canvas>\
             <div style='height:2000px'></div><canvas id=b style='display:block'></canvas>",
        );
        let list = page.layout(800.0, &ApproxMeasurer);
        let id = |s| page.document().element_by_id(s).unwrap();
        let view = |scroll_y| View {
            scroll_y,
            height: 600.0,
            scrolls: None,
        };
        assert!(list.shows_canvas(&[id("a")], &view(0.0)));
        assert!(!list.shows_canvas(&[id("b")], &view(0.0)));
        assert!(!list.shows_canvas(&[id("a")], &view(1700.0)));
        assert!(list.shows_canvas(&[id("a"), id("b")], &view(1700.0)));
        assert!(!list.shows_canvas(&[], &view(0.0)));
    }

    #[test]
    fn pictures_for_scripts_know_who_may_read_them() {
        let mut page = Page::new("<img src=a.png><img src=a.png crossorigin>");
        page.set_base_url("https://example.org/");
        let reqs = page.take_image_requests();
        assert_eq!(reqs.len(), 2, "one with CORS, one without");
        let state = |p: &Page, cors| match p.script_image("a.png", cors) {
            ScriptImage::Broken => "broken",
            ScriptImage::Loading => "loading",
            ScriptImage::Ready { clean: true, .. } => "clean",
            ScriptImage::Ready { clean: false, .. } => "tainted",
        };
        assert_eq!(state(&page, CrossOrigin::None), "loading");
        assert!(page.awaits_image(&reqs[0]));
        let img = Arc::new(DecodedImage {
            width: 1,
            height: 1,
            pixels: vec![0; 4],
            density: 1,
        });
        page.set_image(&reqs[0], Some(img.clone()), false);
        assert!(!page.awaits_image(&reqs[0]));
        page.set_image(&reqs[1], Some(img), true);
        assert_eq!(state(&page, CrossOrigin::None), "tainted");
        assert_eq!(state(&page, CrossOrigin::Anonymous), "clean");
        page.set_image(&reqs[1], None, false);
        assert_eq!(state(&page, CrossOrigin::Anonymous), "broken");
        assert!(matches!(
            page.script_image("file:///C:/a.png", CrossOrigin::None),
            ScriptImage::Broken
        ));
    }

    #[test]
    fn images_load_and_paint() {
        let mut page = Page::new(
            "<body style='margin:0'><img src='a.png'><img srcset='b.png 2x, c.png 3x'><img src='a.png'>",
        );
        page.set_base_url("https://example.org/dir/page.html");
        let reqs = page.take_image_requests();
        assert_eq!(
            reqs,
            [
                ImageKey::plain("https://example.org/dir/a.png"),
                ImageKey::plain("https://example.org/dir/b.png"),
            ]
        );
        assert!(page.take_image_requests().is_empty(), "requested only once");
        assert!(
            !page
                .layout(800.0, &ApproxMeasurer)
                .items
                .iter()
                .any(|i| matches!(i, DisplayItem::Image { .. }))
        );
        let img = Arc::new(DecodedImage {
            width: 4,
            height: 2,
            pixels: vec![0; 32],
            density: 1,
        });
        assert!(page.set_image(&reqs[0], Some(img), true));
        assert!(!page.set_image(&reqs[1], None, false));
        let list = page.layout(800.0, &ApproxMeasurer);
        let rects: Vec<Rect> = list
            .items
            .iter()
            .filter_map(|i| match i {
                DisplayItem::Image { rect, .. } => Some(*rect),
                _ => None,
            })
            .collect();
        assert_eq!(rects.len(), 2, "both <img src=a.png> paint");
        assert_eq!((rects[0].width, rects[0].height), (4.0, 2.0));
    }

    #[test]
    fn rounded_boxes_paint_one_border_and_keep_children() {
        let page = Page::new(
            "<body style='margin:0'><div style='border:2px solid red;border-radius:50%;width:40px;height:20px;background:blue'><p style='margin:0'>x</p></div></body>",
        );
        let list = page.layout(800.0, &ApproxMeasurer);
        let radius = list.items.iter().find_map(|i| match i {
            DisplayItem::Rect { radius, color, .. }
                if *color != Color::TRANSPARENT && *radius > 0.0 =>
            {
                Some(*radius)
            }
            _ => None,
        });
        assert_eq!(
            radius,
            Some(12.0),
            "50% of the 24px border-box side, capped at half"
        );
        assert_eq!(
            list.items
                .iter()
                .filter(|i| matches!(i, DisplayItem::Border { .. }))
                .count(),
            1
        );
        assert!(
            list.items
                .iter()
                .any(|i| matches!(i, DisplayItem::Text { .. })),
            "children still paint"
        );
    }

    #[test]
    fn fixed_sticky_and_scrolling_boxes_move_with_the_view() {
        let page = Page::new(
            "<body style='margin:0'>\
             <div id=f style='position:fixed;top:0;height:10px;background:red'></div>\
             <div style='height:300px'><div id=s style='position:sticky;top:5px;height:20px;background:blue'></div></div>\
             <div id=box style='overflow:auto;height:50px'><div style='height:200px;background:green'></div></div>\
             <div style='height:2000px'></div></body>",
        );
        let list = page.layout(400.0, &ApproxMeasurer);
        let rect_of = |id: &str| {
            let n = page.document().element_by_id(id).expect("id");
            list.items
                .iter()
                .position(|i| matches!(i, DisplayItem::Rect { node: Some(m), .. } if *m == n))
                .expect("rect")
        };
        let (f, s) = (rect_of("f"), rect_of("s"));
        let scrolls = HashMap::new();
        let view = View {
            scroll_y: 100.0,
            height: 600.0,
            scrolls: Some(&scrolls),
        };
        let dys = list.offsets(&view);
        assert_eq!(dys[f], 100.0, "fixed follows the scroll position");
        assert_eq!(dys[s], 105.0, "sticky stays 5px below the viewport top");
        let far = View {
            scroll_y: 1000.0,
            ..view
        };
        assert_eq!(
            list.offsets(&far)[s],
            280.0,
            "sticky stops at its container's end"
        );
        // The scroll container under a point inside it, scrolled by the wheel.
        let b = page.document().element_by_id("box").expect("box");
        let hits = list.scrollers_at(10.0, 310.0, &view);
        assert_eq!(hits, vec![(b, 0.0, 150.0)]);
        let mut moved = scrolls.clone();
        moved.insert(b, 400.0);
        let view = View {
            scrolls: Some(&moved),
            ..view
        };
        assert_eq!(list.scrollers_at(10.0, 310.0, &view)[0].1, 150.0, "clamped");
    }

    #[test]
    fn opacity_groups_a_box_with_its_content() {
        let page = Page::new(
            "<body style='margin:0'><div style='opacity:0'><p style='margin:0'>x</p></div>\
             <p style='opacity:1'>y</p></body>",
        );
        let list = page.layout(800.0, &ApproxMeasurer);
        let at = |f: &dyn Fn(&DisplayItem) -> bool| list.items.iter().position(f).expect("item");
        let push = at(&|i| matches!(i, DisplayItem::PushOpacity { opacity } if *opacity == 0.0));
        let text = at(&|i| matches!(i, DisplayItem::Text { text, .. } if text == "x"));
        let pop = at(&|i| matches!(i, DisplayItem::PopOpacity));
        assert!(push < text && text < pop);
        let groups = list
            .items
            .iter()
            .filter(|i| matches!(i, DisplayItem::PushOpacity { .. }));
        assert_eq!(groups.count(), 1);
        let hits = list.hittable(2.0, 5.0, &View::default());
        assert!(
            hits.iter()
                .any(|(.., i)| matches!(i, DisplayItem::Text { .. })),
            "transparent content is still clickable"
        );
    }

    #[test]
    fn positioned_layers_paint_by_z_index_and_clips_wrap_content() {
        let page = Page::new(
            "<body style='margin:0'>\
             <div style='position:relative;z-index:2;background:red;height:10px'></div>\
             <div style='position:absolute;z-index:-1;background:blue;height:10px'></div>\
             <div style='position:relative;background:lime;height:10px'></div>\
             <div style='background:yellow;height:10px'></div>\
             <div style='overflow:hidden;height:5px'><p style='margin:0'>x</p></div></body>",
        );
        let list = page.layout(800.0, &ApproxMeasurer);
        let order: Vec<Color> = list
            .items
            .iter()
            .filter_map(|i| match i {
                DisplayItem::Rect { color, .. } if *color != Color::TRANSPARENT => Some(*color),
                _ => None,
            })
            .collect();
        let named = |c: &str| {
            sinter_style::values::parse_color(&sinter_style::css::Value::Ident(c.into()))
                .expect("color")
        };
        assert_eq!(
            order,
            ["blue", "yellow", "lime", "red"].map(named).to_vec(),
            "negative z, in-flow, z auto, positive z"
        );
        let clip = list
            .items
            .iter()
            .position(|i| matches!(i, DisplayItem::PushClip { .. }))
            .expect("clip");
        let clipped = list.items[clip + 1..]
            .iter()
            .take_while(|i| !matches!(i, DisplayItem::PopClip));
        let texts = clipped.filter(|i| matches!(i, DisplayItem::Text { .. }));
        assert_eq!(texts.count(), 1);
        // Text outside the 5px clip is not hit.
        assert!(
            list.hittable(1.0, 47.0, &View::default())
                .iter()
                .all(|(_, _, i)| !matches!(i, DisplayItem::Text { .. }))
        );
    }

    #[test]
    fn the_pointer_hits_boxes_that_paint_nothing() {
        let page = Page::new(
            "<style>body { margin: 0 } div, a { display: block; position: relative; height: 20px }
             .over { position: absolute; inset: 0 }</style>
             <a id=icon href=/search><span id=glyph class=over></span></a>
             <div><input id=check type=checkbox class=over style='opacity: 0'></div>
             <a id=below href=/below>text<i class=over style='pointer-events: none'></i></a>
             <a id=seen href=/seen>text<i class=over style='visibility: hidden'></i></a>
             <div style='pointer-events: none'><b id=back class=over style='pointer-events: auto'></b></div>
             <a href=/covered>text<b id=cover class=over></b></a>",
        );
        let list = page.layout(400.0, &ApproxMeasurer);
        let at = |line: f32| {
            let y = line * 20.0 + 10.0;
            let el = page.element_at(&list, 5.0, y, &View::default());
            (
                el.and_then(|e| page.document().attr(e, "id")),
                page.link_at(&list, 5.0, y, &View::default()),
            )
        };
        assert_eq!(at(0.0), (Some("glyph"), Some("/search")));
        assert_eq!(at(1.0), (Some("check"), None));
        assert_eq!(at(2.0), (Some("below"), Some("/below")));
        assert_eq!(at(3.0), (Some("seen"), Some("/seen")));
        assert_eq!(at(4.0), (Some("back"), None));
        assert_eq!(at(5.0), (Some("cover"), Some("/covered")));
    }

    #[test]
    fn changes_that_cannot_show_do_not_restyle() {
        let mut page = Page::new(
            "<style>.off { display: none } p[data-on] { color: red }</style>
             <p id=shown>a</p><div id=root class=off><p id=below>b</p></div>
             <select id=list><option id=opt>c</option></select>",
        );
        page.set_viewport(500.0, 500.0);
        page.refresh();
        let id = |page: &Page, id: &str| page.document().element_by_id(id).unwrap();
        let (shown, root, below, opt) = (
            id(&page, "shown"),
            id(&page, "root"),
            id(&page, "below"),
            id(&page, "opt"),
        );
        let mut changes = |f: &dyn Fn(&mut Document)| {
            f(page.document_mut());
            page.refresh()
        };
        // Below or on a hidden element, detached, or not looked at by any rule.
        assert!(!changes(&|d| d.set_attr(below, "class", "x")));
        assert!(!changes(&|d| d.set_text_content(below, "new")));
        assert!(!changes(&|d| d.set_attr(root, "style", "opacity: 0.5")));
        assert!(!changes(&|d| d.set_attr(shown, "data-other", "1")));
        assert!(!changes(&|d| {
            let e = d.create_element("p");
            d.set_attr(e, "class", "x");
        }));
        assert!(!changes(&|d| {
            let c = d.create_comment("x");
            d.append_child(shown, c).unwrap();
        }));
        // These do show, or may.
        assert!(changes(&|d| d.set_attr(shown, "data-on", "1")));
        assert!(changes(&|d| d.set_attr(shown, "style", "opacity: 0.5")));
        assert!(changes(&|d| d.set_text_content(opt, "new")));
        assert!(changes(&|d| d.set_attr(root, "style", "display: block")));
        assert!(changes(&|d| d.set_text_content(below, "newer")));
        assert!(changes(&|d| d.set_attr(root, "style", "")));
        assert!(!changes(&|d| d.set_text_content(below, "hidden again")));
        // A sheet works although it is not rendered; its rules now look through `:has()`.
        assert!(changes(&|d| {
            let style = d.create_element("style");
            d.set_text_content(style, "body:has([lang]) { color: red }");
            d.append_child(root, style).unwrap();
        }));
        assert!(changes(&|d| d.set_attr(below, "lang", "en")));
        assert!(!changes(&|d| d.set_attr(below, "class", "y")));
    }
}
