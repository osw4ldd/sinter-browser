//! Layout for sinter.
//!
//! WebKit counterpart: `Source/WebCore/layout` (LFC: `BlockFormattingContext`,
//! `InlineFormattingContext`, `LineBuilder`, `FloatingContext`) and legacy
//! `RenderBlockFlow`, `RenderFlexibleBox`, `RenderGrid`, `RenderReplaced`.
//!
//! Scope: box tree with anonymous block wrappers; block formatting context (widths,
//! `auto` margins, `box-sizing`, min/max sizes, margin collapsing, floats with
//! `clear`, block formatting context roots containing floats); inline formatting
//! context (whitespace processing, greedy line breaking around floats, baseline
//! alignment, `text-align`, atomic inline boxes for `inline-block` and images);
//! flexbox and grid through `taffy`; `position: relative | absolute | fixed`
//! (sticky lays out as relative); replaced images sized from the embedder's
//! natural sizes; list markers.
//! Text metrics come from a [`TextMeasurer`] supplied by the embedder.
#![forbid(unsafe_code)]

mod taffy_bridge;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use sinter_dom::NodeId;
use sinter_style::grid_areas::Areas;
use sinter_style::{
    BOTTOM, BoxProps, BoxSizing, Clear, Color, ComputedStyle, Float, FontFamily, LEFT, Length,
    Position, RIGHT, Sides, StyledKind, StyledNode, TOP, TextAlign, WhiteSpace,
};
use taffy::prelude::{AvailableSpace, Size, TaffyTree};

/// Axis-aligned rectangle in CSS px.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }
}

/// Font request handed to the measurer and later to the painter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FontSpec {
    pub size: f32,
    pub weight: u16,
    pub italic: bool,
    pub family: FontFamily,
}

impl FontSpec {
    pub fn of(s: &ComputedStyle) -> Self {
        FontSpec {
            size: s.font_size,
            weight: s.font_weight,
            italic: s.italic,
            family: s.font_family,
        }
    }
}

/// Platform text measurement. Returns the advance width in CSS px.
pub trait TextMeasurer {
    fn measure(&self, text: &str, font: FontSpec) -> f32;
}

/// Font-independent fallback measurer (average advance ≈ 0.5em).
#[derive(Debug, Clone, Copy, Default)]
pub struct ApproxMeasurer;

impl TextMeasurer for ApproxMeasurer {
    fn measure(&self, text: &str, font: FontSpec) -> f32 {
        text.chars().count() as f32 * font.size * 0.5
    }
}

/// Natural sizes of replaced elements (`<img>`), supplied by the embedder.
pub trait ImageSizes {
    /// Natural size in CSS px, or `None` while unknown (loading or failed).
    fn natural_size(&self, node: NodeId) -> Option<(f32, f32)>;
}

/// No images loaded.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoImages;

impl ImageSizes for NoImages {
    fn natural_size(&self, _: NodeId) -> Option<(f32, f32)> {
        None
    }
}

/// Everything layout needs from the embedder.
pub struct LayoutEnv<'a> {
    /// Viewport (initial containing block) size in CSS px.
    pub viewport: (f32, f32),
    pub measurer: &'a dyn TextMeasurer,
    pub images: &'a dyn ImageSizes,
}

impl std::fmt::Debug for LayoutEnv<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LayoutEnv")
            .field("viewport", &self.viewport)
            .finish_non_exhaustive()
    }
}

/// What a layout box paints.
#[derive(Debug, Clone, PartialEq)]
pub enum BoxKind {
    Block {
        background: Color,
        border_width: Sides<f32>,
        border_color: Sides<Color>,
        /// Corner radius in px (0 = square).
        radius: f32,
        /// `overflow` other than `visible`: descendants are clipped to the padding box.
        clip: bool,
        /// Background image (index into `StyledDocument::backgrounds`).
        background_image: Option<u32>,
        /// Positioned box: painted in its own layer at this `z-index` (`auto` = 0).
        layer: Option<i32>,
        /// How the box moves when the document scrolls.
        anchor: Anchor,
        /// `overflow: auto | scroll`: the clipped content scrolls vertically.
        scroller: bool,
        /// `opacity` of the box and everything in it.
        opacity: f32,
        /// Whether the pointer can hit the box itself.
        hit: bool,
        /// Generating element (`None` for anonymous boxes).
        node: Option<NodeId>,
    },
    Text {
        text: String,
        font: FontSpec,
        color: Color,
        underline: bool,
        link: Option<NodeId>,
        /// Text node (or list item, for markers) the run comes from.
        node: Option<NodeId>,
        /// Whether the pointer can hit the run.
        hit: bool,
    },
    /// Content box of a replaced image element.
    Image {
        node: NodeId,
        /// Whether the pointer can hit the image.
        hit: bool,
    },
}

/// How a box follows scrolling (CSS Positioned Layout 3 §2).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Anchor {
    /// Scrolls with the document.
    Flow,
    /// `position: fixed`: laid out against the viewport at scroll 0 and
    /// stays there.
    Viewport,
    /// `position: sticky`: shifted to keep `top` / `bottom` px inside the
    /// viewport while its containing block is visible.
    Sticky {
        top: Option<f32>,
        bottom: Option<f32>,
    },
}

/// A laid-out box (border box in absolute CSS px).
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutBox {
    pub rect: Rect,
    pub kind: BoxKind,
    pub children: Vec<LayoutBox>,
}

/// Whether the pointer can hit boxes of this style; transparent ones count.
fn can_hit(s: &ComputedStyle) -> bool {
    s.visible && s.pointer_events
}

fn translate(b: &mut LayoutBox, dx: f32, dy: f32) {
    b.rect.x += dx;
    b.rect.y += dy;
    for c in &mut b.children {
        translate(c, dx, dy);
    }
}

// ---------------------------------------------------------------------------
// Box tree
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum InlineItem<'s> {
    Text(&'s str, &'s ComputedStyle, NodeId),
    Break,
    /// Start/end of an inline element with a background, padding or border.
    Open(&'s ComputedStyle, NodeId),
    Close(&'s ComputedStyle),
    /// Atomic inline-level box: `inline-block`/`inline-flex`/`inline-grid` or an image.
    Atomic(Rc<BlockNode<'s>>),
}

/// Inline elements only get their own box when something about it is painted.
fn decorated(s: &ComputedStyle) -> bool {
    !s.background.is_transparent()
        || s.border_width.iter().any(|w| *w > 0.0)
        || s.padding
            .iter()
            .any(|p| !matches!(p, Length::Px(0.0) | Length::Auto))
}

#[derive(Debug)]
enum Content<'s> {
    Blocks(Vec<BlockNode<'s>>),
    Inline(Vec<InlineItem<'s>>),
    /// Replaced element (image).
    Replaced(NodeId),
}

#[derive(Debug)]
struct BlockNode<'s> {
    style: ComputedStyle,
    /// Document node or root element: their margins never collapse with children.
    is_root: bool,
    /// The document node: containing block of `position: fixed` boxes.
    is_document: bool,
    node: Option<NodeId>,
    marker: Option<&'s str>,
    content: Content<'s>,
}

impl BlockNode<'_> {
    fn boxes(&self) -> &BoxProps {
        &self.style.boxes
    }

    /// Takes part in normal block flow (not floated, not absolutely positioned).
    fn in_flow(&self) -> bool {
        !self.boxes().is_out_of_flow() && self.boxes().float == Float::None
    }

    fn is_container(&self) -> bool {
        self.style.display.is_flex() || self.style.display.is_grid()
    }

    /// Block container whose children are laid out in normal flow.
    fn is_flow_container(&self) -> bool {
        !self.is_container() && !self.style.boxes.overflow_clip
    }

    fn key(&self) -> usize {
        std::ptr::from_ref(self) as usize
    }
}

enum Entry<'s> {
    Block(Box<BlockNode<'s>>),
    Inline(InlineItem<'s>),
}

/// Replaced content: `<img>`, inline `<svg>`, `<canvas>`, `<video>` and the controls of
/// `<audio>`.
fn is_image(c: &StyledNode) -> bool {
    matches!(&c.kind, StyledKind::Element(t)
        if matches!(&**t, "img" | "svg" | "canvas" | "video" | "audio"))
}

fn collect<'s>(children: &'s [StyledNode], out: &mut Vec<Entry<'s>>, depth: usize) {
    for c in children {
        match &c.kind {
            StyledKind::Text(t) => out.push(Entry::Inline(InlineItem::Text(t, &c.style, c.node))),
            StyledKind::Element(tag) if tag == "br" => out.push(Entry::Inline(InlineItem::Break)),
            // `display: contents` (and table rows): children replace the element's box.
            StyledKind::Element(_) if c.style.display == sinter_style::Display::Contents => {
                collect(&c.children, out, depth)
            }
            StyledKind::Element(_) if c.style.display.is_block_level() => {
                out.push(Entry::Block(Box::new(build(c, depth))))
            }
            StyledKind::Element(_) if c.style.display.is_atomic_inline() || is_image(c) => {
                out.push(Entry::Inline(InlineItem::Atomic(Rc::new(build(c, depth)))))
            }
            // Inline element: its content joins the parent's inline flow (block-in-inline splits it).
            StyledKind::Element(_) if decorated(&c.style) => {
                out.push(Entry::Inline(InlineItem::Open(&c.style, c.node)));
                collect(&c.children, out, depth);
                out.push(Entry::Inline(InlineItem::Close(&c.style)));
            }
            StyledKind::Element(_) => collect(&c.children, out, depth),
        }
    }
}

fn is_collapsible_whitespace(items: &[InlineItem<'_>]) -> bool {
    items.iter().all(|i| match i {
        InlineItem::Text(t, s, _) => {
            s.white_space != WhiteSpace::Pre && t.chars().all(|c| c.is_ascii_whitespace())
        }
        InlineItem::Break | InlineItem::Open(..) | InlineItem::Close(_) | InlineItem::Atomic(_) => {
            false
        }
    })
}

fn anonymous_style(parent: &ComputedStyle) -> ComputedStyle {
    ComputedStyle {
        display: sinter_style::Display::Block,
        background: Color::TRANSPARENT,
        margin: [Length::Px(0.0); 4],
        padding: [Length::Px(0.0); 4],
        border_width: [0.0; 4],
        width: Length::Auto,
        height: Length::Auto,
        max_width: None,
        boxes: BoxProps::INITIAL,
        ..*parent
    }
}

fn build(n: &StyledNode, depth: usize) -> BlockNode<'_> {
    let base = BlockNode {
        style: n.style,
        is_root: depth <= 1,
        is_document: depth == 0,
        node: Some(n.node),
        marker: n.marker.as_deref(),
        content: Content::Replaced(n.node),
    };
    if is_image(n) {
        return base;
    }
    let mut entries = Vec::new();
    collect(&n.children, &mut entries, depth + 1);
    let container = n.style.display.is_flex() || n.style.display.is_grid();
    let has_blocks = container || entries.iter().any(|e| matches!(e, Entry::Block(_)));
    let content = if !has_blocks {
        Content::Inline(
            entries
                .into_iter()
                .filter_map(|e| match e {
                    Entry::Inline(i) => Some(i),
                    Entry::Block(_) => None,
                })
                .collect(),
        )
    } else {
        let mut blocks = Vec::new();
        let mut run: Vec<InlineItem<'_>> = Vec::new();
        fn flush<'s>(
            run: &mut Vec<InlineItem<'s>>,
            blocks: &mut Vec<BlockNode<'s>>,
            parent: &ComputedStyle,
        ) {
            if !run.is_empty() && !is_collapsible_whitespace(run) {
                blocks.push(BlockNode {
                    style: anonymous_style(parent),
                    is_root: false,
                    is_document: false,
                    node: None,
                    marker: None,
                    content: Content::Inline(std::mem::take(run)),
                });
            }
            run.clear();
        }
        for e in entries {
            match e {
                Entry::Inline(i) => run.push(i),
                Entry::Block(b) => {
                    flush(&mut run, &mut blocks, &n.style);
                    blocks.push(*b);
                }
            }
        }
        flush(&mut run, &mut blocks, &n.style);
        Content::Blocks(blocks)
    };
    BlockNode { content, ..base }
}

