//! What a caller is shown, and nothing more.
//!
//! Every answer and every event is made here from the caller's side, so the
//! rule about what one marketplace may learn of another is kept in one place.

use serde::Serialize;

use super::book::{Hold, Kind, Phase, Proof, Sharing};
use super::note::Note;
use super::{Alert, Caller, Coordinator, State};
use crate::VERSION;
use crate::adapter::AdapterError;
use crate::clock::Timestamp;
use crate::names::{Class, GpuId, Marketplace, Reference};

/// Whether anyone holds a GPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Occupancy {
    /// Nobody does.
    Free,
    /// Someone does.
    Held,
}

/// One GPU, as one caller sees it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct GpuView {
    /// The identifier that stays the same.
    pub id: GpuId,
    /// Its number today, or nothing if the machine no longer has it.
    pub index: Option<u32>,
    /// The model.
    pub name: Option<String>,
    /// Whether it is held.
    pub state: Occupancy,
    /// Whether a hold from this caller could be granted without displacing
    /// anyone.
    pub available: bool,
    /// Who holds it.
    pub holder: Option<Marketplace>,
    /// The holder's kind of renter.
    pub class: Option<Class>,
    /// Whether an on-demand renter of this caller may take it.
    pub reclaimable: bool,
    /// Since when it is held.
    pub since: Option<Timestamp>,
    /// Whether a renter has it, and it is not only kept for a marketplace, asked for or
    /// tested with. Nothing where another marketplace holds it: who uses what is kept for
    /// them is theirs to know.
    pub rented: Option<bool>,
    /// The caller's own holds on it. The host sees everyone's.
    pub holds: Vec<HoldView>,
}

/// A hold, as its holder and the host see it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HoldView {
    /// Names the hold when it is released.
    pub id: String,
    /// The caller's own reference.
    #[serde(rename = "ref")]
    pub reference: Reference,
    /// Who holds the GPUs.
    pub marketplace: Marketplace,
    /// The GPUs.
    pub gpus: Vec<GpuId>,
    /// The disk that is kept for it.
    pub disk_gb: u64,
    /// The kind of renter.
    pub class: Class,
    /// Why it exists.
    pub kind: Kind,
    /// How far it has come.
    pub phase: Phase,
    /// Since when.
    pub since: Timestamp,
    /// When another marketplace's renter was first seen on one of its GPUs.
    pub conflict_since: Option<Timestamp>,
    /// Until when an on-demand renter elsewhere waits for its release.
    pub reclaim_by: Option<Timestamp>,
}

impl HoldView {
    /// A hold as the book has it. Whether someone waits for it is not in the book.
    #[must_use]
    pub fn of_the_book(hold: &Hold) -> Self {
        Self::new(hold, None)
    }

    pub(super) fn new(hold: &Hold, reclaim_by: Option<Timestamp>) -> Self {
        Self {
            id: hold.id.clone(),
            reference: hold.reference.clone(),
            marketplace: hold.marketplace.clone(),
            gpus: hold.gpus.iter().cloned().collect(),
            disk_gb: hold.disk_gb,
            class: hold.class,
            kind: hold.kind,
            phase: hold.phase,
            since: hold.since,
            conflict_since: hold.conflict_since,
            reclaim_by,
        }
    }
}

/// What holds are waiting on when none can be granted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Repair {
    /// The last rehearsal failed, and one must pass.
    Rehearsal,
    /// Blocks cannot be made or confirmed. Which marketplace is the cause is
    /// for the host to see, not for a caller.
    Blocks,
    /// The machine's GPUs cannot be read.
    Machine,
    /// The coordinator cannot write to its directory.
    Storage,
    /// Something that setup did on the machine is undone.
    Setup,
}

/// The version of the interface's document that this build serves. From 1.3.0 on it says that the
/// rental record is there, so a build without one stays at 1.2.0. What is newer in its report is a
/// field that a caller who does not know it ignores.
pub const INTERFACE: &str = if cfg!(feature = "usage") {
    "1.4.0"
} else {
    "1.2.0"
};

