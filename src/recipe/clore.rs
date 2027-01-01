//! Clore.ai's recipe: the coordinator's key, the listing, and whether a renter can rent the
//! machine.
//!
//! What it takes for granted about Clore.ai is in `docs/marketplaces/clore.md`, each with whether
//! Clore.ai says it.

mod install;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::{Value, json};

#[cfg(feature = "usage")]
use super::ReadsEarnings;
use super::watched::{
    self, NoMachine, Trouble, blocked, key_there, read_key, setting_now, step, still_there,
    with_way_on,
};
use super::{
    Advanced, Amount, Answer, At, Choice, Choices, Existing, Install, Kept, ListingChoice, Offers,
    Options, ReadsKey, Recipe, SETUP_AGAIN, Setting, Standing, Wait,
};
use crate::adapter::AdapterError;
use crate::adapter::clore::{
    Clore, Cost, Currency, Key, LENGTHS, Look as Seen, NAME, NO_SUCH_SERVER, NOTE, Others,
    PUBLISHER, Pace, Parts, Price, Terms, says_cannot_send,
};
use crate::clock::{Clock, SystemClock};
use crate::engine::change::{Change, NAME as USER};
use crate::engine::host::{Found, Look};
use crate::engine::listing::{NotMade, Offer, Term};
use crate::engine::record::{Record, State};
use crate::engine::{Phase, Probe, Step};
use crate::secret::Secret;
use crate::service;

/// The directory of Clore.ai's software.
const SOFTWARE: &str = "/opt/clore-hosting";
/// Where the coordinator's key is kept.
pub const KEY_FILE: &str = "/etc/hostmux/clore.key";
/// The name of that key in the answers file.
const COORDINATOR: &str = "coordinator";
/// The name people know.
const TITLE: &str = "Clore.ai";
/// Where a host sees their servers, for a message.
const SERVERS: &str = "Clore.ai, under My Servers (https://clore.ai/my-servers)";
/// Said if the coordinator's settings do not say whom to ask, and about what.
const NOT_IN_SETTINGS: &str = "the coordinator's settings do not give Clore.ai's number for this \
                               server and the file with the key";

/// The longest rental, by Clore.ai's name, and what the host gives for it.
const HOURS: &str = "mrl";
const LONGEST_RENTAL: &str = "longest_rental";
/// Whether anybody can rent the server.
const AVAILABLE: &str = "availability";
/// What is sent for bitcoin besides, whatever the host chose.
const BITCOIN_TOO: &str = ". Clore.ai's call wants a price in BTC in any case, which does not count \
                           here, so 0.1 BTC goes with it, the most that it takes";
/// The end of the value of a price that follows the dollar.
const IN_DOLLARS: &str = " USD";

/// What a renter can pay in besides CLORE, under the names of Clore.ai's call.
const ADVANCED: &[Advanced] = &[
    Advanced {
        name: "enabled-USD-Blockchain",
        kind: Amount::Switch,
        usual: 0.0,
        says: "1 if a renter can pay in USDT and USDC too, and 0 if not",
        from: "hostmux, which takes the currency without the extra fee alone",
        otherwise: "Clore.ai takes 15% more of what is paid so \
                    (https://docs.clore.ai/for-hosts/host-fees.md)",
    },
    Advanced {
        name: "enabled-bitcoin",
        kind: Amount::Switch,
        usual: 0.0,
        says: "1 if a renter can pay in bitcoin too, and 0 if not",
        from: "hostmux, which takes the currency without the extra fee alone",
        otherwise: "Clore.ai takes 15% more of what is paid so \
                    (https://docs.clore.ai/for-hosts/host-fees.md)",
    },
];

/// The adapter for one server with one key.
type Session = (u64, Secret, Arc<Clore>);

/// The recipe. It keeps its sessions for as long as the process runs, so that a server's name is
/// looked up once and one pause is kept between any two requests.
#[derive(Clone)]
pub struct CloreRecipe {
    address: String,
    publisher: String,
    clock: Arc<dyn Clock>,
    pace: Pace,
    sessions: Arc<Mutex<Vec<Session>>>,
    /// Every key that this process was given, so that no message holds one.
    hidden: Others,
    fetched: install::Fetched,
}

/// What a failure of Clore.ai's is to setup.
fn trouble(error: AdapterError) -> Trouble {
    let why = format!("{TITLE}: {error}");
    match error {
        AdapterError::Denied(_) => Trouble::Key(why),
        AdapterError::Failed(said) if said.starts_with(NO_SUCH_SERVER) => {
            Trouble::Blocked(format!(
                "{why}. Look up its number in {SERVERS}, and whether the key is of the account \
                     that the server is in"
            ))
        }
        AdapterError::Unreachable(_) | AdapterError::Moved(_) | AdapterError::Failed(_) => {
            Trouble::Unknown(why)
        }
    }
}

