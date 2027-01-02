//! A double of the part of Lium that hostmux talks to: its HTTP API for providers, the page with the
//! limits of prices, and the containers it starts on the machine.
//!
//! It exists for tests, which include it as a module. It speaks HTTP on 127.0.0.1 and takes its
//! time from a test's clock. It answers as Lium's documents say
//! (<https://docs.lium.io/providers/portal/managing-nodes>, read on 2027-01-01). **No answer of the
//! real one was seen.** The numbers are invented.
//!
//! What it copies because a wrong adapter would trip over it:
//!
//! - Whoever shows no key that counts is answered all the same, as a stranger, if they only read.
//! - Each pause has an ID. Who asks for one that is there is told so, and only the one that is there
//!   can be lifted. Whoever names another one, or one while none is there, is told that it is not.
//! - A pause leaves the running rentals alone.
//! - Lium's own job on an idle node stops minutes after a pause.
//! - Some errors have their name in `detail`, and some in `error`.
//!
//! What Lium does not document is played in the way that is worse: answers that are late, rentals
//! without their GPUs, a pause of which the answer is lost.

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

/// The node that hostmux runs on, as Lium names it here.
pub const NODE: &str = "0a1b2c3d-0000-4000-8000-000000000001";
/// A node of another account.
pub const OTHER_NODE: &str = "0a1b2c3d-0000-4000-8000-000000000002";
/// A key of the account, with the scopes `read` and `price`.
pub const KEY: &str = "lpk_invented_key_of_the_account";
/// One with the scope `read` alone.
pub const READING_KEY: &str = "lpk_invented-key-that-reads";
/// The day on which they end, as their owner knows.
pub const LAST_DAY: &str = "2026-12-31";
/// What the answers hold and nobody may repeat.
pub const SECRETS: &str = "invented-address-of-somebody";
/// The GPU model, by Lium's name, and its limits.
pub const MODEL: &str = "Simulated GPU";
pub const LIMITS: (f64, f64, f64) = (1.0, 4.0, 3.0);

struct Rental {
    id: u64,
    class: Class,
    slots: Vec<u32>,
    since: Duration,
}

#[derive(Clone, PartialEq)]
struct Pause {
    id: String,
    since: Duration,
}

