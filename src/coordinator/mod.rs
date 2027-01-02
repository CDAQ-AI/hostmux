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
//! - **Every look is acted on.** Whatever a look is for, blocks are put right
//!   after it, before anything else is waited for.
//!
//! Nobody makes way for a hold before every other block that it needs is
//! confirmed and nothing is wrong with any marketplace.

mod blocks;
pub mod book;
pub mod drift;
pub mod note;
#[cfg(test)]
mod tests;
#[cfg(feature = "usage")]
mod usage;
pub mod view;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use blocks::{Desk, Need};
use book::{Book, Evidence, Hold, Kind, Phase, Proof, Rental, Sharing, Storage};
use drift::{Check, Looks};
use note::Recent;
use view::{HoldView, Report, View};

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

    pub(crate) const fn is_host(&self) -> bool {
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
/// coordinator can see. It is said with the release, or after it once the caller has
/// seen what comes back. A rehearsal of which nobody says anything was cut off or could
/// not tell: it never shows that sharing works, and can still show that it does not.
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
    /// A process is running on one of the GPUs, or a container of a rental that
    /// is over still has it.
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
    /// Something that setup did, and that this hold depends on, is undone.
    NeedsRepair,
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
            Self::GpuBusy => "a process, or a container that has not ended, is on a requested GPU",
            Self::IdleGpusAvailable => {
                "enough GPUs are idle: ask for those before one that has a renter"
            }
            Self::DisplacementTimedOut => "the displaced renter did not clear in time",
            Self::MarketplaceUnavailable => {
                "a marketplace on this machine cannot be asked, so no block can be confirmed"
            }
            Self::BlockUnconfirmed => "a block was not confirmed",
            Self::SharingFailed => "the last rehearsal failed: holds wait until one passes",
            Self::NeedsRepair => {
                "something that setup did on this machine is undone: holds wait until the host \
                 repairs it"
            }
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

/// Something the host should know. It goes to the service's log, and to the host's own
/// command if there is one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Alert {
    /// Two marketplaces have a renter on one GPU.
    DoubleBooking {
        /// The GPU.
        gpu: GpuId,
        /// The two marketplaces, the earlier holder first.
        marketplaces: [Marketplace; 2],
    },
    /// A marketplace has renters on more GPUs than nobody else has, and does not say on which.
    TooManyRented {
        /// The marketplace.
        marketplace: Marketplace,
        /// The GPUs that somebody else has, at least one of them with a renter of it. Where
        /// another one does not say either, all that it could be.
        gpus: Vec<GpuId>,
    },
    /// Something is wrong with this marketplace, and holds are refused because of it.
    Unhealthy {
        /// The marketplace.
        marketplace: Marketplace,
        /// What it answered.
        error: AdapterError,
        /// Whether it stops every request. Otherwise it had one refused, and others go on.
        stops_holds: bool,
    },
    /// The marketplace is well again.
    Recovered(Marketplace),
    /// Something about this marketplace that the host is to know. It stops
    /// nothing.
    Notice {
        /// The marketplace.
        marketplace: Marketplace,
        /// What it is.
        text: String,
    },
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
    /// The rental record could not be written. Holds go on.
    UsageNotRecorded(String),
    /// A hold was released and the marketplace still reports its GPUs blocked.
    StillBlocked(Marketplace),
    /// The last run recorded renters on a marketplace that is not watched any
    /// more. They are not followed.
    Unwatched(Marketplace),
    /// A step of setup no longer holds, so holds that depend on it are refused.
    RepairNeeded {
        /// The step.
        step: String,
        /// The marketplaces that need it.
        marketplaces: Vec<Marketplace>,
        /// What is wrong.
        why: String,
        /// The command that puts it right.
        fix: String,
    },
    /// The step holds again.
    Repaired {
        /// The step.
        step: String,
        /// The marketplaces that need it.
        marketplaces: Vec<Marketplace>,
    },
}

