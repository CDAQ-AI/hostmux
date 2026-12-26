//! Who is at the other end of a connection, as the kernel tells it.

use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;

use nix::errno::Errno;
use nix::sys::socket::{MsgFlags, recv};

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

/// Whether the caller still keeps its sending side open. One that closed it,
/// or both sides, or has died, is taken to have left: the system shows all
/// three alike.
pub(super) fn is_there(stream: &UnixStream) -> bool {
    let flags = MsgFlags::MSG_PEEK | MsgFlags::MSG_DONTWAIT;
    match recv(stream.as_raw_fd(), &mut [0], flags) {
        Ok(count) => count > 0,
        Err(error) => matches!(error, Errno::EAGAIN | Errno::EINTR),
    }
}
