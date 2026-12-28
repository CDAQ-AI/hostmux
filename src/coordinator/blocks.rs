//! Keeping each marketplace's blocks in line with who holds what.
//!
//! For each GPU on each marketplace there is one thing wanted and one record of
//! how that is going. When something else is wanted of the GPU, or it comes
//! back to the machine, the record starts afresh. So what was tried for one
//! reason never delays, or is held against, another.

use std::collections::{BTreeMap, BTreeSet};

use super::State;
use super::book::Phase;
use crate::adapter::{Adapter, AdapterError, Block, Observation, Scope};
use crate::names::{Class, GpuId, Marketplace};

/// What is wanted of one GPU on one marketplace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Want {
    /// Nobody needs it blocked.
    Open,
    /// It stays as it is: a renter of the marketplace's own is on it, who
    /// cannot be blocked away, or it has gone from a machine that is blocked as
    /// a whole.
    Leave,
    /// Blocked, only because the machine is blocked as a whole.
    Rest,
    /// Blocked, once the marketplace's own renter has made way.
    Clear,
    /// Blocked, because someone has it.
    Held,
}

/// What the others' holds and renters need of one marketplace now.
pub(super) struct Need {
    /// What must stay blocked where it is.
    keep: Block,
    /// What to ask for: `keep` without the GPUs that have a renter of this
    /// marketplace's own.
    ask: Block,
    /// The GPUs that the last look found a renter of this marketplace's own on.
    own: BTreeSet<GpuId>,
    /// The GPUs that someone has or has asked for.
    held: BTreeSet<GpuId>,
    /// The GPUs whose renter was asked to make way for a hold that still waits,
    /// whether or not they are still there.
    clearing: BTreeSet<GpuId>,
    /// This marketplace is blocked as a whole, so nothing of it is too much
    /// while anything is needed.
    whole: bool,
    /// The GPUs of the last good reading, if there was one since the start, and
    /// whether it is the latest one.
    present: Option<BTreeSet<GpuId>>,
    known: bool,
}

impl Need {
    pub(super) fn of(state: &State, marketplace: &Marketplace, scope: Scope) -> Self {
        let mut keep = Block::default();
        for hold in &state.book.holds {
            if hold.marketplace != *marketplace {
                keep.gpus.extend(hold.gpus.iter().cloned());
                // The disk may have the grant of an abandoned one.
                if hold.phase == Phase::Granted || hold.abandoned {
                    keep.held.extend(hold.gpus.iter().cloned());
                }
                keep.disk_gb = keep.disk_gb.saturating_add(hold.disk_gb);
                if hold.displaces {
                    keep.displace.extend(hold.displacing.iter().cloned());
                }
            }
        }
        // A renter that one look did not find still counts here.
        for rental in &state.book.rentals {
            if rental.marketplace != *marketplace {
                keep.gpus.insert(rental.gpu.clone());
                keep.held.insert(rental.gpu.clone());
            }
        }
        let clearing = keep.displace.clone();
        let held = keep.gpus.clone();
        let present: BTreeSet<GpuId> = state
            .reading
            .gpus
            .iter()
            .map(|gpu| gpu.id.clone())
            .collect();
        let whole = scope == Scope::Machine && !held.is_empty();
        if whole {
            keep.gpus.extend(present.iter().cloned());
        }
        // Only where a renter is can they make way, and only an interruptible one
        // does. One that a look missed may still be there.
        let rentals = state.book.rentals.iter();
        keep.displace.retain(|gpu| {
            rentals.clone().any(|rental| {
                rental.marketplace == *marketplace
                    && rental.gpu == *gpu
                    && rental.class == Class::Interruptible
            })
        });
        let own: BTreeSet<GpuId> = rentals
            .filter(|rental| rental.marketplace == *marketplace && !rental.missed)
            .map(|rental| rental.gpu.clone())
            .collect();
        let mut ask = keep.clone();
        ask.gpus
            .retain(|gpu| !own.contains(gpu) || keep.displace.contains(gpu));
        Self {
            keep,
            ask,
            own,
            held,
            clearing,
            whole,
            present: state.is_read.then_some(present),
            known: state.machine_error.is_none(),
        }
    }

    /// What must stay blocked.
    pub(super) fn gpus(&self) -> &BTreeSet<GpuId> {
        &self.keep.gpus
    }

    pub(super) fn is_empty(&self) -> bool {
        self.keep.gpus.is_empty()
    }

    /// Whether one of these GPUs must stay blocked. Where the machine is blocked
    /// as a whole that is so for every one, also for one that the last reading
    /// does not have.
    pub(super) fn includes(&self, gpus: &BTreeSet<GpuId>) -> bool {
        self.whole || !self.keep.gpus.is_disjoint(gpus)
    }

