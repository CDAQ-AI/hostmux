//! The one HTTPS client, which the adapter for Vast and the fetch of a release are made from.

use std::fs;
use std::sync::Arc;

use ureq::tls::{Certificate, PemItem, RootCerts, TlsConfig};

use crate::VERSION;
pub(crate) use crate::text::printable;

/// The files in which the common Linux distributions, and macOS, keep the
/// certificates they trust.
const TRUSTED: &[&str] = &[
    "/etc/ssl/certs/ca-certificates.crt",
    "/etc/pki/tls/certs/ca-bundle.crt",
    "/etc/ssl/ca-bundle.pem",
    "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
    "/etc/ssl/cert.pem",
];

fn trusted() -> Result<Vec<Certificate<'static>>, String> {
    let bundle = TRUSTED
        .iter()
        .find_map(|path| fs::read(path).ok())
        .ok_or_else(|| format!("no trusted certificates in any of {}", TRUSTED.join(", ")))?;
    let found: Vec<_> = ureq::tls::parse_pem(&bundle)
        .filter_map(|item| match item {
            Ok(PemItem::Certificate(certificate)) => Some(certificate),
            _ => None,
        })
        .collect();
    if found.is_empty() {
        return Err("the system's file of trusted certificates holds none".to_owned());
    }
    Ok(found)
}

#[expect(
    deprecated,
    reason = "rustls prefers a provider with post-quantum key exchange, whose C library needs \
              cmake to build. ring is still maintained and Vast and GitHub accept it"
)]
pub(crate) fn cryptography() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// A client for one address. One without TLS is for tests, whose doubles have none.
///
/// # Errors
///
/// Fails if this machine has no certificates to trust.
pub(crate) fn agent(address: &str) -> Result<ureq::Agent, String> {
    let is_secure = address.starts_with("https:");
    let mut config = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .https_only(is_secure)
        // A key goes where it was meant to and is not carried on to anywhere else.
        .max_redirects(0)
        .max_redirects_will_error(false)
        .proxy(None)
        .user_agent(format!("hostmux/{VERSION}"));
    if is_secure {
        let tls = TlsConfig::builder()
            .root_certs(RootCerts::from(trusted()?))
            .unversioned_rustls_crypto_provider(cryptography())
            .build();
        config = config.tls_config(tls);
    }
    Ok(config.build().new_agent())
}
