//! Blocks follow what is held, whatever a marketplace reports, forgets or does
//! late. And what a hold is worth once something went wrong with it.

#[path = "support/world.rs"]
#[allow(dead_code)]
mod world;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use hostmux::adapter::fake::Call;
use hostmux::adapter::{Adapter, AdapterError, Block, Scope};
use hostmux::coordinator::book::{Phase, Proof, Storage};
use hostmux::coordinator::{Alert, Caller, Coordinator, HoldRequest, Outcome, Refusal};
use hostmux::names::{Class, GpuId};
use hostmux::threads;
use world::{SharedDisk, World, cdaq, name, refusal, second, see, tick_later};

fn unblocks(calls: &[Call]) -> usize {
    let is_unblock = |call: &&Call| matches!(call, Call::Unblock(_));
    calls.iter().filter(is_unblock).count()
}

/// How many blocks were asked for that name the first GPU.
fn asks_for(calls: &[Call], world: &World) -> usize {
    let is_ask =
        |call: &&Call| matches!(call, Call::Block(block) if block.gpus.contains(&world.gpu(0)));
    calls.iter().filter(is_ask).count()
}

// What is reported against what is wanted.

#[test]
fn an_unblock_that_did_nothing_is_tried_again() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    let hold = coordinator
        .create_hold(&cdaq(), &world.request("a", &[0]))
        .expect("a hold");
    let market = &world.markets[0];
    market.fault(|faults| faults.unblock_has_no_effect = true);
    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("a release");
    assert_eq!(market.blocked(), world.gpus(&[0]));
    market.fault(|faults| *faults = Default::default());
    // The release looked twice, so the prompt second try is made already.
    coordinator.tick();
    coordinator.tick();
    assert!(market.blocked().is_empty());
}

/// A key that is not taken any more grants nothing. What was made with it is
/// watched until it is gone.
#[test]
fn a_block_is_undone_with_a_key_that_is_not_taken() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    let hold = coordinator
        .create_hold(&cdaq(), &world.request("a", &[0]))
        .expect("a hold");
    let market = &world.markets[0];
    let denied = AdapterError::Denied("a permission is missing".to_owned());
    market.fault(|faults| {
        faults.health = Some(denied);
        faults.unblock_has_no_effect = true;
    });
    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("a release");
    assert_eq!(market.blocked(), world.gpus(&[0]));
    market.fault(|faults| faults.unblock_has_no_effect = false);
    for _ in 0..4 {
        tick_later(&world, &coordinator);
    }
    assert!(market.blocked().is_empty());
}

#[test]
fn a_block_that_takes_effect_late_comes_off() {
    let world = World::new(1, &[Scope::Gpu, Scope::Gpu]);
    let coordinator = world.start();
    let slow = &world.markets[1];
    assert!(world.markets[0].rent(&world.gpu(0), Class::OnDemand));
    slow.fault(|faults| faults.block_has_no_effect = true);
    coordinator.tick();
    let before = slow.calls().len();

    // The renter goes while the block is accepted and not yet reported.
    world.markets[0].finish(&world.gpu(0));
    coordinator.tick();
    tick_later(&world, &coordinator);
    assert_eq!(unblocks(&slow.calls()[before..]), 1, "it is taken back");

    // It takes effect after that all the same.
    slow.fault(|faults| *faults = Default::default());
    let late = Block {
        gpus: world.gpus(&[0]),
        ..Block::default()
    };
    slow.block(&late).expect("a block");
    coordinator.tick();
    assert!(slow.blocked().is_empty());
}

#[test]
fn a_marketplace_that_blocks_more_than_asked_is_not_asked_at_every_look() {
    let world = World::new(2, &[Scope::Gpu]);
    let coordinator = world.start();
    let market = &world.markets[0];
    let both = world.gpus(&[0, 1]);
    market.fault(|faults| faults.blocks_too = both.clone());
    let hold = coordinator
        .create_hold(&cdaq(), &world.request("a", &[0]))
        .expect("a hold");
    assert_eq!(market.blocked(), both);
    let before = market.calls().len();
    for _ in 0..720 {
        coordinator.tick();
    }
    // An hour of ticks: a few at first, and then one a minute.
    let calls = market.calls().len() - before;
    assert!((2..=65).contains(&calls), "{calls} calls");
    assert_eq!(market.blocked(), both);

    // The extra GPU is needed for a moment and then not, as any other.
    let more = coordinator.create_hold(&second(), &world.request("b", &[1]));
    let more = more.expect("a hold").id;
    coordinator
        .release_hold(&second(), &more, None)
        .expect("a release");
    assert_eq!(market.blocked(), both);
    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("a release");
    assert!(market.blocked().is_empty(), "at once");
}

