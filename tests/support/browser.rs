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
                assert!(message.get("error").is_none(), "{method}: {message}");
                return message["result"].clone();
            }
        }
    }

    /// What some script gives.
    #[track_caller]
    pub fn eval(&mut self, script: &str) -> Value {
        let params = json!({
            "expression": script,
            "returnByValue": true,
            "awaitPromise": true,
            "userGesture": true,
        });
        let answer = self.call("Runtime.evaluate", params);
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
        while self.eval(&guarded) != true {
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
        self.wait(&format!("document.querySelector({selector})"));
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

    /// Presses a key: Tab, Enter or Space.
    pub fn press(&mut self, key: &str) {
        let (code, text) = match key {
            "Tab" => (9, ""),
            "Enter" => (13, "\r"),
            "Space" => (32, " "),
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
