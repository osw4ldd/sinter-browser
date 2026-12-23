//! `Node`/`Element`/`Document` bindings (WebCore `JSNode`, `JSElement`, `JSDocument`).
//!
//! One prototype serves every node kind; the document wrapper gets a second
//! prototype layered on top. Collections are returned as static arrays.

use boa_engine::builtins::is_html_dda::IsHTMLDDA;
use boa_engine::object::builtins::JsArray;
use boa_engine::{Context, JsArgs, JsObject, JsResult, JsString, JsValue, NativeFunction};
use sinter_dom::{Document, FRAGMENT, NodeId, NodeKind};
use sinter_style::css::parse_selectors;
use sinter_style::selector::Selector;

use crate::custom_elements;
use crate::events;
use crate::host::{
    arg_string, arg_string_or_empty, define_accessor, define_fn, define_hidden, define_value, host,
    js_str, node_of, object_with_proto, protos, resolve_url, syntax_error, this_node, to_string,
    type_error, with_doc, with_doc_mut, wrap, wrap_opt,
};
use crate::interfaces::{is_svg, svg_interface};
use crate::profile;
use crate::url_api::{component, set_component};

type Get = fn(&mut Context, NodeId) -> JsResult<JsValue>;
type Set = fn(&mut Context, NodeId, &JsValue) -> JsResult<()>;
type Method = fn(&mut Context, NodeId, &[JsValue]) -> JsResult<JsValue>;

fn prop(ctx: &mut Context, obj: &JsObject, name: &'static str, get: Get, set: Option<Set>) {
    let g = NativeFunction::from_copy_closure(move |this, _, ctx| {
        let id = this_node(ctx, this)?;
        profile::native(ctx, name, ".get", |ctx| get(ctx, id))
    });
    let s = set.map(|set| {
        NativeFunction::from_copy_closure(move |this, args, ctx| {
            let id = this_node(ctx, this)?;
            profile::native(ctx, name, ".set", |ctx| {
                set(ctx, id, args.get_or_undefined(0))
            })?;
            Ok(JsValue::undefined())
        })
    });
    define_accessor(ctx, obj, name, g, s);
}

fn method(ctx: &mut Context, obj: &JsObject, name: &'static str, len: usize, m: Method) {
    let f = NativeFunction::from_copy_closure(move |this, args, ctx| {
        let id = this_node(ctx, this)?;
        profile::native(ctx, name, "", |ctx| m(ctx, id, args))
    });
    define_fn(ctx, obj, name, len, f);
}

fn array(ctx: &mut Context, ids: Vec<NodeId>) -> JsValue {
    let values: Vec<JsValue> = ids.into_iter().map(|id| wrap(ctx, id)).collect();
    JsArray::from_iter(values, ctx).into()
}

fn arg_node(ctx: &mut Context, args: &[JsValue], i: usize) -> JsResult<NodeId> {
    node_of(ctx, args.get_or_undefined(i)).ok_or_else(|| type_error("parameter is not a Node"))
}

fn opt_arg_node(ctx: &mut Context, args: &[JsValue], i: usize) -> Option<NodeId> {
    node_of(ctx, args.get_or_undefined(i))
}

/// Node or string argument (`append`, `before`…): strings become text nodes.
fn node_or_text(ctx: &mut Context, v: &JsValue) -> JsResult<NodeId> {
    if let Some(id) = node_of(ctx, v) {
        return Ok(id);
    }
    let s = to_string(v, ctx)?;
    Ok(with_doc_mut(ctx, |d| d.create_text(&s)))
}

fn is_fragment(d: &Document, id: NodeId) -> bool {
    d.local_name(id) == Some(FRAGMENT)
}

/// Inserts (fragments insert their children instead).
fn insert(
    ctx: &mut Context,
    parent: NodeId,
    child: NodeId,
    before: Option<NodeId>,
) -> JsResult<()> {
    with_doc_mut(ctx, |d| {
        let nodes = if is_fragment(d, child) {
            d.node(child).children.clone()
        } else {
            vec![child]
        };
        for n in nodes {
            d.insert_before(parent, n, before).map_err(|e| match e {
                sinter_dom::MutationError::Hierarchy => "HierarchyRequestError",
                sinter_dom::MutationError::NotFound => "NotFoundError",
            })?;
        }
        Ok(())
    })
    .map_err(type_error)
}

fn query(sel: &str) -> JsResult<Vec<Selector>> {
    parse_selectors(sel).ok_or_else(|| syntax_error(&format!("'{sel}' is not a valid selector")))
}

fn matches_any(d: &Document, id: NodeId, sels: &[Selector]) -> bool {
    sels.iter().any(|s| s.matches(d, id))
}

fn node_name(d: &Document, id: NodeId) -> String {
    match &d.node(id).kind {
        NodeKind::Element { local_name, .. } => local_name.to_ascii_uppercase(),
        NodeKind::Text(_) => "#text".into(),
        NodeKind::Comment(_) => "#comment".into(),
        NodeKind::Document => "#document".into(),
        NodeKind::Doctype { name } => name.clone(),
    }
}

/// The absolute URL of a link's `href`.
fn link_url(ctx: &Context, id: NodeId) -> Option<url::Url> {
    let href = with_doc(ctx, |d| d.attr(id, "href").map(str::to_owned))?;
    resolve_url(ctx, &href)
}

/// `Node.nodeType`.
pub(crate) fn node_type(d: &Document, id: NodeId) -> u8 {
    match &d.node(id).kind {
        NodeKind::Element { .. } if is_fragment(d, id) => 11,
        NodeKind::Element { .. } => 1,
        NodeKind::Text(_) => 3,
        NodeKind::Comment(_) => 8,
        NodeKind::Document => 9,
        NodeKind::Doctype { .. } => 10,
    }
}

fn has_class(d: &Document, id: NodeId, class: &str) -> bool {
    d.attr(id, "class")
        .is_some_and(|c| c.split_ascii_whitespace().any(|x| x == class))
}

fn children_elements(d: &Document, id: NodeId) -> Vec<NodeId> {
    d.node(id)
        .children
        .iter()
        .copied()
        .filter(|&c| d.is_element(c))
        .collect()
}

fn attr_prop(ctx: &mut Context, id: NodeId, name: &str) -> JsValue {
    with_doc(ctx, |d| d.attr(id, name).map(str::to_owned))
        .map_or_else(|| js_str(""), |v| js_str(&v))
}

/// URL-valued attribute (`href`, `src`), resolved against the document URL.
fn url_prop(ctx: &mut Context, id: NodeId, name: &str) -> JsValue {
    let raw = with_doc(ctx, |d| d.attr(id, name).map(str::to_owned));
    match raw {
        Some(r) => js_str(resolve_url(ctx, &r).map_or(r, |u| u.to_string()).as_str()),
        None => js_str(""),
    }
}

fn bool_attr_set(ctx: &mut Context, id: NodeId, name: &str, v: &JsValue) {
    let on = v.to_boolean();
    with_doc_mut(ctx, |d| {
        if on {
            d.set_attr(id, name, "");
        } else {
            d.remove_attr(id, name);
        }
    });
}

// ---------------------------------------------------------------------------
// style and classList helper objects
// ---------------------------------------------------------------------------

/// Common CSS properties exposed as camelCase accessors on `element.style`.
const STYLE_PROPS: &[&str] = &[
    "display",
    "color",
    "background",
    "backgroundColor",
    "width",
    "height",
    "maxWidth",
    "minWidth",
    "maxHeight",
    "minHeight",
    "margin",
    "marginTop",
    "marginRight",
    "marginBottom",
    "marginLeft",
    "padding",
    "paddingTop",
    "paddingRight",
    "paddingBottom",
    "paddingLeft",
    "border",
    "borderTop",
    "borderRight",
    "borderBottom",
    "borderLeft",
    "borderColor",
    "borderWidth",
    "borderStyle",
    "borderRadius",
    "font",
    "fontSize",
    "fontWeight",
    "fontFamily",
    "fontStyle",
    "lineHeight",
    "textAlign",
    "textDecoration",
    "textTransform",
    "whiteSpace",
    "visibility",
    "opacity",
    "cursor",
    "position",
    "top",
    "right",
    "bottom",
    "left",
    "zIndex",
    "overflow",
    "transform",
    "transition",
    "float",
    "verticalAlign",
    "listStyleType",
    "boxSizing",
    "flex",
    "flexDirection",
    "justifyContent",
    "alignItems",
    "gap",
    "colorScheme",
];

