//! `URL` and `URLSearchParams` (WHATWG URL Standard) on the `url` crate.

use boa_engine::class::{Class, ClassBuilder};
use boa_engine::object::builtins::{JsArray, JsFunction};
use boa_engine::property::{Attribute, PropertyKey};
use boa_engine::{
    Context, Finalize, JsData, JsObject, JsResult, JsString, JsSymbol, JsValue, NativeFunction,
    Trace, js_string,
};

use crate::host::{js_str, type_error};

fn usv(v: &JsValue, ctx: &mut Context) -> JsResult<String> {
    Ok(v.to_string(ctx)?.to_std_string_lossy())
}

fn arg(args: &[JsValue], i: usize) -> JsValue {
    args.get(i).cloned().unwrap_or_default()
}

/// `application/x-www-form-urlencoded` serialization of `pairs`.
fn serialize(pairs: &[(String, String)]) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .finish()
}

fn parse_query(q: &str) -> Vec<(String, String)> {
    url::form_urlencoded::parse(q.strip_prefix('?').unwrap_or(q).as_bytes())
        .into_owned()
        .collect()
}

/// `fn(this-data, args, ctx)` as a method on a native class `T`.
fn with<T: Class, R>(this: &JsValue, f: impl FnOnce(&mut T) -> R) -> JsResult<R> {
    let o = this
        .as_object()
        .ok_or_else(|| type_error("Illegal invocation"))?;
    let mut d = o
        .downcast_mut::<T>()
        .ok_or_else(|| type_error("Illegal invocation"))?;
    Ok(f(&mut d))
}

fn getter(realm: &boa_engine::realm::Realm, f: NativeFunction) -> Option<JsFunction> {
    Some(f.to_js_function(realm))
}

/// An array iterator over `items` (`[k, v]` pairs or single values).
fn iterate(items: Vec<JsValue>, ctx: &mut Context) -> JsResult<JsValue> {
    JsArray::from_iter(items, ctx).values(ctx)
}

// --- URLSearchParams -----------------------------------------------------------

#[derive(Debug, Trace, Finalize, JsData)]
pub(crate) struct UrlSearchParams {
    #[unsafe_ignore_trace]
    pub(crate) list: Vec<(String, String)>,
    /// The `URL` whose query these are; kept in sync both ways.
    url: Option<JsObject>,
}

impl UrlSearchParams {
    /// Writes the list back into the owning URL's query.
    fn changed(this: &JsValue) -> JsResult<()> {
        let (query, url) =
            with::<UrlSearchParams, _>(this, |p| (serialize(&p.list), p.url.clone()))?;
        if let Some(url) = url
            && let Some(mut u) = url.downcast_mut::<Url>()
        {
            u.url
                .set_query((!query.is_empty()).then_some(query.as_str()));
        }
        Ok(())
    }

