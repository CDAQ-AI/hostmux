//! `hostmux ui` over the network, on a simulated machine: who is let in, that the page asks,
//! plans and does what the command line does, and that no key comes back.

#[path = "support/page.rs"]
#[allow(dead_code)]
mod page;
#[path = "support/setup.rs"]
#[allow(dead_code)]
mod support;

use std::io::{BufRead, BufReader, Read, Write as _};
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::sync::mpsc::channel;
use std::thread;
use std::time::{Duration, Instant};

use hostmux::Exit;
use hostmux::digest::{for_browser, hmac};
use hostmux::engine::change::Change;
use hostmux::engine::host::Look;
use hostmux::engine::record::{Row, State};
use hostmux::engine::simulated::{Fault, Item, SimulatedHost};
use hostmux::recipe::Kit;
use hostmux::setup::page::{Form, Wizard};
use hostmux::ui::{Ended, Limits};
use page::{Machine, Page, Reply, consent, encoded, limits};
use support::{KEY, KEY_FILE, host, kit, record};

/// The answers of the page that are those of the answers file of the tests.
const PRICES: &[(&str, &str)] = &[
    ("listing:alpha", "create"),
    ("commitment:alpha:end_date", "2027-03-01"),
    ("commitment:alpha:minimum_bid", "0.10"),
    ("price:0", "0.42"),
];

const ALPHA: &[(&str, &str)] = &[("of:alpha", "yes")];
const NEVER: &[(&str, &str)] = &[("priority", "never_displace")];
const ALPHA_KEY: &[(&str, &str)] = &[("key:alpha:main", KEY)];

/// Answers every question for Alpha, and gives the plan.
#[track_caller]
fn answered(page: &Page) -> Reply {
    page.goes_on("/marketplaces", ALPHA, "/price");
    page.goes_on("/price", PRICES, "/priority");
    page.goes_on("/priority", NEVER, "/last");
    // Whether the plan needs a key, only the plan says here.
    let next = page.goes_on("/last", &[], "/review");
    match next.header("location") {
        Some("/keys") => page.goes_on("/keys", ALPHA_KEY, "/review"),
        _ => next,
    }
}

/// Everything that the page did is as if it was typed at a terminal.
#[test]
fn the_page_does_what_the_command_line_does() {
    let (by_page, by_hand) = (host(), host());
    let mut page = Page::opened(&by_page, kit(false));
    let found = page.get("/");
    found
        .says("This machine can be shared")
        .says("2 \u{d7} Simulated GPU");
    let review = answered(&page);
    let dry = support::run(
        &by_hand,
        &kit(false),
        &["setup", "--answers", "/answers", "--dry-run", "--json"],
    );
    let dry: serde_json::Value = serde_json::from_str(&dry.out).expect("JSON");
    assert_eq!(review.status, 200, "{}", review.head);
    for step in dry["steps"].as_array().expect("steps") {
        if step["state"] == "needed" {
            review.says(step["says"].as_str().expect("a sentence"));
            let changes = serde_json::from_value(step["detail"].clone());
            let changes: Vec<Change> = changes.expect("changes");
            for change in changes {
                review.says(&change.says());
            }
        }
    }
    let end = page.does_it();
    assert_eq!(end.headline(), "This machine is set up");
    let run = support::run(&by_hand, &kit(false), support::SETUP);
    assert_eq!(run.exit, Exit::Ok);
    support::assert_same(&by_page.content(), &by_hand.content(), "by the page");
    assert_eq!(by_page.calls(), by_hand.calls());

    // Another test may have the port by now, so nobody asks whether it is free.
    assert_eq!(page.stop(), Ended::Stopped);
}

/// What a run at a terminal began, the page goes on with, and the other way round.
#[test]
fn a_run_started_in_one_goes_on_in_the_other() {
    let whole = host();
    support::run(&whole, &kit(false), support::SETUP);
    let count = whole.calls().len();
    for stop in [1, count / 2, count - 1] {
        let machine = host();
        machine.set_fault(stop, Fault::FailsBefore);
        let first = support::run(&machine, &kit(false), support::SETUP);
        assert_eq!(first.exit, Exit::Failed, "{}", first.text());
        machine.restart();
        let page = Page::opened(&machine, kit(false));
        let was_cut = |row: &Row| row.state == State::Started;
        if record(&machine).changes.iter().any(was_cut) {
            page.get("/")
                .says("An earlier setup was stopped before its end");
        }
        answered(&page);
        page.does_it();
        support::assert_same(
            &machine.content(),
            &whole.content(),
            "gone on with by the page",
        );

        let machine = host();
        let page = Page::opened(&machine, kit(false));
        answered(&page);
        machine.set_fault(stop, Fault::FailsBefore);
        let end = page.does_it();
        assert_eq!(end.headline(), "Setup stopped on its way");
        end.says("Stopped").says("See the plan as it is now");
        // The page is still there, and goes on by itself too. Here a terminal does.
        page.get("/run").says("Setup stopped on its way");
        machine.restart();
        let second = support::run(&machine, &kit(false), support::SETUP);
        assert_eq!(second.exit, Exit::Ok, "{}", second.text());
        support::assert_same(&machine.content(), &whole.content(), "gone on with by hand");
    }
}

/// A step that failed is said with its reason, and the same page goes on after it.
#[test]
fn the_page_goes_on_after_a_step_that_failed() {
    let machine = host();
    let page = Page::opened(&machine, kit(false));
    answered(&page);
    machine.set_fault(8, Fault::FailsBefore);
    let end = page.does_it();
    assert!(end.whole_text().contains("Waits"), "{}", end.whole_text());
    assert!(!end.body.contains("href=\"/price\""), "it was no listing");
    machine.restart();
    let review = page.get("/review");
    review.says("other steps are done already");
    assert_eq!(page.does_it().headline(), "This machine is set up");
}

