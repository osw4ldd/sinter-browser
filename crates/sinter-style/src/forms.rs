//! Text shown inside form controls.
//!
//! Controls are inline-blocks styled by the UA sheet; this module supplies
//! what they display: an `<input>`'s value (or its placeholder in `GrayText`),
//! bullets for passwords, a check mark or dot for checked boxes, a button's
//! label, and a `<select>`'s selected option followed by a chevron. The shell
//! edits the `value`, `checked` and `selected` attributes when the user
//! interacts, and the page is restyled.

use sinter_dom::{Document, NodeId};

use crate::{Color, ComputedStyle, StyledKind, StyledNode};

/// `type` of an `<input>` (lower-cased, `text` when missing or unknown).
pub fn input_type(doc: &Document, el: NodeId) -> String {
    let t = doc
        .attr(el, "type")
        .unwrap_or("text")
        .trim()
        .to_ascii_lowercase();
    match t.as_str() {
        "text" | "search" | "email" | "url" | "tel" | "password" | "number" | "checkbox"
        | "radio" | "submit" | "button" | "reset" | "hidden" | "image" | "file" | "range"
        | "color" | "date" | "time" | "datetime-local" | "month" | "week" => t,
        _ => "text".to_owned(),
    }
}

/// Replacement children for a form control, or `None` to keep the element's own.
pub fn control_children(
    doc: &Document,
    el: NodeId,
    style: &ComputedStyle,
) -> Option<Vec<StyledNode>> {
    let text = |s: String, style: ComputedStyle| StyledNode {
        node: el,
        kind: StyledKind::Text(s),
        style,
        marker: None,
        children: Vec::new(),
    };
    match doc.local_name(el)? {
        "input" => {
            let value = doc.attr(el, "value").unwrap_or("");
            let shown = match input_type(doc, el).as_str() {
                "checkbox" => (doc.attr(el, "checked").is_some()).then(|| "✓".to_owned()),
                "radio" => (doc.attr(el, "checked").is_some()).then(|| "●".to_owned()),
                "submit" => Some(non_empty(value).unwrap_or("Submit").to_owned()),
                "reset" => Some(non_empty(value).unwrap_or("Reset").to_owned()),
                "button" => Some(value.to_owned()),
                "password" => Some("•".repeat(value.chars().count())),
                "hidden" | "image" | "file" | "range" | "color" => None,
                _ => Some(value.to_owned()),
            };
            let mut out = Vec::new();
            match shown {
                Some(s) if !s.is_empty() => out.push(text(s, *style)),
                _ => {
                    if let Some(p) = doc.attr(el, "placeholder").and_then(non_empty) {
                        let placeholder = ComputedStyle {
                            color: Color::GrayText,
                            ..*style
                        };
                        out.push(text(p.replace(['\n', '\r'], " "), placeholder));
                    }
                }
            }
            // An empty field keeps one line of height.
            if out.is_empty() {
                out.push(text("\u{200B}".to_owned(), *style));
            }
            Some(out)
        }
        "select" => {
            let options: Vec<NodeId> = doc
                .descendant_elements(el)
                .filter(|&o| doc.local_name(o) == Some("option"))
                .collect();
            let chosen = options
                .iter()
                .copied()
                .find(|&o| doc.attr(o, "selected").is_some())
                .or_else(|| options.first().copied());
            let label = chosen.map(|o| option_label(doc, o)).unwrap_or_default();
            Some(vec![text(format!("{label}  ⌄"), *style)])
        }
        _ => None,
    }
}

/// Label of an `<option>`: its `label` attribute, else its collapsed text.
pub fn option_label(doc: &Document, option: NodeId) -> String {
    if let Some(l) = doc.attr(option, "label").and_then(non_empty) {
        return l.to_owned();
    }
    doc.text_content(option)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn non_empty(s: &str) -> Option<&str> {
    (!s.trim().is_empty()).then_some(s)
}
