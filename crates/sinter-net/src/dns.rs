//! Encrypted DNS: DNS-over-HTTPS (RFC 8484, HTTP/2) and DNS-over-TLS (RFC 7858).
//!
//! The system resolver is never used. Servers are addressed by IP literal (no
//! bootstrap lookup) and tried in order until one answers; the last working
//! server is remembered. Besides A/AAAA the resolver asks for the `HTTPS`
//! record (RFC 9460), whose `ech` parameter enables Encrypted Client Hello.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::client::conn::http2;
use hyper_util::rt::{TokioExecutor, TokioIo};
use rustls::pki_types::ServerName;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::timeout;
use tokio_rustls::TlsConnector;

use crate::{NetError, http, tls, transport};

const QUERY_TIMEOUT: Duration = Duration::from_secs(5);
const MIN_TTL: u32 = 30;
const MAX_TTL: u32 = 600;

/// DNS record types we query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum RecordType {
    A = 1,
    Aaaa = 28,
    Https = 65,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    /// DNS-over-HTTPS (port 443, HTTP/2).
    Https,
    /// DNS-over-TLS (port 853).
    Tls,
}

/// An encrypted DNS server, addressed by IP so no bootstrap lookup is needed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Server {
    pub name: &'static str,
    pub ip: IpAddr,
    pub protocol: Protocol,
}

const fn v4(a: u8, b: u8, c: u8, d: u8) -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(a, b, c, d))
}

impl Server {
    pub const CLOUDFLARE_DOH: Server = Server {
        name: "Cloudflare DoH",
        ip: v4(1, 1, 1, 1),
        protocol: Protocol::Https,
    };
    pub const QUAD9_DOH: Server = Server {
        name: "Quad9 DoH",
        ip: v4(9, 9, 9, 9),
        protocol: Protocol::Https,
    };
    pub const GOOGLE_DOH: Server = Server {
        name: "Google DoH",
        ip: v4(8, 8, 8, 8),
        protocol: Protocol::Https,
    };
    pub const CLOUDFLARE_DOT: Server = Server {
        name: "Cloudflare DoT",
        ip: v4(1, 0, 0, 1),
        protocol: Protocol::Tls,
    };
    pub const QUAD9_DOT: Server = Server {
        name: "Quad9 DoT",
        ip: v4(149, 112, 112, 112),
        protocol: Protocol::Tls,
    };

    /// Default fallback chain: three DoH providers, then DoT (different port,
    /// different blocking profile).
    pub const DEFAULT_CHAIN: [Server; 5] = [
        Self::CLOUDFLARE_DOH,
        Self::QUAD9_DOH,
        Self::GOOGLE_DOH,
        Self::CLOUDFLARE_DOT,
        Self::QUAD9_DOT,
    ];

    fn port(&self) -> u16 {
        match self.protocol {
            Protocol::Https => 443,
            Protocol::Tls => 853,
        }
    }
}

// --- wire format -------------------------------------------------------------

/// Encodes a single-question recursive query.
pub fn encode_query(id: u16, name: &str, rtype: RecordType) -> Result<Vec<u8>, NetError> {
    let mut msg = Vec::with_capacity(17 + name.len());
    msg.extend_from_slice(&id.to_be_bytes());
    msg.extend_from_slice(&[0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0]); // RD, QDCOUNT=1
    for label in name.trim_end_matches('.').split('.') {
        let len = u8::try_from(label.len()).map_err(|_| NetError::Dns("label too long"))?;
        if len == 0 || len > 63 {
            return Err(NetError::Dns("invalid label length"));
        }
        msg.push(len);
        msg.extend_from_slice(label.as_bytes());
    }
    msg.push(0);
    msg.extend_from_slice(&(rtype as u16).to_be_bytes());
    msg.extend_from_slice(&1u16.to_be_bytes()); // class IN
    Ok(msg)
}

fn read_u16(buf: &[u8], at: usize) -> Result<u16, NetError> {
    buf.get(at..at + 2)
        .map(|b| u16::from_be_bytes([b[0], b[1]]))
        .ok_or(NetError::Dns("truncated"))
}

fn read_u32(buf: &[u8], at: usize) -> Result<u32, NetError> {
    buf.get(at..at + 4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or(NetError::Dns("truncated"))
}

/// Skips a (possibly compressed) domain name, returning the offset after it.
fn skip_name(buf: &[u8], mut at: usize) -> Result<usize, NetError> {
    loop {
        let len = *buf.get(at).ok_or(NetError::Dns("truncated name"))?;
        match len {
            0 => return Ok(at + 1),
            l if l & 0xC0 == 0xC0 => return Ok(at + 2),
            l => at += 1 + l as usize,
        }
    }
}

/// Answers extracted from one or more DNS responses.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Answers {
    pub addrs: Vec<IpAddr>,
    /// `ECHConfigList` from an HTTPS record's `ech` SvcParam.
    pub ech: Option<Vec<u8>>,
    /// ALPN ids advertised by the HTTPS record.
    pub alpn: Vec<String>,
    /// Smallest TTL seen.
    pub ttl: Option<u32>,
}

