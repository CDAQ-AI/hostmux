//! What an answer of Lium's proves, and for how long: kept answers, answers that are behind, and
//! requests whose answer is lost. Time is the test's own, so nothing here waits.

#![cfg(feature = "lium")]

#[path = "support/lium_host.rs"]
#[allow(dead_code)]
mod lium_host;
#[path = "../tools/liumdouble/mod.rs"]
#[allow(dead_code)]
mod liumdouble;
#[path = "support/temp.rs"]
mod temp;
#[path = "support/world.rs"]
#[allow(dead_code)]
mod world;

use std::fs;
use std::sync::Arc;
use std::time::Duration;

use hostmux::adapter::fake::FakeAdapter;
use hostmux::adapter::{Adapter, AdapterError, Block, Scope};
use hostmux::clock::Clock;
use hostmux::coordinator::{Coordinator, Refusal};
use hostmux::names::Class;
use lium_host::{Host, held, request};
use liumdouble::Double;
use serde_json::{Value, json};
use world::{cdaq, name};

const SECOND: Duration = Duration::from_secs(1);

/// How often Lium was asked about the node.
fn asked(host: &Host) -> usize {
    let log = host.lium.log();
    let is_node = |it: &&(String, String, bool)| it.0 == "GET" && !it.1.ends_with("/pods");
    log.iter().filter(is_node).count()
}

/// Ticks until an answer is so old that the next look would ask, and then once more.
fn until_fresh(host: &Host, coordinator: &Coordinator) {
    let before = asked(host);
    for _ in 0..60 {
        host.tick(coordinator, 1);
        if asked(host) > before {
            return;
        }
    }
    panic!("it never asks");
}

/// What the node would show if nobody had paused it.
fn open() -> Vec<(&'static str, Value)> {
    vec![
        ("new_rentals_pause_requested_at", Value::Null),
        ("pause_id", Value::Null),
        ("listing_state", json!("listed")),
    ]
}

/// What it would show if this pause were there.
fn shut(pause: &str) -> Vec<(&'static str, Value)> {
    vec![
        (
            "new_rentals_pause_requested_at",
            json!("2026-01-01T00:00:00Z"),
        ),
        ("pause_id", json!(pause)),
        ("listing_state", json!("hidden")),
    ]
}

/// The node is paused for one hold. Somebody lifts that on Lium's page and a renter comes. Whoever
/// asks for another GPU is not given it on what Lium said before.
#[test]
fn a_hold_on_a_paused_node_asks_lium_anew() {
    for waits in [0, 1, 3, 4, 9, 19] {
        let host = Host::new(2);
        let coordinator = host.start();
        coordinator
            .create_hold(&cdaq(), &request("a", &[0]))
            .expect("a hold");
        host.tick(&coordinator, 8);
        until_fresh(&host, &coordinator);
        host.lium.fault(|it| it.has_no_pods = true);
        host.lium.pause_by_hand(false);
        assert!(host.lium.rent(1, Class::OnDemand));
        host.clock.advance(waits * SECOND);
        // One that needs no more disk than there is asks for no new block.
        let mut ask = request("b", &[1]);
        ask.disk_gb = 0;
        let second = coordinator.create_hold(&cdaq(), &ask);
        assert_eq!(second.err(), Some(Refusal::GpuHeld), "{waits}");
    }
}

/// A release goes by what Lium says then, too.
#[test]
fn a_release_asks_lium_anew() {
    let host = Host::new(1);
    let coordinator = host.start();
    let hold = coordinator.create_hold(&cdaq(), &request("a", &[0]));
    host.tick(&coordinator, 8);
    until_fresh(&host, &coordinator);
    host.clock.advance(SECOND);
    let before = asked(&host);
    let id = hold.expect("a hold").id;
    coordinator
        .release_hold(&cdaq(), &id, None)
        .expect("released");
    assert!(
        asked(&host) >= before + 3,
        "one before, and two around the end of the pause"
    );
}

/// One answer that leaves a renter out takes no block off elsewhere, whenever it comes. Two do.
#[test]
fn a_renter_is_gone_only_after_two_answers() {
    for (every, is_alone) in [(20, false), (4, false), (20, true)] {
        let mut host = Host::new(1);
        host.is_alone = is_alone;
        host.pace.every = every * SECOND;
        let other = Arc::new(FakeAdapter::new(name("watched"), Scope::Gpu));
        host.others.push(other.clone());
        let coordinator = host.start();
        assert!(host.lium.rent(0, Class::OnDemand));
        host.tick(&coordinator, 8);
        let is_blocked = || other.blocked().contains(&Double::gpu(0));
        assert!(is_blocked());
        host.lium.fault(|it| {
            it.rent_lag = 100_000 * SECOND;
            it.has_no_pods = true;
        });
        until_fresh(&host, &coordinator);
        host.lium.fault(|it| it.rent_lag = Duration::ZERO);
        for _ in 0..50 {
            host.tick(&coordinator, 1);
            assert!(is_blocked(), "after one wrong answer, {every}");
        }
        host.lium.finish(0);
        until_fresh(&host, &coordinator);
        assert!(is_blocked(), "after one answer, {every}");
        host.tick(&coordinator, 1);
        assert!(!is_blocked(), "after two, {every}");
    }
}

