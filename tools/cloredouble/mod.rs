//! A double of the part of Clore.ai that hostmux talks to: its HTTP API, its market and the
//! containers it starts on the machine.
//!
//! It exists for tests, which include it as a module. It speaks HTTP on 127.0.0.1 and takes its
//! time from a test's clock. It answers as Clore.ai's documents say
//! (<https://docs.clore.ai/for-hosts/api.md>, read on 2027-01-01). **No answer of the real one was
//! seen.** The numbers are invented.
//!
//! What it copies because a wrong adapter would trip over it:
//!
//! - One request a second of a key. One that comes sooner is answered with code 5.
//! - The server is named in the body of a GET.
//! - Hiding takes the whole listing. A currency without its flag or without a valid price is no
//!   longer accepted, and a server that accepts none cannot be rented.
//! - A server that is hidden keeps its renters.
//! - The fields of a rental are there only while there is one.
//!
//! What Clore.ai does not document is played in the way that is worse: answers that are late,
//! containers of other names, a listing that comes out changed.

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

/// The server that hostmux runs on, as Clore.ai numbers it here, and its name.
pub const SERVER: u64 = 5100;
pub const NAME: &str = "rig one";
/// Another server of the same account.
pub const OTHER_SERVER: u64 = 5200;
pub const OTHER_NAME: &str = "rig two";
/// A key of the account.
pub const KEY: &str = "invented-key-of-the-account";
/// What the list of servers holds and nobody may repeat.
pub const INIT_TOKEN: &str = "invented-token-of-a-server";

/// Where its installer is, on another host in truth.
const INSTALLER: &str = "/cloreai-public/hosting-agent-installer/-/raw/main/install.sh";

const CURRENCIES: [&str; 3] = ["bitcoin", "CLORE-Blockchain", "USD-Blockchain"];

struct Rental {
    id: u64,
    class: Class,
    slots: Vec<u32>,
    currency: String,
    price: f64,
    since: Duration,
}

/// A server and its listing.
#[derive(Clone)]
struct Host {
    name: String,
    is_hidden: bool,
    hours: u64,
    pricing: Value,
    spot: Value,
    autoprice: Value,
    dollars: Value,
    renews: bool,
}

/// What goes wrong, or is slow, until a test says otherwise.
#[derive(Clone, Debug, Default)]
pub struct Faults {
    /// Every connection is accepted and none is answered.
    pub hangs: bool,
    /// Every request is answered with this status and this body.
    pub answer: Option<(u16, String)>,
    /// How long an answer takes.
    pub latency: Duration,
    /// How long the old visibility still shows.
    pub lag: Duration,
    /// How long a renter takes to show.
    pub rent_lag: Duration,
    /// The next setting is made, and the connection breaks before the answer.
    pub loses_answer: bool,
    /// Settings are taken with code 0 and nothing happens.
    pub ignores: bool,
    /// Settings are refused with this code.
    pub refuses: Option<i64>,
    /// The next setting is answered so, and nothing happens.
    pub set_answer: Option<(u16, Value)>,
    /// Hiding the server loses this currency's price.
    pub forgets: Option<&'static str>,
    /// Fields of the server that differ from the truth. One that is null is left out.
    pub fields: BTreeMap<&'static str, Value>,
    /// Containers of orders are named otherwise.
    pub order_name: Option<&'static str>,
    /// Containers that are there besides, with their GPUs.
    pub containers: Vec<(&'static str, Vec<u32>)>,
    /// How long reading the containers takes.
    pub slow_docker: Duration,
    /// Docker does not answer.
    pub has_no_docker: bool,
    /// What its publisher gives for its installer, with the status.
    pub installer: Option<(u16, String)>,
    /// The driver has so many GPUs more than Clore.ai knows of.
    pub extra_gpus: u32,
}

type Step = Box<dyn FnOnce(&Double) + Send>;

struct State {
    gpus: u32,
    hosts: BTreeMap<u64, Host>,
    rentals: Vec<Rental>,
    next: u64,
    faults: Faults,
    log: Vec<(String, String)>,
    installers: u32,
    /// The bodies of the settings that were sent.
    sent: Vec<Value>,
    unknown: Vec<String>,
    last: Option<Duration>,
    too_soon: u32,
    /// What showed before the last change, and until when it does.
    before: Option<(bool, Duration)>,
    after_config: Option<Step>,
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
            "requests that Clore.ai's double does not know: {unknown:?}"
        );
    }
}

