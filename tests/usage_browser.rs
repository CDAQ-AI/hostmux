//! The page on usage in a real browser, before a fixed record. `make browser` runs these.

#![cfg(feature = "usage")]

#[path = "support/browser.rs"]
#[allow(dead_code)]
mod browser;
#[path = "support/fixed.rs"]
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

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use browser::{Browser, is_for_everyone};
use hostmux::ui::{Ended, Limits};
use hostmux::usage::money::Amount;
use page::{Page, limits};
use scene::Scene;
use serde_json::json;

const VIEWS: [&str; 6] = [
    "marketplaces",
    "days",
    "trend",
    "timeline",
    "calendar",
    "payouts",
];

/// The page before this scene, with the link opened in the browser.
fn opened(browser: &mut Browser, scene: &Scene) -> Page {
    let clock = scene.world.clock.clone();
    let page = Page::start_at(clock, &scene.host, fixed::kit(), true, limits());
    browser.go(&page.link);
    browser.click("button");
    browser.wait("document.querySelector('#page')?.dataset.screen === 'status'");
    page
}

fn address(page: &Page, view: &str, measure: &str, period: &str) -> String {
    let of = format!("view={view}&measure={measure}&period={period}");
    format!("http://{}/usage?{of}", page.address)
}

/// Goes to a view by its address.
#[track_caller]
fn at(browser: &mut Browser, address: &str) {
    browser.go(address);
    let address = json!(address);
    browser.wait(&format!(
        "location.href === {address} && document.readyState === 'complete' && window.htmx"
    ));
}

#[test]
#[ignore = "needs a browser: make browser"]
fn every_view_is_for_everyone_in_both_measures() {
    let mut browser = Browser::start();
    let scene = fixed::scene();
    let page = opened(&mut browser, &scene);
    for view in VIEWS {
        for measure in ["hours", "earned"] {
            at(&mut browser, &address(&page, view, measure, "14"));
            is_for_everyone(&mut browser, &format!("usage-{view}-{measure}"));
        }
    }
    assert_eq!(browser.complaints(), [""; 0]);
}

/// Waits until the view of this name is there, without a new page if there are scripts.
#[track_caller]
fn shows(browser: &mut Browser, view: &str) {
    browser.wait(&format!(
        "location.search.includes('view={view}') && \
         document.querySelector('#view')?.getAttribute('aria-labelledby') === 'tab-{view}'"
    ));
}

/// The tabs, the totals and the period work with the keys alone, and the focus stays where it was.
#[test]
#[ignore = "needs a browser: make browser"]
fn the_views_work_with_keys_alone() {
    let mut browser = Browser::start();
    let scene = fixed::scene();
    let page = opened(&mut browser, &scene);
    browser.click(".switch a[href='/usage']");
    shows(&mut browser, "marketplaces");
    browser.eval("window.isSame = true");
    let focus = "document.activeElement.id";
    browser.eval("document.querySelector('#tab-marketplaces').focus()");
    for (key, tab) in [
        ("ArrowRight", "tab-days"),
        ("End", "tab-payouts"),
        ("ArrowRight", "tab-marketplaces"),
        ("ArrowLeft", "tab-payouts"),
        ("Home", "tab-marketplaces"),
        ("ArrowRight", "tab-days"),
    ] {
        browser.press(key);
        assert_eq!(browser.eval(focus), tab, "{key}");
    }
    // To go to a tab does not choose it.
    shows(&mut browser, "marketplaces");
    browser.press("Enter");
    shows(&mut browser, "days");
    browser.wait("document.activeElement.id === 'tab-days'");
    browser.press("ArrowRight");
    browser.press("Space");
    shows(&mut browser, "trend");
    browser.wait("document.activeElement.id === 'tab-trend'");
    // One Tab leaves the tabs, and the next ones lead through the view.
    let stops = "[...document.querySelectorAll('[role=tab]')].filter((it) => it.tabIndex === 0)";
    // The focus is back a moment before they are set.
    browser.wait(&format!("{stops}.length === 1"));
    browser.press("Tab");
    assert_eq!(browser.eval("document.activeElement.className"), "csv");
    browser.press("Tab");
    assert_eq!(browser.eval(focus), "view");
    // The measure is kept from view to view, and the way back leads through them.
    browser.eval("document.querySelector('#tile-earned').focus()");
    browser.press("Enter");
    browser.wait("location.search.includes('measure=earned')");
    browser.wait("document.activeElement.id === 'tile-earned'");
    browser.click("#tab-days");
    shows(&mut browser, "days");
    assert_eq!(
        browser.eval("location.search"),
        "?view=days&measure=earned&period=14"
    );
    browser.eval("history.back()");
    shows(&mut browser, "trend");
    browser.eval("document.querySelector('#period-all').focus()");
    browser.press("Enter");
    browser.wait("location.search.includes('period=all')");
    browser.wait("document.activeElement.id === 'period-all'");
    assert_eq!(browser.complaints(), [""; 0]);
    drop(page);
}

/// If what had the focus is not in the next page, the focus goes to the view.
#[test]
#[ignore = "needs a browser: make browser"]
fn the_focus_is_never_lost() {
    let mut browser = Browser::start();
    let scene = Scene::new(1);
    scene.go(3600);
    let page = opened(&mut browser, &scene);
    at(&mut browser, &address(&page, "calendar", "hours", "14"));
    browser.eval("document.querySelector('#month-before').focus()");
    browser.press("Enter");
    browser.wait("location.search.includes('month=2025-12')");
    browser.wait("document.activeElement.id === 'view'");
    assert_eq!(
        browser.eval("document.querySelector('#month-before')"),
        serde_json::Value::Null
    );
}

