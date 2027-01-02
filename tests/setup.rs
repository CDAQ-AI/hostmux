//! `check`, `setup` and `uninstall` on a simulated machine.
//!
//! The names of the rows of failures are in the comments: what is known when
//! something goes wrong, and what happens then.

#[path = "support/setup.rs"]
#[allow(dead_code)]
mod support;

use std::collections::BTreeSet;

use hostmux::adapter::Options;
use hostmux::clock::ManualClock;
use hostmux::engine::Step;
use hostmux::engine::change::Change;
use hostmux::engine::host::{Act, Reload};
use hostmux::engine::record::{DIRECTORY, FILE, State};
use hostmux::engine::simulated::{Content, DOCKER, Fault, Item, SimulatedHost};
use hostmux::recipe::{At, Choices, Kit, ReadsKey, Recipe, Setting, list};
use hostmux::{Exit, FIRST_SCREEN_CREDIT};
use serde_json::{Value, json};
use support::*;

const CONFIGURATION: &str = "/etc/docker/daemon.json";
const UNIT: &str = "/etc/systemd/system/hostmux.service";
const SETTINGS: &str = "/etc/hostmux/coordinator.json";

fn edit(host: &SimulatedHost, path: &str, from: &str, to: &str) {
    let text = host.text(path).expect("a file");
    assert!(text.contains(from), "{from} is not in {text}");
    host.put(path, &text.replace(from, to));
}

/// Someone made this user, and the group 990 of its name.
fn add_user(host: &SimulatedHost, row: &str) {
    for (path, row) in [("/etc/passwd", row), ("/etc/group", "hostmux:x:990:")] {
        let rows = host.text(path).expect("a table");
        host.put(path, &format!("{rows}{row}\n"));
    }
}

fn set_directory(host: &SimulatedHost, path: &str, mode: u32) {
    host.change(|content| {
        let directory = Item::Directory(mode, 0, 0);
        content.items.insert(path.to_owned(), directory);
    });
}

fn call_of(host: &SimulatedHost, name: &str) -> usize {
    let calls = host.calls();
    let at = calls.iter().position(|call| call == name);
    at.unwrap_or_else(|| panic!("{name} is not in {calls:?}"))
}

fn set_up(host: &SimulatedHost, kit: &Kit) {
    let run = run(host, kit, SETUP);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
}

#[test]
fn a_whole_run_is_recorded_and_undone_byte_for_byte() {
    let (host, kit) = (host(), kit(false));
    let before = host.content();
    let run = run(&host, &kit, SETUP);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    run.says("Done. 9 changes of this machine");
    run.says("You end it in Alpha's console");

    // What the plan showed, what is recorded and what is there are the same.
    let record = record(&host);
    let changes: Vec<String> = record.changes.iter().map(|it| it.change.says()).collect();
    for says in &changes {
        run.says(says);
    }
    assert!(record.changes.iter().all(|row| row.state == State::Done));
    let places: Vec<String> = record.changes.iter().map(|it| it.change.place()).collect();
    assert_eq!(
        places,
        [
            "the runtime nvidia-stock in /etc/docker/daemon.json",
            "the user hostmux",
            "/etc/hostmux",
            UNIT,
            BOOK,
            KEY_FILE,
            SETTINGS,
            LISTING,
            "the service hostmux",
        ]
    );
    let after = host.content();
    let mut new: Vec<&String> = after.items.keys().collect();
    new.retain(|path| before.items.get(*path) != after.items.get(*path));
    assert_eq!(
        new,
        [
            CONFIGURATION,
            "/etc/group",
            "/etc/hostmux",
            LISTING,
            KEY_FILE,
            SETTINGS,
            "/etc/passwd",
            UNIT,
            "/var/lib/hostmux",
            DIRECTORY,
            FILE,
            BOOK,
        ]
    );
    assert!(after.runtimes.contains("nvidia-stock") && after.runtimes.contains("nvidia"));
    assert!(after.services["hostmux"].is_active && after.services["hostmux"].is_enabled);
    let Some(Item::File(key)) = after.items.get(KEY_FILE) else {
        panic!("no key");
    };
    assert_eq!((key.mode, key.uid), (0o600, 997));
    // Root alone can read the record, and enter its directory.
    let Some(Item::File(file)) = after.items.get(FILE) else {
        panic!("no record");
    };
    assert_eq!((file.mode, file.uid), (0o600, 0));
    assert_eq!(after.items[DIRECTORY], Item::Directory(0o700, 0, 0));

    // A second run has nothing to do.
    host.restart();
    let again = support::run(&host, &kit, SETUP);
    assert_eq!(again.exit, Exit::Ok);
    again.says("Nothing is missing");
    assert_eq!(host.calls(), [""; 0]);

    let undone = support::run(&host, &kit, UNINSTALL);
    assert_eq!(undone.exit, Exit::Ok, "{}", undone.text());
    undone.says("hostmux is uninstalled");
    undone.says("You end it in Alpha's console");
    assert_same(&apart_from_state(&host), &before, "after uninstall");
    assert_eq!(host.text(CONFIGURATION).as_deref(), Some(DOCKER));

    // B1: nothing is left to undo.
    host.restart();
    let nothing = support::run(&host, &kit, UNINSTALL);
    assert_eq!(nothing.exit, Exit::Ok);
    nothing.says("There is nothing to undo");
    assert_eq!(host.calls(), [""; 0]);
}

/// A1 to A5, A8, A9, C7 and E5: whatever goes wrong with whichever call, the
/// next run finishes, and an uninstall gives the old machine back.
#[test]
fn a_run_that_goes_wrong_anywhere_can_be_continued_and_undone() {
    let kit = kit(false);
    let clean = host();
    let before = clean.content();
    clean.restart();
    set_up(&clean, &kit);
    let calls = clean.calls().len();
    assert!(calls > 25, "{calls}");
    let after = apart_from_record(&clean);
    for call in 0..calls {
        for fault in FAULTS {
            let when = format!("{fault:?} at {call}, {}", clean.calls()[call]);
            for goes_on in [true, false] {
                let host = host();
                host.set_fault(call, fault);
                let stopped = run(&host, &kit, SETUP);
                assert_eq!(stopped.exit, Exit::Failed, "{when}: {}", stopped.text());
                if !host.has_ended() {
                    stopped.says("hostmux:");
                }
                host.restart();
                // A user without its group is not completed. An uninstall takes it away.
                let is_half_made =
                    fault == Fault::EndsWithin && clean.calls()[call] == "add the user hostmux";
                if goes_on && is_half_made {
                    let blocked = run(&host, &kit, SETUP);
                    assert_eq!(blocked.exit, Exit::Attention, "{when}");
                    blocked.says("run `hostmux uninstall` if an earlier setup was stopped");
                } else if goes_on {
                    set_up(&host, &kit);
                    assert_same(&apart_from_record(&host), &after, &when);
                    let is_done = |row: &hostmux::engine::record::Row| row.state == State::Done;
                    assert!(record(&host).changes.iter().all(is_done), "{when}");
                    // The coordinator's first file stays, and is not made twice.
                    let mut rows = record(&host).changes;
                    rows.retain(|row| row.change != Change::Holds);
                    assert_eq!(rows.len(), 8, "{when}");
                }
                let undone = run(&host, &kit, UNINSTALL);
                assert_eq!(undone.exit, Exit::Ok, "{when}: {}", undone.text());
                assert_same(&apart_from_state(&host), &before, &when);
            }
        }
    }
}

/// E4 and E5.
#[test]
fn an_uninstall_that_goes_wrong_anywhere_can_be_run_again() {
    for group in ["", "hostmux:x:990:\n"] {
        // The group of its name goes with a user, unless it was there before.
        let host = || {
            let host = support::host();
            let groups = host.text("/etc/group").expect("groups");
            host.put("/etc/group", &format!("{groups}{group}"));
            host
        };
        uninstall_with_every_fault(&host);
    }
}

fn uninstall_with_every_fault(host: &dyn Fn() -> SimulatedHost) {
    let kit = kit(false);
    let clean = host();
    let before = clean.content();
    set_up(&clean, &kit);
    clean.restart();
    assert_eq!(run(&clean, &kit, UNINSTALL).exit, Exit::Ok);
    let calls = clean.calls().len();
    assert!(calls > 15, "{calls}");
    for call in 0..calls {
        for fault in FAULTS {
            let when = format!("{fault:?} at {call}, {}", clean.calls()[call]);
            let host = host();
            set_up(&host, &kit);
            host.set_fault(call, fault);
            let stopped = run(&host, &kit, UNINSTALL);
            assert_ne!(stopped.exit, Exit::Ok, "{when}: {}", stopped.text());
            host.restart();
            let undone = run(&host, &kit, UNINSTALL);
            // The record went last. A group that is still there is not hostmux's.
            let is_theirs = host.text("/etc/group") == clean.text("/etc/group")
                && host
                    .text("/etc/group")
                    .is_some_and(|it| it.contains("hostmux:x:990:"));
            if is_theirs && undone.exit == Exit::Attention {
                undone.says("There is no record of what setup changed");
                // The record's own directory is left too, and empty.
                host.change(|content| drop(content.items.remove(DIRECTORY)));
                assert_same(&apart_from_state(&host), &before, &when);
                continue;
            }
            assert_eq!(undone.exit, Exit::Ok, "{when}: {}", undone.text());
            assert_same(&apart_from_state(&host), &before, &when);
        }
    }
}

/// A4: the changes of the step that failed are undone, and the steps before it
/// stay on record.
#[test]
fn a_step_that_fails_is_undone_and_the_ones_before_it_stay() {
    let (host, kit) = (host(), kit(false));
    host.set_crashes(true);
    // D6: it starts, and ends again.
    let failed = run(&host, &kit, SETUP);
    assert_eq!(failed.exit, Exit::Failed);
    failed.says("machine-coordinator failed");
    failed.says("does not stay up");
    failed.says("What it had done of that step was undone");
    failed.says("Run `hostmux setup` again to go on, or `hostmux uninstall` to undo it all");
    failed.says("machine-runtime, machine-user, machine-service, machine-holds, alpha-key, machine-settings");
    assert!(!failed.text().contains("seen to run before this"));
    let service = host.content().services["hostmux"];
    assert!(!service.is_enabled && !service.is_active);
    assert_eq!(record(&host).changes.len(), 7);
    // Nobody is invited to a machine that is not protected.
    assert_eq!(record(&host).listings.len(), 0);
    assert_eq!(host.text(support::LISTING), None);

    host.set_crashes(false);
    set_up(&host, &kit);
    assert_eq!(record(&host).changes.len(), 9);
}

/// A6: what cannot be undone at once stays in the record and is named.
#[test]
fn what_is_left_of_a_failed_step_is_named_and_recorded() {
    let (host, kit) = (host(), kit(false));
    let before = host.content();
    host.set_deaf_docker(true);
    // Someone changes the entry while the step waits for Docker.
    let at = {
        let clean = support::host();
        set_up(&clean, &kit);
        let calls = clean.calls();
        let reload = calls.iter().position(|call| call == "reload Docker");
        reload.expect("Docker reads it again")
    };
    host.before_call(at, |content| {
        if let Some(Item::File(file)) = content.items.get_mut(CONFIGURATION) {
            let text = String::from_utf8_lossy(&file.bytes).replace("nvidia-container", "other");
            file.bytes = text.into_bytes();
        }
    });
    // C8: Docker does not list it.
    let failed = run(&host, &kit, SETUP);
    assert_eq!(failed.exit, Exit::Failed);
    failed.says("does not list nvidia-stock");
    failed.says("the entry was changed since");
    assert_eq!(record(&host).changes.len(), 1);
    assert_eq!(record(&host).changes[0].state, State::Started);

    // C10: an uninstall leaves it too, and says so.
    host.restart();
    host.set_deaf_docker(false);
    let left = run(&host, &kit, UNINSTALL);
    assert_eq!(left.exit, Exit::Attention, "{}", left.text());
    // Nobody has looked which containers need it, so that comes before the way on.
    left.says("the entry was changed since. By hand: once no container was made with it, take");
    assert_eq!(record(&host).changes.len(), 1);
    edit(
        &host,
        CONFIGURATION,
        "/usr/bin/other",
        "/usr/bin/nvidia-container",
    );
    assert_eq!(run(&host, &kit, UNINSTALL).exit, Exit::Ok);
    assert_same(&apart_from_state(&host), &before, "once it is put right");
}

/// A7 and E6.
#[test]
fn a_step_that_cannot_be_undone_says_so_in_the_plan_and_at_the_end() {
    let kit = kit(true);
    let host = host();
    let plan = run(&host, &kit, &["check", "--answers", "/answers"]);
    plan.says("This cannot be undone: only you end it");
    set_up(&host, &kit);
    let undone = run(&host, &kit, UNINSTALL);
    assert_eq!(undone.exit, Exit::Ok);
    undone.says("/etc/hostmux-alpha, which cannot be undone: only you end it");
    assert!(host.content().items.contains_key(LISTING));
    assert!(record(&host).is_empty());

    let calls = {
        let clean = support::host();
        set_up(&clean, &kit);
        clean.calls()
    };
    let call = calls
        .iter()
        .position(|call| *call == format!("make {LISTING}"));
    let host = support::host();
    host.set_fault(call.expect("the listing is made"), Fault::FailsAfter);
    let failed = run(&host, &kit, SETUP);
    assert_eq!(failed.exit, Exit::Failed);
    failed.says("/etc/hostmux-alpha, perhaps half done: only you end it");
    let rows = record(&host).changes;
    assert!(rows.iter().any(|row| row.change.place() == LISTING));
}

/// A10.
#[test]
fn a_machine_that_changed_since_the_plan_stops_the_run() {
    let kit = kit(false);
    let host = host();
    // Before the first change, right after the record's directory is made.
    host.before_call(0, |content| {
        content.items.remove("/usr/bin/nvidia-container-runtime");
    });
    let stopped = run(&host, &kit, SETUP);
    assert_eq!(stopped.exit, Exit::Attention, "{}", stopped.text());
    stopped.says("the machine is not as the plan had it, at machine-runtime");
    // The plan as it is now is one that installs it.
    stopped.says("Install NVIDIA's container toolkit");
    stopped.says("Nothing is left changed on this machine");
    assert_eq!(host.text(CONFIGURATION).as_deref(), Some(DOCKER));
    assert!(!host.content().items.contains_key(DIRECTORY));

    // In the middle: what was done stays on record.
    let host = support::host();
    let calls = {
        let clean = support::host();
        set_up(&clean, &kit);
        clean.calls()
    };
    let user = calls.iter().position(|call| call == "add the user hostmux");
    host.before_call(user.expect("a user is made"), |content| {
        let link = Item::Link;
        content.items.insert("/etc/hostmux".to_owned(), link);
    });
    let stopped = run(&host, &kit, SETUP);
    assert_eq!(stopped.exit, Exit::Failed, "{}", stopped.text());
    stopped.says("at machine-service");
    stopped.says("On this machine and in the record: machine-runtime, machine-user");
    stopped.says("This machine cannot be set up as it is");
    assert!(!stopped.text().contains("Nothing was changed"));
    assert_eq!(record(&host).changes.len(), 2);
}

/// A10: the plan that is shown then has the digest that the next run takes.
#[test]
fn a_run_that_stops_in_the_middle_shows_the_digest_of_what_is_left() {
    let kit = kit(false);
    let clean = host();
    set_up(&clean, &kit);
    let host = host();
    host.before_call(call_of(&clean, "add the user hostmux"), |content| {
        let directory = Item::Directory(0o755, 0, 0);
        content.items.insert("/etc/hostmux".to_owned(), directory);
    });
    let stopped = run(&host, &kit, SETUP);
    assert_eq!(stopped.exit, Exit::Failed, "{}", stopped.text());
    stopped.says("at machine-service");
    let (_, again) = stopped
        .out
        .split_once("This is the plan as it is now:")
        .expect("a plan");
    assert!(!again.contains("Nothing"), "{again}");
    let (_, digest) = again
        .split_once("The digest of this plan: ")
        .expect("a digest");
    let digest = digest.trim();
    host.restart();
    assert_eq!(digest_of(&run(&host, &kit, DRY_RUN)), digest);
    let done = run(&host, &kit, &[SETUP, &["--plan", digest]].concat());
    assert_eq!(done.exit, Exit::Ok, "{}", done.text());
    // The same yes is not to a plan with nothing left to do.
    let again = run(&host, &kit, &[SETUP, &["--plan", digest]].concat());
    assert_eq!(again.exit, Exit::Attention);
    again.says("a run did some or all of it");
}

/// A11.
#[test]
fn two_runs_do_not_change_the_machine_at_once() {
    let (host, kit) = (host(), kit(false));
    host.set_locked(true);
    let second = run(&host, &kit, SETUP);
    assert_eq!(second.exit, Exit::Attention);
    second.says("another setup or uninstall is running");
    host.set_locked(false);
    set_up(&host, &kit);
    host.restart();
    host.set_locked(true);
    let second = run(&host, &kit, UNINSTALL);
    assert_eq!(second.exit, Exit::Attention);
    second.says("another setup or uninstall is running");
    assert_eq!(host.calls(), [""; 0]);
}

/// B2 and B5: a record that is lost or old.
#[test]
fn without_a_record_nothing_is_guessed() {
    let (host, kit) = (host(), kit(false));
    set_up(&host, &kit);
    let kept = host.text(FILE).expect("a record");
    host.change(|content| {
        content.items.remove(FILE);
        content.items.remove(DIRECTORY);
    });
    host.restart();
    let refused = run(&host, &kit, UNINSTALL);
    assert_eq!(refused.exit, Exit::Attention);
    refused.says("There is no record of what setup changed");
    for name in [UNIT, SETTINGS, "nvidia-stock", "`userdel hostmux`"] {
        refused.says(name);
    }
    // Setup takes nothing for its own: the files block it.
    let blocked = run(&host, &kit, SETUP);
    assert_eq!(blocked.exit, Exit::Attention);
    blocked.says("another key is there");
    assert_eq!(host.calls(), [""; 0]);

    // An older copy, from before the last changes.
    let older = |rows: usize| {
        let mut old: Value = serde_json::from_str(&kept).expect("JSON");
        old["changes"].as_array_mut().expect("rows").truncate(rows);
        host.change(|content| {
            let directory = Item::Directory(0o700, 0, 0);
            content.items.insert(DIRECTORY.to_owned(), directory);
        });
        host.put(FILE, &old.to_string());
    };
    // Neither the service nor its file is in this one, so it is not stopped by a guess. What is
    // named works without the file, too.
    older(3);
    let running = run(&host, &kit, UNINSTALL);
    assert_eq!(running.exit, Exit::Attention);
    running.says("setup did not start it. Stop it first, with `systemctl stop hostmux`");
    assert_eq!(host.calls(), [""; 0]);
    // The file is in this one. It goes, so the service is stopped before.
    older(4);
    let undone = run(&host, &kit, UNINSTALL);
    assert_eq!(undone.exit, Exit::Attention, "{}", undone.text());
    undone.says("the service hostmux, which somebody started again");
    undone.says("/etc/hostmux: something is in it");
    let content = host.content();
    assert!(!content.items.contains_key(UNIT));
    assert!(!content.services.contains_key("hostmux"));
    assert!(content.items.contains_key(KEY_FILE));
    assert_eq!(host.text(CONFIGURATION).as_deref(), Some(DOCKER));
}

