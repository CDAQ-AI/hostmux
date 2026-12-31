//! The page on usage as the server writes it: the figures of `hostmux usage`, and nothing of a
//! marketplace's that is not made fit to be shown.

#![cfg(feature = "usage")]

#[path = "support/fixed.rs"]
#[allow(dead_code)]
mod fixed;
#[path = "support/page.rs"]
#[allow(dead_code)]
mod page;
#[path = "support/scene.rs"]
#[allow(dead_code)]
mod scene;
#[path = "support/served.rs"]
#[allow(dead_code)]
mod served;
#[path = "support/setup.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/temp.rs"]
mod temp;
#[path = "support/world.rs"]
#[allow(dead_code)]
mod world;

use std::collections::BTreeMap;
use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant};

use hostmux::adapter::Scope;
use hostmux::clock::{Clock, ManualClock, Timestamp};
use hostmux::coordinator::book::Kind;
use hostmux::coordinator::{Caller, HoldRequest};
use hostmux::engine::simulated::SimulatedHost;
use hostmux::local::client::Silence;
use hostmux::names::Class;
use hostmux::setup::figures::{self, Figures, Known, Measure, On, Period};
use hostmux::ui::Limits;
use hostmux::usage::Day;
use hostmux::usage::earnings::Source;
use hostmux::usage::money::Amount;
use serde_json::{Value, json};

use fixed::{Says, amount, kit};
use page::{Page, Reply, limits};
use scene::Scene;
use world::{cdaq, name};

const VIEWS: [&str; 6] = [
    "marketplaces",
    "days",
    "trend",
    "timeline",
    "calendar",
    "payouts",
];
const BEFORE: Known = Known::Nothing("Before the record began");
const MEASURES: [&str; 2] = ["hours", "earned"];

/// The fixed record, made once for the tests that run together and only read it.
fn fixed_scene() -> Arc<Scene> {
    static SCENE: Mutex<Weak<Scene>> = Mutex::new(Weak::new());
    let mut known = SCENE.lock().unwrap_or_else(PoisonError::into_inner);
    known.upgrade().unwrap_or_else(|| {
        let scene = Arc::new(fixed::scene());
        *known = Arc::downgrade(&scene);
        scene
    })
}

fn page_with(scene: &Scene, can_change: bool, limits: Limits) -> Page {
    let clock = scene.world.clock.clone();
    let page = Page::start_at(clock, &scene.host, kit(), can_change, limits);
    page.open();
    page
}

fn page_of(scene: &Scene) -> Page {
    page_with(scene, true, limits())
}

#[track_caller]
fn view(page: &Page, view: &str, measure: &str, period: &str) -> Reply {
    let path = format!("/usage?view={view}&measure={measure}&period={period}");
    let reply = page.get(&path);
    assert_eq!(reply.status, 200, "{path}");
    reply
}

fn day(text: &str) -> Day {
    Day::try_from(text.to_owned()).expect("a day")
}

/// A day later than the clock that a test begins with.
fn after(days: u64) -> u64 {
    day("2026-01-01").number() * 86_400 + days * 86_400
}

fn time(unix: u64) -> Value {
    json!(Timestamp::from_unix(unix))
}

/// An answer of the coordinator about these days, all of which were recorded and idle.
fn idle(first: &str, last: &str, gpus: u64) -> Value {
    let (first, last) = (day(first), day(last));
    let days = first.number()..=last.number();
    let days: Vec<Value> = days
        .map(|number| {
            json!({
                "day": Day::from_number(number), "recorded_s": 86400, "rented_s": {},
                "kept_s": 0, "tested_s": 0, "idle_s": 86400 * gpus,
            })
        })
        .collect();
    let there = json!([{ "from": time(first.number() * 86_400), "until": time((last.number() + 1) * 86_400) }]);
    let gpu = |number: u64| {
        let gpu = format!("GPU-{number:08}-0000-0000-0000-000000000000");
        json!({ "gpu": gpu, "there": there })
    };
    json!({
        "from": first, "to": last,
        "since": time(first.number() * 86_400), "until": time(last.number() * 86_400 + 86400),
        "gpus": (0..gpus).map(gpu).collect::<Vec<_>>(),
        "total": {
            "recorded_s": 86400 * days.len(), "rented_s": {}, "kept_s": 0, "tested_s": 0,
            "idle_s": 86400 * gpus * days.len() as u64,
        },
        "not_recorded": [], "set_aside": [], "record_error": null,
        "marketplaces": [{
            "marketplace": "watched-1", "rented_s": 0, "share": 0.0, "rentals": 0,
            "median_s": null, "longest_s": null,
        }],
        "days": days, "rentals": [], "rentals_left_out": 0, "earnings": [], "earned": [],
    })
}

/// What the page has from a coordinator that says this, at the end of the last day.
fn figures_of(answer: &Value) -> Figures {
    let host = SimulatedHost::ready();
    let last = day(answer["to"].as_str().expect("a day"));
    let first = day(answer["from"].as_str().expect("a day"));
    let answer = answer.clone();
    host.set_coordinator(Some(Arc::new(move |_, _, _| Ok((200, answer.clone())))));
    let clock = ManualClock::default();
    let now = last.number() * 86_400 + 86_399;
    clock.advance(Duration::from_secs(now - clock.now().unix()));
    figures::figures(&host, &kit(), Some(&clock), first, last).expect("an answer")
}

/// The page over a coordinator that says this to every question about usage.
fn page_that_says(answer: Value) -> (SimulatedHost, Page) {
    let scene = Scene::new(1);
    let report = serde_json::to_value(scene.coordinator.report()).expect("JSON");
    let host = scene.host.clone();
    // It is the end of the last day.
    let last = day(answer["to"].as_str().expect("a day"));
    let now = last.number() * 86_400 + 86_399;
    let clock = &scene.world.clock;
    clock.advance(Duration::from_secs(now.saturating_sub(clock.now().unix())));
    host.set_coordinator(Some(Arc::new(move |_, path, _| {
        let is_report = path == "/v1/report";
        Ok((200, if is_report { &report } else { &answer }.clone()))
    })));
    let page = page_of(&scene);
    (host, page)
}

/// Every figure of the page is the command's.
#[test]
fn the_page_has_the_figures_of_the_command() {
    let scene = fixed_scene();
    let page = page_of(&scene);
    let said = scene.json(&["--from", "2026-01-07", "--to", "2026-01-20"]);
    let hours = |seconds: &Value| {
        let tenths = (seconds.as_u64().expect("seconds") + 180) / 360;
        format!("{}.{} h", tenths / 10, tenths % 10)
    };
    let table = view(&page, "days", "hours", "14");
    for row in said["marketplaces"].as_array().expect("rows") {
        table.says(&hours(&row["rented_s"]));
        table.says(&row["rentals"].to_string());
    }
    table.says(&format!("Idle {}", hours(&said["total"]["idle_s"])));
    for row in said["days"].as_array().expect("days") {
        // On one of them the coordinator was off for a while.
        let of = |name: &str| match &row["rented_s"][name] {
            Value::Null if row["recorded_s"] == 61_200 => "0.0 h recorded".to_owned(),
            Value::Null => "0.0 h".to_owned(),
            seconds => hours(seconds),
        };
        let all = ["cdaq", "watched-1", "watched-2", "watched-3", "second"].map(of);
        let so_far = if row["day"] == "2026-01-20" {
            ", so far"
        } else {
            ""
        };
        let day = row["day"].as_str().expect("a day");
        table.says(&format!("{day}{so_far} {}", all.join(" ")));
    }
    for total in said["earned"].as_array().expect("totals") {
        let amount = total["amount"].as_str().expect("an amount");
        view(&page, "days", "earned", "14").says(amount);
    }
    // One day alone is asked for alone.
    let one = scene.json(&["--from", "2026-01-12", "--to", "2026-01-12"]);
    let rented = one["total"]["rented_s"].as_object().expect("rows");
    let rented: u64 = rented.values().filter_map(Value::as_u64).sum();
    let shown = page.get("/usage?view=calendar&measure=hours&period=14&day=2026-01-12");
    let rented = hours(&json!(rented));
    let of = format!("{} of 48.0 GPU-hours rented", rented.trim_end_matches(" h"));
    shown.says("Monday 12 January 2026").says(&of);
}

/// The table for a spreadsheet is the command's, byte for byte.
#[test]
fn the_download_is_the_table_of_the_command() {
    let scene = fixed_scene();
    let page = page_of(&scene);
    let period = ["--from", "2026-01-14", "--to", "2026-01-20", "--csv"];
    for (view, more, file) in [
        ("marketplaces", &[][..], "marketplaces"),
        ("days", &["--by-day"], "days"),
        ("timeline", &["--rentals"], "rentals"),
        ("payouts", &[], "marketplaces"),
    ] {
        let path = format!("/usage.csv?view={view}&measure=hours&period=7");
        let shown = page.get(&path);
        let args = [&["usage"], &period[..], more].concat();
        assert_eq!(shown.body, scene.run(&args).out, "{view}");
        assert_eq!(
            shown.header("content-type"),
            Some("text/csv; charset=utf-8")
        );
        let name = format!("attachment; filename=\"hostmux-{file}-2026-01-14-2026-01-20.csv\"");
        assert_eq!(shown.header("content-disposition"), Some(&*name));
        assert!(
            page.get(&format!("/usage?view={view}&period=7"))
                .body
                .contains(&path.replace('&', "&amp;"))
        );
    }
}

/// An estimate says that it is one, wherever it stands, and is hatched wherever it is drawn.
#[test]
fn an_estimate_is_never_shown_as_a_figure() {
    let scene = fixed_scene();
    let page = page_of(&scene);
    for period in ["7", "14", "all"] {
        for name in VIEWS {
            for measure in MEASURES {
                let reply = view(&page, name, measure, period);
                let titles = reply.body.split("<title>").skip(1);
                let titles = titles.map(|it| it.split("</title>").next().expect("its end"));
                let text = titles.collect::<Vec<_>>().join("\n") + "\n" + &reply.whole_text();
                // Gamma's are estimates, so it is followed by no plain figure in dollars.
                for (at, _) in text.match_indices(" USD") {
                    let before = &text[..at];
                    let number = before
                        .rfind([' ', '\n', '>'])
                        .map_or(before, |it| &before[it + 1..]);
                    let lead = &before[..before.len() - number.len()];
                    // What it owes is its own figure.
                    if lead.trim_end().ends_with("Gamma") && name != "payouts" {
                        panic!("{name} {measure} {period}: Gamma {number} USD");
                    }
                }
                // Its hue is that of whoever has none, and in money only the pattern is used.
                let is_chart = measure == "earned" && ["days", "trend"].contains(&name);
                if is_chart {
                    assert!(reply.body.contains("url(#hatch-none)"), "{name} {period}");
                    if name == "days" {
                        reply.says("Gamma, estimated");
                    }
                    for column in reply.body.split("class=\"column hue-none\"").skip(1) {
                        let tag = column.split('>').next().expect("its end");
                        assert!(tag.contains("fill=\"url(#hatch-none)\""), "{tag}");
                    }
                }
            }
        }
    }
    // The total that has one in it says how much.
    view(&page, "days", "earned", "14").says("57.60 reported, 26.40 estimated");
    let trend = view(&page, "trend", "earned", "14");
    assert!(trend.body.contains("line about hue-none"));
}

/// A token is beside the dollars and in no sum of them.
#[test]
fn a_token_is_not_added_to_dollars() {
    let scene = fixed_scene();
    let page = page_of(&scene);
    let shown = view(&page, "days", "earned", "14");
    shown.says("about 84.00 USD").says("Beside it 168.00 TOK");
    shown.says("Delta pays in TOK: 168.00 TOK. That is left out of the charts");
    let trend = view(&page, "trend", "earned", "14");
    let shown = trend.whole_text();
    assert!(
        !shown.contains("Delta 66") && !shown.contains("Delta is"),
        "{shown}"
    );
    let said = scene.json(&["--from", "2026-01-07", "--to", "2026-01-20"]);
    let it = figures_of(&said);
    let split = it.split(Measure::Earned);
    let names = split.iter().map(|part| it.who[part.0].name.as_str());
    assert_eq!(names.collect::<Vec<_>>(), ["watched-1", "watched-2"]);
    // Nor does the sentence claim what is not known.
    assert_eq!(
        trend.headline(),
        "As far as is known, you earned the most dollars on Beta in the last 14 days, by an estimate"
    );
}

