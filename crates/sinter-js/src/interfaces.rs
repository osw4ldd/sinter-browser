//! DOM interface objects and their prototype chain:
//! `EventTarget` ← `Node` ← `Element` ← `HTMLElement` ← `HTMLDivElement`…
//!
//! `dom.rs` and `geometry.rs` define every member of `Node` and its element
//! subclasses on one object. [`build`] then moves each member to the interfaces
//! that own it, so a page class that extends `HTMLElement` can define a method
//! named like an attribute of some other element (`async`, `src`…).

use std::collections::HashMap;

use boa_engine::object::FunctionObjectBuilder;
use boa_engine::property::{PropertyDescriptor, PropertyKey};
use boa_engine::{Context, JsObject, JsResult, JsString, JsValue, NativeFunction, js_string};
use sinter_dom::{Document, FRAGMENT, NodeId, NodeKind};

use crate::host::{arg_string, define_value, protos, type_error, with_doc_mut, wrap};

/// `(name, parent, element names)`; parents come first.
type Interface = (&'static str, &'static str, &'static [&'static str]);

const INTERFACES: &[Interface] = &[
    ("Node", "", &[]),
    ("Document", "Node", &[]),
    ("HTMLDocument", "Document", &[]),
    ("DocumentType", "Node", &[]),
    ("DocumentFragment", "Node", &[]),
    ("CharacterData", "Node", &[]),
    ("Text", "CharacterData", &[]),
    ("Comment", "CharacterData", &[]),
    // HTML documents never contain these; polyfills patch their prototypes.
    ("CDATASection", "Text", &[]),
    ("ProcessingInstruction", "CharacterData", &[]),
    ("Element", "Node", &[]),
    ("SVGElement", "Element", &[]),
    ("SVGGraphicsElement", "SVGElement", &[]),
    ("SVGSVGElement", "SVGGraphicsElement", &[]),
    (
        "HTMLElement",
        "Element",
        &[
            "abbr",
            "acronym",
            "address",
            "article",
            "aside",
            "b",
            "basefont",
            "bdi",
            "bdo",
            "big",
            "center",
            "cite",
            "code",
            "dd",
            "dfn",
            "dt",
            "em",
            "figcaption",
            "figure",
            "footer",
            "header",
            "hgroup",
            "i",
            "kbd",
            "main",
            "mark",
            "nav",
            "nobr",
            "noembed",
            "noframes",
            "noscript",
            "plaintext",
            "rb",
            "rp",
            "rt",
            "rtc",
            "ruby",
            "s",
            "samp",
            "search",
            "section",
            "small",
            "strike",
            "strong",
            "sub",
            "summary",
            "sup",
            "tt",
            "u",
            "var",
            "wbr",
        ],
    ),
    ("HTMLUnknownElement", "HTMLElement", &[]),
    ("HTMLDivElement", "HTMLElement", &["div"]),
    ("HTMLAnchorElement", "HTMLElement", &["a"]),
    ("HTMLInputElement", "HTMLElement", &["input"]),
    ("HTMLButtonElement", "HTMLElement", &["button"]),
    ("HTMLFormElement", "HTMLElement", &["form"]),
    ("HTMLImageElement", "HTMLElement", &["img"]),
    ("HTMLScriptElement", "HTMLElement", &["script"]),
    ("HTMLHtmlElement", "HTMLElement", &["html"]),
    ("HTMLHeadElement", "HTMLElement", &["head"]),
    ("HTMLBodyElement", "HTMLElement", &["body"]),
    ("HTMLTitleElement", "HTMLElement", &["title"]),
    ("HTMLBaseElement", "HTMLElement", &["base"]),
    ("HTMLLinkElement", "HTMLElement", &["link"]),
    ("HTMLMetaElement", "HTMLElement", &["meta"]),
    ("HTMLStyleElement", "HTMLElement", &["style"]),
    ("HTMLSpanElement", "HTMLElement", &["span"]),
    ("HTMLParagraphElement", "HTMLElement", &["p"]),
    (
        "HTMLHeadingElement",
        "HTMLElement",
        &["h1", "h2", "h3", "h4", "h5", "h6"],
    ),
    ("HTMLPreElement", "HTMLElement", &["pre", "listing", "xmp"]),
    ("HTMLQuoteElement", "HTMLElement", &["q", "blockquote"]),
    ("HTMLBRElement", "HTMLElement", &["br"]),
    ("HTMLHRElement", "HTMLElement", &["hr"]),
    ("HTMLUListElement", "HTMLElement", &["ul"]),
    ("HTMLOListElement", "HTMLElement", &["ol"]),
    ("HTMLLIElement", "HTMLElement", &["li"]),
    ("HTMLDListElement", "HTMLElement", &["dl"]),
    ("HTMLTableElement", "HTMLElement", &["table"]),
    (
        "HTMLTableSectionElement",
        "HTMLElement",
        &["thead", "tbody", "tfoot"],
    ),
    ("HTMLTableRowElement", "HTMLElement", &["tr"]),
    ("HTMLTableCellElement", "HTMLElement", &["td", "th"]),
    ("HTMLTableCaptionElement", "HTMLElement", &["caption"]),
    ("HTMLTableColElement", "HTMLElement", &["col", "colgroup"]),
    ("HTMLSelectElement", "HTMLElement", &["select"]),
    ("HTMLOptionElement", "HTMLElement", &["option"]),
    ("HTMLOptGroupElement", "HTMLElement", &["optgroup"]),
    ("HTMLDataListElement", "HTMLElement", &["datalist"]),
    ("HTMLTextAreaElement", "HTMLElement", &["textarea"]),
    ("HTMLLabelElement", "HTMLElement", &["label"]),
    ("HTMLFieldSetElement", "HTMLElement", &["fieldset"]),
    ("HTMLLegendElement", "HTMLElement", &["legend"]),
    ("HTMLOutputElement", "HTMLElement", &["output"]),
    ("HTMLProgressElement", "HTMLElement", &["progress"]),
    ("HTMLMeterElement", "HTMLElement", &["meter"]),
    ("HTMLIFrameElement", "HTMLElement", &["iframe"]),
    ("HTMLObjectElement", "HTMLElement", &["object"]),
    ("HTMLEmbedElement", "HTMLElement", &["embed"]),
    ("HTMLMediaElement", "HTMLElement", &[]),
    ("HTMLVideoElement", "HTMLMediaElement", &["video"]),
    ("HTMLAudioElement", "HTMLMediaElement", &["audio"]),
    ("HTMLSourceElement", "HTMLElement", &["source"]),
    ("HTMLTrackElement", "HTMLElement", &["track"]),
    ("HTMLPictureElement", "HTMLElement", &["picture"]),
    ("HTMLCanvasElement", "HTMLElement", &["canvas"]),
    ("HTMLMapElement", "HTMLElement", &["map"]),
    ("HTMLAreaElement", "HTMLElement", &["area"]),
    ("HTMLTemplateElement", "HTMLElement", &["template"]),
    ("HTMLSlotElement", "HTMLElement", &["slot"]),
    ("HTMLDialogElement", "HTMLElement", &["dialog"]),
    ("HTMLDetailsElement", "HTMLElement", &["details"]),
    ("HTMLMenuElement", "HTMLElement", &["menu"]),
    ("HTMLDataElement", "HTMLElement", &["data"]),
    ("HTMLTimeElement", "HTMLElement", &["time"]),
    ("HTMLModElement", "HTMLElement", &["ins", "del"]),
];

