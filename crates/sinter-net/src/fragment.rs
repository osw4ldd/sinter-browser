//! TLS ClientHello fragmentation.
//!
//! SNI-filtering DPI boxes usually inspect only the first TLS record of a
//! connection and match the server name inside it. Re-framing the ClientHello
//! into several TLS records — one boundary splitting the hostname — and writing
//! each record as its own TCP segment defeats that, while staying valid TLS:
//! RFC 8446 §5.1 allows a handshake message to span multiple records.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

const HANDSHAKE: u8 = 0x16;
const CLIENT_HELLO: u8 = 0x01;

/// Byte range of the SNI hostname inside a ClientHello handshake message.
pub fn find_sni(hs: &[u8]) -> Option<(usize, usize)> {
    let get = |at: usize, n: usize| hs.get(at..at + n);
    let u16_at = |at: usize| get(at, 2).map(|b| usize::from(u16::from_be_bytes([b[0], b[1]])));
    if *hs.first()? != CLIENT_HELLO {
        return None;
    }
    let mut at = 4 + 2 + 32; // handshake header, legacy_version, random
    at += 1 + usize::from(*hs.get(at)?); // session id
    at += 2 + u16_at(at)?; // cipher suites
    at += 1 + usize::from(*hs.get(at)?); // compression methods
    let ext_end = at + 2 + u16_at(at)?;
    at += 2;
    while at + 4 <= ext_end {
        let ty = u16_at(at)?;
        let len = u16_at(at + 2)?;
        let body = at + 4;
        if ty == 0 {
            // server_name_list: u16 list len, u8 name type, u16 name len, name
            let name_len = u16_at(body + 3)?;
            let start = body + 5;
            get(start, name_len)?;
            return Some((start, name_len));
        }
        at = body + len;
    }
    None
}

/// Splits the first TLS record in `buf` if it is a ClientHello. Returns the
/// replacement records and how many bytes of `buf` they replace.
pub fn split_client_hello(buf: &[u8]) -> Option<(Vec<Vec<u8>>, usize)> {
    if buf.len() < 5 || buf[0] != HANDSHAKE {
        return None;
    }
    let len = usize::from(u16::from_be_bytes([buf[3], buf[4]]));
    let payload = buf.get(5..5 + len)?;
    if payload.first() != Some(&CLIENT_HELLO) {
        return None;
    }
    let mut cuts = vec![1]; // handshake type alone in the first record
    match find_sni(payload) {
        Some((start, n)) => cuts.push(start + n / 2), // split the hostname itself
        None => cuts.push(len / 2),
    }
    cuts.retain(|&c| c > 0 && c < len);
    cuts.dedup();
    let mut records = Vec::with_capacity(cuts.len() + 1);
    let mut from = 0;
    for to in cuts.into_iter().chain([len]) {
        let chunk = &payload[from..to];
        let mut rec = Vec::with_capacity(5 + chunk.len());
        rec.extend_from_slice(&buf[..3]);
        rec.extend_from_slice(&u16::try_from(chunk.len()).ok()?.to_be_bytes());
        rec.extend_from_slice(chunk);
        records.push(rec);
        from = to;
    }
    Some((records, 5 + len))
}

#[derive(Debug)]
enum State {
    /// Waiting for the first write (the ClientHello).
    Armed,
    /// Writing the replacement records one by one.
    Draining {
        records: Vec<Vec<u8>>,
        idx: usize,
        off: usize,
        consumed: usize,
    },
    Passthrough,
}

/// A stream that fragments the first ClientHello written through it.
#[derive(Debug)]
pub struct Fragmenting<S> {
    inner: S,
    state: State,
}

impl<S> Fragmenting<S> {
    pub fn new(inner: S, enabled: bool) -> Self {
        Fragmenting {
            inner,
            state: if enabled {
                State::Armed
            } else {
                State::Passthrough
            },
        }
    }