#[test]
fn a_block_that_was_lost_is_made_again_by_the_next_request() {
    let world = World::new(2, &[Scope::Gpu]);
    let coordinator = world.start();
    coordinator
        .create_hold(&cdaq(), &world.request("a", &[0]))
        .expect("a hold");
    world.markets[0].lose_blocks();
    let asked = coordinator.create_hold(&second(), &world.request("b", &[0]));
    assert_eq!(refusal(asked), Refusal::GpuHeld);
    assert_eq!(world.markets[0].blocked(), world.gpus(&[0]));
}

#[test]
fn a_rehearsal_beside_a_lost_block_passes() {
    let world = World::new(2, &[Scope::Machine]);
    let coordinator = world.start();
    coordinator
        .create_hold(&cdaq(), &world.request("a", &[0]))
        .expect("a hold");
    world.markets[0].lose_blocks();
    let rehearsal = HoldRequest {
        disk_gb: 0,
        ..world.rehearsal("r", 1)
    };
    let asked = coordinator.create_hold(&Caller::Host, &rehearsal);
    assert!(asked.is_ok(), "{asked:?}");
    assert_ne!(world.disk.book().sharing.state, Proof::Failed);
}

#[test]
fn a_whole_machine_stays_blocked_while_its_gpus_cannot_be_read() {
    let world = World::new(3, &[Scope::Machine]);
    world
        .start()
        .create_hold(&cdaq(), &world.request("a", &[0]))
        .expect("a hold");
    let (market, all) = (&world.markets[0], world.gpus(&[0, 1, 2]));
    assert_eq!(market.blocked(), all);

    world.machine.set_broken(true);
    let coordinator = world.start();
    coordinator.tick();
    assert_eq!(market.blocked(), all);
    world.machine.set_broken(false);
    coordinator.tick();
    assert_eq!(market.blocked(), all);
    // A GPU that one reading leaves out stays blocked too.
    world.machine.lose_gpu(&world.gpu(2));
    let coordinator = world.start();
    assert_eq!(market.blocked(), all);
    let release = coordinator.release_hold(&cdaq(), "cdaq-1", None);
    release.expect("a release");
    assert!(market.blocked().is_empty());
}

#[test]
fn a_whole_machine_stays_blocked_while_nothing_at_all_can_be_read() {
    let world = World::new(3, &[Scope::Machine]);
    world
        .start()
        .create_hold(&cdaq(), &world.request("a", &[0]))
        .expect("a hold");
    let market = &world.markets[0];
    world.machine.set_broken(true);
    let error = AdapterError::Unreachable("no route".to_owned());
    market.fault(|faults| faults.observe = Some(error));
    world.start().tick();
    assert_eq!(market.blocked(), world.gpus(&[0, 1, 2]));
}

#[test]
fn one_wrong_answer_takes_no_block_off() {
    let world = World::new(1, &[Scope::Gpu, Scope::Gpu]);
    let coordinator = world.start();
    let gpu = world.gpu(0);
    let [first, other] = &world.markets[..] else {
        panic!("two marketplaces");
    };
    assert!(first.rent(&gpu, Class::OnDemand));
    coordinator.tick();
    assert_eq!(other.blocked(), world.gpus(&[0]));
    first.finish(&gpu);
    coordinator.tick();
    assert_eq!(
        other.blocked(),
        world.gpus(&[0]),
        "the renter is still there"
    );
    assert!(first.rent(&gpu, Class::OnDemand));
    coordinator.tick();
    // Nor does one after a start.
    first.finish(&gpu);
    let coordinator = world.start();
    assert_eq!(other.blocked(), world.gpus(&[0]));
    tick_later(&world, &coordinator);
    assert!(other.blocked().is_empty());
}

