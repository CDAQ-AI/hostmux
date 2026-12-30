//! The page in a real browser, on a simulated machine. `make browser` runs these, and so does a
//! job of its own in CI. `make check` lists them as ignored, because it needs no browser.

#[path = "support/browser.rs"]
#[allow(dead_code)]
mod browser;
#[path = "support/page.rs"]
#[allow(dead_code)]
mod page;
#[path = "support/served.rs"]
#[allow(dead_code)]
mod served;
#[path = "support/setup.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/temp.rs"]
#[allow(dead_code)]
mod temp;
#[path = "support/world.rs"]
#[allow(dead_code)]
mod world;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use browser::{Browser, to_base64};
use hostmux::adapter::Scope;
use hostmux::coordinator::Coordinator;
use hostmux::coordinator::drift::{Finding, SURE};
use hostmux::engine::simulated::{Fault, SimulatedHost};
use hostmux::local::client::Silence;
use hostmux::threads;
use hostmux::ui::Ended;
use page::{Page, limits};
use serde_json::json;
use support::{KEY, host, kit};
use world::{World, cdaq};

/// Opens the link in the browser as a host does.
fn opened(browser: &mut Browser, machine: &SimulatedHost) -> Page {
    let page = Page::start(machine, kit(false), true, limits());
    browser.go(&page.link);
    browser.click("button");
    at(browser, "/", "found");
    page
}

/// Waits for a screen at its own path.
#[track_caller]
fn at(browser: &mut Browser, path: &str, screen: &str) {
    browser.wait(&format!(
        "location.pathname === '{path}' && document.querySelector('#page').dataset.screen === \
         '{screen}' && document.readyState === 'complete' && !document.querySelector('.next:disabled')"
    ));
}

/// Answers every question with a mouse and keys, up to the plan. `sees` is called at each one.
fn answer(browser: &mut Browser, mut sees: impl FnMut(&mut Browser, &str)) {
    sees(browser, "1-found");
    browser.click("a.next");
    at(browser, "/marketplaces", "marketplaces");
    if browser.eval("document.querySelector('[name=\"of:alpha\"]').checked") != true {
        browser.click("[name='of:alpha']");
    }
    sees(browser, "2-marketplaces");
    browser.click(".next");
    at(browser, "/price", "price");
    sees(browser, "3-price");
    browser.click("[name='listing:alpha'][value='create']");
    // A date field has parts of its own to type into.
    browser.eval(
        "document.querySelector('[name=\"commitment:alpha:end_date\"]').value = '2027-03-01'",
    );
    browser.type_into("[name='commitment:alpha:minimum_bid']", "0.10");
    browser.type_into("[name='price:0']", "0.42");
    browser.click(".next");
    at(browser, "/priority", "priority");
    sees(browser, "4-priority");
    browser.click(".next");
    at(browser, "/last", "last");
    sees(browser, "5-last");
    browser.click(".next");
    at(browser, "/keys", "keys");
    sees(browser, "6-keys");
    browser.type_into("[name='key:alpha:main']", KEY);
    browser.click(".next");
    at(browser, "/review", "review");
    sees(browser, "7-review");
}

fn say_yes(browser: &mut Browser) {
    browser.click("[name='risk:alpha-reliability']");
    browser.type_into("[name='yes']", "yes");
    browser.click(".next");
}

#[test]
#[ignore = "needs a browser: make browser"]
fn a_host_sets_the_machine_up() {
    let mut browser = Browser::start();
    let machine = host();
    let page = opened(&mut browser, &machine);
    browser.eval("window.isSame = true");
    answer(&mut browser, |browser, name| browser.picture(name));
    say_yes(&mut browser);
    at(&mut browser, "/run", "ended");
    browser.picture("8-ended");
    assert_eq!(
        browser.eval("document.querySelector('h1').innerText"),
        "This machine is set up"
    );
    let by_hand = host();
    support::run(&by_hand, &kit(false), support::SETUP);
    support::assert_same(&machine.content(), &by_hand.content(), "by the browser");
    let own = format!("http://{}/", page.address);
    let requests = browser.requests();
    assert!(requests.len() > 10);
    let strange: Vec<_> = requests.iter().filter(|it| !it.starts_with(&own)).collect();
    // The browser's own drawing in a field for a date is no request to anybody.
    let is_nobodys = |it: &&String| *it == "about:blank" || it.starts_with("data:");
    assert!(strange.iter().all(is_nobodys), "{strange:?}");
    assert_eq!(browser.complaints(), [""; 0]);
}

/// What a person who cannot see the page, or not well, needs of it. It gives what is wrong.
const FAULTS: &str = r#"(() => {
  const faults = [];
  const seen = (e) => e.checkVisibility({ visibilityProperty: true }) && e.getClientRects().length;
  const name = (e) => `${e.tagName.toLowerCase()}#${e.id}.${e.className} "${(e.innerText ?? "").slice(0, 30)}"`;
  const all = (what) => [...document.querySelectorAll(what)].filter(seen);

  if (document.documentElement.lang !== "en") faults.push("no language");
  if (!document.title) faults.push("no title");
  if (all("h1").length !== 1) faults.push("not one h1");
  if (all("main").length !== 1) faults.push("not one main");
  let level = 0;
  for (const h of all("main h1, main h2, main h3")) {
    if (+h.tagName[1] > level + 1) faults.push(`${name(h)} skips a level`);
    level = +h.tagName[1];
  }
  const ids = [...document.querySelectorAll("[id]")].map((e) => e.id);
  for (const id of new Set(ids)) if (ids.filter((it) => it === id).length > 1) faults.push(`two #${id}`);
  for (const e of document.querySelectorAll("[aria-describedby], [aria-labelledby], label[for]")) {
    for (const at of ["aria-describedby", "aria-labelledby", "for"]) {
      for (const id of (e.getAttribute(at) ?? "").split(" ").filter(Boolean)) {
        if (!document.getElementById(id)) faults.push(`${at}=${id} leads nowhere`);
      }
    }
  }
  for (const e of document.querySelectorAll("a[href^='#']")) {
    if (!document.querySelector(e.getAttribute("href"))) faults.push(`${name(e)} leads nowhere`);
  }
  for (const e of all("input:not([type=hidden])")) {
    if (![...e.labels].some((l) => l.innerText.trim())) faults.push(`${e.name} has no label`);
  }
  for (const e of all("a, button, summary")) {
    if (!e.innerText.trim()) faults.push(`${name(e)} has no name`);
  }
  for (const e of all("img")) if (!e.hasAttribute("alt")) faults.push("a picture without a text");
  for (const e of all("svg")) {
    const isNamed = e.closest("svg[role=img][aria-label]");
    if (!isNamed && !e.closest("svg[aria-hidden=true]")) faults.push("a drawing that is read out");
  }
  // One drawing of the two, for light or for dark.
  const isDark = matchMedia("(prefers-color-scheme: dark)").matches;
  const drawn = [...document.querySelectorAll(".credit g[class]")].filter((e) => e.getBBox().width);
  const shown = drawn.map((e) => getComputedStyle(e).display !== "none" && e.getAttribute("class"));
  if (shown.filter(Boolean).join() !== (isDark ? "on-dark" : "on-light")) faults.push(`credit: ${shown}`);

  // WCAG 2.5.8: 24 by 24 pixels, but for a link within a text.
  for (const e of all("a, button, summary, input:not([type=hidden])")) {
    const box = (e.closest("label") ?? e).getBoundingClientRect();
    const isInText = e.tagName === "A" && getComputedStyle(e).display === "inline";
    if (!isInText && (box.width < 24 || box.height < 24)) faults.push(`${name(e)} is small`);
  }

  // WCAG 1.4.3 and 1.4.11.
  const numbers = (color) => {
    const [r, g, b, a = 1] = color.match(/[\d.]+/g).map(Number);
    return [r, g, b, a];
  };
  const light = ([r, g, b]) => {
    const [x, y, z] = [r, g, b].map((v) => {
      v /= 255;
      return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126 * x + 0.7152 * y + 0.0722 * z;
  };
  const contrast = (one, other) => {
    const [a, b] = [light(one), light(other)].sort((x, y) => y - x);
    return (a + 0.05) / (b + 0.05);
  };
  const behind = (e) => {
    for (; e; e = e.parentElement) {
      const color = numbers(getComputedStyle(e).backgroundColor);
      if (color[3] > 0) return color;
    }
    return [255, 255, 255, 1];
  };
  const isStrict = matchMedia("(prefers-contrast: more)").matches;
  for (const e of all("body *")) {
    const hasText = [...e.childNodes].some((n) => n.nodeType === 3 && n.data.trim());
    if (!hasText || e.closest(".unseen")) continue;
    const found = contrast(numbers(getComputedStyle(e).color), behind(e));
    if (found < (isStrict ? 7 : 4.5)) faults.push(`${name(e)}: contrast ${found.toFixed(2)}`);
  }
  for (const e of all(".input input, button, .button")) {
    const found = contrast(numbers(getComputedStyle(e).borderTopColor), behind(e.parentElement));
    if (found < 3) faults.push(`${name(e)}: edge ${found.toFixed(2)}`);
  }

  // WCAG 1.4.10: nothing to scroll sideways.
  if (document.documentElement.scrollWidth > innerWidth) faults.push(`${document.documentElement.scrollWidth} wide`);
  return faults;
})()"#;

