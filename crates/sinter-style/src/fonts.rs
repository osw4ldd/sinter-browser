//! Font families (CSS Fonts 4 §4.2) and `@font-face` rules (§4.1).
//!
//! A `font-family` list that names specific families is interned process-wide
//! so [`FontFamily`] stays `Copy`; the shell walks the names in order (web
//! fonts, then installed fonts) and falls back to the list's generic family.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use crate::FontFamily;
use crate::css::{Declaration, Value};

/// Interned `font-family` list with at least one specific family name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FamilyId(u16);

struct Interner {
    lists: Vec<(Arc<[String]>, FontFamily)>,
    ids: HashMap<Vec<String>, u16>,
}

fn interner() -> &'static Mutex<Interner> {
    static I: OnceLock<Mutex<Interner>> = OnceLock::new();
    I.get_or_init(|| {
        Mutex::new(Interner {
            lists: Vec::new(),
            ids: HashMap::new(),
        })
    })
}

/// Distinct lists kept before new ones fall back to their generic family.
const MAX_LISTS: usize = 8192;

impl FamilyId {
    /// Lower-cased family names in preference order (generic keywords removed).
    pub fn names(self) -> Arc<[String]> {
        interner()
            .lock()
            .ok()
            .and_then(|i| i.lists.get(usize::from(self.0)).map(|l| l.0.clone()))
            .unwrap_or_else(|| Arc::from(Vec::new()))
    }

    /// Generic family used when none of the names is available.
    pub fn generic(self) -> FontFamily {
        interner()
            .lock()
            .ok()
            .and_then(|i| i.lists.get(usize::from(self.0)).map(|l| l.1))
            .unwrap_or(FontFamily::SansSerif)
    }
}

fn generic_keyword(name: &str) -> Option<FontFamily> {
    Some(match name {
        "serif" | "ui-serif" => FontFamily::Serif,
        "monospace" | "ui-monospace" => FontFamily::Monospace,
        "sans-serif" | "system-ui" | "ui-sans-serif" | "ui-rounded" | "-apple-system"
        | "blinkmacsystemfont" | "cursive" | "fantasy" | "math" | "emoji" => FontFamily::SansSerif,
        _ => return None,
    })
}

/// Generic family a named font most likely resembles (no generic in the list).
fn guess_generic(names: &[String]) -> FontFamily {
    let mono = ["mono", "courier", "consolas", "menlo", "monaco", "code"];
    let serif = [
        "times", "georgia", "cambria", "garamond", "serif", "palatino",
    ];
    match names.first().map(String::as_str) {
        Some(n) if mono.iter().any(|m| n.contains(m)) => FontFamily::Monospace,
        Some(n) if serif.iter().any(|s| n.contains(s)) && !n.contains("sans") => FontFamily::Serif,
        _ => FontFamily::SansSerif,
    }
}

/// Family names of a `font-family` value: comma-separated strings or runs of
/// identifiers, lower-cased.
pub(crate) fn family_names(vals: &[Value]) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur: Vec<String> = Vec::new();
    for v in vals.iter().chain([&Value::Comma]) {
        match v {
            Value::Ident(i) => cur.push(i.to_ascii_lowercase()),
            Value::Str(s) => cur.push(s.trim().to_ascii_lowercase()),
            Value::Comma if !cur.is_empty() => {
                out.push(cur.join(" "));
                cur.clear();
            }
            _ => {}
        }
    }
    out
}

/// The [`FontFamily`] of a `font-family` value.
pub(crate) fn font_family(vals: &[Value]) -> Option<FontFamily> {
    let all = family_names(vals);
    let first = all.first()?;
    if let Some(g) = generic_keyword(first) {
        return Some(g);
    }
    let generic = all.iter().find_map(|n| generic_keyword(n));
    let names: Vec<String> = all
        .iter()
        .take_while(|n| generic_keyword(n).is_none())
        .cloned()
        .collect();
    let generic = generic.unwrap_or_else(|| guess_generic(&names));
    let Ok(mut i) = interner().lock() else {
        return Some(generic);
    };
    if let Some(&id) = i.ids.get(&names) {
        return Some(FontFamily::Named(FamilyId(id)));
    }
    if i.lists.len() >= MAX_LISTS {
        return Some(generic);
    }
    let id = i.lists.len() as u16;
    i.lists.push((Arc::from(names.clone()), generic));
    i.ids.insert(names, id);
    Some(FontFamily::Named(FamilyId(id)))
}

