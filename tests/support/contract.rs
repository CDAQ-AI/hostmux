//! What every adapter must do, tested against the double of its marketplace.
//!
//! An adapter's tests implement [`Playground`] over its double and call
//! [`check`]. The coordinator is safe only with an adapter that passes.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use hostmux::adapter::{Adapter, Block, CALL_LIMIT, Observation, Scope};
use hostmux::names::{Class, GpuId};

/// A marketplace's double, with the adapter under test.
pub trait Playground {
    /// The adapter as a new process would have it: with nothing remembered.
    fn adapter(&self) -> Box<dyn Adapter>;
    /// Three GPUs that the marketplace lists, idle and not blocked.
    fn gpus(&self) -> [GpuId; 3];
    /// A renter asks. The answer is whether the marketplace lets them in.
    fn rent(&self, gpu: &GpuId, class: Class) -> bool;
    /// A renter finishes.
    fn finish(&self, gpu: &GpuId);
    /// A renter gets in during the adapter's next observation, after its first
    /// read and although the GPU is blocked.
    fn rent_inside_next_observe(&self, gpu: &GpuId);
    /// The marketplace accepts connections and never answers, or is well again.
    fn hang(&self, hangs: bool);
    /// Reading the machine takes as long as it can and then fails, or it works
    /// again. An adapter that does not read the machine leaves this out.
    fn hang_machine(&self, _hangs: bool) {}
    /// The time by the adapter's clock.
    fn now(&self) -> Duration;
}

/// A block for someone who has these GPUs.
fn block(gpus: &[&GpuId], displace: &[&GpuId]) -> Block {
    let set = |gpus: &[&GpuId]| gpus.iter().map(|gpu| (*gpu).clone()).collect();
    Block {
        gpus: set(gpus),
        disk_gb: 1,
        displace: set(displace),
        held: set(gpus),
    }
}

/// Runs every check on fresh playgrounds.
pub fn check<P: Playground>(fresh: impl Fn() -> P) {
    starts_with_an_unblock(&fresh());
    reports_a_block_at_once_and_after_a_restart(&fresh());
    keeps_what_it_is_told_to_keep(&fresh());
    leaves_a_renter_alone(&fresh());
    displaces_only_with_leave(&fresh());
    reads_blocks_before_rentals(&fresh());
    fails_in_time(&fresh());
}

fn seen(adapter: &dyn Adapter) -> Observation {
    adapter.health().expect("a marketplace that is well");
    adapter.observe().expect("an observation")
}

fn starts_with_an_unblock(play: &impl Playground) {
    let adapter = play.adapter();
    adapter.unblock(&Block::default()).expect("nothing to do");
    adapter.unblock(&Block::default()).expect("nothing again");
    assert_eq!(seen(&*adapter), Observation::default());
    for gpu in play.gpus() {
        assert!(play.rent(&gpu, Class::OnDemand), "nothing was blocked");
    }
}

fn reports_a_block_at_once_and_after_a_restart(play: &impl Playground) {
    let [a, _, _] = &play.gpus();
    let adapter = play.adapter();
    for _ in 0..2 {
        adapter.block(&block(&[a], &[])).expect("a block");
        assert!(seen(&*adapter).blocked.contains(a), "fresh");
    }
    assert!(!play.rent(a, Class::OnDemand), "and true");

    let adapter = play.adapter();
    assert!(seen(&*adapter).blocked.contains(a), "after a restart");
    adapter.unblock(&Block::default()).expect("an unblock");
    assert!(seen(&*adapter).blocked.is_empty(), "fresh");
    assert!(play.rent(a, Class::OnDemand), "and true");
    assert!(seen(&*adapter).rentals.contains_key(a), "a renter at once");
    play.finish(a);
    assert!(seen(&*adapter).rentals.is_empty(), "and their end");
}

fn keeps_what_it_is_told_to_keep(play: &impl Playground) {
    let [a, b, c] = &play.gpus();
    let adapter = play.adapter();
    adapter.block(&block(&[a, b], &[])).expect("a block");
    // `c` was never blocked: naming it here blocks nothing.
    adapter.unblock(&block(&[b, c], &[])).expect("an unblock");
    let blocked = seen(&*adapter).blocked;
    assert!(blocked.contains(b));
    if adapter.scope() == Scope::Gpu {
        assert_eq!(blocked, BTreeSet::from([b.clone()]));
        assert!(play.rent(c, Class::OnDemand));
    }
}

fn leaves_a_renter_alone(play: &impl Playground) {
    let [a, b, _] = &play.gpus();
    let adapter = play.adapter();
    assert!(play.rent(a, Class::OnDemand));
    adapter.block(&block(&[a, b], &[a])).expect("a block");
    let now = seen(&*adapter);
    assert_eq!(now.rentals.get(a), Some(&Class::OnDemand));
    assert!(
        !now.blocked.contains(a),
        "a GPU with a renter is not blocked"
    );
    assert!(now.blocked.contains(b));
    adapter.unblock(&block(&[a, b], &[])).expect("an unblock");
    assert!(seen(&*adapter).rentals.contains_key(a));
}

fn displaces_only_with_leave(play: &impl Playground) {
    let [a, _, _] = &play.gpus();
    let adapter = play.adapter();
    assert!(play.rent(a, Class::Interruptible));
    adapter.block(&block(&[a], &[])).expect("a block");
    let rentals = seen(&*adapter).rentals;
    assert_eq!(rentals.get(a), Some(&Class::Interruptible));
}

fn reads_blocks_before_rentals(play: &impl Playground) {
    let [a, _, _] = &play.gpus();
    let adapter = play.adapter();
    adapter.block(&block(&[a], &[])).expect("a block");
    play.rent_inside_next_observe(a);
    // Failing is as good as telling.
    if let Ok(now) = adapter.observe() {
        assert!(now.rentals.contains_key(a), "a renter was missed: {now:?}");
    }
}

fn fails_in_time(play: &impl Playground) {
    let adapter = play.adapter();
    play.hang(true);
    let calls: [(&str, &dyn Fn() -> bool); 4] = [
        ("health", &|| adapter.health().is_err()),
        ("observe", &|| adapter.observe().is_err()),
        ("block", &|| adapter.block(&block(&[], &[])).is_err()),
        ("unblock", &|| adapter.unblock(&Block::default()).is_err()),
    ];
    let is_in_time = |name: &str, call: &dyn Fn() -> bool| {
        let (start, by_its_clock) = (Instant::now(), play.now());
        let result = call();
        let took = start.elapsed().max(play.now() - by_its_clock);
        assert!(took < CALL_LIMIT, "{name} takes too long: {took:?}");
        result
    };
    for (name, fails) in calls {
        let fails = is_in_time(name, fails);
        assert!(fails, "{name} answers for a marketplace that does not");
    }
    play.hang(false);
    play.hang_machine(true);
    for (name, call) in calls {
        is_in_time(name, call);
    }
    play.hang_machine(false);
    assert_eq!(seen(&*adapter), Observation::default());
}