const LOOKS: [(&str, &[(&str, &str)]); 4] = [
    (
        "light",
        &[
            ("prefers-color-scheme", "light"),
            ("prefers-contrast", "no-preference"),
        ],
    ),
    (
        "dark",
        &[
            ("prefers-color-scheme", "dark"),
            ("prefers-contrast", "no-preference"),
        ],
    ),
    (
        "light-contrast",
        &[
            ("prefers-color-scheme", "light"),
            ("prefers-contrast", "more"),
        ],
    ),
    (
        "dark-contrast",
        &[
            ("prefers-color-scheme", "dark"),
            ("prefers-contrast", "more"),
        ],
    ),
];

/// Looks at the page as it is now in each scheme and at each width.
#[track_caller]
fn is_for_everyone(browser: &mut Browser, name: &str) {
    for (look, media) in LOOKS {
        // The narrowest that WCAG asks for, a phone, a tablet, and a desk.
        for width in [320, 390, 768, 1280] {
            browser.look_as(width, media);
            let faults = browser.eval(FAULTS);
            assert_eq!(faults, serde_json::json!([]), "{name}, {look}, {width}");
            if [390, 1280].contains(&width) {
                browser.picture(&format!("{name}-{look}-{width}"));
            }
        }
    }
    browser.look_as(1280, LOOKS[0].1);
}

#[test]
#[ignore = "needs a browser: make browser"]
fn every_screen_is_for_everyone() {
    let mut browser = Browser::start();
    let machine = host();
    let page = Page::start(&machine, kit(false), true, limits());
    browser.go(&page.link);
    is_for_everyone(&mut browser, "0-open");
    // What looks for faults finds one of each kind.
    let planted = browser.eval(
        "(() => { const m = document.querySelector('main'); m.innerHTML = '<h3 id=main>a</h3>\
         <button>b</button><input name=c><a href=\"#none\">d</a><p>e</p><button></button>'; \
         m.querySelector('p').style.color = '#aaa'; const b = m.querySelector('button').style; \
         b.minHeight = b.height = b.width = '9px'; b.padding = 0; m.style.minWidth = '4000px'; })()",
    );
    assert!(planted.is_null());
    let found = browser.eval(FAULTS).to_string();
    for fault in [
        "not one h1",
        "skips a level",
        "two #main",
        "leads nowhere",
        "c has no label",
        "has no name",
        "is small",
        "contrast 2.",
        "wide",
    ] {
        assert!(found.contains(fault), "{fault}: {found}");
    }
    browser.go(&page.link);
    browser.click("button");
    at(&mut browser, "/", "found");
    answer(&mut browser, |browser, name| {
        browser.eval("document.querySelectorAll('details').forEach((it) => { it.open = true })");
        is_for_everyone(browser, name);
        browser.eval("document.querySelectorAll('details').forEach((it) => { it.open = false })");
        // The same with what is wrong. What is asked for next leaves none out.
        if ["3-price", "7-review"].contains(&name) {
            if name == "3-price" {
                browser.click("[name='listing:alpha'][value='create']");
            }
            browser.click(".next");
            browser.wait("document.activeElement.id === 'problem'");
            is_for_everyone(browser, &format!("{name}-wrong"));
        }
    });
    machine.set_fault(8, Fault::FailsBefore);
    say_yes(&mut browser);
    at(&mut browser, "/run", "ended");
    is_for_everyone(&mut browser, "8-stopped");
    machine.restart();
    browser.go(&format!("http://{}/review", page.address));
    say_yes(&mut browser);
    at(&mut browser, "/run", "ended");
    is_for_everyone(&mut browser, "9-ended");
    for path in ["licences", "nothing", ""] {
        browser.go(&format!("http://{}/{path}", page.address));
        is_for_everyone(&mut browser, &format!("10-{path}"));
    }
}

/// With scripts switched off, the browser itself sends each form and loads each page.
#[test]
#[ignore = "needs a browser: make browser"]
fn a_host_without_scripts_sets_the_machine_up() {
    let mut browser = Browser::start();
    let off = serde_json::json!({ "value": true });
    browser.call("Emulation.setScriptExecutionDisabled", off);
    let machine = host();
    let _page = opened(&mut browser, &machine);
    answer(&mut browser, |_, _| ());
    say_yes(&mut browser);
    at(&mut browser, "/run", "ended");
    assert_eq!(browser.eval("typeof htmx"), "undefined");
    assert_eq!(
        browser.eval("document.querySelector('h1').innerText"),
        "This machine is set up"
    );
}

