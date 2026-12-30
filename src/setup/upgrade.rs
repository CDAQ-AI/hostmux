//! `upgrade`: another hostmux in the place of this one.
//!
//! It has two halves, in two programs. The one that is installed fetches a release, checks it,
//! and runs it from memory. That one alone knows its own recipes. It looks whether it would
//! come up with what is on the machine, shows its plan, and takes the installed one's place
//! after a yes. Nothing is written before that.
//!
//! The second half is started as `upgrade --take-over <version>`. Every later release has to
//! know that, because an older one starts it.

use std::io;

use super::one::connected_now;
use super::priority::{lacks, refuses};
use super::repair::own_record;
use super::repair::{A_MINUTE, After, Planned, after_a_start, coordinator, does_not_run};
use super::repair::{has_no_yes, not_repaired, put_right, seen, troubles_of_a_running};
use super::{Options, attention, exit_of, failed, lock, options, refused, show, to_change, usage};
use crate::cli::{Exit, Session};
use crate::clock::{Clock, SystemClock};
use crate::engine::change::{Change, Keys};
use crate::engine::host::{Act, Found, HostError, Look, Service};
use crate::engine::program::{self, BEFORE, InTheWay, Note, PROGRAM, Runs, Seen, Started, There};
use crate::engine::record::{DIRECTORY, Record};
use crate::engine::{Plan, Probe, Step};
use crate::recipe::goes_by::as_planned;
use crate::recipe::list::Risk;
use crate::recipe::machine::{self, NAME, NEWER, SETTINGS_STEP};
use crate::recipe::{At, Choices, Kit, Standing};
use crate::release::{Place, Version};
use crate::secret::keep_out_of_dumps;
use crate::{REPOSITORY, service};

/// `hostmux upgrade`.
///
/// # Errors
///
/// Fails if the output cannot be written or the terminal cannot be read.
pub fn upgrade(args: &[&str], kit: &Kit, session: &mut Session<'_>) -> io::Result<Exit> {
    // It looks at the coordinator's key.
    keep_out_of_dumps()?;
    if let ["--take-over", from, rest @ ..] = args {
        let known = [
            "--knows",
            "--exactly",
            "--relayed",
            "--over",
            "--answers",
            "--yes",
            "--dry-run",
        ];
        return match (Version::read(from), options(rest, &known)) {
            (Some(from), Some(options)) => {
                if options.relayed {
                    session.person.is_relayed();
                }
                take_over(from, &options, kit, session)
            }
            _ => usage(session, "upgrade"),
        };
    }
    let Some(options) = options(args, &["--to", "--answers", "--yes", "--dry-run"]) else {
        return usage(session, "upgrade");
    };
    let look = session.hosts.look();
    // It needs no release, so it comes before everything that one is needed for.
    let (mut worst, mut has_changed, mut is_said) = (None, false, false);
    if look.is_root() {
        match is_unfinished(&*look) {
            Ok(true) => match go_on(&options, kit, session)? {
                Next::End(exit) => return Ok(exit),
                Next::Fetch(exit, changed) => (worst, has_changed, is_said) = (exit, changed, true),
            },
            Ok(false) => {}
            Err(why) => return failed(session, &why),
        }
    }
    let place = match &kit.releases {
        Ok(place) => place,
        // What is wrong was said, and no release can put it right here.
        Err(_) if worst.is_some() => return Ok(worst.unwrap_or(Exit::Failed)),
        Err(why) => {
            let why = format!(
                "{why}. {REPOSITORY}/blob/main/docs/upgrade.md#by-hand says how another one is put in its place by hand"
            );
            return stops(session, Exit::NotBuilt, &why, has_changed);
        }
    };
    if !options.dry_run {
        if let Err(exit) = to_change(session)? {
            return Ok(exit);
        }
    }
    if !look.is_root() {
        return attention(session, "this needs root. Run it with `sudo`");
    }
    if let Some(why) = machine::is_link(&*look) {
        return stops(session, Exit::Attention, &why, has_changed);
    }
    match look.about(PROGRAM).map(|it| it.is_some()) {
        Ok(true) => {}
        Ok(false) => {
            let why = format!("there is no hostmux at {PROGRAM}, so there is none to replace");
            return stops(session, Exit::Attention, &why, has_changed);
        }
        Err(error) => {
            let why = format!("{PROGRAM}: {error}");
            return stops(session, Exit::Failed, &why, has_changed);
        }
    }
    match look.is_this_program(PROGRAM) {
        Ok(true) => {}
        Ok(false) => {
            let why = format!(
                "this is not the hostmux that is installed. Run that one: `sudo {PROGRAM} upgrade`"
            );
            return stops(session, Exit::Attention, &why, has_changed);
        }
        Err(error) => return stops(session, Exit::Failed, &error.0, has_changed),
    }
    // The fetch can take long, and another run can put another program there meanwhile.
    let over = match look.digest(PROGRAM) {
        Ok(digest) => digest.unwrap_or_default(),
        Err(error) => return stops(session, Exit::Failed, &error.0, has_changed),
    };
    let program = match fetch(place, options.to, session)? {
        Ok(Some(program)) => program,
        Ok(None) => {
            if !is_said && !matches!(look.find(service::SETTINGS), Ok(Found::Nothing)) {
                let text = format!("At this moment {}.", the_coordinator(&*look));
                show::wrapped(session.out, "", &text)?;
            }
            return Ok(worst.unwrap_or(Exit::Ok));
        }
        Err(why) => return stops(session, Exit::Failed, &why, has_changed),
    };
    if has_changed {
        // The new one knows nothing of it, and says what it did itself.
        let text =
            "What was done above stays as it is, whatever the new hostmux says from here on.";
        show::wrapped(session.out, "", text)?;
    }
    hand_over(
        &program,
        &over,
        &options,
        (&*look, has_changed),
        kit,
        session,
    )
}

/// Says why nothing more is done, and only then that nothing was changed if that is so.
fn stops(session: &mut Session<'_>, exit: Exit, why: &str, has_changed: bool) -> io::Result<Exit> {
    if !has_changed {
        return refused(session, exit, why);
    }
    let text = format!("{why}. Nothing more was changed.");
    show::wrapped(session.err, "hostmux: ", &text)?;
    Ok(exit)
}

fn version_of(kit: &Kit) -> Version {
    let place = kit.releases.as_ref();
    place.map_or_else(|_| Version::of_this_build(), |place| place.version)
}