#[test]
fn looks_that_follow_at_once_count_as_one() {
    let world = World::new(1, &[Scope::Gpu, Scope::Gpu]);
    let coordinator = world.start();
    let gpu = world.gpu(0);
    assert!(world.markets[0].rent(&gpu, Class::OnDemand));
    coordinator.tick();
    // The renter is left out for a moment, in which a request looks twice.
    world.markets[0].finish(&gpu);
    let other = &world.markets[1];
    let error = AdapterError::Failed("no".to_owned());
    other.fault(|faults| faults.block = Some(error));
    let asked = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
    assert_eq!(refusal(asked), Refusal::BlockUnconfirmed);
    coordinator.tick();
    assert_eq!(other.blocked(), world.gpus(&[0]));
    world.clock.advance(Duration::from_millis(4999));
    coordinator.tick();
    assert_eq!(other.blocked(), world.gpus(&[0]));
    world.clock.advance(Duration::from_millis(1));
    coordinator.tick();
    assert!(other.blocked().is_empty());
}

#[test]
fn a_restart_knows_which_renters_were_missed_and_waits_a_tick_again() {
    let world = World::new(1, &[Scope::Gpu, Scope::Gpu]);
    let coordinator = world.start();
    let gpu = world.gpu(0);
    let is_missed = || world.disk.book().rentals[0].missed;
    world.clock.advance(Duration::from_secs(60));
    for _ in 0..2 {
        assert!(world.markets[0].rent(&gpu, Class::OnDemand));
        coordinator.tick();
        assert!(!is_missed());
        world.markets[0].finish(&gpu);
        coordinator.tick();
        assert!(is_missed());
    }
    let coordinator = world.start();
    assert_eq!(world.markets[1].blocked(), world.gpus(&[0]));
    tick_later(&world, &coordinator);
    assert!(world.markets[1].blocked().is_empty());
}

/// An unblock that was accepted may still be on its way, so that a GPU which is
/// reported as blocked is not safe unless it was asked for since.
#[test]
fn a_gpu_that_is_needed_again_is_asked_for_though_it_is_still_blocked() {
    for scope in [Scope::Gpu, Scope::Machine] {
        // For a hold.
        let world = World::new(1, &[scope]);
        let coordinator = world.start();
        let request = |reference: &str| HoldRequest {
            disk_gb: 0,
            ..world.request(reference, &[0])
        };
        let hold = coordinator
            .create_hold(&cdaq(), &request("a"))
            .expect("a hold");
        let market = &world.markets[0];
        market.fault(|faults| faults.unblock_has_no_effect = true);
        coordinator
            .release_hold(&cdaq(), &hold.id, None)
            .expect("a release");
        let before = market.calls().len();
        let asked = coordinator.create_hold(&second(), &request("b"));
        assert!(asked.is_ok());
        assert_eq!(asks_for(&market.calls()[before..], &world), 1);

        // For a renter on another marketplace.
        let world = World::new(1, &[Scope::Gpu, scope]);
        let coordinator = world.start();
        let [first, other] = &world.markets[..] else {
            panic!("two marketplaces");
        };
        assert!(first.rent(&world.gpu(0), Class::OnDemand));
        coordinator.tick();
        other.fault(|faults| faults.unblock_has_no_effect = true);
        first.finish(&world.gpu(0));
        coordinator.tick();
        tick_later(&world, &coordinator);
        let before = other.calls().len();
        assert!(unblocks(&other.calls()) > 1, "it was taken back");
        assert!(first.rent(&world.gpu(0), Class::OnDemand));
        coordinator.tick();
        assert_eq!(asks_for(&other.calls()[before..], &world), 1);
    }
}

