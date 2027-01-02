//! A watched marketplace that exists only in memory, for tests.
//!
//! Like a real one it rents without asking, settles for itself whether a
//! renter or a block came first, and can fail in every way a real one can.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::{Adapter, AdapterError, Block, Observation, Scope, Somewhere};
use crate::names::{Class, GpuId, Marketplace};

/// A call the coordinator made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Call {
    /// [`Adapter::block`].
    Block(Block),
    /// [`Adapter::unblock`].
    Unblock(Block),
}

/// What the marketplace does wrong.
#[derive(Clone, Debug, Default)]
pub struct Faults {
    /// The answer to a health check.
    pub health: Option<AdapterError>,
    /// The answer to an observation.
    pub observe: Option<AdapterError>,
    /// What an observation says is wrong there.
    pub wrong: Option<AdapterError>,
    /// The answer to a block, which then does nothing.
    pub block: Option<AdapterError>,
    /// The answer to an unblock, which then does nothing.
    pub unblock: Option<AdapterError>,
    /// A block is accepted and does nothing.
    pub block_has_no_effect: bool,
    /// GPUs whose block is accepted and does nothing.
    pub never_blocks: BTreeSet<GpuId>,
    /// An unblock is accepted and does nothing.
    pub unblock_has_no_effect: bool,
    /// A displaced renter keeps running until [`FakeAdapter::clear`].
    pub slow_to_clear: bool,
    /// GPUs that the marketplace blocks along with any other, and cannot let
    /// go on their own.
    pub blocks_too: BTreeSet<GpuId>,
    /// It says what it said last, until somebody asks it anew.
    pub keeps_answers: bool,
}

type Hook = Box<dyn FnOnce(&FakeAdapter) + Send>;

#[derive(Default)]
struct Inner {
    rentals: BTreeMap<GpuId, Class>,
    leaving: BTreeSet<GpuId>,
    paused: BTreeSet<GpuId>,
    blocked: BTreeSet<GpuId>,
    busy: BTreeSet<GpuId>,
    off_market: bool,
    unsettled: bool,
    /// The GPUs of a machine of which it does not say which ones are rented.
    keeps_quiet: Option<BTreeSet<GpuId>>,
    /// Those of which it says so all the same, as by a container that runs there.
    names: BTreeSet<GpuId>,
    notices: Vec<String>,
    /// What it said last, and whether that was from before.
    said: Option<Said>,
    has_kept: bool,
    faults: Faults,
    calls: Vec<Call>,
    before_block: VecDeque<Hook>,
    after_block: VecDeque<Hook>,
    inside_observe: VecDeque<Hook>,
}

/// What a marketplace says of who rents and of what is blocked.
pub type Said = (BTreeMap<GpuId, Class>, Option<Somewhere>, BTreeSet<GpuId>);

/// The marketplace.
pub struct FakeAdapter {
    marketplace: Marketplace,
    scope: Scope,
    inner: Mutex<Inner>,
}

