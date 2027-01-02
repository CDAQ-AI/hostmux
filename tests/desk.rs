//! How a machine stands, on the page, and the commands of every other day from there. The machine
//! is simulated, the coordinator is the real one, and the browser is a socket.

#[path = "support/page.rs"]
#[allow(dead_code)]
mod page;
#[path = "support/served.rs"]
#[allow(dead_code)]
mod served;
#[path = "support/setup.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/world.rs"]
#[allow(dead_code)]
mod world;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use hostmux::adapter::Scope;
use hostmux::coordinator::book::Kind;
use hostmux::coordinator::drift::{Finding, SURE};
use hostmux::coordinator::{Caller, Coordinator, HoldRequest};
use hostmux::engine::program::PROGRAM;
use hostmux::engine::simulated::{Fault, Item, SimulatedHost};
use hostmux::ui::{Ended, Limits};
use page::{Page, Reply, limits, words};
use serde_json::json;
use served::{SETTINGS, kit, ready, serve};
use support::{UNINSTALL, assert_same, run_typing};
use world::{World, cdaq, name, tick_later};

/// The page of a machine whose coordinator is this one, by its clock.
fn page_of(host: &SimulatedHost, world: &World, coordinator: &Arc<Coordinator>) -> Page {
    serve(host, coordinator);
    let page = Page::start_at(world.clock.clone(), host, kit(), true, limits());
    page.open();
    page
}

/// Asks as a page does that keeps itself current.
fn polled(page: &Page) -> Reply {
    let headers = [
        ("HX-Request-Type", "partial"),
        ("HX-Current-URL", "http://127.0.0.1/status"),
    ];
    page.ask("GET", "/now", &headers, "")
}

/// Asks until the page says it, as somebody who looks at it would.
#[track_caller]
fn until(page: &Page, is_there: impl Fn(&Reply) -> bool) -> Reply {
    let limit = Instant::now() + Duration::from_secs(20);
    loop {
        let reply = polled(page);
        if is_there(&reply) {
            return reply;
        }
        assert!(Instant::now() < limit, "{}", reply.whole_text());
        thread::sleep(Duration::from_millis(50));
    }
}

/// Begins a command, and gives the page once it asks something or has ended.
#[track_caller]
fn begins(page: &Page, fields: &[(&str, &str)]) -> Reply {
    let reply = page.form("/do", fields);
    assert_eq!(reply.status, 303, "{}", reply.whole_text());
    assert_eq!(reply.header("location"), Some("/doing"));
    settled(page)
}

#[track_caller]
fn settled(page: &Page) -> Reply {
    let limit = Instant::now() + Duration::from_secs(20);
    loop {
        let reply = page.get("/doing");
        if !reply.body.contains("id=\"poll\"") {
            return reply;
        }
        assert!(Instant::now() < limit, "{}", reply.whole_text());
        thread::sleep(Duration::from_millis(5));
    }
}

/// Answers the question that this page shows.
fn answers(page: &Page, asked: &Reply, answer: &str) -> Reply {
    let question = asked.value("question").expect("a question");
    page.form("/answer", &[("question", &question), ("answer", answer)])
}

#[track_caller]
fn answered(page: &Page, asked: &Reply, answer: &str) -> Reply {
    let reply = answers(page, asked, answer);
    assert_eq!(reply.status, 303, "{}", reply.whole_text());
    settled(page)
}

/// The words of each cell of the grid, a row for each marketplace.
fn grid(reply: &Reply) -> Vec<Vec<String>> {
    let body = reply.body.split_once("<tbody>").expect("a grid").1;
    let body = body.split_once("</tbody>").expect("its end").0;
    let rows = body.split("<tr>").skip(1);
    let row = |row: &str| {
        let cells = row.split("<td").skip(1);
        let cells = cells.map(|cell| {
            let word = cell.split_once("<strong>").expect("a word").1;
            words(word.split_once("</strong>").expect("its end").0, true)
        });
        cells.collect()
    };
    rows.map(row).collect()
}

/// A cell says who has a GPU, on each marketplace. A page that is open sees it change, and nobody
/// but the coordinator is asked for it.
#[test]
fn the_status_shows_a_hold_while_it_is_taken_and_released() {
    let (host, world) = (ready(), World::new(2, &[Scope::Gpu]));
    let coordinator = world.start();
    tick_later(&world, &coordinator);
    let page = page_of(&host, &world, &coordinator);
    let before = page.get("/status");
    let rows = grid(&before);
    // The one that is watched is first in the list of the settings or last, and both are shown.
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert!(rows.iter().flatten().all(|word| word == "Free"), "{rows:?}");
    before.says("Nobody rents a GPU, and sharing is not shown to work yet");
    before.says("There are none.");

    let asked = world.markets[0].calls().len();
    let hold = coordinator
        .create_hold(&cdaq(), &world.request("one", &[0]))
        .expect("a hold");
    let blocked = world.markets[0].calls().len();
    assert!(blocked >= asked);
    let taken = until(&page, |it| it.headline() != before.headline());
    assert_eq!(taken.headline(), "GPU 0 is rented on cdaq");
    // Whether its agent runs, the coordinator does not know.
    taken.says("hostmux answers its agent when it asks. Whether the agent runs is not known here");
    let rows = grid(&taken);
    let of = |word: &str| rows.iter().filter(|row| row[0] == word).count();
    assert_eq!(
        (of("Rented"), of("Blocked by hostmux"), of("Not given out")),
        (1, 1, 1),
        "{rows:?}"
    );
    assert!(rows.iter().all(|row| row[1] == "Free"), "{rows:?}");
    assert_eq!(taken.value("hold").as_deref(), Some(&*hold.id));

    for _ in 0..20 {
        polled(&page);
    }
    assert_eq!(world.markets[0].calls().len(), blocked, "a call for a page");
    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("a release");
    until(&page, |it| it.headline() == before.headline());
}