    pub(crate) fn pairs_from(init: &JsValue, ctx: &mut Context) -> JsResult<Vec<(String, String)>> {
        let Some(obj) = init.as_object() else {
            return Ok(if init.is_undefined() || init.is_null() {
                Vec::new()
            } else {
                parse_query(&usv(init, ctx)?)
            });
        };
        if let Some(p) = obj.downcast_ref::<UrlSearchParams>() {
            return Ok(p.list.clone());
        }
        let iter = obj.get(JsSymbol::iterator(), ctx)?;
        if iter.is_callable() {
            // A sequence of pairs: go through `Array.from` for the iteration protocol.
            let array_from = |v: &JsValue, ctx: &mut Context| -> JsResult<Vec<JsValue>> {
                let array = ctx.global_object().get(js_string!("Array"), ctx)?;
                let from = array
                    .as_object()
                    .ok_or_else(|| type_error("Array"))?
                    .get(js_string!("from"), ctx)?;
                let out = from
                    .as_callable()
                    .ok_or_else(|| type_error("Array.from"))?
                    .call(&array, std::slice::from_ref(v), ctx)?;
                let arr =
                    JsArray::from_object(out.as_object().ok_or_else(|| type_error("Array.from"))?)?;
                let len = arr.length(ctx)?;
                (0..len).map(|i| arr.get(i, ctx)).collect()
            };
            let mut out = Vec::new();
            for pair in array_from(init, ctx)? {
                let p = array_from(&pair, ctx)?;
                if p.len() != 2 {
                    return Err(type_error(
                        "Failed to construct 'URLSearchParams': each pair needs exactly two items",
                    ));
                }
                out.push((usv(&p[0], ctx)?, usv(&p[1], ctx)?));
            }
            return Ok(out);
        }
        // A record: own enumerable string keys (`Object.keys` order).
        let object = ctx.global_object().get(js_string!("Object"), ctx)?;
        let keys = object
            .as_object()
            .ok_or_else(|| type_error("Object"))?
            .get(js_string!("keys"), ctx)?
            .as_callable()
            .ok_or_else(|| type_error("Object.keys"))?
            .call(&object, std::slice::from_ref(init), ctx)?;
        let keys =
            JsArray::from_object(keys.as_object().ok_or_else(|| type_error("Object.keys"))?)?;
        let mut out = Vec::new();
        for i in 0..keys.length(ctx)? {
            let k = keys.get(i, ctx)?;
            let v = obj.get(PropertyKey::from(k.to_string(ctx)?), ctx)?;
            out.push((usv(&k, ctx)?, usv(&v, ctx)?));
        }
        Ok(out)
    }
}

impl Class for UrlSearchParams {
    const NAME: &'static str = "URLSearchParams";

