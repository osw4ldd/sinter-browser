//! Networking for sinter.
//!
//! WebKit counterpart: `Source/WebCore/platform/network` + the NetworkProcess.
//!
//! - [`dns`]: encrypted DNS (DoH RFC 8484 over HTTP/2, DoT RFC 7858) with
//!   server fallback; also fetches `HTTPS` records (RFC 9460) for ECH configs.
//! - [`transport`]: TCP connect, SOCKS5 / HTTP CONNECT proxies.
//! - [`fragment`]: TLS ClientHello fragmentation against SNI-based DPI.
//! - [`hpke`]: pure-Rust HPKE so rustls can do Encrypted Client Hello.
//! - [`session`]: the browser's HTTP client — block detection and automatic
//!   circumvention fallback, redirects, cookies, cache, content decoding.
#![forbid(unsafe_code)]

pub mod cache;
pub mod cookies;
pub mod dns;
pub mod fragment;
pub mod hpke;
mod http;
pub mod httpdate;
pub mod session;
pub mod tls;
pub mod transport;

pub use session::{Config, Destination, Diagnostics, Method, Request, Response, Session};
pub use url::Url;

/// Errors produced by the network layer.
#[derive(Debug, thiserror::Error)]
pub enum NetError {
    #[error("malformed DNS message: {0}")]
    Dns(&'static str),
    #[error("DNS server returned rcode {0}")]
    Rcode(u8),
    #[error("no addresses found for {0}")]
    NoAddress(String),
    #[error("all encrypted DNS servers failed for {host}: {last}")]
    DnsUnavailable { host: String, last: String },
    #[error("invalid url: {0}")]
    Url(String),
    #[error("i/o: {0}")]
    Io(#[from] std::io::Error),
    #[error("tls: {0}")]
    Tls(#[from] rustls::Error),
    #[error("http: {0}")]
    Http(String),
    #[error("proxy: {0}")]
    Proxy(String),
    #[error("timed out: {0}")]
    Timeout(&'static str),
    #[error("too many redirects")]
    TooManyRedirects,
    #[error("connection to {host} blocked ({attempts}); last error: {last}")]
    Blocked {
        host: String,
        attempts: String,
        last: String,
    },
}

/// The crypto provider used for every TLS connection (`ring`).
#[allow(deprecated)] // ring lacks post-quantum KEMs; aws-lc-rs needs a C toolchain (tracked in docs).
pub fn crypto_provider() -> std::sync::Arc<rustls::crypto::CryptoProvider> {
    std::sync::Arc::new(rustls::crypto::ring::default_provider())
}