#[test]
fn payouts_go_as_far_as_each_marketplace_says() {
    let scene = fixed_scene();
    let page = page_of(&scene);
    let shown = view(&page, "payouts", "hours", "14");
    shown.says("Owed to you now 69.75 USD");
    shown.says("Can be asked for now No figure");
    shown.says("20.00 USD: paid; 12.50 USD: pending");
    shown.says("Beta 61.25 USD It gives no list");
    shown.says("Delta It does not say None in this period It pays on Mondays");
    shown.says("2026-01-12 Gamma 20.00 USD paid");
    let week = view(&page, "payouts", "hours", "7");
    assert!(
        !week.whole_text().contains("2026-01-12"),
        "not of this week"
    );
}

/// Whoever has not turned earnings on sees the hours, and the way to turn them on.
#[test]
fn without_earnings_there_are_hours_and_the_way_to_them() {
    let scene = Scene::new(2);
    scene.world.markets[0].rent(&scene.world.gpu(0), hostmux::names::Class::OnDemand);
    scene.go(7200);
    let page = page_of(&scene);
    let shown = view(&page, "marketplaces", "hours", "14");
    shown.says("2.0 h").says("Turn on earnings of Beta");
    let earned = view(&page, "days", "earned", "14");
    earned.says("There is no figure in dollars for this period");
    earned.says("Turn on earnings of Beta");
    assert!(earned.body.contains("value=\"earnings-on\""));
    // Without root there is no such button, and no way around it.
    let page = page_with(&scene, false, limits());
    for name in VIEWS {
        for measure in MEASURES {
            let shown = view(&page, name, measure, "14");
            assert!(!shown.body.contains("earnings-on"), "{name}");
            assert!(!shown.body.contains("usage-clear"), "{name}");
        }
    }
    assert_ne!(page.form("/do", &[("what", "usage-clear")]).status, 303);
}

/// The page clears the record with the command's own question.
#[test]
fn the_record_goes_from_the_page_after_a_yes_and_only_then() {
    let scene = fixed::scene();
    let page = page_of(&scene);
    view(&page, "marketplaces", "hours", "14").says("Clear the record");
    let before = scene.record();
    let begin = || {
        let asks = page.goes_on("/do", &[("what", "usage-clear")], "/doing");
        until(&page, asks, |reply| reply.value("question").is_some())
    };
    let asks = begin();
    asks.says("goes back to 2026-01-01T00:00:00Z");
    assert_eq!(page.form("/answer", &[("answer", "yes")]).status, 422);
    let question = asks.value("question").expect("the question's number");
    let left = page.goes_on("/leave", &[("question", &question)], "/doing");
    until(&page, left, |reply| reply.headline().contains("left"));
    assert_eq!(scene.record(), before);
    let asks = begin();
    let end = answer(&page, &asks, "yes");
    assert!(
        end.headline().contains("ended well"),
        "{}",
        end.whole_text()
    );
    let files = fs::read_dir(scene.directory.path().join("usage"));
    assert_eq!(files.expect("the directory").count(), 0);
    // What the page knew is gone as well.
    view(&page, "marketplaces", "hours", "14").says("Nothing was recorded");
}

fn until(page: &Page, first: Reply, is_there: impl Fn(&Reply) -> bool) -> Reply {
    let begin = Instant::now();
    let mut reply = first;
    while !is_there(&reply) {
        assert!(
            begin.elapsed() < Duration::from_secs(20),
            "{}",
            reply.whole_text()
        );
        thread::sleep(Duration::from_millis(20));
        reply = page.get("/doing");
    }
    reply
}

fn answer(page: &Page, asked: &Reply, answer: &str) -> Reply {
    let question = asked.value("question").expect("the question's number");
    let fields = [("question", question.as_str()), ("answer", answer)];
    let next = page.goes_on("/answer", &fields, "/doing");
    until(page, next, |reply| {
        reply.headline().contains("ended") || reply.headline().contains("needs you")
    })
}

#[test]
fn nobody_sees_it_without_the_session() {
    let scene = fixed_scene();
    let page = page_of(&scene);
    for path in ["/usage", "/usage?view=days", "/usage.csv"] {
        let refused = page.ask("GET", path, &[("Cookie", "")], "");
        assert_ne!(refused.status, 200, "{path}");
        for figure in ["Beta", "57.60", "watched-1"] {
            assert!(!refused.body.contains(figure), "{path}");
        }
        let other = page.ask("GET", path, &[("Host", "other.example")], "");
        assert_ne!(other.status, 200, "{path}");
    }
}

/// Each view is an address. htmx gets the part of it that changes, and puts the whole address in
/// the browser's bar.
#[test]
fn each_view_is_an_address_and_a_part() {
    let scene = fixed_scene();
    let page = page_of(&scene);
    let path = "/usage?view=trend&measure=earned&period=7";
    let whole = page.get(path);
    let from = format!("http://{}/usage", page.address);
    let headers = [("HX-Request-Type", "partial"), ("HX-Current-URL", &*from)];
    let part = page.ask("GET", path, &headers, "");
    assert!(whole.body.contains("<head>") && !part.body.contains("<head>"));
    assert_eq!(part.header("hx-push-url"), Some(path));
    assert_eq!(part.headline(), whole.headline());
    for reply in [&whole, &part] {
        assert!(
            reply
                .header("vary")
                .is_some_and(|it| it.contains("HX-Request-Type")),
            "{}",
            reply.head
        );
    }
    // It is there already.
    let from = format!("http://{}{path}", page.address);
    let headers = [("HX-Request-Type", "partial"), ("HX-Current-URL", &*from)];
    let again = page.ask("GET", path, &headers, "");
    assert_ne!(again.header("hx-push-url"), Some(path));
    // What makes no sense is as if it were not there, and is never shown.
    let odd = "/usage?view=%3Cb%3E&measure=x&period=9999&day=x&month=%22";
    assert!(!page.get(odd).body.contains("<b>"));
    page.get(odd).says("GPU-hours by marketplace");
    for path in [
        "/usage?view=calendar&day=1999-01-01",
        "/usage?view=calendar&month=2031-01",
        "/usage?&&==%",
    ] {
        assert_eq!(page.get(path).status, 200, "{path}");
    }
    // A day only means something in the calendar.
    assert!(
        !page
            .get("/usage?view=days&day=2026-01-10")
            .body
            .contains("day=2026")
    );
}

/// The page asks for nothing that is not its own, and builds nothing of another's words.
#[test]
fn no_word_of_a_marketplace_becomes_markup() {
    const BAD: &str = "<img src=x onerror=alert(1)>\"'&";
    let mut said = idle("2026-01-01", "2026-01-03", 1);
    said["earnings"] = json!([{
        "marketplace": "watched-1", "read_at": time(after(1)), "trouble": null, "unit": BAD,
        "amount": "1.00", "estimated": "0.00", "per_rented_hour": null, "hour_is_of_days": 0,
        "net_of": BAD, "days": {}, "balance": "1.00",
        "payouts": [{ "day": "2026-01-02", "amount": "1.00", "state": BAD }],
    }]);
    said["earned"] = json!([{ "unit": BAD, "amount": "1.00", "estimated": "0.00" }]);
    said["record_error"] = json!(BAD);
    let (_host, page) = page_that_says(said);
    let mut seen = 0;
    for name in VIEWS {
        for measure in MEASURES {
            let shown = view(&page, name, measure, "14");
            assert!(!shown.body.contains("<img src=x"), "{name}");
            seen += shown.body.matches("&lt;img src=x").count();
        }
    }
    assert!(seen > 12, "it is there as text: {seen}");
}

/// However many pages are open, the coordinator is asked once for a period.
#[test]
fn many_pages_ask_once() {
    let scene = fixed::scene();
    let count = Arc::new(AtomicUsize::new(0));
    let (counted, coordinator) = (count.clone(), scene.coordinator.clone());
    let answer = scene.json(&["--from", "2026-01-07", "--to", "2026-01-20"]);
    let report = serde_json::to_value(coordinator.report()).expect("JSON");
    scene.host.set_coordinator(Some(Arc::new(move |_, path, _| {
        if path == "/v1/report" {
            return Ok((200, report.clone()));
        }
        counted.fetch_add(1, Ordering::SeqCst);
        thread::sleep(Duration::from_millis(100));
        Ok((200, answer.clone()))
    })));
    let long = Limits {
        look: Duration::from_secs(60),
        ..limits()
    };
    let page = page_with(&scene, true, long);
    thread::scope(|scope| {
        let all: Vec<_> = (0..6)
            .map(|at| {
                scope.spawn({
                    let page = &page;
                    move || view(page, VIEWS[at % 4], MEASURES[at % 2], "14")
                })
            })
            .collect();
        for one in all {
            one.join().expect("it was answered");
        }
    });
    assert_eq!(count.load(Ordering::SeqCst), 1);
}

#[test]
fn a_coordinator_that_says_nothing_is_told_as_that() {
    let scene = Scene::new(1);
    scene.host.set_coordinator(None);
    let page = page_of(&scene);
    let shown = page.get("/usage");
    assert_eq!(shown.status, 200);
    assert_eq!(shown.headline(), "The usage cannot be shown");
    let table = page.get("/usage.csv");
    assert_eq!(table.status, 503, "no page is kept as a table");
}

/// Nothing at all, and one single day, are pages like the others.
#[test]
fn a_page_with_little_on_it_is_whole() {
    let mut nothing = idle("2026-01-01", "2026-01-14", 1);
    nothing["since"] = Value::Null;
    nothing["until"] = Value::Null;
    nothing["gpus"] = json!([]);
    nothing["days"] = json!([]);
    nothing["marketplaces"] = json!([]);
    nothing["total"] =
        json!({ "recorded_s": 0, "rented_s": {}, "kept_s": 0, "tested_s": 0, "idle_s": 0 });
    let one = idle("2026-01-01", "2026-01-01", 1);
    for (answer, says) in [(nothing, "Nothing was recorded"), (one, "24.0 h idle")] {
        let (_host, page) = page_that_says(answer);
        for name in VIEWS {
            for measure in MEASURES {
                let shown = view(&page, name, measure, "all");
                shown.says(says);
                for never in ["NaN", "inf%", "\"-0", "inf\""] {
                    assert!(!shown.body.contains(never), "{name} {measure}: {never}");
                }
            }
        }
    }
}

/// What was not recorded is never drawn as idle, also before the record began.
#[test]
fn a_gap_is_drawn_as_a_gap() {
    let mut said = idle("2026-01-01", "2026-01-04", 2);
    // The record begins on the second day at noon, and the third has six hours missing. The
    // second GPU was put in on the fourth.
    said["since"] = time(after(1) + 43_200);
    said["days"].as_array_mut().expect("days").remove(0);
    said["days"][0]["recorded_s"] = json!(43_200);
    said["days"][0]["idle_s"] = json!(86_400);
    said["days"][1]["recorded_s"] = json!(64_800);
    said["days"][1]["idle_s"] = json!(129_600);
    said["not_recorded"] = json!([{ "from": time(after(2)), "until": time(after(2) + 21_600) }]);
    said["gpus"][0]["there"] = json!([
        { "from": said["since"], "until": time(after(2)) },
        { "from": time(after(2) + 21_600), "until": said["until"] },
    ]);
    said["gpus"][1]["there"] = json!([{ "from": time(after(3)), "until": said["until"] }]);
    let it = figures_of(&said);
    let [first, second, third, fourth] = &it.days[..] else {
        panic!("four days");
    };
    assert_eq!(first.record.known(), BEFORE);
    assert_eq!(
        second.record.known(),
        Known::AllBut {
            missing_s: 43_200,
            before_s: 43_200
        }
    );
    assert_eq!((second.idle_s, second.record.missing_s), (86_400, 43_200));
    assert_eq!(
        (third.record.missing_s, third.missing_gpu_s),
        (21_600, 43_200)
    );
    assert_eq!(fourth.record.missing_s, 0);
    let strips = it.strips();
    assert_eq!(strips.len(), 2);
    let gap = strips[0].blocks.iter().find(|it| it.on == On::NotRecorded);
    let gap = gap.expect("the gap").at;
    assert!(
        (gap.0 - 0.5).abs() < 1e-9 && (gap.1 - 0.5625).abs() < 1e-9,
        "{gap:?}"
    );
    let idle = strips[0].blocks[0].at;
    assert!(
        (idle.0 - 0.375).abs() < 1e-9,
        "nothing before the record: {idle:?}"
    );
    let late = strips[1].blocks.iter().find(|it| it.on == On::Idle);
    assert_eq!(
        late.map(|it| it.at),
        Some((0.75, 1.0)),
        "nothing before the GPU"
    );
    assert_eq!(first.record.known(), BEFORE);
    // The disk was full on the last day.
    said["until"] = time(after(3));
    said["days"].as_array_mut().expect("days").pop();
    let it = figures_of(&said);
    let last = it.days.last().expect("a day");
    assert_eq!(last.record.known(), Known::Nothing("Not recorded"));
    assert_eq!(last.missing_gpu_s, 2 * 86_399);
}

