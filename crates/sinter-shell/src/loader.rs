//! Page loading: the network session, local files and the built-in pages.
//!
//! Loads are blocking calls made from worker threads; they drive a shared
//! multi-threaded tokio runtime and a single [`Session`] (cookies, cache and
//! the per-host circumvention memory live there).

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::Instant;

use sinter_js::{
    Credentials, FetchMode, FetchRequest, FetchResponse, PageScript, PageScripts, ResponseType,
};
use sinter_net::session::{Destination, Diagnostics};
use sinter_net::{Config, NetError, Session, Url};
use sinter_render::{CrossOrigin, ImageKey, Page};

use crate::browser::{Submission, WELCOME_URL};
use crate::cors;

/// Built-in start page.
const WELCOME: &str = include_str!("../pages/welcome.html");
/// External stylesheets fetched per page (beyond this they are ignored).
const MAX_SHEETS: usize = 24;
/// Scripts executed per page (beyond this they are ignored).
const MAX_SCRIPTS: usize = 64;

static SESSION: OnceLock<Session> = OnceLock::new();
static USER_AGENT: OnceLock<String> = OnceLock::new();
static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
/// Where persistent cookies are kept (window mode only; headless runs keep none).
static COOKIE_FILE: OnceLock<PathBuf> = OnceLock::new();
/// Serializes cookie file writes from load threads.
static COOKIE_WRITE: Mutex<()> = Mutex::new(());

/// Restores cookies from `path` and saves them there from now on.
pub fn enable_cookie_file(path: PathBuf) {
    if let Ok(text) = std::fs::read_to_string(&path) {
        session().import_cookies(&text);
    }
    let _ = COOKIE_FILE.set(path);
}

/// Writes persistent cookies if they changed (atomically: temp file, then rename).
pub fn save_cookies() {
    let Some(path) = COOKIE_FILE.get() else {
        return;
    };
    let _guard = COOKIE_WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(text) = session().export_cookies() else {
        return;
    };
    let tmp = path.with_extension("tmp");
    let result = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&tmp, text))
        .and_then(|()| std::fs::rename(&tmp, path));
    if let Err(e) = result {
        eprintln!("[cookies] could not save {}: {e}", path.display());
    }
}

/// Sets the network configuration. Must run before the first load; later calls are ignored.
pub fn init(config: Config) {
    let _ = USER_AGENT.set(config.user_agent.clone());
    let _ = SESSION.set(Session::new(config));
}

/// User agent string sent on the wire (also `navigator.userAgent`).
pub fn user_agent() -> &'static str {
    USER_AGENT.get_or_init(|| Config::default().user_agent)
}

fn session() -> &'static Session {
    SESSION.get_or_init(|| Session::new(Config::default()))
}

fn runtime() -> &'static tokio::runtime::Runtime {
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("sinter-net")
            .enable_all()
            .build()
            .expect("tokio runtime")
    })
}

/// A finished load.
pub struct Loaded {
    /// Final location (after redirects).
    pub location: String,
    pub page: Page,
    /// Network details for the shield popover (`None` for local pages).
    pub diag: Option<Diagnostics>,
    /// Classic script sources in execution order (external ones already fetched).
    pub scripts: PageScripts,
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;")
}

fn error_page(location: &str, err: &NetError) -> String {
    let (title, detail) = match err {
        NetError::Blocked { host, attempts, .. } => (
            "This connection looks blocked".to_owned(),
            format!(
                "sinter tried every way it knows to reach <b>{}</b>: {}.</p>\
                 <p>Start sinter with a proxy to route around network-level blocks, \
                 for example <code>--proxy socks5://127.0.0.1:9050</code>.",
                esc(host),
                esc(attempts)
            ),
        ),
        NetError::DnsUnavailable { host, .. } => (
            "Encrypted DNS is unreachable".to_owned(),
            format!(
                "No encrypted DNS server answered for <b>{}</b>. Check the connection or configure a proxy.",
                esc(host)
            ),
        ),
        NetError::NoAddress(_) | NetError::Rcode(3) => (
            "Server not found".to_owned(),
            format!("<b>{}</b> does not exist.", esc(&host_of(location))),
        ),
        other => (
            "sinter can't open the page".to_owned(),
            format!("<code>{}</code>", esc(&other.to_string())),
        ),
    };
    format!(
        "<meta name=color-scheme content='light dark'><title>{title}</title>\
         <style>body{{font-family:system-ui;margin:0}} main{{max-width:560px;margin:0 auto;padding:20vh 24px 0;text-align:center}}\
         p{{color:gray}} code{{font-size:13px}}</style>\
         <main><h1>{title}</h1><p>{}</p><p>{detail}</p></main>",
        esc(location)
    )
}

fn host_of(url: &str) -> String {
    Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_default()
}

/// Path of a `file:` URL on this computer. A URL with a host is a network share on
/// Windows, and opening one would send the user's sign-in hash to that host.
fn local_path(url: &Url) -> Result<std::path::PathBuf, String> {
    if url.host().is_some() {
        return Err("files on other computers are not opened".to_owned());
    }
    url.to_file_path()
        .map_err(|()| "invalid file URL".to_owned())
}

fn read_file(url: &Url) -> Result<String, String> {
    std::fs::read(local_path(url)?)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .map_err(|e| e.to_string())
}

/// URL of a subresource of the document `base`; web pages get no local files.
fn subresource(base: &Url, href: &str) -> Option<Url> {
    base.join(href)
        .ok()
        .filter(|url| url.scheme() != "file" || base.scheme() == "file")
}