/// How the server stands.
struct There {
    server: u64,
    seen: Seen,
    /// It is hidden, and hostmux wrote down that it did that.
    is_hostmuxs: bool,
}

impl There {
    /// Whether it is listed: it can be rented, or could if hostmux did not hide it now.
    const fn is_listed(&self) -> bool {
        !self.seen.is_hidden || self.is_hostmuxs
    }

    /// Its listing. One that hostmux could not send again can be neither kept nor changed.
    fn terms(&self) -> Result<&Terms, Trouble> {
        let terms = self.seen.terms.as_ref();
        terms.map_err(|why| Trouble::Blocked(says_cannot_send(why)))
    }
}

/// The listing that is there, each value with Clore.ai's name for it. `None` if it is not
/// understood.
fn shown(seen: &Seen) -> Option<Vec<Term>> {
    let terms = seen.terms.as_ref().ok()?;
    let from = "your listing, as Clore.ai shows it";
    Some(as_terms(terms, !seen.is_hidden, from))
}

/// Clore.ai's number for this server: what the host says, or what the coordinator watches.
fn number(look: &dyn Look, record: &Record, choice: &Choice) -> Result<u64, Trouble> {
    if look.about(SOFTWARE)?.is_none() {
        return blocked(
            "Clore.ai's own software is not on this machine. `hostmux setup` runs Clore.ai's \
             installer, or set the machine up on Clore.ai yourself first, as its page says",
        );
    }
    let watched = || -> Result<Option<u64>, Trouble> {
        let entry = setting_now(look, record, NAME)?;
        Ok(entry.and_then(|it| it.get("machine").and_then(Value::as_u64)))
    };
    let number = match choice.machine {
        Some(number) => Some(number),
        None => watched()?,
    };
    number.ok_or_else(|| {
        Trouble::Blocked(format!(
            "nothing on this machine says which number it has on Clore.ai. Look it up in {SERVERS} \
             and give it as `marketplaces.clore.machine` in the answers. hostmux can only compare \
             the number of GPUs, so be sure that it is this machine's"
        ))
    })
}

/// Whether hostmux wrote down that it hid the server. It does that before it asks for it, and
/// takes the note away once the server shows again.
fn has_note(look: &dyn Look) -> Result<Option<String>, Trouble> {
    let settings = match look.find(service::SETTINGS)? {
        Found::File(file) => serde_json::from_slice::<Value>(&file.bytes).unwrap_or_default(),
        _ => Value::Null,
    };
    let directory = settings.get("state_directory").and_then(Value::as_str);
    let directory = directory.unwrap_or(service::STATE_DIRECTORY);
    let path = format!("{}/{NOTE}", directory.trim_end_matches('/'));
    Ok(look.about(&path)?.is_some().then_some(path))
}

/// A number as a person writes it.
fn written(value: f64) -> Value {
    match value.fract() == 0.0 && (0.0..9e15).contains(&value) {
        true => json!(value as u64),
        false => json!(value),
    }
}

/// A listing as setup shows it, each value with Clore.ai's name for it. A price is a number of
/// that currency, or so many dollars' worth of it, or `false` if the currency is not taken.
fn as_terms(terms: &Terms, is_available: bool, from: &str) -> Vec<Term> {
    let term = |field: String, value: Value, says: String| Term {
        field,
        value,
        says,
        from: from.to_owned(),
    };
    let mut all = vec![
        term(
            AVAILABLE.to_owned(),
            json!(is_available),
            "whether anybody can rent the server".to_owned(),
        ),
        term(
            HOURS.to_owned(),
            json!(terms.hours),
            "the hours that a rental lasts at the most".to_owned(),
        ),
    ];
    for currency in Currency::ALL {
        let (name, unit) = (currency.name(), currency.unit());
        for (kind, what) in KINDS {
            let (value, says) = match terms.costs.get(&currency).map(|cost| of(*cost, kind)) {
                None => (json!(false), format!("a renter cannot pay in {unit}")),
                Some((price, false)) => (
                    written(price),
                    format!("{unit} for the whole server for a day, {what}"),
                ),
                Some((price, true)) => (
                    json!(format!("{price}{IN_DOLLARS}")),
                    format!(
                        "the whole server for a day, {what}, paid in {unit}. Clore.ai works out how \
                         much that is about every 10 minutes"
                    ),
                ),
            };
            all.push(term(format!("{name}_{kind}"), value, says));
        }
    }
    all
}

/// The two prices, by Clore.ai's names.
const KINDS: [(&str, &str); 2] = [
    ("on_demand", "on demand"),
    ("spot", "at the least on the spot market"),
];

/// One price of a cost, and whether it is in dollars that the currency follows.
fn of(cost: Cost, kind: &str) -> (f64, bool) {
    let (price, is_in_dollars) = match cost {
        Cost::Fixed(price) => (price, false),
        Cost::InDollars(price) => (price, true),
    };
    let price = match kind {
        "spot" => price.spot,
        _ => price.on_demand,
    };
    (price, is_in_dollars)
}