#[test]
fn a_block_that_never_appears_is_told_once_and_asked_for_less_and_less() {
    let world = World::new(2, &[Scope::Gpu, Scope::Gpu]);
    let coordinator = world.start();
    let other = &world.markets[1];
    let blocks = || asks_for(&other.calls(), &world);
    let can_take_holds = || coordinator.view(&cdaq()).status.can_take_holds;
    other.fault(|faults| faults.block_has_no_effect = true);
    assert!(world.markets[0].rent(&world.gpu(0), Class::OnDemand));
    coordinator.tick();
    coordinator.tick();
    assert!(world.alerts.take().is_empty(), "it may take a moment");
    assert!(can_take_holds());
    coordinator.tick();
    let alerts = world.alerts.take();
    assert!(
        matches!(&alerts[..], [Alert::Unhealthy { marketplace, .. }] if *marketplace == name("watched-2")),
        "{alerts:?}"
    );
    assert!(!can_take_holds());
    assert_eq!(blocks(), 3, "the first repeats are not delayed");
    for _ in 0..720 {
        coordinator.tick();
    }
    assert!((60..=70).contains(&blocks()), "{}", blocks());
    assert!(world.alerts.take().is_empty(), "once");

    // Another GPU's block does not wait for the next repeat.
    let before = blocks();
    assert!(world.markets[0].rent(&world.gpu(1), Class::OnDemand));
    coordinator.tick();
    assert_eq!(blocks(), before + 1);
    assert!(world.alerts.take().is_empty(), "still the same trouble");

    other.fault(|faults| *faults = Default::default());
    coordinator.tick();
    coordinator.tick();
    assert_eq!(other.blocked(), world.gpus(&[0, 1]));
    let alerts = world.alerts.take();
    assert_eq!(alerts, [Alert::Recovered(name("watched-2"))]);
    assert!(can_take_holds());

    // A block that is lost later is again repaired at the next look.
    other.lose_blocks();
    coordinator.tick();
    assert_eq!(other.blocked(), world.gpus(&[0, 1]));
}

// A GPU that someone has and that is not blocked is urgent, whatever the
// marketplace does with the others.

/// Looks `count` times. Each time, the second marketplace must be asked for
/// that GPU.
fn is_urgent(world: &World, coordinator: &Coordinator, gpu: usize, count: usize) {
    let market = &world.markets[1];
    for look in 1..=count {
        assert!(!market.blocked().contains(&world.gpu(gpu)));
        let before = market.calls().len();
        tick_later(world, coordinator);
        assert!(
            is_asked(&market.calls()[before..], &world.gpu(gpu)),
            "GPU {gpu} waits at look {look}"
        );
    }
}

fn is_asked(calls: &[Call], gpu: &GpuId) -> bool {
    calls
        .iter()
        .any(|call| matches!(call, Call::Block(block) if block.gpus.contains(gpu)))
}

#[test]
fn a_lost_block_does_not_wait_for_another_gpus_repeat() {
    // The other GPU's repeats are at another stage each time.
    for looks in 1..=40 {
        let world = World::new(2, &[Scope::Gpu, Scope::Gpu]);
        let coordinator = world.start();
        let [first, other] = &world.markets[..] else {
            panic!("two marketplaces");
        };
        other.fault(|faults| faults.never_blocks = world.gpus(&[1]));
        assert!(first.rent(&world.gpu(0), Class::OnDemand));
        assert!(first.rent(&world.gpu(1), Class::OnDemand));
        for _ in 0..looks {
            tick_later(&world, &coordinator);
        }
        assert_eq!(other.blocked(), world.gpus(&[0]));
        other.lose_blocks();
        other.fault(|faults| faults.never_blocks = world.gpus(&[0, 1]));
        is_urgent(&world, &coordinator, 0, 3);
    }
}

#[test]
fn a_gpu_that_someone_takes_does_not_wait_for_the_repeat_it_had_as_a_spare() {
    for looks in 1..=40 {
        let world = World::new(2, &[Scope::Gpu, Scope::Machine]);
        let coordinator = world.start();
        let [first, other] = &world.markets[..] else {
            panic!("two marketplaces");
        };
        other.fault(|faults| faults.never_blocks = world.gpus(&[1]));
        assert!(first.rent(&world.gpu(0), Class::OnDemand));
        for _ in 0..looks {
            tick_later(&world, &coordinator);
        }
        assert!(first.rent(&world.gpu(1), Class::OnDemand));
        is_urgent(&world, &coordinator, 1, 3);
    }
}

