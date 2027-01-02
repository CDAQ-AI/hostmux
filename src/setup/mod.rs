//! `check`, `setup`, `list`, `add`, `remove`, `set`, `reserve`, `status`, `repair`, `verify`,
//! `release` and `uninstall`: what each asks, shows and does.

pub mod answers;
pub mod desk;
#[cfg(feature = "usage")]
mod earnings;
#[cfg(feature = "usage")]
pub mod figures;
pub mod glance;
#[cfg(feature = "usage")]
mod known;
mod lost;
mod one;
pub mod page;
pub mod person;
mod priority;
mod rehearsal;
mod release;
mod remove;
#[cfg(feature = "usage")]
mod renters;
mod repair;
mod reserve;
mod show;
mod status;
#[cfg(test)]
mod tests;
mod upgrade;
mod verify;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use self::answers::{cannot_choose, date, missing, price};
use self::one::Task;
use self::page::{Given, Progress};
pub use self::priority::set;
pub use self::release::release;
pub use self::remove::remove;
#[cfg(feature = "usage")]
pub use self::renters::{Rows, renters};
use self::repair::has_not_said;
pub use self::repair::repair;
pub use self::reserve::reserve;
pub use self::status::status;
pub use self::upgrade::upgrade;
pub use self::verify::verify;
use crate::cli::{Exit, Session};
use crate::clock::{Clock, SystemClock};
use crate::coordinator::book::{self, Book};
use crate::engine::change::{Change, Keys, NOT_EMPTY, SETTINGS_DIRECTORY, Stays};
use crate::engine::host::{Act, Found, HostError, Look};
use crate::engine::listing::{Market, NotMade, Offer};
use crate::engine::record::{self, Elsewhere, Left, Listing, Record, RecordError};
use crate::engine::{self, Hands, Phase, Plan, Planned, Probe, Stop, UninstallStop, work};
use crate::machine::Gpu;
use crate::recipe::goes_by::{Heard, as_planned};
use crate::recipe::list::{Entry, Kind, Risk, State};
use crate::recipe::machine::{self, NAME};
use crate::recipe::{
    Advanced, At, ByHand, Choice, Choices, Kit, ListingChoice, Priority, Recipe, SETTINGS_ANEW,
    Setting, Standing, TWO_WATCHED,
};
use crate::recipe::{asking, base};
use crate::release::Version;
use crate::secret::{Secret, keep_out_of_dumps};
use crate::service;
use crate::text::printable;
use crate::{FIRST_SCREEN_CREDIT, VERSION};

/// How this process reaches the machine.
pub trait Hosts {
    /// The machine, to read.
    fn look(&self) -> Box<dyn Look>;

    /// The machine, to change. `None` in a build that cannot change one.
    fn act(&self) -> Option<Box<dyn Act>>;

    /// Runs another hostmux, whose bytes were checked, with these arguments, at the same
    /// terminal. Gives its exit status, or `None` if something ended it.
    ///
    /// # Errors
    ///
    /// It did not run then.
    fn run(&self, program: &[u8], args: &[String]) -> io::Result<Option<i32>>;

    /// The same for a person who is not at this terminal: what it says goes to `says`, and what
    /// it asks to `asks`, which gives `None` if nobody answers.
    ///
    /// # Errors
    ///
    /// It did not run then, or what it said could not be read.
    fn run_apart(
        &self,
        _program: &[u8],
        _args: &[String],
        _says: &mut dyn FnMut(&str),
        _asks: &mut dyn FnMut() -> Option<String>,
    ) -> io::Result<Option<i32>> {
        Err(io::Error::other("it can be run only at a terminal"))
    }
}

/// What was asked for on the command line.
#[derive(Debug, Default)]
struct Options {
    answers: Option<String>,
    /// The digest of the plan that the host agreed to.
    plan: Option<String>,
    yes: bool,
    dry_run: bool,
    json: bool,
    rehearse: bool,
    changes: bool,
    lost_holds: bool,
    /// The version that an upgrade is to.
    to: Option<Version>,
    /// That version was asked for by the host.
    exactly: bool,
    /// The risks that the installed hostmux names. `None` if that was not told, as by the
    /// installer.
    knows: Option<String>,
    /// The digest of the installed hostmux that this one takes over from.
    over: Option<String>,
    /// The answers and the keys that were typed into the web page, in place of a file with them.
    given: Option<Given>,
    /// Whoever is asked is at the page of the hostmux that started this one.
    relayed: bool,
}

impl Options {
    /// Whether the answers are all there, so that nobody is asked for any.
    const fn has_answers(&self) -> bool {
        self.answers.is_some() || self.given.is_some()
    }

    /// Tells the web page how far the run is, if one started it.
    fn tell(&self, what: impl FnOnce(&Progress)) {
        if let Some(given) = &self.given {
            what(&given.progress);
        }
    }
}

/// Reads the options. `None` if one is not known. It is not repeated: it may be a
/// key.
fn options(args: &[&str], known: &[&str]) -> Option<Options> {
    let mut options = Options::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if !known.contains(arg) {
            return None;
        }
        let set = match *arg {
            "--answers" => {
                let file = args.next().filter(|file| !file.starts_with('-'))?;
                if options.answers.replace((*file).to_owned()).is_some() {
                    return None;
                }
                continue;
            }
            "--plan" | "--over" => {
                let is_digest = |text: &str| {
                    text.len() == 64 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
                };
                let digest = args.next().filter(|digest| is_digest(digest))?;
                let digest = digest.to_ascii_lowercase();
                let of = match *arg {
                    "--plan" => &mut options.plan,
                    _ => &mut options.over,
                };
                if of.replace(digest).is_some() {
                    return None;
                }
                continue;
            }
            "--to" => {
                let version = args.next().and_then(|it| Version::read(it))?;
                if options.to.replace(version).is_some() {
                    return None;
                }
                continue;
            }
            "--knows" => {
                let is_id = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ',');
                let risks = args.next().filter(|it| it.chars().all(is_id))?;
                if options.knows.replace((*risks).to_owned()).is_some() {
                    return None;
                }
                continue;
            }
            "--exactly" => &mut options.exactly,
            "--relayed" => &mut options.relayed,
            "--yes" => &mut options.yes,
            "--dry-run" => &mut options.dry_run,
            "--json" => &mut options.json,
            "--rehearse" => &mut options.rehearse,
            "--changes" => &mut options.changes,
            "--lost-holds" => &mut options.lost_holds,
            _ => return None,
        };
        if std::mem::replace(set, true) {
            return None;
        }
    }
    Some(options)
}

fn usage(session: &mut Session<'_>, command: &str) -> io::Result<Exit> {
    writeln!(
        session.err,
        "hostmux: `{command}` was not given options that it knows. A key is never one of them."
    )?;
    writeln!(session.err, "Run `hostmux help {command}`.")?;
    Ok(Exit::Usage)
}

/// An absolute path without `.` and `..`, as the machine's files are named here.
fn absolute(path: &str) -> io::Result<String> {
    let mut clean = PathBuf::from("/");
    for part in std::path::absolute(Path::new(path))?.components() {
        match part {
            Component::ParentDir => drop(clean.pop()),
            Component::Normal(part) => clean.push(part),
            _ => {}
        }
    }
    let clean = clean.into_os_string().into_string();
    clean.map_err(|_| io::Error::other("the path is not text"))
}

/// The answers file, read. The error is for the host.
fn read_answers(look: &dyn Look, kit: &Kit, path: &str) -> Result<Choices, String> {
    let failed = |why: String| format!("the answers file: {why}");
    let path = absolute(path).map_err(|error| failed(error.to_string()))?;
    let bytes = match look.find(&path) {
        Ok(Found::File(file)) if file.mode & 0o022 != 0 => {
            // They would say what root does here.
            let why = "others can write it. Run `chmod go-w` on it, and look what is in it";
            return Err(failed(why.to_owned()));
        }
        Ok(Found::File(file)) => {
            // `sudo` says who called it.
            let caller = look.variable("SUDO_UID").and_then(|uid| uid.parse().ok());
            if look.is_root() && file.uid != 0 && Some(file.uid) != caller {
                let why = "it belongs to another user, who can change it. Run `chown root` on it, \
                           and look what is in it";
                return Err(failed(why.to_owned()));
            }
            file.bytes
        }
        Ok(Found::Nothing) => return Err(failed("it is not there".to_owned())),
        Ok(_) => return Err(failed("it is no plain file".to_owned())),
        Err(error) => return Err(failed(error.0)),
    };
    let text = String::from_utf8(bytes).map_err(|_| failed("it is not text".to_owned()))?;
    answers::read(&text, kit).map_err(|wrong| failed(wrong.to_string()))
}

/// Whether a marketplace's software is on the machine. `None` if it cannot be
/// told.
fn is_installed(look: &dyn Look, entry: &Entry) -> Option<bool> {
    let path = entry.found_by.as_ref()?;
    look.about(path).ok().map(|found| found.is_some())
}

/// The marketplaces that are chosen unless the host says otherwise.
fn preselected(look: &dyn Look, kit: &Kit) -> Choices {
    let ready = kit
        .marketplaces
        .iter()
        .filter(|it| it.state == State::Ready);
    let chosen = ready
        .filter(|entry| entry.is_preselected || is_installed(look, entry) == Some(true))
        .map(|entry| (entry.name.clone(), Choice::default()));
    Choices {
        chosen: chosen.collect(),
        ..Choices::default()
    }
}

/// Said of a plan that installs what is missing.
const IS_PART: &str = "This is a part of setup by itself: it installs what is missing. What comes \
                       after it can be planned only once that is there, so run `hostmux setup` \
                       again then, with the same answers. It is asked and shown before anything \
                       of it is done";

/// Whether a step of a plan needs a yes of its own: it installs software, and hostmux cannot
/// undo that.
fn needs_own_yes(step: &Planned) -> bool {
    step.phase == Phase::Install && matches!(step.probe, Probe::Needed(_))
}

/// The risks that a run brings. One that only installs brings those of the marketplaces whose
/// own software it installs. One that is about one marketplace also brings what comes of having it
/// beside those that are connected.
fn risks_of<'a>(
    kit: &'a Kit,
    task: &Task,
    choices: &'a Choices,
    plan: &Plan,
    is_part: bool,
) -> Vec<&'a Risk> {
    let is_watched = |name: &str| kit.recipe(name).is_some_and(|it| it.is_watched());
    let mut risks = kit.risks(choices);
    if let Task::One(_) = task {
        let is_about_one = choices.chosen.keys().any(|name| is_watched(name));
        let two = kit.risk_of_two(&task.whole(choices));
        risks.extend(two.filter(|_| is_about_one));
    }
    if is_part {
        let steps = plan.steps.iter().filter(|it| it.phase == Phase::Install);
        let names = steps.filter_map(|it| it.marketplace.as_deref());
        let entries: Vec<&Entry> = names.filter_map(|name| kit.entry(name)).collect();
        // Its software can put the machine on offer before the rest of setup.
        let has_watched = entries.iter().any(|entry| is_watched(&entry.name));
        risks.retain(|risk| {
            (has_watched && risk.id == TWO_WATCHED)
                || entries.iter().any(|entry| entry.risks.contains(risk))
        });
    }
    risks
}

/// Everything that was read and planned, before anything is changed.
struct Survey {
    /// What the run is about. The choices are about nothing else.
    task: Task,
    choices: Choices,
    gpus: Result<Vec<Gpu>, HostError>,
    /// How many GPUs there are if nobody can say which.
    on_the_bus: Option<usize>,
    record: Result<Record, RecordError>,
    is_root: bool,
    /// Empty if there is no record to plan with.
    plan: Plan,
    /// The run is the part of setup that installs what is missing, and no more.
    is_part: bool,
    /// The risks that are not accepted yet.
    open_risks: Vec<String>,
    /// The steps that install software and that nobody said yes to by their name yet.
    open_installs: Vec<String>,
    /// The answers came from a file, so nobody is asked for a risk.
    is_from_file: bool,
    /// The digest of what the host is shown, if there is a plan from a file.
    digest: Option<String>,
    /// This run changed something before it stopped.
    has_changed: bool,
    /// The listings that the host makes, with their values.
    by_hand: Vec<ByHand>,
    /// What a `remove` left on a marketplace that is not connected, for the host.
    notes: Vec<String>,
    /// Whether there is any such thing cannot be told, which is the last of the notes.
    is_untold: bool,
    /// Nothing is missing, and the coordinator has not said that it goes by the settings that are
    /// there, which is the last of the notes. It keeps nothing from being done.
    unread: Option<Standing>,
}