/// A table that cannot be made is no file, and the page does not say that hostmux is gone.
#[test]
#[ignore = "needs a browser: make browser"]
fn a_file_that_is_not_there_is_told_as_that() {
    let mut browser = Browser::start();
    let scene = Scene::new(1);
    scene.go(3600);
    let kept = temp::TempDir::new();
    let path = kept.path().display().to_string();
    let to = json!({ "behavior": "allow", "downloadPath": path });
    browser.call("Page.setDownloadBehavior", to);
    let page = opened(&mut browser, &scene);
    at(&mut browser, &address(&page, "days", "hours", "14"));
    scene.host.set_coordinator(None);
    // Not even if the answer has a name for a file. The proof is of the status and the text.
    browser.eval(
        "(() => { const ask = window.fetch; window.fetch = async (...all) => { \
         const it = await ask(...all); const headers = new Headers(it.headers); \
         headers.set('Content-Disposition', 'attachment; filename=\"table.csv\"'); \
         return new Response(await it.arrayBuffer(), { status: it.status, headers }); }; })()",
    );
    // What the page knew is forgotten after a moment.
    std::thread::sleep(limits().look + std::time::Duration::from_millis(50));
    browser.click(".csv");
    browser.wait("document.querySelector('#trouble').innerText.includes('no such file')");
    assert_eq!(files_in(kept.path()), [""; 0]);
}

/// The coordinator was off for two whole days and a part of two others.
#[test]
#[ignore = "needs a browser: make browser"]
fn days_without_a_record_are_for_everyone() {
    let mut browser = Browser::start();
    let mut scene = Scene::new(1);
    let gpu = scene.world.gpu(0);
    scene.world.markets[0].rent(&gpu, hostmux::names::Class::OnDemand);
    scene.go(7200);
    scene.restart(Duration::from_secs(3 * 86_400));
    scene.go(3600);
    let page = opened(&mut browser, &scene);
    for view in ["marketplaces", "days", "trend", "timeline", "calendar"] {
        let mut address = address(&page, view, "hours", "7");
        if view == "calendar" {
            address.push_str("&day=2026-01-02");
        }
        at(&mut browser, &address);
        let is_there = "document.querySelector('#view .gap') !== null";
        assert_eq!(browser.eval(is_there), true, "{view}");
        if view == "timeline" {
            // The names of the days have room in the narrowest window too.
            for width in [320, 390, 768] {
                browser.look_as(width, &[]);
                let rooms = browser.eval(
                    "(() => { const all = [...document.querySelectorAll('#view .names text')]; \
                     const seen = all.map((it) => it.getBoundingClientRect()) \
                     .filter((it) => it.width > 0); \
                     return seen.slice(1).map((it, at) => it.left - seen[at].right); })()",
                );
                let rooms = rooms.as_array().expect("rooms").iter();
                let rooms: Vec<f64> = rooms.filter_map(serde_json::Value::as_f64).collect();
                let is_apart = !rooms.is_empty() && rooms.iter().all(|it| *it >= 4.0);
                assert!(is_apart, "{width}: {rooms:?}");
            }
        }
        is_for_everyone(&mut browser, &format!("usage-missing-{view}"));
    }
    assert_eq!(browser.complaints(), [""; 0]);
}

/// hostmux has ended, and somebody else has its port and offers a file. The page does not keep it,
/// says who answers there, and asks him for nothing more.
#[test]
#[ignore = "needs a browser: make browser"]
fn a_file_of_a_strangers_is_not_kept() {
    let mut browser = Browser::start();
    let scene = Scene::new(1);
    scene.go(3600);
    let kept = temp::TempDir::new();
    let path = kept.path().display().to_string();
    let to = json!({ "behavior": "allow", "downloadPath": path });
    browser.call("Page.setDownloadBehavior", to);
    let mut page = opened(&mut browser, &scene);
    at(&mut browser, &address(&page, "days", "hours", "7"));
    // The page listens anew after a second, and would know him from that before the click.
    let held = json!({ "patterns": [{ "urlPattern": "*/live*" }] });
    browser.call("Fetch.enable", held);
    let ended = "fetch('/stop', { method: 'POST', body: new URLSearchParams(new \
                 FormData(document.querySelector('header form'))) }).then((it) => it.status)";
    browser.eval(ended);
    let ended = page.thread.take().expect("the server").join();
    assert_eq!(ended.expect("it ends"), Ended::Stopped);
    let asked = stranger_with_a_file(&page.address);
    browser.click(".csv");
    browser.wait("document.querySelector('#trouble').innerText.includes('is not the hostmux')");
    assert_eq!(asked.load(Ordering::SeqCst), 1, "he was asked for it");
    browser.click(".csv");
    // Longer than a file that is taken needs.
    thread::sleep(Duration::from_secs(1));
    assert_eq!(files_in(kept.path()), [""; 0]);
    assert_eq!(asked.load(Ordering::SeqCst), 1, "he is not asked again");
}

/// The files in a directory, each with how it begins, so that a failure says whose they are.
fn files_in(directory: &Path) -> Vec<String> {
    let files = std::fs::read_dir(directory).expect("the downloads");
    let files = files.map(|file| {
        let path = file.expect("a file").path();
        // The browser can take a file of its own away in the meantime.
        let bytes = std::fs::read(&path).unwrap_or_default();
        let begins = bytes[..bytes.len().min(60)].escape_ascii();
        format!("{}, {} bytes: {begins}", path.display(), bytes.len())
    });
    files.collect()
}

