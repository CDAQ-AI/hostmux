//! The command line: what each argument does and what it exits with.

#[cfg(test)]
mod tests;

use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

use crate::clock::Clock;
use crate::commands::{COMMANDS, Command, SERVICE, Status, find, to_json};
use crate::engine::host::Look;
use crate::recipe::Kit;
use crate::service::{self, Known, StartError};
use crate::setup::person::Person;
use crate::setup::{self, Hosts};
use crate::{CREDIT, REPOSITORY, VERSION, ui};

/// What a run of the tool exits with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    /// The command did what was asked.
    Ok,
    /// The command ran and failed.
    Failed,
    /// The arguments were not understood.
    Usage,
    /// The command is designed and is not in this build.
    NotBuilt,
    /// The command stopped short, because something has to be put right or
    /// decided first.
    Attention,
}

impl Exit {
    /// The process's exit status.
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Self::Ok => 0,
            Self::Failed => 1,
            Self::Usage => 2,
            Self::NotBuilt => 3,
            Self::Attention => 4,
        }
    }
}

impl From<Exit> for ExitCode {
    fn from(exit: Exit) -> Self {
        Self::from(exit.code())
    }
}

/// What a run of the tool has around it.
pub struct Session<'a> {
    /// Where results go.
    pub out: &'a mut dyn Write,
    /// Where anything that explains a failure goes, so that a program reading
    /// the output never has to tell the two apart.
    pub err: &'a mut dyn Write,
    /// Who can be asked.
    pub person: &'a mut dyn Person,
    /// The machine.
    pub hosts: &'a dyn Hosts,
    /// The time, if it is not the machine's own.
    pub clock: Option<&'a dyn Clock>,
}

/// Runs the tool with the arguments that follow its name.
pub fn run(args: &[String], session: &mut Session<'_>) -> Exit {
    // A reader that has gone away (a closed pipe) is not something the tool
    // can report, so a failed write ends the run as a failure and no more.
    dispatch(args, session).unwrap_or(Exit::Failed)
}

fn dispatch(args: &[String], session: &mut Session<'_>) -> io::Result<Exit> {
    let (out, err) = (&mut *session.out, &mut *session.err);
    let mut words = args.iter().map(String::as_str);
    let Some(first) = words.next() else {
        write_help(out)?;
        return Ok(Exit::Ok);
    };
    let rest: Vec<&str> = words.collect();

    match (first, rest.as_slice()) {
        ("-h" | "--help" | "help", []) => {
            write_help(out)?;
            Ok(Exit::Ok)
        }
        ("help", [SERVICE]) => {
            write_service_help(out)?;
            Ok(Exit::Ok)
        }
        (SERVICE, []) => serve(err, session.hosts, service::SETTINGS),
        (SERVICE, ["--settings", file]) => serve(err, session.hosts, file),
        ("help", [name]) => match find(name) {
            Some(command) => {
                write_command_help(out, command)?;
                Ok(Exit::Ok)
            }
            None => unknown(err),
        },
        ("-V" | "--version", []) => {
            writeln!(out, "hostmux {VERSION}")?;
            Ok(Exit::Ok)
        }
        ("commands", []) => {
            write_commands(out)?;
            Ok(Exit::Ok)
        }
        ("commands", ["--json"]) => {
            writeln!(out, "{}", to_json(VERSION))?;
            Ok(Exit::Ok)
        }
        ("help" | "commands" | SERVICE | "-h" | "--help" | "-V" | "--version", _) => {
            writeln!(err, "hostmux: unexpected arguments after `{first}`.")?;
            writeln!(err, "Run `hostmux help` for the list of commands.")?;
            Ok(Exit::Usage)
        }
        ("check", args) => setup::check(args, &Kit::of_this_build(), session),
        ("setup", args) => setup::setup(args, &Kit::of_this_build(), session),
        ("list", args) => setup::list(args, &Kit::of_this_build(), session),
        ("add", args) => setup::add(args, &Kit::of_this_build(), session),
        ("remove", args) => setup::remove(args, &Kit::of_this_build(), session),
        ("set", args) => setup::set(args, &Kit::of_this_build(), session),
        ("reserve", args) => setup::reserve(args, &Kit::of_this_build(), session),
        ("status", args) => setup::status(args, &Kit::of_this_build(), session),
        ("repair", args) => setup::repair(args, &Kit::of_this_build(), session),
        ("release", args) => setup::release(args, &Kit::of_this_build(), session),
        ("verify", args) => setup::verify(args, &Kit::of_this_build(), session),
        #[cfg(feature = "usage")]
        ("usage", args) => setup::renters(args, &Kit::of_this_build(), session),
        ("ui", args) => ui::ui(args, &Kit::of_this_build(), session),
        ("upgrade", args) => setup::upgrade(args, &Kit::of_this_build(), session),
        ("uninstall", args) => setup::uninstall(args, &Kit::of_this_build(), session),
        (name, _) => match find(name) {
            Some(command) => not_built(err, command),
            None => unknown(err),
        },
    }
}

