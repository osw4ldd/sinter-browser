//! Style resolution for sinter.
//!
//! WebKit counterpart: `Source/WebCore/style` (`Style::TreeResolver`,
//! `Style::Resolver`, `ElementRuleCollector`, `RenderStyle`) and the UA sheet `html.css`.
//!
//! Pipeline: parse the UA sheet + every `<style>` element + `style=""` attributes,
//! match selectors per element, sort by (origin/importance, specificity, order),
//! apply declarations on top of the inherited parent style.
#![forbid(unsafe_code)]

pub mod background;
pub mod boxes;
mod calc;
mod cascade;
pub mod css;
pub mod fonts;
pub mod forms;
pub mod grid_areas;
pub mod media;
mod rules;
pub mod selector;
mod sheet_cache;
pub mod supports;
pub mod table;
pub mod values;
mod vars;

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::OnceLock;

pub use boxes::{
    Align, BoxProps, BoxSizing, Breadth, Clear, FlexDirection, FlexWrap, Float, GridLine,
    GridTemplate, Position, Track,
};
pub use calc::Calc;
use css::{Declaration, Rule, Value};
use rules::RuleIndex;
use selector::Selector;
use sinter_dom::{Document, NodeId, NodeKind};
pub use values::{Color, Length, Units};
use values::{parse_color, parse_length, parse_px};

/// Computed `display` (subset; table boxes lay out as blocks).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Display {
    Block,
    ListItem,
    Inline,
    /// Atomic inline-level box with a flow (`inline-block`), flex or grid inside.
    InlineBlock,
    InlineFlex,
    InlineGrid,
    Flex,
    Grid,
    /// `display: table`: laid out as a grid whose cells get explicit placements
    /// from the HTML table model (see [`table`]).
    Table,
    /// `display: contents` (also table rows and row groups): the element
    /// generates no box; its children take its place.
    Contents,
    None,
}

impl Display {
    pub fn is_block_level(self) -> bool {
        matches!(
            self,
            Display::Block | Display::ListItem | Display::Flex | Display::Grid | Display::Table
        )
    }

    /// Atomic inline-level box (`inline-block`, `inline-flex`, `inline-grid`).
    pub fn is_atomic_inline(self) -> bool {
        matches!(
            self,
            Display::InlineBlock | Display::InlineFlex | Display::InlineGrid
        )
    }

    pub fn is_flex(self) -> bool {
        matches!(self, Display::Flex | Display::InlineFlex)
    }

    pub fn is_grid(self) -> bool {
        matches!(self, Display::Grid | Display::InlineGrid | Display::Table)
    }

    /// CSS Display §2.7 blockification (flex/grid items, floats, absolute boxes).
    pub fn blockified(self) -> Display {
        match self {
            Display::Inline | Display::InlineBlock => Display::Block,
            Display::InlineFlex => Display::Flex,
            Display::InlineGrid => Display::Grid,
            d => d,
        }
    }
}

/// `list-style-type` markers (other counter styles fall back to `disc` or `decimal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListStyle {
    None,
    Disc,
    Circle,
    Square,
    Decimal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FontFamily {
    Serif,
    SansSerif,
    Monospace,
    /// A list naming specific families (see [`fonts::FamilyId`]).
    Named(fonts::FamilyId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhiteSpace {
    Normal,
    Pre,
    NoWrap,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LineHeight {
    Normal,
    /// Unitless multiplier (inherited as the factor).
    Factor(f32),
    Px(f32),
}

/// Which color schemes the page supports (`<meta name=color-scheme>` / `color-scheme`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorScheme {
    /// Page did not opt in: render with the light (default) scheme.
    #[default]
    Normal,
    /// Page supports both; follow the OS.
    LightDark,
    Dark,
}

/// Index order for box-side arrays: top, right, bottom, left.
pub type Sides<T> = [T; 4];
pub const TOP: usize = 0;
pub const RIGHT: usize = 1;
pub const BOTTOM: usize = 2;
pub const LEFT: usize = 3;

/// SVG paint (`fill`, `stroke`) of inline drawings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SvgPaint {
    /// Not set: the SVG default applies.
    Initial,
    None,
    Color(Color),
    /// The element's own `color`.
    CurrentColor,
    /// `url(#…)`: left to the SVG renderer.
    Reference,
}

/// Computed values for one element (text nodes share their parent's).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ComputedStyle {
    pub display: Display,
    // Inherited.
    pub color: Color,
    pub font_size: f32,
    pub font_weight: u16,
    pub italic: bool,
    pub font_family: FontFamily,
    pub line_height: LineHeight,
    pub text_align: TextAlign,
    pub white_space: WhiteSpace,
    /// `text-decoration: underline` propagated to descendants.
    pub underline: bool,
    /// `visibility: visible` (inherited); hidden boxes keep their space but do not paint.
    pub visible: bool,
    /// `pointer-events` other than `none` (inherited).
    pub pointer_events: bool,
    /// `list-style-type` (inherited).
    pub list_style: ListStyle,
    /// SVG `fill` and `stroke` (inherited).
    pub fill: SvgPaint,
    pub stroke: SvgPaint,
    // Not inherited.
    pub background: Color,
    pub margin: Sides<Length>,
    pub padding: Sides<Length>,
    pub border_width: Sides<f32>,
    pub border_color: Sides<Color>,
    /// `border-radius` (one radius for all corners; `%` of the smaller side).
    pub border_radius: Length,
    /// Index into [`StyledDocument::backgrounds`].
    pub background_image: Option<u32>,
    pub width: Length,
    pub height: Length,
    pub max_width: Option<Length>,
    /// `opacity`, 0 to 1.
    pub opacity: f32,
    /// Positioning, sizing, flexbox and grid properties.
    pub boxes: BoxProps,
    /// Nearest ancestor-or-self hyperlink (`<a href>`, `<area href>`). Not a CSS
    /// property: inherited navigation context carried with the style for convenience.
    pub link: Option<NodeId>,
}

impl ComputedStyle {
    /// Initial values (also the style of the document node).
    pub const INITIAL: ComputedStyle = ComputedStyle {
        display: Display::Block,
        color: Color::CanvasText,
        font_size: 16.0,
        font_weight: 400,
        italic: false,
        font_family: FontFamily::Serif,
        line_height: LineHeight::Normal,
        text_align: TextAlign::Left,
        white_space: WhiteSpace::Normal,
        underline: false,
        visible: true,
        pointer_events: true,
        list_style: ListStyle::Disc,
        fill: SvgPaint::Initial,
        stroke: SvgPaint::Initial,
        background: Color::TRANSPARENT,
        margin: [Length::Px(0.0); 4],
        padding: [Length::Px(0.0); 4],
        border_width: [0.0; 4],
        border_color: [Color::CurrentColor; 4],
        border_radius: Length::Px(0.0),
        background_image: None,
        width: Length::Auto,
        height: Length::Auto,
        max_width: None,
        opacity: 1.0,
        boxes: BoxProps::INITIAL,
        link: None,
    };

    fn inherit(parent: &ComputedStyle) -> Self {
        ComputedStyle {
            display: Display::Inline,
            color: parent.color,
            font_size: parent.font_size,
            font_weight: parent.font_weight,
            italic: parent.italic,
            font_family: parent.font_family,
            line_height: parent.line_height,
            text_align: parent.text_align,
            white_space: parent.white_space,
            underline: parent.underline,
            visible: parent.visible,
            pointer_events: parent.pointer_events,
            list_style: parent.list_style,
            fill: parent.fill,
            stroke: parent.stroke,
            link: parent.link,
            ..ComputedStyle::INITIAL
        }
    }