/// Parses an HTTPS/SVCB RDATA (RFC 9460 §2.2) into `out`.
fn parse_svcb(rdata: &[u8], out: &mut Answers) -> Result<(), NetError> {
    let priority = read_u16(rdata, 0)?;
    if priority == 0 {
        return Ok(()); // AliasMode: no parameters
    }
    let mut at = skip_name(rdata, 2)?;
    while at < rdata.len() {
        let key = read_u16(rdata, at)?;
        let len = usize::from(read_u16(rdata, at + 2)?);
        let val = rdata
            .get(at + 4..at + 4 + len)
            .ok_or(NetError::Dns("truncated SvcParam"))?;
        match key {
            1 => {
                let mut i = 0;
                while let Some(&n) = val.get(i) {
                    let id = val
                        .get(i + 1..i + 1 + usize::from(n))
                        .ok_or(NetError::Dns("bad alpn"))?;
                    out.alpn.push(String::from_utf8_lossy(id).into_owned());
                    i += 1 + usize::from(n);
                }
            }
            5 if !val.is_empty() => out.ech = Some(val.to_vec()),
            _ => {}
        }
        at += 4 + len;
    }
    Ok(())
}

/// Parses a DNS response into `out`. Returns the response ID.
pub fn decode_response(buf: &[u8], out: &mut Answers) -> Result<u16, NetError> {
    if buf.len() < 12 {
        return Err(NetError::Dns("short header"));
    }
    let id = read_u16(buf, 0)?;
    let rcode = buf[3] & 0x0F;
    if rcode != 0 {
        return Err(NetError::Rcode(rcode));
    }
    let qd = read_u16(buf, 4)?;
    let an = read_u16(buf, 6)?;
    let mut at = 12;
    for _ in 0..qd {
        at = skip_name(buf, at)? + 4;
    }
    for _ in 0..an {
        at = skip_name(buf, at)?;
        let rtype = read_u16(buf, at)?;
        let ttl = read_u32(buf, at + 4)?;
        let rdlen = usize::from(read_u16(buf, at + 8)?);
        let rdata = buf
            .get(at + 10..at + 10 + rdlen)
            .ok_or(NetError::Dns("truncated rdata"))?;
        let mut used = true;
        match (rtype, rdlen) {
            (1, 4) => out.addrs.push(IpAddr::V4(Ipv4Addr::new(
                rdata[0], rdata[1], rdata[2], rdata[3],
            ))),
            (28, 16) => {
                let mut o = [0u8; 16];
                o.copy_from_slice(rdata);
                out.addrs.push(IpAddr::V6(Ipv6Addr::from(o)));
            }
            (65, _) => parse_svcb(rdata, out)?,
            _ => used = false, // CNAME etc.: the recursive resolver already chased it.
        }
        if used {
            out.ttl = Some(out.ttl.map_or(ttl, |t| t.min(ttl)));
        }
        at += 10 + rdlen;
    }
    Ok(id)
}

// --- transports ----------------------------------------------------------------

const QUERIES: [RecordType; 3] = [RecordType::A, RecordType::Aaaa, RecordType::Https];

