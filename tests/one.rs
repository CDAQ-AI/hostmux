//! `list`, `add` and `remove`: one marketplace of a machine that is set up, beside another
//! one that has to stay as it is. The machine is simulated, Vast is a double, and the other
//! marketplace is made up: its own agent asks hostmux for each GPU.

#![cfg(feature = "vast")]

#[path = "support/setup.rs"]
#[allow(dead_code)]
mod support;
#[path = "../tools/vastdouble/mod.rs"]
#[allow(dead_code)]
mod vastdouble;
#[path = "support/world.rs"]
#[allow(dead_code)]
mod world;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use hostmux::Exit;
use hostmux::adapter::Adapter;
use hostmux::adapter::vast::{CALLS, Key, LISTING_CALLS, Pace, Parts, Vast};
use hostmux::clock::ManualClock;
use hostmux::coordinator::book::{Kind, read_book};
use hostmux::coordinator::{self, Caller, Coordinator, HoldRequest, Priority, TICK};
use hostmux::engine::host::{Act, Look};
use hostmux::engine::record::{FILE, Record, State};
use hostmux::engine::simulated::{Content, Fault, Item, SimulatedHost};
use hostmux::engine::{Phase, Probe, Step};
use hostmux::names::{Class, Reference};
use hostmux::recipe::vast::{KEY_FILE, NUMBER_FILE, VastRecipe};
use hostmux::recipe::{At, Choices, Kit, Recipe, Setting, list};
use serde_json::{Value, json};
use support::{
    BOOK, FAULTS, Run, SETUP, Typist, UNINSTALL, apart_from_record, apart_from_state, assert_same,
    record, run_at,
};
use vastdouble::{Double, KEY, MACHINE, OTHER_MACHINE, SETUP_KEY, Server};
use world::{Disk, Heard, SharedDisk, name};

const SETTINGS: &str = "/etc/hostmux/coordinator.json";
/// The software of the made-up marketplace.
const AGENT: &str = "/usr/local/bin/beta-agent";
const ADD: &[&str] = &["add", "vast", "--answers", "/answers", "--yes"];
const REMOVE: &[&str] = &["remove", "vast", "--yes"];

/// A marketplace whose agent asks for each GPU. It has no step but the look whether that
/// agent is there.
struct Beta;

impl Recipe for Beta {
    fn marketplace(&self) -> Option<&str> {
        Some("beta")
    }

    fn steps(&self, _: &Choices, _: At<'_>) -> Vec<Step> {
        Vec::new()
    }

    fn setting(&self, _: &Choices, _: At<'_>) -> Option<Setting> {
        let entry = json!({ "marketplace": "beta", "uid": 1000 });
        Some(Setting::Cooperating(entry))
    }

    fn steps_without(&self) -> Vec<Step> {
        vec![Step {
            id: "beta-without".to_owned(),
            marketplace: Some("beta".to_owned()),
            phase: Phase::PreFlight,
            says: "Beta's agent does not need hostmux".to_owned(),
            risks: Vec::new(),
            cannot_be_undone: None,
            listing: None,
            probe: Box::new(|look, _| match look.about(AGENT) {
                Ok(None) => Probe::Satisfied,
                Ok(Some(_)) => Probe::Blocked("remove it with `beta-agent uninstall`".to_owned()),
                Err(error) => Probe::Unknown(error.0),
            }),
        }]
    }
}

struct Scene {
    host: SimulatedHost,
    vast: Arc<Server>,
    clock: Arc<ManualClock>,
}

/// Every request that a test made is one that the document lists.
impl Drop for Scene {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        for (method, path) in self.vast.log() {
            let parts: Vec<&str> = path.split('/').collect();
            let mut known = CALLS.iter().chain(LISTING_CALLS);
            let is_known = known.any(|(verb, pattern, _)| {
                let pattern: Vec<&str> = pattern.split('/').collect();
                let mut pairs = pattern.iter().zip(&parts);
                *verb == method
                    && pattern.len() == parts.len()
                    && pairs.all(|(one, two)| one == two || one.starts_with('{'))
            });
            assert!(is_known, "{method} {path}");
        }
    }
}

fn listed() -> Value {
    json!({ "price_gpu": 0.5, "price_min_bid": 0.2, "end_date": 1_790_000_000 })
}

impl Scene {
    /// A machine that is on Vast, and nothing of hostmux's yet.
    fn new() -> Self {
        let clock = Arc::new(ManualClock::default());
        let vast = Arc::new(Server::start(2, clock.clone()));
        vast.list(false);
        let host = SimulatedHost::ready();
        host.put(NUMBER_FILE, &format!("{MACHINE}\n"));
        host.put("/keys/coordinator", KEY);
        host.put("/keys/setup", SETUP_KEY);
        host.change(|content| {
            let directory = Item::Directory(0o755, 0, 0);
            let path = "/var/lib/vastai_kaalia".to_owned();
            content.items.insert(path, directory);
            for path in ["/keys/coordinator", "/keys/setup"] {
                if let Some(Item::File(file)) = content.items.get_mut(path) {
                    file.mode = 0o600;
                }
            }
        });
        Self { host, vast, clock }
    }

    /// The same with these marketplaces connected.
    fn with(beta: bool, vast: bool) -> Self {
        let scene = Self::new();
        scene.answer(beta.then_some("later"), vast.then_some("later"));
        scene.is(SETUP, Exit::Ok);
        scene.host.restart();
        scene
    }

    fn answer(&self, beta: Option<&str>, vast: Option<&str>) {
        let mut text = "format: 1\nmarketplaces:\n".to_owned();
        if let Some(listing) = beta {
            text.push_str(&format!("  beta:\n    listing: {listing}\n"));
        }
        if let Some(listing) = vast {
            text.push_str(&format!(
                "  vast:\n    listing: {listing}\n    keys:\n      coordinator: {{ file: \
                 /keys/coordinator }}\n      setup: {{ file: /keys/setup }}\n"
            ));
            if ["create", "change"].contains(&listing) {
                text.push_str("    commitments: { end_date: 2027-03-01, minimum_bid: 0.10 }\n");
            }
        }
        text.push_str(
            "prices: { Simulated GPU: 0.42 }\naccept_risks: [vast-dedicated-machines, \
             vast-reliability]\n",
        );
        self.host.put("/answers", &text);
    }

    /// The same with this machine's number on Vast, for one that has no file with it.
    fn answer_typed(&self, beta: bool, vast: bool) {
        self.answer(beta.then_some("later"), vast.then_some("later"));
        let text = self.host.text("/answers").expect("the answers");
        let number = format!("  vast:\n    machine: {MACHINE}\n");
        self.host
            .put("/answers", &text.replace("  vast:\n", &number));
    }

    /// The host takes Vast out of the settings by hand.
    fn edit_out(&self) {
        let only = Self::with(true, false).host.text(SETTINGS);
        self.change(|content| {
            let Some(Item::File(file)) = content.items.get_mut(SETTINGS) else {
                panic!("settings");
            };
            file.bytes = only.expect("settings").into_bytes();
        });
    }

    fn kit(&self) -> Kit {
        let vast = VastRecipe::new(&self.vast.address(), self.clock.clone(), Pace::default());
        let mut entries = list::read(include_str!("../marketplaces.yaml")).expect("the list");
        let made_up = list::read(support::LIST).expect("the list");
        entries.extend(made_up.into_iter().filter(|it| it.name != "alpha"));
        let recipes: Vec<Box<dyn Recipe>> = vec![Box::new(vast), Box::new(Beta)];
        let mut kit = Kit::new(entries, |name| name != "epsilon", recipes);
        kit.can_displace = false;
        kit
    }

    fn run(&self, args: &[&str]) -> Run {
        self.run_as(args, Typist::default())
    }

    fn typing(&self, args: &[&str], lines: &[&str], keys: &[&str]) -> Run {
        let person = Typist {
            is_there: true,
            lines: lines.iter().map(|line| (*line).to_owned()).collect(),
            unseen: keys.iter().map(|line| (*line).to_owned()).collect(),
            meanwhile: None,
        };
        self.run_as(args, person)
    }

    fn run_as(&self, args: &[&str], person: Typist) -> Run {
        let run = run_at(&self.clock, &self.host, &self.kit(), args, person, true);
        for key in [KEY, SETUP_KEY] {
            assert!(!run.text().contains(key), "{}", run.text());
        }
        run
    }

    #[track_caller]
    fn is(&self, args: &[&str], exit: Exit) -> Run {
        let run = self.run(args);
        assert_eq!(run.exit, exit, "{args:?}: {}", run.text());
        run
    }

    /// The run ends so, and neither the machine nor the marketplace is another one after it.
    #[track_caller]
    fn refuses(&self, args: &[&str], exit: Exit, says: &str) {
        let before = self.host.content();
        let (sent, blocks) = (self.vast.listings().len(), self.vast.own(MACHINE).len());
        let run = self.is(args, exit);
        run.says(says);
        assert_same(&self.host.content(), &before, &format!("{args:?}: {says}"));
        assert_eq!(self.vast.listings().len(), sent, "{args:?}");
        assert_eq!(self.vast.own(MACHINE).len(), blocks, "{args:?}");
    }

    fn settings(&self) -> Value {
        let settings = self.host.text(SETTINGS).expect("settings");
        serde_json::from_str(&settings).expect("JSON")
    }

    fn is_watched(&self) -> bool {
        self.settings()["watched"] != json!([])
    }

    fn has(&self, path: &str) -> bool {
        self.host.content().items.contains_key(path)
    }

    /// A renter of this marketplace's has the first GPU, as the coordinator wrote it down.
    fn hold(&self, marketplace: &str, kind: &str) {
        support::hold(&self.host);
        let book = self.host.text(BOOK).expect("holds");
        let book = book.replace("\"alpha\"", &format!("{marketplace:?}"));
        self.host
            .put(BOOK, &book.replace("\"renter\"", &format!("{kind:?}")));
    }

    /// hostmux blocks a GPU on Vast.
    fn block(&self) {
        let label = format!("hostmux-{MACHINE}");
        self.vast.rent_to_host(MACHINE, &[0], Some(&label));
    }

    fn change(&self, change: impl FnOnce(&mut Content)) {
        self.host.change(change);
    }
}

/// Whether the coordinator runs, and does not end again and again.
fn is_up(host: &SimulatedHost) -> bool {
    (0..4).all(|_| host.service("hostmux").expect("a service").is_active)
}

fn starts(host: &SimulatedHost) -> usize {
    let calls = host.calls();
    calls.iter().filter(|call| *call == "start hostmux").count()
}

/// A run went through. One that comes after the key had gone cannot look at Vast any more,
/// and tells the host what to look for.
#[track_caller]
fn is_ended(run: &Run, when: &str) {
    let text = run.text();
    let is_told = run.exit == Exit::Attention
        && text.contains("coordinator's key is not there")
        && text.contains("whose label begins with hostmux-");
    assert!(run.exit == Exit::Ok || is_told, "{when}: {text}");
}

fn is_all_done(record: &Record) -> bool {
    record.changes.iter().all(|row| row.state == State::Done)
}

