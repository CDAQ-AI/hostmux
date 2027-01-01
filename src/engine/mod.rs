//! Setup's engine: steps, the plan they make, and doing and undoing it.
//!
//! A step's probe reads the machine and answers with the changes that are
//! missing. The engine alone makes and undoes them, writes each one down before
//! it makes it, and stops when the machine is not as the plan has it.

pub mod change;
pub mod entry;
pub mod host;
pub mod installer;
pub mod listing;
pub mod packages;
pub mod program;
pub mod record;
pub mod rooted;
pub mod simulated;
#[cfg(test)]
mod tests;
pub mod work;

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use self::change::{
    Before, Change, ComesUp, Fate, Keys, Miss, NAME, Stays, UNIT, Undone, start_again, start_over,
    stays_up, without_its_unit,
};
use self::host::{Act, BESIDE, Found, HostError, Look};
use self::listing::{Market, NotMade};
use self::record::{Elsewhere, Listing, Record, Row, State};
use crate::clock::Clock;
use crate::service::SETTINGS;

/// The step that starts the coordinator.
pub const SERVICE_STEP: &str = "machine-coordinator";

/// When a step runs. They run in this order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// What has to be there already. These steps change nothing.
    PreFlight,
    /// The machine's own base, and a marketplace's own software. It is a part of setup that is
    /// planned and done by itself, before the rest can be planned.
    Install,
    /// What lets marketplaces share the machine.
    Coexist,
    /// Keys, and the marketplaces' agents.
    Connect,
    /// The coordinator's settings, which name the keys.
    Settings,
    /// The coordinator.
    Start,
    /// Listings. They come last, so that nobody rents a machine that is not
    /// protected yet, and one that is refused leaves the machine set up.
    List,
    /// The proof that it works.
    Verify,
}

/// What a step's probe found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", content = "detail", rename_all = "snake_case")]
pub enum Probe {
    /// Everything is as the step would make it.
    Satisfied,
    /// These changes are missing.
    Needed(Vec<Change>),
    /// The step cannot be done, and what the host can do about it.
    Blocked(String),
    /// It cannot be told, and why. This is neither a yes nor a no.
    Unknown(String),
}

impl Probe {
    /// Whether a change is missing that has a running coordinator start again.
    #[must_use]
    pub fn restarts(&self) -> bool {
        matches!(self, Self::Needed(changes) if changes.iter().any(Change::restarts))
    }
}

/// Whether the coordinator may be started again once these changes are made. One that does
/// not run loses nothing.
///
/// # Errors
///
/// Says why not, for the host.
pub fn may_start_again(
    look: &dyn Look,
    after: &[&Change],
    comes_up: ComesUp<'_>,
) -> Result<(), String> {
    let why = match look.service(NAME) {
        Ok(service) if !service.is_active => return Ok(()),
        Ok(_) => match comes_up(look, after) {
            Ok(()) => return Ok(()),
            Err(why) => why,
        },
        Err(error) => format!("whether it runs cannot be told: {error}"),
    };
    Err(format!(
        "this starts the coordinator again, and it would not come up: {why}. So this was held back, \
         and the coordinator goes on as it is"
    ))
}

/// How a probe reads the machine. It has nothing to change it with.
pub(crate) type Read = Box<dyn Fn(&dyn Look, &Record) -> Probe>;

/// One step of a recipe.
pub struct Step {
    /// Its name, which stays the same between versions.
    pub id: String,
    /// The marketplace it is for. `None` for the machine's own.
    pub marketplace: Option<String>,
    /// When it runs.
    pub phase: Phase,
    /// The sentence that the host reads.
    pub says: String,
    /// The risks it carries, by id.
    pub risks: Vec<String>,
    /// Why it cannot be undone, if it cannot.
    pub cannot_be_undone: Option<String>,
    /// The listing that is there once it is done.
    pub listing: Option<Listing>,
    /// Reads whether it is needed.
    pub probe: Read,
}

/// A step as the host sees it before anything is changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Planned {
    /// The step's name.
    pub id: String,
    /// The marketplace it is for.
    pub marketplace: Option<String>,
    /// When it runs.
    pub phase: Phase,
    /// What it does.
    pub says: String,
    /// The risks it carries, by id.
    pub risks: Vec<String>,
    /// Why it cannot be undone, if it cannot.
    pub cannot_be_undone: Option<String>,
    /// What its probe found.
    #[serde(flatten)]
    pub probe: Probe,
}

