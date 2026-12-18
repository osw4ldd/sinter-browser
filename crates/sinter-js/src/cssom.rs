//! A minimal CSSOM: `HTMLStyleElement.sheet`, `document.styleSheets` and
//! `CSSStyleSheet` with `cssRules`, `insertRule` and `deleteRule`.
//!
//! Rules inserted by scripts (CSS-in-JS libraries such as styled-components and
//! emotion) are written back into the `<style>` element's text after the text it
//! had when the sheet was first asked for, so the style engine sees them.

use boa_engine::class::{Class, ClassBuilder};
use boa_engine::object::builtins::JsArray;
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsObject, JsResult, JsValue, NativeFunction, Trace,
    js_string,
};
use sinter_dom::NodeId;

use crate::host::{host, js_str, type_error, with_doc, with_doc_mut, wrap};

#[derive(Debug, Trace, Finalize, JsData)]
pub(crate) struct CssStyleSheet {
    #[unsafe_ignore_trace]
    node: NodeId,
    /// The element's text when the sheet was created.
    #[unsafe_ignore_trace]
    base: String,
    #[unsafe_ignore_trace]
    rules: Vec<String>,
}

fn sheet_of(this: &JsValue) -> JsResult<JsObject> {
    this.as_object()
        .filter(|o| o.downcast_ref::<CssStyleSheet>().is_some())
        .ok_or_else(|| type_error("Illegal invocation"))
}

/// Writes the sheet's rules back into its `<style>` element.
fn sync(ctx: &mut Context, sheet: &JsObject) {
    let (node, text) = {
        let s = sheet.downcast_ref::<CssStyleSheet>().expect("checked");
        let mut text = s.base.clone();
        for r in &s.rules {
            text.push('\n');
            text.push_str(r);
        }
        (s.node, text)
    };
    with_doc_mut(ctx, |d| d.set_text_content(node, &text));
}

impl Class for CssStyleSheet {
    const NAME: &'static str = "CSSStyleSheet";

    fn data_constructor(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<Self> {
        Err(type_error("Illegal constructor"))
    }

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        let realm = class.context().realm().clone();
        let rules = NativeFunction::from_fn_ptr(|this, _, ctx| {
            let sheet = sheet_of(this)?;
            let list: Vec<String> = sheet
                .downcast_ref::<CssStyleSheet>()
                .map(|s| s.rules.clone())
                .unwrap_or_default();
            let out = JsArray::new(ctx)?;
            for r in list {
                let o = JsObject::with_object_proto(ctx.intrinsics());
                o.set(js_string!("cssText"), js_str(&r), false, ctx)?;
                out.push(o, ctx)?;
            }
            Ok(out.into())
        })
        .to_js_function(&realm);
        class.accessor(
            js_string!("cssRules"),
            Some(rules.clone()),
            None,
            Attribute::CONFIGURABLE,
        );
        class.accessor(
            js_string!("rules"),
            Some(rules),
            None,
            Attribute::CONFIGURABLE,
        );
        let owner = NativeFunction::from_fn_ptr(|this, _, ctx| {
            let sheet = sheet_of(this)?;
            let node = sheet.downcast_ref::<CssStyleSheet>().map(|s| s.node);
            Ok(node.map_or(JsValue::null(), |n| wrap(ctx, n)))
        })
        .to_js_function(&realm);
        class.accessor(
            js_string!("ownerNode"),
            Some(owner),
            None,
            Attribute::CONFIGURABLE,
        );
        class.method(
            js_string!("insertRule"),
            1,
            NativeFunction::from_fn_ptr(|this, args, ctx| {
                let sheet = sheet_of(this)?;
                let rule = args
                    .get_or_undefined(0)
                    .to_string(ctx)?
                    .to_std_string_lossy();
                let index = match args.get(1) {
                    Some(v) if !v.is_undefined() => v.to_u32(ctx)? as usize,
                    _ => 0,
                };
                {
                    let mut s = sheet.downcast_mut::<CssStyleSheet>().expect("checked");
                    if index > s.rules.len() {
                        return Err(crate::webapi::dom_exception(
                            ctx,
                            "insertRule: index is out of range",
                            "IndexSizeError",
                        ));
                    }
                    s.rules.insert(index, rule);
                }
                sync(ctx, &sheet);
                Ok((index as u32).into())
            }),
        );
        class.method(
            js_string!("deleteRule"),
            1,
            NativeFunction::from_fn_ptr(|this, args, ctx| {
                let sheet = sheet_of(this)?;
                let index = args.get_or_undefined(0).to_u32(ctx)? as usize;
                let ok = {
                    let mut s = sheet.downcast_mut::<CssStyleSheet>().expect("checked");
                    (index < s.rules.len())
                        .then(|| s.rules.remove(index))
                        .is_some()
                };
                if !ok {
                    return Err(crate::webapi::dom_exception(
                        ctx,
                        "deleteRule: index is out of range",
                        "IndexSizeError",
                    ));
                }
                sync(ctx, &sheet);
                Ok(JsValue::undefined())
            }),
        );
        Ok(())
    }
}

/// The sheet of `<style>` element `id` (one object per element), `null` for others.
pub(crate) fn sheet(ctx: &mut Context, id: NodeId) -> JsResult<JsValue> {
    let is_style = with_doc(ctx, |d| d.local_name(id) == Some("style"));
    if !is_style {
        return Ok(JsValue::null());
    }
    if let Some(s) = host(ctx).borrow().sheets.get(&id) {
        return Ok(s.clone().into());
    }
    let base = with_doc(ctx, |d| d.text_content(id));
    let s = CssStyleSheet::from_data(
        CssStyleSheet {
            node: id,
            base,
            rules: Vec::new(),
        },
        ctx,
    )?;
    host(ctx).borrow_mut().sheets.insert(id, s.clone());
    Ok(s.into())
}

/// `document.styleSheets`: the sheets of the page's `<style>` elements, in tree order.
pub(crate) fn style_sheets(ctx: &mut Context) -> JsResult<JsValue> {
    let ids: Vec<NodeId> = with_doc(ctx, |d| {
        d.descendant_elements(NodeId::ROOT)
            .filter(|&n| d.local_name(n) == Some("style"))
            .collect()
    });
    let out = JsArray::new(ctx)?;
    for id in ids {
        let s = sheet(ctx, id)?;
        out.push(s, ctx)?;
    }
    Ok(out.into())
}

pub(crate) fn install(ctx: &mut Context) -> JsResult<()> {
    ctx.register_global_class::<CssStyleSheet>()
}
