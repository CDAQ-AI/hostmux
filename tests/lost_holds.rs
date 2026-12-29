//! The coordinator's file of holds is gone or damaged: what setup does and does not do then,
//! and the way back.

#[path = "support/setup.rs"]
#[allow(dead_code)]
mod support;

use std::collections::BTreeSet;

use hostmux::Exit;
use hostmux::clock::ManualClock;
use hostmux::coordinator::book::{Book, read_book};
use hostmux::engine::host::{Act, Look};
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

/// Types `yes` at a terminal, with this clock.
fn recover_at(
    clock: &ManualClock,
    host: &SimulatedHost,
    meanwhile: impl FnOnce() + 'static,
) -> Run {
    let person = support::Typist {
        is_there: true,
        lines: ["yes".to_owned()].into(),
        meanwhile: Some(Box::new(meanwhile)),
        ..support::Typist::default()
    };
    support::run_at(clock, host, &kit(false), RECOVER, person, true)
}

/// Has systemd not answer the looks of these numbers, a second apart.
fn does_not_answer(clock: &ManualClock, host: &SimulatedHost, looks: &[usize]) {
    let last = looks.iter().max().map_or(0, |last| last + 2);
    for look in 0..last {
        let (host, is_silent) = (host.clone(), looks.contains(&look));
        clock.during_sleep(move || match is_silent {
            true => host.break_down("systemctl"),
            false => host.mend(),
        });
    }
}

/// A coordinator that runs has every hold in memory. Whether it runs is told by looks that
/// were answered alone: one that was not says nothing.
#[test]
fn a_look_without_an_answer_is_not_taken_for_a_coordinator_that_is_down() {
    let running = |loses: fn(&SimulatedHost)| {
        let host = support::host();
        assert_eq!(run(&host, &kit(false), SETUP).exit, Exit::Ok);
        loses(&host);
        host.restart();
        host
    };
    for (what, loses) in LOSSES {
        // Never, once at the first, in the middle or at the last look that counts, and as
        // often as it takes to give up.
        for looks in [&[][..], &[0], &[1], &[2], &[0, 3], &[0, 1, 2], &[2, 5, 8]] {
            let host = running(*loses);
            let before = host.content();
            let clock = ManualClock::default();
            does_not_answer(&clock, &host, looks);
            let mended = host.clone();
            let ran = recover_at(&clock, &host, move || mended.mend());
            let when = format!("{what}, {looks:?}: {}", ran.text());
            match looks.len() < 3 {
                true => {
                    assert_eq!(ran.exit, Exit::Attention, "{when}");
                    ran.says("has every hold in memory, so nothing is lost yet");
                }
                false => {
                    assert_eq!(ran.exit, Exit::Failed, "{when}");
                    ran.says("whether the service hostmux stays up cannot be told");
                    ran.says("If it runs, it has every hold in memory");
                }
            }
            assert_eq!(host.calls(), [""; 0], "{when}");
            assert!(host.content() == before, "{when}");
        }
        // One that ends again and again, and one look without an answer: it is not known.
        let host = after(*loses);
        host.run("hostmux", true).expect("systemd tries");
        while !host.service("hostmux").expect("a service").is_active {}
        for _ in 0..2 {
            host.service("hostmux").expect("a service");
        }
        host.restart();
        let clock = ManualClock::default();
        does_not_answer(&clock, &host, &[4]);
        let ran = recover_at(&clock, &host, || {});
        assert_eq!(ran.exit, Exit::Failed, "{what}: {}", ran.text());
        assert_eq!(host.calls(), [""; 0], "{what}");
    }
}