const FORM_CONTROLS: &[&str] = &[
    "HTMLInputElement",
    "HTMLButtonElement",
    "HTMLSelectElement",
    "HTMLTextAreaElement",
];

/// `(members, interfaces)`. `Node` keeps a member by not being moved; members
/// that are not listed belong to `Element`.
const PLACES: &[(&[&str], &[&str])] = &[
    (
        &[
            "nodeType",
            "nodeName",
            "nodeValue",
            "textContent",
            "parentNode",
            "parentElement",
            "childNodes",
            "firstChild",
            "lastChild",
            "nextSibling",
            "previousSibling",
            "isConnected",
            "ownerDocument",
            "baseURI",
            "appendChild",
            "insertBefore",
            "removeChild",
            "replaceChild",
            "cloneNode",
            "contains",
            "isSameNode",
            "isEqualNode",
            "compareDocumentPosition",
            "getRootNode",
            "hasChildNodes",
            "normalize",
        ],
        &["Node"],
    ),
    (
        &[
            "children",
            "childElementCount",
            "firstElementChild",
            "lastElementChild",
            "querySelector",
            "querySelectorAll",
            "append",
            "prepend",
            "replaceChildren",
        ],
        &["Element", "Document", "DocumentFragment"],
    ),
    (
        &["before", "after", "remove", "replaceWith"],
        &["Element", "CharacterData", "DocumentType"],
    ),
    (
        &["nextElementSibling", "previousElementSibling"],
        &["Element", "CharacterData"],
    ),
    (&["data", "length"], &["CharacterData"]),
    (
        &[
            "getElementsByTagName",
            "getElementsByTagNameNS",
            "getElementsByClassName",
        ],
        &["Element", "Document"],
    ),
    (
        &[
            "style",
            "nonce",
            "tabIndex",
            "autofocus",
            "focus",
            "blur",
            "dataset",
        ],
        &["HTMLElement", "SVGElement"],
    ),
    (
        &[
            "title",
            "lang",
            "dir",
            "hidden",
            "innerText",
            "click",
            "offsetWidth",
            "offsetHeight",
            "offsetLeft",
            "offsetTop",
            "offsetParent",
        ],
        &["HTMLElement"],
    ),
    (
        &["disabled"],
        &[
            "HTMLInputElement",
            "HTMLButtonElement",
            "HTMLSelectElement",
            "HTMLTextAreaElement",
            "HTMLOptionElement",
            "HTMLOptGroupElement",
            "HTMLFieldSetElement",
            "HTMLLinkElement",
            "HTMLStyleElement",
        ],
    ),
    (&["checked"], &["HTMLInputElement"]),
    (
        &[
            "protocol", "host", "hostname", "port", "pathname", "search", "hash", "origin",
        ],
        &["HTMLAnchorElement", "HTMLAreaElement"],
    ),
    (
        &["href"],
        &[
            "HTMLAnchorElement",
            "HTMLAreaElement",
            "HTMLLinkElement",
            "HTMLBaseElement",
        ],
    ),
    (
        &["src"],
        &[
            "HTMLImageElement",
            "HTMLScriptElement",
            "HTMLIFrameElement",
            "HTMLEmbedElement",
            "HTMLMediaElement",
            "HTMLSourceElement",
            "HTMLTrackElement",
            "HTMLInputElement",
        ],
    ),
    (
        &["complete", "naturalWidth", "naturalHeight"],
        &["HTMLImageElement"],
    ),
    (&["currentSrc"], &["HTMLImageElement", "HTMLMediaElement"]),
    (&["sheet"], &["HTMLStyleElement", "HTMLLinkElement"]),
    (&["getContext"], &["HTMLCanvasElement"]),
    (&["content"], &["HTMLTemplateElement"]),
    (
        &["name"],
        &[
            "HTMLInputElement",
            "HTMLButtonElement",
            "HTMLSelectElement",
            "HTMLTextAreaElement",
            "HTMLFormElement",
            "HTMLFieldSetElement",
            "HTMLOutputElement",
            "HTMLIFrameElement",
            "HTMLObjectElement",
            "HTMLMetaElement",
            "HTMLMapElement",
            "HTMLAnchorElement",
            "HTMLImageElement",
            "HTMLEmbedElement",
            "HTMLSlotElement",
            "HTMLDetailsElement",
        ],
    ),
    (
        &["rel"],
        &[
            "HTMLAnchorElement",
            "HTMLAreaElement",
            "HTMLLinkElement",
            "HTMLFormElement",
        ],
    ),
    (&["as"], &["HTMLLinkElement"]),
    (
        &["media"],
        &[
            "HTMLLinkElement",
            "HTMLStyleElement",
            "HTMLSourceElement",
            "HTMLMetaElement",
        ],
    ),
    (
        &["charset"],
        &["HTMLScriptElement", "HTMLLinkElement", "HTMLAnchorElement"],
    ),
    (&["integrity"], &["HTMLScriptElement", "HTMLLinkElement"]),
    (
        &["referrerPolicy"],
        &[
            "HTMLScriptElement",
            "HTMLLinkElement",
            "HTMLAnchorElement",
            "HTMLAreaElement",
            "HTMLImageElement",
            "HTMLIFrameElement",
        ],
    ),
    (
        &["crossOrigin"],
        &[
            "HTMLScriptElement",
            "HTMLLinkElement",
            "HTMLImageElement",
            "HTMLMediaElement",
        ],
    ),
    (
        &["alt"],
        &["HTMLImageElement", "HTMLAreaElement", "HTMLInputElement"],
    ),
    (
        &["placeholder"],
        &["HTMLInputElement", "HTMLTextAreaElement"],
    ),
    (
        &["target"],
        &[
            "HTMLAnchorElement",
            "HTMLAreaElement",
            "HTMLBaseElement",
            "HTMLFormElement",
        ],
    ),
    (&["async", "defer", "noModule"], &["HTMLScriptElement"]),
    (
        &["required"],
        &[
            "HTMLInputElement",
            "HTMLSelectElement",
            "HTMLTextAreaElement",
        ],
    ),
    (&["readOnly"], &["HTMLInputElement", "HTMLTextAreaElement"]),
    (&["multiple"], &["HTMLInputElement", "HTMLSelectElement"]),
    (
        &["type"],
        &[
            "HTMLInputElement",
            "HTMLButtonElement",
            "HTMLSelectElement",
            "HTMLTextAreaElement",
            "HTMLScriptElement",
            "HTMLStyleElement",
            "HTMLLinkElement",
            "HTMLSourceElement",
            "HTMLAnchorElement",
            "HTMLObjectElement",
            "HTMLEmbedElement",
            "HTMLOListElement",
            "HTMLUListElement",
            "HTMLLIElement",
            "HTMLOutputElement",
            "HTMLFieldSetElement",
        ],
    ),
    (
        &["value"],
        &[
            "HTMLInputElement",
            "HTMLButtonElement",
            "HTMLSelectElement",
            "HTMLTextAreaElement",
            "HTMLOptionElement",
            "HTMLLIElement",
            "HTMLMeterElement",
            "HTMLProgressElement",
            "HTMLOutputElement",
            "HTMLDataElement",
        ],
    ),
    (&["form", "labels"], FORM_CONTROLS),
];

