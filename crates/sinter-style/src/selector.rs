//! Selector representation and right-to-left matching.
//!
//! WebKit counterpart: `Source/WebCore/css/SelectorChecker.cpp`.

use std::collections::HashSet;

use sinter_dom::{Document, NodeId};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttrOp {
    Exists,
    Equals(String),
    Includes(String),
    DashMatch(String),
    Prefix(String),
    Suffix(String),
    Substring(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttrSel {
    pub name: String,
    pub op: AttrOp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pseudo {
    AnyLink,
    Root,
    /// `:nth-child()` and friends (`:first-child` is `0n+1`): the element's
    /// 1-based index among its siblings (of the same type, or matching `of`),
    /// counted from the end when `last`, equals `a*n + b` for some `n >= 0`.
    Nth {
        a: i32,
        b: i32,
        of_type: bool,
        last: bool,
        of: Option<Vec<Selector>>,
    },
    OnlyChild {
        of_type: bool,
    },
    Empty,
    Checked,
    /// `:disabled` (`true`) or `:enabled` (`false`) on form controls.
    Disabled(bool),
    /// `:required` (`true`) or `:optional` (`false`) on form fields.
    Required(bool),
    Not(Vec<Selector>),
    /// `:is()` (counts for specificity) or `:where()` (does not).
    Is(Vec<Selector>, bool),
    /// `:has()`: some descendant (`false`) or child (`true`) matches.
    Has(Vec<Selector>, bool),
    Lang(String),
    /// A user-interaction state (see [`sinter_dom::ElementState`]).
    State(StatePseudo),
    /// Valid but unsupported (`:visited`, unknown names…): never matches.
    Never,
}

/// Dynamic pseudo-classes that follow the user's pointer and focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatePseudo {
    Hover,
    Active,
    Focus,
    FocusWithin,
    FocusVisible,
}

impl Pseudo {
    pub(crate) fn nth(a: i32, b: i32, of_type: bool, last: bool) -> Pseudo {
        Pseudo::Nth {
            a,
            b,
            of_type,
            last,
            of: None,
        }
    }

    /// Specificity contribution (packed like [`Selector::specificity`]).
    fn specificity(&self) -> u32 {
        let max = |l: &[Selector]| l.iter().map(Selector::specificity).max().unwrap_or(0);
        match self {
            Pseudo::Not(l) | Pseudo::Is(l, true) | Pseudo::Has(l, _) => max(l),
            Pseudo::Is(_, false) => 0,
            Pseudo::Nth { of: Some(l), .. } => (1 << 10) + max(l),
            _ => 1 << 10,
        }
    }
}

/// How a selector depends on the interaction state ([`Selector::state_dependency`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StateDependency {
    pub subject_only: bool,
}

impl Pseudo {
    /// (uses a state pseudo-class itself, uses one inside a nested selector list).
    fn state_use(&self) -> (bool, bool) {
        let nested = |l: &[Selector]| l.iter().any(|s| s.state_dependency().is_some());
        match self {
            Pseudo::State(_) => (true, false),
            Pseudo::Not(l) | Pseudo::Is(l, _) | Pseudo::Has(l, _) => (false, nested(l)),
            Pseudo::Nth { of: Some(l), .. } => (false, nested(l)),
            _ => (false, false),
        }
    }
}

/// Generated-content pseudo-elements.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PseudoElement {
    Before,
    After,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Combinator {
    Descendant,
    Child,
    NextSibling,
    SubsequentSibling,
}

/// A compound selector (`a.b#c[d]:first-child`). `tag == None` means universal.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Compound {
    pub tag: Option<String>,
    pub id: Option<String>,
    pub classes: Vec<String>,
    pub attrs: Vec<AttrSel>,
    pub pseudos: Vec<Pseudo>,
    /// `::before` / `::after` (only meaningful on the subject compound).
    pub element: Option<PseudoElement>,
}

/// A complex selector stored right-to-left: `compounds[0]` is the subject and
/// `combinators[i]` relates `compounds[i]` to `compounds[i + 1]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selector {
    compounds: Vec<Compound>,
    combinators: Vec<Combinator>,
    specificity: u32,
}