/// A look that failed in between is no second answer.
#[test]
fn an_answer_is_kept_only_if_another_one_said_the_same() {
    let host = Host::new(1);
    let adapter = host.adapter();
    let look = || {
        let before = asked(&host);
        let seen = adapter.health().and_then(|()| adapter.observe());
        (asked(&host) - before, seen.is_ok())
    };
    assert_eq!(look(), (1, true), "both halves of a look take one");
    host.clock.advance(5 * SECOND);
    assert_eq!(look(), (1, true), "one is not enough");
    assert!(!adapter.has_kept());
    host.clock.advance(5 * SECOND);
    assert_eq!(look(), (0, true), "two are");
    assert!(adapter.has_kept());
    host.clock.advance(15 * SECOND);
    assert_eq!(look(), (1, true));
    // Another word of Lium's begins anew.
    host.lium.pause_by_hand(true);
    host.clock.advance(20 * SECOND);
    assert_eq!(look(), (1, true));
    host.clock.advance(5 * SECOND);
    assert_eq!(look(), (1, true));
    host.clock.advance(5 * SECOND);
    assert_eq!(look(), (0, true));
    // So does a failure, and whoever says that they need it now.
    host.clock.advance(20 * SECOND);
    host.lium
        .fault(|it| it.answer = Some((503, "{}".to_owned())));
    assert!(!look().1);
    host.lium.fault(|it| it.answer = None);
    assert_eq!(look(), (1, true));
    host.clock.advance(5 * SECOND);
    assert_eq!(look(), (1, true));
    adapter.ask_anew();
    assert_eq!(look(), (1, true));
    // So does a question that came in between and brought nothing.
    host.clock.advance(5 * SECOND);
    look();
    host.lium
        .fault(|it| it.answer = Some((503, "{}".to_owned())));
    assert!(adapter.unblock(&Block::default()).is_err());
    host.lium.fault(|it| it.answer = None);
    assert_eq!(look(), (1, true));
    // And a container that came or went.
    host.clock.advance(5 * SECOND);
    look();
    host.clock.advance(5 * SECOND);
    assert_eq!(look(), (0, true));
    host.lium
        .fault(|it| it.containers = vec![("pod_1", vec![0])]);
    assert_eq!(look(), (1, true));
}

/// A node that the host paused can rent nothing, unless something of Lium's is still there or the
/// answer is a stranger's.
#[test]
fn a_paused_node_is_off_the_market_only_if_nothing_of_liums_is_there() {
    let host = Host::new(1);
    let adapter = host.adapter();
    host.lium.pause_by_hand(true);
    let is_off = || {
        host.clock.advance(60 * SECOND);
        adapter.observe().expect("an observation").off_market
    };
    assert!(!is_off());
    assert!(is_off());
    for name in ["pod_1", "filler_1", "health_check_1"] {
        host.lium.fault(|it| it.containers = vec![(name, vec![0])]);
        assert!(!is_off(), "{name}");
    }
    host.lium.fault(|it| it.containers.clear());
    assert!(is_off());
    host.lium.fault(|it| it.key_is_over = true);
    assert!(!is_off());
}

/// Two pauses without an ID are told apart by when they were asked for, so the second one is not
/// taken for one that is there for long.
#[test]
fn a_new_pause_without_an_id_is_not_an_old_one() {
    let host = Host::new(1);
    let adapter = host.adapter();
    let show = |when: &'static str| {
        let fields = [
            ("new_rentals_pause_requested_at", json!(when)),
            ("pause_id", Value::Null),
            ("listing_state", json!("hidden")),
        ];
        host.lium.fault(|it| it.fields = fields.into());
    };
    show("2026-01-01T00:00:00Z");
    adapter.observe().expect("an observation");
    host.clock.advance(60 * SECOND);
    assert!(adapter.observe().expect("an observation").off_market);
    show("2026-01-01T00:01:30Z");
    host.clock.advance(60 * SECOND);
    assert!(!adapter.observe().expect("an observation").off_market);
}

/// hostmux knows the ID of its pause, and Lium shows it late. In between a read fails, or the
/// process ends. The pause is not forgotten, and ends with the hold.
#[test]
fn a_known_pause_that_shows_late_is_not_forgotten() {
    for lag in [0, 1, 7, 15, 20, 31] {
        let host = Host::new(1);
        let coordinator = host.start();
        host.lium.fault(|it| it.lag = lag * SECOND);
        host.lium.after_change(|lium| {
            lium.fault(|it| it.answer = Some((503, "{}".to_owned())));
        });
        let lost = coordinator.create_hold(&cdaq(), &request("a", &[0]));
        assert!(lost.is_err());
        host.lium.fault(|it| it.answer = None);
        host.tick(&coordinator, 30);
        assert!(!host.lium.is_paused() && !host.has_pause(), "{lag}");
        assert!(!host.told().contains("leaves it there"), "{lag}");

        // The process ends right after it wrote the ID down.
        let mut host = Host::new(1);
        host.lium.fault(|it| it.lag = lag * SECOND);
        host.pace.call = 3 * SECOND;
        assert!(host.adapter().block(&held(&[0])).is_err());
        let text = fs::read_to_string(&host.note).expect("the note");
        assert!(text.contains("0a1b2c3d-1111"), "{text}");
        host.pace.call = 38 * SECOND;
        let coordinator = host.start();
        host.tick(&coordinator, 30);
        assert!(!host.lium.is_paused() && !host.has_pause(), "{lag}");
        assert_eq!(host.told(), "", "{lag}");
    }
}

