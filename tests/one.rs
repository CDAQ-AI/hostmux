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

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use hostmux::Exit;
use hostmux::adapter::Adapter;
use hostmux::adapter::vast::{CALLS, Key, LISTING_CALLS, Pace, Parts, Vast};
use hostmux::clock::{Clock, ManualClock};
use hostmux::coordinator::book::{Kind, read_book};
use hostmux::coordinator::{self, Caller, Coordinator, HoldRequest, Priority, TICK};
use hostmux::digest::sha256;
use hostmux::engine::host::{Act, FileAt, Look};
use hostmux::engine::record::{FILE, Left, Record, State};
use hostmux::engine::simulated::{Content, Fault, Item, SimulatedHost};
use hostmux::engine::{Phase, Probe, Step};
use hostmux::local::client::Silence;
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
const UNIT: &str = "/etc/systemd/system/hostmux.service";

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
    run.says(match cfg!(feature = "vast-listing") {
        true => "`hostmux list vast` makes or changes the listing there",
        false => "`hostmux list vast` shows what to enter to make or change the listing there",
    });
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
    run.says(match cfg!(feature = "vast-listing") {
        true => "That stays as it is. `hostmux list vast` gives it new values",
        false => "`hostmux list vast` shows what to enter to give it new values",
    });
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
            "`hostmux setup`",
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
        let scene = put_back();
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

/// Vast was connected and has a block. Then the host put the settings back as they were before,
/// byte for byte.
fn put_back() -> Scene {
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
    scene
}

/// `hostmux set priority`, there and back, so that the settings are written twice, and once more
/// with nothing to do.
fn sets_priority(scene: &Scene) {
    let mut kit = scene.kit();
    kit.can_displace = true;
    // The coordinator of a build without the other one would not start with it.
    let there = ["on_demand_first", "never_displace"];
    let there = there.iter().filter(|_| cfg!(feature = "priority"));
    for priority in there.chain(&["never_displace"]) {
        let args = &[
            "set",
            "priority",
            priority,
            "--answers",
            "/answers",
            "--yes",
        ];
        let person = Typist::default();
        let run = run_at(&scene.clock, &scene.host, &kit, args, person, true);
        assert_eq!(run.exit, Exit::Ok, "{}", run.text());
        if scene.has(KEY_FILE) {
            run.says("Vast is not connected, and its key is still on this machine");
        }
        scene.host.restart();
    }
}

/// Whoever writes the settings once Vast is out of them, and however often, the machine that
/// hostmux had blocks on stays known as long as the key is on record: another number waits, the
/// same one goes on, and no command says that nothing is there.
#[test]
fn whoever_writes_the_settings_the_old_machine_stays_known() {
    type Does = fn(&Scene);
    let adds_beta: Does = |scene| {
        scene.answer(Some("later"), None);
        scene.is(ADD_BETA, Exit::Ok);
        scene.host.restart();
    };
    let removes_beta: Does = |scene| {
        scene.is(REMOVE_BETA, Exit::Ok);
        scene.host.restart();
    };
    let sets_up: Does = |scene| {
        scene.answer(None, None);
        let text = scene.host.text("/answers").expect("the answers");
        let text = text.replace("marketplaces:\n", "marketplaces: {}\n");
        scene.host.put("/answers", &text);
        scene.is(SETUP, Exit::Ok);
        scene.host.restart();
    };
    let between: [(&str, &[Does]); 6] = [
        ("nobody", &[]),
        ("set priority", &[sets_priority]),
        ("remove beta", &[removes_beta]),
        ("remove and add beta", &[removes_beta, adds_beta]),
        ("setup without any", &[sets_up]),
        ("each", &[removes_beta, sets_priority, adds_beta, sets_up]),
    ];
    // How Vast went out of the settings: the host put the earlier ones back, or a `remove`
    // was stopped.
    let stopped = || half_removed(&|| typed(true, true));
    let ways: [(&str, &dyn Fn() -> Scene); 2] = [("put back", &put_back), ("stopped", &stopped)];
    let first = format!("hostmux may have left blocks on machine {MACHINE} on Vast");
    for (way, ready) in ways {
        for (who, does) in between {
            for has_key in [true, false] {
                let when = format!("{way}, {who}, {has_key}");
                let ready = || {
                    let scene = ready();
                    does.iter().for_each(|it| it(&scene));
                    if !has_key {
                        scene.change(|content| drop(content.items.remove(KEY_FILE)));
                    }
                    assert!(!scene.is_watched(), "{when}");
                    scene
                };
                let run = ready().run(UNINSTALL);
                assert_eq!(run.exit, Exit::Attention, "{when}: {}", run.text());
                run.says("whose label begins with hostmux-");
                for args in [ADD, SETUP] {
                    let scene = ready();
                    answer_number(&scene, OTHER_MACHINE);
                    scene.refuses(args, Exit::Attention, &first);
                    // The way on that it names.
                    match has_key {
                        true => {
                            scene.is(REMOVE, Exit::Ok);
                            assert!(scene.vast.own(MACHINE).is_empty(), "{when}");
                        }
                        false => {
                            let run = scene.typing(&["remove", "vast"], &["yes", "yes"], &[]);
                            assert_eq!(run.exit, Exit::Attention, "{when}: {}", run.text());
                            run.says("whose label begins with hostmux-");
                        }
                    }
                    scene.is(args, Exit::Ok);
                    assert_eq!(scene.settings()["watched"][0]["machine"], OTHER_MACHINE);

                    let scene = ready();
                    answer_number(&scene, MACHINE);
                    scene.is(args, Exit::Ok);
                    assert_eq!(scene.settings()["watched"][0]["machine"], MACHINE);
                    assert_eq!(record(&scene.host).removed, [], "{when}");
                }
            }
        }
    }
}

/// The same for a command that is cut off anywhere while it writes the settings.
#[test]
fn a_command_that_is_cut_off_does_not_forget_the_old_machine() {
    let clean = put_back();
    clean.is(REMOVE_BETA, Exit::Ok);
    for (at, call) in clean.host.calls().iter().enumerate() {
        for fault in FAULTS {
            let when = format!("{fault:?} at {at}, {call}");
            let scene = put_back();
            scene.host.set_fault(at, fault);
            scene.run(REMOVE_BETA);
            scene.host.restart();
            answer_number(&scene, OTHER_MACHINE);
            let run = scene.is(ADD, Exit::Attention);
            assert!(!scene.is_watched(), "{when}: {}", run.text());
            run.says(&format!("may have left blocks on machine {MACHINE}"));
            scene.is(REMOVE, Exit::Ok);
            assert!(scene.vast.own(MACHINE).is_empty(), "{when}");
            scene.is(ADD, Exit::Ok);
        }
    }
}

/// That the blocks had gone once says nothing of those that were made since: Vast was connected
/// again, and the run was cut off before it could forget the earlier `remove`.
#[test]
fn blocks_that_came_after_a_remove_are_not_forgotten() {
    let ready = || {
        let scene = typed(true, true);
        let set_mode = |mode: u32| {
            scene.change(|content| {
                let Some(Item::File(file)) = content.items.get_mut(KEY_FILE) else {
                    panic!("the key");
                };
                file.mode = mode;
            });
        };
        set_mode(0o640);
        scene.is(REMOVE, Exit::Attention);
        set_mode(0o600);
        scene.host.restart();
        answer_number(&scene, MACHINE);
        scene
    };
    let clean = ready();
    clean.is(ADD, Exit::Ok);
    let last = clean.host.calls().len() - 1;
    let scene = ready();
    let earlier = scene.host.text(SETTINGS).expect("settings");
    scene.host.set_fault(last, Fault::EndsBefore);
    scene.run(ADD);
    scene.host.restart();
    assert!(scene.is_watched() && record(&scene.host).removed[0].is_clear);
    scene.block();
    scene.change(|content| {
        let Some(Item::File(file)) = content.items.get_mut(SETTINGS) else {
            panic!("settings");
        };
        file.bytes = earlier.into_bytes();
    });
    scene.is(REMOVE_BETA, Exit::Ok);
    scene.host.restart();
    answer_number(&scene, OTHER_MACHINE);
    let says = format!("may have left blocks on machine {MACHINE}");
    scene.refuses(ADD, Exit::Attention, &says);
    scene.is(REMOVE, Exit::Ok);
    assert!(scene.vast.own(MACHINE).is_empty());
    scene.is(ADD, Exit::Ok);
}

/// Where hostmux cannot have a block, the number can be another one, whoever wrote the settings
/// in between.
#[test]
fn another_number_goes_on_where_no_block_can_be() {
    let removed = || {
        let scene = typed(true, true);
        scene.is(REMOVE, Exit::Ok);
        scene.host.restart();
        scene
    };
    // The key is there, and the settings never named Vast.
    let only_key = || {
        let ready = || {
            let scene = typed(true, false);
            answer_number(&scene, MACHINE);
            scene
        };
        let at = at_settings(&ready, ADD);
        let scene = ready();
        scene.host.set_fault(at - 1, Fault::EndsBefore);
        scene.run(ADD);
        scene.host.restart();
        assert!(scene.has(KEY_FILE) && !scene.is_watched());
        scene
    };
    // Vast was out of the settings already when `remove` ended the blocks.
    let put_back = || {
        let scene = put_back();
        scene.is(REMOVE, Exit::Ok);
        scene.host.restart();
        scene
    };
    let ways: [(&str, &dyn Fn() -> Scene); 3] = [
        ("removed", &removed),
        ("key", &only_key),
        ("put back", &put_back),
    ];
    for (way, ready) in ways {
        for is_written in [false, true] {
            for args in [ADD, SETUP] {
                let scene = ready();
                if is_written {
                    sets_priority(&scene);
                    scene.is(REMOVE_BETA, Exit::Ok);
                    scene.host.restart();
                }
                assert_eq!(record(&scene.host).removed, [], "{way} {is_written}");
                answer_number(&scene, OTHER_MACHINE);
                scene.is(args, Exit::Ok);
                assert_eq!(scene.settings()["watched"][0]["machine"], OTHER_MACHINE);
            }
        }
    }
}

/// A `remove` that could not tell which machine it was leaves a key that somebody changed. No
/// number goes on then before the key has gone, and the command that is named sees to that.
#[test]
fn a_machine_that_is_not_known_any_more_keeps_every_number_out() {
    for (args, number) in [(ADD, MACHINE), (ADD, OTHER_MACHINE), (SETUP, OTHER_MACHINE)] {
        let ready = || {
            let scene = typed(true, false);
            answer_number(&scene, MACHINE);
            scene
        };
        let at = at_settings(&ready, ADD);
        let scene = ready();
        scene.host.set_fault(at - 1, Fault::EndsBefore);
        scene.run(ADD);
        scene.host.restart();
        let set_mode = |mode: u32| {
            scene.change(|content| {
                let Some(Item::File(file)) = content.items.get_mut(KEY_FILE) else {
                    panic!("the key");
                };
                file.mode = mode;
            });
        };
        set_mode(0o640);
        let remove = || scene.typing(&["remove", "vast"], &["yes", "yes"], &[]);
        assert_eq!(remove().exit, Exit::Attention);
        assert!(scene.has(KEY_FILE));
        set_mode(0o600);
        scene.host.restart();
        answer_number(&scene, number);
        let says = "nothing says any more on which machine there hostmux may have left blocks";
        scene.refuses(args, Exit::Attention, says);
        let run = remove();
        assert_eq!(run.exit, Exit::Attention, "{}", run.text());
        run.says("whose label begins with hostmux-");
        assert!(!scene.has(KEY_FILE));
        scene.is(args, Exit::Ok);
    }
}

/// A person at the terminal who says yes to the removal and to its risk.
fn removes(scene: &Scene) -> Run {
    let run = scene.typing(&REMOVE[..2], &["yes", "yes"], &[]);
    scene.host.restart();
    run
}

/// Another text in the settings, as somebody with an editor puts it there.
fn write_settings(scene: &Scene, text: &str) {
    scene.change(|content| {
        let Some(Item::File(file)) = content.items.get_mut(SETTINGS) else {
            panic!("settings");
        };
        file.bytes = text.to_owned().into_bytes();
    });
}