    /// Used line height in px.
    pub fn line_height_px(&self) -> f32 {
        match self.line_height {
            LineHeight::Normal => self.font_size * 1.2,
            LineHeight::Factor(f) => self.font_size * f,
            LineHeight::Px(p) => p,
        }
    }
}

/// What a styled node is.
#[derive(Debug, Clone, PartialEq)]
pub enum StyledKind {
    Element(String),
    /// Raw text; whitespace processing happens in layout (depends on `white-space`).
    Text(String),
}

/// A node of the styled tree (`display: none` subtrees are pruned).
#[derive(Debug, Clone)]
pub struct StyledNode {
    pub node: NodeId,
    pub kind: StyledKind,
    pub style: ComputedStyle,
    /// List marker text for `display: list-item` (`•`, `1.`…).
    pub marker: Option<String>,
    pub children: Vec<StyledNode>,
}

/// Result of style resolution for a document.
#[derive(Debug, Clone)]
pub struct StyledDocument {
    pub root: StyledNode,
    pub color_scheme: ColorScheme,
    /// Background images referenced by [`ComputedStyle::background_image`].
    pub backgrounds: Vec<background::Background>,
    /// `@font-face` rules of the author style sheets that apply.
    pub font_faces: Vec<fonts::FontFace>,
    /// For [`Document::set_style_inputs`].
    pub inputs: sinter_dom::StyleInputs,
    /// Selectors (UA and author) whose matching depends on the interaction
    /// state; see [`StateRules::affected`].
    pub state_rules: Arc<StateRules>,
}

/// The selectors that follow `:hover`, `:focus`… Used to decide whether an
/// interaction-state change needs a restyle.
#[derive(Debug, Clone, Default)]
pub struct StateRules {
    selectors: Vec<Selector>,
    /// Some selector depends on the state outside its subject compound
    /// (`.menu:hover .item`, `:has(:focus)`): any element may be affected.
    deep: bool,
}

impl StateRules {
    fn collect<'a>(rules: impl Iterator<Item = &'a Rule>) -> Self {
        let mut out = StateRules::default();
        for rule in rules {
            for sel in &rule.selectors {
                if let Some(dep) = sel.state_dependency() {
                    out.deep |= !dep.subject_only;
                    out.selectors.push(sel.clone());
                }
            }
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        self.selectors.is_empty()
    }

    /// Whether switching `doc` from interaction state `old` to `new` changes
    /// which elements any state selector matches. Leaves `doc` in state `new`.
    pub fn affected(
        &self,
        doc: &mut Document,
        old: sinter_dom::ElementState,
        new: sinter_dom::ElementState,
    ) -> bool {
        if old == new || self.selectors.is_empty() {
            doc.set_state(new);
            return false;
        }
        let candidates: Vec<NodeId> = if self.deep {
            doc.elements().collect()
        } else {
            // Only elements whose own state flips can change: the ancestor
            // chains of the old and new hover/active/focus targets.
            let mut set = Vec::new();
            for n in [
                old.hover, new.hover, old.active, new.active, old.focus, new.focus,
            ]
            .into_iter()
            .flatten()
            {
                let mut cur = Some(n);
                while let Some(e) = cur {
                    if !set.contains(&e) {
                        set.push(e);
                    }
                    cur = doc.parent_element(e);
                }
            }
            set
        };
        let check = |doc: &Document| -> Vec<bool> {
            candidates
                .iter()
                .flat_map(|&e| {
                    self.selectors.iter().map(move |s| {
                        if let Some(which) = s.element() {
                            s.matches_element(doc, e, which)
                        } else {
                            s.matches(doc, e)
                        }
                    })
                })
                .collect()
        };
        doc.set_state(old);
        let before = check(doc);
        doc.set_state(new);
        before != check(doc)
    }
}

fn ua_rules() -> &'static [Arc<Rule>] {
    static UA: OnceLock<Arc<[Arc<Rule>]>> = OnceLock::new();
    UA.get_or_init(|| sheet_cache::rules(include_str!("ua.css")))
}

fn ua_index() -> &'static RuleIndex {
    static INDEX: OnceLock<RuleIndex> = OnceLock::new();
    INDEX.get_or_init(|| RuleIndex::new(ua_rules(), false))
}

/// The rank of each author rule's cascade layer: later layers win, rules outside
/// layers win over all of them (CSS Cascade 5 §6.4).
fn layer_ranks(author: &[Arc<Rule>]) -> Vec<u32> {
    // Every layer and its enclosing ones, by first appearance.
    let mut seen: HashMap<&str, u32> = HashMap::new();
    for name in author.iter().filter_map(|r| r.layer.as_deref()) {
        for end in name.match_indices('.').map(|(i, _)| i).chain([name.len()]) {
            let next = seen.len() as u32;
            seen.entry(&name[..end]).or_insert(next);
        }
    }
    let mut names: Vec<&str> = seen.keys().copied().collect();
    // Layers compare by their outermost difference; one that contains the other
    // comes after it, because rules outside nested layers win.
    names.sort_by_cached_key(|name| {
        name.match_indices('.')
            .map(|(i, _)| i)
            .chain([name.len()])
            .map(|end| seen[&name[..end]])
            .chain([u32::MAX])
            .collect::<Vec<u32>>()
    });
    let ranks: HashMap<&str, u32> = names.iter().zip(0..).map(|(n, i)| (*n, i)).collect();
    author
        .iter()
        .map(|r| r.layer.as_deref().map_or(UNLAYERED, |l| ranks[l]))
        .collect()
}

const UNLAYERED: u32 = u32::MAX;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Level {
    UaNormal,
    AuthorNormal,
    AuthorImportant,
    UaImportant,
}

struct Resolver<'d> {
    doc: &'d Document,
    rules: Arc<cascade::Cascade>,
    units: Units,
    /// Grid placements of table cells and captions, filled when their table is styled.
    table_cells: HashMap<NodeId, table::Place>,
    /// Custom properties of the element being styled, inherited by its children.
    vars: Rc<vars::Vars>,
    ancestors: rules::Ancestors,
    /// Topmost elements with `display: none`.
    hidden: HashSet<NodeId>,
    backgrounds: std::cell::RefCell<Vec<background::Background>>,
}