/// One look that is behind, at a pause that was there for long.
#[test]
fn a_stale_look_does_not_lose_a_pause() {
    for restarts in [false, true] {
        let host = Host::new(1);
        let adapter = host.adapter();
        adapter.block(&held(&[0])).expect("a block");
        host.clock.advance(60 * SECOND);
        host.lium
            .fault(|it| it.fields = open().into_iter().collect());
        let seen = adapter.observe().expect("an observation");
        assert!(seen.blocked.is_empty() && seen.unsettled, "{seen:?}");
        host.lium.fault(|it| it.fields.clear());
        let adapter = if restarts { host.adapter() } else { adapter };
        host.clock.advance(60 * SECOND);
        // It was not shown without a break, so it is proved again, and that changes nothing.
        let seen = adapter.observe().expect("an observation");
        assert!(seen.blocked.is_empty() && seen.unsettled, "{seen:?}");
        adapter.unblock(&held(&[0])).expect("proved");
        let seen = adapter.observe().expect("an observation");
        assert!(!seen.blocked.is_empty() && !seen.unsettled, "{seen:?}");
        assert_eq!(host.sent(), [true]);
        assert!(seen.notices.is_empty(), "{seen:?}");

        // The same right when it is to end, for as long as that look lasts.
        host.lium
            .fault(|it| it.fields = open().into_iter().collect());
        adapter.unblock(&Block::default()).expect("resumed");
        assert!(!host.lium.is_paused() && !host.has_pause());
    }
}

/// Who has a GPU keeps a pause while an answer does not show it: hostmux asks Lium, and is told that
/// its own is there.
#[test]
fn a_pause_that_does_not_show_is_asked_for_again_while_somebody_needs_it() {
    let host = Host::new(1);
    let adapter = host.adapter();
    adapter.block(&held(&[0])).expect("a block");
    let first = fs::read_to_string(&host.note).expect("the note");
    host.lium
        .fault(|it| it.fields = open().into_iter().collect());
    host.lium
        .after_change(|lium| lium.fault(|it| it.fields.clear()));
    adapter.block(&held(&[0])).expect("a block");
    assert_eq!(fs::read_to_string(&host.note).expect("the note"), first);

    // The host lifted it in truth. Then there is a new one, and that one ends.
    host.lium.pause_by_hand(false);
    adapter.block(&held(&[0])).expect("a block");
    assert!(host.lium.is_paused());
    assert_ne!(fs::read_to_string(&host.note).expect("the note"), first);
    adapter.unblock(&Block::default()).expect("resumed");
    assert!(!host.lium.is_paused() && !host.has_pause());

    // The answer to that is lost, or is a no. The ID that is known stays.
    for answer in [Some((500, json!({}))), Some((403, json!({}))), None] {
        let host = Host::new(1);
        let adapter = host.adapter();
        adapter.block(&held(&[0])).expect("a block");
        host.lium.fault(|it| {
            it.fields = open().into_iter().collect();
            it.loses_answer = answer.is_none();
            it.set_answer = answer.clone();
        });
        assert!(adapter.block(&held(&[0])).is_err());
        host.lium.fault(|it| it.fields.clear());
        host.adapter().unblock(&Block::default()).expect("resumed");
        assert!(!host.lium.is_paused() && !host.has_pause(), "{answer:?}");
    }
}

/// hostmux asks for the end of its pause and does not learn what came of it. It asks until it does,
/// and a node that shows as open is no answer to that.
#[test]
fn the_end_of_a_pause_is_asked_for_until_lium_says_so() {
    let host = Host::new(1);
    let adapter = host.adapter();
    adapter.block(&held(&[0])).expect("a block");
    host.lium.fault(|it| {
        it.set_answer = Some((500, json!({})));
        it.fields = open().into_iter().collect();
    });
    adapter.unblock(&Block::default()).expect("resumed");
    assert!(!host.lium.is_paused() && !host.has_pause());
    assert_eq!(host.sent(), [true, false, false]);
}

/// A pause that was being lifted may still go, so whoever needs one gets another.
#[test]
fn a_pause_that_was_being_lifted_is_not_kept_for_somebody() {
    for starts_with_block in [false, true] {
        let host = Host::new(1);
        host.adapter().block(&held(&[0])).expect("a block");
        let text = fs::read_to_string(&host.note).expect("the note");
        let text = text.replace("\"paused\"", "\"resuming\"");
        fs::write(&host.note, &text).expect("the note");
        let adapter = host.adapter();
        if !starts_with_block {
            adapter.unblock(&held(&[0])).expect("settled");
        }
        adapter.block(&held(&[0])).expect("a block");
        assert_eq!(host.sent(), [true, false, true]);
        let seen = adapter.observe().expect("an observation");
        assert_eq!(seen.blocked.len(), 1);
        assert_ne!(fs::read_to_string(&host.note).expect("the note"), text);
    }
    // The same if it does not show at first.
    let host = Host::new(1);
    host.adapter().block(&held(&[0])).expect("a block");
    let text = fs::read_to_string(&host.note).expect("the note");
    fs::write(&host.note, text.replace("\"paused\"", "\"resuming\"")).expect("the note");
    host.lium
        .fault(|it| it.fields = open().into_iter().collect());
    host.lium
        .after_change(|lium| lium.fault(|it| it.fields.clear()));
    let adapter = host.adapter();
    adapter.block(&held(&[0])).expect("a block");
    assert_eq!(host.sent(), [true, false, true]);
}