fn set_key_mode(scene: &Scene, mode: u32) {
    scene.change(|content| {
        let Some(Item::File(file)) = content.items.get_mut(KEY_FILE) else {
            panic!("the key");
        };
        file.mode = mode;
    });
}

fn delete_key(scene: &Scene) {
    scene.change(|content| drop(content.items.remove(KEY_FILE)));
}

/// Beta is connected, and Vast is to come with this number.
fn before_vast(machine: u64) -> Scene {
    let scene = typed(true, false);
    answer_number(&scene, machine);
    scene
}

/// An `add` that was cut off once the coordinator watched Vast, before its last save.
fn unsaved() -> Scene {
    let at = at_settings(&|| before_vast(MACHINE), ADD);
    let scene = before_vast(MACHINE);
    // The new start and the save come after the settings.
    scene.host.set_fault(at + 2, Fault::EndsBefore);
    scene.run(ADD);
    scene.host.restart();
    let record = record(&scene.host);
    let (_, state) = record.last_text(SETTINGS).expect("settings");
    assert!(scene.is_watched() && state == State::Started);
    scene
}

/// Somebody installs an agent that asks after the plan was shown: the service is not even stopped
/// for it. If they do it while the service stops, that is started again.
#[test]
fn an_agent_that_comes_late_keeps_an_uninstall() {
    let says = "remove it with `beta-agent uninstall`";
    let scene = Scene::with(true, false);
    let (theirs, calls) = (scene.host.clone(), scene.host.calls().len());
    let person = Typist {
        is_there: true,
        lines: ["yes".to_owned()].into(),
        meanwhile: Some(Box::new(move || theirs.put(AGENT, "beta"))),
        ..Typist::default()
    };
    let late = scene.run_as(&["uninstall"], person);
    assert_eq!(late.exit, Exit::Attention, "{}", late.text());
    late.says(says);
    assert_eq!(scene.host.calls().len(), calls, "{}", late.text());

    let clean = Scene::with(true, false);
    let first = clean.host.calls().len();
    clean.is(UNINSTALL, Exit::Ok);
    let stop = |call: &String| call.starts_with("stop hostmux");
    let at = clean.host.calls().iter().skip(first).position(stop);
    let at = first + at.expect("it is stopped");
    let scene = Scene::with(true, false);
    let settings = scene.host.text(SETTINGS);
    scene.host.before_call(at, |content| {
        let file = FileAt {
            bytes: b"beta".to_vec(),
            mode: 0o755,
            uid: 0,
            gid: 0,
        };
        content.items.insert(AGENT.to_owned(), Item::File(file));
    });
    let late = scene.is(UNINSTALL, Exit::Attention);
    late.says(says);
    late.says("The service was started again");
    assert!(is_up(&scene.host));
    assert_eq!(scene.host.text(SETTINGS), settings);
    scene.change(|content| drop(content.items.remove(AGENT)));
    scene.is(UNINSTALL, Exit::Ok);
}

/// The same for the agent of a marketplace that this build cannot connect, which somebody lets in
/// after the plan was shown.
#[test]
fn a_marketplace_that_is_let_in_late_keeps_an_uninstall() {
    let scene = Scene::with(false, true);
    let mut settings = scene.settings();
    settings["cooperating"] = json!([{ "marketplace": "gamma", "uid": 1000 }]);
    let (theirs, calls) = (scene.host.clone(), scene.host.calls().len());
    let person = Typist {
        is_there: true,
        lines: ["yes".to_owned()].into(),
        meanwhile: Some(Box::new(move || {
            theirs.put(SETTINGS, &settings.to_string());
        })),
        ..Typist::default()
    };
    let late = scene.run_as(&["uninstall"], person);
    assert_eq!(late.exit, Exit::Attention, "{}", late.text());
    late.says("Stop the agent of");
    assert_eq!(scene.host.calls().len(), calls, "{}", late.text());
}

/// Changes the machine while an uninstall stops the service. Gives the run and the settings from
/// before.
fn while_it_stops(
    ready: impl Fn() -> Scene,
    change: impl FnOnce(&mut Content) + Send + 'static,
) -> (Scene, Run) {
    let clean = ready();
    let first = clean.host.calls().len();
    clean.is(UNINSTALL, Exit::Ok);
    let stop = |call: &String| call.starts_with("stop hostmux");
    let at = clean.host.calls().iter().skip(first).position(stop);
    let scene = ready();
    scene
        .host
        .before_call(first + at.expect("it is stopped"), change);
    let run = scene.run(UNINSTALL);
    (scene, run)
}

fn put_file(content: &mut Content, path: &str, text: &str) {
    let file = FileAt {
        bytes: text.as_bytes().to_vec(),
        mode: 0o755,
        uid: 0,
        gid: 0,
    };
    content.items.insert(path.to_owned(), Item::File(file));
}

/// A host can meet this one with every build: somebody lets a marketplace in by hand while the
/// service stops.
#[test]
fn a_marketplace_that_is_let_in_while_the_service_stops_keeps_an_uninstall() {
    let ready = || Scene::with(false, true);
    let mut settings = ready().settings();
    settings["cooperating"] = json!([{ "marketplace": "gamma", "uid": 1000 }]);
    let text = settings.to_string();
    let put = text.clone();
    let (scene, late) = while_it_stops(ready, move |content| {
        put_file(content, SETTINGS, &put);
    });
    assert_eq!(late.exit, Exit::Attention, "{}", late.text());
    late.says("Stop the agent of");
    late.says("The service was started again");
    late.says("Nothing else was undone");
    assert!(is_up(&scene.host));
    assert_eq!(scene.host.text(SETTINGS), Some(text));
}

/// The settings vanish while the service stops, and an agent comes. What setup wrote last still
/// says whose agent hostmux has to do with.
#[test]
fn an_agent_keeps_an_uninstall_though_the_settings_are_gone() {
    let (scene, late) = while_it_stops(
        || Scene::with(true, false),
        |content| {
            put_file(content, AGENT, "beta");
            content.items.remove(SETTINGS);
        },
    );
    assert_ne!(late.exit, Exit::Ok, "{}", late.text());
    late.says("remove it with `beta-agent uninstall`");
    assert!(scene.has(UNIT));
    scene.change(|content| drop(content.items.remove(AGENT)));
    scene.run(UNINSTALL);
    assert!(!scene.has(UNIT));
}

/// A coordinator that does not answer is waited for, and the owner is told before that.
#[test]
fn an_uninstall_says_that_it_looks_once_more() {
    let scene = Scene::with(false, true);
    let run = scene.is(UNINSTALL, Exit::Ok);
    let text = run.text();
    let says = text.find("does not answer, that takes up to 20 seconds");
    assert!(says < text.find("hostmux is uninstalled"), "{text}");
    assert!(says.is_some(), "{text}");
}

/// Its agent can have ended without a word. The coordinator keeps the hold then, and only the host
/// can end it.
#[test]
fn an_uninstall_names_the_way_out_of_a_renters_hold() {
    let scene = Scene::with(true, false);
    scene.hold("beta", "renter");
    let run = scene.is(UNINSTALL, Exit::Attention);
    run.says("beta has GPU-");
    run.says("which `hostmux release ");
}

const MAY_BE_THERE: &str = "hostmux may have left blocks on machine";
const NOT_KNOWN: &str = "nothing says any more on which machine there hostmux may have left blocks";
const TO_LOOK_FOR: &str = "whose label begins with hostmux-";
const NONE_SEEN: &str = "No block of hostmux's was seen";

/// The engine puts the settings back that were there before a step that failed. They can be
/// ones without Vast, which the host had put there, or those of the time before a run that was
/// cut off. The old machine stays known all the same.
#[test]
fn a_step_that_is_taken_back_does_not_forget_the_old_machine() {
    let cut = || {
        let scene = unsaved();
        scene.block();
        scene
    };
    let ways: [(&str, &dyn Fn() -> Scene); 2] = [("put back", &put_back), ("cut", &cut)];
    for (way, ready) in ways {
        for args in [ADD, SETUP] {
            let when = format!("{way}, {args:?}");
            let failed = || {
                let scene = ready();
                answer_number(&scene, MACHINE);
                scene.host.set_crashes_on(&MACHINE.to_string());
                scene.is(args, Exit::Failed);
                scene.host.set_crashes(false);
                scene.host.restart();
                assert!(!scene.is_watched() && scene.has(KEY_FILE), "{when}");
                scene
            };
            let run = failed().is(UNINSTALL, Exit::Attention);
            run.says("blocks that hostmux made are still there: your instances");
            let scene = failed();
            answer_number(&scene, OTHER_MACHINE);
            scene.refuses(args, Exit::Attention, MAY_BE_THERE);
            scene.is(REMOVE, Exit::Ok);
            assert!(scene.vast.own(MACHINE).is_empty(), "{when}");
            scene.is(args, Exit::Ok);
            // The same number goes on.
            let scene = failed();
            answer_number(&scene, MACHINE);
            scene.is(args, Exit::Ok);
            assert_eq!(record(&scene.host).removed, [], "{when}");
        }
    }
}

/// A host who gave a wrong number at the first `add` only gives the right one.
#[test]
fn a_wrong_number_that_was_taken_back_is_corrected() {
    for args in [ADD, SETUP] {
        let scene = before_vast(MACHINE);
        scene.host.set_crashes_on(&MACHINE.to_string());
        scene.is(args, Exit::Failed);
        scene.host.set_crashes(false);
        scene.host.restart();
        answer_number(&scene, OTHER_MACHINE);
        scene.is(args, Exit::Ok);
        assert_eq!(scene.settings()["watched"][0]["machine"], OTHER_MACHINE);
    }
}

/// `remove` could not tell what is on Vast, said so and took the key away. A key that an `add`
/// brings later says nothing of that, so an `add` that was stopped goes on, with any number.
#[test]
fn an_add_goes_on_after_a_remove_that_could_not_tell() {
    for number in [MACHINE, OTHER_MACHINE] {
        for args in [ADD, SETUP] {
            let ready = || {
                let scene = typed(true, true);
                scene.vast.fault(|faults| faults.status = Some(401));
                let run = removes(&scene);
                assert_eq!(run.exit, Exit::Attention, "{}", run.text());
                run.says(TO_LOOK_FOR);
                assert!(!scene.has(KEY_FILE));
                scene.vast.fault(|faults| faults.status = None);
                answer_number(&scene, number);
                scene
            };
            let scene = ready();
            scene
                .host
                .set_fault(at_settings(&ready, args) - 1, Fault::EndsBefore);
            scene.run(args);
            scene.host.restart();
            assert!(scene.has(KEY_FILE) && !scene.is_watched());
            scene.is(args, Exit::Ok);
            assert_eq!(scene.settings()["watched"][0]["machine"], number);
        }
    }
}

/// The same after an uninstall that was stopped anywhere, also once the settings or the key had
/// gone. It tells the host before it takes anything away.
#[test]
fn a_setup_goes_on_after_an_uninstall_that_was_stopped() {
    let left = || half_removed(&|| typed(true, true));
    let clean = left();
    clean.run(UNINSTALL);
    let gone = format!("remove {KEY_FILE}");
    let calls = clean.host.calls();
    let gone = calls.iter().position(|call| *call == gone);
    let gone = gone.expect("the key goes");
    for (at, call) in calls.iter().enumerate() {
        for number in [MACHINE, OTHER_MACHINE] {
            let when = format!("cut after {at}, {call}, {number}");
            let ready = || {
                let scene = left();
                scene.host.set_fault(at, Fault::EndsAfter);
                scene.run(UNINSTALL).says(TO_LOOK_FOR);
                scene.host.restart();
                answer_number(&scene, number);
                scene
            };
            let clean = ready();
            goes_on(&clean, SETUP, &when);
            assert_eq!(clean.settings()["watched"][0]["machine"], number, "{when}");

            // And if that is cut off too, between the key and the settings, once the record says
            // that the first key has gone.
            if at != gone + 1 {
                continue;
            }
            let scene = ready();
            let at = at_settings(&ready, SETUP);
            scene.host.set_fault(at - 1, Fault::EndsBefore);
            scene.run(SETUP);
            scene.host.restart();
            scene.is(SETUP, Exit::Ok);
        }
    }
}

