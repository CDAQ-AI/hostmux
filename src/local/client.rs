//! The host's own side of the local interface: one request, and its answer.

use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::Value;

/// How long an answer to a read may take.
pub(crate) const READ_LIMIT: Duration = Duration::from_secs(20);
/// How long an answer to a hold or a release may take: the coordinator asks each
/// marketplace, and may wait for it.
pub(crate) const CHANGE_LIMIT: Duration = Duration::from_secs(600);
/// The most that is read of an answer.
const LONGEST_ANSWER: u64 = 4 * 1024 * 1024;

/// Why there is no answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Silence {
    /// It was not asked, so nothing happened.
    NotAsked(String),
    /// It was asked, and may have done it.
    Unclear(String),
}

/// Asks the coordinator, and gives the status and the body of its answer.
///
/// # Errors
///
/// Says whether it can have done what it was asked all the same.
pub fn ask(
    socket: &Path,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> Result<(u16, Value), Silence> {
    let not_asked = |error: std::io::Error| {
        Silence::NotAsked(format!("the coordinator's socket cannot be used: {error}"))
    };
    let unclear = |why: String| Silence::Unclear(format!("the coordinator did not answer: {why}"));
    let mut stream = UnixStream::connect(socket).map_err(not_asked)?;
    let limit = match method {
        "GET" => READ_LIMIT,
        _ => CHANGE_LIMIT,
    };
    let until = Instant::now() + limit;
    stream
        .set_write_timeout(Some(READ_LIMIT))
        .map_err(not_asked)?;
    let body = body.map(Value::to_string).unwrap_or_default();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let sent = stream.write_all(request.as_bytes());
    // The sending side stays open: closing it would call the request back. An answer
    // may be there although not all of the request was taken.
    let mut answer = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        if let Some(answer) = understood(&answer) {
            return answer.map_err(unclear);
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() || answer.len() as u64 > LONGEST_ANSWER {
            return Err(unclear("it took too long".to_owned()));
        }
        // See `http::more` for why this may be refused.
        let _ = stream.set_read_timeout(Some(left));
        match stream.read(&mut chunk) {
            Ok(0) => {
                let why = sent.err().map(|error| error.to_string());
                return Err(unclear(
                    why.unwrap_or_else(|| "it closed the connection".to_owned()),
                ));
            }
            Ok(count) => answer.extend_from_slice(&chunk[..count]),
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(unclear(error.to_string())),
        }
    }
}

/// The answer, once all of it is there.
fn understood(bytes: &[u8]) -> Option<Result<(u16, Value), String>> {
    let wrong = || Some(Err("its answer cannot be understood".to_owned()));
    let end = bytes.windows(4).position(|it| it == b"\r\n\r\n")?;
    let Ok(head) = std::str::from_utf8(&bytes[..end]) else {
        return wrong();
    };
    let status = head.split(' ').nth(1).and_then(|it| it.parse().ok());
    let mut headers = head.lines().filter_map(|line| line.split_once(':'));
    let length = headers.find(|(name, _)| name.eq_ignore_ascii_case("content-length"));
    let length = length.and_then(|(_, value)| value.trim().parse::<usize>().ok());
    let (Some(status), Some(length)) = (status, length) else {
        return wrong();
    };
    let body = bytes[end + 4..].get(..length)?;
    match serde_json::from_slice(body) {
        Ok(body) => Some(Ok((status, body))),
        Err(_) => wrong(),
    }
}
