//! The browser's HTTP client.
//!
//! Every request runs through a *circumvention ladder*. Each rung is a way to
//! reach the server; when one fails in a way that looks like censorship, the
//! next rung is tried and the winner is remembered for the host:
//!
//! 1. **ECH** — if the host publishes an ECH config, the real server name is
//!    encrypted (only the provider's public name is visible).
//! 2. **Fragmented ClientHello** (+ECH when available) — defeats SNI-matching
//!    DPI that inspects only the first TLS record.
//! 3. **Direct** / **Fragmented** without ECH — when the server rejects ECH.
//! 4. **Proxy** (SOCKS5 / HTTP CONNECT, if configured) — for IP-level blocking
//!    or when local DNS resolution is impossible.
//!
//! Failure classification ([`BlockKind`]): connection timeouts/refusals at TCP
//! level mean the IP is unreachable, so the remaining direct rungs are skipped;
//! resets or silent drops during the TLS handshake point to SNI filtering;
//! certificate errors point to an intercepting middlebox (block page).

use std::collections::HashMap;
use std::fmt;
use std::io::{self, Read};
use std::net::SocketAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use http_body_util::Full;
use hyper::body::Bytes;
use rustls::client::EchStatus;
use rustls::pki_types::ServerName;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use url::Url;

use crate::cache::{self, HttpCache};
use crate::cookies::CookieJar;
use crate::dns::{Lookup, Resolver, Server};
use crate::fragment::Fragmenting;
use crate::transport::{self, Proxy};
use crate::{NetError, http, tls};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(8);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_REDIRECTS: usize = 10;

/// How a connection reached the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Method {
    Direct,
    Ech,
    Fragmented,
    FragmentedEch,
    Proxy,
}

impl Method {
    fn ech(self) -> bool {
        matches!(self, Method::Ech | Method::FragmentedEch)
    }

    fn fragments(self) -> bool {
        matches!(self, Method::Fragmented | Method::FragmentedEch)
    }

    pub fn label(self) -> &'static str {
        match self {
            Method::Direct => "Direct",
            Method::Ech => "Encrypted Client Hello",
            Method::Fragmented => "Fragmented ClientHello",
            Method::FragmentedEch => "Fragmented ClientHello + ECH",
            Method::Proxy => "Proxy",
        }
    }
}

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Why an attempt was considered blocked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockKind {
    Timeout,
    Reset,
    Refused,
    Unreachable,
    /// Certificate did not verify: typical of a block page served by a middlebox.
    Interception,
    EchRejected,
}

impl BlockKind {
    pub fn label(self) -> &'static str {
        match self {
            BlockKind::Timeout => "timed out",
            BlockKind::Reset => "connection reset",
            BlockKind::Refused => "connection refused",
            BlockKind::Unreachable => "unreachable",
            BlockKind::Interception => "certificate mismatch",
            BlockKind::EchRejected => "ECH rejected",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Connect,
    Handshake,
    Response,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FragmentPolicy {
    /// Fragment only after a plain attempt looked blocked.
    #[default]
    Auto,
    Always,
    Never,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub proxy: Option<Proxy>,
    pub fragment: FragmentPolicy,
    /// Use ECH when the host publishes a config.
    pub ech: bool,
    pub dns: Vec<Server>,
    /// Host → address pins that bypass DNS.
    pub hosts: HashMap<String, Vec<std::net::IpAddr>>,
    pub user_agent: String,
    pub accept_language: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            proxy: None,
            fragment: FragmentPolicy::Auto,
            ech: true,
            dns: Server::DEFAULT_CHAIN.to_vec(),
            hosts: HashMap::new(),
            user_agent: concat!(
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/605.1.15 (KHTML, like Gecko) Sinter/",
                env!("CARGO_PKG_VERSION")
            )
            .to_owned(),
            accept_language: "en-US,en;q=0.9".to_owned(),
        }
    }
}

/// What happened on the wire, for the shield popover.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Diagnostics {
    pub method: Option<Method>,
    /// Encrypted DNS server that resolved the host.
    pub dns: Option<&'static str>,
    pub remote: Option<SocketAddr>,
    pub tls_version: Option<&'static str>,
    pub alpn: Option<String>,
    pub ech_accepted: bool,
    /// Attempts that failed before the successful one.
    pub failed: Vec<(Method, BlockKind)>,
    /// Served from the HTTP cache (possibly after revalidation).
    pub cached: bool,
    /// Sent on a connection kept from an earlier request.
    pub reused: bool,
}