impl Selector {
    /// Builds from left-to-right parts.
    pub(crate) fn new(mut compounds: Vec<Compound>, mut combinators: Vec<Combinator>) -> Self {
        compounds.reverse();
        combinators.reverse();
        let (mut a, mut b, mut c) = (0u32, 0u32, 0u32);
        let mut extra = 0u32;
        for k in &compounds {
            a += u32::from(k.id.is_some());
            b += (k.classes.len() + k.attrs.len()) as u32;
            c += u32::from(k.tag.is_some()) + u32::from(k.element.is_some());
            extra = extra.saturating_add(k.pseudos.iter().map(Pseudo::specificity).sum::<u32>());
        }
        Selector {
            compounds,
            combinators,
            specificity: ((a.min(1023) << 20) | (b.min(1023) << 10) | c.min(1023))
                .saturating_add(extra),
        }
    }

    /// Whether matching depends on the interaction state, and whether that
    /// dependency is confined to the subject compound (so a state change can
    /// only affect the elements whose own state changed).
    pub fn state_dependency(&self) -> Option<StateDependency> {
        let mut found = false;
        let mut subject_only = true;
        for (i, c) in self.compounds.iter().enumerate() {
            for p in &c.pseudos {
                let (direct, nested) = p.state_use();
                if direct || nested {
                    found = true;
                }
                if nested || (direct && i > 0) {
                    subject_only = false;
                }
            }
        }
        found.then_some(StateDependency { subject_only })
    }

    /// Adds the attributes this selector looks at to `all`, and those that its `:has()`
    /// arguments look at to `has` (set if there are any).
    pub(crate) fn attrs(&self, all: &mut HashSet<String>, has: &mut Option<HashSet<String>>) {
        let mut add = |name: &str| {
            if !all.contains(name) {
                all.insert(name.to_ascii_lowercase());
            }
        };
        for c in &self.compounds {
            if c.id.is_some() {
                add("id");
            }
            if !c.classes.is_empty() {
                add("class");
            }
            c.attrs.iter().for_each(|a| add(&a.name));
            for p in &c.pseudos {
                match p {
                    Pseudo::AnyLink => add("href"),
                    Pseudo::Checked => ["checked", "selected", "type"]
                        .into_iter()
                        .for_each(&mut add),
                    Pseudo::Disabled(_) => add("disabled"),
                    Pseudo::Required(_) => add("required"),
                    Pseudo::Lang(_) => add("lang"),
                    _ => {}
                }
            }
        }
        for p in self.compounds.iter().flat_map(|c| &c.pseudos) {
            match p {
                Pseudo::Not(l) | Pseudo::Is(l, _) | Pseudo::Nth { of: Some(l), .. } => {
                    l.iter().for_each(|s| s.attrs(all, has));
                }
                Pseudo::Has(l, _) => {
                    let mut inner = has.take().unwrap_or_default();
                    l.iter().for_each(|s| s.attrs(&mut inner, &mut None));
                    all.extend(inner.iter().cloned());
                    *has = Some(inner);
                }
                _ => {}
            }
        }
    }

    /// Hashes of tags, ids and classes that some ancestor of a matching element has.
    pub(crate) fn ancestor_names(&self, out: &mut Vec<u32>) {
        use crate::rules::hash;
        for (c, combinator) in self.compounds.iter().skip(1).zip(&self.combinators) {
            // The ancestors of a sibling are those of the element, itself it is none.
            if matches!(combinator, Combinator::Descendant | Combinator::Child) {
                out.extend(c.id.iter().map(|n| hash(b'#', n)));
                out.extend(c.classes.iter().map(|n| hash(b'.', n)));
                out.extend(c.tag.iter().map(|n| hash(b' ', n)));
            }
        }
    }