async fn fetch_sheet(base: &Url, href: &str) -> Option<String> {
    let url = subresource(base, href)?;
    match url.scheme() {
        "file" => read_file(&url).ok(),
        "http" | "https" => {
            let resp = session()
                .fetch(url.as_str(), Destination::Style)
                .await
                .ok()?;
            let css = resp.mime().is_none_or(|m| m == "text/css");
            (resp.status == 200 && css).then(|| resp.text())
        }
        "data" => data_text(url),
        _ => None,
    }
}

async fn fetch_script(base: &Url, src: &str) -> Option<String> {
    let url = subresource(base, src)?;
    match url.scheme() {
        "file" => read_file(&url).ok(),
        "http" | "https" => {
            let resp = session()
                .fetch(url.as_str(), Destination::Other)
                .await
                .ok()?;
            (resp.status == 200).then(|| resp.text())
        }
        "data" => data_text(url),
        _ => None,
    }
}

/// Text of a `data:` stylesheet or script.
fn data_text(mut url: Url) -> Option<String> {
    url.set_fragment(None);
    let bytes = decode_data_url(url.as_str())?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The page's scripts in document order, external ones fetched concurrently,
/// plus every module they import (fetched level by level, up to
/// [`sinter_js::modules::MAX_MODULES`]). Scripts that fail to load are
/// skipped, like browsers do.
async fn collect_scripts(page: &Page, location: &str) -> PageScripts {
    use sinter_js::modules::{MAX_MODULES, module_requests, resolve_specifier};
    let refs: Vec<_> = page.scripts().into_iter().take(MAX_SCRIPTS).collect();
    let Ok(base) = Url::parse(location) else {
        return PageScripts::default();
    };
    let mut out: Vec<Option<PageScript>> = refs
        .iter()
        .map(|s| match (&s.src, s.module) {
            (Some(_), _) => None,
            (None, false) => Some(PageScript::Classic(s.text.clone())),
            (None, true) => Some(PageScript::Module {
                url: None,
                source: s.text.clone(),
            }),
        })
        .collect();
    let mut set = tokio::task::JoinSet::new();
    for (i, s) in refs.iter().enumerate() {
        if let Some(src) = s.src.as_deref()
            && let Ok(url) = base.join(src.trim())
        {
            let base = base.clone();
            let module = s.module;
            set.spawn(async move {
                let text = fetch_script(&base, url.as_str()).await;
                (i, url.to_string(), module, text)
            });
        }
    }
    while let Some(joined) = set.join_next().await {
        if let Ok((i, url, module, Some(text))) = joined {
            out[i] = Some(if module {
                PageScript::Module {
                    url: Some(url),
                    source: text,
                }
            } else {
                PageScript::Classic(text)
            });
        }
    }
    let (scripts, nodes): (Vec<PageScript>, Vec<Option<sinter_render::NodeId>>) = out
        .into_iter()
        .zip(refs.iter().map(|r| Some(r.node)))
        .filter_map(|(s, n)| s.map(|s| (s, n)))
        .unzip();

    // The module graph, breadth first. Entry modules count as fetched.
    let mut modules: Vec<(String, String)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut level: Vec<(String, String)> = Vec::new();
    for s in &scripts {
        if let PageScript::Module { url, source } = s {
            let at = url.clone().unwrap_or_else(|| location.to_owned());
            if let Some(u) = url
                && seen.insert(u.clone())
            {
                modules.push((u.clone(), source.clone()));
            }
            level.push((at, source.clone()));
        }
    }
    while !level.is_empty() && seen.len() < MAX_MODULES {
        let mut set = tokio::task::JoinSet::new();
        for (at, source) in std::mem::take(&mut level) {
            for spec in module_requests(&source) {
                let Some(url) = resolve_specifier(&spec, &at) else {
                    continue;
                };
                if seen.len() >= MAX_MODULES || !seen.insert(url.clone()) {
                    continue;
                }
                let base = base.clone();
                set.spawn(async move {
                    let text = fetch_script(&base, &url).await;
                    (url, text)
                });
            }
        }
        while let Some(joined) = set.join_next().await {
            if let Ok((url, Some(text))) = joined {
                level.push((url.clone(), text.clone()));
                modules.push((url, text));
            }
        }
    }
    PageScripts {
        scripts,
        modules,
        nodes,
    }
}

/// Maximum image bytes accepted from the network (before decoding).
const MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;

/// Payload of a `data:` URL (RFC 2397): base64 or percent-encoded.
fn decode_data_url(url: &str) -> Option<Vec<u8>> {
    let (meta, data) = url.strip_prefix("data:")?.split_once(',')?;
    if meta.ends_with(";base64") {
        let data = percent_decode(data);
        let mut out = Vec::with_capacity(data.len() * 3 / 4);
        let (mut acc, mut bits) = (0u32, 0u32);
        for c in data {
            let v = match c {
                b'A'..=b'Z' => c - b'A',
                b'a'..=b'z' => c - b'a' + 26,
                b'0'..=b'9' => c - b'0' + 52,
                b'+' | b'-' => 62,
                b'/' | b'_' => 63,
                b'=' => break,
                b' ' | b'\n' | b'\r' | b'\t' => continue,
                _ => return None,
            };
            acc = (acc << 6) | u32::from(v);
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((acc >> bits) as u8);
                acc &= (1 << bits) - 1;
            }
        }
        Some(out)
    } else {
        Some(percent_decode(data))
    }
}

fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%'
            && let (Some(h), Some(l)) = (
                b.get(i + 1).copied().and_then(hex),
                b.get(i + 2).copied().and_then(hex),
            )
        {
            out.push((h * 16 + l) as u8);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

/// A decoded image.
#[derive(Debug, Clone)]
pub struct LoadedImage {
    pub image: std::sync::Arc<sinter_render::DecodedImage>,
    /// Scripts of the page may read its pixels.
    pub clean: bool,
}

/// Decodes an image that the page has itself.
pub fn own_image(bytes: &[u8]) -> Result<LoadedImage, String> {
    let image = sinter_image::decode(bytes).map_err(|e| e.to_string())?;
    Ok(LoadedImage {
        image: std::sync::Arc::new(image),
        clean: true,
    })
}

/// Fetches and decodes one image (blocking; call off the UI thread) for a page of
/// `origin` (serialized, `"null"` when opaque).
pub fn fetch_image(key: &ImageKey, origin: &str) -> Result<LoadedImage, String> {
    let scheme = key.url.split(':').next().unwrap_or_default();
    let (bytes, clean) = if matches!(scheme, "http" | "https") {
        runtime().block_on(image_bytes(key, origin, |r| async move {
            session().send(r).await.map_err(|e| e.to_string())
        }))?
    } else {
        // A `data:` URL is part of the page. Every local file is an origin of its own.
        (fetch_bytes(&key.url, Destination::Image)?, scheme == "data")
    };
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err("resource too large".to_owned());
    }
    Ok(LoadedImage {
        clean,
        ..own_image(&bytes)?
    })
}

/// The bytes of an image from the network, and whether a page of `origin` may read them:
/// only if every hop came from that origin or passed the CORS check.
async fn image_bytes<S, F>(key: &ImageKey, origin: &str, send: S) -> Result<(Vec<u8>, bool), String>
where
    S: Fn(sinter_net::Request) -> F,
    F: Future<Output = Result<sinter_net::Response, String>>,
{
    let (mode, credentials) = match key.cors {
        CrossOrigin::None => (FetchMode::NoCors, Credentials::Include),
        CrossOrigin::Anonymous => (FetchMode::Cors, Credentials::SameOrigin),
        CrossOrigin::UseCredentials => (FetchMode::Cors, Credentials::Include),
    };
    let req = FetchRequest {
        id: 0,
        url: key.url.clone(),
        method: "GET".to_owned(),
        body: None,
        headers: Vec::new(),
        origin: origin.to_owned(),
        mode,
        credentials,
        script: false,
    };
    let request = sinter_net::Request::get(&key.url, Destination::Image);
    let (resp, kind) = checked_fetch(&req, request, &PREFLIGHTS, send).await?;
    if resp.status != 200 {
        return Err(format!("HTTP {}", resp.status));
    }
    let clean = matches!(kind, ResponseType::Basic | ResponseType::Cors);
    Ok((resp.body, clean))
}

/// Downloads a site icon, undecoded.
pub fn fetch_icon(url: &str) -> Result<Vec<u8>, String> {
    fetch_bytes(url, Destination::Image)
}

/// Downloads an `@font-face` font file (unpacked by the engine).
pub fn fetch_font(url: &str) -> Result<Vec<u8>, String> {
    fetch_bytes(url, Destination::Other)
}

/// Body of a subresource (`file:`, `http(s):` or `data:`), size-limited.
fn fetch_bytes(url: &str, dest: Destination) -> Result<Vec<u8>, String> {
    let parsed = Url::parse(url).map_err(|e| e.to_string())?;
    let bytes = match parsed.scheme() {
        "file" => std::fs::read(local_path(&parsed)?).map_err(|e| e.to_string())?,
        "http" | "https" => runtime().block_on(async {
            let resp = session()
                .fetch(url, dest)
                .await
                .map_err(|e| e.to_string())?;
            if resp.status != 200 {
                return Err(format!("HTTP {}", resp.status));
            }
            Ok(resp.body)
        })?,
        "data" => decode_data_url(url).ok_or("invalid data: URL")?,
        other => return Err(format!("unsupported scheme {other}")),
    };
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err("resource too large".to_owned());
    }
    Ok(bytes)
}

/// Opens a media resource for the page at `page_url` (blocking until its first
/// bytes are there). Only local pages may open local files.
pub fn open_media(
    url: &str,
    page_url: &str,
) -> Result<std::sync::Arc<dyn sinter_media::ByteSource>, String> {
    let parsed = Url::parse(url).map_err(|e| e.to_string())?;
    match parsed.scheme() {
        "file" if page_url.starts_with("file:") => {
            let path = parsed
                .to_file_path()
                .map_err(|()| "invalid file URL".to_owned())?;
            crate::media_source::open_file(&path).map_err(|e| e.kind().to_string())
        }
        "http" | "https" => {
            let url = upgraded(parsed).to_string();
            crate::media_source::open_ranges(Box::new(move |from, to| {
                let mut req = sinter_net::Request::get(&url, Destination::Other);
                req.headers
                    .push(("range".to_owned(), format!("bytes={from}-{to}")));
                let resp = runtime()
                    .block_on(session().send(req))
                    .map_err(|e| e.to_string())?;
                Ok(crate::media_source::Reply {
                    status: resp.status,
                    content_range: resp.header("content-range").map(str::to_owned),
                    body: resp.body,
                })
            }))
        }
        "data" => decode_data_url(url)
            .map(|b| std::sync::Arc::new(b) as std::sync::Arc<dyn sinter_media::ByteSource>)
            .ok_or_else(|| "invalid data: URL".to_owned()),
        other => Err(format!("media from {other}: URLs is not allowed here")),
    }
}