/// Many days are weeks, and a week has all of its days.
#[test]
fn many_days_are_weeks() {
    let it = figures_of(&idle("2026-07-01", "2026-09-30", 2));
    let (columns, is_weeks) = it.columns();
    assert!(is_weeks);
    // From a Wednesday, so the first and the last are shorter.
    let days = |at: usize| columns[at].last.number() - columns[at].first.number() + 1;
    assert_eq!((columns.len(), days(0), days(1), days(13)), (14, 5, 7, 3));
    let idle: u64 = columns.iter().map(|it| it.idle_s).sum();
    assert_eq!(idle, it.answer.total.idle_s);
    let (days, is_weeks) = figures_of(&idle_of_two_months()).columns();
    assert!(!is_weeks && days.len() == 61);
}

fn idle_of_two_months() -> Value {
    idle("2026-03-01", "2026-04-30", 1)
}

/// 400 days of eight GPUs with the most rentals that there can be in an answer.
#[test]
fn everything_since_setup_is_there_at_once() {
    let mut said = idle("2026-01-01", "2027-02-04", 8);
    let gpus = said["gpus"].clone();
    let start = day("2026-01-01").number() * 86_400;
    let rentals = (0..5000_u64).map(|at| {
        // Each ten minutes, and on each GPU two of them within two hours.
        let since = start + at / 16 * 110_400 + at % 16 * 700;
        json!({
            "id": format!("cdaq-{at}"), "marketplace": "cdaq",
            "gpus": [gpus[usize::try_from(at % 8).expect("small")]["gpu"]], "class": "on_demand",
            "kind": "renter", "since": time(since), "ended": time(since + 600),
        })
    });
    said["rentals"] = rentals.collect();
    said["rentals_left_out"] = json!(7);
    said["marketplaces"] = json!([{
        "marketplace": "cdaq", "rented_s": 3_000_000, "share": 0.01, "rentals": 5007,
        "median_s": 600, "longest_s": 600,
    }]);
    said["total"]["rented_s"] = json!({ "cdaq": 3_000_000 });
    let it = figures_of(&said);
    // One block for each that can be told from the next, and nobody is lost.
    for strip in it.strips() {
        let drawn = strip
            .blocks
            .iter()
            .filter(|it| matches!(it.on, On::Renter(_)));
        let (blocks, all) = drawn.fold((0, 0), |sum, it| {
            (
                sum.0 + 1,
                sum.1 + 1 + it.more.iter().map(|it| it.1).sum::<usize>(),
            )
        });
        assert_eq!(all, 625);
        assert!(blocks <= 320, "{blocks}");
    }
    let (_host, page) = page_that_says(said);
    for name in VIEWS {
        let begin = Instant::now();
        let shown = view(&page, name, "hours", "all");
        let took = begin.elapsed();
        assert!(took < Duration::from_secs(1), "{name}: {took:?}");
        assert!(shown.body.len() < 2_500_000, "{name}: {}", shown.body.len());
    }
    view(&page, "timeline", "hours", "all").says("7 earlier rentals are not drawn");
}

/// The sentence is the answer, also if there is no first one.
#[test]
fn the_headline_never_claims_too_much() {
    let mut said = idle("2026-01-01", "2026-01-07", 1);
    let headline = |said: &Value, measure| figures_of(said).headline(Period::Week, measure);
    let none = headline(&said, Measure::Hours);
    assert!(!none.contains("most"), "{none}");
    let row = |name: &str, seconds: u64| {
        json!({
            "marketplace": name, "rented_s": seconds, "share": 0.1, "rentals": 1,
            "median_s": null, "longest_s": null,
        })
    };
    said["marketplaces"] = json!([row("cdaq", 7200), row("watched-1", 7200)]);
    said["total"]["rented_s"] = json!({ "cdaq": 7200, "watched-1": 7200 });
    let same = headline(&said, Measure::Hours);
    assert!(!same.contains("sent the most"), "{same}");
    assert_eq!(figures_of(&said).lead(Measure::Hours), None);
    let earned = headline(&said, Measure::Earned);
    assert!(!earned.contains("You earned the most"), "{earned}");
}

/// Whoever left on the next day is not still there.
#[test]
fn a_past_day_does_not_say_that_a_renter_is_there() {
    let scene = fixed_scene();
    let page = page_of(&scene);
    for number in 7..20 {
        let day = page.get(&format!(
            "/usage?view=calendar&period=14&day=2026-01-{number:02}"
        ));
        assert!(!day.body.contains("still there"), "{number}");
    }
    let one = page.get("/usage?view=calendar&period=14&day=2026-01-10");
    one.says("after this day");
    page.get("/usage?view=calendar&period=14")
        .says("still there");
}

/// A colour is the marketplace's own, whoever else is there.
#[test]
fn a_marketplace_keeps_its_place() {
    let mut said = idle("2026-01-01", "2026-01-02", 1);
    let alone = figures_of(&said);
    let row = said["marketplaces"][0].clone();
    let mut other = row.clone();
    other["marketplace"] = json!("cdaq");
    said["marketplaces"] = json!([other, row]);
    let both = figures_of(&said);
    let place = |it: &Figures| {
        let all: BTreeMap<_, _> = it
            .who
            .iter()
            .map(|it| (it.name.clone(), it.place))
            .collect();
        all["watched-1"]
    };
    assert_eq!((place(&alone), place(&both)), (Some(1), Some(1)));
}

/// A marketplace that gives no figure for a day has none there, and not nothing.
#[test]
fn a_day_without_a_figure_is_not_zero() {
    let reader = Says {
        marketplace: name("watched-1"),
        source: Source::Reported,
        unit: "USD",
        a_day: "0",
        balance: None,
        payouts: None,
    };
    let scene = Scene::with_markets(1, &[Scope::Gpu], vec![Arc::new(reader)]);
    scene.go(3600);
    scene.usage.look_at_earnings();
    let page = page_of(&scene);
    let shown = view(&page, "calendar", "earned", "14");
    shown.says("1, today 0.00");
    shown.says("2025-12-31 - - - - - before the record began - ");
    assert_eq!(
        shown.headline(),
        "You earned nothing in dollars in the last 14 days"
    );
    let days = view(&page, "days", "earned", "14").body;
    assert!(days.contains("31 December 2025\nNo figure"), "{days}");
}

/// What a marketplace did in the period, for an answer that a test makes up.
fn did(name: &str, seconds: u64) -> Value {
    json!({
        "marketplace": name, "rented_s": seconds, "share": 0.1, "rentals": 1,
        "median_s": 3600, "longest_s": 3600,
    })
}

/// An answer about a week with one GPU, in which these had it for so long on the first day.
fn week_of(rows: &[(&str, u64)]) -> Value {
    let mut said = idle("2026-01-01", "2026-01-07", 1);
    let rented: serde_json::Map<String, Value> = rows
        .iter()
        .map(|(name, seconds)| ((*name).to_owned(), json!(seconds)))
        .collect();
    let all: u64 = rows.iter().map(|it| it.1).sum();
    said["marketplaces"] = rows.iter().map(|it| did(it.0, it.1)).collect();
    said["days"][0]["idle_s"] = json!(86_400 - all);
    said["days"][0]["rented_s"] = json!(rented);
    said["total"]["idle_s"] = json!(7 * 86_400 - all);
    said["total"]["rented_s"] = json!(rented);
    said
}

/// What a marketplace says that it paid on each day, in dollars.
fn paid(name: &str, source: &str, days: &[(&str, &str)]) -> Value {
    let all: Amount = days.iter().map(|it| amount(it.1)).sum();
    let day = |(day, amount): &(&str, &str)| {
        let earned = json!({
            "amount": amount, "source": source, "gpu": null, "storage": null, "bandwidth": null,
        });
        ((*day).to_owned(), earned)
    };
    json!({
        "marketplace": name, "read_at": time(after(1)), "trouble": null, "unit": "USD",
        "amount": all,
        "estimated": if source == "estimated" { all } else { Amount::default() },
        "per_rented_hour": null, "hour_is_of_days": 0, "net_of": null,
        "days": days.iter().map(day).collect::<serde_json::Map<_, _>>(),
        "balance": null, "payouts": null,
    })
}

/// The same answer with these earnings and their sum.
fn with_earnings(mut said: Value, all: &[Value]) -> Value {
    let sum = |what: &str| -> Amount {
        let all = all.iter().map(|it| it[what].as_str().expect("an amount"));
        all.map(amount).sum()
    };
    said["earned"] =
        json!([{ "unit": "USD", "amount": sum("amount"), "estimated": sum("estimated") }]);
    said["earnings"] = json!(all);
    said
}

/// The hints of the marks in a page.
fn hints(reply: &Reply) -> Vec<&str> {
    let all = reply.body.split("<title>").skip(1);
    all.map(|it| it.split("</title>").next().expect("its end"))
        .collect()
}

/// The value of an attribute in each tag that begins like this.
fn each<'a>(body: &'a str, begins: &str, name: &str) -> Vec<&'a str> {
    let tags = body.split(begins).skip(1);
    let tags = tags.map(|it| it.split('>').next().expect("its end"));
    let name = format!(" {name}=\"");
    tags.filter_map(|tag| tag.split_once(&*name)?.1.split('"').next())
        .collect()
}

fn numbers(all: &[&str]) -> Vec<f64> {
    let all = all.iter().map(|it| it.parse().expect("a number"));
    all.collect()
}

/// Nothing earned is not nobody there, and what is not known is not nothing.
#[test]
fn nothing_earned_is_told_as_that() {
    let rented = [("cdaq", 36_000), ("watched-1", 36_000)];
    let zero = paid(
        "watched-1",
        "reported",
        &[("2026-01-01", "0"), ("2026-01-02", "0")],
    );
    let said = with_earnings(week_of(&rented), &[zero]);
    let (_host, page) = page_that_says(said.clone());
    let trend = view(&page, "trend", "earned", "7");
    let text = trend.whole_text();
    assert!(!text.contains("Nobody rented") && !text.contains("No rental"));
    trend.says("No marketplace's sum is above zero");
    trend.says("Alpha is not here: this build of hostmux reads no earnings there");
    // Its line is there all the same, at zero.
    trend.says("2026-01-07 0.00 USD, no figure for this day");
    assert_eq!(
        trend.headline(),
        "As far as is known, you earned nothing in dollars in the last 7 days"
    );
    // With nobody else and a figure for each day with a renter, it is known.
    let zero = said["earnings"][0].clone();
    let alone = with_earnings(week_of(&rented[1..]), &[zero]);
    let headline = |said: &Value| figures_of(said).headline(Period::Week, Measure::Earned);
    assert_eq!(
        headline(&alone),
        "You earned nothing in dollars in the last 7 days"
    );
    // A day with a renter and without a figure could be any amount.
    let later = paid("watched-1", "reported", &[("2026-01-02", "3")]);
    assert_eq!(
        headline(&with_earnings(week_of(&rented[1..]), &[later])),
        "As far as is known, you earned 3.00 USD on Beta in the last 7 days"
    );
    // Without a rental the hours say that, of what was recorded.
    let hours = view(
        &page_that_says(idle("2026-01-01", "2026-01-07", 1)).1,
        "trend",
        "hours",
        "7",
    );
    hours.says("No rental was recorded in this period");
}

