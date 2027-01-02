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

#[cfg_attr(feature = "usage", allow(dead_code))]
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
  1  Failed: something could not be read, so nobody can tell. That is so too if the
     coordinator runs and does not answer. One that has just started may need a minute";

const UI: &str = "\
Options:
  --port <port>  Serve the page on this port. Without it, on one that is free

It prints a link that opens the page once, within 10 minutes, and the ssh line that you
need if your browser is on another computer. The page answers on this machine's own
address alone, and only to the browser that opened the link.

Many machines have an sshd that refuses such a line. ssh then stays up, says
`administratively prohibited` once the browser connects, and the browser says that the
connection was reset. Setup, status and the other commands do the same at the terminal, and
a browser on the machine itself needs no ssh line. Whoever runs the machine can allow it for
one user and one port, which docs/web.md shows:
https://github.com/CDAQ-AI/hostmux/blob/main/docs/web.md

With root, the page sets the machine up as `hostmux setup` does: the same questions, the
same plan, a tick for each risk and a typed yes. A setup that was stopped in one goes on in
the other. On a machine that is set up it shows how the machine stands, as `hostmux status`
does, keeps that current, and begins the other commands, each with its own plan and yes.
Without root it changes nothing, and cannot show who has the GPUs: only root is told.

Leave the command running while you use the page. You can close the page while something
runs, and not the command. It ends by itself 30 minutes after the last use, and never while
something runs. An open page that keeps itself current is a use. After an
upgrade, start it again.

Exit status:
  0  You stopped the page, or nobody used it any more
  4  Nobody opened the link while it was good
  1  Failed: the port could not be used
  2  It was given an option that it does not know";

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

If NVIDIA's driver, Docker, NVIDIA's container toolkit or Vast's own software is not
there, it offers to install it, which it cannot undo. Each needs a yes of its own. That
part ends with 4: run setup again for what comes next. After a driver you start the
machine again first: hostmux never does. docs/installers.md says what each one does. A
build that connects Clore.ai offers Clore.ai's software too. No release connects it yet.

The answers file may belong to root or to you, and nobody else may be able to write it.

A key is never an option. Setup asks for it without showing it, or reads it from the
file or variable that the answers file names.

The answers file is YAML. Only `format` and `marketplaces` are always needed:

  format: 1
  marketplaces:
    vast:
      listing: create               # create, change, keep or later
      commitments:                  # for create and change, with no default
        end_date: 2027-03-01        # the offer ends as this day begins, in UTC
        minimum_bid: 0.10           # dollars for one GPU-hour
      advanced:                     # only for other values than the usual ones
        price_disk: 0.10            # dollars for a GB of disk in a month
        price_inetu: 0              # dollars for a GB that a renter sends
        price_inetd: 0              # dollars for a GB that a renter receives
        credit_discount_max: 0      # the largest discount for paying in advance
        vol_size: 0                 # GB of disk that are offered as volumes
      keys:
        coordinator:
          file: /root/vast-key      # or: variable: VAST_KEY
        setup:                      # only for create and change
          file: /root/vast-setup-key
        install_command:            # only if Vast's software is missing: the
          file: /root/vast-install  # command that Vast's console gives you
      ports: 40000-40200            # and the open ports that its installer is given
  prices:                           # dollars for one on-demand GPU-hour, by model
    NVIDIA GeForce RTX 4090: 0.42
  priority: never_displace          # or on_demand_first
  rehearse: false                   # prove at the end that sharing works
  installer_may_report: false       # CDAQ's installer may report its steps
  look_for_newer_version: false
  accept_risks: []                  # each risk by its id
  accept_installs: []               # each step that installs something, by its name

`machine`, beside `listing`, is for a marketplace's number or ID for this machine that
setup cannot find, as on Clore.ai and Lium. Their pages in docs/marketplaces have the
other values there.
`installer_may_report` is read and does nothing in this build. With
`look_for_newer_version: true`, `status` asks GitHub each time whether there is a newer
version, in a build that can fetch one. `hostmux check --json` says of each marketplace
whether this build `connects` it and `lists` there. Where it does not list, setup shows
every value and where you enter it.

Exit status:
  0  It is set up, as the answers say
  4  Needs attention: something has to be put right or accepted first, or a part that
     installs is done and setup has to be run again
  1  Failed: a step failed, or something could not be read, such as an answer of a
     coordinator that runs. One that has just started may need a minute
  3  This build cannot do what the answers ask for";

const STATUS: &str = "\
Options:
  --json     Print it for a program
  --changes  List what setup changed on this machine, from its record, and nothing else

It shows each marketplace's state, who has each GPU, every hold with its age, whether
sharing was shown to work, and the last alerts. It names each step of setup that no
longer holds, with the command that puts it right. It needs root, and changes
nothing. It asks the coordinator and no marketplace. If the coordinator does not
answer, it looks at the machine by itself, and shows the holds that were written down
last. If you said in setup that it may, it asks GitHub whether there is a newer version.