/// What `add` makes is what setup makes with both, and what is there is not looked at twice.
#[test]
fn a_marketplace_is_added_as_setup_would_and_the_other_stays() {
    let scene = Scene::with(true, false);
    scene.vast.list_with(listed());
    let other = scene.settings()["cooperating"].clone();
    // The file is about both. Only Vast's part is used.
    scene.answer(Some("create"), Some("keep"));
    let run = scene.is(ADD, Exit::Ok);
    assert!(!run.text().contains("Beta"), "{}", run.text());
    assert_eq!(starts(&scene.host), 0, "it ran already");
    assert!(is_up(&scene.host) && scene.has(KEY_FILE));
    assert_eq!(scene.settings()["cooperating"], other);
    assert_eq!(scene.vast.listing(), Some(listed()));
    assert!(is_all_done(&record(&scene.host)));

    let whole = Scene::with(true, true);
    assert_eq!(scene.settings(), whole.settings());

    let calls = scene.host.calls().len();
    let run = scene.typing(&["add", "vast"], &[], &[]);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    run.says("Vast is connected already, and nothing of it is missing");
    scene.is(ADD, Exit::Ok).says("Nothing is missing");
    assert_eq!(scene.host.calls().len(), calls);

    let run = scene.is(UNINSTALL, Exit::Ok);
    run.says("Your listing on Vast is left as it is");
    assert_eq!(scene.vast.listing(), Some(listed()));
}

/// The questions are setup's own, about one marketplace: key, listing, rehearsal, each risk,
/// and the plan.
#[test]
fn a_person_adds_one_by_answering_setups_questions() {
    let scene = Scene::with(true, false);
    scene.vast.list_with(listed());
    let run = scene.typing(&["add", "vast"], &["no", "yes", "yes", "yes"], &[KEY]);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    run.says("That stays as it is. `hostmux list vast` gives it new values");
    run.says("show that sharing works?");
    run.says("Risk vast-dedicated-machines");
    assert!(
        !run.text().contains("Which marketplaces?"),
        "{}",
        run.text()
    );
    assert!(scene.is_watched());

    // A no to a risk or to the plan, and whoever leaves, change nothing.
    for lines in [
        &[][..],
        &["no"],
        &["no", "no"],
        &["no", "yes", "yes", "no"],
        &["no", "yes", "yes"],
    ] {
        let scene = Scene::with(true, false);
        scene.vast.list_with(listed());
        let before = scene.host.content();
        let run = scene.typing(&["add", "vast"], lines, &[KEY]);
        assert_eq!(run.exit, Exit::Attention, "{lines:?}: {}", run.text());
        assert_same(&scene.host.content(), &before, &format!("{lines:?}"));
    }
}

/// A dry run changes nothing, and a yes is to the plan that it showed and to no other.
#[test]
fn a_yes_is_to_the_plan_that_was_shown() {
    let scene = Scene::with(true, false);
    scene.answer(None, Some("later"));
    let dry = &[
        "add",
        "vast",
        "--answers",
        "/answers",
        "--dry-run",
        "--json",
    ];
    let before = scene.host.content();
    let run = scene.is(dry, Exit::Ok);
    let plan: Value = serde_json::from_str(&run.out).expect("JSON alone");
    assert_same(&scene.host.content(), &before, "a dry run");
    let digest = plan["digest"].as_str().expect("a digest").to_owned();
    // Setup's plan for the same answers is another one.
    let other = scene.is(
        &["setup", "--answers", "/answers", "--dry-run", "--json"],
        Exit::Ok,
    );
    assert!(!other.out.contains(&digest));
    let wrong = "0".repeat(64);
    scene.refuses(
        &[ADD, &["--plan", &wrong]].concat(),
        Exit::Attention,
        "this is not the plan that `--plan` names",
    );
    scene.is(&[ADD, &["--plan", &digest]].concat(), Exit::Ok);
}

/// Wherever a run of `add` is cut off or fails, the next one goes on, and an uninstall gives
/// the machine back. The coordinator that ran is never left stopped or started anew.
#[test]
fn an_add_that_goes_wrong_anywhere_goes_on_or_is_undone() {
    let bare = Scene::new().host.content();
    let ready = || {
        let scene = Scene::with(true, false);
        scene.answer(None, Some("later"));
        scene
    };
    let clean = ready();
    clean.is(ADD, Exit::Ok);
    let (calls, after) = (clean.host.calls(), apart_from_record(&clean.host));
    assert!(calls.len() > 8, "{calls:?}");
    for (at, call) in calls.iter().enumerate() {
        for fault in FAULTS {
            for goes_on in [true, false] {
                let when = format!("{fault:?} at {at}, {call}, {goes_on}");
                let scene = ready();
                scene.host.set_fault(at, fault);
                let run = scene.run(ADD);
                assert_eq!(run.exit, Exit::Failed, "{when}: {}", run.text());
                assert_eq!(starts(&scene.host), 0, "{when}");
                scene.host.restart();
                assert!(is_up(&scene.host), "{when}");
                assert_eq!(scene.settings()["cooperating"][0]["marketplace"], "beta");
                if goes_on {
                    let run = scene.run(ADD);
                    assert_eq!(run.exit, Exit::Ok, "{when}: {}", run.text());
                    assert_same(&apart_from_record(&scene.host), &after, &when);
                    assert!(is_all_done(&record(&scene.host)), "{when}");
                }
                let run = scene.run(UNINSTALL);
                assert_eq!(run.exit, Exit::Ok, "{when}: {}", run.text());
                scene.answer(None, None);
                let there = apart_from_state(&scene.host);
                let answers = bare.items.get("/answers").cloned();
                scene.change(|content| match answers {
                    Some(item) => drop(content.items.insert("/answers".to_owned(), item)),
                    None => drop(content.items.remove("/answers")),
                });
                assert!(there.items.len() > 5);
                assert_same(&apart_from_state(&scene.host), &bare, &when);
            }
        }
    }
}

/// No read that fails has `add` or `remove` take something for done, stop a coordinator that
/// works, or start one.
#[test]
fn a_read_that_fails_is_never_taken_for_an_answer() {
    for (has_vast, args) in [(false, ADD), (true, REMOVE)] {
        let ready = || {
            let scene = Scene::with(true, has_vast);
            scene.answer(None, Some("later"));
            if has_vast {
                scene.block();
            }
            scene
        };
        let clean = ready();
        let before = clean.host.reads();
        clean.is(args, Exit::Ok);
        let after = apart_from_record(&clean.host);
        let reads = clean.host.reads() - before;
        assert!(reads > 30, "{args:?}: {reads}");
        for read in before..before + reads {
            let when = format!("{args:?}, read {read}");
            let scene = ready();
            scene.host.set_silent_read(read);
            let run = scene.run(args);
            assert_eq!(starts(&scene.host), 0, "{when}: {}", run.text());
            scene.host.restart();
            assert!(is_up(&scene.host), "{when}: {}", run.text());
            assert!(
                scene.has(KEY_FILE) || scene.vast.own(MACHINE).is_empty(),
                "{when}: a block without its key"
            );
            if run.exit == Exit::Ok {
                assert_same(&apart_from_record(&scene.host), &after, &when);
            }
            let again = scene.run(args);
            is_ended(&again, &format!("{when}: {}", run.text()));
            assert!(scene.vast.own(MACHINE).is_empty(), "{when}: {}", run.text());
            assert_same(&apart_from_record(&scene.host), &after, &when);
        }
    }
}

/// How the machine can be, what each command does then, and that it changes nothing.
#[test]
fn what_a_command_cannot_work_with_is_said() {
    type Spoil = fn(&Scene);
    let list: &[&str] = &["list", "vast", "--answers", "/answers", "--yes"];
    let stops: Spoil = |scene| scene.host.run("hostmux", false).expect("it stops");
    let cases: &[(&str, Spoil, [Exit; 3], &str)] = &[
        (
            "the settings are gone",
            |scene| scene.change(|content| drop(content.items.remove(SETTINGS))),
            [Exit::Attention; 3],
            "`hostmux setup` writes them",
        ),
        (
            "others can write the settings",
            |scene| {
                scene.change(|content| {
                    if let Some(Item::File(file)) = content.items.get_mut(SETTINGS) {
                        file.mode = 0o666;
                    }
                });
            },
            [Exit::Attention; 3],
            "others than root can change it",
        ),
        (
            "the settings are damaged",
            |scene| scene.host.put(SETTINGS, "{"),
            [Exit::Attention; 3],
            "damaged",
        ),
        (
            "the settings cannot be read",
            |scene| scene.host.break_down(SETTINGS),
            [Exit::Failed; 3],
            SETTINGS,
        ),
        (
            "the coordinator is stopped",
            stops,
            [Exit::Attention; 3],
            "This command does not start it",
        ),
        (
            "systemd says nothing",
            |scene| scene.host.break_down("systemctl"),
            [Exit::Failed; 3],
            "cannot be told",
        ),
        (
            "the holds are lost",
            |scene| scene.change(|content| drop(content.items.remove(BOOK))),
            [Exit::Attention, Exit::Attention, Exit::Attention],
            "holds.json",
        ),
        (
            "Vast is silent",
            |scene| scene.vast.fault(|faults| faults.status = Some(500)),
            [Exit::Failed, Exit::Failed, Exit::Failed],
            "Vast",
        ),
        (
            "the key is refused",
            |scene| scene.vast.revoke(KEY),
            [Exit::Attention, Exit::Attention, Exit::Failed],
            "Vast",
        ),
    ];
    for (what, spoil, exits, says) in cases {
        for (args, exit) in [list, ADD, REMOVE].into_iter().zip(exits) {
            // `add` meets a machine without Vast, and the others one that has it.
            let scene = Scene::with(true, args[0] != "add");
            scene.answer(None, Some("create"));
            spoil(&scene);
            if args[0] == "list" && !cfg!(feature = "vast-listing") && *what != "Vast is silent" {
                // A build that lists nowhere sends nothing, so nobody's hold is in its way.
                if *what == "the holds are lost" {
                    continue;
                }
            }
            if args[0] == "add" && *what == "the holds are lost" {
                scene.answer(None, Some("later"));
            }
            scene.host.restart();
            println!("{what}: {args:?}");
            scene.refuses(args, *exit, says);
        }
    }
    let bare = Scene::new();
    bare.answer(None, Some("create"));
    for args in [list, ADD, REMOVE] {
        bare.refuses(
            args,
            Exit::Attention,
            "hostmux is not set up on this machine",
        );
    }
    let scene = Scene::with(true, false);
    scene.answer(None, Some("create"));
    scene.refuses(list, Exit::Attention, "`hostmux add vast` connects it");
    scene.refuses(REMOVE, Exit::Ok, "Nothing to do");
}

/// What is typed after the command is not repeated: it may be a key.
#[test]
fn a_name_or_an_option_that_makes_no_sense_is_refused() {
    let scene = Scene::with(true, true);
    for command in ["list", "add", "remove"] {
        for (name, exit) in [
            ("planted-key", Exit::Usage),
            ("--yes", Exit::Usage),
            ("gamma", Exit::Attention),
            ("delta", Exit::Attention),
            ("epsilon", Exit::NotBuilt),
            ("cdaq", Exit::NotBuilt),
        ] {
            let run = scene.is(&[command, name], exit);
            assert!(!run.text().contains("planted"), "{}", run.text());
        }
        scene.is(&[command], Exit::Usage);
        scene.is(&[command, "vast", "beta"], Exit::Usage);
        scene.is(&[command, "vast", "--rehearse"], Exit::Usage);
    }
    for command in ["list", "add"] {
        for options in [
            &["--yes"][..],
            &["--json"],
            &["--dry-run", "--plan", "x"],
            &[],
        ] {
            scene.is(&[&[command, "vast"], options].concat(), Exit::Usage);
        }
    }
    scene.is(&["remove", "vast", "--answers", "/answers"], Exit::Usage);
    scene.refuses(&["remove", "vast"], Exit::Attention, "`--yes` says it");
}

