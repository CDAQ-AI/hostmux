//! The steps of setup that no longer hold: what stops new holds, what the host is told, and
//! what a restart, a full disk and a slow look do to it.

#[path = "support/world.rs"]
#[allow(dead_code)]
mod world;

use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hostmux::adapter::Scope;
use hostmux::coordinator::drift::{Check, Finding, PACE, SURE};
use hostmux::coordinator::view::Repair;
use hostmux::coordinator::{Alert, Caller, Coordinator, Parts, Refusal};
use world::{SharedDisk, World, cdaq, name, refusal, second, see, tick_later};

fn gone() -> Finding {
    Finding::Drifted("the file is gone".to_owned())
}

fn unclear() -> Finding {
    Finding::Unclear("the file cannot be read".to_owned())
}

/// A step that only `cdaq` needs, one that only `second` does, and one of a watched
/// marketplace's.
fn world() -> World {
    let mut world = World::new(4, &[Scope::Gpu]);
    world.steps = vec![("a", "cdaq"), ("b", "second"), ("w", "watched-1")];
    world
}

/// Two looks, far enough apart to be sure.
fn look_twice(world: &World, coordinator: &Coordinator) {
    coordinator.check();
    world.clock.advance(SURE);
    coordinator.check();
}

fn repairs(coordinator: &Coordinator) -> Vec<String> {
    let repairs = coordinator.report().repairs.into_iter();
    repairs.map(|step| step.step).collect()
}

fn needed(step: &str, by: &str) -> Alert {
    Alert::RepairNeeded {
        step: step.to_owned(),
        marketplaces: vec![name(by)],
        why: "the file is gone".to_owned(),
        fix: "hostmux repair".to_owned(),
    }
}

fn repaired(step: &str, by: &str) -> Alert {
    Alert::Repaired {
        step: step.to_owned(),
        marketplaces: vec![name(by)],
    }
}

#[test]
fn one_look_is_not_enough_to_say_that_a_step_is_undone() {
    let world = world();
    let coordinator = world.start();
    assert_eq!(coordinator.check(), PACE);
    world.find("a", gone());
    // It looks again soon, and until then nothing changes.
    assert_eq!(coordinator.check(), SURE);
    world
        .clock
        .advance(SURE.checked_sub(Duration::from_secs(1)).expect("a time"));
    coordinator.check();
    assert_eq!(world.alerts.take(), []);
    coordinator
        .create_hold(&cdaq(), &world.request("one", &[0]))
        .expect("a hold");

    // A file that was being replaced is there again, and the count begins anew.
    world.find("a", Finding::Holds);
    assert_eq!(coordinator.check(), PACE);
    world.find("a", gone());
    world.clock.advance(SURE);
    coordinator.check();
    assert_eq!(repairs(&coordinator), [""; 0]);

    world.clock.advance(SURE);
    assert_eq!(coordinator.check(), SURE);
    assert_eq!(repairs(&coordinator), ["a"]);
    assert_eq!(world.alerts.take(), [needed("a", "cdaq")]);
    let answer = coordinator.create_hold(&cdaq(), &world.request("two", &[1]));
    assert_eq!(refusal(answer), Refusal::NeedsRepair);
    // It is told once, however often it is seen.
    look_twice(&world, &coordinator);
    assert_eq!(world.alerts.take(), []);
}

#[test]
fn a_step_stops_the_holds_that_need_it_and_no_other_and_no_renter() {
    let world = world();
    let coordinator = world.start();
    let kept = coordinator
        .create_hold(&cdaq(), &world.request("kept", &[0]))
        .expect("a hold");
    world.find("a", gone());
    look_twice(&world, &coordinator);

    let refused = coordinator.create_hold(&cdaq(), &world.request("new", &[1]));
    assert_eq!(refusal(refused), Refusal::NeedsRepair);
    let status = coordinator.view(&cdaq()).status;
    assert_eq!(
        (status.can_take_holds, status.repair),
        (false, Some(Repair::Setup))
    );
    // The other marketplace has nothing to do with it, and is not told.
    let status = coordinator.view(&second()).status;
    assert_eq!((status.can_take_holds, status.repair), (true, None));
    coordinator
        .create_hold(&second(), &world.request("other", &[2]))
        .expect("a hold that does not need the step");

    // Who has a GPU keeps it with its blocks, and can give it back.
    tick_later(&world, &coordinator);
    assert_eq!(see(&coordinator, &cdaq(), 0).holder, Some(name("cdaq")));
    let again = coordinator.create_hold(&cdaq(), &world.request("kept", &[0]));
    assert_eq!(again.map(|hold| hold.id), Ok(kept.id.clone()));
    coordinator
        .release_hold(&cdaq(), &kept.id, None)
        .expect("a release");

    // One of a marketplace on which every hold is blocked stops everyone.
    world.find("a", Finding::Holds);
    world.find("w", gone());
    look_twice(&world, &coordinator);
    for caller in [cdaq(), second()] {
        let refused = coordinator.create_hold(&caller, &world.request("late", &[1]));
        assert_eq!(refusal(refused), Refusal::NeedsRepair);
    }
    let rehearsal = coordinator.create_hold(&Caller::Host, &world.rehearsal("r", 1));
    assert_eq!(refusal(rehearsal), Refusal::NeedsRepair);
}

