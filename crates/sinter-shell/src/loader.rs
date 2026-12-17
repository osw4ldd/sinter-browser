//! Page loading: the network session, local files and the built-in pages.
//!
//! Loads are blocking calls made from worker threads; they drive a shared
//! multi-threaded tokio runtime and a single [`Session`] (cookies, cache and
//! the per-host circumvention memory live there).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use sinter_js::{FetchRequest, FetchResponse, PageScript, PageScripts};
use sinter_net::session::{Destination, Diagnostics};
use sinter_net::{Config, NetError, Session, Url};
use sinter_render::Page;

use crate::browser::{Submission, WELCOME_URL};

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

fn read_file(url: &Url) -> Result<String, String> {
    let path = url
        .to_file_path()
        .map_err(|()| "invalid file URL".to_owned())?;
    std::fs::read(path)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .map_err(|e| e.to_string())
}

async fn fetch_sheet(base: &Url, href: &str) -> Option<String> {
    let url = base.join(href).ok()?;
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
        _ => None,
    }
}

async fn fetch_script(base: &Url, src: &str) -> Option<String> {
    let url = base.join(src).ok()?;
    match url.scheme() {
        "file" => read_file(&url).ok(),
        "http" | "https" => {
            let resp = session()
                .fetch(url.as_str(), Destination::Other)
                .await
                .ok()?;
            (resp.status == 200).then(|| resp.text())
        }
        _ => None,
    }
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
    let scripts: Vec<PageScript> = out.into_iter().flatten().collect();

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
    PageScripts { scripts, modules }
}

/// Maximum image bytes accepted from the network (before decoding).
const MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;

/// Fetches and decodes one image (blocking; call off the UI thread).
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

pub fn fetch_image(url: &str) -> Result<std::sync::Arc<sinter_render::DecodedImage>, String> {
    let bytes = fetch_bytes(url, Destination::Image)?;
    sinter_image::decode(&bytes)
        .map(std::sync::Arc::new)
        .map_err(|e| e.to_string())
}

/// Downloads an `@font-face` font file (unpacked by the engine).
pub fn fetch_font(url: &str) -> Result<Vec<u8>, String> {
    fetch_bytes(url, Destination::Other)
}

/// Body of a subresource (`file:`, `http(s):` or `data:`), size-limited.
fn fetch_bytes(url: &str, dest: Destination) -> Result<Vec<u8>, String> {
    let parsed = Url::parse(url).map_err(|e| e.to_string())?;
    let bytes = match parsed.scheme() {
        "file" => {
            let path = parsed
                .to_file_path()
                .map_err(|()| "invalid file URL".to_owned())?;
            std::fs::read(path).map_err(|e| e.to_string())?
        }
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

/// The network request for a script `fetch()`/XHR. Scripts only reach their
/// own origin (checked in the realm), so `Origin` is the target's origin.
fn script_request(req: &FetchRequest) -> Result<sinter_net::Request, String> {
    let method = req.method.to_ascii_uppercase();
    if !matches!(
        method.as_str(),
        "GET" | "HEAD" | "POST" | "PUT" | "DELETE" | "PATCH" | "OPTIONS"
    ) {
        return Err(format!("{} requests are not allowed", req.method));
    }
    let mut out = sinter_net::Request::get(&req.url, Destination::Other);
    let mut has_type = false;
    for (k, v) in &req.headers {
        if forbidden_header(k) || k.chars().any(|c| c.is_control()) || v.contains(['\r', '\n']) {
            continue;
        }
        has_type |= k.eq_ignore_ascii_case("content-type");
        out.headers.push((k.to_ascii_lowercase(), v.clone()));
    }
    if !matches!(method.as_str(), "GET" | "HEAD") {
        if let Some(body) = &req.body {
            if !has_type {
                out.headers.push((
                    "content-type".to_owned(),
                    "text/plain;charset=UTF-8".to_owned(),
                ));
            }
            out.body = Some(body.clone().into_bytes());
        } else {
            out.body = Some(Vec::new());
        }
        if let Ok(u) = Url::parse(&req.url) {
            out.headers
                .push(("origin".to_owned(), u.origin().ascii_serialization()));
        }
    }
    out.method = method;
    Ok(out)
}

/// Performs a script `fetch()` or XHR (blocking).
pub fn script_fetch(req: &FetchRequest) -> Result<FetchResponse, String> {
    let request = script_request(req)?;
    let result = runtime().block_on(async {
        let resp = session().send(request).await.map_err(|e| e.to_string())?;
        Ok(FetchResponse {
            url: resp.url.to_string(),
            status: resp.status,
            headers: resp
                .headers
                .iter()
                .filter(|(k, _)| k != "set-cookie" && k != "set-cookie2")
                .cloned()
                .collect(),
            body: resp.text(),
        })
    });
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
    while let Some(Ok((id, Some(css)))) = set.join_next().await {
        sheets.insert(id, css);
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
    use super::{FetchRequest, decode_data_url, document_request, script_request};
    use crate::browser::Submission;
    use sinter_render::forms::Post;

    #[test]
    fn script_requests_drop_forbidden_headers_and_set_origin() {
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
        };
        let out = script_request(&req).expect("allowed");
        assert_eq!(out.method, "POST");
        assert_eq!(out.body.as_deref(), Some(&b"{}"[..]));
        assert_eq!(
            out.headers,
            vec![
                ("x-token".to_owned(), "t".to_owned()),
                (
                    "content-type".to_owned(),
                    "text/plain;charset=UTF-8".to_owned()
                ),
                ("origin".to_owned(), "https://example.com".to_owned()),
            ]
        );
        let trace = FetchRequest {
            method: "TRACE".into(),
            ..req
        };
        assert!(script_request(&trace).is_err());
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
}