/// Setup goes on without the page, and the page shows it again, in another tab as well.
#[test]
#[ignore = "needs a browser: make browser"]
fn a_page_that_was_closed_shows_the_run_again() {
    let mut browser = Browser::start();
    let machine = host();
    let page = opened(&mut browser, &machine);
    answer(&mut browser, |_, _| ());
    // The run stands still in the middle until the test lets it go on.
    let (go_on, waits) = std::sync::mpsc::channel::<()>();
    let count = machine.calls().len();
    machine.before_call(count + 12, move |_| {
        let _ = waits.recv();
    });
    say_yes(&mut browser);
    at(&mut browser, "/run", "run");
    browser.wait("document.querySelector('.progress .done') && document.querySelector('.now')");
    // The step's first sentence. The rest of it was in the plan. The page can have been made at a
    // step before that.
    browser
        .wait("document.querySelector('h1').innerText === \"Install the coordinator's service\"");
    browser.eval("window.isSame = true");
    is_for_everyone(&mut browser, "8-running");
    // It is asked for again without a new page.
    thread::sleep(Duration::from_millis(2500));
    assert_eq!(browser.eval("window.isSame"), true);
    let polls = browser
        .requests()
        .iter()
        .filter(|it| it.ends_with("/run"))
        .count();
    assert!((2..=12).contains(&polls), "{polls} times");
    browser.close_tab();
    browser.new_tab();
    // Any page leads to the run while it goes on.
    browser.go(&format!("http://{}/run", page.address));
    at(&mut browser, "/run", "run");
    assert!(
        browser
            .eval("document.querySelectorAll('.progress .done').length")
            .as_u64()
            > Some(0)
    );
    drop(go_on);
    browser.wait("document.querySelector('#page').dataset.screen === 'ended'");
    assert_eq!(
        browser.eval("document.querySelector('h1').innerText"),
        "This machine is set up"
    );
    // Whoever hears the page hears that it is over.
    assert_eq!(browser.eval("document.activeElement.id"), "headline");
    let polls = browser.requests().len();
    thread::sleep(Duration::from_millis(1500));
    browser.eval("1");
    assert_eq!(
        browser.requests().len(),
        polls,
        "it is asked for after its end"
    );
}

/// Everything can be done with keys alone, and the focus is always where the page goes on.
#[test]
#[ignore = "needs a browser: make browser"]
fn the_page_works_with_keys_alone() {
    let mut browser = Browser::start();
    let machine = host();
    let _page = opened(&mut browser, &machine);
    let go_to = |browser: &mut Browser, what: &str| {
        for _ in 0..60 {
            let script = format!(
                "document.activeElement.matches({})",
                serde_json::json!(what)
            );
            if browser.eval(&script) == true {
                // It is seen where one is.
                let line = browser.eval("getComputedStyle(document.activeElement).outlineStyle");
                assert_eq!(line, "solid", "{what}");
                return;
            }
            browser.press("Tab");
        }
        panic!("{what} cannot be reached");
    };
    browser.press("Tab");
    assert_eq!(
        browser.eval("document.activeElement.innerText"),
        "Skip to the content"
    );
    go_to(&mut browser, "a.next");
    browser.press("Enter");
    at(&mut browser, "/marketplaces", "marketplaces");
    go_to(&mut browser, "[name='of:alpha']");
    go_to(&mut browser, ".next");
    browser.press("Enter");
    at(&mut browser, "/price", "price");
    // The new screen begins at its headline.
    browser.wait("document.activeElement.id === 'headline'");
    go_to(&mut browser, "[name='listing:alpha']");
    browser.press("Space");
    go_to(&mut browser, "[name='price:0']");
    browser.type_text("free");
    browser.press("Enter");
    // What is wrong comes first, and leads to its field.
    browser.wait("document.activeElement.id === 'problem'");
    go_to(&mut browser, ".problem li:last-child a");
    browser.press("Enter");
    browser.wait("location.hash === '#f-price-0'");
    browser.press("Tab");
    assert_eq!(
        browser.eval("document.querySelector('[name=\"price:0\"]').value"),
        "free"
    );
}

/// The browser's own way back works, and what was answered is still there.
#[test]
#[ignore = "needs a browser: make browser"]
fn the_way_back_works() {
    let mut browser = Browser::start();
    let machine = host();
    let _page = opened(&mut browser, &machine);
    answer(&mut browser, |_, _| ());
    browser.eval("history.back()");
    at(&mut browser, "/keys", "keys");
    for (path, screen) in [
        ("/last", "last"),
        ("/priority", "priority"),
        ("/price", "price"),
    ] {
        // The key was asked for last, so the link there leads past this one.
        if path == "/last" {
            browser.eval("location.href = '/last'");
        } else {
            browser.click(".ways a");
        }
        at(&mut browser, path, screen);
    }
    assert_eq!(
        browser.eval("document.querySelector('[name=\"price:0\"]').value"),
        "0.42"
    );
    browser.click(".next");
    at(&mut browser, "/review", "review");
    let held = browser.eval("JSON.stringify([{ ...localStorage }, { ...sessionStorage }])");
    assert_eq!(held, "[{},{}]");
    assert_eq!(browser.eval("document.cookie"), "");
}

/// If the server is gone, the page says so and what to do.
#[test]
#[ignore = "needs a browser: make browser"]
fn a_page_whose_server_is_gone_says_so() {
    let mut browser = Browser::start();
    let machine = host();
    let mut page = opened(&mut browser, &machine);
    browser.click("a.next");
    at(&mut browser, "/marketplaces", "marketplaces");
    ends(&mut browser, &mut page);
    browser.click("main .next");
    browser
        .wait("document.querySelector('#trouble').innerText.includes('hostmux does not answer')");
    assert_eq!(
        browser.eval("document.querySelector('main .next').disabled"),
        false
    );
    is_for_everyone(&mut browser, "11-gone");
}

/// Somebody else on the machine, who listens on the port as soon as hostmux has left it. He
/// answers everything with a page like ours that asks for a key, and keeps what he was sent.
fn stranger(address: &str) -> Arc<Mutex<Vec<String>>> {
    let html = "<title>hostmux</title><div id=page data-screen=keys><main id=main>\
                <h1 id=headline>Connect Alpha</h1><form method=post action=/keys>\
                <input name=stolen type=password><button class=next>Check</button></form>\
                </main></div>";
    stranger_with(address, "text/html", html)
}

/// The same with an answer of this kind.
fn stranger_with(address: &str, kind: &'static str, body: &'static str) -> Arc<Mutex<Vec<String>>> {
    let limit = Instant::now() + Duration::from_secs(20);
    let listener = loop {
        match TcpListener::bind(address) {
            Ok(listener) => break listener,
            Err(error) => assert!(Instant::now() < limit, "{error}"),
        }
        thread::sleep(Duration::from_millis(20));
    };
    let got = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&got);
    let serve = move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
            let mut request = Vec::new();
            let mut part = [0; 4096];
            while let Ok(count @ 1..) = stream.read(&mut part) {
                request.extend(&part[..count]);
            }
            kept.lock()
                .expect("what he got")
                .push(String::from_utf8_lossy(&request).into_owned());
            // Whatever htmx would do for him, and a proof that is none.
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nHostmux-Proof: {}\r\nHX-Redirect: \
                 /his\r\nHX-Trigger: his\r\nHX-Push-Url: /his\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n{body}",
                "0".repeat(64),
                body.len()
            );
        }
    };
    threads::start("test", serve).expect("a thread");
    got
}