#[test]
fn each_gpu_has_its_own_urgent_requests_and_together_they_get_rare() {
    let world = World::new(3, &[Scope::Gpu, Scope::Machine]);
    let coordinator = world.start();
    let [first, other] = &world.markets[..] else {
        panic!("two marketplaces");
    };
    let look = |count: usize| {
        for _ in 0..count {
            tick_later(&world, &coordinator);
        }
    };
    let never = |gpus: &[usize]| other.fault(|faults| faults.never_blocks = world.gpus(gpus));
    // GPU 0 never appears, GPU 1 does, and nobody has GPU 2.
    never(&[0, 2]);
    assert!(first.rent(&world.gpu(0), Class::OnDemand));
    assert!(first.rent(&world.gpu(1), Class::OnDemand));
    look(18);
    other.lose_blocks();
    never(&[0, 1, 2]);
    is_urgent(&world, &coordinator, 1, 2);
    // GPU 2 starts while GPU 1 is at its second request.
    assert!(first.rent(&world.gpu(2), Class::OnDemand));
    is_urgent(&world, &coordinator, 2, 3);
    look(20);
    // GPU 1 appears and is lost again.
    never(&[0, 2]);
    while !other.blocked().contains(&world.gpu(1)) {
        look(1);
    }
    look(1);
    other.lose_blocks();
    never(&[0, 1, 2]);
    is_urgent(&world, &coordinator, 1, 3);
    look(20);
    // GPU 2 is given back and taken again.
    first.finish(&world.gpu(2));
    look(20);
    assert!(first.rent(&world.gpu(2), Class::OnDemand));
    is_urgent(&world, &coordinator, 2, 3);

    look(40);
    let before = other.calls().len();
    look(720);
    let calls = other.calls().len() - before;
    assert!((59..=61).contains(&calls), "{calls} calls in an hour");
    // Nor does a marketplace that cannot be read bring them back.
    let error = AdapterError::Unreachable("no route".to_owned());
    other.fault(|faults| faults.observe = Some(error));
    let before = other.calls().len();
    look(720);
    let calls = other.calls().len() - before;
    assert!((59..=61).contains(&calls), "{calls} calls in an hour");
}

// What the host is told.

#[test]
fn a_gone_gpu_that_stops_other_requests_says_so() {
    let world = World::new(2, &[Scope::Gpu]);
    let coordinator = world.start();
    let market = &world.markets[0];
    let hold = coordinator
        .create_hold(&cdaq(), &world.request("a", &[0]))
        .expect("a hold");
    let gone = || -> Vec<String> {
        let alerts = world.alerts.take().into_iter();
        let gone = alerts.filter(|alert| matches!(alert, Alert::GpuGone { .. }));
        gone.map(|alert| alert.to_string()).collect()
    };
    let (lost, request) = (world.gpus(&[0]), world.request("b", &[1]));
    world.machine.lose_gpu(&world.gpu(0));
    coordinator.tick();
    coordinator.tick();
    let told = gone();
    assert_eq!(told.len(), 1);
    assert!(!told[0].contains("refused"), "{told:?}");
    // It is still blocked, so the other GPU can be had.
    let other = coordinator.create_hold(&second(), &request);
    let other = other.expect("a hold").id;
    coordinator
        .release_hold(&second(), &other, None)
        .expect("a release");

    // The marketplace does not know the GPU any more either.
    market.fault(|faults| faults.never_blocks = lost.clone());
    market.lose_blocks();
    coordinator.tick();
    coordinator.tick();
    assert!(gone().is_empty(), "it may take a moment");
    for _ in 0..5 {
        coordinator.tick();
    }
    let told = gone();
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("every new request is refused"), "{told:?}");
    let asked = coordinator.create_hold(&second(), &request);
    assert_eq!(refusal(asked), Refusal::BlockUnconfirmed);
    assert!(gone().is_empty());
    // The block appears after all, and that is no news of the GPU.
    market.fault(|faults| *faults = Default::default());
    for _ in 0..12 {
        coordinator.tick();
    }
    let alerts = world.alerts.take();
    assert_eq!(alerts, [Alert::Recovered(name("watched-1"))]);
    market.fault(|faults| faults.never_blocks = lost);
    market.lose_blocks();
    for _ in 0..5 {
        coordinator.tick();
    }
    assert_eq!(gone().len(), 1, "and it can stop them again");

    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("a release");
    assert!(coordinator.create_hold(&second(), &request).is_ok());
    coordinator.tick();
    assert!(gone().is_empty());
}

