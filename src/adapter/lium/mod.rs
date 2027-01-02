//! Lium, watched from outside.
//!
//! # What a block is
//!
//! New rentals of the node are paused on Lium, which leaves a running one alone. Lium pauses a
//! whole node or nothing: [`Scope::Machine`].
//!
//! # What shapes this adapter
//!
//! - **Each pause has an ID,** and Lium says to whoever asks for one whether that request made it.
//!   So hostmux lifts a pause only by the ID of one that it made, which Lium refuses for any
//!   other. See [`note`].
//! - **An answer that was lost proves nothing.** A pause that is there after that may be somebody
//!   else's. It stays, and the host is told.
//! - **Whoever has no key that counts is answered as a stranger,** with less in the answer. So
//!   hostmux looks for what Lium tells a node's owner alone. Without it nobody is given a GPU, and
//!   renters are still read, so that the GPU of one is kept from other marketplaces.
//! - **Lium names the GPUs of a rental.** Where its answers do not agree on them, a renter could
//!   have any, and nobody else is given one.
//! - **Lium runs a job of its own on an idle node.** It ends after a pause, and minutes later. Until
//!   then its GPUs are in use. hostmux ends no container of Lium's.
//! - **Nobody is ever displaced.**
//!
//! Lium looks for other users of the GPUs. hostmux hides nothing from it and times nothing by it.

mod client;
#[cfg(feature = "usage")]
mod earnings;
mod note;
mod pass;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::Deserialize;

pub use super::key::{Key, Others};
use super::{Adapter, AdapterError, Block, KeyFile, Observation, Options, Scope, Somewhere};
use crate::clock::{Clock, SystemClock, Timestamp};
use crate::machine::{Inventory, Machine, MachineError, RealMachine, SystemExec};
use crate::names::{Class, GpuId, MachineId, Marketplace, NodeId};
pub use client::{CALLS, NO_SUCH_NODE, Pace};
use client::{Call, Client, Trouble};
use note::{Found, Shelf};
pub use note::{Note, State};
pub use pass::{FORM, Pass};

/// The marketplace's name in the settings.
pub const NAME: &str = "lium";

/// The file in the coordinator's directory that says that hostmux paused the node.
pub const NOTE: &str = "lium-pause.json";

/// How the container of a rental is named.
const RENTAL: &str = "pod_";
/// How that of Lium's own job on an idle node is.
pub const IDLE_JOB: &str = "filler_";
/// How one is that Lium tests the node with.
const TEST: &str = "health_check_";

/// How long Lium's own job can take to end after a pause: "within about five minutes". One that was
/// there for longer and computes nothing is the empty one that a host can choose.
const JOB_ENDS: Duration = Duration::from_secs(360);

/// How long a request to pause that did not show its effect is still looked out for.
const LATEST: Duration = Duration::from_secs(120);

/// A command that reads the machine may take this long.
const COMMAND_LIMIT: Duration = Duration::from_secs(4);

/// Where a host sees their nodes.
pub const NODES: &str = "https://provider.lium.io/nodes";

/// Where Lium's API is, and where it publishes the prices that it takes.
#[must_use]
pub const fn addresses() -> (&'static str, &'static str) {
    (client::ADDRESS, client::LIMITS)
}

/// What an adapter for Lium is made of.
pub struct Parts {
    /// The API's address. Anything but Lium's own is for tests.
    pub address: String,
    /// Where the limits of prices are read, if they are.
    pub limits: Option<String>,
    /// Lium's ID for this node.
    pub node: NodeId,
    /// The coordinator's key.
    pub pass: Pass,
    /// This machine, to see its containers.
    pub machine: Arc<dyn Machine>,
    /// The time.
    pub clock: Arc<dyn Clock>,
    /// How long things may take.
    pub pace: Pace,
    /// The file for the note. Without one nothing can be paused.
    pub note: Option<PathBuf>,
}

/// The adapter.
pub struct Lium {
    name: Marketplace,
    node: NodeId,
    client: Client,
    pass: Pass,
    machine: Arc<dyn Machine>,
    shelf: Shelf,
    memory: Mutex<Memory>,
    #[cfg(feature = "usage")]
    earnings: Option<Arc<earnings::EarningsReader>>,
}

/// What this process knows beside the note. Nothing here is needed to find a block again.
#[derive(Default)]
struct Memory {
    /// What Lium said last, if nothing that hostmux did since can have changed it.
    seen: Option<Seen>,
    /// Since when every answer has shown the node as paused, and by which pause.
    closed: Option<(Option<String>, Duration)>,
    /// When hostmux last asked for a pause.
    asked: Option<Duration>,
    /// The end of that is not known, and it can still come until then.
    late: Option<Duration>,
    /// A note that could not be written.
    unwritten: Option<Note>,
    /// When each container of Lium's own job was first seen here.
    jobs: BTreeMap<String, Duration>,
    /// The host was told that the node is paused, and not by hostmux.
    told_paused: bool,
    /// How far the key's end had come when the host was last told.
    told_end: usize,
    notices: Vec<String>,
}

