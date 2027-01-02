//! Vast, watched from outside.
//!
//! # What a block is
//!
//! An on-demand rental of the host's own machine, which Vast does not bill. It
//! needs an offer, and Vast chooses its GPUs, so a block is on every GPU that
//! Vast still has here: [`Scope::Machine`]. Each block carries a label with this
//! machine's number, and nothing without that label is ever touched.
//!
//! # What was measured on a listed machine, and rules here
//!
//! - **Two lists make the whole.** A machine's contracts are its renters and
//!   never the host's own rentals. Those are only in the list of the host's
//!   instances.
//! - **The lists are late.** A renter whom a block paused, or who has left, still
//!   shows as running for some seconds. So nothing that they say sooner than
//!   [`Pace::settle`] after a block counts as proof of it, and nothing that only
//!   one look shows.
//! - **An offer proves nothing.** It can show for a moment while a block stands,
//!   and there is one for each GPU with an interruptible renter. So a machine is
//!   blocked when every block is proved and the blocks and the renters who surely
//!   run together have exactly its GPUs. Then Vast has none left to rent.
//! - **A container outlives its rental** by some 20 seconds. Its GPU is on offer
//!   again long before that, but is given to nobody until the container ends.
//! - **A renter shows in the API first,** up to half a minute before their
//!   container.
//! - **A stopped block keeps its disk.** So blocks are destroyed, never stopped,
//!   and one that stopped is destroyed before another is made.
//!
//! How a block is proved, and when it is destroyed, is in [`memory`]. No block is
//! made without the time to prove it, and to destroy it if it is wrong, within
//! the same call.
//!
//! The one exception is a GPU that someone has and that is on offer. It is
//! covered before anything that is open is settled or reported.

mod account;
mod answers;
mod client;
#[cfg(feature = "usage")]
mod earnings;
mod installer;
#[cfg(feature = "vast-listing")]
mod listing;
mod memory;
mod probe;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};

pub use account::{Owned, Shown, disk_beside_blocks, is_about_the_key};
use answers::{
    Contract, Contracts, Created, Instance, Instances, Machine, Machines, Offer, Offers,
};
pub use client::{CALLS, EARNINGS_CALLS, LISTING_CALLS, Pace};
use client::{Call, Client, LONGEST_PAUSE, Limit, Silence};
#[cfg(feature = "usage")]
pub use earnings::{EarningsReader, PERMISSION as EARNINGS_PERMISSION};
pub use installer::fetch_installer;
#[cfg(feature = "vast-listing")]
pub use listing::Lister;
use memory::Memory;
pub use probe::{KeyReport, MOVED, Verdict};

pub use super::key::{Key, Others};
use super::{Adapter, AdapterError, Block, KeyFile, Observation, Options, Scope};
use crate::clock::{Clock, SystemClock};
use crate::machine::{Gpu, Inventory, MachineError, RealMachine, SystemExec};
use crate::names::{Class, GpuId, MachineId, Marketplace};

/// The marketplace's name in the settings.
pub const NAME: &str = "vast";

/// The permissions that the coordinator's key needs, by Vast's names. It must
/// not have `machine_write`, which can list, unlist and price.
pub const PERMISSIONS: &[&str] = &["machine_read", "instance_read", "instance_write", "misc"];

/// The file in the coordinator's directory that keeps what is known of blocks.
pub const PROOFS: &str = "vast-blocks.json";

/// What a block runs: nothing, for as long as it is there.
const IMAGE: &str = "busybox:1.36";
const ARGUMENTS: [&str; 2] = ["sleep", "2147483647"];

/// The least disk that a block takes.
const LEAST_DISK_GB: u64 = 10;

/// A command that reads the machine may take this long, and all of them.
const COMMAND_LIMIT: Duration = Duration::from_secs(4);
const COMMANDS_LIMIT: Duration = Duration::from_secs(12);

/// How long what Vast says of the machine itself is good for. A look asks after
/// it first, and a machine that was not on offer may be by now.
const MACHINE_AGE: Duration = Duration::from_secs(40);
const UNLISTED_AGE: Duration = Duration::from_secs(10);

/// After a block paused a renter whom it was to leave alone, none is made
/// beside an interruptible renter for this long. Trying again at every look
/// would pause the same renter each time.
const CAUTION: Duration = Duration::from_secs(600);

/// How often one call tries an offer that turns out to be taken.
const OFFERS_TRIED: u32 = 3;

/// A block's container is there long before this. Without one, the rental is on
/// some other machine.
const CONTAINER_IS_LATE: Duration = Duration::from_secs(300);

/// Where Vast's API is.
#[must_use]
pub const fn address() -> &'static str {
    client::ADDRESS
}

/// What an adapter for Vast is made of.
pub struct Parts {
    /// The API's address. Anything but Vast's own is for tests.
    pub address: String,
    /// Vast's number for this machine.
    pub machine_id: u64,
    /// The coordinator's key.
    pub key: Key,
    /// This machine, to see which containers still run.
    pub machine: Arc<dyn crate::machine::Machine>,
    /// The time.
    pub clock: Arc<dyn Clock>,
    /// How long things may take.
    pub pace: Pace,
    /// The file that keeps what is known of blocks.
    pub proofs: Option<PathBuf>,
}

/// The adapter.
pub struct Vast {
    name: Marketplace,
    client: Client,
    machine: Arc<dyn crate::machine::Machine>,
    /// What Vast last said of the machine itself, and when.
    about: Mutex<Option<(Duration, Machine)>>,
    memory: Mutex<Memory>,
    /// Reads what was earned, if the host turned that on.
    #[cfg(feature = "usage")]
    earnings: Option<Arc<EarningsReader>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Whatever a call that panicked left there is evidence or is missing, and
    // without evidence nothing is granted.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The label of a block, and the interruptible renters it was made to pause.
fn label(machine: u64, paused: &BTreeSet<u64>) -> String {
    let mut label = format!("hostmux-{machine}");
    if !paused.is_empty() {
        label.push_str("-over");
        for contract in paused {
            label.push_str(&format!("-{contract}"));
        }
    }
    label
}

/// The renters that a block was made to pause, or nothing if the label is not
/// one of this machine's blocks.
fn read_label(machine: u64, text: Option<&str>) -> Option<BTreeSet<u64>> {
    let rest = text?.strip_prefix(&format!("hostmux-{machine}"))?;
    if rest.is_empty() {
        return Some(BTreeSet::new());
    }
    let contracts = rest.strip_prefix("-over-")?.split('-');
    contracts.map(|contract| contract.parse().ok()).collect()
}

/// The host's rentals of this machine.
#[derive(Default)]
struct Blocks {
    blocks: BTreeMap<u64, Instance>,
    /// Those that are not hostmux's.
    others: BTreeMap<u64, Instance>,
    /// How many pages the list had.
    pages: u32,
}

impl Blocks {
    fn running(&self) -> impl Iterator<Item = &Instance> {
        self.blocks.values().filter(|block| block.is_running())
    }

