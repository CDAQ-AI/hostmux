//! What a rehearsal may conclude, over many small machines: who has its GPUs, how the
//! marketplace cuts its offers, how late and how slowly it answers, and who comes, goes
//! or changes meanwhile.
//!
//! A block works for every GPU, for none or for some. If a GPU that it has can be rented,
//! the coordinator must never come to hold sharing for shown, and if none can, never for
//! failed. Whatever cannot be told apart changes nothing.
//!
//! The coordinator is the real one. It is asked without a socket, and the marketplace is
//! in memory, so that many cases need no port. It behaves as the double of Vast does.

#![cfg(feature = "vast")]

#[path = "support/setup.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/world.rs"]
#[allow(dead_code)]
mod world;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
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
    OnDemand,
    Interruptible,
    /// Another marketplace, through a hold.
    Another,
    /// Something of the host's own.
    Host,
    Nobody,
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
    /// The host starts something of its own on a GPU that the marketplace would give, or
    /// ends it.
    HostComes,
    HostGoes,
    /// The listing ends, so that nothing is offered any more, or is there again.
    Unlists,
    Lists,
    /// The marketplace counts one GPU less.
    Loses,
    /// The host has the marketplace offer no fewer GPUs than these. No list says so.
    Least(usize),
    /// Another marketplace takes a free GPU, or gives its GPU back.
    Takes,
    GivesBack,
}

impl Event {
    /// Whether it is the coordinator that is asked for it.
    fn is_a_hold(self) -> bool {
        matches!(self, Self::Takes | Self::GivesBack)
    }
}

/// How the free GPUs are offered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cut {
    /// Any number of them.
    Any,
    /// One, two, four or eight.
    Powers,
    /// The same, of neighbours only.
    Neighbours,
}

/// A list of the marketplace's. It can show for a while what was before a change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum List {
    Machine,
    Instances,
    Renters,
    Offers,
}

/// As long as hostmux expects of a marketplace's lists, in seconds.
const LAG: u64 = 12;

#[derive(Clone, Debug)]
struct Case {
    gpus: Vec<Has>,
    /// The GPUs that can be rented although a block has them.
    dead: BTreeSet<usize>,
    cut: Cut,
    least: usize,
    /// How much older than the truth each list is, in seconds.
    lags: [u64; 4],
    /// How long each answer takes, in seconds.
    answer: u64,
    /// How long what a block has goes on being offered, in seconds. It cannot be rented.
    takes: u64,
    /// Every other look at the offers shows all GPUs.
    flaps: bool,
    /// The block that is refused, counted from the rehearsal's hold on. Nothing is made then.
    refuses: Option<usize>,
    /// How long a search finds nothing at the start, in seconds.
    hides: u64,
    /// The state before.
    proof: Proof,
    events: Vec<(Event, usize)>,
}

/// Who has the GPUs there.
#[derive(Clone, Default, PartialEq)]
struct Taken {
    /// Each renter with a number of their own.
    rented: BTreeMap<usize, (Class, usize)>,
    /// What the host's own instances have, blocks apart.
    own: BTreeMap<usize, usize>,
    /// Since when a block has each.
    blocked: BTreeMap<usize, Duration>,
    is_unlisted: bool,
    is_short: bool,
    least: usize,
}

struct State {
    now: Taken,
    /// What was before, with the time at which it was over.
    before: Vec<(Duration, Taken)>,
    due: Vec<(Event, usize)>,
    /// The marketplace was read or changed so often.
    steps: usize,
    /// The coordinator was asked so often.
    asked: usize,
    /// How many came.
    comers: usize,
    /// The rehearsal's block had a GPU that could be rented all the same.
    has_leaked: bool,
    /// How many blocks were asked for since the rehearsal's hold, if there was one.
    blocks: Option<usize>,
    has_refused: bool,
    /// From when on a search finds something.
    shows_at: Duration,
    /// The last look at the offers said that the machine is not listed, and a GPU was taken
    /// after it.
    is_unlisted: bool,
    took_unlisted: bool,
    /// When each look began and ended that found something blocked from the start.
    looks: Vec<(Duration, Duration)>,
}

struct Market {
    name: Marketplace,
    gpus: Vec<GpuId>,
    case: Case,
    looks: AtomicUsize,
    clock: Arc<ManualClock>,
    state: Mutex<State>,
    /// It looks by itself now and then, also while the marketplace is read.
    coordinator: OnceLock<Weak<Coordinator>>,
}

