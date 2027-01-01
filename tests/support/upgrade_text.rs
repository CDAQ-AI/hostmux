//! Every sentence that an upgrade can say, and what has to be so if it is said.
//!
//! A run's text is read from its beginning to its end. A sentence that is not listed here fails
//! the test, so a new one is not said before somebody wrote down when it is true.

use std::fmt::Write as _;

use hostmux::Exit;
use hostmux::engine::program::{BEFORE, NOTE};
use hostmux::engine::simulated::{Content, Item};
use serde_json::Value;

const SETTINGS: &str = "/etc/hostmux/coordinator.json";
const BOOK: &str = "/var/lib/hostmux/holds.json";

/// How the coordinator is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Coordinator {
    /// It runs a program that calls itself so. It may not answer.
    Runs(String),
    /// It ends again and again.
    Crashes,
    Stopped,
}

/// The machine at one moment.
#[derive(Clone, Debug)]
pub struct Moment {
    pub content: Content,
    /// The version of the program in place.
    pub version: String,
    /// The one of the program that is kept.
    pub kept: Option<String>,
    pub coordinator: Coordinator,
}

impl Moment {
    fn note(&self) -> Option<Value> {
        match self.content.items.get(NOTE) {
            Some(Item::File(file)) => serde_json::from_slice(&file.bytes).ok(),
            _ => None,
        }
    }

    fn left(&self) -> String {
        let there = [BEFORE, NOTE].into_iter();
        let there: Vec<_> = there
            .filter(|it| self.content.items.contains_key(*it))
            .collect();
        there.join(" and ")
    }

    fn runs(&self, version: &str) -> bool {
        matches!(&self.coordinator, Coordinator::Runs(it) if it == version)
    }

    fn is_up(&self) -> bool {
        matches!(self.coordinator, Coordinator::Runs(_))
    }
}

/// What one process did: the installed hostmux, or the one that takes over from it.
#[derive(Clone, Debug)]
pub struct Half {
    pub text: String,
    pub before: Moment,
    pub after: Moment,
    pub calls: Vec<String>,
    /// How the process ended. Nothing if a fault ended it: nobody knows what it still wrote.
    pub exit: Option<Exit>,
    /// Something was made to fail, or did not answer.
    pub has_fault: bool,
    /// The version of the program that ends again and again.
    pub crashing: Option<String>,
    pub takes_over: bool,
}

type Check = fn(&Half, &[String]) -> bool;

const ANY: Check = |_, _| true;
/// Only said if something did not answer.
const FAULT: Check = |it, _| it.has_fault;
/// The command that is named goes on, because the note is there.
const GOES_ON: Check = |it, _| it.after.note().is_some();
const LEFT: Check = |it, said| it.before.left() == said[0];
const BOTH_LEFT: Check = |it, said| is_note(it, &said[0]) && it.before.left() == said[1];
const NO_CALL: Check = |it, _| it.calls.is_empty();
/// At that moment. The old program can be put back after it.
const DOWN: Check = |it, _| !it.after.is_up() || it.text.contains(" is back in place.");
const RAN_ON: Check =
    |it, _| it.after.is_up() || it.before.is_up() || it.text.contains(" is back in place.");
const HELD: &str = "It keeps every hold, and no renter is touched. It grants none and sees no new \
                    rental until its first look has ended, which can take a minute";

fn starts(it: &Half) -> bool {
    let is_start = |it: &String| it == "start hostmux" || it == "reload Coordinator";
    it.calls.iter().any(is_start)
}

fn is_note(it: &Half, named: &str) -> bool {
    it.before.note().is_some_and(|note| {
        let (from, to) = (&note["from"], &note["to"]);
        let (from, to) = (from.as_str().unwrap_or(""), to.as_str().unwrap_or(""));
        let named = named.to_lowercase();
        match from == to {
            true => named == format!("an upgrade to hostmux {to}"),
            false => named == format!("an upgrade from hostmux {from} to {to}"),
        }
    })
}

/// The program that is said to come back is another one than the one that is started, and it is
/// there now.
fn can_come_back(it: &Half, back: &str) -> bool {
    let is_there = it.before.version == back || it.before.kept.as_deref() == Some(back);
    let started = if it.takes_over && !it.text.contains("is in place. The plan.") {
        let put = it.text.split("- puts hostmux ").nth(1);
        put.and_then(|it| it.split(' ').next()).unwrap_or("")
    } else {
        &it.before.version
    };
    // The one that is kept from now on is the one of the earlier upgrade, if that is gone by.
    let is_that_one = match it.text.contains("- goes by what an upgrade") {
        true => it.before.kept.as_deref() == Some(back),
        false => true,
    };
    is_there && is_that_one && started != back
}

