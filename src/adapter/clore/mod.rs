//! Clore.ai, watched from outside.
//!
//! # What a block is
//!
//! The server is hidden on Clore.ai, which then lets no new rental start and leaves a running one
//! alone. Clore.ai hides a whole server or nothing: [`Scope::Machine`].
//!
//! # What shapes this adapter
//!
//! - **The call that hides sends the whole listing.** So hostmux hides a server only if it
//!   understood its listing, and compares it afterwards. See [`terms`].
//! - **Nothing says who hid a server.** So hostmux writes that down before it asks. A server that
//!   is hidden without such a note was hidden by its host, and stays hidden. See [`note`].
//! - **Whoever rents a part of a server has no GPU's name in the answer,** but only how many. So
//!   it could be every one, and nobody is given any. A container of Clore.ai's says that its own
//!   GPUs are in use, and never that the others are not: it can be one of somebody who has left,
//!   and the container of who came instead can be late.
//! - **Nothing is said of how late an answer can be.** So a server counts as blocked only once it
//!   shows as hidden [`Pace::settle`] after hostmux asked, and its renters are read after that.
//! - **Nobody is ever displaced.** On Clore.ai only a higher bid takes a server from a renter of
//!   the spot market, which costs money.

mod client;
#[cfg(feature = "usage")]
mod earnings;
mod installer;
mod note;
mod terms;
#[cfg(all(test, feature = "usage"))]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::Deserialize;
#[cfg(feature = "usage")]
use serde_json::Value;

pub use client::{CALLS, Pace};
use client::{Call, Client, Trouble};
#[cfg(feature = "usage")]
pub use earnings::{FEE, Meter};
pub use installer::{INSTALLER, PUBLISHER, fetch_installer};
use note::{Found, Note, Shelf, State};
pub use terms::{Cost, Currency, LENGTHS, Price, Terms};

pub use super::key::{Key, Others};
use super::{Adapter, AdapterError, Block, KeyFile, Observation, Options, Scope, Somewhere};
use crate::clock::{Clock, SystemClock};
use crate::machine::{Inventory, Machine, MachineError, RealMachine, SystemExec};
use crate::names::{Class, GpuId, MachineId, Marketplace};

/// The marketplace's name in the settings.
pub const NAME: &str = "clore";

/// The file in the coordinator's directory that says that hostmux hid the server, and what its
/// listing was.
pub const NOTE: &str = "clore-block.json";

/// How an error begins that says that the key's account does not have the server.
pub const NO_SUCH_SERVER: &str = "this key's account has no server";

/// How the container of a renter's order is named. Clore.ai does not document it. One of which
/// Docker does not say which GPUs it has keeps them all.
const ORDER: &str = "clore-order-";
/// How any container of Clore.ai's is taken to be named.
const THEIRS: &str = "clore";

/// How long a request to hide the server that did not show its effect is still looked out for.
const LATEST: Duration = Duration::from_secs(120);

/// A command that reads the machine may take this long, and all of them.
const COMMAND_LIMIT: Duration = Duration::from_secs(4);
const COMMANDS_LIMIT: Duration = Duration::from_secs(12);

/// Where Clore.ai's API is.
#[must_use]
pub const fn address() -> &'static str {
    client::ADDRESS
}

/// What an adapter for Clore.ai is made of.
pub struct Parts {
    /// The API's address. Anything but Clore.ai's own is for tests.
    pub address: String,
    /// Clore.ai's number for this server.
    pub server: u64,
    /// The coordinator's key.
    pub key: Key,
    /// This machine, to see its containers.
    pub machine: Arc<dyn Machine>,
    /// The time.
    pub clock: Arc<dyn Clock>,
    /// How long things may take.
    pub pace: Pace,
    /// The file for the note. Without one nothing can be hidden.
    pub note: Option<PathBuf>,
}

/// The adapter.
pub struct Clore {
    name: Marketplace,
    server: u64,
    client: Client,
    machine: Arc<dyn Machine>,
    shelf: Shelf,
    memory: Mutex<Memory>,
    /// Counts what the renters pay, if the host turned that on.
    #[cfg(feature = "usage")]
    meter: Option<Arc<Meter>>,
}

