//! How the doubles end a connection, so that thousands of them do not use up the ports of the
//! computer that the tests run on.
//!
//! The system keeps the port of whoever hangs up first for a while, 30 seconds on a Mac, which has
//! 16,384 of them for everything that runs there. A client that is gone answers whatever still
//! comes with a reset, and then neither side keeps anything.

use std::io::{Read, Write};
use std::net::TcpStream;

/// For a connection whose other side has closed it, which is seen by a read that gives nothing.
pub fn after_the_client(stream: &mut TcpStream) {
    // Nobody reads it.
    let _ = stream.write_all(b"\n");
}

/// For one that was only made to wake the listener.
pub fn after_a_knock(mut stream: TcpStream) {
    let _ = stream.read(&mut [0]);
    after_the_client(&mut stream);
}