/// A hold that is on its way when the step is found undone is not granted any more, and
/// leaves no block behind.
#[test]
fn a_hold_on_its_way_is_refused_as_well() {
    let world = world();
    let coordinator = world.start();
    let (there, clock) = (Arc::clone(&coordinator), world.clock.clone());
    let findings = world.findings.clone();
    world.markets[0].after_next_block(move |_| {
        findings.lock().unwrap().insert("w", gone());
        there.check();
        clock.advance(SURE);
        there.check();
    });
    let answer = coordinator.create_hold(&cdaq(), &world.request("one", &[0]));
    assert_eq!(refusal(answer), Refusal::NeedsRepair);
    assert!(world.disk.book().holds.is_empty());
    tick_later(&world, &coordinator);
    assert!(world.markets[0].blocked().is_empty());
}

#[test]
fn a_look_that_cannot_tell_is_neither_a_yes_nor_a_no() {
    let world = world();
    let coordinator = world.start();
    world.find("a", unclear());
    look_twice(&world, &coordinator);
    let since = coordinator.report().unclear[0].since;
    look_twice(&world, &coordinator);
    let report = coordinator.report();
    assert_eq!(report.unclear[0].since, since, "since it began");
    assert_eq!(report.repairs, []);
    assert_eq!(report.unclear.len(), 1);
    assert_eq!(report.unclear[0].why, "the file cannot be read");
    assert_eq!(report.unclear[0].command, None);
    assert_eq!(world.alerts.take(), []);
    let hold = coordinator.create_hold(&cdaq(), &world.request("one", &[0]));
    hold.expect("nothing says that the step is undone");

    // What was known stays known.
    world.find("a", gone());
    look_twice(&world, &coordinator);
    world.find("a", unclear());
    look_twice(&world, &coordinator);
    let report = coordinator.report();
    assert_eq!((report.repairs.len(), report.unclear.len()), (1, 1));
    assert_eq!(world.alerts.take(), [needed("a", "cdaq")]);
    let refused = coordinator.create_hold(&cdaq(), &world.request("two", &[1]));
    assert_eq!(refusal(refused), Refusal::NeedsRepair);
}

#[test]
fn a_repaired_step_is_told_once_and_lets_holds_through_again() {
    let world = world();
    let coordinator = world.start();
    world.find("a", gone());
    look_twice(&world, &coordinator);
    world.alerts.take();
    world.find("a", Finding::Holds);
    coordinator.check();
    look_twice(&world, &coordinator);
    assert_eq!(world.alerts.take(), [repaired("a", "cdaq")]);
    assert!(world.disk.book().drifted.is_empty());
    let hold = coordinator.create_hold(&cdaq(), &world.request("one", &[0]));
    hold.expect("a hold");
}

#[test]
fn a_restart_refuses_from_its_first_moment_and_tells_again_once() {
    let mut world = world();
    let coordinator = world.start();
    world.find("a", gone());
    look_twice(&world, &coordinator);
    world.alerts.take();
    drop(coordinator);

    let coordinator = world.start();
    let refused = coordinator.create_hold(&cdaq(), &world.request("one", &[0]));
    assert_eq!(refusal(refused), Refusal::NeedsRepair);
    // A look that cannot tell keeps it, and one that can tells the host again.
    world.find("a", unclear());
    look_twice(&world, &coordinator);
    assert_eq!(repairs(&coordinator), ["a"]);
    assert_eq!(world.alerts.take(), []);
    world.find("a", gone());
    look_twice(&world, &coordinator);
    assert_eq!(world.alerts.take(), [needed("a", "cdaq")]);
    drop(coordinator);

    // One that was repaired while the coordinator was down.
    world.find("a", Finding::Holds);
    let coordinator = world.start();
    coordinator.check();
    assert_eq!(world.alerts.take(), [repaired("a", "cdaq")]);
    world.find("a", gone());
    look_twice(&world, &coordinator);
    drop(coordinator);

    // Settings that do not name the step any more: nothing can say that it holds again.
    world.steps.remove(0);
    let coordinator = world.start();
    let hold = coordinator.create_hold(&cdaq(), &world.request("one", &[0]));
    hold.expect("no marketplace needs the step any more");
    assert_eq!(coordinator.check(), PACE, "nothing is wrong");
    assert!(world.disk.book().drifted.is_empty());
}

