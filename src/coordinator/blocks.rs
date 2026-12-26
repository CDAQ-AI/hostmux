//! Keeping each marketplace's blocks in line with who holds what.

use std::collections::{BTreeMap, BTreeSet};

use super::State;
use crate::adapter::{Adapter, AdapterError, Block, Observation, Scope};
use crate::names::{GpuId, Marketplace};

/// What the others' holds and renters need of one marketplace now.
pub(super) struct Need {
    /// What to ask for. It leaves out a GPU with a renter of this marketplace's
    /// own, who cannot be blocked away.
    ask: Block,
    /// What must stay blocked where it is, those GPUs included.
    keep: Block,
    /// The GPUs that someone has. The rest of a machine that is blocked as a
    /// whole is not among them.
    held: BTreeSet<GpuId>,
    /// This marketplace is blocked as a whole, so nothing of it is too much
    /// while anything is needed.
    whole: bool,
    /// The machine's GPUs can be read, so `keep` is complete.
    known: bool,
}

impl Need {
    pub(super) fn of(state: &State, marketplace: &Marketplace, scope: Scope) -> Self {
        let mut keep = Block::default();
        for hold in &state.book.holds {
            if hold.marketplace != *marketplace {
                keep.gpus.extend(hold.gpus.iter().cloned());
                keep.disk_gb = keep.disk_gb.saturating_add(hold.disk_gb);
                keep.displace.extend(hold.displacing.iter().cloned());
            }
        }
        // A renter that one look did not find still counts here.
        for rental in &state.book.rentals {
            if rental.marketplace != *marketplace {
                keep.gpus.insert(rental.gpu.clone());
            }
        }
        let held = keep.gpus.clone();
        let whole = scope == Scope::Machine && !keep.gpus.is_empty();
        if whole {
            let all = state.reading.gpus.iter().map(|gpu| gpu.id.clone());
            keep.gpus.extend(all);
        }
        let mut ask = keep.clone();
        for rental in state.renters() {
            if rental.marketplace == *marketplace && !keep.displace.contains(&rental.gpu) {
                ask.gpus.remove(&rental.gpu);
            }
        }
        Self {
            ask,
            keep,
            held,
            whole,
            known: state.machine_error.is_none(),
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.keep.gpus.is_empty()
    }

    /// Whether a report should show this GPU as blocked, with nobody to make
    /// way first.
    fn must_appear(&self, gpu: &GpuId) -> bool {
        self.ask.gpus.contains(gpu) && !self.ask.displace.contains(gpu)
    }
}

/// What the coordinator last asked of each marketplace, and what each last
/// reported.
pub(super) struct Desk {
    stands: Vec<Stand>,
}

struct Stand {
    /// What is blocked there may be anything, as after a start or a failure:
    /// a block is made again, and removed again, whatever the report says.
    block_due: bool,
    unblock_due: bool,
    /// What it accepted and was not asked to take back. It may take effect
    /// after the next report.
    asked: BTreeSet<GpuId>,
    displace: BTreeSet<GpuId>,
    disk_gb: u64,
    /// What it reports as blocked. Nothing if it did not answer.
    reported: Option<BTreeSet<GpuId>>,
    /// The GPUs that should be blocked and that the last report left out. A GPU
    /// whose renter is to make way first is not among them.
    gaps: BTreeMap<GpuId, Gap>,
    stubborn: Stubborn,
}

/// One GPU that should be blocked and is not reported so. Each has its own
/// repeats, so that none waits because of what another did.
#[derive(Default)]
struct Gap {
    /// Someone has the GPU. If not, it is only the rest of a machine that is
    /// blocked as a whole.
    held: bool,
    /// How many looks did not find the block after it was accepted.
    looks: u32,
    repeats: Repeats,
}

/// GPUs that are still reported as blocked after an unblock was accepted.
///
/// It may have had no effect, so it is repeated. Or the marketplace can only
/// block more than it is asked to, so it is repeated less and less often.
#[derive(Default)]
struct Stubborn {
    gpus: BTreeSet<GpuId>,
    repeats: Repeats,
}

/// When to ask again for something that was accepted and did not happen.
#[derive(Default)]
struct Repeats {
    tries: u32,
    skip: u32,
}

/// The most looks between two tries, which is a minute of ticks.
const MOST_SKIPPED: u32 = 11;

/// How often a missing block is asked for before the repeats get rarer. A GPU
/// that someone has and that is not blocked is urgent.
const URGENT_TRIES: u32 = 3;

/// The looks after which a block that was accepted and is not reported is
/// trouble.
const LOOKS_TO_APPEAR: u32 = 2;

impl Repeats {
    const fn has_begun(&self) -> bool {
        self.tries > 0
    }