    /// Whether the machine has the GPU. Before the first reading nothing says
    /// that it does not.
    fn is_present(&self, gpu: &GpuId) -> bool {
        self.present
            .as_ref()
            .is_none_or(|present| present.contains(gpu))
    }

    fn want(&self, gpu: &GpuId) -> Want {
        if self.own.contains(gpu) && self.ask.displace.contains(gpu) {
            Want::Clear
        } else if !self.ask.gpus.contains(gpu) {
            match self.whole || self.keep.gpus.contains(gpu) {
                true => Want::Leave,
                false => Want::Open,
            }
        } else if self.held.contains(gpu) {
            Want::Held
        } else {
            Want::Rest
        }
    }
}

/// What the coordinator last asked of each marketplace, and what each last
/// reported.
pub(super) struct Desk {
    stands: Vec<Stand>,
}

struct Stand {
    /// The last block failed, so it is made again whatever the report says.
    block_due: bool,
    /// The same for an unblock, and after a start, when what is blocked there may
    /// be anything.
    unblock_due: bool,
    /// What it was asked for and did not take back. It may take effect after
    /// the next report, or although the call failed.
    asked: BTreeSet<GpuId>,
    displace: BTreeSet<GpuId>,
    /// The GPUs from which it was told to keep its own renters away, for someone
    /// who has them or waits for them. A renter it paused for one of these is
    /// resumed only by an unblock that no longer names it.
    kept_out: BTreeSet<GpuId>,
    /// The last report says that something is to be settled there.
    unsettled: bool,
    disk_gb: u64,
    /// The part of that which was in a block that it accepted. Only this is
    /// ground for a grant.
    taken: BTreeSet<GpuId>,
    taken_gb: u64,
    /// What it reports as blocked. Nothing if it did not answer.
    reported: Option<BTreeSet<GpuId>>,
    /// Every GPU that is wanted, asked for or reported.
    records: BTreeMap<GpuId, Record>,
}

/// How it is going with what is wanted of one GPU.
struct Record {
    want: Want,
    /// The machine has the GPU.
    present: bool,
    /// The last report that came does not show what is wanted.
    wrong: bool,
    /// The requests that were accepted since it was right.
    tries: u32,
    /// The looks that found it wrong after one was.
    looks: u32,
    /// The looks to let pass before the next request.
    skip: u32,
}

/// The most looks between two tries, which is a minute of ticks.
const MOST_SKIPPED: u32 = 11;

/// How often a missing block is asked for, one look after the other, before the
/// requests get rarer. A GPU that someone has and that is not blocked is urgent.
const BLOCK_TRIES: u32 = 4;

/// The same for a block that nobody needs. The first request may have had no
/// effect. After the second, the marketplace may block more than it is asked to.
const UNBLOCK_TRIES: u32 = 2;

/// The looks after which a block that was accepted and is not reported is
/// trouble.
const LOOKS_TO_APPEAR: u32 = 2;

impl Record {
    const fn new(want: Want, present: bool) -> Self {
        Self {
            want,
            present,
            wrong: false,
            tries: 0,
            looks: 0,
            skip: 0,
        }
    }

    const fn is_missing(&self) -> bool {
        self.wrong && matches!(self.want, Want::Held | Want::Rest)
    }

    const fn is_spare(&self) -> bool {
        self.wrong && matches!(self.want, Want::Open)
    }

    /// Whether to ask at this look.
    fn is_due(&mut self) -> bool {
        let is_due = self.skip == 0;
        self.skip = self.skip.saturating_sub(1);
        is_due
    }

    /// Notes a try. The first `urgent` ones come at one look after the other.
    fn tried(&mut self, urgent: u32) {
        self.tries = (self.tries + 1).min(urgent + 3);
        let doublings = (self.tries + 1).saturating_sub(urgent);
        self.skip = (1_u32 << doublings).min(MOST_SKIPPED + 1) - 1;
    }
}

impl Desk {
    pub(super) fn new(marketplaces: usize) -> Self {
        let stand = || Stand {
            block_due: false,
            unblock_due: true,
            asked: BTreeSet::new(),
            displace: BTreeSet::new(),
            kept_out: BTreeSet::new(),
            unsettled: false,
            disk_gb: 0,
            taken: BTreeSet::new(),
            taken_gb: 0,
            reported: None,
            records: BTreeMap::new(),
        };
        Self {
            stands: (0..marketplaces).map(|_| stand()).collect(),
        }
    }

    /// Takes in what every marketplace reports.
    pub(super) fn hear(&mut self, seen: &[Result<Observation, AdapterError>]) {
        for (stand, seen) in self.stands.iter_mut().zip(seen) {
            stand.reported = seen.as_ref().ok().map(|seen| seen.blocked.clone());
            stand.unsettled = seen.as_ref().is_ok_and(|seen| seen.unsettled);
            if stand.reported.is_some() {
                for record in stand.records.values_mut() {
                    record.looks = record.looks.saturating_add(u32::from(record.tries > 0));
                }
            }
        }
    }