    pub fn get_ref(&self) -> &S {
        &self.inner
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Fragmenting<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Fragmenting<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let Fragmenting { inner, state } = self.get_mut();
        loop {
            match state {
                State::Armed => {
                    // rustls hands the complete ClientHello record to a single write.
                    // If it ever arrives split, fall back to sending it unmodified.
                    *state = match split_client_hello(buf) {
                        Some((records, consumed)) => State::Draining {
                            records,
                            idx: 0,
                            off: 0,
                            consumed,
                        },
                        None => State::Passthrough,
                    };
                }
                State::Draining {
                    records,
                    idx,
                    off,
                    consumed,
                } => {
                    // The caller retries with the same `buf` while we return Pending,
                    // so progress is tracked here and `consumed` reported once done.
                    while let Some(rec) = records.get(*idx) {
                        match Pin::new(&mut *inner).poll_write(cx, &rec[*off..]) {
                            Poll::Ready(Ok(0)) => {
                                return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
                            }
                            Poll::Ready(Ok(n)) => {
                                *off += n;
                                if *off == rec.len() {
                                    *idx += 1;
                                    *off = 0;
                                }
                            }
                            Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                            Poll::Pending => return Poll::Pending,
                        }
                    }
                    let n = *consumed;
                    *state = State::Passthrough;
                    return Poll::Ready(Ok(n));
                }
                State::Passthrough => return Pin::new(&mut *inner).poll_write(cx, buf),
            }
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::pki_types::ServerName;

    fn client_hello(host: &str) -> Vec<u8> {
        let config = crate::tls::client_config(&[b"h2"], None).unwrap();
        let mut conn =
            rustls::ClientConnection::new(config, ServerName::try_from(host.to_owned()).unwrap())
                .unwrap();
        let mut out = Vec::new();
        conn.write_tls(&mut out).unwrap();
        out
    }

    fn reassemble(records: &[Vec<u8>]) -> Vec<u8> {
        records.iter().flat_map(|r| r[5..].to_vec()).collect()
    }

    #[test]
    fn finds_sni_in_real_client_hello() {
        let hello = client_hello("blocked.example.org");
        let (start, len) = find_sni(&hello[5..]).unwrap();
        assert_eq!(&hello[5 + start..5 + start + len], b"blocked.example.org");
    }

    #[test]
    fn splits_hostname_across_records() {
        let hello = client_hello("blocked.example.org");
        let (records, consumed) = split_client_hello(&hello).unwrap();
        assert_eq!(consumed, hello.len());
        assert_eq!(records.len(), 3);
        for r in &records {
            assert_eq!(r[0], HANDSHAKE);
            assert_eq!(
                usize::from(u16::from_be_bytes([r[3], r[4]])),
                r.len() - 5,
                "valid record length"
            );
            assert!(
                !r.windows(19).any(|w| w == b"blocked.example.org"),
                "no record carries the full SNI"
            );
        }
        assert_eq!(
            reassemble(&records),
            hello[5..],
            "handshake bytes unchanged"
        );
    }

    #[test]
    fn ignores_non_handshake_data() {
        assert!(split_client_hello(b"\x17\x03\x03\x00\x01x").is_none());
        assert!(split_client_hello(b"\x16\x03").is_none());
    }

    #[tokio::test]
    async fn stream_writes_fragments_then_passes_through() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let hello = client_hello("blocked.example.org");
        let (a, mut b) = tokio::io::duplex(1 << 16);
        let mut f = Fragmenting::new(a, true);
        f.write_all(&hello).await.unwrap();
        f.write_all(b"after").await.unwrap();
        drop(f);
        let mut got = Vec::new();
        b.read_to_end(&mut got).await.unwrap();
        // Three records → hello + 2 extra headers.
        assert_eq!(got.len(), hello.len() + 10 + 5);
        assert!(got.ends_with(b"after"));
    }
}
