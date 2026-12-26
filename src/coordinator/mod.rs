//! The one place on the machine that knows who holds each GPU.
//!
//! # How a double booking is kept out
//!
//! - **Written before done.** A hold is on disk before the first block is
//!   asked for, and on disk as granted before the caller hears of it. A release
//!   is on disk before the first block is removed.
//! - **One change at a time.** Everything that talks to a marketplace happens
//!   under one lock, `desk`, so that no answer is older than the last change.
//!   The state has a lock of its own, held only for moments, so that a slow
//!   marketplace never delays a reader. `desk` is always taken first.
//! - **Blocks follow the state.** What must be blocked on a marketplace is
//!   worked out from who holds what, and compared both ways with what the
//!   marketplace reports. A failure, a restart, a block that was lost and one
//!   that did not come off are all put right by comparing again.
//! - **A block is not taken off lightly.** Asking for a block and leaving one
//!   in place are two questions. A renter of a marketplace's own is a reason
//!   not to ask there for a block, and never a reason to remove one that
//!   another holder needs. A renter has gone once two looks that are a tick or
//!   more apart do not find them, nor any look between.

mod blocks;
pub mod book;
#[cfg(test)]
mod tests;
pub mod view;

use std::collections::BTreeSet;
use std::fmt;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use blocks::{Desk, Need};
use book::{Book, Hold, Kind, Phase, Proof, Rental, Sharing, Storage};
use view::{HoldView, View};

use crate::adapter::{Adapter, AdapterError, Observation};
use crate::clock::{Clock, Timestamp};
use crate::machine::{Machine, MachineError, Reading};
use crate::names::{Class, GpuId, Marketplace, REHEARSAL_HOLDER, Reference};

/// The host's choice of what an on-demand renter may do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Priority {
    /// A running renter keeps the GPU until they finish.
    #[default]
    NeverDisplace,
    /// An on-demand renter may take a GPU from an interruptible renter on
    /// another marketplace.
    #[cfg(feature = "priority")]
    OnDemandFirst,
}

impl Priority {
    const fn may_displace(self) -> bool {
        match self {
            Self::NeverDisplace => false,
            #[cfg(feature = "priority")]
            Self::OnDemandFirst => true,
        }
    }
}

/// Who is asking.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Caller {
    /// A cooperating marketplace's agent.
    Marketplace(Marketplace),
    /// The machine's owner, as root.
    Host,
}

impl Caller {
    const fn marketplace(&self) -> Option<&Marketplace> {
        match self {
            Self::Marketplace(name) => Some(name),
            Self::Host => None,
        }
    }

    const fn is_host(&self) -> bool {
        matches!(self, Self::Host)
    }
}

/// What a caller asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HoldRequest {
    /// The GPUs, all or none.
    pub gpus: BTreeSet<GpuId>,
    /// The disk its renter needs.
    pub disk_gb: u64,
    /// The caller's own reference.
    pub reference: Reference,
    /// The kind of renter.
    pub class: Class,
    /// Why it is asked for.
    pub kind: Kind,
    /// Whom a standing hold is for. Only the host names one.
    pub marketplace: Option<Marketplace>,
    /// How long a displaced renter may take to clear.
    pub wait: Duration,
}

/// What a rehearsal showed its caller, where that says more than the
/// coordinator can see.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// Every offer left and came back.
    Passed,
    /// One did not.
    Failed,
}

/// Why a request was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// This caller may not ask for that.
    Forbidden,
    /// The machine has no such GPU.
    UnknownGpu,
    /// Someone holds one of the GPUs.
    GpuHeld,
    /// A process is running on one of the GPUs.
    GpuBusy,
    /// Enough GPUs are idle, so nobody is displaced.
    IdleGpusAvailable,
    /// The displaced renter did not clear in time.
    DisplacementTimedOut,
    /// A marketplace could not be asked.
    MarketplaceUnavailable,
    /// A marketplace did not confirm its block.
    BlockUnconfirmed,
    /// The last rehearsal failed.
    SharingFailed,
    /// The hold with this reference is the caller's, and another marketplace's
    /// renter was seen on it.
    HoldConflicted,
    /// The caller left before it had an answer.
    CallerGone,
    /// The caller already uses this reference for something else.
    ReferenceInUse,
    /// The same request is still being worked on.
    InProgress,
    /// The caller has no such hold.
    UnknownHold,
    /// Only a rehearsal has an outcome.
    NotARehearsal,
    /// The GPUs cannot be read.
    MachineUnreadable,
    /// The state could not be written down, so nothing was done.
    StorageFailed,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Forbidden => "this caller may not do that",
            Self::UnknownGpu => "the machine has no such GPU",
            Self::GpuHeld => "a requested GPU is held",
            Self::GpuBusy => "a process is running on a requested GPU",
            Self::IdleGpusAvailable => {
                "enough GPUs are idle: ask for those before one that has a renter"
            }
            Self::DisplacementTimedOut => "the displaced renter did not clear in time",
            Self::MarketplaceUnavailable => {
                "a marketplace on this machine cannot be asked, so no block can be confirmed"
            }
            Self::BlockUnconfirmed => "a block was not confirmed",
            Self::SharingFailed => "the last rehearsal failed: holds wait until one passes",
            Self::HoldConflicted => {
                "this hold is the caller's, and another marketplace's renter was seen on it"
            }
            Self::CallerGone => "the caller closed its side, or sent more, before the answer",
            Self::ReferenceInUse => "this reference names a hold with other terms",
            Self::InProgress => "this hold is still being made",
            Self::UnknownHold => "there is no such hold",
            Self::NotARehearsal => "only a rehearsal's hold is released with an outcome",
            Self::MachineUnreadable => "the machine's GPUs cannot be read",
            Self::StorageFailed => "the coordinator cannot write to its directory",
        })
    }
}

