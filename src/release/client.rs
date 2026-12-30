//! The one place that asks where the releases are, and the check of what comes back.
//!
//! What it is given is worth nothing before it is checked: a login page of a network, a proxy
//! or whoever holds the address can answer anything.

use std::time::Duration;

use rustls::pki_types::SubjectPublicKeyInfoDer;
use rustls::pki_types::alg_id::{ECDSA_P256, ECDSA_SHA256};
use rustls::pki_types::pem::PemObject;
use ureq::http::Uri;

use super::{LIST, Place, Release, SIGNATURE, Version, program_name, read_list};
use crate::digest::sha256;
use crate::web::{agent, cryptography, printable};

/// The longest list or signature.
const LONGEST_TEXT: u64 = 64 * 1024;
/// The longest program.
const LONGEST_PROGRAM: u64 = 64 * 1024 * 1024;
/// How long one of the texts may take, and the program.
const TEXT_LIMIT: Duration = Duration::from_secs(30);
const QUICK_LIMIT: Duration = Duration::from_secs(4);
const PROGRAM_LIMIT: Duration = Duration::from_secs(900);
/// How often it may be sent on for one file. GitHub does it twice for the newest release.
const HOPS: usize = 4;

/// Said wherever something else than GitHub may have answered.
const NOT_GITHUB: &str = "A login page of this network or a proxy can be why. hostmux asks GitHub \
                          directly and uses no proxy";

/// The host of an address, with its port. A name before an `@` is kept, and makes it no host that
/// is known.
fn host_of(url: &Uri) -> &str {
    url.authority().map_or("", |it| it.as_str())
}

/// Where an answer sends whoever asked, if that is a place of the releases.
fn next(place: &Place, from: &Uri, to: &str) -> Option<Uri> {
    let site: Uri = place.site.parse().ok()?;
    let mut parts = to.parse::<Uri>().ok()?.into_parts();
    if parts.scheme.is_none() && parts.authority.is_none() {
        // A path at the same host.
        parts.scheme = from.scheme().cloned();
        parts.authority = from.authority().cloned();
    }
    let to = Uri::from_parts(parts).ok()?;
    let host = host_of(&to);
    let is_known = host == host_of(&site) || place.stores.iter().any(|it| it == host);
    (is_known && to.scheme() == site.scheme()).then_some(to)
}

/// Fetches one file, whole.
fn get(place: &Place, url: &str, longest: u64, limit: Duration) -> Result<Vec<u8>, String> {
    let name = url.rsplit('/').next().unwrap_or_default();
    let agent = agent(&place.site)?;
    let mut url: Uri = url
        .parse()
        .map_err(|_| format!("{name} has no address that can be used"))?;
    for _ in 0..=HOPS {
        let host = host_of(&url).to_owned();
        let failed = |error: ureq::Error| {
            let why = printable(&error.to_string());
            format!("{name} cannot be fetched from {host}: {why}. {NOT_GITHUB}")
        };
        let request = agent
            .get(url.clone())
            .config()
            .timeout_global(Some(limit))
            .build();
        let mut answer = request.call().map_err(failed)?;
        match answer.status().as_u16() {
            200 => {
                let body = answer.body_mut().with_config().limit(longest);
                return body.read_to_vec().map_err(failed);
            }
            301 | 302 | 303 | 307 | 308 => {
                let to = answer.headers().get("location");
                let to = to.and_then(|to| to.to_str().ok()).unwrap_or_default();
                url = next(place, &url, to).ok_or_else(|| {
                    format!(
                        "{name} was not fetched: {host} sent hostmux on to a place that is none of \
                         GitHub's for releases. {NOT_GITHUB}"
                    )
                })?;
            }
            404 => {
                return Err(format!(
                    "{host} has no {name} for that. There is no such release, or it is not whole"
                ));
            }
            status => {
                return Err(format!(
                    "{name} cannot be fetched: {host} answered with status {status}. {NOT_GITHUB}"
                ));
            }
        }
    }
    Err(format!(
        "{name} was not fetched: hostmux was sent on too often. {NOT_GITHUB}"
    ))
}

/// How the public key of a P-256 key begins in its usual form. The point follows.
const P256: [u8; 26] = [
    0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a,
    0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
];

