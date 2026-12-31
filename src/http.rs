//! The little of HTTP/1.1 that the local interface and the web page need.
//!
//! One request on each connection, with its length given ahead. Everything else
//! is refused, so there is never a doubt about where a request ends.

use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

/// The most that a request line and its headers may take.
pub(crate) const LONGEST_HEAD: usize = 8 * 1024;
/// The most that a request's body may take.
pub(crate) const LONGEST_BODY: usize = 64 * 1024;

/// A connection that a request comes in on.
pub(crate) trait Stream {
    /// Limits how long the next read may wait.
    fn wait_at_most(&self, limit: Duration) -> io::Result<()>;
    /// Reads what is there.
    fn take(&self, into: &mut [u8]) -> io::Result<usize>;
    /// Limits how long the next write may wait.
    fn give_within(&self, limit: Duration) -> io::Result<()>;
    /// Writes what there is room for.
    fn give(&self, bytes: &[u8]) -> io::Result<usize>;
    /// Has no read wait from here on.
    fn never_wait(&self) -> io::Result<()>;
}

macro_rules! stream {
    ($kind:ty) => {
        impl Stream for $kind {
            fn wait_at_most(&self, limit: Duration) -> io::Result<()> {
                self.set_read_timeout(Some(limit))
            }

            fn take(&self, into: &mut [u8]) -> io::Result<usize> {
                let mut stream = self;
                stream.read(into)
            }

            fn give_within(&self, limit: Duration) -> io::Result<()> {
                self.set_write_timeout(Some(limit))
            }

            fn give(&self, bytes: &[u8]) -> io::Result<usize> {
                let mut stream = self;
                stream.write(bytes)
            }

            fn never_wait(&self) -> io::Result<()> {
                self.set_nonblocking(true)
            }
        }
    };
}

stream!(UnixStream);
stream!(TcpStream);

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Request {
    pub method: String,
    pub path: String,
    /// The headers in their order, with the names as they were sent.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    /// The one header of this name. `None` if there is none, or more than one: nobody can say
    /// then which of them was meant.
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        let mut all = self.headers.iter();
        let mut all = all
            .by_ref()
            .filter(|(known, _)| known.eq_ignore_ascii_case(name));
        let first = all.next()?;
        all.next().is_none().then_some(first.1.as_str())
    }

    /// Whether there is any header of this name.
    pub(crate) fn has_header(&self, name: &str) -> bool {
        let mut all = self.headers.iter();
        all.any(|(known, _)| known.eq_ignore_ascii_case(name))
    }
}

/// Why there is no request to answer.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Unread {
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
pub(crate) fn read(stream: &impl Stream, limit: Duration) -> Result<Request, Unread> {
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
    let (head, length) = parse_head(&bytes[..head])?;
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
    Ok(Request { body, ..head })
}

fn find(bytes: &[u8], wanted: &[u8]) -> Option<usize> {
    bytes
        .windows(wanted.len())
        .position(|window| window == wanted)
}

fn more(stream: &impl Stream, bytes: &mut Vec<u8>, deadline: Instant) -> Result<(), Unread> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(Unread::TooSlow);
    }
    // Some systems refuse this once the other end is closed. The read then
    // returns at once, so there is nothing to limit.
    let _ = stream.wait_at_most(left);
    let mut chunk = [0; 4096];
    match stream.take(&mut chunk) {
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

fn parse_head(head: &[u8]) -> Result<(Request, usize), Unread> {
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
    let mut headers = Vec::new();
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
        headers.push((name.to_owned(), value.trim().to_owned()));
    }
    let request = Request {
        method: method.to_owned(),
        path: path.to_owned(),
        headers,
        body: Vec::new(),
    };
    Ok((request, length.unwrap_or(0)))
}

const fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        303 => "See Other",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        413 => "Content Too Large",
        415 => "Unsupported Media Type",
        422 => "Unprocessable Content",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
    }
}

/// The most that is given to the system in one write.
const MOST_AT_ONCE: usize = 4096;

/// Writes all of it within `limit`, however slowly the caller reads.
pub(crate) fn write_all(stream: &impl Stream, mut bytes: &[u8], limit: Duration) -> io::Result<()> {
    let deadline = Instant::now() + limit;
    while !bytes.is_empty() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        // See `more` for why this may be refused.
        let _ = stream.give_within(left);
        // The system waits anew for each part that it takes of one long write, so a long one
        // would outlast its limit.
        match stream.give(&bytes[..bytes.len().min(MOST_AT_ONCE)]) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(count) => bytes = &bytes[count..],
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Writes a whole answer of JSON.
pub(crate) fn respond(
    stream: &impl Stream,
    status: u16,
    body: &[u8],
    limit: Duration,
) -> io::Result<()> {
    let headers = "Content-Type: application/json\r\nCache-Control: no-store\r\n";
    respond_with(stream, status, headers, body, limit)
}

/// Writes a whole answer with these headers, each with its end of a line, and
/// takes in what is left of a request that was refused unread: Linux resets a
/// connection that is closed with something unread in it, and the caller could
/// then lose the answer.
pub(crate) fn respond_with(
    stream: &impl Stream,
    status: u16,
    headers: &str,
    body: &[u8],
    limit: Duration,
) -> io::Result<()> {
    let mut answer = format!(
        "HTTP/1.1 {status} {}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n",
        reason(status),
        body.len()
    )
    .into_bytes();
    answer.extend_from_slice(body);
    write_all(stream, &answer, limit)?;
    stream.never_wait()?;
    let mut left = [0; 4096];
    for _ in 0..(LONGEST_HEAD + LONGEST_BODY) / left.len() {
        // An error is an empty socket or a caller that has gone.
        if !matches!(stream.take(&mut left), Ok(1..)) {
            break;
        }
    }
    Ok(())
}

/// Begins an answer that ends only with the connection, with these headers, each with its end of a
/// line.
pub(crate) fn begin_stream(stream: &impl Stream, headers: &str, limit: Duration) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\n\
         Cache-Control: no-store\r\n{headers}Connection: close\r\n\r\n"
    );
    write_all(stream, head.as_bytes(), limit)
}

/// Waits so long for the caller to go away. Whoever reads a stream has nothing more to say, so
/// anything else than silence is the end of it.
pub(crate) fn is_still_there(stream: &impl Stream, wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return true;
        }
        if stream.wait_at_most(left).is_err() {
            return false;
        }
        match stream.take(&mut [0]) {
            Ok(_) => return false,
            Err(error) => match error.kind() {
                io::ErrorKind::Interrupted
                | io::ErrorKind::WouldBlock
                | io::ErrorKind::TimedOut => {}
                _ => return false,
            },
        }
    }
}
