//! Form control behaviour on the DOM: activation (click), text entry and
//! submission (HTML §4.10). The shell turns input events into these calls and
//! re-lays out the page; the DOM attributes (`value`, `checked`, `selected`)
//! hold the state so styles such as `:checked` follow.
//!
//! Limits: file inputs are not sent (multipart forms go without them),
//! text is edited at its end (no caret movement or selection), and
//! `<textarea>` edits replace its text content.

use sinter_dom::{Document, NodeId};
use sinter_style::forms::{input_type, option_label};

/// A POST form submission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Post {
    pub url: String,
    /// `Content-Type` of `body` (with the multipart boundary).
    pub content_type: String,
    pub body: Vec<u8>,
}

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
    /// Send this POST request and show its response.
    Post(Post),
    /// The form cannot be submitted (reason for the user).
    Unsupported(&'static str),
}

/// Whether `el` is a field that text is typed into.
pub fn is_text_input(doc: &Document, el: NodeId) -> bool {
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

/// The submitter's override (`formaction`, …) or else the form's attribute.
fn form_attr<'a>(
    doc: &'a Document,
    form: NodeId,
    submitter: NodeId,
    name: &str,
) -> Option<&'a str> {
    let is_button = matches!(doc.local_name(submitter), Some("button"))
        || matches!(input_type(doc, submitter).as_str(), "submit" | "image");
    is_button
        .then(|| doc.attr(submitter, &format!("form{name}")))
        .flatten()
        .or_else(|| doc.attr(form, name))
}

/// Submits the form of `submitter` (a field or button). Enter in a field
/// submits too (HTML "implicit submission").
pub fn submit(doc: &Document, submitter: NodeId, page_url: &str) -> Activation {
    let Some(form) = form_of(doc, submitter) else {
        return Activation::None;
    };
    let method = form_attr(doc, form, submitter, "method")
        .unwrap_or("get")
        .trim()
        .to_ascii_lowercase();
    if method == "dialog" {
        return Activation::Unsupported("Dialog forms are not supported yet");
    }
    let Ok(base) = url::Url::parse(page_url) else {
        return Activation::None;
    };
    let action = form_attr(doc, form, submitter, "action")
        .map(str::trim)
        .unwrap_or("");
    let Ok(mut target) = (if action.is_empty() {
        Ok(base.clone())
    } else {
        base.join(action)
    }) else {
        return Activation::None;
    };
    let local = target.scheme() == "file" && base.scheme() == "file";
    if !matches!(target.scheme(), "http" | "https") && !local {
        return Activation::Unsupported("This form sends to an unsupported address");
    }
    target.set_fragment(None);
    let data = form_data(doc, form, submitter);
    if method != "post" {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        for (name, value) in &data {
            query.append_pair(name, value);
        }
        target.set_query(Some(&query.finish()));
        return Activation::Navigate(target.to_string());
    }
    if target.scheme() == "file" {
        return Activation::Unsupported("Forms cannot be sent to a local file");
    }
    let enctype = form_attr(doc, form, submitter, "enctype")
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let (content_type, body) = match enctype.as_str() {
        "multipart/form-data" => multipart(&data),
        "text/plain" => {
            let mut body = String::new();
            for (name, value) in &data {
                body.push_str(&format!("{name}={value}\r\n"));
            }
            ("text/plain;charset=UTF-8".to_owned(), body.into_bytes())
        }
        _ => {
            let mut enc = url::form_urlencoded::Serializer::new(String::new());
            for (name, value) in &data {
                enc.append_pair(name, value);
            }
            (
                "application/x-www-form-urlencoded".to_owned(),
                enc.finish().into_bytes(),
            )
        }
    };
    Activation::Post(Post {
        url: target.to_string(),
        content_type,
        body,
    })
}

/// `multipart/form-data` (RFC 7578) for text entries.
fn multipart(data: &[(String, String)]) -> (String, Vec<u8>) {
    // The boundary must not occur in the data; derive one from it and grow it if needed.
    let mut seed: u64 = 0xcbf2_9ce4_8422_2325;
    for (k, v) in data {
        for b in k.bytes().chain(v.bytes()) {
            seed = (seed ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
        }
    }
    let mut boundary = format!("----SinterFormBoundary{seed:016x}");
    while data
        .iter()
        .any(|(k, v)| k.contains(&boundary) || v.contains(&boundary))
    {
        boundary.push('x');
    }
    let esc = |s: &str| {
        s.replace('"', "%22")
            .replace('\r', "%0D")
            .replace('\n', "%0A")
    };
    let mut body = String::new();
    for (name, value) in data {
        body.push_str(&format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"\r\n\r\n{value}\r\n",
            esc(name)
        ));
    }
    body.push_str(&format!("--{boundary}--\r\n"));
    (
        format!("multipart/form-data; boundary={boundary}"),
        body.into_bytes(),
    )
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
    fn labels_activate_their_control_and_post_is_built() {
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
        assert_eq!(
            activate(&mut doc, s, PAGE),
            Activation::Post(Post {
                url: "https://example.com/dir/page.html".into(),
                content_type: "application/x-www-form-urlencoded".into(),
                body: Vec::new(),
            })
        );
    }

    #[test]
    fn post_encodings_and_submitter_overrides() {
        let mut doc = Document::parse_html(
            "<form method=post action=/login enctype=multipart/form-data>\
             <input name=user value='a b'><input type=password name=pw value='x&y'>\
             <button id=go name=go value=1>Go</button>\
             <button id=alt formmethod=get formaction=/find>Find</button></form>",
        );
        let go = doc.element_by_id("go").expect("go");
        let Activation::Post(p) = activate(&mut doc, go, PAGE) else {
            panic!("expected a POST");
        };
        assert_eq!(p.url, "https://example.com/login");
        let boundary = p
            .content_type
            .strip_prefix("multipart/form-data; boundary=")
            .expect("boundary");
        let body = String::from_utf8(p.body).expect("utf-8");
        assert!(body.contains("name=\"user\"\r\n\r\na b\r\n"));
        assert!(body.contains("name=\"pw\"\r\n\r\nx&y\r\n"));
        assert!(body.ends_with(&format!("--{boundary}--\r\n")));
        let alt = doc.element_by_id("alt").expect("alt");
        assert_eq!(
            activate(&mut doc, alt, PAGE),
            Activation::Navigate("https://example.com/find?user=a+b&pw=x%26y".into())
        );
    }
}
