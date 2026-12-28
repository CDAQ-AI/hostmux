//! What a rehearsal may conclude, over every small machine: who has its GPUs, how the
//! marketplace cuts its offers, and somebody who comes, goes or changes at each step.
//!
//! Two marketplaces are played. On one a block works. On the other it shows, and does
//! nothing. With the second the coordinator must never come to hold sharing for shown,
//! and with the first never for failed. Whatever cannot be told apart stays untold.
//!
//! The coordinator is the real one. It is asked without a socket, and the marketplace is
//! in memory, so that many cases need no port.

#![cfg(feature = "vast")]

#[path = "support/setup.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/world.rs"]
#[allow(dead_code)]
mod world;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hostmux::adapter::{Adapter, AdapterError, Block, Observation, Scope};
use hostmux::clock::{Clock, ManualClock};
use hostmux::coordinator::book::{Proof, Sharing};
use hostmux::coordinator::{Caller, Coordinator, HoldRequest, Outcome, Priority, Refusal, TICK};
use hostmux::engine::host::Look;
use hostmux::engine::simulated::SimulatedHost;
use hostmux::machine::simulated::SimulatedMachine;
use hostmux::names::{Class, GpuId, Marketplace, Reference};
use hostmux::recipe::{At, Choices, Kit, Offers, Recipe, Setting, list};
use hostmux::{coordinator, engine};
use serde_json::{Value, json};
use support::{Typist, run_at};
use world::{Disk, Heard, SharedDisk, name};

const SETTINGS: &str = "/etc/hostmux/coordinator.json";

/// Who has a GPU when the rehearsal is asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Has {
    Nobody,
    OnDemand,
    Interruptible,
    /// Another marketplace, through a hold.
    Another,
}

/// What happens once, at one step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    /// A renter takes the first or the last GPU that the marketplace would give.
    Comes(Class, bool),
    /// The first renter of this kind leaves.
    Goes(Class),
    /// The first renter of this kind becomes one of the other kind, in place.
    Turns(Class),
    /// The host starts something of its own on a GPU that the marketplace would give.
    HostComes,
    /// The listing ends, so that nothing is offered any more.
    Unlists,
    /// Another marketplace takes a free GPU, or gives its GPU back.
    Takes,
    GivesBack,
}

/// A list that shows for a while what was before a change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Late {
    Blocks,
    Renters,
    Offers,
}

/// As long as hostmux expects of a marketplace's lists.
const LAG: Duration = Duration::from_secs(12);

#[derive(Clone, Debug)]
struct Case {
    gpus: Vec<Has>,
    works: bool,
    is_cut: bool,
    late: Option<Late>,
    /// Every other look at the offers shows all GPUs.
    flaps: bool,
    /// The state before.
    proof: Proof,
    event: Option<(Event, usize)>,
}

/// Who has the GPUs there.
#[derive(Clone, Default, PartialEq)]
struct Taken {
    rented: BTreeMap<usize, Class>,
    /// What the host's own instances have, blocks apart.
    own: BTreeSet<usize>,
    blocked: BTreeSet<usize>,
    is_unlisted: bool,
}

struct State {
    now: Taken,
    /// What was before, with the time at which it was over.
    before: Vec<(Duration, Taken)>,
    due: Option<(Event, usize)>,
    /// The marketplace was read or changed so often.
    steps: usize,
    /// The coordinator was asked so often.
    asked: usize,
}

struct Market {
    name: Marketplace,
    gpus: Vec<GpuId>,
    works: bool,
    is_cut: bool,
    late: Option<Late>,
    flaps: bool,
    looks: AtomicUsize,
    clock: Arc<ManualClock>,
    state: Mutex<State>,
}