/// Every step in the order it would run, with what its probe found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Plan {
    /// The steps.
    pub steps: Vec<Planned>,
}

impl Plan {
    /// Reads the machine and says what is missing. It changes nothing.
    #[must_use]
    pub fn build(steps: &[Step], look: &dyn Look, record: &Record) -> Self {
        let mut order: Vec<&Step> = steps.iter().collect();
        order.sort_by_key(|step| step.phase);
        let steps = order.into_iter().map(|step| Planned {
            id: step.id.clone(),
            marketplace: step.marketplace.clone(),
            phase: step.phase,
            says: step.says.clone(),
            risks: step.risks.clone(),
            cannot_be_undone: step.cannot_be_undone.clone(),
            probe: (step.probe)(look, record),
        });
        Self {
            steps: steps.collect(),
        }
    }

    /// Holds back each step that would have a coordinator that runs start again, if that
    /// one would not come up although all of the plan was done.
    pub fn hold_back(&mut self, look: &dyn Look, comes_up: ComesUp<'_>) {
        let planned: Vec<&Change> = self.missing().map(|(_, change)| change).collect();
        if !planned.iter().any(|change| change.restarts()) {
            return;
        }
        let Err(why) = may_start_again(look, &planned, comes_up) else {
            return;
        };
        for step in &mut self.steps {
            if step.probe.restarts() {
                step.probe = Probe::Blocked(why.clone());
            }
        }
    }

    /// Whether a step cannot be done.
    #[must_use]
    pub fn is_blocked(&self) -> bool {
        let mut steps = self.steps.iter();
        steps.any(|step| matches!(step.probe, Probe::Blocked(_)))
    }

    /// Whether something about a step cannot be told.
    #[must_use]
    pub fn is_unknown(&self) -> bool {
        let mut steps = self.steps.iter();
        steps.any(|step| matches!(step.probe, Probe::Unknown(_)))
    }

    /// The changes that are missing, with their step.
    pub fn missing(&self) -> impl Iterator<Item = (&Planned, &Change)> {
        self.steps.iter().flat_map(|step| match &step.probe {
            Probe::Needed(changes) => changes.iter().map(|change| (step, change)).collect(),
            _ => Vec::new(),
        })
    }
}

/// Why a run stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stop {
    /// The machine is not as the plan has it, at this step. Nothing of the step
    /// was done.
    Changed(String),
    /// A step failed.
    Failed {
        /// The step.
        step: String,
        /// What went wrong.
        why: String,
        /// What of the step is still there, and why.
        left: Vec<String>,
        /// What it did to the coordinator.
        coordinator: Coordinator,
    },
    /// The record could not be written. What was not written down was not done,
    /// except perhaps the change that is named.
    Unrecorded {
        /// What went wrong.
        why: String,
        /// A change that was made and is in the record only as started.
        made: Option<String>,
    },
}

/// What a step that failed did to the coordinator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coordinator {
    /// It is as it was.
    AsBefore,
    /// It ran before the step and does not stay up now.
    Down,
    /// Whether it runs now cannot be told.
    Unseen,
}

impl Coordinator {
    /// How it is after a step that failed, by the looks at it.
    const fn of(looked: &Result<(), Miss>) -> Self {
        match looked {
            Ok(()) => Self::AsBefore,
            Err(Miss::Failed(_) | Miss::NotBegun(_)) => Self::Down,
            Err(Miss::Unseen(_)) => Self::Unseen,
        }
    }
}

/// Said before a wait of some seconds.
const LOOKING: &str = "Looking whether the coordinator stays up, which takes some seconds";

/// Said of what a step did if the coordinator was not seen afterwards.
const ONE_THAT_RUNS: &str = "Taking it back would stop a coordinator that may work, or start it \
                             again";