    /// The blocks that surely have no GPU any more.
    fn stopped(&self) -> BTreeSet<u64> {
        let stopped = self.blocks.values().filter(|block| block.has_stopped());
        stopped.map(|block| block.id).collect()
    }

    /// How many GPUs the blocks have.
    fn gpus(&self) -> usize {
        self.running().map(Instance::gpus).sum()
    }

    /// How many GPUs the host's rentals may have. Only one that stopped surely has
    /// none.
    fn most_gpus(&self) -> usize {
        let all = self.blocks.values().chain(self.others.values());
        all.filter(|own| !own.has_stopped())
            .map(Instance::gpus)
            .sum()
    }

    fn disk_gb(&self) -> f64 {
        self.running().filter_map(|block| block.disk_space).sum()
    }

    /// One that may have GPUs and is no block of hostmux's.
    fn other_here(&self) -> Option<&Instance> {
        self.others.values().find(|other| !other.has_stopped())
    }
}

/// One look at Vast.
struct View {
    begun: Duration,
    own: Blocks,
    contracts: Vec<Contract>,
}

impl View {
    /// The GPUs of the renters who may be here, by their number.
    fn slots(&self) -> Vec<u32> {
        let here = self.contracts.iter().filter(|contract| contract.is_here());
        here.flat_map(|contract| contract.slots())
            .copied()
            .collect()
    }

    /// How many GPUs Vast has not given to anyone, or why that cannot be told.
    fn left(&self, about: &Machine) -> Result<usize, String> {
        if let Some(other) = self.own.other_here() {
            return Err(format!(
                "your own instance {} is on this machine, and Vast does not say on which GPUs. \
                 Destroy it, or remove your default job",
                other.id
            ));
        }
        let mut here = self.contracts.iter().filter(|contract| contract.is_here());
        if let Some(contract) = here.find(|contract| !contract.is_running()) {
            return Err(format!(
                "contract {} is in a state that hostmux does not know",
                contract.id
            ));
        }
        let slots = self.slots();
        let different: BTreeSet<u32> = slots.iter().copied().collect();
        let taken = slots.len() + self.own.gpus();
        match about.num_gpus.checked_sub(taken) {
            Some(left) if different.len() == slots.len() => Ok(left),
            _ => Err("Vast's lists give away more GPUs than this machine has".to_owned()),
        }
    }
}

/// The numbers that the running containers of Vast's carry, with the GPUs
/// that Docker names for each. Docker may name none.
fn rented_containers(inventory: &Inventory) -> BTreeMap<u64, &BTreeSet<GpuId>> {
    let containers = inventory.containers.iter();
    containers
        .filter_map(|container| {
            let number = container.name.strip_prefix("C.")?.parse().ok()?;
            Some((number, &container.gpus))
        })
        .collect()
}

/// The GPUs of these slots. Vast's number of a GPU is the driver's.
fn gpus_of(slots: &[u32], known: &[Gpu]) -> Result<BTreeSet<GpuId>, AdapterError> {
    slots
        .iter()
        .map(|slot| {
            let gpu = known.iter().find(|gpu| gpu.index == *slot);
            gpu.map(|gpu| gpu.id.clone()).ok_or_else(|| {
                AdapterError::Failed(format!(
                    "Vast has a renter on GPU {slot}, which the driver does not have"
                ))
            })
        })
        .collect()
}

/// A block that is to go, by the last look.
#[derive(Default)]
struct Doomed {
    /// How often Vast was asked to destroy it.
    asked: u32,
    /// When Vast said that it is gone.
    accepted: Option<Duration>,
    /// The lists in a row that do not have it as a block here.
    lists_without: u32,
    /// It is to go because it stopped, so not if it runs again.
    has_stopped: bool,
}

impl Doomed {
    /// Whether to ask for it now.
    const fn is_due(&self) -> bool {
        self.lists_without == 0 && self.accepted.is_none()
    }
}

/// What a rental that was asked for came to.
enum Made {
    Rental(u64),
    /// The request came too soon, and Vast did not look at it.
    TooSoon,
    /// Someone was faster, or the offer was old.
    Taken,
    /// It may or may not be there.
    Unclear,
}

/// What came of an attempt to make blocks.
enum Attempt {
    /// Some may have been made.
    Made,
    /// Someone was faster.
    Taken,
    /// What Vast shows is no longer what the attempt was to rest on.
    Changed,
}

/// What one call wants blocked.
struct Wanted<'a> {
    gpus: usize,
    disk_gb: u64,
    /// The interruptible renters who are to make way.
    paused: &'a BTreeSet<u64>,
    /// Someone has a GPU here. Then blocks that are good stay between two calls,
    /// and otherwise all of them have to be made in one.
    goes_on: bool,
    /// Someone has a GPU that is on offer. The block is made even if this call
    /// has no time left to prove it.
    is_urgent: bool,
}

fn no_time(what: &str) -> AdapterError {
    AdapterError::Unreachable(format!("there was not enough time {what}"))
}

fn failed(why: String) -> AdapterError {
    AdapterError::Failed(why)
}

fn still_listed() -> AdapterError {
    failed("Vast still lists a block that was destroyed".to_owned())
}

impl Vast {
    /// An adapter for this machine, as the settings describe it.
    ///
    /// # Errors
    ///
    /// Says what is missing or wrong. Vast is not asked.
    pub fn from_options(options: &Options) -> Result<Self, String> {
        Self::with_key(options, Key::read)
    }

    /// Whether [`Self::from_options`] would give one, with what `read` says is in the key's
    /// file: `None` if the key is about to be written there.
    ///
    /// # Errors
    ///
    /// Says what is missing or wrong. Vast is not asked.
    pub fn check_options(
        options: &Options,
        read: &dyn Fn(&Path) -> Result<Option<KeyFile>, String>,
    ) -> Result<(), String> {
        let key = |path: &Path| match read(path)? {
            Some(file) => Key::from_file(&file),
            // Setup looks at the key itself before it writes it.
            None => Key::new("on-its-way"),
        };
        Self::with_key(options, key).map(drop)
    }

