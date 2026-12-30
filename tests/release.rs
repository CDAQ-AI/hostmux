//! `release` on the simulated machine, before a coordinator that is the real one.

#[path = "support/setup.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/world.rs"]
#[allow(dead_code)]
mod world;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use hostmux::Exit;
use hostmux::adapter::Scope;
use hostmux::coordinator::{Caller, Coordinator};
use hostmux::engine::simulated::SimulatedHost;
use hostmux::local::client::Silence;
use hostmux::machine::Container;
use hostmux::names::GpuId;
use serde_json::{Value, json};
use support::{FAULTS, Run, SETUP, Typist, host, kit, run, run_at};
use world::{World, cdaq};

const RELEASE: &[&str] = &["release", "cdaq-1"];

/// One hold of `cdaq`'s on the first GPU of two, which is three hours old.
struct Scene {
    host: SimulatedHost,
    world: World,
    coordinator: Arc<Coordinator>,
}

impl Scene {
    fn new() -> Self {
        let host = host();
        assert_eq!(run(&host, &kit(false), SETUP).exit, Exit::Ok);
        let world = World::new(2, &[Scope::Gpu]);
        let coordinator = world.start();
        let hold = coordinator.create_hold(&cdaq(), &world.request("lease", &[0]));
        assert_eq!(hold.expect("a hold").id, "cdaq-1");
        world.clock.advance(Duration::from_secs(3 * 3600 + 120));
        coordinator.tick();
        let answers = Arc::clone(&coordinator);
        host.set_coordinator(Some(Arc::new(move |method, path, body| {
            Ok(answer(&answers, method, path, body))
        })));
        host.restart();
        Self {
            host,
            world,
            coordinator,
        }
    }

    fn run(&self, args: &[&str], lines: &[&str]) -> Run {
        let person = Typist {
            is_there: true,
            lines: lines.iter().map(|line| (*line).to_owned()).collect(),
            ..Typist::default()
        };
        self.with(args, person)
    }

    fn with(&self, args: &[&str], person: Typist) -> Run {
        run_at(
            &self.world.clock,
            &self.host,
            &kit(false),
            args,
            person,
            true,
        )
    }

    fn holds(&self) -> usize {
        let gpus = self.coordinator.view(&Caller::Host).gpus.expect("the GPUs");
        gpus.iter().map(|gpu| gpu.holds.len()).sum()
    }

    #[track_caller]
    fn is_untouched(&self, run: &Run, exit: Exit, says: &str) {
        assert_eq!(run.exit, exit, "{}", run.text());
        run.says(says);
        assert_eq!(self.holds(), 1, "{}", run.text());
        let calls = self.host.calls();
        assert!(
            !calls.iter().any(|call| call.contains("release")),
            "{calls:?}"
        );
    }
}

/// The coordinator's answers, as its server gives them.
fn answer(of: &Coordinator, method: &str, path: &str, body: Option<&Value>) -> (u16, Value) {
    match (method, path) {
        ("GET", "/v1/gpus") => (200, json!({ "gpus": of.view(&Caller::Host).gpus })),
        ("POST", path) => {
            assert_eq!(body, None);
            let id = path.strip_prefix("/v1/holds/").expect("a hold");
            let id = id.strip_suffix("/release").expect("a release");
            match of.release_hold(&Caller::Host, id, None) {
                Ok(hold) => (200, json!(hold)),
                Err(refusal) => (409, json!({ "error": { "message": refusal.to_string() } })),
            }
        }
        other => panic!("{other:?}"),
    }
}

fn gpus(names: &[&str]) -> BTreeSet<GpuId> {
    let names = names.iter();
    names
        .map(|it| GpuId::try_from(*it).expect("a GPU"))
        .collect()
}

#[test]
fn a_hold_is_shown_and_cleared_after_a_yes() {
    let scene = Scene::new();
    assert!(!scene.world.markets[0].blocked().is_empty());
    // Somebody is on the other GPU, which is nothing to this hold.
    scene.host.set_on_gpus(gpus(&["GPU-00000001"]), Vec::new());
    let run = scene.run(RELEASE, &["yes"]);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    run.says("cdaq-1: a renter of cdaq, for 3 h 2 min, on GPU-00000000.");
    run.says("Clearing it frees the GPUs on every marketplace");
    run.says("a renter still running there would then be double-booked");
    run.says("The hold is cleared");
    assert_eq!(scene.holds(), 0);
    assert!(scene.world.markets[0].blocked().is_empty());
    let again = scene.run(RELEASE, &["yes"]);
    assert_eq!(again.exit, Exit::Attention);
    again.says("the coordinator has no such hold");
}

#[test]
fn nothing_but_a_typed_yes_of_roots_clears_a_hold() {
    let scene = Scene::new();
    for lines in [&["y"][..], &["cdaq-1"], &[""], &[]] {
        let run = scene.run(RELEASE, lines);
        scene.is_untouched(
            &run,
            Exit::Attention,
            "there was no yes. Nothing was changed",
        );
    }
    let nobody = scene.with(RELEASE, Typist::default());
    scene.is_untouched(&nobody, Exit::Attention, "nobody is at a terminal");
    for args in [
        &["release"][..],
        &["release", "--yes"],
        &["release", "cdaq-1", "--yes"],
        &["release", "cdaq-1", "cdaq-2"],
        &["release", ""],
        &["release", "planted/../key"],
    ] {
        let run = scene.run(args, &["yes", "yes"]);
        scene.is_untouched(&run, Exit::Usage, "Run `hostmux help release`");
        assert!(!run.text().contains("planted"), "{}", run.text());
    }
    scene.host.become_user();
    let user = scene.run(RELEASE, &["yes"]);
    assert_ne!(user.exit, Exit::Ok, "{}", user.text());
    scene.is_untouched(&user, user.exit, "needs root");
}