/// One `@font-face` rule.
#[derive(Debug, Clone, PartialEq)]
pub struct FontFace {
    /// Lower-cased family name the rule defines.
    pub family: String,
    /// Font file URLs in preference order (formats this engine can load).
    pub sources: Vec<String>,
    /// Weight range it covers.
    pub weight: (u16, u16),
    pub italic: bool,
}

impl FontFace {
    pub(crate) fn from_declarations(decls: &[Declaration]) -> Option<FontFace> {
        let mut face = FontFace {
            family: String::new(),
            sources: Vec::new(),
            weight: (400, 400),
            italic: false,
        };
        for d in decls {
            match d.name.as_str() {
                "font-family" => face.family = family_names(&d.value).into_iter().next()?,
                "src" => face.sources = sources(&d.value),
                "font-weight" => {
                    let w: Vec<u16> = d
                        .value
                        .iter()
                        .filter_map(|v| match v {
                            Value::Number(n) => Some(n.clamp(1.0, 1000.0) as u16),
                            Value::Ident(i) if i == "bold" => Some(700),
                            Value::Ident(i) if i == "normal" => Some(400),
                            _ => None,
                        })
                        .collect();
                    if let Some(&a) = w.first() {
                        face.weight = (a, w.get(1).copied().unwrap_or(a).max(a));
                    }
                }
                "font-style" => {
                    face.italic = d
                        .value
                        .iter()
                        .any(|v| matches!(v, Value::Ident(i) if i == "italic" || i == "oblique"));
                }
                _ => {}
            }
        }
        (!face.family.is_empty() && !face.sources.is_empty()).then_some(face)
    }
}

/// `src` URLs whose `format()` hint (or file extension) is loadable.
fn sources(vals: &[Value]) -> Vec<String> {
    let mut out = Vec::new();
    for entry in vals.split(|v| matches!(v, Value::Comma)) {
        let mut url = None;
        let mut format = None;
        for v in entry {
            if let Value::Function(name, args) = v {
                let arg = args.iter().find_map(|a| match a {
                    Value::Str(s) | Value::Ident(s) => Some(s.to_ascii_lowercase()),
                    _ => None,
                });
                match name.as_str() {
                    "url" => {
                        url = args.iter().find_map(|a| match a {
                            Value::Str(s) => Some(s.clone()),
                            _ => None,
                        })
                    }
                    "format" => format = arg,
                    _ => {}
                }
            }
        }
        let Some(url) = url else { continue };
        let ok = match format.as_deref() {
            Some(f) => matches!(
                f,
                "woff2"
                    | "woff"
                    | "truetype"
                    | "opentype"
                    | "woff2-variations"
                    | "woff-variations"
                    | "truetype-variations"
                    | "opentype-variations"
            ),
            None => {
                let path = url
                    .split(['?', '#'])
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                [".woff2", ".woff", ".ttf", ".otf"]
                    .iter()
                    .any(|e| path.ends_with(e))
                    || url.starts_with("data:")
            }
        };
        if ok {
            out.push(url);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::parse_stylesheet;

    #[test]
    fn families_and_font_faces() {
        let rules = parse_stylesheet(
            "@font-face { font-family: 'Inter Var'; font-weight: 100 900; font-style: italic;\
               src: local(Inter), url(/f/inter.woff2) format('woff2'), url(x.eot) format('embedded-opentype'), url(/f/inter.ttf); }\
             @media (min-width: 1px) { @font-face { font-family: Mono; src: url(m.woff) } }\
             p { font-family: \"Inter Var\", Segoe UI, sans-serif }",
        );
        let faces: Vec<_> = rules.iter().filter_map(|r| r.font_face.clone()).collect();
        assert_eq!(faces.len(), 2);
        assert_eq!(faces[0].family, "inter var");
        assert_eq!(faces[0].sources, vec!["/f/inter.woff2", "/f/inter.ttf"]);
        assert_eq!((faces[0].weight, faces[0].italic), ((100, 900), true));
        let p = rules
            .iter()
            .find(|r| r.font_face.is_none())
            .expect("p rule");
        let Some(FontFamily::Named(id)) = font_family(&p.declarations[0].value) else {
            panic!("named family");
        };
        assert_eq!(
            &*id.names(),
            &["inter var".to_owned(), "segoe ui".to_owned()]
        );
        assert_eq!(id.generic(), FontFamily::SansSerif);
        assert_eq!(
            font_family(&[Value::Ident("monospace".into())]),
            Some(FontFamily::Monospace)
        );
    }
}