impl Market {
    /// What the marketplace would give a renter now.
    fn on_offer(&self, taken: &Taken) -> Vec<usize> {
        let is_kept = |slot: &usize| self.works && taken.blocked.contains(slot);
        let is_firm = |slot: &usize| {
            taken.rented.get(slot) == Some(&Class::OnDemand) || taken.own.contains(slot)
        };
        (0..self.gpus.len())
            .filter(|slot| !taken.is_unlisted && !is_firm(slot) && !is_kept(slot))
            .collect()
    }

    /// Changes who has what, and keeps what was before.
    fn change(&self, state: &mut State, change: impl FnOnce(&mut Taken)) {
        let was = state.now.clone();
        change(&mut state.now);
        if was != state.now {
            state.before.push((self.clock.elapsed(), was));
        }
    }

    /// What a list shows now.
    fn shown(&self, list: Late) -> Taken {
        let state = self.state.lock().unwrap();
        let now = self.clock.elapsed();
        let mut before = state.before.iter();
        let is_shown = |(until, _): &&(Duration, Taken)| now < *until + LAG;
        match before.find(is_shown) {
            Some((_, was)) if self.late == Some(list) => was.clone(),
            _ => state.now.clone(),
        }
    }

    /// Between two things that the marketplace does or says.
    fn step(&self) {
        let mut state = self.state.lock().unwrap();
        state.steps += 1;
        let Some((event, at)) = state.due else {
            return;
        };
        if matches!(event, Event::Takes | Event::GivesBack) || state.steps <= at {
            return;
        }
        state.due = None;
        let first = |class| {
            let mut rented = state.now.rented.iter();
            rented
                .find(|(_, has)| **has == class)
                .map(|(slot, _)| *slot)
        };
        let mut free = self.on_offer(&state.now);
        free.retain(|slot| !state.now.rented.contains_key(slot));
        if event == Event::Unlists {
            self.change(&mut state, |taken| taken.is_unlisted = true);
            return;
        }
        let slot = match event {
            Event::Comes(_, true) | Event::HostComes => free.first().copied(),
            Event::Comes(_, false) => free.last().copied(),
            Event::Goes(class) | Event::Turns(class) => first(class),
            Event::Unlists | Event::Takes | Event::GivesBack => None,
        };
        let Some(slot) = slot else {
            return;
        };
        self.change(&mut state, |taken| match event {
            Event::Comes(class, _) => {
                taken.rented.insert(slot, class);
            }
            Event::HostComes => {
                taken.own.insert(slot);
            }
            Event::Turns(Class::OnDemand) => {
                taken.rented.insert(slot, Class::Interruptible);
            }
            Event::Turns(Class::Interruptible) => {
                taken.rented.insert(slot, Class::OnDemand);
            }
            _ => {
                taken.rented.remove(&slot);
            }
        });
    }

    /// What is read of an offer: one after another, as the marketplace has no way to
    /// say it all at once.
    fn offers(&self) -> Offers {
        self.step();
        let is_listed = !self.state.lock().unwrap().now.is_unlisted;
        self.step();
        // The host's instances and the blocks are one list.
        let instances = self.shown(Late::Blocks);
        self.step();
        let renters = self.shown(Late::Renters).rented;
        let count = |class| renters.values().filter(|has| **has == class).count();
        let (rented, displaceable) = (count(Class::OnDemand), count(Class::Interruptible));
        self.step();
        let on_offer = self.on_offer(&self.shown(Late::Offers)).len();
        let is_size = |size: &usize| !self.is_cut || size.is_power_of_two();
        let looks = self.looks.fetch_add(1, Ordering::Relaxed);
        let on_offer = match self.flaps && looks % 2 == 0 {
            true => self.gpus.len(),
            false => on_offer,
        };
        Offers {
            is_listed,
            gpus: self.gpus.len(),
            offered: (1..=on_offer).rev().find(is_size).unwrap_or(0),
            rented,
            displaceable,
            blocked: instances.blocked.len(),
            own: instances.own.len(),
        }
    }
}

struct Shared(Arc<Market>);

impl Adapter for Shared {
    fn marketplace(&self) -> &Marketplace {
        &self.0.name
    }