// ---------------------------------------------------------------------------
// Box model helpers
// ---------------------------------------------------------------------------

struct Horizontal {
    x: f32,
    content_w: f32,
    border: Sides<f32>,
    padding: Sides<f32>,
}

fn frame_of(s: &ComputedStyle, basis: f32) -> (Sides<f32>, Sides<f32>) {
    (
        s.border_width,
        s.padding.map(|p| p.resolve(basis).unwrap_or(0.0)),
    )
}

fn h_frame(s: &ComputedStyle, basis: f32) -> f32 {
    let (b, p) = frame_of(s, basis);
    b[LEFT] + b[RIGHT] + p[LEFT] + p[RIGHT]
}

fn v_frame(s: &ComputedStyle, basis: f32) -> f32 {
    let (b, p) = frame_of(s, basis);
    b[TOP] + b[BOTTOM] + p[TOP] + p[BOTTOM]
}

fn border_box(s: &ComputedStyle) -> bool {
    s.boxes.box_sizing == BoxSizing::BorderBox
}

/// Converts a specified width/height to a content-box size.
fn to_content(s: &ComputedStyle, v: f32, frame: f32) -> f32 {
    if border_box(s) {
        (v - frame).max(0.0)
    } else {
        v
    }
}

/// Clamps a content width by `min-width` / `max-width`.
fn clamp_width(s: &ComputedStyle, w: f32, cb_w: f32, frame: f32) -> f32 {
    let mut w = w;
    if let Some(max) = s.max_width.and_then(|m| m.resolve(cb_w)) {
        w = w.min(to_content(s, max, frame));
    }
    if let Some(min) = s.boxes.min_width.resolve(cb_w) {
        w = w.max(to_content(s, min, frame));
    }
    w.max(0.0)
}

/// [`clamp_width`] for intrinsic size contributions: percentage limits depend
/// on the containing block being sized, so they count as `none` (CSS Sizing 3
/// "cyclic percentage").
fn clamp_width_intrinsic(s: &ComputedStyle, w: f32, frame: f32) -> f32 {
    let mut w = w;
    if let Some(Length::Px(max)) = s.max_width {
        w = w.min(to_content(s, max, frame));
    }
    if let Length::Px(min) = s.boxes.min_width {
        w = w.max(to_content(s, min, frame));
    }
    w.max(0.0)
}

fn clamp_height(s: &ComputedStyle, h: f32, frame: f32) -> f32 {
    let mut h = h;
    if let Some(Length::Px(max)) = s.boxes.max_height {
        h = h.min(to_content(s, max, frame));
    }
    if let Length::Px(min) = s.boxes.min_height {
        h = h.max(to_content(s, min, frame));
    }
    h.max(0.0)
}

fn resolve_horizontal(s: &ComputedStyle, cb_x: f32, cb_w: f32) -> Horizontal {
    let (border, padding) = frame_of(s, cb_w);
    let frame = border[LEFT] + border[RIGHT] + padding[LEFT] + padding[RIGHT];
    let mut ml = s.margin[LEFT].resolve(cb_w);
    let mut mr = s.margin[RIGHT].resolve(cb_w);
    let auto_w = cb_w - ml.unwrap_or(0.0) - mr.unwrap_or(0.0) - frame;
    let specified = s.width.resolve(cb_w).map(|w| to_content(s, w, frame));
    let w = clamp_width(s, specified.unwrap_or(auto_w), cb_w, frame);
    if specified.is_some() || (w - auto_w).abs() > 0.01 {
        let leftover = cb_w - w - frame - ml.unwrap_or(0.0) - mr.unwrap_or(0.0);
        match (ml, mr) {
            (None, None) => {
                ml = Some((leftover / 2.0).max(0.0));
                mr = ml;
            }
            (None, Some(_)) => ml = Some(leftover),
            (Some(_), None) => mr = Some(leftover),
            (Some(_), Some(_)) => {}
        }
    }
    let _ = mr;
    Horizontal {
        x: cb_x + ml.unwrap_or(0.0),
        content_w: w,
        border,
        padding,
    }
}

fn margins_px(s: &ComputedStyle, cb_w: f32) -> Sides<f32> {
    s.margin.map(|m| m.resolve(cb_w).unwrap_or(0.0))
}

fn vertical_margins(s: &ComputedStyle, cb_w: f32) -> (f32, f32) {
    let m = margins_px(s, cb_w);
    (m[TOP], m[BOTTOM])
}

fn flow_children<'b, 's>(
    b: &'b BlockNode<'s>,
) -> impl DoubleEndedIterator<Item = &'b BlockNode<'s>> {
    let children: &[BlockNode<'s>] = match &b.content {
        Content::Blocks(c) if b.is_flow_container() => c,
        _ => &[],
    };
    children.iter().filter(|c| c.in_flow())
}

fn absorbs_top(b: &BlockNode<'_>, cb_w: f32) -> bool {
    !b.is_root
        && b.style.border_width[TOP] == 0.0
        && b.style.padding[TOP].resolve(cb_w) == Some(0.0)
        && flow_children(b).next().is_some()
}

fn absorbs_bottom(b: &BlockNode<'_>, cb_w: f32) -> bool {
    !b.is_root
        && b.style.border_width[BOTTOM] == 0.0
        && b.style.padding[BOTTOM].resolve(cb_w) == Some(0.0)
        && b.style.height == Length::Auto
        && flow_children(b).next().is_some()
}

/// Collapsed top margin of `b` including what it absorbs from its first child.
fn top_strut(b: &BlockNode<'_>, cb_w: f32) -> f32 {
    let own = vertical_margins(&b.style, cb_w).0;
    match flow_children(b).next() {
        Some(first) if absorbs_top(b, cb_w) => {
            let inner = resolve_horizontal(&b.style, 0.0, cb_w).content_w;
            own.max(top_strut(first, inner))
        }
        _ => own,
    }
}

fn bottom_strut(b: &BlockNode<'_>, cb_w: f32) -> f32 {
    let own = vertical_margins(&b.style, cb_w).1;
    match flow_children(b).next_back() {
        Some(last) if absorbs_bottom(b, cb_w) => {
            let inner = resolve_horizontal(&b.style, 0.0, cb_w).content_w;
            own.max(bottom_strut(last, inner))
        }
        _ => own,
    }
}

// ---------------------------------------------------------------------------
// Layout context
// ---------------------------------------------------------------------------

/// A float's margin box, excluded from line boxes of its formatting context.
#[derive(Debug, Clone, Copy)]
struct Excl {
    left: bool,
    x0: f32,
    x1: f32,
    y0: f32,
    y1: f32,
}

/// An absolutely positioned box waiting for its containing block.
struct Pending<'t> {
    b: &'t BlockNode<'t>,
    /// Static position (where it would have been in flow).
    x: f32,
    y: f32,
}

#[derive(Default)]
struct Caches {
    /// (box, border-box width bits) → border-box height.
    heights: HashMap<(usize, u32), f32>,
    /// box → (min-content, max-content) border-box width.
    intrinsic: HashMap<usize, (f32, f32)>,
}

struct Ctx<'e, 't> {
    env: &'e LayoutEnv<'e>,
    /// Float exclusions per open block formatting context (innermost last).
    floats: RefCell<Vec<Vec<Excl>>>,
    pending: RefCell<Vec<Pending<'t>>>,
    caches: Rc<RefCell<Caches>>,
}

impl<'e, 't> Ctx<'e, 't> {
    fn new(env: &'e LayoutEnv<'e>) -> Self {
        Ctx {
            env,
            floats: RefCell::new(vec![Vec::new()]),
            pending: RefCell::new(Vec::new()),
            caches: Rc::new(RefCell::new(Caches::default())),
        }
    }

    /// Side-effect-free context for measuring (shares the caches).
    fn scratch(&self) -> Ctx<'e, 't> {
        Ctx {
            env: self.env,
            floats: RefCell::new(vec![Vec::new()]),
            pending: RefCell::new(Vec::new()),
            caches: Rc::clone(&self.caches),
        }
    }

