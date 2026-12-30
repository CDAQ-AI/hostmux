use std::io::Write;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use super::peer;
use crate::http::{LONGEST_BODY, LONGEST_HEAD, Request, Unread, read};

/// Sends these pieces one after another and closes.
fn sent(pieces: &[&[u8]]) -> Result<Request, Unread> {
    let (mut near, far) = UnixStream::pair().expect("a pair of sockets");
    std::thread::scope(|scope| {
        let writer = scope.spawn(move || {
            for piece in pieces {
                // The reader may have refused already.
                let _ = near.write_all(piece);
            }
        });
        let request = read(&far, Duration::from_secs(30));
        drop(far);
        writer.join().expect("no panic");
        request
    })
}

#[test]
fn a_request_is_read_however_it_is_cut() {
    let whole = b"POST /v1/holds HTTP/1.1\r\nHost: x\r\ncontent-LENGTH: 4\r\n\r\nbody";
    let expected = Request {
        method: "POST".to_owned(),
        path: "/v1/holds".to_owned(),
        headers: vec![
            ("Host".to_owned(), "x".to_owned()),
            ("content-LENGTH".to_owned(), "4".to_owned()),
        ],
        body: b"body".to_vec(),
    };
    for cut in 0..whole.len() {
        let (first, second) = whole.split_at(cut);
        let request = sent(&[first, second]);
        assert_eq!(request.as_ref(), Ok(&expected), "cut at {cut}");
    }
}

#[test]
fn a_request_with_two_meanings_is_refused() {
    for head in [
        "GET /",
        "GET / HTTP/2",
        "GET  / HTTP/1.1",
        "GET / HTTP/1.1 x",
        "GET / HTTP/1.1\r\nno colon",
        "GET / HTTP/1.1\r\n: nameless",
        "GET / HTTP/1.1\r\nA: b\r\n folded: c",
        "GET / HTTP/1.1\r\nContent-Length : 1",
        "GET / HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 1",
        "GET / HTTP/1.1\r\nContent-Length: +1",
        "GET / HTTP/1.1\r\nContent-Length: -1",
        "GET / HTTP/1.1\r\nContent-Length:",
        "GET / HTTP/1.1\r\nTransfer-Encoding: chunked",
    ] {
        let request = sent(&[head.as_bytes(), b"\r\n\r\n"]);
        assert!(matches!(request, Err(Unread::Malformed(_))), "{head:?}");
    }
    let extra = sent(&[b"POST / HTTP/1.1\r\nContent-Length: 1\r\n\r\nab"]);
    assert!(matches!(extra, Err(Unread::Malformed(_))));
    let binary = sent(&[b"GET /\xff HTTP/1.1\r\n\r\n"]);
    assert!(matches!(binary, Err(Unread::Malformed(_))));
}

#[test]
fn a_request_may_be_as_long_as_the_limits_and_no_longer() {
    let with_head = |length: usize| {
        let start = "GET / HTTP/1.1\r\nX: ";
        format!("{start}{}\r\n\r\n", "x".repeat(length - start.len()))
    };
    assert!(sent(&[with_head(LONGEST_HEAD).as_bytes()]).is_ok());
    let over = sent(&[with_head(LONGEST_HEAD + 1).as_bytes()]);
    assert_eq!(over, Err(Unread::TooLong));

    let head = |length| format!("POST / HTTP/1.1\r\nContent-Length: {length}\r\n\r\n");
    let body = vec![b'x'; LONGEST_BODY];
    let request = sent(&[head(LONGEST_BODY).as_bytes(), &body]);
    assert_eq!(request.map(|request| request.body), Ok(body));
    for length in ["65537", "99999999999999999999999999"] {
        let head = format!("POST / HTTP/1.1\r\nContent-Length: {length}\r\n\r\n");
        assert_eq!(sent(&[head.as_bytes()]), Err(Unread::TooLong));
    }
}

#[test]
fn a_caller_that_leaves_or_stalls_is_not_waited_for() {
    assert_eq!(sent(&[b"GET / HT"]), Err(Unread::Gone));
    let half = b"POST / HTTP/1.1\r\nContent-Length: 9\r\n\r\nhalf";
    assert_eq!(sent(&[half]), Err(Unread::Gone));

    let (near, far) = UnixStream::pair().expect("a pair of sockets");
    let stalled = read(&far, Duration::from_millis(20));
    assert_eq!(stalled, Err(Unread::TooSlow));
    drop(near);
}

#[test]
fn the_kernel_says_who_is_calling() {
    let (_near, far) = UnixStream::pair().expect("a pair of sockets");
    let user = peer::user(&far).expect("a user");
    assert_eq!(user, nix::unistd::geteuid().as_raw());
}

#[test]
fn a_caller_that_closes_its_sending_side_or_sends_more_has_left() {
    let (near, far) = UnixStream::pair().expect("a pair of sockets");
    assert!(peer::is_there(&far));
    near.shutdown(std::net::Shutdown::Write).expect("a half");
    assert!(!peer::is_there(&far));
    // What it sent would hide that it went.
    let (mut near, far) = UnixStream::pair().expect("a pair of sockets");
    near.write_all(b"\n").expect("a write");
    assert!(!peer::is_there(&far));
    let (near, far) = UnixStream::pair().expect("a pair of sockets");
    drop(near);
    assert!(!peer::is_there(&far));
}

/// A caller that reads a little now and then keeps no thread for longer than the limit.
#[test]
fn an_answer_has_a_limit_however_slowly_it_is_read() {
    let (ours, theirs) = UnixStream::pair().expect("two ends");
    let (stop, stopped) = std::sync::mpsc::channel::<()>();
    let reader = std::thread::spawn(move || {
        let mut stream = theirs;
        let mut few = [0; 1024];
        while stopped.recv_timeout(Duration::from_millis(20)).is_err() {
            if !matches!(std::io::Read::read(&mut stream, &mut few), Ok(1..)) {
                break;
            }
        }
    });
    let start = std::time::Instant::now();
    // At this pace it would take minutes.
    let long = vec![b'x'; 16 * 1024 * 1024];
    let sent = crate::http::respond(&ours, 200, &long, Duration::from_millis(300));
    assert!(sent.is_err());
    assert!(
        start.elapsed() < Duration::from_secs(20),
        "{:?}",
        start.elapsed()
    );
    let _ = stop.send(());
    drop(ours);
    reader.join().expect("the reader");
}
