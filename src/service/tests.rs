use std::io;
use std::sync::Arc;

use super::{Fault, SETTINGS, SOCKET, STATE_DIRECTORY, parts, read_settings, read_settings_with};
use crate::coordinator::book::{Book, Storage};
use crate::coordinator::drift::Finding;
use crate::coordinator::{Alert, Alerts, Caller, Priority};
use crate::digest::sha256;
use crate::names::Marketplace;

fn wrong(text: &str) -> String {
    match read_settings(text) {
        Err(Fault::Wrong(why)) => why,
        Err(Fault::NotBuilt(what)) => panic!("{text}: not built: {what}"),
        Ok(_) => panic!("{text} was accepted"),
    }
}

#[test]
fn the_settings_say_who_may_ask() {
    let settings = read_settings(
        r#"{"format":1,"cooperating":[{"marketplace":"cdaq","uid":998}],"socket":"/tmp/s"}"#,
    )
    .map_err(|fault| format!("{fault:?}"))
    .expect("settings");
    let cdaq = Marketplace::try_from("cdaq").expect("a name");
    assert_eq!(settings.callers.get(&998), Some(&Caller::Marketplace(cdaq)));
    assert_eq!(settings.callers.get(&0), Some(&Caller::Host));
    assert_eq!(settings.callers.len(), 2);
    assert_eq!(settings.priority, Priority::NeverDisplace);
    assert_eq!(settings.state_directory.to_str(), Some(STATE_DIRECTORY));
    assert_eq!(settings.socket.to_str(), Some("/tmp/s"));
}

/// The digest is of what was read, to the last space, and not of what it means.
#[test]
fn the_digest_is_of_the_very_text_that_was_read() {
    let read = |text: &str| {
        let settings = read_settings(text).map_err(|fault| format!("{fault:?}"));
        settings.expect("settings").digest
    };
    let text = "{ \"format\": 1 }\n";
    let known = "b73f2b880f679da6e9e916d37766a8f96256fb2c633b957ddbce75a1a33eac3d";
    assert_eq!(read(text), known);
    assert_ne!(read("{ \"format\": 1 }"), known);
}

/// The coordinator is given that digest, to tell the host.
#[test]
fn the_coordinator_is_given_the_digest_of_its_settings() {
    struct Nowhere;
    impl Storage for Nowhere {
        fn save(&self, _: &Book) -> io::Result<()> {
            Ok(())
        }
    }
    impl Alerts for Nowhere {
        fn raise(&self, _: &Alert) {}
    }
    let text = "{ \"format\": 1 }\n";
    let settings = read_settings(text).map_err(|fault| format!("{fault:?}"));
    let settings = settings.expect("settings");
    let parts = parts(settings, Vec::new(), Box::new(Nowhere), Arc::new(Nowhere));
    assert_eq!(parts.settings_digest, Some(sha256(text.as_bytes())));
}