/// What a run needs.
pub struct Hands<'a> {
    /// The machine.
    pub act: &'a dyn Act,
    /// The time.
    pub clock: &'a dyn Clock,
    /// The keys of this run.
    pub keys: &'a Keys,
    /// Who makes the listings.
    pub market: &'a dyn Market,
    /// Whether the coordinator would come up again.
    pub comes_up: ComesUp<'a>,
    /// Tells the host how far it is.
    pub tell: &'a mut dyn FnMut(&str),
}

/// Does what the plan says and nothing else. `listings` are those that it leaves
/// alone, for the record.
///
/// Each step is probed once more just before its turn, and has to give what the
/// plan shows. Each change is written down before it is made.
///
/// # Errors
///
/// Says where it stopped. What was done until then is in the record.
pub fn apply(
    steps: &[Step],
    plan: &Plan,
    record: &mut Record,
    listings: &[Listing],
    hands: &mut Hands<'_>,
) -> Result<(), Stop> {
    let act = hands.act;
    // An uninstall that was stopped may have looked at them. It looks anew.
    record.elsewhere = None;
    // What the coordinator has not read yet, because its new start was left to a later change.
    let mut owed = Vec::new();
    for (at, planned) in plan.steps.iter().enumerate() {
        let rest = plan.steps[at + 1..].iter();
        let rest = rest.filter_map(|step| match &step.probe {
            Probe::Needed(changes) => Some(changes),
            _ => None,
        });
        let rest: Vec<&Change> = rest.flatten().collect();
        one(steps, planned, &rest, record, hands, &mut owed)?;
    }
    // What was missing for it came by itself, and no step of this run had to put it there.
    if let Some((step, _)) = owed.last().cloned() {
        (hands.tell)(LOOKING);
        let again = may_start_again(act.as_look(), &[], hands.comes_up);
        let again = again.map_err(|why| (why, Coordinator::AsBefore));
        let again = again.and_then(|()| {
            start_over(act, hands.clock).map_err(|miss| {
                // Something else than a look at it may have failed, a read of systemd's before
                // its new start for example. That does not say that it is down.
                let coordinator = match miss {
                    Miss::Failed(_) | Miss::NotBegun(_) => {
                        Coordinator::of(&stays_up(act.as_look(), hands.clock, NAME))
                    }
                    Miss::Unseen(_) => Coordinator::Unseen,
                };
                (miss.why(), coordinator)
            })
        });
        again.map_err(|(why, coordinator)| Stop::Failed {
            step,
            why,
            left: owed.iter().map(unread).collect(),
            coordinator,
        })?;
        set(record, &owed, State::Done);
    }
    // Every step of the plan was found satisfied.
    for step in &plan.steps {
        // Only the run that sent a listing saw whether it arrived. That the host keeps what is
        // there does not say so.
        let rows = record.changes.iter_mut();
        for row in rows.filter(|row| row.step == step.id && !row.is_listing()) {
            row.state = State::Done;
        }
    }
    for listing in listings {
        // One that is as the host wants it, and that no change here made, was there.
        let mut own = steps
            .iter()
            .filter(|step| step.listing.as_ref() == Some(listing));
        let is_made = own.any(|step| record.changes.iter().any(|row| row.step == step.id));
        record.add_listing(&Listing {
            created: listing.created && is_made,
            ..listing.clone()
        });
    }
    save(act, record, None)
}

/// Whether a change may have the coordinator start again. `false` says that it would not
/// come up yet, and that it will once `rest` is done too, which the same run does next.
fn starts_again(change: &Change, rest: &[&Change], hands: &Hands<'_>) -> Result<bool, HostError> {
    if !change.restarts() {
        return Ok(true);
    }
    let look = hands.act.as_look();
    let Err(why) = may_start_again(look, &[change], hands.comes_up) else {
        return Ok(true);
    };
    let mut all = vec![change];
    all.extend(rest);
    match !rest.is_empty() && may_start_again(look, &all, hands.comes_up).is_ok() {
        true => Ok(false),
        false => Err(HostError(why)),
    }
}

/// A change that a running coordinator has not read yet, with its step. Its row stays
/// [`State::Started`] until it has, so that a run which ends before that leaves the new start
/// to the next one.
type Owed = (String, Change);

/// Said of one if the run ends before the coordinator has read it.
fn unread((_, change): &Owed) -> String {
    format!(
        "{}: it was made, and stays. The coordinator may not have started again since, and the \
         next run of setup or repair sees to that",
        change.place()
    )
}