/// Vast goes: its entry, its key and its rows. What was there before it is there again.
#[test]
fn a_marketplace_is_removed_and_the_other_stays() {
    let scene = Scene::with(true, true);
    let run = scene.is(&["remove", "vast", "--dry-run"], Exit::Ok);
    run.says("Undo");
    assert!(scene.is_watched() && scene.has(KEY_FILE));
    let run = scene.is(REMOVE, Exit::Ok);
    run.says("Vast is removed");
    run.says("Vast's console, under Machines");
    run.says("still works there. Revoke it");
    assert!(!scene.is_watched() && !scene.has(KEY_FILE));
    assert!(is_up(&scene.host) && starts(&scene.host) == 0);
    assert!(scene.has("/var/lib/vastai_kaalia"), "its software stays");
    let only = Scene::with(true, false);
    assert_eq!(scene.settings(), only.settings());
    let steps = |scene: &Scene| {
        let rows = record(&scene.host).changes.into_iter();
        rows.map(|row| row.step).collect::<Vec<_>>()
    };
    assert_eq!(steps(&scene), steps(&only));
    scene.refuses(REMOVE, Exit::Ok, "Nothing to do");
    // It can come back, and all of it can go.
    scene.answer(None, Some("later"));
    scene.is(ADD, Exit::Ok);
    scene.is(REMOVE, Exit::Ok);
    scene.is(UNINSTALL, Exit::Ok);
}

/// As long as another marketplace stays, Vast is not removed while it could rent the machine
/// out or has anyone on it.
#[test]
fn nobody_is_left_on_a_marketplace_that_is_not_watched_any_more() {
    let scene = Scene::with(true, true);
    scene.vast.list_with(listed());
    scene.refuses(REMOVE, Exit::Attention, "End the listing first");
    let dry = &["remove", "vast", "--dry-run"];
    scene.refuses(dry, Exit::Attention, "End the listing first");
    let renter = scene.vast.rent(0, Class::OnDemand).expect("a renter");
    scene.vast.list(false);
    scene.refuses(REMOVE, Exit::Attention, "a renter has a contract");
    // One that stopped can start again.
    scene.vast.stop(renter);
    scene.refuses(REMOVE, Exit::Attention, "a renter has a contract");
    scene.vast.end(renter);
    let own = scene.vast.rent_to_host(MACHINE, &[1], None);
    scene.refuses(REMOVE, Exit::Attention, "your own instances");
    scene.vast.end(own);
    // Vast's list shows it for a while.
    scene.clock.advance(vastdouble::LIST_LAG);
    scene.hold("vast", "rehearsal");
    scene.refuses(REMOVE, Exit::Attention, "a rehearsal");
    scene.hold("beta", "renter");
    let run = scene.is(REMOVE, Exit::Ok);
    assert!(!run.text().contains("DOUBLE BOOKING"));
    // Beta's hold is as it was, and holds Beta.
    assert!(scene.host.text(BOOK).expect("holds").contains("beta"));
    scene.refuses(
        &["remove", "beta", "--yes"],
        Exit::Attention,
        "a renter of Beta's",
    );
}

/// The software that asks goes first, and hostmux does not remove it.
#[test]
fn one_whose_agent_asks_goes_after_its_agent() {
    let scene = Scene::with(true, true);
    scene.host.put(AGENT, "the agent");
    let args = &["remove", "beta", "--yes"];
    scene.vast.list_with(listed());
    scene.refuses(args, Exit::Attention, "beta-agent uninstall");
    scene.change(|content| drop(content.items.remove(AGENT)));
    scene.is(args, Exit::Ok);
    assert_eq!(scene.settings()["cooperating"], json!([]));
    // Nothing of Vast's is touched, whatever it lists.
    assert!(scene.is_watched() && scene.has(KEY_FILE));
    assert_eq!(scene.vast.listing(), Some(listed()));
}

/// If nobody can tell who is there, only somebody at a terminal takes that risk, with a yes of
/// its own.
#[test]
fn what_cannot_be_told_needs_a_yes_of_its_own() {
    for spoil in [
        (|scene: &Scene| scene.vast.revoke(KEY)) as fn(&Scene),
        |scene| scene.vast.fault(|faults| faults.status = Some(500)),
        |scene| scene.change(|content| drop(content.items.remove(KEY_FILE))),
    ] {
        let ready = || {
            let scene = Scene::with(true, true);
            spoil(&scene);
            scene
        };
        let scene = ready();
        scene.refuses(REMOVE, Exit::Failed, "`--yes` does not say it");
        let dry = &["remove", "vast", "--dry-run"];
        scene.refuses(dry, Exit::Failed, "NOBODY CAN TELL");
        for (args, lines) in [(REMOVE, &["no"][..]), (&REMOVE[..2], &["yes", "no"])] {
            let before = scene.host.content();
            let run = scene.typing(args, lines, &[]);
            assert_eq!(run.exit, Exit::Attention, "{}", run.text());
            run.says("risk a DOUBLE BOOKING?");
            assert_same(&scene.host.content(), &before, "a no");
        }
        let run = scene.typing(&["remove", "vast"], &["yes", "yes"], &[]);
        assert_eq!(run.exit, Exit::Attention, "{}", run.text());
        run.says("whose label begins with hostmux-");
        assert!(!scene.is_watched() && !scene.has(KEY_FILE));
    }
}

/// With nothing beside it no GPU can be booked twice, so it goes on, once the host was told
/// that Vast goes on alone.
#[test]
fn the_last_one_can_go_while_it_is_listed() {
    let scene = Scene::with(false, true);
    scene.vast.list_with(listed());
    let renter = scene.vast.rent(0, Class::OnDemand).expect("a renter");
    let told = "Vast goes on renting this machine out, and hostmux watches nobody any more";
    let run = scene.typing(&["remove", "vast"], &["no"], &[]);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    let (before_yes, _) = run
        .out
        .split_once("Do what this plan says?")
        .expect("asked");
    let words: Vec<&str> = before_yes.split_whitespace().collect();
    assert!(words.join(" ").contains(told), "{before_yes}");
    scene.is(REMOVE, Exit::Ok).says(told);
    assert_eq!(scene.vast.listing(), Some(listed()));
    assert_eq!(scene.vast.renters_of(0), [renter]);
    assert!(is_up(&scene.host));
    scene.is(UNINSTALL, Exit::Ok);

    // A block of hostmux's goes by itself, and it is listed: wait for the coordinator.
    let scene = Scene::with(false, true);
    scene.vast.list_with(listed());
    scene.block();
    scene.refuses(REMOVE, Exit::Attention, "removes its blocks by itself");
    // A key that is no good is no reason to keep it.
    let scene = Scene::with(false, true);
    scene.vast.revoke(KEY);
    let run = scene.is(REMOVE, Exit::Attention);
    run.says("Who is there now cannot be told");
    assert!(!scene.has(KEY_FILE));
}

/// Blocks on a machine that Vast does not list are ended, once the coordinator makes no more.
#[test]
fn blocks_go_with_the_marketplace_and_nothing_else_does() {
    let ready = || {
        let scene = Scene::with(true, true);
        scene.hold("beta", "renter");
        scene.block();
        scene
            .vast
            .rent_to_host(MACHINE + 1, &[0], Some(&format!("hostmux-{}", MACHINE + 1)));
        scene
    };
    let scene = ready();
    let run = scene.is(&["remove", "vast", "--dry-run"], Exit::Ok);
    run.says("End every block that hostmux has on Vast");
    assert_eq!(scene.vast.own(MACHINE).len(), 1);
    scene.is(REMOVE, Exit::Ok);
    assert!(scene.vast.own(MACHINE).is_empty());
    assert_eq!(scene.vast.own(MACHINE + 1).len(), 1, "another machine's");
    assert!(!scene.has(KEY_FILE));

    // Whichever request breaks off, the key is there as long as a block is, and the next run
    // ends the work.
    let asked = ready();
    let first = asked.vast.log().len();
    asked.is(REMOVE, Exit::Ok);
    let requests = asked.vast.log().len() - first;
    assert!(requests > 6, "{requests}");
    let mut kept = 0;
    for request in 0..requests {
        let scene = ready();
        let after = u32::try_from(request).expect("a small number");
        scene.vast.fault(|faults| faults.fails = Some((after, 200)));
        let run = scene.run(REMOVE);
        let when = format!("request {request}: {}", run.text());
        assert_ne!(run.exit, Exit::Ok, "{when}");
        assert!(
            scene.has(KEY_FILE) || scene.vast.own(MACHINE).is_empty(),
            "{when}"
        );
        kept += usize::from(!scene.is_watched());
        scene.vast.fault(|faults| faults.fails = None);
        let run = scene.is(REMOVE, Exit::Ok);
        assert!(scene.vast.own(MACHINE).is_empty(), "{when}: {}", run.text());
        assert!(!scene.has(KEY_FILE) && !scene.is_watched(), "{when}");
    }
    assert!(kept > 0, "some broke off after the settings were written");
}

/// Somebody lists the machine again between the settings and the blocks: nothing is ended
/// under a renter, and the host is told.
#[test]
fn a_listing_that_comes_back_meanwhile_keeps_the_blocks() {
    let scene = Scene::with(true, true);
    scene.hold("beta", "renter");
    scene.block();
    let vast = scene.vast.clone();
    let calls = {
        let clean = Scene::with(true, true);
        clean.is(REMOVE, Exit::Ok);
        clean.host.calls()
    };
    let write = format!("write {SETTINGS}");
    let at = calls
        .iter()
        .position(|call| *call == write)
        .expect("the settings");
    scene
        .host
        .before_call(at, move |_| vast.list_with(listed()));
    let run = scene.is(REMOVE, Exit::Failed);
    run.says("End the listing first");
    run.says("The key stays for that");
    assert_eq!(scene.vast.own(MACHINE).len(), 1);
    scene
        .is(REMOVE, Exit::Attention)
        .says("End the listing first");
    scene.vast.list(false);
    scene.is(REMOVE, Exit::Ok);
    assert!(scene.vast.own(MACHINE).is_empty() && !scene.has(KEY_FILE));
}

/// Wherever a run of `remove` is cut off or fails, the next one ends it, or an uninstall
/// does. Nothing of the other marketplace's goes.
#[test]
fn a_remove_that_goes_wrong_anywhere_goes_on_or_is_undone() {
    let clean = Scene::with(true, true);
    clean.is(REMOVE, Exit::Ok);
    let (calls, after) = (clean.host.calls(), apart_from_record(&clean.host));
    assert!(calls.len() > 5, "{calls:?}");
    for (at, call) in calls.iter().enumerate() {
        for fault in FAULTS {
            for goes_on in [true, false] {
                let when = format!("{fault:?} at {at}, {call}, {goes_on}");
                let scene = Scene::with(true, true);
                scene.block();
                scene.host.set_fault(at, fault);
                let run = scene.run(REMOVE);
                assert_ne!(run.exit, Exit::Ok, "{when}: {}", run.text());
                assert_eq!(starts(&scene.host), 0, "{when}");
                scene.host.restart();
                assert!(is_up(&scene.host), "{when}");
                assert_eq!(scene.settings()["cooperating"][0]["marketplace"], "beta");
                if goes_on {
                    is_ended(&scene.run(REMOVE), &when);
                    assert!(scene.vast.own(MACHINE).is_empty(), "{when}");
                    assert_same(&apart_from_record(&scene.host), &after, &when);
                    assert!(is_all_done(&record(&scene.host)), "{when}");
                }
                let run = scene.run(UNINSTALL);
                let is_told = run
                    .text()
                    .contains("blocks that hostmux made are still there");
                assert_eq!(is_told, !scene.vast.own(MACHINE).is_empty(), "{when}");
                assert!(!scene.has(SETTINGS) && !scene.has(KEY_FILE), "{when}");
            }
        }
    }
}