fn survey(
    look: &dyn Look,
    kit: &Kit,
    task: &Task,
    choices: Choices,
    keys: &Keys,
    is_from_file: bool,
) -> Survey {
    let record = Record::read(look);
    let steps = match &record {
        Ok(_) => task.steps(kit, &choices, At { look, keys }),
        Err(_) => Vec::new(),
    };
    let known = record.clone().unwrap_or_default();
    let accepted = |id: &String| choices.accepted_risks.contains(id);
    let is_part = steps.iter().any(|step| step.phase == Phase::Install);
    let heard = Heard::new(look);
    let mut plan = Plan::build(&steps, &heard, &known);
    // Nothing of a plan that something is in the way of is done, and what that keeps from
    // being written is no second reason.
    if !plan.is_blocked() && !plan.is_unknown() {
        plan.hold_back(look, &|look, changes| kit.comes_up(look, changes));
    }
    let risks = risks_of(kit, task, &choices, &plan, is_part).into_iter();
    let risks = risks.map(|risk| risk.id.clone());
    let installs = plan.steps.iter().filter(|it| needs_own_yes(it));
    let installs = installs.map(|it| it.id.clone());
    let open_installs = installs.filter(|id| !choices.accepted_installs.contains(id));
    let (mut notes, is_untold) = match notes(look, kit, task, &choices, &known) {
        Ok(notes) => (notes, false),
        Err(why) => (vec![why], true),
    };
    if is_part {
        notes.push(IS_PART.to_owned());
    }
    if matches!(task, Task::Setup) {
        // The last one can be a reason to stop, and stays the last.
        notes.splice(0..0, kit.left_aside(&choices, look));
    }
    let gpus = look.gpus();
    let on_the_bus = match &gpus {
        Ok(_) => None,
        Err(_) => base::gpus(look),
    };
    let mut survey = Survey {
        on_the_bus,
        notes,
        is_untold,
        task: task.clone(),
        is_root: look.is_root(),
        is_part,
        open_risks: risks.filter(|id| !accepted(id)).collect(),
        open_installs: open_installs.collect(),
        gpus,
        plan,
        by_hand: match is_part {
            true => Vec::new(),
            false => kit.by_hand(&choices, look),
        },
        record,
        choices,
        is_from_file,
        digest: None,
        has_changed: false,
        unread: None,
    };
    let can_be_done =
        survey.record.is_ok() && !survey.plan.is_blocked() && !survey.plan.is_unknown();
    if let (true, Task::One(_)) = (can_be_done, task) {
        // Setup writes the one of its own answers.
        let whole = task.whole(&survey.choices);
        let by_hand = priority::by_hand(kit, &known, &survey.plan, &whole);
        survey
            .notes
            .extend(by_hand.map(|it| it.trim_end_matches('.').to_owned()));
    }
    if can_be_done && !survey.has_work(kit) {
        let said = heard.nothing();
        if let Some((standing, why)) = said.and_then(|it| has_not_said(kit, look, it)) {
            survey.notes.push(why);
            survey.unread = Some(standing);
        }
    }
    if is_from_file && can_be_done && !is_untold {
        // What is written to memory is never lost.
        survey.digest = show::digest(kit, &survey).ok();
    }
    survey
}

/// Whether setup finds nothing in its way on the machine itself. What is on a marketplace is not
/// looked at, so nobody but the machine and its coordinator is asked.
fn can_be_set_up(look: &dyn Look, kit: &Kit) -> bool {
    let (choices, keys) = (preselected(look, kit), Keys::new());
    let (Ok(record), Ok(false)) = (Record::read(look), look.is_locked(record::DIRECTORY)) else {
        return false;
    };
    let mut steps = Task::Setup.steps(kit, &choices, At { look, keys: &keys });
    steps.retain(|step| step.marketplace.is_none());
    let is_free = |plan: &Plan| !plan.is_blocked() && !plan.is_unknown();
    let plan = Plan::build(&steps, &Heard::new(look), &record);
    is_free(&plan) && notes(look, kit, &Task::Setup, &choices, &record).is_ok()
}

/// What a host has to know of the marketplaces that are not connected before they say yes to
/// this run. The error says that it cannot be told.
fn notes(
    look: &dyn Look,
    kit: &Kit,
    task: &Task,
    choices: &Choices,
    record: &Record,
) -> Result<Vec<String>, String> {
    let connected = match connected(look).map_err(|_| left_untold())? {
        Some(connected) => connected,
        // With the file gone, only the record says what is left. On a machine that is not set up
        // there is none.
        None if !record.is_empty() && look.find(service::SETTINGS) == Ok(Found::Nothing) => {
            BTreeSet::new()
        }
        None => return Ok(Vec::new()),
    };
    let whole = task.whole(choices).chosen;
    let is_connected = |name: &str| connected.contains(name) || whole.contains_key(name);
    let mut notes = half_done(kit, look, record, &is_connected);
    // The host may leave one out that is connected now.
    let is_wanted = |name: &str| whole.contains_key(name);
    notes.extend(kept_for_nobody(kit, look, &is_wanted, " after this"));
    // With nothing connected, nobody's renter can get the same GPU through hostmux.
    let goes_on = record
        .removed
        .iter()
        .filter(|it| it.may_go_on() && !is_connected(&it.marketplace) && !whole.is_empty());
    notes.extend(goes_on.map(|it| {
        let entry = kit.entry(&it.marketplace);
        let title = entry.map_or(it.marketplace.as_str(), |entry| &entry.title);
        let (name, at) = (&it.marketplace, it.at);
        let someone = "a renter, whose contract can start again also if it has stopped, or an \
                       instance of your own";
        let listed = match it.is_listed {
            Some(false) => {
                return format!(
                    "Somebody was on this machine on {title} when it was removed, at {at}: \
                     {someone}. If they are still there, hostmux does not see them, and a GPU can \
                     be rented TWICE. Wait until they have gone, or connect it with `hostmux add \
                     {name}`"
                );
            }
            Some(true) => format!("{title} listed this machine when it was removed, at {at}"),
            None => format!(
                "Whether {title} listed this machine could not be told when it was removed, at {at}"
            ),
        };
        let too = match it.has_someone {
            true => format!(
                ". Somebody was on it there, too: {someone}. To end the listing does not end that"
            ),
            false => String::new(),
        };
        format!(
            "{listed}. If it does now, it rents the machine out without hostmux watching it, and a \
             GPU can be rented TWICE. End that listing first, or connect it with `hostmux add \
             {name}`{too}"
        )
    }));
    Ok(notes)
}

/// Said if the settings gave no answer when it was looked who is not connected.
fn left_untold() -> String {
    format!(
        "whether something is left of a marketplace that is not connected, blocks of hostmux's for \
         example, cannot be told, because {} could not be read. Run this again",
        service::SETTINGS
    )
}

impl Survey {
    /// How the machine stands, with what a coordinator that runs did not say.
    fn whole_standing(&self) -> Standing {
        // What the plan waits for is told alone.
        match self.standing() {
            Standing::Ready => self.unread.unwrap_or(Standing::Ready),
            standing => standing,
        }
    }

    /// Whether the plan can be done.
    fn standing(&self) -> Standing {
        match &self.record {
            Err(RecordError::Unknown(_)) => Standing::Failed,
            Err(RecordError::Unusable(_)) => Standing::NeedsAttention,
            // What is in the way comes first: it can be why the rest cannot be told.
            Ok(_) if self.plan.is_blocked() => Standing::NeedsAttention,
            Ok(_) if self.plan.is_unknown() => Standing::Failed,
            // Nobody says yes to a plan that may leave something out.
            Ok(_) if self.is_untold => Standing::Failed,
            Ok(_) if self.lacks_risks() => Standing::NeedsAttention,
            Ok(_) => Standing::Ready,
        }
    }

    /// Whether the answers file leaves a risk out, or the yes to a step that installs.
    fn lacks_risks(&self) -> bool {
        self.is_from_file && !(self.open_risks.is_empty() && self.open_installs.is_empty())
    }

    /// The risks that the run brings.
    fn risks<'a>(&'a self, kit: &'a Kit) -> Vec<&'a Risk> {
        risks_of(kit, &self.task, &self.choices, &self.plan, self.is_part)
    }

    /// The listings that the run makes or keeps.
    fn listings(&self, kit: &Kit) -> Vec<Listing> {
        match self.is_part {
            true => Vec::new(),
            false => kit.listings(&self.choices),
        }
    }

    /// Whether there is a rehearsal at the end.
    fn rehearses(&self) -> bool {
        !self.is_part && self.choices.rehearse == Some(true)
    }

    /// Whether an earlier run was stopped in one of these steps. A step that is not
    /// planned any more is not gone on with: its changes wait for an uninstall.
    fn goes_on(&self, record: &Record) -> bool {
        let is_planned = |row: &record::Row| {
            let mut steps = self.plan.steps.iter();
            // A listing whose end nobody saw stays so on record if the host keeps it.
            let is_kept = |it: &Planned| row.is_listing() && it.probe == Probe::Satisfied;
            steps.any(|it| it.id == row.step && !is_kept(it))
        };
        let mut rows = record.changes.iter();
        rows.any(|row| row.state == record::State::Started && is_planned(row))
    }

    /// Whether there is anything to do, on the machine or in the record.
    fn has_work(&self, kit: &Kit) -> bool {
        let Ok(record) = &self.record else {
            return false;
        };
        let listings = self.listings(kit);
        let is_noted = |title: &String| record.listings.iter().any(|it| it.marketplace == *title);
        self.plan.missing().next().is_some()
            || self.goes_on(record)
            || !listings.iter().all(|it| is_noted(&it.marketplace))
    }
}

const fn exit_of(standing: Standing) -> Exit {
    match standing {
        Standing::Ready => Exit::Ok,
        Standing::NeedsAttention => Exit::Attention,
        Standing::Failed => Exit::Failed,
        Standing::NotInThisBuild => Exit::NotBuilt,
    }
}

/// Which choice this build was made without, if there is one.
fn not_in_this_build(kit: &Kit, choices: &Choices) -> Option<String> {
    if choices.priority == Priority::OnDemandFirst && !kit.can_displace {
        let why = "this build has no option to displace a renter, so `priority` can only be \
                   never_displace";
        return Some(why.to_owned());
    }
    let mut chosen = choices.chosen.keys();
    let entry = kit.entry(chosen.find(|name| kit.left_out.contains(*name))?)?;
    Some(cannot_choose(entry))
}

/// Ends a run that has no plan, with the reason, and with a document for a program
/// if that was asked for.
fn stopped(
    session: &mut Session<'_>,
    is_json: bool,
    standing: Standing,
    why: &str,
) -> io::Result<Exit> {
    if is_json {
        show::json_problem(session.out, standing, why)?;
    }
    writeln!(session.err, "hostmux: {why}. Nothing was changed.")?;
    Ok(exit_of(standing))
}

/// `hostmux check`: shows what is there and what setup would do. It changes
/// nothing.
///
/// # Errors
///
/// Fails if the output cannot be written.
pub fn check(args: &[&str], kit: &Kit, session: &mut Session<'_>) -> io::Result<Exit> {
    // What it reads may hold a key, also in the wrong place.
    keep_out_of_dumps()?;
    let known = ["--answers", "--json", "--dry-run"];
    let Some(options) = options(args, &known) else {
        return usage(session, "check");
    };
    let look = session.hosts.look();
    let choices = match &options.answers {
        None => preselected(&*look, kit),
        Some(path) => match read_answers(&*look, kit, path) {
            Ok(choices) => choices,
            Err(why) => return stopped(session, options.json, Standing::Failed, &why),
        },
    };
    if let Some(why) = not_in_this_build(kit, &choices) {
        return stopped(session, options.json, Standing::NotInThisBuild, &why);
    }
    let mut keys = Keys::new();
    let is_part = {
        let at = At {
            look: &*look,
            keys: &keys,
        };
        Task::Setup.is_part(kit, &choices, at)
    };
    if options.answers.is_some() && !is_part {
        // Who has no key at hand can still see what is there without answers.
        if let Err(why) = read_wanted(kit, &choices, &*look, &mut keys, false, session)? {
            return stopped(session, options.json, Standing::NeedsAttention, &why);
        }
    }
    let is_from_file = options.answers.is_some();
    let survey = survey(&*look, kit, &Task::Setup, choices, &keys, is_from_file);
    let standing = survey.whole_standing();
    if options.json {
        show::json(session.out, &*look, kit, &survey, standing)?;
        return Ok(exit_of(standing));
    }
    writeln!(session.out, "hostmux {VERSION}")?;
    show::machine(session.out, &survey)?;
    show::marketplaces(session.out, &*look, kit, &survey.choices)?;
    show::plan(session.out, kit, &survey)?;
    if survey.lacks_risks() {
        show::open_risks(session.out, kit, &survey)?;
    }
    if survey.standing() == Standing::Ready && survey.has_work(kit) {
        writeln!(
            session.out,
            "Run `hostmux setup` to do this. It asks first."
        )?;
    }
    Ok(exit_of(standing))
}