impl Resolver<'_> {
    fn matched<'r>(&'r self, el: NodeId, inline: &'r [Declaration]) -> Vec<&'r Declaration> {
        self.cascade(el, inline, None)
    }

    /// Declarations that apply to `el` (or its pseudo-element `which`), in cascade order.
    fn cascade<'r>(
        &'r self,
        el: NodeId,
        inline: &'r [Declaration],
        which: Option<selector::PseudoElement>,
    ) -> Vec<&'r Declaration> {
        // Sorted by origin and importance, layer, specificity, order.
        type Rank = (Level, u32, u32, u32);
        let mut out: Vec<(Rank, &Declaration)> = Vec::new();
        let ua: &[Arc<Rule>] = if which.is_none() { ua_rules() } else { &[] };
        let author_index = match which {
            None => &self.rules.index,
            Some(_) => &self.rules.pseudo_index,
        };
        for (rules, index, is_ua) in [
            (ua, ua_index(), true),
            (&self.rules.author, author_index, false),
        ] {
            if rules.is_empty() {
                continue;
            }
            for (r, spec) in index.matching(rules, self.doc, el, which, Some(&self.ancestors)) {
                let layer = if is_ua {
                    0
                } else {
                    self.rules.layers[r as usize]
                };
                for d in &rules[r as usize].declarations {
                    let (level, layer) = match (is_ua, d.important) {
                        (true, false) => (Level::UaNormal, layer),
                        (false, false) => (Level::AuthorNormal, layer),
                        // Important declarations win in the reverse order of layers.
                        (false, true) => (Level::AuthorImportant, UNLAYERED - layer),
                        (true, true) => (Level::UaImportant, layer),
                    };
                    out.push(((level, layer, spec, r), d));
                }
            }
        }
        for d in inline {
            let level = if d.important {
                Level::AuthorImportant
            } else {
                Level::AuthorNormal
            };
            out.push(((level, u32::MAX, u32::MAX, 0), d));
        }
        out.sort_by_key(|(k, _)| *k); // stable: declaration order kept within a rule
        out.into_iter().map(|(_, d)| d).collect()
    }

    fn style_element(&mut self, el: NodeId, parent: &ComputedStyle) -> ComputedStyle {
        let inline = self
            .doc
            .attr(el, "style")
            .map(css::parse_declaration_list)
            .unwrap_or_default();
        let decls = self.matched(el, &inline);
        let vars = vars::Vars::cascade(&self.vars, &decls);
        let decls = vars.apply(&decls);
        let decls: Vec<&Declaration> = decls.iter().map(Cow::as_ref).collect();
        let mut s = ComputedStyle::inherit(parent);
        self.apply_presentational_hints(el, &mut s);
        self.apply_all(&mut s, parent, &decls);
        settle_opacity(&mut s, &decls);
        self.apply_background(&mut s, &decls);
        if self.doc.parent_element(el).is_none() {
            self.units.rem = s.font_size;
        }
        if matches!(self.doc.local_name(el), Some("a" | "area"))
            && self.doc.attr(el, "href").is_some()
        {
            s.link = Some(el);
        }
        self.vars = vars;
        s
    }

    /// Styles `el`'s `::before` / `::after` box (`None` when it generates none:
    /// no matching rule, `content: none | normal`, or `display: none`).
    /// `content` supports strings, `attr()`, quotes; counters and images are empty.
    fn style_pseudo(
        &mut self,
        el: NodeId,
        which: selector::PseudoElement,
        element_style: &ComputedStyle,
    ) -> Option<StyledNode> {
        let decls = self.cascade(el, &[], Some(which));
        let decls = vars::Vars::cascade(&self.vars, &decls).apply(&decls);
        let decls: Vec<&Declaration> = decls.iter().map(Cow::as_ref).collect();
        let content = decls.iter().rev().find(|d| d.name == "content")?;
        let mut text = String::new();
        for v in &content.value {
            match v {
                Value::Str(s) => text.push_str(s),
                Value::Function(f, args) if f == "attr" => {
                    if let Some(Value::Ident(name)) = args.first() {
                        text.push_str(self.doc.attr(el, name).unwrap_or(""));
                    }
                }
                Value::Ident(k) if k == "open-quote" => text.push('\u{201C}'),
                Value::Ident(k) if k == "close-quote" => text.push('\u{201D}'),
                Value::Ident(k) if k == "none" || k == "normal" => return None,
                _ => {}
            }
        }
        let mut s = ComputedStyle::inherit(element_style);
        self.apply_all(&mut s, element_style, &decls);
        settle_opacity(&mut s, &decls);
        self.apply_background(&mut s, &decls);
        if s.display == Display::None {
            return None;
        }
        let b = &mut s.boxes;
        if b.is_out_of_flow() {
            b.float = Float::None;
        }
        if b.is_out_of_flow()
            || b.float != Float::None
            || element_style.display.is_flex()
            || element_style.display.is_grid()
        {
            s.display = s.display.blockified();
        }
        let name = match which {
            selector::PseudoElement::Before => "::before",
            selector::PseudoElement::After => "::after",
        };
        let children = if text.is_empty() {
            Vec::new()
        } else {
            vec![StyledNode {
                node: el,
                kind: StyledKind::Text(text),
                style: s,
                marker: None,
                children: Vec::new(),
            }]
        };
        Some(StyledNode {
            node: el,
            kind: StyledKind::Element(name.to_owned()),
            style: s,
            marker: None,
            children,
        })
    }

    fn apply_presentational_hints(&self, el: NodeId, s: &mut ComputedStyle) {
        // Presentational hints (HTML §15.4.3): lowest author precedence.
        for (name, paint) in [("fill", &mut s.fill), ("stroke", &mut s.stroke)] {
            if let Some(v) = self.doc.attr(el, name)
                && let Some(d) = css::parse_declaration_list(&format!("{name}:{v}")).first()
                && let Some(p) = svg_paint(&d.value)
            {
                *paint = p;
            }
        }
        if matches!(
            self.doc.local_name(el),
            Some(
                "img"
                    | "svg"
                    | "video"
                    | "canvas"
                    | "iframe"
                    | "embed"
                    | "object"
                    | "table"
                    | "td"
                    | "th"
            )
        ) {
            let dim = |name| {
                let v = self.doc.attr(el, name)?.trim().trim_end_matches("px");
                if let Some(p) = v.strip_suffix('%') {
                    return p.parse::<f32>().ok().map(|p| Length::Percent(p / 100.0));
                }
                // SVG lengths may have units.
                if let Some(e) = v.strip_suffix("em").filter(|_| !v.ends_with("rem")) {
                    return e.parse::<f32>().ok().map(|e| Length::Px(e * s.font_size));
                }
                v.parse::<f32>().ok().filter(|n| *n >= 0.0).map(Length::Px)
            };
            let (w, h) = (dim("width"), dim("height"));
            s.width = w.unwrap_or(s.width);
            s.height = h.unwrap_or(s.height);
        }
    }

    /// Applies cascaded declarations to `s` (font size first, since `em` depends on it).
    fn apply_all(&self, s: &mut ComputedStyle, parent: &ComputedStyle, decls: &[&Declaration]) {
        // Pass 1: font-size first, since `em` in every other property depends on it.
        for d in decls
            .iter()
            .filter(|d| d.name == "font-size" || d.name == "font")
        {
            apply(s, parent, &self.units, d);
        }
        for d in decls
            .iter()
            .filter(|d| d.name != "font-size" && d.name != "font")
        {
            apply(s, parent, &self.units, d);
        }
        for c in &mut s.border_color {
            if *c == Color::CurrentColor {
                *c = s.color;
            }
        }
        if s.background == Color::CurrentColor {
            s.background = s.color;
        }
    }

    /// Records the background image of `s` from its declarations, if any.
    fn apply_background(&self, s: &mut ComputedStyle, decls: &[&Declaration]) {
        let color = match s.background {
            Color::CurrentColor => s.color,
            c => c,
        };
        let bg = if let Some(mask) = background::mask(decls, color, s.font_size, &self.units) {
            s.background = Color::TRANSPARENT;
            Some(mask)
        } else if decls.iter().any(|d| d.name.starts_with("background")) {
            background::from_declarations(decls, s.font_size, &self.units)
        } else {
            None
        };
        if let Some(bg) = bg {
            let mut all = self.backgrounds.borrow_mut();
            s.background_image = Some(all.len() as u32);
            all.push(bg);
        }
    }

    fn style_node(&mut self, id: NodeId, parent: &ComputedStyle) -> Option<StyledNode> {
        let inherited = (self.vars.clone(), self.ancestors);
        let styled = self.style_subtree(id, parent);
        (self.vars, self.ancestors) = inherited;
        styled
    }

    /// Styles `id` and its descendants; leaves `vars` and `ancestors` at those of `id`.
    fn style_subtree(&mut self, id: NodeId, parent: &ComputedStyle) -> Option<StyledNode> {
        let node = self.doc.node(id);
        let (kind, style) = match &node.kind {
            NodeKind::Document => (StyledKind::Element(String::new()), ComputedStyle::INITIAL),
            NodeKind::Element { local_name, .. } => {
                let s = self.style_element(id, parent);
                (StyledKind::Element(local_name.clone()), s)
            }
            NodeKind::Text(t) => {
                return Some(StyledNode {
                    node: id,
                    kind: StyledKind::Text(t.clone()),
                    style: *parent,
                    marker: None,
                    children: Vec::new(),
                });
            }
            NodeKind::Doctype { .. } | NodeKind::Comment(_) => return None,
        };
        if style.display == Display::None {
            if !self.used_unrendered(id) {
                self.hidden.insert(id);
            }
            return None;
        }
        let mut style = style;
        let b = &mut style.boxes;
        if b.is_out_of_flow() {
            b.float = Float::None;
        }
        if b.is_out_of_flow()
            || b.float != Float::None
            || parent.display.is_flex()
            || parent.display.is_grid()
        {
            style.display = style.display.blockified();
        }
        // `overflow` on the root or body applies to the viewport (CSS Overflow 3 §3.3),
        // which already scrolls: their boxes must not clip the page.
        if matches!(self.doc.local_name(id), Some("html" | "body")) {
            style.boxes.overflow_clip = false;
        }
        if style.display == Display::Table {
            let t = table::form(self.doc, id);
            table::apply_to_table(&mut style, &t, self.doc.attr(id, "cellspacing"));
            self.table_cells.extend(t.places);
        }
        if let Some(p) = self.table_cells.get(&id) {
            table::apply_to_cell(&mut style, p);
        }
        let marker = (style.display == Display::ListItem)
            .then(|| self.marker_for(id, style.list_style))
            .flatten();
        self.ancestors.add(self.doc, id);
        let mut children: Vec<StyledNode> = node
            .children
            .iter()
            .filter_map(|&c| self.style_node(c, &style))
            .collect();
        if let Some(synthetic) = forms::control_children(self.doc, id, &style) {
            children = synthetic;
        }
        let generates = self.rules.has_pseudos
            && !matches!(
                self.doc.local_name(id),
                Some("img" | "input" | "select" | "textarea" | "br" | "video" | "iframe") | None
            );
        if generates {
            if let Some(b) = self.style_pseudo(id, selector::PseudoElement::Before, &style) {
                children.insert(0, b);
            }
            if let Some(a) = self.style_pseudo(id, selector::PseudoElement::After, &style) {
                children.push(a);
            }
        }
        Some(StyledNode {
            node: id,
            kind,
            style,
            marker,
            children,
        })
    }

    /// Whether an element that is not rendered gives its parent content or shape.
    fn used_unrendered(&self, id: NodeId) -> bool {
        matches!(
            self.doc.local_name(id),
            Some(
                "option"
                    | "optgroup"
                    | "source"
                    | "track"
                    | "param"
                    | "caption"
                    | "colgroup"
                    | "col"
                    | "thead"
                    | "tbody"
                    | "tfoot"
                    | "tr"
                    | "td"
                    | "th"
            )
        )
    }

    fn marker_for(&self, li: NodeId, style: ListStyle) -> Option<String> {
        Some(match style {
            ListStyle::None => return None,
            ListStyle::Disc => "•".to_owned(),
            ListStyle::Circle => "◦".to_owned(),
            ListStyle::Square => "▪".to_owned(),
            ListStyle::Decimal => {
                let start = self
                    .doc
                    .parent_element(li)
                    .filter(|&p| self.doc.local_name(p) == Some("ol"))
                    .and_then(|p| self.doc.attr(p, "start"))
                    .and_then(|v| v.trim().parse::<i64>().ok())
                    .unwrap_or(1);
                let index = self
                    .doc
                    .preceding_element_siblings(li)
                    .filter(|&s| self.doc.local_name(s) == Some("li"))
                    .count() as i64;
                format!("{}.", start + index)
            }
        })
    }
}

