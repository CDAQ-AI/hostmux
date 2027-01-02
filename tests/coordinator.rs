//! One holder per GPU: every way to win, lose, fail and start again, against a
//! simulated machine and doubles of the watched marketplaces.

#[path = "support/world.rs"]
#[allow(dead_code)]
mod world;

use std::collections::BTreeSet;
use std::sync::{Arc, Barrier, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use hostmux::adapter::fake::{Call, Faults};
use hostmux::adapter::{AdapterError, Scope};
use hostmux::coordinator::book::{Book, Evidence, Kind, Phase, Proof};
use hostmux::coordinator::view::{Occupancy, Repair};
use hostmux::coordinator::{Alert, Caller, Coordinator, HoldRequest, Outcome, Refusal, TICK};
use hostmux::names::Class;
use serde_json::json;
use world::{World, cdaq, name, refusal, second, see, tick_later};

fn unreachable() -> Option<AdapterError> {
    Some(AdapterError::Unreachable("no route".to_owned()))
}

fn denied() -> Option<AdapterError> {
    Some(AdapterError::Denied("a permission is missing".to_owned()))
}

fn blocks_asked(world: &World, market: usize) -> usize {
    let calls = world.markets[market].calls();
    let is_block = |call: &&Call| matches!(call, Call::Block(_));
    calls.iter().filter(is_block).count()
}

fn proof(world: &World) -> Proof {
    world.disk.book().sharing.state
}

// The race.

#[test]
fn of_two_callers_that_race_for_one_gpu_one_wins() {
    for _ in 0..50 {
        let world = World::new(1, &[Scope::Gpu]);
        let coordinator = world.start();
        let start = Barrier::new(2);
        let answers = thread::scope(|scope| {
            [cdaq(), second()]
                .map(|caller| {
                    let request = world.request("lease", &[0]);
                    let (coordinator, start) = (&coordinator, &start);
                    scope.spawn(move || {
                        start.wait();
                        coordinator.create_hold(&caller, &request)
                    })
                })
                .map(|thread| thread.join().expect("no panic"))
        });
        let refused: Vec<_> = answers.iter().filter_map(|a| a.as_ref().err()).collect();
        assert_eq!(refused, [&Refusal::GpuHeld]);
        assert_eq!(world.disk.book().holds.len(), 1);
    }
}

#[test]
fn a_caller_that_asks_while_another_is_being_granted_loses() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    let (send, late) = mpsc::channel();
    let rival = (coordinator.clone(), world.request("late", &[0]));
    world.markets[0].before_next_block(move |_| {
        // The first caller is past its checks and has no block yet.
        let asking = thread::spawn(move || rival.0.create_hold(&second(), &rival.1));
        send.send(asking).expect("the test is waiting");
    });
    let first = coordinator.create_hold(&cdaq(), &world.request("early", &[0]));
    assert!(first.is_ok());
    let late = late.recv().expect("the rival asked").join();
    assert_eq!(refusal(late.expect("no panic")), Refusal::GpuHeld);
}

#[test]
fn a_rental_that_is_seen_first_refuses_the_hold() {
    let world = World::new(2, &[Scope::Gpu]);
    let coordinator = world.start();
    assert!(world.markets[0].rent(&world.gpu(0), Class::OnDemand));
    let asked = coordinator.create_hold(&cdaq(), &world.request("a", &[0, 1]));
    assert_eq!(refusal(asked), Refusal::GpuHeld);
    assert_eq!(
        blocks_asked(&world, 0),
        0,
        "refused before any block is made"
    );
    assert!(world.disk.book().counts.is_empty(), "nor written down");
    let seen = see(&coordinator, &cdaq(), 0);
    assert_eq!(seen.holder, Some(name("watched-1")));
    assert!(!seen.available);
}

#[test]
fn a_rental_that_gets_in_before_the_block_wins() {
    let world = World::new(2, &[Scope::Gpu]);
    let coordinator = world.start();
    let gpu = world.gpu(0);
    world.markets[0].before_next_block(move |market| {
        assert!(market.rent(&gpu, Class::Interruptible));
    });
    let asked = coordinator.create_hold(&cdaq(), &world.request("a", &[0, 1]));
    assert_eq!(refusal(asked), Refusal::GpuHeld);
    assert!(world.disk.book().holds.is_empty());
    assert!(
        world.markets[0].blocked().is_empty(),
        "the other GPU's block is undone"
    );
    assert_eq!(world.markets[0].rentals().len(), 1, "the renter stays");
}

#[test]
fn whatever_appears_after_the_block_refuses_the_hold() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    let gpu = world.gpu(0);
    let rented = gpu.clone();
    world.markets[0]
        .after_next_block(move |market| market.rent_through_a_block(&rented, Class::OnDemand));
    let asked = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
    assert_eq!(refusal(asked), Refusal::GpuHeld);
    world.markets[0].finish(&gpu);

    let (machine, busy) = (world.machine.clone(), gpu.clone());
    world.markets[0].after_next_block(move |_| machine.start_process(&busy));
    let asked = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
    assert_eq!(refusal(asked), Refusal::GpuBusy);

    let (machine, lost) = (world.machine.clone(), gpu.clone());
    world.machine.stop_process(&gpu);
    world.markets[0].after_next_block(move |_| machine.lose_gpu(&lost));
    let asked = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
    assert_eq!(refusal(asked), Refusal::UnknownGpu);

    assert!(world.markets[0].blocked().is_empty());
    assert!(world.disk.book().holds.is_empty());
}

#[test]
fn a_gpu_that_is_running_something_is_not_granted() {
    let world = World::new(1, &[Scope::Gpu]);
    world.machine.start_process(&world.gpu(0));
    let coordinator = world.start();
    let asked = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
    assert_eq!(refusal(asked), Refusal::GpuBusy);
    let calls = world.markets[0].calls();
    assert!(
        !calls.iter().any(|call| matches!(call, Call::Block(_))),
        "{calls:?}"
    );
}

#[test]
fn a_hold_is_all_of_its_gpus_or_none() {
    let world = World::new(3, &[Scope::Gpu]);
    let coordinator = world.start();
    let first = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
    assert!(first.is_ok());
    let overlapping = coordinator.create_hold(&second(), &world.request("b", &[0, 1]));
    assert_eq!(refusal(overlapping), Refusal::GpuHeld);
    let own = coordinator.create_hold(&cdaq(), &world.request("c", &[0, 2]));
    assert_eq!(refusal(own), Refusal::GpuHeld);
    assert!(see(&coordinator, &second(), 1).available);
    let mut nothing = world.request("d", &[]);
    assert_eq!(
        refusal(coordinator.create_hold(&cdaq(), &nothing)),
        Refusal::UnknownGpu
    );
    nothing.gpus = World::new(9, &[]).gpus(&[1, 8]);
    assert_eq!(
        refusal(coordinator.create_hold(&cdaq(), &nothing)),
        Refusal::UnknownGpu
    );
}

// What is on disk, and when.

#[test]
fn everything_is_written_down_before_it_is_done() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    let saves = Arc::new(Mutex::new(Vec::new()));
    let (log, market) = (saves.clone(), world.markets[0].clone());
    world.disk.on_save(move |book: &Book| {
        let phase = book.holds.first().map(|hold| hold.phase);
        log.lock()
            .unwrap()
            .push((phase, !market.blocked().is_empty()));
        Ok(())
    });
    let hold = coordinator
        .create_hold(&cdaq(), &world.request("a", &[0]))
        .expect("a hold");
    assert_eq!(
        *saves.lock().unwrap(),
        [(Some(Phase::Pending), false), (Some(Phase::Granted), true)],
        "pending before the block, granted before the answer"
    );
    saves.lock().unwrap().clear();
    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("a release");
    assert_eq!(
        saves.lock().unwrap()[0],
        (None, true),
        "released before the block is removed"
    );
}

#[test]
fn a_full_disk_changes_nothing() {
    let world = World::new(2, &[Scope::Gpu]);
    let coordinator = world.start();
    let hold = coordinator
        .create_hold(&cdaq(), &world.request("a", &[0]))
        .expect("a hold");
    world.disk.set_full(true);

    let asked = coordinator.create_hold(&second(), &world.request("b", &[1]));
    assert_eq!(refusal(asked), Refusal::StorageFailed);
    assert_eq!(world.markets[0].blocked(), world.gpus(&[0]));
    let released = coordinator.release_hold(&cdaq(), &hold.id, None);
    assert_eq!(refusal(released), Refusal::StorageFailed);
    assert_eq!(world.markets[0].blocked(), world.gpus(&[0]));
    assert_eq!(see(&coordinator, &cdaq(), 0).holds.len(), 1);
    assert!(matches!(
        world.alerts.take()[..],
        [Alert::StorageFailed(_), ..]
    ));

    world.disk.set_full(false);
    assert!(coordinator.release_hold(&cdaq(), &hold.id, None).is_ok());
    assert!(world.markets[0].blocked().is_empty());
}

#[test]
fn a_grant_that_cannot_be_written_down_is_not_given() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    world.disk.on_save(|book: &Book| {
        if book.holds.iter().any(|hold| hold.phase == Phase::Granted) {
            return Err(std::io::ErrorKind::StorageFull.into());
        }
        Ok(())
    });
    let asked = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
    assert_eq!(refusal(asked), Refusal::StorageFailed);
    assert!(world.markets[0].blocked().is_empty());
    assert!(world.disk.book().holds.is_empty());
}

// Starting again.

#[test]
fn a_restart_rebuilds_the_holds_and_their_blocks() {
    let world = World::new(2, &[Scope::Gpu]);
    let hold = world
        .start()
        .create_hold(&cdaq(), &world.request("a", &[0]))
        .expect("a hold");
    world.markets[0].lose_blocks();

    let coordinator = world.start();
    assert_eq!(world.markets[0].blocked(), world.gpus(&[0]));
    let asked = coordinator.create_hold(&second(), &world.request("b", &[0]));
    assert_eq!(refusal(asked), Refusal::GpuHeld);
    let again = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
    assert_eq!(again, Ok(hold), "the same hold, with the same date");
}

#[test]
fn a_crash_in_the_middle_of_a_grant_leaves_nothing_held_or_blocked() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    let middle = Arc::new(Mutex::new(None));
    let (disk, found) = (world.disk.clone(), middle.clone());
    world.markets[0].after_next_block(move |market| {
        *found.lock().unwrap() = Some((disk.book(), market.blocked()));
    });
    coordinator
        .create_hold(&cdaq(), &world.request("a", &[0]))
        .expect("a hold");
    drop(coordinator);

    // The next run finds the block made and the hold only pending.
    let (book, blocked) = middle.lock().unwrap().take().expect("a block was made");
    assert_eq!(book.holds[0].phase, Phase::Pending);
    assert_eq!(blocked, world.gpus(&[0]));
    let next = World::new(1, &[Scope::Gpu]);
    hostmux::coordinator::book::Storage::save(&world::SharedDisk(next.disk.clone()), &book)
        .expect("a save");
    let next = World {
        markets: world.markets.clone(),
        ..next
    };
    let coordinator = next.start();
    assert!(next.markets[0].blocked().is_empty());
    assert!(next.disk.book().holds.is_empty());
    assert!(see(&coordinator, &second(), 0).available);
}

#[test]
fn a_restart_while_a_marketplace_is_out_of_reach_keeps_its_renters_gpus_blocked() {
    let world = World::new(1, &[Scope::Gpu, Scope::Gpu]);
    let coordinator = world.start();
    assert!(world.markets[0].rent(&world.gpu(0), Class::OnDemand));
    coordinator.tick();
    assert_eq!(world.markets[1].blocked(), world.gpus(&[0]));
    let since = see(&coordinator, &cdaq(), 0).since;
    drop(coordinator);

    world.clock.advance(Duration::from_secs(600));
    world.markets[0].fault(|faults| faults.observe = unreachable());
    let coordinator = world.start();
    assert_eq!(world.markets[1].blocked(), world.gpus(&[0]));
    let seen = see(&coordinator, &cdaq(), 0);
    assert_eq!(seen.holder, Some(name("watched-1")));
    assert_eq!(seen.since, since);
}

#[test]
fn renters_of_a_marketplace_that_is_no_longer_watched_are_dropped_aloud() {
    let world = World::new(1, &[Scope::Gpu]);
    assert!(world.markets[0].rent(&world.gpu(0), Class::OnDemand));
    drop(world.start());
    let world = World {
        markets: Vec::new(),
        ..world
    };
    world.alerts.take();
    let coordinator = world.start();
    assert_eq!(world.alerts.take(), [Alert::Unwatched(name("watched-1"))]);
    assert!(see(&coordinator, &cdaq(), 0).available);
}

