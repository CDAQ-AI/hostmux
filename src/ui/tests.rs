//! Tests of who is let in, of what a form is read as, of how a text becomes a page and of the
//! files. The pages themselves are tested over the network in `tests/ui.rs`.

use std::time::Duration;

use super::files::{FILES, INLINE, LICENCES, integrity};
use super::gate::{Gate, Refusal};
use super::html::{Html, el, void, when};
use super::pages::{said, sentence_case};
use super::{GUARDS, Limits, form};
use crate::digest::{base64, for_browser, sha256};
use crate::http::{LONGEST_BODY, Request};

const PORT: u16 = 4000;
const LONG: Duration = Duration::from_secs(600);

/// A marketplace's own words can be in a text, so only this project's addresses lead anywhere.
#[test]
fn an_address_of_others_is_no_link() {
    let own = crate::REPOSITORY;
    let is_link = |address: &str| {
        let shown = said(&format!("It says: see {address}, now."));
        let shown = shown.into_text();
        assert!(shown.contains(address), "{shown}");
        shown.contains("<a ")
    };
    assert!(is_link(own));
    assert!(is_link(&format!("{own}/issues")));
    for other in [
        "https://example.com/a".to_owned(),
        format!("{own}.example.com/a"),
        format!("{own}-other/a"),
        "https://github.com/another/one".to_owned(),
    ] {
        assert!(!is_link(&other), "{other}");
    }
}

/// One of the times in `page.js`.
fn time_of_the_page(name: &str) -> Duration {
    let start = format!("const {name} = ");
    let script = INLINE.iter().find_map(|it| it.split_once(&start));
    let (number, _) = script.expect(name).1.split_once(';').expect("its end");
    Duration::from_millis(number.parse().expect("a number"))
}

/// The page is told of more than one look before it calls itself old, and pages that listen leave
/// the browser connections for what they ask.
#[test]
fn a_page_that_listens_has_time_and_room() {
    let limits = Limits::default();
    assert!(time_of_the_page("QUIET") > 2 * limits.look);
    assert!(time_of_the_page("QUIET") < time_of_the_page("SLEPT"));
    assert!(time_of_the_page("QUIET") < time_of_the_page("POLL_LIMIT"));
    // As many as each common browser opens to one address.
    assert!(limits.listeners < 6);
    assert!(limits.listeners < limits.connections);
    assert!(limits.stream < limits.idle);
}

/// A page that keeps itself current waits longer for hostmux than hostmux does for the
/// coordinator, so one that hangs is told as that.
#[test]
fn a_page_waits_longer_than_a_look_takes() {
    let limit = time_of_the_page("POLL_LIMIT");
    // As long to send as to read.
    assert!(limit > 2 * crate::local::client::READ_LIMIT, "{limit:?}");
}

fn gate() -> Gate {
    Gate::new(PORT, LONG).expect("a gate")
}

fn request(method: &str, headers: &[(&str, &str)]) -> Request {
    let headers = headers.iter();
    Request {
        method: method.to_owned(),
        path: "/".to_owned(),
        headers: headers
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect(),
        body: Vec::new(),
    }
}

#[test]
fn a_request_has_to_name_this_server() {
    let gate = gate();
    let own = request("GET", &[("hOsT", "127.0.0.1:4000")]);
    assert_eq!(gate.is_ours(&own, false), Ok(()));
    for hosts in [
        &[][..],
        &[("Host", "")],
        &[("Host", "127.0.0.1")],
        &[("Host", "127.0.0.1:4001")],
        &[("Host", "127.0.0.1")],
        &[("Host", "localhost:4000")],
        &[("Host", "rebound.example:4000")],
        &[("Host", "localhost.rebound.example:4000")],
        &[("Host", "127.0.0.1:4000@rebound.example")],
        // Nobody can say which one was meant.
        &[("Host", "127.0.0.1:4000"), ("Host", "rebound.example:4000")],
        &[("Host", "127.0.0.1:4000"), ("host", "127.0.0.1:4000")],
    ] {
        for is_entrance in [false, true] {
            let refused = gate.is_ours(&request("GET", hosts), is_entrance);
            assert_eq!(refused, Err(Refusal::OtherHost), "{hosts:?}");
        }
    }
}