    fn with_key(
        options: &Options,
        read: impl Fn(&Path) -> Result<Key, String>,
    ) -> Result<Self, String> {
        let machine_id = options
            .machine
            .as_ref()
            .and_then(MachineId::number)
            .ok_or("the settings do not give Vast's number for this machine, as \"machine\"")?;
        let file = options
            .key_file
            .as_ref()
            .ok_or("the settings do not name the file with the key, as \"key_file\"")?;
        let key = read(file)?;
        #[cfg(feature = "usage")]
        let earnings = options.earnings.then(|| {
            let clock = Arc::new(SystemClock::default());
            let pace = Pace::default();
            EarningsReader::new(client::ADDRESS, machine_id, key.clone(), clock, pace)
        });
        let vast = Self::new(Parts {
            address: client::ADDRESS.to_owned(),
            machine_id,
            key,
            machine: Arc::new(RealMachine::new(SystemExec::new(COMMAND_LIMIT))),
            clock: Arc::new(SystemClock::default()),
            pace: Pace::default(),
            proofs: options.state_directory.as_ref().map(|dir| dir.join(PROOFS)),
        })?;
        #[cfg(feature = "usage")]
        let vast = Self {
            earnings: earnings.transpose()?.map(Arc::new),
            ..vast
        };
        Ok(vast)
    }

    /// An adapter from its parts.
    ///
    /// # Errors
    ///
    /// Fails if the machine number is 0, or if the system has no certificates to
    /// know Vast by.
    pub fn new(parts: Parts) -> Result<Self, String> {
        if parts.machine_id == 0 {
            return Err("Vast has no machine 0".to_owned());
        }
        Ok(Self {
            name: Marketplace::try_from(NAME).expect("a valid name"),
            client: Client::new(
                &parts.address,
                parts.machine_id,
                parts.key,
                parts.clock,
                parts.pace,
            )?,
            machine: parts.machine,
            about: Mutex::default(),
            memory: Mutex::new(Memory::new(parts.proofs, parts.machine_id)),
            #[cfg(feature = "usage")]
            earnings: None,
        })
    }

    /// Ends every block of this machine that Vast shows, and looks until all are gone. The
    /// coordinator's own way with nothing to keep, for a host who takes Vast out.
    ///
    /// # Errors
    ///
    /// Some blocks may remain, or it cannot be told.
    pub fn end_blocks(&self) -> Result<(), AdapterError> {
        self.unblock(&Block::default())
    }

    fn deadline(&self) -> Duration {
        self.client.now() + self.client.pace().call
    }

    fn settle(&self) -> Duration {
        self.client.pace().settle
    }

    /// Asks Vast what the key may do, for setup. Each call reads, or names a
    /// machine or an instance that does not exist.
    ///
    /// # Errors
    ///
    /// Fails if Vast cannot be reached, does not know the key or does not let it
    /// read.
    pub fn check_key(&self) -> Result<KeyReport, AdapterError> {
        let until = self.deadline();
        self.about(Duration::ZERO, until)?;
        self.contracts(until)?;
        self.own(until)?;
        let report = lock(&self.memory).key.ask(&self.client, until);
        // Everything was read by now, so this is no word against the key.
        report.map_err(|error| match error {
            AdapterError::Denied(_) => AdapterError::Failed(
                "Vast wants a longer pause before it says what the key can do. Run this again in \
                 some minutes"
                    .to_owned(),
            ),
            other => other,
        })
    }

    /// What Vast says of the machine itself, at most `age` old.
    fn about(&self, age: Duration, until: Duration) -> Result<Machine, AdapterError> {
        if let Some((at, machine)) = *lock(&self.about) {
            let age = match machine.listed {
                Some(false) => age.min(UNLISTED_AGE),
                _ => age,
            };
            if self.client.now() < at + age {
                return Ok(machine);
            }
        }
        let machines: Machines = self.client.read(&Call::Machine, until)?;
        let number = self.client.machine();
        let mut machines = machines.into_vec().into_iter();
        let machine = machines
            .find(|machine| machine.id == number)
            .ok_or_else(|| failed(format!("machine {number} is not one of this key's account")))?;
        *lock(&self.about) = Some((self.client.now(), machine));
        Ok(machine)
    }

    /// The host's own rentals of this machine, from every page of the list.
    fn own(&self, until: Duration) -> Result<Blocks, AdapterError> {
        let mut own = Blocks::default();
        let mut after: Option<String> = None;
        loop {
            let call = Call::Instances {
                after: after.clone(),
            };
            let page: Instances =
                self.client
                    .read(&call, until)
                    .map_err(|error| match (&error, own.pages) {
                        (AdapterError::Unreachable(why), 1..) => failed(format!(
                            "the account's instances fill more than {} pages, which cannot be read \
                         in time: {why}",
                            own.pages
                        )),
                        _ => error,
                    })?;
            own.pages += 1;
            for instance in page.instances {
                if instance.machine_id != Some(self.client.machine()) {
                    continue;
                }
                // hostmux makes no bid, so one with its label is not its own.
                let label = read_label(self.client.machine(), instance.label.as_deref());
                // By number: one that moves between two pages is listed twice.
                match label.is_some() && instance.is_bid != Some(true) {
                    true => own.blocks.insert(instance.id, instance),
                    false => own.others.insert(instance.id, instance),
                };
            }
            match page.next_token {
                Some(next) if next.is_empty() => return Ok(own),
                Some(next) if after.as_ref() == Some(&next) => {
                    return Err(failed(
                        "Vast's list of instances names the same page as the next one".to_owned(),
                    ));
                }
                None => return Ok(own),
                next => after = next,
            }
        }
    }

    /// Every renter's contract on this machine.
    fn contracts(&self, until: Duration) -> Result<Vec<Contract>, AdapterError> {
        let answer: Contracts = self.client.read(&Call::Contracts, until)?;
        if answer.truncated == Some(true) || answer.omitted_count.unwrap_or_default() > 0 {
            return Err(failed(
                "Vast did not give the whole list of renters".to_owned(),
            ));
        }
        let mut contracts: BTreeMap<u64, Contract> = BTreeMap::new();
        for contract in answer.contracts {
            if contract.is_here() && contract.num_gpus != Some(0) && contract.slots().is_empty() {
                return Err(failed(format!(
                    "Vast does not say which GPUs contract {} has",
                    contract.id
                )));
            }
            contracts.insert(contract.id, contract);
        }
        Ok(contracts.into_values().collect())
    }

    /// Looks at the blocks and at the renters after them, and proves the blocks
    /// that it can.
    fn view(&self, memory: &mut Memory, until: Duration) -> Result<View, AdapterError> {
        let begun = self.client.now();
        let own = self.own(until)?;
        let view = View {
            begun,
            own,
            contracts: self.contracts(until)?,
        };
        let now = self.client.now();
        memory.take_in(&view, self.settle(), now);
        Ok(view)
    }