impl Server {
    /// Starts a double with a server of this many GPUs, which can be rented and is idle.
    pub fn start(gpus: u32, clock: Arc<ManualClock>) -> Self {
        let host = |name: &str| Host {
            name: name.to_owned(),
            is_hidden: false,
            hours: 72,
            pricing: json!({"bitcoin": 0.0, "CLORE-Blockchain": 240.0, "USD-Blockchain": 1.5, "usd": 0}),
            spot: json!({"bitcoin": 0.0, "CLORE-Blockchain": 120.0, "USD-Blockchain": 0.75, "usd": 0}),
            autoprice: json!({}),
            dollars: Value::Null,
            renews: true,
        };
        let double = Arc::new(Double {
            clock,
            state: Mutex::new(State {
                gpus,
                hosts: [(OTHER_SERVER, host(OTHER_NAME)), (SERVER, host(NAME))].into(),
                rentals: Vec::new(),
                next: 300,
                faults: Faults::default(),
                log: Vec::new(),
                installers: 0,
                sent: Vec::new(),
                unknown: Vec::new(),
                last: None,
                too_soon: 0,
                before: None,
                after_config: None,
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

fn answer(stream: &mut TcpStream, status: u16, text: &str) -> std::io::Result<()> {
    let length = text.len();
    let answer = format!(
        "HTTP/1.1 {status} Answer\r\nContent-Type: application/json\r\nContent-Length: {length}\r\n\
         \r\n{text}"
    );
    stream.write_all(answer.as_bytes())
}

fn code(code: i64) -> Reply {
    // As the documents have it: wrong input comes with the status 400.
    Reply(if code == 2 { 400 } else { 200 }, json!({ "code": code }))
}

impl State {
    fn host(&mut self) -> &mut Host {
        self.hosts.get_mut(&SERVER).expect("the server")
    }

    fn free(&self) -> Vec<u32> {
        let is_taken = |slot: &u32| self.rentals.iter().any(|it| it.slots.contains(slot));
        (0..self.gpus).filter(|slot| !is_taken(slot)).collect()
    }
}

impl Double {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn gpu(slot: u32) -> GpuId {
        GpuId::try_from(format!("GPU-{slot:08}")).expect("a valid identifier")
    }

    pub fn fault(&self, change: impl FnOnce(&mut Faults)) {
        change(&mut self.state().faults);
    }

    /// A renter asks for a GPU on demand, or for the whole server on the spot market. The answer
    /// is whether Clore.ai lets them in.
    pub fn rent(&self, slot: u32, class: Class) -> bool {
        let state = self.state();
        let host = &state.hosts[&SERVER];
        let accepts = CURRENCIES
            .iter()
            .any(|it| host.pricing[*it].as_f64().is_some_and(|price| price > 0.0));
        let is_open = !host.is_hidden && accepts;
        let free = state.free();
        let can = match class {
            Class::OnDemand => free.contains(&slot),
            Class::Interruptible => free.len() == state.gpus as usize,
        };
        drop(state);
        if is_open && can {
            self.rent_through(slot, class);
        }
        is_open && can
    }

    /// A renter is there, whatever the server's settings say.
    pub fn rent_through(&self, slot: u32, class: Class) {
        let slots = match class {
            Class::OnDemand => vec![slot],
            Class::Interruptible => (0..self.state().gpus).collect(),
        };
        self.rent_at(slots, class, "CLORE-Blockchain", 240.0);
    }

    /// The same, for so much a day.
    pub fn rent_at(&self, slots: Vec<u32>, class: Class, currency: &str, price: f64) {
        let since = self.clock.elapsed();
        let mut state = self.state();
        state.next += 1;
        let rental = Rental {
            id: state.next,
            class,
            slots,
            currency: currency.to_owned(),
            price,
            since,
        };
        state.rentals.push(rental);
    }

    /// Whoever has this GPU leaves.
    pub fn finish(&self, slot: u32) {
        self.state().rentals.retain(|it| !it.slots.contains(&slot));
    }

    /// Whether the server is hidden in truth.
    pub fn is_hidden(&self) -> bool {
        self.state().hosts[&SERVER].is_hidden
    }

    /// The host changes this on Clore.ai's own page.
    pub fn by_hand(&self, change: impl FnOnce(&mut Terms<'_>)) {
        let mut state = self.state();
        let host = state.host();
        change(&mut Terms {
            name: &mut host.name,
            is_hidden: &mut host.is_hidden,
            hours: &mut host.hours,
            pricing: &mut host.pricing,
            spot: &mut host.spot,
            autoprice: &mut host.autoprice,
            dollars: &mut host.dollars,
        });
        state.before = None;
    }

    /// The host gives each of two servers the other one's name.
    pub fn swap_names(&self) {
        let mut state = self.state();
        let names = [SERVER, OTHER_SERVER].map(|id| state.hosts[&id].name.clone());
        for (id, name) in [OTHER_SERVER, SERVER].into_iter().zip(names) {
            state.hosts.get_mut(&id).expect("a server").name = name;
        }
    }

    /// The listing as it is in truth.
    pub fn listing(&self) -> Value {
        let state = self.state();
        let host = &state.hosts[&SERVER];
        json!([
            host.hours,
            host.pricing,
            host.spot,
            host.autoprice,
            host.dollars,
            host.renews
        ])
    }

    /// Every request so far.
    pub fn log(&self) -> Vec<(String, String)> {
        self.state().log.clone()
    }

    /// How often its installer was fetched.
    pub fn installers(&self) -> u32 {
        self.state().installers
    }

    /// How many requests so far came too soon.
    pub fn too_soon(&self) -> u32 {
        self.state().too_soon
    }

    /// The settings that were sent, oldest first.
    pub fn sent(&self) -> Vec<Value> {
        self.state().sent.clone()
    }

    /// Runs this right after the next answer about this server was made.
    pub fn after_config(&self, step: impl FnOnce(&Self) + Send + 'static) {
        self.state().after_config = Some(Box::new(step));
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
                "auth" => key = value.trim().to_owned(),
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
        if target == INSTALLER {
            assert!(
                key.is_empty(),
                "the key went to who publishes the installer"
            );
            let mut state = self.state();
            state.installers += 1;
            let (status, text) = state.faults.installer.clone().unwrap_or_default();
            drop(state);
            answer(reader.get_mut(), status, &text)?;
            return Ok(true);
        }
        let latency = self.state().faults.latency;
        let came = self.clock.elapsed();
        self.clock.advance(latency);
        let forced = {
            let mut state = self.state();
            state.log.push((method.clone(), target.clone()));
            state.faults.answer.clone()
        };
        let (status, text) = match forced {
            Some(answer) => answer,
            None => match self.answer(&method, &target, &key, &body, came) {
                Some(Reply(status, answer)) => (status, answer.to_string()),
                None => return Ok(false),
            },
        };
        answer(reader.get_mut(), status, &text)?;
        Ok(true)
    }

    /// The answer, or none if the connection is to break.
    fn answer(
        &self,
        method: &str,
        target: &str,
        key: &str,
        body: &Value,
        came: Duration,
    ) -> Option<Reply> {
        let mut state = self.state();
        let is_too_soon = state
            .last
            .replace(came)
            .is_some_and(|last| came < last + Duration::from_secs(1));
        if is_too_soon {
            state.too_soon += 1;
            return Some(code(5));
        }
        if key != KEY {
            return Some(code(3));
        }
        match (method, target) {
            ("GET", "/v1/my_servers") => {
                let named = state.hosts.values().map(|it| json!({"name": it.name}));
                let mut servers: Vec<Value> = named.collect();
                // One that was never set up.
                servers.insert(0, json!({"name": "rig none", "init_token": INIT_TOKEN}));
                Some(Reply(
                    200,
                    json!({"servers": servers, "limit": 16, "code": 0}),
                ))
            }
            ("GET", "/v1/server_config") => {
                let name = body["server_name"].as_str().unwrap_or_default();
                let host = state.hosts.iter().find(|(_, it)| it.name == name);
                let Some((id, _)) = host else {
                    return Some(Reply(200, json!({"code": 6, "error": "server_not_found"})));
                };
                let id = *id;
                let config = self.config(&state, id);
                let step = state.after_config.take_if(|_| id == SERVER);
                drop(state);
                if let Some(step) = step {
                    step(self);
                }
                let answer = json!({"config": config, "creation_completed": true, "code": 0});
                Some(Reply(200, answer))
            }
            ("POST", "/v1/set_server_settings") => self.set(&mut state, body),
            _ => {
                state.unknown.push(format!("{method} {target}"));
                Some(code(4))
            }
        }
    }

    fn config(&self, state: &State, id: u64) -> Value {
        let now = self.clock.elapsed();
        let host = &state.hosts[&id];
        let mut is_hidden = host.is_hidden;
        if let Some((before, _)) = state
            .before
            .filter(|(_, until)| id == SERVER && now < *until)
        {
            is_hidden = before;
        }
        let rentals = state.rentals.iter();
        let rentals = rentals.filter(|it| id == SERVER && now >= it.since + state.faults.rent_lag);
        let rentals: Vec<&Rental> = rentals.collect();
        let rented: usize = rentals.iter().map(|it| it.slots.len()).sum();
        let status = match rentals.first().map(|it| it.class) {
            None => 0,
            Some(Class::Interruptible) => 1,
            Some(Class::OnDemand) => 2,
        };
        let mut config = json!({
            "name": host.name,
            "connected": true,
            "visibility": if is_hidden { "hidden" } else { "public" },
            "pricing": host.pricing,
            "spot_pricing": host.spot,
            "mrl": host.hours,
            "auto_renew_allowed": host.renews,
            "online": true,
            "initialized": true,
            "id": id,
            "rental_status": status,
            "specs": {"gpu": format!("{}x Simulated GPU", state.gpus), "ram": 64},
            "autoprice": host.autoprice,
            "tenants": [],
        });
        if !host.dollars.is_null() {
            config["usd_pricing"] = host.dollars.clone();
        }
        if !rentals.is_empty() {
            let tenant = |it: &&Rental| {
                json!({
                    "rental_type": if it.class == Class::OnDemand { "on-demand" } else { "spot" },
                    "currency": it.currency,
                    "price": it.price,
                    "remaining_time": 1_800_000_000_000_u64,
                    "gpu_count": it.slots.len(),
                })
            };
            config["tenants"] = rentals.iter().map(tenant).collect();
            let is_full = rented >= state.gpus as usize;
            config["rental_state"] = json!(if is_full { "full" } else { "partial" });
            config["rented_gpus"] = json!(rented);
            config["total_gpus"] = json!(state.gpus);
        }
        if id == SERVER {
            for (name, value) in &state.faults.fields {
                config[*name] = value.clone();
                if value.is_null() {
                    config.as_object_mut().expect("an object").remove(*name);
                }
            }
        }
        config
    }

    fn set(&self, state: &mut State, body: &Value) -> Option<Reply> {
        state.sent.push(body.clone());
        if let Some((status, answer)) = state.faults.set_answer.take() {
            return Some(Reply(status, answer));
        }
        if let Some(refused) = state.faults.refuses {
            return Some(code(refused));
        }
        let has = |name: &str| body[name].is_number();
        let is_whole = body["availability"].is_boolean()
            && body["mrl"]
                .as_u64()
                .is_some_and(|it| (6..=3000).contains(&it))
            && has("bitcoin_on_demand")
            && has("bitcoin_spot");
        let id = state.hosts.iter().find(|(_, it)| body["name"] == it.name);
        let (Some(id), true) = (id.map(|(id, _)| *id), is_whole) else {
            return Some(code(2));
        };
        assert_eq!(id, SERVER, "another server was changed");
        if state.faults.ignores {
            return Some(code(0));
        }
        let lag = state.faults.lag;
        let forgets = state.faults.forgets;
        let host = state.host();
        let was_hidden = host.is_hidden;
        host.is_hidden = body["availability"] == false;
        host.hours = body["mrl"].as_u64().expect("a number");
        if let Some(renews) = body["auto_renew_allowed"].as_bool() {
            host.renews = renews;
        }
        for currency in CURRENCIES {
            let in_dollars = body["autoprice"][currency] == "usd";
            let of = |kind: &str| body[format!("{currency}_{kind}")].as_f64().unwrap_or(0.0);
            // What a price comes to that follows the dollar is invented.
            let dollars = |kind: &str| body["usd_pricing"][currency][kind].as_f64();
            let price = |kind: &str| match in_dollars {
                true => dollars(kind).unwrap_or(0.0) * 0.01,
                false => of(kind),
            };
            let is_kept = body[format!("enabled-{currency}")] == true
                && !(host.is_hidden && forgets == Some(currency));
            host.pricing[currency] = json!(if is_kept { price("on_demand") } else { 0.0 });
            host.spot[currency] = json!(if is_kept { price("spot") } else { 0.0 });
        }
        let follows = body["autoprice"].as_object().into_iter().flatten();
        let follows = follows.filter(|(_, how)| *how == "usd");
        host.autoprice = follows
            .map(|(name, how)| (name.clone(), how.clone()))
            .collect();
        host.dollars = body["usd_pricing"].clone();
        state.before = Some((was_hidden, self.clock.elapsed() + lag));
        match std::mem::take(&mut state.faults.loses_answer) {
            true => None,
            false => Some(code(0)),
        }
    }
}

/// What a host can change on Clore.ai's own page.
pub struct Terms<'a> {
    pub name: &'a mut String,
    pub is_hidden: &'a mut bool,
    pub hours: &'a mut u64,
    pub pricing: &'a mut Value,
    pub spot: &'a mut Value,
    pub autoprice: &'a mut Value,
    pub dollars: &'a mut Value,
}

impl Machine for Double {
    fn read(&self) -> Result<Reading, MachineError> {
        let state = self.state();
        let gpus = (0..state.gpus + state.faults.extra_gpus).map(|index| Gpu {
            id: Self::gpu(index),
            index,
            name: "Simulated GPU".to_owned(),
        });
        Ok(Reading {
            gpus: gpus.collect(),
            busy: BTreeSet::new(),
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
        let order = faults.order_name.unwrap_or("clore-order-");
        let orders = state.rentals.iter();
        let orders = orders.map(|it| (format!("{order}{}", it.id), it.slots.clone()));
        let others = faults.containers.iter();
        let others = others.map(|(name, slots)| ((*name).to_owned(), slots.clone()));
        let containers = orders.chain(others).map(|(name, slots)| Container {
            id: name.clone(),
            name,
            gpus: slots.iter().map(|slot| Self::gpu(*slot)).collect(),
        });
        Ok(Inventory {
            gpus,
            containers: containers.collect(),
        })
    }
}