impl FakeAdapter {
    /// A marketplace with no renters and no faults.
    #[must_use]
    pub fn new(marketplace: Marketplace, scope: Scope) -> Self {
        Self {
            marketplace,
            scope,
            inner: Mutex::default(),
        }
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A renter asks for a GPU. The marketplace's own allocator says whether
    /// they get it: not if it is blocked or rented.
    pub fn rent(&self, gpu: &GpuId, class: Class) -> bool {
        let mut inner = self.inner();
        if inner.blocked.contains(gpu) || inner.rentals.contains_key(gpu) {
            return false;
        }
        inner.rentals.insert(gpu.clone(), class);
        true
    }

    /// A renter appears although the GPU is blocked, which should not happen.
    pub fn rent_through_a_block(&self, gpu: &GpuId, class: Class) {
        self.inner().rentals.insert(gpu.clone(), class);
    }

    /// A renter finishes.
    pub fn finish(&self, gpu: &GpuId) {
        self.inner().rentals.remove(gpu);
    }

    /// Displaced renters that were slow to stop have now stopped.
    pub fn clear(&self) {
        let mut inner = self.inner();
        for gpu in std::mem::take(&mut inner.leaving) {
            inner.rentals.remove(&gpu);
            inner.paused.insert(gpu.clone());
            inner.blocked.insert(gpu);
        }
    }

    /// From now on it says how many of these GPUs are rented, and not which, unless all are.
    /// Like a marketplace that hides a whole machine, it then reports a rented GPU as blocked too
    /// once all others are.
    pub fn keep_quiet(&self, gpus: &BTreeSet<GpuId>) {
        self.inner().keeps_quiet = Some(gpus.clone());
    }

    /// Whether it does not say which GPUs are rented.
    pub fn is_quiet(&self) -> bool {
        self.inner().keeps_quiet.is_some()
    }

    /// From now on it says of this GPU whether a renter has it, or does not.
    pub fn name(&self, gpu: &GpuId, is_named: bool) {
        let names = &mut self.inner().names;
        match is_named {
            true => names.insert(gpu.clone()),
            false => names.remove(gpu),
        };
    }

    /// What it says if these are its renters and its blocks.
    pub fn say(&self, rentals: BTreeMap<GpuId, Class>, mut blocked: BTreeSet<GpuId>) -> Said {
        let inner = self.inner();
        let among = inner.keeps_quiet.as_ref();
        let among = among.filter(|all| (1..all.len()).contains(&rentals.len()));
        let Some(among) = among.cloned() else {
            return (rentals, None, blocked);
        };
        let is_named = |gpu: &GpuId| inner.names.contains(gpu) && rentals.contains_key(gpu);
        let is_taken = |gpu: &GpuId| blocked.contains(gpu) || rentals.contains_key(gpu);
        if among.iter().all(is_taken) {
            blocked.extend(among.iter().filter(|gpu| !is_named(gpu)).cloned());
        }
        let is_interruptible = rentals.values().all(|it| *it == Class::Interruptible);
        let somewhere = Somewhere {
            among,
            count: rentals.len(),
            class: match is_interruptible {
                true => Class::Interruptible,
                false => Class::OnDemand,
            },
        };
        let named = rentals
            .into_iter()
            .filter(|(gpu, _)| inner.names.contains(gpu));
        (named.collect(), Some(somewhere), blocked)
    }

    /// The next observation has this to say.
    pub fn notice(&self, notice: &str) {
        self.inner().notices.push(notice.to_owned());
    }

    /// Changes what goes wrong.
    pub fn fault(&self, change: impl FnOnce(&mut Faults)) {
        change(&mut self.inner().faults);
    }

    /// Runs `hook` when the next block arrives, before it takes effect.
    pub fn before_next_block(&self, hook: impl FnOnce(&Self) + Send + 'static) {
        self.inner().before_block.push_back(Box::new(hook));
    }

    /// Runs `hook` once the next block has taken effect.
    pub fn after_next_block(&self, hook: impl FnOnce(&Self) + Send + 'static) {
        self.inner().after_block.push_back(Box::new(hook));
    }

    /// Runs `hook` inside the next observation, after the blocks are read and
    /// before the rentals are.
    pub fn inside_next_observe(&self, hook: impl FnOnce(&Self) + Send + 'static) {
        self.inner().inside_observe.push_back(Box::new(hook));
    }

    /// The blocks and unblocks asked for so far, oldest first.
    #[must_use]
    pub fn calls(&self) -> Vec<Call> {
        self.inner().calls.clone()
    }

    /// The GPUs blocked now.
    #[must_use]
    pub fn blocked(&self) -> BTreeSet<GpuId> {
        self.inner().blocked.clone()
    }

    /// The GPUs whose interruptible renter was asked to go and still runs.
    #[must_use]
    pub fn leaving(&self) -> BTreeSet<GpuId> {
        self.inner().leaving.clone()
    }

    /// The GPUs whose interruptible renter is paused now.
    #[must_use]
    pub fn paused(&self) -> BTreeSet<GpuId> {
        self.inner().paused.clone()
    }

    /// The GPUs rented now, with the kind of renter.
    #[must_use]
    pub fn rentals(&self) -> BTreeMap<GpuId, Class> {
        self.inner().rentals.clone()
    }

    /// Has these blocks as well, whoever made them.
    pub fn make_blocks(&self, gpus: &BTreeSet<GpuId>) {
        self.inner().blocked.extend(gpus.iter().cloned());
    }

    /// Replaces the GPUs that nobody rents and that are not free yet.
    pub fn set_busy(&self, gpus: &BTreeSet<GpuId>) {
        self.inner().busy.clone_from(gpus);
    }

    /// Takes the machine off the market, or puts it back.
    pub fn set_off_market(&self, off_market: bool) {
        self.inner().off_market = off_market;
    }

    /// Has a block that may be at a renter's cost, until the next unblock.
    pub fn unsettle(&self) {
        self.inner().unsettled = true;
    }

    /// Whether it has such a block now.
    pub fn is_unsettled(&self) -> bool {
        self.inner().unsettled
    }

    /// What [`Self::set_busy`] was given last.
    pub fn busy(&self) -> BTreeSet<GpuId> {
        self.inner().busy.clone()
    }

    /// What [`Self::set_off_market`] was given last.
    pub fn is_off_market(&self) -> bool {
        self.inner().off_market
    }

    /// Loses every block, as when they are removed by hand.
    pub fn lose_blocks(&self) {
        self.inner().blocked.clear();
    }
}

fn answer(fault: Option<&AdapterError>) -> Result<(), AdapterError> {
    fault.map_or(Ok(()), |error| Err(error.clone()))
}

impl Adapter for FakeAdapter {
    fn marketplace(&self) -> &Marketplace {
        &self.marketplace
    }