    /// Looks at the renters alone, which shows nothing new of the blocks.
    fn look_again(
        &self,
        memory: &mut Memory,
        until: Duration,
    ) -> Result<Vec<Contract>, AdapterError> {
        let begun = self.client.now();
        let contracts = self.contracts(until)?;
        memory.see_renters(&contracts, begun, self.settle(), self.client.now());
        Ok(contracts)
    }

    /// Reads the containers, which takes [`COMMANDS_LIMIT`] at the most.
    fn containers(&self, memory: &mut Memory) -> Result<Inventory, AdapterError> {
        let inventory = self.machine.containers().map_err(|MachineError(why)| {
            failed(format!("this machine's containers cannot be read: {why}"))
        })?;
        memory.gpus.clone_from(&inventory.gpus);
        Ok(inventory)
    }

    /// Waits until this moment, if that leaves time for anything before `until`.
    fn wait_until(&self, moment: Duration, until: Duration) -> bool {
        let left = moment.saturating_sub(self.client.now());
        left.is_zero() || self.client.wait(left, until)
    }

    /// Rents GPUs of this machine to the host. `offer` is one of this machine's.
    fn create(
        &self,
        offer: u64,
        disk_gb: u64,
        paused: &BTreeSet<u64>,
        limit: Limit,
    ) -> Result<Made, AdapterError> {
        let body: Value = json!({
            "client_id": "me",
            "image": IMAGE,
            "disk": disk_gb,
            "label": label(self.client.machine(), paused),
            "runtype": "args",
            "args": ARGUMENTS,
            // Without a price it is on demand: a bid could be paused.
            "cancel_unavail": true,
        });
        let answer = match self.client.send(&Call::Create { offer, body }, limit) {
            Ok(answer) => answer,
            Err(Silence::NotAsked(_)) => {
                return Err(no_time("to make a block and to prove or undo it"));
            }
            Err(Silence::Unclear(_)) => return Ok(Made::Unclear),
        };
        if answer.status == 200 {
            let made = self.client.understood::<Created>(&answer);
            return Ok(made.map_or(Made::Unclear, |made| Made::Rental(made.id)));
        }
        if answer.status >= 500 {
            return Ok(Made::Unclear);
        }
        if answer.status == 429 {
            return Ok(Made::TooSoon);
        }
        // To a host, an offer that is taken "is not your own".
        let words = answer.text();
        if words.contains("no_such_ask") || words.contains("not your own") {
            return Ok(Made::Taken);
        }
        Err(self.client.refused(&answer))
    }

    /// Destroys these blocks, which the last look listed, and waits until Vast lists
    /// none of them any more.
    ///
    /// Between two requests that destroy something is a look, and only what the last
    /// one listed as a block here is asked for. The label may have been changed
    /// meanwhile, or the number may be of another machine by now. Only the first
    /// request for a block is made without that, if there would be no time left to
    /// see that all of them are gone: `own` listed it not long ago.
    fn destroy(
        &self,
        memory: &mut Memory,
        own: &Blocks,
        doomed: &BTreeSet<u64>,
        until: Duration,
    ) -> Result<(), AdapterError> {
        let mut left: BTreeMap<u64, Doomed> = BTreeMap::new();
        let stopped = own.stopped();
        left.extend(doomed.iter().map(|id| {
            let has_stopped = stopped.contains(id);
            (
                *id,
                Doomed {
                    has_stopped,
                    ..Doomed::default()
                },
            )
        }));
        let mut failure = None;
        memory.condemn(doomed, self.client.now());
        while !left.is_empty() {
            let time = self.time_to_destroy(own.pages, left.len() as u32);
            let open = left.iter_mut().filter(|(_, it)| it.is_due());
            // One that Vast refuses keeps no other waiting.
            let next = open.min_by_key(|(_, it)| it.asked);
            let Some((instance, next)) = next else {
                self.see_gone(memory, &mut left, until)?;
                if !left.is_empty() && !self.client.wait(self.client.pace().poll, until) {
                    return Err(failure.unwrap_or_else(still_listed));
                }
                continue;
            };
            let call = Call::Destroy {
                instance: *instance,
            };
            let rest = self.client.rest(&call);
            if !rest.is_zero() {
                if !self.client.wait(rest, until) {
                    return Err(failure.unwrap_or_else(still_listed));
                }
                if next.asked > 0 || self.client.now() + time < until {
                    self.see_gone(memory, &mut left, until)?;
                    continue;
                }
            }
            next.asked += 1;
            match self.client.send(&call, until) {
                // 404: it is gone already.
                Ok(answer) if matches!(answer.status, 200 | 404) => {
                    next.accepted = Some(self.client.now());
                }
                Ok(answer) => match self.client.refused(&answer) {
                    error @ AdapterError::Denied(_) => return Err(error),
                    error => failure = Some(error),
                },
                Err(silence @ Silence::NotAsked(_)) => return Err(silence.into()),
                // It is safe to ask for again.
                Err(silence) => failure = Some(silence.into()),
            }
        }
        Ok(())
    }

    /// Looks which of these Vast still lists as blocks here, and forgets the others.
    fn see_gone(
        &self,
        memory: &mut Memory,
        left: &mut BTreeMap<u64, Doomed>,
        until: Duration,
    ) -> Result<(), AdapterError> {
        let own = self.own(until)?;
        let now = self.client.now();
        let late = self.client.pace().poll * 2;
        for (id, it) in left.iter_mut() {
            match own.blocks.contains_key(id) {
                true => it.lists_without = 0,
                false => it.lists_without += 1,
            }
            if it.accepted.is_some_and(|at| now >= at + late) && it.lists_without == 0 {
                it.accepted = None;
            }
        }
        // Where Vast did not say so, one list without it can be wrong.
        let is_gone = |it: &Doomed| it.lists_without > u32::from(it.accepted.is_none());
        let gone = left.iter().filter(|(_, it)| is_gone(it));
        let gone: BTreeSet<u64> = gone.map(|(id, _)| *id).collect();
        // One that has a GPU again may be what covers it.
        let runs = |id: &u64| own.blocks.get(id).is_some_and(|own| !own.has_stopped());
        left.retain(|id, it| {
            let is_back = it.has_stopped && it.accepted.is_none() && runs(id);
            !gone.contains(id) && !is_back
        });
        memory.destroyed(&gone, now);
        Ok(())
    }

