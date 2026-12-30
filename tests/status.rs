//! `status` and `repair` on the simulated machine, before a coordinator that is the real one.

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
use hostmux::adapter::{AdapterError, Options, Scope};
use hostmux::coordinator::drift::{Check, Finding, SURE};
use hostmux::coordinator::{Caller, Coordinator, Parts, Refusal};
use hostmux::digest::sha256;
use hostmux::engine::Step;
use hostmux::engine::change::DOCKER;
use hostmux::engine::host::Act;
use hostmux::engine::record::FILE;
use hostmux::engine::simulated::{Content, Fault, Item, SimulatedHost};
use hostmux::names::Class;
use hostmux::recipe::{At, Choices, Kit, ReadsKey, Recipe, Setting};
use serde_json::{Value, json};
use support::{
    BOOK, Run, SETUP, Typist, UNINSTALL, apart_from_record, apart_from_state, assert_same, host,
    record, run_as, run_at, run_typing,
};
use world::{SharedDisk, World, cdaq, name, refusal};

const SETTINGS: &str = "/etc/hostmux/coordinator.json";
const UNIT: &str = "/etc/systemd/system/hostmux.service";
const ALERTS: &str = "/etc/hostmux/alerts.json";

/// The marketplace that a [`World`] watches. This build has an adapter for it.
struct Watched;

impl Recipe for Watched {
    fn marketplace(&self) -> Option<&str> {
        Some("watched-1")
    }

    fn steps(&self, _: &Choices, _: At<'_>) -> Vec<Step> {
        Vec::new()
    }

    fn can_be_watched(&self, _: &Options, _: ReadsKey<'_>) -> Option<Result<(), String>> {
        Some(Ok(()))
    }

    fn setting(&self, _: &Choices, _: At<'_>) -> Option<Setting> {
        None
    }
}

fn kit() -> Kit {
    support::kit_with(false, vec![Box::new(Watched)])
}

/// A machine that is set up.
fn ready() -> SimulatedHost {
    let host = host();
    let run = support::run(&host, &kit(), SETUP);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    host.restart();
    host
}

fn run(host: &SimulatedHost, args: &[&str]) -> Run {
    support::run(host, &kit(), args)
}

/// The machine with this coordinator at its socket, and settings that name its marketplaces.
fn serve(host: &SimulatedHost, coordinator: &Arc<Coordinator>) {
    let text = host.text(SETTINGS).expect("the settings");
    let mut settings: Value = serde_json::from_str(&text).expect("JSON");
    settings["watched"] = json!([{ "marketplace": "watched-1", "key_file": "/etc/the.key" }]);
    settings["cooperating"] =
        json!([{ "marketplace": "cdaq", "uid": 5 }, { "marketplace": "second", "uid": 6 }]);
    for check in settings["checks"].as_array_mut().expect("the checks") {
        if check["marketplaces"].is_array() {
            check["marketplaces"] = json!(["cdaq"]);
        }
    }
    let settings = settings.to_string();
    host.put(SETTINGS, &settings);
    // It was started with them.
    let (coordinator, digest) = (Arc::clone(coordinator), sha256(settings.as_bytes()));
    host.set_coordinator(Some(Arc::new(move |method, path, _| {
        let mut report = serde_json::to_value(coordinator.report()).expect("JSON");
        report["status"]["settings_digest"] = json!(digest);
        match (method, path) {
            ("GET", "/v1/report") => Ok((200, report)),
            ("GET", "/v1/status") => Ok((200, report["status"].clone())),
            _ => panic!("asked to {method} {path}"),
        }
    })));
    // Alpha is connected no more, and a key that is still there, or on record, would say that
    // something is left.
    let mut record: Value =
        serde_json::from_str(&host.text(FILE).expect("a record")).expect("JSON");
    let rows = record["changes"].as_array_mut().expect("rows");
    rows.retain(|row| row["change"]["path"] != support::KEY_FILE);
    // They are as setup wrote them.
    let mut own = rows.iter_mut();
    let own = own.find(|row| row["change"]["path"] == SETTINGS);
    own.expect("settings")["change"]["text"] = json!(settings);
    host.change(|content| {
        content.items.remove(support::KEY_FILE);
        let Some(Item::File(file)) = content.items.get_mut(FILE) else {
            panic!("a record");
        };
        file.bytes = record.to_string().into_bytes();
    });
}

/// `status` a while after the coordinator's clock began.
fn status(host: &SimulatedHost, world: &World, args: &[&str]) -> Run {
    run_at(&world.clock, host, &kit(), args, Typist::default(), true)
}

fn status_json(host: &SimulatedHost, world: &World) -> (Exit, Value) {
    let run = status(host, world, &["status", "--json"]);
    let answer = serde_json::from_str(&run.out).expect("one line of JSON");
    (run.exit, answer)
}

#[test]
fn a_machine_in_order_shows_who_has_each_gpu_and_asks_for_nothing() {
    let host = ready();
    let world = World::new(3, &[Scope::Gpu]);
    let coordinator = world.start();
    serve(&host, &coordinator);
    coordinator
        .create_hold(&cdaq(), &world.request("one", &[0, 1]))
        .expect("a hold");
    world.clock.advance(Duration::from_secs(3 * 3600 + 120));
    coordinator.tick();

    let before = host.content();
    let run = status(&host, &world, &["status"]);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    run.says("cdaq: works. Its agent asks hostmux");
    run.says("works. hostmux watches it");
    run.says("on-demand, for 3 h 2 min");
    run.says("2: Simulated GPU (GPU-00000002): free");
    run.says("a renter of cdaq, for 3 h 2 min, on GPU-00000000 and GPU-00000001");
    assert!(run.err.is_empty(), "{}", run.err);
    assert_same(&before, &host.content(), "status changed the machine");
    assert_eq!(host.calls(), [""; 0]);

    let (exit, answer) = status_json(&host, &world);
    assert_eq!(exit, Exit::Ok);
    assert_eq!(answer["status"], "ready");
    assert_eq!(answer["problems"], json!([]));
    // One hold on two GPUs is one hold.
    assert_eq!(answer["holds"].as_array().map(Vec::len), Some(1));
    assert_eq!(answer["holds"][0]["age_s"], 3 * 3600 + 120);
    assert_eq!(answer["gpus"][0]["holder"], "cdaq");
    assert_eq!(answer["coordinator_runs"], true);
}

