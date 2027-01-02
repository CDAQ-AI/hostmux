//! `reserve` on the simulated machine, before the real coordinator behind its real socket. The
//! marketplaces are made up: hostmux watches Alpha, and Beta's own agent asks for each GPU.

#[path = "support/setup.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/temp.rs"]
mod temp;
#[path = "support/world.rs"]
#[allow(dead_code)]
mod world;

use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex};

use hostmux::Exit;
use hostmux::adapter::fake::FakeAdapter;
use hostmux::adapter::{AdapterError, Options, Scope};
use hostmux::clock::ManualClock;
use hostmux::coordinator::book::{Book, Hold, Kind, Phase, Proof, Storage, read_book};
use hostmux::coordinator::{self, Caller, Coordinator, HoldRequest, Priority, TICK};
use hostmux::engine::simulated::{Fault, SimulatedHost};
use hostmux::engine::{Phase as When, Probe, Step};
use hostmux::local::client::Silence;
use hostmux::local::{self, Limits, Server, client};
use hostmux::machine::simulated::SimulatedMachine;
use hostmux::names::{Class, GpuId, Reference};
use hostmux::recipe::{At, Choices, Kit, ReadsKey, Recipe, Setting, list};
use serde_json::{Value, json};
use support::{Alpha, BOOK, FAULTS, LIST, Run, SETUP, Typist, UNINSTALL, assert_same, run_at};
use temp::TempDir;
use world::{Heard, name};

/// Alpha as one that can only be blocked as a whole, or by the GPU.
struct Watched(Alpha, bool);

impl Recipe for Watched {
    fn marketplace(&self) -> Option<&str> {
        self.0.marketplace()
    }

    fn steps(&self, choices: &Choices, at: At<'_>) -> Vec<Step> {
        self.0.steps(choices, at)
    }

    fn setting(&self, choices: &Choices, at: At<'_>) -> Option<Setting> {
        self.0.setting(choices, at)
    }

    fn can_be_watched(&self, options: &Options, read: ReadsKey<'_>) -> Option<Result<(), String>> {
        self.0.can_be_watched(options, read)
    }

    fn is_blocked_whole(&self) -> bool {
        self.1
    }
}

/// Its agent asks for each GPU.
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
            phase: When::PreFlight,
            says: "Beta's agent does not need hostmux".to_owned(),
            risks: Vec::new(),
            cannot_be_undone: None,
            listing: None,
            probe: Box::new(|_, _| Probe::Satisfied),
        }]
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

struct Scene {
    host: SimulatedHost,
    machine: Arc<SimulatedMachine>,
    alpha: Arc<FakeAdapter>,
    clock: Arc<ManualClock>,
    alerts: Arc<Heard>,
    there: Arc<Mutex<Option<Arc<Coordinator>>>>,
    directories: Mutex<Vec<TempDir>>,
}

/// No GPU at all.
const NONE: [usize; 0] = [];

const ANSWERS: &str = "\
format: 1
marketplaces:
  alpha:
    listing: later
    keys: { main: { variable: ALPHA_KEY } }
  beta:
    listing: later
accept_risks: [alpha-reliability]
";

impl Scene {
    /// A machine with this many GPUs, on Alpha and on Beta.
    fn new(gpus: u32, scope: Scope) -> Self {
        let host = support::host();
        host.put("/answers", ANSWERS);
        let scene = Self {
            host,
            machine: Arc::new(SimulatedMachine::with_gpus(gpus)),
            alpha: Arc::new(FakeAdapter::new(name("alpha"), scope)),
            clock: Arc::default(),
            alerts: Arc::default(),
            there: Arc::default(),
            directories: Mutex::default(),
        };
        let run = scene.run(SETUP);
        assert_eq!(run.exit, Exit::Ok, "{}", run.text());
        scene.host.restart();
        scene.starts();
        scene
    }

    /// Starts the coordinator, or another one in its place, with what is in its file.
    fn starts(&self) {
        let parts = coordinator::Parts {
            machine: self.machine.clone(),
            adapters: vec![self.alpha.clone()],
            cooperating: vec![name("beta")],
            clock: self.clock.clone(),
            storage: Box::new(Kept(self.host.clone())),
            alerts: self.alerts.clone(),
            priority: Priority::NeverDisplace,
            checks: Vec::new(),
            settings_digest: None,
        };
        let coordinator = Arc::new(Coordinator::start(parts, self.book()));
        let directory = TempDir::new();
        let socket = directory.path().join("s");
        let listener = local::bind(&socket).expect("a socket");
        self.directories.lock().unwrap().push(directory);
        let user = nix::unistd::geteuid().as_raw();
        let callers = BTreeMap::from([(user, Caller::Host)]);
        let door = Server::new(coordinator.clone(), callers, Limits::default());
        hostmux::threads::start("test", move || door.serve(&listener)).expect("a thread");
        *self.there.lock().unwrap() = Some(coordinator);
        self.host
            .set_coordinator(Some(Arc::new(move |method, path, body| {
                client::ask(&socket, method, path, body)
            })));
        self.tick();
    }

    fn coordinator(&self) -> Arc<Coordinator> {
        self.there.lock().unwrap().clone().expect("it runs")
    }

