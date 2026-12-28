//! What went wrong for one reason is not held against anything else, and is
//! over when it is over.

#[path = "support/world.rs"]
#[allow(dead_code)]
mod world;

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use hostmux::adapter::fake::{Call, Faults};
use hostmux::adapter::{AdapterError, Scope};
use hostmux::coordinator::book::{Book, Kind, Phase, Proof};
use hostmux::coordinator::view::Repair;
use hostmux::coordinator::{Alert, Caller, Coordinator, HoldRequest, Outcome, Refusal};
use hostmux::names::{Class, GpuId};
use world::{World, cdaq, name, refusal, second, tick_later};

fn down(what: &str) -> Option<AdapterError> {
    Some(AdapterError::Failed(what.to_owned()))
}

fn blocks_asked(world: &World, market: usize) -> usize {
    let calls = world.markets[market].calls();
    let is_block = |call: &&Call| matches!(call, Call::Block(_));
    calls.iter().filter(is_block).count()
}

/// Runs `between` once the look that admits the next request is over. Notes, as
/// a grant to it is written down, whether the first marketplace was asked in
/// between to block its GPUs and to keep `disk_gb`.
fn watch_the_next_request(
    world: &World,
    disk_gb: u64,
    between: impl FnOnce() + Send + 'static,
) -> Arc<Mutex<Option<bool>>> {
    let was_asked = Arc::new(Mutex::new(None));
    let (noted, market) = (was_asked.clone(), world.markets[0].clone());
    let from = market.calls().len();
    let known: BTreeSet<String> = world.disk.book().holds.into_iter().map(|h| h.id).collect();
    let mut between = Some(between);
    world.disk.on_save(move |book: &Book| {
        let mut holds = book.holds.iter();
        let Some(hold) = holds.find(|hold| !known.contains(&hold.id)) else {
            return Ok(());
        };
        if let Some(between) = between.take() {
            between();
        }
        let mut noted = noted.lock().unwrap();
        if hold.phase == Phase::Granted && noted.is_none() {
            let is_ground = |call: &Call| match call {
                Call::Block(block) => hold.gpus.is_subset(&block.gpus) && block.disk_gb >= disk_gb,
                Call::Unblock(_) => false,
            };
            *noted = Some(market.calls()[from..].iter().any(is_ground));
        }
        Ok(())
    });
    was_asked
}

fn ticks(world: &World, coordinator: &Coordinator, count: usize) {
    for _ in 0..count {
        tick_later(world, coordinator);
    }
}

// Blocks.

#[test]
fn a_held_gpu_that_comes_back_to_the_machine_is_blocked_at_once() {
    // With one GPU, the machine has none meanwhile.
    for gpus in [1, 2] {
        let world = World::new(gpus, &[Scope::Gpu]);
        let coordinator = world.start();
        let (market, gpu) = (&world.markets[0], world.gpu(0));
        let hold = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
        assert!(hold.is_ok());
        world.machine.lose_gpu(&gpu);
        market.lose_blocks();
        market.fault(|faults| faults.never_blocks = [gpu.clone()].into());
        // However rare the requests had become.
        for away in [18, 19, 20, 25] {
            ticks(&world, &coordinator, away);
            world.machine.return_gpus();
            market.fault(|faults| *faults = Default::default());
            tick_later(&world, &coordinator);
            assert!(market.blocked().contains(&gpu), "after {away} looks");
            world.machine.lose_gpu(&gpu);
            market.lose_blocks();
            market.fault(|faults| faults.never_blocks = [gpu.clone()].into());
        }
    }
}

#[test]
fn a_block_that_cannot_be_made_leaves_no_other_one_in_place() {
    let world = World::new(2, &[Scope::Gpu, Scope::Gpu]);
    let coordinator = world.start();
    let hold = coordinator
        .create_hold(&cdaq(), &world.request("a", &[0]))
        .expect("a hold");
    let other = &world.markets[1];
    other.fault(|faults| faults.block = down("no more blocks"));
    assert!(world.markets[0].rent(&world.gpu(1), Class::OnDemand));
    tick_later(&world, &coordinator);
    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("a release");
    assert!(other.blocked().is_empty(), "{:?}", other.blocked());
}

#[test]
fn an_unblock_that_failed_may_still_happen_so_the_block_is_asked_for_again() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    let market = &world.markets[0];
    let hold = coordinator
        .create_hold(&cdaq(), &world.request("a", &[0]))
        .expect("a hold");
    market.fault(|faults| faults.unblock = down("no answer"));
    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("a release");
    market.fault(|faults| *faults = Default::default());
    let before = blocks_asked(&world, 0);
    let again = coordinator.create_hold(&cdaq(), &world.request("b", &[0]));
    assert!(again.is_ok());
    assert_eq!(blocks_asked(&world, 0), before + 1);
}

/// An unblock has one prompt repeat. What was asked for while nobody could see
/// the outcome does not count as that.
#[test]
fn an_unblock_is_repeated_at_once_after_an_outage() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    let market = &world.markets[0];
    let hold = coordinator
        .create_hold(&cdaq(), &world.request("a", &[0]))
        .expect("a hold");
    market.fault(|faults| faults.unblock_has_no_effect = true);
    // The release looks before and after the first try, and only the look
    // before is answered.
    market.inside_next_observe(|market| {
        market.fault(|faults| faults.observe = down("no answer"));
    });
    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("a release");
    market.fault(|faults| *faults = Default::default());
    ticks(&world, &coordinator, 1);
    assert!(market.blocked().is_empty());
}

#[test]
fn a_renter_first_seen_by_the_look_that_grants_is_blocked_elsewhere_at_once() {
    let world = World::new(2, &[Scope::Gpu, Scope::Gpu]);
    let coordinator = world.start();
    let gpu = world.gpu(1);
    world.markets[0].after_next_block(move |market| {
        assert!(market.rent(&gpu, Class::OnDemand));
    });
    let hold = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
    assert!(hold.is_ok());
    assert_eq!(world.markets[1].blocked(), world.gpus(&[0, 1]));
}

// Requests and rehearsals.

#[test]
fn the_first_request_after_the_block_can_be_made_again_is_granted() {
    // Where the whole machine is blocked, the new hold needs no block that was
    // not asked for before.
    for (looks, scope) in (1..=16).flat_map(|looks| [(looks, Scope::Gpu), (looks, Scope::Machine)])
    {
        let world = World::new(2, &[scope]);
        let coordinator = world.start();
        let hold = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
        assert!(hold.is_ok());
        let market = &world.markets[0];
        let others: BTreeSet<GpuId> = &market.blocked() - &world.gpus(&[0]);
        market.lose_blocks();
        market.make_blocks(&others);
        market.fault(|faults| faults.never_blocks = world.gpus(&[0]));
        ticks(&world, &coordinator, looks);
        market.fault(|faults| *faults = Default::default());
        let request = HoldRequest {
            disk_gb: 0,
            ..world.request("b", &[1])
        };
        let asked = coordinator.create_hold(&second(), &request);
        assert!(asked.is_ok(), "after {looks} looks, {scope:?}: {asked:?}");
    }
}

/// The rest of a machine that is blocked as a whole may stay open for long. It
/// is no reason to refuse whoever first wants it.
#[test]
fn how_long_a_spare_gpu_was_open_is_not_held_against_its_first_holder() {
    for is_rehearsal in [false, true] {
        for looks in [1, 2, 3, 8] {
            let world = World::new(2, &[Scope::Machine]);
            let coordinator = world.start();
            let hold = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
            assert!(hold.is_ok());
            let market = &world.markets[0];
            market.fault(|faults| faults.never_blocks = world.gpus(&[1]));
            market.lose_blocks();
            ticks(&world, &coordinator, looks);
            market.fault(|faults| *faults = Default::default());
            let asked = match is_rehearsal {
                true => coordinator.create_hold(&Caller::Host, &world.rehearsal("r", 1)),
                false => coordinator.create_hold(&second(), &world.request("b", &[1])),
            };
            assert!(asked.is_ok(), "{is_rehearsal}, {looks} looks: {asked:?}");
        }
    }
}

