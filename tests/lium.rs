//! The adapter for Lium, against a double of Lium, and some of it under a coordinator.
//! Time is the test's own, so nothing here waits.

#![cfg(feature = "lium")]

#[cfg(feature = "clore")]
#[path = "../tools/cloredouble/mod.rs"]
#[allow(dead_code)]
mod cloredouble;
#[path = "support/contract.rs"]
mod contract;
#[path = "support/lium_host.rs"]
#[allow(dead_code)]
mod lium_host;
#[path = "../tools/liumdouble/mod.rs"]
#[allow(dead_code)]
mod liumdouble;
#[path = "support/temp.rs"]
mod temp;
#[path = "support/world.rs"]
#[allow(dead_code)]
mod world;

use std::collections::BTreeSet;
use std::fs;
use std::sync::Arc;
use std::time::Duration;

use hostmux::adapter::fake::FakeAdapter;
use hostmux::adapter::lium::{CALLS, Pass};
use hostmux::adapter::{Adapter, AdapterError, Block, CALL_LIMIT, Scope};
use hostmux::clock::{Clock, Timestamp};
use hostmux::coordinator::{Alert, Refusal};
use hostmux::names::{Class, GpuId};
use lium_host::{Host, block, held, is_listed, request};
use liumdouble::{Double, KEY, LAST_DAY, LIMITS, MODEL, NODE, OTHER_NODE, READING_KEY, SECRETS};
use serde_json::{Value, json};
use world::{cdaq, name};

const SECOND: Duration = Duration::from_secs(1);

/// The host's playground for the contract that every adapter keeps.
struct Play(Host);

fn slot(gpu: &GpuId) -> u32 {
    let is = |slot: &u32| Double::gpu(*slot) == *gpu;
    (0..3).find(is).expect("a GPU")
}