/// Fetches the program of the wanted release, checked. `None` if there is nothing to do.
fn fetch(
    place: &Place,
    wanted: Option<Version>,
    session: &mut Session<'_>,
) -> io::Result<Result<Option<Vec<u8>>, String>> {
    let is = place.version;
    writeln!(session.out, "hostmux {is} is installed.")?;
    if wanted == Some(is) {
        writeln!(session.out, "That is the one that was asked for.")?;
        return Ok(Ok(None));
    }
    let release = match place.list(wanted, false) {
        Ok(release) => release,
        Err(why) => return Ok(Err(why)),
    };
    let version = release.version;
    if wanted.is_none() && version == is {
        writeln!(session.out, "It is the newest release.")?;
        return Ok(Ok(None));
    }
    if wanted.is_none() && version < is {
        return Ok(Err(format!(
            "the newest release that was offered is {version}, which is older than this one. \
             hostmux goes back only if it is asked to, with `hostmux upgrade --to {version}`"
        )));
    }
    let text = format!(
        "Fetching hostmux {version}. Its list is signed with the project's key. Nothing of it is \
         run or written before it was compared with that."
    );
    show::wrapped(session.out, "", &text)?;
    session.out.flush()?;
    Ok(place.program(&release).map(Some))
}

/// Whether `install.sh` started this without a terminal. It takes no option that says yes, so what
/// is advised otherwise does not work with it.
fn nobody_at_the_installer(options: &Options, session: &mut Session<'_>) -> bool {
    options.over.is_some() && options.knows.is_none() && !session.person.is_there()
}

/// Why nothing is done, if nobody says yes to the plan.
fn has_no_yes_to(
    to: Version,
    options: &Options,
    session: &mut Session<'_>,
) -> io::Result<Option<Exit>> {
    if !options.yes && nobody_at_the_installer(options, session) {
        let why = format!(
            "nobody is at a terminal to say yes to the plan. Run it again at one, or run `sudo \
             hostmux upgrade --to {to} --yes`"
        );
        return attention(session, &why).map(Some);
    }
    has_no_yes(options, session)
}

/// Runs the checked program, which does the rest.
fn hand_over(
    program: &[u8],
    over: &str,
    options: &Options,
    (look, has_changed): (&dyn Look, bool),
    kit: &Kit,
    session: &mut Session<'_>,
) -> io::Result<Exit> {
    let mut args = ["upgrade", "--take-over"].map(str::to_owned).to_vec();
    args.push(version_of(kit).to_string());
    args.extend(["--over", over].map(str::to_owned));
    // What the host lives with already. Anything else needs a yes of its own.
    // Without `--knows` the new one takes it that nobody could tell, as from the installer.
    if let Ok(known) = connected_now(kit, look) {
        let known: Vec<&str> = kit.risks(&known).iter().map(|it| it.id.as_str()).collect();
        args.extend(["--knows".to_owned(), known.join(",")]);
    }
    if options.to.is_some() {
        args.push("--exactly".to_owned());
    }
    if let Some(file) = &options.answers {
        args.extend(["--answers".to_owned(), file.clone()]);
    }
    if options.yes {
        args.push("--yes".to_owned());
    }
    if options.dry_run {
        args.push("--dry-run".to_owned());
    }
    session.out.flush()?;
    let ran = match session.person.is_elsewhere() {
        false => session.hosts.run(program, &args),
        true => {
            args.push("--relayed".to_owned());
            let (out, person) = (&mut *session.out, &mut *session.person);
            let mut says = |text: &str| {
                let _ = out.write_all(text.as_bytes());
            };
            let mut asks = || person.ask().ok().flatten();
            session
                .hosts
                .run_apart(program, &args, &mut says, &mut asks)
        }
    };
    let code = match ran {
        Ok(code) => code,
        Err(error) => {
            let why = format!(
                "the checked program could not be run from memory: {error}. The installer of that \
                 release, `install.sh`, can put it in place"
            );
            return stops(session, Exit::Failed, &why, has_changed);
        }
    };
    let known = [Exit::Ok, Exit::Failed, Exit::NotBuilt, Exit::Attention];
    let known = known
        .into_iter()
        .find(|exit| Some(i32::from(exit.code())) == code);
    if let Some(exit) = known {
        return Ok(exit);
    }
    if code == Some(i32::from(Exit::Usage.code())) {
        let why = "that version does not know how to take over from this one";
        return stops(session, Exit::Attention, why, has_changed);
    }
    let text = "the new hostmux was ended before it had finished, so what it did cannot be told. \
                `sudo hostmux upgrade` goes on from there, and `sudo hostmux status` says how the \
                machine is.";
    show::wrapped(session.err, "hostmux: ", text)?;
    Ok(Exit::Failed)
}

/// Whether there is the note of an upgrade that was not ended, and this program is the one that is
/// installed.
fn is_unfinished(look: &dyn Look) -> Result<bool, String> {
    let note = Note::read(look).map_err(|error| {
        format!("{error}. Remove that file if it cannot be used, and run this again")
    })?;
    match note {
        Some(_) => look.is_this_program(PROGRAM).map_err(|error| error.0),
        None => Ok(false),
    }
}

/// That an upgrade was not ended, for whoever looks at the machine.
pub(super) fn stopped_on_its_way(look: &dyn Look) -> Option<(Standing, String)> {
    let untold = |error: HostError| {
        let why = format!("whether an upgrade was stopped on its way cannot be told: {error}");
        Some((Standing::Failed, why))
    };
    let note = match Note::read(look) {
        Ok(None) => return None,
        Ok(Some(note)) => note,
        Err(error) => return untold(error),
    };
    let of = named(&note);
    match look.is_locked(DIRECTORY) {
        Ok(false) => {}
        Ok(true) => {
            let why = format!(
                "{of} is not at its end, and another run of hostmux is at work now. `hostmux \
                 status` says how it is after that"
            );
            return Some((Standing::NeedsAttention, why));
        }
        Err(error) => return untold(error),
    }
    let is_back = match program::is_old_in_place(look) {
        Ok(is_old) => is_old && note.started != Started::Old,
        Err(error) => return untold(error),
    };
    let coordinator = the_coordinator(look);
    let from = &note.from;
    let why = match is_back {
        true => format!(
            "{of} was stopped on its way back. hostmux {from} is in place, and {coordinator}. \
             `hostmux upgrade --to {from}` ends it"
        ),
        false => format!(
            "{of} was stopped on its way, and {coordinator}. `hostmux upgrade` goes on with it"
        ),
    };
    Some((Standing::NeedsAttention, why))
}

/// How the coordinator is at this moment, in the middle of a sentence.
fn the_coordinator(look: &dyn Look) -> String {
    match program::who_runs(look) {
        Ok(Runs::Version(version)) => format!("the coordinator runs hostmux {version}"),
        Ok(Runs::Silent) => "the coordinator runs, and does not say which hostmux it is".to_owned(),
        Ok(Runs::Not) => "the coordinator does not run".to_owned(),
        Err(_) => "which hostmux the coordinator runs cannot be told".to_owned(),
    }
}

/// The upgrade that a note is about. One that goes back to the program that was kept is from that
/// one to itself.
fn named(note: &Note) -> String {
    let Note { from, to, .. } = note;
    match from == to {
        true => format!("an upgrade to hostmux {to}"),
        false => format!("an upgrade from hostmux {from} to {to}"),
    }
}

