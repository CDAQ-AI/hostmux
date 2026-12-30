//! `set priority` on the simulated machine: what it writes, what it asks, and what is left when
//! it is cut off.

#[path = "support/setup.rs"]
#[allow(dead_code)]
mod support;

use hostmux::Exit;
use hostmux::engine::host::{Act, Look};
use hostmux::engine::record::{FILE, State};
use hostmux::engine::simulated::{Fault, Item, SimulatedHost};
use hostmux::recipe::Kit;
use serde_json::Value;
use support::{
    BOOK, FAULTS, Run, SETUP, Typist, UNINSTALL, apart_from_record, apart_from_state, assert_same,
    host, kit, record, run, run_as, run_typing,
};

const SETTINGS: &str = "/etc/hostmux/coordinator.json";
const DEFAULT: &[&str] = &["set", "priority", "never_displace", "--yes"];
const FIRST: &[&str] = &[
    "set",
    "priority",
    "on_demand_first",
    "--answers",
    "/accepted",
    "--yes",
];

/// A build that can displace a renter as far as this test's own build can.
fn own_kit() -> Kit {
    let mut kit = kit(false);
    kit.can_displace = cfg!(feature = "priority");
    kit
}

/// A machine that is set up, with this priority.
fn ready(priority: &str) -> SimulatedHost {
    let host = host();
    host.put(
        "/accepted",
        "format: 1\nmarketplaces: {}\naccept_risks: [alpha-paused]\n",
    );
    assert_eq!(run(&host, &own_kit(), SETUP).exit, Exit::Ok);
    if priority != "never_displace" {
        // As a build with the option would have left it.
        for path in [SETTINGS, FILE] {
            let text = host.text(path).expect("a file");
            assert!(text.contains("never_displace"), "{path}");
            let text = text.replace("never_displace", priority);
            host.change(|content| match content.items.get_mut(path) {
                Some(Item::File(file)) => file.bytes = text.into_bytes(),
                _ => panic!("{path}"),
            });
        }
        host.run("hostmux", false).expect("it stops");
        host.run("hostmux", true).expect("it starts");
    }
    host.restart();
    host
}

fn is_up(host: &SimulatedHost) -> bool {
    (0..4).all(|_| host.service("hostmux").expect("a service").is_active)
}

fn starts(host: &SimulatedHost) -> usize {
    let calls = host.calls();
    calls.iter().filter(|call| *call == "start hostmux").count()
}

fn priority(host: &SimulatedHost) -> String {
    let text = host.text(SETTINGS).expect("settings");
    let settings: Value = serde_json::from_str(&text).expect("JSON");
    settings["priority"].as_str().expect("a word").to_owned()
}

/// The run ends so, and the machine is no other one after it.
#[track_caller]
fn refuses(host: &SimulatedHost, does: impl FnOnce() -> Run, exit: Exit, says: &str) {
    let before = host.content();
    let run = does();
    assert_eq!(run.exit, exit, "{says}: {}", run.text());
    run.says(says);
    assert_same(&host.content(), &before, says);
}