/// B3, B4, B6 and B7: a record that cannot be used stops everything and is left.
#[test]
fn a_record_that_cannot_be_used_is_left_as_it_is() {
    let kit = kit(false);
    let good = {
        let host = host();
        set_up(&host, &kit);
        host.text(FILE).expect("a record")
    };
    let cases: [(&str, String, u32, &str); 5] = [
        (
            "cut short",
            good[..good.len() / 2].to_owned(),
            0o600,
            "it is damaged",
        ),
        ("empty", String::new(), 0o600, "it is damaged"),
        (
            "an unknown kind",
            good.replace("\"kind\": \"runtime\"", "\"kind\": \"rocket\""),
            0o600,
            "it is damaged",
        ),
        (
            "newer",
            good.replace("\"format\": 5", "\"format\": 6"),
            0o600,
            "it has format 6 and this build reads formats 1 to 5",
        ),
        (
            "not root's alone",
            good.clone(),
            0o666,
            "others can write it",
        ),
    ];
    for (what, text, mode, says) in cases {
        let host = host();
        host.put(FILE, &text);
        host.change(|content| {
            let directory = Item::Directory(0o700, 0, 0);
            content.items.insert(DIRECTORY.to_owned(), directory);
            if let Some(Item::File(file)) = content.items.get_mut(FILE) {
                file.mode = mode;
            }
        });
        let before = host.content();
        for args in [&["check"][..], SETUP, UNINSTALL] {
            let refused = run(&host, &kit, args);
            assert_eq!(refused.exit, Exit::Attention, "{what} {args:?}");
            refused.says(says);
        }
        assert_same(&host.content(), &before, what);
        assert_eq!(host.calls(), [""; 0]);
    }

    // The formats before are read, and written as the new one.
    for format in 1..=4 {
        let host = host();
        set_up(&host, &kit);
        let text = host.text(FILE).expect("a record");
        let old = text.replace("\"format\": 5", &format!("\"format\": {format}"));
        assert_ne!(old, text);
        let old: Vec<&str> = old.lines().filter(|it| !it.contains("elsewhere")).collect();
        host.change(|content| match content.items.get_mut(FILE) {
            Some(Item::File(file)) => file.bytes = old.join("\n").into_bytes(),
            other => panic!("{other:?}"),
        });
        assert_eq!(run(&host, &kit, UNINSTALL).exit, Exit::Ok, "{format}");
    }

    // One step is blocked and another one cannot be told: the reason for that is
    // said too, in the dry run as well.
    let host = support::host();
    host.become_user();
    host.change(|content| drop(content.items.remove("/usr/local/bin/hostmux")));
    for args in [
        &["check"][..],
        &["setup", "--answers", "/answers", "--dry-run"],
    ] {
        let both = run(&host, &kit, args);
        assert_eq!(both.exit, Exit::Attention);
        both.says("machine-docker: this cannot be told");
        both.says("Only root can read all of it. Run this with `sudo`");
    }

    let host = support::host();
    set_up(&host, &kit);
    host.become_user();
    let unknown = run(&host, &kit, &["check"]);
    assert_eq!(unknown.exit, Exit::Failed);
    unknown.says("permission denied");
    unknown.says("Run this with `sudo`");
}

/// C1 to C6 and C11, and D8: what is in the way of a step, before anything is
/// changed.
#[test]
fn what_is_in_the_way_is_said_and_nothing_is_changed() {
    type Prepare = fn(&SimulatedHost);
    let table: &[(&str, Prepare, Exit, &str)] = &[
        (
            "C2: no JSON",
            |host| host.put(CONFIGURATION, "{ \"proxy\": \"hunter2-secret\", }"),
            Exit::Attention,
            "/etc/docker/daemon.json: it is not JSON",
        ),
        (
            "C2: a field twice",
            |host| host.put(CONFIGURATION, "{\"a\": 1, \"a\": 2}"),
            Exit::Attention,
            "it has one field twice",
        ),
        (
            "C2: runtimes is a list",
            |host| host.put(CONFIGURATION, "{\"runtimes\": []}"),
            Exit::Attention,
            "its `runtimes` is not a JSON object",
        ),
        (
            "C2: a link",
            |host| {
                host.change(|content| {
                    content.items.insert(CONFIGURATION.to_owned(), Item::Link);
                });
            },
            Exit::Attention,
            "it is no plain file",
        ),
        (
            "C3",
            |host| {
                host.put(
                    CONFIGURATION,
                    "{\"runtimes\": {\"nvidia-stock\": {\"path\": \"/opt/x\"}}}",
                );
                host.change(|content| assert!(content.runtimes.remove("nvidia")));
            },
            Exit::Attention,
            "it has a runtime nvidia-stock already",
        ),
        (
            "C4",
            |host| {
                host.change(|content| assert!(content.runtimes.insert("kata".to_owned())));
            },
            Exit::Attention,
            "they may come from its arguments",
        ),
        (
            "C5",
            |host| {
                host.change(|content| {
                    content.items.remove("/usr/bin/nvidia-container-runtime");
                });
            },
            Exit::Attention,
            "add each name to `accept_installs`",
        ),
        (
            "C6",
            |host| host.break_down("docker"),
            Exit::Failed,
            "docker does not answer",
        ),
        (
            "D1",
            |host| {
                let users = host.text("/etc/passwd").expect("users");
                host.put(
                    "/etc/passwd",
                    &format!("{users}hostmux:x:1001:1001::/home/h:/bin/bash\n"),
                );
            },
            Exit::Attention,
            "there is a user hostmux already",
        ),
        (
            "D1: the system's, and can log in",
            |host| add_user(host, "hostmux:x:990:990::/var/lib/hostmux:/bin/bash"),
            Exit::Attention,
            "there is a user hostmux already",
        ),
        (
            "D1: cannot log in, and is a person's",
            |host| add_user(host, "hostmux:x:1001:990::/home/h:/usr/sbin/nologin"),
            Exit::Attention,
            "there is a user hostmux already",
        ),
        (
            "D1: in another group",
            |host| {
                add_user(
                    host,
                    "hostmux:x:990:998::/var/lib/hostmux:/usr/sbin/nologin",
                )
            },
            Exit::Attention,
            "there is a user hostmux already",
        ),
        (
            "the settings' directory is closed to the coordinator",
            |host| set_directory(host, "/etc/hostmux", 0o700),
            Exit::Attention,
            "the coordinator's user cannot enter it",
        ),
        (
            "D8: others can change a directory it is in",
            |host| set_directory(host, "/usr/local", 0o775),
            Exit::Attention,
            "others than root can change what is in /usr/local, and so replace",
        ),
        (
            "D5",
            |host| {
                host.change(|content| {
                    let directory = Item::Directory(0o755, 0, 0);
                    content.items.insert("/etc/hostmux".to_owned(), directory);
                });
                host.put(SETTINGS, "{\"mine\": \"hunter2-secret\"}");
            },
            Exit::Attention,
            "setup did not write it",
        ),
        (
            "D8: elsewhere",
            |host| host.change(|content| drop(content.items.remove("/usr/local/bin/hostmux"))),
            Exit::Attention,
            "this program is not at /usr/local/bin/hostmux",
        ),
        (
            "D8: another build",
            |host| {
                host.change(|content| {
                    let program = content.items.get_mut("/usr/local/bin/hostmux");
                    if let Some(Item::Program { build, .. }) = program {
                        *build = "older".to_owned();
                    }
                });
            },
            Exit::Attention,
            "is another build of hostmux",
        ),
        (
            "D8: others can change it",
            |host| {
                host.change(|content| {
                    let program = content.items.get_mut("/usr/local/bin/hostmux");
                    if let Some(Item::Program { mode, .. }) = program {
                        *mode = 0o775;
                    }
                });
            },
            Exit::Attention,
            "others than root can change /usr/local/bin/hostmux",
        ),
        (
            "another system",
            |host| host.put("/usr/lib/os-release", "ID=debian\nVERSION_ID=\"12\"\n"),
            Exit::Attention,
            "hostmux needs Ubuntu 22.04 or 24.04",
        ),
        (
            "no driver",
            |host| host.uninstall_command("nvidia-smi"),
            Exit::Attention,
            "a driver of NVIDIA's is in use, and there is no `nvidia-smi`",
        ),
        (
            "a driver that does not answer",
            |host| host.break_down("nvidia-smi"),
            Exit::Failed,
            "the GPUs cannot be read",
        ),
        (
            "no Docker",
            |host| {
                host.uninstall_command("docker");
                host.change(|content| {
                    content.services.remove("docker");
                });
            },
            Exit::Attention,
            "add each name to `accept_installs`",
        ),
        (
            "Docker stopped",
            |host| {
                host.change(|content| {
                    content
                        .services
                        .get_mut("docker")
                        .expect("Docker")
                        .is_active = false;
                });
            },
            Exit::Attention,
            "Docker does not run as the service",
        ),
        (
            "no room",
            |host| host.set_free_space(1 << 20),
            Exit::Attention,
            "there are 1 MB free",
        ),
    ];
    let kit = kit(false);
    for (what, prepare, exit, says) in table {
        let host = host();
        prepare(&host);
        host.restart();
        let before = host.content();
        for args in [&["check", "--answers", "/answers"][..], SETUP] {
            let run = run(&host, &kit, args);
            assert_eq!(run.exit, *exit, "{what}: {}", run.text());
            run.says(says);
            assert!(!run.text().contains("hunter2"), "{what}: {}", run.text());
        }
        assert_same(&host.content(), &before, what);
        assert_eq!(host.calls(), [""; 0], "{what}");
    }
}

/// C1, C9, C11, D2, D3 and D4: what was there before, or came since, stays.
#[test]
fn what_is_not_setups_own_is_left() {
    let kit = kit(false);

    // C1: neither the file nor its directory was there.
    let host = support::host();
    host.change(|content| {
        content.items.remove(CONFIGURATION);
        content.items.remove("/etc/docker");
        content.runtimes.remove("nvidia");
    });
    let before = host.content();
    set_up(&host, &kit);
    // C11: Docker is stopped by then.
    let set_docker = |host: &SimulatedHost, is_active| {
        host.change(|content| {
            content
                .services
                .get_mut("docker")
                .expect("Docker")
                .is_active = is_active;
        });
    };
    set_docker(&host, false);
    host.restart();
    // Whether a container needs the runtime cannot be told then, so it waits.
    let left = run(&host, &kit, UNINSTALL);
    assert_eq!(left.exit, Exit::Attention, "{}", left.text());
    left.says("whether a container needs it cannot be told");
    assert!(!host.calls().contains(&"reload Docker".to_owned()));
    set_docker(&host, true);
    assert_eq!(run(&host, &kit, UNINSTALL).exit, Exit::Ok);
    assert_eq!(apart_from_state(&host).items, before.items);

    // C9: another tool wrote the file anew, with an entry of its own.
    let host = support::host();
    set_up(&host, &kit);
    let text = host.text(CONFIGURATION).expect("the configuration");
    let mut data: Value = serde_json::from_str(&text).expect("JSON");
    data["runtimes"]["kata"] = json!({ "path": "/opt/kata" });
    host.put(CONFIGURATION, &data.to_string());
    assert_eq!(run(&host, &kit, UNINSTALL).exit, Exit::Ok);
    let text = host.text(CONFIGURATION).expect("the configuration");
    let mut expected: Value = serde_json::from_str(DOCKER).expect("JSON");
    expected["runtimes"]["kata"] = json!({ "path": "/opt/kata" });
    let data: Value = serde_json::from_str(&text).expect("JSON");
    assert_eq!(data, expected);

    // D2: a user that fits is used, and is not undone.
    let host = support::host();
    let (users, groups) = (
        host.text("/etc/passwd").expect("users"),
        host.text("/etc/group").expect("groups"),
    );
    let user = "hostmux:x:990:990::/var/lib/hostmux:/usr/sbin/nologin\n";
    host.put("/etc/passwd", &format!("{users}{user}"));
    host.put("/etc/group", &format!("{groups}hostmux:x:990:\n"));
    let before = host.content();
    set_up(&host, &kit);
    assert_eq!(run(&host, &kit, UNINSTALL).exit, Exit::Ok);
    assert_same(&apart_from_state(&host), &before, "D2");

    // D3: the group was there without the user.
    for members in ["owner", ""] {
        let host = support::host();
        host.put("/etc/group", &format!("{groups}hostmux:x:990:{members}\n"));
        let before = host.content();
        set_up(&host, &kit);
        assert_eq!(run(&host, &kit, UNINSTALL).exit, Exit::Ok);
        assert_same(&apart_from_state(&host), &before, "D3");
    }

    // D4: someone joined the group since.
    let host = support::host();
    set_up(&host, &kit);
    edit(&host, "/etc/group", "hostmux:x:997:", "hostmux:x:997:owner");
    let undone = run(&host, &kit, UNINSTALL);
    assert_eq!(undone.exit, Exit::Attention);
    undone.says("its group stays, because other users are in it");
    assert_eq!(host.text("/etc/passwd"), Some(users));
}

/// D5 after setup, and D7.
#[test]
fn what_was_changed_since_setup_is_told_apart() {
    let kit = kit(false);
    let host = host();
    set_up(&host, &kit);
    edit(&host, SETTINGS, "never_displace", "on_demand_first");
    let blocked = run(&host, &kit, SETUP);
    assert_eq!(blocked.exit, Exit::Attention);
    blocked.says("it was changed since");
    let undone = run(&host, &kit, UNINSTALL);
    assert_eq!(undone.exit, Exit::Attention);
    undone.says("/etc/hostmux/coordinator.json: it was changed since. By hand: remove the file");
    let (_, end) = undone.out.split_once("This is left:").expect("the end");
    for place in ["/etc/hostmux", SETTINGS] {
        assert_eq!(end.matches(&format!("- {place}: ")).count(), 1, "{end}");
    }
    undone.says("/etc/hostmux: something is in it");
    let places: Vec<String> = record(&host)
        .changes
        .iter()
        .map(|it| it.change.place())
        .collect();
    assert_eq!(places, ["/etc/hostmux", SETTINGS]);

    let host = support::host();
    let before = host.content();
    set_up(&host, &kit);
    host.change(|content| {
        content
            .services
            .get_mut("hostmux")
            .expect("the service")
            .is_active = false;
    });
    set_up(&host, &kit);
    assert!(host.content().services["hostmux"].is_active);
    assert_eq!(run(&host, &kit, UNINSTALL).exit, Exit::Ok);
    assert_same(&apart_from_state(&host), &before, "D7");
}

/// The part of the settings in which an older hostmux and this one differ here.
const NEW: &str = "\"machine\": 1";

/// The settings are as an older hostmux wrote them, so setup replaces them. No build refuses
/// either.
fn has_older_settings(host: &SimulatedHost) {
    edit(host, SETTINGS, NEW, "\"machine\": 2");
    edit(host, FILE, "\\\"machine\\\": 1", "\\\"machine\\\": 2");
    host.change(|content| {
        for (path, mode, gid) in [(FILE, 0o600, 0), (SETTINGS, 0o640, 997)] {
            if let Some(Item::File(file)) = content.items.get_mut(path) {
                (file.mode, file.gid) = (mode, gid);
            }
        }
    });
}

/// The same for systemd's file.
fn has_older_unit(host: &SimulatedHost) {
    edit(host, UNIT, "RestartSec=2", "RestartSec=9");
    edit(host, FILE, "RestartSec=2", "RestartSec=9");
    host.change(|content| {
        if let Some(Item::File(file)) = content.items.get_mut(FILE) {
            file.mode = 0o600;
        }
    });
}

/// New answers replace the settings that setup wrote, and a failure on the way
/// leaves the old ones in place.
#[test]
fn new_answers_replace_the_settings() {
    let kit = kit(false);
    let clean = host();
    let before = clean.content();
    set_up(&clean, &kit);
    let change = |host: &SimulatedHost| {
        has_older_settings(host);
        host.restart();
    };
    change(&clean);
    let old = clean.text(SETTINGS).expect("the settings");
    set_up(&clean, &kit);
    let new = clean.text(SETTINGS).expect("the settings");
    assert_ne!(old, new);
    let calls = clean.calls();
    for (call, name) in calls.iter().enumerate() {
        for fault in FAULTS {
            let when = format!("{fault:?} at {call}, {name}");
            let host = host();
            set_up(&host, &kit);
            change(&host);
            host.set_fault(call, fault);
            assert_eq!(run(&host, &kit, SETUP).exit, Exit::Failed, "{when}");
            let now = host.text(SETTINGS).expect("the settings");
            if !host.has_ended() && name.contains("coordinator.json") {
                assert_eq!(now, old, "{when}");
            }
            host.restart();
            set_up(&host, &kit);
            assert_eq!(host.text(SETTINGS).as_ref(), Some(&new), "{when}");
            assert_eq!(run(&host, &kit, UNINSTALL).exit, Exit::Ok, "{when}");
            assert_same(&apart_from_state(&host), &before, &when);
        }
    }
}

/// E1 to E3.
#[test]
fn an_uninstall_refuses_while_a_marketplace_has_a_gpu() {
    let kit = kit(false);
    let host = host();
    set_up(&host, &kit);
    hold(&host);
    host.restart();
    let refused = run(&host, &kit, UNINSTALL);
    assert_eq!(refused.exit, Exit::Attention, "{}", refused.text());
    refused.says("A hold is live: alpha has GPU-00000000 since 2027-01-01T00:00:00Z");
    assert_eq!(host.calls(), [""; 0]);

    host.put("/var/lib/hostmux/holds.json", "{");
    let refused = run(&host, &kit, UNINSTALL);
    assert_eq!(refused.exit, Exit::Attention);
    refused.says("Whether someone has a GPU cannot be told");
    assert_eq!(host.calls(), [""; 0]);

    host.change(|content| drop(content.items.remove("/var/lib/hostmux/holds.json")));
    host.put(SETTINGS, "{");
    let refused = run(&host, &kit, UNINSTALL);
    assert_eq!(refused.exit, Exit::Attention);
    refused.says("Whether someone has a GPU cannot be told");
    assert_eq!(host.calls(), [""; 0]);

    // One is granted right before the service stops.
    let host = support::host();
    set_up(&host, &kit);
    let twin = support::host();
    hold(&twin);
    let held = twin.content();
    host.restart();
    host.before_call(0, move |content| {
        for path in ["/var/lib/hostmux", "/var/lib/hostmux/holds.json"] {
            content
                .items
                .insert(path.to_owned(), held.items[path].clone());
        }
    });
    let refused = run(&host, &kit, UNINSTALL);
    assert_eq!(refused.exit, Exit::Attention, "{}", refused.text());
    refused.says("The service was started again");
    let service = host.content().services["hostmux"];
    assert!(service.is_active && service.is_enabled);
    assert_eq!(record(&host).changes.len(), 9);
}

