//! Tests of a release's version and of its list.

use super::{FIRST_LINE, KEYS, Release, Version, program_name, read_list};

#[test]
fn a_version_is_written_in_one_way() {
    for text in ["0.0.0", "0.1.0", "12.0.345", "1.2.3-pre.4", "1.2.3-pre.0"] {
        let version = Version::read(text).expect(text);
        assert_eq!(version.to_string(), text);
    }
    for text in [
        "",
        "1",
        "1.2",
        "1.2.3.4",
        "v1.2.3",
        "01.2.3",
        "1.2.3-rc.1",
        "1.2.3-pre.",
        "1.2.3-pre.01",
        "1.2.3-pre.1-pre.2",
        "1.2.-3",
        "+1.2.3",
        "1.2.3 ",
        " 1.2.3",
        "1.2.1000000",
        "1.2.3/../9",
    ] {
        assert_eq!(Version::read(text), None, "{text:?}");
    }
    // The build's own is one.
    assert_eq!(Version::of_this_build().to_string(), crate::VERSION);
}

#[test]
fn versions_are_in_the_order_in_which_they_come() {
    let order = ["0.9.9", "0.10.0-pre.2", "0.10.0-pre.10", "0.10.0", "1.0.0"];
    let order = order.map(|it| Version::read(it).expect(it));
    assert!(order.is_sorted());
    assert!(order.windows(2).all(|pair| pair[0] < pair[1]));
}

#[test]
fn a_signed_list_says_what_it_is_and_for_which_version() {
    let version = Version::read("1.2.3").expect("a version");
    let (sum, name) = ("ab".repeat(32), program_name(version));
    let whole = format!("{FIRST_LINE}\n# version 1.2.3\n{sum}  {name}\n{sum}  install.sh\n");
    let release = Release {
        version,
        digest: sum.clone(),
    };
    assert_eq!(read_list(&whole), Ok(release));
    let other = whole.replace("# version 1.2.3", "# version 1.2.4");
    let upper = whole.replace(&sum, &sum.to_uppercase());
    for (text, why) in [
        (String::new(), "no list of a release"),
        // A signed file for another purpose, or a list of another form.
        (
            whole.replace("release 1", "release 2"),
            "no list of a release",
        ),
        (
            whole.replacen("# hostmux release 1\n", "", 1),
            "no list of a release",
        ),
        (whole.replace("# version 1.2.3\n", ""), "names no version"),
        (
            whole.replace("# version 1.2.3", "# version latest"),
            "names no version",
        ),
        // The program's name has the version too, so the two cannot differ.
        (other, "has no hostmux-1.2.4"),
        (whole.replace(&name, "hostmux"), "has no hostmux-1.2.3"),
        (format!("{whole}{sum}  {name}\n"), "names the program twice"),
        (format!("{whole}and more\n"), "cannot be understood"),
        (format!("{whole}\n"), "cannot be understood"),
        (upper, "cannot be understood"),
        (whole.replace("  install.sh", "  "), "cannot be understood"),
        (whole.replace('\n', "\r\n"), "no list of a release"),
    ] {
        let error = read_list(&text).expect_err(why);
        assert!(error.contains(why), "{error}: {why}");
    }
}

/// `install.sh` holds the keys as a text of its own, and takes a list that any of them signed.
#[test]
fn the_installer_has_the_same_keys_as_the_program() {
    let begin = "-----BEGIN PUBLIC KEY-----";
    let end = "-----END PUBLIC KEY-----";
    let keys = |text: &str| -> Vec<String> {
        let blocks = text.split(begin).skip(1);
        let key = blocks.map(|block| block.split_once(end).expect("the end of a key").0);
        key.map(str::to_owned).collect()
    };
    let installer = include_str!("../../install.sh");
    let (_, theirs) = installer.split_once("\n    keys='").expect("the keys");
    let (theirs, _) = theirs.split_once('\'').expect("their end");
    assert_eq!(keys(theirs), keys(KEYS));
    assert_eq!(keys("no key"), [""; 0]);
    let two = format!("1\n{begin}\na\n{end}\n2\n{begin}\nb\n{end}\n");
    assert_eq!(keys(&two), ["\na\n", "\nb\n"]);
    for text in [installer, KEYS] {
        assert!(!text.contains("PRIVATE KEY"));
    }
}

/// A bad paste is found here, and not by every host. It holds with no key too.
#[cfg(feature = "upgrade")]
#[test]
fn every_key_of_the_project_can_be_used() {
    let blocks = KEYS
        .matches("-----BEGIN")
        .count()
        .max(KEYS.matches("-----END").count());
    assert_eq!(super::count_keys(KEYS), Some(blocks));
}
