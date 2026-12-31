//! The local interface over a real socket, held to its document.

#[path = "support/temp.rs"]
mod temp;
#[path = "support/world.rs"]
#[allow(dead_code)]
mod world;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use hostmux::adapter::{AdapterError, Scope};
use hostmux::coordinator::drift::{Finding, SURE};
use hostmux::coordinator::view::Repair;
use hostmux::coordinator::{Caller, Coordinator};
use hostmux::local::{self, Limits, OPERATIONS, Server};
use hostmux::names::Class;
use serde_json::{Value, json};
use temp::TempDir;
use world::{World, cdaq, second};
use yaml_rust2::{Yaml, YamlLoader};

/// A socket on which this test's own user is `caller`.
struct Door {
    _directory: TempDir,
    socket: PathBuf,
}

/// Serves `coordinator` to this user as `caller`. The server ends with the
/// test's process.
fn open_door(coordinator: &Arc<Coordinator>, caller: Option<Caller>, limits: Limits) -> Door {
    let directory = TempDir::new();
    let socket = directory.path().join("s");
    let listener = local::bind(&socket).expect("a socket");
    let user = nix::unistd::geteuid().as_raw();
    let callers: BTreeMap<u32, Caller> = caller.map(|caller| (user, caller)).into_iter().collect();
    let server = Server::new(coordinator.clone(), callers, limits);
    hostmux::threads::start("test", move || server.serve(&listener)).expect("a thread");
    Door {
        _directory: directory,
        socket,
    }
}

impl Door {
    fn connect(&self) -> UnixStream {
        let stream = UnixStream::connect(&self.socket).expect("a connection");
        // No test waits this long unless something is wrong.
        let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
        stream
    }

    /// Sends these bytes and reads the whole answer.
    fn raw(&self, bytes: &[u8]) -> (u16, Value) {
        let mut stream = self.connect();
        // A server that has already refused may have closed its end.
        let _ = stream.write_all(bytes);
        answer(&mut stream)
    }

    fn ask(&self, method: &str, path: &str, body: Option<&Value>) -> (u16, Value) {
        let body = body.map(Value::to_string).unwrap_or_default();
        let length = body.len();
        self.raw(
            format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nContent-Length: {length}\r\n\r\n{body}")
                .as_bytes(),
        )
    }

    fn events(&self) -> Result<BufReader<UnixStream>, (u16, Value)> {
        let mut stream = self.connect();
        let _ = stream.write_all(b"GET /v1/events HTTP/1.1\r\n\r\n");
        let mut start = [0; 12];
        stream.read_exact(&mut start).expect("a status");
        if start != *b"HTTP/1.1 200" {
            let body = read_answer(&mut stream).1;
            let status = std::str::from_utf8(&start[9..]).expect("digits");
            return Err((status.parse().expect("a number"), body));
        }
        let mut reader = BufReader::new(stream);
        let mut head = String::new();
        while head != "\r\n" {
            head.clear();
            reader.read_line(&mut head).expect("a header");
        }
        Ok(reader)
    }
}

fn answer(stream: &mut UnixStream) -> (u16, Value) {
    let (head, body) = read_answer(stream);
    let status = head.split(' ').nth(1).expect("a status");
    (status.parse().expect("a number"), body)
}

/// Reads the rest of a head, and the body.
fn read_answer(stream: &mut UnixStream) -> (String, Value) {
    // As far as its length says, like any client: what the server does with the
    // connection after that is its own affair.
    let mut reader = BufReader::new(stream);
    let mut text = String::new();
    while !text.ends_with("\r\n\r\n") {
        assert_ne!(reader.read_line(&mut text).expect("a header"), 0, "{text}");
    }
    let length = text
        .lines()
        .find_map(|line| line.strip_prefix("Content-Length: "))
        .expect("a length");
    let mut body = vec![0; length.parse().expect("a number")];
    reader.read_exact(&mut body).expect("the body");
    let body = serde_json::from_slice(&body).expect("a JSON body");
    (text, body)
}

fn next_event(reader: &mut impl BufRead) -> Value {
    let mut line = String::new();
    reader.read_line(&mut line).expect("a line");
    serde_json::from_str(&line).expect("one JSON object on a line")
}

fn code(body: &Value) -> &str {
    body["error"]["code"].as_str().expect("an error code")
}

/// Repeats until it gives something, and fails the test if it never does.
fn eventually<T>(mut attempt: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(found) = attempt() {
            return found;
        }
        assert!(start.elapsed() < Duration::from_secs(30), "it never came");
        std::thread::yield_now();
    }
}

// The document.

struct Document(Value);

/// The keywords of a schema that say nothing a value can break.
const NOTES: &[&str] = &["description", "format", "default", "then"];

impl Document {
    fn read() -> Self {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("api/local/openapi.yaml");
        let text = fs::read_to_string(path).expect("the document");
        let mut documents = YamlLoader::load_from_str(&text).expect("valid YAML");
        assert_eq!(documents.len(), 1);
        Self(to_json(documents.remove(0)))
    }

    fn follow<'a>(&'a self, value: &'a Value) -> &'a Value {
        match value["$ref"].as_str() {
            Some(path) => {
                let pointer = path.strip_prefix('#').expect("a reference inside the file");
                let found = self.0.pointer(pointer);
                found.unwrap_or_else(|| panic!("{path} is not in the document"))
            }
            None => value,
        }
    }

