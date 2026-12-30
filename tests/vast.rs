//! The adapter for Vast, against a double of Vast, and most of it under a
//! coordinator. Time is the test's own, so nothing here waits for a lag.

#![cfg(feature = "vast")]

#[path = "support/contract.rs"]
mod contract;
#[path = "support/temp.rs"]
mod temp;
#[path = "support/vast_host.rs"]
#[allow(dead_code)]
mod vast_host;
#[path = "../tools/vastdouble/mod.rs"]
#[allow(dead_code)]
mod vastdouble;
#[path = "support/world.rs"]
#[allow(dead_code)]
mod world;

use std::collections::BTreeSet;
use std::io::Read;
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hostmux::adapter::fake::FakeAdapter;
use hostmux::adapter::vast::{Key, PERMISSIONS, Parts, Vast, Verdict};
use hostmux::adapter::{Adapter, AdapterError, Block, CALL_LIMIT, Scope};
use hostmux::clock::{Clock, ManualClock, SystemClock};
#[cfg(feature = "priority")]
use hostmux::coordinator::Priority;
use hostmux::coordinator::{Caller, Coordinator, Refusal, TICK};
use hostmux::machine::simulated::SimulatedMachine;
use hostmux::names::{Class, GpuId};
use serde_json::json;
use vast_host::{Host, block, held, request};
use vastdouble::{CONTAINER_LAG, Double, INSTANCE_KEY, KEY, MACHINE, OTHER_MACHINE, Odd};
use world::{cdaq, name};

const SECOND: Duration = Duration::from_secs(1);

fn seconds(seconds: f64) -> Duration {
    Duration::from_secs_f64(seconds)
}

/// The host's playground for the contract that every adapter keeps.
struct Play(Host);

fn slot(gpu: &GpuId) -> u32 {
    (0..3)
        .find(|slot| Double::gpu(*slot) == *gpu)
        .expect("a GPU")
}

impl contract::Playground for Play {
    fn adapter(&self) -> Box<dyn Adapter> {
        Box::new(self.0.adapter())
    }
    fn gpus(&self) -> [GpuId; 3] {
        [0, 1, 2].map(Double::gpu)
    }
    fn rent(&self, gpu: &GpuId, class: Class) -> bool {
        self.0.vast.rent(slot(gpu), class).is_some()
    }
    fn finish(&self, gpu: &GpuId) {
        self.0.vast.finish(slot(gpu));
    }
    fn rent_inside_next_observe(&self, gpu: &GpuId) {
        let slot = slot(gpu);
        self.0.vast.after_instances(move |vast| {
            vast.rent_through(slot, Class::OnDemand);
        });
    }
    fn hang(&self, hangs: bool) {
        self.0.vast.fault(|faults| faults.hangs = hangs);
    }
    fn hang_machine(&self, hangs: bool) {
        self.0.vast.fault(|faults| {
            // What three commands take that are each ended at their limit.
            faults.slow_docker = if hangs { 12 * SECOND } else { Duration::ZERO };
            faults.has_no_docker = hangs;
        });
    }
    fn now(&self) -> Duration {
        self.0.clock.elapsed()
    }
}

#[test]
fn it_keeps_the_contract_of_an_adapter() {
    contract::check(|| {
        let mut host = Host::new(3);
        // Only a marketplace that hangs makes a test wait for this.
        host.pace.request = Duration::from_millis(400);
        Play(host)
    });
}

#[test]
fn a_hold_is_granted_behind_a_block_and_released() {
    let host = Host::new(2);
    let coordinator = host.start();
    let hold = coordinator
        .create_hold(&cdaq(), &request("a", &[0]))
        .expect("a hold");
    let own = host.vast.own(MACHINE);
    let slots: BTreeSet<u32> = own
        .iter()
        .flat_map(|(_, slots, ..)| slots.clone())
        .collect();
    assert_eq!(slots, BTreeSet::from([0, 1]), "every idle GPU");
    assert!(
        own.iter()
            .all(|(.., label, _)| label.as_deref() == Some("hostmux-4100"))
    );
    assert_eq!(host.vast.rent(1, Class::OnDemand), None, "none is on offer");

    // The block goes on for as long as the hold does, with nothing done.
    host.tick(&coordinator, 10);
    assert_eq!(host.vast.own(MACHINE), own);

    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("released");
    assert_eq!(host.blocks(), 0);
    host.tick(&coordinator, 1);
    // The block's container has not ended, and its GPU is not free before.
    let too_soon = coordinator.create_hold(&cdaq(), &request("b", &[0]));
    assert_eq!(too_soon.err(), Some(Refusal::GpuBusy));
    host.clock.advance(CONTAINER_LAG);
    coordinator
        .create_hold(&cdaq(), &request("c", &[0]))
        .expect("a hold");
    assert_eq!(host.trouble(), "");
}

#[test]
fn a_race_that_a_renter_wins_leaves_nothing_behind() {
    let host = Host::new(1);
    let coordinator = host.start();
    host.vast.before_create(|vast| {
        vast.rent(0, Class::OnDemand).expect("a renter");
    });
    let lost = coordinator.create_hold(&cdaq(), &request("a", &[0]));
    assert_eq!(lost.err(), Some(Refusal::GpuHeld));
    assert_eq!((host.creates(), host.blocks()), (1, 0));
    host.tick(&coordinator, 3);
    let view = coordinator.view(&cdaq()).gpus.expect("the GPUs");
    assert!(!view[0].available);
}

#[test]
fn a_renter_who_comes_first_leaves_the_other_gpus_to_be_blocked() {
    let host = Host::new(3);
    let coordinator = host.start();
    host.vast.before_create(|vast| {
        vast.rent(2, Class::OnDemand).expect("a renter");
    });
    coordinator
        .create_hold(&cdaq(), &request("a", &[0]))
        .expect("the renter is on another GPU");
    let own = host.vast.own(MACHINE);
    assert_eq!(
        own.iter().map(|(_, slots, ..)| slots.len()).sum::<usize>(),
        2
    );
}

#[test]
fn a_renter_whom_a_block_paused_is_resumed_and_it_is_not_tried_again_at_once() {
    let host = Host::new(2);
    let coordinator = host.start();
    let bid = host.vast.rent(1, Class::Interruptible).expect("a renter");
    host.vast.fault(|faults| faults.takes_bids_first = true);
    let refused = coordinator.create_hold(&cdaq(), &request("a", &[0]));
    assert_eq!(refused.err(), Some(Refusal::BlockUnconfirmed));
    assert!(host.vast.is_running(bid), "resumed");
    assert_eq!((host.creates(), host.blocks()), (1, 0));
    assert!(host.trouble().contains("so it was destroyed"));

    let refused = coordinator.create_hold(&cdaq(), &request("b", &[0]));
    assert!(refused.is_err());
    let start = host.clock.elapsed();
    while host.clock.elapsed() < start + 500 * SECOND {
        let reference = format!("b{:?}", host.clock.elapsed());
        let reference = reference.replace('.', "-");
        let asked = coordinator.create_hold(&cdaq(), &request(&reference, &[0]));
        assert!(asked.is_err());
        host.tick(&coordinator, 1);
    }
    assert_eq!(host.creates(), 1, "the renter is paused once");

    // Once that renter has gone, nobody can be paused.
    host.vast.end(bid);
    host.clock.advance(CONTAINER_LAG);
    host.tick(&coordinator, 2);
    coordinator
        .create_hold(&cdaq(), &request("c", &[0]))
        .expect("a hold");
}

#[cfg(feature = "priority")]
#[test]
fn the_option_takes_a_gpu_from_an_interruptible_renter() {
    let mut host = Host::new(1);
    host.priority = Priority::OnDemandFirst;
    let coordinator = host.start();
    let bid = host.vast.rent(0, Class::Interruptible).expect("a renter");
    host.clock.advance(CONTAINER_LAG);
    host.tick(&coordinator, 1);

    let mut wanted = request("a", &[0]);
    assert!(
        coordinator.create_hold(&cdaq(), &wanted).is_err(),
        "no wait"
    );
    assert!(host.vast.is_running(bid));

    wanted.wait = Duration::from_secs(120);
    let start = host.clock.elapsed();
    let hold = coordinator.create_hold(&cdaq(), &wanted).expect("a hold");
    let took = host.clock.elapsed() - start;
    assert!(
        took >= CONTAINER_LAG,
        "their container ended first: {took:?}"
    );
    assert!(!host.vast.is_running(bid));
    let label = Some(format!("hostmux-4100-over-{bid}"));
    assert_eq!(host.vast.own(MACHINE)[0].2, label);

    host.tick(&coordinator, 3);
    assert_eq!(host.blocks(), 1);
    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("released");
    assert!(host.vast.is_running(bid), "resumed");
}

#[cfg(feature = "priority")]
#[test]
fn the_option_gives_the_gpu_back_when_the_time_is_up() {
    let mut host = Host::new(1);
    host.priority = Priority::OnDemandFirst;
    let coordinator = host.start();
    let bid = host.vast.rent(0, Class::Interruptible).expect("a renter");
    host.clock.advance(CONTAINER_LAG);
    let mut wanted = request("a", &[0]);
    wanted.wait = Duration::from_secs(8);
    let refused = coordinator.create_hold(&cdaq(), &wanted);
    assert_eq!(refused.err(), Some(Refusal::DisplacementTimedOut));
    assert_eq!(host.blocks(), 0);
    assert!(host.vast.is_running(bid), "resumed");
}

#[cfg(feature = "priority")]
#[test]
fn the_option_never_takes_a_gpu_from_an_on_demand_renter() {
    let mut host = Host::new(1);
    host.priority = Priority::OnDemandFirst;
    let coordinator = host.start();
    let renter = host.vast.rent(0, Class::OnDemand).expect("a renter");
    let mut wanted = request("a", &[0]);
    wanted.wait = Duration::from_secs(120);
    let refused = coordinator.create_hold(&cdaq(), &wanted);
    assert_eq!(refused.err(), Some(Refusal::GpuHeld));

    // Nor does the adapter, whatever it is told.
    let told = Block {
        displace: BTreeSet::from([Double::gpu(0)]),
        ..block(&[0], 10)
    };
    host.adapter().block(&told).expect("nothing to do");
    assert!(host.vast.is_running(renter));
    assert_eq!(host.creates(), 0);
}

#[test]
fn a_hold_is_refused_while_vast_cannot_be_reached() {
    let host = Host::new(1);
    let coordinator = host.start();
    host.vast.fault(|faults| faults.status = Some(503));
    let refused = coordinator.create_hold(&cdaq(), &request("a", &[0]));
    assert_eq!(refused.err(), Some(Refusal::MarketplaceUnavailable));
    assert_eq!((host.creates(), host.blocks()), (0, 0));
}

/// A redirect is not followed, because the key would go with it. It says nothing against the
/// key, and Vast can be reached.
#[test]
fn an_address_that_vast_moved_needs_a_newer_hostmux() {
    let host = Host::new(1);
    let adapter = host.adapter();
    for status in [301, 302, 307, 308] {
        host.vast.fault(|faults| faults.status = Some(status));
        let before = host.count("");
        let Err(AdapterError::Failed(why)) = adapter.health() else {
            panic!("{status} is a failure");
        };
        assert!(why.contains("moved an address"), "{why}");
        assert!(why.contains("a newer version of hostmux"), "{why}");
        assert_eq!(host.count(""), before + 1, "{status}");
    }
}

/// The same in answer to what is asked once about a key. Another key would not help.
#[test]
fn a_question_about_the_key_that_vast_moved_is_no_word_against_the_key() {
    for is_first in [true, false] {
        let host = Host::new(1);
        let strong = "invented-key-that-may-do-all";
        moves_a_question(&host, strong, is_first);
        let adapter = host.adapter_with(strong);
        for _ in 0..2 {
            let Err(AdapterError::Moved(why)) = adapter.health() else {
                panic!("it is a moved address, and not the key's fault");
            };
            assert!(why.contains("a newer version of hostmux"), "{why}");
            assert!(!why.contains("make a new key"), "{why}");
        }
    }
}

/// Vast moves the address of the first question about this key, or of the second. The first one
/// gets that far only with a key that may do more than it should.
fn moves_a_question(host: &Host, key: &str, is_first: bool) {
    let mut all = PERMISSIONS.to_vec();
    if is_first {
        all.push("machine_write");
    }
    host.vast.set_key(key, &all);
    host.vast.fault(|faults| {
        let moved = Some((308, ""));
        match is_first {
            true => faults.price_answer = moved,
            false => faults.nothing_answer = moved,
        }
    });
}

/// The renters can still be read, so a coordinator that starts then goes on looking after the
/// blocks: a GPU that somebody holds does not go on offer again.
#[test]
fn a_moved_question_about_the_key_takes_no_block_from_a_held_gpu() {
    for is_first in [true, false] {
        let host = Host::new(2);
        let coordinator = host.start();
        coordinator
            .create_hold(&cdaq(), &request("a", &[0]))
            .expect("a hold");
        host.tick(&coordinator, 3);
        drop(coordinator);
        moves_a_question(&host, KEY, is_first);
        let coordinator = host.start();
        host.take_blocks_away();
        host.tick(&coordinator, 20);
        assert!(!host.vast.is_open(0), "GPU 0 is on offer: {is_first}");
        // It is told, and not as the key's fault.
        let said = host.trouble();
        assert!(said.contains("a newer version of hostmux"), "{said}");
        assert!(!said.contains("it refused the key"), "{said}");
        let more = coordinator.create_hold(&cdaq(), &request("b", &[1]));
        assert!(more.is_err(), "nothing is granted meanwhile: {is_first}");
    }
}

/// And a renter who arrives there meanwhile is blocked on every other marketplace.
#[test]
fn a_renter_is_seen_while_a_question_about_the_key_has_moved() {
    for is_first in [true, false] {
        let mut host = Host::new(2);
        let other = Arc::new(FakeAdapter::new(name("other"), Scope::Gpu));
        host.others.push(other.clone());
        moves_a_question(&host, KEY, is_first);
        let coordinator = host.start();
        host.tick(&coordinator, 2);
        host.vast.rent(0, Class::OnDemand).expect("a renter");
        host.tick(&coordinator, 10);
        assert!(
            other.blocked().contains(&Double::gpu(0)),
            "GPU 0 can be rented twice: {is_first}"
        );
    }
}

#[test]
fn a_release_is_tried_again_until_vast_can_be_reached() {
    let host = Host::new(1);
    let coordinator = host.start();
    let hold = coordinator
        .create_hold(&cdaq(), &request("a", &[0]))
        .expect("a hold");
    host.vast.fault(|faults| faults.status = Some(503));
    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("released");
    host.tick(&coordinator, 3);
    assert_eq!(host.blocks(), 1, "nothing could be done");
    host.vast.fault(|faults| faults.status = None);
    host.tick(&coordinator, 1);
    assert_eq!(host.blocks(), 0);
}

#[test]
fn a_block_that_vast_keeps_is_not_reported_as_removed() {
    let host = Host::new(1);
    let adapter = host.adapter();
    adapter.block(&block(&[0], 10)).expect("a block");
    host.vast.fault(|faults| faults.keeps_instances = true);
    let kept = adapter.unblock(&Block::default());
    assert!(matches!(kept, Err(AdapterError::Failed(_))), "{kept:?}");
    host.vast.fault(|faults| faults.keeps_instances = false);
    adapter.unblock(&Block::default()).expect("an unblock");
    assert_eq!(host.blocks(), 0);
}

#[test]
fn a_revoked_key_stops_every_hold() {
    let host = Host::new(1);
    let coordinator = host.start();
    host.vast.revoke(KEY);
    let refused = coordinator.create_hold(&cdaq(), &request("a", &[0]));
    assert_eq!(refused.err(), Some(Refusal::MarketplaceUnavailable));
    let said = host.trouble();
    assert!(said.contains("Invalid user key"), "{said}");
    assert!(!said.contains(KEY) && !said.contains(INSTANCE_KEY));
}