/// The same at the beginning of a sentence.
fn named_first(note: &Note) -> String {
    named(note).replacen('a', "A", 1)
}

/// Everything that a yes to an upgrade rests on. It is read once, before the question: the plan's
/// text and what is done both go by it. Once no other run can change it any more, it is read again
/// and compared.
struct Picture {
    held: Held,
    /// How the service was. Between two looks it can change by itself.
    service: Service,
    /// Who answered for the coordinator, which can change by itself too.
    answers: Runs,
}

/// The part of it that changes only if somebody changes the machine.
#[derive(PartialEq, Eq)]
struct Held {
    /// The digest of the program that is installed.
    program: Option<String>,
    note: Option<Note>,
    /// The digest of the program that an upgrade kept, if it can be used.
    kept: Option<String>,
    /// What of an upgrade is there.
    left: Vec<&'static str>,
    record: Record,
    /// The digest of the service's file and of the settings.
    files: String,
    /// Whether the coordinator runs, or is between two starts.
    runs: bool,
    /// Whether there are settings for one.
    has_settings: bool,
}

/// Said if it is another one than before the question.
const MEANWHILE: &str = "another run changed this machine meanwhile, or somebody did. Nothing was \
                         changed by this one. Run it again to see how it is now";

fn picture(look: &dyn Look, session: &mut Session<'_>) -> io::Result<Result<Picture, Exit>> {
    let record = match own_record(look, session)? {
        Ok(record) => record,
        Err(exit) => return Ok(Err(exit)),
    };
    let read = || {
        let untold = |error: HostError| {
            HostError(format!(
                "whether the coordinator runs cannot be told: {error}"
            ))
        };
        let service = look.service(NAME).map_err(untold)?;
        let has_settings = look
            .find(service::SETTINGS)
            .map_err(|error| HostError(format!("{}: {error}", service::SETTINGS)))?
            != Found::Nothing;
        Ok(Picture {
            held: Held {
                program: look.digest(PROGRAM)?,
                note: Note::read(look)?,
                kept: program::kept(look)?,
                left: program::left(look)?,
                files: program::files(look)?,
                runs: service.is_active || service.is_changing,
                has_settings,
                record,
            },
            service,
            answers: program::who_runs(look).map_err(untold)?,
        })
    };
    match read() {
        Ok(picture) => Ok(Ok(picture)),
        Err(HostError(why)) => failed(session, &why).map(Err),
    }
}

impl Held {
    /// Whether there is a coordinator, or was to be one.
    fn is_set_up(&self) -> bool {
        self.has_settings || !self.record.is_empty() || self.runs
    }

    /// Whether the old program, which is in place, never left its place as far as the coordinator
    /// goes: it was told to start with no other one. One that went back can owe it a start all the
    /// same, if it ran when the first of these upgrades began and does not run now.
    fn never_left(&self, note: &Note) -> bool {
        note.started == Started::Old && (note.from != note.to || self.runs)
    }
}

/// What becomes of the coordinator. The plan says it, and the calls go by the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Start {
    /// It runs, and is told to start again.
    Again,
    /// It ends again and again, and is told to start again.
    Crashes,
    /// It does not run. It ran when an upgrade began that was not ended, which owes it the start.
    Owed,
    /// It answers with this program, or was to start with it before and needs its time, so it is
    /// only looked at.
    Looks,
    /// It does not run, and nobody owes it a start.
    Not,
    /// There is none.
    None,
}

/// What follows if the coordinator does not stay up with the program that it is started with.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Back {
    /// This version is put back.
    To(String),
    /// None is, for this reason.
    Nowhere(String),
    /// None is as long as the service's file or the settings are other ones than with this
    /// version, for this reason.
    Unless(String, String),
    /// It is started with the one that was put back.
    IsThere,
}

impl Back {
    fn of(from: &str, in_the_way: Option<InTheWay>) -> Self {
        match in_the_way {
            None => Self::To(from.to_owned()),
            Some(InTheWay::ForGood(why)) => Self::Nowhere(why),
            Some(InTheWay::Files(why)) => Self::Unless(from.to_owned(), why),
        }
    }
}

impl Start {
    /// `owed` says that it ran when an upgrade began that was not ended.
    fn of(before: &Picture, owed: bool) -> Self {
        match before.service {
            _ if !before.held.is_set_up() => Self::None,
            Service {
                is_active: true, ..
            } => Self::Again,
            Service {
                is_changing: true, ..
            } => Self::Crashes,
            _ if owed => Self::Owed,
            _ => Self::Not,
        }
    }

    /// Whether it has to run at the end.
    fn runs(self) -> bool {
        !matches!(self, Self::Not | Self::None)
    }

    /// Whether it is told to start.
    fn starts(self) -> bool {
        self.runs() && self != Self::Looks
    }

    /// What the plan says of it. `back` is what follows if it does not stay up, and `plan` what
    /// is done after it.
    fn text(self, version: &str, back: &Back, (plan, record): (&Plan, &Record)) -> String {
        let held = "It keeps every hold, and no renter is touched. It grants none and sees no new \
                    rental until its first look has ended, which can take a minute";
        // Once these are done, the old program may not come up any more, and if they are undone, it
        // may again.
        let has_files = plan.missing().any(|(_, change)| change.restarts());
        // The first step has the record written, and it stays in the new form if that is undone.
        let has_record = plan.missing().next().is_some() && record.is_in_an_older_form();
        let back = match back {
            Back::To(from) if has_record => format!(
                ". If it does not stay up, hostmux {from} is put back, unless what is below was \
                 begun by then: setup's record has another form after that"
            ),
            Back::To(from) if has_files => format!(
                ". If it does not stay up, hostmux {from} is put back, unless what is below is in \
                 place by then"
            ),
            Back::To(from) => format!(". If it does not stay up, hostmux {from} is put back"),
            Back::Unless(from, why) if has_files && !has_record => format!(
                ". If it does not stay up, hostmux {version} stays in place: {why}. If what is \
                 below is undone and that is as it was, hostmux {from} is put back"
            ),
            Back::Nowhere(why) | Back::Unless(_, why) => {
                format!(". If it does not stay up, hostmux {version} stays in place: {why}")
            }
            Back::IsThere => String::new(),
        };
        match self {
            Self::Again => {
                format!("has the coordinator start again with hostmux {version}. {held}{back}")
            }
            Self::Crashes => format!(
                "has the coordinator, which does not stay up now, start again with hostmux \
                 {version}. {held}{back}"
            ),
            Self::Owed => format!(
                "starts the coordinator with hostmux {version}. It does not run now, and it ran \
                 when the upgrade began that was not ended, so that one still owes it the start. \
                 {held}{back}"
            ),
            Self::Looks => format!(
                "looks that the coordinator answers with hostmux {version}, which it was to start \
                 with before. It is not started again for that{back}"
            ),
            Self::Not => "leaves the coordinator as it is. It does not run, and this does not \
                          start it"
                .to_owned(),
            Self::None => "changes nothing else. hostmux is not set up on this machine".to_owned(),
        }
    }
}

