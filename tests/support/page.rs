//! `hostmux ui` on a simulated machine, and a browser that is only a socket.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{self, BufRead, BufReader, Read, Write as _};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::mpsc::{Receiver, RecvError, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use hostmux::clock::ManualClock;
use hostmux::digest::hmac;
use hostmux::engine::host::{Act, Look};
use hostmux::engine::simulated::SimulatedHost;
use hostmux::recipe::Kit;
use hostmux::setup::Hosts;
use hostmux::threads;
use hostmux::ui::{Ended, Limits, serve};
use serde_json::Value;

/// The simulated machine. The build may be one that cannot change it.
pub struct Machine(pub SimulatedHost, pub bool);

impl Hosts for Machine {
    fn look(&self) -> Box<dyn Look> {
        Box::new(self.0.clone())
    }

    fn act(&self) -> Option<Box<dyn Act>> {
        self.1.then(|| Box::new(self.0.clone()) as Box<dyn Act>)
    }

    fn run(&self, _: &[u8], _: &[String]) -> io::Result<Option<i32>> {
        Err(io::Error::other("there is no release here"))
    }
}

/// An answer of the server.
#[derive(Clone, Debug)]
pub struct Reply {
    pub status: u16,
    pub head: String,
    pub body: String,
}

impl Reply {
    pub fn header(&self, name: &str) -> Option<&str> {
        let mut lines = self.head.lines().filter_map(|line| line.split_once(": "));
        let found = lines.find(|(known, _)| known.eq_ignore_ascii_case(name));
        found.map(|(_, value)| value)
    }

    /// What a person reads, without what is behind a closed link, on one line.
    pub fn text(&self) -> String {
        words(&self.body, false)
    }

    /// The same with what is behind it.
    pub fn whole_text(&self) -> String {
        words(&self.body, true)
    }

    #[track_caller]
    pub fn says(&self, what: &str) -> &Self {
        let text = self.whole_text();
        assert!(text.contains(what), "{what:?} is not in: {text}");
        self
    }

    /// The value of a field with this name.
    pub fn value(&self, name: &str) -> Option<String> {
        let tag = self.field(name)?;
        let value = tag.split_once(" value=\"")?.1.split('"').next()?;
        Some(value.to_owned())
    }

    /// The tag of the first field with this name.
    pub fn field(&self, name: &str) -> Option<&str> {
        let at = self.body.find(&format!(" name=\"{name}\""))?;
        let start = self.body[..at].rfind('<')?;
        Some(&self.body[start..start + self.body[start..].find('>')?])
    }

    /// An attribute of the tag that has this in it.
    #[track_caller]
    pub fn tag_value(&self, tag: &str, name: &str) -> String {
        let at = self.body.find(tag).expect("the tag");
        let start = self.body[..at].rfind('<').expect("its start");
        let tag = self.body[start..].split('>').next().expect("its end");
        let value = tag.split_once(&format!(" {name}=\""));
        let value = value.unwrap_or_else(|| panic!("{name} in {tag}")).1;
        value.split('"').next().expect("its end").to_owned()
    }

    pub fn headline(&self) -> String {
        let at = self.body.find("<h1").expect("a headline");
        let rest = &self.body[at..];
        words(&rest[..rest.find("</h1>").expect("its end")], true)
    }
}

/// The text of some markup.
pub fn words(html: &str, with_closed: bool) -> String {
    let mut html = html.to_owned();
    for (from, to) in [
        ("<head>", "</head>"),
        ("<title", "</title>"),
        ("<svg", "</svg>"),
    ] {
        while let Some(at) = html.find(from) {
            let end = html[at..].find(to).expect("its end") + at + to.len();
            html.replace_range(at..end, " ");
        }
    }
    while let (false, Some(at)) = (with_closed, html.find("<details>")) {
        let end = html[at..].find("</details>").expect("its end") + at;
        let summary = html[at..end].split_once("</summary>").expect("one").0;
        let summary = summary.replace("<details>", "");
        html.replace_range(at..end + "</details>".len(), &summary);
    }
    let mut text = String::new();
    let mut is_tag = false;
    for c in html.chars() {
        match c {
            '<' => is_tag = true,
            '>' if is_tag => {
                is_tag = false;
                text.push(' ');
            }
            c if !is_tag => text.push(c),
            _ => {}
        }
    }
    for (from, to) in [
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&#39;", "'"),
    ] {
        text = text.replace(from, to);
    }
    let text = text.replace("&amp;", "&");
    let words: Vec<&str> = text.split_whitespace().collect();
    // Where a command or a link ends, the tag made a space.
    let mut text = words.join(" ");
    for end in [".", ",", ":", ")", ";"] {
        text = text.replace(&format!(" {end}"), end);
    }
    text
}