impl std::error::Error for Refusal {}

/// Something the host should know. It goes to the service's log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Alert {
    /// Two marketplaces have a renter on one GPU.
    DoubleBooking {
        /// The GPU.
        gpu: GpuId,
        /// The two marketplaces, the earlier holder first.
        marketplaces: [Marketplace; 2],
    },
    /// Holds are refused because of this marketplace.
    Unhealthy {
        /// The marketplace.
        marketplace: Marketplace,
        /// What it answered.
        error: AdapterError,
    },
    /// The marketplace is well again.
    Recovered(Marketplace),
    /// The GPUs cannot be read, so holds are refused.
    MachineUnreadable(MachineError),
    /// The GPUs can be read again.
    MachineRecovered,
    /// A GPU that someone has is no longer on the machine.
    GpuGone {
        /// The GPU.
        gpu: GpuId,
        /// The hold on it, or the marketplace whose renter is on it.
        had_by: String,
        /// A marketplace that should block it does not show the block any more,
        /// and that stops every new request.
        stops_requests: bool,
    },
    /// The state could not be written down.
    StorageFailed(String),
    /// A hold was released and the marketplace still reports its GPUs blocked.
    StillBlocked(Marketplace),
    /// The last run recorded renters on a marketplace that is not watched any
    /// more. They are not followed.
    Unwatched(Marketplace),
}

impl fmt::Display for Alert {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DoubleBooking {
                gpu,
                marketplaces: [first, second],
            } => write!(
                f,
                "DOUBLE BOOKING: {gpu} is held by {first} and {second} has a renter on it"
            ),
            Self::Unhealthy { marketplace, error } => {
                write!(f, "holds are refused because of {marketplace}: {error}")
            }
            Self::Recovered(marketplace) => write!(f, "{marketplace} is well again"),
            Self::MachineUnreadable(error) => {
                write!(
                    f,
                    "holds are refused because the GPUs cannot be read: {error}"
                )
            }
            Self::MachineRecovered => f.write_str("the GPUs can be read again"),
            Self::GpuGone {
                gpu,
                had_by,
                stops_requests,
            } => {
                write!(
                    f,
                    "{gpu} has gone from the machine and {had_by} still has it"
                )?;
                if *stops_requests {
                    write!(
                        f,
                        ". It cannot be blocked elsewhere any more, so every new request is \
                         refused until {had_by} gives it up"
                    )?;
                }
                Ok(())
            }
            Self::StorageFailed(error) => write!(f, "the state cannot be written: {error}"),
            Self::StillBlocked(marketplace) => {
                write!(f, "{marketplace} still reports a released GPU as blocked")
            }
            Self::Unwatched(marketplace) => write!(
                f,
                "{marketplace} had a renter here and is no longer watched"
            ),
        }
    }
}

/// Where alerts go. It must not wait on anything: the coordinator calls it
/// while it works.
pub trait Alerts: Send + Sync {
    /// Passes one alert on.
    fn raise(&self, alert: &Alert);
}

/// What is wrong with one watched marketplace now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Trouble {
    /// From its health check or its last observation.
    look: Option<AdapterError>,
    /// From the last block or unblock.
    act: Option<AdapterError>,
}

impl Trouble {
    const fn is_any(&self) -> bool {
        self.look.is_some() || self.act.is_some()
    }
}

struct State {
    book: Book,
    /// The kept book is not this one.
    unsaved: bool,
    reading: Reading,
    machine_error: Option<MachineError>,
    /// One for each adapter.
    troubles: Vec<Trouble>,
    /// For each adapter, the GPUs whose block should have appeared by now.
    overdue: Vec<BTreeSet<GpuId>>,
    /// The lost GPUs and double rentals that the host has been told of and that
    /// are still so.
    told: Vec<Alert>,
    /// Why the last save failed, if it did.
    storage_error: Option<String>,
    version: u64,
}

impl State {
    fn holds_on<'a>(&'a self, gpu: &'a GpuId) -> impl Iterator<Item = &'a Hold> {
        self.book
            .holds
            .iter()
            .filter(move |hold| hold.gpus.contains(gpu))
    }

    /// The renters that the last look found.
    fn renters(&self) -> impl Iterator<Item = &Rental> {
        self.book.rentals.iter().filter(|rental| !rental.missed)
    }

    fn rentals_on<'a>(&'a self, gpu: &'a GpuId) -> impl Iterator<Item = &'a Rental> {
        self.renters().filter(move |rental| rental.gpu == *gpu)
    }

    fn hold(&self, id: &str) -> Option<&Hold> {
        self.book.holds.iter().find(|hold| hold.id == id)
    }

    /// Until when this hold's agent has to give way, if anyone is waiting for
    /// its GPUs. With several waiting it is the earliest.
    fn reclaim_by(&self, hold: &Hold) -> Option<Timestamp> {
        if hold.phase == Phase::Pending || hold.kind == Kind::Standing {
            return None;
        }
        self.book
            .holds
            .iter()
            .filter(|other| !other.displacing.is_disjoint(&hold.gpus))
            .filter_map(|other| other.waits_until)
            .min()
    }

    fn show(&self, hold: &Hold) -> HoldView {
        HoldView::new(hold, self.reclaim_by(hold))
    }
}