fn owes_nothing(it: &Half) -> bool {
    let Some(note) = it.before.note() else {
        return false;
    };
    let went_back = note["from"] == note["to"] && it.before.coordinator == Coordinator::Stopped;
    let is_owed = note["ran"] == true && (note["started"] != "old" || went_back);
    !is_owed || runs_now(it, &it.before.version)
}

/// Patterns: `{v}` is a version, `{p}` one path or two, `{u}` names an upgrade, and `{e}` is what
/// was reported, which has no end of a sentence in it.
const KNOWN: &[(&str, Check)] = &[
    // What is there, and what is fetched.
    ("hostmux {v} is installed.", |it, said| {
        it.after.version == said[0]
    }),
    ("hostmux {v} is installed already.", |it, said| {
        it.after.version == said[0]
    }),
    ("That is the one that was asked for.", ANY),
    ("It is the newest release.", ANY),
    (
        "At this moment the coordinator runs hostmux {v}.",
        |it, said| runs_now(it, &said[0]),
    ),
    (
        "At this moment the coordinator runs, and does not say which hostmux it is.",
        |it, _| it.before.coordinator != Coordinator::Stopped,
    ),
    ("At this moment the coordinator does not run.", |it, _| {
        !it.after.is_up() || it.before.coordinator == Coordinator::Crashes
    }),
    (
        "At this moment which hostmux the coordinator runs cannot be told.",
        FAULT,
    ),
    (
        "Fetching hostmux {v}. Its list is signed with the project's key. Nothing of it is run or \
         written before it was compared with that.",
        ANY,
    ),
    (
        "What was done above stays as it is, whatever the new hostmux says from here on.",
        ANY,
    ),
    ("Nothing more was changed.", ANY),
    // An upgrade that was not ended.
    (
        "{u} was stopped on its way. hostmux {v} is in place, and that upgrade owes the \
         coordinator nothing.",
        |it, said| is_note(it, &said[0]) && it.before.version == said[1] && owes_nothing(it),
    ),
    (
        "{u} was stopped on its way. This goes on from there to the version that you asked for.",
        |it, said| is_note(it, &said[0]),
    ),
    (
        "{u} was stopped on its way. hostmux {v} is in place.",
        |it, said| is_note(it, &said[0]) && it.before.version == said[1],
    ),
    ("The coordinator runs with it.", |it, _| {
        runs_now(it, &it.before.version)
    }),
    (
        "hostmux: the coordinator runs, and answers as hostmux {v}. `systemctl restart hostmux` \
         has it start with that one, and keeps every hold.",
        |it, said| it.before.runs(&said[0]) && it.before.version != said[0],
    ),
    (
        "hostmux: the coordinator runs, and did not answer. One that has just started may need a \
         minute, and `hostmux status` says how it is then.",
        |it, _| it.before.is_up() || it.has_fault,
    ),
    (
        "hostmux: the coordinator does not stay up, so no GPU is protected from a double booking. \
         `journalctl -u hostmux` says why it ends.",
        |it, _| it.before.coordinator == Coordinator::Crashes,
    ),
    (
        "hostmux: the coordinator does not run, so no GPU is protected from a double booking. \
         `systemctl start hostmux` starts it, and `journalctl -u hostmux` says why it ended.",
        DOWN,
    ),
    (
        "hostmux: the coordinator does not run, so no GPU is protected from a double booking. That \
         is so now: systemd is starting it again by itself, unless somebody is just stopping it. \
         Look again in a moment, with `hostmux status`. If it stays so, `journalctl -u hostmux` \
         says why it ends.",
        |it, _| it.after.coordinator == Coordinator::Crashes,
    ),
    (
        "hostmux: the coordinator does not run, so no GPU is protected from a double booking. It \
         cannot be started before this is put right: {e}. `hostmux repair` writes it anew, or says \
         what is in the way.",
        DOWN,
    ),
    (
        "Without `--dry-run` this removes what that upgrade kept: {p}.",
        |it, said| LEFT(it, said) && it.calls.is_empty(),
    ),
    ("- Removing what that upgrade kept: {p}", LEFT),
    (
        "hostmux: what the upgrade kept could not all be removed: {e}. Still there: {p}. `sudo \
         hostmux upgrade` tries it once more.",
        |it, said| it.after.left() == said[1] && GOES_ON(it, said),
    ),
    (
        "hostmux: what the upgrade kept could not all be removed: {e}. Still there: {p}. hostmux \
         {v} is in place as before, and the coordinator was not touched. `sudo hostmux upgrade` \
         goes on from there.",
        |it, said| {
            it.after.left() == said[1]
                && it.after.version == said[2]
                && it.before.version == said[2]
                && !starts(it)
                && GOES_ON(it, said)
        },
    ),
    // A plan.
    ("The plan. Nothing has changed yet.", |it, _| {
        it.text.matches("Nothing has changed yet").count() == 1
    }),
    (
        "- puts hostmux {v} in the place of hostmux {v}, at /usr/local/bin/hostmux",
        |it, said| it.before.version == said[1] && !(said[0] == "1.0.0" && said[1] != "1.0.0"),
    ),
    (
        "- puts hostmux {v} in the place of hostmux {v}, at /usr/local/bin/hostmux, which is an \
         older version than the one that is there",
        |it, said| it.before.version == said[1] && said[0] < said[1],
    ),
    ("- removes what the upgrade kept: {p}", LEFT),
    (
        "- removes what {u} kept, which was not ended: {p}",
        BOTH_LEFT,
    ),
    (
        "- goes by what {u} kept, which was not ended: {p}",
        BOTH_LEFT,
    ),
    (
        "- has the coordinator start again with hostmux {v}.",
        |it, _| it.before.coordinator != Coordinator::Stopped,
    ),
    (
        "- has the coordinator, which does not stay up now, start again with hostmux {v}.",
        |it, _| it.before.coordinator == Coordinator::Crashes,
    ),
    (
        "- starts the coordinator with hostmux {v}. It does not run now, and it ran when the \
         upgrade began that was not ended, so that one still owes it the start.",
        |it, _| {
            it.before.coordinator == Coordinator::Stopped
                && it.before.note().is_some_and(|note| note["ran"] == true)
        },
    ),
    (
        "- looks that the coordinator answers with hostmux {v}, which it was to start with before. \
         It is not started again for that",
        |it, said| it.before.coordinator != Coordinator::Stopped && it.before.version == said[0],
    ),
    (
        "- looks that the coordinator answers with hostmux {v}, which it was to start with before. \
         It is not started again for that.",
        |it, said| it.before.coordinator != Coordinator::Stopped && it.before.version == said[0],
    ),
    (
        "- leaves the coordinator as it is. It does not run, and this does not start it",
        |it, _| {
            it.before.coordinator == Coordinator::Stopped
                && !it.calls.contains(&"start hostmux".to_owned())
        },
    ),
    (HELD, ANY),
    // With a stop, if something follows it.
    (
        "It keeps every hold, and no renter is touched. It grants none and sees no new rental \
         until its first look has ended, which can take a minute.",
        ANY,
    ),
    (
        "If it does not stay up, hostmux {v} is put back",
        |it, said| can_come_back(it, &said[0]),
    ),
    (
        "If it does not stay up, hostmux {v} is put back, unless what is below is in place by then",
        |it, said| can_come_back(it, &said[0]) && it.text.contains("also does this:"),
    ),
    (
        "If it does not stay up, hostmux {v} is put back, unless what is below was begun by then: \
         setup's record has another form after that",
        |it, said| can_come_back(it, &said[0]) && it.text.contains("also does this:"),
    ),
    (
        "If it does not stay up, hostmux {v} stays in place: the one that was kept is this same \
         one",
        |it, said| it.before.kept.as_deref() == Some(&said[0]),
    ),
    (
        "If it does not stay up, hostmux {v} stays in place: no other program is kept",
        |it, said| {
            let kept = it.before.kept.as_deref();
            kept.is_none() || kept == Some(&said[0])
        },
    ),
    (
        "If it does not stay up, hostmux {v} stays in place: the holds are not in the form any \
         more that they had with the old one",
        |it, _| it.before.note().is_some_and(|note| note["holds"] != 1),
    ),
    (
        "If it does not stay up, hostmux {v} stays in place: setup's record is not in the form \
         any more that it had with the old one",
        ANY,
    ),
    (
        "If it does not stay up, hostmux {v} stays in place: \
         /etc/systemd/system/hostmux.service or /etc/hostmux/coordinator.json is not as it was \
         with the old one",
        ANY,
    ),
    (
        "If it does not stay up, hostmux {v} stays in place: \
         /etc/systemd/system/hostmux.service or /etc/hostmux/coordinator.json is not as it was \
         with the old one. If what is below is undone and that is as it was, hostmux {v} is put \
         back",
        |it, said| can_come_back(it, &said[1]) && it.text.contains("also does this:"),
    ),
    ("Once it runs, it also does this:", ANY),
    ("It also does this:", |it, _| {
        it.before.coordinator == Coordinator::Stopped
    }),
    (
        "This machine 1. Install the coordinator's service. It runs as the user hostmux in the \
         group docker, through which it reads the containers. Whoever is in that group can do on \
         this machine what root can. - replaces {p}, which setup wrote before. systemd reads its \
         files again, and services keep running. If the coordinator runs, it starts again after \
         this, or after a later change that it needs too, and keeps every hold 2 other steps are \
         done already.",
        ANY,
    ),
    (
        "This hostmux names risks that the installed one did not. Each needs a yes of its own.",
        ANY,
    ),
    (
        "This hostmux was not told which risks the installed one names. So it asks for each of \
         them, also for those that you have accepted before.",
        ANY,
    ),
    ("This was a dry run. Nothing was changed.", NO_CALL),
    // What is done.
    ("- Putting hostmux {v} in place", ANY),
    (
        "- Looking whether the coordinator answers, which can take a minute",
        ANY,
    ),
    (
        "- Looking whether the coordinator stays up, which takes some seconds",
        ANY,
    ),
    (
        "- Install the coordinator's service. It runs as the user hostmux in the group docker, \
         through which it reads the containers. Whoever is in that group can do on this machine \
         what root can",
        ANY,
    ),
    ("Every step of setup holds again.", ANY),
    ("What was repaired holds again.", ANY),
    (
        "The coordinator looks again within half a minute if it knew of this, and grants holds \
         that depend on a step once it has seen that the step holds. `hostmux status` says what it \
         knows.",
        |it, _| it.after.is_up(),
    ),
    ("These steps still do not hold:", ANY),
    ("- machine-service: {e} is not as setup left it", ANY),
    // What went wrong.
    ("Nothing was changed.", NO_CALL),
    // The run goes on after it, and can change something.
    ("Nothing was changed so far.", |it, _| {
        it.text.contains("so it is left as it is")
    }),
    (
        "hostmux: another run changed this machine meanwhile, or somebody did. Nothing was changed \
         by this one. Run it again to see how it is now.",
        NO_CALL,
    ),
    (
        "hostmux: hostmux {v} could not be put in place: {e}. hostmux {v} is there as before, and \
         the coordinator was not touched. Put that right and run this again.",
        |it, said| it.after.version == said[2] && it.before.version == said[2] && !starts(it),
    ),
    (
        "hostmux: hostmux {v} is in place, and whether it is there to stay cannot be told: {e}. \
         The coordinator was not touched. `sudo hostmux upgrade` goes on from there.",
        |it, said| it.after.version == said[0] && !starts(it) && GOES_ON(it, said),
    ),
    (
        "hostmux: hostmux {v} could not be put in place: {e}. Which of the two is at \
         /usr/local/bin/hostmux now cannot be told. Either is whole, and the coordinator was not \
         touched. `sudo hostmux upgrade` goes on from there.",
        |it, said| it.has_fault && !starts(it) && GOES_ON(it, said),
    ),
    (
        "hostmux: hostmux {v} is in place, and the upgrade is not at its end:",
        |it, said| it.after.version == said[0] && GOES_ON(it, said),
    ),
    ("the coordinator was not told to start: {e}.", |it, _| {
        !starts(it)
    }),
    (
        "the coordinator runs, and answers as hostmux {v}. It was not started again.",
        |it, said| it.after.runs(&said[0]),
    ),
    (
        "the coordinator runs, and has not answered yet. Its first look may need more \
         time. If it stays so, `journalctl -u hostmux` says what it does, and `sudo hostmux upgrade \
         --to <version>` puts another release than {v} in place.",
        |it, said| it.after.is_up() && it.after.version == said[0],
    ),
    (
        "whether the coordinator runs with it cannot be told: {e}.",
        FAULT,
    ),
    (
        "not everything that it has otherwise was done and is seen to hold.",
        ANY,
    ),
    (
        "what the upgrade kept could not all be removed: {e}. Still there: {p}.",
        |it, said| it.after.left() == said[1],
    ),
    ("hostmux {v} is kept.", |it, said| {
        it.after.kept.as_deref() == Some(&said[0])
    }),
    ("`sudo hostmux upgrade` goes on from there.", GOES_ON),
    (
        "hostmux: the coordinator does not stay up with hostmux {v}.",
        |it, said| it.crashing.as_ref() == Some(&said[0]),
    ),
    (
        "hostmux: the coordinator does not run, and systemd reported an error of its start with \
         hostmux {v}: {e}.",
        FAULT,
    ),
    (
        "hostmux: the coordinator does not stay up with hostmux {v}, and hostmux {v} could not be \
         put back: {e}. `sudo hostmux upgrade` tries it once more.",
        |it, said| {
            it.after.version == said[0]
                && it.crashing.as_ref() == Some(&said[0])
                && GOES_ON(it, said)
        },
    ),
    ("hostmux {v} stays in place: {e}.", |it, said| {
        it.after.version == said[0]
    }),
    ("hostmux {v} was not put back: {e}.", |it, said| {
        it.after.version != said[0]
    }),
    (
        "Until the coordinator runs, no new hold is granted and no new rental is blocked elsewhere. \
         `journalctl -u hostmux` says why it ends. `sudo hostmux upgrade` tries it once more, and \
         goes on to a newer release if there is one. `sudo hostmux upgrade --to <version>` puts \
         that release in place.",
        |it, said| DOWN(it, said) && GOES_ON(it, said),
    ),
    ("hostmux {v} is back in place.", |it, said| {
        it.after.version == said[0]
    }),
    ("hostmux: hostmux {v} is back in place.", |it, said| {
        it.after.version == said[0]
    }),
    (
        "The coordinator runs with it, and has every hold.",
        |it, _| {
            let same = it.before.content.items.get(BOOK) == it.after.content.items.get(BOOK);
            it.after.runs(&it.after.version) && same
        },
    ),
    (
        "Stay with that version, and tell the project: https://github.com/CDAQ-AI/hostmux/issues.",
        |it, _| it.text.contains("does not stay up with hostmux") || it.has_fault,
    ),
    (
        "The coordinator does not stay up with it either, so no new hold is granted and no new \
         rental is blocked elsewhere. `journalctl -u hostmux` says why, and `hostmux status` how \
         the machine is.",
        DOWN,
    ),
    (
        "The coordinator does not stay up with it, so no new hold is granted and no new rental is \
         blocked elsewhere. `journalctl -u hostmux` says why, and `hostmux status` how the machine \
         is.",
        |it, _| it.crashing.as_ref() == Some(&it.after.version),
    ),
    (
        "The coordinator does not run, so no new hold is granted and no new rental is blocked \
         elsewhere. systemd reported an error of its start: {e}. `sudo hostmux upgrade --to {v}` \
         has it start once more.",
        |it, said| {
            it.has_fault && DOWN(it, said) && it.after.version == said[1] && GOES_ON(it, said)
        },
    ),
    (
        "The coordinator runs with it, and has not answered yet. `hostmux status` says how it is \
         once its first look has ended.",
        |it, _| it.after.runs(&it.after.version),
    ),
    (
        "The coordinator runs, and answers as hostmux {v}. `sudo hostmux upgrade --to {v}` has it \
         start once more.",
        |it, said| it.after.runs(&said[0]) && it.after.version == said[1] && GOES_ON(it, said),
    ),
    (
        "Whether the coordinator runs with it cannot be told: {e}. `sudo hostmux upgrade --to {v}` \
         looks again, and has it start once more if that is needed.",
        |it, said| it.has_fault && it.after.version == said[1] && GOES_ON(it, said),
    ),
    (
        "What the upgrade kept could not all be removed: {e}. Still there: {p}. `sudo hostmux \
         upgrade --to {v}` does it.",
        |it, said| {
            it.after.left() == said[1] && it.after.version == said[2] && it.exit != Some(Exit::Ok)
        },
    ),
];

