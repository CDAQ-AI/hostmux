//! How a page knows that it is still this server that answers it, and how its forms are read by
//! this server alone.
//!
//! When the server has ended, anybody on the machine can listen on its port, and a page that is
//! still open goes on asking there. The browser sends him the cookie by itself. So each page
//! holds a key of the server's that is never sent back. The page asks something new each time,
//! and only this server can answer it. What a form holds is sealed with the same key, so
//! whoever gets it in the server's place can read nothing in it.

use std::io;

use super::gate::{is_same, secret};
use crate::digest::hmac;

/// The header with what a page asks to have proven: 32 bytes that were never used before.
pub(super) const CHALLENGE: &str = "hostmux-challenge";

pub(super) struct Proof {
    key: String,
}

impl Proof {
    pub(super) fn new() -> io::Result<Self> {
        Ok(Self { key: secret()? })
    }

    /// For whole pages that are given to the session, and for nothing else.
    pub(super) fn key(&self) -> &str {
        &self.key
    }

    fn sign(&self, parts: &[&[u8]]) -> [u8; 32] {
        hmac(self.key.as_bytes(), &parts.concat())
    }

    /// Shows that this answer is this server's, and to this question. `None` if nothing fit was
    /// asked.
    pub(super) fn of(&self, challenge: &str, status: u16, body: &[u8]) -> Option<String> {
        is_fit(challenge).then(|| {
            let head = format!("answer\n{challenge}\n{status}\n");
            hex(&self.sign(&[head.as_bytes(), body]))
        })
    }

    /// The same for one event of a stream, by its place in it, so that none can be shown twice,
    /// left out or put before another one.
    pub(super) fn of_event(&self, challenge: &str, number: u64, event: &[u8]) -> String {
        let head = format!("event\n{challenge}\n{number}\n");
        hex(&self.sign(&[head.as_bytes(), event]))
    }

    /// Reads a form that a page sealed for this path: 16 bytes that were never used before, the
    /// form, and what shows that nobody changed either.
    pub(super) fn open(&self, path: &str, sealed: &str) -> Option<Vec<u8>> {
        let sealed = bytes(sealed)?;
        let (rest, tag) = sealed.split_at_checked(sealed.len().checked_sub(32)?)?;
        let (once, form) = rest.split_at_checked(16)?;
        let head = format!("form\n{path}\n");
        let expected = self.sign(&[head.as_bytes(), once, form]);
        if !is_same(&hex(&expected), &hex(tag)) {
            return None;
        }
        let blocks = form.chunks(32).enumerate();
        let opened = blocks.flat_map(|(at, block)| {
            let stream = self.sign(&[b"stream\n", once, at.to_string().as_bytes()]);
            let pairs = block.iter().zip(stream);
            pairs.map(|(one, other)| one ^ other).collect::<Vec<u8>>()
        });
        Some(opened.collect())
    }
}

/// Whether this is as long as a page asks it.
pub(super) fn is_fit(challenge: &str) -> bool {
    challenge.len() == 64 && challenge.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn bytes(hex: &str) -> Option<Vec<u8>> {
    if hex.len() % 2 != 0 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let pairs = (0..hex.len()).step_by(2);
    pairs
        .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).ok())
        .collect()
}