Exit status:
  0  Ready: nothing needs you
  4  Needs attention: it says what, and what to do about it
     That is so too for a step or the GPUs that could not be looked at
  1  Failed: the coordinator does not answer although it runs, or its settings or holds
     could not be read, so nobody can tell";

const REPAIR: &str = "\
Options:
  --yes         Say yes to the plan as it is at that moment, for a scheduler of yours
  --dry-run     Show the plan and stop
  --lost-holds  Begin with a new file of holds, if the one of the coordinator is gone or
                damaged and it does not start. Not with --yes

It looks at each step of setup that the marketplaces need, shows what no longer holds
and what it would do, and does it after a yes. It needs root, also with --dry-run. Each
step is repaired by itself, so one that fails keeps no other from being repaired. It
asks no marketplace. Some steps start the coordinator again, which keeps every hold. If
that would not come up again, such a step is left and the coordinator goes on. One that
is stopped is not started: it says so. What only you can put right, such as a key that
is gone, it names with what to do.

With --lost-holds it does nothing of that. It shows what is still known of who has a
GPU, and what is not. A renter whom nobody knows could then be double-booked, so only
a yes that you type goes on. What could be read stays, the damaged file is kept, and
the coordinator is started. If a rehearsal had failed, that can be lost too: run
`sudo hostmux verify --rehearse` afterwards.

The coordinator never repairs anything by itself.

Exit status:
  0  Every step holds, or with --dry-run the plan would put all of it right
  4  Needs attention: there was no yes, or something is left for you to do
  1  Failed: a step could not be repaired, or something could not be read, such as an
     answer of a coordinator that runs. One that has just started may need a minute";

const LIST: &str = "\
Usage: hostmux list <marketplace> [options]

Options:
  --answers <file>  Take the values from this file and ask none of the questions
  --yes             Say yes to the plan as it is at that moment. Only with --answers
  --plan <digest>   With --yes: only to the plan with this digest, which the dry run
                    prints
  --dry-run         Show the plan and stop
  --json            Print the plan for a program. Only with --answers and --dry-run

It is for your listing on a marketplace that is connected: a new one, or new values for
the one that is there. A build that can list shows what is there beside what would be
sent, asks as setup does, and sends it. One that cannot, as a release, sends nothing: it
shows the values, and you enter them there. `lists` in `hostmux check --json` says which
of the two this is.

A listing that is there changes only after a yes that names it, or with `change` in the
file. This command never ends one, and touches no other marketplace.

The file is the one that setup takes. Only that marketplace's part, `prices` and
`accept_risks` are used, and its `listing` has to be `create` or `change`.

It needs root and a machine that is set up and whole, with a coordinator that runs. It
does not start or repair anything. On a marketplace that hostmux blocks GPUs on, nothing
is sent while someone has a GPU.

Exit status:
  0  The listing is there with these values, or you left it as it is. From a build that
     cannot list: nothing was sent, and the values that it showed are yours to enter
  4  Needs attention: something has to be put right or accepted first
  1  Failed: something could not be read, or what became of the listing cannot be told
  3  This build cannot connect that marketplace";

const ADD: &str = "\
Usage: hostmux add <marketplace> [options]

Options:
  --answers <file>  Take the answers from this file and ask none of the questions
  --yes             Say yes to the plan as it is at that moment. Only with --answers
  --plan <digest>   With --yes: only to the plan with this digest, which the dry run
                    prints
  --dry-run         Show the plan and stop
  --json            Print the plan for a program. Only with --answers and --dry-run

It connects one more marketplace to a machine that is set up: its key, its risks, each
with a yes, its steps and its listing, by the rules of setup. The marketplaces that are
connected stay as they are. A run that was stopped goes on when you run it again.

The file is the one that setup takes. Only that marketplace's part, `prices`,
`accept_risks` and `rehearse` are used. The priority stays the one that you have:
`hostmux set priority` changes it.

It needs root, and a coordinator that runs: it does not start one that is stopped. The
coordinator starts again with its new settings, which keeps every hold.

Exit status:
  0  It is connected
  4  Needs attention: something has to be put right or accepted first
  1  Failed: a step failed, or something could not be read, such as an answer of a
     coordinator that runs. One that has just started may need a minute
  3  This build cannot connect that marketplace";

const REMOVE: &str = "\
Usage: hostmux remove <marketplace> [options]

Options:
  --yes      Say yes to the plan as it is at that moment
  --dry-run  Show the plan and stop

It takes one marketplace out of the coordinator's settings, ends the blocks that hostmux
has there, and deletes its key from this machine. The marketplace's own software stays.
It never ends a listing: it says where you do. As long as a block is left, or it cannot be
told although the marketplace answered before, the key stays and it is run again.