// Marketplaces that fail.

#[test]
fn a_marketplace_that_cannot_be_asked_refuses_every_hold() {
    for (health, observe) in [(denied(), None), (None, unreachable())] {
        let world = World::new(1, &[Scope::Gpu, Scope::Gpu]);
        let coordinator = world.start();
        world.markets[1].fault(|faults| {
            faults.health = health.clone();
            faults.observe = observe.clone();
        });
        let asked = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
        assert_eq!(refusal(asked), Refusal::MarketplaceUnavailable);
        assert!(world.markets[0].blocked().is_empty());
        coordinator.tick();
        assert_eq!(
            world.alerts.take(),
            [Alert::Unhealthy {
                marketplace: name("watched-2"),
                error: health.or(observe).expect("one of them"),
                stops_holds: true,
            }],
            "the host is told once"
        );
        let status = coordinator.view(&cdaq()).status;
        assert!(!status.can_take_holds);
        assert_eq!(status.repair, Some(Repair::Blocks));

        world.markets[1].fault(|faults| *faults = Default::default());
        coordinator.tick();
        assert_eq!(world.alerts.take(), [Alert::Recovered(name("watched-2"))]);
        assert!(coordinator.view(&cdaq()).status.can_take_holds);
        let asked = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
        assert!(asked.is_ok());
    }
}

/// Something is wrong there, and what it reports is true all the same: nobody is
/// given a GPU, and its renters are seen. A key that it does not take is such a
/// thing.
#[test]
fn a_marketplace_with_something_wrong_refuses_holds_and_shows_its_renters() {
    let error = AdapterError::Failed("a block has no container".to_owned());
    type Spoil = fn(&mut Faults, Option<AdapterError>);
    let spoils: [(Spoil, AdapterError); 2] = [
        (|faults, error| faults.wrong = error, error.clone()),
        (
            |faults, error| faults.health = error,
            denied().expect("an error"),
        ),
    ];
    for (spoil, what) in spoils {
        let world = World::new(2, &[Scope::Gpu, Scope::Gpu]);
        let coordinator = world.start();
        let market = &world.markets[1];
        market.fault(|faults| spoil(faults, Some(what.clone())));
        assert!(market.rent(&world.gpu(1), Class::OnDemand));
        coordinator.tick();
        assert_eq!(world.markets[0].blocked(), world.gpus(&[1]), "{what}");
        let holder = |gpu: usize| {
            let gpus = coordinator.view(&Caller::Host).gpus.expect("GPUs");
            gpus[gpu].holder.clone()
        };
        assert_eq!(holder(1), Some(name("watched-2")));
        assert_eq!(
            world.alerts.take(),
            [Alert::Unhealthy {
                marketplace: name("watched-2"),
                error: what,
                stops_holds: true,
            }]
        );
        let asked = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
        assert_eq!(refusal(asked), Refusal::MarketplaceUnavailable);
        assert!(!coordinator.view(&cdaq()).status.can_take_holds);
        assert_eq!(blocks_asked(&world, 1), 0);

        // Their end is seen too.
        market.finish(&world.gpu(1));
        for _ in 0..2 {
            world.clock.advance(TICK);
            coordinator.tick();
        }
        assert_eq!((holder(1), world.markets[0].blocked()), (None, [].into()));

        market.fault(|faults| spoil(faults, None));
        coordinator.tick();
        assert_eq!(world.alerts.take(), [Alert::Recovered(name("watched-2"))]);
        // It goes wrong after the block, and before the look that confirms it.
        let wrong = Some(error.clone());
        market.after_next_block(move |market| market.fault(|faults| faults.wrong = wrong));
        let asked = coordinator.create_hold(&cdaq(), &world.request("b", &[0]));
        assert_eq!(refusal(asked), Refusal::MarketplaceUnavailable);
    }
}

#[test]
fn what_a_marketplace_has_to_say_is_told_once_and_stops_nothing() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    world.markets[0].notice("a file was replaced");
    coordinator.tick();
    coordinator.tick();
    let told = Alert::Notice {
        marketplace: name("watched-1"),
        text: "a file was replaced".to_owned(),
    };
    assert_eq!(world.alerts.take(), [told]);
    let asked = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
    assert!(asked.is_ok());
}

#[test]
fn a_block_that_fails_or_does_nothing_is_undone_everywhere() {
    for lies in [true, false] {
        let world = World::new(1, &[Scope::Gpu, Scope::Gpu]);
        let coordinator = world.start();
        world.markets[1].fault(|faults| {
            faults.block_has_no_effect = lies;
            faults.block = if lies { None } else { denied() };
        });
        let asked = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
        assert_eq!(refusal(asked), Refusal::BlockUnconfirmed);
        assert!(world.markets[0].blocked().is_empty());
        assert!(world.disk.book().holds.is_empty());
        assert!(see(&coordinator, &second(), 0).available);
        assert_eq!(proof(&world), Proof::NotYetProven);
    }
}

#[test]
fn a_marketplace_that_goes_away_between_the_block_and_the_check_refuses_the_hold() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    world.markets[0].after_next_block(|market| {
        market.fault(|faults| {
            faults.observe = unreachable();
            faults.unblock = unreachable();
        });
    });
    let asked = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
    assert_eq!(refusal(asked), Refusal::MarketplaceUnavailable);
    assert_eq!(world.markets[0].blocked(), world.gpus(&[0]), "still there");

    world.markets[0].fault(|faults| *faults = Default::default());
    coordinator.tick();
    assert!(world.markets[0].blocked().is_empty(), "undone at last");
}

#[test]
fn a_release_is_tried_again_until_the_marketplace_answers() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    let hold = coordinator
        .create_hold(&cdaq(), &world.request("a", &[0]))
        .expect("a hold");
    world.markets[0].fault(|faults| faults.unblock = unreachable());
    assert!(coordinator.release_hold(&cdaq(), &hold.id, None).is_ok());
    for _ in 0..3 {
        coordinator.tick();
        assert_eq!(world.markets[0].blocked(), world.gpus(&[0]));
    }
    assert!(!coordinator.view(&cdaq()).status.can_take_holds);
    // A restart does not forget that the block has to go.
    let coordinator = world.start();
    assert_eq!(world.markets[0].blocked(), world.gpus(&[0]));
    world.markets[0].fault(|faults| faults.unblock = None);
    coordinator.tick();
    assert!(world.markets[0].blocked().is_empty());
    let calls = world.markets[0].calls().len();
    coordinator.tick();
    assert_eq!(world.markets[0].calls().len(), calls, "and then left alone");
}

#[test]
fn a_release_keeps_what_another_hold_needs() {
    let world = World::new(3, &[Scope::Gpu]);
    let coordinator = world.start();
    let first = coordinator
        .create_hold(&cdaq(), &world.request("a", &[0]))
        .expect("a hold");
    coordinator
        .create_hold(&second(), &world.request("b", &[1]))
        .expect("a hold");
    let Some(Call::Block(block)) = world.markets[0].calls().pop() else {
        panic!("the last call is the second block");
    };
    assert_eq!(block.gpus, world.gpus(&[0, 1]), "always the whole set");
    assert_eq!(block.disk_gb, 20);
    coordinator
        .release_hold(&cdaq(), &first.id, None)
        .expect("a release");
    assert_eq!(world.markets[0].blocked(), world.gpus(&[1]));
}

#[test]
fn a_block_that_was_lost_is_made_again() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    coordinator
        .create_hold(&cdaq(), &world.request("a", &[0]))
        .expect("a hold");
    world.markets[0].lose_blocks();
    coordinator.tick();
    assert_eq!(world.markets[0].blocked(), world.gpus(&[0]));
}

#[test]
fn a_machine_that_cannot_be_read_grants_nothing() {
    let world = World::new(1, &[Scope::Gpu]);
    world.machine.set_broken(true);
    let coordinator = world.start();
    let asked = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
    assert_eq!(refusal(asked), Refusal::MachineUnreadable);
    let view = coordinator.view(&cdaq());
    assert_eq!(view.gpus, None);
    assert_eq!(view.status.repair, Some(Repair::Machine));
    assert!(matches!(
        world.alerts.take()[..],
        [Alert::MachineUnreadable(_)]
    ));
    world.machine.set_broken(false);
    coordinator.tick();
    assert_eq!(world.alerts.take(), [Alert::MachineRecovered]);
    assert!(see(&coordinator, &cdaq(), 0).available);
}

// Watched marketplaces, and two at once.

#[test]
fn a_rental_blocks_the_gpu_on_every_other_marketplace_until_it_ends() {
    let world = World::new(2, &[Scope::Gpu, Scope::Gpu, Scope::Gpu]);
    let coordinator = world.start();
    assert!(world.markets[0].rent(&world.gpu(1), Class::OnDemand));
    coordinator.tick();
    assert!(world.markets[0].blocked().is_empty());
    assert_eq!(world.markets[1].blocked(), world.gpus(&[1]));
    assert_eq!(world.markets[2].blocked(), world.gpus(&[1]));
    world.markets[0].finish(&world.gpu(1));
    coordinator.tick();
    assert_eq!(
        world.markets[1].blocked(),
        world.gpus(&[1]),
        "one answer without the renter may be wrong"
    );
    assert!(see(&coordinator, &cdaq(), 1).available);
    tick_later(&world, &coordinator);
    assert!(world.markets[1].blocked().is_empty());
    assert!(world.markets[2].blocked().is_empty());
}

#[test]
fn a_rental_seen_while_refusing_a_hold_is_blocked_elsewhere_at_once() {
    let world = World::new(1, &[Scope::Gpu, Scope::Gpu]);
    let coordinator = world.start();
    assert!(world.markets[0].rent(&world.gpu(0), Class::OnDemand));
    let asked = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
    assert_eq!(refusal(asked), Refusal::GpuHeld);
    assert_eq!(world.markets[1].blocked(), world.gpus(&[0]));
}

#[test]
fn two_rentals_on_one_gpu_are_found_and_the_host_is_told_once() {
    let world = World::new(1, &[Scope::Gpu, Scope::Gpu]);
    let coordinator = world.start();
    assert!(world.markets[0].rent(&world.gpu(0), Class::OnDemand));
    assert!(world.markets[1].rent(&world.gpu(0), Class::OnDemand));
    coordinator.tick();
    coordinator.tick();
    let alert = Alert::DoubleBooking {
        gpu: world.gpu(0),
        marketplaces: [name("watched-1"), name("watched-2")],
    };
    assert_eq!(world.alerts.take(), [alert]);
    // One finishes, and the GPU is blocked there for the other's sake.
    world.markets[1].finish(&world.gpu(0));
    coordinator.tick();
    assert_eq!(world.markets[1].blocked(), world.gpus(&[0]));
}

#[test]
fn a_marketplace_blocked_as_a_whole_is_blocked_while_any_gpu_is_held() {
    let world = World::new(3, &[Scope::Machine, Scope::Gpu]);
    let coordinator = world.start();
    let whole = world.gpus(&[0, 1, 2]);
    let hold = coordinator
        .create_hold(&cdaq(), &world.request("a", &[0]))
        .expect("a hold");
    assert_eq!(world.markets[0].blocked(), whole);
    assert_eq!(world.markets[1].blocked(), world.gpus(&[0]));

    assert!(world.markets[1].rent(&world.gpu(2), Class::OnDemand));
    coordinator.tick();
    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("a release");
    assert_eq!(world.markets[0].blocked(), whole, "the rental needs it");
    world.markets[1].finish(&world.gpu(2));
    coordinator.tick();
    tick_later(&world, &coordinator);
    assert!(world.markets[0].blocked().is_empty());
}