/// Node type constants of `Node` and its prototype.
const NODE_TYPES: [(&str, i32); 18] = [
    ("ELEMENT_NODE", 1),
    ("ATTRIBUTE_NODE", 2),
    ("TEXT_NODE", 3),
    ("CDATA_SECTION_NODE", 4),
    ("ENTITY_REFERENCE_NODE", 5),
    ("ENTITY_NODE", 6),
    ("PROCESSING_INSTRUCTION_NODE", 7),
    ("COMMENT_NODE", 8),
    ("DOCUMENT_NODE", 9),
    ("DOCUMENT_TYPE_NODE", 10),
    ("DOCUMENT_FRAGMENT_NODE", 11),
    ("NOTATION_NODE", 12),
    ("DOCUMENT_POSITION_DISCONNECTED", 1),
    ("DOCUMENT_POSITION_PRECEDING", 2),
    ("DOCUMENT_POSITION_FOLLOWING", 4),
    ("DOCUMENT_POSITION_CONTAINS", 8),
    ("DOCUMENT_POSITION_CONTAINED_BY", 16),
    ("DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC", 32),
];

/// Interface prototypes by interface name and by HTML element name.
#[derive(Debug, Default)]
pub(crate) struct Prototypes {
    by_name: HashMap<&'static str, JsObject>,
    by_tag: HashMap<&'static str, JsObject>,
}