#[test]
fn a_sum_below_zero_is_told_as_that() {
    let rented = [("watched-1", 36_000), ("watched-2", 36_000)];
    let headline = |beta: &str, gamma: &str| {
        let beta = paid("watched-1", "reported", &[("2026-01-01", beta)]);
        let gamma = paid("watched-2", "estimated", &[("2026-01-01", gamma)]);
        let said = with_earnings(week_of(&rented), &[beta, gamma]);
        figures_of(&said).headline(Period::Week, Measure::Earned)
    };
    assert_eq!(
        headline("-10", "0"),
        "You earned less than nothing in dollars in the last 7 days: -10.00 USD"
    );
    assert_eq!(
        headline("4", "-10"),
        "You earned less than nothing in dollars in the last 7 days: -6.00 USD, by an estimate"
    );
    assert_eq!(
        headline("10", "-4"),
        "You earned the most on Beta in the last 7 days, by an estimate"
    );
    assert_eq!(
        headline("10", "0"),
        "You earned 10.00 USD on Beta in the last 7 days"
    );
    // Nor is one of them a part of the whole.
    let beta = paid("watched-1", "reported", &[("2026-01-01", "10")]);
    let gamma = paid("watched-2", "reported", &[("2026-01-01", "-4")]);
    let said = with_earnings(week_of(&rented), &[beta, gamma]);
    let (_host, page) = page_that_says(said);
    let trend = view(&page, "trend", "earned", "7");
    trend.says("Beta 100.0%, 10.00 USD");
    trend.says("Gamma is below zero with -4.00 USD, so it has no part here");
    trend.says("Beta is 14.00 USD ahead of Gamma.");
    let rows = view(&page, "marketplaces", "earned", "7");
    rows.says("Gamma is below zero with -4.00 USD, so it has no part here");
}

/// A day on which more was taken back than earned is drawn below zero, inside of every chart.
#[test]
fn an_amount_below_zero_is_drawn_below_zero() {
    let days = [
        ("2026-01-01", "10"),
        ("2026-01-02", "-8"),
        ("2026-01-03", "-6"),
        ("2026-01-04", "5"),
    ];
    let said = with_earnings(
        week_of(&[("watched-1", 36_000)]),
        &[paid("watched-1", "reported", &days)],
    );
    let (_host, page) = page_that_says(said.clone());
    let trend = view(&page, "trend", "earned", "7");
    // From 10 at the top over 2 and -4 to 1. The chart has 20 above it and is 220 high.
    let line = each(&trend.body, "<path class=\"line hue-1\"", "d")[0];
    let points: Vec<f64> = line
        .split(['M', 'L'])
        .skip(1)
        .map(|it| it.split_once(' ').expect("two").1.parse().expect("y"))
        .collect();
    let zero = numbers(&each(&trend.body, "<line class=\"zero\"", "y1"))[0];
    assert_eq!(points.len(), 7);
    assert!(
        points.iter().all(|y| (20.0..=240.0).contains(y)),
        "{points:?}"
    );
    let size = |y: f64| (zero - y) / (zero - points[0]) * 10.0;
    for (y, amount) in points.iter().zip([10.0, 2.0, -4.0, 1.0, 1.0, 1.0, 1.0]) {
        assert!((size(*y) - amount).abs() < 0.05, "{y}: {amount}");
    }
    // The columns begin at zero and go up or down, on one scale.
    for (name, begins) in [
        ("days", "<rect class=\"column hue-1\""),
        ("marketplaces", "<rect class=\"column hue-1\""),
    ] {
        let shown = view(&page, name, "earned", "7");
        shown.says("An amount below zero is drawn under the line of zero");
        let zero = numbers(&each(&shown.body, "<line class=\"zero\"", "y1"))[0];
        let tops = numbers(&each(&shown.body, begins, "y"));
        let long = numbers(&each(&shown.body, begins, "height"));
        // The first piece of each of the four days. The second makes its corners square.
        let days: Vec<(f64, f64)> = tops.into_iter().zip(long).step_by(2).collect();
        assert_eq!(days.len(), 4, "{name}: {days:?}");
        let one = days[0].1 / 10.0;
        for ((top, long), amount) in days.iter().zip([10.0, -8.0, -6.0, 5.0_f64]) {
            assert!((long / one - amount.abs()).abs() < 0.1, "{name}: {amount}");
            let begins = if amount > 0.0 { top + long } else { *top };
            assert!((begins - zero).abs() < 0.7, "{name}: {amount} at {begins}");
        }
        assert!(hints(&shown).iter().any(|it| it.contains("-8.00 USD")));
    }
    // In the calendar it goes to the left of the line, and the number says it.
    let month = view(&page, "calendar", "earned", "7");
    month.says("-8.00").says("to the left of the line");
    let cell = month.body.split("id=\"day-2026-01-02\"").nth(1);
    let cell = cell.and_then(|it| it.split("</a>").next()).expect("a day");
    assert_eq!(each(cell, "<rect class=\"cut hue-1\"", "x"), ["0.000%"]);
    assert_eq!(
        each(cell, "<rect class=\"cut hue-1\"", "width"),
        ["44.444%"]
    );
    assert_eq!(each(cell, "<line class=\"zero\"", "x1"), ["44.444%"]);
    // The best day is one above zero, or none.
    let facts = figures_of(&said).in_short(Measure::Earned);
    assert!(facts.contains(&("Best day", "1 Jan, 10.00 USD".to_owned())));
    let all = paid("watched-1", "reported", &days[1..3]);
    let said = with_earnings(week_of(&[("watched-1", 36_000)]), &[all]);
    let facts = figures_of(&said).in_short(Measure::Earned);
    assert!(!facts.iter().any(|it| it.0 == "Best day"), "{facts:?}");
}

/// The third and the fourth day have nothing recorded, and the fifth begins at six.
fn with_a_gap() -> Value {
    let mut said = week_of(&[("watched-1", 36_000)]);
    let days = said["days"].as_array_mut().expect("days");
    days.drain(2..4);
    days[2]["recorded_s"] = json!(64_800);
    days[2]["idle_s"] = json!(64_800);
    said["not_recorded"] = json!([{ "from": time(after(2)), "until": time(after(4) + 21_600) }]);
    said["total"]["recorded_s"] = json!(4 * 86_400 + 64_800);
    said
}

/// Time that was not recorded is no hour of nobody, in no chart, hint or table.
#[test]
fn what_was_not_recorded_never_reads_as_nothing() {
    let (_host, page) = page_that_says(with_a_gap());
    for name in ["marketplaces", "trend"] {
        let shown = view(&page, name, "hours", "7");
        shown.says("Not recorded. The higher the hatching, the more of the time");
        let long = numbers(&each(&shown.body, "<rect class=\"unknown gap\"", "height"));
        let whole = if name == "trend" { 220.0 } else { 44.0 };
        let one = [whole, whole, whole / 4.0];
        // Beta and what was idle have a chart each.
        let all = if name == "trend" { 1 } else { 2 };
        assert_eq!(long, one.repeat(all), "{name}");
        for day in ["Saturday 3 January", "Sunday 4 January"] {
            let its = hints(&shown);
            let its: Vec<_> = its.iter().filter(|it| it.contains(day)).collect();
            assert_eq!(its.len(), all, "{name} {day}");
            for says in its {
                assert!(says.ends_with("\nNot recorded"), "{says}");
                assert!(!says.contains(" 0.0 h"), "{says}");
            }
        }
    }
    let table = view(&page, "days", "hours", "7");
    table.says("2026-01-03 - - - 1 d 0 h");
    let table = view(&page, "trend", "hours", "7");
    table.says("2026-01-03 10.0 h 1 d 0 h 2026-01-04 10.0 h 1 d 0 h 2026-01-05 10.0 h 6 h 0 min");
}

/// Before the record began a line has not begun, and a strip is not empty.
#[test]
fn before_the_record_there_is_no_line_at_zero() {
    let mut said = week_of(&[("watched-1", 36_000)]);
    let days = said["days"].as_array_mut().expect("days");
    let first = days[0].clone();
    days.drain(..2);
    days[0]["rented_s"] = first["rented_s"].clone();
    days[0]["idle_s"] = first["idle_s"].clone();
    said["since"] = time(after(2));
    said["gpus"][0]["there"] = json!([{ "from": time(after(2)), "until": time(after(7)) }]);
    let it = figures_of(&said);
    let line = &it.running(&it.days, Measure::Hours)[0].points;
    let known: Vec<bool> = line.iter().map(Option::is_some).collect();
    assert_eq!(known, [false, false, true, true, true, true, true]);
    let blocks = &it.strips()[0].blocks;
    let gap = blocks.iter().find(|it| it.on == On::NotRecorded);
    assert_eq!(gap.map(|it| it.at), Some((0.0, 2.0 / 7.0)));
    let (_host, page) = page_that_says(said.clone());
    let trend = view(&page, "trend", "hours", "7");
    trend.says("2026-01-02 - before the record began 2026-01-03 10.0 h -");
    assert!(
        hints(&trend).contains(&"Up to Friday 2 January 2026\nBefore the record began"),
        "{:?}",
        hints(&trend)
    );
    // Nor is the time since the disk was full, which is at the end.
    said["until"] = time(after(5));
    said["days"].as_array_mut().expect("days").truncate(3);
    let it = figures_of(&said);
    let blocks = &it.strips()[0].blocks;
    let mut gaps = blocks.iter().filter(|it| it.on == On::NotRecorded);
    let last = gaps.next_back().expect("a gap").at;
    assert!(last.0 == 5.0 / 7.0 && last.1 > 0.999, "{last:?}");
    // In weeks the days before it count as well.
    let mut said = idle("2026-03-01", "2026-06-30", 1);
    said["since"] = time(day("2026-03-05").number() * 86_400);
    said["days"].as_array_mut().expect("days").drain(..4);
    let (weeks, _) = figures_of(&said).columns();
    assert_eq!(weeks[0].record.known(), BEFORE);
    assert_eq!(
        weeks[1].record.known(),
        Known::AllBut {
            missing_s: 3 * 86_400,
            before_s: 3 * 86_400
        }
    );
}

/// A day without a figure is said and hatched in the charts of earnings.
#[test]
fn a_missing_figure_never_reads_as_nothing() {
    let days = [("2026-01-02", "10"), ("2026-01-04", "5")];
    let said = with_earnings(
        week_of(&[("watched-1", 36_000)]),
        &[paid("watched-1", "reported", &days)],
    );
    let (_host, page) = page_that_says(said);
    for name in ["marketplaces", "days", "trend"] {
        let shown = view(&page, name, "earned", "7");
        shown.says("No figure");
        let count = shown.body.matches("<rect class=\"unknown gap\"").count();
        assert_eq!(count, 5, "{name}");
    }
    let trend = view(&page, "trend", "earned", "7");
    trend.says("2026-01-01 no figure yet 2026-01-02 10.00 USD 2026-01-03 10.00 USD, no figure");
    let month = view(&page, "calendar", "earned", "7");
    let cell = month.body.split("id=\"day-2026-01-03\"").nth(1);
    let cell = cell.and_then(|it| it.split("</a>").next()).expect("a day");
    assert!(cell.contains("no figure") && cell.contains("cut gap"));
    // A week with some of them says how many it lacks.
    let mut said = idle("2026-03-02", "2026-06-30", 1);
    said["marketplaces"] = json!([did("watched-1", 0)]);
    let days = [("2026-03-02", "10"), ("2026-03-04", "5")];
    let said = with_earnings(said, &[paid("watched-1", "reported", &days)]);
    let (_host, page) = page_that_says(said);
    view(&page, "days", "earned", "all").says("15.00 USD, 5 days have no figure");
}

