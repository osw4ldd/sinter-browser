//! `TreeWalker`, `NodeIterator` and `NodeFilter` (DOM §6).

use boa_engine::class::{Class, ClassBuilder};
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsObject, JsResult, JsString, JsValue, NativeFunction,
    Trace, js_string,
};
use sinter_dom::{Document, NodeId};

use crate::host::{define_value, node_of, type_error, with_doc, wrap, wrap_opt};

const ACCEPT: u8 = 1;
const REJECT: u8 = 2;
const SKIP: u8 = 3;

/// Root, node types and callback shared by both traversers.
#[derive(Debug, Clone, Trace, Finalize)]
struct Filter {
    #[unsafe_ignore_trace]
    root: NodeId,
    what_to_show: u32,
    callback: JsValue,
}

impl Filter {
    /// `createTreeWalker(root, whatToShow, filter)` arguments.
    fn from_args(args: &[JsValue], ctx: &mut Context) -> JsResult<Self> {
        let root = node_of(ctx, args.get_or_undefined(0))
            .ok_or_else(|| type_error("parameter 1 is not a Node"))?;
        let show = args.get_or_undefined(1);
        let what_to_show = if show.is_undefined() {
            u32::MAX
        } else {
            show.to_u32(ctx)?
        };
        let callback = args.get_or_undefined(2).clone();
        Ok(Filter {
            root,
            what_to_show,
            callback,
        })
    }

    /// Runs the filter on `id` (DOM §6.3 "filter").
    fn check(&self, id: NodeId, ctx: &mut Context) -> JsResult<u8> {
        let ty = with_doc(ctx, |d| crate::dom::node_type(d, id));
        if self.what_to_show & (1 << (ty - 1)) == 0 {
            return Ok(SKIP);
        }
        let Some(filter) = self.callback.as_object() else {
            return Ok(ACCEPT);
        };
        let node = wrap(ctx, id);
        let result = if filter.is_callable() {
            filter.call(&JsValue::undefined(), &[node], ctx)?
        } else {
            let accept = filter.get(js_string!("acceptNode"), ctx)?;
            accept
                .as_callable()
                .ok_or_else(|| type_error("NodeFilter.acceptNode is not a function"))?
                .call(&self.callback, &[node], ctx)?
        };
        Ok(match result.to_u32(ctx)? {
            1 => ACCEPT,
            2 => REJECT,
            _ => SKIP,
        })
    }
}

/// First/next or, backwards, last/previous.
fn child(d: &Document, id: NodeId, forward: bool) -> Option<NodeId> {
    let children = &d.node(id).children;
    if forward {
        children.first().copied()
    } else {
        children.last().copied()
    }
}

fn sibling(d: &Document, id: NodeId, forward: bool) -> Option<NodeId> {
    if forward {
        d.next_sibling(id)
    } else {
        d.previous_sibling(id)
    }
}

fn parent(d: &Document, id: NodeId) -> Option<NodeId> {
    d.node(id).parent
}

/// Next node after `id` in tree order inside `root`, skipping `id`'s children
/// when `descend` is false.
fn following(d: &Document, root: NodeId, id: NodeId, descend: bool) -> Option<NodeId> {
    if descend && let Some(c) = child(d, id, true) {
        return Some(c);
    }
    let mut at = id;
    while at != root {
        if let Some(s) = d.next_sibling(at) {
            return Some(s);
        }
        at = parent(d, at)?;
    }
    None
}

// --- TreeWalker ------------------------------------------------------------------------------

#[derive(Debug, Trace, Finalize, JsData)]
struct TreeWalker {
    filter: Filter,
    #[unsafe_ignore_trace]
    current: NodeId,
}

type Walk = fn(&Filter, NodeId, &mut Context) -> JsResult<Option<NodeId>>;