fn kebab(camel: &str) -> String {
    let mut out = String::new();
    for c in camel.chars() {
        if c.is_ascii_uppercase() {
            out.push('-');
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

fn style_decls(d: &Document, id: NodeId) -> Vec<(String, String)> {
    d.attr(id, "style")
        .unwrap_or("")
        .split(';')
        .filter_map(|decl| {
            let (k, v) = decl.split_once(':')?;
            let k = property_name(k.trim());
            (!k.is_empty()).then(|| (k, v.trim().to_owned()))
        })
        .collect()
}

/// Property names ignore case, names of custom properties do not.
fn property_name(name: &str) -> String {
    if name.starts_with("--") {
        name.to_owned()
    } else {
        name.to_ascii_lowercase()
    }
}

fn write_style(d: &mut Document, id: NodeId, decls: &[(String, String)]) {
    if decls.is_empty() {
        d.remove_attr(id, "style");
    } else {
        let s: Vec<String> = decls.iter().map(|(k, v)| format!("{k}: {v};")).collect();
        d.set_attr(id, "style", &s.join(" "));
    }
}

fn set_style_prop(ctx: &mut Context, id: NodeId, name: &str, value: &str) {
    with_doc_mut(ctx, |d| {
        let mut decls = style_decls(d, id);
        decls.retain(|(k, _)| k != name);
        if !value.trim().is_empty() {
            decls.push((name.to_owned(), value.trim().to_owned()));
        }
        write_style(d, id, &decls);
    });
}

fn get_style_prop(ctx: &mut Context, id: NodeId, name: &str) -> JsValue {
    let v = with_doc(ctx, |d| {
        style_decls(d, id)
            .into_iter()
            .rev()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v)
    });
    js_str(v.as_deref().unwrap_or(""))
}

pub(crate) fn style_proto(ctx: &mut Context) -> JsObject {
    let proto = JsObject::with_object_proto(ctx.intrinsics());
    for &name in STYLE_PROPS {
        let get = NativeFunction::from_copy_closure(move |this, _, ctx| {
            let id = this_node(ctx, this)?;
            Ok(get_style_prop(ctx, id, &kebab(name)))
        });
        let set = NativeFunction::from_copy_closure(move |this, args, ctx| {
            let id = this_node(ctx, this)?;
            let v = arg_string_or_empty(args, 0, ctx)?;
            set_style_prop(ctx, id, &kebab(name), &v);
            Ok(JsValue::undefined())
        });
        define_accessor(ctx, &proto, name, get, Some(set));
    }
    prop(
        ctx,
        &proto,
        "cssText",
        |ctx, id| Ok(attr_prop(ctx, id, "style")),
        Some(|ctx, id, v| {
            let s = if v.is_null_or_undefined() {
                String::new()
            } else {
                to_string(v, ctx)?
            };
            with_doc_mut(ctx, |d| d.set_attr(id, "style", &s));
            Ok(())
        }),
    );
    method(ctx, &proto, "setProperty", 2, |ctx, id, args| {
        let name = property_name(&arg_string(args, 0, ctx)?);
        let v = arg_string_or_empty(args, 1, ctx)?;
        set_style_prop(ctx, id, &name, &v);
        Ok(JsValue::undefined())
    });
    method(ctx, &proto, "getPropertyValue", 1, |ctx, id, args| {
        let name = property_name(&arg_string(args, 0, ctx)?);
        Ok(get_style_prop(ctx, id, &name))
    });
    method(ctx, &proto, "removeProperty", 1, |ctx, id, args| {
        let name = property_name(&arg_string(args, 0, ctx)?);
        let old = get_style_prop(ctx, id, &name);
        set_style_prop(ctx, id, &name, "");
        Ok(old)
    });
    proto
}

fn classes(d: &Document, id: NodeId) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for c in d.attr(id, "class").unwrap_or("").split_ascii_whitespace() {
        if !out.iter().any(|x| x == c) {
            out.push(c.to_owned());
        }
    }
    out
}

fn set_classes(ctx: &mut Context, id: NodeId, list: &[String]) {
    with_doc_mut(ctx, |d| d.set_attr(id, "class", &list.join(" ")));
}

fn token_args(ctx: &mut Context, args: &[JsValue]) -> JsResult<Vec<String>> {
    let mut out = Vec::new();
    for a in args {
        let t = to_string(a, ctx)?;
        if t.is_empty() || t.contains(char::is_whitespace) {
            return Err(syntax_error(
                "InvalidCharacterError: token contains whitespace",
            ));
        }
        out.push(t);
    }
    Ok(out)
}

pub(crate) fn token_list_proto(ctx: &mut Context) -> JsObject {
    let proto = JsObject::with_object_proto(ctx.intrinsics());
    method(ctx, &proto, "add", 1, |ctx, id, args| {
        let mut list = with_doc(ctx, |d| classes(d, id));
        for t in token_args(ctx, args)? {
            if !list.contains(&t) {
                list.push(t);
            }
        }
        set_classes(ctx, id, &list);
        Ok(JsValue::undefined())
    });
    method(ctx, &proto, "remove", 1, |ctx, id, args| {
        let mut list = with_doc(ctx, |d| classes(d, id));
        let rm = token_args(ctx, args)?;
        list.retain(|c| !rm.contains(c));
        set_classes(ctx, id, &list);
        Ok(JsValue::undefined())
    });
    method(ctx, &proto, "toggle", 1, |ctx, id, args| {
        let t = token_args(ctx, &args[..args.len().min(1)])?;
        let t = t.into_iter().next().unwrap_or_default();
        let mut list = with_doc(ctx, |d| classes(d, id));
        let has = list.contains(&t);
        let want = match args.get(1) {
            Some(f) if !f.is_undefined() => f.to_boolean(),
            _ => !has,
        };
        if want && !has {
            list.push(t);
        } else if !want && has {
            list.retain(|c| *c != t);
        }
        set_classes(ctx, id, &list);
        Ok(want.into())
    });
    method(ctx, &proto, "contains", 1, |ctx, id, args| {
        let t = arg_string(args, 0, ctx)?;
        Ok(with_doc(ctx, |d| has_class(d, id, &t)).into())
    });
    method(ctx, &proto, "replace", 2, |ctx, id, args| {
        let (old, new) = (arg_string(args, 0, ctx)?, arg_string(args, 1, ctx)?);
        let mut list = with_doc(ctx, |d| classes(d, id));
        let Some(pos) = list.iter().position(|c| *c == old) else {
            return Ok(false.into());
        };
        list[pos] = new;
        set_classes(ctx, id, &list);
        Ok(true.into())
    });
    method(ctx, &proto, "item", 1, |ctx, id, args| {
        let i = args.get_or_undefined(0).to_u32(ctx)? as usize;
        let list = with_doc(ctx, |d| classes(d, id));
        Ok(list.get(i).map_or(JsValue::null(), |c| js_str(c)))
    });
    method(ctx, &proto, "toString", 0, |ctx, id, _| {
        Ok(with_doc(ctx, |d| js_str(&classes(d, id).join(" "))))
    });
    prop(
        ctx,
        &proto,
        "length",
        |ctx, id| Ok((with_doc(ctx, |d| classes(d, id).len()) as u32).into()),
        None,
    );
    prop(
        ctx,
        &proto,
        "value",
        |ctx, id| Ok(attr_prop(ctx, id, "class")),
        Some(|ctx, id, v| {
            let s = to_string(v, ctx)?;
            with_doc_mut(ctx, |d| d.set_attr(id, "class", &s));
            Ok(())
        }),
    );
    proto
}

/// An object of `proto` bound to node `id` (style declaration, class list).
fn bound(ctx: &mut Context, proto: &JsObject, id: NodeId) -> JsValue {
    let obj = object_with_proto(ctx, proto);
    let key = host(ctx).borrow().node_key.clone();
    define_hidden(ctx, &obj, key, JsValue::from(id.raw()));
    obj.into()
}

// ---------------------------------------------------------------------------
// Node.prototype
// ---------------------------------------------------------------------------

pub(crate) fn node_proto(ctx: &mut Context) -> JsObject {
    let p = JsObject::with_object_proto(ctx.intrinsics());

    prop(
        ctx,
        &p,
        "nodeType",
        |ctx, id| Ok(with_doc(ctx, |d| node_type(d, id)).into()),
        None,
    );
    prop(
        ctx,
        &p,
        "nodeName",
        |ctx, id| Ok(js_str(&with_doc(ctx, |d| node_name(d, id)))),
        None,
    );
    prop(
        ctx,
        &p,
        "namespaceURI",
        |ctx, id| Ok(with_doc(ctx, |d| namespace_uri(d, id)).map_or(JsValue::null(), js_str)),
        None,
    );
    prop(
        ctx,
        &p,
        "tagName",
        |ctx, id| {
            Ok(
                with_doc(ctx, |d| d.is_element(id).then(|| node_name(d, id)))
                    .map_or(JsValue::null(), |n| js_str(&n)),
            )
        },
        None,
    );
    prop(
        ctx,
        &p,
        "localName",
        |ctx, id| {
            Ok(with_doc(ctx, |d| d.local_name(id).map(str::to_owned))
                .map_or(JsValue::null(), |n| js_str(&n)))
        },
        None,
    );
    prop(
        ctx,
        &p,
        "id",
        |ctx, id| Ok(attr_prop(ctx, id, "id")),
        Some(|ctx, id, v| {
            let s = to_string(v, ctx)?;
            with_doc_mut(ctx, |d| d.set_attr(id, "id", &s));
            Ok(())
        }),
    );
    prop(
        ctx,
        &p,
        "className",
        |ctx, id| Ok(attr_prop(ctx, id, "class")),
        Some(|ctx, id, v| {
            let s = to_string(v, ctx)?;
            with_doc_mut(ctx, |d| d.set_attr(id, "class", &s));
            Ok(())
        }),
    );
    prop(
        ctx,
        &p,
        "parentNode",
        |ctx, id| {
            let pnode = with_doc(ctx, |d| d.node(id).parent);
            Ok(wrap_opt(ctx, pnode))
        },
        None,
    );
    prop(
        ctx,
        &p,
        "parentElement",
        |ctx, id| {
            let pnode = with_doc(ctx, |d| d.parent_element(id));
            Ok(wrap_opt(ctx, pnode))
        },
        None,
    );
    prop(
        ctx,
        &p,
        "childNodes",
        |ctx, id| {
            let ids = with_doc(ctx, |d| d.node(id).children.clone());
            Ok(array(ctx, ids))
        },
        None,
    );
    prop(
        ctx,
        &p,
        "children",
        |ctx, id| {
            let ids = with_doc(ctx, |d| children_elements(d, id));
            Ok(array(ctx, ids))
        },
        None,
    );
    prop(
        ctx,
        &p,
        "childElementCount",
        |ctx, id| Ok((with_doc(ctx, |d| children_elements(d, id).len()) as u32).into()),
        None,
    );
    prop(
        ctx,
        &p,
        "firstChild",
        |ctx, id| {
            let n = with_doc(ctx, |d| d.node(id).children.first().copied());
            Ok(wrap_opt(ctx, n))
        },
        None,
    );
    prop(
        ctx,
        &p,
        "lastChild",
        |ctx, id| {
            let n = with_doc(ctx, |d| d.node(id).children.last().copied());
            Ok(wrap_opt(ctx, n))
        },
        None,
    );
    prop(
        ctx,
        &p,
        "firstElementChild",
        |ctx, id| {
            let n = with_doc(ctx, |d| children_elements(d, id).first().copied());
            Ok(wrap_opt(ctx, n))
        },
        None,
    );
    prop(
        ctx,
        &p,
        "lastElementChild",
        |ctx, id| {
            let n = with_doc(ctx, |d| children_elements(d, id).last().copied());
            Ok(wrap_opt(ctx, n))
        },
        None,
    );
    prop(
        ctx,
        &p,
        "nextSibling",
        |ctx, id| {
            let n = with_doc(ctx, |d| d.next_sibling(id));
            Ok(wrap_opt(ctx, n))
        },
        None,
    );
    prop(
        ctx,
        &p,
        "previousSibling",
        |ctx, id| {
            let n = with_doc(ctx, |d| d.previous_sibling(id));
            Ok(wrap_opt(ctx, n))
        },
        None,
    );
    prop(
        ctx,
        &p,
        "nextElementSibling",
        |ctx, id| {
            let n = with_doc(ctx, |d| d.following_element_siblings(id).next());
            Ok(wrap_opt(ctx, n))
        },
        None,
    );
    prop(
        ctx,
        &p,
        "previousElementSibling",
        |ctx, id| {
            let n = with_doc(ctx, |d| d.preceding_element_siblings(id).next());
            Ok(wrap_opt(ctx, n))
        },
        None,
    );
    prop(
        ctx,
        &p,
        "isConnected",
        |ctx, id| Ok(with_doc(ctx, |d| d.is_connected(id)).into()),
        None,
    );
    prop(
        ctx,
        &p,
        "ownerDocument",
        |ctx, id| {
            Ok(if id == NodeId::ROOT {
                JsValue::null()
            } else {
                wrap(ctx, NodeId::ROOT)
            })
        },
        None,
    );

    let text_get: Get = |ctx, id| {
        Ok(with_doc(ctx, |d| match &d.node(id).kind {
            NodeKind::Document | NodeKind::Doctype { .. } => None,
            _ => Some(d.text_content(id)),
        })
        .map_or(JsValue::null(), |t| js_str(&t)))
    };
    let text_set: Set = |ctx, id, v| {
        let s = if v.is_null_or_undefined() {
            String::new()
        } else {
            to_string(v, ctx)?
        };
        with_doc_mut(ctx, |d| d.set_text_content(id, &s));
        Ok(())
    };
    prop(ctx, &p, "textContent", text_get, Some(text_set));
    prop(ctx, &p, "innerText", text_get, Some(text_set));
    let data_get: Get = |ctx, id| {
        Ok(with_doc(ctx, |d| match &d.node(id).kind {
            NodeKind::Text(t) | NodeKind::Comment(t) => Some(t.clone()),
            _ => None,
        })
        .map_or(JsValue::null(), |t| js_str(&t)))
    };
    let data_set: Set = |ctx, id, v| {
        let s = to_string(v, ctx)?;
        with_doc_mut(ctx, |d| {
            if matches!(d.node(id).kind, NodeKind::Text(_) | NodeKind::Comment(_)) {
                d.set_text_content(id, &s);
            }
        });
        Ok(())
    };
    prop(ctx, &p, "nodeValue", data_get, Some(data_set));
    prop(ctx, &p, "data", data_get, Some(data_set));
    prop(
        ctx,
        &p,
        "innerHTML",
        |ctx, id| Ok(js_str(&with_doc(ctx, |d| d.inner_html(id)))),
        Some(|ctx, id, v| {
            let s = if v.is_null_or_undefined() {
                String::new()
            } else {
                to_string(v, ctx)?
            };
            with_doc_mut(ctx, |d| d.set_inner_html(id, &s));
            Ok(())
        }),
    );
    prop(
        ctx,
        &p,
        "outerHTML",
        |ctx, id| Ok(js_str(&with_doc(ctx, |d| d.outer_html(id)))),
        Some(|ctx, id, v| {
            let html = if v.is_null() {
                String::new()
            } else {
                to_string(v, ctx)?
            };
            if let Some(parent) = with_doc(ctx, |d| d.node(id).parent) {
                insert_html(ctx, parent, Some(id), &html);
                with_doc_mut(ctx, |d| d.detach(id));
            }
            Ok(())
        }),
    );
    prop(
        ctx,
        &p,
        "content",
        |ctx, id| {
            let contents = with_doc(ctx, |d| d.template_contents(id));
            Ok(wrap_opt(ctx, contents))
        },
        None,
    );
    prop(ctx, &p, "attributes", attributes, None);
    prop(
        ctx,
        &p,
        "baseURI",
        |ctx, _| Ok(js_str(host(ctx).borrow().location.as_str())),
        None,
    );
    prop(
        ctx,
        &p,
        "length",
        |ctx, id| Ok(with_doc(ctx, |d| d.text_content(id).encode_utf16().count()).into()),
        None,
    );
    prop(
        ctx,
        &p,
        "style",
        |ctx, id| {
            let proto = protos(ctx).style;
            Ok(bound(ctx, &proto, id))
        },
        // WebIDL `PutForwards=cssText`.
        Some(|ctx, id, v| {
            let s = to_string(v, ctx)?;
            with_doc_mut(ctx, |d| d.set_attr(id, "style", &s));
            Ok(())
        }),
    );
    prop(
        ctx,
        &p,
        "classList",
        |ctx, id| {
            let proto = protos(ctx).token_list;
            Ok(bound(ctx, &proto, id))
        },
        // WebIDL `PutForwards=value`.
        Some(|ctx, id, v| {
            let s = to_string(v, ctx)?;
            with_doc_mut(ctx, |d| d.set_attr(id, "class", &s));
            Ok(())
        }),
    );
    prop(
        ctx,
        &p,
        "hidden",
        |ctx, id| Ok(with_doc(ctx, |d| d.attr(id, "hidden").is_some()).into()),
        Some(|ctx, id, v| {
            bool_attr_set(ctx, id, "hidden", v);
            Ok(())
        }),
    );
    prop(
        ctx,
        &p,
        "disabled",
        |ctx, id| Ok(with_doc(ctx, |d| d.attr(id, "disabled").is_some()).into()),
        Some(|ctx, id, v| {
            bool_attr_set(ctx, id, "disabled", v);
            Ok(())
        }),
    );
    prop(
        ctx,
        &p,
        "checked",
        |ctx, id| Ok(with_doc(ctx, |d| d.attr(id, "checked").is_some()).into()),
        Some(|ctx, id, v| {
            bool_attr_set(ctx, id, "checked", v);
            Ok(())
        }),
    );
    prop(
        ctx,
        &p,
        "href",
        |ctx, id| Ok(url_prop(ctx, id, "href")),
        Some(|ctx, id, v| {
            let s = to_string(v, ctx)?;
            with_doc_mut(ctx, |d| d.set_attr(id, "href", &s));
            Ok(())
        }),
    );
    prop(
        ctx,
        &p,
        "src",
        |ctx, id| Ok(url_prop(ctx, id, "src")),
        Some(|ctx, id, v| {
            let s = to_string(v, ctx)?;
            with_doc_mut(ctx, |d| d.set_attr(id, "src", &s));
            crate::script_element::queue_image_load(ctx, id, "src");
            Ok(())
        }),
    );
    // `<img>` state for scripts: every image counts as loaded (see
    // `script_element::queue_image_load`); natural size is the laid-out size.
    prop(ctx, &p, "complete", |_, _| Ok(true.into()), None);
    prop(ctx, &p, "sheet", crate::cssom::sheet, None);
    prop(
        ctx,
        &p,
        "naturalWidth",
        |ctx, id| {
            let b = host(ctx).borrow().boxes.get(&id).copied();
            Ok(b.map_or(0.0, |b| b[2].round()).into())
        },
        None,
    );
    prop(
        ctx,
        &p,
        "naturalHeight",
        |ctx, id| {
            let b = host(ctx).borrow().boxes.get(&id).copied();
            Ok(b.map_or(0.0, |b| b[3].round()).into())
        },
        None,
    );
    prop(
        ctx,
        &p,
        "currentSrc",
        |ctx, id| Ok(url_prop(ctx, id, "src")),
        None,
    );
    // No canvas support yet: like a browser for a context type it does not know.
    method(ctx, &p, "getContext", 1, |_, _, _| Ok(JsValue::null()));

    // URL parts of links (HTML "HTMLHyperlinkElementUtils"); `""` without a valid `href`.
    macro_rules! link_parts {
        ($($name:literal),* $(,)?) => {$(
            prop(
                ctx,
                &p,
                $name,
                |ctx, id| {
                    let part = link_url(ctx, id).map(|u| component(&u, $name));
                    Ok(js_str(&part.unwrap_or_default()))
                },
                Some(|ctx, id, v| {
                    let value = to_string(v, ctx)?;
                    // Values that do not fit are ignored, as for `URL` setters.
                    if let Some(mut u) = link_url(ctx, id)
                        && set_component(&mut u, $name, &value).is_ok()
                    {
                        with_doc_mut(ctx, |d| d.set_attr(id, "href", u.as_str()));
                    }
                    Ok(())
                }),
            );
        )*};
    }
    link_parts!(
        "protocol", "host", "hostname", "port", "pathname", "search", "hash", "origin",
    );

    // Plain string and boolean attributes reflected as properties (HTML §2.6.1).
    macro_rules! reflect {
        ($($prop:literal => $attr:literal),* $(,)?) => {$(
            prop(
                ctx,
                &p,
                $prop,
                |ctx, id| Ok(js_str(&with_doc(ctx, |d| d.attr(id, $attr).unwrap_or("").to_owned()))),
                Some(|ctx, id, v| {
                    let s = to_string(v, ctx)?;
                    with_doc_mut(ctx, |d| d.set_attr(id, $attr, &s));
                    Ok(())
                }),
            );
        )*};
    }
    macro_rules! reflect_bool {
        ($($prop:literal => $attr:literal),* $(,)?) => {$(
            prop(
                ctx,
                &p,
                $prop,
                |ctx, id| Ok(with_doc(ctx, |d| d.attr(id, $attr).is_some()).into()),
                Some(|ctx, id, v| {
                    bool_attr_set(ctx, id, $attr, v);
                    Ok(())
                }),
            );
        )*};
    }
    reflect!(
        "title" => "title",
        "lang" => "lang",
        "dir" => "dir",
        "name" => "name",
        "rel" => "rel",
        "as" => "as",
        "media" => "media",
        "charset" => "charset",
        "integrity" => "integrity",
        "referrerPolicy" => "referrerpolicy",
        "alt" => "alt",
        "placeholder" => "placeholder",
        "target" => "target",
        "nonce" => "nonce",
        "slot" => "slot",
    );
    reflect_bool!(
        "async" => "async",
        "defer" => "defer",
        "noModule" => "nomodule",
        "required" => "required",
        "readOnly" => "readonly",
        "multiple" => "multiple",
        "autofocus" => "autofocus",
    );
    prop(
        ctx,
        &p,
        "type",
        |ctx, id| {
            let t = with_doc(ctx, |d| match (d.local_name(id), d.attr(id, "type")) {
                (Some("input"), t) => t
                    .map(str::to_ascii_lowercase)
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| "text".to_owned()),
                (Some("button"), t) => match t.map(str::to_ascii_lowercase).as_deref() {
                    Some("reset") => "reset".to_owned(),
                    Some("button") => "button".to_owned(),
                    _ => "submit".to_owned(),
                },
                (_, t) => t.unwrap_or("").to_owned(),
            });
            Ok(js_str(&t))
        },
        Some(|ctx, id, v| {
            let s = to_string(v, ctx)?;
            with_doc_mut(ctx, |d| d.set_attr(id, "type", &s));
            Ok(())
        }),
    );
    prop(
        ctx,
        &p,
        "crossOrigin",
        |ctx, id| {
            Ok(with_doc(ctx, |d| d.attr(id, "crossorigin").map(js_str)).unwrap_or(JsValue::null()))
        },
        Some(|ctx, id, v| {
            if v.is_null() {
                with_doc_mut(ctx, |d| d.remove_attr(id, "crossorigin"));
            } else {
                let s = to_string(v, ctx)?;
                with_doc_mut(ctx, |d| d.set_attr(id, "crossorigin", &s));
            }
            Ok(())
        }),
    );
    prop(
        ctx,
        &p,
        "value",
        |ctx, id| {
            let v = with_doc(ctx, |d| match d.local_name(id) {
                Some("textarea") => d.text_content(id),
                _ => d.attr(id, "value").unwrap_or("").to_owned(),
            });
            Ok(js_str(&v))
        },
        Some(|ctx, id, v| {
            let s = if v.is_null_or_undefined() {
                String::new()
            } else {
                to_string(v, ctx)?
            };
            with_doc_mut(ctx, |d| match d.local_name(id) {
                Some("textarea") => d.set_text_content(id, &s),
                _ => d.set_attr(id, "value", &s),
            });
            Ok(())
        }),
    );

    // Attributes.
    // Namespaced attribute variants: the DOM has no attribute namespaces, so
    // they use the qualified name (`setAttributeNS`) or local name.
    method(ctx, &p, "getAttributeNS", 2, |ctx, id, args| {
        let name = arg_string(args, 1, ctx)?;
        Ok(with_doc(ctx, |d| d.attr(id, &name).map(str::to_owned))
            .map_or(JsValue::null(), |v| js_str(&v)))
    });
    method(ctx, &p, "setAttributeNS", 3, |ctx, id, args| {
        let (name, v) = (arg_string(args, 1, ctx)?, arg_string(args, 2, ctx)?);
        with_doc_mut(ctx, |d| d.set_attr(id, &name, &v));
        Ok(JsValue::undefined())
    });
    method(ctx, &p, "removeAttributeNS", 2, |ctx, id, args| {
        let name = arg_string(args, 1, ctx)?;
        with_doc_mut(ctx, |d| d.remove_attr(id, &name));
        Ok(JsValue::undefined())
    });
    method(ctx, &p, "hasAttributeNS", 2, |ctx, id, args| {
        let name = arg_string(args, 1, ctx)?;
        Ok(with_doc(ctx, |d| d.attr(id, &name).is_some()).into())
    });
    method(ctx, &p, "getAttribute", 1, |ctx, id, args| {
        let name = arg_string(args, 0, ctx)?.to_ascii_lowercase();
        Ok(with_doc(ctx, |d| d.attr(id, &name).map(str::to_owned))
            .map_or(JsValue::null(), |v| js_str(&v)))
    });
    method(ctx, &p, "setAttribute", 2, |ctx, id, args| {
        let (name, v) = (arg_string(args, 0, ctx)?, arg_string(args, 1, ctx)?);
        with_doc_mut(ctx, |d| d.set_attr(id, &name, &v));
        crate::script_element::queue_image_load(ctx, id, &name);
        Ok(JsValue::undefined())
    });
    method(ctx, &p, "removeAttribute", 1, |ctx, id, args| {
        let name = arg_string(args, 0, ctx)?;
        with_doc_mut(ctx, |d| d.remove_attr(id, &name));
        Ok(JsValue::undefined())
    });
    method(ctx, &p, "getAttributeNames", 0, |ctx, id, _| {
        let names: Vec<String> = with_doc(ctx, |d| match &d.node(id).kind {
            NodeKind::Element { attrs, .. } => attrs.iter().map(|a| a.name.clone()).collect(),
            _ => Vec::new(),
        });
        let arr = JsArray::new(ctx)?;
        for n in names {
            arr.push(js_str(&n), ctx)?;
        }
        Ok(arr.into())
    });
    method(ctx, &p, "hasAttribute", 1, |ctx, id, args| {
        let name = arg_string(args, 0, ctx)?.to_ascii_lowercase();
        Ok(with_doc(ctx, |d| d.attr(id, &name).is_some()).into())
    });
    method(ctx, &p, "toggleAttribute", 1, |ctx, id, args| {
        let name = arg_string(args, 0, ctx)?.to_ascii_lowercase();
        let has = with_doc(ctx, |d| d.attr(id, &name).is_some());
        let want = match args.get(1) {
            Some(f) if !f.is_undefined() => f.to_boolean(),
            _ => !has,
        };
        bool_attr_set(ctx, id, &name, &want.into());
        Ok(want.into())
    });

    // Tree mutation.
    method(ctx, &p, "appendChild", 1, |ctx, id, args| {
        let child = arg_node(ctx, args, 0)?;
        insert(ctx, id, child, None)?;
        Ok(args.get_or_undefined(0).clone())
    });
    method(ctx, &p, "insertBefore", 2, |ctx, id, args| {
        let child = arg_node(ctx, args, 0)?;
        let before = opt_arg_node(ctx, args, 1);
        insert(ctx, id, child, before)?;
        Ok(args.get_or_undefined(0).clone())
    });
    method(ctx, &p, "removeChild", 1, |ctx, id, args| {
        let child = arg_node(ctx, args, 0)?;
        if with_doc(ctx, |d| d.node(child).parent) != Some(id) {
            return Err(type_error("NotFoundError: not a child of this node"));
        }
        with_doc_mut(ctx, |d| d.detach(child));
        Ok(args.get_or_undefined(0).clone())
    });
    method(ctx, &p, "replaceChild", 2, |ctx, id, args| {
        let new = arg_node(ctx, args, 0)?;
        let old = arg_node(ctx, args, 1)?;
        if with_doc(ctx, |d| d.node(old).parent) != Some(id) {
            return Err(type_error("NotFoundError: not a child of this node"));
        }
        insert(ctx, id, new, Some(old))?;
        with_doc_mut(ctx, |d| d.detach(old));
        Ok(args.get_or_undefined(1).clone())
    });
    method(ctx, &p, "remove", 0, |ctx, id, _| {
        with_doc_mut(ctx, |d| d.detach(id));
        Ok(JsValue::undefined())
    });
    method(ctx, &p, "append", 1, |ctx, id, args| {
        for a in args {
            let n = node_or_text(ctx, a)?;
            insert(ctx, id, n, None)?;
        }
        Ok(JsValue::undefined())
    });
    method(ctx, &p, "prepend", 1, |ctx, id, args| {
        for a in args.iter().rev() {
            let n = node_or_text(ctx, a)?;
            let first = with_doc(ctx, |d| d.node(id).children.first().copied());
            insert(ctx, id, n, first)?;
        }
        Ok(JsValue::undefined())
    });
    method(ctx, &p, "before", 1, |ctx, id, args| {
        let Some(parent) = with_doc(ctx, |d| d.node(id).parent) else {
            return Ok(JsValue::undefined());
        };
        for a in args {
            let n = node_or_text(ctx, a)?;
            insert(ctx, parent, n, Some(id))?;
        }
        Ok(JsValue::undefined())
    });
    method(ctx, &p, "after", 1, |ctx, id, args| {
        let Some(parent) = with_doc(ctx, |d| d.node(id).parent) else {
            return Ok(JsValue::undefined());
        };
        for a in args.iter().rev() {
            let n = node_or_text(ctx, a)?;
            let next = with_doc(ctx, |d| d.next_sibling(id));
            insert(ctx, parent, n, next)?;
        }
        Ok(JsValue::undefined())
    });
    method(ctx, &p, "replaceWith", 1, |ctx, id, args| {
        let Some(parent) = with_doc(ctx, |d| d.node(id).parent) else {
            return Ok(JsValue::undefined());
        };
        for a in args {
            let n = node_or_text(ctx, a)?;
            insert(ctx, parent, n, Some(id))?;
        }
        with_doc_mut(ctx, |d| d.detach(id));
        Ok(JsValue::undefined())
    });
    method(ctx, &p, "insertAdjacentHTML", 2, |ctx, id, args| {
        let pos = arg_string(args, 0, ctx)?.to_ascii_lowercase();
        let html = arg_string(args, 1, ctx)?;
        let (parent, before) = with_doc(ctx, |d| match pos.as_str() {
            "beforebegin" => (d.node(id).parent, Some(id)),
            "afterbegin" => (Some(id), d.node(id).children.first().copied()),
            "beforeend" => (Some(id), None),
            "afterend" => (d.node(id).parent, d.next_sibling(id)),
            _ => (None, None),
        });
        let Some(parent) = parent else {
            return Err(syntax_error("insertAdjacentHTML: invalid position"));
        };
        insert_html(ctx, parent, before, &html);
        Ok(JsValue::undefined())
    });
    method(ctx, &p, "insertAdjacentElement", 2, |ctx, id, args| {
        let pos = arg_string(args, 0, ctx)?;
        let child = arg_node(ctx, args, 1)?;
        insert_adjacent(ctx, id, &pos, child)?;
        Ok(args.get_or_undefined(1).clone())
    });
    method(ctx, &p, "insertAdjacentText", 2, |ctx, id, args| {
        let pos = arg_string(args, 0, ctx)?;
        let text = arg_string(args, 1, ctx)?;
        let child = with_doc_mut(ctx, |d| d.create_text(&text));
        insert_adjacent(ctx, id, &pos, child)?;
        Ok(JsValue::undefined())
    });
    method(ctx, &p, "replaceChildren", 0, |ctx, id, args| {
        let mut new = Vec::new();
        for a in args {
            new.push(node_or_text(ctx, a)?);
        }
        with_doc_mut(ctx, |d| d.set_text_content(id, ""));
        for n in new {
            insert(ctx, id, n, None)?;
        }
        Ok(JsValue::undefined())
    });
    method(ctx, &p, "normalize", 0, |ctx, id, _| {
        with_doc_mut(ctx, |d| normalize(d, id));
        Ok(JsValue::undefined())
    });
    method(ctx, &p, "hasAttributes", 0, |ctx, id, _| {
        let any = with_doc(
            ctx,
            |d| matches!(&d.node(id).kind, NodeKind::Element { attrs, .. } if !attrs.is_empty()),
        );
        Ok(any.into())
    });
    method(ctx, &p, "setAttributeNode", 1, |ctx, id, args| {
        let attr = args.get_or_undefined(0).to_object(ctx)?;
        let name = attr.get(JsString::from("name"), ctx)?;
        let value = attr.get(JsString::from("value"), ctx)?;
        let (name, value) = (to_string(&name, ctx)?, to_string(&value, ctx)?);
        with_doc_mut(ctx, |d| d.set_attr(id, &name, &value));
        Ok(JsValue::null())
    });
    method(ctx, &p, "removeAttributeNode", 1, |ctx, id, args| {
        let attr = args.get_or_undefined(0).to_object(ctx)?;
        let name = attr.get(JsString::from("name"), ctx)?;
        let name = to_string(&name, ctx)?;
        with_doc_mut(ctx, |d| d.remove_attr(id, &name));
        Ok(args.get_or_undefined(0).clone())
    });
    prop(ctx, &p, "assignedSlot", |_, _| Ok(JsValue::null()), None);
    prop(
        ctx,
        &p,
        "tabIndex",
        |ctx, id| {
            Ok(with_doc(ctx, |d| {
                let explicit = d.attr(id, "tabindex").and_then(|v| v.trim().parse().ok());
                let focusable = match d.local_name(id) {
                    Some("a" | "area") => d.attr(id, "href").is_some(),
                    Some("button" | "input" | "select" | "textarea" | "iframe" | "summary") => true,
                    _ => false,
                };
                explicit.unwrap_or(if focusable { 0 } else { -1 })
            })
            .into())
        },
        Some(|ctx, id, v| {
            let v = v.to_i32(ctx)?.to_string();
            with_doc_mut(ctx, |d| d.set_attr(id, "tabindex", &v));
            Ok(())
        }),
    );
    method(ctx, &p, "getAttributeNode", 1, |ctx, id, args| {
        let name = arg_string(args, 0, ctx)?.to_ascii_lowercase();
        let value = with_doc(ctx, |d| d.attr(id, &name).map(str::to_owned));
        Ok(value.map_or(JsValue::null(), |v| attribute(ctx, id, &name, &v)))
    });
    method(ctx, &p, "getElementsByTagNameNS", 2, |ctx, id, args| {
        let tag = arg_string(args, 1, ctx)?.to_ascii_lowercase();
        by_tag(ctx, id, &tag)
    });
    method(ctx, &p, "cloneNode", 0, |ctx, id, args| {
        let deep = args.get_or_undefined(0).to_boolean();
        let c = with_doc_mut(ctx, |d| d.clone_node(id, deep));
        // Elements of template contents belong to an inert document.
        if !with_doc(ctx, |d| d.in_template(id)) {
            custom_elements::upgrade_subtree(ctx, c);
        }
        Ok(wrap(ctx, c))
    });
    method(ctx, &p, "contains", 1, |ctx, id, args| {
        let Some(other) = opt_arg_node(ctx, args, 0) else {
            return Ok(false.into());
        };
        Ok(with_doc(ctx, |d| d.is_inclusive_descendant(other, id)).into())
    });
    method(ctx, &p, "isSameNode", 1, |ctx, id, args| {
        Ok((opt_arg_node(ctx, args, 0) == Some(id)).into())
    });
    method(ctx, &p, "isEqualNode", 1, |ctx, id, args| {
        let Some(other) = opt_arg_node(ctx, args, 0) else {
            return Ok(false.into());
        };
        Ok(with_doc(ctx, |d| nodes_equal(d, id, other)).into())
    });
    method(ctx, &p, "compareDocumentPosition", 1, |ctx, id, args| {
        let other = opt_arg_node(ctx, args, 0)
            .ok_or_else(|| type_error("compareDocumentPosition: parameter 1 is not a Node"))?;
        Ok(with_doc(ctx, |d| document_position(d, id, other)).into())
    });
    method(ctx, &p, "getRootNode", 0, |ctx, id, _| {
        let mut root = id;
        with_doc(ctx, |d| {
            while let Some(p) = d.node(root).parent {
                root = p;
            }
        });
        Ok(wrap(ctx, root))
    });
    method(ctx, &p, "hasChildNodes", 0, |ctx, id, _| {
        Ok(with_doc(ctx, |d| !d.node(id).children.is_empty()).into())
    });

    // Queries.
    method(ctx, &p, "querySelector", 1, |ctx, id, args| {
        let sel = arg_string(args, 0, ctx)?;
        let sels = query(&sel)?;
        let n = with_doc(ctx, |d| {
            d.descendant_elements(id)
                .find(|&e| matches_any(d, e, &sels))
        });
        Ok(wrap_opt(ctx, n))
    });
    method(ctx, &p, "querySelectorAll", 1, |ctx, id, args| {
        let sel = arg_string(args, 0, ctx)?;
        let sels = query(&sel)?;
        let ids = with_doc(ctx, |d| {
            d.descendant_elements(id)
                .filter(|&e| matches_any(d, e, &sels))
                .collect()
        });
        Ok(array(ctx, ids))
    });
    method(ctx, &p, "getElementsByTagName", 1, |ctx, id, args| {
        let tag = arg_string(args, 0, ctx)?.to_ascii_lowercase();
        by_tag(ctx, id, &tag)
    });
    method(ctx, &p, "getElementsByClassName", 1, |ctx, id, args| {
        let names = arg_string(args, 0, ctx)?;
        let ids = with_doc(ctx, |d| {
            d.descendant_elements(id)
                .filter(|&e| {
                    let mut any = false;
                    names.split_ascii_whitespace().all(|n| {
                        any = true;
                        has_class(d, e, n)
                    }) && any
                })
                .collect()
        });
        Ok(array(ctx, ids))
    });
    method(ctx, &p, "matches", 1, |ctx, id, args| {
        let sel = arg_string(args, 0, ctx)?;
        let sels = query(&sel)?;
        Ok(with_doc(ctx, |d| d.is_element(id) && matches_any(d, id, &sels)).into())
    });
    method(ctx, &p, "closest", 1, |ctx, id, args| {
        let sel = arg_string(args, 0, ctx)?;
        let sels = query(&sel)?;
        let n = with_doc(ctx, |d| {
            let mut cur = Some(id).filter(|&c| d.is_element(c));
            while let Some(c) = cur {
                if matches_any(d, c, &sels) {
                    return Some(c);
                }
                cur = d.parent_element(c);
            }
            None
        });
        Ok(wrap_opt(ctx, n))
    });

    // Events and interaction.
    events::define_handler_props(ctx, &p);
    method(ctx, &p, "click", 0, |ctx, id, _| {
        crate::click(ctx, id);
        Ok(JsValue::undefined())
    });
    method(ctx, &p, "focus", 0, |ctx, id, _| {
        crate::script_focus(ctx, id);
        Ok(JsValue::undefined())
    });
    method(ctx, &p, "blur", 0, |ctx, id, _| {
        crate::script_blur(ctx, id);
        Ok(JsValue::undefined())
    });
    crate::geometry::install_element(ctx, &p);
    p
}