    fn operation(&self, method: &str, path: &str) -> &Value {
        &self.0["paths"][path][method.to_lowercase()]
    }

    /// Fails unless the document has this answer to this operation.
    fn check_answer(&self, method: &str, path: &str, kind: &str, status: u16, body: &Value) {
        let responses = &self.operation(method, path)["responses"];
        let response = self.follow(&responses[status.to_string()]);
        let schema = &response["content"][kind]["schema"];
        assert!(
            schema.is_object(),
            "{method} {path} answers {status}, which the document does not have"
        );
        if let Err(why) = self.check(schema, body) {
            panic!("{method} {path} answers {status} with {body}: {why}");
        }
    }

    /// Checks a value against a schema. It fails on a keyword it does not
    /// know, so that nothing in the document goes unchecked.
    ///
    /// It is stricter than the document, which lets answers grow: what this
    /// build answers has no field and no value that the document leaves out.
    fn check(&self, schema: &Value, value: &Value) -> Result<(), String> {
        let schema = self.follow(schema);
        let wrong = |why: &str| Err(format!("{value} {why}"));
        for (keyword, rule) in schema.as_object().expect("a schema") {
            match keyword.as_str() {
                "type" => {
                    let one = [rule.clone()];
                    let types = rule.as_array().map_or(&one[..], Vec::as_slice);
                    let fits = |name: &Value| match name.as_str().expect("a type") {
                        "object" => value.is_object(),
                        "array" => value.is_array(),
                        "string" => value.is_string(),
                        "integer" => value.as_f64().is_some_and(|number| number.fract() == 0.0),
                        "number" => value.is_number(),
                        "boolean" => value.is_boolean(),
                        "null" => value.is_null(),
                        other => panic!("an unknown type {other}"),
                    };
                    if !types.iter().any(fits) {
                        return wrong(&format!("is not of type {rule}"));
                    }
                }
                "const" => {
                    if value != rule {
                        return wrong(&format!("is not {rule}"));
                    }
                }
                "if" => {
                    if self.check(rule, value).is_ok() {
                        self.check(&schema["then"], value)?;
                    }
                }
                "enum" | "x-extensible-enum" => {
                    if !rule.as_array().expect("a list").contains(value) {
                        return wrong("is not one of the values");
                    }
                }
                "oneOf" => {
                    let fitting = rule
                        .as_array()
                        .expect("a list")
                        .iter()
                        .filter(|option| self.check(option, value).is_ok())
                        .count();
                    if fitting != 1 {
                        return wrong(&format!("fits {fitting} of the schemas and not one"));
                    }
                }
                "required" => {
                    for name in rule.as_array().expect("a list") {
                        if value.get(name.as_str().expect("a name")).is_none() {
                            return wrong(&format!("lacks {name}"));
                        }
                    }
                }
                "properties" => {
                    let is_condition = rule.as_object().is_some_and(|fields| {
                        fields.values().all(|field| field.get("const").is_some())
                    });
                    for (name, value) in value.as_object().into_iter().flatten() {
                        if !rule[name].is_null() {
                            self.check(&rule[name], value)?;
                        } else if !is_condition {
                            return wrong(&format!("has {name}, which is not in the document"));
                        }
                    }
                }
                // `properties` above refuses what this one would.
                "additionalProperties" if rule == false => {}
                "additionalProperties" => {
                    assert!(schema["properties"].is_null(), "this checks a map alone");
                    for value in value.as_object().into_iter().flat_map(|map| map.values()) {
                        self.check(rule, value)?;
                    }
                }
                "items" => {
                    for item in value.as_array().into_iter().flatten() {
                        self.check(rule, item)?;
                    }
                }
                "minItems" => {
                    let count = value.as_array().map_or(0, Vec::len);
                    if (count as u64) < rule.as_u64().expect("a number") {
                        return wrong("has too few items");
                    }
                }
                "uniqueItems" => {
                    let items = value.as_array().map_or(&[][..], Vec::as_slice);
                    let twice = |(at, item)| items[..at].contains(item);
                    if items.iter().enumerate().any(twice) {
                        return wrong("has an item twice");
                    }
                }
                "minimum" | "maximum" => {
                    let limit = rule.as_f64().expect("a number");
                    let number = value.as_f64().unwrap_or(limit);
                    if number < limit && keyword == "minimum"
                        || number > limit && keyword == "maximum"
                    {
                        return wrong("is out of range");
                    }
                }
                "pattern" => {
                    let text = value.as_str().unwrap_or_default();
                    if !matches(rule.as_str().expect("a pattern"), text) {
                        return wrong(&format!("does not match {rule}"));
                    }
                }
                note if NOTES.contains(&note) => {}
                other => panic!("the test does not know the keyword {other}"),
            }
        }
        Ok(())
    }
}

