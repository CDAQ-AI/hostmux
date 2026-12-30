use std::io::{self, Write};
use std::sync::Arc;

use super::{Exit, Session, known, run};
use crate::commands::{COMMANDS, Status};
use crate::coordinator::drift::Finding;
use crate::engine::host::{Act, Look};
use crate::engine::simulated::SimulatedHost;
use crate::recipe::Kit;
use crate::setup::Hosts;
use crate::setup::person::Person;
use crate::{CREDIT, VERSION};

struct Run {
    exit: Exit,
    out: String,
    err: String,
}

/// Nobody at a terminal, and a simulated machine that cannot be changed.
struct Nobody;

impl Person for Nobody {
    fn is_there(&self) -> bool {
        false
    }

    fn ask(&mut self) -> io::Result<Option<String>> {
        Ok(None)
    }

    fn ask_unseen(&mut self) -> io::Result<Option<String>> {
        Ok(None)
    }
}

impl Hosts for Nobody {
    fn look(&self) -> Box<dyn Look> {
        Box::new(SimulatedHost::ready())
    }

    fn act(&self) -> Option<Box<dyn Act>> {
        None
    }

    fn run(&self, _: &[u8], _: &[String]) -> io::Result<Option<i32>> {
        Err(io::Error::other("nobody runs anything"))
    }
}

fn run_with(args: &[&str], out: &mut dyn Write, err: &mut dyn Write) -> Exit {
    let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    let mut session = Session {
        out,
        err,
        person: &mut Nobody,
        hosts: &Nobody,
        clock: None,
    };
    run(&args, &mut session)
}

fn hostmux(args: &[&str]) -> Run {
    let mut out = Vec::new();
    let mut err = Vec::new();
    let exit = run_with(args, &mut out, &mut err);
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
    // It may be a key.
    for args in [&["planted-key"][..], &["help", "planted-key"]] {
        let run = hostmux(args);
        assert_eq!(run.exit, Exit::Usage);
        assert!(!run.err.contains("planted-key"), "{}", run.err);
    }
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
    assert!(changes.out.contains("--answers <file>"));

    let planned = hostmux(&["help", "usage"]);
    let is_built = cfg!(feature = "usage");
    assert_ne!(planned.out.contains("not built yet"), is_built);
    let built = hostmux(&["help", "commands"]);
    assert!(!built.out.contains("not built yet"));
}

/// The text is the same in every build, and a release cannot list.
#[test]
fn help_for_list_promises_no_listing_from_a_build_that_cannot_list() {
    let help = hostmux(&["help", "list"]).out;
    for says in [
        "or show what to enter for it",
        "One that cannot, as a release, sends nothing",
        "nothing was sent, and the values that it showed are yours to enter",
    ] {
        assert!(help.contains(says), "{says}: {help}");
    }
    assert!(!help.contains("It makes your listing"), "{help}");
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
    assert_eq!(Exit::Attention.code(), 4);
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
    let exit = run_with(&["help"], &mut Closed, &mut err);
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

#[test]
fn the_commands_of_setup_are_reached_with_their_options() {
    let check = hostmux(&["check"]);
    assert_eq!(check.exit, Exit::Ok, "{}", check.err);
    assert!(check.out.contains("The plan. Nothing has changed yet."));
    let json = hostmux(&["check", "--json"]);
    assert!(json.out.starts_with("{\"format\":1,"));
    assert_eq!(hostmux(&["setup"]).exit, Exit::Usage);
    let refused = hostmux(&["uninstall", "--yes"]);
    assert_eq!(refused.exit, Exit::NotBuilt);
    assert!(refused.err.contains("Nothing was changed"));
    assert_eq!(hostmux(&["uninstall", "--dry-run"]).exit, Exit::Ok);
}

/// The options that help names are those that the command takes, and no other.
#[test]
fn help_names_every_option_of_a_command() {
    for (name, options) in [
        ("check", &["--answers", "--json", "--dry-run"][..]),
        (
            "setup",
            &["--answers", "--yes", "--plan", "--dry-run", "--json"],
        ),
        ("uninstall", &["--yes", "--dry-run"]),
    ] {
        let help = hostmux(&["help", name]).out;
        let rows = help.lines().filter_map(|line| line.strip_prefix("  --"));
        let named: Vec<String> = rows
            .filter_map(|row| row.split([' ', '<']).next())
            .map(|option| format!("--{option}"))
            .collect();
        assert_eq!(named, options, "{name}");
        assert!(
            help.lines().all(|line| line.chars().count() <= 88),
            "{help}"
        );
    }
}

/// The service looks at the machine for every step that this build can apply.
#[test]
fn the_service_knows_every_step_that_setup_names_to_it() {
    let host = SimulatedHost::ready();
    let look: Arc<dyn Look> = Arc::new(host);
    let kit = Kit::of_this_build();
    for (_, kept) in kit.kept() {
        let known = known(&kit, &look, kept.step).expect("a step of this build's");
        assert_eq!(
            (known.says.as_str(), known.fix.as_str()),
            (kept.says, kept.fix)
        );
        // Nothing was set up here.
        assert!(
            matches!((known.probe)(), Finding::Drifted(_)),
            "{}",
            kept.step
        );
    }
    assert!(known(&kit, &look, "machine-other").is_none());
}