fn failed(session: &mut Session<'_>, why: &str) -> io::Result<Exit> {
    writeln!(session.err, "hostmux: {why}. Nothing was changed.")?;
    Ok(Exit::Failed)
}

fn attention(session: &mut Session<'_>, why: &str) -> io::Result<Exit> {
    writeln!(session.err, "hostmux: {why}. Nothing was changed.")?;
    Ok(Exit::Attention)
}

/// The machine to change, or why there is none. A dry run needs none.
fn to_change(session: &mut Session<'_>) -> io::Result<Result<Box<dyn Act>, Exit>> {
    let Some(act) = session.hosts.act() else {
        writeln!(
            session.err,
            "hostmux: this is a development build, which cannot change a machine. `cargo build \
             --release` makes one that can. Nothing was changed."
        )?;
        return Ok(Err(Exit::NotBuilt));
    };
    if !act.is_root() {
        let why = "this needs root. Run it with `sudo`";
        return Ok(Err(attention(session, why)?));
    }
    Ok(Ok(act))
}

/// Asks for a typed yes. Anything else is a no.
fn says_yes(session: &mut Session<'_>, question: &str) -> io::Result<bool> {
    write!(session.out, "{question} Type \"yes\" to go on: ")?;
    session.out.flush()?;
    let answer = session.person.ask()?;
    Ok(answer.is_some_and(|answer| answer.trim() == "yes"))
}

/// `hostmux setup`: asks, shows the plan, and does it after a yes.
///
/// # Errors
///
/// Fails if the output cannot be written or the terminal cannot be read.
pub fn setup(args: &[&str], kit: &Kit, session: &mut Session<'_>) -> io::Result<Exit> {
    // What it reads may hold a key, also in the wrong place.
    keep_out_of_dumps()?;
    begin(None, args, kit, session)
}

/// What [`list`] and [`add`] do with a marketplace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verb {
    /// Makes or changes its listing.
    List,
    /// Connects it.
    Add,
}

impl Verb {
    /// The word on the command line.
    const fn word(self) -> &'static str {
        match self {
            Self::List => "list",
            Self::Add => "add",
        }
    }
}

/// `hostmux list <marketplace>`: makes or changes one listing, or shows what to enter for it, as
/// setup does.
///
/// # Errors
///
/// Fails if the output cannot be written or the terminal cannot be read.
pub fn list(args: &[&str], kit: &Kit, session: &mut Session<'_>) -> io::Result<Exit> {
    of_one(Verb::List, args, kit, session)
}

/// `hostmux add <marketplace>`: connects one more marketplace, as setup does.
///
/// # Errors
///
/// Fails if the output cannot be written or the terminal cannot be read.
pub fn add(args: &[&str], kit: &Kit, session: &mut Session<'_>) -> io::Result<Exit> {
    of_one(Verb::Add, args, kit, session)
}

fn of_one(verb: Verb, args: &[&str], kit: &Kit, session: &mut Session<'_>) -> io::Result<Exit> {
    keep_out_of_dumps()?;
    let Some((name, rest)) = named(args) else {
        return usage(session, verb.word());
    };
    match one::known(kit, name) {
        Ok(entry) => begin(Some((verb, entry)), rest, kit, session),
        Err((exit, why)) => refused(session, exit, &why),
    }
}

/// The marketplace's name, which comes first, and the options after it.
fn named<'a, 'b>(args: &'a [&'b str]) -> Option<(&'b str, &'a [&'b str])> {
    let (name, rest) = args.split_first()?;
    (!name.starts_with('-')).then_some((name, rest))
}

/// Says that a command does nothing with that marketplace.
fn refused(session: &mut Session<'_>, exit: Exit, why: &str) -> io::Result<Exit> {
    writeln!(session.err, "hostmux: {why}. Nothing was changed.")?;
    Ok(exit)
}

/// Setup, or its part for one marketplace.
fn begin(
    one: Option<(Verb, &Entry)>,
    args: &[&str],
    kit: &Kit,
    session: &mut Session<'_>,
) -> io::Result<Exit> {
    let command = one.map_or("setup", |(verb, _)| verb.word());
    let known = ["--answers", "--yes", "--plan", "--dry-run", "--json"];
    let Some(options) = options(args, &known) else {
        return usage(session, command);
    };
    // A yes to a plan that nobody chose, and a plan as JSON with questions in
    // between, make no sense.
    if (options.yes && options.answers.is_none())
        || (options.json && !(options.dry_run && options.answers.is_some()))
        // Someone at the terminal says yes to the plan that is there.
        || (options.plan.is_some() && (options.dry_run || !options.yes))
    {
        return usage(session, command);
    }
    if options.answers.is_none() && !session.person.is_there() {
        writeln!(
            session.err,
            "hostmux: nobody is at a terminal to answer. Give the answers with `--answers <file>`. \
             Nothing was changed."
        )?;
        return Ok(Exit::Usage);
    }
    if !options.dry_run {
        return match to_change(session)? {
            Ok(act) => change_machine(one, &options, kit, &*act, session),
            Err(exit) => Ok(exit),
        };
    }
    let look = session.hosts.look();
    let mut keys = Keys::new();
    let before = Record::read(&*look).unwrap_or_default();
    let result = plan(one, &options, kit, &*look, &mut keys, session)?;
    if !options.json {
        say_what_to_revoke(kit, &keys, &before, false, session)?;
    }
    match result {
        Err(exit) => Ok(exit),
        Ok(survey) => {
            if !options.json {
                writeln!(session.out, "This was a dry run. Nothing was changed.")?;
            }
            // It is what the document says, too.
            Ok(exit_of(survey.whole_standing()))
        }
    }
}

/// Asks, reads and shows. What comes back can be done.
fn plan(
    one: Option<(Verb, &Entry)>,
    options: &Options,
    kit: &Kit,
    look: &dyn Look,
    keys: &mut Keys,
    session: &mut Session<'_>,
) -> io::Result<Result<Survey, Exit>> {
    if !options.json {
        writeln!(session.out, "hostmux {VERSION}")?;
        writeln!(session.out, "{FIRST_SCREEN_CREDIT}")?;
    }
    let task = match one {
        None => Task::Setup,
        Some((verb, entry)) => match Task::one(verb, entry, kit, look) {
            Ok(task) => task,
            Err((standing, why)) => {
                return Ok(Err(stopped(session, options.json, standing, &why)?));
            }
        },
    };
    let choices = match (&task, &options.answers) {
        (Task::Setup, _) if options.given.is_some() => {
            let given = options.given.iter();
            keys.extend(given.clone().flat_map(|it| it.keys.clone()));
            given
                .map(|it| it.choices.clone())
                .next()
                .unwrap_or_default()
        }
        (Task::One(one), _) => match one.choices(options, kit, look, keys, session)? {
            Ok(choices) => choices,
            Err(exit) => return Ok(Err(exit)),
        },
        (Task::Setup, None) => {
            let mut start = survey(look, kit, &task, preselected(look, kit), keys, false);
            // What is in the way on a marketplace is for later, once one is chosen.
            start.plan.steps.retain(|step| step.marketplace.is_none());
            show::machine(session.out, &start)?;
            // Questions are for a machine that can be set up.
            if start.standing() != Standing::Ready {
                show::plan(session.out, kit, &start)?;
                return Ok(Err(exit_of(start.standing())));
            }
            show::marketplaces(session.out, look, kit, &start.choices)?;
            let gpus = start.gpus.unwrap_or_default();
            match ask(kit, start.choices, &gpus, look, keys, session)? {
                Ok(choices) => choices,
                Err(why) => return Ok(Err(attention(session, &why)?)),
            }
        }
        (Task::Setup, Some(path)) => match read_answers(look, kit, path) {
            Ok(choices) => choices,
            Err(why) => {
                return Ok(Err(stopped(session, options.json, Standing::Failed, &why)?));
            }
        },
    };
    if let Some(why) = not_in_this_build(kit, &choices) {
        let standing = Standing::NotInThisBuild;
        return Ok(Err(stopped(session, options.json, standing, &why)?));
    }
    let gpus = look.gpus().unwrap_or_default();
    let is_part = task.is_part(kit, &choices, At { look, keys });
    // Who is asked is asked the rest once it is its turn.
    let missing = match is_part && options.answers.is_none() {
        true => Vec::new(),
        false => {
            let is_setup = matches!(task, Task::Setup);
            missing(kit, &choices, &gpus, is_setup.then_some(look))
        }
    };
    if !missing.is_empty() {
        let missing = missing.join(", ");
        let why = format!("the answers file does not say {missing}");
        let standing = Standing::NeedsAttention;
        return Ok(Err(stopped(session, options.json, standing, &why)?));
    }
    let wanted = match is_part {
        // Those are for what comes after it.
        true => Ok(()),
        false => read_wanted(kit, &choices, look, keys, !options.json, session)?,
    };
    if let Err(why) = wanted {
        let standing = Standing::NeedsAttention;
        return Ok(Err(stopped(session, options.json, standing, &why)?));
    }
    let survey = survey(look, kit, &task, choices, keys, options.has_answers());
    let standing = survey.standing();
    if options.json {
        show::json(session.out, look, kit, &survey, survey.whole_standing())?;
    } else {
        if options.has_answers() {
            show::machine(session.out, &survey)?;
        }
        show::plan(session.out, kit, &survey)?;
        if let Some(digest) = &survey.digest {
            writeln!(session.out, "The digest of this plan: {digest}")?;
        }
        if survey.lacks_risks() {
            show::open_risks(session.out, kit, &survey)?;
            writeln!(session.out, "Nothing was changed.")?;
        }
    }
    Ok(match standing {
        Standing::Ready => Ok(survey),
        standing => {
            options.tell(|progress| progress.cannot_be_done(&survey));
            Err(exit_of(standing))
        }
    })
}

/// What a rehearsal is, before the host says whether there is one.
const REHEARSAL: &str = "At the end, show that sharing works? hostmux takes one free GPU, looks \
                         that each marketplace that it watches offers nothing of the machine \
                         meanwhile, gives it back, and looks that all is offered again.";

/// Asked once by setup.
const LOOKS_FOR_NEWER: &str = "May `hostmux status` ask GitHub each time whether there is a newer \
                               version of hostmux? GitHub then sees this machine's address and the \
                               version that it has. It is the only thing that hostmux asks of \
                               anybody but a marketplace unless you run `hostmux upgrade`, and \
                               nothing is ever installed by it. `yes`, or `no` (press Enter)?";

/// Said when the person gave up.
const LEFT: &str = "setup was left";

/// Asks what the answers file would say. The error is for the host.
fn ask(
    kit: &Kit,
    start: Choices,
    gpus: &[Gpu],
    look: &dyn Look,
    keys: &mut Keys,
    session: &mut Session<'_>,
) -> io::Result<Result<Choices, String>> {
    let Some(chosen) = ask_marketplaces(kit, &start, session)? else {
        return Ok(Err(LEFT.to_owned()));
    };
    let mut choices = Choices {
        chosen: chosen
            .into_iter()
            .map(|name| (name, Choice::default()))
            .collect(),
        ..Choices::default()
    };
    if kit.part(&choices, At { look, keys }).is_some() {
        return ask_ports(kit, choices, look, session);
    }
    for entry in &kit.marketplaces {
        // What this build cannot do anything with is not asked for.
        let is_chosen = choices.chosen.contains_key(&entry.name);
        let Some(recipe) = kit.recipe(&entry.name).filter(|_| is_chosen) else {
            continue;
        };
        if let Err(why) = ask_one(
            kit,
            entry,
            recipe,
            None,
            &mut choices,
            gpus,
            look,
            keys,
            session,
        )? {
            return Ok(Err(why));
        }
    }
    if kit.can_displace {
        let question = "When an on-demand renter wants a GPU that an interruptible renter of \
                        another marketplace has: `never_displace` the one who has it (press Enter), \
                        or `on_demand_first`?";
        let rule = "never_displace or on_demand_first";
        let priority = ask_until(session, question, rule, |text| match text {
            "" | "never_displace" => Some(Priority::NeverDisplace),
            "on_demand_first" => Some(Priority::OnDemandFirst),
            _ => None,
        })?;
        let Some(priority) = priority else {
            return Ok(Err(LEFT.to_owned()));
        };
        choices.priority = priority;
    }
    if kit.releases.is_ok() {
        choices.look_for_newer_version = ask_yes(session, LOOKS_FOR_NEWER)?;
        if choices.look_for_newer_version.is_none() {
            return Ok(Err(LEFT.to_owned()));
        }
    }
    let whole = choices.clone();
    Ok(
        match ask_rehearsal(kit, &whole, &mut choices, look, keys, session)? {
            true => Ok(choices),
            false => Err(LEFT.to_owned()),
        },
    )
}

/// Asks for the ports of the installers that are due. It is all that a run which installs asks
/// before its plan.
fn ask_ports(
    kit: &Kit,
    mut choices: Choices,
    look: &dyn Look,
    session: &mut Session<'_>,
) -> io::Result<Result<Choices, String>> {
    for (name, choice) in &mut choices.chosen {
        let question = kit.recipe(name).and_then(|it| it.asks_for_ports(look));
        let Some(question) = question.filter(|_| can_install(look)) else {
            continue;
        };
        choice.ports = ask_until(session, &question, answers::PORTS, answers::ports)?;
        if choice.ports.is_none() {
            return Ok(Err(LEFT.to_owned()));
        }
    }
    Ok(Ok(choices))
}

/// Whether a marketplace's installer can be next: the machine's driver comes before it.
fn can_install(look: &dyn Look) -> bool {
    look.gpus().is_ok()
}

/// Offers a rehearsal, if none has passed and hostmux blocks GPUs on a marketplace of `whole`.
/// `false` if the person gave up.
fn ask_rehearsal(
    kit: &Kit,
    whole: &Choices,
    choices: &mut Choices,
    look: &dyn Look,
    keys: &Keys,
    session: &mut Session<'_>,
) -> io::Result<bool> {
    // What an ordinary hold showed is less: nobody looked at what was offered meanwhile.
    let has_passed = book_of(look).is_ok_and(|book| book.sharing.is_rehearsed());
    if !has_passed && kit.watches(whole, At { look, keys }) {
        let question = format!(
            "{REHEARSAL} {}. That is some seconds, and can be some minutes. If it is cut off, all of \
             that stays so until `sudo hostmux verify --rehearse` ends it. `yes`, or `no` (press \
             Enter)?",
            rehearsal::MEANWHILE
        );
        let rehearse = ask_yes(session, &question)?;
        if rehearse.is_none() {
            return Ok(false);
        }
        choices.rehearse = rehearse;
    }
    Ok(true)
}

/// Asks what one marketplace needs, and puts it into the choices. `verb` is for a command that
/// is about nothing else.
#[expect(
    clippy::too_many_arguments,
    reason = "each is one thing that a question needs"
)]
fn ask_one(
    kit: &Kit,
    entry: &Entry,
    recipe: &dyn Recipe,
    verb: Option<Verb>,
    choices: &mut Choices,
    gpus: &[Gpu],
    look: &dyn Look,
    keys: &mut Keys,
    session: &mut Session<'_>,
) -> io::Result<Result<(), String>> {
    let left = || Ok(Err(LEFT.to_owned()));
    let title = &entry.title;
    // One that is connected has its entry already, with the number.
    let mut choice = choices.chosen.remove(&entry.name).unwrap_or_default();
    if choice.machine.is_none() && recipe.asks_for_number(look) {
        let kind = recipe.machine_kind();
        let called = kind.called();
        let question = format!("{title}'s {called} for this machine, which its console shows?");
        let machine = ask_until(session, &question, answers::machine(kind), |text| {
            kind.typed(text)
        })?;
        if machine.is_none() {
            return left();
        }
        choice.machine = machine;
    }
    // The key that reads comes first, so that the question is about what is there.
    let record = Record::read(look).unwrap_or_default();
    choices.chosen.insert(entry.name.clone(), choice.clone());
    while let Some(key) = recipe.wants(choices, &record, At { look, keys }) {
        if let Err(why) = read_key(kit, entry, key, &choice, look, keys, session)? {
            return Ok(Err(why));
        }
    }
    let existing = match recipe.existing(&choice, At { look, keys }) {
        Some(Err(why)) => return Ok(Err(why)),
        Some(Ok(existing)) => Some(existing),
        None => None,
    };
    let make = match recipe.can_list() {
        true => "have hostmux `create` one",
        false => "have hostmux show what to enter to `create` one",
    };
    if let (Some(Verb::Add), Some(Some(there))) = (verb, &existing) {
        let text = format!(
            "{there}. That stays as it is. `hostmux list {}` {}.",
            entry.name,
            match recipe.can_list() {
                true => "gives it new values",
                false => "shows what to enter to give it new values",
            }
        );
        writeln!(session.out)?;
        show::wrapped(session.out, "", &text)?;
        choice.listing = Some(ListingChoice::Keep);
        choices.chosen.insert(entry.name.clone(), choice);
        return Ok(Ok(()));
    }
    let (question, rule, usual) = match existing {
        Some(Some(there)) => (
            format!(
                "{there}. `keep` it as it is (press Enter), or {}?",
                match recipe.can_list() {
                    true => "`change` it to new values",
                    false => "have hostmux show what to enter to `change` it",
                }
            ),
            "keep or change",
            Some(ListingChoice::Keep),
        ),
        Some(None) => (
            format!(
                "You have no listing on {title}: {make} (press Enter), or make one yourself \
                 `later`?"
            ),
            "create or later",
            Some(ListingChoice::Create),
        ),
        None => (
            format!(
                "Your listing on {title}: {make}, `keep` the one that is there, or make one \
                 yourself `later`?"
            ),
            "create, keep or later",
            None,
        ),
    };
    let listing = ask_until(session, &question, rule, |text| {
        let listing = match text {
            "" => usual?,
            "create" => ListingChoice::Create,
            "change" => ListingChoice::Change,
            "keep" => ListingChoice::Keep,
            "later" => ListingChoice::Later,
            _ => return None,
        };
        // Only what the question offers.
        rule.split([',', ' '])
            .any(|word| word == text || text.is_empty())
            .then_some(listing)
    })?;
    let Some(listing) = listing else {
        return left();
    };
    choice.listing = Some(listing);
    if listing.has_values() {
        for commitment in &entry.commitments {
            let question = format!("{title}, {}: {}", commitment.name, commitment.says);
            let answer = match commitment.kind {
                Kind::Date => ask_until(session, &question, answers::DATE, date)?,
                Kind::Price => ask_until(session, &question, answers::PRICE, price)?,
                Kind::Hours => ask_until(session, &question, answers::HOURS, answers::hours)?,
            };
            let Some(answer) = answer else {
                return left();
            };
            choice.commitments.insert(commitment.name.clone(), answer);
        }
        for model in answers::models(gpus).keys() {
            if choices.prices.contains_key(*model) {
                continue;
            }
            let question = format!(
                "Your price for one on-demand GPU-hour of a {model}, in dollars. hostmux suggests \
                 none."
            );
            let Some(answer) = ask_until(session, &question, answers::PRICE, price)? else {
                return left();
            };
            choices.prices.insert((*model).to_owned(), answer);
        }
        // A build that lists nowhere takes them from the answers file alone.
        if recipe.can_list() {
            let Some(advanced) = ask_advanced(title, recipe.advanced(), session)? else {
                return left();
            };
            choice.advanced = advanced;
        }
    }
    choices.chosen.insert(entry.name.clone(), choice);
    Ok(Ok(()))
}