/// One that ends again and again can come up with another program between two looks.
fn runs_now(it: &Half, version: &str) -> bool {
    let is_up_by_now = it.before.coordinator == Coordinator::Crashes && it.after.runs(version);
    it.before.runs(version) || is_up_by_now
}

/// What `status` and `repair` say of an upgrade that was not ended.
const STOPPED: &[(&str, Check)] = &[
    (
        "{u} was stopped on its way, and the coordinator runs hostmux {v}. `hostmux upgrade` goes \
         on with it.",
        |it, said| is_note(it, &said[0]) && runs_now(it, &said[1]),
    ),
    (
        "{u} was stopped on its way, and the coordinator runs, and does not say which hostmux it \
         is. `hostmux upgrade` goes on with it.",
        |it, said| is_note(it, &said[0]) && it.before.coordinator != Coordinator::Stopped,
    ),
    (
        "{u} was stopped on its way, and the coordinator does not run. `hostmux upgrade` goes on \
         with it.",
        |it, said| is_note(it, &said[0]) && !it.before.is_up(),
    ),
    (
        "{u} was stopped on its way back. hostmux {v} is in place, and the coordinator runs \
         hostmux {v}. `hostmux upgrade --to {v}` ends it.",
        |it, said| {
            let is_in_place = it.before.version == said[1] && said[1] == said[3];
            is_note(it, &said[0]) && is_in_place && runs_now(it, &said[2])
        },
    ),
    (
        "{u} was stopped on its way back. hostmux {v} is in place, and the coordinator runs, and \
         does not say which hostmux it is. `hostmux upgrade --to {v}` ends it.",
        |it, said| it.before.version == said[1] && said[1] == said[2],
    ),
    (
        "{u} was stopped on its way back. hostmux {v} is in place, and the coordinator does not \
         run. `hostmux upgrade --to {v}` ends it.",
        |it, said| it.before.version == said[1] && said[1] == said[2] && !it.before.is_up(),
    ),
];

