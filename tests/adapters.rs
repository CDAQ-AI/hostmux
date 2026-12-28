//! The contract of an adapter, and the double that the coordinator's tests rest
//! on held to it.

#[path = "support/contract.rs"]
mod contract;

use std::sync::Arc;
use std::time::Duration;

use contract::Playground;
use hostmux::adapter::fake::FakeAdapter;
use hostmux::adapter::{Adapter, AdapterError, Block, Observation, Scope};
use hostmux::names::{Class, GpuId, Marketplace};

struct Double(Arc<FakeAdapter>);

/// The double is the marketplace and its adapter in one, so a new adapter is
/// another handle to it.
struct Handle(Arc<FakeAdapter>);

impl Adapter for Handle {
    fn marketplace(&self) -> &Marketplace {
        self.0.marketplace()
    }
    fn scope(&self) -> Scope {
        self.0.scope()
    }
    fn health(&self) -> Result<(), AdapterError> {
        self.0.health()
    }
    fn observe(&self) -> Result<Observation, AdapterError> {
        self.0.observe()
    }
    fn block(&self, block: &Block) -> Result<(), AdapterError> {
        self.0.block(block)
    }
    fn unblock(&self, keep: &Block) -> Result<(), AdapterError> {
        self.0.unblock(keep)
    }
}

impl Playground for Double {
    fn adapter(&self) -> Box<dyn Adapter> {
        Box::new(Handle(self.0.clone()))
    }
    fn gpus(&self) -> [GpuId; 3] {
        ["GPU-a", "GPU-b", "GPU-c"].map(|id| GpuId::try_from(id).expect("a GPU"))
    }
    fn rent(&self, gpu: &GpuId, class: Class) -> bool {
        self.0.rent(gpu, class)
    }
    fn finish(&self, gpu: &GpuId) {
        self.0.finish(gpu);
    }
    fn rent_inside_next_observe(&self, gpu: &GpuId) {
        let gpu = gpu.clone();
        self.0
            .inside_next_observe(move |market| market.rent_through_a_block(&gpu, Class::OnDemand));
    }
    fn now(&self) -> Duration {
        // The double takes no time.
        Duration::ZERO
    }
    fn hang(&self, hangs: bool) {
        let error = hangs.then(|| AdapterError::Unreachable("no answer".to_owned()));
        self.0.fault(|faults| {
            faults.health = error.clone();
            faults.observe = error.clone();
            faults.block = error.clone();
            faults.unblock = error;
        });
    }
}

/// An unblock that takes effect after it returned could open a GPU that was
/// blocked again meanwhile.
#[test]
#[should_panic(expected = "fresh")]
fn an_adapter_whose_unblock_takes_effect_later_breaks_the_contract() {
    contract::check(|| {
        let name = Marketplace::try_from("watched").expect("a name");
        let market = FakeAdapter::new(name, Scope::Gpu);
        market.fault(|faults| faults.unblock_has_no_effect = true);
        Double(Arc::new(market))
    });
}

#[test]
fn the_double_keeps_the_contract_of_an_adapter() {
    for scope in [Scope::Gpu, Scope::Machine] {
        contract::check(|| {
            let name = Marketplace::try_from("watched").expect("a name");
            Double(Arc::new(FakeAdapter::new(name, scope)))
        });
    }
}