/// What Lium said at one moment.
#[derive(Clone, Debug)]
struct Seen {
    node: Node,
    rentals: Vec<Pod>,
    /// When the node was asked for.
    at: Duration,
    /// Lium did not answer as it does to the node's owner.
    denied: Option<AdapterError>,
    /// The containers of Lium's that were here.
    containers: BTreeSet<String>,
}

/// A rental. Lium gives one in every state here, also one that is starting or was stopped.
#[derive(Clone, Debug, Deserialize)]
struct Pod {
    gpu_count: String,
    gpu_uuids: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct Status {
    status: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
struct Card {
    uuid: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
struct Cards {
    #[serde(default)]
    details: Vec<Card>,
}

#[derive(Clone, Debug, Deserialize)]
struct Specs {
    gpu: Option<Cards>,
}

#[derive(Clone, Debug, Deserialize)]
struct About {
    specs: Specs,
}

/// The node, as Lium describes it. There is more in the answer, such as the node's address and its
/// owner's. That is not read out of it.
#[derive(Clone, Debug, Deserialize)]
struct Node {
    id: String,
    gpu_type: Option<String>,
    price_per_gpu: Option<f64>,
    tier: Option<String>,
    follow_market_floor: Option<f64>,
    new_rentals_pause_requested_at: Option<String>,
    pause_id: Option<String>,
    rented: bool,
    #[serde(default)]
    rented_as_spot: bool,
    rented_gpu_count: usize,
    rented_gpu_uuids: Vec<String>,
    listing_state: Option<String>,
    computed_status: Option<Status>,
    /// Only the node's owner is told this.
    idle_pay_state: Option<String>,
    executor_info: Option<About>,
}

impl Node {
    const fn is_paused(&self) -> bool {
        self.new_rentals_pause_requested_at.is_some()
    }

    /// Whether it is paused and nobody can rent it, by both of Lium's words for that. A word that
    /// hostmux does not know is none.
    fn is_closed(&self) -> bool {
        let known = ["rented", "hidden", "offline", "validating"];
        let state = self.listing_state.as_deref();
        self.is_paused() && state.is_some_and(|state| known.contains(&state))
    }

    fn is_by(&self, pause: &str) -> bool {
        self.is_paused() && self.pause_id.as_deref() == Some(pause)
    }

    /// The GPUs that Lium knows of this node.
    fn gpus(&self) -> Option<BTreeSet<GpuId>> {
        let cards = &self.executor_info.as_ref()?.specs.gpu.as_ref()?.details;
        let ids = cards.iter().map(|card| {
            let id = card.uuid.clone()?;
            GpuId::try_from(id).ok()
        });
        ids.collect::<Option<BTreeSet<GpuId>>>()
            .filter(|it| !it.is_empty())
    }
}

fn failed(why: impl Into<String>) -> AdapterError {
    AdapterError::Failed(why.into())
}

fn no_time(what: &str) -> AdapterError {
    AdapterError::Unreachable(format!("there was not enough time {what}"))
}

/// An ID of Lium's for a pause, if it is one that can be sent back.
fn pause_id(text: Option<String>) -> Option<String> {
    text.filter(|it| NodeId::try_from(it.as_str()).is_ok())
}

/// Who rents.
struct Renters {
    /// The GPUs that Lium names.
    placed: BTreeSet<GpuId>,
    /// How many have a renter at the least, if it does not name them all.
    unplaced: Option<usize>,
}

impl Seen {
    /// The renters among these GPUs. Everything that either answer says counts.
    fn renters(&self, all: &BTreeSet<GpuId>) -> Renters {
        let node = &self.node;
        let take = |names: &[String]| -> BTreeSet<GpuId> {
            let known = names
                .iter()
                .filter_map(|it| GpuId::try_from(it.as_str()).ok());
            known.filter(|id| all.contains(id)).collect()
        };
        let pods = self.rentals.iter().flat_map(|pod| &pod.gpu_uuids);
        let mut is_clear = pods.chain(&node.rented_gpu_uuids).all(|it| {
            let id = GpuId::try_from(it.as_str());
            id.is_ok_and(|id| all.contains(&id))
        });
        let mut placed = take(&node.rented_gpu_uuids);
        let by_node = placed.len();
        let mut counted = node.rented_gpu_count.max(usize::from(node.rented));
        let mut of_pods = 0;
        for pod in &self.rentals {
            let gpus = take(&pod.gpu_uuids);
            // One that says neither has one at the least.
            let count = pod.gpu_count.trim().parse().unwrap_or(1).max(1);
            of_pods += gpus.len().max(count);
            is_clear &= gpus.len() >= count;
            placed.extend(gpus);
        }
        is_clear &= by_node >= counted;
        counted = counted.max(of_pods).max(placed.len());
        if !is_clear {
            counted = counted.max(1);
        }
        Renters {
            unplaced: (!is_clear || counted > placed.len()).then_some(counted),
            placed,
        }
    }

    fn is_rented(&self) -> bool {
        let node = &self.node;
        node.rented
            || node.rented_gpu_count > 0
            || !node.rented_gpu_uuids.is_empty()
            || !self.rentals.is_empty()
    }
}

/// What setup is told of a node.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    /// The GPUs that Lium knows of it, if it names them.
    pub gpus: Option<BTreeSet<GpuId>>,
    /// Its GPU model, by Lium's name.
    pub model: Option<String>,
    /// The pause that is there, and its ID if Lium gives one.
    pub pause: Option<Option<String>>,
    /// What Lium says of it: `rented`, `listed`, `hidden`, `offline` or `validating`.
    pub listing: String,
    /// What Lium's page says of it, such as `VALIDATION_FAILED`.
    pub status: String,
    /// The price of a GPU-hour in dollars.
    pub price: Option<f64>,
    /// `secure`, `spot` or `flex`.
    pub tier: String,
    /// Lium sets the price itself each hour.
    pub follows_market: bool,
    /// How many GPUs have a renter.
    pub rented: usize,
    /// They are renters who can lose them.
    pub is_on_spot: bool,
}

/// The prices that Lium takes for a GPU-hour of one model, in dollars.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
pub struct Limits {
    /// The least, but for nodes of the tier `spot`.
    #[serde(rename = "p_min")]
    pub least: f64,
    /// The most.
    #[serde(rename = "p_max")]
    pub most: f64,
    /// Above this a node earns nothing while it is idle.
    #[serde(rename = "soft_price_limit")]
    pub soft: Option<f64>,
}

/// The least that Lium takes of any node for a GPU-hour.
pub const LEAST: f64 = 0.005;

impl Lium {
    /// An adapter for this machine, as the settings describe it.
    ///
    /// # Errors
    ///
    /// Says what is missing or wrong. Lium is not asked.
    pub fn from_options(options: &Options) -> Result<Self, String> {
        Self::with_pass(options, Pass::read)
    }

    /// Whether [`Self::from_options`] would give one, with what `read` says is in the key's
    /// file: `None` if the key is about to be written there.
    ///
    /// # Errors
    ///
    /// Says what is missing or wrong. Lium is not asked.
    pub fn check_options(
        options: &Options,
        read: &dyn Fn(&Path) -> Result<Option<KeyFile>, String>,
    ) -> Result<(), String> {
        let pass = |path: &Path| match read(path)? {
            Some(file) => Pass::from_file(&file),
            // Setup looks at the key itself before it writes it.
            None => Pass::new("lpk_on-its-way@2027-01-01"),
        };
        Self::with_pass(options, pass).map(drop)
    }

    fn with_pass(
        options: &Options,
        read: impl Fn(&Path) -> Result<Pass, String>,
    ) -> Result<Self, String> {
        let node = options.machine.as_ref().and_then(MachineId::node);
        let node =
            node.ok_or("the settings do not give Lium's ID for this node, as \"machine\"")?;
        let file = options
            .key_file
            .as_ref()
            .ok_or("the settings do not name the file with the key, as \"key_file\"")?;
        let directory = options.state_directory.as_ref();
        let pass = read(file)?;
        let clock: Arc<dyn Clock> = Arc::new(SystemClock::default());
        let lium = Self::new(Parts {
            address: client::ADDRESS.to_owned(),
            limits: None,
            node: node.clone(),
            pass: pass.clone(),
            machine: Arc::new(RealMachine::new(SystemExec::new(COMMAND_LIMIT))),
            clock: clock.clone(),
            pace: Pace::default(),
            note: directory.map(|it| it.join(NOTE)),
        })?;
        #[cfg(feature = "usage")]
        let lium = match options.earnings {
            true => lium.with_earnings(client::ADDRESS, clock)?,
            false => lium,
        };
        Ok(lium)
    }

    /// An adapter from its parts.
    ///
    /// # Errors
    ///
    /// Fails if the system has no certificates to know Lium by.
    pub fn new(parts: Parts) -> Result<Self, String> {
        Ok(Self {
            name: Marketplace::try_from(NAME).expect("a valid name"),
            client: Client::new(
                (&parts.address, parts.limits.as_deref()),
                parts.node.clone(),
                parts.pass.key.clone(),
                parts.clock,
                parts.pace,
            )?,
            node: parts.node,
            pass: parts.pass,
            machine: parts.machine,
            shelf: Shelf { file: parts.note },
            memory: Mutex::default(),
            #[cfg(feature = "usage")]
            earnings: None,
        })
    }

    /// The same adapter, which also reads what the host earned.
    ///
    /// # Errors
    ///
    /// As [`Self::new`].
    #[cfg(feature = "usage")]
    pub fn with_earnings(self, address: &str, clock: Arc<dyn Clock>) -> Result<Self, String> {
        let (node, key) = (self.node.clone(), self.pass.key.clone());
        let reader = earnings::EarningsReader::new(address, node, key, clock, *self.client.pace())?;
        Ok(Self {
            earnings: Some(Arc::new(reader)),
            ..self
        })
    }

    /// The node as setup shows it. It changes nothing.
    ///
    /// # Errors
    ///
    /// Lium cannot be reached, does not take the key or has no such node.
    pub fn look(&self) -> Result<Look, AdapterError> {
        let until = self.deadline();
        let seen = self.ask(&mut self.memory(), BTreeSet::new(), until)?;
        match &seen.denied {
            Some(error) => Err(error.clone()),
            None => Ok(self.shown(&seen)),
        }
    }

    fn shown(&self, seen: &Seen) -> Look {
        let node = &seen.node;
        let text = |text: Option<&String>| self.client.clean(text.map_or("unknown", |it| it));
        let status = node.computed_status.as_ref();
        let gpus = node.gpus();
        let renters = seen.renters(gpus.as_ref().unwrap_or(&BTreeSet::new()));
        Look {
            gpus,
            model: node.gpu_type.as_ref().map(|it| self.client.clean(it)),
            pause: node.is_paused().then(|| pause_id(node.pause_id.clone())),
            listing: text(node.listing_state.as_ref()),
            status: text(status.and_then(|it| it.status.as_ref())),
            price: node.price_per_gpu,
            tier: text(node.tier.as_ref()),
            follows_market: node.follow_market_floor.is_some(),
            rented: renters.unplaced.unwrap_or(renters.placed.len()),
            is_on_spot: node.rented_as_spot,
        }
    }

    /// The prices that Lium takes for this model. `None` if it has none under that name.
    ///
    /// # Errors
    ///
    /// Lium cannot be reached, or two rows have that name.
    pub fn limits(&self, model: &str) -> Result<Option<Limits>, AdapterError> {
        #[derive(Deserialize)]
        struct Row {
            name: String,
            #[serde(flatten)]
            limits: Limits,
        }
        let all: Vec<Row> = self.client.read(&Call::Limits, self.deadline())?;
        let mut rows = all.into_iter().filter(|row| row.name == model);
        let found = rows.next().map(|row| row.limits);
        if rows.next().is_some() {
            return Err(failed("Lium gives the prices of this GPU model twice"));
        }
        let is_one = |it: &Limits| it.least.is_finite() && it.most.is_finite() && it.most > 0.0;
        if found.as_ref().is_some_and(|it| !is_one(it)) {
            return Err(failed("Lium gives no usable limits for this GPU model"));
        }
        Ok(found)
    }

    /// Gives the node this price for a GPU-hour, and looks until Lium shows it. Setup alone does
    /// this, after the host's yes. `before` is given what Lium shows right before the request, and
    /// can stop it.
    ///
    /// # Errors
    ///
    /// The flag says whether the price may have changed.
    pub fn list(
        &self,
        price: f64,
        before: &dyn Fn(&Look) -> Result<(), String>,
    ) -> Result<(), (bool, AdapterError)> {
        let until = self.deadline();
        let mut memory = self.memory();
        let unchanged = |error| (false, error);
        let seen = self.own(&mut memory, until).map_err(unchanged)?;
        before(&self.shown(&seen)).map_err(|why| (false, failed(why)))?;
        memory.seen = None;
        match self.client.change(&Call::Price { price }, until) {
            Ok(()) | Err(Trouble::Unclear(_)) => {}
            Err(trouble) => return Err((false, trouble.into())),
        }
        loop {
            let seen = self.own(&mut memory, until).map_err(|it| (true, it))?;
            let now = seen.node.price_per_gpu;
            if now.is_some_and(|now| is_same_price(now, price)) {
                return Ok(());
            }
            let poll = self.client.now() + self.client.pace().poll;
            if !self.client.wait_until(poll, until) {
                let why = "Lium does not show the price that it was given";
                return Err((true, failed(why)));
            }
        }
    }

    /// What the host is to do about the key's end, if that is near or over.
    #[must_use]
    pub fn warning(&self) -> Option<String> {
        self.pass.warning(self.client.today())
    }

    fn memory(&self) -> MutexGuard<'_, Memory> {
        // What a call that panicked left there is at the worst missing.
        self.memory.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn deadline(&self) -> Duration {
        self.client.now() + self.client.pace().call
    }

    /// Asks Lium for the node, and then for its rentals: whoever came before the node was paused is
    /// in an answer that was asked for after one that shows the pause.
    fn ask(
        &self,
        memory: &mut Memory,
        containers: BTreeSet<String>,
        until: Duration,
    ) -> Result<Seen, AdapterError> {
        memory.seen = None;
        let at = self.client.now();
        let node: Result<Node, _> = self.client.read(&Call::Node, until);
        let (node, mut denied) = match node {
            Ok(node) => {
                let is_owners = node.idle_pay_state.is_some();
                let denied = (!is_owners).then(|| AdapterError::Denied(self.as_stranger()));
                (node, denied)
            }
            // Anybody may read who rents it.
            Err(AdapterError::Denied(why)) => {
                let why = format!("{why}. {}", self.as_stranger());
                let node = self.client.read_as_anybody(&Call::Node, until);
                (
                    node.map_err(|_| AdapterError::Denied(why.clone()))?,
                    Some(AdapterError::Denied(why)),
                )
            }
            Err(error) => return Err(error),
        };
        if node.id != self.node.as_str() {
            return Err(failed("Lium answered about another node"));
        }
        let rentals = match &denied {
            Some(_) => self.client.read_as_anybody(&Call::Pods, until)?,
            None => match self.client.read(&Call::Pods, until) {
                Err(AdapterError::Denied(why)) => {
                    denied = Some(AdapterError::Denied(why));
                    self.client.read_as_anybody(&Call::Pods, until)?
                }
                other => other?,
            },
        };
        memory.closed = match (node.is_closed(), memory.closed.take()) {
            (false, _) => None,
            (true, Some((pause, since))) if pause == node.pause_id => Some((pause, since)),
            (true, _) => Some((node.pause_id.clone(), self.client.now())),
        };
        Ok(Seen {
            node,
            rentals,
            at,
            denied,
            containers,
        })
    }

    fn as_stranger(&self) -> String {
        format!(
            "Lium does not answer as it does to the owner of node {}. The key may have ended, which \
             it does on {} as you said, may have been revoked, which a new password or e-mail \
             address does too, lacks the scope read, or is another account's",
            self.node, self.pass.last_day
        )
    }

    /// The same for the owner alone. Nothing is changed on an answer for a stranger.
    fn own(&self, memory: &mut Memory, until: Duration) -> Result<Seen, AdapterError> {
        let seen = self.ask(memory, BTreeSet::new(), until)?;
        match &seen.denied {
            Some(error) => Err(error.clone()),
            None => Ok(seen),
        }
    }

    /// What Lium said, if that is not too old, or what it says now.
    fn recent(
        &self,
        memory: &mut Memory,
        containers: Option<BTreeSet<String>>,
        until: Duration,
    ) -> Result<Seen, AdapterError> {
        let now = self.client.now();
        let known = memory.seen.as_mut().filter(|seen| {
            let is_same = containers
                .as_ref()
                .is_none_or(|now| *now == seen.containers);
            is_same && now < seen.at + self.client.pace().every
        });
        if let Some(seen) = known {
            return Ok(seen.clone());
        }
        let before = memory.seen.as_ref().map(|it| it.containers.clone());
        let containers = containers.or(before).unwrap_or_default();
        let seen = self.ask(memory, containers, until)?;
        memory.seen = Some(seen.clone());
        Ok(seen)
    }

    /// Whether this answer was asked for so long after the pause showed that whoever came before it
    /// shows too.
    fn is_settled(&self, memory: &Memory, seen: &Seen) -> bool {
        let closed = memory
            .closed
            .as_ref()
            .filter(|it| it.0 == seen.node.pause_id);
        seen.node.is_closed()
            && closed.is_some_and(|(_, since)| seen.at >= *since + self.client.pace().settle)
    }

    fn write(&self, memory: &mut Memory, note: &Note) -> Result<(), AdapterError> {
        memory.unwritten = Some(note.clone());
        self.shelf.write(note).map_err(failed)?;
        memory.unwritten = None;
        Ok(())
    }

    fn clear(&self, memory: &mut Memory) -> Result<(), AdapterError> {
        memory.unwritten = None;
        self.shelf.clear().map_err(failed)
    }

    /// What is written down, for a node that shows so. What it says of a pause that is not there
    /// any more, or is not known to be hostmux's, goes: that pause is the host's or Lium's to lift.
    fn note_for(&self, memory: &mut Memory, node: &Node) -> Result<Found, AdapterError> {
        if let Some(note) = memory.unwritten.clone() {
            // Only this process knows it, such as the ID of a pause that Lium just made.
            self.write(memory, &note)?;
        }
        let found = self.shelf.read(&self.node).map_err(failed)?;
        let Found::Note(note) = &found else {
            return Ok(found);
        };
        let what = match (&note.pause, node.is_paused()) {
            (Some(pause), true) if node.is_by(pause) => return Ok(found),
            // It is asked for, or was and did not come yet.
            (None, false) if note.state == State::Pausing => return Ok(found),
            (_, false) => None,
            (None, true) => Some(
                "hostmux asked Lium to pause your node and got no clear answer. A pause is there, \
                 and whether it is hostmux's or your own cannot be told",
            ),
            (Some(_), true) => Some(
                "The pause that hostmux made on Lium has gone, and another one is there that \
                 hostmux did not make",
            ),
        };
        self.clear(memory)?;
        memory.late = None;
        if let Some(what) = what {
            memory.notices.push(format!("{what}. {}", stays()));
            memory.told_paused = true;
        }
        Ok(Found::Nothing)
    }

    /// Asks for a pause, and looks until it is proved. `is_first` says that nothing was written
    /// down before.
    fn pause(
        &self,
        memory: &mut Memory,
        is_first: bool,
        until: Duration,
    ) -> Result<(), AdapterError> {
        let mut note = Note::new(self.node.clone());
        self.write(memory, &note)?;
        memory.seen = None;
        memory.closed = None;
        let made = self.client.pause(until);
        memory.asked = Some(self.client.now());
        match made {
            Ok(made) if made.id != self.node.as_str() => {
                Err(failed("Lium answered about another node"))
            }
            Ok(made) if !made.paused_by_this_call => {
                self.clear(memory)?;
                Err(failed(
                    "the node was paused by somebody else while hostmux was about to do it. It is \
                     looked at anew",
                ))
            }
            Ok(made) => {
                let Some(pause) = pause_id(made.pause_id) else {
                    return Err(failed(
                        "Lium paused the node and did not say which pause that is, so hostmux could \
                         not lift it again",
                    ));
                };
                note.pause = Some(pause);
                self.write(memory, &note)?;
                self.prove(memory, note, until)
            }
            Err(trouble @ Trouble::Unclear(_)) => {
                memory.late = Some(self.client.now() + LATEST);
                Err(trouble.into())
            }
            Err(trouble) => {
                // An earlier request may still come, and then the note has to be there.
                if is_first {
                    self.clear(memory)?;
                }
                Err(trouble.into())
            }
        }
    }

    /// Looks until hostmux's pause surely is there, and was for long enough.
    fn prove(
        &self,
        memory: &mut Memory,
        mut note: Note,
        until: Duration,
    ) -> Result<(), AdapterError> {
        let pause = note.pause.clone().unwrap_or_default();
        loop {
            let seen = self.own(memory, until)?;
            let is_there = seen.node.is_by(&pause);
            if is_there && self.is_settled(memory, &seen) {
                note.state = State::Paused;
                return self.write(memory, &note);
            }
            let poll = self.client.now() + self.client.pace().poll;
            let since = memory.closed.as_ref().filter(|_| is_there).map(|it| it.1);
            let next = since.map_or(poll, |since| since + self.client.pace().settle);
            if !self.client.wait_until(next.max(self.client.now()), until) {
                return Err(match since {
                    Some(_) => no_time("to see that the node stays paused"),
                    None => failed(
                        "Lium still shows the node as one that can be rented, after hostmux paused \
                         it",
                    ),
                });
            }
        }
    }

    /// Lifts hostmux's own pause, and looks until it has gone.
    fn resume(
        &self,
        memory: &mut Memory,
        mut note: Note,
        until: Duration,
    ) -> Result<(), AdapterError> {
        let pause = note.pause.clone().unwrap_or_default();
        note.state = State::Resuming;
        self.write(memory, &note)?;
        memory.seen = None;
        let call = Call::Resume {
            pause: pause.clone(),
        };
        match self.client.change(&call, until) {
            // What it does late it does to this pause alone.
            Ok(()) | Err(Trouble::Unclear(_) | Trouble::AnotherPause) => {}
            Err(trouble) => return Err(trouble.into()),
        }
        loop {
            let seen = self.own(memory, until)?;
            if !seen.node.is_by(&pause) {
                // It says so if another one is there.
                return self.note_for(memory, &seen.node).map(drop);
            }
            let poll = self.client.now() + self.client.pace().poll;
            if !self.client.wait_until(poll, until) {
                return Err(failed(
                    "Lium still shows hostmux's pause, after hostmux lifted it",
                ));
            }
        }
    }

    /// The containers of Lium's that have a GPU though nobody rents it.
    fn busy(&self, memory: &mut Memory, inventory: &Inventory) -> BTreeSet<GpuId> {
        let now = self.client.now();
        let containers = inventory.containers.iter();
        let is_there = |id: &String| containers.clone().any(|it| it.id == *id);
        memory.jobs.retain(|id, _| is_there(id));
        let mut busy = BTreeSet::new();
        for container in &inventory.containers {
            let is_job = container.name.starts_with(IDLE_JOB);
            if is_job {
                let since = *memory.jobs.entry(container.id.clone()).or_insert(now);
                if now >= since + JOB_ENDS {
                    // If it computes, the driver says so.
                    continue;
                }
            }
            let is_rental = container.name.starts_with(RENTAL);
            if !is_job && !is_rental && !container.name.starts_with(TEST) {
                continue;
            }
            match container.gpus.is_empty() && (is_job || is_rental) {
                // Docker may not say which GPUs it has.
                true => busy.extend(inventory.gpus.iter().map(|gpu| gpu.id.clone())),
                false => busy.extend(container.gpus.iter().cloned()),
            }
        }
        busy
    }

    /// Tells the host of the key's end, once at each of a few moments.
    fn tell_end(&self, memory: &mut Memory, now: Timestamp) {
        let stage = self.pass.stage(now);
        if stage > memory.told_end {
            memory.notices.extend(self.pass.warning(now));
        }
        memory.told_end = stage;
    }
}

/// Whether two prices are one. Lium may round.
#[must_use]
pub fn is_same_price(one: f64, other: f64) -> bool {
    (one - other).abs() < 0.00005
}

fn stays() -> String {
    format!(
        "hostmux leaves it there, so nobody can rent your node on Lium until you click Resume New \
         Rentals on the node's page, {NODES}. Do that once no other marketplace's renter has a GPU"
    )
}

impl Adapter for Lium {
    fn marketplace(&self) -> &Marketplace {
        &self.name
    }

    fn scope(&self) -> Scope {
        Scope::Machine
    }

    #[cfg(feature = "usage")]
    fn earnings(&self) -> Option<Arc<dyn crate::usage::earnings::Earnings>> {
        let reader = Arc::clone(self.earnings.as_ref()?);
        Some(reader)
    }

    /// Lium ends a renter's use for nobody whom hostmux could ask for.
    fn can_displace(&self) -> bool {
        false
    }

    /// Lium has no call that says what a key may do. That this one may pause shows with the first
    /// pause.
    fn health(&self) -> Result<(), AdapterError> {
        let until = self.deadline();
        let seen = self.recent(&mut self.memory(), None, until)?;
        seen.denied.map_or(Ok(()), Err)
    }

    fn observe(&self) -> Result<Observation, AdapterError> {
        let until = self.deadline();
        let mut memory = self.memory();
        let inventory = self.machine.containers().map_err(|MachineError(why)| {
            failed(format!("this machine's containers cannot be read: {why}"))
        })?;
        let theirs = inventory.containers.iter().filter(|it| {
            [RENTAL, IDLE_JOB]
                .iter()
                .any(|start| it.name.starts_with(start))
        });
        let theirs = theirs.map(|it| it.id.clone()).collect();
        let seen = self.recent(&mut memory, Some(theirs), until)?;
        let node = &seen.node;
        let all: BTreeSet<GpuId> = inventory.gpus.iter().map(|gpu| gpu.id.clone()).collect();
        if node.gpus().as_ref() != Some(&all) {
            return Err(failed(format!(
                "the GPUs that Lium knows of node {} are not the ones of this machine. Is that this \
                 machine's node, and does every GPU work?",
                self.node
            )));
        }
        let found = match &seen.denied {
            None => self.note_for(&mut memory, node)?,
            // A stranger's answer can be old, and is no ground to forget a pause.
            Some(_) => self.shelf.read(&self.node).map_err(failed)?,
        };
        let class = match node.rented_as_spot {
            true => Class::Interruptible,
            false => Class::OnDemand,
        };
        let renters = seen.renters(&all);
        let is_everywhere = renters.unplaced.is_some_and(|count| count >= all.len());
        let rented = if is_everywhere {
            all.clone()
        } else {
            renters.placed
        };
        let mut now = Observation {
            rentals: rented.into_iter().map(|gpu| (gpu, class)).collect(),
            somewhere: renters
                .unplaced
                .filter(|_| !is_everywhere)
                .map(|count| Somewhere {
                    among: all.clone(),
                    count,
                    class,
                }),
            busy: self.busy(&mut memory, &inventory),
            wrong: seen.denied.clone(),
            ..Observation::default()
        };
        now.busy.retain(|gpu| !now.rentals.contains_key(gpu));
        match (&found, node.is_paused()) {
            (Found::Note(note), true)
                if note.state == State::Paused
                    && node.is_closed()
                    && note.pause.as_deref().is_some_and(|it| node.is_by(it)) =>
            {
                let is_free = |gpu: &GpuId| !now.rentals.contains_key(gpu);
                now.blocked = all.into_iter().filter(is_free).collect();
            }
            (Found::Note(_), _) => now.unsettled = true,
            (Found::Nothing | Found::Damaged, false) => {}
            (Found::Nothing, true) if seen.denied.is_none() => {
                now.off_market =
                    !seen.is_rented() && now.busy.is_empty() && self.is_settled(&memory, &seen);
                if !std::mem::replace(&mut memory.told_paused, true) {
                    let is_late = memory.late.is_some_and(|until| self.client.now() < until);
                    let what = match is_late {
                        true => {
                            "New rentals of your node are paused on Lium. hostmux asked for a pause \
                             before and got no clear answer, so it may be its own"
                        }
                        false => "New rentals of your node are paused on Lium, and not by hostmux",
                    };
                    memory.notices.push(format!("{what}. {}", stays()));
                }
            }
            // The key is what is wrong.
            (Found::Nothing, true) => {}
            (Found::Damaged, true) => {
                now.wrong = Some(failed(format!(
                    "the node is paused, and the file in which hostmux writes down whether it did \
                     that cannot be understood. Look at the node on {NODES}, and resume new rentals \
                     there if nobody has the machine"
                )));
            }
        }
        if !node.is_paused() && seen.denied.is_none() {
            memory.told_paused = false;
        }
        self.tell_end(&mut memory, self.client.today());
        now.notices = std::mem::take(&mut memory.notices);
        Ok(now)
    }

    fn block(&self, block: &Block) -> Result<(), AdapterError> {
        let until = self.deadline();
        let mut memory = self.memory();
        let mut seen = self.own(&mut memory, until)?;
        if block.gpus.is_empty() {
            return Ok(());
        }
        let found = self.note_for(&mut memory, &seen.node)?;
        match (found, seen.node.is_paused()) {
            (Found::Note(note), true) => match note.state {
                State::Paused if seen.node.is_closed() => Ok(()),
                State::Paused | State::Pausing => self.prove(&mut memory, note, until),
                // That it is lifted may still come, so there has to be another one after that.
                State::Resuming => {
                    self.resume(&mut memory, note, until)?;
                    self.pause(&mut memory, true, until)
                }
            },
            (Found::Damaged, true) => Err(failed("whether hostmux paused the node is not known")),
            (Found::Nothing, true) => {
                while !self.is_settled(&memory, &seen) {
                    let since = memory.closed.as_ref().map(|it| it.1);
                    let poll = self.client.now() + self.client.pace().poll;
                    let next = since.map_or(poll, |since| since + self.client.pace().settle);
                    if !self.client.wait_until(next, until) {
                        return Err(no_time("to see that the node stays paused"));
                    }
                    seen = self.own(&mut memory, until)?;
                    if !seen.node.is_paused() {
                        return Err(failed("the node was paused and no longer is"));
                    }
                }
                match seen.is_rented() {
                    true => Err(failed(
                        "the node is paused on Lium, and not by hostmux, and a renter still has \
                         some of it, so hostmux cannot tell whether it stays so",
                    )),
                    // It can rent nothing.
                    false => Ok(()),
                }
            }
            (found, false) => {
                let is_first = !matches!(found, Found::Note(_));
                self.pause(&mut memory, is_first, until)
            }
        }
    }

    fn unblock(&self, keep: &Block) -> Result<(), AdapterError> {
        let until = self.deadline();
        let mut memory = self.memory();
        loop {
            let seen = self.own(&mut memory, until)?;
            let is_paused = seen.node.is_paused();
            let note = match self.note_for(&mut memory, &seen.node)? {
                Found::Nothing => return Ok(()),
                // It can be rented, so there is nothing that it could say.
                Found::Damaged if !is_paused => return self.clear(&mut memory),
                Found::Damaged => {
                    return Err(failed("whether hostmux paused the node is not known"));
                }
                Found::Note(note) => note,
            };
            if is_paused {
                return match (keep.gpus.is_empty(), note.state) {
                    (true, _) => self.resume(&mut memory, note, until),
                    (false, State::Paused) => Ok(()),
                    (false, State::Pausing) => self.prove(&mut memory, note, until),
                    (false, State::Resuming) => {
                        self.resume(&mut memory, note, until)?;
                        self.pause(&mut memory, true, until)
                    }
                };
            }
            // What was asked for last may still come.
            let asked = *memory.asked.get_or_insert(self.client.now());
            let settled = asked + self.client.pace().settle;
            if self.client.now() >= settled {
                return self.clear(&mut memory);
            }
            if !self.client.wait_until(settled, until) {
                return Err(no_time("to see whether the node is paused"));
            }
        }
    }
}