/// What this process knows beside the note. Nothing here is needed to find a block again.
#[derive(Default)]
struct Memory {
    /// The server's name there, once it was found.
    name: Option<String>,
    /// The servers that were asked about on the way, with their numbers.
    others: BTreeMap<String, u64>,
    /// When hostmux last asked to hide the server or to show it.
    asked: Option<Duration>,
    /// Since when every answer has shown the server as hidden, after the last such request.
    hidden: Option<Duration>,
    /// An answer showed the server on offer, and it was not proved to be hidden since. A note that
    /// says otherwise could not be written anew.
    was_on_offer: bool,
    /// A request to hide the server that nobody knows the end of, and how long it may still come.
    late: Option<(Note, Duration)>,
    /// Hiding the server changed its listing.
    altered: Option<String>,
    /// The host was told that the server is hidden, and not by hostmux.
    told_hidden: bool,
    notices: Vec<String>,
}

/// Who rents.
#[derive(Clone, Debug, Deserialize)]
struct Tenant {
    #[cfg(feature = "usage")]
    currency: Option<Value>,
    /// For a day.
    #[cfg(feature = "usage")]
    price: Option<Value>,
    gpu_count: Option<usize>,
}

#[derive(Clone, Debug, Deserialize)]
struct Specs {
    gpu: Option<String>,
}

/// The server, as Clore.ai describes it.
#[derive(Clone, Debug, Deserialize)]
struct Server {
    id: u64,
    visibility: Option<String>,
    online: Option<bool>,
    rental_status: Option<u64>,
    rental_state: Option<String>,
    rented_gpus: Option<usize>,
    total_gpus: Option<usize>,
    specs: Option<Specs>,
    #[serde(default)]
    tenants: Option<Vec<Tenant>>,
    #[serde(flatten)]
    shown: terms::Shown,
}

impl Server {
    fn is_hidden(&self) -> Result<bool, AdapterError> {
        match self.visibility.as_deref() {
            Some("hidden") => Ok(true),
            Some("public") => Ok(false),
            _ => Err(failed(
                "Clore.ai does not say in a way that hostmux knows whether the server can be \
                 rented",
            )),
        }
    }

    fn tenants(&self) -> &[Tenant] {
        self.tenants.as_deref().unwrap_or_default()
    }

    /// Whether anybody rents any of it. One sign is enough.
    fn is_rented(&self) -> bool {
        self.rental_status != Some(0)
            || !self.tenants().is_empty()
            || self.rented_gpus.is_some_and(|gpus| gpus > 0)
            || self.rental_state.as_deref().is_some_and(|it| it != "none")
    }

    fn look(&self) -> Result<Look, AdapterError> {
        Ok(Look {
            is_hidden: self.is_hidden()?,
            is_online: self.online,
            rented: self.rented(),
            is_clear: !self.is_rented()
                || self.rented() == self.rented_at_least(self.gpus().unwrap_or(1)),
            is_on_spot: self.is_on_spot(),
            gpus: self.gpus(),
            terms: self.shown.terms(),
        })
    }

    /// How many GPUs have a renter: every one, unless Clore.ai says clearly that it is fewer.
    fn rented(&self) -> usize {
        let all = self.gpus().unwrap_or(1);
        match self.is_rented() {
            true => self.parts(all).map_or(all, |parts| parts.iter().sum()),
            false => 0,
        }
    }

    /// How many GPUs surely have a renter, if any has: the least that Clore.ai says anywhere. Its
    /// numbers need not change in the same moment.
    fn rented_at_least(&self, all: usize) -> usize {
        let each = self.tenants().iter().map(|it| it.gpu_count);
        let sum = each.sum::<Option<usize>>();
        let numbers = [self.rented_gpus, sum.filter(|_| self.tenants.is_some())];
        let least = numbers.into_iter().flatten().min();
        let all = all.max(1);
        let (otherwise, most) = match self.rental_state.as_deref() {
            Some("full") => (all, all),
            Some(_) => (1, (all - 1).max(1)),
            // A renter of the spot market gets the whole server.
            None if self.is_on_spot() => (all, all),
            None => (1, all),
        };
        least.unwrap_or(otherwise).clamp(1, most)
    }

    fn is_on_spot(&self) -> bool {
        self.rental_status == Some(1)
    }

    /// How many GPUs it has there: all that say so agree.
    fn gpus(&self) -> Option<usize> {
        let text = self.specs.as_ref()?.gpu.as_deref()?;
        let count = text.split_once('x')?.0.trim().parse().ok()?;
        let agrees = self.total_gpus.is_none_or(|total| total == count);
        agrees.then_some(count)
    }