/// A marketplace that can only be blocked as a whole has no free GPU left once one is taken.
#[test]
fn a_machine_that_is_blocked_as_a_whole_is_not_shown_as_free() {
    let (host, world) = (ready(), World::new(2, &[Scope::Machine]));
    let coordinator = world.start();
    tick_later(&world, &coordinator);
    let page = page_of(&host, &world, &coordinator);
    let request = world.request("one", &[0]);
    coordinator.create_hold(&cdaq(), &request).expect("a hold");
    let taken = until(&page, |it| it.headline() == "GPU 0 is rented on cdaq");
    let rows = grid(&taken);
    let blocked = ["Blocked by hostmux"; 2];
    assert!(rows.iter().any(|row| *row == blocked), "{rows:?}");
    taken.says("The whole machine has to be blocked here because of GPU 0");
}

/// While a block is being made, for a renter or to keep a GPU, no page says that it is there. The
/// real coordinator is asked in the middle of it. Once the hold has ended, the block is gone.
#[test]
fn a_block_is_said_to_be_there_once_it_is() {
    for is_kept in [false, true] {
        let (host, world) = (ready(), World::new(2, &[Scope::Machine]));
        let coordinator = world.start();
        tick_later(&world, &coordinator);
        let page = page_of(&host, &world, &coordinator);
        let (tell, told) = std::sync::mpsc::channel::<()>();
        let (goes_on, waits) = std::sync::mpsc::channel::<()>();
        world.markets[0].before_next_block(move |_| {
            let _ = tell.send(());
            let _ = waits.recv();
        });
        let request = world.request("one", &[0]);
        let (caller, request) = match is_kept {
            false => (cdaq(), request),
            true => {
                let request = HoldRequest {
                    kind: Kind::Standing,
                    marketplace: Some(name("cdaq")),
                    ..request
                };
                (Caller::Host, request)
            }
        };
        let hold = thread::scope(|scope| {
            let asks = scope.spawn(|| coordinator.create_hold(&caller, &request));
            told.recv().expect("a block is asked for");
            let meanwhile = page.get("/status");
            meanwhile.says("not granted yet");
            let text = grid(&meanwhile).concat().join(", ");
            assert!(!text.contains("Blocked by hostmux"), "{text}");
            assert!(!text.contains("Kept for it"), "{text}");
            assert!(text.contains("Being taken"), "{text}");
            let blocks = text.matches("Being blocked").count();
            assert_eq!(blocks, 2, "{text}");
            drop(goes_on);
            asks.join().expect("it ends").expect("a hold")
        });
        let there = until(&page, |it| !it.whole_text().contains("not granted yet, "));
        assert_eq!(
            grid(&there)
                .concat()
                .join(", ")
                .matches("Blocked by hostmux")
                .count(),
            2
        );
        coordinator
            .release_hold(&caller, &hold.id, None)
            .expect("a release");
        tick_later(&world, &coordinator);
        let after = until(&page, |it| it.whole_text().contains("There are none."));
        assert!(grid(&after).iter().flatten().all(|word| word == "Free"));
    }
}

/// Two renters on one GPU are what the page says first.
#[test]
fn a_double_booking_is_the_headline() {
    let (host, world) = (ready(), World::new(1, &[Scope::Gpu]));
    let coordinator = world.start();
    tick_later(&world, &coordinator);
    let request = world.request("one", &[0]);
    coordinator.create_hold(&cdaq(), &request).expect("a hold");
    world.markets[0].rent_through_a_block(&world.gpu(0), hostmux::names::Class::OnDemand);
    tick_later(&world, &coordinator);
    let page = page_of(&host, &world, &coordinator);
    let shown = page.get("/status");
    assert_eq!(
        shown.headline(),
        "DOUBLE BOOKING: two renters are on one GPU"
    );
    let words = grid(&shown).concat();
    let twice = words.iter().filter(|word| *word == "Double booking");
    assert_eq!(twice.count(), 2, "{words:?}");
}

/// The same if it is not known on which one.
#[test]
fn a_double_booking_that_only_the_number_shows_is_the_headline() {
    let (host, world) = (ready(), World::new(2, &[Scope::Machine]));
    world.markets[0].keep_quiet(&world.gpus(&[0, 1]));
    let coordinator = world.start();
    let request = world.request("one", &[0, 1]);
    coordinator.create_hold(&cdaq(), &request).expect("a hold");
    world.markets[0].rent_through_a_block(&world.gpu(0), hostmux::names::Class::OnDemand);
    tick_later(&world, &coordinator);
    let shown = page_of(&host, &world, &coordinator).get("/status");
    assert_eq!(
        shown.headline(),
        "DOUBLE BOOKING: two renters are on one GPU"
    );
    let words = grid(&shown).concat();
    let unsure = words.iter().filter(|word| *word == "Not sure");
    assert_eq!(unsure.count(), 2, "{words:?}");
}

/// However many pages are open, the coordinator is asked once for all of them.
#[test]
fn many_pages_ask_the_coordinator_once() {
    let (host, world) = (ready(), World::new(1, &[]));
    serve(&host, &world.start());
    let report = serde_json::to_value(world.start().report()).expect("JSON");
    let count = Arc::new(AtomicUsize::new(0));
    let counted = count.clone();
    host.set_coordinator(Some(Arc::new(move |_, path, _| {
        if path == "/v1/report" {
            counted.fetch_add(1, Ordering::SeqCst);
            // Long enough for the others to come meanwhile.
            thread::sleep(Duration::from_millis(100));
        }
        Ok((200, report.clone()))
    })));
    let long = Limits {
        look: Limits::default().look,
        ..limits()
    };
    let page = Page::start_at(world.clock.clone(), &host, kit(), true, long);
    page.open();
    let began = Instant::now();
    thread::scope(|scope| {
        let asks = || (0..5).for_each(|_| assert_eq!(polled(&page).status, 200));
        let all: Vec<_> = (0..8).map(|_| scope.spawn(asks)).collect();
        for one in all {
            one.join().expect("it was answered");
        }
    });
    // It is good for three seconds.
    let most = 1 + usize::try_from(began.elapsed().as_secs() / 3).expect("a number");
    assert!(count.load(Ordering::SeqCst) <= most, "{count:?}");
}