    fn tick(&self) {
        self.clock.advance(TICK);
        self.coordinator().tick();
    }

    fn gpu(&self, index: usize) -> GpuId {
        self.machine.gpu(index)
    }

    fn kit(&self) -> Kit {
        let is_whole = self.scope() == Scope::Machine;
        let recipes: Vec<Box<dyn Recipe>> = vec![
            Box::new(Watched(Alpha { is_final: false }, is_whole)),
            Box::new(Beta),
        ];
        let list = list::read(LIST).expect("the list");
        Kit::new(list, |name| name != "epsilon", recipes)
    }

    fn scope(&self) -> Scope {
        hostmux::adapter::Adapter::scope(&*self.alpha)
    }

    fn with(&self, args: &[&str], person: Typist) -> Run {
        run_at(&self.clock, &self.host, &self.kit(), args, person, true)
    }

    fn run(&self, args: &[&str]) -> Run {
        self.with(args, Typist::default())
    }

    fn typing(&self, args: &[&str], lines: &[&str]) -> Run {
        let person = Typist {
            is_there: true,
            lines: lines.iter().map(|line| (*line).to_owned()).collect(),
            ..Typist::default()
        };
        self.with(args, person)
    }

    /// `hostmux reserve` with a yes, which has to end well.
    #[track_caller]
    fn keeps(&self, name: &str, count: &str) -> Run {
        let run = self.run(&["reserve", name, count, "--yes"]);
        assert_eq!(run.exit, Exit::Ok, "{}", run.text());
        self.tick();
        run
    }

    /// It ends so, and nothing is another one after it.
    #[track_caller]
    fn refuses(&self, args: &[&str], exit: Exit, says: &str) -> Run {
        let (before, calls) = (self.host.content(), self.host.calls().len());
        let run = self.run(args);
        assert_eq!(run.exit, exit, "{args:?}: {}", run.text());
        run.says(says);
        assert_same(&self.host.content(), &before, says);
        assert_eq!(self.host.calls().len(), calls, "{:?}", self.host.calls());
        run
    }

    fn book(&self) -> Book {
        let text = self.host.text(BOOK).unwrap_or_default();
        read_book(text.as_bytes()).unwrap_or_default()
    }

    /// The standing holds for this marketplace.
    fn standing(&self, of: &str) -> Vec<Hold> {
        let holds = self.book().holds.into_iter();
        holds
            .filter(|hold| hold.kind == Kind::Standing && hold.marketplace.as_str() == of)
            .collect()
    }

    /// The numbers of the GPUs that are kept for it.
    #[track_caller]
    fn kept(&self, of: &str) -> Vec<usize> {
        let holds = self.standing(of);
        assert!(holds.iter().all(|hold| hold.phase == Phase::Granted));
        let mut kept: Vec<usize> = holds
            .iter()
            .flat_map(|hold| &hold.gpus)
            .map(|gpu| gpu.as_str()[4..].parse().expect("its number"))
            .collect();
        kept.sort_unstable();
        kept
    }

    fn request(&self, reference: &str, gpus: &[usize]) -> HoldRequest {
        HoldRequest {
            gpus: gpus.iter().map(|gpu| self.gpu(*gpu)).collect(),
            disk_gb: 10,
            reference: Reference::try_from(reference).expect("a reference"),
            class: Class::OnDemand,
            kind: Kind::Renter,
            marketplace: None,
            wait: std::time::Duration::ZERO,
        }
    }

    /// Whether Beta's agent gets this GPU for a renter.
    fn beta_gets(&self, reference: &str, gpu: usize) -> bool {
        let beta = Caller::Marketplace(name("beta"));
        let request = self.request(reference, &[gpu]);
        self.coordinator().create_hold(&beta, &request).is_ok()
    }

    /// Three of four GPUs in use: a renter of Alpha's on 3 and one of Beta's on 2.
    fn busy(scope: Scope) -> Self {
        let scene = Self::new(4, scope);
        assert!(scene.alpha.rent(&scene.gpu(3), Class::OnDemand));
        scene.tick();
        assert!(scene.beta_gets("lease", 2));
        scene.tick();
        scene
    }
}