#[test]
fn a_rehearsal_does_not_answer_for_another_gpus_block() {
    let world = World::new(2, &[Scope::Gpu]);
    let coordinator = world.start();
    let hold = coordinator
        .create_hold(&cdaq(), &world.request("a", &[0]))
        .expect("a hold");
    let market = &world.markets[0];
    market.fault(|faults| faults.never_blocks = world.gpus(&[0]));
    market.lose_blocks();
    ticks(&world, &coordinator, 5);
    // It is refused, as every request is meanwhile, and shows nothing.
    let asked = coordinator.create_hold(&Caller::Host, &world.rehearsal("r", 1));
    assert_eq!(refusal(asked), Refusal::BlockUnconfirmed);
    assert_ne!(world.disk.book().sharing.state, Proof::Failed);
    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("a release");
    assert!(coordinator.view(&cdaq()).status.can_take_holds, "at once");
    let asked = coordinator.create_hold(&cdaq(), &world.request("b", &[1]));
    assert!(asked.is_ok(), "{asked:?}");
}

#[test]
fn a_rehearsal_whose_end_nobody_could_see_shows_nothing() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    let rehearsal = coordinator
        .create_hold(&Caller::Host, &world.rehearsal("r", 0))
        .expect("a rehearsal");
    world.markets[0].fault(|faults| faults.observe = down("no answer"));
    coordinator
        .release_hold(&Caller::Host, &rehearsal.id, None)
        .expect("a release");
    assert_eq!(world.disk.book().sharing.state, Proof::NotYetProven);
    let alerts = world.alerts.take();
    assert!(
        matches!(alerts[..], [Alert::Unhealthy { .. }]),
        "nor is it said to be still blocked: {alerts:?}"
    );
}

// Alerts.

#[test]
fn a_gpu_whose_block_was_seen_again_does_not_stop_requests_when_it_is_lost() {
    let world = World::new(2, &[Scope::Gpu]);
    let coordinator = world.start();
    let (market, gpu) = (&world.markets[0], world.gpu(0));
    let hold = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
    assert!(hold.is_ok());
    market.lose_blocks();
    market.fault(|faults| faults.never_blocks = [gpu.clone()].into());
    ticks(&world, &coordinator, 3);
    market.make_blocks(&[gpu.clone()].into());
    world.machine.lose_gpu(&gpu);
    world.alerts.take();
    tick_later(&world, &coordinator);
    let alerts = world.alerts.take();
    let is_gone = |alert: &&Alert| matches!(alert, Alert::GpuGone { .. });
    let gone: Vec<&Alert> = alerts.iter().filter(is_gone).collect();
    assert!(
        matches!(
            gone[..],
            [Alert::GpuGone {
                stops_requests: false,
                ..
            }]
        ),
        "{alerts:?}"
    );
}