/// A page that only loads itself again without scripts is not somebody who uses it.
#[test]
fn an_open_status_does_not_keep_the_server_up() {
    let host = ready();
    let short = Limits {
        idle: Duration::from_millis(600),
        ..limits()
    };
    let mut page = Page::start(&host, kit(), true, short);
    page.open();
    let thread = page.thread.take().expect("it runs");
    let limit = Instant::now() + Duration::from_secs(20);
    let ended = loop {
        if let Some(ended) = thread.ends_within(Duration::from_millis(30)) {
            break ended;
        }
        assert!(Instant::now() < limit, "it does not end");
        // The last one can find nobody.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| polled(&page)));
    };
    assert_eq!(ended, Ended::Unused);
}

/// What the page was drawn from.
fn seen(reply: &Reply) -> String {
    reply.tag_value("id=\"page\"", "data-seen")
}

/// Each event says what the page would be drawn from now, so the page is drawn again when it has to
/// be and only then.
#[test]
fn a_page_that_listens_is_told_of_each_change() {
    let world = World::new(2, &[Scope::Gpu]);
    let coordinator = world.start();
    tick_later(&world, &coordinator);
    let page = page_of(&ready(), &world, &coordinator);
    let mut ear = page.listen("status").expect("a stream");
    for guard in ["Content-Security-Policy: ", "X-Content-Type-Options: "] {
        assert!(ear.head.contains(guard), "{}", ear.head);
    }
    let mut before = String::new();
    let mut is_drawn_from_it = |ear: &mut page::Ear| {
        let event = ear.hears_that(|event| event["seen"] != json!(before));
        let shown = page.get("/status");
        assert_eq!(event["seen"], json!(seen(&shown)));
        assert!(
            event["says"]
                .as_str()
                .expect("words")
                .starts_with("As of 2026-")
        );
        before = seen(&shown);
    };
    is_drawn_from_it(&mut ear);
    let request = world.request("one", &[0]);
    let hold = coordinator.create_hold(&cdaq(), &request).expect("a hold");
    is_drawn_from_it(&mut ear);
    // "for 2 min" is on the page too.
    world.clock.advance(Duration::from_secs(120));
    is_drawn_from_it(&mut ear);
    let released = coordinator.release_hold(&cdaq(), &hold.id, None);
    released.expect("a release");
    is_drawn_from_it(&mut ear);
    // Nothing happens but the time, which the event says by itself.
    let one = ear.hears().expect("an event");
    let other = ear.hears().expect("an event");
    assert_eq!(one["seen"], other["seen"]);
    assert_eq!(other["again"], false);
}

/// What stands beside the grid is told of too.
#[test]
fn a_change_outside_of_the_grid_is_told() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    tick_later(&world, &coordinator);
    let page = page_of(&ready(), &world, &coordinator);
    let shown = page.get("/status");
    let mut ear = page.listen("status").expect("a stream");
    assert_eq!(ear.hears().expect("an event")["seen"], seen(&shown));
    world.markets[0].notice("the host has mail");
    coordinator.tick();
    let event = ear.hears_that(|event| event["seen"] != seen(&shown));
    let after = page.get("/status");
    assert_eq!(event["seen"], seen(&after));
    assert_eq!(grid(&shown), grid(&after));
    after.says("the host has mail");
}

/// The stream passes the guards of every request, and one that is refused takes no place.
#[test]
fn nobody_else_is_told_of_changes() {
    let page = Page::start(&ready(), kit(), true, limits());
    page.open();
    let own = "ab".repeat(32);
    let own = ("Hostmux-Challenge", own.as_str());
    let refused = |method: &str, path: &str, more: &[(&str, &str)], status: u16| {
        let headers = [&[own][..], more].concat();
        let reply = page.ask(method, path, &headers, "");
        assert_eq!(reply.status, status, "{method} {path} {more:?}");
        assert!(!reply.body.contains("\"seen\""), "{}", reply.body);
        reply.header("hostmux-proof").is_some()
    };
    let path = "/live?of=status";
    for _ in 0..3 {
        assert!(!refused("GET", path, &[("Cookie", "")], 403));
        assert!(!refused("GET", path, &[("Host", "localhost:1")], 403));
        for other in ["http://other.example", "null"] {
            assert!(!refused("GET", path, &[("Origin", other)], 403));
        }
        for from in ["cross-site", "same-site"] {
            assert!(!refused("GET", path, &[("Sec-Fetch-Site", from)], 403));
        }
        refused("POST", path, &[], 403);
        refused("GET", "/live", &[], 400);
        refused("GET", "/live?of=other", &[], 400);
    }
    // Without the question there is nothing by which the page could believe it.
    for challenge in ["", "ab", &"xy".repeat(32)] {
        let reply = page.ask("GET", path, &[("Hostmux-Challenge", challenge)], "");
        assert_eq!(reply.status, 400, "{challenge:?}");
    }
    let all: Vec<_> = (0..limits().listeners)
        .map(|_| page.listen("status").expect("a place"))
        .collect();
    drop(all);
}