/// A request of which nothing is known is waited for before it is forgotten, and a pause that comes
/// even later is told as what it may be, once.
#[test]
fn a_request_that_comes_late_is_told_as_perhaps_hostmuxs() {
    let host = Host::new(1);
    let adapter = host.adapter();
    host.lium.fault(|it| it.set_answer = Some((500, json!({}))));
    assert!(adapter.block(&held(&[0])).is_err());
    let start = host.clock.elapsed();
    adapter.unblock(&Block::default()).expect("given up");
    assert!(host.clock.elapsed() - start >= 12 * SECOND);
    assert!(!host.has_pause());
    host.clock.advance(20 * SECOND);
    host.lium.pause_by_hand(true);
    let told = || {
        host.clock.advance(20 * SECOND);
        adapter.observe().expect("an observation").notices
    };
    let first = told();
    assert!(
        first.len() == 1 && first[0].contains("may be its own"),
        "{first:?}"
    );
    assert!(told().is_empty());
    // Once an answer from four minutes later shows none, one that comes is the host's.
    host.lium.pause_by_hand(false);
    host.clock.advance(240 * SECOND);
    assert!(told().is_empty());
    host.lium.pause_by_hand(true);
    let second = told();
    assert!(
        second.len() == 1 && second[0].contains("not by hostmux"),
        "{second:?}"
    );

    // It shows while hostmux waits for it. What is there is told once, and not again as the host's.
    let host = Host::new(1);
    let adapter = host.adapter();
    host.lium.fault(|it| it.loses_answer = true);
    assert!(adapter.block(&held(&[0])).is_err());
    let mut told = Vec::new();
    for _ in 0..4 {
        told.extend(adapter.observe().expect("an observation").notices);
        host.clock.advance(20 * SECOND);
    }
    assert!(
        told.len() == 1 && told[0].contains("cannot be told"),
        "{told:?}"
    );
}

/// The note could not be written, so nothing was asked for. What the host does then is the host's.
#[test]
fn a_pause_by_the_host_after_a_full_disk_is_not_called_hostmuxs() {
    for restarts in [false, true] {
        let host = Host::new(1);
        let adapter = host.adapter();
        let way = host.note.with_extension("json.new");
        fs::create_dir(&way).expect("a directory");
        assert!(adapter.block(&held(&[0])).is_err());
        assert!(host.sent().is_empty());
        fs::remove_dir(&way).expect("it goes");
        host.lium.pause_by_hand(true);
        host.clock.advance(60 * SECOND);
        let adapter = if restarts { host.adapter() } else { adapter };
        let told = adapter.observe().expect("an observation").notices;
        assert!(
            told.len() == 1 && told[0].contains("not by hostmux"),
            "{told:?}"
        );
        assert!(!told[0].contains("its own"), "{told:?}");
    }
    // A pause that was there before is still known.
    let host = Host::new(1);
    let adapter = host.adapter();
    adapter.block(&held(&[0])).expect("a block");
    let way = host.note.with_extension("json.new");
    host.lium.pause_by_hand(false);
    fs::create_dir(&way).expect("a directory");
    assert!(adapter.block(&held(&[0])).is_err());
    fs::remove_dir(&way).expect("it goes");
    adapter.unblock(&Block::default()).expect("settled");
    assert!(!host.has_pause());
    assert_eq!(host.sent(), [true, false]);
}

/// Lium may ask for more patience than hostmux has. It is believed for two minutes.
#[test]
fn a_wait_that_lium_asks_for_is_believed_for_two_minutes() {
    let host = Host::new(1);
    let adapter = host.adapter();
    host.lium.fault(|it| it.too_often = Some(86_400));
    assert!(matches!(
        adapter.health(),
        Err(AdapterError::Unreachable(_))
    ));
    let before = host.lium.log().len();
    host.clock.advance(60 * SECOND);
    assert!(adapter.health().is_err());
    assert_eq!(host.lium.log().len(), before);
    host.clock.advance(61 * SECOND);
    adapter.health().expect("well");
}

/// The longest time between two questions in this many ticks.
fn longest_gap(host: &Host, coordinator: &Coordinator, ticks: usize) -> Duration {
    let (mut count, mut last) = (asked(host), host.clock.elapsed());
    let mut longest = Duration::ZERO;
    for _ in 0..ticks {
        host.tick(coordinator, 1);
        let now = host.clock.elapsed();
        if asked(host) > count {
            longest = longest.max(now - last);
            (count, last) = (asked(host), now);
        }
    }
    longest.max(host.clock.elapsed() - last)
}

