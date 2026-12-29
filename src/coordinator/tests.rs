//! The book on a real disk. The coordinator's behaviour is tested through its
//! public interface, in `tests/coordinator.rs`.

use std::cell::RefCell;
use std::fs::{self, File};
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::Path;

use serde_json::{Value, json};

use crate::clock::Timestamp;
use crate::file::flush;
use crate::names::Marketplace;
use crate::temp::TempDir;

use super::book::{
    Book, Directory, FILE, Phase, Proof, Storage, StorageError, first, is_newer, read_book, salvage,
};

fn full_book() -> Value {
    json!({
        "format": 1,
        "sharing": { "state": "proven", "since": "2026-01-01T00:00:00Z" },
        "counts": { "cdaq": 2 },
        "holds": [{
            "id": "cdaq-2",
            "marketplace": "cdaq",
            "reference": "lease",
            "gpus": ["GPU-a"],
            "disk_gb": 10,
            "class": "on_demand",
            "kind": "renter",
            "phase": "granted",
            "since": "2026-01-01T00:00:00Z",
            "conflict_since": null
        }],
        "rentals": [{
            "marketplace": "watched",
            "gpu": "GPU-b",
            "class": "interruptible",
            "since": "2026-01-01T00:00:00Z"
        }]
    })
}

/// Opens a directory that setup has prepared.
fn prepared(path: &Path) -> (Directory, Book) {
    fs::create_dir_all(path).expect("the directory");
    fs::write(path.join(FILE), first()).expect("the first book");
    Directory::open(path).expect("the directory can be used")
}

#[test]
fn a_book_is_read_back_as_it_was_saved() {
    let temp = TempDir::new();
    let path = temp.path().join("state");
    let (directory, empty) = prepared(&path);
    assert_eq!(empty, Book::default());
    let book: Book = serde_json::from_value(full_book()).expect("a book");
    directory.save(&book).expect("a save");
    directory
        .save(&book)
        .expect("a second save replaces the first");
    drop(directory);

    let (_directory, read) = Directory::open(&path).expect("the directory again");
    assert_eq!(read, book);
    assert_eq!(read.sharing.state, Proof::Proven);
    // An older file does not say what proved it, so it may have been no rehearsal.
    assert!(!read.sharing.is_rehearsed());
    let mode = |name: &str| {
        let found = fs::metadata(path.join(name)).expect(name);
        found.permissions().mode() & 0o777
    };
    assert_eq!(mode("."), 0o700);
    assert_eq!(mode("holds.json"), 0o600);
    assert!(!path.join("holds.json.new").exists());
}

#[test]
fn a_directory_that_others_could_enter_is_closed_to_them() {
    let temp = TempDir::new();
    fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o755)).expect("a mode");
    let _open = prepared(temp.path());
    let mode = fs::metadata(temp.path()).expect("it").permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
}

#[test]
fn a_second_coordinator_is_kept_out_until_the_first_has_gone() {
    let temp = TempDir::new();
    let first = prepared(temp.path());
    let second = Directory::open(temp.path());
    assert!(matches!(second, Err(StorageError::InUse(_))));
    drop(first);
    assert!(Directory::open(temp.path()).is_ok());
}

#[test]
fn a_book_that_cannot_be_trusted_is_refused_and_left_as_it_is() {
    let changed = |change: fn(&mut Value)| {
        let mut book = full_book();
        change(&mut book);
        book.to_string()
    };
    for (text, why) in [
        (String::new(), "EOF"),
        ("{\"format\":1,\"hol".to_owned(), "EOF"),
        (changed(|book| book["format"] = json!(2)), "format 2"),
        (changed(|book| book["other"] = json!(1)), "unknown field"),
        (
            changed(|book| book["holds"][0]["gpus"] = json!([])),
            "no GPU",
        ),
        (
            changed(|book| {
                let copy = book["holds"][0].clone();
                book["holds"].as_array_mut().expect("holds").push(copy);
            }),
            "one id",
        ),
        (
            changed(|book| {
                let mut copy = book["holds"][0].clone();
                copy["id"] = json!("second-1");
                copy["marketplace"] = json!("second");
                book["holds"].as_array_mut().expect("holds").push(copy);
            }),
            "two holds",
        ),
    ] {
        let temp = TempDir::new();
        let file = temp.path().join("holds.json");
        fs::write(&file, &text).expect("a file");
        let error = Directory::open(temp.path()).expect_err("a refusal");
        assert!(matches!(error, StorageError::Unreadable(..)), "{error}");
        assert!(error.to_string().contains(why), "{error}");
        assert_eq!(fs::read_to_string(&file).expect("the file"), text);
    }
}