    /// How many GPUs each renter has, if only a part of the server is rented and all agree on it.
    fn parts(&self, all: usize) -> Option<Vec<usize>> {
        let parts: Option<Vec<usize>> = self.tenants().iter().map(|it| it.gpu_count).collect();
        let parts = parts.filter(|parts| !parts.is_empty() && !parts.contains(&0))?;
        let sum: usize = parts.iter().sum();
        let agrees = self.rental_state.as_deref() == Some("partial")
            && self.rented_gpus == Some(sum)
            && sum < all
            && !self.is_on_spot();
        agrees.then_some(parts)
    }
}

fn failed(why: impl Into<String>) -> AdapterError {
    AdapterError::Failed(why.into())
}

fn no_time(what: &str) -> AdapterError {
    AdapterError::Unreachable(format!("there was not enough time {what}"))
}

/// The renters and what is left of them, by Clore.ai's answer and the containers.
fn who(server: &Server, inventory: &Inventory) -> Observation {
    let every = || inventory.gpus.iter().map(|gpu| gpu.id.clone());
    let mut seen = Observation::default();
    if server.is_rented() {
        let class = match server.is_on_spot() {
            true => Class::Interruptible,
            false => Class::OnDemand,
        };
        let all = inventory.gpus.len();
        let count = server.rented_at_least(all);
        let gpus: BTreeSet<GpuId> = if count >= all {
            every().collect()
        } else {
            let among = every().collect();
            seen.somewhere = Some(Somewhere {
                among,
                count,
                class,
            });
            let theirs = inventory.containers.iter();
            let theirs = theirs.filter(|it| it.name.starts_with(THEIRS));
            theirs.flat_map(|it| &it.gpus).cloned().collect()
        };
        seen.rentals = gpus.into_iter().map(|gpu| (gpu, class)).collect();
    }
    for container in &inventory.containers {
        if !container.name.starts_with(THEIRS) {
            continue;
        }
        match container.gpus.is_empty() {
            // Docker may not say which GPUs it has.
            true if container.name.starts_with(ORDER) => seen.busy.extend(every()),
            _ => seen.busy.extend(container.gpus.iter().cloned()),
        }
    }
    seen.busy.retain(|gpu| !seen.rentals.contains_key(gpu));
    seen
}

impl Clore {
    /// An adapter for this machine, as the settings describe it.
    ///
    /// # Errors
    ///
    /// Says what is missing or wrong. Clore.ai is not asked.
    pub fn from_options(options: &Options) -> Result<Self, String> {
        Self::with_key(options, Key::read)
    }

