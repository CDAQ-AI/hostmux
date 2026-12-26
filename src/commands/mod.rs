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
}

const fn planned(name: &'static str, summary: &'static str, changes: bool) -> Command {
    Command {
        name,
        summary,
        changes,
        status: Status::Planned,
    }
}

const fn available(name: &'static str, summary: &'static str) -> Command {
    Command {
        name,
        summary,
        changes: false,
        status: Status::Available,
    }
}

/// Every command, in the order a host meets them.
pub const COMMANDS: &[Command] = &[
    planned(
        "check",
        "Read the machine and show what setup would change",
        false,
    ),
    planned(
        "setup",
        "Choose marketplaces, read the plan, confirm and apply it",
        true,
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
    planned(
        "uninstall",
        "Reverse every recorded change and say what is left",
        true,
    ),
    available(
        "commands",
        "List every command and whether this build has it",
    ),
    available("help", "Show help for hostmux or for one command"),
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