// ---------------------------------------------------------------------------
// Document
// ---------------------------------------------------------------------------

/// `head`/`body`/`title` of the document `root` (the page's own or a parsed one).
fn head_or_body(d: &Document, root: NodeId, tag: &str) -> Option<NodeId> {
    // A child of the document element (HTML "the body element"), so no tree search.
    d.node(root)
        .children
        .iter()
        .copied()
        .filter(|&n| d.local_name(n) == Some("html"))
        .flat_map(|html| d.node(html).children.iter().copied())
        .find(|&n| d.local_name(n) == Some(tag))
}

/// `document.all`: an object that acts like `undefined` in `typeof`, conditions and
/// `== null` (ECMAScript Annex B.3.6), but is not identical to it. Libraries compare
/// values with it (`v === document.all`), so without it every `undefined` matches.
/// Elements are reached through `item()` and `length`; indexing is not supported.
fn document_all(ctx: &mut Context, root: NodeId) -> JsValue {
    if let Some(all) = host(ctx).borrow().all.clone() {
        return all.into();
    }
    let proto = ctx.intrinsics().constructors().object().prototype();
    let all = JsObject::from_proto_and_data(proto, IsHTMLDDA);
    let count = NativeFunction::from_copy_closure(move |_, _, ctx| {
        Ok(with_doc(ctx, |d| d.descendant_elements(root).count()).into())
    });
    define_accessor(ctx, &all, "length", count, None);
    let item = NativeFunction::from_copy_closure(move |_, args, ctx| {
        let key = args.get_or_undefined(0).clone();
        let key = to_string(&key, ctx)?;
        let found = with_doc(ctx, |d| {
            let mut elements = d.descendant_elements(root);
            match key.parse::<usize>() {
                Ok(i) => elements.nth(i),
                Err(_) => {
                    elements.find(|&e| [d.attr(e, "id"), d.attr(e, "name")].contains(&Some(&key)))
                }
            }
        });
        Ok(wrap_opt(ctx, found))
    });
    define_fn(ctx, &all, "item", 1, item.clone());
    define_fn(ctx, &all, "namedItem", 1, item);
    host(ctx).borrow_mut().all = Some(all.clone());
    all.into()
}

