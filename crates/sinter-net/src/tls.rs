//! rustls client configuration: Mozilla root store, ALPN and optional ECH.

use std::sync::{Arc, OnceLock};

use rustls::client::{EchConfig, EchMode};
use rustls::pki_types::EchConfigListBytes;
use rustls::{ClientConfig, RootCertStore};

use crate::NetError;

pub const ALPN_H2: &[u8] = b"h2";
pub const ALPN_HTTP11: &[u8] = b"http/1.1";

/// Mozilla's root store (webpki-roots). The OS store is not consulted, which
/// keeps verification identical on every platform and immune to locally
/// installed interception roots.
pub fn roots() -> Arc<RootCertStore> {
    static ROOTS: OnceLock<Arc<RootCertStore>> = OnceLock::new();
    ROOTS
        .get_or_init(|| {
            Arc::new(RootCertStore {
                roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
            })
        })
        .clone()
}

/// Builds a client config. With `ech` (an `ECHConfigList` from a DNS HTTPS
/// record) the real server name is encrypted and only the provider's public
/// name is visible on the wire; this implies TLS 1.3.
pub fn client_config(alpn: &[&[u8]], ech: Option<&[u8]>) -> Result<Arc<ClientConfig>, NetError> {
    let builder = ClientConfig::builder_with_provider(crate::crypto_provider());
    let builder = match ech {
        Some(list) => {
            let config = EchConfig::new(
                EchConfigListBytes::from(list.to_vec()),
                crate::hpke::ALL_SUITES,
            )?;
            builder.with_ech(EchMode::Enable(config))?
        }
        None => builder.with_safe_default_protocol_versions()?,
    };
    let mut config = builder
        .with_root_certificates(roots())
        .with_no_client_auth();
    config.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
    Ok(Arc::new(config))
}
