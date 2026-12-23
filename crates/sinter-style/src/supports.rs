//! `@supports` conditions and `CSS.supports()` (CSS Conditional 3).

use crate::css::{self, Declaration, Value};
use crate::{ComputedStyle, Display, Units, apply, background};

/// Properties whose support does not show in the style of a single box.
const OTHER: &[&str] = &[
    "color",
    "content",
    "src",
    "background",
    "background-image",
    "background-size",
    "background-position",
    "background-repeat",
    "color-scheme",
    // Not painted yet, which harms nothing. Libraries (ShadyCSS) test for variables with
    // `box-shadow: 0 0 0 var(--x)` and replace them with slow scripts when it is false.
    "box-shadow",
];

/// Whether a declaration is understood: it changes some style.
pub fn declaration(name: &str, value: &str) -> bool {
    let name = name.trim();
    if name.starts_with("--") {
        return true;
    }
    let decls = css::parse_declaration_list(&format!("{name}: {value}"));
    !decls.is_empty() && decls.iter().all(understood)
}

fn understood(d: &Declaration) -> bool {
    if matches!(d.value.as_slice(), [Value::Ident(k)] if matches!(k.as_str(), "inherit" | "initial" | "unset"))
    {
        return understood_property(&d.name);
    }
    if d.uses_vars {
        // Any value with `var()` is valid for a known property.
        return understood_property(&d.name);
    }
    if d.name.starts_with("background") {
        let units = units();
        return OTHER.contains(&d.name.as_str())
            && (background::from_declarations(&[d], 16.0, &units).is_some() || changes(d))
            || d.name == "background-color" && changes(d);
    }
    OTHER.contains(&d.name.as_str()) && d.name != "color" || changes(d)
}

fn units() -> Units {
    Units {
        rem: 16.0,
        vw: 1024.0,
        vh: 768.0,
    }
}

/// Whether `d` changes one of two very different styles (a value may be the initial one).
fn changes(d: &Declaration) -> bool {
    let units = units();
    let base = ComputedStyle {
        display: Display::Inline,
        ..ComputedStyle::INITIAL
    };
    let mut other = ComputedStyle::INITIAL;
    for o in css::parse_declaration_list(DIFFERENT) {
        apply(&mut other, &base, &units, &o);
    }
    [base, other].into_iter().any(|before| {
        let mut after = before;
        apply(&mut after, &base, &units, d);
        after != before
    })
}

/// Values unlike the initial ones, for the second style in [`changes`].
const DIFFERENT: &str = "display: grid; position: absolute; color: #123456; float: left; \
    clear: both; width: 7px; height: 7px; min-width: 7px; min-height: 7px; max-width: 7px; \
    max-height: 7px; margin: 7px; padding: 7px; border: 7px solid #123456; border-radius: 7px; \
    background-color: #123456; font-size: 7px; font-weight: 700; font-style: italic; \
    font-family: monospace; line-height: 7px; text-align: right; white-space: pre; \
    text-decoration: underline; visibility: hidden; list-style-type: square; inset: 7px; \
    z-index: 7; box-sizing: border-box; overflow: hidden; flex: 7 7 7px; flex-wrap: wrap; \
    flex-direction: column; justify-content: flex-end; align-items: flex-end; \
    align-content: flex-end; align-self: flex-end; gap: 7px; order: 7; fill: #123456; \
    stroke: #123456; grid-template-columns: 7px 7px; grid-template-rows: 7px 7px; \
    grid-auto-flow: column; grid-column: 2; grid-row: 2; border-collapse: collapse; \
    border-spacing: 7px; pointer-events: none";

/// Whether `name` is a property that some sample value changes.
fn understood_property(name: &str) -> bool {
    if OTHER.contains(&name) {
        return true;
    }
    [
        "7px", "7", "none", "auto", "#123456", "center", "normal", "solid", "hidden", "row",
    ]
    .iter()
    .flat_map(|v| css::parse_declaration_list(&format!("{name}: {v}")))
    .any(|d| changes(&d))
}

/// Evaluates an `@supports` condition. Unknown syntax is false.
pub fn condition(text: &str) -> bool {
    parse(text.trim()).unwrap_or(false)
}

fn parse(text: &str) -> Option<bool> {
    let lower = text.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("not")
        && rest.starts_with([' ', '('])
    {
        return Some(!parse(text[3..].trim())?);
    }
    let (first, mut rest) = operand(text)?;
    let mut value = first;
    while !rest.is_empty() {
        let lower = rest.to_ascii_lowercase();
        let (and, tail) = if lower.starts_with("and") {
            (true, &rest[3..])
        } else if lower.starts_with("or") {
            (false, &rest[2..])
        } else {
            return None;
        };
        let (next, tail) = operand(tail.trim_start())?;
        value = if and { value && next } else { value || next };
        rest = tail;
    }
    Some(value)
}

/// One parenthesized condition or function, and the text after it.
fn operand(text: &str) -> Option<(bool, &str)> {
    let open = text.find('(')?;
    let mut depth = 0;
    let close = text.char_indices().find_map(|(i, c)| {
        depth += match c {
            '(' => 1,
            ')' => -1,
            _ => 0,
        };
        (c == ')' && depth == 0).then_some(i)
    })?;
    let (name, inner) = (text[..open].trim(), text[open + 1..close].trim());
    let value = match name.to_ascii_lowercase().as_str() {
        "selector" => css::parse_selectors(inner).is_some(),
        "" => match inner.split_once(':') {
            Some((name, value)) if !name.contains('(') => declaration(name, value),
            _ => parse(inner)?,
        },
        "not" => !parse(&text[open..=close])?,
        _ => false,
    };
    Some((value, text[close + 1..].trim_start()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declarations() {
        assert!(declaration("display", "grid"));
        assert!(!declaration("display", "banana"));
        assert!(declaration("position", "static"));
        assert!(declaration("position", "sticky"));
        assert!(declaration("--x", "anything"));
        assert!(declaration("color", "var(--foo)"));
        assert!(declaration("width", "calc(100% - 1px)"));
        assert!(declaration("background-image", "url(a.png)"));
        assert!(!declaration("backdrop-filter", "blur(1px)"));
        assert!(!declaration("backdrop-filter", "var(--x)"));
    }

    #[test]
    fn conditions() {
        assert!(condition("(display: grid)"));
        assert!(!condition("not (display: grid)"));
        assert!(condition("not (backdrop-filter: blur(1px))"));
        assert!(condition("(display: grid) and (not (display: banana))"));
        assert!(condition("(display: banana) or (display: flex)"));
        assert!(condition("((--css: variables) and (gap: 1px))"));
        assert!(condition("selector(a > b)"));
        assert!(!condition("font-tech(color-COLRv1)"));
        assert!(!condition("nonsense"));
    }
}