/// What an `add` had only begun to write counts too: the coordinator can have read it. Neither
/// a key's file that has gone nor another number in the settings makes that "nothing there".
#[test]
fn settings_that_were_only_begun_are_looked_at_too() {
    let before = before_vast(MACHINE).host.text(SETTINGS).expect("settings");
    let other = before_vast(OTHER_MACHINE);
    other.is(ADD, Exit::Ok);
    let other = other.host.text(SETTINGS).expect("settings");
    for (text, has_key) in [
        (&before, true),
        (&before, false),
        (&other, true),
        (&other, false),
    ] {
        let scene = unsaved();
        scene.block();
        write_settings(&scene, text);
        if !has_key {
            delete_key(&scene);
        }
        let run = scene.is(UNINSTALL, Exit::Attention);
        run.says(&format!("{TO_LOOK_FOR}{MACHINE}"));
        assert!(!run.text().contains(NONE_SEEN), "{}", run.text());
    }
}

/// The host puts settings back that name Vast after a `remove`, and an `add` that writes the key
/// again is cut off anywhere. The coordinator can block a GPU from then on, whatever that `add`
/// came to. Then the host takes Vast out again.
#[test]
fn settings_that_the_host_put_back_keep_the_machine_known() {
    let ready = || {
        let scene = put_back();
        let without = scene.host.text(SETTINGS).expect("settings");
        answer_number(&scene, MACHINE);
        scene.is(ADD, Exit::Ok);
        scene.host.restart();
        let with = scene.host.text(SETTINGS).expect("settings");
        scene.is(REMOVE, Exit::Ok);
        scene.host.restart();
        write_settings(&scene, &with);
        (scene, without)
    };
    let (clean, _) = ready();
    clean.is(ADD, Exit::Ok);
    for (at, call) in clean.host.calls().iter().enumerate() {
        for fault in FAULTS {
            let when = format!("{fault:?} at {at}, {call}");
            let (scene, without) = ready();
            scene.host.set_fault(at, fault);
            scene.run(ADD);
            scene.host.restart();
            if !scene.has(KEY_FILE) {
                continue;
            }
            scene.block();
            write_settings(&scene, &without);
            answer_number(&scene, OTHER_MACHINE);
            scene.is(ADD, Exit::Attention).says(MAY_BE_THERE);
            let said = goes_on(&scene, ADD, &when);
            let is_told = said.iter().any(|text| text.contains(TO_LOOK_FOR));
            assert!(
                scene.vast.own(MACHINE).is_empty() || is_told,
                "{when}: {said:#?}"
            );
        }
    }
}

/// Settings that were put back by hand are on the disk, and the coordinator still goes by those
/// that setup wrote. It reads them before anything is taken for ended.
#[test]
fn a_remove_has_the_coordinator_read_what_the_host_put_there() {
    let scene = put_back();
    let in_use = scene.host.settings_in_use().expect("settings");
    assert_eq!(watches(&in_use), Some(MACHINE));
    scene.is(REMOVE, Exit::Ok);
    assert_eq!(scene.host.settings_in_use(), scene.host.text(SETTINGS));
    assert!(is_up(&scene.host) && scene.vast.own(MACHINE).is_empty());
}

/// Settings that name an earlier machine, put back over those that name another, are no reason to
/// go on with the earlier one: blocks can be on the other. That holds as well once settings
/// without Vast were written in between, and the other one is known by the note alone.
#[test]
fn an_earlier_number_that_the_host_put_back_waits_too() {
    for is_noted in [false, true] {
        let ready = || {
            let scene = typed(true, true);
            let earlier = scene.host.text(SETTINGS).expect("settings");
            scene.is(REMOVE, Exit::Ok);
            scene.host.restart();
            let without = scene.host.text(SETTINGS).expect("settings");
            answer_number(&scene, OTHER_MACHINE);
            scene.is(ADD, Exit::Ok);
            scene.host.restart();
            let label = format!("hostmux-{OTHER_MACHINE}");
            scene.vast.rent_to_host(OTHER_MACHINE, &[0], Some(&label));
            if is_noted {
                write_settings(&scene, &without);
                sets_priority(&scene);
                assert_eq!(record(&scene.host).removed.len(), 1);
            }
            write_settings(&scene, &earlier);
            answer_number(&scene, MACHINE);
            scene
        };
        // No command takes their text over, whatever it is about.
        for args in [ADD, SETUP, ADD_BETA] {
            let says = "with another number than setup did";
            ready().refuses(args, Exit::Attention, says);
        }
        let scene = ready();
        let run = scene.is(UNINSTALL, Exit::Attention);
        run.says(&format!("{TO_LOOK_FOR}{OTHER_MACHINE}"));
        assert!(!run.text().contains(NONE_SEEN), "{}", run.text());
        let said = goes_on(&ready(), ADD, &format!("{is_noted}"));
        assert!(said.iter().any(|text| text.contains(TO_LOOK_FOR)));
    }
}

/// What `remove` cannot tell is said before the key goes. Wherever it is cut off or fails after
/// that, either the host was told or the next `add` with another number still waits.
#[test]
fn what_cannot_be_told_is_said_before_the_key_goes() {
    let ready = || {
        let scene = put_back();
        delete_key(&scene);
        scene
    };
    let clean = ready();
    clean.is(REMOVE, Exit::Attention).says(TO_LOOK_FOR);
    for (at, call) in clean.host.calls().iter().enumerate() {
        for fault in FAULTS {
            let scene = ready();
            scene.host.set_fault(at, fault);
            let run = scene.run(REMOVE);
            scene.host.restart();
            answer_number(&scene, OTHER_MACHINE);
            let next = scene.run(ADD);
            let is_told = run.text().contains(TO_LOOK_FOR);
            assert!(
                next.text().contains(MAY_BE_THERE) || next.exit == Exit::Ok && is_told,
                "{fault:?} at {at}, {call}: {} {}",
                run.text(),
                next.text()
            );
        }
    }
}

/// `remove` names what the host has to do once it leaves the key and could not look: delete the
/// file and run it again. Without that second run no other number is taken, and with it any is.
#[test]
fn a_key_that_stays_unseen_needs_a_second_remove_which_is_named() {
    let scene = typed(true, true);
    set_key_mode(&scene, 0o640);
    scene.vast.fault(|faults| faults.status = Some(401));
    let run = removes(&scene);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("Delete that file yourself");
    run.says("Once you have deleted that file, run `hostmux remove vast` once more");
    scene.vast.fault(|faults| faults.status = None);
    delete_key(&scene);
    answer_number(&scene, OTHER_MACHINE);
    scene.refuses(ADD, Exit::Attention, MAY_BE_THERE);
    for args in [REPAIR, &["status"]] {
        let run = scene.run(args);
        assert_ne!(run.exit, Exit::Ok);
        run.says("The key that ends them is not on this machine any more");
        assert!(!run.text().contains("its key is still"), "{}", run.text());
    }
    scene.is(REMOVE, Exit::Attention).says(TO_LOOK_FOR);
    scene.is(REPAIR, Exit::Ok);
    scene.is(ADD, Exit::Ok);

    // Where every block was seen to have gone, no second run is asked for.
    let scene = typed(true, true);
    set_key_mode(&scene, 0o640);
    let run = scene.is(REMOVE, Exit::Attention);
    assert!(!run.text().contains("once more"), "{}", run.text());
}

/// Which machine it was is not known, and Vast's software names one now. That can be another.
#[test]
fn a_number_that_comes_later_is_not_taken_for_the_old_one() {
    let scene = stopped_after_the_key();
    set_key_mode(&scene, 0o640);
    assert_eq!(removes(&scene).exit, Exit::Attention);
    set_key_mode(&scene, 0o600);
    scene.host.put(NUMBER_FILE, &format!("{OTHER_MACHINE}\n"));
    let run = scene.is(UNINSTALL, Exit::Attention);
    run.says("nothing says any more which machine there the coordinator was told to watch");
    assert!(!run.text().contains(NONE_SEEN), "{}", run.text());
}

/// An `add` that was stopped before the settings named Vast.
fn stopped_after_the_key() -> Scene {
    let at = at_settings(&|| before_vast(MACHINE), ADD);
    let scene = before_vast(MACHINE);
    scene.host.set_fault(at - 1, Fault::EndsBefore);
    scene.run(ADD);
    scene.host.restart();
    assert!(scene.has(KEY_FILE) && !scene.is_watched());
    scene
}

/// Vast's key, by the record and on the disk.
#[derive(Clone, Copy, Debug, PartialEq)]
enum KeyIs {
    OffRecord,
    There,
    Changed,
    Gone,
}

/// What the row of the settings that setup wrote last says.
#[derive(Clone, Copy, Debug, PartialEq)]
enum LastRow {
    Without,
    Started,
    Done,
}

/// What the record has of Vast in `removed`.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Noted {
    Absent,
    Entry,
    NoEntry,
    ClearEntry,
    ClearNoEntry,
}

/// Where a block can be, by what is on record.
#[derive(Clone, Copy, Debug, PartialEq)]
enum CanBe {
    Nowhere,
    Known,
    Unknown,
}

/// A machine whose settings do not name Vast, with this in its record. A block is on the old
/// machine there wherever one can be.
fn left_so(key: KeyIs, last: LastRow, noted: Noted, can_be: CanBe, without: &str) -> Scene {
    let scene = typed(true, true);
    let entry = scene.settings()["watched"][0].clone();
    if can_be != CanBe::Nowhere {
        scene.block();
    }
    write_settings(&scene, without);
    let mut record: Value =
        serde_json::from_str(&scene.host.text(FILE).expect("a record")).expect("JSON");
    let rows = record["changes"].as_array_mut().expect("rows");
    if key == KeyIs::OffRecord {
        rows.retain(|row| row["change"]["path"] != KEY_FILE);
    }
    let mut rows = rows.iter_mut();
    let row = rows.find(|row| row["change"]["path"] == SETTINGS);
    let row = row.expect("settings");
    row["change"]["before"] = json!(without);
    match last {
        LastRow::Without => row["change"]["text"] = json!(without),
        LastRow::Started => row["state"] = json!("started"),
        LastRow::Done => {}
    }
    let note = |entry: Value, is_clear: bool| {
        json!([{
            "marketplace": "vast", "entry": entry, "is_listed": null, "has_someone": false,
            "is_clear": is_clear, "at": "2026-12-28T00:00:00Z",
        }])
    };
    record["removed"] = match noted {
        Noted::Absent => json!([]),
        Noted::Entry => note(entry, false),
        Noted::NoEntry => note(Value::Null, false),
        Noted::ClearEntry => note(entry, true),
        Noted::ClearNoEntry => note(Value::Null, true),
    };
    scene.change(|content| {
        let Some(Item::File(file)) = content.items.get_mut(FILE) else {
            panic!("a record");
        };
        file.bytes = record.to_string().into_bytes();
    });
    match key {
        KeyIs::There => {}
        KeyIs::Changed => set_key_mode(&scene, 0o640),
        KeyIs::Gone | KeyIs::OffRecord => delete_key(&scene),
    }
    scene.host.restart();
    scene
}

/// Runs `uninstall`. It stops the coordinator by itself, whoever started it.
#[track_caller]
fn uninstalls_as_told(scene: &Scene) -> Run {
    let run = scene.run(UNINSTALL);
    scene.host.restart();
    assert!(!runs(&scene.host), "{}", run.text());
    if run
        .text()
        .contains(&format!("{KEY_FILE}: it is not as setup wrote it"))
    {
        run.says("Delete that file yourself");
        delete_key(scene);
    }
    run
}

/// Whether the coordinator runs, asked of the machine and not by a look.
fn runs(host: &SimulatedHost) -> bool {
    let content = host.content();
    let service = content.services.get("hostmux");
    service.is_some_and(|service| service.is_active)
}