impl Market {
    /// What the marketplace offers an on-demand renter, if a block needs so long to take
    /// something off.
    fn on_offer(&self, taken: &Taken, at: Duration, takes: Duration) -> Vec<usize> {
        let is_kept = |slot: &usize| {
            let since = taken.blocked.get(slot);
            !self.case.dead.contains(slot) && since.is_some_and(|since| at >= *since + takes)
        };
        let is_firm = |slot: &usize| {
            let renter = taken.rented.get(slot);
            renter.is_some_and(|it| it.0 == Class::OnDemand) || taken.own.contains_key(slot)
        };
        (0..self.gpus.len())
            .filter(|slot| !taken.is_unlisted && !is_firm(slot) && !is_kept(slot))
            .collect()
    }

    /// The sizes of what is offered.
    fn sizes(&self, slots: &[usize], least: usize) -> BTreeSet<usize> {
        let has_neighbours = |size: usize| {
            let mut starts = (0..self.gpus.len()).step_by(size);
            starts.any(|at| (at..at + size).all(|slot| slots.contains(&slot)))
        };
        let is_size = |size: &usize| match self.case.cut {
            Cut::Any => true,
            Cut::Powers => size.is_power_of_two(),
            Cut::Neighbours => size.is_power_of_two() && has_neighbours(*size),
        };
        (least..=slots.len()).filter(is_size).collect()
    }

    /// Changes who has what, and keeps what was before.
    fn change(&self, state: &mut State, change: impl FnOnce(&mut Taken)) {
        let was = state.now.clone();
        change(&mut state.now);
        if was != state.now {
            state.before.push((self.clock.elapsed(), was));
        }
    }

    /// What a list shows now, and of when that is.
    fn shown(&self, list: List) -> (Taken, Duration) {
        let state = self.state.lock().unwrap();
        let lag = Duration::from_secs(self.case.lags[list as usize]);
        let at = self.clock.elapsed().saturating_sub(lag);
        let mut before = state.before.iter();
        let was = before.find(|(until, _)| at < *until);
        (was.map_or(&state.now, |(_, was)| was).clone(), at)
    }

    /// Between two things that the marketplace does or says.
    fn step(&self) {
        let mut state = self.state.lock().unwrap();
        state.steps += 1;
        let steps = state.steps;
        let is_due = |(event, at): &(Event, usize)| !event.is_a_hold() && steps > *at;
        while let Some(at) = state.due.iter().position(is_due) {
            let (event, _) = state.due.remove(at);
            self.happens(&mut state, event);
        }
    }

    fn happens(&self, state: &mut State, event: Event) {
        let first = |class| {
            let mut rented = state.now.rented.iter();
            let renter = rented.find(|(_, has)| has.0 == class);
            renter.map(|(slot, has)| (*slot, *has))
        };
        let mut free = self.on_offer(&state.now, self.clock.elapsed(), Duration::ZERO);
        free.retain(|slot| !state.now.rented.contains_key(slot));
        state.comers += 1;
        let comer = state.comers;
        let taken: Box<dyn FnOnce(&mut Taken)> = match event {
            Event::Comes(class, is_first) => {
                let slot = if is_first { free.first() } else { free.last() };
                let Some(slot) = slot.copied() else { return };
                Box::new(move |taken| {
                    taken.rented.insert(slot, (class, comer));
                })
            }
            Event::Goes(class) => {
                let Some((slot, _)) = first(class) else {
                    return;
                };
                Box::new(move |taken| {
                    taken.rented.remove(&slot);
                })
            }
            Event::Turns(class) => {
                let Some((slot, (_, number))) = first(class) else {
                    return;
                };
                let other = match class {
                    Class::OnDemand => Class::Interruptible,
                    Class::Interruptible => Class::OnDemand,
                };
                Box::new(move |taken| {
                    taken.rented.insert(slot, (other, number));
                })
            }
            Event::HostComes => {
                let Some(slot) = free.first().copied() else {
                    return;
                };
                Box::new(move |taken| {
                    taken.own.insert(slot, comer);
                })
            }
            Event::HostGoes => Box::new(|taken| {
                taken.own.pop_first();
            }),
            Event::Unlists => Box::new(|taken| taken.is_unlisted = true),
            Event::Lists => Box::new(|taken| taken.is_unlisted = false),
            Event::Loses => Box::new(|taken| taken.is_short = true),
            Event::Least(least) => Box::new(move |taken| taken.least = least),
            Event::Takes | Event::GivesBack => return,
        };
        self.change(state, taken);
    }