#[test]
fn a_request_of_another_site_is_refused() {
    let gate = gate();
    let ours = |method: &str, more: &[(&str, &str)], is_entrance| {
        let mut headers = vec![("Host", "127.0.0.1:4000")];
        headers.extend(more);
        gate.is_ours(&request(method, &headers), is_entrance)
    };
    let own = ("Origin", "http://127.0.0.1:4000");
    for (method, headers) in [
        ("GET", &[][..]),
        ("GET", &[own]),
        ("POST", &[own]),
        ("POST", &[own, ("Sec-Fetch-Site", "same-origin")]),
        ("GET", &[("Sec-Fetch-Site", "same-origin")]),
        ("GET", &[("Sec-Fetch-Site", "none")]),
    ] {
        assert_eq!(ours(method, headers, false), Ok(()), "{method} {headers:?}");
    }
    for (method, headers) in [
        // Nothing is changed for whoever does not say where it comes from.
        ("POST", &[][..]),
        ("DELETE", &[]),
        ("POST", &[("Origin", "null")]),
        ("POST", &[("Origin", "https://127.0.0.1:4000")]),
        ("POST", &[("Origin", "http://127.0.0.1:4001")]),
        // Another name of this machine is another site for a browser.
        ("POST", &[("Origin", "http://localhost:4000")]),
        ("POST", &[("Origin", "http://other.example")]),
        ("POST", &[own, own]),
        ("GET", &[("Origin", "http://other.example")]),
        ("GET", &[("Sec-Fetch-Site", "cross-site")]),
        // Another port of this machine, where another user of it may listen.
        ("GET", &[("Sec-Fetch-Site", "same-site")]),
        ("POST", &[own, ("Sec-Fetch-Site", "cross-site")]),
        ("GET", &[("Sec-Fetch-Site", "")]),
    ] {
        let refused = ours(method, headers, false);
        assert_eq!(refused, Err(Refusal::OtherSite), "{method} {headers:?}");
    }
    // The link can be followed from a mail or a chat. To use it cannot be asked from there.
    let from_there = &[("Sec-Fetch-Site", "cross-site")];
    assert_eq!(ours("GET", from_there, true), Ok(()));
    let refused = ours("POST", &[own, from_there[0]], true);
    assert_eq!(refused, Err(Refusal::OtherSite));
}

#[test]
fn a_code_is_good_once_and_for_a_while() {
    let gate = gate();
    let code = gate.code().expect("a code");
    assert_eq!(code.len(), 64);
    let mut other = code.clone();
    let last = if other.ends_with('0') { "1" } else { "0" };
    other.replace_range(63.., last);
    for wrong in ["", &code[..63], &other, &format!("{code}0")] {
        assert_eq!(gate.exchange(wrong), Err(Refusal::NoCode));
    }
    assert_eq!(gate.exchange(&code), Ok(()));
    assert_eq!(gate.exchange(&code), Err(Refusal::NoCode));
    assert_eq!(gate.exchange(""), Err(Refusal::NoCode));
    assert!(gate.code().is_none() && !gate.is_too_late());

    let late = Gate::new(PORT, Duration::ZERO).expect("a gate");
    assert!(late.is_too_late());
    let code = late.code().expect("a code");
    assert_eq!(late.exchange(&code), Err(Refusal::NoCode));
    assert_ne!(code, Gate::new(PORT, LONG).expect("a gate").code().unwrap());
}