/// Runs `remove` and does what it names first, without a terminal as far as that goes. Gives the
/// answers, and whether `setup` is what comes next.
#[track_caller]
fn removes_as_told(scene: &Scene) -> (Vec<String>, bool) {
    let once = |args: &[&str]| {
        let run = scene.run(args);
        scene.host.restart();
        run
    };
    let mut run = once(REMOVE);
    // An uninstall that was stopped has the coordinator stopped, and more after that.
    if run.text().contains("the coordinator does not run") {
        run.says("`hostmux repair` says what to do");
        once(REPAIR).says("`systemctl start hostmux` starts it");
        scene.change(|content| {
            let service = content.services.get_mut("hostmux").expect("a service");
            service.is_active = true;
        });
        run = once(REMOVE);
    }
    if run
        .text()
        .contains("`systemctl enable hostmux` changes that")
    {
        scene.host.enable("hostmux", true).expect("enabled");
        run = once(REMOVE);
    }
    if run.text().contains("Run `hostmux uninstall` to its end") {
        return (vec![uninstalls_as_told(scene).text()], true);
    }
    if run.text().contains("Move it away if nothing needs it") {
        // Settings that the host had put there and that setup never wrote.
        scene.change(|content| drop(content.items.remove(SETTINGS)));
        return (vec![run.text()], true);
    }
    if run.exit == Exit::Failed {
        run.says("only somebody at a terminal can take that risk");
        run = removes(scene);
    }
    let mut said = vec![run.text()];
    if run.text().contains("Delete that file yourself") {
        delete_key(scene);
    }
    if run.text().contains("run `hostmux remove vast` once more") {
        said.push(once(REMOVE).text());
    }
    (said, false)
}

/// Does what the messages name until `args` goes through. Gives the answer to each run.
#[track_caller]
fn goes_on(scene: &Scene, args: &[&str], when: &str) -> Vec<String> {
    let mut said = Vec::new();
    let mut args = args;
    for _ in 0..8 {
        let run = scene.run(args);
        scene.host.restart();
        let text = run.text();
        said.push(text.clone());
        if run.exit == Exit::Ok {
            return said;
        }
        assert_eq!(run.exit, Exit::Attention, "{when}: {text}");
        if text.contains("Run `hostmux remove vast` first") {
            let (answers, is_for_setup) = removes_as_told(scene);
            said.extend(answers);
            if is_for_setup {
                args = SETUP;
            }
        } else if text.contains(&format!("{KEY_FILE} is not as setup wrote it")) {
            assert!(
                text.contains("Remove it and run setup again"),
                "{when}: {text}"
            );
            delete_key(scene);
        } else if text.contains("Run `hostmux uninstall` first") {
            let run = uninstalls_as_told(scene);
            if run.text().contains(&format!(
                "{SETTINGS}: it was changed since. By hand: remove the file"
            )) {
                scene.change(|content| drop(content.items.remove(SETTINGS)));
            }
            said.push(run.text());
            args = SETUP;
        } else if text.contains("Move it away if nothing needs it") {
            scene.change(|content| drop(content.items.remove(SETTINGS)));
            args = SETUP;
        } else if text.contains("`systemctl enable hostmux` changes that") {
            // An uninstall was cut off, and the host started the service again.
            scene.host.enable("hostmux", true).expect("it is enabled");
            scene.host.restart();
        } else if text.contains("or `hostmux setup` to set the machine up again") {
            args = SETUP;
        } else {
            panic!("{when}: no way on is named: {text}");
        }
    }
    panic!("{when}: {said:#?}");
}

/// Every state in which Vast can be out of the settings, each command after it, and each writer
/// of the settings in between. Two rules hold for all of them: nobody says that no block is
/// there where one can be, and what the messages name leads on.
#[test]
fn what_is_on_record_decides_who_may_come_and_what_is_said() {
    let notes = [
        Noted::Absent,
        Noted::Entry,
        Noted::NoEntry,
        Noted::ClearEntry,
        Noted::ClearNoEntry,
    ];
    type Does = fn(&Scene);
    let between: [(&str, Does); 3] = [
        ("nobody", |_| {}),
        ("set priority", sets_priority),
        ("remove beta", |scene| {
            scene.is(REMOVE_BETA, Exit::Ok);
            scene.host.restart();
        }),
    ];
    let without = typed(true, false).host.text(SETTINGS).expect("settings");
    let mut states = Vec::new();
    for key in [KeyIs::OffRecord, KeyIs::There, KeyIs::Changed, KeyIs::Gone] {
        for last in [LastRow::Without, LastRow::Started, LastRow::Done] {
            for noted in notes {
                let can_be = match (key, last, noted) {
                    // The settings lose Vast before its key goes, and its entry goes with it.
                    (KeyIs::OffRecord, LastRow::Started | LastRow::Done, _)
                    | (KeyIs::OffRecord, _, Noted::Entry | Noted::NoEntry | Noted::ClearEntry) => {
                        continue;
                    }
                    (_, LastRow::Started | LastRow::Done, _) | (_, _, Noted::Entry) => CanBe::Known,
                    (_, _, Noted::NoEntry) => CanBe::Unknown,
                    (_, _, Noted::Absent | Noted::ClearEntry | Noted::ClearNoEntry) => {
                        CanBe::Nowhere
                    }
                };
                states.push((key, last, noted, can_be));
            }
        }
    }
    for (key, last, noted, can_be) in states {
        for (who, does) in between {
            let when = format!("{key:?} {last:?} {noted:?} {can_be:?}, {who}");
            let ready = || {
                let scene = left_so(key, last, noted, can_be, &without);
                does(&scene);
                scene
            };
            let is_there = matches!(key, KeyIs::There | KeyIs::Changed);

            let run = ready().run(UNINSTALL);
            // A key alone says that something can be there, and a clear note that nothing is.
            let is_told =
                can_be != CanBe::Nowhere || is_there && !matches!(noted, Noted::ClearEntry);
            let is_named = run.exit == Exit::Attention && run.text().contains(TO_LOOK_FOR);
            assert_eq!(is_named, is_told, "{when}: {}", run.text());
            assert!(
                !is_told || !run.text().contains(NONE_SEEN),
                "{when}: {}",
                run.text()
            );

            // After another writer, one command of each kind says whether anything was lost.
            let is_first = who == "nobody";
            let looks: &[&[&str]] = if is_first {
                &[REPAIR, &["status"]]
            } else {
                &[REPAIR]
            };
            let adds: &[&[&str]] = if is_first { &[ADD, SETUP] } else { &[ADD] };
            for args in looks {
                let run = ready().run(args);
                let is_said = can_be != CanBe::Nowhere || is_there;
                let names = run.text().contains("`hostmux remove vast`");
                assert_eq!(names, is_said, "{when}: {}", run.text());
                let says_there = run.text().contains("its key is still on this machine");
                assert_eq!(says_there, is_there, "{when}: {}", run.text());
                assert!(run.exit != Exit::Ok || !is_said, "{when}: {}", run.text());
            }

            for args in adds {
                for number in [MACHINE, OTHER_MACHINE] {
                    let when = format!("{when}, {args:?} {number}");
                    let scene = ready();
                    answer_number(&scene, number);
                    let waits = match can_be {
                        CanBe::Nowhere => None,
                        CanBe::Known if number == MACHINE => None,
                        CanBe::Known => Some(MAY_BE_THERE),
                        CanBe::Unknown => Some(NOT_KNOWN),
                    };
                    if let Some(says) = waits {
                        scene.refuses(args, Exit::Attention, says);
                    }
                    let said = goes_on(&scene, args, &when);
                    let is_direct = waits.is_none() && key != KeyIs::Changed;
                    assert_eq!(said.len() == 1, is_direct, "{when}: {said:#?}");
                    assert_eq!(scene.settings()["watched"][0]["machine"], number, "{when}");
                    let is_left = !scene.vast.own(MACHINE).is_empty();
                    let is_told = said.iter().any(|text| text.contains(TO_LOOK_FOR));
                    assert!(
                        !is_left || number == MACHINE || is_told,
                        "{when}: {said:#?}"
                    );
                }
            }
        }
    }
}

/// Small numbers that look random, the same ones for a seed.
struct Dice(u64);

impl Dice {
    fn throw(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % sides
    }

    fn one_of<T: Copy>(&mut self, all: &[T]) -> T {
        all[self.throw(all.len())]
    }
}

/// How many random orders are played, `ORDERS` of them if that is set, or the one of `SEED`.
fn seeds() -> std::ops::Range<u64> {
    let number = |name: &str| {
        std::env::var(name)
            .ok()
            .and_then(|it| it.parse::<u64>().ok())
    };
    match (number("SEED"), number("ORDERS")) {
        (Some(seed), _) => seed..seed + 1,
        (None, orders) => 1..1 + orders.unwrap_or(100),
    }
}