    /// Looks until nothing is open about any block, and destroys those that are to
    /// go: all of them, or for `keep` those that are at a renter's cost or do not
    /// run. If something stays open, it says what.
    fn settle_blocks(
        &self,
        memory: &mut Memory,
        keep: &Block,
        is_all: bool,
        until: Duration,
    ) -> Result<View, AdapterError> {
        if memory.gpus.is_empty() {
            // As after a restart: without them, no renter's GPU has a name.
            self.containers(memory)?;
        }
        loop {
            // First, so that nothing is asked between the look and what it decides.
            let about = match keep.held.is_empty() {
                true => None,
                false => Some(self.about(MACHINE_AGE, until)),
            };
            let view = self.view(memory, until)?;
            // A block that paused someone counts twice until Vast shows it.
            let is_new = view.begun < memory.settling(&view.own, self.settle());
            let is_open = about.is_some_and(|about| {
                about.map_or(true, |about| {
                    open(memory, &view, &about, &keep.held).is_some_and(|gpus| gpus > 0 || is_new)
                })
            });
            let found = memory.judge(&view, self.settle(), keep, is_open);
            // Nothing else is destroyed than what this very look shows as a block.
            let doomed = match is_all {
                true => view.own.blocks.keys().copied().collect(),
                false => found.doomed,
            };
            if !doomed.is_empty() {
                let is_waste = !is_all && doomed.iter().any(|id| !memory.is_proved(*id));
                let gone = self.destroy(memory, &view.own, &doomed, until);
                let now = self.client.now();
                memory.suspect(&found.wronged, now);
                if is_waste {
                    let error = match (found.wronged.is_empty(), &gone) {
                        (true, _) => "a block came to nothing, so the next one waits".to_owned(),
                        (false, Ok(())) => "a renter whom a block was to leave alone has stopped \
                                            since it was made, so it was destroyed"
                            .to_owned(),
                        (false, Err(error)) => format!(
                            "a renter whom a block was to leave alone has stopped since it was \
                             made, and it is not destroyed yet: {error}"
                        ),
                    };
                    memory.put_off(failed(error.clone()), None, now);
                    if !found.wronged.is_empty() {
                        return Err(failed(error));
                    }
                }
                gone?;
                continue;
            }
            if let Some(doubt) = found.doubt {
                return Err(failed(doubt));
            }
            if let Some(settles) = found.settles {
                if !self.wait_until(settles, until) {
                    return Err(no_time("to prove a block, which counts for nothing yet"));
                }
                continue;
            }
            if is_all {
                memory.forget_absent(&view.own, self.client.now());
            }
            return match memory.unwritten.clone() {
                Some(error) => Err(error),
                None => Ok(view),
            };
        }
    }

    /// Notes what Vast has left by one look. Says whether another tells more.
    fn count(&self, memory: &mut Memory, view: &View, about: &Machine) -> bool {
        let renters = match view.left(about) {
            Ok(0) => gpus_of(&view.slots(), &memory.gpus).ok(),
            _ => None,
        };
        memory.fills(&view.own, renters.as_ref())
    }

    /// The time that a list of the instances takes, once it may be asked for.
    fn time_to_list(&self, pages: u32) -> Duration {
        let answer = self.client.latency();
        let pause = self.client.pause(&Call::Instances { after: None });
        (pause + answer) * pages.saturating_sub(1) + answer
    }

    /// The time to look once more, to destroy so many blocks and to see that they
    /// are gone.
    fn time_to_destroy(&self, pages: u32, blocks: u32) -> Duration {
        let answer = self.client.latency();
        let destroy = self.client.pause(&Call::Destroy { instance: 0 }) + answer;
        let instances = self.client.pause(&Call::Instances { after: None });
        instances * 2 + self.time_to_list(pages) * 2 + destroy * blocks
    }

    /// The time from the answer to a create until this block and `others` made
    /// with it are proved, or destroyed and seen to be gone.
    fn time_after_create(&self, pages: u32, others: u32) -> Duration {
        let answer = self.client.latency();
        let destroy = self.client.pause(&Call::Destroy { instance: 0 }) + answer;
        let instances = self.client.pause(&Call::Instances { after: None });
        // Its own answer comes first. The renters are read and the blocks are
        // destroyed during the pause between the two lists.
        let between = instances.max(answer * 2 + destroy * others);
        answer + self.settle() + self.time_to_list(pages) * 2 + between
    }

    /// The time that the look at the renters before a create takes.
    fn time_to_look(&self) -> Duration {
        self.client.pause(&Call::Contracts) + self.client.latency()
    }

    /// The time that the other parts of a block take after the first.
    fn time_for_parts(&self, parts: u32) -> Duration {
        let answer = self.client.latency();
        let offers = self.client.pause(&Call::Offers { disk_gb: 0 });
        let creates = self.client.pause(&Call::Create {
            offer: 0,
            body: Value::Null,
        });
        // The calls take turns, so the longest pause of them is what counts.
        let looks = self.client.pause(&Call::Contracts);
        (offers.max(creates).max(looks) + answer * 3) * parts.saturating_sub(1)
    }