fn color_scheme_of(doc: &Document, rules: &cascade::Cascade) -> ColorScheme {
    let from_words = |s: &str| {
        let words: Vec<&str> = s.split_ascii_whitespace().collect();
        match (words.contains(&"light"), words.contains(&"dark")) {
            (true, true) => ColorScheme::LightDark,
            (false, true) => ColorScheme::Dark,
            _ => ColorScheme::Normal,
        }
    };
    let meta = doc
        .elements()
        .filter(|&e| doc.local_name(e) == Some("meta"))
        .find(|&e| {
            doc.attr(e, "name")
                .is_some_and(|n| n.eq_ignore_ascii_case("color-scheme"))
        })
        .and_then(|e| doc.attr(e, "content"))
        .map(from_words);
    let root = doc.elements().next();
    let css = root.and_then(|root| {
        rules
            .index
            .matching(&rules.author, doc, root, None, None)
            .iter()
            .flat_map(|(r, _)| &rules.author[*r as usize].declarations)
            .rfind(|d| d.name == "color-scheme")
            .map(|d| {
                let words: Vec<String> = d
                    .value
                    .iter()
                    .filter_map(|v| {
                        if let Value::Ident(i) = v {
                            Some(i.clone())
                        } else {
                            None
                        }
                    })
                    .collect();
                from_words(&words.join(" "))
            })
    });
    css.or(meta).unwrap_or_default()
}

/// Resolves computed styles for the whole document with the default viewport.
pub fn resolve(doc: &Document) -> StyledDocument {
    resolve_for_viewport(doc, 1024.0, 768.0)
}

/// Resolves computed styles; `vw`/`vh` resolve against the given viewport (CSS px).
pub fn resolve_for_viewport(doc: &Document, viewport_w: f32, viewport_h: f32) -> StyledDocument {
    resolve_with_sheets(doc, viewport_w, viewport_h, &HashMap::new())
}

/// Whether `el` is a `<link>` that loads a stylesheet for screen media.
fn is_stylesheet_link(doc: &Document, el: NodeId) -> bool {
    doc.local_name(el) == Some("link")
        && doc.attr(el, "rel").is_some_and(|r| {
            r.split_ascii_whitespace()
                .any(|t| t.eq_ignore_ascii_case("stylesheet"))
        })
        && !doc.attr(el, "rel").is_some_and(|r| {
            r.split_ascii_whitespace()
                .any(|t| t.eq_ignore_ascii_case("alternate"))
        })
        && doc.attr(el, "media").is_none_or(|m| {
            let m = m.trim().to_ascii_lowercase();
            m.is_empty()
                || m.split(',')
                    .any(|q| matches!(q.trim(), "all" | "screen") || q.contains("screen and"))
        })
}

/// `<link rel=stylesheet>` elements and their raw `href`, in document order.
pub fn stylesheet_links(doc: &Document) -> Vec<(NodeId, String)> {
    doc.elements()
        .filter(|&e| is_stylesheet_link(doc, e))
        .filter_map(|e| Some((e, doc.attr(e, "href")?.trim().to_owned())))
        .filter(|(_, h)| !h.is_empty())
        .collect()
}