/// The status read's answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct StatusView {
    /// The version of the interface's document.
    pub interface: &'static str,
    /// The version of hostmux.
    pub version: &'static str,
    /// The caller's marketplace, or nothing for the host.
    pub marketplace: Option<Marketplace>,
    /// Whether the caller can be granted holds now.
    pub can_take_holds: bool,
    /// If not, what must be repaired first.
    pub repair: Option<Repair>,
    /// Whether sharing has been shown to work, and since when.
    pub sharing: Sharing,
    /// The names of the other marketplaces on the machine.
    pub other_marketplaces: Vec<Marketplace>,
    /// The SHA-256 of the settings that the coordinator read when it started. Nothing for a
    /// marketplace: what the host has set is not its to know.
    pub settings_digest: Option<String>,
}

/// Everything a caller can see at one moment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct View {
    /// The status read's answer.
    pub status: StatusView,
    /// Every GPU, or nothing while the machine cannot be read.
    pub gpus: Option<Vec<GpuView>>,
}

/// What is wrong with a marketplace that hostmux watches.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProblemKind {
    /// It cannot be reached.
    Unreachable,
    /// It does not take the key, or the key may not do what is needed.
    KeyRefused,
    /// It answers, and something of what it says or does is wrong.
    Failed,
}

/// The same, with what the host reads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Problem {
    /// What kind it is.
    pub kind: ProblemKind,
    /// What it is.
    pub message: String,
    /// No hold is granted while it is so. Otherwise a hold was refused because of it, and
    /// others are granted.
    pub stops_holds: bool,
}

/// One marketplace, as the host sees it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MarketplaceView {
    /// Its short name.
    pub marketplace: Marketplace,
    /// hostmux looks at it and blocks GPUs on it. Otherwise its agent asks.
    pub watched: bool,
    /// Whether the whole machine is blocked there while another marketplace has any of its
    /// GPUs. Nothing for one that is not watched.
    pub blocks_whole_machine: Option<bool>,
    /// The GPUs that the marketplace showed as blocked at the last look that it answered. While it
    /// is `off_market`, every GPU that would need a block is here too, with a block or without.
    /// Nothing before the first look, and for one that is not watched.
    pub blocked: Option<Vec<GpuId>>,
    /// Whether the machine was not on offer there at that look, so that nothing on it can be
    /// rented and no block is needed.
    pub off_market: Option<bool>,
    /// Whether it can be granted holds now. Nothing for one that is watched: it never asks.
    pub can_take_holds: Option<bool>,
    /// What is wrong with it.
    pub problem: Option<Problem>,
    /// The steps of setup that it needs and that no longer hold.
    pub needs_repair: Vec<String>,
}

/// A step of setup that no longer holds, or that cannot be looked at.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct StepView {
    /// The step's name.
    pub step: String,
    /// What it does.
    pub does: String,
    /// The marketplaces that need it.
    pub marketplaces: Vec<Marketplace>,
    /// Since when it is known to be so.
    pub since: Timestamp,
    /// What is wrong.
    pub why: String,
    /// The command that puts it right. None does for one that cannot be looked at.
    pub command: Option<String>,
}

/// One GPU with a renter of two marketplaces on it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DoubleBookingView {
    /// The GPU.
    pub gpu: GpuId,
    /// The marketplaces, the earlier holder first.
    pub marketplaces: [Marketplace; 2],
}

/// A marketplace that rented out more GPUs than others have left, and does not say which. So there
/// is a double booking, and nobody knows on which GPU.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TooManyRentedView {
    /// The marketplace.
    pub marketplace: Marketplace,
    /// The GPUs that others have. At least one of them is the one. Where others do not say either
    /// which they have, these are all that it could be.
    pub gpus: Vec<GpuId>,
}

/// Everything that the host is to know, at one moment. Nobody else is given it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Report {
    /// The status read's answer to the host.
    pub status: StatusView,
    /// Every GPU, or nothing while the machine cannot be read.
    pub gpus: Option<Vec<GpuView>>,
    /// Every marketplace.
    pub marketplaces: Vec<MarketplaceView>,
    /// The steps of setup that no longer hold.
    pub repairs: Vec<StepView>,
    /// The steps that could not be looked at. What was known of them stays.
    pub unclear: Vec<StepView>,
    /// The double bookings that are there now.
    pub double_bookings: Vec<DoubleBookingView>,
    /// Those of which nobody knows the GPU.
    pub too_many_rented: Vec<TooManyRentedView>,
    /// Why the GPUs cannot be read, if so.
    pub machine_error: Option<String>,
    /// Why the coordinator cannot write to its directory, if so.
    pub storage_error: Option<String>,
    /// The last alerts since the coordinator started, the oldest first.
    pub alerts: Vec<Note>,
    /// When the machine and the marketplaces were last looked at.
    pub looked_at: Option<Timestamp>,
    /// When the steps of setup were last looked at.
    pub checked_at: Option<Timestamp>,
    /// What the rental record adds, if one is kept.
    #[cfg(feature = "usage")]
    pub usage: Option<crate::usage::Now>,
}

