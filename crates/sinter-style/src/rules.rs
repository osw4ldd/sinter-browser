//! Finding the rules that may apply to an element without trying all of them.
//!
//! WebKit counterpart: `RuleSet` (rules hashed by the subject's id, class or tag).

use std::collections::HashMap;
use std::sync::Arc;

use sinter_dom::{Document, NodeId, NodeKind};

use crate::css::Rule;
use crate::selector::{PseudoElement, Selector};

/// Names of the ancestors of an element, as a Bloom filter: a name it lacks belongs to
/// no ancestor. Most rules of a page name an ancestor that an element does not have.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Ancestors([u64; 16]);

impl Ancestors {
    pub(crate) fn add(&mut self, doc: &Document, el: NodeId) {
        let mut set = |h: u32| self.0[h as usize / 64 % 16] |= 1 << (h % 64);
        if let Some(tag) = doc.local_name(el) {
            set(hash(b' ', tag));
        }
        if let Some(id) = doc.attr(el, "id") {
            set(hash(b'#', id));
        }
        for class in doc.attr(el, "class").unwrap_or("").split_ascii_whitespace() {
            set(hash(b'.', class));
        }
    }

    fn may_have(&self, h: u32) -> bool {
        self.0[h as usize / 64 % 16] & (1 << (h % 64)) != 0
    }
}

/// FNV-1a of a tag (`' '`), id (`'#'`) or class (`'.'`), ignoring case as quirks mode does.
pub(crate) fn hash(kind: u8, name: &str) -> u32 {
    let hash = [kind]
        .into_iter()
        .chain(name.bytes())
        .fold(0x811c_9dc5u32, |h, b| {
            (h ^ u32::from(b.to_ascii_lowercase())).wrapping_mul(0x0100_0193)
        });
    // The low bits alone vary little between short names.
    hash ^ (hash >> 16)
}

/// Ancestor names checked per selector before matching it.
const MAX_NEEDS: usize = 4;

#[derive(Debug, Clone, Copy)]
struct Entry {
    rule: u32,
    selector: u32,
    /// Hashes of names that ancestors must have; the last one is repeated.
    needs: Option<[u32; MAX_NEEDS]>,
}

impl Entry {
    fn new(rule: usize, selector: usize, sel: &Selector) -> Entry {
        let mut names = Vec::new();
        sel.ancestor_names(&mut names);
        Entry {
            rule: rule as u32,
            selector: selector as u32,
            needs: (names.last())
                .map(|last| std::array::from_fn(|i| *names.get(i).unwrap_or(last))),
        }
    }
}

/// Selectors by one feature their subject must have.
#[derive(Debug, Default)]
pub(crate) struct RuleIndex {
    ids: HashMap<String, Vec<Entry>>,
    classes: HashMap<String, Vec<Entry>>,
    attrs: HashMap<String, Vec<Entry>>,
    tags: HashMap<String, Vec<Entry>>,
    other: Vec<Entry>,
}

/// The feature a selector is filed under.
pub(crate) enum Key<'a> {
    Id(&'a str),
    Class(&'a str),
    Attr(&'a str),
    Tag(&'a str),
    Any,
}

impl RuleIndex {
    /// Indexes the selectors with (`pseudo`) or without a pseudo-element.
    pub(crate) fn new(rules: &[Arc<Rule>], pseudo: bool) -> RuleIndex {
        let mut index = RuleIndex::default();
        for (r, rule) in rules.iter().enumerate() {
            for (s, sel) in rule.selectors.iter().enumerate() {
                if sel.element().is_some() != pseudo {
                    continue;
                }
                let list = match sel.key() {
                    // Ids and classes ignore case in quirks mode; `matches` decides.
                    Key::Id(k) => index.ids.entry(k.to_ascii_lowercase()).or_default(),
                    Key::Class(k) => index.classes.entry(k.to_ascii_lowercase()).or_default(),
                    Key::Attr(k) => index.attrs.entry(k.to_owned()).or_default(),
                    Key::Tag(k) => index.tags.entry(k.to_owned()).or_default(),
                    Key::Any => &mut index.other,
                };
                list.push(Entry::new(r, s, sel));
            }
        }
        index
    }

    /// The rules that match `el` (or its pseudo-element `which`), in order, each with
    /// the highest specificity among its matching selectors. `ancestors` holds at least
    /// the ancestors of `el`.
    pub(crate) fn matching(
        &self,
        rules: &[Arc<Rule>],
        doc: &Document,
        el: NodeId,
        which: Option<PseudoElement>,
        ancestors: Option<&Ancestors>,
    ) -> Vec<(u32, u32)> {
        let NodeKind::Element {
            local_name, attrs, ..
        } = &doc.node(el).kind
        else {
            return Vec::new();
        };
        let mut out: Vec<(u32, u32)> = Vec::new();
        let mut check = |entries: Option<&Vec<Entry>>| {
            for e in entries.into_iter().flatten() {
                if let (Some(needs), Some(ancestors)) = (&e.needs, ancestors)
                    && !needs.iter().all(|h| ancestors.may_have(*h))
                {
                    continue;
                }
                let sel: &Selector = &rules[e.rule as usize].selectors[e.selector as usize];
                let matches = match which {
                    None => sel.matches(doc, el),
                    Some(w) => sel.matches_element(doc, el, w),
                };
                if matches {
                    out.push((e.rule, sel.specificity()));
                }
            }
        };
        if let Some(id) = doc.attr(el, "id") {
            check(self.ids.get(&id.to_ascii_lowercase()));
        }
        if let Some(class) = doc.attr(el, "class") {
            for c in class.split_ascii_whitespace() {
                check(self.classes.get(&c.to_ascii_lowercase()));
            }
        }
        if !self.attrs.is_empty() {
            for a in attrs {
                check(self.attrs.get(a.name.as_str()));
            }
        }
        check(self.tags.get(local_name));
        check(Some(&self.other));
        out.sort_unstable();
        // Sorted by specificity within a rule: keep the last.
        out.dedup_by(|next, kept| {
            let same = next.0 == kept.0;
            if same {
                *kept = *next;
            }
            same
        });
        out
    }
}