/// What a request is for; selects the `Accept` header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination {
    Document,
    Style,
    Image,
    Other,
}

/// A byte range counts the bytes on the wire, so it must be asked for uncompressed.
fn accept_encoding(headers: &[(String, String)]) -> &'static str {
    if headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("range")) {
        "identity"
    } else {
        "gzip, deflate, br"
    }
}

impl Destination {
    fn accept(self) -> &'static str {
        match self {
            Destination::Document => {
                "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8"
            }
            Destination::Style => "text/css,*/*;q=0.1",
            Destination::Image => {
                "image/webp,image/png,image/jpeg,image/gif,image/svg+xml,*/*;q=0.5"
            }
            Destination::Other => "*/*",
        }
    }
}

/// A request the browser sends ([`Session::send`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub url: String,
    /// Upper-case method name (`GET`, `POST`, …).
    pub method: String,
    /// Extra headers. The session sets `host`, `user-agent`, `accept-encoding`,
    /// `cookie` and `content-length` itself; callers must not pass those.
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub dest: Destination,
    /// Send the cookie jar's cookies and store the response's `Set-Cookie`
    /// (`false` for credentialless fetches and CORS preflights).
    pub credentials: bool,
    /// Follow redirects; when `false`, [`Session::send`] returns the `3xx`
    /// response and the caller continues with [`Request::redirect`].
    pub follow_redirects: bool,
}

impl Request {
    pub fn get(url: &str, dest: Destination) -> Self {
        Request {
            url: url.to_owned(),
            method: "GET".to_owned(),
            headers: Vec::new(),
            body: None,
            dest,
            credentials: true,
            follow_redirects: true,
        }
    }

    /// Applies the method and body rules of a `status` redirect to `url`:
    /// `303`, and `301`/`302` after a `POST`, continue as a `GET` without a
    /// body; `307`/`308` repeat the method and body (Fetch §4.4).
    pub fn redirect(&mut self, status: u16, url: &str) {
        self.url = url.to_owned();
        if status == 303 || (matches!(status, 301 | 302) && self.method == "POST") {
            if self.method != "HEAD" {
                self.method = "GET".to_owned();
            }
            self.body = None;
            self.headers.retain(|(k, _)| {
                !k.eq_ignore_ascii_case("content-type") && !k.eq_ignore_ascii_case("origin")
            });
        }
    }

    fn is_get(&self) -> bool {
        matches!(self.method.as_str(), "GET" | "HEAD")
    }
}

/// An idle connection kept for reuse.
#[derive(Debug)]
struct Pooled {
    sender: http::Sender,
    diag: Diagnostics,
    since: Instant,
}

/// Idle connections kept per host, and how long they stay idle.
const POOL_PER_HOST: usize = 6;
const POOL_HOSTS: usize = 128;
const POOL_IDLE: Duration = Duration::from_secs(90);

#[derive(Debug, Clone)]
pub struct Response {
    /// Final URL after redirects.
    pub url: Url,
    pub status: u16,
    /// Lower-case names. `content-encoding` is removed once the body is decoded.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub diag: Diagnostics,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        cache::header(&self.headers, name)
    }

    /// MIME type without parameters, lower-cased.
    pub fn mime(&self) -> Option<String> {
        self.header("content-type").map(|v| {
            v.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        })
    }

    /// Body decoded to text: BOM, then `Content-Type` charset, then a
    /// `<meta charset>` in the first 1024 bytes, else UTF-8.
    pub fn text(&self) -> String {
        let from_header = self.header("content-type").and_then(|ct| {
            ct.split(';').find_map(|p| {
                p.trim()
                    .strip_prefix("charset=")
                    .map(|c| c.trim_matches('"').to_owned())
            })
        });
        let label = from_header.or_else(|| sniff_meta_charset(&self.body));
        let enc = label
            .and_then(|l| encoding_rs::Encoding::for_label(l.as_bytes()))
            .unwrap_or(encoding_rs::UTF_8);
        enc.decode(&self.body).0.into_owned()
    }
}

fn sniff_meta_charset(body: &[u8]) -> Option<String> {
    let head = String::from_utf8_lossy(&body[..body.len().min(1024)]).to_ascii_lowercase();
    let at = head.find("charset=")? + "charset=".len();
    let label: String = head[at..]
        .trim_start_matches(['"', '\''])
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    (!label.is_empty()).then_some(label)
}