/// Asks whether the usual values of a listing are to be sent, and for each one if not.
/// What the host did not type is not in the answer.
fn ask_advanced(
    title: &str,
    known: &[Advanced],
    session: &mut Session<'_>,
) -> io::Result<Option<BTreeMap<String, String>>> {
    let mut given = BTreeMap::new();
    if known.is_empty() {
        return Ok(Some(given));
    }
    let usual = known.iter().map(|it| format!("{} = {}", it.name, it.usual));
    let question = format!(
        "The other values of the listing on {title}: `simple` takes the usual ones (press Enter), \
         {}. Or do you set them yourself, `advanced`?",
        usual.collect::<Vec<_>>().join(", ")
    );
    let is_simple = ask_until(
        session,
        &question,
        "simple or advanced",
        |text| match text {
            "" | "simple" => Some(true),
            "advanced" => Some(false),
            _ => None,
        },
    )?;
    match is_simple {
        None => return Ok(None),
        Some(true) => return Ok(Some(given)),
        Some(false) => {}
    }
    for it in known {
        let question = format!(
            "{title}, {}: {}. Press Enter for {}, which comes from {}. {}.",
            it.name, it.says, it.usual, it.from, it.otherwise
        );
        let rule = answers::rule(it.kind);
        let answer = ask_until(session, &question, rule, |text| match text {
            "" => Some(None),
            _ => answers::amount(it.kind, text).map(Some),
        })?;
        match answer {
            None => return Ok(None),
            Some(None) => {}
            Some(Some(value)) => {
                given.insert(it.name.to_owned(), value);
            }
        }
    }
    Ok(Some(given))
}

/// Asks for a yes or a no. Only a typed yes is one.
fn ask_yes(session: &mut Session<'_>, question: &str) -> io::Result<Option<bool>> {
    ask_until(session, question, "yes or no", |text| match text {
        "yes" => Some(true),
        "" | "no" => Some(false),
        _ => None,
    })
}

/// Asks until the answer is one. `None` if there is no more input.
fn ask_until<T>(
    session: &mut Session<'_>,
    question: &str,
    rule: &str,
    read: impl Fn(&str) -> Option<T>,
) -> io::Result<Option<T>> {
    writeln!(session.out)?;
    show::wrapped(session.out, "", question)?;
    loop {
        write!(session.out, "> ")?;
        session.out.flush()?;
        let Some(answer) = session.person.ask()? else {
            return Ok(None);
        };
        if let Some(answer) = read(answer.trim()) {
            return Ok(Some(answer));
        }
        writeln!(session.out, "This has to be: {rule}.")?;
    }
}

fn ask_marketplaces(
    kit: &Kit,
    start: &Choices,
    session: &mut Session<'_>,
) -> io::Result<Option<BTreeSet<String>>> {
    let find = |word: &str| {
        let number: Option<usize> = word.parse().ok();
        let mut entries = kit.marketplaces.iter().zip(1..);
        let found = entries.find(|(entry, at)| entry.name == word || Some(*at) == number);
        found.map(|(entry, _)| entry)
    };
    let question = "Which marketplaces? Type their numbers or names, `none`, or press Enter for the \
                    ones marked with x.";
    writeln!(session.out)?;
    show::wrapped(session.out, "", question)?;
    'again: loop {
        write!(session.out, "> ")?;
        session.out.flush()?;
        let Some(answer) = session.person.ask()? else {
            return Ok(None);
        };
        let answer = answer.trim().to_lowercase();
        match answer.as_str() {
            "" => return Ok(Some(start.chosen.keys().cloned().collect())),
            "none" => return Ok(Some(BTreeSet::new())),
            _ => {}
        }
        let mut chosen = BTreeSet::new();
        let words = answer.split([',', ' ']).filter(|word| !word.is_empty());
        for word in words {
            match find(word) {
                Some(entry) if entry.state == State::Ready => {
                    chosen.insert(entry.name.clone());
                }
                Some(entry) => {
                    writeln!(session.out, "{}.", cannot_choose(entry))?;
                    continue 'again;
                }
                None => {
                    writeln!(session.out, "That is not in the list.")?;
                    continue 'again;
                }
            }
        }
        return Ok(Some(chosen));
    }
}

/// Reads the keys that the recipes need to make the plan. The error is for the
/// host.
fn read_wanted(
    kit: &Kit,
    choices: &Choices,
    look: &dyn Look,
    keys: &mut Keys,
    may_ask: bool,
    session: &mut Session<'_>,
) -> io::Result<Result<(), String>> {
    // Why there is no plan is said where the plan would be.
    let Ok(record) = Record::read(look) else {
        return Ok(Ok(()));
    };
    for entry in &kit.marketplaces {
        let (choice, recipe) = (choices.chosen.get(&entry.name), kit.recipe(&entry.name));
        let (Some(choice), Some(recipe)) = (choice, recipe) else {
            continue;
        };
        while let Some(key) = recipe.wants(choices, &record, At { look, keys }) {
            if !may_ask && !choice.keys.contains_key(key) {
                return Ok(Err(not_named(&entry.name, key)));
            }
            if let Err(why) = read_key(kit, entry, key, choice, look, keys, session)? {
                return Ok(Err(why));
            }
        }
    }
    Ok(Ok(()))
}

/// The marketplace and the name of the key that a change needs from the host.
fn key_of<'a>(change: &'a Change, look: &dyn Look) -> Option<(&'a str, &'a str)> {
    match change {
        // An earlier run wrote it, and only the coordinator's new start is missing.
        Change::Key { path, .. } if matches!(look.about(path), Ok(Some(_))) => None,
        Change::Key {
            marketplace, key, ..
        } => Some((marketplace, key)),
        Change::Installer(installer) => Some((&installer.marketplace, &installer.key)),
        _ => None,
    }
}