/// Like [`resolve_for_viewport`], with the fetched text of external stylesheets
/// keyed by their `<link>` element. Sheets apply in document order together
/// with `<style>` elements.
pub fn resolve_with_sheets(
    doc: &Document,
    viewport_w: f32,
    viewport_h: f32,
    external: &HashMap<NodeId, String>,
) -> StyledDocument {
    let viewport = media::Viewport {
        width: viewport_w,
        height: viewport_h,
    };
    let sheets: Vec<sheet_cache::Rules> = doc
        .elements()
        .filter(|&e| matches!(doc.local_name(e), Some("style" | "link")))
        .filter(|&e| {
            doc.attr(e, "media")
                .is_none_or(|m| media::MediaList::parse(m).matches(viewport))
        })
        .filter_map(|e| match doc.local_name(e) {
            Some("style") => Some(sheet_cache::rules(&doc.text_content(e))),
            _ => external.get(&e).map(|text| sheet_cache::rules(text)),
        })
        .collect();
    let rules = cascade::Cascade::of(sheets, viewport);
    let color_scheme = color_scheme_of(doc, &rules);
    let mut r = Resolver {
        doc,
        units: Units {
            rem: 16.0,
            vw: viewport_w,
            vh: viewport_h,
        },
        table_cells: HashMap::new(),
        rules,
        vars: Rc::default(),
        ancestors: Default::default(),
        hidden: HashSet::new(),
        backgrounds: std::cell::RefCell::new(Vec::new()),
    };
    let root = r
        .style_node(NodeId::ROOT, &ComputedStyle::INITIAL)
        .expect("document root is always rendered");
    StyledDocument {
        root,
        color_scheme,
        backgrounds: r.backgrounds.take(),
        font_faces: r.rules.font_faces.clone(),
        state_rules: r.rules.state_rules.clone(),
        inputs: sinter_dom::StyleInputs {
            hidden: r.hidden,
            attrs: r.rules.attrs.clone(),
            has_attrs: r.rules.has_attrs.clone(),
        },
    }
}

// ---------------------------------------------------------------------------
// Property application
// ---------------------------------------------------------------------------

fn ident(v: &[Value]) -> Option<&str> {
    match v {
        [Value::Ident(i)] => Some(i),
        _ => None,
    }
}

/// Expands 1–4 values into top/right/bottom/left.
pub(crate) fn four<T: Copy>(vals: &[T]) -> Option<Sides<T>> {
    Some(match *vals {
        [a] => [a, a, a, a],
        [a, b] => [a, b, a, b],
        [a, b, c] => [a, b, c, b],
        [a, b, c, d] => [a, b, c, d],
        _ => return None,
    })
}

const BORDER_STYLES: &[&str] = &[
    "none", "hidden", "solid", "dotted", "dashed", "double", "groove", "ridge", "inset", "outset",
];

fn border_width_px(v: &Value, em: f32, rem: &Units) -> Option<f32> {
    match v {
        Value::Ident(i) if i == "thin" => Some(1.0),
        Value::Ident(i) if i == "medium" => Some(3.0),
        Value::Ident(i) if i == "thick" => Some(5.0),
        v => parse_px(v, em, rem),
    }
}

/// `border` / `border-<side>` shorthand: (width, visible, color); omitted parts reset.
fn parse_border(vals: &[Value], em: f32, rem: &Units) -> Option<(f32, bool, Color)> {
    let (mut w, mut visible, mut color) = (3.0, false, Color::CurrentColor);
    for v in vals {
        match v {
            Value::Ident(i) if BORDER_STYLES.contains(&i.as_str()) => {
                visible = !matches!(i.as_str(), "none" | "hidden")
            }
            v => {
                if let Some(px) = border_width_px(v, em, rem) {
                    w = px;
                } else {
                    color = parse_color(v)?;
                }
            }
        }
    }
    Some((w, visible, color))
}

fn font_size_from(v: &Value, parent: f32, rem: &Units) -> Option<f32> {
    Some(match v {
        Value::Ident(k) => match k.as_str() {
            "xx-small" => 9.0,
            "x-small" => 10.0,
            "small" => 13.0,
            "medium" => 16.0,
            "large" => 18.0,
            "x-large" => 24.0,
            "xx-large" => 32.0,
            "xxx-large" => 48.0,
            "smaller" => parent / 1.2,
            "larger" => parent * 1.2,
            _ => return None,
        },
        Value::Percentage(p) => parent * p,
        v => parse_px(v, parent, rem)?,
    })
}

fn font_weight_from(v: &Value, parent: u16) -> Option<u16> {
    Some(match v {
        Value::Number(n) if (1.0..=1000.0).contains(n) => *n as u16,
        Value::Ident(k) => match k.as_str() {
            "normal" => 400,
            "bold" => 700,
            "bolder" => match parent {
                0..350 => 400,
                350..550 => 700,
                _ => 900,
            },
            "lighter" => match parent {
                0..550 => 100,
                550..750 => 400,
                _ => 700,
            },
            _ => return None,
        },
        _ => return None,
    })
}

fn font_family_from(vals: &[Value]) -> Option<FontFamily> {
    fonts::font_family(vals)
}

fn line_height_from(v: &Value, em: f32, rem: &Units) -> Option<LineHeight> {
    Some(match v {
        Value::Ident(i) if i == "normal" => LineHeight::Normal,
        Value::Number(n) => LineHeight::Factor(*n),
        Value::Percentage(p) => LineHeight::Px(p * em),
        v => LineHeight::Px(parse_px(v, em, rem)?),
    })
}