/// A node that is on offer and idle is asked about every three minutes, if nobody else is watched.
/// In every other state it is every twenty seconds.
#[test]
fn it_asks_seldom_only_while_the_node_is_on_offer_and_idle() {
    type Change = fn(&Host);
    let fields = |host: &Host, fields: Vec<(&'static str, Value)>| {
        host.lium
            .fault(|it| it.fields = fields.into_iter().collect());
    };
    let mut host = Host::new(2);
    host.is_alone = true;
    let coordinator = host.start();
    host.tick(&coordinator, 2);
    let idle = longest_gap(&host, &coordinator, 200);
    assert!((175..=190).contains(&idle.as_secs()), "{idle:?}");
    // Lium's own job is no renter.
    host.lium.fault(|it| it.has_job = true);
    host.tick(&coordinator, 2);
    assert!(longest_gap(&host, &coordinator, 100) >= 175 * SECOND);

    let others: [(&str, Change); 8] = [
        ("paused by the host", |it| it.lium.pause_by_hand(true)),
        ("paused, and still shown as listed", |it| {
            it.lium.pause_by_hand(true);
            let fields = [("listing_state", json!("listed"))];
            it.lium.fault(|it| it.fields = fields.into());
        }),
        ("rented", |it| it.lium.rent_through(&[0], Class::OnDemand)),
        ("the key has ended", |it| {
            it.lium.fault(|it| it.key_is_over = true);
        }),
        ("a rental's container", |it| {
            it.lium.fault(|it| it.containers = vec![("pod_1", vec![0])]);
        }),
        ("another word", |it| {
            let fields = [("listing_state", json!("validating"))];
            it.lium.fault(|it| it.fields = fields.into());
        }),
        ("no word", |it| {
            let fields = [("listing_state", Value::Null)];
            it.lium.fault(|it| it.fields = fields.into());
        }),
        ("rented, as one answer says", |it| {
            let fields = [("rented_gpu_count", json!(1))];
            it.lium.fault(|it| it.fields = fields.into());
        }),
    ];
    for (state, change) in others {
        let mut host = Host::new(2);
        host.is_alone = true;
        let coordinator = host.start();
        change(&host);
        host.tick(&coordinator, 2);
        let gap = longest_gap(&host, &coordinator, 200);
        assert!(gap <= 20 * SECOND, "{state}: {gap:?}");
    }

    // Only the list of rentals has somebody.
    let mut host = Host::new(2);
    host.is_alone = true;
    let coordinator = host.start();
    host.lium.fault(|it| it.has_no_pods = true);
    host.lium.rent_through(&[0], Class::OnDemand);
    fields(
        &host,
        vec![
            ("rented", json!(false)),
            ("rented_gpu_count", json!(0)),
            ("rented_gpu_uuids", json!([])),
            ("listing_state", json!("listed")),
        ],
    );
    host.tick(&coordinator, 40);
    assert!(longest_gap(&host, &coordinator, 100) <= 20 * SECOND);

    // Paused by hostmux, and after that idle again.
    let mut host = Host::new(2);
    host.is_alone = true;
    let coordinator = host.start();
    let hold = coordinator
        .create_hold(&cdaq(), &request("a", &[0]))
        .expect("a hold");
    host.tick(&coordinator, 2);
    assert!(longest_gap(&host, &coordinator, 100) <= 20 * SECOND);
    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("released");
    host.tick(&coordinator, 2);
    assert!(longest_gap(&host, &coordinator, 100) >= 175 * SECOND);

    // A request to pause is out, and nobody knows what came of it.
    let mut host = Host::new(1);
    host.is_alone = true;
    let adapter = host.adapter();
    host.lium.fault(|it| it.set_answer = Some((500, json!({}))));
    assert!(adapter.block(&held(&[0])).is_err());
    adapter.unblock(&Block::default()).expect("given up");
    for _ in 0..16 {
        let before = asked(&host);
        adapter.observe().expect("an observation");
        host.clock.advance(20 * SECOND);
        adapter.observe().expect("an observation");
        if host.clock.elapsed() < 230 * SECOND {
            assert!(asked(&host) > before);
        }
    }
    let before = asked(&host);
    host.clock.advance(20 * SECOND);
    adapter.observe().expect("an observation");
    assert_eq!(asked(&host), before, "that is over by now");

    // Somebody needs the node paused, and that does not work.
    let mut host = Host::new(1);
    host.is_alone = true;
    let adapter = host.adapter();
    host.lium
        .fault(|it| it.refuses = Some((403, "scope_missing")));
    assert!(adapter.block(&held(&[0])).is_err());
    for _ in 0..3 {
        adapter.observe().expect("an observation");
        host.clock.advance(20 * SECOND);
    }
    let before = asked(&host);
    adapter.observe().expect("an observation");
    assert!(asked(&host) > before);

    // Another marketplace is watched, which a renter here has to be kept from.
    let mut host = Host::new(2);
    let other = Arc::new(FakeAdapter::new(name("watched"), Scope::Gpu));
    host.others.push(other);
    let coordinator = host.start();
    host.tick(&coordinator, 2);
    assert!(longest_gap(&host, &coordinator, 200) <= 20 * SECOND);
}