/// A setup whose number for Vast the host typed, because Vast's software wrote none.
fn typed(beta: bool, vast: bool) -> Scene {
    let scene = Scene::new();
    scene.change(|content| drop(content.items.remove(NUMBER_FILE)));
    scene.answer_typed(beta, vast);
    scene.is(SETUP, Exit::Ok);
    scene.host.restart();
    scene
}

/// The call of this command that writes the settings.
fn at_settings(ready: &dyn Fn() -> Scene, args: &[&str]) -> usize {
    let clean = ready();
    clean.is(args, Exit::Ok);
    let write = format!("write {SETTINGS}");
    let calls = clean.host.calls();
    let mut calls = calls.iter();
    calls
        .position(|call| *call == write)
        .expect("the settings are written")
}

/// Vast stops answering once `remove` has taken it out of the settings. A block and its key are
/// left there, and Vast answers again.
fn half_removed(ready: &dyn Fn() -> Scene) -> Scene {
    let at = at_settings(ready, REMOVE);
    let scene = ready();
    scene.block();
    let vast = scene.vast.clone();
    scene
        .host
        .before_call(at, move |_| vast.fault(|faults| faults.status = Some(500)));
    scene
        .is(REMOVE, Exit::Failed)
        .says("The key stays for that");
    scene.vast.fault(|faults| faults.status = None);
    assert!(!scene.is_watched() && scene.has(KEY_FILE));
    assert_eq!(scene.vast.own(MACHINE).len(), 1);
    scene.host.restart();
    scene
}

/// A key goes only once no block is left, or once the host was told what to look for.
#[track_caller]
fn keeps_the_key_or_says_so(scene: &Scene, run: &Run, when: &str) {
    let is_told =
        run.exit == Exit::Attention && run.text().contains("whose label begins with hostmux-");
    assert!(
        scene.has(KEY_FILE) || scene.vast.own(MACHINE).is_empty() || is_told,
        "{when}: {}",
        run.text()
    );
}

const ADD_BETA: &[&str] = &["add", "beta", "--answers", "/answers", "--yes"];
const REMOVE_BETA: &[&str] = &["remove", "beta", "--yes"];
const REPAIR: &[&str] = &["repair", "--yes"];

/// A `remove` that was stopped, then new settings because of another marketplace, and Vast's
/// software may go too: what Vast has is found all the same.
#[test]
fn a_block_is_found_after_the_settings_were_written_again() {
    type Ready = fn() -> Scene;
    let machines: [(&str, Ready, &[&str]); 4] = [
        ("read, one more", || Scene::with(false, true), ADD_BETA),
        ("read, one less", || Scene::with(true, true), REMOVE_BETA),
        ("typed, one more", || typed(false, true), ADD_BETA),
        ("typed, one less", || typed(true, true), REMOVE_BETA),
    ];
    for (what, ready, then) in machines {
        for is_software_gone in [false, true] {
            for args in [REMOVE, UNINSTALL] {
                let when = format!("{what}, {is_software_gone}, {args:?}");
                let scene = half_removed(&ready);
                scene.answer(Some("later"), None);
                scene.is(then, Exit::Ok);
                if is_software_gone {
                    scene.change(|content| {
                        let is_vasts = |path: &str| path.starts_with("/var/lib/vastai_kaalia");
                        content.items.retain(|path, _| !is_vasts(path));
                    });
                }
                let run = scene.run(args);
                if args == REMOVE {
                    assert_eq!(run.exit, Exit::Ok, "{when}: {}", run.text());
                    assert!(scene.vast.own(MACHINE).is_empty(), "{when}");
                } else {
                    assert_eq!(run.exit, Exit::Attention, "{when}: {}", run.text());
                    run.says("blocks that hostmux made are still there: your instances");
                }
                assert!(!scene.has(KEY_FILE), "{when}");
            }
        }
    }
}

/// Answers with both marketplaces, and Vast as this machine there.
fn answer_number(scene: &Scene, machine: u64) {
    scene.answer_typed(true, true);
    let text = scene.host.text("/answers").expect("the answers");
    let number = format!("machine: {machine}");
    let text = text.replace(&format!("machine: {MACHINE}"), &number);
    scene.host.put("/answers", &text);
}

/// The host put the settings back as they were before Vast came, byte for byte. A block that was
/// made meanwhile is still known, so another number waits.
#[test]
fn another_machines_number_waits_after_settings_that_were_put_back() {
    for args in [ADD, SETUP] {
        let scene = typed(true, false);
        let earlier = scene.host.text(SETTINGS).expect("settings");
        answer_number(&scene, MACHINE);
        scene.is(ADD, Exit::Ok);
        scene.block();
        scene.change(|content| {
            let Some(Item::File(file)) = content.items.get_mut(SETTINGS) else {
                panic!("settings");
            };
            file.bytes = earlier.into_bytes();
        });
        scene.host.restart();
        answer_number(&scene, OTHER_MACHINE);
        let first = format!("hostmux may have left blocks on machine {MACHINE} on Vast");
        scene.refuses(args, Exit::Attention, &first);
        scene.is(REMOVE, Exit::Ok);
        assert!(scene.vast.own(MACHINE).is_empty());
        scene.is(args, Exit::Ok);
        assert_eq!(scene.settings()["watched"][0]["machine"], OTHER_MACHINE);
    }
}

/// Once every block was seen to have gone, a key that the host deletes keeps no other number
/// out.
#[test]
fn a_key_that_the_host_deleted_keeps_no_other_number_out() {
    let scene = typed(true, true);
    scene.block();
    scene.change(|content| {
        let Some(Item::File(file)) = content.items.get_mut(KEY_FILE) else {
            panic!("a key");
        };
        file.mode = 0o640;
    });
    scene
        .is(REMOVE, Exit::Attention)
        .says("Delete that file yourself");
    scene.change(|content| drop(content.items.remove(KEY_FILE)));
    answer_number(&scene, OTHER_MACHINE);
    scene.is(ADD, Exit::Ok);
    assert_eq!(scene.settings()["watched"][0]["machine"], OTHER_MACHINE);
}

/// Settings that may not have been read are no step that holds, and a repair does not help.
#[test]
fn what_was_not_read_is_named_with_the_command_that_helps() {
    let ready = || {
        let scene = Scene::with(true, false);
        scene.answer(None, Some("later"));
        scene
    };
    let scene = ready();
    scene
        .host
        .set_fault(at_settings(&ready, ADD), Fault::EndsAfter);
    scene.run(ADD);
    scene.host.restart();
    assert_ne!(scene.host.settings_in_use(), scene.host.text(SETTINGS));
    for args in [REPAIR, &["repair", "--dry-run"]] {
        let run = scene.is(args, Exit::Attention);
        run.says("the coordinator may not have read all of it");
        run.says("`hostmux setup` goes on with it");
        assert!(!run.text().contains("Every step"), "{}", run.text());
    }
    let list = &["list", "vast", "--answers", "/answers", "--yes"];
    scene.answer(None, Some("create"));
    let run = scene.run(list);
    if cfg!(feature = "vast-listing") {
        assert_eq!(run.exit, Exit::Attention, "{}", run.text());
        run.says("before the coordinator had read");
        run.says("`hostmux add vast` goes on with it");
        assert!(!run.text().contains("hostmux repair"), "{}", run.text());
    }
    scene.answer(None, Some("later"));
    scene.is(ADD, Exit::Ok);
    scene.is(REPAIR, Exit::Ok).says("Every step of setup holds");
}

/// A `remove` that did not come to its end left a block on one machine of the host's. Vast is
/// not connected again under another machine's number before that one is looked at.
#[test]
fn another_machines_number_waits_for_the_end_of_a_remove() {
    for args in [ADD, SETUP] {
        let answer = answer_number;
        let scene = half_removed(&|| typed(true, true));
        answer(&scene, OTHER_MACHINE);
        let first = format!(
            "hostmux may have left blocks on machine {MACHINE} on Vast, which the settings do not \
             name any more, and this is machine {OTHER_MACHINE}. Run `hostmux remove vast` first"
        );
        scene.refuses(args, Exit::Attention, &first);
        let run = scene.run(UNINSTALL);
        run.says("blocks that hostmux made are still there: your instances");

        let scene = half_removed(&|| typed(true, true));
        answer(&scene, OTHER_MACHINE);
        scene.refuses(args, Exit::Attention, &first);
        scene.is(REMOVE, Exit::Ok);
        assert!(scene.vast.own(MACHINE).is_empty());
        scene.is(args, Exit::Ok);
        assert_eq!(scene.settings()["watched"][0]["machine"], OTHER_MACHINE);

        // An uninstall that was stopped after the key had gone has told what is there.
        let ready = || {
            let scene = half_removed(&|| typed(true, true));
            answer(&scene, OTHER_MACHINE);
            scene
        };
        let clean = ready();
        clean.run(UNINSTALL);
        let mut calls = clean.host.calls().into_iter();
        let gone = calls.position(|call| call == format!("remove {KEY_FILE}"));
        let scene = ready();
        // The record is written after it.
        let at = gone.expect("the key goes") + 1;
        scene.host.set_fault(at, Fault::EndsAfter);
        scene.run(UNINSTALL);
        scene.host.restart();
        scene.is(SETUP, Exit::Ok);

        // The same machine goes on.
        let scene = half_removed(&|| typed(true, true));
        answer(&scene, MACHINE);
        scene.is(args, Exit::Ok);
        assert!(scene.is_watched());
    }
}

/// The host took Vast out of the settings themselves. Its key says that something can be there.
#[test]
fn a_block_is_found_after_the_settings_were_edited() {
    for is_typed in [false, true] {
        for (args, exit) in [(REMOVE, Exit::Ok), (UNINSTALL, Exit::Attention)] {
            let scene = match is_typed {
                true => typed(true, true),
                false => Scene::with(true, true),
            };
            scene.block();
            scene.edit_out();
            let run = scene.is(args, exit);
            keeps_the_key_or_says_so(&scene, &run, &format!("{is_typed} {args:?}"));
            assert_eq!(scene.vast.own(MACHINE).is_empty(), args == REMOVE);
        }
    }
}