/// F1.
#[test]
fn a_risk_that_the_answers_leave_out_stops_the_run_before_any_change() {
    let kit = kit(false);
    let host = host();
    host.put(
        "/answers",
        &(ANSWERS.to_owned() + "priority: on_demand_first\n"),
    );
    let before = host.content();
    for args in [
        SETUP,
        &["setup", "--answers", "/answers", "--dry-run"],
        &["check", "--answers", "/answers"],
    ] {
        let refused = run(&host, &kit, args);
        assert_eq!(refused.exit, Exit::Attention, "{args:?}");
        refused.says("Risk alpha-paused (Alpha) Alpha may pause a renter.");
        assert!(!refused.text().contains("Risk alpha-reliability"));
        assert_same(&host.content(), &before, "a risk is open");
    }
    let json = run(&host, &kit, &["check", "--answers", "/answers", "--json"]);
    let json: Value = serde_json::from_str(&json.out).expect("JSON");
    assert_eq!(json["status"], "needs_attention");
    assert_eq!(
        json["risks"][1],
        json!({ "id": "alpha-paused", "accepted": false })
    );
}

/// A second marketplace that is watched, or whose agent asks.
struct Second {
    name: &'static str,
    is_watched: bool,
}

impl Recipe for Second {
    fn marketplace(&self) -> Option<&str> {
        Some(self.name)
    }

    fn steps(&self, _: &Choices, _: At<'_>) -> Vec<Step> {
        Vec::new()
    }

    fn setting(&self, _: &Choices, _: At<'_>) -> Option<Setting> {
        Some(match self.is_watched {
            true => Setting::Watched(json!({ "marketplace": self.name, "machine": 2 })),
            false => Setting::Cooperating(json!({ "marketplace": self.name, "uid": 1000 })),
        })
    }

    fn is_watched(&self) -> bool {
        self.is_watched
    }

    fn can_be_watched(&self, _: &Options, _: ReadsKey<'_>) -> Option<Result<(), String>> {
        self.is_watched.then_some(Ok(()))
    }
}

/// Two marketplaces that do not ask can rent one GPU at once. The host says yes to that by
/// itself, and only if there are two.
#[test]
fn two_marketplaces_that_do_not_ask_take_a_yes_of_their_own() {
    let answers = ANSWERS.replace("prices:", "  beta: { listing: later }\nprices:");
    for (is_watched, second) in [(true, "beta"), (false, "beta"), (true, "none")] {
        let beta = Second {
            name: "beta",
            is_watched,
        };
        let kit = kit_with(false, vec![Box::new(beta)]);
        let host = host();
        host.put(
            "/answers",
            if second == "beta" { &answers } else { ANSWERS },
        );
        let before = host.content();
        let ran = run(&host, &kit, SETUP);
        let is_asked = is_watched && second == "beta";
        assert_eq!(ran.text().contains("Risk two-watched"), is_asked);
        if !is_asked {
            assert_eq!(ran.exit, Exit::Ok, "{}", ran.text());
            continue;
        }
        assert_eq!(ran.exit, Exit::Attention);
        ran.says("a GPU then has two renters. hostmux cannot prevent that.");
        assert_same(&host.content(), &before, "the risk is open");

        // At a terminal it is a question of its own, and another word than `yes` is a no.
        for (word, exit) in [("no", Exit::Attention), ("yes", Exit::Ok)] {
            let host = support::host();
            let typed = [
                "alpha beta",
                "create",
                "2027-03-01",
                "0.10",
                "0.42",
                "later",
                "",
                "",
                "yes",
                word,
                "yes",
            ];
            let ran = run_typing(&host, &kit, &["setup"], &typed);
            assert_eq!(ran.exit, exit, "{}", ran.text());
            assert_eq!(host.text(SETTINGS).is_some(), word == "yes");
        }

        let accepted = answers.replace("[alpha-reliability]", "[alpha-reliability, two-watched]");
        host.put("/answers", &accepted);
        let ran = run(&host, &kit, SETUP);
        assert_eq!(ran.exit, Exit::Ok, "{}", ran.text());
    }
}

/// Whoever has said yes to two is asked again for a third one that does not ask, and not for one
/// whose agent does.
#[test]
fn one_that_asks_beside_two_that_do_not_takes_no_yes_to_them() {
    const ADD: &[&str] = &["add", "gamma", "--answers", "/answers", "--yes"];
    let ready = "state: ready\n    ends_at: Gamma's console";
    let list = LIST.replace("state: coming_soon", ready);
    for is_watched in [false, true] {
        let others = [("beta", true), ("gamma", is_watched)];
        let mut recipes: Vec<Box<dyn Recipe>> = vec![Box::new(Alpha { is_final: false })];
        for (name, is_watched) in others {
            recipes.push(Box::new(Second { name, is_watched }));
        }
        let list = list::read(&list).expect("the list");
        let kit = Kit::new(list, |name| name != "epsilon", recipes);
        let host = host();
        let both = ANSWERS
            .replace("prices:", "  beta: { listing: later }\nprices:")
            .replace("[alpha-reliability]", "[alpha-reliability, two-watched]");
        host.put("/answers", &both);
        set_up(&host, &kit);
        let gamma = "format: 1\nmarketplaces:\n  gamma: { listing: later }\n";
        host.put("/answers", gamma);
        let added = run(&host, &kit, ADD);
        let says = added.text();
        assert_eq!(says.contains("Risk two-watched"), is_watched, "{says}");
        let exit = [Exit::Ok, Exit::Attention][usize::from(is_watched)];
        assert_eq!(added.exit, exit, "{says}");
    }
}

/// The lines someone types for the same answers as the file's.
const TYPED: &[&str] = &[
    "",
    "create",
    "2027-03-01",
    "0.10",
    "0.42",
    "",
    "",
    "yes",
    "yes",
];

/// F2.
#[test]
fn only_a_typed_yes_changes_anything() {
    let kit = kit(false);
    let by_file = host();
    set_up(&by_file, &kit);
    let typed = host();
    let before = typed.content();
    let run = run_typing(&typed, &kit, &["setup"], TYPED);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    assert_same(
        &apart_from_record(&typed),
        &apart_from_record(&by_file),
        "typed",
    );
    // The first screen has the credit, before any question.
    assert_eq!(run.out.lines().nth(1), Some(FIRST_SCREEN_CREDIT));

    // The input ends after each line, or each yes is something else.
    for stop in 0..TYPED.len() {
        let host = host();
        let run = run_typing(&host, &kit, &["setup"], &TYPED[..stop]);
        assert_eq!(run.exit, Exit::Attention, "{stop}: {}", run.text());
        run.says("Nothing was changed");
        assert_same(&host.content(), &before, "the input ended");
    }
    for at in [7, 8] {
        for word in ["", "y", "Yes please", "no", "YES"] {
            let host = host();
            let mut lines = TYPED.to_vec();
            lines[at] = word;
            let run = run_typing(&host, &kit, &["setup"], &lines);
            assert_eq!(run.exit, Exit::Attention, "{word}: {}", run.text());
            assert_same(&host.content(), &before, word);
            assert_eq!(host.calls(), [""; 0]);
        }
    }
    let host = host();
    set_up(&host, &kit);
    let before = host.content();
    for word in ["", "y", "no"] {
        let run = run_typing(&host, &kit, &["uninstall"], &[word]);
        assert_eq!(run.exit, Exit::Attention);
        assert_same(&host.content(), &before, word);
    }
    let run = run_typing(&host, &kit, &["uninstall"], &["yes"]);
    assert_eq!(run.exit, Exit::Ok);
}

/// F3 and F4: the file is refused with a line, and without what is there.
#[test]
fn answers_that_make_no_sense_are_refused_without_repeating_them() {
    let kit = kit(false);
    let secret = "hunter2-secret";
    let deep = format!("format: {}1{}\n", "[".repeat(40), "]".repeat(40));
    let long = format!("format: 1\n# {}\n", "x".repeat(70_000));
    for (what, text) in [
        ("no YAML", format!("format: 1\n\t{secret}: [")),
        ("too deep", deep),
        ("too large", long),
        (
            "an alias",
            format!("format: &a {secret}\nmarketplaces: *a\n"),
        ),
        ("a tag", format!("format: !x {secret}\n")),
        ("twice", format!("format: 1\nformat: {secret}\n")),
        (
            "an unknown field",
            format!("format: 1\nmarketplaces:\n{secret}: 1\n"),
        ),
        (
            "another format",
            format!("format: {secret}\nmarketplaces:\n"),
        ),
        (
            "an unknown marketplace",
            format!("format: 1\nmarketplaces: {{ {secret}: }}\n"),
        ),
        (
            "an unknown risk",
            format!("format: 1\nmarketplaces:\naccept_risks: [{secret}]\n"),
        ),
        ("a listing", ANSWERS.replace("create", secret)),
        ("a price", ANSWERS.replace("0.42", secret)),
        ("a price of nothing", ANSWERS.replace("0.42", "0.00")),
        ("a price below", ANSWERS.replace("0.42", "-1")),
        ("a date", ANSWERS.replace("2027-03-01", "2027-02-30")),
        ("a key", ANSWERS.replace("{ variable: ALPHA_KEY }", secret)),
        (
            "a key as a file",
            ANSWERS.replace("variable: ALPHA_KEY", &format!("file: {secret}")),
        ),
        ("a key as a variable", ANSWERS.replace("ALPHA_KEY", secret)),
        ("a key's unknown field", ANSWERS.replace("variable", secret)),
    ] {
        let host = host();
        host.put("/answers", &text);
        let before = host.content();
        for args in [SETUP, &["check", "--answers", "/answers"]] {
            let refused = run(&host, &kit, args);
            assert_eq!(refused.exit, Exit::Failed, "{what}: {}", refused.text());
            refused.says("the answers file: line ");
            assert!(
                !refused.text().contains(secret),
                "{what}: {}",
                refused.text()
            );
        }
        assert_same(&host.content(), &before, what);
    }
    // A name that could be a variable's is taken for one, and is not repeated.
    let host = host();
    let pasted = "sk_live_0123456789";
    host.put("/answers", &ANSWERS.replace("ALPHA_KEY", pasted));
    let refused = run(&host, &kit, SETUP);
    assert_eq!(refused.exit, Exit::Attention);
    assert!(!refused.text().contains(pasted));
    let missing = run(&host, &kit, &["check", "--answers", "/gone"]);
    assert_eq!(missing.exit, Exit::Failed);
    missing.says("the answers file: it is not there");
}

#[test]
fn answers_that_leave_something_out_are_named_together() {
    let kit = kit(false);
    let host = host();
    host.put(
        "/answers",
        "format: 1\nmarketplaces: { alpha: { listing: create } }\naccept_risks: [alpha-reliability]\n",
    );
    let refused = run(&host, &kit, SETUP);
    assert_eq!(refused.exit, Exit::Attention);
    refused.says("`marketplaces.alpha.commitments.end_date`");
    refused.says("`marketplaces.alpha.commitments.minimum_bid`");
    refused.says("the price of a Simulated GPU");
    host.put("/answers", "format: 1\nmarketplaces: { alpha: }\n");
    run(&host, &kit, SETUP).says("`marketplaces.alpha.listing`");
    assert_eq!(host.calls(), [""; 0]);
}

/// F5: a key that cannot be read stops the run before any change.
#[test]
fn a_key_that_cannot_be_read_stops_the_run_before_any_change() {
    let kit = kit(false);
    let from_file = ANSWERS.replace("variable: ALPHA_KEY", "file: /root-key");
    for (text, mode, says) in [
        (Some(KEY), 0o644, "others can read it"),
        (
            Some("two words"),
            0o600,
            "it does not hold one key on one line",
        ),
        (Some(""), 0o600, "it does not hold one key on one line"),
        (None, 0o600, "it is not there"),
    ] {
        let host = host();
        host.put("/answers", &from_file);
        if let Some(text) = text {
            host.put("/root-key", text);
            host.change(|content| {
                if let Some(Item::File(file)) = content.items.get_mut("/root-key") {
                    file.mode = mode;
                }
            });
        }
        let refused = run(&host, &kit, SETUP);
        assert_eq!(refused.exit, Exit::Attention, "{says}");
        refused.says(says);
        assert!(!refused.text().contains("root-key"), "{}", refused.text());
        assert_eq!(host.calls(), [""; 0]);
    }
    let host = host();
    host.put("/answers", &ANSWERS.replace("ALPHA_KEY", "OTHER"));
    let refused = run(&host, &kit, SETUP);
    refused.says("is not set");
    assert!(!refused.text().contains("OTHER"));
    // F7: the person gives up at the key.
    let person = Typist {
        is_there: true,
        lines: TYPED.iter().map(|line| (*line).to_owned()).collect(),
        ..Typist::default()
    };
    let refused = run_as(&host, &kit, &["setup"], person, true);
    assert_eq!(refused.exit, Exit::Attention);
    refused.says("none was given");
    assert_eq!(host.calls(), [""; 0]);
}

/// F6, and what does not go together.
#[test]
fn options_that_make_no_sense_are_refused() {
    let kit = kit(false);
    let host = host();
    for args in [
        &["setup"][..],
        &["setup", "--yes"],
        &["setup", "--json"],
        &["setup", "--json", "--dry-run"],
        &["setup", "--answers"],
        &["setup", "--answers", "--yes"],
        &["setup", "--answers", "/a", "--answers", "/b"],
        &["setup", "--key", KEY],
        &["setup", KEY],
        &["check", "--yes"],
        &["check", "--json", "--json"],
        &["uninstall", "--answers", "/answers"],
        &["uninstall", KEY],
    ] {
        let refused = run(&host, &kit, args);
        assert_eq!(refused.exit, Exit::Usage, "{args:?}");
        assert!(refused.out.is_empty());
        assert!(!refused.err.contains(KEY));
    }
    // Without --yes, a file with answers is not a yes to the plan.
    let refused = run(&host, &kit, &["setup", "--answers", "/answers"]);
    assert_eq!(refused.exit, Exit::Attention);
    assert_eq!((host.calls(), host.reads() > 0), (vec![], true));
    set_up(&host, &kit);
    host.restart();
    let refused = run(&host, &kit, &["uninstall"]);
    assert_eq!(refused.exit, Exit::Attention);
    assert_eq!(host.calls(), [""; 0]);
}

/// Every probe, `check` and every dry run write nothing, whatever the machine is
/// like.
#[test]
fn nothing_is_written_before_the_yes() {
    let kit = kit(false);
    let fresh = host();
    let ready = host();
    set_up(&ready, &kit);
    for host in [fresh, ready] {
        host.restart();
        for args in [
            &["check"][..],
            &["check", "--json"],
            &["check", "--answers", "/answers"],
            &["setup", "--answers", "/answers", "--dry-run"],
            &["setup", "--answers", "/answers", "--dry-run", "--json"],
            &["uninstall", "--dry-run"],
        ] {
            // Not even a build that can change nothing is refused.
            let run = run_as(&host, &kit, args, Typist::default(), false);
            assert_eq!(run.exit, Exit::Ok, "{args:?}: {}", run.text());
            assert_eq!(host.calls(), [""; 0], "{args:?}");
        }
        let typed = run_typing(&host, &kit, &["setup", "--dry-run"], TYPED);
        assert_eq!(typed.exit, Exit::Ok);
        typed.says("This was a dry run");
        assert_eq!(host.calls(), [""; 0]);
    }
}

#[test]
fn a_build_or_a_user_that_cannot_change_the_machine_says_so_first() {
    let kit = kit(false);
    let host = host();
    for args in [SETUP, UNINSTALL] {
        let refused = run_as(&host, &kit, args, Typist::default(), false);
        assert_eq!(refused.exit, Exit::NotBuilt);
        refused.says("this is a development build");
        assert_eq!(host.reads(), 0, "it says so before it reads anything");
    }
    host.become_user();
    for args in [SETUP, UNINSTALL] {
        let refused = run(&host, &kit, args);
        assert_eq!(refused.exit, Exit::Attention);
        refused.says("this needs root");
        assert_eq!(host.calls(), [""; 0]);
    }
}

/// A key given to setup is in its own file and nowhere else: not in what is
/// printed, in the record, in the plan or in any other file, whatever fails.
#[test]
fn a_key_is_nowhere_but_in_its_file() {
    let kit = kit(false);
    let find = |host: &SimulatedHost, run: &Run, when: &str| {
        assert!(!run.text().contains(KEY), "{when}: {}", run.text());
        for (path, item) in &host.content().items {
            let Item::File(file) = item else { continue };
            let holds = String::from_utf8_lossy(&file.bytes).contains(KEY);
            // One that was stopped as it was written lies beside its place, closed to
            // all but root, until setup goes on or is undone.
            let is_beside = when.starts_with("EndsWithin")
                && *path == format!("{KEY_FILE}.hostmux-new")
                && (file.mode, file.uid) == (0o600, 0);
            assert!(!holds || path == KEY_FILE || is_beside, "{when}: {path}");
        }
        assert!(
            !host.calls().iter().any(|call| call.contains(KEY)),
            "{when}"
        );
    };
    let calls = {
        let host = host();
        let run = run(&host, &kit, SETUP);
        find(&host, &run, "a whole run");
        assert!(host.text(KEY_FILE).expect("the key").contains(KEY));
        host.calls().len()
    };
    for call in 0..calls {
        for fault in FAULTS {
            let host = host();
            host.set_fault(call, fault);
            let run = run(&host, &kit, SETUP);
            find(&host, &run, &format!("{fault:?} at {call}"));
        }
    }
    let host = host();
    let json = run(&host, &kit, &["check", "--answers", "/answers", "--json"]);
    find(&host, &json, "the plan");
    let typed = run_typing(&host, &kit, &["setup"], TYPED);
    assert_eq!(typed.exit, Exit::Ok);
    find(&host, &typed, "typed");
}

#[test]
fn the_list_shows_what_can_be_chosen_and_why_the_rest_cannot() {
    let kit = kit(false);
    let host = host();
    host.change(|content| {
        let directory = Item::Directory(0o755, 0, 0);
        content.items.insert("/var/lib/beta".to_owned(), directory);
    });
    let run = support::run(&host, &kit, &["check"]);
    assert_eq!(run.exit, Exit::Ok);
    for row in [
        "1. [x] Alpha, a sponsor",
        "2. [x] Beta (its software is on this machine). This build cannot connect it yet",
        "3. [ ] Gamma. Gamma is coming soon and cannot be chosen yet",
        "4. [ ] Delta. Delta cannot share a machine: it wants every GPU for itself",
        "5. [ ] Epsilon. Epsilon is coming soon and cannot be chosen yet: this build was made \
         without it",
    ] {
        run.says(row);
    }
    // None of them can be chosen in either way.
    for (name, why) in [
        ("gamma", "coming soon"),
        ("delta", "it wants every GPU for itself"),
        ("epsilon", "this build was made without it"),
    ] {
        host.put(
            "/answers",
            &format!("format: 1\nmarketplaces: {{ {name}: }}\n"),
        );
        let refused = support::run(&host, &kit, SETUP);
        // What this build was made without has a status of its own.
        let exit = match name {
            "epsilon" => Exit::NotBuilt,
            _ => Exit::Failed,
        };
        assert_eq!(refused.exit, exit, "{name}");
        refused.says(why);
        let typed = run_typing(&host, &kit, &["setup"], &[name]);
        assert_eq!(typed.exit, Exit::Attention);
        typed.says(why);
    }
    assert_eq!(host.calls(), [""; 0]);
}

