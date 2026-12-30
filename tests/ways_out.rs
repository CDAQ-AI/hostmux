//! A marketplace whose agent asks hostmux, and that this build cannot connect: whatever became of
//! the settings, the coordinator and its hold, somebody who does what hostmux says gets the
//! machine set up, and gets hostmux off it. The coordinator is the real one.

#[path = "support/page.rs"]
#[allow(dead_code)]
mod page;
#[path = "support/setup.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/world.rs"]
#[allow(dead_code)]
mod world;

use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex};

use hostmux::Exit;
use hostmux::adapter::fake::FakeAdapter;
use hostmux::adapter::{Options, Scope};
use hostmux::clock::ManualClock;
use hostmux::coordinator::book::{Book, Kind, Storage, read_book};
use hostmux::coordinator::{self, Caller, Coordinator, HoldRequest, Priority, TICK};
use hostmux::digest::sha256;
use hostmux::engine::Step;
use hostmux::engine::host::{Act, Look};
use hostmux::engine::simulated::{Item, SimulatedHost};
use hostmux::local::client::Silence;
use hostmux::machine::simulated::SimulatedMachine;
use hostmux::names::{Class, Reference};
use hostmux::recipe::{At, Choices, ReadsKey, Recipe, Setting};
use page::{Page, Reply, limits};
use serde_json::{Value, json};
use support::{BOOK, Run, SETUP, Typist, UNINSTALL, kit, kit_with, run_at};
use world::{Heard, name};

const ADD: &[&str] = &["add", "alpha", "--answers", "/answers", "--yes"];
const SETTINGS: &str = "/etc/hostmux/coordinator.json";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Settings {
    Named,
    NotNamed,
    Gone,
    Damaged,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Runs {
    /// It answers, and read settings that name the marketplace, or that do not.
    Knowing,
    NotKnowing,
    Silent,
    Stopped,
    BetweenStarts,
}

/// What else is gone from the machine.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Missing {
    Nothing,
    Key,
    Unit,
    User,
    Program,
}

const PROGRAM: &str = "/usr/local/bin/hostmux";
const UNIT: &str = "/etc/systemd/system/hostmux.service";

/// What somebody changed in what the settings have watched.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Edit {
    Marketplace,
    Number,
}

const BETAS_KEY: &str = "/etc/hostmux/beta.key";

/// One that this build can have watched, and that setup never connected.
struct Beta;

impl Recipe for Beta {
    fn marketplace(&self) -> Option<&str> {
        Some("beta")
    }

    fn steps(&self, _: &Choices, _: At<'_>) -> Vec<Step> {
        Vec::new()
    }

    fn setting(&self, _: &Choices, _: At<'_>) -> Option<Setting> {
        None
    }

    fn can_be_watched(&self, options: &Options, read: ReadsKey<'_>) -> Option<Result<(), String>> {
        Some(read(options.key_file.as_ref()?).map(drop))
    }
}

/// The coordinator's file, on the machine that hostmux sees.
struct Kept(SimulatedHost);

impl Storage for Kept {
    fn save(&self, book: &Book) -> io::Result<()> {
        self.0.put(BOOK, &serde_json::to_string(book)?);
        Ok(())
    }
}

/// The process that systemd started, with the settings that it read.
struct Process {
    read: String,
    coordinator: Arc<Coordinator>,
}

struct Scene {
    host: SimulatedHost,
    clock: Arc<ManualClock>,
    process: Arc<Mutex<Option<Process>>>,
    is_silent: Arc<Mutex<bool>>,
    /// The program, as it was installed.
    program: Item,
    /// The key's file, as setup wrote it.
    key: Item,
    /// The calls of the last command.
    calls: usize,
    knows_beta: bool,
    /// Everything that was done and said, for a message.
    log: Vec<String>,
}

fn entries(settings: &str, of: &str) -> Vec<String> {
    let settings: Value = serde_json::from_str(settings).expect("JSON");
    let entries = settings[of].as_array().cloned().unwrap_or_default();
    let names = entries.iter().map(|it| it["marketplace"].as_str());
    names.map(|it| it.expect("a name").to_owned()).collect()
}

/// A real coordinator, from the settings that it read and the file of holds.
fn starts(host: &SimulatedHost, clock: &Arc<ManualClock>, read: &str) -> Process {
    let adapters = entries(read, "watched").into_iter();
    let adapters = adapters.map(|it| Arc::new(FakeAdapter::new(name(&it), Scope::Gpu)) as Arc<_>);
    let cooperating = entries(read, "cooperating").into_iter();
    let parts = coordinator::Parts {
        machine: Arc::new(SimulatedMachine::with_gpus(2)),
        adapters: adapters.collect(),
        cooperating: cooperating.map(|it| name(&it)).collect(),
        clock: clock.clone(),
        storage: Box::new(Kept(host.clone())),
        alerts: Arc::new(Heard::default()),
        priority: Priority::NeverDisplace,
        checks: Vec::new(),
        settings_digest: Some(sha256(read.as_bytes())),
    };
    let book = host.text(BOOK).expect("the file of holds");
    let book = read_book(book.as_bytes()).expect("holds");
    let coordinator = Arc::new(Coordinator::start(parts, book));
    clock.advance(TICK);
    coordinator.tick();
    Process {
        read: read.to_owned(),
        coordinator,
    }
}