/// Request headers scripts may not set (Fetch "forbidden request-header").
fn forbidden_header(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    matches!(
        n.as_str(),
        "accept-charset"
            | "accept-encoding"
            | "access-control-request-headers"
            | "access-control-request-method"
            | "connection"
            | "content-length"
            | "cookie"
            | "cookie2"
            | "date"
            | "dnt"
            | "expect"
            | "host"
            | "keep-alive"
            | "origin"
            | "referer"
            | "set-cookie"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
            | "user-agent"
            | "via"
    ) || n.starts_with("proxy-")
        || n.starts_with("sec-")
}

/// The network request for a script `fetch()`/XHR: allowed method, no
/// forbidden headers, a body with a content type. [`cors_fetch`] adds `Origin`,
/// cookies and the CORS rules per redirect hop.
fn script_request(req: &FetchRequest) -> Result<sinter_net::Request, String> {
    let method = req.method.to_ascii_uppercase();
    if !matches!(
        method.as_str(),
        "GET" | "HEAD" | "POST" | "PUT" | "DELETE" | "PATCH" | "OPTIONS"
    ) {
        return Err(format!("{} requests are not allowed", req.method));
    }
    let mut out = sinter_net::Request::get(&req.url, Destination::Other);
    for (k, v) in &req.headers {
        if forbidden_header(k) || k.chars().any(|c| c.is_control()) || v.contains(['\r', '\n']) {
            continue;
        }
        out.headers.push((k.to_ascii_lowercase(), v.clone()));
    }
    if !matches!(method.as_str(), "GET" | "HEAD") {
        if let Some(body) = &req.body {
            out.body = Some(body.clone());
        } else {
            out.body = Some(Vec::new());
        }
    }
    out.method = method;
    Ok(out)
}

/// Redirect hops a script request may take.
const MAX_SCRIPT_REDIRECTS: usize = 20;

/// Successful CORS preflights, shared by every tab.
static PREFLIGHTS: LazyLock<Mutex<cors::PreflightCache>> = LazyLock::new(Default::default);

fn lock_preflights(
    cache: &Mutex<cors::PreflightCache>,
) -> std::sync::MutexGuard<'_, cors::PreflightCache> {
    cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// `http:` becomes `https:` (the session is HTTPS-only).
fn upgraded(mut url: Url) -> Url {
    if url.scheme() == "http" {
        let _ = url.set_scheme("https");
        if url.port() == Some(80) {
            let _ = url.set_port(None);
        }
    }
    url
}

/// Whether `url` has the document origin `origin` (an opaque `"null"` never matches).
fn same_origin(url: &Url, origin: &str) -> bool {
    origin != "null" && url.origin().ascii_serialization() == origin
}

/// Sends a CORS preflight (`OPTIONS`) unless a cached one covers the request.
async fn preflight<S, F>(
    url: &Url,
    origin: &str,
    method: &str,
    names: &[String],
    credentials: bool,
    cache: &Mutex<cors::PreflightCache>,
    send: &S,
) -> Result<(), String>
where
    S: Fn(sinter_net::Request) -> F,
    F: Future<Output = Result<sinter_net::Response, String>>,
{
    let key = (origin.to_owned(), url.to_string(), credentials);
    let cached = lock_preflights(cache).allows(&key, method, names, Instant::now());
    if cached {
        return Ok(());
    }
    let mut req = sinter_net::Request::get(url.as_str(), Destination::Other);
    req.method = "OPTIONS".to_owned();
    req.credentials = false;
    req.follow_redirects = false;
    req.headers = vec![
        ("origin".to_owned(), origin.to_owned()),
        (
            "access-control-request-method".to_owned(),
            method.to_owned(),
        ),
    ];
    if !names.is_empty() {
        req.headers
            .push(("access-control-request-headers".to_owned(), names.join(",")));
    }
    let resp = send(req).await?;
    cors::check(&resp.headers, origin, credentials).map_err(|e| format!("preflight: {e}"))?;
    if !(200..300).contains(&resp.status) {
        return Err(format!(
            "CORS preflight for {url} failed with status {}",
            resp.status
        ));
    }
    let grant = cors::Grant::from_response(&resp.headers);
    grant.allows(method, names, credentials)?;
    lock_preflights(cache).insert(key, grant, Instant::now());
    Ok(())
}

/// A script `fetch()`/XHR under the Fetch standard's origin rules: the
/// request mode, CORS preflights and checks on every cross-origin hop,
/// cookies by credentials mode, and the response filtered by its type.
async fn cors_fetch<S, F>(
    req: &FetchRequest,
    cache: &Mutex<cors::PreflightCache>,
    send: S,
) -> Result<FetchResponse, String>
where
    S: Fn(sinter_net::Request) -> F,
    F: Future<Output = Result<sinter_net::Response, String>>,
{
    let (resp, kind) = checked_fetch(req, script_request(req)?, cache, send).await?;
    let headers = match kind {
        ResponseType::Opaque => {
            return Ok(FetchResponse {
                url: String::new(),
                status: 0,
                headers: Vec::new(),
                // A classic script runs an opaque response; nothing exposes the body.
                body: if req.script {
                    resp.text().into_bytes()
                } else {
                    Vec::new()
                },
                kind,
            });
        }
        ResponseType::Cors => {
            cors::exposed_headers(&resp.headers, req.credentials == Credentials::Include)
        }
        ResponseType::Basic => resp
            .headers
            .iter()
            .filter(|(k, _)| k != "set-cookie" && k != "set-cookie2")
            .cloned()
            .collect(),
    };
    Ok(FetchResponse {
        url: resp.url.to_string(),
        status: resp.status,
        headers,
        body: resp.body,
        kind,
    })
}