/// Matches the one form of pattern the document uses: `^text[set]{low,high}$`.
fn matches(pattern: &str, text: &str) -> bool {
    let parts = || {
        let (start, rest) = pattern.strip_prefix('^')?.split_once('[')?;
        let (set, count) = rest.strip_suffix("}$")?.split_once("]{")?;
        let (low, high) = count.split_once(',')?;
        Some((start, set, low.parse().ok()?, high.parse().ok()?))
    };
    let (start, set, low, high): (&str, &str, usize, usize) =
        parts().unwrap_or_else(|| panic!("the test does not know the pattern {pattern}"));
    let set: Vec<char> = set.chars().collect();
    let allowed = |c: char| {
        let in_range = set
            .windows(3)
            .any(|range| range[1] == '-' && (range[0]..=range[2]).contains(&c));
        in_range || (set.contains(&c) && (c != '-' || set.last() == Some(&'-')))
    };
    text.strip_prefix(start).is_some_and(|rest| {
        (low..=high).contains(&rest.chars().count()) && rest.chars().all(allowed)
    })
}

fn to_json(yaml: Yaml) -> Value {
    match yaml {
        Yaml::String(text) => Value::String(text),
        Yaml::Integer(number) => json!(number),
        Yaml::Boolean(truth) => json!(truth),
        Yaml::Null => Value::Null,
        Yaml::Array(items) => items.into_iter().map(to_json).collect(),
        Yaml::Hash(map) => map
            .into_iter()
            .map(|(key, value)| (key.into_string().expect("a text key"), to_json(value)))
            .collect(),
        other => panic!("the document has {other:?}"),
    }
}

#[test]
fn the_server_and_the_document_have_the_same_operations() {
    let document = Document::read();
    let paths = document.0["paths"].as_object().expect("paths");
    let written: BTreeSet<_> = paths
        .iter()
        .flat_map(|(path, methods)| {
            let methods = methods.as_object().expect("methods");
            // Only a build with the feature serves these, as the document says.
            let is_served = cfg!(feature = "usage") || !path.starts_with("/v1/usage");
            methods
                .iter()
                .filter(move |_| is_served)
                .map(move |(method, operation)| {
                    let id = operation["operationId"].as_str().expect("a name");
                    (method.to_uppercase(), path.clone(), id.to_owned())
                })
        })
        .collect();
    let served: BTreeSet<_> = OPERATIONS
        .iter()
        .map(|(method, path, id)| ((*method).into(), (*path).into(), (*id).into()))
        .collect();
    assert_eq!(written, served);

    // Each is there, and answers no other method.
    let world = World::new(1, &[]);
    let door = open_door(&world.start(), Some(cdaq()), Limits::default());
    for (method, path, _) in OPERATIONS {
        let path = path.replace("{id}", "x");
        if path != "/v1/events" {
            assert_ne!(door.ask(method, &path, None).0, 405, "{path}");
        }
        let (status, body) = door.ask("PUT", &path, None);
        assert_eq!((status, code(&body)), (405, "method_not_allowed"), "{path}");
    }
    for path in [
        "/",
        "/v1",
        "/v1/gpus/",
        "/v1/gpus?x=1",
        "/v1/holds/a/b/release",
    ] {
        assert_eq!(door.ask("GET", path, None).0, 404, "{path}");
    }
}

#[test]
fn every_error_code_in_the_code_is_in_the_document() {
    let source = ["src/local/mod.rs", "src/local/usage.rs"].map(|path| {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(path);
        fs::read_to_string(path).expect("the server's code")
    });
    let source = source.concat();
    let mut used = BTreeSet::new();
    // A code follows its status, or is the first thing given to `problem`.
    for (at, _) in source.match_indices('"') {
        let before = source[..at].trim_end();
        let after_status = before.strip_suffix(',').is_some_and(|before| {
            let number = before.rsplit(|c: char| !c.is_ascii_digit()).next();
            number.is_some_and(|digits| digits.len() == 3)
        });
        if after_status || before.ends_with("problem(") {
            let code = source[at + 1..].split('"').next().expect("a string");
            used.insert(code.to_owned());
        }
    }
    let document = Document::read();
    let written = document
        .0
        .pointer("/components/schemas/Error/properties/error/properties/code/x-extensible-enum")
        .and_then(Value::as_array)
        .expect("the codes");
    let written: BTreeSet<_> = written
        .iter()
        .map(|code| code.as_str().expect("a code").to_owned())
        .collect();
    assert_eq!(used, written);
}

#[test]
fn every_repair_is_in_the_document() {
    // A new one does not compile until it is given its place here.
    let next = |repair| match repair {
        Repair::Rehearsal => Some(Repair::Blocks),
        Repair::Blocks => Some(Repair::Machine),
        Repair::Machine => Some(Repair::Storage),
        Repair::Storage => Some(Repair::Setup),
        Repair::Setup => None,
    };
    let mut served: Vec<Value> = std::iter::successors(Some(Repair::Rehearsal), |last| next(*last))
        .map(|repair| json!(repair))
        .collect();
    served.push(Value::Null);
    let document = Document::read();
    let written = document
        .0
        .pointer("/components/schemas/Status/properties/repair/x-extensible-enum");
    assert_eq!(written, Some(&json!(served)));
}

fn hold(world: &World, reference: &str, gpu: usize) -> Value {
    json!({ "gpus": [world.gpu(gpu)], "disk_gb": 5, "ref": reference, "class": "on_demand" })
}