/// Unticked, a marketplace gets no step, no risk, no question and no key.
#[test]
fn nothing_is_done_for_a_marketplace_that_is_not_chosen() {
    let kit = kit(false);
    let host = host();
    let typed = run_typing(&host, &kit, &["setup"], &["none", "", "yes"]);
    assert_eq!(typed.exit, Exit::Ok, "{}", typed.text());
    typed.says("No marketplace is connected");
    assert!(record(&host).changes.iter().all(|row| {
        let place = row.change.place();
        !place.contains("alpha") && !matches!(row.change, Change::Key { .. })
    }));
    assert!(
        !host
            .text(SETTINGS)
            .expect("the settings")
            .contains("key_file")
    );
    assert_eq!(host.text(CONFIGURATION).as_deref(), Some(DOCKER));

    // Beta has no recipe here: it can be chosen, and the end says what that means.
    let host = support::host();
    host.put("/answers", "format: 1\nmarketplaces: { beta: }\n");
    let run = support::run(&host, &kit, SETUP);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    run.says("This build of hostmux cannot connect Beta yet. Nothing was done there");
}

/// The answers with the listing kept, and so without what is said of a new one.
fn kept(answers: &str) -> String {
    let lines = answers
        .lines()
        .filter(|line| !line.contains("commitments:"));
    lines
        .collect::<Vec<_>>()
        .join("\n")
        .replace("create", "keep")
}

#[test]
fn a_listing_that_is_kept_is_named_at_the_end_and_never_ended() {
    let kit = kit(false);
    let host = host();
    host.put("/answers", &kept(ANSWERS));
    set_up(&host, &kit);
    let undone = run(&host, &kit, UNINSTALL);
    assert_eq!(undone.exit, Exit::Ok);
    undone.says(
        "Your listing on Alpha is left as it is (it was there already). You end it in \
         Alpha's console.",
    );
    assert!(record(&host).is_empty());
}

/// The product's own kit, in every build: CDAQ, which it cannot connect yet, and
/// Vast, Clore.ai and Lium, each if it has the adapter.
#[test]
fn the_products_own_list_and_plan() {
    let kit = Kit::of_this_build();
    let host = SimulatedHost::ready();
    let before = host.content();
    let run = support::run(&host, &kit, &["check"]);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    run.says("1. [x] CDAQ, hostmux's sponsor. This build cannot connect it yet");
    if cfg!(feature = "vast") {
        run.says("2. [ ] Vast risk vast-dedicated-machines");
    } else {
        run.says("2. [ ] Vast. Vast is coming soon and cannot be chosen yet");
    }
    if cfg!(feature = "clore") {
        run.says("3. [ ] Clore.ai risk clore-key");
    } else {
        run.says("3. [ ] Clore.ai. Clore.ai is coming soon and cannot be chosen yet");
    }
    if cfg!(feature = "lium") {
        run.says("risk lium-gpu-use: Lium: \"only Lium and its renters may use the node's GPUs.");
    } else {
        run.says("4. [ ] Lium. Lium is coming soon and cannot be chosen yet");
    }
    let json = support::run(&host, &kit, &["check", "--json"]);
    assert_eq!(json.out.lines().count(), 1);
    let json: Value = serde_json::from_str(&json.out).expect("JSON");
    assert_eq!(json["format"], 1);
    assert_eq!(json["status"], "ready");
    assert_eq!(json["marketplaces"][0]["name"], "cdaq");
    assert_eq!(json["marketplaces"][0]["connects"], false);
    let needed = |step: &&Value| step["state"] == "needed";
    let steps = json["steps"].as_array().expect("steps");
    let ids: Vec<&Value> = steps
        .iter()
        .filter(needed)
        .map(|step| &step["id"])
        .collect();
    assert_eq!(
        ids,
        [
            "machine-user",
            "machine-service",
            "machine-holds",
            "machine-settings",
            "machine-coordinator"
        ]
    );

    // With CDAQ ticked and unticked, nothing of CDAQ's is there afterwards.
    for chosen in ["cdaq:", ""] {
        host.put(
            "/answers",
            &format!("format: 1\nmarketplaces: {{ {chosen} }}\n"),
        );
        set_up(&host, &kit);
        let settings = host.text(SETTINGS).expect("the settings");
        let settings: Value = serde_json::from_str(&settings).expect("JSON");
        assert_eq!(
            settings,
            json!({
                "format": 1,
                "priority": "never_displace",
                "cooperating": [],
                "watched": [],
                "checks": [{ "step": "machine-user" }, { "step": "machine-service" }],
            })
        );
        for (path, item) in &host.content().items {
            let Item::File(file) = item else { continue };
            let text = String::from_utf8_lossy(&file.bytes).to_lowercase();
            // systemd's file has the product's address, which names CDAQ.
            let is_ours = path == "/answers" || path == UNIT || path == FILE;
            assert!(is_ours || !text.contains("cdaq"), "{path}");
        }
        assert_eq!(support::run(&host, &kit, UNINSTALL).exit, Exit::Ok);
        host.change(|content| drop(content.items.remove("/answers")));
        assert_same(&apart_from_state(&host), &before, chosen);
    }
}

/// The build's own option says whether a renter may be displaced.
#[test]
fn a_build_without_the_option_refuses_the_priority() {
    let mut kit = kit(false);
    kit.can_displace = false;
    let host = host();
    host.put(
        "/answers",
        &(ANSWERS.to_owned() + "priority: on_demand_first\n"),
    );
    for args in [SETUP, &["check", "--answers", "/answers"]] {
        let refused = run(&host, &kit, args);
        assert_eq!(refused.exit, Exit::NotBuilt);
        assert_eq!(host.calls(), [""; 0]);
    }
}

const DRY_RUN: &[&str] = &["setup", "--answers", "/answers", "--dry-run"];

fn json_of(run: &Run) -> Value {
    assert_eq!(run.out.lines().count(), 1, "{}", run.out);
    serde_json::from_str(&run.out).expect("JSON")
}

fn digest_of(run: &Run) -> String {
    let mut lines = run.out.lines();
    let digest = lines.find_map(|line| line.strip_prefix("The digest of this plan: "));
    digest.expect("a digest").to_owned()
}

/// The host reads the dry run, accepts its risks, and says yes to that plan. No
/// other one is done.
#[test]
fn a_yes_to_a_plan_is_to_no_other() {
    let kit = kit(false);
    let host = host();
    let accepted = "accept_risks: [alpha-reliability]\n";
    host.put("/answers", &ANSWERS.replace(accepted, ""));
    let shown = run(&host, &kit, DRY_RUN);
    assert_eq!(shown.exit, Exit::Attention);
    let digest = digest_of(&shown);
    host.put("/answers", ANSWERS);
    let shown = run(&host, &kit, DRY_RUN);
    assert_eq!(shown.exit, Exit::Ok);
    assert_eq!(
        digest_of(&shown),
        digest,
        "accepting a risk changes no plan"
    );
    let json = run(&host, &kit, &[DRY_RUN, &["--json"]].concat());
    assert_eq!(json_of(&json)["digest"], json!(digest));

    let agreed = |digest: &str| {
        let args = [SETUP, &["--plan", digest]].concat();
        args.into_iter().map(str::to_owned).collect::<Vec<_>>()
    };
    let apply = |host: &SimulatedHost, kit: &Kit, digest: &str| {
        let args = agreed(digest);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        run(host, kit, &args)
    };
    type Change = fn(&SimulatedHost);
    let changes: [(&str, Change); 5] = [
        ("a price", |host| {
            host.put("/answers", &ANSWERS.replace("0.42", "0.24"));
        }),
        ("a commitment", |host| {
            host.put("/answers", &ANSWERS.replace("2027-03-01", "2037-03-01"));
        }),
        ("another group", |host| {
            let groups = host.text("/etc/group").expect("groups");
            host.put("/etc/group", &format!("{groups}hostmux:x:990:\n"));
        }),
        ("Docker's file", |host| {
            host.change(|content| {
                content.items.remove(CONFIGURATION);
                content.runtimes.remove("nvidia");
            });
        }),
        ("the settings are there", |host| {
            set_directory(host, "/etc/hostmux", 0o755);
        }),
    ];
    for (what, change) in changes {
        let host = support::host();
        change(&host);
        let before = host.content();
        let refused = apply(&host, &kit, &digest);
        assert_eq!(refused.exit, Exit::Attention, "{what}: {}", refused.text());
        refused.says("this is not the plan that `--plan` names");
        assert_ne!(digest_of(&refused), digest, "{what}");
        assert_eq!(host.calls(), [""; 0], "{what}");
        assert_same(&host.content(), &before, what);
    }
    // The marketplace's words for a risk are other ones now.
    let mut other = support::kit(false);
    other.marketplaces[0].risks[0]
        .says
        .push_str(" Or a lot more.");
    let refused = apply(&host, &other, &digest);
    assert_eq!(refused.exit, Exit::Attention);
    assert_eq!(host.calls(), [""; 0]);

    // Where a key is read from, and what kind of place it is.
    let source = "variable: ALPHA_KEY";
    for other in [
        "variable: OTHER_KEY",
        "file: /ALPHA_KEY",
        "file: /root/alpha-key",
    ] {
        host.put("/answers", &ANSWERS.replace(source, other));
        let shown = run(&host, &kit, DRY_RUN);
        assert_ne!(digest_of(&shown), digest, "{other}");
        assert!(!shown.text().contains("alpha-key"), "{}", shown.text());
        let refused = apply(&host, &kit, &digest);
        assert_eq!(refused.exit, Exit::Attention, "{other}");
        assert_eq!(host.calls(), [""; 0], "{other}");
    }
    host.put("/answers", ANSWERS);

    let done = apply(&host, &kit, &digest);
    assert_eq!(done.exit, Exit::Ok, "{}", done.text());
    for args in [
        &["setup", "--answers", "/answers", "--plan", &digest][..],
        &["setup", "--plan", &digest],
        &[DRY_RUN, &["--plan", &digest]].concat(),
        &["check", "--plan", &digest],
        &[SETUP, &["--plan", KEY]].concat(),
    ] {
        let refused = run(&host, &kit, args);
        assert_eq!(refused.exit, Exit::Usage, "{args:?}");
        assert!(!refused.text().contains(KEY));
    }
}

/// What starts again or reads its files again is in the plan, and so is what the
/// service's user can do.
#[test]
fn the_plan_says_what_starts_again_and_what_the_service_may_do() {
    let kit = kit(false);
    let host = host();
    let plan = run(&host, &kit, DRY_RUN);
    for says in [
        "Docker then reads the file again. Containers keep running. Whatever else was changed in \
         it since Docker last read it takes effect too",
        "systemd reads its files again, and services keep running",
        "If the coordinator runs, it starts again after this, or after a later change that it \
         needs too, and keeps every hold",
        "in the group docker, through which it reads the containers. Whoever is in that group can \
         do on this machine what root can",
    ] {
        plan.says(says);
    }
}

/// A repair that fails takes back what it did, and nothing that was there before
/// it: a coordinator may have a hold by then.
#[test]
fn a_failed_repair_leaves_what_an_earlier_run_did() {
    type Damage = fn(&SimulatedHost);
    fn service(host: &SimulatedHost, is_enabled: bool) {
        host.change(|content| {
            let service = content.services.get_mut("hostmux").expect("the service");
            (service.is_active, service.is_enabled) = (false, is_enabled);
        });
    }
    fn remove(host: &SimulatedHost, path: &str) {
        host.change(|content| drop(content.items.remove(path)));
    }
    let damages: [(&str, Damage); 6] = [
        ("stopped", |host| service(host, true)),
        ("disabled", |host| service(host, false)),
        ("no settings", |host| remove(host, SETTINGS)),
        ("no key", |host| remove(host, KEY_FILE)),
        ("another mode", |host| {
            host.change(|content| {
                if let Some(Item::File(file)) = content.items.get_mut(SETTINGS) {
                    file.mode = 0o600;
                }
            });
        }),
        ("Docker forgot", |host| {
            host.change(|content| assert!(content.runtimes.remove("nvidia-stock")));
        }),
    ];
    let kit = kit(false);
    for (what, damage) in damages {
        let clean = host();
        set_up(&clean, &kit);
        let good = clean.content();
        damage(&clean);
        clean.restart();
        set_up(&clean, &kit);
        let calls = clean.calls();
        assert!(calls.len() > 2, "{what}: {calls:?}");
        for (call, name) in calls.iter().enumerate() {
            for fault in [Fault::FailsBefore, Fault::FailsAfter] {
                let when = format!("{what}, {fault:?} at {call}, {name}");
                let host = host();
                set_up(&host, &kit);
                hold(&host);
                damage(&host);
                let (damaged, rows) = (host.content(), record(&host).changes);
                host.set_fault(call, fault);
                let failed = run(&host, &kit, SETUP);
                assert_eq!(failed.exit, Exit::Failed, "{when}: {}", failed.text());
                let after = host.content();
                for (path, item) in &damaged.items {
                    let now = after.items.get(path);
                    let is_kept = now == Some(item) || now == good.items.get(path);
                    assert!(is_kept || path == FILE, "{when}: {path}");
                }
                let was = damaged.services["hostmux"];
                let is = after.services["hostmux"];
                assert!(is.is_enabled || !was.is_enabled, "{when}");
                assert!(is.is_active || !was.is_active, "{when}");
                let places = |rows: &[hostmux::engine::record::Row]| -> Vec<String> {
                    rows.iter().map(|row| row.change.place()).collect()
                };
                let now = record(&host).changes;
                assert_eq!(places(&now), places(&rows), "{when}");
                host.restart();
                set_up(&host, &kit);
            }
        }
    }

    // It comes up and ends again.
    let host = host();
    set_up(&host, &kit);
    service(&host, true);
    let before = record(&host);
    host.set_crashes(true);
    let failed = run(&host, &kit, SETUP);
    assert_eq!(failed.exit, Exit::Failed);
    failed.says("does not stay up");
    let service = host.content().services["hostmux"];
    assert!(service.is_enabled && !service.is_active);
    assert_eq!(record(&host), before);
}

/// New settings, or a new file of systemd's, reach a coordinator that runs, and
/// one that cannot run with them gets the old ones back.
#[test]
fn a_new_file_reaches_the_coordinator_or_is_taken_back() {
    let kit = kit(false);
    let host = host();
    set_up(&host, &kit);
    hold(&host);
    has_older_settings(&host);
    let (settings, before) = (host.text(SETTINGS), record(&host));
    host.set_crashes_on(NEW);
    host.restart();
    let failed = run(&host, &kit, SETUP);
    assert_eq!(failed.exit, Exit::Failed, "{}", failed.text());
    failed.says("does not stay up");
    failed.says("What it had done of that step was undone");
    assert!(!failed.text().contains("seen to run before this"));
    assert_eq!(host.text(SETTINGS), settings);
    assert_eq!(record(&host), before);
    // With the old ones it is up again.
    assert!(host.content().services["hostmux"].is_active);
    host.set_crashes(false);
    host.restart();
    set_up(&host, &kit);
    assert_ne!(host.text(SETTINGS), settings);
    assert!(host.content().services["hostmux"].is_active);

    // An older hostmux wrote the unit.
    let new = host.text(UNIT).expect("the unit");
    has_older_unit(&host);
    host.restart();
    set_up(&host, &kit);
    assert_eq!(host.text(UNIT), Some(new));
    assert!(call_of(&host, "reload Systemd") < call_of(&host, "reload Coordinator"));
}

/// The new settings cannot be written, and the coordinator that runs has not seen them. It
/// is not started again for the old ones if that would end it.
#[test]
fn what_is_put_back_does_not_stop_a_coordinator_that_could_not_come_back() {
    let kit = kit(false);
    let made = || {
        let host = host();
        set_up(&host, &kit);
        has_older_settings(&host);
        host.restart();
        host
    };
    let copy = made();
    set_up(&copy, &kit);
    let write = call_of(&copy, &format!("write {SETTINGS}"));
    let host = made();
    host.set_fault(write, Fault::FailsBefore);
    host.before_call(write, |content| {
        let holds = content.items.get_mut("/var/lib/hostmux/holds.json");
        let Some(Item::File(file)) = holds else {
            panic!("the holds");
        };
        file.bytes = b"{ damaged".to_vec();
    });
    let failed = run(&host, &kit, SETUP);
    assert_eq!(failed.exit, Exit::Failed, "{}", failed.text());
    let calls = host.calls();
    assert!(
        !calls.contains(&"reload Coordinator".to_owned()),
        "{calls:?}"
    );
    assert!(host.content().services["hostmux"].is_active);
    // It may have read the new ones, for all that is known. So that is owed to it.
    let record = record(&host);
    let (_, state) = record.last_text(SETTINGS).expect("the settings");
    assert_eq!(state, State::Started);
    // They are still what setup last finished with, also once the file is gone: by them it
    // knows whom the coordinator watches.
    assert!(record.settled_text(SETTINGS).is_some());
}

/// The old files are no help if the program itself does not run, and a hold can be
/// live: the host is told that the coordinator is down.
#[test]
fn a_coordinator_that_is_down_after_a_failed_step_is_told() {
    type Damage = fn(&SimulatedHost);
    let damages: [(&str, Damage); 3] = [
        ("new settings", has_older_settings),
        ("a new unit", has_older_unit),
        ("no settings", |host| {
            host.change(|content| drop(content.items.remove(SETTINGS)));
        }),
    ];
    let kit = kit(false);
    for (what, damage) in damages {
        let host = host();
        set_up(&host, &kit);
        hold(&host);
        damage(&host);
        let (files, before) = ([UNIT, SETTINGS].map(|path| host.text(path)), record(&host));
        host.set_crashes(true);
        let failed = run(&host, &kit, SETUP);
        assert_eq!(failed.exit, Exit::Failed, "{what}: {}", failed.text());
        failed.says("does not stay up");
        failed.says("The coordinator was seen to run before this, and is not seen to stay up now");
        failed.says("The files are as they were before, and it does not run with them either");
        assert!(!failed.text().contains("This of it is still there"));
        assert_eq!(
            [UNIT, SETTINGS].map(|path| host.text(path)),
            files,
            "{what}"
        );
        assert_eq!(record(&host), before, "{what}");
        // The program is put right, and systemd starts it the next time.
        host.set_crashes(false);
        host.restart();
        host.reload(Reload::Coordinator).expect("it starts");
        host.restart();
        set_up(&host, &kit);
        assert!(host.content().services["hostmux"].is_active, "{what}");
    }
}

/// systemd does not answer from this look on, until somebody mends it.
fn setup_unseen(host: &SimulatedHost, kit: &Kit, first: usize, what: &'static str) -> Run {
    let clock = ManualClock::default();
    for _ in 0..first {
        clock.during_sleep(|| {});
    }
    let silent = host.clone();
    clock.during_sleep(move || silent.break_down(what));
    let ran = run_at(&clock, host, kit, SETUP, Typist::default(), true);
    host.mend();
    ran
}

