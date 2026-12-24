//! This module implements the `ForInIterator` object.
//!
//! More information:
//!  - [ECMAScript reference][spec]
//!
//! [spec]: https://tc39.es/ecma262/#sec-for-in-iterator-objects

use crate::{
    Context, JsData, JsResult, JsString, JsValue, NativeFunction,
    builtins::iterable::create_iter_result_object,
    error::JsNativeError,
    js_string,
    object::{FunctionObjectBuilder, JsObject, internal_methods::InternalMethodPropertyContext},
    property::PropertyKey,
    vm::inline_cache::chain::is_ordinary,
};
use boa_gc::{Finalize, Trace};
use rustc_hash::FxHashSet;
use std::collections::VecDeque;

/// The `ForInIterator` object represents an iteration over some specific object.
/// It implements the iterator protocol.
///
/// More information:
///  - [ECMAScript reference][spec]
///
/// [spec]: https://tc39.es/ecma262/#sec-for-in-iterator-objects
#[derive(Debug, Clone, Finalize, Trace, JsData)]
pub(crate) struct ForInIterator {
    object: JsValue,
    visited_keys: FxHashSet<JsString>,
    /// Keys that are visited but not in `visited_keys` yet. Most loops end without a search for
    /// one, as prototypes seldom have enumerable properties.
    unsorted_keys: Vec<JsString>,
    remaining_keys: VecDeque<JsString>,
    object_was_visited: bool,
    /// Whether `object` is a prototype of the object the loop is over.
    in_prototypes: bool,
}

impl ForInIterator {
    fn new(object: JsValue) -> Self {
        Self {
            object,
            visited_keys: FxHashSet::default(),
            unsorted_keys: Vec::new(),
            remaining_keys: VecDeque::default(),
            object_was_visited: false,
            in_prototypes: false,
        }
    }

    fn was_visited(&mut self, key: &JsString) -> bool {
        self.visited_keys.extend(self.unsorted_keys.drain(..));
        self.visited_keys.contains(key)
    }

    /// `CreateForInIterator( object )`
    ///
    /// Creates a new iterator over the given object.
    ///
    /// Returns the iterator object and its `next` method as a pair,
    /// avoiding the need to look up `next` through the prototype chain.
    ///
    /// More information:
    ///  - [ECMA reference][spec]
    ///
    /// [spec]: https://tc39.es/ecma262/#sec-createforiniterator
    pub(crate) fn create_for_in_iterator(
        object: JsValue,
        context: &Context,
    ) -> (JsObject, JsValue) {
        let iterator = JsObject::from_proto_and_data_with_shared_shape(
            context.root_shape(),
            context.intrinsics().constructors().iterator().prototype(),
            Self::new(object),
        )
        .upcast();

        let next_method =
            FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(Self::next))
                .name(js_string!("next"))
                .length(0)
                .build();

        (iterator, next_method.into())
    }

    /// %ForInIteratorPrototype%.next( )
    ///
    /// Gets the next result in the object.
    ///
    /// More information:
    ///  - [ECMA reference][spec]
    ///
    /// [spec]: https://tc39.es/ecma262/#sec-%foriniteratorprototype%.next
    pub(crate) fn next(this: &JsValue, _: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
        let object = this.as_object();
        let mut iterator = object
            .as_ref()
            .and_then(|o| o.downcast_mut::<Self>())
            .ok_or_else(|| JsNativeError::typ().with_message("`this` is not a ForInIterator"))?;
        let mut object = iterator.object.to_object(context)?;
        loop {
            if !iterator.object_was_visited {
                let keys = object
                    .__own_property_keys__(&mut InternalMethodPropertyContext::new(context))?;
                for k in keys {
                    match k {
                        PropertyKey::String(ref k) => {
                            iterator.remaining_keys.push_back(k.clone());
                        }
                        PropertyKey::Index(i) => {
                            iterator.remaining_keys.push_back(i.get().into());
                        }
                        PropertyKey::Symbol(_) => {}
                    }
                }
                iterator.object_was_visited = true;
            }
            // The keys of one object differ. Those of a prototype are only searched for among the
            // visited ones if they would be returned, unless asking for the property can be noticed.
            let unnoticed = is_ordinary(&object);
            while let Some(r) = iterator.remaining_keys.pop_front() {
                let in_prototypes = iterator.in_prototypes;
                if in_prototypes && !unnoticed && iterator.was_visited(&r) {
                    continue;
                }
                let Some(desc) = object.__get_own_property__(
                    &PropertyKey::from(r.clone()),
                    &mut InternalMethodPropertyContext::new(context),
                )?
                else {
                    continue;
                };
                let enumerable = desc.expect_enumerable();
                if in_prototypes && unnoticed && enumerable && iterator.was_visited(&r) {
                    continue;
                }
                iterator.unsorted_keys.push(r.clone());
                if enumerable {
                    return Ok(create_iter_result_object(JsValue::new(r), false, context));
                }
            }
            let proto = object.prototype().clone();
            match proto {
                Some(o) => {
                    object = o;
                }
                _ => {
                    return Ok(create_iter_result_object(
                        JsValue::undefined(),
                        true,
                        context,
                    ));
                }
            }
            iterator.object = JsValue::new(object.clone());
            iterator.object_was_visited = false;
            iterator.in_prototypes = true;
        }
    }
}