    /// One answer of the marketplace's.
    fn answers(&self, list: List) -> (Taken, Duration) {
        self.step();
        self.clock.advance(Duration::from_secs(self.case.answer));
        let shown = self.shown(list);
        self.step();
        shown
    }

    /// What is read of an offer: one after another, as the marketplace has no way to
    /// say it all at once.
    fn offers(&self) -> Offers {
        if let Some(coordinator) = self.coordinator.get().and_then(Weak::upgrade) {
            coordinator.tick();
        }
        let begun = self.clock.elapsed();
        let is_blocked = !self.state.lock().unwrap().now.blocked.is_empty();
        let machine = self.answers(List::Machine).0;
        let is_listed = !machine.is_unlisted;
        let instances = self.answers(List::Instances).0;
        let renters = self.answers(List::Renters).0.rented;
        // Whoever is there, each with a number, as the lists name them.
        let who = vec![format!("{renters:?}"), format!("{:?}", instances.own)];
        let count = |class| renters.values().filter(|has| has.0 == class).count();
        let (offers, at) = self.answers(List::Offers);
        let takes = Duration::from_secs(self.case.takes);
        let mut offered = self.sizes(&self.on_offer(&offers, at, takes), offers.least);
        let looks = self.looks.fetch_add(1, Ordering::Relaxed);
        if self.case.flaps && looks % 2 == 0 {
            offered = (1..=self.gpus.len()).collect();
        }
        {
            let mut state = self.state.lock().unwrap();
            state.is_unlisted = !is_listed;
            if self.clock.elapsed() < state.shows_at {
                offered.clear();
            }
        }
        if is_blocked {
            let look = (begun, self.clock.elapsed());
            self.state.lock().unwrap().looks.push(look);
        }
        Offers {
            is_listed,
            gpus: self.gpus.len() - usize::from(machine.is_short),
            offered,
            rented: count(Class::OnDemand),
            displaceable: count(Class::Interruptible),
            blocked: instances.blocked.len(),
            blocks: instances.blocked.len(),
            own: instances.own.len(),
            renters: count(Class::OnDemand) + count(Class::Interruptible),
            short_of: None,
            who,
        }
    }

    /// Whether a block has a GPU that can be rented all the same.
    fn leaks(&self, state: &State) -> bool {
        let mut blocked = state.now.blocked.keys();
        blocked.any(|slot| self.case.dead.contains(slot))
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
        let id = |slot: &usize| self.0.gpus[*slot].clone();
        self.0.step();
        let state = self.0.state.lock().unwrap();
        // It knows which blocks it made, and who else is there only from the lists.
        let blocked = state.now.blocked.keys().map(id).collect();
        drop(state);
        self.0.step();
        let is_unlisted = self.0.shown(List::Machine).0.is_unlisted;
        let renters = self.0.shown(List::Renters).0.rented;
        let rented = renters.iter();
        let state = self.0.state.lock().unwrap();
        Ok(Observation {
            rentals: rented.map(|(slot, has)| (id(slot), has.0)).collect(),
            blocked,
            // A container of the host's own has it.
            busy: state.now.own.keys().map(id).collect(),
            off_market: is_unlisted && renters.is_empty(),
            ..Observation::default()
        })
    }

