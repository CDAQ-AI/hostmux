//! Setup for the web page: the same questions, the same plan and the same run as at a terminal.
//!
//! The page is a way to answer. What is typed into it is kept in this process's memory, as an
//! answers file and its keys would be read, and `setup` itself makes the plan and does it. Nothing
//! here changes a machine but through [`super::change_machine`].

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::person::Person;
use super::rehearsal::{self, Rehearsal};
use super::{
    Options, REHEARSAL, Survey, Task, answers, book_of, can_install, change_machine, is_installed,
    key_of, needs_own_yes, preselected, show, survey, verify,
};
use crate::cli::{Exit, Session};
use crate::clock::Clock;
use crate::engine::change::{Change, Keys};
use crate::engine::host::{Act, Found, Look};
use crate::engine::record::{self, Record, RecordError};
use crate::engine::{Phase, Plan, Probe};
use crate::names::MachineKind;
use crate::recipe::list::{Entry, Kind, Risk, State};
use crate::recipe::{
    Advanced, Answer, At, ByHand, Choice, Choices, Existing, Kit, ListingChoice, Priority, Recipe,
    Standing,
};
use crate::secret::Secret;
use crate::setup::Hosts;

/// What a run is given by the page, in place of an answers file and of the keys that it names.
#[derive(Clone, Debug, Default)]
pub(super) struct Given {
    pub(super) choices: Choices,
    pub(super) keys: Keys,
    pub(super) progress: Arc<Progress>,
}

/// What was typed into a form, by the name of the field.
pub type Form = BTreeMap<String, String>;

/// Something in a form that cannot be taken. It never repeats what was typed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wrong {
    /// The field.
    pub field: String,
    /// What it has to be, or what is wrong.
    pub says: String,
}

fn wrong(field: impl Into<String>, says: impl Into<String>) -> Wrong {
    Wrong {
        field: field.into(),
        says: says.into(),
    }
}

/// The screens, in their order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Screen {
    /// What is on the machine.
    Found,
    /// Which marketplaces.
    Marketplaces,
    /// Their keys.
    Keys,
    /// The listings and the price.
    Price,
    /// Who makes way for whom.
    Priority,
    /// What is asked once: the rehearsal, and the look for newer versions.
    Last,
    /// The whole plan.
    Review,
}

/// Every screen, in its order.
const SCREENS: [Screen; 7] = [
    Screen::Found,
    Screen::Marketplaces,
    Screen::Keys,
    Screen::Price,
    Screen::Priority,
    Screen::Last,
    Screen::Review,
];

/// What is in the way, for the host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trouble {
    /// The step that says so. Empty if none does.
    pub step: String,
    /// Why, and what to do.
    pub why: String,
    /// It was looked at and is in the way. If not, nobody can tell.
    pub is_known: bool,
}

impl Trouble {
    /// The same as sentences.
    #[must_use]
    pub fn in_words(&self) -> String {
        let why = self.why.trim_end_matches('.');
        match self.is_known {
            true => format!("{why}."),
            false => format!("This cannot be told: {why}."),
        }
    }
}

/// What is on the machine.
#[derive(Clone, Debug)]
pub struct OnMachine {
    /// Setup can go on.
    pub is_ready: bool,
    /// The models with how many of each, or why they cannot be read.
    pub gpus: Result<Vec<(String, usize)>, String>,
    /// How many GPUs there are if nobody can say which, because their driver is missing.
    pub on_the_bus: Option<usize>,
    /// What setup would install first, because it is missing.
    pub lacks: Vec<String>,
    /// How many GPUs something runs on now, or why that cannot be told.
    pub in_use: Result<usize, String>,
    /// The marketplaces whose software is here.
    pub installed: Vec<String>,
    /// Free disk in GB, or why it cannot be told.
    pub free_gb: Result<u64, String>,
    /// What is in the way.
    pub troubles: Vec<Trouble>,
    /// An earlier run was stopped before its end.
    pub goes_on: bool,
    /// Setup has changed this machine before.
    pub is_set_up: bool,
    /// Setup has installed something that was missing.
    pub has_installed: bool,
    /// Another setup is running, with how many changes it has written down so far.
    pub other_run: Option<usize>,
    /// Without root, not everything can be read, and nothing can be changed.
    pub is_root: bool,
}

/// One marketplace of the list.
#[derive(Clone, Debug)]
pub struct Row {
    /// Its short name.
    pub name: String,
    /// The name that people know.
    pub title: String,
    /// Said beside it.
    pub label: Option<String>,
    /// Its software is on the machine.
    pub is_installed: bool,
    /// It never shares a machine, so it is not one that comes later.
    pub never_shares: bool,
    /// It can be ticked.
    pub can_be_chosen: bool,
    /// It is ticked.
    pub is_chosen: bool,
    /// Why it cannot be chosen, or what its recipe wants said beside it.
    pub says: Option<String>,
    /// What sharing can cost there.
    pub risks: Vec<Risk>,
}

/// A key that a marketplace needs.
#[derive(Clone, Debug)]
pub struct KeyField {
    /// The name of its field.
    pub field: String,
    /// What it is.
    pub says: String,
    /// It is at hand. What it is, is never told.
    pub is_given: bool,
}

/// What one marketplace needs before it can be asked anything.
#[derive(Clone, Debug)]
pub struct KeysOf {
    /// The name that people know.
    pub title: String,
    /// Its number or ID for this machine, if it is asked for.
    pub machine: Option<ValueField>,
    /// The ports for its own installer, if it is asked for them.
    pub ports: Option<ValueField>,
    /// Its keys.
    pub keys: Vec<KeyField>,
    /// The marketplace was asked with them, and this is in the way.
    pub problem: Option<String>,
}

/// One value of a listing.
#[derive(Clone, Debug)]
pub struct ValueField {
    /// The name of its field.
    pub field: String,
    /// What it is called.
    pub name: String,
    /// What the host is told about it.
    pub says: String,
    /// What was given.
    pub value: String,
    /// It is a date.
    pub is_date: bool,
    /// It is dollars.
    pub is_price: bool,
}

/// What a host can say about a listing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Offered {
    /// The answer.
    pub choice: ListingChoice,
    /// The word for it, as in the answers file.
    pub word: &'static str,
}

/// The listing on one marketplace.
#[derive(Clone, Debug)]
pub struct ListingOf {
    /// The name that people know.
    pub title: String,
    /// The name of the field with the answer.
    pub field: String,
    /// The listing that is there. `None` if there is none or it cannot be told.
    pub there: Option<String>,
    /// Whether it is known that there is one or none.
    pub is_known: bool,
    /// What can be answered.
    pub offered: Vec<Offered>,
    /// What was answered, or the usual answer.
    pub answer: Option<ListingChoice>,
    /// This build makes the listing. Otherwise it shows what to enter.
    pub can_list: bool,
    /// What the host commits to.
    pub commitments: Vec<ValueField>,
    /// The values that have a usual one.
    pub advanced: Vec<ValueField>,
}

/// The listings and the prices.
#[derive(Clone, Debug)]
pub struct Prices {
    /// One for each chosen marketplace.
    pub listings: Vec<ListingOf>,
    /// One for each model of GPU.
    pub prices: Vec<ValueField>,
}

/// The questions that are asked once. `None` is for one that is not asked here.
#[derive(Clone, Debug)]
pub struct LastQuestions {
    /// Whether to show at the end that sharing works, with the whole question.
    pub rehearse: Option<(bool, String)>,
    /// Whether `status` may look for a newer version.
    pub look_for_newer: Option<bool>,
}

/// One change of a step, and the values of the listing that it makes.
#[derive(Clone, Debug)]
pub struct ShownChange {
    /// What it does.
    pub says: String,
    /// The values.
    pub values: Vec<String>,
}

