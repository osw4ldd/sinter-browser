//! Page loading: the network session, local files and the built-in pages.
//!
//! Loads are blocking calls made from worker threads; they drive a shared
//! multi-threaded tokio runtime and a single [`Session`] (cookies, cache and
//! the per-host circumvention memory live there).

use std::collections::HashMap;
use std::sync::OnceLock;

use sinter_js::{FetchRequest, FetchResponse};
use sinter_net::session::{Destination, Diagnostics};
use sinter_net::{Config, NetError, Session, Url};
use sinter_render::Page;

use crate::browser::WELCOME_URL;

/// Built-in start page.
const WELCOME: &str = include_str!("../pages/welcome.html");
/// External stylesheets fetched per page (beyond this they are ignored).
const MAX_SHEETS: usize = 24;
/// Scripts executed per page (beyond this they are ignored).
const MAX_SCRIPTS: usize = 64;

static SESSION: OnceLock<Session> = OnceLock::new();
static USER_AGENT: OnceLock<String> = OnceLock::new();
static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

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
    pub scripts: Vec<String>,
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

/// Inline and external classic scripts in document order; external ones are
/// fetched concurrently. Scripts that fail to load are skipped, like browsers do.
async fn collect_scripts(page: &Page, location: &str) -> Vec<String> {
    let refs: Vec<_> = page.scripts().into_iter().take(MAX_SCRIPTS).collect();
    let mut out: Vec<Option<String>> = refs
        .iter()
        .map(|s| s.src.is_none().then(|| s.text.clone()))
        .collect();
    let mut set = tokio::task::JoinSet::new();
    if let Ok(base) = Url::parse(location) {
        for (i, s) in refs.iter().enumerate() {
            if let Some(src) = s.src.clone() {
                let base = base.clone();
                set.spawn(async move { (i, fetch_script(&base, &src).await) });
            }
        }
    }
    while let Some(joined) = set.join_next().await {
        if let Ok((i, text)) = joined {
            out[i] = text;
        }
    }
    out.into_iter().flatten().collect()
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

/// Performs a script `fetch()` (blocking). Only GET is supported for now.
pub fn script_fetch(req: &FetchRequest) -> Result<FetchResponse, String> {
    if req.method != "GET" {
        return Err(format!("{} requests are not supported yet", req.method));
    }
    runtime().block_on(async {
        let resp = session()
            .fetch(&req.url, Destination::Other)
            .await
            .map_err(|e| e.to_string())?;
        Ok(FetchResponse {
            url: resp.url.to_string(),
            status: resp.status,
            headers: resp.headers.clone(),
            body: resp.text(),
        })
    })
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

/// Loads `url` (blocking).
pub fn load(url: &str) -> Loaded {
    if url == WELCOME_URL {
        return Loaded {
            location: url.to_owned(),
            page: Page::new(WELCOME),
            diag: None,
            scripts: Vec::new(),
        };
    }
    runtime().block_on(async {
        let parsed = Url::parse(url);
        let (location, html, diag) = match parsed.as_ref().map(Url::scheme) {
            Ok("file") => match read_file(parsed.as_ref().expect("parsed")) {
                Ok(html) => (url.to_owned(), html, None),
                Err(e) => (url.to_owned(), error_page(url, &NetError::Url(e)), None),
            },
            Ok("https" | "http") => match session().fetch(url, Destination::Document).await {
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
    use super::decode_data_url;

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