/// Answers on a port that is free now as hostmux would with a table, but for the proof. Counts who
/// asks.
fn stranger_with_a_file(address: &str) -> Arc<AtomicUsize> {
    let limit = Instant::now() + Duration::from_secs(20);
    let listener = loop {
        match TcpListener::bind(address) {
            Ok(listener) => break listener,
            Err(error) => assert!(Instant::now() < limit, "{error}"),
        }
        thread::sleep(Duration::from_millis(20));
    };
    let asked = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&asked);
    let serve = move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
            let mut request = Vec::new();
            let mut part = [0; 4096];
            while let Ok(size @ 1..) = stream.read(&mut part) {
                request.extend(&part[..size]);
            }
            // A browser also opens connections on which it asks for nothing.
            if request.starts_with(b"GET /usage.csv") {
                count.fetch_add(1, Ordering::SeqCst);
            }
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/csv\r\nHostmux-Proof: {}\r\n\
                 Content-Disposition: attachment; filename=\"his.csv\"\r\nContent-Length: 3\r\n\
                 Connection: close\r\n\r\nhis",
                "0".repeat(64)
            );
        }
    };
    hostmux::threads::start("stranger", serve).expect("a thread");
    asked
}

/// Amounts below zero and days without a figure, in every view that draws them.
#[test]
#[ignore = "needs a browser: make browser"]
fn what_is_below_zero_or_not_known_is_for_everyone() {
    let mut browser = Browser::start();
    let scene = fixed::scene();
    let of_days = |first: &str| scene.json(&["--from", first, "--to", "2026-01-20"]);
    let (mut said, last) = (of_days("2026-01-07"), of_days("2026-01-20"));
    let beta = said["earnings"].as_array_mut().expect("earnings");
    let beta = beta.iter_mut().find(|it| it["marketplace"] == "watched-1");
    let beta = beta.expect("Beta's");
    let days = beta["days"].as_object_mut().expect("days");
    for (day, amount) in [("2026-01-08", "-12.00"), ("2026-01-15", "-9.60")] {
        days[day]["amount"] = json!(amount);
    }
    for day in ["2026-01-11", "2026-01-12", "2026-01-13"] {
        days.remove(day);
    }
    let amounts = days.values().map(|it| it["amount"].as_str().expect("one"));
    let dollars: Amount = amounts.map(fixed::amount).sum();
    beta["amount"] = json!(dollars);
    let all = said["earned"].as_array_mut().expect("sums");
    let all = all.iter_mut().find(|it| it["unit"] == "USD");
    let all = all.expect("the dollars");
    // Gamma's are the estimate.
    let gamma = fixed::amount(all["estimated"].as_str().expect("one"));
    all["amount"] = json!(dollars + gamma);
    let report = serde_json::to_value(scene.coordinator.report()).expect("JSON");
    scene.host.set_coordinator(Some(Arc::new(move |_, path, _| {
        let answer = match path {
            "/v1/report" => &report,
            _ if path.contains("from=2026-01-07") => &said,
            _ => &last,
        };
        Ok((200, answer.clone()))
    })));
    let page = opened(&mut browser, &scene);
    for view in ["marketplaces", "days", "trend", "calendar"] {
        at(&mut browser, &address(&page, view, "earned", "14"));
        let is_there = "document.querySelector('#view .zero') !== null && \
                        document.querySelector('#view .gap') !== null";
        assert_eq!(browser.eval(is_there), true, "{view}");
        is_for_everyone(&mut browser, &format!("usage-below-{view}"));
    }
    assert_eq!(browser.complaints(), [""; 0]);
}

/// Each mark says what it is, to a pointer and to the arrow keys, and never outside of the window.
#[test]
#[ignore = "needs a browser: make browser"]
fn each_mark_is_reached_with_the_keys() {
    let mut browser = Browser::start();
    let scene = fixed::scene();
    let page = opened(&mut browser, &scene);
    for (view, width) in [
        ("days", 1280),
        ("trend", 320),
        ("timeline", 320),
        ("timeline", 1280),
    ] {
        browser.look_as(width, &[]);
        at(&mut browser, &address(&page, view, "hours", "14"));
        // By a key, so that the focus is one that is seen.
        browser.eval("document.querySelector('#view').focus()");
        while browser.eval("document.activeElement.matches('.chart')") != true {
            browser.press("Tab");
        }
        let tip = "(() => { const tip = document.activeElement.querySelector('.tip'); \
                   return tip.textContent; })()";
        let count = "document.activeElement.querySelectorAll('.spot').length";
        let count = browser.eval(count).as_u64().expect("a number");
        assert!(count > 10, "{view}");
        let last = browser.eval(tip);
        assert_ne!(last, "", "{view}: the latest is shown first");
        browser.press("Home");
        let mut seen = vec![browser.eval(tip)];
        assert_ne!(seen[0], last);
        for _ in 1..count {
            browser.press("ArrowRight");
            seen.push(browser.eval(tip));
            let fits = "(() => { const at = document.querySelector('.tip:not(:empty)')\
                        .getBoundingClientRect(); return at.left >= 0 && at.right <= innerWidth; })()";
            assert_eq!(
                browser.eval(fits),
                true,
                "{view} at {width}: {:?}",
                seen.last()
            );
        }
        assert_eq!(seen.last(), Some(&last), "{view}");
        assert!(seen.iter().all(|it| it != ""), "{view}");
        if view == "days" {
            let day = seen.iter().filter_map(|it| it.as_str());
            let day = day.filter(|it| it.starts_with("Friday 9 January 2026"));
            let day = day.collect::<String>();
            assert!(
                day.contains("Alpha 10.0 h") && day.contains("Not recorded for 7 h 0 min"),
                "{day}"
            );
            browser.picture("hint");
        }
        browser.press("Escape");
        assert_eq!(browser.eval(tip), "");
    }
}

