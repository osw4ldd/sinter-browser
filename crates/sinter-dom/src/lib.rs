//! Arena-backed DOM for sinter.
//!
//! WebKit counterpart: `Source/WebCore/dom` (Node, Element, Text, Document) and
//! `Source/WebCore/html/parser` (HTMLDocumentParser, HTMLTreeBuilder).
//!
//! Nodes live in a single `Vec` and refer to each other by [`NodeId`], which keeps
//! the tree cache-friendly, avoids `Rc<RefCell<_>>` graphs and makes the tree
//! trivially `Send` for parallel style resolution later on.
//!
//! Parsing is delegated to `html5ever` (spec-compliant HTML5 tokenizer + tree
//! builder). The current milestone converts html5ever's reference DOM into the
//! arena; a direct `TreeSink` implementation is tracked as an optimization.
//!
//! Scripts mutate the tree through the methods below. Removed nodes stay in the
//! arena (detached, `parent == None`) so ids held by script wrappers remain valid;
//! every mutation bumps [`Document::generation`] so callers know to restyle.
#![forbid(unsafe_code)]

mod images;

pub use images::{CrossOrigin, ImageKey};

use std::collections::HashSet;
use std::sync::Arc;

use html5ever::tendril::TendrilSink;
use markup5ever_rcdom::{Handle, NodeData as RcNodeData, RcDom};

/// Index of a node inside a [`Document`] arena.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NodeId(u32);

impl NodeId {
    /// The document root is always the first node.
    pub const ROOT: NodeId = NodeId(0);

    fn index(self) -> usize {
        self.0 as usize
    }

    /// Raw index, for embedders that store ids outside Rust (script wrappers).
    pub fn raw(self) -> u32 {
        self.0
    }
}

/// Local name of the element nodes that stand for document fragments
/// (`createDocumentFragment`, template contents).
pub const FRAGMENT: &str = "#document-fragment";

/// An attribute on an element (namespace is dropped for now).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attribute {
    pub name: String,
    pub value: String,
}

/// Node payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeKind {
    Document,
    Doctype {
        name: String,
    },
    Element {
        local_name: String,
        attrs: Vec<Attribute>,
    },
    Text(String),
    Comment(String),
}

/// A DOM node.
#[derive(Debug, Clone)]
pub struct Node {
    pub kind: NodeKind,
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
}

/// User-interaction state that dynamic pseudo-classes match against
/// (`:hover`, `:active`, `:focus`…). Changing it does not bump
/// [`Document::generation`]: the embedder decides whether to restyle.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ElementState {
    /// Element under the pointer (it and its ancestors match `:hover`).
    pub hover: Option<NodeId>,
    /// Element being pressed (it and its ancestors match `:active`).
    pub active: Option<NodeId>,
    /// Focused element (`:focus`; its ancestors match `:focus-within`).
    pub focus: Option<NodeId>,
    /// The focus should be shown (`:focus-visible`): keyboard focus or a text field.
    pub focus_visible: bool,
}

/// A parsed HTML document.
#[derive(Debug, Clone, Default)]
pub struct Document {
    nodes: Vec<Node>,
    generation: u64,
    state: ElementState,
    /// Changes recorded for `MutationObserver` while recording is on.
    mutations: Option<Vec<Mutation>>,
    /// `<script>` elements that are "already started" (HTML §4.12.1.1): every
    /// parser-created script, and every script handed out by
    /// [`Document::take_inserted_scripts`].
    started_scripts: HashSet<NodeId>,
    /// Scripts that became connected through tree insertion and are not started.
    inserted_scripts: Vec<NodeId>,
    /// Contents fragment of each `<template>` (HTML §4.12.3): its children are not
    /// part of the document.
    template_contents: std::collections::HashMap<NodeId, NodeId>,
    /// The fragments in `template_contents`.
    content_roots: HashSet<NodeId>,
    /// What custom elements must hear about, while tracking is on.
    custom_changes: Option<Vec<CustomChange>>,
    /// The parser put the page in quirks mode (no or a legacy doctype).
    quirks: bool,
    /// A media element was created: tree changes must be checked for them.
    has_media: bool,
    has_canvas: bool,
    media_changes: Vec<MediaChange>,
    canvas_changes: Vec<NodeId>,
    style_inputs: Option<StyleInputs>,
}

/// What the last style resolution depended on. Changes that cannot alter its result do
/// not count as changes of the document.
#[derive(Debug, Clone, Default)]
pub struct StyleInputs {
    /// Topmost elements that are not rendered (`display: none`).
    pub hidden: HashSet<NodeId>,
    /// Attributes that selectors and `attr()` look at.
    pub attrs: Arc<HashSet<String>>,
    /// Those that `:has()` looks at, if there is any: through it a hidden element can
    /// style a visible one.
    pub has_attrs: Option<Arc<HashSet<String>>>,
}

/// Elements that matter to the page although they are not rendered themselves.
const EFFECTIVE_UNRENDERED: &[&str] = &[
    "style", "link", "meta", "title", "base", "svg", "img", "video", "audio",
];