#[test]
fn a_renter_on_a_held_gpu_is_told_to_its_holder_and_the_host() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    coordinator
        .create_hold(&cdaq(), &world.request("a", &[0]))
        .expect("a hold");
    let market = &world.markets[0];
    assert_eq!(market.blocked(), world.gpus(&[0]), "before");
    world.clock.advance(Duration::from_secs(60));
    market.rent_through_a_block(&world.gpu(0), Class::OnDemand);
    coordinator.tick();
    assert_eq!(market.blocked(), world.gpus(&[0]), "during");
    let seen = see(&coordinator, &cdaq(), 0);
    let at = seen.holds[0].conflict_since.expect("a conflict");
    assert_eq!(at.to_string(), "2026-01-01T00:01:00Z");
    assert_eq!(seen.holder, Some(name("cdaq")), "it still holds the GPU");
    assert!(see(&coordinator, &second(), 0).holds.is_empty());
    let alert = Alert::DoubleBooking {
        gpu: world.gpu(0),
        marketplaces: [name("cdaq"), name("watched-1")],
    };
    assert_eq!(world.alerts.take(), [alert]);

    // The moment it was first seen outlasts a restart and the renter.
    world.clock.advance(Duration::from_secs(60));
    market.finish(&world.gpu(0));
    let next = market.rent(&world.gpu(0), Class::OnDemand);
    assert!(!next, "the next renter must not get in behind the first");
    coordinator.tick();
    assert_eq!(market.blocked(), world.gpus(&[0]), "after");
    let coordinator = world.start();
    let seen = see(&coordinator, &cdaq(), 0);
    assert_eq!(seen.holds[0].conflict_since, Some(at));
}

#[test]
fn a_held_gpu_that_goes_away_stays_visible_to_its_holder() {
    let world = World::new(2, &[Scope::Gpu]);
    let coordinator = world.start();
    let hold = coordinator
        .create_hold(&cdaq(), &world.request("a", &[0]))
        .expect("a hold");
    world.machine.lose_gpu(&world.gpu(0));
    coordinator.tick();
    coordinator.tick();
    assert!(matches!(world.alerts.take()[..], [Alert::GpuGone { .. }]));
    let gone = see(&coordinator, &cdaq(), 1);
    assert_eq!((gone.index, gone.available), (None, false));
    assert_eq!(gone.holds[0].id, hold.id);
    assert!(coordinator.release_hold(&cdaq(), &hold.id, None).is_ok());
}

// Asking twice, and asking for what is not yours.

#[test]
fn asking_again_gives_the_same_hold_and_other_terms_are_refused() {
    let world = World::new(2, &[Scope::Gpu]);
    let coordinator = world.start();
    let request = world.request("a", &[0]);
    let hold = coordinator.create_hold(&cdaq(), &request).expect("a hold");
    assert_eq!(coordinator.create_hold(&cdaq(), &request), Ok(hold));
    for other in [
        world.request("a", &[1]),
        HoldRequest {
            disk_gb: 11,
            ..request.clone()
        },
        HoldRequest {
            class: Class::Interruptible,
            ..request.clone()
        },
    ] {
        let asked = coordinator.create_hold(&cdaq(), &other);
        assert_eq!(refusal(asked), Refusal::ReferenceInUse);
    }
    // Another caller's references are its own.
    let other = coordinator.create_hold(&second(), &world.request("a", &[1]));
    assert_eq!(other.expect("a hold").id, "second-1");
}

#[test]
fn only_the_holder_and_the_host_can_release_a_hold() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    let hold = coordinator
        .create_hold(&cdaq(), &world.request("a", &[0]))
        .expect("a hold");
    let taken = coordinator.release_hold(&second(), &hold.id, None);
    let absent = coordinator.release_hold(&second(), "cdaq-99", None);
    assert_eq!(refusal(taken), Refusal::UnknownHold);
    assert_eq!(refusal(absent), Refusal::UnknownHold, "it cannot tell");
    let outcome = Some(Outcome::Passed);
    let odd = coordinator.release_hold(&cdaq(), &hold.id, outcome);
    assert_eq!(refusal(odd), Refusal::NotARehearsal);
    assert!(
        coordinator
            .release_hold(&Caller::Host, &hold.id, None)
            .is_ok()
    );
}

#[test]
fn only_the_host_reserves_and_rehearses() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    let standing = HoldRequest {
        kind: Kind::Standing,
        ..world.request("a", &[0])
    };
    let named = HoldRequest {
        marketplace: Some(name("cdaq")),
        ..world.request("a", &[0])
    };
    let unknown = HoldRequest {
        marketplace: Some(name("elsewhere")),
        ..standing.clone()
    };
    for (caller, request) in [
        (cdaq(), &standing),
        (cdaq(), &named),
        (cdaq(), &world.rehearsal("a", 0)),
        (Caller::Host, &world.request("a", &[0])),
        (Caller::Host, &named),
        (Caller::Host, &standing),
        (Caller::Host, &unknown),
    ] {
        let asked = coordinator.create_hold(&caller, request);
        assert_eq!(refusal(asked), Refusal::Forbidden, "{caller:?} {request:?}");
    }
}

#[test]
fn a_standing_hold_keeps_a_gpu_for_one_marketplace() {
    let world = World::new(2, &[Scope::Gpu]);
    let coordinator = world.start();
    let standing = HoldRequest {
        kind: Kind::Standing,
        marketplace: Some(name("cdaq")),
        ..world.request("split", &[0])
    };
    let kept = coordinator
        .create_hold(&Caller::Host, &standing)
        .expect("a standing hold");
    assert_eq!(world.markets[0].blocked(), world.gpus(&[0]));
    assert!(see(&coordinator, &cdaq(), 0).available);
    assert!(!see(&coordinator, &second(), 0).available);
    let asked = coordinator.create_hold(&second(), &world.request("b", &[0]));
    assert_eq!(refusal(asked), Refusal::GpuHeld);

    // Its marketplace uses it for one renter at a time.
    let lease = coordinator
        .create_hold(&cdaq(), &world.request("lease", &[0]))
        .expect("a hold inside the standing one");
    let asked = coordinator.create_hold(&cdaq(), &world.request("lease-2", &[0]));
    assert_eq!(refusal(asked), Refusal::GpuHeld);
    coordinator
        .release_hold(&cdaq(), &lease.id, None)
        .expect("a release");
    assert_eq!(world.markets[0].blocked(), world.gpus(&[0]), "still kept");
    assert_eq!(
        proof(&world),
        Proof::NotYetProven,
        "no block was made for the lease, so none was proven"
    );

    let released = coordinator.release_hold(&cdaq(), &kept.id, None);
    assert_eq!(refusal(released), Refusal::Forbidden);
    let coordinator = world.start();
    assert_eq!(world.markets[0].blocked(), world.gpus(&[0]));
    assert!(
        coordinator
            .release_hold(&Caller::Host, &kept.id, None)
            .is_ok()
    );
    assert!(world.markets[0].blocked().is_empty());
}

fn kept(world: &World, reference: &str, of: &str, gpus: &[usize]) -> HoldRequest {
    HoldRequest {
        kind: Kind::Standing,
        marketplace: Some(name(of)),
        disk_gb: 0,
        ..world.request(reference, gpus)
    }
}

/// A fixed split begins with whoever is there: the GPU that a marketplace's own renter has can
/// be kept for it, and stays kept when they go.
#[test]
fn a_gpu_can_be_kept_for_the_marketplace_whose_renter_has_it() {
    let world = World::new(2, &[Scope::Gpu, Scope::Gpu]);
    let coordinator = world.start();
    let lease = coordinator.create_hold(&cdaq(), &world.request("lease", &[0]));
    let lease = lease.expect("a hold").id;
    assert!(world.markets[0].rent(&world.gpu(1), Class::OnDemand));
    // Something of theirs runs there, which is why it is in use.
    for at in [0, 1] {
        world.machine.start_process(&world.gpu(at));
    }
    for (reference, of, at) in [("a", "cdaq", 0), ("b", "watched-1", 1)] {
        let asked = coordinator.create_hold(&Caller::Host, &kept(&world, reference, of, &[at]));
        assert_eq!(asked.expect("a standing hold").kind, Kind::Standing, "{of}");
    }
    assert_eq!(world.markets[0].blocked(), world.gpus(&[0]));
    assert_eq!(world.markets[1].blocked(), world.gpus(&[0, 1]));
    assert_eq!(
        see(&coordinator, &Caller::Host, 0).holder,
        Some(name("cdaq"))
    );

    // They go, and nobody else gets either GPU, also after a restart.
    for at in [0, 1] {
        world.machine.stop_process(&world.gpu(at));
    }
    assert!(coordinator.release_hold(&cdaq(), &lease, None).is_ok());
    world.markets[0].finish(&world.gpu(1));
    tick_later(&world, &coordinator);
    tick_later(&world, &coordinator);
    let coordinator = world.start();
    tick_later(&world, &coordinator);
    assert_eq!(world.markets[0].blocked(), world.gpus(&[0]));
    assert_eq!(world.markets[1].blocked(), world.gpus(&[0, 1]));
    for at in [0, 1] {
        let asked = coordinator.create_hold(&second(), &world.request("other", &[at]));
        assert_eq!(refusal(asked), Refusal::GpuHeld);
    }
    assert!(world.alerts.take().is_empty());
}

/// Nothing else that is on a GPU lets it be kept.
#[test]
fn a_gpu_that_anybody_else_has_is_not_kept() {
    let world = World::new(4, &[Scope::Gpu]);
    let coordinator = world.start();
    let host = Caller::Host;
    let first = coordinator.create_hold(&cdaq(), &world.request("lease", &[0]));
    assert!(first.is_ok());
    assert!(world.markets[0].rent(&world.gpu(1), Class::Interruptible));
    world.machine.start_process(&world.gpu(2));
    let ours = coordinator.create_hold(&host, &kept(&world, "ours", "second", &[3]));
    assert!(ours.is_ok());
    for (of, at, why) in [
        ("second", 0, Refusal::GpuHeld),
        ("watched-1", 0, Refusal::GpuHeld),
        ("cdaq", 1, Refusal::GpuHeld),
        // Nobody knows whose it is.
        ("cdaq", 2, Refusal::GpuBusy),
        ("cdaq", 3, Refusal::GpuHeld),
        ("second", 3, Refusal::GpuHeld),
    ] {
        let asked = coordinator.create_hold(&host, &kept(&world, "next", of, &[at]));
        assert_eq!(refusal(asked), why, "{of} {at}");
    }
    // One of its GPUs is enough.
    let asked = coordinator.create_hold(&host, &kept(&world, "next", "cdaq", &[0, 1]));
    assert_eq!(refusal(asked), Refusal::GpuHeld);
    // A rehearsal is nobody's renter.
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    assert!(
        coordinator
            .create_hold(&host, &world.rehearsal("r", 0))
            .is_ok()
    );
    let asked = coordinator.create_hold(&host, &kept(&world, "next", "cdaq", &[0]));
    assert_eq!(refusal(asked), Refusal::GpuHeld);
}

/// While its blocks are made, another marketplace can still rent the GPU out. It has to be
/// seen on a GPU that the holder's own renter has, too.
#[test]
fn a_renter_who_comes_while_a_gpu_is_being_kept_is_seen() {
    let world = World::new(1, &[Scope::Gpu, Scope::Gpu]);
    let coordinator = world.start();
    assert!(world.markets[0].rent(&world.gpu(0), Class::OnDemand));
    let gpu = world.gpu(0);
    world.markets[1].before_next_block(move |market| {
        assert!(market.rent(&gpu, Class::OnDemand));
    });
    let asked = coordinator.create_hold(&Caller::Host, &kept(&world, "a", "watched-1", &[0]));
    assert_eq!(refusal(asked), Refusal::GpuHeld);
    assert!(world.disk.book().holds.is_empty());
    let alerts = world.alerts.take();
    assert!(
        matches!(alerts[..], [Alert::DoubleBooking { .. }]),
        "{alerts:?}"
    );
}

/// It is on the disk before a block is asked for, and granted there before anyone hears of it.
#[test]
fn a_gpu_with_its_own_renter_is_kept_in_writing_first() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    let lease = coordinator.create_hold(&cdaq(), &world.request("lease", &[0]));
    assert!(lease.is_ok());
    let request = kept(&world, "a", "cdaq", &[0]);
    world.disk.set_full(true);
    let asked = coordinator.create_hold(&Caller::Host, &request);
    assert_eq!(refusal(asked), Refusal::StorageFailed);
    assert_eq!(world.disk.book().holds.len(), 1);
    world.disk.set_full(false);
    let phases = Arc::<Mutex<Vec<Phase>>>::default();
    let heard = phases.clone();
    world.disk.on_save(move |book| {
        let kept = book.holds.iter().find(|hold| hold.kind == Kind::Standing);
        heard.lock().unwrap().extend(kept.map(|hold| hold.phase));
        Ok(())
    });
    assert!(coordinator.create_hold(&Caller::Host, &request).is_ok());
    assert_eq!(*phases.lock().unwrap(), [Phase::Pending, Phase::Granted]);
}