fn apply(s: &mut ComputedStyle, parent: &ComputedStyle, rem: &Units, d: &Declaration) {
    let v = d.value.as_slice();
    let em = s.font_size;
    // CSS-wide keywords.
    match ident(v) {
        Some("inherit") => return copy_property(s, parent, &d.name),
        Some("unset") => return copy_property(s, &ComputedStyle::inherit(parent), &d.name),
        Some("initial") => {
            let initial = ComputedStyle {
                display: Display::Inline,
                ..ComputedStyle::INITIAL
            };
            return copy_property(s, &initial, &d.name);
        }
        _ => {}
    }
    let length = |x: &Value| parse_length(x, em, rem, true);
    let set_side = |arr: &mut Sides<Length>, i: usize, auto: bool| {
        if let [x] = v
            && let Some(l) = parse_length(x, em, rem, auto)
        {
            arr[i] = l;
        }
    };
    match d.name.as_str() {
        "display" => {
            if let Some(k) = ident(v) {
                s.display = match k {
                    "none" => Display::None,
                    "inline" => Display::Inline,
                    "contents" | "table-row" | "table-row-group" | "table-header-group"
                    | "table-footer-group" => Display::Contents,
                    "table" => Display::Table,
                    "table-column" | "table-column-group" => Display::None,
                    "inline-block" | "inline-table" => Display::InlineBlock,
                    "inline-flex" | "-webkit-inline-box" => Display::InlineFlex,
                    "inline-grid" => Display::InlineGrid,
                    "flex" | "-webkit-box" | "-webkit-flex" => Display::Flex,
                    "grid" => Display::Grid,
                    "list-item" => Display::ListItem,
                    "block" | "flow-root" | "table-cell" | "table-caption" => Display::Block,
                    _ => s.display,
                };
            }
        }
        "color" => {
            if let [x] = v
                && let Some(c) = parse_color(x)
            {
                s.color = if c == Color::CurrentColor {
                    parent.color
                } else {
                    c
                };
            }
        }
        "fill" => s.fill = svg_paint(v).unwrap_or(s.fill),
        "stroke" => s.stroke = svg_paint(v).unwrap_or(s.stroke),
        "visibility" => match ident(v) {
            Some("visible") => s.visible = true,
            Some("hidden" | "collapse") => s.visible = false,
            _ => {}
        },
        "pointer-events" => {
            if let Some(value) = ident(v) {
                s.pointer_events = value != "none";
            }
        }
        "opacity" => {
            if let [Value::Number(n) | Value::Percentage(n)] = v {
                s.opacity = n.clamp(0.0, 1.0);
            }
        }
        "background-color" => {
            if let [x] = v
                && let Some(c) = parse_color(x)
            {
                s.background = c;
            }
        }
        "background" => {
            s.background = v.iter().find_map(parse_color).unwrap_or(Color::TRANSPARENT);
        }
        "font-size" => {
            if let [x] = v
                && let Some(px) = font_size_from(x, parent.font_size, rem)
            {
                s.font_size = px;
            }
        }
        "font-weight" => {
            if let [x] = v
                && let Some(w) = font_weight_from(x, parent.font_weight)
            {
                s.font_weight = w;
            }
        }
        "font-style" => {
            if let Some(k) = ident(v) {
                s.italic = matches!(k, "italic" | "oblique");
            }
        }
        "font-family" => {
            if let Some(f) = font_family_from(v) {
                s.font_family = f;
            }
        }
        "font" => apply_font_shorthand(s, parent, rem, v),
        "line-height" => {
            if let [x] = v
                && let Some(lh) = line_height_from(x, em, rem)
            {
                s.line_height = lh;
            }
        }
        "text-align" => {
            if let Some(k) = ident(v) {
                s.text_align = match k {
                    "center" | "-webkit-center" => TextAlign::Center,
                    "right" | "end" | "-webkit-right" => TextAlign::Right,
                    _ => TextAlign::Left,
                };
            }
        }
        "list-style-type" | "list-style" => {
            // `list-style` shorthand: only its type matters here (no images or positions).
            let ty = v.iter().find_map(|x| match x {
                Value::Ident(k) => match k.as_str() {
                    "none" => Some(ListStyle::None),
                    "disc" => Some(ListStyle::Disc),
                    "circle" => Some(ListStyle::Circle),
                    "square" => Some(ListStyle::Square),
                    "decimal"
                    | "decimal-leading-zero"
                    | "lower-alpha"
                    | "upper-alpha"
                    | "lower-latin"
                    | "upper-latin"
                    | "lower-roman"
                    | "upper-roman"
                    | "lower-greek" => Some(ListStyle::Decimal),
                    _ => None,
                },
                _ => None,
            });
            if let Some(t) = ty {
                s.list_style = t;
            }
        }
        "white-space" => {
            if let Some(k) = ident(v) {
                s.white_space = match k {
                    "pre" | "pre-wrap" | "break-spaces" => WhiteSpace::Pre,
                    "nowrap" => WhiteSpace::NoWrap,
                    _ => WhiteSpace::Normal,
                };
            }
        }
        "text-decoration" | "text-decoration-line" => {
            s.underline = v
                .iter()
                .any(|x| matches!(x, Value::Ident(i) if i == "underline"));
        }
        "margin" => {
            if let Some(ls) = v
                .iter()
                .map(length)
                .collect::<Option<Vec<_>>>()
                .as_deref()
                .and_then(four)
            {
                s.margin = ls;
            }
        }
        "padding" => {
            let ls: Option<Vec<Length>> =
                v.iter().map(|x| parse_length(x, em, rem, false)).collect();
            if let Some(ls) = ls.as_deref().and_then(four) {
                s.padding = ls;
            }
        }
        "margin-top" => set_side(&mut s.margin, TOP, true),
        "margin-right" => set_side(&mut s.margin, RIGHT, true),
        "margin-bottom" => set_side(&mut s.margin, BOTTOM, true),
        "margin-left" => set_side(&mut s.margin, LEFT, true),
        "padding-top" => set_side(&mut s.padding, TOP, false),
        "padding-right" => set_side(&mut s.padding, RIGHT, false),
        "padding-bottom" => set_side(&mut s.padding, BOTTOM, false),
        "padding-left" => set_side(&mut s.padding, LEFT, false),
        "border" => {
            if let Some((w, vis, c)) = parse_border(v, em, rem) {
                s.border_width = [if vis { w } else { 0.0 }; 4];
                s.border_color = [c; 4];
            }
        }
        name @ ("border-top" | "border-right" | "border-bottom" | "border-left") => {
            let i = side_index(&name[7..]);
            if let Some((w, vis, c)) = parse_border(v, em, rem) {
                s.border_width[i] = if vis { w } else { 0.0 };
                s.border_color[i] = c;
            }
        }
        "border-radius" => {
            // Elliptical and per-corner radii use the first value for every corner.
            if let Some(r) = v.first().and_then(|x| parse_length(x, em, rem, false)) {
                s.border_radius = r;
            }
        }
        "border-width" => {
            let ws: Option<Vec<f32>> = v.iter().map(|x| border_width_px(x, em, rem)).collect();
            if let Some(ws) = ws.as_deref().and_then(four) {
                s.border_width = ws;
            }
        }
        "border-color" => {
            let cs: Option<Vec<Color>> = v.iter().map(parse_color).collect();
            if let Some(cs) = cs.as_deref().and_then(four) {
                s.border_color = cs;
            }
        }
        "border-style" => {
            if v.iter()
                .all(|x| matches!(x, Value::Ident(i) if i == "none" || i == "hidden"))
            {
                s.border_width = [0.0; 4];
            }
        }
        "width" => {
            if let [x] = v
                && let Some(l) = length(x)
            {
                s.width = l;
            }
        }
        "height" => {
            if let [x] = v
                && let Some(l) = length(x)
            {
                s.height = l;
            }
        }
        "max-width" => {
            if let [x] = v {
                s.max_width = if ident(v) == Some("none") {
                    None
                } else {
                    parse_length(x, em, rem, false)
                };
            }
        }
        name => {
            boxes::apply(&mut s.boxes, name, v, em, rem);
        }
    }
}

/// Adjusts `opacity` to what painting supports.
fn settle_opacity(s: &mut ComputedStyle, decls: &[&Declaration]) {
    if s.opacity == 1.0 {
        return;
    }
    // Animations do not run, and most that start transparent fade content in:
    // show it rather than losing it.
    let animation = decls
        .iter()
        .rfind(|d| d.name == "animation" || d.name == "animation-name");
    if animation.is_some_and(|d| ident(&d.value) != Some("none")) {
        s.opacity = 1.0;
    }
    // Only block-level and atomic boxes paint as a group; transparent inline text
    // is hidden, translucent inline text stays opaque.
    if s.display == Display::Inline && s.opacity == 0.0 {
        s.visible = false;
    }
}

fn side_index(side: &str) -> usize {
    match side {
        "top" => TOP,
        "right" => RIGHT,
        "bottom" => BOTTOM,
        _ => LEFT,
    }
}