    /// Whether [`Self::from_options`] would give one, with what `read` says is in the key's
    /// file: `None` if the key is about to be written there.
    ///
    /// # Errors
    ///
    /// Says what is missing or wrong. Clore.ai is not asked.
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
        let server =
            options.machine.as_ref().and_then(MachineId::number).ok_or(
                "the settings do not give Clore.ai's number for this server, as \"machine\"",
            )?;
        let file = options
            .key_file
            .as_ref()
            .ok_or("the settings do not name the file with the key, as \"key_file\"")?;
        let directory = options.state_directory.as_ref();
        let clore = Self::new(Parts {
            address: client::ADDRESS.to_owned(),
            server,
            key: read(file)?,
            machine: Arc::new(RealMachine::new(SystemExec::new(COMMAND_LIMIT))),
            clock: Arc::new(SystemClock::default()),
            pace: Pace::default(),
            note: directory.map(|it| it.join(NOTE)),
        })?;
        #[cfg(feature = "usage")]
        let clore = match options.earnings {
            true => clore.with_meter(Meter::new(server, directory.cloned())),
            false => clore,
        };
        Ok(clore)
    }

    /// An adapter from its parts.
    ///
    /// # Errors
    ///
    /// Fails if the system has no certificates to know Clore.ai by.
    pub fn new(parts: Parts) -> Result<Self, String> {
        Ok(Self {
            name: Marketplace::try_from(NAME).expect("a valid name"),
            server: parts.server,
            client: Client::new(&parts.address, parts.key, parts.clock, parts.pace)?,
            machine: parts.machine,
            shelf: Shelf { file: parts.note },
            memory: Mutex::default(),
            #[cfg(feature = "usage")]
            meter: None,
        })
    }

    /// The same adapter, which also counts what its renters pay.
    #[cfg(feature = "usage")]
    #[must_use]
    pub fn with_meter(self, meter: Meter) -> Self {
        Self {
            meter: Some(Arc::new(meter)),
            ..self
        }
    }

    /// The server as setup shows it. It changes nothing.
    ///
    /// # Errors
    ///
    /// Clore.ai cannot be reached, does not know the key or has no such server.
    pub fn look(&self) -> Result<Look, AdapterError> {
        self.server(&mut self.memory(), self.deadline())?.look()
    }

    /// Gives the server this listing and shows it, and looks until Clore.ai has both. Setup alone
    /// does this, after the host's yes. `before` is given what Clore.ai shows right before the
    /// request, and can stop it.
    ///
    /// # Errors
    ///
    /// The flag says whether the listing may have changed.
    pub fn list(
        &self,
        terms: &Terms,
        before: &dyn Fn(&Look) -> Result<(), String>,
    ) -> Result<(), (bool, AdapterError)> {
        let until = self.deadline();
        let mut memory = self.memory();
        let unchanged = |error| (false, error);
        loop {
            // It also finds the server's name.
            let server = self.server(&mut memory, until).map_err(unchanged)?;
            let now = server.look().map_err(unchanged)?;
            if !self.client.wait_for_turn(until) {
                return Err((false, no_time("to send the listing")));
            }
            before(&now).map_err(|why| (false, failed(why)))?;
            match self.set(&mut memory, terms, true, until) {
                Ok(()) | Err(Trouble::Unclear(_)) => break,
                // Whatever let it go may be over by now.
                Err(Trouble::TooSoon) => {}
                Err(trouble) => return Err((false, trouble.into())),
            }
        }
        loop {
            let server = self.server(&mut memory, until).map_err(|it| (true, it))?;
            let is_there = !server.is_hidden().map_err(|it| (true, it))?;
            if is_there && server.shown.terms().is_ok_and(|now| now.is_same(terms)) {
                return Ok(());
            }
            let poll = self.client.now() + self.client.pace().poll;
            if !self.client.wait_until(poll, until) {
                let why = "Clore.ai does not show the listing that it was given";
                return Err((true, failed(why)));
            }
        }
    }

    fn memory(&self) -> MutexGuard<'_, Memory> {
        // What a call that panicked left there is at the worst missing.
        self.memory.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn deadline(&self) -> Duration {
        self.client.now() + self.client.pace().call
    }

    fn note(&self) -> Result<Found, AdapterError> {
        self.shelf.read(self.server).map_err(failed)
    }

    /// What is written down, for a server that shows so. A request of hostmux's own that came late
    /// is written down again, or the server would count as one that its host hid. What cannot be
    /// written stays in the memory, and the next look tries again.
    fn note_for(&self, memory: &mut Memory, is_hidden: bool) -> Result<Found, AdapterError> {
        let mut found = self.note()?;
        if let Found::Note(note) = &mut found {
            if note.state == State::Hidden && memory.was_on_offer {
                // Written down, because the next process does not know that it was on offer.
                note.state = State::Reopened;
                self.shelf.write(note).map_err(failed)?;
            }
        }
        let now = self.client.now();
        let is_late = found == Found::Nothing && memory.late.as_ref().is_some_and(|it| now < it.1);
        if let (true, true, Some((note, _))) = (is_late, is_hidden, &memory.late) {
            self.shelf.write(note).map_err(failed)?;
            found = Found::Note(note.clone());
        }
        if !is_late || is_hidden {
            memory.late = None;
        }
        Ok(found)
    }

    /// What Clore.ai says of this server now.
    fn server(&self, memory: &mut Memory, until: Duration) -> Result<Server, AdapterError> {
        let server = self.config(memory, until)?;
        memory.hidden = match server.is_hidden() {
            Ok(true) => memory.hidden.or(Some(self.client.now())),
            _ => None,
        };
        memory.was_on_offer |= memory.hidden.is_none();
        Ok(server)
    }

    /// Whether the server has shown as hidden for so long that whoever came before that shows too.
    fn is_settled(&self, memory: &Memory) -> bool {
        let since = memory.hidden;
        since.is_some_and(|since| self.client.now() >= since + self.client.pace().settle)
    }

    fn config(&self, memory: &mut Memory, until: Duration) -> Result<Server, AdapterError> {
        #[derive(Deserialize)]
        struct Answer {
            config: Server,
        }
        if let Some(name) = memory.name.clone() {
            let answer: Result<Answer, _> = self.client.read(&Call::Config { name }, until);
            match answer {
                Ok(answer) if answer.config.id == self.server => return Ok(answer.config),
                // The host may have renamed it since.
                Ok(_) | Err(AdapterError::Failed(_)) => {
                    memory.name = None;
                    memory.others.clear();
                }
                Err(error) => return Err(error),
            }
        }
        let name = self.find(memory, until)?;
        let call = Call::Config { name: name.clone() };
        let answer: Answer = self.client.read(&call, until)?;
        if answer.config.id != self.server {
            return Err(failed("two of your servers on Clore.ai have one name"));
        }
        memory.name = Some(name);
        Ok(answer.config)
    }

    /// The name of this server there: the API takes names alone. Each server takes a request. What
    /// was learned stays for the next call, if there is not the time for all.
    fn find(&self, memory: &mut Memory, until: Duration) -> Result<String, AdapterError> {
        // There is more in both, tokens too. It is not read out of them.
        #[derive(Deserialize)]
        struct Named {
            name: String,
        }
        #[derive(Deserialize)]
        struct Servers {
            servers: Vec<Named>,
        }
        #[derive(Deserialize)]
        struct Numbered {
            id: Option<u64>,
        }
        #[derive(Deserialize)]
        struct Answer {
            config: Option<Numbered>,
        }
        let all: Servers = self.client.read(&Call::Servers, until)?;
        for Named { name } in all.servers {
            let id = match memory.others.get(&name) {
                Some(id) => *id,
                None => {
                    let call = Call::Config { name: name.clone() };
                    let answer: Answer = match self.client.read(&call, until) {
                        Ok(answer) => answer,
                        // Another one, which was never set up.
                        Err(AdapterError::Failed(_)) => continue,
                        Err(error) => return Err(error),
                    };
                    let id = answer.config.and_then(|it| it.id).unwrap_or_default();
                    memory.others.insert(name.clone(), id);
                    id
                }
            };
            if id == self.server {
                return Ok(name);
            }
        }
        // One of them may have been renamed meanwhile.
        memory.others.clear();
        Err(failed(format!("{NO_SUCH_SERVER} {}", self.server)))
    }

    fn set(
        &self,
        memory: &mut Memory,
        terms: &Terms,
        is_available: bool,
        until: Duration,
    ) -> Result<(), Trouble> {
        let Some(name) = &memory.name else {
            return Err(Trouble::NotAsked("the server's name is not known".into()));
        };
        let body = terms.body(name, is_available);
        let sent = self.client.set(body, until);
        if matches!(sent, Ok(()) | Err(Trouble::Unclear(_))) {
            memory.asked = Some(self.client.now());
            memory.hidden = None;
            memory.late = None;
        }
        sent
    }

    /// Hides the server, and looks until that is proved. `is_first` says that nothing was written
    /// down before.
    fn hide(
        &self,
        memory: &mut Memory,
        mut server: Server,
        (is_held, is_first): (bool, bool),
        until: Duration,
    ) -> Result<(), AdapterError> {
        // For somebody who has a GPU, a listing that came out wrong is the lesser harm.
        if let Some(why) = memory.altered.clone().filter(|_| !is_held) {
            return Err(failed(why));
        }
        loop {
            let terms = server.shown.terms().map_err(cannot_send)?;
            let mut note = Note::new(self.server, terms);
            self.shelf.write(&note).map_err(failed)?;
            let trouble = match self.set(memory, &note.terms, false, until) {
                Ok(()) | Err(Trouble::Unclear(_)) => return self.prove(memory, &mut note, until),
                Err(trouble) => trouble,
            };
            // An earlier request may still come, and then the note has to be there.
            if is_first {
                self.shelf.clear().map_err(failed)?;
            }
            if !matches!(trouble, Trouble::TooSoon) {
                return Err(trouble.into());
            }
            // The host may have changed the listing meanwhile.
            server = self.server(memory, until)?;
            if server.is_hidden()? {
                return Err(failed(
                    "the server was hidden while hostmux was about to hide it. It is looked at anew",
                ));
            }
        }
    }

    /// Looks until the server surely is hidden, and whether its listing is as it was.
    fn prove(
        &self,
        memory: &mut Memory,
        note: &mut Note,
        until: Duration,
    ) -> Result<(), AdapterError> {
        loop {
            let server = self.server(memory, until)?;
            let is_hidden = server.is_hidden()?;
            if is_hidden && self.is_settled(memory) {
                if note.state != State::Reopened {
                    let now = server.shown.terms();
                    note.is_altered = !now.is_ok_and(|now| now.is_same(&note.terms));
                }
                note.state = State::Hidden;
                if note.is_altered {
                    memory.altered = Some(altered(&note.terms));
                }
                self.shelf.write(note).map_err(failed)?;
                memory.was_on_offer = false;
                return Ok(());
            }
            // After a restart this is the first time that it was seen so.
            if let (true, Some(since)) = (is_hidden, memory.hidden) {
                if !self
                    .client
                    .wait_until(since + self.client.pace().settle, until)
                {
                    return Err(no_time("to see that the server stays hidden"));
                }
                continue;
            }
            let poll = self.client.now() + self.client.pace().poll;
            if !self.client.wait_until(poll, until) {
                return Err(failed(
                    "Clore.ai still shows the server as one that can be rented, after hostmux hid \
                     it",
                ));
            }
        }
    }

    /// Shows the server again, with the listing that it had. What the host changed while it was
    /// hidden stays changed.
    fn show(
        &self,
        memory: &mut Memory,
        server: &Server,
        note: &mut Note,
        until: Duration,
    ) -> Result<(), AdapterError> {
        let now = server.shown.terms();
        if note.state == State::Hiding {
            // Nobody looked yet whether that changed the listing.
            note.is_altered = !now.as_ref().is_ok_and(|now| now.is_same(&note.terms));
        }
        if !note.is_altered {
            note.terms = now.map_err(|why| {
                failed(format!(
                    "hostmux cannot make the server available again, because Clore.ai takes its \
                     whole listing with that and hostmux does not understand the one that is there \
                     now: {why}. Make the server available on Clore.ai's page"
                ))
            })?;
        }
        note.state = State::Showing;
        self.shelf.write(note).map_err(failed)?;
        match self.set(memory, &note.terms, true, until) {
            Ok(()) | Err(Trouble::Unclear(_)) => {}
            // The next look has it asked for again, with the listing as it is then.
            Err(trouble) => return Err(trouble.into()),
        }
        loop {
            let server = self.server(memory, until)?;
            if !server.is_hidden()? {
                return self.is_shown(memory, &server, note);
            }
            let poll = self.client.now() + self.client.pace().poll;
            if !self.client.wait_until(poll, until) {
                return Err(failed(
                    "Clore.ai still shows the server as hidden, after hostmux showed it again",
                ));
            }
        }
    }

    /// The server shows, so the note goes. A listing that is another one now is the host's to
    /// look at: whether they changed it or Clore.ai did, hostmux cannot tell, and sends nothing.
    fn is_shown(
        &self,
        memory: &mut Memory,
        server: &Server,
        note: &Note,
    ) -> Result<(), AdapterError> {
        self.shelf.clear().map_err(failed)?;
        let now = server.shown.terms();
        if !now.as_ref().is_ok_and(|now| now.is_same(&note.terms)) {
            let now = now.map_or_else(|why| why, |now| now.to_string());
            memory.notices.push(format!(
                "Your listing on Clore.ai is not as it was before hostmux hid the server. It was: \
                 {}. It is: {now}. Look at it on Clore.ai",
                note.terms
            ));
        }
        Ok(())
    }

    /// Settles what the note leaves open, if the server shows although it says otherwise. Says
    /// whether it is settled.
    fn is_open(
        &self,
        memory: &mut Memory,
        server: &Server,
        note: &Note,
        until: Duration,
    ) -> Result<bool, AdapterError> {
        // What was asked for last may still come.
        let asked = *memory.asked.get_or_insert(self.client.now());
        let settled = asked + self.client.pace().settle;
        if note.state == State::Hiding && self.client.now() < settled {
            if !self.client.wait_until(settled, until) {
                return Err(no_time("to see whether the server is hidden"));
            }
            return Ok(false);
        }
        if note.state == State::Hiding {
            memory.late = Some((note.clone(), asked + LATEST));
        }
        self.is_shown(memory, server, note)?;
        Ok(true)
    }
}