/// What the page says of a period in short, in figures that anybody can work out.
#[test]
fn the_sentences_of_the_trend_are_right() {
    let mut said = week_of(&[("cdaq", 36_000), ("watched-1", 18_000)]);
    said["days"][3]["rented_s"] = json!({ "watched-1": 72_000 });
    said["days"][3]["idle_s"] = json!(14_400);
    said["marketplaces"][1]["rented_s"] = json!(90_000);
    said["total"]["rented_s"] = json!({ "cdaq": 36_000, "watched-1": 90_000 });
    let gamma = paid("watched-2", "estimated", &[("2026-01-01", "2")]);
    let beta = [("2026-01-01", "3"), ("2026-01-04", "7")];
    let said = with_earnings(said, &[paid("watched-1", "reported", &beta), gamma]);
    let mut said = said;
    said["marketplaces"]
        .as_array_mut()
        .expect("rows")
        .push(did("watched-2", 0));
    let it = figures_of(&said);
    assert_eq!(
        it.lead(Measure::Hours).as_deref(),
        Some("Beta is 15.0 h ahead of Alpha.")
    );
    assert_eq!(
        it.lead(Measure::Earned).as_deref(),
        Some("As far as is known, Beta is 8.00 USD ahead of Gamma, by an estimate.")
    );
    let facts = |measure| it.in_short(measure);
    // 35 hours in seven days.
    assert_eq!(
        facts(Measure::Hours)[..2],
        [
            ("Rented in 24 recorded hours", "5.0 h".to_owned()),
            ("Busiest day", "4 Jan, 20.0 h".to_owned()),
        ]
    );
    assert_eq!(
        facts(Measure::Earned)[..2],
        [
            (
                "Average of the days with a figure",
                "about 6.00 USD, of which 1.00 is estimated".to_owned()
            ),
            ("Best day", "4 Jan, 7.00 USD".to_owned()),
        ]
    );
    // What is an estimate stays one when it is added up.
    let first = it.days[0].earned_together().expect("a sum");
    assert_eq!(
        first.in_words(),
        "about 5.00 USD, of which 2.00 is estimated"
    );
}

/// Kept time is not a renter's, and a renter is drawn over it and never as a part of it.
#[test]
fn a_renter_is_drawn_over_what_was_kept() {
    let mut said = idle("2026-01-01", "2026-01-14", 1);
    let gpu = said["gpus"][0]["gpu"].clone();
    let rental = |id: &str, name: &str, kind: &str, from: u64, to: u64| {
        json!({
            "id": id, "marketplace": name, "gpus": [gpu], "class": "on_demand", "kind": kind,
            "since": time(after(0) + from), "ended": time(after(0) + to),
        })
    };
    said["marketplaces"] = json!([did("cdaq", 900), did("watched-1", 2_100)]);
    said["rentals"] = json!([
        rental("kept", "cdaq", "standing", 0, 400_000),
        rental("short", "watched-1", "renter", 60, 1_500),
        rental("one", "watched-1", "renter", 300_000, 300_300),
        rental("two", "cdaq", "renter", 300_400, 301_000),
        rental("three", "watched-1", "renter", 301_100, 301_200),
        rental("four", "cdaq", "renter", 301_250, 301_300),
    ]);
    let it = figures_of(&said);
    let drawn = |it: &Figures| {
        let blocks = it.strips().remove(0).blocks.into_iter();
        let blocks = blocks.map(|it| (it.on, it.more));
        blocks.collect::<Vec<_>>()
    };
    let (alpha, beta) = (On::Renter(0), On::Renter(1));
    assert_eq!(
        drawn(&it),
        [
            (On::Idle, vec![]),
            (On::Kept(0), vec![]),
            (beta, vec![]),
            (alpha, vec![(beta, 2), (alpha, 1)]),
        ]
    );
    let (_host, page) = page_that_says(said);
    let shown = view(&page, "timeline", "hours", "14");
    let its = hints(&shown);
    let short = its.iter().find(|it| it.contains("1 Jan 00:01"));
    assert!(short.is_some_and(|it| it.starts_with("Beta\n")), "{its:?}");
    let many = its.iter().find(|it| it.contains("more"));
    let many = many.expect("the block of four");
    assert!(
        many.starts_with("Alpha\n")
            && many.ends_with("3 more too near to be told apart: Beta 2, Alpha 1"),
        "{many}"
    );
    assert!(its.iter().any(|it| it.starts_with("Alpha (kept)\n")));
}

/// The figure of a rented hour is an estimate if the days are.
#[test]
fn an_hour_of_an_estimate_is_one_too() {
    let scene = fixed_scene();
    let page = page_of(&scene);
    for measure in MEASURES {
        let rows = view(&page, "marketplaces", measure, "14");
        rows.says("Per rented hour: about 0.48 USD, estimated");
        rows.says("Per rented hour: 0.35 USD");
    }
    let trend = view(&page, "trend", "earned", "14");
    trend.says("2026-01-20 57.60 USD about 26.40 USD, estimated");
}

/// Dollars and a token are two sums, also in what is owed and paid. The latest payout is first.
#[test]
fn what_is_owed_is_added_by_unit() {
    let one = |name: &str, unit: &str, owed: &str, day: &str| {
        let mut it = paid(name, "reported", &[("2026-01-01", "1")]);
        it["unit"] = json!(unit);
        it["balance"] = json!(owed);
        it["payouts"] = json!([{ "day": day, "amount": owed, "state": "paid" }]);
        it
    };
    let mut said = idle("2026-01-01", "2026-01-07", 1);
    said["marketplaces"] = json!([
        did("watched-1", 0),
        did("watched-2", 0),
        did("watched-3", 0)
    ]);
    said["earnings"] = json!([
        one("watched-1", "USD", "10", "2026-01-02"),
        one("watched-2", "USD", "-4", "2026-01-05"),
        one("watched-3", "TOK", "7", "2026-01-03"),
    ]);
    let (_host, page) = page_that_says(said);
    let shown = view(&page, "payouts", "hours", "7");
    shown.says("Owed to you now 7.00 TOK; 6.00 USD");
    shown.says("An amount below zero is one that you owe");
    shown.says("7.00 TOK; 6.00 USD: paid");
    shown.says("2026-01-05 Gamma -4.00 USD paid 2026-01-03 Delta 7.00 TOK paid 2026-01-02 Beta");
}

/// Figures that are old say so on each view, and so do those from before the record.
#[test]
fn what_is_to_know_of_the_earnings_is_said() {
    let mut beta = paid(
        "watched-1",
        "reported",
        &[("2026-01-01", "3"), ("2026-01-06", "3")],
    );
    beta["trouble"] = json!({
        "at": time(after(6)), "why": { "kind": "failed", "message": "it was silent" },
    });
    let mut said = with_earnings(week_of(&[("watched-1", 36_000)]), &[beta]);
    let days = said["days"].as_array_mut().expect("days");
    days.drain(..3);
    said["since"] = time(after(3));
    let (_host, page) = page_that_says(said.clone());
    for name in VIEWS {
        let shown = view(&page, name, "earned", "7");
        let note = shown.body.split("<div class=\"note\">").nth(1);
        let note = note.and_then(|it| it.split("</div>").next()).unwrap_or("");
        assert!(note.contains("it was silent"), "{name}: {note}");
        shown.says("Some of it is of days before the record began");
    }
    // Days after the last thing that was written are not before the record.
    said["since"] = time(after(0));
    said["until"] = time(after(4));
    assert!(!figures_of(&said).earned_before_record());
}

/// Of many rentals the table has the latest.
#[test]
fn the_table_has_the_latest_rentals() {
    let mut said = idle("2026-01-01", "2026-01-14", 1);
    let gpu = said["gpus"][0]["gpu"].clone();
    let rentals = (0..201_u64).map(|at| {
        let since = after(0) + at * 3600;
        json!({
            "id": format!("cdaq-{at}"), "marketplace": "cdaq", "gpus": [gpu],
            "class": "on_demand", "kind": "renter", "since": time(since),
            "ended": time(since + 1800),
        })
    });
    said["rentals"] = rentals.collect();
    said["marketplaces"] = json!([did("cdaq", 361_800)]);
    let (_host, page) = page_that_says(said);
    let shown = view(&page, "timeline", "hours", "14");
    shown.says("These are the latest 200. The CSV has 201.");
    // The last of them is of the ninth day, and the first one is left out.
    shown.says("9 Jan 08:00").says("1 Jan 01:00");
    let rows = shown.body.split("<tbody>").nth(1).expect("the table");
    assert!(!rows.contains("1 Jan 00:00"), "the oldest");
    assert_eq!(rows.matches("<tr>").count(), 200);
}

/// The parts of a column stand on each other, and every small chart has one scale.
#[test]
fn columns_are_as_high_as_what_they_show() {
    let mut said = week_of(&[("cdaq", 21_600), ("watched-1", 43_200)]);
    said["marketplaces"] = json!([did("cdaq", 21_600), did("watched-1", 43_200)]);
    let (_host, page) = page_that_says(said);
    let days = view(&page, "days", "hours", "7");
    assert!(days.body.contains("The GPU, all day"));
    let at = |hue: &str| {
        let begins = format!("<rect class=\"column {hue}\"");
        let one = |name| numbers(&each(&days.body, &begins, name))[0];
        (one("y"), one("height"))
    };
    // A day is 220 high, and 20 is above it. Two are left free between two of them.
    assert_eq!(at("hue-0"), (185.0, 55.0));
    assert_eq!(at("hue-1"), (75.0, 108.0));
    assert_eq!(at("idle"), (20.0, 53.0));
    // A whole idle day is the most that a small chart has.
    let rows = view(&page, "marketplaces", "hours", "7");
    let long = |hue: &str| {
        let begins = format!("<rect class=\"column {hue}\"");
        numbers(&each(&rows.body, &begins, "height"))[0]
    };
    assert_eq!(
        [long("hue-0"), long("hue-1"), long("idle")],
        [11.0, 22.0, 11.0]
    );
    let two = page_that_says(idle("2026-01-01", "2026-01-07", 2)).1;
    assert!(
        view(&two, "days", "hours", "7")
            .body
            .contains("Both GPUs, all day")
    );
    let eight = page_that_says(idle("2026-01-01", "2026-01-07", 8)).1;
    assert!(
        view(&eight, "days", "hours", "7")
            .body
            .contains("All 8 GPUs, all day")
    );
}

/// The ways out of a month lead to the one before and the one after.
#[test]
fn the_months_lead_to_each_other() {
    let (_host, page) = page_that_says(idle("2026-01-15", "2026-03-15", 1));
    let shown = page.get("/usage?view=calendar&measure=hours&period=all&month=2026-02");
    shown.says("Before: January 2026").says("After: March 2026");
    let way = |id: &str| {
        each(
            &shown.body,
            &format!("<a class=\"button quiet\" id=\"{id}\""),
            "href",
        )
    };
    let [before, after] = ["month-before", "month-after"].map(|id| way(id)[0].to_owned());
    assert!(before.contains("month=2026-01"), "{before}");
    assert!(after.contains("month=2026-03"), "{after}");
}

/// A coordinator that still runs an older program is told as that, with the way on.
#[test]
fn an_older_coordinator_is_told_to_start_again() {
    let mut said = idle("2026-01-01", "2026-01-07", 1);
    said.as_object_mut().expect("an answer").remove("gpus");
    let (_host, page) = page_that_says(said);
    page.get("/usage")
        .says("systemctl restart hostmux")
        .says("keeps every hold");
    assert_eq!(page.get("/usage.csv").status, 503);
}

/// Without a record there are no hours, not none.
#[test]
fn no_record_is_not_zero_hours() {
    let mut said = with_earnings(
        week_of(&[("watched-1", 0)]),
        &[paid("watched-1", "reported", &[("2026-01-02", "3")])],
    );
    (said["since"], said["until"]) = (Value::Null, Value::Null);
    (said["days"], said["gpus"]) = (json!([]), json!([]));
    said["total"] =
        json!({ "recorded_s": 0, "rented_s": {}, "kept_s": 0, "tested_s": 0, "idle_s": 0 });
    let (_host, page) = page_that_says(said);
    for name in VIEWS {
        for measure in MEASURES {
            let shown = view(&page, name, measure, "7").whole_text();
            assert!(!shown.contains("0.0 h"), "{name} {measure}: {shown}");
            assert!(shown.contains("No record Nothing was recorded."), "{shown}");
            if (name, measure) == ("marketplaces", "hours") {
                assert!(shown.contains("Beta - - 3.00 USD"), "{shown}");
                assert!(shown.contains("Idle - -"), "{shown}");
            }
            if (name, measure) == ("marketplaces", "earned") {
                assert!(shown.contains("Rented: no record"), "{shown}");
            }
        }
    }
}

