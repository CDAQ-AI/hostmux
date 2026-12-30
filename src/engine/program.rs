//! Another hostmux in the place of the one that is installed, and the way back.
//!
//! The record of changes is written in the form of whoever writes it, and an older hostmux
//! refuses a newer form. So the program changes first, by itself, and what an upgrade is at is
//! noted in a file of its own, whose form stays. Both hostmuxes read it.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::change::{Change, NAME, UNIT};
use super::host::{Act, FileAt, Found, HostError, Kind, Look, Reload};
use super::record::{DIRECTORY, FILE};
use crate::clock::Clock;
use crate::digest::sha256;
use crate::service::{SETTINGS, socket};

/// The program that the service starts.
pub const PROGRAM: &str = "/usr/local/bin/hostmux";
/// The one that was there before, until the new one is seen to run.
pub const BEFORE: &str = "/var/lib/hostmux-setup/hostmux.before";
/// The note that an upgrade is on its way.
pub const NOTE: &str = "/var/lib/hostmux-setup/upgrade.json";

/// The version of the note's form. It has to stay readable for every older hostmux, so a
/// later one adds nothing to it.
const FORMAT: u32 = 1;

/// How long a coordinator that was started may take to answer. It answers once its first look at
/// the machine and the marketplaces has ended, which can take a minute.
const LIMIT: Duration = Duration::from_secs(120);
/// How often it is looked at in that time at most, a second apart.
const LOOKS: u32 = 120;
/// How many looks that find it not running say that it is down. One start that went wrong and
/// was made good by systemd is found twice.
const DOWN: u32 = 3;
/// After how many looks without an answer of systemd's nobody looks any more.
const UNANSWERED: u32 = 3;
/// After how many answers of another program it is clear that it was not started again.
const ANOTHER: u32 = 3;

/// Which program the coordinator was last told to start with, or may have been.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Started {
    /// The one that was there before. Nothing of it was touched yet.
    Old,
    /// The one that the note is about.
    New,
    /// One of an upgrade before this one, which was never ended.
    Other,
}

/// What an upgrade that is on its way was to do, and how the machine was before it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    format: u32,
    /// The version that was there, as it called itself.
    pub from: String,
    /// The one that takes its place.
    pub to: String,
    /// The form of the coordinator's holds at that moment. The old one may not read another.
    pub holds: Option<u64>,
    /// The form of setup's record at that moment. The same goes for it.
    pub record: Option<u64>,
    /// A digest of the service's file and of the settings at that moment.
    pub files: String,
    /// Whether the coordinator ran, or was being started.
    pub ran: bool,
    /// Which program it was last told to start with.
    pub started: Started,
}

impl Note {
    /// A note for an upgrade that begins now.
    ///
    /// # Errors
    ///
    /// Fails if it cannot be told how the machine is. Without that nobody knows later whether
    /// the old program can still be put back.
    pub fn new(look: &dyn Look, from: &str, to: &str, ran: bool) -> Result<Self, HostError> {
        Ok(Self {
            format: FORMAT,
            from: from.to_owned(),
            to: to.to_owned(),
            holds: form_of(look, &Change::Holds.place())?,
            record: form_of(look, FILE)?,
            files: files(look)?,
            ran,
            started: Started::Old,
        })
    }

    /// The note, if there is one that root wrote.
    ///
    /// # Errors
    ///
    /// Says why it cannot be told or used.
    pub fn read(look: &dyn Look) -> Result<Option<Self>, HostError> {
        let failed = |why: &str| HostError(format!("{NOTE}, the note of an upgrade: {why}"));
        match look.find(NOTE).map_err(|error| failed(&error.0))? {
            Found::Nothing => Ok(None),
            Found::File(file) if file.uid == 0 && file.mode & 0o022 == 0 => {
                let note: Option<Self> = serde_json::from_slice(&file.bytes).ok();
                let note = note.filter(|note| note.format == FORMAT);
                note.map(Some).ok_or_else(|| failed("it is damaged"))
            }
            _ => Err(failed("it is no file of root's alone")),
        }
    }

    /// Writes it down.
    ///
    /// # Errors
    ///
    /// The one there is then the old one or this one, and whole.
    pub fn write(&self, act: &dyn Act) -> Result<(), HostError> {
        let text = serde_json::to_string(self).map_err(|error| HostError(error.to_string()))?;
        let file = FileAt {
            bytes: format!("{text}\n").into_bytes(),
            mode: 0o600,
            uid: 0,
            gid: 0,
        };
        act.write(NOTE, &file)
    }
}