/// The listing that these values say, and nothing beside them. `None` if they do not say one that
/// can be rented.
fn from_terms(terms: &[Term]) -> Option<Terms> {
    let value = |field: &str| {
        let mut terms = terms.iter();
        terms.find(|it| it.field == field).map(|it| &it.value)
    };
    if value(AVAILABLE)? != &json!(true) || terms.len() != 2 + KINDS.len() * Currency::ALL.len() {
        return None;
    }
    let mut costs = BTreeMap::new();
    for currency in Currency::ALL {
        let price = |kind: &str| -> Option<Option<(f64, bool)>> {
            Some(match value(&format!("{}_{kind}", currency.name()))? {
                Value::Bool(false) => None,
                Value::String(text) => Some((text.strip_suffix(IN_DOLLARS)?.parse().ok()?, true)),
                number => Some((number.as_f64()?, false)),
            })
        };
        let cost = match (price("on_demand")?, price("spot")?) {
            (None, None) => continue,
            (Some((on_demand, one)), Some((spot, other))) if one == other => {
                let price = Price { on_demand, spot };
                match one {
                    true => Cost::InDollars(price),
                    false => Cost::Fixed(price),
                }
            }
            _ => return None,
        };
        costs.insert(currency, cost);
    }
    Some(Terms {
        hours: value(HOURS)?.as_u64()?,
        costs,
        renews: None,
    })
}

impl CloreRecipe {
    /// The recipe as a host's build has it.
    #[must_use]
    pub fn of_this_build() -> Self {
        Self::new(
            crate::adapter::clore::address(),
            PUBLISHER,
            Arc::new(SystemClock::default()),
            Pace::default(),
        )
    }

    /// The same for doubles of Clore.ai and of whoever publishes its installer, with a clock of a
    /// test's.
    #[must_use]
    pub fn new(address: &str, publisher: &str, clock: Arc<dyn Clock>, pace: Pace) -> Self {
        Self {
            address: address.to_owned(),
            publisher: publisher.to_owned(),
            clock,
            pace,
            sessions: Arc::default(),
            hidden: Others::default(),
            fetched: install::Fetched::default(),
        }
    }

    fn hide(&self, key: &Secret) {
        let mut hidden = self.hidden.lock().unwrap_or_else(PoisonError::into_inner);
        if !hidden.iter().any(|it| it == key.text()) {
            hidden.push(key.text().to_owned());
        }
    }

    fn session(&self, server: u64, key: &Secret) -> Result<Arc<Clore>, Trouble> {
        self.hide(key);
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        let mut known = sessions.iter();
        if let Some((.., known)) = known.find(|(of, with, _)| *of == server && with == key) {
            return Ok(known.clone());
        }
        let clore = Clore::new(Parts {
            address: self.address.clone(),
            server,
            key: Key::new(key.text())
                .map_err(Trouble::Blocked)?
                .beside(self.hidden.clone()),
            machine: Arc::new(NoMachine),
            clock: self.clock.clone(),
            pace: self.pace,
            // Setup hides nothing.
            note: None,
        });
        let clore = Arc::new(clore.map_err(Trouble::Unknown)?);
        sessions.push((server, key.clone(), clore.clone()));
        Ok(clore)
    }

    /// The coordinator's key for this run: setup's own, or else the one that the host gave.
    fn key(&self, at: At<'_>, record: &Record) -> Result<Option<Secret>, Trouble> {
        at.keys.values().for_each(|key| self.hide(key));
        let given = at.keys.get(&(NAME.to_owned(), COORDINATOR.to_owned()));
        Ok(key_there(at.look, record, KEY_FILE)?.or_else(|| given.cloned()))
    }

    /// What Clore.ai shows of this server, if it can be this machine.
    fn there(&self, choice: &Choice, at: At<'_>, record: &Record) -> Result<There, Trouble> {
        let server = number(at.look, record, choice)?;
        let Some(key) = self.key(at, record)? else {
            return Err(Trouble::Unknown(
                "how this server stands on Clore.ai cannot be read without the coordinator's key"
                    .to_owned(),
            ));
        };
        let seen = self.session(server, &key)?.look().map_err(trouble)?;
        let here = at.look.gpus()?.len();
        match seen.gpus {
            Some(there) if there == here => {}
            Some(there) => {
                return blocked(format!(
                    "Clore.ai counts {there} GPUs on server {server}, and the driver here {here}. \
                     Look whether {server} is this machine, in {SERVERS}"
                ));
            }
            None => {
                return Err(Trouble::Unknown(format!(
                    "Clore.ai does not say clearly how many GPUs server {server} has, so whether it \
                     is this machine cannot be told"
                )));
            }
        }
        let is_hostmuxs = seen.is_hidden && has_note(at.look)?.is_some();
        Ok(There {
            server,
            seen,
            is_hostmuxs,
        })
    }