#[test]
fn a_session_is_held_by_its_cookie_alone() {
    let gate = gate();
    let set = gate.set_cookie();
    for part in ["; Path=/;", "; HttpOnly;", "; SameSite=Strict\r\n"] {
        assert!(set.contains(part), "{set}");
    }
    let cookie = set.strip_prefix("Set-Cookie: ").expect("a cookie");
    let cookie = cookie.split(';').next().expect("its value");
    let holds = |cookies: &[&str]| {
        let headers: Vec<_> = cookies.iter().map(|it| ("Cookie", *it)).collect();
        gate.has_session(&request("GET", &headers)).is_ok()
    };
    assert!(holds(&[cookie]));
    assert!(holds(&[&format!("a=b; {cookie}; c=d")]));
    assert!(holds(&["a=b", cookie]));
    let value = cookie.split_once('=').expect("a value").1;
    for wrong in [
        "",
        "hostmux-4000",
        "hostmux-4000=",
        value,
        &format!("hostmux-4001={value}"),
        &format!("{cookie}0"),
        &cookie[..cookie.len() - 1],
        &format!("hostmux-4000={}", gate.token()),
        &format!("hostmux-4000={}", gate.code().expect("a code")),
    ] {
        assert!(!holds(&[wrong]), "{wrong:?}");
    }
    assert!(!holds(&[]));
    assert_eq!(gate.has_token(Some(&gate.token().to_owned())), Ok(()));
    for wrong in [None, Some(&String::new()), Some(&value.to_owned())] {
        assert_eq!(gate.has_token(wrong), Err(Refusal::NoToken));
    }
}

#[test]
fn a_form_is_read_as_a_browser_sends_it() {
    let form = form::read(b"a=1+2&b%5B%5D=%C3%A9%26%3D&c&=d&&a=3").expect("a form");
    let pairs: Vec<_> = form.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    assert_eq!(
        pairs,
        [("", "d"), ("a", "3"), ("b[]", "\u{e9}&="), ("c", "")]
    );
    for wrong in [
        &b"a=%"[..],
        b"a=%4",
        b"a=%zz",
        b"a=%+1",
        b"a=%ff",
        b"\xff=1",
    ] {
        assert!(form::read(wrong).is_none(), "{wrong:?}");
    }
    assert!(form::read(b"").expect("an empty form").is_empty());
}

#[test]
fn no_text_becomes_markup() {
    let bad = "</p><script src=\"//x\">'&amp;";
    let html = el(
        "p",
        &[("title", bad), when("hidden", true), when("inert", false)],
        Html::from([bad.into(), void("br", &[])]),
    );
    let safe = "&lt;/p&gt;&lt;script src=&quot;//x&quot;&gt;&#39;&amp;amp;";
    let expected = format!("<p title=\"{safe}\" hidden=\"\">{safe}<br></p>");
    assert_eq!(html.into_text(), expected);
}

#[test]
fn what_others_made_is_as_they_made_it() {
    let read_me = include_str!("files/README.md");
    let known: [(&str, &[u8]); 4] = [
        ("htmx/htmx.min.js", include_bytes!("files/htmx/htmx.min.js")),
        ("cdaq/tokens.css", include_bytes!("files/cdaq/tokens.css")),
        (
            "fonts/inter.woff2",
            include_bytes!("files/fonts/inter.woff2"),
        ),
        (
            "fonts/jetbrains-mono.woff2",
            include_bytes!("files/fonts/jetbrains-mono.woff2"),
        ),
    ];
    let rows = read_me.lines().filter(|line| line.starts_with("| `"));
    let rows: Vec<&str> = rows.collect();
    assert_eq!(rows.len(), known.len());
    let typefaces = FILES
        .iter()
        .find(|file| file.path == "/files/typefaces.css");
    let typefaces = std::str::from_utf8(&typefaces.expect("the typefaces").bytes).expect("text");
    for (name, bytes) in known {
        let row = rows.iter().find(|row| row.contains(&format!("`{name}`")));
        let row = row.unwrap_or_else(|| panic!("{name} has no row"));
        assert!(row.contains(&sha256(bytes)), "{name} was changed");
        let is_there = match name.ends_with(".woff2") {
            true => typefaces.contains(&format!(
                "url(\"data:font/woff2;base64,{}\")",
                base64(bytes)
            )),
            false => FILES.iter().any(|file| *file.bytes == *bytes),
        };
        assert!(is_there, "{name}");
    }
    assert_eq!(LICENCES.len(), known.len());
    assert!(LICENCES.iter().all(|(_, text)| text.len() > 400));
}