/// What goes wrong, or is slow, until a test says otherwise.
#[derive(Clone, Debug, Default)]
pub struct Faults {
    /// Every connection is accepted and none is answered.
    pub hangs: bool,
    /// Every request is answered with this status and this body.
    pub answer: Option<(u16, String)>,
    /// The next request is answered with 429, and this many seconds to wait.
    pub too_often: Option<u64>,
    /// How long an answer takes.
    pub latency: Duration,
    /// How long the old state of the pause still shows.
    pub lag: Duration,
    /// How long a renter takes to show.
    pub rent_lag: Duration,
    /// The next change is made, and the connection breaks before the answer.
    pub loses_answer: bool,
    /// The next change is made only after this long, and the connection breaks before the answer.
    pub delays: Option<Duration>,
    /// The body of the 409 to who would lift a pause that is not there, if it is another one. Lium
    /// documents the number and the name, and not where the name is.
    pub mismatch: Option<Value>,
    /// Changes are taken and nothing happens.
    pub ignores: bool,
    /// Changes are refused with this status and name.
    pub refuses: Option<(u16, &'static str)>,
    /// The next change is answered so, and nothing happens.
    pub set_answer: Option<(u16, Value)>,
    /// Fields of the node that differ from the truth. One that is null is so in the answer.
    pub fields: BTreeMap<&'static str, Value>,
    /// Fields of the answer to a pause that differ.
    pub pause_fields: BTreeMap<&'static str, Value>,
    /// Fields of each rental that differ.
    pub pod_fields: BTreeMap<&'static str, Value>,
    /// The key has ended.
    pub key_is_over: bool,
    /// Whoever reads with a key that does not count is refused, and not answered as a stranger.
    /// Lium does not say which of the two it does.
    pub refuses_strange_keys: bool,
    /// Containers of rentals are not up yet.
    pub has_no_pods: bool,
    /// Lium's own job runs while nobody rents, and uses the GPUs.
    pub has_job: bool,
    /// The same, and it does nothing.
    pub has_empty_job: bool,
    /// Containers that are there besides, with their GPUs.
    pub containers: Vec<(&'static str, Vec<u32>)>,
    /// How long reading the containers takes.
    pub slow_docker: Duration,
    /// Docker does not answer.
    pub has_no_docker: bool,
    /// The driver has so many GPUs more than Lium knows of.
    pub extra_gpus: u32,
    /// The rows of the days and of the payments.
    pub days: Value,
    /// Lium says that it has no idle pay at hand.
    pub has_no_idle_pay: bool,
    pub payments: Value,
}

type Step = Box<dyn FnOnce(&Double) + Send>;

struct State {
    gpus: u32,
    pause: Option<Pause>,
    /// The pause that showed before the last change, and until when it does.
    before: Option<(Option<Pause>, Duration)>,
    /// Changes that are still to come, with when they do: a new pause, or the end of this one.
    delayed: Vec<(Duration, Option<String>)>,
    /// Every pause that was asked for here and not by hand.
    asked: BTreeSet<String>,
    /// The pauses of which hostmux was told that they are over.
    over: Vec<String>,
    price: f64,
    tier: String,
    follows: Option<f64>,
    rentals: Vec<Rental>,
    next: u64,
    faults: Faults,
    /// Every request: its method, its target and whether it had a key.
    log: Vec<(String, String, bool)>,
    /// The bodies of the prices that were sent.
    sent: Vec<Value>,
    unknown: Vec<String>,
    after_node: Option<Step>,
    after_change: Option<Step>,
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
        let is_woken = TcpStream::connect(self.address).is_ok();
        match self.thread.take() {
            Some(thread) if is_woken => drop(thread.join()),
            // Dropped, it would be detached.
            still_waits => std::mem::forget(still_waits),
        }
        let unknown = self.double.state().unknown.clone();
        assert!(
            unknown.is_empty() || thread::panicking(),
            "requests that Lium's double does not know: {unknown:?}"
        );
    }
}

impl Server {
    /// Starts a double with a node of this many GPUs, which is on offer and idle.
    pub fn start(gpus: u32, clock: Arc<ManualClock>) -> Self {
        let double = Arc::new(Double {
            clock,
            state: Mutex::new(State {
                gpus,
                pause: None,
                before: None,
                delayed: Vec::new(),
                asked: BTreeSet::new(),
                over: Vec::new(),
                price: 2.0,
                tier: "secure".to_owned(),
                follows: None,
                rentals: Vec::new(),
                next: 300,
                faults: Faults::default(),
                log: Vec::new(),
                sent: Vec::new(),
                unknown: Vec::new(),
                after_node: None,
                after_change: None,
            }),
        });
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
                    let double = double.clone();
                    let serve = move || {
                        let mut stream = BufReader::new(stream);
                        while matches!(double.serve(&mut stream), Ok(true)) {}
                    };
                    threads::start("double", serve).expect("a thread");
                }
            };
            thread::Builder::new().spawn(listen).expect("a thread")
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

struct Reply(u16, Value);

fn answer(stream: &mut TcpStream, status: u16, more: &str, text: &str) -> std::io::Result<()> {
    let length = text.len();
    let answer = format!(
        "HTTP/1.1 {status} Answer\r\nContent-Type: application/json\r\n{more}Content-Length: \
         {length}\r\n\r\n{text}"
    );
    stream.write_all(answer.as_bytes())
}

/// An error in the form that most have.
fn error(status: u16, code: &str) -> Reply {
    let error = json!({"code": code, "message": SECRETS, "hint": null, "request_id": "r"});
    Reply(status, json!({"detail": SECRETS, "error": error}))
}

/// A name for the pause or the rental with this number.
fn uuid(number: u64) -> String {
    format!("0a1b2c3d-1111-4000-8000-{number:012}")
}

impl State {
    fn free(&self) -> Vec<u32> {
        let is_taken = |slot: &u32| self.rentals.iter().any(|it| it.slots.contains(slot));
        (0..self.gpus).filter(|slot| !is_taken(slot)).collect()
    }

    /// Whether Lium's own job still runs.
    fn has_job(&self, now: Duration) -> bool {
        let is_stopped = self.pause.as_ref();
        let is_stopped = is_stopped.is_some_and(|it| now >= it.since + Duration::from_secs(300));
        (self.faults.has_job || self.faults.has_empty_job) && self.rentals.is_empty() && !is_stopped
    }