/// The ways that this build can go, each with how it begins.
fn ways() -> Vec<(&'static str, &'static [&'static str])> {
    let mut ways = vec![("on_demand_first", DEFAULT)];
    if cfg!(feature = "priority") {
        ways.push(("never_displace", FIRST));
    }
    ways
}

#[test]
fn the_priority_changes_and_nothing_else_does() {
    for (was, args) in ways() {
        let host = ready(was);
        support::hold(&host);
        let (before, book) = (host.text(SETTINGS), host.text(BOOK));
        let run = run(&host, &own_kit(), args);
        assert_eq!(run.exit, Exit::Ok, "{}", run.text());
        run.says(&format!("The priority is {was} now, and {}", args[2]));
        run.says("It applies to new requests only, and ends no rental");
        run.says("so it starts again, and keeps every hold");
        let before = before.expect("settings").replace(was, args[2]);
        assert_eq!(host.text(SETTINGS), Some(before), "every other word stays");
        assert_eq!(host.settings_in_use(), host.text(SETTINGS), "it read them");
        assert_eq!(host.text(BOOK), book);
        assert!(is_up(&host) && starts(&host) == 0);

        let calls = host.calls().len();
        let again = support::run(&host, &own_kit(), args);
        assert_eq!(again.exit, Exit::Ok, "{}", again.text());
        again.says(&format!("The priority is {} already", args[2]));
        assert_eq!(host.calls().len(), calls);
    }
}

#[test]
fn a_dry_run_shows_it_and_changes_nothing() {
    for (was, args) in ways() {
        let host = ready(was);
        let does = || run(&host, &own_kit(), &[&args[..3], &["--dry-run"]].concat());
        refuses(&host, does, Exit::Ok, "This was a dry run");
        let does = || run(&host, &own_kit(), &[&args[..3], &["--dry-run"]].concat());
        let says = match args[2] {
            "on_demand_first" => "Risk alpha-paused (Alpha) Alpha may pause a renter.",
            _ => "keeps it until they finish",
        };
        refuses(&host, does, Exit::Ok, says);
    }
}

/// Each risk that the priority brings needs a yes of its own, and `--yes` is none.
#[test]
fn a_risk_is_accepted_by_itself_or_nothing_is_done() {
    if !cfg!(feature = "priority") {
        return;
    }
    let args = &FIRST[..3];
    let with_yes = &[args, &["--yes"]].concat()[..];
    let host = ready("never_displace");
    let kit = own_kit();
    for args in [args, with_yes] {
        let does = || run(&host, &kit, args);
        refuses(&host, does, Exit::Attention, "`--yes` does not");
        let does = || run_typing(&host, &kit, args, &["y", "yes"]);
        refuses(&host, does, Exit::Attention, "the risk was not accepted");
    }
    let does = || run_typing(&host, &kit, args, &["yes", "no"]);
    refuses(&host, does, Exit::Attention, "there was no yes to the plan");
    // One that connecting it risks was accepted then, and accepts nothing here.
    host.put(
        "/accepted",
        "format: 1\nmarketplaces: {}\naccept_risks: [alpha-reliability]\n",
    );
    for args in [
        FIRST,
        &[args, &["--answers", "/accepted", "--dry-run"]].concat(),
    ] {
        let does = || run(&host, &kit, args);
        refuses(&host, does, Exit::Attention, "Risk alpha-paused");
    }
    let does = || {
        run(
            &host,
            &kit,
            &[args, &["--answers", "/none", "--yes"]].concat(),
        )
    };
    refuses(
        &host,
        does,
        Exit::Failed,
        "the answers file: it is not there",
    );

    let run = run_typing(&host, &kit, args, &["yes", "yes"]);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    assert!(!run.text().contains("alpha-reliability"), "{}", run.text());
    assert_eq!(priority(&host), "on_demand_first");
    // To go back risks nothing.
    let run = run_typing(&host, &kit, &DEFAULT[..3], &["yes"]);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    assert_eq!(priority(&host), "never_displace");
}

/// Without the option, the default is still there to go back to, and every command that
/// cannot go on says so.
#[test]
fn a_build_without_the_option_goes_back_and_not_forth() {
    let mut kit = kit(false);
    kit.can_displace = false;
    let host = ready("never_displace");
    let does = || run(&host, &kit, FIRST);
    refuses(
        &host,
        does,
        Exit::NotBuilt,
        "no option to displace a renter",
    );
    let host = ready("on_demand_first");
    let does = || run(&host, &kit, &["remove", "alpha", "--yes"]);
    let says = "`hostmux set priority never_displace`";
    refuses(&host, does, Exit::NotBuilt, says);
    let run = run(&host, &kit, DEFAULT);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    assert_eq!(priority(&host), "never_displace");
}

#[test]
fn what_makes_no_sense_is_refused_and_not_repeated() {
    let host = ready("never_displace");
    for args in [
        &["set"][..],
        &["set", "priority"],
        &["set", "never_displace"],
        &["set", "priority", "planted"],
        &["set", "planted", "never_displace"],
        &["set", "priority", "--yes", "never_displace"],
        &["set", "priority", "never_displace", "planted"],
        &["set", "priority", "never_displace", "--yes", "--yes"],
        &["set", "priority", "never_displace", "--json"],
        &["set", "priority", "never_displace", "--answers"],
    ] {
        let does = || run(&host, &own_kit(), args);
        refuses(&host, does, Exit::Usage, "Run `hostmux help set`");
        assert!(!run(&host, &own_kit(), args).text().contains("planted"));
    }
}

/// How the machine can be, and that nothing is changed then.
#[test]
fn what_it_cannot_work_with_is_said() {
    let kit = own_kit();
    let does = |host: &SimulatedHost| run(host, &kit, DEFAULT);
    let bare = host();
    refuses(
        &bare,
        || does(&bare),
        Exit::Attention,
        "hostmux is not set up",
    );
    type Change<'a> = (&'a dyn Fn(&SimulatedHost), &'a str);
    let write = |host: &SimulatedHost, path: &str, text: &str| {
        host.change(|content| match content.items.get_mut(path) {
            Some(Item::File(file)) => file.bytes = text.as_bytes().to_vec(),
            _ => panic!("{path}"),
        });
    };
    let cases: [Change<'_>; 6] = [
        (&|host| write(host, SETTINGS, "{"), "they are damaged"),
        (
            &|host| {
                let text = host.text(SETTINGS).expect("settings");
                let text = text.replace("\"machine\": 1", "\"machine\": 2");
                write(host, SETTINGS, &text);
            },
            SETTINGS,
        ),
        (
            &|host| {
                let text = host.text(SETTINGS).expect("settings");
                write(host, SETTINGS, &text.replace("on_demand_first", "planted"));
            },
            "`priority` is not one that hostmux knows",
        ),
        (&|host| write(host, FILE, "{"), FILE),
        // What the coordinator needs to come up again.
        (
            &|host| host.change(|content| drop(content.items.remove(BOOK))),
            "holds.json",
        ),
        (
            &|host| host.change(|content| drop(content.items.remove(support::KEY_FILE))),
            support::KEY_FILE,
        ),
    ];
    for (change, says) in cases {
        let host = ready("on_demand_first");
        change(&host);
        refuses(&host, || does(&host), Exit::Attention, says);
        assert!(is_up(&host), "{says}");
    }

    // An uninstall that was stopped on its way.
    let host = ready("on_demand_first");
    host.set_fault(3, Fault::EndsAfter);
    run(&host, &kit, UNINSTALL);
    host.restart();
    let says = "an uninstall was stopped on its way";
    refuses(&host, || does(&host), Exit::Attention, says);
}

/// Whoever stopped the coordinator finds it stopped, with the settings for its next start.
#[test]
fn a_stopped_coordinator_is_not_started() {
    for (was, args) in ways() {
        let host = ready(was);
        host.run("hostmux", false).expect("it stops");
        host.restart();
        let run = run(&host, &own_kit(), args);
        assert_eq!(run.exit, Exit::Attention, "{}", run.text());
        run.says("this does not start it");
        run.says("the coordinator does not run, so no GPU is protected");
        assert_eq!(priority(&host), args[2]);
        assert!(!is_up(&host) && starts(&host) == 0);
        assert!(
            record(&host)
                .changes
                .iter()
                .all(|it| it.state == State::Done)
        );
        let again = support::run(&host, &own_kit(), args);
        assert_eq!(again.exit, Exit::Attention, "{}", again.text());
        again.says("already");
        host.run("hostmux", true).expect("it starts");
        assert_eq!(host.settings_in_use(), host.text(SETTINGS));
    }
}

/// Wherever it is cut off or fails, the next run goes on, and an uninstall gives the machine
/// back. The coordinator is never left stopped, and nobody starts one.
#[test]
fn one_that_goes_wrong_anywhere_goes_on_or_is_undone() {
    let bare = host();
    bare.put("/accepted", "");
    let bare = apart_from_state(&bare);
    for (was, args) in ways() {
        let clean = ready(was);
        assert_eq!(run(&clean, &own_kit(), args).exit, Exit::Ok);
        let (calls, after) = (clean.calls(), apart_from_record(&clean));
        assert!(calls.len() > 3, "{calls:?}");
        for (at, call) in calls.iter().enumerate() {
            for fault in FAULTS {
                for goes_on in [true, false] {
                    let when = format!("{fault:?} at {at}, {call}, {goes_on}");
                    let host = ready(was);
                    host.set_fault(at, fault);
                    let stopped = run(&host, &own_kit(), args);
                    assert_eq!(stopped.exit, Exit::Failed, "{when}: {}", stopped.text());
                    host.restart();
                    assert!(is_up(&host) && starts(&host) == 0, "{when}");
                    if goes_on {
                        let run = run(&host, &own_kit(), args);
                        assert_eq!(run.exit, Exit::Ok, "{when}: {}", run.text());
                        assert_same(&apart_from_record(&host), &after, &when);
                        assert_eq!(host.settings_in_use(), host.text(SETTINGS), "{when}");
                        let is_done = |it: &hostmux::engine::record::Row| it.state == State::Done;
                        assert!(record(&host).changes.iter().all(is_done), "{when}");
                    }
                    let run = run(&host, &own_kit(), UNINSTALL);
                    assert_eq!(run.exit, Exit::Ok, "{when}: {}", run.text());
                    host.put("/accepted", "");
                    assert_same(&apart_from_state(&host), &bare, &when);
                }
            }
        }
    }
}

/// One that is cut off and the way back that is cut off too: the coordinator goes by what the
/// settings say at the end.
#[test]
fn what_the_coordinator_goes_by_is_what_was_set_last() {
    let mut pairs = vec![(DEFAULT, "on_demand_first", DEFAULT)];
    if cfg!(feature = "priority") {
        pairs.extend([
            (DEFAULT, "on_demand_first", FIRST),
            (FIRST, "never_displace", DEFAULT),
        ]);
    }
    for (one, was, two) in pairs {
        let clean = ready(was);
        run(&clean, &own_kit(), one);
        let count = clean.calls().len();
        for first in 0..count {
            for fault in FAULTS {
                for (second, then) in (0..count).flat_map(|at| FAULTS.map(|then| (at, then))) {
                    let when = format!("{fault:?} at {first}, {then:?} at {second}");
                    let host = ready(was);
                    host.set_fault(first, fault);
                    run(&host, &own_kit(), one);
                    host.restart();
                    host.set_fault(second, then);
                    run(&host, &own_kit(), two);
                    host.restart();
                    let last = run(&host, &own_kit(), one);
                    assert_eq!(last.exit, Exit::Ok, "{when}: {}", last.text());
                    assert_eq!(priority(&host), one[2], "{when}");
                    assert_eq!(host.settings_in_use(), host.text(SETTINGS), "{when}");
                    assert!(is_up(&host) && starts(&host) == 0, "{when}");
                }
            }
        }
    }
}

/// No read that fails has it take something for done, or stop a coordinator that works.
#[test]
fn a_read_that_fails_is_never_taken_for_an_answer() {
    for (was, args) in ways() {
        let clean = ready(was);
        let before = clean.reads();
        assert_eq!(run(&clean, &own_kit(), args).exit, Exit::Ok);
        let after = apart_from_record(&clean);
        let reads = clean.reads() - before;
        assert!(reads > 20, "{reads}");
        for read in before..before + reads {
            let when = format!("{args:?}, read {read}");
            let host = ready(was);
            host.set_silent_read(read);
            let run = run(&host, &own_kit(), args);
            host.restart();
            assert!(is_up(&host) && starts(&host) == 0, "{when}: {}", run.text());
            if run.exit == Exit::Ok {
                assert_eq!(priority(&host), args[2], "{when}: {}", run.text());
                assert_eq!(host.settings_in_use(), host.text(SETTINGS), "{when}");
            }
            let again = support::run(&host, &own_kit(), args);
            assert_eq!(again.exit, Exit::Ok, "{when}: {}", again.text());
            assert_same(&apart_from_record(&host), &after, &when);
        }
    }
}

/// Another run that changes the machine while the host reads the plan.
#[test]
fn a_yes_is_to_the_plan_that_was_shown() {
    let host = ready("on_demand_first");
    let other = host.clone();
    let person = Typist {
        is_there: true,
        lines: ["yes".to_owned()].into(),
        meanwhile: Some(Box::new(move || {
            let run = run(&other, &own_kit(), DEFAULT);
            assert_eq!(run.exit, Exit::Ok, "{}", run.text());
        })),
        ..Typist::default()
    };
    let late = run_as(&host, &own_kit(), &DEFAULT[..3], person, true);
    assert_eq!(late.exit, Exit::Attention, "{}", late.text());
    late.says("another run changed this machine meanwhile");

    let host = ready("on_demand_first");
    let _lock = host
        .lock(hostmux::engine::record::DIRECTORY)
        .expect("a lock");
    let does = || run(&host, &own_kit(), DEFAULT);
    refuses(&host, does, Exit::Attention, "is running");
}
