//! Finding the rules that may apply to an element without trying all of them.
//!
//! WebKit counterpart: `RuleSet` (rules hashed by the subject's id, class or tag).

use std::collections::HashMap;
use std::sync::Arc;

use sinter_dom::{Document, NodeId, NodeKind};

use crate::css::Rule;
use crate::selector::{PseudoElement, Selector};

/// (rule, selector) indices.
type Entry = (u32, u32);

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
                list.push((r as u32, s as u32));
            }
        }
        index
    }

    /// The rules that match `el` (or its pseudo-element `which`), in order, each with
    /// the highest specificity among its matching selectors.
    pub(crate) fn matching(
        &self,
        rules: &[Arc<Rule>],
        doc: &Document,
        el: NodeId,
        which: Option<PseudoElement>,
    ) -> Vec<(u32, u32)> {
        let NodeKind::Element {
            local_name, attrs, ..
        } = &doc.node(el).kind
        else {
            return Vec::new();
        };
        let mut out: Vec<(u32, u32)> = Vec::new();
        let mut check = |entries: Option<&Vec<Entry>>| {
            for &(r, s) in entries.into_iter().flatten() {
                let sel: &Selector = &rules[r as usize].selectors[s as usize];
                let matches = match which {
                    None => sel.matches(doc, el),
                    Some(w) => sel.matches_element(doc, el, w),
                };
                if matches {
                    out.push((r, sel.specificity()));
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
