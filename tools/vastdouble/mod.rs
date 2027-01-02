//! A double of the part of Vast that hostmux talks to: its HTTP API, the
//! allocator behind it and the containers it starts on the machine.
//!
//! It exists for tests, which include it as a module. It speaks HTTP on
//! 127.0.0.1 and takes its time from a test's clock, so nothing waits. It
//! answers in the shapes that Vast was seen to answer in. The numbers are
//! invented.
//!
//! What it copies because a wrong adapter would trip over it:
//!
//! - Whoever rents first has the GPU, and a later rental of it is refused.
//! - An on-demand rental pauses an interruptible one when nothing is idle, or
//!   sooner if a test says so, and the paused one resumes when it ends.
//! - A machine's contracts leave out the host's own rentals.
//! - A container starts and ends some 20 seconds after its rental does.
//! - A key without `instance_read` gets an empty list and no refusal.
//! - A request that comes too soon after one of its kind gets a 429, in either of
//!   two shapes.
//! - A new rental of the host's shows in the host's list only after a while.
//! - A listing takes `machine_write` alone, is made and changed by one call, and
//!   shows its price, minimum bid and end date in the machine's own row, and those for
//!   disk and traffic and the discount too. It does not show there how much disk it offers
//!   as volumes, and a price for disk of 0.1 can read a tiny bit less.
//! - A listing can lack any of the three, as one that was made in Vast's console
//!   without an end date, which stays open. One whose end date has passed takes no
//!   new renter, and is still listed here
//!   (<https://docs.vast.ai/host/hosting-overview>). Another page of Vast's says that
//!   it is taken down then (<https://docs.vast.ai/host/cli/list-machine>). A machine
//!   without a listing is played too, so a test has both.
//!
//! What Vast documents and nobody saw yet is played both ways: how it refuses a
//! listing, and whether it extends renters' contracts.

#[allow(
    clippy::duplicate_mod,
    reason = "a test can include more than one double"
)]
#[path = "../hangup.rs"]
mod hangup;

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use hostmux::clock::{Clock, ManualClock};
use hostmux::machine::{Container, Gpu, Inventory, Machine, MachineError, Reading};
use hostmux::names::{Class, GpuId};
use hostmux::threads;
use serde_json::{Value, json};

/// The machine that hostmux runs on, as Vast numbers it here.
pub const MACHINE: u64 = 4100;
/// Another machine of the same account.
pub const OTHER_MACHINE: u64 = 4200;
/// A key with just the permissions that the coordinator needs.
pub const KEY: &str = "invented-key-of-the-coordinator";
/// A key that can only list and price.
pub const SETUP_KEY: &str = "invented-key-that-lists";
/// What the answer to a new rental holds and nobody may repeat.
pub const INSTANCE_KEY: &str = "invented-key-of-an-instance";

/// How long a container starts or ends after its rental.
pub const CONTAINER_LAG: Duration = Duration::from_secs(20);
/// How long Vast goes on showing a renter that it paused as running, or an
/// instance that was destroyed.
pub const LIST_LAG: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Owner {
    Host,
    Renter,
}

struct Rental {
    id: u64,
    machine: u64,
    owner: Owner,
    class: Class,
    slots: Vec<u32>,
    disk: f64,
    label: Option<String>,
    is_running: bool,
    made: Duration,
    /// When it last started or stopped.
    since: Duration,
    /// Vast stopped it for someone else, and starts it again.
    is_paused: bool,
    /// Vast resumed it.
    was_paused: bool,
}

/// A rental that is over, for what of it is still to be seen.
struct Ended {
    rental: Rental,
    at: Duration,
}

impl Host {
    /// Whether it takes new renters. Without an end date it does for good.
    fn is_open(&self, now: u64) -> bool {
        let ends = self.terms["end_date"].as_u64();
        self.is_listed && ends.is_none_or(|ends| now < ends)
    }
}

struct Host {
    gpus: u32,
    is_listed: bool,
    disk: f64,
    /// Changes with every rental, and with it the numbers of the offers.
    offers: u64,
    /// The listing's values, as they were last sent.
    terms: Value,
    /// When they show.
    shows_at: Duration,
}

/// What becomes of the next request to list. Later ones are as they should be.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Listing {
    /// It is made, and Vast says so.
    #[default]
    Made,
    /// The connection breaks before Vast does anything.
    Lost,
    /// It is made, and the connection breaks before the answer.
    MadeAndLost,
    /// It is made, and the answer has this status and says nothing.
    MadeAndVague(u16),
    /// The answer has this status, and nothing is made.
    Refused(u16),
    /// The answer has the status 200 and says no, and nothing is made.
    SaysNo,
    /// Vast says that it is made, and it is not.
    NotMade,
}

type Step = Box<dyn FnOnce(&Double) + Send>;

struct State {
    hosts: BTreeMap<u64, Host>,
    rentals: Vec<Rental>,
    ended: Vec<Ended>,
    keys: BTreeMap<String, BTreeSet<String>>,
    next_id: u64,
    pauses: u64,
    log: Vec<(String, String)>,
    unknown: Vec<String>,
    /// When the last request of each kind came.
    last: BTreeMap<String, Duration>,
    faults: Faults,
    /// The values of every request to list.
    listings: Vec<Value>,
    before_create: Option<Step>,
    before_list: Option<Step>,
    after_machine: Option<Step>,
    after_instances: Option<Step>,
    after_offers: Option<Step>,
    /// What is odd in the list of instances that is being read, page by page.
    odd_pages: Vec<Odd>,
    /// GPUs of this machine that someone has elsewhere, and what became of them.
    /// What was earned: the status and the answer as they are, and what each request asked for.
    earned: (u16, Value),
    earned_asked: Vec<String>,
    guarded: BTreeSet<u32>,
    /// Those of them that may be open until they are covered once.
    exposed: BTreeSet<u32>,
    /// The rentals that a renter started again since the last list of renters, and
    /// when that list was.
    started: BTreeSet<u64>,
    looked: Duration,
    /// Those of them that a block paused before the next.
    paused_unseen: BTreeSet<u64>,
    lost: Vec<String>,
    /// The pages that are no part of the API, each with its answer as it goes over the wire.
    /// Whether the connection breaks after it is the second.
    pages: BTreeMap<String, (Vec<u8>, bool)>,
    /// What was asked for of those.
    pages_asked: Vec<String>,
}

/// What one answer shows wrong, and the next one of its kind does not.
#[derive(Clone, Debug)]
pub struct Odd {
    /// "contracts" or "instances".
    pub list: &'static str,
    /// The one row that is odd, if it is not every one.
    pub id: Option<u64>,
    /// What it shows instead. Without anything, the row is left out.
    pub fields: Option<Value>,
    /// How many answers of its kind come before it and are right.
    pub after: u32,
}

impl Odd {
    /// The list without its odd rows.
    fn spoil(odd: &[Self], name: &str, rows: Vec<(u64, Value)>) -> Vec<Value> {
        let spoiled = rows.into_iter().filter_map(|(id, row)| {
            let mut odd = odd.iter();
            let odd = odd.find(|odd| odd.list == name && odd.id.is_none_or(|it| it == id));
            match odd {
                None => Some(row),
                Some(odd) => odd.fields.as_ref().map(|fields| patched(row, Some(fields))),
            }
        });
        spoiled.collect()
    }
}