    /// Makes blocks for so many GPUs, if Vast still shows the renters that `before`
    /// showed.
    ///
    /// Right before each create it looks at the renters once more, and nothing is
    /// between the two but the write of what that look showed. So whoever starts
    /// or stops while the offers are read is seen. A pause that Vast wants comes
    /// before that look, and if Vast wants a longer one, there is another look
    /// after it.
    fn make(
        &self,
        memory: &mut Memory,
        wanted: &Wanted,
        before: &View,
        until: Duration,
    ) -> Result<Attempt, AdapterError> {
        let mut left = wanted.gpus;
        let mut least = wanted.disk_gb.max(LEAST_DISK_GB);
        let mut made = BTreeSet::new();
        while left > 0 {
            // What is made stays, and the next call goes on from there.
            let or_go_on = |error: AdapterError| match made.is_empty() {
                true => Err(error),
                false => Ok(Attempt::Made),
            };
            let pages = before.own.pages;
            let others = made.len() as u32;
            let last = match wanted.is_urgent {
                true => self.client.pace().request,
                false => self.time_after_create(pages, others),
            };
            let start = until.saturating_sub(last);
            let limit = Limit { start, end: until };
            // A GPU that someone has is blocked with less disk than they need, if
            // there is no more. Then nobody is given another.
            let enough = match wanted.is_urgent {
                true => LEAST_DISK_GB,
                false => least,
            };
            let (offer, parts) = match self.offer(left, enough, limit) {
                Ok(Some(offer)) => offer,
                Ok(None) => {
                    return or_go_on(failed(
                        "Vast has no offer for a GPU of this machine that nobody rents, or none \
                         with the disk that is needed, so it cannot be blocked"
                            .to_owned(),
                    ));
                }
                Err(error) => return or_go_on(error),
            };
            if made.is_empty() && !wanted.goes_on && wanted.paused.is_empty() {
                let time = self.time_to_look()
                    + self.time_for_parts(parts)
                    + self.time_after_create(pages, parts.saturating_sub(1));
                if self.client.now() + time >= until {
                    return Err(failed(format!(
                        "Vast offers this machine in {parts} parts at the least and answers too \
                         slowly to block them all in one go, so none was made"
                    )));
                }
            }
            // Vast can add no disk to a block that is there. So while GPUs are
            // left for more holds, it takes as much for each, and leaves the
            // least for a block on each of the others.
            let gpus = offer.num_gpus.unwrap_or_default();
            let rest = left.saturating_sub(gpus) as u64;
            let space = offer.disk_space.map_or(least, |space| space as u64);
            let disk_gb = least
                .saturating_mul(left as u64)
                .min(space.saturating_sub(rest * LEAST_DISK_GB))
                .max(enough);

            if !self.wait_to_create(start) {
                return or_go_on(no_time("to make a block and to prove or undo it"));
            }
            let is_fresh = match self.look_again(memory, start) {
                Ok(now) if now == before.contracts => true,
                Ok(_) if made.is_empty() => return Ok(Attempt::Changed),
                Ok(_) => return Ok(Attempt::Made),
                // A GPU that someone has is on offer, which is worse than a renter
                // of whom it is not known why they stand still.
                Err(_) if wanted.is_urgent => false,
                Err(error) => return or_go_on(error),
            };
            let asked = memory.asks(
                &before.own,
                is_fresh,
                wanted.is_urgent,
                self.settle(),
                self.client.now(),
            );
            if let Err(error) = asked {
                return or_go_on(error);
            }
            let answer = self.create(offer.id, disk_gb, wanted.paused, limit);
            let now = self.client.now();
            match answer {
                Ok(Made::TooSoon) => {
                    memory.answered(None, now);
                    continue;
                }
                Ok(Made::Rental(id)) => {
                    memory.answered(Some((id, gpus)), now);
                    if made.is_empty() {
                        memory.is_to_show();
                    }
                    made.insert(id);
                }
                Ok(Made::Taken) => {
                    memory.answered(None, now);
                    return Ok(match made.is_empty() {
                        true => Attempt::Taken,
                        false => Attempt::Made,
                    });
                }
                Ok(Made::Unclear) => {
                    memory.unanswered(now);
                    return Ok(Attempt::Made);
                }
                Err(error) => {
                    memory.answered(None, now);
                    return or_go_on(error);
                }
            }
            left = left.saturating_sub(gpus);
            least = LEAST_DISK_GB;
            if !wanted.paused.is_empty() {
                break;
            }
        }
        Ok(Attempt::Made)
    }

    /// Waits out the pause that Vast wants before the next create, if there is time.
    fn wait_to_create(&self, until: Duration) -> bool {
        let call = Call::Create {
            offer: 0,
            body: Value::Null,
        };
        self.wait_until(self.client.now() + self.client.rest(&call), until)
    }

    /// The largest offer of this machine for at most `gpus` GPUs, and how many
    /// it takes at the least to have them all.
    fn offer(
        &self,
        gpus: usize,
        disk_gb: u64,
        limit: Limit,
    ) -> Result<Option<(Offer, u32)>, AdapterError> {
        let offers: Offers = self.client.read(&Call::Offers { disk_gb }, limit)?;
        let fits = |offer: &Offer| {
            offer.machine_id == Some(self.client.machine())
                && offer.rentable != Some(false)
                && (1..=gpus).contains(&offer.num_gpus.unwrap_or_default())
        };
        let mut offers: Vec<Offer> = offers.offers.into_iter().filter(fits).collect();
        let space = offers.iter().filter_map(|offer| offer.disk_space);
        let most = space.reduce(f64::max);
        offers.retain(|offer| offer.disk_space.is_none_or(|space| space >= disk_gb as f64));
        if let (true, Some(most)) = (offers.is_empty(), most) {
            return Err(failed(format!(
                "Vast has {most} GB of disk left here and {disk_gb} GB are needed"
            )));
        }
        offers.sort_by_key(|offer| (std::cmp::Reverse(offer.num_gpus), offer.id));
        let (mut parts, mut rest) = (0, gpus);
        for size in offers.iter().filter_map(|offer| offer.num_gpus) {
            parts += rest / size;
            rest %= size;
        }
        Ok(offers.first().map(|offer| (*offer, parts as u32)))
    }

    /// The interruptible renters who are to make way, and how many GPUs they
    /// have. Idle GPUs come first: only without one does a renter make way.
    fn to_pause(
        memory: &Memory,
        view: &View,
        displace: &BTreeSet<GpuId>,
    ) -> Result<(BTreeSet<u64>, usize), AdapterError> {
        let (mut paused, mut gpus) = (BTreeSet::new(), 0);
        if displace.is_empty() {
            return Ok((paused, gpus));
        }
        let bids = view.contracts.iter().filter(|it| it.is_interruptible());
        for contract in bids.filter(|contract| contract.is_running()) {
            if gpus_of(contract.slots(), &memory.gpus)?.is_subset(displace) {
                paused.insert(contract.id);
                gpus += contract.slots().len();
            }
        }
        Ok((paused, gpus))
    }

    /// Whether a block may be made now beside the renters who are there. One for a
    /// GPU that someone has always may: two on one GPU are worse than one who is
    /// paused.
    fn is_allowed(
        &self,
        memory: &Memory,
        view: &View,
        paused: &BTreeSet<u64>,
    ) -> Result<(), AdapterError> {
        let mut beside = view.contracts.iter();
        let is_beside = beside.any(|contract| {
            contract.is_running() && contract.is_interruptible() && !paused.contains(&contract.id)
        });
        let is_cautious = memory
            .wronged
            .is_some_and(|at| self.client.now() < at + CAUTION);
        if is_beside && is_cautious {
            return Err(failed(
                "a block paused an interruptible renter whom it was to leave alone, so none is \
                 made beside one for ten minutes"
                    .to_owned(),
            ));
        }
        Ok(())
    }

