//! A simulated machine, a person at its terminal, and marketplaces that are
//! made up, for the tests of setup.

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::sync::{Arc, Mutex};

use hostmux::adapter::Options;
use hostmux::clock::{Clock, ManualClock};
use hostmux::engine::change::Change;
use hostmux::engine::host::{Act, Found, Look};
use hostmux::engine::record::{DIRECTORY, FILE, Record, State};
use hostmux::engine::simulated::{Content, Fault, Item, SimulatedHost};
use hostmux::engine::{Phase, Probe, Step};
use hostmux::recipe::{At, Choices, Kit, ListingChoice, ReadsKey, Recipe, Setting, list};
use hostmux::setup::person::Person;
use hostmux::setup::{self, Hosts};
use hostmux::{Exit, Session};
use serde_json::{Value, json};

/// A list with every state. No name in it is a real marketplace's.
pub const LIST: &str = "\
format: 1
marketplaces:
  - name: alpha
    title: Alpha
    label: a sponsor
    state: ready
    preselected: true
    needs_runtime: true
    ends_at: Alpha's console
    keys:
      - { name: main, says: a key of Alpha's }
    commitments:
      - { name: end_date, kind: date, says: The day the offer ends. }
      - { name: minimum_bid, kind: price, says: The least that anybody pays. }
    risks:
      - { id: alpha-reliability, says: Alpha may lower a score., source: 'https://alpha.example/risk' }
      - { id: alpha-paused, says: Alpha may pause a renter., when: on_demand_first }
  - name: beta
    title: Beta
    state: ready
    found_by: /var/lib/beta
    ends_at: Beta's console
  - name: gamma
    title: Gamma
    state: coming_soon
  - name: delta
    title: Delta
    state: cannot_share
    reason: it wants every GPU for itself
  - name: epsilon
    title: Epsilon
    state: ready
    ends_at: Epsilon's console
";

/// Answers that choose Alpha and make a listing there.
pub const ANSWERS: &str = "\
format: 1
marketplaces:
  alpha:
    listing: create
    commitments: { end_date: 2027-03-01, minimum_bid: 0.10 }
    keys: { main: { variable: ALPHA_KEY } }
prices: { Simulated GPU: 0.42 }
accept_risks: [alpha-reliability]
";

/// The key that no test may find anywhere but in its own file.
pub const KEY: &str = "planted-key-0123456789";
pub const KEY_FILE: &str = "/etc/hostmux/alpha.key";
pub const LISTING: &str = "/etc/hostmux-alpha";

/// A marketplace's recipe that writes its key and makes a listing.
pub struct Alpha {
    /// Its listing cannot be taken back.
    pub is_final: bool,
}

fn step(
    id: &str,
    phase: Phase,
    says: &str,
    probe: impl Fn(&dyn Look, &Record) -> Probe + 'static,
) -> Step {
    Step {
        id: id.to_owned(),
        marketplace: Some("alpha".to_owned()),
        phase,
        says: says.to_owned(),
        risks: vec!["alpha-reliability".to_owned()],
        cannot_be_undone: None,
        listing: None,
        probe: Box::new(probe),
    }
}

impl Recipe for Alpha {
    fn marketplace(&self) -> Option<&str> {
        Some("alpha")
    }

    fn steps(&self, choices: &Choices, _: At<'_>) -> Vec<Step> {
        let mut steps = vec![step(
            "alpha-key",
            Phase::Connect,
            "Keep Alpha's key for the coordinator",
            |look, record| match look.find(KEY_FILE) {
                Ok(Found::File(_)) if record.key_at(KEY_FILE) == Some(State::Done) => {
                    Probe::Satisfied
                }
                // Also if the coordinator has not read it yet.
                Ok(found) if found == Found::Nothing || record.has_key_at(KEY_FILE) => {
                    Probe::Needed(vec![Change::Key {
                        path: KEY_FILE.to_owned(),
                        marketplace: "alpha".to_owned(),
                        key: "main".to_owned(),
                        owner: "hostmux".to_owned(),
                    }])
                }
                Ok(_) => Probe::Blocked("another key is there".to_owned()),
                Err(error) => Probe::Unknown(error.0),
            },
        )];
        if choices.chosen["alpha"].listing == Some(ListingChoice::Create) {
            let mut list = step(
                "alpha-listing",
                Phase::List,
                "Make the listing on Alpha",
                |look, _| match look.find(LISTING) {
                    Ok(Found::Directory { .. }) => Probe::Satisfied,
                    Ok(_) => Probe::Needed(vec![Change::Directory {
                        path: LISTING.to_owned(),
                        mode: 0o755,
                        owner: "root".to_owned(),
                    }]),
                    Err(error) => Probe::Unknown(error.0),
                },
            );
            if self.is_final {
                list.cannot_be_undone = Some("only you end it".to_owned());
            }
            steps.push(list);
        }
        steps
    }

    fn is_watched(&self) -> bool {
        true
    }

    fn can_be_watched(&self, options: &Options, read: ReadsKey<'_>) -> Option<Result<(), String>> {
        let file = options.key_file.as_ref()?;
        Some(read(file).map(drop))
    }

    fn setting(&self, _: &Choices, _: At<'_>) -> Option<Setting> {
        Some(Setting::Watched(json!({
            "marketplace": "alpha",
            "machine": 1,
            "key_file": KEY_FILE,
        })))
    }
}

/// The kit of a build without Epsilon, and with a recipe for Alpha alone.
pub fn kit(is_final: bool) -> Kit {
    kit_with(is_final, Vec::new())
}

/// The same with the recipes of others beside Alpha's.
pub fn kit_with(is_final: bool, others: Vec<Box<dyn Recipe>>) -> Kit {
    let mut recipes: Vec<Box<dyn Recipe>> = vec![Box::new(Alpha { is_final })];
    recipes.extend(others);
    let list = list::read(LIST).expect("the list");
    let mut kit = Kit::new(list, |name| name != "epsilon", recipes);
    kit.can_displace = true;
    kit
}

/// Someone who types these lines.
#[derive(Default)]
pub struct Typist {
    pub is_there: bool,
    pub lines: VecDeque<String>,
    pub unseen: VecDeque<String>,
    /// What happens while they read the last question.
    pub meanwhile: Option<Box<dyn FnOnce()>>,
}

impl Person for Typist {
    fn is_there(&self) -> bool {
        self.is_there
    }

    fn ask(&mut self) -> io::Result<Option<String>> {
        let line = self.lines.pop_front();
        if self.lines.is_empty() {
            if let Some(happens) = self.meanwhile.take() {
                happens();
            }
        }
        Ok(line)
    }

    fn ask_unseen(&mut self) -> io::Result<Option<String>> {
        Ok(self.unseen.pop_front())
    }
}

/// The simulated machine as the tool reaches it.
struct Machines(SimulatedHost, bool);

/// The hostmux that a release has, which a test plays in its own process.
type Release<'a> = &'a dyn Fn(&[u8], &[String]) -> io::Result<Option<i32>>;

/// The same with somebody who runs a release's program.
struct WithRelease<'a>(Machines, Release<'a>);

