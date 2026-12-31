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

use browser::{Browser, is_for_everyone};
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
    assert_eq!(browser.eval(&format!("{stops}.length")), 1);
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
    let page = opened(&mut browser, &scene);
    at(&mut browser, &address(&page, "days", "hours", "14"));
    scene.host.set_coordinator(None);
    // What the page knew is forgotten after a moment.
    std::thread::sleep(limits().look + std::time::Duration::from_millis(50));
    browser.click(".csv");
    browser.wait("document.querySelector('#trouble').innerText.includes('no such file')");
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