/// One recorded tree change (DOM §4.3.2 mutation records, before observer matching).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mutation {
    /// Children were added to or removed from `target`.
    ChildList {
        target: NodeId,
        added: Vec<NodeId>,
        removed: Vec<NodeId>,
        previous_sibling: Option<NodeId>,
        next_sibling: Option<NodeId>,
    },
    /// Attribute `name` of `target` was set or removed; `old_value` is `None` if it was absent.
    Attribute {
        target: NodeId,
        name: String,
        old_value: Option<String>,
    },
    /// The data of text or comment node `target` changed.
    CharacterData { target: NodeId, old_value: String },
}

/// A change that custom element reactions depend on (HTML §4.13.6). Only elements
/// with a hyphen in their name are listed, in tree order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CustomChange {
    Connected(Vec<NodeId>),
    Disconnected(Vec<NodeId>),
    Attribute {
        target: NodeId,
        name: String,
        old_value: Option<String>,
        new_value: Option<String>,
    },
}

/// A change that media elements (`<video>`, `<audio>`) react to (HTML §4.8.11).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaChange {
    /// The element's `src` attribute was set.
    Source(NodeId),
    /// The element, or a `<source>` child of it, was inserted.
    Inserted(NodeId),
    /// The element left its parent, alone or with an ancestor.
    Removed(NodeId),
}

fn is_media_name(name: &str) -> bool {
    matches!(name, "video" | "audio")
}

/// Whether `name` could name a custom element.
fn custom_name(name: &str) -> bool {
    name.contains('-') && !name.starts_with('#')
}

/// Elements without content or end tag (HTML §13.1.2).
const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track",
    "wbr",
];

/// Elements whose text children are serialized without escaping.
const RAW_TEXT: &[&str] = &[
    "style",
    "script",
    "xmp",
    "iframe",
    "noembed",
    "noframes",
    "plaintext",
];

/// Error for a tree mutation that would make the tree invalid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MutationError {
    /// The node would become its own ancestor, or the parent cannot have children.
    Hierarchy,
    /// The reference node is not a child of the parent.
    NotFound,
}

impl Document {
    /// Parses an HTML string using the HTML5 parsing algorithm.
    pub fn parse_html(source: &str) -> Self {
        let rc = html5ever::parse_document(RcDom::default(), Default::default()).one(source);
        let mut doc = Document {
            quirks: rc.quirks_mode.get() == html5ever::tree_builder::QuirksMode::Quirks,
            ..Document::default()
        };
        doc.import(&rc.document, None);
        doc
    }

    /// Whether the page is in quirks mode: class and id selectors then match
    /// ASCII case-insensitively (Selectors §6.6, HTML quirks).
    pub fn is_quirks(&self) -> bool {
        self.quirks
    }

    /// Parses `source` as a separate HTML document whose nodes live in this arena,
    /// detached from the tree (`DOMParser`). Returns its document node.
    pub fn parse_detached(&mut self, source: &str) -> NodeId {
        let rc = html5ever::parse_document(RcDom::default(), Default::default()).one(source);
        let root = NodeId(u32::try_from(self.nodes.len()).expect("DOM exceeds u32::MAX nodes"));
        self.import(&rc.document, None);
        root
    }

    /// Whether `id` is a document node (the page's own or a parsed one).
    pub fn is_document(&self, id: NodeId) -> bool {
        self.nodes
            .get(id.index())
            .is_some_and(|n| matches!(n.kind, NodeKind::Document))
    }

    /// First element with `local_name` under `root`, in tree order.
    pub fn find_element_in(&self, root: NodeId, local_name: &str) -> Option<NodeId> {
        self.descendant_elements(root)
            .find(|&id| self.local_name(id) == Some(local_name))
    }

    fn push(&mut self, kind: NodeKind) -> NodeId {
        let id = NodeId(u32::try_from(self.nodes.len()).expect("DOM exceeds u32::MAX nodes"));
        if let NodeKind::Element { local_name, .. } = &kind {
            self.has_media |= is_media_name(local_name);
            self.has_canvas |= local_name == "canvas";
        }
        self.nodes.push(Node {
            kind,
            parent: None,
            children: Vec::new(),
        });
        id
    }

    fn import(&mut self, handle: &Handle, parent: Option<NodeId>) {
        let kind = match &handle.data {
            RcNodeData::Document => NodeKind::Document,
            RcNodeData::Doctype { name, .. } => NodeKind::Doctype {
                name: name.to_string(),
            },
            RcNodeData::Text { contents } => NodeKind::Text(contents.borrow().to_string()),
            RcNodeData::Comment { contents } => NodeKind::Comment(contents.to_string()),
            RcNodeData::Element { name, attrs, .. } => NodeKind::Element {
                local_name: name.local.to_string(),
                attrs: attrs
                    .borrow()
                    .iter()
                    .map(|a| Attribute {
                        name: a.name.local.to_string(),
                        value: a.value.to_string(),
                    })
                    .collect(),
            },
            RcNodeData::ProcessingInstruction { .. } => return,
        };
        let id = self.push(kind);
        if self.local_name(id) == Some("script") {
            // Parser-created scripts never run on later insertion.
            self.started_scripts.insert(id);
        }
        if let Some(p) = parent {
            self.nodes[id.index()].parent = Some(p);
            self.nodes[p.index()].children.push(id);
        }
        for child in handle.children.borrow().iter() {
            self.import(child, Some(id));
        }
        if let RcNodeData::Element {
            template_contents, ..
        } = &handle.data
            && let Some(contents) = &*template_contents.borrow()
        {
            let fragment = self.new_template_contents(id);
            for child in contents.children.borrow().iter() {
                self.import(child, Some(fragment));
            }
        }
    }

