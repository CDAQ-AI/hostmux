use std::fs::File;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use nix::pty::openpty;
use nix::sys::termios::{LocalFlags, SetArg, tcgetattr, tcsetattr};

use super::answers::{self, date, price};
use super::person::{ask_unseen, put_back, read_line, read_unseen, remember};
use super::{absolute, options};

#[test]
fn prices_and_dates_stay_as_they_were_written() {
    for text in ["0.10", "1", "999.9999", "0.0001"] {
        assert_eq!(price(text).as_deref(), Some(text));
    }
    for text in [
        "", "0", "0.0", "1000", "-1", "1e2", "0,42", "$1", ".5", "1.", "1.23456", "1.2.3",
    ] {
        assert_eq!(price(text), None, "{text}");
    }
    assert_eq!(date(" 2028-02-29 ").as_deref(), Some("2028-02-29"));
    for text in [
        "",
        "2027-02-29",
        "2027-13-01",
        "01-02-2027",
        "2027-3-1",
        "tomorrow",
    ] {
        assert_eq!(date(text), None, "{text}");
    }
}

#[test]
fn a_line_has_to_end_to_count() {
    let mut input = &b"yes\nno"[..];
    assert_eq!(
        read_line(&mut input).expect("a line").as_deref(),
        Some("yes")
    );
    // A yes whose Return never came is none.
    assert_eq!(read_line(&mut input).expect("no line"), None);
}

#[test]
fn an_unseen_line_minds_the_keys_of_a_terminal() {
    let read = |bytes: &[u8]| read_unseen(&mut &*bytes).expect("a line");
    assert_eq!(read(b"key\r").as_deref(), Some("key"));
    assert_eq!(read(b"kex\x7fy\n").as_deref(), Some("key"));
    assert_eq!(read(b"wrong\x15key\n").as_deref(), Some("key"));
    assert_eq!(read(b"ke\x03y\n"), None);
    assert_eq!(read(b"key\x04"), None);
    assert_eq!(read(b"key"), None);
    let long = [b'x'; 5000];
    assert!(read_unseen(&mut &long[..]).is_err());
    let error = read_unseen(&mut &b"\xffkey\n"[..]).expect_err("no text");
    assert!(!error.to_string().contains("key"));
}

/// The three that a question for a key takes off a terminal.
fn usual() -> LocalFlags {
    LocalFlags::ECHO | LocalFlags::ICANON | LocalFlags::ISIG
}

fn flags(file: &File) -> LocalFlags {
    tcgetattr(file).expect("its settings").local_flags & usual()
}

/// Types into a terminal of its own once that is silent, and gives what was read there. Fails
/// after the limit, and never waits for ever: a test that fails beside this one puts the terminal
/// back through the hook, and what is typed then does not reach whoever asks.
fn typed_unseen(
    typed: &[u8],
    limit: Duration,
    meanwhile: fn(),
) -> Result<Option<String>, &'static str> {
    let pair = openpty(None, None).expect("a terminal of the test's own");
    let (mut master, slave) = (File::from(pair.master), File::from(pair.slave));
    assert_eq!(flags(&slave), usual());
    let until = Instant::now() + limit;
    let (tell, told) = channel();
    std::thread::scope(|scope| {
        let slave = &slave;
        let asks = scope.spawn(move || tell.send(ask_unseen(slave)));
        let mut types = || {
            // What is typed before the terminal is silent would be dropped.
            while flags(slave) == usual() {
                if Instant::now() > until {
                    return Err("the terminal was not silent");
                }
                std::thread::yield_now();
            }
            // Not one of the three is left on. The first would show the key.
            let left = flags(slave);
            meanwhile();
            std::io::Write::write_all(&mut master, typed).expect("typed");
            let rest = until.saturating_duration_since(Instant::now());
            let line = told.recv_timeout(rest);
            let line = line.map_err(|_| "what was typed was not read")?;
            Ok((line.expect("a line"), left, flags(slave)))
        };
        let seen = types();
        // Without its other end, nobody reads from it any more.
        drop(master);
        let _ = asks.join().expect("no panic");
        let (line, left, after) = seen?;
        assert_eq!((left, after), (LocalFlags::empty(), usual()));
        Ok(line)
    })
}