/// Keeps every other run out, and looks that the machine is as it was before the question.
fn lock_as_seen(
    act: &dyn Act,
    before: &Picture,
    session: &mut Session<'_>,
) -> io::Result<Result<Box<dyn Send>, Exit>> {
    let lock = match lock(act) {
        Ok(Some(lock)) => lock,
        Ok(None) => return attention(session, BUSY).map(Err),
        Err(error) => return failed(session, &error.0).map(Err),
    };
    match picture(act.as_look(), session)? {
        Ok(now) if now.held == before.held => Ok(Ok(lock)),
        Ok(_) => attention(session, MEANWHILE).map(Err),
        Err(exit) => Ok(Err(exit)),
    }
}

const BUSY: &str = "a setup, repair, upgrade or uninstall is running. Run this again after it";

/// What is done after an upgrade that was not ended was looked at.
enum Next {
    /// This run ends with that.
    End(Exit),
    /// It goes on to the wanted release. If there is an exit status, not all is well, and that is
    /// how the run ends if no other release takes over. The second says whether anything was
    /// changed.
    Fetch(Option<Exit>, bool),
}

/// Goes on with an upgrade that was not ended, whichever program is in place: the coordinator
/// has to run that one, and then what was kept can go.
fn go_on(options: &Options, kit: &Kit, session: &mut Session<'_>) -> io::Result<Next> {
    let look = session.hosts.look();
    let look = &*look;
    // Whoever has the lock is likely at that very upgrade.
    if look.is_locked(DIRECTORY) == Ok(true) {
        return attention(session, BUSY).map(Next::End);
    }
    if let Some(why) = machine::is_link(look) {
        return attention(session, &why).map(Next::End);
    }
    let before = match picture(look, session)? {
        Ok(picture) => picture,
        Err(exit) => return Ok(Next::End(exit)),
    };
    let held = &before.held;
    // It was seen before that, and another run can have ended it.
    let Some(mut note) = held.note.clone() else {
        return attention(session, MEANWHILE).map(Next::End);
    };
    match look.is_this_program(PROGRAM) {
        Ok(true) => {}
        Ok(false) => return attention(session, MEANWHILE).map(Next::End),
        Err(error) => return failed(session, &error.0).map(Next::End),
    }
    let version = version_of(kit).to_string();
    // Without the kept one, the note is left to go by.
    let is_old = held.kept.is_some() && held.kept == held.program
        || note.from == version && note.to != version
        || note.started == Started::Old && !held.left.contains(&BEFORE);
    let mut start = Start::of(&before, note.ran);
    let is_this =
        matches!(&before.answers, Runs::Version(it) if *it == version) && note.from != note.to;
    if is_old && (held.never_left(&note) || is_this || !start.runs()) {
        // It never left its place, or has it back and is at work.
        return clear(&before, (&note, &version), options, kit, session);
    }
    if options.to.is_some_and(|to| to.to_string() != version) {
        let text = format!(
            "{} was stopped on its way. This goes on from there to the version that you asked for.",
            named_first(&note)
        );
        show::wrapped(session.out, "", &text)?;
        return Ok(Next::Fetch(None, false));
    }

    // It was told to start with this one, and may need its time. To start it again would begin
    // its first look anew.
    let has_its_time = before.answers == Runs::Silent
        && !is_old
        && note.started == Started::New
        && note.to == version;
    if held.runs && (is_this || has_its_time) {
        start = Start::Looks;
    }
    let (steps, plan) = match is_old {
        true => (Vec::new(), Plan { steps: Vec::new() }),
        false => plan(look, kit, &held.record),
    };
    let back = match (is_old, program::no_way_back(look, &note)) {
        (true, _) => Back::IsThere,
        (false, Ok(in_the_way)) => Back::of(&note.from, in_the_way),
        (false, Err(error)) => return failed(session, &error.0).map(Next::End),
    };
    say_how_it_goes_on(
        &note,
        &version,
        start.text(&version, &back, (&plan, &held.record)),
        &held.left,
        session,
    )?;
    say_the_rest(&plan, start, kit, session)?;
    // From here on the note is about the program that is in place, whatever it was called when
    // the upgrade began or whoever put it there since.
    match is_old {
        true => note.from = version.clone(),
        false => note.to = version.clone(),
    }
    if start.starts() {
        if let Err(why) = kit.takes_over(look, &held.record) {
            let why = format!(
                "the coordinator would not come up with hostmux {version}, so it is left as it is: \
                 {why}"
            );
            let text = format!("{why}. Nothing was changed so far.");
            show::wrapped(session.err, "hostmux: ", &text)?;
            return Ok(Next::Fetch(Some(Exit::Attention), false));
        }
    }
    if options.dry_run {
        writeln!(session.out, "This was a dry run. Nothing was changed.")?;
        return Ok(match is_old {
            true => Next::Fetch(None, false),
            false => Next::End(Exit::Ok),
        });
    }
    let act = match to_change(session)? {
        Ok(act) => act,
        Err(exit) => return Ok(Next::End(exit)),
    };
    let act = &*act;
    if let Some(exit) = has_no_yes_to(version_of(kit), options, session)? {
        return Ok(Next::End(exit));
    }
    let _lock = match lock_as_seen(act, &before, session)? {
        Ok(lock) => lock,
        Err(exit) => return Ok(Next::End(exit)),
    };
    let clock = SystemClock::default();
    let clock = session.clock.unwrap_or(&clock);
    if is_old {
        let (text, exit) = bring_back(act, clock, &note, false);
        return match exit {
            None => {
                show::wrapped(session.out, "", &format!("{text}."))?;
                Ok(Next::Fetch(None, true))
            }
            Some(exit) => {
                show::wrapped(session.err, "hostmux: ", &format!("{text}."))?;
                Ok(Next::Fetch(Some(exit), true))
            }
        };
    }
    let job = Job {
        note,
        start,
        planned: Planned::new(before.held.record, steps, plan),
    };
    Ok(match carry_out(job, act, clock, kit, session)? {
        Carried::Done(exit) => Next::End(exit),
        Carried::GivenBack => Next::End(Exit::Failed),
        Carried::Kept(has_changed) => Next::Fetch(Some(Exit::Failed), has_changed),
    })
}