fn cannot_send(why: String) -> AdapterError {
    failed(says_cannot_send(&why))
}

/// Why a server with this listing cannot be hidden, and what the host can do.
#[must_use]
pub fn says_cannot_send(why: &str) -> String {
    format!(
        "hostmux cannot hide this server, because Clore.ai takes its whole listing with that and \
         hostmux cannot send this one again: {why}. Save the listing on Clore.ai's page with a \
         price for each currency that you take"
    )
}

fn altered(terms: &Terms) -> String {
    format!(
        "Clore.ai showed another listing after hostmux hid the server. It was: {terms}. hostmux \
         gives that back with the server and hides it for no new hold until the coordinator starts \
         again. Look at your listing on Clore.ai"
    )
}

/// What setup is told of a server.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    /// Nobody can rent it, whoever saw to that.
    pub is_hidden: bool,
    /// Clore.ai hears from its software here, if it says so.
    pub is_online: Option<bool>,
    /// How many GPUs have a renter. All of them, if that is not clear.
    pub rented: usize,
    /// Whether that is clear.
    pub is_clear: bool,
    /// The renter is one of the spot market, whom a higher bid takes the server from.
    pub is_on_spot: bool,
    /// How many GPUs Clore.ai counts, if that is clear.
    pub gpus: Option<usize>,
    /// Its listing, or what of it is not understood.
    pub terms: Result<Terms, String>,
}