/// A coordinator that was started may work, and may have given somebody a GPU. That systemd
/// does not say so is no reason to stop it, or to start it once more with the old files.
#[test]
fn a_coordinator_that_cannot_be_looked_at_is_left_running() {
    let kit = kit(false);
    let count = |host: &SimulatedHost, name: &str| {
        let calls = host.calls();
        calls.iter().filter(|call| call.starts_with(name)).count()
    };
    let goes_on = |host: &SimulatedHost, when: &str| {
        host.restart();
        set_up(host, &kit);
        assert!(host.content().services["hostmux"].is_active, "{when}");
        let rows = record(host).changes;
        assert!(rows.iter().all(|row| row.state == State::Done), "{when}");
    };
    for first in 0..3 {
        // The first start.
        let host = host();
        let ran = setup_unseen(&host, &kit, first, "systemctl");
        assert_eq!(ran.exit, Exit::Failed, "{first}: {}", ran.text());
        ran.says("whether the service hostmux stays up cannot be told");
        ran.says("the service hostmux: it was made, and stays");
        ran.says("Whether the coordinator runs now cannot be told");
        assert!(!ran.text().contains("does not stay up"), "{}", ran.text());
        assert_eq!(count(&host, "stop hostmux"), 0, "{first}");
        assert!(host.content().services["hostmux"].is_active, "{first}");
        goes_on(&host, "the first start");

        // New settings for one that runs and has a hold.
        let host = support::host();
        set_up(&host, &kit);
        hold(&host);
        has_older_settings(&host);
        let new = host.text(SETTINGS);
        host.restart();
        let ran = setup_unseen(&host, &kit, first, "systemctl");
        assert_eq!(ran.exit, Exit::Failed, "{first}: {}", ran.text());
        assert_ne!(host.text(SETTINGS), new, "{first}");
        assert_eq!(count(&host, "reload Coordinator"), 1, "{first}");
        assert!(host.content().services["hostmux"].is_active, "{first}");
        goes_on(&host, "new settings");
    }

    // It stays up, and then the step itself cannot be looked at.
    let host = support::host();
    set_up(&host, &kit);
    hold(&host);
    has_older_settings(&host);
    host.restart();
    let ran = setup_unseen(&host, &kit, 1, SETTINGS);
    assert_eq!(ran.exit, Exit::Failed, "{}", ran.text());
    ran.says("/etc/hostmux/coordinator.json: it was made, and stays");
    assert!(!ran.text().contains("Whether the coordinator runs now"));
    assert_eq!(count(&host, "reload Coordinator"), 1);
    goes_on(&host, "settings that cannot be read");
}

/// One look at a coordinator that keeps ending gets no answer, and later every look does. It is
/// down then, and what brought it down goes, in the first setup and with new settings.
#[test]
fn one_look_without_an_answer_does_not_leave_a_coordinator_down() {
    let kit = kit(false);
    for silent in [0, 1, 4, 9] {
        let missed = |host: &SimulatedHost| {
            let clock = ManualClock::default();
            for look in 0..=silent + 1 {
                let host = host.clone();
                clock.during_sleep(move || match look == silent {
                    true => host.break_down("systemctl"),
                    false => host.mend(),
                });
            }
            let ran = run_at(&clock, host, &kit, SETUP, Typist::default(), true);
            assert_eq!(ran.exit, Exit::Failed, "{silent}: {}", ran.text());
            ran.says("does not stay up");
            ran.says("What it had done of that step was undone");
            for wrong in [
                "it was made, and stays",
                "seen to run before this",
                "cannot be told",
            ] {
                assert!(!ran.text().contains(wrong), "{silent}: {}", ran.text());
            }
        };

        let host = host();
        set_up(&host, &kit);
        hold(&host);
        has_older_settings(&host);
        let (settings, before) = (host.text(SETTINGS), record(&host));
        host.set_crashes_on(NEW);
        host.restart();
        missed(&host);
        assert_eq!(host.text(SETTINGS), settings, "{silent}");
        assert_eq!(record(&host), before, "{silent}");
        assert!(host.content().services["hostmux"].is_active, "{silent}");

        // None ran before the first start, so nobody is told that one did.
        let host = support::host();
        let before = host.content();
        host.set_crashes(true);
        missed(&host);
        let service = host.content().services["hostmux"];
        assert!(!service.is_active && !service.is_enabled, "{silent}");
        host.restart();
        let gone = run(&host, &kit, UNINSTALL);
        assert_eq!(gone.exit, Exit::Ok, "{silent}: {}", gone.text());
        assert_same(&apart_from_state(&host), &before, "undone");
    }
}

/// A machine that does not answer one read, whichever that is, has no coordinator started that
/// was never started or that the host stopped. The next run gets out, on either way.
#[test]
fn a_read_that_fails_starts_no_coordinator() {
    let kit = kit(false);
    let gets_out = |cut: &dyn Fn() -> (SimulatedHost, String), before: &Content, when: &str| {
        for goes_on in [true, false] {
            let (host, text) = cut();
            host.restart();
            if goes_on {
                let again = run(&host, &kit, SETUP);
                assert_eq!(again.exit, Exit::Ok, "{when}: {text}\n{}", again.text());
                assert!(host.content().services["hostmux"].is_active, "{when}");
                let rows = record(&host).changes;
                assert!(rows.iter().all(|row| row.state == State::Done), "{when}");
            }
            let gone = run(&host, &kit, UNINSTALL);
            assert_eq!(gone.exit, Exit::Ok, "{when}: {text}\n{}", gone.text());
            assert_same(&apart_from_state(&host), before, when);
        }
    };
    let start = "start hostmux".to_owned();

    let clean = host();
    let before = clean.content();
    clean.restart();
    set_up(&clean, &kit);
    let reads = clean.reads();
    assert!(reads > 100, "{reads}");
    for read in 0..reads {
        let when = format!("a first setup, read {read}");
        let cut = || {
            let host = host();
            host.set_silent_read(read);
            let ran = run(&host, &kit, SETUP);
            // Its own step is the only one that starts it, and has it start with the machine.
            let calls = host.calls();
            let started = calls.iter().position(|call| *call == start);
            let own = calls.iter().position(|call| call == "enable hostmux");
            assert!(
                started.is_none() || own < started && own.is_some(),
                "{when}: {calls:?}"
            );
            host.restart();
            let is_on_record = record(&host).service("hostmux").is_some();
            let services = host.content().services;
            let is_up = services.get("hostmux").is_some_and(|it| it.is_active);
            assert!(is_on_record || !is_up, "{when}: {}", ran.text());
            (host, ran.text())
        };
        gets_out(&cut, &before, &when);
    }

    let stopped = || {
        let host = host();
        set_up(&host, &kit);
        has_older_unit(&host);
        host.run("hostmux", false).expect("the host stops it");
        host.restart();
        host
    };
    let clean = stopped();
    run(&clean, &kit, &["repair", "--yes"]);
    call_of(&clean, &format!("write {UNIT}"));
    let reads = clean.reads();
    assert!(reads > 20, "{reads}");
    for read in 0..reads {
        let when = format!("a repair, read {read}");
        let cut = || {
            let host = stopped();
            host.set_silent_read(read);
            let ran = run(&host, &kit, &["repair", "--yes"]);
            assert!(!host.calls().contains(&start), "{when}: {}", ran.text());
            assert!(!host.content().services["hostmux"].is_active, "{when}");
            (host, ran.text())
        };
        gets_out(&cut, &before, &when);
    }
}

/// Whether anybody has a GPU is asked once more when the service has stopped. By then the file
/// of holds and setup's record can both be out of reach.
#[test]
fn an_uninstall_does_not_take_a_record_that_it_cannot_read_for_nobody() {
    let kit = kit(false);
    let ready = || {
        let host = host();
        set_up(&host, &kit);
        host.restart();
        host
    };
    let clean = ready();
    assert_eq!(run(&clean, &kit, UNINSTALL).exit, Exit::Ok);
    let calls = clean.calls();
    let stop = calls.iter().position(|call| call == "stop hostmux");
    let host = ready();
    host.before_call(stop.expect("a stop"), |content| {
        content.items.remove(BOOK);
        content.items.insert(FILE.to_owned(), Item::Link);
    });
    let ran = run(&host, &kit, UNINSTALL);
    assert_eq!(ran.exit, Exit::Attention, "{}", ran.text());
    ran.says("whether it was lost cannot be told");
    assert!(host.text(SETTINGS).is_some());
    assert!(host.calls().contains(&"start hostmux".to_owned()));
}

/// A marketplace with a key is added to a coordinator that runs and has a hold.
/// Wherever a run stops, on the way there, back, or at the uninstall, no settings
/// name a key that is not there, and a coordinator that starts again runs.
#[test]
fn a_key_is_there_as_long_as_the_settings_name_it() {
    let kit = kit(false);
    let added = || {
        let host = host();
        host.put("/answers", "format: 1\nmarketplaces:\n");
        set_up(&host, &kit);
        host.put("/answers", ANSWERS);
        host.restart();
        host
    };
    let check = |host: &SimulatedHost, when: &str| {
        let names_it = host
            .text(SETTINGS)
            .is_some_and(|text| text.contains(KEY_FILE));
        let is_there = host.content().items.contains_key(KEY_FILE);
        assert!(is_there || !names_it, "{when}");
    };
    let before = host().content();
    let clean = added();
    hold(&clean);
    set_up(&clean, &kit);
    for (call, name) in clean.calls().iter().enumerate() {
        for fault in FAULTS {
            let when = format!("{fault:?} at {call}, {name}");
            let host = added();
            hold(&host);
            host.set_fault(call, fault);
            let stopped = run(&host, &kit, SETUP);
            assert_eq!(stopped.exit, Exit::Failed, "{when}");
            assert!(!stopped.text().contains("seen to run before this") || host.has_ended());
            assert!(host.content().services["hostmux"].is_active, "{when}");
            check(&host, &when);
            host.restart();
            set_up(&host, &kit);
            check(&host, &when);
        }
    }
    // The settings do not suit the coordinator: it goes on with the old ones.
    let host = added();
    hold(&host);
    host.set_crashes_on(KEY_FILE);
    let failed = run(&host, &kit, SETUP);
    assert_eq!(failed.exit, Exit::Failed, "{}", failed.text());
    failed.says("machine-settings failed");
    assert!(!failed.text().contains("seen to run before this"));
    assert!(host.content().services["hostmux"].is_active);
    assert!(!host.text(SETTINGS).expect("settings").contains(KEY_FILE));

    let clean = added();
    set_up(&clean, &kit);
    clean.restart();
    assert_eq!(run(&clean, &kit, UNINSTALL).exit, Exit::Ok);
    assert_same(&apart_from_state(&clean), &before, "uninstalled");
    let calls = clean.calls();
    assert_eq!(calls[0], "stop hostmux");
    for (call, name) in calls.iter().enumerate() {
        for fault in FAULTS {
            let when = format!("uninstall, {fault:?} at {call}, {name}");
            let host = added();
            set_up(&host, &kit);
            host.set_fault(call, fault);
            assert_ne!(run(&host, &kit, UNINSTALL).exit, Exit::Ok, "{when}");
            check(&host, &when);
            host.restart();
            assert_eq!(run(&host, &kit, UNINSTALL).exit, Exit::Ok, "{when}");
            assert_same(&apart_from_state(&host), &before, &when);
        }
    }
    // Someone gets a GPU right before the service stops: it runs again.
    let host = added();
    set_up(&host, &kit);
    let twin = support::host();
    hold(&twin);
    let book = twin.content().items[BOOK].clone();
    host.restart();
    host.before_call(0, move |content| {
        content.items.insert(BOOK.to_owned(), book);
    });
    let refused = run(&host, &kit, UNINSTALL);
    assert_eq!(refused.exit, Exit::Attention, "{}", refused.text());
    refused.says("The service was started again");
    assert!(host.content().services["hostmux"].is_active);
    check(&host, "refused");
}

/// The runtime comes and goes under containers that run: none is touched, and one that
/// was made with it can still be started again.
#[test]
fn a_runtime_stays_as_long_as_a_container_was_made_with_it() {
    let kit = kit(false);
    let host = support::host();
    let of = |name: &str, runtime: &str| (name.to_owned(), runtime.to_owned());
    let others = [of("theirs", "nvidia"), of("plain", "runc")];
    host.change(|content| content.containers.extend(others.clone()));
    set_up(&host, &kit);
    assert_eq!(host.content().containers, others.clone().into());

    // One that has stopped counts too.
    host.change(|content| content.containers.extend([of("renter", "nvidia-stock")]));
    let configuration = host.text(CONFIGURATION);
    let left = run(&host, &kit, UNINSTALL);
    assert_eq!(left.exit, Exit::Attention, "{}", left.text());
    left.says("these were made with this one: renter.");
    // It is named once, and nobody is told to take out what a container needs.
    let (_, end) = left.out.split_once("This is left:").expect("the end");
    assert_eq!(end.matches("the runtime nvidia-stock").count(), 1, "{end}");
    assert!(!end.contains("take the entry out"), "{end}");
    assert_eq!(host.text(CONFIGURATION), configuration);
    assert!(host.content().runtimes.contains("nvidia-stock"));
    assert_eq!(host.content().containers.len(), 3);
    // Everything else has gone, and what is left is on record.
    assert_eq!(record(&host).changes.len(), 1);

    host.change(|content| drop(content.containers.remove("renter")));
    let undone = run(&host, &kit, UNINSTALL);
    assert_eq!(undone.exit, Exit::Ok, "{}", undone.text());
    assert_eq!(host.text(CONFIGURATION).as_deref(), Some(DOCKER));
}

/// What a dry run of an uninstall can see that the uninstall would leave, it says. The uninstall
/// then exits with 4, and only then.
#[test]
fn a_dry_run_says_what_an_uninstall_would_leave() {
    const ALERTS: &str = "/etc/hostmux/alerts.json";
    const NOTES: &str = "/etc/hostmux/notes\u{202e}";
    let kit = kit(false);
    let says: &[(&str, &[&str])] = &[
        ("nothing", &[]),
        ("container", &["these were made with this one: renter."]),
        (
            "docker is stopped",
            &["whether a container needs it cannot be told"],
        ),
        ("default", &["its `default-runtime` names nvidia-stock"]),
        (
            "entry",
            &["the entry was changed since. By hand: once no container was made with it"],
        ),
        (
            "no JSON",
            &["(line 1, column 1). Put that right in the file, and uninstall again"],
        ),
        (
            "twice",
            &["it has one field twice. Put that right in the file, and uninstall again"],
        ),
        (
            "link",
            &["Put a plain text file with the same content in its place, and uninstall again"],
        ),
        (
            "notes",
            &["/etc/hostmux stays, because this stays in it: notes "],
        ),
        ("alerts", &["your own /etc/hostmux/alerts.json is in it"]),
        (
            "alerts unread",
            &["your own /etc/hostmux/alerts.json is in it"],
        ),
        (
            "both",
            &[
                "your own /etc/hostmux/alerts.json is in it",
                "This stays in it too: notes ",
            ],
        ),
        (
            "settings",
            &[
                "coordinator.json stays as it is now: it was changed since",
                "/etc/hostmux stays, because this stays in it: coordinator.json",
            ],
        ),
        ("group", &["its group stays, because other users are in it"]),
    ];
    for (case, says) in says {
        let host = host();
        set_up(&host, &kit);
        match *case {
            "nothing" => {}
            "container" => host.change(|content| {
                let renter = ("renter".to_owned(), "nvidia-stock".to_owned());
                content.containers.extend([renter]);
            }),
            "docker is stopped" => host.change(|content| {
                content.services.get_mut("docker").expect("it").is_active = false;
            }),
            "default" => edit(
                &host,
                CONFIGURATION,
                "\"live-restore\"",
                "\"default-runtime\": \"nvidia-stock\",\n    \"live-restore\"",
            ),
            "entry" => edit(&host, CONFIGURATION, "nvidia-container-runtime", "other"),
            "no JSON" => host.put(CONFIGURATION, "{"),
            "twice" => host.put(CONFIGURATION, "{\"debug\": true, \"debug\": true}"),
            "link" => put(&host, CONFIGURATION, Item::Link),
            "notes" => host.put(NOTES, "mine"),
            "alerts" => host.put(ALERTS, "{}"),
            "alerts unread" => {
                host.put(ALERTS, "{}");
                host.break_down(ALERTS);
            }
            "both" => {
                host.put(ALERTS, "{}");
                host.put(NOTES, "mine");
            }
            "settings" => edit(&host, SETTINGS, "never_displace", "on_demand_first"),
            "group" => edit(
                &host,
                "/etc/group",
                "hostmux:x:997:",
                "hostmux:x:997:somebody",
            ),
            _ => unreachable!("{case}"),
        }
        let before = host.content();
        let dry = run(&host, &kit, &["uninstall", "--dry-run"]);
        assert_eq!(dry.exit, Exit::Ok, "{case}: {}", dry.text());
        assert_same(&host.content(), &before, case);
        for text in *says {
            dry.says(text);
        }
        assert!(!dry.text().contains('\u{202e}'));
        let stays = "If something of this stays, this command says so again and exits with 4";
        assert_eq!(dry.text().contains(stays), !says.is_empty(), "{case}");
        let real = run(&host, &kit, UNINSTALL);
        let exit = if says.is_empty() {
            Exit::Ok
        } else {
            Exit::Attention
        };
        assert_eq!(real.exit, exit, "{case}: {}", real.text());
        if ["entry", "no JSON", "twice", "link"].contains(case) {
            // The way on that it names.
            says.iter().for_each(|text| real.says(text));
            host.put(CONFIGURATION, DOCKER);
            let again = run(&host, &kit, UNINSTALL);
            assert_eq!(again.exit, Exit::Ok, "{}", again.text());
        }
    }
}

/// No answer to a look is no word that nothing is there.
#[test]
fn what_an_uninstall_cannot_look_at_is_not_taken_for_gone() {
    const ALERTS: &str = "/etc/hostmux/alerts.json";
    let kit = kit(false);
    let machine = || {
        let host = host();
        set_up(&host, &kit);
        host.put(ALERTS, "{}");
        host.restart();
        host
    };
    let host = machine();
    host.break_down("/etc/hostmux");
    let dry = run(&host, &kit, &["uninstall", "--dry-run"]);
    assert_eq!(dry.exit, Exit::Ok, "{}", dry.text());
    dry.says("/etc/hostmux, if that can be done, which cannot be told:");
    dry.says("this command stops there and exits with 1");
    // What depends on it is not said for sure either.
    host.mend();
    host.break_down(KEY_FILE);
    host.change(|content| drop(content.items.remove(ALERTS)));
    let dry = run(&host, &kit, &["uninstall", "--dry-run"]);
    dry.says("/etc/hostmux, unless this stays in it, which cannot be told: alpha.key");
    assert!(!dry.text().contains("stays, because"), "{}", dry.text());

    let reads = {
        let host = machine();
        host.set_silent_read(usize::MAX);
        run(&host, &kit, UNINSTALL);
        host.reads()
    };
    let mut was_untold = false;
    for read in 0..reads {
        let host = machine();
        host.set_silent_read(read);
        let undone = run(&host, &kit, UNINSTALL);
        assert_ne!(undone.exit, Exit::Ok, "{read}: {}", undone.text());
        let text = undone.text();
        let Some((_, end)) = text.split_once("This is left:") else {
            continue;
        };
        assert!(end.contains(ALERTS), "{read}: {text}");
        was_untold |= end.contains("something is in it, and what cannot be told");
    }
    assert!(was_untold);
}