/// Fourteen days with one GPU. The record began on the third, has nothing of the fifth, and lacks
/// six hours of the sixth, when Beta had the rest. Of the eighth there is no figure, and on the
/// ninth Beta earned nothing. Alpha had no renter.
fn with_everything_missing() -> Value {
    let mut said = idle("2026-01-01", "2026-01-14", 1);
    let days = said["days"].as_array_mut().expect("days");
    days[5]["recorded_s"] = json!(64_800);
    days[5]["idle_s"] = json!(0);
    days[5]["rented_s"] = json!({ "watched-1": 64_800 });
    days.remove(4);
    days.drain(..2);
    said["since"] = time(after(2));
    said["gpus"][0]["there"] = json!([{ "from": time(after(2)), "until": time(after(14)) }]);
    said["not_recorded"] = json!([{ "from": time(after(4)), "until": time(after(5) + 21_600) }]);
    said["marketplaces"] = json!([did("cdaq", 0), did("watched-1", 64_800)]);
    said["total"] = json!({
        "recorded_s": 10 * 86_400 + 64_800, "rented_s": { "watched-1": 64_800 }, "kept_s": 0,
        "tested_s": 0, "idle_s": 10 * 86_400,
    });
    let paid_on = (1..=14).filter(|day| *day != 8).map(|day| {
        let amount = if day == 9 { "0" } else { "2" };
        (format!("2026-01-{day:02}"), amount)
    });
    let paid_on: Vec<(String, &str)> = paid_on.collect();
    let paid_on: Vec<(&str, &str)> = paid_on.iter().map(|it| (&*it.0, it.1)).collect();
    // Gamma's sum is zero, with thirteen days of which nothing is known.
    let gamma = paid("watched-2", "reported", &[("2026-01-10", "0")]);
    said["marketplaces"]
        .as_array_mut()
        .expect("rows")
        .push(did("watched-2", 0));
    let mut said = with_earnings(said, &[paid("watched-1", "reported", &paid_on), gamma]);
    said["earnings"][1]["balance"] = json!("0");
    said
}

/// The same answer for one of its days alone, as the coordinator would give it.
fn cut_to(said: &Value, of: &str) -> Value {
    let from = day(of).number() * 86_400;
    let until = from + 86_400;
    let mut it = said.clone();
    (it["from"], it["to"]) = (json!(of), json!(of));
    let is_before = said["since"].as_str() > Some(&*Timestamp::from_unix(from).to_string());
    (it["since"], it["until"]) = match is_before {
        true => (Value::Null, Value::Null),
        false => (time(from), time(until)),
    };
    let gaps = said["not_recorded"].as_array().expect("gaps").iter();
    let gaps = gaps.filter_map(|gap| {
        let begins = gap["from"]
            .as_str()?
            .max(&*Timestamp::from_unix(from).to_string())
            .to_owned();
        let ends = gap["until"]
            .as_str()?
            .min(&*Timestamp::from_unix(until).to_string())
            .to_owned();
        (begins < ends).then(|| json!({ "from": begins, "until": ends }))
    });
    let gaps: Vec<Value> = gaps.collect();
    it["not_recorded"] = json!(gaps);
    let row = said["days"].as_array().expect("days").iter();
    let row = row.clone().find(|it| it["day"] == of);
    it["days"] = row.into_iter().cloned().collect();
    let nothing = json!({
        "recorded_s": 0, "rented_s": {}, "kept_s": 0, "tested_s": 0, "idle_s": 0,
    });
    it["total"] = row.cloned().unwrap_or(nothing);
    let rented = it["total"]["rented_s"].clone();
    for who in it["marketplaces"].as_array_mut().expect("rows") {
        let name = who["marketplace"].as_str().expect("a name").to_owned();
        who["rented_s"] = json!(rented[&name].as_u64().unwrap_or(0));
    }
    let mut sums = Vec::new();
    for read in it["earnings"].as_array_mut().expect("earnings") {
        let its = read["days"][of].clone();
        read["amount"] = its["amount"].clone();
        read["estimated"] = match its["source"] == "estimated" {
            true => its["amount"].clone(),
            false => json!("0"),
        };
        read["days"] = json!({});
        if !its.is_null() {
            let sum = amount(its["amount"].as_str().expect("an amount"));
            sums.push((sum, its["source"] == "estimated"));
            read["days"][of] = its;
        }
    }
    let sum: Amount = sums.iter().map(|it| it.0).sum();
    let estimated: Amount = sums.iter().filter(|it| it.1).map(|it| it.0).sum();
    it["earned"] = match sums.is_empty() {
        true => json!([]),
        false => json!([{ "unit": "USD", "amount": sum, "estimated": estimated }]),
    };
    it
}

/// A page over an answer that can also be asked for each of its days.
fn page_by_day(said: Value) -> (SimulatedHost, Page) {
    let scene = Scene::new(1);
    let report = serde_json::to_value(scene.coordinator.report()).expect("JSON");
    let last = day(said["to"].as_str().expect("a day"));
    let clock = &scene.world.clock;
    let now = last.number() * 86_400 + 86_399;
    clock.advance(Duration::from_secs(now - clock.now().unix()));
    let host = scene.host.clone();
    host.set_coordinator(Some(Arc::new(move |_, path, _| {
        let ends = path
            .split_once("from=")
            .and_then(|it| it.1.split_once("&to="));
        let answer = match ends {
            None => report.clone(),
            Some((from, to)) if from == to => cut_to(&said, from),
            Some(_) => said.clone(),
        };
        Ok((200, answer))
    })));
    let page = page_of(&scene);
    (host, page)
}

/// Every place of a page that says something of its own: each hint, row, day, tile, fact and
/// sentence.
fn places(reply: &Reply) -> Vec<String> {
    let mut all: Vec<String> = hints(reply)
        .iter()
        .map(|it| it.replace('\n', " "))
        .collect();
    let mut parts = reply.body.split("<a id=\"day-");
    let mut without_days = parts.next().expect("a page").to_owned();
    for part in parts {
        without_days.push_str(part.split_once("</a>").expect("its end").1);
    }
    for (begins, ends) in [
        ("<h1", "</h1>"),
        ("<tr", "</tr>"),
        ("<a id=\"day-", "</a>"),
        ("<a class=\"tile\"", "</a>"),
        ("<strong", "</strong>"),
        ("<p", "</p>"),
        ("<li", "</li>"),
        ("<div><dt", "</div>"),
        ("<span", "</span>"),
    ] {
        // A day of the month is one place, with its number.
        let is_day = begins.starts_with("<a id");
        let body = if is_day { &reply.body } else { &without_days };
        let all_of_it = body.split(begins).skip(1);
        // Not `<path` for `<p`.
        let is_it = |it: &&str| begins.contains(' ') || it.starts_with([' ', '>']);
        for it in all_of_it.filter(is_it) {
            let it = it.split(ends).next().expect("its end");
            all.push(page::words(&format!("{begins}{it}{ends}"), true));
        }
    }
    all
}

/// The zeros of a place that do not say themselves that they are only of what is known.
fn plain_zeros(place: &str) -> Vec<String> {
    let words: Vec<&str> = place.split_whitespace().collect();
    let zeros = words.iter().enumerate().filter(|(_, word)| {
        let number = word.trim_end_matches(['.', ',', ';']);
        number.contains('.') && number.parse() == Ok(0.0)
    });
    let plain = zeros.filter_map(|(at, _)| {
        let (before, after) = (words[..at].join(" "), words[at + 1..].join(" "));
        let is_marked = match after.strip_prefix("USD") {
            // What is missing can also stand a little later, and an average can name its days.
            Some(after) => {
                after.starts_with(", partly known")
                    || after.contains("no figure")
                    || before.ends_with("the days with a figure")
            }
            None => {
                // A whole day is known.
                let marks = ["h recorded", "partly known", "of 24.0 GPU-hours rented"];
                let is_of_a_part = after.contains(" recorded GPU-hours rented, 0.0%.");
                is_of_a_part || marks.iter().any(|mark| after.starts_with(mark))
            }
        };
        (!is_marked).then(|| place.to_owned())
    });
    plain.collect()
}

/// What is not known is never a plain zero, wherever it is said.
#[test]
fn no_place_says_zero_for_what_is_not_known() {
    let (_host, page) = page_by_day(with_everything_missing());
    // How the days that are known are written. There a zero is one.
    let known = [3, 4, 7, 8, 9, 10, 11, 12, 13, 14];
    let is_known = |place: &str| {
        known.iter().any(|day| {
            place.starts_with(&format!("2026-01-{day:02}"))
                || place.contains(&format!("day {day} January 2026"))
        })
    };
    let mut seen = 0;
    for name in VIEWS {
        for measure in MEASURES {
            let shown = view(&page, name, measure, "14");
            // A running total is of all the days before it too.
            let is_running = name == "trend";
            let mut all = places(&shown);
            if name == "calendar" {
                all.retain(|it| {
                    !known.iter().any(|day| {
                        it.starts_with(&format!("{day} ")) || it.starts_with(&format!("{day}, "))
                    })
                });
            }
            for place in all {
                // What Gamma owes now is known, and is nothing.
                let place = place.replace("owes the whole account 0.00 USD now", "");
                if name == "payouts" && place.starts_with("Gamma 0.00 USD") {
                    continue;
                }
                seen += 1;
                // The hours of the eighth are known, and what was earned is not.
                let is_8th = place.contains("day 8 January") || place.starts_with("2026-01-08");
                assert!(is_running || !is_8th || !place.contains("0.00"), "{place}");
                if is_running || !is_known(&place) {
                    assert_eq!(plain_zeros(&place), [""; 0], "{name} {measure}");
                }
            }
        }
    }
    assert!(seen > 500, "{seen} places");
    // Each of the days alone, beside the month.
    for (day, hours, earned) in [
        ("01", "Before the record began.", "Earned 2.00 USD."),
        ("05", "Not recorded.", "Earned 2.00 USD."),
        (
            "06",
            "18.0 of 18.0 GPU-hours rented, 100.0%. Not recorded for 6 h 0 min.",
            "Earned 2.00",
        ),
        (
            "08",
            "0.0 of 24.0 GPU-hours rented, 0.0%.",
            "No figure in dollars.",
        ),
    ] {
        let shown = page.get(&format!(
            "/usage?view=calendar&measure=hours&period=14&day=2026-01-{day}"
        ));
        let (_, opened) = shown.body.split_once("id=\"opened\"").expect("the day");
        let opened = page::words(opened, true);
        assert!(
            opened.contains(&format!("{hours} {earned}")),
            "{day}: {opened}"
        );
    }
    // A day, a week and a period of which nothing, a part and all is known.
    let shown = view(&page, "calendar", "hours", "14");
    for (day, says) in [
        ("01", "1 no record"),
        ("05", "5 no record"),
        ("06", "6 18.0 h, partly known"),
        ("08", "8 0.0 h"),
    ] {
        assert_eq!(cell(&shown, day), says);
    }
    let shown = view(&page, "days", "hours", "14");
    for (day, says) in [
        ("Thursday 1", "Before the record began"),
        ("Monday 5", "Not recorded"),
        (
            "Tuesday 6",
            "Beta 18.0 h\nIdle 0.0 h recorded\nNot recorded for 6 h 0 min",
        ),
        ("Thursday 8", "Beta 0.0 h\nIdle 24.0 h"),
    ] {
        let says = format!("{day} January 2026\n{says}");
        assert!(
            hints(&shown).contains(&&*says),
            "{says:?} in {:?}",
            hints(&shown)
        );
    }
    let rows = view(&page, "marketplaces", "hours", "14");
    rows.says("Alpha 0.0 h recorded")
        .says("Not recorded for 3 d 6 h, 2 d 0 h of it before the record began.");
    view(&page, "payouts", "earned", "14").says("Owed to you now 0.00 USD, partly known");
}

/// The words of a day in the month.
fn cell(shown: &Reply, day: &str) -> String {
    let cell = shown.body.split_once(&format!("id=\"day-2026-01-{day}\""));
    let cell = cell
        .and_then(|it| it.1.split("</a>").next())
        .expect("a day");
    page::words(&format!("<a{cell}</a>"), true).replace(" , today", "")
}