/// Three minutes are no risk to anybody who asks: a hold, a release and a container ask at once.
#[test]
fn a_renter_who_came_since_the_last_answer_is_found_at_once() {
    for (has_no_pods, disk_gb) in [(true, 0), (true, 10), (false, 0)] {
        let mut host = Host::new(1);
        host.is_alone = true;
        let coordinator = host.start();
        host.tick(&coordinator, 4);
        until_fresh(&host, &coordinator);
        host.lium.fault(|it| it.has_no_pods = has_no_pods);
        host.lium.rent_through(&[0], Class::OnDemand);
        if !has_no_pods {
            let before = asked(&host);
            host.tick(&coordinator, 1);
            assert!(asked(&host) > before, "its container shows");
        }
        host.clock.advance(SECOND);
        let mut ask = request("a", &[0]);
        ask.disk_gb = disk_gb;
        let lost = coordinator.create_hold(&cdaq(), &ask);
        assert_eq!(lost.err(), Some(Refusal::GpuHeld));
        assert!(!host.lium.is_paused());
    }
}

/// Lium said that hostmux's pause is over, and an older answer shows it again. That is no pause of
/// the host's, and no proof that nobody can rent the node, for as long as it lasts.
#[test]
fn a_pause_that_hostmux_lifted_proves_nothing() {
    for (restarts, lasts) in [(false, 1), (false, 3), (false, 6), (true, 1), (true, 6)] {
        let host = Host::new(1);
        let mut coordinator = host.start();
        let hold = coordinator.create_hold(&cdaq(), &request("a", &[0]));
        let pause = host.lium.pause_now().expect("a pause");
        coordinator
            .release_hold(&cdaq(), &hold.expect("a hold").id, None)
            .expect("released");
        assert!(!host.lium.is_paused());
        if restarts {
            coordinator = host.start();
        }
        let fields = shut(&pause);
        host.lium
            .fault(|it| it.fields = fields.into_iter().collect());
        host.tick(&coordinator, lasts);
        let second = coordinator.create_hold(&cdaq(), &request("b", &[0]));
        assert!(second.is_err() || host.lium.is_paused(), "{lasts}");
        host.lium.fault(|it| it.fields.clear());
        host.tick(&coordinator, 10);
        let told = host.told();
        assert!(!told.contains("not by hostmux"), "{told}");
        assert!(!told.contains("Resume New Rentals"), "{told}");
        if let Ok(hold) = second {
            coordinator
                .release_hold(&cdaq(), &hold.id, None)
                .expect("released");
        }
        host.tick(&coordinator, 10);
        assert!(!host.lium.is_paused() && !host.has_pause());
    }
}

/// Nobody knows whether the end of a pause that was asked for still comes. That the next request is
/// lost too takes nothing away from that.
#[test]
fn a_pause_that_is_being_lifted_is_not_kept_after_a_lost_request() {
    for restarts in [false, true] {
        let mut host = Host::new(1);
        host.adapter().block(&held(&[0])).expect("a block");
        // One request alone fits.
        host.pace.call = SECOND;
        host.lium.fault(|it| it.delays = Some(300 * SECOND));
        assert!(host.adapter().unblock(&Block::default()).is_err());
        host.pace.call = 38 * SECOND;
        let adapter = host.adapter();
        host.lium.fault(|it| {
            it.fields = open().into_iter().collect();
            it.refuses = Some((504, "gateway"));
        });
        assert!(adapter.block(&held(&[0])).is_err());
        host.lium.fault(|it| {
            it.fields.clear();
            it.refuses = None;
        });
        let adapter = if restarts { host.adapter() } else { adapter };
        adapter.block(&held(&[0])).expect("a block");
        // What was asked for first comes only now.
        host.clock.advance(300 * SECOND);
        assert!(host.lium.is_paused(), "{restarts}");
    }

    // The same as a host would meet it, with reads that fail right after that.
    let host = Host::new(1);
    let coordinator = host.start();
    let hold = coordinator.create_hold(&cdaq(), &request("a", &[0]));
    host.lium.fault(|it| it.refuses = Some((504, "gateway")));
    coordinator
        .release_hold(&cdaq(), &hold.expect("a hold").id, None)
        .expect("released");
    host.lium
        .fault(|it| it.fields = open().into_iter().collect());
    host.lium.after_change(|lium| {
        lium.fault(|it| it.answer = Some((503, "{}".to_owned())));
    });
    let lost = coordinator.create_hold(&cdaq(), &request("b", &[0]));
    assert!(lost.is_err());
    host.lium.fault(|it| {
        it.refuses = None;
        it.answer = None;
        it.fields.clear();
    });
    let before = host.sent().len();
    let second = coordinator.create_hold(&cdaq(), &request("c", &[0]));
    assert!(second.is_err() || host.sent()[before..].contains(&true));
}

/// A request that was lost can pause the node later, also after a restart. That is not the host's
/// for certain.
#[test]
fn a_restart_does_not_forget_a_request_that_was_lost() {
    for restarts in [false, true] {
        let host = Host::new(1);
        let adapter = host.adapter();
        host.lium.fault(|it| it.delays = Some(60 * SECOND));
        assert!(adapter.block(&held(&[0])).is_err());
        adapter.unblock(&Block::default()).expect("given up");
        assert!(!host.has_pause());
        let adapter = if restarts { host.adapter() } else { adapter };
        host.clock.advance(60 * SECOND);
        let told = adapter.observe().expect("an observation").notices;
        assert!(
            told.len() == 1 && told[0].contains("may be its own"),
            "{told:?}"
        );
    }
}