/// The documents have the host make this file. It is theirs, and it is named before and after.
#[test]
fn the_hosts_own_file_for_alerts_is_named_and_stays() {
    const ALERTS: &str = "/etc/hostmux/alerts.json";
    let kit = kit(false);
    let host = host();
    set_up(&host, &kit);
    host.put(ALERTS, "{}");
    let dry = run(&host, &kit, &["uninstall", "--dry-run"]);
    assert_eq!(dry.exit, Exit::Ok, "{}", dry.text());
    dry.says("/etc/hostmux stays as long as your own /etc/hostmux/alerts.json is in it");
    let undone = run(&host, &kit, UNINSTALL);
    assert_eq!(undone.exit, Exit::Attention, "{}", undone.text());
    undone.says("your own /etc/hostmux/alerts.json is in it");
    let (_, end) = undone.out.split_once("This is left:").expect("the end");
    assert_eq!(end.matches("- /etc/hostmux").count(), 1, "{end}");
    assert_eq!(host.text(ALERTS).as_deref(), Some("{}"));

    host.change(|content| drop(content.items.remove(ALERTS)));
    let undone = run(&host, &kit, UNINSTALL);
    assert_eq!(undone.exit, Exit::Ok, "{}", undone.text());
    assert!(!host.content().items.contains_key("/etc/hostmux"));
}

/// Docker keeps the runtimes that it has when its file names none any more.
#[test]
fn a_runtime_that_docker_remembers_is_told_and_blocks_nothing() {
    let kit = kit(false);
    for text in [Some("{\n    \"debug\": true\n}\n"), None] {
        let host = host();
        host.change(|content| {
            content.runtimes.remove("nvidia");
            content.items.remove(CONFIGURATION);
        });
        if let Some(text) = text {
            host.put(CONFIGURATION, text);
        }
        let before = host.content();
        set_up(&host, &kit);
        let undone = run(&host, &kit, UNINSTALL);
        assert_eq!(undone.exit, Exit::Ok, "{}", undone.text());
        undone.says("Docker still knows the runtime nvidia-stock, which no file names any more");
        assert_eq!(apart_from_state(&host).items, before.items);
        let nothing = run(&host, &kit, UNINSTALL);
        assert_eq!(nothing.exit, Exit::Ok, "{}", nothing.text());
        set_up(&host, &kit);
    }
}

#[test]
fn a_runtime_that_docker_starts_containers_with_by_default_stays() {
    let kit = kit(false);
    let host = host();
    set_up(&host, &kit);
    edit(
        &host,
        CONFIGURATION,
        "\"live-restore\"",
        "\"default-runtime\": \"nvidia-stock\",\n    \"live-restore\"",
    );
    let text = host.text(CONFIGURATION);
    let left = run(&host, &kit, UNINSTALL);
    assert_eq!(left.exit, Exit::Attention, "{}", left.text());
    left.says("its `default-runtime` names nvidia-stock");
    assert_eq!(host.text(CONFIGURATION), text);
    assert_eq!(record(&host).changes.len(), 1);
}

/// The field has gone from the file, and Docker has not forgotten it. It refuses
/// the file then, and tells nobody.
#[test]
fn a_default_runtime_that_only_docker_remembers_is_told() {
    let kit = kit(false);
    let host = host();
    set_up(&host, &kit);
    let text = host.text(CONFIGURATION).expect("a file");
    let field = "\"default-runtime\": \"nvidia-stock\",\n    \"live-restore\"";
    edit(&host, CONFIGURATION, "\"live-restore\"", field);
    host.reload(Reload::Docker).expect("Docker reads it");
    host.put(CONFIGURATION, &text);
    let undone = run(&host, &kit, UNINSTALL);
    assert_eq!(undone.exit, Exit::Ok, "{}", undone.text());
    undone.says("unless Docker had it as its `default-runtime`");
    assert!(host.content().runtimes.contains("nvidia-stock"));
    set_up(&host, &kit);
}

/// The key's owner is known by the user's number, so the user goes last, also if it
/// was made when the settings were on record already.
#[test]
fn a_key_goes_although_an_earlier_uninstall_left_the_settings() {
    let kit = kit(false);
    let host = host();
    let settings = "/etc/hostmux/coordinator.json";
    for removes_key in [false, true] {
        set_up(&host, &kit);
        edit(&host, settings, "\"format\": 1", "\"format\":  1");
        let left = run(&host, &kit, UNINSTALL);
        assert_eq!(left.exit, Exit::Attention, "{}", left.text());
        host.change(|content| drop(content.items.remove(settings)));
        if removes_key {
            host.change(|content| drop(content.items.remove(KEY_FILE)));
        }
        set_up(&host, &kit);
        let done = run(&host, &kit, UNINSTALL);
        assert_eq!(done.exit, Exit::Ok, "{}", done.text());
        assert!(!host.content().items.contains_key(KEY_FILE));
    }
}

/// Whoever can change it has what Docker starts as root.
#[test]
fn a_runtime_that_others_can_change_is_not_given_to_docker() {
    let program = "/usr/bin/nvidia-container-runtime";
    let changes: [fn(&mut u32, &mut u32); 3] = [
        |mode, _| *mode = 0o775,
        |mode, _| *mode = 0o757,
        |_, uid| *uid = 1000,
    ];
    for path in [program, "/usr/bin", "/usr"] {
        for change in changes {
            let host = host();
            host.change(|content| match content.items.get_mut(path) {
                Some(Item::Program { mode, uid, .. } | Item::Directory(mode, uid, _)) => {
                    change(mode, uid);
                }
                _ => panic!("{path}"),
            });
            let refused = run(&host, &kit(false), SETUP);
            assert_eq!(refused.exit, Exit::Attention, "{path}");
            refused.says(&format!("others than root can change {path}, and Docker"));
            assert_eq!(host.calls(), [""; 0], "{path}");
        }
    }
}

/// A run was stopped while it wrote the key, and someone put their own file there.
#[test]
fn a_half_written_key_does_not_stay_beside_someones_file() {
    let kit = kit(false);
    let whole = host();
    set_up(&whole, &kit);
    let host = host();
    let call = call_of(&whole, &format!("write {KEY_FILE}"));
    host.set_fault(call, Fault::EndsWithin);
    run(&host, &kit, SETUP);
    host.restart();
    let beside = format!("{KEY_FILE}.hostmux-new");
    assert!(host.text(&beside).is_some_and(|text| text.contains(KEY)));
    host.put(KEY_FILE, "someone's\n");
    let left = run(&host, &kit, UNINSTALL);
    assert_eq!(left.exit, Exit::Attention, "{}", left.text());
    assert_eq!(host.text(KEY_FILE).as_deref(), Some("someone's\n"));
    assert_eq!(host.text(&beside), None);
}

/// The new settings end the coordinator, and someone stops it before the old ones
/// are back. It ran before, so it is started with them.
#[test]
fn a_coordinator_that_was_stopped_meanwhile_is_tried_with_its_old_files() {
    let kit = kit(false);
    let host = host();
    set_up(&host, &kit);
    has_older_settings(&host);
    host.set_crashes_on(NEW);
    host.restart();
    let copy = {
        run(&host, &kit, SETUP);
        host.calls()
    };
    let written = format!("write {SETTINGS}");
    let back = copy.iter().rposition(|call| *call == written);
    host.restart();
    host.before_call(back.expect("it is put back"), |content| {
        let service = content.services.get_mut("hostmux").expect("the service");
        service.is_active = false;
    });
    let failed = run(&host, &kit, SETUP);
    assert_eq!(failed.exit, Exit::Failed, "{}", failed.text());
    assert!(!failed.text().contains("is not seen to stay up now"));
    assert!(host.content().services["hostmux"].is_active);
}

/// The coordinator kept ending because of its old settings. The new ones cure it
/// before its own step comes, and nothing is left to do there.
#[test]
fn a_step_that_an_earlier_one_did_is_not_a_changed_machine() {
    use hostmux::engine::host::Look;

    let kit = kit(false);
    let mut is_awaited = false;
    // It is found running only now and then.
    for looks in 0..3 {
        let host = host();
        set_up(&host, &kit);
        has_older_settings(&host);
        host.set_crashes_on("\"machine\": 2");
        host.reload(Reload::Coordinator).expect("it starts");
        for _ in 0..looks {
            host.service("hostmux").expect("a service");
        }
        let done = run(&host, &kit, SETUP);
        assert_eq!(done.exit, Exit::Ok, "{looks}: {}", done.text());
        let text = done.text();
        is_awaited |= text.contains("Looking whether the coordinator stays up");
    }
    assert!(is_awaited);
}

/// A run was stopped before it made something, and someone else made one since.
#[test]
fn what_someone_made_after_a_stopped_run_is_theirs() {
    let kit = kit(false);
    let clean = host();
    set_up(&clean, &kit);
    let host = host();
    host.set_fault(call_of(&clean, "add the user hostmux"), Fault::EndsBefore);
    run(&host, &kit, SETUP);
    host.restart();
    add_user(&host, "hostmux:x:990:990::/srv/other:/usr/sbin/nologin");
    let users = host.text("/etc/passwd");
    let left = run(&host, &kit, UNINSTALL);
    assert_eq!(left.exit, Exit::Attention, "{}", left.text());
    left.says("the user hostmux: it is not as setup makes it");
    assert_eq!(host.text("/etc/passwd"), users);

    // Setup's own belongs to the coordinator's user, and is closed to all others.
    for (mode, uid) in [(0o600, 0), (0o644, 997)] {
        let host = support::host();
        let call = call_of(&clean, &format!("write {KEY_FILE}"));
        host.set_fault(call, Fault::EndsBefore);
        run(&host, &kit, SETUP);
        host.restart();
        host.put(KEY_FILE, "theirs");
        host.change(|content| {
            if let Some(Item::File(file)) = content.items.get_mut(KEY_FILE) {
                (file.mode, file.uid) = (mode, uid);
            }
        });
        let left = run(&host, &kit, UNINSTALL);
        assert_eq!(left.exit, Exit::Attention, "{}", left.text());
        left.says("it is not as setup wrote it");
        assert_eq!(host.text(KEY_FILE).as_deref(), Some("theirs"));
    }
}

/// Root undoes what the record says, so it may name nothing but hostmux's own.
#[test]
fn a_record_that_names_anything_else_is_refused() {
    let kit = kit(false);
    let good = {
        let host = host();
        set_up(&host, &kit);
        host.text(FILE).expect("a record")
    };
    let file = |path: &str, mode: u32| {
        json!({
            "kind": "file", "path": path, "text": "x", "mode": mode, "group": "root",
            "before": null, "reload": "systemd",
        })
    };
    let directory =
        |path: &str| json!({ "kind": "directory", "path": path, "mode": 0o755, "owner": "root" });
    let runtime = |path: &str, name: &str| {
        json!({ "kind": "runtime", "path": path, "entry": {
            "name": name, "program": "/usr/bin/nvidia-container-runtime", "text": "",
            "made_file": false, "made_table": false,
        }})
    };
    let user = |name: &str| json!({ "kind": "user", "name": name, "home": "/var/lib/hostmux", "joins_group": false });
    let service = |name: &str| json!({ "kind": "service", "name": name, "was_enabled": false, "was_active": false });
    let key = |path: &str| json!({ "kind": "key", "path": path, "marketplace": "a", "key": "b", "owner": "root" });
    let rows = [
        (true, file("/etc/hostmux/x.json", 0o640)),
        (false, file("/etc/hostmux/../shadow", 0o640)),
        (false, file("/etc/hostmux/x", 0o666)),
        (false, file("/etc/hostmux/a/b", 0o640)),
        (false, file("/etc/hostmuxed", 0o640)),
        (false, file("/etc/systemd/system/ssh.service", 0o644)),
        (true, directory("/etc/docker")),
        (false, directory("/var/lib")),
        (false, runtime("/etc/other.json", "nvidia-stock")),
        (false, runtime(CONFIGURATION, "nvidia")),
        (false, user("www-data")),
        (false, service("docker")),
        (false, key("/root/.ssh/authorized_keys")),
    ];
    for (is_own, change) in rows {
        let host = host();
        let mut text: Value = serde_json::from_str(&good).expect("JSON");
        let changes = text["changes"].as_array_mut().expect("rows");
        let mut row = changes[0].clone();
        row["change"] = change.clone();
        changes.push(row);
        set_directory(&host, DIRECTORY, 0o700);
        host.put(FILE, &text.to_string());
        let read = hostmux::engine::record::Record::read(&host);
        assert_eq!(read.is_ok(), is_own, "{change}");
        if is_own {
            continue;
        }
        for args in [&["check"][..], SETUP, UNINSTALL] {
            let refused = run(&host, &kit, args);
            assert_eq!(refused.exit, Exit::Attention, "{change} {args:?}");
            refused.says("it names something that setup never changes");
        }
        assert_eq!(host.calls(), [""; 0]);
    }
}

/// E2: a coordinator that setup started had its file, so without it nobody can tell who has
/// a GPU, whether it runs or not.
#[test]
fn a_coordinator_without_its_book_cannot_be_told() {
    let kit = kit(false);
    let host = host();
    set_up(&host, &kit);
    host.change(|content| drop(content.items.remove(BOOK)));
    host.restart();
    let refused = run(&host, &kit, UNINSTALL);
    assert_eq!(refused.exit, Exit::Attention, "{}", refused.text());
    refused.says("Whether someone has a GPU cannot be told");
    assert_eq!(host.calls(), [""; 0]);
    let set = |is_changing: bool| {
        host.change(|content| {
            let service = content.services.get_mut("hostmux").expect("the service");
            (service.is_active, service.is_changing) = (false, is_changing);
        });
    };
    // systemd is about to start it.
    set(true);
    let refused = run(&host, &kit, UNINSTALL);
    assert_eq!(refused.exit, Exit::Attention, "{}", refused.text());
    refused.says("stop it with `systemctl stop hostmux`");
    assert_eq!(host.calls(), [""; 0]);
    set(false);
    let refused = run(&host, &kit, UNINSTALL);
    assert_eq!(refused.exit, Exit::Attention, "{}", refused.text());
    refused.says("`hostmux repair --lost-holds` shows what is still known");
    assert_eq!(host.calls(), [""; 0]);
}

/// The record goes once, with the last change.
#[test]
fn the_record_is_removed_once() {
    let kit = kit(false);
    let host = host();
    host.put("/answers", "format: 1\nmarketplaces:\n");
    set_up(&host, &kit);
    host.restart();
    assert_eq!(run(&host, &kit, UNINSTALL).exit, Exit::Ok);
    let calls = host.calls();
    for path in [FILE, DIRECTORY] {
        let call = format!("remove {path}");
        assert_eq!(calls.iter().filter(|it| **it == call).count(), 1, "{path}");
    }
}

/// Someone gets a GPU while the question is on the screen: the service is not
/// even stopped for it.
#[test]
fn holds_are_read_again_after_the_yes_to_an_uninstall() {
    let kit = kit(false);
    let host = host();
    set_up(&host, &kit);
    host.restart();
    let theirs = host.clone();
    let person = Typist {
        is_there: true,
        lines: ["yes".to_owned()].into(),
        meanwhile: Some(Box::new(move || hold(&theirs))),
        ..Typist::default()
    };
    let refused = run_as(&host, &kit, &["uninstall"], person, true);
    assert_eq!(refused.exit, Exit::Attention, "{}", refused.text());
    refused.says("A hold is live");
    assert_eq!(host.calls(), [""; 0]);
}

/// Another run was at work while the plan was on the screen.
#[test]
fn a_record_that_changed_since_the_plan_stops_the_run() {
    let kit = kit(false);
    let other = host();
    set_up(&other, &kit);
    let host = host();
    set_directory(&host, "/var/lib/hostmux-setup", 0o700);
    let theirs = other.content().items;
    let machine = host.clone();
    let person = Typist {
        is_there: true,
        lines: ["yes".to_owned()].into(),
        meanwhile: Some(Box::new(move || {
            machine.change(|content| {
                content.items.insert(FILE.to_owned(), theirs[FILE].clone());
            });
        })),
        ..Typist::default()
    };
    let args = ["setup", "--answers", "/answers"];
    let refused = run_as(&host, &kit, &args, person, true);
    assert_eq!(refused.exit, Exit::Attention, "{}", refused.text());
    refused.says("another run changed this machine meanwhile");
    assert_eq!(host.calls(), [""; 0]);
}

/// Someone puts a file of their own there after the last look.
#[test]
fn a_file_that_came_since_the_last_look_is_not_replaced() {
    let kit = kit(false);
    let clean = host();
    set_up(&clean, &kit);
    let host = host();
    // The call before it writes it down.
    let call = call_of(&clean, &format!("write {SETTINGS}")) - 1;
    let theirs = clean.content().items[UNIT].clone();
    host.before_call(call, move |content| {
        content.items.insert(SETTINGS.to_owned(), theirs);
    });
    let failed = run(&host, &kit, SETUP);
    assert_eq!(failed.exit, Exit::Failed, "{}", failed.text());
    failed.says("/etc/hostmux/coordinator.json is not as planned");
    assert_eq!(host.text(SETTINGS), clean.text(UNIT));
}

/// Someone puts a key there after the last look, and it looks as setup's own would.
/// The step fails, and what it takes back is not theirs.
#[test]
fn what_someone_made_during_a_failed_step_is_theirs() {
    let kit = kit(false);
    let clean = host();
    set_up(&clean, &kit);
    let host = host();
    // The call before it writes it down.
    let call = call_of(&clean, &format!("write {KEY_FILE}")) - 1;
    let mut theirs = clean.content().items[KEY_FILE].clone();
    if let Item::File(file) = &mut theirs {
        file.bytes = b"theirs".to_vec();
    }
    host.before_call(call, move |content| {
        content.items.insert(KEY_FILE.to_owned(), theirs);
    });
    let failed = run(&host, &kit, SETUP);
    assert_eq!(failed.exit, Exit::Failed, "{}", failed.text());
    failed.says("/etc/hostmux/alpha.key is there already");
    assert_eq!(host.text(KEY_FILE).as_deref(), Some("theirs"));
    let rows = record(&host).changes;
    assert!(rows.iter().all(|row| row.change.place() != KEY_FILE));
}

/// Whoever can write the answers says what root does.
#[test]
fn answers_that_someone_else_can_change_are_refused() {
    let kit = kit(false);
    for (mode, uid, says) in [
        (0o666, 0, "others can write it"),
        (0o664, 0, "others can write it"),
        (0o644, 1001, "it belongs to another user"),
        (0o644, 1000, ""),
        (0o600, 0, ""),
    ] {
        let host = host();
        host.set_variable("SUDO_UID", "1000");
        host.change(|content| {
            if let Some(Item::File(file)) = content.items.get_mut("/answers") {
                (file.mode, file.uid) = (mode, uid);
            }
        });
        for args in [&["check", "--answers", "/answers"][..], DRY_RUN, SETUP] {
            let run = run(&host, &kit, args);
            if says.is_empty() {
                assert_eq!(run.exit, Exit::Ok, "{mode:o} {uid}: {}", run.text());
                continue;
            }
            assert_eq!(run.exit, Exit::Failed, "{mode:o} {uid}");
            run.says(says);
            assert_eq!(host.calls(), [""; 0]);
        }
    }
}