    /// Whether the marketplace refused the last block. That nobody needs the
    /// block any more does not make it well again: only one that it takes does.
    pub(super) fn has_refused(&self, index: usize) -> bool {
        self.stands[index].block_due
    }

    /// Whether the marketplace accepted a block of these GPUs, and of all the
    /// disk that is needed, since the last unblock that may have given them back.
    /// One that is merely shown may be left over, and nothing keeps its disk.
    pub(super) fn has_taken(&self, index: usize, need: &Need, gpus: &BTreeSet<GpuId>) -> bool {
        let stand = &self.stands[index];
        gpus.is_subset(&stand.taken) && need.keep.disk_gb <= stand.taken_gb
    }

    /// The same for all that can be asked for now.
    pub(super) fn has_taken_all(&self, index: usize, need: &Need) -> bool {
        need.ask.gpus.is_empty() || self.has_taken(index, need, &need.ask.gpus)
    }

    /// Someone waits for the blocks that are missing, so each is asked for now
    /// however rare the requests have become.
    pub(super) fn hurry(&mut self) {
        for record in self
            .stands
            .iter_mut()
            .flat_map(|stand| stand.records.values_mut())
        {
            record.skip = 0;
        }
    }

    /// The GPUs that someone has and that the last report leaves out.
    pub(super) fn missing<'a>(
        &'a self,
        index: usize,
        need: &'a Need,
    ) -> impl Iterator<Item = &'a GpuId> {
        let reported = self.stands[index].reported.as_ref();
        need.held.iter().filter(move |gpu| {
            need.want(gpu) == Want::Held
                && reported.is_some_and(|reported| !reported.contains(*gpu))
        })
    }

    /// Whether this GPU is one of them, or nobody can say because there is no report.
    pub(super) fn may_miss(&self, index: usize, need: &Need, gpu: &GpuId) -> bool {
        self.stands[index].reported.is_none() || self.missing(index, need).any(|it| it == gpu)
    }

    /// Those among them whose block was accepted and should have been reported
    /// by now.
    pub(super) fn overdue(&self, index: usize, need: &Need) -> BTreeSet<GpuId> {
        let stand = &self.stands[index];
        // Without a report, the one before still counts.
        let held = need.held.iter().filter(|gpu| {
            stand.records.get(*gpu).is_some_and(|record| {
                record.want == need.want(gpu)
                    && record.is_missing()
                    && record.looks >= LOOKS_TO_APPEAR
            }) && !stand.reported.iter().flatten().any(|other| other == *gpu)
        });
        held.cloned().collect()
    }

    /// Asks one marketplace for what is missing there and takes back what is too
    /// much. Each is tried, whatever becomes of the other: a block that cannot
    /// be made is no reason to leave another one in place.
    pub(super) fn settle(
        &mut self,
        index: usize,
        adapter: &dyn Adapter,
        need: &Need,
    ) -> Result<(), AdapterError> {
        let stand = &mut self.stands[index];
        stand.review(need);
        if stand.has_to_give_back(need) {
            // A renter comes back to a GPU that may be asked for again. Were it
            // blocked first, this would take that block off with the old one.
            let unblocked = stand.unblock(adapter, need);
            return stand.block(adapter, need).and(unblocked);
        }
        let blocked = stand.block(adapter, need);
        let unblocked = stand.unblock(adapter, need);
        blocked.and(unblocked)
    }
}

impl Stand {
    /// Brings the records in line with what is wanted and reported now.
    fn review(&mut self, need: &Need) {
        let blocked = self.asked.iter().chain(self.reported.iter().flatten());
        for gpu in need.keep.gpus.iter().chain(blocked) {
            if !self.records.contains_key(gpu) {
                self.records.insert(
                    gpu.clone(),
                    Record::new(need.want(gpu), need.is_present(gpu)),
                );
            }
        }
        for (gpu, record) in &mut self.records {
            let want = need.want(gpu);
            let present = need.is_present(gpu);
            if record.want != want || (present && !record.present) {
                *record = Record::new(want, present);
            }
            record.present = present;
            if let Some(reported) = &self.reported {
                let is_blocked = reported.contains(gpu);
                let is_wrong = match want {
                    Want::Open => is_blocked,
                    Want::Leave => false,
                    Want::Rest | Want::Clear | Want::Held => !is_blocked,
                };
                if !is_wrong {
                    *record = Record::new(want, present);
                }
                record.wrong = is_wrong;
            }
        }
        let asked = &self.asked;
        self.records
            .retain(|gpu, record| record.want != Want::Open || record.wrong || asked.contains(gpu));
    }