/// What the machine and every marketplace said at one moment.
struct Seen {
    /// When the reading began, by the clock's `elapsed`.
    since: Duration,
    machine: Result<Reading, MachineError>,
    adapters: Vec<Result<Observation, AdapterError>>,
}

enum Verdict {
    Clear,
    /// A displaced renter has not cleared yet.
    Waiting,
    Refused(Refusal),
}

/// The parts a coordinator works with.
pub struct Parts {
    /// The machine.
    pub machine: Arc<dyn Machine>,
    /// The watched marketplaces.
    pub adapters: Vec<Arc<dyn Adapter>>,
    /// The cooperating marketplaces.
    pub cooperating: Vec<Marketplace>,
    /// The time.
    pub clock: Arc<dyn Clock>,
    /// Where the book is kept.
    pub storage: Box<dyn Storage>,
    /// Who hears of trouble.
    pub alerts: Arc<dyn Alerts>,
    /// The host's setting.
    pub priority: Priority,
}

/// How often [`Coordinator::tick`] is to be called.
pub const TICK: Duration = Duration::from_secs(5);

/// How often a hold that displaces a renter looks whether they have gone.
const DISPLACEMENT_POLL: Duration = Duration::from_secs(2);

/// Keeps one holder per GPU.
pub struct Coordinator {
    parts: Parts,
    everyone: Vec<Marketplace>,
    desk: Mutex<Desk>,
    state: Mutex<State>,
    changed: Condvar,
    /// The requests that wait for the desk or work at it, so that asking again
    /// meanwhile is answered at once.
    asking: Mutex<BTreeSet<(Marketplace, Reference)>>,
}

/// One request's entry in `asking`.
struct Asking<'a> {
    coordinator: &'a Coordinator,
    key: (Marketplace, Reference),
}

impl Drop for Asking<'_> {
    fn drop(&mut self) {
        self.coordinator.asking().remove(&self.key);
    }
}

/// A thread that panicked while it held a lock may have left a change half
/// made. The release build ends the process at the panic itself.
const POISONED: &str = "no thread panics while it holds the coordinator's state";

impl Coordinator {
    /// Takes up the book of the last run and brings every marketplace in line
    /// with it.
    ///
    /// A hold that was still pending was never granted, so it is dropped and
    /// its blocks are removed.
    #[must_use]
    pub fn start(parts: Parts, mut book: Book) -> Self {
        book.holds.retain(|hold| hold.phase == Phase::Granted);
        let watched: Vec<Marketplace> = parts
            .adapters
            .iter()
            .map(|adapter| adapter.marketplace().clone())
            .collect();
        let mut unwatched = BTreeSet::new();
        book.rentals.retain(|rental| {
            let known = watched.contains(&rental.marketplace);
            if !known {
                unwatched.insert(rental.marketplace.clone());
            }
            known
        });
        // When they were first missed is not known by this process's clock.
        let now = parts.clock.elapsed();
        for rental in &mut book.rentals {
            rental.missed_at = now;
        }
        for marketplace in unwatched {
            parts.alerts.raise(&Alert::Unwatched(marketplace));
        }

        let mut everyone = [parts.cooperating.clone(), watched].concat();
        everyone.sort();
        let count = parts.adapters.len();
        let coordinator = Self {
            parts,
            everyone,
            desk: Mutex::new(Desk::new(count)),
            state: Mutex::new(State {
                book,
                unsaved: true,
                reading: Reading::default(),
                machine_error: None,
                troubles: vec![Trouble::default(); count],
                overdue: vec![BTreeSet::new(); count],
                told: Vec::new(),
                storage_error: None,
                version: 0,
            }),
            changed: Condvar::new(),
            asking: Mutex::default(),
        };
        coordinator.tick();
        coordinator
    }