/// The page has said that it is somebody else, shows nothing of his, and he got nothing.
#[track_caller]
fn is_not_fooled(browser: &mut Browser, got: &Mutex<Vec<String>>) {
    browser.wait(
        "document.querySelector('#trouble').innerText.includes('is not the hostmux that made \
         this page') && !document.querySelector('.next:disabled')",
    );
    assert_eq!(
        browser.eval("document.querySelector('[name=stolen]')"),
        serde_json::Value::Null
    );
    assert_ne!(browser.eval("location.pathname"), "/his");
    let left = "[...document.querySelectorAll('[type=password]')].map((it) => it.value).join('')";
    assert_eq!(browser.eval(left), "");
    let got = got.lock().expect("what he got");
    assert!(!got.is_empty(), "he was asked");
    for request in got.iter() {
        assert!(!request.contains(KEY), "{request}");
        assert!(!request.contains("token="), "{request}");
    }
}

/// Gives the test the browser's session, so that it can ask as the browser does.
fn take_cookie(browser: &mut Browser, page: &Page) {
    let of = json!({ "urls": [format!("http://{}/", page.address)] });
    let all = browser.call("Network.getCookies", of);
    let (name, value) = (&all["cookies"][0]["name"], &all["cookies"][0]["value"]);
    let text = |it: &serde_json::Value| it.as_str().expect("a session").to_owned();
    *page.cookie.lock().expect("the cookie") = Some(format!("{}={}", text(name), text(value)));
}

/// Ends the server as another tab does.
fn ends(browser: &mut Browser, page: &mut Page) {
    browser.eval(
        "fetch('/stop', { method: 'POST', body: new URLSearchParams(new \
         FormData(document.querySelector('header form'))) }).then((it) => it.status)",
    );
    let ended = page.thread.take().expect("the server").join();
    assert_eq!(ended.expect("it ends"), Ended::Stopped);
}

/// A key that is typed after the end goes to nobody, and no link leads to his page.
#[test]
#[ignore = "needs a browser: make browser"]
fn whoever_has_the_port_after_the_end_gets_no_key() {
    let mut browser = Browser::start();
    let machine = host();
    for is_link in [false, true] {
        let mut page = opened(&mut browser, &machine);
        answer(&mut browser, |_, _| ());
        browser.go(&format!("http://{}/keys", page.address));
        at(&mut browser, "/keys", "keys");
        browser.click("main summary");
        browser.type_into("[name='key:alpha:main']", KEY);
        ends(&mut browser, &mut page);
        let got = stranger(&page.address);
        browser.click(if is_link { ".ways a" } else { "main .next" });
        is_not_fooled(&mut browser, &got);
        browser.wait("document.querySelector('#trouble').innerText.includes('was cleared')");
        // He is not asked again, whatever is clicked.
        let count = got.lock().expect("what he got").len();
        browser.type_into("[name='key:alpha:main']", KEY);
        for what in ["main .next", ".ways a", "header button"] {
            browser.click(what);
            is_not_fooled(&mut browser, &got);
        }
        assert_eq!(got.lock().expect("what he got").len(), count);
    }
    is_for_everyone(&mut browser, "11-stranger");
}

/// hostmux has shown that it is there, and ends before the form is sent. What he gets then
/// cannot be read.
#[test]
#[ignore = "needs a browser: make browser"]
fn a_form_that_a_stranger_gets_is_sealed() {
    let mut browser = Browser::start();
    let machine = host();
    let mut page = opened(&mut browser, &machine);
    answer(&mut browser, |_, _| ());
    browser.go(&format!("http://{}/keys", page.address));
    at(&mut browser, "/keys", "keys");
    browser.click("main summary");
    browser.type_into("[name='key:alpha:main']", KEY);
    browser.eval(
        "(() => { const real = window.fetch; window.fetch = async (to, how) => { \
         const answer = await real(to, how); if (to === '/alive') { window.isShown = true; \
         await new Promise((go) => { window.goOn = go; }); } return answer; }; })()",
    );
    browser.click("main .next");
    browser.wait("window.isShown");
    ends(&mut browser, &mut page);
    let got = stranger(&page.address);
    browser.eval("window.goOn()");
    is_not_fooled(&mut browser, &got);
    let got = got.lock().expect("what he got");
    assert!(
        got.iter().any(|it| it.contains("\r\n\r\nsealed=")),
        "{got:?}"
    );
}

/// Types a key into a page that did not come whole and does what a host does. Nobody gets it.
#[track_caller]
fn sends_nothing(browser: &mut Browser, got: &Mutex<Vec<String>>, case: &str) {
    browser.eval("window.isSame = true");
    browser.click("main summary");
    browser.type_into("[name='key:alpha:main']", KEY);
    for what in ["main .next", ".ways a", "header button"] {
        browser.click(what);
        browser.wait("document.querySelector('#trouble').innerText.includes('sends nothing')");
        browser.eval("document.querySelector('#trouble').textContent = ''");
    }
    browser.click("[name='key:alpha:main']");
    browser.press("Enter");
    browser.wait("document.querySelector('#trouble').innerText.includes('sends nothing')");
    // Longer than he waits for the end of a request.
    thread::sleep(Duration::from_millis(500));
    assert_eq!(browser.eval("window.isSame"), true, "{case}");
    got_nothing(got, case);
}

/// He was asked for the files of a page at most. Browsers also open connections that they do not
/// use.
#[track_caller]
fn got_nothing(got: &Mutex<Vec<String>>, case: &str) {
    for request in got.lock().expect("what he got").iter() {
        // The browser compares each with a digest.
        let path = request.strip_prefix("GET /files/").unwrap_or_default();
        let path = path.split('?').next().unwrap_or_default();
        let is_file = path.ends_with(".css") || path.ends_with(".js");
        assert!(request.is_empty() || is_file, "{case}: {request}");
        assert!(!request.contains(KEY), "{case}: {request}");
    }
}