fn decode_body(headers: &mut Vec<(String, String)>, body: Vec<u8>) -> Result<Vec<u8>, NetError> {
    let enc = cache::header(headers, "content-encoding").map(|e| e.trim().to_ascii_lowercase());
    let limit = http::MAX_BODY as u64;
    let mut out = Vec::new();
    let res = match enc.as_deref() {
        None | Some("" | "identity") => return Ok(body),
        Some("gzip" | "x-gzip") => flate2::read::MultiGzDecoder::new(&body[..])
            .take(limit)
            .read_to_end(&mut out),
        Some("deflate") => {
            // "deflate" is zlib-wrapped per spec, but some servers send raw deflate.
            let r = flate2::read::ZlibDecoder::new(&body[..])
                .take(limit)
                .read_to_end(&mut out);
            if r.is_err() {
                out.clear();
                flate2::read::DeflateDecoder::new(&body[..])
                    .take(limit)
                    .read_to_end(&mut out)
            } else {
                r
            }
        }
        Some("br") => brotli_decompressor::Decompressor::new(&body[..], 4096)
            .take(limit)
            .read_to_end(&mut out),
        Some(other) => {
            return Err(NetError::Http(format!(
                "unsupported content-encoding {other}"
            )));
        }
    };
    res.map_err(|e| NetError::Http(format!("content decoding failed: {e}")))?;
    headers.retain(|(k, _)| k != "content-encoding" && k != "content-length");
    Ok(out)
}

enum AttemptError {
    Blocked {
        kind: BlockKind,
        stage: Stage,
        err: NetError,
    },
    Fatal(NetError),
}

fn classify(e: io::Error, method: Method, stage: Stage) -> AttemptError {
    let rustls_err = e
        .get_ref()
        .and_then(|i| i.downcast_ref::<rustls::Error>())
        .cloned();
    let kind = match (&rustls_err, e.kind()) {
        (Some(_), _) if method.ech() => Some(BlockKind::EchRejected),
        (Some(rustls::Error::InvalidCertificate(_)), _) => Some(BlockKind::Interception),
        (Some(_), _) => None,
        (None, io::ErrorKind::TimedOut) => Some(BlockKind::Timeout),
        (None, io::ErrorKind::ConnectionRefused) => Some(BlockKind::Refused),
        (None, io::ErrorKind::HostUnreachable | io::ErrorKind::NetworkUnreachable) => {
            Some(BlockKind::Unreachable)
        }
        (
            None,
            io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::BrokenPipe,
        ) => Some(BlockKind::Reset),
        // A silent close right after the ClientHello is a classic DPI response.
        (None, io::ErrorKind::UnexpectedEof) if stage == Stage::Handshake => Some(BlockKind::Reset),
        _ => None,
    };
    let err = match rustls_err {
        Some(r) => NetError::Tls(r),
        None => NetError::Io(e),
    };
    match kind {
        Some(kind) => AttemptError::Blocked { kind, stage, err },
        None => AttemptError::Fatal(err),
    }
}