/// A machine can hand every core dump to someone else's program.
#[cfg(target_os = "linux")]
#[test]
fn a_run_that_was_given_a_key_leaves_no_core_dump() {
    use nix::sys::prctl::{get_dumpable, set_dumpable};
    let run = run_typing(&host(), &kit(false), &["setup"], TYPED);
    assert_eq!(run.exit, Exit::Ok);
    assert!(!get_dumpable().expect("the system tells"));
    // Nor does one that only read the answers: a key can be there by mistake.
    let host = host();
    host.put("/answers", KEY);
    // The other tests of this process set it too, so one try can miss a fault.
    for command in ["check", "setup"].repeat(200) {
        set_dumpable(true).expect("the system does it");
        let args = [command, "--answers", "/answers", "--dry-run"];
        assert_eq!(support::run(&host, &kit(false), &args).exit, Exit::Failed);
        assert!(!get_dumpable().expect("the system tells"), "{command}");
    }
}

/// A program that asked for JSON gets it for a failure too, with every field.
#[test]
fn a_failure_is_json_when_that_was_asked_for() {
    let mut kit = kit(false);
    kit.can_displace = false;
    let host = host();
    let fields = |run: &Run| -> Vec<String> {
        let document = json_of(run);
        let fields = document.as_object().expect("an object");
        fields.keys().cloned().collect()
    };
    let whole = fields(&run(&host, &kit, &["check", "--json"]));
    let later = ANSWERS.replace("listing: create", "listing: create\n    other: 1");
    let cases = [
        ("[", Exit::Failed, "failed"),
        (later.as_str(), Exit::Failed, "failed"),
        (
            "format: 1\nmarketplaces: { alpha: }\n",
            Exit::Attention,
            "needs_attention",
        ),
        (
            "format: 1\nmarketplaces:\npriority: on_demand_first\n",
            Exit::NotBuilt,
            "not_in_this_build",
        ),
        (
            "format: 1\nmarketplaces: { epsilon: }\n",
            Exit::NotBuilt,
            "not_in_this_build",
        ),
    ];
    for (answers, exit, status) in cases {
        host.put("/answers", answers);
        let dry_run = [DRY_RUN, &["--json"]].concat();
        for args in [&["check", "--answers", "/answers", "--json"][..], &dry_run] {
            // `check` shows a plan for answers that leave something out.
            if args[0] == "check" && exit == Exit::Attention {
                continue;
            }
            let failed = run(&host, &kit, args);
            assert_eq!(failed.exit, exit, "{answers}: {}", failed.text());
            assert_eq!(fields(&failed), whole);
            let document = json_of(&failed);
            assert_eq!(document["status"], status);
            let problem = document["problem"].as_str().expect("a reason");
            failed.says(&format!("hostmux: {problem}. Nothing was changed."));
        }
    }
}

/// A step of a marketplace that is not chosen any more was stopped half-way. It is
/// no work for a setup that does without it.
#[test]
fn a_stopped_step_of_a_marketplace_no_longer_chosen_is_no_work() {
    let kit = kit(false);
    let clean = host();
    set_up(&clean, &kit);
    let before = support::host().content();
    let host = host();
    host.set_fault(
        call_of(&clean, &format!("write {KEY_FILE}")),
        Fault::EndsAfter,
    );
    run(&host, &kit, SETUP);
    host.put("/answers", "format: 1\nmarketplaces:\n");
    host.restart();
    set_up(&host, &kit);
    host.restart();
    let again = run(&host, &kit, SETUP);
    assert_eq!(again.exit, Exit::Ok, "{}", again.text());
    again.says("Nothing is missing");
    assert!(!again.text().contains("An earlier run was stopped"));
    assert_eq!(host.calls(), [""; 0]);
    host.put("/answers", ANSWERS);
    assert_eq!(run(&host, &kit, UNINSTALL).exit, Exit::Ok);
    assert_same(&apart_from_state(&host), &before, "undone");
}

/// Wherever a run ends, and whatever step ends it, the new start that a change needs is made
/// by the next one: what was written last was read after that.
#[test]
fn a_new_start_that_is_owed_is_never_lost() {
    let kit = kit(false);
    let gone = [UNIT, KEY_FILE, SETTINGS];
    let broken = || {
        let host = host();
        set_up(&host, &kit);
        host.change(|content| {
            content
                .items
                .retain(|path, _| !gone.contains(&path.as_str()))
        });
        host.restart();
        host
    };
    let whole = broken();
    set_up(&whole, &kit);
    let count = whole.calls().len();
    assert!(count > 5);
    for call in 0..count {
        for fault in [
            Fault::FailsBefore,
            Fault::FailsAfter,
            Fault::EndsBefore,
            Fault::EndsAfter,
        ] {
            let host = broken();
            host.set_fault(call, fault);
            let cut = run(&host, &kit, SETUP);
            let mut calls = host.calls();
            if matches!(fault, Fault::FailsBefore | Fault::EndsBefore) && calls.len() > call {
                // It was not made.
                calls.remove(call);
            }
            host.restart();
            let when = format!("{fault:?} at {call}: {}", cut.text());
            let again = run(&host, &kit, SETUP);
            assert_eq!(again.exit, Exit::Ok, "{when}\n{}", again.text());
            assert!(host.content().services["hostmux"].is_active, "{when}");
            calls.extend(host.calls());
            let last = |is_one: &dyn Fn(&str) -> bool| calls.iter().rposition(|it| is_one(it));
            let written = last(&|it| gone.iter().any(|path| it == format!("write {path}")));
            let read = last(&|it| it == "reload Coordinator");
            assert!(read >= written, "{when}: {calls:?}");
        }
    }
}

/// The service's file waits for the settings to be read with them, and those cannot be
/// written. The host puts them back from a copy, so no later step needs the coordinator to
/// start again, and it has still not read the service's file.
#[test]
fn a_new_start_is_owed_until_it_is_made() {
    let kit = kit(false);
    for fault in [Fault::FailsBefore, Fault::EndsBefore] {
        let host = host();
        set_up(&host, &kit);
        let copy = host.content().items[SETTINGS].clone();
        let remove = |host: &SimulatedHost| {
            host.change(|content| {
                content.items.remove(SETTINGS);
                content.items.remove(UNIT);
            });
            host.restart();
        };
        remove(&host);
        set_up(&host, &kit);
        let call = call_of(&host, &format!("write {SETTINGS}"));
        let is_settled = |host: &SimulatedHost| {
            let record = record(host);
            [UNIT, SETTINGS]
                .iter()
                .all(|path| matches!(record.last_text(path), Some((_, State::Done))))
        };
        assert!(is_settled(&host));

        remove(&host);
        host.set_fault(call, fault);
        assert_ne!(run(&host, &kit, SETUP).exit, Exit::Ok);
        assert!(host.text(UNIT).is_some());
        assert!(!host.calls().contains(&"reload Coordinator".to_owned()));
        host.restart();
        assert!(!is_settled(&host));
        host.change(|content| drop(content.items.insert(SETTINGS.to_owned(), copy)));
        assert_eq!(run(&host, &kit, SETUP).exit, Exit::Ok);
        call_of(&host, "reload Coordinator");
        assert!(is_settled(&host));
        host.restart();
        set_up(&host, &kit);
        assert_eq!(host.calls(), [""; 0]);
    }
}

/// Nor is it owed for longer than that. A run that is cut off after the coordinator has read
/// everything leaves no second start to the next one.
#[test]
fn a_new_start_that_was_made_is_not_owed_any_more() {
    let kit = kit(false);
    let broken = || {
        let host = host();
        set_up(&host, &kit);
        host.change(|content| {
            content.items.remove(SETTINGS);
            content.items.remove(UNIT);
        });
        host.restart();
        host
    };
    let whole = broken();
    set_up(&whole, &kit);
    let last = whole.calls().len() - 1;
    assert!(call_of(&whole, "reload Coordinator") + 1 < last);
    let host = broken();
    host.set_fault(last, Fault::EndsBefore);
    run(&host, &kit, SETUP);
    host.restart();
    set_up(&host, &kit);
    assert!(!host.calls().contains(&"reload Coordinator".to_owned()));
}

/// The new start that is left to the end of a run, because what it waited for came by itself.
/// A look at systemd that gets no answer there does not say that the coordinator is down, and
/// the host is told what stays.
#[test]
fn a_new_start_at_the_end_tells_no_answer_from_down() {
    let kit = kit(false);
    let ready = || {
        let host = host();
        set_up(&host, &kit);
        let copy = host.content().items[SETTINGS].clone();
        host.change(|content| {
            content.items.remove(SETTINGS);
            content.items.remove(UNIT);
        });
        host.restart();
        (host, copy)
    };
    let (first, _) = ready();
    set_up(&first, &kit);
    let write = call_of(&first, &format!("write {UNIT}"));
    // Somebody puts the settings back while the service's file is written.
    let owed = || {
        let (host, copy) = ready();
        host.before_call(write, |content| {
            content.items.insert(SETTINGS.to_owned(), copy);
        });
        host
    };
    let whole = owed();
    set_up(&whole, &kit);
    assert_eq!(
        whole
            .calls()
            .iter()
            .filter(|it| *it == "reload Coordinator")
            .count(),
        1
    );
    let reads = whole.reads();
    let mut stayed = 0;
    for read in 0..reads {
        let host = owed();
        host.set_silent_read(read);
        let ran = run(&host, &kit, SETUP);
        let text = ran.text();
        assert!(!text.contains("not seen to stay up"), "{read}: {text}");
        if text.contains("The coordinator may not have started again since") {
            stayed += 1;
            assert!(!text.contains("was undone"), "{read}: {text}");
        }
        assert!(host.content().services["hostmux"].is_active, "{read}");
        host.restart();
        set_up(&host, &kit);
        let rows = record(&host).changes;
        assert!(rows.iter().all(|row| row.state == State::Done), "{read}");
    }
    assert!(stayed > 0);

    // One that ends with what it reads is down, and is told so.
    let host = owed();
    host.set_crashes(true);
    let ran = run(&host, &kit, SETUP);
    ran.says("not seen to stay up now");
    ran.says("The coordinator may not have started again since");
}

/// systemd takes no service without a file out of those that start with the machine. So nothing is
/// stopped for it, and the host is told how to go on, which works.
#[test]
fn an_uninstall_without_the_services_file_says_how_to_go_on() {
    let kit = kit(false);
    for (are_settings_gone, again) in [(false, "repair"), (true, "setup")] {
        let host = host();
        let before = host.content();
        set_up(&host, &kit);
        let settings = are_settings_gone.then_some(SETTINGS);
        host.change(|content| {
            content.items.remove(UNIT);
            settings.map(|path| content.items.remove(path));
        });
        host.restart();
        for args in [&["uninstall", "--dry-run"][..], UNINSTALL] {
            let refused = run(&host, &kit, args);
            assert_eq!(refused.exit, Exit::Attention, "{}", refused.text());
            refused.says("the file of the service hostmux");
            refused.says(&format!("`sudo hostmux {again}` puts the file there again"));
            let has_stop = refused.text().contains("`systemctl stop hostmux`");
            assert_eq!(has_stop, !are_settings_gone);
            assert_eq!(host.calls(), [""; 0]);
        }
        assert!(host.content().services["hostmux"].is_active);
        match are_settings_gone {
            true => set_up(&host, &kit),
            false => assert_eq!(run(&host, &kit, &["repair", "--yes"]).exit, Exit::Ok),
        }
        host.restart();
        let gone = run(&host, &kit, UNINSTALL);
        assert_eq!(gone.exit, Exit::Ok, "{}", gone.text());
        assert_same(&apart_from_state(&host), &before, "undone");
    }
}

/// A repair holds the service's file back while the coordinator runs and would not start again. So
/// the refusal names the stop that ends that, and with it the uninstall gets to its end.
#[test]
fn an_uninstall_gets_past_a_repair_that_holds_the_services_file_back() {
    for name in [
        "no key",
        "an open key",
        "another's key",
        "no user",
        "no group",
    ] {
        let (host, kit) = set_up_as(0);
        for name in ["no unit", name] {
            let (_, happens) = HAPPENINGS.iter().find(|it| it.0 == name).expect("it");
            happens(&host);
        }
        let refuses = || {
            let refused = run(&host, &kit, UNINSTALL);
            assert_eq!(refused.exit, Exit::Attention, "{name}: {}", refused.text());
            refused.says(
                "If it holds that back, stop the coordinator with `systemctl stop hostmux` once \
                 nobody has a GPU, and repair again. Then uninstall again",
            );
            assert_eq!(host.calls(), [""; 0], "{name}");
        };
        refuses();
        run(&host, &kit, &["repair", "--yes"]);
        assert_eq!(host.text(UNIT), None, "{name}: held back");
        host.restart();
        refuses();
        assert!(host.content().services["hostmux"].is_active, "{name}");
        host.change(|content| {
            let service = content.services.get_mut("hostmux").expect("it");
            service.is_active = false;
        });
        run(&host, &kit, &["repair", "--yes"]);
        assert!(host.text(UNIT).is_some(), "{name}: put there");
        host.restart();
        let gone = run(&host, &kit, UNINSTALL);
        assert_ne!(gone.exit, Exit::Failed, "{name}: {}", gone.text());
        let text = gone.text();
        assert!(
            !text.contains("puts the file there again"),
            "{name}: {text}"
        );
        assert_eq!(host.text(UNIT), None, "{name}");
        assert!(!host.content().services.contains_key("hostmux"), "{name}");
    }
}

#[test]
fn an_uninstall_that_cannot_look_at_the_services_file_says_how_to_go_on() {
    let (host, kit) = set_up_as(0);
    host.break_down(UNIT);
    for args in [&["uninstall", "--dry-run"][..], UNINSTALL] {
        let untold = run(&host, &kit, args);
        assert_eq!(untold.exit, Exit::Failed, "{}", untold.text());
        untold.says(&format!("Put that right first: `ls -l {UNIT}` shows"));
        untold.says("Then uninstall again. Nothing was changed.");
        assert_eq!(host.calls(), [""; 0]);
    }
    host.mend();
    assert_eq!(run(&host, &kit, UNINSTALL).exit, Exit::Ok);
}