    /// Whether the coordinator's key is there or can be written, and can hide the server.
    fn probe_key(&self, choice: &Choice, at: At<'_>, record: &Record) -> Result<Probe, Trouble> {
        number(at.look, record, choice)?;
        let is_there = key_there(at.look, record, KEY_FILE)?.is_some();
        if self.key(at, record)?.is_some() {
            let there = self
                .there(choice, at, record)
                .map_err(|trouble| match trouble {
                    Trouble::Key(why) if is_there => Trouble::Key(format!(
                        "{why}. Then remove {KEY_FILE} and run setup again with the new key"
                    )),
                    other => other,
                })?;
            if !there.seen.is_hidden {
                // Otherwise hostmux could not hide it.
                there.terms()?;
            } else if setting_now(at.look, record, NAME)?.is_none() {
                if let Some(note) = has_note(at.look)? {
                    return blocked(format!(
                        "the server is hidden on Clore.ai, and hostmux did that when it watched \
                         Clore.ai before. Once connected, hostmux would show it again. If that is \
                         right and nobody has this machine, make it available yourself in \
                         {SERVERS}. If it is to stay hidden, remove {note}. Then run this again"
                    ));
                }
            }
        }
        let is_read = record.key_at(KEY_FILE) != Some(State::Started);
        Ok(match is_there && is_read {
            true => Probe::Satisfied,
            // Also if a run was stopped before a coordinator that runs had read it.
            false => Probe::Needed(vec![Change::Key {
                path: KEY_FILE.to_owned(),
                marketplace: NAME.to_owned(),
                key: COORDINATOR.to_owned(),
                owner: USER.to_owned(),
            }]),
        })
    }

    /// Whether the listing is as the host wants it, and otherwise what is sent.
    fn probe_listing(
        &self,
        choices: &Choices,
        at: At<'_>,
        record: &Record,
    ) -> Result<Probe, Trouble> {
        let choice = choices.chosen.get(NAME).cloned().unwrap_or_default();
        let Some(listing) = choice.listing.filter(|it| it.has_values()) else {
            let there = self.there(&choice, at, record)?;
            return match there.is_listed() {
                true => Ok(Probe::Satisfied),
                false => blocked(
                    "nobody can rent this server on Clore.ai, and not because of hostmux, so there \
                     is no listing to keep. The other answers are `create` and `later`",
                ),
            };
        };
        let terms = self.terms(choices, at.look).map_err(Trouble::Blocked)?;
        let wanted = from_terms(&terms).ok_or_else(|| {
            Trouble::Blocked("the values do not make a listing for Clore.ai".to_owned())
        })?;
        let there = self.there(&choice, at, record)?;
        if there.is_listed() {
            let now = there.terms()?;
            if now.is_same(&wanted) {
                return Ok(Probe::Satisfied);
            }
            if listing == ListingChoice::Create {
                return blocked(format!(
                    "Clore.ai lists this server already, {now}. `keep` leaves it as it is, and \
                     `change` gives it your values"
                ));
            }
            if there.is_hostmuxs {
                return blocked(
                    "hostmux hides this server on Clore.ai now, because another marketplace's \
                     renter has a GPU or GPUs are kept for one. New values would show it again. Run \
                     this once it can be rented again, which `hostmux verify` says",
                );
            }
        } else if listing == ListingChoice::Change {
            return blocked(
                "nobody can rent this server on Clore.ai, so there is no listing to change. \
                 `create` makes one",
            );
        }
        Ok(Probe::Needed(vec![Change::Listing(Offer {
            marketplace: NAME.to_owned(),
            title: TITLE.to_owned(),
            machine: there.server,
            was: shown(&there.seen),
            terms,
        })]))
    }

    /// What the coordinator's settings describe.
    fn session_of(&self, setting: &Value, look: &dyn Look) -> Result<Arc<Clore>, Trouble> {
        let server = setting.get("machine").and_then(Value::as_u64);
        let file = setting.get("key_file").and_then(Value::as_str);
        let (Some(server), Some(file)) = (server, file) else {
            return blocked(NOT_IN_SETTINGS);
        };
        self.session(server, &read_key(look, file)?)
    }