/// Lium said that the pause is over, and it is there all the same. It is asked to end it once more.
#[test]
fn a_pause_that_comes_back_is_lifted_again() {
    let host = Host::new(1);
    let adapter = host.adapter();
    adapter.block(&held(&[0])).expect("a block");
    let pause = host.lium.pause_now();
    let over = json!({"format": 1, "node": host.node, "state": "lifted", "pause": null,
                      "lifted": [pause]});
    fs::write(&host.note, over.to_string()).expect("the note");
    let seen = adapter.observe().expect("an observation");
    assert!(seen.unsettled && seen.blocked.is_empty(), "{seen:?}");
    adapter.unblock(&Block::default()).expect("lifted");
    assert!(!host.lium.is_paused() && !host.has_pause());

    // The same while somebody asks for a GPU. They get one on another pause.
    adapter.block(&held(&[0])).expect("a block");
    let pause = host.lium.pause_now();
    let over = json!({"format": 1, "node": host.node, "state": "lifted", "pause": null,
                      "lifted": [pause]});
    fs::write(&host.note, over.to_string()).expect("the note");
    assert!(adapter.block(&held(&[0])).is_err());
    assert!(!host.lium.is_paused());
    adapter.block(&held(&[0])).expect("a block");
    assert!(host.lium.is_paused() && host.lium.pause_now() != pause);
}

/// A request was lost, the next one brought a pause, and the host lifts that after minutes. What the
/// first one may still do is given up by then. That the pause has to be proved again is not.
#[test]
fn a_pause_that_has_gone_is_not_kept_because_a_lost_request_is_given_up() {
    let host = Host::new(1);
    let adapter = host.adapter();
    host.lium.fault(|it| it.set_answer = Some((500, json!({}))));
    assert!(adapter.block(&held(&[0])).is_err());
    adapter.block(&held(&[0])).expect("a block");
    host.clock.advance(300 * SECOND);
    host.lium.pause_by_hand(false);
    adapter.block(&held(&[0])).expect("a block");
    assert!(host.lium.is_paused());
}

/// Lium says 409 to who would lift a pause that is not there, and documents no body for it.
#[test]
fn a_409_says_that_a_pause_is_over_in_whatever_form() {
    for body in [
        json!({"detail": "PAUSE_ID_MISMATCH"}),
        json!({"code": "PAUSE_ID_MISMATCH"}),
        json!({}),
    ] {
        let host = Host::new(1);
        let adapter = host.adapter();
        adapter.block(&held(&[0])).expect("a block");
        host.lium.fault(|it| it.mismatch = Some(body));
        host.lium.pause_by_hand(false);
        adapter.unblock(&Block::default()).expect("settled");
        assert!(!host.has_pause());
    }
    // To who asks for a pause it is another no.
    let host = Host::new(1);
    host.lium.fault(|it| it.set_answer = Some((409, json!({}))));
    let why = host.adapter().block(&held(&[0])).expect_err("a no");
    assert!(why.to_string().contains("409"), "{why}");
}

/// Only the list of rentals has the renter, and one list leaves them out. It is not taken for two.
#[test]
fn one_list_without_the_renter_frees_nothing() {
    let mut host = Host::new(1);
    let other = Arc::new(FakeAdapter::new(name("watched"), Scope::Gpu));
    host.others.push(other.clone());
    let coordinator = host.start();
    host.lium.rent_through(&[0], Class::OnDemand);
    host.lium.fault(|it| {
        it.has_no_pods = true;
        it.fields = [
            ("rented", json!(false)),
            ("rented_gpu_count", json!(0)),
            ("rented_gpu_uuids", json!([])),
            ("listing_state", json!("listed")),
            ("computed_status", json!({"status": "AVAILABLE"})),
        ]
        .into();
    });
    host.tick(&coordinator, 8);
    assert!(!other.blocked().is_empty());
    host.lium.fault(|it| it.rent_lag = 100_000 * SECOND);
    until_fresh(&host, &coordinator);
    host.lium.fault(|it| it.rent_lag = Duration::ZERO);
    for _ in 0..8 {
        host.tick(&coordinator, 1);
        assert!(!other.blocked().is_empty(), "one wrong list is enough");
    }
}

/// Lium says that a pause is there and not which, while an answer does not show hostmux's.
#[test]
fn a_pause_without_a_name_takes_no_known_one_away() {
    let host = Host::new(1);
    let adapter = host.adapter();
    adapter.block(&held(&[0])).expect("a block");
    host.lium.fault(|it| {
        it.fields = open().into_iter().collect();
        it.pause_fields = [("pause_id", Value::Null)].into();
    });
    assert!(adapter.block(&held(&[0])).is_err());
    host.lium.fault(|it| {
        it.fields.clear();
        it.pause_fields.clear();
    });
    let seen = adapter.observe().expect("an observation");
    assert_eq!(seen.notices, [] as [String; 0]);
    adapter.unblock(&Block::default()).expect("resumed");
    assert!(!host.lium.is_paused() && !host.has_pause());
}