/// Setup's commands in any order, with settings that are put back by hand, a key's file that is
/// changed or deleted, runs that are cut off or fail, and reads without an answer. No command
/// says that no block is there while one is that the host was not told of, no other number goes
/// on beside one, and at the end what the messages name leads to a machine that takes another.
#[test]
fn no_order_of_commands_forgets_a_block() {
    let machines = [MACHINE, OTHER_MACHINE];
    for seed in seeds() {
        let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let scene = typed(true, dice.throw(2) == 0);
        let asked = answers(&scene, Says::Which);
        let mut old = vec![scene.host.text(SETTINGS).expect("settings")];
        let mut told: Vec<u64> = Vec::new();
        // What the host put there by hand, until a command takes it over.
        let mut by_hand: Vec<String> = Vec::new();
        let mut log = Vec::new();
        for _ in 0..8 + dice.throw(9) {
            let mut args = REMOVE;
            let mut lines: &[&str] = &[];
            // With a block there, it is what the host does by hand that matters most.
            let sides = if blocks(&scene).is_empty() { 15 } else { 22 };
            // An uninstall that was cut off left it stopped, and the host starts it.
            if dice.throw(8) == 0 && !is_up(&scene.host) {
                log.push("the service is started".to_owned());
                let _ = scene.host.run("hostmux", true);
                scene.host.restart();
            }
            match dice.throw(sides) {
                kind @ (0..=3 | 19..=21) => {
                    answer_number(&scene, dice.one_of(&machines));
                    args = if kind == 3 { SETUP } else { ADD };
                }
                4 => {
                    scene.answer(Some("later"), None);
                    args = SETUP;
                }
                5 => {}
                6 => (args, lines) = (&REMOVE[..2], &["yes", "yes"]),
                7 | 8 | 15..=18 => {
                    let text = old[dice.throw(old.len())].clone();
                    if scene.has(SETTINGS) {
                        log.push(format!("put back {}", watches(&text).unwrap_or(0)));
                        write_settings(&scene, &text);
                        by_hand.push(text);
                    }
                    continue;
                }
                9 => args = &["set", "priority", "never_displace", "--yes"],
                10 => {
                    if dice.throw(2) == 0 {
                        log.push("the key's file goes".to_owned());
                        delete_key(&scene);
                    } else if scene.has(KEY_FILE) {
                        let mode = dice.one_of(&[0o640, 0o600]);
                        log.push(format!("the key's file has {mode:o}"));
                        set_key_mode(&scene, mode);
                    }
                    continue;
                }
                11 => {
                    let status = dice.one_of(&[None, None, Some(500), Some(401)]);
                    log.push(format!("Vast answers with {status:?}"));
                    scene.vast.fault(|faults| faults.status = status);
                    continue;
                }
                12 => {
                    scene.answer(Some("later"), None);
                    args = dice.one_of(&[ADD_BETA, REMOVE_BETA]);
                }
                13 => args = REPAIR,
                _ if dice.throw(2) == 0 => args = UNINSTALL,
                _ => {}
            }
            let mut how = String::new();
            asked.anew(usize::MAX);
            match dice.throw(10) {
                0 => {
                    let at = dice.throw(120);
                    scene.host.set_silent_read(at);
                    how = format!(", read {at} without an answer");
                }
                1 | 2 => {
                    let (at, fault) = (dice.throw(10), dice.one_of(&FAULTS));
                    scene.host.set_fault(at, fault);
                    how = format!(", {fault:?} at {at}");
                }
                3 => {
                    // The coordinator does not stay up with Vast.
                    scene.host.set_crashes_on("\"vast\"");
                    how = ", a coordinator that ends".to_owned();
                }
                4 => {
                    let at = dice.throw(3);
                    asked.anew(at);
                    how = format!(", question {at} to the coordinator without an answer");
                }
                _ => {}
            }
            let had_unit = scene.has(UNIT);
            let run = scene.typing(args, lines, &[]);
            let is_cut = scene.host.has_ended();
            scene.host.set_crashes(false);
            scene.host.restart();
            log.push(format!("{args:?}{how}: {:?}", run.exit));
            let when = format!("seed {seed}: {log:#?}\n{}", run.text());
            if run.text().contains(TO_LOOK_FOR) {
                told.extend(blocks(&scene));
            }
            let open = |machine: u64| {
                let own = scene.vast.own(machine);
                own.iter().any(|(id, ..)| !told.contains(id))
            };
            let is_open = machines.iter().any(|machine| open(*machine));
            assert!(!is_open || !run.text().contains(NONE_SEEN), "{when}");
            let is_gone = run.exit == Exit::Ok && args == UNINSTALL;
            assert!(!is_open || !is_gone, "{when}");
            if let Some(text) = scene.host.text(SETTINGS) {
                if let (Exit::Ok, Some(now), true) =
                    (run.exit, watches(&text), args == ADD || args == SETUP)
                {
                    let other = machines.iter().find(|it| **it != now);
                    assert!(!open(*other.expect("two")), "{when}");
                }
                if !old.contains(&text) {
                    old.push(text);
                }
            }
            let last = record(&scene.host);
            let last = last.last_text(SETTINGS).map(|(text, _)| text.to_owned());
            by_hand.retain(|text| Some(text) != last.as_ref());
            // The host put settings there and the coordinator started with them, before a command
            // took them over.
            let is_unknown = scene
                .host
                .settings_in_use()
                .is_some_and(|text| by_hand.contains(&text));
            // Nobody says that all holds while the coordinator that runs goes by other settings. If a
            // question to it went without an answer, `remove` can say that there is nothing to
            // remove.
            let has_read = scene.host.settings_in_use() == scene.host.text(SETTINGS);
            let says_so = args != UNINSTALL;
            let is_well = run.exit == Exit::Ok && says_so && runs(&scene.host);
            let is_unasked = how.ends_with("without an answer") && args[0] == "remove";
            assert!(has_read || !is_well || is_unasked, "{when}");
            // Its unit does not go from under it. Somebody can start it in the moment between the
            // end of the file and systemd's look at it, and then the next uninstall stops it.
            let is_left = runs(&scene.host) && !scene.has(UNIT);
            let is_between = !had_unit && (is_cut || args != UNINSTALL || run.exit == Exit::Failed);
            assert!(!is_left || is_between, "{when}");
            // The coordinator blocks a GPU by what it read, as long as it has the key.
            let in_use = scene.host.settings_in_use();
            let machine = in_use.and_then(|text| watches(&text));
            if let Some(machine) = machine.filter(|_| !is_cut || dice.throw(2) == 0) {
                let can = is_up(&scene.host) && scene.has(KEY_FILE);
                if can && scene.vast.own(machine).is_empty() && dice.throw(2) == 0 {
                    let label = format!("hostmux-{machine}");
                    scene.vast.rent_to_host(machine, &[0], Some(&label));
                    log.push(format!("a block on {machine}"));
                    // Settings with another number than the one on record are refused by every
                    // command, so what a coordinator does by them is known to nobody. The same if
                    // nothing names any, and only the host put these there.
                    let is_known_to_nobody = match record(&scene.host).left_on("vast") {
                        Left::At(entry) => entry["machine"] != machine,
                        Left::Nowhere => is_unknown,
                        Left::Unknown => false,
                    };
                    if is_known_to_nobody {
                        let own = scene.vast.own(machine);
                        told.extend(own.iter().map(|(id, ..)| *id));
                    }
                }
            }
        }
        asked.anew(usize::MAX);
        // At the end somebody follows what is said until the other number is taken.
        scene.vast.fault(|faults| faults.status = None);
        if scene.has(SETTINGS) && is_up(&scene.host) {
            answer_number(&scene, OTHER_MACHINE);
            let when = format!("seed {seed}: {log:#?}");
            let said = goes_on(&scene, ADD, &when);
            if said.iter().any(|text| text.contains(TO_LOOK_FOR)) {
                told.extend(blocks(&scene));
            }
            let own = scene.vast.own(MACHINE);
            let is_open = own.iter().any(|(id, ..)| !told.contains(id));
            assert!(!is_open, "{when} {said:#?}");
        }
    }
}

/// The machine on Vast that these settings have the coordinator watch.
fn watches(settings: &str) -> Option<u64> {
    let settings: Value = serde_json::from_str(settings).expect("JSON");
    settings["watched"][0]["machine"].as_u64()
}

/// hostmux's blocks on both machines.
fn blocks(scene: &Scene) -> Vec<u64> {
    let own = [MACHINE, OTHER_MACHINE].map(|machine| scene.vast.own(machine));
    own.iter().flatten().map(|(id, ..)| *id).collect()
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
            settings_digest: None,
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

/// What the settings on the disk are, beside those that setup wrote last.
#[derive(Clone, Copy, Debug, PartialEq)]
enum OnDisk {
    Last,
    /// The same, put back after the coordinator had started with an earlier one without Vast.
    LastPutBack,
    /// An earlier text of setup's, without Vast. The last one names it.
    EarlierWithout,
    /// An earlier one that names Vast. The last one does not.
    EarlierWith,
    /// An earlier one, with another number for this machine than the last.
    EarlierNumber,
    /// The same marketplaces, and a word that setup never writes.
    Foreign,
    /// Such a text with another number.
    ForeignNumber,
    Damaged,
    Gone,
    /// The last ones, of an `add` that was cut off before the coordinator read them.
    BegunNew,
    /// Those of before an `add` that was cut off before it had written its own.
    BegunOld,
}

/// When the coordinator started last.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Started {
    Before,
    After,
    /// It does not run.
    Never,
}

/// A machine whose settings are so. The block is on the machine that the coordinator watched
/// before they changed.
fn disk_is(disk: OnDisk, started: Started) -> Scene {
    let (with, other, without) = (
        typed(true, true),
        before_vast(OTHER_MACHINE),
        typed(true, false).host.text(SETTINGS).expect("settings"),
    );
    other.is(ADD, Exit::Ok);
    let with = with.host.text(SETTINGS).expect("settings");
    let other = other.host.text(SETTINGS).expect("settings");
    let change = |scene: &Scene, text: &str| {
        scene.host.restart();
        write_settings(scene, text);
    };
    let added = || {
        let scene = before_vast(MACHINE);
        scene.is(ADD, Exit::Ok);
        scene.block();
        scene
    };
    let foreign = |text: &str| text.replace("\"format\": 1", "\"format\":  1");
    let scene = match disk {
        OnDisk::Last => added(),
        OnDisk::LastPutBack => {
            let scene = added();
            change(&scene, &without);
            scene.host.run("hostmux", false).expect("it stops");
            starts_by_hand(&scene);
            change(&scene, &with);
            scene
        }
        OnDisk::EarlierWithout => {
            let scene = added();
            change(&scene, &without);
            scene
        }
        OnDisk::EarlierWith => {
            let scene = added();
            change(&scene, &without);
            scene.is(TO_DEFAULT, Exit::Ok);
            change(&scene, &with);
            scene
        }
        OnDisk::EarlierNumber => {
            let scene = added();
            change(&scene, &other);
            scene
        }
        OnDisk::Foreign => {
            let scene = added();
            change(&scene, &foreign(&with));
            scene
        }
        OnDisk::ForeignNumber => {
            let scene = added();
            change(&scene, &foreign(&other));
            scene
        }
        OnDisk::Damaged => {
            let scene = added();
            change(&scene, "{");
            scene
        }
        OnDisk::Gone => {
            let scene = added();
            scene.change(|content| drop(content.items.remove(SETTINGS)));
            scene
        }
        OnDisk::BegunNew | OnDisk::BegunOld => {
            let at = at_settings(&|| before_vast(MACHINE), ADD);
            let scene = before_vast(MACHINE);
            let fault = match disk {
                OnDisk::BegunNew => Fault::EndsAfter,
                _ => Fault::EndsBefore,
            };
            scene.host.set_fault(at, fault);
            scene.run(ADD);
            scene
        }
    };
    scene.host.restart();
    if started != Started::Before {
        scene.host.run("hostmux", false).expect("it stops");
        scene.host.restart();
    }
    if started == Started::After {
        starts_by_hand(&scene);
        // By what it has read now.
        let in_use = scene.host.settings_in_use();
        if in_use.is_some_and(|text| watches(&text) == Some(MACHINE)) && blocks(&scene).is_empty() {
            scene.block();
        }
    }
    answer_number(&scene, MACHINE);
    scene
}

fn starts_by_hand(scene: &Scene) {
    scene.host.run("hostmux", true).expect("it starts");
    scene.host.restart();
}

/// What a coordinator that runs says when it is asked which settings it read.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Says {
    /// Which ones.
    Which,
    /// Nothing of that, as an older one.
    Older,
    /// Nothing in time. One that is just starting has its socket and does not serve yet.
    Late,
    /// An error.
    Error,
}

/// The coordinator answers so, and has nothing else to say.
fn answers(scene: &Scene, says: Says) -> Arc<Asked> {
    let looked_at = scene.clock.now();
    let host = scene.host.clone();
    let asked = Arc::new(Asked {
        count: AtomicUsize::new(0),
        silent: AtomicUsize::new(usize::MAX),
    });
    let count = asked.clone();
    scene.host.set_coordinator(Some(Arc::new(move |_, path, _| {
        let number = count.count.fetch_add(1, Ordering::Relaxed);
        if !runs(&host) {
            return Err(Silence::NotAsked("nobody is at its socket".to_owned()));
        }
        if says == Says::Late || number == count.silent.load(Ordering::Relaxed) {
            return Err(Silence::Unclear(
                "the coordinator did not answer".to_owned(),
            ));
        }
        if says == Says::Error {
            return Ok((500, json!({})));
        }
        let read = host.settings_in_use().expect("settings");
        let status = match says {
            Says::Older => json!({}),
            _ => json!({ "settings_digest": sha256(read.as_bytes()) }),
        };
        Ok(match path {
            "/v1/status" => (200, status),
            _ => (
                200,
                json!({
                    "marketplaces": [], "gpus": [], "looked_at": looked_at, "repairs": [],
                    "unclear": [], "double_bookings": [], "alerts": [], "status": status,
                }),
            ),
        })
    })));
    asked
}

/// The questions to a coordinator.
struct Asked {
    /// How many there were.
    count: AtomicUsize,
    /// The one that goes unanswered, the first being number 0.
    silent: AtomicUsize,
}

impl Asked {
    /// Counts anew, with this one unanswered.
    fn anew(&self, silent: usize) {
        self.count.store(0, Ordering::Relaxed);
        self.silent.store(silent, Ordering::Relaxed);
    }

    fn count(&self) -> usize {
        self.count.load(Ordering::Relaxed)
    }
}

/// Has the coordinator start again, as `systemctl restart hostmux` does.
fn restarts_by_hand(scene: &Scene) {
    scene.host.run("hostmux", false).expect("it stops");
    scene.host.restart();
    starts_by_hand(scene);
}

/// Does what `repair` names until it says that all is well. With `keeps`, a file that is meant to
/// be as it is stays, where that is offered.
#[track_caller]
fn comes_to_rest(scene: &Scene, keeps: bool, when: &str) -> Vec<String> {
    let mut said = Vec::new();
    for _ in 0..8 {
        let run = scene.run(REPAIR);
        scene.host.restart();
        let text = run.text();
        said.push(text.clone());
        if run.exit == Exit::Ok {
            return said;
        }
        assert_eq!(run.exit, Exit::Attention, "{when}: {text}");
        let goes = || scene.change(|content| drop(content.items.remove(SETTINGS)));
        let next = if text.contains("Run `hostmux uninstall` first") {
            let run = scene.run(UNINSTALL);
            scene.host.restart();
            said.push(run.text());
            if scene.has(SETTINGS) {
                run.says(&format!(
                    "{SETTINGS}: it was changed since. By hand: remove the file"
                ));
                goes();
            }
            SETUP
        } else if text.contains("`systemctl restart hostmux` has it read them")
            || keeps && text.contains("`systemctl restart hostmux` has the coordinator read it")
        {
            restarts_by_hand(scene);
            // It is the program that is installed now.
            answers(scene, Says::Which);
            assert_eq!(scene.host.settings_in_use(), scene.host.text(SETTINGS));
            continue;
        } else if text.contains("move the file away first")
            || text.contains("move the file away and run")
        {
            goes();
            SETUP
        } else if text.contains("`systemctl start hostmux` starts it") {
            starts_by_hand(scene);
            continue;
        } else if text.contains("`hostmux add vast`") {
            ADD
        } else if text.contains("`hostmux setup`") {
            SETUP
        } else {
            panic!("{when}: no way on is named: {text}");
        };
        let run = scene.run(next);
        scene.host.restart();
        said.push(run.text());
        assert_eq!(run.exit, Exit::Ok, "{when}, {next:?}: {}", run.text());
    }
    panic!("{when}: {said:#?}");
}