    fn answer(&self, setting: &Value, look: &dyn Look) -> Result<Answer, Trouble> {
        let clore = self
            .session_of(setting, look)
            .map_err(|trouble| with_way_on(trouble, NOT_IN_SETTINGS))?;
        let seen = clore.look().map_err(trouble)?;
        let is_hostmuxs = seen.is_hidden && has_note(look)?.is_some();
        let mut waits = Vec::new();
        let mut wait = |what: String| {
            waits.push(Wait {
                what,
                who: "you".to_owned(),
            });
        };
        let here = look.gpus()?.len();
        if seen.gpus != Some(here) {
            let there = seen.gpus;
            let there =
                there.map_or_else(|| "an unknown number of".to_owned(), |it| it.to_string());
            wait(format!(
                "Clore.ai counts {there} GPUs on this server, and the driver here {here}. Look at \
                 the server in {SERVERS}, and whether every GPU works"
            ));
        }
        if let (Err(why), false) = (&seen.terms, seen.is_hidden) {
            wait(says_cannot_send(why));
        }
        if seen.is_online == Some(false) {
            wait(format!(
                "Clore.ai does not hear from this server. `systemctl status clore-hosting` says \
                 whether its software runs here, and {SERVERS} says more"
            ));
        }
        let free = here.saturating_sub(seen.rented);
        let says = match (seen.is_hidden, is_hostmuxs) {
            (true, true) => format!(
                "Nobody can rent this server on Clore.ai now, because hostmux hides it for another \
                 marketplace. Renters on Clore.ai have {}{} of its {here} GPUs",
                if seen.is_clear { "" } else { "up to " },
                seen.rented
            ),
            (true, false) => {
                wait(format!("Make it available in {SERVERS}"));
                "Nobody can rent this server on Clore.ai, and not because of hostmux".to_owned()
            }
            _ if !seen.is_clear => "Somebody rents this server on Clore.ai, and Clore.ai does not \
                                    say clearly how many GPUs they have"
                .to_owned(),
            _ if free == 0 => "Renters on Clore.ai have every GPU of this server".to_owned(),
            _ => format!(
                "A renter on Clore.ai can rent this server now: {free} of its {here} GPUs are free"
            ),
        };
        let mut notes = Vec::new();
        if (1..here).contains(&free) && !seen.is_hidden {
            notes.push(
                "Clore.ai rents the GPUs that are left of a server only if all are of one model and \
                 its page does not say otherwise, and only on demand \
                 (https://docs.clore.ai/for-renters/partial-gpu-rental.md)"
                    .to_owned(),
            );
        }
        Ok(Answer {
            name: NAME.to_owned(),
            title: TITLE.to_owned(),
            state: match waits.is_empty() {
                true => Standing::Ready,
                false => Standing::NeedsAttention,
            },
            says,
            listed: Some(!seen.is_hidden || is_hostmuxs),
            terms: shown(&seen).unwrap_or_default(),
            waits,
            notes,
        })
    }

    fn read_offers(&self, setting: &Value, look: &dyn Look) -> Result<Offers, Trouble> {
        let seen = self.session_of(setting, look)?.look().map_err(trouble)?;
        let gpus = seen.gpus.ok_or_else(|| {
            Trouble::Unknown("Clore.ai does not say clearly how many GPUs it has".to_owned())
        })?;
        // A server that nobody watches any more stays hidden, and that is no block to end.
        let record = Record::read(look).unwrap_or_default();
        let is_watched = !matches!(setting_now(look, &record, NAME), Ok(None));
        let is_blocked = seen.is_hidden && is_watched && has_note(look)?.is_some();
        let free = gpus.saturating_sub(seen.rented);
        let (firm, spot) = match seen.is_on_spot {
            true => (0, seen.rented),
            false => (seen.rented, 0),
        };
        let terms = match &seen.terms {
            Ok(terms) => terms.to_string(),
            Err(why) => why.clone(),
        };
        Ok(Offers {
            is_listed: !seen.is_hidden || is_blocked,
            gpus,
            offered: match seen.is_hidden {
                true => [].into(),
                false => (1..=free).collect(),
            },
            rented: firm,
            displaceable: spot,
            blocked: if is_blocked { free } else { 0 },
            blocks: usize::from(is_blocked),
            own: 0,
            renters: seen.rented,
            short_of: None,
            who: vec![format!("{firm} {spot}"), terms],
        })
    }

    fn send(
        &self,
        offer: &Offer,
        at: At<'_>,
        may_send: &dyn Fn() -> Result<(), NotMade>,
    ) -> Result<Vec<String>, NotMade> {
        let refused = |trouble: Trouble| NotMade::Refused(trouble.why());
        let lacks = |what: &str| NotMade::Refused(format!("{what} is not at hand"));
        let record = Record::read(at.look).map_err(|error| NotMade::Refused(error.to_string()))?;
        let server = offer.machine;
        let key = self.key(at, &record).map_err(refused)?;
        let key = key.ok_or_else(|| lacks("the key"))?;
        let terms = from_terms(&offer.terms).ok_or_else(|| lacks("a whole listing"))?;
        let clore = self.session(server, &key).map_err(refused)?;
        let may = |now: &Seen| -> Result<(), String> {
            // The coordinator writes it down before it hides the server.
            if has_note(at.look).map_err(Trouble::why)?.is_some() {
                return Err("hostmux hides the server now for another marketplace".to_owned());
            }
            if shown(now) != offer.was {
                return Err(
                    "the listing on Clore.ai is another one than the plan shows. Nothing was sent"
                        .to_owned(),
                );
            }
            may_send().map_err(|(NotMade::Refused(why) | NotMade::Unclear(why))| why)
        };
        match clore.list(&terms, &may) {
            Ok(()) => Ok(vec!["Clore.ai shows the listing".to_owned()]),
            Err((false, error)) => Err(NotMade::Refused(trouble(error).why())),
            Err((true, error)) => Err(NotMade::Unclear(format!(
                "{}. It was sent once and is not sent again by itself. Look at the server in \
                 {SERVERS}. A later run of setup looks first what is there",
                trouble(error).why()
            ))),
        }
    }
}