/// The form of a file of hostmux's, if it is there and says one.
fn form_of(look: &dyn Look, path: &str) -> Result<Option<u64>, HostError> {
    let found = look.find(path);
    let found = found.map_err(|error| HostError(format!("{path}: {error}")))?;
    let Found::File(file) = found else {
        return Ok(None);
    };
    let file: Option<Value> = serde_json::from_slice(&file.bytes).ok();
    Ok(file.and_then(|file| file["format"].as_u64()))
}

/// A digest of what the coordinator starts with beside its program: the service's file and the
/// settings.
///
/// # Errors
///
/// Fails if one of them cannot be read.
pub fn files(look: &dyn Look) -> Result<String, HostError> {
    let mut all = Vec::new();
    for path in [UNIT, SETTINGS] {
        let found = look.find(path);
        match found.map_err(|error| HostError(format!("{path}: {error}")))? {
            Found::File(file) => all.extend(sha256(&file.bytes).into_bytes()),
            Found::Nothing => all.push(b'-'),
            _ => all.push(b'?'),
        }
    }
    Ok(sha256(&all))
}

/// The digest of the old program, if it is kept and nobody but root can have changed it.
///
/// # Errors
///
/// Fails if it cannot be told.
pub fn kept(look: &dyn Look) -> Result<Option<String>, HostError> {
    let there = look.about(BEFORE);
    let there = there.map_err(|error| HostError(format!("{BEFORE}: {error}")))?;
    match there {
        Some(it) if it.kind == Kind::File && it.is_roots_alone() => look.digest(BEFORE),
        _ => Ok(None),
    }
}

/// Whether the program in place is the one that is kept: it was never replaced, or was put back.
///
/// # Errors
///
/// Fails if it cannot be told.
pub fn is_old_in_place(look: &dyn Look) -> Result<bool, HostError> {
    let kept = kept(look)?;
    Ok(kept.is_some() && kept == look.digest(PROGRAM)?)
}

/// Why the program was not put in place, and what is there now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotInPlace {
    /// What went wrong.
    pub why: String,
    /// What is there now.
    pub there: There,
}

/// The program that is in place after one could not be put there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum There {
    /// The one that was there, with what an earlier upgrade kept.
    Before,
    /// The new one: the write took effect all the same.
    New,
    /// One of the two, and whole.
    Unknown,
}

/// The note of an upgrade that is not at its end, and whose program is still the one to go back
/// to, as the note of the next one: the program that was seen to run is the one that is kept.
#[must_use]
pub fn goes_on_as(earlier: &Note, to: &str, ran: bool, who: &Runs) -> Note {
    Note {
        to: to.to_owned(),
        ran,
        started: match earlier.started {
            // It can have been started with another one without hostmux, by a boot for example.
            Started::Old if *who == Runs::Version(earlier.from.clone()) => Started::Old,
            _ => Started::Other,
        },
        ..earlier.clone()
    }
}

/// Puts the program that runs now in the place of the installed one. That one is kept, unless an
/// `earlier` upgrade kept the one before it. The coordinator goes on with the program that it
/// runs until it starts again.
///
/// # Errors
///
/// The installed one is then the old one or the new one, and whole. If it is the old one, the
/// note and the kept program are as before too.
pub fn put_in_place(act: &dyn Act, note: &Note, earlier: Option<&Note>) -> Result<(), NotInPlace> {
    let look = act.as_look();
    let untouched = |error: HostError| NotInPlace {
        why: error.0,
        there: There::Before,
    };
    if act.find(DIRECTORY).map_err(untouched)? == Found::Nothing {
        act.make_directory(DIRECTORY, 0o700, 0, 0)
            .map_err(untouched)?;
    }
    let put = || {
        // The note is there before anything else is, so nothing is left that no note names.
        note.write(act)?;
        if earlier.is_none() && look.about(PROGRAM)?.is_some() {
            act.copy_program(PROGRAM, BEFORE)?;
        }
        act.install_this_program(PROGRAM)
    };
    let Err(error) = put() else {
        return Ok(());
    };
    let is_new = look.is_this_program(PROGRAM);
    let cleared = match (&is_new, earlier) {
        (Ok(false), Some(earlier)) => {
            let _ = act.clear_beside(PROGRAM);
            earlier.write(act)
        }
        (Ok(false), None) => finish(act),
        (Ok(true), None) => put_back(act).and_then(|()| finish(act)),
        // What was there is not kept: the earlier upgrade kept the one before it.
        (Ok(true), Some(_)) | (Err(_), _) => Ok(()),
    };
    let there = match (is_new, earlier) {
        (Err(_), _) => There::Unknown,
        (Ok(true), Some(_)) => There::New,
        (Ok(true), None) if cleared.is_err() => match look.is_this_program(PROGRAM) {
            Ok(true) => There::New,
            Ok(false) => There::Before,
            Err(_) => There::Unknown,
        },
        _ => There::Before,
    };
    Err(NotInPlace {
        why: error.0,
        there,
    })
}