/// Something on the GPUs, or a machine that does not say, takes a second yes. It counts what
/// is there after the first one.
#[test]
fn a_renter_who_is_seen_needs_a_second_yes_that_names_the_risk() {
    type Shows = fn(&SimulatedHost);
    let shows: [(&str, Shows); 3] = [
        ("a process that computes on GPU-00000000", |host| {
            host.set_on_gpus(gpus(&["GPU-00000000"]), Vec::new());
        }),
        ("the container their-run on GPU-00000000", |host| {
            let container = Container {
                id: "0".to_owned(),
                name: "their-run".to_owned(),
                gpus: gpus(&["GPU-00000000", "GPU-00000001"]),
            };
            host.set_on_gpus(BTreeSet::new(), vec![container]);
        }),
        (
            "WHETHER SOMETHING STILL RUNS ON ITS GPUS CANNOT BE TOLD",
            |host| {
                host.break_down("docker");
            },
        ),
    ];
    for (says, shows) in shows {
        for is_late in [false, true] {
            let scene = Scene::new();
            let host = scene.host.clone();
            let mut late: Option<Box<dyn FnOnce()>> = Some(Box::new(move || shows(&host)));
            if !is_late {
                late.take().expect("it is there")();
            }
            let once = Typist {
                is_there: true,
                lines: ["yes".to_owned()].into(),
                meanwhile: late,
                ..Typist::default()
            };
            let run = scene.with(RELEASE, once);
            scene.is_untouched(&run, Exit::Attention, "there was no second yes");
            run.says(says);
            run.says("DOUBLE BOOKING");
            let run = scene.run(RELEASE, &["yes", "no"]);
            scene.is_untouched(&run, Exit::Attention, "there was no second yes");
            let run = scene.run(RELEASE, &["yes", "yes"]);
            assert_eq!(run.exit, Exit::Ok, "{}", run.text());
            assert_eq!(scene.holds(), 0);
        }
    }
}

#[test]
fn a_coordinator_that_cannot_clear_it_is_told() {
    // Its disk is full, so the hold stands.
    let scene = Scene::new();
    scene.world.disk.set_full(true);
    let run = scene.run(RELEASE, &["yes"]);
    assert_eq!(run.exit, Exit::Failed, "{}", run.text());
    run.says("the coordinator did not clear it");
    assert_eq!(scene.holds(), 1);

    // Its answer to the release never comes.
    let scene = Scene::new();
    let answers = Arc::clone(&scene.coordinator);
    scene
        .host
        .set_coordinator(Some(Arc::new(move |method, path, body| {
            let answer = answer(&answers, method, path, body);
            match method {
                "GET" => Ok(answer),
                _ => Err(Silence::Unclear("it did not answer".to_owned())),
            }
        })));
    let run = scene.run(RELEASE, &["yes"]);
    assert_eq!(run.exit, Exit::Failed, "{}", run.text());
    run.says("Whether the hold is cleared cannot be told");
    assert!(!run.text().contains("Nothing was changed"));

    // It is still being granted.
    let scene = Scene::new();
    let answers = Arc::clone(&scene.coordinator);
    scene
        .host
        .set_coordinator(Some(Arc::new(move |method, path, body| {
            let (status, mut answer) = answer(&answers, method, path, body);
            answer["gpus"][0]["holds"][0]["phase"] = json!("pending");
            Ok((status, answer))
        })));
    let run = scene.run(RELEASE, &["yes"]);
    scene.is_untouched(&run, Exit::Attention, "this hold is not granted yet");

    // Nobody is there to clear it.
    let scene = Scene::new();
    scene.host.set_coordinator(None);
    let run = scene.run(RELEASE, &["yes"]);
    scene.is_untouched(&run, Exit::Failed, "Nothing was changed");
    run.says("`systemctl restart hostmux` starts it again, and keeps every hold");
    // Without settings a restart brings none up.
    let whole = scene.host.content();
    let settings = "/etc/hostmux/coordinator.json";
    scene
        .host
        .change(|content| drop(content.items.remove(settings)));
    let run = scene.run(RELEASE, &["yes"]);
    scene.is_untouched(&run, Exit::Failed, "`systemctl stop hostmux`");
    run.says("`hostmux setup` writes it");
    scene.host.change(|content| *content = whole);
    scene.host.change(|content| {
        let service = content.services.get_mut("hostmux").expect("the service");
        service.is_active = false;
    });
    let run = scene.run(RELEASE, &["yes"]);
    scene.is_untouched(&run, Exit::Attention, "the coordinator does not run");
}

/// The release is the one call that changes something. Whatever becomes of it, what is said
/// is true, and the same command can be given again.
#[test]
fn a_release_that_goes_wrong_is_not_said_to_be_done() {
    for fault in FAULTS {
        let scene = Scene::new();
        scene.host.set_fault(0, fault);
        let run = scene.run(RELEASE, &["yes"]);
        assert_eq!(scene.host.calls(), ["ask for release"], "{fault:?}");
        assert_ne!(run.exit, Exit::Ok, "{fault:?}: {}", run.text());
        run.says("Whether the hold is cleared cannot be told");
        scene.host.restart();
        let was_left = scene.holds() == 1;
        let again = scene.run(RELEASE, &["yes"]);
        let expected = if was_left { Exit::Ok } else { Exit::Attention };
        assert_eq!(again.exit, expected, "{fault:?}: {}", again.text());
        assert_eq!(scene.holds(), 0, "{fault:?}");
    }
}