    fn new_template_contents(&mut self, template: NodeId) -> NodeId {
        let fragment = self.push(NodeKind::Element {
            local_name: FRAGMENT.to_owned(),
            attrs: Vec::new(),
        });
        self.template_contents.insert(template, fragment);
        self.content_roots.insert(fragment);
        fragment
    }

    /// The contents fragment of a `<template>` element.
    pub fn template_contents(&self, id: NodeId) -> Option<NodeId> {
        self.template_contents.get(&id).copied()
    }

    /// Whether `id` lies in template contents, whose elements stay inert.
    pub fn in_template(&self, id: NodeId) -> bool {
        !self.content_roots.is_empty() && self.content_roots.contains(&self.root_of(id))
    }

    /// The topmost inclusive ancestor of `id`.
    pub fn root_of(&self, mut id: NodeId) -> NodeId {
        while let Some(p) = self.node(id).parent {
            id = p;
        }
        id
    }

    /// Id for a raw index produced by [`NodeId::raw`], if it names a node of this document.
    pub fn node_id(&self, raw: u32) -> Option<NodeId> {
        ((raw as usize) < self.nodes.len()).then_some(NodeId(raw))
    }

    /// Returns the node with the given id.
    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id.index()]
    }

    /// Number of nodes in the arena.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Whether the document has no nodes (never true for a parsed document).
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Local name of an element node, `None` for other kinds.
    pub fn local_name(&self, id: NodeId) -> Option<&str> {
        match &self.node(id).kind {
            NodeKind::Element { local_name, .. } => Some(local_name),
            _ => None,
        }
    }

    /// Concatenated text of all descendant text nodes.
    pub fn text_content(&self, id: NodeId) -> String {
        let mut out = String::new();
        self.collect_text(id, &mut out);
        out
    }

    fn collect_text(&self, id: NodeId, out: &mut String) {
        match &self.node(id).kind {
            NodeKind::Text(t) => out.push_str(t),
            _ => self
                .node(id)
                .children
                .iter()
                .for_each(|&c| self.collect_text(c, out)),
        }
    }

    /// Value of attribute `name` on element `id`.
    pub fn attr(&self, id: NodeId, name: &str) -> Option<&str> {
        match &self.node(id).kind {
            NodeKind::Element { attrs, .. } => attrs
                .iter()
                .find(|a| a.name == name)
                .map(|a| a.value.as_str()),
            _ => None,
        }
    }

    /// Whether `id` is an element.
    pub fn is_element(&self, id: NodeId) -> bool {
        matches!(self.node(id).kind, NodeKind::Element { .. })
    }

    /// Parent, if it is an element (the document node is excluded).
    pub fn parent_element(&self, id: NodeId) -> Option<NodeId> {
        self.node(id).parent.filter(|&p| self.is_element(p))
    }

    /// Element siblings before `id`, nearest first.
    pub fn preceding_element_siblings(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let siblings: &[NodeId] = match self.node(id).parent {
            Some(p) => &self.node(p).children,
            None => &[],
        };
        let pos = siblings.iter().position(|&s| s == id).unwrap_or(0);
        siblings[..pos]
            .iter()
            .rev()
            .copied()
            .filter(|&s| self.is_element(s))
    }

    /// Element siblings after `id`, nearest first.
    pub fn following_element_siblings(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let siblings: &[NodeId] = match self.node(id).parent {
            Some(p) => &self.node(p).children,
            None => &[],
        };
        let pos = siblings
            .iter()
            .position(|&s| s == id)
            .map_or(siblings.len(), |p| p + 1);
        siblings[pos..]
            .iter()
            .copied()
            .filter(|&s| self.is_element(s))
    }

    /// All element ids in document (tree) order.
    pub fn elements(&self) -> impl Iterator<Item = NodeId> + '_ {
        let mut stack = vec![NodeId::ROOT];
        std::iter::from_fn(move || {
            while let Some(id) = stack.pop() {
                stack.extend(self.node(id).children.iter().rev());
                if self.is_element(id) {
                    return Some(id);
                }
            }
            None
        })
    }

    /// First connected element with `local_name`, in tree order.
    pub fn find_element(&self, local_name: &str) -> Option<NodeId> {
        self.elements()
            .find(|&id| self.local_name(id) == Some(local_name))
    }

    /// Elements under `root` (excluded) in tree order.
    pub fn descendant_elements(&self, root: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let mut stack: Vec<NodeId> = self.node(root).children.iter().rev().copied().collect();
        std::iter::from_fn(move || {
            while let Some(id) = stack.pop() {
                stack.extend(self.node(id).children.iter().rev());
                if self.is_element(id) {
                    return Some(id);
                }
            }
            None
        })
    }

    /// Whether `id` is `ancestor` or one of its descendants.
    pub fn is_inclusive_descendant(&self, mut id: NodeId, ancestor: NodeId) -> bool {
        loop {
            if id == ancestor {
                return true;
            }
            match self.node(id).parent {
                Some(p) => id = p,
                None => return false,
            }
        }
    }

    /// Whether the node is in the document tree (not detached).
    pub fn is_connected(&self, id: NodeId) -> bool {
        self.is_inclusive_descendant(id, NodeId::ROOT)
    }

    /// Sibling after `id`.
    pub fn next_sibling(&self, id: NodeId) -> Option<NodeId> {
        let p = self.node(id).parent?;
        let sib = &self.node(p).children;
        let i = sib.iter().position(|&s| s == id)?;
        sib.get(i + 1).copied()
    }

    /// Sibling before `id`.
    pub fn previous_sibling(&self, id: NodeId) -> Option<NodeId> {
        let p = self.node(id).parent?;
        let sib = &self.node(p).children;
        let i = sib.iter().position(|&s| s == id)?;
        i.checked_sub(1).map(|i| sib[i])
    }

    /// Element with `id` attribute equal to `value`, first in tree order.
    pub fn element_by_id(&self, value: &str) -> Option<NodeId> {
        self.elements().find(|&e| self.attr(e, "id") == Some(value))
    }

    // -----------------------------------------------------------------------
    // Mutation
    // -----------------------------------------------------------------------

    /// Counter bumped by every mutation that can change what the page shows.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn state(&self) -> ElementState {
        self.state
    }

    /// Replaces the interaction state (see [`ElementState`]).
    pub fn set_state(&mut self, state: ElementState) {
        self.state = state;
    }

    /// Says what the current styles were resolved from.
    pub fn set_style_inputs(&mut self, inputs: StyleInputs) {
        self.style_inputs = Some(inputs);
    }

    /// Counts a change of attribute `name` of `id` from `old` to `new`, unless it
    /// cannot show.
    fn touch_attr(&mut self, id: NodeId, name: &str, old: Option<&str>, new: Option<&str>) {
        let shows = self.is_connected(id)
            && self.style_inputs.as_ref().is_none_or(|inputs| {
                let selected = inputs.attrs.contains(name);
                if name.starts_with("data-") || name.starts_with("aria-") {
                    return selected;
                }
                if (inputs.has_attrs.as_ref()).is_some_and(|names| names.contains(name))
                    || self.is_effective(id)
                {
                    return true;
                }
                if inputs.hidden.contains(&id) {
                    // It may become visible.
                    let displays = |v: Option<&str>| {
                        v.is_some_and(|v| {
                            let v = v.to_ascii_lowercase();
                            ["display", "all", "--"].iter().any(|p| v.contains(p))
                        })
                    };
                    let inline = name == "style" && (displays(old) || displays(new));
                    return selected || inline;
                }
                self.node(id).parent.is_some_and(|p| self.may_show(p))
            });
        self.generation += u64::from(shows);
    }

    /// Counts a change of the children of `parent`, or of its text; `changed` were added
    /// or removed.
    fn touch_children(&mut self, parent: NodeId, changed: &[NodeId]) {
        let comments = !changed.is_empty()
            && (changed.iter()).all(|&c| matches!(self.node(c).kind, NodeKind::Comment(_)));
        let shows = !comments
            && (self.may_show(parent)
                || self.is_connected(parent)
                    && (self.has_selectors() || changed.iter().any(|&c| self.has_effective(c))));
        self.generation += u64::from(shows);
    }

    /// Whether changes below `id` can show: it is connected and not in a part that is
    /// left out, or it is in an element that works without being rendered.
    fn may_show(&self, id: NodeId) -> bool {
        let (mut hidden, mut effective) = (false, false);
        let mut at = id;
        loop {
            hidden |= (self.style_inputs.as_ref()).is_some_and(|i| i.hidden.contains(&at));
            effective |= self.is_effective(at);
            match self.node(at).parent {
                Some(p) => at = p,
                None => return at == NodeId::ROOT && (!hidden || effective),
            }
        }
    }

    fn has_selectors(&self) -> bool {
        (self.style_inputs.as_ref()).is_some_and(|i| i.has_attrs.is_some())
    }

    fn is_effective(&self, id: NodeId) -> bool {
        self.local_name(id)
            .is_some_and(|n| EFFECTIVE_UNRENDERED.contains(&n))
    }

    /// Whether the subtree of `id` has an element that works without being rendered.
    fn has_effective(&self, id: NodeId) -> bool {
        self.is_effective(id) || (self.node(id).children.iter()).any(|&c| self.has_effective(c))
    }

    /// Starts or stops recording [`Mutation`]s (stopping drops unread ones).
    pub fn record_mutations(&mut self, on: bool) {
        self.mutations = on.then(|| self.mutations.take().unwrap_or_default());
    }

    /// Takes the mutations recorded since the last call.
    pub fn take_mutations(&mut self) -> Vec<Mutation> {
        self.mutations
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }

    /// Starts recording [`CustomChange`]s.
    pub fn track_custom_elements(&mut self) {
        self.custom_changes.get_or_insert_default();
    }

    /// Takes the custom element changes recorded since the last call.
    pub fn take_custom_changes(&mut self) -> Vec<CustomChange> {
        self.custom_changes
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }

    /// Elements in the inclusive subtrees of `nodes` whose name has a hyphen.
    pub fn custom_named(&self, nodes: &[NodeId]) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut stack: Vec<NodeId> = nodes.iter().rev().copied().collect();
        while let Some(id) = stack.pop() {
            if self.local_name(id).is_some_and(custom_name) {
                out.push(id);
            }
            stack.extend(self.node(id).children.iter().rev());
        }
        out
    }

    /// Notes that `nodes` entered (or are about to leave) the document.
    fn note_custom(&mut self, nodes: &[NodeId], connected: bool) {
        if self.custom_changes.is_none() || !nodes.first().is_some_and(|&n| self.is_connected(n)) {
            return;
        }
        let found = self.custom_named(nodes);
        if let Some(log) = &mut self.custom_changes
            && !found.is_empty()
        {
            log.push(if connected {
                CustomChange::Connected(found)
            } else {
                CustomChange::Disconnected(found)
            });
        }
    }

    fn note_custom_attr(
        &mut self,
        target: NodeId,
        name: &str,
        old_value: Option<&str>,
        new_value: Option<&str>,
    ) {
        if self.custom_changes.is_some()
            && self.local_name(target).is_some_and(custom_name)
            && let Some(log) = &mut self.custom_changes
        {
            log.push(CustomChange::Attribute {
                target,
                name: name.to_owned(),
                old_value: old_value.map(str::to_owned),
                new_value: new_value.map(str::to_owned),
            });
        }
    }

    fn record(&mut self, m: Mutation) {
        if let Some(log) = &mut self.mutations {
            log.push(m);
        }
    }

    fn record_children(
        &mut self,
        target: NodeId,
        added: Vec<NodeId>,
        removed: Vec<NodeId>,
        previous_sibling: Option<NodeId>,
        next_sibling: Option<NodeId>,
    ) {
        if !added.is_empty() || !removed.is_empty() {
            self.record(Mutation::ChildList {
                target,
                added,
                removed,
                previous_sibling,
                next_sibling,
            });
        }
    }

    /// Whether `id` is a `<video>` or `<audio>` element.
    pub fn is_media(&self, id: NodeId) -> bool {
        self.local_name(id).is_some_and(is_media_name)
    }

    /// Records the media elements in the subtrees of `roots`, which were just
    /// inserted or are about to be removed.
    fn note_media(&mut self, roots: &[NodeId], inserted: bool) {
        if !self.has_media {
            return;
        }
        for &root in roots {
            let parent = self.node(root).parent;
            if inserted
                && self.local_name(root) == Some("source")
                && let Some(p) = parent.filter(|&p| self.is_media(p))
            {
                self.media_changes.push(MediaChange::Inserted(p));
            }
            let mut stack = vec![root];
            while let Some(id) = stack.pop() {
                if self.is_media(id) {
                    self.media_changes.push(if inserted {
                        MediaChange::Inserted(id)
                    } else {
                        MediaChange::Removed(id)
                    });
                }
                stack.extend(self.node(id).children.iter().rev());
            }
        }
    }

    /// Changes to media elements since the last call, in order. Parsing the
    /// document itself is not a change.
    pub fn take_media_changes(&mut self) -> Vec<MediaChange> {
        std::mem::take(&mut self.media_changes)
    }

    /// New detached element (`local_name` is lowercased, as in HTML documents).
    pub fn create_element(&mut self, local_name: &str) -> NodeId {
        let id = self.push(NodeKind::Element {
            local_name: local_name.to_ascii_lowercase(),
            attrs: Vec::new(),
        });
        if self.local_name(id) == Some("template") {
            self.new_template_contents(id);
        }
        id
    }

    /// New detached text node.
    pub fn create_text(&mut self, data: &str) -> NodeId {
        self.push(NodeKind::Text(data.to_owned()))
    }

    /// New detached comment node.
    pub fn create_comment(&mut self, data: &str) -> NodeId {
        self.push(NodeKind::Comment(data.to_owned()))
    }

    /// Removes `id` from its parent (no-op when detached).
    pub fn detach(&mut self, id: NodeId) {
        if self.node(id).parent.is_none() {
            return;
        }
        let (prev, next) = (self.previous_sibling(id), self.next_sibling(id));
        self.note_custom(&[id], false);
        self.note_media(&[id], false);
        if let Some(p) = self.nodes[id.index()].parent.take() {
            self.nodes[p.index()].children.retain(|&c| c != id);
            self.record_children(p, Vec::new(), vec![id], prev, next);
            self.touch_children(p, &[id]);
        }
    }

    /// Inserts `child` into `parent` before `reference` (append when `None`),
    /// moving it from its old position (DOM §4.2.3 pre-insertion validity, simplified).
    pub fn insert_before(
        &mut self,
        parent: NodeId,
        child: NodeId,
        reference: Option<NodeId>,
    ) -> Result<(), MutationError> {
        if !matches!(
            self.node(parent).kind,
            NodeKind::Element { .. } | NodeKind::Document
        ) || self.is_inclusive_descendant(parent, child)
        {
            return Err(MutationError::Hierarchy);
        }
        if let Some(r) = reference
            && self.node(r).parent != Some(parent)
        {
            return Err(MutationError::NotFound);
        }
        if reference == Some(child) {
            return Ok(());
        }
        self.detach(child);
        let siblings = &mut self.nodes[parent.index()].children;
        let at = reference
            .and_then(|r| siblings.iter().position(|&s| s == r))
            .unwrap_or(siblings.len());
        siblings.insert(at, child);
        let prev = at.checked_sub(1).map(|i| siblings[i]);
        self.nodes[child.index()].parent = Some(parent);
        self.record_children(parent, vec![child], Vec::new(), prev, reference);
        self.note_inserted_scripts(child);
        self.note_custom(&[child], true);
        self.note_media(&[child], true);
        self.touch_children(parent, &[child]);
        Ok(())
    }

    /// Queues the not-yet-started scripts in the subtree of `node` if it is now
    /// connected (HTML "prepare the script element" on insertion). Inline
    /// scripts without text stay unstarted.
    fn note_inserted_scripts(&mut self, node: NodeId) {
        if !self.is_connected(node) {
            return;
        }
        let mut stack = vec![node];
        let mut found = Vec::new();
        while let Some(id) = stack.pop() {
            if self.local_name(id) == Some("script")
                && !self.started_scripts.contains(&id)
                && (self.attr(id, "src").is_some() || !self.text_content(id).is_empty())
            {
                found.push(id);
            }
            stack.extend(self.node(id).children.iter().rev());
        }
        for id in found {
            self.started_scripts.insert(id);
            self.inserted_scripts.push(id);
        }
    }

    /// Scripts that became connected by insertion since the last call, in
    /// tree order per insertion; each is returned once.
    pub fn take_inserted_scripts(&mut self) -> Vec<NodeId> {
        std::mem::take(&mut self.inserted_scripts)
    }

    /// Appends `child` as the last child of `parent`.
    pub fn append_child(&mut self, parent: NodeId, child: NodeId) -> Result<(), MutationError> {
        self.insert_before(parent, child, None)
    }

    /// Sets (or adds) an attribute; names are lowercased.
    pub fn set_attr(&mut self, id: NodeId, name: &str, value: &str) {
        let name = name.to_ascii_lowercase();
        if let NodeKind::Element { attrs, .. } = &mut self.nodes[id.index()].kind {
            let (old, changed) = match attrs.iter_mut().find(|a| a.name == name) {
                Some(a) if a.value == value => (Some(a.value.clone()), false),
                Some(a) => (
                    Some(std::mem::replace(&mut a.value, value.to_owned())),
                    true,
                ),
                None => {
                    attrs.push(Attribute {
                        name: name.clone(),
                        value: value.to_owned(),
                    });
                    (None, true)
                }
            };
            // Setting an attribute to its current value is still a mutation (DOM §4.9.2).
            self.note_custom_attr(id, &name, old.as_deref(), Some(value));
            if name == "src" && self.is_media(id) {
                self.media_changes.push(MediaChange::Source(id));
            }
            self.note_canvas_attr(id, &name);
            if changed {
                self.touch_attr(id, &name, old.as_deref(), Some(value));
            }
            self.record(Mutation::Attribute {
                target: id,
                name,
                old_value: old,
            });
        }
    }

    /// Removes an attribute if present.
    pub fn remove_attr(&mut self, id: NodeId, name: &str) {
        let name = name.to_ascii_lowercase();
        if let NodeKind::Element { attrs, .. } = &mut self.nodes[id.index()].kind
            && let Some(i) = attrs.iter().position(|a| a.name == name)
        {
            let old = attrs.remove(i).value;
            self.note_custom_attr(id, &name, Some(&old), None);
            self.note_canvas_attr(id, &name);
            self.touch_attr(id, &name, Some(&old), None);
            self.record(Mutation::Attribute {
                target: id,
                name,
                old_value: Some(old),
            });
        }
    }

    /// `textContent` setter: text/comment data, or replaces all children with one text node.
    pub fn set_text_content(&mut self, id: NodeId, text: &str) {
        match &mut self.nodes[id.index()].kind {
            NodeKind::Text(t) | NodeKind::Comment(t) => {
                let old = std::mem::replace(t, text.to_owned());
                self.record(Mutation::CharacterData {
                    target: id,
                    old_value: old,
                });
                if let Some(p) = self.node(id).parent {
                    self.touch_children(p, &[id]);
                }
            }
            NodeKind::Element { .. } | NodeKind::Document => {
                let removed = self.remove_children(id);
                let mut added = Vec::new();
                if !text.is_empty() {
                    let t = self.create_text(text);
                    self.nodes[t.index()].parent = Some(id);
                    self.nodes[id.index()].children.push(t);
                    added.push(t);
                }
                let changed = [removed.as_slice(), &added].concat();
                self.record_children(id, added, removed, None, None);
                self.touch_children(id, &changed);
            }
            NodeKind::Doctype { .. } => {}
        }
    }

    fn remove_children(&mut self, id: NodeId) -> Vec<NodeId> {
        let children = self.node(id).children.clone();
        self.note_custom(&children, false);
        self.note_media(&children, false);
        let children = std::mem::take(&mut self.nodes[id.index()].children);
        for &c in &children {
            self.nodes[c.index()].parent = None;
        }
        children
    }

    /// `innerHTML` setter: parses `html` as a fragment in the context of element
    /// `id` (for a `<template>`, into its contents).
    pub fn set_inner_html(&mut self, id: NodeId, html: &str) {
        let Some(context) = self.local_name(id).map(str::to_owned) else {
            return;
        };
        let name = html5ever::QualName::new(
            None,
            html5ever::ns!(html),
            html5ever::LocalName::from(context.as_str()),
        );
        let rc =
            html5ever::parse_fragment(RcDom::default(), Default::default(), name, Vec::new(), true)
                .one(html);
        let id = self.template_contents(id).unwrap_or(id);
        let removed = self.remove_children(id);
        // The fragment parser wraps the result in a synthetic <html> element.
        let root = rc.document.children.borrow().first().cloned();
        if let Some(root) = root {
            for child in root.children.borrow().iter() {
                self.import(child, Some(id));
            }
        }
        let added = self.node(id).children.clone();
        self.note_custom(&added, true);
        self.note_media(&added, true);
        let changed = [removed.as_slice(), &added].concat();
        self.record_children(id, added, removed, None, None);
        self.touch_children(id, &changed);
    }

    /// `innerHTML` getter (HTML fragment serialization, §13.3).
    pub fn inner_html(&self, id: NodeId) -> String {
        let mut out = String::new();
        let raw = self.local_name(id).is_some_and(|n| RAW_TEXT.contains(&n));
        for &c in &self.node(self.template_contents(id).unwrap_or(id)).children {
            self.serialize(c, raw, &mut out);
        }
        out
    }

    /// `outerHTML` getter.
    pub fn outer_html(&self, id: NodeId) -> String {
        let mut out = String::new();
        self.serialize(id, false, &mut out);
        out
    }

    fn serialize(&self, id: NodeId, raw_parent: bool, out: &mut String) {
        match &self.node(id).kind {
            NodeKind::Text(t) if raw_parent => out.push_str(t),
            NodeKind::Text(t) => escape(t, false, out),
            NodeKind::Comment(c) => {
                out.push_str("<!--");
                out.push_str(c);
                out.push_str("-->");
            }
            NodeKind::Doctype { name } => {
                out.push_str("<!DOCTYPE ");
                out.push_str(name);
                out.push('>');
            }
            NodeKind::Document => {
                for &c in &self.node(id).children {
                    self.serialize(c, false, out);
                }
            }
            NodeKind::Element { local_name, attrs } => {
                out.push('<');
                out.push_str(local_name);
                for a in attrs {
                    out.push(' ');
                    out.push_str(&a.name);
                    out.push_str("=\"");
                    escape(&a.value, true, out);
                    out.push('"');
                }
                out.push('>');
                if VOID.contains(&local_name.as_str()) {
                    return;
                }
                out.push_str(&self.inner_html(id));
                out.push_str("</");
                out.push_str(local_name);
                out.push('>');
            }
        }
    }

    /// Deep or shallow copy of `id` as a new detached subtree.
    pub fn clone_node(&mut self, id: NodeId, deep: bool) -> NodeId {
        let copy = self.push(self.node(id).kind.clone());
        if deep {
            for c in self.node(id).children.clone() {
                let cc = self.clone_node(c, true);
                self.nodes[cc.index()].parent = Some(copy);
                self.nodes[copy.index()].children.push(cc);
            }
        }
        if self.local_name(id) == Some("template") {
            let contents = self.new_template_contents(copy);
            let source = self.template_contents(id).filter(|_| deep);
            for c in source.map_or(Vec::new(), |s| self.node(s).children.clone()) {
                let cc = self.clone_node(c, true);
                self.nodes[cc.index()].parent = Some(contents);
                self.nodes[contents.index()].children.push(cc);
            }
        }
        copy
    }
}