/// Until the service has stopped, it can still write down whom it knows.
#[test]
fn a_book_that_is_saved_right_before_the_stop_is_kept() {
    for (what, loses) in LOSSES {
        let host = after(*loses);
        host.run("hostmux", true).expect("systemd tries");
        host.restart();
        assert_eq!(recover(&host, &["yes"]).exit, Exit::Ok);
        let stop = host.calls().iter().position(|call| call == "stop hostmux");
        let stop = stop.expect("it is stopped");

        // One with a hold in it, one with nobody, and one that is damaged in another way.
        for (saved, is_whole) in [("alpha-7", true), ("", true), ("{", false)] {
            let host = after(*loses);
            host.run("hostmux", true).expect("systemd tries");
            host.restart();
            let mut book: Value =
                serde_json::from_str(&format!("{CUT}pha\"}}]}}")).expect("the file as it was");
            let holds = book["holds"].as_array_mut().expect("holds");
            holds.truncate(usize::from(!saved.is_empty()));
            book["rentals"] = json!([]);
            let text = match is_whole {
                true => book.to_string(),
                false => saved.to_owned(),
            };
            let expected = text.clone();
            host.before_call(stop, move |content| {
                let directory = Item::Directory(0o700, 997, 997);
                let at = "/var/lib/hostmux".to_owned();
                content.items.entry(at).or_insert(directory);
                let file = hostmux::engine::host::FileAt {
                    bytes: text.into_bytes(),
                    mode: 0o600,
                    uid: 997,
                    gid: 997,
                };
                content.items.insert(BOOK.to_owned(), Item::File(file));
            });
            let ran = recover(&host, &["yes"]);
            let when = format!("{what}, {saved:?}: {}", ran.text());
            assert_eq!(ran.exit, Exit::Failed, "{when}");
            ran.says("the file changed before the service had stopped, so nothing was written");
            ran.says("The file and the service are as before");
            assert!(!ran.text().contains("is kept as holds"), "{when}");
            assert_eq!(host.text(BOOK), Some(expected), "{when}");
            assert!(aside(&host).is_empty(), "{when}");
            assert_eq!(is_up(&host), is_whole, "{when}");
        }
    }
}

/// The new coordinator may work, and may have given somebody a GPU by the time that systemd
/// answers again.
#[test]
fn a_new_coordinator_that_cannot_be_looked_at_is_left() {
    for (what, loses) in LOSSES {
        let host = after(*loses);
        let clock = ManualClock::default();
        does_not_answer(&clock, &host, &[0, 1, 2]);
        let ran = recover_at(&clock, &host, || {});
        host.mend();
        assert_eq!(ran.exit, Exit::Failed, "{what}: {}", ran.text());
        ran.says("whether the service hostmux stays up cannot be told");
        ran.says("Both were left so, because it may work");
        assert!(is_up(&host), "{what}");
        assert!(!host.calls().contains(&"stop hostmux".to_owned()), "{what}");
        assert_eq!(run(&host, &kit(false), REPAIR).exit, Exit::Ok, "{what}");
    }
}

/// By its settings it is known whom the old coordinator knew. Settings that cannot be read are
/// not settings that are gone.
#[test]
fn settings_that_cannot_be_read_stop_the_way_back() {
    let host = after(LOSSES[4].1);
    host.break_down(SETTINGS);
    let ran = recover(&host, &["yes"]);
    assert_eq!(ran.exit, Exit::Failed, "{}", ran.text());
    ran.says("/etc/hostmux/coordinator.json does not answer");
    assert_eq!(host.calls(), [""; 0]);
}

const DRY: &[&str] = &["repair", "--lost-holds", "--dry-run"];
const UNIT: &str = "/etc/systemd/system/hostmux.service";
const AS_BEFORE: &str = "The file and the service are as before";