/// Vast's key is there, and nothing says which machine it was for. That is no "nothing there".
#[test]
fn an_entry_that_is_lost_cannot_be_told() {
    let lost = |beta: bool| {
        let scene = typed(true, true);
        scene.block();
        scene.vast.list_with(listed());
        // As it was written by a hostmux that kept no entry.
        let only = typed_alone();
        let mut old: Value =
            serde_json::from_str(&scene.host.text(FILE).expect("a record")).expect("JSON");
        let without = only.host.text(SETTINGS).expect("settings");
        for row in old["changes"].as_array_mut().expect("rows") {
            if row["change"]["path"] == SETTINGS {
                row["change"]["text"] = json!(without);
                row["change"]["before"] = Value::Null;
            }
        }
        scene.change(|content| {
            let Some(Item::File(file)) = content.items.get_mut(FILE) else {
                panic!("a record");
            };
            file.bytes = old.to_string().into_bytes();
        });
        scene.edit_out();
        if !beta {
            scene.is(REMOVE_BETA, Exit::Ok);
        }
        scene
    };
    let scene = lost(true);
    scene.refuses(REMOVE, Exit::Failed, "`--yes` does not say it");
    scene.refuses(
        &["remove", "vast", "--dry-run"],
        Exit::Failed,
        "NOBODY CAN TELL whether Vast lists this machine",
    );
    let run = scene.typing(&["remove", "vast"], &["yes", "yes"], &[]);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("whose label begins with hostmux-");
    assert!(!scene.has(KEY_FILE));
    // The last one needs no second yes, and is told as well.
    let scene = lost(false);
    let run = scene.is(REMOVE, Exit::Attention);
    run.says("If Vast lists this machine, it goes on renting it out");
    run.says("whose label begins with hostmux-");
    let scene = lost(true);
    let run = scene.is(UNINSTALL, Exit::Attention);
    run.says("whose label begins with hostmux-");
}

/// Beta alone, on a machine whose number for Vast is not written down.
fn typed_alone() -> Scene {
    typed(true, false)
}

/// Each way in which blocks can be there, and that none stays without its key.
#[test]
fn a_block_that_stops_or_shows_late_is_ended_before_the_key_goes() {
    for (beta, is_running) in [(true, true), (true, false), (false, true), (false, false)] {
        let scene = Scene::with(beta, true);
        let label = format!("hostmux-{MACHINE}");
        let block = scene.vast.rent_to_host(MACHINE, &[0], Some(&label));
        if !is_running {
            scene.vast.stop(block);
        }
        let run = scene.is(REMOVE, Exit::Ok);
        run.says("End every block that hostmux has on Vast");
        assert!(scene.vast.own(MACHINE).is_empty(), "{beta} {is_running}");
    }
    // A listed one keeps the last marketplace, also if it does not run.
    let scene = Scene::with(false, true);
    let label = format!("hostmux-{MACHINE}");
    let block = scene.vast.rent_to_host(MACHINE, &[0], Some(&label));
    scene.vast.stop(block);
    scene.vast.list_with(listed());
    scene.refuses(REMOVE, Exit::Attention, "removes its blocks by itself");

    // Vast shows it only after a while.
    let scene = Scene::with(true, true);
    scene
        .vast
        .fault(|faults| faults.list_lag = Duration::from_secs(10));
    scene.block();
    scene.is(REMOVE, Exit::Ok);
    assert!(scene.vast.own(MACHINE).is_empty() && !scene.has(KEY_FILE));

    // One comes after each of these looks at the instances. The key stays with one that is left.
    let ready = || Scene::with(true, true);
    let at = at_settings(&ready, REMOVE);
    let pairs = (0..12).flat_map(|one| (one..12).map(move |two| vec![one, two]));
    let (mut kept, mut ended, mut shown) = (0, 0, 0);
    for after in pairs.chain([(0..3).collect(), (0..40).collect()]) {
        let scene = ready();
        let (vast, looks) = (scene.vast.clone(), after.clone());
        let before = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&before);
        scene.host.before_call(at, move |_| {
            counted.store(looks_at_instances(&vast), Ordering::SeqCst);
            come(&vast, 0, looks);
        });
        let run = scene.run(REMOVE);
        let looks = looks_at_instances(&scene.vast) - before.load(Ordering::SeqCst);
        if after.contains(&(looks - 1)) && run.exit == Exit::Ok {
            // Nobody can see one that comes after the last look of all.
            continue;
        }
        let is_empty = scene.vast.own(MACHINE).is_empty();
        assert!(scene.has(KEY_FILE) || is_empty, "{after:?}: {}", run.text());
        if run.exit == Exit::Ok {
            assert!(!scene.has(KEY_FILE), "{after:?}");
            ended += 1;
        } else {
            assert_eq!(run.exit, Exit::Failed, "{after:?}: {}", run.text());
            run.says("The key stays for that");
            kept += 1;
            shown += usize::from(run.text().contains("hostmux still has"));
        }
        // What is still to come of them comes to the next runs.
        let is_done = (0..20).any(|_| scene.run(REMOVE).exit == Exit::Ok);
        assert!(is_done && scene.vast.own(MACHINE).is_empty() && !scene.has(KEY_FILE));
    }
    assert!(
        kept > shown && shown > 0 && ended > 0,
        "{kept} {shown} {ended}"
    );
}

fn looks_at_instances(vast: &Double) -> usize {
    let log = vast.log();
    let looks = log.iter();
    looks
        .filter(|(method, path)| method == "GET" && path.contains("/instances/"))
        .count()
}

/// A block after each of these looks at the instances, the next one being number `look`.
fn come(vast: &Double, look: usize, after: Vec<usize>) {
    if after.iter().all(|at| *at < look) {
        return;
    }
    vast.after_instances(move |vast| {
        if after.contains(&look) {
            vast.rent_to_host(MACHINE, &[0], Some(&format!("hostmux-{MACHINE}")));
        }
        come(vast, look + 1, after);
    });
}

/// Vast does not answer for the plan, and answers by the end: what it says then counts.
#[test]
fn a_marketplace_that_answers_again_by_the_end_is_believed() {
    let ready = |beta: bool| {
        let scene = Scene::with(beta, true);
        scene.block();
        scene.vast.fault(|faults| faults.status = Some(500));
        scene
    };
    let at = at_settings(&|| Scene::with(false, true), REMOVE);
    let mends = |scene: &Scene, is_listed: bool| {
        let vast = scene.vast.clone();
        scene.host.before_call(at, move |_| {
            vast.fault(|faults| faults.status = None);
            if is_listed {
                vast.list_with(listed());
            }
        });
    };
    let scene = ready(false);
    mends(&scene, false);
    scene.is(REMOVE, Exit::Ok);
    assert!(scene.vast.own(MACHINE).is_empty() && !scene.has(KEY_FILE));

    // Nothing is ended on a machine that is listed.
    let scene = ready(false);
    mends(&scene, true);
    scene
        .is(REMOVE, Exit::Failed)
        .says("does not remove them. End the listing first");
    assert!(scene.has(KEY_FILE));
    let again = "does not watch Vast any more";
    scene.refuses(REMOVE, Exit::Attention, again);
    scene.vast.list(false);
    scene.is(REMOVE, Exit::Ok);
    assert!(scene.vast.own(MACHINE).is_empty() && !scene.has(KEY_FILE));

    // The same after the yes to the risk, with another one beside it.
    let scene = ready(true);
    mends(&scene, true);
    let run = scene.typing(&["remove", "vast"], &["yes", "yes"], &[]);
    assert_eq!(run.exit, Exit::Failed, "{}", run.text());
    run.says("End the listing first");
    assert!(scene.has(KEY_FILE));
}

/// Somebody comes while the host reads the plan: it is not the one that they said yes to.
#[test]
fn whoever_comes_while_the_host_reads_keeps_the_marketplace() {
    type Comes = fn(&SimulatedHost, &Server);
    let cases: [(&str, Comes); 5] = [
        ("nobody", |_, _| {}),
        ("a listing", |_, vast| vast.list_with(listed())),
        ("a renter", |_, vast| {
            vast.list_with(listed());
            vast.rent(0, Class::OnDemand).expect("a renter");
            vast.list(false);
        }),
        ("a hold", |host, _| {
            support::hold(host);
            let book = host.text(BOOK).expect("holds");
            host.put(BOOK, &book.replace("\"alpha\"", "\"vast\""));
        }),
        ("a block", |_, vast| {
            vast.rent_to_host(MACHINE, &[0], Some(&format!("hostmux-{MACHINE}")));
        }),
    ];
    for (who, comes) in cases {
        let scene = Scene::with(true, true);
        let (host, vast) = (scene.host.clone(), scene.vast.clone());
        let person = Typist {
            is_there: true,
            lines: ["yes".to_owned()].into(),
            unseen: [].into(),
            meanwhile: Some(Box::new(move || comes(&host, &vast))),
        };
        let run = scene.run_as(&REMOVE[..2], person);
        if who == "nobody" {
            assert_eq!(run.exit, Exit::Ok, "{}", run.text());
            continue;
        }
        assert_eq!(run.exit, Exit::Attention, "{who}: {}", run.text());
        run.says("changed meanwhile");
        assert_eq!(scene.host.calls(), [""; 0], "{who}");
        assert!(scene.is_watched() && scene.has(KEY_FILE), "{who}");
    }
}

/// An agent is no business of an uninstall unless hostmux had to do with it, and then it goes
/// first, whoever installed it.
#[test]
fn an_agent_goes_first_whoever_installed_it() {
    let scene = Scene::with(true, true);
    scene.host.put(AGENT, "by hand");
    for args in [REMOVE_BETA, UNINSTALL] {
        scene.refuses(args, Exit::Attention, "beta-agent uninstall");
    }
    scene.host.break_down(AGENT);
    scene.refuses(REMOVE_BETA, Exit::Failed, "does not answer");
    scene.refuses(UNINSTALL, Exit::Attention, "Beta's own agent is still here");
    scene.host.mend();
    scene.change(|content| drop(content.items.remove(AGENT)));
    scene.is(REMOVE_BETA, Exit::Ok);

    let scene = Scene::with(false, true);
    scene.host.put(AGENT, "nobody asked for it");
    scene.is(UNINSTALL, Exit::Ok);
    assert!(scene.has(AGENT));
}

/// A look at systemd that fails does not say that the coordinator is down.
#[test]
fn a_look_at_the_service_that_fails_is_no_answer() {
    let scene = Scene::with(true, true);
    scene.answer(None, Some("later"));
    scene.host.break_down("systemctl");
    for args in [REMOVE, ADD] {
        let before = scene.host.content();
        let run = scene.is(args, Exit::Failed);
        assert!(!run.text().contains("does not run"), "{}", run.text());
        assert_same(&scene.host.content(), &before, "nothing changed");
    }
    scene.host.mend();
    // Something is to do at the start of the coordinator, and one read of any kind fails.
    let ready = || {
        let scene = Scene::with(true, true);
        scene.change(|content| {
            let service = content.services.get_mut("hostmux").expect("a service");
            service.is_enabled = false;
        });
        scene
    };
    let dry = &["remove", "vast", "--dry-run"];
    let clean = ready();
    clean
        .is(dry, Exit::Attention)
        .says("would not start with the machine");
    let mut unsure = 0;
    for read in 0..clean.host.reads() {
        let scene = ready();
        scene.host.set_silent_read(read);
        let run = scene.run(dry);
        let text = run.text();
        assert!(
            !text.contains("the coordinator does not run"),
            "{read}: {text}"
        );
        if text.contains("whether the coordinator runs cannot be told") {
            assert_eq!(run.exit, Exit::Failed, "{read}: {text}");
            unsure += 1;
        }
    }
    assert!(unsure > 0);
}