impl Hosts for WithRelease<'_> {
    fn look(&self) -> Box<dyn Look> {
        self.0.look()
    }

    fn act(&self) -> Option<Box<dyn Act>> {
        self.0.act()
    }

    fn run(&self, program: &[u8], args: &[String]) -> io::Result<Option<i32>> {
        (self.1)(program, args)
    }
}

impl Hosts for Machines {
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

pub struct Run {
    pub exit: Exit,
    pub out: String,
    pub err: String,
}

impl Run {
    /// Everything that was printed, on one line, so that where a line was broken
    /// does not matter.
    pub fn text(&self) -> String {
        let all = format!("{} {}", self.out, self.err);
        all.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    #[track_caller]
    pub fn says(&self, what: &str) {
        let text = self.text();
        assert!(text.contains(what), "{what:?} is not in: {text}");
    }
}

/// What is printed, shared with whoever wants to act on it.
#[derive(Clone, Default)]
struct Paper(Arc<Mutex<Vec<u8>>>);

impl io::Write for Paper {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().expect("the paper").extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Paper {
    fn text(&self) -> String {
        let bytes = self.0.lock().expect("the paper").clone();
        String::from_utf8(bytes).expect("text")
    }
}

/// Runs `check`, `setup` or `uninstall` on the simulated machine.
pub fn run_as(
    host: &SimulatedHost,
    kit: &Kit,
    args: &[&str],
    person: Typist,
    can_change: bool,
) -> Run {
    run_at(&ManualClock::default(), host, kit, args, person, can_change)
}

/// The same with a clock that others look at too.
pub fn run_at(
    clock: &ManualClock,
    host: &SimulatedHost,
    kit: &Kit,
    args: &[&str],
    person: Typist,
    can_change: bool,
) -> Run {
    run_by(clock, host, kit, args, person, can_change)
}

/// The same with any clock.
pub fn run_by(
    clock: &dyn Clock,
    host: &SimulatedHost,
    kit: &Kit,
    args: &[&str],
    person: Typist,
    can_change: bool,
) -> Run {
    let machines = Machines(host.clone(), can_change);
    run_on(clock, &machines, kit, args, person)
}

/// The same for an upgrade, which runs another program.
pub fn run_with_release(
    clock: &dyn Clock,
    host: &SimulatedHost,
    kit: &Kit,
    args: &[&str],
    person: Typist,
    release: Release<'_>,
) -> Run {
    let machines = WithRelease(Machines(host.clone(), true), release);
    run_on(clock, &machines, kit, args, person)
}

fn run_on(
    clock: &dyn Clock,
    machines: &dyn Hosts,
    kit: &Kit,
    args: &[&str],
    mut person: Typist,
) -> Run {
    let (out, err) = (Paper::default(), Paper::default());
    let mut session = Session {
        out: &mut out.clone(),
        err: &mut err.clone(),
        person: &mut person,
        hosts: machines,
        clock: Some(clock),
    };
    let exit = match args[0] {
        "check" => setup::check(&args[1..], kit, &mut session),
        "setup" => setup::setup(&args[1..], kit, &mut session),
        "list" => setup::list(&args[1..], kit, &mut session),
        "add" => setup::add(&args[1..], kit, &mut session),
        "remove" => setup::remove(&args[1..], kit, &mut session),
        "set" => setup::set(&args[1..], kit, &mut session),
        "reserve" => setup::reserve(&args[1..], kit, &mut session),
        "uninstall" => setup::uninstall(&args[1..], kit, &mut session),
        "verify" => setup::verify(&args[1..], kit, &mut session),
        "status" => setup::status(&args[1..], kit, &mut session),
        "release" => setup::release(&args[1..], kit, &mut session),
        "repair" => setup::repair(&args[1..], kit, &mut session),
        #[cfg(feature = "usage")]
        "usage" => setup::renters(&args[1..], kit, &mut session),
        "upgrade" => setup::upgrade(&args[1..], kit, &mut session),
        other => panic!("{other}"),
    };
    let run = Run {
        exit: exit.expect("what is printed here is never lost"),
        out: out.text(),
        err: err.text(),
    };
    if args.contains(&"--json") {
        if let Ok(answer) = serde_json::from_str(&run.out) {
            is_well_spaced(&answer);
        }
    }
    run
}

/// A program shows a text as it is, so none has the spaces of a line that was broken in
/// the source. What a file holds has lines of its own.
#[track_caller]
fn is_well_spaced(answer: &Value) {
    match answer {
        Value::String(text) if text.contains('\n') => {}
        Value::String(text) => assert!(!text.contains("  "), "two spaces: {text:?}"),
        Value::Array(all) => all.iter().for_each(is_well_spaced),
        Value::Object(all) => all.values().for_each(is_well_spaced),
        _ => {}
    }
}

/// Runs a command with nobody at a terminal.
pub fn run(host: &SimulatedHost, kit: &Kit, args: &[&str]) -> Run {
    run_as(host, kit, args, Typist::default(), true)
}

/// Runs a command with someone who types these lines, and this key if asked.
pub fn run_typing(host: &SimulatedHost, kit: &Kit, args: &[&str], lines: &[&str]) -> Run {
    let person = Typist {
        is_there: true,
        lines: lines.iter().map(|line| (*line).to_owned()).collect(),
        unseen: [KEY.to_owned()].into(),
        meanwhile: None,
    };
    run_as(host, kit, args, person, true)
}

/// A machine on which everything is met, with the answers and the key at hand.
pub fn host() -> SimulatedHost {
    let host = SimulatedHost::ready();
    host.put("/answers", ANSWERS);
    host.set_variable("ALPHA_KEY", KEY);
    host
}

/// Everything that can become of a call.
pub const FAULTS: [Fault; 5] = [
    Fault::FailsBefore,
    Fault::FailsAfter,
    Fault::EndsBefore,
    Fault::EndsWithin,
    Fault::EndsAfter,
];

pub const SETUP: &[&str] = &["setup", "--answers", "/answers", "--yes"];
pub const UNINSTALL: &[&str] = &["uninstall", "--yes"];

/// The record as it is on the machine. Empty if there is none.
pub fn record(host: &SimulatedHost) -> Record {
    Record::read(host).expect("the record can be used")
}

/// The machine without setup's own record.
pub fn apart_from_record(host: &SimulatedHost) -> Content {
    let mut content = host.content();
    content.items.remove(FILE);
    // One that was being written when a run was stopped. The next one replaces it.
    content.items.remove(&format!("{FILE}.hostmux-new"));
    content.items.remove(DIRECTORY);
    content
}

pub const BOOK: &str = "/var/lib/hostmux/holds.json";

/// The machine without the coordinator's own records, which an uninstall leaves.
pub fn apart_from_state(host: &SimulatedHost) -> Content {
    let mut content = host.content();
    content.items.remove(BOOK);
    content.items.remove("/var/lib/hostmux");
    content
}

/// What two states of the machine do not share, for a message.
pub fn difference(one: &Content, other: &Content) -> String {
    let mut found = BTreeMap::new();
    for (path, item) in one.items.iter().chain(&other.items) {
        if one.items.get(path) != other.items.get(path) {
            let text = match item {
                Item::File(file) => String::from_utf8_lossy(&file.bytes).into_owned(),
                other => format!("{other:?}"),
            };
            found.insert(path.clone(), text);
        }
    }
    format!("{found:#?} {:?} {:?}", one.services, other.services)
}

#[track_caller]
pub fn assert_same(one: &Content, other: &Content, when: &str) {
    assert!(one == other, "{when}: {}", difference(one, other));
}

/// Someone has a GPU through the coordinator.
pub fn hold(host: &SimulatedHost) {
    let book = json!({
        "format": 1,
        "sharing": { "state": "not_yet_proven", "since": null },
        "counts": {},
        "holds": [{
            "id": "0123456789abcdef",
            "marketplace": "alpha",
            "reference": "r",
            "gpus": ["GPU-00000000"],
            "disk_gb": 0,
            "class": "on_demand",
            "kind": "renter",
            "phase": "granted",
            "since": "2027-01-01T00:00:00Z",
        }],
        "rentals": [],
    });
    host.change(|content| {
        let directory = Item::Directory(0o750, 997, 997);
        content
            .items
            .insert("/var/lib/hostmux".to_owned(), directory);
    });
    host.put("/var/lib/hostmux/holds.json", &book.to_string());
}
