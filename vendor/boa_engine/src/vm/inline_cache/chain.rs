//! Remembers where a property was found further up the prototype chain, or that it was not found.
//!
//! [`InlineCache`](super::InlineCache) covers an object and its direct prototype, for a few shapes
//! per access. Objects of class hierarchies find most methods further up, and each access then
//! searched every prototype on the way.

use std::cell::Cell;

use crate::{
    JsObject, JsValue,
    object::{
        internal_methods::ORDINARY_INTERNAL_METHODS,
        shape::{Shape, slot::Slot},
    },
    property::PropertyKey,
};

/// Number of entries, a power of two. A new entry replaces the one in its place.
const SIZE: usize = 4096;

thread_local! {
    static EPOCH: Cell<u64> = const { Cell::new(0) };
}

/// Makes all entries invalid. Called when the shape of an object changes that a cached search
/// went through (`PropertyMap::in_chain`).
#[inline]
pub(crate) fn chain_changed() {
    EPOCH.set(EPOCH.get().wrapping_add(1));
}

/// Counts the calls of [`chain_changed`].
#[inline]
pub(super) fn epoch() -> u64 {
    EPOCH.get()
}

/// Where a property is, for all objects of one shape.
#[derive(Debug, Clone)]
pub(crate) enum Holder {
    /// In the object itself. Objects of one shape have it in the same slot, each with its value.
    Own(Slot),
    /// In this object of the prototype chain, which is part of the shape.
    Prototype(JsObject, Slot),
    Missing,
    /// Writing it adds an ordinary property, which gives objects of this shape the shape here.
    /// Only at accesses that write.
    Adds(Shape),
}

#[derive(Debug)]
struct Entry {
    shape: usize,
    site: usize,
    epoch: u64,
    holder: Holder,
}

/// See the module documentation.
///
/// Entries name shapes and access sites by address. Only a collection frees either, so entries
/// from before the last collection are not used.
#[derive(Debug, Default)]
pub(crate) struct ChainCache {
    entries: Vec<Option<Entry>>,
    collections: usize,
}

impl ChainCache {
    fn index(shape: usize, site: usize) -> usize {
        let hash = (shape >> 4 ^ (site >> 3).rotate_left(20)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        hash >> 40 & (SIZE - 1)
    }

    #[inline]
    pub(crate) fn get(&self, shape: usize, site: usize) -> Option<&Holder> {
        let entry = self.entries.get(Self::index(shape, site))?.as_ref()?;
        (entry.shape == shape
            && entry.site == site
            && entry.epoch == EPOCH.get()
            && self.collections == boa_gc::collections())
        .then_some(&entry.holder)
    }

    pub(crate) fn set(&mut self, shape: usize, site: usize, holder: Holder) {
        let collections = boa_gc::collections();
        if self.collections != collections || self.entries.is_empty() {
            self.collections = collections;
            self.entries.clear();
            self.entries.resize_with(SIZE, || None);
        }
        self.entries[Self::index(shape, site)] = Some(Entry {
            shape,
            site,
            epoch: EPOCH.get(),
            holder,
        });
    }
}

/// Whether reading and writing properties of `object` follows the ordinary rules. The shape does
/// not tell: a proxy can have the shape of an empty object.
#[inline]
pub(crate) fn is_ordinary(object: &JsObject) -> bool {
    let methods = object.vtable();
    let ordinary = &ORDINARY_INTERNAL_METHODS;
    std::ptr::fn_addr_eq(methods.__get__, ordinary.__get__)
        && std::ptr::fn_addr_eq(methods.__set__, ordinary.__set__)
        && std::ptr::fn_addr_eq(methods.__get_own_property__, ordinary.__get_own_property__)
        && std::ptr::fn_addr_eq(methods.__get_prototype_of__, ordinary.__get_prototype_of__)
}

/// Whether adding a property to `object` follows the ordinary rules, except that it may not be
/// extensible.
fn adds_ordinarily(object: &JsObject) -> bool {
    is_ordinary(object)
        && std::ptr::fn_addr_eq(
            object.vtable().__define_own_property__,
            ORDINARY_INTERNAL_METHODS.__define_own_property__,
        )
}

/// Adds the property of a [`Holder::Adds`] to an object that has the shape of its entry.
/// Returns whether it did.
#[inline]
pub(crate) fn add(object: &JsObject, shape: &Shape, value: &JsValue) -> bool {
    if !adds_ordinarily(object) {
        return false;
    }
    let mut object = object.borrow_mut();
    let properties = object.properties_mut();
    if properties.non_extensible {
        return false;
    }
    properties.shape_changes();
    properties.shape = shape.clone();
    properties.storage.push(value.clone());
    true
}

/// What to remember after `object`, which had the shape at address `before`, was given `key`.
/// `None` if this was anything else than adding an ordinary property.
pub(crate) fn added(object: &JsObject, before: usize, key: &PropertyKey) -> Option<Holder> {
    if !adds_ordinarily(object) {
        return None;
    }
    let object = object.borrow();
    object
        .shape()
        .as_shared()?
        .adds_ordinary_property(before, key)
        .then(|| Holder::Adds(object.shape().clone()))
}

/// Searches `object` and its prototypes for `key`.
///
/// Returns `None` if the result cannot be cached here: an object on the way has internal methods
/// of its own, or `nearby` is false and the inline cache can hold the result.
pub(crate) fn search(object: &JsObject, key: &PropertyKey, nearby: bool) -> Option<Holder> {
    if matches!(key, PropertyKey::Index(_)) || object.borrow().shape().is_unique() {
        // A unique shape keeps its address when properties are added.
        return None;
    }
    let mut current = object.clone();
    let mut depth = 0;
    loop {
        if !is_ordinary(&current) {
            return None;
        }
        let next = {
            let borrowed = current.borrow();
            if depth > 0 {
                borrowed.properties().in_chain.set(true);
            }
            if let Some(slot) = borrowed.shape().lookup(key) {
                drop(borrowed);
                return match depth {
                    0 => nearby.then_some(Holder::Own(slot)),
                    1 if !nearby => None,
                    _ => Some(Holder::Prototype(current, slot)),
                };
            }
            borrowed.shape().prototype()
        };
        let Some(next) = next else {
            return Some(Holder::Missing);
        };
        current = next;
        depth += 1;
    }
}