#[test]
fn a_split_begins_with_whoever_is_there_and_nobody_goes_for_it() {
    let scene = Scene::busy(Scope::Gpu);
    let dry = scene.refuses(&["reserve", "beta", "2", "--dry-run"], Exit::Ok, "dry run");
    dry.says("Kept for Beta: GPU 2 (GPU-00000002), which a renter of Beta's has for");
    dry.says("Kept for Beta: GPU 0 (GPU-00000000), which is free");
    dry.says("Only a renter of Beta's gets a GPU that is kept for it, also after a restart");
    assert!(!dry.text().contains("as a whole"), "{}", dry.text());
    let run = scene.keeps("beta", "2");
    run.says("hostmux keeps 2 GPUs for Beta now, until `hostmux reserve beta 0` ends it");
    assert_eq!(scene.kept("beta"), [0, 2]);
    // Alpha's renter is on 3 as before, and Alpha cannot rent out what is kept.
    assert_eq!(scene.alpha.rentals().len(), 1);
    assert!(!scene.alpha.rent(&scene.gpu(0), Class::OnDemand));
    scene.keeps("alpha", "2");
    assert_eq!(scene.kept("alpha"), [1, 3]);
    assert!(!scene.beta_gets("other", 1));
    assert!(scene.beta_gets("inside", 0));

    let status = scene.run(&["status"]);
    status.says("1: Simulated GPU (GPU-00000001): kept for Alpha, which has no renter on it");
    status.says("2: Simulated GPU (GPU-00000002): Beta, on-demand");
    // It is there after a restart, and the same again changes nothing.
    scene.starts();
    assert_eq!(
        (scene.kept("beta"), scene.kept("alpha")),
        (vec![0, 2], vec![1, 3])
    );
    assert!(!scene.alpha.rent(&scene.gpu(0), Class::OnDemand));
    let again = &["reserve", "beta", "2", "--yes"];
    scene.refuses(again, Exit::Ok, "2 GPUs are already kept for Beta: GPU 0");

    // Fewer: what nobody uses goes first.
    let fewer = scene.keeps("alpha", "1");
    fewer.says("Not kept for Alpha any more: GPU 1 (GPU-00000001)");
    assert_eq!(scene.kept("alpha"), [3]);
    // And at the end a renter who is there stays.
    let ended = scene.keeps("beta", "0");
    ended.says("A renter of Beta's has it and stays on it");
    assert_eq!(scene.kept("beta"), NONE);
    assert_eq!(scene.book().holds.len(), 3, "two leases and one kept GPU");
    assert!(!scene.alpha.rent(&scene.gpu(2), Class::OnDemand));
    scene.refuses(
        &["reserve", "beta", "0"],
        Exit::Ok,
        "No GPU is kept for Beta",
    );
    assert!(scene.alerts.take().is_empty());
}

/// A marketplace that cannot be told which GPU a block takes loses the whole machine, and the
/// host reads that before the yes.
#[test]
fn what_a_whole_block_costs_is_said_before_the_yes() {
    let scene = Scene::busy(Scope::Machine);
    let run = scene.typing(&["reserve", "beta", "1"], &["no"]);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    let loses = "Alpha can only be blocked as a whole. So as long as one GPU is kept for Beta, \
                 Alpha RENTS OUT NONE OF THIS MACHINE'S FREE GPUS";
    run.says(loses);
    run.says("there was no yes to the plan");
    assert_eq!(scene.kept("beta"), NONE);
    let run = scene.typing(&["reserve", "beta", "1"], &["yes"]);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    scene.tick();
    assert!(!scene.alpha.rent(&scene.gpu(1), Class::OnDemand));
    assert_eq!(scene.alpha.rentals().len(), 1, "its renter stays");

    let run = scene.keeps("alpha", "2");
    run.says("also NONE THAT IS KEPT FOR IT");
    assert!(!run.text().contains(loses), "{}", run.text());
    assert_eq!(scene.kept("alpha"), [0, 3]);
    let all = scene.typing(&["reserve", "alpha", "4"], &["yes"]);
    assert_eq!(all.exit, Exit::Attention, "{}", all.text());
    all.says("3 of this machine's 4 GPUs can be kept for Alpha now");
    all.says("a renter of Beta has GPU 2 (GPU-00000002)");

    let scene = Scene::new(2, Scope::Machine);
    let run = scene.keeps("beta", "2");
    run.says("That is every GPU of this machine, so Alpha gets none");
    assert!(!scene.alpha.rent(&scene.gpu(1), Class::OnDemand));
    scene.keeps("beta", "0");
    scene.tick();
    assert!(scene.alpha.blocked().is_empty());
}