    fn data_constructor(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<Self> {
        Ok(UrlSearchParams {
            list: Self::pairs_from(&arg(args, 0), ctx)?,
            url: None,
        })
    }

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        let realm = class.context().realm().clone();
        let size = NativeFunction::from_fn_ptr(|this, _, _| {
            with::<UrlSearchParams, _>(this, |p| JsValue::from(p.list.len()))
        });
        class.accessor(
            js_string!("size"),
            getter(&realm, size),
            None,
            Attribute::CONFIGURABLE,
        );
        let methods: [(&str, usize, NativeFunction); 12] = [
            (
                "append",
                2,
                NativeFunction::from_fn_ptr(|this, args, ctx| {
                    let (k, v) = (usv(&arg(args, 0), ctx)?, usv(&arg(args, 1), ctx)?);
                    with::<UrlSearchParams, _>(this, |p| p.list.push((k, v)))?;
                    Self::changed(this)?;
                    Ok(JsValue::undefined())
                }),
            ),
            (
                "delete",
                1,
                NativeFunction::from_fn_ptr(|this, args, ctx| {
                    let k = usv(&arg(args, 0), ctx)?;
                    let v = match args.get(1) {
                        Some(v) if !v.is_undefined() => Some(usv(v, ctx)?),
                        _ => None,
                    };
                    with::<UrlSearchParams, _>(this, |p| {
                        p.list
                            .retain(|(a, b)| !(*a == k && v.as_ref().is_none_or(|v| v == b)));
                    })?;
                    Self::changed(this)?;
                    Ok(JsValue::undefined())
                }),
            ),
            (
                "get",
                1,
                NativeFunction::from_fn_ptr(|this, args, ctx| {
                    let k = usv(&arg(args, 0), ctx)?;
                    with::<UrlSearchParams, _>(this, |p| {
                        p.list
                            .iter()
                            .find(|(a, _)| *a == k)
                            .map_or(JsValue::null(), |(_, v)| js_str(v))
                    })
                }),
            ),
            (
                "getAll",
                1,
                NativeFunction::from_fn_ptr(|this, args, ctx| {
                    let k = usv(&arg(args, 0), ctx)?;
                    let vals: Vec<JsValue> = with::<UrlSearchParams, _>(this, |p| {
                        p.list
                            .iter()
                            .filter(|(a, _)| *a == k)
                            .map(|(_, v)| js_str(v))
                            .collect()
                    })?;
                    Ok(JsArray::from_iter(vals, ctx).into())
                }),
            ),
            (
                "has",
                1,
                NativeFunction::from_fn_ptr(|this, args, ctx| {
                    let k = usv(&arg(args, 0), ctx)?;
                    let v = match args.get(1) {
                        Some(v) if !v.is_undefined() => Some(usv(v, ctx)?),
                        _ => None,
                    };
                    with::<UrlSearchParams, _>(this, |p| {
                        p.list
                            .iter()
                            .any(|(a, b)| *a == k && v.as_ref().is_none_or(|v| v == b))
                            .into()
                    })
                }),
            ),
            (
                "set",
                2,
                NativeFunction::from_fn_ptr(|this, args, ctx| {
                    let (k, v) = (usv(&arg(args, 0), ctx)?, usv(&arg(args, 1), ctx)?);
                    with::<UrlSearchParams, _>(this, |p| {
                        match p.list.iter().position(|(a, _)| *a == k) {
                            Some(i) => {
                                p.list[i].1 = v;
                                let mut j = 0;
                                p.list.retain(|(a, _)| {
                                    j += 1;
                                    j - 1 == i || *a != k
                                });
                            }
                            None => p.list.push((k, v)),
                        }
                    })?;
                    Self::changed(this)?;
                    Ok(JsValue::undefined())
                }),
            ),
            (
                "sort",
                0,
                NativeFunction::from_fn_ptr(|this, _, _| {
                    // Stable, by UTF-16 code units of the name.
                    with::<UrlSearchParams, _>(this, |p| {
                        p.list
                            .sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
                    })?;
                    Self::changed(this)?;
                    Ok(JsValue::undefined())
                }),
            ),
            (
                "forEach",
                1,
                NativeFunction::from_fn_ptr(|this, args, ctx| {
                    let f = arg(args, 0);
                    let f = f
                        .as_callable()
                        .ok_or_else(|| type_error("forEach: callback is not a function"))?;
                    let list = with::<UrlSearchParams, _>(this, |p| p.list.clone())?;
                    for (k, v) in list {
                        f.call(&arg(args, 1), &[js_str(&v), js_str(&k), this.clone()], ctx)?;
                    }
                    Ok(JsValue::undefined())
                }),
            ),
            (
                "entries",
                0,
                NativeFunction::from_fn_ptr(|this, _, ctx| {
                    let list = with::<UrlSearchParams, _>(this, |p| p.list.clone())?;
                    let items = list
                        .iter()
                        .map(|(k, v)| JsArray::from_iter([js_str(k), js_str(v)], ctx).into())
                        .collect();
                    iterate(items, ctx)
                }),
            ),
            (
                "keys",
                0,
                NativeFunction::from_fn_ptr(|this, _, ctx| {
                    let items = with::<UrlSearchParams, _>(this, |p| {
                        p.list.iter().map(|(k, _)| js_str(k)).collect()
                    })?;
                    iterate(items, ctx)
                }),
            ),
            (
                "values",
                0,
                NativeFunction::from_fn_ptr(|this, _, ctx| {
                    let items = with::<UrlSearchParams, _>(this, |p| {
                        p.list.iter().map(|(_, v)| js_str(v)).collect()
                    })?;
                    iterate(items, ctx)
                }),
            ),
            (
                "toString",
                0,
                NativeFunction::from_fn_ptr(|this, _, _| {
                    with::<UrlSearchParams, _>(this, |p| js_str(&serialize(&p.list)))
                }),
            ),
        ];
        let mut entries = None;
        for (name, len, f) in methods {
            if name == "entries" {
                entries = Some(f.clone());
            }
            class.method(JsString::from(name), len, f);
        }
        if let Some(f) = entries {
            class.method(JsSymbol::iterator(), 0, f);
        }
        class.property(
            JsSymbol::to_string_tag(),
            js_str("URLSearchParams"),
            Attribute::CONFIGURABLE,
        );
        Ok(())
    }
}