    const fn is_urgent(&self) -> bool {
        self.tries < URGENT_TRIES
    }

    /// Whether to ask at this look.
    fn is_due(&mut self) -> bool {
        let is_due = self.skip == 0;
        self.skip = self.skip.saturating_sub(1);
        is_due
    }

    /// Notes a try. The first `urgent` ones are each followed by another at the
    /// next look.
    fn tried(&mut self, urgent: u32) {
        self.tries = (self.tries + 1).min(urgent + 4);
        let doublings = self.tries.saturating_sub(urgent);
        self.skip = (1_u32 << doublings).min(MOST_SKIPPED + 1) - 1;
    }
}

impl Stubborn {
    /// Whether to leave these GPUs alone this time.
    fn is_left(&mut self, gpus: &BTreeSet<GpuId>) -> bool {
        self.gpus == *gpus && !self.repeats.is_due()
    }

    fn tried(&mut self, gpus: BTreeSet<GpuId>) {
        if self.gpus != gpus {
            *self = Self {
                gpus,
                ..Self::default()
            };
        }
        // The first repeat comes at the next look.
        self.repeats.tried(1);
    }
}

impl Desk {
    pub(super) fn new(marketplaces: usize) -> Self {
        let stand = || Stand {
            block_due: true,
            unblock_due: true,
            asked: BTreeSet::new(),
            displace: BTreeSet::new(),
            disk_gb: 0,
            reported: None,
            gaps: BTreeMap::new(),
            stubborn: Stubborn::default(),
        };
        Self {
            stands: (0..marketplaces).map(|_| stand()).collect(),
        }
    }

    /// Takes in what every marketplace reports.
    pub(super) fn hear(&mut self, seen: &[Result<Observation, AdapterError>]) {
        for (stand, seen) in self.stands.iter_mut().zip(seen) {
            stand.reported = seen.as_ref().ok().map(|seen| seen.blocked.clone());
            if let Some(reported) = &stand.reported {
                stand.gaps.retain(|gpu, gap| {
                    if gap.repeats.has_begun() {
                        gap.looks = gap.looks.saturating_add(1);
                    }
                    !reported.contains(gpu)
                });
            }
        }
    }

    /// The GPUs that someone has, and whose block one marketplace accepted and
    /// should have reported by now.
    pub(super) fn overdue(&self, index: usize, need: &Need) -> BTreeSet<GpuId> {
        let gaps = self.stands[index].gaps.iter();
        gaps.filter(|(gpu, gap)| {
            gap.looks >= LOOKS_TO_APPEAR && need.held.contains(*gpu) && need.must_appear(gpu)
        })
        .map(|(gpu, _)| gpu.clone())
        .collect()
    }

