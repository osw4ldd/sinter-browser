//! `<script>` elements inserted by scripts (HTML "prepare the script element")
//! and `document.currentScript`.
//!
//! Parser-created scripts run through [`crate::Realm::run_page_scripts`]; this
//! module runs the classic scripts a page adds later: inline ones at once,
//! external ones when the embedder has fetched them (see [`crate::Realm::finish_fetch`]),
//! followed by a `load` or `error` event. Inserted module scripts do not run yet.

use boa_engine::{Context, Source};
use sinter_dom::NodeId;

use crate::events::{self, Target};
use crate::host::{Pending, host, report, with_doc};
use crate::{Credentials, FetchMode, FetchRequest};

/// Whether a `type` attribute names a classic script (HTML "JavaScript MIME type essence").
pub(crate) fn is_classic_type(ty: Option<&str>) -> bool {
    let Some(ty) = ty else { return true };
    let ty = ty.trim().to_ascii_lowercase();
    ty.is_empty()
        || matches!(
            ty.as_str(),
            "text/javascript"
                | "application/javascript"
                | "application/x-javascript"
                | "application/ecmascript"
                | "text/ecmascript"
                | "text/jscript"
                | "text/livescript"
        )
}

/// Prepares scripts that just became connected, in insertion order.
pub(crate) fn prepare_inserted(ctx: &mut Context, ids: Vec<NodeId>) {
    for id in ids {
        prepare(ctx, id);
    }
}

fn prepare(ctx: &mut Context, id: NodeId) {
    let (classic, nomodule, src, text) = with_doc(ctx, |d| {
        (
            is_classic_type(d.attr(id, "type")),
            d.attr(id, "nomodule").is_some(),
            d.attr(id, "src").map(str::to_owned),
            d.text_content(id),
        )
    });
    if !classic || nomodule {
        return;
    }
    let Some(src) = src else {
        run(ctx, id, &text, None);
        return;
    };
    let h = host(ctx);
    let mut h = h.borrow_mut();
    // An unparsable URL is passed on as is; the embedder fails it and `error` fires.
    let url = h
        .location
        .join(src.trim())
        .map_or_else(|_| src.clone(), |u| u.to_string());
    let origin = h.location.origin().ascii_serialization();
    h.next_fetch += 1;
    let fetch = h.next_fetch;
    h.fetches.push(FetchRequest {
        id: fetch,
        url: url.clone(),
        method: "GET".to_owned(),
        body: None,
        headers: Vec::new(),
        origin,
        mode: FetchMode::NoCors,
        credentials: Credentials::Include,
        script: true,
    });
    h.pending_fetches.insert(fetch, Pending::Script(id, url));
}

/// Runs classic script `source` for element `id`, with `document.currentScript`
/// set; `url` names it in error stacks.
pub(crate) fn run(ctx: &mut Context, id: NodeId, source: &str, url: Option<&str>) {
    let prev = host(ctx).borrow_mut().current_script.replace(id);
    let mut src = Source::from_bytes(source.as_bytes());
    if let Some(url) = url {
        src = src.with_path(std::path::Path::new(url));
    }
    if let Err(e) = crate::profile::script(ctx, |ctx| ctx.eval(src)) {
        report(ctx, &e);
    }
    host(ctx).borrow_mut().current_script = prev;
}

/// Fires `load` or `error` at a script element.
pub(crate) fn fire(ctx: &mut Context, id: NodeId, ty: &str) {
    let ev = events::make_event(ctx, ty, false, false, true);
    if let Err(e) = events::dispatch(ctx, Target::Node(id), &ev) {
        report(ctx, &e);
    }
}