/// What a pattern takes from the beginning of a text, and what stands in its gaps.
fn take(pattern: &str, text: &str) -> Option<(usize, Vec<String>)> {
    let Some((literal, more)) = pattern.split_once('{') else {
        let rest = text.strip_prefix(pattern)?;
        let is_at_end = rest.is_empty() || rest.starts_with(' ');
        return is_at_end.then(|| (pattern.len(), Vec::new()));
    };
    let text = text.strip_prefix(literal)?;
    let (kind, pattern) = more.split_once('}')?;
    // The shortest that fits.
    gaps(kind, text).into_iter().find_map(|gap| {
        let (end, mut said) = take(pattern, &text[gap..])?;
        said.insert(0, text[..gap].to_owned());
        Some((literal.len() + gap + end, said))
    })
}

/// How long a gap of a kind can be.
fn gaps(kind: &str, text: &str) -> Vec<usize> {
    let word = |text: &str| {
        let word = text.split([' ', ',', ':', '`']).next().unwrap_or("");
        word.trim_end_matches('.').len()
    };
    match kind {
        "v" => vec![word(text)],
        "p" => {
            let first = word(text);
            let second = text[first..].strip_prefix(" and /");
            let second = second.map(|it| first + " and /".len() + word(it));
            second.into_iter().chain([first]).collect()
        }
        "u" => {
            let is_first = text.to_lowercase().starts_with("an upgrade ");
            let ends = [" was stopped", " kept, which"].map(|it| text.find(it));
            let end = ends.into_iter().flatten().min();
            end.filter(|_| is_first).into_iter().collect()
        }
        "e" => {
            let longest = text.find(". ").unwrap_or(text.len());
            let ends = text.char_indices().map(|it| it.0).chain([text.len()]);
            ends.filter(|end| *end <= longest).collect()
        }
        _ => panic!("no such kind: {kind}"),
    }
}

