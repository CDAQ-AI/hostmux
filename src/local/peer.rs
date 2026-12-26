//! Who is at the other end of a connection, as the kernel tells it.

use std::io;
use std::os::unix::net::UnixStream;

/// The user of the process that opened this connection. The caller cannot
/// choose what this answers.
pub(super) fn user(stream: &UnixStream) -> io::Result<u32> {
    #[cfg(target_os = "linux")]
    {
        use nix::sys::socket::{getsockopt, sockopt::PeerCredentials};
        Ok(getsockopt(stream, PeerCredentials)?.uid())
    }
    #[cfg(target_os = "macos")]
    {
        Ok(nix::unistd::getpeereid(stream)?.0.as_raw())
    }
}