#[test]
fn a_full_disk_does_not_hide_an_undone_step() {
    let world = world();
    let coordinator = world.start();
    world.disk.set_full(true);
    world.find("a", gone());
    look_twice(&world, &coordinator);
    assert_eq!(repairs(&coordinator), ["a"]);
    let told = world.alerts.take();
    assert!(told.contains(&needed("a", "cdaq")), "{told:?}");
    assert!(coordinator.report().storage_error.is_some());
    world.disk.set_full(false);
    tick_later(&world, &coordinator);
    assert!(world.disk.book().drifted.contains_key("a"));
    let refused = coordinator.create_hold(&cdaq(), &world.request("one", &[0]));
    assert_eq!(refusal(refused), Refusal::NeedsRepair);
}

/// A look can take as long as Docker does. Holds are granted meanwhile, and the next tick
/// comes.
#[test]
fn a_slow_look_delays_nobody() {
    let world = World::new(2, &[Scope::Gpu]);
    let (begins, begun) = channel();
    let (ends, end) = channel::<()>();
    let end = Mutex::new(end);
    let slow = Check {
        step: "slow".to_owned(),
        says: String::new(),
        serves: [name("cdaq")].into(),
        fix: String::new(),
        probe: Box::new(move || {
            begins.send(()).expect("the test listens");
            end.lock().unwrap().recv().expect("the test goes on");
            Finding::Holds
        }),
    };
    let parts = Parts {
        machine: world.machine.clone(),
        adapters: vec![world.markets[0].clone()],
        cooperating: vec![name("cdaq")],
        clock: world.clock.clone(),
        storage: Box::new(SharedDisk(world.disk.clone())),
        alerts: world.alerts.clone(),
        priority: world.priority,
        checks: vec![slow],
        settings_digest: None,
    };
    let coordinator = Arc::new(Coordinator::start(parts, world.disk.book()));
    std::thread::scope(|scope| {
        let checked = Arc::clone(&coordinator);
        let look = scope.spawn(move || checked.check());
        begun.recv().expect("the look begins");
        let hold = coordinator.create_hold(&cdaq(), &world.request("one", &[0]));
        hold.expect("a hold");
        tick_later(&world, &coordinator);
        assert_eq!(coordinator.report().checked_at, None);
        ends.send(()).expect("the look goes on");
        assert_eq!(look.join().expect("a look"), PACE);
    });
}

/// What the host is shown names the step, whom it stops, and the command.
#[test]
fn the_report_says_what_to_do_and_keeps_the_last_alerts() {
    let world = world();
    let coordinator = world.start();
    world.find("b", gone());
    look_twice(&world, &coordinator);
    let report = coordinator.report();
    let step = &report.repairs[0];
    assert_eq!((step.step.as_str(), step.does.as_str()), ("b", "Do b"));
    assert_eq!(step.command.as_deref(), Some("hostmux repair"));
    let states: Vec<_> = report
        .marketplaces
        .iter()
        .map(|it| {
            (
                it.marketplace.as_str(),
                it.can_take_holds,
                it.needs_repair.len(),
            )
        })
        .collect();
    assert_eq!(
        states,
        [
            ("cdaq", Some(true), 0),
            ("second", Some(false), 1),
            ("watched-1", None, 0),
        ]
    );
    assert_eq!(report.status.repair, Some(Repair::Setup));
    assert_eq!(report.alerts.len(), 1);
    assert_eq!(report.alerts[0].kind, "repair_needed");
    assert_eq!(report.alerts[0].command.as_deref(), Some("hostmux repair"));

    for _ in 0..30 {
        world.find("b", Finding::Holds);
        coordinator.check();
        world.find("b", gone());
        look_twice(&world, &coordinator);
    }
    assert_eq!(coordinator.report().alerts.len(), 20);
}
