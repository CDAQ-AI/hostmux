use super::{COMMANDS, SERVICE, Status, find, to_json};

#[test]
fn names_are_unique_lowercase_words() {
    for (index, command) in COMMANDS.iter().enumerate() {
        assert!(
            !command.name.is_empty() && command.name.chars().all(|c| c.is_ascii_lowercase()),
            "{:?} is not one lowercase word",
            command.name
        );
        assert!(
            COMMANDS[..index]
                .iter()
                .all(|other| other.name != command.name),
            "{:?} is listed twice",
            command.name
        );
    }
}

#[test]
fn summaries_fit_one_line_of_help() {
    for command in COMMANDS {
        let length = command.summary.chars().count();
        assert!(
            (10..=60).contains(&length),
            "the summary of {:?} has {length} characters",
            command.name
        );
        assert!(
            !command.summary.ends_with('.'),
            "the summary of {:?} ends with a full stop",
            command.name
        );
    }
}

#[test]
fn a_command_that_only_lists_changes_nothing() {
    for name in ["check", "status", "verify", "commands", "help"] {
        let command = find(name).unwrap_or_else(|| panic!("{name} is missing"));
        assert!(!command.changes, "{name} must not change anything");
    }
}

#[test]
fn find_knows_listed_commands_only() {
    // `usage` itself only reads, but `usage clear` and `usage earnings` do not.
    let (status, changes) = match cfg!(feature = "usage") {
        true => (Status::Available, true),
        false => (Status::Planned, false),
    };
    let usage = find("usage").expect("it is listed");
    assert_eq!((usage.status, usage.changes), (status, changes));
    assert_eq!(find("commands").map(|c| c.status), Some(Status::Available));
    assert_eq!(find("Setup"), None);
    assert_eq!(find(""), None);
    assert_eq!(find("rm"), None);
}

#[test]
fn json_lists_every_command_once() {
    let json = to_json("1.2.3");
    assert!(json.starts_with("{\"schema\":1,\"hostmux\":\"1.2.3\",\"commands\":["));
    assert!(json.ends_with("]}"));
    assert_eq!(json.matches("{\"name\":").count(), COMMANDS.len());
    for command in COMMANDS {
        let entry = format!(
            "{{\"name\":\"{}\",\"summary\":\"{}\",\"changes\":{},\"status\":\"{}\"}}",
            command.name,
            command.summary,
            command.changes,
            match command.status {
                Status::Available => "available",
                Status::Planned => "planned",
            }
        );
        assert!(json.contains(&entry), "missing {entry}");
    }
}

#[test]
fn the_services_word_is_not_offered_to_a_host() {
    assert_eq!(find(SERVICE), None);
}

#[test]
fn a_command_that_this_build_has_says_how_it_is_used() {
    for name in ["check", "setup", "uninstall"] {
        let command = find(name).unwrap_or_else(|| panic!("{name} is missing"));
        assert_eq!(command.status, Status::Available);
        assert!(command.details.contains("Options:"), "{name}");
    }
}