#[test]
fn what_cannot_be_kept_is_said_and_nothing_is_done() {
    let scene = Scene::busy(Scope::Gpu);
    for args in [
        &["reserve"][..],
        &["reserve", "beta"],
        &["reserve", "beta", "two"],
        &["reserve", "beta", "-1"],
        &["reserve", "beta", "+1"],
        &["reserve", "beta", ""],
        &["reserve", "beta", "1", "2"],
        &["reserve", "beta", "1", "--answers", "/answers"],
        &["reserve", "beta", "99999999999999999999999"],
        &["reserve", "--yes", "beta", "1"],
    ] {
        scene.refuses(args, Exit::Usage, "Run `hostmux help reserve`");
    }
    for (count, exit) in [("0", Exit::Usage), ("1", Exit::Usage)] {
        let args = &["reserve", "planted", count, "--yes"];
        let run = scene.refuses(args, exit, "no marketplace of that name");
        assert!(!run.text().contains("planted"));
    }
    let yes = |name, count| ["reserve", name, count, "--yes"];
    scene.refuses(&yes("epsilon", "1"), Exit::NotBuilt, "Epsilon");
    scene.refuses(&yes("epsilon", "0"), Exit::Ok, "No GPU is kept for Epsilon");
    scene.refuses(&yes("gamma", "1"), Exit::Attention, "Gamma");
    scene.refuses(
        &yes("beta", "5"),
        Exit::Attention,
        "this machine has 4 GPUs",
    );
    let run = scene.refuses(
        &yes("beta", "4"),
        Exit::Attention,
        "3 of this machine's 4 GPUs",
    );
    run.says("a renter of Alpha has GPU 3 (GPU-00000003)");
    run.says("`hostmux reserve beta 3` keeps as many as there are");
    scene.machine.start_process(&scene.gpu(0));
    scene.tick();
    let run = scene.refuses(
        &yes("beta", "3"),
        Exit::Attention,
        "2 of this machine's 4 GPUs",
    );
    run.says("on GPU 0 (GPU-00000000) something still runs that nobody holds it for");
    scene.machine.stop_process(&scene.gpu(0));
    scene.tick();
    let no_yes = "nobody is at a terminal to say yes to the plan";
    scene.refuses(&["reserve", "beta", "1"], Exit::Attention, no_yes);
    scene.host.set_locked(true);
    let locked = "a setup, repair or uninstall is running";
    scene.refuses(&yes("beta", "1"), Exit::Attention, locked);
    scene.host.set_locked(false);

    // One that was made by hand on two GPUs is not split.
    let two = HoldRequest {
        kind: Kind::Standing,
        marketplace: Some(name("beta")),
        ..scene.request("by-hand", &[0, 1])
    };
    let made = scene.coordinator().create_hold(&Caller::Host, &two);
    let id = made.expect("a hold").id;
    let run = scene.refuses(&yes("beta", "1"), Exit::Attention, "by one hold");
    run.says(&id);
    scene.refuses(&yes("beta", "2"), Exit::Ok, "2 GPUs are already kept");
    scene.keeps("beta", "0");
    assert_eq!(scene.kept("beta"), NONE);

    // The coordinator cannot say who has a GPU.
    scene.machine.set_broken(true);
    scene.tick();
    let run = scene.refuses(&yes("beta", "1"), Exit::Failed, "cannot read the GPUs");
    assert!(!run.text().contains("The plan"));
    scene.host.become_user();
    let run = scene.run(&yes("beta", "1"));
    assert_ne!(run.exit, Exit::Ok);
    assert_eq!(scene.kept("beta"), NONE);
}

#[test]
fn a_coordinator_that_is_down_or_silent_is_not_started() {
    let yes = &["reserve", "beta", "1", "--yes"];
    for end in [&["reserve", "beta", "0", "--yes"], yes] {
        let scene = Scene::busy(Scope::Gpu);
        scene.host.set_coordinator(None);
        scene.refuses(end, Exit::Failed, "nobody is at its socket");
        scene
            .host
            .set_coordinator(Some(Arc::new(|_, _, _| Ok((500, json!({}))))));
        scene.refuses(end, Exit::Failed, "status 500");
        scene.host.set_coordinator(None);
        scene.host.change(|content| {
            let service = content.services.get_mut("hostmux").expect("the service");
            service.is_active = false;
        });
        scene.refuses(end, Exit::Attention, "`systemctl start hostmux` starts it");
        // systemd is starting it again after a crash.
        scene.host.change(|content| {
            let service = content.services.get_mut("hostmux").expect("the service");
            service.is_changing = true;
        });
        let says = "systemd is starting it again by itself";
        let run = scene.refuses(end, Exit::Attention, says);
        assert!(!run.text().contains("systemctl start"), "{}", run.text());
    }

    // One that is not in the settings, or that the coordinator has not read there.
    let scene = Scene::busy(Scope::Gpu);
    let settings = "/etc/hostmux/coordinator.json";
    let with = scene.host.text(settings).expect("settings");
    let mut without: Value = serde_json::from_str(&with).expect("JSON");
    without["cooperating"] = json!([]);
    scene.host.put(settings, &without.to_string());
    scene.refuses(yes, Exit::Attention, "`hostmux add beta` connects it");
    scene.host.put(settings, &with);
    let real = scene.coordinator();
    scene
        .host
        .set_coordinator(Some(Arc::new(move |_, path, _| match path {
            "/v1/report" => {
                let mut report = json!(real.report());
                report["marketplaces"] = json!([{ "marketplace": "alpha" }]);
                Ok((200, report))
            }
            _ => Err(Silence::Unclear("not asked".to_owned())),
        })));
    let says = "the coordinator has not read yet that Beta is connected";
    scene.refuses(yes, Exit::Attention, says);
}

/// The yes is to the plan that was shown.
#[test]
fn a_gpu_that_goes_while_the_plan_is_read_is_not_taken_for_another() {
    let scene = Scene::new(2, Scope::Gpu);
    let (alpha, gpu, there) = (scene.alpha.clone(), scene.gpu(0), scene.coordinator());
    let person = Typist {
        is_there: true,
        lines: ["yes".to_owned()].into(),
        meanwhile: Some(Box::new(move || {
            assert!(alpha.rent(&gpu, Class::OnDemand));
            there.tick();
        })),
        ..Typist::default()
    };
    let run = scene.with(&["reserve", "beta", "1"], person);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("somebody came or went on these GPUs meanwhile");
    assert_eq!(scene.book().holds, []);

    // Between the last look and the call the coordinator sees it itself.
    let scene = Scene::new(2, Scope::Gpu);
    let (alpha, gpu) = (scene.alpha.clone(), scene.gpu(0));
    scene.alpha.before_next_block(move |_| {
        assert!(alpha.rent(&gpu, Class::OnDemand));
    });
    let run = scene.run(&["reserve", "beta", "2", "--yes"]);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("the coordinator refused it for GPU 0 (GPU-00000000)");
    run.says("a requested GPU is held");
    assert_eq!(scene.book().holds, []);
}

