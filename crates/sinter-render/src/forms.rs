//! Form control behaviour on the DOM: activation (click), text entry and
//! submission (HTML §4.10). The shell turns input events into these calls and
//! re-lays out the page; the DOM attributes (`value`, `checked`, `selected`)
//! hold the state so styles such as `:checked` follow.
//!
//! Limits: only GET submission (POST needs request bodies in the loader),
//! text is edited at its end (no caret movement or selection), and
//! `<textarea>` edits replace its text content.

use sinter_dom::{Document, NodeId};
use sinter_style::forms::{input_type, option_label};

/// What a click on an element asks the shell to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Activation {
    /// Not a form control: nothing to do.
    None,
    /// A text field took focus.
    Focus(NodeId),
    /// This checkbox or radio button changed.
    Toggled(NodeId),
    /// A `<select>` wants its option list shown.
    Choose(NodeId),
    /// Navigate to this URL (GET submission).
    Navigate(String),
    /// The form cannot be submitted (reason for the user).
    Unsupported(&'static str),
}

fn is_text_input(doc: &Document, el: NodeId) -> bool {
    match doc.local_name(el) {
        Some("textarea") => true,
        Some("input") => !matches!(
            input_type(doc, el).as_str(),
            "checkbox"
                | "radio"
                | "submit"
                | "button"
                | "reset"
                | "hidden"
                | "image"
                | "file"
                | "range"
                | "color"
        ),
        _ => false,
    }
}

fn disabled(doc: &Document, el: NodeId) -> bool {
    doc.attr(el, "disabled").is_some()
}

/// The control a click on `el` activates: itself, or the control a `<label>`
/// around it (or pointing at it with `for`) labels.
fn control_for(doc: &Document, el: NodeId) -> Option<NodeId> {
    let mut cur = Some(el);
    while let Some(n) = cur {
        match doc.local_name(n) {
            Some("input" | "select" | "textarea" | "button") => return Some(n),
            Some("label") => {
                if let Some(id) = doc.attr(n, "for") {
                    return doc.element_by_id(id);
                }
                return doc.descendant_elements(n).find(|&d| {
                    matches!(
                        doc.local_name(d),
                        Some("input" | "select" | "textarea" | "button")
                    )
                });
            }
            Some("a") => return None,
            _ => cur = doc.parent_element(n),
        }
    }
    None
}

/// The form owning `el` (`form` attribute, else the nearest ancestor `<form>`).
pub fn form_of(doc: &Document, el: NodeId) -> Option<NodeId> {
    if let Some(id) = doc.attr(el, "form") {
        return doc
            .element_by_id(id)
            .filter(|&f| doc.local_name(f) == Some("form"));
    }
    let mut cur = doc.parent_element(el);
    while let Some(n) = cur {
        if doc.local_name(n) == Some("form") {
            return Some(n);
        }
        cur = doc.parent_element(n);
    }
    None
}

/// Handles a click on `el` (after scripts ran and did not cancel it).
pub fn activate(doc: &mut Document, el: NodeId, page_url: &str) -> Activation {
    let Some(control) = control_for(doc, el) else {
        return Activation::None;
    };
    if disabled(doc, control) {
        return Activation::None;
    }
    if is_text_input(doc, control) {
        return Activation::Focus(control);
    }
    match doc.local_name(control) {
        Some("select") => return Activation::Choose(control),
        Some("button") => {
            let ty = doc
                .attr(control, "type")
                .unwrap_or("submit")
                .to_ascii_lowercase();
            return match ty.as_str() {
                "submit" => submit(doc, control, page_url),
                _ => Activation::None,
            };
        }
        _ => {}
    }
    match input_type(doc, control).as_str() {
        "checkbox" => {
            if doc.attr(control, "checked").is_some() {
                doc.remove_attr(control, "checked");
            } else {
                doc.set_attr(control, "checked", "");
            }
            Activation::Toggled(control)
        }
        "radio" => {
            if let Some(name) = doc.attr(control, "name").map(str::to_owned) {
                let scope = form_of(doc, control);
                let group: Vec<NodeId> = doc
                    .elements()
                    .filter(|&e| {
                        doc.local_name(e) == Some("input")
                            && input_type(doc, e) == "radio"
                            && doc.attr(e, "name") == Some(name.as_str())
                            && form_of(doc, e) == scope
                    })
                    .collect();
                for e in group {
                    doc.remove_attr(e, "checked");
                }
            }
            doc.set_attr(control, "checked", "");
            Activation::Toggled(control)
        }
        "submit" | "image" => submit(doc, control, page_url),
        _ => Activation::None,
    }
}

/// Appends typed text to a text field.
pub fn type_text(doc: &mut Document, field: NodeId, text: &str) {
    let mut value = field_value(doc, field);
    if doc.local_name(field) == Some("input") {
        value.push_str(&text.replace(['\r', '\n'], ""));
    } else {
        value.push_str(text);
    }
    set_field_value(doc, field, &value);
}

/// Deletes the last character of a text field.
pub fn backspace(doc: &mut Document, field: NodeId) {
    let mut value = field_value(doc, field);
    value.pop();
    set_field_value(doc, field, &value);
}

fn field_value(doc: &Document, field: NodeId) -> String {
    if doc.local_name(field) == Some("textarea") {
        doc.text_content(field)
    } else {
        doc.attr(field, "value").unwrap_or("").to_owned()
    }
}