    fn desk(&self) -> MutexGuard<'_, Desk> {
        self.desk.lock().expect(POISONED)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect(POISONED)
    }

    fn asking(&self) -> MutexGuard<'_, BTreeSet<(Marketplace, Reference)>> {
        self.asking.lock().expect(POISONED)
    }

    /// Looks at the machine and at every marketplace, and puts right what does
    /// not agree: blocks a GPU everywhere else once a renter is seen on it,
    /// unblocks it once they are gone, and tries again what failed.
    pub fn tick(&self) {
        let mut desk = self.desk();
        let seen = self.look(&mut desk);
        {
            let mut state = self.state();
            self.absorb(&mut state, &seen);
            if state.unsaved {
                // A failure is raised where it happens and tried again at the
                // next tick.
                let _ = self.save(&mut state);
            }
            if !state.unsaved && state.book.holds.iter().any(|hold| hold.abandoned) {
                // The disk now has them as pending, which is as good as gone.
                state.book.holds.retain(|hold| !hold.abandoned);
                let _ = self.save(&mut state);
            }
            self.announce(&mut state);
        }
        self.settle(&mut desk);
    }

    /// Reads everything. This is slow, so the state is not locked meanwhile.
    fn look(&self, desk: &mut Desk) -> Seen {
        let seen = Seen {
            since: self.parts.clock.elapsed(),
            machine: self.parts.machine.read(),
            adapters: self
                .parts
                .adapters
                .iter()
                .map(|adapter| adapter.health().and_then(|()| adapter.observe()))
                .collect(),
        };
        desk.hear(&seen.adapters);
        seen
    }

    /// Takes what was seen into the state. A marketplace that could not be
    /// read keeps the renters it had. One that no longer reports a renter keeps
    /// their GPU blocked elsewhere until a look a tick later says the same, so
    /// that a wrong answer that lasts a moment takes no block off.
    fn absorb(&self, state: &mut State, seen: &Seen) {
        let now = self.parts.clock.now();
        let elapsed = self.parts.clock.elapsed();
        let since = seen.since;
        match &seen.machine {
            Ok(reading) => {
                if state.machine_error.take().is_some() {
                    self.parts.alerts.raise(&Alert::MachineRecovered);
                }
                state.reading = reading.clone();
            }
            Err(error) => {
                if state.machine_error.is_none() {
                    let alert = Alert::MachineUnreadable(error.clone());
                    self.parts.alerts.raise(&alert);
                }
                state.machine_error = Some(error.clone());
            }
        }

        for (index, seen) in seen.adapters.iter().enumerate() {
            let marketplace = self.parts.adapters[index].marketplace();
            self.note(state, index, |trouble| {
                trouble.look = seen.as_ref().err().cloned()
            });
            let Ok(seen) = seen else { continue };
            let mut has_changed = false;
            state.book.rentals.retain_mut(|rental| {
                if rental.marketplace != *marketplace {
                    return true;
                }
                let was_missed = rental.missed;
                rental.missed = !seen.rentals.contains_key(&rental.gpu);
                if rental.missed && !was_missed {
                    rental.missed_at = elapsed;
                }
                let has_gone = rental.missed && since >= rental.missed_at + TICK;
                has_changed |= has_gone || rental.missed != was_missed;
                !has_gone
            });
            state.unsaved |= has_changed;
            for (gpu, class) in &seen.rentals {
                let known = state
                    .book
                    .rentals
                    .iter_mut()
                    .find(|rental| rental.marketplace == *marketplace && rental.gpu == *gpu);
                match known {
                    Some(rental) => {
                        state.unsaved |= rental.class != *class;
                        rental.class = *class;
                    }
                    None => {
                        state.book.rentals.push(Rental {
                            marketplace: marketplace.clone(),
                            gpu: gpu.clone(),
                            class: *class,
                            since: now,
                            missed: false,
                            missed_at: Duration::ZERO,
                        });
                        state.unsaved = true;
                    }
                }
            }
        }
        self.find_conflicts(state);
    }

    /// Finds the GPUs that two marketplaces have a renter on, and the ones that
    /// have gone while someone has them. The host is told of each once, for as
    /// long as it is so.
    fn find_conflicts(&self, state: &mut State) {
        let now = self.parts.clock.now();
        let State {
            book,
            reading,
            machine_error,
            overdue,
            told,
            unsaved,
            ..
        } = state;
        let mut wrong = Vec::new();
        let mut raise = |alert: Alert| {
            // That a lost GPU no longer stops requests is told by the
            // marketplace's recovery.
            let is_told = told.contains(&alert)
                || matches!(&alert, Alert::GpuGone { gpu, had_by, .. }
                if told.contains(&Alert::GpuGone {
                    gpu: gpu.clone(),
                    had_by: had_by.clone(),
                    stops_requests: true,
                }));
            if !is_told && !wrong.contains(&alert) {
                self.parts.alerts.raise(&alert);
            }
            wrong.push(alert);
        };
        let has_gone = |gpu: &GpuId| {
            machine_error.is_none() && !reading.gpus.iter().any(|known| known.id == *gpu)
        };
        let stops_requests = |gpu: &GpuId| overdue.iter().any(|gpus| gpus.contains(gpu));
        let renters: Vec<&Rental> = book.rentals.iter().filter(|seen| !seen.missed).collect();
        for hold in &mut book.holds {
            if hold.phase == Phase::Pending {
                continue;
            }
            for rental in &renters {
                if hold.gpus.contains(&rental.gpu) && hold.marketplace != rental.marketplace {
                    if hold.conflict_since.is_none() {
                        hold.conflict_since = Some(now);
                        *unsaved = true;
                    }
                    raise(Alert::DoubleBooking {
                        gpu: rental.gpu.clone(),
                        marketplaces: [hold.marketplace.clone(), rental.marketplace.clone()],
                    });
                }
            }
            for gpu in hold.gpus.iter().filter(|gpu| has_gone(gpu)) {
                raise(Alert::GpuGone {
                    gpu: gpu.clone(),
                    had_by: hold.id.clone(),
                    stops_requests: stops_requests(gpu),
                });
            }
        }
        for (index, first) in renters.iter().enumerate() {
            if has_gone(&first.gpu) {
                raise(Alert::GpuGone {
                    gpu: first.gpu.clone(),
                    had_by: first.marketplace.to_string(),
                    stops_requests: stops_requests(&first.gpu),
                });
            }
            for second in &renters[index + 1..] {
                if first.gpu == second.gpu {
                    raise(Alert::DoubleBooking {
                        gpu: first.gpu.clone(),
                        marketplaces: [first.marketplace.clone(), second.marketplace.clone()],
                    });
                }
            }
        }
        // While the GPUs cannot be read, nothing says that one came back.
        if machine_error.is_some() {
            told.retain(|alert| matches!(alert, Alert::GpuGone { .. }));
            told.append(&mut wrong);
        } else {
            *told = wrong;
        }
    }

    /// Records what is wrong with a marketplace, and tells the host when that
    /// starts, changes or ends.
    fn note(&self, state: &mut State, index: usize, change: impl FnOnce(&mut Trouble)) {
        let trouble = &mut state.troubles[index];
        let before = trouble.clone();
        change(trouble);
        if *trouble == before {
            return;
        }
        let marketplace = self.parts.adapters[index].marketplace().clone();
        self.parts
            .alerts
            .raise(&match trouble.look.as_ref().or(trouble.act.as_ref()) {
                Some(error) => Alert::Unhealthy {
                    marketplace,
                    error: error.clone(),
                },
                None => Alert::Recovered(marketplace),
            });
    }

    fn save(&self, state: &mut State) -> Result<(), Refusal> {
        match self.parts.storage.save(&state.book) {
            Ok(()) => {
                state.unsaved = false;
                state.storage_error = None;
                Ok(())
            }
            Err(error) => {
                // The file may be the old one or the new one: write it again.
                state.unsaved = true;
                let why = error.to_string();
                if state.storage_error.as_ref() != Some(&why) {
                    self.parts.alerts.raise(&Alert::StorageFailed(why.clone()));
                    state.storage_error = Some(why);
                }
                Err(Refusal::StorageFailed)
            }
        }
    }

    /// Tells everyone who is waiting that something may have changed.
    fn announce(&self, state: &mut State) {
        state.version += 1;
        self.changed.notify_all();
    }

    /// Brings every marketplace's blocks in line with the state. Every one is
    /// tried, whatever the others answer.
    fn settle(&self, desk: &mut Desk) -> bool {
        let mut settled = true;
        for index in 0..self.parts.adapters.len() {
            let adapter = &*self.parts.adapters[index];
            let need = Need::of(&self.state(), adapter.marketplace(), adapter.scope());
            let result = desk.settle(index, adapter, &need);
            settled &= result.is_ok();
            let mut state = self.state();
            let overdue = desk.overdue(index, &need);
            if state.overdue[index] != overdue {
                state.overdue[index] = overdue;
                self.find_conflicts(&mut state);
            }
            let before = state.troubles[index].clone();
            self.note(&mut state, index, |trouble| trouble.act = result.err());
            if state.troubles[index] != before {
                self.announce(&mut state);
            }
        }
        settled
    }

    /// Whether a block that should have appeared by now is still not there.
    /// Nothing can be granted until it is.
    fn is_overdue(&self, desk: &Desk, state: &State) -> bool {
        self.parts
            .adapters
            .iter()
            .enumerate()
            .any(|(index, adapter)| {
                let need = Need::of(state, adapter.marketplace(), adapter.scope());
                !desk.overdue(index, &need).is_empty()
            })
    }

    /// Asks for GPUs. The answer is the hold, or a refusal after which nothing
    /// is held and nothing stays blocked for it.
    ///
    /// Asking again with the same reference and terms gives the same hold, so a
    /// caller that lost the answer can ask again.
    ///
    /// # Errors
    ///
    /// Says why the GPUs were not granted.
    pub fn create_hold(&self, caller: &Caller, request: &HoldRequest) -> Result<HoldView, Refusal> {
        self.create_hold_while(caller, request, &|| true)
    }

    /// Asks for GPUs on behalf of a caller that may leave while it waits. One
    /// that has left is granted nothing, since nobody would know of the hold.
    ///
    /// `present` is asked while the state is locked, so it must answer at once.
    ///
    /// # Errors
    ///
    /// Says why the GPUs were not granted.
    pub fn create_hold_while(
        &self,
        caller: &Caller,
        request: &HoldRequest,
        present: &dyn Fn() -> bool,
    ) -> Result<HoldView, Refusal> {
        let holder = holder(caller, request, &self.everyone)?;
        // Asking again must not wait for the desk, or a caller that asks often
        // could not get through to release anything.
        if let Some(known) = self.known(&holder, request)? {
            return Ok(known);
        }
        let _asking = self.enter(&holder, request)?;
        let mut desk = self.desk();
        if let Some(known) = self.known(&holder, request)? {
            return Ok(known);
        }
        if !present() {
            return Err(Refusal::CallerGone);
        }

        // Step 1: refuse if any of the GPUs is held or in use.
        let seen = self.look(&mut desk);
        let admitted = {
            let mut state = self.state();
            self.absorb(&mut state, &seen);
            let admitted = self
                .admit(&state, &seen, &holder, request)
                .and_then(|displacing| {
                    // Nobody makes way for a hold that cannot be granted.
                    if !displacing.is_empty() && self.is_overdue(&desk, &state) {
                        return Err(Refusal::BlockUnconfirmed);
                    }
                    Ok(displacing)
                })
                .and_then(|displacing| match present() {
                    true => Ok(displacing),
                    false => Err(Refusal::CallerGone),
                })
                .and_then(|displacing| self.record(&mut state, &holder, request, displacing));
            self.announce(&mut state);
            admitted
        };
        let id = match admitted {
            Ok(id) => id,
            Err(refusal) => {
                // What was just seen may still call for a block elsewhere.
                self.settle(&mut desk);
                return Err(refusal);
            }
        };

        let deadline = self.parts.clock.elapsed() + request.wait;
        loop {
            // Step 2: block the GPUs on every watched marketplace.
            let blocked = self.settle(&mut desk);
            // Step 3: read again what they report and what is running.
            let seen = self.look(&mut desk);
            // Step 4: grant, or undo.
            let verdict = {
                let mut state = self.state();
                self.absorb(&mut state, &seen);
                match self.judge(&state, &seen, &id) {
                    // Losing the race explains a failed block better than the
                    // failure does.
                    Verdict::Clear | Verdict::Waiting if !blocked => {
                        Verdict::Refused(Refusal::BlockUnconfirmed)
                    }
                    Verdict::Clear | Verdict::Waiting if !present() => {
                        Verdict::Refused(Refusal::CallerGone)
                    }
                    Verdict::Clear => match self.grant(&mut state, &id) {
                        Ok(view) => return Ok(view),
                        Err(refusal) => Verdict::Refused(refusal),
                    },
                    other => other,
                }
            };
            match verdict {
                Verdict::Refused(refusal) => {
                    self.undo(&mut desk, &id, refusal);
                    return Err(refusal);
                }
                _ if self.parts.clock.elapsed() >= deadline => {
                    self.undo(&mut desk, &id, Refusal::DisplacementTimedOut);
                    return Err(Refusal::DisplacementTimedOut);
                }
                _ => {}
            }
            // The renter that has to clear may be another caller's hold, whose
            // release needs the desk.
            drop(desk);
            self.parts.clock.sleep(DISPLACEMENT_POLL);
            desk = self.desk();
        }
    }

    /// Notes that this request is being worked on, unless it already is.
    fn enter(&self, holder: &Marketplace, request: &HoldRequest) -> Result<Asking<'_>, Refusal> {
        let key = (holder.clone(), request.reference.clone());
        if !self.asking().insert(key.clone()) {
            return Err(Refusal::InProgress);
        }
        Ok(Asking {
            coordinator: self,
            key,
        })
    }

    /// The hold this holder already has under the request's reference.
    fn known(
        &self,
        holder: &Marketplace,
        request: &HoldRequest,
    ) -> Result<Option<HoldView>, Refusal> {
        let state = self.state();
        let Some(hold) = state
            .book
            .holds
            .iter()
            .find(|hold| hold.marketplace == *holder && hold.reference == request.reference)
        else {
            return Ok(None);
        };
        let same = hold.gpus == request.gpus
            && hold.disk_gb == request.disk_gb
            && hold.class == request.class
            && hold.kind == request.kind;
        match (same, hold.phase) {
            (false, _) => Err(Refusal::ReferenceInUse),
            (true, Phase::Pending) if hold.abandoned => Err(Refusal::StorageFailed),
            (true, Phase::Pending) => Err(Refusal::InProgress),
            // Whoever asks may be about to start a renter on it.
            (true, Phase::Granted) if hold.conflict_since.is_some() => Err(Refusal::HoldConflicted),
            (true, Phase::Granted) => Ok(Some(state.show(hold))),
        }
    }

    /// Whether the request can be tried, and whose GPUs it would have to take.
    fn admit(
        &self,
        state: &State,
        seen: &Seen,
        holder: &Marketplace,
        request: &HoldRequest,
    ) -> Result<BTreeSet<GpuId>, Refusal> {
        if state.book.sharing.state == Proof::Failed && request.kind != Kind::Rehearsal {
            return Err(Refusal::SharingFailed);
        }
        let Ok(reading) = &seen.machine else {
            return Err(Refusal::MachineUnreadable);
        };
        let known = |id: &GpuId| reading.gpus.iter().any(|gpu| gpu.id == *id);
        if request.gpus.is_empty() || !request.gpus.iter().all(known) {
            return Err(Refusal::UnknownGpu);
        }
        if seen.adapters.iter().any(Result::is_err) {
            return Err(Refusal::MarketplaceUnavailable);
        }

        // Without time for a renter to clear, nobody is asked to.
        let may_displace = self.parts.priority.may_displace()
            && !request.wait.is_zero()
            && request.class == Class::OnDemand
            && request.kind == Kind::Renter;
        let yields = |marketplace: &Marketplace, class: Class| {
            may_displace && class == Class::Interruptible && marketplace != holder
        };
        let mut displacing = BTreeSet::new();
        for gpu in &request.gpus {
            for hold in state.holds_on(gpu) {
                if hold.kind == Kind::Standing && hold.phase == Phase::Granted {
                    // Kept for this very marketplace, and it asks to use it.
                    if hold.marketplace != *holder || request.kind != Kind::Renter {
                        return Err(Refusal::GpuHeld);
                    }
                } else if hold.phase == Phase::Granted && yields(&hold.marketplace, hold.class) {
                    displacing.insert(gpu.clone());
                } else {
                    return Err(Refusal::GpuHeld);
                }
            }
            for rental in state.rentals_on(gpu) {
                if !yields(&rental.marketplace, rental.class) {
                    return Err(Refusal::GpuHeld);
                }
                displacing.insert(gpu.clone());
            }
            if reading.busy.contains(gpu) && !displacing.contains(gpu) {
                return Err(Refusal::GpuBusy);
            }
        }
        if !displacing.is_empty() {
            let idle = reading
                .gpus
                .iter()
                .filter(|gpu| {
                    !request.gpus.contains(&gpu.id)
                        && !reading.busy.contains(&gpu.id)
                        && state.rentals_on(&gpu.id).next().is_none()
                        && state
                            .holds_on(&gpu.id)
                            .all(|hold| hold.kind == Kind::Standing && hold.marketplace == *holder)
                })
                .count();
            if idle >= displacing.len() {
                return Err(Refusal::IdleGpusAvailable);
            }
        }
        Ok(displacing)
    }

    /// Writes the hold down as pending, before anything is blocked for it.
    fn record(
        &self,
        state: &mut State,
        holder: &Marketplace,
        request: &HoldRequest,
        displacing: BTreeSet<GpuId>,
    ) -> Result<String, Refusal> {
        let now = self.parts.clock.now();
        let count = state.book.counts.entry(holder.clone()).or_default();
        *count += 1;
        let id = format!("{holder}-{count}");
        state.book.holds.push(Hold {
            id: id.clone(),
            marketplace: holder.clone(),
            reference: request.reference.clone(),
            gpus: request.gpus.clone(),
            disk_gb: request.disk_gb,
            class: request.class,
            kind: request.kind,
            phase: Phase::Pending,
            since: now,
            conflict_since: None,
            abandoned: false,
            waits_until: (!displacing.is_empty()).then(|| now.plus(request.wait)),
            displacing,
        });
        if let Err(refusal) = self.save(state) {
            state.book.holds.pop();
            return Err(refusal);
        }
        Ok(id)
    }

    /// Whether the GPUs of a pending hold are its holder's alone.
    fn judge(&self, state: &State, seen: &Seen, id: &str) -> Verdict {
        let Some(hold) = state.hold(id) else {
            return Verdict::Refused(Refusal::UnknownHold);
        };
        let Ok(reading) = &seen.machine else {
            return Verdict::Refused(Refusal::MachineUnreadable);
        };
        // It may have failed while this hold waited for a renter to clear.
        if state.book.sharing.state == Proof::Failed && hold.kind != Kind::Rehearsal {
            return Verdict::Refused(Refusal::SharingFailed);
        }
        let mut waiting = false;
        for gpu in &hold.gpus {
            let displacing = hold.displacing.contains(gpu);
            if !reading.gpus.iter().any(|known| known.id == *gpu) {
                return Verdict::Refused(Refusal::UnknownGpu);
            }
            for rental in state.rentals_on(gpu) {
                if !displacing || rental.class == Class::OnDemand {
                    return Verdict::Refused(Refusal::GpuHeld);
                }
                waiting = true;
            }
            let mut others = state
                .holds_on(gpu)
                .filter(|other| other.id != hold.id && other.kind != Kind::Standing);
            if others.next().is_some() {
                if !displacing {
                    return Verdict::Refused(Refusal::GpuHeld);
                }
                waiting = true;
            }
            if reading.busy.contains(gpu) {
                if !displacing {
                    return Verdict::Refused(Refusal::GpuBusy);
                }
                waiting = true;
            }
        }
        for (adapter, seen) in self.parts.adapters.iter().zip(&seen.adapters) {
            let Ok(seen) = seen else {
                return Verdict::Refused(Refusal::MarketplaceUnavailable);
            };
            let confirmed =
                hold.marketplace == *adapter.marketplace() || hold.gpus.is_subset(&seen.blocked);
            if !confirmed {
                if hold.displacing.is_empty() {
                    return Verdict::Refused(Refusal::BlockUnconfirmed);
                }
                waiting = true;
            }
        }
        if waiting {
            Verdict::Waiting
        } else {
            Verdict::Clear
        }
    }

    /// Writes the grant down. Only then may the caller hear of it.
    fn grant(&self, state: &mut State, id: &str) -> Result<HoldView, Refusal> {
        let now = self.parts.clock.now();
        let at = state
            .book
            .holds
            .iter()
            .position(|hold| hold.id == id)
            .ok_or(Refusal::UnknownHold)?;
        let pending = state.book.holds[at].clone();
        let hold = &mut state.book.holds[at];
        hold.phase = Phase::Granted;
        hold.since = now;
        hold.displacing.clear();
        hold.waits_until = None;
        if let Err(refusal) = self.save(state) {
            state.book.holds[at] = pending;
            return Err(refusal);
        }
        self.announce(state);
        Ok(state.show(&state.book.holds[at]))
    }

    /// Takes a hold that was not granted out of the state and removes its
    /// blocks. What cannot be removed now is tried again at every tick.
    ///
    /// If the grant could not be written down, the disk may have it all the
    /// same, and a restart would then take the hold up. So its blocks stay
    /// until the disk is known not to have it.
    fn undo(&self, desk: &mut Desk, id: &str, refusal: Refusal) {
        {
            let mut state = self.state();
            let Some(at) = state.book.holds.iter().position(|hold| hold.id == id) else {
                return;
            };
            if refusal == Refusal::StorageFailed && self.save(&mut state).is_err() {
                let hold = &mut state.book.holds[at];
                hold.abandoned = true;
                hold.displacing.clear();
                hold.waits_until = None;
                self.announce(&mut state);
                return;
            }
            let hold = state.book.holds.remove(at);
            let block_failed = matches!(
                refusal,
                Refusal::BlockUnconfirmed | Refusal::MarketplaceUnavailable
            );
            if hold.kind == Kind::Rehearsal && block_failed {
                self.prove(&mut state, Proof::Failed);
            }
            // The kept book still has the hold as pending if this fails, and a
            // pending hold is dropped at a start.
            let _ = self.save(&mut state);
            self.announce(&mut state);
        }
        self.settle(desk);
    }

    /// Gives a hold's GPUs back. They are unblocked everywhere once nobody else
    /// needs them blocked, and a marketplace that cannot be reached is asked
    /// again until it does.
    ///
    /// # Errors
    ///
    /// Fails if the caller has no such hold, may not release it, or if the
    /// release could not be written down. The hold then stands.
    pub fn release_hold(
        &self,
        caller: &Caller,
        id: &str,
        outcome: Option<Outcome>,
    ) -> Result<HoldView, Refusal> {
        let mut desk = self.desk();
        releasable(&self.state(), caller, id, outcome)?;
        // A renter who came since the last tick counts, and so does what the
        // marketplaces report now. One that does not answer stops no release.
        let seen = self.look(&mut desk);
        let hold = {
            let mut state = self.state();
            self.absorb(&mut state, &seen);
            let at = releasable(&state, caller, id, outcome)?;
            let hold = state.book.holds.remove(at);
            if let Err(refusal) = self.save(&mut state) {
                state.book.holds.insert(at, hold);
                return Err(refusal);
            }
            self.announce(&mut state);
            hold
        };
        let settled = self.settle(&mut desk);
        self.learn(&hold, outcome, settled);
        Ok(HoldView::new(&hold, None))
    }

    /// What a hold that has run its course says about sharing.
    fn learn(&self, hold: &Hold, outcome: Option<Outcome>, settled: bool) {
        let rehearsal = hold.kind == Kind::Rehearsal;
        let first =
            hold.kind == Kind::Renter && self.state().book.sharing.state == Proof::NotYetProven;
        if !rehearsal && !first {
            return;
        }
        let conflicted = hold.conflict_since.is_some();
        let returned = if conflicted {
            Some(false)
        } else if settled {
            self.came_back(hold)
        } else {
            Some(false)
        };
        let proof = match (rehearsal, returned, outcome) {
            (true, Some(false), _) | (true, _, Some(Outcome::Failed)) => Proof::Failed,
            (_, Some(true), _) | (true, None, Some(Outcome::Passed)) => Proof::Proven,
            // A renter's hold proves that sharing works, never that it does
            // not: a marketplace that is out of reach is asked again.
            _ => return,
        };
        let mut state = self.state();
        self.prove(&mut state, proof);
        // Tried again at the next tick if it fails.
        let _ = self.save(&mut state);
        self.announce(&mut state);
    }

    /// Whether the GPUs of a released hold are rentable again on every watched
    /// marketplace. Nothing means that it cannot be told, because something
    /// else is still blocked there and an adapter may block more than it is
    /// asked to.
    fn came_back(&self, hold: &Hold) -> Option<bool> {
        let mut returned = Some(true);
        for adapter in &self.parts.adapters {
            let need = Need::of(&self.state(), adapter.marketplace(), adapter.scope());
            if !need.is_empty() {
                returned = returned.and(None);
                continue;
            }
            let back = adapter
                .observe()
                .is_ok_and(|seen| seen.blocked.is_disjoint(&hold.gpus));
            if !back {
                let marketplace = adapter.marketplace().clone();
                self.parts.alerts.raise(&Alert::StillBlocked(marketplace));
                return Some(false);
            }
        }
        returned
    }

    fn prove(&self, state: &mut State, proof: Proof) {
        state.book.sharing = Sharing {
            state: proof,
            since: Some(self.parts.clock.now()),
        };
        state.unsaved = true;
    }

    /// What this caller may see now.
    #[must_use]
    pub fn view(&self, caller: &Caller) -> View {
        self.view_of(&self.state(), caller)
    }

    fn view_of(&self, state: &State, caller: &Caller) -> View {
        View {
            status: view::status(state, caller, &self.everyone),
            gpus: view::gpus(state, caller, self.parts.priority.may_displace()),
        }
    }

    /// Waits until what this caller may see is no longer `last`, for at most
    /// `limit`. A caller that is slow to come back gets the latest view and
    /// misses only what was already over.
    #[must_use]
    pub fn next_view(&self, caller: &Caller, last: &View, limit: Duration) -> Option<View> {
        let mut state = self.state();
        let mut left = limit;
        loop {
            let view = self.view_of(&state, caller);
            if view != *last {
                return Some(view);
            }
            let version = state.version;
            let start = std::time::Instant::now();
            let (woken, timeout) = self
                .changed
                .wait_timeout_while(state, left, |state| state.version == version)
                .expect(POISONED);
            if timeout.timed_out() {
                return None;
            }
            state = woken;
            // A change that this caller may not see does not restart the wait.
            left = left.saturating_sub(start.elapsed());
        }
    }
}