#[test]
fn every_answer_is_as_the_document_says() {
    let document = Document::read();
    let mut world = World::new(2, &[Scope::Gpu]);
    world.steps = vec![("a", "watched-1"), ("b", "second")];
    let digest = "0123456789abcdef".repeat(4);
    world.settings_digest = Some(digest.clone());
    let coordinator = world.start();
    let agent = open_door(&coordinator, Some(cdaq()), Limits::default());
    let rival = open_door(&coordinator, Some(second()), Limits::default());
    let host = open_door(&coordinator, Some(Caller::Host), Limits::default());
    let nobody = open_door(&coordinator, None, Limits::default());
    let ask = |door: &Door, method: &str, path: &str, body: Option<&Value>, expected| {
        let (status, answer) = door.ask(method, path, body);
        let operation = OPERATIONS
            .iter()
            .find(|(_, pattern, _)| {
                *pattern == path || (pattern.contains("{id}") && path.ends_with("/release"))
            })
            .expect("a path of the document");
        document.check_answer(method, operation.1, "application/json", status, &answer);
        assert_eq!(status, expected, "{method} {path}: {answer}");
        answer
    };

    // Which settings the coordinator read is for the host alone.
    for (door, told) in [
        (&agent, Value::Null),
        (&rival, Value::Null),
        (&host, json!(digest)),
    ] {
        let status = ask(door, "GET", "/v1/status", None, 200);
        assert_eq!(status.get("settings_digest"), Some(&told), "{status}");
        ask(door, "GET", "/v1/gpus", None, 200);
    }
    for (method, path, _) in OPERATIONS {
        let path = path.replace("{id}", "cdaq-1");
        let answer = ask(&nobody, method, &path, None, 403);
        assert_eq!(code(&answer), "unknown_caller");
    }

    // The whole state is the host's alone.
    let report = ask(&host, "GET", "/v1/report", None, 200);
    assert_eq!(report["status"]["settings_digest"], json!(digest));
    for door in [&agent, &rival] {
        let refused = ask(door, "GET", "/v1/report", None, 403);
        assert_eq!(code(&refused), "forbidden");
    }

    let granted = ask(
        &agent,
        "POST",
        "/v1/holds",
        Some(&hold(&world, "a", 0)),
        201,
    );
    assert_eq!(granted["phase"], "granted");
    let refused = ask(
        &rival,
        "POST",
        "/v1/holds",
        Some(&hold(&world, "a", 0)),
        409,
    );
    assert_eq!(code(&refused), "gpu_held");
    let mut standing = hold(&world, "s", 1);
    standing["standing"] = json!(true);
    standing["marketplace"] = json!("second");
    let refused = ask(&agent, "POST", "/v1/holds", Some(&standing), 403);
    assert_eq!(code(&refused), "forbidden");
    let reserved = ask(&host, "POST", "/v1/holds", Some(&standing), 201);
    assert_eq!(reserved["kind"], "standing");
    ask(&rival, "GET", "/v1/gpus", None, 200);

    let release = format!(
        "/v1/holds/{}/release",
        granted["id"].as_str().expect("an id")
    );
    let refused = ask(&rival, "POST", &release, None, 404);
    assert_eq!(code(&refused), "unknown_hold");
    let odd = json!({ "outcome": "passed" });
    ask(&agent, "POST", &release, Some(&odd), 400);
    ask(&agent, "POST", &release, None, 200);
    ask(&agent, "POST", &release, None, 404);

    let mut rehearsal = hold(&world, "r", 0);
    rehearsal["rehearsal"] = json!(true);
    let rehearsed = ask(&host, "POST", "/v1/holds", Some(&rehearsal), 201);
    let release = format!(
        "/v1/holds/{}/release",
        rehearsed["id"].as_str().expect("an id")
    );
    ask(
        &host,
        "POST",
        &release,
        Some(&json!({ "outcome": "failed" })),
        200,
    );
    let status = ask(&agent, "GET", "/v1/status", None, 200);
    assert_eq!(status["repair"], "rehearsal");

    world.markets[0].fault(|faults| {
        faults.health = Some(AdapterError::Denied("no".to_owned()));
    });
    let answer = ask(&host, "POST", "/v1/holds", Some(&rehearsal), 503);
    assert_eq!(code(&answer), "marketplace_unavailable");
    world.machine.set_broken(true);
    coordinator.tick();
    ask(&agent, "GET", "/v1/gpus", None, 503);
    ask(&agent, "GET", "/v1/status", None, 200);
    world.disk.set_full(true);
    let stands = reserved["id"].as_str().expect("an id");
    let release = format!("/v1/holds/{stands}/release");
    ask(&host, "POST", &release, None, 500);

    // Everything that a report can hold: a step that is undone, one that cannot be looked at,
    // a marketplace, a machine and a disk in trouble, and the alerts of all of that.
    world.find("a", Finding::Drifted("gone".to_owned()));
    world.find("b", Finding::Unclear("not read".to_owned()));
    coordinator.check();
    world.clock.advance(SURE);
    coordinator.check();
    let report = ask(&host, "GET", "/v1/report", None, 200);
    assert_eq!(report["repairs"][0]["step"], "a");
    assert_eq!(report["unclear"][0]["step"], "b");
    assert!(report["machine_error"].is_string() && report["storage_error"].is_string());
    assert!(
        report["marketplaces"][2]["problem"]["kind"].is_string(),
        "{report}"
    );
    assert!(!report["alerts"].as_array().expect("alerts").is_empty());
    world.machine.set_broken(false);
    world.disk.set_full(false);
    coordinator.tick();
    let answer = ask(
        &agent,
        "POST",
        "/v1/holds",
        Some(&hold(&world, "z", 0)),
        503,
    );
    assert_eq!(code(&answer), "repair_needed");
}