    fn scope(&self) -> Scope {
        Scope::Machine
    }

    fn health(&self) -> Result<(), AdapterError> {
        Ok(())
    }

    fn observe(&self) -> Result<Observation, AdapterError> {
        let ids =
            |slots: &BTreeSet<usize>| slots.iter().map(|at| self.0.gpus[*at].clone()).collect();
        self.0.step();
        let blocked = ids(&self.0.state.lock().unwrap().now.blocked);
        self.0.step();
        let state = self.0.state.lock().unwrap();
        let rented = state.now.rented.iter();
        Ok(Observation {
            rentals: rented
                .map(|(at, class)| (self.0.gpus[*at].clone(), *class))
                .collect(),
            blocked,
            // A container of the host's own has it.
            busy: ids(&state.now.own),
            off_market: state.now.is_unlisted && state.now.rented.is_empty(),
            ..Observation::default()
        })
    }

    fn block(&self, block: &Block) -> Result<(), AdapterError> {
        self.0.step();
        if !block.gpus.is_empty() {
            let mut state = self.0.state.lock().unwrap();
            // It blocks every GPU that nobody has, as the whole machine is wanted.
            let all = 0..self.0.gpus.len();
            self.0.change(&mut state, |taken| {
                let has_nobody =
                    |slot: &usize| !taken.rented.contains_key(slot) && !taken.own.contains(slot);
                let free: Vec<usize> = all.filter(has_nobody).collect();
                taken.blocked.extend(free);
            });
        }
        self.0.step();
        Ok(())
    }

    fn unblock(&self, keep: &Block) -> Result<(), AdapterError> {
        self.0.step();
        if keep.gpus.is_empty() {
            let mut state = self.0.state.lock().unwrap();
            self.0.change(&mut state, |taken| taken.blocked.clear());
        }
        self.0.step();
        Ok(())
    }
}

impl Recipe for Shared {
    fn marketplace(&self) -> Option<&str> {
        Some("vast")
    }

    fn steps(&self, _: &Choices, _: At<'_>) -> Vec<engine::Step> {
        Vec::new()
    }

    fn setting(&self, _: &Choices, _: At<'_>) -> Option<Setting> {
        None
    }

    fn offers(&self, _: &Value, _: &dyn Look) -> Option<Result<Offers, String>> {
        Some(Ok(self.0.offers()))
    }
}

fn code(refusal: Refusal) -> &'static str {
    match refusal {
        Refusal::GpuHeld => "gpu_held",
        Refusal::GpuBusy => "gpu_busy",
        Refusal::UnknownGpu => "unknown_gpu",
        Refusal::UnknownHold => "unknown_hold",
        Refusal::BlockUnconfirmed => "block_unconfirmed",
        _ => "other",
    }
}

/// Answers as the local interface does. `tests/local_interface.rs` has the real one.
fn answer(coordinator: &Coordinator, path: &str, body: Option<&Value>) -> (u16, Value) {
    let host = Caller::Host;
    let done = match (path, body) {
        ("/v1/status", _) => return (200, json!(coordinator.view(&host).status)),
        ("/v1/gpus", _) => return (200, json!({ "gpus": coordinator.view(&host).gpus })),
        ("/v1/holds", Some(body)) => {
            let gpu = body["gpus"][0].as_str().expect("a GPU");
            let request = HoldRequest {
                kind: coordinator::book::Kind::Rehearsal,
                gpus: BTreeSet::from([GpuId::try_from(gpu).expect("a GPU")]),
                ..standing(gpu)
            };
            let request = HoldRequest {
                marketplace: None,
                ..request
            };
            coordinator
                .create_hold(&host, &request)
                .map(|hold| (201, hold))
        }
        (path, Some(body)) => {
            let id = path.strip_prefix("/v1/holds/").expect("a hold");
            let id = id.strip_suffix("/release").expect("a release");
            let outcome: Option<Outcome> =
                serde_json::from_value(body["outcome"].clone()).expect("an outcome");
            coordinator
                .release_hold(&host, id, outcome)
                .map(|hold| (200, hold))
        }
        other => panic!("{other:?}"),
    };
    match done {
        Ok((status, hold)) => (status, json!(hold)),
        Err(refusal) => {
            let status = if refusal == Refusal::UnknownHold {
                404
            } else {
                409
            };
            (
                status,
                json!({ "error": { "code": code(refusal), "message": "no" } }),
            )
        }
    }
}