/// How the coordinator looks at a step of setup, by what this build knows of it.
fn known(kit: &Kit, look: &Arc<dyn Look>, step: &str) -> Option<Known> {
    let kept = kit.kept();
    let (_, kept) = *kept.iter().find(|(_, kept)| kept.step == step)?;
    let look = Arc::clone(look);
    Some(Known {
        says: kept.says.to_owned(),
        fix: kept.fix.to_owned(),
        probe: Box::new(move || kept.look(&*look)),
    })
}

fn serve(err: &mut dyn Write, hosts: &dyn Hosts, settings: &str) -> io::Result<Exit> {
    let kit = Kit::of_this_build();
    let look: Arc<dyn Look> = hosts.look().into();
    let known = |step: &str| known(&kit, &look, step);
    let Err(error) = service::run(Path::new(settings), hosts.look(), &known);
    writeln!(err, "hostmux: the coordinator did not start: {error}.")?;
    Ok(match error {
        StartError::NotInThisBuild(_) => Exit::NotBuilt,
        StartError::Settings(..)
        | StartError::Storage(_)
        | StartError::Socket(..)
        | StartError::Thread(_) => Exit::Failed,
    })
}

/// What was typed is not repeated: it may be a key.
fn unknown(err: &mut dyn Write) -> io::Result<Exit> {
    writeln!(err, "hostmux: this is not a hostmux command.")?;
    writeln!(err, "Run `hostmux help` for the list of commands.")?;
    Ok(Exit::Usage)
}

fn not_built(err: &mut dyn Write, command: &Command) -> io::Result<Exit> {
    writeln!(
        err,
        "hostmux: `{}` is not built yet. Nothing was changed.",
        command.name
    )?;
    writeln!(err, "Run `hostmux commands` to see what this build can do.")?;
    writeln!(err, "Progress: {REPOSITORY}#status")?;
    Ok(Exit::NotBuilt)
}

fn write_help(out: &mut dyn Write) -> io::Result<()> {
    writeln!(out, "hostmux {VERSION}")?;
    writeln!(
        out,
        "Share one GPU host across several rental marketplaces, with one renter per GPU."
    )?;
    writeln!(out)?;
    writeln!(out, "Usage: hostmux <command>")?;
    writeln!(out)?;
    writeln!(out, "Commands:")?;
    write_command_rows(out)?;
    writeln!(out)?;
    writeln!(out, "Options:")?;
    writeln!(out, "  -h, --help     Show this help")?;
    writeln!(out, "  -V, --version  Show the version")?;
    writeln!(out)?;
    writeln!(
        out,
        "The coordinator is a service that the system runs, as `hostmux {SERVICE}`."
    )?;
    writeln!(out, "Run `hostmux help {SERVICE}` to read about it.")?;
    writeln!(out)?;
    writeln!(
        out,
        "A command marked \"not built yet\" changes nothing and exits with status {}.",
        Exit::NotBuilt.code()
    )?;
    writeln!(out)?;
    writeln!(out, "{CREDIT}")?;
    writeln!(out, "Source and progress: {REPOSITORY}")
}

fn write_commands(out: &mut dyn Write) -> io::Result<()> {
    writeln!(out, "hostmux {VERSION}")?;
    writeln!(out)?;
    write_command_rows(out)?;
    writeln!(out)?;
    writeln!(
        out,
        "`hostmux commands --json` prints this list for a program."
    )
}

fn write_command_rows(out: &mut dyn Write) -> io::Result<()> {
    let width = COMMANDS
        .iter()
        .map(|command| command.name.len())
        .max()
        .unwrap_or(0);
    for command in COMMANDS {
        let note = match command.status {
            Status::Available => "",
            Status::Planned => "  (not built yet)",
        };
        writeln!(out, "  {:width$}  {}{note}", command.name, command.summary)?;
    }
    Ok(())
}

fn write_service_help(out: &mut dyn Write) -> io::Result<()> {
    writeln!(out, "hostmux {SERVICE} [--settings <file>]")?;
    writeln!(
        out,
        "Keep one holder per GPU and answer the marketplaces' agents."
    )?;
    writeln!(out)?;
    writeln!(
        out,
        "This is the coordinator. The system's service runs it: setup installs that"
    )?;
    writeln!(
        out,
        "service, and there is no need to run this by hand. It runs until it is stopped."
    )?;
    writeln!(out)?;
    writeln!(out, "Options:")?;
    writeln!(
        out,
        "  --settings <file>  Read the settings from here, not from {}",
        service::SETTINGS
    )
}

fn write_command_help(out: &mut dyn Write, command: &Command) -> io::Result<()> {
    writeln!(out, "hostmux {}", command.name)?;
    writeln!(out, "{}.", command.summary)?;
    writeln!(out)?;
    if command.changes {
        writeln!(
            out,
            "This command can change the machine or a listing. It always shows its plan"
        )?;
        writeln!(out, "and asks before it changes anything.")?;
    } else {
        writeln!(out, "This command only reads. It changes nothing.")?;
    }
    if command.status == Status::Planned {
        writeln!(out)?;
        writeln!(out, "It is not built yet. Progress: {REPOSITORY}#status")?;
    }
    if !command.details.is_empty() {
        writeln!(out)?;
        writeln!(out, "{}", command.details)?;
    }
    Ok(())
}