pub(super) fn report(
    of: &Coordinator,
    state: &State,
    status: StatusView,
    gpus: Option<Vec<GpuView>>,
    alerts: Vec<Note>,
) -> Report {
    let watched = |name: &Marketplace| {
        let mut adapters = of.parts.adapters.iter();
        adapters.position(|adapter| adapter.marketplace() == name)
    };
    let marketplaces = of.everyone.iter().map(|name| {
        let at = watched(name);
        let error = at.and_then(|at| state.troubles[at].error());
        let needs = of.drifted(state);
        let needs = needs.filter(|(check, _)| check.serves.contains(name));
        let shown = at.and_then(|at| state.shown[at].as_ref());
        let caller = Caller::Marketplace(name.clone());
        let is_needed = of.needs_repair(state, Some(name));
        MarketplaceView {
            marketplace: name.clone(),
            watched: at.is_some(),
            blocks_whole_machine: at
                .map(|at| of.parts.adapters[at].scope() == crate::adapter::Scope::Machine),
            blocked: shown.map(|shown| shown.blocked.iter().cloned().collect()),
            off_market: shown.map(|shown| shown.off_market),
            can_take_holds: at.is_none().then(|| {
                self::status(state, &caller, &of.everyone, is_needed, None).can_take_holds
            }),
            problem: error.map(|error| Problem {
                kind: match error {
                    AdapterError::Unreachable(_) => ProblemKind::Unreachable,
                    AdapterError::Denied(_) => ProblemKind::KeyRefused,
                    AdapterError::Moved(_) | AdapterError::Failed(_) => ProblemKind::Failed,
                },
                message: error.to_string(),
                stops_holds: at.is_some_and(|at| state.troubles[at].is_any()),
            }),
            needs_repair: needs.map(|(check, _)| check.step.clone()).collect(),
        }
    });
    let repairs = of.drifted(state).map(|(check, drift)| StepView {
        step: check.step.clone(),
        does: check.says.clone(),
        marketplaces: check.serves.iter().cloned().collect(),
        since: drift.since,
        why: drift.why.clone(),
        command: Some(check.fix.clone()),
    });
    let unclear = of.parts.checks.iter().filter_map(|check| {
        let (since, why) = state.looks.unclear.get(&check.step)?;
        Some(StepView {
            step: check.step.clone(),
            does: check.says.clone(),
            marketplaces: check.serves.iter().cloned().collect(),
            since: *since,
            why: why.clone(),
            command: None,
        })
    });
    let double_bookings = state.conflicts.iter().filter_map(|alert| match alert {
        Alert::DoubleBooking { gpu, marketplaces } => Some(DoubleBookingView {
            gpu: gpu.clone(),
            marketplaces: marketplaces.clone(),
        }),
        _ => None,
    });
    let too_many = state.conflicts.iter().filter_map(|alert| match alert {
        Alert::TooManyRented { marketplace, gpus } => Some(TooManyRentedView {
            marketplace: marketplace.clone(),
            gpus: gpus.clone(),
        }),
        _ => None,
    });
    Report {
        status,
        gpus,
        marketplaces: marketplaces.collect(),
        repairs: repairs.collect(),
        unclear: unclear.collect(),
        double_bookings: double_bookings.collect(),
        too_many_rented: too_many.collect(),
        machine_error: state.machine_error.as_ref().map(ToString::to_string),
        storage_error: state.storage_error.clone(),
        alerts,
        looked_at: state.looked_at,
        checked_at: state.looks.at,
        #[cfg(feature = "usage")]
        usage: of.usage().map(|(usage, _)| usage.now()),
    }
}