fn standing(gpu: &str) -> HoldRequest {
    HoldRequest {
        gpus: BTreeSet::from([GpuId::try_from(gpu).expect("a GPU")]),
        disk_gb: 0,
        reference: Reference::try_from("beside").expect("a reference"),
        class: Class::OnDemand,
        kind: coordinator::book::Kind::Standing,
        marketplace: Some(name("another")),
        wait: Duration::ZERO,
    }
}

struct Shown {
    proof: Proof,
    text: String,
    steps: usize,
    asked: usize,
}

fn play(case: &Case) -> Shown {
    let machine = Arc::new(SimulatedMachine::with_gpus(
        u32::try_from(case.gpus.len()).expect("a few"),
    ));
    let gpus: Vec<GpuId> = (0..case.gpus.len()).map(|at| machine.gpu(at)).collect();
    let having = |class| {
        let slots = case.gpus.iter().enumerate();
        slots
            .filter(move |(_, has)| **has == class)
            .map(|(at, _)| at)
    };
    let firm = having(Has::OnDemand).map(|at| (at, Class::OnDemand));
    let soft = having(Has::Interruptible).map(|at| (at, Class::Interruptible));
    let clock = Arc::new(ManualClock::default());
    let market = Arc::new(Market {
        name: name("vast"),
        gpus: gpus.clone(),
        works: case.works,
        is_cut: case.is_cut,
        late: case.late,
        flaps: case.flaps,
        looks: AtomicUsize::new(0),
        clock: clock.clone(),
        state: Mutex::new(State {
            now: Taken {
                rented: firm.chain(soft).collect(),
                ..Taken::default()
            },
            before: Vec::new(),
            due: None,
            steps: 0,
            asked: 0,
        }),
    });
    let disk = Arc::new(Disk::default());
    let mut book = disk.book();
    book.sharing = Sharing {
        state: case.proof,
        since: None,
    };
    let parts = coordinator::Parts {
        machine,
        adapters: vec![Arc::new(Shared(market.clone()))],
        cooperating: vec![name("another")],
        clock: clock.clone(),
        storage: Box::new(SharedDisk(disk.clone())),
        alerts: Arc::new(Heard::default()),
        priority: Priority::NeverDisplace,
    };
    // Holds that were there before the last rehearsal failed stay.
    book.sharing.state = Proof::NotYetProven;
    let coordinator = Coordinator::start(parts, book);
    for at in having(Has::Another) {
        let mut request = standing(gpus[at].as_str());
        request.reference = Reference::try_from(format!("beside-{at}").as_str()).expect("one");
        coordinator
            .create_hold(&Caller::Host, &request)
            .expect("a hold");
    }
    if case.proof == Proof::Failed {
        // One that failed before, on a GPU that is free.
        let free = having(Has::Nobody).next().expect("a free GPU");
        let wanted = json!({ "gpus": [gpus[free].as_str()] });
        let (_, hold) = answer(&coordinator, "/v1/holds", Some(&wanted));
        let path = format!("/v1/holds/{}/release", hold["id"].as_str().expect("one"));
        answer(&coordinator, &path, Some(&json!({ "outcome": "failed" })));
        assert_eq!(disk.book().sharing.state, Proof::Failed);
    }
    {
        let mut state = market.state.lock().unwrap();
        (state.steps, state.asked, state.due) = (0, 0, case.event);
    }

    let host = SimulatedHost::ready();
    let settings = json!({ "format": 1, "watched": [{ "marketplace": "vast" }] });
    host.put(SETTINGS, &settings.to_string());
    let coordinator = Arc::new(coordinator);
    let (asked, time) = (market.clone(), clock.clone());
    let theirs = coordinator.clone();
    host.set_coordinator(Some(Arc::new(move |_, path, body| {
        time.advance(TICK);
        theirs.tick();
        let due = {
            let mut state = asked.state.lock().unwrap();
            state.asked += 1;
            let now = state.asked;
            let is_due = |(event, at): &mut (Event, usize)| {
                matches!(event, Event::Takes | Event::GivesBack) && now > *at
            };
            state.due.take_if(is_due)
        };
        let host = Caller::Host;
        match due {
            Some((Event::Takes, _)) => {
                let view = theirs.view(&host).gpus.expect("the GPUs");
                if let Some(gpu) = view.iter().rev().find(|gpu| gpu.available) {
                    let _ = theirs.create_hold(&host, &standing(gpu.id.as_str()));
                }
            }
            Some(_) => {
                let view = theirs.view(&host).gpus.expect("the GPUs");
                let mut holds = view.iter().flat_map(|gpu| &gpu.holds);
                if let Some(hold) = holds.find(|hold| hold.marketplace == name("another")) {
                    theirs
                        .release_hold(&host, &hold.id, None)
                        .expect("a release");
                }
            }
            None => {}
        }
        Ok(answer(&theirs, path, body))
    })));
    let text = include_str!("../marketplaces.yaml");
    let list = list::read(text).expect("the list");
    let kit = Kit::new(list, |_| true, vec![Box::new(Shared(market.clone()))]);
    let nobody = Typist::default();
    let run = run_at(&clock, &host, &kit, &["verify", "--rehearse"], nobody, true);
    let state = market.state.lock().unwrap();
    Shown {
        proof: disk.book().sharing.state,
        text: run.text(),
        steps: state.steps,
        asked: state.asked,
    }
}