/// The browser's network session. Cheap to share (`Arc<Session>`); all state
/// is behind short-lived locks never held across `.await`.
#[derive(Debug)]
pub struct Session {
    config: Config,
    resolver: Resolver,
    cookies: Mutex<CookieJar>,
    cache: Mutex<HttpCache>,
    /// Method that last worked per host.
    memo: Mutex<HashMap<String, Method>>,
    /// Idle connections by `host:port`.
    pool: Mutex<HashMap<String, Vec<Pooled>>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// HTTP is upgraded to HTTPS; other schemes are rejected.
fn https_url(url: Url) -> Result<Url, NetError> {
    match url.scheme() {
        "https" => Ok(url),
        "http" => {
            let mut u = url;
            u.set_scheme("https")
                .map_err(|_| NetError::Url("cannot upgrade to https".into()))?;
            if u.port() == Some(80) {
                let _ = u.set_port(None);
            }
            Ok(u)
        }
        s => Err(NetError::Url(format!("unsupported scheme {s}"))),
    }
}

impl Session {
    pub fn new(config: Config) -> Self {
        Session {
            resolver: Resolver::new(config.dns.clone()).with_overrides(config.hosts.clone()),
            config,
            cookies: Mutex::new(CookieJar::default()),
            cache: Mutex::new(HttpCache::default()),
            memo: Mutex::new(HashMap::new()),
            pool: Mutex::new(HashMap::new()),
        }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Persistent cookies to save, or `None` when they did not change since
    /// the last call (see [`CookieJar::export`]).
    pub fn export_cookies(&self) -> Option<String> {
        lock(&self.cookies).export(SystemTime::now())
    }

    /// Restores cookies saved with [`Session::export_cookies`].
    pub fn import_cookies(&self, text: &str) {
        lock(&self.cookies).import(text, SystemTime::now());
    }

    /// GET `url`, following redirects (HTTPS-only: `http:` is upgraded).
    pub async fn fetch(&self, url: &str, dest: Destination) -> Result<Response, NetError> {
        self.send(Request::get(url, dest)).await
    }

    /// Sends `req`, following redirects (HTTPS-only: `http:` is upgraded).
    /// `303`, and `301`/`302` after a `POST`, continue as a `GET` without a body;
    /// `307`/`308` repeat the method and body (Fetch §4.4).
    pub async fn send(&self, mut req: Request) -> Result<Response, NetError> {
        let mut url = https_url(Url::parse(&req.url).map_err(|e| NetError::Url(e.to_string()))?)?;
        for _ in 0..=MAX_REDIRECTS {
            let resp = self.one(&url, &req).await?;
            if req.follow_redirects
                && matches!(resp.status, 301 | 302 | 303 | 307 | 308)
                && let Some(location) = resp.header("location")
            {
                url = https_url(
                    url.join(location)
                        .map_err(|e| NetError::Url(e.to_string()))?,
                )?;
                req.redirect(resp.status, url.as_str());
                continue;
            }
            return Ok(resp);
        }
        Err(NetError::TooManyRedirects)
    }

    async fn one(&self, url: &Url, req: &Request) -> Result<Response, NetError> {
        let mut key = url.clone();
        key.set_fragment(None);
        let key = key.to_string();
        let cacheable = req.method == "GET";
        let mut conditional = req.headers.clone();
        let lookup = if cacheable {
            lock(&self.cache).lookup(&key, Instant::now())
        } else {
            cache::Lookup::Miss
        };
        match lookup {
            cache::Lookup::Fresh(e) => {
                return Ok(Response {
                    url: url.clone(),
                    status: e.status,
                    headers: e.headers,
                    body: e.body,
                    diag: Diagnostics {
                        cached: true,
                        ..Diagnostics::default()
                    },
                });
            }
            cache::Lookup::Stale {
                etag,
                last_modified,
            } => {
                if let Some(v) = etag {
                    conditional.push(("if-none-match".to_owned(), v));
                }
                if let Some(v) = last_modified {
                    conditional.push(("if-modified-since".to_owned(), v));
                }
            }
            cache::Lookup::Miss => {}
        }
        let revalidating = conditional.len() > req.headers.len();
        let out = Outgoing {
            method: &req.method,
            body: req.body.as_deref(),
            headers: &conditional,
            dest: req.dest,
            reuse: req.is_get(),
            cookies: req.credentials,
        };
        let mut resp = self.exchange(url, &out).await?;
        if req.credentials {
            let mut jar = lock(&self.cookies);
            let now = SystemTime::now();
            for (_, v) in resp.headers.iter().filter(|(k, _)| k == "set-cookie") {
                jar.store(url, v, now);
            }
        }
        if resp.status == 304
            && revalidating
            && let Some(e) = lock(&self.cache).revalidated(&key, &resp.headers, Instant::now())
        {
            resp.status = e.status;
            resp.headers = e.headers;
            resp.body = e.body;
            resp.diag.cached = true;
            return Ok(resp);
        }
        resp.body = decode_body(&mut resp.headers, std::mem::take(&mut resp.body))?;
        if cacheable {
            lock(&self.cache).store(&key, resp.status, &resp.headers, &resp.body, Instant::now());
        }
        Ok(resp)
    }

    /// An idle connection to `key` that can take a request now. HTTP/2
    /// connections stay in the pool (they multiplex); HTTP/1.1 ones are taken out.
    fn pooled(&self, key: &str) -> Option<(http::Sender, Diagnostics)> {
        let mut pool = lock(&self.pool);
        let list = pool.get_mut(key)?;
        let now = Instant::now();
        list.retain(|p| p.sender.is_usable() && now.duration_since(p.since) < POOL_IDLE);
        let found = list
            .iter()
            .position(|p| p.sender.is_h2())
            .or_else(|| list.len().checked_sub(1));
        let out = found.map(|i| {
            if let Some(shared) = list[i].sender.share() {
                (shared, list[i].diag.clone())
            } else {
                let p = list.remove(i);
                (p.sender, p.diag)
            }
        });
        if list.is_empty() {
            pool.remove(key);
        }
        out
    }

    /// Keeps a connection for reuse (HTTP/2: once; HTTP/1.1: after each response).
    fn keep(&self, key: &str, sender: http::Sender, diag: &Diagnostics) {
        if !sender.is_usable() {
            return;
        }
        let mut pool = lock(&self.pool);
        if !pool.contains_key(key) && pool.len() >= POOL_HOSTS {
            let now = Instant::now();
            pool.retain(|_, l| {
                l.retain(|p| p.sender.is_usable() && now.duration_since(p.since) < POOL_IDLE);
                !l.is_empty()
            });
            if pool.len() >= POOL_HOSTS {
                return;
            }
        }
        let list = pool.entry(key.to_owned()).or_default();
        if sender.is_h2() && list.iter().any(|p| p.sender.is_h2()) {
            return;
        }
        if list.len() < POOL_PER_HOST {
            list.push(Pooled {
                sender,
                diag: Diagnostics {
                    failed: Vec::new(),
                    cached: false,
                    ..diag.clone()
                },
                since: Instant::now(),
            });
        }
    }

    /// Sends on a pooled connection; `None` when there is none or it failed
    /// (the caller then opens a new one).
    async fn send_pooled(&self, url: &Url, key: &str, out: &Outgoing<'_>) -> Option<Response> {
        let (mut sender, diag) = self.pooled(key)?;
        let req = self.request(url, sender.is_h2(), out).ok()?;
        let raw = timeout(RESPONSE_TIMEOUT, sender.send(req))
            .await
            .ok()?
            .ok()?;
        if !sender.is_h2() {
            self.keep(key, sender, &diag);
        }
        Some(Response {
            url: url.clone(),
            status: raw.status,
            headers: raw.headers,
            body: raw.body,
            diag: Diagnostics {
                reused: true,
                ..diag
            },
        })
    }

    /// The ladder for `host`, with the method that last worked moved to the front.
    fn plan(&self, host: &str, lookup: Option<&Lookup>) -> Vec<Method> {
        use Method::*;
        let mut plan = Vec::new();
        if let Some(l) = lookup {
            let ech = self.config.ech && l.ech.is_some();
            match (self.config.fragment, ech) {
                (FragmentPolicy::Auto, true) => {
                    plan.extend([Ech, FragmentedEch, Direct, Fragmented])
                }
                (FragmentPolicy::Auto, false) => plan.extend([Direct, Fragmented]),
                (FragmentPolicy::Always, true) => plan.extend([FragmentedEch, Fragmented]),
                (FragmentPolicy::Always, false) => plan.push(Fragmented),
                (FragmentPolicy::Never, true) => plan.extend([Ech, Direct]),
                (FragmentPolicy::Never, false) => plan.push(Direct),
            }
        }
        if self.config.proxy.is_some() {
            plan.push(Proxy);
        }
        if let Some(m) = lock(&self.memo).get(host)
            && let Some(i) = plan.iter().position(|x| x == m)
        {
            let m = plan.remove(i);
            plan.insert(0, m);
        }
        plan
    }

    async fn exchange(&self, url: &Url, out: &Outgoing<'_>) -> Result<Response, NetError> {
        let host = url
            .host_str()
            .ok_or_else(|| NetError::Url("missing host".into()))?
            .to_owned();
        let key = format!("{host}:{}", url.port_or_known_default().unwrap_or(443));
        // Only idempotent requests reuse connections: a stale connection can fail
        // after the server got the request, and a POST must not be sent twice.
        if out.reuse
            && let Some(resp) = self.send_pooled(url, &key, out).await
        {
            return Ok(resp);
        }
        let lookup = self.resolver.lookup(&host).await;
        let plan = self.plan(&host, lookup.as_ref().ok());
        let lookup = match lookup {
            Ok(l) => Some(l),
            Err(e) if plan.is_empty() => return Err(e),
            Err(_) => None, // DNS unusable: the proxy resolves remotely
        };

        let mut failed = Vec::new();
        let mut last = None;
        let (mut skip_direct, mut skip_ech) = (false, false);
        for method in plan {
            if (method != Method::Proxy && skip_direct) || (method.ech() && skip_ech) {
                continue;
            }
            match self
                .attempt(url, &host, &key, method, lookup.as_ref(), out)
                .await
            {
                Ok(mut resp) => {
                    resp.diag.failed = failed;
                    resp.diag.dns = lookup.as_ref().map(|l| l.via);
                    if let Some(p) = lock(&self.pool).get_mut(&key) {
                        for c in p.iter_mut() {
                            c.diag.dns = resp.diag.dns;
                        }
                    }
                    lock(&self.memo).insert(host, method);
                    return Ok(resp);
                }
                Err(AttemptError::Blocked { kind, stage, err }) => {
                    failed.push((method, kind));
                    // Unreachable at TCP level: no TLS trick can help, only the proxy.
                    skip_direct |= stage == Stage::Connect;
                    skip_ech |= kind == BlockKind::EchRejected;
                    last = Some(err);
                }
                Err(AttemptError::Fatal(e)) => return Err(e),
            }
        }
        Err(NetError::Blocked {
            host,
            attempts: failed
                .iter()
                .map(|(m, k)| format!("{m}: {}", k.label()))
                .collect::<Vec<_>>()
                .join(", "),
            last: last.map_or_else(|| "no route".to_owned(), |e| e.to_string()),
        })
    }

    fn request(&self, url: &Url, h2: bool, out: &Outgoing<'_>) -> Result<http::Request, NetError> {
        let mut target = url.clone();
        target.set_fragment(None);
        let uri = if h2 {
            target.to_string()
        } else {
            format!(
                "{}{}",
                target.path(),
                target.query().map(|q| format!("?{q}")).unwrap_or_default()
            )
        };
        let method = hyper::Method::from_bytes(out.method.as_bytes())
            .map_err(|e| NetError::Http(e.to_string()))?;
        let mut b = hyper::Request::builder().method(method).uri(uri);
        if !h2 {
            let host = url.host_str().unwrap_or_default();
            let host = match url.port() {
                Some(p) => format!("{host}:{p}"),
                None => host.to_owned(),
            };
            b = b.header("host", host);
        }
        b = b
            .header("user-agent", &self.config.user_agent)
            .header(
                "accept",
                cache::header(out.headers, "accept").unwrap_or(out.dest.accept()),
            )
            .header("accept-language", &self.config.accept_language)
            .header("accept-encoding", accept_encoding(out.headers));
        if out.cookies
            && let Some(c) = lock(&self.cookies).header_for(url, SystemTime::now())
        {
            b = b.header("cookie", c);
        }
        for (k, v) in out.headers {
            if !k.eq_ignore_ascii_case("accept") {
                b = b.header(k.as_str(), v.as_str());
            }
        }
        let body = out.body.map_or_else(Bytes::new, Bytes::copy_from_slice);
        b.body(Full::new(body))
            .map_err(|e| NetError::Http(e.to_string()))
    }

    async fn attempt(
        &self,
        url: &Url,
        host: &str,
        key: &str,
        method: Method,
        lookup: Option<&Lookup>,
        out: &Outgoing<'_>,
    ) -> Result<Response, AttemptError> {
        let port = url.port_or_known_default().unwrap_or(443);
        let (tcp, remote) = match (method, lookup) {
            (Method::Proxy, _) => {
                let proxy =
                    self.config
                        .proxy
                        .as_ref()
                        .ok_or(AttemptError::Fatal(NetError::Proxy(
                            "not configured".into(),
                        )))?;
                (
                    proxy
                        .connect(host, port)
                        .await
                        .map_err(AttemptError::Fatal)?,
                    None,
                )
            }
            (_, Some(l)) => {
                let addrs: Vec<SocketAddr> = l
                    .addrs
                    .iter()
                    .map(|ip| SocketAddr::new(*ip, port))
                    .collect();
                let (s, a) = transport::connect_direct(&addrs)
                    .await
                    .map_err(|e| classify(e, method, Stage::Connect))?;
                (s, Some(a))
            }
            (_, None) => return Err(AttemptError::Fatal(NetError::NoAddress(host.to_owned()))),
        };

        let ech = if method.ech() {
            lookup.and_then(|l| l.ech.as_deref())
        } else {
            None
        };
        let config = tls::client_config(&[tls::ALPN_H2, tls::ALPN_HTTP11], ech)
            .map_err(AttemptError::Fatal)?;
        let name = ServerName::try_from(
            host.trim_start_matches('[')
                .trim_end_matches(']')
                .to_owned(),
        )
        .map_err(|e| AttemptError::Fatal(NetError::Url(e.to_string())))?;
        let stream = Fragmenting::new(tcp, method.fragments());
        let tls = match timeout(
            HANDSHAKE_TIMEOUT,
            TlsConnector::from(config).connect(name, stream),
        )
        .await
        {
            Err(_) => {
                return Err(AttemptError::Blocked {
                    kind: BlockKind::Timeout,
                    stage: Stage::Handshake,
                    err: NetError::Timeout("TLS handshake"),
                });
            }
            Ok(Err(e)) => return Err(classify(e, method, Stage::Handshake)),
            Ok(Ok(t)) => t,
        };
        let (_, conn) = tls.get_ref();
        let alpn = conn
            .alpn_protocol()
            .map(|p| String::from_utf8_lossy(p).into_owned());
        let tls_version = conn.protocol_version().map(|v| match v {
            rustls::ProtocolVersion::TLSv1_3 => "TLS 1.3",
            rustls::ProtocolVersion::TLSv1_2 => "TLS 1.2",
            _ => "TLS",
        });
        let ech_accepted = conn.ech_status() == EchStatus::Accepted;
        let h2 = alpn.as_deref() == Some("h2");
        let req = self.request(url, h2, out).map_err(AttemptError::Fatal)?;
        let exchange = async move {
            let mut sender = http::Sender::handshake(tls, h2).await?;
            let raw = sender.send(req).await?;
            Ok::<_, http::HttpError>((sender, raw))
        };
        let (sender, raw) = match timeout(RESPONSE_TIMEOUT, exchange).await {
            Err(_) => {
                return Err(AttemptError::Blocked {
                    kind: BlockKind::Timeout,
                    stage: Stage::Response,
                    err: NetError::Timeout("response"),
                });
            }
            Ok(Err(e)) => {
                return Err(match e.io_kind() {
                    Some(io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted) => {
                        AttemptError::Blocked {
                            kind: BlockKind::Reset,
                            stage: Stage::Response,
                            err: NetError::Http(e.to_string()),
                        }
                    }
                    _ => AttemptError::Fatal(NetError::Http(e.to_string())),
                });
            }
            Ok(Ok(r)) => r,
        };
        let diag = Diagnostics {
            method: Some(method),
            remote,
            tls_version,
            alpn,
            ech_accepted,
            ..Diagnostics::default()
        };
        self.keep(key, sender, &diag);
        Ok(Response {
            url: url.clone(),
            status: raw.status,
            headers: raw.headers,
            body: raw.body,
            diag,
        })
    }
}

/// The parts of a [`Request`] one exchange needs.
#[derive(Debug)]
struct Outgoing<'a> {
    method: &'a str,
    body: Option<&'a [u8]>,
    headers: &'a [(String, String)],
    dest: Destination,
    /// May use a pooled connection (idempotent requests only).
    reuse: bool,
    /// Send the jar's cookies.
    cookies: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_are_requested_uncompressed() {
        assert_eq!(accept_encoding(&[]), "gzip, deflate, br");
        let range = [("Range".to_owned(), "bytes=0-9".to_owned())];
        assert_eq!(accept_encoding(&range), "identity");
    }

