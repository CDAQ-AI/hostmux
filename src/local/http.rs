//! The little of HTTP/1.1 that the local interface needs.
//!
//! One request on each connection, with its length given ahead. Everything else
//! is refused, so there is never a doubt about where a request ends.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

/// The most that a request line and its headers may take.
pub(super) const LONGEST_HEAD: usize = 8 * 1024;
/// The most that a request's body may take.
pub(super) const LONGEST_BODY: usize = 64 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Request {
    pub method: String,
    pub path: String,
    pub body: Vec<u8>,
}

/// Why there is no request to answer.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Unread {
    /// The caller went away. There is nobody to answer.
    Gone,
    /// It did not arrive in time.
    TooSlow,
    /// It is longer than a request may be.
    TooLong,
    /// It is not a request this server understands.
    Malformed(&'static str),
}

/// Reads one request, all of it within `limit`, however slowly it trickles in.
pub(super) fn read(stream: &UnixStream, limit: Duration) -> Result<Request, Unread> {
    let deadline = Instant::now() + limit;
    let mut bytes = Vec::new();
    let head = loop {
        if let Some(end) = find(&bytes, b"\r\n\r\n") {
            if end > LONGEST_HEAD {
                return Err(Unread::TooLong);
            }
            break end;
        }
        if bytes.len() > LONGEST_HEAD {
            return Err(Unread::TooLong);
        }
        more(stream, &mut bytes, deadline)?;
    };
    let body = bytes.split_off(head + 4);
    let (method, path, length) = parse_head(&bytes[..head])?;
    if length > LONGEST_BODY {
        return Err(Unread::TooLong);
    }
    let mut body = body;
    while body.len() < length {
        more(stream, &mut body, deadline)?;
    }
    if body.len() > length {
        return Err(Unread::Malformed("something follows the body"));
    }
    Ok(Request { method, path, body })
}

fn find(bytes: &[u8], wanted: &[u8]) -> Option<usize> {
    bytes
        .windows(wanted.len())
        .position(|window| window == wanted)
}

fn more(mut stream: &UnixStream, bytes: &mut Vec<u8>, deadline: Instant) -> Result<(), Unread> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(Unread::TooSlow);
    }
    // Some systems refuse this once the other end is closed. The read then
    // returns at once, so there is nothing to limit.
    let _ = stream.set_read_timeout(Some(left));
    let mut chunk = [0; 4096];
    match stream.read(&mut chunk) {
        Ok(0) => Err(Unread::Gone),
        Ok(count) => {
            bytes.extend_from_slice(&chunk[..count]);
            Ok(())
        }
        Err(error) => match error.kind() {
            io::ErrorKind::Interrupted => Ok(()),
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => Err(Unread::TooSlow),
            _ => Err(Unread::Gone),
        },
    }
}

fn parse_head(head: &[u8]) -> Result<(String, String, usize), Unread> {
    let head = std::str::from_utf8(head).map_err(|_| Unread::Malformed("the head is not text"))?;
    let mut lines = head.split("\r\n");
    let mut words = lines.next().unwrap_or_default().split(' ');
    let (Some(method), Some(path), Some("HTTP/1.1" | "HTTP/1.0"), None) =
        (words.next(), words.next(), words.next(), words.next())
    else {
        return Err(Unread::Malformed(
            "the first line is not an HTTP/1.1 request",
        ));
    };
    let mut length = None;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            return Err(Unread::Malformed("a header has no colon"));
        };
        if name.is_empty() || name.contains(|c: char| c.is_whitespace() || c.is_control()) {
            return Err(Unread::Malformed("a header's name is not a name"));
        }
        if name.eq_ignore_ascii_case("transfer-encoding") {
            return Err(Unread::Malformed(
                "the body must be sent with a Content-Length",
            ));
        }
        if name.eq_ignore_ascii_case("content-length") {
            let value = value.trim();
            let digits = !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit());
            if !digits || length.is_some() {
                return Err(Unread::Malformed("the Content-Length is not one number"));
            }
            // A number too large to hold is certainly too long.
            length = Some(value.parse().unwrap_or(usize::MAX));
        }
    }
    Ok((method.to_owned(), path.to_owned(), length.unwrap_or(0)))
}

const fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        413 => "Content Too Large",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
    }
}

/// Writes a whole answer, and takes in what is left of a request that was
/// refused unread: Linux resets a connection that is closed with something
/// unread in it, and the caller could then lose the answer.
pub(super) fn respond(mut stream: &UnixStream, status: u16, body: &[u8]) -> io::Result<()> {
    let mut answer = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n",
        reason(status),
        body.len()
    )
    .into_bytes();
    answer.extend_from_slice(body);
    stream.write_all(&answer)?;
    stream.set_nonblocking(true)?;
    let mut left = [0; 4096];
    for _ in 0..(LONGEST_HEAD + LONGEST_BODY) / left.len() {
        // An error is an empty socket or a caller that has gone.
        if !matches!(stream.read(&mut left), Ok(1..)) {
            break;
        }
    }
    Ok(())
}

/// Begins an answer that ends only with the connection.
pub(super) fn begin_stream(mut stream: &UnixStream) -> io::Result<()> {
    stream.write_all(
        b"HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\n\
          Cache-Control: no-store\r\nConnection: close\r\n\r\n",
    )
}