/// So many pages can listen that the browser still has a connection left for what they ask, and
/// whoever goes away leaves the place at once.
#[test]
fn only_so_many_pages_listen_at_a_time() {
    let long = Limits {
        look: Duration::from_secs(60),
        ..limits()
    };
    let page = Page::start(&ready(), kit(), true, long);
    page.open();
    assert!(long.listeners < 6, "a browser opens six connections");
    let mut all: Vec<_> = (0..long.listeners)
        .map(|_| page.listen("status").expect("a place"))
        .collect();
    let refused = page.listen("status").err().expect("no place");
    assert_eq!(refused.status, 503);
    // The page is to know that it is hostmux that says so.
    assert!(refused.header("hostmux-proof").is_some());
    assert_eq!(page.get("/status").status, 200);
    drop(all.pop());
    let limit = Instant::now() + Duration::from_secs(10);
    while page.listen("status").is_err() {
        assert!(Instant::now() < limit, "the place is not free");
        thread::sleep(Duration::from_millis(5));
    }
}

/// However many pages listen, the coordinator is asked once for all of them.
#[test]
fn pages_that_listen_share_a_look() {
    let world = World::new(1, &[]);
    let coordinator = world.start();
    let host = ready();
    serve(&host, &coordinator);
    let count = Arc::new(AtomicUsize::new(0));
    let (counted, report) = (count.clone(), serde_json::to_value(coordinator.report()));
    let report = report.expect("JSON");
    host.set_coordinator(Some(Arc::new(move |_, _, _| {
        counted.fetch_add(1, Ordering::SeqCst);
        Ok((200, report.clone()))
    })));
    let short = Limits {
        look: Duration::from_millis(100),
        ..limits()
    };
    let page = Page::start(&host, kit(), true, short);
    page.open();
    let (before, began) = (count.load(Ordering::SeqCst), Instant::now());
    let mut all: Vec<_> = (0..4)
        .map(|_| page.listen("status").expect("a place"))
        .collect();
    for _ in 0..5 {
        for ear in &mut all {
            ear.hears().expect("an event");
        }
    }
    let most = 1 + began.elapsed().as_millis() / 100;
    let asked = count.load(Ordering::SeqCst) - before;
    assert!(asked as u128 <= most, "{asked} in {most}");
}

/// A page that listens is somebody who uses it. How long nobody does is counted from the last one.
#[test]
fn the_server_stays_while_a_page_listens() {
    let short = Limits {
        idle: Duration::from_millis(500),
        ..limits()
    };
    let mut page = Page::start(&ready(), kit(), true, short);
    page.open();
    let mut ear = page.listen("status").expect("a stream");
    let thread = page.thread.take().expect("it runs");
    let until = Instant::now() + 3 * short.idle;
    while Instant::now() < until {
        ear.hears().expect("the server is there");
    }
    let left = Instant::now();
    drop(ear);
    let ended = thread.ends_within(Duration::from_secs(20));
    assert_eq!(ended, Some(Ended::Unused));
    assert!(left.elapsed() >= short.idle, "{:?}", left.elapsed());
}

/// Whoever is gone without a word would hold the server for ever. So a stream ends after a while,
/// and says that the page is to begin the next one.
#[test]
fn a_stream_ends_after_a_while_and_says_so() {
    let short = Limits {
        stream: Duration::from_millis(300),
        ..limits()
    };
    let page = Page::start(&ready(), kit(), true, short);
    page.open();
    let mut ear = page.listen("status").expect("a stream");
    let last = ear.hears_that(|event| event["again"] == true);
    assert!(last["seen"].is_string());
    assert_eq!(ear.hears(), None);
    assert!(page.listen("status").is_ok());
}

/// Pages that listen, and wait long for the next event, do not keep the server.
#[test]
fn the_server_ends_at_once_with_pages_that_listen() {
    let long = Limits {
        look: Duration::from_secs(60),
        ..limits()
    };
    let mut page = Page::start(&ready(), kit(), true, long);
    page.open();
    let mut all: Vec<_> = (0..long.listeners)
        .map(|_| page.listen("status").expect("a place"))
        .collect();
    for ear in &mut all {
        ear.hears().expect("the first event");
    }
    let began = Instant::now();
    assert_eq!(page.stop(), Ended::Stopped);
    assert!(began.elapsed() < Duration::from_secs(10), "{began:?}");
    for ear in &mut all {
        assert_eq!(ear.hears(), None);
    }
}

/// The page says what `status` says, and is never better than it.
#[test]
fn the_page_never_says_better_than_status() {
    let world = World::new(2, &[Scope::Gpu]);
    let silent: fn(&SimulatedHost) = |host| host.set_coordinator(None);
    let stopped: fn(&SimulatedHost) = |host| {
        host.set_coordinator(None);
        host.change(|content| {
            let service = content.services.get_mut("hostmux").expect("the service");
            service.is_active = false;
        });
    };
    let between: fn(&SimulatedHost) = |host| {
        host.set_coordinator(None);
        host.change(|content| {
            let service = content.services.get_mut("hostmux").expect("the service");
            (service.is_active, service.is_changing) = (false, true);
        });
    };
    let odd: fn(&SimulatedHost) = |host| {
        host.set_coordinator(Some(Arc::new(|_, _, _| Ok((200, json!({}))))));
    };
    for (case, spoil, headline) in [
        ("silent", silent, "How this machine stands cannot be told"),
        (
            "stopped",
            stopped,
            "The coordinator does not run, and no GPU is protected",
        ),
        (
            "between",
            between,
            "The coordinator is between two starts, and no GPU is protected now",
        ),
        ("odd", odd, "How this machine stands cannot be told"),
    ] {
        let host = ready();
        let coordinator = world.start();
        let page = page_of(&host, &world, &coordinator);
        spoil(&host);
        let shown = page.get("/status");
        assert!(
            shown.headline().contains(headline),
            "{case}: {}",
            shown.headline()
        );
        for never in ["is shared", "nobody rents", "Nobody rents"] {
            assert!(
                !shown.headline().contains(never),
                "{case}: {}",
                shown.headline()
            );
        }
        // Every reason that the command gives is here.
        let run = support::run(&host, &kit(), &["status"]);
        assert_ne!(run.exit, hostmux::Exit::Ok, "{case}");
        shown.says("What needs you");
        let text = shown.whole_text();
        let plain = |text: &str| text.replace(['`', ' '], "").to_lowercase();
        for why in run.err.split("hostmux: ").filter(|why| !why.is_empty()) {
            let why = why.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(plain(&text).contains(&plain(&why)), "{case}: {why}\n{text}");
        }
        if case == "between" {
            assert!(!text.contains("systemctl start"), "{text}");
        }
    }
}