/// Sets the rows of these changes.
fn set(record: &mut Record, owed: &[Owed], state: State) {
    let rows = record.changes.iter_mut();
    let is_one = |row: &Row| {
        let mut owed = owed.iter();
        owed.any(|(step, change)| *step == row.step && *change == row.change)
    };
    for row in rows.filter(|row| is_one(row)) {
        row.state = state;
    }
}

/// Does one step of the plan. `rest` is what comes after it. `owed` is what earlier changes
/// left for the coordinator to read.
fn one(
    steps: &[Step],
    planned: &Planned,
    rest: &[&Change],
    record: &mut Record,
    hands: &mut Hands<'_>,
    owed: &mut Vec<Owed>,
) -> Result<(), Stop> {
    let Hands {
        act,
        clock,
        market,
        comes_up,
        ..
    } = *hands;
    let step = steps.iter().find(|step| step.id == planned.id);
    let step = step.ok_or_else(|| Stop::Changed(planned.id.clone()))?;
    match (step.probe)(act.as_look(), record) {
        now if now == planned.probe => {}
        // A step before it did it too: a coordinator that kept ending runs once
        // its settings are new.
        Probe::Satisfied if matches!(planned.probe, Probe::Needed(_)) => return Ok(()),
        _ => return Err(Stop::Changed(planned.id.clone())),
    }
    let Probe::Needed(changes) = &planned.probe else {
        return Ok(());
    };
    (hands.tell)(&planned.says);
    let earlier = record.changes.clone();
    let mut begun = Vec::new();
    let mut result: Result<(), Miss> = Ok(());
    for (at, change) in changes.iter().enumerate() {
        let rest: Vec<&Change> = changes[at + 1..]
            .iter()
            .chain(rest.iter().copied())
            .collect();
        let before = change.before(act.as_look());
        let before = before.and_then(|before| Ok((before, starts_again(change, &rest, hands)?)));
        let (before, starts_again) = match before {
            Ok(before) => before,
            Err(error) => {
                result = Err(error.into());
                break;
            }
        };
        begin(act, clock, record, planned, change)?;
        // Someone can have made it while it was written down.
        let before = change.before(act.as_look()).unwrap_or(before);
        begun.push((change, before));
        if starts_again && change.is_looked_at(before) {
            (hands.tell)(LOOKING);
        }
        result = match change {
            Change::Listing(offer) => match market.list(offer, hands.keys, act.as_look()) {
                Ok(notes) => {
                    notes.iter().for_each(|note| (hands.tell)(note));
                    Ok(())
                }
                Err(NotMade::Refused(why)) => {
                    // It is not there, so there is nothing to take back. What an
                    // earlier run may have left there stays on record.
                    begun.pop();
                    record.changes.clone_from(&earlier);
                    save(act, record, None)?;
                    Err(HostError(why).into())
                }
                Err(NotMade::Unclear(why)) => Err(HostError(why).into()),
            },
            Change::Installer(installer) => {
                let program = market.installer(&installer.marketplace, act.as_look());
                let of = (installer.marketplace.clone(), installer.key.clone());
                installer.make(act, clock, program, hands.keys.get(&of))
            }
            _ => change.make(act, clock, hands.keys, starts_again),
        };
        if let Err(Miss::NotBegun(_)) = &result {
            // There is nothing to take back here either.
            begun.pop();
            record.changes.clone_from(&earlier);
            save(act, record, None)?;
        }
        if result.is_err() {
            break;
        }
        if change.restarts() {
            match starts_again {
                true => set(record, &std::mem::take(owed), State::Done),
                false => owed.push((planned.id.clone(), (*change).clone())),
            }
        }
    }
    let mut made = begun.iter();
    let is_felt = made.any(|(change, before)| change.is_felt(*before));
    // That the changes were made does not say that the step is satisfied.
    // What an earlier run left as started is there too if it is.
    let result = result.and_then(|()| {
        mark(record, &planned.id, State::Done);
        match (step.probe)(act.as_look(), record) {
            Probe::Satisfied => Ok(()),
            Probe::Needed(_) => Err(HostError(
                "everything was done, and the machine does not show it".to_owned(),
            )
            .into()),
            Probe::Blocked(why) => Err(HostError(why).into()),
            // To take it back would stop the coordinator, or start it again, for nothing.
            Probe::Unknown(why) if is_felt => Err(Miss::Unseen(HostError(why))),
            Probe::Unknown(why) => Err(HostError(why).into()),
        }
    });
    if let Err(miss) = result {
        owed.retain(|(step, _)| *step != planned.id);
        // What this run did not come to is as far as it was.
        for row in record
            .changes
            .iter_mut()
            .filter(|row| row.step == planned.id)
        {
            let is_begun = begun.iter().any(|(change, _)| **change == row.change);
            let before = earlier.iter().find(|it| it.change == row.change);
            row.state = match before {
                Some(before) if !is_begun => before.state,
                _ => State::Started,
            };
        }
        let mut made = begun.iter();
        let was_up = made.any(|(_, before)| before.was_up());
        let mut look_again = || {
            (hands.tell)(LOOKING);
            // Any other was never started, or somebody stopped it.
            if was_up {
                start_again(act, NAME);
            }
            stays_up(act.as_look(), clock, NAME)
        };
        let failed = |why, left, coordinator| {
            Err(Stop::Failed {
                step: planned.id.clone(),
                why,
                left,
                coordinator,
            })
        };
        let miss = match miss {
            Miss::Failed(_) | Miss::NotBegun(_) => miss,
            Miss::Unseen(_) => match look_again() {
                // Every look was answered this time, so the step can be taken back after all.
                Err(down @ Miss::Failed(_)) => down,
                looked => {
                    let places = begun.iter().map(|(change, _)| change.place());
                    let left = places
                        .map(|place| format!("{place}: it was made, and stays. {ONE_THAT_RUNS}"))
                        .collect();
                    return failed(miss.why(), left, Coordinator::of(&looked));
                }
            },
        };
        let left = take_back(act, clock, comes_up, record, &planned.id, &begun, &earlier);
        // It started again with a new file, and once more with the old one.
        let coordinator = match was_up {
            true => Coordinator::of(&look_again()),
            false => Coordinator::AsBefore,
        };
        return failed(miss.why(), left, coordinator);
    }
    if let Some(listing) = &step.listing {
        // With the step, so that a later one that fails does not lose it.
        record.add_listing(listing);
    }
    set(record, owed, State::Started);
    save(act, record, Some(&planned.says))
}