    // -----------------------------------------------------------------------
    // Sizing
    // -----------------------------------------------------------------------

    /// Content size of a replaced element for a containing block width.
    fn replaced_size(&self, b: &BlockNode<'_>, cb_w: f32) -> (f32, f32) {
        let Content::Replaced(node) = b.content else {
            return (0.0, 0.0);
        };
        let s = &b.style;
        let natural = self
            .env
            .images
            .natural_size(node)
            .filter(|(w, h)| *w > 0.0 && *h > 0.0);
        let fw = h_frame(s, cb_w);
        let fh = v_frame(s, cb_w);
        let w = s.width.resolve(cb_w).map(|w| to_content(s, w, fw));
        let h = match s.height {
            Length::Px(p) => Some(to_content(s, p, fh)),
            _ => None,
        };
        let (mut w, mut h) = match (w, h, natural) {
            (Some(w), Some(h), _) => (w, h),
            (Some(w), None, Some((nw, nh))) => (w, w * nh / nw),
            (None, Some(h), Some((nw, nh))) => (h * nw / nh, h),
            (None, None, Some(n)) => n,
            (Some(w), None, None) => (w, 0.0),
            (None, Some(h), None) => (0.0, h),
            (None, None, None) => (0.0, 0.0),
        };
        let clamped = clamp_width(s, w, cb_w, fw);
        if clamped != w {
            if s.height == Length::Auto && w > 0.0 {
                h *= clamped / w;
            }
            w = clamped;
        }
        (w, clamp_height(s, h, fh))
    }

    /// (min-content, max-content) border-box widths.
    fn intrinsic(&self, b: &BlockNode<'_>) -> (f32, f32) {
        if let Some(v) = self.caches.borrow().intrinsic.get(&b.key()) {
            return *v;
        }
        let s = &b.style;
        let frame = h_frame(s, 0.0);
        let v = if let Length::Px(w) = s.width {
            let w = clamp_width_intrinsic(s, to_content(s, w, frame), frame) + frame;
            (w, w)
        } else {
            let (mn, mx) = match &b.content {
                Content::Replaced(_) => {
                    let (w, _) = self.replaced_size(b, 0.0);
                    (w, w)
                }
                Content::Inline(items) => self.inline_intrinsic(items),
                Content::Blocks(children) if s.display == sinter_style::Display::Table => {
                    self.table_intrinsic(s, children)
                }
                Content::Blocks(children) => {
                    let row = s.display.is_flex()
                        && matches!(
                            s.boxes.flex_direction,
                            sinter_style::FlexDirection::Row
                                | sinter_style::FlexDirection::RowReverse
                        );
                    let parts = children
                        .iter()
                        .filter(|c| !c.boxes().is_out_of_flow())
                        .map(|c| {
                            let m = margins_px(&c.style, 0.0);
                            let (a, z) = self.intrinsic(c);
                            (a + m[LEFT] + m[RIGHT], z + m[LEFT] + m[RIGHT])
                        });
                    if row || s.display.is_grid() {
                        let wrap = s.boxes.flex_wrap != sinter_style::FlexWrap::NoWrap
                            || s.display.is_grid();
                        let gap = s.boxes.column_gap.resolve(0.0).unwrap_or(0.0);
                        let (n, a, z) =
                            parts.fold((0usize, 0.0f32, 0.0f32), |(n, a, z), (pa, pz)| {
                                (n + 1, if wrap { a.max(pa) } else { a + pa }, z + pz)
                            });
                        let gaps = gap * n.saturating_sub(1) as f32;
                        (if wrap { a } else { a + gaps }, z + gaps)
                    } else {
                        parts.fold((0.0f32, 0.0f32), |(a, z), (pa, pz)| (a.max(pa), z.max(pz)))
                    }
                }
            };
            let mn = clamp_width_intrinsic(s, mn, frame);
            let mx = clamp_width_intrinsic(s, mx.max(mn), frame);
            (mn + frame, mx + frame)
        };
        self.caches.borrow_mut().intrinsic.insert(b.key(), v);
        v
    }