#[test]
fn only_the_holder_who_needs_the_missing_block_is_said_to_stop_requests() {
    let world = World::new(1, &[Scope::Gpu, Scope::Gpu]);
    let coordinator = world.start();
    let gpu = world.gpu(0);
    let markets = &world.markets;
    // Both have a renter. The first leaves, and then the GPU goes.
    for market in markets {
        market.rent_through_a_block(&gpu, Class::OnDemand);
    }
    tick_later(&world, &coordinator);
    markets[0].fault(|faults| faults.never_blocks = [gpu.clone()].into());
    markets[0].finish(&gpu);
    world.machine.lose_gpu(&gpu);
    // The second marketplace cannot be read, so its renter counts as there.
    markets[1].fault(|faults| faults.observe = down("no answer"));
    world.alerts.take();
    // Looks that come soon after each other do not find that the first one's
    // renter has gone for good.
    for _ in 0..5 {
        coordinator.tick();
    }
    let alerts = world.alerts.take();
    let stopped_by: Vec<&str> = alerts
        .iter()
        .filter_map(|alert| match alert {
            Alert::GpuGone {
                had_by,
                stops_requests: true,
                ..
            } => Some(had_by.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(stopped_by, ["watched-2"], "{alerts:?}");
}

#[test]
fn an_outage_that_shows_in_several_ways_is_told_once_and_so_is_its_end() {
    let world = World::new(2, &[Scope::Gpu, Scope::Gpu]);
    let coordinator = world.start();
    let market = &world.markets[1];
    let hold = coordinator
        .create_hold(&cdaq(), &world.request("a", &[0]))
        .expect("a hold");
    let failed = || down("no answer");
    market.fault(|faults| (faults.block, faults.unblock) = (failed(), failed()));
    assert!(world.markets[0].rent(&world.gpu(1), Class::OnDemand));
    tick_later(&world, &coordinator);
    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("a release");
    for error in [failed(), None, down("another answer"), failed()] {
        market.fault(|faults| faults.observe = error);
        ticks(&world, &coordinator, 2);
    }
    let alerts = world.alerts.take();
    assert!(
        matches!(alerts[..], [Alert::Unhealthy { .. }]),
        "{alerts:?}"
    );
    market.fault(|faults| *faults = Default::default());
    ticks(&world, &coordinator, 3);
    let alerts = world.alerts.take();
    assert_eq!(alerts, [Alert::Recovered(name("watched-2"))]);
}

#[test]
fn a_double_booking_is_told_once_although_one_look_misses_a_renter() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    let (market, gpu) = (&world.markets[0], world.gpu(0));
    let hold = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
    assert!(hold.is_ok());
    market.rent_through_a_block(&gpu, Class::OnDemand);
    tick_later(&world, &coordinator);
    assert_eq!(world.alerts.take().len(), 1);
    market.finish(&gpu);
    tick_later(&world, &coordinator);
    market.rent_through_a_block(&gpu, Class::OnDemand);
    tick_later(&world, &coordinator);
    assert_eq!(world.alerts.take(), []);
    // Once they have gone, another renter is another double booking.
    market.finish(&gpu);
    ticks(&world, &coordinator, 2);
    market.rent_through_a_block(&gpu, Class::OnDemand);
    tick_later(&world, &coordinator);
    assert_eq!(world.alerts.take().len(), 1);
}

#[test]
fn the_disk_that_a_failed_unblock_may_have_given_back_is_asked_for_again() {
    // The GPU stays blocked for the marketplace it is kept for, or because the
    // whole machine is, so only the disk is asked for anew.
    for (scope, kept, disk_gb) in [(Scope::Gpu, 0, 100), (Scope::Machine, 1, 110)] {
        let world = World::new(2, &[scope]);
        let coordinator = world.start();
        let market = &world.markets[0];
        let standing = HoldRequest {
            kind: Kind::Standing,
            marketplace: Some(name("cdaq")),
            disk_gb: disk_gb - 100,
            ..world.request("kept", &[kept])
        };
        let kept = coordinator.create_hold(&Caller::Host, &standing);
        assert!(kept.is_ok());
        let large = |reference: &str| HoldRequest {
            disk_gb: 100,
            ..world.request(reference, &[0])
        };
        let first = coordinator.create_hold(&cdaq(), &large("a"));
        market.fault(|faults| faults.unblock = down("no answer"));
        let released = coordinator.release_hold(&cdaq(), &first.expect("a hold").id, None);
        assert!(released.is_ok());
        market.fault(|faults| *faults = Default::default());

        let before = market.calls().len();
        assert!(coordinator.create_hold(&cdaq(), &large("b")).is_ok());
        let is_asked = market.calls()[before..]
            .iter()
            .any(|call| matches!(call, Call::Block(block) if block.disk_gb == disk_gb));
        assert!(is_asked, "{scope:?}");
    }
}

#[test]
fn a_renter_who_comes_as_a_hold_is_released_is_blocked_elsewhere_at_once() {
    // Sharing is not proven yet, so the release looks once more.
    let world = World::new(1, &[Scope::Gpu, Scope::Gpu]);
    let coordinator = world.start();
    let hold = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
    let gpu = world.gpu(0);
    // The first look is the release's own, and the GPU is free after it.
    world.markets[0].inside_next_observe(move |market| {
        market.inside_next_observe(move |market| {
            assert!(market.rent(&gpu, Class::OnDemand));
        });
    });
    let released = coordinator.release_hold(&cdaq(), &hold.expect("a hold").id, None);
    assert!(released.is_ok());
    assert_eq!(world.markets[1].blocked(), world.gpus(&[0]));
}

#[test]
fn a_missing_block_that_ends_with_its_hold_is_not_told_of() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    let hold = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
    world.markets[0].lose_blocks();
    world.markets[0].fault(|faults| faults.block_has_no_effect = true);
    // It would be told of at the third look, which is the release's.
    ticks(&world, &coordinator, 2);
    let released = coordinator.release_hold(&cdaq(), &hold.expect("a hold").id, None);
    assert!(released.is_ok());
    assert_eq!(world.alerts.take(), []);
}

/// A block fails and is taken back, and then it is there after all: before the
/// next request, or after one of its looks. It may go again at any moment.
#[test]
fn a_block_that_merely_appears_is_no_ground_for_a_hold() {
    let kinds = [Kind::Renter, Kind::Rehearsal, Kind::Standing];
    for (scope, kind) in [Scope::Gpu, Scope::Machine]
        .into_iter()
        .flat_map(|scope| kinds.map(|kind| (scope, kind)))
    {
        for (looks, still_fails) in [(0, false), (1, false), (0, true), (1, true)] {
            let case = format!("{scope:?}, {kind:?}, {looks}, {still_fails}");
            let world = World::new(2, &[scope]);
            let coordinator = world.start();
            let market = &world.markets[0];
            let caller = match kind {
                Kind::Renter => cdaq(),
                Kind::Rehearsal | Kind::Standing => Caller::Host,
            };
            let request = |reference: &str| HoldRequest {
                kind,
                marketplace: (kind == Kind::Standing).then(|| name("cdaq")),
                ..world.request(reference, &[0])
            };
            market.fault(|faults| faults.block = down("no more blocks"));
            let failed = coordinator.create_hold(&caller, &request("a"));
            assert_eq!(refusal(failed), Refusal::BlockUnconfirmed, "{case}");
            let (late, gpus) = (market.clone(), world.gpus(&[0]));
            if looks == 0 {
                late.make_blocks(&gpus);
            }
            if !still_fails {
                market.fault(|faults| *faults = Default::default());
            }
            let was_asked = watch_the_next_request(&world, 10, move || late.make_blocks(&gpus));
            let asked = coordinator.create_hold(&caller, &request("b"));
            assert_eq!(asked.is_ok(), !still_fails, "{case}: {asked:?}");
            let expected = (!still_fails).then_some(true);
            assert_eq!(*was_asked.lock().unwrap(), expected, "{case}");
        }
    }
}

/// Nobody is displaced here. The block of a GPU fails, and one that leaves the
/// GPU out, for the marketplace's own renter is on it, is accepted after that.
#[test]
fn a_block_that_was_accepted_without_a_gpu_is_no_ground_for_it() {
    for still_fails in [false, true] {
        let world = World::new(2, &[Scope::Machine]);
        let coordinator = world.start();
        let market = world.markets[0].clone();
        let request = |reference: &str, index: usize| HoldRequest {
            disk_gb: 0,
            ..world.request(reference, &[index])
        };
        let gpu = world.gpu(1);
        assert!(market.rent(&gpu, Class::OnDemand));
        assert!(coordinator.create_hold(&cdaq(), &request("a", 0)).is_ok());
        market.finish(&gpu);
        market.fault(|faults| faults.block = down("no more blocks"));
        // Two looks, until the renter counts as gone and the GPU is asked for.
        ticks(&world, &coordinator, 2);
        let last = market.calls().pop();
        assert!(matches!(last, Some(Call::Block(block)) if block.gpus.contains(&gpu)));
        assert!(market.rent(&gpu, Class::OnDemand));
        market.fault(|faults| *faults = Default::default());
        tick_later(&world, &coordinator);
        let last = market.calls().pop();
        assert!(matches!(last, Some(Call::Block(block)) if !block.gpus.contains(&gpu)));
        // The renter goes again, and the block that failed is made after all.
        market.finish(&gpu);
        market.make_blocks(&[gpu].into());
        if still_fails {
            market.fault(|faults| faults.block = down("no more blocks"));
        }
        let was_asked = watch_the_next_request(&world, 0, || {});
        let asked = coordinator.create_hold(&second(), &request("b", 1));
        assert_eq!(asked.is_ok(), !still_fails, "{asked:?}");
        let expected = (!still_fails).then_some(true);
        assert_eq!(*was_asked.lock().unwrap(), expected);
    }
}

// What a rehearsal shows.

#[test]
fn an_end_that_nobody_saw_does_not_make_sharing_work_again() {
    let faults: [fn(&mut Faults); 2] = [
        |faults| faults.observe = down("no answer"),
        |faults| faults.health = down("no answer"),
    ];
    for fault in faults {
        let world = World::new(2, &[Scope::Gpu]);
        let coordinator = world.start();
        let end = |reference: &str, outcome| {
            let hold = coordinator.create_hold(&Caller::Host, &world.rehearsal(reference, 0));
            let id = hold.expect("a rehearsal").id;
            if outcome == Outcome::Passed {
                world.markets[0].fault(fault);
            }
            let released = coordinator.release_hold(&Caller::Host, &id, Some(outcome));
            assert!(released.is_ok());
        };
        end("a", Outcome::Failed);
        assert_eq!(world.disk.book().sharing.state, Proof::Failed);
        end("b", Outcome::Passed);
        assert_eq!(world.disk.book().sharing.state, Proof::Failed);
    }
}

#[test]
fn a_rehearsal_whose_block_was_lost_while_it_ran_has_failed() {
    // Found by a tick, by the look of a request that is refused, also when the
    // coordinator starts again after it, or by the release itself.
    for found_by in [
        "a tick",
        "a request",
        "a request and a restart",
        "the release",
    ] {
        let world = World::new(1, &[Scope::Gpu]);
        let mut coordinator = world.start();
        let hold = coordinator.create_hold(&Caller::Host, &world.rehearsal("a", 0));
        world.markets[0].lose_blocks();
        match found_by {
            "a tick" => tick_later(&world, &coordinator),
            "the release" => {}
            _ => {
                let asked = coordinator.create_hold(&cdaq(), &world.request("b", &[0]));
                assert_eq!(refusal(asked), Refusal::GpuHeld);
            }
        }
        if found_by == "a request and a restart" {
            coordinator = world.start();
        }
        let id = hold.expect("a rehearsal").id;
        let released = coordinator.release_hold(&Caller::Host, &id, Some(Outcome::Passed));
        assert!(released.is_ok());
        let sharing = world.disk.book().sharing.state;
        assert_eq!(sharing, Proof::Failed, "found by {found_by}");
    }
}

/// A failure that is known at the release is on the disk with it, so that a crash before
/// the look after the release does not bring an earlier proof back.
#[test]
fn a_crash_right_after_the_release_does_not_forget_that_a_rehearsal_failed() {
    for (what, outcome) in [
        ("the host says so", Some(Outcome::Failed)),
        ("a block was lost", None),
        (
            "a block was lost, and nobody saw it but the coordinator",
            Some(Outcome::Passed),
        ),
    ] {
        let world = World::new(1, &[Scope::Gpu]);
        let coordinator = world.start();
        let rehearse = |reference: &str| {
            let hold = coordinator.create_hold(&Caller::Host, &world.rehearsal(reference, 0));
            hold.expect("a rehearsal").id
        };
        let first = rehearse("a");
        let passed = Some(Outcome::Passed);
        coordinator
            .release_hold(&Caller::Host, &first, passed)
            .expect("a release");
        assert_eq!(world.disk.book().sharing.state, Proof::Proven);

        let second = rehearse("b");
        if outcome != Some(Outcome::Failed) {
            world.markets[0].lose_blocks();
            tick_later(&world, &coordinator);
        }
        // The disk as it is when the release was written down, and nothing after it.
        let kept = Arc::new(Mutex::new(None));
        let (there, id) = (kept.clone(), second.clone());
        world.disk.on_save(move |book| {
            let mut there = there.lock().unwrap();
            if there.is_none() && book.holds.iter().all(|hold| hold.id != id) {
                *there = Some(book.sharing.state);
            }
            Ok(())
        });
        coordinator
            .release_hold(&Caller::Host, &second, outcome)
            .expect("a release");
        assert_eq!(*kept.lock().unwrap(), Some(Proof::Failed), "{what}");
    }
}

/// The same for a failure that is said after the release: it is on the disk before the
/// marketplaces are looked at again.
#[test]
fn a_failure_that_is_said_later_is_on_the_disk_before_the_next_look() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    let hold = coordinator.create_hold(&Caller::Host, &world.rehearsal("a", 0));
    let id = hold.expect("a rehearsal").id;
    let host = &Caller::Host;
    coordinator.release_hold(host, &id, None).expect("released");
    let (disk, seen) = (world.disk.clone(), Arc::new(Mutex::new(None)));
    let there = seen.clone();
    world.markets[0].inside_next_observe(move |_| {
        *there.lock().unwrap() = Some(disk.book().sharing.state);
    });
    let failed = Some(Outcome::Failed);
    coordinator.release_hold(host, &id, failed).expect("said");
    assert_eq!(*seen.lock().unwrap(), Some(Proof::Failed));
}