    /// A feature every matching element has, for looking rules up.
    pub(crate) fn key(&self) -> crate::rules::Key<'_> {
        use crate::rules::Key;
        let Some(c) = self.compounds.first() else {
            return Key::Any;
        };
        if let Some(id) = &c.id {
            Key::Id(id)
        } else if let Some(class) = c.classes.first() {
            Key::Class(class)
        } else if let Some(tag) = &c.tag {
            Key::Tag(tag)
        } else if let Some(a) = c.attrs.first() {
            Key::Attr(&a.name)
        } else {
            Key::Any
        }
    }

    /// The pseudo-element this selector styles, if any.
    pub fn element(&self) -> Option<PseudoElement> {
        self.compounds.first().and_then(|c| c.element)
    }

    /// Whether the selector matches `el`'s pseudo-element `which`.
    pub fn matches_element(&self, doc: &Document, el: NodeId, which: PseudoElement) -> bool {
        self.element() == Some(which) && self.match_from(doc, 0, el)
    }

    /// Specificity packed as `a << 20 | b << 10 | c`.
    pub fn specificity(&self) -> u32 {
        self.specificity
    }

    /// Whether the selector matches the element itself (not one of its pseudo-elements).
    pub fn matches(&self, doc: &Document, el: NodeId) -> bool {
        self.element().is_none() && self.match_from(doc, 0, el)
    }

    fn match_from(&self, doc: &Document, i: usize, el: NodeId) -> bool {
        if !matches_compound(doc, el, &self.compounds[i]) {
            return false;
        }
        let Some(&comb) = self.combinators.get(i) else {
            return true;
        };
        match comb {
            Combinator::Child => doc
                .parent_element(el)
                .is_some_and(|p| self.match_from(doc, i + 1, p)),
            Combinator::Descendant => {
                let mut cur = doc.parent_element(el);
                while let Some(p) = cur {
                    if self.match_from(doc, i + 1, p) {
                        return true;
                    }
                    cur = doc.parent_element(p);
                }
                false
            }
            Combinator::NextSibling => doc
                .preceding_element_siblings(el)
                .next()
                .is_some_and(|s| self.match_from(doc, i + 1, s)),
            Combinator::SubsequentSibling => doc
                .preceding_element_siblings(el)
                .any(|s| self.match_from(doc, i + 1, s)),
        }
    }
}

fn matches_compound(doc: &Document, el: NodeId, c: &Compound) -> bool {
    if let Some(tag) = &c.tag
        && doc.local_name(el) != Some(tag.as_str())
    {
        return false;
    }
    let quirks = doc.is_quirks();
    let same = |a: &str, b: &str| {
        if quirks {
            a.eq_ignore_ascii_case(b)
        } else {
            a == b
        }
    };
    if let Some(id) = &c.id
        && !doc.attr(el, "id").is_some_and(|v| same(v, id))
    {
        return false;
    }
    if !c.classes.is_empty() {
        let Some(class_attr) = doc.attr(el, "class") else {
            return false;
        };
        if !c
            .classes
            .iter()
            .all(|cl| class_attr.split_ascii_whitespace().any(|x| same(x, cl)))
        {
            return false;
        }
    }
    for a in &c.attrs {
        let Some(v) = doc.attr(el, &a.name) else {
            return false;
        };
        let ok = match &a.op {
            AttrOp::Exists => true,
            AttrOp::Equals(x) => v == x,
            AttrOp::Includes(x) => v.split_ascii_whitespace().any(|w| w == x),
            AttrOp::DashMatch(x) => {
                v == x
                    || v.strip_prefix(x.as_str())
                        .is_some_and(|r| r.starts_with('-'))
            }
            AttrOp::Prefix(x) => !x.is_empty() && v.starts_with(x.as_str()),
            AttrOp::Suffix(x) => !x.is_empty() && v.ends_with(x.as_str()),
            AttrOp::Substring(x) => !x.is_empty() && v.contains(x.as_str()),
        };
        if !ok {
            return false;
        }
    }
    c.pseudos.iter().all(|p| match p {
        Pseudo::AnyLink => {
            matches!(doc.local_name(el), Some("a" | "area")) && doc.attr(el, "href").is_some()
        }
        Pseudo::Root => doc.parent_element(el).is_none(),
        Pseudo::Nth {
            a,
            b,
            of_type,
            last,
            of,
        } => {
            let counts = |s: NodeId| {
                (!of_type || doc.local_name(s) == doc.local_name(el))
                    && of
                        .as_ref()
                        .is_none_or(|l| l.iter().any(|x| x.matches(doc, s)))
            };
            if of
                .as_ref()
                .is_some_and(|l| !l.iter().any(|x| x.matches(doc, el)))
            {
                return false;
            }
            let before = if *last {
                doc.following_element_siblings(el)
                    .filter(|&s| counts(s))
                    .count()
            } else {
                doc.preceding_element_siblings(el)
                    .filter(|&s| counts(s))
                    .count()
            };
            nth_matches(*a, *b, before as i32 + 1)
        }
        Pseudo::OnlyChild { of_type } => {
            let same = |s: NodeId| !of_type || doc.local_name(s) == doc.local_name(el);
            !doc.preceding_element_siblings(el).any(same)
                && !doc.following_element_siblings(el).any(same)
        }
        Pseudo::Empty => doc
            .node(el)
            .children
            .iter()
            .all(|&c| match &doc.node(c).kind {
                sinter_dom::NodeKind::Text(t) => t.is_empty(),
                sinter_dom::NodeKind::Element { .. } => false,
                _ => true,
            }),
        Pseudo::Checked => match doc.local_name(el) {
            Some("input") => doc.attr(el, "checked").is_some(),
            Some("option") => doc.attr(el, "selected").is_some(),
            _ => false,
        },
        Pseudo::Disabled(want) => {
            let control = matches!(
                doc.local_name(el),
                Some("button" | "input" | "select" | "textarea" | "option" | "fieldset")
            );
            control && (doc.attr(el, "disabled").is_some() == *want)
        }
        Pseudo::Required(want) => {
            matches!(doc.local_name(el), Some("input" | "select" | "textarea"))
                && (doc.attr(el, "required").is_some() == *want)
        }
        Pseudo::Not(l) => !l.iter().any(|s| s.matches(doc, el)),
        Pseudo::Is(l, _) => l.iter().any(|s| s.matches(doc, el)),
        Pseudo::Has(l, child_only) => {
            let hit = |n: NodeId| l.iter().any(|s| s.matches(doc, n));
            if *child_only {
                doc.node(el)
                    .children
                    .iter()
                    .any(|&c| doc.is_element(c) && hit(c))
            } else {
                doc.descendant_elements(el).any(hit)
            }
        }
        Pseudo::Lang(want) => {
            let mut cur = Some(el);
            while let Some(n) = cur {
                if let Some(l) = doc.attr(n, "lang") {
                    let l = l.to_ascii_lowercase();
                    return l == *want
                        || l.strip_prefix(want.as_str())
                            .is_some_and(|r| r.starts_with('-'));
                }
                cur = doc.parent_element(n);
            }
            false
        }
        Pseudo::State(s) => {
            let st = doc.state();
            match s {
                StatePseudo::Hover => st.hover.is_some_and(|h| doc.is_inclusive_descendant(h, el)),
                StatePseudo::Active => st
                    .active
                    .is_some_and(|a| doc.is_inclusive_descendant(a, el)),
                StatePseudo::Focus => st.focus == Some(el),
                StatePseudo::FocusVisible => st.focus == Some(el) && st.focus_visible,
                StatePseudo::FocusWithin => {
                    st.focus.is_some_and(|f| doc.is_inclusive_descendant(f, el))
                }
            }
        }
        Pseudo::Never => false,
    })
}

