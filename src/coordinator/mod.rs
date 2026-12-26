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
//!   worked out from who holds what, and never remembered as a list of things
//!   to do. A failure or a restart is put right by working it out again.

pub mod book;
#[cfg(test)]
mod tests;
pub mod view;

use std::collections::BTreeSet;
use std::fmt;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use book::{Book, Hold, Kind, Phase, Proof, Rental, Sharing, Storage};
use view::{HoldView, View};

use crate::adapter::{Adapter, AdapterError, Block, Observation, Scope};
use crate::clock::Clock;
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
    /// A held GPU is no longer on the machine.
    GpuGone {
        /// The GPU.
        gpu: GpuId,
        /// The hold on it.
        hold: String,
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
            Self::GpuGone { gpu, hold } => {
                write!(
                    f,
                    "{gpu} has gone from the machine and {hold} still holds it"
                )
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
    /// The GPUs whose loss or double rental the host has been told of.
    told: BTreeSet<GpuId>,
    version: u64,
}

impl State {
    fn holds_on<'a>(&'a self, gpu: &'a GpuId) -> impl Iterator<Item = &'a Hold> {
        self.book
            .holds
            .iter()
            .filter(move |hold| hold.gpus.contains(gpu))
    }

    fn rentals_on<'a>(&'a self, gpu: &'a GpuId) -> impl Iterator<Item = &'a Rental> {
        self.book
            .rentals
            .iter()
            .filter(move |rental| rental.gpu == *gpu)
    }

    fn hold(&self, id: &str) -> Option<&Hold> {
        self.book.holds.iter().find(|hold| hold.id == id)
    }

    /// Everything that must be blocked on `marketplace` for the sake of the
    /// others.
    fn block_on(&self, marketplace: &Marketplace, scope: Scope) -> Block {
        let mut block = Block::default();
        for hold in &self.book.holds {
            if hold.marketplace != *marketplace {
                block.gpus.extend(hold.gpus.iter().cloned());
                block.disk_gb = block.disk_gb.saturating_add(hold.disk_gb);
                block.displace.extend(hold.displacing.iter().cloned());
            }
        }
        for rental in &self.book.rentals {
            if rental.marketplace != *marketplace {
                block.gpus.insert(rental.gpu.clone());
            }
        }
        if scope == Scope::Machine && !block.gpus.is_empty() {
            block
                .gpus
                .extend(self.reading.gpus.iter().map(|gpu| gpu.id.clone()));
        }
        // Its own renter keeps the GPU, and it can only be blocked behind them.
        // When they finish, the GPU joins the block.
        for rental in &self.book.rentals {
            if rental.marketplace == *marketplace && !block.displace.contains(&rental.gpu) {
                block.gpus.remove(&rental.gpu);
            }
        }
        block
    }
}

/// What the machine and every marketplace said at one moment.
struct Seen {
    machine: Result<Reading, MachineError>,
    adapters: Vec<Result<Observation, AdapterError>>,
}

/// What each marketplace last did as asked. Nothing means that it is not known.
struct Desk {
    applied: Vec<Option<Block>>,
}

impl Desk {
    /// Forgets the blocks that a marketplace does not report, so that they are
    /// made again.
    fn forget_lost_blocks(&mut self, seen: &Seen) {
        for (applied, seen) in self.applied.iter_mut().zip(&seen.adapters) {
            if let (Some(block), Ok(seen)) = (applied, seen) {
                block.gpus.retain(|gpu| seen.blocked.contains(gpu));
            }
        }
    }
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

/// How often a hold that displaces a renter looks whether they have gone.
const DISPLACEMENT_POLL: Duration = Duration::from_secs(2);

/// Keeps one holder per GPU.
pub struct Coordinator {
    parts: Parts,
    everyone: Vec<Marketplace>,
    desk: Mutex<Desk>,
    state: Mutex<State>,
    changed: Condvar,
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
        for marketplace in unwatched {
            parts.alerts.raise(&Alert::Unwatched(marketplace));
        }

        let mut everyone = [parts.cooperating.clone(), watched].concat();
        everyone.sort();
        let count = parts.adapters.len();
        let coordinator = Self {
            parts,
            everyone,
            desk: Mutex::new(Desk {
                applied: vec![None; count],
            }),
            state: Mutex::new(State {
                book,
                unsaved: true,
                reading: Reading::default(),
                machine_error: None,
                troubles: vec![Trouble::default(); count],
                told: BTreeSet::new(),
                version: 0,
            }),
            changed: Condvar::new(),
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

    /// Looks at the machine and at every marketplace, and puts right what does
    /// not agree: blocks a GPU everywhere else once a renter is seen on it,
    /// unblocks it once they are gone, and tries again what failed.
    pub fn tick(&self) {
        let mut desk = self.desk();
        let seen = self.look();
        {
            let mut state = self.state();
            self.absorb(&mut state, &seen);
            if state.unsaved {
                // A failure is raised where it happens and tried again at the
                // next tick.
                let _ = self.save(&mut state);
            }
            self.announce(&mut state);
        }
        desk.forget_lost_blocks(&seen);
        self.settle(&mut desk);
    }

    /// Reads everything. This is slow, so the state is not locked meanwhile.
    fn look(&self) -> Seen {
        Seen {
            machine: self.parts.machine.read(),
            adapters: self
                .parts
                .adapters
                .iter()
                .map(|adapter| adapter.health().and_then(|()| adapter.observe()))
                .collect(),
        }
    }

    /// Takes what was seen into the state. A marketplace that could not be
    /// read keeps the renters it had.
    fn absorb(&self, state: &mut State, seen: &Seen) {
        let now = self.parts.clock.now();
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

        let before = state.book.rentals.clone();
        for (index, seen) in seen.adapters.iter().enumerate() {
            let marketplace = self.parts.adapters[index].marketplace();
            self.note(state, index, |trouble| {
                trouble.look = seen.as_ref().err().cloned()
            });
            let Ok(seen) = seen else { continue };
            state.book.rentals.retain(|rental| {
                rental.marketplace != *marketplace || seen.rentals.contains_key(&rental.gpu)
            });
            for (gpu, class) in &seen.rentals {
                let known = state
                    .book
                    .rentals
                    .iter_mut()
                    .find(|rental| rental.marketplace == *marketplace && rental.gpu == *gpu);
                match known {
                    Some(rental) => rental.class = *class,
                    None => state.book.rentals.push(Rental {
                        marketplace: marketplace.clone(),
                        gpu: gpu.clone(),
                        class: *class,
                        since: now,
                    }),
                }
            }
        }
        state.unsaved |= before != state.book.rentals;
        self.find_conflicts(state);
    }

    /// Finds the GPUs that two marketplaces have a renter on, and the held ones
    /// that have gone.
    fn find_conflicts(&self, state: &mut State) {
        let now = self.parts.clock.now();
        let State {
            book,
            reading,
            machine_error,
            told,
            unsaved,
            ..
        } = state;
        let mut wrong = BTreeSet::new();
        let mut raise = |gpu: &GpuId, alert: Alert| {
            wrong.insert(gpu.clone());
            if !told.contains(gpu) {
                self.parts.alerts.raise(&alert);
            }
        };
        for hold in &mut book.holds {
            if hold.phase == Phase::Pending {
                continue;
            }
            for rental in &book.rentals {
                if hold.gpus.contains(&rental.gpu) && hold.marketplace != rental.marketplace {
                    if hold.conflict_since.is_none() {
                        hold.conflict_since = Some(now);
                        *unsaved = true;
                    }
                    raise(
                        &rental.gpu,
                        Alert::DoubleBooking {
                            gpu: rental.gpu.clone(),
                            marketplaces: [hold.marketplace.clone(), rental.marketplace.clone()],
                        },
                    );
                }
            }
            for gpu in &hold.gpus {
                if machine_error.is_none() && !reading.gpus.iter().any(|known| known.id == *gpu) {
                    raise(
                        gpu,
                        Alert::GpuGone {
                            gpu: gpu.clone(),
                            hold: hold.id.clone(),
                        },
                    );
                }
            }
        }
        for (index, first) in book.rentals.iter().enumerate() {
            for second in &book.rentals[index + 1..] {
                if first.gpu == second.gpu {
                    raise(
                        &first.gpu,
                        Alert::DoubleBooking {
                            gpu: first.gpu.clone(),
                            marketplaces: [first.marketplace.clone(), second.marketplace.clone()],
                        },
                    );
                }
            }
        }
        // While the GPUs cannot be read, nothing says that one came back.
        if machine_error.is_none() {
            *told = wrong;
        } else {
            told.extend(wrong);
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
                Ok(())
            }
            Err(error) => {
                // The file may be the old one or the new one: write it again.
                state.unsaved = true;
                self.parts
                    .alerts
                    .raise(&Alert::StorageFailed(error.to_string()));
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
            let result = self.settle_one(desk, index);
            settled &= result.is_ok();
            let mut state = self.state();
            let before = state.troubles[index].clone();
            self.note(&mut state, index, |trouble| trouble.act = result.err());
            if state.troubles[index] != before {
                self.announce(&mut state);
            }
        }
        settled
    }

    fn settle_one(&self, desk: &mut Desk, index: usize) -> Result<(), AdapterError> {
        let adapter = &self.parts.adapters[index];
        let block = self
            .state()
            .block_on(adapter.marketplace(), adapter.scope());
        let applied = &mut desk.applied[index];
        let shrinks = match applied {
            Some(old) if old.gpus == block.gpus && old.disk_gb == block.disk_gb => return Ok(()),
            Some(old) => !old.gpus.is_subset(&block.gpus) || old.disk_gb > block.disk_gb,
            // After a start or a failure, there may be blocks nobody needs.
            None => true,
        };
        // Until both calls succeed, what is blocked there is not known.
        *applied = None;
        if !block.gpus.is_empty() {
            adapter.block(&block)?;
        }
        if shrinks {
            adapter.unblock(&block)?;
        }
        *applied = Some(block);
        Ok(())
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
        let holder = holder(caller, request, &self.everyone)?;
        let mut desk = self.desk();
        if let Some(known) = self.known(&holder, request)? {
            return Ok(known);
        }

        // Step 1: refuse if any of the GPUs is held or in use.
        let seen = self.look();
        let admitted = {
            let mut state = self.state();
            self.absorb(&mut state, &seen);
            let admitted = self
                .admit(&state, &seen, &holder, request)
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
            let seen = self.look();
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
            desk.forget_lost_blocks(&seen);
            // The renter that has to clear may be another caller's hold, whose
            // release needs the desk.
            drop(desk);
            self.parts.clock.sleep(DISPLACEMENT_POLL);
            desk = self.desk();
        }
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
            (true, Phase::Pending) => Err(Refusal::InProgress),
            (true, Phase::Granted) => Ok(Some(HoldView::from(hold))),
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

        let may_displace = self.parts.priority.may_displace()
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
            reclaim_by: None,
            displacing: displacing.clone(),
        });
        if let Err(refusal) = self.save(state) {
            state.book.holds.pop();
            return Err(refusal);
        }
        // A cooperating marketplace gives its GPU back itself: its agent sees
        // this and stops its renter.
        for hold in &mut state.book.holds {
            if hold.phase == Phase::Granted
                && hold.kind != Kind::Standing
                && !hold.gpus.is_disjoint(&displacing)
            {
                hold.reclaim_by = Some(now.plus(request.wait));
            }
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
        let hold = state
            .book
            .holds
            .iter_mut()
            .find(|hold| hold.id == id)
            .ok_or(Refusal::UnknownHold)?;
        hold.phase = Phase::Granted;
        hold.since = now;
        hold.displacing.clear();
        let view = HoldView::from(&*hold);
        self.save(state)?;
        self.announce(state);
        Ok(view)
    }

    /// Takes a hold that was not granted out of the state and removes its
    /// blocks. What cannot be removed now is tried again at every tick.
    fn undo(&self, desk: &mut Desk, id: &str, refusal: Refusal) {
        {
            let mut state = self.state();
            let Some(at) = state.book.holds.iter().position(|hold| hold.id == id) else {
                return;
            };
            let hold = state.book.holds.remove(at);
            // This was the only hold that could be waiting for these GPUs.
            for other in &mut state.book.holds {
                if !other.gpus.is_disjoint(&hold.gpus) {
                    other.reclaim_by = None;
                }
            }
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
        let hold = {
            let mut state = self.state();
            let at = state
                .book
                .holds
                .iter()
                .position(|hold| {
                    hold.id == id
                        && (caller.is_host() || caller.marketplace() == Some(&hold.marketplace))
                })
                .ok_or(Refusal::UnknownHold)?;
            let hold = &state.book.holds[at];
            if hold.kind == Kind::Standing && !caller.is_host() {
                return Err(Refusal::Forbidden);
            }
            if hold.phase == Phase::Pending {
                return Err(Refusal::InProgress);
            }
            if outcome.is_some() && hold.kind != Kind::Rehearsal {
                return Err(Refusal::NotARehearsal);
            }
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
        Ok(HoldView::from(&hold))
    }

    /// What a hold that has run its course says about sharing.
    fn learn(&self, hold: &Hold, outcome: Option<Outcome>, settled: bool) {
        let rehearsal = hold.kind == Kind::Rehearsal;
        let first =
            hold.kind == Kind::Renter && self.state().book.sharing.state == Proof::NotYetProven;
        if !rehearsal && !first {
            return;
        }
        let returned = if settled {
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
            let block = self
                .state()
                .block_on(adapter.marketplace(), adapter.scope());
            if !block.gpus.is_empty() {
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