/// The coordinator refuses as it does an agent. What was made before stays, and the same
/// command goes on.
#[test]
fn one_that_is_refused_on_the_way_goes_on_later() {
    let scene = Scene::new(3, Scope::Gpu);
    let alpha = scene.alpha.clone();
    alpha.after_next_block(|market| {
        market.fault(|faults| faults.block = Some(AdapterError::Failed("so".to_owned())));
    });
    let run = scene.run(&["reserve", "beta", "2", "--yes"]);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("GPU 0 (GPU-00000000) is kept for Beta");
    run.says("the coordinator refused it for GPU 1 (GPU-00000001)");
    run.says("`hostmux reserve beta 2` goes on with it, and nothing is done twice");
    assert_eq!(scene.kept("beta"), [0]);
    alpha.fault(|faults| faults.block = None);
    scene.tick();
    let run = scene.keeps("beta", "2");
    run.says("Stays kept for Beta: GPU 0 (GPU-00000000)");
    assert_eq!(scene.kept("beta"), [0, 1]);

    // After a rehearsal that failed it keeps nothing, and ending works.
    let mut book = scene.book();
    book.sharing.state = Proof::Failed;
    scene
        .host
        .put(BOOK, &serde_json::to_string(&book).expect("JSON"));
    scene.starts();
    let run = scene.run(&["reserve", "beta", "3", "--yes"]);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("the last rehearsal failed");
    scene.keeps("beta", "0");
    assert_eq!(scene.book().holds, []);
}

/// A kept GPU that has gone from the machine counts for nothing, and its hold ends first.
#[test]
fn a_gpu_that_goes_is_made_up_for() {
    let scene = Scene::new(3, Scope::Gpu);
    scene.keeps("beta", "2");
    let gone = scene.gpu(0);
    scene.machine.lose_gpu(&gone);
    scene.tick();
    let run = scene.keeps("beta", "2");
    run.says("GPU-00000000, which is not in the machine any more");
    run.says("Stays kept for Beta: GPU 1");
    assert_eq!(scene.kept("beta"), [1, 2]);
    let calls = scene.host.calls();
    assert_eq!(
        calls[calls.len() - 2..],
        ["ask for release", "ask for holds"]
    );
}

/// What each GPU that is kept for Beta has on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum On {
    Nobody,
    /// A renter whom Beta's agent brought.
    Own,
    /// A renter of Alpha's, who came through a block.
    Other,
}

/// With a smaller number the GPU goes first that is worth the least to the marketplace: one
/// that somebody else's renter has, then a free one, and one with its own renter last.
#[test]
fn a_smaller_number_gives_back_what_is_worth_the_least() {
    use On::{Nobody, Other, Own};
    let cases: [(&[On], &str, &[usize]); 11] = [
        (&[Other, Nobody], "1", &[1]),
        (&[Nobody, Other], "1", &[0]),
        (&[Own, Other], "1", &[0]),
        (&[Other, Own], "1", &[1]),
        (&[Nobody, Own], "1", &[1]),
        (&[Nobody, Nobody], "1", &[0]),
        (&[Own, Own], "1", &[0]),
        (&[Nobody, Own, Own], "2", &[1, 2]),
        (&[Own, Other, Own], "2", &[0, 2]),
        (&[Other, Nobody, Own], "2", &[1, 2]),
        (&[Other, Nobody, Own], "1", &[2]),
    ];
    for (on, count, stays) in cases {
        let when = format!("{on:?} to {count}");
        let scene = Scene::new(3, Scope::Gpu);
        scene.keeps("beta", &on.len().to_string());
        for (at, on) in on.iter().enumerate() {
            match on {
                Nobody => {}
                Own => assert!(scene.beta_gets(&format!("lease-{at}"), at)),
                Other => scene
                    .alpha
                    .rent_through_a_block(&scene.gpu(at), Class::OnDemand),
            }
        }
        scene.tick();
        let run = scene.keeps("beta", count);
        assert_eq!(scene.kept("beta"), stays, "{when}: {}", run.text());
        // Nobody goes for it.
        let rented = on.iter().filter(|it| **it == Other).count();
        assert_eq!(scene.alpha.rentals().len(), rented, "{when}");
    }
}