    fn change(&mut self, pause: Option<Pause>, now: Duration) {
        let before = std::mem::replace(&mut self.pause, pause);
        self.before = Some((before, now + self.faults.lag));
    }

    /// Makes a new pause, unless one is there.
    fn pause(&mut self, now: Duration) {
        if self.pause.is_none() {
            self.next += 1;
            let id = uuid(self.next);
            self.asked.insert(id.clone());
            self.change(Some(Pause { id, since: now }), now);
        }
    }

    /// Makes the changes whose time has come.
    fn catch_up(&mut self, now: Duration) {
        let (due, later) = std::mem::take(&mut self.delayed)
            .into_iter()
            .partition::<Vec<_>, _>(|(at, _)| *at <= now);
        self.delayed = later;
        for (at, ends) in due {
            match ends {
                None => self.pause(at),
                Some(id) if self.pause.as_ref().is_some_and(|it| it.id == id) => {
                    self.change(None, at);
                }
                Some(_) => {}
            }
        }
    }
}

impl Double {
    fn state(&self) -> MutexGuard<'_, State> {
        let now = self.clock.elapsed();
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.catch_up(now);
        state
    }

    pub fn gpu(slot: u32) -> GpuId {
        GpuId::try_from(format!("GPU-{slot:08}")).expect("a valid identifier")
    }

    pub fn fault(&self, change: impl FnOnce(&mut Faults)) {
        change(&mut self.state().faults);
    }

    /// A renter asks for a GPU. The answer is whether Lium lets them in.
    pub fn rent(&self, slot: u32, class: Class) -> bool {
        let state = self.state();
        let can = state.pause.is_none() && state.free().contains(&slot);
        drop(state);
        if can {
            self.rent_through(&[slot], class);
        }
        can
    }

    /// A renter is there, whatever the node's settings say.
    pub fn rent_through(&self, slots: &[u32], class: Class) {
        let since = self.clock.elapsed();
        let mut state = self.state();
        state.next += 1;
        let rental = Rental {
            id: state.next,
            class,
            slots: slots.to_vec(),
            since,
        };
        state.rentals.push(rental);
    }

    /// Whoever has this GPU leaves.
    pub fn finish(&self, slot: u32) {
        self.state().rentals.retain(|it| !it.slots.contains(&slot));
    }

    /// Whether new rentals are paused in truth.
    pub fn is_paused(&self) -> bool {
        self.state().pause.is_some()
    }

    /// The pause that is there in truth.
    pub fn pause_now(&self) -> Option<String> {
        self.state().pause.as_ref().map(|it| it.id.clone())
    }

    /// Since when that pause is there in truth, also if nobody asked Lium since.
    pub fn paused_since(&self) -> Option<Duration> {
        self.state().pause.as_ref().map(|it| it.since)
    }

    /// Whether this pause was asked for through the API, and not by hand.
    pub fn was_asked_for(&self, pause: &str) -> bool {
        self.state().asked.contains(pause)
    }

    /// The pauses of which hostmux was told that they are over, oldest first.
    pub fn told_over(&self) -> Vec<String> {
        self.state().over.clone()
    }

    /// The host pauses new rentals on Lium's page, or resumes them.
    pub fn pause_by_hand(&self, is_paused: bool) {
        let since = self.clock.elapsed();
        let mut state = self.state();
        state.next += 1;
        let id = uuid(state.next);
        state.pause = is_paused.then_some(Pause { id, since });
        state.before = None;
    }

    /// The price, the tier, and the least that the node follows the market down to.
    pub fn price_by_hand(&self, price: f64, tier: &str, follows: Option<f64>) {
        let mut state = self.state();
        (state.price, state.follows) = (price, follows);
        tier.clone_into(&mut state.tier);
    }

    pub fn price(&self) -> f64 {
        self.state().price
    }

    /// Every request so far: its method, its target and whether it had a key.
    pub fn log(&self) -> Vec<(String, String, bool)> {
        self.state().log.clone()
    }

    /// The prices that were sent, oldest first.
    pub fn sent(&self) -> Vec<Value> {
        self.state().sent.clone()
    }

    /// Runs this right after the next answer about the node was made.
    pub fn after_node(&self, step: impl FnOnce(&Self) + Send + 'static) {
        self.state().after_node = Some(Box::new(step));
    }

