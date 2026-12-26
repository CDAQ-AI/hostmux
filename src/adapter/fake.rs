//! A watched marketplace that exists only in memory, for tests.
//!
//! Like a real one it rents without asking, settles for itself whether a
//! renter or a block came first, and can fail in every way a real one can.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::{Adapter, AdapterError, Block, Observation, Scope};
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
    /// The answer to a block, which then does nothing.
    pub block: Option<AdapterError>,
    /// The answer to an unblock, which then does nothing.
    pub unblock: Option<AdapterError>,
    /// A block is accepted and does nothing.
    pub block_has_no_effect: bool,
    /// An unblock is accepted and does nothing.
    pub unblock_has_no_effect: bool,
    /// A displaced renter keeps running until [`FakeAdapter::clear`].
    pub slow_to_clear: bool,
}

type Hook = Box<dyn FnOnce(&FakeAdapter) + Send>;

#[derive(Default)]
struct Inner {
    rentals: BTreeMap<GpuId, Class>,
    leaving: BTreeSet<GpuId>,
    paused: BTreeSet<GpuId>,
    blocked: BTreeSet<GpuId>,
    faults: Faults,
    calls: Vec<Call>,
    before_block: VecDeque<Hook>,
    after_block: VecDeque<Hook>,
}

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

    fn health(&self) -> Result<(), AdapterError> {
        answer(self.inner().faults.health.as_ref())
    }

    fn observe(&self) -> Result<Observation, AdapterError> {
        let inner = self.inner();
        answer(inner.faults.observe.as_ref())?;
        Ok(Observation {
            rentals: inner.rentals.clone(),
            blocked: inner.blocked.clone(),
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
            if !inner.faults.block_has_no_effect {
                for gpu in &block.gpus {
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
        inner.blocked.retain(|gpu| keep.gpus.contains(gpu));
        inner.leaving.retain(|gpu| keep.gpus.contains(gpu));
        // The marketplace resumes its own renters once a GPU is free again.
        let resumed: Vec<GpuId> = inner.paused.difference(&keep.gpus).cloned().collect();
        for gpu in resumed {
            inner.paused.remove(&gpu);
            inner.rentals.insert(gpu, Class::Interruptible);
        }
        Ok(())
    }
}