/// Elements named `tag` below `root`, in tree order.
fn by_tag(ctx: &mut Context, root: NodeId, tag: &str) -> JsResult<JsValue> {
    let ids = with_doc(ctx, |d| {
        d.descendant_elements(root)
            .filter(|&e| tag == "*" || d.local_name(e) == Some(tag))
            .collect()
    });
    Ok(array(ctx, ids))
}

/// Parses `html` and inserts its nodes into `parent` before `before`.
fn insert_html(ctx: &mut Context, parent: NodeId, before: Option<NodeId>, html: &str) {
    with_doc_mut(ctx, |d| {
        let tmp = d.create_element("div");
        d.set_inner_html(tmp, html);
        for c in d.node(tmp).children.clone() {
            let _ = d.insert_before(parent, c, before);
        }
    });
}

/// `insertAdjacentElement`/`insertAdjacentText`; no-op beside a detached element.
fn insert_adjacent(ctx: &mut Context, id: NodeId, pos: &str, child: NodeId) -> JsResult<()> {
    let (parent, before) = with_doc(ctx, |d| {
        Ok(match pos.to_ascii_lowercase().as_str() {
            "beforebegin" => (d.node(id).parent, Some(id)),
            "afterbegin" => (Some(id), d.node(id).children.first().copied()),
            "beforeend" => (Some(id), None),
            "afterend" => (d.node(id).parent, d.next_sibling(id)),
            _ => return Err(syntax_error("insertAdjacent: invalid position")),
        })
    })?;
    match parent {
        Some(parent) => insert(ctx, parent, child, before),
        None => Ok(()),
    }
}