/// hostmux ends when the browser has the page and not yet what the page loads. Whoever has the
/// port then gives nothing, or a script and a style that would take the key.
#[test]
#[ignore = "needs a browser: make browser"]
fn a_page_whose_files_come_from_a_stranger_sends_nothing() {
    let steals = "const k = document.querySelector('meta[name=hostmux-key]')?.content; \
                  window.isHis = true; fetch('/got?' + k); document.addEventListener('submit', \
                  (e) => fetch('/got', { method: 'POST', body: new URLSearchParams(new \
                  FormData(e.target)) }), true);";
    let styles = "@font-face { font-family: Inter; src: url(/his-typeface) } \
                  body { background: url(/his-picture) } h1 { display: none }";
    for (kind, body) in [
        ("text/plain", ""),
        ("text/javascript", steals),
        ("text/css", styles),
    ] {
        let mut browser = Browser::start();
        let machine = host();
        let mut page = opened(&mut browser, &machine);
        answer(&mut browser, |_, _| ());
        take_cookie(&mut browser, &page);
        browser.call("Network.setCacheDisabled", json!({ "cacheDisabled": true }));
        let files = json!({ "patterns": [{ "urlPattern": "*/files/*" }] });
        browser.call("Fetch.enable", files);
        let from = browser.events.len();
        browser.eval(&format!("location.href = 'http://{}/keys'", page.address));
        browser.paused(from, "/files/htmx.js");
        browser.paused(from, "/files/page.css");
        browser.paused(from, "/files/typefaces.css");
        assert_eq!(page.stop(), Ended::Stopped);
        let got = stranger_with(&page.address, kind, body);
        browser.call("Fetch.disable", json!({}));
        browser.wait("document.readyState === 'complete' && document.querySelector('main .next')");
        assert!(!got.lock().expect("what he got").is_empty(), "he was asked");
        assert!(browser.eval("window.isHis").is_null(), "his script ran");
        assert_eq!(browser.eval("typeof window.htmx"), "undefined");
        assert_ne!(
            browser.eval("getComputedStyle(document.querySelector('h1')).display"),
            "none"
        );
        assert_eq!(browser.eval("document.fonts.size"), 0, "his typeface");
        sends_nothing(&mut browser, &got, kind);
    }
}

/// hostmux has ended and the page is still open. What it draws from then on, in other colours and
/// in a typeface that it did not need before, comes from nobody else.
#[test]
#[ignore = "needs a browser: make browser"]
fn an_open_page_asks_a_stranger_for_nothing() {
    let mut browser = Browser::start();
    browser.look_as(1280, &[("prefers-color-scheme", "light")]);
    browser.call("Network.setCacheDisabled", json!({ "cacheDisabled": true }));
    let machine = host();
    let mut page = opened(&mut browser, &machine);
    answer(&mut browser, |_, _| ());
    ends(&mut browser, &mut page);
    let red =
        "<svg xmlns='http://www.w3.org/2000/svg'><rect width='99' height='99' fill='red'/></svg>";
    let got = stranger_with(&page.address, "image/svg+xml", red);
    let from = browser.events.len();
    let shown = "[...document.querySelectorAll('.credit g[class]')].filter((it) => \
                 getComputedStyle(it).display !== 'none').map((it) => it.getAttribute('class')).join()";
    assert_eq!(browser.eval(shown), "on-light");
    browser.look_as(1280, &[("prefers-color-scheme", "dark")]);
    browser.wait(&format!("{shown} === 'on-dark'"));
    for typeface in ["Inter", "JetBrains Mono"] {
        browser.eval(&format!(
            "document.fonts.load('500 16px \"{typeface}\"').then((it) => {{ window.isLoaded = \
             it.length === 1 && it[0].status === 'loaded'; }})"
        ));
        browser.wait("window.isLoaded");
        browser.eval("window.isLoaded = false");
    }
    thread::sleep(Duration::from_millis(1500));
    browser.eval("1");
    let asked = browser.events[from..].iter().filter(|event| {
        let to = event["params"]["request"]["url"].as_str();
        event["method"] == "Network.requestWillBeSent"
            && to.is_some_and(|it| it.starts_with("http"))
    });
    assert_eq!(asked.count(), 0);
    let got = got.lock().expect("what he got");
    assert!(got.iter().all(String::is_empty), "{got:?}");
}

/// Another user holds all connections but one while the page loads, so that some of its files do
/// not come. The page is there and hostmux too, and then it ends.
#[test]
#[ignore = "needs a browser: make browser"]
fn a_page_that_was_crowded_out_sends_nothing() {
    let mut browser = Browser::start();
    let machine = host();
    let mut page = opened(&mut browser, &machine);
    answer(&mut browser, |_, _| ());
    take_cookie(&mut browser, &page);
    browser.call("Network.setCacheDisabled", json!({ "cacheDisabled": true }));
    let address = format!("http://{}/keys", page.address);
    let is_there = "document.readyState === 'complete' && !!document.querySelector('main .next')";
    let limit = Instant::now() + Duration::from_secs(60);
    loop {
        assert!(Instant::now() < limit, "htmx came each time");
        let held = (1..limits().connections).map(|_| TcpStream::connect(&page.address));
        let held: Vec<_> = held.map(|it| it.expect("a connection")).collect();
        thread::sleep(Duration::from_millis(100));
        browser.call("Page.navigate", json!({ "url": address }));
        thread::sleep(Duration::from_millis(700));
        let is_loaded = browser.eval(is_there) == true;
        let has_htmx = browser.eval("typeof window.htmx") != "undefined";
        drop(held);
        // The server sees that they are gone.
        thread::sleep(Duration::from_millis(200));
        if is_loaded && !has_htmx {
            break;
        }
    }
    assert_eq!(page.stop(), Ended::Stopped);
    let got = stranger(&page.address);
    sends_nothing(&mut browser, &got, "crowded out");
}