/// Sends `request` for `req` under the origin rules, following redirects itself. Returns
/// the whole response and how much of it the page's scripts may see.
async fn checked_fetch<S, F>(
    req: &FetchRequest,
    mut request: sinter_net::Request,
    cache: &Mutex<cors::PreflightCache>,
    send: S,
) -> Result<(sinter_net::Response, ResponseType), String>
where
    S: Fn(sinter_net::Request) -> F,
    F: Future<Output = Result<sinter_net::Response, String>>,
{
    request.follow_redirects = false;
    let mut url = upgraded(Url::parse(&req.url).map_err(|e| e.to_string())?);
    let doc = req.origin.as_str();
    let include = req.credentials == Credentials::Include;
    // The `Origin` sent; "null" once a redirect chain leaves and changes origin.
    let mut origin = doc.to_owned();
    // Response tainting: CORS once a hop was cross-origin; opaque for no-cors.
    let (mut tainted, mut opaque) = (false, false);
    for _ in 0..=MAX_SCRIPT_REDIRECTS {
        // The previous hop's `Origin` is set again below, not a script header.
        request.headers.retain(|(k, _)| k != "origin");
        let cross = !same_origin(&url, doc);
        if cross {
            match req.mode {
                FetchMode::SameOrigin => {
                    return Err(format!(
                        "{url} is cross-origin and the request mode is 'same-origin'"
                    ));
                }
                FetchMode::NoCors => {
                    opaque = true;
                    request
                        .headers
                        .retain(|(k, v)| cors::safelisted_request_header(k, v));
                }
                FetchMode::Cors => {
                    tainted = true;
                    if !url.username().is_empty() || url.password().is_some() {
                        return Err(format!("CORS: {url} includes credentials"));
                    }
                    let names = cors::unsafe_header_names(&request.headers);
                    if !cors::simple_method(&request.method) || !names.is_empty() {
                        preflight(
                            &url,
                            &origin,
                            &request.method,
                            &names,
                            include,
                            cache,
                            &send,
                        )
                        .await?;
                    }
                }
            }
        }
        if tainted || !matches!(request.method.as_str(), "GET" | "HEAD") {
            request.headers.push(("origin".to_owned(), origin.clone()));
        }
        request.credentials = match req.credentials {
            Credentials::Omit => false,
            Credentials::SameOrigin => !cross,
            Credentials::Include => true,
        };
        request.url = url.to_string();
        let resp = send(request.clone()).await?;
        if tainted {
            cors::check(&resp.headers, &origin, include)?;
        }
        if matches!(resp.status, 301 | 302 | 303 | 307 | 308)
            && let Some(location) = resp.header("location")
        {
            let next = upgraded(url.join(location).map_err(|e| e.to_string())?);
            if next.origin() != url.origin() && !same_origin(&url, doc) {
                origin = "null".to_owned();
            }
            request.redirect(resp.status, next.as_str());
            url = next;
            continue;
        }
        // One foreign hop is enough, wherever the chain ended.
        let kind = if opaque {
            ResponseType::Opaque
        } else if tainted {
            ResponseType::Cors
        } else {
            ResponseType::Basic
        };
        return Ok((resp, kind));
    }
    Err("too many redirects".to_owned())
}

/// Performs a script `fetch()` or XHR (blocking).
pub fn script_fetch(req: &FetchRequest) -> Result<FetchResponse, String> {
    let result = runtime().block_on(cors_fetch(req, &PREFLIGHTS, |r| async move {
        session().send(r).await.map_err(|e| e.to_string())
    }));
    save_cookies();
    result
}

/// Fetches the page's stylesheets concurrently and applies them.
async fn apply_stylesheets(page: &mut Page, location: &str) {
    let Ok(base) = Url::parse(location) else {
        return;
    };
    let mut set = tokio::task::JoinSet::new();
    for (id, href) in page.stylesheet_links().into_iter().take(MAX_SHEETS) {
        let base = base.clone();
        set.spawn(async move { (id, fetch_sheet(&base, &href).await) });
    }
    let mut sheets = HashMap::new();
    // A sheet that fails to load must not stop the others.
    while let Some(done) = set.join_next().await {
        if let Ok((id, Some(css))) = done {
            sheets.insert(id, css);
        }
    }
    if !sheets.is_empty() {
        page.set_stylesheets(sheets);
    }
}

/// The request for a document load: GET, or the POST a form built.
fn document_request(url: &str, post: Option<&Submission>) -> sinter_net::Request {
    let mut req = sinter_net::Request::get(url, Destination::Document);
    if let Some(sub) = post {
        req.method = "POST".to_owned();
        req.headers
            .push(("content-type".to_owned(), sub.post.content_type.clone()));
        req.headers.push(("origin".to_owned(), sub.origin.clone()));
        req.body = Some(sub.post.body.clone());
    }
    req
}

/// Loads `url` (blocking), sending `post` when a form submitted it.
pub fn load(url: &str, post: Option<&Submission>) -> Loaded {
    let loaded = load_inner(url, post);
    save_cookies();
    loaded
}