    /// Blocks a GPU that someone has and that is on offer, whatever is open about
    /// the blocks that are there. Then nothing is on offer any more, as far as
    /// Vast's lists say.
    ///
    /// Only what may be late is waited for: a block that was just asked for, or
    /// that one look did not show as it should be. The next one could otherwise
    /// be on a GPU that is blocked, or on a renter's.
    fn cover(
        &self,
        memory: &mut Memory,
        block: &Block,
        until: Duration,
    ) -> Result<(), AdapterError> {
        if block.held.is_empty() {
            return Ok(());
        }
        if memory.gpus.is_empty() {
            self.containers(memory)?;
        }
        let (mut tried, mut has_asked_docker) = (0, false);
        loop {
            let view = self.view(memory, until)?;
            let about = self.about(MACHINE_AGE, until)?;
            self.count(memory, &view, &about);
            let gpus = open(memory, &view, &about, &block.held).unwrap_or(0);
            if gpus == 0 {
                return Ok(());
            }
            let decided = memory.undecided(self.settle());
            if view.begun < decided {
                let next = decided.min(self.client.now() + self.client.pace().poll);
                if !self.wait_until(next, until) {
                    return Err(no_time("to see whether a block is there"));
                }
                continue;
            }
            // After a start, Docker may know which GPUs a block has that one odd
            // list left out.
            if !std::mem::replace(&mut has_asked_docker, true) && memory.lacks_gpus(&view.own) {
                if let Ok(inventory) = self.containers(memory) {
                    memory.see_containers(&view.own, &rented_containers(&inventory));
                    continue;
                }
            }
            if let Some(why) = memory.is_blind() {
                return Err(failed(why));
            }
            let nobody = BTreeSet::new();
            let wanted = Wanted {
                gpus,
                disk_gb: missing_gb(&view, block),
                paused: &nobody,
                goes_on: true,
                is_urgent: true,
            };
            if let Err(error) = self.attempt(memory, &view, &wanted, &mut tried, until) {
                let create = Call::Create {
                    offer: 0,
                    body: Value::Null,
                };
                let rest = self.client.rest(&create);
                let rest = rest.max(self.client.rest(&Call::Offers { disk_gb: 0 }));
                if rest > LONGEST_PAUSE {
                    let taken = memory.taken(&view.own);
                    let rented = gpus_of(&view.slots(), &memory.gpus).unwrap_or_default();
                    let open = &block.held - &(&taken | &rented);
                    let now = self.client.now();
                    return Err(failed(memory.is_kept_waiting(&open, rest, now)));
                }
                // One that stopped may have the disk that is missing. It may run
                // again by now, and one odd look may show another one as stopped.
                let before = view.own.stopped();
                if before.is_empty() {
                    return Err(error);
                }
                let view = self.view(memory, until)?;
                let stopped = &before & &view.own.stopped();
                if stopped.is_empty() {
                    return Err(error);
                }
                self.destroy(memory, &view.own, &stopped, until)?;
            }
        }
    }

    /// Makes blocks, unless that was in vain not long ago. After a success, and
    /// where another try is worth it, the next look decides.
    fn attempt(
        &self,
        memory: &mut Memory,
        view: &View,
        wanted: &Wanted,
        tried: &mut u32,
        until: Duration,
    ) -> Result<(), AdapterError> {
        let state = state_of(view, wanted);
        if let Some(error) = memory.is_put_off(&state, wanted.disk_gb, self.client.now()) {
            return Err(error);
        }
        *tried += 1;
        let made = self.make(memory, wanted, view, until);
        let is_unclear = memory.is_unanswered();
        let error = match made {
            Ok(Attempt::Made) if !is_unclear => return Ok(()),
            Ok(Attempt::Made) => failed("Vast did not say whether it made a block".to_owned()),
            Ok(Attempt::Taken | Attempt::Changed)
                if *tried < OFFERS_TRIED && self.client.wait(self.client.pace().poll, until) =>
            {
                return Ok(());
            }
            Ok(Attempt::Taken) => {
                failed("every offer of this machine that Vast shows is taken already".to_owned())
            }
            Ok(Attempt::Changed) => {
                return Err(failed(
                    "the renters on Vast change while a block is being made".to_owned(),
                ));
            }
            // That there was no time says nothing about the next call.
            Err(error @ AdapterError::Unreachable(_)) => return Err(error),
            Err(error) => error,
        };
        let state = Some((state, wanted.disk_gb));
        memory.put_off(error.clone(), state, self.client.now());
        // The next look may show the block that was made without an answer.
        match is_unclear {
            true => Ok(()),
            false => Err(error),
        }
    }

    /// Makes sure that Vast has no GPU left, or says why it has.
    fn fill(
        &self,
        memory: &mut Memory,
        block: &Block,
        until: Duration,
    ) -> Result<(), AdapterError> {
        self.cover(memory, block, until)?;
        // A build without the option can displace nobody.
        let nobody = BTreeSet::new();
        let displace = match cfg!(feature = "priority") {
            true => &block.displace,
            false => &nobody,
        };
        let mut tried = 0;
        loop {
            let view = self.settle_blocks(memory, block, false, until)?;
            let about = self.about(MACHINE_AGE, until)?;
            if block.gpus.is_empty() || is_off_market(&about, &view) {
                // Vast can rent nothing here, and has no offer to block with.
                return Ok(());
            }
            self.count(memory, &view, &about);
            let idle = view.left(&about).map_err(failed)?;
            let (paused, theirs) = match idle {
                0 => Self::to_pause(memory, &view, displace)?,
                _ => (BTreeSet::new(), 0),
            };
            let missing = missing_gb(&view, block);
            if idle + theirs == 0 {
                if view.own.gpus() > 0 && missing > 0 {
                    return Err(failed(format!(
                        "the block keeps {} GB of disk and {} GB are needed. Vast can add none to \
                         it while it stands",
                        view.own.disk_gb(),
                        block.disk_gb
                    )));
                }
                return Ok(());
            }
            if about.listed == Some(false) {
                return Err(failed(
                    "the machine is not listed on Vast and a renter still has a contract on it, \
                     so it cannot be blocked"
                        .to_owned(),
                ));
            }
            self.is_allowed(memory, &view, &paused)?;
            let wanted = Wanted {
                gpus: idle + theirs,
                disk_gb: missing,
                paused: &paused,
                goes_on: !block.held.is_empty(),
                is_urgent: false,
            };
            let state = state_of(&view, &wanted);
            let now = self.client.now();
            if let Some(error) = memory.is_put_off(&state, wanted.disk_gb, now) {
                return Err(error);
            }
            let ready = memory.ready(self.settle());
            if now < ready {
                if !self.wait_until(ready, until) {
                    return Err(no_time(
                        "to see whether Vast resumes a renter who does not run",
                    ));
                }
                // Only a new look shows who still does not.
                continue;
            }
            self.attempt(memory, &view, &wanted, &mut tried, until)?;
        }
    }
}

/// The disk that `block` is to keep and the blocks do not have.
fn missing_gb(view: &View, block: &Block) -> u64 {
    // A little less is a matter of rounding.
    let missing = block.disk_gb as f64 - view.own.disk_gb();
    if missing > 0.5 {
        missing.ceil() as u64
    } else {
        0
    }
}