/// Removes what an upgrade kept that is of no use any more, and says so. That upgrade owes the
/// coordinator nothing, so it is not touched. How it is, is said all the same.
fn clear(
    before: &Picture,
    (note, version): (&Note, &str),
    options: &Options,
    kit: &Kit,
    session: &mut Session<'_>,
) -> io::Result<Next> {
    let kept = before.held.left.join(" and ");
    let text = format!(
        "{} was stopped on its way. hostmux {version} is in place, and that upgrade owes the \
         coordinator nothing.",
        named_first(note)
    );
    show::wrapped(session.out, "", &text)?;
    let standing = how_it_is(before, version, kit, session)?;
    let exit = (standing != Standing::Ready).then(|| exit_of(standing));
    if options.dry_run {
        let text = format!("Without `--dry-run` this removes what that upgrade kept: {kept}.");
        show::wrapped(session.out, "", &text)?;
        return Ok(Next::Fetch(exit, false));
    }
    // A build that cannot change a machine says so itself.
    let Some(act) = session.hosts.act() else {
        return Ok(Next::Fetch(exit, false));
    };
    let _lock = match lock_as_seen(&*act, before, session)? {
        Ok(lock) => lock,
        Err(exit) => return Ok(Next::End(exit)),
    };
    let text = format!("- Removing what that upgrade kept: {kept}");
    show::wrapped(session.out, "", &text)?;
    if let Err(why) = finish(&*act) {
        let text = format!("{why}. `sudo hostmux upgrade` tries it once more.");
        show::wrapped(session.err, "hostmux: ", &text)?;
        return Ok(Next::End(Exit::Failed));
    }
    Ok(Next::Fetch(exit, true))
}

/// Says how the coordinator is that this run leaves alone, and how the machine stands with that,
/// as `repair` has it.
fn how_it_is(
    before: &Picture,
    version: &str,
    kit: &Kit,
    session: &mut Session<'_>,
) -> io::Result<Standing> {
    if !before.held.is_set_up() {
        return Ok(Standing::Ready);
    }
    let look = session.hosts.look();
    let look = &*look;
    let (standing, text) = match &before.answers {
        Runs::Version(it) if it == version => {
            writeln!(session.out, "The coordinator runs with it.")?;
            let record = &before.held.record;
            let seen = seen(look, record);
            let troubles = troubles_of_a_running(kit, look, record, &seen);
            for why in &troubles {
                show::wrapped(session.err, "hostmux: ", &format!("{why}."))?;
            }
            let standing = match troubles.is_empty() {
                true => Standing::Ready,
                false => Standing::NeedsAttention,
            };
            let rest = not_repaired(kit, look, record, &seen, After::Upgrade, session)?;
            return Ok(standing.max(rest));
        }
        Runs::Version(it) => {
            let on = match kit.comes_up(look, &[]) {
                Ok(()) => format!(
                    "`systemctl restart {NAME}` has it start with that one, and keeps every hold"
                ),
                Err(why) => format!("It would not come up with that one: {why}"),
            };
            let why = format!("the coordinator runs, and answers as hostmux {it}. {on}");
            (Standing::NeedsAttention, why)
        }
        Runs::Silent => (
            Standing::Failed,
            format!(
                "the coordinator runs, and did not answer. {A_MINUTE}, and `hostmux status` says \
                 how it is then"
            ),
        ),
        Runs::Not if before.held.runs => {
            let on = match kit.comes_up(look, &[]) {
                Ok(()) => format!("`journalctl -u {NAME}` says why it ends"),
                Err(why) => format!("It cannot come up before this is put right: {why}"),
            };
            let why = format!(
                "the coordinator does not stay up, so no GPU is protected from a double booking. \
                 {on}"
            );
            (Standing::NeedsAttention, why)
        }
        Runs::Not => (Standing::NeedsAttention, does_not_run(kit, look, false)),
    };
    show::wrapped(session.err, "hostmux: ", &format!("{text}."))?;
    Ok(standing)
}

/// Ends an upgrade, and says what is still there if that did not work.
fn finish(act: &dyn Act) -> Result<(), String> {
    let Err(error) = program::finish(act) else {
        return Ok(());
    };
    let still = match program::left(act.as_look()) {
        // It went all the same, or only an empty directory is left, which is in nobody's way.
        Ok(left) if left.is_empty() => return Ok(()),
        Ok(left) => format!("Still there: {}", left.join(" and ")),
        Err(_) => "What of it is still there cannot be told".to_owned(),
    };
    Err(format!(
        "what the upgrade kept could not all be removed: {error}. {still}"
    ))
}

fn say_how_it_goes_on(
    note: &Note,
    version: &str,
    start: String,
    left: &[&str],
    session: &mut Session<'_>,
) -> io::Result<()> {
    let text = format!(
        "{} was stopped on its way. hostmux {version} is in place.",
        named_first(note)
    );
    show::wrapped(session.out, "", &text)?;
    writeln!(session.out, "The plan. Nothing has changed yet.")?;
    show::wrapped(session.out, "- ", &start)?;
    let text = format!("removes what the upgrade kept: {}", left.join(" and "));
    show::wrapped(session.out, "- ", &text)
}

/// What this program would change once it is in place: the files of setup that it has
/// otherwise, and the settings if it writes something else into them. On a machine that is not
/// set up that is nothing.
fn plan(look: &dyn Look, kit: &Kit, record: &Record) -> (Vec<Step>, Plan) {
    let Ok(choices) = connected_now(kit, look) else {
        return (Vec::new(), Plan { steps: Vec::new() });
    };
    let kept = kit.kept();
    let is_wanted =
        |step: &Step| step.id == SETTINGS_STEP || kept.iter().any(|(_, kept)| kept.step == step.id);
    let keys = Keys::new();
    let steps = kit.steps(&choices, At { look, keys: &keys });
    let mut steps: Vec<Step> = steps.into_iter().filter(is_wanted).collect();
    let mut plan = Plan::build(&steps, look, record);
    // To have the settings read once more takes no step of its own: the coordinator starts
    // again. Settings that somebody changed are told at the end, and none of this.
    let is_new = |change: &Change| matches!(change, Change::File { text, before, .. } if before.as_ref() != Some(text));
    plan.steps.retain(|step| {
        step.id != SETTINGS_STEP
            || matches!(&step.probe, Probe::Needed(changes) if changes.iter().any(is_new))
    });
    steps.retain(|step| plan.steps.iter().any(|it| it.id == step.id));
    (as_planned(steps, &plan), plan)
}

/// Reads whether this program can take the installed one's place, and what is connected. It
/// changes nothing.
fn survey(
    look: &dyn Look,
    before: &Picture,
    (from, to): (Version, Version),
    kit: &Kit,
    session: &mut Session<'_>,
) -> io::Result<Result<Choices, Exit>> {
    match machine::place(look) {
        Probe::Blocked(why) => return attention(session, &why).map(Err),
        Probe::Unknown(why) => return failed(session, &why).map(Err),
        Probe::Satisfied | Probe::Needed(_) => {}
    }
    if !before.held.is_set_up() {
        return Ok(Ok(Choices::default()));
    }
    let choices = match connected_now(kit, look) {
        Ok(choices) => choices,
        Err((standing, why)) => {
            return refused(session, exit_of(standing), &why).map(Err);
        }
    };
    if let Err(why) = kit.takes_over(look, &before.held.record) {
        let why = format!(
            "hostmux {to} would not come up on this machine, so {from} stays in place: {why}"
        );
        return attention(session, &why).map(Err);
    }
    Ok(Ok(choices))
}

