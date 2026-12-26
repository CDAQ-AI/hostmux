//! The list of commands, and whether this build can run each one.
//!
//! The list is data so that the help text, `hostmux commands`, the README and
//! the guide for AI agents all say the same thing. A test compares each of
//! them with this table.

#[cfg(test)]
mod tests;

/// Whether this build can run a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// The command works in this build.
    Available,
    /// The command is designed and is not built yet.
    Planned,
}

impl Status {
    /// The word used for this status in every listing.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Available => "available",
            Self::Planned => "planned",
        }
    }
}

/// One command of the tool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

/// Finds a command by the word typed after `hostmux`.
#[must_use]
pub fn find(name: &str) -> Option<&'static Command> {
    COMMANDS.iter().find(|command| command.name == name)
}

/// The command list as JSON, for programs and AI agents.
///
/// The document has a `schema` number that changes only when a field is
/// removed or changes meaning.
#[must_use]
pub fn to_json(version: &str) -> String {
    let mut json = String::from("{\"schema\":1,\"hostmux\":");
    push_string(&mut json, version);
    json.push_str(",\"commands\":[");
    for (index, command) in COMMANDS.iter().enumerate() {
        if index > 0 {
            json.push(',');
        }
        json.push_str("{\"name\":");
        push_string(&mut json, command.name);
        json.push_str(",\"summary\":");
        push_string(&mut json, command.summary);
        json.push_str(",\"changes\":");
        json.push_str(if command.changes { "true" } else { "false" });
        json.push_str(",\"status\":");
        push_string(&mut json, command.status.as_str());
        json.push('}');
    }
    json.push_str("]}");
    json
}

/// Appends `text` to `json` as a JSON string.
fn push_string(json: &mut String, text: &str) {
    json.push('"');
    for character in text.chars() {
        match character {
            '"' => json.push_str("\\\""),
            '\\' => json.push_str("\\\\"),
            '\n' => json.push_str("\\n"),
            '\r' => json.push_str("\\r"),
            '\t' => json.push_str("\\t"),
            control if u32::from(control) < 0x20 => {
                json.push_str(&format!("\\u{:04x}", u32::from(control)));
            }
            other => json.push(other),
        }
    }
    json.push('"');
}