/// Whether this command started the coordinator, so that the one that was silent is gone.
fn has_started_another(host: &SimulatedHost) -> bool {
    let calls = host.calls();
    let mut calls = calls.iter();
    calls.any(|call| call == "start hostmux" || call == "reload Coordinator")
}

/// The coordinator's answers to the host, as its server gives them.
fn answer(of: &Coordinator, method: &str, path: &str) -> (u16, Value) {
    let release = path.strip_prefix("/v1/holds/");
    let release = release.and_then(|it| it.strip_suffix("/release"));
    match (method, path, release) {
        ("GET", "/v1/status", _) => (200, json!(of.view(&Caller::Host).status)),
        ("GET", "/v1/gpus", _) => (200, json!({ "gpus": of.view(&Caller::Host).gpus })),
        ("GET", "/v1/report", _) => (200, json!(of.report())),
        ("POST", _, Some(id)) => match of.release_hold(&Caller::Host, id, None) {
            Ok(hold) => (200, json!(hold)),
            Err(why) => (409, json!({ "error": { "message": why.to_string() } })),
        },
        other => panic!("{other:?}"),
    }
}

impl Scene {
    /// A machine that is set up, with this marketplace let in by hand, and then as the row says.
    fn new(of: &str, settings: Settings, runs: Runs, hold: Option<Kind>) -> Self {
        let host = support::host();
        host.put(
            "/answers",
            &support::ANSWERS
                .replace("listing: create", "listing: later")
                .replace(
                    "    commitments: { end_date: 2027-03-01, minimum_bid: 0.10 }\n",
                    "",
                ),
        );
        let (process, is_silent) = (Arc::default(), Arc::default());
        let program = host.content().items[PROGRAM].clone();
        let mut scene = Self {
            host,
            key: program.clone(),
            program,
            clock: Arc::default(),
            process,
            is_silent,
            calls: 0,
            knows_beta: false,
            log: Vec::new(),
        };
        let run = scene.run(SETUP);
        assert_eq!(run.exit, Exit::Ok, "{}", run.text());
        scene.key = scene.host.content().items[support::KEY_FILE].clone();
        scene.answers();
        let own = scene.settings();
        scene.write(&json!([{ "marketplace": of, "uid": 991 }]));
        scene.systemctl("restart");
        if let Some(kind) = hold {
            scene.holds(of, kind);
        }
        let named = scene.settings();
        if runs != Runs::Knowing {
            scene.put(&own);
            scene.systemctl("restart");
        }
        match settings {
            Settings::Named => scene.put(&named),
            Settings::NotNamed => scene.put(&own),
            Settings::Gone => scene.removes_settings(),
            Settings::Damaged => scene.put(&named[..named.len() / 2]),
        }
        match runs {
            Runs::Knowing | Runs::NotKnowing => {}
            Runs::Silent => *scene.is_silent.lock().unwrap() = true,
            Runs::Stopped => scene.systemctl("stop"),
            Runs::BetweenStarts => {
                scene.systemctl("stop");
                scene.is_changing(true);
            }
        }
        scene.log.clear();
        scene
    }

    /// Whoever asks the coordinator asks the one that runs, which read what systemd's did.
    fn answers(&self) {
        let (host, clock) = (self.host.clone(), self.clock.clone());
        let (process, is_silent) = (self.process.clone(), self.is_silent.clone());
        self.host
            .set_coordinator(Some(Arc::new(move |method, path, _| {
                let mut process = process.lock().unwrap();
                let runs = host.service("hostmux").is_ok_and(|it| it.is_active);
                let Some(read) = host.settings_in_use().filter(|_| runs) else {
                    *process = None;
                    return Err(Silence::NotAsked("nobody is at its socket".to_owned()));
                };
                if *is_silent.lock().unwrap() && !has_started_another(&host) {
                    return Err(Silence::Unclear("it did not answer".to_owned()));
                }
                if process.as_ref().is_none_or(|it| it.read != read) {
                    *process = Some(starts(&host, &clock, &read));
                }
                let coordinator = &process.as_ref().expect("it runs").coordinator;
                Ok(answer(coordinator, method, path))
            })));
        self.host.restart();
    }

    fn coordinator(&self) -> Arc<Coordinator> {
        let look: &dyn Look = &self.host;
        look.read_coordinator("", "/v1/status").expect("it answers");
        let process = self.process.lock().unwrap();
        process.as_ref().expect("it runs").coordinator.clone()
    }

    fn holds(&self, of: &str, kind: Kind) {
        let machine = SimulatedMachine::with_gpus(2);
        let request = HoldRequest {
            gpus: [machine.gpu(0)].into(),
            disk_gb: 10,
            reference: Reference::try_from("lease").expect("a reference"),
            class: Class::OnDemand,
            kind,
            marketplace: (kind == Kind::Standing).then(|| name(of)),
            wait: std::time::Duration::ZERO,
        };
        let caller = match kind {
            Kind::Standing => Caller::Host,
            _ => Caller::Marketplace(name(of)),
        };
        let hold = self.coordinator().create_hold(&caller, &request);
        hold.expect("a hold");
    }

    fn settings(&self) -> String {
        self.host.text(SETTINGS).expect("the settings")
    }

    fn put(&self, text: &str) {
        self.host.change(|content| {
            let Some(Item::File(file)) = content.items.get_mut(SETTINGS) else {
                panic!("the settings");
            };
            file.bytes = text.as_bytes().to_vec();
        });
    }

