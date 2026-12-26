use std::collections::BTreeSet;

use super::fake::FakeAdapter;
use super::{Adapter, Block, Scope};
use crate::names::{Class, GpuId, Marketplace};

fn gpu(name: &str) -> GpuId {
    GpuId::try_from(name).expect("a GPU")
}

fn block(gpus: &[&GpuId], displace: &[&GpuId]) -> Block {
    let set = |gpus: &[&GpuId]| gpus.iter().map(|gpu| (*gpu).clone()).collect();
    Block {
        gpus: set(gpus),
        disk_gb: 0,
        displace: set(displace),
    }
}

fn fake() -> FakeAdapter {
    let name = Marketplace::try_from("watched").expect("a name");
    FakeAdapter::new(name, Scope::Gpu)
}

/// The tests of the coordinator rest on the double settling a race as a real
/// marketplace does.
#[test]
fn whoever_is_first_at_the_marketplace_gets_the_gpu() {
    let (a, b) = (gpu("GPU-a"), gpu("GPU-b"));
    let market = fake();
    assert!(market.rent(&a, Class::OnDemand));
    market.block(&block(&[&a, &b], &[])).expect("a block");
    let seen = market.observe().expect("an observation");
    assert_eq!(seen.blocked, BTreeSet::from([b.clone()]));
    assert!(seen.rentals.contains_key(&a));
    assert!(!market.rent(&b, Class::OnDemand), "a blocked GPU is taken");
}

#[test]
fn a_renter_is_displaced_only_with_leave_and_returns_after() {
    let a = gpu("GPU-a");
    let market = fake();
    assert!(market.rent(&a, Class::Interruptible));
    market.block(&block(&[&a], &[])).expect("a block");
    assert!(market.rentals().contains_key(&a));

    market.block(&block(&[&a], &[&a])).expect("a block");
    assert!(market.rentals().is_empty());
    assert!(market.blocked().contains(&a));

    market.unblock(&block(&[], &[])).expect("an unblock");
    assert!(market.rentals().contains_key(&a), "the renter resumes");
}

#[test]
fn this_build_has_no_adapter() {
    let name = Marketplace::try_from("watched").expect("a name");
    assert!(super::find(&name).is_none());
}