const TO_DEFAULT: &[&str] = &["set", "priority", "never_displace", "--yes"];
const WHOLE: &str = "Every step of setup holds.";

/// Every way in which the settings on the disk can be others than the coordinator has read, and
/// every command on it. No command says that all holds then, none says that no block is there
/// beside one, and what is named leads on.
#[test]
fn settings_on_the_disk_and_those_that_the_coordinator_read() {
    let commands: [&[&str]; 10] = [
        &["status"],
        REPAIR,
        &["repair", "--dry-run"],
        &["list", "vast", "--answers", "/answers", "--yes"],
        ADD,
        REMOVE_BETA,
        SETUP,
        TO_DEFAULT,
        REMOVE,
        UNINSTALL,
    ];
    let earlier = "another one was put there";
    let number = "with another number than setup did last";
    let foreign = "it was changed since, or an old one was put back";
    let begun = "an earlier run was stopped before the coordinator had read";
    let anew = "`hostmux setup` writes";
    // What each command exits with, in that order: the coordinator says that it goes by what is on
    // the disk, that it goes by others, it answers and does not say, it runs and gives no answer
    // that can be used, and it does not run. And what `status` and `repair` say. Nothing starts
    // with settings that are gone or cannot be understood, and one that runs goes by those that
    // it had.
    let never = "";
    #[rustfmt::skip]
    let rows = [
        (OnDisk::Last, "0000000004", never, "4440404404", "1110101104", "4444440444", ""),
        (OnDisk::LastPutBack, "0000000004", "4444000004", "4440404404", "1110101104", "4444440444", ""),
        (OnDisk::EarlierWithout, "4444000004", "4444000004", "4444000004", "1114000004", "4444440444", earlier),
        (OnDisk::EarlierWith, "0004040044", "4444040044", "4444040044", "1114040044", "4444440444", earlier),
        (OnDisk::EarlierNumber, "4444444444", "4444444444", "4444444444", "1114444444", "4444444444", number),
        (OnDisk::Foreign, "0004444444", "4444444444", "4444444444", "1114444444", "4444444444", foreign),
        (OnDisk::ForeignNumber, "4444444444", "4444444444", "4444444444", "1114444444", "4444444444", number),
        (OnDisk::Damaged, never, "4444444444", "4444444444", "4444444444", "4444444444", anew),
        (OnDisk::Gone, never, "4444440444", "4444440444", "4444441444", "4444440444", anew),
        (OnDisk::BegunNew, "4444000000", "4444000000", "4444000000", "1114000000", "4444440440", begun),
        (OnDisk::BegunOld, "4444000000", never, "4444000000", "1114000000", "4444440440", begun),
    ];
    let has_read = "The coordinator has read it, and goes by it";
    let has_not = [
        "The coordinator has not read it, and goes by other",
        "goes by other settings than",
    ];
    let maybe = "may still go by another one";
    let mut seen = BTreeSet::new();
    for (disk, equal, different, untold, silent, stopped, says) in rows {
        for (started, answer) in [
            (Started::Before, Says::Which),
            (Started::After, Says::Which),
            (Started::Before, Says::Older),
            (Started::After, Says::Older),
            (Started::Before, Says::Late),
            (Started::After, Says::Late),
            (Started::Before, Says::Error),
            (Started::Never, Says::Which),
        ] {
            if started == Started::After && matches!(disk, OnDisk::Damaged | OnDisk::Gone) {
                // None starts with them.
                continue;
            }
            let ready = || {
                let scene = disk_is(disk, started);
                answers(&scene, answer);
                scene
            };
            let scene = ready();
            let is_read = scene.host.settings_in_use() == scene.host.text(SETTINGS);
            let (told, exits) = match (started, answer, is_read) {
                (Started::Never, ..) => ("stopped", stopped),
                (_, Says::Older, _) => ("not told", untold),
                (_, Says::Late | Says::Error, _) => ("silent", silent),
                (_, Says::Which, true) => ("equal", equal),
                (_, Says::Which, false) => ("different", different),
            };
            assert!(!exits.is_empty(), "{disk:?} {told}");
            seen.insert((format!("{disk:?}"), told));
            let when = format!("{disk:?}, started {started:?}, {answer:?}, {told}");
            for (args, exit) in commands.into_iter().zip(exits.chars()) {
                if args[0] == "list" && !cfg!(feature = "vast-listing") {
                    continue;
                }
                let when = format!("{when}, {args:?}");
                let scene = ready();
                if args[0] == "list" {
                    scene.answer(Some("later"), Some("create"));
                }
                let is_there = !blocks(&scene).is_empty();
                let run = scene.run(args);
                scene.host.restart();
                let text = run.text();
                // A block that the coordinator made meanwhile is named.
                let exit = match args == UNINSTALL && is_there {
                    true => '4',
                    false => exit,
                };
                let is = match run.exit {
                    Exit::Ok => '0',
                    Exit::Attention => '4',
                    _ => '1',
                };
                assert_eq!(is, exit, "{when}: {text}");
                let is_left = !blocks(&scene).is_empty();
                assert!(!is_left || !text.contains(NONE_SEEN), "{when}: {text}");
                // Whoever was told goes by it, and nobody says "may" of a fact.
                let denies = has_not.iter().any(|it| text.contains(it));
                match told {
                    "equal" => assert!(!denies && !text.contains(maybe), "{when}: {text}"),
                    "different" => assert!(
                        !text.contains(has_read) && !text.contains(maybe),
                        "{when}: {text}"
                    ),
                    _ => assert!(!denies && !text.contains(has_read), "{when}: {text}"),
                }
                // Nobody takes no answer for a good one.
                let is_well = ["Nothing is missing", "Nothing to do", WHOLE];
                let is_well = is_well.iter().any(|it| text.contains(it));
                let is_quiet = matches!(told, "not told" | "silent");
                assert!(!is_quiet || !is_well || args == REMOVE, "{when}: {text}");
                if told == "silent" && is == '1' {
                    assert!(
                        text.contains("may need a minute") || answer == Says::Error,
                        "{when}: {text}"
                    );
                    let names = text.contains("`hostmux status`");
                    assert!(names || args[0] == "status", "{when}: {text}");
                }
                // What goes through leaves a coordinator that has read what is there.
                if told == "different" && is == '0' && args != UNINSTALL {
                    let in_use = scene.host.settings_in_use();
                    assert_eq!(in_use, scene.host.text(SETTINGS), "{when}: {text}");
                }
                if args == REPAIR || args[0] == "status" {
                    let is_last = matches!(disk, OnDisk::Last | OnDisk::LastPutBack);
                    assert!(told != "different" || is == '4', "{when}: {text}");
                    assert!(is_last || !text.contains(WHOLE), "{when}: {text}");
                    // A start reads what an `add` had begun to write.
                    let is_silent = told == "silent" && args != REPAIR;
                    let is_said = started != Started::Never && !is_silent || says != begun;
                    assert!(!is_said || text.contains(says), "{when}: {text}");
                    let is_text =
                        matches!(says, it if it == earlier || it == foreign || it == number);
                    if is_text || disk == OnDisk::LastPutBack {
                        assert_eq!(denies, told == "different", "{when}: {text}");
                    }
                    if is_text {
                        assert_eq!(text.contains(has_read), told == "equal", "{when}: {text}");
                        let is_maybe = told == "not told" || told == "silent" && args != REPAIR;
                        assert_eq!(text.contains(maybe), is_maybe, "{when}: {text}");
                    }
                    if is_last && told == "equal" && args == REPAIR {
                        assert_eq!(text.trim(), WHOLE, "{when}");
                    }
                }
                // A repair is named only where it does something about it.
                if args[0] == "list" && started != Started::Never {
                    assert!(!text.contains("hostmux repair"), "{when}: {text}");
                }
            }
            for keeps in [false, true] {
                if matches!(answer, Says::Late | Says::Error) {
                    // Once it answers, it is one of the others.
                    continue;
                }
                let scene = ready();
                comes_to_rest(&scene, keeps, &when);
                assert_eq!(
                    scene.host.settings_in_use(),
                    scene.host.text(SETTINGS),
                    "{when}, {keeps}"
                );
                scene.is(&["status"], Exit::Ok);
            }
        }
    }
    // Every cell that can be was one.
    let cells = rows.iter().flat_map(|row| {
        let told = [
            (row.1, "equal"),
            (row.2, "different"),
            (row.3, "not told"),
            (row.4, "silent"),
        ];
        let told = told.into_iter().filter(|it| !it.0.is_empty());
        told.map(|it| (format!("{:?}", row.0), it.1))
    });
    for cell in cells {
        assert!(seen.contains(&cell), "{cell:?}");
    }
}

/// One question of a command goes without an answer and the others do not. Nothing says then that
/// all holds, and none asks more often than it has to: each question can take 20 seconds.
#[test]
fn one_question_without_an_answer_is_never_taken_for_all_is_well() {
    let commands: [(&[&str], usize); 7] = [
        (&["status"], 1),
        (REPAIR, 1),
        (&["repair", "--dry-run"], 1),
        (ADD, 1),
        (SETUP, 1),
        (TO_DEFAULT, 2),
        (REMOVE_BETA, 0),
    ];
    for (args, most) in commands {
        // Where all is well.
        for silent in 0..=most {
            let when = format!("{args:?}, question {silent}");
            let scene = disk_is(OnDisk::Last, Started::Before);
            let asked = answers(&scene, Says::Which);
            asked.anew(silent);
            let run = scene.run(args);
            // One that changes something looks again before it does.
            let most_asked = if most == 0 { 3 } else { most };
            assert!(asked.count() <= most_asked, "{when}: {}", asked.count());
            assert!(most == 0 || scene.host.calls().is_empty(), "{when}");
            let is_well = run.exit == Exit::Ok;
            assert!(is_well || silent < most, "{when}: {}", run.text());
        }
        // Where it goes by others: the plan, the turn of its step, and what comes after it.
        for silent in 0..5 {
            let when = format!("{args:?}, question {silent}");
            let scene = disk_is(OnDisk::LastPutBack, Started::Before);
            answers(&scene, Says::Which).anew(silent);
            let run = scene.run(args);
            let has_read = scene.host.settings_in_use() == scene.host.text(SETTINGS);
            assert!(run.exit != Exit::Ok || has_read, "{when}: {}", run.text());
        }
    }
    // A person who adds what is there already is told the same.
    let scene = disk_is(OnDisk::Last, Started::Before);
    answers(&scene, Says::Late);
    let run = scene.typing(&["add", "vast"], &[], &[]);
    assert_eq!(run.exit, Exit::Failed, "{}", run.text());
    assert!(!run.text().contains("nothing of it is missing"));
    // And whoever has something to add is not held up.
    let scene = Scene::with(true, false);
    answers(&scene, Says::Late);
    scene.answer(None, Some("later"));
    scene.is(ADD, Exit::Ok);
    assert_eq!(scene.host.settings_in_use(), scene.host.text(SETTINGS));
}

/// One that ends again and again is seen running at some looks only. It gives no answer, and a look
/// at another moment does not make that one that all is well.
#[test]
fn a_coordinator_between_two_starts_has_not_answered() {
    let without = typed(true, false).host.text(SETTINGS).expect("settings");
    let commands = [REPAIR, &["repair", "--dry-run"], ADD, SETUP, TO_DEFAULT];
    for args in commands {
        for looks in 0..6 {
            let scene = disk_is(OnDisk::Last, Started::Before);
            let last = scene.host.text(SETTINGS).expect("settings");
            // It does not stay up with the settings that it read, and others are there since.
            write_settings(&scene, &without);
            scene.host.set_crashes(true);
            restarts_by_hand(&scene);
            scene.host.set_crashes(false);
            write_settings(&scene, &last);
            answers(&scene, Says::Late);
            for _ in 0..looks {
                scene.host.service("hostmux").expect("a service");
            }
            let run = scene.run(args);
            let has_read = scene.host.settings_in_use() == scene.host.text(SETTINGS);
            let when = format!("{args:?}, {looks} looks before");
            assert!(run.exit != Exit::Ok || has_read, "{when}: {}", run.text());
        }
    }
}