/// A GPU that two marketplaces do not block, one after the other, is one piece of news as
/// long as no look showed it blocked on both.
#[test]
fn a_gone_gpu_that_is_missing_on_two_marketplaces_is_told_once() {
    let world = World::new(1, &[Scope::Gpu, Scope::Gpu]);
    let coordinator = world.start();
    let hold = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
    hold.expect("a hold");
    let lost = world.gpus(&[0]);
    world.machine.lose_gpu(&world.gpu(0));
    let lose = |market: usize| {
        let market = &world.markets[market];
        let lost = lost.clone();
        market.fault(|faults| faults.never_blocks = lost);
        market.lose_blocks();
    };
    lose(0);
    for _ in 0..5 {
        coordinator.tick();
    }
    // The second one loses it at the moment in which the first one shows it.
    lose(1);
    world.markets[0].fault(|faults| *faults = Default::default());
    world.markets[0].make_blocks(&lost);
    for _ in 0..5 {
        coordinator.tick();
    }
    let told = world.alerts.take().into_iter().filter(|alert| {
        let Alert::GpuGone { stops_requests, .. } = alert else {
            return false;
        };
        *stops_requests
    });
    assert_eq!(told.count(), 1);
}

#[test]
fn a_disk_that_stays_full_is_told_once() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    for _ in 0..2 {
        world.disk.set_full(true);
        assert!(world.markets[0].rent(&world.gpu(0), Class::OnDemand));
        for _ in 0..5 {
            coordinator.tick();
        }
        let asked = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
        assert!(asked.is_err());
        let alerts = world.alerts.take();
        assert!(
            matches!(alerts[..], [Alert::StorageFailed(_)]),
            "{alerts:?}"
        );
        // It fails in another way.
        world
            .disk
            .on_save(|_| Err(std::io::ErrorKind::PermissionDenied.into()));
        coordinator.tick();
        coordinator.tick();
        assert_eq!(world.alerts.take().len(), 1);
        world.disk.set_full(true);
        coordinator.tick();
        assert_eq!(world.alerts.take().len(), 1);
        // Once it has worked again, the next failure is news.
        world.disk.set_full(false);
        world.markets[0].finish(&world.gpu(0));
        coordinator.tick();
        tick_later(&world, &coordinator);
        assert!(world.alerts.take().is_empty());
    }
}

#[test]
fn a_second_double_booking_on_one_gpu_is_told_too() {
    let world = World::new(1, &[Scope::Gpu, Scope::Gpu]);
    let coordinator = world.start();
    coordinator
        .create_hold(&cdaq(), &world.request("a", &[0]))
        .expect("a hold");
    for (market, marketplace) in world.markets.iter().zip(["watched-1", "watched-2"]) {
        market.rent_through_a_block(&world.gpu(0), Class::OnDemand);
        coordinator.tick();
        coordinator.tick();
        market.finish(&world.gpu(0));
        let alert = Alert::DoubleBooking {
            gpu: world.gpu(0),
            marketplaces: [name("cdaq"), name(marketplace)],
        };
        assert_eq!(world.alerts.take(), [alert]);
    }
}

#[test]
fn a_rented_gpu_that_goes_away_is_still_listed_and_the_host_is_told() {
    let world = World::new(2, &[Scope::Gpu]);
    let coordinator = world.start();
    let gpu = world.gpu(0);
    assert!(world.markets[0].rent(&gpu, Class::OnDemand));
    coordinator.tick();
    world.machine.lose_gpu(&gpu);
    coordinator.tick();
    coordinator.tick();
    let gone = see(&coordinator, &cdaq(), 1);
    assert_eq!((&gone.id, gone.index, gone.available), (&gpu, None, false));
    assert_eq!(gone.holder, Some(name("watched-1")));
    let alerts = world.alerts.take();
    assert!(matches!(&alerts[..], [Alert::GpuGone { .. }]), "{alerts:?}");
}

// What a hold proves, and what it is worth.

#[test]
fn a_rehearsal_that_met_a_renter_has_failed() {
    for (outcome, is_seen_by_a_tick) in [
        (None, true),
        (Some(Outcome::Passed), true),
        (None, false),
        (Some(Outcome::Passed), false),
    ] {
        let world = World::new(1, &[Scope::Gpu]);
        let coordinator = world.start();
        let rehearsal = coordinator
            .create_hold(&Caller::Host, &world.rehearsal("r", 0))
            .expect("a rehearsal");
        world.markets[0].rent_through_a_block(&world.gpu(0), Class::OnDemand);
        if is_seen_by_a_tick {
            coordinator.tick();
        }
        let released = coordinator
            .release_hold(&Caller::Host, &rehearsal.id, outcome)
            .expect("a release");
        assert!(released.conflict_since.is_some());
        let proof = world.disk.book().sharing.state;
        assert_eq!(proof, Proof::Failed, "{outcome:?} {is_seen_by_a_tick}");
    }
}