/// Two runs are cut off anywhere, one after the other, and a third one goes through. The
/// coordinator goes by the settings that are there then, and not by some that it read before.
/// Every place is cut with every other, and each pair in one way out of five.
#[test]
fn what_the_coordinator_goes_by_is_what_is_there_after_two_cuts() {
    for (has_vast, one, two) in [(true, REMOVE, ADD), (false, ADD, REMOVE)] {
        let ready = || {
            let scene = Scene::with(true, has_vast);
            scene.answer(None, Some("later"));
            scene
        };
        let clean = ready();
        clean.is(one, Exit::Ok);
        for first in 0..clean.host.calls().len() {
            for (way, fault) in FAULTS.into_iter().enumerate() {
                let cut_once = || {
                    let scene = ready();
                    scene.host.set_fault(first, fault);
                    scene.run(one);
                    scene.host.restart();
                    scene
                };
                let clean = cut_once();
                clean.run(two);
                for second in 0..clean.host.calls().len() {
                    for (other, then) in FAULTS.into_iter().enumerate() {
                        if (first + second + way + other) % FAULTS.len() != 0 {
                            continue;
                        }
                        let when = format!("{one:?} {fault:?} at {first}, {then:?} at {second}");
                        let scene = cut_once();
                        scene.host.set_fault(second, then);
                        scene.run(two);
                        scene.host.restart();
                        is_ended(&scene.run(one), &when);
                        assert_eq!(scene.is_watched(), !has_vast, "{when}");
                        let in_use = scene.host.settings_in_use();
                        assert_eq!(in_use, scene.host.text(SETTINGS), "{when}");
                        assert!(is_up(&scene.host) && starts(&scene.host) == 0, "{when}");
                        assert!(is_all_done(&record(&scene.host)), "{when}");
                    }
                }
            }
        }
    }
}

/// A change of the priority between a run that was stopped and the one that goes on with it
/// loses nothing of what the first one had begun.
#[test]
fn a_priority_that_is_set_in_between_leaves_a_stopped_run_to_go_on() {
    let set = &["set", "priority", "never_displace", "--yes"];
    for (has_vast, args) in [(true, REMOVE), (false, ADD)] {
        let ready = || {
            let scene = Scene::with(true, has_vast);
            scene.answer(None, Some("later"));
            scene
        };
        let clean = ready();
        clean.is(args, Exit::Ok);
        let after = apart_from_record(&clean.host);
        for (at, call) in clean.host.calls().iter().enumerate() {
            for fault in FAULTS {
                let when = format!("{args:?}, {fault:?} at {at}, {call}");
                let scene = ready();
                scene.host.set_fault(at, fault);
                scene.run(args);
                scene.host.restart();
                let is_watched = scene.is_watched();
                let run = scene.run(set);
                assert_eq!(run.exit, Exit::Ok, "{when}: {}", run.text());
                assert_eq!(scene.is_watched(), is_watched, "{when}");
                let in_use = scene.host.settings_in_use();
                assert_eq!(in_use, scene.host.text(SETTINGS), "{when}");
                is_ended(&scene.run(args), &when);
                assert_same(&apart_from_record(&scene.host), &after, &when);
                assert!(is_all_done(&record(&scene.host)), "{when}");
                assert!(is_up(&scene.host) && starts(&scene.host) == 0, "{when}");
            }
        }
    }
}

/// Settings that may not have been read are read only by a coordinator that runs and that would
/// come up again.
#[test]
fn an_owed_start_stops_nobody_and_starts_nobody() {
    let ready = || {
        let whole = || Scene::with(true, true);
        let scene = whole();
        scene
            .host
            .set_fault(at_settings(&whole, REMOVE), Fault::EndsAfter);
        scene.run(REMOVE);
        scene.host.restart();
        scene.answer(None, Some("later"));
        // Before anything but the record is written.
        scene.host.set_fault(0, Fault::EndsAfter);
        scene.run(ADD);
        scene.host.restart();
        assert!(!scene.is_watched());
        assert_ne!(scene.host.settings_in_use(), scene.host.text(SETTINGS));
        scene
    };
    let scene = ready();
    scene.change(|content| {
        let directory = Item::Directory(0o750, 997, 997);
        content.items.insert(BOOK.to_owned(), directory);
    });
    scene.refuses(REMOVE, Exit::Attention, "it would not come up");
    assert!(is_up(&scene.host) && scene.has(KEY_FILE));

    let scene = ready();
    scene.host.run("hostmux", false).expect("it stops");
    scene.host.restart();
    scene.refuses(REMOVE, Exit::Attention, "This command does not start it");
    assert!(!is_up(&scene.host) && scene.has(KEY_FILE));

    let scene = ready();
    scene.is(REMOVE, Exit::Ok);
    assert_eq!(scene.host.settings_in_use(), scene.host.text(SETTINGS));
}

/// Settings whose reading is owed are still what setup wrote last. If the file goes before that,
/// what it said of Vast is not forgotten.
#[test]
fn settings_that_are_read_again_stay_known() {
    let cut = |scene: &Scene, args: &[&str], at: usize, fault: Fault| {
        scene.host.set_fault(at, fault);
        scene.run(args);
        scene.host.restart();
    };
    let ready = || {
        let whole = || {
            let scene = Scene::with(true, false);
            scene.answer(None, Some("later"));
            scene
        };
        let scene = whole();
        cut(&scene, ADD, at_settings(&whole, ADD), Fault::EndsAfter);
        scene
    };
    let scene = ready();
    cut(
        &scene,
        REMOVE,
        at_settings(&ready, REMOVE),
        Fault::EndsBefore,
    );
    // It writes down that it goes on, and nothing more.
    cut(&scene, ADD, 0, Fault::EndsAfter);
    assert!(scene.is_watched());
    scene.change(|content| drop(content.items.remove(SETTINGS)));
    scene.answer(Some("later"), None);
    let says = "the coordinator watches Vast, and the answers leave it out";
    scene.refuses(SETUP, Exit::Attention, says);
}

/// Until a `remove` has come to its end, every command that looks at the machine says so.
#[test]
fn a_remove_that_is_not_at_its_end_is_told_by_the_others() {
    let ready = || Scene::with(true, true);
    let told = "`hostmux remove vast` goes on with it";
    for (args, exit) in [
        (SETUP, Exit::Ok),
        (ADD_BETA, Exit::Ok),
        (REPAIR, Exit::Attention),
        (&["repair", "--dry-run"], Exit::Attention),
        // The coordinator does not answer in a simulation.
        (&["status"], Exit::Failed),
    ] {
        let scene = half_removed(&ready);
        scene.answer(Some("later"), None);
        scene.is(args, exit).says(told);
        assert!(scene.has(KEY_FILE));
        scene.is(REMOVE, Exit::Ok);
        let run = scene.run(args);
        assert!(!run.text().contains(told), "{args:?}: {}", run.text());
        // Nor is it said of one that is connected.
        let scene = ready();
        scene.answer(Some("later"), Some("later"));
        let run = scene.run(args);
        assert!(!run.text().contains(told), "{args:?}: {}", run.text());
    }
}

/// An `add` that was stopped between the key and the settings looks like a `remove` that was.
/// The host can go on with either.
#[test]
fn an_add_that_was_stopped_after_the_key_can_go_either_way() {
    let ready = || {
        let scene = Scene::with(true, false);
        scene.answer(None, Some("later"));
        scene
    };
    let at = at_settings(&ready, ADD);
    for args in [REPAIR, &["status"]] {
        for (then, is_watched) in [(ADD, true), (REMOVE, false)] {
            let scene = ready();
            // The record of the settings comes right before them.
            scene.host.set_fault(at - 1, Fault::EndsBefore);
            scene.run(ADD);
            scene.host.restart();
            assert!(scene.has(KEY_FILE) && !scene.is_watched());
            let run = scene.run(args);
            assert_ne!(run.exit, Exit::Ok);
            run.says("`hostmux remove vast` goes on with it, and `hostmux add vast` connects Vast");
            scene.is(then, Exit::Ok);
            assert_eq!(scene.is_watched(), is_watched);
            let run = scene.run(args);
            assert!(!run.text().contains("is not connected"), "{}", run.text());
        }
    }
}

/// hostmux deletes no key's file that somebody changed since. It says which one the host
/// deletes, and is quiet once that is done.
#[test]
fn a_key_that_was_changed_is_the_hosts_to_delete() {
    type Changes = fn(&mut hostmux::engine::host::FileAt);
    let changes: [Changes; 2] = [|file| file.mode = 0o640, |file| file.uid = 0];
    for change in changes {
        let scene = Scene::with(true, true);
        scene.block();
        scene.change(|content| {
            let Some(Item::File(file)) = content.items.get_mut(KEY_FILE) else {
                panic!("a key");
            };
            change(file);
        });
        for _ in 0..2 {
            let run = scene.is(REMOVE, Exit::Attention);
            run.says("Vast is removed");
            run.says(&format!("{KEY_FILE}: it is not as setup wrote it"));
            run.says("Delete that file yourself");
            assert!(scene.has(KEY_FILE) && scene.vast.own(MACHINE).is_empty());
        }
        for args in [REPAIR, &["status"]] {
            let run = scene.run(args);
            assert_ne!(run.exit, Exit::Ok);
            run.says(&format!("because {KEY_FILE} is not as setup wrote it"));
            run.says("delete that file yourself");
            assert!(!run.text().contains("goes on with it"), "{}", run.text());
        }
        scene.change(|content| drop(content.items.remove(KEY_FILE)));
        scene.is(REPAIR, Exit::Ok);
        let run = scene.run(&["status"]);
        assert!(!run.text().contains("is not connected"), "{}", run.text());
    }
}

/// The last one went while it was listed. Whoever connects another one is told before the yes.
#[test]
fn one_that_may_go_on_renting_out_is_named_before_another_comes() {
    let told = "a GPU can be rented TWICE";
    for args in [ADD_BETA, SETUP] {
        let scene = Scene::with(false, true);
        scene.vast.list_with(listed());
        scene.is(REMOVE, Exit::Ok);
        scene.answer(Some("later"), None);
        let dry: Vec<&str> = args.iter().filter(|it| **it != "--yes").copied().collect();
        let dry = [&dry[..], &["--dry-run"]].concat();
        let run = scene.is(&dry, Exit::Ok);
        run.says(told);
        run.says("Vast listed this machine when it was removed");
        let run = scene.is(&[&dry[..], &["--json"]].concat(), Exit::Ok);
        let plan: Value = serde_json::from_str(&run.out).expect("JSON alone");
        assert_eq!(plan["notes"].as_array().map(Vec::len), Some(1), "{plan}");
        scene.is(args, Exit::Ok).says(told);
        // It is connected again, and nothing is left of the note.
        scene.answer(None, Some("keep"));
        let run = scene.is(ADD, Exit::Ok);
        assert!(!run.text().contains(told), "{}", run.text());
        assert!(!scene.host.text(FILE).expect("a record").contains("removed"));
        scene.is(UNINSTALL, Exit::Ok);
    }
    // One that did not list it is no danger, and one that could not be asked may be.
    for (spoil, is_told) in [(false, false), (true, true)] {
        let scene = Scene::with(false, true);
        if spoil {
            scene.vast.revoke(KEY);
        }
        scene.run(REMOVE);
        scene.answer(Some("later"), None);
        let run = scene.is(ADD_BETA, Exit::Ok);
        assert_eq!(
            run.text().contains("rented TWICE"),
            is_told,
            "{}",
            run.text()
        );
    }
}