/// A renter whom another marketplace put on a kept GPU is alone there. The host is told, once,
/// and not of a double booking.
#[test]
fn a_renter_on_a_kept_gpu_is_no_double_booking() {
    let world = World::new(1, &[Scope::Gpu, Scope::Gpu]);
    let coordinator = world.start();
    let request = kept(&world, "a", "watched-1", &[0]);
    assert!(coordinator.create_hold(&Caller::Host, &request).is_ok());
    world.markets[1].rent_through_a_block(&world.gpu(0), Class::OnDemand);
    tick_later(&world, &coordinator);
    tick_later(&world, &coordinator);
    let told = Alert::Notice {
        marketplace: name("watched-2"),
        text: format!(
            "it has a renter on {}, which is kept for watched-1. watched-1 gets that GPU once they \
             have gone",
            world.gpu(0)
        ),
    };
    assert_eq!(world.alerts.take(), [told]);
    assert_eq!(coordinator.report().double_bookings, []);
    let holds = see(&coordinator, &Caller::Host, 0).holds;
    assert!(holds[0].conflict_since.is_some());
    // Now there are two.
    world.markets[0].rent_through_a_block(&world.gpu(0), Class::OnDemand);
    tick_later(&world, &coordinator);
    let alerts = world.alerts.take();
    assert!(
        matches!(alerts[..], [Alert::DoubleBooking { .. }]),
        "{alerts:?}"
    );
    assert_eq!(coordinator.report().double_bookings.len(), 1);
}

// Renters of a part, of whom their marketplace does not say which GPUs they have.

#[test]
fn while_nobody_says_which_gpu_is_rented_nobody_is_given_one() {
    let world = World::new(3, &[Scope::Machine, Scope::Gpu]);
    let all = world.gpus(&[0, 1, 2]);
    world.markets[0].keep_quiet(&all);
    let coordinator = world.start();
    assert!(world.markets[0].rent(&world.gpu(0), Class::OnDemand));
    for index in 0..3 {
        let asked = coordinator.create_hold(&cdaq(), &world.request("a", &[index]));
        assert_eq!(refusal(asked), Refusal::GpuHeld);
    }
    assert_eq!(world.markets[1].blocked(), all);
    // After a restart nobody has to be asked to know it.
    world.markets[0].fault(|faults| faults.observe = unreachable());
    let coordinator = world.start();
    assert_eq!(world.markets[1].blocked(), all);
    world.markets[0].fault(|faults| faults.observe = None);
    // Whoever surely has one is the one who is shown.
    world.markets[1].rent_through_a_block(&world.gpu(2), Class::OnDemand);
    tick_later(&world, &coordinator);
    let holder = |index| see(&coordinator, &Caller::Host, index).holder;
    assert_eq!(holder(1), Some(name("watched-1")));
    assert_eq!(holder(2), Some(name("watched-2")));

    world.markets[1].finish(&world.gpu(2));
    world.markets[0].finish(&world.gpu(0));
    coordinator.tick();
    tick_later(&world, &coordinator);
    assert!(world.markets[1].blocked().is_empty());
    let asked = coordinator.create_hold(&cdaq(), &world.request("b", &[1]));
    assert!(asked.is_ok(), "{asked:?}");
}

/// Nobody is asked to leave a GPU that they may not have.
#[cfg(feature = "priority")]
#[test]
fn a_renter_who_could_be_anywhere_is_not_made_to_leave() {
    let mut world = World::new(2, &[Scope::Machine]);
    world.priority = hostmux::coordinator::Priority::OnDemandFirst;
    let market = &world.markets[0];
    market.keep_quiet(&world.gpus(&[0, 1]));
    let coordinator = world.start();
    assert!(market.rent(&world.gpu(0), Class::Interruptible));
    let asked = coordinator.create_hold(
        &cdaq(),
        &HoldRequest {
            wait: Duration::from_secs(8),
            ..world.request("a", &[0, 1])
        },
    );
    assert_eq!(refusal(asked), Refusal::GpuHeld);
    assert_eq!(blocks_asked(&world, 0), 0);
    assert!(market.rentals().contains_key(&world.gpu(0)));
    // Nor is one waited for who was asked while it was known that the GPU is theirs.
    market.name(&world.gpu(0), true);
    tick_later(&world, &coordinator);
    let gpu = world.gpu(0);
    market.after_next_block(move |market| market.name(&gpu, false));
    let asked = coordinator.create_hold(
        &cdaq(),
        &HoldRequest {
            wait: Duration::from_secs(60),
            ..world.request("b", &[0])
        },
    );
    assert_eq!(refusal(asked), Refusal::GpuHeld);
    let asked_before = blocks_asked(&world, 0);
    assert!(asked_before > 0);
    // And one look that does not say so is enough to ask nobody.
    market.name(&world.gpu(0), true);
    tick_later(&world, &coordinator);
    market.name(&world.gpu(0), false);
    let asked = coordinator.create_hold(
        &cdaq(),
        &HoldRequest {
            wait: Duration::from_secs(8),
            ..world.request("c", &[0])
        },
    );
    assert_eq!(refusal(asked), Refusal::GpuHeld);
    assert_eq!(blocks_asked(&world, 0), asked_before);
}

/// The host is told of a double booking only if it is one, and else that nobody can say.
#[test]
fn a_renter_of_a_part_is_a_double_booking_only_if_it_must_be_one() {
    let world = World::new(4, &[Scope::Machine]);
    let market = &world.markets[0];
    market.keep_quiet(&world.gpus(&[0, 1, 2, 3]));
    let mut coordinator = world.start();
    let hold = coordinator
        .create_hold(&cdaq(), &world.request("a", &[2, 3]))
        .expect("a hold");
    let is_met = |coordinator: &Coordinator| {
        let holds = see(coordinator, &cdaq(), 2).holds;
        holds[0].conflict_since.is_some()
    };
    for slot in [0, 1] {
        market.rent_through_a_block(&world.gpu(slot), Class::OnDemand);
        for _ in 0..2 {
            tick_later(&world, &coordinator);
        }
        let alerts = world.alerts.take();
        let is_doubt = |alert: &Alert| matches!(alert, Alert::Notice { text, .. } if text.contains("cannot tell whether"));
        assert!(alerts.iter().all(is_doubt), "{alerts:?}");
        // Once for each GPU of the hold, and again after a restart.
        assert_eq!(alerts.len(), 2, "{alerts:?}");
        assert!(!is_met(&coordinator));
        let report = coordinator.report();
        assert_eq!(report.double_bookings, []);
        assert_eq!(report.too_many_rented, []);
        if slot == 0 {
            // What is on the disk says nothing until the marketplace has answered.
            market.fault(|faults| faults.observe = unreachable());
            coordinator = world.start();
            coordinator.tick();
            assert!(!is_met(&coordinator));
            assert!(!world.alerts.take().iter().any(is_doubt));
            market.fault(|faults| faults.observe = None);
            market.finish(&world.gpu(0));
            coordinator.tick();
            tick_later(&world, &coordinator);
            world.alerts.take();
            market.rent_through_a_block(&world.gpu(0), Class::OnDemand);
        }
    }
    // Three do not fit beside two.
    market.rent_through_a_block(&world.gpu(2), Class::OnDemand);
    for _ in 0..2 {
        tick_later(&world, &coordinator);
    }
    let told = Alert::TooManyRented {
        marketplace: name("watched-1"),
        gpus: vec![world.gpu(2), world.gpu(3)],
    };
    assert_eq!(world.alerts.take(), [told]);
    assert!(is_met(&coordinator));
    let report = coordinator.report();
    assert_eq!(report.double_bookings, []);
    let many = json!([{ "marketplace": "watched-1", "gpus": world.gpus(&[2, 3]) }]);
    assert_eq!(json!(report.too_many_rented), many);
    // One look that counts fewer takes nothing back.
    for _ in 0..3 {
        market.finish(&world.gpu(2));
        tick_later(&world, &coordinator);
        assert_eq!(json!(coordinator.report().too_many_rented), many);
        market.rent_through_a_block(&world.gpu(2), Class::OnDemand);
        tick_later(&world, &coordinator);
    }
    assert_eq!(world.alerts.take(), []);
    // Once it stays at fewer, it is over, although somebody still rents a part.
    market.finish(&world.gpu(2));
    for _ in 0..2 {
        tick_later(&world, &coordinator);
    }
    assert_eq!(coordinator.report().too_many_rented, []);
    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("released");
}

/// Two marketplaces that both do not say which. What each counts fits, and the sum does not.
#[test]
fn two_who_do_not_say_which_are_counted_together() {
    let world = World::new(3, &[Scope::Machine, Scope::Machine, Scope::Gpu]);
    let all = world.gpus(&[0, 1, 2]);
    world.markets[0].keep_quiet(&all);
    world.markets[1].keep_quiet(&all);
    let mut coordinator = world.start();
    let rent = |market: usize, slot| {
        world.markets[market].rent_through_a_block(&world.gpu(slot), Class::OnDemand);
    };
    let nobody_is_given_one = |coordinator: &Coordinator| {
        for slot in 0..3 {
            let asked = coordinator.create_hold(&cdaq(), &world.request("x", &[slot]));
            assert_eq!(refusal(asked), Refusal::GpuHeld);
        }
        assert_eq!(world.markets[2].blocked(), all);
    };
    rent(0, 0);
    rent(1, 1);
    rent(1, 2);
    for _ in 0..2 {
        tick_later(&world, &coordinator);
    }
    // Three fit on three.
    assert_eq!(coordinator.report().too_many_rented, []);
    assert_eq!(world.alerts.take(), []);
    nobody_is_given_one(&coordinator);

    rent(0, 1);
    for _ in 0..3 {
        tick_later(&world, &coordinator);
    }
    let told = Alert::TooManyRented {
        marketplace: name("watched-2"),
        gpus: all.iter().cloned().collect(),
    };
    assert_eq!(world.alerts.take(), std::slice::from_ref(&told));
    let many = json!([{ "marketplace": "watched-2", "gpus": all }]);
    assert_eq!(json!(coordinator.report().too_many_rented), many);
    nobody_is_given_one(&coordinator);
    // One look that counts fewer takes nothing back.
    world.markets[0].finish(&world.gpu(1));
    tick_later(&world, &coordinator);
    assert_eq!(json!(coordinator.report().too_many_rented), many);
    tick_later(&world, &coordinator);
    assert_eq!(coordinator.report().too_many_rented, []);
    assert_eq!(world.alerts.take(), []);
    nobody_is_given_one(&coordinator);

    // A third one who does say leaves them one less.
    world.markets[2].rent_through_a_block(&world.gpu(0), Class::OnDemand);
    tick_later(&world, &coordinator);
    assert!(world.alerts.take().contains(&told));
    // After a restart it is told once both have answered.
    world.markets[0].fault(|faults| faults.observe = unreachable());
    coordinator = world.start();
    coordinator.tick();
    assert!(!world.alerts.take().contains(&told));
    world.markets[0].fault(|faults| faults.observe = None);
    tick_later(&world, &coordinator);
    assert!(world.alerts.take().contains(&told));
}

/// Only what the last answers show is told. What an earlier one showed is kept for one look, and
/// together with a new renter it can come to more than there ever was.
#[test]
fn a_renter_who_left_as_another_came_is_not_one_too_many() {
    type Move<'a> = (&'a [usize], &'a [(usize, usize)], &'a [usize]);
    let moves: [Move; 2] = [
        // One of two leaves the first, and the second gets another one.
        (&[1], &[(1, 1)], &[]),
        // All leave the first. The second has too many beside the third, and the first no part.
        (&[0, 1], &[(1, 1), (2, 0), (2, 1)], &[0, 1]),
    ];
    for (gone, come, beside) in moves {
        let world = World::new(3, &[Scope::Machine, Scope::Machine, Scope::Gpu]);
        let all = world.gpus(&[0, 1, 2]);
        world.markets[0].keep_quiet(&all);
        world.markets[1].keep_quiet(&all);
        let coordinator = world.start();
        let rent = |market: usize, slot| {
            world.markets[market].rent_through_a_block(&world.gpu(slot), Class::OnDemand);
        };
        rent(0, 0);
        rent(0, 1);
        rent(1, 2);
        for _ in 0..2 {
            tick_later(&world, &coordinator);
        }
        assert_eq!(world.alerts.take(), []);

        for slot in gone {
            world.markets[0].finish(&world.gpu(*slot));
        }
        for (market, slot) in come {
            rent(*market, *slot);
        }
        tick_later(&world, &coordinator);
        let mut told = world.alerts.take();
        told.retain(|alert| matches!(alert, Alert::TooManyRented { .. }));
        let alone = (!beside.is_empty()).then(|| Alert::TooManyRented {
            marketplace: name("watched-2"),
            gpus: world.gpus(beside).into_iter().collect(),
        });
        assert_eq!(told, Vec::from_iter(alone));
    }
}