fn load_inner(url: &str, post: Option<&Submission>) -> Loaded {
    if url == WELCOME_URL {
        return Loaded {
            location: url.to_owned(),
            page: Page::new(WELCOME),
            diag: None,
            scripts: PageScripts::default(),
        };
    }
    runtime().block_on(async {
        let parsed = Url::parse(url);
        let (location, html, diag) = match parsed.as_ref().map(Url::scheme) {
            Ok("file") => match read_file(parsed.as_ref().expect("parsed")) {
                Ok(html) => (url.to_owned(), html, None),
                Err(e) => (url.to_owned(), error_page(url, &NetError::Url(e)), None),
            },
            Ok("https" | "http") => match session().send(document_request(url, post)).await {
                Ok(resp) => {
                    let text = resp.text();
                    // Plain text is shown as preformatted text, as browsers do.
                    let html = if resp.mime().as_deref() == Some("text/plain") {
                        format!("<meta name=color-scheme content='light dark'><pre style='white-space:pre'>{}</pre>", esc(&text))
                    } else {
                        text
                    };
                    (resp.url.to_string(), html, Some(resp.diag))
                }
                Err(e) => (url.to_owned(), error_page(url, &e), None),
            },
            _ => (url.to_owned(), error_page(url, &NetError::Url("unsupported URL scheme".into())), None),
        };
        let mut page = Page::new(&html);
        apply_stylesheets(&mut page, &location).await;
        let scripts = collect_scripts(&page, &location).await;
        Loaded {
            location,
            page,
            diag,
            scripts,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::{
        Credentials, FetchMode, FetchRequest, FetchResponse, ResponseType, cors, cors_fetch,
        decode_data_url, document_request, local_path, script_request, subresource,
    };
    use super::{CrossOrigin, Destination, ImageKey, fetch_image, image_bytes};
    use crate::browser::Submission;
    use sinter_net::{Response, Url};
    use sinter_render::forms::Post;
    use std::cell::RefCell;
    use std::sync::Mutex;

    #[test]
    fn web_pages_get_no_local_files_and_nobody_gets_network_shares() {
        let url = |s: &str| Url::parse(s).expect("url");
        let (web, local) = (url("https://a.example/x"), url("file:///C:/dir/a.html"));
        assert!(subresource(&web, "file:///C:/secret.txt").is_none());
        assert!(subresource(&web, "file://evil.example/share/a.css").is_none());
        assert!(subresource(&web, "b.css").is_some());
        assert!(subresource(&local, "b.css").is_some());
        assert!(local_path(&url("file://evil.example/share/a.css")).is_err());
        assert!(local_path(&url("file:///C:/dir/a.css")).is_ok());
    }

    #[test]
    fn script_requests_drop_forbidden_headers() {
        let req = FetchRequest {
            id: 1,
            url: "https://example.com/api/x".into(),
            method: "post".into(),
            body: Some("{}".into()),
            headers: vec![
                ("Cookie".into(), "a=b".into()),
                ("Sec-Fetch-Mode".into(), "x".into()),
                ("X-Token".into(), "t".into()),
                ("X-Bad".into(), "a\r\nHost: evil".into()),
            ],
            origin: "https://example.com".into(),
            mode: FetchMode::Cors,
            credentials: Credentials::SameOrigin,
            script: false,
        };
        let out = script_request(&req).expect("allowed");
        assert_eq!(out.method, "POST");
        assert_eq!(out.body.as_deref(), Some(&b"{}"[..]));
        assert_eq!(out.headers, vec![("x-token".to_owned(), "t".to_owned()),]);
        let trace = FetchRequest {
            method: "TRACE".into(),
            ..req
        };
        assert!(script_request(&trace).is_err());
    }

    /// A fake network: records each request and answers with `respond`.
    fn run(
        req: &FetchRequest,
        cache: &Mutex<cors::PreflightCache>,
        respond: impl Fn(&sinter_net::Request) -> (u16, Vec<(&'static str, &'static str)>),
    ) -> (Result<FetchResponse, String>, Vec<sinter_net::Request>) {
        let log = RefCell::new(Vec::new());
        let send = |r: sinter_net::Request| {
            let (status, headers) = respond(&r);
            let resp = Response {
                url: Url::parse(&r.url).expect("url"),
                status,
                headers: headers
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
                body: b"body".to_vec(),
                diag: Default::default(),
            };
            log.borrow_mut().push(r);
            async move { Ok(resp) }
        };
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        let out = rt.block_on(cors_fetch(req, cache, send));
        (out, log.into_inner())
    }

    fn fetch(url: &str, method: &str, headers: &[(&str, &str)]) -> FetchRequest {
        FetchRequest {
            id: 1,
            url: url.into(),
            method: method.into(),
            body: None,
            headers: headers
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            origin: "https://app.test".into(),
            mode: FetchMode::Cors,
            credentials: Credentials::SameOrigin,
            script: false,
        }
    }

    fn header<'a>(r: &'a sinter_net::Request, name: &str) -> Option<&'a str> {
        r.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    #[test]
    fn cors_simple_requests() {
        let cache = Mutex::new(cors::PreflightCache::default());
        // Same-origin: cookies, no Origin on GET, every header but Set-Cookie.
        let (out, log) = run(&fetch("https://app.test/a", "GET", &[]), &cache, |_| {
            (200, vec![("x-own", "1"), ("set-cookie", "a=b")])
        });
        let out = out.expect("same-origin");
        assert_eq!(out.kind, ResponseType::Basic);
        assert_eq!(out.headers, vec![("x-own".to_owned(), "1".to_owned())]);
        assert!(log[0].credentials && header(&log[0], "origin").is_none());

        // Cross-origin without Access-Control-Allow-Origin: a network error.
        let (out, log) = run(&fetch("https://api.test/a", "GET", &[]), &cache, |_| {
            (200, vec![])
        });
        assert!(out.unwrap_err().contains("Access-Control-Allow-Origin"));
        assert_eq!(header(&log[0], "origin"), Some("https://app.test"));
        assert!(!log[0].credentials, "no cookies cross-origin by default");

        // Allowed: only safelisted and exposed headers are readable.
        let (out, _) = run(&fetch("https://api.test/a", "GET", &[]), &cache, |_| {
            (
                200,
                vec![
                    ("access-control-allow-origin", "*"),
                    ("content-type", "text/plain"),
                    ("x-hidden", "1"),
                ],
            )
        });
        let out = out.expect("allowed");
        assert_eq!(out.kind, ResponseType::Cors);
        assert_eq!(
            out.headers,
            vec![("content-type".to_owned(), "text/plain".to_owned())]
        );

        // Credentials need an exact origin and Allow-Credentials.
        let mut with = fetch("https://api.test/a", "GET", &[]);
        with.credentials = Credentials::Include;
        let (out, log) = run(&with, &cache, |_| {
            (200, vec![("access-control-allow-origin", "*")])
        });
        assert!(out.is_err() && log[0].credentials);
        let (out, _) = run(&with, &cache, |_| {
            (
                200,
                vec![
                    ("access-control-allow-origin", "https://app.test"),
                    ("access-control-allow-credentials", "true"),
                ],
            )
        });
        assert!(out.is_ok());

        // no-cors: opaque, unsafe headers dropped; same-origin mode refuses.
        let mut nc = fetch("https://cdn.test/i.png", "GET", &[("x-token", "1")]);
        nc.mode = FetchMode::NoCors;
        let (out, log) = run(&nc, &cache, |_| (200, vec![("content-type", "image/png")]));
        let out = out.expect("opaque");
        assert_eq!(
            (out.kind, out.status, out.body.as_slice()),
            (ResponseType::Opaque, 0, &b""[..])
        );
        assert!(header(&log[0], "x-token").is_none());
        let mut so = fetch("https://cdn.test/", "GET", &[]);
        so.mode = FetchMode::SameOrigin;
        assert!(run(&so, &cache, |_| (200, vec![])).0.is_err());
    }

    #[test]
    fn cors_preflights_and_redirects() {
        let cache = Mutex::new(cors::PreflightCache::default());
        let put = fetch("https://api.test/x", "PUT", &[("X-Token", "t")]);
        let grant = |r: &sinter_net::Request| {
            if r.method == "OPTIONS" {
                (
                    204,
                    vec![
                        ("access-control-allow-origin", "https://app.test"),
                        ("access-control-allow-methods", "PUT"),
                        ("access-control-allow-headers", "x-token"),
                        ("access-control-max-age", "600"),
                    ],
                )
            } else {
                (
                    200,
                    vec![("access-control-allow-origin", "https://app.test")],
                )
            }
        };
        let (out, log) = run(&put, &cache, grant);
        assert!(out.is_ok());
        assert_eq!(log.len(), 2);
        assert_eq!(log[0].method, "OPTIONS");
        assert_eq!(
            header(&log[0], "access-control-request-method"),
            Some("PUT")
        );
        assert_eq!(
            header(&log[0], "access-control-request-headers"),
            Some("x-token")
        );
        assert!(!log[0].credentials);
        assert_eq!(log[1].method, "PUT");
        // Cached: the next request skips the preflight.
        let (out, log) = run(&put, &cache, grant);
        assert!(out.is_ok() && log.len() == 1);
        // A header the preflight did not grant fails before the real request.
        let other = fetch("https://api.test/x", "PUT", &[("X-Other", "1")]);
        let (out, log) = run(&other, &cache, grant);
        assert!(out.unwrap_err().contains("x-other"));
        assert_eq!(log.len(), 1);

        // Same-origin redirect to another origin: checked there; a further
        // cross-origin hop sends `Origin: null`.
        let get = fetch("https://app.test/start", "GET", &[]);
        let (out, log) = run(&get, &cache, |r| match r.url.as_str() {
            "https://app.test/start" => (302, vec![("location", "https://a.test/1")]),
            "https://a.test/1" => (
                302,
                vec![
                    ("location", "http://b.test/2"),
                    ("access-control-allow-origin", "*"),
                ],
            ),
            _ => (200, vec![("access-control-allow-origin", "null")]),
        });
        let out = out.expect("redirected");
        assert_eq!(out.url, "https://b.test/2");
        assert_eq!(out.kind, ResponseType::Cors);
        assert_eq!(header(&log[1], "origin"), Some("https://app.test"));
        assert_eq!(header(&log[2], "origin"), Some("null"));
    }

    #[test]
    fn form_posts_become_post_requests() {
        let sub = Submission {
            post: Post {
                url: "https://example.com/login".into(),
                content_type: "application/x-www-form-urlencoded".into(),
                body: b"u=a".to_vec(),
            },
            origin: "https://example.com".into(),
        };
        let req = document_request("https://example.com/login", Some(&sub));
        assert_eq!(req.method, "POST");
        assert_eq!(req.body.as_deref(), Some(&b"u=a"[..]));
        assert!(
            req.headers
                .contains(&("origin".into(), "https://example.com".into()))
        );
        assert_eq!(document_request("https://example.com/", None).method, "GET");
    }

    #[test]
    fn data_urls() {
        assert_eq!(
            decode_data_url("data:text/plain;base64,aGk/").as_deref(),
            Some(&b"hi?"[..])
        );
        assert_eq!(
            decode_data_url("data:image/svg+xml,%3Csvg%3E").as_deref(),
            Some(&b"<svg>"[..])
        );
        assert!(decode_data_url("data:nocomma").is_none());
    }

    /// What a page of `https://app.test` gets for an image, answered by `reply` per URL.
    fn image(
        url: &str,
        cors: CrossOrigin,
        reply: impl Fn(&str) -> (u16, Vec<(&'static str, &'static str)>),
    ) -> (Result<bool, String>, Vec<sinter_net::Request>) {
        let log = std::cell::RefCell::new(Vec::new());
        let send = |r: sinter_net::Request| {
            let (status, headers) = reply(&r.url);
            let resp = sinter_net::Response {
                url: Url::parse(&r.url).expect("URL"),
                status,
                headers: (headers.iter())
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
                body: b"pixels".to_vec(),
                diag: Default::default(),
            };
            log.borrow_mut().push(r);
            async move { Ok(resp) }
        };
        let key = ImageKey {
            url: url.into(),
            cors,
        };
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        let out = rt.block_on(image_bytes(&key, "https://app.test", send));
        let out = out.map(|(bytes, clean)| {
            assert_eq!(bytes, b"pixels");
            clean
        });
        (out, log.into_inner())
    }

    #[test]
    fn images_are_clean_only_when_every_hop_allows_it() {
        let ok = |_: &str| (200, vec![]);
        let (out, log) = image("https://app.test/a.png", CrossOrigin::None, ok);
        assert_eq!(out, Ok(true), "same origin");
        assert!(log[0].credentials && log[0].dest == Destination::Image);
        assert!(header(&log[0], "origin").is_none());

        let (out, log) = image("https://cdn.test/a.png", CrossOrigin::None, ok);
        assert_eq!(out, Ok(false), "another origin");
        assert!(log[0].credentials && header(&log[0], "origin").is_none());
        // The header alone does not help: the page did not ask with CORS.
        let star = |_: &str| (200, vec![("access-control-allow-origin", "*")]);
        let (out, _) = image("https://cdn.test/a.png", CrossOrigin::None, star);
        assert_eq!(out, Ok(false));
        for other in [
            "https://sub.app.test/a.png",
            "https://app.test:8443/a.png",
            "https://app.test.evil.test/a.png",
        ] {
            assert_eq!(image(other, CrossOrigin::None, ok).0, Ok(false), "{other}");
        }

        // Redirects: away, and away and back.
        let hop = |to: &'static str| (302, vec![("location", to)]);
        let (out, _) = image("https://app.test/r", CrossOrigin::None, |u| match u {
            "https://app.test/r" => hop("https://cdn.test/a.png"),
            _ => (200, vec![]),
        });
        assert_eq!(out, Ok(false));
        let (out, log) = image("https://app.test/r", CrossOrigin::None, |u| match u {
            "https://app.test/r" => hop("https://cdn.test/r"),
            "https://cdn.test/r" => hop("https://app.test/secret.png"),
            _ => (200, vec![]),
        });
        assert_eq!((out, log.len()), (Ok(false), 3));
        let (out, _) = image("https://app.test/r", CrossOrigin::None, |u| match u {
            "https://app.test/r" => hop("/a.png"),
            _ => (200, vec![]),
        });
        assert_eq!(out, Ok(true));
    }

    #[test]
    fn images_with_cors_load_only_when_allowed() {
        let cdn = "https://cdn.test/a.png";
        let star = |_: &str| (200, vec![("access-control-allow-origin", "*")]);
        let (out, log) = image(cdn, CrossOrigin::Anonymous, star);
        assert_eq!(out, Ok(true));
        assert!(!log[0].credentials, "no cookies to another origin");
        assert_eq!(header(&log[0], "origin"), Some("https://app.test"));
        let refused = |_: &str| (200, vec![]);
        assert!(image(cdn, CrossOrigin::Anonymous, refused).0.is_err());
        let wrong = |_: &str| (200, vec![("access-control-allow-origin", "https://x.test")]);
        assert!(image(cdn, CrossOrigin::Anonymous, wrong).0.is_err());
        // With cookies the server has to name the page and say so.
        assert!(image(cdn, CrossOrigin::UseCredentials, star).0.is_err());
        let named = |_: &str| {
            let origin = ("access-control-allow-origin", "https://app.test");
            (
                200,
                vec![origin, ("access-control-allow-credentials", "true")],
            )
        };
        let (out, log) = image(cdn, CrossOrigin::UseCredentials, named);
        assert!(out == Ok(true) && log[0].credentials);
        let (out, _) = image("https://app.test/a.png", CrossOrigin::Anonymous, refused);
        assert_eq!(out, Ok(true), "the own origin needs no header");
    }

    #[test]
    fn local_images() {
        let gif = "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7";
        let load = |url: &str| fetch_image(&ImageKey::plain(url), "null").map(|i| i.clean);
        assert_eq!(load(gif), Ok(true), "part of the page");
        let path = std::env::temp_dir().join(format!("sinter-image-{}.gif", std::process::id()));
        std::fs::write(&path, decode_data_url(gif).expect("data")).expect("write");
        let url = Url::from_file_path(&path).expect("URL");
        let out = load(url.as_str());
        std::fs::remove_file(&path).expect("remove");
        assert_eq!(out, Ok(false), "local files are origins of their own");
    }
}