/// The kinds of alert that the code has are those of the document.
#[test]
fn every_kind_of_alert_is_in_the_document() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/coordinator/note.rs");
    let source = fs::read_to_string(source).expect("the code");
    let start = source
        .find("let (kind, marketplaces) = match alert")
        .expect("the kinds");
    let kinds = source[start..]
        .split("let message = ")
        .next()
        .expect("the kinds");
    // Nothing else there is in quotation marks.
    let used: BTreeSet<&str> = kinds.split('"').skip(1).step_by(2).collect();
    let document = Document::read();
    let written = document
        .0
        .pointer("/components/schemas/Alert/properties/kind/x-extensible-enum")
        .and_then(Value::as_array)
        .expect("the kinds");
    let written: BTreeSet<&str> = written.iter().filter_map(Value::as_str).collect();
    assert_eq!(used, written);
    let page = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/status.md");
    let page = fs::read_to_string(page).expect("the page on alerts");
    for kind in used {
        assert!(page.contains(&format!("| `{kind}` |")), "no row for {kind}");
    }
}

#[test]
fn the_server_refuses_the_bodies_that_the_document_refuses() {
    let document = Document::read();
    let schema = json!({ "$ref": "#/components/schemas/CreateHold" });
    let world = World::new(1, &[]);
    // Nobody can be granted anything here, so an accepted body changes nothing.
    world.machine.start_process(&world.gpu(0));
    let door = open_door(&world.start(), Some(cdaq()), Limits::default());

    let good = hold(&world, "a", 0);
    let mut bodies = vec![good.clone(), json!([]), json!("x"), json!({})];
    let values = [
        json!(null),
        json!(true),
        json!(false),
        json!(""),
        json!("GPU-1"),
        json!("on_demand"),
        json!("a b"),
        json!("x".repeat(33)),
        json!("x".repeat(129)),
        json!(-1),
        json!(0),
        json!(1.5),
        json!(5.0),
        json!(-0.0),
        json!(-5.0),
        json!(900.0),
        json!(1e6),
        json!(1e30),
        json!(900),
        json!(901),
        json!(1_000_000),
        json!(1_000_001),
        json!([]),
        json!(["GPU-1"]),
        json!(["GPU-1", "GPU-1"]),
        json!(["GPU 1"]),
        json!([7]),
        json!({}),
    ];
    let properties = document.follow(&schema)["properties"]
        .as_object()
        .expect("the properties");
    assert!(properties.len() >= 8);
    for name in properties.keys().map(String::as_str).chain(["other"]) {
        let mut without = good.clone();
        without.as_object_mut().expect("an object").remove(name);
        bodies.push(without);
        for value in &values {
            let mut changed = good.clone();
            changed[name] = value.clone();
            bodies.push(changed);
        }
    }
    let mut accepted = 0;
    for body in &bodies {
        let allowed = document.check(&schema, body);
        let (status, answer) = door.ask("POST", "/v1/holds", Some(body));
        assert_eq!(
            status != 400,
            allowed.is_ok(),
            "{body}: {answer} {allowed:?}"
        );
        accepted += usize::from(allowed.is_ok());
    }
    assert!(accepted > 10 && accepted < bodies.len() - 50, "{accepted}");
}

/// An agent made from the document must not break when an answer grows.
#[test]
fn answers_may_grow_and_requests_are_strict() {
    let document = Document::read();
    let schemas = document.0["components"]["schemas"]
        .as_object()
        .expect("the schemas");
    fn closed(at: &str, value: &Value, found: &mut Vec<String>) {
        if value["additionalProperties"] == false {
            found.push(at.to_owned());
        }
        for (name, inner) in value.as_object().into_iter().flatten() {
            closed(&format!("{at}.{name}"), inner, found);
        }
        for inner in value.as_array().into_iter().flatten() {
            closed(at, inner, found);
        }
    }
    let mut found = Vec::new();
    for (name, schema) in schemas {
        closed(name, schema, &mut found);
    }
    assert_eq!(found, ["CreateHold", "ReleaseHold"]);

    let rules = document.0["info"]["description"].as_str().expect("a text");
    for rule in ["Ignore a field", "HTTP status", "but `granted`", "`repair`"] {
        assert!(rules.contains(rule), "no rule on {rule}");
    }
    let status = &World::new(1, &[]).start().view(&cdaq()).status;
    if cfg!(feature = "usage") {
        assert_eq!(status.interface, document.0["info"]["version"]);
    } else {
        // The document says of itself which one a build without the feature serves.
        let says = format!("One without it serves {}.", status.interface);
        assert!(rules.contains(&says), "{says}");
    }
}

// Callers that misbehave.