/// A marketplace that says at times which GPU a renter has, and at times does not.
#[test]
fn a_double_booking_stays_until_two_looks_did_not_show_it() {
    let world = World::new(3, &[Scope::Machine]);
    let market = &world.markets[0];
    market.keep_quiet(&world.gpus(&[0, 1, 2]));
    let coordinator = world.start();
    coordinator
        .create_hold(&cdaq(), &world.request("a", &[2]))
        .expect("a hold");
    let gpu = world.gpu(2);
    market.rent_through_a_block(&gpu, Class::OnDemand);
    market.name(&gpu, true);
    tick_later(&world, &coordinator);
    let told = world.alerts.take();
    assert!(
        matches!(told[..], [Alert::DoubleBooking { .. }]),
        "{told:?}"
    );
    for _ in 0..3 {
        for is_named in [false, true] {
            market.name(&gpu, is_named);
            tick_later(&world, &coordinator);
            assert_eq!(coordinator.report().double_bookings.len(), 1);
        }
    }
    assert_eq!(world.alerts.take(), []);
    market.name(&gpu, false);
    for _ in 0..2 {
        tick_later(&world, &coordinator);
    }
    assert_eq!(coordinator.report().double_bookings, []);
    let told = world.alerts.take();
    assert!(matches!(told[..], [Alert::Notice { .. }]), "{told:?}");
}

/// Nor is one told of a renter whom the last look no longer showed there.
#[test]
fn a_double_booking_is_told_only_once_both_are_shown() {
    let world = World::new(3, &[Scope::Machine, Scope::Gpu]);
    let (quiet, other) = (&world.markets[0], &world.markets[1]);
    quiet.keep_quiet(&world.gpus(&[0, 1, 2]));
    let coordinator = world.start();
    let gpu = world.gpu(2);
    quiet.name(&gpu, true);
    quiet.rent(&gpu, Class::OnDemand);
    tick_later(&world, &coordinator);
    quiet.name(&gpu, false);
    other.rent_through_a_block(&gpu, Class::OnDemand);
    tick_later(&world, &coordinator);
    assert_eq!(world.alerts.take(), []);
    quiet.name(&gpu, true);
    tick_later(&world, &coordinator);
    let told = world.alerts.take();
    assert!(
        matches!(told[..], [Alert::DoubleBooking { .. }]),
        "{told:?}"
    );
    quiet.name(&gpu, false);
    for _ in 0..2 {
        tick_later(&world, &coordinator);
    }
    assert_eq!(coordinator.report().double_bookings, []);
}

/// Who may just have left does not make too many, and has no GPU that could have gone.
#[test]
fn who_could_be_anywhere_is_told_of_no_gpu_of_theirs() {
    let world = World::new(3, &[Scope::Machine, Scope::Gpu]);
    let (quiet, other) = (&world.markets[0], &world.markets[1]);
    let two = world.gpus(&[0, 1]);
    quiet.keep_quiet(&world.gpus(&[0, 1, 2]));
    let coordinator = world.start();
    for gpu in &two {
        quiet.rent(gpu, Class::OnDemand);
    }
    tick_later(&world, &coordinator);
    for gpu in &two {
        quiet.finish(gpu);
        other.rent_through_a_block(gpu, Class::OnDemand);
    }
    for _ in 0..3 {
        tick_later(&world, &coordinator);
    }
    assert_eq!(world.alerts.take(), []);

    for gpu in &two {
        other.finish(gpu);
    }
    for _ in 0..3 {
        tick_later(&world, &coordinator);
    }
    quiet.rent(&world.gpu(0), Class::OnDemand);
    tick_later(&world, &coordinator);
    let lost = world.gpu(1);
    world.machine.lose_gpu(&lost);
    tick_later(&world, &coordinator);
    let is_gone = |alert: &Alert| matches!(alert, Alert::GpuGone { .. });
    let told = world.alerts.take();
    assert!(!told.iter().any(is_gone), "{told:?}");
    // It is told once it is known, and once only, however often that changes.
    for is_named in [true, false, true] {
        quiet.rent_through_a_block(&lost, Class::OnDemand);
        quiet.name(&lost, is_named);
        for _ in 0..3 {
            tick_later(&world, &coordinator);
        }
    }
    let all = world.alerts.take();
    let told = all.iter().filter(|alert| is_gone(alert));
    assert_eq!(told.count(), 1, "{all:?}");
}

/// A GPU that came back and goes again is told again, also if its renter could be on any GPU
/// meanwhile.
#[test]
fn a_gpu_that_goes_again_is_told_again() {
    let world = World::new(2, &[Scope::Machine, Scope::Gpu]);
    let quiet = &world.markets[0];
    quiet.keep_quiet(&world.gpus(&[0, 1]));
    let coordinator = world.start();
    let lost = world.gpu(0);
    let looks = || {
        for _ in 0..3 {
            tick_later(&world, &coordinator);
        }
    };
    let told = || {
        let alerts = world.alerts.take();
        let is_gone = |alert: &&Alert| matches!(alert, Alert::GpuGone { .. });
        alerts.iter().filter(is_gone).count()
    };
    quiet.rent(&lost, Class::OnDemand);
    quiet.name(&lost, true);
    looks();
    world.machine.lose_gpu(&lost);
    looks();
    assert_eq!(told(), 1);
    quiet.name(&lost, false);
    looks();
    world.machine.return_gpus();
    looks();
    world.machine.lose_gpu(&lost);
    looks();
    assert_eq!(told(), 0, "nobody knows that it is theirs");
    quiet.name(&lost, true);
    looks();
    assert_eq!(told(), 1, "the second time");
}

/// A rehearsal fails by too many renters, and not by a block that was first seen beside one.
#[test]
fn a_rehearsal_fails_by_the_number_of_renters_alone() {
    for is_listed in [true, false] {
        let world = World::new(4, &[Scope::Machine]);
        let market = &world.markets[0];
        market.keep_quiet(&world.gpus(&[0, 1, 2, 3]));
        market.set_off_market(!is_listed);
        let coordinator = world.start();
        let rehearsal = HoldRequest {
            kind: Kind::Rehearsal,
            ..world.request("r", &[2, 3])
        };
        let hold = coordinator.create_hold(&Caller::Host, &rehearsal);
        let id = hold.expect("a rehearsal").id;
        tick_later(&world, &coordinator);
        market.rent_through_a_block(&world.gpu(0), Class::OnDemand);
        market.set_off_market(false);
        for _ in 0..2 {
            tick_later(&world, &coordinator);
        }
        let expected = if is_listed {
            market.rent_through_a_block(&world.gpu(1), Class::OnDemand);
            market.rent_through_a_block(&world.gpu(2), Class::OnDemand);
            Proof::Failed
        } else {
            market.lose_blocks();
            Proof::NotYetProven
        };
        tick_later(&world, &coordinator);
        let released = coordinator.release_hold(&Caller::Host, &id, None);
        released.expect("a release");
        assert_eq!(proof(&world), expected, "{is_listed}");
    }
}

/// Somebody got in past the block, and nobody can say on which GPU.
#[test]
fn a_hold_that_may_have_been_met_proves_nothing() {
    let world = World::new(3, &[Scope::Machine]);
    let market = &world.markets[0];
    market.keep_quiet(&world.gpus(&[0, 1, 2]));
    let coordinator = world.start();
    let hold = coordinator
        .create_hold(&cdaq(), &world.request("a", &[2]))
        .expect("a hold");
    market.rent_through_a_block(&world.gpu(0), Class::OnDemand);
    tick_later(&world, &coordinator);
    market.finish(&world.gpu(0));
    for _ in 0..2 {
        tick_later(&world, &coordinator);
    }
    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("released");
    assert_eq!(proof(&world), Proof::NotYetProven);
}

#[test]
fn a_hold_whose_disk_cannot_be_kept_is_refused_though_its_gpu_is_blocked() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    let standing = HoldRequest {
        kind: Kind::Standing,
        marketplace: Some(name("cdaq")),
        ..world.request("split", &[0])
    };
    coordinator
        .create_hold(&Caller::Host, &standing)
        .expect("a standing hold");
    world.markets[0].fault(|faults| faults.block = denied());
    let asked = coordinator.create_hold(&cdaq(), &world.request("lease", &[0]));
    assert_eq!(refusal(asked), Refusal::BlockUnconfirmed);
    assert_eq!(world.markets[0].blocked(), world.gpus(&[0]), "still kept");
}

// Whether sharing works.

#[test]
fn the_first_hold_granted_and_released_proves_sharing() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    let hold = coordinator
        .create_hold(&cdaq(), &world.request("a", &[0]))
        .expect("a hold while nothing is proven");
    assert_eq!(proof(&world), Proof::NotYetProven, "not by the grant alone");
    world.clock.advance(Duration::from_secs(5));
    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("a release");
    let sharing = world.start().view(&cdaq()).status.sharing;
    assert_eq!(sharing.state, Proof::Proven);
    let since = sharing.since.expect("a date");
    assert_eq!(since.to_string(), "2026-01-01T00:00:05Z");
    assert_eq!(sharing.shown_by, Some(Evidence::Hold));
    assert!(!sharing.is_rehearsed());
}

#[test]
fn a_hold_whose_block_does_not_come_off_proves_nothing() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    let hold = coordinator
        .create_hold(&cdaq(), &world.request("a", &[0]))
        .expect("a hold");
    world.markets[0].fault(|faults| faults.unblock_has_no_effect = true);
    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("a release");
    assert_eq!(proof(&world), Proof::NotYetProven);
    assert_eq!(
        world.alerts.take(),
        [Alert::StillBlocked(name("watched-1"))]
    );
}

#[test]
fn a_failed_rehearsal_refuses_holds_until_one_passes() {
    let world = World::new(2, &[Scope::Gpu]);
    let coordinator = world.start();
    let earlier = coordinator
        .create_hold(&cdaq(), &world.request("earlier", &[1]))
        .expect("a hold");
    let rehearsed = coordinator.create_hold(&Caller::Host, &world.rehearsal("r1", 0));
    let id = rehearsed.expect("a rehearsal").id;
    let released = coordinator.release_hold(&Caller::Host, &id, Some(Outcome::Failed));
    released.expect("a release");
    assert_eq!(proof(&world), Proof::Failed);

    let coordinator = {
        drop(coordinator);
        world.start()
    };
    let asked = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
    assert_eq!(refusal(asked), Refusal::SharingFailed);
    let status = coordinator.view(&cdaq()).status;
    assert_eq!(status.repair, Some(Repair::Rehearsal));
    // A renter who was there before is no rehearsal.
    coordinator
        .release_hold(&cdaq(), &earlier.id, None)
        .expect("a release");
    assert_eq!(proof(&world), Proof::Failed);

    let rehearsal = coordinator
        .create_hold(&Caller::Host, &world.rehearsal("r2", 0))
        .expect("a rehearsal is let through");
    assert_eq!(proof(&world), Proof::Failed, "not until it comes back");
    coordinator
        .release_hold(&Caller::Host, &rehearsal.id, None)
        .expect("a release");
    assert_eq!(proof(&world), Proof::Failed, "nobody says that it passed");
    let rehearsal = coordinator
        .create_hold(&Caller::Host, &world.rehearsal("r3", 0))
        .expect("another one");
    coordinator
        .release_hold(&Caller::Host, &rehearsal.id, Some(Outcome::Passed))
        .expect("a release");
    assert_eq!(proof(&world), Proof::Proven);
    let asked = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
    assert!(asked.is_ok());
}