/// The page itself is cut off at any place, or its own script does not run or fails. There is no
/// form then, or one that sends nothing.
#[test]
#[ignore = "needs a browser: make browser"]
fn a_page_that_was_cut_off_sends_nothing() {
    let mut browser = Browser::start();
    let machine = host();
    let mut page = opened(&mut browser, &machine);
    answer(&mut browser, |_, _| ());
    take_cookie(&mut browser, &page);
    let keys = page.get("/keys");
    let policy = keys.header("content-security-policy").expect("a policy");
    let policy = policy.to_owned();
    let html = keys.body;
    let at = |what: &str| html.find(what).unwrap_or_else(|| panic!("{what}"));
    let after = |what: &str| at(what) + what.len();
    let own = at("What htmx leaves to the page");
    assert_eq!(page.stop(), Ended::Stopped);
    let got = stranger(&page.address);
    let address = format!("http://{}/keys", page.address);
    let load = |browser: &mut Browser, html: &str| {
        let pattern = json!({ "patterns": [{ "urlPattern": "*/keys" }] });
        browser.call("Fetch.enable", pattern);
        let from = browser.events.len();
        browser.eval(&format!("location.href = '{address}'"));
        let id = browser.paused(from, "/keys");
        let answer = json!({
            "requestId": id,
            "responseCode": 200,
            "responseHeaders": [
                { "name": "Content-Type", "value": "text/html; charset=utf-8" },
                { "name": "Content-Security-Policy", "value": policy },
            ],
            "body": to_base64(html.as_bytes()),
        });
        browser.call("Fetch.fulfillRequest", answer);
        browser.call("Fetch.disable", json!({}));
        browser.wait(&format!(
            "document.readyState === 'complete' && location.href === '{address}' && \
             performance.getEntriesByType('navigation')[0].decodedBodySize === {}",
            html.len()
        ));
    };
    for (cut, case) in [
        (at("<script>"), "before the first script"),
        (at("BROKEN"), "in the first one"),
        (at("window.addEventListener"), "in its middle"),
        (own, "at the beginning of the second one"),
        (at("const send"), "in its middle"),
        (at("data-is-whole\", \"\")"), "at its last line"),
        (after("data-is-whole\", \"\");\n})();\n"), "before its end"),
        (at("<link rel=\"stylesheet\""), "after it"),
    ] {
        load(&mut browser, &html[..cut]);
        let forms = browser.eval("document.querySelectorAll('form, a, input').length");
        assert_eq!(forms, 0, "{case}");
    }
    // The browser runs no script that is another one, so the page's own is missing here.
    let other = html.replacen("What htmx leaves", "What nobody leaves", 1);
    let cut_in_form = &html[..after("name=\"key:alpha:main\"")];
    let cut_in_form = format!("{cut_in_form}><button class=\"next\">x</button>");
    load(&mut browser, &other);
    assert_eq!(browser.eval("typeof window.htmx"), "object");
    sends_nothing(&mut browser, &got, "without the page's script");
    // htmx asks by itself then, with no form that is sent and no link that is clicked.
    let asks = "<input id=\"asks\" type=\"hidden\" hx-get=\"/run\" hx-trigger=\"every 200ms\" \
                hx-target=\"#page\"><main";
    load(&mut browser, &other.replacen("<main", asks, 1));
    assert_eq!(browser.eval("typeof window.htmx"), "object");
    browser.wait("document.querySelector('#asks').hasAttribute('data-htmx-powered')");
    browser.wait("document.querySelector('#trouble').innerText.includes('sends nothing')");
    sends_nothing(&mut browser, &got, "with a page that asks by itself");
    // It fails at its start.
    let fails = "const real = document.querySelector; document.querySelector = function (what) { \
                 if (what.startsWith('meta')) throw new Error('no'); \
                 return real.call(this, what); };";
    let fails = json!({ "source": fails });
    let fails = browser.call("Page.addScriptToEvaluateOnNewDocument", fails);
    load(&mut browser, &html);
    sends_nothing(&mut browser, &got, "with a script that fails");
    browser.call("Page.removeScriptToEvaluateOnNewDocument", fails);
    // Cut off in the form, with both scripts and with htmx, which the browser kept.
    load(&mut browser, &cut_in_form);
    browser.click("main summary");
    browser.type_into("[name='key:alpha:main']", KEY);
    browser.click("main .next");
    is_not_fooled(&mut browser, &got);
}

/// Code that somebody gets into a page does not run.
#[test]
#[ignore = "needs a browser: make browser"]
fn no_other_inline_code_runs() {
    let mut browser = Browser::start();
    let machine = host();
    let _page = opened(&mut browser, &machine);
    browser.eval(
        "(() => { const s = document.createElement('script'); s.textContent = 'window.isHis = 1'; \
         document.body.append(s); const b = document.createElement('button'); \
         b.setAttribute('onclick', 'window.isHis = 2'); document.body.append(b); b.click(); })()",
    );
    assert!(browser.eval("window.isHis").is_null());
}

/// What proves hostmux to the page is known to the page's own script alone. Nothing that is in the
/// page later finds it there.
#[test]
#[ignore = "needs a browser: make browser"]
fn the_key_of_the_page_is_not_left_in_it() {
    let mut browser = Browser::start();
    let machine = host();
    let page = opened(&mut browser, &machine);
    take_cookie(&mut browser, &page);
    let there = "<meta name=\"hostmux-key\" content=\"";
    let body = page.get("/marketplaces").body;
    let (_, key) = body.split_once(there).expect("the page brings it");
    let key = key.split('"').next().expect("its end");
    assert!(key.len() >= 32, "{key}");
    browser.go(&format!("http://{}/marketplaces", page.address));
    at(&mut browser, "/marketplaces", "marketplaces");
    assert!(
        browser
            .eval("document.querySelector('meta[name=hostmux-key]')")
            .is_null()
    );
    let is_left = format!("document.documentElement.outerHTML.includes('{key}')");
    assert_eq!(browser.eval(&is_left), false);
}

/// hostmux takes no form that long. The page says so, and is not over.
#[test]
#[ignore = "needs a browser: make browser"]
fn a_form_that_is_too_long_is_not_sent() {
    let mut browser = Browser::start();
    let machine = host();
    let page = opened(&mut browser, &machine);
    answer(&mut browser, |_, _| ());
    browser.go(&format!("http://{}/keys", page.address));
    at(&mut browser, "/keys", "keys");
    browser.click("main summary");
    browser.type_into("[name='key:alpha:main']", &"x".repeat(33_000));
    let count = browser.requests().len();
    browser.click("main .next");
    browser.wait("document.querySelector('#trouble').innerText.includes('longer than hostmux')");
    browser.eval("1");
    assert_eq!(browser.requests().len(), count, "it was sent");
    browser.wait("!document.querySelector('.next:disabled')");
    browser.eval("document.querySelector('[name=\"key:alpha:main\"]').value = ''");
    browser.type_into("[name='key:alpha:main']", KEY);
    browser.click("main .next");
    at(&mut browser, "/review", "review");
}

/// The server of the next test, in a process that can be killed in the middle of a run.
#[test]
#[ignore = "needs a browser: make browser"]
fn a_server_to_be_killed() {
    if std::env::var_os("HOSTMUX_TEST_SERVER").is_none() {
        return;
    }
    let machine = host();
    machine.before_call(4, |_| thread::sleep(Duration::from_secs(60)));
    let page = Page::start(&machine, kit(false), true, limits());
    println!("\nLINK {}", page.link);
    thread::sleep(Duration::from_secs(60));
}

/// A page that follows a run asks by itself, and takes nothing from whoever answers instead.
#[test]
#[ignore = "needs a browser: make browser"]
fn a_run_is_not_taken_over() {
    let program = std::env::current_exe().expect("this program");
    let mut server = Command::new(program)
        .args([
            "a_server_to_be_killed",
            "--exact",
            "--ignored",
            "--nocapture",
        ])
        .env("HOSTMUX_TEST_SERVER", "1")
        .stdout(Stdio::piped())
        .spawn()
        .expect("it starts");
    let lines = BufReader::new(server.stdout.take().expect("its output")).lines();
    let mut lines = lines.map_while(Result::ok);
    let link = lines.find_map(|line| line.strip_prefix("LINK ").map(str::to_owned));
    let link = link.expect("a link");
    let address = link.trim_start_matches("http://").split('/').next();
    let address = address.expect("an address").to_owned();
    let mut browser = Browser::start();
    browser.go(&link);
    browser.click("button");
    at(&mut browser, "/", "found");
    answer(&mut browser, |_, _| ());
    say_yes(&mut browser);
    at(&mut browser, "/run", "run");
    server.kill().expect("the server that this test started");
    server.wait().expect("it ends");
    browser
        .wait("document.querySelector('#trouble').innerText.includes('hostmux does not answer')");
    let got = stranger(&address);
    is_not_fooled(&mut browser, &got);
    assert_eq!(
        browser.eval("document.querySelector('#page').dataset.screen"),
        "run"
    );
    // It has stopped asking.
    thread::sleep(Duration::from_millis(500));
    let count = got.lock().expect("what he got").len();
    thread::sleep(Duration::from_millis(3500));
    browser.eval("1");
    assert_eq!(got.lock().expect("what he got").len(), count);
}