/// `fill` / `stroke` value; `None` when it is not a paint.
fn svg_paint(v: &[Value]) -> Option<SvgPaint> {
    match v {
        [Value::Ident(k)] if k.eq_ignore_ascii_case("none") => Some(SvgPaint::None),
        [Value::Function(f, _), ..] if f == "url" => Some(SvgPaint::Reference),
        [x] => parse_color(x).map(|c| match c {
            Color::CurrentColor => SvgPaint::CurrentColor,
            c => SvgPaint::Color(c),
        }),
        _ => None,
    }
}

/// Sets property `name` of `s` to its value in `p`.
fn copy_property(s: &mut ComputedStyle, p: &ComputedStyle, name: &str) {
    if let Some((prop, side)) = name.rsplit_once('-')
        && matches!(side, "top" | "right" | "bottom" | "left")
    {
        let i = side_index(side);
        match prop {
            "margin" => s.margin[i] = p.margin[i],
            "padding" => s.padding[i] = p.padding[i],
            "border" => s.border_width[i] = p.border_width[i],
            _ => {}
        }
        return;
    }
    match name {
        "display" => s.display = p.display,
        "height" => s.height = p.height,
        "max-width" => s.max_width = p.max_width,
        "font-style" => s.italic = p.italic,
        "visibility" => s.visible = p.visible,
        "pointer-events" => s.pointer_events = p.pointer_events,
        "opacity" => s.opacity = p.opacity,
        "white-space" => s.white_space = p.white_space,
        "border" | "border-width" => s.border_width = p.border_width,
        "border-radius" => s.border_radius = p.border_radius,
        "color" => s.color = p.color,
        "fill" => s.fill = p.fill,
        "stroke" => s.stroke = p.stroke,
        "font-size" => s.font_size = p.font_size,
        "font-weight" => s.font_weight = p.font_weight,
        "font-family" => s.font_family = p.font_family,
        "background-color" | "background" => s.background = p.background,
        "margin" => s.margin = p.margin,
        "padding" => s.padding = p.padding,
        "width" => s.width = p.width,
        "text-align" => s.text_align = p.text_align,
        "line-height" => s.line_height = p.line_height,
        "list-style-type" | "list-style" => s.list_style = p.list_style,
        _ => {}
    }
}

