//! One HTTP exchange over an established (TLS) stream, HTTP/1.1 or HTTP/2.

use std::error::Error as StdError;
use std::io;

use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Bytes;
use hyper::client::conn::{http1, http2};
use hyper_util::rt::{TokioExecutor, TokioIo};
use tokio::io::{AsyncRead, AsyncWrite};

/// Bodies above this are rejected (protects against memory exhaustion).
pub const MAX_BODY: usize = 64 * 1024 * 1024;

pub type Request = hyper::Request<Full<Bytes>>;

#[derive(Debug)]
pub struct RawResponse {
    pub status: u16,
    /// Lower-case header names, in received order.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Finds the deepest `io::Error` kind in an error chain (hyper wraps socket errors).
pub fn io_kind(mut err: &(dyn StdError + 'static)) -> Option<io::ErrorKind> {
    loop {
        if let Some(e) = err.downcast_ref::<io::Error>() {
            return Some(e.kind());
        }
        err = err.source()?;
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct HttpError(#[source] pub Box<dyn StdError + Send + Sync>);

impl HttpError {
    pub fn io_kind(&self) -> Option<io::ErrorKind> {
        io_kind(self.0.as_ref())
    }
}

fn err(e: impl StdError + Send + Sync + 'static) -> HttpError {
    HttpError(Box::new(e))
}

/// An open HTTP connection that requests can be sent on.
pub enum Sender {
    H1(http1::SendRequest<Full<Bytes>>),
    H2(http2::SendRequest<Full<Bytes>>),
}

impl std::fmt::Debug for Sender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Sender::H1(_) => "Sender::H1",
            Sender::H2(_) => "Sender::H2",
        })
    }
}

impl Sender {
    /// Performs the HTTP handshake over `io` and drives the connection in the background.
    pub async fn handshake<S>(io: S, h2: bool) -> Result<Sender, HttpError>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let io = TokioIo::new(io);
        Ok(if h2 {
            let (tx, conn) = http2::handshake(TokioExecutor::new(), io)
                .await
                .map_err(err)?;
            tokio::spawn(async move {
                let _ = conn.await;
            });
            Sender::H2(tx)
        } else {
            let (tx, conn) = http1::handshake(io).await.map_err(err)?;
            tokio::spawn(async move {
                let _ = conn.await;
            });
            Sender::H1(tx)
        })
    }

    pub fn is_h2(&self) -> bool {
        matches!(self, Sender::H2(_))
    }

    /// The connection is still open. (An HTTP/1.1 sender is only pooled once its
    /// response has been read; `send` waits until it is ready.)
    pub fn is_usable(&self) -> bool {
        match self {
            Sender::H1(tx) => !tx.is_closed(),
            Sender::H2(tx) => !tx.is_closed(),
        }
    }

    /// A handle for one more concurrent request (HTTP/2 multiplexes; HTTP/1.1 does not).
    pub fn share(&self) -> Option<Sender> {
        match self {
            Sender::H2(tx) => Some(Sender::H2(tx.clone())),
            Sender::H1(_) => None,
        }
    }

    /// Sends `req` and reads the whole response.
    pub async fn send(&mut self, req: Request) -> Result<RawResponse, HttpError> {
        let resp = match self {
            Sender::H1(tx) => {
                tx.ready().await.map_err(err)?;
                tx.send_request(req).await.map_err(err)?
            }
            Sender::H2(tx) => {
                tx.ready().await.map_err(err)?;
                tx.send_request(req).await.map_err(err)?
            }
        };
        collect(resp).await
    }
}

/// Reads status, headers and the (size-limited) body of a response.
pub async fn collect(
    resp: hyper::Response<hyper::body::Incoming>,
) -> Result<RawResponse, HttpError> {
    let status = resp.status().as_u16();
    let headers = resp
        .headers()
        .iter()
        .map(|(k, v)| {
            (
                k.as_str().to_owned(),
                String::from_utf8_lossy(v.as_bytes()).into_owned(),
            )
        })
        .collect();
    let body = Limited::new(resp.into_body(), MAX_BODY)
        .collect()
        .await
        .map_err(HttpError)?
        .to_bytes()
        .to_vec();
    Ok(RawResponse {
        status,
        headers,
        body,
    })
}