/// One step of the plan.
#[derive(Clone, Debug)]
pub struct ShownStep {
    /// What it does.
    pub says: String,
    /// Its changes.
    pub changes: Vec<ShownChange>,
    /// Why it cannot be undone, if it cannot.
    pub cannot_be_undone: Option<String>,
    /// The risks it carries, by id.
    pub risks: Vec<String>,
}

/// A listing that is there and gets new values, which the host says yes to by itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Replaced {
    /// The marketplace's short name.
    pub name: String,
    /// The question.
    pub says: String,
}

/// A step that installs software, which hostmux cannot undo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installs {
    /// The step's name.
    pub step: String,
    /// What it does, all of it: the yes is given beside this.
    pub says: String,
    /// Why hostmux cannot take it back, and who can.
    pub cannot_be_undone: Option<String>,
}

/// The whole plan.
#[derive(Clone, Debug)]
pub struct Review {
    /// It can be done.
    pub is_ready: bool,
    /// What is in the way.
    pub troubles: Vec<Trouble>,
    /// A listing is in the way, which another answer can put right.
    pub is_at_listing: bool,
    /// Why there is no plan, if the record of an earlier run cannot be used.
    pub problem: Option<String>,
    /// An earlier run was stopped, and this one goes on from there.
    pub goes_on: bool,
    /// The steps with something to do, under the title of their marketplace.
    pub groups: Vec<(String, Vec<ShownStep>)>,
    /// How many other steps are done already.
    pub done: usize,
    /// Said if there is nothing to do.
    pub nothing: &'static str,
    /// What is left as it is, and what else the host has to know.
    pub notes: Vec<String>,
    /// The values that the host enters by hand.
    pub by_hand: Vec<ByHand>,
    /// Each risk, which the host accepts by itself.
    pub risks: Vec<Risk>,
    /// Each listing that gets new values.
    pub replaced: Vec<Replaced>,
    /// Each step that installs software, which the host says yes to by itself.
    pub installs: Vec<Installs>,
    /// Something is to be done, which takes a typed yes.
    pub has_work: bool,
    /// The digest of all of this. Only the plan that has it is done.
    pub digest: String,
    /// Why this process cannot change the machine, if it cannot.
    pub cannot_change: Option<&'static str>,
}

/// A line of the short plan beside the questions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RailLine {
    /// The step, or what it waits for.
    pub says: String,
    /// It waits for the host.
    pub waits: bool,
}

/// How far one step of a run is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    /// It is done.
    Done,
    /// It is being done.
    Now,
    /// Its turn has not come.
    Waits,
    /// The run stopped in it.
    Stopped,
}

/// How a run ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    /// All of the plan is done, and nothing is left for the host.
    Done,
    /// What was missing is installed, and setup has to be run again for the rest.
    Installed,
    /// All of the plan is done, and something needs the host or cannot be told.
    DoneAndMore,
    /// It stopped on its way.
    Stopped,
    /// It stopped before it changed anything.
    NotBegun,
}

/// How a rehearsal ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shown {
    /// Sharing works.
    Passed,
    /// None could be made now.
    Deferred,
    /// Sharing does not work.
    Failed,
    /// It cannot be told.
    Unclear,
}

/// The end of a run.
#[derive(Clone, Debug)]
pub struct End {
    /// How.
    pub how: Ended,
    /// What the host does next, if only a part of setup was done.
    pub next: Option<String>,
    /// It is for a marketplace, and not for hostmux alone.
    pub is_connected: bool,
    /// It stopped at a listing, whose values the host can change.
    pub is_at_listing: bool,
    /// What the command line says of a failure, or of what needs the host.
    pub trouble: Vec<String>,
    /// Whether a renter can rent the machine on each marketplace.
    pub answers: Vec<Answer>,
    /// The rehearsal, if there was one.
    pub rehearsal: Option<(Shown, Vec<String>)>,
    /// The values that the host enters by hand.
    pub by_hand: Vec<ByHand>,
    /// The keys that the host can revoke now.
    pub to_revoke: Vec<String>,
    /// What is on the machine now, and what was left as it is.
    pub notes: Vec<String>,
}

/// A run, as it is now.
#[derive(Clone, Debug)]
pub struct RunShown {
    /// Its steps: the marketplace, what it does and how far it is.
    pub steps: Vec<(String, String, How)>,
    /// The steps are over, and the rehearsal is on.
    pub is_rehearsing: bool,
    /// What was said since the last step began.
    pub notes: Vec<String>,
    /// Its end, if it has one.
    pub end: Option<End>,
}

/// How far a run is. It belongs to this process and to no page: whoever opens one sees it.
#[derive(Debug, Default)]
pub(super) struct Progress(Mutex<Seen>);

#[derive(Debug, Default)]
struct Seen {
    steps: Vec<(String, String)>,
    /// Which of them make a listing.
    listings: BTreeSet<usize>,
    /// How many of them were begun.
    begun: usize,
    has_begun: bool,
    is_applied: bool,
    is_rehearsing: bool,
    notes: Vec<String>,
    answers: Vec<Answer>,
    by_hand: Vec<ByHand>,
    to_revoke: Vec<String>,
    /// What the coordinator has not said, if nothing was missing.
    unread: Option<String>,
    /// Why the plan could not be done any more after the yes, and what comes next.
    in_the_way: Vec<String>,
    /// What the host does next, if only a part of setup was done.
    next: Option<String>,
    rehearsal: Option<(Shown, Vec<String>)>,
    end: Option<End>,
}