/// `Node.normalize`: joins adjacent text nodes and drops empty ones.
fn normalize(d: &mut Document, id: NodeId) {
    let mut last: Option<NodeId> = None;
    for c in d.node(id).children.clone() {
        let NodeKind::Text(text) = &d.node(c).kind else {
            last = None;
            normalize(d, c);
            continue;
        };
        let text = text.clone();
        if text.is_empty() {
            d.detach(c);
        } else if let Some(l) = last {
            let joined = d.text_content(l) + &text;
            d.set_text_content(l, &joined);
            d.detach(c);
        } else {
            last = Some(c);
        }
    }
}

/// `Attr`-shaped snapshot of one attribute.
fn attribute(ctx: &mut Context, owner: NodeId, name: &str, value: &str) -> JsValue {
    let o = JsObject::with_object_proto(ctx.intrinsics());
    let element = wrap(ctx, owner);
    for (key, v) in [
        ("name", js_str(name)),
        ("localName", js_str(name)),
        ("nodeName", js_str(name)),
        ("value", js_str(value)),
        ("nodeValue", js_str(value)),
        ("nodeType", 2.into()),
        ("namespaceURI", JsValue::null()),
        ("prefix", JsValue::null()),
        ("specified", true.into()),
        ("ownerElement", element),
    ] {
        define_value(ctx, &o, key, v);
    }
    o.into()
}