#[test]
fn settings_that_leave_a_doubt_are_refused() {
    for (text, why) in [
        ("", "EOF"),
        ("{}", "format"),
        (r#"{"format":2}"#, "format 2"),
        (r#"{"format":1,"key":"x"}"#, "unknown field"),
        (r#"{"format":1,"priority":"cdaq_first"}"#, "unknown variant"),
        (
            r#"{"format":1,"cooperating":[{"marketplace":"a","uid":0}]}"#,
            "not root",
        ),
        (
            r#"{"format":1,"cooperating":[{"marketplace":"a","uid":5},{"marketplace":"b","uid":5}]}"#,
            "user of its own",
        ),
        (
            r#"{"format":1,"cooperating":[{"marketplace":"a","uid":5}],"watched":["a"]}"#,
            "named twice",
        ),
        (r#"{"format":1,"watched":["hostmux"]}"#, "called hostmux"),
    ] {
        let found = wrong(text);
        assert!(found.contains(why), "{text}: {found}");
    }
}

#[test]
fn a_marketplace_this_build_cannot_watch_stops_the_start() {
    let fault = read_settings(r#"{"format":1,"watched":["elsewhere"]}"#).err();
    assert_eq!(
        fault,
        Some(Fault::NotBuilt(
            "adapter for the marketplace in entry 1 of `watched`".to_owned()
        ))
    );
}

/// Each marketplace has one kind of ID for a machine, and the other kind stops the start. So it is
/// in every build, whatever adapters that has.
#[test]
fn each_marketplace_has_its_own_kind_of_machine() {
    let node = r#""0a1b2c3d-0000-4000-8000-000000000001""#;
    let number = "is not a whole number";
    let id = "is not the marketplace's ID for a machine";
    for (name, machine, why) in [
        ("vast", node, Some(number)),
        ("clore", node, Some(number)),
        ("vast", r#""7""#, Some(number)),
        ("vast", "7", None),
        ("clore", "7", None),
        ("lium", "7", Some(id)),
        ("lium", r#""7""#, Some(id)),
        ("lium", node, None),
    ] {
        // Whichever of the two comes first.
        for text in [
            format!(r#"{{"marketplace":"{name}","machine":{machine}}}"#),
            format!(r#"{{"machine":{machine},"marketplace":"{name}"}}"#),
        ] {
            let text = format!(r#"{{"format":1,"watched":[{text}]}}"#);
            let said = match read_settings(&text) {
                Err(Fault::Wrong(why) | Fault::NotBuilt(why)) => why,
                Ok(_) => panic!("no adapter starts without a key"),
            };
            let what = "`machine` in an entry of `watched`";
            match why {
                Some(why) => assert!(said.contains(what) && said.contains(why), "{said}"),
                None => assert!(!said.contains(what), "{said}"),
            }
        }
    }
}

/// Vast's options are read, and a key file that is not there stops the start.
#[cfg(feature = "vast")]
#[test]
fn a_marketplace_can_be_named_with_what_its_adapter_needs() {
    let entry = |rest: &str| {
        let text = format!(r#"{{"format":1,"watched":[{{"marketplace":"vast"{rest}}}]}}"#);
        wrong(&text)
    };
    // The page on Vast shows an entry that is read.
    let page = include_str!("../../docs/marketplaces/vast.md");
    let shown = page
        .lines()
        .find(|line| line.starts_with("{ \"marketplace\""));
    let shown = shown.expect("an example").replace("/etc/", "/nonexistent/");
    let why = wrong(&format!(r#"{{"format":1,"watched":[{shown}]}}"#));
    assert!(why.contains("`key_file` names: No such file"), "{why}");

    assert!(entry("").contains("Vast's number for this machine"));
    assert!(entry(r#","machine":7"#).contains("key_file"));
    let secret = "/9b1deb4d3b7d4bad9bdd2b0d7b3dcb6d";
    let missing = entry(&format!(r#","machine":7,"key_file":"{secret}""#));
    assert!(
        missing.contains("`key_file` names: No such file"),
        "{missing}"
    );
    assert!(!missing.contains(secret), "{missing}");
}

/// A key that was put in the wrong place is not repeated, wherever that is.
#[test]
fn no_message_repeats_what_the_settings_hold() {
    const SECRET: &str = "9b1deb4d3b7d4bad9bdd2b0d7b3dcb6d";
    for (text, says) in [
        (
            r#"{"format":1,"watched":[{"marketplace":"vast","machine":7,"key_file":"SECRET"}]}"#,
            "`key_file` in an entry of `watched` is not the absolute path",
        ),
        (
            r#"{"format":1,"watched":[{"marketplace":"vast","SECRET":7}]}"#,
            "unknown field in an entry of `watched`",
        ),
        (
            r#"{"format":1,"watched":[{"marketplace":"SECRET","machine":7}]}"#,
            "entry 1 of `watched`",
        ),
        (
            r#"{"format":1,"watched":["SECRET"]}"#,
            "entry 1 of `watched`",
        ),
        (r#"{"format":1,"watched":["a","SECRET SECRET"]}"#, "must be"),
        (r#"{"format":1,"watched":"SECRET"}"#, "a sequence at line 1"),
        (
            r#"{"format":1,"watched":{"SECRET":"SECRET"}}"#,
            "a sequence at line 1",
        ),
        (r#"{"format":1,"SECRET":1}"#, "unknown field, expected one"),
        (
            r#"{"format":1,"SECRET, expected `SECRET":1}"#,
            "expected one of `format`",
        ),
        (r#"{"format":"SECRET"}"#, "expected u32 at line 1"),
        (
            r#"{"format":1,"priority":"SECRET"}"#,
            "expected `never_displace` or `on_demand_first`",
        ),
        (r#"{"format":1,"cooperating":["SECRET"]}"#, "expected"),
        (
            r#"{"format":1,"cooperating":[{"marketplace":"a","uid":"SECRET"}]}"#,
            "expected u32",
        ),
        (
            r#"{"format":1,"cooperating":[{"marketplace":"a","SECRET":5}]}"#,
            "unknown field",
        ),
        (
            r#"{"format":1,"cooperating":[{"marketplace":"SECRET","uid":5}],"watched":["SECRET"]}"#,
            "named twice",
        ),
        (
            r#"{"format":1,"state_directory":"SECRET"}"#,
            "`state_directory` is not an absolute path",
        ),
        (
            r#"{"format":1,"socket":"SECRET"}"#,
            "`socket` is not an absolute path",
        ),
        (r#"{"format":1,"socket":7}"#, "expected"),
        (r#"SECRET"#, "line 1"),
        (r#"{"format":1,"socket":"SECRET"#, "line 1"),
    ] {
        let why = match read_settings(&text.replace("SECRET", SECRET)) {
            Err(Fault::Wrong(why) | Fault::NotBuilt(why)) => why,
            Ok(_) => String::new(),
        };
        // A build without the adapter says so.
        let is_missing = !cfg!(feature = "vast") && why == "adapter for vast";
        assert!(why.contains(says) || is_missing, "{text}: {why}");
        assert!(!why.contains(SECRET), "{text}: {why}");
    }
}

/// Whoever wrote the entry is told which field is wrong. What it holds may be a
/// key in the wrong place, and is not repeated.
#[test]
fn a_wrong_entry_of_what_is_watched_names_the_field() {
    for (entry, says) in [
        (r#"{"marketplace":"a","machine":"SECRET"}"#, "`machine`"),
        (r#"{"marketplace":"a","machine":-1}"#, "`machine`"),
        (r#"{"marketplace":"a","key_file":["SECRET"]}"#, "`key_file`"),
        (
            r#"{"marketplace":"a","key":"SECRET"}"#,
            "unknown field in an entry",
        ),
        (r#"{"marketplace":"SECRET !"}"#, "`marketplace`"),
        (r#"{"machine":7}"#, "no `marketplace`"),
        ("7", "`watched`"),
    ] {
        let why = wrong(&format!(r#"{{"format":1,"watched":[{entry}]}}"#));
        assert!(
            why.contains(says) && why.contains("`watched`"),
            "{entry}: {why}"
        );
        assert!(!why.contains("SECRET"), "{entry}: {why}");
    }
}

#[test]
fn the_priority_option_is_there_only_if_it_was_built_in() {
    let settings = read_settings(r#"{"format":1,"priority":"on_demand_first"}"#);
    #[cfg(feature = "priority")]
    assert_eq!(
        settings.map(|settings| settings.priority).ok(),
        Some(Priority::OnDemandFirst)
    );
    #[cfg(not(feature = "priority"))]
    assert_eq!(
        settings.err(),
        Some(Fault::NotBuilt("option to displace a renter".to_owned()))
    );
}

/// The unit makes the directories that the service expects to find.
#[test]
fn the_unit_and_the_service_agree() {
    let unit = include_str!("../../packaging/hostmux.service");
    let value = |key: &str| {
        let line = unit
            .lines()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix('='));
        line.unwrap_or_else(|| panic!("the unit has no {key}"))
    };
    let word = crate::commands::SERVICE;
    assert_eq!(value("ExecStart"), format!("/usr/local/bin/hostmux {word}"));
    assert_eq!(
        format!("/var/lib/{}", value("StateDirectory")),
        STATE_DIRECTORY
    );
    assert_eq!(value("StateDirectoryMode"), "0700");
    let run = format!("/run/{}/", value("RuntimeDirectory"));
    assert!(SOCKET.starts_with(&run));
    // It can write nowhere else, which is why settings that name another place are refused.
    assert_eq!(value("ProtectSystem"), "strict");
    assert!(!unit.contains("ReadWritePaths"));
    assert_eq!(value("ConditionPathExists"), SETTINGS);
    assert_ne!(value("User"), "root");
    // However often it ended before, systemd starts it. The setting counts in `[Unit]` alone.
    assert_eq!(value("Restart"), "always");
    let (head, _) = unit.split_once("[Service]").expect("both parts");
    assert!(head.contains("\nStartLimitIntervalSec=0\n"));
}

/// The settings a reader copies from the page are settings that work.
#[test]
fn the_settings_in_the_documents_are_accepted() {
    let page = include_str!("../../docs/local-interface.md");
    let example = page
        .split_once("```json\n")
        .and_then(|(_, rest)| rest.split_once("```"))
        .map(|(example, _)| example)
        .expect("an example");
    let settings = read_settings(example);
    assert!(settings.is_ok(), "{:?}", settings.err());
}

#[test]
fn the_checks_say_whom_each_step_serves() {
    let read = |checks: &str| {
        let text = format!(
            r#"{{"format":1,"cooperating":[{{"marketplace":"a","uid":5}},{{"marketplace":"b","uid":6}}],"checks":{checks}}}"#
        );
        match read_settings(&text) {
            Ok(settings) => Ok(settings.checks),
            Err(Fault::Wrong(why)) => Err(why),
            Err(Fault::NotBuilt(what)) => panic!("{what}"),
        }
    };
    let checks = read(r#"[{"step":"one"},{"step":"two","marketplaces":["b"]}]"#).expect("checks");
    let served: Vec<usize> = checks.iter().map(|(_, serves)| serves.len()).collect();
    assert_eq!(served, [2, 1]);
    for (text, why) in [
        (
            r#"[{"step":"one","marketplaces":["planted"]}]"#,
            "neither in",
        ),
        (r#"[{"step":"one"},{"step":"one"}]"#, "named twice"),
        (r#"[{"step":"Planted key"}]"#, "no step's name"),
        (r#"[{"step":""}]"#, "no step's name"),
        (r#"[{"step":"one","fix":"planted"}]"#, "unknown field"),
    ] {
        let found = read(text).expect_err("a refusal");
        assert!(found.contains(why), "{text}: {found}");
        assert!(!found.contains("lanted"), "{found}");
    }
    // A step of a newer build stops nothing. The host is told that nobody looks at it.
    let known = super::known_checks(checks, &|_| None);
    assert!(
        known
            .iter()
            .all(|check| matches!((check.probe)(), Finding::Unclear(_)))
    );
}

/// Only an adapter with no other one beside it may ask its marketplace less often.
#[test]
fn an_adapter_is_told_whether_it_is_the_only_one() {
    for (watched, expected) in [(r#""a""#, vec![true]), (r#""a","b""#, vec![false, false])] {
        let text = format!(
            r#"{{"format":1,"cooperating":[{{"marketplace":"c","uid":5}}],"watched":[{watched}]}}"#
        );
        let seen = std::cell::RefCell::new(Vec::new());
        let read = read_settings_with(&text, &|_, options| {
            seen.borrow_mut().push(options.is_alone);
            Some(Ok(()))
        });
        assert!(read.is_ok());
        assert_eq!(seen.into_inner(), expected);
    }
}