/// A renter who took the GPU at the moment of the block may be shown only later, and until
/// then it looks like a block that does nothing. So a refusal shows nothing.
#[test]
fn a_rehearsal_whose_block_is_not_made_shows_nothing() {
    for (is_refused, before) in [
        (false, Proof::NotYetProven),
        (true, Proof::NotYetProven),
        (false, Proof::Proven),
        (false, Proof::Failed),
    ] {
        let world = World::new(1, &[Scope::Gpu]);
        let coordinator = world.start();
        let outcome = match before {
            Proof::NotYetProven => None,
            Proof::Proven => Some(Outcome::Passed),
            Proof::Failed => Some(Outcome::Failed),
        };
        let hold = coordinator.create_hold(&Caller::Host, &world.rehearsal("first", 0));
        let id = hold.expect("a rehearsal").id;
        let released = coordinator.release_hold(&Caller::Host, &id, outcome);
        released.expect("a release");
        assert_eq!(proof(&world), before);
        world.markets[0].fault(|faults| match is_refused {
            true => faults.block = unreachable(),
            false => faults.block_has_no_effect = true,
        });
        let asked = coordinator.create_hold(&Caller::Host, &world.rehearsal("r", 0));
        assert_eq!(refusal(asked), Refusal::BlockUnconfirmed);
        assert_eq!(proof(&world), before, "{is_refused}");
        assert_eq!(world.disk.book().holds, []);
    }
}

#[test]
fn a_rehearsal_fails_if_the_block_stays_or_its_caller_says_so() {
    for (fault, outcome, expected) in [
        // A block that came and went need not have done anything.
        ("none", None, Proof::NotYetProven),
        ("stays", None, Proof::Failed),
        ("none", Some(Outcome::Passed), Proof::Proven),
        ("none", Some(Outcome::Failed), Proof::Failed),
        ("stays", Some(Outcome::Passed), Proof::Failed),
        ("unreachable", None, Proof::Failed),
    ] {
        let world = World::new(1, &[Scope::Gpu]);
        let coordinator = world.start();
        let rehearsal = coordinator
            .create_hold(&Caller::Host, &world.rehearsal("r", 0))
            .expect("a rehearsal");
        world.markets[0].fault(|faults| match fault {
            "stays" => faults.unblock_has_no_effect = true,
            "unreachable" => faults.unblock = unreachable(),
            _ => {}
        });
        coordinator
            .release_hold(&Caller::Host, &rehearsal.id, outcome)
            .expect("a release");
        assert_eq!(proof(&world), expected, "{fault} {outcome:?}");
    }
}

/// Whether what left the offers comes back shows only after the release, so what a
/// rehearsal showed can be said then: once, of the last one, by the host.
#[test]
fn what_a_rehearsal_showed_can_be_said_after_its_release() {
    use Outcome::{Failed, Passed};
    let ended = |world: &World, coordinator: &Coordinator, reference: &str| {
        let hold = coordinator.create_hold(&Caller::Host, &world.rehearsal(reference, 0));
        let id = hold.expect("a rehearsal").id;
        let released = coordinator.release_hold(&Caller::Host, &id, None);
        released.expect("a release");
        id
    };
    for (outcome, expected) in [(Passed, Proof::Proven), (Failed, Proof::Failed)] {
        let world = World::new(1, &[Scope::Gpu]);
        let coordinator = world.start();
        let id = ended(&world, &coordinator, "a");
        assert_eq!(proof(&world), Proof::NotYetProven);
        for (caller, outcome) in [(Caller::Host, None), (cdaq(), Some(outcome))] {
            let odd = coordinator.release_hold(&caller, &id, outcome);
            assert_eq!(refusal(odd), Refusal::UnknownHold);
        }
        let said = coordinator.release_hold(&Caller::Host, &id, Some(outcome));
        assert_eq!(said.expect("the hold as it was").id, id);
        assert_eq!(proof(&world), expected);
        let again = coordinator.release_hold(&Caller::Host, &id, Some(Passed));
        assert_eq!(refusal(again), Refusal::UnknownHold);
        assert_eq!(proof(&world), expected);
    }

    // It is not taken of one that is not the last, of one that the coordinator saw fail,
    // after a restart, or of a hold that was no rehearsal.
    let world = World::new(2, &[Scope::Gpu]);
    let mut coordinator = world.start();
    let first = ended(&world, &coordinator, "a");
    let hold = coordinator.create_hold(&Caller::Host, &world.rehearsal("b", 0));
    let refused = coordinator.release_hold(&Caller::Host, &first, Some(Passed));
    assert_eq!(refusal(refused), Refusal::UnknownHold);
    let second = hold.expect("a rehearsal").id;
    assert!(
        coordinator
            .release_hold(&Caller::Host, &second, None)
            .is_ok()
    );
    coordinator = world.start();
    let refused = coordinator.release_hold(&Caller::Host, &second, Some(Passed));
    assert_eq!(refusal(refused), Refusal::UnknownHold);
    let standing = HoldRequest {
        kind: Kind::Standing,
        marketplace: Some(name("cdaq")),
        ..world.request("kept", &[1])
    };
    let kept = coordinator.create_hold(&Caller::Host, &standing);
    let kept = kept.expect("a hold").id;
    assert!(coordinator.release_hold(&Caller::Host, &kept, None).is_ok());
    let refused = coordinator.release_hold(&Caller::Host, &kept, Some(Passed));
    assert_eq!(refusal(refused), Refusal::UnknownHold);
    // Nor of a renter's, also if nobody saw how it ended.
    let rented = coordinator.create_hold(&cdaq(), &world.request("rented", &[1]));
    let rented = rented.expect("a hold").id;
    world.markets[0].fault(|faults| faults.observe = unreachable());
    assert!(coordinator.release_hold(&cdaq(), &rented, None).is_ok());
    world.markets[0].fault(|faults| faults.observe = None);
    let refused = coordinator.release_hold(&Caller::Host, &rented, Some(Passed));
    assert_eq!(refusal(refused), Refusal::UnknownHold);
    assert_eq!(proof(&world), Proof::NotYetProven);
    world.markets[0].fault(|faults| faults.unblock_has_no_effect = true);
    let stays = ended(&world, &coordinator, "c");
    world.markets[0].fault(|faults| *faults = Default::default());
    let refused = coordinator.release_hold(&Caller::Host, &stays, Some(Passed));
    assert_eq!(refusal(refused), Refusal::UnknownHold);
    assert_eq!(proof(&world), Proof::Failed);
}

#[test]
fn a_rehearsal_that_could_not_run_or_lost_a_race_says_nothing() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    world.markets[0].fault(|faults| faults.observe = unreachable());
    let asked = coordinator.create_hold(&Caller::Host, &world.rehearsal("r", 0));
    assert_eq!(refusal(asked), Refusal::MarketplaceUnavailable);
    world.markets[0].fault(|faults| *faults = Default::default());

    let gpu = world.gpu(0);
    world.markets[0].before_next_block(move |market| {
        assert!(market.rent(&gpu, Class::OnDemand));
    });
    let asked = coordinator.create_hold(&Caller::Host, &world.rehearsal("r", 0));
    assert_eq!(refusal(asked), Refusal::GpuHeld);
    assert_eq!(proof(&world), Proof::NotYetProven);
}

/// A renter who came before the hold can be shown only after it. Where no block was made,
/// because the machine is not on offer, they say nothing of a block, nor does it that the
/// GPU is not blocked once they are seen. The host is told of them all the same.
#[test]
fn a_rehearsal_does_not_fail_where_no_block_was_shown() {
    for outcome in [None, Some(Outcome::Passed)] {
        for scope in [Scope::Gpu, Scope::Machine] {
            for is_listed_again in [false, true] {
                let world = World::new(2, &[scope]);
                let market = &world.markets[0];
                market.set_off_market(true);
                let coordinator = world.start();
                let hold = coordinator.create_hold(&Caller::Host, &world.rehearsal("r", 0));
                let id = hold.expect("nobody can rent it there").id;
                market.rent_through_a_block(&world.gpu(0), Class::OnDemand);
                market.set_off_market(!is_listed_again);
                tick_later(&world, &coordinator);
                let gpu = world.gpu(0);
                let marketplaces = [name("hostmux"), name("watched-1")];
                let double = Alert::DoubleBooking { gpu, marketplaces };
                assert!(world.alerts.take().contains(&double));
                let released = coordinator.release_hold(&Caller::Host, &id, outcome);
                assert!(released.expect("a release").conflict_since.is_some());
                assert_eq!(proof(&world), Proof::NotYetProven, "{scope:?} {outcome:?}");
            }
        }
    }
}

/// Each marketplace answers for its own block alone, from the look that shows it on. A
/// restart forgets none of that.
#[test]
fn a_rehearsal_fails_by_a_block_that_was_shown() {
    // Which marketplace is not on offer at the hold, whether it is again after that, and on
    // which one a renter gets in or the block is lost.
    for (off, is_back, at, expected) in [
        (0, false, 0, Proof::NotYetProven),
        (0, false, 1, Proof::Failed),
        (0, true, 0, Proof::Failed),
        (1, false, 0, Proof::Failed),
    ] {
        for is_rented in [true, false] {
            for restarts in [false, true] {
                let when = format!("{off} {is_back} {at} {is_rented} {restarts}");
                let world = World::new(1, &[Scope::Gpu, Scope::Machine]);
                world.markets[off].set_off_market(true);
                let mut coordinator = world.start();
                let hold = coordinator.create_hold(&Caller::Host, &world.rehearsal("r", 0));
                let id = hold.expect("a rehearsal").id;
                if is_back {
                    world.markets[off].set_off_market(false);
                    // It is blocked after the first look, and the second one shows that.
                    tick_later(&world, &coordinator);
                    tick_later(&world, &coordinator);
                }
                if restarts {
                    drop(coordinator);
                    coordinator = world.start();
                }
                match is_rented {
                    true => world.markets[at].rent_through_a_block(&world.gpu(0), Class::OnDemand),
                    false => world.markets[at].lose_blocks(),
                }
                tick_later(&world, &coordinator);
                if restarts {
                    drop(coordinator);
                    coordinator = world.start();
                }
                let released = coordinator.release_hold(&Caller::Host, &id, None);
                released.expect("a release");
                assert_eq!(proof(&world), expected, "{when}");
            }
        }
    }
}

/// A block that somebody else left there, and one that is first seen together with a renter,
/// tell nothing of what hostmux asked for.
#[test]
fn a_rehearsal_does_not_fail_by_a_block_that_is_not_its_own() {
    for what in ["it goes", "it stays", "a renter is there"] {
        let world = World::new(1, &[Scope::Gpu]);
        let market = &world.markets[0];
        market.set_off_market(true);
        let mut coordinator = world.start();
        let hold = coordinator.create_hold(&Caller::Host, &world.rehearsal("r", 0));
        let id = hold.expect("nobody can rent it there").id;
        market.make_blocks(&world.gpus(&[0]));
        if what == "a renter is there" {
            market.rent_through_a_block(&world.gpu(0), Class::OnDemand);
        } else {
            // After a restart nothing was asked for yet, and then no block is taken.
            drop(coordinator);
            market.fault(|faults| faults.block = unreachable());
            market.set_off_market(false);
            coordinator = world.start();
        }
        market.set_off_market(false);
        tick_later(&world, &coordinator);
        match what {
            "it goes" => market.lose_blocks(),
            "it stays" => market.fault(|faults| faults.unblock_has_no_effect = true),
            _ => {}
        }
        tick_later(&world, &coordinator);
        let released = coordinator.release_hold(&Caller::Host, &id, None);
        released.expect("a release");
        assert_eq!(proof(&world), Proof::NotYetProven, "{what}");
    }
}

// What a caller learns.

/// The host is told whether a marketplace has the machine on offer. While it has not, the GPUs
/// that would need a block count as blocked, although nobody made one.
#[test]
fn the_report_says_whether_the_machine_is_on_offer() {
    let world = World::new(2, &[Scope::Gpu]);
    let market = &world.markets[0];
    let coordinator = world.start();
    tick_later(&world, &coordinator);
    let shown = || {
        let report = coordinator.report();
        let mut all = report.marketplaces.into_iter();
        let it = all.find(|it| it.watched).expect("the one that is watched");
        (it.off_market, it.blocked)
    };
    assert_eq!(shown(), (Some(false), Some(vec![])));
    market.set_off_market(true);
    tick_later(&world, &coordinator);
    assert_eq!(shown(), (Some(true), Some(vec![])));
    let request = world.request("one", &[0]);
    coordinator.create_hold(&cdaq(), &request).expect("a hold");
    tick_later(&world, &coordinator);
    assert_eq!(shown(), (Some(true), Some(vec![world.gpu(0)])));
    market.set_off_market(false);
    tick_later(&world, &coordinator);
    assert_eq!(shown().0, Some(false));
}