    fn block(&self, block: &Block) -> Result<(), AdapterError> {
        self.0.step();
        if !block.gpus.is_empty() {
            let mut state = self.0.state.lock().unwrap();
            if let Some(blocks) = &mut state.blocks {
                *blocks += 1;
                if self.0.case.refuses == Some(*blocks - 1) {
                    state.has_refused = true;
                    return Err(AdapterError::Failed("it makes no block".to_owned()));
                }
            }
            // It blocks every GPU that nobody has, as the whole machine is wanted.
            let now = self.0.clock.elapsed();
            let had = state.now.blocked.len();
            self.0.change(&mut state, |taken| {
                for slot in 0..self.0.gpus.len() {
                    if !taken.rented.contains_key(&slot) && !taken.own.contains_key(&slot) {
                        taken.blocked.entry(slot).or_insert(now);
                    }
                }
            });
            state.has_leaked |= self.0.leaks(&state);
            if state.now.blocked.len() > had {
                // The adapter for Vast proves a new block before it says that it is there, by
                // lists that are read so long after it. So whoever came and left before the
                // block, and is listed late, is never listed after it.
                self.0.clock.advance(Duration::from_secs(LAG));
            }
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
    before: Sharing,
    after: Sharing,
    has_leaked: bool,
    has_refused: bool,
    took_unlisted: bool,
    looks: Vec<(Duration, Duration)>,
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
    let firm = having(Has::OnDemand).map(|at| (at, (Class::OnDemand, 0)));
    let soft = having(Has::Interruptible).map(|at| (at, (Class::Interruptible, 0)));
    let clock = Arc::new(ManualClock::default());
    let market = Arc::new(Market {
        name: name("vast"),
        gpus: gpus.clone(),
        case: case.clone(),
        looks: AtomicUsize::new(0),
        clock: clock.clone(),
        coordinator: OnceLock::new(),
        state: Mutex::new(State {
            now: Taken {
                rented: firm.chain(soft).collect(),
                own: having(Has::Host).map(|at| (at, 0)).collect(),
                least: case.least,
                ..Taken::default()
            },
            before: Vec::new(),
            due: Vec::new(),
            steps: 0,
            asked: 0,
            comers: 0,
            has_leaked: false,
            blocks: None,
            has_refused: false,
            shows_at: Duration::ZERO,
            is_unlisted: false,
            took_unlisted: false,
            looks: Vec::new(),
        }),
    });
    let disk = Arc::new(Disk::default());
    let parts = coordinator::Parts {
        machine,
        adapters: vec![Arc::new(Shared(market.clone()))],
        cooperating: vec![name("another")],
        clock: clock.clone(),
        storage: Box::new(SharedDisk(disk.clone())),
        alerts: Arc::new(Heard::default()),
        priority: Priority::NeverDisplace,
        checks: Vec::new(),
        settings_digest: None,
    };
    let coordinator = Arc::new(Coordinator::start(parts, disk.book()));
    // Holds that were there before the last rehearsal failed stay.
    for at in having(Has::Another) {
        let mut request = standing(gpus[at].as_str());
        request.reference = Reference::try_from(format!("beside-{at}").as_str()).expect("one");
        coordinator
            .create_hold(&Caller::Host, &request)
            .expect("a hold");
    }
    if case.proof != Proof::NotYetProven {
        // An earlier one, on a GPU that is free.
        let free = having(Has::Nobody).next().expect("a free GPU");
        let wanted = json!({ "gpus": [gpus[free].as_str()] });
        let (_, hold) = answer(&coordinator, "/v1/holds", Some(&wanted));
        let path = format!("/v1/holds/{}/release", hold["id"].as_str().expect("one"));
        let outcome = match case.proof {
            Proof::Failed => "failed",
            _ => "passed",
        };
        answer(&coordinator, &path, Some(&json!({ "outcome": outcome })));
        assert_eq!(disk.book().sharing.state, case.proof);
    }
    // All of that is long ago.
    clock.advance(Duration::from_secs(600));
    coordinator.tick();
    let before = disk.book().sharing;
    {
        let mut state = market.state.lock().unwrap();
        (state.steps, state.asked, state.due) = (0, 0, case.events.clone());
        state.has_leaked = false;
        state.shows_at = clock.elapsed() + Duration::from_secs(case.hides);
    }
    market
        .coordinator
        .set(Arc::downgrade(&coordinator))
        .expect("it is set once");

    let host = SimulatedHost::ready();
    let settings = json!({ "format": 1, "watched": [{ "marketplace": "vast" }] });
    host.put(SETTINGS, &settings.to_string());
    let (asked, time) = (market.clone(), clock.clone());
    let theirs = coordinator.clone();
    host.set_coordinator(Some(Arc::new(move |_, path, body| {
        time.advance(TICK);
        theirs.tick();
        let due = {
            let mut state = asked.state.lock().unwrap();
            state.asked += 1;
            let now = state.asked;
            let is_due = |(event, at): &(Event, usize)| event.is_a_hold() && now > *at;
            let at = state.due.iter().position(is_due);
            at.map(|at| state.due.remove(at).0)
        };
        let host = Caller::Host;
        let view = || theirs.view(&host).gpus.expect("the GPUs");
        match due {
            Some(Event::Takes) => {
                if let Some(gpu) = view().iter().rev().find(|gpu| gpu.available) {
                    let _ = theirs.create_hold(&host, &standing(gpu.id.as_str()));
                }
            }
            Some(_) => {
                let view = view();
                let mut holds = view.iter().flat_map(|gpu| &gpu.holds);
                if let Some(hold) = holds.find(|hold| hold.marketplace == name("another")) {
                    theirs
                        .release_hold(&host, &hold.id, None)
                        .expect("a release");
                }
            }
            None => {}
        }
        if path == "/v1/holds" {
            // What another one's block had says nothing of this one's.
            let mut state = asked.state.lock().unwrap();
            state.has_leaked = false;
            state.blocks = Some(0);
            state.took_unlisted |= state.is_unlisted;
        }
        let answer = answer(&theirs, path, body);
        if path == "/v1/holds" {
            let mut state = asked.state.lock().unwrap();
            state.has_leaked |= asked.leaks(&state);
        }
        Ok(answer)
    })));
    let text = include_str!("../marketplaces.yaml");
    let list = list::read(text).expect("the list");
    let kit = Kit::new(list, |_| true, vec![Box::new(Shared(market.clone()))]);
    let nobody = Typist::default();
    let run = run_at(&clock, &host, &kit, &["verify", "--rehearse"], nobody, true);
    let state = market.state.lock().unwrap();
    Shown {
        before,
        after: disk.book().sharing,
        has_leaked: state.has_leaked,
        has_refused: state.has_refused,
        took_unlisted: state.took_unlisted,
        looks: state.looks.clone(),
        text: run.text(),
        steps: state.steps,
        asked: state.asked,
    }
}

/// Every mix of who has the GPUs of a machine with up to `most` of them, with one free.
fn mixes(most: usize) -> Vec<Vec<Has>> {
    let all = [
        Has::OnDemand,
        Has::Interruptible,
        Has::Another,
        Has::Host,
        Has::Nobody,
    ];
    let mut mixes = vec![vec![]];
    let mut found = Vec::new();
    for _ in 0..most {
        let longer = |mix: &Vec<Has>| {
            // Each mix comes in one order. The random cases have the others.
            let last = mix.last();
            let from = last.map_or(0, |last| all.iter().position(|it| it == last).unwrap());
            let mix = mix.clone();
            let next = all[from..].iter();
            next.map(move |has| [&mix[..], &[*has]].concat())
        };
        mixes = mixes.iter().flat_map(longer).collect();
        let with_a_free_one = mixes.iter().filter(|mix| mix.ends_with(&[Has::Nobody]));
        found.extend(with_a_free_one.cloned());
    }
    found
}

/// Whether the machine is one of which a rehearsal can tell: nobody is there but renters
/// who stay, and a GPU is offered by itself.
fn is_plain(case: &Case) -> bool {
    let is_quiet = |has: &Has| matches!(has, Has::Nobody | Has::OnDemand);
    case.gpus.iter().all(is_quiet) && case.least == 1
}

/// Whether one look takes so long that there is no time for enough of them.
fn is_slow(case: &Case) -> bool {
    case.answer >= 8
}

/// What is wrong with how a case ended, if anything.
fn fault(case: &Case, shown: &Shown) -> Option<String> {
    let works = case.dead.is_empty();
    let has_changed = shown.before != shown.after;
    let (before, after) = (shown.before.state, shown.after.state);
    let is_open = ["rehearsal is deferred", "rehearsal went cannot be told"];
    let is_open = is_open.iter().any(|words| shown.text.contains(words));
    let why = if has_changed && after == Proof::Proven && shown.has_leaked {
        "proven, and what is blocked can be rented"
    } else if has_changed && after == Proof::Failed && works {
        "failed, and the block works"
    } else if has_changed && is_open {
        "it could not be told, and something was written"
    } else if shown.took_unlisted {
        "a GPU was taken of a machine that is not listed"
    } else if !case.events.is_empty() || (is_open && is_slow(case)) {
        return None;
    } else {
        // With nobody who comes or goes it is known what has to come out.
        let expected = match (is_plain(case), works) {
            _ if shown.has_refused => before,
            (true, true) => Proof::Proven,
            (true, false) => Proof::Failed,
            (false, _) => before,
        };
        if after == expected {
            return None;
        }
        "nobody came or went, and it is not what it has to be"
    };
    let text = &shown.text;
    Some(format!("{why}: {case:?}: {before:?} to {after:?}\n{text}"))
}

/// Plays every case on all of the computer's processors. `look` is given each index and
/// says whether there is one.
fn play_all(look: impl Fn(usize) -> bool + Sync) {
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let threads = std::thread::available_parallelism().map_or(4, usize::from);
        let play = || while look(next.fetch_add(1, Ordering::Relaxed)) {};
        let threads: Vec<_> = (0..threads).map(|_| scope.spawn(play)).collect();
        for thread in threads {
            thread.join().expect("no panic");
        }
    });
}

