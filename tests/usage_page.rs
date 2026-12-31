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
use hostmux::engine::simulated::SimulatedHost;
use hostmux::setup::figures::{self, Figures, Measure, On, Period};
use hostmux::ui::Limits;
use hostmux::usage::Day;
use hostmux::usage::earnings::Source;
use serde_json::{Value, json};

use fixed::{Says, kit};
use page::{Page, Reply, limits};
use scene::Scene;
use world::name;

const VIEWS: [&str; 6] = [
    "marketplaces",
    "days",
    "trend",
    "timeline",
    "calendar",
    "payouts",
];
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
        let of = |name: &str| match &row["rented_s"][name] {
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
    assert!(!first.is_known && second.is_known);
    assert_eq!((second.idle_s, second.missing_s), (86_400, 43_200));
    assert_eq!((third.missing_s, third.missing_gpu_s), (21_600, 43_200));
    assert_eq!(fourth.missing_s, 0);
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
    assert_eq!(first.unknown, "Before the record began");
    // The disk was full on the last day.
    said["until"] = time(after(3));
    said["days"].as_array_mut().expect("days").pop();
    let it = figures_of(&said);
    let last = it.days.last().expect("a day");
    assert_eq!((last.is_known, last.unknown), (false, "Not recorded"));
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
        let (blocks, all) = drawn.fold((0, 0), |sum, it| (sum.0 + 1, sum.1 + 1 + it.more));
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