impl Prototypes {
    pub fn named(&self, name: &str) -> JsObject {
        self.by_name[name].clone()
    }

    /// Prototype of the wrapper of node `id`.
    pub fn of(&self, d: &Document, id: NodeId) -> JsObject {
        let name = match &d.node(id).kind {
            NodeKind::Document => "HTMLDocument",
            NodeKind::Doctype { .. } => "DocumentType",
            NodeKind::Text(_) => "Text",
            NodeKind::Comment(_) => "Comment",
            NodeKind::Element { local_name, .. } => {
                if local_name == FRAGMENT {
                    "DocumentFragment"
                } else if is_svg(d, id) {
                    svg_interface(local_name)
                } else if let Some(p) = self.by_tag.get(local_name.as_str()) {
                    return p.clone();
                } else if local_name.contains('-') {
                    "HTMLElement"
                } else {
                    "HTMLUnknownElement"
                }
            }
        };
        self.named(name)
    }
}

/// Interface of the SVG element `name`.
pub(crate) fn svg_interface(name: &str) -> &'static str {
    match name {
        "svg" => "SVGSVGElement",
        "a" | "circle" | "ellipse" | "foreignobject" | "g" | "image" | "line" | "path"
        | "polygon" | "polyline" | "rect" | "switch" | "text" | "textpath" | "tspan" | "use" => {
            "SVGGraphicsElement"
        }
        _ => "SVGElement",
    }
}