    /// Asks one marketplace for what is missing there and then takes back what
    /// is too much. It fails too if a block that was accepted is still not
    /// there.
    pub(super) fn settle(
        &mut self,
        index: usize,
        adapter: &dyn Adapter,
        need: &Need,
    ) -> Result<(), AdapterError> {
        let stand = &mut self.stands[index];
        let result = stand
            .block(adapter, need)
            .and_then(|()| stand.unblock(adapter, need));
        if result.is_err() {
            stand.block_due = true;
            stand.unblock_due = true;
        } else if !self.overdue(index, need).is_empty() {
            return Err(AdapterError::Failed(
                "it accepted a block and does not report it".to_owned(),
            ));
        }
        result
    }
}

impl Stand {
    fn block(&mut self, adapter: &dyn Adapter, need: &Need) -> Result<(), AdapterError> {
        let ask = &need.ask;
        self.find_gaps(need);
        let is_clearing = self
            .reported
            .as_ref()
            .is_some_and(|reported| !ask.displace.is_subset(reported));
        // A GPU that is reported as blocked and was not asked for since the last
        // unblock may be about to open.
        let mut is_due = self.block_due
            || is_clearing
            || !ask.gpus.is_subset(&self.asked)
            || ask.disk_gb > self.disk_gb;
        for gap in self.gaps.values_mut() {
            is_due |= gap.repeats.is_due();
        }
        if ask.gpus.is_empty() || !is_due {
            return Ok(());
        }
        // Part of it may be made even if it fails.
        self.asked.extend(ask.gpus.iter().cloned());
        self.displace.extend(ask.displace.iter().cloned());
        adapter.block(ask)?;
        // The request named every GPU, so it is a try for each. One that is
        // still urgent was due by itself, so another's request takes none of
        // its tries, and the rare ones fall together.
        // While the marketplace cannot be read, nothing shows what an urgent one
        // did, so it does not count.
        let is_read = self.reported.is_some();
        for gap in self.gaps.values_mut() {
            if is_read || !gap.repeats.is_urgent() {
                gap.repeats.tried(URGENT_TRIES);
            }
        }
        self.disk_gb = self.disk_gb.max(ask.disk_gb);
        self.block_due = false;
        Ok(())
    }

    /// Notes which blocks the last report left out. Without a report, those of
    /// the one before still count.
    fn find_gaps(&mut self, need: &Need) {
        self.gaps.retain(|gpu, _| need.must_appear(gpu));
        if let Some(reported) = &self.reported {
            for gpu in need.ask.gpus.difference(reported) {
                if need.must_appear(gpu) {
                    self.gaps.entry(gpu.clone()).or_default();
                }
            }
        }
        for (gpu, gap) in &mut self.gaps {
            let held = need.held.contains(gpu);
            if held && !gap.held {
                // It was not urgent before.
                gap.repeats = Repeats::default();
            }
            gap.held = held;
        }
    }

    fn unblock(&mut self, adapter: &dyn Adapter, need: &Need) -> Result<(), AdapterError> {
        // A renter who was to be displaced and is to be left alone after all.
        let is_reprieved = self
            .displace
            .iter()
            .any(|gpu| !need.keep.displace.contains(gpu) && !need.ask.gpus.contains(gpu));
        let blocked = self.asked.iter().chain(self.reported.iter().flatten());
        let mut keep = need.keep.clone();
        if need.whole {
            keep.gpus.extend(blocked.cloned());
            if !need.known {
                // Which GPUs the machine has is not known, so neither is what
                // may go. A renter can be left alone without that, once all
                // that is blocked there is known.
                if is_reprieved && self.reported.is_some() {
                    keep.disk_gb = keep.disk_gb.max(self.disk_gb);
                    adapter.unblock(&keep)?;
                    self.displace = keep.displace;
                }
                return Ok(());
            }
        } else {
            let extra: BTreeSet<GpuId> = blocked
                .filter(|gpu| !keep.gpus.contains(gpu))
                .cloned()
                .collect();
            let is_new = !self.asked.is_subset(&keep.gpus);
            if extra.is_empty() {
                self.stubborn = Stubborn::default();
            } else if is_new || self.unblock_due || !self.stubborn.is_left(&extra) {
                self.stubborn.tried(extra);
                self.unblock_due = true;
            }
        }
        if !(self.unblock_due || is_reprieved || self.disk_gb > keep.disk_gb) {
            return Ok(());
        }
        adapter.unblock(&keep)?;
        self.unblock_due = false;
        self.asked.retain(|gpu| keep.gpus.contains(gpu));
        self.displace = keep.displace;
        self.disk_gb = self.disk_gb.min(keep.disk_gb);
        if let Some(reported) = &mut self.reported {
            // Until the next look, what was taken back counts as gone.
            reported.retain(|gpu| keep.gpus.contains(gpu));
        }
        Ok(())
    }
}