fn set_field_value(doc: &mut Document, field: NodeId, value: &str) {
    if doc.local_name(field) == Some("textarea") {
        doc.set_text_content(field, value);
    } else {
        doc.set_attr(field, "value", value);
    }
}

/// Options of a `<select>` as (option, label) pairs.
pub fn options(doc: &Document, select: NodeId) -> Vec<(NodeId, String)> {
    doc.descendant_elements(select)
        .filter(|&o| doc.local_name(o) == Some("option"))
        .map(|o| (o, option_label(doc, o)))
        .collect()
}

/// Makes `option` the selected option of `select`.
pub fn choose(doc: &mut Document, select: NodeId, option: NodeId) {
    for (o, _) in options(doc, select) {
        doc.remove_attr(o, "selected");
    }
    doc.set_attr(option, "selected", "");
}

/// Submits the form of `submitter` (a field or button). Enter in a field
/// submits too (HTML "implicit submission").
pub fn submit(doc: &Document, submitter: NodeId, page_url: &str) -> Activation {
    let Some(form) = form_of(doc, submitter) else {
        return Activation::None;
    };
    let method = doc
        .attr(form, "method")
        .unwrap_or("get")
        .to_ascii_lowercase();
    if method != "get" {
        return Activation::Unsupported("Sending this form (POST) is not supported yet");
    }
    let Ok(base) = url::Url::parse(page_url) else {
        return Activation::None;
    };
    let action = doc.attr(form, "action").map(str::trim).unwrap_or("");
    let Ok(mut target) = (if action.is_empty() {
        Ok(base.clone())
    } else {
        base.join(action)
    }) else {
        return Activation::None;
    };
    if !matches!(target.scheme(), "http" | "https" | "file") {
        return Activation::Unsupported("This form sends to an unsupported address");
    }
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    for (name, value) in form_data(doc, form, submitter) {
        query.append_pair(&name, &value);
    }
    target.set_query(Some(&query.finish()));
    target.set_fragment(None);
    Activation::Navigate(target.to_string())
}

/// The form data set (HTML §4.10.21.4, simplified) in tree order.
fn form_data(doc: &Document, form: NodeId, submitter: NodeId) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for el in doc.elements() {
        let Some(tag) = doc.local_name(el) else {
            continue;
        };
        if !matches!(tag, "input" | "select" | "textarea" | "button")
            || form_of(doc, el) != Some(form)
            || disabled(doc, el)
        {
            continue;
        }
        let Some(name) = doc.attr(el, "name").filter(|n| !n.is_empty()) else {
            continue;
        };
        let value = |default: &str| doc.attr(el, "value").unwrap_or(default).to_owned();
        let entry = match tag {
            "select" => {
                let opts = options(doc, el);
                opts.iter()
                    .find(|(o, _)| doc.attr(*o, "selected").is_some())
                    .or(opts.first())
                    .map(|(o, label)| {
                        doc.attr(*o, "value")
                            .map_or_else(|| label.clone(), str::to_owned)
                    })
            }
            "textarea" => Some(doc.text_content(el)),
            "button" => (el == submitter).then(|| value("")),
            _ => match input_type(doc, el).as_str() {
                "checkbox" | "radio" => doc.attr(el, "checked").map(|_| value("on")),
                "submit" | "image" => (el == submitter).then(|| value("")),
                "button" | "reset" | "file" => None,
                _ => Some(value("")),
            },
        };
        if let Some(v) = entry {
            out.push((name.to_owned(), v));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "https://example.com/dir/page.html";

    #[test]
    fn get_submission_collects_the_form_data_set() {
        let mut doc = Document::parse_html(
            "<form action=search><input id=q name=q value='rust lang'>\
             <input type=checkbox name=c id=c><input type=radio name=r value=a checked>\
             <input type=radio name=r value=b id=b><select name=s><option>x</option>\
             <option value=yv selected>y</option></select><input type=hidden name=h value=1>\
             <input type=submit id=go name=go value=Go><input type=submit name=other value=No></form>",
        );
        let id = |d: &Document, s: &str| d.element_by_id(s).expect("id");
        let (c, b, go) = (id(&doc, "c"), id(&doc, "b"), id(&doc, "go"));
        assert!(matches!(
            activate(&mut doc, c, PAGE),
            Activation::Toggled(_)
        ));
        assert!(matches!(
            activate(&mut doc, b, PAGE),
            Activation::Toggled(_)
        ));
        assert_eq!(
            activate(&mut doc, go, PAGE),
            Activation::Navigate(
                "https://example.com/dir/search?q=rust+lang&c=on&r=b&s=yv&h=1&go=Go".into()
            )
        );
        let q = id(&doc, "q");
        assert_eq!(activate(&mut doc, q, PAGE), Activation::Focus(q));
        backspace(&mut doc, q);
        type_text(&mut doc, q, "!");
        assert_eq!(doc.attr(q, "value"), Some("rust lan!"));
    }

    #[test]
    fn labels_activate_their_control_and_post_is_refused() {
        let mut doc = Document::parse_html(
            "<form method=post><label id=l><input type=checkbox id=c> Remember</label>\
             <button id=s>Send</button></form>",
        );
        let l = doc.element_by_id("l").expect("label");
        let c = doc.element_by_id("c").expect("checkbox");
        assert!(matches!(
            activate(&mut doc, l, PAGE),
            Activation::Toggled(_)
        ));
        assert!(doc.attr(c, "checked").is_some());
        let s = doc.element_by_id("s").expect("button");
        assert!(matches!(
            activate(&mut doc, s, PAGE),
            Activation::Unsupported(_)
        ));
    }
}