/// systemd refuses a start after too many of them. An older service file leaves it that limit,
/// and then the start that puts things back is refused too.
#[test]
fn a_start_that_systemd_refuses_is_told_as_it_is() {
    for (what, loses) in LOSSES {
        // Setup's own file takes the limit away.
        let host = after(*loses);
        host.run("hostmux", true).expect("systemd tries");
        let ran = recover(&host, &["yes"]);
        assert_eq!(ran.exit, Exit::Ok, "{what}: {}", ran.text());

        let host = after(*loses);
        let before = host.text(BOOK);
        let is_told = |host: &SimulatedHost| {
            let ran = recover(host, &["yes"]);
            assert_eq!(ran.exit, Exit::Failed, "{what}: {}", ran.text());
            ran.says("The file is as before, and the service is not");
            ran.says("Start request repeated too quickly");
            assert!(!ran.text().contains(AS_BEFORE), "{}", ran.text());
            assert!(!ran.text().contains("could not be put back"));
            assert!(!host.content().services["hostmux"].is_active, "{what}");
        };
        host.run("hostmux", true).expect("systemd tries");
        host.set_refuses_starts(true);
        host.restart();
        is_told(&host);
        let stop = host.calls().iter().position(|call| call == "stop hostmux");
        assert_eq!(host.text(BOOK), before, "{what}");
        // Once is enough: the next run starts it.
        host.set_refuses_starts(false);
        assert_eq!(recover(&host, &["yes"]).exit, Exit::Ok, "{what}");
        assert!(is_up(&host), "{what}");

        // With an older file the way back starts nothing of its own, and still puts back.
        let host = after(*loses);
        let unit = host.text(UNIT).expect("a unit");
        host.put(UNIT, &unit.replace("StartLimitIntervalSec=0", ""));
        host.run("hostmux", true).expect("systemd tries");
        host.restart();
        host.before_call(stop.expect("it is stopped"), |content| {
            content.items.insert(BOOK.to_owned(), Item::Link);
        });
        is_told(&host);

        // A service that nobody tried to start is as it was.
        let host = after(*loses);
        host.set_refuses_starts(true);
        let ran = recover(&host, &["yes"]);
        assert_eq!(ran.exit, Exit::Failed, "{what}: {}", ran.text());
        ran.says("repeated too quickly");
        ran.says(AS_BEFORE);
        assert_eq!(host.text(BOOK), before, "{what}");
        host.set_refuses_starts(false);
        assert_eq!(recover(&host, &["yes"]).exit, Exit::Ok, "{what}");
        assert!(is_up(&host), "{what}");
    }
}

/// A file that cannot be written back is named, and so is the service that is down.
#[test]
fn a_file_that_cannot_be_put_back_is_told() {
    let clean = after(LOSSES[4].1);
    clean.set_refuses_starts(true);
    assert_eq!(recover(&clean, &["yes"]).exit, Exit::Failed);
    let calls = clean.calls();
    let back = calls.iter().rposition(|call| call.contains("holds.json"));
    let host = after(LOSSES[4].1);
    host.set_refuses_starts(true);
    let back = back.expect("it is put back");
    host.set_fault(back, hostmux::engine::simulated::Fault::FailsBefore);
    let ran = recover(&host, &["yes"]);
    assert_eq!(ran.exit, Exit::Failed, "{}", ran.text());
    ran.says("holds.json could not be put back as it was");
    ran.says("not started again");
    assert!(!ran.text().contains(AS_BEFORE), "{}", ran.text());
}

