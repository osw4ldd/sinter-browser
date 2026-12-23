//! What style resolution derives from the style sheets alone, kept between resolutions.
//!
//! A page with thousands of rules restyles after every change of its DOM; filing its
//! rules again took longer than matching them.

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};

use crate::css::{Rule, Value};
use crate::fonts::FontFace;
use crate::media::Viewport;
use crate::rules::RuleIndex;
use crate::sheet_cache::Rules;
use crate::{StateRules, layer_ranks, ua_rules};

/// Sets of style sheets kept: those of a few pages, or of one page while it loads.
const MAX_SETS: usize = 4;

/// The author rules that apply in a viewport, with their indexes.
#[derive(Debug)]
pub(crate) struct Cascade {
    pub(crate) author: Vec<Arc<Rule>>,
    /// Cascade layer rank of each author rule.
    pub(crate) layers: Vec<u32>,
    pub(crate) index: RuleIndex,
    /// Author selectors with `::before` / `::after`.
    pub(crate) pseudo_index: RuleIndex,
    pub(crate) has_pseudos: bool,
    pub(crate) font_faces: Vec<FontFace>,
    pub(crate) state_rules: Arc<StateRules>,
    /// Attributes that selectors and `attr()` look at; those that `:has()` looks at.
    pub(crate) attrs: Arc<HashSet<String>>,
    pub(crate) has_attrs: Option<Arc<HashSet<String>>>,
}

fn collect_attr_functions(v: &Value, found: &mut HashSet<String>) {
    if let Value::Function(name, args) = v {
        if name == "attr"
            && let Some(Value::Ident(attr)) = args.first()
        {
            found.insert(attr.to_ascii_lowercase());
        }
        args.iter().for_each(|a| collect_attr_functions(a, found));
    }
}

impl Cascade {
    fn new(sheets: &[Rules], viewport: Viewport) -> Cascade {
        let author: Vec<Arc<Rule>> = sheets
            .iter()
            .flat_map(|rules| rules.iter())
            .filter(|r| r.media.iter().all(|m| m.matches(viewport)))
            .cloned()
            .collect();
        let (mut attrs, mut has_attrs) = (HashSet::new(), None);
        for rule in ua_rules().iter().chain(&author) {
            for s in &rule.selectors {
                s.attrs(&mut attrs, &mut has_attrs);
            }
            for v in rule.declarations.iter().flat_map(|d| &d.value) {
                collect_attr_functions(v, &mut attrs);
            }
        }
        Cascade {
            layers: layer_ranks(&author),
            index: RuleIndex::new(&author, false),
            pseudo_index: RuleIndex::new(&author, true),
            has_pseudos: author
                .iter()
                .any(|rule| rule.selectors.iter().any(|s| s.element().is_some())),
            font_faces: author
                .iter()
                .filter_map(|rule| rule.font_face.as_deref().cloned())
                .collect(),
            state_rules: Arc::new(StateRules::collect(
                ua_rules().iter().chain(&author).map(|r| &**r),
            )),
            attrs: Arc::new(attrs),
            has_attrs: has_attrs.map(Arc::new),
            author,
        }
    }

    /// The cascade of `sheets`, built now or earlier.
    pub(crate) fn of(sheets: Vec<Rules>, viewport: Viewport) -> Arc<Cascade> {
        // The sheets are kept with the entry, so equal pointers mean equal sheets.
        type Entry = (Vec<Rules>, Viewport, Arc<Cascade>);
        static CACHE: OnceLock<Mutex<VecDeque<Entry>>> = OnceLock::new();
        let cache = CACHE.get_or_init(Mutex::default);
        let same = |(s, v, _): &Entry| {
            *v == viewport
                && s.len() == sheets.len()
                && s.iter().zip(&sheets).all(|(a, b)| Arc::ptr_eq(a, b))
        };
        if let Ok(mut c) = cache.lock()
            && let Some(i) = c.iter().rposition(same)
            && let Some(hit) = c.remove(i)
        {
            let cascade = hit.2.clone();
            c.push_back(hit);
            return cascade;
        }
        let cascade = Arc::new(Cascade::new(&sheets, viewport));
        if let Ok(mut c) = cache.lock() {
            c.push_back((sheets, viewport, cascade.clone()));
            if c.len() > MAX_SETS {
                c.pop_front();
            }
        }
        cascade
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheet_cache::rules;

    #[test]
    fn kept_per_sheets_and_viewport() {
        let view = |width| Viewport {
            width,
            height: 600.0,
        };
        let a = || rules("@media (min-width: 500px) { .cascade-test { color: red } }");
        let b = || rules(".cascade-test::before { content: 'x' }");
        let wide = Cascade::of(vec![a(), b()], view(800.0));
        assert!(Arc::ptr_eq(
            &wide,
            &Cascade::of(vec![a(), b()], view(800.0))
        ));
        assert_eq!((wide.author.len(), wide.has_pseudos), (2, true));
        assert_eq!(Cascade::of(vec![a(), b()], view(400.0)).author.len(), 1);
        assert_eq!(Cascade::of(vec![a()], view(800.0)).author.len(), 1);
    }
}
