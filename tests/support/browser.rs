//! A real browser without a window, driven over a pipe. It is Chrome or Chromium, as the
//! variable `CHROME` names it or as it is found. Nothing of it is in this repository.

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::temp::TempDir;

const KNOWN: &[&str] = &[
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Chromium.app/Contents/MacOS/Chromium",
    "/usr/bin/google-chrome",
    "/usr/bin/google-chrome-stable",
    "/usr/bin/chromium",
    "/usr/bin/chromium-browser",
];

/// How long a page may take for one thing.
const LIMIT: Duration = Duration::from_secs(30);

pub struct Browser {
    child: Child,
    to: File,
    from: Receiver<Value>,
    session: String,
    next: u64,
    /// What the page did: its requests, its console and its errors.
    pub events: Vec<Value>,
    _directory: TempDir,
}

/// The browser to use.
///
/// It fails if there is none, so that nobody takes tests that did not run for tests that passed.
fn program() -> String {
    if let Ok(named) = std::env::var("CHROME") {
        return named;
    }
    let found = KNOWN.iter().find(|path| Path::new(path).exists());
    let found = found.expect("no Chrome or Chromium was found. Name one with CHROME=<path>");
    (*found).to_owned()
}

impl Browser {
    pub fn start() -> Self {
        let directory = TempDir::new();
        let (to, from) = (directory.path().join("to"), directory.path().join("from"));
        let made = Command::new("mkfifo").args([&to, &from]).status();
        assert!(made.expect("mkfifo").success());
        // It reads what it is told from 3 and answers on 4.
        let child = Command::new("sh")
            .args([
                "-c",
                "to=$1 from=$2; shift 2; exec \"$@\" 3<\"$to\" 4>\"$from\"",
                "sh",
            ])
            .args([&to, &from])
            .arg(program())
            .args([
                "--headless=new",
                "--remote-debugging-pipe",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-background-networking",
                "--disable-component-update",
                "--disable-sync",
                "--disable-extensions",
                // Without this Chrome fetches models of its own from Google some ten seconds after
                // its start, as `downloads.html`, and puts them where a test has its downloads go.
                "--disable-features=OptimizationHints",
                "--password-store=basic",
                "--use-mock-keychain",
                "--window-size=1280,900",
            ])
            .arg(format!(
                "--user-data-dir={}",
                directory.path().join("profile").display()
            ))
            .arg("about:blank")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("sh");
        let to = OpenOptions::new().write(true).open(&to).expect("the pipe");
        let answers = BufReader::new(File::open(&from).expect("the other pipe"));
        let (tell, from) = channel();
        let listen = move || {
            for message in answers.split(0).map_while(Result::ok) {
                let message = serde_json::from_slice(&message).expect("JSON");
                if tell.send(message).is_err() {
                    break;
                }
            }
        };
        hostmux::threads::start("test", listen).expect("a thread");
        let mut browser = Self {
            child,
            to,
            from,
            session: String::new(),
            next: 0,
            events: Vec::new(),
            _directory: directory,
        };
        browser.new_tab();
        browser
    }

    /// Goes on in another tab.
    pub fn new_tab(&mut self) {
        self.session.clear();
        let target = self.call("Target.createTarget", json!({ "url": "about:blank" }));
        let attach = json!({ "targetId": target["targetId"], "flatten": true });
        let session = self.call("Target.attachToTarget", attach);
        self.session = session["sessionId"].as_str().expect("a session").to_owned();
        for domain in ["Page", "Runtime", "Network", "Log"] {
            self.call(&format!("{domain}.enable"), json!({}));
        }
    }

    /// Closes the tab that is open now.
    pub fn close_tab(&mut self) {
        self.call("Page.close", json!({}));
    }

    fn receive(&mut self, until: Instant) -> Option<Value> {
        let left = until.saturating_duration_since(Instant::now());
        let message = self.from.recv_timeout(left).ok()?;
        if message.get("method").is_some() {
            self.events.push(message.clone());
        }
        Some(message)
    }

    #[track_caller]
    pub fn call(&mut self, method: &str, params: Value) -> Value {
        let answer = self.answer(method, params);
        assert!(answer.get("error").is_none(), "{method}: {answer}");
        answer["result"].clone()
    }

    /// What the browser answers, be it that it failed.
    #[track_caller]
    fn answer(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let mut message = json!({ "id": self.next, "method": method, "params": params });
        if !self.session.is_empty() {
            message["sessionId"] = json!(self.session);
        }
        let mut bytes = message.to_string().into_bytes();
        bytes.push(0);
        self.to.write_all(&bytes).expect("the browser listens");
        let until = Instant::now() + LIMIT;
        loop {
            let message = self.receive(until);
            let message = message.unwrap_or_else(|| panic!("{method}: the browser is silent"));
            if message["id"] == self.next {
                return message;
            }
        }
    }

    /// What some script gives.
    #[track_caller]
    pub fn eval(&mut self, script: &str) -> Value {
        let answer = self.call("Runtime.evaluate", evaluated(script));
        let failure = answer.get("exceptionDetails");
        assert!(failure.is_none(), "{script}: {failure:?}");
        answer["result"]["value"].clone()
    }