fn walker(this: &JsValue) -> JsResult<(JsObject, Filter, NodeId)> {
    let illegal = || type_error("Illegal invocation");
    let o = this.as_object().ok_or_else(illegal)?;
    let (filter, current) = {
        let w = o.downcast_ref::<TreeWalker>().ok_or_else(illegal)?;
        (w.filter.clone(), w.current)
    };
    Ok((o, filter, current))
}

fn walk_next(f: &Filter, current: NodeId, ctx: &mut Context) -> JsResult<Option<NodeId>> {
    let (mut node, mut result) = (current, ACCEPT);
    loop {
        let next = with_doc(ctx, |d| following(d, f.root, node, result != REJECT));
        let Some(next) = next else {
            return Ok(None);
        };
        node = next;
        result = f.check(node, ctx)?;
        if result == ACCEPT {
            return Ok(Some(node));
        }
    }
}

fn walk_previous(f: &Filter, current: NodeId, ctx: &mut Context) -> JsResult<Option<NodeId>> {
    let mut node = current;
    while node != f.root {
        while let Some(s) = with_doc(ctx, |d| d.previous_sibling(node)) {
            node = s;
            let mut result = f.check(node, ctx)?;
            while result != REJECT
                && let Some(c) = with_doc(ctx, |d| child(d, node, false))
            {
                node = c;
                result = f.check(node, ctx)?;
            }
            if result == ACCEPT {
                return Ok(Some(node));
            }
        }
        let Some(p) = with_doc(ctx, |d| parent(d, node)) else {
            return Ok(None);
        };
        node = p;
        if f.check(node, ctx)? == ACCEPT {
            return Ok(Some(node));
        }
    }
    Ok(None)
}

fn walk_parent(f: &Filter, current: NodeId, ctx: &mut Context) -> JsResult<Option<NodeId>> {
    let mut node = current;
    while node != f.root {
        let Some(p) = with_doc(ctx, |d| parent(d, node)) else {
            return Ok(None);
        };
        node = p;
        if f.check(node, ctx)? == ACCEPT {
            return Ok(Some(node));
        }
    }
    Ok(None)
}

/// `firstChild` / `lastChild` (DOM §6.2 "traverse children").
fn walk_child(
    f: &Filter,
    current: NodeId,
    forward: bool,
    ctx: &mut Context,
) -> JsResult<Option<NodeId>> {
    let mut next = with_doc(ctx, |d| child(d, current, forward));
    while let Some(node) = next {
        let result = f.check(node, ctx)?;
        if result == ACCEPT {
            return Ok(Some(node));
        }
        next = with_doc(ctx, |d| {
            if result == SKIP
                && let Some(c) = child(d, node, forward)
            {
                return Some(c);
            }
            let mut at = node;
            loop {
                if let Some(s) = sibling(d, at, forward) {
                    return Some(s);
                }
                at = parent(d, at).filter(|&p| p != f.root && p != current)?;
            }
        });
    }
    Ok(None)
}

/// `nextSibling` / `previousSibling` (DOM §6.2 "traverse siblings").
fn walk_sibling(
    f: &Filter,
    current: NodeId,
    forward: bool,
    ctx: &mut Context,
) -> JsResult<Option<NodeId>> {
    let mut node = current;
    while node != f.root {
        let mut next = with_doc(ctx, |d| sibling(d, node, forward));
        while let Some(s) = next {
            node = s;
            let result = f.check(node, ctx)?;
            if result == ACCEPT {
                return Ok(Some(node));
            }
            next = with_doc(ctx, |d| {
                (result != REJECT)
                    .then(|| child(d, node, forward))
                    .flatten()
                    .or_else(|| sibling(d, node, forward))
            });
        }
        let Some(p) = with_doc(ctx, |d| parent(d, node)) else {
            return Ok(None);
        };
        node = p;
        if node == f.root || f.check(node, ctx)? == ACCEPT {
            return Ok(None);
        }
    }
    Ok(None)
}