/// A release that could not be written down has not happened, and shows nothing.
#[test]
fn a_release_that_is_not_written_down_does_not_fail_the_rehearsal() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    let hold = coordinator.create_hold(&Caller::Host, &world.rehearsal("a", 0));
    let id = hold.expect("a rehearsal").id;
    world.disk.set_full(true);
    let failed = Some(Outcome::Failed);
    let released = coordinator.release_hold(&Caller::Host, &id, failed);
    assert_eq!(refusal(released), Refusal::StorageFailed);
    let sharing = coordinator.view(&Caller::Host).status.sharing;
    assert_eq!(sharing.state, Proof::NotYetProven);
}

/// A marketplace that cannot say of its own block whether it is good, as after a restart
/// without what it had written down, shows neither that it works nor that it does not.
#[test]
fn a_block_of_which_its_marketplace_knows_nothing_is_no_failure() {
    // Whether the block is shown again before it is lost for good.
    for is_shown_again in [false, true] {
        let world = World::new(1, &[Scope::Machine]);
        let market = &world.markets[0];
        let coordinator = world.start();
        let hold = coordinator.create_hold(&Caller::Host, &world.rehearsal("a", 0));
        let id = hold.expect("a rehearsal").id;
        drop(coordinator);
        market.unsettle();
        let blocked = market.blocked();
        market.lose_blocks();
        // The first look does not show the block. What follows it settles that.
        let coordinator = world.start();
        if is_shown_again {
            market.make_blocks(&blocked);
            tick_later(&world, &coordinator);
            market.lose_blocks();
            tick_later(&world, &coordinator);
        }
        let released = coordinator.release_hold(&Caller::Host, &id, None);
        released.expect("a release");
        let expected = match is_shown_again {
            true => Proof::Failed,
            false => Proof::NotYetProven,
        };
        assert_eq!(
            world.disk.book().sharing.state,
            expected,
            "{is_shown_again}"
        );
    }
    // A renter on the GPU is no question of what it knows of its block.
    let world = World::new(1, &[Scope::Machine]);
    let coordinator = world.start();
    let hold = coordinator.create_hold(&Caller::Host, &world.rehearsal("a", 0));
    let id = hold.expect("a rehearsal").id;
    world.markets[0].unsettle();
    world.markets[0].rent_through_a_block(&world.gpu(0), Class::OnDemand);
    world.markets[0].lose_blocks();
    tick_later(&world, &coordinator);
    let released = coordinator.release_hold(&Caller::Host, &id, None);
    released.expect("a release");
    assert_eq!(world.disk.book().sharing.state, Proof::Failed);
}

#[test]
fn a_renters_hold_whose_block_was_lost_shows_nothing() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    let hold = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
    world.markets[0].lose_blocks();
    tick_later(&world, &coordinator);
    let released = coordinator.release_hold(&cdaq(), &hold.expect("a hold").id, None);
    assert!(released.is_ok());
    assert_eq!(world.disk.book().sharing.state, Proof::NotYetProven);
}

// A request that a missing block refused.

#[test]
fn a_marketplace_that_never_blocks_is_told_of_once_and_stops_no_request() {
    let world = World::new(2, &[Scope::Gpu]);
    let coordinator = world.start();
    let market = &world.markets[0];
    market.fault(|faults| faults.never_blocks = world.gpus(&[0]));
    for number in 0..10 {
        let asked = coordinator.create_hold(&cdaq(), &world.request(&format!("{number}"), &[0]));
        assert_eq!(refusal(asked), Refusal::BlockUnconfirmed);
        assert!(coordinator.view(&cdaq()).status.can_take_holds);
        tick_later(&world, &coordinator);
    }
    let alerts = world.alerts.take();
    assert!(
        matches!(&alerts[..], [Alert::Unhealthy { marketplace, .. }] if *marketplace == name("watched-1")),
        "{alerts:?}"
    );
    // A request that is served shows that it blocks.
    let served = coordinator.create_hold(&cdaq(), &world.request("other", &[1]));
    assert!(served.is_ok());
    assert_eq!(world.alerts.take(), [Alert::Recovered(name("watched-1"))]);
}

#[test]
fn a_marketplace_that_refuses_every_block_is_told_of_once_and_stops_no_request() {
    // Also where the GPU is shown as blocked all along, and the call fails for
    // another reason, such as the disk.
    for is_shown in [false, true] {
        let world = World::new(1, &[Scope::Gpu]);
        let coordinator = world.start();
        let market = &world.markets[0];
        market.fault(|faults| {
            faults.block = down("no");
            faults.unblock_has_no_effect = is_shown;
        });
        if is_shown {
            market.make_blocks(&world.gpus(&[0]));
        }
        for number in 0..4 {
            let request = world.request(&format!("{number}"), &[0]);
            let asked = coordinator.create_hold(&cdaq(), &request);
            assert_eq!(refusal(asked), Refusal::BlockUnconfirmed);
            assert!(coordinator.view(&cdaq()).status.can_take_holds);
            tick_later(&world, &coordinator);
        }
        let alerts = world.alerts.take();
        assert!(
            matches!(&alerts[..], [Alert::Unhealthy { .. }]),
            "{alerts:?}"
        );
        market.fault(|faults| *faults = Default::default());
        let served = coordinator.create_hold(&cdaq(), &world.request("served", &[0]));
        assert!(served.is_ok());
        assert_eq!(world.alerts.take(), [Alert::Recovered(name("watched-1"))]);
    }
}

#[test]
fn a_first_hold_proves_sharing_beside_another_one() {
    let world = World::new(2, &[Scope::Gpu]);
    let coordinator = world.start();
    let other = coordinator.create_hold(&cdaq(), &world.request("other", &[1]));
    assert!(other.is_ok());
    let hold = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
    let released = coordinator.release_hold(&cdaq(), &hold.expect("a hold").id, None);
    assert!(released.is_ok());
    assert_eq!(world.disk.book().sharing.state, Proof::Proven);
}