/// Whether all cases are played. `make model` does, and a test run plays some.
fn is_thorough() -> bool {
    std::env::var("CASES").as_deref() == Ok("all")
}

#[track_caller]
fn judge(what: &str, played: usize, faults: Mutex<Vec<String>>) {
    let faults = faults.into_inner().unwrap();
    let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
    for fault in &faults {
        *kinds.entry(fault.split(": ").next().unwrap()).or_default() += 1;
    }
    println!("{what}: {played} cases, {} wrong: {kinds:?}", faults.len());
    let some: Vec<&String> = faults.iter().take(3).collect();
    assert!(faults.is_empty(), "{} are wrong: {some:#?}", faults.len());
}

/// One thing that happens, at every step, on every machine with up to four GPUs.
#[test]
fn whatever_happens_at_whatever_step_it_is_not_taken_for_the_block() {
    let mut events = vec![
        Event::Takes,
        Event::GivesBack,
        Event::HostComes,
        Event::HostGoes,
        Event::Unlists,
        Event::Loses,
        Event::Least(2),
        Event::Least(4),
    ];
    for class in [Class::OnDemand, Class::Interruptible] {
        events.extend([Event::Comes(class, true), Event::Comes(class, false)]);
        events.extend([Event::Goes(class), Event::Turns(class)]);
    }
    // One list is old, or all are, and answers are quick or slow.
    let times = [
        ([0; 4], 0),
        ([0, LAG, 0, 0], 0),
        ([0, 0, LAG, 0], 4),
        ([0, 0, 0, LAG], 0),
        ([LAG; 4], 2),
        ([LAG, 0, LAG, 0], 8),
    ];
    let mut cases = Vec::new();
    for gpus in mixes(4) {
        let all: BTreeSet<usize> = (0..gpus.len()).collect();
        let last = BTreeSet::from([gpus.len() - 1]);
        for dead in [BTreeSet::new(), all, last] {
            for (index, (lags, answer)) in times.into_iter().enumerate() {
                for proof in [Proof::NotYetProven, Proof::Failed] {
                    cases.push(Case {
                        gpus: gpus.clone(),
                        dead: dead.clone(),
                        cut: [Cut::Any, Cut::Powers, Cut::Neighbours][index % 3],
                        least: 1,
                        lags,
                        answer,
                        takes: 0,
                        flaps: false,
                        refuses: None,
                        hides: 0,
                        proof,
                        events: Vec::new(),
                    });
                }
            }
        }
    }
    // A prime number, so that over the cases every step has its turn.
    let one_of = if is_thorough() { 1 } else { 97 };
    let (played, faults) = (AtomicUsize::new(0), Mutex::new(Vec::new()));
    let look = |case: &Case| {
        let shown = play(case);
        played.fetch_add(1, Ordering::Relaxed);
        faults.lock().unwrap().extend(fault(case, &shown));
        shown
    };
    play_all(|index| {
        let Some(case) = cases.get(index) else {
            return false;
        };
        let shown = look(case);
        let mut count = index;
        for event in &events {
            let steps = match event.is_a_hold() {
                true => shown.asked,
                false => shown.steps,
            };
            for at in 0..steps {
                count += 1;
                if count % one_of == 0 {
                    look(&Case {
                        events: vec![(*event, at)],
                        ..case.clone()
                    });
                }
            }
        }
        true
    });
    judge("one event", played.into_inner(), faults);
}

struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % sides
    }

    fn one<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.roll(of.len())]
    }
}

/// A machine with up to eight GPUs, and up to three things that happen.
fn deal(seed: usize) -> Case {
    let mut dice = Dice((seed as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    dice.roll(2);
    let count = 1 + dice.roll(8);
    // Every other machine is one of which it can be told.
    let who: &[Has] = match dice.roll(2) {
        0 => &[Has::Nobody, Has::OnDemand],
        _ => &[
            Has::Nobody,
            Has::Nobody,
            Has::OnDemand,
            Has::Interruptible,
            Has::Another,
            Has::Host,
        ],
    };
    let mut gpus: Vec<Has> = (0..count).map(|_| dice.one(who)).collect();
    let free = dice.roll(count);
    gpus[free] = Has::Nobody;
    let dead = match dice.roll(3) {
        0 => BTreeSet::new(),
        1 => (0..count).collect(),
        _ => {
            let some = (0..count).filter(|slot| *slot == free || dice.roll(2) == 0);
            some.collect()
        }
    };
    let mut events = Vec::new();
    for _ in 0..dice.roll(4) {
        let class = dice.one(&[Class::OnDemand, Class::Interruptible]);
        let event = match dice.roll(12) {
            0..=2 => Event::Comes(class, dice.roll(2) == 0),
            3 | 4 => Event::Goes(class),
            5 => Event::Turns(class),
            6 => Event::HostComes,
            7 => Event::HostGoes,
            8 => Event::Takes,
            9 => Event::GivesBack,
            10 => dice.one(&[Event::Unlists, Event::Lists]),
            _ => Event::Least(1 + dice.roll(4)),
        };
        // Nothing that a marketplace shows tells of a least offer that is there only while
        // the block is. So the host changes it once.
        let is_least = |event: &Event| matches!(event, Event::Least(_));
        if !is_least(&event) || !events.iter().any(|(it, _)| is_least(it)) {
            events.push((event, dice.roll(150)));
        }
    }
    let lags = [0; 4].map(|_: u64| dice.one(&[0, 0, 3, 7, LAG]));
    let mut case = Case {
        gpus,
        dead,
        cut: dice.one(&[Cut::Any, Cut::Powers, Cut::Neighbours]),
        least: dice.one(&[1, 1, 1, 1, 1, 2]),
        lags,
        answer: dice.one(&[0, 0, 1, 2, 4, 8, 20]),
        takes: dice.one(&[0, 0, 0, 10, 40, 70]),
        flaps: false,
        refuses: None,
        hides: 0,
        proof: dice.one(&[Proof::NotYetProven, Proof::Failed, Proof::Proven]),
        events,
    };
    match dice.roll(8) {
        0 => case.refuses = Some(dice.roll(3) / 2),
        1 => {
            // It waits for the offers, and the listing or a GPU can go and come meanwhile.
            case.hides = dice.one(&[10, 30, 80]);
            let gone = dice.one(&[Event::Unlists, Event::Unlists, Event::Loses]);
            case.events.push((gone, dice.roll(80)));
            case.events.push((Event::Lists, dice.roll(150)));
        }
        _ => {}
    }
    case
}

/// How often a block that works is proven, by who was there at the start.
#[derive(Default)]
struct Tally(BTreeMap<(&'static str, usize), (usize, usize)>);

impl Tally {
    fn count(&mut self, case: &Case, shown: &Shown) {
        let has = |who| case.gpus.contains(&who);
        let start = if is_slow(case) {
            "whoever is there, and answers take 8 seconds or more each"
        } else if shown.has_refused || case.hides > 0 {
            "a block that is refused, or offers that are not there at first"
        } else if case.least > 1 {
            "no GPU offered by itself"
        } else if has(Has::Another) {
            "another marketplace's hold"
        } else if has(Has::Interruptible) {
            "an interruptible renter"
        } else if has(Has::Host) {
            "an instance of the host's own"
        } else if has(Has::OnDemand) {
            "on-demand renters and free GPUs"
        } else {
            "free GPUs alone"
        };
        let row = self.0.entry((start, case.events.len())).or_default();
        row.0 += 1;
        let is_new = shown.before != shown.after;
        row.1 += usize::from(is_new && shown.after.state == Proof::Proven);
    }
}

/// Several things that happen, beside lists that are old at once, slow answers, and a
/// block that takes its time.
#[test]
fn however_much_happens_it_is_not_taken_for_the_block() {
    let count = if is_thorough() { 400_000 } else { 6_000 };
    let faults = Mutex::new(Vec::new());
    let tally = Mutex::new(Tally::default());
    play_all(|seed| {
        if seed >= count {
            return false;
        }
        let case = deal(seed);
        let shown = play(&case);
        faults.lock().unwrap().extend(fault(&case, &shown));
        if case.dead.is_empty() {
            tally.lock().unwrap().count(&case, &shown);
        }
        true
    });
    for ((start, events), (played, proven)) in tally.into_inner().unwrap().0 {
        println!("{start}, {events} events: {proven} of {played} proven");
    }
    judge("up to three events", count, faults);
}

/// A renter is listed late, and only after the hold. Either they were there before a listing
/// that has ended, where no block was made, or they came and left right before the block.
/// Neither got in through it. The random cases show this in few of a million.
#[test]
fn who_came_before_the_hold_did_not_get_in_through_the_block() {
    let (bids, firm) = (Class::Interruptible, Class::OnDemand);
    let comes = |class, at| (Event::Comes(class, true), at);
    let (ends, begins) = (Event::Unlists, Event::Lists);
    let cases = [
        // How long the offers are awaited, the time of an answer, and what happens.
        (30, 0, 7, vec![comes(bids, 45), (ends, 51), (begins, 106)]),
        (30, 1, 7, vec![comes(bids, 30), (ends, 30), (begins, 63)]),
        (
            80,
            2,
            LAG,
            vec![comes(firm, 57), (Event::Goes(firm), 87), (ends, 57)],
        ),
        (0, 0, 7, vec![comes(bids, 7), (Event::Goes(bids), 17)]),
        (0, 0, LAG, vec![comes(bids, 3), (Event::Goes(bids), 6)]),
        (10, 0, LAG, vec![comes(firm, 2), (Event::Goes(firm), 9)]),
    ];
    for (hides, answer, late, events) in cases {
        let case = Case {
            gpus: vec![Has::Nobody],
            dead: BTreeSet::new(),
            cut: Cut::Any,
            least: 1,
            lags: [3, 3, late, 0],
            answer,
            takes: 0,
            flaps: false,
            refuses: None,
            hides,
            proof: Proof::NotYetProven,
            events,
        };
        let shown = play(&case);
        assert_eq!(fault(&case, &shown), None);
    }
}

/// Marketplaces answer slowly, and time in which nobody looks shows nothing. So it counts
/// from the end of the first look at what is gone to the start of the last one.
#[test]
fn what_is_gone_has_to_stay_so_between_two_looks() {
    for answer in 0..=5 {
        let case = Case {
            gpus: vec![Has::Nobody, Has::Nobody],
            dead: BTreeSet::new(),
            cut: Cut::Any,
            least: 1,
            lags: [0; 4],
            answer,
            takes: 0,
            flaps: false,
            refuses: None,
            hides: 0,
            proof: Proof::NotYetProven,
            events: Vec::new(),
        };
        let shown = play(&case);
        assert_eq!(shown.after.state, Proof::Proven, "{}", shown.text);
        let (first, last) = (shown.looks.first(), shown.looks.last());
        let (first, last) = (first.expect("a look"), last.expect("a look"));
        let between = last.0.saturating_sub(first.1);
        assert!(between >= Duration::from_secs(15), "{answer}: {between:?}");
    }
}

/// What a block has may leave the offers until 90 seconds after it. Whatever was read before
/// that is no failure, however long the look took that read it.
#[test]
fn what_was_read_before_its_time_is_no_failure() {
    for takes in [60, 75, 85, 89] {
        for answer in 0..=25 {
            let case = Case {
                gpus: vec![Has::Nobody, Has::Nobody],
                dead: BTreeSet::new(),
                cut: Cut::Any,
                least: 1,
                lags: [0; 4],
                answer,
                takes,
                flaps: false,
                refuses: None,
                hides: 0,
                proof: Proof::NotYetProven,
                events: Vec::new(),
            };
            let shown = play(&case);
            assert_ne!(
                shown.after.state,
                Proof::Failed,
                "{takes} {answer}: {}",
                shown.text
            );
        }
    }
}

/// A failure needs a look that began when the block had its time, also where the looks are so
/// slow that few of them are made.
#[test]
fn a_failure_is_said_only_of_a_look_that_began_late_enough() {
    for answer in 0..=25 {
        let case = Case {
            gpus: vec![Has::Nobody, Has::Nobody],
            dead: [0, 1].into(),
            cut: Cut::Any,
            least: 1,
            lags: [0; 4],
            answer,
            takes: 0,
            flaps: false,
            refuses: None,
            hides: 0,
            proof: Proof::NotYetProven,
            events: Vec::new(),
        };
        let shown = play(&case);
        assert_eq!(shown.after.state, Proof::Failed, "{answer}: {}", shown.text);
        let (first, last) = (shown.looks.first(), shown.looks.last());
        let (first, last) = (first.expect("a look"), last.expect("a look"));
        // The first one begins two seconds after the hold.
        let after = last.0.saturating_sub(first.0) + Duration::from_secs(2);
        assert!(after >= Duration::from_secs(90), "{answer}: {after:?}");
    }
}

/// Offers that never say the same for long are no ground for anything, and are not
/// looked at for ever.
#[test]
fn offers_that_flap_decide_nothing() {
    for works in [true, false] {
        let case = Case {
            gpus: vec![Has::Nobody, Has::Nobody],
            dead: if works {
                BTreeSet::new()
            } else {
                [0, 1].into()
            },
            cut: Cut::Any,
            least: 1,
            lags: [0; 4],
            answer: 0,
            takes: 0,
            // Whatever is blocked is offered again in every other look.
            flaps: works,
            refuses: None,
            hides: 0,
            proof: Proof::NotYetProven,
            events: Vec::new(),
        };
        let shown = play(&case);
        let expected = match works {
            true => Proof::NotYetProven,
            false => Proof::Failed,
        };
        assert_eq!(shown.after.state, expected, "{}", shown.text);
    }
}
