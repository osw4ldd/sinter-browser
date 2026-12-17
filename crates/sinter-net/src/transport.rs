//! TCP connections: direct (to DNS-resolved addresses) or through a proxy.

use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::str::FromStr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

use crate::NetError;

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(6);

/// An upstream proxy. Hostnames are sent to the proxy unresolved, so the local
/// network never sees a DNS query for the destination.
#[derive(Clone, PartialEq, Eq)]
pub enum Proxy {
    /// SOCKS5 (RFC 1928), optional username/password auth (RFC 1929).
    Socks5 {
        addr: String,
        auth: Option<(String, String)>,
    },
    /// HTTP `CONNECT` tunnel.
    Http { addr: String },
}

impl fmt::Debug for Proxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never print credentials.
        match self {
            Proxy::Socks5 { addr, auth } => write!(
                f,
                "socks5://{}{addr}",
                if auth.is_some() { "***@" } else { "" }
            ),
            Proxy::Http { addr } => write!(f, "http://{addr}"),
        }
    }
}

impl fmt::Display for Proxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

impl FromStr for Proxy {
    type Err = NetError;

    /// Accepts `socks5://[user:pass@]host:port`, `socks5h://…` and `http://host:port`.
    fn from_str(s: &str) -> Result<Self, NetError> {
        let bad = || {
            NetError::Proxy(format!(
                "unsupported proxy URL (use socks5:// or http://): {s}"
            ))
        };
        let (scheme, rest) = s.split_once("://").ok_or_else(bad)?;
        let rest = rest.trim_end_matches('/');
        let (auth, addr) = match rest.rsplit_once('@') {
            Some((cred, addr)) => {
                let (u, p) = cred.split_once(':').unwrap_or((cred, ""));
                (Some((u.to_owned(), p.to_owned())), addr)
            }
            None => (None, rest),
        };
        if !addr.contains(':') || addr.is_empty() {
            return Err(NetError::Proxy(format!("proxy needs host:port: {s}")));
        }
        match scheme.to_ascii_lowercase().as_str() {
            "socks5" | "socks5h" => Ok(Proxy::Socks5 {
                addr: addr.to_owned(),
                auth,
            }),
            "http" if auth.is_none() => Ok(Proxy::Http {
                addr: addr.to_owned(),
            }),
            _ => Err(bad()),
        }
    }
}

/// Connects to the first reachable address (each attempt bounded by
/// [`CONNECT_TIMEOUT`]). Returns the stream and the address used.
pub async fn connect_direct(addrs: &[SocketAddr]) -> io::Result<(TcpStream, SocketAddr)> {
    let mut last = io::Error::new(io::ErrorKind::NotFound, "no addresses");
    // Two addresses are enough to route around a single blocked/broken IP
    // without multiplying the wait when the whole service is blocked.
    for addr in addrs.iter().take(2) {
        match timeout(CONNECT_TIMEOUT, TcpStream::connect(addr)).await {
            Ok(Ok(s)) => {
                s.set_nodelay(true)?;
                return Ok((s, *addr));
            }
            Ok(Err(e)) => last = e,
            Err(_) => last = io::Error::new(io::ErrorKind::TimedOut, "connect timed out"),
        }
    }
    Err(last)
}

impl Proxy {
    fn addr(&self) -> &str {
        match self {
            Proxy::Socks5 { addr, .. } | Proxy::Http { addr } => addr,
        }
    }

    /// Opens a tunnel to `host:port` through the proxy.
    pub async fn connect(&self, host: &str, port: u16) -> Result<TcpStream, NetError> {
        let mut s = match timeout(CONNECT_TIMEOUT, TcpStream::connect(self.addr())).await {
            Ok(r) => r?,
            Err(_) => return Err(NetError::Timeout("proxy connect")),
        };
        s.set_nodelay(true)?;
        let handshake = async {
            match self {
                Proxy::Socks5 { auth, .. } => socks5(&mut s, host, port, auth.as_ref()).await,
                Proxy::Http { .. } => http_connect(&mut s, host, port).await,
            }
        };
        match timeout(CONNECT_TIMEOUT, handshake).await {
            Ok(r) => r?,
            Err(_) => return Err(NetError::Timeout("proxy handshake")),
        }
        Ok(s)
    }
}

async fn socks5(
    s: &mut TcpStream,
    host: &str,
    port: u16,
    auth: Option<&(String, String)>,
) -> Result<(), NetError> {
    let perr = |m: &str| NetError::Proxy(format!("socks5: {m}"));
    s.write_all(if auth.is_some() {
        &[5, 2, 0, 2]
    } else {
        &[5, 1, 0]
    })
    .await?;
    let mut reply = [0u8; 2];
    s.read_exact(&mut reply).await?;
    if reply[0] != 5 {
        return Err(perr("not a SOCKS5 server"));
    }
    match (reply[1], auth) {
        (0, _) => {}
        (2, Some((user, pass))) => {
            let (u, p) = (user.as_bytes(), pass.as_bytes());
            let ulen = u8::try_from(u.len()).map_err(|_| perr("username too long"))?;
            let plen = u8::try_from(p.len()).map_err(|_| perr("password too long"))?;
            let mut msg = vec![1, ulen];
            msg.extend_from_slice(u);
            msg.push(plen);
            msg.extend_from_slice(p);
            s.write_all(&msg).await?;
            s.read_exact(&mut reply).await?;
            if reply[1] != 0 {
                return Err(perr("authentication failed"));
            }
        }
        _ => return Err(perr("no acceptable authentication method")),
    }
    let name = host.trim_start_matches('[').trim_end_matches(']');
    let mut req = vec![5, 1, 0];
    match name.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => {
            req.push(1);
            req.extend_from_slice(&ip.octets());
        }
        Ok(std::net::IpAddr::V6(ip)) => {
            req.push(4);
            req.extend_from_slice(&ip.octets());
        }
        Err(_) => {
            req.push(3);
            req.push(u8::try_from(name.len()).map_err(|_| perr("hostname too long"))?);
            req.extend_from_slice(name.as_bytes());
        }
    }
    req.extend_from_slice(&port.to_be_bytes());
    s.write_all(&req).await?;
    let mut head = [0u8; 4];
    s.read_exact(&mut head).await?;
    if head[1] != 0 {
        let why = match head[1] {
            1 => "general failure",
            2 => "connection not allowed by ruleset",
            3 => "network unreachable",
            4 => "host unreachable",
            5 => "connection refused",
            6 => "TTL expired",
            _ => "request rejected",
        };
        return Err(perr(why));
    }
    let skip = match head[3] {
        1 => 4,
        4 => 16,
        3 => usize::from(s.read_u8().await?),
        _ => return Err(perr("bad address type in reply")),
    };
    let mut rest = vec![0u8; skip + 2];
    s.read_exact(&mut rest).await?;
    Ok(())
}