/// An answer that is none.
fn untold(trouble: Trouble) -> Answer {
    let (state, says, waits) = match trouble {
        Trouble::Blocked(what) | Trouble::Key(what) => (
            Standing::NeedsAttention,
            "Whether a renter on Clore.ai can rent this machine cannot be read".to_owned(),
            vec![Wait {
                what,
                who: "you".to_owned(),
            }],
        ),
        Trouble::Unknown(why) => (
            Standing::Failed,
            format!("Whether a renter on Clore.ai can rent this machine cannot be told: {why}"),
            Vec::new(),
        ),
    };
    Answer {
        name: NAME.to_owned(),
        title: TITLE.to_owned(),
        state,
        says,
        listed: None,
        terms: Vec::new(),
        waits,
        notes: Vec::new(),
    }
}

fn machine_step(choice: Option<Choice>) -> Step {
    let known =
        choice.map(|choice| move |look: &dyn Look, record: &Record| number(look, record, &choice));
    watched::machine_step(NAME, TITLE, known)
}

impl Recipe for CloreRecipe {
    fn marketplace(&self) -> Option<&str> {
        Some(NAME)
    }

    fn steps(&self, choices: &Choices, at: At<'_>) -> Vec<Step> {
        let choice = choices.chosen.get(NAME).cloned().unwrap_or_default();
        let listing = choice.listing;
        let mut steps = vec![machine_step(Some(choice.clone()))];
        let (recipe, keys) = (self.clone(), at.keys.clone());
        steps.push(step(
            NAME,
            "clore-key",
            Phase::Connect,
            "Keep Clore.ai's key for the coordinator. Clore.ai has no key that can do less than \
             everything, so this one can change your prices and your account too",
            move |look, record| recipe.probe_key(&choice, At { look, keys: &keys }, record),
        ));
        let says = match listing {
            None | Some(ListingChoice::Later) => return steps,
            Some(ListingChoice::Keep) => {
                "Clore.ai lists this server already, and that stays as it is".to_owned()
            }
            Some(listing) => format!(
                "{}. Nothing is sent if it has your values already. {FEES}. Who rents now keeps \
                 their price. Clore.ai: \"a price change never affects the term already running\" \
                 (https://docs.clore.ai/for-hosts/server-settings.md)",
                match listing {
                    ListingChoice::Change => {
                        "Give your listing on Clore.ai new values. The ones that are there now are \
                         lost"
                    }
                    _ => "List this server on Clore.ai, in place of any prices that it has there",
                }
            ),
        };
        let (recipe, keys, choices) = (self.clone(), at.keys.clone(), choices.clone());
        let mut list = step(
            NAME,
            "clore-listing",
            Phase::List,
            &says,
            move |look, record| recipe.probe_listing(&choices, At { look, keys: &keys }, record),
        );
        if listing.is_some_and(ListingChoice::has_values) {
            list.cannot_be_undone = Some(format!(
                "hostmux ends no listing. You do, in {SERVERS}, and a renter who is there by then \
                 stays until their rental ends"
            ));
        }
        steps.push(list);
        steps
    }

    fn install(&self, _: &Choices, at: At<'_>) -> Option<Install> {
        Some(install::install(&self.fetched, &self.publisher, at.look))
    }