Without hostmux watching it, a marketplace could rent out a GPU that another one's renter
has. So as long as another marketplace is connected, it refuses while this one lists the
machine or has anyone on it. End the listing first, and wait until its renters have gone.
If nobody can tell, because the key is refused for example, only a second yes that you
type goes on, and --yes does not say it. If no other marketplace stays, it says what goes
on without hostmux and asks.

A marketplace whose own agent asks hostmux for each GPU keeps the machine until you have
removed that agent, whoever installed it. It names the command.

It needs root, and a coordinator that runs. A run that was stopped goes on when you run
it again.

Exit status:
  0  It is removed, or it was not connected
  4  Needs attention: it cannot go yet, there was no yes, or it is removed and something
     that needs you is left
  1  Failed: it stopped on the way, or something could not be read
  3  This build cannot connect that marketplace";

const SET: &str = "\
Usage: hostmux set priority <never_displace|on_demand_first> [options]

Options:
  --answers <file>  Take the risks that you accept from this file's `accept_risks`.
                    Nothing else of the file is used
  --yes             Say yes to the plan as it is at that moment. It accepts no risk
  --dry-run         Show the plan and stop

With never_displace, the default, a renter keeps their GPU until they finish. With
on_demand_first, an on-demand renter of one marketplace may take a GPU from an
interruptible renter of another one.

It shows what is set and what would be. on_demand_first has risks on the marketplaces that
are connected, and each needs a yes of its own: typed, or in the file. To go back to the
default always works.

It applies to new requests only, and ends no rental. The coordinator starts again to read
it, which keeps every hold. One that is stopped is not started. A `hostmux setup` that you
run later writes the priority of its own answers.

Exit status:
  0  It is set
  4  Needs attention: a risk was not accepted, there was no yes, something has to be put
     right first, or it is set and the coordinator does not run or may not have read it
  1  Failed: it stopped on the way, or something could not be read, such as an answer of
     the coordinator's
  3  This build cannot displace a renter";

const RESERVE: &str = "\
Usage: hostmux reserve <marketplace> <number> [options]

Options:
  --yes             Say yes to the plan as it is at that moment
  --dry-run         Show the plan and stop

It keeps this number of the machine's GPUs for one marketplace, until you say otherwise.
Only a renter of that marketplace gets them, also after a restart. The number is how many
are to be kept, not how many more. A smaller one gives some back, and 0 ends it.

hostmux picks the GPUs: first those that a renter of this marketplace has already, then
free ones. The plan names them. Nobody is made to go, and no rental ends.

A marketplace that can only be blocked as a whole, as Vast, rents out none of the machine's
free GPUs while one is kept for another marketplace. The plan says so before you say yes.

Exit status:
  0  As many are kept as you asked for
  4  Needs attention: there are not that many to keep, there was no yes, the coordinator
     does not run, or it refused one. What was done before that stays
  1  Failed: something could not be read, or the coordinator did not answer. Run it again:
     nothing is done twice
  3  This build cannot connect that marketplace";

const RELEASE: &str = "\
Usage: hostmux release <hold>

`hostmux status` shows each hold with its name. This is for one that nobody ends, for
example because the marketplace's agent lost its memory of it.

It shows the hold, who has it and since when, and asks for a typed yes. Clearing a hold
frees its GPUs on every marketplace. A renter still running there would then be
double-booked. So if a process or a container is on the GPUs, or that cannot be told,
it asks for a second yes. It needs root and a person at a terminal: nothing says yes
to it in advance.

Exit status:
  0  The hold is cleared
  4  Needs attention: there is no such hold, it is not granted yet, there was no yes, or
     the coordinator does not run
  1  Failed: the coordinator did not clear it, or that cannot be told";

const UNINSTALL: &str = "\
Options:
  --yes      Undo everything without asking
  --dry-run  Show what would be undone and stop

It needs root. It refuses while a marketplace holds a GPU. It undoes what setup
recorded, the service first, and says what is left. It removes no driver, no Docker and
no marketplace's software, and says how you do. It never ends a listing: it says
where you do. It names the blocks that hostmux made on a marketplace and that are
still there.

Exit status:
  0  hostmux is gone, and nothing that needs you is left on a marketplace
  4  Needs attention: it did not start, or hostmux is gone and something that needs
     you is left on a marketplace, or that cannot be told
  1  Failed: it stopped on the way, or something could not be read";

const UPGRADE: &str = "\
Options:
  --to <version>    That version, and not the newest one. The only way to an older one
  --answers <file>  Take the risks that you accept from this file's `accept_risks`.
                    Nothing else of the file is used
  --yes             Say yes to the plan as it is at that moment. It accepts no risk
  --dry-run         Fetch and check the release, show the plan and stop