/// How many GPUs are surely on offer, or nothing if none that someone has can be
/// among them. A renter or an instance of whom it is not known whether they run
/// counts as one who does.
fn open(memory: &Memory, view: &View, about: &Machine, held: &BTreeSet<GpuId>) -> Option<usize> {
    let slots = view.slots();
    let rented = gpus_of(&slots, &memory.gpus).ok()?;
    if about.listed == Some(false) || held.is_subset(&(&memory.taken(&view.own) | &rented)) {
        return None;
    }
    let taken = slots.len() + view.own.most_gpus() + memory.hidden_gpus();
    Some(about.num_gpus.saturating_sub(taken))
}

/// What Vast has, as far as it decides whether a block can be made.
fn state_of(view: &View, wanted: &Wanted) -> Vec<u64> {
    let running = view.contracts.iter().filter(|it| it.is_here());
    let blocks = view.own.blocks.keys().copied();
    blocks
        .chain(running.map(|contract| contract.id))
        .chain([wanted.gpus as u64, wanted.paused.len() as u64])
        .collect()
}

/// Whether Vast can rent nothing here: the machine is not on offer, and nobody
/// has a contract that could start again.
fn is_off_market(about: &Machine, view: &View) -> bool {
    about.listed == Some(false) && view.contracts.is_empty() && view.own.others.is_empty()
}

/// What Vast's lists and the containers say together.
fn picture(
    memory: &Memory,
    about: &Machine,
    view: &View,
    inventory: &Inventory,
) -> Result<Observation, AdapterError> {
    let View { own, contracts, .. } = view;
    if about.num_gpus != inventory.gpus.len() {
        return Err(failed(format!(
            "Vast counts {} GPUs on this machine and the driver {}, so hostmux cannot tell which \
             is which",
            about.num_gpus,
            inventory.gpus.len()
        )));
    }
    let every = || inventory.gpus.iter().map(|gpu| gpu.id.clone());
    let containers = rented_containers(inventory);
    let mut seen = Observation {
        off_market: is_off_market(about, view),
        unsettled: !memory.is_settled(own),
        ..Observation::default()
    };

    for contract in contracts {
        let container = containers.get(&contract.id);
        // A renter who was paused or has stopped is there until their container
        // has ended.
        if !contract.is_here() && container.is_none() {
            continue;
        }
        let mut gpus = gpus_of(contract.slots(), &inventory.gpus)?;
        if let Some(given) = container {
            if !given.is_empty() && !gpus.is_subset(given) {
                // Either may be right, so nobody else gets what one of them names.
                gpus.extend(given.iter().cloned());
                seen.wrong.get_or_insert_with(|| {
                    failed(format!(
                        "Vast and Docker do not agree on the GPUs of contract {}, so all that \
                         either names count as rented",
                        contract.id
                    ))
                });
            }
            if gpus.is_empty() && contract.num_gpus != Some(0) {
                seen.busy.extend(every());
            }
        }
        let class = match contract.is_interruptible() {
            true => Class::Interruptible,
            false => Class::OnDemand,
        };
        for gpu in gpus {
            // With two on one GPU, the one who may not be displaced counts.
            let known = seen.rentals.entry(gpu).or_insert(class);
            if class == Class::OnDemand {
                *known = class;
            }
        }
    }

    for (number, given) in &containers {
        let is_rented = contracts.iter().any(|contract| contract.id == *number);
        let mut mine = own.blocks.get(number).into_iter();
        let mut other = own.others.get(number).into_iter();
        let is_own = mine.any(Instance::is_running) || other.any(Instance::is_running);
        if !is_rented && !is_own {
            match given.is_empty() {
                true => seen.busy.extend(every()),
                false => seen.busy.extend(given.iter().cloned()),
            }
        }
    }

    seen.blocked = memory.covered(own);
    seen.blocked.retain(|gpu| !seen.rentals.contains_key(gpu));
    Ok(seen)
}

impl Adapter for Vast {
    fn marketplace(&self) -> &Marketplace {
        &self.name
    }

    #[cfg(feature = "usage")]
    fn earnings(&self) -> Option<Arc<dyn crate::usage::earnings::Earnings>> {
        let reader = Arc::clone(self.earnings.as_ref()?);
        Some(reader)
    }

    fn scope(&self) -> Scope {
        Scope::Machine
    }

    fn health(&self) -> Result<(), AdapterError> {
        let until = self.deadline();
        let mut memory = lock(&self.memory);
        let objection = |report: KeyReport| match report.objection() {
            Some(why) if report.has_moved() => Err(AdapterError::Moved(why)),
            Some(why) => Err(AdapterError::Denied(why)),
            None => Ok(()),
        };
        if let Some(report) = memory.key.report() {
            objection(report)?;
        }
        // While Vast is out of reach, nothing is asked that is asked once.
        self.about(Duration::ZERO, until)?;
        objection(memory.key.ask(&self.client, until)?)
    }

    fn observe(&self) -> Result<Observation, AdapterError> {
        let until = self.deadline().saturating_sub(COMMANDS_LIMIT);
        let mut memory = lock(&self.memory);
        let mut view = self.view(&mut memory, until)?;
        let about = self.about(MACHINE_AGE, until)?;
        let inventory = self.containers(&mut memory)?;
        let containers = rented_containers(&inventory);
        memory.see_containers(&view.own, &containers);
        let now = self.client.now();
        let mut known = memory.known.iter();
        let late = known.find(|(id, known)| {
            let block = view.own.blocks.get(id);
            block.is_some_and(Instance::is_running)
                && !known.has_container
                && now >= known.since + CONTAINER_IS_LATE
        });
        let wrong = late.map(|(id, _)| {
            failed(format!(
                "Vast says that block {id} runs on machine {}, and its container never came to \
                 this one. Is that this machine's number?",
                self.client.machine()
            ))
        });
        if self.count(&mut memory, &view, &about) {
            // As after a restart. If there is no time, the next look sees it.
            if let Ok(second) = self.view(&mut memory, until) {
                self.count(&mut memory, &second, &about);
                view = second;
            }
        }
        let mut seen = picture(&memory, &about, &view, &inventory)?;
        seen.wrong = wrong.or(seen.wrong);
        seen.notices = std::mem::take(&mut memory.notices);
        Ok(seen)
    }

    fn block(&self, block: &Block) -> Result<(), AdapterError> {
        let until = self.deadline();
        self.fill(&mut lock(&self.memory), block, until)
    }

    fn unblock(&self, keep: &Block) -> Result<(), AdapterError> {
        let until = self.deadline();
        let mut memory = lock(&self.memory);
        // While one GPU is needed all good blocks stay, since Vast says of none
        // which GPUs it has.
        self.settle_blocks(&mut memory, keep, keep.gpus.is_empty(), until)
            .map(drop)
    }
}