    fn write(&self, cooperating: &Value) {
        let mut settings: Value = serde_json::from_str(&self.settings()).expect("JSON");
        settings["cooperating"] = cooperating.clone();
        self.put(&format!("{settings:#}\n"));
    }

    fn removes_settings(&self) {
        self.host
            .change(|content| drop(content.items.remove(SETTINGS)));
    }

    fn is_changing(&self, is_changing: bool) {
        self.host.change(|content| {
            let service = content.services.get_mut("hostmux").expect("the service");
            service.is_changing = is_changing;
        });
    }

    fn loses(&self, missing: Missing) {
        match missing {
            Missing::Nothing => {}
            Missing::Key => self.removes(support::KEY_FILE),
            Missing::Unit => self.removes(UNIT),
            Missing::User => self.removes_user(),
            Missing::Program => self.removes(PROGRAM),
        }
        self.host.restart();
    }

    fn removes(&self, path: &str) {
        self.host.change(|content| {
            assert!(content.items.remove(path).is_some(), "{path}");
        });
    }

    /// What `install -o hostmux -g hostmux -m 600 /dev/stdin` does with the key.
    fn puts_the_key_back(&self) {
        let rows = self.host.text("/etc/passwd").expect("the rows");
        let row = rows.lines().find(|row| row.starts_with("hostmux:"));
        let row: Vec<&str> = row.expect("the user").split(':').collect();
        let mut key = self.key.clone();
        let Item::File(file) = &mut key else {
            panic!("a file");
        };
        file.mode = 0o600;
        file.uid = row[2].parse().expect("a number");
        file.gid = row[3].parse().expect("a number");
        self.host
            .change(|content| drop(content.items.insert(support::KEY_FILE.to_owned(), key)));
        self.host.restart();
    }

    /// Somebody edits what is watched, by hand.
    fn edits(&mut self, edit: Edit) {
        let mut settings: Value = serde_json::from_str(&self.settings()).expect("JSON");
        match edit {
            Edit::Marketplace => {
                self.knows_beta = true;
                let key = self.key.clone();
                self.host
                    .change(|content| drop(content.items.insert(BETAS_KEY.to_owned(), key)));
                let entry = json!({ "marketplace": "beta", "machine": 7, "key_file": BETAS_KEY });
                let watched = settings["watched"].as_array_mut();
                watched.expect("a list").push(entry);
            }
            Edit::Number => settings["watched"][0]["machine"] = json!(2),
        }
        self.put(&format!("{settings:#}\n"));
        self.host.restart();
    }

    /// What `userdel hostmux` does.
    fn removes_user(&self) {
        for path in ["/etc/passwd", "/etc/group"] {
            let rows = self.host.text(path).expect("the rows");
            let rows = rows.lines().filter(|row| !row.starts_with("hostmux:"));
            self.host.put(
                path,
                &rows.map(|row| format!("{row}\n")).collect::<String>(),
            );
        }
    }

    /// Whether the process that systemd starts stays up: with its user, its program, settings
    /// that it can read, and the keys that they name.
    fn stays_up(&self, settings: &str) -> bool {
        let Ok(settings) = serde_json::from_str::<Value>(settings) else {
            return false;
        };
        let watched = settings["watched"].as_array().cloned().unwrap_or_default();
        let mut keys = watched.iter().filter_map(|it| it["key_file"].as_str());
        let has = |path: &str| self.host.content().items.contains_key(path);
        let is_there = |of: &str| {
            let rows = self.host.text(of).expect("the rows");
            rows.lines().any(|row| row.starts_with("hostmux:"))
        };
        has(PROGRAM)
            && is_there("/etc/passwd")
            && is_there("/etc/group")
            && keys.all(has)
            && self.host.text(BOOK).is_some()
    }

    /// What systemd does. Without the unit or the settings nothing is started, and what does not
    /// stay up is started again and again.
    fn systemctl(&self, verb: &str) {
        // After an uninstall there is none.
        if !self.host.content().services.contains_key("hostmux") {
            return;
        }
        self.is_changing(false);
        *self.is_silent.lock().unwrap() = false;
        *self.process.lock().unwrap() = None;
        self.host.run("hostmux", false).expect("it stops");
        let has_unit = self.host.text(UNIT).is_some();
        let settings = self.host.text(SETTINGS).filter(|_| has_unit);
        if verb != "stop" {
            match settings.map(|text| self.stays_up(&text)) {
                Some(true) => self.host.run("hostmux", true).expect("it starts"),
                Some(false) => self.is_changing(true),
                None => {}
            }
        }
        self.host.restart();
    }

    fn run(&mut self, args: &[&str]) -> Run {
        let person = Typist {
            is_there: true,
            lines: ["yes".to_owned(), "yes".to_owned()].into(),
            ..Typist::default()
        };
        // Beta can be connected where nobody asks from there.
        let kit = match self.knows_beta {
            true => kit_with(false, vec![Box::new(Beta)]),
            false => kit(false),
        };
        let run = run_at(&self.clock, &self.host, &kit, args, person, true);
        self.calls = self.host.calls().len();
        if has_started_another(&self.host) {
            *self.is_silent.lock().unwrap() = false;
            *self.process.lock().unwrap() = None;
        }
        self.host.restart();
        let text = run.text();
        self.log
            .push(format!("$ hostmux {args:?}: {:?}\n{text}", run.exit));
        run
    }