    fn scope(&self) -> Scope {
        self.scope
    }

    fn ask_anew(&self) {
        self.inner().said = None;
    }

    fn has_kept(&self) -> bool {
        self.inner().has_kept
    }

    fn health(&self) -> Result<(), AdapterError> {
        answer(self.inner().faults.health.as_ref())
    }

    fn observe(&self) -> Result<Observation, AdapterError> {
        let (blocked, hook) = {
            let mut inner = self.inner();
            answer(inner.faults.observe.as_ref())?;
            (inner.blocked.clone(), inner.inside_observe.pop_front())
        };
        if let Some(hook) = hook {
            hook(self);
        }
        let said = self.say(self.rentals(), blocked);
        let mut inner = self.inner();
        let kept = inner.said.take().filter(|_| inner.faults.keeps_answers);
        inner.has_kept = kept.is_some();
        let said = kept.unwrap_or(said);
        inner.said = Some(said.clone());
        let (rentals, somewhere, blocked) = said;
        Ok(Observation {
            rentals,
            somewhere,
            blocked,
            busy: inner.busy.clone(),
            off_market: inner.off_market && inner.rentals.is_empty(),
            unsettled: inner.unsettled,
            wrong: inner.faults.wrong.clone(),
            notices: std::mem::take(&mut inner.notices),
        })
    }

    fn block(&self, block: &Block) -> Result<(), AdapterError> {
        // A hook runs with the lock released, so that it can use the fake.
        let hook = self.inner().before_block.pop_front();
        if let Some(hook) = hook {
            hook(self);
        }
        {
            let mut inner = self.inner();
            inner.calls.push(Call::Block(block.clone()));
            answer(inner.faults.block.as_ref())?;
            // Without an offer there is nothing to make a block from.
            if !inner.faults.block_has_no_effect && !inner.off_market {
                let never = inner.faults.never_blocks.clone();
                for gpu in block.gpus.difference(&never) {
                    match inner.rentals.get(gpu) {
                        None => {
                            inner.blocked.insert(gpu.clone());
                        }
                        Some(Class::Interruptible) if block.displace.contains(gpu) => {
                            inner.leaving.insert(gpu.clone());
                        }
                        Some(_) => {}
                    }
                }
                let more = inner.faults.blocks_too.clone();
                inner.blocked.extend(more);
            }
        }
        if !self.inner().faults.slow_to_clear {
            self.clear();
        }
        let hook = self.inner().after_block.pop_front();
        if let Some(hook) = hook {
            hook(self);
        }
        Ok(())
    }

    fn unblock(&self, keep: &Block) -> Result<(), AdapterError> {
        let mut inner = self.inner();
        inner.calls.push(Call::Unblock(keep.clone()));
        answer(inner.faults.unblock.as_ref())?;
        if inner.faults.unblock_has_no_effect {
            return Ok(());
        }
        let more = inner.faults.blocks_too.clone();
        let is_kept =
            |gpu: &GpuId| keep.gpus.contains(gpu) || (!keep.gpus.is_empty() && more.contains(gpu));
        inner.blocked.retain(is_kept);
        inner.leaving.retain(|gpu| keep.displace.contains(gpu));
        inner.unsettled = false;
        // The marketplace resumes its own renters, but for those whose GPU
        // someone has or waits for.
        let is_wanted = |gpu: &GpuId| keep.held.contains(gpu) || keep.displace.contains(gpu);
        let paused = inner.paused.iter();
        let resumed: Vec<GpuId> = paused.filter(|gpu| !is_wanted(gpu)).cloned().collect();
        for gpu in resumed {
            inner.paused.remove(&gpu);
            inner.blocked.remove(&gpu);
            inner.rentals.insert(gpu, Class::Interruptible);
        }
        Ok(())
    }
}