/// Reads the keys that the plan's changes need and that are not at hand yet. The
/// error is for the host.
fn read_keys(
    kit: &Kit,
    survey: &Survey,
    look: &dyn Look,
    keys: &mut Keys,
    session: &mut Session<'_>,
) -> io::Result<Result<(), String>> {
    for (_, change) in survey.plan.missing() {
        let Some((marketplace, key)) = key_of(change, look) else {
            continue;
        };
        let (Some(entry), Some(choice)) = (
            kit.entry(marketplace),
            survey.choices.chosen.get(marketplace),
        ) else {
            continue;
        };
        if !keys.contains_key(&(marketplace.to_owned(), key.to_owned())) {
            if let Err(why) = read_key(kit, entry, key, choice, look, keys, session)? {
                return Ok(Err(why));
            }
        }
    }
    Ok(Ok(()))
}

fn not_named(marketplace: &str, key: &str) -> String {
    format!("the answers file does not say `marketplaces.{marketplace}.keys.{key}`")
}

/// Reads one key from where the host said it is, or asks for it. The error is for
/// the host.
fn read_key(
    kit: &Kit,
    entry: &Entry,
    key: &str,
    choice: &Choice,
    look: &dyn Look,
    keys: &mut Keys,
    session: &mut Session<'_>,
) -> io::Result<Result<(), String>> {
    let (name, title) = (&entry.name, &entry.title);
    let read = |text: &str| match kit.recipe(name) {
        Some(recipe) => recipe.key_from(key, text),
        None => Secret::new(text).map_err(str::to_owned),
    };
    let secret = match choice.keys.get(key) {
        Some(source) => answers::key(look, source, &read),
        None if !session.person.is_there() => return Ok(Err(not_named(name, key))),
        None => {
            writeln!(session.out)?;
            let named = entry.keys.iter().find(|it| it.name == key);
            let what = named.map_or(key, |named| named.says.as_str());
            show::wrapped(session.out, "", &format!("{title} needs {what}."))?;
            write!(session.out, "Paste it here. It is not shown: ")?;
            session.out.flush()?;
            let typed = session.person.ask_unseen()?;
            writeln!(session.out)?;
            match typed {
                Some(text) => read(&text),
                None => Err("none was given".to_owned()),
            }
        }
    };
    Ok(match secret {
        Ok(secret) => {
            keys.insert((name.clone(), key.to_owned()), secret);
            Ok(())
        }
        Err(why) => Err(format!("the key `{key}` for {title}: {why}")),
    })
}

/// Says which keys the host can revoke now. See [`to_revoke`].
fn say_what_to_revoke(
    kit: &Kit,
    keys: &Keys,
    before: &Record,
    is_done: bool,
    session: &mut Session<'_>,
) -> io::Result<()> {
    for text in to_revoke(kit, keys, before, is_done, None) {
        show::wrapped(session.out, "", &text)?;
    }
    Ok(())
}

/// The keys that the host can revoke now, each of which hostmux needed only once:
/// those of this run, and those of an earlier one that sent a listing. That one may
/// have been cut off before it said so, and whether it was cannot be told. `is_kept` is for
/// keys that were typed into the page and are in no file: whether the page has them still.
fn to_revoke(
    kit: &Kit,
    keys: &Keys,
    before: &Record,
    is_done: bool,
    is_kept: Option<bool>,
) -> Vec<String> {
    let mut said = Vec::new();
    let file = match is_kept {
        Some(_) => "",
        None => ", and delete the file that it is in",
    };
    for (marketplace, key) in keys.keys() {
        let Some(entry) = kit.entry(marketplace) else {
            continue;
        };
        let named = entry.keys.iter().find(|it| it.name == *key);
        let Some(place) = named.and_then(|named| named.revoke_at.as_ref()) else {
            continue;
        };
        let when = match is_done {
            true => "hostmux needs it no more. Revoke it now",
            false => "It is needed again only to run setup again. Otherwise revoke it now",
        };
        let copy = match is_kept == Some(true) {
            true => {
                "hostmux has it in memory until setup is done or `hostmux ui` ends, and wrote it \
                 nowhere"
            }
            false => "hostmux kept no copy",
        };
        said.push(format!(
            "The key `{key}` for {}: {when}, in {place}{file}. {copy}.",
            entry.title
        ));
    }
    let offers = before.changes.iter().filter_map(|row| match &row.change {
        Change::Listing(offer) => Some((&offer.marketplace, offer)),
        _ => None,
    });
    for offer in offers.collect::<BTreeMap<_, _>>().into_values() {
        let named = kit.entry(&offer.marketplace).into_iter();
        for named in named.flat_map(|entry| &entry.keys) {
            let is_said = keys.contains_key(&(offer.marketplace.clone(), named.name.clone()));
            let Some(place) = named.revoke_at.as_ref().filter(|_| !is_said) else {
                continue;
            };
            said.push(format!(
                "An earlier run was given the key `{}` for {}. If you have not revoked it since, \
                 revoke it now, in {place}, and delete the file that it is in. hostmux kept no copy.",
                named.name, offer.title
            ));
        }
    }
    said
}

fn change_machine(
    one: Option<(Verb, &Entry)>,
    options: &Options,
    kit: &Kit,
    act: &dyn Act,
    session: &mut Session<'_>,
) -> io::Result<Exit> {
    let mut keys = Keys::new();
    let before = Record::read(act.as_look()).unwrap_or_default();
    let mut has_to_rehearse = false;
    let rehearses = &mut has_to_rehearse;
    let exit = apply(one, options, kit, act, &mut keys, session, rehearses)?;
    say_what_to_revoke(kit, &keys, &before, exit == Exit::Ok, session)?;
    options.tell(|progress| {
        // It goes on after a run that stopped, with what was typed.
        let is_kept = Some(!progress.has_applied());
        progress.names_keys(to_revoke(kit, &keys, &before, exit == Exit::Ok, is_kept));
    });
    if !has_to_rehearse {
        return Ok(exit);
    }
    // Everything is set up by now, and the keys that only setup needs are named: a
    // rehearsal that is cut off takes nothing of that with it.
    let clock = SystemClock::default();
    let clock = session.clock.unwrap_or(&clock);
    writeln!(session.out, "\nThe rehearsal:")?;
    let out = &mut *session.out;
    options.tell(|progress| progress.rehearses());
    let mut tell = |text: &str| {
        options.tell(|progress| progress.says(text));
        let _ = show::wrapped(out, "- ", &format!("{text}."));
        let _ = out.flush();
    };
    let rehearsal = rehearsal::rehearse(kit, act, clock, true, &mut tell);
    options.tell(|progress| progress.has_rehearsed(&rehearsal));
    verify::told(session.out, &rehearsal)?;
    let rehearsed = match rehearsal.state {
        // The machine is set up either way.
        rehearsal::End::Deferred => Exit::Ok,
        end => exit_of(end.standing()),
    };
    // What cannot be told or went wrong counts for more than what has to be done.
    Ok(match (exit, rehearsed) {
        (Exit::Ok, rehearsed) => rehearsed,
        (exit, Exit::Ok) => exit,
        (Exit::Attention, Exit::Attention) => Exit::Attention,
        _ => Exit::Failed,
    })
}

fn apply(
    one: Option<(Verb, &Entry)>,
    options: &Options,
    kit: &Kit,
    act: &dyn Act,
    keys: &mut Keys,
    session: &mut Session<'_>,
    has_to_rehearse: &mut bool,
) -> io::Result<Exit> {
    let survey = match plan(one, options, kit, act.as_look(), keys, session)? {
        Ok(survey) => survey,
        Err(exit) => return Ok(exit),
    };
    let Ok(before) = &survey.record else {
        return Ok(Exit::Failed);
    };
    if options.plan.is_some() && options.plan != survey.digest {
        let why = match options.given {
            Some(_) => "the plan changed since you read it, or another run did some or all of it",
            None => {
                "this is not the plan that `--plan` names. The plan changed since, or a run did \
                 some or all of it. The plan as it is now is above, with its own digest"
            }
        };
        return attention(session, why);
    }
    let standing = survey.whole_standing();
    if !survey.has_work(kit) {
        *has_to_rehearse = survey.rehearses();
        let answers = verify::summary(kit, &survey.choices, act.as_look(), session.out)?;
        options.tell(|progress| {
            progress.is_applied(answers, &survey.by_hand);
            if survey.unread.is_some() {
                progress.is_unread(survey.notes.last().cloned());
            }
        });
        show::unconnected(session.out, kit, &survey.choices)?;
        return Ok(exit_of(standing));
    }
    if !options.yes && !session.person.is_there() {
        let why = "nobody is at a terminal to say yes to the plan. `--yes` says it";
        return attention(session, why);
    }
    if let Err(why) = read_keys(kit, &survey, act.as_look(), keys, session)? {
        return attention(session, &why);
    }
    if !options.has_answers() {
        for risk in survey.risks(kit) {
            writeln!(session.out)?;
            show::risk(session.out, risk)?;
            if !says_yes(session, "Do you accept this risk?")? {
                return attention(session, "the risk was not accepted");
            }
        }
        for step in survey.plan.steps.iter().filter(|it| needs_own_yes(it)) {
            writeln!(session.out)?;
            show::install(session.out, step)?;
            if !says_yes(session, "Do this on this machine?")? {
                let why = format!("there was no yes to {}", step.id);
                return attention(session, &why);
            }
        }
    }
    if !options.yes {
        // One that is there and gets new values has a yes of its own.
        for (_, change) in survey.plan.missing() {
            let Change::Listing(offer) = change else {
                continue;
            };
            if offer.was.is_some() {
                let question = format!(
                    "Replace the values of your listing on {}, machine {}?",
                    offer.title, offer.machine
                );
                writeln!(session.out)?;
                if !says_yes(session, &question)? {
                    return attention(session, "there was no yes to the change of the listing");
                }
            }
        }
        writeln!(session.out)?;
        if !says_yes(session, "Do what this plan says?")? {
            return attention(session, "there was no yes to the plan");
        }
    }

    // From here on the machine is changed.
    let _lock = match lock(act) {
        Ok(Some(lock)) => lock,
        Ok(None) => return attention(session, "another setup or uninstall is running"),
        Err(error) => return failed(session, &error.0),
    };
    let mut record = match Record::read(act.as_look()) {
        Ok(record) if record == *before => record,
        Ok(_) => {
            let why = "another run changed this machine meanwhile. Run this again to see the plan \
                       as it is now";
            return attention(session, why);
        }
        Err(error) => return failed(session, &error.to_string()),
    };
    // What a run left that was ended while an installer ran.
    work::end(act);
    let look = act.as_look();
    let at = At { look, keys };
    let steps = survey
        .task
        .steps_again(survey.is_part, kit, &survey.choices, at);
    let steps = as_planned(steps, &survey.plan);
    let listings = survey.listings(kit);
    let clock = SystemClock::default();
    let clock = session.clock.unwrap_or(&clock);
    writeln!(session.out)?;
    options.tell(|progress| progress.begins(kit, &survey.plan));
    let result = with_hands(act, clock, keys, kit, session.out, |hands| {
        let mut tell = |text: &str| {
            options.tell(|progress| progress.says(text));
            (hands.tell)(text);
        };
        let mut hands = Hands {
            tell: &mut tell,
            ..*hands
        };
        engine::apply(&steps, &survey.plan, &mut record, &listings, &mut hands)
    });
    if result.is_ok() {
        // The coordinator watches it again. If this is not written down, it is as well: what
        // the settings name comes first.
        let connected = connected(look).ok().flatten().unwrap_or_default();
        if record.forget_removed(|name| connected.contains(name)) {
            let _ = record.save(act);
        }
    }
    if record.is_empty() {
        // Nothing was kept, so the directory that the lock was in goes.
        let _ = record.save(act);
    }
    match result {
        Ok(()) if survey.is_part => {
            show::installed(session.out, &survey, &record)?;
            options.tell(|progress| progress.has_installed(&show::of_installed(&survey)));
            Ok(Exit::Attention)
        }
        Ok(()) => {
            *has_to_rehearse = survey.rehearses();
            show::done(session.out, &record)?;
            show::by_hand(session.out, &survey.by_hand)?;
            let answers = verify::summary(kit, &survey.choices, act.as_look(), session.out)?;
            options.tell(|progress| progress.is_applied(answers, &survey.by_hand));
            show::unconnected(session.out, kit, &survey.choices)?;
            // One that was started again was looked at. `list` goes on with any that runs.
            let is_started =
                |change: &Change| change.restarts() || matches!(change, Change::Service { .. });
            let is_started = survey.plan.missing().any(|(_, change)| is_started(change));
            let unread = match repair::seen(look, &record) {
                _ if is_started || matches!(one, Some((Verb::List, _))) => None,
                Ok(settings) => settings.and_then(|it| has_not_said(kit, look, it.goes_by)),
                Err(error) => {
                    let why = format!(
                        "whether the coordinator goes by {} cannot be told: {error}. `hostmux \
                         status` says how it is",
                        service::SETTINGS
                    );
                    Some((Standing::Failed, why))
                }
            };
            if let Some((_, why)) = &unread {
                show::wrapped(session.err, "hostmux: ", &format!("{why}."))?;
            }
            Ok(exit_of(
                standing.max(unread.map_or(Standing::Ready, |it| it.0)),
            ))
        }
        Err(stop) => {
            show::stop(session.err, &stop, &record, &survey.task.command())?;
            if let Stop::Changed(_) = stop {
                writeln!(session.out, "This is the plan as it is now:")?;
                let mut again = self::survey(
                    act.as_look(),
                    kit,
                    &survey.task,
                    survey.choices.clone(),
                    keys,
                    survey.is_from_file,
                );
                // The digest is made by now, and is the one of the next dry run.
                again.has_changed = record != *before;
                show::plan(session.out, kit, &again)?;
                if let Some(digest) = &again.digest {
                    writeln!(session.out, "The digest of this plan: {digest}")?;
                }
                if !again.has_changed {
                    return Ok(Exit::Attention);
                }
            }
            Ok(Exit::Failed)
        }
    }
}