/// What an upgrade does beside the rest of its plan, worked out before the plan is shown.
struct Course {
    start: Start,
    /// The note of an upgrade that was not ended, if the program that it kept is still the one to
    /// go back to.
    earlier: Option<Note>,
    /// There is one, and it is ended first: the installed program is at work, or was never
    /// replaced, so it is the one to go back to.
    ends_earlier: bool,
    back: Back,
}

impl Course {
    fn of(look: &dyn Look, before: &Picture, from: &str) -> Result<Self, HostError> {
        let held = &before.held;
        let is_in_place = held.kept.is_some() && held.kept == held.program;
        let is_at_work = |note: &Note| {
            matches!(&before.answers, Runs::Version(it) if it == from) && note.from != note.to
        };
        let ends_earlier = held.note.as_ref().is_some_and(|note| {
            is_at_work(note) || held.kept.is_none() || is_in_place && held.never_left(note)
        });
        let earlier = held.note.clone().filter(|_| !ends_earlier);
        let back = match &earlier {
            Some(_) if look.is_this_program(BEFORE)? => {
                Back::Nowhere("the one that was kept is this same one".to_owned())
            }
            Some(note) => Back::of(&note.from, program::unfit(look, note)?),
            None => match held.program {
                Some(_) => Back::To(from.to_owned()),
                None => Back::Nowhere("no other program is there".to_owned()),
            },
        };
        let start = Start::of(before, earlier.as_ref().is_some_and(|note| note.ran));
        Ok(Self {
            start,
            earlier,
            ends_earlier,
            back,
        })
    }
}

fn say(
    course: &Course,
    before: &Picture,
    plan: &Plan,
    (from, to): (Version, Version),
    kit: &Kit,
    session: &mut Session<'_>,
) -> io::Result<()> {
    let out = &mut *session.out;
    writeln!(out, "The plan. Nothing has changed yet.")?;
    let older = match to < from {
        true => ", which is an older version than the one that is there",
        false => "",
    };
    let text = format!("puts hostmux {to} in the place of hostmux {from}, at {PROGRAM}{older}");
    show::wrapped(out, "- ", &text)?;
    if let Some(note) = &before.held.note {
        let kept = before.held.left.join(" and ");
        let of = named(note);
        let text = match course.ends_earlier {
            true => format!("removes what {of} kept, which was not ended: {kept}"),
            false => format!("goes by what {of} kept, which was not ended: {kept}"),
        };
        show::wrapped(out, "- ", &text)?;
    }
    let text = course
        .start
        .text(&to.to_string(), &course.back, (plan, &before.held.record));
    show::wrapped(out, "- ", &text)?;
    say_the_rest(plan, course.start, kit, session)
}

/// Takes the place of the hostmux that is installed.
fn take_over(
    from: Version,
    options: &Options,
    kit: &Kit,
    session: &mut Session<'_>,
) -> io::Result<Exit> {
    let to = version_of(kit);
    let act = match options.dry_run {
        true => None,
        false => match to_change(session)? {
            Ok(act) => Some(act),
            Err(exit) => return Ok(exit),
        },
    };
    let look = session.hosts.look();
    let look = &*look;
    if !look.is_root() {
        return attention(session, "this needs root. Run it with `sudo`");
    }
    if to < from && !options.exactly {
        let why = format!(
            "hostmux {from} is installed, and {to} is older. It takes the place only if it is asked \
             for by its version"
        );
        return attention(session, &why);
    }
    if let Some(why) = machine::is_link(look) {
        return attention(session, &why);
    }
    let there = format!("hostmux {to} is installed already.");
    match is_unfinished(look) {
        Ok(true) => {
            return match go_on(options, kit, session)? {
                Next::End(exit) => Ok(exit),
                Next::Fetch(Some(exit), _) => Ok(exit),
                Next::Fetch(None, _) => {
                    writeln!(session.out, "{there}")?;
                    Ok(Exit::Ok)
                }
            };
        }
        Ok(false) => {}
        Err(why) => return failed(session, &why),
    }
    let before = match picture(look, session)? {
        Ok(picture) => picture,
        Err(exit) => return Ok(exit),
    };
    if options.over.is_some() && options.over != before.held.program {
        return attention(session, MEANWHILE);
    }
    let choices = match survey(look, &before, (from, to), kit, session)? {
        Ok(choices) => choices,
        Err(exit) => return Ok(exit),
    };
    match look.is_this_program(PROGRAM) {
        Ok(false) => {}
        Ok(true) => {
            writeln!(session.out, "{there}")?;
            return Ok(Exit::Ok);
        }
        Err(error) => return failed(session, &error.0),
    }
    let (steps, plan) = plan(look, kit, &before.held.record);
    let course = match Course::of(look, &before, &from.to_string()) {
        Ok(course) => course,
        Err(error) => return failed(session, &error.0),
    };
    say(&course, &before, &plan, (from, to), kit, session)?;
    let known: Vec<&str> = options.knows.iter().flat_map(|it| it.split(',')).collect();
    let mut risks: Vec<&Risk> = kit.risks(&choices);
    risks.retain(|risk| !known.contains(&risk.id.as_str()));
    if !risks.is_empty() {
        let text = match options.knows {
            Some(_) => {
                "This hostmux names risks that the installed one did not. Each needs a yes of its \
                 own."
            }
            None => {
                "This hostmux was not told which risks the installed one names. So it asks for each \
                 of them, also for those that you have accepted before."
            }
        };
        writeln!(session.out)?;
        show::wrapped(session.out, "", text)?;
    }
    let Some(act) = act else {
        let exit = match &options.answers {
            Some(file) => lacks(look, kit, file, &risks, session)?,
            None => {
                for risk in &risks {
                    writeln!(session.out)?;
                    show::risk(session.out, risk)?;
                }
                None
            }
        };
        if let Some(exit) = exit {
            return Ok(exit);
        }
        writeln!(session.out, "This was a dry run. Nothing was changed.")?;
        return Ok(Exit::Ok);
    };
    let with = format!(
        "nobody is at a terminal to accept these risks. Run it again at one. Or have an answers \
         file name each in `accept_risks`, and run `sudo hostmux upgrade --to {to} --yes --answers \
         <file>`"
    );
    let not_accepted = match &options.answers {
        Some(file) => lacks(look, kit, file, &risks, session)?,
        None => refuses(
            &risks,
            nobody_at_the_installer(options, session).then_some(&*with),
            session,
        )?,
    };
    if let Some(exit) = not_accepted {
        return Ok(exit);
    }
    if let Some(exit) = has_no_yes_to(version_of(kit), options, session)? {
        return Ok(exit);
    }

    // From here on the machine is changed.
    let act = &*act;
    let _lock = match lock_as_seen(act, &before, session)? {
        Ok(lock) => lock,
        Err(exit) => return Ok(exit),
    };
    if before.held.is_set_up() {
        if let Err(why) = kit.takes_over(look, &before.held.record) {
            let why = format!("the machine has changed, and hostmux {to} would not come up: {why}");
            return attention(session, &why);
        }
    }
    let clock = SystemClock::default();
    let clock = session.clock.unwrap_or(&clock);
    let (is, wanted, runs) = (from.to_string(), to.to_string(), course.start.runs());
    let note = match &course.earlier {
        Some(earlier) => Ok(program::goes_on_as(earlier, &wanted, runs, &before.answers)),
        None => Note::new(look, &is, &wanted, runs),
    };
    let note = match note {
        Ok(note) => note,
        Err(error) => {
            let why = format!("how the machine is cannot be told: {error}");
            return failed(session, &why);
        }
    };
    writeln!(session.out)?;
    writeln!(session.out, "- Putting hostmux {to} in place")?;
    if course.ends_earlier {
        if let Err(why) = finish(act) {
            let text = format!(
                "{why}. hostmux {from} is in place as before, and the coordinator was not touched. \
                 `sudo hostmux upgrade` goes on from there."
            );
            show::wrapped(session.err, "hostmux: ", &text)?;
            return Ok(Exit::Failed);
        }
    }
    if let Err(not) = program::put_in_place(act, &note, course.earlier.as_ref()) {
        let text = not_in_place(&not, (&is, &wanted));
        show::wrapped(session.err, "hostmux: ", &text)?;
        return Ok(Exit::Failed);
    }
    let job = Job {
        note,
        start: course.start,
        planned: Planned::new(before.held.record, steps, plan),
    };
    Ok(match carry_out(job, act, clock, kit, session)? {
        Carried::Done(exit) => exit,
        Carried::GivenBack | Carried::Kept(_) => Exit::Failed,
    })
}