    /// Content (min, max) widths of a table: per-column maxima of its cells,
    /// with spanning cells' excess spread evenly over their columns.
    fn table_intrinsic(&self, s: &ComputedStyle, cells: &[BlockNode<'_>]) -> (f32, f32) {
        use sinter_style::boxes::GridLine;
        let n = s.boxes.grid_columns.tracks().len().max(1);
        let (mut cmin, mut cmax) = (vec![0.0f32; n], vec![0.0f32; n]);
        let (mut whole_min, mut spanning) = (0.0f32, Vec::new());
        for c in cells.iter().filter(|c| !c.boxes().is_out_of_flow()) {
            let m = margins_px(&c.style, 0.0);
            let (a, z) = self.intrinsic(c);
            let (a, z) = (a + m[LEFT] + m[RIGHT], z + m[LEFT] + m[RIGHT]);
            match c.style.boxes.grid_column {
                (GridLine::Line(i), GridLine::Span(k)) if i >= 1 => {
                    let (i, k) = (i as usize - 1, k.max(1) as usize);
                    if i >= n {
                        continue;
                    }
                    let k = k.min(n - i);
                    if k == 1 {
                        cmin[i] = cmin[i].max(a);
                        cmax[i] = cmax[i].max(z);
                    } else {
                        spanning.push((i, k, a, z));
                    }
                }
                // Captions and anything unplaced only set a lower bound.
                _ => whole_min = whole_min.max(a),
            }
        }
        let gap = s.boxes.column_gap.resolve(0.0).unwrap_or(0.0);
        for (i, k, a, z) in spanning {
            let inner = gap * (k - 1) as f32;
            for (cols, want) in [(&mut cmin, a), (&mut cmax, z)] {
                let have: f32 = cols[i..i + k].iter().sum::<f32>() + inner;
                if want > have {
                    let add = (want - have) / k as f32;
                    cols[i..i + k].iter_mut().for_each(|c| *c += add);
                }
            }
        }
        let gaps = gap * (n.saturating_sub(1)) as f32;
        let mn = cmin.iter().sum::<f32>() + gaps;
        let mx = cmax.iter().zip(&cmin).map(|(z, a)| z.max(*a)).sum::<f32>() + gaps;
        (mn.max(whole_min), mx.max(whole_min))
    }

    fn inline_intrinsic(&self, items: &[InlineItem<'_>]) -> (f32, f32) {
        let (mut min, mut max, mut line) = (0.0f32, 0.0f32, 0.0f32);
        for p in pieces(items) {
            match p {
                Piece::Word(w, st, _) => {
                    let ww = self.env.measurer.measure(&w, FontSpec::of(st));
                    min = min.max(ww);
                    line += ww;
                }
                Piece::Space(st, _) => {
                    line += self.env.measurer.measure(" ", FontSpec::of(st));
                }
                Piece::Break => {
                    max = max.max(line);
                    line = 0.0;
                }
                Piece::Open(st, _) | Piece::Close(st) => line += h_frame(st, 0.0) / 2.0,
                Piece::Atomic(b) => {
                    let m = margins_px(&b.style, 0.0);
                    let (a, z) = self.intrinsic(b);
                    min = min.max(a + m[LEFT] + m[RIGHT]);
                    line += z + m[LEFT] + m[RIGHT];
                }
            }
        }
        (min, max.max(line))
    }

    /// Border-box width of a shrink-to-fit box (float, absolute, inline-block) in `avail`.
    fn fit_width(&self, b: &BlockNode<'_>, avail: f32) -> f32 {
        let s = &b.style;
        let frame = h_frame(s, avail);
        if let Content::Replaced(_) = b.content {
            return self.replaced_size(b, avail).0 + frame;
        }
        if let Some(w) = s.width.resolve(avail) {
            return clamp_width(s, to_content(s, w, frame), avail, frame) + frame;
        }
        let (mn, mx) = self.intrinsic(b);
        mx.min(avail).max(mn)
    }

    /// Border-box height of `b` laid out at border-box width `bw`, without side effects.
    fn measure_height(&self, b: &'t BlockNode<'t>, bw: f32) -> f32 {
        let key = (b.key(), bw.to_bits());
        if let Some(h) = self.caches.borrow().heights.get(&key) {
            return *h;
        }
        let h = self
            .scratch()
            .block_sized(b, 0.0, 0.0, bw, None)
            .rect
            .height;
        self.caches.borrow_mut().heights.insert(key, h);
        h
    }

    // -----------------------------------------------------------------------
    // Floats
    // -----------------------------------------------------------------------

    /// Free horizontal band `[x0, x1]` for content spanning `[y0, y1]`.
    fn band(&self, y0: f32, y1: f32, x0: f32, x1: f32) -> (f32, f32) {
        let floats = self.floats.borrow();
        let (mut l, mut r) = (x0, x1);
        for f in floats.last().into_iter().flatten() {
            if f.y0 < y1 && f.y1 > y0 {
                if f.left {
                    l = l.max(f.x1);
                } else {
                    r = r.min(f.x0);
                }
            }
        }
        (l, r.max(l))
    }

    fn has_floats(&self) -> bool {
        self.floats.borrow().last().is_some_and(|f| !f.is_empty())
    }

    fn float_bottom(&self, clear: Clear) -> f32 {
        let floats = self.floats.borrow();
        floats
            .last()
            .into_iter()
            .flatten()
            .filter(|f| match clear {
                Clear::Left => f.left,
                Clear::Right => !f.left,
                Clear::Both => true,
                Clear::None => false,
            })
            .map(|f| f.y1)
            .fold(f32::MIN, f32::max)
    }

    fn place_float(&self, c: &'t BlockNode<'t>, cx: f32, cw: f32, y: f32) -> LayoutBox {
        let m = margins_px(&c.style, cw);
        let bw = self.fit_width(c, (cw - m[LEFT] - m[RIGHT]).max(0.0));
        let outer = bw + m[LEFT] + m[RIGHT];
        let left = c.boxes().float == Float::Left;
        let mut y = y;
        if c.boxes().clear != Clear::None {
            y = y.max(self.float_bottom(c.boxes().clear));
        }
        // Move down past floats until the margin box fits beside them.
        for _ in 0..64 {
            let (l, r) = self.band(y, y + 1.0, cx, cx + cw);
            if r - l >= outer - 0.01 {
                break;
            }
            let next = self
                .floats
                .borrow()
                .last()
                .into_iter()
                .flatten()
                .filter(|f| f.y1 > y)
                .map(|f| f.y1)
                .fold(f32::MAX, f32::min);
            if next == f32::MAX {
                break;
            }
            y = next;
        }
        let (l, r) = self.band(y, y + 1.0, cx, cx + cw);
        let x = if left { l + m[LEFT] } else { r - m[RIGHT] - bw };
        let bx = self.block_sized(c, x, y + m[TOP], bw, None);
        let excl = Excl {
            left,
            x0: bx.rect.x - m[LEFT],
            x1: bx.rect.x + bx.rect.width + m[RIGHT],
            y0: y,
            y1: bx.rect.bottom() + m[BOTTOM],
        };
        if let Some(f) = self.floats.borrow_mut().last_mut() {
            f.push(excl);
        }
        bx
    }

    // -----------------------------------------------------------------------
    // Block formatting context
    // -----------------------------------------------------------------------

    /// Lays out an in-flow block with its border box top at `y` inside a containing block.
    fn block(&self, b: &'t BlockNode<'t>, cb_x: f32, cb_w: f32, y: f32) -> LayoutBox {
        if let Content::Replaced(_) = b.content {
            let (w, h) = self.replaced_size(b, cb_w);
            let mut st = b.style;
            st.width = Length::Px(w);
            st.max_width = None;
            st.boxes.min_width = Length::Auto;
            st.boxes.box_sizing = BoxSizing::ContentBox;
            let hz = resolve_horizontal(&st, cb_x, cb_w);
            return self.block_inner(b, hz, y, Some(h), false);
        }
        if b.style.display == sinter_style::Display::Table && b.style.width == Length::Auto {
            // Tables shrink to fit their content (CSS 2 §17.5.2.2, auto layout).
            let (mn, mx) = self.intrinsic(b);
            let m = margins_px(&b.style, cb_w);
            let avail = (cb_w - m[LEFT] - m[RIGHT]).max(0.0);
            let mut st = b.style;
            st.width = Length::Px(mx.min(avail).max(mn));
            st.boxes.box_sizing = BoxSizing::BorderBox;
            let hz = resolve_horizontal(&st, cb_x, cb_w);
            return self.block_inner(b, hz, y, None, true);
        }
        let hz = resolve_horizontal(&b.style, cb_x, cb_w);
        let bfc = b.is_root || b.style.boxes.overflow_clip || b.is_container();
        self.block_inner(b, hz, y, None, bfc)
    }

    /// Lays out `b` with a given border-box width (and optionally height). Such
    /// boxes (floats, flex/grid items, absolute and inline-block boxes) establish
    /// a new block formatting context.
    fn block_sized(
        &self,
        b: &'t BlockNode<'t>,
        x: f32,
        y: f32,
        bw: f32,
        bh: Option<f32>,
    ) -> LayoutBox {
        let (border, padding) = frame_of(&b.style, bw);
        let content_w =
            (bw - border[LEFT] - border[RIGHT] - padding[LEFT] - padding[RIGHT]).max(0.0);
        let ch = bh.map(|h| (h - v_frame(&b.style, bw)).max(0.0));
        let ch = match (ch, &b.content) {
            (None, Content::Replaced(_)) => Some(self.replaced_size(b, content_w).1),
            (ch, _) => ch,
        };
        let hz = Horizontal {
            x,
            content_w,
            border,
            padding,
        };
        self.block_inner(b, hz, y, ch, true)
    }

    fn block_inner(
        &self,
        b: &'t BlockNode<'t>,
        h: Horizontal,
        y: f32,
        forced_content_h: Option<f32>,
        bfc: bool,
    ) -> LayoutBox {
        let content_x = h.x + h.border[LEFT] + h.padding[LEFT];
        let content_y = y + h.border[TOP] + h.padding[TOP];
        let cw = h.content_w;
        if bfc {
            self.floats.borrow_mut().push(Vec::new());
        }
        let mark = self.pending.borrow().len();
        let mut children = Vec::new();
        let vf = h.border[TOP] + h.border[BOTTOM] + h.padding[TOP] + h.padding[BOTTOM];
        let definite_h = forced_content_h.or(match b.style.height {
            Length::Px(px) => Some(clamp_height(&b.style, to_content(&b.style, px, vf), vf)),
            _ => None,
        });

        let mut content_h = match &b.content {
            Content::Replaced(node) => {
                let ch = forced_content_h.unwrap_or_else(|| self.replaced_size(b, cw).1);
                if b.style.visible {
                    children.push(LayoutBox {
                        rect: Rect {
                            x: content_x,
                            y: content_y,
                            width: cw,
                            height: ch,
                        },
                        kind: BoxKind::Image {
                            node: *node,
                            hit: can_hit(&b.style),
                        },
                        children: Vec::new(),
                    });
                }
                ch
            }
            Content::Inline(items) => {
                let (boxes, height) = self.inline(items, &b.style, content_x, content_y, cw);
                children = boxes;
                height
            }
            Content::Blocks(blocks) if b.is_container() => {
                let (boxes, height) =
                    self.flex_grid(b, blocks, content_x, content_y, cw, definite_h);
                children = boxes;
                height
            }
            Content::Blocks(blocks) => {
                let (boxes, height) = self.flow(b, blocks, content_x, content_y, cw);
                children = boxes;
                height
            }
        };
        if let Some(forced) = forced_content_h {
            content_h = forced;
        } else {
            if let Length::Px(px) = b.style.height {
                content_h = to_content(&b.style, px, vf);
            }
            content_h = clamp_height(&b.style, content_h, vf);
        }
        if bfc {
            let floats = self.floats.borrow_mut().pop().unwrap_or_default();
            if forced_content_h.is_none() && b.style.height == Length::Auto {
                let bottom = floats.iter().map(|f| f.y1).fold(content_y, f32::max);
                content_h = content_h.max(bottom - content_y);
            }
        }

        if let Some(marker) = b.marker.filter(|_| b.style.visible) {
            let font = FontSpec::of(&b.style);
            let w = self.env.measurer.measure(marker, font);
            children.insert(
                0,
                LayoutBox {
                    rect: Rect {
                        x: content_x - w - font.size * 0.5,
                        y: content_y,
                        width: w,
                        height: b.style.line_height_px(),
                    },
                    kind: BoxKind::Text {
                        text: marker.to_owned(),
                        font,
                        color: b.style.color,
                        underline: false,
                        link: None,
                        node: b.node,
                        hit: can_hit(&b.style),
                    },
                    children: Vec::new(),
                },
            );
        }

        let rect = Rect {
            x: h.x,
            y,
            width: cw + h.border[LEFT] + h.border[RIGHT] + h.padding[LEFT] + h.padding[RIGHT],
            height: content_h + vf,
        };
        let positioned = b.boxes().is_positioned();
        if positioned || b.is_root {
            let padding_box = Rect {
                x: rect.x + h.border[LEFT],
                y: rect.y + h.border[TOP],
                width: rect.width - h.border[LEFT] - h.border[RIGHT],
                height: rect.height - h.border[TOP] - h.border[BOTTOM],
            };
            self.drain_absolute(mark, padding_box, b.is_document, &mut children);
        }
        let mut out = LayoutBox {
            rect,
            kind: BoxKind::Block {
                background: if b.style.visible {
                    b.style.background
                } else {
                    Color::TRANSPARENT
                },
                border_width: if b.style.visible {
                    b.style.border_width
                } else {
                    [0.0; 4]
                },
                border_color: b.style.border_color,
                radius: corner_radius(&b.style, rect),
                clip: b.style.boxes.overflow_clip,
                background_image: b.style.background_image.filter(|_| b.style.visible),
                layer: if positioned {
                    Some(b.boxes().z_index.unwrap_or(0))
                } else {
                    // A translucent box is a stacking context.
                    (b.style.opacity < 1.0).then_some(0)
                },
                opacity: b.style.opacity,
                hit: can_hit(&b.style),
                anchor: match b.boxes().position {
                    Position::Fixed if !b.is_document => Anchor::Viewport,
                    Position::Sticky => {
                        let ins = b.boxes().inset;
                        let vh = self.env.viewport.1;
                        Anchor::Sticky {
                            top: ins[TOP].resolve(vh),
                            bottom: ins[BOTTOM].resolve(vh),
                        }
                    }
                    _ => Anchor::Flow,
                },
                scroller: b.style.boxes.overflow_clip
                    && b.style.boxes.overflow_scroll
                    && !b.is_document,
                node: b.node,
            },
            children,
        };
        if b.boxes().position == Position::Relative {
            let ins = b.boxes().inset;
            let dx = ins[LEFT]
                .resolve(cw)
                .or_else(|| ins[RIGHT].resolve(cw).map(|r| -r))
                .unwrap_or(0.0);
            let dy = ins[TOP]
                .resolve(0.0)
                .or_else(|| ins[BOTTOM].resolve(0.0).map(|v| -v))
                .unwrap_or(0.0);
            translate(&mut out, dx, dy);
        }
        out
    }

    /// Normal block flow of `blocks` inside a content box.
    fn flow(
        &self,
        b: &'t BlockNode<'t>,
        blocks: &'t [BlockNode<'t>],
        content_x: f32,
        content_y: f32,
        cw: f32,
    ) -> (Vec<LayoutBox>, f32) {
        let mut children = Vec::new();
        let absorb_top = absorbs_top(b, cw);
        let absorb_bottom = absorbs_bottom(b, cw);
        let mut cursor = content_y;
        let mut prev_bottom: Option<f32> = None;
        for c in blocks {
            let pending_margin = prev_bottom.unwrap_or(0.0);
            if c.boxes().is_out_of_flow() {
                self.pending.borrow_mut().push(Pending {
                    b: c,
                    x: content_x,
                    y: cursor + pending_margin,
                });
                continue;
            }
            if c.boxes().float != Float::None {
                children.push(self.place_float(c, content_x, cw, cursor + pending_margin));
                continue;
            }
            let ct = top_strut(c, cw);
            let mut gap = match prev_bottom {
                None if absorb_top => 0.0,
                None => ct,
                Some(pb) => pb.max(ct),
            };
            if c.boxes().clear != Clear::None {
                let fb = self.float_bottom(c.boxes().clear);
                if cursor + gap < fb {
                    gap = fb - cursor;
                }
            }
            let cb = self.block(c, content_x, cw, cursor + gap);
            cursor = cb.rect.bottom();
            prev_bottom = Some(bottom_strut(c, cw));
            children.push(cb);
        }
        if !absorb_bottom {
            cursor += prev_bottom.unwrap_or(0.0);
        }
        (children, cursor - content_y)
    }

    // -----------------------------------------------------------------------
    // Positioned boxes
    // -----------------------------------------------------------------------

    fn drain_absolute(&self, mark: usize, cb: Rect, document: bool, out: &mut Vec<LayoutBox>) {
        let items: Vec<Pending<'t>> = {
            let mut p = self.pending.borrow_mut();
            let mark = mark.min(p.len());
            p.drain(mark..).collect()
        };
        let mut keep = Vec::new();
        for p in items {
            let fixed = p.b.boxes().position == Position::Fixed;
            if fixed && !document {
                keep.push(p);
                continue;
            }
            let cb = if fixed {
                Rect {
                    x: 0.0,
                    y: 0.0,
                    width: self.env.viewport.0,
                    height: self.env.viewport.1,
                }
            } else {
                cb
            };
            out.push(self.absolute(&p, cb));
        }
        self.pending.borrow_mut().extend(keep);
    }