/// SVG elements: `<svg>` and its descendants outside `<foreignObject>` (the DOM
/// keeps no namespaces).
pub(crate) fn is_svg(d: &Document, id: NodeId) -> bool {
    let mut at = Some(id);
    while let Some(n) = at {
        match d.local_name(n) {
            Some("svg") => return true,
            Some("foreignobject") if n != id => return false,
            _ => {}
        }
        at = d.node(n).parent;
    }
    false
}

/// Splits the members of `node` over the interfaces and links the chain.
pub(crate) fn build(
    ctx: &mut Context,
    node: &JsObject,
    document: &JsObject,
) -> JsResult<Prototypes> {
    let mut all = Prototypes::default();
    for &(name, parent, tags) in INTERFACES {
        let proto = match name {
            "Node" => node.clone(),
            "Document" => document.clone(),
            _ => JsObject::with_object_proto(ctx.intrinsics()),
        };
        if !parent.is_empty() {
            proto.set_prototype(Some(all.named(parent)));
        }
        for &tag in tags {
            all.by_tag.insert(tag, proto.clone());
        }
        all.by_name.insert(name, proto);
    }
    let places: HashMap<&str, &[&str]> = PLACES
        .iter()
        .flat_map(|&(members, owners)| members.iter().map(move |&m| (m, owners)))
        .collect();
    for key in node.own_property_keys(ctx)? {
        let PropertyKey::String(name) = &key else {
            continue;
        };
        let name = name.to_std_string_lossy();
        let owners: &[&str] = match places.get(name.as_str()) {
            Some(&owners) => owners,
            // Event handler attributes (`GlobalEventHandlers`).
            None if name.starts_with("on") => &["HTMLElement", "SVGElement", "Document"],
            None => &["Element"],
        };
        if owners == ["Node"] {
            continue;
        }
        let Some(member) = node.borrow().properties().get(&key) else {
            continue;
        };
        node.delete_property_or_throw(key.clone(), ctx)?;
        for owner in owners {
            let owner = &all.by_name[owner];
            // `document` defines some of them itself (`title`, `hidden`).
            if !owner.borrow().properties().contains_key(&key) {
                owner.define_property_or_throw(key.clone(), member.clone(), ctx)?;
            }
        }
    }
    let get_by_id = document
        .borrow()
        .properties()
        .get(&js_string!("getElementById").into());
    if let Some(f) = get_by_id {
        all.by_name["DocumentFragment"].define_property_or_throw(
            js_string!("getElementById"),
            f,
            ctx,
        )?;
    }
    for (name, value) in NODE_TYPES {
        define_value(ctx, node, name, value.into());
    }
    Ok(all)
}