    /// Runs this right after the next change was made, and before it is answered.
    pub fn after_change(&self, step: impl FnOnce(&Self) + Send + 'static) {
        self.state().after_change = Some(Box::new(step));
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
        let (mut length, mut key) = (0, None);
        loop {
            let mut header = String::new();
            if reader.read_line(&mut header)? == 0 || header.trim().is_empty() {
                break;
            }
            let (name, value) = header.split_once(':').unwrap_or_default();
            match name.to_ascii_lowercase().as_str() {
                "content-length" => length = value.trim().parse().unwrap_or(0),
                "authorization" => key = Some(value.trim().to_owned()),
                _ => {}
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body)?;
        let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let mut has_hung = false;
        while self.state().faults.hangs {
            has_hung = true;
            thread::sleep(Duration::from_millis(5));
        }
        if has_hung {
            // Whoever asked has gone long ago, and it is never answered.
            return Ok(false);
        }
        let latency = self.state().faults.latency;
        self.clock.advance(latency);
        let (forced, too_often) = {
            let mut state = self.state();
            let entry = (method.clone(), target.clone(), key.is_some());
            state.log.push(entry);
            (state.faults.answer.clone(), state.faults.too_often.take())
        };
        if let Some(seconds) = too_often {
            let Reply(status, text) = error(429, "rate_limited");
            let more = format!("Retry-After: {seconds}\r\n");
            answer(reader.get_mut(), status, &more, &text.to_string())?;
            return Ok(true);
        }
        let (status, text) = match forced {
            Some(answer) => answer,
            None => match self.answer(&method, &target, key.as_deref(), &body) {
                Some(Reply(status, answer)) => (status, answer.to_string()),
                None => return Ok(false),
            },
        };
        answer(reader.get_mut(), status, "", &text)?;
        Ok(true)
    }

    /// The answer, or none if the connection is to break.
    fn answer(&self, method: &str, target: &str, key: Option<&str>, body: &Value) -> Option<Reply> {
        let mut state = self.state();
        // The key in the one form that Lium documents for it.
        let key = key.map(|it| it.strip_prefix("Bearer ").unwrap_or_default());
        let (can_read, can_price) = match key.filter(|_| !state.faults.key_is_over) {
            Some(KEY) => (true, true),
            Some(READING_KEY) => (true, false),
            _ => (false, false),
        };
        if key.is_some() && !can_read && state.faults.refuses_strange_keys {
            return Some(error(401, "unauthorized"));
        }
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        if (method, target) == ("GET", "/api/machines") {
            assert!(key.is_none(), "the key went to another address");
            let (p_min, p_max, soft) = LIMITS;
            let row = |name: &str, soft: Value| {
                json!({"name": name, "p_min": p_min, "p_max": p_max, "soft_price_limit": soft,
                       "supported": true})
            };
            let rows = json!([row("Another GPU", Value::Null), row(MODEL, json!(soft))]);
            return Some(Reply(200, rows));
        }
        if let Some(what) = path.strip_prefix("/provider-ledger/") {
            if !can_read {
                return Some(error(401, "unauthorized"));
            }
            let (days, payments) = (state.faults.days.clone(), state.faults.payments.clone());
            let data = match what {
                "nodes/daily" => {
                    let is_there = !state.faults.has_no_idle_pay;
                    json!({"idle_available": is_there, "rows": within(&days, query)})
                }
                "daily" => json!({"rows": [], "payments": payments}),
                _ => {
                    state.unknown.push(format!("{method} {target}"));
                    return Some(error(404, "not_found"));
                }
            };
            return Some(Reply(200, json!({"success": true, "data": data})));
        }
        let rest = path.strip_prefix("/executors/").unwrap_or_default();
        let (node, what) = rest.split_once('/').unwrap_or((rest, ""));
        let is_known = [NODE, OTHER_NODE].contains(&node);
        let is_owners = can_read && node == NODE;
        match (method, what) {
            ("GET" | "POST" | "DELETE", _) if !is_known => Some(error(404, "node_not_found")),
            // A key that is none is as good as no key.
            ("GET", "") => {
                let shown = self.node(&state, node, is_owners);
                let step = state.after_node.take_if(|_| node == NODE);
                drop(state);
                if let Some(step) = step {
                    step(self);
                }
                Some(Reply(200, shown))
            }
            ("GET", "pods") => Some(Reply(200, self.pods(&state, is_owners))),
            ("POST" | "DELETE", "new-rentals/pause") | ("POST", "update-price") => {
                if !is_owners || !can_price {
                    let status = if can_read { 403 } else { 401 };
                    return Some(error(status, "forbidden"));
                }
                let reply = self.set(&mut state, (method, what), query, body);
                let step = state.after_change.take();
                drop(state);
                if let Some(step) = step {
                    step(self);
                }
                reply
            }
            _ => {
                state.unknown.push(format!("{method} {target}"));
                Some(error(404, "not_found"))
            }
        }
    }

    fn node(&self, state: &State, node: &str, is_owners: bool) -> Value {
        let now = self.clock.elapsed();
        let before = state.before.as_ref().filter(|(_, until)| now < *until);
        let pause = before.map_or(&state.pause, |(pause, _)| pause);
        let rentals: Vec<&Rental> = self.shown(state);
        let gpus = |slots: &mut dyn Iterator<Item = u32>| -> Vec<String> {
            slots.map(|slot| Self::gpu(slot).to_string()).collect()
        };
        let rented = gpus(&mut rentals.iter().flat_map(|it| it.slots.clone()));
        let is_spot = rentals.iter().any(|it| it.class == Class::Interruptible);
        let details = gpus(&mut (0..state.gpus));
        let details = details
            .iter()
            .map(|uuid| json!({"name": MODEL, "uuid": uuid}));
        let listing = match (rentals.is_empty(), pause) {
            (false, _) => "rented",
            (true, None) => "listed",
            (true, Some(_)) => "hidden",
        };
        let status = match (listing, pause) {
            (_, Some(_)) => "NEW_RENTALS_PAUSED",
            ("rented", _) => "RENTED",
            _ => "AVAILABLE",
        };
        let mut shown = json!({
            "id": node,
            "executor_ip_address": SECRETS,
            "gpu_type": MODEL,
            "gpu_count": state.gpus,
            "price_per_gpu": state.price,
            "tier": state.tier,
            "follow_market_floor": state.follows,
            "new_rentals_pause_requested_at": pause.as_ref().map(|_| "2026-01-01T00:00:00Z"),
            "new_rentals_pause_when_free_at": null,
            "pause_id": pause.as_ref().map(|it| it.id.clone()),
            "executor_info": {"specs": {"gpu": {"count": state.gpus, "details":
                details.collect::<Vec<Value>>()}}},
            "rented": !rentals.is_empty(),
            "rented_as_spot": is_spot,
            "rented_gpu_count": rented.len(),
            "rented_gpu_uuids": rented,
            "computed_status": {"status": status, "message": SECRETS},
            "listing_state": listing,
            "hidden_reasons": [],
            "blocking_reasons": if is_owners { json!([]) } else { Value::Null },
            "idle_pay_state": is_owners.then_some("unknown"),
        });
        for (name, value) in &state.faults.fields {
            shown[*name] = value.clone();
        }
        shown
    }

    fn shown<'a>(&self, state: &'a State) -> Vec<&'a Rental> {
        let now = self.clock.elapsed();
        let rentals = state.rentals.iter();
        rentals
            .filter(|it| now >= it.since + state.faults.rent_lag)
            .collect()
    }

    fn pods(&self, state: &State, is_owners: bool) -> Value {
        let pod = |it: &&Rental| {
            let gpus = it.slots.iter().map(|slot| Self::gpu(*slot).to_string());
            let mut pod = json!({
                "id": is_owners.then(|| uuid(it.id)),
                "pod_name": is_owners.then_some(SECRETS),
                "gpu_count": it.slots.len().to_string(),
                "status": "RUNNING",
                "gpu_uuids": gpus.collect::<Vec<String>>(),
            });
            for (name, value) in &state.faults.pod_fields {
                pod[*name] = value.clone();
            }
            pod
        };
        self.shown(state).iter().map(pod).collect()
    }

    fn set(
        &self,
        state: &mut State,
        (method, what): (&str, &str),
        query: &str,
        body: &Value,
    ) -> Option<Reply> {
        if what == "update-price" {
            state.sent.push(body.clone());
        }
        if let Some((status, answer)) = state.faults.set_answer.take() {
            return Some(Reply(status, answer));
        }
        if let Some((status, code)) = state.faults.refuses {
            // The other form that an error has.
            return Some(Reply(
                status,
                json!({"detail": {"code": code, "message": SECRETS}}),
            ));
        }
        let now = self.clock.elapsed();
        let is_ignored = state.faults.ignores;
        if let Some(delay) = state.faults.delays.take_if(|_| what != "update-price") {
            let ends = query.strip_prefix("pause_id=").map(str::to_owned);
            state.delayed.push((now + delay, ends));
            return None;
        }
        let reply = match (method, what) {
            ("POST", "update-price") => {
                let price = body["price_per_gpu"].as_f64().expect("a price");
                assert_eq!(body["apply_after_current_rental"], true, "a renter's price");
                if !is_ignored {
                    state.price = price;
                }
                json!({"success": true, "data": {"result": "applied_now", "price_per_gpu": price}})
            }
            ("DELETE", _) => {
                let asked = query.strip_prefix("pause_id=").expect("the pause's ID");
                match &state.pause {
                    Some(pause) if pause.id == asked => {
                        if !is_ignored {
                            state.change(None, now);
                        }
                    }
                    _ => {
                        state.over.push(asked.to_owned());
                        let other = state.faults.mismatch.clone().map(|body| Reply(409, body));
                        return Some(other.unwrap_or_else(|| error(409, "PAUSE_ID_MISMATCH")));
                    }
                }
                if !state.faults.loses_answer {
                    state.over.push(asked.to_owned());
                }
                self.node(state, NODE, true)
            }
            _ => {
                assert!(query.is_empty(), "{query}");
                let is_new = state.pause.is_none();
                if !is_ignored {
                    state.pause(now);
                }
                let mut shown = self.node(state, NODE, true);
                shown["paused_by_this_call"] = json!(is_new);
                let made = state.pause.as_ref().map(|it| it.id.clone());
                // Only if it is ignored is there none.
                shown["pause_id"] = json!(made.unwrap_or_else(|| uuid(1)));
                for (name, value) in &state.faults.pause_fields {
                    shown[*name] = value.clone();
                }
                shown
            }
        };
        match std::mem::take(&mut state.faults.loses_answer) {
            true => None,
            false => Some(Reply(200, reply)),
        }
    }
}