// --- URL -----------------------------------------------------------------------------

#[derive(Debug, Trace, Finalize, JsData)]
pub(crate) struct Url {
    #[unsafe_ignore_trace]
    url: url::Url,
    /// The `searchParams` object (created with the URL object).
    params: Option<JsObject>,
}

fn parse(href: &str, base: Option<&str>) -> Option<url::Url> {
    match base {
        Some(b) => url::Url::parse(b).ok()?.join(href).ok(),
        None => url::Url::parse(href).ok(),
    }
}

fn parse_args(args: &[JsValue], ctx: &mut Context) -> JsResult<(String, Option<url::Url>)> {
    let href = usv(&arg(args, 0), ctx)?;
    let base = match args.get(1) {
        Some(b) if !b.is_undefined() => Some(usv(b, ctx)?),
        _ => None,
    };
    let parsed = parse(&href, base.as_deref());
    Ok((href, parsed))
}

/// The URL components as the standard serializes them.
pub(crate) fn component(u: &url::Url, name: &str) -> String {
    match name {
        "href" => u.as_str().to_owned(),
        "origin" => u.origin().ascii_serialization(),
        "protocol" => format!("{}:", u.scheme()),
        "username" => u.username().to_owned(),
        "password" => u.password().unwrap_or("").to_owned(),
        "host" => match (u.host_str(), u.port()) {
            (Some(h), Some(p)) => format!("{h}:{p}"),
            (Some(h), None) => h.to_owned(),
            _ => String::new(),
        },
        "hostname" => u.host_str().unwrap_or("").to_owned(),
        "port" => u.port().map(|p| p.to_string()).unwrap_or_default(),
        "pathname" => u.path().to_owned(),
        "search" => u
            .query()
            .filter(|q| !q.is_empty())
            .map(|q| format!("?{q}"))
            .unwrap_or_default(),
        "hash" => u
            .fragment()
            .filter(|f| !f.is_empty())
            .map(|f| format!("#{f}"))
            .unwrap_or_default(),
        _ => String::new(),
    }
}