/// The last one went with somebody on the machine there and the listing ended. A contract that
/// has stopped can start again beside another marketplace's renter.
#[test]
fn one_that_had_somebody_there_is_named_before_another_comes() {
    type Comes = fn(&Scene);
    let runs: Comes = |scene| {
        scene.vast.rent(0, Class::OnDemand).expect("a renter");
    };
    let has_stopped: Comes = |scene| {
        let renter = scene.vast.rent(0, Class::OnDemand).expect("a renter");
        scene.vast.stop(renter);
    };
    let own: Comes = |scene| {
        scene.vast.rent_to_host(MACHINE, &[1], None);
    };
    let nobody: Comes = |_| {};
    let somebody = "Somebody was on this machine on Vast when it was removed";
    let cases = [
        (runs, true),
        (has_stopped, true),
        (own, true),
        (nobody, false),
    ];
    for (comes, is_told) in cases {
        for args in [ADD_BETA, SETUP] {
            let scene = Scene::with(false, true);
            scene.vast.list_with(listed());
            comes(&scene);
            scene.vast.list(false);
            scene.is(REMOVE, Exit::Ok);
            scene.answer(Some("later"), None);
            let dry: Vec<&str> = args.iter().filter(|it| **it != "--yes").copied().collect();
            let run = scene.is(&[&dry[..], &["--dry-run"]].concat(), Exit::Ok);
            let text = run.text();
            assert_eq!(text.contains(somebody), is_told, "{text}");
            assert_eq!(
                text.contains("a GPU can be rented TWICE"),
                is_told,
                "{text}"
            );
            assert!(!text.contains("listed this machine"), "{text}");
            scene.is(args, Exit::Ok);
        }
    }
    // Both, and whoever came while the settings were written counts too.
    let at = at_settings(&|| Scene::with(false, true), REMOVE);
    let scene = Scene::with(false, true);
    scene.vast.list_with(listed());
    let vast = scene.vast.clone();
    scene.host.before_call(at, move |_| {
        vast.rent(0, Class::OnDemand).expect("a renter");
    });
    scene.is(REMOVE, Exit::Ok);
    scene.answer(Some("later"), None);
    let run = scene.is(ADD_BETA, Exit::Ok);
    run.says("Vast listed this machine when it was removed");
    run.says("Somebody was on it there, too");

    // What was seen in the plan counts if nobody can tell at the end, nor later.
    let scene = Scene::with(false, true);
    scene.vast.list_with(listed());
    runs(&scene);
    scene.vast.list(false);
    let vast = scene.vast.clone();
    scene.host.before_call(at, move |_| vast.revoke(KEY));
    scene.is(REMOVE, Exit::Failed);
    scene.host.restart();
    scene.is(REMOVE, Exit::Attention);
    assert!(!scene.has(KEY_FILE));
    scene.answer(Some("later"), None);
    scene.is(ADD_BETA, Exit::Ok).says(somebody);
}

/// An `add` that was stopped anywhere, with a number that only the host knew, can be taken back
/// by `remove`, and nothing of it stays.
#[test]
fn an_add_that_was_stopped_is_taken_back_by_a_remove() {
    let ready = || {
        let scene = typed(true, false);
        scene.answer_typed(false, true);
        scene
    };
    let clean = ready();
    let bare = apart_from_record(&clean.host);
    clean.is(ADD, Exit::Ok);
    let mut unsure = 0;
    for (at, call) in clean.host.calls().iter().enumerate() {
        for fault in FAULTS {
            let when = format!("{fault:?} at {at}, {call}");
            let scene = ready();
            scene.host.set_fault(at, fault);
            scene.run(ADD);
            scene.host.restart();
            let mut run = scene.run(REMOVE);
            if run.exit == Exit::Failed {
                // Its key is there, and the settings never named it.
                run.says("`--yes` does not say it");
                run = scene.typing(&REMOVE[..2], &["yes", "yes"], &[]);
                run.says("whose label begins with hostmux-");
                assert_eq!(run.exit, Exit::Attention, "{when}: {}", run.text());
                unsure += 1;
            } else {
                is_ended(&run, &when);
            }
            assert!(is_up(&scene.host), "{when}");
            assert_same(&apart_from_record(&scene.host), &bare, &when);
            assert!(is_all_done(&record(&scene.host)), "{when}");
            let run = scene.run(UNINSTALL);
            assert_eq!(run.exit, Exit::Ok, "{when}: {}", run.text());
        }
    }
    assert!(unsure > 0);
}

/// Wherever a `remove` breaks off, whatever is done to another marketplace after it, and
/// whichever command ends it: no block is left without its key, unless the host was told of it.
#[test]
fn no_block_is_left_without_its_key_whatever_comes_between() {
    for is_typed in [false, true] {
        for has_beta in [true, false] {
            let ready = || {
                let scene = match is_typed {
                    true => typed(has_beta, true),
                    false => Scene::with(has_beta, true),
                };
                scene.block();
                scene
            };
            let between = if has_beta { REMOVE_BETA } else { ADD_BETA };
            let clean = ready();
            clean.is(REMOVE, Exit::Ok);
            for (at, call) in clean.host.calls().iter().enumerate() {
                for fault in FAULTS {
                    for last in [REMOVE, SETUP, UNINSTALL] {
                        let when =
                            format!("{is_typed} {has_beta} {fault:?} at {at}, {call}, {last:?}");
                        let scene = ready();
                        scene.host.set_fault(at, fault);
                        let run = scene.run(REMOVE);
                        keeps_the_key_or_says_so(&scene, &run, &when);
                        scene.host.restart();
                        scene.answer(Some("later"), None);
                        let run = scene.run(between);
                        assert_eq!(run.exit, Exit::Ok, "{when}: {}", run.text());
                        keeps_the_key_or_says_so(&scene, &run, &when);
                        scene.answer_typed(true, true);
                        if !is_typed {
                            scene.answer(Some("later"), Some("later"));
                        }
                        let run = scene.run(last);
                        assert!(
                            [Exit::Ok, Exit::Attention].contains(&run.exit),
                            "{when}: {}",
                            run.text()
                        );
                        keeps_the_key_or_says_so(&scene, &run, &when);
                        if last == REMOVE {
                            is_ended(&run, &when);
                            assert!(scene.vast.own(MACHINE).is_empty(), "{when}");
                        }
                        if last == SETUP {
                            assert!(scene.is_watched() && is_up(&scene.host), "{when}");
                        }
                    }
                }
            }
        }
    }
}