impl contract::Playground for Play {
    fn adapter(&self) -> Box<dyn Adapter> {
        Box::new(self.0.adapter())
    }
    fn gpus(&self) -> [GpuId; 3] {
        [0, 1, 2].map(Double::gpu)
    }
    fn rent(&self, gpu: &GpuId, class: Class) -> bool {
        self.0.lium.rent(slot(gpu), class)
    }
    fn finish(&self, gpu: &GpuId) {
        self.0.lium.finish(slot(gpu));
    }
    fn rent_inside_next_observe(&self, gpu: &GpuId) {
        let slot = slot(gpu);
        let rent = move |lium: &Double| lium.rent_through(&[slot], Class::OnDemand);
        self.0.lium.after_node(rent);
    }
    fn hang(&self, hangs: bool) {
        self.0.lium.fault(|faults| faults.hangs = hangs);
    }
    fn hang_machine(&self, hangs: bool) {
        self.0.lium.fault(|faults| {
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
    // With nobody else to keep a renter from, it asks less often, and keeps all of it too.
    contract::check(|| {
        let mut host = Host::new(3);
        host.pace.request = Duration::from_millis(400);
        host.is_alone = true;
        Play(host)
    });
}

fn error(result: Result<impl std::fmt::Debug, AdapterError>) -> String {
    result.expect_err("a refusal").to_string()
}

fn gpus(slots: &[u32]) -> BTreeSet<GpuId> {
    slots.iter().map(|slot| Double::gpu(*slot)).collect()
}

fn note(host: &Host) -> Value {
    let text = fs::read_to_string(&host.note).expect("the note");
    serde_json::from_str(&text).expect("JSON")
}

#[test]
fn a_hold_pauses_the_node_and_its_end_resumes_it() {
    let host = Host::new(2);
    let coordinator = host.start();
    let hold = coordinator
        .create_hold(&cdaq(), &request("a", &[0]))
        .expect("a hold");
    assert!(host.lium.is_paused());
    assert!(!host.lium.rent(1, Class::OnDemand), "the whole node");

    // It stays so without another request that changes anything, over a restart too.
    host.tick(&coordinator, 5);
    drop(coordinator);
    let coordinator = host.start();
    host.tick(&coordinator, 5);
    assert_eq!(host.sent(), [true]);

    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("released");
    assert!(!host.lium.is_paused());
    assert_eq!(host.sent(), [true, false]);
    assert!(!host.has_pause());
    assert!(host.lium.rent(1, Class::OnDemand));
    assert_eq!(host.told(), "");
}

/// A renter who was first has the GPU, and the node can be rented again at once.
#[test]
fn a_race_that_a_renter_wins_leaves_nothing_behind() {
    for rent_lag in [0, 8] {
        let host = Host::new(1);
        let coordinator = host.start();
        // After the look that found it free. The renter shows late, and their container too.
        host.lium.fault(|faults| {
            faults.rent_lag = rent_lag * SECOND;
            faults.has_no_pods = true;
        });
        host.lium
            .after_node(|lium| assert!(lium.rent(0, Class::OnDemand)));
        let lost = coordinator.create_hold(&cdaq(), &request("a", &[0]));
        assert_eq!(lost.err(), Some(Refusal::GpuHeld), "{rent_lag}");
        assert!(!host.lium.is_paused());
    }
}

/// Two and three watched marketplaces beside each other: a renter on one blocks each other one, and
/// a rental on two is told.
#[test]
fn a_renter_on_one_blocks_every_other_watched_marketplace() {
    for count in [1, 2] {
        let mut host = Host::new(2);
        let other = |number| {
            Arc::new(FakeAdapter::new(
                name(&format!("watched-{number}")),
                Scope::Gpu,
            ))
        };
        host.others = (0..count).map(other).collect();
        let coordinator = host.start();
        let blocked = || {
            host.others
                .iter()
                .map(|it| it.blocked())
                .collect::<Vec<_>>()
        };
        assert!(host.lium.rent(0, Class::OnDemand));
        host.tick(&coordinator, 1);
        assert_eq!(blocked(), vec![gpus(&[0]); count], "Lium says which one");
        host.lium.finish(0);
        host.tick(&coordinator, 2);
        assert_eq!(blocked(), vec![gpus(&[]); count]);

        let last = &host.others[count - 1];
        assert!(last.rent(&Double::gpu(1), Class::OnDemand));
        host.tick(&coordinator, 1);
        assert!(host.lium.is_paused());
        for other in &host.others[..count - 1] {
            assert_eq!(other.blocked(), gpus(&[1]));
        }
        assert_eq!(host.told(), "");
        host.lium.rent_through(&[1], Class::OnDemand);
        host.tick(&coordinator, 1);
        let alerts = host.alerts.take();
        let is_double = |alert: &&Alert| matches!(alert, Alert::DoubleBooking { .. });
        assert_eq!(alerts.iter().filter(is_double).count(), 1, "{alerts:?}");
        host.lium.finish(1);
        last.finish(&Double::gpu(1));
        host.tick(&coordinator, 3);
        assert!(!host.lium.is_paused());
    }
}

/// The same with Clore.ai's own adapter as the second one of three. A hold for a marketplace that
/// asks blocks all three, and its end opens all three again.
#[cfg(feature = "clore")]
#[test]
fn three_watched_marketplaces_keep_out_of_each_others_way() {
    use hostmux::adapter::clore;
    use hostmux::coordinator::{self, Coordinator, Priority};

    let host = Host::new(2);
    let hides = cloredouble::Server::start(2, host.clock.clone());
    let second = clore::Clore::new(clore::Parts {
        address: hides.address(),
        server: cloredouble::SERVER,
        key: clore::Key::new(cloredouble::KEY).expect("a key"),
        machine: hides.machine(),
        clock: host.clock.clone(),
        pace: clore::Pace::default(),
        note: Some(host.note.with_file_name("clore.json")),
    });
    let third = Arc::new(FakeAdapter::new(name("watched"), Scope::Gpu));
    let parts = coordinator::Parts {
        machine: host.lium.machine(),
        adapters: vec![
            Arc::new(host.adapter()),
            Arc::new(second.expect("an adapter")),
            third.clone(),
        ],
        cooperating: vec![name("cdaq")],
        clock: host.clock.clone(),
        storage: Box::new(world::SharedDisk(host.disk.clone())),
        alerts: host.alerts.clone(),
        priority: Priority::NeverDisplace,
        checks: Vec::new(),
        settings_digest: None,
    };
    let coordinator = Coordinator::start(parts, host.disk.book());
    let blocked = || {
        let on_third = !third.blocked().is_empty();
        [host.lium.is_paused(), hides.is_hidden(), on_third]
    };
    host.tick(&coordinator, 2);
    assert_eq!(blocked(), [false; 3]);

    assert!(host.lium.rent(0, Class::OnDemand));
    host.tick(&coordinator, 1);
    assert_eq!(blocked(), [false, true, true]);
    host.lium.finish(0);
    host.tick(&coordinator, 2);
    assert_eq!(blocked(), [false; 3]);

    assert!(hides.rent(0, Class::OnDemand));
    host.tick(&coordinator, 1);
    assert_eq!(blocked(), [true, false, true]);
    hides.finish(0);
    host.tick(&coordinator, 2);
    assert_eq!(blocked(), [false; 3]);

    let hold = coordinator
        .create_hold(&cdaq(), &request("a", &[1]))
        .expect("a hold");
    assert_eq!(blocked(), [true; 3]);
    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("released");
    assert_eq!(blocked(), [false; 3]);
    assert_eq!(host.told(), "");
}

/// Everything that either answer says counts. Where they do not fit, a renter can have any GPU.
#[test]
fn what_it_cannot_tell_counts_as_taken() {
    let host = Host::new(3);
    let adapter = host.adapter();
    let rented = || {
        host.clock.advance(60 * SECOND);
        let seen = adapter.observe().expect("an observation");
        let somewhere = seen.somewhere.map(|it| {
            assert_eq!(it.among, gpus(&[0, 1, 2]));
            it.count
        });
        let placed: BTreeSet<GpuId> = seen.rentals.into_keys().collect();
        (placed, somewhere)
    };
    host.lium.fault(|it| it.has_no_pods = true);
    host.lium.rent_through(&[0], Class::OnDemand);
    assert_eq!(rented(), (gpus(&[0]), None));
    let elsewhere = json!(["GPU-of-another-machine"]);
    for (field, value, expected) in [
        ("rented", json!(false), (gpus(&[0]), None)),
        ("rented_gpu_count", json!(0), (gpus(&[0]), None)),
        ("rented_gpu_count", json!(2), (gpus(&[0]), Some(2))),
        ("rented_gpu_count", json!(3), (gpus(&[0, 1, 2]), None)),
        ("rented_gpu_uuids", json!([]), (gpus(&[0]), Some(1))),
        ("rented_gpu_uuids", elsewhere.clone(), (gpus(&[0]), Some(1))),
        (
            "rented_gpu_uuids",
            json!([Double::gpu(1).to_string()]),
            (gpus(&[0, 1]), Some(2)),
        ),
    ] {
        // The one GPU of the last case is no second renter's, but nobody can say that.
        let expected = match field == "rented_gpu_uuids" && value[0] == json!(Double::gpu(1)) {
            true => (expected.0, None),
            false => expected,
        };
        host.lium
            .fault(|it| it.fields = [(field, value.clone())].into());
        assert_eq!(rented(), expected, "{field} {value}");
    }
    host.lium.fault(|it| it.fields.clear());
    for (field, value, expected) in [
        ("gpu_uuids", json!([]), (gpus(&[0]), Some(1))),
        ("gpu_uuids", elsewhere, (gpus(&[0]), Some(1))),
        ("gpu_count", json!("2"), (gpus(&[0]), Some(2))),
        ("gpu_count", json!("many"), (gpus(&[0]), None)),
        // Nothing says that one in another state has given its GPU back.
        ("status", json!("STOPPED"), (gpus(&[0]), None)),
        ("status", json!("SOMETHING_NEW"), (gpus(&[0]), None)),
    ] {
        host.lium
            .fault(|it| it.pod_fields = [(field, value.clone())].into());
        assert_eq!(rented(), expected, "{field} {value}");
    }
    // Only the list of rentals knows of it.
    host.lium.fault(|it| {
        it.pod_fields = [("status", json!("STOPPED"))].into();
        it.fields = [
            ("rented", json!(false)),
            ("rented_gpu_count", json!(0)),
            ("rented_gpu_uuids", json!([])),
        ]
        .into();
    });
    assert_eq!(rented(), (gpus(&[0]), None));
}

/// A container says that its GPUs are in use, and never whose they are.
#[test]
fn a_container_of_liums_keeps_its_gpus_from_everybody() {
    let host = Host::new(3);
    let adapter = host.adapter();
    let busy = || {
        let seen = adapter.observe().expect("an observation");
        assert!(seen.rentals.is_empty() && seen.somewhere.is_none());
        seen.busy
    };
    for (name, slots, expected) in [
        ("pod_1", vec![1], gpus(&[1])),
        ("pod_1", vec![], gpus(&[0, 1, 2])),
        ("filler_1", vec![2], gpus(&[2])),
        ("filler_1", vec![], gpus(&[0, 1, 2])),
        ("health_check_1", vec![0], gpus(&[0])),
        ("health_check_1", vec![], gpus(&[])),
        ("somebody", vec![0], gpus(&[])),
    ] {
        host.lium.fault(|it| it.containers = vec![(name, slots)]);
        assert_eq!(busy(), expected, "{name}");
        host.lium.fault(|it| it.containers.clear());
        assert_eq!(busy(), gpus(&[]));
    }
}

/// Lium's own job has the GPUs until it has ended, and nobody who asks is given one before. One
/// that is there for long and computes nothing keeps nobody out.
#[test]
fn liums_own_job_is_waited_for_and_an_empty_one_is_not() {
    let mut host = Host::new(1);
    let other = Arc::new(FakeAdapter::new(name("watched"), Scope::Gpu));
    host.others.push(other.clone());
    let coordinator = host.start();
    host.lium.fault(|it| it.has_job = true);
    host.tick(&coordinator, 1);
    let ask = |reference: &str| coordinator.create_hold(&cdaq(), &request(reference, &[0]));
    assert_eq!(ask("a").err(), Some(Refusal::GpuBusy));
    assert_eq!(host.sent(), [] as [bool; 0], "it goes on earning");
    host.tick(&coordinator, 80);
    assert_eq!(
        ask("b").err(),
        Some(Refusal::GpuBusy),
        "however long it is there"
    );
    // A renter of another watched marketplace is there already, and then the node is paused.
    assert!(other.rent(&Double::gpu(0), Class::OnDemand));
    host.tick(&coordinator, 1);
    assert!(host.lium.is_paused());

    let host = Host::new(1);
    let coordinator = host.start();
    host.lium.fault(|it| it.has_empty_job = true);
    host.tick(&coordinator, 2);
    let ask = |reference: &str| coordinator.create_hold(&cdaq(), &request(reference, &[0]));
    assert_eq!(
        ask("a").err(),
        Some(Refusal::GpuBusy),
        "it can still compute"
    );
    // Lium's page lets such a job fetch its model for two hours before it computes.
    host.tick(&coordinator, 2 * 60 * 60 / 5);
    assert_eq!(ask("b").err(), Some(Refusal::GpuBusy), "it may still begin");
    host.tick(&coordinator, 60 * 60 / 5);
    ask("c").expect("a hold");
}

/// What does not fit this machine or what hostmux knows is no answer.
#[test]
fn an_answer_that_does_not_fit_is_a_failure() {
    let host = Host::new(2);
    let adapter = host.adapter();
    let gpu = |names: &[&str]| {
        let cards: Vec<Value> = names.iter().map(|uuid| json!({"uuid": uuid})).collect();
        json!({"specs": {"gpu": {"details": cards}}})
    };
    for (field, value, why) in [
        ("id", json!(OTHER_NODE), "about another node"),
        ("executor_info", Value::Null, "not the ones of this machine"),
        ("executor_info", gpu(&["GPU-00000000"]), "not the ones"),
        ("executor_info", gpu(&["GPU-00000000", "0"]), "not the ones"),
        ("rented", Value::Null, "not as expected"),
        ("rented_gpu_uuids", Value::Null, "not as expected"),
    ] {
        host.lium.fault(|it| it.fields = [(field, value)].into());
        host.clock.advance(60 * SECOND);
        let said = error(adapter.observe());
        assert!(said.contains(why), "{field}: {said}");
    }
    host.lium.fault(|it| {
        it.fields.clear();
        it.extra_gpus = 1;
    });
    host.clock.advance(60 * SECOND);
    assert!(error(adapter.observe()).contains("not the ones"));
}

/// The host's own doing stays, and hostmux says once that it is so.
#[test]
fn a_pause_by_the_host_stays() {
    let host = Host::new(2);
    host.lium.pause_by_hand(true);
    let coordinator = host.start();
    host.tick(&coordinator, 8);
    let told = host.told();
    assert_eq!(told.matches("not by hostmux").count(), 1, "{told}");
    let hold = coordinator
        .create_hold(&cdaq(), &request("a", &[0]))
        .expect("nobody there can rent it");
    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("released");
    host.tick(&coordinator, 2);
    assert_eq!(host.sent(), [] as [bool; 0]);
    assert!(host.lium.is_paused());

    // A renter who is still there, on a node of which nobody knows how long it stays paused.
    host.lium.rent_through(&[0], Class::OnDemand);
    let adapter = host.adapter();
    assert!(!adapter.observe().expect("an observation").off_market);
    host.clock.advance(60 * SECOND);
    assert!(!adapter.observe().expect("an observation").off_market);
    assert!(error(adapter.block(&block(&[1]))).contains("knows to be its own"));
}

/// Nobody is given a GPU while the pause is so young that whoever came before it may not show yet.
#[test]
fn a_node_counts_as_blocked_only_once_it_was_paused_for_long_enough() {
    for lag in [0, 9] {
        let host = Host::new(1);
        let adapter = host.adapter();
        host.lium.fault(|it| it.lag = lag * SECOND);
        let start = host.clock.elapsed();
        adapter.block(&held(&[0])).expect("a block");
        assert!(host.clock.elapsed() - start >= (lag + 12) * SECOND, "{lag}");
    }
    // The same if the host paused it, and hostmux did nothing.
    let host = Host::new(1);
    let adapter = host.adapter();
    host.lium.fault(|it| {
        it.rent_lag = 8 * SECOND;
        it.has_no_pods = true;
    });
    host.lium.rent_through(&[0], Class::OnDemand);
    host.lium.pause_by_hand(true);
    assert!(!adapter.observe().expect("an observation").off_market);
    assert!(error(adapter.block(&block(&[0]))).contains("knows to be its own"));
}

/// A pause that does not take the node from the market is none.
#[test]
fn a_pause_without_its_effect_is_none() {
    let host = Host::new(1);
    let adapter = host.adapter();
    for listing in [json!("listed"), json!("something new"), Value::Null] {
        host.lium
            .fault(|it| it.fields = [("listing_state", listing.clone())].into());
        let start = host.clock.elapsed();
        assert!(
            error(adapter.block(&held(&[0]))).contains("can be rented"),
            "{listing}"
        );
        assert!(host.clock.elapsed() - start < CALL_LIMIT);
        let seen = adapter.observe().expect("an observation");
        assert!(seen.blocked.is_empty() && seen.unsettled, "{seen:?}");
    }
    host.lium.fault(|it| it.fields.clear());
    adapter.block(&held(&[0])).expect("a block");
    assert_eq!(host.sent(), [true], "the same pause");
    adapter.unblock(&Block::default()).expect("resumed");
    assert!(!host.lium.is_paused());
}

/// Every way in which the process can end around its requests, once it knows its pause. The next one
/// finds its way, and the node can be rented at the end.
#[test]
fn a_restart_at_any_moment_leaves_no_pause_of_hostmuxs() {
    for state in ["asking", "pausing", "paused", "resuming"] {
        for (is_paused, keep) in [
            (true, Block::default()),
            (true, held(&[0])),
            (false, Block::default()),
            (false, held(&[0])),
        ] {
            let host = Host::new(1);
            host.adapter().block(&held(&[0])).expect("a block");
            let mut text = note(&host);
            text["state"] = json!(state);
            fs::write(&host.note, text.to_string()).expect("the note");
            if !is_paused {
                host.lium.pause_by_hand(false);
            }

            let case = format!("{state} {is_paused} {keep:?}");
            let adapter = host.adapter();
            let seen = adapter.observe().expect("an observation");
            let is_proved = state == "paused" && is_paused;
            assert_eq!(seen.unsettled, !is_proved, "{case}");
            assert_eq!(seen.blocked.len(), usize::from(is_proved), "{case}");
            adapter.unblock(&keep).expect("settled");
            if !keep.gpus.is_empty() {
                adapter.block(&keep).expect("a block");
                let seen = adapter.observe().expect("an observation");
                assert_eq!(
                    (seen.blocked, seen.unsettled),
                    (gpus(&[0]), false),
                    "{case}"
                );
                adapter.unblock(&Block::default()).expect("resumed");
            }
            assert!(!host.lium.is_paused() && !host.has_pause(), "{case}");
        }
    }
}

/// Without Lium's word that hostmux made it, a pause may be the host's own.
#[test]
fn a_pause_whose_answer_was_lost_is_never_lifted() {
    let host = Host::new(1);
    let coordinator = host.start();
    host.lium.fault(|it| it.loses_answer = true);
    let asked = coordinator.create_hold(&cdaq(), &request("a", &[0]));
    assert!(asked.is_err());
    host.tick(&coordinator, 8);
    assert!(host.lium.is_paused());
    let told = host.told();
    assert_eq!(told.matches("cannot be told").count(), 1, "{told}");
    assert!(told.contains("Resume New Rentals"), "{told}");
    assert_eq!(host.sent(), [true]);
    assert!(!host.has_pause());
    // Nobody can rent it there, so others can.
    let hold = coordinator.create_hold(&cdaq(), &request("b", &[0]));
    let hold = hold.expect("nobody there can rent it");
    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("released");
    assert!(host.lium.is_paused());

    // That it is lifted is asked for by its ID, so a lost answer does no harm there.
    let host = Host::new(1);
    let adapter = host.adapter();
    adapter.block(&held(&[0])).expect("a block");
    host.lium.fault(|it| it.loses_answer = true);
    adapter.unblock(&Block::default()).expect("resumed");
    assert!(!host.lium.is_paused() && !host.has_pause());
}

/// What Lium says of the pause decides whose it is.
#[test]
fn only_a_pause_that_lium_calls_hostmuxs_is_taken_for_it() {
    for (field, value, why) in [
        ("paused_by_this_call", json!(false), "did not make"),
        ("pause_id", Value::Null, "which pause that is"),
        ("pause_id", json!("../../1"), "which pause that is"),
        ("id", json!(OTHER_NODE), "about another node"),
        ("paused_by_this_call", Value::Null, "not as expected"),
    ] {
        let host = Host::new(1);
        let adapter = host.adapter();
        host.lium
            .fault(|it| it.pause_fields = [(field, value)].into());
        let said = error(adapter.block(&held(&[0])));
        assert!(said.contains(why), "{field}: {said}");
        adapter
            .unblock(&Block::default())
            .expect("nothing of its own");
        assert!(host.lium.is_paused(), "{field}");
        assert_eq!(host.sent(), [true], "{field}");
        assert!(!host.has_pause());
    }
}

/// The host resumes the node and pauses it again. hostmux's pause is over, and theirs stays.
#[test]
fn another_pause_in_its_place_is_not_lifted() {
    let host = Host::new(1);
    let adapter = host.adapter();
    adapter.block(&held(&[0])).expect("a block");
    host.lium.pause_by_hand(true);
    host.clock.advance(60 * SECOND);
    let seen = adapter.observe().expect("an observation");
    assert!(seen.blocked.is_empty() && !seen.off_market, "{seen:?}");
    // That an answer does not show its own is no proof. Lium's word on that very pause is.
    assert!(seen.unsettled && host.has_pause(), "{seen:?}");
    adapter.unblock(&Block::default()).expect("settled");
    let seen = adapter.observe().expect("an observation");
    assert!(seen.notices[0].contains("did not make"), "{seen:?}");
    assert_eq!(seen.notices.len(), 1);
    assert!(host.lium.is_paused() && !host.has_pause());
    assert_eq!(host.sent(), [true, false]);

    // The same while somebody has a GPU. The other pause keeps the node closed.
    let host = Host::new(1);
    let adapter = host.adapter();
    adapter.block(&held(&[0])).expect("a block");
    host.lium.pause_by_hand(true);
    host.clock.advance(60 * SECOND);
    adapter.observe().expect("an observation");
    adapter.unblock(&held(&[0])).expect("nothing to do");
    assert!(error(adapter.block(&held(&[0]))).contains("did not make"));
    adapter.block(&held(&[0])).expect("the other one holds");
    assert!(!host.has_pause() && host.lium.is_paused());
    let told = adapter.observe().expect("an observation").notices;
    assert!(
        told.len() == 1 && told[0].contains("did not make"),
        "{told:?}"
    );

    // The same right before hostmux lifts its own.
    let host = Host::new(1);
    let adapter = host.adapter();
    adapter.block(&held(&[0])).expect("a block");
    host.lium.after_node(|lium| lium.pause_by_hand(true));
    adapter
        .unblock(&Block::default())
        .expect("its own has gone");
    assert!(host.lium.is_paused() && !host.has_pause());
    assert_eq!(host.sent(), [true, false]);
}

/// A clear no leaves nothing open. An answer that is none does, for as long as it can still come.
#[test]
fn a_request_without_an_effect_is_told_and_asked_again() {
    let host = Host::new(1);
    let adapter = host.adapter();
    host.lium
        .fault(|it| it.refuses = Some((403, "scope_missing")));
    let refused = adapter.block(&held(&[0]));
    assert!(matches!(&refused, Err(AdapterError::Denied(why)) if why.contains("scope_missing")));
    assert!(!host.has_pause());
    host.lium.fault(|it| {
        it.refuses = None;
        it.set_answer = Some((500, json!({})));
    });
    assert!(adapter.block(&held(&[0])).is_err());
    assert!(host.has_pause());
    // Another try that is refused takes no note away.
    host.lium
        .fault(|it| it.refuses = Some((403, "scope_missing")));
    assert!(adapter.block(&held(&[0])).is_err());
    assert!(host.has_pause());
    host.lium.fault(|it| it.refuses = None);
    adapter.block(&held(&[0])).expect("a block");
    assert!(host.lium.is_paused());
    adapter.unblock(&Block::default()).expect("resumed");

    // Lium says yes and does nothing.
    host.lium.fault(|it| it.ignores = true);
    let start = host.clock.elapsed();
    assert!(error(adapter.block(&held(&[0]))).contains("can be rented"));
    assert!(host.clock.elapsed() - start < CALL_LIMIT);
    adapter.unblock(&Block::default()).expect("nothing to do");
    assert!(!host.has_pause());
}

/// The ID that only this process knows is not lost when it cannot be written down at once.
#[test]
fn a_pause_that_cannot_be_written_down_is_not_forgotten() {
    let host = Host::new(1);
    let adapter = host.adapter();
    let way = host.note.with_extension("json.new");
    let barred = way.clone();
    host.lium
        .after_change(move |_| fs::create_dir(barred).expect("a directory"));
    assert!(error(adapter.block(&held(&[0]))).contains("cannot be written"));
    assert!(host.lium.is_paused());
    assert!(error(adapter.observe()).contains("cannot be written"));
    fs::remove_dir(&way).expect("it goes");
    adapter.unblock(&Block::default()).expect("resumed");
    assert!(!host.lium.is_paused() && !host.has_pause());
}

/// Lium says yes to the end of a pause, and still shows it. So it is not over.
#[test]
fn a_pause_is_over_only_once_lium_shows_that() {
    let host = Host::new(1);
    let adapter = host.adapter();
    adapter.block(&held(&[0])).expect("a block");
    host.lium.fault(|it| it.ignores = true);
    let start = host.clock.elapsed();
    assert!(error(adapter.unblock(&Block::default())).contains("still shows"));
    assert!(host.clock.elapsed() - start < CALL_LIMIT);
    assert!(host.has_pause());
    host.lium.fault(|it| it.ignores = false);
    adapter.unblock(&Block::default()).expect("resumed");
    assert!(!host.lium.is_paused() && !host.has_pause());
}

/// No node is paused that hostmux could not resume.
#[test]
fn nothing_is_paused_without_a_note_on_the_disk() {
    let mut host = Host::new(1);
    host.note = host.note.join("no-such-directory").join("note.json");
    assert!(error(host.adapter().block(&held(&[0]))).contains("cannot be written"));
    assert_eq!(host.sent(), [] as [bool; 0]);
}

/// A note that cannot be read decides nothing.
#[test]
fn a_damaged_note_lifts_no_pause() {
    let host = Host::new(1);
    for text in ["not JSON", "{}"] {
        fs::write(&host.note, text).expect("a file");
        host.lium.pause_by_hand(true);
        let adapter = host.adapter();
        let seen = adapter.observe().expect("an observation");
        assert!(seen.wrong.is_some() && !seen.off_market && seen.blocked.is_empty());
        assert!(adapter.unblock(&Block::default()).is_err());
        assert!(host.lium.is_paused());
        host.lium.pause_by_hand(false);
        adapter.unblock(&Block::default()).expect("nothing to do");
        assert!(!host.has_pause());
    }
    assert_eq!(host.sent(), [] as [bool; 0]);
    // Nor does one about another node say anything of this one.
    host.adapter().block(&held(&[0])).expect("a block");
    let text = note(&host).to_string().replace(NODE, OTHER_NODE);
    fs::write(&host.note, text).expect("the note");
    let seen = host.adapter().observe().expect("an observation");
    assert!(seen.wrong.is_some() && seen.blocked.is_empty(), "{seen:?}");
    // Unless there is no pause of hostmux's on that one. Then the host's here is the host's.
    host.adapter()
        .unblock(&Block::default())
        .expect_err("damaged");
    let over = json!({"format": 1, "node": OTHER_NODE, "state": "lifted", "pause": null});
    fs::write(&host.note, over.to_string()).expect("the note");
    let seen = host.adapter().observe().expect("an observation");
    assert!(seen.wrong.is_none() && seen.notices.len() == 1, "{seen:?}");
}

/// A key that ended gives nobody a GPU and lifts nothing. Renters are still seen, and their GPUs
/// kept from every other marketplace.
#[test]
fn a_key_that_ended_fails_on_the_safe_side() {
    for is_refused in [false, true] {
        a_key_ends(is_refused);
    }
}

fn a_key_ends(is_refused: bool) {
    let mut host = Host::new(2);
    host.lium.fault(|it| it.refuses_strange_keys = is_refused);
    let other = Arc::new(FakeAdapter::new(name("watched"), Scope::Gpu));
    host.others.push(other.clone());
    let coordinator = host.start();
    let hold = coordinator
        .create_hold(&cdaq(), &request("a", &[0]))
        .expect("a hold");
    host.lium.fault(|it| it.key_is_over = true);
    host.tick(&coordinator, 8);
    let told = host.told();
    assert!(told.contains(LAST_DAY), "{told}");
    let refused = coordinator.create_hold(&cdaq(), &request("b", &[1]));
    assert!(refused.is_err());
    host.lium.rent_through(&[1], Class::OnDemand);
    host.tick(&coordinator, 8);
    assert!(other.blocked().contains(&Double::gpu(1)));
    drop(coordinator.release_hold(&cdaq(), &hold.id, None));
    assert!(host.lium.is_paused());
    assert!(host.has_pause(), "what is known of the pause is kept");

    // With a new key everything goes on.
    host.lium.finish(1);
    host.lium.fault(|it| it.key_is_over = false);
    host.tick(&coordinator, 8);
    assert!(!host.lium.is_paused());
}

/// Lium answers whoever asks. That an answer came says nothing of the key.
#[test]
fn a_strangers_answer_is_not_taken_for_the_owners() {
    let host = Host::new(1);
    let adapter = host.adapter_with(&format!("lpk_of-somebody-else@{LAST_DAY}"));
    assert!(matches!(adapter.health(), Err(AdapterError::Denied(_))));
    assert!(matches!(adapter.look(), Err(AdapterError::Denied(_))));
    let seen = adapter.observe().expect("an observation");
    assert!(matches!(seen.wrong, Some(AdapterError::Denied(_))));
    assert!(matches!(
        adapter.block(&held(&[0])),
        Err(AdapterError::Denied(_))
    ));
    assert!(matches!(
        adapter.unblock(&Block::default()),
        Err(AdapterError::Denied(_))
    ));
    // One that can only read is the owner's, and shows at the first pause that it is too little.
    let adapter = host.adapter_with(&format!("{READING_KEY}@{LAST_DAY}"));
    adapter.health().expect("well");
    assert!(matches!(
        adapter.block(&held(&[0])),
        Err(AdapterError::Denied(_))
    ));
    assert!(!host.lium.is_paused() && !host.has_pause());
}

/// The day goes with the key, and the host is told in good time, a few times.
#[test]
fn the_end_of_the_key_is_told_in_good_time() {
    for text in [
        "lpk_abcdef@2026-02-01",
        " lpk_abcdef 2026-02-01\n",
        "lpk_abcdef, 2026-02-01",
    ] {
        assert_eq!(
            Pass::new(text).expect("a key").line(),
            "lpk_abcdef@2026-02-01"
        );
    }
    for (text, why) in [
        ("lpk_secret", "does not say when"),
        ("lpk_secret@", "not written like"),
        ("lpk_secret@soon", "not written like"),
        ("lpk_secret@2026-02-30", "not written like"),
        ("secret@2026-02-01", "no key of Lium's"),
    ] {
        let said = Pass::new(text).expect_err("no key");
        assert!(said.contains(why) && !said.contains("secret"), "{said}");
    }
    let pass = Pass::new("lpk_abcdef@2026-02-01").expect("a key");
    let at = |text: &str| Timestamp::try_from(text.to_owned()).expect("a time");
    assert_eq!(pass.warning(at("2026-01-17T23:59:59Z")), None);
    for (time, said) in [
        ("2026-01-18T00:00:00Z", "in 14 days"),
        ("2026-02-01T23:59:59Z", "ends today"),
        ("2026-02-02T00:00:00Z", "ended on 2026-02-01"),
    ] {
        let warning = pass.warning(at(time)).expect("a warning");
        assert!(warning.contains(said), "{warning}");
    }

    let host = Host::new(1);
    let adapter = host.adapter_with(&format!("{KEY}@2026-01-20"));
    let mut told = Vec::new();
    for _ in 0..24 {
        for _ in 0..2 {
            let seen = adapter.observe().expect("an observation");
            told.extend(seen.notices);
        }
        host.clock.advance(86_400 * SECOND);
    }
    let said = [
        "in 14 days",
        "in 7 days",
        "in 3 days",
        "in 1 day.",
        "ends today",
        "ended on",
    ];
    assert_eq!(told.len(), said.len(), "{told:?}");
    for (told, said) in told.iter().zip(said) {
        assert!(told.contains(said), "{told}");
    }
}

/// Nothing that came back is repeated, and no key.
#[test]
fn no_message_holds_a_key_or_what_lium_sent() {
    let host = Host::new(1);
    let planted = format!("{KEY} {SECRETS}");
    let named = json!({"error": {"code": KEY, "message": planted}}).to_string();
    let worded = json!({"detail": {"code": planted}}).to_string();
    for (status, body) in [
        (400, named),
        (409, worded),
        (404, json!({"detail": planted}).to_string()),
        (200, json!({"id": planted}).to_string()),
        (500, planted.clone()),
        (302, planted.clone()),
        (403, planted.clone()),
        (200, planted.clone()),
    ] {
        host.lium.fault(|it| it.answer = Some((status, body)));
        let adapter = host.adapter();
        let said = format!("{:?} {:?}", adapter.health(), adapter.observe());
        assert!(said.starts_with("Err"), "{said}");
        assert!(!said.contains("invented"), "{said}");
    }
    // A redirect says nothing against the key.
    host.lium.fault(|it| it.answer = Some((302, String::new())));
    let said = host.adapter().health();
    assert!(
        matches!(&said, Err(AdapterError::Failed(why)) if why.contains("moved")),
        "{said:?}"
    );
}

/// Lium says for how long hostmux is to wait, and it does.
#[test]
fn it_waits_for_as_long_as_lium_asks() {
    let host = Host::new(1);
    let adapter = host.adapter();
    host.lium.fault(|it| it.too_often = Some(7));
    let start = host.clock.elapsed();
    adapter.health().expect("well");
    assert!(host.clock.elapsed() - start >= 7 * SECOND);
    host.clock.advance(60 * SECOND);
    host.lium.fault(|it| it.too_often = Some(100));
    assert!(matches!(
        adapter.health(),
        Err(AdapterError::Unreachable(_))
    ));
    let asked = host.lium.log().len();
    assert!(adapter.observe().is_err());
    assert_eq!(host.lium.log().len(), asked, "nothing is asked before that");
    host.clock.advance(100 * SECOND);
    adapter.observe().expect("an observation");
}

/// A look every few seconds does not ask each time, unless something has changed.
#[test]
fn it_asks_no_more_often_than_it_says() {
    let host = Host::new(1);
    let coordinator = host.start();
    let asked = || {
        let before = host.lium.log().len();
        host.tick(&coordinator, 60);
        host.lium.log().len() - before
    };
    let idle = asked();
    assert!((20..=32).contains(&idle), "{idle} in five minutes");
    host.lium.rent_through(&[0], Class::OnDemand);
    host.tick(&coordinator, 1);
    let gpus = coordinator.view(&cdaq()).gpus.expect("the GPUs");
    assert!(!gpus[0].available, "{gpus:?}");
    let rented = asked();
    assert!((20..=32).contains(&rented), "{rented} in five minutes");
}

/// Reads, the pause and its removal: this is all that an adapter asks that the coordinator has.
#[test]
fn a_coordinator_makes_no_other_call() {
    let host = Host::new(2);
    let coordinator = host.start();
    let hold = coordinator
        .create_hold(&cdaq(), &request("a", &[0]))
        .expect("a hold");
    host.tick(&coordinator, 8);
    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("released");
    host.lium.fault(|it| it.key_is_over = true);
    host.tick(&coordinator, 8);
    let known = [
        ("GET", format!("/executors/{NODE}")),
        ("GET", format!("/executors/{NODE}/pods")),
        ("POST", format!("/executors/{NODE}/new-rentals/pause")),
        ("DELETE", format!("/executors/{NODE}/new-rentals/pause")),
    ];
    for (method, target, _) in host.lium.log() {
        let path = target.split('?').next().expect("a path").to_owned();
        assert!(
            known.contains(&(method.as_str(), path)),
            "{method} {target}"
        );
    }
    // What could pay, sell, add, remove or end anything is not even in the list.
    let changes = CALLS.iter().filter(|(method, ..)| *method != "GET");
    let changes: Vec<&str> = changes.map(|(_, path, _)| *path).collect();
    assert_eq!(
        changes,
        [
            "/executors/{node}/new-rentals/pause",
            "/executors/{node}/new-rentals/pause?pause_id={pause}",
            "/executors/{node}/update-price",
        ]
    );
    assert!(!is_listed("DELETE", &format!("/executors/{NODE}")));
    assert!(!is_listed(
        "DELETE",
        &format!("/executors/{NODE}/new-rentals/pause")
    ));
}

/// What setup sends is the host's price, and it is there before that counts as done.
#[test]
fn a_price_is_sent_once_and_read_back() {
    let host = Host::new(1);
    let adapter = host.adapter();
    let stopped = adapter.list(2.5, &|_| Err("a hold stands".to_owned()));
    assert!(stopped.is_err_and(|(has_changed, _)| !has_changed));
    assert_eq!(host.lium.sent(), [] as [Value; 0]);
    adapter.list(2.5, &|_| Ok(())).expect("priced");
    let sent = json!({"price_per_gpu": 2.5, "apply_after_current_rental": true});
    assert_eq!(host.lium.sent(), [sent]);
    assert_eq!(adapter.look().expect("a look").price, Some(2.5));

    host.lium
        .fault(|it| it.refuses = Some((400, "price_below_min")));
    let (has_changed, why) = adapter.list(0.1, &|_| Ok(())).expect_err("refused");
    assert!(
        !has_changed && why.to_string().contains("price_below_min"),
        "{why}"
    );
    host.lium.fault(|it| {
        it.refuses = None;
        it.ignores = true;
    });
    let (has_changed, why) = adapter.list(3.0, &|_| Ok(())).expect_err("unclear");
    assert!(
        has_changed && why.to_string().contains("does not show"),
        "{why}"
    );

    // The limits are somebody else's page, and it gets no key.
    let limits = adapter.limits(MODEL).expect("an answer").expect("limits");
    assert_eq!(
        (limits.least, limits.most, limits.soft),
        (LIMITS.0, LIMITS.1, Some(LIMITS.2))
    );
    assert_eq!(adapter.limits("No such GPU").expect("an answer"), None);
    let log = host.lium.log();
    let mut asked = log
        .iter()
        .filter(|(_, target, _)| target == "/api/machines");
    assert!(asked.all(|(.., has_key)| !has_key));
}

/// Each part of a day counts, and a day of which Lium does not know one yet has no figure.
#[cfg(feature = "usage")]
#[test]
fn a_days_earnings_are_the_sum_of_what_lium_says() {
    use hostmux::usage::Day;
    use hostmux::usage::earnings::{Earnings, NoStatement, Source};

    let host = Host::new(1);
    let adapter = host.adapter();
    assert!(adapter.earnings().is_none());
    let adapter = adapter
        .with_earnings(&host.lium.address(), host.clock.clone())
        .expect("a reader");
    let reader: Arc<dyn Earnings> = adapter.earnings().expect("a reader");
    let day = |text: &str| Day::try_from(text.to_owned()).expect("a day");
    let row = |date: &str, node: &str, idle: Value| {
        json!({"date": date, "node_id": node, "rental_usd": 10.0, "adjustments_usd": -1.5,
               "idle_usd": idle, "idle_settling": false, "rented_extra_usd": 0.25})
    };
    host.lium.fault(|it| {
        it.days = json!([
            row("2025-08-01", NODE, json!(1.0)),
            row("2025-12-30", NODE, json!(2.0)),
            row("2025-12-30", OTHER_NODE, json!(900.0)),
            row("2025-12-31", NODE, Value::Null),
        ]);
        it.payments = json!([{"at": "2025-12-29T10:00:00Z", "status": "paid", "amount_usd": 12.5,
            "rail": "x", "tx_hash": SECRETS, "parts": []}]);
    });
    let said = reader
        .read(day("2025-07-01"), day("2026-01-01"))
        .expect("a statement");
    let days: Vec<(String, String)> = said
        .days
        .iter()
        .map(|(day, it)| (day.to_string(), it.amount.to_string()))
        .collect();
    let expected = [("2025-08-01", "9.75"), ("2025-12-30", "10.75")];
    assert_eq!(
        days,
        expected.map(|(day, sum)| (day.to_owned(), sum.to_owned()))
    );
    assert!(said.days.values().all(|it| it.source == Source::Reported));
    assert_eq!(said.unit, "USD");
    let payouts = said.payouts.expect("the payments");
    assert_eq!(payouts.len(), 1);
    assert_eq!(
        (payouts[0].amount.to_string().as_str(), &*payouts[0].state),
        ("12.50", "paid")
    );

    // A day that is not final is none, also if Lium has a number for it.
    for (field, value) in [
        ("idle_settling", json!(true)),
        ("idle_usd", Value::Null),
        ("rented_extra_usd", Value::Null),
    ] {
        host.lium.fault(|it| {
            it.days = json!([row("2025-12-30", NODE, json!(0.0))]);
            it.days[0][field] = value;
        });
        let said = reader.read(day("2025-12-01"), day("2026-01-01"));
        assert!(said.expect("a statement").days.is_empty(), "{field}");
    }
    // Without the idle pay there are only parts.
    host.lium.fault(|it| {
        it.days = json!([row("2025-12-30", NODE, json!(1.0))]);
        it.has_no_idle_pay = true;
    });
    let refused = reader.read(day("2025-12-01"), day("2026-01-01"));
    assert!(
        matches!(refused, Err(NoStatement::Failed { .. })),
        "{refused:?}"
    );

    host.lium.fault(|it| it.key_is_over = true);
    let refused = reader.read(day("2025-12-01"), day("2026-01-01"));
    let Err(NoStatement::Failed { message }) = refused else {
        panic!("{refused:?}");
    };
    assert!(message.contains("e-mail address or Google"), "{message}");
}