async fn exchange(server: &Server, name: &str) -> Result<Answers, NetError> {
    let addr = SocketAddr::new(server.ip, server.port());
    let (tcp, _) = transport::connect_direct(&[addr]).await?;
    let alpn: &[&[u8]] = match server.protocol {
        Protocol::Https => &[tls::ALPN_H2],
        Protocol::Tls => &[],
    };
    let connector = TlsConnector::from(tls::client_config(alpn, None)?);
    let mut stream = connector.connect(ServerName::from(server.ip), tcp).await?;
    let mut answers = Answers::default();
    match server.protocol {
        Protocol::Https => {
            let (tx, conn) = http2::handshake(TokioExecutor::new(), TokioIo::new(stream))
                .await
                .map_err(|e| NetError::Http(e.to_string()))?;
            tokio::spawn(async move {
                let _ = conn.await;
            });
            let uri = format!("https://{}/dns-query", server.ip);
            let requests = QUERIES.map(|ty| {
                let mut tx = tx.clone();
                let uri = uri.clone();
                async move {
                    // ID 0 makes responses cacheable by HTTP intermediaries (RFC 8484 §4.1).
                    let body = encode_query(0, name, ty)?;
                    let req = hyper::Request::post(uri)
                        .header("content-type", "application/dns-message")
                        .header("accept", "application/dns-message")
                        .body(Full::new(Bytes::from(body)))
                        .map_err(|e| NetError::Http(e.to_string()))?;
                    let resp = tx
                        .send_request(req)
                        .await
                        .map_err(|e| NetError::Http(e.to_string()))?;
                    let raw = http::collect(resp)
                        .await
                        .map_err(|e| NetError::Http(e.to_string()))?;
                    if raw.status != 200 {
                        return Err(NetError::Http(format!("DoH status {}", raw.status)));
                    }
                    Ok::<_, NetError>(raw.body)
                }
            });
            let [a, aaaa, https] = requests;
            let (a, aaaa, https) = tokio::join!(a, aaaa, https);
            decode_response(&a?, &mut answers)?;
            // AAAA/HTTPS are best-effort: IPv4 alone is enough to connect.
            if let Ok(b) = aaaa {
                let _ = decode_response(&b, &mut answers);
            }
            if let Ok(b) = https {
                let _ = decode_response(&b, &mut answers);
            }
        }
        Protocol::Tls => {
            // Pipeline all queries on one connection (RFC 7858 §3.3), matched by ID.
            let mut out = Vec::new();
            for (i, ty) in QUERIES.iter().enumerate() {
                let q = encode_query(i as u16 + 1, name, *ty)?;
                out.extend_from_slice(&(q.len() as u16).to_be_bytes());
                out.extend_from_slice(&q);
            }
            stream.write_all(&out).await?;
            let mut got_a = false;
            for _ in 0..QUERIES.len() {
                let len = usize::from(stream.read_u16().await?);
                let mut msg = vec![0u8; len];
                stream.read_exact(&mut msg).await?;
                let mut part = Answers::default();
                match decode_response(&msg, &mut part) {
                    Ok(1) => {
                        got_a = true;
                        merge(&mut answers, part);
                    }
                    Ok(_) => merge(&mut answers, part),
                    Err(e) if msg.get(..2) == Some(&[0, 1]) => return Err(e),
                    Err(_) => {}
                }
            }
            if !got_a {
                return Err(NetError::Dns("no A response"));
            }
        }
    }
    Ok(answers)
}

fn merge(into: &mut Answers, from: Answers) {
    into.addrs.extend(from.addrs);
    if into.ech.is_none() {
        into.ech = from.ech;
    }
    into.alpn.extend(from.alpn);
    into.ttl = match (into.ttl, from.ttl) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
}

// --- resolver ------------------------------------------------------------------

/// Result of resolving a host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lookup {
    pub addrs: Vec<IpAddr>,
    pub ech: Option<Vec<u8>>,
    /// Which server answered (or "literal"/"cache").
    pub via: &'static str,
}

/// Encrypted DNS resolver with server fallback and a TTL-bounded cache.
#[derive(Debug)]
pub struct Resolver {
    servers: Vec<Server>,
    /// Static host → address pins (like a hosts file); bypass DNS entirely.
    overrides: HashMap<String, Vec<IpAddr>>,
    preferred: AtomicUsize,
    cache: Mutex<HashMap<String, (Instant, Lookup)>>,
}

impl Default for Resolver {
    fn default() -> Self {
        Self::new(Server::DEFAULT_CHAIN.to_vec())
    }
}

impl Resolver {
    pub fn new(servers: Vec<Server>) -> Self {
        Resolver {
            servers,
            overrides: HashMap::new(),
            preferred: AtomicUsize::new(0),
            cache: Mutex::new(HashMap::new()),
        }
    }

    /// Pins hosts to fixed addresses (names are matched case-insensitively).
    pub fn with_overrides(mut self, overrides: HashMap<String, Vec<IpAddr>>) -> Self {
        self.overrides = overrides
            .into_iter()
            .map(|(k, v)| (k.to_ascii_lowercase(), v))
            .collect();
        self
    }

