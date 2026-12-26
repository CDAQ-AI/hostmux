//! The command line: what each argument does and what it exits with.

#[cfg(test)]
mod tests;

use std::io::{self, Write};
use std::process::ExitCode;

use crate::commands::{COMMANDS, Command, Status, find, to_json};
use crate::{CREDIT, REPOSITORY, VERSION};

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
        }
    }
}

impl From<Exit> for ExitCode {
    fn from(exit: Exit) -> Self {
        Self::from(exit.code())
    }
}

/// Runs the tool with the arguments that follow its name.
///
/// Results go to `out` and anything that explains a failure goes to `err`, so
/// that a program reading the output never has to tell the two apart.
pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> Exit {
    // A reader that has gone away (a closed pipe) is not something the tool
    // can report, so a failed write ends the run as a failure and no more.
    dispatch(args, out, err).unwrap_or(Exit::Failed)
}

fn dispatch(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> io::Result<Exit> {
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
        ("help", [name]) => match find(name) {
            Some(command) => {
                write_command_help(out, command)?;
                Ok(Exit::Ok)
            }
            None => unknown(err, name),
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
        ("help" | "commands" | "-h" | "--help" | "-V" | "--version", _) => {
            writeln!(err, "hostmux: unexpected arguments after `{first}`.")?;
            writeln!(err, "Run `hostmux help` for the list of commands.")?;
            Ok(Exit::Usage)
        }
        (name, _) => match find(name) {
            Some(command) => not_built(err, command),
            None => unknown(err, name),
        },
    }
}

fn unknown(err: &mut dyn Write, name: &str) -> io::Result<Exit> {
    writeln!(err, "hostmux: `{name}` is not a hostmux command.")?;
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
    Ok(())
}