/// What was undone by hand is named with its step, and put back from the page as by the command.
#[test]
fn a_fix_that_was_undone_is_shown_and_repaired() {
    let undo = |host: &SimulatedHost| {
        host.change(|content| {
            content.items.remove("/etc/systemd/system/hostmux.service");
        });
    };
    let (by_page, by_hand) = (ready(), ready());
    undo(&by_page);
    undo(&by_hand);
    let mut world = World::new(1, &[]);
    world.steps = vec![("machine-service", "cdaq")];
    world.find(
        "machine-service",
        Finding::Drifted("the file is gone".to_owned()),
    );
    let coordinator = world.start();
    coordinator.check();
    world.clock.advance(SURE);
    coordinator.check();
    // The coordinator's report alone; the settings stay those of setup, for the comparison.
    let report = serde_json::to_value(coordinator.report()).expect("JSON");
    for host in [&by_page, &by_hand] {
        let report = report.clone();
        host.set_coordinator(Some(Arc::new(move |_, _, _| Ok((200, report.clone())))));
    }
    let page = Page::opened(&by_page, kit());
    let shown = page.get("/status");
    shown.says("machine-service");
    shown.says("Review the repair");

    let undone = by_page.content();
    let asks = begins(&page, &[("what", "repair")]);
    assert_eq!(asks.headline(), "Repair: read this, then answer");
    asks.says("machine-service");
    assert_same(&undone, &by_page.content(), "changed before a yes");
    // Only a typed yes does it, and only to this question.
    let no = answers(&page, &asks, "Yes");
    assert_eq!(no.status, 422);
    no.says("Only yes goes on");
    let other = "0".repeat(64);
    let stale = page.form("/answer", &[("question", &other), ("answer", "yes")]);
    assert_eq!(stale.status, 422);
    stale.says("This is not the question that you answered");
    assert_same(&undone, &by_page.content(), "changed without a yes");
    let end = answered(&page, &asks, "yes");
    let run = run_typing(&by_hand, &kit(), &["repair"], &["yes"]);
    end.says("What was repaired holds again");
    assert_same(&by_page.content(), &by_hand.content(), "by the page");
    assert_eq!(by_page.calls(), by_hand.calls());
    assert!(run.text().contains("What was repaired holds again"));
}

/// Leaving, another command and the end of the page are all a no.
#[test]
fn a_question_that_is_left_changes_nothing() {
    let host = ready();
    let mut page = Page::opened(&host, kit());
    let before = host.content();
    let asks = begins(&page, &[("what", "uninstall")]);
    asks.says("Type yes to go on");
    // Leaving is for the question that was read, as an answer is.
    assert_eq!(page.form("/leave", &[]).status, 422);
    let question = asks.value("question").expect("a question");
    let left = page.form("/leave", &[("question", &question)]);
    assert_eq!(left.status, 303);
    let left = settled(&page);
    assert_eq!(left.headline(), "Uninstall: left without your answer");
    left.says("Nothing was changed");
    // The old question is not answered any more.
    assert_eq!(answers(&page, &asks, "yes").status, 422);

    let first = begins(&page, &[("what", "uninstall")]);
    let second = begins(&page, &[("what", "remove"), ("name", "alpha")]);
    assert_ne!(first.value("question"), second.value("question"));
    assert_eq!(answers(&page, &first, "yes").status, 422);
    assert_same(&before, &host.content(), "a command that was left");
    assert_eq!(page.stop(), Ended::Stopped);
    assert_same(&before, &host.content(), "a page that was stopped");
}

/// Nobody answers for so long that the page ends. The question is not left open for ever.
#[test]
fn a_question_that_nobody_answers_ends_with_the_page() {
    let host = ready();
    let short = Limits {
        idle: Duration::from_millis(900),
        ..limits()
    };
    let mut page = Page::start(&host, kit(), true, short);
    page.open();
    let before = host.content();
    begins(&page, &[("what", "uninstall")]);
    let thread = page.thread.take().expect("it runs");
    assert_eq!(thread.join().expect("it ends"), Ended::Unused);
    assert_same(&before, &host.content(), "nobody said yes");
}

#[test]
fn an_uninstall_from_the_page_is_the_commands_and_the_page_goes_on() {
    let (by_page, by_hand) = (ready(), ready());
    let page = Page::opened(&by_page, kit());
    let asks = begins(&page, &[("what", "uninstall")]);
    let end = answered(&page, &asks, "yes");
    let run = support::run(&by_hand, &kit(), UNINSTALL);
    assert_eq!(run.exit, hostmux::Exit::Ok, "{}", run.text());
    assert_eq!(
        end.headline(),
        "Uninstall: ended well",
        "{}",
        end.whole_text()
    );
    assert_same(&by_page.content(), &by_hand.content(), "by the page");
    assert_eq!(page.get("/status").status, 200);
    page.get("/").says("This machine can be shared");
}