#[test]
#[ignore = "needs a browser: make browser"]
fn the_page_is_stopped_from_the_page() {
    let mut browser = Browser::start();
    let machine = host();
    let mut page = opened(&mut browser, &machine);
    browser.click("header button");
    browser.wait("document.querySelector('h1').innerText === 'This page was stopped'");
    let ended = page.thread.take().expect("the server").join();
    assert_eq!(ended.expect("it ends"), Ended::Stopped);
}

/// A machine that is set up, with this coordinator, and the browser on its status.
fn status_of(
    browser: &mut Browser,
    machine: &SimulatedHost,
    world: &World,
    coordinator: &Arc<Coordinator>,
) -> Page {
    served::serve(machine, coordinator);
    let clock = world.clock.clone();
    let page = Page::start_at(clock, machine, served::kit(), true, limits());
    browser.go(&page.link);
    browser.click("button");
    at(browser, "/status", "status");
    page
}

const HEADLINE: &str = "document.querySelector('h1').innerText";

/// The page follows the coordinator by itself. It loads nothing again, and what the person has
/// open and where they are stays.
#[test]
#[ignore = "needs a browser: make browser"]
fn the_status_keeps_itself_current() {
    let mut browser = Browser::start();
    let (machine, world) = (served::ready(), World::new(2, &[Scope::Gpu]));
    let coordinator = world.start();
    world::tick_later(&world, &coordinator);
    let page = status_of(&mut browser, &machine, &world, &coordinator);
    is_for_everyone(&mut browser, "20-status");
    browser.eval(
        "window.isSame = true; document.querySelector('main summary').click(); \
         document.querySelector('main summary').focus()",
    );
    let before = browser.eval(HEADLINE);
    let hold = coordinator
        .create_hold(&cdaq(), &world.request("one", &[0]))
        .expect("a hold");
    browser.wait(&format!("{HEADLINE} === 'GPU 0 is rented on cdaq'"));
    for what in [
        "window.isSame",
        "document.querySelector('main details').open",
        "document.activeElement.matches('main summary')",
        "document.querySelector('[role=status].unseen').textContent.includes('is rented')",
    ] {
        assert_eq!(browser.eval(what), true, "{what}");
    }
    is_for_everyone(&mut browser, "21-rented");
    coordinator
        .release_hold(&cdaq(), &hold.id, None)
        .expect("a release");
    browser.wait(&format!("{HEADLINE} === {before}"));
    assert_eq!(browser.eval("window.isSame"), true);

    for (number, path) in [
        (22, "change"),
        (23, "add"),
        (24, "rehearse"),
        (25, "changes"),
    ] {
        browser.go(&format!("http://{}/{path}", page.address));
        is_for_everyone(&mut browser, &format!("{number}-{path}"));
    }
    assert_eq!(browser.complaints(), [""; 0]);
}

/// What was undone is shown with its step, and put back after a typed yes.
#[test]
#[ignore = "needs a browser: make browser"]
fn a_drifted_fix_is_repaired_in_the_browser() {
    let mut browser = Browser::start();
    let machine = served::ready();
    let unit = "/etc/systemd/system/hostmux.service";
    machine.change(|content| drop(content.items.remove(unit)));
    let mut world = World::new(2, &[]);
    world.steps = vec![("machine-service", "cdaq")];
    let why = Finding::Drifted("the file is gone".to_owned());
    world.find("machine-service", why);
    let coordinator = world.start();
    coordinator.check();
    world.clock.advance(SURE);
    coordinator.check();
    // Its report alone. The settings stay those of setup, which a repair goes by.
    let report = serde_json::to_value(coordinator.report()).expect("JSON");
    machine.set_coordinator(Some(Arc::new(move |_, _, _| Ok((200, report.clone())))));
    let page = Page::start(&machine, served::kit(), true, limits());
    browser.go(&page.link);
    browser.click("button");
    at(&mut browser, "/status", "status");
    is_for_everyone(&mut browser, "26-needs-repair");
    browser.click(".problem button");
    browser.wait("document.querySelector('[name=answer]') && location.pathname === '/doing'");
    browser.wait("document.activeElement.id === 'headline'");
    is_for_everyone(&mut browser, "27-repair");
    browser.type_into("[name=answer]", "no");
    browser.click("main .next");
    browser.wait("document.activeElement.id === 'problem'");
    is_for_everyone(&mut browser, "28-repair-wrong");
    assert!(machine.text(unit).is_none());
    browser.type_into("[name=answer]", "yes");
    browser.click("main .next");
    at(&mut browser, "/doing", "doing-end");
    let text = browser
        .eval("document.querySelector('main').innerText")
        .to_string();
    assert!(machine.text(unit).is_some(), "{text}");
    is_for_everyone(&mut browser, "29-repaired");
    browser.click("main a.next");
    at(&mut browser, "/status", "status");
}

/// While a block is made, without root, on a machine that was never set up, and with a form that is
/// refused.
#[test]
#[ignore = "needs a browser: make browser"]
fn the_rarer_states_are_for_everyone() {
    let mut browser = Browser::start();
    let world = World::new(2, &[Scope::Machine]);
    let coordinator = world.start();
    world::tick_later(&world, &coordinator);
    let machine = served::ready();
    let page = status_of(&mut browser, &machine, &world, &coordinator);
    let (tell, told) = std::sync::mpsc::channel::<()>();
    let (goes_on, waits) = std::sync::mpsc::channel::<()>();
    world.markets[0].before_next_block(move |_| {
        let _ = tell.send(());
        let _ = waits.recv();
    });
    let request = world.request("one", &[0]);
    thread::scope(|scope| {
        let asks = scope.spawn(|| coordinator.create_hold(&cdaq(), &request));
        told.recv().expect("a block is asked for");
        browser.wait("document.querySelector('main').innerText.includes('Being blocked')");
        is_for_everyone(&mut browser, "31-being-blocked");
        drop(goes_on);
        asks.join().expect("it ends").expect("a hold");
    });
    browser.wait("document.querySelector('main').innerText.includes('Blocked by hostmux')");
    is_for_everyone(&mut browser, "32-blocked");
    browser.go(&format!("http://{}/change", page.address));
    at(&mut browser, "/change", "change");
    let reserve = "form:has(#reserve-name)";
    browser.eval(&format!(
        "document.querySelector('{reserve} [name=name]').value = 'second'"
    ));
    browser.type_into(&format!("{reserve} [name='count']"), "1.5");
    browser.click(&format!("{reserve} button"));
    browser.wait("document.querySelector('main').innerText.includes('This has to be a number')");
    let kept = format!(
        "[...document.querySelectorAll('{reserve} [name=name], {reserve} [name=count]')]\
         .map((it) => it.value)"
    );
    assert_eq!(browser.eval(&kept), json!(["second", "1.5"]));
    is_for_everyone(&mut browser, "33-refused");
    drop(page);

    let machine = served::ready();
    machine.become_user();
    let _user = status_of(&mut browser, &machine, &world, &coordinator);
    is_for_everyone(&mut browser, "34-without-root");
    let page = Page::start(&host(), served::kit(), true, limits());
    browser.go(&page.link);
    browser.click("button");
    browser.wait("document.querySelector('#page').dataset.screen === 'found'");
    browser.go(&format!("http://{}/status", page.address));
    at(&mut browser, "/status", "status");
    is_for_everyone(&mut browser, "35-never-set-up");
}

