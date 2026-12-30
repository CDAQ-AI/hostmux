//! The built binary, run as a host or an AI agent would run it.

use std::process::{Command, Output};

fn hostmux(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_hostmux"))
        .args(args)
        .output()
        .expect("the hostmux binary runs")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).expect("the tool writes UTF-8")
}

#[test]
fn version_goes_to_the_output() {
    let run = hostmux(&["--version"]);
    assert_eq!(run.status.code(), Some(0));
    assert_eq!(
        text(&run.stdout),
        format!("hostmux {}\n", env!("CARGO_PKG_VERSION"))
    );
    assert!(run.stderr.is_empty());
}

/// Every other command is in every build.
#[cfg(not(feature = "usage"))]
#[test]
fn a_command_that_is_not_built_exits_with_3_and_writes_only_to_the_error_stream() {
    let run = hostmux(&["usage"]);
    assert_eq!(run.status.code(), Some(3));
    assert!(run.stdout.is_empty());
    assert!(text(&run.stderr).contains("`usage` is not built yet"));
}

#[test]
fn an_unknown_command_exits_with_2() {
    let run = hostmux(&["frobnicate"]);
    assert_eq!(run.status.code(), Some(2));
    assert!(run.stdout.is_empty());
}

#[test]
fn the_command_list_for_programs_is_one_line_of_json() {
    let run = hostmux(&["commands", "--json"]);
    assert_eq!(run.status.code(), Some(0));
    let json = text(&run.stdout);
    assert_eq!(json.lines().count(), 1);
    assert!(json.starts_with('{') && json.trim_end().ends_with('}'));
    assert!(json.contains("\"name\":\"setup\""));
}