/// What a page asks to have proven, and what shows that the server is still the one it was.
fn proof(key: &str, challenge: &str, reply: &Reply) -> String {
    let status = reply.status;
    let text = format!("answer\n{challenge}\n{status}\n{}", reply.body);
    hex(&hmac(key.as_bytes(), text.as_bytes()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A form as the page's own script sends it.
fn sealed(key: &str, path: &str, form: &str) -> String {
    let sign = |parts: &[&[u8]]| hmac(key.as_bytes(), &parts.concat());
    let once = [7; 16];
    let mut text = form.as_bytes().to_vec();
    for (at, block) in text.chunks_mut(32).enumerate() {
        let stream = sign(&[b"stream\n", &once, at.to_string().as_bytes()]);
        block.iter_mut().zip(stream).for_each(|(a, b)| *a ^= b);
    }
    let tag = sign(&[format!("form\n{path}\n").as_bytes(), &once, &text]);
    format!("sealed={}{}{}", hex(&once), hex(&text), hex(&tag))
}

/// Whoever has the port after hostmux cannot pass for it: each answer to the session shows that
/// it is the server's own, to this question alone, and nobody else gets such an answer.
#[test]
fn the_server_shows_a_page_who_it_is() {
    let page = Page::opened(&host(), kit(false));
    let key = page.key();
    let (one, other) = ("0a".repeat(32), "0b".repeat(32));
    let asked = |path: &str, challenge: &str| {
        page.ask("GET", path, &[("Hostmux-Challenge", challenge)], "")
    };
    for path in [
        "/",
        "/alive",
        "/marketplaces",
        "/licences",
        "/nothing",
        "/run",
    ] {
        let reply = asked(path, &one);
        let given = reply.header("hostmux-proof").map(str::to_owned);
        assert_eq!(given, Some(proof(&key, &one, &reply)), "{path}");
        assert_ne!(given, Some(proof(&key, &other, &reply)));
    }
    assert_eq!(asked("/alive", &one).body, "hostmux\n");
    for challenge in ["", "0a", &"x".repeat(64), &"0a".repeat(33)] {
        assert!(asked("/", challenge).header("hostmux-proof").is_none());
    }
    // Only a whole page has the key, and no answer says it anywhere else.
    let part = [("HX-Request-Type", "partial")];
    assert!(!page.ask("GET", "/", &part, "").body.contains(&key));
    assert!(!page.get("/").head.contains(&key));

    let mine = page.cookie.lock().expect("the cookie").take();
    for path in ["/", "/alive", "/open?code=x"] {
        let reply = asked(path, &one);
        assert!(reply.header("hostmux-proof").is_none(), "{path}");
        assert!(!reply.body.contains("hostmux-key"));
    }
    *page.cookie.lock().expect("the cookie") = mine;
    let of_another = [("Hostmux-Challenge", one.as_str()), ("Origin", "null")];
    let reply = page.ask("GET", "/", &of_another, "");
    assert!(reply.header("hostmux-proof").is_none());

    // The next server is another one, on whatever port.
    assert_ne!(Page::opened(&host(), kit(false)).key(), key);
}

/// A form can be read only by the server that made the page, and only for its own path.
#[test]
fn a_sealed_form_is_for_the_server_alone() {
    let page = Page::opened(&host(), kit(false));
    let (key, token) = (page.key(), page.token());
    let form = encoded(&[("token", &token), ("of:alpha", "yes")]);
    let good = sealed(&key, "/marketplaces", &form);
    assert!(!good.contains(&token));
    let status = |path: &str, body: &str| page.ask("POST", path, &[], body).status;
    let last = if good.ends_with('0') { '1' } else { '0' };
    let mut changed = good.clone();
    changed.replace_range(good.len() - 1.., &last.to_string());
    let mut other = good.clone();
    let at = "sealed=".len() + 40;
    let digit = if &good[at..=at] == "0" { "1" } else { "0" };
    other.replace_range(at..=at, digit);
    for bad in [
        &changed,
        &other,
        &good[..good.len() - 2],
        &good[..good.len() - 1],
        "sealed=",
        "sealed=00",
        "sealed=\u{e9}\u{e9}",
        &sealed(&page.token(), "/marketplaces", &form),
        &sealed(&key, "/price", &form),
    ] {
        assert_eq!(status("/marketplaces", bad), 400, "{bad}");
    }
    assert_eq!(status("/price", &good), 400);
    // It needs all that an open one needs.
    let bare = sealed(&key, "/marketplaces", &encoded(&[("of:alpha", "yes")]));
    assert_eq!(status("/marketplaces", &bare), 403);
    assert_eq!(status("/marketplaces", &good), 303);
    page.get("/price").says("Alpha");
    // The page's own script knows what is the longest that is read.
    for (length, status_of_it) in [(32_716, 303), (32_717, 413)] {
        let mut long = format!("{form}&x=");
        long.push_str(&"x".repeat(length - long.len()));
        let long = sealed(&key, "/marketplaces", &long);
        assert_eq!(status("/marketplaces", &long), status_of_it, "{length}");
    }
}

/// A choice that cannot be taken leaves every answer as it was.
#[test]
fn a_refused_choice_changes_nothing() {
    let page = Page::opened(&host(), kit(false));
    let before = answered(&page);
    for names in [
        &[("of:alpha", "yes"), ("of:unknown", "yes")][..],
        &[("of:unknown", "yes")],
    ] {
        assert_eq!(page.form("/marketplaces", names).status, 422);
        let after = page.get("/review");
        assert_eq!(
            (after.status, &after.body),
            (200, &before.body),
            "{names:?}"
        );
    }
}

#[test]
fn nobody_gets_in_without_the_link() {
    let machine = host();
    let before = machine.content();
    let mut page = Page::start(&machine, kit(false), true, limits());
    let paths = [
        "/",
        "/marketplaces",
        "/keys",
        "/price",
        "/priority",
        "/last",
        "/review",
        "/run",
        "/licences",
        "/nothing",
    ];
    let closed = |reply: &Reply, what: &str| {
        assert_eq!(reply.status, 403, "{what}");
        let text = reply.whole_text();
        // It says nothing of the machine, and gives nothing that a form needs.
        for never in ["Simulated", "Alpha"] {
            assert!(!text.contains(never), "{text}");
        }
        assert!(reply.field("token").is_none());
        assert!(reply.header("set-cookie").is_none());
    };
    for path in paths {
        closed(&page.get(path), path);
        closed(&page.post_to(path, &[("token", "x")]), path);
    }
    closed(&page.post_to("/stop", &[]), "/stop");
    for cookie in ["hostmux-1=x", &format!("hostmux={}", page.code())] {
        closed(&page.ask("GET", "/", &[("Cookie", cookie)], ""), cookie);
    }

    // To look at the link uses nothing up: a chat or a scanner may do it first.
    let link = format!("/open?code={}", page.code());
    let entrance = page.get(&link);
    assert_eq!(entrance.status, 200);
    assert!(!entrance.whole_text().contains("Simulated"));
    assert!(entrance.header("set-cookie").is_none());
    closed(&page.post_to("/open", &[("code", "wrong")]), "a wrong code");
    closed(&page.post_to("/open", &[]), "no code");
    page.open();
    assert_eq!(page.get("/").status, 200);
    // Whoever is in comes in again. For everybody else the link is used up.
    assert_eq!(page.get(&link).header("location"), Some("/"));
    let mine = page.cookie.lock().expect("the cookie").take();
    closed(&page.post_to("/open", &[("code", &page.code())]), "used");
    *page.cookie.lock().expect("the cookie") = mine;
    assert_eq!(page.stop(), Ended::Stopped);
    support::assert_same(&machine.content(), &before, "nothing was done");
    assert!(machine.calls().is_empty());
}

/// Another website that is open in the same browser, and a name that was made to lead here.
#[test]
fn nobody_else_gets_the_browser_to_do_anything() {
    let machine = host();
    let page = Page::opened(&machine, kit(false));
    let review = answered(&page);
    let token = page.token();
    let given = consent(&review);
    let mut fields = given.pairs();
    fields.push(("token", &token));
    let body = page::encoded(&fields);
    let port = page.address.split_once(':').expect("a port").1.to_owned();
    let other = format!("rebound.example:{port}");
    for headers in [
        &[("Host", other.as_str())][..],
        &[("Host", "")],
        &[("Origin", "http://other.example")],
        &[("Origin", "null")],
        &[("Origin", "")],
        &[("Sec-Fetch-Site", "cross-site")],
        &[("Sec-Fetch-Site", "same-site")],
        &[("Cookie", "")],
    ] {
        let reply = page.ask("POST", "/review", headers, &body);
        assert_eq!(reply.status, 403, "{headers:?}");
        assert!(!reply.whole_text().contains("Alpha"));
        let reply = page.ask("GET", "/review", &headers[..1], "");
        let is_look = headers[0] == ("Origin", "");
        assert_eq!(reply.status == 200, is_look, "{headers:?}");
    }
    // A form of ours alone holds the token.
    let without: Vec<_> = fields
        .iter()
        .copied()
        .filter(|(name, _)| *name != "token")
        .collect();
    assert_eq!(page.post_to("/review", &without).status, 403);
    // A form of another kind, which another site may send without asking.
    for kind in [
        "text/plain",
        "multipart/form-data; boundary=x",
        "application/json",
        "",
    ] {
        let reply = page.ask("POST", "/review", &[("Content-Type", kind)], &body);
        assert_eq!(reply.status, 415, "{kind:?}");
    }
    assert!(machine.calls().is_empty(), "something was done");
}

/// Nothing is changed by a look, whatever is in its path.
#[test]
fn a_look_changes_nothing() {
    let machine = host();
    let page = Page::opened(&machine, kit(false));
    let review = answered(&page);
    let token = page.token();
    let given = consent(&review);
    let mut fields = given.pairs();
    fields.push(("token", &token));
    let query = page::encoded(&fields);
    for path in ["/review", "/stop", "/run", "/marketplaces", "/keys"] {
        page.get(&format!("{path}?{query}"));
    }
    for method in ["HEAD", "PUT", "DELETE", "OPTIONS", "PATCH", "TRACE"] {
        assert_eq!(
            page.ask(method, "/review", &[], &query).status,
            405,
            "{method}"
        );
    }
    assert!(machine.calls().is_empty());
    assert_eq!(page.get("/").status, 200, "it was not stopped");
}

#[test]
fn every_answer_is_guarded_and_no_page_is_kept() {
    let page = Page::opened(&host(), kit(false));
    let mut replies = vec![page.get("/none"), page.ask("PUT", "/", &[], "")];
    replies.push(page.ask("GET", "/", &[("Host", "other.example")], ""));
    replies.push(page.form("/marketplaces", ALPHA));
    let paths = ["/", "/marketplaces", "/price", "/licences", "/open?code=x"];
    replies.extend(paths.map(|path| page.get(path)));
    replies.push(page.send("nonsense\r\n\r\n"));
    for reply in &replies {
        assert_eq!(
            reply.header("cache-control"),
            Some("no-store"),
            "{}",
            reply.head
        );
    }
    let files = [
        ("/files/cdaq-tokens.css", "text/css; charset=utf-8"),
        ("/files/tokens.css", "text/css; charset=utf-8"),
        ("/files/page.css", "text/css; charset=utf-8"),
        ("/files/htmx.js", "text/javascript; charset=utf-8"),
        ("/files/typefaces.css", "text/css; charset=utf-8"),
        #[cfg(feature = "usage")]
        ("/files/usage.css", "text/css; charset=utf-8"),
        #[cfg(feature = "usage")]
        ("/files/usage.js", "text/javascript; charset=utf-8"),
    ];
    for (path, kind) in files {
        let reply = page.get(path);
        assert_eq!(
            (reply.status, reply.header("content-type")),
            (200, Some(kind))
        );
        replies.push(reply);
    }
    for reply in &replies {
        let policy = reply.header("content-security-policy").expect("a policy");
        assert!(policy.contains("default-src 'none'") && !policy.contains("unsafe"));
        assert_eq!(reply.header("x-content-type-options"), Some("nosniff"));
        assert_eq!(reply.header("x-frame-options"), Some("DENY"));
        assert_eq!(reply.header("referrer-policy"), Some("same-origin"));
        assert_eq!(
            reply.header("cross-origin-resource-policy"),
            Some("same-origin")
        );
    }
}

#[test]
fn what_is_too_much_is_refused() {
    let page = Page::opened(&host(), kit(false));
    let long = "x".repeat(65 * 1024);
    assert_eq!(page.ask("POST", "/keys", &[], &long).status, 413);
    assert_eq!(page.get(&format!("/{}", "x".repeat(9000))).status, 413);
    assert_eq!(page.get("/").status, 200);

    // Someone who only opens connections gets no more than there are, and the page is back
    // once their time is over.
    let limits = Limits {
        connections: 4,
        request: Duration::from_millis(300),
        ..limits()
    };
    let page = Page::start(&host(), kit(false), true, limits);
    let link = format!("/open?code={}", page.code());
    let mut idle: Vec<TcpStream> = Vec::new();
    for _ in 0..12 {
        let mut stream = TcpStream::connect(&page.address).expect("a connection");
        // One that sends a little at a time is no better.
        let _ = stream.write_all(b"GET / HT");
        idle.push(stream);
    }
    let limit = Instant::now() + Duration::from_secs(20);
    loop {
        let request = format!("GET {link} HTTP/1.1\r\nHost: {}\r\n\r\n", page.address);
        let answered =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| page.send(&request)));
        if answered.is_ok_and(|reply| reply.status == 200) {
            break;
        }
        assert!(Instant::now() < limit, "it never came back");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_server_ends_when_nobody_uses_it() {
    let short = Duration::from_millis(80);
    let not_opened = Limits {
        link: short,
        ..limits()
    };
    let mut page = Page::start(&host(), kit(false), true, not_opened);
    let ended = page.thread.take().expect("the server").join();
    assert_eq!(ended.expect("it ends"), Ended::NotOpened);

    let unused = Limits {
        idle: Duration::from_millis(400),
        ..limits()
    };
    let mut page = Page::start(&host(), kit(false), true, unused);
    page.open();
    // Whoever has no session does not keep it here.
    let thread = page.thread.take().expect("the server");
    let limit = Instant::now() + Duration::from_secs(20);
    let ended = loop {
        if let Some(ended) = thread.ends_within(Duration::from_millis(10)) {
            break ended;
        }
        assert!(Instant::now() < limit, "it stays for a stranger");
        if let Ok(mut stream) = TcpStream::connect(&page.address) {
            let _ = write!(stream, "GET / HTTP/1.1\r\nHost: {}\r\n\r\n", page.address);
        }
    };
    assert_eq!(ended, Ended::Unused);
}

/// The system may have no thread to give. That ends a connection, and not the process, in which
/// a run may be.
#[test]
fn a_connection_that_gets_no_thread_is_closed() {
    let none = Limits {
        // More than any machine has.
        stack: usize::MAX - 0xffff,
        connections: 4,
        link: Duration::from_secs(2),
        ..limits()
    };
    let mut page = Page::start(&host(), kit(false), true, none);
    // More than there are places: each is free again.
    for _ in 0..8 {
        let mut stream = TcpStream::connect(&page.address).expect("a connection");
        let _ = write!(stream, "GET / HTTP/1.1\r\nHost: {}\r\n\r\n", page.address);
        let mut answer = Vec::new();
        let _ = stream.read_to_end(&mut answer);
        assert!(answer.is_empty());
    }
    let ended = page.thread.take().expect("the server").join();
    assert_eq!(ended.expect("it goes on until its end"), Ended::NotOpened);
}

/// A build that unwinds: a page that panics ends its own connection, and gives its place back.
#[test]
fn a_connection_that_panics_ends_no_other() {
    let machine = host();
    let few = Limits {
        connections: 4,
        ..limits()
    };
    let mut page = Page::start(&machine, kit(false), true, few);
    page.open();
    // More than there are places.
    for _ in 0..8 {
        machine.before_read(machine.reads(), |_| panic!("the test wants it"));
        assert_eq!(page.get("/").status, 0);
        assert_eq!(page.get("/licences").status, 200);
    }
    assert_eq!(page.get("/").status, 200);
    assert_eq!(page.stop(), Ended::Stopped);
}

/// Without root, or in a build that changes nothing, everything is shown and nothing is done,
/// also if the page is told to.
#[test]
fn without_root_the_page_only_shows() {
    for (is_root, can_change) in [(false, true), (true, false)] {
        let machine = host();
        if !is_root {
            machine.become_user();
        }
        let page = Page::start(&machine, kit(false), can_change, limits());
        page.open();
        assert!(page.note.is_some());
        let review = answered(&page);
        let why = page.note.clone().expect("why").replace('`', "");
        let why = why.split(',').next().expect("a part");
        review.says(why);
        page.get("/").says(why);
        assert!(!review.body.contains("action=\"/review\""));
        let digest = "0".repeat(64);
        let fields = [
            ("yes", "yes"),
            ("plan", &digest),
            ("risk:alpha-reliability", "yes"),
        ];
        let reply = page.form("/review", &fields);
        assert_eq!(reply.status, 422);
        assert!(
            page.get("/run").header("location").is_some(),
            "there is no run"
        );
        assert!(machine.calls().is_empty(), "{:?}", machine.calls());
    }
}

/// Every yes that a terminal asks for is asked here too, and the server sees to it.
#[test]
fn the_plan_needs_every_yes() {
    let machine = host();
    let page = Page::opened(&machine, kit(false));
    let review = answered(&page);
    let all = consent(&review);
    let names: Vec<String> = all
        .pairs()
        .iter()
        .map(|(name, _)| (*name).to_owned())
        .collect();
    assert_eq!(names, ["plan", "risk:alpha-reliability", "yes"]);
    for name in &names {
        let reply = page.form(
            "/review",
            &consent(&page.get("/review")).without(name).pairs(),
        );
        assert_eq!(reply.status, 422, "without {name}");
        reply.says("This is not done yet");
    }
    for (name, value) in [
        ("yes", "Yes"),
        ("yes", "y"),
        ("risk:alpha-reliability", "on"),
    ] {
        let given = consent(&page.get("/review"));
        let mut given = given.pairs();
        given.retain(|(known, _)| *known != name);
        given.push((name, value));
        assert_eq!(page.form("/review", &given).status, 422, "{name}={value}");
    }
    // A plan that is another one by now, because an answer or the machine changed.
    let old = consent(&page.get("/review"));
    page.goes_on("/priority", &[("priority", "on_demand_first")], "/review");
    let reply = page.form("/review", &old.pairs());
    assert_eq!(reply.status, 422);
    reply
        .says("The plan changed since this page was opened")
        .says("alpha-paused");
    assert!(machine.calls().is_empty());
}

/// The plan that is done is the one that was read, also if the machine changes in the very
/// moment after the yes.
#[test]
fn a_machine_that_changed_after_the_yes_is_left_alone() {
    let machine = host();
    let page = Page::opened(&machine, kit(false));
    let review = answered(&page);
    // Somebody at a terminal is faster.
    let run = support::run(&machine, &kit(false), support::SETUP);
    assert_eq!(run.exit, Exit::Ok);
    let calls = machine.calls().len();
    let reply = page.form("/review", &consent(&review).pairs());
    assert_eq!(reply.status, 303, "{}", reply.whole_text());
    let end = page.run_ends();
    assert_eq!(end.headline(), "Nothing was changed");
    end.says("The plan changed since you read it");
    assert_eq!(machine.calls().len(), calls);
}

/// If the plan cannot be done any more in that moment, the page says why, and what comes next.
#[test]
fn a_plan_that_cannot_be_done_after_the_yes_is_told_with_its_reason() {
    type Prepares = fn(&SimulatedHost);
    let cases: [(Prepares, &str, &str); 2] = [
        (
            |machine| machine.put("/usr/lib/os-release", "ID=debian\nVERSION_ID=\"12\"\n"),
            "hostmux needs Ubuntu 22.04 or 24.04",
            "Put this right. Then look at the plan as it is now, and say yes to that one",
        ),
        (
            |machine| machine.break_down("nvidia-smi"),
            "This cannot be told: the GPUs cannot be read: nvidia-smi does not answer",
            "Look at the plan as it is now, and say yes to that one if nothing is in its way",
        ),
    ];
    for (prepares, why, next) in cases {
        let machine = host();
        let page = Page::opened(&machine, kit(false));
        let review = answered(&page);
        prepares(&machine);
        let reply = page.form("/review", &consent(&review).pairs());
        assert_eq!(reply.status, 303, "{}", reply.whole_text());
        let end = page.run_ends();
        assert_eq!(end.headline(), "Nothing was changed");
        end.says("The plan was not done, for this reason")
            .says(why)
            .says(next)
            .says("See the plan as it is now");
        assert!(machine.calls().is_empty(), "{:?}", machine.calls());
    }
}

/// No key is in an answer, in what is printed, in the record or anywhere but in its own file,
/// and neither is one that cannot be one.
#[test]
fn no_key_comes_back() {
    let machine = host();
    let page = Page::opened(&machine, kit(false));
    page.goes_on("/marketplaces", ALPHA, "/price");
    page.goes_on("/price", PRICES, "/priority");
    page.goes_on("/priority", NEVER, "/last");
    page.goes_on("/last", &[], "/review");
    let bad = format!("{KEY} \u{e9}");
    let reply = page.form("/keys", &[("key:alpha:main", &bad)]);
    assert_eq!(reply.status, 422);
    reply.says("This cannot be a key");
    assert_eq!(reply.value("key:alpha:main"), None);
    assert_eq!(page.form("/keys", ALPHA_KEY).status, 303);
    let keys = page.get("/keys");
    keys.says("hostmux has your main key");
    assert_eq!(keys.value("key:alpha:main"), None);
    page.get("/review");
    page.form(
        "/review",
        &[("yes", KEY), ("plan", KEY), ("risk:alpha-reliability", KEY)],
    );
    let end = page.does_it();
    assert_eq!(end.headline(), "This machine is set up");
    page.get("/");
    let said = page.said();
    // What was typed into the field for the yes is shown again there, and that one alone.
    assert_eq!(said.matches(KEY).count(), 1, "a key came back");
    let content = machine.content();
    for (path, item) in &content.items {
        let has = match item {
            Item::File(file) => String::from_utf8_lossy(&file.bytes).contains(KEY),
            _ => false,
        };
        assert_eq!(has, path == KEY_FILE, "{path}");
    }
    assert!(content.items.contains_key(KEY_FILE));
    assert!(machine.calls().iter().all(|call| !call.contains(KEY)));
}

/// While a run goes on, no form changes an answer, starts another run or stops the page.
#[test]
fn nothing_is_taken_while_a_run_goes_on() {
    let machine = host();
    let mut page = Page::opened(&machine, kit(false));
    let review = answered(&page);
    let yes = consent(&review);
    // The run stands still in the middle until the test lets it go on.
    let (go_on, waits) = std::sync::mpsc::channel::<()>();
    let (tell, is_there) = std::sync::mpsc::channel::<()>();
    machine.before_call(4, move |_| {
        let _ = tell.send(());
        let _ = waits.recv();
    });
    assert_eq!(page.form("/review", &yes.pairs()).status, 303);
    is_there.recv().expect("the run is there");
    // The machine answers nothing meanwhile, so whatever looks at it hangs here.
    for (path, fields) in [
        ("/marketplaces", ALPHA),
        ("/keys", ALPHA_KEY),
        ("/price", PRICES),
        ("/priority", NEVER),
        ("/last", &[]),
        ("/review", &yes.pairs()),
        ("/stop", &[]),
        ("/do", &[("what", "uninstall")]),
    ] {
        let reply = page.form(path, fields);
        assert_eq!(
            (reply.status, reply.header("location")),
            (303, Some("/run")),
            "{path}"
        );
    }
    assert!(page.get("/run").body.contains("data-screen=\"run\""));
    drop(go_on);
    assert_eq!(page.run_ends().headline(), "This machine is set up");
    assert_eq!(page.stop(), Ended::Stopped);
}

/// A wizard with an answer to every question.
fn answered_wizard<'a>(kit: &'a Kit, hosts: &Machine) -> Wizard<'a> {
    let wizard = Wizard::new(kit, hosts, None);
    let form = |fields: &[(&str, &str)]| -> Form {
        let fields = fields.iter();
        fields
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    };
    wizard.choose(&["alpha".to_owned()].into()).expect("Alpha");
    wizard.set_prices(&form(PRICES)).expect("the price");
    wizard.set_priority(&form(NEVER)).expect("the priority");
    wizard.set_last(&form(&[])).expect("the last answers");
    let _ = wizard.review();
    wizard.give(&form(ALPHA_KEY)).expect("the key");
    wizard
}

/// Every yes to the plan as it is now.
fn every_yes(wizard: &Wizard<'_>) -> Form {
    let review = wizard.review();
    assert!(review.is_ready, "{:?}", review.troubles);
    let risks = review.risks.iter().map(|risk| format!("risk:{}", risk.id));
    let mut form: Form = risks.map(|field| (field, "yes".to_owned())).collect();
    form.insert("yes".to_owned(), "yes".to_owned());
    form.insert("plan".to_owned(), review.digest);
    form
}

/// Why a yes was not taken.
#[track_caller]
fn is_refused(wizard: &Wizard<'_>, form: &Form) -> String {
    match wizard.agree(form) {
        Ok(_) => panic!("it was taken"),
        Err(wrongs) => wrongs[0].says.clone(),
    }
}

/// The yes itself asks whether a run goes on and whether this process may change anything. The
/// server asks before too, and another tab can be faster.
#[test]
fn a_whole_yes_is_refused_during_a_run_and_without_root() {
    let kit = kit(false);
    let machine = host();
    let hosts = Machine(machine.clone(), true);
    let wizard = answered_wizard(&kit, &hosts);
    let run = wizard.agree(&every_yes(&wizard)).expect("a run");
    // A tab that read the plan after that has a yes to it as well.
    let other = every_yes(&wizard);
    assert!(is_refused(&wizard, &other).contains("Setup is running now"));
    let both: Form = [("of:alpha".to_owned(), "yes".to_owned())].into();
    for wrongs in [
        wizard.choose(&["alpha".to_owned()].into()),
        wizard.give(&both),
        wizard.set_prices(&both),
        wizard.set_priority(&both),
        wizard.set_last(&both),
    ] {
        let wrongs = wrongs.expect_err("a run goes on");
        assert!(wrongs[0].says.contains("Setup is running now"));
    }
    wizard.go(run, &hosts);
    assert!(wizard.run().expect("the run").end.is_some());

    // Without root or in a build that changes nothing, a yes to the very plan is none.
    for (is_root, can_change) in [(false, true), (true, false)] {
        let machine = host();
        let wizard = answered_wizard(&kit, &Machine(machine.clone(), can_change));
        let whole = every_yes(&wizard);
        if !is_root {
            machine.become_user();
        }
        let wizard = answered_wizard(&kit, &Machine(machine.clone(), can_change));
        let why = wizard.cannot_change().expect("it only shows");
        if is_root {
            assert_eq!(every_yes(&wizard), whole);
        }
        assert_eq!(is_refused(&wizard, &whole), why);
        assert!(machine.calls().is_empty());
    }
}

/// Two tabs say yes at the same time, while a third one holds the answers. One run begins, and the
/// other yes is refused because of that run, so it was looked for after the wait and not before.
#[test]
fn two_yes_at_once_begin_one_run() {
    let kit = kit(false);
    let machine = host();
    let hosts = Machine(machine.clone(), true);
    let wizard = answered_wizard(&kit, &hosts);
    let form = every_yes(&wizard);
    let (reads, is_reading) = channel();
    let (go_on, waits) = channel::<()>();
    machine.before_read(0, move |_| {
        reads.send(()).expect("a test that listens");
        waits.recv().expect("a test that goes on");
    });
    let ended = thread::scope(|scope| {
        let third = scope.spawn(|| wizard.review());
        is_reading.recv().expect("the third tab reads");
        let yes = || scope.spawn(|| wizard.agree(&form).map_err(|wrongs| wrongs[0].says.clone()));
        let both = [yes(), yes()];
        // Both are at the lock by then. One that is late sees the run all the same.
        thread::sleep(Duration::from_millis(300));
        go_on.send(()).expect("the third tab");
        third.join().expect("no panic");
        both.map(|it| it.join().expect("no panic"))
    });
    let (begun, refused): (Vec<_>, Vec<_>) = ended.into_iter().partition(Result::is_ok);
    assert_eq!((begun.len(), refused.len()), (1, 1));
    let why = refused.into_iter().find_map(Result::err).expect("why");
    assert!(why.contains("Setup is running now"), "{why}");
}

/// Setup holds its lock for the whole run, whoever started it.
#[test]
fn two_runs_never_meet() {
    let machine = host();
    let page = Page::opened(&machine, kit(false));
    machine.set_locked(true);
    let found = page.get("/");
    assert_eq!(found.headline(), "Another setup is running");
    assert_eq!(page.form("/marketplaces", ALPHA).status, 422);
    machine.set_locked(false);
    page.get("/").says("This machine can be shared");
}

/// A page that is asked for too early leads to the first question that is open.
#[test]
fn the_questions_come_in_their_order() {
    let page = Page::opened(&host(), kit(false));
    for path in ["/keys", "/price", "/priority", "/last", "/review"] {
        assert_eq!(
            page.get(path).header("location"),
            Some("/marketplaces"),
            "{path}"
        );
    }
    assert_eq!(page.get("/run").header("location"), Some("/"));
    page.goes_on("/marketplaces", ALPHA, "/price");
    assert_eq!(page.get("/review").header("location"), Some("/price"));
    // What cannot be shared yet cannot be chosen, whatever a form says.
    for name in ["of:gamma", "of:delta", "of:epsilon", "of:beta", "of:nobody"] {
        let reply = page.form("/marketplaces", &[(name, "yes")]);
        assert_eq!(reply.status, 422, "{name}");
    }
    let list = page.get("/marketplaces");
    for name in ["gamma", "delta", "epsilon"] {
        assert!(list.field(&format!("of:{name}")).is_none(), "{name}");
    }
    list.says("Coming soon").says("Gamma");
    list.says("This build cannot connect these yet");
    let wrong = [
        ("listing:alpha", "create"),
        ("price:0", "free"),
        ("commitment:alpha:end_date", "soon"),
    ];
    let reply = page.form("/price", &wrong);
    assert_eq!(reply.status, 422);
    // What was typed is there again, and each fault is said beside its field.
    assert_eq!(reply.value("price:0").as_deref(), Some("free"));
    for field in [
        "price:0",
        "commitment:alpha:end_date",
        "commitment:alpha:minimum_bid",
    ] {
        let field = reply.field(field).expect("the field");
        assert!(field.contains("aria-invalid"), "{field}");
    }
}

/// htmx gets the part that changes, and a browser without scripts the whole page.
#[test]
fn a_part_is_sent_to_htmx_alone() {
    let page = Page::opened(&host(), kit(false));
    let part = |path: &str, from: &str| {
        let from = format!("http://{}{from}", page.address);
        let headers = [
            ("HX-Request-Type", "partial"),
            ("HX-Current-URL", from.as_str()),
        ];
        page.ask("GET", path, &headers, "")
    };
    let next = part("/marketplaces", "/");
    assert!(next.body.starts_with("<title>") && !next.body.contains("<html"));
    assert_eq!(next.header("hx-push-url"), Some("/marketplaces"));
    assert_eq!(
        part("/marketplaces", "/marketplaces").header("hx-push-url"),
        None
    );
    assert_eq!(next.header("vary"), Some("HX-Request-Type"));
    assert!(
        page.get("/marketplaces")
            .body
            .starts_with("<!doctype html>")
    );
}

/// Whoever has the port after hostmux can answer what a page loads. So a page has no address but
/// those of its links and forms, and of files that the browser compares with a digest. The same
/// goes for the styles, and for whatever attribute a page gets later.
#[track_caller]
fn loads_nothing_unchecked(page: &Page, body: &str) {
    for tag in body.split('<').skip(1) {
        let tag = tag.split('>').next().expect("its end");
        let element = tag.split_whitespace().next().unwrap_or_default();
        let mut parts = tag.split('"');
        let mut attributes = std::collections::BTreeMap::new();
        while let (Some(name), Some(value)) = (parts.next(), parts.next()) {
            let name = name.trim().trim_end_matches('=');
            let name = name.rsplit(' ').next().expect("a name");
            attributes.insert(name, value);
        }
        for (name, value) in &attributes {
            let is_address = value.starts_with('/') || value.contains("://");
            let is_loading = ["src", "srcset", "href", "xlink:href", "data", "poster"];
            if !is_address && !is_loading.contains(name) {
                // A pattern that is in the page itself.
                let is_own = *name == "fill" && value.starts_with("url(#hatch-");
                assert!(is_own || !value.contains("url("), "{tag}");
                continue;
            }
            match (element, *name) {
                ("a", "href") | ("form", "action") => {}
                // htmx asks for these, and `page.js` has each answer proven.
                (_, "hx-get" | "hx-post") => assert!(value.starts_with('/'), "{tag}"),
                // It is only a name.
                (_, "xmlns") => assert_eq!(*value, "http://www.w3.org/2000/svg"),
                ("link", "href") if value.starts_with("data:") => {}
                ("link", "href") | ("script", "src") => {
                    let digest = attributes.get("integrity").copied();
                    let file = page.get(value).body;
                    assert_eq!(digest, Some(&*for_browser(file.as_bytes())), "{tag:.99}");
                    if element == "link" {
                        let checked = file.matches("url(\"data:font/woff2;base64,").count();
                        assert_eq!(file.matches("url(").count(), checked, "{value}");
                        for never in ["@import", "image-set(", "src(", "//"] {
                            let text = file.split("url(\"").map(|it| match it.split_once("\")") {
                                Some((_, rest)) if it.starts_with("data:") => rest,
                                _ => it,
                            });
                            assert!(
                                !text.collect::<String>().contains(never),
                                "{value}: {never}"
                            );
                        }
                    }
                }
                _ => panic!("{tag:.99} loads something"),
            }
        }
    }
}

/// Every screen has one headline and few words, is made of what the policy lets through, and
/// leads only to pages that are there.
#[test]
fn every_screen_is_short_and_leads_somewhere() {
    let machine = host();
    let page = Page::opened(&machine, kit(false));
    let mut screens = vec![page.get("/"), page.get("/marketplaces")];
    page.goes_on("/marketplaces", ALPHA, "/price");
    screens.push(page.get("/price"));
    screens.push(page.goes_on("/price", PRICES, "/priority"));
    screens.push(page.goes_on("/priority", NEVER, "/last"));
    page.goes_on("/last", &[], "/review");
    screens.push(page.get("/keys"));
    for screen in &screens {
        let main = screen.body.split_once("<main").expect("the content").1;
        let main = format!("<main{}", main.split_once("</main>").expect("its end").0);
        let words = page::words(&main, false);
        let count = words.split_whitespace().count();
        assert!(count <= 70, "{count} words: {words}");
    }
    screens.push(page.goes_on("/keys", ALPHA_KEY, "/review"));
    screens.push(page.form("/review", &[]));
    screens.push(page.does_it());
    screens.extend(["/licences", "/nothing", "/open?code=x", "/run"].map(|path| page.get(path)));
    let mut paths = std::collections::BTreeSet::new();
    for screen in &screens {
        let body = &screen.body;
        if body.is_empty() {
            continue;
        }
        assert_eq!(body.matches("<h1").count(), 1);
        // Our two scripts stand before everything that is loaded and every form, and then htmx.
        let scripts: Vec<_> = body.split("<script").skip(1).collect();
        if body.contains("name=\"hostmux-key\"") {
            let [guard, own, htmx, ref usage @ ..] = scripts[..] else {
                panic!("{} scripts", scripts.len());
            };
            assert_eq!(usage.len(), usize::from(cfg!(feature = "usage")));
            for tag in usage {
                assert!(tag.starts_with(" src=\"/files/usage.js?"), "{tag:.60}");
            }
            for (tag, script) in [
                (guard, include_str!("../src/ui/files/guard.js")),
                (own, include_str!("../src/ui/files/page.js")),
            ] {
                assert!(tag.starts_with(&format!(">{script}</script>")), "{tag:.60}");
            }
            assert!(htmx.starts_with(" src=\"/files/htmx.js?"), "{htmx:.60}");
            assert!(htmx.contains("\"></script>"));
            let before = body.split_once("<script").expect("the first").0;
            for later in ["<link", "<body", "<form", "<a "] {
                assert!(!before.contains(later), "{later}");
            }
        } else {
            assert!(scripts.is_empty() && !body.contains("hx-post=\"/stop"));
        }
        // The digests in the policy hold these two. What follows is about the rest.
        let mut body = body.clone();
        for script in [
            include_str!("../src/ui/files/guard.js"),
            include_str!("../src/ui/files/page.js"),
        ] {
            body = body.replace(script, "");
        }
        loads_nothing_unchecked(&page, &body);
        // The name of what an SVG is made of, which nothing asks for.
        let body = body.replace("http://www.w3.org/2000/svg", "");
        for never in [
            " style=",
            " on",
            " hx-on",
            "js:",
            "javascript:",
            "<style",
            "hx-vals",
            "hx-headers",
            "every 1s[",
            "http://",
        ] {
            let mut tags = body.split('<').filter_map(|it| it.split('>').next());
            let found = tags.find(|tag| {
                // The words of a value are not looked at for the name of an attribute.
                let names: String = tag.split('"').step_by(2).collect();
                match never.starts_with(' ') {
                    true => names.contains(never),
                    false => tag.contains(never),
                }
            });
            assert!(found.is_none(), "{never}: {found:?}");
        }
        let styles = body.split("<link rel=\"stylesheet\"").skip(1);
        for tag in styles.chain(body.split("<script").skip(1)) {
            let tag = tag.split('>').next().expect("its end");
            let is_loaded = tag.contains("/files/");
            assert_eq!(tag.contains(" integrity=\"sha256-"), is_loaded, "{tag}");
        }
        for name in ["href", "src", "srcset", "action", "hx-get", "hx-post"] {
            let start = format!(" {name}=\"");
            let values = body.split(&start).skip(1);
            for value in values.filter_map(|rest| rest.split('"').next()) {
                match value.split_at(1) {
                    ("/", _) => drop(paths.insert(value.to_owned())),
                    ("#", id) => assert!(body.contains(&format!("id=\"{id}\"")), "{value}"),
                    ("d", _) => assert!(value.starts_with("data:image/svg+xml;base64,"), "{value}"),
                    _ => assert!(value.starts_with("https://"), "{value}"),
                }
            }
        }
        for value in body.split(" hx-target=\"#").skip(1) {
            let id = value.split('"').next().expect("an id");
            assert!(body.contains(&format!("id=\"{id}\"")), "{id}");
        }
    }
    assert!(paths.len() > 12, "{paths:?}");
    for path in paths {
        let reply = page.get(&path);
        // One that has nothing to show leads to one that has.
        assert!([200, 303, 404].contains(&reply.status), "{path}");
        assert!(
            reply.status != 404 || path == "/stop",
            "{path} is not there"
        );
    }
}

/// What a marketplace, a machine or a person sends is text and nothing else.
#[test]
fn nothing_from_outside_becomes_markup() {
    let machine = host();
    let bad = "<script>x</script><b>\"'&";
    let mut gpus = Look::gpus(&machine).expect("the GPUs");
    gpus.iter_mut().for_each(|gpu| gpu.name = bad.to_owned());
    machine.set_gpus(gpus);
    let page = Page::opened(&machine, kit(false));
    page.get("/").says(bad);
    page.goes_on("/marketplaces", ALPHA, "/price");
    let reply = page.form("/price", &[("listing:alpha", "create"), ("price:0", bad)]);
    assert_eq!(reply.status, 422);
    assert!(!page.said().contains("<script>x") && !page.said().contains("<b>"));
}

/// The program itself, which in a test build can change nothing. It prints a link that works,
/// the line for another computer, and no secret but the code.
#[test]
fn the_program_prints_the_link_and_the_tunnel() {
    let hostmux = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_hostmux"));
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    };
    for args in [
        &["ui", "--port"][..],
        &["ui", "--port", "0"],
        &["ui", "--port", "x"],
        &["ui", "--port", "70000"],
        &["ui", "--address", "0.0.0.0"],
        &["ui", "planted-key-0123456789"],
    ] {
        let run = hostmux().args(args).output().expect("it runs");
        assert_eq!(run.status.code(), Some(2), "{args:?}");
        assert!(!String::from_utf8_lossy(&run.stderr).contains("planted"));
    }
    let taken = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("a port");
    let port = taken.local_addr().expect("its number").port().to_string();
    let run = hostmux()
        .args(["ui", "--port", &port])
        .output()
        .expect("it runs");
    assert_eq!(run.status.code(), Some(1));

    let mut running = hostmux()
        .arg("ui")
        .env("SUDO_USER", "miner; rm -rf")
        .env("USER", "miner")
        .env("SSH_CONNECTION", "203.0.113.9 5000 203.0.113.7 2222")
        .spawn()
        .expect("it runs");
    let mut lines = BufReader::new(running.stdout.take().expect("its output")).lines();
    let mut next = |what: &str| loop {
        let line = lines.next().expect("more").expect("text");
        if line.contains(what) {
            return line.trim().to_owned();
        }
    };
    let link = next("http://");
    let tunnel = next("ssh ");
    let address = link.strip_prefix("http://127.0.0.1:").expect("loopback");
    let (port, code) = address.split_once("/open?code=").expect("a code");
    assert_eq!(code.len(), 64);
    let expected = format!(
        "ssh -N -o ExitOnForwardFailure=yes -L 127.0.0.1:{port}:127.0.0.1:{port} -p 2222 \
         miner@203.0.113.7"
    );
    // What is no plain name is not put into a line that somebody pastes into a shell.
    assert_eq!(tunnel, expected);
    // `ssh` itself says nothing before the browser connects.
    let refused = next("administratively prohibited");
    assert!(refused.contains("`hostmux help ui`"), "{refused}");
    let mut stream = TcpStream::connect(("127.0.0.1", port.parse().expect("a port"))).expect("it");
    let ask = format!("GET /open?code={code} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
    stream.write_all(ask.as_bytes()).expect("it is taken");
    let mut answer = String::new();
    stream.read_to_string(&mut answer).expect("an answer");
    assert!(answer.starts_with("HTTP/1.1 200 OK"), "{answer}");
    running.kill().expect("the program that this test started");
    running.wait().expect("it ends");
}