/// Who answers for the coordinator at this moment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Runs {
    /// One of this version, whose first look has ended.
    Version(String),
    /// It runs and does not answer.
    Silent,
    /// It does not run now. It may be between two starts.
    Not,
}

/// Looks once who runs.
///
/// # Errors
///
/// Fails if systemd does not answer.
pub fn who_runs(look: &dyn Look) -> Result<Runs, HostError> {
    if !look.service(NAME)?.is_active {
        return Ok(Runs::Not);
    }
    let at = match look.find(SETTINGS) {
        Ok(Found::File(file)) => socket(&file.bytes),
        _ => socket(b""),
    };
    let answer = look.read_coordinator(&at, "/v1/status");
    let version = answer.ok().filter(|(status, _)| *status == 200);
    let version = version.and_then(|(_, status)| status["version"].as_str().map(str::to_owned));
    Ok(version.map_or(Runs::Silent, Runs::Version))
}

/// What was seen of a coordinator that was told to start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Seen {
    /// It runs with the program that it was to start with, and has ended its first look.
    Answers,
    /// It was seen not to run, again and again.
    Down,
    /// The same, and systemd had reported this error of its start. So it may never have run with
    /// the program that it was to start with.
    NotStarted(String),
    /// It runs, with another program. It was not started again.
    Another(String),
    /// It runs, and has not answered up to the limit.
    Silent,
    /// systemd does not say whether it runs, or it answers and nothing says with which program.
    Untold(String),
}

/// Looks at a coordinator until it is clear what became of its start, or up to a limit.
pub fn watch(look: &dyn Look, clock: &dyn Clock, is_it: &dyn Fn(&str) -> bool) -> Seen {
    let until = clock.elapsed() + LIMIT;
    let (mut down, mut unanswered, mut another) = (0, 0, 0);
    let mut last = Ok(());
    for _ in 0..LOOKS {
        clock.sleep(Duration::from_secs(1));
        last = Ok(());
        match who_runs(look) {
            Ok(Runs::Version(version)) if is_it(&version) => return Seen::Answers,
            Ok(Runs::Version(version)) => {
                another += 1;
                if another == ANOTHER {
                    return Seen::Another(version);
                }
            }
            Ok(Runs::Silent) => {}
            Ok(Runs::Not) => {
                down += 1;
                if down == DOWN {
                    return Seen::Down;
                }
            }
            Err(error) => {
                unanswered += 1;
                last = Err(error.0);
                if unanswered == UNANSWERED {
                    break;
                }
            }
        }
        if clock.elapsed() >= until {
            break;
        }
    }
    last.map_or_else(Seen::Untold, |()| Seen::Silent)
}

/// Has a coordinator start again that runs, or that ran when the upgrade began, and looks what
/// becomes of it.
pub fn start_new(act: &dyn Act, clock: &dyn Clock, note: &Note) -> Seen {
    let told = match act.service(NAME) {
        Ok(service) if service.is_active || service.is_changing => act.reload(Reload::Coordinator),
        // It ended with the new program, or somebody stopped it, after the upgrade began.
        Ok(_) => act.run(NAME, true),
        Err(error) => return Seen::Untold(error.0),
    };
    let seen = watch(act.as_look(), clock, &|version| version == note.to);
    by_what_was_told(seen, told, note)
}

