//! A marketplace whose agent asks hostmux, and that this build cannot connect: whatever became of
//! the settings, the coordinator and its hold, somebody who does what hostmux says gets the
//! machine set up, and gets hostmux off it. The coordinator is the real one.

#[path = "support/setup.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/temp.rs"]
#[allow(dead_code)]
mod temp;
#[path = "support/world.rs"]
#[allow(dead_code)]
mod world;

use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex};

use hostmux::Exit;
use hostmux::adapter::Scope;
use hostmux::adapter::fake::FakeAdapter;
use hostmux::clock::ManualClock;
use hostmux::coordinator::book::{Book, Kind, Storage, read_book};
use hostmux::coordinator::{self, Caller, Coordinator, HoldRequest, Priority, TICK};
use hostmux::digest::sha256;
use hostmux::engine::host::{Act, Look};
use hostmux::engine::simulated::{Item, SimulatedHost};
use hostmux::local::client::Silence;
use hostmux::local::{self, Limits, Server, client};
use hostmux::machine::simulated::SimulatedMachine;
use hostmux::names::{Class, Reference};
use serde_json::{Value, json};
use support::{BOOK, Run, SETUP, Typist, UNINSTALL, kit, run_at};
use temp::TempDir;
use world::{Heard, name};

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
    socket: std::path::PathBuf,
    _directory: TempDir,
}

struct Scene {
    host: SimulatedHost,
    clock: Arc<ManualClock>,
    process: Arc<Mutex<Option<Process>>>,
    is_silent: Arc<Mutex<bool>>,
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
    let directory = TempDir::new();
    let socket = directory.path().join("s");
    let listener = local::bind(&socket).expect("a socket");
    let user = nix::unistd::geteuid().as_raw();
    let callers = BTreeMap::from([(user, Caller::Host)]);
    let door = Server::new(coordinator.clone(), callers, Limits::default());
    std::thread::spawn(move || door.serve(&listener));
    clock.advance(TICK);
    coordinator.tick();
    Process {
        read: read.to_owned(),
        coordinator,
        socket,
        _directory: directory,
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
        let mut scene = Self {
            host,
            clock: Arc::default(),
            process,
            is_silent,
            log: Vec::new(),
        };
        let run = scene.run(SETUP);
        assert_eq!(run.exit, Exit::Ok, "{}", run.text());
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
            .set_coordinator(Some(Arc::new(move |method, path, body| {
                let mut process = process.lock().unwrap();
                let runs = host.service("hostmux").is_ok_and(|it| it.is_active);
                let Some(read) = host.settings_in_use().filter(|_| runs) else {
                    *process = None;
                    return Err(Silence::NotAsked("nobody is at its socket".to_owned()));
                };
                if *is_silent.lock().unwrap() {
                    return Err(Silence::Unclear("it did not answer".to_owned()));
                }
                if process.as_ref().is_none_or(|it| it.read != read) {
                    *process = Some(starts(&host, &clock, &read));
                }
                let socket = process.as_ref().expect("it runs").socket.clone();
                client::ask(&socket, method, path, body)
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

    /// What systemd does. Without settings, or with damaged ones, nothing comes up.
    fn systemctl(&self, verb: &str) {
        self.is_changing(false);
        *self.is_silent.lock().unwrap() = false;
        *self.process.lock().unwrap() = None;
        self.host.run("hostmux", false).expect("it stops");
        let settings = self.host.text(SETTINGS);
        let is_right = |text: String| serde_json::from_str::<Value>(&text).is_ok();
        if verb != "stop" {
            match settings.map(is_right) {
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
        let kit = kit(false);
        let run = run_at(&self.clock, &self.host, &kit, args, person, true);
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
        let phrases = [
            "`systemctl restart hostmux`",
            "`systemctl start hostmux`",
            "`systemctl stop hostmux`",
            "`hostmux setup`",
            "`hostmux status`",
            "ove it away",
            "move the file away",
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
                "`hostmux setup`" if args[0] == "setup" => {}
                "`hostmux status`" if args[0] == "status" => {}
                "`hostmux status`" => {
                    let status = self.run(&["status"]);
                    self.does(&status.text(), title, &["status"], depth - 1);
                }
                "`hostmux setup`" => {
                    self.follow(SETUP, title, depth - 1);
                }
                "ove it away" | "move the file away" => {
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

/// Every state there is, and each to both ends.
#[test]
fn no_state_is_without_a_way_out() {
    let settings = [
        Settings::Named,
        Settings::NotNamed,
        Settings::Gone,
        Settings::Damaged,
    ];
    let runs = [
        Runs::Knowing,
        Runs::NotKnowing,
        Runs::Silent,
        Runs::Stopped,
        Runs::BetweenStarts,
    ];
    let holds = [None, Some(Kind::Renter), Some(Kind::Standing)];
    let mut stuck = Vec::new();
    for (of, title) in [("beta", "Beta"), ("omega", "`omega`")] {
        for settings in settings {
            for runs in runs {
                for hold in holds {
                    for goal in [SETUP, UNINSTALL] {
                        let row = format!("{of} {settings:?} {runs:?} {hold:?} {}", goal[0]);
                        let mut scene = Scene::new(of, settings, runs, hold);
                        assert_eq!(
                            scene.book().holds.len(),
                            usize::from(hold.is_some()),
                            "{row}"
                        );
                        let mut is_done = scene.follow(goal, title, 3);
                        if is_done && goal == SETUP {
                            // It runs, and what is in its file it has.
                            let gpus = scene.coordinator().view(&Caller::Host).gpus;
                            let gpus = gpus.expect("the GPUs");
                            let has: usize = gpus.iter().map(|gpu| gpu.holds.len()).sum();
                            assert_eq!(has, scene.book().holds.len(), "{row}");
                            is_done = scene.follow(UNINSTALL, title, 3);
                        }
                        if !is_done {
                            stuck.push(format!("==== {row}\n{}", scene.log.join("\n")));
                        }
                    }
                }
            }
        }
    }
    let count = stuck.len();
    assert!(stuck.is_empty(), "{count} are stuck:\n{}", stuck.join("\n"));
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