/// What is said of a GPU that is given back names the renter who has it.
#[test]
fn whose_renter_stays_is_said() {
    let scene = Scene::new(3, Scope::Gpu);
    scene.keeps("beta", "3");
    assert!(scene.beta_gets("lease", 0));
    scene
        .alpha
        .rent_through_a_block(&scene.gpu(1), Class::OnDemand);
    scene.tick();
    let run = scene.keeps("beta", "0");
    let ends = "Not kept for Beta any more: GPU";
    run.says(&format!(
        "{ends} 0 (GPU-00000000). A renter of Beta's has it and stays on it."
    ));
    run.says(&format!(
        "{ends} 1 (GPU-00000001). A renter of Alpha's has it and stays on it."
    ));
    run.says(&format!("{ends} 2 (GPU-00000002)."));

    // The same for one whose renters hostmux sees by itself.
    let scene = Scene::new(2, Scope::Gpu);
    scene.keeps("alpha", "2");
    scene
        .alpha
        .rent_through_a_block(&scene.gpu(1), Class::OnDemand);
    scene.tick();
    scene.keeps("alpha", "1");
    assert_eq!(scene.kept("alpha"), [1]);
    let run = scene.keeps("alpha", "0");
    run.says("A renter of Alpha's has it and stays on it");
}

/// One hold with two GPUs goes by the best of them.
#[test]
fn a_hold_with_an_own_renter_on_one_of_two_gpus_is_kept() {
    for other in [0, 1] {
        let scene = Scene::new(4, Scope::Gpu);
        let two = HoldRequest {
            kind: Kind::Standing,
            marketplace: Some(name("beta")),
            ..scene.request("by-hand", &[0, 1])
        };
        let made = scene.coordinator().create_hold(&Caller::Host, &two);
        assert!(made.is_ok());
        scene.tick();
        scene.keeps("beta", "4");
        assert!(scene.beta_gets("lease", 1 - other));
        scene
            .alpha
            .rent_through_a_block(&scene.gpu(other), Class::OnDemand);
        scene.tick();
        scene.keeps("beta", "2");
        assert_eq!(scene.kept("beta"), [0, 1], "{other}");
    }
}

/// A GPU on which two renters are is no GPU to keep, although one of them is the keeper's.
#[test]
fn a_gpu_that_is_booked_twice_is_not_kept() {
    let scene = Scene::new(2, Scope::Gpu);
    assert!(scene.beta_gets("lease", 0));
    scene
        .alpha
        .rent_through_a_block(&scene.gpu(0), Class::OnDemand);
    scene.tick();
    let gpu = json!(scene.coordinator().report())["gpus"][0].clone();
    assert_eq!(
        (&gpu["holder"], &gpu["rented"]),
        (&json!("beta"), &json!(true))
    );
    let run = scene.keeps("beta", "1");
    run.says("Kept for Beta: GPU 1 (GPU-00000001), which is free");
    assert_eq!(scene.kept("beta"), [1]);
    let two = &["reserve", "beta", "2", "--yes"];
    scene.refuses(two, Exit::Attention, "1 of this machine's 2 GPUs");

    // Nor is one that could be such a GPU.
    let scene = Scene::new(3, Scope::Machine);
    let gpus = [0, 1, 2].map(|at| scene.gpu(at));
    scene.alpha.keep_quiet(&gpus.iter().cloned().collect());
    for at in [0, 1] {
        assert!(scene.beta_gets(&format!("lease-{at}"), at));
    }
    for gpu in &gpus[..2] {
        scene.alpha.rent_through_a_block(gpu, Class::OnDemand);
    }
    scene.tick();
    let report = scene.coordinator().report();
    assert_eq!(report.double_bookings, []);
    assert_eq!(report.too_many_rented[0].gpus.len(), 2);
    let one = &["reserve", "beta", "1", "--yes"];
    scene.refuses(one, Exit::Attention, "0 of this machine's 3 GPUs");
}

/// While the coordinator makes the blocks for such a hold, it is neither kept nor free.
#[test]
fn one_that_is_being_made_is_waited_for() {
    let scene = Scene::new(2, Scope::Gpu);
    let real = scene.coordinator();
    let seen = Arc::new(Mutex::new(None));
    let (there, sees) = (real.clone(), seen.clone());
    scene.alpha.before_next_block(move |_| {
        *sees.lock().unwrap() = Some(json!(there.report()));
    });
    scene.keeps("beta", "1");
    let meanwhile = seen.lock().unwrap().take().expect("a block was made");
    assert_eq!(meanwhile["gpus"][0]["holds"][0]["phase"], "pending");
    scene
        .host
        .set_coordinator(Some(Arc::new(move |_, path, _| match path {
            "/v1/report" => Ok((200, meanwhile.clone())),
            _ => Err(Silence::Unclear("not asked".to_owned())),
        })));
    for count in ["0", "1", "2"] {
        let args = &["reserve", "beta", count, "--yes"];
        let says = "the coordinator is still working on such a request. Look again in a moment";
        scene.refuses(args, Exit::Attention, says);
    }
    // It is nothing to Alpha's.
    let args = &["reserve", "alpha", "0", "--yes"];
    scene.refuses(args, Exit::Ok, "No GPU is kept for Alpha");
}

