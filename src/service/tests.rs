use super::{Fault, SETTINGS, SOCKET, STATE_DIRECTORY, read_settings};
use crate::coordinator::{Caller, Priority};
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
        Some(Fault::NotBuilt("adapter for elsewhere".to_owned()))
    );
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
    assert_eq!(value("ConditionPathExists"), SETTINGS);
    assert_ne!(value("User"), "root");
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