#[test]
fn a_hold_whose_disk_vast_does_not_have_is_refused() {
    let host = Host::new(2);
    let coordinator = host.start();
    host.vast.set_disk(100.0);
    let mut large = request("a", &[0]);
    large.disk_gb = 101;
    let refused = coordinator.create_hold(&cdaq(), &large);
    assert_eq!(refused.err(), Some(Refusal::BlockUnconfirmed));
    assert_eq!(host.blocks(), 0);
    let said = host.trouble();
    assert!(said.contains("100 GB of disk left"), "{said}");

    // What is left goes to the hold that comes next, on the other GPU too.
    for (reference, gpu) in [("b", 0), ("c", 1)] {
        let mut half = request(reference, &[gpu]);
        half.disk_gb = 50;
        coordinator.create_hold(&cdaq(), &half).expect("a hold");
    }
    assert_eq!(host.creates(), 1, "one block has the disk of both");
}

#[test]
fn a_block_that_is_there_cannot_grow_its_disk() {
    let host = Host::new(1);
    let adapter = host.adapter();
    adapter.block(&block(&[0], 40)).expect("a block");
    adapter.block(&block(&[0], 40)).expect("the same block");
    let more = adapter.block(&block(&[0], 41));
    assert!(matches!(more, Err(AdapterError::Failed(_))), "{more:?}");
    assert_eq!(host.creates(), 1);
}

#[test]
fn only_this_machine_of_the_account_is_blocked() {
    let host = Host::new(1);
    // As the coordinator of the other machine would have made it.
    let other = host
        .vast
        .rent_to_host(OTHER_MACHINE, &[0], Some("hostmux-4200"));
    let coordinator = host.start();
    let hold = coordinator
        .create_hold(&cdaq(), &request("a", &[0]))
        .expect("a hold");
    assert_eq!(host.blocks(), 1);
    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("released");
    assert_eq!(host.blocks(), 0);
    let left = host.vast.own(OTHER_MACHINE);
    assert_eq!(left.iter().map(|(id, ..)| *id).collect::<Vec<_>>(), [other]);
}

#[test]
fn a_block_that_a_crash_left_is_destroyed_at_the_start() {
    let host = Host::new(3);
    host.vast.rent_to_host(MACHINE, &[0], Some("hostmux-4100"));
    host.vast
        .rent_to_host(MACHINE, &[1], Some("hostmux-4100-over-5"));
    let mine = host.vast.rent_to_host(MACHINE, &[2], Some("my own work"));
    let _coordinator = host.start();
    let left = host.vast.own(MACHINE);
    assert_eq!(left.iter().map(|(id, ..)| *id).collect::<Vec<_>>(), [mine]);
}

#[test]
fn a_block_that_a_hold_needs_outlives_a_restart() {
    let host = Host::new(1);
    let coordinator = host.start();
    coordinator
        .create_hold(&cdaq(), &request("a", &[0]))
        .expect("a hold");
    let before = host.vast.own(MACHINE);
    drop(coordinator);
    let coordinator = host.start();
    host.tick(&coordinator, 2);
    assert_eq!(host.vast.own(MACHINE), before);
    assert_eq!(host.trouble(), "");
}

#[test]
fn an_instance_of_the_hosts_own_stops_holds_and_is_left_alone() {
    let host = Host::new(2);
    let mine = host.vast.rent_to_host(MACHINE, &[1], None);
    let coordinator = host.start();
    let refused = coordinator.create_hold(&cdaq(), &request("a", &[0]));
    assert_eq!(refused.err(), Some(Refusal::BlockUnconfirmed));
    let said = host.trouble();
    assert!(
        said.contains(&format!("your own instance {mine}")),
        "{said}"
    );
    assert!(host.vast.is_running(mine));
    assert_eq!(host.creates(), 0);
}

#[test]
fn an_unlisted_machine_needs_no_block_unless_a_renter_has_a_contract() {
    let host = Host::new(1);
    let coordinator = host.start();
    let renter = host.vast.rent(0, Class::OnDemand).expect("a renter");
    host.vast.stop(renter);
    host.vast.list(false);
    host.clock.advance(CONTAINER_LAG);
    host.tick(&coordinator, 3);
    // They can start it again, and Vast has no offer to make a block from.
    let refused = coordinator.create_hold(&cdaq(), &request("a", &[0]));
    assert_eq!(refused.err(), Some(Refusal::BlockUnconfirmed));
    let said = host.adapter().block(&block(&[0], 10));
    assert!(matches!(said, Err(AdapterError::Failed(_))), "{said:?}");

    host.vast.end(renter);
    host.tick(&coordinator, 3);
    let hold = coordinator
        .create_hold(&cdaq(), &request("b", &[0]))
        .expect("nobody can rent it there");
    assert_eq!(host.creates(), 0);

    // Listed again under a hold, it is blocked at the next look.
    host.vast.list(true);
    host.tick(&coordinator, 2);
    assert_eq!(host.blocks(), 1);
    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("released");
    assert_eq!(host.blocks(), 0);
}

#[test]
fn a_pause_that_vast_asks_for_is_kept() {
    for form in ["threshold", "retry_after", "none"] {
        let host = Host::new(1);
        host.vast.fault(|faults| {
            faults.interval = Duration::from_millis(2500);
            faults.names_interval = form == "threshold";
            faults.says_retry_after = form == "retry_after";
        });
        let coordinator = host.start();
        let hold = coordinator
            .create_hold(&cdaq(), &request("a", &[0]))
            .unwrap_or_else(|refusal| panic!("{refusal}: {}", host.trouble()));
        host.tick(&coordinator, 3);
        coordinator
            .release_hold(&cdaq(), &hold.id, None)
            .expect("released");
        host.tick(&coordinator, 1);
        assert_eq!(host.blocks(), 0);
        assert_eq!(host.trouble(), "");
    }
}

#[test]
fn a_pause_that_is_too_long_fails_in_time() {
    let host = Host::new(1);
    let adapter = host.adapter();
    host.vast.fault(|faults| faults.status = Some(429));
    let start = host.clock.elapsed();
    let error = adapter.observe();
    assert!(matches!(error, Err(AdapterError::Unreachable(_))));
    assert!(host.clock.elapsed() - start < hostmux::adapter::CALL_LIMIT);
}

#[test]
fn a_block_whose_answer_is_lost_is_found_and_not_made_twice() {
    let host = Host::new(2);
    host.vast.fault(|faults| faults.loses_create_answer = true);
    host.adapter().block(&block(&[0], 10)).expect("a block");
    assert_eq!((host.creates(), host.blocks()), (1, 1));
}

/// Without `instance_read` nothing shows that the number is a block's, so it is
/// told and not destroyed. Nor is another one made.
#[test]
fn a_block_that_vast_does_not_list_is_told_and_left() {
    let host = Host::new(1);
    let coordinator = host.start();
    host.vast.fault(|faults| faults.hides_instances = true);
    for hold in 0..100 {
        let asked = coordinator.create_hold(&cdaq(), &request(&format!("r{hold}"), &[0]));
        assert!(asked.is_err());
        host.tick(&coordinator, 1);
    }
    let said = host.trouble();
    let made = host.vast.own(MACHINE)[0].0;
    assert!(
        said.contains("instance_read")
            && said.contains(&format!("under Instances, look for {made} and destroy it")),
        "{said}"
    );
    assert_eq!((host.creates(), host.blocks()), (1, 1));
    // Once it shows, it goes like any other.
    host.vast.fault(|faults| faults.hides_instances = false);
    host.tick(&coordinator, 3);
    assert_eq!(host.blocks(), 0);
}

#[test]
fn a_list_of_renters_that_is_not_whole_is_an_error() {
    let host = Host::new(1);
    host.vast.fault(|faults| faults.is_truncated = true);
    let adapter = host.adapter();
    assert!(adapter.observe().is_err());
    assert!(adapter.block(&block(&[0], 10)).is_err());
    assert_eq!(host.creates(), 0);
}

#[test]
fn a_machine_that_is_not_on_the_account_is_named() {
    let mut host = Host::new(1);
    host.machine_id = 9;
    let error = host.adapter().health().expect_err("no such machine");
    let why = error.to_string();
    assert!(why.contains("machine 9 is not one"), "{why}");
}

// How a block is proved.

/// A renter who was paused by mistake is resumed whatever went wrong with the
/// undo, although another hold needs a block all the while and keeps its own.
#[test]
fn a_renter_whom_a_block_paused_is_resumed_whatever_goes_wrong() {
    for trouble in ["none", "refused", "lost", "docker", "restart", "late"] {
        let host = Host::new(4);
        let renter = host.vast.rent(2, Class::OnDemand).expect("a renter");
        let bid = host.vast.rent(3, Class::Interruptible).expect("a renter");
        let mut coordinator = host.start();
        coordinator
            .create_hold(&cdaq(), &request("a", &[0]))
            .expect("a hold");
        assert!(host.vast.is_running(bid), "idle GPUs come first");
        let good = host.vast.own(MACHINE);

        host.vast.fault(|faults| {
            faults.takes_bids_first = true;
            faults.refuses_destroy = ["refused", "restart"].contains(&trouble).then_some(503);
            faults.loses_create_answer = trouble == "lost";
            faults.slow_docker = if trouble == "docker" {
                6 * SECOND
            } else {
                Duration::ZERO
            };
            faults.pause_lag = seconds(if trouble == "late" { 10.0 } else { 2.0 });
        });
        host.vast.end(renter);
        host.tick(&coordinator, 3);
        if trouble == "restart" {
            assert!(!host.vast.is_running(bid));
            drop(coordinator);
            coordinator = host.start();
        }
        host.vast.fault(|faults| faults.refuses_destroy = None);
        host.tick(&coordinator, 4);
        assert!(host.vast.is_running(bid), "{trouble}: {}", host.trouble());
        for (id, ..) in &good {
            assert!(host.vast.is_running(*id), "{trouble}: the good block went");
        }
        assert!(!host.vast.is_open(0), "{trouble}");
    }
}

/// What a guilty block's alert says is what happened to it.
#[test]
fn an_undo_that_failed_is_not_reported_as_done() {
    for refuses in [None, Some(503)] {
        let host = Host::new(2);
        host.vast.rent(1, Class::Interruptible).expect("a renter");
        host.vast.fault(|faults| {
            faults.takes_bids_first = true;
            faults.refuses_destroy = refuses;
        });
        let why = host.adapter().block(&block(&[0], 10)).expect_err("a pause");
        let is_done = why.to_string().contains("so it was destroyed");
        assert_eq!(is_done, refuses.is_none(), "{why}");
        assert_eq!(is_done, host.blocks() == 0);
    }
}

/// Vast has nothing left here, but one of the GPUs is a renter's whom the block
/// paused, and will be again.
#[test]
fn a_block_that_is_not_proved_is_not_reported() {
    let host = Host::new(2);
    host.vast.rent(1, Class::Interruptible).expect("a renter");
    host.vast.fault(|faults| {
        faults.takes_bids_first = true;
        faults.refuses_destroy = Some(503);
    });
    let adapter = host.adapter();
    adapter.block(&block(&[0], 10)).expect_err("a pause");
    host.vast.rent(0, Class::OnDemand).expect("the last one");
    host.clock.advance(CONTAINER_LAG);
    assert_eq!(adapter.observe().expect("a look").blocked, [].into());
}

/// A hold on GPU 0 behind a good block, and a renter on GPU 1 who stopped after
/// it was made. Without its proof, the block looks as if it had paused them.
fn a_hold_and_a_renter_who_stopped(host: &Host) -> Coordinator {
    let bid = host.vast.rent(1, Class::Interruptible).expect("a renter");
    let coordinator = host.start();
    coordinator
        .create_hold(&cdaq(), &request("a", &[0]))
        .expect("a hold");
    host.vast.guard([0]);
    host.clock.advance(CONTAINER_LAG);
    host.tick(&coordinator, 1);
    host.vast.stop(bid);
    host.tick(&coordinator, 1);
    coordinator
}

/// While a hold stands, its block is destroyed only on proof, and a proof that
/// is lost proves nothing.
#[test]
fn a_good_block_outlives_the_loss_of_its_proof() {
    for damage in ["none", "gone", "damaged", "older"] {
        for has_docker in [true, false] {
            let host = Host::new(2);
            host.vast
                .fault(|faults| faults.loses_containers = !has_docker);
            let coordinator = a_hold_and_a_renter_who_stopped(&host);
            let good = host.vast.own(MACHINE)[0].0;
            drop(coordinator);
            match damage {
                "gone" => std::fs::remove_file(&host.proofs).expect("the file"),
                "damaged" => std::fs::write(&host.proofs, "[7").expect("the file"),
                "older" => std::fs::write(&host.proofs, format!("[{good}]")).expect("the file"),
                _ => {}
            }
            let what = format!("{damage}, Docker shows it: {has_docker}");
            let coordinator = host.start();
            host.tick(&coordinator, 8);
            assert_eq!(host.vast.lost(), [""; 0], "{what}");
            assert!(host.vast.is_running(good), "{what}");
            // Only where nothing tells whom the block paused is that said, and
            // nobody else is given a GPU.
            let said = host.trouble();
            let is_known = damage == "none" || has_docker;
            assert_eq!(said.is_empty(), is_known, "{what}: {said}");
            let more = coordinator.create_hold(&cdaq(), &request("b", &[1]));
            assert_eq!(more.is_ok(), is_known, "{what}: {more:?}");
        }
    }
}

/// A proof that could not be written down does not count, and nothing is made
/// whose evidence could not be.
#[test]
fn what_is_not_written_down_does_not_count() {
    for fails_at in ["the evidence", "the proof"] {
        let host = Host::new(2);
        let bid = host.vast.rent(1, Class::Interruptible).expect("a renter");
        let coordinator = host.start();
        let in_the_way = ["json.new", "new"].map(|end| host.proofs.with_extension(end));
        let fail = {
            let in_the_way = in_the_way.clone();
            move || {
                for path in &in_the_way {
                    std::fs::create_dir(path).expect("a directory in the way");
                }
            }
        };
        if fails_at == "the evidence" {
            fail();
        } else {
            host.vast.before_create(move |_| fail());
        }
        let asked = coordinator.create_hold(&cdaq(), &request("a", &[0]));
        for path in &in_the_way {
            std::fs::remove_dir(path).expect("it was there");
        }
        if asked.is_ok() {
            host.vast.guard([0]);
        }
        host.vast.stop(bid);
        drop(coordinator);
        let coordinator = host.start();
        host.tick(&coordinator, 6);
        assert_eq!(host.vast.lost(), [""; 0], "{fails_at}");
        assert!(asked.is_err(), "{fails_at}");
        assert_eq!(host.creates(), usize::from(fails_at == "the proof"));
        // The file still says that a block was asked for, and for a minute one
        // may show.
        host.tick(&coordinator, 8);
        coordinator
            .create_hold(&cdaq(), &request("b", &[0]))
            .unwrap_or_else(|why| panic!("{fails_at}: {why}: {}", host.trouble()));
    }
}

/// One answer that leaves the block out, or shows it oddly, takes nothing away.
#[test]
fn one_odd_look_at_a_block_destroys_nothing() {
    let odd_rows = [
        None,
        Some(json!({"cur_state": "stopped", "intended_status": "stopped"})),
        Some(json!({"cur_state": null})),
        Some(json!({"cur_state": "offline"})),
        Some(json!({"label": null})),
    ];
    // The first look only reads. The ones after it may destroy.
    for (fields, after) in odd_rows
        .iter()
        .flat_map(|row| [0, 1, 2, 3].map(|after| (row, after)))
    {
        for restarts in [false, true] {
            let host = Host::new(2);
            let mut coordinator = a_hold_and_a_renter_who_stopped(&host);
            let good = host.vast.own(MACHINE);
            let odd = Odd {
                list: "instances",
                id: None,
                fields: fields.clone(),
                after,
            };
            host.vast.fault(|faults| faults.odd = vec![odd]);
            if restarts {
                drop(coordinator);
                coordinator = host.start();
            }
            host.tick(&coordinator, 12);
            let what = format!("{fields:?} after {after}, a restart: {restarts}");
            assert_eq!(host.vast.lost(), [""; 0], "{what}");
            // The GPU of the renter who stopped gets a block of its own.
            let own = host.vast.own(MACHINE);
            assert!(good.iter().all(|block| own.contains(block)), "{what}");
            assert_eq!((host.creates(), own.len()), (2, 2), "{what}");
        }
    }
}