    fn lookup(ech: bool) -> Lookup {
        Lookup {
            addrs: vec!["192.0.2.1".parse().unwrap()],
            ech: ech.then(|| vec![1]),
            via: "test",
        }
    }

    #[test]
    fn ladder_order() {
        use Method::*;
        let s = Session::new(Config::default());
        assert_eq!(s.plan("a", Some(&lookup(false))), vec![Direct, Fragmented]);
        assert_eq!(
            s.plan("a", Some(&lookup(true))),
            vec![Ech, FragmentedEch, Direct, Fragmented]
        );
        let p = Session::new(Config {
            proxy: Some("socks5://127.0.0.1:9050".parse().unwrap()),
            ..Config::default()
        });
        assert_eq!(
            p.plan("a", None),
            vec![Proxy],
            "DNS failure leaves only the proxy"
        );
        lock(&p.memo).insert("a".into(), Fragmented);
        assert_eq!(
            p.plan("a", Some(&lookup(false))),
            vec![Fragmented, Direct, Proxy],
            "remembered method first"
        );
    }

    #[test]
    fn classifies_failures() {
        let k = |e: io::Error, m, st| match classify(e, m, st) {
            AttemptError::Blocked { kind, .. } => Some(kind),
            AttemptError::Fatal(_) => None,
        };
        let io = |k: io::ErrorKind| io::Error::from(k);
        assert_eq!(
            k(
                io(io::ErrorKind::ConnectionReset),
                Method::Direct,
                Stage::Handshake
            ),
            Some(BlockKind::Reset)
        );
        assert_eq!(
            k(
                io(io::ErrorKind::UnexpectedEof),
                Method::Direct,
                Stage::Handshake
            ),
            Some(BlockKind::Reset)
        );
        assert_eq!(
            k(
                io(io::ErrorKind::UnexpectedEof),
                Method::Direct,
                Stage::Response
            ),
            None
        );
        assert_eq!(
            k(io(io::ErrorKind::TimedOut), Method::Direct, Stage::Connect),
            Some(BlockKind::Timeout)
        );
        let cert = io::Error::new(
            io::ErrorKind::InvalidData,
            rustls::Error::InvalidCertificate(rustls::CertificateError::NotValidForName),
        );
        assert_eq!(
            k(cert, Method::Direct, Stage::Handshake),
            Some(BlockKind::Interception)
        );
        let tls = io::Error::new(
            io::ErrorKind::InvalidData,
            rustls::Error::HandshakeNotComplete,
        );
        assert_eq!(
            k(tls, Method::Ech, Stage::Handshake),
            Some(BlockKind::EchRejected)
        );
    }