    fn absolute(&self, p: &Pending<'t>, cb: Rect) -> LayoutBox {
        let c = p.b;
        let s = &c.style;
        let ins = s.boxes.inset;
        let l = ins[LEFT].resolve(cb.width);
        let r = ins[RIGHT].resolve(cb.width);
        let t = ins[TOP].resolve(cb.height);
        let bt = ins[BOTTOM].resolve(cb.height);
        let m = margins_px(s, cb.width);
        let frame = h_frame(s, cb.width);
        let bw = match (s.width.resolve(cb.width), l, r) {
            (Some(w), ..) => clamp_width(s, to_content(s, w, frame), cb.width, frame) + frame,
            (None, Some(l), Some(r)) if !matches!(c.content, Content::Replaced(_)) => {
                (cb.width - l - r - m[LEFT] - m[RIGHT]).max(0.0)
            }
            _ => {
                let avail = cb.width - l.unwrap_or(0.0) - r.unwrap_or(0.0) - m[LEFT] - m[RIGHT];
                self.fit_width(c, avail.max(0.0))
            }
        };
        let x = match (l, r) {
            (Some(l), _) => cb.x + l + m[LEFT],
            (None, Some(r)) => cb.x + cb.width - r - m[RIGHT] - bw,
            (None, None) => p.x + m[LEFT],
        };
        let forced = match (t, bt, s.height) {
            (Some(t), Some(b), Length::Auto) => {
                Some((cb.height - t - b - m[TOP] - m[BOTTOM]).max(0.0))
            }
            _ => None,
        };
        let mut bx = self.block_sized(c, x, 0.0, bw, forced);
        let y = match (t, bt) {
            (Some(t), _) => cb.y + t + m[TOP],
            (None, Some(b)) => cb.y + cb.height - b - m[BOTTOM] - bx.rect.height,
            (None, None) => p.y + m[TOP],
        };
        translate(&mut bx, 0.0, y);
        bx
    }

    // -----------------------------------------------------------------------
    // Flexbox and grid (taffy)
    // -----------------------------------------------------------------------