#[test]
fn a_request_over_a_limit_or_out_of_shape_is_refused() {
    let world = World::new(1, &[]);
    let coordinator = world.start();
    let door = open_door(&coordinator, Some(cdaq()), Limits::default());
    // Only for what never arrives in whole. Anything else could be too late here on a busy
    // computer.
    let limits = Limits {
        read: Duration::from_millis(50),
        ..Limits::default()
    };
    let hasty = open_door(&coordinator, Some(cdaq()), limits);
    let long = "x".repeat(9000);
    for (request, status, expected) in [
        (format!("GET /{long} HTTP/1.1\r\n\r\n"), 413, "too_long"),
        (format!("GET / HTTP/1.1\r\nX: {long}"), 413, "too_long"),
        (
            "POST /v1/holds HTTP/1.1\r\nContent-Length: 65537\r\n\r\n".to_owned(),
            413,
            "too_long",
        ),
        ("GET /v1/status HTTP/1.1\r\n".to_owned(), 408, "too_slow"),
        (
            "POST /v1/holds HTTP/1.1\r\nContent-Length: 9\r\n\r\n{}".to_owned(),
            408,
            "too_slow",
        ),
        ("nonsense\r\n\r\n".to_owned(), 400, "bad_request"),
        (
            "POST /v1/holds HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n".to_owned(),
            400,
            "bad_request",
        ),
    ] {
        let door = if status == 408 { &hasty } else { &door };
        let (got, body) = door.raw(request.as_bytes());
        let start: String = request.chars().take(40).collect();
        assert_eq!((got, code(&body)), (status, expected), "{start}");
    }
    assert_eq!(door.ask("GET", "/v1/status", None).0, 200);
    eventually(|| (hasty.ask("GET", "/v1/status", None).0 == 200).then_some(()));
}

#[test]
fn a_user_with_too_many_connections_is_turned_away_and_nobody_else_is() {
    let world = World::new(1, &[]);
    let coordinator = world.start();
    let limits = Limits {
        connections: 3,
        streams: 2,
        ..Limits::default()
    };
    let door = open_door(&coordinator, Some(cdaq()), limits);
    let other = open_door(&coordinator, Some(second()), limits);
    let first = door.events().expect("a stream");
    let _second = door.events().expect("a stream");
    let (status, body) = door.events().expect_err("one stream too many");
    assert_eq!((status, code(&body)), (503, "too_many_connections"));

    // A third connection that says nothing takes the last place. The one that
    // was just refused may take a moment to give its place back.
    let (_silent, body) = eventually(|| {
        let silent = door.connect();
        let (status, body) = door.ask("GET", "/v1/status", None);
        (status == 503).then_some((silent, body))
    });
    assert_eq!(code(&body), "too_many_connections");
    assert_eq!(other.ask("GET", "/v1/status", None).0, 200);
    drop(_silent);
    drop(first);
    eventually(|| (door.ask("GET", "/v1/status", None).0 == 200).then_some(()));
}

/// The answer still reaches a caller that closed only its sending side.
#[test]
fn a_caller_that_has_left_is_granted_nothing() {
    let document = Document::read();
    let world = World::new(2, &[Scope::Gpu]);
    let coordinator = world.start();
    let door = open_door(&coordinator, Some(cdaq()), Limits::default());
    // Another request is being worked on until this one's caller has left. Without that, the
    // server can be quicker than this test, and grant the hold to a caller that is still there.
    let (reach, reached) = mpsc::channel();
    let (go_on, may_go_on) = mpsc::channel();
    world.markets[0].before_next_block(move |_| {
        reach.send(()).expect("the test is waiting");
        may_go_on.recv().expect("the test goes on");
    });
    let other = (coordinator.clone(), world.request("b", &[1]));
    let other = std::thread::spawn(move || other.0.create_hold(&second(), &other.1));
    reached.recv().expect("a block");
    let body = hold(&world, "a", 0).to_string();
    let length = body.len();
    let mut stream = door.connect();
    write!(
        stream,
        "POST /v1/holds HTTP/1.1\r\nContent-Length: {length}\r\n\r\n{body}"
    )
    .expect("a request");
    stream.shutdown(Shutdown::Write).expect("half a close");
    go_on.send(()).expect("the block is waiting");
    let (status, answer) = answer(&mut stream);
    document.check_answer("POST", "/v1/holds", "application/json", status, &answer);
    assert_eq!((status, code(&answer)), (409, "caller_gone"));
    let other = other.join().expect("no panic").expect("a hold");
    let book = world.disk.book();
    let holds: Vec<_> = book.holds.iter().map(|hold| &hold.id).collect();
    assert_eq!(holds, [&other.id]);
    assert_eq!(book.counts.len(), 1, "nothing was written for this caller");
    assert_eq!(
        door.ask("POST", "/v1/holds", Some(&hold(&world, "a", 0))).0,
        201
    );
}

#[test]
fn a_caller_that_sends_more_and_leaves_is_granted_nothing() {
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    let door = open_door(&coordinator, Some(cdaq()), Limits::default());
    let (reach, reached) = mpsc::channel();
    let (go_on, may_go_on) = mpsc::channel();
    world.markets[0].before_next_block(move |_| {
        reach.send(()).expect("the test is waiting");
        may_go_on.recv().expect("the test goes on");
    });
    let body = hold(&world, "a", 0).to_string();
    let length = body.len();
    let mut stream = door.connect();
    write!(
        stream,
        "POST /v1/holds HTTP/1.1\r\nContent-Length: {length}\r\n\r\n{body}"
    )
    .expect("a request");
    reached.recv().expect("a block");
    stream.write_all(b"\r\n").expect("a little more");
    drop(stream);
    go_on.send(()).expect("the block is waiting");
    // This waits until the first request is done with.
    let next = coordinator.create_hold(&second(), &world.request("b", &[0]));
    assert!(next.is_ok(), "{next:?}");
}