const WALKS: [(&str, Walk); 7] = [
    ("nextNode", walk_next),
    ("previousNode", walk_previous),
    ("parentNode", walk_parent),
    ("firstChild", |f, n, ctx| walk_child(f, n, true, ctx)),
    ("lastChild", |f, n, ctx| walk_child(f, n, false, ctx)),
    ("nextSibling", |f, n, ctx| walk_sibling(f, n, true, ctx)),
    ("previousSibling", |f, n, ctx| {
        walk_sibling(f, n, false, ctx)
    }),
];

/// Read-only `root`, `whatToShow` and `filter`.
fn filter_accessors(class: &mut ClassBuilder<'_>, of: fn(&JsValue) -> JsResult<Filter>) {
    let realm = class.context().realm().clone();
    let get = |f: fn(Filter, &mut Context) -> JsValue| {
        NativeFunction::from_copy_closure(move |this, _, ctx| Ok(f(of(this)?, ctx)))
            .to_js_function(&realm)
    };
    let root = get(|f, ctx| wrap(ctx, f.root));
    let show = get(|f, _| f.what_to_show.into());
    let filter = get(|f, _| {
        if f.callback.is_undefined() {
            JsValue::null()
        } else {
            f.callback.clone()
        }
    });
    for (name, getter) in [("root", root), ("whatToShow", show), ("filter", filter)] {
        class.accessor(
            JsString::from(name),
            Some(getter),
            None,
            Attribute::CONFIGURABLE,
        );
    }
}

impl Class for TreeWalker {
    const NAME: &'static str = "TreeWalker";

    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(type_error("Illegal constructor"))
    }

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        filter_accessors(class, |this| Ok(walker(this)?.1));
        let realm = class.context().realm().clone();
        let get = NativeFunction::from_fn_ptr(|this, _, ctx| {
            let (_, _, current) = walker(this)?;
            Ok(wrap(ctx, current))
        })
        .to_js_function(&realm);
        let set = NativeFunction::from_fn_ptr(|this, args, ctx| {
            let (o, _, _) = walker(this)?;
            let id = node_of(ctx, args.get_or_undefined(0))
                .ok_or_else(|| type_error("currentNode must be a Node"))?;
            if let Some(mut w) = o.downcast_mut::<TreeWalker>() {
                w.current = id;
            }
            Ok(JsValue::undefined())
        })
        .to_js_function(&realm);
        class.accessor(
            js_string!("currentNode"),
            Some(get),
            Some(set),
            Attribute::CONFIGURABLE,
        );
        for (name, walk) in WALKS {
            class.method(
                JsString::from(name),
                0,
                NativeFunction::from_copy_closure(move |this, _, ctx| {
                    let (o, filter, current) = walker(this)?;
                    let found = walk(&filter, current, ctx)?;
                    if let (Some(id), Some(mut w)) = (found, o.downcast_mut::<TreeWalker>()) {
                        w.current = id;
                    }
                    Ok(wrap_opt(ctx, found))
                }),
            );
        }
        Ok(())
    }
}

pub(crate) fn create_tree_walker(args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let filter = Filter::from_args(args, ctx)?;
    let current = filter.root;
    Ok(TreeWalker::from_data(TreeWalker { filter, current }, ctx)?.into())
}

// --- NodeIterator ----------------------------------------------------------------------------

/// The reference node is not adjusted when nodes are removed (DOM §6.1
/// "pre-removing steps").
#[derive(Debug, Trace, Finalize, JsData)]
struct NodeIterator {
    filter: Filter,
    #[unsafe_ignore_trace]
    reference: NodeId,
    before: bool,
}

fn iterator(this: &JsValue) -> JsResult<(JsObject, Filter, NodeId, bool)> {
    let illegal = || type_error("Illegal invocation");
    let o = this.as_object().ok_or_else(illegal)?;
    let (filter, reference, before) = {
        let i = o.downcast_ref::<NodeIterator>().ok_or_else(illegal)?;
        (i.filter.clone(), i.reference, i.before)
    };
    Ok((o, filter, reference, before))
}

