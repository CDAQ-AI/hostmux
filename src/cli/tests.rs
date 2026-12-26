use std::io::{self, Write};

use super::{Exit, run};
use crate::commands::{COMMANDS, Status};
use crate::{CREDIT, VERSION};

struct Run {
    exit: Exit,
    out: String,
    err: String,
}

fn hostmux(args: &[&str]) -> Run {
    let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let exit = run(&args, &mut out, &mut err);
    Run {
        exit,
        out: String::from_utf8(out).expect("the output is UTF-8"),
        err: String::from_utf8(err).expect("the errors are UTF-8"),
    }
}

#[test]
fn no_arguments_shows_help() {
    let bare = hostmux(&[]);
    assert_eq!(bare.exit, Exit::Ok);
    assert!(bare.err.is_empty());
    for spelling in ["help", "--help", "-h"] {
        let asked = hostmux(&[spelling]);
        assert_eq!(asked.exit, Exit::Ok, "{spelling}");
        assert_eq!(asked.out, bare.out, "{spelling}");
    }
}

#[test]
fn help_lists_every_command_and_credits_cdaq() {
    let help = hostmux(&["help"]).out;
    for command in COMMANDS {
        let row = help
            .lines()
            .find(|line| line.split_whitespace().next() == Some(command.name))
            .unwrap_or_else(|| panic!("help has no row for {}", command.name));
        assert!(row.contains(command.summary), "{row}");
        assert_eq!(
            row.ends_with("(not built yet)"),
            command.status == Status::Planned,
            "{row}"
        );
    }
    assert!(help.contains(CREDIT));
}

#[test]
fn version_is_the_package_version() {
    for spelling in ["--version", "-V"] {
        let run = hostmux(&[spelling]);
        assert_eq!(run.exit, Exit::Ok);
        assert_eq!(run.out, format!("hostmux {VERSION}\n"));
        assert!(run.err.is_empty());
    }
}

#[test]
fn a_planned_command_changes_nothing_and_says_so() {
    let planned: Vec<_> = COMMANDS
        .iter()
        .filter(|command| command.status == Status::Planned)
        .collect();
    assert!(!planned.is_empty() || COMMANDS.iter().all(|c| c.status == Status::Available));
    for command in planned {
        for args in [vec![command.name], vec![command.name, "--yes"]] {
            let run = hostmux(&args);
            assert_eq!(run.exit, Exit::NotBuilt, "{args:?}");
            assert!(run.out.is_empty(), "{args:?} wrote to the output");
            assert!(
                run.err
                    .contains(&format!("`{}` is not built yet", command.name)),
                "{}",
                run.err
            );
            assert!(run.err.contains("Nothing was changed"), "{}", run.err);
        }
    }
}

#[test]
fn an_unknown_command_is_a_usage_error() {
    for name in ["instal", "Setup", "--yes", "rm -rf /"] {
        let run = hostmux(&[name]);
        assert_eq!(run.exit, Exit::Usage, "{name}");
        assert!(run.out.is_empty());
        assert!(run.err.contains("is not a hostmux command"), "{}", run.err);
    }
    let run = hostmux(&["help", "instal"]);
    assert_eq!(run.exit, Exit::Usage);
}

#[test]
fn extra_arguments_are_refused() {
    for args in [
        &["--version", "now"][..],
        &["commands", "--yaml"],
        &["commands", "--json", "--json"],
        &["help", "setup", "more"],
        &["--help", "setup"],
    ] {
        let run = hostmux(args);
        assert_eq!(run.exit, Exit::Usage, "{args:?}");
        assert!(run.out.is_empty(), "{args:?}");
        assert!(run.err.contains("unexpected arguments"), "{}", run.err);
    }
}

#[test]
fn help_for_one_command_says_whether_it_changes_anything() {
    let reads = hostmux(&["help", "check"]);
    assert_eq!(reads.exit, Exit::Ok);
    assert!(reads.out.contains("only reads"));

    let changes = hostmux(&["help", "setup"]);
    assert_eq!(changes.exit, Exit::Ok);
    assert!(changes.out.contains("asks before it changes anything"));
    assert!(changes.out.contains("not built yet"));

    let built = hostmux(&["help", "commands"]);
    assert!(!built.out.contains("not built yet"));
}

#[test]
fn commands_prints_a_table_or_json() {
    let table = hostmux(&["commands"]);
    assert_eq!(table.exit, Exit::Ok);
    for command in COMMANDS {
        assert!(table.out.contains(command.summary));
    }

    let json = hostmux(&["commands", "--json"]);
    assert_eq!(json.exit, Exit::Ok);
    assert_eq!(json.out.lines().count(), 1);
    assert!(json.out.starts_with("{\"schema\":1,"));
    assert!(json.err.is_empty());
}

#[test]
fn exit_codes_are_stable() {
    assert_eq!(Exit::Ok.code(), 0);
    assert_eq!(Exit::Failed.code(), 1);
    assert_eq!(Exit::Usage.code(), 2);
    assert_eq!(Exit::NotBuilt.code(), 3);
}

struct Closed;

impl Write for Closed {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::Error::from(io::ErrorKind::BrokenPipe))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_reader_that_went_away_ends_the_run_as_a_failure() {
    let mut err = Vec::new();
    let exit = run(&["help".to_owned()], &mut Closed, &mut err);
    assert_eq!(exit, Exit::Failed);
}

#[test]
fn the_service_is_explained_and_not_listed() {
    let help = hostmux(&["help", "run"]);
    assert_eq!(help.exit, Exit::Ok);
    assert!(help.out.contains("--settings <file>"), "{}", help.out);
    assert!(hostmux(&["help"]).out.contains("`hostmux help run`"));
    assert!(!hostmux(&["commands"]).out.contains("  run "));
}

#[test]
fn the_service_refuses_arguments_it_does_not_know() {
    for args in [
        &["run", "now"][..],
        &["run", "--settings"],
        &["run", "--settings", "a", "b"],
    ] {
        assert_eq!(hostmux(args).exit, Exit::Usage, "{args:?}");
    }
}

#[test]
fn the_service_without_settings_fails_and_says_which_file() {
    let run = hostmux(&["run", "--settings", "/nonexistent/hostmux.json"]);
    assert_eq!(run.exit, Exit::Failed);
    assert!(run.out.is_empty());
    assert!(
        run.err.contains("did not start: /nonexistent/hostmux.json"),
        "{}",
        run.err
    );
}