/// A repair that has the coordinator start again looks whether it stays up, and does not wait for
/// the end of its first look to say that all is well.
#[test]
fn a_repair_that_started_it_again_does_not_take_its_first_look_for_a_fault() {
    for args in [REPAIR, &["repair", "--dry-run"]] {
        let scene = disk_is(OnDisk::Last, Started::Before);
        scene.change(|content| drop(content.items.remove(UNIT)));
        answers(&scene, Says::Late);
        scene.is(args, Exit::Ok);
    }
}

/// Vast was taken out of the settings by hand, a command took that over, and then somebody edited
/// the file. With another number for this machine, `setup` sends to `remove`, and what `remove`
/// names without settings goes on.
#[test]
fn a_remove_without_settings_names_a_way_that_works() {
    let ready = || {
        let scene = disk_is(OnDisk::EarlierWithout, Started::Before);
        scene.is(TO_DEFAULT, Exit::Ok);
        scene.host.restart();
        let text = scene.host.text(SETTINGS).expect("settings");
        write_settings(&scene, &text.replace("\"format\": 1", "\"format\":  1"));
        answer_number(&scene, OTHER_MACHINE);
        let run = scene.is(REPAIR, Exit::Attention);
        run.says("move the file away and run `hostmux setup`");
        scene.change(|content| drop(content.items.remove(SETTINGS)));
        scene.refuses(SETUP, Exit::Attention, "Run `hostmux remove vast` first");
        scene.refuses(REMOVE, Exit::Attention, "Run `hostmux setup` without Vast");
        scene
    };
    let scene = ready();
    scene.answer(Some("later"), None);
    scene.is(SETUP, Exit::Ok);
    scene.host.restart();
    scene.is(REMOVE, Exit::Ok);
    assert!(scene.vast.own(MACHINE).is_empty() && !scene.has(KEY_FILE));
    scene.host.restart();
    answer_number(&scene, OTHER_MACHINE);
    scene.is(SETUP, Exit::Ok);

    let scene = ready();
    let run = scene.is(UNINSTALL, Exit::Attention);
    run.says(TO_LOOK_FOR);
    assert!(!scene.has(KEY_FILE));
    // Of one that left nothing, all is as it was.
    let scene = Scene::with(true, false);
    scene.change(|content| drop(content.items.remove(SETTINGS)));
    scene.refuses(REMOVE, Exit::Attention, "`hostmux setup` writes them");
}

/// An `add` was cut off while it wrote the settings, which then went. With another number for this
/// machine, `setup` sends to `remove`, which names what ends that.
#[test]
fn a_remove_without_the_settings_of_an_add_that_was_cut_off_names_a_way_too() {
    for disk in [OnDisk::BegunNew, OnDisk::BegunOld] {
        let scene = disk_is(disk, Started::Before);
        scene.change(|content| drop(content.items.remove(SETTINGS)));
        answer_number(&scene, OTHER_MACHINE);
        scene.refuses(SETUP, Exit::Attention, "Run `hostmux remove vast` first");
        scene.refuses(REMOVE, Exit::Attention, "`hostmux uninstall`");
        scene.run(UNINSTALL);
        scene.host.restart();
        assert!(!scene.has(KEY_FILE), "{disk:?}");
        scene.is(SETUP, Exit::Ok);
    }
}

/// After an upgrade the coordinator that runs is still the older one. A repair that starts it
/// anew puts that right too, and its dry run says so.
#[test]
fn a_dry_run_counts_on_the_start_that_it_plans() {
    let dry_run: &[&str] = &["repair", "--dry-run"];
    let scene = typed(true, true);
    answers(&scene, Says::Older);
    scene.is(dry_run, Exit::Attention);
    scene.host.restart();
    let unit = scene.host.text(UNIT).expect("a unit");
    let older = format!("{unit}# An older one.\n");
    scene.host.put(UNIT, &older);
    // It is setup's own.
    let written = scene.host.text(FILE).expect("a record");
    let (unit, older) = (json!(unit).to_string(), json!(older).to_string());
    assert!(written.contains(&unit));
    scene.change(|content| {
        let Some(Item::File(file)) = content.items.get_mut(FILE) else {
            panic!("a record");
        };
        file.bytes = written.replace(&unit, &older).into_bytes();
    });
    scene.is(dry_run, Exit::Ok);
}

/// A run that has something else to do, and starts nothing, does not end as if all was well
/// beside a coordinator that did not say which settings it goes by.
#[cfg(feature = "vast-listing")]
#[test]
fn a_run_that_starts_nothing_says_that_the_coordinator_is_silent() {
    for (says, exit) in [
        (Says::Which, Exit::Ok),
        (Says::Older, Exit::Attention),
        (Says::Late, Exit::Failed),
        (Says::Error, Exit::Failed),
    ] {
        let scene = Scene::with(true, true);
        scene.answer(Some("later"), Some("create"));
        answers(&scene, says);
        let run = scene.run(SETUP);
        assert_eq!(run.exit, exit, "{says:?}: {}", run.text());
        assert!(run.text().contains("Done."), "{says:?}: {}", run.text());
    }
}

/// The settings that are there name another machine than the last ones that setup wrote. That is
/// known before the key is written.
#[test]
fn an_add_refuses_another_number_before_it_writes_the_key() {
    let scene = typed(true, true);
    scene.change(|content| {
        let Some(Item::File(file)) = content.items.get_mut(FILE) else {
            panic!("a record");
        };
        let mut record: Value = serde_json::from_slice(&file.bytes).expect("JSON");
        let rows = record["changes"].as_array_mut().expect("rows");
        rows.retain(|row| row["change"]["path"] != KEY_FILE);
        file.bytes = record.to_string().into_bytes();
    });
    delete_key(&scene);
    let text = scene.host.text(SETTINGS).expect("settings");
    write_settings(
        &scene,
        &text.replace(&MACHINE.to_string(), &OTHER_MACHINE.to_string()),
    );
    answer_number(&scene, OTHER_MACHINE);
    scene.refuses(ADD, Exit::Attention, "Run `hostmux uninstall` first");
    assert!(!scene.has(KEY_FILE));
}

/// A `set priority` that was cut off before it wrote is nobody's change by hand.
#[cfg(feature = "priority")]
#[test]
fn a_priority_that_a_cut_run_did_not_write_is_blamed_on_nobody() {
    let first: &[&str] = &[
        "set",
        "priority",
        "on_demand_first",
        "--answers",
        "/accepted",
        "--yes",
    ];
    let run = |scene: &Scene, args: &[&str]| {
        let mut kit = scene.kit();
        kit.can_displace = true;
        let nobody = Typist::default();
        run_at(&scene.clock, &scene.host, &kit, args, nobody, true)
    };
    let ready = || {
        let scene = typed(true, true);
        scene.host.put(
            "/accepted",
            "format: 1\nmarketplaces: {}\naccept_risks: [vast-paused-renters]\n",
        );
        scene
    };
    let whole = ready();
    whole.host.restart();
    assert_eq!(run(&whole, first).exit, Exit::Ok);
    let calls = whole.host.calls();
    let at = calls.iter().position(|call| call.ends_with(SETTINGS));
    let scene = ready();
    scene
        .host
        .set_fault(at.expect("a write"), Fault::EndsBefore);
    run(&scene, first);
    scene.host.restart();
    let plan = run(&scene, &["remove", "beta", "--dry-run"]);
    plan.says("is never_displace, and in setup's record it is on_demand_first");
    plan.says("from a run that was stopped on its way");
    assert!(!plan.text().contains("somebody"), "{}", plan.text());
}

/// The file is gone, and what is left on Vast is on record. A plan without Vast says so.
#[test]
fn a_plan_without_settings_says_what_is_left() {
    let gone = || {
        let scene = disk_is(OnDisk::EarlierWithout, Started::Before);
        scene.is(TO_DEFAULT, Exit::Ok);
        scene.change(|content| drop(content.items.remove(SETTINGS)));
        scene.host.restart();
        scene
    };
    let scene = gone();
    scene.answer(Some("later"), None);
    let dry_run: &[&str] = &["setup", "--answers", "/answers", "--dry-run"];
    let note = "Vast is not connected, and its key is still on this machine";
    for args in [dry_run, &["check", "--answers", "/answers"], SETUP] {
        scene.is(args, Exit::Ok).says(note);
    }
    // With it there is nothing to say, and on a machine that is not set up neither.
    let scene = gone();
    answer_number(&scene, MACHINE);
    let run = scene.is(dry_run, Exit::Ok);
    assert!(!run.text().contains("is not connected"), "{}", run.text());
    let scene = Scene::new();
    scene.answer(Some("later"), None);
    let run = scene.is(dry_run, Exit::Ok);
    assert!(!run.text().contains("is not connected"), "{}", run.text());
}

/// Somebody changed the priority in the file. A command for one marketplace has it read, and says
/// so before the yes, with what it risks. It refuses nothing for it.
#[cfg(feature = "priority")]
#[test]
fn a_priority_that_was_changed_by_hand_is_named_before_it_counts() {
    let run = |scene: &Scene, args: &[&str]| {
        let mut kit = scene.kit();
        kit.can_displace = true;
        let run = run_at(
            &scene.clock,
            &scene.host,
            &kit,
            args,
            Typist::default(),
            true,
        );
        assert_eq!(run.exit, Exit::Ok, "{args:?}: {}", run.text());
        scene.host.restart();
        run
    };
    let by_hand = "somebody changed it by hand";
    let risk = "Risk vast-paused-renters (Vast)";
    let to_first = &[
        "set",
        "priority",
        "on_demand_first",
        "--answers",
        "/accepted",
        "--yes",
    ];
    let ways: [(&[&str], &[&str]); 2] = [
        (
            ADD_BETA,
            &["add", "beta", "--answers", "/answers", "--dry-run"],
        ),
        (REMOVE_BETA, &["remove", "beta", "--dry-run"]),
    ];
    for (args, dry_run) in ways {
        let scene = typed(true, true);
        scene.host.put(
            "/accepted",
            "format: 1\nmarketplaces: {}\naccept_risks: [vast-paused-renters]\n",
        );
        run(&scene, to_first);
        let first = scene.host.text(SETTINGS).expect("settings");
        run(&scene, TO_DEFAULT);
        let usual = scene.host.text(SETTINGS).expect("settings");
        scene.answer(Some("later"), None);
        // As setup left it there is nothing to say.
        let plan = run(&scene, dry_run);
        assert!(!plan.text().contains(by_hand), "{}", plan.text());

        write_settings(&scene, &first);
        for args in [dry_run, args] {
            let run = run(&scene, args);
            run.says("is on_demand_first, and in setup's record it is never_displace");
            run.says(by_hand);
            run.says(risk);
        }
        let in_use = scene.host.settings_in_use().expect("settings");
        assert!(in_use.contains("on_demand_first"));
        // It is setup's last one now. The other way round there is no risk to name.
        let there = scene.host.text(SETTINGS).expect("settings");
        assert!(!run(&scene, dry_run).text().contains(by_hand));
        if args == ADD_BETA {
            assert_eq!(there, first);
            write_settings(&scene, &usual);
            let run = run(&scene, dry_run);
            run.says("is never_displace, and in setup's record it is on_demand_first");
            assert!(!run.text().contains(risk), "{}", run.text());
        }
    }
}

/// A plan does not say that a file is replaced where the text that is there is only read again.
#[test]
fn a_plan_says_that_a_file_is_only_read_again() {
    let scene = disk_is(OnDisk::LastPutBack, Started::Before);
    let run = scene.is(TO_DEFAULT, Exit::Ok);
    run.says(&format!("has {SETTINGS} read once more, as it is there"));
    assert!(!run.text().contains("replaces"), "{}", run.text());
    let scene = typed(true, true);
    let run = scene.is(REMOVE_BETA, Exit::Ok);
    run.says(&format!("replaces {SETTINGS}"));
}

