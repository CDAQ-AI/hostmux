//! `check`, `setup` and `uninstall` on a simulated machine.
//!
//! The names of the rows of failures are in the comments: what is known when
//! something goes wrong, and what happens then.

#[path = "support/setup.rs"]
mod support;

use hostmux::engine::change::Change;
use hostmux::engine::record::{DIRECTORY, FILE, State};
use hostmux::engine::simulated::{DOCKER, Fault, Item, SimulatedHost};
use hostmux::recipe::Kit;
use hostmux::{Exit, FIRST_SCREEN_CREDIT};
use serde_json::{Value, json};
use support::*;

const CONFIGURATION: &str = "/etc/docker/daemon.json";
const UNIT: &str = "/etc/systemd/system/hostmux.service";
const SETTINGS: &str = "/etc/hostmux/coordinator.json";
const FAULTS: [Fault; 4] = [
    Fault::FailsBefore,
    Fault::FailsAfter,
    Fault::EndsBefore,
    Fault::EndsAfter,
];

fn edit(host: &SimulatedHost, path: &str, from: &str, to: &str) {
    let text = host.text(path).expect("a file");
    assert!(text.contains(from), "{from} is not in {text}");
    host.put(path, &text.replace(from, to));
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
    run.says("Done. 8 changes of this machine");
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
            SETTINGS,
            KEY_FILE,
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
            LISTING,
            CONFIGURATION,
            "/etc/group",
            "/etc/hostmux",
            KEY_FILE,
            SETTINGS,
            "/etc/passwd",
            UNIT,
            DIRECTORY,
            FILE,
        ]
    );
    assert!(after.runtimes.contains("nvidia-stock") && after.runtimes.contains("nvidia"));
    assert!(after.services["hostmux"].is_active && after.services["hostmux"].is_enabled);
    let Some(Item::File(key)) = after.items.get(KEY_FILE) else {
        panic!("no key");
    };
    assert_eq!((key.mode, key.uid), (0o600, 997));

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
    assert_same(&host.content(), &before, "after uninstall");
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
                if goes_on {
                    set_up(&host, &kit);
                    assert_same(&apart_from_record(&host), &after, &when);
                    let is_done = |row: &hostmux::engine::record::Row| row.state == State::Done;
                    assert!(record(&host).changes.iter().all(is_done), "{when}");
                    assert_eq!(record(&host).changes.len(), 8, "{when}");
                }
                let undone = run(&host, &kit, UNINSTALL);
                assert_eq!(undone.exit, Exit::Ok, "{when}: {}", undone.text());
                assert_same(&host.content(), &before, &when);
            }
        }
    }
}

/// E4 and E5.
#[test]
fn an_uninstall_that_goes_wrong_anywhere_can_be_run_again() {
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
            assert_eq!(undone.exit, Exit::Ok, "{when}: {}", undone.text());
            assert_same(&host.content(), &before, &when);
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
    failed.says("machine-runtime, machine-user, machine-service, alpha-key, alpha-listing");
    let service = host.content().services["hostmux"];
    assert!(!service.is_enabled && !service.is_active);
    assert_eq!(record(&host).changes.len(), 7);
    // The listing was made before the step that failed, so it is known.
    assert_eq!(record(&host).listings.len(), 1);

    host.set_crashes(false);
    set_up(&host, &kit);
    assert_eq!(record(&host).changes.len(), 8);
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
    left.says("the entry was changed since");
    assert_eq!(record(&host).changes.len(), 1);
    edit(
        &host,
        CONFIGURATION,
        "/usr/bin/other",
        "/usr/bin/nvidia-container",
    );
    assert_eq!(run(&host, &kit, UNINSTALL).exit, Exit::Ok);
    assert_same(&host.content(), &before, "once it is put right");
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
    undone.says("/etc/alpha-listing, which cannot be undone: only you end it");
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
    failed.says("/etc/alpha-listing, perhaps half done: only you end it");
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
    stopped.says("NVIDIA's container toolkit is not installed");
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
    assert_eq!(record(&host).changes.len(), 2);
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

    // An older copy, from before the last three changes.
    let mut old: Value = serde_json::from_str(&kept).expect("JSON");
    old["changes"].as_array_mut().expect("rows").truncate(5);
    host.change(|content| {
        let directory = Item::Directory(0o700, 0, 0);
        content.items.insert(DIRECTORY.to_owned(), directory);
    });
    host.put(FILE, &old.to_string());
    // The service runs and is not in it, so it is not stopped by a guess.
    let running = run(&host, &kit, UNINSTALL);
    assert_eq!(running.exit, Exit::Attention);
    running.says("setup did not start it");
    host.change(|content| {
        let service = content.services.get_mut("hostmux").expect("the service");
        (service.is_active, service.is_enabled) = (false, false);
    });
    let undone = run(&host, &kit, UNINSTALL);
    assert_eq!(undone.exit, Exit::Attention, "{}", undone.text());
    undone.says("/etc/hostmux: something is in it");
    assert!(host.content().items.contains_key(KEY_FILE));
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
            good.replace("\"format\": 1", "\"format\": 2"),
            0o600,
            "it has format 2 and this build reads format 1",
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

    let host = host();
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
            "NVIDIA's container toolkit is not installed",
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
                    if let Some(Item::File(file)) = program {
                        file.bytes = b"older".to_vec();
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
                    if let Some(Item::File(file)) = program {
                        file.mode = 0o775;
                    }
                });
            },
            Exit::Attention,
            "others than root can change /usr/local/bin/hostmux",
        ),
        (
            "another system",
            |host| host.put("/etc/os-release", "ID=debian\nVERSION_ID=\"12\"\n"),
            Exit::Attention,
            "hostmux needs Ubuntu 22.04 or 24.04",
        ),
        (
            "no driver",
            |host| host.uninstall_command("nvidia-smi"),
            Exit::Attention,
            "NVIDIA's driver is not installed",
        ),
        (
            "a driver that does not answer",
            |host| host.break_down("nvidia-smi"),
            Exit::Failed,
            "the GPUs cannot be read",
        ),
        (
            "no Docker",
            |host| host.uninstall_command("docker"),
            Exit::Attention,
            "Docker is not installed",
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
    assert_eq!(run(&host, &kit, UNINSTALL).exit, Exit::Ok);
    assert!(!host.calls().contains(&"reload Docker".to_owned()));
    set_docker(&host, true);
    assert_eq!(host.content().items, before.items);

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
    assert_same(&host.content(), &before, "D2");

    // D3: the group was there without the user.
    let host = support::host();
    host.put("/etc/group", &format!("{groups}hostmux:x:990:owner\n"));
    let before = host.content();
    set_up(&host, &kit);
    assert_eq!(run(&host, &kit, UNINSTALL).exit, Exit::Ok);
    assert_same(&host.content(), &before, "D3");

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
    undone.says("/etc/hostmux/coordinator.json: it was changed since");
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
    assert_same(&host.content(), &before, "D7");
}

