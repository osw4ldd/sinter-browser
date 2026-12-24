//! Typed parts of formatted text, for the `formatToParts` methods.

use std::fmt::{self, Write};

use writeable::{Part, PartsWrite, Writeable};

use crate::{
    Context, JsExpect, JsResult, JsValue,
    builtins::{Array, OrdinaryObject},
    js_string,
};

/// A piece of formatted text and its ECMA-402 type.
pub(super) type TypedPart = (&'static str, String);

/// Collects what ICU4X writes, keeping the innermost annotation of one category.
struct Recorder {
    category: &'static str,
    stack: Vec<&'static str>,
    parts: Vec<TypedPart>,
}

impl Write for Recorder {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let kind = self.stack.last().copied().unwrap_or("literal");
        push(&mut self.parts, kind, s);
        Ok(())
    }
}

impl PartsWrite for Recorder {
    type SubPartsWrite = Self;

    fn with_part(
        &mut self,
        part: Part,
        mut f: impl FnMut(&mut Self::SubPartsWrite) -> fmt::Result,
    ) -> fmt::Result {
        let wanted = part.category == self.category;
        if wanted {
            self.stack.push(part.value);
        }
        let result = f(self);
        if wanted {
            self.stack.pop();
        }
        result
    }
}

/// Appends text, joining it with a preceding part of the same type.
pub(super) fn push(parts: &mut Vec<TypedPart>, kind: &'static str, text: &str) {
    match parts.last_mut() {
        _ if text.is_empty() => {}
        Some((last, value)) if *last == kind => value.push_str(text),
        _ => parts.push((kind, text.to_owned())),
    }
}

/// The parts of `value` that carry annotations of `category`; other text is a literal.
pub(super) fn record(value: &impl Writeable, category: &'static str) -> Vec<TypedPart> {
    let mut recorder = Recorder {
        category,
        stack: Vec::new(),
        parts: Vec::new(),
    };
    // Writing into a `Vec` cannot fail.
    let _ = value.write_to_parts(&mut recorder);
    recorder.parts
}

/// The whole text of the parts.
pub(super) fn join(parts: &[TypedPart]) -> String {
    parts.iter().map(|(_, value)| value.as_str()).collect()
}

/// Creates the array of `{ type, value }` objects, with `unit` on the parts that have one.
pub(super) fn to_array(
    parts: Vec<(TypedPart, Option<&'static str>)>,
    context: &mut Context,
) -> JsResult<JsValue> {
    let result = Array::array_create(0, None, context)
        .js_expect("creating an empty array with default proto must not fail")?;
    for (n, ((kind, value), unit)) in parts.into_iter().enumerate() {
        let o = context
            .intrinsics()
            .templates()
            .ordinary_object()
            .create(OrdinaryObject, vec![]);
        o.create_data_property_or_throw(js_string!("type"), js_string!(kind), context)?;
        o.create_data_property_or_throw(js_string!("value"), js_string!(value), context)?;
        if let Some(unit) = unit {
            o.create_data_property_or_throw(js_string!("unit"), js_string!(unit), context)?;
        }
        result.create_data_property_or_throw(n, o, context)?;
    }
    Ok(result.into())
}