/// Some marketplaces, in a sentence.
fn listed(names: &[Marketplace]) -> String {
    let names: Vec<&str> = names.iter().map(Marketplace::as_str).collect();
    names.join(" and ")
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
            Self::TooManyRented { marketplace, gpus } => {
                let gpus: Vec<&str> = gpus.iter().map(GpuId::as_str).collect();
                write!(
                    f,
                    "DOUBLE BOOKING: {marketplace} has renters on more GPUs than are left beside \
                     the ones that others have. So it has one on at least one of these, and does \
                     not say on which: {}",
                    gpus.join(", ")
                )
            }
            Self::Unhealthy {
                marketplace,
                error,
                stops_holds: true,
            } => write!(f, "holds are refused because of {marketplace}: {error}"),
            Self::Unhealthy {
                marketplace, error, ..
            } => write!(
                f,
                "a hold was refused because of {marketplace}, and others are still granted: {error}"
            ),
            Self::Recovered(marketplace) => write!(f, "{marketplace} is well again"),
            Self::Notice { marketplace, text } => write!(f, "{marketplace}: {text}"),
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
            Self::UsageNotRecorded(error) => write!(
                f,
                "the rental record cannot be written, so `hostmux usage` may miss a time. Holds go \
                 on as before: {error}"
            ),
            Self::StillBlocked(marketplace) => {
                write!(f, "{marketplace} still reports a released GPU as blocked")
            }
            Self::Unwatched(marketplace) => write!(
                f,
                "{marketplace} had a renter here and is no longer watched"
            ),
            Self::RepairNeeded {
                step,
                marketplaces,
                why,
                fix,
            } => write!(
                f,
                "REPAIR NEEDED: {step}, which {} needs, no longer holds: {why}. New holds that \
                 depend on it are refused, and running renters stay. Run `{fix}`",
                listed(marketplaces)
            ),
            Self::Repaired { step, marketplaces } => write!(
                f,
                "{step}, which {} needs, holds again",
                listed(marketplaces)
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
    /// The GPUs whose block it accepted and should show by now.
    overdue: BTreeSet<GpuId>,
    /// The GPUs whose block it did not show, so that a request was refused.
    /// Nobody needs those blocks now, so they stop no other request. But it is
    /// not well again before it has shown one or a request has succeeded.
    unshown: BTreeSet<GpuId>,
    /// The host has been told, and not yet that it is over.
    is_told: bool,
    /// The host has been told that it stops every request.
    is_stop_told: bool,
}

impl Trouble {
    /// Whether it stops every request.
    fn is_any(&self) -> bool {
        self.look.is_some() || self.act.is_some() || !self.overdue.is_empty()
    }

    /// What the host is to know of.
    fn error(&self) -> Option<AdapterError> {
        let error = self.look.as_ref().or(self.act.as_ref()).cloned();
        error.or_else(|| {
            (!self.overdue.is_empty() || !self.unshown.is_empty()).then(|| {
                AdapterError::Failed("it accepted a block and does not report it".to_owned())
            })
        })
    }
}

/// What a watched marketplace showed of this machine, for the host to see.
#[derive(Clone, Debug)]
struct Shown {
    /// The GPUs that it showed as blocked. While it is off the market, also each that would need
    /// a block.
    blocked: BTreeSet<GpuId>,
    /// The machine is not on offer there.
    off_market: bool,
}

struct State {
    book: Book,
    /// The kept book is not this one.
    unsaved: bool,
    /// The last good reading, and whether there was one since the start.
    reading: Reading,
    is_read: bool,
    machine_error: Option<MachineError>,
    /// One for each adapter.
    troubles: Vec<Trouble>,
    /// What the last look that each adapter answered showed. Nothing before the first one.
    shown: Vec<Option<Shown>>,
    /// How many GPUs have a renter on each marketplace that does not say which, by its last word.
    counted: Vec<Option<Counted>>,
    /// The marketplaces whose renters nobody can make leave.
    stay: BTreeSet<Marketplace>,
    /// The double bookings that the host has been told of and that are still so.
    conflicts: Vec<Alert>,
    /// The GPUs that have gone and who had each, as the host has been told, and
    /// whether that stops every request.
    gone: BTreeMap<(GpuId, String), bool>,
    /// Why the last save failed, if it did.
    storage_error: Option<String>,
    /// The last rehearsal, if it was released and nobody has said yet what it showed. A
    /// restart forgets it, and then it has shown nothing.
    untold: Option<Hold>,
    /// What was seen of the steps that setup applied.
    looks: Looks,
    /// When the machine and the marketplaces were last looked at.
    looked_at: Option<Timestamp>,
    version: u64,
}

/// How many GPUs have a renter on a marketplace that does not say which.
#[derive(Clone, Copy, Debug)]
struct Counted {
    /// What counts. It goes down only once two looks a tick apart said so.
    count: usize,
    /// What the last look said.
    latest: usize,
    /// When a look first said fewer.
    fewer_at: Option<Duration>,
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

    /// Whether this marketplace has a renter on the GPU, as far as is known.
    fn has_renter(&self, marketplace: &Marketplace, gpu: &GpuId) -> bool {
        self.holds_on(gpu)
            .any(|hold| hold.is_renter_of(marketplace))
            || self
                .rentals_on(gpu)
                .any(|rental| rental.marketplace == *marketplace)
    }

    /// Whether this renter could be asked to leave for another one.
    fn can_make_way(&self, rental: &Rental) -> bool {
        rental.class == Class::Interruptible
            && !rental.unplaced
            && rental.doubted_at.is_none()
            && !self.stay.contains(&rental.marketplace)
    }

    fn is_troubled(&self) -> bool {
        self.troubles.iter().any(Trouble::is_any)
    }

    /// Whether renters are asked to make way for this hold now.
    fn displaces(&self, id: &str) -> bool {
        self.hold(id).is_some_and(|hold| hold.displaces)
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
            .filter(|other| other.displaces && !other.displacing.is_disjoint(&hold.gpus))
            .filter_map(|other| other.waits_until)
            .min()
    }

    fn show(&self, hold: &Hold) -> HoldView {
        HoldView::new(hold, self.reclaim_by(hold))
    }
}

/// Whether a renter of whom nobody says which GPUs they have could be on one of these.
fn could_have(seen: &Observation, gpus: &BTreeSet<GpuId>) -> bool {
    let mut somewhere = seen.somewhere.iter();
    somewhere.any(|it| !it.among.is_disjoint(gpus))
}

/// What the machine and every marketplace said at one moment.
struct Seen {
    /// When the reading began, by the clock's `elapsed`.
    since: Duration,
    machine: Result<Reading, MachineError>,
    adapters: Vec<Result<Observation, AdapterError>>,
}

/// How the end of a hold looks on the watched marketplaces, the best first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum End {
    /// Its GPUs can be rented again on every one.
    Returned,
    /// On one, a GPU must stay blocked for someone else, or is still blocked
    /// while something else must be. An adapter may block more than it is asked
    /// to, so that need not be a failure. Or a GPU is open, and it has gone from
    /// the machine or the machine could not be read.
    Unclear,
    /// One could not be read. Or something went wrong that no block explains: a
    /// marketplace that never showed one has nothing that could have failed.
    Unseen,
    /// A GPU whose block was shown was not blocked later, or still is after the
    /// hold, or someone else's renter was on it.
    Wrong,
}

enum Verdict {
    Clear,
    Granted(HoldView),
    /// A displaced renter has not cleared yet, or a block is shown that was not
    /// asked for.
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
    /// The steps that setup applied, for [`Coordinator::check`].
    pub checks: Vec<Check>,
    /// The SHA-256 of the settings that all of this was made from, for the host to compare with
    /// the file on the disk. Nothing if they came from no file.
    pub settings_digest: Option<String>,
}

/// How often [`Coordinator::tick`] is to be called.
pub const TICK: Duration = Duration::from_secs(5);

/// How often a hold that displaces a renter looks whether they have gone.
const DISPLACEMENT_POLL: Duration = Duration::from_secs(2);

/// Keeps one holder per GPU.
pub struct Coordinator {
    parts: Parts,
    /// The record of who had each GPU, if one is kept.
    #[cfg(feature = "usage")]
    usage: Option<Arc<crate::usage::Usage>>,
    everyone: Vec<Marketplace>,
    recent: Arc<Recent>,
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
    pub fn start(parts: Parts, book: Book) -> Self {
        Self::begin(
            parts,
            book,
            #[cfg(feature = "usage")]
            None,
        )
    }

    /// The same, with a record of who has each GPU.
    #[cfg(feature = "usage")]
    #[must_use]
    pub fn start_recording(parts: Parts, book: Book, usage: Arc<crate::usage::Usage>) -> Self {
        Self::begin(parts, book, Some(usage))
    }