fn escape(s: &str, attr: bool, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            '"' if attr => out.push_str("&quot;"),
            '<' if !attr => out.push_str("&lt;"),
            '>' if !attr => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fragment_into_full_document() {
        let doc = Document::parse_html("<h1>Hello, sinter!</h1>");
        // The HTML5 tree builder synthesizes html/head/body.
        for tag in ["html", "head", "body", "h1"] {
            assert!(doc.find_element(tag).is_some(), "missing <{tag}>");
        }
        let h1 = doc.find_element("h1").unwrap();
        assert_eq!(doc.text_content(h1), "Hello, sinter!");
        let body = doc.find_element("body").unwrap();
        assert_eq!(doc.node(h1).parent, Some(body));
    }

    #[test]
    fn template_contents_stay_out_of_the_tree() {
        let mut doc = Document::parse_html("<template id=t><p>in</p></template><p>out</p>");
        let t = doc.element_by_id("t").unwrap();
        assert_eq!(
            doc.elements()
                .filter(|&e| doc.local_name(e) == Some("p"))
                .count(),
            1
        );
        assert_eq!(doc.inner_html(t), "<p>in</p>");
        let contents = doc.template_contents(t).unwrap();
        assert!(doc.in_template(doc.node(contents).children[0]));
        let copy = doc.clone_node(t, true);
        doc.set_inner_html(t, "<b>new</b>");
        assert_eq!(
            doc.outer_html(t),
            "<template id=\"t\"><b>new</b></template>"
        );
        assert_eq!(doc.inner_html(copy), "<p>in</p>");
        assert!(doc.node(t).children.is_empty());
    }

    #[test]
    fn custom_element_changes_are_tracked() {
        let mut doc = Document::parse_html("<body></body>");
        doc.track_custom_elements();
        let body = doc.find_element("body").unwrap();
        let div = doc.create_element("div");
        let x = doc.create_element("x-a");
        doc.append_child(div, x).unwrap();
        doc.set_attr(div, "k", "v");
        doc.set_attr(x, "k", "v");
        doc.append_child(body, div).unwrap();
        doc.set_text_content(body, "");
        assert_eq!(
            doc.take_custom_changes(),
            [
                CustomChange::Attribute {
                    target: x,
                    name: "k".into(),
                    old_value: None,
                    new_value: Some("v".into())
                },
                CustomChange::Connected(vec![x]),
                CustomChange::Disconnected(vec![x]),
            ]
        );
    }

    #[test]
    fn mutations_and_serialization() {
        let mut doc = Document::parse_html("<body><p id=a>one</p><p id=b>two</p></body>");
        let body = doc.find_element("body").unwrap();
        let (a, b) = (
            doc.element_by_id("a").unwrap(),
            doc.element_by_id("b").unwrap(),
        );
        let g = doc.generation();

        let div = doc.create_element("DIV");
        doc.set_attr(div, "Class", "x\"y");
        doc.insert_before(body, div, Some(b)).unwrap();
        assert!(doc.generation() > g);
        assert_eq!(doc.next_sibling(a), Some(div));
        assert_eq!(doc.previous_sibling(b), Some(div));
        assert_eq!(doc.append_child(div, body), Err(MutationError::Hierarchy));
        assert_eq!(
            doc.insert_before(div, a, Some(b)),
            Err(MutationError::NotFound)
        );

        doc.set_inner_html(div, "<b>bold</b> &amp; <br>tail");
        assert_eq!(
            doc.outer_html(div),
            "<div class=\"x&quot;y\"><b>bold</b> &amp; <br>tail</div>"
        );
        doc.append_child(div, a).unwrap(); // moves <p id=a>
        assert_eq!(doc.node(body).children.first(), Some(&div));
        doc.set_text_content(div, "plain <text>");
        assert_eq!(doc.inner_html(div), "plain &lt;text&gt;");
        assert!(!doc.is_connected(a), "replaced children are detached");
        assert_eq!(doc.element_by_id("a"), None);

        let copy = doc.clone_node(b, true);
        assert_eq!(doc.text_content(copy), "two");
        assert!(doc.node(copy).parent.is_none());
        doc.detach(b);
        assert_eq!(doc.descendant_elements(body).count(), 1);
    }

    #[test]
    fn keeps_attributes() {
        let doc = Document::parse_html(r#"<a href="https://example.com" id=x>x</a>"#);
        let a = doc.find_element("a").unwrap();
        let NodeKind::Element { attrs, .. } = &doc.node(a).kind else {
            panic!()
        };
        assert_eq!(attrs.len(), 2);
        assert_eq!(attrs[0].value, "https://example.com");
    }

    #[test]
    fn records_mutations_only_while_on() {
        let mut d = Document::parse_html("<ul id=a><li id=x></li></ul><ol id=b></ol>");
        let (a, b, x) = (
            d.element_by_id("a").unwrap(),
            d.element_by_id("b").unwrap(),
            d.element_by_id("x").unwrap(),
        );
        d.set_attr(a, "class", "off");
        assert!(d.take_mutations().is_empty());
        d.record_mutations(true);
        // A move is a removal from the old parent, then an insertion into the new one.
        d.append_child(b, x).unwrap();
        d.set_attr(b, "class", "c");
        d.remove_attr(a, "class");
        assert_eq!(
            d.take_mutations(),
            vec![
                Mutation::ChildList {
                    target: a,
                    added: vec![],
                    removed: vec![x],
                    previous_sibling: None,
                    next_sibling: None,
                },
                Mutation::ChildList {
                    target: b,
                    added: vec![x],
                    removed: vec![],
                    previous_sibling: None,
                    next_sibling: None,
                },
                Mutation::Attribute {
                    target: b,
                    name: "class".into(),
                    old_value: None,
                },
                Mutation::Attribute {
                    target: a,
                    name: "class".into(),
                    old_value: Some("off".into()),
                },
            ]
        );
        d.record_mutations(false);
        d.set_attr(a, "id", "z");
        assert!(d.take_mutations().is_empty());
    }

    #[test]
    fn media_changes_are_tracked() {
        let mut d = Document::parse_html("<body><video id=v></video><div id=box></div></body>");
        let v = d.element_by_id("v").unwrap();
        let body = d.find_element("body").unwrap();
        assert!(d.take_media_changes().is_empty(), "parsing is not a change");

        d.set_attr(v, "class", "x");
        assert!(d.take_media_changes().is_empty(), "only src matters");
        d.set_attr(v, "src", "a.mp4");
        assert_eq!(d.take_media_changes(), [MediaChange::Source(v)]);

        // A <source> child reports its media parent; elsewhere it is ignored.
        let s = d.create_element("source");
        d.append_child(body, s).unwrap();
        assert!(d.take_media_changes().is_empty());
        d.append_child(v, s).unwrap();
        assert_eq!(d.take_media_changes(), [MediaChange::Inserted(v)]);

        // Removal of an ancestor counts, as does media arriving through innerHTML.
        let holder = d.element_by_id("box").unwrap();
        d.append_child(holder, v).unwrap();
        d.take_media_changes();
        d.detach(holder);
        assert_eq!(d.take_media_changes(), [MediaChange::Removed(v)]);
        d.set_inner_html(body, "<p><audio src=x.mp3></audio></p>");
        let a = d.find_element("audio").unwrap();
        assert_eq!(d.take_media_changes(), [MediaChange::Inserted(a)]);
    }
}
