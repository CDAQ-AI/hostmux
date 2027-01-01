//! The rehearsal: `verify --rehearse` and the end of a setup, against the real
//! coordinator behind its real socket, with the adapter for Vast before a double.
//! The machine that setup sees is simulated. The socket is in the test's own
//! directory.

#![cfg(feature = "vast")]

#[path = "support/page.rs"]
#[allow(dead_code)]
mod page;
#[path = "support/setup.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/temp.rs"]
mod temp;
#[path = "../tools/vastdouble/mod.rs"]
#[allow(dead_code)]
mod vastdouble;
#[path = "support/world.rs"]
#[allow(dead_code)]
mod world;

use std::collections::BTreeMap;
use std::io;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use hostmux::Exit;
use hostmux::adapter::vast::{Key, Pace, Parts, Vast};
use hostmux::clock::{Clock, ManualClock};
use hostmux::coordinator::book::{Book, Evidence, Kind, Proof, Storage, read_book};
use hostmux::coordinator::{self, Caller, Coordinator, HoldRequest, Priority, TICK};
use hostmux::digest::sha256;
use hostmux::engine::simulated::{Fault, Item, SimulatedHost};
use hostmux::local::{self, Limits, Server as Door, client};
use hostmux::machine::Gpu;
use hostmux::names::{Class, Reference};
use hostmux::recipe::vast::{KEY_FILE, NUMBER_FILE, VastRecipe};
use hostmux::recipe::{Kit, list};
use serde_json::{Value, json};
use support::{Run, Typist, UNINSTALL, run_at};
use temp::TempDir;
use vastdouble::{Double, KEY, MACHINE, SETUP_KEY, Server};
use world::{Heard, name};

const HOLDS: &str = "/var/lib/hostmux/holds.json";
const REHEARSE: &[&str] = &["verify", "--rehearse"];
/// The calls that change something: one that takes a GPU, one that returns it, and one
/// that says that it passed.
const CALLS: usize = 3;

