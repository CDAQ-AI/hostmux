use std::collections::BTreeSet;

use super::fake::FakeAdapter;
use super::{Adapter, Block, Options, Scope};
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
        held: BTreeSet::new(),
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
fn a_build_has_only_the_adapters_it_was_made_with() {
    let find = |name: &str| {
        let name = Marketplace::try_from(name).expect("a name");
        super::find(&name, &Options::default())
    };
    assert!(find("watched").is_none());
    assert_eq!(find("vast").is_some(), cfg!(feature = "vast"));
    assert_eq!(find("clore").is_some(), cfg!(feature = "clore"));
    assert_eq!(find("lium").is_some(), cfg!(feature = "lium"));
}

/// The coordinator at its start, and whoever asks beforehand whether it would start, take a
/// key's file for the same reasons.
#[test]
fn a_keys_file_is_for_the_coordinator_alone() {
    let file = |is_file, mode, uid, bytes: &[u8]| {
        let bytes = bytes.to_vec();
        super::KeyFile {
            is_file,
            mode,
            uid,
            user: 997,
            bytes,
        }
    };
    for uid in [0, 997] {
        assert_eq!(file(true, 0o600, uid, b"key\n").text(), Ok("key\n".into()));
    }
    for wrong in [
        file(true, 0o600, 500, b"planted"),
        file(true, 0o640, 997, b"planted"),
        file(true, 0o604, 997, b"planted"),
        file(false, 0o600, 997, b"planted"),
        file(true, 0o600, 997, b"planted\xff"),
    ] {
        assert!(wrong.text().is_err_and(|why| !why.contains("planted")));
    }
}