    fn installers_key(&self) -> Option<&'static str> {
        Some(install::TOKEN)
    }

    fn installer(&self) -> Result<Vec<u8>, String> {
        install::program(&self.fetched, &self.publisher)
    }

    fn plan_anew(&self) {
        install::forget(&self.fetched);
    }

    fn key_from(&self, name: &str, text: &str) -> Result<Secret, String> {
        match name {
            install::TOKEN => install::token_of(text),
            _ => Secret::new(text).map_err(str::to_owned),
        }
    }

    fn kept(&self) -> Vec<Kept> {
        vec![Kept {
            step: "clore-key",
            phase: Phase::Connect,
            says: "Keep Clore.ai's key for the coordinator",
            fix: SETUP_AGAIN,
            probe: |look, _| still_there(look, KEY_FILE).unwrap_or_else(Into::into),
        }]
    }

    fn can_be_watched(&self, options: &Options, read: ReadsKey<'_>) -> Option<Result<(), String>> {
        Some(Clore::check_options(options, read))
    }

    fn setting(&self, choices: &Choices, at: At<'_>) -> Option<Setting> {
        // Without a number, a step says so and nothing is written.
        let choice = choices.chosen.get(NAME)?;
        let record = Record::read(at.look).unwrap_or_default();
        let server = number(at.look, &record, choice).ok()?;
        #[allow(unused_mut)]
        let mut entry = json!({
            "marketplace": NAME,
            "machine": server,
            "key_file": KEY_FILE,
        });
        // The answers do not say it, and a setup that runs again must not turn it off.
        #[cfg(feature = "usage")]
        if watched::reads_earnings(at.look, NAME) {
            entry["earnings"] = json!(true);
        }
        Some(Setting::Watched(entry))
    }

    #[cfg(feature = "usage")]
    fn earnings(&self) -> Option<ReadsEarnings> {
        Some(ReadsEarnings {
            says: "Clore.ai has no call that says what a host earned. The coordinator then works it \
                   out: what each renter pays for a day, for the time that they were there, less \
                   the fee that Clore.ai publishes. That is an estimate and is marked as one \
                   wherever it is shown. It asks Clore.ai nothing more for it and does not read \
                   your wallet. The figures stay on this machine, and nobody but root is shown them.",
            key: "The key that the coordinator has is enough.",
            pays: "Clore.ai pays a host in CLORE, also if the renter paid in something else, and \
                   you take it out of your wallet there: \
                   https://docs.clore.ai/for-hosts/host-fees.md",
        })
    }

    fn steps_without(&self) -> Vec<Step> {
        vec![machine_step(None)]
    }

    fn wants(&self, choices: &Choices, record: &Record, at: At<'_>) -> Option<&'static str> {
        let choice = choices.chosen.get(NAME)?;
        // What is in the way is the plan's to say.
        number(at.look, record, choice).ok()?;
        let has = at
            .keys
            .contains_key(&(NAME.to_owned(), COORDINATOR.to_owned()));
        let is_missing = key_there(at.look, record, KEY_FILE).ok()?.is_none() && !has;
        is_missing.then_some(COORDINATOR)
    }

    fn asks_for_number(&self, look: &dyn Look) -> bool {
        let record = Record::read(look).unwrap_or_default();
        matches!(look.about(SOFTWARE), Ok(Some(_)))
            && matches!(setting_now(look, &record, NAME), Ok(None))
    }

    fn existing(&self, choice: &Choice, at: At<'_>) -> Option<Existing> {
        let record = match Record::read(at.look) {
            Ok(record) => record,
            Err(error) => return Some(Err(error.to_string())),
        };
        let read = || -> Result<Option<String>, Trouble> {
            let there = self.there(choice, at, &record)?;
            if !there.is_listed() {
                return Ok(None);
            }
            let hides = match there.is_hostmuxs {
                true => ". hostmux hides it now for another marketplace",
                false => "",
            };
            let terms = there.terms()?;
            Ok(Some(format!(
                "{TITLE} lists this server now, {terms}{hides}"
            )))
        };
        Some(read().map_err(Trouble::why))
    }

    fn advanced(&self) -> &'static [Advanced] {
        ADVANCED
    }

    fn terms(&self, choices: &Choices, look: &dyn Look) -> Result<Vec<Term>, String> {
        let choice = choices.chosen.get(NAME).cloned().unwrap_or_default();
        let gpus = look.gpus().map_err(|error| error.0)?;
        let lacks = |what: &str| format!("the answers do not say {what}");
        let price_of = |model: &str| -> Option<f64> { choices.prices.get(model)?.parse().ok() };
        let mut on_demand = 0.0;
        for gpu in &gpus {
            let price = price_of(&gpu.name);
            on_demand += price.ok_or_else(|| lacks(&format!("the price of a {}", gpu.name)))?;
        }
        let given = |name: &str| choice.commitments.get(name);
        let bid = given("minimum_bid").and_then(|it| it.parse::<f64>().ok());
        let bid = bid.ok_or_else(|| lacks("the least on the spot market"))? * gpus.len() as f64;
        let hours = given(LONGEST_RENTAL).and_then(|it| it.parse().ok());
        let hours: u64 = hours.ok_or_else(|| lacks("how long a rental may last"))?;
        if !LENGTHS.contains(&hours) {
            return Err(format!(
                "Clore.ai takes a longest rental from {} to {} hours, and the answers say {hours}",
                LENGTHS.start(),
                LENGTHS.end()
            ));
        }
        // Clore.ai has one price for the whole server for a day.
        let a_day = |an_hour: f64| (an_hour * 24.0 * 1e4).round() / 1e4;
        let price = Price {
            on_demand: a_day(on_demand),
            spot: a_day(bid),
        };
        if !price.can_be_sent() {
            return Err(format!(
                "your prices come to {} and {} dollars for the whole server for a day, and Clore.ai \
                 takes from 0.1 to 10000",
                price.on_demand, price.spot
            ));
        }
        let is_on = |name: &str| choice.advanced.get(name).is_some_and(|it| it == "1");
        let mut costs = BTreeMap::from([(Currency::Clore, Cost::InDollars(price))]);
        if is_on(ADVANCED[0].name) {
            costs.insert(Currency::Dollar, Cost::Fixed(price));
        }
        if is_on(ADVANCED[1].name) {
            costs.insert(Currency::Bitcoin, Cost::InDollars(price));
        }
        let terms = Terms {
            hours,
            costs,
            renews: None,
        };
        let count = gpus.len();
        let from = format!("you, for {count} GPUs and 24 hours");
        let mut terms = as_terms(&terms, true, &from);
        for term in &mut terms {
            let currency = term
                .field
                .rsplit_once("_on_demand")
                .or(term.field.rsplit_once("_spot"));
            term.from = match currency {
                None => "you".to_owned(),
                Some((currency, _)) if term.value != json!(false) => {
                    if currency == Currency::Bitcoin.name() {
                        term.says.push_str(BITCOIN_TOO);
                    }
                    continue;
                }
                Some((currency, _)) => {
                    if currency == Currency::Bitcoin.name() {
                        term.says.push_str(BITCOIN_TOO);
                    }
                    let mut known = ADVANCED.iter();
                    let known = known.find(|it| it.name.ends_with(currency));
                    let is_given = known.is_some_and(|it| choice.advanced.contains_key(it.name));
                    match known.filter(|_| !is_given) {
                        Some(it) => it.from.to_owned(),
                        None => "you".to_owned(),
                    }
                }
            };
        }
        Ok(terms)
    }

    fn list(
        &self,
        offer: &Offer,
        at: At<'_>,
        may_send: &dyn Fn() -> Result<(), NotMade>,
    ) -> Result<Vec<String>, NotMade> {
        self.send(offer, at, may_send)
    }

    fn verify(&self, setting: &Value, look: &dyn Look) -> Option<Answer> {
        Some(self.answer(setting, look).unwrap_or_else(untold))
    }

    fn is_watched(&self) -> bool {
        true
    }

    fn is_blocked_whole(&self) -> bool {
        true
    }

    fn is_hidden_by_a_block(&self) -> bool {
        true
    }

    fn beside_its_name(&self) -> Option<&str> {
        Some(
            "hostmux can only hide all of it there: while someone else has a GPU, nobody can rent \
             the others on Clore.ai",
        )
    }

    fn what_to_look_for(&self) -> String {
        format!(
            "whether your server is hidden, in {SERVERS}. If hostmux hid it, make it available once \
             no other marketplace's renter has a GPU here"
        )
    }

    fn offers(&self, setting: &Value, look: &dyn Look) -> Option<Result<Offers, String>> {
        Some(self.read_offers(setting, look).map_err(Trouble::why))
    }

    /// Nothing is ended: a server that is shown again with nobody to hide it could be rented
    /// while another marketplace's renter has a GPU.
    fn end_blocks(&self, _: &Value, _: &dyn Look) -> Result<(), String> {
        Ok(())
    }

    fn leftover(
        &self,
        setting: &Value,
        look: &dyn Look,
        is_after: bool,
    ) -> Result<Vec<String>, String> {
        let server = setting.get("machine").and_then(Value::as_u64);
        let server = server.map_or_else(String::new, |it| format!(" {it}"));
        let stays = format!(
            "hostmux does not show it again by itself, because nothing would hide it then for \
             another marketplace's renter. Once none of them has a GPU here, make it available in \
             {SERVERS}"
        );
        let untold = |why: String| {
            format!(
                "Whether hostmux left your server{server} hidden on Clore.ai cannot be told: {why}. \
                 Look at it in {SERVERS}. {stays}"
            )
        };
        // It is written down before the server is hidden, so without it there is nothing.
        if has_note(look).map_err(|it| untold(it.why()))?.is_none() {
            return Ok(Vec::new());
        }
        let is_hidden = || -> Result<bool, Trouble> {
            let clore = self.session_of(setting, look)?;
            let is_hidden = clore.look().map_err(trouble)?.is_hidden;
            if !is_hidden && is_after {
                // What the coordinator asked for last shows after a while.
                self.clock.sleep(self.pace.settle);
                return Ok(clore.look().map_err(trouble)?.is_hidden);
            }
            Ok(is_hidden)
        };
        match is_hidden() {
            Ok(true) => Ok(vec![format!(
                "hostmux hid your server{server} on Clore.ai, and it stays hidden. {stays}"
            )]),
            Ok(false) => Ok(Vec::new()),
            Err(trouble) => Err(untold(trouble.why())),
        }
    }
}

/// What a host is told of the fee before they give a price.
const FEES: &str = "Clore.ai takes its fee off your price: 5% on demand and 1.25% on the spot \
                    market, and 15% more of what is not paid in CLORE \
                    (https://docs.clore.ai/for-hosts/host-fees.md)";