/// New answers replace the settings that setup wrote, and a failure on the way
/// leaves the old ones in place.
#[test]
fn new_answers_replace_the_settings() {
    let kit = kit(false);
    let clean = host();
    let before = clean.content();
    set_up(&clean, &kit);
    let old = clean.text(SETTINGS).expect("the settings");
    let other = ANSWERS.replace("accept_risks: [", "accept_risks: [alpha-paused, ")
        + "priority: on_demand_first\n";
    let change = |host: &SimulatedHost| {
        host.put("/answers", &other);
        host.restart();
    };
    change(&clean);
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
            host.put("/answers", ANSWERS);
            assert_eq!(run(&host, &kit, UNINSTALL).exit, Exit::Ok, "{when}");
            assert_same(&host.content(), &before, &when);
        }
    }
}

fn hold(host: &SimulatedHost) {
    let book = json!({
        "format": 1,
        "sharing": { "state": "not_yet_proven", "since": null },
        "counts": {},
        "holds": [{
            "id": "0123456789abcdef",
            "marketplace": "alpha",
            "reference": "r",
            "gpus": ["GPU-00000000"],
            "disk_gb": 0,
            "class": "on_demand",
            "kind": "renter",
            "phase": "granted",
            "since": "2027-01-01T00:00:00Z",
        }],
        "rentals": [],
    });
    host.change(|content| {
        let directory = Item::Directory(0o750, 997, 997);
        content
            .items
            .insert("/var/lib/hostmux".to_owned(), directory);
    });
    host.put("/var/lib/hostmux/holds.json", &book.to_string());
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
    assert_eq!(record(&host).changes.len(), 8);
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

/// The lines someone types for the same answers as the file's.
const TYPED: &[&str] = &["", "create", "2027-03-01", "0.10", "0.42", "", "yes", "yes"];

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
    for at in [6, 7] {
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
            assert!(!holds || path == KEY_FILE, "{when}: {path}");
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
        assert_eq!(refused.exit, Exit::Failed, "{name}");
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

#[test]
fn a_listing_that_is_kept_is_named_at_the_end_and_never_ended() {
    let kit = kit(false);
    let host = host();
    host.put("/answers", &ANSWERS.replace("create", "keep"));
    set_up(&host, &kit);
    let undone = run(&host, &kit, UNINSTALL);
    assert_eq!(undone.exit, Exit::Ok);
    undone.says(
        "Your listing on Alpha is left as it is (it was there before hostmux). You end it in \
         Alpha's console.",
    );
    assert!(record(&host).is_empty());
}

/// The product's own kit, in every build: CDAQ and Vast, and no way to connect
/// either yet.
#[test]
fn the_products_own_list_and_plan() {
    let kit = Kit::of_this_build();
    let host = SimulatedHost::ready();
    let before = host.content();
    let run = support::run(&host, &kit, &["check"]);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    run.says("1. [x] CDAQ, hostmux's sponsor. This build cannot connect it yet");
    if cfg!(feature = "vast") {
        run.says("2. [ ] Vast. This build cannot connect it yet");
    } else {
        run.says("2. [ ] Vast. Vast is coming soon and cannot be chosen yet");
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
        ["machine-user", "machine-service", "machine-coordinator"]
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
        assert_same(&host.content(), &before, chosen);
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