/// How a marketplace that hostmux watches stands, and what `remove --yes` and `uninstall --yes`
/// make of it.
#[test]
fn what_is_known_decides_what_is_said_and_what_goes() {
    type Stands = fn(&Scene);
    /// The exit, whether the key is there after it and a block is, and what is said.
    type Ends = (Exit, bool, bool, &'static str);
    let silent: Stands = |scene| scene.vast.fault(|faults| faults.status = Some(500));
    let refused: Stands = |scene| scene.vast.revoke(KEY);
    let is_listed: Stands = |scene| scene.vast.list_with(listed());
    let has_block: Stands = Scene::block;
    let has_stopped: Stands = |scene| {
        let label = format!("hostmux-{MACHINE}");
        let block = scene.vast.rent_to_host(MACHINE, &[0], Some(&label));
        scene.vast.stop(block);
    };
    // The coordinator asked for a block and did not see what became of it.
    let has_asked: Stands = |scene| {
        let asked = json!({ "behind": {}, "stopped": [], "running": [], "covered": [] });
        let kept = json!({
            "format": 1, "machine": MACHINE, "proved": {}, "behind": {}, "asked": asked,
        });
        scene
            .host
            .put("/var/lib/hostmux/vast-blocks.json", &kept.to_string());
    };
    let has_no_key: Stands = |scene| scene.change(|it| drop(it.items.remove(KEY_FILE)));
    let out_of_it: Stands = Scene::edit_out;
    let (done, stays, fails) = (Exit::Ok, Exit::Attention, Exit::Failed);
    let label = "whose label begins with hostmux-";
    let cases: [(&str, bool, &[Stands], Ends, Ends); 14] = [
        (
            "nobody",
            true,
            &[],
            (done, false, false, "No block of hostmux's was seen"),
            (done, false, false, "No block of hostmux's was seen"),
        ),
        (
            "a block",
            true,
            &[has_block],
            (done, false, false, "End every block"),
            (stays, false, true, label),
        ),
        (
            "a stopped block",
            true,
            &[has_stopped],
            (done, false, false, "End every block"),
            (stays, false, true, label),
        ),
        (
            "a stopped block, alone",
            false,
            &[has_stopped],
            (done, false, false, "End every block"),
            (stays, false, true, label),
        ),
        (
            "listed",
            true,
            &[is_listed],
            (stays, true, false, "End the listing first"),
            (done, false, false, "No block of hostmux's was seen"),
        ),
        (
            "listed, alone",
            false,
            &[is_listed],
            (done, false, false, "goes on renting"),
            (done, false, false, "No block of hostmux's was seen"),
        ),
        (
            "listed with a block, alone",
            false,
            &[is_listed, has_block],
            (stays, true, true, "by itself"),
            (stays, false, true, label),
        ),
        (
            "silent",
            true,
            &[silent, has_block],
            (fails, true, true, "NOBODY CAN TELL"),
            (stays, false, true, label),
        ),
        (
            "silent, alone",
            false,
            &[silent, has_block],
            (stays, false, true, label),
            (stays, false, true, label),
        ),
        (
            "refused, alone",
            false,
            &[refused, has_block],
            (stays, false, true, label),
            (stays, false, true, label),
        ),
        (
            "asked for and not shown",
            true,
            &[has_asked],
            (stays, false, false, label),
            (stays, false, false, label),
        ),
        (
            "no key",
            true,
            &[has_no_key, has_block],
            (fails, false, true, "NOBODY CAN TELL"),
            (stays, false, true, label),
        ),
        (
            "out of the settings",
            true,
            &[out_of_it, has_block],
            (done, false, false, "End every"),
            (stays, false, true, label),
        ),
        (
            "out of the settings, listed",
            true,
            &[out_of_it, is_listed],
            (stays, true, false, "End the listing first"),
            (stays, false, false, "it was changed since"),
        ),
    ];
    for (what, beta, stands, removed, uninstalled) in cases {
        for is_typed in [false, true] {
            for (args, ends) in [(REMOVE, removed), (UNINSTALL, uninstalled)] {
                let when = format!("{what}, {is_typed}, {args:?}");
                let scene = match is_typed {
                    true => typed(beta, true),
                    false => Scene::with(beta, true),
                };
                stands.iter().for_each(|it| it(&scene));
                let run = scene.run(args);
                let (exit, has_key, has_block, says) = ends;
                let text = run.text();
                assert_eq!(run.exit, exit, "{when}: {text}");
                assert_eq!(scene.has(KEY_FILE), has_key, "{when}: {text}");
                let is_there = !scene.vast.own(MACHINE).is_empty();
                assert_eq!(is_there, has_block, "{when}: {text}");
                run.says(says);
            }
        }
    }
}

/// A coordinator that would not come up again keeps its settings.
#[test]
fn a_coordinator_that_would_not_come_back_is_not_started_again() {
    for (has_vast, args) in [(false, ADD), (true, REMOVE)] {
        let scene = Scene::with(true, has_vast);
        scene.answer(None, Some("later"));
        scene.change(|content| {
            content
                .items
                .insert(BOOK.to_owned(), Item::Directory(0o750, 997, 997));
        });
        scene.refuses(args, Exit::Attention, "holds.json");
        assert!(is_up(&scene.host));
    }
}

/// The real coordinator: its block for Beta's renter is ended with Vast, the renter's hold
/// is there after its new start, and `add` brings the block back.
#[test]
fn the_real_coordinator_keeps_its_holds_through_a_remove_and_an_add() {
    let scene = Scene::with(true, true);
    let disk = Arc::<Disk>::default();
    let start = |has_vast: bool| {
        let vast = Vast::new(Parts {
            address: scene.vast.address(),
            machine_id: MACHINE,
            key: Key::new(KEY).expect("a key"),
            machine: scene.vast.machine(),
            clock: scene.clock.clone(),
            pace: Pace::default(),
            proofs: None,
        });
        let adapter: Arc<dyn Adapter> = Arc::new(vast.expect("an adapter"));
        let parts = coordinator::Parts {
            machine: scene.vast.machine(),
            adapters: has_vast.then_some(adapter).into_iter().collect(),
            cooperating: vec![name("beta")],
            clock: scene.clock.clone(),
            storage: Box::new(SharedDisk(disk.clone())),
            alerts: Arc::<Heard>::default(),
            priority: Priority::NeverDisplace,
            checks: Vec::new(),
        };
        Coordinator::start(parts, disk.book())
    };
    let tick = |coordinator: &Coordinator| {
        for _ in 0..8 {
            scene.clock.advance(TICK);
            coordinator.tick();
        }
    };
    let writes_down = || {
        let text = serde_json::to_string(&disk.book()).expect("JSON");
        scene.host.put(BOOK, &text);
    };
    scene.vast.list_with(listed());
    let first = start(true);
    tick(&first);
    let request = HoldRequest {
        gpus: [Double::gpu(0)].into(),
        disk_gb: 10,
        reference: Reference::try_from("r").expect("a reference"),
        class: Class::OnDemand,
        kind: Kind::Renter,
        marketplace: None,
        wait: Duration::ZERO,
    };
    first
        .create_hold(&Caller::Marketplace(name("beta")), &request)
        .expect("a hold");
    assert!(!scene.vast.own(MACHINE).is_empty(), "it blocks Vast");
    writes_down();
    // Listed, it stays. The host ends the listing, and the block is still there.
    scene.refuses(REMOVE, Exit::Attention, "End the listing first");
    scene.vast.list(false);
    drop(first);
    scene.is(REMOVE, Exit::Ok);
    assert!(scene.vast.own(MACHINE).is_empty());
    let second = start(false);
    tick(&second);
    writes_down();
    let holds = read_book(scene.host.text(BOOK).expect("holds").as_bytes()).expect("a book");
    assert_eq!(holds.holds.len(), 1);
    scene.refuses(
        &["remove", "beta", "--yes"],
        Exit::Attention,
        "a renter of Beta's",
    );

    // It comes back under the hold, and a listing that is made then would not be sent.
    scene.answer(None, Some("create"));
    if cfg!(feature = "vast-listing") {
        scene.refuses(
            ADD,
            Exit::Attention,
            "this could offer a GPU that someone has",
        );
    }
    scene.answer(None, Some("later"));
    scene.is(ADD, Exit::Ok);
    drop(second);
    scene.vast.list_with(listed());
    let third = start(true);
    tick(&third);
    assert!(!scene.vast.own(MACHINE).is_empty(), "it blocks Vast again");
    assert!(!scene.vast.is_open(0));
}

/// What only a build that lists can do.
#[cfg(feature = "vast-listing")]
mod listing {
    use super::*;

    const LIST: &[&str] = &["list", "vast", "--answers", "/answers", "--yes"];

    #[test]
    fn a_listing_is_made_and_then_changed_with_the_old_values_beside_the_new() {
        let scene = Scene::with(true, true);
        let before = apart_from_record(&scene.host);
        scene.answer(None, Some("change"));
        scene.refuses(LIST, Exit::Attention, "there is no listing to change");
        scene.answer(None, Some("create"));
        scene.is(LIST, Exit::Ok);
        assert_eq!(scene.vast.listings().len(), 1);
        // The same again is there already.
        scene
            .is(LIST, Exit::Ok)
            .says("Nothing is sent for this one");
        scene.vast.list_with(listed());
        scene.refuses(LIST, Exit::Attention, "Vast lists this machine already");
        scene.answer(None, Some("change"));
        let run = scene.is(
            &["list", "vast", "--answers", "/answers", "--dry-run"],
            Exit::Ok,
        );
        run.says("0.5");
        run.says("0.42");
        assert_eq!(scene.vast.listing(), Some(listed()));
        scene.is(LIST, Exit::Ok);
        assert_eq!(scene.vast.listings().len(), 2);
        // Nothing of the machine is another one.
        let mut after = apart_from_record(&scene.host);
        after
            .items
            .insert("/answers".to_owned(), before.items["/answers"].clone());
        assert_same(&after, &before, "a listing");
        assert!(starts(&scene.host) == 0 && is_all_done(&record(&scene.host)));
        for word in ["keep", "later"] {
            scene.answer(None, Some(word));
            scene.refuses(LIST, Exit::Attention, "`create` or `change`");
        }
        scene
            .is(UNINSTALL, Exit::Ok)
            .says("Your listing on Vast is left as it is");
        assert_eq!(scene.vast.listings().len(), 2);
    }

    #[test]
    fn a_person_sees_the_listing_and_says_yes_to_its_change_by_itself() {
        let ready = || {
            let scene = Scene::with(true, true);
            scene.vast.list_with(listed());
            scene
        };
        let values = ["change", "2027-03-01", "0.10", "0.42", ""];
        let risks = ["yes", "yes"];
        let scene = ready();
        let lines = [&values[..], &risks, &["yes", "yes"]].concat();
        let run = scene.typing(&["list", "vast"], &lines, &[SETUP_KEY]);
        assert_eq!(run.exit, Exit::Ok, "{}", run.text());
        run.says("Vast lists this machine now, at $0.50 for a GPU-hour");
        run.says("Replace the values of your listing on Vast");
        assert_eq!(scene.vast.listings().len(), 1);
        for (last, exit) in [
            (vec!["keep"], Exit::Ok),
            (vec![""], Exit::Ok),
            ([&values[..], &risks, &["no"]].concat(), Exit::Attention),
            (
                [&values[..], &risks, &["yes", "no"]].concat(),
                Exit::Attention,
            ),
        ] {
            let scene = ready();
            let run = scene.typing(&["list", "vast"], &last, &[SETUP_KEY]);
            assert_eq!(run.exit, exit, "{last:?}: {}", run.text());
            assert_eq!(scene.vast.listing(), Some(listed()), "{last:?}");
        }
    }

    /// Nothing is offered under somebody's hold, whether it is there before the plan or comes
    /// after the yes, and no listing is made on a machine that is not whole.
    #[test]
    fn a_hold_or_a_step_that_does_not_hold_stops_a_listing() {
        let scene = Scene::with(true, true);
        scene.answer(None, Some("create"));
        scene.hold("beta", "renter");
        scene.refuses(LIST, Exit::Attention, "beta has GPU-00000000");

        let scene = Scene::with(true, true);
        let host = scene.host.clone();
        let values = ["", "2027-03-01", "0.10", "0.42", "", "yes", "yes", "yes"];
        let person = Typist {
            is_there: true,
            lines: values.iter().map(|line| (*line).to_owned()).collect(),
            unseen: [SETUP_KEY.to_owned()].into(),
            meanwhile: Some(Box::new(move || support::hold(&host))),
        };
        let run = scene.run_as(&["list", "vast"], person);
        assert_eq!(run.exit, Exit::Attention, "{}", run.text());
        run.says("this could offer a GPU that someone has");
        assert!(scene.vast.listings().is_empty());

        let scene = Scene::with(true, true);
        scene.answer(None, Some("create"));
        scene.change(|content| {
            let unit = "/etc/systemd/system/hostmux.service";
            content.items.remove(unit).expect("the unit");
        });
        scene.refuses(LIST, Exit::Attention, "`hostmux repair` puts it back");
    }

    /// `add` makes a listing where there is none, and changes none that is there.
    #[test]
    fn an_add_makes_a_listing_and_changes_none() {
        let scene = Scene::with(true, false);
        scene.answer(None, Some("create"));
        scene.is(ADD, Exit::Ok);
        assert_eq!(scene.vast.listings().len(), 1);
        scene.is(ADD, Exit::Ok);
        assert_eq!(scene.vast.listings().len(), 1, "it is there");
        scene.answer(None, Some("change"));
        scene.refuses(ADD, Exit::Attention, "`hostmux add` changes no listing");

        let scene = Scene::with(true, false);
        scene.vast.list_with(listed());
        scene.answer(None, Some("create"));
        scene.refuses(ADD, Exit::Attention, "Vast lists this machine already");
        scene.answer(None, Some("keep"));
        scene.is(ADD, Exit::Ok);
        assert!(scene.vast.listings().is_empty());
        scene.vast.list(false);
        scene.is(REMOVE, Exit::Ok);
        assert!(scene.vast.listings().is_empty());
    }

    /// Wherever a run stops, one listing is sent and no second one.
    #[test]
    fn a_run_that_stops_anywhere_sends_one_listing() {
        for (has_vast, args) in [(true, LIST), (false, ADD)] {
            let ready = || {
                let scene = Scene::with(true, has_vast);
                scene.answer(None, Some("create"));
                scene
            };
            let clean = ready();
            clean.is(args, Exit::Ok);
            for (at, call) in clean.host.calls().iter().enumerate() {
                for fault in FAULTS {
                    let when = format!("{args:?} {fault:?} at {at}, {call}");
                    let scene = ready();
                    scene.host.set_fault(at, fault);
                    scene.run(args);
                    scene.host.restart();
                    let mut run = scene.run(args);
                    if run.exit == Exit::Attention {
                        run.says("did not see what became of it");
                        assert_eq!(scene.vast.listings().len(), 1, "{when}");
                        scene.answer(None, Some("keep"));
                        run = scene.run(ADD);
                    }
                    assert_eq!(run.exit, Exit::Ok, "{when}: {}", run.text());
                    assert_eq!(scene.vast.listings().len(), 1, "{when}");
                    assert!(is_up(&scene.host), "{when}");
                    scene.vast.list(false);
                    let run = scene.is(REMOVE, Exit::Ok);
                    assert!(!scene.has(KEY_FILE), "{when}: {}", run.text());
                }
            }
        }
    }

    /// The same for whatever cannot be read on the way.
    #[test]
    fn a_read_that_fails_sends_no_second_listing() {
        let ready = || {
            let scene = Scene::with(true, true);
            scene.answer(None, Some("create"));
            scene
        };
        let clean = ready();
        let before = clean.host.reads();
        clean.is(LIST, Exit::Ok);
        for read in before..clean.host.reads() {
            let scene = ready();
            scene.host.set_silent_read(read);
            let run = scene.run(LIST);
            let when = format!("read {read}: {}", run.text());
            assert!(scene.vast.listings().len() <= 1, "{when}");
            assert!(starts(&scene.host) == 0 && is_up(&scene.host), "{when}");
            scene.host.restart();
            let again = scene.run(LIST);
            assert_eq!(scene.vast.listings().len(), 1, "{when} {}", again.text());
        }
    }
}
