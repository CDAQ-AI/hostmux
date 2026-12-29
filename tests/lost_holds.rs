//! The coordinator's file of holds is gone or damaged: what setup does and does not do then,
//! and the way back.

#[path = "support/setup.rs"]
#[allow(dead_code)]
mod support;

use std::collections::BTreeSet;

use hostmux::Exit;
use hostmux::coordinator::book::{Book, read_book};
use hostmux::engine::host::Act;
use hostmux::engine::simulated::{Item, SimulatedHost};
use hostmux::machine::Container;
use hostmux::names::{GpuId, Marketplace};
use serde_json::{Value, json};
use support::{BOOK, FAULTS, Run, SETUP, UNINSTALL, host, kit, run, run_typing};

const SETTINGS: &str = "/etc/hostmux/coordinator.json";
const RECOVER: &[&str] = &["repair", "--lost-holds"];
const REPAIR: &[&str] = &["repair", "--yes"];
const WAY_BACK: &str = "`hostmux repair --lost-holds` shows what is still known";
/// The file of a coordinator with one hold and the start of another.
const CUT: &str = r#"{"format":1,"sharing":{"state":"proven","since":null},"counts":{"alpha":7},
    "holds":[{"id":"alpha-7","marketplace":"alpha","reference":"r","gpus":["GPU-00000000"],
    "disk_gb":0,"class":"on_demand","kind":"renter","phase":"granted",
    "since":"2027-01-01T00:00:00Z"},{"id":"alpha-8","marketplace":"al"#;

/// Its name, and how it is done.
type Loss = (&'static str, fn(&SimulatedHost));

/// What can become of the file while the coordinator does not run.
const LOSSES: &[Loss] = &[
    ("the file is gone", |host| {
        host.change(|content| drop(content.items.remove(BOOK)));
    }),
    ("its directory is gone", |host| {
        host.change(|content| {
            content
                .items
                .retain(|path, _| !path.starts_with("/var/lib/hostmux/"));
            content.items.remove("/var/lib/hostmux");
        });
    }),
    ("everything that hostmux keeps in /var is gone", |host| {
        host.change(|content| {
            content
                .items
                .retain(|path, _| !path.starts_with("/var/lib/hostmux"));
        });
    }),
    ("it is empty", |host| host.put(BOOK, "")),
    ("it is cut off", |host| host.put(BOOK, CUT)),
];

/// A machine that is set up, on which this went wrong.
fn after(loses: fn(&SimulatedHost)) -> SimulatedHost {
    let host = host();
    let made = run(&host, &kit(false), SETUP);
    assert_eq!(made.exit, Exit::Ok, "{}", made.text());
    host.run("hostmux", false).expect("it stops");
    loses(&host);
    host.restart();
    host
}

fn recover(host: &SimulatedHost, lines: &[&str]) -> Run {
    run_typing(host, &kit(false), RECOVER, lines)
}

fn is_up(host: &SimulatedHost) -> bool {
    let is_active = |_| host.content().services["hostmux"].is_active;
    (0..4).all(is_active) && book(host).is_some()
}

/// The book that a coordinator would start with.
fn book(host: &SimulatedHost) -> Option<Book> {
    read_book(host.text(BOOK)?.as_bytes()).ok()
}

/// The damaged files that are kept.
fn aside(host: &SimulatedHost) -> Vec<String> {
    let items = host.content().items;
    let kept = items.keys().filter(|path| path.contains(".damaged-"));
    let kept = kept.filter(|path| !path.ends_with("hostmux-new"));
    kept.filter_map(|path| host.text(path)).collect()
}

/// Whatever is left of the machine, no run of setup or a repair makes up a new file, starts
/// the coordinator, or tells the host to.
#[test]
fn nothing_but_the_way_back_begins_with_a_new_file() {
    let kit = kit(false);
    for (what, loses) in LOSSES {
        let host = after(*loses);
        let before = host.content();
        for args in [SETUP, REPAIR, &["status"], &["check"]] {
            let ran = run(&host, &kit, args);
            assert_ne!(ran.exit, Exit::Ok, "{what} {args:?}: {}", ran.text());
            let text = ran.text();
            assert!(text.contains(WAY_BACK), "{what} {args:?}: {text}");
            assert!(!text.contains("starts it, and"), "{what} {args:?}: {text}");
        }
        let is_the_same = host.content().services == before.services;
        assert!(is_the_same, "{what}");
        assert_eq!(host.text(BOOK), before_text(&before), "{what}");
        assert_eq!(host.calls(), [""; 0], "{what}");

        // systemd starts it with the machine all the same, and it ends each time.
        host.run("hostmux", true).expect("it is started");
        assert!(!is_up(&host), "{what}");
        let ran = run(&host, &kit, SETUP);
        assert_ne!(ran.exit, Exit::Ok, "{what}: {}", ran.text());
        assert_eq!(host.text(BOOK), before_text(&before), "{what}");
    }
}

fn before_text(content: &hostmux::engine::simulated::Content) -> Option<String> {
    match content.items.get(BOOK) {
        Some(Item::File(file)) => Some(String::from_utf8_lossy(&file.bytes).into_owned()),
        _ => None,
    }
}

/// The first start needs no way back, and neither does the first one after an uninstall,
/// whether the host removed what that leaves or not.
#[test]
fn a_machine_that_an_uninstall_cleaned_is_set_up_again() {
    let kit = kit(false);
    for (what, loses) in [("everything stays", None)]
        .into_iter()
        .chain(LOSSES.iter().map(|(what, loses)| (*what, Some(loses))))
    {
        let host = host();
        assert_eq!(run(&host, &kit, SETUP).exit, Exit::Ok);
        let undone = run(&host, &kit, UNINSTALL);
        assert_eq!(undone.exit, Exit::Ok, "{}", undone.text());
        assert!(!undone.text().contains("holds.json"), "{}", undone.text());
        if let Some(loses) = loses {
            loses(&host);
        }
        // What is damaged can still say who had a GPU, so it is for the host to look at.
        if host.text(BOOK).is_some() && book(&host).is_none() {
            let refused = run(&host, &kit, SETUP);
            assert_eq!(refused.exit, Exit::Attention, "{what}");
            refused.says(WAY_BACK);
            let ran = recover(&host, &["yes"]);
            assert_eq!(ran.exit, Exit::Attention, "{what}: {}", ran.text());
            ran.says("The new file is there");
            ran.says("`hostmux setup`");
        }
        let again = run(&host, &kit, SETUP);
        assert_eq!(again.exit, Exit::Ok, "{what}: {}", again.text());
        assert!(is_up(&host), "{what}");
    }
}

/// The host reads what is known, what is not and what can happen, and then the coordinator
/// runs with every hold that could still be read.
#[test]
fn the_way_back_shows_what_is_known_and_keeps_it() {
    for (what, loses) in LOSSES {
        for is_tried in [false, true] {
            let host = after(*loses);
            if is_tried {
                host.run("hostmux", true).expect("systemd tries");
            }
            let damaged = host.text(BOOK);
            let busy = BTreeSet::from([GpuId::try_from("GPU-00000001").expect("a GPU")]);
            let container = Container {
                name: "their\u{1b}[2Jrun".to_owned(),
                gpus: busy.clone(),
                id: "0".to_owned(),
            };
            host.set_on_gpus(busy, vec![container]);
            let ran = recover(&host, &["yes"]);
            assert_eq!(ran.exit, Exit::Ok, "{what}: {}", ran.text());
            ran.says("GPU 0 (GPU-00000000): nothing.");
            ran.says(
                "GPU 1 (GPU-00000001): the container their [2Jrun and a process that computes on",
            );
            ran.says("THE RISK");
            ran.says("would be double-booked");
            assert!(is_up(&host), "{what}");
            let book = book(&host).expect("a book");
            let alpha = Marketplace::try_from("alpha").expect("a name");
            if what.contains("cut off") {
                ran.says("alpha has GPU-00000000 since 2027-01-01T00:00:00Z. This hold stays");
                ran.says("It cannot be read to its end. More holds may have been in it");
                assert_eq!(book.holds.len(), 1);
                assert_eq!(book.counts[&alpha], 7);
            } else {
                assert!(book.holds.is_empty(), "{what}");
                // An old hold's name does not come back.
                assert!(book.counts[&alpha] > 1_000_000_000, "{what}");
            }
            assert_eq!(aside(&host), damaged.into_iter().collect::<Vec<_>>());
            // It is one like any other now.
            assert_eq!(run(&host, &kit(false), REPAIR).exit, Exit::Ok, "{what}");
        }
    }
}

/// Only a person who read it can say yes, and nothing happens without that.
#[test]
fn only_a_typed_yes_goes_on() {
    let kit = kit(false);
    for (what, loses) in LOSSES {
        let host = after(*loses);
        let before = host.content();
        let with_yes = run(&host, &kit, &["repair", "--lost-holds", "--yes"]);
        assert_eq!(with_yes.exit, Exit::Usage, "{}", with_yes.text());
        let nobody = run(&host, &kit, RECOVER);
        assert_eq!(nobody.exit, Exit::Attention, "{}", nobody.text());
        nobody.says("nobody is at a terminal");
        for lines in [&["y"][..], &[""], &[]] {
            let no = recover(&host, lines);
            assert_eq!(no.exit, Exit::Attention, "{}", no.text());
            no.says("there was no yes. Nothing was changed");
        }
        let dry = run(&host, &kit, &["repair", "--lost-holds", "--dry-run"]);
        assert_eq!(dry.exit, Exit::Ok, "{}", dry.text());
        dry.says("THE RISK");
        host.become_user();
        let user = recover(&host, &["yes"]);
        assert_eq!(user.exit, Exit::Attention, "{}", user.text());
        user.says("this needs root");
        assert_eq!(host.calls(), [""; 0], "{what}");
        assert!(host.content() == before, "{what}");
    }
}

/// A way back for a coordinator that has lost nothing would lose it.
#[test]
fn the_way_back_is_refused_where_nothing_is_lost() {
    // It is there. The host is told of the service as by any repair.
    let host = after(|_| {});
    let before = host.content();
    let ran = recover(&host, &["yes"]);
    ran.says("is there and can be used");
    ran.says("`systemctl start hostmux` starts it");

    // A newer hostmux wrote it.
    let text = before_text(&before).expect("a book");
    host.put(BOOK, &text.replace("\"format\":1", "\"format\":2"));
    let ran = recover(&host, &["yes"]);
    assert_eq!(ran.exit, Exit::Attention);
    ran.says("It is not damaged: run the hostmux that wrote it");

    // Something else is there.
    for path in [BOOK, "/var/lib/hostmux"] {
        host.change(|content| {
            content.items.remove(BOOK);
            content.items.insert(path.to_owned(), Item::Link);
        });
        let ran = recover(&host, &["yes"]);
        assert_eq!(ran.exit, Exit::Attention, "{}", ran.text());
        assert!(!ran.text().contains("THE RISK"), "{}", ran.text());
    }
    assert_eq!(host.calls(), [""; 0]);

    // There never was one.
    let host = support::host();
    let ran = recover(&host, &["yes"]);
    assert_eq!(ran.exit, Exit::Attention);
    ran.says("no coordinator was set up on this machine");
    assert_eq!(host.calls(), [""; 0]);

    // The coordinator runs, and has every hold in memory.
    let host = support::host();
    assert_eq!(run(&host, &kit(false), SETUP).exit, Exit::Ok);
    host.change(|content| drop(content.items.remove(BOOK)));
    host.restart();
    let ran = recover(&host, &["yes"]);
    assert_eq!(ran.exit, Exit::Attention);
    ran.says("has every hold in memory, so nothing is lost yet");
    assert_eq!(host.calls(), [""; 0]);
}

/// Whatever goes wrong with whichever call: the damaged file is never lost, a coordinator
/// that comes up has every hold that could be read, and the next run gets there.
#[test]
fn a_way_back_that_goes_wrong_anywhere_can_be_run_again() {
    for (what, loses) in LOSSES {
        let ready = || {
            let host = after(*loses);
            host.run("hostmux", true).expect("systemd tries");
            host.restart();
            host
        };
        let clean = ready();
        let damaged = clean.text(BOOK);
        assert_eq!(recover(&clean, &["yes"]).exit, Exit::Ok);
        let calls = clean.calls();
        assert!(calls.len() >= 3, "{calls:?}");
        for (call, name) in calls.iter().enumerate() {
            for fault in FAULTS {
                let when = format!("{what}: {fault:?} at {call}, {name}");
                let host = ready();
                host.set_fault(call, fault);
                let ran = recover(&host, &["yes"]);
                assert_eq!(ran.exit, Exit::Failed, "{when}: {}", ran.text());
                if let Some(damaged) = &damaged {
                    let is_there = host.text(BOOK).as_ref() == Some(damaged);
                    assert!(is_there || aside(&host).contains(damaged), "{when}");
                }
                if !host.has_ended() {
                    // Things are as they were.
                    if !name.contains("hostmux-setup") {
                        ran.says("The file and the service are as before");
                    }
                    assert_eq!(host.text(BOOK), damaged, "{when}");
                    assert!(!is_up(&host), "{when}");
                }
                if let Some(book) = book(&host) {
                    assert_eq!(book.holds.len(), usize::from(what.contains("cut off")));
                }
                host.restart();
                let ran = recover(&host, &["yes"]);
                // The file may be right by now, and the service not started yet.
                if ran.exit != Exit::Ok {
                    ran.says("is there and can be used");
                    ran.says("`systemctl start hostmux` starts it");
                    host.run("hostmux", true).expect("it is started");
                }
                assert!(is_up(&host), "{when}: {}", ran.text());
                assert_eq!(aside(&host).len(), usize::from(damaged.is_some()), "{when}");
            }
        }
    }
}

/// One that does not stay up although its file is right is left as it was, and one that
/// granted a hold in the meantime keeps that.
#[test]
fn what_does_not_come_up_is_put_back() {
    for (what, loses) in LOSSES {
        let host = after(*loses);
        let before = host.text(BOOK);
        host.set_crashes(true);
        let ran = recover(&host, &["yes"]);
        assert_eq!(ran.exit, Exit::Failed, "{what}: {}", ran.text());
        ran.says("does not stay up");
        ran.says("The file and the service are as before");
        assert_eq!(host.text(BOOK), before, "{what}");
        assert!(!host.content().services["hostmux"].is_active, "{what}");

        // Another time it granted a hold before it ended.
        let calls = host.calls();
        let stop = calls.iter().position(|call| call == "stop hostmux");
        let stop = stop.expect("it is stopped");
        let host = after(*loses);
        host.set_crashes(true);
        host.before_call(stop, |content| {
            let Some(Item::File(file)) = content.items.get_mut(BOOK) else {
                panic!("the new file");
            };
            let mut book: Value = serde_json::from_slice(&file.bytes).expect("a book");
            book["holds"] = json!([{
                "id": "alpha-9000000000", "marketplace": "alpha", "reference": "r",
                "gpus": ["GPU-00000001"], "disk_gb": 0, "class": "on_demand", "kind": "renter",
                "phase": "granted", "since": "2027-01-02T00:00:00Z",
            }]);
            file.bytes = book.to_string().into_bytes();
        });
        let ran = recover(&host, &["yes"]);
        assert_eq!(ran.exit, Exit::Failed, "{what}: {}", ran.text());
        ran.says("stays as it is now: the coordinator has granted a hold since");
        let book = book(&host).expect("a book");
        assert_eq!(book.holds[0].id, "alpha-9000000000", "{what}");
    }
}

/// The file changes while the host reads, or another run is at work.
#[test]
fn what_changed_meanwhile_is_looked_at_again() {
    let host = after(LOSSES[4].1);
    let late = host.clone();
    let person = support::Typist {
        is_there: true,
        lines: ["yes".to_owned()].into(),
        meanwhile: Some(Box::new(move || late.put(BOOK, "{"))),
        ..support::Typist::default()
    };
    let ran = support::run_as(&host, &kit(false), RECOVER, person, true);
    assert_eq!(ran.exit, Exit::Attention, "{}", ran.text());
    ran.says("the file changed meanwhile");
    host.set_locked(true);
    recover(&host, &["yes"]).says("a setup, repair or uninstall is running");
    assert_eq!(host.calls(), [""; 0]);
    assert_eq!(host.text(BOOK).as_deref(), Some("{"));
}

/// Without its settings the coordinator cannot be started by this, which is said before the
/// yes. It is not started with settings that were not looked at.
#[test]
fn another_thing_that_is_missing_is_said_before_the_yes() {
    let host = after(LOSSES[0].1);
    host.change(|content| drop(content.items.remove(SETTINGS)));
    let dry = run(&host, &kit(false), &["repair", "--lost-holds", "--dry-run"]);
    dry.says("The coordinator is not started, because it would not come up");
    let ran = recover(&host, &["yes"]);
    assert_eq!(ran.exit, Exit::Attention, "{}", ran.text());
    assert!(host.calls().iter().all(|call| call != "start hostmux"));
    assert!(book(&host).is_some());
    let again = run(&host, &kit(false), SETUP);
    assert_eq!(again.exit, Exit::Ok, "{}", again.text());
    assert!(is_up(&host));
}

/// A marketplace whose agent asks keeps its renters to itself, and only the host can look.
#[test]
fn whom_hostmux_cannot_ask_is_named() {
    let host = after(LOSSES[1].1);
    let settings = host.text(SETTINGS).expect("the settings");
    let mut settings: Value = serde_json::from_str(&settings).expect("JSON");
    settings["cooperating"] = json!([{ "marketplace": "beta", "uid": 65534 }]);
    host.put(SETTINGS, &settings.to_string());
    let dry = run(&host, &kit(false), &["repair", "--lost-holds", "--dry-run"]);
    dry.says("Beta: hostmux cannot know its renters");
    dry.says("Look there whether you have a renter now");
    dry.says("would be double-booked. That can be any renter of Beta");
}