    fn begin(
        mut parts: Parts,
        mut book: Book,
        #[cfg(feature = "usage")] usage: Option<Arc<crate::usage::Usage>>,
    ) -> Self {
        let recent = Arc::new(Recent::new(parts.clock.clone(), parts.alerts.clone()));
        parts.alerts = recent.clone();
        // A step that setup has taken out since is nobody's to repair.
        let is_checked = |step: &String| parts.checks.iter().any(|check| check.step == *step);
        book.drifted.retain(|step, _| is_checked(step));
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
        let stay = parts.adapters.iter().filter(|it| !it.can_displace());
        let stay = stay.map(|it| it.marketplace().clone()).collect();
        let coordinator = Self {
            parts,
            #[cfg(feature = "usage")]
            usage,
            everyone,
            recent,
            desk: Mutex::new(Desk::new(count)),
            state: Mutex::new(State {
                book,
                unsaved: true,
                reading: Reading::default(),
                is_read: false,
                machine_error: None,
                troubles: vec![Trouble::default(); count],
                shown: vec![None; count],
                counted: vec![None; count],
                stay,
                conflicts: Vec::new(),
                gone: BTreeMap::new(),
                storage_error: None,
                untold: None,
                looks: Looks::default(),
                looked_at: None,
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
            self.absorb(&desk, &mut state, &seen);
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
            self.write_usage(&state, true);
            self.announce(&mut state);
        }
        self.settle(&mut desk);
    }

    /// The same for somebody who is about to be given a GPU or to give one back: no marketplace's
    /// answer from before counts.
    fn look_anew(&self, desk: &mut Desk) -> Seen {
        for adapter in &self.parts.adapters {
            adapter.ask_anew();
        }
        self.look(desk)
    }

    /// Reads everything. This is slow, so the state is not locked meanwhile.
    fn look(&self, desk: &mut Desk) -> Seen {
        let since = self.parts.clock.elapsed();
        let machine = self.parts.machine.read();
        let healths = self.parts.adapters.iter().map(|adapter| {
            let health = adapter.health();
            let seen = match &health {
                // Nothing is granted with a key that is not taken. But what an
                // earlier one left there still has to be found and undone. The same goes
                // for a question about the key that has moved: a renter there still counts.
                Ok(()) | Err(AdapterError::Denied(_) | AdapterError::Moved(_)) => adapter.observe(),
                Err(error) => Err(error.clone()),
            };
            (health, seen)
        });
        let (healths, adapters): (Vec<_>, Vec<_>) = healths.unzip();
        let mut seen = Seen {
            since,
            machine,
            adapters,
        };
        for (adapter, seen_there) in self.parts.adapters.iter().zip(&mut seen.adapters) {
            let Ok(there) = seen_there else { continue };
            for text in there.notices.drain(..) {
                let marketplace = adapter.marketplace().clone();
                self.parts
                    .alerts
                    .raise(&Alert::Notice { marketplace, text });
            }
            if there.off_market {
                // Nothing there can be rented, so what must be blocked is.
                let need = Need::of(&self.state(), adapter.marketplace(), adapter.scope());
                there.blocked.extend(need.gpus().iter().cloned());
            }
            if let Ok(reading) = &mut seen.machine {
                // Its container ends by itself. Until then the GPU is in use,
                // like one with a process on it.
                reading.busy.extend(there.busy.iter().cloned());
            }
        }
        desk.hear(&seen.adapters);
        for (health, seen_there) in healths.into_iter().zip(&mut seen.adapters) {
            let Err(error) = health else { continue };
            match seen_there {
                // The key says nothing against the renters who are there.
                Ok(there) => there.wrong = Some(error),
                Err(_) => *seen_there = Err(error),
            }
        }
        seen
    }

    /// Takes what was seen into the state. A marketplace that could not be
    /// read keeps the renters it had. One that no longer reports a renter keeps
    /// their GPU blocked elsewhere until a look a tick later says the same, so
    /// that a wrong answer that lasts a moment takes no block off.
    fn absorb(&self, desk: &Desk, state: &mut State, seen: &Seen) {
        let now = self.parts.clock.now();
        let elapsed = self.parts.clock.elapsed();
        let since = seen.since;
        state.looked_at = Some(now);
        match &seen.machine {
            Ok(reading) => {
                if state.machine_error.take().is_some() {
                    self.parts.alerts.raise(&Alert::MachineRecovered);
                }
                state.reading = reading.clone();
                state.is_read = true;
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
            state.troubles[index].look = match seen {
                Ok(seen) => seen.wrong.clone(),
                Err(error) => Some(error.clone()),
            };
            let Ok(seen) = seen else { continue };
            state.shown[index] = Some(Shown {
                blocked: seen.blocked.clone(),
                off_market: seen.off_market,
            });
            let unshown = &mut state.troubles[index].unshown;
            unshown.retain(|gpu| !seen.blocked.contains(gpu));
            let need = Need::of(state, marketplace, self.parts.adapters[index].scope());
            let rehearsals = state.book.holds.iter_mut();
            for hold in rehearsals.filter(|hold| hold.kind == Kind::Rehearsal) {
                let is_blocked = hold.gpus.is_subset(&seen.blocked);
                let is_rented = hold.gpus.iter().any(|gpu| seen.rentals.contains_key(gpu));
                if hold.shown_by.contains(marketplace) {
                    if !is_blocked && !is_rented && seen.unsettled {
                        // It cannot say of its own block whether it is good, as after a
                        // restart without what it had written down. So nothing is known of
                        // the block until it is shown again.
                        hold.shown_by.remove(marketplace);
                        state.unsaved = true;
                    } else if !is_blocked && !hold.block_failed {
                        hold.block_failed = true;
                        state.unsaved = true;
                    }
                } else if is_blocked
                    // Off the market, nothing is blocked and all of it counts as if it were.
                    && !seen.off_market
                    && !is_rented
                    && seen.somewhere.is_none()
                    && desk.has_taken(index, &need, &hold.gpus)
                {
                    hold.shown_by.insert(marketplace.clone());
                    state.unsaved = true;
                }
            }
            for hold in &mut state.book.holds {
                if hold.phase == Phase::Granted
                    && hold.kind != Kind::Standing
                    && hold.marketplace != *marketplace
                    && !hold.lost_a_block
                    && (!hold.gpus.is_subset(&seen.blocked) || could_have(seen, &hold.gpus))
                {
                    hold.lost_a_block = true;
                    state.unsaved = true;
                }
            }
            let mut has_changed = false;
            state.book.rentals.retain_mut(|rental| {
                if rental.marketplace != *marketplace {
                    return true;
                }
                let was_missed = rental.missed;
                let somewhere = seen.somewhere.iter();
                let could_be = somewhere
                    .flat_map(|it| &it.among)
                    .any(|it| *it == rental.gpu);
                rental.missed = !could_be && !seen.rentals.contains_key(&rental.gpu);
                if rental.missed && !was_missed {
                    rental.missed_at = elapsed;
                }
                let has_gone = rental.missed && since >= rental.missed_at + TICK;
                has_changed |= has_gone || rental.missed != was_missed;
                !has_gone
            });
            state.unsaved |= has_changed;
            let placed = seen.rentals.iter().map(|(gpu, class)| (gpu, class, false));
            let others = seen.somewhere.iter().flat_map(|it| {
                let among = it.among.iter();
                let among = among.filter(|gpu| !seen.rentals.contains_key(*gpu));
                among.map(|gpu| (gpu, &it.class, true))
            });
            for (gpu, class, unplaced) in placed.chain(others) {
                let known = state
                    .book
                    .rentals
                    .iter_mut()
                    .find(|rental| rental.marketplace == *marketplace && rental.gpu == *gpu);
                match known {
                    Some(rental) => {
                        let is_new = unplaced && !rental.unplaced;
                        rental.doubted_at = is_new.then(|| rental.doubted_at.unwrap_or(elapsed));
                        // One look that does not say it any more is not enough.
                        let is_early = |first| since < first + TICK;
                        let unplaced = unplaced && !rental.doubted_at.is_some_and(is_early);
                        if unplaced {
                            rental.doubted_at = None;
                        }
                        state.unsaved |= rental.class != *class || rental.unplaced != unplaced;
                        rental.class = *class;
                        rental.unplaced = unplaced;
                    }
                    None => {
                        state.book.rentals.push(Rental {
                            marketplace: marketplace.clone(),
                            gpu: gpu.clone(),
                            class: *class,
                            since: now,
                            unplaced,
                            missed: false,
                            missed_at: Duration::ZERO,
                            doubted_at: None,
                        });
                        state.unsaved = true;
                    }
                }
            }
            // A renter that one look does not find can still be there.
            let rentals = &state.book.rentals;
            let is_open = |it: &Rental| it.unplaced && it.missed && it.marketplace == *marketplace;
            match &seen.somewhere {
                Some(somewhere) => {
                    let latest = somewhere.count;
                    let known = state.counted[index].filter(|known| latest < known.count);
                    let known = known.map(|known| Counted {
                        latest,
                        fewer_at: known.fewer_at.or(Some(elapsed)),
                        ..known
                    });
                    let is_early =
                        |known: &Counted| known.fewer_at.is_some_and(|first| since < first + TICK);
                    state.counted[index] = known.filter(is_early).or(Some(Counted {
                        count: latest,
                        latest,
                        fewer_at: None,
                    }));
                }
                None if rentals.iter().any(is_open) => {}
                None => state.counted[index] = None,
            }
        }
        self.find_overdue(desk, state);
        self.find_conflicts(state);
    }

    /// Works out from the last look and from who holds what now which blocks
    /// should be there and are not.
    fn find_overdue(&self, desk: &Desk, state: &mut State) {
        for (index, adapter) in self.parts.adapters.iter().enumerate() {
            let need = Need::of(state, adapter.marketplace(), adapter.scope());
            state.troubles[index].overdue = desk.overdue(index, &need);
        }
    }

    /// Finds the GPUs that two marketplaces have a renter on, and tells the host
    /// of each once, for as long as it is so. A renter that a look missed may
    /// still be there: what was told of them stands until they have gone, and
    /// nothing new is told of them. A renter on a GPU that is only kept for another
    /// marketplace is alone there, and is told of as that.
    ///
    /// Where a marketplace does not say which GPUs its renters have, it is a double booking only
    /// if there are too many of them for the GPUs that are left. Else the host is told that
    /// nobody can say.
    fn find_conflicts(&self, state: &mut State) {
        let now = self.parts.clock.now();
        let mut found = self.find_unplaced(state);
        let State {
            book,
            conflicts,
            unsaved,
            ..
        } = state;
        let mut note = |gpu: &GpuId, first: &Marketplace, second: &Marketplace, is_seen| {
            let marketplaces = [first.clone(), second.clone()];
            let gpu = gpu.clone();
            found.push((Alert::DoubleBooking { gpu, marketplaces }, is_seen));
        };
        let mut on_a_kept_one = Vec::new();
        for hold in &mut book.holds {
            for rental in book.rentals.iter().filter(|rental| !rental.unplaced) {
                if hold.phase == Phase::Granted
                    && hold.gpus.contains(&rental.gpu)
                    && hold.marketplace != rental.marketplace
                {
                    if rental.is_shown() && hold.conflict_since.is_none() {
                        hold.conflict_since = Some(now);
                        *unsaved = true;
                    }
                    if rental.is_shown()
                        && !hold.block_failed
                        && hold.shown_by.contains(&rental.marketplace)
                    {
                        hold.block_failed = true;
                        *unsaved = true;
                    }
                    let (first, second) = (&hold.marketplace, &rental.marketplace);
                    if hold.kind != Kind::Standing {
                        note(&rental.gpu, first, second, rental.is_shown());
                        continue;
                    }
                    let who = (rental.gpu.clone(), first.clone(), second.clone());
                    on_a_kept_one.push((who, rental.is_shown()));
                }
            }
        }
        for (index, first) in book.rentals.iter().enumerate() {
            for second in &book.rentals[index + 1..] {
                if first.gpu == second.gpu && !first.unplaced && !second.unplaced {
                    let is_seen = first.is_shown() && second.is_shown();
                    note(&first.gpu, &first.marketplace, &second.marketplace, is_seen);
                }
            }
        }
        for ((gpu, first, marketplace), is_seen) in on_a_kept_one {
            let has_two = found.iter().any(|(alert, _)| match alert {
                Alert::DoubleBooking {
                    gpu: at,
                    marketplaces,
                } => *at == gpu && marketplaces.contains(&first),
                _ => false,
            });
            if !has_two {
                let text = format!(
                    "it has a renter on {gpu}, which is kept for {first}. {first} gets that GPU once \
                     they have gone"
                );
                found.push((Alert::Notice { marketplace, text }, is_seen));
            }
        }
        let before = std::mem::take(conflicts);
        for (alert, is_seen) in found {
            let is_told = before.contains(&alert) || conflicts.contains(&alert);
            if is_seen && !is_told {
                self.parts.alerts.raise(&alert);
            }
            if (is_seen || is_told) && !conflicts.contains(&alert) {
                conflicts.push(alert);
            }
        }
    }

    /// What there is to tell of the renters of whom nobody says which GPUs they have.
    fn find_unplaced(&self, state: &mut State) -> Vec<(Alert, bool)> {
        let now = self.parts.clock.now();
        let mut found = Vec::new();
        for (adapter, counted) in self.parts.adapters.iter().zip(&state.counted) {
            // What was written down can be older than its last word. So it has to answer first.
            let Some(counted) = counted else {
                continue;
            };
            let marketplace = adapter.marketplace();
            let own = state.book.rentals.iter();
            let own = own.filter(|rental| rental.marketplace == *marketplace);
            let could_be: BTreeSet<&GpuId> = own.clone().map(|rental| &rental.gpu).collect();
            let mut unsure = own.filter(|rental| rental.unplaced).peekable();
            let is_seen = unsure.peek().is_some_and(|rental| !rental.missed);
            // Who surely has each of them beside this marketplace, and whether that was seen now.
            let holds = state.book.holds.iter();
            let holds = holds.filter(|hold| hold.has_someone() && hold.marketplace != *marketplace);
            let held = holds.flat_map(|it| it.gpus.iter().map(|gpu| (gpu, &it.marketplace, true)));
            let rentals = state.book.rentals.iter();
            let rentals = rentals.filter(|it| !it.unplaced && it.marketplace != *marketplace);
            let rented = rentals.map(|it| (&it.gpu, &it.marketplace, it.is_shown()));
            let mut others: BTreeMap<&GpuId, (&Marketplace, bool)> = BTreeMap::new();
            for (gpu, who, is_shown) in held.chain(rented) {
                let known = others.get(gpu).is_some_and(|(_, is_shown)| *is_shown);
                if could_be.contains(gpu) && !known {
                    others.insert(gpu, (who, is_shown));
                }
            }
            let left = could_be.len() - others.len();
            if unsure.peek().is_some() && counted.count > left {
                let shown = others.values().filter(|(_, is_shown)| *is_shown).count();
                let is_seen = is_seen && counted.latest > could_be.len() - shown;
                let alert = Alert::TooManyRented {
                    marketplace: marketplace.clone(),
                    gpus: others.into_keys().cloned().collect(),
                };
                found.push((alert, is_seen));
                continue;
            }
            for rental in unsure {
                let Some((who, is_shown)) = others.get(&rental.gpu) else {
                    continue;
                };
                let text = format!(
                    "somebody rents a part of this machine there, and it does not say which GPUs. \
                     So hostmux cannot tell whether {} is one of them, which {who} has",
                    rental.gpu
                );
                let marketplace = marketplace.clone();
                let is_seen = !rental.missed && *is_shown;
                found.push((Alert::Notice { marketplace, text }, is_seen));
            }
        }
        found.extend(self.find_too_many_together(state));
        // A hold that leaves too few is met, whoever has the other GPUs.
        for (adapter, counted) in self.parts.adapters.iter().zip(&state.counted) {
            let marketplace = adapter.marketplace();
            let own = state.book.rentals.iter();
            let own = own.filter(|it| it.marketplace == *marketplace && !it.missed);
            let could_be: BTreeSet<&GpuId> = own.map(|rental| &rental.gpu).collect();
            for hold in &mut state.book.holds {
                let left = could_be.iter().filter(|gpu| !hold.gpus.contains(**gpu));
                let left = left.count();
                let is_met = hold.has_someone()
                    && hold.marketplace != *marketplace
                    && !could_be.is_empty()
                    && counted.is_some_and(|it| it.latest > left);
                if is_met && hold.conflict_since.is_none() {
                    hold.conflict_since = Some(now);
                    state.unsaved = true;
                }
                if is_met && !hold.block_failed && hold.shown_by.contains(marketplace) {
                    hold.block_failed = true;
                    state.unsaved = true;
                }
            }
        }
        found
    }

    /// The same for all those together who do not say which GPUs their renters have: what each of
    /// them counts may fit, and the sum not. The last of them is named, which has renters on more
    /// GPUs than the others leave it.
    fn find_too_many_together(&self, state: &State) -> Option<(Alert, bool)> {
        let counted = self.parts.adapters.iter().zip(&state.counted);
        let counted = counted.filter_map(|(it, counted)| Some((it.marketplace(), (*counted)?)));
        let of = |name: &Marketplace| {
            let name = name.clone();
            state
                .book
                .rentals
                .iter()
                .filter(move |it| it.marketplace == name)
        };
        let silent: Vec<_> = counted
            .filter(|(name, _)| of(name).any(|it| it.unplaced))
            .collect();
        let (last, _) = silent.last().filter(|_| silent.len() > 1)?;
        let is_silent = |name: &Marketplace| silent.iter().any(|(it, _)| *it == name);
        let could_be: BTreeSet<&GpuId> = silent
            .iter()
            .flat_map(|(name, _)| of(name).map(|it| &it.gpu))
            .collect();
        // Whoever else surely has one of them leaves one less.
        let holds = state.book.holds.iter();
        let holds = holds.filter(|hold| hold.has_someone() && !is_silent(&hold.marketplace));
        let held = holds.flat_map(|hold| hold.gpus.iter().map(|gpu| (gpu, true)));
        let rented = state.book.rentals.iter();
        let rented = rented.filter(|it| !it.unplaced && !is_silent(&it.marketplace));
        let rented = rented.map(|it| (&it.gpu, it.is_shown()));
        let others: BTreeSet<(&GpuId, bool)> = held
            .chain(rented)
            .filter(|(gpu, _)| could_be.contains(gpu))
            .collect();
        let has = |only_shown: bool| {
            let others = others
                .iter()
                .filter(|(_, is_shown)| *is_shown || !only_shown);
            others.map(|(gpu, _)| gpu).collect::<BTreeSet<_>>().len()
        };
        let count: usize = silent.iter().map(|(_, it)| it.count).sum();
        if count + has(false) <= could_be.len() {
            return None;
        }
        let latest: usize = silent.iter().map(|(_, it)| it.latest).sum();
        let is_answer = |name: &Marketplace| of(name).any(|it| it.unplaced && !it.missed);
        let is_seen =
            silent.iter().all(|(name, _)| is_answer(name)) && latest + has(true) > could_be.len();
        let alert = Alert::TooManyRented {
            marketplace: (*last).clone(),
            gpus: could_be.into_iter().cloned().collect(),
        };
        Some((alert, is_seen))
    }

    /// Tells the host of each GPU that has gone while someone has it: once when
    /// it goes, and once more if it comes to stop every request. That it no
    /// longer does is told by the marketplace's recovery. It can come to that
    /// anew only after every other marketplace has shown it as blocked.
    fn find_gone(&self, desk: &Desk, state: &mut State) {
        if state.machine_error.is_some() {
            // Nothing says that one has gone or come back.
            return;
        }
        let holds = state.book.holds.iter();
        let holds = holds.filter(|hold| hold.phase == Phase::Granted);
        let held = holds.flat_map(|hold| {
            let gpus = hold.gpus.iter();
            gpus.map(|gpu| (gpu, &hold.marketplace, hold.id.clone()))
        });
        // One that a renter only could have is no GPU of theirs that has gone. What was told of
        // it before stands until they are gone too.
        let was_told = |it: &Rental| {
            let key = (it.gpu.clone(), it.marketplace.to_string());
            state.gone.get(&key).copied()
        };
        let is_gone = |it: &Rental| state.reading.gpus.iter().all(|known| known.id != it.gpu);
        let rentals = state.book.rentals.iter();
        let unplaced = rentals.clone().filter(|it| it.unplaced && is_gone(it));
        let mut gone: BTreeMap<(GpuId, String), bool> = unplaced
            .filter_map(|it| {
                was_told(it).map(|told| ((it.gpu.clone(), it.marketplace.to_string()), told))
            })
            .collect();
        let rentals = rentals.filter(|it| !it.unplaced);
        let rented = rentals.map(|rental| {
            let marketplace = &rental.marketplace;
            (&rental.gpu, marketplace, marketplace.to_string())
        });
        for (gpu, holder, had_by) in held.chain(rented) {
            if state.reading.gpus.iter().any(|known| known.id == *gpu) {
                continue;
            }
            // Nobody's own marketplace has to block a GPU for them.
            let mut troubles = state.troubles.iter().zip(&self.parts.adapters);
            let stops_requests = troubles.any(|(trouble, adapter)| {
                trouble.overdue.contains(gpu) && adapter.marketplace() != holder
            });
            let key = (gpu.clone(), had_by);
            let was_told = state.gone.get(&key).copied();
            let mut others = self.parts.adapters.iter().enumerate();
            let is_shown = others.all(|(index, adapter)| {
                let need = Need::of(state, adapter.marketplace(), adapter.scope());
                adapter.marketplace() == holder || !desk.may_miss(index, &need, gpu)
            });
            let has_stopped = was_told == Some(true) && !is_shown;
            if was_told.is_none_or(|_| stops_requests && !has_stopped) {
                self.parts.alerts.raise(&Alert::GpuGone {
                    gpu: key.0.clone(),
                    had_by: key.1.clone(),
                    stops_requests,
                });
            }
            gone.insert(key, stops_requests || has_stopped);
        }
        state.gone = gone;
    }

    /// Tells the host when a marketplace's trouble starts and when it is over.
    /// One outage can show in several ways, one after the other, and is told
    /// once. What is wrong now is in the status.
    fn tell(&self, desk: &Desk, state: &mut State) {
        for (index, adapter) in self.parts.adapters.iter().enumerate() {
            let trouble = &mut state.troubles[index];
            let error = trouble.error();
            let is_over = error.is_none() && !desk.has_refused(index);
            let stops_holds = trouble.is_any();
            // One that stopped nothing yet when it was told, and now does, is worse.
            let is_worse = stops_holds && !trouble.is_stop_told;
            if (trouble.is_told && !is_over && !is_worse) || (!trouble.is_told && error.is_none()) {
                continue;
            }
            trouble.is_told = error.is_some();
            trouble.is_stop_told = stops_holds;
            let marketplace = adapter.marketplace().clone();
            self.parts.alerts.raise(&match error {
                Some(error) => Alert::Unhealthy {
                    marketplace,
                    error,
                    stops_holds,
                },
                None => Alert::Recovered(marketplace),
            });
        }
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

    /// Has the rental record follow the state, which was saved before. Nothing here is refused
    /// or undone if the record cannot be written: the host is told once, and the next look
    /// writes what is missing.
    #[cfg(feature = "usage")]
    fn write_usage(&self, state: &State, is_look: bool) {
        let Some(usage) = &self.usage else {
            return;
        };
        let (now, elapsed) = (self.parts.clock.now(), self.parts.clock.elapsed());
        if let Some(why) = usage.follow(now, elapsed, usage::who(state), is_look) {
            self.parts.alerts.raise(&Alert::UsageNotRecorded(why));
        }
    }

    #[cfg(not(feature = "usage"))]
    #[allow(clippy::unused_self)]
    const fn write_usage(&self, _: &State, _: bool) {}

    /// The rental record, if one is kept, with every marketplace that is connected.
    #[cfg(feature = "usage")]
    pub(crate) fn usage(&self) -> Option<(&crate::usage::Usage, &[Marketplace])> {
        let usage = self.usage.as_deref()?;
        Some((usage, &self.everyone))
    }

    /// Tells everyone who is waiting that something may have changed.
    fn announce(&self, state: &mut State) {
        state.version += 1;
        self.changed.notify_all();
    }

    /// Brings every marketplace's blocks in line with the state. Every one is
    /// tried, whatever the others answer. It follows every look, once.
    fn settle(&self, desk: &mut Desk) {
        for index in 0..self.parts.adapters.len() {
            let adapter = &*self.parts.adapters[index];
            let need = {
                let mut state = self.state();
                if state.is_troubled() {
                    // Nobody makes way for a hold that cannot be granted.
                    for hold in &mut state.book.holds {
                        hold.displaces = false;
                    }
                }
                Need::of(&state, adapter.marketplace(), adapter.scope())
            };
            let result = desk.settle(index, adapter, &need);
            let mut state = self.state();
            if state.troubles[index].act != result.as_ref().err().cloned() {
                state.troubles[index].act = result.err();
                self.announce(&mut state);
            }
        }
        let mut state = self.state();
        let before = state.troubles.clone();
        self.find_overdue(desk, &mut state);
        if state.troubles != before {
            self.announce(&mut state);
        }
        self.find_gone(desk, &mut state);
        self.tell(desk, &mut state);
    }

    /// Whether every block that anyone needs was accepted and is shown, but for
    /// those that wait for a renter to make way.
    fn is_all_confirmed(&self, desk: &Desk, state: &State) -> bool {
        !state.is_troubled()
            && self
                .parts
                .adapters
                .iter()
                .enumerate()
                .all(|(index, adapter)| {
                    let need = Need::of(state, adapter.marketplace(), adapter.scope());
                    desk.has_taken_all(index, &need) && desk.missing(index, &need).next().is_none()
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
        let seen = self.look_anew(&mut desk);
        let admitted = {
            let mut state = self.state();
            self.absorb(&desk, &mut state, &seen);
            let admitted = self
                .admit(&state, &seen, &holder, request)
                .and_then(|displacing| match present() {
                    true => Ok(displacing),
                    false => Err(Refusal::CallerGone),
                })
                .and_then(|displacing| self.record(&mut state, &holder, request, displacing));
            if admitted.is_err() && state.unsaved {
                // A restart is to know what this look showed. Tried again at the
                // next tick if it fails.
                let _ = self.save(&mut state);
            }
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
        let mut displaces = false;
        // Step 2: block the GPUs on every watched marketplace, and whatever else
        // is missing there: this hold is not granted without it.
        desk.hurry();
        self.settle(&mut desk);
        let mut is_anew = true;
        loop {
            // Step 3: read again what they report and what is running. Who waits for a renter to go
            // looks often, and a marketplace may keep its answer meanwhile. None that is kept grants
            // anything.
            let seen = match std::mem::take(&mut is_anew) {
                true => self.look_anew(&mut desk),
                false => self.look(&mut desk),
            };
            let has_kept = self.parts.adapters.iter().any(|it| it.has_kept());
            // Step 4: grant, or undo.
            let verdict = {
                let mut state = self.state();
                self.absorb(&desk, &mut state, &seen);
                match self.judge(&desk, &state, &seen, &id) {
                    // Losing the race explains a failed block better than the
                    // failure does. A block that is missing for someone else
                    // refuses this hold too.
                    Verdict::Clear | Verdict::Waiting if state.is_troubled() => {
                        Verdict::Refused(Refusal::BlockUnconfirmed)
                    }
                    Verdict::Clear | Verdict::Waiting if !present() => {
                        Verdict::Refused(Refusal::CallerGone)
                    }
                    // Something was wrong during the wait, so the renters were
                    // told to stay.
                    Verdict::Waiting if displaces && !state.displaces(&id) => {
                        Verdict::Refused(Refusal::BlockUnconfirmed)
                    }
                    Verdict::Waiting if self.parts.clock.elapsed() >= deadline => {
                        Verdict::Refused(match displaces {
                            true => Refusal::DisplacementTimedOut,
                            false => Refusal::BlockUnconfirmed,
                        })
                    }
                    Verdict::Clear if has_kept => {
                        is_anew = true;
                        Verdict::Waiting
                    }
                    Verdict::Clear => match self.grant(&mut state, &id) {
                        Ok(view) => Verdict::Granted(view),
                        Err(refusal) => Verdict::Refused(refusal),
                    },
                    other => other,
                }
            };
            match verdict {
                Verdict::Granted(view) => {
                    self.settle(&mut desk);
                    return Ok(view);
                }
                Verdict::Refused(refusal) => {
                    self.undo(&mut desk, &id, refusal);
                    return Err(refusal);
                }
                Verdict::Clear | Verdict::Waiting if is_anew => continue,
                Verdict::Clear | Verdict::Waiting => {}
            }
            if !displaces {
                let mut state = self.state();
                if self.is_all_confirmed(&desk, &state) {
                    // Only now are the renters asked to go.
                    for hold in state.book.holds.iter_mut().filter(|hold| hold.id == id) {
                        hold.displaces = true;
                    }
                    displaces = true;
                    self.announce(&mut state);
                    drop(state);
                    self.settle(&mut desk);
                    continue;
                }
            }
            self.settle(&mut desk);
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
        // A rehearsal needs the blocks too, so it waits for the repair as well.
        if self.needs_repair(state, Some(holder)) {
            return Err(Refusal::NeedsRepair);
        }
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
        let is_well = |seen: &Result<Observation, AdapterError>| {
            seen.as_ref().is_ok_and(|seen| seen.wrong.is_none())
        };
        if !seen.adapters.iter().all(is_well) {
            return Err(Refusal::MarketplaceUnavailable);
        }

        // Without time for a renter to clear, nobody is asked to.
        let may_displace = self.parts.priority.may_displace()
            && !request.wait.is_zero()
            && request.class == Class::OnDemand
            && request.kind == Kind::Renter;
        let yields = |hold: &Hold| {
            may_displace && hold.class == Class::Interruptible && hold.marketplace != *holder
        };
        let mut displacing = BTreeSet::new();
        for gpu in &request.gpus {
            let has_own = request.kind == Kind::Standing && state.has_renter(holder, gpu);
            for hold in state.holds_on(gpu) {
                if has_own && hold.is_renter_of(holder) {
                    // The GPU is kept for the marketplace that has it already.
                } else if hold.kind == Kind::Standing && hold.phase == Phase::Granted {
                    // Kept for this very marketplace, and it asks to use it.
                    if hold.marketplace != *holder || request.kind != Kind::Renter {
                        return Err(Refusal::GpuHeld);
                    }
                } else if hold.phase == Phase::Granted && yields(hold) {
                    displacing.insert(gpu.clone());
                } else {
                    return Err(Refusal::GpuHeld);
                }
            }
            for rental in state.rentals_on(gpu) {
                if has_own && rental.marketplace == *holder {
                    continue;
                }
                let makes_way = may_displace && state.can_make_way(rental);
                if !makes_way || rental.marketplace == *holder {
                    return Err(Refusal::GpuHeld);
                }
                displacing.insert(gpu.clone());
            }
            if reading.busy.contains(gpu) && !displacing.contains(gpu) && !has_own {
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
            lost_a_block: false,
            shown_by: BTreeSet::new(),
            block_failed: false,
            abandoned: false,
            displaces: false,
            waits_until: (!displacing.is_empty()).then(|| now.plus(request.wait)),
            displacing,
        });
        if let Err(refusal) = self.save(state) {
            state.book.holds.pop();
            return Err(refusal);
        }
        if request.kind == Kind::Rehearsal {
            // Nothing that is said of an earlier one counts from here on.
            state.untold = None;
        }
        Ok(id)
    }

    /// Whether the GPUs of a pending hold are its holder's alone.
    fn judge(&self, desk: &Desk, state: &State, seen: &Seen, id: &str) -> Verdict {
        let Some(hold) = state.hold(id) else {
            return Verdict::Refused(Refusal::UnknownHold);
        };
        let Ok(reading) = &seen.machine else {
            return Verdict::Refused(Refusal::MachineUnreadable);
        };
        // Either may have come while this hold waited for a renter to clear.
        if self.needs_repair(state, Some(&hold.marketplace)) {
            return Verdict::Refused(Refusal::NeedsRepair);
        }
        if state.book.sharing.state == Proof::Failed && hold.kind != Kind::Rehearsal {
            return Verdict::Refused(Refusal::SharingFailed);
        }
        let mut waiting = false;
        for gpu in &hold.gpus {
            let displacing = hold.displacing.contains(gpu);
            if !reading.gpus.iter().any(|known| known.id == *gpu) {
                return Verdict::Refused(Refusal::UnknownGpu);
            }
            let keeper = &hold.marketplace;
            let has_own = hold.kind == Kind::Standing && state.has_renter(keeper, gpu);
            for rental in state.rentals_on(gpu) {
                if has_own && rental.marketplace == *keeper {
                    continue;
                }
                if !displacing || !state.can_make_way(rental) {
                    return Verdict::Refused(Refusal::GpuHeld);
                }
                waiting = true;
            }
            let mut others = state.holds_on(gpu).filter(|other| {
                other.id != hold.id
                    && other.kind != Kind::Standing
                    && !(has_own && other.is_renter_of(keeper))
            });
            if others.next().is_some() {
                if !displacing {
                    return Verdict::Refused(Refusal::GpuHeld);
                }
                waiting = true;
            }
            if reading.busy.contains(gpu) && !has_own {
                if !displacing {
                    return Verdict::Refused(Refusal::GpuBusy);
                }
                waiting = true;
            }
        }
        for (index, seen) in seen.adapters.iter().enumerate() {
            let adapter = &self.parts.adapters[index];
            let Some(seen) = seen.as_ref().ok().filter(|seen| seen.wrong.is_none()) else {
                return Verdict::Refused(Refusal::MarketplaceUnavailable);
            };
            if hold.marketplace == *adapter.marketplace() {
                continue;
            }
            // A block that merely appears is no ground for a grant. It is asked
            // for like one that is missing, and the next look decides.
            let need = Need::of(state, adapter.marketplace(), adapter.scope());
            waiting |= !desk.has_taken(index, &need, &hold.gpus);
            if seen.unsettled || !hold.gpus.is_subset(&seen.blocked) {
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
        hold.displaces = false;
        hold.waits_until = None;
        if let Err(refusal) = self.save(state) {
            state.book.holds[at] = pending;
            return Err(refusal);
        }
        for (trouble, adapter) in state.troubles.iter_mut().zip(&self.parts.adapters) {
            if *adapter.marketplace() != pending.marketplace {
                // It has just shown every block that it was asked for.
                trouble.unshown.clear();
            }
        }
        self.write_usage(state, false);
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
        self.drop_hold(desk, id, refusal);
        self.settle(desk);
    }

    fn drop_hold(&self, desk: &Desk, id: &str, refusal: Refusal) {
        let mut state = self.state();
        let at = state.book.holds.iter().position(|hold| hold.id == id);
        if let Some(at) = at {
            if refusal == Refusal::StorageFailed && self.save(&mut state).is_err() {
                let hold = &mut state.book.holds[at];
                hold.abandoned = true;
                hold.displacing.clear();
                hold.displaces = false;
                hold.waits_until = None;
                self.announce(&mut state);
                return;
            }
            self.note_unshown(desk, &mut state, at, refusal);
            // A rehearsal that is refused has shown nothing, also if its block was not made: a
            // renter who took the GPU at that moment may be shown only later.
            state.book.holds.remove(at);
            // The kept book still has the hold as pending if this fails, and a
            // pending hold is dropped at a start.
            let _ = self.save(&mut state);
            self.announce(&mut state);
        }
    }

    /// Notes which marketplaces did not show a block of this hold, which is
    /// refused for it. Once the hold is gone, nothing else would say so.
    fn note_unshown(&self, desk: &Desk, state: &mut State, at: usize, refusal: Refusal) {
        for (index, adapter) in self.parts.adapters.iter().enumerate() {
            let need = Need::of(state, adapter.marketplace(), adapter.scope());
            let hold = &state.book.holds[at];
            let overdue = &state.troubles[index].overdue;
            let unshown: Vec<GpuId> = desk
                .missing(index, &need)
                .filter(|gpu| hold.gpus.contains(*gpu))
                .filter(|gpu| refusal == Refusal::BlockUnconfirmed || overdue.contains(*gpu))
                .cloned()
                .collect();
            state.troubles[index].unshown.extend(unshown);
        }
    }

    /// Gives a hold's GPUs back. They are unblocked everywhere once nobody else
    /// needs them blocked, and a marketplace that cannot be reached is asked
    /// again until it does.
    ///
    /// The last rehearsal can be released without an outcome and once more with one.
    /// Whether what left the offers comes back shows only after the release.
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
        if outcome.is_some() && caller.is_host() {
            let told = self.state().untold.take_if(|hold| hold.id == id);
            if let Some(hold) = told {
                if outcome == Some(Outcome::Failed) {
                    // Before the look, which takes long enough to be cut off.
                    let mut state = self.state();
                    self.prove(&mut state, Proof::Failed, None);
                    let _ = self.save(&mut state);
                }
                self.learn(&mut desk, &hold, outcome);
                return Ok(HoldView::new(&hold, None));
            }
        }
        releasable(&self.state(), caller, id, outcome)?;
        // A renter who came since the last tick counts, and so does what the
        // marketplaces report now. One that does not answer stops no release.
        let seen = self.look_anew(&mut desk);
        let released = {
            let mut state = self.state();
            self.absorb(&desk, &mut state, &seen);
            self.take_out(&mut state, caller, id, outcome)
        };
        self.settle(&mut desk);
        let hold = released?;
        self.learn(&mut desk, &hold, outcome);
        Ok(HoldView::new(&hold, None))
    }

    /// Writes a release down. That a rehearsal failed goes down with it, as far as it is
    /// known by now: the hold that says so is gone from then on, and a coordinator that
    /// ends before the look after the release could not know it any more.
    fn take_out(
        &self,
        state: &mut State,
        caller: &Caller,
        id: &str,
        outcome: Option<Outcome>,
    ) -> Result<Hold, Refusal> {
        let at = releasable(state, caller, id, outcome)?;
        let hold = state.book.holds.remove(at);
        let sharing = state.book.sharing;
        if hold.kind == Kind::Rehearsal && (hold.block_failed || outcome == Some(Outcome::Failed)) {
            self.prove(state, Proof::Failed, None);
        }
        if let Err(refusal) = self.save(state) {
            state.book.holds.insert(at, hold);
            state.book.sharing = sharing;
            return Err(refusal);
        }
        self.write_usage(state, false);
        self.announce(state);
        Ok(hold)
    }

    /// What a hold that has run its course says about sharing.
    fn learn(&self, desk: &mut Desk, hold: &Hold, outcome: Option<Outcome>) {
        let rehearsal = hold.kind == Kind::Rehearsal;
        let first =
            hold.kind == Kind::Renter && self.state().book.sharing.state == Proof::NotYetProven;
        if !rehearsal && !first {
            return;
        }
        // What is needed now is what the blocks were just brought in line with.
        let needs: Vec<Need> = {
            let state = self.state();
            let adapters = self.parts.adapters.iter();
            adapters
                .map(|adapter| Need::of(&state, adapter.marketplace(), adapter.scope()))
                .collect()
        };
        let seen = self.look_anew(desk);
        let end = self.end_of(hold, &seen, &needs);
        let proof = match (rehearsal, end, outcome) {
            (true, End::Wrong, _) | (true, _, Some(Outcome::Failed)) => Some(Proof::Failed),
            // That a block came and went is not that it did something. Only the caller
            // looked at what is offered meanwhile.
            (true, _, None) => None,
            (_, End::Returned, _) | (true, End::Unclear, Some(Outcome::Passed)) => {
                Some(Proof::Proven)
            }
            // A renter's hold proves that sharing works, never that it does
            // not: a marketplace that is out of reach is asked again. And an end
            // that nobody saw shows nothing, whatever the caller says of it.
            _ => None,
        };
        {
            let mut state = self.state();
            self.absorb(desk, &mut state, &seen);
            if let Some(proof) = proof {
                let by = match rehearsal {
                    true => Evidence::Rehearsal,
                    false => Evidence::Hold,
                };
                self.prove(&mut state, proof, (proof == Proof::Proven).then_some(by));
            }
            if rehearsal {
                let is_open = outcome.is_none() && proof.is_none();
                state.untold = is_open.then(|| hold.clone());
            }
            if state.unsaved {
                // Tried again at the next tick if it fails.
                let _ = self.save(&mut state);
            }
            self.announce(&mut state);
        }
        // A renter may have come the moment the GPUs were free.
        self.settle(desk);
    }

    /// How the end of a released hold looks in the look after its release.
    /// `needs` is what was still to be blocked on each marketplace then. The worst
    /// marketplace decides, and what is in doubt shows nothing.
    fn end_of(&self, hold: &Hold, seen: &Seen, needs: &[Need]) -> End {
        let mut end = if hold.block_failed {
            End::Wrong
        } else if hold.conflict_since.is_some() || hold.lost_a_block {
            End::Unseen
        } else {
            End::Returned
        };
        let has_all = seen.machine.as_ref().is_ok_and(|reading| {
            let mut gpus = hold.gpus.iter();
            gpus.all(|gpu| reading.gpus.iter().any(|known| known.id == *gpu))
        });
        for (index, seen) in seen.adapters.iter().enumerate() {
            end = end.max(match seen {
                Err(_) => End::Unseen,
                // It had nothing to give back.
                Ok(seen) if seen.off_market => End::Unclear,
                // One that must stay blocked cannot have come back, even if it
                // is open: its block was lost.
                Ok(_) if needs[index].includes(&hold.gpus) => End::Unclear,
                // One that has gone from the machine is open for that reason.
                Ok(seen) if seen.blocked.is_disjoint(&hold.gpus) => match has_all {
                    true => End::Returned,
                    false => End::Unclear,
                },
                Ok(_) if !needs[index].is_empty() => End::Unclear,
                Ok(_) => {
                    let marketplace = self.parts.adapters[index].marketplace().clone();
                    let was_shown = hold.shown_by.contains(&marketplace);
                    self.parts.alerts.raise(&Alert::StillBlocked(marketplace));
                    match was_shown {
                        true => End::Wrong,
                        false => End::Unseen,
                    }
                }
            });
        }
        end
    }

    fn prove(&self, state: &mut State, proof: Proof, shown_by: Option<Evidence>) {
        state.book.sharing = Sharing {
            state: proof,
            since: Some(self.parts.clock.now()),
            shown_by,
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
            status: view::status(
                state,
                caller,
                &self.everyone,
                self.needs_repair(state, caller.marketplace()),
                self.parts.settings_digest.as_ref(),
            ),
            gpus: view::gpus(state, caller, self.parts.priority.may_displace()),
        }
    }

    /// Everything that the host is to know, at one moment.
    #[must_use]
    pub fn report(&self) -> Report {
        let alerts = self.recent.notes();
        let state = self.state();
        let View { status, gpus } = self.view_of(&state, &Caller::Host);
        view::report(self, &state, status, gpus, alerts)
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