impl Adapter for Clore {
    fn marketplace(&self) -> &Marketplace {
        &self.name
    }

    fn scope(&self) -> Scope {
        Scope::Machine
    }

    #[cfg(feature = "usage")]
    fn earnings(&self) -> Option<Arc<dyn crate::usage::earnings::Earnings>> {
        let meter = Arc::clone(self.meter.as_ref()?);
        Some(meter)
    }

    /// On Clore.ai only a higher bid does that, and hostmux bids nothing.
    fn can_displace(&self) -> bool {
        false
    }

    /// Clore.ai's keys may do everything, so there is nothing to ask of one but whether it is
    /// known.
    fn health(&self) -> Result<(), AdapterError> {
        let until = self.deadline();
        let mut memory = self.memory();
        let server = self.server(&mut memory, until)?;
        // Nobody else may have seen it on offer.
        if let Ok(is_hidden) = server.is_hidden() {
            self.note_for(&mut memory, is_hidden)?;
        }
        Ok(())
    }

    fn observe(&self) -> Result<Observation, AdapterError> {
        let until = self.deadline().saturating_sub(COMMANDS_LIMIT);
        let mut memory = self.memory();
        let mut server = self.server(&mut memory, until)?;
        if server.is_hidden()? {
            // Whoever came before it was hidden is in an answer that was asked for after that.
            server = self.server(&mut memory, until)?;
        }
        let is_hidden = server.is_hidden()?;
        let found = self.note_for(&mut memory, is_hidden)?;
        let inventory = self.machine.containers().map_err(|MachineError(why)| {
            failed(format!("this machine's containers cannot be read: {why}"))
        })?;
        if server.gpus() != Some(inventory.gpus.len()) {
            let gpus = server.gpus();
            return Err(failed(format!(
                "Clore.ai counts {} GPUs on this server and the driver {}. Is that this machine's \
                 number?",
                gpus.map_or_else(|| "an unknown number of".to_owned(), |it| it.to_string()),
                inventory.gpus.len()
            )));
        }
        #[cfg(feature = "usage")]
        if let Some(meter) = &self.meter {
            meter.see(&server, self.client.today());
        }
        let mut seen = who(&server, &inventory);
        match (&found, is_hidden) {
            (Found::Note(note), true) if note.state == State::Hidden => {
                let every = inventory.gpus.iter().map(|gpu| gpu.id.clone());
                let is_free = |gpu: &GpuId| !seen.rentals.contains_key(gpu);
                seen.blocked = every.filter(is_free).collect();
            }
            (Found::Note(_), _) => seen.unsettled = true,
            (Found::Nothing | Found::Damaged, false) => {}
            (Found::Nothing, true) => {
                // Who came right before the host hid it may not show yet.
                seen.off_market =
                    !server.is_rented() && seen.busy.is_empty() && self.is_settled(&memory);
                if !std::mem::replace(&mut memory.told_hidden, true) {
                    memory.notices.push(
                        "The server is hidden on Clore.ai, and not by hostmux, so hostmux leaves it \
                         hidden. To rent it out there, make it available on Clore.ai's page"
                            .to_owned(),
                    );
                }
            }
            (Found::Damaged, true) => {
                seen.wrong = Some(failed(
                    "the server is hidden, and the file in which hostmux writes down whether it did \
                     that cannot be understood. Look at the server on Clore.ai's page, and make it \
                     available there if nobody has the machine",
                ));
            }
        }
        if !is_hidden {
            memory.told_hidden = false;
            if let Err(why) = server.shown.terms() {
                seen.wrong = Some(cannot_send(why));
            }
        }
        if let (Found::Note(note), None) = (&found, &seen.wrong) {
            let why = note.is_altered.then(|| altered(&note.terms));
            seen.wrong = why.map(failed);
        }
        let known = || memory.altered.clone().map(failed);
        seen.wrong = seen.wrong.take().or_else(known);
        seen.notices = std::mem::take(&mut memory.notices);
        Ok(seen)
    }

