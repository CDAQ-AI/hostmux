use super::*;

fn last(text: &str) -> Vec<String> {
    last_lines(text, 3).into()
}

#[test]
fn the_last_lines_are_what_a_person_would_read() {
    assert_eq!(last("a\nb\n\n c \r\nd"), ["b", " c", "d"]);
    // What is drawn over itself is several lines.
    assert_eq!(
        last("Starting.\rConnecting..\rrunning"),
        ["Starting.", "Connecting..", "running"]
    );
    assert_eq!(last("\u{1b}[31mred\u{1b}[m\n\u{1b}[m\n"), ["red"]);
    let trace = "x\nTraceback (most recent call last):\n  File \"y\"\n    z()\nInstallFailed\n";
    assert_eq!(last(trace), ["x", "InstallFailed"]);
}

/// Only the sentence that goes on there is left out. The line before can be the reason.
#[test]
fn a_file_that_is_gone_takes_no_reason_with_it() {
    let saving = format!("E: THE REASON is this\nSaving to: '{WORK}/send_mach_info.py'\nlast\n");
    assert_eq!(last(&saving), ["E: THE REASON is this", "last"]);
    let archive = format!("one\nInstall failed. {BEGINS}\n the file {WORK}/logs.tar.gz.\nlast\n");
    assert_eq!(last(&archive), ["one", "Install failed.", "last"]);
    let alone = format!("one\n{BEGINS}\n the file {WORK}/logs.tar.gz.\nlast\n");
    assert_eq!(last(&alone), ["one", "last"]);
}

/// An installer may write megabytes of short lines.
#[test]
fn no_more_lines_are_kept_than_are_shown() {
    let lines = last_lines(&"y\n".repeat(100_000), 3);
    assert_eq!(lines.len(), 3);
    assert!(lines.capacity() < 100, "{}", lines.capacity());
}

#[test]
fn a_last_word_is_a_line_of_its_own() {
    for text in [
        "finish",
        "a\nfinish\nb",
        "a\rfinish\n",
        "\u{1b}[mfinish\u{1b}[m\n",
    ] {
        assert!(has_said(text, "finish"), "{text:?}");
    }
    for text in ["could not finish", "finished", "finish it\n", ""] {
        assert!(!has_said(text, "finish"), "{text:?}");
    }
}
