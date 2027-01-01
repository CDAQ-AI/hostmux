//! The adapter for Clore.ai, against a double of Clore.ai, and some of it under a coordinator.
//! Time is the test's own, so nothing here waits.

#![cfg(feature = "clore")]

#[path = "support/clore_host.rs"]
#[allow(dead_code)]
mod clore_host;
#[path = "../tools/cloredouble/mod.rs"]
#[allow(dead_code)]
mod cloredouble;
#[path = "support/contract.rs"]
mod contract;
#[path = "support/temp.rs"]
mod temp;
#[path = "support/world.rs"]
#[allow(dead_code)]
mod world;

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use clore_host::{Host, block, held, request};
use cloredouble::{Double, INIT_TOKEN, KEY, NAME, OTHER_NAME, OTHER_SERVER, SERVER};
use hostmux::adapter::clore::{Cost, Currency, Price, Terms};
use hostmux::adapter::fake::FakeAdapter;
use hostmux::adapter::{Adapter, AdapterError, Block, CALL_LIMIT, Scope};
use hostmux::clock::{Clock, ManualClock};
use hostmux::coordinator::{Alert, Refusal, TICK};
#[cfg(feature = "priority")]
use hostmux::coordinator::{HoldRequest, Priority};
use hostmux::names::{Class, GpuId};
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
        self.0.clore.rent(slot(gpu), class)
    }
    fn finish(&self, gpu: &GpuId) {
        self.0.clore.finish(slot(gpu));
    }
    fn rent_inside_next_observe(&self, gpu: &GpuId) {
        let slot = slot(gpu);
        let rent = move |clore: &Double| clore.rent_through(slot, Class::OnDemand);
        self.0.clore.after_config(rent);
    }
    fn hang(&self, hangs: bool) {
        self.0.clore.fault(|faults| faults.hangs = hangs);
    }
    fn hang_machine(&self, hangs: bool) {
        self.0.clore.fault(|faults| {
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

fn error(result: Result<impl std::fmt::Debug, AdapterError>) -> String {
    result.expect_err("a refusal").to_string()
}

fn gpus(slots: &[u32]) -> BTreeSet<GpuId> {
    slots.iter().map(|slot| Double::gpu(*slot)).collect()
}

#[test]
fn a_hold_hides_the_server_and_its_end_shows_it_with_the_same_listing() {
    let host = Host::new(2);
    let listing = host.clore.listing();
    let coordinator = host.start();
    let hold = coordinator
        .create_hold(&cdaq(), &request("a", &[0]))
        .expect("a hold");
    assert!(host.clore.is_hidden());
    assert!(!host.clore.rent(1, Class::OnDemand), "the whole server");

    // It stays so without another request that changes anything, over a restart too.
    host.tick(&coordinator, 5);
    drop(coordinator);
    let coordinator = host.start();
    host.tick(&coordinator, 5);
    assert_eq!(host.sent(), [false]);

    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("released");
    assert!(!host.clore.is_hidden());
    assert_eq!(host.sent(), [false, true]);
    assert_eq!(host.clore.listing(), listing);
    assert!(!host.note.exists());
    assert!(host.clore.rent(1, Class::OnDemand));
    assert_eq!(host.told(), "");
}

/// A renter who was first has the GPU, and the server shows again at once.
#[test]
fn a_race_that_a_renter_wins_leaves_nothing_behind() {
    let host = Host::new(1);
    let coordinator = host.start();
    // After the look that found it free. The renter shows late.
    host.clore.fault(|faults| {
        faults.rent_lag = 8 * SECOND;
        faults.order_name = Some("somebody-");
    });
    host.clore
        .after_config(|clore| assert!(clore.rent(0, Class::OnDemand)));
    let lost = coordinator.create_hold(&cdaq(), &request("a", &[0]));
    assert_eq!(lost.err(), Some(Refusal::GpuHeld));
    assert!(!host.clore.is_hidden());
}

/// The second marketplace is blocked in the very look that shows a renter on the first, and a
/// rental on both is told.
#[test]
fn a_renter_there_blocks_another_watched_marketplace_and_the_other_way_round() {
    let mut host = Host::new(2);
    let other = Arc::new(FakeAdapter::new(name("watched"), Scope::Gpu));
    host.others.push(other.clone());
    let coordinator = host.start();
    assert!(host.clore.rent(0, Class::OnDemand));
    host.tick(&coordinator, 1);
    assert_eq!(other.blocked(), gpus(&[0, 1]), "it could be either");
    host.clore.finish(0);
    host.tick(&coordinator, 2);
    assert_eq!(other.blocked(), gpus(&[]));

    assert!(other.rent(&Double::gpu(1), Class::OnDemand));
    host.tick(&coordinator, 1);
    assert!(host.clore.is_hidden());
    assert_eq!(host.told(), "");
    host.clore.rent_through(1, Class::OnDemand);
    host.tick(&coordinator, 1);
    let alerts = host.alerts.take();
    let is_double = |alert: &&Alert| matches!(alert, Alert::DoubleBooking { .. });
    assert_eq!(alerts.iter().filter(is_double).count(), 1, "{alerts:?}");
}

/// Nobody can say which GPUs a renter of a part has. A container says of its own GPUs that they
/// are in use, and of no other that it is free.
#[test]
fn what_it_cannot_tell_counts_as_taken() {
    let host = Host::new(4);
    let adapter = host.adapter();
    // The GPUs of containers, how many are rented somewhere, and what is busy.
    let rented = || {
        let seen = adapter.observe().expect("an observation");
        let somewhere = seen.somewhere.map(|it| {
            assert_eq!(it.among, gpus(&[0, 1, 2, 3]));
            it.count
        });
        let placed: BTreeSet<GpuId> = seen.rentals.into_keys().collect();
        (placed, somewhere, seen.busy)
    };
    let none = gpus(&[]);
    host.clore
        .rent_at(vec![0, 1], Class::OnDemand, "bitcoin", 0.001);
    assert_eq!(rented(), (gpus(&[0, 1]), Some(2), none.clone()));
    host.clore.fault(|it| {
        it.order_name = Some("somebody-");
        it.containers = vec![("clore-order-1", vec![2, 3])];
    });
    assert_eq!(rented(), (gpus(&[2, 3]), Some(2), none.clone()), "one left");
    host.clore.fault(|it| it.containers.clear());
    // The least that is said, and never that it is all.
    for (field, value, count) in [
        ("rented_gpus", json!(1), 1),
        ("rented_gpus", json!(4), 2),
        ("rented_gpus", Value::Null, 2),
        ("tenants", Value::Null, 2),
        ("tenants", json!([]), 1),
        ("tenants", json!([{}]), 2),
        ("rental_state", json!("full"), 2),
        ("rental_status", json!(1), 2),
    ] {
        host.clore.fault(|it| it.fields = [(field, value)].into());
        assert_eq!(
            rented(),
            (none.clone(), Some(count), none.clone()),
            "{field}"
        );
    }
    host.clore
        .fault(|it| it.fields = [("rental_status", json!(3))].into());
    let seen = adapter.observe().expect("an observation").somewhere;
    let class = seen.map(|it| it.class);
    assert_eq!(class, Some(Class::OnDemand), "a fixed price in dollars");
    host.clore.fault(|it| {
        let more = [("rented_gpus", json!(4)), ("tenants", Value::Null)];
        it.fields = [("rental_status", json!(1))]
            .into_iter()
            .chain(more)
            .collect();
    });
    let seen = adapter.observe().expect("an observation").somewhere;
    let said = seen.map(|it| (it.count, it.class));
    assert_eq!(said, Some((3, Class::Interruptible)), "a part is not all");
    host.clore.fault(|it| it.fields.clear());
    host.clore
        .rent_at(vec![2, 3], Class::OnDemand, "bitcoin", 0.001);
    assert_eq!(rented(), (gpus(&[0, 1, 2, 3]), None, none.clone()));

    host.clore.finish(0);
    host.clore.finish(2);
    for (field, value) in [
        ("rental_status", json!(9)),
        ("rental_status", Value::Null),
        ("rental_state", json!("partial")),
        ("rented_gpus", json!(1)),
        ("tenants", json!([{}])),
    ] {
        host.clore.fault(|it| it.fields = [(field, value)].into());
        assert_eq!(rented(), (none.clone(), Some(1), none.clone()), "{field}");
    }

    // A container that outlives its order keeps its GPUs, or all if it names none.
    host.clore.fault(|it| {
        it.fields.clear();
        it.containers = vec![("clore-order-1", vec![2]), ("clore-helper", vec![])];
    });
    assert_eq!(rented(), (none.clone(), None, gpus(&[2])));
    host.clore
        .fault(|it| it.containers = vec![("clore-order-1", vec![])]);
    assert_eq!(rented(), (none, None, gpus(&[0, 1, 2, 3])));
}

/// One renter has left and their container still runs. Another one has come, and theirs is not up
/// yet. So there is one renter and one container, and they are not the same one's.
#[test]
fn a_container_that_is_left_stands_for_nobody_else() {
    for is_hidden in [false, true] {
        let host = Host::new(3);
        let coordinator = host.start();
        host.clore.fault(|it| {
            it.order_name = Some("not-yet-");
            it.containers = vec![("clore-order-1", vec![0])];
        });
        if is_hidden {
            let hold = coordinator.create_hold(&cdaq(), &request("a", &[2]));
            hold.expect("nobody is there");
            assert!(host.clore.is_hidden());
        }
        host.clore.rent_through(1, Class::OnDemand);
        host.tick(&coordinator, 1);
        let lost = coordinator.create_hold(&cdaq(), &request("b", &[1]));
        assert_eq!(lost.err(), Some(Refusal::GpuHeld), "{is_hidden}");
    }
}

/// Renters of a part come and go beside a hold, and their containers later than they do. The
/// host is told of a double booking only for a container on the held GPU.
#[test]
fn a_renter_of_a_part_is_no_double_booking_of_a_held_gpu() {
    let host = Host::new(3);
    let coordinator = host.start();
    let hold = coordinator
        .create_hold(&cdaq(), &request("a", &[2]))
        .expect("a hold");
    host.clore.fault(|it| {
        it.order_name = Some("not-yet-");
        it.containers = vec![("clore-order-1", vec![0])];
    });
    host.clore.rent_through(0, Class::OnDemand);
    host.clore.rent_through(1, Class::OnDemand);
    host.tick(&coordinator, 2);
    host.clore.finish(0);
    host.tick(&coordinator, 2);
    drop(coordinator);
    let coordinator = host.start();
    host.tick(&coordinator, 2);
    let met = || {
        let view = coordinator.view(&cdaq());
        let gpus = view.gpus.expect("the GPUs");
        let mut holds = gpus.iter().flat_map(|gpu| &gpu.holds);
        holds.any(|it| it.conflict_since.is_some())
    };
    let told = host.told();
    assert!(!told.contains("DOUBLE BOOKING") && !met(), "{told}");
    assert_eq!(told.matches("cannot tell").count(), 2, "one a run: {told}");
    assert!(host.clore.is_hidden(), "for the hold");

    host.clore
        .fault(|it| it.containers = vec![("clore-order-2", vec![2])]);
    host.tick(&coordinator, 2);
    let told = host.told();
    assert_eq!(told.matches("DOUBLE BOOKING").count(), 1, "{told}");
    assert!(met());
    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("released");
}

/// Nobody there can be made to leave, so nobody is kept waiting for it.
#[cfg(feature = "priority")]
#[test]
fn a_renter_of_the_spot_market_is_not_waited_for() {
    let mut host = Host::new(1);
    host.priority = Priority::OnDemandFirst;
    let coordinator = host.start();
    assert!(host.clore.rent(0, Class::Interruptible));
    let wait = Duration::from_secs(60);
    let start = host.clock.elapsed();
    let asked = coordinator.create_hold(
        &cdaq(),
        &HoldRequest {
            wait,
            ..request("a", &[0])
        },
    );
    assert_eq!(asked.err(), Some(Refusal::GpuHeld));
    assert!(host.clock.elapsed() - start < wait);
    assert!(!coordinator.view(&cdaq()).gpus.expect("the GPUs")[0].reclaimable);
    assert_eq!(host.sent(), [] as [bool; 0]);
}

/// What does not fit this machine or what hostmux knows is no answer.
#[test]
fn an_answer_that_does_not_fit_is_a_failure() {
    let host = Host::new(2);
    let adapter = host.adapter();
    for (field, value, why) in [
        (
            "visibility",
            json!("maintenance"),
            "whether the server can be rented",
        ),
        ("specs", json!({"gpu": "3x Simulated GPU"}), "counts 3 GPUs"),
        ("total_gpus", json!(1), "an unknown number of GPUs"),
        ("specs", Value::Null, "an unknown number of GPUs"),
    ] {
        host.clore.fault(|it| it.fields = [(field, value)].into());
        let said = error(adapter.observe());
        assert!(said.contains(why), "{field}: {said}");
    }
}

/// The host's own doing stays, and hostmux says once that it is so.
#[test]
fn a_server_that_its_host_hid_stays_hidden() {
    let host = Host::new(1);
    host.clore.by_hand(|it| *it.is_hidden = true);
    let coordinator = host.start();
    host.tick(&coordinator, 2);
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
    assert!(host.clore.is_hidden());

    // A renter who is still there, on a server of which nobody knows how long it stays hidden.
    host.clore.rent_through(0, Class::OnDemand);
    let adapter = host.adapter();
    assert!(!adapter.observe().expect("an observation").off_market);
    assert!(error(adapter.block(&block(&[0]))).contains("not by hostmux"));

    // Nor is it off the market once somebody rents a part, and no container shows which.
    let host = Host::new(2);
    host.clore.by_hand(|it| *it.is_hidden = true);
    host.clore.fault(|it| it.order_name = Some("somebody-"));
    let adapter = host.adapter();
    let is_off = || adapter.observe().expect("an observation").off_market;
    is_off();
    host.clock.advance(60 * SECOND);
    assert!(is_off());
    host.clore.rent_through(0, Class::OnDemand);
    assert!(!is_off());
}

/// Every way in which the process can end around its requests. The next one finds its way, and the
/// server shows at the end with the listing that it had.
#[test]
fn a_restart_at_any_moment_leaves_no_server_hidden() {
    let states = ["hiding", "hidden", "reopened", "showing"];
    for (state, is_hidden) in states.iter().flat_map(|it| [(it, true), (it, false)]) {
        for keep in [Block::default(), held(&[0])] {
            let host = Host::new(1);
            let listing = host.clore.listing();
            host.adapter().block(&held(&[0])).expect("a block");
            let text = fs::read_to_string(&host.note).expect("the note");
            let text = text.replace("\"hidden\"", &format!("\"{state}\""));
            fs::write(&host.note, text).expect("the note");
            host.clore.by_hand(|it| *it.is_hidden = is_hidden);

            let case = format!("{state} {is_hidden} {keep:?}");
            let adapter = host.adapter();
            let seen = adapter.observe().expect("an observation");
            let is_proved = *state == "hidden" && is_hidden;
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
                adapter.unblock(&Block::default()).expect("shown");
            }
            assert!(!host.clore.is_hidden() && !host.note.exists(), "{case}");
            assert_eq!(host.clore.listing(), listing, "{case}");
        }
    }
}

/// An answer that is lost says nothing. One that says yes is not believed before it shows.
#[test]
fn only_what_clore_shows_later_counts() {
    let host = Host::new(1);
    let adapter = host.adapter();
    host.clore.fault(|it| {
        it.loses_answer = true;
        it.lag = 15 * SECOND;
    });
    let start = host.clock.elapsed();
    adapter.block(&held(&[0])).expect("a block");
    assert!(host.clock.elapsed() - start >= 15 * SECOND);
    assert_eq!(host.sent(), [false], "it is asked once");
    host.clore.fault(|it| it.loses_answer = true);
    adapter.unblock(&Block::default()).expect("shown");
    assert!(!host.clore.is_hidden());

    host.clore.fault(|it| {
        it.lag = Duration::ZERO;
        it.ignores = true;
    });
    let start = host.clock.elapsed();
    assert!(error(adapter.block(&held(&[0]))).contains("can be rented"));
    assert!(host.clock.elapsed() - start < CALL_LIMIT);
    let seen = adapter.observe().expect("an observation");
    assert!(seen.blocked.is_empty() && seen.unsettled);

    // A clear no leaves nothing open, once what was asked before is settled.
    adapter.unblock(&Block::default()).expect("nothing to do");
    host.clore.fault(|it| {
        it.ignores = false;
        it.refuses = Some(6);
    });
    assert!(error(adapter.block(&held(&[0]))).contains("code 6"));
    assert!(!host.note.exists());
}

/// A renter can come right before the server is hidden, however late that was, and show late.
#[test]
fn a_server_counts_as_blocked_only_once_it_was_hidden_for_long_enough() {
    for lag in [0, 9] {
        let host = Host::new(1);
        let coordinator = host.start();
        host.clore.fault(|it| {
            it.lag = lag * SECOND;
            it.rent_lag = 11 * SECOND;
        });
        // In the last moment in which it shows.
        let (clock, comes) = (host.clock.clone(), host.clock.elapsed() + lag * SECOND);
        come(&host.clore, clock, comes);
        let lost = coordinator.create_hold(&cdaq(), &request("a", &[0]));
        assert!(lost.is_err(), "{lag}");
    }

    // The same if the host hid it, and hostmux did nothing.
    let host = Host::new(1);
    let adapter = host.adapter();
    host.clore.fault(|it| {
        it.rent_lag = 8 * SECOND;
        it.order_name = Some("somebody-");
    });
    host.clore.rent_through(0, Class::OnDemand);
    host.clore.by_hand(|it| *it.is_hidden = true);
    assert!(!adapter.observe().expect("an observation").off_market);
    assert!(error(adapter.block(&block(&[0]))).contains("not by hostmux"));
}

/// The host makes the server available and hides it again before hostmux does. Whoever came in
/// between shows late, also to the next process.
#[test]
fn a_server_that_was_on_offer_just_now_is_proved_again() {
    // The health check alone can be what saw it there.
    for (restarts, asks_to_block, by_health) in [
        (false, true, false),
        (true, true, false),
        (false, false, false),
        (false, true, true),
        (true, true, true),
    ] {
        let host = Host::new(1);
        let mut adapter = host.adapter();
        adapter.block(&held(&[0])).expect("a block");
        host.clore.by_hand(|it| {
            *it.is_hidden = false;
            *it.hours = 48;
        });
        match by_health {
            true => adapter.health().expect("well"),
            false => assert!(adapter.observe().expect("an observation").unsettled),
        }
        host.clore.fault(|it| {
            it.rent_lag = 8 * SECOND;
            it.order_name = Some("somebody-");
        });
        host.clore.rent_through(0, Class::OnDemand);
        host.clore.by_hand(|it| *it.is_hidden = true);
        if restarts {
            adapter = host.adapter();
        }
        let seen = adapter.observe().expect("an observation");
        assert!(seen.unsettled && seen.blocked.is_empty(), "{seen:?}");
        match asks_to_block {
            true => adapter.block(&held(&[0])).expect("a block"),
            false => adapter.unblock(&held(&[0])).expect("settled"),
        }
        let seen = adapter.observe().expect("an observation");
        assert!(seen.rentals.contains_key(&Double::gpu(0)), "{seen:?}");
        // What the host changed meanwhile is theirs, and no fault of the request that hid it.
        assert_eq!(seen.wrong, None);
        host.clore.finish(0);
        adapter.unblock(&Block::default()).expect("shown");
        assert_eq!(host.clore.listing()[0], 48);
    }
}

/// The look that shows the server on offer, and some after it, cannot be written down. Nobody is
/// given the GPU of a renter who came then and shows late.
#[test]
fn what_cannot_be_written_down_is_not_forgotten() {
    for fails in [0, 1, 3] {
        let host = Host::new(2);
        let coordinator = host.start();
        coordinator
            .create_hold(&cdaq(), &request("a", &[0]))
            .expect("a hold");
        host.clock.advance(TICK);
        host.clore.fault(|it| {
            it.rent_lag = 11 * SECOND;
            it.order_name = Some("somebody-");
        });
        host.clore.by_hand(|it| *it.is_hidden = false);
        host.clore.rent_through(1, Class::OnDemand);
        // It is hidden again right after the one answer that shows it on offer.
        host.clore
            .after_config(|clore| clore.by_hand(|it| *it.is_hidden = true));
        let way = (fails > 0).then(|| in_the_way(&host));
        for _ in 0..fails.max(1) {
            coordinator.tick();
        }
        let told = host.told();
        assert_eq!(told.contains("cannot be written"), fails > 0, "{told}");
        way.map(fs::remove_dir).transpose().expect("it goes");
        let asked = coordinator.create_hold(&cdaq(), &request("b", &[1]));
        assert!(asked.is_err(), "{fails}: {asked:?}");
    }
}

/// Makes each write of the note fail, until this directory is gone.
fn in_the_way(host: &Host) -> PathBuf {
    let way = host.note.with_extension("json.new");
    fs::create_dir(&way).expect("a directory");
    way
}

/// Lets a renter in with the first answer after this moment.
fn come(clore: &Double, clock: Arc<ManualClock>, moment: Duration) {
    clore.after_config(move |clore| match clock.elapsed() >= moment {
        true => clore.rent_through(0, Class::OnDemand),
        false => come(clore, clock, moment),
    });
}

/// Of an answer that is no clear no, nobody knows what becomes. What hostmux had begun to show is
/// hidden anew, because that can still come.
#[test]
fn what_is_not_clear_is_looked_out_for() {
    for (status, answer) in [
        (200, json!({})),
        (200, json!({"code": 1})),
        (500, json!({})),
    ] {
        let host = Host::new(1);
        let adapter = host.adapter();
        host.clore
            .fault(|it| it.set_answer = Some((status, answer.clone())));
        assert!(adapter.block(&held(&[0])).is_err(), "{status} {answer}");
        assert!(host.note.exists(), "{status} {answer}");
        assert_eq!(host.sent(), [false], "{status} {answer}");
    }
    // One that only came too soon is made again.
    let host = Host::new(1);
    let adapter = host.adapter();
    host.clore
        .fault(|it| it.set_answer = Some((429, json!({}))));
    adapter.block(&held(&[0])).expect("a block");
    // What does not say that all is well is no answer about the server either.
    let server = json!({"id": SERVER, "visibility": "hidden", "rental_status": 0});
    let answer = json!({"config": server}).to_string();
    host.clore.fault(|it| it.answer = Some((200, answer)));
    assert!(error(adapter.health()).contains("not as expected"));
    host.clore.fault(|it| it.answer = None);

    host.clock.advance(20 * SECOND);
    adapter.health().expect("it has been hidden for long");
    let text = fs::read_to_string(&host.note).expect("the note");
    fs::write(&host.note, text.replace("\"hidden\"", "\"showing\"")).expect("the note");
    let start = host.clock.elapsed();
    adapter.block(&held(&[0])).expect("a block");
    assert_eq!(host.sent(), [false, false, false]);
    assert!(host.clock.elapsed() - start >= 12 * SECOND);
}

/// Two servers can swap their names on Clore.ai's page.
#[test]
fn a_name_that_is_another_servers_now_is_not_taken() {
    let host = Host::new(1);
    let adapter = host.adapter();
    adapter.health().expect("its name is known");
    host.clore.swap_names();
    host.clore.rent_through(0, Class::OnDemand);
    let seen = adapter.observe().expect("an observation");
    assert!(seen.rentals.contains_key(&Double::gpu(0)), "{seen:?}");
}

/// A request without an answer can still do what it was made for, and the server is hostmux's
/// then and not one that its host hid.
#[test]
fn a_request_that_comes_late_is_still_known() {
    let host = Host::new(1);
    let adapter = host.adapter();
    host.clore.fault(|it| it.ignores = true);
    assert!(adapter.block(&held(&[0])).is_err());
    // Another try that is refused takes no note away.
    host.clore.fault(|it| {
        it.ignores = false;
        it.refuses = Some(6);
    });
    assert!(adapter.block(&held(&[0])).is_err());
    assert!(host.note.exists());
    host.clore.fault(|it| it.refuses = None);
    adapter.unblock(&Block::default()).expect("nothing to do");
    assert!(!host.note.exists());
    host.clore.by_hand(|it| *it.is_hidden = true);
    // Nor does a look that cannot write it down.
    let way = in_the_way(&host);
    assert!(error(adapter.observe()).contains("cannot be written"));
    fs::remove_dir(way).expect("it goes");
    let seen = adapter.observe().expect("an observation");
    assert!(seen.unsettled && !seen.off_market, "{seen:?}");
    adapter.unblock(&Block::default()).expect("shown");
    assert!(!host.clore.is_hidden());
}

/// The same if a look shows the server still on offer before the request comes.
#[test]
fn a_request_that_comes_after_a_look_is_still_known() {
    let host = Host::new(1);
    let adapter = host.adapter();
    host.clore.fault(|it| it.ignores = true);
    assert!(adapter.block(&held(&[0])).is_err());
    host.clore.fault(|it| it.ignores = false);
    adapter.unblock(&Block::default()).expect("nothing to do");
    assert!(!host.note.exists());
    let seen = adapter.observe().expect("an observation");
    assert!(!seen.unsettled && !seen.off_market, "{seen:?}");
    host.clore.by_hand(|it| *it.is_hidden = true);
    let seen = adapter.observe().expect("an observation");
    assert!(seen.unsettled && !seen.off_market, "{seen:?}");
    adapter.unblock(&Block::default()).expect("shown");
    assert!(!host.clore.is_hidden());
}

/// Whatever the listing looks like, the renters are still seen.
#[test]
fn an_odd_listing_hides_no_renter() {
    let host = Host::new(1);
    let adapter = host.adapter();
    host.clore.rent_through(0, Class::OnDemand);
    for (field, value) in [
        ("pricing", json!("free")),
        ("pricing", json!({"bitcoin": "0.001"})),
        ("mrl", json!("72")),
        ("auto_renew_allowed", json!(1)),
        ("spot_pricing", json!({"bitcoin": 0.001})),
    ] {
        host.clore
            .fault(|it| it.fields = [(field, value.clone())].into());
        let seen = adapter.observe().expect("an observation");
        assert!(seen.wrong.is_some(), "{field} {value}");
        assert_eq!(seen.rentals.len(), 1, "{field} {value}");
    }
}

/// No server is hidden that hostmux could not show again.
#[test]
fn nothing_is_hidden_without_a_note_on_the_disk() {
    let mut host = Host::new(1);
    host.note = host.note.join("no-such-directory").join("note.json");
    assert!(error(host.adapter().block(&held(&[0]))).contains("cannot be written"));
    assert_eq!(host.sent(), [] as [bool; 0]);
}

/// The listing goes along with each request, so one that is not understood is not touched.
#[test]
fn a_listing_that_cannot_be_sent_again_is_left_alone_and_no_hold_is_given() {
    type Change = fn(&mut cloredouble::Terms<'_>);
    let wrong: [(Change, &str); 8] = [
        (
            |it| it.pricing["dogecoin"] = json!(3),
            "a kind that hostmux",
        ),
        (|it| it.pricing["usd"] = json!(3), "a kind that hostmux"),
        (|it| it.spot["CLORE-Blockchain"] = json!(0), "in CLORE"),
        (|it| it.pricing["bitcoin"] = json!(0.5), "in BTC"),
        (|it| *it.autoprice = json!("pow"), "set in a way"),
        (
            |it| *it.autoprice = json!({"bitcoin": "usd"}),
            "does not show",
        ),
        (
            |it| *it.autoprice = json!({"CLORE-Blockchain": "usd"}),
            "the dollars",
        ),
        (
            |it| (*it.pricing, *it.spot) = (json!({}), json!({})),
            "no price",
        ),
    ];
    for (change, why) in wrong {
        let host = Host::new(1);
        host.clore.by_hand(change);
        let adapter = host.adapter();
        let seen = adapter.observe().expect("an observation");
        let said = seen.wrong.expect("something wrong").to_string();
        assert!(said.contains(why), "{why}: {said}");
        assert!(error(adapter.block(&held(&[0]))).contains(why));
        assert_eq!(host.sent(), [] as [bool; 0]);
    }
}

/// Prices that follow the dollar go back as dollars, whatever they come to meanwhile.
#[test]
fn a_price_that_follows_the_dollar_still_does_afterwards() {
    let host = Host::new(1);
    host.clore.by_hand(|it| {
        *it.pricing = json!({"bitcoin": 0.0001, "usd": 8});
        *it.spot = json!({"bitcoin": 0.00005, "usd": 4});
        *it.autoprice = json!({"bitcoin": "usd"});
        *it.dollars = json!({"bitcoin": {"on_demand": 8.0, "spot": 4.0}});
    });
    let adapter = host.adapter();
    adapter.block(&held(&[0])).expect("a block");
    adapter.unblock(&Block::default()).expect("shown");
    for sent in host.clore.sent() {
        assert_eq!(sent["autoprice"], json!({"bitcoin": "usd"}));
        assert_eq!(sent["usd_pricing"]["bitcoin"]["on_demand"], json!(8.0));
        assert_eq!(sent["enabled-CLORE-Blockchain"], json!(false));
    }
    assert_eq!(
        adapter.observe().expect("an observation").notices,
        [] as [&str; 0]
    );
}

/// A listing that came out changed is given back as it was, and no hold is given on top of it.
#[test]
fn a_listing_that_hiding_changed_is_given_back() {
    let host = Host::new(1);
    let listing = host.clore.listing();
    let coordinator = host.start();
    host.clore.fault(|it| it.forgets = Some("USD-Blockchain"));
    let refused = coordinator.create_hold(&cdaq(), &request("a", &[0]));
    assert!(refused.is_err());
    assert_eq!(host.clore.listing(), listing);
    assert!(!host.clore.is_hidden());
    let told = host.told();
    assert!(told.contains("showed another listing"), "{told}");
    for reference in ["b", "c"] {
        assert!(
            coordinator
                .create_hold(&cdaq(), &request(reference, &[0]))
                .is_err()
        );
    }
    assert_eq!(host.sent(), [false, true], "it is not tried again");
    // For somebody who has the GPU it is hidden all the same.
    let adapter = host.adapter();
    adapter.block(&held(&[0])).expect("a block");
    assert!(host.clore.is_hidden());
    // The adapter itself knows, whatever the coordinator asks of it.
    adapter.unblock(&Block::default()).expect("shown");
    host.clore.fault(|it| it.forgets = Some("USD-Blockchain"));
    adapter.block(&held(&[0])).expect("a block");
    adapter.unblock(&Block::default()).expect("shown");
    let sent = host.sent().len();
    assert!(error(adapter.block(&block(&[0]))).contains("showed another listing"));
    assert_eq!(host.sent().len(), sent);
}

/// What the host changes meanwhile is the host's.
#[test]
fn a_price_that_the_host_changed_while_the_server_was_hidden_stays() {
    let host = Host::new(1);
    let adapter = host.adapter();
    adapter.block(&held(&[0])).expect("a block");
    host.clore
        .by_hand(|it| it.pricing["USD-Blockchain"] = json!(2.5));
    adapter.unblock(&Block::default()).expect("shown");
    assert_eq!(host.clore.listing()[1]["USD-Blockchain"], json!(2.5));

    // One that hostmux does not understand any more is not written over with the old one.
    adapter.block(&held(&[0])).expect("a block");
    let sent = host.sent().len();
    host.clore.by_hand(|it| *it.autoprice = json!("pow"));
    assert!(error(adapter.unblock(&Block::default())).contains("available on Clore.ai's page"));
    assert_eq!(host.sent().len(), sent);
    host.clore.by_hand(|it| *it.autoprice = json!({}));
    adapter.unblock(&Block::default()).expect("shown");

    // Shown by the host's own hand with another price, it gets no request at all.
    adapter.block(&held(&[0])).expect("a block");
    let sent = host.sent().len();
    host.clore.by_hand(|it| {
        *it.is_hidden = false;
        it.pricing["USD-Blockchain"] = json!(3.5);
    });
    adapter.unblock(&Block::default()).expect("nothing to do");
    assert_eq!(host.sent().len(), sent);
    let notices = adapter.observe().expect("an observation").notices;
    assert!(notices[0].contains("3.5 USD a day"), "{notices:?}");
}

/// A note that cannot be read decides nothing.
#[test]
fn a_damaged_note_makes_no_server_rentable() {
    let host = Host::new(1);
    for text in ["not JSON", "{}"] {
        fs::write(&host.note, text).expect("a file");
        host.clore.by_hand(|it| *it.is_hidden = true);
        let adapter = host.adapter();
        let seen = adapter.observe().expect("an observation");
        assert!(seen.wrong.is_some() && !seen.off_market && seen.blocked.is_empty());
        assert!(adapter.unblock(&Block::default()).is_err());
        assert!(host.clore.is_hidden());
        host.clore.by_hand(|it| *it.is_hidden = false);
        adapter.unblock(&Block::default()).expect("nothing to do");
        assert!(!host.note.exists());
    }
    assert_eq!(host.sent(), [] as [bool; 0]);
    // Nor does one about another server say anything of this one.
    host.adapter().block(&held(&[0])).expect("a block");
    let text = fs::read_to_string(&host.note).expect("the note");
    let text = text.replace(&SERVER.to_string(), &OTHER_SERVER.to_string());
    fs::write(&host.note, text).expect("the note");
    let seen = host.adapter().observe().expect("an observation");
    assert!(seen.wrong.is_some() && seen.blocked.is_empty(), "{seen:?}");
}

/// The API takes a name, which the host can change. The number decides.
#[test]
fn the_server_is_found_by_its_number() {
    let mut host = Host::new(1);
    let adapter = host.adapter();
    adapter.health().expect("well");
    host.clore.by_hand(|it| *it.name = "rig three".to_owned());
    adapter.block(&held(&[0])).expect("a block");
    assert_eq!(host.clore.sent()[0]["name"], "rig three");

    host.clore.by_hand(|it| *it.name = OTHER_NAME.to_owned());
    host.server = OTHER_SERVER;
    assert!(error(host.adapter().health()).contains("no server 5200"));
    host.clore.by_hand(|it| *it.name = NAME.to_owned());
    host.server = SERVER + 1;
    assert!(error(host.adapter().health()).contains("no server 5101"));
}

/// Nothing that came back is repeated, and a key that is refused is told as that.
#[test]
fn no_message_holds_a_key_or_a_token() {
    let host = Host::new(1);
    let planted = format!("{KEY} {INIT_TOKEN}");
    for (status, body) in [
        (200, json!({"code": 6, "error": planted}).to_string()),
        (400, json!({"code": 2, "error": KEY}).to_string()),
        (200, json!({"code": 0, "config": planted}).to_string()),
        (500, planted.clone()),
        (302, planted.clone()),
        (403, planted.clone()),
        (200, planted.clone()),
    ] {
        host.clore.fault(|it| it.answer = Some((status, body)));
        let said = format!("{:?}", host.adapter().health());
        assert!(said.starts_with("Err"), "{said}");
        assert!(!said.contains("invented"), "{said}");
    }
    host.clore.fault(|it| it.answer = None);
    let refused = host.adapter_with("another-key-of-nobody").health();
    assert!(
        matches!(refused, Err(AdapterError::Denied(_))),
        "{refused:?}"
    );
}

/// Another program with the same key takes the second that hostmux wanted.
#[test]
fn a_request_that_came_too_soon_is_made_again() {
    let host = Host::new(1);
    let adapter = host.adapter();
    host.clore
        .fault(|it| it.answer = Some((200, json!({"code": 5}).to_string())));
    let clore = host.clore.machine();
    host.clock
        .during_sleep(move || clore.fault(|it| it.answer = None));
    adapter.health().expect("well");
}

/// What setup sends is what the host typed, and it is there before that counts as done.
#[test]
fn a_listing_is_made_of_what_the_host_gave() {
    let host = Host::new(1);
    let price = |on_demand, spot| Price { on_demand, spot };
    let terms = Terms {
        hours: 48,
        costs: [
            (Currency::Dollar, Cost::Fixed(price(9.6, 4.8))),
            (Currency::Clore, Cost::InDollars(price(9.6, 4.8))),
        ]
        .into(),
        renews: None,
    };
    let adapter = host.adapter();
    let stopped = adapter.list(&terms, &|_| Err("a hold stands".to_owned()));
    assert!(stopped.is_err_and(|(has_changed, _)| !has_changed));
    assert_eq!(host.sent(), [] as [bool; 0]);
    host.clore.by_hand(|it| *it.is_hidden = true);
    adapter.list(&terms, &|_| Ok(())).expect("listed");
    let look = adapter.look().expect("a look");
    assert!(!look.is_hidden && look.terms.is_ok_and(|it| it.is_same(&terms)));
    // Bitcoin has to be named. It is not accepted, and its price would be the highest.
    let sent = &host.clore.sent()[0];
    assert_eq!(sent["enabled-bitcoin"], json!(false));
    assert_eq!(sent["bitcoin_on_demand"], json!(0.1));
}
