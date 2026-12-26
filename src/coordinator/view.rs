//! What a caller is shown, and nothing more.
//!
//! Every answer and every event is made here from the caller's side, so the
//! rule about what one marketplace may learn of another is kept in one place.

use serde::Serialize;

use super::book::{Hold, Kind, Phase, Proof, Sharing};
use super::{Caller, State};
use crate::VERSION;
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
}

/// The version of the interface's document that this build serves.
pub const INTERFACE: &str = "1.0.0";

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
}

/// Everything a caller can see at one moment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct View {
    /// The status read's answer.
    pub status: StatusView,
    /// Every GPU, or nothing while the machine cannot be read.
    pub gpus: Option<Vec<GpuView>>,
}

pub(super) fn status(state: &State, caller: &Caller, everyone: &[Marketplace]) -> StatusView {
    let repair = if state.machine_error.is_some() {
        Some(Repair::Machine)
    } else if state.storage_error.is_some() {
        Some(Repair::Storage)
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
    let rental = state.rentals_on(gpu).next();

    // Whoever has the GPU now comes before whoever waits for it, and both
    // before a marketplace it is only kept for.
    let of_hold = |hold: &&Hold| (hold.marketplace.clone(), hold.class, hold.since);
    let holder = taken
        .map(of_hold)
        .or_else(|| rental.map(|seen| (seen.marketplace.clone(), seen.class, seen.since)))
        .or_else(|| pending.map(of_hold))
        .or_else(|| standing.map(of_hold));

    let own = |name: &Marketplace| caller.marketplace() == Some(name);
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
                .all(|seen| seen.class == Class::Interruptible && !own(&seen.marketplace)),
        since: holder.as_ref().map(|(_, _, since)| *since),
        class: holder.as_ref().map(|(_, class, _)| *class),
        holder: holder.map(|(name, _, _)| name),
        holds: holds
            .into_iter()
            .filter(|hold| caller.is_host() || own(&hold.marketplace))
            .map(|hold| state.show(hold))
            .collect(),
    }
}