/// The browser holds the page to it: no script but the file and our own two, which it knows by
/// their digests, no other code in a page, and nothing from anywhere else.
#[test]
fn the_policy_allows_no_other_inline_code() {
    let policy = GUARDS.lines().next().expect("the policy");
    let (_, policy) = policy.split_once(": ").expect("its value");
    let rules: Vec<_> = policy.split("; ").collect();
    let [guard, page] = INLINE.map(|script| for_browser(script.as_bytes()));
    let scripts = format!("script-src 'self' '{guard}' '{page}'");
    assert_eq!(
        rules,
        [
            "default-src 'none'",
            &scripts,
            "style-src 'self'",
            "font-src data:",
            "img-src data:",
            "connect-src 'self'",
            "form-action 'self'",
            "base-uri 'none'",
            "frame-ancestors 'none'",
        ]
    );
    let ours = FILES.iter().filter(|file| file.path != "/files/htmx.js");
    let ours = ours.map(|file| std::str::from_utf8(&file.bytes).expect("text"));
    for text in ours.chain(INLINE) {
        for never in [
            "eval(",
            "innerHTML",
            "localStorage",
            "sessionStorage",
            "@import",
        ] {
            assert!(!text.contains(never), "{never}");
        }
    }
    // Nothing in them ends them, or has the browser read them in another way.
    for script in INLINE {
        for never in ["</", "<!--", "<script", "\r"] {
            assert!(!script.contains(never), "{never}");
        }
    }
    // Whatever fails in the second one fails before it has said that it is whole.
    let last = "document.documentElement.setAttribute(\"data-is-whole\", \"\");\n})();\n";
    assert!(INLINE[1].ends_with(last));
    // A browser checks nothing but scripts and styles.
    for file in FILES.iter() {
        let is_checked = file.path.ends_with(".css") || file.path.ends_with(".js");
        assert!(is_checked, "{}", file.path);
        assert_eq!(integrity(file.path), for_browser(&file.bytes));
    }
}

/// The page refuses a form that is too long for the server, and no other one.
#[test]
fn the_page_knows_how_long_a_form_may_be() {
    // In hexadecimal digits, with the value that is used once and the tag.
    let longest = (LONGEST_BODY - "sealed=".len()) / 2 - 16 - 32;
    assert!(INLINE[1].contains(&format!("const LONGEST_FORM = {longest};")));
}

#[test]
fn a_sentence_begins_with_a_capital_but_for_the_tools_name() {
    assert_eq!(
        sentence_case("its software is here"),
        "Its software is here"
    );
    assert_eq!(sentence_case("hostmux's sponsor"), "hostmux's sponsor");
    assert_eq!(sentence_case(""), "");
}

/// A browser leaves out the port that is the usual one.
#[test]
fn the_usual_port_may_be_left_out() {
    let gate = Gate::new(80, Duration::from_secs(60)).expect("a gate");
    for host in ["127.0.0.1", "127.0.0.1:80"] {
        let origin = format!("http://{host}");
        let own = request("POST", &[("Host", host), ("Origin", &origin)]);
        assert_eq!(gate.is_ours(&own, false), Ok(()), "{host}");
    }
    for host in ["localhost", "127.0.0.1:81", "rebound.example"] {
        let other = request("GET", &[("Host", host)]);
        assert_eq!(gate.is_ours(&other, false), Err(Refusal::OtherHost));
    }
}

/// However small an amount is, no two lines of a chart have the same name, and none a wrong one.
#[cfg(feature = "usage")]
#[test]
fn each_line_of_a_chart_has_its_own_name() {
    let least = [0.0, -0.002, -3.0, -8.0, -500.0];
    let most = [0.0, 0.000_3, 0.004, 0.05, 0.9, 1.7, 9.0, 48.0, 12_345.0];
    for (least, most) in least.iter().flat_map(|it| most.map(|most| (*it, most))) {
        let scale = super::charts::round_scale(least, most);
        assert!(scale.top >= most && -scale.below <= least, "{least} {most}");
        assert!((2..=5).contains(&scale.ticks.len()), "{least} {most}");
        assert!(scale.ticks.iter().any(|it| it.0 == 0.0), "{least} {most}");
        let ends = [scale.ticks.first(), scale.ticks.last()].map(|it| it.expect("a line").0);
        assert_eq!(ends, [-scale.below, scale.top], "{least} {most}");
        for (at, name) in &scale.ticks {
            let named: f64 = name.parse().expect("a number");
            assert!((named - at).abs() < 1e-9, "{most}: {name} is at {at}");
        }
    }
}