    fn flex_grid(
        &self,
        b: &'t BlockNode<'t>,
        blocks: &'t [BlockNode<'t>],
        x: f32,
        y: f32,
        width: f32,
        height: Option<f32>,
    ) -> (Vec<LayoutBox>, f32) {
        let mut items: Vec<&'t BlockNode<'t>> = Vec::new();
        for c in blocks {
            if c.boxes().is_out_of_flow() {
                self.pending.borrow_mut().push(Pending { b: c, x, y });
            } else {
                items.push(c);
            }
        }
        items.sort_by_key(|c| c.boxes().order);
        let mut tree: TaffyTree<usize> = TaffyTree::new();
        tree.disable_rounding();
        let areas = b.boxes().grid_areas.map(Areas::new).unwrap_or_default();
        let column = !b.style.display.is_grid()
            && matches!(
                b.boxes().flex_direction,
                sinter_style::FlexDirection::Column | sinter_style::FlexDirection::ColumnReverse
            );
        let leaves: Option<Vec<_>> = items
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let style = taffy_bridge::item_style(&c.style, (width, height), column, &areas);
                tree.new_leaf_with_context(style, i).ok()
            })
            .collect();
        let root = leaves.as_ref().and_then(|leaves| {
            tree.new_with_children(
                taffy_bridge::container_style(&b.style, width, height),
                leaves,
            )
            .ok()
        });
        let (Some(leaves), Some(root)) = (leaves, root) else {
            return (Vec::new(), 0.0);
        };
        let available = Size {
            width: AvailableSpace::Definite(width),
            height: height.map_or(AvailableSpace::MaxContent, AvailableSpace::Definite),
        };
        let measured =
            tree.compute_layout_with_measure(root, available, |inputs, _, ctx, style| {
                let Some(c) = ctx.and_then(|i| items.get(*i).copied()) else {
                    return taffy::LayoutOutput::HIDDEN;
                };
                taffy::compute_leaf_layout(
                    inputs,
                    style,
                    |_, _| 0.0,
                    |known, avail| {
                        let (fw, fh) = (h_frame(&c.style, width), v_frame(&c.style, width));
                        let w = known.width.unwrap_or_else(|| {
                            if let Content::Replaced(_) = c.content {
                                return self.replaced_size(c, width).0;
                            }
                            let (mn, mx) = self.intrinsic(c);
                            let (mn, mx) = ((mn - fw).max(0.0), (mx - fw).max(0.0));
                            match avail.width {
                                AvailableSpace::MinContent => mn,
                                AvailableSpace::MaxContent => mx,
                                AvailableSpace::Definite(a) => mx.min(a).max(mn),
                            }
                        });
                        let h = known.height.unwrap_or_else(|| match c.content {
                            Content::Replaced(_) => self.replaced_size(c, w).1,
                            _ => (self.measure_height(c, w + fw) - fh).max(0.0),
                        });
                        Size {
                            width: w,
                            height: h,
                        }
                    },
                )
            });
        if measured.is_err() {
            return (Vec::new(), 0.0);
        }
        let mut out = Vec::new();
        for (c, leaf) in items.iter().zip(&leaves) {
            if let Ok(l) = tree.layout(*leaf) {
                out.push(self.block_sized(
                    c,
                    x + l.location.x,
                    y + l.location.y,
                    l.size.width,
                    Some(l.size.height),
                ));
            }
        }
        let h = tree.layout(root).map_or(0.0, |l| l.size.height);
        (out, h)
    }

    // -----------------------------------------------------------------------
    // Inline formatting context
    // -----------------------------------------------------------------------

    fn inline(
        &self,
        items: &'t [InlineItem<'t>],
        block: &ComputedStyle,
        x: f32,
        y: f32,
        width: f32,
    ) -> (Vec<LayoutBox>, f32) {
        let pieces = pieces(items);
        let strut_lh = block.line_height_px();
        let strut_asc = ascent(block);
        let floats = self.has_floats();
        // Free band per line; line positions are estimated from the strut height.
        let avail = |i: usize| -> (f32, f32) {
            if !floats {
                return (0.0, width);
            }
            let ly = y + i as f32 * strut_lh;
            let (l, r) = self.band(ly, ly + strut_lh, x, x + width);
            (l - x, r - l)
        };
        let lines = self.break_lines(&pieces, &avail);

        let mut boxes = Vec::new();
        let mut cursor = y;
        for line in &lines {
            let baseline = line
                .runs
                .iter()
                .map(|r| ascent(r.style))
                .chain(line.atoms.iter().map(|a| a.base))
                .fold(strut_asc, f32::max);
            let descent = line
                .runs
                .iter()
                .map(|r| r.style.line_height_px() - ascent(r.style))
                .chain(
                    line.atoms
                        .iter()
                        .map(|a| a.m[TOP] + a.h + a.m[BOTTOM] - a.base),
                )
                .fold(strut_lh - strut_asc, f32::max);
            let free = (line.avail - line.width).max(0.0);
            let offset = line.left
                + match block.text_align {
                    TextAlign::Left => 0.0,
                    TextAlign::Center => free / 2.0,
                    TextAlign::Right => free,
                };
            for d in line.decos.iter().filter(|d| d.style.visible) {
                let s = d.style;
                let pad = |i: usize| s.padding[i].resolve(width).unwrap_or(0.0);
                let top = cursor + baseline - s.font_size * 0.9 - pad(TOP) - s.border_width[TOP];
                let bottom =
                    cursor + baseline + s.font_size * 0.25 + pad(BOTTOM) + s.border_width[BOTTOM];
                let mut border = s.border_width;
                if !d.starts {
                    border[LEFT] = 0.0;
                }
                if !d.ends {
                    border[RIGHT] = 0.0;
                }
                boxes.push(LayoutBox {
                    rect: Rect {
                        x: x + offset + d.x0,
                        y: top,
                        width: d.x1 - d.x0,
                        height: bottom - top,
                    },
                    kind: BoxKind::Block {
                        background: s.background,
                        border_width: border,
                        border_color: s.border_color,
                        radius: corner_radius(
                            s,
                            Rect {
                                x: 0.0,
                                y: 0.0,
                                width: d.x1 - d.x0,
                                height: bottom - top,
                            },
                        ),
                        clip: false,
                        background_image: s.background_image,
                        layer: None,
                        anchor: Anchor::Flow,
                        scroller: false,
                        opacity: 1.0,
                        hit: can_hit(s),
                        node: Some(d.node),
                    },
                    children: Vec::new(),
                });
            }
            for a in &line.atoms {
                let top = cursor + baseline - a.base + a.m[TOP];
                boxes.push(self.block_sized(a.b, x + offset + a.x, top, a.w, Some(a.h)));
            }
            for r in line.runs.iter().filter(|r| r.style.visible) {
                boxes.push(LayoutBox {
                    rect: Rect {
                        x: x + offset + r.x,
                        y: cursor + baseline - ascent(r.style),
                        width: r.width,
                        height: r.style.line_height_px(),
                    },
                    kind: BoxKind::Text {
                        text: r.text.clone(),
                        font: FontSpec::of(r.style),
                        color: r.style.color,
                        underline: r.style.underline,
                        link: r.style.link,
                        node: Some(r.node),
                        hit: can_hit(r.style),
                    },
                    children: Vec::new(),
                });
            }
            cursor += baseline + descent;
        }
        (boxes, cursor - y)
    }

    fn break_lines(
        &self,
        pieces: &[Piece<'t>],
        avail: &dyn Fn(usize) -> (f32, f32),
    ) -> Vec<Line<'t>> {
        let mut lines: Vec<Line<'t>> = Vec::new();
        let new_line = |n: usize| {
            let (left, w) = avail(n);
            Line {
                left,
                avail: w,
                ..Line::default()
            }
        };
        let mut line = new_line(0);
        let mut pending_space: Option<(&'t ComputedStyle, f32, NodeId)> = None;
        // Open decorated inline boxes: style, start x on the current line, first fragment?, element.
        let mut open: Vec<(&'t ComputedStyle, f32, bool, NodeId)> = Vec::new();
        let edge = |s: &ComputedStyle, side: usize, basis: f32| {
            s.padding[side].resolve(basis).unwrap_or(0.0) + s.border_width[side]
        };
        // Ends the line; open boxes are sliced (box-decoration-break: slice) and resume on the next.
        let wrap = |line: &mut Line<'t>,
                    open: &mut Vec<(&'t ComputedStyle, f32, bool, NodeId)>,
                    lines: &mut Vec<Line<'t>>| {
            for (st, x0, first, node) in open.iter_mut() {
                line.decos.push(Deco {
                    node: *node,
                    style: st,
                    x0: *x0,
                    x1: line.width,
                    starts: *first,
                    ends: false,
                });
                *x0 = 0.0;
                *first = false;
            }
            let next = new_line(lines.len() + 1);
            lines.push(std::mem::replace(line, next));
        };
        for p in pieces {
            match p {
                Piece::Open(st, node) => {
                    if let Some((sst, sw, sn)) = pending_space.take() {
                        line.push(" ", sst, sw, sn);
                    }
                    open.push((st, line.width, true, *node));
                    line.width += edge(st, LEFT, line.avail);
                }
                Piece::Close(st) => {
                    line.width += edge(st, RIGHT, line.avail);
                    if let Some((st, x0, first, node)) = open.pop() {
                        line.decos.push(Deco {
                            node,
                            style: st,
                            x0,
                            x1: line.width,
                            starts: first,
                            ends: true,
                        });
                    }
                }
                Piece::Word(word, st, node) => {
                    let ww = self.env.measurer.measure(word, FontSpec::of(st));
                    let sp = pending_space.map_or(0.0, |s| s.1);
                    let can_wrap = st.white_space == WhiteSpace::Normal;
                    if can_wrap && !line.is_empty() && line.width + sp + ww > line.avail {
                        wrap(&mut line, &mut open, &mut lines);
                        pending_space = None;
                    }
                    if let Some((sst, sw, sn)) = pending_space.take() {
                        line.push(" ", sst, sw, sn);
                    }
                    line.push(word, st, ww, *node);
                }
                Piece::Atomic(b) => {
                    let m = margins_px(&b.style, line.avail);
                    let bw = self.fit_width(b, (line.avail - m[LEFT] - m[RIGHT]).max(0.0));
                    let h = match b.content {
                        Content::Replaced(_) => {
                            self.replaced_size(b, line.avail).1 + v_frame(&b.style, line.avail)
                        }
                        _ => self.measure_height(b, bw),
                    };
                    let outer = bw + m[LEFT] + m[RIGHT];
                    let sp = pending_space.map_or(0.0, |s| s.1);
                    if !line.is_empty() && line.width + sp + outer > line.avail {
                        wrap(&mut line, &mut open, &mut lines);
                        pending_space = None;
                    }
                    if let Some((sst, sw, sn)) = pending_space.take() {
                        line.push(" ", sst, sw, sn);
                    }
                    // CSS 2 §10.8.1: an inline-block's baseline is its last line box's;
                    // without line boxes it is the bottom margin edge. Form controls
                    // (which clip overflow) also align on their text, as in browsers.
                    let base = match &b.content {
                        Content::Inline(_) => {
                            let (bd, pd) = frame_of(&b.style, line.avail);
                            m[TOP] + h
                                - bd[BOTTOM]
                                - pd[BOTTOM]
                                - (b.style.line_height_px() - ascent(&b.style))
                        }
                        _ => m[TOP] + h + m[BOTTOM],
                    };
                    line.atoms.push(Atom {
                        b,
                        x: line.width + m[LEFT],
                        w: bw,
                        h,
                        m,
                        base,
                    });
                    line.width += outer;
                }
                Piece::Space(st, node) => {
                    if !line.is_empty() {
                        pending_space =
                            Some((st, self.env.measurer.measure(" ", FontSpec::of(st)), *node));
                    }
                }
                Piece::Break => {
                    wrap(&mut line, &mut open, &mut lines);
                    pending_space = None;
                }
            }
        }
        if !line.is_empty() || !line.decos.is_empty() || !open.is_empty() {
            wrap(&mut line, &mut open, &mut lines);
        }
        lines
    }
}

/// Distance from line-box top to baseline for a run (half-leading model, ascent ≈ 0.8em).
fn ascent(s: &ComputedStyle) -> f32 {
    (s.line_height_px() - s.font_size) / 2.0 + s.font_size * 0.8
}

#[derive(Debug, Clone)]
enum Piece<'a> {
    Word(String, &'a ComputedStyle, NodeId),
    Space(&'a ComputedStyle, NodeId),
    Break,
    Open(&'a ComputedStyle, NodeId),
    Close(&'a ComputedStyle),
    Atomic(&'a BlockNode<'a>),
}

/// Whitespace processing (CSS Text §4): collapse runs of spaces across element
/// boundaries for `normal`/`nowrap`, preserve spaces and newlines for `pre`.
fn pieces<'a>(items: &'a [InlineItem<'a>]) -> Vec<Piece<'a>> {
    let mut out = Vec::new();
    let mut last_space = true;
    for item in items {
        match item {
            InlineItem::Break => {
                out.push(Piece::Break);
                last_space = true;
            }
            InlineItem::Open(st, n) => out.push(Piece::Open(st, *n)),
            InlineItem::Close(st) => out.push(Piece::Close(st)),
            InlineItem::Atomic(b) => {
                out.push(Piece::Atomic(b));
                last_space = false;
            }
            InlineItem::Text(t, st, n) if st.white_space == WhiteSpace::Pre => {
                for (i, l) in t.split('\n').enumerate() {
                    if i > 0 {
                        out.push(Piece::Break);
                    }
                    if !l.is_empty() {
                        out.push(Piece::Word(l.replace('\t', "        "), st, *n));
                    }
                }
                last_space = false;
            }
            InlineItem::Text(t, st, n) => {
                let mut word = String::new();
                for ch in t.chars() {
                    if ch.is_ascii_whitespace() {
                        if !word.is_empty() {
                            out.push(Piece::Word(std::mem::take(&mut word), st, *n));
                        }
                        if !last_space {
                            out.push(Piece::Space(st, *n));
                        }
                        last_space = true;
                    } else {
                        word.push(ch);
                        last_space = false;
                    }
                }
                if !word.is_empty() {
                    out.push(Piece::Word(word, st, *n));
                }
            }
        }
    }
    out
}

#[derive(Debug, Clone)]
struct Run<'a> {
    text: String,
    node: NodeId,
    style: &'a ComputedStyle,
    x: f32,
    width: f32,
}

/// One line fragment of a decorated inline box.
#[derive(Debug, Clone)]
struct Deco<'a> {
    node: NodeId,
    style: &'a ComputedStyle,
    x0: f32,
    x1: f32,
    /// First / last fragment: only these get the inline-start / inline-end edge.
    starts: bool,
    ends: bool,
}

/// An atomic inline box placed on a line (`x` is its border-box start).
#[derive(Debug, Clone)]
struct Atom<'a> {
    b: &'a BlockNode<'a>,
    x: f32,
    w: f32,
    h: f32,
    m: Sides<f32>,
    /// Distance from the top margin edge to the box's baseline.
    base: f32,
}

#[derive(Debug, Clone, Default)]
struct Line<'a> {
    runs: Vec<Run<'a>>,
    decos: Vec<Deco<'a>>,
    atoms: Vec<Atom<'a>>,
    width: f32,
    /// Start of the free band (after left floats) and its width.
    left: f32,
    avail: f32,
}

fn same_paint(a: &ComputedStyle, b: &ComputedStyle) -> bool {
    FontSpec::of(a) == FontSpec::of(b)
        && a.color == b.color
        && a.underline == b.underline
        && a.line_height == b.line_height
        && a.link == b.link
}

impl<'a> Line<'a> {
    fn is_empty(&self) -> bool {
        self.runs.is_empty() && self.atoms.is_empty()
    }

    fn push(&mut self, text: &str, style: &'a ComputedStyle, w: f32, node: NodeId) {
        match self.runs.last_mut() {
            Some(last)
                if last.node == node
                    && same_paint(last.style, style)
                    && (last.x + last.width - self.width).abs() < 0.01 =>
            {
                last.text.push_str(text);
                last.width += w;
            }
            _ => self.runs.push(Run {
                text: text.to_owned(),
                node,
                style,
                x: self.width,
                width: w,
            }),
        }
        self.width += w;
    }
}

/// Lays out a styled tree into a viewport of `viewport_width` CSS px (no images).
pub fn layout(root: &StyledNode, viewport_width: f32, measurer: &dyn TextMeasurer) -> LayoutBox {
    layout_with(
        root,
        &LayoutEnv {
            viewport: (viewport_width, viewport_width * 0.75),
            measurer,
            images: &NoImages,
        },
    )
}

/// Lays out a styled tree with images and the full viewport size.
pub fn layout_with(root: &StyledNode, env: &LayoutEnv<'_>) -> LayoutBox {
    let tree = build(root, 0);
    let ctx = Ctx::new(env);
    ctx.block(&tree, 0.0, env.viewport.0, 0.0)
}

/// Used corner radius of a border box: percentages refer to the smaller side,
/// and the radius never exceeds half of it.
fn corner_radius(s: &ComputedStyle, rect: Rect) -> f32 {
    let half = rect.width.min(rect.height) / 2.0;
    s.border_radius
        .resolve(half * 2.0)
        .unwrap_or(0.0)
        .clamp(0.0, half.max(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sinter_dom::Document;

    fn run(html: &str, width: f32) -> LayoutBox {
        let doc = Document::parse_html(html);
        let styled = sinter_style::resolve(&doc);
        layout(&styled.root, width, &ApproxMeasurer)
    }

    fn texts(b: &LayoutBox, out: &mut Vec<(String, Rect)>) {
        if let BoxKind::Text { text, .. } = &b.kind {
            out.push((text.clone(), b.rect));
        }
        b.children.iter().for_each(|c| texts(c, out));
    }

    fn all_texts(html: &str, width: f32) -> Vec<(String, Rect)> {
        let mut t = Vec::new();
        texts(&run(html, width), &mut t);
        t
    }

    fn blocks(b: &LayoutBox, out: &mut Vec<Rect>) {
        if matches!(b.kind, BoxKind::Block { .. }) {
            out.push(b.rect);
        }
        b.children.iter().for_each(|c| blocks(c, out));
    }

    #[test]
    fn h1_margin_collapses_through_body() {
        let t = all_texts("<h1>Hello, sinter!</h1>", 800.0);
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].1.x, 8.0);
        // body's 8px collapses with h1's 21.44px: Safari/Chrome place the line box at 21.44.
        assert!((t[0].1.y - 21.44).abs() < 0.01, "y = {}", t[0].1.y);
    }

    #[test]
    fn sibling_margins_collapse() {
        let t = all_texts("<p>a</p><p>b</p>", 800.0);
        let gap = t[1].1.y - t[0].1.bottom();
        assert!((gap - 16.0).abs() < 0.01, "gap = {gap}");
    }

    #[test]
    fn padding_border_stop_collapse() {
        let t = all_texts("<div style='padding-top:1px'><p>a</p></div>", 800.0);
        // body margin 8 + padding 1 + p margin 16
        assert!((t[0].1.y - 25.0).abs() < 0.01, "y = {}", t[0].1.y);
    }

    #[test]
    fn wraps_lines_and_collapses_whitespace() {
        // Approx measurer: 8px per char at 16px. Content width 100 - 16 = 84px → 10 chars.
        let t = all_texts("<p>aaaa   bbbb\n cccc dddd</p>", 100.0);
        let lines: Vec<&str> = t.iter().map(|(s, _)| s.as_str()).collect();
        assert_eq!(lines, ["aaaa bbbb", "cccc dddd"]);
        assert!((t[1].1.y - t[0].1.y - 19.2).abs() < 0.01);
    }

    fn blocks_with_background(b: &LayoutBox, out: &mut Vec<(Rect, Sides<f32>)>) {
        if let BoxKind::Block {
            background,
            border_width,
            ..
        } = b.kind
            && !background.is_transparent()
        {
            out.push((b.rect, border_width));
        }
        for c in &b.children {
            blocks_with_background(c, out);
        }
    }

    #[test]
    fn decorated_inline_box_pads_and_slices_across_lines() {
        // ApproxMeasurer: 8px per char at 16px.
        let html = "<body style='margin:0'><p style='margin:0'>ab <code style='background:yellow;padding:0 4px;\
                    border:1px solid black;font-family:sans-serif'>cd ef</code> gh</p>";
        let tree = run(html, 1000.0);
        let mut decos = Vec::new();
        blocks_with_background(&tree, &mut decos);
        assert_eq!(decos.len(), 1);
        let (r, border) = decos[0];
        // "ab " = 24px, then 1px border + 4px padding before "cd".
        assert_eq!(r.x, 24.0);
        assert_eq!(r.width, 5.0 + 40.0 + 5.0);
        assert_eq!(border, [1.0; 4]);
        let texts = all_texts(html, 1000.0);
        let cd = texts.iter().find(|(t, _)| t.starts_with("cd")).unwrap();
        assert_eq!(cd.1.x, 29.0, "text starts after the inline-start edge");
        let gh = texts.iter().find(|(t, _)| t.contains("gh")).unwrap();
        assert_eq!(
            (gh.0.as_str(), gh.1.x),
            (" gh", 74.0),
            "run (with its leading space) follows the inline-end edge"
        );

        // Narrow: the box breaks between "cd" and "ef"; the first fragment loses
        // its right border, the second its left border.
        let tree = run(html, 60.0);
        let mut decos = Vec::new();
        blocks_with_background(&tree, &mut decos);
        assert_eq!(decos.len(), 2);
        assert_eq!((decos[0].1[RIGHT], decos[0].1[LEFT]), (0.0, 1.0));
        assert_eq!((decos[1].1[LEFT], decos[1].1[RIGHT]), (0.0, 1.0));
        assert!(decos[1].0.y > decos[0].0.y);
    }

    #[test]
    fn inline_styles_split_runs_on_one_line() {
        let t = all_texts("<p>a <b>bold</b> c</p>", 800.0);
        let s: Vec<&str> = t.iter().map(|(s, _)| s.as_str()).collect();
        assert_eq!(s, ["a ", "bold", " c"]);
        assert_eq!(t[0].1.y, t[1].1.y);
        assert!(t[1].1.x > t[0].1.x);
    }

    #[test]
    fn auto_margins_center_fixed_width() {
        let root = run(
            "<style>body{margin:0} div{width:200px;margin:0 auto;padding:10px;border:5px solid}</style><div>x</div>",
            800.0,
        );
        let mut b = Vec::new();
        blocks(&root, &mut b);
        let div = b
            .iter()
            .find(|r| (r.width - 230.0).abs() < 0.01)
            .expect("div border box 230px");
        assert!((div.x - 285.0).abs() < 0.01, "x = {}", div.x);
    }

    #[test]
    fn text_align_center_and_pre_and_br() {
        let t = all_texts("<p style='text-align:center'>ab</p>", 116.0);
        assert!((t[0].1.x - 50.0).abs() < 0.01, "x = {}", t[0].1.x);
        let t = all_texts("<pre>a  b\nc</pre>x<br>y", 800.0);
        let s: Vec<&str> = t.iter().map(|(s, _)| s.as_str()).collect();
        assert_eq!(s, ["a  b", "c", "x", "y"]);
    }

    #[test]
    fn list_markers() {
        let t = all_texts("<ol><li>one</li><li>two</li></ol>", 800.0);
        let s: Vec<&str> = t.iter().map(|(s, _)| s.as_str()).collect();
        assert_eq!(s, ["1.", "one", "2.", "two"]);
        assert!(t[0].1.x < t[1].1.x);
    }

    /// Border boxes of elements with an `id`, by id (ids are looked up in the DOM).
    fn by_id(html: &str, width: f32, images: &dyn ImageSizes) -> HashMap<String, Rect> {
        let doc = Document::parse_html(html);
        let styled = sinter_style::resolve(&doc);
        let root = layout_with(
            &styled.root,
            &LayoutEnv {
                viewport: (width, 600.0),
                measurer: &ApproxMeasurer,
                images,
            },
        );
        let mut out = HashMap::new();
        fn walk(b: &LayoutBox, doc: &Document, out: &mut HashMap<String, Rect>) {
            let node = match &b.kind {
                BoxKind::Block { node, .. } => *node,
                BoxKind::Image { node, .. } => Some(*node),
                BoxKind::Text { .. } => None,
            };
            if let Some(id) = node.and_then(|n| doc.attr(n, "id")) {
                out.entry(id.to_owned()).or_insert(b.rect);
            }
            b.children.iter().for_each(|c| walk(c, doc, out));
        }
        walk(&root, &doc, &mut out);
        out
    }

    const RESET: &str =
        "<style>body{margin:0;font:10px/10px sans-serif}div{box-sizing:border-box}</style>";

    #[test]
    fn flex_row_grows_and_centers() {
        let r = by_id(
            &format!(
                "{RESET}<div id=c style='display:flex;height:100px;align-items:center;gap:10px'>\
             <div id=a style='width:100px;height:20px'></div>\
             <div id=b style='flex:1;height:40px'></div></div>"
            ),
            400.0,
            &NoImages,
        );
        assert_eq!(r["a"].x, 0.0);
        assert_eq!(r["a"].y, 40.0);
        assert_eq!(r["b"].x, 110.0);
        assert_eq!(r["b"].width, 290.0);
        assert_eq!(r["b"].y, 30.0);
        assert_eq!(r["c"].height, 100.0);
    }

    #[test]
    fn flex_items_size_to_text_and_wrap() {
        let r = by_id(
            &format!(
                "{RESET}<div style='display:flex;flex-wrap:wrap;width:100px'>\
             <span id=a>aaaa</span><span id=b>bbbbbbbbbbbbbbbbb</span></div>"
            ),
            400.0,
            &NoImages,
        );
        assert_eq!(r["a"].width, 20.0);
        assert_eq!(r["b"].y, 10.0, "second item wraps to the next line");
    }

    #[test]
    fn grid_columns_and_spans() {
        let r = by_id(
            &format!(
                "{RESET}<div style='display:grid;grid-template-columns:100px 1fr 1fr;gap:10px'>\
             <div id=a style='height:20px'></div><div id=b></div><div id=c></div>\
             <div id=d style='grid-column:1 / -1;height:5px'></div></div>"
            ),
            320.0,
            &NoImages,
        );
        assert_eq!(r["a"].width, 100.0);
        assert_eq!((r["b"].x, r["b"].width), (110.0, 100.0));
        assert_eq!(r["c"].x, 220.0);
        assert_eq!((r["d"].y, r["d"].width), (30.0, 320.0));
    }

    #[test]
    fn named_grid_areas_and_calc() {
        let r = by_id(
            &format!(
                "{RESET}<div style='display:grid;grid-template:\"head head\" 30px \"nav main\" / 100px 1fr'>\
             <div id=m style='grid-area:main;height:20px'></div>\
             <div id=n style='grid-area:nav'></div><div id=h style='grid-area:head'></div></div>\
             <div style='display:flex'><div id=f style='width:calc(50% - 10px);height:1px'></div></div>\
             <div id=b style='width:min(100%, 90px);margin-left:calc(10% + 1px);height:1px'></div>"
            ),
            300.0,
            &NoImages,
        );
        assert_eq!((r["h"].x, r["h"].y, r["h"].width), (0.0, 0.0, 300.0));
        assert_eq!((r["n"].x, r["n"].y, r["n"].width), (0.0, 30.0, 100.0));
        assert_eq!((r["m"].x, r["m"].y, r["m"].width), (100.0, 30.0, 200.0));
        assert_eq!(r["f"].width, 140.0);
        assert_eq!((r["b"].x, r["b"].width), (31.0, 90.0));
    }

    #[test]
    fn floats_shorten_lines_and_clear() {
        let r = by_id(
            &format!(
                "{RESET}<div id=f style='float:left;width:50px;height:30px'></div>\
             <p id=p style='margin:0'>aa aa aa aa aa</p><div id=c style='clear:both'></div>"
            ),
            100.0,
            &NoImages,
        );
        assert_eq!((r["f"].x, r["f"].y), (0.0, 0.0));
        let t = all_texts(
            &format!(
                "{RESET}<div style='float:left;width:50px;height:30px'></div><p style='margin:0'>aa aa aa aa aa</p>"
            ),
            100.0,
        );
        assert!(t.iter().all(|(_, r)| r.y >= 30.0 || r.x >= 50.0), "{t:?}");
        assert!(r["c"].y >= 30.0);
    }

    #[test]
    fn absolute_and_relative_positioning() {
        let r = by_id(
            &format!(
                "{RESET}<div id=rel style='position:relative;left:5px;margin:20px;height:100px'>\
             <div id=abs style='position:absolute;right:0;bottom:0;width:10px;height:10px'></div></div>\
             <div id=fix style='position:fixed;top:0;left:0;right:0;height:8px'></div>"
            ),
            200.0,
            &NoImages,
        );
        assert_eq!((r["rel"].x, r["rel"].y), (25.0, 20.0));
        assert_eq!((r["abs"].x, r["abs"].y), (25.0 + 160.0 - 10.0, 110.0));
        assert_eq!((r["fix"].y, r["fix"].width), (0.0, 200.0));
    }

    struct FixedImages;
    impl ImageSizes for FixedImages {
        fn natural_size(&self, _: NodeId) -> Option<(f32, f32)> {
            Some((200.0, 100.0))
        }
    }

    #[test]
    fn images_and_inline_blocks_sit_on_lines() {
        let r = by_id(
            &format!(
                "{RESET}<p style='margin:0'>a <img id=i src=x.png> \
             <span id=ib style='display:inline-block;width:30px;height:20px'></span></p>\
             <img id=s src=y.png width=50><img id=m src=z.png style='display:block;max-width:100%'>"
            ),
            150.0,
            &FixedImages,
        );
        assert_eq!((r["i"].width, r["i"].height), (200.0, 100.0));
        assert_eq!(
            (r["i"].x, r["i"].y),
            (0.0, 10.0),
            "wide image wraps to line 2"
        );
        assert_eq!((r["ib"].width, r["ib"].height), (30.0, 20.0));
        assert!(
            r["ib"].y >= 100.0,
            "inline-block wraps below the wide image"
        );
        assert_eq!((r["s"].width, r["s"].height), (50.0, 25.0));
        assert_eq!((r["m"].width, r["m"].height), (150.0, 75.0));
    }

    #[test]
    fn second_paragraph_avoids_float() {
        let html = format!(
            "{RESET}<main><h1 style='margin:0'>T</h1><img id=f src=a.png style='float:right;width:100px;margin:0 0 8px 16px'>\
             <p style='margin:0 0 10px'>aa</p><p id=p2 style='margin:0'>bb bb bb bb bb bb bb bb bb bb bb bb bb bb</p></main>"
        );
        let t = {
            let doc = Document::parse_html(&html);
            let styled = sinter_style::resolve(&doc);
            let root = layout_with(
                &styled.root,
                &LayoutEnv {
                    viewport: (200.0, 600.0),
                    measurer: &ApproxMeasurer,
                    images: &FixedImages,
                },
            );
            let mut t = Vec::new();
            texts(&root, &mut t);
            t
        };
        // Float occupies x >= 100 for y in [10, 60 + 8).
        for (s, r) in &t {
            assert!(
                !(r.y < 68.0 && r.y + r.height > 10.0 && r.x + r.width > 84.0),
                "{s:?} {r:?} overlaps the float: {t:?}"
            );
        }
    }

    #[test]
    fn demo_page_text_avoids_float() {
        let html = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../sinter-shell/pages/layout-demo.html"
        ))
        .unwrap();
        let doc = Document::parse_html(&html);
        let styled = sinter_style::resolve_for_viewport(&doc, 900.0, 600.0);
        let root = layout_with(
            &styled.root,
            &LayoutEnv {
                viewport: (900.0, 600.0),
                measurer: &ApproxMeasurer,
                images: &FixedImages,
            },
        );
        let mut float = None;
        fn find(b: &LayoutBox, doc: &Document, out: &mut Option<Rect>) {
            if let BoxKind::Image { node, .. } = b.kind
                && doc.attr(node, "class") == Some("float")
            {
                *out = Some(b.rect);
            }
            b.children.iter().for_each(|c| find(c, doc, out));
        }
        find(&root, &doc, &mut float);
        let f = float.expect("float");
        let mut t = Vec::new();
        texts(&root, &mut t);
        for (s, r) in &t {
            assert!(
                !(r.y < f.bottom() && r.y + r.height > f.y && r.x + r.width > f.x),
                "{s:?} {r:?} overlaps {f:?}"
            );
        }
    }

    #[test]
    fn flex_intrinsic_width_includes_gaps() {
        let r = by_id(
            &format!(
                "{RESET}<div style='display:flex'><nav id=n style='display:flex;gap:10px;margin-left:auto'>\
             <a id=a>aa</a><a id=b>bb</a></nav></div>"
            ),
            200.0,
            &NoImages,
        );
        assert_eq!(r["n"].width, 30.0);
        assert_eq!(r["b"].x + r["b"].width, 200.0);
    }

    #[test]
    fn hidden_boxes_keep_space_but_do_not_paint() {
        let t = all_texts(
            &format!(
                "{RESET}<p style='margin:0;visibility:hidden'>gone <b style='visibility:visible'>shown</b></p><p style='margin:0'>after</p>"
            ),
            400.0,
        );
        let words: Vec<&str> = t.iter().map(|(s, _)| s.trim()).collect();
        assert_eq!(words, ["shown", "after"]);
        assert_eq!(t[1].1.y, 10.0, "hidden paragraph still takes its line");
    }

    #[test]
    fn centered_flex_column_item_with_nowrap_text() {
        for (ws, mw) in [
            ("normal", ""),
            ("nowrap", ""),
            ("normal", "max-width:100%;"),
            ("nowrap", "max-width:100%;"),
        ] {
            let r = by_id(
                &format!(
                    "{RESET}<a style='display:flex;flex-direction:column;align-items:center;width:100px'>\
                 <span id=n style='display:block;{mw}white-space:{ws};text-align:center'>abcd</span></a>"
                ),
                400.0,
                &NoImages,
            );
            assert_eq!(
                (r["n"].x, r["n"].width),
                (40.0, 20.0),
                "white-space: {ws} {mw}"
            );
        }
    }

    #[test]
    fn tables_shrink_to_fit_and_place_cells_in_columns() {
        let r = by_id(
            &format!(
                "{RESET}<style>td{{padding:0}}</style><table id=t style='border-spacing:4px'>\
                 <tr><td id=a>aa</td><td id=b>bbbb</td></tr>\
                 <tr><td id=c colspan=2>cc</td></tr></table>"
            ),
            400.0,
            &NoImages,
        );
        // Columns 10 and 20 wide, 4px spacing between and around nothing (gap only).
        assert_eq!(r["t"].width, 34.0);
        assert_eq!((r["a"].x, r["a"].width), (0.0, 10.0));
        assert_eq!((r["b"].x, r["b"].width), (14.0, 20.0));
        assert_eq!((r["c"].x, r["c"].y, r["c"].width), (0.0, 14.0, 34.0));
    }

    #[test]
    fn floated_tables_keep_their_width() {
        let r = by_id(
            &format!(
                "{RESET}<style>td{{padding:0}}</style><div><table id=t class=infobox style='float:right;width:200px;border-spacing:0'>\
                 <tr><td id=a>aa</td><td>bbbb</td></tr></table><p id=p>text</p></div>"
            ),
            400.0,
            &NoImages,
        );
        assert_eq!((r["t"].x, r["t"].width), (200.0, 200.0));
    }

    #[test]
    fn before_and_after_generate_inline_content() {
        let r = by_id(
            &format!(
                "{RESET}<style>.x::before{{content:'a'}} .x:after{{content:attr(data-z)}}\
                 .y::before{{content:'';display:block;width:30px;height:7px}}\
                 .n::before{{content:none}}</style>\
                 <div id=d class=x data-z=cd style='display:inline-block'>b</div>\
                 <div id=y class=y></div><div id=n class=n style='display:inline-block'>b</div>"
            ),
            400.0,
            &NoImages,
        );
        assert_eq!(r["d"].width, 20.0, "'a' + 'b' + 'cd' at 5px per character");
        assert_eq!(
            r["y"].height, 7.0,
            "an empty block ::before still makes a box"
        );
        assert_eq!(r["n"].width, 5.0);
    }
}