/// The weeks of a long period lack days, and say so.
#[test]
fn no_week_says_zero_for_what_is_not_known() {
    let mut said = idle("2026-03-02", "2026-06-07", 1);
    let days = said["days"].as_array_mut().expect("days");
    let kept = days.clone().into_iter().enumerate();
    // The second week is missing, and the Monday of each other one.
    let kept = kept.filter(|(at, _)| at % 7 > 0 && at / 7 != 1);
    *days = kept.map(|it| it.1).collect();
    let count = days.len();
    said["total"]["recorded_s"] = json!(count * 86_400);
    said["marketplaces"] = json!([did("cdaq", 0), did("watched-1", 0)]);
    let earned = [("2026-03-04", "0"), ("2026-04-08", "0")];
    let said = with_earnings(said, &[paid("watched-1", "reported", &earned)]);
    let (_host, page) = page_that_says(said);
    for name in ["marketplaces", "days", "trend", "timeline", "payouts"] {
        for measure in MEASURES {
            for place in places(&view(&page, name, measure, "all")) {
                assert_eq!(plain_zeros(&place), [""; 0], "{name} {measure}");
            }
        }
    }
    let shown = view(&page, "marketplaces", "hours", "all");
    assert!(hints(&shown).contains(&"9 Mar to 15 Mar\nNot recorded"));
}

/// A mark for an estimate or for what is missing is in the narrowest place too.
#[test]
fn a_day_of_the_month_says_what_kind_of_sum_it_has() {
    let days = ["2026-01-01", "2026-01-02", "2026-01-03", "2026-01-04"];
    let beta = paid("watched-1", "reported", &[(days[0], "3"), (days[1], "3")]);
    let gamma = paid("watched-2", "estimated", &[(days[0], "2"), (days[2], "2")]);
    let rented = [("watched-1", 36_000), ("watched-2", 3_600)];
    let (_host, page) = page_by_day(with_earnings(week_of(&rented), &[beta, gamma]));
    let shown = view(&page, "calendar", "earned", "7");
    for (day, says) in [
        ("01", "1 about 5.00"),
        ("02", "2 3.00, partly known"),
        ("03", "3 about 2.00, partly known"),
        ("04", "4 no figure"),
    ] {
        assert_eq!(cell(&shown, day), says);
        // Where there is no room for the words the bar has it.
        let bar = shown.body.split_once(&format!("id=\"day-2026-01-{day}\""));
        let bar = bar.and_then(|it| it.1.split("</a>").next()).expect("a day");
        assert_eq!(bar.contains("cut gap"), day != "01", "{day}");
    }
    for (day, says) in [
        ("01", "Earned about 5.00 USD, of which 2.00 is estimated."),
        ("02", "Earned 3.00 USD. No figure of Gamma."),
        ("03", "Earned about 2.00 USD, estimated. No figure of Beta."),
    ] {
        let path = format!("/usage?view=calendar&measure=earned&period=7&day=2026-01-{day}");
        page.get(&path).says(says);
    }
}

/// The headline marks an estimate if one marketplace alone earned.
#[test]
fn the_headline_says_about_for_an_estimate() {
    let all: Vec<String> = (1..=7).map(|day| format!("2026-01-0{day}")).collect();
    let all: Vec<(&str, &str)> = all.iter().map(|day| (&**day, "2")).collect();
    let gamma = paid("watched-2", "estimated", &all);
    let said = with_earnings(week_of(&[("watched-2", 3_600)]), &[gamma]);
    assert_eq!(
        figures_of(&said).headline(Period::Week, Measure::Earned),
        "You earned about 14.00 USD on Gamma in the last 7 days"
    );
}

/// Part of a chart that is not known is no amount below zero.
#[test]
fn hatching_for_a_missing_figure_is_no_amount() {
    let beta = paid(
        "watched-1",
        "reported",
        &[("2026-01-01", "10"), ("2026-01-02", "-8")],
    );
    let gamma = paid("watched-2", "reported", &[("2026-01-01", "3")]);
    let rented = [("watched-1", 36_000), ("watched-2", 3_600)];
    let (_host, page) = page_that_says(with_earnings(week_of(&rented), &[beta, gamma]));
    for (name, whole, wide) in [
        ("days", 220.0, ["50.000%", "100.000%"]),
        ("trend", 220.0, ["50.000%", "100.000%"]),
        ("marketplaces", 44.0, ["100.000%", "100.000%"]),
    ] {
        let shown = view(&page, name, "earned", "7");
        let begins = "<rect class=\"unknown gap\"";
        let high = numbers(&each(&shown.body, begins, "height"));
        assert!(high.iter().all(|it| *it == whole), "{name}: {high:?}");
        assert_eq!(each(&shown.body, begins, "width")[..2], wide, "{name}");
    }
    view(&page, "trend", "earned", "7").says("The wider the hatching, the more of the days");
}

/// An amount that is not zero is never written as one.
#[test]
fn a_very_small_amount_is_not_zero() {
    let headline = |amount: &str| {
        let beta = paid("watched-1", "reported", &[("2026-01-01", amount)]);
        let said = with_earnings(week_of(&[("watched-1", 36_000)]), &[beta]);
        figures_of(&said).headline(Period::Week, Measure::Earned)
    };
    assert_eq!(
        headline("-0.004"),
        "You earned less than nothing in dollars in the last 7 days: -0.004 USD"
    );
    assert_eq!(
        headline("0.000000001"),
        "You earned 0.000000001 USD on Beta in the last 7 days"
    );
    assert_eq!(
        headline("0"),
        "You earned nothing in dollars in the last 7 days"
    );
}

/// "Since setup" begins where the record does, also in what is asked of the marketplaces.
#[test]
fn since_setup_begins_with_the_record() {
    let scene = fixed_scene();
    let clock: &dyn Clock = &*scene.world.clock;
    let it = figures::of_period(&scene.host, &kit(), Some(clock), Period::All);
    let it = it.expect("an answer");
    let since = it.answer.since.map(Day::of).expect("a record");
    assert_eq!((it.answer.from, it.days[0].first), (since, since));
    let week = figures::of_period(&scene.host, &kit(), Some(clock), Period::Week);
    assert_eq!(week.expect("an answer").days.len(), 7);
}

/// A GPU that was taken out and put back has two stretches, and nothing between them.
#[test]
fn a_gpu_that_comes_back_is_there_twice() {
    let mut said = idle("2026-01-01", "2026-01-04", 1);
    said["gpus"][0]["there"] = json!([
        { "from": time(after(0)), "until": time(after(1)) },
        { "from": time(after(3)), "until": time(after(4)) },
    ]);
    let blocks = figures_of(&said).strips().remove(0).blocks;
    let at: Vec<_> = blocks.iter().map(|it| (it.on, it.at)).collect();
    assert_eq!(at, [(On::Idle, (0.0, 0.25)), (On::Idle, (0.75, 1.0))]);
}

/// The total names whoever had renters and has no figure.
#[test]
fn the_total_says_who_is_not_in_it() {
    let days = ["2026-01-01"].map(|day| (day, "3"));
    let rented = [("cdaq", 3_600), ("watched-1", 3_600), ("watched-2", 3_600)];
    let beta = paid("watched-1", "reported", &days);
    let (_host, page) = page_that_says(with_earnings(week_of(&rented), &[beta]));
    let shown = view(&page, "days", "earned", "7");
    shown.says("Without Alpha, Gamma, of which there is no figure.");
    shown.says("Beta: 6 days have no figure.");
}

/// How a payout stands is in the marketplace's words, without what could change the page's.
#[test]
fn a_payouts_state_is_made_fit_to_be_shown() {
    let mut beta = paid("watched-1", "reported", &[("2026-01-01", "3")]);
    beta["payouts"] = json!([{ "day": "2026-01-02", "amount": "3", "state": "pa\u{202e}id\u{7}" }]);
    let (_host, page) = page_that_says(with_earnings(week_of(&[("watched-1", 60)]), &[beta]));
    let shown = view(&page, "payouts", "earned", "7");
    assert!(shown.body.matches("pa id").count() >= 2);
    assert!(!shown.body.contains(['\u{202e}', '\u{7}']));
}

/// The same from a coordinator that was off for three days, and answers for one of them alone.
#[test]
fn a_day_the_coordinator_was_off_has_no_hours() {
    let mut scene = Scene::new(1);
    scene.go(7200);
    scene.restart(Duration::from_secs(3 * 86_400));
    scene.go(3600);
    let page = page_of(&scene);
    for (day, words, opened) in [
        ("2025-12-31", None, "Before the record began."),
        ("2026-01-02", Some("2 no record"), "Not recorded."),
    ] {
        let path = format!("/usage?view=calendar&measure=hours&period=7&day={day}");
        let shown = page.get(&path);
        let (_, beside) = shown.body.split_once("id=\"opened\"").expect("the day");
        let says = page::words(&format!("<h2 {beside}"), true);
        let after = says.split_once("202").map(|it| it.1[2..].to_owned());
        let after = after.expect("the name of the day");
        assert!(after.starts_with(opened), "{day}: {after}");
        if let Some(words) = words {
            assert_eq!(cell(&shown, &day[8..]), words);
        }
    }
    // The GPU was free for the hours that were recorded.
    let shown = page.get("/usage?view=calendar&measure=hours&period=7&day=2026-01-01");
    shown.says("0.0 of 2.0 recorded GPU-hours rented, 0.0%. Not recorded for 22 h 0 min.");
    for hint in hints(&view(&page, "days", "hours", "7")) {
        assert!(
            !hint.contains(" 0.0 h\n") && !hint.ends_with(" 0.0 h"),
            "{hint:?}"
        );
    }
}

/// A zero says that it is only of a part as soon as the part could change the figure.
#[test]
fn three_minutes_that_are_missing_can_change_a_zero() {
    let missing = |missing_s| Known::AllBut {
        missing_s,
        before_s: 0,
    };
    let says = |seconds, missing_s| figures::Said::hours(seconds, missing(missing_s)).brief();
    assert_eq!(says(0, 179), "0.0 h");
    assert_eq!(says(0, 180), "0.0 h recorded");
    assert_eq!(says(179, 3600), "0.0 h recorded");
    assert_eq!(says(180, 3600), "0.1 h");
}

/// Dollars that add up to nothing are only what is known if a marketplace with renters has no
/// figure.
#[test]
fn a_sum_of_nothing_lacks_who_has_no_figure() {
    let all: Vec<String> = (1..=7).map(|day| format!("2026-01-0{day}")).collect();
    let all: Vec<(&str, &str)> = all.iter().map(|day| (&**day, "0")).collect();
    let beta = [paid("watched-1", "reported", &all)];
    for (gamma, says) in [(3_600, "0.00 USD, partly known"), (0, "0.00 USD")] {
        let rented = [("watched-1", 3_600), ("watched-2", gamma)];
        let said = with_earnings(week_of(&rented), &beta);
        assert_eq!(figures_of(&said).dollars().brief(), says);
    }
}

/// In the minute after midnight nothing was missed of the new day, and nothing is known of it.
#[test]
fn a_day_that_has_just_begun_is_not_zero() {
    let scene = Scene::new(1);
    scene.go(60);
    scene.world.clock.advance(Duration::from_secs(86_400 - 80));
    scene.coordinator.tick();
    scene.world.clock.advance(Duration::from_secs(30));
    let page = page_of(&scene);
    let shown = page.get("/usage?view=calendar&measure=hours&period=7&day=2026-01-02");
    let (_, opened) = shown.body.split_once("id=\"opened\"").expect("the day");
    let opened = page::words(&format!("<h2 {opened}"), true);
    assert!(opened.contains("2026 Nothing recorded yet."), "{opened}");
    assert_eq!(cell(&shown, "02"), "2, today no record");
    // And it is not hatched as one that was missed.
    let bar = shown.body.split_once("id=\"day-2026-01-02\"");
    let bar = bar.and_then(|it| it.1.split("</a>").next()).expect("a day");
    assert!(!bar.contains("gap"), "{bar}");
    let shown = view(&page, "days", "hours", "7");
    assert!(hints(&shown).contains(&"Friday 2 January 2026, so far\nNothing recorded yet"));
}

/// The card on who has the GPUs now.
fn card(shown: &Reply) -> String {
    let card = shown.body.split_once("class=\"live\"").expect("a card").1;
    let card = card.split_once('>').expect("its text").1;
    page::words(card.split("</section>").next().expect("its end"), true)
}

fn seen(shown: &Reply) -> String {
    shown.tag_value("id=\"page\"", "data-seen")
}