/// Each command begins, and none changes anything before an answer.
#[test]
fn every_command_begins_from_the_page() {
    let host = ready();
    let world = World::new(2, &[]);
    let coordinator = world.start();
    let hold = coordinator
        .create_hold(&cdaq(), &world.request("one", &[0]))
        .expect("a hold");
    let report = serde_json::to_value(coordinator.report()).expect("JSON");
    host.set_coordinator(Some(Arc::new(move |_, _, _| Ok((200, report.clone())))));
    let page = Page::opened(&host, kit());
    let before = host.content();
    // Each has come as far as its question, or as the reason why it has none.
    let mut ends = Vec::new();
    for (fields, command) in [
        (&[("what", "repair")][..], "hostmux repair"),
        (&[("what", "lost-holds")], "hostmux repair --lost-holds"),
        (&[("what", "list"), ("name", "alpha")], "hostmux list alpha"),
        (&[("what", "add"), ("name", "alpha")], "hostmux add alpha"),
        (
            &[("what", "remove"), ("name", "alpha")],
            "hostmux remove alpha",
        ),
        (
            &[("what", "priority"), ("priority", "never_displace")],
            "hostmux set priority never_displace",
        ),
        (
            &[("what", "reserve"), ("name", "alpha"), ("count", "1")],
            "hostmux reserve alpha 1",
        ),
        (
            &[("what", "release"), ("hold", &hold.id)],
            "hostmux release cdaq-1",
        ),
        (&[("what", "verify")], "hostmux verify"),
        (&[("what", "upgrade")], "hostmux upgrade"),
        (
            &[("what", "upgrade"), ("version", "1.2.3")],
            "hostmux upgrade --to 1.2.3",
        ),
        (&[("what", "uninstall")], "hostmux uninstall"),
    ] {
        let shown = begins(&page, fields);
        shown.says(command);
        assert!(
            !shown.whole_text().contains("Usage"),
            "{}",
            shown.whole_text()
        );
        assert_same(&before, &host.content(), command);
        ends.push(shown.headline());
    }
    assert_eq!(
        ends,
        [
            "Repair: something needs you",
            "A new file of holds: ended well",
            "Listing: a question",
            "Add a marketplace: something needs you",
            "Remove a marketplace: read this, then answer",
            "Priority: something needs you",
            "Reserve: something needs you",
            "Clear a hold: read this, then answer",
            "Ask the marketplaces: not in this build",
            "Upgrade: not in this build",
            "Upgrade: not in this build",
            "Uninstall: read this, then answer",
        ]
    );
    for (fields, why) in [
        (&[("what", "format")][..], "nothing that the page can do"),
        (&[], "nothing that the page can do"),
        (
            &[("what", "remove"), ("name", "--yes")],
            "Choose a marketplace",
        ),
        (
            &[("what", "release"), ("hold", "--yes")],
            "nothing that the page can do",
        ),
        (
            &[("what", "reserve"), ("name", "alpha"), ("count", "-1")],
            "This has to be a number",
        ),
        (
            &[("what", "upgrade"), ("version", "--yes")],
            "This has to be a version",
        ),
    ] {
        let reply = page.form("/do", fields);
        assert_eq!(reply.status, 422, "{fields:?}");
        reply.says(why);
    }
    // A command begins with a form of ours, and never with a link.
    assert_eq!(page.get("/do?what=uninstall").status, 404);
    let fields = [("what", "uninstall")];
    assert_eq!(page.post_to("/do", &fields).status, 403);
    assert_same(&before, &host.content(), "a form that is not taken");
}

/// A key that is asked for is typed into a field that hides it, and comes back nowhere.
#[test]
fn a_key_that_a_command_asks_for_is_never_shown() {
    let host = ready();
    let page = Page::opened(&host, kit());
    // With the marketplace, its key goes from the machine.
    let asks = begins(&page, &[("what", "remove"), ("name", "alpha")]);
    let end = answered(&page, &asks, "yes");
    assert_eq!(
        end.headline(),
        "Remove a marketplace: ended well",
        "{}",
        end.whole_text()
    );
    let mut shown = begins(&page, &[("what", "add"), ("name", "alpha")]);
    let mut asked_for_key = false;
    for _ in 0..20 {
        let Some(field) = shown.field("answer") else {
            break;
        };
        let is_key = field.contains("type=\"password\"");
        asked_for_key |= is_key;
        let text = shown.body.split_once("id=\"question\">").expect("one").1;
        let text = words(text.split_once("</h2>").expect("its end").0, true);
        let answer = match () {
            () if is_key => support::KEY,
            () if shown.whole_text().contains("Type yes to go on") => "yes",
            () if text.contains("no (press Enter)?") => "no",
            () if text.contains("Your listing") => "create",
            () if text.contains("end_date") => "2027-03-01",
            () if text.contains("bid") => "0.10",
            () => "0.42",
        };
        shown = answered(&page, &shown, answer);
    }
    assert!(asked_for_key, "{}", shown.whole_text());
    assert!(shown.field("answer").is_none(), "{}", shown.whole_text());
    page.get("/doing");
    page.get("/changes");
    page.get("/status");
    assert!(!page.said().contains(support::KEY));
}

/// Without root the page shows how the machine stands and says how to change it. It changes
/// nothing, also if it is told to.
#[test]
fn a_page_without_root_changes_nothing() {
    let world = World::new(1, &[Scope::Gpu]);
    for (is_root, can_change, is_readable) in [
        (false, true, false),
        (false, true, true),
        (true, false, false),
    ] {
        let host = ready();
        serve(&host, &world.start());
        if is_readable {
            // Then it is the coordinator that tells this to root alone.
            let settings = host.text(SETTINGS).expect("the settings");
            host.put(SETTINGS, &settings);
        }
        if !is_root {
            host.become_user();
        }
        let page = Page::start(&host, kit(), can_change, limits());
        page.open();
        let before = host.content();
        for path in ["/status", "/change", "/add", "/rehearse", "/changes"] {
            let shown = page.get(path);
            assert_eq!(shown.status, 200);
            assert!(!shown.body.contains("action=\"/do\""), "{path}");
            if !is_root {
                shown.says("sudo hostmux ui");
            }
            if !is_root && path == "/status" {
                shown.says("Without root, how this machine stands cannot be told");
                shown.says("the holds and the state of sharing are told to root alone");
                assert!(!shown.whole_text().contains("GPU 0"));
                shown.says(match is_readable {
                    true => "The coordinator tells this to root alone",
                    false => "coordinator.json: it cannot be read: permission denied",
                });
            }
        }
        for what in ["repair", "uninstall", "rehearse", "verify", "upgrade"] {
            let reply = page.form("/do", &[("what", what)]);
            assert_eq!(reply.status, 403);
            assert_eq!(reply.headline(), "Nothing was changed");
        }
        assert_eq!(page.get("/doing").header("location"), Some("/status"));
        assert_same(&before, &host.content(), "a page that only shows");
        assert!(host.calls().is_empty(), "{:?}", host.calls());
    }
}

