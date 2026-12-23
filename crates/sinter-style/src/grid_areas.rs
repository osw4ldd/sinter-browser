//! `grid-template-areas` and placement by area name (CSS Grid 1 §7.3, §8.3).

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use crate::boxes::GridLine;

/// An interned string: styles stay `Copy` and small.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Name(u32);

/// Distinct names kept; later ones are ignored.
const MAX_NAMES: usize = 65_536;

#[derive(Default)]
struct Interner {
    ids: HashMap<String, u32>,
    names: Vec<String>,
}

fn interner() -> &'static Mutex<Interner> {
    static NAMES: OnceLock<Mutex<Interner>> = OnceLock::new();
    NAMES.get_or_init(Mutex::default)
}

impl Name {
    /// Case is ignored: the parser lower-cases identifiers.
    pub(crate) fn new(text: &str) -> Option<Name> {
        let text = text.to_ascii_lowercase();
        let mut i = interner().lock().ok()?;
        if let Some(id) = i.ids.get(&text) {
            return Some(Name(*id));
        }
        if i.names.len() >= MAX_NAMES {
            return None;
        }
        let id = i.names.len() as u32;
        i.names.push(text.clone());
        i.ids.insert(text, id);
        Some(Name(id))
    }

    fn text(self) -> String {
        let i = interner().lock();
        i.ok()
            .and_then(|i| i.names.get(self.0 as usize).cloned())
            .unwrap_or_default()
    }
}

/// The named areas of a grid container.
#[derive(Debug, Default)]
pub struct Areas {
    /// First and last cell of each area, 0-based: [row, last row, column, last column].
    cells: HashMap<String, [i16; 4]>,
}

impl Areas {
    /// Areas of a `grid-template-areas` value, one line per row.
    pub fn new(template: Name) -> Areas {
        let mut cells: HashMap<String, [i16; 4]> = HashMap::new();
        for (row, line) in (0i16..).zip(template.text().lines()) {
            for (col, name) in (0i16..).zip(line.split_ascii_whitespace()) {
                if name.starts_with('.') {
                    continue;
                }
                let a = cells.entry(name.to_owned()).or_insert([row, row, col, col]);
                *a = [a[0].min(row), a[1].max(row), a[2].min(col), a[3].max(col)];
            }
        }
        Areas { cells }
    }

    /// Replaces names in a placement by line numbers (unknown names mean `auto`).
    pub fn resolve(&self, (start, end): (GridLine, GridLine), rows: bool) -> (GridLine, GridLine) {
        let edge = |line: GridLine, at_end: bool| {
            let GridLine::Named(name) = line else {
                return line;
            };
            let name = name.text();
            let found = self.cells.get(&name).map(|c| (c, at_end)).or_else(|| {
                // `a-start` and `a-end` are the edges of area `a`.
                let (area, at_end) = match name.strip_suffix("-start") {
                    Some(a) => (a, false),
                    None => (name.strip_suffix("-end")?, true),
                };
                self.cells.get(area).map(|c| (c, at_end))
            });
            found.map_or(GridLine::Auto, |(c, at_end)| {
                let first = if rows { 0 } else { 2 };
                GridLine::Line(if at_end {
                    c[first + 1] + 2
                } else {
                    c[first] + 1
                })
            })
        };
        (edge(start, false), edge(end, true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boxes::GridLine::{Auto, Line, Named};

    #[test]
    fn names_resolve_to_lines() {
        let areas = Areas::new(Name::new("Head head\nnav main\nnav .").unwrap());
        let named = |s: &str| Named(Name::new(s).unwrap());
        let whole = |s: &str| (named(s), named(s));
        assert_eq!(areas.resolve(whole("head"), false), (Line(1), Line(3)));
        assert_eq!(areas.resolve(whole("nav"), true), (Line(2), Line(4)));
        assert_eq!(
            areas.resolve((named("main-start"), Auto), false),
            (Line(2), Auto)
        );
        assert_eq!(areas.resolve(whole("other"), true), (Auto, Auto));
        assert_eq!(areas.resolve((Line(1), Auto), true), (Line(1), Auto));
    }
}