#[test]
fn a_caller_learns_nothing_more_about_another_marketplace() {
    let mut world = World::new(2, &[Scope::Gpu]);
    world.settings_digest = Some("the-settings".to_owned());
    let coordinator = world.start();
    let secret = HoldRequest {
        disk_gb: 4321,
        ..world.request("secret-ref", &[0])
    };
    coordinator.create_hold(&cdaq(), &secret).expect("a hold");
    world.markets[0].rent_through_a_block(&world.gpu(0), Class::OnDemand);
    world.markets[0].fault(|faults| faults.health = denied());
    coordinator.tick();

    let view = serde_json::to_value(coordinator.view(&second())).expect("JSON");
    let text = view.to_string();
    for hidden in ["secret-ref", "4321", "cdaq-1", "permission", "the-settings"] {
        assert!(!text.contains(hidden), "{hidden} is in {text}");
    }
    assert_eq!(view["gpus"][0]["holds"], serde_json::json!([]));
    assert_eq!(
        view["status"],
        serde_json::json!({
            "interface": if cfg!(feature = "usage") { "1.4.0" } else { "1.2.0" },
            "version": hostmux::VERSION,
            "marketplace": "second",
            "can_take_holds": false,
            "repair": "blocks",
            "sharing": { "state": "not_yet_proven", "since": null },
            "other_marketplaces": ["cdaq", "watched-1"],
            "settings_digest": null,
        }),
        "the status read says this and no more"
    );
    let own = see(&coordinator, &cdaq(), 0);
    assert_eq!(own.holds[0].reference.as_str(), "secret-ref");
    let host = see(&coordinator, &Caller::Host, 0);
    assert_eq!(host.holds, own.holds, "the host sees everything");
}

/// An agent is told whether a GPU is rented only where no other marketplace holds or keeps it.
/// The host is told it of every GPU.
#[test]
fn whether_a_gpu_is_rented_is_told_to_its_holder_and_the_host() {
    let world = World::new(6, &[Scope::Gpu]);
    let coordinator = world.start();
    for (reference, at) in [("lease", 1), ("inside", 3)] {
        let asked = coordinator.create_hold(&cdaq(), &world.request(reference, &[at]));
        assert!(asked.is_ok());
    }
    for (reference, of, at) in [("a", "cdaq", 2), ("b", "cdaq", 3), ("c", "second", 5)] {
        let asked = coordinator.create_hold(&Caller::Host, &kept(&world, reference, of, &[at]));
        assert!(asked.is_ok());
    }
    assert!(world.markets[0].rent(&world.gpu(4), Class::OnDemand));
    // A renter who came through a block is another marketplace's too.
    world.markets[0].rent_through_a_block(&world.gpu(5), Class::OnDemand);
    tick_later(&world, &coordinator);
    let (yes, no, hidden) = (Some(true), Some(false), None);
    for (what, at, host, first, other) in [
        ("free", 0, no, no, no),
        ("rented", 1, yes, yes, hidden),
        ("kept", 2, no, no, hidden),
        ("kept and rented", 3, yes, yes, hidden),
        ("rented on a watched one", 4, yes, hidden, hidden),
        ("kept, and rented by another", 5, yes, hidden, hidden),
    ] {
        let sees = |caller: &Caller| see(&coordinator, caller, at).rented;
        assert_eq!(sees(&Caller::Host), host, "{what}, the host");
        assert_eq!(sees(&cdaq()), first, "{what}, cdaq");
        assert_eq!(sees(&second()), other, "{what}, second");
    }
}

#[test]
fn a_view_changes_only_when_the_caller_may_see_the_change() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    let before = coordinator.view(&second());
    let now = |last| coordinator.next_view(&second(), last, Duration::ZERO);
    coordinator.tick();
    assert_eq!(now(&before), None);

    let hold = coordinator
        .create_hold(&cdaq(), &world.request("a", &[0]))
        .expect("a hold");
    let held = now(&before).expect("a change");
    let gpu = &held.gpus.as_ref().expect("GPUs")[0];
    assert_eq!(gpu.state, Occupancy::Held);
    // The conflict is the holder's to know.
    let own = coordinator.view(&cdaq());
    world.markets[0].rent_through_a_block(&world.gpu(0), Class::OnDemand);
    coordinator.tick();
    assert_eq!(now(&held), None);
    let told = coordinator.next_view(&cdaq(), &own, Duration::ZERO);
    assert!(told.is_some());

    world.markets[0].finish(&world.gpu(0));
    coordinator.tick();
    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("a release");
    let after = now(&held).expect("a change");
    assert_eq!(after.gpus, before.gpus);
}

#[test]
fn a_waiting_reader_is_woken_by_a_change() {
    let world = World::new(1, &[]);
    let coordinator = world.start();
    let before = coordinator.view(&second());
    let long = Duration::from_secs(60);
    let next = thread::scope(|scope| {
        let reader = scope.spawn(|| coordinator.next_view(&second(), &before, long));
        coordinator
            .create_hold(&cdaq(), &world.request("a", &[0]))
            .expect("a hold");
        reader.join().expect("no panic")
    });
    assert_ne!(next.expect("a change").gpus, before.gpus);
}

#[test]
fn an_interruptible_renter_keeps_the_gpu_by_default() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    assert!(world.markets[0].rent(&world.gpu(0), Class::Interruptible));
    let patient = HoldRequest {
        wait: Duration::from_secs(60),
        ..world.request("a", &[0])
    };
    let asked = coordinator.create_hold(&cdaq(), &patient);
    assert_eq!(refusal(asked), Refusal::GpuHeld);
    assert_eq!(world.markets[0].paused(), BTreeSet::new());
    assert!(!see(&coordinator, &cdaq(), 0).reclaimable);
}

#[cfg(feature = "priority")]
mod displacing {
    use super::*;
    use hostmux::coordinator::Priority;

    fn world(gpus: u32) -> World {
        World {
            priority: Priority::OnDemandFirst,
            ..World::new(gpus, &[Scope::Gpu])
        }
    }

    fn patient(world: &World, reference: &str, gpus: &[usize]) -> HoldRequest {
        HoldRequest {
            wait: Duration::from_secs(60),
            ..world.request(reference, gpus)
        }
    }

    fn cheap(world: &World, reference: &str, gpus: &[usize]) -> HoldRequest {
        HoldRequest {
            class: Class::Interruptible,
            ..world.request(reference, gpus)
        }
    }

    #[test]
    fn a_watched_interruptible_renter_is_gone_before_the_hold_is_granted() {
        let world = world(1);
        let coordinator = world.start();
        let (market, gpu) = (world.markets[0].clone(), world.gpu(0));
        assert!(market.rent(&gpu, Class::Interruptible));
        world.machine.start_process(&gpu);
        market.fault(|faults| faults.slow_to_clear = true);
        coordinator.tick();
        assert!(see(&coordinator, &cdaq(), 0).reclaimable);

        // First the marketplace pauses its renter, then the process ends.
        let (disk, clearing) = (world.disk.clone(), market.clone());
        world.clock.during_sleep(move || clearing.clear());
        let machine = world.machine.clone();
        world.clock.during_sleep(move || {
            assert_eq!(disk.book().holds[0].phase, Phase::Pending);
            machine.stop_process(&gpu);
        });
        let hold = coordinator
            .create_hold(&cdaq(), &patient(&world, "a", &[0]))
            .expect("a hold");
        assert_eq!(hold.since.to_string(), "2026-01-01T00:00:04Z");
        assert_eq!(market.paused(), world.gpus(&[0]));
        coordinator
            .release_hold(&cdaq(), &hold.id, None)
            .expect("a release");
        assert_eq!(market.rentals().len(), 1, "the renter resumes");
    }

    #[test]
    fn a_renter_that_does_not_clear_in_time_keeps_the_gpu() {
        let world = world(1);
        let coordinator = world.start();
        let market = &world.markets[0];
        assert!(market.rent(&world.gpu(0), Class::Interruptible));
        market.fault(|faults| faults.slow_to_clear = true);
        let asked = coordinator.create_hold(&cdaq(), &patient(&world, "a", &[0]));
        assert_eq!(refusal(asked), Refusal::DisplacementTimedOut);
        assert_eq!(market.rentals().len(), 1);
        assert!(market.blocked().is_empty());
        assert!(world.disk.book().holds.is_empty());
        let Some(Call::Unblock(keep)) = market.calls().pop() else {
            panic!("the last call takes the block back");
        };
        assert!(keep.gpus.is_empty() && keep.displace.is_empty());
    }

    #[test]
    fn a_holder_with_several_waiters_sees_the_earliest_deadline() {
        let world = world(3);
        let coordinator = world.start();
        coordinator
            .create_hold(&second(), &cheap(&world, "cheap", &[0, 1, 2]))
            .expect("a hold");
        let asks = |reference: &str, gpu: usize, wait: u64| HoldRequest {
            wait: Duration::from_secs(wait),
            ..world.request(reference, &[gpu])
        };
        let deadline = |of: &hostmux::coordinator::Coordinator| {
            let by = see(of, &second(), 0).holds[0].reclaim_by;
            by.map(|by| by.to_string())
        };
        // `long` waits, and while it does `short` and then `late` come and go.
        let (other, short) = (coordinator.clone(), asks("short", 1, 10));
        let (inner, late) = (coordinator.clone(), asks("late", 2, 600));
        let (clock, later) = (world.clock.clone(), world.clock.clone());
        world.clock.during_sleep(move || {
            let before = deadline(&other);
            assert_eq!(before.as_deref(), Some("2026-01-01T00:01:00Z"));
            clock.during_sleep(move || {
                let both = deadline(&inner);
                assert_eq!(both.as_deref(), Some("2026-01-01T00:00:12Z"));
                // A later request does not put the deadline off.
                let look = inner.clone();
                later.during_sleep(move || {
                    let all = deadline(&look);
                    assert_eq!(all.as_deref(), Some("2026-01-01T00:00:12Z"));
                });
                let asked = inner.create_hold(&cdaq(), &late);
                assert_eq!(refusal(asked), Refusal::DisplacementTimedOut);
            });
            let asked = other.create_hold(&cdaq(), &short);
            assert_eq!(refusal(asked), Refusal::DisplacementTimedOut);
            // One gave up. The other still waits, and the holder is told so.
            let after = deadline(&other);
            assert_eq!(after.as_deref(), Some("2026-01-01T00:01:00Z"));
        });
        let asked = coordinator.create_hold(&cdaq(), &asks("long", 0, 60));
        assert_eq!(refusal(asked), Refusal::DisplacementTimedOut);
        assert_eq!(deadline(&coordinator), None);
    }

    #[test]
    fn a_request_that_does_not_wait_displaces_nobody() {
        let world = world(1);
        let coordinator = world.start();
        assert!(world.markets[0].rent(&world.gpu(0), Class::Interruptible));
        let asked = coordinator.create_hold(&cdaq(), &world.request("a", &[0]));
        assert_eq!(refusal(asked), Refusal::GpuHeld);
        assert_eq!(blocks_asked(&world, 0), 0, "the renter was not touched");
        assert!(world.disk.book().counts.is_empty(), "nor written down");
    }

    /// A renter who was to make way and keeps the GPU after all must not be
    /// paused later, whether or not the driver works.
    #[test]
    fn a_renter_is_left_alone_once_their_displacement_was_refused() {
        for breaks in [true, false] {
            let world = World {
                priority: Priority::OnDemandFirst,
                ..World::new(2, &[Scope::Machine])
            };
            let coordinator = world.start();
            let market = &world.markets[0];
            assert!(market.rent(&world.gpu(0), Class::Interruptible));
            // The other GPU is held, so none is idle and the block stays.
            coordinator
                .create_hold(&second(), &world.request("b", &[1]))
                .expect("a hold");
            market.fault(|faults| faults.slow_to_clear = true);
            let machine = world.machine.clone();
            market.after_next_block(move |_| machine.set_broken(breaks));
            let blocked = market.blocked();
            let asked = coordinator.create_hold(&cdaq(), &patient(&world, "a", &[0]));
            let why = match breaks {
                true => Refusal::MachineUnreadable,
                false => Refusal::DisplacementTimedOut,
            };
            assert_eq!(refusal(asked), why);
            coordinator.tick();
            // Their time to leave would be up now.
            market.clear();
            assert!(market.paused().is_empty(), "{breaks}");
            assert!(market.rentals().contains_key(&world.gpu(0)));
            assert_eq!(market.blocked(), blocked, "and no block came off");
        }
    }