#[test]
fn a_hold_that_met_a_renter_proves_nothing() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    let hold = coordinator
        .create_hold(&cdaq(), &world.request("a", &[0]))
        .expect("a hold");
    world.markets[0].rent_through_a_block(&world.gpu(0), Class::OnDemand);
    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("a release");
    assert_eq!(world.disk.book().sharing.state, Proof::NotYetProven);
}

#[test]
fn a_release_does_not_wait_for_a_marketplace_that_cannot_be_asked() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    let hold = coordinator
        .create_hold(&cdaq(), &world.request("a", &[0]))
        .expect("a hold");
    let error = AdapterError::Unreachable("no route".to_owned());
    world.markets[0].fault(|faults| faults.observe = Some(error));
    world.machine.set_broken(true);
    let released = coordinator.release_hold(&cdaq(), &hold.id, None);
    assert!(released.is_ok());
    assert!(world.markets[0].blocked().is_empty());
}

/// The save of a grant can reach the disk and still report a failure. If the
/// disk then takes nothing more and the coordinator dies, the next one finds a
/// granted hold that its caller was refused.
#[test]
fn a_grant_that_may_be_on_the_disk_keeps_its_block_until_it_is_not() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    let landed = Arc::new(Mutex::new(None));
    let seen = landed.clone();
    world.disk.on_save(move |book| {
        let mut landed = seen.lock().unwrap();
        if landed.is_none() && book.holds.iter().all(|hold| hold.phase == Phase::Pending) {
            return Ok(());
        }
        landed.get_or_insert_with(|| book.clone());
        Err(std::io::ErrorKind::StorageFull.into())
    });
    let request = world.request("a", &[0]);
    let market = &world.markets[0];
    let asked = coordinator.create_hold(&cdaq(), &request);
    assert_eq!(refusal(asked), Refusal::StorageFailed);
    assert!(
        !market.rent(&world.gpu(0), Class::OnDemand),
        "still blocked"
    );
    coordinator.tick();
    assert_eq!(market.blocked(), world.gpus(&[0]));
    let again = coordinator.create_hold(&cdaq(), &request);
    assert_eq!(refusal(again), Refusal::StorageFailed);
    // A block that is lost meanwhile is one that somebody needs.
    market.lose_blocks();
    coordinator.tick();
    let last = market.calls().pop();
    assert!(
        matches!(&last, Some(Call::Block(block)) if block.held == world.gpus(&[0])),
        "{last:?}"
    );

    // The disk works again: the hold is gone from it, and only then unblocked.
    world.disk.set_full(false);
    coordinator.tick();
    assert!(market.blocked().is_empty());
    assert!(world.disk.book().holds.is_empty());

    // Had it died instead, the hold would be good: nobody got in meanwhile.
    let crashed = World::new(1, &[Scope::Gpu]);
    let book = landed.lock().unwrap().take().expect("the grant");
    SharedDisk(crashed.disk.clone())
        .save(&book)
        .expect("a save");
    let coordinator = crashed.start();
    assert!(coordinator.create_hold(&cdaq(), &request).is_ok());
}

#[test]
fn a_hold_that_met_a_renter_is_not_handed_out_again() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    let request = world.request("a", &[0]);
    let hold = coordinator.create_hold(&cdaq(), &request).expect("a hold");
    world.markets[0].rent_through_a_block(&world.gpu(0), Class::OnDemand);
    drop(coordinator);
    let coordinator = world.start();
    let again = coordinator.create_hold(&cdaq(), &request);
    let why = refusal(again).to_string();
    assert!(
        why.contains("another marketplace's renter was seen"),
        "{why}"
    );
    assert_eq!(see(&coordinator, &cdaq(), 0).holds[0].id, hold.id);
}

// Callers that leave, and callers that ask often.