    fn block(&mut self, adapter: &dyn Adapter, need: &Need) -> Result<(), AdapterError> {
        let mut ask = need.ask.clone();
        ask.displace.extend(self.made_way(need));
        // A GPU that is reported as blocked, and whose block was not accepted
        // since the last unblock, may be about to open.
        let mut is_due = self.block_due
            || !ask.gpus.is_subset(&self.taken)
            || !ask.displace.is_subset(&self.displace)
            || ask.disk_gb > self.taken_gb;
        for record in self.records.values_mut() {
            // A renter who is to make way is asked at every look.
            is_due |= record.wrong && record.want == Want::Clear;
            is_due |= record.is_missing() && record.is_due();
        }
        if ask.gpus.is_empty() || !is_due {
            return Ok(());
        }
        // Part of it may be made even if it fails.
        self.asked.extend(ask.gpus.iter().cloned());
        self.displace.extend(ask.displace.iter().cloned());
        self.kept_out.extend(ask.displace.union(&ask.held).cloned());
        self.disk_gb = self.disk_gb.max(ask.disk_gb);
        self.block_due = true;
        adapter.block(&ask)?;
        self.block_due = false;
        self.taken.extend(ask.gpus.iter().cloned());
        self.taken_gb = self.taken_gb.max(ask.disk_gb);
        self.tried(Record::is_missing, BLOCK_TRIES);
        Ok(())
    }

    /// Notes an accepted request. It named every GPU, so it is a try for each.
    /// One that is still urgent was due by itself, so another's request takes
    /// none of its tries, and the rare ones fall together.
    ///
    /// While the marketplace cannot be read, nothing shows what a request did,
    /// so none counts before they are rare.
    fn tried(&mut self, is_wrong: fn(&Record) -> bool, urgent: u32) {
        let is_read = self.reported.is_some();
        for record in self.records.values_mut().filter(|record| is_wrong(record)) {
            if is_read || record.tries >= urgent {
                record.tried(urgent);
            }
        }
    }

    /// The GPUs whose own renters are to stay away.
    fn keeps_out(&self, need: &Need) -> BTreeSet<GpuId> {
        let mut gpus = &need.keep.held | &need.keep.displace;
        gpus.extend(self.made_way(need));
        gpus
    }

    /// Whether a renter was kept away for someone who is gone, or was to be
    /// displaced and is to be left alone after all.
    fn has_to_give_back(&self, need: &Need) -> bool {
        // Someone else may have the GPU, which is no reason to displace anyone.
        let made_way = self.made_way(need);
        let is_left = |gpu: &GpuId| !need.keep.displace.contains(gpu) && !made_way.contains(gpu);
        let mut asked_to_go = self.displace.intersection(&need.own);
        !self.kept_out.is_subset(&self.keeps_out(need)) || asked_to_go.any(is_left)
    }

    /// The GPUs whose renter was asked to go for a hold that still waits, and may
    /// have gone. They are not to come back before it is decided.
    fn made_way(&self, need: &Need) -> Vec<GpuId> {
        self.displace
            .intersection(&need.clearing)
            .cloned()
            .collect()
    }

    fn unblock(&mut self, adapter: &dyn Adapter, need: &Need) -> Result<(), AdapterError> {
        let mut keep = need.keep.clone();
        keep.displace.extend(self.made_way(need));
        if need.whole {
            if !need.known && self.reported.is_none() {
                // Neither what the machine has nor what is blocked is known, so
                // nothing says what would be taken off.
                return Ok(());
            }
            keep.gpus.extend(self.asked.iter().cloned());
            keep.gpus.extend(self.reported.iter().flatten().cloned());
        }
        let kept_out = self.keeps_out(need);
        let mut is_due = self.unblock_due
            || self.unsettled
            || self.has_to_give_back(need)
            || self.disk_gb > keep.disk_gb
            || !self.asked.is_subset(&keep.gpus);
        for record in self.records.values_mut() {
            is_due |= record.is_spare() && record.is_due();
        }
        if !is_due {
            return Ok(());
        }
        // Part of it may be done even if it fails, and later. So whatever it
        // gives back is asked for again if it is needed again: a GPU, the disk
        // and a renter's leaving alike.
        self.asked.retain(|gpu| keep.gpus.contains(gpu));
        self.displace.retain(|gpu| keep.displace.contains(gpu));
        self.disk_gb = self.disk_gb.min(keep.disk_gb);
        let gives_back = |gpu: &GpuId| self.kept_out.contains(gpu) && !kept_out.contains(gpu);
        self.taken
            .retain(|gpu| keep.gpus.contains(gpu) && !gives_back(gpu));
        self.taken_gb = self.taken_gb.min(keep.disk_gb);
        self.unblock_due = true;
        adapter.unblock(&keep)?;
        self.unblock_due = false;
        self.kept_out = kept_out;
        self.tried(Record::is_spare, UNBLOCK_TRIES);
        Ok(())
    }
}