/// A pause is known, one answer leaves it out, and the answer to the next request shows one from
/// before it that is over. The known one is not taken for the host's.
#[test]
fn an_older_pause_takes_no_known_one_away() {
    let host = Host::new(2);
    let adapter = host.adapter();
    adapter.block(&held(&[0])).expect("a block");
    let older = host.lium.pause_now().expect("a pause");
    adapter.unblock(&Block::default()).expect("resumed");
    adapter.block(&held(&[0])).expect("a block");
    let known = host.lium.pause_now().expect("a pause");
    host.lium.fault(|it| {
        it.fields = open().into_iter().collect();
        it.pause_fields = [("pause_id", json!(older))].into();
    });
    assert!(adapter.block(&held(&[0])).is_err());
    host.lium.fault(|it| {
        it.fields.clear();
        it.pause_fields.clear();
    });
    for _ in 0..3 {
        host.clock.advance(20 * SECOND);
        let seen = adapter.observe().expect("an observation");
        assert_eq!(seen.notices, [] as [String; 0]);
        let _ = adapter.unblock(&Block::default());
    }
    assert_ne!(host.lium.pause_now(), Some(known));
}

/// Lium says that hostmux made the pause and not which one it is. Nobody is told that it is not
/// hostmux's, also not by the next process.
#[test]
fn a_pause_that_lium_does_not_name_is_told_as_perhaps_hostmuxs() {
    let host = Host::new(1);
    let adapter = host.adapter();
    host.lium
        .fault(|it| it.pause_fields = [("pause_id", Value::Null)].into());
    assert!(adapter.block(&held(&[0])).is_err());
    host.lium.fault(|it| it.pause_fields.clear());
    for adapter in [adapter, host.adapter(), host.adapter()] {
        host.clock.advance(200 * SECOND);
        let told = adapter.observe().expect("an observation").notices;
        let is_true = ["cannot be told", "may be its own"];
        assert!(
            told.len() == 1 && is_true.iter().any(|it| told[0].contains(it)),
            "{told:?}"
        );
    }
}

/// After many holds an older answer shows the last pause that is over, or one of 32 before it.
/// Neither is taken for the host's, and neither keeps the node closed for the next one.
#[test]
fn of_many_pauses_the_last_ones_are_known() {
    for back in [1, 32] {
        let host = Host::new(2);
        let coordinator = host.start();
        let mut pauses = Vec::new();
        for count in 0..40 {
            let ask = request(&format!("a{count}"), &[0]);
            let hold = coordinator.create_hold(&cdaq(), &ask).expect("a hold");
            pauses.push(host.lium.pause_now().expect("a pause"));
            let released = coordinator.release_hold(&cdaq(), &hold.id, None);
            released.expect("released");
        }
        host.told();
        let shown = shut(&pauses[pauses.len() - back]);
        host.lium
            .fault(|it| it.fields = shown.into_iter().collect());
        host.tick(&coordinator, 4);
        let told = host.told();
        assert!(!told.contains("not by hostmux"), "{back}: {told}");
        let got = coordinator.create_hold(&cdaq(), &request("b", &[1]));
        assert!(
            got.is_err() || host.lium.is_paused(),
            "{back}: a hold on a node that anybody can rent"
        );
    }
}

/// A renter came on Lium since its last answer, and the hold ends. Their GPU is opened nowhere.
#[test]
fn a_release_opens_no_gpu_that_lium_rented_out_since() {
    let mut host = Host::new(1);
    let other = Arc::new(FakeAdapter::new(name("watched"), Scope::Gpu));
    host.others.push(other.clone());
    let coordinator = host.start();
    let hold = |reference| {
        let hold = coordinator.create_hold(&cdaq(), &request(reference, &[0]));
        hold.expect("a hold").id
    };
    let release = |id: &str| {
        let released = coordinator.release_hold(&cdaq(), id, None);
        released.expect("released");
    };
    // Once, because more is looked at after the first one.
    release(&hold("a"));
    let id = hold("b");
    host.tick(&coordinator, 8);
    until_fresh(&host, &coordinator);
    host.lium.fault(|it| it.has_no_pods = true);
    host.lium.pause_by_hand(false);
    host.lium.rent_through(&[0], Class::OnDemand);
    host.clock.advance(SECOND);
    release(&id);
    assert!(!other.blocked().is_empty());
}

/// Who waits for somebody else to go asks Lium no more often than any look does.
#[cfg(feature = "priority")]
#[test]
fn a_hold_that_waits_asks_lium_seldom() {
    let mut host = Host::new(1);
    host.priority = hostmux::coordinator::Priority::OnDemandFirst;
    let coordinator = host.start();
    let mut cheap = request("cheap", &[0]);
    cheap.class = Class::Interruptible;
    coordinator
        .create_hold(&world::second(), &cheap)
        .expect("a hold");
    let mut patient = request("a", &[0]);
    patient.wait = 120 * SECOND;
    let before = asked(&host);
    let waited = coordinator.create_hold(&cdaq(), &patient);
    assert_eq!(waited.err(), Some(Refusal::DisplacementTimedOut));
    let count = asked(&host) - before;
    assert!((6..=16).contains(&count), "{count} times in 120 seconds");
}