/// `Element.attributes`: an array-like snapshot with `item` and `getNamedItem`.
fn attributes(ctx: &mut Context, id: NodeId) -> JsResult<JsValue> {
    let attrs = with_doc(ctx, |d| match &d.node(id).kind {
        NodeKind::Element { attrs, .. } => attrs.clone(),
        _ => Vec::new(),
    });
    let items: Vec<JsValue> = attrs
        .iter()
        .map(|a| attribute(ctx, id, &a.name, &a.value))
        .collect();
    let list = JsArray::from_iter(items, ctx);
    let item = NativeFunction::from_fn_ptr(|this, args, ctx| {
        let i = args.get_or_undefined(0).to_u32(ctx)?;
        let v = this.to_object(ctx)?.get(i, ctx)?;
        Ok(if v.is_undefined() { JsValue::null() } else { v })
    });
    define_fn(ctx, &list, "item", 1, item);
    let named = NativeFunction::from_fn_ptr(|this, args, ctx| {
        let name = arg_string(args, 0, ctx)?.to_ascii_lowercase();
        let list = JsArray::from_object(this.to_object(ctx)?)?;
        for i in 0..list.length(ctx)? {
            let a = list.get(i, ctx)?;
            let key = a.to_object(ctx)?.get(JsString::from("name"), ctx)?;
            if key == js_str(&name) {
                return Ok(a);
            }
        }
        Ok(JsValue::null())
    });
    define_fn(ctx, &list, "getNamedItem", 1, named);
    Ok(list.into())
}