/// Something that happened to the machine since setup, or that does not answer.
type Happening = (&'static str, fn(&SimulatedHost));

fn put(host: &SimulatedHost, path: &str, item: Item) {
    host.change(|content| drop(content.items.insert(path.to_owned(), item)));
}

/// Removes a file, or a directory with all that is in it.
fn remove(host: &SimulatedHost, path: &str) {
    let inside = format!("{path}/");
    host.change(|content| {
        let items = &mut content.items;
        items.retain(|it, _| it != path && !it.starts_with(&inside));
    });
}

/// The same if it is there: another happening can have come first.
fn replace(host: &SimulatedHost, path: &str, from: &str, to: &str) {
    if let Some(text) = host.text(path) {
        host.put(path, &text.replace(from, to));
    }
}

fn has_rights(host: &SimulatedHost, path: &str, mode: u32, uid: u32) {
    host.change(|content| {
        if let Some(Item::File(file)) = content.items.get_mut(path) {
            (file.mode, file.uid) = (mode, uid);
        }
    });
}

fn has_no_row(host: &SimulatedHost, path: &str) {
    let text = host.text(path).expect("the rows");
    let rows = text.lines().filter(|row| !row.starts_with("hostmux:"));
    host.put(
        path,
        &rows.map(|row| format!("{row}\n")).collect::<String>(),
    );
}

const HAPPENINGS: &[Happening] = &[
    ("nothing", |_| {}),
    // Docker and its file.
    ("a container", |host| {
        let of = ("renter".to_owned(), "nvidia-stock".to_owned());
        host.change(|content| content.containers.extend([of]));
    }),
    ("Docker is stopped", |host| {
        host.change(|content| {
            let docker = content.services.get_mut("docker").expect("Docker");
            docker.is_active = false;
        });
    }),
    ("Docker does not answer", |host| host.break_down("docker")),
    ("the default runtime", |host| {
        let to = "\"default-runtime\": \"nvidia-stock\", \"live-restore\"";
        replace(host, CONFIGURATION, "\"live-restore\"", to);
    }),
    ("another entry", |host| {
        replace(host, CONFIGURATION, "nvidia-container-runtime", "other");
    }),
    ("no JSON", |host| host.put(CONFIGURATION, "{")),
    ("a field twice", |host| {
        host.put(CONFIGURATION, "{\"debug\": true, \"debug\": true}");
    }),
    ("no configuration", |host| remove(host, CONFIGURATION)),
    ("a linked configuration", |host| {
        put(host, CONFIGURATION, Item::Link);
    }),
    ("an unread configuration", |host| {
        host.break_down(CONFIGURATION)
    }),
    ("a file of Docker's", |host| {
        host.put("/etc/docker/key.json", "{}")
    }),
    ("a rest of the configuration", |host| {
        host.put("/etc/docker/daemon.json.hostmux-new", "{}");
    }),
    // What is in setup's directory.
    ("a note", |host| host.put("/etc/hostmux/notes", "x")),
    ("a directory", |host| {
        put(host, "/etc/hostmux/more", Item::Directory(0o755, 0, 0));
    }),
    ("alerts", |host| host.put("/etc/hostmux/alerts.json", "{}")),
    ("a rest of nothing", |host| {
        host.put("/etc/hostmux/notes.hostmux-new", "x");
    }),
    ("a rest of the settings", |host| {
        host.put("/etc/hostmux/coordinator.json.hostmux-new", "{}");
    }),
    ("a rest of the key", |host| {
        host.put("/etc/hostmux/alpha.key.hostmux-new", "x");
    }),
    ("other settings", |host| {
        replace(host, SETTINGS, "never_displace", "on_demand_first");
    }),
    ("no settings", |host| remove(host, SETTINGS)),
    ("linked settings", |host| put(host, SETTINGS, Item::Link)),
    ("unread settings", |host| host.break_down(SETTINGS)),
    ("an open key", |host| has_rights(host, KEY_FILE, 0o644, 997)),
    ("another's key", |host| {
        has_rights(host, KEY_FILE, 0o600, 1000)
    }),
    ("no key", |host| remove(host, KEY_FILE)),
    ("an unread key", |host| host.break_down(KEY_FILE)),
    ("no directory", |host| remove(host, "/etc/hostmux")),
    ("a linked directory", |host| {
        remove(host, "/etc/hostmux");
        put(host, "/etc/hostmux", Item::Link);
    }),
    ("an unread directory", |host| {
        host.break_down("/etc/hostmux")
    }),
    // The service.
    ("no unit", |host| remove(host, UNIT)),
    ("another unit", |host| {
        replace(host, UNIT, "[Unit]", "[Unit]\n#")
    }),
    ("a unit that is a directory", |host| {
        put(host, UNIT, Item::Directory(0o755, 0, 0));
    }),
    ("an unread unit", |host| host.break_down(UNIT)),
    ("systemd does not answer", |host| {
        host.break_down("systemctl")
    }),
    ("a stopped service", |host| {
        host.change(|content| {
            let service = content.services.get_mut("hostmux").expect("it");
            service.is_active = false;
        });
    }),
    ("a disabled service", |host| {
        host.change(|content| {
            let service = content.services.get_mut("hostmux").expect("it");
            service.is_enabled = false;
        });
    }),
    // The user.
    ("a member", |host| {
        let row = "hostmux:x:997:";
        replace(host, "/etc/group", row, &format!("{row}somebody"));
    }),
    ("another home", |host| {
        replace(host, "/etc/passwd", "/var/lib/hostmux", "/home/x");
    }),
    ("no user", |host| has_no_row(host, "/etc/passwd")),
    ("no group", |host| has_no_row(host, "/etc/group")),
    ("unread users", |host| host.break_down("/etc/passwd")),
    ("unread groups", |host| host.break_down("/etc/group")),
    // What is written down.
    ("no holds", |host| remove(host, BOOK)),
    ("unread holds", |host| host.break_down(BOOK)),
    ("an unread record", |host| host.break_down(FILE)),
];

/// How a machine was before setup: with Docker's file, without it, without its directory, and with
/// something in the plan that cannot be undone.
fn set_up_as(start: usize) -> (SimulatedHost, Kit) {
    let (host, kit) = (host(), kit(start == 3));
    match start {
        1 => remove(&host, CONFIGURATION),
        2 => remove(&host, "/etc/docker"),
        _ => {}
    }
    if matches!(start, 1 | 2) {
        host.change(|content| {
            content.runtimes.remove("nvidia");
        });
    }
    set_up(&host, &kit);
    host.restart();
    (host, kit)
}

/// Holds what an uninstall does against what its dry run had said right before it. The error says
/// where they differ.
fn hold_to_the_dry_run(host: &SimulatedHost, kit: &Kit) -> Result<(), String> {
    let before = host.content();
    let dry = run(host, kit, &["uninstall", "--dry-run"]);
    assert_same(&host.content(), &before, "a dry run changes nothing");
    host.restart();
    let real = run(host, kit, UNINSTALL);
    let said = dry.text();
    let differs = |what: &str| {
        let (dry, real) = (dry.exit, format!("{:?}: {}", real.exit, real.text()));
        Err(format!(
            "{what}\nTHE DRY RUN {dry:?}: {said}\nTHE RUN {real}"
        ))
    };
    if dry.exit != Exit::Ok {
        let is_same = real.exit == dry.exit && host.content() == before;
        return match is_same {
            true => Ok(()),
            false => differs("the dry run refused, and the run did not"),
        };
    }
    host.mend();
    let is_setups = |path: &str| {
        let path = path.strip_suffix(".hostmux-new").unwrap_or(path);
        let own = [UNIT, CONFIGURATION, FILE, DIRECTORY, "/etc/docker"];
        own.contains(&path)
            || [SETTINGS, KEY_FILE, "/etc/hostmux", "/etc/hostmux-alpha"].contains(&path)
    };
    let now = host.content().items;
    let mut gone = before.items.keys().filter(|path| !now.contains_key(*path));
    if let Some(path) = gone.find(|path| !is_setups(path)) {
        return differs(&format!("{path} is not setup's, and has gone"));
    }
    let left: Vec<String> = match host.text(FILE) {
        Some(_) => {
            let rows = record(host).changes.into_iter().map(|row| row.change);
            let rows = rows.filter(|change| *change != Change::Holds);
            rows.map(|change| change.place()).collect()
        }
        None => Vec::new(),
    };
    let first_untold = said.find(", if that can be done, which cannot be told");
    let has_stopped = real.exit == Exit::Failed;
    for place in &left {
        // The item of the list that is about it.
        let starts = ["", ",", " stays"].map(|next| format!("- {place}{next} "));
        let Some(at) = starts.iter().filter_map(|start| said.find(start)).min() else {
            return differs(&format!("{place} is not named"));
        };
        let item = said[at + 2..].split(" - ").next().unwrap_or_default();
        let is_said = item.contains(" stays") || item.contains("cannot be told");
        // The first item that cannot be told begins before that is said of it.
        let is_after = has_stopped && first_untold.is_some_and(|untold| untold < at);
        if !is_said && !is_after {
            return differs(&format!("{place} stays, and that was not said"));
        }
    }
    if let Some(place) = said_to_stay(&said).find(|place| !has_stopped && !left.contains(place)) {
        return differs(&format!("{place} was said to stay, and has gone"));
    }
    for place in ["/etc/hostmux", "/etc/docker"] {
        let Some((sure, untold)) = said_to_be_in(&said, place).filter(|_| !has_stopped) else {
            continue;
        };
        let inside = format!("{place}/");
        let names = now.keys().filter_map(|path| path.strip_prefix(&inside));
        let names: BTreeSet<&str> = names.filter(|name| !name.contains('/')).collect();
        if let Some(name) = sure.iter().find(|name| !names.contains(name.as_str())) {
            return differs(&format!("{name} was said to stay in {place}, and has gone"));
        }
        let is_named = |name: &str| sure.iter().chain(&untold).any(|it| it == name);
        if let Some(name) = names.iter().find(|name| !is_named(name)) {
            return differs(&format!("{name} stays in {place}, and that was not said"));
        }
    }
    let is_said = match real.exit {
        Exit::Ok => !said.contains(" stays "),
        Exit::Failed => said.contains("exits with 1"),
        _ => said.contains("exits with 4"),
    };
    match is_said {
        true => Ok(()),
        false => differs("this exit status was not said"),
    }
}

/// What a dry run says for sure stays.
fn said_to_stay(said: &str) -> impl Iterator<Item = String> {
    let (_, list) = said.split_once("in this order:").unwrap_or(("", said));
    let items = list
        .split(" - ")
        .map(|item| item.trim_start_matches([' ', '-']));
    let stays = items.filter_map(|item| {
        let ways = [" stays as ", " stays, because "];
        ways.iter().find_map(|way| item.split_once(way))
    });
    stays.map(|(place, _)| place.to_owned())
}

/// The names that a dry run says stay in a directory, and those that may. None if it names none.
fn said_to_be_in(said: &str, place: &str) -> Option<(Vec<String>, Vec<String>)> {
    let starts = [" stays", ", unless "].map(|next| format!("- {place}{next}"));
    let at = starts.iter().find_map(|start| said.find(start))?;
    let item = said[at + 2..].split(" - ").next().unwrap_or_default();
    // What follows the list ends its last item.
    let item = item.split(" If something of this").next()?;
    let named = |starts: [&str; 2]| -> Vec<String> {
        let lists = starts.iter().filter_map(|start| item.split_once(start));
        let lists = lists.map(|(_, rest)| rest.split(". ").next().unwrap_or_default());
        let names = lists.flat_map(|list| list.trim_end_matches('.').split(", "));
        names.map(str::to_owned).collect()
    };
    let mut sure = named(["because this stays in it: ", "This stays in it too: "]);
    if item.contains("your own /etc/hostmux/alerts.json is in it") {
        sure.push("alerts.json".to_owned());
    }
    let untold = named([
        "This may stay in it too: ",
        "unless this stays in it, which cannot be told: ",
    ]);
    let names_any = !sure.is_empty() || !untold.is_empty();
    names_any.then_some((sure, untold))
}

/// Whatever an uninstall leaves and however it ends, its dry run had said it, or had said that it
/// cannot be told. Every two happenings together, from each start in turn. `EVERY_THREE=1` plays
/// each three from each start, which wants `--release`.
#[test]
fn an_uninstall_does_what_its_dry_run_said() {
    let is_wide = std::env::var_os("EVERY_THREE").is_some();
    let mut cases = Vec::new();
    for one in 0..HAPPENINGS.len() {
        for two in one..HAPPENINGS.len() {
            match is_wide {
                true => {
                    let threes = (two..HAPPENINGS.len()).map(|three| [one, two, three]);
                    cases.extend(threes.flat_map(|it| (0..4).map(move |start| (start, it))));
                }
                false => cases.push(((one + two) % 4, [one, two, two])),
            }
        }
    }
    let mut wrong = Vec::new();
    for (start, case) in &cases {
        let (host, kit) = set_up_as(*start);
        let mut happened = BTreeSet::new();
        for at in case {
            let (name, happens) = HAPPENINGS[*at];
            if happened.insert(name) {
                happens(&host);
            }
        }
        if let Err(why) = hold_to_the_dry_run(&host, &kit) {
            wrong.push(format!("{happened:?}, from {start}: {why}"));
        }
    }
    println!("{} uninstalls", cases.len());
    let first = wrong[..wrong.len().min(3)].join("\n\n");
    let (wrong, cases) = (wrong.len(), cases.len());
    assert_eq!(wrong, 0, "of {cases}:\n{first}");
}

/// The host lets the agents of these marketplaces ask, by hand. This build can connect neither.
fn lets_ask(host: &SimulatedHost, names: &[&str]) {
    let entries = names.iter();
    let entries = entries.map(|name| json!({ "marketplace": name, "uid": 991 }));
    let text = host.text(SETTINGS).expect("the settings");
    let mut settings: Value = serde_json::from_str(&text).expect("JSON");
    settings["cooperating"] = entries.collect();
    write_settings(host, &format!("{settings:#}\n"));
}

fn write_settings(host: &SimulatedHost, text: &str) {
    host.change(|content| {
        let Some(Item::File(file)) = content.items.get_mut(SETTINGS) else {
            panic!("the settings");
        };
        file.bytes = text.as_bytes().to_vec();
    });
}

/// What `systemctl restart hostmux` does.
fn starts_again(host: &SimulatedHost) {
    host.run("hostmux", false).expect("it stops");
    host.run("hostmux", true).expect("it starts");
    host.restart();
}

/// Beta has a GPU through the coordinator.
fn beta_holds(host: &SimulatedHost) {
    const HOLDS: &str = "/var/lib/hostmux/holds.json";
    hold(host);
    let book = host.text(HOLDS).expect("the holds");
    host.put(HOLDS, &book.replace("alpha", "beta"));
}

const CHECK: &[&str] = &["check", "--answers", "/answers"];

/// Setup would write settings without a marketplace that it does not know, whose agent could then
/// ask for nothing. No command sends the host there.
#[test]
fn a_marketplace_whose_agent_asks_is_not_lost_from_settings_that_were_changed() {
    let kit = kit(false);
    for (names, title) in [(["beta"], "Beta"), (["omega"], "`omega`")] {
        let host = host();
        set_up(&host, &kit);
        lets_ask(&host, &names);
        for has_read in [false, true] {
            if has_read {
                starts_again(&host);
            }
            let before = host.content();
            for args in [&["status"][..], &["repair"], SETUP, CHECK] {
                let ran = run(&host, &kit, args);
                let text = ran.text();
                assert!(!text.to_lowercase().contains("move"), "{args:?}: {text}");
                ran.says(title);
                ran.says(&format!("Leave {SETTINGS} where it is"));
                assert_same(&host.content(), &before, "nothing changes");
            }
            assert_eq!(run(&host, &kit, SETUP).exit, Exit::Attention);
        }
        // The coordinator goes by them, which is a fact and no trouble.
        assert_eq!(run(&host, &kit, &["repair"]).exit, Exit::Ok);
    }
}

/// The settings are gone, or are setup's own again, while the coordinator goes by those that name
/// the marketplace.
#[test]
fn setup_asks_the_coordinator_that_runs_whom_it_lets_ask() {
    let kit = kit(false);
    for is_gone in [true, false] {
        for is_held in [false, true] {
            let host = host();
            set_up(&host, &kit);
            let own = host.text(SETTINGS).expect("the settings");
            lets_ask(&host, &["beta"]);
            starts_again(&host);
            if is_held {
                beta_holds(&host);
            }
            match is_gone {
                true => host.change(|content| drop(content.items.remove(SETTINGS))),
                false => write_settings(&host, &own),
            }
            let before = host.content();
            for args in [SETUP, CHECK] {
                let ran = run(&host, &kit, args);
                assert_eq!(ran.exit, Exit::Attention, "{}", ran.text());
                ran.says("Beta");
                assert_same(&host.content(), &before, "nothing changes");
            }
            // With the coordinator stopped only the hold still speaks of it.
            host.run("hostmux", false).expect("it stops");
            host.restart();
            let ran = run(&host, &kit, SETUP);
            match is_held {
                true => {
                    let exit = if is_gone { Exit::Ok } else { Exit::Attention };
                    assert_eq!(ran.exit, exit, "{}", ran.text());
                    ran.says("Beta has GPU-00000000");
                    ran.says("`hostmux release 0123456789abcdef` ends it, once nobody is there");
                }
                false => assert_eq!(ran.exit, Exit::Ok, "{}", ran.text()),
            }
        }
    }
}

/// The settings are gone, and the coordinator that runs does not say by which it goes.
#[test]
fn setup_writes_no_settings_anew_over_a_coordinator_that_does_not_answer() {
    let kit = kit(false);
    let host = host();
    set_up(&host, &kit);
    lets_ask(&host, &["beta"]);
    starts_again(&host);
    host.change(|content| drop(content.items.remove(SETTINGS)));
    host.set_coordinator(Some(std::sync::Arc::new(|_, _, _| {
        Err(hostmux::local::client::Silence::Unclear(
            "it is late".to_owned(),
        ))
    })));
    let before = host.content();
    let ran = run(&host, &kit, SETUP);
    assert_eq!(ran.exit, Exit::Failed, "{}", ran.text());
    ran.says("whether it lets the agent of another marketplace ask cannot be told");
    assert_same(&host.content(), &before, "nothing changes");
}

/// The way that the refusal names ends it, and setup goes on.
#[test]
fn a_marketplace_whose_agent_asks_is_ended_by_the_host() {
    let kit = kit(false);
    let host = host();
    set_up(&host, &kit);
    lets_ask(&host, &["beta"]);
    starts_again(&host);
    let refused = run(&host, &kit, SETUP);
    refused.says("take Beta out of the file");
    refused.says("`systemctl restart hostmux`");
    lets_ask(&host, &[]);
    starts_again(&host);
    let ran = run(&host, &kit, SETUP);
    assert_eq!(ran.exit, Exit::Ok, "{}", ran.text());
    assert_eq!(run(&host, &kit, UNINSTALL).exit, Exit::Ok);
}

/// Without hostmux its agent would ask and get no answer. This build knows nothing of it, so it
/// says what it cannot look at.
#[test]
fn an_uninstall_refuses_while_the_agent_of_a_marketplace_that_it_cannot_connect_may_ask() {
    let kit = kit(false);
    for (names, title) in [(["beta"], "Beta"), (["omega"], "`omega`")] {
        let host = host();
        set_up(&host, &kit);
        let own = host.text(SETTINGS).expect("the settings");
        lets_ask(&host, &names);
        starts_again(&host);
        let refuses = |what: &[&str]| {
            let before = host.content();
            for args in [UNINSTALL, &["uninstall", "--dry-run"]] {
                let ran = run(&host, &kit, args);
                assert_eq!(ran.exit, Exit::Attention, "{}", ran.text());
                what.iter().for_each(|what| ran.says(what));
                assert_same(&host.content(), &before, "nothing changes");
            }
        };
        refuses(&[
            &format!("lets the agent of {title} ask for GPUs"),
            &format!("Stop the agent of {title} for good first"),
            &format!("take {title} out of `cooperating` in {SETTINGS}"),
        ]);
        // It is out of the file, and the coordinator has not read that.
        write_settings(&host, &own);
        refuses(&[
            &format!("the coordinator that runs knows {title}"),
            &format!("stop the agent of {title} for good"),
            "`systemctl stop hostmux`",
        ]);
        // What the refusal names goes on.
        starts_again(&host);
        let ran = run(&host, &kit, UNINSTALL);
        assert_eq!(ran.exit, Exit::Ok, "{}", ran.text());

        // The settings are gone.
        let host = support::host();
        set_up(&host, &kit);
        lets_ask(&host, &names);
        starts_again(&host);
        host.change(|content| drop(content.items.remove(SETTINGS)));
        let ran = run(&host, &kit, UNINSTALL);
        assert_eq!(ran.exit, Exit::Attention, "{}", ran.text());
        ran.says("`systemctl stop hostmux`");
        assert_eq!(host.calls(), [""; 0]);
        host.run("hostmux", false).expect("it stops");
        host.restart();
        let ran = run(&host, &kit, UNINSTALL);
        assert!(!ran.text().contains(title), "{}", ran.text());
        assert!(!host.calls().is_empty(), "it goes on");
    }
}

/// Marketplaces that hostmux watches do not ask. In which order the coordinator names them does
/// not matter.
#[test]
fn an_uninstall_does_not_take_one_that_is_watched_for_one_that_asks() {
    let host = host();
    set_up(&host, &kit(false));
    let text = host.text(SETTINGS).expect("the settings");
    let mut settings: Value = serde_json::from_str(&text).expect("JSON");
    settings["watched"] = json!([{ "marketplace": "beta" }, { "marketplace": "gamma" }]);
    write_settings(&host, &settings.to_string());
    host.set_coordinator(Some(std::sync::Arc::new(|_, _, _| {
        Ok((200, json!({ "other_marketplaces": ["gamma", "beta"] })))
    })));
    host.restart();
    // A build that can connect neither.
    let list = hostmux::recipe::list::read(LIST).expect("the list");
    let without = Kit::new(list, |_| true, Vec::new());
    let ran = run(&host, &without, &["uninstall", "--dry-run"]);
    assert!(!ran.text().contains("ask for GPUs"), "{}", ran.text());
}

/// Whoever is sent to setup because of damaged settings is told what it would leave out.
#[test]
fn the_way_out_of_damaged_settings_names_who_would_be_lost() {
    let kit = kit(false);
    let host = host();
    set_up(&host, &kit);
    write_settings(&host, "{ \"cooperating\": [");
    for args in [&["status"][..], &["repair"], UNINSTALL] {
        let ran = run(&host, &kit, args);
        assert_eq!(ran.exit, Exit::Attention, "{args:?}: {}", ran.text());
        ran.says("move the file away first");
        ran.says(
            "If they name a marketplace in `cooperating` that is to stay, put the file right instead",
        );
    }
}

/// The coordinator's status does not say which marketplaces it watches. Its report does, and if
/// that cannot be had, nothing is guessed.
#[test]
fn a_marketplace_that_only_the_coordinator_names_is_told_for_what_it_is() {
    let kit = kit(false);
    for (watched, says, says_not) in [
        (
            Some(true),
            &[
                "watches Beta and blocks GPUs there",
                "end what hostmux has blocked there yourself",
            ][..],
            &["agent of Beta"][..],
        ),
        (
            Some(false),
            &[
                "lets the agent of Beta ask",
                "stop the agent of Beta for good",
            ],
            &["blocked there"],
        ),
        (
            None,
            &[
                "did not say whether it lets an agent ask or blocks GPUs there",
                "stop the agent of Beta for good if there is one",
                "end what hostmux has blocked there yourself",
            ],
            &[],
        ),
    ] {
        for is_gone in [true, false] {
            let host = host();
            set_up(&host, &kit);
            if is_gone {
                host.change(|content| drop(content.items.remove(SETTINGS)));
            }
            host.set_coordinator(Some(std::sync::Arc::new(move |_, path, _| match path {
                "/v1/status" => Ok((200, json!({ "other_marketplaces": ["alpha", "beta"] }))),
                _ => match watched {
                    Some(watched) => Ok((
                        200,
                        json!({ "marketplaces": [
                            { "marketplace": "alpha", "watched": true },
                            { "marketplace": "beta", "watched": watched },
                        ] }),
                    )),
                    None => Ok((500, json!({}))),
                },
            })));
            let before = host.content();
            for args in [SETUP, UNINSTALL] {
                let ran = run(&host, &kit, args);
                assert_eq!(ran.exit, Exit::Attention, "{}", ran.text());
                says.iter().for_each(|what| ran.says(what));
                for what in says_not {
                    assert!(!ran.text().contains(what), "{}", ran.text());
                }
                assert_same(&host.content(), &before, "nothing changes");
            }
        }
    }
}