    #[test]
    fn decodes_gzip_and_charset() {
        use std::io::Write;
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all("Merhaba dünya".as_bytes()).unwrap();
        let mut headers = vec![("content-encoding".to_owned(), "gzip".to_owned())];
        let body = decode_body(&mut headers, gz.finish().unwrap()).unwrap();
        assert!(headers.is_empty());
        let r = Response {
            url: Url::parse("https://a.test/").unwrap(),
            status: 200,
            headers: vec![("content-type".into(), "text/html".into())],
            body,
            diag: Diagnostics::default(),
        };
        assert_eq!(r.text(), "Merhaba dünya");
        let latin = Response {
            body: b"<meta charset=windows-1254>\xFE".to_vec(),
            ..r
        };
        assert!(
            latin.text().ends_with('ş'),
            "Turkish legacy charset from <meta>"
        );
    }

    /// A fake DPI box: resets any connection whose first TLS record carries the
    /// whole SNI "blocked.test"; otherwise records what it saw and hangs up.
    #[tokio::test]
    async fn falls_back_to_fragmentation_when_sni_is_reset() {
        use tokio::io::AsyncReadExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let dpi = tokio::spawn(async move {
            let mut seen = Vec::new();
            for _ in 0..2 {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut head = [0u8; 5];
                s.read_exact(&mut head).await.unwrap();
                let mut rec = vec![0u8; usize::from(u16::from_be_bytes([head[3], head[4]]))];
                s.read_exact(&mut rec).await.unwrap();
                let whole_sni = rec.windows(12).any(|w| w == b"blocked.test");
                seen.push(whole_sni);
                if whole_sni {
                    #[allow(deprecated)] // zero linger never blocks; it is exactly the RST we want
                    s.set_linger(Some(Duration::ZERO)).unwrap(); // RST on drop
                }
            }
            seen
        });
        let config = Config {
            hosts: HashMap::from([(
                "blocked.test".to_owned(),
                vec!["127.0.0.1".parse().unwrap()],
            )]),
            ..Config::default()
        };
        let err = Session::new(config)
            .fetch(
                &format!("https://blocked.test:{port}/"),
                Destination::Document,
            )
            .await;
        assert_eq!(
            dpi.await.unwrap(),
            vec![true, false],
            "second attempt hid the SNI from the first record"
        );
        match err {
            Err(NetError::Blocked { attempts, .. }) => {
                assert!(
                    attempts.starts_with("Direct: connection reset, Fragmented ClientHello"),
                    "{attempts}"
                );
            }
            other => panic!("expected Blocked, got {other:?}"),
        }
    }

    #[test]
    fn upgrades_http() {
        assert_eq!(
            https_url(Url::parse("http://a.test:80/x").unwrap())
                .unwrap()
                .as_str(),
            "https://a.test/x"
        );
        assert!(https_url(Url::parse("ftp://a.test/").unwrap()).is_err());
    }
}