/// Every mix of who has the GPUs of a machine with up to `most` of them, with one free.
fn mixes(most: usize) -> Vec<Vec<Has>> {
    let all = [Has::OnDemand, Has::Interruptible, Has::Another, Has::Nobody];
    let mut mixes = vec![vec![]];
    let mut found = Vec::new();
    for _ in 0..most {
        let longer = |mix: &Vec<Has>| {
            // The order of the GPUs says nothing, so each mix comes in one order.
            let from = mix
                .last()
                .map_or(0, |last| all.iter().position(|it| it == last).unwrap());
            let mix = mix.clone();
            all[from..]
                .iter()
                .map(move |has| [&mix[..], &[*has]].concat())
        };
        mixes = mixes.iter().flat_map(longer).collect();
        found.extend(
            mixes
                .iter()
                .filter(|mix| mix.last() == Some(&Has::Nobody))
                .cloned(),
        );
    }
    found
}

/// Whether the offers can tell a block that works from one that does not, with nobody
/// who comes or goes: the largest one has a free GPU in it, and none is blocked yet.
fn can_be_told(case: &Case) -> bool {
    let count = |has| case.gpus.iter().filter(|it| **it == has).count();
    let soft = count(Has::Interruptible);
    let on_offer = soft + count(Has::Nobody);
    let largest = match case.is_cut {
        true => 1 << on_offer.ilog2(),
        false => on_offer,
    };
    largest > soft && count(Has::Another) == 0
}

/// What is wrong with how a case ended, if anything.
fn fault(case: &Case, shown: &Shown) -> Option<String> {
    let is_wrong = match case.works {
        true => shown.proof == Proof::Failed && case.proof != Proof::Failed,
        false => shown.proof == Proof::Proven,
    };
    // With nobody who comes or goes it is known what has to come out.
    let is_missed = case.event.is_none()
        && match (case.works, can_be_told(case)) {
            (true, true) => shown.proof != Proof::Proven,
            (false, true) => shown.proof != Proof::Failed,
            (true, false) => shown.proof != case.proof,
            (false, false) => shown.proof == Proof::Proven,
        };
    (is_wrong || is_missed).then(|| format!("{case:?}: {:?}\n{}", shown.proof, shown.text))
}