// The event stream.

#[test]
fn the_stream_gives_the_whole_view_and_then_each_change() {
    let document = Document::read();
    let world = World::new(1, &[Scope::Gpu]);
    let coordinator = world.start();
    let door = open_door(&coordinator, Some(cdaq()), Limits::default());
    let mut events = door.events().expect("a stream");
    let mut next = || {
        let event = next_event(&mut events);
        document.check_answer("GET", "/v1/events", "application/x-ndjson", 200, &event);
        event
    };
    assert_eq!(next()["gpus"][0]["state"], "free");
    assert!(world.markets[0].rent(&world.gpu(0), Class::OnDemand));
    coordinator.tick();
    let rented = next();
    assert_eq!(rented["gpus"][0]["holder"], "watched-1");
    world.machine.set_broken(true);
    coordinator.tick();
    assert_eq!(next()["gpus"], Value::Null);
}

#[test]
fn a_quiet_stream_shows_that_it_is_alive() {
    let world = World::new(1, &[]);
    let limits = Limits {
        heartbeat: Duration::from_millis(5),
        ..Limits::default()
    };
    let door = open_door(&world.start(), Some(cdaq()), limits);
    let mut events = door.events().expect("a stream");
    assert_eq!(next_event(&mut events)["type"], "state");
    let beat = next_event(&mut events);
    assert_eq!(beat, json!({ "type": "heartbeat" }));
    let schema = json!({ "$ref": "#/components/schemas/Event" });
    assert_eq!(Document::read().check(&schema, &beat), Ok(()));
}

#[test]
fn a_reader_that_vanished_gives_its_place_back() {
    let world = World::new(1, &[]);
    let limits = Limits {
        heartbeat: Duration::from_millis(5),
        streams: 1,
        ..Limits::default()
    };
    let door = open_door(&world.start(), Some(cdaq()), limits);
    let events = door.events().expect("a stream");
    assert!(door.events().is_err());
    drop(events);
    eventually(|| door.events().ok());
}

#[test]
fn a_reader_that_stops_reading_delays_nobody_and_is_let_go() {
    let world = World::new(200, &[]);
    let coordinator = world.start();
    let limits = Limits {
        write: Duration::from_millis(50),
        streams: 1,
        ..Limits::default()
    };
    let door = open_door(&coordinator, Some(cdaq()), limits);
    let _stuck = door.events().expect("a stream");
    // Every change is some fifty kilobytes to it, and it reads none of them.
    let request = world.request("a", &[0]);
    let _reader = eventually(|| {
        let hold = coordinator
            .create_hold(&second(), &request)
            .expect("a hold");
        coordinator
            .release_hold(&second(), &hold.id, None)
            .expect("a release");
        door.events().ok()
    });
}

// The socket.

#[test]
fn the_socket_replaces_only_a_socket() {
    let directory = TempDir::new();
    let path = directory.path().join("s");
    drop(local::bind(&path).expect("a socket"));
    assert!(path.exists(), "a run that ended leaves its socket behind");
    let _listener = local::bind(&path).expect("the next run's socket");
    let mode = fs::metadata(&path)
        .expect("the socket")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o660);

    let file = directory.path().join("f");
    fs::write(&file, "kept").expect("a file");
    assert!(local::bind(&file).is_err());
    assert_eq!(fs::read_to_string(&file).expect("the file"), "kept");
}