/// Whether `index = a*n + b` for some integer `n >= 0`.
fn nth_matches(a: i32, b: i32, index: i32) -> bool {
    if a == 0 {
        return index == b;
    }
    let d = index - b;
    d % a == 0 && d / a >= 0
}

#[cfg(test)]
mod tests {
    use crate::css::parse_stylesheet;
    use sinter_dom::Document;

    fn sel(s: &str) -> super::Selector {
        parse_stylesheet(&format!("{s} {{}}"))[0].selectors[0].clone()
    }

    #[test]
    fn interaction_state() {
        let mut doc = Document::parse_html(
            "<nav><ul><li><a href=/>x</a></li></ul></nav><form><input id=q></form>",
        );
        let (nav, li, a) = (
            doc.find_element("nav").unwrap(),
            doc.find_element("li").unwrap(),
            doc.find_element("a").unwrap(),
        );
        let (form, q) = (
            doc.find_element("form").unwrap(),
            doc.element_by_id("q").unwrap(),
        );
        doc.set_state(sinter_dom::ElementState {
            hover: Some(a),
            active: None,
            focus: Some(q),
            focus_visible: true,
        });
        assert!(sel("a:hover").matches(&doc, a));
        assert!(
            sel("li:hover").matches(&doc, li),
            "ancestors are hovered too"
        );
        assert!(!sel("form:hover").matches(&doc, form));
        assert!(!sel("a:active").matches(&doc, a));
        assert!(sel("input:focus").matches(&doc, q));
        assert!(sel("input:focus-visible").matches(&doc, q));
        assert!(!sel("form:focus").matches(&doc, form));
        assert!(sel("form:focus-within").matches(&doc, form));
        assert!(!sel("a:visited").matches(&doc, a));
        assert_eq!(
            sel("a:hover").state_dependency(),
            Some(super::StateDependency { subject_only: true })
        );
        assert_eq!(
            sel("nav:hover a").state_dependency(),
            Some(super::StateDependency {
                subject_only: false
            })
        );
        assert_eq!(
            sel("li:has(:focus)").state_dependency(),
            Some(super::StateDependency {
                subject_only: false
            })
        );
        assert_eq!(sel("nav a").state_dependency(), None);
        let _ = nav;
    }

