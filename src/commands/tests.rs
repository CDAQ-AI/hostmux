use super::{COMMANDS, Status, find, push_string, to_json};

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
    for name in ["check", "status", "verify", "usage", "commands", "help"] {
        let command = find(name).unwrap_or_else(|| panic!("{name} is missing"));
        assert!(!command.changes, "{name} must not change anything");
    }
}

#[test]
fn find_knows_listed_commands_only() {
    assert_eq!(find("setup").map(|c| c.status), Some(Status::Planned));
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
            command.status.as_str()
        );
        assert!(json.contains(&entry), "missing {entry}");
    }
}

#[test]
fn json_strings_are_escaped() {
    let cases = [
        ("plain", "\"plain\""),
        ("say \"yes\"", "\"say \\\"yes\\\"\""),
        ("back\\slash", "\"back\\\\slash\""),
        ("two\nlines\tand a tab\r", "\"two\\nlines\\tand a tab\\r\""),
        ("bell\u{7}", "\"bell\\u0007\""),
        ("café ✓", "\"café ✓\""),
        ("", "\"\""),
    ];
    for (input, expected) in cases {
        let mut json = String::new();
        push_string(&mut json, input);
        assert_eq!(json, expected, "escaping {input:?}");
    }
}