/// Makes the record's directory if it is not there, and keeps others out.
fn lock(act: &dyn Act) -> Result<Option<Box<dyn Send>>, HostError> {
    if act.find(record::DIRECTORY)? == Found::Nothing {
        act.make_directory(record::DIRECTORY, 0o700, 0, 0)?;
    }
    act.lock(record::DIRECTORY)
}

/// The marketplaces, for a machine on which nobody has a GPU.
struct Shop<'a>(&'a Kit);

impl Market for Shop<'_> {
    fn list(&self, offer: &Offer, keys: &Keys, look: &dyn Look) -> Result<Vec<String>, NotMade> {
        // The coordinator sees new offers only at its next look. That goes for new
        // values too: they can open a listing that offered nothing, as one that ended.
        let may_send = || {
            nobody_else(&offer.marketplace, &|name| self.0.has_recipe(name), look).map_err(|why| {
                NotMade::Refused(format!(
                    "this could offer a GPU that someone has, so it was not sent. {}",
                    why.trim_end_matches('.')
                ))
            })
        };
        self.0.list(offer, At { look, keys }, &may_send)
    }

    fn installer(&self, marketplace: &str, look: &dyn Look) -> Result<Vec<u8>, String> {
        // It stops Docker, and with it every container of a renter.
        nobody_holds(&|name| self.0.has_recipe(name), look).map_err(|why| {
            format!(
                "this could end a renter's containers, so it was not run. {}",
                why.trim_end_matches('.')
            )
        })?;
        self.0.installer(marketplace)
    }
}