/// Every kind of answer about the rental record, from one that has everything in it.
#[cfg(feature = "usage")]
#[test]
fn what_is_said_of_the_record_is_as_the_document_says() {
    use hostmux::names::Marketplace;
    use hostmux::usage::earnings::{Earned, Earnings, NoStatement, Payout, Source, Statement};
    use hostmux::usage::money::Amount;
    use hostmux::usage::{Day, Usage};

    /// It gives figures once, and then refuses.
    struct Fickle(Marketplace, std::sync::atomic::AtomicBool, bool);
    impl Earnings for Fickle {
        fn marketplace(&self) -> &Marketplace {
            &self.0
        }
        fn is_reported(&self) -> bool {
            false
        }
        fn read(&self, _: Day, last: Day) -> Result<Statement, NoStatement> {
            if self.1.swap(true, std::sync::atomic::Ordering::SeqCst) {
                let permission = "read_things".to_owned();
                return Err(NoStatement::NotPermitted { permission });
            }
            let one = Amount::from_number(1.25).expect("an amount");
            let earned = Earned {
                amount: one,
                source: Source::Estimated,
                gpu: self.2.then_some(one),
                storage: None,
                bandwidth: None,
            };
            let payout = Payout {
                day: last,
                amount: one,
                state: "paid".to_owned(),
            };
            Ok(Statement {
                unit: "USD".to_owned(),
                net_of: self.2.then(|| "a fee".to_owned()),
                days: [(last, earned)].into(),
                balance: self.2.then_some(one),
                payouts: self.2.then(|| vec![payout]),
            })
        }
    }

    let document = Document::read();
    let world = World::new(2, &[Scope::Gpu]);
    let directory = TempDir::new();
    let start = |refuses: bool| {
        let fickle = |name: &str, has_all| {
            let name = Marketplace::try_from(name).expect("a name");
            Arc::new(Fickle(name, refuses.into(), has_all)) as Arc<dyn Earnings>
        };
        let readers = vec![fickle("cdaq", true), fickle("second", false)];
        let usage = Usage::new(directory.path(), world.clock.clone(), readers);
        let (parts, book) = (world.parts(), world.disk.book());
        let coordinator = Coordinator::start_recording(parts, book, usage.clone());
        (usage, Arc::new(coordinator))
    };
    let (usage, coordinator) = start(false);
    let host = open_door(&coordinator, Some(Caller::Host), Limits::default());
    let ask = |door: &Door, method: &str, path: &str, expected| {
        let (status, answer) = door.ask(method, path, None);
        let bare = path.split('?').next().expect("a path");
        document.check_answer(method, bare, "application/json", status, &answer);
        assert_eq!(status, expected, "{method} {path}: {answer}");
        answer
    };
    ask(&host, "GET", "/v1/usage", 200);
    usage.look_at_earnings();
    world.markets[0].rent(&world.gpu(1), Class::Interruptible);
    let (status, _) = host.ask(
        "POST",
        "/v1/holds",
        Some(&{
            let mut kept = hold(&world, "k", 0);
            kept["standing"] = json!(true);
            kept["marketplace"] = json!("cdaq");
            kept
        }),
    );
    assert_eq!(status, 201);
    world::tick_later(&world, &coordinator);
    // It stops, and starts again two hours later.
    world.clock.advance(Duration::from_secs(7200));
    let (usage, coordinator) = start(true);
    let host = open_door(&coordinator, Some(Caller::Host), Limits::default());
    let agent = open_door(&coordinator, Some(cdaq()), Limits::default());
    usage.look_at_earnings();
    world.markets[0].finish(&world.gpu(1));
    for _ in 0..3 {
        world::tick_later(&world, &coordinator);
    }
    let answer = ask(&host, "GET", "/v1/usage", 200);
    assert_eq!(
        answer["earnings"][0]["trouble"]["why"]["kind"],
        "not_permitted"
    );
    assert_eq!(answer["earned"][0]["amount"], "2.50");
    assert_eq!(answer["not_recorded"].as_array().map(Vec::len), Some(1));
    assert!(answer["marketplaces"][2]["median_s"].is_u64(), "{answer}");
    let report = host.ask("GET", "/v1/report", None).1;
    document.check_answer("GET", "/v1/report", "application/json", 200, &report);
    assert!(report["usage"]["idle_since"][world.gpu(1).as_str()].is_string());

    // What one marketplace earned is nothing for another one's agent, nor who had what when.
    for (method, path) in [("GET", "/v1/usage"), ("POST", "/v1/usage/clear")] {
        assert_eq!(code(&ask(&agent, method, path, 403)), "forbidden");
    }
    assert!(
        agent
            .ask("GET", "/v1/gpus", None)
            .1
            .to_string()
            .find("idle")
            .is_none()
    );
    for query in [
        "from=today",
        "to=2026-02-30",
        "x=1",
        "from=1990-01-01",
        "from=2026-02-01&to=2026-01-01",
        "from=2026-01-01&from=2026-01-01",
    ] {
        ask(&host, "GET", &format!("/v1/usage?{query}"), 400);
    }

    let file = directory.path().join("usage/2026-01.jsonl");
    let text = fs::read_to_string(&file).expect("the record");
    fs::write(&file, text.replacen("began", "x", 1)).expect("a damaged file");
    let answer = ask(&host, "GET", "/v1/usage", 200);
    let aside = &answer["set_aside"][0];
    assert_eq!(
        (&aside["month"], &aside["why"]),
        (&json!("2026-01"), &json!("damaged"))
    );
    let copy = directory.path().join("usage/2026-01.jsonl.aside-5-clock");
    fs::write(copy, "").expect("a copy");
    let answer = ask(&host, "GET", "/v1/usage", 200);
    assert_eq!(answer["set_aside"][1]["why"], "clock");
    ask(&host, "POST", "/v1/usage/clear", 200);
    let answer = ask(&host, "GET", "/v1/usage", 200);
    assert_eq!(
        (&answer["since"], &answer["set_aside"]),
        (&Value::Null, &json!([]))
    );
    fs::remove_dir_all(directory.path().join("usage")).expect("it goes");
    fs::write(directory.path().join("usage"), "no directory").expect("a file");
    ask(&host, "GET", "/v1/usage", 500);
    ask(&host, "POST", "/v1/usage/clear", 500);
    world::tick_later(&world, &coordinator);
    let report = host.ask("GET", "/v1/report", None).1;
    assert!(report["usage"]["record_error"].is_string(), "{report}");

    // One that keeps none says so.
    let door = open_door(&world.start(), Some(Caller::Host), Limits::default());
    ask(&door, "GET", "/v1/usage", 404);
    ask(&door, "POST", "/v1/usage/clear", 404);
}