/// Who has each GPU and for how long, by the same clock as the rest of the page.
#[test]
fn the_card_says_who_has_each_gpu_and_for_how_long() {
    let scene = Scene::new(3);
    scene.take("one", &[0]);
    let gpu = scene.world.gpu(1);
    scene.go(65);
    scene.world.markets[0].rent(&gpu, Class::Interruptible);
    scene.coordinator.tick();
    scene.go(86_400 + 7_200);
    let page = page_of(&scene);
    let shown = view(&page, "marketplaces", "earned", "7");
    assert_eq!(
        card(&shown),
        "As of 02:01:05 UTC. GPU 0 Rented on Alpha 1 d 02:01:05 GPU 1 Rented on Beta 1 d 02:00:00 \
         GPU 2 Idle 1 d 02:01:05"
    );
    // Earnings are only as new as the last time that somebody was asked, so none are in it.
    let mut ear = page.listen("usage").expect("a stream");
    let event = ear.hears().expect("an event");
    assert_eq!(event["lasts"], json!([93_665, 93_600, 93_665]));
    assert_eq!(event["says"], "Live. Updated 02:01:05 UTC.");
    assert_eq!(event["seen"], json!(seen(&shown)));
}

/// Kept, tested, busy without a holder, or since a time that nobody knows: none of them reads as
/// idle or as no time at all.
#[test]
fn the_card_never_says_no_time_for_what_is_not_known() {
    let world_now = "2026-01-01T00:00:00Z";
    let gpu = |index: u32, more: Value| {
        let mut gpu = json!({
            "id": format!("GPU-other-{index}"), "index": index, "name": "A GPU", "available": false,
            "holder": null, "class": null, "since": null, "rented": false, "holds": [],
        });
        for (name, value) in more.as_object().expect("an object") {
            gpu[name] = value.clone();
        }
        gpu
    };
    let hold = |of: &str, kind: &str, phase: &str| {
        json!([{ "id": "a-1", "marketplace": of, "kind": kind, "phase": phase, "gpus": [],
            "since": world_now, "conflict_since": null }])
    };
    let ahead = "2026-01-01T00:00:01Z";
    let cases = [
        (json!({ "available": true }), "Idle Since when is not known"),
        (
            json!({ "holder": "cdaq", "rented": true, "since": ahead }),
            "Rented on Alpha Since when is not known",
        ),
        (
            json!({ "holder": "cdaq", "rented": true }),
            "Rented on Alpha Since when is not known",
        ),
        (
            json!({}),
            "In use, and nobody holds it Since when is not known",
        ),
        (
            json!({ "holder": "cdaq", "since": world_now, "holds": hold("cdaq", "standing", "granted") }),
            "Kept for Alpha, no renter 00:00:00",
        ),
        (
            json!({ "holder": "cdaq", "since": world_now, "holds": hold("cdaq", "renter", "pending") }),
            "Being taken for Alpha 00:00:00",
        ),
        (
            json!({ "holder": "hostmux", "since": world_now, "holds": hold("hostmux", "rehearsal", "granted") }),
            "Tested by hostmux 00:00:00",
        ),
    ];
    let scene = Scene::new(1);
    let answer = scene.json(&["--days", "14"]);
    let mut report = serde_json::to_value(scene.coordinator.report()).expect("JSON");
    let gpus = cases.iter().zip(0..);
    report["gpus"] = gpus
        .map(|((more, _), index)| gpu(index, more.clone()))
        .collect();
    scene.host.set_coordinator(Some(Arc::new(move |_, path, _| {
        let is_report = path == "/v1/report";
        Ok((200, if is_report { &report } else { &answer }.clone()))
    })));
    let page = page_of(&scene);
    let shown = card(&page.get("/usage"));
    for ((_, says), index) in cases.iter().zip(0..) {
        let row = format!("GPU {index} {says}");
        assert!(shown.contains(&row), "{row:?} is not in {shown}");
    }
    let mut ear = page.listen("usage").expect("a stream");
    let lasts = ear.hears().expect("an event")["lasts"].clone();
    assert_eq!(lasts, json!([null, null, null, null, 0, 0, 0]));
}

/// What the real coordinator reports while a renter comes to what is kept for them, when one comes
/// during a rehearsal, and when there are two. The card does not deny what the status says.
#[test]
fn the_card_and_the_status_agree_when_it_matters() {
    let grid = |page: &Page| page.get("/status").whole_text();
    // GPU 1 was not blocked yet, so the whole hold waits for that.
    let scene = Scene::new(2);
    let standing = HoldRequest {
        kind: Kind::Standing,
        marketplace: Some(name("cdaq")),
        ..scene.world.request("kept", &[0])
    };
    let kept = scene.coordinator.create_hold(&Caller::Host, &standing);
    kept.expect("a hold");
    scene.go(3600);
    let page = page_of(&scene);
    assert!(card(&page.get("/usage")).contains("GPU 0 Kept for Alpha, no renter 01:00:00"));
    let (tell, told) = std::sync::mpsc::channel::<()>();
    let (goes_on, waits) = std::sync::mpsc::channel::<()>();
    scene.world.markets[0].before_next_block(move |_| {
        let _ = tell.send(());
        let _ = waits.recv();
    });
    let request = scene.world.request("one", &[0, 1]);
    thread::scope(|scope| {
        let asks = scope.spawn(|| scene.coordinator.create_hold(&cdaq(), &request));
        told.recv().expect("a block is asked for");
        scene.world.clock.advance(Duration::from_secs(5));
        thread::sleep(2 * limits().look);
        let shown = card(&page.get("/usage"));
        assert!(
            shown.contains("GPU 0 Being taken for Alpha 00:00:05"),
            "{shown}"
        );
        assert!(
            grid(&page).contains("Being taken Not granted yet, for 5 s"),
            "{}",
            grid(&page)
        );
        drop(goes_on);
        asks.join().expect("it ends").expect("a hold")
    });

    for is_rehearsal in [true, false] {
        let scene = Scene::new(1);
        let (caller, request) = match is_rehearsal {
            true => (Caller::Host, scene.world.rehearsal("test", 0)),
            false => (cdaq(), scene.world.request("one", &[0])),
        };
        let hold = scene.coordinator.create_hold(&caller, &request);
        hold.expect("a hold");
        scene.go(300);
        let gpu = scene.world.gpu(0);
        scene.world.markets[0].rent_through_a_block(&gpu, Class::Interruptible);
        scene.go(5);
        scene.coordinator.tick();
        let page = page_of(&scene);
        let status = grid(&page);
        assert!(status.contains("DOUBLE BOOKING"), "{status}");
        let says = match is_rehearsal {
            true => "Not sure: a renter came during a rehearsal",
            false => "Double booking: two renters are on it",
        };
        assert!(
            status.contains(says.split(':').next().expect("a word")),
            "{status}"
        );
        let shown = page.get("/usage");
        let row = format!("GPU 0 {says} Since when is not known");
        assert!(card(&shown).ends_with(&row), "{}", card(&shown));
        // No colour names a marketplace either.
        let live = shown.body.split_once("class=\"live\"").expect("a card").1;
        let live = live.split("</section>").next().expect("its end");
        assert!(!live.contains("class=\"swatch\""), "{live}");
    }
}

/// The page is drawn again for a hold, for earnings that were read and for each minute, and not
/// for each second. In every view the event and the page agree on what it was drawn from.
#[test]
fn the_usage_is_drawn_again_for_what_changes_it() {
    let reader = Says {
        marketplace: name("watched-1"),
        source: Source::Reported,
        unit: "USD",
        a_day: "1",
        balance: None,
        payouts: None,
    };
    let scene = Scene::with_markets(1, &[Scope::Gpu], vec![Arc::new(reader)]);
    scene.go(30);
    let page = page_of(&scene);
    let mut ear = page.listen("usage").expect("a stream");
    let mut before = String::new();
    let mut is_drawn_again = |why: &str| {
        let event = ear.hears_that(|event| event["seen"] != json!(before));
        for name in VIEWS {
            let shown = view(&page, name, "hours", "14");
            assert_eq!(event["seen"], json!(seen(&shown)), "{why}: {name}");
        }
        before = event["seen"].as_str().expect("a digest").to_owned();
    };
    is_drawn_again("at first");
    let hold = scene.take("one", &[0]);
    is_drawn_again("a hold");
    scene.usage.look_at_earnings();
    is_drawn_again("earnings");
    scene.world.clock.advance(Duration::from_secs(30));
    is_drawn_again("a minute");
    scene.release(&hold);
    is_drawn_again("a release");
    let one = ear.hears().expect("an event");
    scene.world.clock.advance(Duration::from_secs(29));
    let other = ear.hears_that(|event| event["at"] != one["at"]);
    assert_eq!(one["seen"], other["seen"]);
    assert_eq!(other["lasts"][0], 29);
}

/// Without the coordinator the page keeps its figures: it is told that nobody knows, and why, and
/// not that something else is to be drawn.
#[test]
fn without_the_coordinator_the_usage_is_not_called_live() {
    let scene = Scene::new(1);
    scene.go(60);
    let page = page_of(&scene);
    let shown = page.get("/usage");
    let mut ear = page.listen("usage").expect("a stream");
    assert_eq!(ear.hears().expect("an event")["seen"], json!(seen(&shown)));
    let coordinator = scene.host.clone();
    coordinator.set_coordinator(None);
    let event = ear.hears_that(|event| event["seen"].is_null());
    assert_eq!(event["lasts"], json!([]));
    let says = event["says"].as_str().expect("words");
    assert!(!says.contains("Live"), "{says}");
    // The page that is loaded now has nothing, and is drawn once there is something.
    let silent = page.get("/usage");
    assert_eq!(seen(&silent), "");
    scene.serve();
    let event = ear.hears_that(|event| !event["seen"].is_null());
    assert_eq!(event["seen"], json!(seen(&page.get("/usage"))));
}

/// Figures alone do not make it live: who has the GPUs has to be known too.
#[test]
fn without_a_report_the_usage_is_not_called_live() {
    let scene = Scene::new(1);
    let answer = scene.json(&["--days", "14"]);
    scene
        .host
        .set_coordinator(Some(Arc::new(move |_, path, _| match path {
            "/v1/report" => Err(Silence::Unclear("it took too long".to_owned())),
            _ => Ok((200, answer.clone())),
        })));
    let page = page_of(&scene);
    let shown = page.get("/usage");
    assert_eq!(seen(&shown), "");
    let card = card(&shown);
    assert!(
        card.ends_with("Who has the GPUs now cannot be told."),
        "{card}"
    );
    let event = page.listen("usage").expect("a stream").hears();
    let event = event.expect("an event");
    assert!(event["seen"].is_null(), "{event}");
    assert!(!event["says"].as_str().expect("words").contains("Live"));
}

/// The hours of a page are never older than the holds on it.
#[test]
fn figures_from_before_the_last_look_are_not_used() {
    let scene = Scene::new(1);
    let short = Limits {
        look: Duration::from_millis(400),
        ..limits()
    };
    let page = page_with(&scene, true, short);
    let mut ear = page.listen("usage").expect("a stream");
    let first = ear.hears().expect("an event");
    thread::sleep(Duration::from_millis(250));
    view(&page, "marketplaces", "hours", "14");
    scene.take("one", &[0]);
    scene.world.clock.advance(Duration::from_secs(3600));
    scene.coordinator.tick();
    let event = ear.hears_that(|event| event["lasts"] == json!([3600]));
    assert_ne!(event["seen"], first["seen"]);
    let shown = view(&page, "marketplaces", "hours", "14");
    shown.says("Rented on Alpha 01:00:00");
    shown.says("1.0 h of 1.0 h");
}

/// A page that is asked for again by itself is no new place to go back to.
#[test]
fn to_be_drawn_again_leaves_no_trace_in_the_history() {
    let scene = Scene::new(1);
    let page = page_of(&scene);
    let ask = |source: &str| {
        let headers = [
            ("HX-Request-Type", "partial"),
            ("HX-Current-URL", "http://127.0.0.1/usage"),
            ("HX-Source", source),
        ];
        let reply = page.ask("GET", "/usage?view=marketplaces", &headers, "");
        assert_eq!(reply.status, 200);
        reply.header("hx-push-url").is_some()
    };
    assert!(ask("body"));
    assert!(!ask("input#poll"));
}