/// What goes wrong, or is slow, until a test says otherwise.
#[derive(Clone, Debug)]
pub struct Faults {
    /// Every connection is accepted and none is answered.
    pub hangs: bool,
    /// So many more requests are heard. The connection of each later one breaks,
    /// as if the process had died.
    pub dies_after: Option<usize>,
    /// Every request is answered with this status.
    pub status: Option<u16>,
    /// After so many more requests, so many are answered with a 503.
    pub fails: Option<(u32, u32)>,
    /// How long an answer takes.
    pub latency: Duration,
    /// The least time between two requests of one kind. One that comes sooner
    /// gets a 429, which names the time if `names_interval` is set.
    pub interval: Duration,
    /// See `interval`.
    pub names_interval: bool,
    /// The 429 says instead how much longer to wait, in whole seconds.
    pub says_retry_after: bool,
    /// The one kind of request that `interval` is for, if it is not for all.
    pub only: Option<&'static str>,
    /// The search has no quota left.
    pub has_no_searches: bool,
    /// How long a renter whom Vast paused still shows as running.
    pub pause_lag: Duration,
    /// How long one whom Vast resumed still shows as stopped.
    pub resume_lag: Duration,
    /// How long a renter who has left still shows as running.
    pub end_lag: Duration,
    /// The allocator takes a GPU from an interruptible renter although another
    /// one is idle.
    pub takes_bids_first: bool,
    /// A search gives the offers of every machine.
    pub shows_all_offers: bool,
    /// Offers have one, two, four or eight GPUs.
    pub offers_are_cut: bool,
    /// No offer has fewer GPUs.
    pub least_offer: usize,
    /// A new rental is made, and the connection breaks before the answer. That
    /// happens once.
    pub loses_create_answer: bool,
    /// So many new rentals are answered with a number, and none is made.
    pub makes_nothing: u32,
    /// So many new rentals are answered with a 429 that names a wait of so many
    /// seconds.
    pub too_soon: (u32, u32),
    /// A new rental is answered with this status, and none is made.
    pub create_status: Option<u16>,
    /// The answer to a new rental gives this number instead of its own.
    pub wrong_id: Option<u64>,
    /// A new rental of the host's does not show in the list of instances.
    pub hides_instances: bool,
    /// How long it takes to show there.
    pub list_lag: Duration,
    /// What the next answers show wrong, once each.
    pub odd: Vec<Odd>,
    /// How many instances a page has.
    pub page: usize,
    /// Every instance is listed twice.
    pub lists_twice: bool,
    /// The page after a page is that page.
    pub repeats_page: bool,
    /// Destroying does nothing.
    pub keeps_instances: bool,
    /// Destroying is answered with this status and does nothing.
    pub refuses_destroy: Option<u16>,
    /// The list of a machine's contracts says that it is shortened.
    pub is_truncated: bool,
    /// The list of a machine's contracts says how many it leaves out.
    pub omitted: u32,
    /// Fields of a contract or an instance that differ from the truth.
    pub fields: BTreeMap<u64, Value>,
    /// The answer to a price for no machine, from a key that has or lacks
    /// nothing of note.
    pub price_answer: Option<(u16, &'static str)>,
    /// The answer to the end of no instance.
    pub nothing_answer: Option<(u16, &'static str)>,
    /// What becomes of the next request to list.
    pub listing: Listing,
    /// How long a listing that was made takes to show.
    pub listing_lag: Duration,
    /// How many contracts Vast says that a listing extended.
    pub extended: Option<u64>,
    /// Fields of the machine's own row that differ from the truth.
    pub machine: Option<Value>,
    /// Fields of every offer that differ from the truth.
    pub offer: Option<Value>,
    /// A search finds nothing.
    pub hides_offers: bool,
    /// A search leaves out offers with less disk than it asks for. Whether Vast does is not
    /// known.
    pub searches_by_disk: bool,
    /// The disk that each offer says it has, the smallest offer first, where they differ.
    pub offer_disks: Vec<f64>,
    /// How long a renter who comes takes to show in the list of contracts.
    pub rent_lag: Duration,
    /// What the host's own rentals have is offered all the same.
    pub ignores_blocks: bool,
    /// The same, for these GPUs alone.
    pub ignores_slots: Vec<u32>,
    /// How long reading the containers takes.
    pub slow_docker: Duration,
    /// Docker does not answer.
    pub has_no_docker: bool,
    /// Containers that Docker shows besides the right ones, or instead of them.
    pub containers: BTreeMap<u64, Vec<u32>>,
    /// The containers of the host's own rentals never come.
    pub loses_containers: bool,
    /// The driver has so many GPUs more than Vast knows of.
    pub extra_gpus: u32,
}

impl Default for Faults {
    fn default() -> Self {
        Self {
            hangs: false,
            dies_after: None,
            status: None,
            fails: None,
            latency: Duration::ZERO,
            interval: Duration::ZERO,
            names_interval: false,
            says_retry_after: false,
            only: None,
            has_no_searches: false,
            pause_lag: LIST_LAG,
            resume_lag: Duration::ZERO,
            end_lag: Duration::ZERO,
            takes_bids_first: false,
            shows_all_offers: false,
            offers_are_cut: false,
            least_offer: 1,
            loses_create_answer: false,
            makes_nothing: 0,
            too_soon: (0, 0),
            create_status: None,
            wrong_id: None,
            hides_instances: false,
            list_lag: Duration::ZERO,
            odd: Vec::new(),
            // Few, so that the next page is always asked for.
            page: 2,
            lists_twice: false,
            repeats_page: false,
            keeps_instances: false,
            refuses_destroy: None,
            is_truncated: false,
            omitted: 0,
            fields: BTreeMap::new(),
            price_answer: None,
            nothing_answer: None,
            listing: Listing::Made,
            listing_lag: Duration::ZERO,
            extended: Some(0),
            machine: None,
            offer: None,
            hides_offers: false,
            searches_by_disk: false,
            offer_disks: Vec::new(),
            rent_lag: Duration::ZERO,
            ignores_blocks: false,
            ignores_slots: Vec::new(),
            slow_docker: Duration::ZERO,
            has_no_docker: false,
            containers: BTreeMap::new(),
            loses_containers: false,
            extra_gpus: 0,
        }
    }
}

/// `row` with the fields that a test gave it.
fn patched(mut row: Value, fields: Option<&Value>) -> Value {
    for (name, value) in fields.and_then(Value::as_object).into_iter().flatten() {
        row[name.as_str()] = value.clone();
    }
    row
}

/// What the next answer of this kind shows wrong: the first that waits for it.
fn take_odd(odd: &mut Vec<Odd>, list: &str) -> Vec<Odd> {
    let Some(at) = odd.iter().position(|odd| odd.list == list) else {
        return Vec::new();
    };
    if odd[at].after > 0 {
        odd[at].after -= 1;
        return Vec::new();
    }
    vec![odd.remove(at)]
}

/// The double. Dropping it ends its server.
pub struct Double {
    clock: Arc<ManualClock>,
    state: Mutex<State>,
}

/// A running server, and the double behind it.
pub struct Server {
    double: Arc<Double>,
    address: SocketAddr,
    is_over: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl std::ops::Deref for Server {
    type Target = Double;
    fn deref(&self) -> &Double {
        &self.double
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.is_over.store(true, Ordering::SeqCst);
        // The server waits for a connection.
        let is_woken = TcpStream::connect(self.address).is_ok();
        match self.thread.take() {
            Some(thread) if is_woken => drop(thread.join()),
            // Dropped, it would be detached.
            still_waits => std::mem::forget(still_waits),
        }
        let unknown = self.double.state().unknown.clone();
        assert!(
            unknown.is_empty() || thread::panicking(),
            "requests that Vast's double does not know: {unknown:?}"
        );
    }
}

impl Server {
    /// Starts a double with a machine of this many GPUs, listed and idle, and
    /// another one with as many.
    pub fn start(gpus: u32, clock: Arc<ManualClock>) -> Self {
        let host = || Host {
            gpus,
            is_listed: true,
            disk: 500.0,
            offers: 1,
            terms: json!({}),
            shows_at: Duration::ZERO,
        };
        let double = Arc::new(Double {
            clock,
            state: Mutex::new(State {
                hosts: BTreeMap::from([(MACHINE, host()), (OTHER_MACHINE, host())]),
                rentals: Vec::new(),
                ended: Vec::new(),
                keys: BTreeMap::new(),
                next_id: 70_000,
                pauses: 0,
                log: Vec::new(),
                unknown: Vec::new(),
                last: BTreeMap::new(),
                faults: Faults::default(),
                listings: Vec::new(),
                before_create: None,
                before_list: None,
                after_machine: None,
                after_instances: None,
                after_offers: None,
                odd_pages: Vec::new(),
                earned: (200, json!({ "per_machine": [], "per_day": [] })),
                earned_asked: Vec::new(),
                guarded: BTreeSet::new(),
                exposed: BTreeSet::new(),
                started: BTreeSet::new(),
                looked: Duration::ZERO,
                paused_unseen: BTreeSet::new(),
                lost: Vec::new(),
                pages: BTreeMap::new(),
                pages_asked: Vec::new(),
            }),
        });
        double.set_key(KEY, hostmux::adapter::vast::PERMISSIONS);
        double.set_key(SETUP_KEY, &["machine_write"]);
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("a free port");
        let address = listener.local_addr().expect("an address");
        let is_over = Arc::new(AtomicBool::new(false));
        let thread = {
            let (double, is_over) = (double.clone(), is_over.clone());
            let listen = move || {
                for stream in listener.incoming() {
                    let Ok(stream) = stream else { continue };
                    if is_over.load(Ordering::SeqCst) {
                        hangup::after_a_knock(stream);
                        break;
                    }
                    // A connection serves many requests, or random histories
                    // would use up the computer's ports. Its thread ends when
                    // the client goes, which is the client's own affair.
                    let double = double.clone();
                    let serve = move || {
                        let mut stream = BufReader::new(stream);
                        while matches!(double.serve(&mut stream), Ok(true)) {}
                    };
                    started(serve, |serve| threads::start("double", serve));
                }
            };
            started(listen, |listen| thread::Builder::new().spawn(listen))
        };
        Self {
            double,
            address,
            is_over,
            thread: Some(thread),
        }
    }

    pub fn address(&self) -> String {
        format!("http://{}", self.address)
    }

    /// The machine that hostmux runs on, as its driver and Docker show it.
    pub fn machine(&self) -> Arc<Double> {
        self.double.clone()
    }
}

/// Starts a thread. A computer that is busy with other work may have none for a
/// moment.
fn started<T>(
    work: impl FnOnce() + Send + 'static,
    start: impl Fn(Box<dyn FnOnce() + Send>) -> std::io::Result<T>,
) -> T {
    let work = Arc::new(Mutex::new(Some(work)));
    loop {
        let shared = work.clone();
        let thread = start(Box::new(move || {
            let work = shared.lock().unwrap_or_else(PoisonError::into_inner).take();
            work.expect("it is started once")();
        }));
        match thread {
            Ok(thread) => return thread,
            Err(_) => thread::sleep(Duration::from_millis(100)),
        }
    }
}

struct Reply(u16, Value);

/// The same address with a slash at the end of its path.
fn slashed(target: &str) -> String {
    match target.split_once('?') {
        Some((path, query)) => format!("{path}/?{query}"),
        None => format!("{target}/"),
    }
}

fn refusal(status: u16, words: &str) -> Reply {
    Reply(
        status,
        json!({"success": false, "error": "invalid_args", "msg": words}),
    )
}

impl State {
    fn free(&self, machine: u64) -> Vec<u32> {
        let taken = |slot: &u32| {
            let mut running = self.running(machine);
            running.any(|rental| rental.slots.contains(slot))
        };
        let slots = 0..self.hosts[&machine].gpus;
        slots.filter(|slot| !taken(slot)).collect()
    }

    fn running(&self, machine: u64) -> impl Iterator<Item = &Rental> {
        let rentals = self.rentals.iter();
        rentals.filter(move |rental| rental.machine == machine && rental.is_running)
    }

    fn disk_left(&self, machine: u64) -> f64 {
        let rentals = self.rentals.iter();
        let here = rentals.filter(|rental| rental.machine == machine);
        self.hosts[&machine].disk - here.map(|rental| rental.disk).sum::<f64>()
    }

    /// Starts what was paused and has its GPUs back.
    fn resume(&mut self, now: Duration) {
        for index in 0..self.rentals.len() {
            let rental = &self.rentals[index];
            let free = self.free(rental.machine);
            if rental.is_paused && rental.slots.iter().all(|slot| free.contains(slot)) {
                let rental = &mut self.rentals[index];
                (rental.is_paused, rental.is_running) = (false, true);
                rental.was_paused = true;
                rental.since = now;
            }
        }
    }

    /// Notes a guarded GPU that a stranger has or could have.
    fn check(&mut self, after: &str) {
        let is_listed = self.hosts[&MACHINE].is_listed;
        let free = self.free(MACHINE);
        let mut lost = Vec::new();
        let mut covered = Vec::new();
        for &slot in &self.guarded {
            let mut running = self.running(MACHINE);
            let renter = running.find(|it| it.owner == Owner::Renter && it.slots.contains(&slot));
            let what = match renter {
                Some(renter) => format!("renter {} has GPU {slot} after {after}", renter.id),
                None if is_listed && free.contains(&slot) => {
                    format!("GPU {slot} is on offer after {after}")
                }
                None => {
                    covered.push(slot);
                    continue;
                }
            };
            if !self.exposed.contains(&slot) {
                lost.push(what);
            }
        }
        self.exposed.retain(|slot| !covered.contains(slot));
        self.lost.extend(lost);
    }

    /// Ends a rental.
    fn end(&mut self, id: u64, now: Duration) {
        if let Some(at) = self.rentals.iter().position(|rental| rental.id == id) {
            let rental = self.rentals.remove(at);
            if let Some(host) = self.hosts.get_mut(&rental.machine) {
                host.offers += 1;
            }
            self.ended.push(Ended { rental, at: now });
            self.resume(now);
        }
    }

    fn add(&mut self, rental: Rental) -> u64 {
        self.next_id += 7;
        let id = self.next_id;
        if let Some(host) = self.hosts.get_mut(&rental.machine) {
            host.offers += 1;
        }
        let made = rental.since;
        self.rentals.push(Rental { id, made, ..rental });
        id
    }
}

impl Double {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Watches these GPUs, which someone has elsewhere, after every request and
    /// everything that a stranger does.
    pub fn guard(&self, slots: impl IntoIterator<Item = u32>) {
        let mut state = self.state();
        state.guarded = slots.into_iter().collect();
        let guarded = state.guarded.clone();
        state.exposed.retain(|slot| guarded.contains(slot));
        state.check("the grant");
    }

    /// The same, and someone just got this one elsewhere. So it may be on offer
    /// until it is covered once.
    pub fn guard_but(&self, slots: impl IntoIterator<Item = u32>, slot: u32) {
        self.state().exposed.insert(slot);
        self.guard(slots);
    }

    /// The guarded GPUs that were exposed and are not covered yet.
    pub fn exposed(&self) -> Vec<u32> {
        self.state().exposed.iter().copied().collect()
    }

    /// Ends one of the host's rentals, as someone else with the account would,
    /// and exposes its GPUs.
    pub fn take_away(&self, id: u64) {
        let now = self.clock.elapsed();
        let mut state = self.state();
        let mut rentals = state.rentals.iter();
        let slots = rentals.find(|rental| rental.id == id).expect("a rental");
        let slots = slots.slots.clone();
        let guarded = state.guarded.clone();
        let slots = slots.into_iter().filter(|slot| guarded.contains(slot));
        state.exposed.extend(slots);
        state.end(id, now);
        state.check("a block was taken away");
    }

    /// The renters whom Vast paused for a block after they had started again and
    /// before it said so.
    pub fn unseen(&self) -> Vec<u64> {
        let state = self.state();
        let unseen = state.rentals.iter().filter(|rental| rental.is_paused);
        let unseen = unseen.filter(|rental| state.paused_unseen.contains(&rental.id));
        unseen.map(|rental| rental.id).collect()
    }

    /// What went wrong with them.
    pub fn lost(&self) -> Vec<String> {
        self.state().lost.clone()
    }

    pub fn fault(&self, change: impl FnOnce(&mut Faults)) {
        change(&mut self.state().faults);
    }

    /// Gives a key these permissions and no others.
    pub fn set_key(&self, key: &str, permissions: &[&str]) {
        let permissions = permissions.iter().map(|name| (*name).to_owned()).collect();
        self.state().keys.insert(key.to_owned(), permissions);
    }

    pub fn revoke(&self, key: &str) {
        self.state().keys.remove(key);
    }

    /// Answers this to the next requests for what the host earned. It is as Vast documents it:
    /// nobody has seen a real one here.
    pub fn earn(&self, answer: Value) {
        self.earn_with(200, answer);
    }

    /// The same with another status.
    pub fn earn_with(&self, status: u16, answer: Value) {
        self.state().earned = (status, answer);
    }

    /// What each request for it asked, without the `?`.
    pub fn earned_asked(&self) -> Vec<String> {
        self.state().earned_asked.clone()
    }

    pub fn list(&self, is_listed: bool) {
        let mut state = self.state();
        state.hosts.get_mut(&MACHINE).expect("a machine").is_listed = is_listed;
    }

    /// Lists the machine with these values, as the host does in Vast's console.
    pub fn list_with(&self, terms: Value) {
        self.list(true);
        let mut state = self.state();
        state.hosts.get_mut(&MACHINE).expect("a machine").terms = terms;
    }

    /// The values that the machine is listed with, if it is.
    pub fn listing(&self) -> Option<Value> {
        let state = self.state();
        let host = &state.hosts[&MACHINE];
        host.is_listed.then(|| host.terms.clone())
    }

    /// The body of every request to list, whatever became of it.
    pub fn listings(&self) -> Vec<Value> {
        self.state().listings.clone()
    }

    /// What happens just before Vast looks at the next listing.
    pub fn before_list(&self, step: impl FnOnce(&Self) + Send + 'static) {
        self.state().before_list = Some(Box::new(step));
    }

    /// What happens once Vast has shown the machine next.
    pub fn after_machine(&self, step: impl FnOnce(&Self) + Send + 'static) {
        self.state().after_machine = Some(Box::new(step));
    }

    pub fn set_disk(&self, gb: f64) {
        self.state()
            .hosts
            .get_mut(&MACHINE)
            .expect("a machine")
            .disk = gb;
    }

    /// What happens just before Vast looks at the next new rental.
    pub fn before_create(&self, step: impl FnOnce(&Self) + Send + 'static) {
        self.state().before_create = Some(Box::new(step));
    }

    /// What happens once Vast has answered the next request for the instances.
    pub fn after_instances(&self, step: impl FnOnce(&Self) + Send + 'static) {
        self.state().after_instances = Some(Box::new(step));
    }

    /// What happens once Vast has answered the next search.
    pub fn after_offers(&self, step: impl FnOnce(&Self) + Send + 'static) {
        self.state().after_offers = Some(Box::new(step));
    }

    /// The method and the path of every request so far, without what follows a
    /// question mark.
    pub fn log(&self) -> Vec<(String, String)> {
        self.state().log.clone()
    }

    /// A page beside the API, with its status, a header or none, and what it holds. If it is
    /// cut, half of that comes and the connection ends.
    pub fn put_page(&self, path: &str, status: u16, header: &str, body: &[u8], is_cut: bool) {
        let mut answer = format!("HTTP/1.1 {status} Answer\r\n").into_bytes();
        if !header.is_empty() {
            answer.extend(format!("{header}\r\n").as_bytes());
        }
        answer.extend(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes());
        let end = if is_cut { body.len() / 2 } else { body.len() };
        answer.extend(&body[..end]);
        self.state().pages.insert(path.to_owned(), (answer, is_cut));
    }

    /// Which of those were asked for.
    pub fn pages_asked(&self) -> Vec<String> {
        self.state().pages_asked.clone()
    }

    /// Rents one GPU to a stranger, if it is on offer and idle.
    pub fn rent(&self, slot: u32, class: Class) -> Option<u64> {
        self.rent_all(&[slot], class)
    }

    /// The same with several GPUs in one rental.
    pub fn rent_all(&self, slots: &[u32], class: Class) -> Option<u64> {
        let is_on_offer = slots.iter().all(|slot| self.is_open(*slot));
        is_on_offer.then(|| self.add_renter(slots, class))
    }

    /// Rents one GPU to a stranger, whoever has it.
    pub fn rent_through(&self, slot: u32, class: Class) -> u64 {
        self.add_renter(&[slot], class)
    }

    fn add_renter(&self, slots: &[u32], class: Class) -> u64 {
        let since = self.clock.elapsed();
        self.state().add(Rental {
            id: 0,
            machine: MACHINE,
            owner: Owner::Renter,
            class,
            slots: slots.to_vec(),
            disk: 20.0,
            label: None,
            is_running: true,
            made: Duration::ZERO,
            since,
            is_paused: false,
            was_paused: false,
        })
    }

    /// Rents GPUs of a machine to the host, as an earlier run or the host did.
    pub fn rent_to_host(&self, machine: u64, slots: &[u32], label: Option<&str>) -> u64 {
        let since = self.clock.elapsed();
        self.state().add(Rental {
            id: 0,
            machine,
            owner: Owner::Host,
            class: Class::OnDemand,
            slots: slots.to_vec(),
            disk: 10.0,
            label: label.map(ToOwned::to_owned),
            is_running: true,
            made: Duration::ZERO,
            since,
            is_paused: false,
            was_paused: false,
        })
    }

    /// The renter becomes one of the other kind, in place.
    pub fn turn(&self, id: u64) {
        let mut state = self.state();
        let mut rentals = state.rentals.iter_mut();
        let rental = rentals.find(|rental| rental.id == id).expect("a rental");
        rental.class = match rental.class {
            Class::OnDemand => Class::Interruptible,
            Class::Interruptible => Class::OnDemand,
        };
    }

    /// The renter stops their rental and keeps it, with its disk.
    pub fn stop(&self, id: u64) {
        self.halt(id, false);
    }

    /// Vast pauses it for another rental, which has a GPU of theirs already.
    pub fn pause(&self, id: u64) {
        self.halt(id, true);
    }

    fn halt(&self, id: u64, is_paused: bool) {
        let now = self.clock.elapsed();
        let mut state = self.state();
        let mut rentals = state.rentals.iter_mut();
        let rental = rentals.find(|rental| rental.id == id).expect("a rental");
        (rental.is_running, rental.since) = (false, now);
        rental.is_paused = is_paused;
        state.resume(now);
        state.check("a stop");
    }

    /// The renter starts a rental again that they had stopped, if nobody has its
    /// GPUs. Says whether it runs.
    pub fn begin(&self, id: u64) -> bool {
        let now = self.clock.elapsed();
        let mut state = self.state();
        let free = state.free(MACHINE);
        let mut rentals = state.rentals.iter_mut();
        let rental = rentals.find(|rental| rental.id == id).expect("a rental");
        if rental.is_running || !rental.slots.iter().all(|slot| free.contains(slot)) {
            return false;
        }
        (rental.is_running, rental.is_paused, rental.since) = (true, false, now);
        rental.was_paused = false;
        state.started.insert(id);
        state.paused_unseen.remove(&id);
        state.check("a start");
        true
    }

    /// Ends a rental, whoever has it.
    pub fn end(&self, id: u64) {
        let mut state = self.state();
        state.end(id, self.clock.elapsed());
        state.check("the end of a rental");
    }

    /// Ends the strangers' rentals of one GPU.
    pub fn finish(&self, slot: u32) {
        for id in self.renters_of(slot) {
            self.end(id);
        }
    }

    /// Whether a stranger could rent this GPU now.
    pub fn is_open(&self, slot: u32) -> bool {
        let state = self.state();
        let now = self.clock.now().unix();
        state.hosts[&MACHINE].is_open(now) && state.free(MACHINE).contains(&slot)
    }

    /// The strangers who have this GPU now.
    pub fn renters_of(&self, slot: u32) -> Vec<u64> {
        let state = self.state();
        let here = state
            .running(MACHINE)
            .filter(|rental| rental.owner == Owner::Renter && rental.slots.contains(&slot));
        here.map(|rental| rental.id).collect()
    }

    /// The GPUs of a rental.
    pub fn slots_of(&self, id: u64) -> Vec<u32> {
        let state = self.state();
        let mut rentals = state.rentals.iter();
        let rental = rentals.find(|rental| rental.id == id);
        rental.expect("a rental").slots.clone()
    }

    /// The strangers who stopped their rentals by themselves.
    pub fn stopped(&self) -> Vec<u64> {
        let state = self.state();
        let rentals = state.rentals.iter();
        let stopped = rentals.filter(|it| it.owner == Owner::Renter && !it.is_running);
        let stopped = stopped.filter(|rental| !rental.is_paused);
        stopped.map(|rental| rental.id).collect()
    }

    /// The renters whom Vast paused.
    pub fn paused(&self) -> Vec<u64> {
        let state = self.state();
        let paused = state.rentals.iter().filter(|rental| rental.is_paused);
        paused.map(|rental| rental.id).collect()
    }

    /// How often Vast paused a renter for a rental of the host's.
    pub fn pauses(&self) -> u64 {
        self.state().pauses
    }

    pub fn faults(&self) -> Faults {
        self.state().faults.clone()
    }

    /// Whether this rental has its GPUs now.
    pub fn is_running(&self, id: u64) -> bool {
        let state = self.state();
        let mut rentals = state.rentals.iter();
        rentals.any(|rental| rental.id == id && rental.is_running)
    }

    /// The host's rentals of a machine: the number, the GPUs, the label and the
    /// disk of each.
    pub fn own(&self, machine: u64) -> Vec<(u64, Vec<u32>, Option<String>, f64)> {
        let state = self.state();
        let rentals = state.rentals.iter();
        rentals
            .filter(|rental| rental.machine == machine && rental.owner == Owner::Host)
            .map(|rental| {
                (
                    rental.id,
                    rental.slots.clone(),
                    rental.label.clone(),
                    rental.disk,
                )
            })
            .collect()
    }

    pub fn gpu(slot: u32) -> GpuId {
        GpuId::try_from(format!("GPU-{slot:08}")).expect("a valid identifier")
    }

    /// Answers one request, and says whether the connection stays.
    fn serve(&self, reader: &mut BufReader<TcpStream>) -> std::io::Result<bool> {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            hangup::after_the_client(reader.get_mut());
            return Ok(false);
        }
        let mut words = line.split_whitespace();
        let method = words.next().unwrap_or_default().to_owned();
        let target = words.next().unwrap_or_default().to_owned();
        let (mut length, mut key) = (0, String::new());
        loop {
            let mut header = String::new();
            if reader.read_line(&mut header)? == 0 || header.trim().is_empty() {
                break;
            }
            let (name, value) = header.split_once(':').unwrap_or_default();
            match name.to_ascii_lowercase().as_str() {
                "content-length" => length = value.trim().parse().unwrap_or(0),
                "authorization" => {
                    // In any other form it is no key, and still one that was sent.
                    let bearer = value.trim().strip_prefix("Bearer ");
                    key = bearer.unwrap_or("no bearer key").to_owned();
                }
                _ => {}
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body)?;
        let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        while self.state().faults.hangs {
            thread::sleep(Duration::from_millis(5));
        }
        let page = self.state().pages.get(&target).cloned();
        if let Some((page, is_cut)) = page {
            assert!(key.is_empty(), "a key went to {target}");
            self.state().pages_asked.push(target);
            reader.get_mut().write_all(&page)?;
            // The client may use a connection again whose end it was not told of. If it were
            // closed here, the next request could go out right before the end comes in.
            return Ok(!is_cut);
        }
        let latency = self.state().faults.latency;
        self.clock.advance(latency);
        let answer = self.answer(&method, &target, &key, &body);
        self.state().check(&format!("{method} {target}"));
        let Some(Reply(status, answer)) = answer else {
            return Ok(false);
        };
        let text = answer.to_string();
        let location = match status {
            301 => format!("Location: {}\r\n", slashed(&target)),
            _ => String::new(),
        };
        // In one piece, or the system waits between the parts.
        let answer = format!(
            "HTTP/1.1 {status} Answer\r\nContent-Type: application/json\r\n{location}\
             Content-Length: {}\r\n\r\n{text}",
            text.len()
        );
        reader.get_mut().write_all(answer.as_bytes())?;
        Ok(true)
    }

    /// The answer, or none if the connection is to break.
    fn answer(&self, method: &str, target: &str, key: &str, body: &Value) -> Option<Reply> {
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
        let (kind, permission) = match (method, parts.as_slice()) {
            ("GET", ["api", "v0", "machines", _]) => ("machine", "machine_read"),
            ("GET", ["api", "v0", "machines", _, "contracts"]) => ("contracts", "machine_read"),
            ("GET", ["api", "v1", "instances"]) => ("instances", ""),
            ("POST", ["api", "v0", "bundles"]) => ("offers", ""),
            ("PUT", ["api", "v0", "asks", _]) => ("create", "instance_write"),
            ("DELETE", ["api", "v0", "instances", _]) => ("destroy", "instance_write"),
            ("PUT", ["api", "v0", "machines", _, "minbid"]) => ("price", "machine_write"),
            ("PUT", ["api", "v0", "machines", "create_asks"]) => ("list", "machine_write"),
            ("GET", ["api", "v0", "users", "me", "machine-earnings"]) => {
                ("earnings", "billing_read")
            }
            _ => ("", ""),
        };
        let now = self.clock.elapsed();
        {
            let mut state = self.state();
            if let Some(left) = &mut state.faults.dies_after {
                *left = left.checked_sub(1)?;
            }
            state.log.push((method.to_owned(), path.to_owned()));
            // As Vast answers these two.
            if matches!(kind, "machine" | "contracts") && !path.ends_with('/') {
                return Some(Reply(301, Value::Null));
            }
            if let ("create", (1.., wait)) = (kind, state.faults.too_soon) {
                state.faults.too_soon.0 -= 1;
                let words = "API requests too frequent";
                return Some(Reply(429, json!({"msg": words, "retry_after": wait})));
            }
            if kind.is_empty() {
                state.unknown.push(format!("{method} {path}"));
                return Some(refusal(404, "no such page"));
            }
            if let Some(status) = state.faults.status {
                return Some(refusal(status, "out of order"));
            }
            match &mut state.faults.fails {
                Some((first @ 1.., _)) => *first -= 1,
                Some((_, left @ 1..)) => {
                    *left -= 1;
                    return Some(refusal(503, "out of order"));
                }
                _ => {}
            }
            let faults = state.faults.clone();
            // The checks of the key are requests of the same endpoints.
            let last = state.last.get(kind).copied();
            let is_for_this = faults.only.is_none_or(|only| only == kind);
            if is_for_this && last.is_some_and(|last| now < last + faults.interval) {
                let seconds = faults.interval.as_secs_f64();
                if faults.says_retry_after {
                    let left = last.unwrap_or_default() + faults.interval - now;
                    return Some(Reply(
                        429,
                        json!({
                            "error": "HTTPTooManyRequests",
                            "msg": "API requests too frequent",
                            "retry_after": left.as_secs_f64().ceil(),
                            "limit": 10.0,
                            "remaining": 0,
                        }),
                    ));
                }
                return Some(refusal(
                    429,
                    &match faults.names_interval {
                        true => {
                            format!("API requests too frequent endpoint threshold={seconds:.1}")
                        }
                        false => "API requests too frequent".to_owned(),
                    },
                ));
            }
            state.last.insert(kind.to_owned(), now);
            let Some(permissions) = state.keys.get(key) else {
                return Some(refusal(401, "Invalid user key"));
            };
            if faults.has_no_searches && kind == "offers" {
                return Some(refusal(429, "search_quota_exceeded"));
            }
            if !permission.is_empty() && !permissions.contains(permission) {
                return Some(refusal(
                    401,
                    &format!(
                        "Authorization Error. Your key lacks the {permission} permission group \
                         which is required for this action."
                    ),
                ));
            }
        }
        let number = |at: usize| {
            parts
                .get(at)
                .and_then(|part| part.parse().ok())
                .unwrap_or(0)
        };
        match kind {
            "machine" => {
                let reply = self.show_machine(number(3), now);
                let step = self.state().after_machine.take();
                if let Some(step) = step {
                    step(self);
                }
                Some(reply)
            }
            "list" => {
                let step = self.state().before_list.take();
                if let Some(step) = step {
                    step(self);
                }
                self.make_listing(body, now)
            }
            "contracts" => Some(self.show_contracts(number(3), now)),
            "earnings" => {
                let mut state = self.state();
                state.earned_asked.push(query.to_owned());
                Some(Reply(state.earned.0, state.earned.1.clone()))
            }
            "instances" => {
                let reply = self.show_instances(key, query, now);
                let step = self.state().after_instances.take();
                if let Some(step) = step {
                    step(self);
                }
                Some(reply)
            }
            "offers" => {
                let reply = self.show_offers(body);
                let step = self.state().after_offers.take();
                if let Some(step) = step {
                    step(self);
                }
                Some(reply)
            }
            "create" => {
                let step = self.state().before_create.take();
                if let Some(step) = step {
                    step(self);
                }
                if let Some(status) = self.state().faults.create_status {
                    return Some(refusal(status, "no_such_ask"));
                }
                self.create(number(3), body, now)
            }
            "destroy" => {
                let mut state = self.state();
                let faults = state.faults.clone();
                if let (Some((status, words)), 0) = (faults.nothing_answer, number(3)) {
                    return Some(refusal(status, words));
                }
                if let (Some(status), 1..) = (faults.refuses_destroy, number(3)) {
                    return Some(refusal(status, "later"));
                }
                let mut rentals = state.rentals.iter();
                let is_there =
                    rentals.any(|rental| rental.id == number(3) && rental.owner == Owner::Host);
                if !is_there {
                    return Some(Reply(
                        404,
                        json!({
                            "success": false,
                            "error": "no_such_instance",
                            "msg": format!("Instance {} not found.", number(3)),
                        }),
                    ));
                }
                if !state.faults.keeps_instances {
                    state.end(number(3), now);
                }
                Some(Reply(200, json!({"success": true})))
            }
            _ => {
                let (status, words) = self
                    .state()
                    .faults
                    .price_answer
                    .unwrap_or((422, "No such machine id"));
                Some(refusal(status, words))
            }
        }
    }

    fn show_machine(&self, machine: u64, now: Duration) -> Reply {
        let state = self.state();
        let Some(host) = state.hosts.get(&machine) else {
            return Reply(200, json!([]));
        };
        let is_listed = host.is_listed && now >= host.shows_at;
        // Without a listing Vast shows no price and no end date.
        let term = |name: &str| match is_listed {
            true => host.terms[name].clone(),
            false => Value::Null,
        };
        // The last digit is off, as Vast's was seen to be.
        let disk = term("price_disk").as_f64();
        let disk = disk.map(|price| price * (1.0 - f64::EPSILON));
        let row = json!({
            "id": machine,
            "num_gpus": host.gpus,
            "listed": is_listed,
            "disk_space": host.disk,
            "listed_gpu_cost": term("price_gpu"),
            "min_bid_price": host.terms["price_min_bid"],
            "end_date": term("end_date"),
            "listed_storage_cost": disk,
            "listed_inet_up_cost": term("price_inetu"),
            "listed_inet_down_cost": term("price_inetd"),
            "listed_volume_cost": null,
            "credit_discount_max": term("credit_discount_max"),
            "error_description": null,
            "verification": "unverified",
        });
        Reply(200, json!([patched(row, state.faults.machine.as_ref())]))
    }

    fn make_listing(&self, body: &Value, now: Duration) -> Option<Reply> {
        let mut state = self.state();
        state.listings.push(body.clone());
        let what = std::mem::take(&mut state.faults.listing);
        let (lag, extended) = (state.faults.listing_lag, state.faults.extended);
        let is_made = matches!(
            what,
            Listing::Made | Listing::MadeAndLost | Listing::MadeAndVague(_)
        );
        if is_made {
            let machine = body["machine"].as_u64().unwrap_or(0);
            let Some(host) = state.hosts.get_mut(&machine) else {
                return Some(refusal(400, "No such machine id"));
            };
            let mut terms = body.clone();
            if let Some(terms) = terms.as_object_mut() {
                terms.remove("machine");
            }
            (host.is_listed, host.terms, host.shows_at) = (true, terms, now + lag);
            host.offers += 1;
        }
        match what {
            Listing::Lost | Listing::MadeAndLost => None,
            Listing::MadeAndVague(status) => Some(Reply(status, json!({}))),
            Listing::Refused(status) => Some(refusal(status, "not with these values")),
            Listing::SaysNo => Some(refusal(200, "not with these values")),
            Listing::Made | Listing::NotMade => {
                let mut said = json!({"success": true});
                if let Some(extended) = extended {
                    said["extended"] = extended.into();
                }
                Some(Reply(200, said))
            }
        }
    }

    fn show_contracts(&self, machine: u64, now: Duration) -> Reply {
        let mut state = self.state();
        let odd = take_odd(&mut state.faults.odd, "contracts");
        // Whoever is left out may be there, and nobody can tell from a row that is
        // not so.
        let is_hidden = |id: &u64| {
            let mut odd = odd.iter().filter(|odd| odd.fields.is_some());
            odd.any(|odd| odd.id.is_none_or(|it| it == *id))
        };
        state.started.retain(is_hidden);
        state.looked = now;
        let mut contracts = Vec::new();
        let faults = &state.faults;
        let ended = state.ended.iter();
        let ended = ended.filter(|ended| now < ended.at + faults.end_lag);
        let shown = state.rentals.iter().chain(ended.map(|ended| &ended.rental));
        for rental in shown {
            let is_late = now < rental.since + faults.rent_lag;
            if rental.machine != machine || rental.owner == Owner::Host || is_late {
                continue;
            }
            let shows_pause = !rental.is_paused || now >= rental.since + faults.pause_lag;
            let shows_return = !rental.was_paused || now >= rental.since + faults.resume_lag;
            let is_running = (rental.is_running && shows_return) || !shows_pause;
            let row = json!({
                "contract_id": rental.id,
                "rental_type": match rental.class {
                    Class::Interruptible => "interruptible",
                    Class::OnDemand => "on-demand",
                },
                "state": if is_running { "running" } else { "stopped" },
                "num_gpus": rental.slots.len(),
                "gpu_slots": rental.slots,
                "disk_size_gb": rental.disk,
            });
            contracts.push((rental.id, patched(row, faults.fields.get(&rental.id))));
        }
        let contracts = Odd::spoil(&odd, "contracts", contracts);
        Reply(
            200,
            json!({
                "contracts": contracts,
                "truncated": faults.is_truncated,
                "omitted_count": faults.omitted,
            }),
        )
    }

    fn show_instances(&self, key: &str, query: &str, now: Duration) -> Reply {
        let mut state = self.state();
        if !query.contains("after_token") {
            state.odd_pages = take_odd(&mut state.faults.odd, "instances");
        }
        if !state.keys[key].contains("instance_read") || state.faults.hides_instances {
            return Reply(200, json!({"instances": [], "next_token": null}));
        }
        let ended = state.ended.iter();
        let shown = ended
            .filter(|ended| now < ended.at + LIST_LAG)
            .map(|ended| &ended.rental)
            .chain(&state.rentals)
            .filter(|rental| rental.owner == Owner::Host)
            .filter(|rental| now >= rental.made + state.faults.list_lag);
        let faults = &state.faults;
        let all: Vec<(u64, Value)> = shown
            .map(|rental| {
                let status = if rental.is_running {
                    "running"
                } else {
                    "stopped"
                };
                let row = json!({
                    "id": rental.id,
                    "machine_id": rental.machine,
                    "label": rental.label,
                    "actual_status": null,
                    "intended_status": status,
                    "cur_state": status,
                    "is_bid": false,
                    "num_gpus": rental.slots.len(),
                    "disk_space": rental.disk,
                });
                (rental.id, patched(row, faults.fields.get(&rental.id)))
            })
            .collect();
        let mut all = Odd::spoil(&state.odd_pages, "instances", all);
        if faults.lists_twice {
            all.extend(all.clone());
        }
        let after = query
            .split('&')
            .find_map(|part| part.strip_prefix("after_token=p"));
        let start: usize = after.and_then(|at| at.parse().ok()).unwrap_or(0);
        let end = all.len().min(start + faults.page);
        let next = (end < all.len() || faults.repeats_page).then(|| format!("p{end}"));
        Reply(
            200,
            json!({"instances": all[start.min(end)..end], "next_token": next}),
        )
    }

    fn show_offers(&self, body: &Value) -> Reply {
        let machine = body["machine_id"]["eq"].as_u64().unwrap_or(0);
        let state = self.state();
        let Some(host) = state.hosts.get(&machine).filter(|host| {
            let is_shown = self.clock.elapsed() >= host.shows_at;
            host.is_open(self.clock.now().unix()) && is_shown && !state.faults.hides_offers
        }) else {
            return Reply(200, json!({"offers": []}));
        };
        let bids = state
            .running(machine)
            .filter(|rental| rental.owner == Owner::Renter && rental.class == Class::Interruptible);
        let bids = bids.map(|bid| bid.slots.len()).sum::<usize>();
        // One that a renter got in on beside the block is nobody's to rent.
        let renters: BTreeSet<u32> = state
            .running(machine)
            .filter(|rental| rental.owner == Owner::Renter)
            .flat_map(|rental| rental.slots.clone())
            .collect();
        let kept = state.running(machine).filter(|it| it.owner == Owner::Host);
        let kept = kept.flat_map(|it| &it.slots);
        let is_open =
            |slot: &&u32| state.faults.ignores_blocks || state.faults.ignores_slots.contains(slot);
        let open = kept.filter(is_open).filter(|slot| !renters.contains(slot));
        let open = open.count();
        let on_offer = state.free(machine).len() + bids + open;
        let offer = |gpus: usize, rentable: bool| {
            let offer = json!({
                "id": machine * 100_000 + host.offers * 100 + gpus as u64,
                "machine_id": machine,
                "num_gpus": gpus,
                "rentable": rentable,
                "disk_space": state.disk_left(machine),
                // What a renter pays is Vast's to set. This is invented.
                "dph_base": host.terms["price_gpu"].as_f64().map(|price| price * 2.0 * gpus as f64),
            });
            patched(offer, state.faults.offer.as_ref())
        };
        let faults = &state.faults;
        let sizes = (faults.least_offer..=on_offer)
            .filter(|gpus| !faults.offers_are_cut || gpus.is_power_of_two());
        let mut offers: Vec<Value> = sizes.map(|gpus| offer(gpus, true)).collect();
        for (offer, disk) in offers.iter_mut().zip(&faults.offer_disks) {
            offer["disk_space"] = json!(disk);
        }
        let wanted = body["allocated_storage"].as_f64().unwrap_or(0.0);
        if faults.searches_by_disk {
            offers.retain(|offer| offer["disk_space"].as_f64().is_none_or(|has| has >= wanted));
        }
        if offers.is_empty() {
            offers.push(offer(host.gpus as usize, false));
        }
        if faults.shows_all_offers {
            // Someone else's, and it looks better than any of this machine's.
            let mut other = offer(1, true);
            (other["id"], other["machine_id"]) = (json!(1), json!(OTHER_MACHINE));
            offers.push(other);
        }
        Reply(200, json!({"offers": offers}))
    }

    fn create(&self, offer: u64, body: &Value, now: Duration) -> Option<Reply> {
        let (machine, gpus) = (offer / 100_000, (offer % 100) as usize);
        let mut state = self.state();
        let is_old = state
            .hosts
            .get(&machine)
            .is_none_or(|host| host.offers != offer / 100 % 1000 || !host.is_listed);
        if is_old {
            let words = format!(
                "error 403/3586: Offer {offer} is not your own.  Hosts can only rent their own machines."
            );
            return Some(refusal(400, &words));
        }
        if state.faults.makes_nothing > 0 {
            state.faults.makes_nothing -= 1;
            state.next_id += 7;
            let id = state.next_id;
            return Some(Reply(200, json!({"success": true, "new_contract": id})));
        }
        let disk = body["disk"].as_f64().unwrap_or(0.0);
        if disk > state.disk_left(machine) {
            return Some(refusal(400, "not enough disk"));
        }
        let mut slots = state.free(machine);
        let bids: Vec<u32> = state
            .running(machine)
            .filter(|rental| rental.class == Class::Interruptible)
            .flat_map(|rental| rental.slots.clone())
            .collect();
        if state.faults.takes_bids_first {
            slots.splice(0..0, bids);
        } else {
            slots.extend(bids);
        }
        slots.truncate(gpus);
        let mut pauses = 0;
        let state = &mut *state;
        // Nothing but the way here is between the last look and this.
        let is_at_once = now <= state.looked + state.faults.latency;
        for rental in &mut state.rentals {
            let is_hit = rental.slots.iter().any(|slot| slots.contains(slot));
            if rental.machine == machine && rental.is_running && is_hit {
                (rental.is_running, rental.is_paused) = (false, true);
                pauses += 1;
                rental.since = now;
                if state.started.contains(&rental.id) && is_at_once {
                    state.paused_unseen.insert(rental.id);
                } else {
                    state.paused_unseen.remove(&rental.id);
                }
            }
        }
        state.pauses += pauses;
        let id = state.add(Rental {
            id: 0,
            machine,
            owner: Owner::Host,
            class: Class::OnDemand,
            slots,
            disk,
            label: body["label"].as_str().map(ToOwned::to_owned),
            is_running: true,
            made: Duration::ZERO,
            since: now,
            is_paused: false,
            was_paused: false,
        });
        let is_lost = std::mem::take(&mut state.faults.loses_create_answer);
        let id = state.faults.wrong_id.unwrap_or(id);
        (!is_lost).then(|| {
            Reply(
                200,
                json!({"success": true, "new_contract": id, "instance_api_key": INSTANCE_KEY}),
            )
        })
    }
}

impl Machine for Double {
    fn read(&self) -> Result<Reading, MachineError> {
        let state = self.state();
        let gpus = 0..state.hosts[&MACHINE].gpus + state.faults.extra_gpus;
        let gpus = gpus.map(|index| Gpu {
            id: Self::gpu(index),
            index,
            name: "Simulated GPU".to_owned(),
        });
        Ok(Reading {
            gpus: gpus.collect(),
            ..Reading::default()
        })
    }

    fn containers(&self) -> Result<Inventory, MachineError> {
        let faults = self.state().faults.clone();
        self.clock.advance(faults.slow_docker);
        if faults.has_no_docker {
            return Err(MachineError("docker did not finish in time".to_owned()));
        }
        let gpus = self.read()?.gpus;
        let now = self.clock.elapsed();
        let state = self.state();
        // It runs from a while after the rental starts to a while after it ends.
        let runs = |rental: &Rental| match rental.is_running {
            true => now >= rental.since + CONTAINER_LAG,
            false => now < rental.since + CONTAINER_LAG,
        };
        let ended = state.ended.iter();
        let ending = ended
            .filter(|ended| ended.rental.is_running && now < ended.at + CONTAINER_LAG)
            .filter(|ended| ended.at >= ended.rental.since + CONTAINER_LAG)
            .map(|ended| &ended.rental);
        let running = state.rentals.iter().filter(|rental| runs(rental));
        let is_lost = |rental: &Rental| faults.loses_containers && rental.owner == Owner::Host;
        let mut shown: BTreeMap<u64, Vec<u32>> = running
            .chain(ending)
            .filter(|rental| rental.machine == MACHINE && !is_lost(rental))
            .map(|rental| (rental.id, rental.slots.clone()))
            .collect();
        shown.extend(faults.containers);
        let containers = shown.into_iter().map(|(id, slots)| Container {
            id: format!("{id:012x}"),
            name: format!("C.{id}"),
            gpus: slots.iter().map(|slot| Self::gpu(*slot)).collect(),
        });
        let containers = containers.collect();
        Ok(Inventory { gpus, containers })
    }
}