    fn book(&self) -> Book {
        let text = self.host.text(BOOK).expect("the file of holds");
        read_book(text.as_bytes()).expect("holds")
    }

    /// Runs a command until it is done, and does in between what it says, in that order.
    fn follow(&mut self, args: &[&str], title: &str, depth: usize) -> bool {
        for _ in 0..6 {
            let before = self.book().holds.len();
            let run = self.run(args);
            // An uninstall can end with something that is left to look at.
            if run.exit == Exit::Ok
                || run.err.contains("is uninstalled")
                || run.out.contains("is uninstalled")
            {
                return true;
            }
            if args[0] != "release" {
                assert_eq!(self.book().holds.len(), before, "a hold is lost");
            }
            if depth == 0 {
                return false;
            }
            self.does(&run.text(), title, args, depth);
        }
        false
    }

    fn does(&mut self, text: &str, title: &str, args: &[&str], depth: usize) {
        if depth == 0 {
            return;
        }
        let text = &text.replace("`sudo hostmux", "`hostmux");
        let phrases = [
            "`systemctl restart hostmux`",
            "`systemctl start hostmux`",
            "`systemctl stop hostmux`",
            "`hostmux setup`",
            "`hostmux status`",
            "`hostmux repair`",
            "`install -o root",
            "`install -o hostmux",
            "`userdel hostmux`",
            "`hostmux uninstall` if an earlier setup",
            "`hostmux uninstall` first",
            "Delete that file yourself",
            "By hand: remove the file",
            "By hand: look what is in it",
            "ove it away",
            "move the file away",
            "coordinator.json away, and run",
            "Look again in a moment",
            "`hostmux release ",
            "`hostmux reserve ",
            &format!("take {title} out of"),
        ];
        let found = phrases
            .iter()
            .flat_map(|phrase| text.match_indices(*phrase))
            .collect::<BTreeMap<usize, &str>>();
        for (at, phrase) in found {
            self.log.push(format!("# {phrase}"));
            match phrase {
                "`systemctl restart hostmux`" => self.systemctl("restart"),
                "`systemctl start hostmux`" => self.systemctl("start"),
                "`systemctl stop hostmux`" => self.systemctl("stop"),
                "Look again in a moment" => {
                    if self.host.service("hostmux").is_ok_and(|it| it.is_changing) {
                        self.systemctl("start");
                    }
                }
                "`hostmux repair`" if args[0] == "repair" => {}
                "`hostmux repair`" => {
                    self.follow(&["repair", "--yes"], title, depth - 1);
                }
                "`install -o root" => {
                    let program = self.program.clone();
                    self.host
                        .change(|content| drop(content.items.insert(PROGRAM.to_owned(), program)));
                }
                "`hostmux uninstall` first" if args[0] == "uninstall" => {}
                "`install -o hostmux" => self.puts_the_key_back(),
                "`hostmux uninstall` if an earlier setup" | "`hostmux uninstall` first" => {
                    self.follow(UNINSTALL, title, depth - 1);
                }
                "`userdel hostmux`" => self.removes_user(),
                "Delete that file yourself" | "By hand: remove the file" => {
                    // The one that the sentence is about.
                    let path = text[..at].rsplit(" - ").next().expect("a line");
                    let path = path.split([' ', ':']).next().expect("a path");
                    if self.host.text(path).is_some() {
                        self.removes(path);
                    }
                }
                "By hand: look what is in it" => {
                    self.host
                        .change(|content| drop(content.items.remove(BETAS_KEY)));
                }
                "`hostmux setup`" if args[0] == "setup" => {}
                "`hostmux status`" if args[0] == "status" => {}
                "`hostmux status`" => {
                    let status = self.run(&["status"]);
                    self.does(&status.text(), title, &["status"], depth - 1);
                }
                "`hostmux setup`" => {
                    self.follow(SETUP, title, depth - 1);
                }
                "ove it away" | "move the file away" | "coordinator.json away, and run" => {
                    if self.host.text(SETTINGS).is_some() {
                        self.removes_settings();
                    }
                }
                "`hostmux release " | "`hostmux reserve " => {
                    let command = text[at + 1..].split('`').next().expect("a command");
                    let mut words: Vec<&str> = command.split(' ').skip(1).collect();
                    if words[0] == "reserve" {
                        words.push("--yes");
                    }
                    if args[0] != words[0] {
                        self.follow(&words, title, depth - 1);
                    }
                }
                // The host takes it out by hand.
                _ if self.host.text(SETTINGS).is_some() => self.write(&json!([])),
                _ => {}
            }
        }
    }
}

const ALL_SETTINGS: [Settings; 4] = [
    Settings::Named,
    Settings::NotNamed,
    Settings::Gone,
    Settings::Damaged,
];
const ALL_RUNS: [Runs; 5] = [
    Runs::Knowing,
    Runs::NotKnowing,
    Runs::Silent,
    Runs::Stopped,
    Runs::BetweenStarts,
];
const ALL_MISSING: [Missing; 5] = [
    Missing::Nothing,
    Missing::Key,
    Missing::Unit,
    Missing::User,
    Missing::Program,
];