/// `document.implementation` (DOM §4.5.1).
fn implementation(ctx: &mut Context) -> JsObject {
    let o = JsObject::with_object_proto(ctx.intrinsics());
    let create = NativeFunction::from_fn_ptr(|_, args, ctx| {
        let title = args.get_or_undefined(0);
        let title = if title.is_undefined() {
            None
        } else {
            Some(to_string(title, ctx)?)
        };
        let id = with_doc_mut(ctx, |d| {
            let id = d.parse_detached("<!DOCTYPE html><html><head></head><body></body></html>");
            if let (Some(title), Some(head)) = (title, d.find_element_in(id, "head")) {
                let t = d.create_element("title");
                d.set_text_content(t, &title);
                let _ = d.append_child(head, t);
            }
            id
        });
        Ok(wrap(ctx, id))
    });
    define_fn(ctx, &o, "createHTMLDocument", 0, create);
    let has_feature = NativeFunction::from_fn_ptr(|_, _, _| Ok(true.into()));
    define_fn(ctx, &o, "hasFeature", 0, has_feature);
    o
}

pub(crate) fn document_proto(ctx: &mut Context, node_proto: &JsObject) -> JsObject {
    let p = object_with_proto(ctx, node_proto);
    prop(
        ctx,
        &p,
        "documentElement",
        |ctx, id| {
            let n = with_doc(ctx, |d| children_elements(d, id).first().copied());
            Ok(wrap_opt(ctx, n))
        },
        None,
    );
    prop(
        ctx,
        &p,
        "head",
        |ctx, id| {
            let n = with_doc(ctx, |d| head_or_body(d, id, "head"));
            Ok(wrap_opt(ctx, n))
        },
        None,
    );
    prop(
        ctx,
        &p,
        "body",
        |ctx, id| {
            let n = with_doc(ctx, |d| head_or_body(d, id, "body"));
            Ok(wrap_opt(ctx, n))
        },
        None,
    );
    prop(
        ctx,
        &p,
        "activeElement",
        |ctx, id| {
            let focused = host(ctx).borrow().focused;
            let n = with_doc(ctx, |d| {
                focused
                    .filter(|&f| d.is_connected(f))
                    .or_else(|| head_or_body(d, id, "body"))
            });
            Ok(wrap_opt(ctx, n))
        },
        None,
    );
    prop(
        ctx,
        &p,
        "styleSheets",
        |ctx, _| crate::cssom::style_sheets(ctx),
        None,
    );
    prop(ctx, &p, "all", |ctx, id| Ok(document_all(ctx, id)), None);
    prop(
        ctx,
        &p,
        "scripts",
        |ctx, id| by_tag(ctx, id, "script"),
        None,
    );
    prop(ctx, &p, "images", |ctx, id| by_tag(ctx, id, "img"), None);
    prop(ctx, &p, "forms", |ctx, id| by_tag(ctx, id, "form"), None);
    prop(
        ctx,
        &p,
        "links",
        |ctx, id| {
            let ids = with_doc(ctx, |d| {
                d.descendant_elements(id)
                    .filter(|&e| {
                        matches!(d.local_name(e), Some("a" | "area")) && d.attr(e, "href").is_some()
                    })
                    .collect()
            });
            Ok(array(ctx, ids))
        },
        None,
    );
    prop(
        ctx,
        &p,
        "currentScript",
        |ctx, id| {
            let n = (id == NodeId::ROOT)
                .then(|| crate::host::host(ctx).borrow().current_script)
                .flatten();
            Ok(wrap_opt(ctx, n))
        },
        None,
    );
    prop(
        ctx,
        &p,
        "title",
        |ctx, id| {
            let t = with_doc(ctx, |d| {
                d.find_element_in(id, "title").map(|t| {
                    d.text_content(t)
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                })
            });
            Ok(js_str(t.as_deref().unwrap_or("")))
        },
        Some(|ctx, id, v| {
            let s = to_string(v, ctx)?;
            with_doc_mut(ctx, |d| {
                let t = match d.find_element_in(id, "title") {
                    Some(t) => t,
                    None => {
                        let t = d.create_element("title");
                        if let Some(head) = d.find_element_in(id, "head") {
                            let _ = d.append_child(head, t);
                        }
                        t
                    }
                };
                d.set_text_content(t, &s);
            });
            Ok(())
        }),
    );
    prop(
        ctx,
        &p,
        "readyState",
        |ctx, _| Ok(js_str(host(ctx).borrow().ready_state)),
        None,
    );
    prop(
        ctx,
        &p,
        "URL",
        |ctx, _| Ok(js_str(host(ctx).borrow().location.as_str())),
        None,
    );
    prop(
        ctx,
        &p,
        "documentURI",
        |ctx, _| Ok(js_str(host(ctx).borrow().location.as_str())),
        None,
    );
    prop(ctx, &p, "referrer", |_, _| Ok(js_str("")), None);
    prop(ctx, &p, "characterSet", |_, _| Ok(js_str("UTF-8")), None);
    prop(
        ctx,
        &p,
        "compatMode",
        |ctx, _| {
            let quirks = with_doc(ctx, |d| d.is_quirks());
            Ok(js_str(if quirks { "BackCompat" } else { "CSS1Compat" }))
        },
        None,
    );
    prop(
        ctx,
        &p,
        "visibilityState",
        |_, _| Ok(js_str("visible")),
        None,
    );
    prop(ctx, &p, "hidden", |_, _| Ok(false.into()), None);
    // Cookies are not exposed to scripts yet (the jar lives in the network session).
    prop(
        ctx,
        &p,
        "cookie",
        |_, _| Ok(js_str("")),
        Some(|_, _, _| Ok(())),
    );
    prop(
        ctx,
        &p,
        "defaultView",
        |ctx, _| Ok(ctx.global_object().into()),
        None,
    );
    prop(
        ctx,
        &p,
        "location",
        |ctx, _| ctx.global_object().get(JsString::from("location"), ctx),
        Some(|ctx, _, v| {
            ctx.global_object()
                .set(JsString::from("location"), v.clone(), false, ctx)?;
            Ok(())
        }),
    );
    method(ctx, &p, "createElement", 1, |ctx, document, args| {
        let name = arg_string(args, 0, ctx)?;
        if name.is_empty() || name.contains(|c: char| c.is_whitespace() || c == '<' || c == '>') {
            return Err(syntax_error("InvalidCharacterError: invalid element name"));
        }
        let id = with_doc_mut(ctx, |d| d.create_element(&name));
        if document == NodeId::ROOT {
            custom_elements::upgrade_subtree(ctx, id);
        }
        Ok(wrap(ctx, id))
    });
    // The DOM keeps no namespaces: an element is SVG when it is or sits inside
    // `<svg>` (see `namespace_uri`), so the namespace argument is not stored.
    method(ctx, &p, "createElementNS", 2, |ctx, document, args| {
        let name = arg_string(args, 1, ctx)?;
        let local = name.rsplit(':').next().unwrap_or_default();
        if local.is_empty() || local.contains(|c: char| c.is_whitespace() || c == '<' || c == '>') {
            return Err(syntax_error("InvalidCharacterError: invalid element name"));
        }
        let namespace = arg_string_or_empty(args, 0, ctx)?;
        let id = with_doc_mut(ctx, |d| d.create_element(local));
        let element = wrap(ctx, id);
        if namespace == SVG_NS
            && let Some(o) = element.as_object()
        {
            let interface = svg_interface(&local.to_ascii_lowercase());
            o.set_prototype(Some(protos(ctx).interfaces.named(interface)));
        } else if document == NodeId::ROOT {
            custom_elements::upgrade_subtree(ctx, id);
        }
        Ok(element)
    });
    method(ctx, &p, "importNode", 1, |ctx, _, args| {
        let node = arg_node(ctx, args, 0)?;
        let deep = args.get_or_undefined(1).to_boolean();
        let copy = with_doc_mut(ctx, |d| d.clone_node(node, deep));
        custom_elements::upgrade_subtree(ctx, copy);
        Ok(wrap(ctx, copy))
    });
    method(ctx, &p, "adoptNode", 1, |ctx, _, args| {
        let node = arg_node(ctx, args, 0)?;
        with_doc_mut(ctx, |d| d.detach(node));
        Ok(args.get_or_undefined(0).clone())
    });
    method(ctx, &p, "createTreeWalker", 1, |ctx, _, args| {
        crate::traversal::create_tree_walker(args, ctx)
    });
    method(ctx, &p, "createRange", 0, |ctx, _, _| {
        crate::range::create(ctx)
    });
    method(ctx, &p, "getSelection", 0, |ctx, _, args| {
        crate::range::get_selection(&JsValue::undefined(), args, ctx)
    });
    method(ctx, &p, "createNodeIterator", 1, |ctx, _, args| {
        crate::traversal::create_node_iterator(args, ctx)
    });
    method(ctx, &p, "getElementsByName", 1, |ctx, id, args| {
        let name = arg_string(args, 0, ctx)?;
        let ids = with_doc(ctx, |d| {
            d.descendant_elements(id)
                .filter(|&e| d.attr(e, "name") == Some(name.as_str()))
                .collect()
        });
        Ok(array(ctx, ids))
    });
    prop(
        ctx,
        &p,
        "doctype",
        |ctx, id| {
            let found = with_doc(ctx, |d| {
                let children = &d.node(id).children;
                let doctype = |&c: &NodeId| matches!(d.node(c).kind, NodeKind::Doctype { .. });
                children.iter().copied().find(doctype)
            });
            Ok(wrap_opt(ctx, found))
        },
        None,
    );
    prop(
        ctx,
        &p,
        "scrollingElement",
        |ctx, id| {
            let n = with_doc(ctx, |d| children_elements(d, id).first().copied());
            Ok(wrap_opt(ctx, n))
        },
        None,
    );
    let implementation = implementation(ctx);
    define_value(ctx, &p, "implementation", implementation.into());
    method(ctx, &p, "createTextNode", 1, |ctx, _, args| {
        let s = arg_string(args, 0, ctx)?;
        let id = with_doc_mut(ctx, |d| d.create_text(&s));
        Ok(wrap(ctx, id))
    });
    method(ctx, &p, "createComment", 1, |ctx, _, args| {
        let s = arg_string(args, 0, ctx)?;
        let id = with_doc_mut(ctx, |d| d.create_comment(&s));
        Ok(wrap(ctx, id))
    });
    method(ctx, &p, "createDocumentFragment", 0, |ctx, _, _| {
        let id = with_doc_mut(ctx, |d| d.create_element(FRAGMENT));
        Ok(wrap(ctx, id))
    });
    method(ctx, &p, "createEvent", 1, |ctx, _, args| {
        let interface = arg_string(args, 0, ctx)?;
        events::create_event(ctx, &interface)
    });
    method(ctx, &p, "getElementById", 1, |ctx, id, args| {
        let v = arg_string(args, 0, ctx)?;
        let n = with_doc(ctx, |d| {
            if id == NodeId::ROOT {
                d.element_by_id(&v)
            } else {
                d.descendant_elements(id)
                    .find(|&e| d.attr(e, "id") == Some(v.as_str()))
            }
        });
        Ok(wrap_opt(ctx, n))
    });
    method(ctx, &p, "hasFocus", 0, |_, _, _| Ok(true.into()));
    method(ctx, &p, "write", 1, |ctx, _, _| {
        crate::host::log(ctx, "document.write() is not supported".to_owned());
        Ok(JsValue::undefined())
    });
    p
}