/// Marks every change of a step.
fn mark(record: &mut Record, step: &str, state: State) {
    let rows = record.changes.iter_mut();
    for row in rows.filter(|row| row.step == step) {
        row.state = state;
    }
}

/// Writes a change down as started. One that is there already stays in its place
/// among the others, and so does a file of hostmux's own that is replaced. A new
/// one comes before the service, which an uninstall stops first, a key before the
/// settings that name it, and the user before both: an uninstall knows a key by its
/// owner's number, so the user has to go last.
fn begin(
    act: &dyn Act,
    clock: &dyn Clock,
    record: &mut Record,
    step: &Planned,
    change: &Change,
) -> Result<(), Stop> {
    let before = (record.changes.clone(), record.removed.clone());
    if let Some(text) = change.settings() {
        if let Some((last, _)) = record.last_text(SETTINGS) {
            let last = last.to_owned();
            record.keep_unnamed(&last, text, clock.now());
        }
    }
    let same = |row: &Row| row.step == step.id && row.change.is_in_place_of(change);
    let row = Row {
        step: step.id.clone(),
        change: change.clone(),
        state: State::Started,
        at: clock.now(),
        cannot_be_undone: step.cannot_be_undone.clone(),
    };
    match record.changes.iter().position(same) {
        Some(at) => record.changes[at] = row,
        None => {
            let is_key = matches!(change, Change::Key { .. });
            let is_user = matches!(change, Change::User { .. });
            let is_later = |row: &Row| match &row.change {
                Change::File { path, .. } => (is_key || is_user) && path == SETTINGS,
                Change::Key { .. } => is_user,
                other => matches!(other, Change::Service { .. }),
            };
            let at = match change {
                Change::Service { .. } => None,
                _ => record.changes.iter().position(is_later),
            };
            let at = at.unwrap_or(record.changes.len());
            record.changes.insert(at, row);
        }
    }
    if let Change::Key { marketplace, .. } = change {
        if let Ok(Found::File(file)) = act.find(SETTINGS) {
            let now = String::from_utf8_lossy(&file.bytes);
            record.keep_put_back(marketplace, &now, clock.now());
        }
    }
    save(act, record, None).inspect_err(|_| (record.changes, record.removed) = before)
}