/// Every row of the table, and each to both ends.
#[test]
fn no_state_is_without_a_way_out() {
    let mut rows = Vec::new();
    for of in ["beta", "omega"] {
        for settings in ALL_SETTINGS {
            for runs in ALL_RUNS {
                for hold in [None, Some(Kind::Renter), Some(Kind::Standing)] {
                    for missing in ALL_MISSING {
                        rows.push((of, settings, runs, hold, missing));
                    }
                }
            }
        }
    }
    let mut stuck = Vec::new();
    for (of, settings, runs, hold, missing) in rows {
        for goal in [SETUP, UNINSTALL] {
            let row = format!(
                "{of} {settings:?} {runs:?} {hold:?} {missing:?} {}",
                goal[0]
            );
            let mut scene = Scene::new(of, settings, runs, hold);
            scene.loses(missing);
            let holds = usize::from(hold.is_some());
            assert_eq!(scene.book().holds.len(), holds, "{row}");
            if !scene.gets_to(goal, of, &row) {
                stuck.push(format!("==== {row}\n{}", scene.log.join("\n")));
            }
        }
    }
    let count = stuck.len();
    assert!(stuck.is_empty(), "{count} are stuck:\n{}", stuck.join("\n"));
}

impl Scene {
    /// Does what hostmux says until this is done, and after a setup until all is undone.
    fn gets_to(&mut self, goal: &[&str], of: &str, row: &str) -> bool {
        let title = if of == "beta" { "Beta" } else { "`omega`" };
        if !self.follow(goal, title, 4) {
            return false;
        }
        if goal == UNINSTALL {
            return true;
        }
        // It runs, and what is in its file it has.
        let gpus = self.coordinator().view(&Caller::Host).gpus;
        let gpus = gpus.expect("the GPUs");
        let has: usize = gpus.iter().map(|gpu| gpu.holds.len()).sum();
        assert_eq!(has, self.book().holds.len(), "{row}");
        self.follow(UNINSTALL, title, 4)
    }
}

/// A coordinator that would not come up again is never told to be restarted.
#[test]
fn no_restart_is_named_that_would_bring_nothing_up() {
    for settings in [Settings::Named, Settings::NotNamed, Settings::Damaged] {
        for runs in ALL_RUNS {
            for hold in [None, Some(Kind::Renter)] {
                for missing in &ALL_MISSING[1..] {
                    let row = format!("{settings:?} {runs:?} {hold:?} {missing:?}");
                    for args in [
                        SETUP,
                        UNINSTALL,
                        ADD,
                        &["release", "beta-1"],
                        &["status"],
                        &["repair", "--dry-run"],
                    ] {
                        let mut scene = Scene::new("beta", settings, runs, hold);
                        scene.loses(*missing);
                        let text = scene.run(args).text();
                        assert!(
                            !text.contains("systemctl restart")
                                && !text.contains("systemctl start"),
                            "{row} {args:?}: {text}"
                        );
                    }
                }
            }
        }
    }
}

/// The key is gone, a hold is there that only the host can end, and the coordinator is stopped.
#[test]
fn what_is_missing_is_said_first_and_then_the_way_that_works() {
    let mut scene = Scene::new(
        "beta",
        Settings::NotNamed,
        Runs::Stopped,
        Some(Kind::Renter),
    );
    scene.loses(Missing::Key);
    for args in [SETUP, ADD] {
        let run = scene.run(args);
        assert_eq!(run.exit, Exit::Attention, "{}", run.text());
        run.says(&format!("{} is not there", support::KEY_FILE));
        run.says(&format!(
            "stop the coordinator with `systemctl stop hostmux`, move {SETTINGS} away, and run \
             `hostmux setup`"
        ));
    }
    scene.removes_settings();
    let run = scene.run(SETUP);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    run.says("`hostmux release beta-1` ends it");
    assert_eq!(scene.run(&["release", "beta-1"]).exit, Exit::Ok);
    assert_eq!(scene.run(UNINSTALL).exit, Exit::Ok);
}

/// Somebody had another marketplace watched by hand, or another number of this machine, and only
/// the file says so. No sentence has the host throw that away, and there is a way out all the same.
#[test]
fn what_only_the_file_has_watched_is_not_forgotten() {
    let mut stuck = Vec::new();
    for edit in [Edit::Marketplace, Edit::Number] {
        for settings in [Settings::Named, Settings::NotNamed] {
            for runs in ALL_RUNS {
                for hold in [None, Some(Kind::Renter)] {
                    for missing in ALL_MISSING {
                        let row = format!("{edit:?} {settings:?} {runs:?} {hold:?} {missing:?}");
                        let ready = || {
                            let mut scene = Scene::new("omega", settings, runs, hold);
                            scene.edits(edit);
                            scene.loses(missing);
                            scene
                        };
                        for args in [SETUP, &["status"], &["repair", "--dry-run"]] {
                            let run = ready().run(args);
                            assert_ne!(run.exit, Exit::Ok, "{row}: {}", run.text());
                            let text = run.text();
                            for way in ["coordinator.json away", "ove it away", "the file away"] {
                                assert!(!text.contains(way), "{row} {args:?} {way}: {text}");
                            }
                        }
                        for goal in [SETUP, UNINSTALL] {
                            let mut scene = ready();
                            if !scene.gets_to(goal, "omega", &row) {
                                let log = scene.log.join("\n");
                                stuck.push(format!("==== {row} {}\n{log}", goal[0]));
                            }
                        }
                    }
                }
            }
        }
    }
    let count = stuck.len();
    assert!(stuck.is_empty(), "{count} are stuck:\n{}", stuck.join("\n"));
}