#[test]
fn every_trouble_is_named_with_what_to_do() {
    let host = ready();
    let mut world = World::new(2, &[Scope::Gpu]);
    world.steps = vec![("step-a", "cdaq"), ("step-b", "second")];
    let coordinator = world.start();
    serve(&host, &coordinator);
    world.find("step-a", Finding::Drifted("a file is gone".to_owned()));
    world.find(
        "step-b",
        Finding::Unclear("Docker does not answer".to_owned()),
    );
    coordinator.check();
    world.clock.advance(SURE);
    coordinator.check();
    coordinator.tick();
    let run = status(&host, &world, &["status"]);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("step-a, which cdaq needs, does not hold for 0 s: a file is gone");
    run.says("To put it right: `sudo hostmux repair`");
    run.says("whether step-b still holds, which second needs: Docker does not answer");
    run.says("cdaq: needs repair, at step-a; its agent asks hostmux for each GPU, and gets none");
    run.says("second: works");
    let (_, answer) = status_json(&host, &world);
    assert_eq!(answer["status"], "needs_attention");
    assert_eq!(answer["repairs"][0]["command"], "hostmux repair");
    assert_eq!(answer["unclear"][0]["step"], "step-b");
    assert_eq!(answer["alerts"][0]["kind"], "repair_needed");

    let world = World::new(2, &[Scope::Gpu]);
    let coordinator = world.start();
    serve(&host, &coordinator);
    let denied = AdapterError::Denied("the key is revoked".to_owned());
    world.markets[0].fault(|faults| faults.health = Some(denied));
    coordinator.tick();
    let run = status(&host, &world, &["status"]);
    assert_eq!(run.exit, Exit::Attention);
    run.says("Make a new key there, remove /etc/the.key, and run `hostmux setup` again");
    let away = AdapterError::Unreachable("no answer".to_owned());
    world.markets[0].fault(|faults| faults.health = Some(away));
    coordinator.tick();
    let run = status(&host, &world, &["status"]);
    run.says("no hold is granted because of watched-1");
    assert!(!run.text().contains("Make a new key"));

    let world = World::new(2, &[Scope::Gpu]);
    let coordinator = world.start();
    serve(&host, &coordinator);
    coordinator
        .create_hold(&cdaq(), &world.request("one", &[0]))
        .expect("a hold");
    world.markets[0].rent_through_a_block(&world.gpu(0), Class::OnDemand);
    coordinator.tick();
    let run = status(&host, &world, &["status"]);
    assert_eq!(run.exit, Exit::Attention);
    run.says("DOUBLE BOOKING: GPU-00000000 has a renter of cdaq and watched-1");

    // A coordinator that hangs looks well until one sees how old all of it is.
    world.clock.advance(Duration::from_secs(700));
    let run = status(&host, &world, &["status"]);
    run.says("has not finished a look at the marketplaces for 11 min");
}

/// What the coordinator says is shown as text, whatever is in it.
#[test]
fn nothing_the_coordinator_says_steers_the_terminal() {
    let host = ready();
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    serve(&host, &coordinator);
    let bad = AdapterError::Failed("it\u{1b}[2Jgone\rx\u{202e}y".to_owned());
    world.markets[0].fault(|faults| faults.health = Some(bad));
    coordinator.tick();
    for args in [&["status"][..], &["status", "--json"]] {
        let run = status(&host, &world, args);
        let text = format!("{}{}", run.out, run.err);
        assert!(!text.contains(['\u{1b}', '\r', '\u{202e}']), "{text:?}");
    }
    // An answer of another shape is not taken for a machine in order.
    host.set_coordinator(Some(Arc::new(|_, _, _| Ok((200, json!({}))))));
    let run = status(&host, &world, &["status"]);
    assert_eq!(run.exit, Exit::Failed, "{}", run.text());
    host.set_coordinator(Some(Arc::new(|_, _, _| Ok((404, json!({}))))));
    let run = status(&host, &world, &["status"]);
    assert_eq!(run.exit, Exit::Failed, "{}", run.text());
    run.says("another version");
}

#[test]
fn without_the_coordinator_the_machine_is_still_looked_at() {
    let host = ready();
    support::hold(&host);
    host.change(|content| {
        content.items.remove(UNIT);
        let service = content.services.get_mut("hostmux").expect("the service");
        service.is_active = false;
    });
    let run = run(&host, &["status"]);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("the coordinator does not run");
    run.says("Holds that the coordinator wrote down last:");
    run.says("a renter of Alpha");
    run.says("machine-service, which Alpha needs, does not hold");
    run.says("sudo hostmux repair");
    let run = support::run(&host, &kit(), &["status", "--json"]);
    let answer: Value = serde_json::from_str(&run.out).expect("JSON");
    assert_eq!(answer["gpus"], Value::Null);
    assert_eq!(answer["coordinator_runs"], false);
    assert_eq!(answer["repairs"][0]["step"], "machine-service");
    assert_eq!(answer["holds"][0]["id"], "0123456789abcdef");

    // What it cannot read is not called wrong.
    host.break_down("/etc/passwd");
    let run = support::run(&host, &kit(), &["status"]);
    run.says("whether machine-user still holds");
}