fn locked<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Progress {
    /// The machine is changed from here on.
    pub(super) fn begins(&self, kit: &Kit, plan: &Plan) {
        let mut seen = locked(&self.0);
        let missing = plan.steps.iter();
        let missing = missing.filter(|step| matches!(step.probe, Probe::Needed(_)));
        let missing: Vec<_> = missing.collect();
        let listings = missing.iter().enumerate();
        let listings = listings.filter(|(_, step)| step.phase == Phase::List);
        seen.listings = listings.map(|(at, _)| at).collect();
        seen.steps = missing
            .iter()
            .map(|step| (of(kit, step.marketplace.as_deref()), step.says.clone()))
            .collect();
        seen.has_begun = true;
    }

    /// What the engine tells: the sentence of a step as it begins, or a word on the way.
    pub(super) fn says(&self, text: &str) {
        let mut seen = locked(&self.0);
        let next = seen.steps.get(seen.begun).map(|(_, says)| says.as_str());
        if next == Some(text) && !seen.is_rehearsing {
            seen.begun += 1;
            seen.notes.clear();
        } else {
            seen.notes.push(text.to_owned());
        }
    }

    /// Every step is done.
    pub(super) fn is_applied(&self, answers: Vec<Answer>, by_hand: &[ByHand]) {
        let mut seen = locked(&self.0);
        seen.is_applied = true;
        seen.answers = answers;
        seen.by_hand = by_hand.to_vec();
    }

    /// Every step of the part that installs is done, and the host goes on with this.
    pub(super) fn has_installed(&self, next: &str) {
        let mut seen = locked(&self.0);
        seen.is_applied = true;
        seen.next = Some(next.to_owned());
    }

    /// The coordinator has not said that it goes by the settings. At a terminal that is under the
    /// plan, which is not on the page any more once a run has ended.
    pub(super) fn is_unread(&self, why: Option<String>) {
        locked(&self.0).unread = why;
    }

    /// The plan that the host said yes to cannot be done any more. At a terminal that is in the
    /// plan, which is not on the page any more once a run has ended.
    pub(super) fn cannot_be_done(&self, survey: &Survey) {
        let troubles = troubles(survey);
        let next = match troubles.iter().any(|it| it.is_known) {
            true => "Put this right. Then look at the plan as it is now, and say yes to that one.",
            false => {
                "Look at the plan as it is now, and say yes to that one if nothing is in its way."
            }
        };
        let whys = troubles.iter().map(Trouble::in_words);
        locked(&self.0).in_the_way = whys.chain([next.to_owned()]).collect();
    }

    pub(super) fn names_keys(&self, to_revoke: Vec<String>) {
        locked(&self.0).to_revoke = to_revoke;
    }

    pub(super) fn rehearses(&self) {
        let mut seen = locked(&self.0);
        seen.is_rehearsing = true;
        seen.notes.clear();
    }

    pub(super) fn has_rehearsed(&self, rehearsal: &Rehearsal) {
        let how = match rehearsal.state {
            rehearsal::End::Passed => Shown::Passed,
            rehearsal::End::Deferred => Shown::Deferred,
            rehearsal::End::Failed => Shown::Failed,
            rehearsal::End::Unclear => Shown::Unclear,
        };
        locked(&self.0).rehearsal = Some((how, verify::of_rehearsal(rehearsal)));
    }

    /// Whether every step is done. What was typed is forgotten then.
    pub(super) fn has_applied(&self) -> bool {
        locked(&self.0).is_applied
    }

    fn ends(&self, exit: Exit, is_connected: bool, mut trouble: Vec<String>, notes: Vec<String>) {
        let mut seen = locked(&self.0);
        let how = match (seen.is_applied, seen.has_begun, exit) {
            (true, ..) if seen.next.is_some() => Ended::Installed,
            (true, _, Exit::Ok) => Ended::Done,
            (true, _, _) => Ended::DoneAndMore,
            (false, true, _) => Ended::Stopped,
            (false, false, _) => Ended::NotBegun,
        };
        let last = seen.begun.checked_sub(1);
        trouble.append(&mut seen.in_the_way);
        trouble.extend(seen.unread.take().map(|why| format!("{why}.")));
        let is_at_listing = last.is_some_and(|last| seen.listings.contains(&last));
        seen.end = Some(End {
            how,
            next: seen.next.take(),
            is_connected,
            is_at_listing: is_at_listing && how == Ended::Stopped,
            trouble,
            answers: std::mem::take(&mut seen.answers),
            rehearsal: seen.rehearsal.take(),
            by_hand: std::mem::take(&mut seen.by_hand),
            to_revoke: std::mem::take(&mut seen.to_revoke),
            notes,
        });
    }

    fn shown(&self) -> RunShown {
        let seen = locked(&self.0);
        let steps = seen.steps.iter().enumerate();
        let steps = steps.map(|(at, (whose, says))| {
            let how = match (at + 1).cmp(&seen.begun) {
                _ if seen.is_applied => How::Done,
                std::cmp::Ordering::Less => How::Done,
                std::cmp::Ordering::Equal if seen.end.is_some() => How::Stopped,
                std::cmp::Ordering::Equal => How::Now,
                std::cmp::Ordering::Greater => How::Waits,
            };
            (whose.clone(), says.clone(), how)
        });
        RunShown {
            steps: steps.collect(),
            is_rehearsing: seen.is_rehearsing,
            notes: seen.notes.clone(),
            end: seen.end.clone(),
        }
    }
}

/// The title of a step's marketplace, or the machine's.
fn of(kit: &Kit, name: Option<&str>) -> String {
    let entry = name.and_then(|name| kit.entry(name));
    entry.map_or_else(|| "This machine".to_owned(), |entry| entry.title.clone())
}

/// Nobody is asked anything while the page's run goes on: it has every answer.
struct Nobody;

impl Person for Nobody {
    fn is_there(&self) -> bool {
        false
    }

    fn ask(&mut self) -> io::Result<Option<String>> {
        Ok(None)
    }

    fn ask_unseen(&mut self) -> io::Result<Option<String>> {
        Ok(None)
    }
}

/// What was answered until now. It is in no file.
#[derive(Default)]
struct Answers {
    choices: Choices,
    keys: Keys,
    /// The screens that were answered.
    said: BTreeSet<Screen>,
    /// The key that each marketplace wants next.
    wanted: BTreeMap<String, String>,
    /// The keys that the plan writes and that nobody gave yet. Only the plan says so.
    needed: BTreeSet<(String, String)>,
    /// The marketplaces that have to be told which machine this is.
    unnumbered: BTreeSet<String>,
    /// The marketplaces whose installer needs ports, each with the question.
    ports: BTreeMap<String, String>,
    /// The next run is the part of setup that installs, and asks for nothing else.
    is_part: bool,
    /// The listing that is on each marketplace, as it was asked last.
    existing: BTreeMap<String, Existing>,
    /// What the host was shown last, and has to say yes to.
    agreed: Option<Agreed>,
}

impl Answers {
    /// Whether a key has to be typed now.
    fn wants(&self, marketplace: &str, key: &str) -> bool {
        let of = (marketplace.to_owned(), key.to_owned());
        self.wanted.get(marketplace).is_some_and(|next| next == key) || self.needed.contains(&of)
    }
}

/// A plan that the host was shown.
#[derive(Clone)]
struct Agreed {
    digest: String,
    risks: BTreeSet<String>,
    replaced: BTreeSet<String>,
    installs: BTreeSet<String>,
    has_work: bool,
}

/// The run that the host said yes to. [`Run::go`] does it.
pub struct Run {
    given: Given,
    digest: String,
}

/// Setup as the page asks it. One host answers it, in as many tabs as they like.
pub struct Wizard<'a> {
    kit: &'a Kit,
    look: Box<dyn Look>,
    act: Option<Box<dyn Act>>,
    cannot_change: Option<&'static str>,
    clock: Option<&'a dyn Clock>,
    answers: Mutex<Answers>,
    run: Mutex<Option<Arc<Progress>>>,
}

/// The first sentence of what a step says, for where the whole of it would be too much. All of it
/// is in the plan that the host reads.
#[must_use]
pub fn brief(says: &str) -> String {
    says.split(". ").next().unwrap_or_default().to_owned()
}

impl<'a> Wizard<'a> {
    /// One that nobody has answered yet.
    #[must_use]
    pub fn new(kit: &'a Kit, hosts: &dyn Hosts, clock: Option<&'a dyn Clock>) -> Self {
        let act = hosts.act();
        let cannot_change = match &act {
            None => Some(
                "This is a development build of hostmux, which cannot change a machine. Use a \
                 release",
            ),
            Some(act) if !act.is_root() => Some(
                "This page runs without root, so it can show the plan and not do it. Stop it, and \
                 start it with `sudo hostmux ui`",
            ),
            Some(_) => None,
        };
        Self {
            kit,
            look: hosts.look(),
            act,
            cannot_change,
            clock,
            answers: Mutex::default(),
            run: Mutex::default(),
        }
    }