/// An estimate is hatched in the browser as well, and what is reported is not.
#[test]
#[ignore = "needs a browser: make browser"]
fn an_estimate_is_hatched() {
    let mut browser = Browser::start();
    let scene = fixed::scene();
    let page = opened(&mut browser, &scene);
    let fills = |browser: &mut Browser, of: &str| {
        let script = format!(
            "[...new Set([...document.querySelectorAll('#view {of}')]\
             .map((it) => getComputedStyle(it).fill.startsWith('url(')))].join()"
        );
        browser.eval(&script)
    };
    for view in ["marketplaces", "days", "trend", "calendar"] {
        at(&mut browser, &address(&page, view, "earned", "14"));
        // Gamma is the only one without a hue that has dollars. Its sign in a table is plain.
        let drawn = match view {
            "trend" => ".bar rect",
            "calendar" => ".month rect",
            _ => ".chart rect.column",
        };
        assert_eq!(
            fills(&mut browser, &format!("{drawn}.hue-none")),
            "true",
            "{view}"
        );
        assert_eq!(
            fills(&mut browser, &format!("{drawn}.hue-1")),
            "false",
            "{view}"
        );
        // The pattern itself is there, or it would be seen as nothing.
        let there = "[...document.querySelectorAll('#view [fill^=url]')].every((it) => \
                     document.querySelector(it.getAttribute('fill').slice(4, -1)))";
        assert_eq!(browser.eval(there), true, "{view}");
    }
    // The line of a total with an estimate in it is dashed.
    at(&mut browser, &address(&page, "trend", "earned", "14"));
    let dashes = "[...document.querySelectorAll('.line')]\
                  .map((it) => getComputedStyle(it).strokeDasharray !== 'none').join()";
    assert_eq!(browser.eval(dashes), "false,true");
}