fn place_of(record: &Record, step: &str, change: &Change) -> Option<usize> {
    let mut rows = record.changes.iter();
    rows.position(|row| row.step == step && row.change == *change)
}

fn save(act: &dyn Act, record: &Record, made: Option<&str>) -> Result<(), Stop> {
    record.save(act).map_err(|error| Stop::Unrecorded {
        why: error.0,
        made: made.map(str::to_owned),
    })
}

/// Undoes what this run did for a step that failed, so that the machine and the
/// record are as they were before it: `earlier` has the changes that were on record
/// then. Returns what is left, and why. That stays in the record.
fn take_back(
    act: &dyn Act,
    clock: &dyn Clock,
    comes_up: ComesUp<'_>,
    record: &mut Record,
    step: &str,
    begun: &[(&Change, Before)],
    earlier: &[Row],
) -> Vec<String> {
    let mut left = Vec::new();
    for (change, before) in begun.iter().rev() {
        let Some(at) = place_of(record, step, change) else {
            continue;
        };
        let row = record.changes[at].clone();
        let mut rows = earlier.iter();
        let earlier = rows.find(|it| it.step == step && it.change.is_in_place_of(change));
        let place = row.change.place();
        if let Some(why) = &row.cannot_be_undone {
            let how = match row.is_listing() {
                true => "which may be there",
                false => "perhaps half done",
            };
            left.push(format!("{place}, {how}: {why}"));
            continue;
        }
        let undone = match row.change.replaced() {
            // What setup had there before is still wanted.
            Some(old) => {
                let starts_again =
                    !old.restarts() || may_start_again(act.as_look(), &[&old], comes_up).is_ok();
                old.write_own(act, starts_again).map(|()| {
                    Some(Row {
                        change: old.settled(starts_again),
                        // It may have read the new one meanwhile.
                        state: match starts_again {
                            true => State::Done,
                            false => State::Started,
                        },
                        ..earlier.unwrap_or(&row).clone()
                    })
                })
            }
            None => {
                let undone = change.take_back(act, clock, before);
                undone.map(|undone| match undone {
                    Undone::Yes => earlier.cloned(),
                    Undone::Left(why) => {
                        left.push(format!("{place}: {why}"));
                        Some(row.clone())
                    }
                })
            }
        };
        match undone {
            Ok(Some(there)) if there == row => {}
            Ok(there) => {
                // What was there before can be what the host put there by hand, without a
                // marketplace that the row of the time before this step names.
                if let (Some(last), Some(text)) = (
                    earlier.and_then(|row| row.change.settings()),
                    there.as_ref().and_then(|row| row.change.settings()),
                ) {
                    record.keep_unnamed(last, text, clock.now());
                }
                match there {
                    Some(there) => record.changes[at] = there,
                    None => record.drop_change(at),
                }
                if let Err(error) = record.save(act) {
                    // It is undone. The next run finds nothing to undo.
                    left.push(format!("the record of {place}: {error}"));
                    return left;
                }
            }
            Err(error) => {
                left.push(format!("{place}: {error}"));
                // What it was built on stays under it.
                break;
            }
        }
    }
    left
}

/// Whether the machine may be taken out of use now.
pub type MayStop<'a> = &'a dyn Fn(&dyn Look) -> Result<(), String>;

/// What stays on the marketplaces, for the host.
pub type LookElsewhere<'a> = &'a dyn Fn(&dyn Look) -> Elsewhere;

/// Why an uninstall stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UninstallStop {
    /// Someone got a GPU while the service was being stopped. It runs again, or
    /// the text says that it does not.
    InUse(String),
    /// A change could not be undone. Nothing under it was touched.
    Failed {
        /// Where.
        place: String,
        /// What went wrong.
        why: String,
    },
}