    /// Each of two marketplaces has a renter on one GPU. So it stays in use by
    /// someone when the request is over, which is no reason to pause either.
    #[test]
    fn both_renters_of_a_gpu_are_left_alone_once_the_request_is_over() {
        let world = World {
            priority: Priority::OnDemandFirst,
            ..World::new(1, &[Scope::Gpu, Scope::Gpu])
        };
        let coordinator = world.start();
        for market in &world.markets {
            assert!(market.rent(&world.gpu(0), Class::Interruptible));
            market.fault(|faults| faults.slow_to_clear = true);
        }
        // Without a disk to give back, only the renters are a reason to act.
        let request = HoldRequest {
            disk_gb: 0,
            ..patient(&world, "a", &[0])
        };
        let asked = coordinator.create_hold(&cdaq(), &request);
        assert_eq!(refusal(asked), Refusal::DisplacementTimedOut);
        for market in &world.markets {
            let is_displacing =
                |call: &Call| matches!(call, Call::Block(block) if !block.displace.is_empty());
            assert!(market.calls().iter().any(is_displacing));
            market.clear();
            assert!(market.paused().is_empty());
            assert_eq!(market.rentals().len(), 1);
        }
    }

    #[test]
    fn a_displacement_that_had_no_effect_is_asked_for_again_at_every_look() {
        let world = world(1);
        let coordinator = world.start();
        let market = world.markets[0].clone();
        assert!(market.rent(&world.gpu(0), Class::Interruptible));
        market.fault(|faults| faults.block_has_no_effect = true);
        let (clock, later) = (world.clock.clone(), market.clone());
        world.clock.during_sleep(move || {
            clock.during_sleep(move || later.fault(|faults| *faults = Default::default()));
        });
        let asked = coordinator.create_hold(&cdaq(), &patient(&world, "a", &[0]));
        assert!(asked.is_ok(), "{asked:?}");
        assert_eq!(blocks_asked(&world, 0), 4);
    }

    #[test]
    fn nobody_is_displaced_while_a_block_that_should_be_there_is_not() {
        let world = World {
            priority: Priority::OnDemandFirst,
            ..World::new(2, &[Scope::Gpu, Scope::Gpu])
        };
        let coordinator = world.start();
        let [first, other] = &world.markets[..] else {
            panic!("two marketplaces");
        };
        other.fault(|faults| faults.never_blocks = world.gpus(&[0]));
        assert!(first.rent(&world.gpu(0), Class::OnDemand));
        assert!(first.rent(&world.gpu(1), Class::Interruptible));
        for _ in 0..3 {
            coordinator.tick();
        }
        let request = patient(&world, "a", &[1]);
        let asked = coordinator.create_hold(&cdaq(), &request);
        assert_eq!(refusal(asked), Refusal::BlockUnconfirmed);
        assert_eq!(first.rentals().len(), 2, "the renter stays");
        assert!(first.paused().is_empty());
        for call in [first.calls(), other.calls()].concat() {
            let (Call::Block(block) | Call::Unblock(block)) = call;
            assert!(block.displace.is_empty(), "{block:?}");
        }

        // Once the block is there, the same request is granted.
        other.fault(|faults| *faults = Default::default());
        coordinator.tick();
        coordinator.tick();
        assert!(coordinator.create_hold(&cdaq(), &request).is_ok());
        assert_eq!(first.paused(), world.gpus(&[1]));
    }

    #[test]
    fn a_displaced_renter_is_not_taken_for_a_new_one_after_a_restart() {
        let world = World {
            priority: Priority::OnDemandFirst,
            ..World::new(1, &[Scope::Gpu, Scope::Gpu])
        };
        let coordinator = world.start();
        let [first, other] = &world.markets[..] else {
            panic!("two marketplaces");
        };
        assert!(first.rent(&world.gpu(0), Class::Interruptible));
        let request = patient(&world, "a", &[0]);
        let hold = coordinator.create_hold(&cdaq(), &request).expect("a hold");
        drop(coordinator);
        world.alerts.take();

        let error = AdapterError::Unreachable("no route".to_owned());
        first.fault(|faults| faults.observe = Some(error));
        let coordinator = world.start();
        tick_later(&world, &coordinator);
        let alerts = world.alerts.take();
        assert!(
            matches!(alerts[..], [Alert::Unhealthy { .. }]),
            "{alerts:?}"
        );
        let again = coordinator
            .create_hold(&cdaq(), &request)
            .expect("the hold");
        assert_eq!((again.id, again.conflict_since), (hold.id, None));
        // Nothing says yet that they have gone, so the GPU stays blocked.
        coordinator
            .release_hold(&cdaq(), "cdaq-1", None)
            .expect("a release");
        assert_eq!(other.blocked(), world.gpus(&[0]));
    }

    #[test]
    fn a_waiting_hold_is_refused_once_sharing_has_failed() {
        let world = world(2);
        let coordinator = world.start();
        let rehearsal = coordinator
            .create_hold(&Caller::Host, &world.rehearsal("r", 1))
            .expect("a rehearsal");
        let market = world.markets[0].clone();
        assert!(market.rent(&world.gpu(0), Class::Interruptible));
        market.fault(|faults| faults.slow_to_clear = true);
        let other = coordinator.clone();
        world.clock.during_sleep(move || {
            other
                .release_hold(&Caller::Host, &rehearsal.id, Some(Outcome::Failed))
                .expect("a release");
            market.clear();
        });
        let asked = coordinator.create_hold(&cdaq(), &patient(&world, "a", &[0]));
        assert_eq!(refusal(asked), Refusal::SharingFailed);
        assert!(world.disk.book().holds.is_empty());
    }

    #[test]
    fn a_cooperating_interruptible_hold_is_released_before_the_grant() {
        let world = world(1);
        let coordinator = world.start();
        let cheap = coordinator
            .create_hold(&second(), &cheap(&world, "cheap", &[0]))
            .expect("a hold");
        let (other, machine) = (coordinator.clone(), world.machine.clone());
        let (sniper, victim) = (world.request("sniper", &[0]), cheap.id.clone());
        let again = patient(&world, "a", &[0]);
        world.clock.during_sleep(move || {
            // Its agent sees until when it has to stop its renter.
            let seen = see(&other, &second(), 0);
            let by = seen.holds[0].reclaim_by.expect("a reclaim");
            assert_eq!(by.to_string(), "2026-01-01T00:01:00Z");
            let known = other.create_hold(&cdaq(), &again);
            assert_eq!(refusal(known), Refusal::InProgress);
            machine.start_process(&seen.id);
            other
                .release_hold(&second(), &victim, None)
                .expect("a release");
            // What it gives back is not up for grabs.
            let sniped = other.create_hold(&second(), &sniper);
            assert_eq!(refusal(sniped), Refusal::GpuHeld);
            machine.stop_process(&seen.id);
        });
        let hold = coordinator
            .create_hold(&cdaq(), &patient(&world, "a", &[0]))
            .expect("a hold");
        assert_eq!(hold.since.to_string(), "2026-01-01T00:00:02Z");
        assert_eq!(world.disk.book().holds.len(), 1);
        assert_eq!(world.markets[0].blocked(), world.gpus(&[0]));
    }

    /// Who waits looks often, and what a marketplace said before that may be kept meanwhile. That
    /// grants nothing.
    #[test]
    fn nobody_who_waited_is_granted_a_hold_on_a_kept_answer() {
        for comes_back in [false, true] {
            let world = world(1);
            let coordinator = world.start();
            let (market, gpu) = (world.markets[0].clone(), world.gpu(0));
            assert!(market.rent(&gpu, Class::Interruptible));
            world.machine.start_process(&gpu);
            let machine = world.machine.clone();
            let renting = market.clone();
            // It said that the renter has gone, and only their process is still there.
            world.clock.during_sleep(move || {
                renting.fault(|faults| faults.keeps_answers = true);
                if comes_back {
                    renting.rent_through_a_block(&gpu, Class::OnDemand);
                }
                machine.stop_process(&gpu);
            });
            let asked = coordinator.create_hold(&cdaq(), &patient(&world, "a", &[0]));
            assert_eq!(asked.is_err(), comes_back, "{asked:?}");
        }
    }

    #[test]
    fn a_cooperating_holder_that_does_not_give_way_keeps_its_hold() {
        let world = world(1);
        let coordinator = world.start();
        coordinator
            .create_hold(&second(), &cheap(&world, "cheap", &[0]))
            .expect("a hold");
        let asked = coordinator.create_hold(&cdaq(), &patient(&world, "a", &[0]));
        assert_eq!(refusal(asked), Refusal::DisplacementTimedOut);
        let seen = see(&coordinator, &second(), 0);
        assert_eq!(seen.holds[0].reclaim_by, None);
        assert_eq!(seen.holder, Some(name("second")));
        assert_eq!(world.markets[0].blocked(), world.gpus(&[0]));
    }

    #[test]
    fn an_on_demand_renter_is_never_displaced() {
        let world = world(3);
        let coordinator = world.start();
        coordinator
            .create_hold(&second(), &world.request("theirs", &[0]))
            .expect("a hold");
        assert!(world.markets[0].rent(&world.gpu(1), Class::OnDemand));
        assert!(world.markets[0].rent(&world.gpu(2), Class::Interruptible));
        for gpus in [&[0][..], &[1], &[1, 2]] {
            let asked = coordinator.create_hold(&cdaq(), &patient(&world, "a", gpus));
            assert_eq!(refusal(asked), Refusal::GpuHeld, "{gpus:?}");
        }
        assert!(!see(&coordinator, &cdaq(), 0).reclaimable);
        assert!(!see(&coordinator, &cdaq(), 1).reclaimable);
        assert!(world.markets[0].paused().is_empty());
    }

    #[test]
    fn a_renter_who_turns_on_demand_while_we_wait_is_not_displaced() {
        let world = world(1);
        let coordinator = world.start();
        let (market, gpu) = (world.markets[0].clone(), world.gpu(0));
        assert!(market.rent(&gpu, Class::Interruptible));
        market.fault(|faults| faults.slow_to_clear = true);
        let changing = market.clone();
        world.clock.during_sleep(move || {
            changing.rent_through_a_block(&gpu, Class::OnDemand);
        });
        let asked = coordinator.create_hold(&cdaq(), &patient(&world, "a", &[0]));
        assert_eq!(refusal(asked), Refusal::GpuHeld);
    }

    #[test]
    fn idle_gpus_come_first() {
        let world = world(3);
        let coordinator = world.start();
        assert!(world.markets[0].rent(&world.gpu(0), Class::Interruptible));
        let asked = coordinator.create_hold(&cdaq(), &patient(&world, "a", &[0]));
        assert_eq!(refusal(asked), Refusal::IdleGpusAvailable);
        assert!(world.markets[0].paused().is_empty());
        // Three are needed and two are idle.
        let all = coordinator.create_hold(&cdaq(), &patient(&world, "a", &[0, 1, 2]));
        assert!(all.is_ok());
    }

    #[test]
    fn only_an_on_demand_renter_elsewhere_displaces() {
        let world = world(1);
        let coordinator = world.start();
        coordinator
            .create_hold(&second(), &cheap(&world, "cheap", &[0]))
            .expect("a hold");
        let equal = coordinator.create_hold(&cdaq(), &cheap(&world, "a", &[0]));
        assert_eq!(refusal(equal), Refusal::GpuHeld);
        let own = coordinator.create_hold(&second(), &patient(&world, "b", &[0]));
        assert_eq!(refusal(own), Refusal::GpuHeld, "its own marketplace's rule");
        let rehearsal = coordinator.create_hold(&Caller::Host, &world.rehearsal("r", 0));
        assert_eq!(refusal(rehearsal), Refusal::GpuHeld);
    }

    #[test]
    fn turning_the_option_on_ends_nothing_by_itself() {
        let off = World::new(1, &[Scope::Gpu]);
        let coordinator = off.start();
        assert!(off.markets[0].rent(&off.gpu(0), Class::Interruptible));
        let asked = coordinator.create_hold(&cdaq(), &patient(&off, "a", &[0]));
        assert_eq!(refusal(asked), Refusal::GpuHeld);
        let on = World {
            priority: Priority::OnDemandFirst,
            ..off
        };
        let coordinator = on.start();
        coordinator.tick();
        assert_eq!(on.markets[0].rentals().len(), 1);
        assert!(on.markets[0].paused().is_empty());
    }
}