    #[test]
    fn matching() {
        let doc = Document::parse_html(
            r#"<div id=main class="a b"><p class=x>1</p><p>2</p><span><a href="/">l</a></span></div>"#,
        );
        let p1 = doc.find_element("p").unwrap();
        let a = doc.find_element("a").unwrap();
        let div = doc.find_element("div").unwrap();
        assert!(sel("div#main.a.b").matches(&doc, div));
        assert!(!sel("div.c").matches(&doc, div));
        assert!(sel("div > p.x").matches(&doc, p1));
        assert!(sel("body p:first-child").matches(&doc, p1));
        assert!(sel("div a").matches(&doc, a));
        assert!(!sel("div > a").matches(&doc, a));
        assert!(sel("a:any-link").matches(&doc, a));
        assert!(sel("a[href^='/']").matches(&doc, a));
        assert!(!sel("a:hover").matches(&doc, a));
        let p2 = doc
            .elements()
            .filter(|&e| doc.local_name(e) == Some("p"))
            .nth(1)
            .unwrap();
        assert!(sel("p + p").matches(&doc, p2));
        assert!(sel(".x ~ p").matches(&doc, p2));
        assert!(!sel("p + p").matches(&doc, p1));
        assert!(sel("p:not(.x)").matches(&doc, p2));
        assert!(!sel("p:not(.x)").matches(&doc, p1));
        assert!(sel(":is(span, p).x").matches(&doc, p1));
        assert!(sel("div:has(a)").matches(&doc, div));
        assert!(!sel("div:has(> a)").matches(&doc, div));
        assert!(sel("p:nth-child(2)").matches(&doc, p2));
        assert!(sel("p:nth-child(odd)").matches(&doc, p1));
        assert!(sel("p:nth-last-of-type(1)").matches(&doc, p2));
        assert!(sel("span:only-of-type").matches(&doc, doc.find_element("span").unwrap()));
        assert!(sel("p:nth-child(-n+1)").matches(&doc, p1));
        assert!(!sel("p:nth-child(-n+1)").matches(&doc, p2));
        assert!(
            !sel("p::before").matches(&doc, p1),
            "pseudo-element rules skip the element"
        );
        assert!(sel("p::before").matches_element(&doc, p1, super::PseudoElement::Before));
    }

    #[test]
    fn specificity() {
        assert_eq!(sel("#a .b c").specificity(), (1 << 20) | (1 << 10) | 1);
        assert_eq!(sel("*").specificity(), 0);
        assert_eq!(sel("a:first-child[x]").specificity(), (2 << 10) | 1);
        assert_eq!(sel(":where(#a) b").specificity(), 1);
        assert_eq!(sel(":is(#a, b) c").specificity(), (1 << 20) | 1);
    }

    #[test]
    fn class_names_keep_their_case() {
        let doc = Document::parse_html(
            r#"<!doctype html><nav class="gUOgcu"><a href="/" class=Main>x</a></nav><p class=guogcu>y</p>"#,
        );
        let nav = doc.find_element("nav").unwrap();
        let a = doc.find_element("a").unwrap();
        let p = doc.find_element("p").unwrap();
        assert!(sel(".gUOgcu").matches(&doc, nav));
        assert!(
            !sel(".gUOgcu").matches(&doc, p),
            "class names are case-sensitive"
        );
        assert!(sel("NAV.gUOgcu > A.Main:LINK").matches(&doc, a));
        assert!(sel(":NOT(.guogcu)").matches(&doc, nav));
        assert!(!sel(".main").matches(&doc, a));
    }

    #[test]
    fn quirks_mode_classes_ignore_case() {
        let doc = Document::parse_html(r#"<p class=Foo id=Bar>x</p>"#);
        assert!(doc.is_quirks());
        let p = doc.find_element("p").unwrap();
        assert!(sel(".foo#bar").matches(&doc, p));
        let doc = Document::parse_html(r#"<!doctype html><p class=Foo>x</p>"#);
        let p = doc.find_element("p").unwrap();
        assert!(!doc.is_quirks() && !sel(".foo").matches(&doc, p));
    }
}