#[test]
fn a_gpu_that_must_stay_blocked_has_not_come_back_although_it_is_open() {
    // For a standing hold on the same GPU, or because the whole machine is
    // blocked for another one. That block is lost between the release's looks.
    for (scope, kept) in [(Scope::Machine, 1), (Scope::Gpu, 0)] {
        let world = World::new(2, &[scope]);
        let coordinator = world.start();
        let standing = HoldRequest {
            kind: Kind::Standing,
            marketplace: Some(name("cdaq")),
            ..world.request("kept", &[kept])
        };
        assert!(coordinator.create_hold(&Caller::Host, &standing).is_ok());
        let hold = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
        world.markets[0].inside_next_observe(|market| market.lose_blocks());
        let released = coordinator.release_hold(&cdaq(), &hold.expect("a hold").id, None);
        assert!(released.is_ok());
        let sharing = world.disk.book().sharing.state;
        assert_eq!(sharing, Proof::NotYetProven, "{scope:?}");
    }
}

/// What the machine does before a release.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Machine {
    IsRead,
    IsNotRead,
    IsNotReadSinceTheStart,
    LostTheGpu,
}

#[test]
fn what_the_end_of_a_hold_shows() {
    use Machine::{IsNotRead, IsNotReadSinceTheStart, IsRead, LostTheGpu};
    use Proof::{Failed, NotYetProven, Proven};
    // The scope, the GPU that a standing hold keeps blocked, the machine, whether
    // the released GPU 0 is still shown as blocked, and what the end shows.
    // None: the marketplace does not answer.
    let rows = [
        // Nobody can see it.
        (Scope::Gpu, None, IsRead, None, NotYetProven),
        (Scope::Machine, Some(1), IsRead, None, NotYetProven),
        // It must stay blocked, so it cannot come back.
        (Scope::Machine, Some(1), IsRead, Some(true), NotYetProven),
        (Scope::Machine, Some(1), IsRead, Some(false), NotYetProven),
        (
            Scope::Machine,
            Some(1),
            IsNotRead,
            Some(false),
            NotYetProven,
        ),
        (
            Scope::Machine,
            Some(1),
            IsNotReadSinceTheStart,
            Some(false),
            NotYetProven,
        ),
        (
            Scope::Machine,
            Some(1),
            LostTheGpu,
            Some(false),
            NotYetProven,
        ),
        // It is open again.
        (Scope::Gpu, None, IsRead, Some(false), Proven),
        (Scope::Gpu, Some(1), IsRead, Some(false), Proven),
        (Scope::Machine, None, IsRead, Some(false), Proven),
        // It is open, and perhaps only because it has gone.
        (Scope::Gpu, None, IsNotRead, Some(false), NotYetProven),
        (Scope::Gpu, None, LostTheGpu, Some(false), NotYetProven),
        (Scope::Gpu, Some(1), LostTheGpu, Some(false), NotYetProven),
        (Scope::Machine, None, LostTheGpu, Some(false), NotYetProven),
        // It is still blocked, and more may be blocked than is asked for.
        (Scope::Gpu, Some(1), IsRead, Some(true), NotYetProven),
        // It is still blocked for no reason.
        (Scope::Gpu, None, IsRead, Some(true), Failed),
        (Scope::Machine, None, IsRead, Some(true), Failed),
        (Scope::Gpu, None, LostTheGpu, Some(true), Failed),
    ];
    let mut wrong = Vec::new();
    for row in rows {
        let (scope, kept, machine, is_blocked, expected) = row;
        // A renter's first hold never shows that sharing fails. A rehearsal of which
        // nobody says that it passed never shows that it works.
        for is_rehearsal in [true, false] {
            let world = World::new(2, &[scope]);
            let mut coordinator = world.start();
            if let Some(kept) = kept {
                let standing = HoldRequest {
                    kind: Kind::Standing,
                    marketplace: Some(name("cdaq")),
                    ..world.request("kept", &[kept])
                };
                assert!(coordinator.create_hold(&Caller::Host, &standing).is_ok());
            }
            let (caller, request) = match is_rehearsal {
                true => (Caller::Host, world.rehearsal("a", 0)),
                false => (cdaq(), world.request("a", &[0])),
            };
            let hold = coordinator.create_hold(&caller, &request).expect("a hold");
            let (gpu, others) = (world.gpus(&[0]), world.gpus(kept.as_slice()));
            match machine {
                IsRead => {}
                LostTheGpu => world.machine.lose_gpu(&world.gpu(0)),
                IsNotRead => world.machine.set_broken(true),
                IsNotReadSinceTheStart => {
                    world.machine.set_broken(true);
                    coordinator = world.start();
                }
            }
            // The release looks twice, and this is what the second look finds.
            world.markets[0].fault(|faults| faults.unblock_has_no_effect = true);
            world.markets[0].inside_next_observe(move |market| {
                market.lose_blocks();
                market.make_blocks(&others);
                match is_blocked {
                    None => market.fault(|faults| faults.observe = down("no answer")),
                    Some(true) => market.make_blocks(&gpu),
                    Some(false) => {}
                }
            });
            assert!(coordinator.release_hold(&caller, &hold.id, None).is_ok());
            let expected = match (is_rehearsal, expected) {
                (false, Failed) | (true, Proven) => NotYetProven,
                (_, expected) => expected,
            };
            let shown = world.disk.book().sharing.state;
            if shown != expected {
                wrong.push(format!("{row:?}, rehearsal {is_rehearsal}: {shown:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Where the machine is blocked as a whole, a GPU that is not in the last
/// reading must stay blocked too. It comes back as the release looks again.
#[test]
fn a_gpu_that_comes_back_at_the_release_has_not_shown_its_return() {
    for is_restarted in [false, true] {
        let world = World::new(2, &[Scope::Machine]);
        let mut coordinator = world.start();
        let standing = HoldRequest {
            kind: Kind::Standing,
            marketplace: Some(name("cdaq")),
            ..world.request("kept", &[1])
        };
        assert!(coordinator.create_hold(&Caller::Host, &standing).is_ok());
        let hold = coordinator.create_hold(&Caller::Host, &world.rehearsal("a", 0));
        let kept = world.gpus(&[1]);
        if is_restarted {
            world.machine.set_broken(true);
            coordinator = world.start();
        } else {
            world.machine.lose_gpu(&world.gpu(0));
            tick_later(&world, &coordinator);
        }
        // Inside the first look of the release, once the machine was read.
        let machine = world.machine.clone();
        world.markets[0].inside_next_observe(move |market| {
            machine.set_broken(false);
            machine.return_gpus();
            market.lose_blocks();
            market.make_blocks(&kept);
        });
        let released = coordinator.release_hold(&Caller::Host, &hold.expect("a hold").id, None);
        assert!(released.is_ok());
        let shown = world.disk.book().sharing.state;
        assert_eq!(shown, Proof::NotYetProven, "restarted: {is_restarted}");
    }
}

#[test]
fn a_gpu_that_stays_blocked_beside_another_hold_is_for_the_host_to_judge() {
    // A marketplace may block more than it is asked to while it blocks anything.
    let cases = [
        (None, Proof::NotYetProven),
        (Some(Outcome::Passed), Proof::Proven),
        (Some(Outcome::Failed), Proof::Failed),
    ];
    for (outcome, expected) in cases {
        let world = World::new(2, &[Scope::Gpu]);
        let coordinator = world.start();
        let other = coordinator.create_hold(&cdaq(), &world.request("other", &[1]));
        assert!(other.is_ok());
        let hold = coordinator.create_hold(&Caller::Host, &world.rehearsal("a", 0));
        world.markets[0].fault(|faults| faults.blocks_too = world.gpus(&[0]));
        let id = hold.expect("a rehearsal").id;
        let released = coordinator.release_hold(&Caller::Host, &id, outcome);
        assert!(released.is_ok());
        assert_eq!(world.disk.book().sharing.state, expected);
    }
}

#[test]
fn no_holds_can_be_taken_while_the_disk_cannot_be_written() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    world.disk.set_full(true);
    let asked = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
    assert_eq!(refusal(asked), Refusal::StorageFailed);
    let status = coordinator.view(&cdaq()).status;
    assert_eq!(
        (status.can_take_holds, status.repair),
        (false, Some(Repair::Storage))
    );
    world.disk.set_full(false);
    tick_later(&world, &coordinator);
    assert!(coordinator.view(&cdaq()).status.can_take_holds);
}

#[test]
fn a_block_that_is_shown_after_the_refusal_is_a_recovery() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    let market = &world.markets[0];
    market.fault(|faults| faults.block_has_no_effect = true);
    let asked = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
    assert_eq!(refusal(asked), Refusal::BlockUnconfirmed);
    ticks(&world, &coordinator, 3);
    assert_eq!(world.alerts.take().len(), 1, "nothing has shown it well");
    market.make_blocks(&world.gpus(&[0]));
    tick_later(&world, &coordinator);
    assert_eq!(world.alerts.take(), [Alert::Recovered(name("watched-1"))]);
}

#[test]
fn a_missing_block_is_asked_for_at_four_looks_in_a_row_and_then_less_often() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    let hold = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
    assert!(hold.is_ok());
    let market = &world.markets[0];
    market.lose_blocks();
    market.fault(|faults| faults.block_has_no_effect = true);
    let asked: Vec<usize> = (0..7)
        .map(|_| {
            let before = blocks_asked(&world, 0);
            tick_later(&world, &coordinator);
            blocks_asked(&world, 0) - before
        })
        .collect();
    assert_eq!(asked, [1, 1, 1, 1, 0, 1, 0]);
}

#[test]
fn the_first_reading_after_a_restart_brings_no_gpu_back() {
    let world = World::new(1, &[Scope::Gpu]);
    let hold = world
        .start()
        .create_hold(&cdaq(), &world.request("a", &[0]));
    assert!(hold.is_ok());
    let market = &world.markets[0];
    market.lose_blocks();
    market.fault(|faults| faults.block_has_no_effect = true);
    world.machine.set_broken(true);
    let coordinator = world.start();
    ticks(&world, &coordinator, 4);
    world.machine.set_broken(false);
    world.alerts.take();
    tick_later(&world, &coordinator);
    assert_eq!(world.alerts.take(), [Alert::MachineRecovered]);
}

#[cfg(feature = "priority")]
mod displacing {
    use super::*;
    use hostmux::adapter::fake::FakeAdapter;
    use hostmux::clock::Clock;
    use hostmux::coordinator::Priority;
    use std::time::Duration;

    /// The first marketplace has an on-demand renter on the first GPU, which the
    /// second therefore has to block, and an interruptible one on the other.
    fn world() -> World {
        let world = World {
            priority: Priority::OnDemandFirst,
            ..World::new(2, &[Scope::Gpu, Scope::Gpu])
        };
        assert!(world.markets[0].rent(&world.gpu(0), Class::OnDemand));
        assert!(world.markets[0].rent(&world.gpu(1), Class::Interruptible));
        world
    }

    fn patient(world: &World, reference: &str) -> HoldRequest {
        HoldRequest {
            wait: Duration::from_secs(60),
            ..world.request(reference, &[1])
        }
    }

    fn was_anyone_asked_to_go(world: &World) -> bool {
        let calls = world.markets.iter().flat_map(|market| market.calls());
        let mut blocks = calls.map(|call| match call {
            Call::Block(block) | Call::Unblock(block) => block,
        });
        blocks.any(|block| !block.displace.is_empty())
    }

    #[test]
    fn nobody_is_displaced_while_another_marketplace_makes_no_block() {
        for (looks, is_silent) in [0, 1, 10].into_iter().flat_map(|n| [(n, false), (n, true)]) {
            let world = world();
            world.markets[1].fault(|faults| match is_silent {
                true => faults.block_has_no_effect = true,
                false => faults.block = down("no more blocks"),
            });
            let coordinator = world.start();
            ticks(&world, &coordinator, looks);
            for reference in ["a", "b"] {
                let asked = coordinator.create_hold(&cdaq(), &patient(&world, reference));
                assert_eq!(refusal(asked), Refusal::BlockUnconfirmed);
            }
            assert!(!was_anyone_asked_to_go(&world), "after {looks} looks");
            // The first request after that is served.
            world.markets[1].fault(|faults| *faults = Default::default());
            let asked = coordinator.create_hold(&cdaq(), &patient(&world, "c"));
            assert!(asked.is_ok(), "after {looks} looks: {asked:?}");
        }
    }

    #[test]
    fn nobody_is_displaced_over_a_block_that_was_lost_a_moment_ago() {
        let world = world();
        let coordinator = world.start();
        tick_later(&world, &coordinator);
        assert_eq!(world.markets[1].blocked(), world.gpus(&[0, 1]));
        world.markets[1].lose_blocks();
        world.markets[1].fault(|faults| faults.never_blocks = world.gpus(&[0]));
        let asked = coordinator.create_hold(&cdaq(), &patient(&world, "a"));
        assert_eq!(refusal(asked), Refusal::BlockUnconfirmed);
        assert!(!was_anyone_asked_to_go(&world));
    }

    #[test]
    fn no_other_renter_is_asked_to_go_once_one_marketplace_refuses() {
        let world = World {
            priority: Priority::OnDemandFirst,
            ..World::new(2, &[Scope::Gpu, Scope::Gpu])
        };
        for index in [0, 1] {
            let renter = Class::Interruptible;
            assert!(world.markets[index].rent(&world.gpu(index), renter));
        }
        let coordinator = world.start();
        tick_later(&world, &coordinator);
        // All is well until the renters are to be asked.
        let first = world.markets[0].clone();
        world.markets[1].inside_next_observe(move |market| {
            market.inside_next_observe(move |_| {
                first.fault(|faults| faults.block = down("no more blocks"));
            });
        });
        let request = HoldRequest {
            gpus: world.gpus(&[0, 1]),
            ..patient(&world, "a")
        };
        let asked = coordinator.create_hold(&cdaq(), &request);
        assert_eq!(refusal(asked), Refusal::BlockUnconfirmed);
        let displaces = |call: &Call| {
            let (Call::Block(block) | Call::Unblock(block)) = call;
            !block.displace.is_empty()
        };
        assert!(world.markets[0].calls().iter().any(displaces));
        assert!(!world.markets[1].calls().iter().any(displaces));
    }

    /// Only where the renter is does a block wait for them. Anywhere else it is
    /// missing like any other: it is trouble soon, and stays so until it is
    /// back, whatever becomes of the request.
    #[test]
    fn a_block_that_is_lost_elsewhere_during_the_wait_is_trouble_until_it_is_back() {
        let world = world();
        let coordinator = world.start();
        let [first, other] = [0, 1].map(|index| world.markets[index].clone());
        first.fault(|faults| faults.slow_to_clear = true);
        let (losing, gpus) = (other.clone(), world.gpus(&[1]));
        world.clock.during_sleep(move || {
            losing.fault(|faults| faults.never_blocks = gpus);
            losing.lose_blocks();
        });
        let asked = coordinator.create_hold(&cdaq(), &patient(&world, "a"));
        // It does not wait for a renter who would go for nothing.
        assert_eq!(refusal(asked), Refusal::BlockUnconfirmed);
        first.clear();
        assert!(first.rentals().contains_key(&world.gpu(1)));
        let alerts = world.alerts.take();
        assert!(
            matches!(alerts[..], [Alert::Unhealthy { .. }]),
            "{alerts:?}"
        );
        ticks(&world, &coordinator, 3);
        assert_eq!(world.alerts.take(), [], "nothing is better yet");
        other.fault(|faults| *faults = Default::default());
        ticks(&world, &coordinator, 14);
        assert_eq!(world.alerts.take(), [Alert::Recovered(name("watched-2"))]);
    }

    /// From the look that no longer finds the renter, their marketplace has a
    /// block to make like any other.
    #[test]
    fn a_renter_who_has_gone_is_no_excuse_for_a_missing_block() {
        let world = world();
        let coordinator = world.start();
        let (first, gpu) = (world.markets[0].clone(), world.gpu(1));
        first.fault(|faults| faults.slow_to_clear = true);
        world.clock.during_sleep(move || {
            first.finish(&gpu);
            first.fault(|faults| faults.never_blocks = [gpu].into());
        });
        let before = world.clock.elapsed();
        let asked = coordinator.create_hold(&cdaq(), &patient(&world, "a"));
        assert_eq!(refusal(asked), Refusal::BlockUnconfirmed);
        // One look that misses them, and two that miss the block.
        assert_eq!(world.clock.elapsed() - before, Duration::from_secs(6));
    }

    /// That look may be wrong, so it does not take the notice back.
    #[test]
    fn a_renter_whom_one_look_misses_is_still_asked_to_go() {
        let world = world();
        let coordinator = world.start();
        let (first, gpu) = (world.markets[0].clone(), world.gpu(1));
        first.fault(|faults| faults.slow_to_clear = true);
        world.clock.during_sleep(move || first.finish(&gpu));
        let asked = coordinator.create_hold(&cdaq(), &patient(&world, "a"));
        assert!(asked.is_ok(), "{asked:?}");
        let calls = world.markets[0].calls();
        let mut blocks = calls.iter().filter_map(|call| match call {
            Call::Block(block) => Some(&block.displace),
            Call::Unblock(_) => None,
        });
        assert_eq!(blocks.next_back(), Some(&world.gpus(&[1])));
    }

    /// Whoever comes during the wait and is on demand is not asked to go.
    #[test]
    fn nobody_but_an_interruptible_renter_is_asked_to_go() {
        let world = world();
        let coordinator = world.start();
        let [first, other] = [0, 1].map(|index| world.markets[index].clone());
        first.fault(|faults| faults.slow_to_clear = true);
        let (gpu, ticking) = (world.gpu(1), coordinator.clone());
        world.clock.during_sleep(move || {
            other.rent_through_a_block(&gpu, Class::OnDemand);
            ticking.tick();
        });
        let asked = coordinator.create_hold(&cdaq(), &patient(&world, "a"));
        assert_eq!(refusal(asked), Refusal::GpuHeld);
        let displaces = |call: &Call| {
            let (Call::Block(block) | Call::Unblock(block)) = call;
            !block.displace.is_empty()
        };
        assert!(world.markets[0].calls().iter().any(displaces));
        assert!(!world.markets[1].calls().iter().any(displaces));
    }

    #[test]
    fn a_block_that_only_the_refused_request_needed_is_no_recovery() {
        // Whether it was refused for the block, or for something else meanwhile.
        for breaks in [false, true] {
            let world = World {
                priority: Priority::OnDemandFirst,
                ..World::new(2, &[Scope::Gpu, Scope::Gpu])
            };
            assert!(world.markets[0].rent(&world.gpu(1), Class::Interruptible));
            let coordinator = world.start();
            tick_later(&world, &coordinator);
            world.markets[1].fault(|faults| faults.never_blocks = world.gpus(&[0]));
            world.alerts.take();
            // A tick during the wait makes the missing block overdue.
            let (ticking, machine) = (coordinator.clone(), world.machine.clone());
            world.clock.during_sleep(move || {
                ticking.tick();
                machine.set_broken(breaks);
            });
            let request = HoldRequest {
                wait: Duration::from_secs(60),
                ..world.request("a", &[0, 1])
            };
            let asked = coordinator.create_hold(&cdaq(), &request);
            let expected = match breaks {
                true => Refusal::MachineUnreadable,
                false => Refusal::BlockUnconfirmed,
            };
            assert_eq!(refusal(asked), expected);
            world.machine.set_broken(false);
            ticks(&world, &coordinator, 2);
            let alerts = world.alerts.take();
            let of_the_marketplace: Vec<_> = alerts
                .iter()
                .filter(|alert| matches!(alert, Alert::Unhealthy { .. } | Alert::Recovered(_)))
                .collect();
            assert!(
                matches!(of_the_marketplace[..], [Alert::Unhealthy { .. }]),
                "{alerts:?}"
            );
        }
    }

    #[test]
    fn a_displaced_renter_who_returns_at_the_release_is_blocked_elsewhere_at_once() {
        let world = World {
            priority: Priority::OnDemandFirst,
            ..World::new(1, &[Scope::Gpu, Scope::Gpu, Scope::Gpu])
        };
        assert!(world.markets[0].rent(&world.gpu(0), Class::Interruptible));
        let coordinator = world.start();
        let request = HoldRequest {
            wait: Duration::from_secs(60),
            ..world.request("a", &[0])
        };
        let hold = coordinator.create_hold(&cdaq(), &request);
        // By then they are no longer remembered as one who may still be there.
        ticks(&world, &coordinator, 2);
        assert_eq!(world.disk.book().sharing.state, Proof::NotYetProven);
        let released = coordinator.release_hold(&cdaq(), &hold.expect("a hold").id, None);
        assert!(released.is_ok());
        assert!(world.markets[0].rentals().contains_key(&world.gpu(0)));
        for market in &world.markets[1..] {
            assert_eq!(market.blocked(), world.gpus(&[0]));
        }
    }

    /// The renter on this GPU goes by themself, and a block is there instead.
    fn is_replaced_by_a_block(market: &FakeAdapter, gpu: &GpuId) {
        market.finish(gpu);
        market.make_blocks(&[gpu.clone()].into());
    }

    /// A marketplace with one interruptible renter, on the first GPU.
    fn one_renter(gpus: u32, scope: Scope) -> World {
        let world = World {
            priority: Priority::OnDemandFirst,
            ..World::new(gpus, &[scope])
        };
        assert!(world.markets[0].rent(&world.gpu(0), Class::Interruptible));
        world
    }

    #[test]
    fn the_late_block_of_a_failed_displacement_is_no_ground_for_a_hold() {
        for (scope, still_fails) in [
            (Scope::Gpu, false),
            (Scope::Gpu, true),
            (Scope::Machine, false),
            (Scope::Machine, true),
        ] {
            let world = one_renter(1, scope);
            let coordinator = world.start();
            let market = world.markets[0].clone();
            let request = |reference: &str| HoldRequest {
                disk_gb: 20,
                wait: Duration::from_secs(60),
                ..world.request(reference, &[0])
            };
            market.fault(|faults| faults.block = down("no more blocks"));
            let failed = coordinator.create_hold(&cdaq(), &request("a"));
            assert_eq!(refusal(failed), Refusal::BlockUnconfirmed);
            assert!(matches!(market.calls().last(), Some(Call::Unblock(_))));
            // Another request is what shows the marketplace well again.
            market.fault(|faults| *faults = Default::default());
            let (late, gpu) = (market.clone(), world.gpu(0));
            let was_asked = watch_the_next_request(&world, 20, move || {
                is_replaced_by_a_block(&late, &gpu);
                late.fault(|faults| faults.block = still_fails.then(|| down("no")).flatten());
            });
            let asked = coordinator.create_hold(&cdaq(), &request("b"));
            assert_eq!(asked.is_ok(), !still_fails, "{scope:?}: {asked:?}");
            // Neither without the GPU's block nor without the disk.
            let expected = (!still_fails).then_some(true);
            assert_eq!(*was_asked.lock().unwrap(), expected, "{scope:?}");
            if still_fails {
                assert!(market.blocked().is_empty());
            }
        }
    }

    /// The marketplace keeps to its contract and blocks more than it is asked to.
    #[test]
    fn a_renter_who_leaves_by_themself_is_not_asked_to_go() {
        for scope in [Scope::Gpu, Scope::Machine] {
            let world = one_renter(2, scope);
            let coordinator = world.start();
            let market = world.markets[0].clone();
            market.fault(|faults| faults.blocks_too = world.gpus(&[0]));
            let other = coordinator.create_hold(&second(), &world.request("other", &[1]));
            assert!(other.is_ok());
            assert_eq!(market.blocked(), world.gpus(&[0, 1]));
            let (leaving, gpu) = (market.clone(), world.gpu(0));
            // The disk of both holds.
            let was_asked = watch_the_next_request(&world, 20, move || leaving.finish(&gpu));
            let request = HoldRequest {
                wait: Duration::from_secs(60),
                ..world.request("a", &[0])
            };
            let asked = coordinator.create_hold(&cdaq(), &request);
            assert!(asked.is_ok(), "{scope:?}: {asked:?}");
            assert_eq!(*was_asked.lock().unwrap(), Some(true), "{scope:?}");
            assert!(!was_anyone_asked_to_go(&world), "{scope:?}");
        }
    }

    /// A block that failed for one GPU is not made good by one for another.
    #[test]
    fn a_block_that_was_accepted_counts_for_the_gpus_it_named() {
        let world = one_renter(3, Scope::Gpu);
        let (market, gpu) = (world.markets[0].clone(), world.gpu(0));
        market.finish(&gpu);
        let standing = HoldRequest {
            kind: Kind::Standing,
            marketplace: Some(name("cdaq")),
            disk_gb: 0,
            ..world.request("kept", &[0])
        };
        assert!(world.start().create_hold(&Caller::Host, &standing).is_ok());
        // A renter is on the GPU all the same, so after a restart it is not
        // asked for, but by the request that displaces them.
        market.lose_blocks();
        assert!(market.rent(&gpu, Class::Interruptible));
        let coordinator = world.start();
        tick_later(&world, &coordinator);
        for index in [1, 2] {
            // Busy, so that no idle GPU is there to be used first.
            world.machine.start_process(&world.gpu(index));
        }
        let request = |reference: &str| HoldRequest {
            disk_gb: 0,
            wait: Duration::from_secs(60),
            ..world.request(reference, &[0])
        };
        market.fault(|faults| faults.block = down("no more blocks"));
        let failed = coordinator.create_hold(&cdaq(), &request("a"));
        assert_eq!(refusal(failed), Refusal::BlockUnconfirmed);
        market.fault(|faults| *faults = Default::default());
        world.machine.stop_process(&world.gpu(1));
        let other = HoldRequest {
            disk_gb: 0,
            ..world.request("other", &[1])
        };
        assert!(coordinator.create_hold(&second(), &other).is_ok());
        let late = market.clone();
        let was_asked =
            watch_the_next_request(&world, 0, move || is_replaced_by_a_block(&late, &gpu));
        let asked = coordinator.create_hold(&cdaq(), &request("b"));
        assert!(asked.is_ok(), "{asked:?}");
        assert_eq!(*was_asked.lock().unwrap(), Some(true));
    }

    /// The GPU was blocked all the time, and the disk was never asked for.
    #[test]
    fn a_hold_inside_a_standing_one_has_its_own_disk_asked_for() {
        let world = World {
            priority: Priority::OnDemandFirst,
            ..World::new(1, &[Scope::Gpu])
        };
        let coordinator = world.start();
        let standing = HoldRequest {
            kind: Kind::Standing,
            marketplace: Some(name("cdaq")),
            disk_gb: 0,
            ..world.request("kept", &[0])
        };
        assert!(coordinator.create_hold(&Caller::Host, &standing).is_ok());
        let (market, gpu) = (world.markets[0].clone(), world.gpu(0));
        market.rent_through_a_block(&gpu, Class::Interruptible);
        tick_later(&world, &coordinator);
        let was_asked = watch_the_next_request(&world, 20, move || market.finish(&gpu));
        let request = HoldRequest {
            disk_gb: 20,
            wait: Duration::from_secs(60),
            ..world.request("a", &[0])
        };
        let asked = coordinator.create_hold(&cdaq(), &request);
        assert!(asked.is_ok(), "{asked:?}");
        assert_eq!(*was_asked.lock().unwrap(), Some(true));
    }

    /// One marketplace's renter has gone and a block is there that it was not
    /// asked for. The other one's renter waits until it has accepted one.
    #[test]
    fn nobody_is_displaced_over_a_block_that_merely_appears() {
        for refuses in [true, false] {
            let world = World {
                priority: Priority::OnDemandFirst,
                ..World::new(2, &[Scope::Gpu, Scope::Gpu])
            };
            for index in [0, 1] {
                let renter = Class::Interruptible;
                assert!(world.markets[index].rent(&world.gpu(index), renter));
            }
            let coordinator = world.start();
            tick_later(&world, &coordinator);
            // Each blocks the other one's GPU by now.
            let (other, gpu) = (world.markets[1].clone(), world.gpu(1));
            watch_the_next_request(&world, 0, move || {
                other.before_next_block(move |other| {
                    is_replaced_by_a_block(other, &gpu);
                    let later = refuses.then(|| down("no")).flatten();
                    other.after_next_block(move |other| {
                        other.fault(|faults| faults.block = later);
                    });
                });
            });
            let request = HoldRequest {
                gpus: world.gpus(&[0, 1]),
                ..patient(&world, "a")
            };
            let asked = coordinator.create_hold(&cdaq(), &request);
            assert_eq!(asked.is_ok(), !refuses, "{asked:?}");
            assert_eq!(was_anyone_asked_to_go(&world), !refuses);
        }
    }

    #[test]
    fn what_is_settled_for_others_during_the_wait_does_not_undo_the_ground() {
        // A tick, or the release of a hold with a disk of its own.
        for is_tick in [true, false] {
            let world = one_renter(2, Scope::Gpu);
            let coordinator = world.start();
            let market = world.markets[0].clone();
            let other = coordinator.create_hold(&second(), &world.request("other", &[1]));
            let other = other.expect("a hold").id;
            market.fault(|faults| faults.slow_to_clear = true);
            let (agent, clearing) = (coordinator.clone(), market.clone());
            world.clock.during_sleep(move || {
                clearing.clear();
                match is_tick {
                    true => agent.tick(),
                    false => assert!(agent.release_hold(&second(), &other, None).is_ok()),
                }
            });
            let was_asked = watch_the_next_request(&world, 20, || {});
            let request = HoldRequest {
                disk_gb: 20,
                wait: Duration::from_secs(60),
                ..world.request("a", &[0])
            };
            let asked = coordinator.create_hold(&cdaq(), &request);
            assert!(asked.is_ok(), "{asked:?}");
            assert_eq!(*was_asked.lock().unwrap(), Some(true));
            let keeps = |call: &Call| match call {
                Call::Block(_) => true,
                Call::Unblock(keep) => keep.gpus.contains(&world.gpu(0)) && keep.disk_gb >= 20,
            };
            let calls = market.calls();
            let asked_at = calls.iter().position(
                |call| matches!(call, Call::Block(block) if block.gpus.contains(&world.gpu(0))),
            );
            assert!(calls[asked_at.expect("it was asked")..].iter().all(keeps));
        }
    }

    #[test]
    fn a_renter_may_stay_once_another_block_fails_during_the_wait() {
        let world = world();
        let coordinator = world.start();
        let [first, other] = [0, 1].map(|index| world.markets[index].clone());
        first.fault(|faults| faults.slow_to_clear = true);
        let failing = first.clone();
        world.clock.during_sleep(move || {
            other.lose_blocks();
            other.fault(|faults| faults.block = down("no more blocks"));
            failing.fault(|faults| faults.block = down("no more blocks"));
        });
        let asked = coordinator.create_hold(&cdaq(), &patient(&world, "a"));
        assert_eq!(refusal(asked), Refusal::BlockUnconfirmed);
        first.clear();
        assert!(first.paused().is_empty());
        assert!(first.rentals().contains_key(&world.gpu(1)));
    }
}