    /// Resolves `host`, trying each server in turn (starting from the last one
    /// that worked) until one answers.
    pub async fn lookup(&self, host: &str) -> Result<Lookup, NetError> {
        let host = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_ascii_lowercase();
        if let Ok(ip) = host.parse::<IpAddr>() {
            return Ok(Lookup {
                addrs: vec![ip],
                ech: None,
                via: "literal",
            });
        }
        if let Some(addrs) = self.overrides.get(&host) {
            return Ok(Lookup {
                addrs: addrs.clone(),
                ech: None,
                via: "hosts override",
            });
        }
        if let Some((expires, hit)) = self
            .cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&host)
            && *expires > Instant::now()
        {
            return Ok(hit.clone());
        }
        let n = self.servers.len();
        let start = self.preferred.load(Ordering::Relaxed);
        let mut last = NetError::NoAddress(host.clone());
        for k in 0..n {
            let i = (start + k) % n;
            let server = &self.servers[i];
            match timeout(QUERY_TIMEOUT, exchange(server, &host)).await {
                Ok(Ok(mut answers)) if !answers.addrs.is_empty() => {
                    self.preferred.store(i, Ordering::Relaxed);
                    // IPv4 first: the more reliable path on most networks.
                    answers.addrs.sort_by_key(|a| a.is_ipv6());
                    answers.addrs.dedup();
                    let lookup = Lookup {
                        addrs: answers.addrs,
                        ech: answers.ech,
                        via: server.name,
                    };
                    let ttl = answers.ttl.unwrap_or(MIN_TTL).clamp(MIN_TTL, MAX_TTL);
                    self.cache.lock().unwrap_or_else(|e| e.into_inner()).insert(
                        host.clone(),
                        (
                            Instant::now() + Duration::from_secs(u64::from(ttl)),
                            lookup.clone(),
                        ),
                    );
                    return Ok(lookup);
                }
                // A definite answer (e.g. NXDOMAIN) from a working server is final.
                Ok(Ok(_)) => return Err(NetError::NoAddress(host)),
                Ok(Err(e @ NetError::Rcode(_))) => return Err(e),
                Ok(Err(e)) => last = e,
                Err(_) => last = NetError::Timeout("DNS query"),
            }
        }
        Err(NetError::DnsUnavailable {
            host,
            last: last.to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(q: &[u8], answers: &[(u16, &[u8])]) -> Vec<u8> {
        let mut r = q.to_vec();
        r[2] = 0x81;
        r[3] = 0x80;
        r[7] = answers.len() as u8;
        for (ty, rdata) in answers {
            r.extend_from_slice(&[0xC0, 12]);
            r.extend_from_slice(&ty.to_be_bytes());
            r.extend_from_slice(&[0, 1, 0, 0, 1, 0x2C]); // IN, TTL 300
            r.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
            r.extend_from_slice(rdata);
        }
        r
    }

    #[test]
    fn encodes_query() {
        let q = encode_query(7, "example.com", RecordType::Https).unwrap();
        assert_eq!(&q[..2], &[0, 7]);
        assert_eq!(&q[12..], b"\x07example\x03com\x00\x00\x41\x00\x01");
        assert!(encode_query(0, "a..b", RecordType::A).is_err());
        assert!(encode_query(0, &"x".repeat(64), RecordType::A).is_err());
    }

    #[test]
    fn decodes_addresses_and_ttl() {
        let q = encode_query(0, "example.com", RecordType::A).unwrap();
        let r = response(&q, &[(1, &[93, 184, 216, 34]), (5, b"\x00")]);
        let mut out = Answers::default();
        decode_response(&r, &mut out).unwrap();
        assert_eq!(out.addrs, vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))]);
        assert_eq!(out.ttl, Some(300));
    }

    #[test]
    fn decodes_https_record_with_ech() {
        // priority 1, target ".", alpn=[h2,h3], ech=DEADBEEF
        let rdata = b"\x00\x01\x00\x00\x01\x00\x06\x02h2\x02h3\x00\x05\x00\x04\xDE\xAD\xBE\xEF";
        let q = encode_query(0, "crypto.cloudflare.com", RecordType::Https).unwrap();
        let mut out = Answers::default();
        decode_response(&response(&q, &[(65, rdata)]), &mut out).unwrap();
        assert_eq!(out.ech.as_deref(), Some(&[0xDE, 0xAD, 0xBE, 0xEF][..]));
        assert_eq!(out.alpn, vec!["h2", "h3"]);
    }

    #[test]
    fn surfaces_nxdomain() {
        let mut r = encode_query(0, "nope.invalid", RecordType::A).unwrap();
        r[3] = 0x83;
        assert!(matches!(
            decode_response(&r, &mut Answers::default()),
            Err(NetError::Rcode(3))
        ));
    }

    #[tokio::test]
    async fn literals_skip_dns() {
        let r = Resolver::new(vec![]);
        assert_eq!(
            r.lookup("[::1]").await.unwrap().addrs,
            vec!["::1".parse::<IpAddr>().unwrap()]
        );
        assert!(matches!(
            r.lookup("example.com").await,
            Err(NetError::DnsUnavailable { .. })
        ));
    }
}