/// The new program could not be put in place. The coordinator has not noticed anything.
fn not_in_place(not: &program::NotInPlace, (from, to): (&str, &str)) -> String {
    let why = &not.why;
    match not.there {
        There::Before => format!(
            "hostmux {to} could not be put in place: {why}. hostmux {from} is there as before, and \
             the coordinator was not touched. Put that right and run this again."
        ),
        There::New => format!(
            "hostmux {to} is in place, and whether it is there to stay cannot be told: {why}. The \
             coordinator was not touched. `sudo hostmux upgrade` goes on from there."
        ),
        There::Unknown => format!(
            "hostmux {to} could not be put in place: {why}. Which of the two is at {PROGRAM} now \
             cannot be told. Either is whole, and the coordinator was not touched. `sudo hostmux \
             upgrade` goes on from there."
        ),
    }
}

/// What is left of an upgrade once its program is in place.
struct Job {
    note: Note,
    start: Start,
    planned: Planned,
}

/// What became of it.
enum Carried {
    /// The new one is in place and nothing of the upgrade is left.
    Done(Exit),
    /// The old one is back in place.
    GivenBack,
    /// The new one is in place, and the note and the old one are kept. It was said why. This says
    /// whether anything was changed.
    Kept(bool),
}

/// Brings an upgrade to its end whose program is in place. The old program is kept until the
/// coordinator was seen to answer with the new one, and with all that the new one has otherwise.
fn carry_out(
    job: Job,
    act: &dyn Act,
    clock: &dyn Clock,
    kit: &Kit,
    session: &mut Session<'_>,
) -> io::Result<Carried> {
    let Job {
        mut note,
        start,
        planned,
    } = job;
    let look = act.as_look();
    let version = version_of(kit).to_string();
    let is_it = |answers: &str| answers == version;
    let looking = "- Looking whether the coordinator answers, which can take a minute";
    if start.runs() {
        writeln!(session.out, "{looking}")?;
        session.out.flush()?;
        let seen = if start.starts() {
            note.started = Started::New;
            if let Err(error) = note.write(act) {
                let why = format!("the coordinator was not told to start: {error}");
                return kept(&why, &note, look, session);
            }
            program::start_new(act, clock, &note)
        } else {
            program::watch(look, clock, &is_it)
        };
        if let Some(carried) = judge(&seen, &note, act, clock, session)? {
            return Ok(match carried {
                Carried::Kept(changed) => Carried::Kept(changed || start.starts()),
                other => other,
            });
        }
    }
    let is_set_up =
        !planned.record.is_empty() || look.find(service::SETTINGS) != Ok(Found::Nothing);
    let record = planned.record.clone();
    let has_more = planned.plan.missing().next().is_some();
    let starts_again = planned.plan.missing().any(|(_, change)| change.restarts());
    let mut exit = Exit::Ok;
    if has_more {
        exit = put_right(act, clock, planned, kit, session)?;
        if start.runs() && starts_again {
            writeln!(session.out, "{looking}")?;
            session.out.flush()?;
            let seen = program::watch(look, clock, &is_it);
            if let Some(carried) = judge(&seen, &note, act, clock, session)? {
                return Ok(match carried {
                    Carried::Kept(_) => Carried::Kept(true),
                    other => other,
                });
            }
        }
        if exit == Exit::Failed {
            let why = "not everything that it has otherwise was done and is seen to hold";
            return kept(why, &note, look, session);
        }
    }
    if let Err(why) = finish(act) {
        return kept(&why, &note, look, session);
    }
    writeln!(session.out, "hostmux {version} is installed.")?;
    if is_set_up && !has_more {
        let seen = after_a_start(seen(look, &record));
        let coordinator = coordinator(kit, look, &record, &seen, session)?;
        let rest = not_repaired(kit, look, &record, &seen, After::Upgrade, session)?;
        exit = exit_of(coordinator.max(rest));
    }
    Ok(Carried::Done(exit))
}

/// Says that the new program is in place, that the upgrade is not at its end, and what ends it.
fn kept(why: &str, note: &Note, look: &dyn Look, session: &mut Session<'_>) -> io::Result<Carried> {
    let old = match program::kept(look) {
        Ok(Some(_)) if note.from != note.to => format!(" hostmux {} is kept.", note.from),
        _ => String::new(),
    };
    let text = format!(
        "hostmux {} is in place, and the upgrade is not at its end: {why}.{old} `sudo hostmux \
         upgrade` goes on from there.",
        note.to
    );
    show::wrapped(session.err, "hostmux: ", &text)?;
    Ok(Carried::Kept(true))
}