pub(super) fn status(
    state: &State,
    caller: &Caller,
    everyone: &[Marketplace],
    needs_repair: bool,
    settings_digest: Option<&String>,
) -> StatusView {
    let repair = if state.machine_error.is_some() {
        Some(Repair::Machine)
    } else if state.storage_error.is_some() {
        Some(Repair::Storage)
    } else if needs_repair {
        // A rehearsal waits for it too.
        Some(Repair::Setup)
    } else if state.book.sharing.state == Proof::Failed {
        Some(Repair::Rehearsal)
    } else if state.troubles.iter().any(super::Trouble::is_any) {
        Some(Repair::Blocks)
    } else {
        None
    };
    StatusView {
        interface: INTERFACE,
        version: VERSION,
        marketplace: caller.marketplace().cloned(),
        can_take_holds: repair.is_none(),
        repair,
        sharing: state.book.sharing,
        other_marketplaces: everyone
            .iter()
            .filter(|name| caller.marketplace() != Some(*name))
            .cloned()
            .collect(),
        settings_digest: settings_digest.filter(|_| caller.is_host()).cloned(),
    }
}

pub(super) fn gpus(state: &State, caller: &Caller, may_displace: bool) -> Option<Vec<GpuView>> {
    if state.machine_error.is_some() {
        return None;
    }
    let mut seen: Vec<GpuView> = state
        .reading
        .gpus
        .iter()
        .map(|gpu| {
            let mut view = one(state, caller, may_displace, &gpu.id);
            view.index = Some(gpu.index);
            view.name = Some(gpu.name.clone());
            view
        })
        .collect();
    // Whoever has a GPU that has gone must still be seen to have it.
    let known: Vec<&GpuId> = state.reading.gpus.iter().map(|gpu| &gpu.id).collect();
    let mut gone: Vec<&GpuId> = state
        .book
        .holds
        .iter()
        .flat_map(|hold| &hold.gpus)
        .chain(state.renters().map(|rental| &rental.gpu))
        .filter(|gpu| !known.contains(gpu))
        .collect();
    gone.sort();
    gone.dedup();
    for gpu in gone {
        let mut view = one(state, caller, may_displace, gpu);
        view.available = false;
        view.reclaimable = false;
        seen.push(view);
    }
    Some(seen)
}

fn one(state: &State, caller: &Caller, may_displace: bool, gpu: &GpuId) -> GpuView {
    let holds: Vec<&Hold> = state.holds_on(gpu).collect();
    let pending = holds.iter().find(|hold| hold.phase == Phase::Pending);
    let taken = holds
        .iter()
        .find(|hold| hold.phase == Phase::Granted && hold.kind != Kind::Standing);
    let standing = holds
        .iter()
        .find(|hold| hold.phase == Phase::Granted && hold.kind == Kind::Standing);
    // Whoever surely has it comes first.
    let rental = state.rentals_on(gpu).min_by_key(|rental| rental.unplaced);

    // Whoever has the GPU now comes before whoever waits for it, and both
    // before a marketplace it is only kept for.
    let of_hold = |hold: &&Hold| (hold.marketplace.clone(), hold.class, hold.since);
    let holder = taken
        .map(of_hold)
        .or_else(|| rental.map(|seen| (seen.marketplace.clone(), seen.class, seen.since)))
        .or_else(|| pending.map(of_hold))
        .or_else(|| standing.map(of_hold));

    let own = |name: &Marketplace| caller.marketplace() == Some(name);
    let is_shown = holder
        .as_ref()
        .is_none_or(|(name, _, _)| caller.is_host() || own(name));
    let is_rented = rental.is_some() || taken.is_some_and(|hold| hold.kind == Kind::Renter);
    let unused = pending.is_none() && taken.is_none() && rental.is_none();
    let kept_from_caller = standing.is_some_and(|hold| !own(&hold.marketplace));
    GpuView {
        id: gpu.clone(),
        index: None,
        name: None,
        state: if holder.is_some() {
            Occupancy::Held
        } else {
            Occupancy::Free
        },
        available: unused && !kept_from_caller && !state.reading.busy.contains(gpu),
        reclaimable: may_displace
            && pending.is_none()
            && !kept_from_caller
            && caller.marketplace().is_some()
            && !unused
            && taken
                .is_none_or(|hold| hold.class == Class::Interruptible && !own(&hold.marketplace))
            && state
                .rentals_on(gpu)
                .all(|seen| state.can_make_way(seen) && !own(&seen.marketplace)),
        since: holder.as_ref().map(|(_, _, since)| *since),
        class: holder.as_ref().map(|(_, class, _)| *class),
        holder: holder.map(|(name, _, _)| name),
        rented: is_shown.then_some(is_rented),
        holds: holds
            .into_iter()
            .filter(|hold| caller.is_host() || own(&hold.marketplace))
            .map(|hold| state.show(hold))
            .collect(),
    }
}