/// The file comes with scripts, which look first at who answers, and without them.
#[test]
#[ignore = "needs a browser: make browser"]
fn the_figures_can_be_kept_as_a_file() {
    for is_off in [false, true] {
        let mut browser = Browser::start();
        let scene = fixed::scene();
        let kept = temp::TempDir::new();
        let path = kept.path().display().to_string();
        let to = json!({ "behavior": "allow", "downloadPath": path });
        browser.call("Page.setDownloadBehavior", to);
        let off = json!({ "value": is_off });
        browser.call("Emulation.setScriptExecutionDisabled", off);
        let page = opened(&mut browser, &scene);
        browser.go(&address(&page, "days", "hours", "7"));
        shows(&mut browser, "days");
        if !is_off {
            browser.wait("window.htmx && document.readyState === 'complete'");
        }
        browser.click(".csv");
        let file = kept.path().join("hostmux-days-2026-01-14-2026-01-20.csv");
        let args = [
            "--from",
            "2026-01-14",
            "--to",
            "2026-01-20",
            "--by-day",
            "--csv",
        ];
        let table = scene.run(&[&["usage"], &args[..]].concat()).out;
        let begin = std::time::Instant::now();
        // The browser makes the file first and fills it then.
        while std::fs::read_to_string(&file).unwrap_or_default() != table {
            let there = std::fs::read_to_string(&file);
            assert!(
                begin.elapsed().as_secs() < 10,
                "scripts off: {is_off}: {there:?}"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        shows(&mut browser, "days");
    }
}

/// Every view, measure, period and day is reached without scripts.
#[test]
#[ignore = "needs a browser: make browser"]
fn the_views_work_without_scripts() {
    let mut browser = Browser::start();
    browser.call(
        "Emulation.setScriptExecutionDisabled",
        json!({ "value": true }),
    );
    let scene = fixed::scene();
    let _page = opened(&mut browser, &scene);
    browser.click(".switch a[href='/usage']");
    for view in VIEWS {
        browser.click(&format!("#tab-{view}"));
        shows(&mut browser, view);
        browser.picture(&format!("without-scripts-{view}"));
    }
    browser.click("#tile-earned");
    browser.wait("location.search.includes('measure=earned')");
    browser.click("#tab-calendar");
    shows(&mut browser, "calendar");
    browser.click("#day-2026-01-12");
    browser.wait("document.querySelector('#opened')?.innerText === 'Monday 12 January 2026'");
    browser.click(".switch a[href*='period=all']");
    browser.wait("document.querySelector('h1').innerText.includes('since')");
    assert_eq!(browser.eval("typeof htmx"), "undefined");
    // The hint is the browser's own.
    assert_eq!(
        browser.eval("document.querySelectorAll('.spot > title').length > 0"),
        true
    );
}

/// Hours without earnings, with the way to turn them on.
#[test]
#[ignore = "needs a browser: make browser"]
fn without_earnings_the_page_leads_to_them() {
    let mut browser = Browser::start();
    let scene = Scene::new(2);
    scene.go(7200);
    let page = opened(&mut browser, &scene);
    for (view, measure) in [
        ("marketplaces", "hours"),
        ("days", "earned"),
        ("payouts", "earned"),
    ] {
        at(&mut browser, &address(&page, view, measure, "7"));
        is_for_everyone(&mut browser, &format!("usage-off-{view}-{measure}"));
    }
    browser.click("#view form button");
    browser.wait("document.querySelector('h1').innerText.startsWith('Turn on earnings')");
    is_for_everyone(&mut browser, "usage-earnings-on");
}

/// Whoever has no session sees nothing of it.
#[test]
#[ignore = "needs a browser: make browser"]
fn without_the_session_the_page_is_refused() {
    let mut browser = Browser::start();
    let scene = fixed::scene();
    let page = opened(&mut browser, &scene);
    browser.call("Network.clearBrowserCookies", json!({}));
    browser.go(&address(&page, "days", "hours", "14"));
    browser.wait("document.readyState === 'complete' && document.querySelector('h1')");
    assert_eq!(
        browser.eval("document.querySelector('#view')"),
        serde_json::Value::Null
    );
    assert_eq!(
        browser.eval("document.body.innerText.includes('Beta')"),
        false
    );
}

const LASTS: &str = "[...document.querySelectorAll('.live .lasts')].map((it) => it.innerText)";
const CARD: &str = "document.querySelector('.live').innerText.replace(/\\s+/g, ' ').trim()";

/// The page before this scene with these limits, at the usage.
fn usage_of(browser: &mut Browser, scene: &Scene, limits: Limits) -> Page {
    let clock = scene.world.clock.clone();
    let page = Page::start_at(clock, &scene.host, fixed::kit(), true, limits);
    browser.go(&page.link);
    browser.click("button");
    browser.wait("document.querySelector('#page')?.dataset.screen === 'status'");
    at(browser, &address(&page, "marketplaces", "hours", "14"));
    page
}

/// A look that is good for longer than a test takes, so that there is one event and no other.
fn one_look() -> Limits {
    Limits {
        look: Duration::from_secs(600),
        ..limits()
    }
}

/// A hold is in the card and in the figures of today without a new page, and what the person has
/// open stays so.
#[test]
#[ignore = "needs a browser: make browser"]
fn the_usage_keeps_itself_current() {
    let mut browser = Browser::start();
    let scene = Scene::new(2);
    scene.go(3600);
    let page = usage_of(&mut browser, &scene, limits());
    let live = |time: &str| format!("{CARD}.startsWith('Live. Updated {time} UTC.')");
    browser.wait(&live("01:00:00"));
    is_for_everyone(&mut browser, "usage-live");
    at(&mut browser, &address(&page, "days", "hours", "14"));
    browser.wait(&live("01:00:00"));
    browser.eval(
        "window.isSame = true; document.querySelector('main summary').click(); \
         document.querySelector('.chart').focus()",
    );
    browser.press("End");
    let tip = "document.querySelector('.tip').innerText";
    let before = browser.eval(tip);
    assert_ne!(before, "");
    assert_eq!(browser.asked_for("/usage"), 2);
    notes_marks(&mut browser);
    scene.take("one", &[0]);
    browser.wait(&format!(
        "{CARD}.includes('GPU 0 Rented on Alpha 00:00:00')"
    ));
    // The other GPU is as it was, and has no mark.
    browser.wait("window.marked === 'Rented on Alpha'");
    // Nothing moves that nobody chose.
    assert_eq!(
        browser.eval("document.documentElement.dataset.moves"),
        json!(null)
    );
    // The hours grow with the time, and the count is the machine's.
    browser.eval(
        "new MutationObserver(() => { window.isMarked ||= !!document.querySelector(\
         '#tile-hours strong.changed'); }).observe(document.body, { subtree: true, \
         attributes: true, childList: true })",
    );
    scene.go(1800);
    browser.wait(&format!("{LASTS}.join() === '00:30:00,01:30:00'"));
    browser.wait("document.querySelector('#tile-hours strong').innerText === '0.5 h of 3.0 h'");
    browser.wait("window.isMarked");
    browser.wait(&format!("{tip} && {tip} !== {before}"));
    for what in [
        "window.isSame",
        "document.querySelector('main details').open",
        "document.activeElement.matches('.chart')",
        "!!document.querySelector('.chart .spot.on')",
    ] {
        assert_eq!(browser.eval(what), true, "{what}");
    }
    browser.wait("!document.querySelector('.changed')");
    scene.world.clock.advance(Duration::from_secs(86_400));
    browser.wait(&format!("{LASTS}.join() === '1 d 00:30:00,1 d 01:30:00'"));
    assert_eq!(browser.complaints(), [""; 0]);
}

/// Between two events the page counts by itself. Without one for a while it stops, and shows what
/// was so when the machine was seen last.
#[test]
#[ignore = "needs a browser: make browser"]
fn the_card_counts_only_as_long_as_it_may() {
    let mut browser = Browser::start();
    let scene = Scene::new(1);
    scene.go(3600);
    let _page = usage_of(&mut browser, &scene, one_look());
    // The event says how long it was by then, and that is more if the page was slow to come.
    browser.wait(&format!("{CARD}.startsWith('Live.')"));
    let lasts = |browser: &mut Browser| {
        let text = browser.eval(&format!("{LASTS}[0]"));
        text.as_str().expect("a count").to_owned()
    };
    let first = lasts(&mut browser);
    assert!(("01:00:00".."01:00:30").contains(&&*first), "{first}");
    browser.wait(&format!("{LASTS}[0] > '{first}'"));
    browser.sleep(15);
    let old = "This is how it was at 2026-01-01T01:00:00Z. It is not kept current now.";
    browser.wait(&format!("{CARD}.startsWith('{old}')"));
    let stands = lasts(&mut browser);
    assert!(("01:00:00"..=&*first).contains(&&*stands), "{stands}");
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(lasts(&mut browser), stands);
    is_for_everyone(&mut browser, "usage-live-old");
}

/// From here on the page's clock of the day runs so many times faster.
fn runs_faster(browser: &mut Browser, times: u32) {
    browser.eval(&format!(
        "(() => {{ const real = Date.now.bind(Date); const from = real(); \
         Date.now = () => from + (real() - from) * {times}; }})()"
    ));
}

/// Keeps in `window.marked` what was marked in the card. A mark is there for a moment only.
fn notes_marks(browser: &mut Browser) {
    browser.eval(
        "new MutationObserver(() => { window.marked = \
         [...document.querySelectorAll('.live .changed')].map((it) => it.innerText).join() \
         || window.marked; }).observe(document.body, \
         { subtree: true, attributes: true, childList: true })",
    );
}

/// Counts in `window.stood` how often the page left the card as not live after a change, for
/// however short. What a script puts right in the same go is never seen by anybody.
fn counts_what_is_not_live(browser: &mut Browser) {
    browser.wait(&format!("{CARD}.startsWith('Live.')"));
    browser.eval(&format!(
        "(() => {{ window.stood = 0; const after = new MessageChannel(); \
         after.port1.onmessage = () => {{ window.stood += !{CARD}.startsWith('Live.'); \
         (window.counts ??= []).push({LASTS}[0]); }}; \
         new MutationObserver(() => after.port2.postMessage(0)).observe(document.body, \
         {{ subtree: true, childList: true, characterData: true }}); }})()"
    ));
}

/// Another view goes on from the last event, and never shows the older count that it was drawn
/// with. There is no second event here that could put it right.
#[test]
#[ignore = "needs a browser: make browser"]
fn another_view_does_not_stop_the_card() {
    let mut browser = Browser::start();
    let scene = Scene::new(1);
    scene.go(3600);
    let _page = usage_of(&mut browser, &scene, one_look());
    counts_what_is_not_live(&mut browser);
    browser.wait(&format!("{LASTS}[0] >= '01:00:01'"));
    let before = browser.eval(&format!("{LASTS}[0]"));
    browser.click("#tab-days");
    shows(&mut browser, "days");
    browser.wait(&format!("{LASTS}[0] > {before}"));
    assert_eq!(browser.eval("window.stood"), 0);
    let counts = browser.eval("window.counts");
    let counts = counts.as_array().expect("a list").iter();
    let counts: Vec<_> = counts.map(|it| it.as_str().expect("a count")).collect();
    assert!(counts.is_sorted(), "{counts:?}");
}

/// The card goes on over each redrawing, and does not wait for the next event.
#[test]
#[ignore = "needs a browser: make browser"]
fn a_redrawing_does_not_stop_the_card() {
    let mut browser = Browser::start();
    let scene = Scene::new(1);
    scene.go(3600);
    let slow = Limits {
        look: Duration::from_secs(1),
        ..limits()
    };
    let _page = usage_of(&mut browser, &scene, slow);
    counts_what_is_not_live(&mut browser);
    scene.take("one", &[0]);
    browser.wait(&format!("{CARD}.includes('Rented on Alpha')"));
    // Each look finds something else now, for longer than one drawing may take. Each is drawn in
    // time, so none of them is late.
    runs_faster(&mut browser, 2);
    for minute in 1..=8 {
        scene.world.clock.advance(Duration::from_secs(60));
        browser.wait(&format!(
            "{CARD}.startsWith('Live. Updated 01:0{minute}:00 UTC.')"
        ));
    }
    assert_eq!(browser.eval("window.stood"), 0);
}

/// What was taken back while its drawing hangs is no news. The page is right as it is.
#[test]
#[ignore = "needs a browser: make browser"]
fn a_change_that_was_undone_is_not_waited_for() {
    let mut browser = Browser::start();
    let scene = Scene::new(1);
    scene.go(3600);
    let _page = usage_of(&mut browser, &scene, limits());
    counts_what_is_not_live(&mut browser);
    let held = json!({ "patterns": [{ "urlPattern": "*/usage?*" }] });
    browser.call("Fetch.enable", held);
    let from = browser.events.len();
    let hold = scene.take("one", &[0]);
    let request = browser.paused(from, "/usage");
    scene.release(&hold);
    // The page has heard of it once its count is that of the GPU since then.
    browser.wait(&format!("{LASTS}[0] < '00:01:00'"));
    // Longer than a drawing may take. Between two events there can be some seconds.
    runs_faster(&mut browser, 2);
    std::thread::sleep(Duration::from_millis(6500));
    assert_eq!(browser.eval("window.stood"), 0);
    browser.call("Fetch.continueRequest", json!({ "requestId": request }));
    browser.call("Fetch.disable", json!({}));
}

/// After something was lost, a view that is opened is not live before hostmux says something new.
#[test]
#[ignore = "needs a browser: make browser"]
fn a_view_after_a_loss_waits_for_news() {
    let mut browser = Browser::start();
    let scene = Scene::new(1);
    scene.go(3600);
    let _page = usage_of(&mut browser, &scene, one_look());
    browser.wait(&format!("{CARD}.startsWith('Live.')"));
    // However long this takes, the last event is not too old to go on from.
    browser
        .eval("[Date, performance].forEach((it) => { const at = it.now(); it.now = () => at; })");
    browser.cut_off(true);
    browser.click("#tab-days");
    browser.wait("document.querySelector('#trouble').innerText.includes('does not answer')");
    browser.cut_off(false);
    browser.click("#tab-days");
    shows(&mut browser, "days");
    assert_eq!(browser.eval(&format!("{CARD}.startsWith('As of')")), true);
}

/// Once the page knows of something else, the old card is live no longer than a drawing may take.
#[test]
#[ignore = "needs a browser: make browser"]
fn a_drawing_that_does_not_come_ends_live() {
    let mut browser = Browser::start();
    let scene = Scene::new(1);
    scene.go(3600);
    let _page = usage_of(&mut browser, &scene, limits());
    browser.wait(&format!("{CARD}.startsWith('Live.')"));
    let held = json!({ "patterns": [{ "urlPattern": "*/usage?*" }] });
    browser.call("Fetch.enable", held);
    let from = browser.events.len();
    scene.take("one", &[0]);
    let request = browser.paused(from, "/usage");
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(browser.eval(&format!("{CARD}.startsWith('Live.')")), true);
    // Events go on to come, so it is not their silence that ends it.
    runs_faster(&mut browser, 5);
    browser.wait(&format!(
        "{CARD} === 'This is how it was at 2026-01-01T01:00:00Z. It is not kept current now. \
         GPU 0 Idle 01:00:00'"
    ));
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(
        browser.eval(&format!("{CARD}.startsWith('This is how')")),
        true
    );
    browser.call("Fetch.continueRequest", json!({ "requestId": request }));
    browser.call("Fetch.disable", json!({}));
    browser.wait(&format!("{CARD}.startsWith('Live.')"));
    browser.wait(&format!("{CARD}.includes('Rented on Alpha')"));
}

/// Whoever hears the page is told of a hint again only if its words are other ones.
#[test]
#[ignore = "needs a browser: make browser"]
fn an_open_hint_is_not_said_again() {
    let mut browser = Browser::start();
    let scene = Scene::new(1);
    scene.go(3600);
    let page = usage_of(&mut browser, &scene, limits());
    at(&mut browser, &address(&page, "days", "hours", "14"));
    browser.wait(&format!("{CARD}.startsWith('Live.')"));
    browser.eval("document.querySelector('.chart').focus()");
    // Nothing was recorded on the first day, and that stays so. Today grows.
    for (key, is_same, hours) in [("Home", true, 2), ("End", false, 3)] {
        browser.press(key);
        let tip = "document.querySelector('.tip').innerText";
        let before = browser.eval(tip);
        assert_ne!(before, "");
        browser.eval(
            "window.said = []; window.sees?.disconnect(); window.sees = new MutationObserver(() \
             => window.said.push(document.querySelector('.tip').textContent)); \
             window.sees.observe(document.querySelector('.tip'), \
             { childList: true, characterData: true, subtree: true })",
        );
        scene.go(3600);
        // It was drawn again with the hours of now, and nothing is to come.
        browser.wait(&format!(
            "document.querySelector('#tile-hours strong').innerText.endsWith('of {hours}.0 h') \
             && {CARD}.startsWith('Live. Updated 0{hours}:00:00 UTC.')"
        ));
        assert_eq!(browser.eval(tip) == before, is_same);
        let said = browser.eval("window.said");
        let said = said.as_array().expect("a list");
        assert_eq!(said.is_empty(), is_same, "{said:?}");
        assert!(said.iter().all(|it| it != ""), "{said:?}");
    }
}

/// A count belongs to the holds that it was told of.
#[test]
#[ignore = "needs a browser: make browser"]
fn no_count_is_put_on_other_holds() {
    let mut browser = Browser::start();
    let scene = Scene::new(1);
    scene.go(3600);
    let _page = usage_of(&mut browser, &scene, one_look());
    browser.wait(&format!("{LASTS}[0] >= '01:00:02'"));
    browser.eval(
        "document.querySelector('#page').dataset.seen = 'other'; \
         document.querySelector('.live .lasts').textContent = '00:00:07'",
    );
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(browser.eval(&format!("{LASTS}[0]")), "00:00:07");
}

/// Before the first event the card says of when it is, and counts nothing.
#[test]
#[ignore = "needs a browser: make browser"]
fn before_the_first_event_nothing_is_live() {
    let mut browser = Browser::start();
    let scene = Scene::new(1);
    scene.go(3600);
    let page = usage_of(&mut browser, &scene, limits());
    let held = json!({ "patterns": [{ "urlPattern": "*/live*" }] });
    browser.call("Fetch.enable", held);
    let from = browser.events.len();
    at(&mut browser, &address(&page, "days", "hours", "14"));
    let request = browser.paused(from, "/live");
    std::thread::sleep(Duration::from_millis(2500));
    let card = "As of 01:00:00 UTC. GPU 0 Idle 01:00:00";
    assert_eq!(browser.eval(CARD), card);
    browser.sleep(15);
    browser.wait(&format!("{CARD}.includes('It is not kept current now')"));
    browser.call("Fetch.continueRequest", json!({ "requestId": request }));
    browser.wait(&format!("{CARD}.startsWith('Live.')"));
}

/// Without the coordinator the figures stay, and the card says since when nobody knows and why.
#[test]
#[ignore = "needs a browser: make browser"]
fn without_the_coordinator_the_card_stands_still() {
    let mut browser = Browser::start();
    let mut scene = Scene::new(1);
    scene.take("one", &[0]);
    scene.go(3600);
    let _page = usage_of(&mut browser, &scene, limits());
    browser.wait(&format!("{CARD}.startsWith('Live.')"));
    let hours = "document.querySelector('#tile-hours strong').innerText";
    let before = browser.eval(hours);
    scene.host.set_coordinator(None);
    browser.wait(&format!(
        "{CARD}.startsWith('This is how it was at 2026-01-01T01:00:00Z. ')"
    ));
    scene.world.clock.advance(Duration::from_secs(600));
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(browser.eval(&format!("{LASTS}[0]")), "01:00:00");
    assert_eq!(browser.eval(hours), before);
    assert_eq!(browser.eval(&format!("{CARD}.includes('Live')")), false);
    is_for_everyone(&mut browser, "usage-live-down");
    scene.restart(Duration::from_secs(600));
    browser.wait(&format!(
        "{CARD} === 'Live. Updated 01:20:00 UTC. GPU 0 Rented on Alpha 01:20:00'"
    ));
}

/// A page that found no coordinator is drawn as soon as there is one.
#[test]
#[ignore = "needs a browser: make browser"]
fn a_usage_that_was_silent_comes_by_itself() {
    let mut browser = Browser::start();
    let scene = Scene::new(1);
    scene.go(3600);
    scene.host.set_coordinator(None);
    let _page = usage_of(&mut browser, &scene, limits());
    browser.wait("document.querySelector('h1').innerText === 'The usage cannot be shown'");
    scene.serve();
    browser.wait(&format!("{CARD}.startsWith('Live.')"));
}

/// A stream that is cut off stops the card, and the page is drawn again once it is back.
#[test]
#[ignore = "needs a browser: make browser"]
fn a_usage_that_was_cut_off_comes_back() {
    let mut browser = Browser::start();
    let scene = Scene::new(1);
    scene.go(3600);
    let short = Limits {
        stream: Duration::from_millis(500),
        ..limits()
    };
    let _page = usage_of(&mut browser, &scene, short);
    browser.wait(&format!("{CARD}.startsWith('Live.')"));
    browser.cut_off(true);
    browser.wait(&format!(
        "{CARD}.startsWith('This is how it was at 2026-01-01T01:00:00Z. It is not kept')"
    ));
    scene.take("one", &[0]);
    scene.go(60);
    browser.cut_off(false);
    browser.wait(&format!(
        "{CARD} === 'Live. Updated 01:01:00 UTC. GPU 0 Rented on Alpha 00:01:00'"
    ));
    assert_eq!(
        browser.eval("document.querySelector('#trouble').innerText"),
        ""
    );
}

/// What the page says of something that the person did is not wiped away by an event.
#[test]
#[ignore = "needs a browser: make browser"]
fn a_message_stays_while_the_page_keeps_itself_current() {
    let mut browser = Browser::start();
    let scene = Scene::new(1);
    scene.go(3600);
    let _page = usage_of(&mut browser, &scene, limits());
    browser.wait(&format!("{CARD}.startsWith('Live.')"));
    browser.eval("document.querySelector('.csv').setAttribute('href', '/usage/none.csv')");
    browser.click(".csv");
    let says = "document.querySelector('#trouble').innerText.includes('no such file')";
    browser.wait(says);
    scene.take("one", &[0]);
    browser.wait(&format!("{CARD}.includes('Rented on Alpha')"));
    assert_eq!(browser.eval(says), true);
}

/// The names of what moves now, without what only marks a figure.
const MOVES: &str = "[...new Set(document.getAnimations().map((it) => it.animationName))]\
                     .filter((it) => it !== 'changed').sort().join()";

/// Goes to another view or measure with everything so slow that it can be seen.
fn slowly(browser: &mut Browser, rate: f64) {
    browser.call("Animation.enable", json!({}));
    browser.call("Animation.setPlaybackRate", json!({ "playbackRate": rate }));
}

/// Each switch of view and of measure moves what it brings, once.
#[test]
#[ignore = "needs a browser: make browser"]
fn a_switch_moves_once() {
    let mut browser = Browser::start();
    let scene = fixed::scene();
    let page = opened(&mut browser, &scene);
    slowly(&mut browser, 0.01);
    at(&mut browser, &address(&page, "marketplaces", "hours", "14"));
    // To load a page is no switch.
    assert_eq!(browser.eval(MOVES), "");
    for (to, expected) in [
        ("#tab-days", "appears,rises,slides"),
        ("#tile-earned", "rises"),
        ("#tab-trend", "appears,goes-on,slides"),
        ("#tile-hours", "goes-on"),
        ("#tab-timeline", "appears,goes-on,slides"),
        ("#tab-marketplaces", "appears,rises,slides,widens"),
        ("#period-7", "rises,widens"),
        ("#tab-calendar", "appears,goes-on,slides,widens"),
        ("#tab-payouts", "appears,slides"),
    ] {
        browser.click(to);
        browser.wait(&format!(
            "{MOVES} !== '' && document.querySelector('#view')"
        ));
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(browser.eval(MOVES), expected, "{to}");
        assert_eq!(
            browser.eval(
                "document.getAnimations().every((it) => it.effect.getTiming().iterations === 1)"
            ),
            true
        );
        browser.eval("document.getAnimations().forEach((it) => it.finish())");
        browser.wait("document.documentElement.dataset.moves === undefined");
        assert_eq!(browser.eval(MOVES), "", "{to}");
    }
    assert_eq!(browser.complaints(), [""; 0]);
}

/// Whoever wants no motion gets none, and all of the page at once.
#[test]
#[ignore = "needs a browser: make browser"]
fn without_motion_nothing_moves() {
    let mut browser = Browser::start();
    let scene = Scene::new(1);
    scene.go(3600);
    let page = opened(&mut browser, &scene);
    browser.look_as(1280, &[("prefers-reduced-motion", "reduce")]);
    slowly(&mut browser, 0.05);
    at(&mut browser, &address(&page, "marketplaces", "hours", "14"));
    // Whatever began would be seen, even if it had ended since.
    browser.eval(
        "window.began = 0; for (const it of ['animationstart', 'transitionrun']) \
         document.addEventListener(it, () => { window.began += 1; })",
    );
    for to in ["days", "trend", "timeline", "calendar", "payouts"] {
        browser.click(&format!("#tab-{to}"));
        shows(&mut browser, to);
        assert_eq!(browser.eval("document.getAnimations().length"), 0, "{to}");
    }
    notes_marks(&mut browser);
    scene.take("one", &[0]);
    browser.wait("window.marked");
    assert_eq!(browser.eval("document.getAnimations().length"), 0);
    browser.wait("!document.querySelector('.changed')");
    assert_eq!(browser.eval("window.began"), 0);
}

/// A second switch before the first one is over leaves the second one's page, whole and still.
#[test]
#[ignore = "needs a browser: make browser"]
fn a_switch_can_be_interrupted() {
    let mut browser = Browser::start();
    let scene = fixed::scene();
    let page = opened(&mut browser, &scene);
    slowly(&mut browser, 0.01);
    at(&mut browser, &address(&page, "marketplaces", "hours", "14"));
    browser.click("#tab-days");
    browser.wait(&format!("{MOVES} === 'appears,rises,slides'"));
    browser.click("#tab-trend");
    shows(&mut browser, "trend");
    browser.wait(&format!("{MOVES} === 'appears,goes-on,slides'"));
    // The first one's end does not end the second one.
    browser.eval("document.querySelector('#view').getAnimations().forEach((it) => it.finish())");
    assert_eq!(
        browser.eval("document.documentElement.dataset.moves"),
        "view"
    );
    browser.eval("document.getAnimations().forEach((it) => it.finish())");
    browser.wait("document.documentElement.dataset.moves === undefined");
    let still = "getComputedStyle(document.querySelector('#view')).opacity === '1' \
                 && document.querySelectorAll('#view').length === 1 \
                 && !document.getAnimations().length";
    assert_eq!(browser.eval(still), true);
    shows(&mut browser, "trend");
}