/// What the host reads for each of the two edits, with a key gone and a hold there.
#[test]
fn each_edit_has_its_own_words() {
    for (edit, says) in [
        (
            Edit::Marketplace,
            "has the coordinator watch `beta`, which setup did not write there",
        ),
        (
            Edit::Number,
            "names this machine on `alpha` with another number than setup did",
        ),
    ] {
        let mut scene = Scene::new(
            "omega",
            Settings::NotNamed,
            Runs::Stopped,
            Some(Kind::Renter),
        );
        scene.edits(edit);
        scene.loses(Missing::Key);
        let run = scene.run(SETUP);
        run.says(says);
        run.says("Run `hostmux uninstall` first");
        run.says("So put that right first and run this again, which then says how to go on");
        run.says("`install -o hostmux -g hostmux -m 600 /dev/stdin /etc/hostmux/alpha.key`");
        scene.puts_the_key_back();
        let run = scene.run(SETUP);
        run.says("`systemctl restart hostmux` starts it");
        scene.systemctl("restart");
        assert_eq!(scene.run(&["release", "omega-1"]).exit, Exit::Ok);
    }
}

/// The key is gone, and the marketplace whose agent asks is to stay: the key goes back by hand,
/// because setup, which would write it, refuses.
#[test]
fn a_key_goes_back_by_hand_where_setup_refuses() {
    for runs in ALL_RUNS {
        for hold in [None, Some(Kind::Renter)] {
            let row = format!("{runs:?} {hold:?}");
            let mut scene = Scene::new("beta", Settings::Named, runs, hold);
            let settings = scene.settings();
            scene.loses(Missing::Key);
            let run = scene.run(SETUP);
            assert_eq!(run.exit, Exit::Attention, "{row}: {}", run.text());
            run.says(
                "Put the key there yourself: `install -o hostmux -g hostmux -m 600 /dev/stdin \
                 /etc/hostmux/alpha.key`",
            );
            let text = run.text();
            assert!(!text.contains("`hostmux setup` writes it"), "{row}: {text}");
            run.says("No GPU is protected from a double booking while the coordinator is stopped");
            scene.puts_the_key_back();
            let run = scene.run(SETUP);
            run.says("`systemctl restart hostmux` has the coordinator read it");
            scene.systemctl("restart");
            assert_eq!(scene.settings(), settings, "{row}");
            let status = scene.coordinator().view(&Caller::Host).status;
            let status = json!(status).to_string();
            assert!(status.contains("beta"), "{row}: {status}");
            assert_eq!(scene.book().holds.len(), usize::from(hold.is_some()));
        }
    }
}

/// Damaged settings, a hold, and no coordinator that answers: the file goes first.
#[test]
fn a_hold_beside_damaged_settings_has_its_own_way_out() {
    for runs in [Runs::Stopped, Runs::Silent, Runs::BetweenStarts] {
        let mut scene = Scene::new("beta", Settings::Damaged, runs, Some(Kind::Renter));
        let run = scene.run(SETUP);
        assert_eq!(run.exit, Exit::Attention, "{}", run.text());
        run.says(&format!(
            "The coordinator has to run for that, and {SETTINGS} cannot be understood. Put it \
             right, or move it away and run `hostmux setup`, which then goes on and ends no hold"
        ));
        run.says("`hostmux release beta-1` ends it, once nobody is there");
    }
}

/// Setup is cut off at each call while it makes the user anew, with a hold there.
#[test]
fn a_user_that_was_made_in_part_is_removed_by_hand() {
    let ready = |hold| {
        let scene = Scene::new("beta", Settings::Gone, Runs::Stopped, hold);
        scene.loses(Missing::User);
        scene
    };
    for hold in [None, Some(Kind::Renter)] {
        let mut clean = ready(hold);
        clean.run(SETUP);
        let calls = clean.calls;
        let mut told = 0;
        for at in 0..calls {
            for fault in support::FAULTS {
                for goal in [SETUP, UNINSTALL] {
                    let row = format!("{hold:?} {fault:?} at {at} {}", goal[0]);
                    let mut scene = ready(hold);
                    scene.host.set_fault(at, fault);
                    scene.run(SETUP);
                    let run = scene.run(SETUP);
                    if run.text().contains("there is a user hostmux already") {
                        told += 1;
                        let sends = run.text().contains("`hostmux uninstall`");
                        assert_eq!(sends, hold.is_none(), "{row}: {}", run.text());
                    }
                    assert!(
                        scene.gets_to(goal, "beta", &row),
                        "{row}: {}",
                        scene.log.join("\n")
                    );
                }
            }
        }
        assert!(told > 0, "{hold:?}: no cut left such a user");
    }
}