/// Only a block that Vast calls stopped surely has no GPU.
#[test]
fn a_block_in_an_unclear_state_stays_however_long() {
    let states = [
        json!({"cur_state": "offline"}),
        json!({"cur_state": "exited"}),
        json!({"cur_state": null}),
        json!({"intended_status": "stopped"}),
        json!({"cur_state": "stopped"}),
    ];
    for fields in states {
        let host = Host::new(2);
        let coordinator = a_hold_and_a_renter_who_stopped(&host);
        let good = host.vast.own(MACHINE);
        let odd = Odd {
            list: "instances",
            id: None,
            fields: Some(fields.clone()),
            after: 0,
        };
        host.vast.fault(|faults| faults.odd = vec![odd; 500]);
        host.tick(&coordinator, 60);
        assert!(host.trouble().contains("stays"), "{}", host.trouble());
        let refused = coordinator.create_hold(&cdaq(), &request("b", &[1]));
        assert!(refused.is_err(), "{fields}");
        host.vast.fault(|faults| faults.odd.clear());
        host.tick(&coordinator, 12);
        assert_eq!(host.vast.lost(), [""; 0], "{fields}");
        let own = host.vast.own(MACHINE);
        assert!(good.iter().all(|block| own.contains(block)), "{fields}");
        assert_eq!(host.trouble(), "", "{fields}");
    }
}

/// Vast resumes a displaced renter as soon as their GPU is free, and it is
/// someone else's by now.
#[cfg(feature = "priority")]
#[test]
fn one_odd_look_at_a_displaced_renter_does_not_bring_them_back() {
    let odd_rows = [
        None,
        Some(json!({"state": "running"})),
        Some(json!({"state": "scheduling"})),
        Some(json!({"rental_type": null, "state": null})),
    ];
    for (fields, after) in odd_rows
        .iter()
        .flat_map(|row| [0, 1, 2, 3].map(|after| (row, after)))
    {
        for restarts in [false, true] {
            let mut host = Host::new(1);
            host.priority = Priority::OnDemandFirst;
            let mut coordinator = host.start();
            let bid = host.vast.rent(0, Class::Interruptible).expect("a renter");
            host.clock.advance(CONTAINER_LAG);
            host.tick(&coordinator, 1);
            let mut wanted = request("a", &[0]);
            wanted.wait = Duration::from_secs(120);
            coordinator.create_hold(&cdaq(), &wanted).expect("a hold");
            host.vast.guard([0]);
            host.tick(&coordinator, 10);
            let odd = Odd {
                list: "contracts",
                id: Some(bid),
                fields: fields.clone(),
                after,
            };
            host.vast.fault(|faults| faults.odd = vec![odd; 2]);
            if restarts {
                drop(coordinator);
                coordinator = host.start();
            }
            host.tick(&coordinator, 6);
            assert_eq!(host.vast.lost(), [""; 0], "{fields:?} {after} {restarts}");
        }
    }
}

/// The request that wanted the GPU ends at any moment between the pause and the
/// grant, while another hold needs its own block.
#[cfg(feature = "priority")]
#[test]
fn a_renter_who_made_way_for_nobody_is_resumed_beside_another_hold() {
    for wait in [0, 5, 12, 16, 18, 19, 20, 21, 22, 23, 24, 26, 30, 40] {
        for breaks in [false, true] {
            let mut host = Host::new(2);
            host.priority = Priority::OnDemandFirst;
            let coordinator = host.start();
            let bid = host.vast.rent(1, Class::Interruptible).expect("a renter");
            host.clock.advance(CONTAINER_LAG);
            host.tick(&coordinator, 1);
            coordinator
                .create_hold(&cdaq(), &request("a", &[0]))
                .expect("a hold");
            host.vast.guard([0]);
            host.tick(&coordinator, 6);
            let mut wanted = request("b", &[1]);
            (wanted.disk_gb, wanted.wait) = (0, Duration::from_secs(wait));
            if breaks {
                let vast = host.vast.machine();
                host.vast.before_create(move |_| {
                    vast.after_instances(|vast| {
                        vast.fault(|faults| faults.status = Some(503));
                    });
                });
            }
            let asked = coordinator.create_hold(&cdaq(), &wanted);
            host.vast.fault(|faults| faults.status = None);
            host.tick(&coordinator, 12);
            assert_eq!(host.vast.lost(), [""; 0], "{wait} {breaks}");
            if let Ok(hold) = asked {
                assert!(!host.vast.is_running(bid), "{wait} {breaks}");
                coordinator
                    .release_hold(&cdaq(), &hold.id, None)
                    .expect("released");
                host.tick(&coordinator, 3);
            }
            let said = host.trouble();
            assert!(host.vast.is_running(bid), "{wait} {breaks}: {said}");
        }
    }
}

/// The answer is lost and the list is late, so the request is refused before
/// anybody knows whom its block paused. That renter is not forgotten, and for a
/// minute in which a block may still show nobody gets a GPU.
#[test]
fn a_block_that_is_listed_after_its_request_was_refused_is_undone() {
    for lag in [5, 15, 30, 50, 90, 200] {
        let host = Host::new(2);
        let bid = host.vast.rent(1, Class::Interruptible).expect("a renter");
        let coordinator = host.start();
        host.tick(&coordinator, 1);
        host.vast.fault(|faults| {
            faults.takes_bids_first = true;
            faults.loses_create_answer = true;
            faults.list_lag = Duration::from_secs(lag);
        });
        // There is nothing to make a second one from.
        host.vast
            .after_offers(|vast| vast.fault(|faults| faults.least_offer = 9));
        let asked = coordinator.create_hold(&cdaq(), &request("a", &[0]));
        assert!(asked.is_err(), "{lag}");
        // One that shows in time is undone at once.
        assert_eq!(host.vast.is_running(bid), lag <= 15, "{lag}");
        host.vast.fault(|faults| faults.least_offer = 1);
        if lag == 50 {
            let more = coordinator.create_hold(&cdaq(), &request("b", &[0]));
            assert!(more.is_err());
            assert_eq!(host.creates(), 1);
        }
        host.tick(&coordinator, 60);
        let said = host.trouble();
        assert!(host.vast.is_running(bid), "{lag}: {said}");
        assert_eq!(host.blocks(), 0, "{lag}: {said}");
    }
}

/// An answer can be wrong. What Vast never listed here with this machine's label
/// may be anyone's.
#[test]
fn an_instance_that_was_never_listed_here_is_not_destroyed() {
    let host = Host::new(1);
    let other = host
        .vast
        .rent_to_host(OTHER_MACHINE, &[0], Some("my own work"));
    host.vast.fault(|faults| faults.wrong_id = Some(other));
    let coordinator = host.start();
    let asked = coordinator.create_hold(&cdaq(), &request("a", &[0]));
    assert!(asked.is_err());
    host.tick(&coordinator, 30);
    assert_eq!(host.count(&format!("/instances/{other}/")), 0);
    assert!(host.vast.is_running(other));
}

/// A new process finds a renter stopped whom the last one's block paused, and
/// whom Vast is about to resume. They do not count as one who had stopped
/// before the next block.
#[test]
fn a_renter_who_is_being_resumed_is_not_paused_again_unseen() {
    let host = Host::new(2);
    let bid = host.vast.rent(1, Class::Interruptible).expect("a renter");
    host.vast.fault(|faults| {
        faults.takes_bids_first = true;
        faults.resume_lag = 8 * SECOND;
    });
    for _ in 0..3 {
        assert!(host.adapter().block(&block(&[0], 10)).is_err());
        assert!(host.vast.is_running(bid));
    }
}

/// Whoever wanted a renter to make way is gone after a restart, so a block that
/// was made for that and never proved goes too.
#[test]
fn a_block_over_a_renter_does_not_outlive_its_request() {
    let host = Host::new(2);
    let bid = host.vast.rent(1, Class::Interruptible).expect("a renter");
    host.adapter().block(&block(&[0], 10)).expect("a block");
    host.adapter().observe().expect("the second look");
    let good = host.vast.own(MACHINE)[0].0;
    host.vast.stop(bid);
    let over = format!("hostmux-4100-over-{bid}");
    host.vast.rent_to_host(MACHINE, &[1], Some(&over));
    host.clock.advance(CONTAINER_LAG);
    let adapter = host.adapter();
    assert!(adapter.observe().expect("a look").unsettled);
    adapter.unblock(&held(&[0], 10)).expect("the renter's goes");
    let left: Vec<u64> = host.vast.own(MACHINE).iter().map(|own| own.0).collect();
    assert_eq!(left, [good]);
}

/// hostmux never bids, so a bid is not its own, whatever its label says.
#[test]
fn a_bid_with_the_label_of_a_block_is_left_alone() {
    let host = Host::new(1);
    let bid = host.vast.rent_to_host(MACHINE, &[0], Some("hostmux-4100"));
    host.vast.fault(|faults| {
        faults.fields.insert(bid, json!({"is_bid": true}));
    });
    let adapter = host.adapter();
    adapter.unblock(&Block::default()).expect("nothing to do");
    assert!(host.vast.is_running(bid));
    let why = adapter.block(&block(&[0], 10)).expect_err("a rental");
    assert!(why.to_string().contains("your own instance"), "{why}");
}

/// Who had stopped before it is known although its number is not.
#[test]
fn a_block_whose_answer_was_lost_is_proved_like_any_other() {
    let host = Host::new(2);
    let bid = host.vast.rent(1, Class::Interruptible).expect("a renter");
    host.vast.stop(bid);
    host.clock.advance(CONTAINER_LAG);
    host.vast.fault(|faults| faults.loses_create_answer = true);
    host.adapter().block(&block(&[0], 10)).expect("a block");
    assert_eq!((host.creates(), host.blocks()), (1, 1));
}

/// A block that is there and leaves Vast a GPU does not count for that GPU.
#[test]
fn a_block_counts_only_for_the_gpus_that_vast_cannot_rent() {
    let host = Host::new(2);
    let adapter = host.adapter();
    let renter = host.vast.rent(1, Class::OnDemand).expect("a renter");
    adapter.block(&block(&[0], 10)).expect("a block");
    let blocked = || adapter.observe().expect("a look").blocked;
    assert_eq!(blocked(), [Double::gpu(0)].into());
    // Vast never moves a rental, so what was so while it had none left stays so.
    host.vast.end(renter);
    host.clock.advance(TICK);
    assert_eq!(blocked(), [Double::gpu(0)].into());
    host.clock.advance(CONTAINER_LAG);
    assert_eq!(blocked(), [Double::gpu(0)].into());
    assert!(host.vast.is_open(1));
}

/// The first block pauses the renter, and once that is found out a later request
/// is granted. In between, no grant is on a GPU that Vast has on offer.
#[test]
fn a_pause_that_shows_late_never_leads_to_a_grant_on_an_open_gpu() {
    for lag in 0..=10 {
        for end_lag in [0, 5, 10] {
            let host = Host::new(3);
            let coordinator = host.start();
            let bid = host.vast.rent(1, Class::Interruptible).expect("a renter");
            // This one has left, and Vast still shows them.
            let gone = host.vast.rent(2, Class::OnDemand).expect("a renter");
            host.vast.fault(|faults| {
                faults.takes_bids_first = true;
                faults.pause_lag = seconds(f64::from(lag));
                faults.end_lag = seconds(f64::from(end_lag));
            });
            host.vast.end(gone);
            if coordinator
                .create_hold(&cdaq(), &request("a", &[0]))
                .is_ok()
            {
                assert!(!host.vast.is_open(0), "{lag} {end_lag}");
            }
            host.tick(&coordinator, 3);
            assert!(host.vast.is_running(bid), "{lag} {end_lag}");
            // Vast takes idle GPUs first now, and the ten minutes are over.
            host.vast.fault(|faults| faults.takes_bids_first = false);
            host.clock.advance(Duration::from_secs(600));
            host.tick(&coordinator, 3);
            let asked = coordinator.create_hold(&cdaq(), &request("b", &[0]));
            assert!(asked.is_ok(), "{lag} {end_lag}: {asked:?}");
            assert!(!host.vast.is_open(0), "{lag} {end_lag}");
            assert!(host.vast.is_running(bid), "{lag} {end_lag}");
        }
    }
}

/// What is not known counts neither as a free GPU nor as a taken one.
#[test]
fn a_state_that_nobody_knows_is_no_proof() {
    for state in [json!("exited"), json!(null), json!("paused")] {
        let host = Host::new(2);
        let coordinator = host.start();
        let renter = host.vast.rent(1, Class::OnDemand).expect("a renter");
        host.vast.stop(renter);
        let fields = json!({"state": state});
        host.vast.fault(|faults| {
            faults.fields.insert(renter, fields);
        });
        host.clock.advance(CONTAINER_LAG);
        for gpu in [0, 1] {
            let asked = coordinator.create_hold(&cdaq(), &request(&format!("r{gpu}"), &[gpu]));
            assert!(asked.is_err(), "{state}, GPU {gpu}");
        }
        assert_eq!(host.creates(), 0, "{state}");
    }
}

/// A renter whose kind is not known may have been paused.
#[test]
fn a_renter_of_an_unknown_kind_who_stops_is_taken_for_paused() {
    let host = Host::new(2);
    let bid = host.vast.rent(1, Class::Interruptible).expect("a renter");
    host.vast.fault(|faults| {
        faults.takes_bids_first = true;
        faults.fields.insert(bid, json!({"rental_type": null}));
    });
    assert!(host.adapter().block(&block(&[0], 10)).is_err());
    assert!(host.vast.is_running(bid));
}

#[test]
fn a_renter_who_stops_by_themselves_is_not_taken_for_paused() {
    let host = Host::new(2);
    let coordinator = host.start();
    let bid = host.vast.rent(1, Class::Interruptible).expect("a renter");
    host.vast.before_create(move |vast| vast.stop(bid));
    let asked = coordinator.create_hold(&cdaq(), &request("a", &[0]));
    assert!(asked.is_err(), "nobody can tell yet");
    // They stay stopped although the block is gone, so it was not the block.
    host.clock.advance(CONTAINER_LAG);
    host.tick(&coordinator, 1);
    host.vast
        .rent(1, Class::Interruptible)
        .expect("another one");
    coordinator
        .create_hold(&cdaq(), &request("b", &[0]))
        .expect("nobody was wronged");
}

#[test]
fn an_instance_that_is_listed_twice_counts_once() {
    let host = Host::new(2);
    let coordinator = host.start();
    let renter = host.vast.rent(1, Class::OnDemand).expect("a renter");
    host.vast.fault(|faults| {
        faults.lists_twice = true;
        faults.page = 25;
    });
    coordinator
        .create_hold(&cdaq(), &request("a", &[0]))
        .expect("a hold");
    host.vast.end(renter);
    host.clock.advance(CONTAINER_LAG);
    host.tick(&coordinator, 2);
    assert!(
        !host.vast.is_open(1),
        "the GPU that came free is blocked too"
    );
}

#[test]
fn a_page_that_names_itself_as_the_next_one_is_an_error() {
    let host = Host::new(1);
    host.vast.fault(|faults| faults.repeats_page = true);
    let error = host.adapter().observe().expect_err("no end");
    assert!(error.to_string().contains("same page"), "{error}");
}

#[test]
fn a_block_that_stopped_makes_room_for_a_new_one() {
    let host = Host::new(1);
    let coordinator = host.start();
    let mut large = request("a", &[0]);
    large.disk_gb = 300;
    coordinator.create_hold(&cdaq(), &large).expect("a hold");
    let stopped = host.vast.own(MACHINE)[0].0;
    host.vast.stop(stopped);
    host.tick(&coordinator, 2);
    let own = host.vast.own(MACHINE);
    assert!(own.len() == 1 && own[0].0 != stopped, "{own:?}");
    assert!(!host.vast.is_open(0));
}