/// The page while a test looks at it.
pub struct Page {
    pub address: String,
    pub link: String,
    /// Why it can change nothing, if so.
    pub note: Option<String>,
    /// The browser's cookies.
    pub cookie: Mutex<Option<String>>,
    pub thread: Option<Served>,
    /// Everything that the server answered.
    pub answers: Mutex<String>,
}

pub fn limits() -> Limits {
    Limits {
        // A test that failed does not leave it for long.
        idle: Duration::from_secs(60),
        look: Duration::from_millis(50),
        ..Limits::default()
    }
}

/// The end of a page, which a test need not wait for.
pub struct Served(Mutex<Receiver<Ended>>);

impl Served {
    /// Fails if it panicked.
    pub fn join(self) -> Result<Ended, RecvError> {
        self.0.into_inner().expect("the end").recv()
    }

    /// Waits so long for the end, and says how it ended.
    pub fn ends_within(&self, limit: Duration) -> Option<Ended> {
        self.0.lock().expect("the end").recv_timeout(limit).ok()
    }
}

impl Page {
    /// Serves this machine, and opens no link yet.
    pub fn start(host: &SimulatedHost, kit: Kit, can_change: bool, limits: Limits) -> Self {
        Self::start_at(Arc::default(), host, kit, can_change, limits)
    }

    pub fn start_at(
        clock: Arc<ManualClock>,
        host: &SimulatedHost,
        kit: Kit,
        can_change: bool,
        limits: Limits,
    ) -> Self {
        let (tell, told) = channel();
        let machine = Machine(host.clone(), can_change);
        let (end, ends) = channel();
        let served = move || {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a free port");
            let ended = serve(
                &listener,
                &kit,
                &machine,
                Some(&*clock),
                limits,
                |link, note| {
                    let told = (link.to_owned(), note.map(str::to_owned));
                    tell.send(told).expect("a test that listens");
                    Ok(())
                },
            );
            // A test may be over before the page is.
            let _ = end.send(ended.expect("the page is served"));
        };
        threads::start("page", served).expect("a thread");
        let (link, note) = told.recv().expect("a link");
        let address = link.strip_prefix("http://").expect("an address");
        let address = address.split('/').next().expect("a host").to_owned();
        Self {
            address,
            link,
            note,
            cookie: Mutex::default(),
            thread: Some(Served(Mutex::new(ends))),
            answers: Mutex::default(),
        }
    }

    /// The same with the link opened.
    pub fn opened(host: &SimulatedHost, kit: Kit) -> Self {
        let page = Self::start(host, kit, true, limits());
        page.open();
        page
    }

    pub fn code(&self) -> String {
        self.link.split_once("code=").expect("a code").1.to_owned()
    }

    #[track_caller]
    pub fn open(&self) {
        let reply = self.post_to("/open", &[("code", &self.code())]);
        assert_eq!(reply.status, 303, "{reply:?}");
        let to = reply.header("location");
        assert!(matches!(to, Some("/" | "/status")), "{to:?}");
        let cookie = reply.header("set-cookie").expect("a session");
        let cookie = cookie.split(';').next().expect("its value").to_owned();
        *self.cookie.lock().expect("the cookie") = Some(cookie);
    }