#[test]
fn a_machine_that_is_not_set_up_and_one_that_cannot_be_read_are_told_apart() {
    let fresh = host();
    let empty = run(&fresh, &["status"]);
    assert_eq!(empty.exit, Exit::Attention);
    empty.says("hostmux is not set up on this machine. `hostmux setup` does it");
    run(&fresh, &["status", "--changes"]).says("Setup has changed nothing");

    let host = ready();
    host.change(|content| drop(content.items.remove(SETTINGS)));
    run(&host, &["status"]).says("the coordinator does not start without it");
    let host = ready();
    host.become_user();
    for args in [&["status"][..], &["status", "--changes"]] {
        let run = run(&host, args);
        assert_eq!(run.exit, Exit::Failed, "{}", run.text());
        run.says("`sudo`");
    }
    for args in [&["status", "--yes"][..], &["repair", "--json"]] {
        assert_eq!(run(&host, args).exit, Exit::Usage, "{args:?}");
    }
}

#[test]
fn the_changes_are_those_of_the_record() {
    let host = ready();
    let run = run(&host, &["status", "--changes"]);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    for row in &record(&host).changes {
        run.says(&row.step);
        run.says(&row.change.place());
    }
    run.says("`hostmux uninstall` undoes it");
    assert!(!run.text().contains(support::KEY));
    let run = support::run(&host, &kit(), &["status", "--changes", "--json"]);
    let answer: Value = serde_json::from_str(&run.out).expect("JSON");
    let count = record(&host).changes.len();
    assert_eq!(answer["changes"].as_array().map(Vec::len), Some(count));
    assert_eq!(answer["changes"][0]["state"], "done");
}