/// Undoes the changes of these steps, from the last, and leaves the others and every listing.
/// Returns what is left, and why. That stays in the record.
///
/// # Errors
///
/// Says where it stopped. The record has what is still there.
pub fn undo_steps(
    record: &mut Record,
    steps: &BTreeSet<String>,
    hands: &mut Hands<'_>,
) -> Result<Vec<String>, UninstallStop> {
    let Hands { act, clock, .. } = *hands;
    let mut left = Vec::new();
    for at in (0..record.changes.len()).rev() {
        let row = record.changes[at].clone();
        if !steps.contains(&row.step) || row.is_listing() {
            continue;
        }
        let place = row.change.place();
        let failed = |error: HostError| UninstallStop::Failed {
            place: place.clone(),
            why: error.0,
        };
        if let Some(why) = &row.cannot_be_undone {
            left.push(format!("{place}, which cannot be undone: {why}"));
            continue;
        }
        (hands.tell)(&format!("Undoing {place}"));
        match row.change.undo(act, clock).map_err(failed)? {
            Undone::Yes => {
                record.drop_change(at);
                record.save(act).map_err(failed)?;
            }
            Undone::Left(why) => left.push(format!("{place}: {why}")),
        }
    }
    Ok(left)
}

/// What an uninstall would leave of what is on record, with the row's place in the record. What
/// cannot be undone at all, a listing and the coordinator's holds are told by themselves.
#[must_use]
pub fn stays(look: &dyn Look, record: &Record) -> BTreeMap<usize, Stays> {
    let mut fates = BTreeMap::new();
    let mut found = BTreeMap::new();
    for (at, row) in record.changes.iter().enumerate().rev() {
        if row.cannot_be_undone.is_some() || row.is_listing() {
            continue;
        }
        let stays = row
            .change
            .stays(look, &|path| *fates.get(path).unwrap_or(&Fate::Stays));
        let fate = stays.as_ref().map_or(Fate::Goes, Stays::fate);
        // An entry can go and leave the file that it is in.
        let path = match fate {
            Fate::Goes => row.change.takes(look),
            _ => row.change.path(),
        };
        if let Some(path) = path {
            fates.insert(path.to_owned(), fate);
        }
        // What a run that was stopped left beside a file or a configuration goes with it. It goes
        // too where it can hold a key or somebody else's settings and the thing itself stays.
        let beside = match (&row.change, fate) {
            (Change::Runtime { .. } | Change::Key { .. }, Fate::Stays) => Fate::Goes,
            _ => fate,
        };
        if let Some(path) = row.change.path() {
            fates.insert(format!("{path}{BESIDE}"), beside);
        }
        found.extend(stays.map(|stays| (at, stays)));
    }
    found
}

/// Why an uninstall could not go on from the coordinator's service, which it takes back before
/// anything else.
///
/// # Errors
///
/// Fails if systemd does not answer, or if nobody can tell whether the service's file is there.
pub fn keeps_its_service(look: &dyn Look, record: &Record) -> Result<Option<String>, HostError> {
    let is = look.service(NAME)?;
    let is_setups = record.has_unit();
    let was_enabled = match record.service(NAME) {
        Some(Change::Service { was_enabled, .. }) => *was_enabled && !is_setups,
        // It is taken back too if somebody started it again.
        _ => !(is_setups && (is.is_active || is.is_changing)),
    };
    if !is.is_enabled || was_enabled {
        return Ok(None);
    }
    match look.about(UNIT) {
        Ok(None) => Ok(Some(without_its_unit(look))),
        Ok(Some(_)) => Ok(None),
        Err(error) => Err(HostError(format!(
            "whether the service {NAME} can be taken back cannot be told. {UNIT}: {error}. Put \
             that right first: `ls -l {UNIT}` shows the file, or says that there is none, once it \
             is. Then uninstall again"
        ))),
    }
}

/// The coordinator's service, to be stopped whoever started it.
fn stopped() -> Change {
    Change::Service {
        name: NAME.to_owned(),
        was_enabled: false,
        was_active: false,
    }
}