/// Every sentence is one that is known, and is true.
pub fn is_true(half: &Half) -> Result<(), String> {
    let mut wrong = String::new();
    let mut text = half.text.as_str();
    while !text.is_empty() {
        // What is said of an upgrade itself comes before what any command can say.
        let longest = |known: &'static [(&'static str, Check)]| {
            let taken = known.iter().filter_map(|(pattern, check)| {
                let (end, said) = take(pattern, text)?;
                Some((end, said, pattern, check))
            });
            taken.max_by_key(|it| it.0)
        };
        let Some((end, said, pattern, check)) = longest(KNOWN).or_else(|| longest(MORE)) else {
            let _ = writeln!(wrong, "a sentence that nobody knows: {text}");
            break;
        };
        if !check(half, &said) {
            let _ = writeln!(wrong, "not true: {pattern} {said:?}");
        }
        text = text[end..].trim_start();
    }
    let is_set_up = half.after.content.items.contains_key(SETTINGS);
    let is_silent = !is_set_up || half.calls.is_empty() && half.before.note().is_none();
    if half.exit == Some(Exit::Ok) && !half.text.contains("This was a dry run") && !is_silent {
        if !half.after.runs(&half.after.version) {
            wrong.push_str("all is well, and the coordinator does not run\n");
        }
        if half.after.note().is_some() && !half.text.contains("Without `--dry-run`") {
            wrong.push_str("all is well, and the note is there\n");
        }
    }
    match wrong.is_empty() {
        true => Ok(()),
        false => Err(wrong),
    }
}