// Time.

/// Whatever pause Vast wants of one kind of request or of all, and however long
/// it takes to answer, a hold is granted, stays quiet and is released, and no
/// rental is made that is not used. `make vast-model` plays more of them.
#[test]
fn a_hold_is_granted_with_every_pause_that_vast_may_want() {
    let kinds = [
        "contracts",
        "instances",
        "offers",
        "create",
        "destroy",
        "machine",
    ];
    let kinds = kinds.map(Some).into_iter().chain([None]);
    let (intervals, latencies): (&[f64], &[f64]) = match std::env::var_os("HISTORIES") {
        Some(_) => (&[1.0, 2.0, 3.0, 4.0, 5.0, 5.5], &[0.0, 0.3, 1.0]),
        None => (&[1.0, 3.5, 5.5], &[0.0, 1.0]),
    };
    for only in kinds {
        for &interval in intervals {
            for &latency in latencies {
                let host = Host::new(1);
                host.vast.fault(|faults| {
                    faults.interval = seconds(interval);
                    faults.names_interval = true;
                    faults.only = only;
                    faults.latency = seconds(latency);
                });
                let what = format!("{only:?} every {interval} s, answers after {latency} s");
                let coordinator = host.start();
                host.tick(&coordinator, 1);
                for round in 0..2 {
                    let hold = coordinator
                        .create_hold(&cdaq(), &request(&format!("r{round}"), &[0]))
                        .unwrap_or_else(|why| panic!("{what}: {why}: {}", host.trouble()));
                    assert!(!host.vast.is_open(0), "{what}");
                    host.tick(&coordinator, 2);
                    coordinator
                        .release_hold(&cdaq(), &hold.id, None)
                        .expect("released");
                    assert_eq!(
                        (host.blocks(), host.trouble()),
                        (0, String::new()),
                        "{what}"
                    );
                    host.clock.advance(CONTAINER_LAG);
                }
                assert_eq!(host.creates(), 2, "{what}");
            }
        }
    }
}

/// No call is longer than its limit, with everything slow at once, and none
/// makes a rental that it has no time to prove.
#[test]
fn a_call_ends_in_time_when_everything_is_slow() {
    for (latency, docker) in [(0.0, 6.0), (0.4, 12.0), (1.0, 12.0), (3.9, 12.0)] {
        let host = Host::new(2);
        let bid = host.vast.rent(1, Class::Interruptible).expect("a renter");
        let adapter = host.adapter();
        host.vast.fault(|faults| {
            faults.takes_bids_first = true;
            faults.latency = seconds(latency);
            faults.slow_docker = seconds(docker);
            faults.interval = seconds(5.5);
            faults.names_interval = true;
        });
        for _ in 0..3 {
            let mut told = block(&[0], 10);
            told.displace.insert(Double::gpu(0));
            for call in [
                &(|| adapter.block(&told).is_ok()) as &dyn Fn() -> bool,
                &|| adapter.observe().is_ok(),
                &|| adapter.unblock(&block(&[0], 10)).is_ok(),
            ] {
                let start = host.clock.elapsed();
                call();
                let took = host.clock.elapsed() - start;
                assert!(took < CALL_LIMIT, "{latency} {docker}: {took:?}");
            }
        }
        adapter.unblock(&Block::default()).expect("an unblock");
        assert!(host.vast.is_running(bid), "{latency} {docker}");
    }
}

/// A look that reads Vast twice, as after a restart, leaves the time to read the
/// containers.
#[test]
fn a_look_ends_in_time() {
    for quarters in 0..16 {
        let host = Host::new(1);
        host.vast.rent_to_host(MACHINE, &[0], Some("hostmux-4100"));
        host.vast.rent_to_host(OTHER_MACHINE, &[], None);
        host.vast.fault(|faults| {
            faults.page = 1;
            faults.latency = seconds(0.25 * f64::from(quarters));
            faults.interval = seconds(5.5);
            faults.names_interval = true;
            faults.slow_docker = 12 * SECOND;
        });
        let adapter = host.adapter();
        for _ in 0..2 {
            let start = host.clock.elapsed();
            let _ = adapter.observe();
            let took = host.clock.elapsed() - start;
            assert!(took < CALL_LIMIT, "{quarters} quarters: {took:?}");
        }
    }
}

/// A block that there is no time to prove is not made. So whenever a call fails
/// for want of time alone, it has made nothing.
#[test]
fn nothing_is_made_without_the_time_to_prove_it() {
    let mut refused = 0;
    for quarters in 0..16 {
        for interval in [0.0, 3.0, 5.5] {
            let host = Host::new(1);
            let adapter = host.adapter();
            host.vast.fault(|faults| {
                faults.latency = seconds(0.25 * f64::from(quarters));
                faults.interval = seconds(interval);
                faults.names_interval = true;
            });
            // What the calls before it needed is known.
            let _ = adapter.observe();
            if adapter.block(&block(&[0], 10)).is_err() {
                refused += 1;
                assert_eq!(host.creates(), 0, "{quarters} quarters, {interval} s");
            }
        }
    }
    assert!(refused > 3, "{refused}");
}

#[test]
fn a_pause_that_vast_names_once_is_not_kept_for_ever() {
    for named in [5.0, 30.0] {
        let host = Host::new(1);
        let adapter = host.adapter();
        host.vast.fault(|faults| {
            faults.interval = seconds(named);
            faults.names_interval = true;
        });
        // Every later look at the machine has to wait.
        adapter.health().expect("the first");
        let _ = adapter.health();
        host.vast.fault(|faults| faults.interval = Duration::ZERO);
        host.clock.advance(700 * SECOND);
        adapter.health().expect("well again");
        let start = host.clock.elapsed();
        adapter.health().expect("and at its old pace");
        assert!(host.clock.elapsed() - start < 2 * SECOND, "{named}");
    }
}

/// How often Vast is asked in half an hour in which nothing can be done.
#[test]
fn what_cannot_be_done_is_tried_less_and_less_often() {
    for why in ["disk", "offers", "searches"] {
        let host = Host::new(2);
        let coordinator = host.start();
        coordinator
            .create_hold(&cdaq(), &request("a", &[0]))
            .expect("a hold");
        for (id, ..) in host.vast.own(MACHINE) {
            host.vast.end(id);
        }
        match why {
            "disk" => host.vast.set_disk(5.0),
            "offers" => host.vast.fault(|faults| faults.least_offer = 3),
            _ => host.vast.fault(|faults| faults.has_no_searches = true),
        }
        let before = (host.count("bundles"), host.creates());
        host.tick(&coordinator, 360);
        assert!(host.count("bundles") - before.0 < 30, "{why}");
        assert_eq!(host.creates(), before.1, "{why}");
        // Whatever changes is worth a try at once.
        host.vast.set_disk(500.0);
        host.vast.fault(|faults| {
            faults.least_offer = 1;
            faults.has_no_searches = false;
        });
        host.tick(&coordinator, 30);
        assert!(!host.vast.is_open(0), "{why}");
    }
}

/// Renters are still seen, and what is held stays so.
#[test]
fn a_search_quota_that_is_used_up_hides_no_renter() {
    let host = Host::new(2);
    host.vast.fault(|faults| faults.has_no_searches = true);
    let coordinator = host.start();
    host.vast.rent(1, Class::OnDemand).expect("a renter");
    host.tick(&coordinator, 1);
    let gpus = coordinator.view(&cdaq()).gpus.expect("the GPUs");
    assert!(gpus[0].available && !gpus[1].available);
    assert_eq!(host.trouble(), "");
    let start = host.clock.elapsed();
    let refused = coordinator.create_hold(&cdaq(), &request("a", &[0]));
    assert_eq!(refused.err(), Some(Refusal::BlockUnconfirmed));
    assert!(host.clock.elapsed() - start < 15 * SECOND, "at once");
    assert!(host.trouble().contains("search_quota_exceeded"));
}

#[test]
fn a_machine_whose_offers_are_cut_up_is_blocked_whole() {
    for (gpus, rented) in [(4, 1), (8, 0), (8, 1)] {
        let host = Host::new(gpus);
        host.vast.fault(|faults| {
            faults.offers_are_cut = true;
            faults.latency = seconds(0.25);
        });
        for slot in 0..rented {
            host.vast.rent(gpus - 1 - slot, Class::OnDemand);
        }
        let coordinator = host.start();
        let asked = coordinator.create_hold(&cdaq(), &request("a", &[0]));
        assert!(asked.is_ok(), "{gpus} {rented}: {}", host.trouble());
        assert!((0..gpus).all(|slot| !host.vast.is_open(slot)));
        let least = (gpus - rented).count_ones() as usize;
        assert_eq!((host.creates(), host.blocks()), (least, least));
    }
}

/// With too little time for all of them in one call, each call adds to what the
/// last one left while someone has a GPU. Otherwise none is made, or each
/// request that is refused would make and destroy some. How long a pause Vast
/// wants shows only once one was too short, so the first try may be in vain.
#[test]
fn a_block_in_several_parts_is_made_or_not_begun() {
    for has_hold in [true, false] {
        let host = Host::new(8);
        host.vast.rent(7, Class::OnDemand).expect("a renter");
        let adapter = host.adapter();
        host.vast.fault(|faults| {
            faults.offers_are_cut = true;
            faults.latency = SECOND;
            faults.interval = seconds(5.5);
            faults.names_interval = true;
        });
        let wanted = if has_hold { held } else { block };
        assert!(adapter.block(&wanted(&[0], 10)).is_err());
        if !has_hold {
            // As the coordinator does after a refusal.
            adapter.unblock(&Block::default()).expect("an unblock");
        }
        let first = host.creates();
        for _ in 0..12 {
            let _ = adapter.block(&wanted(&[0], 10));
            host.clock.advance(CONTAINER_LAG);
        }
        let expected = if has_hold { (3, 3) } else { (first, 0) };
        assert_eq!((host.creates(), host.blocks()), expected);
        match adapter.block(&wanted(&[0], 10)) {
            Ok(()) => assert!(has_hold),
            Err(why) => assert!(!has_hold && why.to_string().contains("in 3 parts"), "{why}"),
        }
    }
}

/// The same through the coordinator, at every pace.
#[test]
fn a_request_that_needs_several_parts_leaves_nothing_in_vain() {
    let mut granted = 0;
    for (gpus, interval) in [(4, 1.5), (4, 3.5), (4, 5.5), (8, 1.5), (8, 3.0), (8, 5.5)] {
        for latency in [0.25, 1.0] {
            let host = Host::new(gpus);
            host.vast.rent(gpus - 1, Class::OnDemand).expect("a renter");
            host.vast.fault(|faults| {
                faults.offers_are_cut = true;
                faults.latency = seconds(latency);
                faults.interval = seconds(interval);
                faults.names_interval = true;
            });
            let coordinator = host.start();
            host.tick(&coordinator, 2);
            let what = format!("{gpus} GPUs, {interval} s, {latency} s");
            let (mut is_granted, mut first) = (false, 0);
            for round in 0..6 {
                let wanted = request(&format!("r{round}"), &[0]);
                is_granted = coordinator.create_hold(&cdaq(), &wanted).is_ok();
                if is_granted {
                    break;
                }
                if round == 0 {
                    first = host.creates();
                }
                host.tick(&coordinator, 6);
            }
            granted += u32::from(is_granted);
            let least = (gpus - 1).count_ones() as usize;
            let made = if is_granted { least } else { 0 };
            assert!(first <= least, "{what}: {first}");
            let most = first + made;
            assert!(
                host.creates() <= most,
                "{what}: {} of {most}",
                host.creates()
            );
            if !is_granted {
                assert_eq!(host.blocks(), 0, "{what}");
            }
        }
    }
    assert!(granted >= 6, "{granted}");
}

/// A block that Vast takes, refuses or leaves without an answer again and again
/// is asked for less and less often.
#[test]
fn a_create_that_fails_is_not_tried_at_every_look() {
    for status in [500, 400] {
        let host = Host::new(2);
        let coordinator = host.start();
        coordinator
            .create_hold(&cdaq(), &request("a", &[0]))
            .expect("a hold");
        for (id, ..) in host.vast.own(MACHINE) {
            host.vast.end(id);
        }
        host.vast
            .fault(|faults| faults.create_status = Some(status));
        let before = host.creates();
        host.tick(&coordinator, 360);
        let tried = host.creates() - before;
        assert!((3..70).contains(&tried), "{status}: {tried}");
        host.vast.fault(|faults| faults.create_status = None);
        host.tick(&coordinator, 30);
        assert!(!host.vast.is_open(0), "{status}");
    }
}

#[test]
fn the_first_block_leaves_disk_for_the_others() {
    let host = Host::new(3);
    host.vast.set_disk(500.0);
    host.vast.fault(|faults| faults.offers_are_cut = true);
    host.adapter().block(&block(&[0], 300)).expect("a block");
    let disk: Vec<f64> = host.vast.own(MACHINE).iter().map(|own| own.3).collect();
    assert_eq!(disk, [490.0, 10.0]);
}

/// Vast lists 25 instances on a page. With too many of them no block could be
/// proved in time, so none is made.
#[test]
fn an_account_with_many_instances_works_or_is_told_why_not() {
    for (others, works) in [(60, true), (100, true), (1000, false)] {
        let host = Host::new(1);
        for _ in 0..others {
            host.vast.rent_to_host(OTHER_MACHINE, &[], None);
        }
        host.vast.fault(|faults| {
            faults.page = 25;
            faults.latency = seconds(0.25);
        });
        let asked = host.adapter().block(&block(&[0], 10));
        assert_eq!(asked.is_ok(), works, "{others}: {asked:?}");
        assert_eq!(host.creates(), usize::from(works));
        if let Err(why) = asked {
            assert!(
                why.to_string().contains("instances fill more than"),
                "{why}"
            );
        }
    }
}

// The key.

#[test]
fn a_key_is_checked_for_what_it_lacks() {
    let host = Host::new(1);
    let report = host.adapter().check_key().expect("a report");
    assert_eq!(
        (report.pricing, report.blocking),
        (Verdict::Cannot, Verdict::Can)
    );
    host.adapter().health().expect("a key that is right");

    let weak = "invented-key-that-only-reads";
    host.vast.set_key(weak, &["instance_read", "misc"]);
    let error = host
        .adapter_with(weak)
        .check_key()
        .expect_err("it is blind");
    assert!(matches!(&error, AdapterError::Denied(why) if why.contains("lacks the machine_read")));
    host.vast
        .set_key(weak, &["machine_read", "instance_read", "misc"]);
    let report = host.adapter_with(weak).check_key().expect("a report");
    assert_eq!(report.blocking, Verdict::Cannot);
    let error = host.adapter_with(weak).health();
    let error = error.expect_err("it cannot block");
    assert!(matches!(&error, AdapterError::Denied(why) if why.contains("lacks instance_write")));

    let unknown = host.adapter_with("invented-key-nobody-has").check_key();
    assert!(matches!(unknown, Err(AdapterError::Denied(_))));
    assert_eq!((host.creates(), host.blocks()), (0, 0));
}