/// Applies a setter; invalid values leave the URL unchanged, as the standard says.
pub(crate) fn set_component(u: &mut url::Url, name: &str, v: &str) -> Result<(), &'static str> {
    match name {
        "href" => *u = url::Url::parse(v).map_err(|_| "Invalid URL")?,
        "protocol" => {
            let _ = u.set_scheme(v.split(':').next().unwrap_or(""));
        }
        "username" => {
            let _ = u.set_username(v);
        }
        "password" => {
            let _ = u.set_password(Some(v));
        }
        "host" => {
            let (h, p) = match v.rsplit_once(':') {
                Some((h, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => {
                    (h, Some(p))
                }
                _ => (v, None),
            };
            if u.set_host(Some(h)).is_ok()
                && let Some(p) = p.and_then(|p| p.parse().ok())
            {
                let _ = u.set_port(Some(p));
            }
        }
        "hostname" => {
            let _ = u.set_host(Some(v));
        }
        "port" => {
            let _ = u.set_port(if v.is_empty() { None } else { v.parse().ok() });
        }
        "pathname" => u.set_path(v),
        "search" => {
            let q = v.strip_prefix('?').unwrap_or(v);
            u.set_query((!q.is_empty()).then_some(q));
        }
        "hash" => {
            let f = v.strip_prefix('#').unwrap_or(v);
            u.set_fragment((!f.is_empty()).then_some(f));
        }
        _ => {}
    }
    Ok(())
}

const PARTS: [&str; 10] = [
    "href", "protocol", "username", "password", "host", "hostname", "port", "pathname", "search",
    "hash",
];

impl Class for Url {
    const NAME: &'static str = "URL";
    const LENGTH: usize = 1;

    fn data_constructor(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<Self> {
        let (href, parsed) = parse_args(args, ctx)?;
        let url = parsed.ok_or_else(|| {
            type_error(&format!("Failed to construct 'URL': Invalid URL '{href}'"))
        })?;
        Ok(Url { url, params: None })
    }

    fn object_constructor(
        instance: &JsObject<Self>,
        _: &[JsValue],
        ctx: &mut Context,
    ) -> JsResult<()> {
        let query = instance
            .borrow()
            .data()
            .url
            .query()
            .unwrap_or("")
            .to_owned();
        let params = UrlSearchParams::from_data(
            UrlSearchParams {
                list: parse_query(&query),
                url: Some(instance.clone().upcast()),
            },
            ctx,
        )?;
        instance.borrow_mut().data_mut().params = Some(params);
        Ok(())
    }

    fn init(class: &mut ClassBuilder<'_>) -> JsResult<()> {
        let realm = class.context().realm().clone();
        for name in PARTS.into_iter().chain(["origin"]) {
            let get = NativeFunction::from_copy_closure(move |this, _, _| {
                with::<Url, _>(this, |u| js_str(&component(&u.url, name)))
            });
            let set = (name != "origin").then(|| {
                NativeFunction::from_copy_closure(move |this, args, ctx| {
                    let v = usv(&arg(args, 0), ctx)?;
                    let params = with::<Url, _>(this, |u| {
                        set_component(&mut u.url, name, &v)
                            .map(|()| (u.params.clone(), u.url.query().unwrap_or("").to_owned()))
                    })?
                    .map_err(|e| type_error(&format!("Failed to set 'href': {e} '{v}'")))?;
                    // The query may have changed: refresh searchParams.
                    if let (Some(p), query) = params
                        && let Some(mut p) = p.downcast_mut::<UrlSearchParams>()
                    {
                        p.list = parse_query(&query);
                    }
                    Ok(JsValue::undefined())
                })
                .to_js_function(&realm)
            });
            class.accessor(
                JsString::from(name),
                getter(&realm, get),
                set,
                Attribute::CONFIGURABLE | Attribute::ENUMERABLE,
            );
        }
        let params = NativeFunction::from_fn_ptr(|this, _, _| {
            with::<Url, _>(this, |u| {
                u.params.clone().map_or(JsValue::undefined(), JsValue::from)
            })
        });
        class.accessor(
            js_string!("searchParams"),
            getter(&realm, params),
            None,
            Attribute::CONFIGURABLE,
        );
        let href = NativeFunction::from_fn_ptr(|this, _, _| {
            with::<Url, _>(this, |u| js_str(u.url.as_str()))
        });
        class.method(js_string!("toString"), 0, href.clone());
        class.method(js_string!("toJSON"), 0, href);
        class.static_method(
            js_string!("canParse"),
            1,
            NativeFunction::from_fn_ptr(|_, args, ctx| {
                Ok(parse_args(args, ctx)?.1.is_some().into())
            }),
        );
        class.static_method(
            js_string!("parse"),
            1,
            NativeFunction::from_fn_ptr(|_, args, ctx| {
                if parse_args(args, ctx)?.1.is_none() {
                    return Ok(JsValue::null());
                }
                let ctor = ctx.global_object().get(js_string!("URL"), ctx)?;
                let ctor = ctor.as_object().ok_or_else(|| type_error("URL"))?;
                Ok(ctor.construct(args, None, ctx)?.into())
            }),
        );
        class.property(
            JsSymbol::to_string_tag(),
            js_str("URL"),
            Attribute::CONFIGURABLE,
        );
        Ok(())
    }
}

pub(crate) fn install(ctx: &mut Context) {
    let _ = ctx.register_global_class::<UrlSearchParams>();
    let _ = ctx.register_global_class::<Url>();
}