    /// Why this process cannot change the machine, if it cannot. A page without root shows
    /// everything up to the plan and does nothing.
    #[must_use]
    pub const fn cannot_change(&self) -> Option<&'static str> {
        self.cannot_change
    }

    /// The machine's own name, if it has a plain one.
    #[must_use]
    pub fn machine_name(&self) -> Option<String> {
        let Ok(Found::File(file)) = self.look.find("/etc/hostname") else {
            return None;
        };
        let name = String::from_utf8(file.bytes).ok()?.trim().to_owned();
        let is_plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '.');
        ((1..=64).contains(&name.len()) && name.chars().all(is_plain)).then_some(name)
    }

    /// What is on the machine, and whether setup can go on.
    #[must_use]
    pub fn found(&self) -> OnMachine {
        let look = &*self.look;
        let choices = preselected(look, self.kit);
        let mut survey = survey(look, self.kit, &Task::Setup, choices, &Keys::new(), false);
        // What is in the way on a marketplace is for later, once one is chosen.
        survey.plan.steps.retain(|step| step.marketplace.is_none());
        let is_running = look.is_locked(record::DIRECTORY).unwrap_or(false);
        let record = survey.record.as_ref().ok();
        let gpus = survey.gpus.as_ref().map(|gpus| {
            let models = answers::models(gpus).into_iter();
            models
                .map(|(model, count)| (model.to_owned(), count))
                .collect()
        });
        let in_use = look.on_gpus().map(|(reading, containers)| {
            let given = containers.into_iter().flat_map(|it| it.gpus);
            given.chain(reading.busy).collect::<BTreeSet<_>>().len()
        });
        let entries = self.kit.marketplaces.iter();
        let lacks = survey.plan.steps.iter().filter(|it| needs_own_yes(it));
        OnMachine {
            on_the_bus: survey.on_the_bus,
            lacks: lacks.map(|step| brief(&step.says)).collect(),
            is_ready: survey.standing() == Standing::Ready && !is_running,
            gpus: gpus.map_err(ToString::to_string),
            in_use: in_use.map_err(|error| error.0),
            installed: entries
                .filter(|entry| is_installed(look, entry) == Some(true))
                .map(|entry| entry.title.clone())
                .collect(),
            free_gb: look
                .free_space("/var/lib")
                .map(|bytes| bytes / 1_000_000_000)
                .map_err(|error| error.0),
            troubles: troubles(&survey),
            goes_on: record.is_some_and(|record| survey.goes_on(record)),
            is_set_up: record.is_some_and(|record| {
                record.changes.iter().any(|row| !row.is_install()) || !record.listings.is_empty()
            }),
            has_installed: record.is_some_and(|it| it.changes.iter().any(record::Row::is_install)),
            other_run: is_running.then(|| record.map_or(0, |record| record.changes.len())),
            is_root: survey.is_root,
        }
    }

    /// The marketplaces of the list.
    #[must_use]
    pub fn marketplaces(&self) -> Vec<Row> {
        let look = &*self.look;
        let answers = locked(&self.answers);
        let usual = preselected(look, self.kit);
        let chosen = match answers.said.contains(&Screen::Marketplaces) {
            true => &answers.choices,
            false => &usual,
        };
        let rows = self.kit.marketplaces.iter().map(|entry| {
            let recipe = self.kit.recipe(&entry.name);
            let can_be_chosen = self.can_be_chosen(entry);
            let says = match (entry.state, recipe) {
                (State::Ready, Some(recipe)) => recipe.beside_its_name().map(str::to_owned),
                // The heading of those that come later says that this build cannot connect them.
                (State::Ready, None) => None,
                _ if self.kit.left_out.contains(&entry.name) => None,
                // Its heading says that it cannot be chosen.
                _ => entry.reason.clone(),
            };
            Row {
                name: entry.name.clone(),
                title: entry.title.clone(),
                label: entry.label.clone(),
                is_installed: is_installed(look, entry) == Some(true),
                never_shares: entry.state == State::CannotShare,
                can_be_chosen,
                is_chosen: can_be_chosen && chosen.chosen.contains_key(&entry.name),
                says,
                risks: entry.risks.clone(),
            }
        });
        rows.collect()
    }

    /// Whether the page can connect a marketplace. At a terminal, one that the build has no
    /// recipe for can be named too, and nothing is done for it.
    fn can_be_chosen(&self, entry: &Entry) -> bool {
        entry.state == State::Ready && self.kit.has_recipe(&entry.name)
    }

    /// Takes the marketplaces that were ticked. What was answered for one that stays is kept.
    ///
    /// # Errors
    ///
    /// Says what cannot be chosen, or that this machine cannot be set up as it is.
    pub fn choose(&self, names: &BTreeSet<String>) -> Result<(), Vec<Wrong>> {
        self.is_free()?;
        // Whoever only looks can go on to the plan, which says what is in the way.
        if self.cannot_change().is_none() && !self.found().is_ready {
            let why = "This machine cannot be set up as it is now. Go back to see why";
            return Err(vec![wrong("marketplaces", why)]);
        }
        let can_be = |name: &String| {
            self.kit
                .entry(name)
                .is_some_and(|it| self.can_be_chosen(it))
        };
        if !names.iter().all(can_be) {
            let why = "One of these cannot be chosen. Tick those that can be";
            return Err(vec![wrong("marketplaces", why)]);
        }
        let mut answers = locked(&self.answers);
        answers
            .choices
            .chosen
            .retain(|name, _| names.contains(name));
        for name in names {
            answers.choices.chosen.entry(name.clone()).or_default();
        }
        answers.keys.retain(|(name, _), _| names.contains(name));
        answers.existing.retain(|name, _| names.contains(name));
        answers.said.insert(Screen::Marketplaces);
        self.refresh(&mut answers);
        Ok(())
    }

    /// Asks the recipes what they need next, and what is listed now.
    fn refresh(&self, answers: &mut Answers) {
        let look = &*self.look;
        let record = Record::read(look).unwrap_or_default();
        let Answers {
            choices,
            keys,
            wanted,
            needed,
            unnumbered,
            ports,
            is_part,
            existing,
            agreed,
            ..
        } = answers;
        *agreed = None;
        wanted.clear();
        unnumbered.clear();
        needed.retain(|of| !keys.contains_key(of) && choices.chosen.contains_key(&of.0));
        let at = At { look, keys };
        ports.clear();
        *is_part = self.kit.part(choices, at).is_some();
        if *is_part {
            // The rest is asked once its turn has come.
            let chosen = choices.chosen.keys().filter(|_| can_install(look));
            ports.extend(chosen.filter_map(|name| {
                let recipe = self.kit.recipe(name)?;
                let question = recipe.asks_for_ports(look)?;
                // Both are asked at once: without the ports the plan names no key yet.
                let of = recipe
                    .installers_key()
                    .map(|key| (name.clone(), key.to_owned()));
                needed.extend(of.filter(|of| !keys.contains_key(of)));
                Some((name.clone(), question))
            }));
            return;
        }
        for (name, choice) in &choices.chosen {
            let Some(recipe) = self.kit.recipe(name) else {
                continue;
            };
            if choice.machine.is_none() && recipe.asks_for_number(look) {
                unnumbered.insert(name.clone());
                continue;
            }
            if let Some(key) = recipe.wants(choices, &record, at) {
                wanted.insert(name.clone(), key.to_owned());
                continue;
            }
            if !existing.contains_key(name) {
                if let Some(there) = recipe.existing(choice, at) {
                    existing.insert(name.clone(), there);
                }
            }
        }
    }

    /// The chosen marketplaces with their recipes, in the list's order.
    fn chosen<'b>(
        &'b self,
        choices: &'b Choices,
    ) -> impl Iterator<Item = (&'b Entry, &'b dyn Recipe, &'b Choice)> {
        self.kit.marketplaces.iter().filter_map(|entry| {
            let choice = choices.chosen.get(&entry.name)?;
            Some((entry, self.kit.recipe(&entry.name)?, choice))
        })
    }

    /// What this marketplace tells its machines apart by.
    fn machine_kind(&self, name: &str) -> MachineKind {
        let recipe = self.kit.recipe(name);
        recipe.map_or(MachineKind::Number, Recipe::machine_kind)
    }

    /// What the chosen marketplaces need. Those that need nothing are left out.
    #[must_use]
    pub fn keys(&self) -> Vec<KeysOf> {
        let answers = locked(&self.answers);
        let needed = self.chosen(&answers.choices).map(|(entry, _, choice)| {
            let name = &entry.name;
            let is_asked = answers.unnumbered.contains(name) || choice.machine.is_some();
            let machine = is_asked.then(|| ValueField {
                field: format!("machine:{name}"),
                name: self.machine_kind(name).called().to_owned(),
                says: format!("{}'s console shows it.", entry.title),
                value: choice
                    .machine
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_default(),
                is_date: false,
                is_price: false,
            });
            let keys = entry.keys.iter().filter_map(|key| {
                let is_given = answers.keys.contains_key(&(name.clone(), key.name.clone()));
                let is_wanted = answers.wants(name, &key.name);
                (is_given || is_wanted).then(|| KeyField {
                    field: format!("key:{name}:{}", key.name),
                    says: key.says.clone(),
                    is_given,
                })
            });
            let ports = answers.ports.get(name).map(|says| ValueField {
                field: format!("ports:{name}"),
                name: "Its range of open ports".to_owned(),
                says: says.clone(),
                value: choice
                    .ports
                    .map(|(first, last)| format!("{first}-{last}"))
                    .unwrap_or_default(),
                is_date: false,
                is_price: false,
            });
            KeysOf {
                title: entry.title.clone(),
                ports,
                machine,
                keys: keys.collect(),
                problem: match answers.existing.get(name) {
                    Some(Err(why)) => Some(why.clone()),
                    _ => None,
                },
            }
        });
        needed
            .filter(|it| {
                let is_asked = it.machine.is_some() || it.ports.is_some();
                is_asked || !it.keys.is_empty() || it.problem.is_some()
            })
            .collect()
    }

    /// Takes the keys and the numbers that were typed, and asks the marketplaces with them. A
    /// field that was left empty leaves what was given before.
    ///
    /// # Errors
    ///
    /// Says what is still needed, or what a marketplace says of a key.
    pub fn give(&self, form: &Form) -> Result<(), Vec<Wrong>> {
        self.is_free()?;
        let mut answers = locked(&self.answers);
        let mut wrongs = Vec::new();
        let mut numbers = Vec::new();
        for (entry, _, _) in self.chosen(&answers.choices) {
            let name = &entry.name;
            let field = format!("machine:{name}");
            if let Some(text) = form.get(&field).filter(|text| !text.trim().is_empty()) {
                let kind = self.machine_kind(name);
                match (kind.typed(text), kind) {
                    (Some(number), _) => numbers.push((name.clone(), number)),
                    (None, MachineKind::Number) => {
                        wrongs.push(wrong(field, "This has to be a number above 0"));
                    }
                    (None, MachineKind::Node) => wrongs.push(wrong(
                        field,
                        "This has to be an ID such as 00000000-0000-4000-8000-000000000000",
                    )),
                }
            } else if answers.unnumbered.contains(name) {
                let what = self.machine_kind(name).called();
                wrongs.push(wrong(field, format!("This {what} is needed")));
            }
        }
        let mut ranges = Vec::new();
        for name in answers.ports.keys() {
            let field = format!("ports:{name}");
            match answers::ports(form.get(&field).map_or("", String::as_str)) {
                Some(range) => ranges.push((name.clone(), range)),
                None => wrongs.push(wrong(field, "This has to be a range such as 40000-40200")),
            }
        }
        for (name, range) in ranges {
            if let Some(choice) = answers.choices.chosen.get_mut(&name) {
                choice.ports = Some(range);
            }
        }
        for (name, number) in numbers {
            answers.existing.remove(&name);
            if let Some(choice) = answers.choices.chosen.get_mut(&name) {
                choice.machine = Some(number);
            }
        }
        for entry in &self.kit.marketplaces {
            if !answers.choices.chosen.contains_key(&entry.name) {
                continue;
            }
            for key in &entry.keys {
                let field = format!("key:{}:{}", entry.name, key.name);
                let Some(text) = form.get(&field).filter(|text| !text.trim().is_empty()) else {
                    if answers.wants(&entry.name, &key.name) {
                        wrongs.push(wrong(field, "This key is needed"));
                    }
                    continue;
                };
                let recipe = self.kit.recipe(&entry.name);
                let read = recipe.map(|recipe| recipe.key_from(&key.name, text));
                match read.unwrap_or_else(|| Secret::new(text).map_err(str::to_owned)) {
                    Ok(secret) => {
                        let of = (entry.name.clone(), key.name.clone());
                        answers.keys.insert(of, secret);
                    }
                    Err(why) => wrongs.push(wrong(field, format!("This cannot be a key: {why}"))),
                }
            }
        }
        // Whoever sends the form has the marketplaces asked again.
        answers.existing.clear();
        self.refresh(&mut answers);
        if wrongs.is_empty() {
            for (name, existing) in &answers.existing {
                if let Err(why) = existing {
                    wrongs.push(wrong(format!("of:{name}"), why.clone()));
                }
            }
        }
        match wrongs.is_empty() {
            true => Ok(()),
            false => Err(wrongs),
        }
    }

    /// The listings and the prices.
    #[must_use]
    pub fn prices(&self) -> Prices {
        let look = &*self.look;
        let answers = locked(&self.answers);
        let choices = &answers.choices;
        let listings = self.chosen(choices).map(|(entry, recipe, choice)| {
            let name = &entry.name;
            let there = answers.existing.get(name).and_then(|it| it.as_ref().ok());
            let (offered, usual) = offered(there);
            let commitments = entry.commitments.iter().map(|it| ValueField {
                field: format!("commitment:{name}:{}", it.name),
                name: it.name.replace('_', " "),
                says: it.says.clone(),
                value: choice
                    .commitments
                    .get(&it.name)
                    .cloned()
                    .unwrap_or_default(),
                is_date: it.kind == Kind::Date,
                is_price: it.kind == Kind::Price,
            });
            let advanced = match recipe.can_list() {
                true => recipe.advanced(),
                false => &[],
            };
            ListingOf {
                title: entry.title.clone(),
                field: format!("listing:{name}"),
                there: there.cloned().flatten(),
                is_known: there.is_some(),
                answer: choice.listing.or(usual),
                offered,
                can_list: recipe.can_list(),
                commitments: commitments.collect(),
                advanced: advanced
                    .iter()
                    .map(|it| ValueField {
                        field: format!("advanced:{name}:{}", it.name),
                        name: it.name.to_owned(),
                        says: format!(
                            "{}. Leave it empty for {}, which comes from {}. {}",
                            it.says, it.usual, it.from, it.otherwise
                        ),
                        value: choice.advanced.get(it.name).cloned().unwrap_or_default(),
                        is_date: false,
                        is_price: false,
                    })
                    .collect(),
            }
        });
        let gpus = look.gpus().unwrap_or_default();
        let models = answers::models(&gpus).into_keys().enumerate();
        Prices {
            listings: listings.collect(),
            prices: models
                .map(|(at, model)| ValueField {
                    field: format!("price:{at}"),
                    name: model.to_owned(),
                    says: String::new(),
                    value: choices.prices.get(model).cloned().unwrap_or_default(),
                    is_date: false,
                    is_price: true,
                })
                .collect(),
        }
    }

    /// Takes what the host wants with each listing, and the values.
    ///
    /// # Errors
    ///
    /// Says what is missing or is not a value.
    pub fn set_prices(&self, form: &Form) -> Result<(), Vec<Wrong>> {
        self.is_free()?;
        let look = &*self.look;
        let gpus = look.gpus().unwrap_or_default();
        let mut answers = locked(&self.answers);
        let mut wrongs = Vec::new();
        let mut choices = answers.choices.clone();
        let mut has_values = false;
        let typed = |field: &str| form.get(field).map_or("", |text| text.trim());
        for (entry, recipe, before) in self.chosen(&answers.choices) {
            let name = &entry.name;
            let there = answers.existing.get(name).and_then(|it| it.as_ref().ok());
            let field = format!("listing:{name}");
            let word = typed(&field);
            let mut offered = offered(there).0.into_iter();
            let Some(answer) = offered.find(|it| it.word == word) else {
                wrongs.push(wrong(field, "Choose one of these"));
                continue;
            };
            let mut choice = Choice {
                listing: Some(answer.choice),
                commitments: BTreeMap::new(),
                advanced: BTreeMap::new(),
                ..before.clone()
            };
            if answer.choice.has_values() {
                has_values = true;
                for it in &entry.commitments {
                    let field = format!("commitment:{name}:{}", it.name);
                    let text = typed(&field);
                    let (value, rule) = match it.kind {
                        Kind::Date => (answers::date(text), answers::DATE),
                        Kind::Price => (answers::price(text), answers::PRICE),
                        Kind::Hours => (answers::hours(text), answers::HOURS),
                    };
                    match value {
                        Some(value) => drop(choice.commitments.insert(it.name.clone(), value)),
                        None => {
                            let name = it.name.replace('_', " ");
                            wrongs.push(wrong(field, format!("The {name}: {rule}")));
                        }
                    }
                }
                let advanced: &[Advanced] = match recipe.can_list() {
                    true => recipe.advanced(),
                    false => &[],
                };
                for it in advanced {
                    let field = format!("advanced:{name}:{}", it.name);
                    match (typed(&field), answers::amount(it.kind, typed(&field))) {
                        ("", _) => {}
                        (_, Some(value)) => {
                            choice.advanced.insert(it.name.to_owned(), value);
                        }
                        (_, None) => {
                            let rule = format!("{}: {}", it.name, answers::rule(it.kind));
                            wrongs.push(wrong(field, rule));
                        }
                    }
                }
            }
            choices.chosen.insert(name.clone(), choice);
        }
        choices.prices.clear();
        if has_values {
            for (at, model) in answers::models(&gpus).into_keys().enumerate() {
                let field = format!("price:{at}");
                match answers::price(typed(&field)) {
                    Some(price) => drop(choices.prices.insert(model.to_owned(), price)),
                    None => {
                        let rule = format!("The price of a {model}: {}", answers::PRICE);
                        wrongs.push(wrong(field, rule));
                    }
                }
            }
        }
        if !wrongs.is_empty() {
            return Err(wrongs);
        }
        answers.choices = choices;
        self.refresh(&mut answers);
        Ok(())
    }

    /// Who makes way for whom.
    #[must_use]
    pub fn priority(&self) -> Priority {
        locked(&self.answers).choices.priority
    }

    /// Takes the priority.
    ///
    /// # Errors
    ///
    /// Says that it is none that this build knows.
    pub fn set_priority(&self, form: &Form) -> Result<(), Vec<Wrong>> {
        self.is_free()?;
        let mut answers = locked(&self.answers);
        answers.choices.priority = match form.get("priority").map(String::as_str) {
            Some("never_displace") => Priority::NeverDisplace,
            Some("on_demand_first") if self.kit.can_displace => Priority::OnDemandFirst,
            _ => return Err(vec![wrong("priority", "Choose one of these")]),
        };
        answers.said.insert(Screen::Priority);
        answers.agreed = None;
        Ok(())
    }

    /// The questions that are asked once.
    #[must_use]
    pub fn last(&self) -> LastQuestions {
        self.last_of(&locked(&self.answers))
    }

    fn last_of(&self, answers: &Answers) -> LastQuestions {
        let (look, keys) = (&*self.look, &answers.keys);
        let choices = &answers.choices;
        let has_passed = book_of(look).is_ok_and(|book| book.sharing.is_rehearsed());
        let can_rehearse = !has_passed && self.kit.watches(choices, At { look, keys });
        LastQuestions {
            rehearse: can_rehearse.then(|| {
                let text = format!(
                    "{REHEARSAL} {}. That is some seconds, and can be some minutes. If it is cut \
                     off, all of that stays so until `sudo hostmux verify --rehearse` ends it.",
                    rehearsal::MEANWHILE
                );
                (choices.rehearse == Some(true), text)
            }),
            look_for_newer: self
                .kit
                .releases
                .is_ok()
                .then_some(choices.look_for_newer_version == Some(true)),
        }
    }

    /// Takes the answers to them. A box that is not ticked is a no.
    ///
    /// # Errors
    ///
    /// Says that a run is on.
    pub fn set_last(&self, form: &Form) -> Result<(), Vec<Wrong>> {
        self.is_free()?;
        let mut answers = locked(&self.answers);
        let asked = self.last_of(&answers);
        let is_ticked = |field: &str| form.get(field).is_some_and(|value| value == "yes");
        let choices = &mut answers.choices;
        choices.rehearse = asked.rehearse.map(|_| is_ticked("rehearse"));
        choices.look_for_newer_version = asked.look_for_newer.map(|_| is_ticked("newer"));
        answers.agreed = None;
        Ok(())
    }

    /// Whether a screen has anything to ask now.
    fn is_shown(&self, answers: &Answers, screen: Screen) -> bool {
        match screen {
            Screen::Found | Screen::Marketplaces | Screen::Review => true,
            Screen::Keys => {
                let mut chosen = self.chosen(&answers.choices);
                !answers.keys.is_empty()
                    || !self.is_answered(answers, Screen::Keys)
                    || !answers.ports.is_empty()
                    || chosen.any(|(_, _, choice)| choice.machine.is_some())
            }
            // Those are asked once what is missing is installed.
            Screen::Price | Screen::Priority | Screen::Last if answers.is_part => false,
            Screen::Price => self.chosen(&answers.choices).next().is_some(),
            Screen::Priority => self.kit.can_displace,
            Screen::Last => {
                let last = self.last_of(answers);
                last.rehearse.is_some() || last.look_for_newer.is_some()
            }
        }
    }

    /// Whether nothing of a screen is open.
    fn is_answered(&self, answers: &Answers, screen: Screen) -> bool {
        match screen {
            Screen::Found => true,
            Screen::Keys => {
                let choices = &answers.choices.chosen;
                let has_ports =
                    |name: &String| choices.get(name).is_some_and(|it| it.ports.is_some());
                answers.unnumbered.is_empty()
                    && answers.ports.keys().all(has_ports)
                    && answers.wanted.is_empty()
                    && answers.needed.is_empty()
                    && answers.existing.values().all(Result::is_ok)
            }
            Screen::Price => {
                let gpus = self.look.gpus().unwrap_or_default();
                answers::missing(self.kit, &answers.choices, &gpus, None).is_empty()
            }
            Screen::Last => {
                // A key that was given since can bring a question that was not asked before.
                let (last, choices) = (self.last_of(answers), &answers.choices);
                (last.rehearse.is_none() || choices.rehearse.is_some())
                    && (last.look_for_newer.is_none() || choices.look_for_newer_version.is_some())
            }
            Screen::Marketplaces | Screen::Priority => answers.said.contains(&screen),
            Screen::Review => false,
        }
    }

    /// The first screen that is still open, up to `wanted`. A page that is asked for too early
    /// leads there.
    #[must_use]
    pub fn open(&self, wanted: Screen) -> Screen {
        let answers = locked(&self.answers);
        let mut before = SCREENS.into_iter().take_while(|screen| *screen < wanted);
        let open = before.find(|screen| {
            self.is_shown(&answers, *screen) && !self.is_answered(&answers, *screen)
        });
        match open {
            Some(open) => open,
            None if self.is_shown(&answers, wanted) => wanted,
            None => {
                let mut after = SCREENS.into_iter().filter(|screen| *screen > wanted);
                let next = after.find(|screen| self.is_shown(&answers, *screen));
                next.unwrap_or(Screen::Review)
            }
        }
    }

    /// Where an answer leads: to the first screen that is still open, or to the plan. Whoever
    /// came back from the plan to change one answer is there again at once.
    #[must_use]
    pub fn next(&self) -> Screen {
        self.open(Screen::Review)
    }

    /// The screen before this one.
    #[must_use]
    pub fn before(&self, screen: Screen) -> Screen {
        let answers = locked(&self.answers);
        let mut before = SCREENS.into_iter().rev().filter(|it| *it < screen);
        let before = before.find(|it| self.is_shown(&answers, *it));
        before.unwrap_or(Screen::Found)
    }

    /// The short plan beside the questions: what is known of it, and what it waits for. Nothing
    /// is looked at for it.
    #[must_use]
    pub fn rail(&self) -> Vec<(String, Vec<RailLine>)> {
        let answers = locked(&self.answers);
        let look = &*self.look;
        let at = At {
            look,
            keys: &answers.keys,
        };
        let line = |says: &str, waits: bool| RailLine {
            says: says.to_owned(),
            waits,
        };
        let mut steps = Task::Setup.steps(self.kit, &answers.choices, at);
        steps.sort_by_key(|step| step.phase);
        let of_step = |name: Option<&str>| -> Vec<RailLine> {
            let steps = steps.iter();
            let steps = steps.filter(|it| it.marketplace.as_deref() == name);
            let steps = steps.filter(|it| it.phase != Phase::PreFlight);
            // The first sentence is what it does. The plan itself has the rest.
            steps.map(|it| line(&brief(&it.says), false)).collect()
        };
        let mut groups = vec![("This machine".to_owned(), of_step(None))];
        if !answers.said.contains(&Screen::Marketplaces) {
            groups.push((
                "Marketplaces".to_owned(),
                vec![line("Needs your choice", true)],
            ));
            return groups;
        }
        for (entry, _, choice) in self.chosen(&answers.choices) {
            let name = &entry.name;
            let mut lines = of_step(Some(name));
            if answers.unnumbered.contains(name) {
                let what = self.machine_kind(name).called();
                lines.push(line(&format!("Needs its {what} for this machine"), true));
            }
            let mut needed = answers.needed.iter();
            if answers.wanted.contains_key(name) || needed.any(|(whose, _)| whose == name) {
                lines.push(line("Needs your key", true));
            }
            if answers.ports.contains_key(name) && choice.ports.is_none() {
                lines.push(line("Needs a range of ports", true));
            }
            if choice.listing.is_none() && !answers.is_part {
                lines.push(line("Needs your answer on the listing", true));
            }
            groups.push((entry.title.clone(), lines));
        }
        let mut last = Vec::new();
        if answers.is_part {
            last.push(line("Run setup again for the rest", false));
        } else if self.kit.can_displace && !answers.said.contains(&Screen::Priority) {
            last.push(line("Needs your priority", true));
        }
        if self.is_shown(&answers, Screen::Last) && !self.is_answered(&answers, Screen::Last) {
            last.push(line("Needs your last answers", true));
        }
        if answers.choices.rehearse == Some(true) && !answers.is_part {
            last.push(line("Rehearse sharing", false));
        }
        if !last.is_empty() {
            groups.push(("Then".to_owned(), last));
        }
        groups
    }

    /// Makes the plan from everything that was answered, as `setup` makes it from an answers
    /// file. A risk is part of it whether or not it is accepted yet.
    #[must_use]
    pub fn review(&self) -> Review {
        let look = &*self.look;
        let mut answers = locked(&self.answers);
        let choices = self.with_risks(&answers.choices);
        let run = locked(&self.run);
        if run.as_ref().is_none_or(|run| run.shown().end.is_some()) {
            self.kit.plan_anew();
        }
        drop(run);
        let survey = survey(look, self.kit, &Task::Setup, choices, &answers.keys, true);
        // A key that only a change of the plan needs is asked for like the others.
        answers.needed.clear();
        for (_, change) in survey.plan.missing() {
            if let Some((marketplace, key)) = key_of(change, look) {
                let of = (marketplace.to_owned(), key.to_owned());
                if !answers.keys.contains_key(&of) {
                    answers.needed.insert(of);
                }
            }
        }
        let review = self.shown(&survey);
        answers.agreed = review.is_ready.then(|| Agreed {
            digest: review.digest.clone(),
            risks: review.risks.iter().map(|risk| risk.id.clone()).collect(),
            replaced: review.replaced.iter().map(|it| it.name.clone()).collect(),
            installs: review.installs.iter().map(|it| it.step.clone()).collect(),
            has_work: review.has_work,
        });
        if review.is_at_listing {
            // It can be there only since the question was asked, or another one than it was. The
            // question is asked anew by what is there now.
            answers.existing.clear();
            self.refresh(&mut answers);
        }
        review
    }

    /// The choices with every risk that they bring as an accepted one, and every step that
    /// installs. Which are accepted is in no digest, and [`Self::agree`] looks for a tick of each.
    fn with_risks(&self, choices: &Choices) -> Choices {
        let risks = self.kit.risks(choices).into_iter();
        Choices {
            accepted_risks: risks.map(|risk| risk.id.clone()).collect(),
            accepted_installs: self.kit.installs().into_iter().collect(),
            ..choices.clone()
        }
    }

    fn shown(&self, survey: &Survey) -> Review {
        let kit = self.kit;
        let is_ready = survey.standing() == Standing::Ready && survey.digest.is_some();
        let mut groups: Vec<(String, Vec<ShownStep>)> = Vec::new();
        let mut done = 0;
        let mut notes = Vec::new();
        for step in &survey.plan.steps {
            let Probe::Needed(changes) = &step.probe else {
                done += usize::from(step.phase != Phase::PreFlight);
                if step.phase == Phase::List && step.cannot_be_undone.is_some() {
                    notes.push(format!("Nothing is sent for this one: {}.", step.says));
                }
                continue;
            };
            let title = of(kit, step.marketplace.as_deref());
            if groups.last().is_none_or(|(last, _)| *last != title) {
                groups.push((title, Vec::new()));
            }
            let changes = changes.iter().map(|change| ShownChange {
                says: change.says(),
                values: match change {
                    Change::Listing(offer) => offer.lines(),
                    _ => Vec::new(),
                },
            });
            let shown = ShownStep {
                says: step.says.clone(),
                changes: changes.collect(),
                cannot_be_undone: step.cannot_be_undone.clone(),
                risks: step.risks.clone(),
            };
            if let Some((_, steps)) = groups.last_mut() {
                steps.push(shown);
            }
        }
        let nothing = Record::default();
        let record = survey.record.as_ref().unwrap_or(&nothing);
        let listings = survey.listings(kit).into_iter();
        let kept = listings.filter(|listing| !listing.created);
        notes.extend(kept.map(|listing| show::left_as_it_is(&listing, record)));
        notes.extend(survey.notes.iter().map(|note| format!("{note}.")));
        if survey.rehearses() {
            notes.push(show::rehearsal());
        }
        let replaced = survey
            .plan
            .missing()
            .filter_map(|(_, change)| match change {
                Change::Listing(offer) if offer.was.is_some() => Some(Replaced {
                    name: offer.marketplace.clone(),
                    says: format!(
                        "Replace the values of my listing on {}, machine {}",
                        offer.title, offer.machine
                    ),
                }),
                _ => None,
            });
        Review {
            is_ready,
            troubles: troubles(survey),
            is_at_listing: survey
                .plan
                .steps
                .iter()
                .any(|step| step.phase == Phase::List && matches!(step.probe, Probe::Blocked(_))),
            problem: survey.record.as_ref().err().map(ToString::to_string),
            goes_on: survey.goes_on(record),
            groups,
            done,
            nothing: match survey.unread {
                Some(_) => show::UNREAD,
                None => show::NOTHING,
            },
            notes,
            by_hand: survey.by_hand.clone(),
            risks: survey.risks(kit).into_iter().cloned().collect(),
            replaced: replaced.collect(),
            installs: survey
                .plan
                .steps
                .iter()
                .filter(|it| needs_own_yes(it))
                .map(|step| Installs {
                    step: step.id.clone(),
                    says: step.says.clone(),
                    cannot_be_undone: step.cannot_be_undone.clone(),
                })
                .collect(),
            has_work: survey.has_work(kit),
            digest: survey.digest.clone().unwrap_or_default(),
            cannot_change: self.cannot_change(),
        }
    }

    /// Takes the host's yes. What comes back is to be done at once, whatever becomes of the page.
    ///
    /// # Errors
    ///
    /// Says what was not agreed to. Nothing is done then.
    pub fn agree(&self, form: &Form) -> Result<Run, Vec<Wrong>> {
        if let Some(why) = self.cannot_change() {
            return Err(vec![wrong("plan", why)]);
        }
        let mut answers = locked(&self.answers);
        // Held up to the new run, so that no two pages start one.
        let mut run = locked(&self.run);
        if run.as_ref().is_some_and(|run| run.shown().end.is_none()) {
            return Err(vec![wrong("plan", RUNS)]);
        }
        let Some(agreed) = answers.agreed.clone() else {
            let why = "Read the plan as it is now, below, and say yes to it";
            return Err(vec![wrong("plan", why)]);
        };
        if form.get("plan") != Some(&agreed.digest) {
            let why = "The plan changed since this page was opened. Read it as it is now, below";
            return Err(vec![wrong("plan", why)]);
        }
        let is_ticked = |field: &str| form.get(field).is_some_and(|value| value == "yes");
        let mut wrongs = Vec::new();
        for risk in &agreed.risks {
            let field = format!("risk:{risk}");
            if !is_ticked(&field) {
                wrongs.push(wrong(field, "Setup goes on only if you accept this risk"));
            }
        }
        for name in &agreed.replaced {
            let field = format!("replace:{name}");
            if !is_ticked(&field) {
                let why = "The values of your listing are replaced only if you tick this";
                wrongs.push(wrong(field, why));
            }
        }
        for step in &agreed.installs {
            let field = format!("install:{step}");
            if !is_ticked(&field) {
                let why = format!("The step {step} is done only if you tick this");
                wrongs.push(wrong(field, why));
            }
        }
        if agreed.has_work && form.get("yes").is_none_or(|text| text.trim() != "yes") {
            wrongs.push(wrong("yes", "Type yes, in small letters"));
        }
        if !wrongs.is_empty() {
            return Err(wrongs);
        }
        let progress = Arc::new(Progress::default());
        *run = Some(progress.clone());
        answers.agreed = None;
        Ok(Run {
            given: Given {
                choices: self.with_risks(&answers.choices),
                keys: answers.keys.clone(),
                progress,
            },
            digest: agreed.digest,
        })
    }

    /// Nothing is answered while a run goes on.
    fn is_free(&self) -> Result<(), Vec<Wrong>> {
        match self.is_running() {
            true => Err(vec![wrong("plan", RUNS)]),
            false => Ok(()),
        }
    }

    /// Forgets what was answered, because the machine is another one than it was answered for.
    pub fn forget(&self) {
        *locked(&self.answers) = Answers::default();
    }

    /// Whether a run goes on now.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.run().is_some_and(|run| run.end.is_none())
    }

    /// The last run, if there was one.
    #[must_use]
    pub fn run(&self) -> Option<RunShown> {
        locked(&self.run).as_ref().map(|run| run.shown())
    }

    /// Does the plan that the host said yes to, as `setup --answers <file> --yes --plan <digest>`
    /// does, and keeps what came of it for whoever looks.
    pub fn go(&self, run: Run, hosts: &dyn Hosts) {
        let progress = run.given.progress.clone();
        let choices = run.given.choices.clone();
        let options = Options {
            yes: true,
            plan: Some(run.digest),
            given: Some(run.given),
            ..Options::default()
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let exit = match &self.act {
            Some(act) => {
                let mut session = Session {
                    out: &mut out,
                    err: &mut err,
                    person: &mut Nobody,
                    hosts,
                    clock: self.clock,
                };
                change_machine(None, &options, self.kit, &**act, &mut session)
            }
            None => Ok(Exit::NotBuilt),
        };
        // What is written to memory is never lost.
        let exit = exit.unwrap_or(Exit::Failed);
        let look = &*self.look;
        let mut notes = Vec::new();
        if let Ok(record) = Record::read(look) {
            // What a run that stopped says itself is in what went wrong.
            if progress.has_applied() && !record.is_empty() {
                notes.push(show::of_done(&record));
            }
            let listings = record.listings.iter();
            notes.extend(listings.map(|it| show::left_as_it_is(it, &record)));
        }
        notes.extend(show::of_unconnected(self.kit, &choices));
        if progress.has_applied() {
            // Setup needs them no more. A run that stopped is gone on with, with them.
            let mut answers = locked(&self.answers);
            *answers = Answers::default();
        }
        let is_connected = self.chosen(&choices).next().is_some();
        let trouble = paragraphs(&String::from_utf8_lossy(&err));
        progress.ends(exit, is_connected, trouble, notes);
    }
}