/// The two calls that ask what the key may do are each sent once in the life of
/// a process, whatever comes back but a 429, the price first, and the second not
/// at all for a key that is refused after the first. Only the answers that were
/// measured count.
#[test]
fn a_key_is_asked_about_once_whatever_vast_answers() {
    let strong = "invented-key-that-may-do-all";
    let all = [
        "machine_read",
        "instance_read",
        "instance_write",
        "misc",
        "machine_write",
    ];
    let lacks = "Your key lacks the machine_write permission group";
    type Answer = Option<(u16, &'static str)>;
    let cases: [(Answer, Answer, usize, &str); 15] = [
        (None, None, 1, "the key can list"),
        (
            Some((422, "No such machine id")),
            None,
            1,
            "the key can list",
        ),
        (
            Some((200, "done")),
            None,
            1,
            "did not say whether the key can list",
        ),
        (Some((400, "no such machine")), None, 1, "did not say"),
        (Some((403, lacks)), None, 1, "did not say"),
        (Some((401, "Authorization Error")), None, 1, "did not say"),
        (
            Some((401, "Your key lacks the user_write permission group")),
            None,
            1,
            "did not say",
        ),
        (
            Some((429, "API requests too frequent")),
            None,
            4,
            "did not say",
        ),
        (Some((503, "oops")), None, 1, "did not say"),
        (Some((401, lacks)), None, 2, ""),
        (Some((401, lacks)), Some((404, "no_such_instance")), 2, ""),
        (
            Some((401, lacks)),
            Some((403, "not yours")),
            2,
            "can make and remove",
        ),
        (
            Some((401, lacks)),
            Some((429, "endpoint threshold=1.0")),
            5,
            "can make and remove",
        ),
        (
            Some((401, lacks)),
            Some((500, "oops")),
            2,
            "can make and remove",
        ),
        (
            Some((401, lacks)),
            Some((401, "Authorization Error")),
            2,
            "can make and remove",
        ),
    ];
    for (price, nothing, asked, says) in cases {
        let host = Host::new(1);
        host.vast.set_key(strong, &all);
        host.vast.fault(|faults| {
            faults.price_answer = price;
            faults.nothing_answer = nothing;
        });
        let adapter = host.adapter_with(strong);
        for _ in 0..30 {
            match adapter.health() {
                Ok(()) => assert_eq!(says, "", "{price:?} {nothing:?}"),
                Err(AdapterError::Denied(why)) => {
                    assert!(!says.is_empty() && why.contains(says), "{why}");
                    assert!(why.contains("start the coordinator again") || why.contains("Start"));
                }
                Err(error) => panic!("{error}"),
            }
            host.clock.advance(TICK);
        }
        let _ = adapter.check_key();
        assert_eq!(host.count("/0/"), asked, "{price:?} {nothing:?}");
    }
}

/// No answer is an answer too. But while Vast is out of reach, nothing is asked.
#[test]
fn a_question_about_the_key_that_gets_no_answer_is_not_sent_again() {
    let host = Host::new(1);
    let adapter = host.adapter();
    host.vast.fault(|faults| faults.status = Some(503));
    for _ in 0..5 {
        assert!(matches!(
            adapter.health(),
            Err(AdapterError::Unreachable(_))
        ));
        host.clock.advance(TICK);
    }
    assert_eq!(host.count("/0/"), 0);
    host.vast.fault(|faults| {
        faults.status = None;
        // The machine is heard of, and the connection of the question breaks.
        faults.dies_after = Some(1);
    });
    assert!(matches!(adapter.health(), Err(AdapterError::Denied(_))));
    host.vast.fault(|faults| faults.dies_after = None);
    for _ in 0..5 {
        assert!(matches!(adapter.health(), Err(AdapterError::Denied(_))));
    }
    assert_eq!(host.count("/0/"), 0, "the double heard none");
    host.adapter().health().expect("after a new start");
}

/// With a key that is not taken nothing is granted. What an earlier process left
/// is undone all the same, also if the first look misses it.
#[test]
fn a_renter_is_resumed_although_the_key_is_not_taken() {
    let host = Host::new(2);
    let bid = host.vast.rent(1, Class::Interruptible).expect("a renter");
    host.vast.fault(|faults| {
        faults.takes_bids_first = true;
        faults.refuses_destroy = Some(503);
    });
    let coordinator = host.start();
    let asked = coordinator.create_hold(&cdaq(), &request("a", &[0]));
    assert!(asked.is_err() && !host.vast.is_running(bid));
    drop(coordinator);
    host.vast.fault(|faults| {
        faults.refuses_destroy = None;
        faults.nothing_answer = Some((503, "oops"));
        faults.odd = vec![Odd {
            list: "instances",
            id: None,
            fields: None,
            after: 0,
        }];
    });
    let coordinator = host.start();
    host.tick(&coordinator, 3);
    assert!(host.vast.is_running(bid), "{}", host.trouble());
    assert_eq!(host.blocks(), 0);
    let asked = coordinator.create_hold(&cdaq(), &request("b", &[0]));
    assert_eq!(asked.err(), Some(Refusal::MarketplaceUnavailable));
}

// A GPU that someone has is covered before anything else is settled.

/// A hold on GPU 0 beside a renter on GPU 1, whose block somebody took away.
fn a_hold_without_its_block(class: Class) -> (Host, Coordinator, u64) {
    let host = Host::new(2);
    let renter = host.vast.rent(1, class).expect("a renter");
    host.clock.advance(CONTAINER_LAG);
    let coordinator = host.start();
    coordinator
        .create_hold(&cdaq(), &request("a", &[0]))
        .expect("a hold");
    host.tick(&coordinator, 6);
    host.take_blocks_away();
    (host, coordinator, renter)
}

/// Where Vast puts the new block on a renter, it stays until the GPU that
/// someone has is blocked too. Then it goes, and the renter runs again.
#[test]
fn a_block_that_lands_on_a_renter_does_not_leave_a_held_gpu_open() {
    for has_docker in [true, false] {
        let (host, coordinator, bid) = a_hold_without_its_block(Class::Interruptible);
        host.vast.fault(|faults| {
            faults.takes_bids_first = true;
            faults.loses_containers = !has_docker;
        });
        let open = host.looks_open(&coordinator, 40);
        let said = host.trouble();
        assert!(open <= 6, "{has_docker}: {open} looks; {said}");
        assert!(!host.vast.is_open(0));
        assert!(host.creates() <= 3, "{}", host.creates());
        // Without Docker nothing says which of the two is on the renter's GPU.
        assert_eq!(host.vast.is_running(bid), has_docker, "{said}");
        assert!(has_docker || said.contains(&bid.to_string()), "{said}");
    }
}

/// The same with a renter on every other GPU, and pauses that show late: until
/// then a block and the renter it paused both seem to have a GPU. Every block
/// stays until the right one is there.
#[test]
fn a_held_gpu_is_covered_although_each_block_lands_on_a_renter_first() {
    let host = Host::new(4);
    let mut bids = Vec::new();
    for slot in 1..4 {
        bids.extend(host.vast.rent(slot, Class::Interruptible));
    }
    host.clock.advance(CONTAINER_LAG);
    let coordinator = host.start();
    coordinator
        .create_hold(&cdaq(), &request("a", &[0]))
        .expect("a hold");
    host.tick(&coordinator, 6);
    host.take_blocks_away();
    host.vast.fault(|faults| {
        faults.takes_bids_first = true;
        faults.pause_lag = seconds(7.5);
    });
    let open = host.looks_open(&coordinator, 40);
    assert!(open <= 12, "{open} looks; {}", host.trouble());
    assert!(!host.vast.is_open(0));
    for bid in bids {
        assert!(host.vast.is_running(bid), "{}", host.trouble());
    }
}

/// Of a renter with two GPUs, one goes to a block by mistake, and the next block
/// takes the other. When the first one has gone, they still cannot run, because of
/// the second. They are not forgotten: nobody else is given a GPU, the host hears
/// who it is, and they run again after the hold.
#[test]
fn a_renter_with_two_gpus_is_not_forgotten_behind_a_second_block() {
    for has_docker in [true, false] {
        for how in ["destroyed", "taken away", "a new start"] {
            let host = Host::new(3);
            let bid = host.vast.rent_all(&[1, 2], Class::Interruptible);
            let bid = bid.expect("a renter");
            host.clock.advance(CONTAINER_LAG);
            let mut coordinator = host.start();
            let hold = coordinator
                .create_hold(&cdaq(), &request("a", &[0]))
                .expect("a hold");
            host.tick(&coordinator, 6);
            host.take_blocks_away();
            host.vast.fault(|faults| {
                faults.takes_bids_first = true;
                faults.loses_containers = !has_docker;
                faults.refuses_destroy = (how != "destroyed").then_some(503);
            });
            host.tick(&coordinator, 16);
            host.vast.fault(|faults| faults.takes_bids_first = false);
            if how != "destroyed" {
                let own = host.vast.own(MACHINE);
                assert_eq!(own.len(), 2, "{own:?}");
                host.vast.take_away(own[0].0);
                host.tick(&coordinator, 8);
                host.vast.fault(|faults| faults.refuses_destroy = None);
            }
            if how == "a new start" {
                drop(coordinator);
                coordinator = host.start();
            }
            host.tick(&coordinator, 60);
            let what = format!("{how}, Docker {has_docker}: {}", host.told());
            assert!(
                !host.vast.is_open(0) && !host.vast.is_running(bid),
                "{what}"
            );
            assert!(
                what.contains(&format!("contract {bid} does not run")),
                "{what}"
            );
            let status = coordinator.view(&Caller::Host).status;
            assert!(!status.can_take_holds, "{what}");
            coordinator
                .release_hold(&cdaq(), &hold.id, None)
                .expect("a release");
            host.tick(&coordinator, 6);
            assert!(host.vast.is_running(bid), "{what}");
        }
    }
}

/// A block paused a renter with two GPUs by mistake, and before it has gone,
/// someone rents one of the two. The next block is on the other. When that someone
/// leaves, the block is all that keeps the renter from running.
#[test]
fn a_renter_who_was_paused_is_not_forgotten_behind_another_renter() {
    let host = Host::new(3);
    let bid = host.vast.rent_all(&[1, 2], Class::Interruptible);
    let bid = bid.expect("a renter");
    host.clock.advance(CONTAINER_LAG);
    let coordinator = host.start();
    let hold = coordinator
        .create_hold(&cdaq(), &request("a", &[0]))
        .expect("a hold");
    // Someone on demand takes one of them, which pauses the bid, and the GPU that
    // is left over gets a block.
    let other = host.vast.rent_through(1, Class::OnDemand);
    host.vast.pause(bid);
    host.tick(&coordinator, 20);
    assert!(!host.vast.is_open(2), "{}", host.told());
    assert!(coordinator.view(&Caller::Host).status.can_take_holds);
    host.vast.end(other);
    host.tick(&coordinator, 60);
    let is_told = host.told().contains(&format!("ontract {bid} does not run"));
    assert!(host.vast.is_running(bid) || is_told, "{}", host.told());
    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("a release");
    host.tick(&coordinator, 6);
    assert!(host.vast.is_running(bid), "{}", host.told());
}

/// The first block landed on a renter's GPU. It stays until the second is there, or
/// Vast would put that one there again.
#[test]
fn a_wrong_block_stays_while_a_held_gpu_is_open() {
    let host = Host::new(2);
    let bid = host.vast.rent(1, Class::Interruptible).expect("a renter");
    host.clock.advance(CONTAINER_LAG);
    host.vast.fault(|faults| faults.takes_bids_first = true);
    let adapter = host.adapter();
    let keep = held(&[0], 10);
    adapter.block(&keep).expect_err("no time for a second one");
    let wrong = host.vast.own(MACHINE)[0].0;
    host.clock.advance(CONTAINER_LAG);
    adapter.observe().expect("a look");
    let why = adapter.unblock(&keep).expect_err("a doubt").to_string();
    assert!(
        why.contains("until every GPU that someone has is blocked"),
        "{why}"
    );
    assert!(host.vast.is_running(wrong));
    // Then the held GPU is covered, the wrong block goes, and they run again.
    for _ in 0..12 {
        let _ = adapter.block(&keep);
        let _ = adapter.observe();
        host.clock.advance(TICK);
    }
    assert!(!host.vast.is_open(0) && host.vast.is_running(bid));
}

#[test]
fn a_create_without_a_clear_answer_does_not_leave_a_held_gpu_open() {
    for answer in ["503", "lost", "never listed"] {
        let (host, coordinator, _) = a_hold_without_its_block(Class::OnDemand);
        match answer {
            "503" => host.vast.fault(|faults| faults.create_status = Some(503)),
            // Neither is there: the answer names nothing, and what was made goes.
            _ => host.vast.fault(|faults| {
                faults.loses_create_answer = answer == "lost";
                faults.wrong_id = Some(99);
            }),
        }
        let double = host.vast.machine();
        host.vast.before_create(move |vast| {
            vast.after_instances(move |_| {
                for (id, ..) in double.own(MACHINE) {
                    double.end(id);
                }
                double.fault(|faults| (faults.create_status, faults.wrong_id) = (None, None));
            });
        });
        let open = host.looks_open(&coordinator, 30);
        assert!(open <= 5, "{answer}: {open} looks; {}", host.trouble());
        assert!(!host.vast.is_open(0) && host.creates() <= 4, "{answer}");
    }
}

/// Without a list that shows them, blocks do not pile up.
#[test]
fn blocks_that_vast_never_lists_do_not_pile_up() {
    let host = Host::new(1);
    let adapter = host.adapter();
    host.vast.fault(|faults| {
        faults.hides_instances = true;
        faults.loses_containers = true;
    });
    let mut said = String::new();
    let mut made = Vec::new();
    for _ in 0..240 {
        let before = host.creates();
        if let Err(why) = adapter.block(&held(&[0], 10)) {
            said += &format!("{why}\n");
        }
        let now = host.clock.elapsed();
        made.extend((before..host.creates()).map(|_| now));
        // As if each went at once, or Vast would have none left to give.
        host.take_blocks_away();
        host.clock.advance(TICK);
    }
    // Three in a row, and the next ones once those are given up.
    let within = |at: Duration| {
        made.iter()
            .filter(move |it| (at..at + 240 * SECOND).contains(it))
    };
    assert!(made.iter().all(|at| within(*at).count() <= 3), "{made:?}");
    assert!(made.len() > 6, "{made:?}");
    assert!(said.contains("listed none of them"), "{said}");
    assert!(said.contains("instance_read"), "{said}");
}

/// The next one is made once those are given up, and the host hears that the GPU
/// is on offer until then.
#[test]
fn a_held_gpu_is_covered_again_after_three_blocks_that_were_never_listed() {
    let (host, coordinator, _) = a_hold_without_its_block(Class::OnDemand);
    let before = host.creates();
    host.vast.fault(|faults| faults.makes_nothing = 3);
    host.tick(&coordinator, 20);
    assert_eq!(
        (host.vast.is_open(0), host.creates()),
        (true, before + 3),
        "{}",
        host.told()
    );
    let said = host.told();
    let what = "is on offer on Vast, so a second renter can get it, and no block is made";
    assert_eq!(said.matches(what).count(), 1, "{said}");
    assert!(!coordinator.view(&Caller::Host).status.can_take_holds);
    host.tick(&coordinator, 60);
    assert!(!host.vast.is_open(0), "{}", host.told());
    host.tick(&coordinator, 30);
    assert!(coordinator.view(&Caller::Host).status.can_take_holds);
}

/// The same with nothing held: whoever is told that holds can be taken gets one.
#[test]
fn holds_are_granted_again_after_blocks_that_were_never_listed() {
    let host = Host::new(1);
    let coordinator = host.start();
    host.vast.fault(|faults| faults.makes_nothing = 5);
    let mut granted = 0;
    for round in 0..40 {
        let can = coordinator.view(&Caller::Host).status.can_take_holds;
        let is_listing = host.vast.faults().makes_nothing == 0;
        let asked = coordinator.create_hold(&cdaq(), &request(&format!("r{round}"), &[0]));
        if can && is_listing {
            let hold = asked.unwrap_or_else(|why| panic!("{round}: {why}: {}", host.told()));
            granted += 1;
            coordinator
                .release_hold(&cdaq(), &hold.id, None)
                .expect("a release");
        }
        host.tick(&coordinator, 13);
    }
    assert!(granted > 5, "{granted}: {}", host.told());
}

/// A block was never listed, and a renter has stopped since. Nobody can tell
/// whether that was their own doing. After some minutes they are named, and holds
/// are granted again.
#[test]
fn a_renter_who_stopped_beside_a_block_that_was_never_listed_is_named() {
    let host = Host::new(2);
    let bid = host.vast.rent(1, Class::Interruptible).expect("a renter");
    host.clock.advance(CONTAINER_LAG);
    let coordinator = host.start();
    host.vast.fault(|faults| faults.makes_nothing = 1);
    let asked = coordinator.create_hold(&cdaq(), &request("a", &[0]));
    assert!(asked.is_err());
    host.vast.stop(bid);
    host.tick(&coordinator, 70);
    let said = host.told();
    assert!(
        said.contains(&format!("Contract {bid} does not run")) && said.contains("is given up"),
        "{said}"
    );
    coordinator
        .create_hold(&cdaq(), &request("b", &[0]))
        .unwrap_or_else(|why| panic!("{why}: {}", host.told()));
}

/// The state that a block was asked for in cannot be written down, and the GPU
/// that someone has is on offer all the while.
#[test]
fn a_held_gpu_is_covered_although_nothing_can_be_written_down() {
    let (host, coordinator, _) = a_hold_without_its_block(Class::OnDemand);
    let in_the_way = host.proofs.with_extension("json.new");
    std::fs::create_dir(&in_the_way).expect("a directory in the way");
    let open = host.looks_open(&coordinator, 10);
    // What it says is of the block before, and a new process would believe it.
    assert!(!host.proofs.exists());
    std::fs::remove_dir(&in_the_way).expect("it was there");
    let said = host.trouble();
    assert!(
        open <= 2 && said.contains("cannot be written"),
        "{open}: {said}"
    );
}

/// The disk that its renter needs is gone, and the GPU is covered all the same.
#[test]
fn a_held_gpu_is_covered_with_less_disk_than_it_needs() {
    let host = Host::new(1);
    let coordinator = host.start();
    let mut wanted = request("a", &[0]);
    wanted.disk_gb = 100;
    coordinator.create_hold(&cdaq(), &wanted).expect("a hold");
    host.take_blocks_away();
    host.vast.set_disk(40.0);
    let open = host.looks_open(&coordinator, 10);
    let said = host.trouble();
    assert!(open <= 4 && !host.vast.is_open(0), "{open}: {said}");
    assert!(said.contains("100 GB are needed"), "{said}");
}

/// A block that stopped has no GPU and keeps its disk. The call that needs it
/// takes it, and leaves the GPU open no longer than that.
#[test]
fn a_stopped_block_makes_room_in_the_same_call() {
    let host = Host::new(1);
    let stopped = host.vast.rent_to_host(MACHINE, &[0], Some("hostmux-4100"));
    host.vast.stop(stopped);
    host.vast.set_disk(15.0);
    let _ = host.adapter().block(&held(&[0], 10));
    assert!(!host.vast.is_open(0) && !host.vast.is_running(stopped));
    assert_eq!(host.blocks(), 1);
}

#[test]
fn a_block_that_stopped_gives_its_disk_to_the_one_that_is_needed() {
    let (host, coordinator, _) = a_hold_without_its_block(Class::OnDemand);
    let stopped = host.vast.rent_to_host(MACHINE, &[0], Some("hostmux-4100"));
    host.vast.stop(stopped);
    // The renter and the stopped block leave less than a block takes.
    host.vast.set_disk(35.0);
    let open = host.looks_open(&coordinator, 12);
    assert!(open <= 5 && !host.vast.is_open(0), "{open}");
}

// One more look before each create.

/// A renter who had stopped starts again while a block is being prepared. They
/// are seen, so if the block pauses them it is found out and goes.
#[test]
fn a_renter_who_starts_again_before_the_last_look_is_not_paused_unseen() {
    for bids_first in [true, false] {
        for parts in [1, 2] {
            let gpus = if parts == 1 { 2 } else { 4 };
            let host = Host::new(gpus);
            let coordinator = host.start();
            let bid = host
                .vast
                .rent(gpus - 1, Class::Interruptible)
                .expect("a renter");
            if parts == 2 {
                host.vast.rent(2, Class::OnDemand).expect("a renter");
            }
            host.vast.stop(bid);
            host.clock.advance(CONTAINER_LAG);
            host.tick(&coordinator, 8);
            host.vast.fault(|faults| {
                faults.takes_bids_first = bids_first;
                faults.offers_are_cut = true;
            });
            let begin = move |vast: &Double| assert!(vast.begin(bid));
            host.vast.after_offers(move |vast| match parts {
                1 => begin(vast),
                // Between the two parts of one block.
                _ => vast.after_offers(begin),
            });
            let _ = coordinator.create_hold(&cdaq(), &request("a", &[0]));
            host.tick(&coordinator, 12);
            let what = format!("bids first {bids_first}, {parts}: {}", host.trouble());
            // Nothing is made on what was so before: a block for their GPU too.
            assert!(bids_first || host.vast.pauses() == 0, "{what}");
            assert!(host.vast.is_running(bid), "{what}");
        }
    }
}

/// What is left, and the page on Vast says so: who starts again after that look
/// is paused as if they had stopped before, and waits until the block goes.
#[test]
fn a_renter_who_starts_again_after_the_last_look_waits_for_the_block_to_go() {
    let host = Host::new(2);
    let coordinator = host.start();
    let bid = host.vast.rent(1, Class::Interruptible).expect("a renter");
    host.vast.stop(bid);
    host.clock.advance(CONTAINER_LAG);
    host.tick(&coordinator, 8);
    host.vast.fault(|faults| faults.takes_bids_first = true);
    host.vast
        .before_create(move |vast| assert!(vast.begin(bid)));
    // Vast has GPU 0 left besides, which a second block takes.
    let hold = coordinator
        .create_hold(&cdaq(), &request("a", &[0]))
        .expect("nothing shows it");
    assert!(!host.vast.is_open(0));
    host.tick(&coordinator, 60);
    assert_eq!((host.vast.paused(), host.told().as_str()), (vec![bid], ""));
    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("a release");
    host.tick(&coordinator, 4);
    assert!(host.vast.is_running(bid));
}

/// A last look that fails, or that shows other renters, is no ground for a
/// block. Only a GPU that someone has is covered all the same, and then nobody
/// counts as one who had stopped.
#[test]
fn a_last_look_that_fails_makes_no_block_unless_a_held_gpu_is_open() {
    let host = Host::new(2);
    let coordinator = host.start();
    let fail = |vast: &Double| vast.fault(|faults| faults.is_truncated = true);
    host.vast.after_offers(fail);
    let asked = coordinator.create_hold(&cdaq(), &request("a", &[0]));
    assert!(asked.is_err() && host.creates() == 0, "{asked:?}");

    let (host, coordinator, bid) = a_hold_without_its_block(Class::Interruptible);
    let before = host.creates();
    host.vast.stop(bid);
    host.clock.advance(CONTAINER_LAG);
    host.vast.fault(|faults| faults.loses_containers = true);
    host.vast.after_offers(fail);
    host.vast
        .before_create(|vast| vast.fault(|faults| faults.is_truncated = false));
    let open = host.looks_open(&coordinator, 6);
    let said = host.trouble();
    assert!(open <= 2 && host.creates() == before + 1, "{open}: {said}");
    assert!(
        said.contains(&format!("contract {bid} does not run")),
        "{said}"
    );
}

/// Vast wants a pause before the create. Someone starts again during it, after the
/// look that came before the request that was refused.
#[test]
fn a_create_that_came_too_soon_is_sent_again_only_after_another_look() {
    for wait in [2, 5, 12] {
        let host = Host::new(2);
        let coordinator = host.start();
        let bid = host.vast.rent(1, Class::Interruptible).expect("a renter");
        host.vast.stop(bid);
        host.clock.advance(CONTAINER_LAG);
        host.tick(&coordinator, 8);
        host.vast.fault(|faults| {
            faults.takes_bids_first = true;
            faults.too_soon = (1, wait);
        });
        let begin = begin_after_a_create(&host, bid);
        let _ = coordinator.create_hold(&cdaq(), &request("a", &[0]));
        assert!(*begin.lock().expect("whether they began"), "{wait}");
        host.tick(&coordinator, 12);
        assert!(host.vast.is_running(bid), "{wait}: {}", host.trouble());
    }
}

/// The renter starts again in the first pause after the next create.
fn begin_after_a_create(host: &Host, bid: u64) -> Arc<Mutex<bool>> {
    begin_after(host, "/asks/".to_owned(), bid)
}

/// A rental that stopped starts again in the first pause after a request with this
/// in its path.
fn begin_after(host: &Host, part: String, id: u64) -> Arc<Mutex<bool>> {
    type Begun = Arc<Mutex<bool>>;
    fn wait(vast: Arc<Double>, clock: Arc<ManualClock>, part: String, id: u64, begun: Begun) {
        let next = clock.clone();
        clock.during_sleep(move || {
            let log = vast.log();
            match log.iter().any(|(_, path)| path.contains(&part)) {
                true => *begun.lock().expect("whether they began") = vast.begin(id),
                false => wait(vast, next, part, id, begun),
            }
        });
    }
    let begun = Arc::new(Mutex::new(false));
    let (vast, clock) = (host.vast.machine(), host.clock.clone());
    wait(vast, clock, part, id, begun.clone());
    begun
}

/// A wait that Vast names is kept, however long: nothing of its kind is sent.
#[test]
fn a_long_wait_that_vast_names_is_kept() {
    let host = Host::new(1);
    let coordinator = host.start();
    host.vast.fault(|faults| faults.too_soon = (1, 90));
    let asked = coordinator.create_hold(&cdaq(), &request("a", &[0]));
    assert!(asked.is_err());
    let refused = host.clock.elapsed();
    while host.creates() == 1 {
        let _ = coordinator.create_hold(&cdaq(), &request("a", &[0]));
        host.tick(&coordinator, 1);
        assert!(host.clock.elapsed() < refused + 400 * SECOND);
    }
    let waited = host.clock.elapsed() - refused;
    assert!(waited > 60 * SECOND, "{waited:?}");
}

/// Only what the last list shows as a block here is asked for again, and between
/// two blocks that go is a list.
#[test]
fn nothing_is_destroyed_that_the_last_list_does_not_show_as_a_block() {
    let others = [
        json!({"label": "my own work"}),
        json!({"machine_id": OTHER_MACHINE}),
    ];
    for changed in others {
        for is_refused in [true, false] {
            let host = Host::new(2);
            let own = [0, 1].map(|slot| {
                host.vast
                    .rent_to_host(MACHINE, &[slot], Some("hostmux-4100"))
            });
            // The first is refused, or the second waits for its turn.
            let kept = own[usize::from(!is_refused)];
            host.vast
                .fault(|faults| faults.refuses_destroy = is_refused.then_some(503));
            let changed = changed.clone();
            // The list that the first request rests on is the one before.
            host.vast.after_instances(move |vast| {
                vast.fault(|faults| {
                    faults.fields.insert(kept, changed);
                });
            });
            let adapter = host.adapter();
            let _ = adapter.unblock(&Block::default());
            host.vast.fault(|faults| faults.refuses_destroy = None);
            let _ = adapter.unblock(&Block::default());
            let asked = host.count(&format!("/instances/{kept}/"));
            assert_eq!(asked, usize::from(is_refused), "{is_refused}");
            assert!(host.vast.is_running(kept));
        }
    }
}

/// A block that stopped runs again while no other one can be made. It is what
/// covers the GPU, and is not destroyed for its disk.
#[test]
fn a_block_that_runs_again_is_not_destroyed_for_its_disk() {
    let (host, coordinator, _) = a_hold_without_its_block(Class::OnDemand);
    let stopped = host.vast.rent_to_host(MACHINE, &[0], Some("hostmux-4100"));
    host.vast.stop(stopped);
    host.vast.set_disk(35.0);
    host.vast
        .after_offers(move |vast| assert!(vast.begin(stopped)));
    host.tick(&coordinator, 12);
    assert_eq!(host.count(&format!("/instances/{stopped}/")), 0);
    assert!(!host.vast.is_open(0), "{}", host.told());
}

/// Two GPUs are held. One is open, its block has stopped, and there is no disk for
/// another. One odd look shows the good block as stopped too. Only the one that
/// both looks show as stopped goes.
#[test]
fn one_odd_look_destroys_no_block_for_its_disk() {
    let host = Host::new(2);
    let [good, stopped] = [1, 0].map(|slot| {
        host.vast
            .rent_to_host(MACHINE, &[slot], Some("hostmux-4100"))
    });
    host.clock.advance(CONTAINER_LAG);
    let adapter = host.adapter();
    let keep = held(&[0, 1], 10);
    for _ in 0..6 {
        let _ = adapter.observe();
        let _ = adapter.unblock(&keep);
        host.clock.advance(TICK);
    }
    host.vast.stop(stopped);
    let _ = adapter.observe();
    host.clock.advance(15 * SECOND);
    let _ = adapter.observe();
    host.vast.guard([1]);
    host.vast.set_disk(25.0);
    let vast = host.vast.machine();
    host.vast.after_offers(move |_| {
        let odd = Odd {
            list: "instances",
            id: Some(good),
            fields: Some(json!({"cur_state": "stopped", "intended_status": "stopped"})),
            after: 0,
        };
        vast.fault(|faults| faults.odd = vec![odd]);
    });
    let _ = adapter.block(&keep);
    assert_eq!(host.count(&format!("/instances/{good}/")), 0);
    assert_eq!(host.count(&format!("/instances/{stopped}/")), 1);
    assert!(host.vast.lost().is_empty(), "{:?}", host.vast.lost());
    assert!(!host.vast.is_open(0));
}

/// A block that stopped is to go, Vast does not destroy it, and it runs again before
/// it is asked for once more. It has the GPU that someone has, so it stays.
#[test]
fn a_block_that_runs_again_is_not_asked_to_go_once_more() {
    let host = Host::new(1);
    let coordinator = host.start();
    coordinator
        .create_hold(&cdaq(), &request("a", &[0]))
        .expect("a hold");
    host.tick(&coordinator, 6);
    let block = host.vast.own(MACHINE)[0].0;
    host.vast.stop(block);
    // No other one can be made either.
    host.vast.fault(|faults| {
        faults.refuses_destroy = Some(503);
        faults.create_status = Some(503);
    });
    let path = format!("/instances/{block}/");
    let begun = begin_after(&host, path.clone(), block);
    for _ in 0..30 {
        host.tick(&coordinator, 1);
        if *begun.lock().expect("whether it runs") {
            break;
        }
    }
    assert!(*begun.lock().expect("whether it runs"), "{}", host.told());
    host.vast.fault(|faults| faults.refuses_destroy = None);
    host.tick(&coordinator, 20);
    assert_eq!(host.count(&path), 1);
    assert!(host.vast.is_running(block));
    let status = coordinator.view(&Caller::Host).status;
    assert!(status.can_take_holds, "{}", host.told());
}

/// While Vast refuses to destroy a block, a list is between two requests for it,
/// also where the call has little time left.
#[test]
fn a_list_is_between_two_requests_to_destroy_a_block() {
    for (latency, interval) in [(0.0, 1.0), (0.5, 3.0), (1.0, 5.0), (2.0, 5.5)] {
        let host = Host::new(1);
        let block = host.vast.rent_to_host(MACHINE, &[0], Some("hostmux-4100"));
        host.vast.fault(|faults| {
            faults.latency = seconds(latency);
            faults.interval = seconds(interval);
            faults.names_interval = true;
            faults.refuses_destroy = Some(503);
        });
        let adapter = host.adapter();
        adapter.unblock(&Block::default()).expect_err("it stays");
        let path = format!("/instances/{block}/");
        let (mut is_listed, mut asked) = (false, 0);
        for (method, called) in host.vast.log() {
            if called.contains(&path) {
                assert!(is_listed, "{latency} {interval}: {:?}", host.vast.log());
                (is_listed, asked) = (false, asked + 1);
            }
            is_listed |= method == "GET" && called.ends_with("/instances/");
        }
        assert!(asked > 1, "{latency} {interval}");
    }
}

/// Vast refuses to destroy a block, and one list leaves it out. It has not gone, and
/// what is known of it is kept, also for the next process.
#[test]
fn one_list_does_not_say_that_a_block_has_gone_which_vast_did_not_destroy() {
    let host = Host::new(1);
    let adapter = host.adapter();
    adapter.block(&block(&[0], 10)).expect("a block");
    let made = host.vast.own(MACHINE)[0].0;
    host.vast.fault(|faults| {
        faults.refuses_destroy = Some(503);
        faults.odd = vec![Odd {
            list: "instances",
            id: Some(made),
            fields: None,
            after: 1,
        }];
        // The look, the refusal and that list.
        faults.dies_after = Some(4);
    });
    adapter.unblock(&Block::default()).expect_err("it stays");
    assert!(host.vast.faults().odd.is_empty(), "{:?}", host.vast.log());
    assert_eq!(host.count(&format!("/instances/{made}/")), 1);
    let kept = std::fs::read_to_string(&host.proofs).expect("the file");
    let kept: serde_json::Value = serde_json::from_str(&kept).expect("what is known");
    assert!(!kept["asked"].is_null(), "{kept}");
}

/// Vast takes no request for a block for an hour, and a GPU that someone has is on
/// offer. The host is told that it is, and for how long.
#[test]
fn a_long_wait_with_a_held_gpu_on_offer_is_told() {
    let (host, coordinator, _) = a_hold_without_its_block(Class::OnDemand);
    host.told();
    host.vast.fault(|faults| faults.too_soon = (1, 3600));
    host.tick(&coordinator, 60);
    assert!(host.vast.is_open(0));
    let told = host.told();
    assert_eq!(
        told.matches("vast: a GPU that someone has is on offer")
            .count(),
        1
    );
    assert!(told.contains("for another 3601 seconds"), "{told}");
    assert!(told.contains(&format!("({})", Double::gpu(0))), "{told}");
    let status = coordinator.view(&Caller::Host).status;
    assert!(!status.can_take_holds);
    host.tick(&coordinator, 720);
    assert!(!host.vast.is_open(0), "{}", host.told());
    let status = coordinator.view(&Caller::Host).status;
    assert!(status.can_take_holds, "{}", host.told());
}

/// A container that names every GPU of the machine says nothing of whose they are.
#[test]
fn gpus_that_only_docker_names_are_not_counted() {
    let host = Host::new(2);
    let renter = host.vast.rent(1, Class::OnDemand).expect("a renter");
    host.clock.advance(CONTAINER_LAG);
    host.vast.fault(|faults| {
        faults.containers.insert(renter, vec![0, 1]);
    });
    let seen = host.adapter().observe().expect("a look");
    assert_eq!(seen.wrong, None);
    assert!(seen.rentals.keys().eq([&Double::gpu(1)]));
}

// What the file says, and what Vast's list says.

/// A renter stands still behind another one while a hold stands. A new start ends
/// no proof because of them, with one GPU or two, and with a file of the build
/// before this one: holds are granted as before, and the hold keeps its good end.
/// They are not forgotten either: once the other one leaves, the host is told.
#[test]
fn a_new_start_keeps_a_block_that_excuses_a_renter() {
    for (slots, has_docker) in [(&[1][..], true), (&[1, 2], true), (&[1, 2], false)] {
        for file_is_old in [false, true] {
            for missed in [false, true] {
                let what = format!("{slots:?}, Docker {has_docker}, old {file_is_old}, {missed}");
                let host = Host::new(3);
                let bid = host.vast.rent_all(slots, Class::Interruptible);
                let bid = bid.expect("a renter");
                host.clock.advance(CONTAINER_LAG);
                let other = host.vast.rent_through(1, Class::OnDemand);
                host.vast.pause(bid);
                host.clock.advance(CONTAINER_LAG);
                let coordinator = host.start();
                host.tick(&coordinator, 3);
                let hold = coordinator
                    .create_hold(&cdaq(), &request("a", &[0]))
                    .expect("a hold");
                host.tick(&coordinator, 12);
                let creates = host.creates();
                drop(coordinator);
                if file_is_old {
                    let text = std::fs::read_to_string(&host.proofs).expect("the file");
                    let mut kept: serde_json::Value = serde_json::from_str(&text).expect("known");
                    kept.as_object_mut().expect("fields").remove("behind");
                    std::fs::write(&host.proofs, kept.to_string()).expect("the file");
                }
                if missed {
                    let odd = Odd {
                        list: "contracts",
                        id: Some(other),
                        fields: None,
                        after: 0,
                    };
                    host.vast.fault(|faults| faults.odd = vec![odd]);
                }
                host.vast
                    .fault(|faults| faults.loses_containers = !has_docker);
                host.told();
                let coordinator = host.start();
                let can_take = || coordinator.view(&Caller::Host).status.can_take_holds;
                host.tick(&coordinator, 1);
                for _ in 0..40 {
                    host.tick(&coordinator, 1);
                    assert!(can_take(), "{what}: {}", host.told());
                }
                if has_docker {
                    let lost = |hold: &hostmux::coordinator::book::Hold| hold.lost_a_block;
                    assert!(!host.disk.book().holds.iter().any(lost), "{what}");
                }
                assert_eq!(host.creates(), creates, "{what}");
                host.vast.end(other);
                host.tick(&coordinator, 60);
                let is_told = host.told().contains(&format!("ontract {bid} does not run"));
                assert!(host.vast.is_running(bid) || is_told, "{what}");
                coordinator
                    .release_hold(&cdaq(), &hold.id, None)
                    .expect("a release");
                host.tick(&coordinator, 6);
                assert!(host.vast.is_running(bid), "{what}: {}", host.told());
            }
        }
    }
}

/// A renter stopped by themselves long before anything was in their way. Someone
/// else takes a GPU of theirs, a hold is granted, and that someone leaves. That is
/// no reason to refuse the next hold.
#[test]
fn a_renter_who_stopped_by_themselves_stops_no_hold_when_another_leaves() {
    let host = Host::new(3);
    let coordinator = host.start();
    let bid = host.vast.rent_all(&[1, 2], Class::Interruptible);
    host.clock.advance(CONTAINER_LAG);
    host.tick(&coordinator, 3);
    host.vast.stop(bid.expect("a renter"));
    host.tick(&coordinator, 12);
    let other = host.vast.rent(1, Class::OnDemand).expect("a renter");
    host.clock.advance(CONTAINER_LAG);
    host.tick(&coordinator, 6);
    coordinator
        .create_hold(&cdaq(), &request("a", &[0]))
        .expect("a hold");
    host.tick(&coordinator, 12);
    host.vast.end(other);
    host.tick(&coordinator, 40);
    coordinator
        .create_hold(&cdaq(), &request("b", &[1]))
        .unwrap_or_else(|error| panic!("{error}: {}", host.told()));
}

/// The renter whom a block paused is left out of two lists in a row while the
/// block cannot be destroyed. They are not forgotten.
#[test]
fn a_paused_renter_whom_the_list_leaves_out_is_not_forgotten() {
    for times in [2, 3, 5, 9, 20] {
        let host = Host::new(3);
        let gone = host.vast.rent(1, Class::OnDemand).expect("a renter");
        let bid = host.vast.rent(2, Class::Interruptible).expect("a renter");
        host.clock.advance(CONTAINER_LAG);
        let coordinator = host.start();
        coordinator
            .create_hold(&cdaq(), &request("a", &[0]))
            .expect("a hold");
        host.vast.fault(|faults| {
            faults.takes_bids_first = true;
            faults.refuses_destroy = Some(503);
        });
        host.vast.end(gone);
        host.tick(&coordinator, 6);
        assert_eq!(host.vast.paused(), [bid]);
        let odd = Odd {
            list: "contracts",
            id: Some(bid),
            fields: None,
            after: 0,
        };
        host.vast.fault(|faults| faults.odd = vec![odd; times]);
        host.tick(&coordinator, 20);
        assert_eq!(host.vast.paused(), [bid]);
        let status = coordinator.view(&Caller::Host).status;
        assert!(!status.can_take_holds, "{times}");
        host.vast.fault(|faults| faults.refuses_destroy = None);
        host.tick(&coordinator, 30);
        assert!(host.vast.is_running(bid), "{times}: {}", host.told());
        assert!(!host.vast.is_open(0));
    }
}

/// A number in the file says nothing of what it is. What Vast does not list on
/// this machine with hostmux's label is never destroyed.
#[test]
fn a_number_from_the_file_is_no_ground_to_destroy_anything() {
    for wrong in ["the label", "the machine", "the number"] {
        let mut host = Host::new(1);
        let mine = host.vast.rent_to_host(OTHER_MACHINE, &[0], Some("my work"));
        let adapter = host.adapter();
        adapter.block(&block(&[0], 10)).expect("a block");
        adapter.observe().expect("a look");
        drop(adapter);
        let made = host.vast.own(MACHINE)[0].0;
        let (kept, before) = match wrong {
            "the label" => {
                host.vast.fault(|faults| {
                    faults.fields.insert(made, json!({"label": "my work"}));
                });
                (made, "")
            }
            "the machine" => {
                host.machine_id = OTHER_MACHINE;
                (made, "hostmux-4100")
            }
            _ => {
                let text = std::fs::read_to_string(&host.proofs).expect("the file");
                let text = text.replace(&made.to_string(), &mine.to_string());
                std::fs::write(&host.proofs, text).expect("the file");
                (mine, "")
            }
        };
        let coordinator = host.start();
        host.tick(&coordinator, 20);
        assert!(host.vast.is_running(kept), "{wrong}");
        let destroys = host.count(&format!("/instances/{kept}/"));
        assert_eq!(destroys, 0, "{wrong}");
        // Whoever corrects the number is told that blocks may be left there.
        assert!(host.told().contains(before), "{wrong}");
    }
}

/// Every state of the file that one history leaves, put back before a restart
/// while a later hold stands, as from a backup. Vast answers well all the while.
#[test]
fn an_older_file_never_opens_a_held_gpu() {
    /// Says how many states there were.
    fn play(put_back: Option<usize>, stops_first: bool) -> usize {
        let host = Host::new(3);
        let files = Arc::new(Mutex::new(Vec::new()));
        let keep = {
            let (files, path) = (files.clone(), host.proofs.clone());
            move || {
                let text = std::fs::read(&path).expect("the file");
                files.lock().expect("the files").push(text);
            }
        };
        let coordinator = host.start();
        let gone = host.vast.rent(1, Class::OnDemand).expect("a renter");
        let bid = host.vast.rent(2, Class::Interruptible).expect("a renter");
        host.clock.advance(CONTAINER_LAG);
        host.tick(&coordinator, 1);
        let first = coordinator
            .create_hold(&cdaq(), &request("a", &[0]))
            .expect("a hold");
        keep();
        host.tick(&coordinator, 6);
        // The evidence of the second block says that the first has GPU 0.
        host.vast.end(gone);
        let while_asked = keep.clone();
        host.vast.before_create(move |_| while_asked());
        host.tick(&coordinator, 8);
        keep();
        coordinator
            .release_hold(&cdaq(), &first.id, None)
            .expect("a release");
        host.clock.advance(CONTAINER_LAG);
        host.tick(&coordinator, 2);
        keep();
        if stops_first {
            host.vast.stop(bid);
            host.clock.advance(CONTAINER_LAG);
            host.tick(&coordinator, 4);
        }
        coordinator
            .create_hold(&cdaq(), &request("b", &[0]))
            .expect("another hold");
        host.vast.guard([0]);
        host.tick(&coordinator, 6);
        if !stops_first {
            host.vast.stop(bid);
        }
        host.tick(&coordinator, 6);
        drop(coordinator);
        let files = files.lock().expect("the files");
        if let Some(at) = put_back {
            std::fs::write(&host.proofs, &files[at]).expect("the file");
        }
        let coordinator = host.start();
        host.tick(&coordinator, 12);
        assert_eq!(host.vast.lost(), [""; 0], "{put_back:?} {stops_first}");
        files.len()
    }
    for stops_first in [true, false] {
        for at in 0..play(None, stops_first) {
            play(Some(at), stops_first);
        }
    }
}

/// The host is told that what was known is gone, and nobody repeats what is in
/// the file.
#[test]
fn a_file_that_cannot_be_used_is_replaced_and_told() {
    for (text, says) in [
        ("SECRET", "it is damaged"),
        (r#"{"format":1,"machine":"SECRET"}"#, "it is damaged"),
        (
            r#"{"format":7,"machine":4100,"proved":{},"asked":null}"#,
            "it has format 7",
        ),
    ] {
        let host = Host::new(1);
        std::fs::write(&host.proofs, text).expect("the file");
        let coordinator = host.start();
        host.tick(&coordinator, 3);
        let said = host.told();
        assert_eq!(said.matches(says).count(), 1, "{said}");
        assert!(!said.contains("SECRET"), "{said}");
        coordinator
            .create_hold(&cdaq(), &request("a", &[0]))
            .expect("it stops nothing");
    }
}

/// Vast made a block, never listed it, and it is not there. After some minutes
/// that is over, and nobody has to start hostmux again.
#[test]
fn a_block_that_vast_never_lists_is_given_up_after_some_minutes() {
    let host = Host::new(1);
    let coordinator = host.start();
    host.vast.fault(|faults| faults.list_lag = 60 * SECOND);
    let asked = coordinator.create_hold(&cdaq(), &request("a", &[0]));
    assert!(asked.is_err());
    let made = host.vast.own(MACHINE)[0].0;
    host.take_blocks_away();
    host.vast.fault(|faults| faults.list_lag = Duration::ZERO);
    host.tick(&coordinator, 40);
    let asked = coordinator.create_hold(&cdaq(), &request("b", &[0]));
    assert!(asked.is_err(), "it may still show");
    host.tick(&coordinator, 30);
    let said = host.told();
    assert!(said.contains(&format!("made block {made}")), "{said}");
    assert!(said.contains("is given up"), "{said}");
    coordinator
        .create_hold(&cdaq(), &request("c", &[0]))
        .unwrap_or_else(|why| panic!("{why}: {}", host.trouble()));
}

/// The renters are seen all the same.
#[test]
fn a_block_without_a_container_hides_no_renter() {
    let host = Host::new(2);
    let renter = host.vast.rent(1, Class::OnDemand).expect("a renter");
    host.vast.fault(|faults| faults.loses_containers = true);
    let coordinator = host.start();
    coordinator
        .create_hold(&cdaq(), &request("a", &[0]))
        .expect("a hold");
    host.tick(&coordinator, 80);
    host.vast.end(renter);
    host.vast
        .rent(1, Class::Interruptible)
        .expect("the next one");
    host.clock.advance(CONTAINER_LAG);
    host.tick(&coordinator, 1);
    let view = coordinator.view(&Caller::Host);
    let gpus = view.gpus.expect("a readable machine");
    assert_eq!(gpus[1].class, Some(Class::Interruptible), "{:?}", gpus[1]);
    assert!(!view.status.can_take_holds);
    let asked = coordinator.create_hold(&cdaq(), &request("b", &[1]));
    assert_eq!(asked.err(), Some(Refusal::MarketplaceUnavailable));
}

/// Vast looked at nothing when it answers 429, so the key is asked about again:
/// after the wait that it names, and not for ever.
#[test]
fn a_question_that_came_too_soon_is_sent_again_a_few_times() {
    // The last process destroyed a block, and the next starts at once.
    let host = Host::new(1);
    host.vast.fault(|faults| {
        faults.interval = seconds(5.9);
        faults.only = Some("destroy");
        faults.says_retry_after = true;
    });
    let coordinator = host.start();
    let hold = coordinator
        .create_hold(&cdaq(), &request("a", &[0]))
        .expect("a hold");
    host.clock.advance(TICK);
    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("a release");
    drop(coordinator);
    let coordinator = host.start();
    host.tick(&coordinator, 6);
    coordinator
        .create_hold(&cdaq(), &request("b", &[0]))
        .expect("the key is fine");
    // At the very moment that Vast answered another one, it wants all of its
    // pause. One that keeps to it is sent once more.
    host.clock.advance(10 * SECOND);
    host.adapter().health().expect("a key that is fine");
    let before = host.count("/instances/0/");
    host.adapter().health().expect("a key that is fine");
    assert_eq!(host.count("/instances/0/") - before, 2, "the wait is kept");

    // Longer than a call: it is asked again by the next ones once that is over, and
    // what is there is watched meanwhile.
    for (threshold, sent) in [
        ("endpoint threshold=55.0", 4),
        ("endpoint threshold=600.0", 1),
    ] {
        let host = Host::new(1);
        host.vast
            .fault(|faults| faults.nothing_answer = Some((429, threshold)));
        let adapter = host.adapter();
        for _ in 0..100 {
            let health = adapter.health();
            assert!(matches!(health, Err(AdapterError::Denied(_))), "{health:?}");
            assert!(adapter.observe().is_ok());
            host.clock.advance(TICK);
        }
        assert_eq!(host.count("/instances/0/"), sent, "{threshold}");
    }
}

// What the lists and the containers say together.

/// An answer that contradicts itself or leaves something out is an error, and
/// never a free GPU.
#[test]
fn a_list_that_cannot_be_right_is_an_error() {
    type Spoil = fn(&mut vastdouble::Faults, u64);
    let cases: [(&str, Spoil); 5] = [
        ("shortened", |faults, _| faults.is_truncated = true),
        ("left out", |faults, _| faults.omitted = 1),
        ("no slots", |faults, renter| {
            faults.fields.insert(renter, json!({"gpu_slots": null}));
        }),
        ("no such slot", |faults, renter| {
            faults.fields.insert(renter, json!({"gpu_slots": [7]}));
        }),
        ("one more GPU", |faults, _| faults.extra_gpus = 1),
    ];
    for (what, spoil) in cases {
        let host = Host::new(2);
        let renter = host.vast.rent(1, Class::OnDemand).expect("a renter");
        let adapter = host.adapter();
        adapter.observe().expect("a look");
        host.vast.fault(|faults| spoil(faults, renter));
        assert!(adapter.observe().is_err(), "{what}");
    }
}

/// Vast and Docker name different GPUs for one renter. Either may be right, so both
/// count, the host is told, and every other renter is still seen.
#[test]
fn a_renter_of_whom_docker_says_otherwise_hides_no_other() {
    let host = Host::new(4);
    let odd = host.vast.rent(0, Class::OnDemand).expect("a renter");
    let coordinator = host.start();
    host.clock.advance(CONTAINER_LAG);
    host.vast.fault(|faults| {
        faults.containers.insert(odd, vec![1]);
    });
    host.tick(&coordinator, 1);
    host.vast.rent(2, Class::Interruptible).expect("a renter");
    host.tick(&coordinator, 1);
    let view = coordinator.view(&Caller::Host);
    let classes = view.gpus.expect("GPUs").into_iter().map(|gpu| gpu.class);
    let (on_demand, bid) = (Some(Class::OnDemand), Some(Class::Interruptible));
    assert_eq!(
        classes.collect::<Vec<_>>(),
        [on_demand, on_demand, bid, None]
    );
    assert!(!view.status.can_take_holds);
    let said = host.trouble();
    let what = format!("do not agree on the GPUs of contract {odd}");
    assert!(said.contains(&what), "{said}");
    host.vast.fault(|faults| faults.containers.clear());
    host.tick(&coordinator, 3);
    assert!(coordinator.view(&Caller::Host).status.can_take_holds);
}

/// With a key that is not taken nothing is granted, and Vast's renters keep their
/// GPUs from everybody else.
#[test]
fn a_key_that_is_not_taken_hides_no_renter() {
    let host = Host::new(2);
    host.vast
        .fault(|faults| faults.nothing_answer = Some((503, "oops")));
    let coordinator = host.start();
    host.vast.rent(1, Class::OnDemand).expect("a renter");
    host.tick(&coordinator, 1);
    let view = coordinator.view(&Caller::Host);
    let gpus = view.gpus.expect("GPUs");
    assert_eq!(gpus[1].class, Some(Class::OnDemand));
    assert!(!view.status.can_take_holds);
    let said = host.trouble();
    assert!(said.contains("it refused the key"), "{said}");
    let asked = coordinator.create_hold(&cdaq(), &request("a", &[0]));
    assert_eq!(asked.err(), Some(Refusal::MarketplaceUnavailable));
}

/// An unlisted machine is off the market only once the host has nothing of their
/// own there either, whose place Vast could give away.
#[test]
fn an_instance_of_the_hosts_own_keeps_a_machine_on_the_market() {
    let host = Host::new(1);
    host.vast.list(false);
    let adapter = host.adapter();
    assert!(adapter.observe().expect("a look").off_market);
    let mine = host.vast.rent_to_host(MACHINE, &[0], None);
    assert!(!adapter.observe().expect("a look").off_market);
    adapter
        .block(&block(&[0], 10))
        .expect_err("someone is on it");
    assert!(host.vast.is_running(mine));
}

/// With two on one GPU, or a kind that nobody knows, the renter is shown as one
/// who may not be displaced.
#[test]
fn a_renter_who_may_not_be_displaced_is_shown_as_such() {
    for unknown in [false, true] {
        for order in [[0, 1], [1, 0]] {
            let host = Host::new(1);
            for class in order {
                host.vast
                    .rent_through(0, [Class::OnDemand, Class::Interruptible][class]);
                if unknown {
                    break;
                }
            }
            if unknown {
                let id = host.vast.renters_of(0)[0];
                host.vast.fault(|faults| {
                    faults.fields.insert(id, json!({"rental_type": "reserved"}));
                });
            }
            let seen = host.adapter().observe().expect("a look").rentals;
            assert_eq!(seen.get(&Double::gpu(0)), Some(&Class::OnDemand));
        }
    }
}

#[test]
fn a_container_that_belongs_to_nobody_keeps_its_gpu_busy() {
    let host = Host::new(2);
    let adapter = host.adapter();
    let busy = |slots: Vec<u32>| {
        host.vast.fault(|faults| {
            faults.containers.insert(123, slots);
        });
        adapter.observe().expect("a look").busy
    };
    assert_eq!(busy(vec![1]), [Double::gpu(1)].into());
    assert_eq!(busy(vec![]), [Double::gpu(0), Double::gpu(1)].into());
}

/// A number that is another machine's of the same account would have hostmux
/// block that one.
#[test]
fn a_block_whose_container_never_comes_is_told() {
    let host = Host::new(1);
    host.vast.fault(|faults| faults.loses_containers = true);
    let coordinator = host.start();
    coordinator
        .create_hold(&cdaq(), &request("a", &[0]))
        .expect("a hold");
    host.tick(&coordinator, 20);
    assert_eq!(host.trouble(), "");
    host.tick(&coordinator, 60);
    let said = host.trouble();
    assert!(said.contains("Is that this machine's number?"), "{said}");
}

/// With two offers that look alike, the one of this machine is taken.
#[test]
fn an_offer_of_another_machine_is_not_taken() {
    let host = Host::new(1);
    host.vast.fault(|faults| faults.shows_all_offers = true);
    host.adapter().block(&block(&[0], 10)).expect("a block");
    assert_eq!(host.blocks(), 1);
    assert_eq!(host.vast.own(OTHER_MACHINE), []);
}

/// Without the option in the build, nobody is displaced whatever is asked.
#[cfg(not(feature = "priority"))]
#[test]
fn a_build_without_the_option_displaces_nobody() {
    let host = Host::new(1);
    let bid = host.vast.rent(0, Class::Interruptible).expect("a renter");
    let told = Block {
        displace: BTreeSet::from([Double::gpu(0)]),
        ..block(&[0], 10)
    };
    host.adapter().block(&told).expect("nothing to do");
    assert!(host.vast.is_running(bid));
    assert_eq!(host.creates(), 0);
}

#[cfg(feature = "priority")]
fn displacing(gpus: &[u32], displace: &[u32]) -> Block {
    Block {
        displace: displace.iter().map(|slot| Double::gpu(*slot)).collect(),
        ..block(gpus, 10)
    }
}

/// A renter who was to make way and is to be left alone after all is resumed
/// while another block stands, unless their GPU may be someone's by now.
#[cfg(feature = "priority")]
#[test]
fn a_renter_who_is_reprieved_is_resumed_if_nothing_rests_on_it() {
    let host = Host::new(3);
    let adapter = host.adapter();
    let bid = host.vast.rent(1, Class::Interruptible).expect("a renter");
    let other = host.vast.rent(2, Class::Interruptible).expect("a renter");
    host.clock.advance(CONTAINER_LAG);
    adapter.block(&block(&[0, 1, 2], 10)).expect("a block");
    let good = host.vast.own(MACHINE)[0].0;

    adapter
        .block(&displacing(&[0, 1, 2], &[1]))
        .expect("a second block");
    assert!(!host.vast.is_running(bid) && host.vast.is_running(other));
    // Their container still runs.
    adapter
        .unblock(&displacing(&[0, 1, 2], &[1]))
        .expect("it stays");
    assert!(!host.vast.is_running(bid));
    adapter.unblock(&block(&[0, 1, 2], 10)).expect("it goes");
    assert!(host.vast.is_running(bid));
    assert!(host.vast.is_running(good));

    // Two made way for one hold, which was given one of the GPUs. The other
    // renter can come back only with the block that both GPUs are in.
    host.clock.advance(CONTAINER_LAG);
    adapter
        .block(&displacing(&[0, 1, 2], &[1, 2]))
        .expect("a block over two");
    let one = Block {
        held: [Double::gpu(1)].into(),
        ..block(&[0, 1, 2], 10)
    };
    let stuck = adapter.unblock(&one).expect_err("stuck").to_string();
    assert!(stuck.contains("so it stays until they are gone"), "{stuck}");
    assert!(!host.vast.is_running(bid) && !host.vast.is_running(other));
    adapter.unblock(&block(&[0], 10)).expect("both are free");
    assert!(host.vast.is_running(bid) && host.vast.is_running(other));
}

/// Idle GPUs are used up before a renter makes way.
#[cfg(feature = "priority")]
#[test]
fn a_renter_makes_way_only_when_nothing_is_idle() {
    let host = Host::new(2);
    let bid = host.vast.rent(1, Class::Interruptible).expect("a renter");
    host.vast.after_offers(move |vast| {
        assert!(vast.is_running(bid) || vast.own(MACHINE).len() == 1);
    });
    host.adapter()
        .block(&displacing(&[0, 1], &[1]))
        .expect("a block");
    let labels: Vec<_> = host
        .vast
        .own(MACHINE)
        .into_iter()
        .map(|own| own.2)
        .collect();
    let over = format!("hostmux-4100-over-{bid}");
    assert_eq!(labels, [Some("hostmux-4100".to_owned()), Some(over)]);
}

// The connection.

/// Answers every request alike, and gives what was sent to it.
fn answering(answer: Vec<u8>) -> (String, std::sync::mpsc::Receiver<String>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("a free port");
    let address = listener.local_addr().expect("an address");
    let (sender, heard) = std::sync::mpsc::channel();
    let serve = move || {
        for stream in listener.incoming() {
            let mut stream = stream.expect("a connection");
            let mut head = Vec::new();
            let mut byte = [0];
            while !head.ends_with(b"\r\n\r\n") && matches!(stream.read(&mut byte), Ok(1)) {
                head.push(byte[0]);
            }
            if sender
                .send(String::from_utf8_lossy(&head).into_owned())
                .is_err()
            {
                return;
            }
            let _ = std::io::Write::write_all(&mut stream, &answer);
        }
    };
    hostmux::threads::start("test", serve).expect("a thread");
    (address.to_string(), heard)
}

fn asking(address: String) -> Vast {
    Vast::new(Parts {
        address,
        machine_id: MACHINE,
        key: Key::new(KEY).expect("a key"),
        machine: Arc::new(SimulatedMachine::with_gpus(1)),
        clock: Arc::new(SystemClock::default()),
        pace: hostmux::adapter::vast::Pace {
            interval: Duration::ZERO,
            ..Default::default()
        },
        proofs: None,
    })
    .expect("an adapter")
}

#[test]
fn a_key_is_not_carried_on_to_where_an_answer_points() {
    let (other, heard) = answering(Vec::new());
    let answer =
        format!("HTTP/1.1 302 Found\r\nLocation: http://{other}/\r\nContent-Length: 0\r\n\r\n");
    let (address, _asked) = answering(answer.into_bytes());
    assert!(asking(format!("http://{address}")).health().is_err());
    assert!(heard.try_recv().is_err(), "nobody else is asked");
}

/// Whatever Vast answers, the key is not in what is said of it, nor anything
/// that a terminal would act on.
#[test]
fn an_answer_that_repeats_the_key_does_not_reach_the_log() {
    let body = format!(
        "{{\"msg\":\"bad {KEY} \\u001b[2J \\u202e {}\"}}",
        "x".repeat(5000)
    );
    let answers = [
        format!(
            "HTTP/1.1 401 No\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        ),
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        ),
        format!("{KEY}\r\n\r\n"),
        format!("HTTP/1.1 200 OK\r\nContent-Length: {KEY}\r\n\r\n"),
        format!("HTTP/1.1 302 Found\r\nLocation: http://{KEY}/\r\nContent-Length: 0\r\n\r\n"),
    ];
    for answer in answers {
        let (address, heard) = answering(answer.clone().into_bytes());
        let error = asking(format!("http://{address}"))
            .health()
            .expect_err("no answer");
        let said = format!("{error} {error:?}");
        assert!(!said.contains(KEY), "{said}");
        assert!(
            !error.to_string().contains(['\u{1b}', '\u{202e}']),
            "{said}"
        );
        assert!(said.len() < 1200, "{}", said.len());
        let asked = heard.recv().expect("a request");
        assert!(asked.contains(KEY), "the double heard the key");
    }
}

/// What the client says of a connection that failed is cleaned too.
#[test]
fn a_connection_that_fails_does_not_put_the_key_in_the_log() {
    let address = format!("{KEY}://localhost");
    let error = asking(address).health().expect_err("no such address");
    let said = error.to_string();
    assert!(!said.contains(KEY), "{said}");
    assert!(said.contains("<key>"), "it would have been there: {said}");
}

/// Vast is known by the certificates that the system trusts, and this one's is
/// not among them.
#[test]
fn a_server_that_the_system_does_not_trust_never_hears_the_key() {
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    use rustls::server::{ClientHello, ResolvesServerCert};
    use rustls::sign::CertifiedKey;

    #[derive(Debug)]
    struct One(Arc<CertifiedKey>);
    impl ResolvesServerCert for One {
        fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
            Some(self.0.clone())
        }
    }

    let certificate = include_bytes!("support/untrusted/certificate.pem");
    let certificate = CertificateDer::from_pem_slice(certificate).expect("a certificate");
    // Any 32 bytes are an Ed25519 key, after the head that says so. It is not the
    // certificate's, which the client would find out only after it trusted that.
    let mut key = vec![
        0x30, 0x2e, 2, 1, 0, 0x30, 5, 6, 3, 0x2b, 0x65, 0x70, 4, 0x22, 4, 0x20,
    ];
    key.extend([7; 32]);
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key));
    let key = rustls::crypto::ring::sign::any_supported_type(&key).expect("a key");
    let one = One(Arc::new(CertifiedKey::new(vec![certificate], key)));
    #[expect(deprecated, reason = "as in the adapter")]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("the usual versions")
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(one));
    let config = Arc::new(config);
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("a free port");
    let port = listener.local_addr().expect("an address").port();
    let (sender, heard) = std::sync::mpsc::channel();
    let serve = move || {
        for stream in listener.incoming() {
            let connection = rustls::ServerConnection::new(config.clone()).expect("a connection");
            let mut stream = rustls::StreamOwned::new(connection, stream.expect("a stream"));
            let mut text = [0; 64];
            let _ = sender.send(stream.read(&mut text).unwrap_or(0));
        }
    };
    hostmux::threads::start("test", serve).expect("a thread");
    let error = asking(format!("https://localhost:{port}"))
        .health()
        .expect_err("a server that nobody knows");
    assert!(error.to_string().contains("certificate"), "{error}");
    assert_eq!(heard.recv(), Ok(0), "it was told nothing");
}