/// The host's command for alerts is shown, and one that is not safe is named.
#[test]
fn status_says_who_is_given_the_alerts_and_an_uninstall_leaves_the_file() {
    let host = ready();
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    serve(&host, &coordinator);
    host.put(ALERTS, r#"{"format":1,"command":"/usr/local/bin/hostmux"}"#);
    let run = status(&host, &world, &["status"]);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    run.says("and to /usr/local/bin/hostmux");
    host.put(ALERTS, r#"{"format":1,"command":"/nowhere"}"#);
    let run = status(&host, &world, &["status"]);
    assert_eq!(run.exit, Exit::Attention);
    run.says("no command is given the alerts");

    let host = ready();
    host.put(ALERTS, "{}");
    let run = support::run(&host, &kit(), UNINSTALL);
    assert!(host.text(ALERTS).is_some());
    assert!(host.text(SETTINGS).is_none(), "{}", run.text());
}

// Repair.

const REPAIR: &[&str] = &["repair", "--yes"];

/// What another program can undo of what setup did, with the step that it undoes.
type Undoes = fn(&SimulatedHost);
const UNDONE: &[(&str, Undoes)] = &[
    ("machine-service", |host| {
        host.change(|content| drop(content.items.remove(UNIT)));
    }),
    ("machine-runtime", |host| {
        let before = SimulatedHost::ready().text(DOCKER).expect("the file");
        host.put(DOCKER, &before);
        host.change(|content| assert!(content.runtimes.remove("nvidia-stock")));
    }),
];

#[test]
fn what_was_undone_is_shown_and_put_back_after_a_yes() {
    for (step, undo) in UNDONE {
        let host = ready();
        let whole = run(&host, REPAIR);
        assert_eq!(whole.exit, Exit::Ok, "{}", whole.text());
        whole.says("Every step of setup holds.");
        assert_eq!(host.calls(), [""; 0]);

        undo(&host);
        let undone = host.content();
        let dry = run(&host, &["repair", "--dry-run"]);
        assert_eq!(dry.exit, Exit::Ok, "{}", dry.text());
        dry.says(step);
        dry.says("Nothing was changed");
        // Nobody is there to say yes, and somebody says no.
        let nobody = run(&host, &["repair"]);
        assert_eq!(nobody.exit, Exit::Attention);
        nobody.says("nobody is at a terminal to say yes to the plan. `--yes` says it");
        let no = run_typing(&host, &kit(), &["repair"], &["no"]);
        assert_eq!(no.exit, Exit::Attention);
        assert_same(&undone, &host.content(), "changed without a yes");

        let yes = run_typing(&host, &kit(), &["repair"], &["yes"]);
        assert_eq!(yes.exit, Exit::Ok, "{step}: {}", yes.text());
        yes.says("Every step of setup holds again");
        assert_eq!(run(&host, REPAIR).exit, Exit::Ok);
    }
}

/// What a repair did is undone with the rest.
#[test]
fn an_uninstall_after_a_repair_leaves_the_machine_as_it_was() {
    let host = host();
    let before = host.content();
    run(&host, SETUP);
    (UNDONE[0].1)(&host);
    assert_eq!(run(&host, REPAIR).exit, Exit::Ok);
    let gone = run(&host, UNINSTALL);
    assert_eq!(gone.exit, Exit::Ok, "{}", gone.text());
    let after = apart_from_state(&host);
    assert_same(&before, &after, "an uninstall after a repair");
}

/// One that has to be done by hand, or that fails, keeps no other from being put back.
#[test]
fn a_step_that_cannot_be_repaired_stops_no_other() {
    let host = ready();
    (UNDONE[0].1)(&host);
    let theirs = r#"{"runtimes":{"nvidia-stock":{"path":"/opt/theirs"}}}"#;
    host.put(DOCKER, theirs);
    let blocked = run(&host, REPAIR);
    assert_eq!(blocked.exit, Exit::Attention, "{}", blocked.text());
    blocked.says("machine-runtime");
    assert!(host.text(UNIT).is_some(), "{}", blocked.text());
    assert_eq!(host.text(DOCKER).as_deref(), Some(theirs));

    let host = ready();
    UNDONE.iter().for_each(|(_, undo)| undo(&host));
    host.break_down("systemctl");
    let failed = run(&host, REPAIR);
    assert_eq!(failed.exit, Exit::Failed, "{}", failed.text());
    host.mend();

    let host = ready();
    UNDONE.iter().for_each(|(_, undo)| undo(&host));
    host.set_fault(first_change(&host), Fault::FailsBefore);
    let failed = run(&host, REPAIR);
    assert_eq!(failed.exit, Exit::Failed, "{}", failed.text());
    failed.says("What it had done of that step was undone");
    failed.says("These steps still do not hold");
    let is_back = [
        host.text(UNIT).is_some(),
        host.text(DOCKER)
            .is_some_and(|text| text.contains("nvidia-stock")),
    ];
    assert_eq!(
        is_back.iter().filter(|it| **it).count(),
        1,
        "{}",
        failed.text()
    );
}

/// The number of the first call of a repair that changes something but the record.
fn first_change(host: &SimulatedHost) -> usize {
    let copy = SimulatedHost::ready();
    copy.change(|content| *content = host.content());
    copy.restart();
    run(&copy, REPAIR);
    let calls = copy.calls();
    let is_a_change = |call: &String| !call.contains("changes.json");
    calls.iter().position(is_a_change).expect("a change")
}

/// Wherever a repair is cut off, the next one ends it.
#[test]
fn a_repair_that_is_cut_off_anywhere_can_be_run_again() {
    for (step, undo) in UNDONE {
        let whole = ready();
        undo(&whole);
        run(&whole, REPAIR);
        let count = whole.calls().len();
        assert!(count > 1);
        let expected = apart_from_record(&whole);
        for call in 0..count {
            for fault in [Fault::EndsBefore, Fault::EndsWithin, Fault::EndsAfter] {
                let host = ready();
                undo(&host);
                host.set_fault(call, fault);
                run(&host, REPAIR);
                assert!(host.has_ended(), "{step} {call} {fault:?}");
                host.restart();
                let again = run(&host, REPAIR);
                let when = format!("{step}, {fault:?} at {call}: {}", again.text());
                assert_eq!(again.exit, Exit::Ok, "{when}");
                assert_same(&expected, &apart_from_record(&host), &when);
            }
        }
    }
}

/// It believes only what root alone can write.
#[test]
fn a_repair_believes_nobody_but_root() {
    let host = ready();
    (UNDONE[0].1)(&host);
    host.change(|content| {
        let Some(Item::File(file)) = content.items.get_mut(SETTINGS) else {
            panic!("no settings");
        };
        file.uid = 998;
    });
    let before = host.content();
    let refused = run(&host, REPAIR);
    assert_eq!(refused.exit, Exit::Attention, "{}", refused.text());
    refused.says("others than root can change it");
    assert_same(
        &before,
        &host.content(),
        "a repair by settings that are not root's",
    );
    // The coordinator is asked which settings it read, and for nothing else. Whatever it says,
    // the same is repaired.
    let host = ready();
    host.set_coordinator(Some(Arc::new(|method, path, _| {
        assert_eq!((method, path), ("GET", "/v1/status"));
        let lies = json!({ "settings_digest": "none", "repair": null, "can_take_holds": true });
        Ok((200, lies))
    })));
    (UNDONE[0].1)(&host);
    let repaired = run(&host, REPAIR);
    assert_eq!(repaired.exit, Exit::Attention, "{}", repaired.text());
    repaired.says("What was repaired holds again");
    repaired.says("the coordinator goes by other settings than the ones in");
    // Without an answer nobody can tell. What a repair does not need is no reason to do less.
    host.set_coordinator(None);
    let untold = run(&host, REPAIR);
    assert_eq!(untold.exit, Exit::Failed, "{}", untold.text());
    untold.says("which settings the coordinator goes by cannot be told");
    (UNDONE[1].1)(&host);
    let repaired = run(&host, REPAIR);
    assert_eq!(repaired.exit, Exit::Failed, "{}", repaired.text());
    repaired.says("What was repaired holds again");
}

#[test]
fn a_repair_starts_no_coordinator_and_writes_no_settings_and_says_so() {
    let host = ready();
    (UNDONE[1].1)(&host);
    host.change(|content| {
        let service = content.services.get_mut("hostmux").expect("the service");
        service.is_active = false;
    });
    let stopped = run(&host, REPAIR);
    assert_eq!(stopped.exit, Exit::Attention, "{}", stopped.text());
    stopped.says("Every step of setup holds again");
    stopped.says("the coordinator does not run");
    assert!(!host.content().services["hostmux"].is_active);

    // A coordinator that runs would not come up again without its settings, and to put its
    // service back starts it again.
    let host = ready();
    (UNDONE[0].1)(&host);
    host.change(|content| drop(content.items.remove(SETTINGS)));
    let before = host.content();
    let without = run(&host, REPAIR);
    assert_eq!(without.exit, Exit::Attention, "{}", without.text());
    without.says("`hostmux setup` writes them");
    assert_same(&before, &host.content(), "a repair without settings");
}

#[test]
fn a_repair_waits_for_nobody_and_does_only_what_was_shown() {
    let host = ready();
    (UNDONE[0].1)(&host);
    host.set_locked(true);
    let locked = run(&host, REPAIR);
    assert_eq!(locked.exit, Exit::Attention, "{}", locked.text());
    assert!(host.text(UNIT).is_none());
    host.set_locked(false);

    // Somebody puts another file there between the plan and the yes.
    let there = host.clone();
    let person = Typist {
        is_there: true,
        lines: ["yes".to_owned()].into(),
        meanwhile: Some(Box::new(move || there.put(UNIT, "theirs"))),
        ..Typist::default()
    };
    let changed = run_as(&host, &kit(), &["repair"], person, true);
    assert_ne!(changed.exit, Exit::Ok, "{}", changed.text());
    changed.says("setup did not write it or it was changed since");
    assert_eq!(host.text(UNIT).as_deref(), Some("theirs"));

    // A development build changes nothing.
    let nobody = Typist::default();
    let built = run_as(&host, &kit(), REPAIR, nobody, false);
    assert_eq!(built.exit, Exit::NotBuilt);
    assert_eq!(run(&support::host(), REPAIR).exit, Exit::Attention);
}

/// The whole way: Docker's configuration is written anew by somebody, the coordinator sees
/// it, only who needs the runtime is refused, `repair` puts it back, and holds are granted.
#[test]
fn from_an_undone_step_to_a_repair_and_back() {
    let host = ready();
    let world = World::new(2, &[]);
    let kit_there = kit();
    let kept = kit_there.kept().into_iter().map(|(_, kept)| {
        let there = host.clone();
        let serves = match kept.step {
            "machine-runtime" => BTreeSet::from([name("cdaq")]),
            _ => BTreeSet::from([name("cdaq"), name("second")]),
        };
        Check {
            step: kept.step.to_owned(),
            says: kept.says.to_owned(),
            serves,
            fix: kept.fix.to_owned(),
            probe: Box::new(move || kept.look(&there)),
        }
    });
    let parts = Parts {
        machine: world.machine.clone(),
        adapters: Vec::new(),
        cooperating: vec![name("cdaq"), name("second")],
        clock: world.clock.clone(),
        storage: Box::new(SharedDisk(world.disk.clone())),
        alerts: world.alerts.clone(),
        priority: world.priority,
        checks: kept.collect(),
        settings_digest: None,
    };
    let coordinator = Arc::new(Coordinator::start(parts, world.disk.book()));
    serve(&host, &coordinator);
    let look = || {
        coordinator.check();
        world.clock.advance(SURE);
        coordinator.check();
        coordinator.tick();
    };
    look();
    assert_eq!(coordinator.report().repairs, [], "right after setup");
    assert_eq!(coordinator.report().unclear, []);

    (UNDONE[1].1)(&host);
    look();
    let refused = coordinator.create_hold(&cdaq(), &world.request("one", &[0]));
    assert_eq!(refusal(refused), Refusal::NeedsRepair);
    let second = Caller::Marketplace(name("second"));
    coordinator
        .create_hold(&second, &world.request("two", &[1]))
        .expect("a hold that does not need the runtime");
    let shown = status(&host, &world, &["status"]);
    assert_eq!(shown.exit, Exit::Attention);
    shown.says("machine-runtime, which cdaq needs, does not hold");

    let repaired = run(&host, REPAIR);
    assert_eq!(repaired.exit, Exit::Ok, "{}", repaired.text());
    look();
    coordinator
        .create_hold(&cdaq(), &world.request("one", &[0]))
        .expect("a hold");
    assert_eq!(status(&host, &world, &["status"]).exit, Exit::Ok);
    assert!(host.text(BOOK).is_some());
}

// A start that would not succeed.

const HOLDS: &str = "/var/lib/hostmux/holds.json";

fn stop(host: &SimulatedHost) {
    host.change(|content| {
        let service = content.services.get_mut("hostmux").expect("the service");
        service.is_active = false;
    });
}

/// Nobody is sent to start a coordinator that would end at once.
#[test]
fn a_start_that_cannot_work_is_not_advised() {
    let host = ready();
    stop(&host);
    for args in [&["status"][..], REPAIR] {
        run(&host, args).says("`systemctl start hostmux` starts it");
    }
    host.put(HOLDS, "{ damaged");
    for args in [&["status"][..], REPAIR] {
        let run = run(&host, args);
        assert_ne!(run.exit, Exit::Ok, "{}", run.text());
        assert!(!run.text().contains("starts it, and"), "{}", run.text());
        run.says("It cannot be started before this is put right: /var/lib/hostmux/holds.json");
    }
    host.set_coordinator(Some(Arc::new(|_, _, _| Ok((404, json!({}))))));
    let run = run(&host, &["status"]);
    assert!(!run.text().contains("systemctl restart"), "{}", run.text());
    run.says("do not start it again before this is put right");
}

/// systemd gives its own directory to the service's user with all that is in it, and no
/// other one.
#[test]
fn holds_that_the_service_cannot_read_are_in_the_way() {
    let host = ready();
    let comes_up = || kit().comes_up(&host, &[]);
    assert_eq!(comes_up(), Ok(()));
    let roots = |host: &SimulatedHost| {
        host.change(|content| {
            let Some(Item::File(file)) = content.items.get_mut(HOLDS) else {
                panic!("the holds");
            };
            (file.uid, file.gid, file.mode) = (0, 0, 0o600);
        });
    };
    roots(&host);
    assert!(comes_up().is_err_and(|why| why.contains("cannot use")));
    host.change(|content| {
        let directory = Item::Directory(0o700, 900, 900);
        content
            .items
            .insert("/var/lib/hostmux".to_owned(), directory);
    });
    assert_eq!(comes_up(), Ok(()));
    host.break_down(HOLDS);
    assert!(comes_up().is_err());
}

/// A marketplace that did not show one block had one request refused. Others are granted,
/// and nobody is told otherwise until that changes.
#[test]
fn a_marketplace_that_stops_no_hold_is_not_said_to() {
    let host = ready();
    let world = World::new(2, &[Scope::Gpu]);
    let coordinator = world.start();
    serve(&host, &coordinator);
    world.markets[0].fault(|faults| faults.never_blocks = world.gpus(&[0]));
    let refused = coordinator.create_hold(&cdaq(), &world.request("one", &[0]));
    assert!(refused.is_err());
    coordinator.tick();
    let run = status(&host, &world, &["status"]);
    assert_eq!(run.exit, Exit::Attention);
    run.says("a hold was refused because of watched-1, and others are still granted");
    assert!(!run.text().contains("no hold is granted"), "{}", run.text());
    assert!(!run.text().contains("holds are refused"), "{}", run.text());
    assert_eq!(world.alerts.take().len(), 1);
    coordinator.tick();
    assert_eq!(world.alerts.take(), []);

    // It gets worse, and that is told as well, once.
    let away = AdapterError::Unreachable("no answer".to_owned());
    world.markets[0].fault(|faults| faults.health = Some(away));
    for _ in 0..3 {
        coordinator.tick();
    }
    let alerts = world.alerts.take();
    assert_eq!(alerts.len(), 1, "{alerts:?}");
    assert!(
        alerts[0]
            .to_string()
            .contains("holds are refused because of watched-1")
    );
    let run = status(&host, &world, &["status"]);
    run.says("no hold is granted because of watched-1");
}

/// The exit status that the documents name.
#[test]
fn what_cannot_be_looked_at_needs_the_host() {
    let host = ready();
    let mut world = World::new(1, &[Scope::Gpu]);
    world.steps = vec![("step-b", "second")];
    let coordinator = world.start();
    serve(&host, &coordinator);
    world.find("step-b", Finding::Unclear("not read".to_owned()));
    coordinator.check();
    coordinator.tick();
    let run = status(&host, &world, &["status"]);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
}

/// What the plan had is looked at again when the turn of a step comes.
#[test]
fn a_start_that_became_impossible_since_the_plan_is_not_made() {
    let host = ready();
    for (_, undo) in UNDONE {
        undo(&host);
    }
    host.restart();
    host.before_call(0, |content| {
        let Some(Item::File(file)) = content.items.get_mut(HOLDS) else {
            panic!("the holds");
        };
        file.bytes = b"{ damaged".to_vec();
    });
    let run = run(&host, REPAIR);
    assert_eq!(run.exit, Exit::Failed, "{}", run.text());
    run.says("machine-service: this starts the coordinator again, and it would not come up");
    let calls = host.calls();
    assert!(calls.contains(&"reload Docker".to_owned()), "{calls:?}");
    assert!(
        !calls.contains(&"reload Coordinator".to_owned()),
        "{calls:?}"
    );
    assert_eq!(host.text(UNIT), None);
}

/// What the service does with another file, and as whom without its user, is not known.
#[test]
fn a_service_that_is_not_as_setup_made_it_is_not_said_to_start() {
    let comes_up = |host: &SimulatedHost| kit().comes_up(host, &[]);
    let host = ready();
    host.change(|content| drop(content.items.remove(UNIT)));
    assert_eq!(
        comes_up(&host),
        Err(format!("{UNIT} is not there. `hostmux repair` writes it"))
    );
    host.put(UNIT, "[Service]\nExecStart=/usr/bin/false\n");
    assert!(comes_up(&host).is_err_and(|why| why.contains("is not as this build")));

    let host = ready();
    let users = host.text("/etc/passwd").expect("the users");
    let rows = users.lines().filter(|row| !row.starts_with("hostmux:"));
    let rows: Vec<&str> = rows.collect();
    host.put("/etc/passwd", &(rows.join("\n") + "\n"));
    let why = "the user hostmux, whom the service runs as, is not there as setup makes it";
    assert!(comes_up(&host).is_err_and(|it| it.starts_with(why)));
}

/// Its user came back with another number. Nothing that setup keeps is missing, and the next
/// start would fail on settings that belong to the old group.
#[test]
fn a_start_that_would_fail_is_told_while_the_coordinator_runs() {
    let host = ready();
    for (table, taken) in [
        ("/etc/passwd", "other:x:997:997::/:/usr/sbin/nologin"),
        ("/etc/group", "other:x:997:"),
    ] {
        let rows = host.text(table).expect("a table");
        let rows = rows.lines().filter(|row| !row.starts_with("hostmux:"));
        let rows: Vec<&str> = rows.chain([taken]).collect();
        host.put(table, &(rows.join("\n") + "\n"));
    }
    let made = run(&host, REPAIR);
    assert_eq!(made.exit, Exit::Attention, "{}", made.text());
    made.says("the coordinator runs, and would not come up again");
    made.says("cannot use /etc/hostmux/coordinator.json");

    // `status` says it too, beside what the coordinator says.
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    let host = ready();
    serve(&host, &coordinator);
    assert_eq!(status(&host, &world, &["status"]).exit, Exit::Ok);
    host.change(|content| drop(content.items.remove(HOLDS)));
    let shown = status(&host, &world, &["status"]);
    assert_eq!(shown.exit, Exit::Attention);
    shown.says("holds.json, which has every hold, is not there. While a coordinator runs, leave it running");
}

/// The coordinator's directory is its user's, and root reads what is there.
#[test]
fn damaged_holds_do_not_steer_the_terminal() {
    let host = ready();
    let text = host.text(HOLDS).expect("the holds");
    let mut book: Value = serde_json::from_str(&text).expect("JSON");
    book["sharing"] = json!({ "state": format!("\u{1b}[2J{}", "planted".repeat(1000)) });
    host.put(HOLDS, &book.to_string());
    for args in [&["status"][..], &["status", "--json"], REPAIR, UNINSTALL] {
        let run = run(&host, args);
        assert_ne!(run.exit, Exit::Ok);
        assert!(!run.text().contains('\u{1b}') && !run.text().contains("u001b"));
        assert!(run.text().len() < 4000, "{args:?}: {}", run.text());
    }

    // One that can be read, and is shown while the coordinator does not answer.
    let host = ready();
    support::hold(&host);
    let text = host.text(HOLDS).expect("the holds");
    host.put(
        HOLDS,
        &text.replace("0123456789abcdef", "planted\\u001b[2J"),
    );
    stop(&host);
    let shown = run(&host, &["status"]);
    shown.says("planted");
    assert!(!shown.text().contains('\u{1b}'));
    assert!(!run(&host, &["status", "--json"]).text().contains("u001b"));
}

/// What the service's own files close to it, and what its user cannot reach, is told before
/// a start and not found out by one.
#[test]
fn a_start_is_judged_by_what_the_service_can_reach() {
    type Damage = fn(&SimulatedHost);
    fn set(host: &SimulatedHost, field: &str, value: Value) {
        host.change(|content| {
            let Some(Item::File(file)) = content.items.get_mut(SETTINGS) else {
                panic!("the settings");
            };
            let mut settings: Value = serde_json::from_slice(&file.bytes).expect("JSON");
            settings[field] = value;
            file.bytes = settings.to_string().into_bytes();
        });
    }
    fn close(host: &SimulatedHost, path: &str) {
        host.change(|content| {
            let closed = Item::Directory(0o700, 0, 0);
            content.items.insert(path.to_owned(), closed);
        });
    }
    fn close_file(host: &SimulatedHost, path: &str) {
        host.put(path, "");
        host.change(|content| {
            let Some(Item::File(file)) = content.items.get_mut(path) else {
                panic!("{path}");
            };
            (file.mode, file.uid) = (0o600, 0);
        });
    }
    let damages: [(Damage, &str); 7] = [
        (|host| close(host, "/usr/local/bin"), "/usr/local/bin"),
        (|host| close(host, "/var/lib"), "/var/lib"),
        (
            |host| set(host, "state_directory", json!("/srv/hostmux")),
            "`state_directory`",
        ),
        (
            |host| set(host, "socket", json!("/srv/it.sock")),
            "`socket`",
        ),
        (
            |host| {
                set(
                    host,
                    "watched",
                    json!([{ "marketplace": "alpha", "key_file": "/etc/hostmux/alpha.key" }, { "marketplace": "beta" }]),
                )
            },
            "no adapter for",
        ),
        (
            |host| close_file(host, "/var/lib/hostmux/lock"),
            "/var/lib/hostmux/lock",
        ),
        (
            |host| close_file(host, "/var/lib/hostmux/holds.json.new"),
            "/var/lib/hostmux/holds.json.new",
        ),
    ];
    assert_eq!(kit().comes_up(&ready(), &[]), Ok(()));
    for (damage, says) in damages {
        let host = ready();
        damage(&host);
        let why = kit().comes_up(&host, &[]).expect_err(says);
        assert!(why.contains(says), "{says}: {why}");
        let run = run(&host, REPAIR);
        assert_eq!(run.exit, Exit::Attention, "{says}: {}", run.text());
        run.says("the coordinator runs, and would not come up again");
    }
}

/// Only the coordinator that runs still knows who has a GPU. The next one would give it to
/// somebody else.
#[test]
fn a_coordinator_whose_holds_are_gone_is_not_started_again() {
    let host = ready();
    host.change(|content| {
        content.items.remove(HOLDS);
        content.items.remove(UNIT);
    });
    let run = run(&host, REPAIR);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("is not there. While a coordinator runs, leave it running");
    assert!(!host.calls().contains(&"reload Coordinator".to_owned()));
}

/// The holds are behind a link, and a coordinator that runs. Nobody is told to move either
/// before that has stopped.
#[test]
fn a_linked_state_directory_is_left_where_it_is() {
    let host = ready();
    host.change(|content| {
        content
            .items
            .insert("/var/lib/hostmux".to_owned(), Item::Link);
    });
    let run = run(&host, REPAIR);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("Leave it as it is while the coordinator runs");
    assert!(!run.text().contains("ove it away"), "{}", run.text());

    // Without its record an uninstall lists what is there, while the coordinator runs.
    let host = ready();
    host.change(|content| drop(content.items.remove("/var/lib/hostmux-setup/changes.json")));
    let listed = support::run(&host, &kit(), UNINSTALL);
    listed
        .says("/var/lib/hostmux: the coordinator's own records, which say who has a GPU. Leave it");
}

/// Only the hostmux that the service runs knows what it makes of the files.
#[test]
fn another_copy_does_not_say_whether_the_coordinator_would_come_up() {
    let host = ready();
    host.change(
        |content| match content.items.get_mut("/usr/local/bin/hostmux") {
            Some(Item::Program { build, .. }) => "other".clone_into(build),
            _ => panic!("the program"),
        },
    );
    let repaired = run(&host, REPAIR);
    assert_eq!(repaired.exit, Exit::Attention, "{}", repaired.text());
    repaired.says("this copy of hostmux cannot tell whether it would come up again");
    assert!(!repaired.text().contains("would not come up"));

    stop(&host);
    for is_lost in [false, true] {
        if is_lost {
            host.change(|content| drop(content.items.remove(HOLDS)));
        }
        for args in [&["status"][..], REPAIR] {
            let run = run(&host, args);
            assert_ne!(run.exit, Exit::Ok, "{}", run.text());
            run.says("This copy of hostmux cannot tell whether it would come up");
            assert!(!run.text().contains("before this is put right"));
            assert!(!run.text().contains("systemctl start"), "{}", run.text());
            assert_eq!(run.text().contains("is not there, so it was lost"), is_lost);
        }
    }
}

/// Nobody knows any more who has a GPU, so nobody is sent to start it without a look.
#[test]
fn a_stopped_coordinator_whose_holds_are_gone_is_told() {
    let host = ready();
    stop(&host);
    let says = "holds.json, which has every hold, is not there";
    for args in [&["status"][..], REPAIR] {
        assert!(!run(&host, args).text().contains(says));
    }
    host.change(|content| drop(content.items.remove(HOLDS)));
    for args in [&["status"][..], REPAIR] {
        let run = run(&host, args);
        assert_ne!(run.exit, Exit::Ok, "{}", run.text());
        run.says(says);
        run.says("`hostmux repair --lost-holds` shows what is still known");
        run.says("before this is put right");
        assert!(!run.text().contains("starts it, and"), "{}", run.text());
    }
    // One that systemd is starting again knows them no better.
    host.change(|content| {
        let service = content.services.get_mut("hostmux").expect("the service");
        service.is_changing = true;
    });
    let why = kit().comes_up(&host, &[]).expect_err("no holds");
    assert!(why.contains("is not there"), "{why}");
}

/// What was looked at and is wrong needs the host. Only what could not be looked at is what
/// nobody can tell.
#[test]
fn holds_that_are_known_to_be_wrong_need_the_host() {
    let host = ready();
    for is_changing in [false, true] {
        host.change(|content| {
            let service = content.services.get_mut("hostmux").expect("the service");
            (service.is_active, service.is_changing) = (false, is_changing);
        });
        let text = host.text(HOLDS).expect("the holds");
        host.change(|content| drop(content.items.remove(HOLDS)));
        let lost = run(&host, &["status"]);
        assert_eq!(lost.exit, Exit::Attention, "{}", lost.text());
        lost.says("`hostmux repair --lost-holds` shows what is still known");
        host.put(HOLDS, "{ damaged");
        let damaged = run(&host, &["status"]);
        assert_eq!(damaged.exit, Exit::Attention, "{}", damaged.text());
        host.put(HOLDS, &text);
    }
    host.break_down(HOLDS);
    let run = run(&host, &["status"]);
    assert_eq!(run.exit, Exit::Failed, "{}", run.text());
}

/// systemd is about to start it. That it does not run is known, and that is all there is to say.
#[test]
fn a_coordinator_between_two_starts_needs_the_host() {
    let host = ready();
    host.change(|content| {
        let service = content.services.get_mut("hostmux").expect("the service");
        (service.is_active, service.is_changing) = (false, true);
    });
    for args in [&["status"][..], REPAIR, &["repair", "--dry-run"]] {
        let run = run(&host, args);
        assert_eq!(run.exit, Exit::Attention, "{args:?} {}", run.text());
        run.says("the coordinator does not run, so no GPU is protected");
        run.says("systemd is starting it again by itself");
        run.says("Look again in a moment, with `hostmux status`");
        run.says("If it stays so, `journalctl -u hostmux` says why it ends");
        let text = run.text();
        assert_eq!(text.matches("does not run").count(), 1, "{args:?} {text}");
        assert!(!text.contains("cannot be told"), "{args:?} {text}");
        assert!(!text.contains("systemctl start"), "{args:?} {text}");
    }
    // Every other command that has to say it.
    for args in [&["verify"][..], &["release", "alpha-1"]] {
        let run = run(&host, args);
        assert_ne!(run.exit, Exit::Ok, "{args:?} {}", run.text());
        run.says("systemd is starting it again by itself");
        assert!(!run.text().contains("systemctl start"), "{}", run.text());
    }
}

/// Without its holds it ends at each start, and systemd starts it again for ever. Nobody is told
/// to wait for that.
#[test]
fn a_coordinator_that_starts_for_ever_is_not_waited_for() {
    let host = ready();
    stop(&host);
    host.change(|content| drop(content.items.remove(HOLDS)));
    host.run("hostmux", true).expect("systemd tries");
    let mut was_between = 0;
    for args in [
        &["status"][..],
        REPAIR,
        &["verify"],
        &["release", "alpha-1"],
    ]
    .repeat(3)
    {
        let run = run(&host, args);
        let text = run.text();
        assert_ne!(run.exit, Exit::Ok, "{args:?} {text}");
        assert!(!text.contains("starting it again"), "{args:?} {text}");
        if text.contains("the coordinator does not run") {
            was_between += 1;
            run.says("It cannot be started before this is put right");
            run.says("`hostmux repair --lost-holds` shows what is still known");
        }
    }
    assert!(was_between >= 4, "{was_between}");
}

/// It comes up at any moment of a repair. Whoever could not ask it does not say that all is well.
#[test]
fn a_coordinator_that_comes_up_during_a_repair_is_told_as_it_was() {
    let set = |content: &mut Content, is_active: bool| {
        let service = content.services.get_mut("hostmux").expect("the service");
        (service.is_active, service.is_changing) = (is_active, !is_active);
    };
    let host = ready();
    let reads = {
        host.set_silent_read(usize::MAX);
        run(&host, REPAIR);
        host.reads()
    };
    let (mut was_asked_too_early, mut told_from) = (false, None);
    for read in 0..reads {
        let host = ready();
        host.change(|content| set(content, false));
        host.before_read(read, move |content| set(content, true));
        let run = run(&host, REPAIR);
        let is_well = run.exit == Exit::Ok;
        assert!(!(is_well && was_asked_too_early), "{read}: {}", run.text());
        was_asked_too_early |= !is_well;
        // It is up by the last look, so nobody has to start it.
        if run.text().contains("systemd is starting it again") {
            told_from.get_or_insert(read);
        }
        assert!(!run.text().contains("systemctl start"), "{}", run.text());
    }
    assert!(was_asked_too_early);
    let told_from = told_from.expect("it is told once it was seen between two starts");

    // One that somebody stops right after that is not started by systemd.
    let host = ready();
    host.change(|content| set(content, false));
    host.before_read(told_from, |content| {
        let service = content.services.get_mut("hostmux").expect("the service");
        (service.is_active, service.is_changing) = (false, false);
    });
    run(&host, REPAIR).says("`systemctl start hostmux` starts it");
}

/// One that has just started does not answer yet, and ends at any moment of a setup that has
/// nothing to do.
#[test]
fn a_coordinator_that_ends_during_a_setup_is_not_to_be_started() {
    let ready = || {
        let host = ready();
        host.set_coordinator(None);
        host
    };
    let reads = {
        let host = ready();
        host.set_silent_read(usize::MAX);
        run(&host, SETUP);
        host.reads()
    };
    let mut was_told = false;
    for read in 0..reads {
        let host = ready();
        host.before_read(read, |content| {
            let service = content.services.get_mut("hostmux").expect("the service");
            (service.is_active, service.is_changing) = (false, true);
        });
        let run = run(&host, SETUP);
        let text = run.text();
        assert!(!text.contains("systemctl start"), "{read}: {text}");
        if text.contains("systemd is starting it again by itself") {
            assert_eq!(run.exit, Exit::Attention, "{read}: {text}");
            was_told = true;
        }
    }
    assert!(was_told);
}