/// Global constructors: `Node`, `Element`, `HTMLElement`…
pub(crate) fn install(ctx: &mut Context) -> JsResult<()> {
    let all = protos(ctx).interfaces;
    let global = ctx.global_object();
    let event_target = global
        .get(js_string!("EventTarget"), ctx)?
        .as_object()
        .ok_or_else(|| type_error("EventTarget"))?;
    let target_proto = event_target
        .get(js_string!("prototype"), ctx)?
        .as_object()
        .ok_or_else(|| type_error("EventTarget.prototype"))?;
    // `EventTarget.prototype` methods handle DOM nodes too.
    all.named("Node").set_prototype(Some(target_proto));

    let mut constructors: HashMap<&str, JsObject> = HashMap::new();
    for &(name, parent, _) in INTERFACES {
        let construct = match name {
            "Text" => NativeFunction::from_fn_ptr(|_, args, ctx| {
                let s = optional_string(args, ctx)?;
                let id = with_doc_mut(ctx, |d| d.create_text(&s));
                Ok(wrap(ctx, id))
            }),
            "Comment" => NativeFunction::from_fn_ptr(|_, args, ctx| {
                let s = optional_string(args, ctx)?;
                let id = with_doc_mut(ctx, |d| d.create_comment(&s));
                Ok(wrap(ctx, id))
            }),
            "DocumentFragment" => NativeFunction::from_fn_ptr(|_, _, ctx| {
                let id = with_doc_mut(ctx, |d| d.create_element(FRAGMENT));
                Ok(wrap(ctx, id))
            }),
            _ if name.starts_with("HTML") && name.ends_with("Element") => {
                NativeFunction::from_fn_ptr(crate::custom_elements::html_constructor)
            }
            _ => NativeFunction::from_fn_ptr(|_, _, _| Err(type_error("Illegal constructor"))),
        };
        let ctor: JsObject = FunctionObjectBuilder::new(ctx.realm(), construct)
            .name(JsString::from(name))
            .constructor(true)
            .build()
            .into();
        let parent = constructors.get(parent).unwrap_or(&event_target);
        ctor.set_prototype(Some(parent.clone()));
        let proto = all.named(name);
        let link = |value: JsObject, writable: bool| {
            PropertyDescriptor::builder()
                .value(value)
                .writable(writable)
                .enumerable(false)
                .configurable(writable)
        };
        ctor.define_property_or_throw(js_string!("prototype"), link(proto.clone(), false), ctx)?;
        proto.define_property_or_throw(js_string!("constructor"), link(ctor.clone(), true), ctx)?;
        if name == "Node" {
            for (constant, value) in NODE_TYPES {
                define_value(ctx, &ctor, constant, value.into());
            }
        }
        global.define_property_or_throw(JsString::from(name), link(ctor.clone(), true), ctx)?;
        constructors.insert(name, ctor);
    }

    // `Window`: the global object's class. Its members stay on the global object.
    crate::platform::define_class(
        ctx,
        "Window",
        0,
        NativeFunction::from_fn_ptr(|_, _, _| Err(type_error("Illegal constructor"))),
        Vec::new(),
    )?;
    let window = global.get(js_string!("Window"), ctx)?;
    if let Some(window) = window.as_object()
        && let Some(proto) = window.get(js_string!("prototype"), ctx)?.as_object()
    {
        window.set_prototype(Some(event_target));
        proto.set_prototype(all.named("Node").prototype());
        global.set_prototype(Some(proto));
    }
    Ok(())
}

fn optional_string(args: &[JsValue], ctx: &mut Context) -> JsResult<String> {
    match args.first() {
        None => Ok(String::new()),
        Some(v) if v.is_undefined() => Ok(String::new()),
        Some(_) => arg_string(args, 0, ctx),
    }
}