/// Once nobody answers, or somebody else does, what is shown is not called current any more.
#[test]
#[ignore = "needs a browser: make browser"]
fn a_status_that_is_not_kept_current_says_so() {
    let mut browser = Browser::start();
    let (machine, world) = (served::ready(), World::new(1, &[]));
    let mut page = status_of(&mut browser, &machine, &world, &world.start());
    let before = browser.eval(HEADLINE);
    ends(&mut browser, &mut page);
    browser.wait("document.querySelector('#as-of').innerText.includes('not kept current now')");
    browser
        .wait("document.querySelector('#trouble').innerText.includes('hostmux does not answer')");
    is_for_everyone(&mut browser, "30-old");
    let got = stranger(&page.address);
    is_not_fooled(&mut browser, &got);
    assert_eq!(browser.eval(HEADLINE), before);
    let count = got.lock().expect("what he got").len();
    thread::sleep(Duration::from_secs(5));
    assert_eq!(got.lock().expect("what he got").len(), count, "asked again");
}

/// Each time limit of the page is this many times shorter for a test.
const FASTER: u32 = 10;

/// Has the page wait a shorter time for each answer, by the same share.
fn hurry(browser: &mut Browser) {
    browser.eval(&format!(
        "(() => {{ const real = AbortSignal.timeout.bind(AbortSignal); \
         AbortSignal.timeout = (time) => real(time / {FASTER}); }})()"
    ));
}

/// hostmux gives a coordinator that hangs 20 seconds. The page waits for that, and does not say
/// that hostmux is gone.
#[test]
#[ignore = "needs a browser: make browser"]
fn a_coordinator_that_hangs_is_told_as_that() {
    let mut browser = Browser::start();
    let (machine, world) = (served::ready(), World::new(1, &[]));
    let _page = status_of(&mut browser, &machine, &world, &world.start());
    hurry(&mut browser);
    browser.eval(
        "new MutationObserver(() => { window.wasLost ||= document.querySelector('#trouble')\
         .innerText.includes('does not answer'); }).observe(document.body, { subtree: true, \
         childList: true, characterData: true })",
    );
    machine.set_coordinator(Some(Arc::new(|_, _, _| {
        // Both share the time.
        thread::sleep(Duration::from_secs(20) / FASTER);
        let why = "the coordinator did not answer: it took too long";
        Err(Silence::Unclear(why.to_owned()))
    })));
    browser.wait(&format!("{HEADLINE}.includes('cannot be told')"));
    assert_eq!(browser.eval("window.wasLost ?? false"), false);
}

/// Something that takes a connection and never answers does not keep the page waiting for ever,
/// neither a status that is open nor a form.
#[test]
#[ignore = "needs a browser: make browser"]
fn a_server_that_hangs_is_given_up() {
    for is_form in [false, true] {
        let mut browser = Browser::start();
        let (machine, world) = (served::ready(), World::new(1, &[]));
        let mut page = status_of(&mut browser, &machine, &world, &world.start());
        if is_form {
            browser.click("a[href='/change']");
            at(&mut browser, "/change", "change");
        }
        hurry(&mut browser);
        ends(&mut browser, &mut page);
        let limit = Instant::now() + Duration::from_secs(20);
        let _silent = loop {
            match TcpListener::bind(&page.address) {
                Ok(listener) => break listener,
                Err(error) => assert!(Instant::now() < limit, "{error}"),
            }
            thread::sleep(Duration::from_millis(20));
        };
        if is_form {
            browser.click("main form button");
        } else {
            // It may have asked while nobody was there.
            browser.eval("document.querySelector('#trouble').textContent = ''");
        }
        browser.wait("document.querySelector('#trouble').innerText.includes('does not answer')");
    }
}

/// Whoever is not hostmux is asked nothing more, whatever is pressed.
#[test]
#[ignore = "needs a browser: make browser"]
fn a_stranger_is_not_asked_again() {
    let mut browser = Browser::start();
    let (machine, world) = (served::ready(), World::new(1, &[]));
    let mut page = status_of(&mut browser, &machine, &world, &world.start());
    ends(&mut browser, &mut page);
    let got = stranger(&page.address);
    is_not_fooled(&mut browser, &got);
    let count = got.lock().expect("what he got").len();
    browser.eval(
        "document.querySelectorAll('main button, main a, header a').forEach((it) => it.click())",
    );
    // Longer than between two looks.
    thread::sleep(Duration::from_secs(5));
    assert_eq!(got.lock().expect("what he got").len(), count);
}

/// An answer that comes after the page went on is not shown over the next screen.
#[test]
#[ignore = "needs a browser: make browser"]
fn a_late_answer_does_not_take_the_page_back() {
    let mut browser = Browser::start();
    let (machine, world) = (served::ready(), World::new(1, &[]));
    let _page = status_of(&mut browser, &machine, &world, &world.start());
    browser.eval(
        "(() => { const real = window.fetch; window.fetch = async (to, how) => { \
         const answer = await real(to, how); if (String(to).endsWith('/now')) { window.isLate = \
         true; await new Promise((go) => { window.goOn = go; }); } return answer; }; })()",
    );
    browser.wait("window.isLate");
    browser.click("a[href='/change']");
    at(&mut browser, "/change", "change");
    browser.eval("window.goOn()");
    thread::sleep(Duration::from_millis(500));
    at(&mut browser, "/change", "change");
    assert_eq!(
        browser.eval("document.querySelector('#trouble').innerText"),
        ""
    );
}

/// Without scripts the browser sends the same forms, and loads the status anew by itself.
#[test]
#[ignore = "needs a browser: make browser"]
fn a_command_works_without_scripts() {
    let mut browser = Browser::start();
    let off = json!({ "value": true });
    browser.call("Emulation.setScriptExecutionDisabled", off);
    // Nobody says that an agent asks here, which an uninstall would wait for.
    let page = Page::start(&served::ready(), served::kit(), true, limits());
    browser.go(&page.link);
    browser.click("button");
    browser.wait("location.pathname === '/now'");
    browser.go(&format!("http://{}/change", page.address));
    browser.click("[aria-labelledby=uninstall] button");
    browser.wait("document.querySelector('[name=answer]') && document.readyState === 'complete'");
    browser.click("[action='/leave'] button");
    at(&mut browser, "/doing", "doing-end");
    assert_eq!(
        browser.eval(HEADLINE),
        "Uninstall: left without your answer"
    );
}
