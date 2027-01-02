//! The one HTTPS client, which the clients of Vast, of Clore.ai and of Lium and the fetch of a release are
//! made from.

#[cfg(test)]
mod tests;

use std::fs;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{RecvTimeoutError, sync_channel};

use ureq::Error;
use ureq::config::Config;
use ureq::http::Uri;
use ureq::tls::{Certificate, PemItem, RootCerts, TlsConfig};
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};

pub(crate) use crate::text::printable;
use crate::{VERSION, threads};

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
              cmake to build. ring is still maintained, and Vast and GitHub accept it. Whether \
              Clore.ai and Lium do was not tried"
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
    let connector = DefaultConnector::default();
    let names = Names { find, late: &LATE };
    Ok(ureq::Agent::with_parts(config.build(), connector, names))
}

/// How many lookups of a name may go on that nobody waits for any more, before no other begins.
const MOST_LATE: usize = 16;

/// Those of the whole process.
static LATE: AtomicUsize = AtomicUsize::new(0);

/// How a name is looked up, which cannot be stopped and may take as long as the system likes.
type Find = fn(&Uri, &Config) -> Result<ResolvedSocketAddrs, Error>;

fn find(uri: &Uri, config: &Config) -> Result<ResolvedSocketAddrs, Error> {
    // Without a limit ureq looks it up right here and starts no thread.
    DefaultResolver::default().resolve(uri, config, NextTimeout::default())
}

/// Looks names up on threads that are not detached. ureq's own way detaches one for each request
/// that has a limit, and `src/threads.rs` says what is wrong with that.
///
/// `ureq::unversioned` can change with any minor version of ureq. If it does, this does not
/// compile, or the tests see that ureq goes another way.
#[derive(Debug)]
struct Names {
    find: Find,
    late: &'static AtomicUsize,
}

impl Resolver for Names {
    fn resolve(
        &self,
        uri: &Uri,
        config: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, Error> {
        // A name server that hangs must not pile up threads. The request fails at once then, and
        // nothing was sent. The next one goes on as soon as one of those lookups has ended.
        if self.late.load(Ordering::SeqCst) >= MOST_LATE {
            let why = format!("{MOST_LATE} earlier lookups of a name have not ended");
            return Err(Error::Io(io::Error::other(why)));
        }
        let (send, receive) = sync_channel(1);
        let (find, uri, config) = (self.find, uri.clone(), config.clone());
        // Whoever of the two is first here, the lookup or the limit, sets it.
        let (is_settled, late) = (Arc::new(AtomicBool::new(false)), self.late);
        let theirs = is_settled.clone();
        threads::start("name", move || {
            let found = find(&uri, &config);
            if theirs.swap(true, Ordering::SeqCst) {
                late.fetch_sub(1, Ordering::SeqCst);
            }
            // Nobody is listening once the limit has passed.
            let _ = send.send(found);
        })?;
        match receive.recv_timeout(*timeout.after) {
            Ok(found) => found,
            Err(RecvTimeoutError::Timeout) => {
                late.fetch_add(1, Ordering::SeqCst);
                if is_settled.swap(true, Ordering::SeqCst) {
                    late.fetch_sub(1, Ordering::SeqCst);
                }
                Err(Error::Timeout(timeout.reason))
            }
            Err(RecvTimeoutError::Disconnected) => Err(Error::Io(io::Error::other(
                "the lookup of the name broke off",
            ))),
        }
    }
}