/// Why the old program cannot be put back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InTheWay {
    /// This, and an upgrade does not change it any more.
    ForGood(String),
    /// The service's file or the settings are other ones. They are the old ones again if the
    /// step that replaced them is undone.
    Files(String),
}

impl InTheWay {
    /// What it is.
    #[must_use]
    pub fn why(&self) -> &str {
        match self {
            Self::ForGood(why) | Self::Files(why) => why,
        }
    }
}

/// What is in the way of putting the old program back. Nothing if it is kept, and everything that
/// it reads is as it can read it.
///
/// # Errors
///
/// Fails if it cannot be told.
pub fn no_way_back(look: &dyn Look, note: &Note) -> Result<Option<InTheWay>, HostError> {
    if kept(look)?.is_none() || is_old_in_place(look)? {
        let why = "no other program is kept".to_owned();
        return Ok(Some(InTheWay::ForGood(why)));
    }
    unfit(look, note)
}

/// What the old program cannot read any more, because it is not as it was with it.
///
/// # Errors
///
/// Fails if it cannot be told.
pub fn unfit(look: &dyn Look, note: &Note) -> Result<Option<InTheWay>, HostError> {
    if form_of(look, &Change::Holds.place())? != note.holds {
        let why = "the holds are not in the form any more that they had with the old one";
        return Ok(Some(InTheWay::ForGood(why.to_owned())));
    }
    if form_of(look, FILE)? != note.record {
        let why = "setup's record is not in the form any more that it had with the old one";
        return Ok(Some(InTheWay::ForGood(why.to_owned())));
    }
    let is_other = files(look)? != note.files;
    let why = || format!("{UNIT} or {SETTINGS} is not as it was with the old one");
    Ok(is_other.then(|| InTheWay::Files(why())))
}

/// Puts the old program back.
///
/// # Errors
///
/// The installed one is then the old one or the new one, and whole.
pub fn put_back(act: &dyn Act) -> Result<(), HostError> {
    let done = act.copy_program(BEFORE, PROGRAM);
    // It may have been done all the same.
    done.or_else(|error| match is_old_in_place(act.as_look()) {
        Ok(true) => Ok(()),
        _ => Err(error),
    })
}

/// Starts the coordinator with the old program, which is in place, whatever the other one left of
/// it, and looks what becomes of it.
pub fn start_old(act: &dyn Act, clock: &dyn Clock, note: &Note) -> Seen {
    // The first does nothing for one that has ended for good, and the second nothing for one that
    // runs. Whether it runs then is looked at afterwards.
    let restarted = act.reload(Reload::Coordinator);
    let started = act.run(NAME, true);
    let told = restarted.and(started);
    // It calls itself as it does, whatever whoever started this upgrade called it.
    let is_old = |version: &str| version != note.to || note.from == note.to;
    by_what_was_told(watch(act.as_look(), clock, &is_old), told, note)
}

/// What was seen, if systemd reported an error. That says nothing by itself: the start may have
/// been made all the same. Whoever answers tells, but for a program that calls itself as the
/// other one does.
fn by_what_was_told(seen: Seen, told: Result<(), HostError>, note: &Note) -> Seen {
    match (seen, told) {
        (Seen::Answers, Err(error)) if note.from == note.to => Seen::Untold(error.0),
        (Seen::Silent, Err(error)) => Seen::Untold(error.0),
        (Seen::Down, Err(error)) => Seen::NotStarted(error.0),
        (seen, _) => seen,
    }
}

/// Ends an upgrade: removes the program that was kept, and the note last. One that is stopped
/// in between is ended by the next.
///
/// # Errors
///
/// Something of it may still be there. It is in nobody's way.
pub fn finish(act: &dyn Act) -> Result<(), HostError> {
    act.clear_beside(PROGRAM)?;
    act.remove_file(BEFORE)?;
    act.remove_file(NOTE)?;
    // Without a setup nothing else is in it.
    act.remove_directory(DIRECTORY).map(drop)
}

/// What of an upgrade is there, by its paths.
///
/// # Errors
///
/// Fails if it cannot be told.
pub fn left(look: &dyn Look) -> Result<Vec<&'static str>, HostError> {
    let mut left = Vec::new();
    for path in [BEFORE, NOTE] {
        let there = look.about(path);
        if there
            .map_err(|error| HostError(format!("{path}: {error}")))?
            .is_some()
        {
            left.push(path);
        }
    }
    Ok(left)
}