/// A hold on a GPU that has gone stays if nothing is done. Every refusal says so, and the
/// command that it names ends that hold and nothing else.
#[test]
fn a_refusal_names_the_hold_on_a_gpu_that_has_gone() {
    /// GPUs, how many are kept, which go, which Alpha's renters have, and the number asked for.
    type Case = (u32, usize, &'static [usize], &'static [usize], &'static str);
    let cases: [(Case, &str, &str); 5] = [
        (
            (2, 1, &[0], &[1], "1"),
            "a renter of Alpha has GPU 1",
            "GPU-00000000 is still kept",
        ),
        (
            (4, 2, &[0], &[2], "3"),
            "`hostmux reserve beta 2` keeps as many as there are",
            "GPU-00000000 is still kept",
        ),
        (
            (3, 2, &[0, 1], &[2], "1"),
            "a renter of Alpha has GPU 2",
            "GPU-00000000 and GPU-00000001 are still kept",
        ),
        (
            (2, 2, &[0], &[], "2"),
            "this machine has 1 GPU",
            "GPU-00000000 is still kept",
        ),
        ((2, 1, &[], &[1], "2"), "a renter of Alpha has GPU 1", ""),
    ];
    for ((gpus, kept, gone, rented, count), why, says) in cases {
        let when = format!("{gpus} {kept} {gone:?} {rented:?} {count}");
        let scene = Scene::new(gpus, Scope::Gpu);
        scene.keeps("beta", &kept.to_string());
        for at in rented {
            assert!(scene.alpha.rent(&scene.gpu(*at), Class::OnDemand), "{when}");
        }
        // Their numbers change as soon as one has gone.
        let going: Vec<GpuId> = gone.iter().map(|at| scene.gpu(*at)).collect();
        for gpu in &going {
            scene.machine.lose_gpu(gpu);
        }
        scene.tick();
        let args = &["reserve", "beta", count, "--yes"];
        let run = scene.refuses(args, Exit::Attention, why);
        if gone.is_empty() {
            assert!(!run.text().contains("still kept"), "{when}: {}", run.text());
            continue;
        }
        run.says(says);
        let left: Vec<usize> = (0..kept).filter(|at| !gone.contains(at)).collect();
        let what = match gone.len() {
            1 => "that hold",
            _ => "those holds",
        };
        run.says(&format!(
            "`hostmux reserve beta {}` ends {what} and changes nothing else",
            left.len()
        ));
        scene.keeps("beta", &left.len().to_string());
        assert_eq!(scene.kept("beta"), left, "{when}");
        assert_eq!(scene.alpha.rentals().len(), rented.len(), "{when}");
    }

    // The refusal to split a hold says it too.
    let scene = Scene::new(4, Scope::Gpu);
    scene.keeps("beta", "1");
    let two = HoldRequest {
        kind: Kind::Standing,
        marketplace: Some(name("beta")),
        ..scene.request("by-hand", &[1, 2])
    };
    let made = scene.coordinator().create_hold(&Caller::Host, &two);
    assert!(made.is_ok());
    scene.machine.lose_gpu(&scene.gpu(0));
    scene.tick();
    let args = &["reserve", "beta", "1", "--yes"];
    let run = scene.refuses(args, Exit::Attention, "by one hold, which is not split");
    run.says("`hostmux reserve beta 2` ends that hold and changes nothing else");
    scene.keeps("beta", "2");
    assert_eq!(scene.kept("beta"), [1, 2]);
}

/// How the machine is before one of the commands that are cut off: one GPU is kept that has
/// gone, one is kept, one has Beta's own renter and two are free.
fn before_a_cut() -> Scene {
    let scene = Scene::new(5, Scope::Gpu);
    scene.keeps("beta", "2");
    assert!(scene.beta_gets("lease", 2));
    scene.machine.lose_gpu(&scene.gpu(0));
    scene.tick();
    // The calls and the reads are counted from here.
    scene.host.restart();
    scene
}

/// Every call is cut off in every way. What is there then is some of what was asked for and
/// nothing else, the same command goes on, and nothing of it outlives its end.
#[test]
fn one_that_is_cut_off_anywhere_goes_on_and_can_be_ended() {
    for (count, expected) in [("3", vec![1, 2, 3]), ("0", vec![])] {
        let args = &["reserve", "beta", count, "--yes"];
        let clean = before_a_cut();
        assert_eq!(clean.run(args).exit, Exit::Ok);
        let calls = clean.host.calls().len();
        assert_eq!(calls, if count == "3" { 3 } else { 2 });
        for call in 0..calls {
            for fault in FAULTS {
                let when = format!("{args:?}, call {call}, {fault:?}");
                let scene = before_a_cut();
                scene.host.set_fault(call, fault);
                let run = scene.run(args);
                assert_eq!(run.exit, Exit::Failed, "{when}: {}", run.text());
                run.says("cannot be told");
                assert!(!run.text().contains("Nothing was changed"), "{when}");
                let kept = scene.kept("beta");
                let may_be = |gpu: &usize| [0, 1].contains(gpu) || expected.contains(gpu);
                assert!(kept.iter().all(may_be), "{when}: {kept:?}");
                let was_done = matches!(fault, Fault::FailsAfter | Fault::EndsAfter);
                let done = call + usize::from(was_done);
                let made = kept.iter().filter(|gpu| **gpu > 1).count();
                assert_eq!(kept.contains(&0), done == 0, "{when}: {kept:?}");
                if count == "3" {
                    assert_eq!(made, done.saturating_sub(1), "{when}: {kept:?}");
                }

                scene.host.restart();
                scene.starts();
                scene.keeps("beta", count);
                assert_eq!(scene.kept("beta"), expected, "{when}");
                let holds = scene.standing("beta").len();
                assert_eq!(holds, expected.len(), "{when}: one hold for each");
                scene.keeps("beta", "0");
                assert_eq!(scene.kept("beta"), NONE, "{when}");
                assert_eq!(scene.book().holds.len(), 1, "{when}: the lease stays");
            }
        }
    }
}

/// No read that fails is taken for an answer: what is said to be done is done, and what is not
/// done is not said to be.
#[test]
fn a_read_that_fails_keeps_and_ends_nothing_by_itself() {
    for (count, expected) in [("3", vec![1, 2, 3]), ("0", vec![])] {
        let args = &["reserve", "beta", count, "--yes"];
        let clean = before_a_cut();
        assert_eq!(clean.run(args).exit, Exit::Ok);
        let reads = clean.host.reads();
        assert!(reads > 4, "{reads}");
        for read in 0..reads {
            let when = format!("{args:?}, read {read}");
            let scene = before_a_cut();
            scene.host.set_silent_read(read);
            let run = scene.run(args);
            match run.exit {
                Exit::Ok => assert_eq!(scene.kept("beta"), expected, "{when}"),
                _ => {
                    assert_eq!(scene.kept("beta"), [0, 1], "{when}: {}", run.text());
                    run.says("Nothing was changed");
                }
            }
            scene.host.restart();
            scene.keeps("beta", count);
            assert_eq!(scene.kept("beta"), expected, "{when}");
        }
    }
}

#[test]
fn every_other_command_knows_a_kept_gpu_from_a_rented_one() {
    let scene = Scene::new(3, Scope::Gpu);
    scene.keeps("beta", "1");
    scene.refuses(
        &["remove", "beta", "--yes"],
        Exit::Attention,
        "GPU-00000000 is kept for Beta, since",
    );
    let run = scene.refuses(
        UNINSTALL,
        Exit::Attention,
        "GPU-00000000 is kept for beta since",
    );
    run.says("`hostmux reserve beta 0` ends");

    // Setup is told that Beta is not wanted any more, and it has a GPU kept.
    let answers = ANSWERS.replace("  beta:\n    listing: later\n", "");
    scene.host.put("/answers", &answers);
    let run = scene.run(SETUP);
    let left =
        "1 GPU is kept for Beta, which is not connected, so no marketplace gets a renter there";
    run.says("1 GPU is kept for Beta, which is not connected after this");
    scene.host.restart();
    scene.run(&["status"]).says(left);
    let repair = scene.run(&["repair", "--dry-run"]);
    repair.says(left);
    assert_eq!(repair.exit, Exit::Attention, "{}", repair.text());
    let run = scene.run(&["reserve", "beta", "1", "--yes"]);
    run.says("`hostmux add beta` connects it");
    scene.keeps("beta", "0");
    let status = scene.run(&["status"]);
    assert!(!status.text().contains(left), "{}", status.text());

    // With nothing kept the uninstall leaves nothing.
    scene.host.put("/answers", ANSWERS);
    assert_eq!(scene.run(SETUP).exit, Exit::Ok);
    scene.host.restart();
    let run = scene.run(UNINSTALL);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    let fresh = support::host();
    fresh.put("/answers", ANSWERS);
    for host in [&fresh, &scene.host] {
        host.change(|content| {
            content
                .items
                .retain(|path, _| !path.starts_with("/var/lib/hostmux"))
        });
    }
    assert_same(&scene.host.content(), &fresh.content(), "uninstalled");
}

/// A kept GPU has no renter who could be booked twice, so one yes is enough.
#[test]
fn release_ends_one_with_its_own_words() {
    let scene = Scene::new(2, Scope::Gpu);
    scene.keeps("beta", "2");
    let busy = [scene.gpu(1)].into();
    scene.host.set_on_gpus(busy, Vec::new());
    let id = scene.standing("beta")[1].id.clone();
    let run = scene.typing(&["release", &id], &["yes"]);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    run.says("kept for Beta");
    run.says("It keeps these GPUs for that marketplace");
    assert!(!run.text().contains("double-booked"), "{}", run.text());
    assert_eq!(scene.kept("beta"), [0]);
}

#[test]
fn a_damaged_file_says_what_was_kept() {
    let scene = Scene::new(2, Scope::Gpu);
    scene.keeps("beta", "1");
    let mut book: Value =
        serde_json::from_str(&scene.host.text(BOOK).expect("holds")).expect("JSON");
    book["counts"] = json!("damaged");
    scene.host.put(BOOK, &book.to_string());
    scene.host.change(|content| {
        let service = content.services.get_mut("hostmux").expect("the service");
        service.is_active = false;
    });
    let run = scene.run(&["repair", "--lost-holds", "--dry-run"]);
    run.says("GPU-00000000 is kept for beta since");
    run.says("It stays so");
    let is_lost = "GPUs that were kept for a marketplace are not kept any more";
    assert!(!run.text().contains(is_lost), "{}", run.text());
    // Nothing says it once the file is gone.
    scene
        .host
        .change(|content| drop(content.items.remove(BOOK)));
    let run = scene.run(&["repair", "--lost-holds", "--dry-run"]);
    run.says(is_lost);
}