async fn http_connect(s: &mut TcpStream, host: &str, port: u16) -> Result<(), NetError> {
    let target = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    s.write_all(format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n").as_bytes())
        .await?;
    let mut buf = Vec::with_capacity(256);
    while !buf.ends_with(b"\r\n\r\n") {
        if buf.len() > 8192 {
            return Err(NetError::Proxy("http: oversized CONNECT response".into()));
        }
        buf.push(s.read_u8().await?);
    }
    let status_line =
        String::from_utf8_lossy(buf.split(|&b| b == b'\n').next().unwrap_or_default()).into_owned();
    match status_line.split_whitespace().nth(1) {
        Some(code) if code.starts_with('2') => Ok(()),
        _ => Err(NetError::Proxy(format!("http: {}", status_line.trim()))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn parses_proxy_urls() {
        assert_eq!(
            "socks5://127.0.0.1:9050".parse::<Proxy>().unwrap(),
            Proxy::Socks5 {
                addr: "127.0.0.1:9050".into(),
                auth: None
            }
        );
        let p: Proxy = "socks5h://u:p@proxy.test:1080/".parse().unwrap();
        assert_eq!(
            p,
            Proxy::Socks5 {
                addr: "proxy.test:1080".into(),
                auth: Some(("u".into(), "p".into()))
            }
        );
        assert_eq!(
            p.to_string(),
            "socks5://***@proxy.test:1080",
            "credentials are never displayed"
        );
        assert_eq!(
            "http://10.0.0.1:3128".parse::<Proxy>().unwrap(),
            Proxy::Http {
                addr: "10.0.0.1:3128".into()
            }
        );
        assert!("ftp://x:1".parse::<Proxy>().is_err());
        assert!("socks5://nohost".parse::<Proxy>().is_err());
    }

    /// Minimal SOCKS5 server: no auth, CONNECT by domain, then echoes.
    async fn fake_socks5() -> (String, tokio::task::JoinHandle<String>) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let h = tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut b = [0u8; 3];
            s.read_exact(&mut b).await.unwrap();
            assert_eq!(b, [5, 1, 0]);
            s.write_all(&[5, 0]).await.unwrap();
            let mut head = [0u8; 5];
            s.read_exact(&mut head).await.unwrap();
            assert_eq!(&head[..4], &[5, 1, 0, 3]);
            let mut name = vec![0u8; usize::from(head[4]) + 2];
            s.read_exact(&mut name).await.unwrap();
            let port = u16::from_be_bytes([name[name.len() - 2], name[name.len() - 1]]);
            let host = String::from_utf8(name[..name.len() - 2].to_vec()).unwrap();
            s.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await.unwrap();
            let mut ping = [0u8; 4];
            s.read_exact(&mut ping).await.unwrap();
            s.write_all(&ping).await.unwrap();
            format!("{host}:{port}")
        });
        (addr, h)
    }

    #[tokio::test]
    async fn socks5_tunnels_by_hostname() {
        let (addr, server) = fake_socks5().await;
        let proxy = Proxy::Socks5 { addr, auth: None };
        let mut s = proxy.connect("blocked.example", 443).await.unwrap();
        s.write_all(b"ping").await.unwrap();
        let mut back = [0u8; 4];
        s.read_exact(&mut back).await.unwrap();
        assert_eq!(&back, b"ping");
        assert_eq!(
            server.await.unwrap(),
            "blocked.example:443",
            "destination resolved by the proxy"
        );
    }

    #[tokio::test]
    async fn http_connect_tunnel_and_refusal() {
        for (reply, ok) in [
            ("HTTP/1.1 200 Connection established\r\n\r\n", true),
            ("HTTP/1.1 403 Forbidden\r\n\r\n", false),
        ] {
            let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = l.local_addr().unwrap().to_string();
            let server = tokio::spawn(async move {
                let (mut s, _) = l.accept().await.unwrap();
                let mut req = Vec::new();
                while !req.ends_with(b"\r\n\r\n") {
                    req.push(s.read_u8().await.unwrap());
                }
                s.write_all(reply.as_bytes()).await.unwrap();
                String::from_utf8(req).unwrap()
            });
            let r = Proxy::Http { addr }.connect("example.com", 443).await;
            assert_eq!(r.is_ok(), ok);
            assert!(
                server
                    .await
                    .unwrap()
                    .starts_with("CONNECT example.com:443 HTTP/1.1\r\n")
            );
        }
    }
}