/// The file and the coordinator are looked at one after the other, and both change in between.
/// That is no reason to say that all holds: at no moment did it go by what was there.
#[test]
fn a_change_between_the_two_looks_is_never_taken_for_all_is_well() {
    for args in [REPAIR, &["repair", "--dry-run"], &["status"]] {
        let scene = disk_is(OnDisk::LastPutBack, Started::Before);
        let old = scene.host.settings_in_use().expect("settings");
        let answer = {
            let digest = sha256(old.as_bytes());
            let looked_at = scene.clock.now();
            move |path: &str| match path {
                "/v1/status" => json!({ "settings_digest": digest }),
                _ => json!({
                    "marketplaces": [], "gpus": [], "looked_at": looked_at, "repairs": [],
                    "unclear": [], "double_bookings": [], "alerts": [],
                    "status": { "settings_digest": digest },
                }),
            }
        };
        let host = scene.host.clone();
        let has_changed = AtomicUsize::new(0);
        scene.host.set_coordinator(Some(Arc::new(move |_, path, _| {
            if has_changed.fetch_add(1, Ordering::Relaxed) == 0 {
                // It starts again with what is there, and then the old ones are put back.
                host.run("hostmux", false).expect("it stops");
                host.run("hostmux", true).expect("it starts");
                host.put(SETTINGS, &old);
            }
            Ok((200, answer(path)))
        })));
        let run = scene.run(args);
        assert_ne!(
            scene.host.settings_in_use(),
            scene.host.text(SETTINGS),
            "{args:?}"
        );
        assert_eq!(run.exit, Exit::Attention, "{args:?}: {}", run.text());
        assert!(!run.text().contains(WHOLE), "{args:?}: {}", run.text());
    }
}

/// A listing waits for settings that were put back, and only what has them read is named for it.
/// A file that a repair does put back is still named with it.
#[cfg(feature = "vast-listing")]
#[test]
fn a_listing_names_what_helps() {
    let list: &[&str] = &["list", "vast", "--answers", "/answers", "--yes"];
    let scene = disk_is(OnDisk::EarlierWith, Started::Before);
    scene.answer(None, Some("create"));
    scene.refuses(list, Exit::Attention, "`hostmux add vast` puts that right");
    scene.answer(None, Some("later"));
    scene.is(ADD, Exit::Ok);
    scene.host.restart();
    // The block was the one of a renter who has gone.
    scene.answer(None, Some("create"));
    scene.is(list, Exit::Ok);

    let scene = disk_is(OnDisk::Last, Started::Before);
    let unit = "/etc/systemd/system/hostmux.service";
    scene.change(|content| drop(content.items.remove(unit)));
    scene.answer(None, Some("create"));
    scene.refuses(list, Exit::Attention, "`hostmux repair` puts it back");
    scene.is(REPAIR, Exit::Ok);
}

/// Settings of setup's own that were put back after others had been can be forgotten by then. A
/// `remove` that does not take them says why as it is, and what it names leads on.
#[test]
fn settings_that_were_put_back_twice_keep_nobody() {
    for disk in [OnDisk::EarlierWith, OnDisk::Foreign] {
        let scene = disk_is(disk, Started::Before);
        let says = "it was changed since, or an old one was put back";
        scene.refuses(REMOVE, Exit::Attention, says);
        assert!(!scene.run(REMOVE).text().contains("did not write it"));
        scene.change(|content| drop(content.items.remove(SETTINGS)));
        let run = scene.is(REMOVE, Exit::Attention);
        run.says(match disk {
            OnDisk::EarlierWith => "`hostmux setup` without Vast, which writes it, and then",
            // The last ones named it.
            _ => "`hostmux setup` with Vast, as the same machine there, writes it",
        });
        scene.is(SETUP, Exit::Ok);
        scene.host.restart();
        scene.is(REMOVE, Exit::Ok);
        assert!(scene.vast.own(MACHINE).is_empty() && !scene.has(KEY_FILE));
    }
}

/// The step that only has settings read that were put back fails. They stay as the host put them,
/// and the coordinator is no other one than before.
#[test]
fn settings_that_were_put_back_stay_if_they_cannot_be_read() {
    let scene = disk_is(OnDisk::EarlierWithout, Started::Before);
    let there = scene.host.text(SETTINGS);
    let clean = disk_is(OnDisk::EarlierWithout, Started::Before);
    clean.is(TO_DEFAULT, Exit::Ok);
    for (at, call) in clean.host.calls().iter().enumerate() {
        for fault in FAULTS {
            let scene = disk_is(OnDisk::EarlierWithout, Started::Before);
            scene.host.set_fault(at, fault);
            scene.run(TO_DEFAULT);
            scene.host.restart();
            assert_eq!(
                scene.host.text(SETTINGS),
                there,
                "{fault:?} at {at}, {call}"
            );
            answer_number(&scene, OTHER_MACHINE);
            scene.refuses(ADD, Exit::Attention, MAY_BE_THERE);
        }
    }
    scene.host.set_crashes_on("beta");
    scene.is(TO_DEFAULT, Exit::Failed);
    scene.host.set_crashes(false);
    scene.host.restart();
    assert_eq!(scene.host.text(SETTINGS), there);
    answer_number(&scene, OTHER_MACHINE);
    scene.refuses(ADD, Exit::Attention, MAY_BE_THERE);
}

/// An uninstall was cut off after it had looked, and somebody started the coordinator again. That
/// no block was there then says nothing any more, if nobody can tell now.
#[test]
fn a_look_from_before_the_coordinator_ran_again_does_not_count() {
    let clean = typed(true, true);
    clean.is(UNINSTALL, Exit::Ok);
    let mut has_come = 0;
    for (at, call) in clean.host.calls().iter().enumerate() {
        for way in ["silent", "refused", "gone"] {
            for is_stopped in [false, true] {
                let when = format!("cut after {at}, {call}, {way}, {is_stopped}");
                let scene = typed(true, true);
                scene.host.set_fault(at, Fault::EndsAfter);
                scene.run(UNINSTALL);
                scene.host.restart();
                if scene.host.run("hostmux", true).is_err() || !is_up(&scene.host) {
                    continue;
                }
                scene.host.restart();
                let in_use = scene.host.settings_in_use().expect("settings");
                if !scene.has(KEY_FILE) || watches(&in_use) != Some(MACHINE) {
                    continue;
                }
                scene.block();
                has_come += 1;
                match way {
                    "silent" => scene.vast.fault(|faults| faults.status = Some(500)),
                    "refused" => scene.vast.fault(|faults| faults.status = Some(401)),
                    _ => delete_key(&scene),
                }
                if is_stopped {
                    scene.host.run("hostmux", false).expect("it stops");
                    scene.host.restart();
                }
                let run = scene.run(UNINSTALL);
                assert!(!runs(&scene.host), "{when}: {}", run.text());
                let text = run.text();
                assert_eq!(run.exit, Exit::Attention, "{when}: {text}");
                assert!(!text.contains(NONE_SEEN), "{when}: {text}");
                assert!(text.contains(TO_LOOK_FOR), "{when}: {text}");
            }
        }
    }
    assert!(has_come > 0);
}

/// A repair whose read of the settings goes unanswered does not take that for "nothing is left".
#[test]
fn a_repair_that_cannot_read_what_is_left_says_so() {
    let ways: [&dyn Fn() -> Scene; 2] = [&|| half_removed(&|| typed(true, true)), &|| {
        disk_is(OnDisk::EarlierWith, Started::Before)
    }];
    for ready in ways {
        let clean = ready();
        clean.host.set_silent_read(usize::MAX);
        clean.is(REPAIR, Exit::Attention);
        for read in 0..clean.host.reads() {
            for args in [REPAIR, &["repair", "--dry-run"]] {
                let scene = ready();
                scene.host.set_silent_read(read);
                let run = scene.run(args);
                assert_ne!(run.exit, Exit::Ok, "read {read}: {}", run.text());
            }
        }
    }
}

/// Nor does a plan drop what is left there: it says so, or that it cannot be told, and then
/// nothing is changed.
#[test]
fn a_plan_that_cannot_read_what_is_left_says_so() {
    let ready = || {
        let scene = half_removed(&|| typed(true, true));
        scene.answer(Some("later"), None);
        scene
    };
    let check: &[&str] = &["check", "--answers", "/answers"];
    let dry_run: &[&str] = &["setup", "--answers", "/answers", "--dry-run"];
    let note = "Vast is not connected, and its key is still on this machine";
    let mut is_untold = 0;
    for args in [check, dry_run, SETUP, ADD_BETA] {
        let clean = ready();
        clean.host.set_silent_read(usize::MAX);
        clean.run(args).says(note);
        for read in 0..clean.host.reads() {
            let scene = ready();
            let before = scene.host.content();
            scene.host.set_silent_read(read);
            let run = scene.run(args);
            let text = run.text();
            let when = format!("{args:?}, read {read}: {text}");
            assert!(run.exit != Exit::Ok || text.contains(note), "{when}");
            if text.contains("whether something is left of a marketplace") {
                is_untold += 1;
                assert_eq!(run.exit, Exit::Failed, "{when}");
                assert!(before.items == scene.host.content().items, "{when}");
                assert!(!text.contains("nothing to do"), "{when}");
            }
        }
    }
    assert!(is_untold >= 4, "{is_untold}");
}

/// An uninstall was cut off anywhere, somebody started the coordinator again, with a setup after
/// it or not, and the next one is cut off anywhere, too. The coordinator never goes on without its
/// unit, and no block is left that nobody named.
#[test]
fn an_uninstall_stops_the_coordinator_before_its_unit_goes() {
    let clean = typed(true, true);
    clean.is(UNINSTALL, Exit::Ok);
    let cuts = clean.host.calls().len();
    let mut has_run = 0;
    for first in 0..cuts {
        for has_setup in [false, true] {
            let ready = || {
                let scene = typed(true, true);
                scene.host.set_fault(first, Fault::EndsAfter);
                scene.run(UNINSTALL);
                scene.host.restart();
                let _ = scene.host.run("hostmux", true);
                scene.host.restart();
                if has_setup {
                    scene.run(SETUP);
                    scene.host.restart();
                }
                let is_blocking = runs(&scene.host) && scene.has(KEY_FILE);
                if is_blocking
                    && scene
                        .host
                        .settings_in_use()
                        .is_some_and(|it| watches(&it).is_some())
                {
                    scene.block();
                }
                scene
            };
            let whole = ready();
            if !runs(&whole.host) {
                continue;
            }
            has_run += 1;
            let mut told = whole.run(UNINSTALL).text();
            let calls = whole.host.calls();
            whole.host.restart();
            let when = format!("cut after {first}, setup {has_setup}");
            assert!(!runs(&whole.host), "{when}: {told}");
            assert!(!whole.has(UNIT), "{when}: {told}");
            for (second, call) in calls.iter().enumerate() {
                let scene = ready();
                scene.host.set_fault(second, Fault::EndsAfter);
                told = scene.run(UNINSTALL).text();
                scene.host.restart();
                let when = format!("{when}, then after {second}, {call}");
                assert!(!runs(&scene.host) || scene.has(UNIT), "{when}: {told}");
                let last = uninstalls_as_told(&scene);
                told.push_str(&last.text());
                assert!(!scene.has(UNIT), "{when}: {told}");
                let is_left = !blocks(&scene).is_empty();
                assert!(!is_left || told.contains(TO_LOOK_FOR), "{when}: {told}");
            }
        }
    }
    assert!(has_run > 3, "{has_run}");
}

/// Why the settings are written once more although the priority is the same one is told as it is.
#[test]
fn a_priority_that_is_there_already_is_told_with_the_true_reason() {
    let stopped = "an earlier run was stopped";
    for (disk, is_stopped) in [
        (OnDisk::EarlierWithout, false),
        (OnDisk::EarlierWith, false),
        (OnDisk::BegunNew, true),
        (OnDisk::BegunOld, true),
    ] {
        let run = disk_is(disk, Started::Before).is(TO_DEFAULT, Exit::Ok);
        run.says("The settings say never_displace already");
        assert_eq!(run.text().contains(stopped), is_stopped, "{}", run.text());
    }
}