/// Asks the coordinator, as the host.
type Ask<'a> = &'a dyn Fn(&str, &str, Option<&Value>) -> (u16, Value);
type Step = Box<dyn FnOnce(Ask<'_>) + Send>;
/// How a request ends, how many of them are left until then, and what happens.
type Due = (&'static str, usize, Step);

/// The coordinator's file, on the machine that setup sees.
struct Kept(SimulatedHost);

impl Storage for Kept {
    fn save(&self, book: &Book) -> io::Result<()> {
        let text = serde_json::to_string(book)?;
        self.0.put(HOLDS, &text);
        Ok(())
    }
}

struct Scene {
    host: SimulatedHost,
    vast: Server,
    clock: Arc<ManualClock>,
    directory: TempDir,
    /// What happens right before the n-th request that ends with these words.
    before: Arc<Mutex<Vec<Due>>>,
    /// The coordinator, once it was asked for the first time.
    there: Arc<Mutex<Option<Arc<Coordinator>>>>,
    is_over: Arc<AtomicBool>,
}

/// The coordinator holds its connections to the double, and the server at its socket and this scene
/// hold the coordinator. Unless both let go, a scene keeps its files open until the process ends,
/// and Linux gives a process 1024 by default.
impl Drop for Scene {
    fn drop(&mut self) {
        self.before
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        self.there
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        self.is_over.store(true, Ordering::SeqCst);
        // The server waits for a connection. If it never began, there is none.
        let _ = UnixStream::connect(self.directory.path().join("s"));
    }
}

impl Scene {
    /// Vast lists the machine, and nothing of hostmux's is there yet.
    fn new(answers: &str) -> Self {
        Self::of(2, answers)
    }

    fn of(gpus: u32, answers: &str) -> Self {
        let clock = Arc::new(ManualClock::default());
        let vast = Server::start(gpus, clock.clone());
        vast.list_with(json!({
            "price_gpu": 0.5, "price_min_bid": 0.2, "end_date": 1_790_000_000
        }));
        let host = SimulatedHost::ready();
        let gpu = |index| Gpu {
            id: Double::gpu(index),
            index,
            name: "Simulated GPU".to_owned(),
        };
        host.set_gpus((0..gpus).map(gpu).collect());
        host.change(|content| {
            let directory = Item::Directory(0o755, 0, 0);
            let path = "/var/lib/vastai_kaalia".to_owned();
            content.items.insert(path, directory);
        });
        host.put(NUMBER_FILE, &format!("{MACHINE}\n"));
        host.put("/keys/coordinator", KEY);
        host.put("/keys/setup", SETUP_KEY);
        host.change(|content| {
            for path in ["/keys/coordinator", "/keys/setup"] {
                if let Some(Item::File(file)) = content.items.get_mut(path) {
                    file.mode = 0o600;
                }
            }
        });
        let text = format!(
            "format: 1\nmarketplaces:\n  vast:\n    listing: keep\n    keys:\n      \
             coordinator: {{ file: /keys/coordinator }}\n      setup: {{ file: /keys/setup }}\n\
             accept_risks: [vast-dedicated-machines, vast-reliability]\n{answers}"
        );
        host.put("/answers", &text);
        let scene = Self {
            host,
            vast,
            clock,
            directory: TempDir::new(),
            before: Arc::default(),
            there: Arc::default(),
            is_over: Arc::default(),
        };
        scene.starts();
        scene
    }

    /// A machine that is set up, with its coordinator.
    fn ready() -> Self {
        Self::ready_with(2)
    }

    fn ready_with(gpus: u32) -> Self {
        let scene = Self::of(gpus, "");
        let run = scene.run(support::SETUP);
        assert_eq!(run.exit, Exit::Ok, "{}", run.text());
        scene
    }

    /// Has the coordinator there from the first time that it is asked, as systemd
    /// started it by then. It is asked over a real socket.
    fn starts(&self) {
        let socket: PathBuf = self.directory.path().join("s");
        let parts = Mutex::new(Some(self.parts()));
        let slot = self.there.clone();
        let host = self.host.clone();
        let clock = self.clock.clone();
        let before = self.before.clone();
        let is_over = self.is_over.clone();
        self.host
            .set_coordinator(Some(Arc::new(move |method, path, body| {
                let mut there = slot.lock().unwrap();
                if there.is_none() {
                    let parts = parts.lock().unwrap().take().expect("it starts once");
                    let book = host.text(HOLDS).unwrap_or_default();
                    let book = read_book(book.as_bytes()).unwrap_or_default();
                    let coordinator = Arc::new(Coordinator::start(parts, book));
                    let listener = local::bind(&socket).expect("a socket");
                    let user = nix::unistd::geteuid().as_raw();
                    let callers = BTreeMap::from([(user, Caller::Host)]);
                    let door = Door::new(coordinator.clone(), callers, Limits::default());
                    let is_over = is_over.clone();
                    let serve = move || {
                        door.serve_until(&listener, &|| is_over.load(Ordering::SeqCst));
                    };
                    hostmux::threads::start("test", serve).expect("a thread");
                    *there = Some(coordinator);
                }
                // It looks by itself now and then.
                clock.advance(TICK);
                let coordinator = there.as_ref().expect("it is there");
                coordinator.tick();
                let request = format!("{method} {path}");
                let mut due = Vec::new();
                before.lock().unwrap().retain_mut(|(words, left, step)| {
                    *left -= usize::from(request.ends_with(*words));
                    let is_due = *left == 0;
                    if is_due {
                        due.push(std::mem::replace(step, Box::new(|_| {})));
                    }
                    !is_due
                });
                for step in due {
                    step(&|method, path, body| {
                        client::ask(&socket, method, path, body).expect("an answer")
                    });
                    clock.advance(TICK);
                    coordinator.tick();
                }
                let mut answer = client::ask(&socket, method, path, body);
                if let (Ok((200, status)), "/v1/status") = (&mut answer, path) {
                    // It is this one after each start, and says what systemd's read last.
                    let read = host.settings_in_use();
                    status["settings_digest"] = json!(read.map(|it| sha256(it.as_bytes())));
                    // The one that asks here is in no settings.
                    status["other_marketplaces"] = json!(["vast"]);
                }
                answer
            })));
    }

    /// Has something happen right before the n-th request from now on that ends with
    /// these words.
    fn before(&self, words: &'static str, nth: usize, step: impl FnOnce(Ask<'_>) + Send + 'static) {
        self.before
            .lock()
            .unwrap()
            .push((words, nth, Box::new(step)));
    }

    fn parts(&self) -> coordinator::Parts {
        let vast = Vast::new(Parts {
            address: self.vast.address(),
            machine_id: MACHINE,
            key: Key::new(KEY).expect("a key"),
            machine: self.vast.machine(),
            clock: self.clock.clone(),
            pace: Pace::default(),
            proofs: None,
        });
        coordinator::Parts {
            machine: self.vast.machine(),
            adapters: vec![Arc::new(vast.expect("an adapter"))],
            cooperating: vec![name("another")],
            clock: self.clock.clone(),
            storage: Box::new(Kept(self.host.clone())),
            alerts: Arc::new(Heard::default()),
            priority: Priority::NeverDisplace,
            checks: Vec::new(),
            settings_digest: None,
        }
    }

    fn kit(&self) -> Kit {
        let text = include_str!("../marketplaces.yaml");
        let recipe = VastRecipe::new(&self.vast.address(), self.clock.clone(), Pace::default());
        let mut kit = Kit::new(
            list::read(text).expect("the list"),
            |_| true,
            vec![Box::new(recipe)],
        );
        kit.can_displace = false;
        kit
    }

    fn run(&self, args: &[&str]) -> Run {
        let nobody = Typist::default();
        run_at(&self.clock, &self.host, &self.kit(), args, nobody, true)
    }

    fn book(&self) -> Book {
        read_book(self.host.text(HOLDS).expect("a book").as_bytes()).expect("a book")
    }

    fn proof(&self) -> Proof {
        self.book().sharing.state
    }

    /// Nothing is held or blocked.
    #[track_caller]
    fn is_clear(&self, when: &str) {
        assert_eq!(self.book().holds, [], "{when}");
        assert_eq!(self.vast.own(MACHINE), [], "{when}");
    }

    fn creates(&self) -> usize {
        let log = self.vast.log();
        log.iter()
            .filter(|(_, path)| path.contains("/asks/"))
            .count()
    }
}

/// Otherwise the scenes of this file open more files than a process may have on Linux.
#[test]
fn a_scene_that_is_over_keeps_no_coordinator() {
    let scene = Scene::ready();
    assert_eq!(scene.run(REHEARSE).exit, Exit::Ok);
    let there = scene.there.lock().unwrap().as_ref().map(Arc::downgrade);
    let there = there.expect("it was asked");
    assert!(there.upgrade().is_some());
    drop(scene);
    // The server's thread lets go of it last.
    let limit = Instant::now() + Duration::from_secs(20);
    while there.upgrade().is_some() {
        assert!(Instant::now() < limit, "something holds it still");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn a_gpu_is_seen_to_leave_and_to_come_back() {
    let scene = Scene::ready();
    assert_eq!(scene.proof(), Proof::NotYetProven);
    assert_eq!(scene.creates(), 0);
    let run = scene.run(REHEARSE);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    // The way out is said before anything is taken.
    let text = run.text();
    let at = |what: &str| text.find(what).unwrap_or_else(|| panic!("{what}: {text}"));
    assert!(
        at("If this is cut off before the GPU is given back") < at("The coordinator holds the GPU")
    );
    assert!(at("has left Vast's offers, after") < at("is back in Vast's offers, after"));
    run.says("The rehearsal passed");
    run.says("Sharing: shown to work, at ");
    assert_eq!(scene.proof(), Proof::Proven);
    assert_eq!(scene.creates(), 1);
    scene.is_clear("passed");

    let run = scene.run(&["verify", "--json", "--rehearse"]);
    let answer: Value = serde_json::from_str(&run.out).expect("JSON alone");
    assert_eq!(run.exit, Exit::Ok, "{answer}");
    assert_eq!(answer["rehearsal"]["state"], "passed");
    let seen = &answer["rehearsal"]["marketplaces"][0];
    assert_eq!(seen["name"], "vast");
    assert!(seen["gone_after_s"].is_u64() && seen["back_after_s"].is_u64());
    assert_eq!(answer["sharing"]["state"], "proven");
    assert_eq!(answer["rehearsal_left_a_hold"], false);
    let told: Vec<&str> = run.err.split_whitespace().collect();
    let told = told.join(" ");
    assert!(told.contains("If this is cut off before the GPU is given back"));
}

/// Without a wish for one, there is none, and without a free GPU none either.
#[test]
fn none_is_made_unasked_or_without_a_free_gpu() {
    let scene = Scene::ready();
    let run = scene.run(&["verify"]);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    run.says("Sharing: not shown to work yet");
    let calls = scene.host.calls();
    assert!(!calls.contains(&"ask for holds".to_owned()), "{calls:?}");

    for slot in [0, 1] {
        scene.vast.rent(slot, Class::OnDemand).expect("a renter");
    }
    let run = scene.run(REHEARSE);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("The rehearsal is deferred");
    assert_eq!(scene.creates(), 0);
    assert_eq!(scene.proof(), Proof::NotYetProven);

    // One GPU is enough.
    scene.vast.finish(1);
    let run = scene.run(REHEARSE);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    assert_eq!(scene.vast.renters_of(0).len(), 1);
    scene.is_clear("beside a renter");

    // Where nothing is listed there is nothing to show.
    scene.vast.list(false);
    let run = scene.run(REHEARSE);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("Vast does not list this machine");
    assert_eq!(scene.creates(), 1);
}

/// A failed one refuses holds until one passes, and none refuses nothing.
#[test]
fn a_failed_one_refuses_holds_until_one_passes() {
    let scene = Scene::ready();
    scene.vast.fault(|faults| faults.ignores_blocks = true);
    let run = scene.run(REHEARSE);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("THE REHEARSAL FAILED");
    run.says("the coordinator refuses every marketplace's agent a GPU");
    assert_eq!(scene.proof(), Proof::Failed);
    scene.is_clear("a block that does nothing");
    let run = scene.run(&["verify"]);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("No marketplace's agent gets a GPU until one passes");

    // One that cannot tell leaves it so.
    scene.vast.fault(|faults| {
        faults.ignores_blocks = false;
        faults.hides_offers = true;
    });
    let run = scene.run(REHEARSE);
    assert_ne!(run.exit, Exit::Ok, "{}", run.text());
    assert_eq!(scene.proof(), Proof::Failed);

    scene.vast.fault(|faults| faults.hides_offers = false);
    let run = scene.run(REHEARSE);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    assert_eq!(scene.proof(), Proof::Proven);
}

/// A block that Vast does not take away is a failure, and the host learns of it.
#[test]
fn a_gpu_that_does_not_come_back_is_a_failure() {
    let scene = Scene::ready();
    scene.vast.fault(|faults| faults.keeps_instances = true);
    let run = scene.run(REHEARSE);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("does not offer it again");
    assert_eq!(scene.proof(), Proof::Failed);
    assert_eq!(scene.book().holds, []);
    // As long as it is there, the next one has nothing to look at.
    let run = scene.run(REHEARSE);
    run.says("deferred: blocks that hostmux made on Vast are not gone yet");

    scene.vast.fault(|faults| faults.keeps_instances = false);
    let run = scene.run(REHEARSE);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    scene.is_clear("it went after all");
}

/// Wherever it is cut off or an answer is lost, the host is told of what is left, and
/// the next one ends that before it begins.
#[test]
fn one_that_is_cut_off_leaves_nothing_that_the_next_does_not_end() {
    let faults = [
        Fault::FailsBefore,
        Fault::FailsAfter,
        Fault::EndsBefore,
        Fault::EndsWithin,
        Fault::EndsAfter,
    ];
    for call in 0..CALLS {
        for fault in faults {
            let when = format!("{fault:?} at {call}");
            let scene = Scene::ready();
            scene.host.restart();
            scene.host.set_fault(call, fault);
            let run = scene.run(REHEARSE);
            scene.host.restart();
            let is_left = !scene.book().holds.is_empty();
            if is_left {
                assert_ne!(run.exit, Exit::Ok, "{when}: {}", run.text());
                run.says("sudo hostmux verify --rehearse");
                let kinds = scene
                    .book()
                    .holds
                    .iter()
                    .map(|hold| hold.kind)
                    .collect::<Vec<_>>();
                assert_eq!(kinds, [Kind::Rehearsal], "{when}");
                let run = scene.run(&["verify"]);
                assert_eq!(run.exit, Exit::Attention, "{when}: {}", run.text());
                run.says("a rehearsal that was cut off");
                let run = scene.run(UNINSTALL);
                assert_eq!(run.exit, Exit::Attention, "{when}: {}", run.text());
                run.says("a rehearsal of hostmux's has");
                run.says("sudo hostmux verify --rehearse");
            }
            let run = scene.run(REHEARSE);
            assert_eq!(run.exit, Exit::Ok, "{when}: {}", run.text());
            assert_eq!(run.text().contains("was ended"), is_left, "{when}");
            assert_eq!(scene.proof(), Proof::Proven, "{when}");
            scene.is_clear(&when);
        }
    }
}

/// A coordinator that cannot be asked is not guessed at.
#[test]
fn without_the_coordinator_nothing_is_taken() {
    type Way = (fn(&SimulatedHost), &'static str, &'static str);
    let ways: [Way; 4] = [
        (|_| {}, "The coordinator runs. Run", "systemctl start"),
        (
            |host| stops(host, true),
            "systemd is starting it again by itself",
            "systemctl start",
        ),
        (
            |host| stops(host, false),
            "`systemctl start hostmux` starts it, and",
            "starting it again",
        ),
        (
            |host| host.break_down("systemctl"),
            "Whether the coordinator runs cannot be told",
            "starting it again",
        ),
    ];
    // It is gone from the first question on, or only when it is asked for the hold.
    for is_late in [false, true] {
        for (prepare, says, not) in ways {
            let scene = Scene::ready();
            let host = scene.host.clone();
            match is_late {
                false => {
                    host.set_coordinator(None);
                    prepare(&host);
                }
                // The last thing that it asks before the hold.
                true => scene.before("GET /v1/gpus", 2, move |_| {
                    host.set_coordinator(None);
                    prepare(&host);
                }),
            }
            let run = scene.run(REHEARSE);
            assert_eq!(run.exit, Exit::Failed, "{}", run.text());
            run.says(says);
            let text = run.text();
            let is_begun = text.contains("Taking GPU");
            assert_eq!((is_begun, scene.creates()), (is_late, 0), "{text}");
            let (_, told) = text.split_once("cannot be told: ").expect("it says so");
            let (told, _) = told.split_once("verify --rehearse`").expect("the way on");
            assert!(!told.contains(not), "{text}");
        }
    }
}

/// The coordinator ends, and systemd starts it again or not.
fn stops(host: &SimulatedHost, is_changing: bool) {
    host.change(|content| {
        let service = content.services.get_mut("hostmux").expect("the service");
        (service.is_active, service.is_changing) = (false, is_changing);
    });
}

/// Setup rehearses at its end if the answers say so, and once is enough.
#[test]
fn setup_rehearses_once_and_only_if_it_is_asked_to() {
    let scene = Scene::new("rehearse: true\n");
    let run = scene.run(support::SETUP);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    run.says("At the end, a rehearsal");
    run.says("The rehearsal passed");
    assert_eq!(scene.creates(), 1);
    assert_eq!(scene.proof(), Proof::Proven);
    let run = scene.run(support::SETUP);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    run.says("A rehearsal has passed already");
    assert_eq!(scene.creates(), 1);
    scene.is_clear("setup");

    // One that is deferred is no fault of the setup.
    let scene = Scene::new("rehearse: true\n");
    for slot in [0, 1] {
        scene.vast.rent(slot, Class::OnDemand).expect("a renter");
    }
    let run = scene.run(support::SETUP);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    run.says("The rehearsal is deferred");

    // One that fails is told, and what was set up stays.
    let scene = Scene::new("rehearse: true\n");
    scene.vast.fault(|faults| faults.ignores_blocks = true);
    let run = scene.run(support::SETUP);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("THE REHEARSAL FAILED");
}

/// The page says how a rehearsal ended, and never that sharing works if it was not seen.
#[test]
fn the_page_says_how_the_rehearsal_ended() {
    type Case = (fn(&Scene), &'static str, &'static str);
    let cases: [Case; 5] = [
        (|_| {}, "This machine is shared", "The rehearsal passed"),
        (
            |scene| {
                for slot in [0, 1] {
                    scene.vast.rent(slot, Class::OnDemand).expect("a renter");
                }
            },
            "This machine is set up",
            "The rehearsal is deferred",
        ),
        (
            |scene| scene.vast.fault(|faults| faults.ignores_blocks = true),
            "This machine is set up, and sharing does not work yet",
            "THE REHEARSAL FAILED",
        ),
        (
            |scene| {
                let host = scene.host.clone();
                scene.before("/v1/holds", 1, move |_| host.set_coordinator(None));
            },
            "This machine is set up, and whether sharing works is not told",
            "",
        ),
        (
            |scene| {
                let host = scene.host.clone();
                scene.before("POST /v1/holds", 1, move |_| {
                    host.set_coordinator(None);
                    host.change(|content| {
                        let service = content.services.get_mut("hostmux").expect("the service");
                        (service.is_active, service.is_changing) = (false, true);
                    });
                });
            },
            "This machine is set up, and whether sharing works is not told",
            "it ends that hold first. Before that: the coordinator does not run, so no GPU is \
             protected from a double booking. That is so now: systemd is starting it again by itself",
        ),
    ];
    for (prepare, headline, says) in cases {
        let scene = Scene::new("");
        prepare(&scene);
        let limits = page::limits();
        let page =
            page::Page::start_at(scene.clock.clone(), &scene.host, scene.kit(), true, limits);
        page.open();
        let form = page.form("/marketplaces", &[("of:vast", "yes")]);
        let has_to_ask = form.header("location") == Some("/keys");
        // Only a build that lists asks Vast with the key before the plan.
        if has_to_ask {
            page.goes_on("/keys", &[("key:vast:coordinator", KEY)], "/price");
        }
        page.goes_on("/price", &[("listing:vast", "keep")], "/last");
        page.goes_on("/last", &[("rehearse", "yes")], "/review");
        if !has_to_ask {
            assert_eq!(page.get("/review").header("location"), Some("/keys"));
            page.goes_on("/keys", &[("key:vast:coordinator", KEY)], "/review");
        }
        page.get("/review").says("At the end, a rehearsal");
        let end = page.does_it();
        assert_eq!(end.headline(), headline, "{}", end.whole_text());
        end.says(says);
        assert_eq!(scene.proof() == Proof::Proven, headline.ends_with("shared"));
        assert!(!page.said().contains(KEY));
    }
}

/// `add` rehearses too, after its own steps, and `remove` waits for a rehearsal that was cut off.
#[test]
fn an_added_marketplace_is_rehearsed_with_as_after_a_setup() {
    let scene = Scene::new("rehearse: true\n");
    let answers = scene.host.text("/answers").expect("the answers");
    scene.host.put("/answers", "format: 1\nmarketplaces: {}\n");
    let run = scene.run(support::SETUP);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    scene.host.put("/answers", &answers);
    let listing = scene.vast.listing();
    let run = scene.run(&["add", "vast", "--answers", "/answers", "--yes"]);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    run.says("The rehearsal passed");
    assert_eq!((scene.creates(), scene.proof()), (1, Proof::Proven));
    scene.is_clear("add");
    assert_eq!(scene.vast.listing(), listing);

    scene.host.set_fault(1, Fault::EndsBefore);
    scene.run(REHEARSE);
    scene.host.restart();
    assert_eq!(scene.book().holds.len(), 1, "it is cut off");
    let run = scene.run(&["remove", "vast", "--yes"]);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("`sudo hostmux verify --rehearse` ends it");
}

/// Nobody looked at what was offered during an ordinary hold. So setup offers the rehearsal
/// until one has passed, and never after that.
#[test]
fn a_hold_that_ended_well_does_not_take_the_place_of_a_rehearsal() {
    const OFFER: &str = "At the end, show that sharing works?";
    let asks = |scene: &Scene| {
        let lines = ["vast", "", "", "yes", "no"].map(str::to_owned);
        let person = Typist {
            is_there: true,
            lines: lines.into(),
            unseen: [KEY.to_owned()].into(),
            meanwhile: None,
        };
        let run = run_at(
            &scene.clock,
            &scene.host,
            &scene.kit(),
            &["setup"],
            person,
            true,
        );
        run.text().contains(OFFER)
    };
    let scene = Scene::ready();
    assert!(asks(&scene));
    // The coordinator is there from the first question on.
    let run = scene.run(&["status"]);
    run.says("Sharing: not shown to work yet");
    let rents = || {
        let coordinator = scene.there.lock().unwrap().clone().expect("it is there");
        let another = Caller::Marketplace(name("another"));
        let request = HoldRequest {
            gpus: [Double::gpu(0)].into(),
            disk_gb: 0,
            reference: Reference::try_from("beside").expect("a reference"),
            class: Class::OnDemand,
            kind: Kind::Renter,
            marketplace: None,
            wait: Duration::ZERO,
        };
        let hold = coordinator.create_hold(&another, &request).expect("a hold");
        let released = coordinator.release_hold(&another, &hold.id, None);
        released.expect("a release");
    };
    rents();
    let by = |scene: &Scene| scene.book().sharing.shown_by;
    assert_eq!(
        (scene.proof(), by(&scene)),
        (Proof::Proven, Some(Evidence::Hold))
    );
    scene
        .run(&["verify"])
        .says("a hold was granted and ended well");
    assert!(asks(&scene));

    let answers = scene.host.text("/answers").expect("the answers");
    scene
        .host
        .put("/answers", &format!("{answers}rehearse: true\n"));
    let before = scene.creates();
    let run = scene.run(support::SETUP);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    run.says("The rehearsal passed");
    assert_eq!(scene.creates(), before + 1);
    assert_eq!(by(&scene), Some(Evidence::Rehearsal));
    assert!(!asks(&scene));
    // An ordinary hold after it takes nothing away.
    rents();
    assert_eq!(by(&scene), Some(Evidence::Rehearsal));
}

/// Another marketplace's hold on a GPU.
fn takes(ask: Ask<'_>, slot: u32) -> String {
    let hold = json!({
        "gpus": [Double::gpu(slot)], "disk_gb": 0, "ref": "beside", "class": "on_demand",
        "standing": true, "marketplace": "another",
    });
    let (status, hold) = ask("POST", "/v1/holds", Some(&hold));
    assert_eq!(status, 201, "{hold}");
    hold["id"].as_str().expect("a hold").to_owned()
}

/// Has Vast go on offering what it says is blocked.
fn offers_all_the_same(vast: &Double) {
    vast.fault(|faults| faults.offer = Some(json!({ "rentable": true })));
}

/// Vast goes on offering the GPUs of interruptible renters, because an on-demand renter
/// would get them. So it never offers nothing, and no block is made for a look that
/// cannot tell.
#[test]
fn beside_an_interruptible_renter_it_is_not_begun() {
    for (fields, ignores) in [(json!({}), false), (json!({ "rental_type": null }), true)] {
        let scene = Scene::ready();
        let renter = scene.vast.rent(0, Class::Interruptible).expect("a renter");
        // One of whom Vast does not say what kind they are may be one.
        scene.vast.fault(|faults| {
            faults.fields.insert(renter, fields);
            faults.ignores_blocks = ignores;
        });
        let run = scene.run(REHEARSE);
        assert_eq!(run.exit, Exit::Attention, "{}", run.text());
        run.says("The rehearsal is deferred: interruptible renters have 1 of the GPUs on Vast");
        assert_eq!(scene.proof(), Proof::NotYetProven);
        assert_eq!(scene.creates(), 0);
        assert!(scene.vast.is_running(renter));
    }

    // One who comes while the GPU is taken, through a block that does nothing.
    let scene = Scene::ready();
    scene.vast.fault(|faults| faults.ignores_blocks = true);
    let vast = scene.vast.machine();
    scene.vast.before_create(move |_| {
        let next = vast.clone();
        vast.after_offers(move |_| {
            next.rent_through(1, Class::Interruptible);
        });
    });
    let run = scene.run(REHEARSE);
    assert_eq!(run.exit, Exit::Failed, "{}", run.text());
    run.says("somebody came, went or changed meanwhile");
    assert_eq!(scene.proof(), Proof::NotYetProven);
}

/// What else keeps a rehearsal from telling anything is said, and nothing is taken.
#[test]
fn what_stands_in_the_way_is_named() {
    let own = |scene: &Scene| {
        scene.vast.rent_to_host(MACHINE, &[1], None);
    };
    let least = |scene: &Scene| scene.vast.fault(|faults| faults.least_offer = 2);
    let nothing = |scene: &Scene| scene.vast.fault(|faults| faults.hides_offers = true);
    let hold = |scene: &Scene| scene.before("GET /v1/gpus", 1, |ask| drop(takes(ask, 1)));
    let count = |scene: &Scene| {
        let fewer = Some(json!({ "num_gpus": 1 }));
        scene.vast.fault(|faults| faults.machine = fewer);
    };
    type Prepare<'a> = &'a dyn Fn(&Scene);
    let cases: [(Prepare<'_>, &str); 5] = [
        (&own, "an instance of your own on Vast is on this machine"),
        (&least, "Vast offers no single GPU"),
        (
            &count,
            "Vast counts 1 GPUs on this machine, and the driver here 2",
        ),
        (
            &nothing,
            "Vast lists this machine and offers nothing of it now",
        ),
        (
            &hold,
            "GPUs of this machine are kept for another, so Vast has its free ones blocked",
        ),
    ];
    for (prepare, why) in cases {
        let scene = Scene::ready();
        prepare(&scene);
        let run = scene.run(REHEARSE);
        assert_eq!(run.exit, Exit::Attention, "{why}: {}", run.text());
        run.says(&format!("The rehearsal is deferred: {why}"));
        run.says("when that is over");
        assert_eq!(scene.proof(), Proof::NotYetProven, "{why}");
        let holds = scene.book().holds;
        let is_ours = |kind| kind == Kind::Rehearsal;
        assert!(!holds.iter().any(|hold| is_ours(hold.kind)), "{why}");
    }
}

/// A block that works for one GPU and not for another one is no block. Whatever Vast still
/// offers shows it, however small it is.
#[test]
fn a_block_that_works_for_some_gpus_fails() {
    for cut in [false, true] {
        let scene = Scene::ready_with(4);
        scene.vast.rent(0, Class::OnDemand).expect("a renter");
        scene.vast.fault(|faults| {
            faults.offers_are_cut = cut;
            faults.ignores_slots = vec![2];
        });
        let run = scene.run(REHEARSE);
        assert_eq!(run.exit, Exit::Attention, "{}", run.text());
        run.says("the GPU was held, and Vast still offered it");
        assert_eq!(scene.proof(), Proof::Failed);
    }
}

/// The host has Vast offer two GPUs or more from the moment of the block on. Then one is
/// offered no more, and a block that does nothing looks like one that works, until the
/// GPU is given back.
#[test]
fn a_least_offer_that_changes_is_not_taken_for_the_block() {
    let scene = Scene::ready_with(1);
    scene.vast.fault(|faults| faults.ignores_blocks = true);
    scene
        .vast
        .before_create(|vast| vast.fault(|faults| faults.least_offer = 2));
    let run = scene.run(REHEARSE);
    assert_eq!(run.exit, Exit::Failed, "{}", run.text());
    run.says("Vast does not offer it again as before");
    assert_eq!(scene.proof(), Proof::NotYetProven);
}

/// It was seen that the GPU left. Whether it came back cannot be told, so nothing is
/// written, whatever the state was.
#[test]
fn a_return_that_cannot_be_told_changes_nothing() {
    let faults: [fn(&mut vastdouble::Faults); 2] = [
        |faults| faults.has_no_searches = true,
        |faults| faults.hides_offers = true,
    ];
    for (fault, has_failed) in faults.into_iter().zip([false, true]) {
        let scene = Scene::ready();
        if has_failed {
            scene.vast.fault(|faults| faults.ignores_blocks = true);
            scene.run(REHEARSE);
            scene.vast.fault(|faults| faults.ignores_blocks = false);
            assert_eq!(scene.proof(), Proof::Failed);
        }
        let before = scene.book().sharing;
        let vast = scene.vast.machine();
        scene.before("/release", 1, move |_| vast.fault(fault));
        let run = scene.run(REHEARSE);
        assert_eq!(run.exit, Exit::Failed, "{}", run.text());
        run.says("How the rehearsal went cannot be told: the GPU was given back");
        assert_eq!(scene.book().sharing, before);
        scene.is_clear("it was given back");
    }
}

/// Who comes or goes between two looks changes what Vast offers, and says nothing of
/// the block.
#[test]
fn a_hold_that_comes_meanwhile_leaves_it_open() {
    for ignores in [false, true] {
        let scene = Scene::ready();
        scene.vast.fault(|faults| faults.ignores_blocks = ignores);
        scene.before("POST /v1/holds", 1, |ask| drop(takes(ask, 1)));
        let run = scene.run(REHEARSE);
        assert_eq!(run.exit, Exit::Failed, "{}", run.text());
        run.says("somebody came, went or changed meanwhile");
        assert_eq!(scene.proof(), Proof::NotYetProven);
        let kinds: Vec<Kind> = scene.book().holds.iter().map(|hold| hold.kind).collect();
        assert_eq!(kinds, [Kind::Standing], "the rehearsal's own was released");
    }
}

/// The one thing that a rehearsal is there to find: a block that Vast shows, and
/// offers behind it.
#[test]
fn a_gpu_that_is_blocked_and_still_offered_is_a_failure() {
    let scene = Scene::ready();
    let vast = scene.vast.machine();
    scene.before("POST /v1/holds", 1, move |_| offers_all_the_same(&vast));
    let run = scene.run(REHEARSE);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("THE REHEARSAL FAILED: the GPU was held, and Vast still offered it");
    run.says("the coordinator refuses every marketplace's agent a GPU");
    assert_eq!(scene.proof(), Proof::Failed);
    scene.is_clear("it was given back");
}

/// Someone else ends the hold and says that it passed, before the rehearsal says that it
/// failed. Then the coordinator hears nothing of it, and the host is not told that it did.
#[test]
fn a_failure_that_the_coordinator_did_not_take_down_is_said_as_that() {
    let scene = Scene::ready();
    let vast = scene.vast.machine();
    scene.before("POST /v1/holds", 1, move |_| offers_all_the_same(&vast));
    let vast = scene.vast.machine();
    scene.before("/release", 1, move |ask| {
        // It sees the GPU come back, so by itself it notes no failure.
        vast.fault(|faults| faults.offer = None);
        let (_, answer) = ask("GET", "/v1/gpus", None);
        let holds = answer["gpus"].as_array().expect("the GPUs").iter();
        for hold in holds.flat_map(|gpu| gpu["holds"].as_array().expect("holds")) {
            let id = hold["id"].as_str().expect("a hold");
            let passed = json!({ "outcome": "passed" });
            let (status, _) = ask("POST", &format!("/v1/holds/{id}/release"), Some(&passed));
            assert_eq!(status, 200);
        }
    });
    let run = scene.run(REHEARSE);
    assert_ne!(scene.proof(), Proof::Failed);
    assert_eq!(run.exit, Exit::Failed, "{}", run.text());
    run.says("The coordinator did not take that down, and goes on granting holds");
    assert!(!run.text().contains("From now on the coordinator refuses"));
}

/// Each try of a release can take ten minutes, so the host reads that it is tried again.
#[test]
fn a_release_that_is_tried_again_says_so() {
    let scene = Scene::ready();
    scene.host.restart();
    scene.host.set_fault(1, Fault::FailsBefore);
    let run = scene.run(REHEARSE);
    scene.host.restart();
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    run.says("Asking again, as try 2 of 3. The answer can take 10 minutes");
    scene.is_clear("the second try");
}

/// The coordinator goes away while its hold stands. The way out needs one that runs, and only one
/// that somebody stopped is the host's to start.
#[test]
fn a_hold_that_cannot_be_released_says_how_the_coordinator_is() {
    for is_changing in [true, false] {
        let scene = Scene::ready();
        let host = scene.host.clone();
        scene.before("POST /v1/holds", 1, move |_| {
            host.set_coordinator(None);
            host.change(|content| {
                let service = content.services.get_mut("hostmux").expect("the service");
                (service.is_active, service.is_changing) = (false, is_changing);
            });
        });
        let run = scene.run(REHEARSE);
        assert_eq!(run.exit, Exit::Failed, "{}", run.text());
        run.says("THE GPU IS STILL HELD");
        run.says("it ends that hold first. Before that: the coordinator does not run");
        let (says, not) = match is_changing {
            true => ("systemd is starting it again by itself", "systemctl start"),
            false => ("`systemctl start hostmux` starts it", "starting it again"),
        };
        run.says(says);
        let text = run.text();
        let (_, held) = text.split_once("STILL HELD").expect("it says so");
        assert!(!held.contains(not), "{held}");
    }

    // If systemd cannot be asked, that is said, and what to do.
    let scene = Scene::ready();
    let host = scene.host.clone();
    scene.before("POST /v1/holds", 1, move |_| {
        host.set_coordinator(None);
        host.break_down("systemctl");
    });
    let run = scene.run(REHEARSE);
    assert_eq!(run.exit, Exit::Failed, "{}", run.text());
    run.says("THE GPU IS STILL HELD");
    run.says("it ends that hold first. Whether the coordinator runs cannot be told");
    run.says("It may be down, and then no GPU is protected from a double booking");
    run.says("`systemctl start hostmux` starts it if it is stopped");
}

/// With renters on every GPU there is nothing to wait for.
#[test]
fn without_a_free_gpu_it_says_so_at_once() {
    let scene = Scene::ready();
    for slot in [0, 1] {
        scene.vast.rent(slot, Class::OnDemand).expect("a renter");
    }
    let begun = scene.clock.elapsed();
    let run = scene.run(REHEARSE);
    run.says("The rehearsal is deferred: no GPU is free now");
    let took = scene.clock.elapsed() - begun;
    assert!(took < Duration::from_secs(60), "{took:?}");
}

/// Vast cuts its offers into one, two, four or eight GPUs. Beside interruptible renters the
/// largest one can stay as it is whether the block works or not. What failed before stays so.
#[test]
fn an_offer_that_shows_no_free_gpu_proves_nothing() {
    for (gpus, firm, soft) in [(3, 0, 2), (4, 1, 2)] {
        for ignores in [true, false] {
            let when = format!("{gpus} GPUs, {firm} and {soft} rented, {ignores}");
            let scene = Scene::ready_with(gpus);
            // It failed before, and stays so.
            scene.vast.fault(|faults| {
                faults.offers_are_cut = true;
                faults.ignores_blocks = true;
            });
            let run = scene.run(REHEARSE);
            assert_eq!(run.exit, Exit::Attention, "{when}: {}", run.text());
            run.says("the GPU was held, and Vast still offered it");
            assert_eq!(scene.proof(), Proof::Failed, "{when}");

            for slot in 0..firm + soft {
                let class = match slot < firm {
                    true => Class::OnDemand,
                    false => Class::Interruptible,
                };
                scene.vast.rent(slot, class).expect("a renter");
            }
            scene.vast.fault(|faults| faults.ignores_blocks = ignores);
            let creates = scene.creates();
            let run = scene.run(REHEARSE);
            assert_eq!(run.exit, Exit::Attention, "{when}: {}", run.text());
            run.says("The rehearsal is deferred");
            run.says("interruptible renters have 2 of the GPUs on Vast");
            assert_eq!(scene.proof(), Proof::Failed, "{when}");
            assert_eq!(scene.creates(), creates, "{when}: nothing was taken");
        }
    }
}

/// A block that lets a renter in is one that does nothing, and that a renter came is no
/// excuse for it.
#[test]
fn a_renter_who_gets_in_through_the_block_is_a_failure() {
    for class in [Class::OnDemand, Class::Interruptible] {
        // On the GPU that is held, and on the other one, which is blocked too.
        for slot in [0, 1] {
            let scene = Scene::ready();
            scene.vast.fault(|faults| faults.ignores_blocks = true);
            let vast = scene.vast.machine();
            scene.before("/release", 1, move |_| {
                vast.rent_through(slot, class);
            });
            let run = scene.run(REHEARSE);
            assert_eq!(run.exit, Exit::Attention, "{class:?}: {}", run.text());
            assert_eq!(scene.proof(), Proof::Failed, "{class:?} {slot}");
        }
        // While it is looked whether the GPU leaves the offers.
        let scene = Scene::ready();
        scene.vast.fault(|faults| faults.ignores_blocks = true);
        let vast = scene.vast.machine();
        scene.vast.after_offers(move |_| {
            let next = vast.clone();
            vast.before_create(move |_| {
                let last = next.clone();
                next.after_offers(move |_| {
                    last.rent_through(1, class);
                });
            });
        });
        let run = scene.run(REHEARSE);
        // One who makes way need not be on a GPU that the block has.
        let (exit, proof) = match class {
            Class::OnDemand => (Exit::Attention, Proof::Failed),
            Class::Interruptible => (Exit::Failed, Proof::NotYetProven),
        };
        assert_eq!(run.exit, exit, "{class:?}: {}", run.text());
        assert_eq!(scene.proof(), proof, "{class:?}");
    }
}

/// A renter who becomes one of the other kind makes the offers smaller or larger without
/// anybody who comes or goes. That is said of no block.
#[test]
fn a_renter_whose_kind_changes_leaves_it_open() {
    for ignores in [false, true] {
        let scene = Scene::ready_with(3);
        scene.vast.fault(|faults| faults.ignores_blocks = ignores);
        let renter = scene.vast.rent(0, Class::OnDemand).expect("a renter");
        scene.vast.before_create(move |vast| vast.turn(renter));
        let run = scene.run(REHEARSE);
        assert_eq!(run.exit, Exit::Failed, "{}", run.text());
        run.says("somebody came, went or changed meanwhile");
        assert_eq!(scene.proof(), Proof::NotYetProven);
        assert!(scene.vast.is_running(renter));
        scene.is_clear("a kind that changed");
    }
}

/// Whatever changes at Vast leaves it open, also if it takes no GPU, and if it is as
/// before when the GPU is given back.
#[test]
fn whatever_changes_at_vast_leaves_it_open() {
    let terms =
        |price: f64| json!({ "price_gpu": price, "price_min_bid": 0.2, "end_date": 1_790_000_000 });
    for what in ["a price", "a price for a while", "a renter", "an instance"] {
        let scene = Scene::ready();
        // One that has stopped has no GPU, and is there.
        let stopped = match what {
            "a renter" => scene.vast.rent(1, Class::OnDemand),
            "an instance" => Some(scene.vast.rent_to_host(MACHINE, &[1], None)),
            _ => None,
        };
        if let Some(id) = stopped {
            scene.vast.stop(id);
        }
        scene.vast.before_create(move |vast| match stopped {
            Some(id) => vast.end(id),
            None => vast.list_with(terms(0.7)),
        });
        if what == "a price for a while" {
            let vast = scene.vast.machine();
            scene.before("/release", 1, move |_| vast.list_with(terms(0.5)));
        }
        let run = scene.run(REHEARSE);
        assert_eq!(run.exit, Exit::Failed, "{what}: {}", run.text());
        run.says("somebody came, went or changed meanwhile");
        assert_eq!(scene.proof(), Proof::NotYetProven, "{what}");
        scene.is_clear(what);
    }
}

/// The moment has to be quiet until the end, for the coordinator's own holds too.
#[test]
fn a_hold_that_comes_after_the_return_leaves_it_open() {
    let scene = Scene::ready();
    let clock = scene.clock.clone();
    scene.before("GET /v1/gpus", 4, move |ask| {
        // The block's container needs a moment to go.
        clock.advance(Duration::from_secs(60));
        takes(ask, 1);
    });
    let run = scene.run(REHEARSE);
    assert_eq!(run.exit, Exit::Failed, "{}", run.text());
    run.says("The GPU is back in Vast's offers");
    run.says("somebody came, went or changed meanwhile");
    assert_eq!(scene.proof(), Proof::NotYetProven);
}

/// The coordinator looks by itself before it writes that one passed. What it wrote earlier
/// is not taken for that.
#[test]
fn an_earlier_proof_is_not_taken_for_this_one() {
    let scene = Scene::ready();
    let run = scene.run(REHEARSE);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    let before = scene.book().sharing;
    assert_eq!(before.state, Proof::Proven);
    let vast = scene.vast.machine();
    scene.before("/release", 2, move |_| {
        vast.fault(|faults| faults.status = Some(503));
    });
    let run = scene.run(REHEARSE);
    assert_eq!(run.exit, Exit::Failed, "{}", run.text());
    run.says("the coordinator did not confirm it");
    assert_eq!(scene.book().sharing, before);
}

/// The hold of a rehearsal that was cut off is ended without a word on what was offered,
/// so its end shows nothing, and the next one is made.
#[test]
fn the_end_of_one_that_was_cut_off_proves_nothing() {
    let scene = Scene::ready();
    scene.vast.fault(|faults| faults.ignores_blocks = true);
    scene.host.restart();
    scene.host.set_fault(0, Fault::EndsAfter);
    scene.run(REHEARSE);
    scene.host.restart();
    assert_eq!(scene.book().holds.len(), 1);
    // This one ends it, and finds that no GPU is free.
    let vast = scene.vast.machine();
    scene.before("GET /v1/status", 2, move |_| {
        for slot in [0, 1] {
            vast.rent(slot, Class::OnDemand).expect("a renter");
        }
    });
    let run = scene.run(REHEARSE);
    assert!(run.text().contains("was ended"), "{}", run.text());
    assert_eq!(scene.proof(), Proof::NotYetProven, "{}", run.text());
    scene.is_clear("it was ended");
}

/// The coordinator starts again while a rehearsal is held, and what the adapter had
/// written down of its blocks is gone. The block is good, and nobody says otherwise.
#[test]
fn a_restart_without_the_adapters_file_is_no_failure() {
    let scene = Scene::ready();
    scene.host.restart();
    scene.host.set_fault(0, Fault::EndsAfter);
    scene.run(REHEARSE);
    scene.host.restart();
    assert_eq!(scene.book().holds.len(), 1);
    // Its adapter has no file here, so a new one knows nothing.
    scene.starts();
    let vast = scene.vast.machine();
    scene.before("GET /v1/status", 2, move |_| {
        for slot in [0, 1] {
            vast.rent(slot, Class::OnDemand).expect("a renter");
        }
    });
    let run = scene.run(REHEARSE);
    assert!(run.text().contains("was ended"), "{}", run.text());
    assert_eq!(scene.proof(), Proof::NotYetProven, "{}", run.text());
}

/// Whoever came while an offer was waited for was there before the GPU was taken, and is
/// no reason for one that does not come back.
#[test]
fn who_came_before_the_gpu_was_taken_is_no_excuse() {
    let scene = Scene::ready_with(3);
    scene.vast.fault(|faults| faults.hides_offers = true);
    let vast = scene.vast.machine();
    scene.before("GET /v1/gpus", 3, move |_| {
        vast.rent_through(0, Class::OnDemand);
        vast.fault(|faults| {
            faults.hides_offers = false;
            faults.keeps_instances = true;
        });
    });
    let run = scene.run(REHEARSE);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("does not offer it again");
    assert_eq!(scene.proof(), Proof::Failed);
}

/// What Vast offers cannot be read, and the coordinator sees by itself that somebody got
/// in through the block.
#[test]
fn what_the_coordinator_saw_by_itself_is_told() {
    let scene = Scene::ready();
    scene
        .vast
        .before_create(|vast| vast.fault(|faults| faults.has_no_searches = true));
    let vast = scene.vast.machine();
    scene.before("/release", 1, move |_| {
        for slot in [0, 1] {
            vast.rent_through(slot, Class::OnDemand);
        }
    });
    let run = scene.run(REHEARSE);
    assert_eq!(scene.proof(), Proof::Failed, "{}", run.text());
    run.says("THE REHEARSAL FAILED: the coordinator saw a block that did not work");
}

/// A renter takes GPUs at the moment of the hold, and Vast shows them a little later. The
/// block could not be made for that reason, and is not said to do nothing.
#[test]
fn a_renter_who_is_shown_late_is_no_failure() {
    for slots in [&[1][..], &[0], &[0, 1]] {
        for lag in [0, 2, 4, 6, 8, 10, 12, 14] {
            let when = format!("{slots:?}, {lag} s late");
            let scene = Scene::ready();
            let lag = Duration::from_secs(lag);
            scene.vast.fault(|faults| faults.rent_lag = lag);
            let vast = scene.vast.machine();
            scene.before("POST /v1/holds", 1, move |_| {
                let next = vast.clone();
                vast.after_instances(move |_| {
                    next.rent_all(slots, Class::OnDemand).expect("a renter");
                });
            });
            let run = scene.run(REHEARSE);
            assert_eq!(scene.proof(), Proof::NotYetProven, "{when}: {}", run.text());
            assert!(!run.text().contains("FAILED"), "{when}: {}", run.text());
        }
    }
}

/// A renter comes and the machine is unlisted right before the hold, and Vast shows the
/// renter only later. No block was made, so none let them in.
#[test]
fn a_renter_who_is_shown_late_where_no_block_was_made_is_no_failure() {
    for class in [Class::OnDemand, Class::Interruptible] {
        for gpus in [1, 2] {
            for lag in [0, 4, 8, 9, 10, 11, 12, 14] {
                let when = format!("{class:?}, {gpus} GPUs, {lag} s late");
                let scene = Scene::ready_with(gpus);
                scene
                    .vast
                    .fault(|faults| faults.rent_lag = Duration::from_secs(lag));
                let vast = scene.vast.machine();
                scene.before("POST /v1/holds", 1, move |_| {
                    vast.rent_all(&[0], class).expect("a renter");
                    vast.list(false);
                });
                let run = scene.run(REHEARSE);
                assert_eq!(scene.creates(), 0, "{when}");
                assert_eq!(scene.proof(), Proof::NotYetProven, "{when}: {}", run.text());
                assert!(!run.text().contains("FAILED"), "{when}: {}", run.text());
                scene.is_clear(&when);
            }
        }
    }
}

/// A block that cannot be made is told, with what to do, and nothing is written: each hold
/// needs its blocks, so none is granted on such a marketplace.
#[test]
fn a_block_that_cannot_be_made_is_told_and_writes_nothing() {
    let scene = Scene::ready();
    scene.vast.fault(|faults| faults.create_status = Some(400));
    let run = scene.run(REHEARSE);
    assert_eq!(run.exit, Exit::Failed, "{}", run.text());
    run.says("How the rehearsal went cannot be told: the coordinator could not block the GPU");
    run.says("If it stays so, no marketplace's agent gets a GPU");
    assert_eq!(scene.proof(), Proof::NotYetProven);
    scene.is_clear("no block could be made");
}

/// If Vast leaves out offers with less disk than a search asks for, a block that does nothing
/// for the GPUs takes them away with its disk. So there has to be enough for both.
#[test]
fn an_offer_that_could_go_for_want_of_disk_proves_nothing() {
    for (gpus, needed) in [(1, 20), (2, 40), (4, 110), (8, 370)] {
        for is_cut in [false, true] {
            for disk in [15, 25, 45, needed - 1, needed, 500] {
                for ignores in [true, false] {
                    let when = format!("{gpus} GPUs, {disk} GB, cut {is_cut}, dead {ignores}");
                    let scene = Scene::ready_with(gpus);
                    scene.vast.set_disk(f64::from(disk));
                    scene.vast.fault(|faults| {
                        faults.searches_by_disk = true;
                        faults.offers_are_cut = is_cut;
                        faults.ignores_blocks = ignores;
                    });
                    let run = scene.run(REHEARSE);
                    let expected = match (disk < needed, ignores) {
                        (true, _) => Proof::NotYetProven,
                        (false, true) => Proof::Failed,
                        (false, false) => Proof::Proven,
                    };
                    assert_eq!(scene.proof(), expected, "{when}: {}", run.text());
                    if disk < needed {
                        assert_eq!(run.exit, Exit::Attention, "{when}");
                        run.says("The rehearsal is deferred");
                        run.says(&format!("it has {disk} GB of disk left"));
                        run.says(&format!("blocks and a search can need {needed} GB"));
                        assert_eq!(scene.creates(), 0, "{when}");
                    }
                }
            }
        }
    }

    // Renters have their disk already, and no block takes any for their GPUs. The double
    // gives each of them 20 GB.
    for (gpus, renters, needed) in [(2, 1, 20), (4, 2, 40), (8, 7, 20)] {
        for less in [0, 1] {
            let scene = Scene::ready_with(gpus);
            for slot in 0..renters {
                scene.vast.rent(slot, Class::OnDemand).expect("a renter");
            }
            scene.vast.set_disk(f64::from(needed + 20 * renters - less));
            scene.vast.fault(|faults| faults.searches_by_disk = true);
            let run = scene.run(REHEARSE);
            let expected = [Proof::Proven, Proof::NotYetProven][less as usize];
            let when = format!("{renters} of {gpus}, {less} GB less: {}", run.text());
            assert_eq!(scene.proof(), expected, "{when}");
        }
    }

    // The offer with the least disk decides, whichever it is.
    for (disks, expected) in [
        ([39.0, 500.0], Proof::NotYetProven),
        ([500.0, 39.0], Proof::NotYetProven),
        ([40.0, 500.0], Proof::Proven),
        ([500.0, 40.0], Proof::Proven),
    ] {
        let scene = Scene::ready();
        scene.vast.fault(|faults| faults.offer_disks = disks.into());
        let run = scene.run(REHEARSE);
        assert_eq!(scene.proof(), expected, "{disks:?}: {}", run.text());
    }

    // Vast does not say how much there is.
    let scene = Scene::ready();
    scene
        .vast
        .fault(|faults| faults.offer = Some(json!({ "disk_space": null })));
    let run = scene.run(REHEARSE);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("it does not say how much disk it has left");
    assert_eq!(scene.creates(), 0);
}

/// After a failure no hold is granted, and nothing else is said.
#[test]
fn without_a_free_gpu_it_says_what_becomes_of_holds() {
    for has_failed in [false, true] {
        let scene = Scene::ready();
        scene
            .vast
            .fault(|faults| faults.ignores_blocks = has_failed);
        if has_failed {
            scene.run(REHEARSE);
            assert_eq!(scene.proof(), Proof::Failed);
            scene.vast.fault(|faults| faults.ignores_blocks = false);
        }
        for slot in [0, 1] {
            scene.vast.rent(slot, Class::OnDemand).expect("a renter");
        }
        let run = scene.run(REHEARSE);
        run.says("no GPU is free now");
        let says = |words: &str| run.text().contains(words);
        assert_eq!(says("Holds are granted all the same"), !has_failed);
        assert_eq!(
            says("Holds stay refused until a rehearsal passes"),
            has_failed
        );
    }
}

/// The listing ends while an offer is waited for. Then there is nothing to wait for.
#[test]
fn a_listing_that_ends_while_it_waits_defers_it() {
    let scene = Scene::ready();
    scene.vast.fault(|faults| faults.hides_offers = true);
    let vast = scene.vast.machine();
    scene.before("GET /v1/gpus", 3, move |_| vast.list(false));
    let begun = scene.clock.elapsed();
    let run = scene.run(REHEARSE);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("deferred: Vast does not list this machine any more");
    let took = scene.clock.elapsed() - begun;
    assert!(took < Duration::from_secs(60), "{took:?}");
    assert_eq!(scene.creates(), 0);
}

/// Vast counts another number of GPUs than before. Then no sum of them tells who is on one,
/// and a block that works is not said to have let somebody in.
#[test]
fn another_number_of_gpus_leaves_it_open() {
    for (gpus, ignores) in [(1, false), (1, true), (3, false), (3, true)] {
        let scene = Scene::ready();
        scene.vast.fault(|faults| faults.ignores_blocks = ignores);
        let vast = scene.vast.machine();
        scene.vast.before_create(move |_| {
            let next = vast.clone();
            vast.after_offers(move |_| {
                next.fault(|faults| faults.machine = Some(json!({ "num_gpus": gpus })));
            });
        });
        let run = scene.run(REHEARSE);
        assert_eq!(run.exit, Exit::Failed, "{gpus}: {}", run.text());
        run.says("somebody came, went or changed meanwhile");
        assert_eq!(scene.proof(), Proof::NotYetProven, "{gpus}");
    }

    // Only while it is looked whether the GPU comes back, and for one look.
    let scene = Scene::ready();
    let vast = scene.vast.machine();
    scene.before("/release", 1, move |_| {
        // The coordinator reads the offers for no release, and the rehearsal does after it.
        let next = vast.clone();
        vast.after_instances(move |_| {
            next.fault(|faults| faults.machine = Some(json!({ "num_gpus": 3 })));
            let last = next.clone();
            next.after_offers(move |_| last.fault(|faults| faults.machine = None));
        });
    });
    let run = scene.run(REHEARSE);
    assert_eq!(run.exit, Exit::Failed, "{}", run.text());
    run.says("somebody came, went or changed meanwhile");
    assert_eq!(scene.proof(), Proof::NotYetProven);
}

/// A program shows what it reads as it is. `run_at` looks at each text of every answer in
/// JSON, and these two have messages that no other test asks for in that way.
#[test]
fn what_stands_in_the_way_is_written_well_for_a_program() {
    let rehearse = &["verify", "--json", "--rehearse"];
    let scene = Scene::ready();
    scene.vast.set_disk(15.0);
    scene
        .run(rehearse)
        .says("they would go for that reason: it has 15 GB");
    let scene = Scene::ready();
    scene.vast.fault(|faults| faults.hides_offers = true);
    let vast = scene.vast.machine();
    scene.before("GET /v1/gpus", 3, move |_| vast.list(false));
    scene
        .run(rehearse)
        .says("Run `sudo hostmux verify --rehearse` when it is listed again");
}

/// It only says why it cannot tell. `verify`, which comes after it, has the way on.
#[test]
fn without_the_key_it_says_only_why_it_cannot_tell() {
    let scene = Scene::ready();
    let host = &scene.host;
    host.change(|content| drop(content.items.remove(KEY_FILE)));
    let run = scene.run(&["verify", "--json", "--rehearse"]);
    let answer: Value = serde_json::from_str(&run.out).expect("JSON alone");
    assert_eq!(answer["rehearsal"]["state"], "unclear", "{answer}");
    let says = "Vast: the file with the coordinator's key is not there";
    assert_eq!(answer["rehearsal"]["says"], says, "{answer}");
    scene.is_clear("without the key");
}

/// The end of a hold that was left over can show the coordinator a failure. The host reads
/// that, and not only that the hold has ended.
#[test]
fn what_the_end_of_one_that_was_cut_off_showed_is_told() {
    let scene = Scene::ready();
    scene.host.restart();
    scene.host.set_fault(0, Fault::EndsAfter);
    scene.run(REHEARSE);
    scene.host.restart();
    assert_eq!(scene.book().holds.len(), 1);
    scene.vast.fault(|faults| faults.keeps_instances = true);
    let run = scene.run(REHEARSE);
    assert_eq!(scene.proof(), Proof::Failed);
    run.says("The hold that it had left was ended");
    run.says("sharing counts as failed, and holds are refused until a rehearsal passes");

    // Nothing is said of a failure that was there before.
    scene.vast.fault(|faults| faults.keeps_instances = false);
    scene.host.set_fault(0, Fault::EndsAfter);
    scene.run(REHEARSE);
    scene.host.restart();
    let run = scene.run(REHEARSE);
    assert!(run.text().contains("was ended"), "{}", run.text());
    assert!(!run.text().contains("sharing counts as failed"));
}

/// The answer to the request for the hold is lost, so the hold is ended. What the coordinator
/// sees at that end is told as well.
#[test]
fn what_the_end_of_a_hold_showed_is_told_also_if_its_answer_was_lost() {
    for keeps in [false, true] {
        let scene = Scene::ready();
        scene.vast.fault(|faults| faults.keeps_instances = keeps);
        scene.host.restart();
        scene.host.set_fault(0, Fault::FailsAfter);
        let run = scene.run(REHEARSE);
        run.says("Its hold, if any, was ended");
        let (exit, proof) = match keeps {
            true => (Exit::Attention, Proof::Failed),
            false => (Exit::Failed, Proof::NotYetProven),
        };
        assert_eq!(run.exit, exit, "{}", run.text());
        assert_eq!(scene.proof(), proof);
        assert_eq!(run.text().contains("THE REHEARSAL FAILED"), keeps);
    }
}

/// What `reserve` says of a marketplace is how its adapter blocks there.
#[test]
fn vast_is_blocked_as_a_whole_and_the_recipe_says_so() {
    let scene = Scene::ready();
    let kit = scene.kit();
    let recipe = kit.recipe("vast").expect("Vast");
    let scope = scene.parts().adapters[0].scope();
    assert_eq!(
        recipe.is_blocked_whole(),
        scope == hostmux::adapter::Scope::Machine
    );
    assert!(recipe.is_blocked_whole());
}
