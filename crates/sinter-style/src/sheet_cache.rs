//! Parsed style sheets, kept between style resolutions.
//!
//! Styles are resolved again after every DOM change, while the sheets of a page
//! rarely change; parsing them took most of that time.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock};

use crate::css::{self, Rule};

/// Sheet text kept, in bytes; the sheets used longest ago go first.
const MAX_BYTES: usize = 32 << 20;

pub(crate) type Rules = Arc<[Arc<Rule>]>;

#[derive(Default)]
struct Cache {
    /// Least recently used first.
    sheets: VecDeque<(Arc<str>, Rules)>,
    bytes: usize,
}

/// The rules of `text`, parsed now or earlier.
pub(crate) fn rules(text: &str) -> Rules {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    let cache = CACHE.get_or_init(Mutex::default);
    if let Ok(mut c) = cache.lock()
        && let Some(i) = c.sheets.iter().rposition(|(t, _)| **t == *text)
        && let Some(hit) = c.sheets.remove(i)
    {
        let rules = hit.1.clone();
        c.sheets.push_back(hit);
        return rules;
    }
    let rules: Rules = css::parse_stylesheet(text)
        .into_iter()
        .map(Arc::new)
        .collect();
    if text.len() <= MAX_BYTES
        && let Ok(mut c) = cache.lock()
    {
        c.bytes += text.len();
        c.sheets.push_back((text.into(), rules.clone()));
        while c.bytes > MAX_BYTES
            && let Some((old, _)) = c.sheets.pop_front()
        {
            c.bytes -= old.len();
        }
    }
    rules
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_text_gives_the_same_rules() {
        let a = rules("p { color: red } /* sheet cache test */");
        let b = rules("p { color: red } /* sheet cache test */");
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!(a.len(), 1);
    }
}