It fetches a release from the project's page on GitHub and checks its signature, its
version and its checksum. Nothing of it is run or written before that. The new hostmux
then looks whether it would come up on this machine, and shows its own plan: usually its
program alone, and the files of setup that it has otherwise. A risk that the installed one
did not name needs a yes of its own: typed, or in the file.

The coordinator starts again with the new program, which keeps every hold and touches no
renter. If it does not stay up, the old program is put back. One that is stopped is not
started. A run that was stopped goes on when you run it again.

It needs root, also with --dry-run. hostmux never does this by itself.

Exit status:
  0  It is installed, or there is nothing newer
  4  Needs attention: something has to be put right or accepted first, there was no yes,
     or it is installed and something is left for you to do
  1  Failed: the release could not be fetched or is not the signed one, the old program
     was put back, or something could not be read
  3  This build cannot fetch a release, or has no key to check one with";

const VERIFY: &str = "\
Options:
  --json      Print the answers for a program
  --rehearse  First show that sharing works: take one free GPU, look that each
              marketplace that hostmux watches offers nothing of the machine meanwhile,
              give it back, and look that all is offered again. It needs a moment in
              which nobody comes or goes and no interruptible renter is there, and
              changes nothing in what is known if it cannot tell. Nobody can rent that
              GPU meanwhile, nor any free GPU on a marketplace that can only be blocked
              on all of them at once, as Vast. If it is cut off, that stays so: run it
              again, and it ends that first

It asks each marketplace that is connected whether a renter can rent this machine
now, and otherwise says what that waits for and whose move it is. It needs root to
read the keys. Without --rehearse it changes nothing.

Exit status:
  0  Ready: a renter can rent it on each of them, or renters have all of it
  4  Needs attention: something is waited for, no marketplace is connected, a
     rehearsal failed, or none could be made
  1  Failed: a marketplace cannot be asked, its answer does not say, or how the
     rehearsal went cannot be told
  3  This build cannot ask one of them";

#[cfg(feature = "usage")]
const USAGE: &str = "\
Usage: hostmux usage [options]
       hostmux usage earnings <on|off> <marketplace> [--yes] [--dry-run]
       hostmux usage clear

Options:
  --days <number>  The last days up to today, 30 if you do not say, 400 at the most
  --from <day>     From this day on, as in 2026-01-31, in place of --days
  --to <day>       Up to this day and with it. Today if you do not say
  --by-day         A row for each day
  --rentals        A row for each rental, with its GPUs and its times
  --json           Print all of it for a program
  --csv            Print the same table for a spreadsheet, with lengths in seconds
  --follow         Stay open and show each change. Only --json goes with it

It asks the coordinator, which keeps a record of who had each GPU for 400 days, on this
machine alone. Days are in UTC. Time in which the coordinator did not run is not
recorded: it is shown as that, and is neither idle nor in a share.

`earnings on` has the coordinator ask a marketplace, at most once an hour, what you earned
there. It is off until you turn it on. The plan says which permission the key needs. The
coordinator starts again to read the setting, which keeps every hold.

`clear` removes the record and the kept earnings, after a typed yes.

Exit status:
  0  It is shown, set or removed
  4  Needs attention: the coordinator does not run, there was no yes, or something has to be
     put right first
  1  Failed: the coordinator did not answer or cannot read its record, or something could
     not be written
  3  This build cannot read that marketplace's earnings";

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
    available(
        "status",
        "Show each marketplace's state and who holds each GPU",
        false,
        STATUS,
    ),
    available(
        "verify",
        "Ask each marketplace whether the machine can be rented",
        false,
        VERIFY,
    ),
    available(
        "repair",
        "Re-apply a setup step that no longer holds",
        true,
        REPAIR,
    ),
    available(
        "release",
        "Clear a hold whose renter has gone",
        true,
        RELEASE,
    ),
    available(
        "list",
        "Create or change a listing, or show what to enter for it",
        true,
        LIST,
    ),
    available(
        "add",
        "Add a marketplace to a machine that is set up",
        true,
        ADD,
    ),
    available("remove", "Stop sharing with one marketplace", true, REMOVE),
    available(
        "set",
        "Change the priority between kinds of renter",
        true,
        SET,
    ),
    available(
        "reserve",
        "Keep some GPUs for one marketplace",
        true,
        RESERVE,
    ),
    #[cfg(feature = "usage")]
    available(
        "usage",
        "Show which marketplace rented the GPUs and when",
        true,
        USAGE,
    ),
    #[cfg(not(feature = "usage"))]
    planned(
        "usage",
        "Show which marketplace rented the GPUs and when",
        false,
    ),
    available(
        "ui",
        "Serve setup and status as a page in your own browser",
        true,
        UI,
    ),
    available(
        "upgrade",
        "Fetch a signed release and apply its new steps",
        true,
        UPGRADE,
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