/// F7: whatever ends the question, the terminal shows what is typed again.
#[test]
fn the_terminal_is_put_back() {
    let limit = Duration::from_secs(20);
    let key = typed_unseen(b"secret-key\r", limit, || ());
    assert_eq!(key, Ok(Some("secret-key".to_owned())));
    assert_eq!(typed_unseen(b"sec\x03", limit, || ()), Ok(None));
    // As if another test had failed at this moment. This one ends all the same.
    let disturbed = typed_unseen(b"sec\x03", Duration::from_secs(1), put_back);
    assert!(disturbed.is_err(), "{disturbed:?}");

    let pair = openpty(None, None).expect("a terminal of the test's own");
    let slave = File::from(pair.slave);
    // In a release a panic drops nothing, so it is not by the drop that the
    // terminal is put back here.
    let before = tcgetattr(&slave).expect("its settings");
    std::mem::forget(remember(&slave, before.clone()).expect("noted"));
    let mut silent = before;
    silent.local_flags -= usual();
    tcsetattr(&slave, SetArg::TCSANOW, &silent).expect("silent");
    assert_ne!(flags(&slave), usual());
    let panicked = std::panic::catch_unwind(|| panic!("as the test wants"));
    assert!(panicked.is_err());
    assert_eq!(flags(&slave), usual());
}

#[test]
fn an_option_is_known_and_given_once() {
    let known = ["--answers", "--yes"];
    assert!(options(&[], &known).is_some());
    let both = options(&["--yes", "--answers", "f"], &known).expect("options");
    assert!(both.yes && both.answers.as_deref() == Some("f"));
    let digest = "0123456789abcdef".repeat(4);
    let agreed = options(&["--plan", &digest], &["--plan"]).expect("options");
    assert_eq!(agreed.plan.as_deref(), Some(digest.as_str()));
    for wrong in [&digest[1..], "planted-key", "--yes"] {
        assert!(
            options(&["--plan", wrong], &["--plan"]).is_none(),
            "{wrong}"
        );
    }
    for args in [
        &["--yes", "--yes"][..],
        &["--dry-run"],
        &["--answers"],
        &["--answers", "--yes"],
        &["--answers=f"],
        &["f"],
    ] {
        assert!(options(args, &known).is_none(), "{args:?}");
    }
}

#[test]
fn a_path_is_made_absolute_and_plain() {
    assert_eq!(absolute("/a/./b/../c").expect("a path"), "/a/c");
    assert_eq!(absolute("/../../a").expect("a path"), "/a");
    assert!(absolute("a").expect("a path").ends_with("/a"));
}

/// A build without a marketplace still knows what its `machine` is, and refuses the marketplace for
/// what is true of it.
#[test]
fn a_build_without_lium_takes_its_node_id_and_says_what_is_missing() {
    let list = include_str!("../../marketplaces.yaml");
    let list = crate::recipe::list::read(list).expect("the list");
    let kit = super::Kit::new(list, |_| false, Vec::new());
    let read = |machine: &str| {
        let text = format!(
            "format: 1\nmarketplaces:\n  lium:\n    listing: keep\n    machine: {machine}\n"
        );
        answers::read(&text, &kit).map_err(|why| why.to_string())
    };
    let choices = read("0a1b2c3d-0000-4000-8000-000000000001").expect("answers");
    let why = super::not_in_this_build(&kit, &choices).expect("a reason");
    assert!(
        why.contains("Lium") && why.contains("made without it"),
        "{why}"
    );
    let why = read("7").expect_err("a number is no ID");
    assert!(why.contains("the marketplace's ID"), "{why}");
}