/// `font: [style] [weight] size[/line-height] family…`
fn apply_font_shorthand(s: &mut ComputedStyle, parent: &ComputedStyle, rem: &Units, v: &[Value]) {
    let mut i = 0;
    let (mut italic, mut weight) = (false, 400);
    while let Some(x) = v.get(i) {
        match x {
            Value::Ident(k) if k == "italic" || k == "oblique" => italic = true,
            Value::Ident(k) if k == "normal" || k == "small-caps" => {}
            x if font_weight_from(x, parent.font_weight).is_some()
                && !matches!(x, Value::Ident(k) if k.ends_with("er")) =>
            {
                weight = font_weight_from(x, parent.font_weight).unwrap_or(400);
            }
            _ => break,
        }
        i += 1;
    }
    let Some(size) = v
        .get(i)
        .and_then(|x| font_size_from(x, parent.font_size, rem))
    else {
        return;
    };
    i += 1;
    let mut line_height = LineHeight::Normal;
    if matches!(v.get(i), Some(Value::Slash)) {
        if let Some(lh) = v.get(i + 1).and_then(|x| line_height_from(x, size, rem)) {
            line_height = lh;
        }
        i += 2;
    }
    let Some(family) = font_family_from(&v[i.min(v.len())..]) else {
        return;
    };
    s.italic = italic;
    s.font_weight = weight;
    s.font_size = size;
    s.line_height = line_height;
    s.font_family = family;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb(r: u8, g: u8, b: u8) -> Color {
        Color::Rgba { r, g, b, a: 255 }
    }

    #[test]
    fn custom_properties_inherit_and_substitute() {
        let html = "<style>
             :root { --Main: #010203; --gap: 4px; --twice: calc(2 * var(--gap)); --rgb: 7, 8, 9 }
             div { --gap: 10px }
             p { color: var(--Main); margin: var(--gap) var(--twice); width: var(--none, 5px);
                 height: 3px; height: var(--none); background-color: rgb(var(--rgb)) }
             </style><div><p>x</p></div>";
        let s = style_of(html, "p");
        assert_eq!(s.color, rgb(1, 2, 3));
        // `--twice` was computed on the root, with the root's `--gap`.
        assert_eq!(s.margin[TOP], Length::Px(10.0));
        assert_eq!(s.margin[LEFT], Length::Px(8.0));
        assert_eq!(s.width, Length::Px(5.0));
        assert_eq!(s.height, Length::Auto, "a missing variable means unset");
        assert_eq!(s.background, rgb(7, 8, 9));
        let s = style_of(
            "<style>p { color: var(--main, #040506) }</style><p style='--Main: red'>",
            "p",
        );
        assert_eq!(s.color, rgb(4, 5, 6), "names are case-sensitive");
    }

    #[test]
    fn custom_property_cycles_and_growth_are_invalid() {
        let s = style_of(
            "<style>p { --a: var(--b); --b: var(--a); --c: var(--a, 6px);
                 width: var(--a, 7px); height: var(--c) }</style><p>",
            "p",
        );
        assert_eq!((s.width, s.height), (Length::Px(7.0), Length::Px(6.0)));
        let mut css = String::from("--x0: 1px 1px;");
        for i in 1..64 {
            css += &format!("--x{i}: var(--x{0}) var(--x{0});", i - 1);
        }
        let s = style_of(
            &format!("<style>p {{ {css} width: var(--x63, 2px) }}</style><p>"),
            "p",
        );
        assert_eq!(s.width, Length::Px(2.0));
    }

    #[test]
    fn pseudo_elements_use_variables() {
        let doc = Document::parse_html(
            "<style>p { --t: 'hi' } p::before { content: var(--t); --c: #010203; color: var(--c) }
             </style><p>",
        );
        let styled = resolve(&doc);
        let p = find(&styled.root, &doc, "p").unwrap();
        assert_eq!(p.children[0].style.color, rgb(1, 2, 3));
        assert!(matches!(&p.children[0].children[0].kind, StyledKind::Text(t) if t == "hi"));
    }

    #[test]
    fn mask_images_tint_the_background() {
        let doc = Document::parse_html(
            "<style>p { color: red; background-color: currentColor;
                 -webkit-mask: url(a.svg) no-repeat center / 20px }
             div { background: red; mask-image: linear-gradient(red, blue) }</style><p></p><div>",
        );
        let styled = resolve(&doc);
        let p = find(&styled.root, &doc, "p").unwrap().style;
        assert_eq!(p.background, Color::TRANSPARENT);
        let bg = &styled.backgrounds[p.background_image.unwrap() as usize];
        assert_eq!(bg.tint, Some(rgb(255, 0, 0)));
        assert_eq!(bg.image, background::BgImage::Url("a.svg".into()));
        assert_eq!(bg.repeat, (false, false));
        let div = find(&styled.root, &doc, "div").unwrap().style;
        assert_eq!(
            (div.background, div.background_image),
            (rgb(255, 0, 0), None)
        );
    }

    #[test]
    fn opacity_values() {
        let of = |css: &str| style_of(&format!("<p style='{css}'>x</p>"), "p").opacity;
        assert_eq!(of("opacity: .5"), 0.5);
        assert_eq!(of("opacity: 30%"), 0.3);
        assert_eq!(of("opacity: 7"), 1.0);
        assert_eq!(of("opacity: 0; animation: fade 1s"), 1.0);
        assert_eq!(of("opacity: 0; animation: none"), 0.0);
        let span = style_of("<span style='opacity: 0'>x</span>", "span");
        assert!(!span.visible);
    }

    #[test]
    fn cascade_layers() {
        let html = "<style>
             @layer base, theme;
             @layer theme { p { width: 1px; height: 1px !important } @layer in { #x { width: 9px } } }
             @layer base { #x { width: 2px; height: 2px !important; max-width: 2px } }
             p { max-width: 3px }
             </style><p id=x>";
        let s = style_of(html, "p");
        assert_eq!(
            s.width,
            Length::Px(1.0),
            "later layer, outside nested layers"
        );
        assert_eq!(s.height, Length::Px(2.0), "important: the first layer wins");
        assert_eq!(s.max_width, Some(Length::Px(3.0)), "unlayered wins");
    }

    #[test]
    fn state_rules_decide_when_to_restyle() {
        use sinter_dom::ElementState;
        let html = "<style>a:hover{color:red}</style><p><a href=/>l</a> <b>x</b></p>";
        let mut doc = Document::parse_html(html);
        let rules = resolve(&doc).state_rules;
        let (a, b) = (
            doc.find_element("a").unwrap(),
            doc.find_element("b").unwrap(),
        );
        let at = |h| ElementState {
            hover: Some(h),
            ..ElementState::default()
        };
        assert!(rules.affected(&mut doc, ElementState::default(), at(a)));
        assert!(rules.affected(&mut doc, at(a), at(b)), "leaving the link");
        assert!(!rules.affected(&mut doc, at(b), at(b)));
        let p = doc.find_element("p").unwrap();
        assert!(
            !rules.affected(&mut doc, at(b), at(p)),
            "no rule for b or p"
        );
        assert_eq!(doc.state(), at(p));
        let styled = resolve(&doc);
        assert_ne!(
            find(&styled.root, &doc, "a").unwrap().style.color,
            Color::Rgba {
                r: 255,
                g: 0,
                b: 0,
                a: 255
            }
        );
        doc.set_state(at(a));
        let styled = resolve(&doc);
        assert_eq!(
            find(&styled.root, &doc, "a").unwrap().style.color,
            Color::Rgba {
                r: 255,
                g: 0,
                b: 0,
                a: 255
            }
        );

        let mut deep = Document::parse_html("<style>p:hover b{color:red}</style><p><b>x</b> y</p>");
        let rules = resolve(&deep).state_rules;
        let (p, b) = (
            deep.find_element("p").unwrap(),
            deep.find_element("b").unwrap(),
        );
        assert!(rules.affected(&mut deep, ElementState::default(), at(p)));
        assert!(
            !rules.affected(&mut deep, at(p), at(b)),
            "b is inside p: still hovered"
        );
    }

    fn find<'n>(n: &'n StyledNode, doc: &Document, tag: &str) -> Option<&'n StyledNode> {
        if doc.local_name(n.node) == Some(tag) {
            return Some(n);
        }
        n.children.iter().find_map(|c| find(c, doc, tag))
    }

    fn style_of(html: &str, tag: &str) -> ComputedStyle {
        let doc = Document::parse_html(html);
        let s = resolve(&doc);
        find(&s.root, &doc, tag)
            .unwrap_or_else(|| panic!("no <{tag}>"))
            .style
    }

    #[test]
    fn ua_h1() {
        let h1 = style_of("<h1>Hello</h1>", "h1");
        assert_eq!(h1.display, Display::Block);
        assert_eq!(h1.font_size, 32.0);
        assert_eq!(h1.font_weight, 700);
        assert!(matches!(h1.margin[TOP], Length::Px(m) if (m - 21.44).abs() < 0.01));
    }

    #[test]
    fn head_is_pruned() {
        let doc = Document::parse_html("<title>x</title><p>y</p>");
        let s = resolve(&doc);
        assert!(find(&s.root, &doc, "title").is_none());
        assert!(find(&s.root, &doc, "p").is_some());
    }

    #[test]
    fn cascade_specificity_order_important_inline() {
        let html = r#"<style>
            p { color: red }
            .x { color: green }
            p { color: blue }
            #y { margin-top: 3px !important }
        </style><p class=x id=y style="margin-top: 7px; font-size: 20px">t</p>"#;
        let p = style_of(html, "p");
        assert_eq!(
            p.color,
            Color::Rgba {
                r: 0,
                g: 128,
                b: 0,
                a: 255
            }
        ); // .x beats later p
        assert_eq!(p.margin[TOP], Length::Px(3.0)); // !important beats inline
        assert_eq!(p.font_size, 20.0);
    }

    #[test]
    fn inheritance_and_em() {
        let html = "<style>div { font-size: 20px; color: #123456 } span { padding: 1em }</style><div><span>t</span></div>";
        let span = style_of(html, "span");
        assert_eq!(span.font_size, 20.0);
        assert_eq!(
            span.color,
            Color::Rgba {
                r: 0x12,
                g: 0x34,
                b: 0x56,
                a: 255
            }
        );
        assert_eq!(span.padding[LEFT], Length::Px(20.0));
        assert_eq!(span.margin[LEFT], Length::Px(0.0)); // margin not inherited
    }

    #[test]
    fn shorthands() {
        let html = "<style>div { margin: 0 auto; border: 2px solid red; font: italic bold 12px/1.5 Arial, sans-serif }</style><div>x</div>";
        let d = style_of(html, "div");
        assert_eq!(
            d.margin,
            [Length::Px(0.0), Length::Auto, Length::Px(0.0), Length::Auto]
        );
        assert_eq!(d.border_width, [2.0; 4]);
        assert_eq!(
            d.border_color[0],
            Color::Rgba {
                r: 255,
                g: 0,
                b: 0,
                a: 255
            }
        );
        assert!(d.italic);
        let generic = match d.font_family {
            FontFamily::Named(id) => id.generic(),
            f => f,
        };
        assert_eq!(
            (d.font_weight, d.font_size, generic),
            (700, 12.0, FontFamily::SansSerif)
        );
        assert_eq!(d.line_height, LineHeight::Factor(1.5));
    }

    #[test]
    fn links_lists_and_scheme() {
        let html = r#"<meta name="color-scheme" content="light dark"><ol><li>a</li><li><a href="/">b</a></li></ol>"#;
        let doc = Document::parse_html(html);
        let s = resolve(&doc);
        assert_eq!(s.color_scheme, ColorScheme::LightDark);
        let ol = find(&s.root, &doc, "ol").unwrap();
        assert_eq!(ol.children[1].marker.as_deref(), Some("2."));
        let a = find(&s.root, &doc, "a").unwrap();
        assert_eq!(a.style.color, Color::LinkText);
        assert!(a.style.underline);
    }

    #[test]
    fn css_wide_keywords() {
        let doc = "<!doctype html><style>div{color:red;padding:4px} \
                   a{color:unset;display:block;padding:9px;padding-left:unset} \
                   b{color:initial;padding:inherit;display:initial}</style>\
                   <div><a href=x>x</a><b>y</b></div>";
        let (div, a, b) = (style_of(doc, "div"), style_of(doc, "a"), style_of(doc, "b"));
        assert_eq!(a.color, div.color, "unset inherits an inherited property");
        assert_eq!(a.padding[TOP], Length::Px(9.0));
        assert_eq!(a.padding[LEFT], Length::Px(0.0), "unset resets others");
        assert_eq!(b.color, Color::CanvasText);
        assert_eq!(b.padding, div.padding);
        assert_eq!(b.display, Display::Inline);
    }
}