fn iterate(this: &JsValue, forward: bool, ctx: &mut Context) -> JsResult<JsValue> {
    let (o, f, mut node, mut before) = iterator(this)?;
    loop {
        if before == forward {
            // The reference node itself comes next.
            before = !forward;
        } else {
            let next = with_doc(ctx, |d| {
                if forward {
                    return following(d, f.root, node, true);
                }
                if node == f.root {
                    return None;
                }
                let Some(mut at) = d.previous_sibling(node) else {
                    return parent(d, node);
                };
                while let Some(c) = child(d, at, false) {
                    at = c;
                }
                Some(at)
            });
            let Some(next) = next else {
                return Ok(JsValue::null());
            };
            node = next;
        }
        if f.check(node, ctx)? == ACCEPT {
            break;
        }
    }
    if let Some(mut i) = o.downcast_mut::<NodeIterator>() {
        i.reference = node;
        i.before = before;
    }
    Ok(wrap(ctx, node))
}

impl Class for NodeIterator {
    const NAME: &'static str = "NodeIterator";

    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(type_error("Illegal constructor"))
    }

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        filter_accessors(class, |this| Ok(iterator(this)?.1));
        let realm = class.context().realm().clone();
        let reference = NativeFunction::from_fn_ptr(|this, _, ctx| {
            let (_, _, node, _) = iterator(this)?;
            Ok(wrap(ctx, node))
        })
        .to_js_function(&realm);
        let before = NativeFunction::from_fn_ptr(|this, _, _| Ok(iterator(this)?.3.into()))
            .to_js_function(&realm);
        for (name, getter) in [
            ("referenceNode", reference),
            ("pointerBeforeReferenceNode", before),
        ] {
            class.accessor(
                JsString::from(name),
                Some(getter),
                None,
                Attribute::CONFIGURABLE,
            );
        }
        class.method(
            js_string!("nextNode"),
            0,
            NativeFunction::from_fn_ptr(|this, _, ctx| iterate(this, true, ctx)),
        );
        class.method(
            js_string!("previousNode"),
            0,
            NativeFunction::from_fn_ptr(|this, _, ctx| iterate(this, false, ctx)),
        );
        class.method(
            js_string!("detach"),
            0,
            NativeFunction::from_fn_ptr(|_, _, _| Ok(JsValue::undefined())),
        );
        Ok(())
    }
}

pub(crate) fn create_node_iterator(args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let filter = Filter::from_args(args, ctx)?;
    let reference = filter.root;
    let data = NodeIterator {
        filter,
        reference,
        before: true,
    };
    Ok(NodeIterator::from_data(data, ctx)?.into())
}

pub(crate) fn install(ctx: &mut Context) -> JsResult<()> {
    ctx.register_global_class::<TreeWalker>()?;
    ctx.register_global_class::<NodeIterator>()?;
    let filter = JsObject::with_object_proto(ctx.intrinsics());
    for (name, value) in [
        ("FILTER_ACCEPT", u32::from(ACCEPT)),
        ("FILTER_REJECT", u32::from(REJECT)),
        ("FILTER_SKIP", u32::from(SKIP)),
        ("SHOW_ALL", u32::MAX),
        ("SHOW_ELEMENT", 0x1),
        ("SHOW_ATTRIBUTE", 0x2),
        ("SHOW_TEXT", 0x4),
        ("SHOW_CDATA_SECTION", 0x8),
        ("SHOW_PROCESSING_INSTRUCTION", 0x40),
        ("SHOW_COMMENT", 0x80),
        ("SHOW_DOCUMENT", 0x100),
        ("SHOW_DOCUMENT_TYPE", 0x200),
        ("SHOW_DOCUMENT_FRAGMENT", 0x400),
    ] {
        define_value(ctx, &filter, name, value.into());
    }
    ctx.global_object()
        .set(js_string!("NodeFilter"), filter, false, ctx)?;
    Ok(())
}