/// Another program is put in place, as by an upgrade at a terminal.
fn is_replaced(host: &SimulatedHost) {
    host.change(|content| {
        let Some(Item::Program { build, .. }) = content.items.get_mut(PROGRAM) else {
            panic!("a program");
        };
        *build = "another".to_owned();
    });
}

/// A status that was open all the time says so by itself.
#[test]
fn an_open_status_notices_another_program() {
    let host = ready();
    let page = Page::opened(&host, kit());
    page.get("/status").says("Change something");
    is_replaced(&host);
    until(&page, |it| {
        it.whole_text().contains("Another hostmux is installed now")
    });
}

/// Another hostmux took the place of the one that serves the page.
#[test]
fn an_old_page_changes_nothing_more() {
    let host = ready();
    let page = Page::opened(&host, kit());
    page.get("/status").says("Change something");
    let asks = begins(&page, &[("what", "uninstall")]);
    is_replaced(&host);
    let before = host.content();
    // The question was there before the other program was.
    let late = answers(&page, &asks, "yes");
    assert_eq!(late.status, 403, "{}", late.whole_text());
    late.says("Another hostmux is installed now");
    settled(&page).says("left without your answer");
    assert_same(&before, &host.content(), "an old question");
    // An open status sees it too.
    polled(&page).says("Another hostmux is installed now");
    page.get("/status").says("Another hostmux is installed now");
    for what in ["repair", "uninstall"] {
        let reply = page.form("/do", &[("what", what)]);
        assert_eq!(reply.status, 403);
        reply.says("start the new one with sudo hostmux ui");
    }
    assert_eq!(page.form("/review", &[("yes", "yes")]).status, 403);
    assert_same(&before, &host.content(), "an old page");
}

/// The record is the command's.
#[test]
fn the_changes_are_those_of_the_command() {
    let host = ready();
    let page = Page::opened(&host, kit());
    let shown = page.get("/changes");
    let run = support::run(&host, &kit(), &["status", "--changes"]);
    let lines = run.text().matches(" - ").count();
    assert!(lines > 3);
    assert_eq!(shown.body.matches("<li>").count(), lines);
    shown.says(SETTINGS);
}

/// A rehearsal asks nothing at a terminal. The page says first what it does.
#[test]
fn a_rehearsal_begins_only_from_its_own_screen() {
    let host = ready();
    let page = Page::opened(&host, kit());
    let first = page.get("/rehearse");
    first.says("hostmux takes one free GPU");
    assert!(host.calls().is_empty(), "to look at it began one");
    let end = begins(&page, &[("what", "rehearse")]);
    end.says("hostmux verify --rehearse");
    assert!(end.headline().starts_with("Rehearsal: "));
}

/// A command that fails half-way says so, and the next one goes on.
#[test]
fn a_command_that_fails_says_so() {
    let host = ready();
    let page = Page::opened(&host, kit());
    let asks = begins(&page, &[("what", "uninstall")]);
    host.set_fault(2, Fault::FailsBefore);
    let end = answered(&page, &asks, "yes");
    assert_eq!(
        end.headline(),
        "Uninstall: it failed",
        "{}",
        end.whole_text()
    );
    host.restart();
    let asks = begins(&page, &[("what", "uninstall")]);
    let end = answered(&page, &asks, "yes");
    assert_eq!(
        end.headline(),
        "Uninstall: ended well",
        "{}",
        end.whole_text()
    );
}

/// While a command works, no other one begins, and the page says so instead of showing the first
/// one as if it were the second.
#[test]
fn a_second_command_says_that_it_was_not_begun() {
    let host = ready();
    let (goes_on, waits) = std::sync::mpsc::channel::<()>();
    let waits = std::sync::Mutex::new(waits);
    host.set_coordinator(Some(Arc::new(move |_, _, _| {
        // Until the test lets go.
        let _ = waits.lock().expect("alone").recv();
        Ok((200, json!({})))
    })));
    let page = Page::opened(&host, kit());
    assert_eq!(page.form("/do", &[("what", "repair")]).status, 303);
    // Setup does not begin beside it, and the page is not stopped under it.
    for path in ["/review", "/stop"] {
        let reply = page.form(path, &[("yes", "yes")]);
        let leads = (reply.status, reply.header("location"));
        assert_eq!(leads, (303, Some("/doing")), "{path}");
    }
    let second = page.form("/do", &[("what", "uninstall")]);
    assert_eq!(second.status, 409, "{}", second.whole_text());
    assert_eq!(second.headline(), "This was not begun");
    second.says("hostmux repair is at work");
    drop(goes_on);
    let first = settled(&page);
    first.says("hostmux repair");
}