    fn block(&self, block: &Block) -> Result<(), AdapterError> {
        let until = self.deadline();
        let mut memory = self.memory();
        let mut server = self.server(&mut memory, until)?;
        if block.gpus.is_empty() {
            return Ok(());
        }
        let is_held = !block.held.is_empty();
        let is_hidden = server.is_hidden()?;
        let found = self.note_for(&mut memory, is_hidden)?;
        if let (Found::Nothing, Some(since)) = (&found, memory.hidden) {
            if !self.is_settled(&memory) {
                let settled = since + self.client.pace().settle;
                if !self.client.wait_until(settled, until) {
                    return Err(no_time("to see that the server stays hidden"));
                }
                server = self.server(&mut memory, until)?;
            }
        }
        match (found, server.is_hidden()?) {
            (Found::Nothing, true) if server.is_rented() => Err(failed(
                "the server is hidden on Clore.ai, and not by hostmux, and a renter still has some \
                 of it, so hostmux cannot tell whether it stays so",
            )),
            // It can rent nothing.
            (Found::Nothing, true) => Ok(()),
            (Found::Damaged, true) => Err(failed("whether hostmux hid the server is not known")),
            (Found::Note(mut note), true) => match note.state {
                State::Hidden => Ok(()),
                State::Hiding | State::Reopened => self.prove(&mut memory, &mut note, until),
                // That it shows again may still come, so it is hidden once more after that.
                State::Showing => self.hide_again(&mut memory, note, until),
            },
            (found, false) => {
                let is_first = found == Found::Nothing;
                self.hide(&mut memory, server, (is_held, is_first), until)
            }
        }
    }