/// Whether the holder of one of the keys signed the text. The error says that the keys
/// themselves are of no use.
pub(super) fn is_signed(text: &[u8], signature: &[u8], keys: &str) -> Result<bool, String> {
    let wrong = || "a key that this build checks releases with cannot be used".to_owned();
    let known = cryptography().signature_verification_algorithms;
    let mut known = known.all.iter();
    let algorithm = known
        .find(|it| it.public_key_alg_id() == ECDSA_P256 && it.signature_alg_id() == ECDSA_SHA256)
        .ok_or_else(wrong)?;
    let points = points(keys).filter(|points| !points.is_empty());
    let points = points.ok_or_else(wrong)?;
    let mut signs = points.iter();
    Ok(signs.any(|point| algorithm.verify_signature(point, text, signature).is_ok()))
}

/// The points of the keys in a text. `None` if one block is not a key that can be used, in the
/// form that `openssl` writes it: a bad paste makes the whole text useless, so that it is found
/// at once and not when the key is needed. `install.sh` reads its keys by the same rules, and a
/// test compares the two. Text outside a block is a comment.
pub(super) fn points(keys: &str) -> Option<Vec<Vec<u8>>> {
    const BEGIN: &str = "-----BEGIN PUBLIC KEY-----";
    const END: &str = "-----END PUBLIC KEY-----";
    let provider = cryptography();
    let mut groups = provider.kx_groups.iter();
    let group = groups.find(|group| group.name() == rustls::NamedGroup::secp256r1)?;
    let mut points = Vec::new();
    let mut lines = keys.strip_suffix('\n').unwrap_or(keys).split('\n');
    while let Some(line) = lines.next() {
        if !line.starts_with("-----") {
            continue;
        }
        let block = [line, lines.next()?, lines.next()?, lines.next()?];
        let [BEGIN, first, second, END] = block else {
            return None;
        };
        if (first.len(), second.len()) != (64, 60) {
            return None;
        }
        // The last letter has four bits that say nothing. `openssl` writes them as zero.
        if !matches!(
            second.strip_suffix("==")?.bytes().last()?,
            b'A' | b'Q' | b'g' | b'w'
        ) {
            return None;
        }
        let key = SubjectPublicKeyInfoDer::from_pem_slice(block.join("\n").as_bytes()).ok()?;
        let point = key.strip_prefix(P256.as_slice())?;
        // The point is on the curve, or nobody can agree on a secret with it.
        group.start().ok()?.complete(point).ok()?;
        points.push(point.to_vec());
    }
    Some(points)
}

pub(super) fn list(
    place: &Place,
    wanted: Option<Version>,
    is_quick: bool,
) -> Result<Release, String> {
    let base = match wanted {
        None => format!("{}/latest/download", place.site),
        Some(version) => format!("{}/download/v{version}", place.site),
    };
    let limit = if is_quick { QUICK_LIMIT } else { TEXT_LIMIT };
    let list = get(place, &format!("{base}/{LIST}"), LONGEST_TEXT, limit)?;
    let signature = get(place, &format!("{base}/{SIGNATURE}"), LONGEST_TEXT, limit)?;
    if !is_signed(&list, &signature, &place.keys)? {
        return Err(format!(
            "the release's list {LIST} is not signed with a key that this build knows, so nothing of \
             it is used. {NOT_GITHUB}. If the project has changed its key, the release notes say so, \
             and the installer of the new release has the new one"
        ));
    }
    let text = std::str::from_utf8(&list).map_err(|_| format!("{LIST} is no text"))?;
    let release = read_list(text).map_err(|why| format!("{LIST} cannot be used: {why}"))?;
    match wanted {
        Some(wanted) if wanted != release.version => Err(format!(
            "what was fetched as {wanted} is signed as {}, so it is not used",
            release.version
        )),
        _ => Ok(release),
    }
}

pub(super) fn program(place: &Place, release: &Release) -> Result<Vec<u8>, String> {
    let (version, name) = (release.version, program_name(release.version));
    let url = format!("{}/download/v{version}/{name}", place.site);
    let program = get(place, &url, LONGEST_PROGRAM, PROGRAM_LIMIT)?;
    match sha256(&program) == release.digest {
        true => Ok(program),
        false => Err(format!(
            "{name} is not the file that was signed, so it was not run and is not kept. Try again, \
             and tell the project if it stays so"
        )),
    }
}