/// What was answered to setup is forgotten once a command had a yes, and not by one that was left.
#[test]
fn a_command_that_was_left_keeps_the_answers_to_setup() {
    let page = Page::opened(&ready(), kit());
    let begun = [("of:alpha", "yes")];
    let taken = page.form("/marketplaces", &begun);
    assert_eq!(taken.status, 303, "{}", taken.whole_text());
    let leads = taken.header("location").expect("a way").to_owned();
    let is_kept = |page: &Page| page.get(&leads).status == 200;
    assert!(is_kept(&page));
    let asks = begins(&page, &[("what", "remove"), ("name", "alpha")]);
    let question = asks.value("question").expect("a question");
    page.form("/leave", &[("question", &question)]);
    settled(&page);
    assert!(is_kept(&page), "the answers are gone");
    let asks = begins(&page, &[("what", "remove"), ("name", "alpha")]);
    answered(&page, &asks, "yes");
    let limit = Instant::now() + Duration::from_secs(20);
    while is_kept(&page) {
        assert!(Instant::now() < limit, "the answers are still there");
        thread::sleep(Duration::from_millis(5));
    }
}

/// What was sent stays in the form that is refused.
#[test]
fn a_refused_form_keeps_what_was_sent() {
    let (host, world) = (ready(), World::new(1, &[Scope::Gpu]));
    let coordinator = world.start();
    let page = page_of(&host, &world, &coordinator);
    let sent = [("what", "reserve"), ("name", "second"), ("count", "1.5")];
    let reply = page.form("/do", &sent);
    // The recipes of this build may not know the marketplace, and the number is looked at first.
    assert_eq!(reply.status, 422);
    reply.says("This has to be a number");
    let form = |id: &str| {
        let part = reply
            .body
            .split_once(&format!("id=\"{id}-name\""))
            .expect(id)
            .1;
        part.split_once("</form>").expect("its end").0.to_owned()
    };
    let is_chosen = |form: &str| {
        let option = form.split("<option").find(|it| it.contains("selected"));
        option.is_some_and(|it| it.contains("value=\"second\""))
    };
    let reserve = form("reserve");
    assert!(is_chosen(&reserve), "{reserve}");
    assert!(reserve.contains("value=\"1.5\""), "{reserve}");
    // The other forms have a choice of their own.
    assert!(!is_chosen(&form("list")) && !is_chosen(&form("remove")));
    let reply = page.form("/do", &[("what", "upgrade"), ("version", "1.2")]);
    assert_eq!(reply.value("version").as_deref(), Some("1.2"));
    // A key that was pasted into the wrong field does not come back.
    for (what, field) in [("reserve", "count"), ("upgrade", "version")] {
        for key in [support::KEY, "12345678901234567890"] {
            let sent = [("what", what), ("name", "second"), (field, key)];
            let reply = page.form("/do", &sent);
            assert_eq!(reply.status, 422);
            assert!(!reply.body.contains(key), "{field}");
        }
    }
}

/// A machine that was never set up is not told of holds or of setting it up again.
#[test]
fn a_machine_that_was_never_set_up_is_told_so() {
    let page = Page::opened(&support::host(), kit());
    for path in ["/status", "/change"] {
        let shown = page.get(path);
        shown.says("Set up this machine");
        for never in ["Set up again", "wrote them down last", "cannot be told"] {
            assert!(!shown.whole_text().contains(never), "{path}: {never}");
        }
    }
}

/// An address in a marketplace's own words is no link on the page of a tool that runs as root.
#[test]
fn an_address_from_a_marketplace_is_no_link() {
    let (host, world) = (ready(), World::new(1, &[Scope::Gpu]));
    let coordinator = world.start();
    tick_later(&world, &coordinator);
    let page = page_of(&host, &world, &coordinator);
    let settings = host.text(SETTINGS).expect("the settings");
    let digest = hostmux::digest::sha256(settings.as_bytes());
    let mut report = serde_json::to_value(coordinator.report()).expect("JSON");
    report["status"]["settings_digest"] = json!(digest);
    let says = "it says: sign in at https://example.com/now";
    for it in report["marketplaces"].as_array_mut().expect("a list") {
        if it["watched"] == true {
            it["problem"] = json!({ "kind": "failed", "message": says, "stops_holds": true });
        }
    }
    host.set_coordinator(Some(Arc::new(move |_, _, _| Ok((200, report.clone())))));
    let shown = until(&page, |it| it.whole_text().contains("example.com/now"));
    assert!(!shown.body.contains("href=\"https://example.com"));
}

/// A command is refused by the program of before also if no page has looked since.
#[test]
fn a_command_looks_first_which_program_is_there() {
    let host = ready();
    let page = Page::opened(&host, kit());
    page.get("/status");
    let before_it = host.content();
    is_replaced(&host);
    let replaced = host.content();
    assert_ne!(before_it, replaced);
    let reply = page.form("/do", &[("what", "uninstall")]);
    assert_eq!(reply.status, 403);
    assert_eq!(page.get("/doing").header("location"), Some("/status"));
    assert_same(&replaced, &host.content(), "an old program");
}

/// A build without `usage` has no page of it, no way to it and no command of it.
#[cfg(not(feature = "usage"))]
#[test]
fn without_usage_there_is_no_trace_of_its_page() {
    let page = Page::opened(&ready(), kit());
    for path in [
        "/usage",
        "/usage.csv",
        "/files/usage.css",
        "/files/usage.js",
    ] {
        assert_eq!(page.get(path).status, 404, "{path}");
    }
    for path in ["/status", "/", "/licences"] {
        let body = page.get(path).body.to_lowercase();
        assert!(!body.contains("usage"), "{path}: {body}");
    }
    for what in ["usage-clear", "earnings-on", "earnings-off"] {
        let reply = page.form("/do", &[("what", what), ("name", "alpha")]);
        assert_eq!(reply.status, 422, "{what}");
    }
}

/// With it, the status leads there, once there is something to have a record of.
#[cfg(feature = "usage")]
#[test]
fn the_status_leads_to_the_usage() {
    let page = Page::opened(&ready(), kit());
    assert!(page.get("/status").body.contains("href=\"/usage\""));
    let page = Page::opened(&support::host(), kit());
    assert!(!page.get("/status").body.contains("href=\"/usage\""));
}
