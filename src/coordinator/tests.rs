//! The book on a real disk. The coordinator's behaviour is tested through its
//! public interface, in `tests/coordinator.rs`.

#[path = "../../tests/support/temp.rs"]
mod temp;

use std::fs;
use std::os::unix::fs::PermissionsExt;

use serde_json::{Value, json};

use super::book::{Book, Directory, Proof, Storage, StorageError};
use temp::TempDir;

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

#[test]
fn a_book_is_read_back_as_it_was_saved() {
    let temp = TempDir::new();
    let path = temp.path().join("state");
    let (directory, empty) = Directory::open(&path).expect("a directory");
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
    let _open = Directory::open(temp.path()).expect("the directory");
    let mode = fs::metadata(temp.path()).expect("it").permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
}

#[test]
fn a_second_coordinator_is_kept_out_until_the_first_has_gone() {
    let temp = TempDir::new();
    let first = Directory::open(temp.path()).expect("the directory");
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