/// What follows from what was seen of the coordinator. Nothing if it answers. The old program is
/// put back only if the coordinator is seen to be down: one that cannot be told may well run,
/// and may have given somebody a GPU by now.
fn judge(
    seen: &Seen,
    note: &Note,
    act: &dyn Act,
    clock: &dyn Clock,
    session: &mut Session<'_>,
) -> io::Result<Option<Carried>> {
    let to = &note.to;
    let why = match seen {
        Seen::Answers => return Ok(None),
        Seen::Down | Seen::NotStarted(_) => {
            return go_back(act, clock, note, seen, session).map(Some);
        }
        Seen::Another(version) => format!(
            "the coordinator runs, and answers as hostmux {version}. It was not started again"
        ),
        Seen::Silent => format!(
            "the coordinator runs, and has not answered yet. Its first look may need more \
             time. If it stays so, `journalctl -u {NAME}` says what it does, and `sudo hostmux \
             upgrade --to <version>` puts another release than {to} in place"
        ),
        Seen::Untold(error) => {
            format!("whether the coordinator runs with it cannot be told: {error}")
        }
    };
    kept(&why, note, act.as_look(), session)?;
    Ok(Some(Carried::Kept(false)))
}

/// Puts the old program back, if the coordinator can run with it. The plan named that condition.
fn go_back(
    act: &dyn Act,
    clock: &dyn Clock,
    note: &Note,
    seen: &Seen,
    session: &mut Session<'_>,
) -> io::Result<Carried> {
    let Note { from, to, .. } = note;
    let what = match seen {
        Seen::NotStarted(error) => format!(
            "the coordinator does not run, and systemd reported an error of its start with hostmux \
             {to}: {error}"
        ),
        _ => format!("the coordinator does not stay up with hostmux {to}"),
    };
    let stays = match program::no_way_back(act.as_look(), note) {
        Ok(None) => None,
        Ok(Some(it)) if from == to => Some(format!("hostmux {to} stays in place: {}", it.why())),
        Ok(Some(it)) => Some(format!("hostmux {from} was not put back: {}", it.why())),
        Err(error) => Some(format!(
            "hostmux {from} was not put back: whether it can still use what is there cannot be \
             told: {error}"
        )),
    };
    let (text, carried) = if let Some(stays) = stays {
        let text = format!(
            "{what}. {stays}. Until the coordinator runs, no new hold is granted and no new rental \
             is blocked elsewhere. `journalctl -u {NAME}` says why it ends. `sudo hostmux upgrade` \
             tries it once more, and goes on to a newer release if there is one. `sudo hostmux \
             upgrade --to <version>` puts that release in place"
        );
        (text, Carried::Kept(false))
    } else if let Err(error) = program::put_back(act) {
        let text = format!(
            "{what}, and whether hostmux {from} is back in place cannot be told: {error}. `sudo \
             hostmux upgrade` tries it once more"
        );
        let text = match act.as_look().is_this_program(PROGRAM) {
            Ok(true) => format!(
                "{what}, and hostmux {from} could not be put back: {error}. `sudo hostmux upgrade` \
                 tries it once more"
            ),
            _ => text,
        };
        (text, Carried::Kept(true))
    } else {
        let (text, _) = bring_back(act, clock, note, true);
        (format!("{what}. {text}"), Carried::GivenBack)
    };
    show::wrapped(session.err, "hostmux: ", &format!("{text}."))?;
    Ok(carried)
}

/// Has the coordinator start with the old program, which is back in place, and says how it is
/// then. There is an exit status if that is not good. `has_failed` says that the other program was
/// seen to be down just now.
fn bring_back(
    act: &dyn Act,
    clock: &dyn Clock,
    note: &Note,
    has_failed: bool,
) -> (String, Option<Exit>) {
    let from = &note.from;
    let seen = program::start_old(act, clock, note);
    let is_down = "so no new hold is granted and no new rental is blocked elsewhere";
    let next = format!("`journalctl -u {NAME}` says why, and `hostmux status` how the machine is");
    let after = match &seen {
        Seen::Answers if has_failed => format!(
            "The coordinator runs with it, and has every hold. Stay with that version, and tell the \
             project: {REPOSITORY}/issues"
        ),
        Seen::Answers => "The coordinator runs with it, and has every hold".to_owned(),
        Seen::Down if has_failed => {
            format!("The coordinator does not stay up with it either, {is_down}. {next}")
        }
        Seen::Down => format!("The coordinator does not stay up with it, {is_down}. {next}"),
        Seen::NotStarted(error) => format!(
            "The coordinator does not run, {is_down}. systemd reported an error of its start: \
             {error}. `sudo hostmux upgrade --to {from}` has it start once more"
        ),
        Seen::Silent => "The coordinator runs with it, and has not answered yet. `hostmux status` \
                         says how it is once its first look has ended"
            .to_owned(),
        Seen::Another(version) => format!(
            "The coordinator runs, and answers as hostmux {version}. `sudo hostmux upgrade --to \
             {from}` has it start once more"
        ),
        Seen::Untold(error) => format!(
            "Whether the coordinator runs with it cannot be told: {error}. `sudo hostmux upgrade \
             --to {from}` looks again, and has it start once more if that is needed"
        ),
    };
    let mut text = format!("hostmux {from} is back in place. {after}");
    let mut exit = (seen != Seen::Answers).then_some(Exit::Failed);
    // The start is owed as long as it was not made.
    if matches!(seen, Seen::Answers | Seen::Down | Seen::Silent) {
        if let Err(why) = finish(act) {
            let why = why.replacen('w', "W", 1);
            text = format!("{text}. {why}. `sudo hostmux upgrade --to {from}` does it");
            exit = Some(Exit::Failed);
        }
    }
    (text, exit)
}

/// Says what this program does once the coordinator runs with it, and what is in the way.
fn say_the_rest(plan: &Plan, start: Start, kit: &Kit, session: &mut Session<'_>) -> io::Result<()> {
    let out = &mut *session.out;
    if plan.missing().next().is_some() {
        let after = match start.runs() {
            true => "Once it runs, it also does this:",
            false => "It also does this:",
        };
        writeln!(out, "{after}")?;
        show::steps(out, kit, plan)?;
    }
    let is_trouble = |step: &&crate::engine::Planned| {
        matches!(step.probe, Probe::Blocked(_) | Probe::Unknown(_))
    };
    if plan.steps.iter().any(|step| is_trouble(&step)) {
        writeln!(out, "\nThis is not put right by an upgrade:")?;
        show::troubles(out, plan.steps.iter())?;
    }
    Ok(())
}

/// What `status` says of a newer version, if the host said that it may look for one.
pub(super) fn newer(look: &dyn Look, kit: &Kit) -> Option<String> {
    let place = kit.releases.as_ref().ok()?;
    let may_look = match look.find(NEWER) {
        Ok(Found::File(file)) => {
            file.uid == 0 && file.mode & 0o022 == 0 && file.bytes == machine::MAY_LOOK.as_bytes()
        }
        _ => false,
    };
    if !may_look {
        return None;
    }
    match place.list(None, true) {
        Ok(release) if release.version > place.version => Some(format!(
            "hostmux {} is there, and this is {}. `hostmux upgrade` shows what it would change",
            release.version, place.version
        )),
        Ok(_) => None,
        Err(why) => Some(format!(
            "whether there is a newer version cannot be told: {why}"
        )),
    }
}