    fn unblock(&self, keep: &Block) -> Result<(), AdapterError> {
        let until = self.deadline();
        let mut memory = self.memory();
        loop {
            let server = self.server(&mut memory, until)?;
            let is_hidden = server.is_hidden()?;
            let mut note = match self.note_for(&mut memory, is_hidden)? {
                Found::Note(note) => note,
                // It shows, so there is nothing that it could say.
                Found::Damaged if !is_hidden => return self.shelf.clear().map_err(failed),
                Found::Damaged => {
                    return Err(failed("whether hostmux hid the server is not known"));
                }
                Found::Nothing => return Ok(()),
            };
            if is_hidden {
                return match (keep.gpus.is_empty(), note.state) {
                    (true, _) => self.show(&mut memory, &server, &mut note, until),
                    (false, State::Hidden) => Ok(()),
                    (false, State::Hiding | State::Reopened) => {
                        self.prove(&mut memory, &mut note, until)
                    }
                    (false, State::Showing) => self.hide_again(&mut memory, note, until),
                };
            }
            if self.is_open(&mut memory, &server, &note, until)? {
                return Ok(());
            }
        }
    }
}

impl Clore {
    /// Hides a server that shows as hidden and that hostmux had begun to show. The listing of the
    /// note is the right one.
    fn hide_again(
        &self,
        memory: &mut Memory,
        mut note: Note,
        until: Duration,
    ) -> Result<(), AdapterError> {
        note.state = State::Hiding;
        self.shelf.write(&note).map_err(failed)?;
        match self.set(memory, &note.terms, false, until) {
            Ok(()) | Err(Trouble::Unclear(_)) => {}
            Err(trouble) => return Err(trouble.into()),
        }
        self.prove(memory, &mut note, until)
    }
}