/// The rows of the days that were asked for, which are 90 at the most.
fn within(rows: &Value, query: &str) -> Value {
    let (from, to) = query.split_once("&to=").expect("two days");
    let from = from.strip_prefix("from=").expect("the first day");
    let rows = rows.as_array().cloned().unwrap_or_default();
    let is_in = |row: &Value| {
        let day = row["date"].as_str().expect("a day");
        from <= day && day <= to
    };
    rows.into_iter().filter(is_in).collect()
}

impl Machine for Double {
    fn read(&self) -> Result<Reading, MachineError> {
        let state = self.state();
        let gpus = (0..state.gpus + state.faults.extra_gpus).map(|index| Gpu {
            id: Self::gpu(index),
            index,
            name: MODEL.to_owned(),
        });
        let has_job = state.faults.has_job && state.has_job(self.clock.elapsed());
        let busy = (0..state.gpus).filter(|_| has_job).map(Self::gpu);
        Ok(Reading {
            gpus: gpus.collect(),
            busy: busy.collect(),
        })
    }

    fn containers(&self) -> Result<Inventory, MachineError> {
        let faults = self.state().faults.clone();
        self.clock.advance(faults.slow_docker);
        if faults.has_no_docker {
            return Err(MachineError("docker did not finish in time".to_owned()));
        }
        let gpus = self.read()?.gpus;
        let state = self.state();
        let pods = state.rentals.iter().filter(|_| !faults.has_no_pods);
        let pods = pods.map(|it| (format!("pod_{}", it.id), it.slots.clone()));
        let others = faults.containers.iter();
        let others = others.map(|(name, slots)| ((*name).to_owned(), slots.clone()));
        let job = state.has_job(self.clock.elapsed());
        let job = job.then(|| ("filler_1".to_owned(), (0..state.gpus).collect()));
        let containers = pods
            .chain(others)
            .chain(job)
            .map(|(name, slots)| Container {
                id: name.clone(),
                name,
                gpus: slots
                    .iter()
                    .map(|slot| Self::gpu(*slot))
                    .collect::<BTreeSet<GpuId>>(),
            });
        Ok(Inventory {
            gpus,
            containers: containers.collect(),
        })
    }
}