/// Said if something is asked while a run goes on.
const RUNS: &str = "Setup is running now. Wait for its end";

/// What a host can answer about a listing, and the usual answer, by what is there now. `None` is
/// for a marketplace that cannot be asked. At a terminal the same words are offered.
fn offered(there: Option<&Option<String>>) -> (Vec<Offered>, Option<ListingChoice>) {
    let word = |choice| Offered {
        choice,
        word: match choice {
            ListingChoice::Create => "create",
            ListingChoice::Change => "change",
            ListingChoice::Keep => "keep",
            ListingChoice::Later => "later",
        },
    };
    let (choices, usual): (&[ListingChoice], _) = match there {
        Some(Some(_)) => (
            &[ListingChoice::Keep, ListingChoice::Change],
            Some(ListingChoice::Keep),
        ),
        Some(None) => (
            &[ListingChoice::Create, ListingChoice::Later],
            Some(ListingChoice::Create),
        ),
        None => (
            &[
                ListingChoice::Create,
                ListingChoice::Keep,
                ListingChoice::Later,
            ],
            None,
        ),
    };
    (choices.iter().copied().map(word).collect(), usual)
}

/// What is in the way of a plan. What is in the way of several steps is said once.
fn troubles(survey: &Survey) -> Vec<Trouble> {
    let mut troubles: Vec<Trouble> = Vec::new();
    if let Err(error) = &survey.record {
        troubles.push(Trouble {
            step: String::new(),
            why: error.to_string(),
            is_known: matches!(error, RecordError::Unusable(_)),
        });
    }
    for step in &survey.plan.steps {
        let (why, is_known) = match &step.probe {
            Probe::Blocked(why) => (why, true),
            Probe::Unknown(why) => (why, false),
            Probe::Satisfied | Probe::Needed(_) => continue,
        };
        if troubles.iter().all(|it| it.why != *why) {
            troubles.push(Trouble {
                step: step.id.clone(),
                why: why.clone(),
                is_known,
            });
        }
    }
    if survey.is_untold {
        let why = survey.notes.last().cloned().unwrap_or_default();
        troubles.push(Trouble {
            step: String::new(),
            why,
            is_known: false,
        });
    }
    troubles
}

/// Text for a terminal as paragraphs, without the breaks of its lines.
fn paragraphs(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for line in text.lines() {
        let begins = line.starts_with("hostmux: ") || line.starts_with("  - ");
        let line = line.trim();
        let line = line.strip_prefix("hostmux: ").unwrap_or(line);
        let line = line.strip_prefix("- ").unwrap_or(line);
        match found.last_mut() {
            _ if line.is_empty() => {}
            Some(last) if !begins && !last.ends_with(['.', ':']) => {
                last.push(' ');
                last.push_str(line);
            }
            _ => found.push(line.to_owned()),
        }
    }
    let found = found.iter().map(|text| of_a_step(text));
    found.collect()
}

/// A failure begins with the short name of its step at a terminal. In a sentence it is set as a
/// name.
fn of_a_step(text: &str) -> String {
    let is_name = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    match text.split_once(" failed: ") {
        Some((step, why)) if !step.is_empty() && step.chars().all(is_name) => {
            format!("The step `{step}` failed: {why}")
        }
        _ => text.to_owned(),
    }
}