    /// Waits until some script gives true.
    #[track_caller]
    pub fn wait(&mut self, script: &str) {
        let until = Instant::now() + LIMIT;
        // While a page is loaded there may be none to ask.
        let guarded =
            format!("(() => {{ try {{ return !!({script}) }} catch {{ return false }} }})()");
        // The browser answers with an error if the page is left while it is asked.
        while self.answer("Runtime.evaluate", evaluated(&guarded))["result"]["result"]["value"]
            != true
        {
            if Instant::now() > until {
                let page = self.eval("location.href + ' ' + document.body.innerText");
                panic!("{script} never came: {page}");
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Goes to a page and waits until all of it is there.
    #[track_caller]
    pub fn go(&mut self, address: &str) {
        self.call("Page.navigate", json!({ "url": address }));
        let address = json!(address.split('?').next());
        self.wait(&format!(
            "location.href.startsWith({address}) && document.readyState === 'complete'"
        ));
    }

    /// Clicks in the middle of an element, as a mouse does.
    #[track_caller]
    pub fn click(&mut self, selector: &str) {
        let selector = json!(selector);
        // Its style sheet can come after its text, and moves the element away from under the click.
        self.wait(&format!(
            "document.readyState === 'complete' && document.querySelector({selector})"
        ));
        let at = self.eval(&format!(
            "(() => {{ const e = document.querySelector({selector}); e.scrollIntoView({{block: \
             'center', behavior: 'instant'}}); const r = e.getBoundingClientRect(); \
             return [r.x + r.width / 2, r.y + r.height / 2, r.width] }})()"
        ));
        assert!(at[2].as_f64() > Some(0.0), "{selector} is not to be seen");
        for kind in ["mousePressed", "mouseReleased"] {
            let params = json!({
                "type": kind, "x": at[0], "y": at[1], "button": "left", "clickCount": 1,
            });
            self.call("Input.dispatchMouseEvent", params);
        }
    }

    /// Clicks into a field and types into it.
    #[track_caller]
    pub fn type_into(&mut self, selector: &str, text: &str) {
        self.click(selector);
        self.type_text(text);
    }

    pub fn type_text(&mut self, text: &str) {
        self.call("Input.insertText", json!({ "text": text }));
    }

    /// Presses a key by its name, such as Tab or ArrowLeft.
    pub fn press(&mut self, key: &str) {
        let (code, text) = match key {
            "Tab" => (9, ""),
            "Enter" => (13, "\r"),
            "Space" => (32, " "),
            "Escape" => (27, ""),
            "End" => (35, ""),
            "Home" => (36, ""),
            "ArrowLeft" => (37, ""),
            "ArrowRight" => (39, ""),
            other => panic!("{other}"),
        };
        let name = if key == "Space" { " " } else { key };
        for kind in ["keyDown", "keyUp"] {
            let text = if kind == "keyDown" { text } else { "" };
            let params = json!({
                "type": kind, "key": name, "code": key, "windowsVirtualKeyCode": code, "text": text,
            });
            self.call("Input.dispatchKeyEvent", params);
        }
    }

    /// Takes the network from the page, or gives it back. A stream that is open goes on.
    pub fn cut_off(&mut self, is_offline: bool) {
        let params = json!({
            "offline": is_offline, "latency": 0, "downloadThroughput": -1, "uploadThroughput": -1,
        });
        self.call("Network.emulateNetworkConditions", params);
    }

    /// Has the clock of the day jump ahead, as after the computer slept. The other clock can stand
    /// still then.
    pub fn sleep(&mut self, seconds: u32) {
        self.eval(&format!(
            "(() => {{ const real = Date.now.bind(Date); \
             Date.now = () => real() + {seconds} * 1000; }})()"
        ));
    }

    /// How often this path was asked for.
    pub fn asked_for(&mut self, path: &str) -> usize {
        self.eval("1");
        let all = self.requests().into_iter();
        all.filter(|it| it.split('?').next().unwrap_or_default().ends_with(path))
            .count()
    }

    /// Sets the width of the window, and what the person asked for of their system.
    pub fn look_as(&mut self, width: u32, media: &[(&str, &str)]) {
        let params = json!({
            "width": width, "height": 900, "deviceScaleFactor": 1, "mobile": width < 600,
        });
        self.call("Emulation.setDeviceMetricsOverride", params);
        let features = media.iter();
        let features: Vec<Value> = features
            .map(|(name, value)| json!({ "name": name, "value": value }))
            .collect();
        self.call(
            "Emulation.setEmulatedMedia",
            json!({ "features": features }),
        );
    }

    /// Keeps a picture of the whole page, if `SCREENSHOTS` names a directory for them.
    pub fn picture(&mut self, name: &str) {
        let Ok(directory) = std::env::var("SCREENSHOTS") else {
            return;
        };
        // Its text is there before its style sheet, and until then it is drawn nowhere: Chrome then
        // says that it has no width.
        self.wait("document.readyState === 'complete'");
        let params = json!({ "captureBeyondViewport": true });
        let picture = self.call("Page.captureScreenshot", params);
        let picture = picture["data"].as_str().expect("a picture").to_owned();
        std::fs::create_dir_all(&directory).expect("the directory for the pictures");
        let path = Path::new(&directory).join(format!("{name}.png"));
        std::fs::write(path, from_base64(&picture)).expect("the picture is kept");
    }

    /// What the page complained of: an error of a script, or something that the policy stopped.
    pub fn complaints(&mut self) -> Vec<String> {
        self.eval("1");
        let events = self.events.iter();
        let bad = events.filter(|event| match event["method"].as_str() {
            Some("Runtime.exceptionThrown") => true,
            Some("Log.entryAdded") => event["params"]["entry"]["level"] == "error",
            Some("Runtime.consoleAPICalled") => event["params"]["type"] == "error",
            _ => false,
        });
        bad.map(ToString::to_string).collect()
    }

    /// Waits until a request that `Fetch.enable` holds back asks for this path, and gives its
    /// number. `from` is how many events there were before.
    #[track_caller]
    pub fn paused(&mut self, from: usize, path: &str) -> String {
        let until = Instant::now() + LIMIT;
        loop {
            let mut events = self.events[from..].iter();
            let found = events.find(|event| {
                let url = event["params"]["request"]["url"]
                    .as_str()
                    .unwrap_or_default();
                let url = url.split('?').next().unwrap_or_default();
                event["method"] == "Fetch.requestPaused" && url.ends_with(path)
            });
            if let Some(event) = found {
                let id = event["params"]["requestId"].as_str();
                return id.expect("a number").to_owned();
            }
            assert!(self.receive(until).is_some(), "{path} was not asked for");
        }
    }

    /// Every address that was asked for.
    pub fn requests(&self) -> Vec<String> {
        let events = self.events.iter();
        let sent = events.filter(|event| event["method"] == "Network.requestWillBeSent");
        sent.filter_map(|event| event["params"]["request"]["url"].as_str())
            .map(str::to_owned)
            .collect()
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        // The process that this test started, and no other one.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn to_base64(bytes: &[u8]) -> String {
    let signs = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::new();
    for three in bytes.chunks(3) {
        let at = |at: usize| usize::from(three.get(at).copied().unwrap_or_default());
        let bits = at(0) << 16 | at(1) << 8 | at(2);
        for sign in 0..4 {
            let is_there = sign <= three.len();
            let known = char::from(signs[(bits >> (18 - 6 * sign)) & 63]);
            text.push(if is_there { known } else { '=' });
        }
    }
    text
}

fn from_base64(text: &str) -> Vec<u8> {
    let signs = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut bytes = Vec::with_capacity(text.len() * 3 / 4);
    let (mut held, mut bits) = (0_u32, 0);
    for sign in text.bytes() {
        let Some(value) = signs.iter().position(|it| *it == sign) else {
            break;
        };
        held = (held << 6) | u32::try_from(value).expect("six bits");
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push(u8::try_from((held >> bits) & 0xff).expect("eight bits"));
        }
    }
    bytes
}

fn evaluated(script: &str) -> Value {
    json!({
        "expression": script,
        "returnByValue": true,
        "awaitPromise": true,
        "userGesture": true,
    })
}

/// Notes from here on in `window.wasSaid` whether the page ever said this.
pub fn watch_for(browser: &mut Browser, text: &str) {
    let text = json!(text);
    browser.eval(&format!(
        "window.wasSaid = false; new MutationObserver(() => {{ window.wasSaid ||= \
         document.body.innerText.includes({text}); }}).observe(document.body, \
         {{ subtree: true, childList: true, characterData: true }})"
    ));
}

/// What a person who cannot see the page, or not well, needs of it. It gives what is wrong.
pub const FAULTS: &str = r#"(() => {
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

pub const LOOKS: [(&str, &[(&str, &str)]); 4] = [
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
pub fn is_for_everyone(browser: &mut Browser, name: &str) {
    for (look, media) in LOOKS {
        // The narrowest that WCAG asks for, a phone, a tablet, and a desk.
        for width in [320, 390, 768, 1280] {
            browser.look_as(width, media);
            let faults = browser.eval(FAULTS);
            assert_eq!(faults, json!([]), "{name}, {look}, {width}");
            // A phone makes room for what is too wide, and says that this is its width. Where a
            // scrollbar takes some of the window, the page is narrower than that.
            let wide = browser.eval("document.documentElement.scrollWidth");
            let fits = wide.as_u64().is_some_and(|wide| wide <= u64::from(width));
            assert!(
                fits,
                "{name}, {look}, {width}: it is scrolled sideways, {wide} wide"
            );
            if [320, 390, 1280].contains(&width) {
                browser.picture(&format!("{name}-{look}-{width}"));
            }
        }
    }
    browser.look_as(1280, LOOKS[0].1);
}