    /// Sends a request as it is.
    pub fn send(&self, request: &str) -> Reply {
        let mut stream = TcpStream::connect(&self.address).expect("the page answers");
        let limit = Duration::from_secs(60);
        stream.set_read_timeout(Some(limit)).expect("a limit");
        stream.write_all(request.as_bytes()).expect("it is taken");
        let (mut answer, mut part) = (Vec::new(), [0; 65536]);
        let ends = Instant::now() + limit;
        while let count @ 1.. = stream.read(&mut part).expect("an answer") {
            answer.extend(&part[..count]);
            // A stream would go on and on.
            assert!(Instant::now() < ends, "the answer has no end: {request}");
        }
        let answer = String::from_utf8_lossy(&answer).into_owned();
        self.answers.lock().expect("the answers").push_str(&answer);
        let (head, body) = answer.split_once("\r\n\r\n").unwrap_or((&answer, ""));
        let status = head.get(9..12).and_then(|status| status.parse().ok());
        Reply {
            status: status.unwrap_or_default(),
            head: head.to_owned(),
            body: body.to_owned(),
        }
    }

    /// What a browser sends with these headers beside its own.
    pub fn ask(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Reply {
        self.send(&self.request(method, path, headers, body))
    }

    fn request(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> String {
        let mut request = format!("{method} {path} HTTP/1.1\r\n");
        let mut all = vec![("Host", self.address.as_str())];
        let cookie = self.cookie.lock().expect("the cookie").clone();
        if let Some(cookie) = &cookie {
            all.push(("Cookie", cookie));
        }
        let own = format!("http://{}", self.address);
        if method != "GET" {
            all.push(("Origin", &own));
            all.push(("Content-Type", "application/x-www-form-urlencoded"));
        }
        // One that a test gives replaces the browser's. An empty one takes it away.
        all.retain(|(name, _)| headers.iter().all(|(given, _)| given != name));
        all.extend(headers.iter().filter(|(_, value)| !value.is_empty()));
        for (name, value) in all {
            let _ = write!(request, "{name}: {value}\r\n");
        }
        let _ = write!(request, "Content-Length: {}\r\n\r\n{body}", body.len());
        request
    }

    /// Listens as an open page does. Gives what was answered if that is no stream.
    pub fn listen(&self, of: &str) -> Result<Ear, Reply> {
        let challenge = "0123456789abcdef".repeat(4);
        let headers = [("Hostmux-Challenge", challenge.as_str())];
        let request = self.request("GET", &format!("/live?of={of}"), &headers, "");
        let mut stream = TcpStream::connect(&self.address).expect("the page answers");
        let limit = Some(Duration::from_secs(60));
        stream.set_read_timeout(limit).expect("a limit");
        stream.write_all(request.as_bytes()).expect("it is taken");
        let mut stream = BufReader::new(stream);
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            assert!(stream.read_line(&mut head).expect("a head") > 0, "{head}");
        }
        let status = head[9..12].parse().expect("a status");
        if status != 200 {
            let mut body = String::new();
            stream.read_to_string(&mut body).expect("a body");
            return Err(Reply { status, head, body });
        }
        let key = self.key();
        Ok(Ear {
            stream,
            head,
            key,
            challenge,
            number: 0,
        })
    }

    pub fn get(&self, path: &str) -> Reply {
        self.ask("GET", path, &[], "")
    }

    pub fn post_to(&self, path: &str, fields: &[(&str, &str)]) -> Reply {
        self.ask("POST", path, &[], &encoded(fields))
    }

    /// The token that every form of ours holds.
    pub fn token(&self) -> String {
        self.get("/licences").value("token").expect("a token")
    }

    /// What a page knows the server by.
    pub fn key(&self) -> String {
        let page = self.get("/licences").body;
        let (_, rest) = page
            .split_once("name=\"hostmux-key\" content=\"")
            .expect("a key");
        rest.split('"').next().expect("its end").to_owned()
    }

    /// Sends a form of ours, and gives the answer to it.
    pub fn form(&self, path: &str, fields: &[(&str, &str)]) -> Reply {
        let token = self.token();
        let mut all = vec![("token", token.as_str())];
        all.extend(fields);
        self.post_to(path, &all)
    }

    /// Sends a form that is taken, and gives the page that it leads to.
    #[track_caller]
    pub fn goes_on(&self, path: &str, fields: &[(&str, &str)], to: &str) -> Reply {
        let reply = self.form(path, fields);
        assert_eq!(reply.status, 303, "{path}: {}", reply.whole_text());
        assert_eq!(reply.header("location"), Some(to), "after {path}");
        self.get(to)
    }

    /// Says yes to everything that the plan asks.
    pub fn agree(&self) -> Reply {
        let review = self.get("/review");
        self.form("/review", &consent(&review).pairs())
    }

    /// Waits for the end of a run.
    #[track_caller]
    pub fn run_ends(&self) -> Reply {
        let limit = Instant::now() + Duration::from_secs(60);
        loop {
            let page = self.get("/run");
            if page.body.contains("data-screen=\"ended\"") {
                return page;
            }
            assert!(Instant::now() < limit, "{}", page.whole_text());
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Says yes to the plan and waits.
    #[track_caller]
    pub fn does_it(&self) -> Reply {
        let reply = self.agree();
        assert_eq!(reply.status, 303, "{}", reply.whole_text());
        assert_eq!(reply.header("location"), Some("/run"));
        self.run_ends()
    }

    /// Stops the page from the page.
    pub fn stop(&mut self) -> Ended {
        assert_eq!(self.form("/stop", &[]).status, 200);
        let thread = self.thread.take().expect("it was not stopped yet");
        thread.join().expect("it ends")
    }

    /// Everything that was answered until now.
    pub fn said(&self) -> String {
        self.answers.lock().expect("the answers").clone()
    }
}

/// A page that listens.
pub struct Ear {
    stream: BufReader<TcpStream>,
    pub head: String,
    key: String,
    challenge: String,
    number: u64,
}

/// The proof of an event in its place.
pub fn proof_of(key: &str, challenge: &str, number: u64, event: &str) -> String {
    let signed = format!("event\n{challenge}\n{number}\n{event}");
    let proof = hmac(key.as_bytes(), signed.as_bytes());
    proof.iter().map(|byte| format!("{byte:02x}")).collect()
}

impl Ear {
    /// The next event, which has to be signed for its place. `None` at the end.
    #[track_caller]
    pub fn hears(&mut self) -> Option<Value> {
        let mut line = String::new();
        if self.stream.read_line(&mut line).expect("an event") == 0 {
            return None;
        }
        let (proof, event) = line.trim_end().split_once(' ').expect("a proof");
        let expected = proof_of(&self.key, &self.challenge, self.number, event);
        assert_eq!(proof, expected, "event {}", self.number);
        self.number += 1;
        Some(serde_json::from_str(event).expect("JSON"))
    }

    /// The first event of which this is true.
    #[track_caller]
    pub fn hears_that(&mut self, is_it: impl Fn(&Value) -> bool) -> Value {
        let limit = Instant::now() + Duration::from_secs(20);
        loop {
            let event = self.hears().expect("the stream goes on");
            if is_it(&event) {
                return event;
            }
            assert!(Instant::now() < limit, "{event}");
        }
    }
}

/// The fields of a form with their values.
pub struct Fields(BTreeMap<String, String>);

impl Fields {
    pub fn pairs(&self) -> Vec<(&str, &str)> {
        let pairs = self.0.iter();
        pairs.map(|(a, b)| (a.as_str(), b.as_str())).collect()
    }

    pub fn without(mut self, name: &str) -> Self {
        assert!(self.0.remove(name).is_some(), "{name}");
        self
    }
}

/// Every yes that a plan asks for.
pub fn consent(review: &Reply) -> Fields {
    let mut fields = BTreeMap::new();
    let names = review.body.split(" name=\"").skip(1);
    for name in names.filter_map(|rest| rest.split('"').next()) {
        let value = match name {
            "plan" => review.value("plan").expect("a digest"),
            _ if name == "yes"
                || ["risk:", "replace:", "install:"]
                    .iter()
                    .any(|of| name.starts_with(of)) =>
            {
                "yes".to_owned()
            }
            _ => continue,
        };
        fields.insert(name.to_owned(), value);
    }
    Fields(fields)
}

pub fn encoded(fields: &[(&str, &str)]) -> String {
    let encode = |text: &str| -> String {
        let bytes = text.bytes().map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' => {
                char::from(byte).to_string()
            }
            byte => format!("%{byte:02X}"),
        });
        bytes.collect()
    };
    let pairs = fields.iter();
    let pairs = pairs.map(|(name, value)| format!("{}={}", encode(name), encode(value)));
    pairs.collect::<Vec<_>>().join("&")
}