/// The same for the one sentence of `status` or `repair`.
pub fn is_true_of_a_stopped_one(half: &Half) -> Result<(), String> {
    let Some(at) = half.text.find("an upgrade ") else {
        return match half.before.note() {
            Some(_) => Err(format!("nothing is said of the note: {}", half.text)),
            None => Ok(()),
        };
    };
    let text = &half.text[at..];
    let known = STOPPED.iter().find_map(|(pattern, check)| {
        let (_, said) = take(pattern, text)?;
        Some(check(half, &said))
    });
    match known {
        Some(true) => Ok(()),
        Some(false) => Err(format!("not true: {text}")),
        None => Err(format!("a sentence that nobody knows: {text}")),
    }
}

/// What the shared parts of setup say, and what a fetch does.
const MORE: &[(&str, Check)] = &[
    // What was reported by whatever was made to go wrong.
    ("hostmux: {e} does not answer.", FAULT),
    ("hostmux: {e}: it failed, as the test wants.", FAULT),
    (
        "hostmux: {e}. Remove that file if it cannot be used, and run this again.",
        FAULT,
    ),
    (
        "hostmux: {e}. While a coordinator runs, leave it running: it has every hold in memory. \
         Try again, and look at the disk. If it stays so and the coordinator does not run, move the \
         file to another place and keep it. Then `hostmux repair --lost-holds` shows what is known \
         without it.",
        FAULT,
    ),
    (
        "hostmux: the coordinator does not run, so no GPU is protected from a double booking. It \
         cannot be started before this is put right: {e}. While a coordinator runs, leave it \
         running: it has every hold in memory. Try again, and look at the disk. If it stays so and \
         the coordinator does not run, move the file to another place and keep it. Then `hostmux \
         repair --lost-holds` shows what is known without it.",
        |it, said| it.has_fault && DOWN(it, said),
    ),
    (
        "hostmux: the coordinator runs, and would not come up again, after a restart of the \
         machine for example. Do not start it again before this is put right: {e}. While a \
         coordinator runs, leave it running: it has every hold in memory. Try again, and look at \
         the disk. If it stays so and the coordinator does not run, move the file to another place \
         and keep it. Then `hostmux repair --lost-holds` shows what is known without it.",
        FAULT,
    ),
    (
        "hostmux: the coordinator does not stay up, so no GPU is protected from a double booking. \
         It cannot come up before this is put right: {e}. `hostmux repair` writes it anew, or says \
         what is in the way.",
        |it, _| it.before.coordinator == Coordinator::Crashes,
    ),
    (
        "hostmux: whether the coordinator goes by what setup wrote last cannot be told. {e} does \
         not answer.",
        FAULT,
    ),
    (
        "hostmux: nobody is at a terminal to accept these risks, and `--yes` does not. An answers \
         file that names each in `accept_risks` does, with `--answers <file>`.",
        NO_CALL,
    ),
    (
        "hostmux: nobody is at a terminal to accept these risks. Run it again at one. Or have an \
         answers file name each in `accept_risks`, and run `sudo hostmux upgrade --to {v} --yes \
         --answers <file>`.",
        NO_CALL,
    ),
    (
        "hostmux: nobody is at a terminal to say yes to the plan. Run it again at one, or run `sudo \
         hostmux upgrade --to {v} --yes`.",
        NO_CALL,
    ),
    // A fetch.
    (
        "hostmux: {e} cannot be fetched from {e}. A login page of this network or a proxy can be \
         why. hostmux asks GitHub directly and uses no proxy.",
        ANY,
    ),
    (
        "hostmux: the newest release that was offered is {v}, which is older than this one. \
         hostmux goes back only if it is asked to, with `hostmux upgrade --to {v}`.",
        ANY,
    ),
    (
        "hostmux: hostmux {v} is installed, and {v} is older. It takes the place only if it is \
         asked for by its version.",
        |it, said| it.before.version == said[0] && said[1] < said[0],
    ),
    (
        "hostmux: whether something is left of a marketplace that is not connected, blocks of \
         hostmux's for example, cannot be told, because {p} could not be read. Run this again.",
        FAULT,
    ),
    (
        "hostmux: machine-service failed: whether it runs cannot be told: {e} does not answer.",
        FAULT,
    ),
    (
        "hostmux: which settings the coordinator goes by cannot be told, because it did not answer \
         that. One that has just started may need a minute, and `hostmux status` says how it is \
         then.",
        |it, _| it.has_fault || it.before.is_up(),
    ),
    // The steps, and the coordinator after them.
    ("Risk {e}. https://alpha.example/risk", ANY),
    ("This is not put right by an upgrade:", FAULT),
    ("- {e} does not answer", FAULT),
    ("- {e} does not answer. It was not touched", FAULT),
    (
        "hostmux: the coordinator runs, and would not come up again, after a restart of the \
         machine for example. Do not start it again before this is put right: {e}. `hostmux \
         repair` writes it anew, or says what is in the way.",
        RAN_ON,
    ),
    (
        "hostmux: the coordinator runs, and would not come up again, after a restart of the \
         machine for example. Do not start it again before this is put right: {e} does not answer.",
        FAULT,
    ),
    (
        "hostmux: the coordinator does not run, so no GPU is protected from a double booking. It \
         cannot be started before this is put right: {e} does not answer.",
        |it, said| it.has_fault && DOWN(it, said),
    ),
    (
        "hostmux: an earlier run was stopped before the coordinator had read \
         /etc/systemd/system/hostmux.service. `hostmux setup` goes on with it.",
        ANY,
    ),
    (
        "hostmux: machine-service failed: the service hostmux was started and does not stay up. \
         `journalctl -u hostmux` says why.",
        ANY,
    ),
    (
        "hostmux: machine-service failed: this starts the coordinator again, and it would not come \
         up: {e}. So this was held back, and the coordinator goes on as it is.",
        FAULT,
    ),
    (
        "hostmux: machine-service failed: this starts the coordinator again, and it would not come \
         up: {e}. While a coordinator runs, leave it running: it has every hold in memory. Try \
         again, and look at the disk. If it stays so and the coordinator does not run, move the \
         file to another place and keep it. Then `hostmux repair --lost-holds` shows what is known \
         without it. So this was held back, and the coordinator goes on as it is.",
        FAULT,
    ),
    ("What it had done of that step was undone.", ANY),
    (
        "This of it is still there: - {e}: it failed, as the test wants. The coordinator was \
         seen to run before this, and is not seen to stay up now. Until it runs again, no \
         marketplace's agent gets a GPU and no new rental is blocked elsewhere. `journalctl -u \
         hostmux` says why it ends.",
        DOWN,
    ),
    (
        "This of it is still there: - {e}: it failed, as the test wants.",
        FAULT,
    ),
    (
        "This of it is still there: - {e}: it was made, and stays. Taking it back would stop a \
         coordinator that may work, or start it again.",
        ANY,
    ),
    (
        "Whether the coordinator runs now cannot be told, so it was left as it is. `systemctl \
         status hostmux` says it, once systemd answers.",
        FAULT,
    ),
    (
        "Whether the coordinator runs now cannot be told. `systemctl status hostmux` says it, once \
         systemd answers.",
        FAULT,
    ),
    (
        "hostmux: the machine is not as the plan had it, at machine-service. This step was not \
         repaired.",
        ANY,
    ),
    (
        "The coordinator was seen to run before this, and is not seen to stay up now. The files are \
         as they were before, and it does not run with them either. Until it runs again, no \
         marketplace's agent gets a GPU and no new rental is blocked elsewhere. `journalctl -u \
         hostmux` says why it ends.",
        DOWN,
    ),
    (
        "hostmux: what was done cannot be written down: {e}. So the next change was not made.",
        FAULT,
    ),
    (
        "hostmux: what was done cannot be written down: {e}. This was done, and the next run goes \
         on: Install the coordinator's service. It runs as the user hostmux in the group docker, \
         through which it reads the containers. Whoever is in that group can do on this machine \
         what root can.",
        FAULT,
    ),
];