/// Setup writes the first book, so a coordinator that finds none has lost it, and with it
/// who has each GPU. It makes none up, whatever else is gone.
#[test]
fn a_coordinator_without_its_book_does_not_start() {
    let temp = TempDir::new();
    let path = temp.path().join("state");
    // The whole directory is gone, then the file alone, and then again at every start.
    for _ in 0..3 {
        let error = Directory::open(&path).expect_err("a refusal");
        assert!(matches!(error, StorageError::Lost(_)), "{error}");
        assert!(
            error
                .to_string()
                .contains("`sudo hostmux repair --lost-holds`"),
            "{error}"
        );
        assert!(!path.join(FILE).exists());
    }
}

/// Wherever a book was cut off, every hold that is there as a whole is known, none is made
/// up, and what is left is a book that can be used.
#[test]
fn what_a_damaged_book_still_says_is_read() {
    let mut book = full_book();
    let mut hold = |id: &str, gpu: &str, phase: &str| {
        let mut hold = book["holds"][0].clone();
        (hold["id"], hold["gpus"], hold["phase"]) = (json!(id), json!([gpu]), json!(phase));
        book["holds"].as_array_mut().expect("holds").push(hold);
    };
    hold("cdaq-3", "GPU-c", "granted");
    hold("cdaq-4", "GPU-d", "pending");
    let whole = serde_json::from_value::<Book>(book.clone()).expect("a book");
    let bytes = serde_json::to_vec(&whole).expect("text");
    let text = String::from_utf8(bytes.clone()).expect("text");
    let end_of = |id: &str| {
        let at = text.find(&format!("\"{id}\"")).expect(id);
        at + text[at..].find("}").expect("its end") + 1
    };
    for length in 0..=bytes.len() {
        let found = salvage(&bytes[..length]);
        let ids: Vec<&str> = found.book.holds.iter().map(|it| it.id.as_str()).collect();
        let mut expected = Vec::new();
        for id in ["cdaq-2", "cdaq-3"] {
            if length >= end_of(id) {
                expected.push(id);
            }
        }
        assert_eq!(ids, expected, "{length}");
        assert_eq!(found.is_whole, length == bytes.len());
        assert!(found.partly.is_empty());
        let again = serde_json::to_vec(&found.book).expect("text");
        assert_eq!(read_book(&again).as_ref(), Ok(&found.book), "{length}");
    }
    let found = salvage(&bytes);
    let phases = found.book.holds.iter().map(|hold| hold.phase);
    assert!(phases.eq([Phase::Granted, Phase::Granted]));
    assert_eq!(found.book.counts, whole.counts);
    assert_eq!(found.book.rentals, whole.rentals);
    assert_eq!(found.book.sharing, whole.sharing);

    // One hold that makes no sense, or that cannot be true beside another, is named.
    book["holds"][0]["class"] = json!("planted\u{1b}[2J");
    book["holds"][2]["phase"] = json!("granted");
    book["holds"][2]["gpus"] = json!(["GPU-c"]);
    let found = salvage(book.to_string().as_bytes());
    assert_eq!(found.book.holds.len(), 1);
    assert_eq!(found.book.holds[0].id, "cdaq-3");
    assert_eq!(
        found.partly,
        ["cdaq on GPU-a", "cdaq on GPU-c: one GPU has two holds"]
    );
    assert!(found.is_whole);
    for bytes in [&b""[..], b"[]", b"{", b"{}", b"\xff\xfe", &[0; 4096]] {
        assert_eq!(salvage(bytes).book, Book::default());
    }

    // Holds that are not there at all are missing, and so is what comes after the end.
    let whole = full_book().to_string();
    assert!(salvage(whole.as_bytes()).is_whole);
    assert!(!salvage(format!("{whole}{{").as_bytes()).is_whole);
    assert!(!salvage(br#"{"format":1,"counts":{}}"#).is_whole);

    // One that nobody could end with `hostmux release` is no hold to go on with.
    for id in ["", "-3", "cdaq 3", "cdaq-3\n", "cdaq/3", "cdaq-\u{e9}"] {
        let mut book = full_book();
        book["holds"][0]["id"] = json!(id);
        let found = salvage(book.to_string().as_bytes());
        assert!(found.book.holds.is_empty(), "{id:?}");
        let named = "cdaq on GPU-a: nobody could end it by its name";
        assert_eq!(found.partly, [named], "{id:?}");
    }

    assert!(is_newer(br#"{"format":2}"#));
    assert!(!is_newer(br#"{"format":1}"#) && !is_newer(b"{"));
}

/// The name of a new hold is never the name of one that stays, whatever the damaged file
/// says of the counts.
#[test]
fn new_holds_are_numbered_above_the_ones_that_stay() {
    let name = |text: &str| Marketplace::try_from(text).expect("a name");
    let now = Timestamp::from_unix(1_800_000_000);
    let count = |counts: Value, id: &str, now: Timestamp| {
        let mut book = full_book();
        book["counts"] = counts;
        book["holds"][0]["id"] = json!(id);
        let mut found = salvage(book.to_string().as_bytes());
        assert_eq!(found.book.holds.len(), 1);
        found
            .count_from(now, [name("cdaq")])
            .map(|()| found.book.counts)
    };
    let of = |counts: Value, id: &str| count(counts, id, now).expect("a clock that is right");
    // What the file says counts, and only what is higher than that.
    assert_eq!(of(json!({ "cdaq": 70 }), "cdaq-61")[&name("cdaq")], 70);
    assert_eq!(of(json!({ "cdaq": 7 }), "cdaq-61")[&name("cdaq")], 61);
    // They cannot be read, and the hold came after an earlier loss or not.
    let lost = json!({ "cdaq": -7 });
    assert_eq!(of(lost.clone(), "cdaq-61")[&name("cdaq")], now.unix());
    let late = of(lost.clone(), "cdaq-1800000009");
    assert_eq!(late[&name("cdaq")], 1_800_000_009);
    // A marketplace that the settings do not name can come back.
    let other = of(json!({}), "other-61");
    assert_eq!(other[&name("other")], now.unix());

    for wrong in [0, 60, 1_767_225_599] {
        let why = count(lost.clone(), "cdaq-61", Timestamp::from_unix(wrong));
        assert!(why.is_err_and(|why| why.contains("which cannot be right")));
    }
}

thread_local! {
    /// For each flush, whether it was of a directory, and the size it found.
    static FLUSHED: RefCell<Vec<(bool, u64)>> = const { RefCell::new(Vec::new()) };
    static BROKEN: RefCell<Option<usize>> = const { RefCell::new(None) };
}

fn watched_flush(file: &File) -> io::Result<()> {
    let found = file.metadata()?;
    let size = if found.is_dir() { 0 } else { found.len() };
    let count = FLUSHED.with_borrow_mut(|flushed| {
        flushed.push((found.is_dir(), size));
        flushed.len()
    });
    if BROKEN.with_borrow(|broken| *broken == Some(count)) {
        return Err(io::ErrorKind::StorageFull.into());
    }
    Ok(())
}

/// A rename that reaches the disk before the file's content would leave an
/// empty book after a loss of power, and one that never does, the old book.
#[test]
fn a_book_is_on_the_disk_before_it_takes_the_old_ones_place_and_after() {
    let temp = TempDir::new();
    let (mut directory, empty) = prepared(temp.path());
    let file = temp.path().join("holds.json");
    let on_disk = || fs::read_to_string(&file).ok();
    directory.save(&empty).expect("a save");
    let old = on_disk();
    directory.flush = watched_flush;
    let book: Book = serde_json::from_value(full_book()).expect("a book");

    BROKEN.set(Some(1));
    assert!(directory.save(&book).is_err());
    assert_eq!(on_disk(), old, "the content comes first");
    BROKEN.set(Some(3));
    assert!(directory.save(&book).is_err(), "the rename must last too");
    BROKEN.set(None);
    directory.save(&book).expect("a save");
    let size = fs::metadata(&file).expect("the book").len();
    let whole = [(false, size), (true, 0)];
    assert_eq!(FLUSHED.take()[1..], [whole, whole].concat());
}

/// A socket has nothing to flush, and the system says so if it is asked.
#[test]
fn a_flush_really_asks_the_system() {
    let (socket, _other) = UnixStream::pair().expect("a pair of sockets");
    assert!(flush(&File::from(OwnedFd::from(socket))).is_err());
}

#[test]
fn only_the_directory_itself_is_closed_to_others() {
    let temp = TempDir::new();
    let parent = temp.path().join("shared");
    // It is made also if there is no book to put into it.
    assert!(Directory::open(&parent.join("state")).is_err());
    let mode = |path| fs::metadata(path).expect("it").permissions().mode() & 0o777;
    assert_eq!(mode(parent.join("state")), 0o700);
    assert_ne!(
        mode(parent) & 0o055,
        0,
        "the socket beside it can be reached"
    );
}