#[test]
fn no_block_that_does_nothing_passes_and_none_that_works_fails() {
    let mut events = vec![
        Event::Takes,
        Event::GivesBack,
        Event::HostComes,
        Event::Unlists,
    ];
    for class in [Class::OnDemand, Class::Interruptible] {
        events.extend([Event::Comes(class, true), Event::Comes(class, false)]);
        events.extend([Event::Goes(class), Event::Turns(class)]);
    }
    let mut cases = Vec::new();
    for gpus in mixes(4) {
        for (works, is_cut) in [(true, true), (true, false), (false, true), (false, false)] {
            for late in [
                None,
                Some(Late::Blocks),
                Some(Late::Renters),
                Some(Late::Offers),
            ] {
                for proof in [Proof::NotYetProven, Proof::Failed] {
                    cases.push(Case {
                        gpus: gpus.clone(),
                        works,
                        is_cut,
                        late,
                        flaps: false,
                        proof,
                        event: None,
                    });
                }
            }
        }
    }
    // All of them take some minutes. `make model` plays all, and a test run each of so
    // many: a prime number, so that over the cases every step has its turn.
    let one_of = match std::env::var("CASES").as_deref() {
        Ok("all") => 1,
        _ => 37,
    };
    let (next, played) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let untold = AtomicUsize::new(0);
    let faults = Mutex::new(Vec::new());
    let look = |case: &Case| {
        let shown = play(case);
        played.fetch_add(1, Ordering::Relaxed);
        // Those that nobody could tell without the event are left out of the count.
        if case.works && can_be_told(case) && case.event.is_some() && shown.proof != Proof::Proven {
            untold.fetch_add(1, Ordering::Relaxed);
        }
        faults.lock().unwrap().extend(fault(case, &shown));
        shown
    };
    let work = || {
        loop {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(case) = cases.get(index) else {
                return;
            };
            let shown = look(case);
            let mut count = index;
            for event in &events {
                let steps = match event {
                    Event::Takes | Event::GivesBack => shown.asked,
                    _ => shown.steps,
                };
                for at in 0..steps {
                    count += 1;
                    if count % one_of != 0 {
                        continue;
                    }
                    look(&Case {
                        event: Some((*event, at)),
                        ..case.clone()
                    });
                }
            }
        }
    };
    let begun = std::time::Instant::now();
    std::thread::scope(|scope| {
        let threads = std::thread::available_parallelism().map_or(4, usize::from);
        for _ in 0..threads {
            scope.spawn(work);
        }
    });
    let faults = faults.into_inner().unwrap();
    println!(
        "{} cases, {} faults, {} with a block that works are left open, {:?}",
        played.into_inner(),
        faults.len(),
        untold.into_inner(),
        begun.elapsed()
    );
    let some: Vec<&String> = faults.iter().take(3).collect();
    assert!(faults.is_empty(), "{} are wrong: {some:#?}", faults.len());
}

/// Offers that never say the same for long are no ground for anything, and are not
/// looked at for ever.
#[test]
fn offers_that_flap_decide_nothing() {
    for works in [true, false] {
        let shown = play(&Case {
            gpus: vec![Has::Nobody, Has::Nobody],
            works,
            is_cut: false,
            late: None,
            // Whatever is blocked is offered again in every other look.
            flaps: works,
            proof: Proof::NotYetProven,
            event: None,
        });
        let expected = match works {
            true => Proof::NotYetProven,
            false => Proof::Failed,
        };
        assert_eq!(shown.proof, expected, "{}", shown.text);
    }
}