/// Undoes every change in the record, from its end. Returns what is left,
/// and why.
///
/// The coordinator goes first. Where setup installed its service, it is stopped and does not
/// start with the machine any more, also if somebody else started it after an earlier uninstall
/// that was stopped: without its file it would go on, and nothing would start it again.
///
/// `may_stop` is asked again once the service has stopped, because someone can
/// get a GPU until then, or start an agent that asks for one. `elsewhere` is asked once in
/// each run, after the service has stopped, which can then make nothing new, and before the
/// keys go that it takes to look. Its answer is written down before anything else is undone.
///
/// # Errors
///
/// Says where it stopped. The record has what is still there.
pub fn undo(
    record: &mut Record,
    may_stop: MayStop<'_>,
    elsewhere: LookElsewhere<'_>,
    hands: &mut Hands<'_>,
) -> Result<Vec<String>, UninstallStop> {
    let Hands { act, clock, .. } = *hands;
    let mut left = Vec::new();
    let mut has_looked = false;
    let is_setups = record.has_unit();
    if is_setups && record.service(NAME).is_none() {
        let failed = |error: HostError| UninstallStop::Failed {
            place: stopped().place(),
            why: error.0,
        };
        let is = act.service(NAME).map_err(failed)?;
        if is.is_active || is.is_changing {
            // On record, so that a run that is stopped here goes on with it.
            record.changes.push(Row {
                step: SERVICE_STEP.to_owned(),
                change: stopped(),
                state: State::Started,
                at: clock.now(),
                cannot_be_undone: None,
            });
            record.save(act).map_err(failed)?;
        }
    }
    for at in (0..record.changes.len()).rev() {
        let mut row = record.changes[at].clone();
        if is_setups && matches!(&row.change, Change::Service { name, .. } if name == NAME) {
            row.change = stopped();
        }
        let place = row.change.place();
        let failed = |error: HostError| UninstallStop::Failed {
            place: place.clone(),
            why: error.0,
        };
        if !has_looked && !matches!(row.change, Change::Service { .. }) {
            (hands.tell)("Looking whether anything of hostmux stays on a marketplace");
            let found = elsewhere(act.as_look());
            // Now, too: whoever stops the run may never see its end.
            found.found.iter().for_each(|text| (hands.tell)(text));
            record.elsewhere = Some(found);
            has_looked = true;
            record.save(act).map_err(failed)?;
        }
        if let Some(why) = &row.cannot_be_undone {
            // The host is told of the listings that are there by themselves. It stays on
            // record until the end, so that a run that is stopped does not lose it.
            match (row.is_listing(), row.state) {
                (true, State::Done) => {}
                (true, State::Started) => left.push(format!(
                    "{place}, which may be there: setup sent it or was about to, and did not see \
                     what became of it. {why}"
                )),
                (false, _) => left.push(format!("{place}, which cannot be undone: {why}")),
            }
            continue;
        }
        // It is the coordinator's by now, and stays.
        if row.change != Change::Holds {
            (hands.tell)(&format!("Undoing {place}"));
        }
        let undone = row.change.undo(act, clock).map_err(failed)?;
        if matches!(row.change, Change::Service { .. }) {
            if let Err(why) = may_stop(act.as_look()) {
                let again = row.change.make(act, clock, hands.keys, true);
                return Err(UninstallStop::InUse(match again {
                    Ok(()) => format!("{why} The service was started again"),
                    Err(Miss::Failed(error) | Miss::NotBegun(error)) => format!(
                        "{why} The service was stopped for this and could not be started again: \
                         {error}"
                    ),
                    Err(Miss::Unseen(error)) => {
                        format!("{why} The service was started again, and {error}")
                    }
                }));
            }
        }
        match undone {
            Undone::Yes => {
                record.drop_change(at);
                record.save(act).map_err(failed)?;
            }
            Undone::Left(why) => left.push(format!("{place}: {why}")),
        }
    }
    let mut rows = record.changes.iter();
    if rows.all(|row| row.cannot_be_undone.is_some()) && !record.is_empty() {
        // The host is told of what stays. Nothing else is in it.
        record.changes.clear();
        record.listings.clear();
        record.elsewhere = None;
        record.removed.clear();
        record.save(act).map_err(|error| UninstallStop::Failed {
            place: record::FILE.to_owned(),
            why: error.0,
        })?;
    }
    Ok(left)
}
