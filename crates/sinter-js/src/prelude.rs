//! Web platform APIs written in JavaScript on top of a few native helpers
//! (`prelude.js`): `URL`, `URLSearchParams`, `AbortController`,
//! `structuredClone`, `dataset`, event subclasses, `Headers`/`Request`/
//! `Response`, `FormData`, observers and `customElements`. Being ported to
//! Rust ([`crate::webapi`]) piece by piece.
//!
//! The helpers are handed to the prelude as one object and are not left on
//! the global object. Parsing URLs and producing random bytes stay in Rust:
//! the `url` crate implements the WHATWG URL standard, and `crypto` must use
//! the operating system's generator, never `Math.random`.

use boa_engine::object::builtins::JsArray;
use boa_engine::{Context, JsObject, JsResult, JsValue, NativeFunction, Source};

use crate::host::{arg_string, define_fn, js_str, report};

const PRELUDE: &str = include_str!("prelude.js");
/// Largest `crypto.getRandomValues` request (the Web Crypto quota).
const MAX_RANDOM: usize = 65_536;

fn parse_url(args: &[JsValue], ctx: &mut Context) -> Option<url::Url> {
    let href = arg_string(args, 0, ctx).ok()?;
    match args.get(1).filter(|b| !b.is_undefined()) {
        Some(b) => {
            let base = url::Url::parse(&b.to_string(ctx).ok()?.to_std_string_escaped()).ok()?;
            base.join(&href).ok()
        }
        None => url::Url::parse(&href).ok(),
    }
}

/// The parts a `URL` object exposes, or `null` when parsing fails.
fn url_parts(u: &url::Url, ctx: &mut Context) -> JsResult<JsValue> {
    let o = JsObject::with_null_proto();
    let host = match (u.host_str(), u.port()) {
        (Some(h), Some(p)) => format!("{h}:{p}"),
        (Some(h), None) => h.to_owned(),
        _ => String::new(),
    };
    let origin = u.origin();
    let parts = [
        ("href", u.as_str().to_owned()),
        ("protocol", format!("{}:", u.scheme())),
        ("username", u.username().to_owned()),
        ("password", u.password().unwrap_or("").to_owned()),
        ("host", host),
        ("hostname", u.host_str().unwrap_or("").to_owned()),
        ("port", u.port().map(|p| p.to_string()).unwrap_or_default()),
        ("pathname", u.path().to_owned()),
        (
            "search",
            u.query()
                .filter(|q| !q.is_empty())
                .map(|q| format!("?{q}"))
                .unwrap_or_default(),
        ),
        (
            "hash",
            u.fragment()
                .filter(|f| !f.is_empty())
                .map(|f| format!("#{f}"))
                .unwrap_or_default(),
        ),
        ("origin", origin.ascii_serialization()),
    ];
    for (k, v) in parts {
        o.set(boa_engine::JsString::from(k), js_str(&v), false, ctx)?;
    }
    Ok(o.into())
}

fn helpers(ctx: &mut Context) -> JsObject {
    let o = JsObject::with_null_proto();
    define_fn(
        ctx,
        &o,
        "urlParse",
        2,
        NativeFunction::from_fn_ptr(|_, args, ctx| match parse_url(args, ctx) {
            Some(u) => url_parts(&u, ctx),
            None => Ok(JsValue::null()),
        }),
    );
    // urlSet(href, part, value): the href after a setter, or null if it fails.
    define_fn(
        ctx,
        &o,
        "urlSet",
        3,
        NativeFunction::from_fn_ptr(|_, args, ctx| {
            let Ok(mut u) = url::Url::parse(&arg_string(args, 0, ctx)?) else {
                return Ok(JsValue::null());
            };
            let part = arg_string(args, 1, ctx)?;
            let v = arg_string(args, 2, ctx)?;
            let ok = match part.as_str() {
                "protocol" => u.set_scheme(v.trim_end_matches(':')).is_ok(),
                "username" => u.set_username(&v).is_ok(),
                "password" => u.set_password(Some(&v)).is_ok(),
                "host" => match v.rsplit_once(':') {
                    Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) && !p.is_empty() => {
                        u.set_host(Some(h)).is_ok() && u.set_port(p.parse().ok()).is_ok()
                    }
                    _ => u.set_host(Some(&v)).is_ok(),
                },
                "hostname" => u.set_host(Some(&v)).is_ok(),
                "port" => u
                    .set_port(if v.is_empty() { None } else { v.parse().ok() })
                    .is_ok(),
                "pathname" => {
                    u.set_path(&v);
                    true
                }
                "search" => {
                    let q = v.strip_prefix('?').unwrap_or(&v);
                    u.set_query((!q.is_empty()).then_some(q));
                    true
                }
                "hash" => {
                    let f = v.strip_prefix('#').unwrap_or(&v);
                    u.set_fragment((!f.is_empty()).then_some(f));
                    true
                }
                _ => false,
            };
            Ok(if ok {
                js_str(u.as_str())
            } else {
                JsValue::null()
            })
        }),
    );
    define_fn(
        ctx,
        &o,
        "randomBytes",
        1,
        NativeFunction::from_fn_ptr(|_, args, ctx| {
            let n = args
                .first()
                .map_or(Ok(0.0), |v| v.to_number(ctx))?
                .clamp(0.0, MAX_RANDOM as f64) as usize;
            let mut buf = vec![0u8; n];
            getrandom::fill(&mut buf).map_err(|e| {
                boa_engine::JsNativeError::error()
                    .with_message(format!("no secure random source: {e}"))
            })?;
            let arr = JsArray::new(ctx)?;
            for b in buf {
                arr.push(JsValue::from(b), ctx)?;
            }
            Ok(arr.into())
        }),
    );
    o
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
