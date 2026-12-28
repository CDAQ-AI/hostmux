//! The list of commands, and whether this build can run each one.
//!
//! The list is data so that the help text, `hostmux commands`, the README and
//! the guide for AI agents all say the same thing. A test compares each of
//! them with this table.

#[cfg(test)]
mod tests;

use serde::Serialize;

/// Whether this build can run a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// The command works in this build.
    Available,
    /// The command is designed and is not built yet.
    Planned,
}

/// One command of the tool.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Command {
    /// The word typed after `hostmux`.
    pub name: &'static str,
    /// One line saying what the command does.
    pub summary: &'static str,
    /// Whether the command can change the machine or a marketplace. A command
    /// that can always shows its plan and asks before it changes anything.
    pub changes: bool,
    /// Whether this build can run it.
    pub status: Status,
    /// Its options and what they do, for `hostmux help <command>`.
    #[serde(skip)]
    pub details: &'static str,
}

const fn planned(name: &'static str, summary: &'static str, changes: bool) -> Command {
    Command {
        name,
        summary,
        changes,
        status: Status::Planned,
        details: "",
    }
}

const fn available(
    name: &'static str,
    summary: &'static str,
    changes: bool,
    details: &'static str,
) -> Command {
    Command {
        name,
        summary,
        changes,
        status: Status::Available,
        details,
    }
}

const CHECK: &str = "\
Options:
  --answers <file>  Plan for these answers. Without it, for the marketplaces that
                    setup would mark at first
  --json            Print what was found and the plan for a program
  --dry-run         The same as without it: this command never changes anything

Exit status:
  0  Ready: setup can do what the plan says, or there is nothing left to do
  4  Needs attention: something has to be put right or accepted first
  1  Failed: something could not be read, so nobody can tell";

const SETUP: &str = "\
Options:
  --answers <file>  Take every answer from this file and ask none of the questions
  --yes             Say yes to the plan as it is at that moment. Only with --answers
  --plan <digest>   With --yes: only to the plan with this digest, which the dry run
                    prints. If the plan is another one by now, also because it was
                    done already, it is shown and nothing is changed
  --dry-run         Show the plan and stop
  --json            Print the plan for a program. Only with --answers and --dry-run

It needs root. With --dry-run it runs without, and then it may not be able to read
everything. It asks which marketplaces, shows the plan, asks for a typed yes to each
risk and to the plan, and then does it. A run that was stopped goes on when you run
it again.

The answers file may belong to root or to you, and nobody else may be able to write it.

A key is never an option. Setup asks for it without showing it, or reads it from the
file or variable that the answers file names.

The answers file is YAML. Only `format` and `marketplaces` are always needed:

  format: 1
  marketplaces:
    cdaq:
      listing: later                # create, keep or later
      keys:
        setup_code:
          variable: CDAQ_SETUP_CODE # or: file: /root/setup-code
  prices:                           # dollars for one on-demand GPU-hour, by model
    NVIDIA GeForce RTX 4090: 0.42
  priority: never_displace          # or on_demand_first
  rehearse: false                   # prove at the end that sharing works
  installer_may_report: false       # CDAQ's installer may report its steps
  look_for_newer_version: false
  accept_risks: []                  # each risk by its id

This build cannot connect a marketplace yet. It prepares the machine, and uses of the
file only `marketplaces`, `priority` and `accept_risks`.";

const UNINSTALL: &str = "\
Options:
  --yes      Undo everything without asking
  --dry-run  Show what would be undone and stop

It needs root. It refuses while a marketplace holds a GPU. It undoes what setup
recorded, the service first, and says what is left. It never ends a listing: it says
where you do.";

/// Every command, in the order a host meets them.
pub const COMMANDS: &[Command] = &[
    available(
        "check",
        "Read the machine and show what setup would change",
        false,
        CHECK,
    ),
    available(
        "setup",
        "Choose marketplaces, read the plan, confirm and apply it",
        true,
        SETUP,
    ),
    planned(
        "status",
        "Show each marketplace's state and who holds each GPU",
        false,
    ),
    planned(
        "verify",
        "Ask each marketplace whether the machine can be rented",
        false,
    ),
    planned("repair", "Re-apply a setup step that no longer holds", true),
    planned("list", "Create or change a listing on a marketplace", true),
    planned("add", "Add a marketplace to a machine that is set up", true),
    planned("remove", "Stop sharing with one marketplace", true),
    planned("set", "Change the priority between kinds of renter", true),
    planned("reserve", "Keep some GPUs for one marketplace", true),
    planned(
        "usage",
        "Show which marketplace rented the GPUs and when",
        false,
    ),
    planned("ui", "Serve setup and status as a local web page", true),
    planned(
        "upgrade",
        "Fetch a signed release and apply its new steps",
        true,
    ),
    available(
        "uninstall",
        "Reverse every recorded change and say what is left",
        true,
        UNINSTALL,
    ),
    available(
        "commands",
        "List every command and whether this build has it",
        false,
        "Options:\n  --json  Print the list for a program",
    ),
    available(
        "help",
        "Show help for hostmux or for one command",
        false,
        "",
    ),
];

/// The word that starts the coordinator. The system's service runs it, not a
/// host, so it is not in the list above.
pub const SERVICE: &str = "run";

/// Finds a command by the word typed after `hostmux`.
#[must_use]
pub fn find(name: &str) -> Option<&'static Command> {
    COMMANDS.iter().find(|command| command.name == name)
}

/// The command list as JSON, for programs and AI agents.
///
/// The document has a `schema` number that changes only when a field is
/// removed or changes meaning.
///
/// # Panics
///
/// Never: the list has nothing in it that JSON cannot hold.
#[must_use]
pub fn to_json(version: &str) -> String {
    #[derive(Serialize)]
    struct List<'a> {
        schema: u32,
        hostmux: &'a str,
        commands: &'a [Command],
    }
    let list = List {
        schema: 1,
        hostmux: version,
        commands: COMMANDS,
    };
    serde_json::to_string(&list).expect("text, numbers and truth values")
}