fn with_hands<T>(
    act: &dyn Act,
    clock: &dyn Clock,
    keys: &Keys,
    kit: &Kit,
    out: &mut dyn Write,
    does: impl FnOnce(&mut Hands<'_>) -> T,
) -> T {
    // An output that has gone away must not stop a run half-way.
    let mut tell = |text: &str| {
        let _ = writeln!(out, "- {text}");
        let _ = out.flush();
    };
    does(&mut Hands {
        act,
        clock,
        keys,
        market: &Shop(kit),
        comes_up: &|look, changes| kit.comes_up(look, changes),
        tell: &mut tell,
    })
}

/// The coordinator's holds, as it keeps them. One that was never started has none.
/// The error says what cannot be told and why, and how that stands: what was looked at and is
/// wrong needs the host, and what could not be looked at, nobody can tell.
fn book_of(look: &dyn Look) -> Result<Book, one::Refusal> {
    let settings = service::SETTINGS;
    let wrong = |what: &str, why: &str| (Standing::NeedsAttention, format!("{what}: {why}"));
    let unknown = |what: &str, why: &str| (Standing::Failed, format!("{what}: {why}"));
    let directory = match look.find(settings) {
        Ok(Found::Nothing) => service::STATE_DIRECTORY.to_owned(),
        Ok(Found::File(file)) => match serde_json::from_slice::<Value>(&file.bytes) {
            Ok(Value::Object(fields)) => match fields.get("state_directory") {
                None | Some(Value::Null) => service::STATE_DIRECTORY.to_owned(),
                Some(Value::String(path)) => path.trim_end_matches('/').to_owned(),
                Some(_) => return Err(wrong(settings, "`state_directory` is no path")),
            },
            _ => {
                let why = format!("it cannot be understood. {SETTINGS_ANEW}");
                return Err(wrong(settings, &why));
            }
        },
        Ok(_) => return Err(wrong(settings, "it is no plain file")),
        Err(error) => return Err(unknown(settings, &error.0)),
    };
    let what = "holds.json in the coordinator's directory";
    match look.find(&format!("{directory}/{}", book::FILE)) {
        // Setup writes the first one before it starts the coordinator.
        Ok(Found::Nothing) => match look.service(NAME) {
            Ok(service) if service.is_active || service.is_changing => Err(wrong(
                what,
                "the coordinator runs or is being started, and the file is not there. If nobody can \
                 have a GPU through it, stop it with `systemctl stop hostmux` and run this again",
            )),
            Ok(_) => match Record::read(look) {
                Ok(record) if record.service(NAME).is_some() => Err(wrong(
                    what,
                    "it is not there, although setup started the coordinator, so it was lost. \
                     `hostmux repair --lost-holds` shows what is still known",
                )),
                Ok(_) => Ok(Book::default()),
                Err(error) => Err(unknown(
                    what,
                    &format!("it is not there, and whether it was lost cannot be told: {error}"),
                )),
            },
            Err(error) => Err(unknown(what, &error.0)),
        },
        Ok(Found::File(file)) => book::read_book(&file.bytes).map_err(|why| wrong(what, &why)),
        Ok(_) => Err(wrong(what, "it is no plain file")),
        Err(error) => Err(unknown(what, &error.0)),
    }
}

/// Whether nobody has a GPU through the coordinator. The error says who has one,
/// or why that cannot be told. It ends with a full stop.
fn nobody_holds(is_known: &dyn Fn(&str) -> bool, look: &dyn Look) -> Result<(), String> {
    let book = book_of(look);
    let book =
        book.map_err(|(_, why)| format!("Whether someone has a GPU cannot be told: {why}."))?;
    let holds = book.holds.iter().map(|hold| {
        let gpus: Vec<&str> = hold.gpus.iter().map(|gpu| gpu.as_str()).collect();
        let since = hold.since;
        let (gpus, name) = (gpus.join(" and "), &hold.marketplace);
        match hold.kind {
            book::Kind::Rehearsal => {
                format!("a rehearsal of hostmux's has {gpus} since {since}")
            }
            // Its agent may be gone, or not be let in, or have ended without a word.
            book::Kind::Renter => format!(
                "{name} has {gpus} since {since}, which `hostmux release {}` ends once nobody is \
                 there",
                hold.id
            ),
            book::Kind::Standing if !is_known(name.as_str()) => format!(
                "{gpus} is kept for {name} since {since}, which `hostmux release {}` ends",
                hold.id
            ),
            book::Kind::Standing => format!(
                "{gpus} is kept for {name} since {since}, which `hostmux reserve {name} 0` ends"
            ),
        }
    });
    let holds: Vec<String> = holds.collect();
    let mut kinds = book.holds.iter().map(|hold| hold.kind);
    let way_out = match kinds.any(|kind| kind == book::Kind::Rehearsal) {
        true => format!(
            " If no rehearsal runs, one was cut off. {}. {}.",
            rehearsal::MEANWHILE,
            rehearsal::WAY_OUT
        ),
        false => String::new(),
    };
    match holds.is_empty() {
        true => Ok(()),
        false => Err(format!("A hold is live: {}.{way_out}", holds.join("; "))),
    }
}

/// The same for a listing on `marketplace`, which could offer what a renter of another one has. A
/// marketplace that does not ask is no holder, so the coordinator's last look says who rents there.
fn nobody_else(
    marketplace: &str,
    is_known: &dyn Fn(&str) -> bool,
    look: &dyn Look,
) -> Result<(), String> {
    nobody_holds(is_known, look)?;
    let book = book_of(look);
    let book =
        book.map_err(|(_, why)| format!("Whether someone has a GPU cannot be told: {why}."))?;
    let mut others = book.rentals.iter();
    match others.find(|it| it.marketplace.as_str() != marketplace) {
        None => Ok(()),
        Some(it) if it.unplaced => Err(format!(
            "Somebody rents a part of this machine on {} since {}, and it does not say which GPUs.",
            it.marketplace, it.since
        )),
        Some(it) => Err(format!(
            "A renter of {} has {} since {}.",
            it.marketplace,
            it.gpu.as_str(),
            it.since
        )),
    }
}

/// Whether no marketplace's agent that asks the coordinator before it takes a renter is here,
/// because it goes first, if setup prepared the machine for it. The error is for the host.
fn nobody_asks(kit: &Kit, look: &dyn Look, record: &Record) -> Result<(), String> {
    if let Some(why) = asking::before_an_uninstall(kit, look, record) {
        return Err(why);
    }
    // An agent that hostmux never had to do with is none of its business.
    let mut settings = match look.find(service::SETTINGS) {
        Ok(Found::File(file)) => service::entries(&file.bytes).unwrap_or_default(),
        _ => Vec::new(),
    };
    // The file can be gone, also since the last look.
    if let Some((last, _)) = record.last_text(service::SETTINGS) {
        settings.extend(service::entries(last.as_bytes()).unwrap_or_default());
    }
    for entry in &kit.marketplaces {
        let Some(recipe) = kit.recipe(&entry.name) else {
            continue;
        };
        // The step of one that hostmux watches is about the blocks there, which stay.
        if !remove::is_asking(&entry.name, recipe, look) {
            continue;
        }
        let own = remove::own_steps(&entry.name, recipe, look);
        let is_prepared = record.changes.iter().any(|row| own.contains(&row.step))
            || settings.iter().any(|it| it.name == entry.name);
        if !is_prepared {
            continue;
        }
        for step in recipe.steps_without() {
            match (step.probe)(look, record) {
                Probe::Satisfied | Probe::Needed(_) => {}
                Probe::Blocked(why) => return Err(format!("{why}. Then run this again")),
                Probe::Unknown(why) => {
                    return Err(format!(
                        "whether {}'s own agent is still here cannot be told: {why}",
                        entry.title
                    ));
                }
            }
        }
    }
    Ok(())
}

/// What a `remove`, or an `add` that was stopped, left behind, for whoever looks at the machine
/// later. `is_connected` says whether the settings name a marketplace.
fn half_done(
    kit: &Kit,
    look: &dyn Look,
    record: &Record,
    is_connected: &dyn Fn(&str) -> bool,
) -> Vec<String> {
    let unnamed = kit.marketplaces.iter();
    let unnamed = unnamed.filter(|entry| !is_connected(&entry.name));
    let said = unnamed.filter_map(|entry| {
        let (title, name) = (&entry.title, &entry.name);
        let left = record.left_on(name);
        if !has_key(kit, look, record, entry) {
            // Whoever deleted the key's file did not end the blocks with it.
            let add = match left {
                Left::Nowhere => return None,
                Left::At(_) => format!(
                    ", and `hostmux add {name}` connects {title} again, as the same machine there"
                ),
                Left::Unknown => String::new(),
            };
            return Some(format!(
                "{title} is not connected, and blocks of hostmux's may be left there. The key that \
                 ends them is not on this machine any more. `hostmux remove {name}` says what to \
                 look for{add}"
            ));
        }
        let changed = kit.recipe(name).and_then(|recipe| {
            let own = remove::own_steps(name, recipe, look);
            remove::changed_key(record, &own, look)
        });
        let what = format!(
            "{title} is not connected, and its key is still on this machine. Blocks of hostmux's may \
             be there too, which only that key can end"
        );
        Some(match changed {
            Some(path) => format!(
                "{what}. `hostmux remove {name}` ends them and leaves the key, because {path} is \
                 not as setup wrote it. Once it has said that {title} is removed, delete that file \
                 yourself, and run it once more if it says so"
            ),
            None if left == Left::Unknown => {
                format!("{what}. `hostmux remove {name}`, at a terminal, goes on with it")
            }
            // An `add` that was stopped after the key looks the same.
            None => format!(
                "{what}. `hostmux remove {name}` goes on with it, and `hostmux add {name}` connects \
                 {title}"
            ),
        })
    });
    said.collect()
}

/// What is still kept for a marketplace that is not connected, so that nobody can rent it.
fn kept_for_nobody(
    kit: &Kit,
    look: &dyn Look,
    is_connected: &dyn Fn(&str) -> bool,
    when: &str,
) -> Vec<String> {
    // Whoever needs to know that the holds cannot be read says so.
    let mut kept: BTreeMap<String, usize> = BTreeMap::new();
    for hold in book_of(look).unwrap_or_default().holds {
        let name = hold.marketplace.as_str();
        if hold.kind == book::Kind::Standing && !is_connected(name) {
            *kept.entry(name.to_owned()).or_default() += hold.gpus.len();
        }
    }
    let said = kept.into_iter().map(|(name, count)| {
        let title = kit.entry(&name).map_or(&name, |entry| &entry.title);
        format!(
            "{} kept for {title}, which is not connected{when}, so no marketplace gets a renter there. `hostmux reserve \
             {name} 0` ends that",
            match count {
                1 => "1 GPU is".to_owned(),
                count => format!("{count} GPUs are"),
            }
        )
    });
    said.collect()
}

/// Whether a key of this marketplace's that setup wrote is still there.
fn has_key(kit: &Kit, look: &dyn Look, record: &Record, entry: &Entry) -> bool {
    kit.recipe(&entry.name).is_some_and(|recipe| {
        let own = remove::own_steps(&entry.name, recipe, look);
        remove::has_key(record, &own, look)
    })
}

/// The names that the coordinator's settings have. `None` if there are none, or if they cannot
/// be understood.
///
/// # Errors
///
/// Fails if they cannot be read.
fn connected(look: &dyn Look) -> Result<Option<BTreeSet<String>>, HostError> {
    let Found::File(file) = look.find(service::SETTINGS)? else {
        return Ok(None);
    };
    let entries = service::entries(&file.bytes).ok();
    Ok(entries.map(|entries| entries.into_iter().map(|it| it.name).collect()))
}

/// `hostmux uninstall`: undoes every recorded change, and says what is left.
///
/// # Errors
///
/// Fails if the output cannot be written or the terminal cannot be read.
pub fn uninstall(args: &[&str], kit: &Kit, session: &mut Session<'_>) -> io::Result<Exit> {
    // It reads the coordinator's keys, to look for what is left on a marketplace.
    keep_out_of_dumps()?;
    let Some(options) = options(args, &["--yes", "--dry-run"]) else {
        return usage(session, "uninstall");
    };
    if options.dry_run {
        let look = session.hosts.look();
        return Ok(match plan_uninstall(&*look, kit, session)? {
            Ok(_) => {
                writeln!(session.out, "This was a dry run. Nothing was changed.")?;
                Exit::Ok
            }
            Err(exit) => exit,
        });
    }
    let act = match to_change(session)? {
        Ok(act) => act,
        Err(exit) => return Ok(exit),
    };
    let act = &*act;
    let (before, kept) = match plan_uninstall(act.as_look(), kit, session)? {
        Ok(planned) => planned,
        Err(Exit::Ok) => {
            sweep(act);
            return Ok(Exit::Ok);
        }
        Err(exit) => return Ok(exit),
    };
    if !options.yes {
        if !session.person.is_there() {
            let why = "nobody is at a terminal to say yes. `--yes` says it";
            return attention(session, why);
        }
        writeln!(session.out)?;
        if !says_yes(session, "Undo all of this?")? {
            return attention(session, "there was no yes");
        }
    }

    // From here on the machine is changed.
    let _lock = match act.lock(record::DIRECTORY) {
        Ok(Some(lock)) => lock,
        Ok(None) => return attention(session, "another setup or uninstall is running"),
        Err(error) => return failed(session, &error.0),
    };
    match work::still_runs(act.as_look()) {
        Ok(None) => work::end(act),
        Ok(Some(number)) => return attention(session, &work::says_it_runs(&number)),
        Err(error) => return failed(session, &error.0),
    }
    let mut record = match Record::read(act.as_look()) {
        Ok(record) if record == before => record,
        Ok(_) => return attention(session, "another run changed this machine meanwhile"),
        Err(error) => return failed(session, &error.to_string()),
    };
    writeln!(
        session.out,
        "Looking once more whether anybody needs hostmux. If the coordinator does not answer, that \
         takes up to {} seconds.",
        crate::local::client::READ_LIMIT.as_secs()
    )?;
    session.out.flush()?;
    if let Err(why) = nobody_holds(&|name| kit.has_recipe(name), act.as_look()) {
        return attention(session, why.trim_end_matches('.'));
    }
    if let Err(why) = nobody_asks(kit, act.as_look(), &record) {
        return attention(session, &why);
    }
    let clock = SystemClock::default();
    let clock = session.clock.unwrap_or(&clock);
    writeln!(session.out)?;
    let keys = Keys::new();
    // What was found stays known when the record has gone.
    let found = before.elsewhere.as_ref().map(told_again);
    let elsewhere = RefCell::new(found.unwrap_or_default());
    let look_elsewhere = |look: &dyn Look| {
        let found = match (leftovers(kit, look, &before, true), still_counts(&before)) {
            // The keys have gone, or Vast does not answer.
            (Err(_), Some(earlier)) => {
                elsewhere.replace(told_again(earlier));
                return earlier.clone();
            }
            (Ok(found) | Err(found), _) => found,
        };
        elsewhere.borrow_mut().clone_from(&found);
        let at = clock.now();
        Elsewhere { at, found }
    };
    let nobody = |look: &dyn Look| {
        nobody_holds(&|name| kit.has_recipe(name), look)?;
        nobody_asks(kit, look, &before).map_err(|why| format!("{why}."))
    };
    let result = with_hands(act, clock, &keys, kit, session.out, |hands| {
        engine::undo(&mut record, &nobody, &look_elsewhere, hands)
    });
    let elsewhere = elsewhere.into_inner();
    match result {
        Ok(left) => {
            // Of an upgrade that was stopped. It goes last: until then an uninstall that is
            // stopped can be gone on with.
            let mut stays = None;
            if record.changes.is_empty() && !kept.is_empty() {
                stays = engine::program::finish(act).err();
            }
            let mut traces = machine::traces(act.as_look());
            traces.extend(machine::remembered(act.as_look()));
            if let Some(error) = &stays {
                traces.push(format!(
                    "what an upgrade that was stopped had kept, {}: remove it. {error}",
                    kept.join(" and ")
                ));
            }
            let (left, traces) = named_once(act.as_look(), left, traces);
            show::left(session.out, &left, &traces, &before, &elsewhere)?;
            if record.changes.is_empty() {
                if stays.is_some() {
                    writeln!(
                        session.err,
                        "hostmux: not all of it could be removed. Run `hostmux uninstall` again."
                    )?;
                    return Ok(Exit::Attention);
                }
                writeln!(session.out, "hostmux is uninstalled.")?;
                if elsewhere.is_empty() {
                    let mut removed = before.removed.iter();
                    if watched_by_record(&before) || removed.any(|it| it.entry.is_some()) {
                        show::wrapped(session.out, "", NO_BLOCK_SEEN)?;
                    }
                    return Ok(Exit::Ok);
                }
                writeln!(
                    session.err,
                    "hostmux: something on a marketplace is left for you to look at. It is the \
                     first thing in the list above, and hostmux does not say it again."
                )?;
                return Ok(Exit::Attention);
            }
            writeln!(
                session.err,
                "hostmux: some changes could not be undone. They stay in {}. Run `hostmux \
                 uninstall` again once that is put right.",
                record::FILE
            )?;
            Ok(Exit::Attention)
        }
        Err(UninstallStop::InUse(why)) => {
            writeln!(session.err, "hostmux: {why}. Nothing else was undone.")?;
            Ok(Exit::Attention)
        }
        Err(UninstallStop::Failed { place, why }) => {
            writeln!(session.err, "hostmux: {place} could not be undone: {why}.")?;
            writeln!(
                session.err,
                "What is still there is in {}. Put this right and run `hostmux uninstall` again.",
                record::FILE
            )?;
            Ok(Exit::Failed)
        }
    }
}

/// The host's own file for alerts. Setup never writes it.
fn own_alerts() -> String {
    format!("{SETTINGS_DIRECTORY}/{}", service::alerts::FILE)
}

/// What an uninstall would leave of a change, for the host.
fn would_stay(place: &str, stays: &Stays) -> String {
    match stays {
        Stays::Because(why) => format!("{place} stays as it is now: {why}"),
        Stays::Untold(why) => {
            format!("{place}, if that can be done, which cannot be told: {why}")
        }
        Stays::With { sure, untold } if sure.is_empty() => format!(
            "{place}, unless this stays in it, which cannot be told: {}",
            some_of(untold.iter())
        ),
        Stays::With { sure, untold } => {
            let names = sure;
            let is_alerts =
                |name: &String| place == SETTINGS_DIRECTORY && name == service::alerts::FILE;
            let own = names.iter().any(is_alerts).then(|| {
                format!(
                    "{place} stays as long as your own {} is in it, which hostmux did not write \
                     and does not remove. Remove that file first if you do not need it",
                    own_alerts()
                )
            });
            let mut others = names.iter().filter(|name| !is_alerts(name)).peekable();
            let has_others = others.peek().is_some();
            let others = some_of(others);
            let mut text = match (own, has_others) {
                (Some(own), false) => own,
                (Some(own), true) => format!("{own}. This stays in it too: {others}"),
                (None, _) => format!("{place} stays, because this stays in it: {others}"),
            };
            if !untold.is_empty() {
                let untold = some_of(untold.iter());
                text.push_str(&format!(". This may stay in it too: {untold}"));
            }
            text
        }
    }
}

/// The first of these names, and how many more there are.
fn some_of<'a>(names: impl Iterator<Item = &'a String>) -> String {
    let names: Vec<String> = names.map(|name| printable(name)).collect();
    let shown = names[..names.len().min(SHOWN)].join(", ");
    match names.len().saturating_sub(SHOWN) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

/// How many names of what is in a directory are shown.
const SHOWN: usize = 5;

/// What is said of setup's directory if the host's own file for alerts keeps it, or if nobody can
/// tell whether it does.
fn own_alerts_inside(look: &dyn Look) -> Option<String> {
    let path = own_alerts();
    match look.entries(SETTINGS_DIRECTORY) {
        Ok(names) => {
            let mut names = names.iter();
            names.any(|name| name == service::alerts::FILE).then(|| {
                format!(
                    "your own {path} is in it, which hostmux did not write and does not remove. \
                     Remove it if you do not need it. If anything else is there, look what it is, \
                     which may be a key"
                )
            })
        }
        Err(error) => Some(format!(
            "{NOT_EMPTY}, and what cannot be told: {error}. It may be your own {path}, which \
             hostmux did not write and does not remove, or a key. Look what it is, and remove what \
             you do not need"
        )),
    }
}

/// Names each thing that is left once. What could not be undone is named with its reason, and with
/// how it is removed by hand unless the reason is that it is still needed.
fn named_once(
    look: &dyn Look,
    mut left: Vec<String>,
    mut traces: Vec<String>,
) -> (Vec<String>, Vec<String>) {
    let stays = format!("{SETTINGS_DIRECTORY}: {NOT_EMPTY}");
    if let Some(named) = left.iter_mut().find(|it| **it == stays) {
        if let Some(why) = own_alerts_inside(look) {
            *named = format!("{SETTINGS_DIRECTORY}: {why}");
            // Also that it could not be looked at, which this says.
            let of = [":", " "].map(|next| format!("{SETTINGS_DIRECTORY}{next}"));
            traces.retain(|trace| !of.iter().any(|of| trace.starts_with(of)));
        }
    }
    let the_group = format!("the group {NAME}");
    traces.retain(|trace| {
        let Some((place, how)) = trace.split_once(": ") else {
            return true;
        };
        // The user's reason speaks of the group that stays.
        let of = match place == the_group {
            true => format!("the user {NAME}: "),
            false => format!("{place}: "),
        };
        let Some(named) = left.iter_mut().find(|it| it.starts_with(&of)) else {
            return true;
        };
        // Why Docker's entry stays says what has to be done first.
        if place != the_group && !place.starts_with("the runtime ") {
            named.push_str(". By hand: ");
            named.push_str(how);
        }
        false
    });
    (left, traces)
}

/// A look that found no block can have been one that was shown none.
const NO_BLOCK_SEEN: &str = "No block of hostmux's was seen on a marketplace. A key that may not \
                             list your instances (instance_read on Vast) would have shown none.";

/// Removes the directory of a record that was never written, or that went before
/// it. It is no error if it stays: nothing is in it.
fn sweep(act: &dyn Act) {
    if act.find(record::DIRECTORY) != Ok(Found::Nothing) {
        if let Ok(Some(_lock)) = act.lock(record::DIRECTORY) {
            if Record::read(act.as_look()).is_ok_and(|record| record.is_empty()) {
                let _ = Record::default().save(act);
            }
        }
    }
}

/// What has to go before an uninstall, as the error. Otherwise whether somebody started the service
/// that setup did not start.
fn goes_first(look: &dyn Look, kit: &Kit, record: &Record) -> Result<bool, one::Refusal> {
    let attention = |why: &str| (Standing::NeedsAttention, why.to_owned());
    let failed = |error: HostError| (Standing::Failed, error.0);
    nobody_holds(&|name| kit.has_recipe(name), look)
        .map_err(|why| attention(why.trim_end_matches('.')))?;
    nobody_asks(kit, look, record).map_err(|why| attention(&why))?;
    let mut services = record.changes.iter().map(|row| &row.change);
    let starts_it = services.any(|it| matches!(it, Change::Service { name, .. } if name == NAME));
    let service = look.service(NAME).map_err(failed)?;
    // Without the service's file, systemd refuses to disable it.
    if service.is_active && !starts_it && !record.has_unit() {
        return Err(attention(
            "the service hostmux runs, and setup did not start it. Stop it first, with \
             `systemctl stop hostmux`",
        ));
    }
    match engine::keeps_its_service(look, record).map_err(failed)? {
        Some(why) => Err(attention(&why)),
        None => Ok(!starts_it && record.has_unit() && (service.is_active || service.is_changing)),
    }
}

/// Whether an uninstall has something to undo, and nothing goes before it.
fn can_be_uninstalled(look: &dyn Look, kit: &Kit) -> bool {
    Record::read(look).is_ok_and(|it| !it.is_empty() && goes_first(look, kit, &it).is_ok())
        && look.is_locked(record::DIRECTORY) == Ok(false)
}

/// Shows what an uninstall would undo. What comes back can be undone: the record, and what an
/// upgrade that was stopped had kept.
fn plan_uninstall(
    look: &dyn Look,
    kit: &Kit,
    session: &mut Session<'_>,
) -> io::Result<Result<(Record, Vec<&'static str>), Exit>> {
    let record = match Record::read(look) {
        Ok(record) => record,
        Err(error @ RecordError::Unknown(_)) => {
            return Ok(Err(failed(session, &error.to_string())?));
        }
        Err(error @ RecordError::Unusable(_)) => {
            writeln!(session.err, "hostmux: {error}.")?;
            return Ok(Err(Exit::Attention));
        }
    };
    let kept = match engine::program::left(look) {
        Ok(kept) => kept,
        Err(error) => {
            let why = format!("whether an upgrade was stopped on its way cannot be told: {error}");
            return failed(session, &why).map(Err);
        }
    };
    let of_an_upgrade = format!(
        "{}, which an upgrade that was stopped had kept",
        kept.join(" and ")
    );
    if record.is_empty() {
        let traces = machine::traces(look);
        let own = |trace: &String| trace.starts_with(service::STATE_DIRECTORY);
        if traces.iter().all(own) && !kept.is_empty() {
            writeln!(session.out, "This is undone, in this order:")?;
            show::wrapped(session.out, "  - ", &of_an_upgrade)?;
            return Ok(Ok((record, kept)));
        }
        if traces.iter().all(own) {
            writeln!(session.out, "There is nothing to undo.")?;
            let remembered = machine::remembered(look).into_iter();
            let traces: Vec<String> = traces.into_iter().chain(remembered).collect();
            show::left(session.out, &[], &traces, &record, &[])?;
            return Ok(Err(Exit::Ok));
        }
        writeln!(
            session.out,
            "There is no record of what setup changed, at {}. hostmux does not guess what was there \
             before it. This is on the machine:",
            record::FILE
        )?;
        for trace in &traces {
            show::wrapped(session.out, "  ", trace)?;
        }
        return Ok(Err(attention(session, "there is no record to undo")?));
    }
    let is_started_again = match goes_first(look, kit, &record) {
        Ok(is_started_again) => is_started_again,
        Err((Standing::Failed, why)) => return Ok(Err(failed(session, &why)?)),
        Err((_, why)) => return Ok(Err(attention(session, &why)?)),
    };
    writeln!(session.out, "This is undone, in this order:")?;
    if is_started_again {
        let text = "the service hostmux, which somebody started again";
        show::wrapped(session.out, "  - ", text)?;
    }
    // The host is told of the listings that are there below.
    // The coordinator's own records stay, which its end says.
    let is_known = |row: &&record::Row| {
        row.is_listing() && row.state == record::State::Done || row.change == Change::Holds
    };
    let stays = engine::stays(look, &record);
    let rows = record.changes.iter().enumerate().rev();
    for (at, row) in rows.filter(|(_, row)| !is_known(row)) {
        let place = row.change.place();
        if let Some(stays) = stays.get(&at) {
            show::wrapped(session.out, "  - ", &would_stay(&place, stays))?;
            continue;
        }
        match &row.cannot_be_undone {
            None => show::wrapped(session.out, "  - ", &place)?,
            Some(why) if row.is_listing() => {
                let text = format!("{place} may be there, and stays if it is. {why}");
                show::wrapped(session.out, "  - ", &text)?;
            }
            Some(why) => {
                let text = format!("{place} stays: it cannot be undone. {why}");
                show::wrapped(session.out, "  - ", &text)?;
            }
        }
    }
    if !kept.is_empty() {
        show::wrapped(session.out, "  - ", &of_an_upgrade)?;
    }
    let is_untold = |stays: &Stays| matches!(stays, Stays::Untold(_));
    if !stays.values().all(is_untold) {
        let text = "If something of this stays, this command says so again and exits with 4.";
        show::wrapped(session.out, "", text)?;
    }
    if stays.values().any(is_untold) {
        let text = "If something still cannot be told when its turn comes, this command stops there \
                    and exits with 1. That and what comes after it in this list are then as they \
                    were.";
        show::wrapped(session.out, "", text)?;
    }
    for listing in &record.listings {
        show::listing(session.out, listing, &record)?;
    }
    let looked = leftovers(kit, look, &record, false);
    let is_known = looked.is_ok();
    let is_there = match (looked, still_counts(&record)) {
        (Err(_), Some(earlier)) => told_again(earlier),
        (Ok(found) | Err(found), _) => found,
    };
    for text in &is_there {
        show::wrapped(session.out, "  - ", text)?;
    }
    if !is_there.is_empty() {
        let text = "If the last look at the marketplaces, once the service has stopped, still says \
                    so, this command exits with 4.";
        show::wrapped(session.out, "", text)?;
    }
    // Without its settings it does not start again, and nothing says how long it runs.
    let goes_on = look.service(NAME).is_ok_and(|service| service.is_active)
        && matches!(look.find(service::SETTINGS), Ok(Found::File(_)));
    if is_known && goes_on && !is_there.is_empty() {
        let text = "The coordinator removes its blocks by itself once nobody needs them, as long as \
                    it runs. Wait for that and run this again, or go on and do it yourself.";
        show::wrapped(session.out, "", text)?;
    }
    // An earlier setup may have been cut off before it said so.
    say_what_to_revoke(kit, &Keys::new(), &record, false, session)?;
    Ok(Ok((record, kept)))
}

/// What an earlier run found, if it still says how it is now. That something is there does. That
/// nothing is does so only once that run has taken the settings or the keys away, which it does
/// right after its look: until then somebody can have started the coordinator again.
fn still_counts(record: &Record) -> Option<&Elsewhere> {
    let mut rows = record.changes.iter();
    let can_have_run = record.last_text(service::SETTINGS).is_some()
        && rows.any(|row| matches!(row.change, Change::Key { .. }));
    let earlier = record.elsewhere.as_ref();
    earlier.filter(|it| !it.found.is_empty() || !can_have_run)
}

/// What an earlier run found, with when.
fn told_again(earlier: &Elsewhere) -> Vec<String> {
    let found = earlier.found.iter();
    found
        .map(|text| format!("Found at {} by an earlier run: {text}", earlier.at))
        .collect()
}

/// Whether the coordinator had a marketplace to watch, by the settings that setup
/// wrote.
fn watched_by_record(record: &Record) -> bool {
    let text = record.last_text(service::SETTINGS);
    let entries = text.and_then(|(text, _)| service::entries(text.as_bytes()).ok());
    entries.is_some_and(|entries| entries.iter().any(|it| it.is_watched))
}

/// The marketplaces that the settings do not name and on which blocks may be left: their key
/// is still there, or somebody deleted it before the blocks were seen to have gone. The error
/// is for the host: what the coordinator was told of the marketplace is not known any more.
fn half_removed(
    kit: &Kit,
    look: &dyn Look,
    record: &Record,
    entries: &[service::Named],
) -> Vec<Result<service::Named, String>> {
    let unnamed = kit.marketplaces.iter();
    let unnamed = unnamed.filter(|entry| entries.iter().all(|it| it.name != entry.name));
    let half = unnamed.filter_map(|entry| {
        let recipe = kit.recipe(&entry.name)?;
        // Whoever deleted the key's file did not end the blocks with it.
        let is_left = record.left_on(&entry.name) != Left::Nowhere;
        if !is_left && !has_key(kit, look, record, entry) {
            return None;
        }
        let (is_watched, setting) = match remove::entry_before(record, &entry.name, recipe, look) {
            Some(Setting::Watched(setting)) => (true, setting),
            Some(Setting::Cooperating(setting)) => (false, setting),
            None => return Some(Err(remove::cannot_ask(&entry.title, recipe))),
        };
        Some(Ok(service::Named {
            name: entry.name.clone(),
            is_watched,
            entry: setting,
        }))
    });
    half.collect()
}

/// What hostmux leaves on the marketplaces that its settings name. It is read with
/// the keys that are there, so it has to be asked before they go. An error is for the
/// host too, and says that not all of it can be told.
fn leftovers(
    kit: &Kit,
    look: &dyn Look,
    record: &Record,
    is_after: bool,
) -> Result<Vec<String>, Vec<String>> {
    // Settings that are gone although setup finished them may have said something else
    // by then than what it wrote. An uninstall that looked with them removed them.
    let mut lost = None;
    let settings = match look.find(service::SETTINGS) {
        Ok(Found::Nothing) => match record.last_text(service::SETTINGS) {
            None if record.elsewhere.is_some() => return Err(Vec::new()),
            None => return Ok(Vec::new()),
            Some((text, state)) => {
                let why = format!(
                    "Whether hostmux leaves anything on a marketplace cannot be told for sure, \
                     because {} is gone, although setup wrote it. What setup had written there was \
                     looked at instead",
                    service::SETTINGS
                );
                let earlier = record.elsewhere.as_ref();
                let is_ours = earlier.is_some_and(|it| !it.found.contains(&why));
                let is_done = state == record::State::Done;
                lost = (is_done && !is_ours && watched_by_record(record)).then_some(why);
                service::entries(text.as_bytes())
            }
        },
        Ok(Found::File(file)) => service::entries(&file.bytes),
        Ok(_) => Err("they are no plain file".to_owned()),
        Err(error) => Err(error.0),
    };
    let mut is_known = true;
    let mut found = Vec::new();
    let entries = match settings {
        Ok(mut entries) => {
            // Settings that were edited can leave out what setup had connected. The
            // blocks there did not go with it. The coordinator can have read what a run that
            // was cut off had only begun to write.
            let machine = |it: &service::Named| it.entry.get("machine").cloned();
            let settled = record.settled_text(service::SETTINGS);
            let last = record.last_text(service::SETTINGS).map(|(text, _)| text);
            let written = settled.into_iter().chain(last);
            let written = written.map(|text| service::entries(text.as_bytes()));
            let noted = record.removed.iter().filter_map(|it| {
                let Left::At(entry) = record.left_on(&it.marketplace) else {
                    return None;
                };
                Some(service::Named {
                    name: it.marketplace.clone(),
                    is_watched: true,
                    entry,
                })
            });
            for it in written.flat_map(Result::unwrap_or_default).chain(noted) {
                let mut now = entries.iter();
                if !now.any(|now| now.name == it.name && machine(now) == machine(&it)) {
                    entries.push(it);
                }
            }
            for half in half_removed(kit, look, record, &entries) {
                match half {
                    Ok(entry) => entries.push(entry),
                    Err(why) => {
                        is_known = false;
                        found.push(why);
                    }
                }
            }
            entries
        }
        Err(why) => {
            return Err(vec![format!(
                "Whether hostmux leaves anything on a marketplace cannot be told, because {} \
                 cannot be used: {why}",
                service::SETTINGS
            )]);
        }
    };
    for it in entries.iter().filter(|it| it.is_watched) {
        let left = match kit.recipe(&it.name) {
            Some(recipe) => recipe.leftover(&it.entry, look, is_after),
            None => Err(format!(
                "This build cannot ask {} whether blocks that hostmux made are still there. Look there \
             for instances of yours whose label begins with hostmux-, or for a server that is hidden",
                kit.entry(&it.name)
                    .map_or(it.name.as_str(), |entry| &entry.title)
            )),
        };
        match left {
            Ok(left) => found.extend(left),
            Err(why) => {
                is_known = false;
                found.push(why);
            }
        }
    }
    found.extend(lost);
    match is_known {
        true => Ok(found),
        false => Err(found),
    }
}