/// What the new file does not know any more is said before the yes, and what it still knows
/// is not called lost.
#[test]
fn what_else_is_lost_is_said_before_the_yes() {
    let rehearsal = "`sudo hostmux verify --rehearse` finds it out";
    let renters = "Which renters the coordinator last saw";
    let steps = "Which steps of setup no longer hold";
    for (what, loses) in LOSSES {
        let dry = run(&after(*loses), &kit(false), DRY);
        assert_eq!(dry.exit, Exit::Ok, "{what}: {}", dry.text());
        // The file that is cut off still says how sharing stands.
        let is_known = what.contains("cut off");
        assert_eq!(dry.text().contains(rehearsal), !is_known, "{what}");
        dry.says(renters);
        dry.says(steps);
    }

    let whole = CUT.split(r#",{"id":"alpha-8""#).next().expect("a hold");
    let failed = whole.replace(r#""state":"proven""#, r#""state":"failed""#);
    let stays = "Sharing failed here. That stays";
    let is_failed = |host: &SimulatedHost| {
        use hostmux::coordinator::book::Proof;
        book(host).expect("a book").sharing.state == Proof::Failed
    };
    let put = |text: &str| {
        let host = after(LOSSES[4].1);
        host.put(BOOK, text);
        host
    };
    let host = put(&failed);
    let ran = recover(&host, &["yes"]);
    assert_eq!(ran.exit, Exit::Ok, "{}", ran.text());
    ran.says(stays);
    assert!(!ran.text().contains(rehearsal), "{}", ran.text());
    assert!(is_failed(&host));

    // It said so, and that cannot be read.
    let host = put(&failed.replace("\"failed\"", "\"faile\u{1}"));
    let ran = recover(&host, &["yes"]);
    assert_eq!(ran.exit, Exit::Ok, "{}", ran.text());
    ran.says(rehearsal);
    ran.says("`sudo hostmux verify --rehearse` shows whether sharing works here");
    assert!(!ran.text().contains(stays));
    assert!(!is_failed(&host));

    // Everything else is there: only one hold makes no sense, and one was being made.
    let whole = format!(r#"{whole},{{"id":"alpha-8"}}],"rentals":[]}}"#);
    let mut value: Value = serde_json::from_str(&whole).expect("a file");
    let mut pending = value["holds"][0].clone();
    (pending["id"], pending["phase"]) = (json!("alpha-9"), json!("pending"));
    value["holds"].as_array_mut().expect("holds").push(pending);
    let dry = run(&put(&value.to_string()), &kit(false), DRY);
    dry.says("A hold that cannot be read whole, and is lost");
    dry.says("A hold that was still being made: alpha on GPU-00000000");
    for text in ["What else is lost", "More holds may have been in it"] {
        assert!(!dry.text().contains(text), "{}", dry.text());
    }
}

/// The rights of a file that is replaced are not the new one's.
#[test]
fn the_rights_of_the_damaged_file_do_not_matter() {
    let host = after(LOSSES[4].1);
    host.change(|content| {
        let Some(Item::File(file)) = content.items.get_mut(BOOK) else {
            panic!("a file");
        };
        (file.uid, file.gid, file.mode) = (0, 0, 0o600);
    });
    let ran = recover(&host, &["yes"]);
    assert_eq!(ran.exit, Exit::Ok, "{}", ran.text());
    assert!(is_up(&host));
}

/// It may hold everything, so it is not taken for damaged. The host is told what to do.
#[test]
fn a_file_that_cannot_be_read_has_a_way_out() {
    let too_large = "x".repeat(1024 * 1024 + 1);
    for is_large in [true, false] {
        let host = after(LOSSES[0].1);
        match is_large {
            true => host.put(BOOK, &too_large),
            false => {
                host.put(BOOK, CUT);
                host.break_down(BOOK);
            }
        }
        for args in [RECOVER, DRY, SETUP, REPAIR] {
            let ran = run_typing(&host, &kit(false), args, &["yes"]);
            assert_ne!(ran.exit, Exit::Ok, "{args:?}: {}", ran.text());
            ran.says("/var/lib/hostmux/holds.json, which has every hold, cannot be read:");
            ran.says("While a coordinator runs, leave it running");
            ran.says("move the file to another place and keep it");
        }
        assert_eq!(recover(&host, &["yes"]).exit, Exit::Attention);
        assert_eq!(host.calls(), [""; 0]);
        host.mend();
        // The host does what it says.
        host.change(|content| {
            let file = content.items.remove(BOOK).expect("the file");
            content.items.insert("/root/holds.json".to_owned(), file);
        });
        let ran = recover(&host, &["yes"]);
        assert_eq!(ran.exit, Exit::Ok, "{}", ran.text());
        assert!(is_up(&host));
    }
}

/// The damaged file can be the only one that says who has a GPU, so it is not replaced
/// without a copy.
#[test]
fn nothing_is_written_if_the_damaged_file_cannot_be_kept() {
    // Its name is known from a run that kept it.
    let host = after(LOSSES[4].1);
    assert_eq!(recover(&host, &["yes"]).exit, Exit::Ok);
    let items = host.content().items;
    let name = items.keys().find(|path| path.contains(".damaged-"));
    let name = name.expect("the copy").clone();
    let copy = items[&name].clone();
    let Item::File(mut other) = copy.clone() else {
        panic!("a file");
    };
    other.bytes = b"something of the host's".to_vec();

    for there in [Item::Link, Item::File(other.clone())] {
        let host = after(LOSSES[4].1);
        host.change(|content| drop(content.items.insert(name.clone(), there)));
        let before = host.content();
        for args in [DRY, RECOVER] {
            let ran = run_typing(&host, &kit(false), args, &["yes"]);
            assert_eq!(ran.exit, Exit::Attention, "{}", ran.text());
            ran.says("something else has that name. Move it away");
        }
        assert_eq!(host.calls(), [""; 0]);
        assert!(host.content() == before);
    }

    // It comes while the host reads, or while the service stops.
    let host = after(LOSSES[4].1);
    host.run("hostmux", true).expect("systemd tries");
    host.restart();
    let late = host.clone();
    let (at, there) = (name.clone(), Item::File(other.clone()));
    let ran = recover_at(&ManualClock::default(), &host, move || {
        late.change(|content| drop(content.items.insert(at, there)));
    });
    assert_eq!(ran.exit, Exit::Failed, "{}", ran.text());
    ran.says(AS_BEFORE);
    assert!(!ran.text().contains("is kept as holds"));
    assert_eq!(host.calls(), [""; 0]);
    let host = after(LOSSES[4].1);
    host.run("hostmux", true).expect("systemd tries");
    host.restart();
    let (at, there) = (name.clone(), Item::File(other.clone()));
    host.before_call(0, move |content| drop(content.items.insert(at, there)));
    let ran = recover(&host, &["yes"]);
    assert_eq!(ran.exit, Exit::Failed, "{}", ran.text());
    ran.says("something else has that name");
    ran.says(AS_BEFORE);
    assert_eq!(host.text(BOOK).as_deref(), Some(CUT));
    assert_eq!(host.calls(), ["stop hostmux", "start hostmux"]);

    // The same file is there from a run that was stopped.
    let host = after(LOSSES[4].1);
    host.change(|content| drop(content.items.insert(name.clone(), copy)));
    assert_eq!(recover(&host, &["yes"]).exit, Exit::Ok);
    assert_eq!(aside(&host), [CUT]);
}

/// New holds are numbered by the clock, and one that was not set yet counts from 1970.
#[test]
fn a_clock_that_cannot_be_right_stops_the_way_back() {
    struct Unset(ManualClock);
    impl hostmux::clock::Clock for Unset {
        fn now(&self) -> hostmux::clock::Timestamp {
            hostmux::clock::Timestamp::from_unix(60)
        }
        fn elapsed(&self) -> std::time::Duration {
            self.0.elapsed()
        }
        fn sleep(&self, duration: std::time::Duration) {
            self.0.sleep(duration);
        }
    }
    let host = after(LOSSES[0].1);
    let person = support::Typist {
        is_there: true,
        lines: ["yes".to_owned()].into(),
        ..support::Typist::default()
    };
    let clock = Unset(ManualClock::default());
    let ran = support::run_by(&clock, &host, &kit(false), RECOVER, person, true);
    assert_eq!(ran.exit, Exit::Attention, "{}", ran.text());
    ran.says("the clock of this machine says 1970-01-01T00:01:00Z, which cannot be right");
    assert_eq!(host.calls(), [""; 0]);
}