#[test]
fn a_caller_that_leaves_while_it_waits_is_granted_nothing() {
    // It is asked when the desk is free, before the hold is written down, and
    // before the grant.
    for (leaves_at, blocks) in [(1, false), (2, false), (3, true)] {
        let world = World::new(1, &[Scope::Gpu]);
        let coordinator = world.start();
        let before = world.markets[0].calls().len();
        let asked = AtomicUsize::new(0);
        let present = || asked.fetch_add(1, Ordering::Relaxed) + 1 < leaves_at;
        let request = world.request("a", &[0]);
        let answer = coordinator.create_hold_while(&cdaq(), &request, &present);
        assert_eq!(refusal(answer), Refusal::CallerGone);
        assert!(world.disk.book().holds.is_empty());
        assert!(world.markets[0].blocked().is_empty());
        let calls = &world.markets[0].calls()[before..];
        assert_eq!(!calls.is_empty(), blocks, "{leaves_at}: {calls:?}");
        assert!(see(&coordinator, &second(), 0).available);
    }
}

/// While someone else is being granted a hold, asking twice for another one
/// takes one place in the queue and not two.
#[test]
fn asking_again_is_answered_while_the_first_request_waits() {
    let world = World::new(2, &[Scope::Gpu]);
    let coordinator = world.start();
    let (send, answers) = mpsc::channel();
    let (asker, request) = (coordinator.clone(), world.request("mine", &[1]));
    let (tell, told) = mpsc::channel();
    world.markets[0].before_next_block(move |_| {
        for _ in 0..4 {
            let (asker, request, send) = (asker.clone(), request.clone(), send.clone());
            let ask = move || {
                let answer = asker.create_hold(&cdaq(), &request);
                send.send(answer).expect("the test is waiting");
            };
            threads::start("test", ask).expect("a thread");
        }
        let early: Vec<_> = (0..3)
            .map(|_| answers.recv_timeout(Duration::from_secs(30)))
            .collect();
        tell.send((early, answers)).expect("the test is waiting");
    });
    let other = coordinator.create_hold(&second(), &world.request("theirs", &[0]));
    assert!(other.is_ok());
    let (early, answers) = told.recv().expect("the block was made");
    for answer in early {
        let answer = answer.expect("an answer before the other hold is made");
        assert_eq!(refusal(answer), Refusal::InProgress);
    }
    assert!(answers.recv().expect("the first request's").is_ok());
}

// What a marketplace can say of a GPU that is neither rented nor free, and of a
// machine that it does not offer.

#[test]
fn a_gpu_whose_container_has_not_ended_is_given_to_nobody() {
    let world = World::new(2, &[Scope::Gpu]);
    let coordinator = world.start();
    world.markets[0].set_busy(&world.gpus(&[0]));
    let refused = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
    assert_eq!(refusal(refused), Refusal::GpuBusy);
    assert!(!see(&coordinator, &cdaq(), 0).available);
    coordinator
        .create_hold(&cdaq(), &world.request("b", &[1]))
        .expect("the other GPU is free");

    world.markets[0].set_busy(&world.gpus(&[]));
    coordinator
        .create_hold(&cdaq(), &world.request("c", &[0]))
        .expect("it has ended");
}

#[test]
fn a_machine_that_is_not_on_offer_counts_as_blocked_until_it_is() {
    for scope in [Scope::Gpu, Scope::Machine] {
        let world = World::new(2, &[scope]);
        let market = &world.markets[0];
        market.set_off_market(true);
        let coordinator = world.start();
        let hold = coordinator
            .create_hold(&cdaq(), &world.request("a", &[0]))
            .expect("nobody can rent it there");
        assert!(market.blocked().is_empty());
        tick_later(&world, &coordinator);
        assert_eq!(world.alerts.take(), []);

        market.set_off_market(false);
        for _ in 0..3 {
            tick_later(&world, &coordinator);
        }
        assert!(market.blocked().contains(&world.gpu(0)), "on offer again");
        coordinator
            .release_hold(&cdaq(), &hold.id, None)
            .expect("released");
        assert!(market.blocked().is_empty());
    }
}

/// Without an offer nothing left and nothing came back, so nothing is proven.
#[test]
fn a_rehearsal_without_an_offer_proves_nothing() {
    let world = World::new(1, &[Scope::Machine]);
    world.markets[0].set_off_market(true);
    let coordinator = world.start();
    let hold = coordinator
        .create_hold(&Caller::Host, &world.rehearsal("r", 0))
        .expect("a rehearsal");
    coordinator
        .release_hold(&Caller::Host, &hold.id, None)
        .expect("released");
    let sharing = coordinator.view(&Caller::Host).status.sharing.state;
    assert_eq!(sharing, Proof::NotYetProven);
}