/// The settings are gone and the coordinator is stopped. Setup goes on, the hold is there until
/// the host ends it, and nobody else gets its GPU meanwhile.
#[test]
fn a_hold_outlives_the_settings_until_the_host_ends_it() {
    for kind in [Kind::Renter, Kind::Standing] {
        let mut scene = Scene::new("beta", Settings::Gone, Runs::Stopped, Some(kind));
        let hold = scene.book().holds[0].clone();
        let id = hold.id.clone();
        let release = format!("`hostmux release {id}` ends it, once nobody is there");
        let refused = scene.run(UNINSTALL);
        assert_eq!(refused.exit, Exit::Attention, "{}", refused.text());

        let dry = scene.run(&["setup", "--answers", "/answers", "--dry-run"]);
        let set_up = scene.run(SETUP);
        for run in [dry, set_up] {
            assert_eq!(run.exit, Exit::Ok, "{}", run.text());
            run.says(match kind {
                Kind::Standing => "GPU-00000000 is kept for Beta, by the hold",
                _ => "Beta has GPU-00000000, by the hold",
            });
            run.says("no other marketplace gets the GPU");
            run.says("can ask for no GPU any more");
            run.says(&release);
        }
        let kept = scene.book().holds;
        assert_eq!((kept.len(), &kept[0].id), (1, &id));

        let status = scene.run(&["status"]);
        status.says("GPU-00000000");
        status.says("Beta");
        assert_eq!(scene.book().holds.len(), 1);
        let request = HoldRequest {
            gpus: hold.gpus,
            disk_gb: 0,
            reference: Reference::try_from("other").expect("a reference"),
            class: Class::OnDemand,
            kind: Kind::Standing,
            marketplace: Some(name("alpha")),
            wait: std::time::Duration::ZERO,
        };
        let other = scene.coordinator().create_hold(&Caller::Host, &request);
        assert!(other.is_err(), "somebody else gets it");

        // A coordinator that runs without the entry: the hold does not end by itself.
        let again = scene.run(SETUP);
        assert_eq!(again.exit, Exit::Attention, "{}", again.text());
        again.says(&release);
        let refused = scene.run(UNINSTALL);
        assert_eq!(refused.exit, Exit::Attention, "{}", refused.text());
        assert_eq!(scene.book().holds.len(), 1);

        let released = scene.run(&["release", &id]);
        assert_eq!(released.exit, Exit::Ok, "{}", released.text());
        assert!(scene.book().holds.is_empty());
        let gone = scene.run(UNINSTALL);
        assert_eq!(gone.exit, Exit::Ok, "{}", gone.text());
        assert!(scene.host.text(SETTINGS).is_none());
    }
}

/// An uninstall does not go on under a coordinator that says nothing while the settings are gone.
#[test]
fn an_uninstall_asks_first_whom_it_would_leave() {
    let mut scene = Scene::new("beta", Settings::Gone, Runs::Silent, None);
    for args in [UNINSTALL, &["uninstall", "--dry-run"]] {
        let run = scene.run(args);
        assert_eq!(run.exit, Exit::Attention, "{}", run.text());
        run.says("whether it lets the agent of another marketplace ask cannot be told");
        run.says("`systemctl stop hostmux`");
    }
    scene.systemctl("stop");
    // The settings are gone, so what they last had is looked at, and the host is told.
    scene.run(UNINSTALL).says("hostmux is uninstalled");
}