/// Where the hold is that this caller may release.
fn releasable(
    state: &State,
    caller: &Caller,
    id: &str,
    outcome: Option<Outcome>,
) -> Result<usize, Refusal> {
    let at = state
        .book
        .holds
        .iter()
        .position(|hold| {
            hold.id == id && (caller.is_host() || caller.marketplace() == Some(&hold.marketplace))
        })
        .ok_or(Refusal::UnknownHold)?;
    let hold = &state.book.holds[at];
    if hold.kind == Kind::Standing && !caller.is_host() {
        return Err(Refusal::Forbidden);
    }
    if hold.abandoned {
        return Err(Refusal::StorageFailed);
    }
    if hold.phase == Phase::Pending {
        return Err(Refusal::InProgress);
    }
    if outcome.is_some() && hold.kind != Kind::Rehearsal {
        return Err(Refusal::NotARehearsal);
    }
    Ok(at)
}

/// Whose the hold would be, if this caller may ask for it at all.
fn holder(
    caller: &Caller,
    request: &HoldRequest,
    everyone: &[Marketplace],
) -> Result<Marketplace, Refusal> {
    match (caller, request.kind, &request.marketplace) {
        (Caller::Marketplace(name), Kind::Renter, None) => Ok(name.clone()),
        (Caller::Host, Kind::Standing, Some(name)) if everyone.contains(name) => Ok(name.clone()),
        (Caller::Host, Kind::Rehearsal, None) => {
            Ok(Marketplace::try_from(REHEARSAL_HOLDER).expect("a valid name"))
        }
        _ => Err(Refusal::Forbidden),
    }
}
