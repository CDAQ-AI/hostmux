//! The rehearsal: `verify --rehearse` and the end of a setup, against the real
//! coordinator behind its real socket, with the adapter for Vast before a double.
//! The machine that setup sees is simulated. The socket is in the test's own
//! directory.

#![cfg(feature = "vast")]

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
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use hostmux::Exit;
use hostmux::adapter::vast::{Key, Pace, Parts, Vast};
use hostmux::clock::ManualClock;
use hostmux::coordinator::book::{Book, Kind, Proof, Storage, read_book};
use hostmux::coordinator::{self, Caller, Coordinator, Priority, TICK};
use hostmux::engine::simulated::{Fault, Item, SimulatedHost};
use hostmux::local::{self, Limits, Server as Door, client};
use hostmux::names::Class;
use hostmux::recipe::vast::{NUMBER_FILE, VastRecipe};
use hostmux::recipe::{Kit, list};
use serde_json::{Value, json};
use support::{Run, Typist, UNINSTALL, run_at};
use temp::TempDir;
use vastdouble::{KEY, MACHINE, SETUP_KEY, Server};
use world::{Heard, name};

const HOLDS: &str = "/var/lib/hostmux/holds.json";
const REHEARSE: &[&str] = &["verify", "--rehearse"];
/// The two calls that change something: one that takes a GPU, one that returns it.
const CALLS: usize = 2;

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
}

impl Scene {
    /// Vast lists the machine, and nothing of hostmux's is there yet.
    fn new(answers: &str) -> Self {
        let clock = Arc::new(ManualClock::default());
        let vast = Server::start(2, clock.clone());
        vast.list_with(json!({
            "price_gpu": 0.5, "price_min_bid": 0.2, "end_date": 1_790_000_000
        }));
        let host = SimulatedHost::ready();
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
        };
        scene.starts();
        scene
    }

    /// A machine that is set up, with its coordinator.
    fn ready() -> Self {
        let scene = Self::new("");
        let run = scene.run(support::SETUP);
        assert_eq!(run.exit, Exit::Ok, "{}", run.text());
        scene
    }

    /// Has the coordinator there from the first time that it is asked, as systemd
    /// started it by then. It is asked over a real socket.
    fn starts(&self) {
        let socket: PathBuf = self.directory.path().join("s");
        let parts = Mutex::new(Some(self.parts()));
        let slot = Mutex::new(None::<Arc<Coordinator>>);
        let host = self.host.clone();
        let clock = self.clock.clone();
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
                    std::thread::spawn(move || door.serve(&listener));
                    *there = Some(coordinator);
                }
                // It looks by itself now and then.
                clock.advance(TICK);
                there.as_ref().expect("it is there").tick();
                client::ask(&socket, method, path, body)
            })));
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
            cooperating: vec![name("cdaq")],
            clock: self.clock.clone(),
            storage: Box::new(Kept(self.host.clone())),
            alerts: Arc::new(Heard::default()),
            priority: Priority::NeverDisplace,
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
    assert!(at("If this is cut off before then") < at("The coordinator holds the GPU"));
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
    assert!(run.err.contains("If this is cut off before then"));
}

/// Without a wish for one, there is none, and without a free GPU none either.
#[test]
fn none_is_made_unasked_or_without_a_free_gpu() {
    let scene = Scene::ready();
    let run = scene.run(&["verify"]);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    run.says("Sharing: not shown to work yet");
    assert!(scene.host.calls().iter().all(|call| !call.contains("hold")));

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

/// Q-132: a failed one refuses holds until one passes, and none refuses nothing.
#[test]
fn a_failed_one_refuses_holds_until_one_passes() {
    let scene = Scene::ready();
    scene.vast.fault(|faults| faults.create_status = Some(400));
    let run = scene.run(REHEARSE);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("THE REHEARSAL FAILED");
    run.says("the coordinator refuses every marketplace's agent a GPU");
    assert_eq!(scene.proof(), Proof::Failed);
    scene.is_clear("no block could be made");
    let run = scene.run(&["verify"]);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("No marketplace's agent gets a GPU until one passes");

    // One that cannot tell leaves it so.
    scene.vast.fault(|faults| {
        faults.create_status = None;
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
    let scene = Scene::ready();
    scene.host.set_coordinator(None);
    let run = scene.run(REHEARSE);
    assert_eq!(run.exit, Exit::Failed, "{}", run.text());
    run.says("nobody is at its socket");
    assert_eq!(scene.creates(), 0);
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
    run.says("was shown to work already");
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
    scene.vast.fault(|faults| faults.create_status = Some(400));
    let run = scene.run(support::SETUP);
    assert_eq!(run.exit, Exit::Attention, "{}", run.text());
    run.says("THE REHEARSAL FAILED");
}