/// A command on the page, once it asks something or has ended.
fn begun(page: &Page, fields: &[(&str, &str)]) -> Reply {
    let reply = page.form("/do", fields);
    assert_eq!(reply.status, 303, "{}", reply.whole_text());
    loop {
        let reply = page.get("/doing");
        if !reply.body.contains("id=\"poll\"") {
            return reply;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

/// Whether a command asks something on the page, which is left then.
fn asks(page: &Page, fields: &[(&str, &str)]) -> bool {
    let question = begun(page, fields).value("question");
    if let Some(question) = &question {
        page.form("/leave", &[("question", question)]);
    }
    question.is_some()
}

fn plain(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    words.join(" ").replace('`', "").to_lowercase()
}

/// What a command said at a terminal, by sentence. What it printed and what it printed as a
/// trouble can stand between each other on the page. The heading of the
/// whole program is on every page.
fn pieces(text: &str) -> Vec<String> {
    let mut pieces = vec![String::new()];
    let is_heading =
        |line: &&str| line.starts_with("hostmux 0") || line.starts_with("hostmux was ");
    for line in text.lines().filter(|line| !is_heading(line)) {
        let is_in_a_list = pieces.last().is_some_and(|it| it.starts_with("  - "));
        if line.starts_with("  - ") || line.is_empty() || is_in_a_list && !line.starts_with(' ') {
            pieces.push(String::new());
        }
        let last = pieces.last_mut().expect("a piece");
        last.push_str(line.trim_start_matches("hostmux: "));
        last.push('\n');
    }
    let pieces = pieces.iter();
    let pieces = pieces.map(|it| plain(it.trim_start_matches("  - ")));
    let pieces = pieces.flat_map(|it| it.split(". ").map(str::to_owned).collect::<Vec<_>>());
    pieces.filter(|it| !it.is_empty()).collect()
}

/// Every piece is in the text, one after the other.
#[track_caller]
fn has_in_order(text: &str, pieces: &[String], row: &str) {
    let text = plain(text);
    let mut from = 0;
    for piece in pieces {
        let piece = piece.trim_end_matches('.');
        let at = text[from..].find(piece);
        let at = at.unwrap_or_else(|| panic!("{row}: {piece:?} is not in its place in: {text}"));
        from += at + piece.len();
    }
}

impl Scene {
    fn page(&self) -> Page {
        let kit = match self.knows_beta {
            true => kit_with(false, vec![Box::new(Beta)]),
            false => kit(false),
        };
        let page = Page::start_at(self.clock.clone(), &self.host, kit, true, limits());
        page.open();
        page
    }
}

/// The page on every such machine: what is refused at a terminal is refused there in the same
/// words, no button is for what would be refused, and the marketplace and its hold have a name.
#[test]
fn the_page_says_the_same_and_offers_nothing_that_is_refused() {
    let edits = [None, Some(Edit::Marketplace), Some(Edit::Number)];
    for (edit, settings) in edits.iter().flat_map(|it| ALL_SETTINGS.map(|of| (*it, of))) {
        if edit.is_some() && matches!(settings, Settings::Gone | Settings::Damaged) {
            continue;
        }
        for runs in ALL_RUNS {
            for hold in [None, Some(Kind::Renter), Some(Kind::Standing)] {
                for missing in ALL_MISSING {
                    // What is missing says nothing of the kind of a hold.
                    if hold == Some(Kind::Standing) && missing != Missing::Nothing {
                        continue;
                    }
                    let row = format!("{edit:?} {settings:?} {runs:?} {hold:?} {missing:?}");
                    let (of, title) = match edit {
                        None => ("beta", "Beta"),
                        Some(_) => ("omega", "omega"),
                    };
                    let mut scene = Scene::new(of, settings, runs, hold);
                    if let Some(edit) = edit {
                        scene.edits(edit);
                    }
                    scene.loses(missing);
                    let id = format!("{of}-1");
                    let hold = hold.map(|_| &*id);
                    let is_named = match settings {
                        // The other number comes first, and the one that runs knows of nobody.
                        Settings::Named => {
                            edit != Some(Edit::Number) || runs != Runs::NotKnowing || hold.is_some()
                        }
                        Settings::NotNamed => hold.is_some() || runs == Runs::Knowing,
                        Settings::Gone => hold.is_some(),
                        Settings::Damaged => false,
                    };
                    let page = scene.page();
                    offers_what_goes_on(&page, &row);
                    let status = page.get("/status");
                    if is_named {
                        status.says(title);
                    }
                    match hold {
                        Some(_) if settings == Settings::Damaged => {
                            status.says("Which holds there are cannot be told.");
                        }
                        Some(id) => drop(status.says(id)),
                        None => {}
                    }
                    refuses_in_the_same_words(&mut scene, &page, hold, &row);
                }
            }
        }
    }
}

/// Each button beside what is wrong, and the one beside a hold, leads where something can be done,
/// or says that it does not.
fn offers_what_goes_on(page: &Page, row: &str) {
    let status = page.get("/status");
    let needs = status.body.split_once("aria-labelledby=\"needs\"");
    let needs = needs.map_or("", |(_, rest)| {
        rest.split("</section>").next().expect("one")
    });
    let (_, ways) = needs.split_once("class=\"ways\"").unwrap_or_default();
    let can_be_set_up = page.get("/").headline() == "This machine can be shared";
    let has = |words: &str| ways.contains(&format!(">{words}<"));
    if has("Set up this machine") || has("Set up again") {
        assert!(can_be_set_up, "{row}");
    }
    if has("See what stops setup") {
        assert!(!can_be_set_up, "{row}");
    }
    for (words, what, goes_on) in [
        ("Uninstall", "uninstall", true),
        ("See what stops the uninstall", "uninstall", false),
        ("Review the repair", "repair", true),
    ] {
        if has(words) {
            assert_eq!(asks(page, &[("what", what)]), goes_on, "{row}: {words}");
        }
    }
    if let Some(id) = status.value("hold") {
        let fields = [("what", "release"), ("hold", id.as_str())];
        assert!(asks(page, &fields), "{row}");
    }
}

/// Each refusal, on the page and then at a terminal, where it changes nothing either.
fn refuses_in_the_same_words(scene: &mut Scene, page: &Page, hold: Option<&str>, row: &str) {
    let first = page.get("/");
    let status = page.get("/status");
    let mut all = vec![
        (&["uninstall"][..], vec![("what", "uninstall")]),
        (&["repair"], vec![("what", "repair")]),
        (&["add", "alpha"], vec![("what", "add"), ("name", "alpha")]),
    ];
    let release = ["release", hold.unwrap_or("none-1")];
    all.push((&release, vec![("what", "release"), ("hold", release[1])]));
    for (args, fields) in all {
        let reply = begun(page, &fields);
        if let Some(question) = reply.value("question") {
            page.form("/leave", &[("question", &question)]);
            continue;
        }
        let run = scene.run(args);
        let row = format!("{row} {args:?}");
        has_in_order(&reply.whole_text(), &pieces(&run.out), &row);
        has_in_order(&reply.whole_text(), &pieces(&run.err), &row);
    }
    let run = scene.run(&["status"]);
    has_in_order(&status.whole_text(), &pieces(&run.err), row);
    if first.headline() != "This machine can be shared" {
        let run = scene.run(SETUP);
        assert_ne!(run.exit, Exit::Ok, "{row}");
        // The page names the step behind what is in the way, and what is on a marketplace later.
        let steps = run.out.split("\n  - ").skip(1);
        let steps = steps.filter_map(|it| it.strip_prefix("machine-")?.split_once(": "));
        let steps = steps.map(|(_, why)| why.split("\nNothing").next().expect("a reason"));
        let said: Vec<String> = steps.flat_map(pieces).collect();
        assert!(!said.is_empty(), "{row}: {}", run.text());
        has_in_order(&first.whole_text(), &said, row);
    }
}