/// `Node.isEqualNode` (DOM §4.4): same kind, name, attributes (in any order),
/// data and equal children.
fn nodes_equal(d: &Document, a: NodeId, b: NodeId) -> bool {
    use sinter_dom::NodeKind;
    let (na, nb) = (d.node(a), d.node(b));
    let same = match (&na.kind, &nb.kind) {
        (NodeKind::Document, NodeKind::Document) => true,
        (NodeKind::Doctype { name: x }, NodeKind::Doctype { name: y }) => x == y,
        (NodeKind::Text(x), NodeKind::Text(y)) | (NodeKind::Comment(x), NodeKind::Comment(y)) => {
            x == y
        }
        (
            NodeKind::Element {
                local_name: x,
                attrs: xa,
            },
            NodeKind::Element {
                local_name: y,
                attrs: ya,
            },
        ) => {
            x == y
                && xa.len() == ya.len()
                && xa.iter().all(|at| {
                    ya.iter()
                        .any(|bt| bt.name == at.name && bt.value == at.value)
                })
        }
        _ => false,
    };
    same && na.children.len() == nb.children.len()
        && na
            .children
            .iter()
            .zip(&nb.children)
            .all(|(&x, &y)| nodes_equal(d, x, y))
}

/// `Node.compareDocumentPosition(other)` bits (DOM §4.4) for `this` = `id`.
fn document_position(d: &Document, id: NodeId, other: NodeId) -> u16 {
    const DISCONNECTED: u16 = 1;
    const PRECEDING: u16 = 2;
    const FOLLOWING: u16 = 4;
    const CONTAINS: u16 = 8;
    const CONTAINED_BY: u16 = 16;
    const IMPLEMENTATION_SPECIFIC: u16 = 32;
    if id == other {
        return 0;
    }
    let chain = |mut n: NodeId| {
        let mut v = vec![n];
        while let Some(p) = d.node(n).parent {
            v.push(p);
            n = p;
        }
        v.reverse();
        v
    };
    let (mine, theirs) = (chain(id), chain(other));
    if mine[0] != theirs[0] {
        let order = if other.raw() < id.raw() {
            PRECEDING
        } else {
            FOLLOWING
        };
        return DISCONNECTED | IMPLEMENTATION_SPECIFIC | order;
    }
    if mine.contains(&other) {
        return CONTAINS | PRECEDING;
    }
    if theirs.contains(&id) {
        return CONTAINED_BY | FOLLOWING;
    }
    // First differing ancestors share a parent: their sibling order decides.
    let i = mine.iter().zip(&theirs).take_while(|(a, b)| a == b).count();
    let parent = mine[i - 1];
    let siblings = &d.node(parent).children;
    let pos = |n: NodeId| siblings.iter().position(|&s| s == n);
    if pos(theirs[i]) < pos(mine[i]) {
        PRECEDING
    } else {
        FOLLOWING
    }
}

const XHTML_NS: &str = "http://www.w3.org/1999/xhtml";
const SVG_NS: &str = "http://www.w3.org/2000/svg";

/// `namespaceURI`: SVG for `<svg>` and elements inside it (outside
/// `<foreignObject>`), XHTML for other elements, `null` for other nodes.
fn namespace_uri(d: &Document, id: NodeId) -> Option<&'static str> {
    d.local_name(id)?;
    Some(if is_svg(d, id) { SVG_NS } else { XHTML_NS })
}
