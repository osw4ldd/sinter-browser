//! Web platform APIs written in JavaScript on top of a few native helpers
//! (`prelude.js`): `AbortController`,
//! `structuredClone`, `dataset`, event subclasses, `Headers`/`Request`/
//! `Response`, `FormData`, observers and `customElements`. Being ported to
//! Rust ([`crate::webapi`]) piece by piece.
//!
//! The helpers are handed to the prelude as one object and are not left on
//! the global object.

use boa_engine::{Context, JsObject, JsValue, Source};

use crate::host::report;

const PRELUDE: &str = include_str!("prelude.js");

/// Native helpers the prelude may use (none are needed at the moment).
fn helpers(_: &mut Context) -> JsObject {
    JsObject::with_null_proto()
}

/// Runs the prelude with the native helpers.
pub(crate) fn install(ctx: &mut Context) {
    let helpers = helpers(ctx);
    let result = ctx
        .eval(Source::from_bytes(PRELUDE.as_bytes()))
        .and_then(|f| {
            f.as_callable()
                .ok_or_else(|| {
                    boa_engine::JsNativeError::typ()
                        .with_message("prelude")
                        .into()
                })
                .and_then(|f| f.call(&JsValue::undefined(), &[helpers.into()], ctx))
        });
    if let Err(e) = result {
        report(ctx, &e);
    }
}
