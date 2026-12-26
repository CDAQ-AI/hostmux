//! Keeping each marketplace's blocks in line with who holds what.

use std::collections::BTreeSet;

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
            whole,
            known: state.machine_error.is_none(),
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.keep.gpus.is_empty()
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
    stubborn: Stubborn,
}

/// GPUs that are still reported as blocked after an unblock was accepted.
///
/// It may have had no effect, so it is repeated. Or the marketplace can only
/// block more than it is asked to, so it is repeated less and less often.
#[derive(Default)]
struct Stubborn {
    gpus: BTreeSet<GpuId>,
    tries: u32,
    skip: u32,
}

/// The most looks between two tries, which is a minute of ticks.
const MOST_SKIPPED: u32 = 11;

impl Stubborn {
    /// Whether to leave these GPUs alone this time.
    fn is_left(&mut self, gpus: &BTreeSet<GpuId>) -> bool {
        if self.gpus != *gpus {
            *self = Self::default();
        }
        if self.skip == 0 {
            return false;
        }
        self.skip -= 1;
        true
    }

    fn tried(&mut self, gpus: BTreeSet<GpuId>) {
        if self.gpus != gpus {
            *self = Self {
                gpus,
                ..Self::default()
            };
        }
        // The first repeat comes at the next look.
        self.skip = (1_u32 << self.tries).min(MOST_SKIPPED + 1) - 1;
        self.tries = (self.tries + 1).min(4);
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
        }
    }

    /// Asks one marketplace for what is missing there and then takes back what
    /// is too much.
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
        }
        result
    }
}

impl Stand {
    fn block(&mut self, adapter: &dyn Adapter, need: &Need) -> Result<(), AdapterError> {
        let ask = &need.ask;
        let blocked = self.reported.as_ref().unwrap_or(&self.asked);
        let is_missing = !ask.gpus.is_subset(blocked) || ask.disk_gb > self.disk_gb;
        if ask.gpus.is_empty() || !(is_missing || self.block_due) {
            return Ok(());
        }
        // Part of it may be made even if it fails.
        self.asked.extend(ask.gpus.iter().cloned());
        self.displace.extend(ask.displace.iter().cloned());
        adapter.block(ask)?;
        self.disk_gb = self.disk_gb.max(ask.disk_gb);
        self.block_due = false;
        Ok(())
    }

    fn unblock(&mut self, adapter: &dyn Adapter, need: &Need) -> Result<(), AdapterError> {
        if need.whole && !need.known {
            // Which GPUs the machine has is not known, so neither is what may go.
            return Ok(());
        }
        let blocked = self.asked.iter().chain(self.reported.iter().flatten());
        let mut keep = need.keep.clone();
        if need.whole {
            keep.gpus.extend(blocked.cloned());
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
        // A renter who was to be displaced and is to be left alone after all.
        let is_reprieved = self
            .displace
            .iter()
            .any(|gpu| !keep.displace.contains(gpu) && !need.ask.gpus.contains(gpu));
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
