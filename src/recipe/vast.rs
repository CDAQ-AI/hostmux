//! Vast's recipe: the coordinator's key, the listing, and whether a renter can rent
//! the machine.
//!
//! What it takes for granted about Vast is in `docs/marketplaces/vast.md` and
//! `docs/listing.md`, each with whether Vast says it or it was only seen.

mod install;

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, PoisonError};
#[cfg(feature = "vast-listing")]
use std::time::Duration;

use serde_json::{Value, json};

#[cfg(feature = "usage")]
use super::ReadsEarnings;
use super::{
    Advanced, Amount, Answer, At, Choice, Choices, Existing, Install, Kept, ListingChoice, Offers,
    Options, ReadsKey, Recipe, SETUP_AGAIN, Setting, Standing, Wait,
};
use crate::adapter::AdapterError;
#[cfg(feature = "vast-listing")]
use crate::adapter::vast::Lister;
use crate::adapter::vast::{
    Key, KeyReport, MOVED, NAME, Others, PERMISSIONS, PROOFS, Pace, Parts, Shown, Vast, Verdict,
    disk_beside_blocks, is_about_the_key,
};
use crate::clock::{Clock, SystemClock, Timestamp};
use crate::engine::change::{Change, NAME as USER};
use crate::engine::host::{Found, HostError, Kind, Look, user};
use crate::engine::listing::Term;
#[cfg(feature = "vast-listing")]
use crate::engine::listing::{NotMade, Offer};
use crate::engine::record::{Left, Record, State};
use crate::engine::{Phase, Probe, Step};
use crate::machine::{Container, Inventory, Machine, MachineError, Reading};
use crate::recipe::base::is_begun;
use crate::recipe::start::SETTINGS_ANEW;
use crate::secret::Secret;
use crate::service;

/// The directory of Vast's software.
const SOFTWARE: &str = "/var/lib/vastai_kaalia";
/// The file in which it keeps Vast's number for this machine, and nothing else.
pub const NUMBER_FILE: &str = "/var/lib/vastai_kaalia/machine_num_id";
/// Where the coordinator's key is kept.
pub const KEY_FILE: &str = "/etc/hostmux/vast.key";
/// The name of the coordinator's key in the answers file.
const COORDINATOR: &str = "coordinator";
/// The name of the key that lists.
const SETUP: &str = "setup";
/// The name people know.
const TITLE: &str = "Vast";
/// Where a host sees their machines, for a message.
const MACHINES: &str = "Vast's console, under Machines (https://cloud.vast.ai/host/machines/)";
/// Where a host sees their own instances, for a message.
const INSTANCES: &str = "Vast's console, under Instances (https://cloud.vast.ai/instances/)";
/// What Vast says of a listing that is given new values.
const ON_CHANGE: &str = "Vast: \"To extend the current rental contracts for all clients on a given \
                         machine, change the offer end date to a later time with the same or lower \
                         pricing.\" (https://docs.vast.ai/host/hosting-overview)";

/// What the three values that Vast shows of a listing are, by its names for them.
const PRICE: (&str, &str) = ("price_gpu", "dollars for one GPU-hour on demand");
const MINIMUM_BID: (&str, &str) = (
    "price_min_bid",
    "the least that an interruptible renter bids for one GPU-hour, in dollars",
);
const END_DATE: (&str, &str) = ("end_date", "when the offer ends");

/// The values that a host sets only if they want to, under the names of Vast's call. Vast
/// documents what each one is and no least or largest value.
const ADVANCED: &[Advanced] = &[
    Advanced {
        name: "price_disk",
        kind: Amount::Dollars,
        usual: 0.1,
        says: "dollars for a GB of disk in a month",
        from: "Vast's default (https://docs.vast.ai/host/cli/list-machine)",
        otherwise: "A renter pays this for their disk, besides the GPU-hours",
    },
    Advanced {
        name: "price_inetu",
        kind: Amount::Dollars,
        usual: 0.0,
        says: "dollars for a GB that a renter sends",
        from: "hostmux, which charges nothing beyond your price",
        otherwise: "A renter pays this for each GB that leaves the machine, besides the GPU-hours",
    },
    Advanced {
        name: "price_inetd",
        kind: Amount::Dollars,
        usual: 0.0,
        says: "dollars for a GB that a renter receives",
        from: "hostmux, which charges nothing beyond your price",
        otherwise: "A renter pays this for each GB that comes to the machine, besides the GPU-hours",
    },
    Advanced {
        name: "credit_discount_max",
        kind: Amount::Fraction,
        usual: 0.0,
        says: "the largest discount for a renter who pays in advance, as a part of 1",
        from: "hostmux, so that your price stays what you gave. Vast's default is 0.4 \
               (https://docs.vast.ai/host/cli/list-machine)",
        otherwise: "A renter who pays long in advance can get the GPUs for up to that part less \
                    than your price",
    },
    Advanced {
        name: "vol_size",
        kind: Amount::Gigabytes,
        usual: 0.0,
        says: "GB of disk that are offered by themselves",
        from: "hostmux, which offers none. Vast's default is half of the free disk \
               (https://docs.vast.ai/host/cli/list-machine)",
        otherwise: "Vast offers so much of your disk as volumes, at your price for disk, and it is \
                    not left for whoever rents a GPU",
    },
];

/// What becomes of a listing whose values are there already.
const NOTHING_SENT: &str = "If Vast shows your price, minimum bid and end date already and none of the \
                            others differently, and hostmux neither sent others than these before \
                            nor sent these without seeing what became of them, nothing is sent. \
                            What Vast does not show, such as `vol_size`, stays as it is then, and \
                            hostmux cannot see it";
/// The same if the host gave some of the others.
const NOTHING_SENT_AGAIN: &str = "If Vast shows your price, minimum bid and end date already and none \
                                  of the others differently, and by hostmux's record the last \
                                  listing that it sent had those too that Vast does not show, such \
                                  as `vol_size`, and arrived, nothing is sent";

/// What the answer `change` does about a listing that is there.
const CHANGE: &str = match cfg!(feature = "vast-listing") {
    true => "gives it your values",
    false => {
        "sends nothing and lists your values, for you to enter in Vast's console, under \
              Machines (https://cloud.vast.ai/host/machines/)"
    }
};

/// How long a listing that was sent is looked for.
#[cfg(feature = "vast-listing")]
const LISTING_IS_LATE: Duration = Duration::from_secs(30);

/// A session with Vast: the adapter with one key, and what it found out about it.
struct Session {
    machine: u64,
    key: Secret,
    vast: Vast,
    /// The key was found good.
    is_good: Mutex<bool>,
}

/// What lists a machine with a key.
#[cfg(feature = "vast-listing")]
type KnownLister = (u64, Secret, Arc<Lister>);

/// The recipe. It keeps its sessions for as long as the process runs, so that a
/// key is asked what it can do only once.
pub struct VastRecipe {
    address: String,
    clock: Arc<dyn Clock>,
    pace: Pace,
    sessions: Arc<Mutex<Vec<Arc<Session>>>>,
    /// Every key that this process was given, so that no message holds one.
    hidden: Others,
    /// Vast's own installer, once it was fetched.
    fetched: install::Fetched,
    #[cfg(feature = "vast-listing")]
    listers: Arc<Mutex<Vec<KnownLister>>>,
}

/// Setup reads this machine by itself, and asks the adapter for nothing that has
/// to do with it.
struct NoMachine;

impl Machine for NoMachine {
    fn read(&self) -> Result<Reading, MachineError> {
        Err(MachineError("setup does not read it here".to_owned()))
    }

    fn containers(&self) -> Result<Inventory, MachineError> {
        Err(MachineError("setup does not read them here".to_owned()))
    }
}

/// This machine as it was read once: what ends blocks has to know its GPUs and what runs on
/// them.
struct AsRead(Reading, Vec<Container>);

impl Machine for AsRead {
    fn read(&self) -> Result<Reading, MachineError> {
        Ok(self.0.clone())
    }

    fn containers(&self) -> Result<Inventory, MachineError> {
        Ok(Inventory {
            gpus: self.0.gpus.clone(),
            containers: self.1.clone(),
        })
    }
}

/// A clone for the probes, which outlive the call that makes them.
impl Clone for VastRecipe {
    fn clone(&self) -> Self {
        Self {
            address: self.address.clone(),
            clock: self.clock.clone(),
            pace: self.pace,
            sessions: self.sessions.clone(),
            hidden: self.hidden.clone(),
            fetched: self.fetched.clone(),
            #[cfg(feature = "vast-listing")]
            listers: self.listers.clone(),
        }
    }
}

/// Why something about Vast cannot be done or told.
enum Trouble {
    /// The host has to do something.
    Blocked(String),
    /// The key is refused, or can do too much or too little: another one is needed.
    Key(String),
    /// Nobody can tell now.
    Unknown(String),
}

impl From<Trouble> for Probe {
    fn from(trouble: Trouble) -> Self {
        match trouble {
            Trouble::Blocked(why) | Trouble::Key(why) => Self::Blocked(why),
            Trouble::Unknown(why) => Self::Unknown(why),
        }
    }
}

impl From<AdapterError> for Trouble {
    fn from(error: AdapterError) -> Self {
        let why = format!("{TITLE}: {error}");
        match error {
            AdapterError::Denied(_) if is_about_the_key(&error) => Self::Key(why),
            AdapterError::Denied(said) => Self::Unknown(format!(
                "{TITLE} refused the request and did not say that it is because of the key: {said}. \
                 Run this again later"
            )),
            AdapterError::Unreachable(_) | AdapterError::Moved(_) | AdapterError::Failed(_) => {
                Self::Unknown(why)
            }
        }
    }
}

impl From<HostError> for Trouble {
    fn from(error: HostError) -> Self {
        Self::Unknown(error.0)
    }
}

impl Trouble {
    fn why(self) -> String {
        match self {
            Self::Blocked(why) | Self::Key(why) | Self::Unknown(why) => why,
        }
    }
}

fn blocked<T>(why: impl Into<String>) -> Result<T, Trouble> {
    Err(Trouble::Blocked(why.into()))
}

/// Why Vast cannot be asked. What the host does then depends on what they are about to do.
const NO_KEY_FILE: &str = "the file with the coordinator's key is not there";
const NOT_IN_SETTINGS: &str = "the coordinator's settings do not give Vast's number for this \
                               machine and the file with the key";

/// The same for a host who goes on with Vast, with what puts it right. Whoever removes Vast is
/// told something else, where that is said.
fn with_way_on(trouble: Trouble) -> Trouble {
    match trouble {
        Trouble::Blocked(why) if why == NO_KEY_FILE => {
            Trouble::Blocked(format!("{why}. Run `{SETUP_AGAIN}` again, with the key"))
        }
        Trouble::Blocked(why) if why == NOT_IN_SETTINGS => Trouble::Blocked(format!(
            "{why}. They are in {}. {SETTINGS_ANEW}",
            service::SETTINGS
        )),
        other => other,
    }
}

/// Vast's number for this machine: what its own software wrote down, or else what
/// the host says.
fn number(look: &dyn Look, choice: Option<&Choice>) -> Result<u64, Trouble> {
    let given = choice.and_then(|choice| choice.machine);
    if look.about(SOFTWARE)?.is_none() {
        return blocked(
            "Vast's own software is not on this machine. `hostmux setup` runs Vast's installer, or \
             set the machine up on Vast yourself first, as its console says",
        );
    }
    let unread = |why: &str| Trouble::Unknown(format!("{NUMBER_FILE}: {why}"));
    let there = match look.find(NUMBER_FILE) {
        Ok(Found::Nothing) => None,
        Ok(Found::File(file)) => {
            let number = String::from_utf8(file.bytes).ok();
            let number = number.and_then(|text| text.trim().parse::<u64>().ok());
            let number = number.filter(|number| *number > 0);
            Some(number.ok_or_else(|| unread("it does not hold one number"))?)
        }
        Ok(_) => return Err(unread("it is no plain file")),
        Err(error) => return Err(unread(&error.0)),
    };
    match (there, given) {
        (Some(there), Some(given)) if there != given => blocked(format!(
            "the answers say that this is machine {given}, and Vast's software here says {there}. \
             Leave `machine` out of the answers, or correct it"
        )),
        (Some(number), _) | (None, Some(number)) => Ok(number),
        (None, None) => blocked(format!(
            "Vast's number for this machine is not in {NUMBER_FILE}. Look it up in {MACHINES} and \
             give it as `marketplaces.vast.machine` in the answers"
        )),
    }
}

/// What the coordinator's settings say of Vast: as they are now, or as setup wrote
/// them if they are gone. Its blocks do not go with the file.
fn setting_now(look: &dyn Look, record: &Record) -> Result<Option<Value>, Trouble> {
    let entries = match look.find(service::SETTINGS)? {
        // One that cannot be understood is not setup's, and its own step says so.
        Found::File(file) => service::entries(&file.bytes),
        Found::Nothing => {
            let text = record.settled_text(service::SETTINGS);
            service::entries(text.unwrap_or("{}").as_bytes())
        }
        _ => return Ok(None),
    };
    let mut entries = entries.unwrap_or_default().into_iter();
    Ok(entries.find(|it| it.name == NAME).map(|it| it.entry))
}

/// Whether the coordinator's settings have it read the host's earnings on Vast.
#[cfg(feature = "usage")]
fn reads_earnings(look: &dyn Look) -> bool {
    let record = Record::read(look).unwrap_or_default();
    let entry = setting_now(look, &record).ok().flatten();
    entry.is_some_and(|entry| entry["earnings"] == json!(true))
}

/// Setup's own key file, if it is there. An error if what is there is no use.
fn key_there(look: &dyn Look, record: &Record) -> Result<Option<Secret>, Trouble> {
    match look.about(KEY_FILE)? {
        None => return Ok(None),
        Some(_) if !record.has_key_at(KEY_FILE) => {
            return blocked(format!(
                "{KEY_FILE} is there, and setup did not write it. Move it away if nothing needs it"
            ));
        }
        Some(it) => {
            let owner = user(look, USER)?.map(|user| user.uid);
            if it.kind != Kind::File || it.mode & 0o077 != 0 || Some(it.uid) != owner {
                return blocked(format!(
                    "{KEY_FILE} is not as setup wrote it. The coordinator needs it as a file that \
                     belongs to {USER} and that nobody else can read. Remove it and run setup again"
                ));
            }
        }
    }
    read_key(look, KEY_FILE).map(Some)
}

/// Whether the coordinator's key is still as setup wrote it, by the file alone. What the
/// key can do is Vast's to say, and Vast is not asked. Setup is what writes it again: it
/// needs the key, and asks Vast what it can do.
fn still_there(look: &dyn Look) -> Result<Probe, Trouble> {
    let again = "Run `hostmux setup` again, with the key";
    let Some(it) = look.about(KEY_FILE)? else {
        return blocked(format!("{KEY_FILE} is not there. {again}"));
    };
    let owner = user(look, USER)?.map(|user| user.uid);
    if owner.is_none() && it.kind == Kind::File && it.mode & 0o077 == 0 {
        // Nobody else has seen it.
        return blocked(format!(
            "the user {USER}, whom {KEY_FILE} belongs to, is not there. `hostmux repair` makes the \
             user, and says then whether the file has to be written again"
        ));
    }
    if it.kind != Kind::File || it.mode & 0o077 != 0 || Some(it.uid) != owner {
        return blocked(format!(
            "{KEY_FILE} is not as setup wrote it, as a file that belongs to {USER} and that nobody \
             else can read. Others may have the key: make a new one, remove the file, and run \
             `hostmux setup` again with it"
        ));
    }
    read_key(look, KEY_FILE)?;
    Ok(Probe::Satisfied)
}

/// Reads a key's file. What it holds is in no message.
fn read_key(look: &dyn Look, path: &str) -> Result<Secret, Trouble> {
    let text = match look.find(path)? {
        Found::File(file) => String::from_utf8(file.bytes).unwrap_or_default(),
        _ => return blocked(NO_KEY_FILE),
    };
    Secret::new(&text)
        .map_err(|why| Trouble::Blocked(format!("the file with the coordinator's key: {why}")))
}

/// Whether the coordinator's own file says that it asked for a block on this machine
/// and did not see yet what became of it. An error if the file cannot be read.
fn has_asked(look: &dyn Look, machine: Option<u64>) -> Result<bool, String> {
    let read = |path: &str| match look.find(path) {
        Ok(Found::Nothing) => Ok(Value::Null),
        Ok(Found::File(file)) => serde_json::from_slice::<Value>(&file.bytes)
            .map_err(|_| format!("{path} cannot be understood")),
        Ok(_) => Err(format!("{path} is no plain file")),
        Err(error) => Err(format!("{path}: {error}")),
    };
    let settings = read(service::SETTINGS).unwrap_or_default();
    let directory = settings.get("state_directory").and_then(Value::as_str);
    let directory = directory.unwrap_or(service::STATE_DIRECTORY);
    let kept = read(&format!("{}/{PROOFS}", directory.trim_end_matches('/')))?;
    let is_here = kept.get("machine").and_then(Value::as_u64) == machine;
    let has_asked = kept.get("asked").is_some_and(|asked| !asked.is_null());
    Ok(is_here && has_asked)
}

/// What is wrong with the key that the coordinator is to have.
fn objection(report: KeyReport) -> Option<Trouble> {
    let wanted = PERMISSIONS.join(", ");
    let unknown = |what: &str| {
        Some(Trouble::Unknown(format!(
            "Vast did not say whether the coordinator's key can {what}, so setup does not take it. \
             Run this again, or make another key with {wanted} alone"
        )))
    };
    match (report.pricing, report.blocking) {
        (Verdict::Can, _) => Some(Trouble::Key(format!(
            "the coordinator's key can list, unlist and price machines, and the coordinator takes \
             no such key. Make one with {wanted} alone, and revoke this one"
        ))),
        (Verdict::Moved, _) | (Verdict::Cannot, Verdict::Moved) => {
            Some(Trouble::Unknown(MOVED.to_owned()))
        }
        (Verdict::Unknown, _) => unknown("list, unlist and price machines"),
        (Verdict::Cannot, Verdict::Unknown) => unknown("make and remove blocks"),
        (Verdict::Cannot, Verdict::Cannot) => Some(Trouble::Key(format!(
            "the coordinator's key lacks instance_write. Make one with {wanted}"
        ))),
        (Verdict::Cannot, Verdict::Can) => None,
    }
}

/// The values of a listing, as many of them as Vast shows. How much disk it offers as volumes
/// and the fewest GPUs that a renter can take are not among them.
fn shown_terms(shown: &Shown) -> Vec<Term> {
    let main = [
        (PRICE, shown.price),
        (MINIMUM_BID, shown.minimum_bid),
        (END_DATE, shown.ends),
    ];
    let others = ADVANCED.iter().map(|it| {
        let value = match it.name {
            "price_disk" => shown.disk_price,
            "price_inetu" => shown.upload_price,
            "price_inetd" => shown.download_price,
            "credit_discount_max" => shown.discount,
            _ => None,
        };
        ((it.name, it.says), value)
    });
    let all = main.into_iter().chain(others);
    all.filter_map(|((field, says), value)| {
        let value = value?;
        let says = match field == END_DATE.0 {
            true => format!("{says}: {}", moment(value)),
            false => says.to_owned(),
        };
        Some(Term {
            field: field.to_owned(),
            // Vast can give 0.9 as 0.8999999999999999.
            value: written((value * 1e6).round() / 1e6),
            says,
            from: "your listing, as Vast shows it".to_owned(),
        })
    })
    .collect()
}

/// Why an offer could go for want of disk once blocks have so many GPUs, if it could.
/// Whether Vast leaves such an offer out is not known.
fn short_of_disk(left: Option<f64>, gpus: usize) -> Option<String> {
    let needed = disk_beside_blocks(gpus);
    let has = match left {
        Some(left) if left >= needed as f64 => return None,
        Some(left) => format!("it has {left} GB of disk left"),
        None => "it does not say how much disk it has left".to_owned(),
    };
    Some(format!(
        "{has}, and blocks and a search can need {needed} GB"
    ))
}

/// A number as a person writes it.
fn written(value: f64) -> Value {
    // The numbers that both kinds hold exactly.
    match value.fract() == 0.0 && (0.0..9e15).contains(&value) {
        true => json!(value as u64),
        false => json!(value),
    }
}

fn moment(unix: f64) -> Timestamp {
    // Held to what a date can write. A negative number is 0.
    Timestamp::from_unix(unix as u64)
}

fn term<'a>(terms: &'a [Term], field: &str) -> Option<&'a Term> {
    terms.iter().find(|term| term.field == field)
}

/// Whether Vast shows a value as it is wanted. `None` if it does not show it.
fn is_shown_as_wanted(shown: &[Term], wanted: &[Term], field: &str) -> Option<bool> {
    let shown = term(shown, field)?.value.as_f64();
    let wanted = term(wanted, field).and_then(|wanted| wanted.value.as_f64());
    // A price has four digits after the point at the most, and a date is in whole seconds.
    let near = if field == END_DATE.0 { 0.5 } else { 0.000_05 };
    Some(match (shown, wanted) {
        (Some(one), Some(two)) => (one - two).abs() < near,
        _ => false,
    })
}

/// Whether Vast shows the price, the minimum bid and the end date, and each as it is wanted.
fn has_the_main_ones(shown: &[Term], wanted: &[Term]) -> bool {
    let mut main = [PRICE.0, MINIMUM_BID.0, END_DATE.0].into_iter();
    main.all(|field| is_shown_as_wanted(shown, wanted, field) == Some(true))
}

/// The other values that Vast shows and that are not as they are wanted, for the host.
fn others_that_differ(shown: &[Term], wanted: &[Term]) -> Vec<String> {
    let others = ADVANCED.iter().map(|it| it.name);
    let differ = others.filter(|name| is_shown_as_wanted(shown, wanted, name) == Some(false));
    let value = |terms: &[Term], name: &str| {
        term(terms, name).map_or_else(String::new, |term| term.value.to_string())
    };
    let differ = differ.map(|name| {
        let (is, should) = (value(shown, name), value(wanted, name));
        format!("{name} = {is} and not {should}")
    });
    differ.collect()
}

/// Whether Vast shows these values. One of the others that it does not show is no hindrance, and
/// nobody can tell what it is.
#[cfg(feature = "vast-listing")]
fn is_as_wanted(shown: &[Term], wanted: &[Term]) -> bool {
    has_the_main_ones(shown, wanted) && others_that_differ(shown, wanted).is_empty()
}

/// The names of the other values that Vast does not show.
fn not_shown(there: &[Term]) -> String {
    let names = ADVANCED.iter().map(|it| it.name);
    let names = names.filter(|name| term(there, name).is_none());
    let names: Vec<String> = names.map(|name| format!("`{name}`")).collect();
    names.join(", ")
}

/// How the listing that is there stands to the values that are wanted.
enum Fit {
    /// Nothing is to be sent.
    Same,
    /// The values that Vast shows are there. The others are not, or it cannot be told.
    ShownAlone,
    /// The same, because a run sent all of them or was about to, and saw no end of it.
    Unseen,
    /// Vast shows another price, minimum bid or end date, or lacks one of them.
    Other,
    /// It shows these three, and others of the rest, which are named.
    Differs(Vec<String>),
}

/// Compares them. What the values are that Vast does not show, only setup's record can say: they
/// are what was sent last, unless the host changed them since.
fn fit(machine: u64, there: &[Term], wanted: &[Term], choice: &Choice, record: &Record) -> Fit {
    if !has_the_main_ones(there, wanted) {
        return Fit::Other;
    }
    let differ = others_that_differ(there, wanted);
    if !differ.is_empty() {
        return Fit::Differs(differ);
    }
    if !cfg!(feature = "vast-listing") {
        // The host enters all of them, and there is no record of what they entered.
        return Fit::Same;
    }
    let mut rows = record.changes.iter().rev();
    let sent = rows.find_map(|row| match &row.change {
        Change::Listing(offer) if offer.marketplace == NAME && offer.machine == machine => {
            Some((offer, row.state))
        }
        _ => None,
    });
    let Some((sent, state)) = sent else {
        return match choice.advanced.is_empty() {
            true => Fit::Same,
            false => Fit::ShownAlone,
        };
    };
    let value = |terms: &[Term], name: &str| term(terms, name).map(|term| term.value.clone());
    let mut untold = ADVANCED.iter().filter(|it| term(there, it.name).is_none());
    let has_all = untold.all(|it| {
        let last = value(&sent.terms, it.name);
        last.is_some() && last == value(wanted, it.name)
    });
    // The values that Vast shows say nothing of the others: the host can have entered these in
    // Vast's console after a request that never arrived.
    match (state, has_all) {
        (State::Started, _) => Fit::Unseen,
        (State::Done, true) => Fit::Same,
        (State::Done, false) => Fit::ShownAlone,
    }
}

/// Dollars with two digits after the point, or more if there are more.
fn dollars(value: f64) -> String {
    let short = format!("{value:.2}");
    match short.parse() == Ok(value) {
        true => format!("${short}"),
        false => format!("${value}"),
    }
}

/// A listing in a few words. What Vast does not show is said too.
fn in_words(terms: &[Term]) -> String {
    let value = |name: &str| {
        let term = terms.iter().find(|term| term.field == name);
        term.and_then(|term| term.value.as_f64())
    };
    let price = value(PRICE.0).map(|it| format!("at {} for a GPU-hour", dollars(it)));
    let bid = value(MINIMUM_BID.0).map(|it| format!("with a minimum bid of {}", dollars(it)));
    let ends = value(END_DATE.0).map(|it| format!("until {}", moment(it)));
    let not_shown = |what: &str| format!("{what} not shown by Vast");
    [
        price.unwrap_or_else(|| not_shown("price")),
        bid.unwrap_or_else(|| not_shown("minimum bid")),
        ends.unwrap_or_else(|| not_shown("end date")),
    ]
    .join(", ")
}

fn step(
    id: &str,
    phase: Phase,
    says: &str,
    probe: impl Fn(&dyn Look, &Record) -> Result<Probe, Trouble> + 'static,
) -> Step {
    Step {
        id: id.to_owned(),
        marketplace: Some(NAME.to_owned()),
        phase,
        says: says.to_owned(),
        risks: Vec::new(),
        cannot_be_undone: None,
        listing: None,
        probe: Box::new(move |look, record| probe(look, record).unwrap_or_else(Probe::from)),
    }
}

/// Said if blocks may be left, and which machine they are on is not known.
fn unknown_before() -> Trouble {
    Trouble::Blocked(format!(
        "an earlier `remove` of Vast did not come to its end, and nothing says any more on which \
         machine there hostmux may have left blocks. Run `hostmux remove {NAME}` first, at a \
         terminal, and do what it says. It names what to look for on Vast"
    ))
}

/// The step that looks whether what the coordinator watches on Vast now is what the
/// answers say. Without it, its blocks on what it no longer watches would stay, and
/// nobody would be told.
fn machine_step(choice: Option<Choice>) -> Step {
    let says = match choice {
        Some(_) => "This machine is on Vast, and its number there is known",
        None => "The coordinator does not watch Vast, which is not chosen",
    };
    step(
        "vast-machine",
        Phase::PreFlight,
        says,
        move |look, record| {
            let first = "Run `hostmux uninstall` first, which names the blocks that hostmux may have \
                     left there, and then setup";
            // Who may not read the settings is told so at the step that writes them.
            let watched = match setting_now(look, record) {
                Ok(watched) => watched.map(|entry| entry.get("machine").and_then(Value::as_u64)),
                Err(_) if choice.is_none() => None,
                Err(error) => return Err(error),
            };
            let Some(choice) = &choice else {
                return match watched {
                    None => Ok(Probe::Satisfied),
                    Some(_) => blocked(format!(
                        "the coordinator watches Vast, and the answers leave it out. {first}"
                    )),
                };
            };
            let number = number(look, Some(choice))?;
            match watched {
                None => match record.left_on(NAME) {
                    Left::Nowhere => Ok(Probe::Satisfied),
                    Left::At(entry) => match entry.get("machine").and_then(Value::as_u64) {
                        Some(before) if before == number => Ok(Probe::Satisfied),
                        Some(before) => blocked(format!(
                            "hostmux may have left blocks on machine {before} on Vast, which the \
                             settings do not name any more, and this is machine {number}. Run \
                             `hostmux remove {NAME}` first, which ends them, or says what to look \
                             for on Vast if it cannot"
                        )),
                        None => Err(unknown_before()),
                    },
                    Left::Unknown => Err(unknown_before()),
                },
                Some(Some(watched)) if watched != number => blocked(format!(
                    "the coordinator watches machine {watched} on Vast, and this is machine {number}. \
                 {first}"
                )),
                Some(_) => Ok(Probe::Satisfied),
            }
        },
    )
}

impl VastRecipe {
    /// The recipe as a host's build has it.
    #[must_use]
    pub fn of_this_build() -> Self {
        Self::new(
            crate::adapter::vast::address(),
            Arc::new(SystemClock::default()),
            Pace::default(),
        )
    }

    /// The same for a double of Vast at another address, with a clock of a test's.
    #[must_use]
    pub fn new(address: &str, clock: Arc<dyn Clock>, pace: Pace) -> Self {
        Self {
            address: address.to_owned(),
            clock,
            pace,
            sessions: Arc::default(),
            hidden: Others::default(),
            fetched: install::Fetched::default(),
            #[cfg(feature = "vast-listing")]
            listers: Arc::default(),
        }
    }

    /// A key for Vast that knows of every other one.
    fn beside(&self, key: &Secret) -> Result<Key, Trouble> {
        self.hide(key);
        let key = Key::new(key.text()).map_err(Trouble::Blocked)?;
        Ok(key.beside(self.hidden.clone()))
    }

    fn hide(&self, key: &Secret) {
        let mut hidden = self.hidden.lock().unwrap_or_else(PoisonError::into_inner);
        if !hidden.iter().any(|it| it == key.text()) {
            hidden.push(key.text().to_owned());
        }
    }

    fn session(&self, machine: u64, key: &Secret) -> Result<Arc<Session>, Trouble> {
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        let mut known = sessions.iter();
        if let Some(known) = known.find(|it| it.machine == machine && it.key == *key) {
            return Ok(known.clone());
        }
        let vast = Vast::new(Parts {
            address: self.address.clone(),
            machine_id: machine,
            key: self.beside(key)?,
            machine: Arc::new(NoMachine),
            clock: self.clock.clone(),
            pace: self.pace,
            proofs: None,
        });
        let session = Arc::new(Session {
            machine,
            key: key.clone(),
            vast: vast.map_err(Trouble::Unknown)?,
            is_good: Mutex::default(),
        });
        sessions.push(session.clone());
        Ok(session)
    }

    /// A session with a key that can do what the coordinator needs and no more.
    fn checked(
        &self,
        look: &dyn Look,
        machine: u64,
        key: &Secret,
    ) -> Result<Arc<Session>, Trouble> {
        let session = self.session(machine, key)?;
        let mut is_good = session
            .is_good
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !*is_good {
            let report = session.vast.check_key()?;
            if let Some(trouble) = objection(report) {
                return Err(trouble);
            }
            let (there, here) = (session.vast.shown()?.gpus, look.gpus()?.len());
            if there != here {
                return blocked(format!(
                    "Vast counts {there} GPUs on machine {machine}, and the driver here {here}. \
                     Look whether {machine} is this machine, in {MACHINES}"
                ));
            }
            *is_good = true;
        }
        drop(is_good);
        Ok(session)
    }

    /// The coordinator's key for this run: setup's own, or else the one that the
    /// host gave.
    fn key(&self, at: At<'_>, record: &Record) -> Result<Option<Secret>, Trouble> {
        at.keys.values().for_each(|key| self.hide(key));
        let given = at.keys.get(&(NAME.to_owned(), COORDINATOR.to_owned()));
        Ok(key_there(at.look, record)?.or_else(|| given.cloned()))
    }

    /// Whether the coordinator's key is there or can be written.
    fn probe_key(&self, choice: &Choice, at: At<'_>, record: &Record) -> Result<Probe, Trouble> {
        let machine = number(at.look, Some(choice))?;
        let is_there = key_there(at.look, record)?.is_some();
        if let Some(key) = self.key(at, record)? {
            self.checked(at.look, machine, &key)
                .map_err(|trouble| match trouble {
                    Trouble::Key(why) if is_there => Trouble::Key(format!(
                        "{why}. Then remove {KEY_FILE} and run setup again with the new key"
                    )),
                    other => other,
                })?;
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

    /// The listing that is there, as Vast shows it, and the session it was read in.
    fn listed(
        &self,
        choice: &Choice,
        at: At<'_>,
        record: &Record,
    ) -> Result<(u64, Option<Vec<Term>>), Trouble> {
        let machine = number(at.look, Some(choice))?;
        let Some(key) = self.key(at, record)? else {
            return Err(Trouble::Unknown(
                "whether Vast lists this machine cannot be read without the coordinator's key"
                    .to_owned(),
            ));
        };
        let shown = self.checked(at.look, machine, &key)?.vast.shown()?;
        Ok((machine, shown.is_listed.then(|| shown_terms(&shown))))
    }

    /// Whether the listing is as the host wants it, and otherwise what is sent.
    fn probe_listing(
        &self,
        choices: &Choices,
        at: At<'_>,
        record: &Record,
    ) -> Result<Probe, Trouble> {
        let choice = choices.chosen.get(NAME).cloned().unwrap_or_default();
        let wanted = match choice.listing {
            Some(listing) if listing.has_values() => {
                Some(self.terms(choices, at.look).map_err(Trouble::Blocked)?)
            }
            _ => None,
        };
        let (machine, there) = self.listed(&choice, at, record)?;
        let (wanted, there) = match (choice.listing, wanted, there) {
            (Some(ListingChoice::Keep), _, Some(_)) => return Ok(Probe::Satisfied),
            (Some(ListingChoice::Keep), _, None) => {
                return blocked(
                    "Vast does not list this machine, so there is no listing to keep. The other \
                     answers are `create` and `later`",
                );
            }
            (Some(make), Some(wanted), Some(there)) => {
                match (fit(machine, &there, &wanted, &choice, record), make) {
                    (Fit::Same, _) => return Ok(Probe::Satisfied),
                    (Fit::ShownAlone, ListingChoice::Create) => {
                        return blocked(format!(
                            "Vast lists this machine already, with your price, minimum bid and end \
                             date, and does not show {} to hostmux. By hostmux's record it does not \
                             have the other values that you want, or that cannot be told. `keep` \
                             leaves it as it is, and `change` sends all of your values",
                            not_shown(&there)
                        ));
                    }
                    (Fit::Differs(differ), ListingChoice::Create) => {
                        return blocked(format!(
                            "Vast lists this machine already, with your price, minimum bid and end \
                             date, and with other values besides: {}. `keep` leaves it as it is, \
                             and `change` {CHANGE}",
                            differ.join(", ")
                        ));
                    }
                    (Fit::Unseen, ListingChoice::Create) => {
                        return blocked(format!(
                            "Vast lists this machine, with your price, minimum bid and end date. An \
                             earlier run sent this listing or was about to, and did not see what \
                             became of it. So whether it has your other values is not known: Vast \
                             does not show {} to hostmux. Look at the listing in {MACHINES}. If it \
                             is as you want it, `keep` leaves it. If not, or to be sure, `change` \
                             sends all of your values again",
                            not_shown(&there)
                        ));
                    }
                    (
                        Fit::ShownAlone | Fit::Unseen | Fit::Other | Fit::Differs(_),
                        ListingChoice::Change,
                    ) => (wanted, Some(there)),
                    _ => {
                        return blocked(format!(
                            "Vast lists this machine already, {}. `keep` leaves it as it is, and `change` \
                             {CHANGE}",
                            in_words(&there)
                        ));
                    }
                }
            }
            (Some(ListingChoice::Change), _, None) => {
                return blocked(format!(
                    "Vast does not list this machine, so there is no listing to change. `create` {}",
                    match self.can_list() {
                        true => "makes one",
                        false => "lists the values of a new one, for you to enter",
                    }
                ));
            }
            (_, Some(wanted), there) => (wanted, there),
            (_, None, _) => return Ok(Probe::Satisfied),
        };
        self.offer(machine, there, wanted, at)
    }

    /// The listing to send, if the setup key can send it.
    #[cfg(feature = "vast-listing")]
    fn offer(
        &self,
        machine: u64,
        was: Option<Vec<Term>>,
        terms: Vec<Term>,
        at: At<'_>,
    ) -> Result<Probe, Trouble> {
        let Some(lister) = self.lister(machine, at)? else {
            // It is asked for once Vast shows that something is to be sent.
            return Err(Trouble::Unknown(
                "Vast did not answer when setup looked whether it needs the key `setup`, and shows \
                 now that it does. Run this again"
                    .to_owned(),
            ));
        };
        match lister.can_list()? {
            Verdict::Can => {}
            Verdict::Cannot => {
                return blocked(
                    "the key `setup` lacks machine_write, so it cannot list the machine. Make one \
                     that has it, and nothing else",
                );
            }
            Verdict::Moved => return Err(Trouble::Unknown(MOVED.to_owned())),
            Verdict::Unknown => {
                return Err(Trouble::Unknown(
                    "Vast did not say whether the key `setup` can list the machine. It may be a wrong or \
                     revoked key. If it is neither, run this again"
                        .to_owned(),
                ));
            }
        }
        Ok(Probe::Needed(vec![Change::Listing(Offer {
            marketplace: NAME.to_owned(),
            title: TITLE.to_owned(),
            machine,
            was,
            terms,
        })]))
    }

    #[cfg(not(feature = "vast-listing"))]
    #[expect(clippy::unused_self, reason = "the other build uses it")]
    fn offer(
        &self,
        _: u64,
        _: Option<Vec<Term>>,
        _: Vec<Term>,
        _: At<'_>,
    ) -> Result<Probe, Trouble> {
        Ok(Probe::Satisfied)
    }

    #[cfg(feature = "vast-listing")]
    fn lister(&self, machine: u64, at: At<'_>) -> Result<Option<Arc<Lister>>, Trouble> {
        let Some(key) = at.keys.get(&(NAME.to_owned(), SETUP.to_owned())) else {
            return Ok(None);
        };
        let mut listers = self.listers.lock().unwrap_or_else(PoisonError::into_inner);
        let mut known = listers.iter();
        if let Some((.., known)) = known.find(|(of, with, _)| *of == machine && with == key) {
            return Ok(Some(known.clone()));
        }
        let lister = Lister::new(
            &self.address,
            machine,
            self.beside(key)?,
            self.clock.clone(),
            self.pace,
        );
        let lister = Arc::new(lister.map_err(Trouble::Unknown)?);
        listers.push((machine, key.clone(), lister.clone()));
        Ok(Some(lister))
    }

    /// The session that the coordinator's settings describe.
    fn session_of(&self, setting: &Value, look: &dyn Look) -> Result<Arc<Session>, Trouble> {
        let machine = setting.get("machine").and_then(Value::as_u64);
        let file = setting.get("key_file").and_then(Value::as_str);
        let (Some(machine), Some(file)) = (machine, file) else {
            return blocked(NOT_IN_SETTINGS);
        };
        self.session(machine, &read_key(look, file)?)
    }

    /// Reads what a renter would find. A listing that was just made shows no offer
    /// for some seconds, so it is looked for a few times.
    fn answer(&self, setting: &Value, look: &dyn Look) -> Result<Answer, Trouble> {
        let session = self.session_of(setting, look).map_err(with_way_on)?;
        let shown = session.vast.shown()?;
        let mut answer = Answer {
            name: NAME.to_owned(),
            title: TITLE.to_owned(),
            state: Standing::NeedsAttention,
            says: String::new(),
            listed: Some(shown.is_listed),
            terms: match shown.is_listed {
                true => shown_terms(&shown),
                false => Vec::new(),
            },
            waits: Vec::new(),
            notes: Vec::new(),
        };
        let wait = |what: String, who: &str| Wait {
            what,
            who: who.to_owned(),
        };
        if let Some(error) = &shown.error {
            answer.waits.push(wait(
                format!("Vast shows an error on the machine: \"{error}\""),
                "you",
            ));
        }
        if !shown.is_listed {
            answer.says = "Vast does not list this machine, so nobody can rent it there".to_owned();
            answer
                .waits
                .push(wait(format!("List it in {MACHINES}"), "you"));
            return Ok(answer);
        }
        // Before anything is counted with it.
        let count = shown.gpus;
        match look.gpus().map(|gpus| gpus.len()) {
            Ok(here) if here == count && count > 0 => {}
            Ok(here) => answer.waits.push(wait(
                format!(
                    "Vast counts {count} GPUs on this machine, and the driver here {here}. Look at \
                     the machine in {MACHINES}, and whether every GPU works"
                ),
                "you",
            )),
            Err(error) => {
                let what = format!("The GPUs of this machine cannot be read here: {error}");
                answer.waits.push(wait(what, "you"));
            }
        }
        for ((_, what), value) in [(PRICE, shown.price), (MINIMUM_BID, shown.minimum_bid)] {
            if value.is_none() {
                answer.notes.push(format!("Not shown by Vast: {what}"));
            }
        }
        if shown.ends.is_none() {
            answer.notes.push(
                "Vast shows no end date for the listing. One that was made without it stays open \
                 until you end it (https://docs.vast.ai/host/hosting-overview)"
                    .to_owned(),
            );
        }
        let now = self.clock.now();
        if let Some(ends) = shown.ends.filter(|ends| moment(*ends) <= now) {
            let what = format!(
                "The offer ended at {}. Give it a later end in {MACHINES}",
                moment(ends)
            );
            answer.waits.push(wait(what, "you"));
        }
        let (settle, poll) = session.vast.lag();
        let until = self.clock.elapsed() + settle;
        let owned = loop {
            let owned = session.vast.owned()?;
            let is_taken = (owned.rented + owned.blocked).saturating_add(owned.own) >= count;
            if owned.offer.is_some()
                || is_taken
                || !answer.waits.is_empty()
                || self.clock.elapsed() + poll >= until
            {
                break owned;
            }
            self.clock.sleep(poll);
        };
        answer.says = match owned.offer {
            Some((gpus, _)) => {
                format!("A renter on Vast can rent {gpus} of its {count} GPUs now")
            }
            None if owned.rented + owned.blocked >= count => format!(
                "Nobody can rent a GPU of it on Vast until one is free: of {count}, renters on \
                 Vast have {}, and hostmux blocks {} for another marketplace",
                owned.rented, owned.blocked
            ),
            None => "Vast lists this machine and offers no GPU of it".to_owned(),
        };
        if let Some((gpus, Some(price))) = owned.offer {
            answer.notes.push(format!(
                "Vast asks a renter {} an hour for its offer of {gpus} of the GPUs. That is Vast's \
                 price to them, and yours is what you are paid",
                dollars((price * 1e6).round() / 1e6)
            ));
        }
        if !owned.others.is_empty() {
            let numbers: Vec<String> = owned.others.iter().map(u64::to_string).collect();
            answer.notes.push(format!(
                "Your own instances {} are on this machine. While one runs, hostmux gives no GPU \
                 to another marketplace that needs a block here. You end them in {INSTANCES}",
                numbers.join(", ")
            ));
        }
        let taken = owned.rented + owned.blocked;
        if owned.offer.is_none() && taken < count && answer.waits.is_empty() {
            answer.waits.push(match taken.saturating_add(owned.own) >= count {
                true => wait(
                    format!(
                        "Your own instances on this machine have every GPU that no renter and no \
                         block has. End them in {INSTANCES} to rent the GPUs out"
                    ),
                    "you",
                ),
                false => wait(
                "Vast has not put the machine on offer. A new listing can take a while to show. If \
                 this stays, look at the machine's card in its console"
                    .to_owned(),
                TITLE,
            )});
        }
        if let Some(verification) = &shown.verification {
            answer.notes.push(format!(
                "Vast shows its verification as \"{verification}\". Vast alone decides that, by \
                 itself (https://docs.vast.ai/host/understanding-verification)"
            ));
        }
        if answer.waits.is_empty() {
            answer.state = Standing::Ready;
        }
        Ok(answer)
    }
}

/// A value that was not asked for, and where it comes from.
fn fixed(field: &str, value: Value, says: &str, from: &str) -> Term {
    Term {
        field: field.to_owned(),
        value,
        says: says.to_owned(),
        from: from.to_owned(),
    }
}

impl Recipe for VastRecipe {
    fn marketplace(&self) -> Option<&str> {
        Some(NAME)
    }

    fn steps(&self, choices: &Choices, at: At<'_>) -> Vec<Step> {
        let choice = choices.chosen.get(NAME).cloned().unwrap_or_default();
        let listing = choice.listing;
        let given_more = !choice.advanced.is_empty();
        let mut steps = vec![machine_step(Some(choice.clone()))];
        steps.push(step(
            "vast-self-test",
            Phase::PreFlight,
            "Vast's self-test, which lists this machine and ends the listing again, does not run",
            |look, _| match install::self_test(look)? {
                Some(number) => blocked(install::says_it_tests(&number)),
                None => Ok(Probe::Satisfied),
            },
        ));
        let (recipe, keys) = (self.clone(), at.keys.clone());
        steps.push(step(
            "vast-key",
            Phase::Connect,
            "Keep Vast's key for the coordinator. Vast is asked first what the key can do, and one \
             that can list or price is refused",
            move |look, record| recipe.probe_key(&choice, At { look, keys: &keys }, record),
        ));
        let says = match listing {
            None | Some(ListingChoice::Later) => return steps,
            Some(ListingChoice::Keep) => "Vast lists this machine already, and that stays as it is",
            Some(_) if !self.can_list() => {
                "The values of the listing on Vast are complete. You enter them yourself"
            }
            Some(ListingChoice::Create) => "List this machine on Vast",
            Some(ListingChoice::Change) => {
                "Give your listing on Vast new values. The ones that are there now are lost"
            }
        };
        let nothing = match given_more {
            true => NOTHING_SENT_AGAIN,
            false => NOTHING_SENT,
        };
        let says = match listing {
            Some(ListingChoice::Change) if self.can_list() => {
                format!("{says}. {nothing}. {ON_CHANGE}")
            }
            Some(ListingChoice::Create) if self.can_list() => format!("{says}. {nothing}"),
            _ => says.to_owned(),
        };
        let (recipe, keys, choices) = (self.clone(), at.keys.clone(), choices.clone());
        let mut list = step("vast-listing", Phase::List, &says, move |look, record| {
            recipe.probe_listing(&choices, At { look, keys: &keys }, record)
        });
        if listing.is_some_and(ListingChoice::has_values) && self.can_list() {
            list.cannot_be_undone = Some(format!(
                "hostmux ends no listing. You do, in {MACHINES}, and a renter who is there by then \
                 stays until their contract ends"
            ));
        }
        steps.push(list);
        steps
    }

    fn install(&self, choices: &Choices, at: At<'_>) -> Option<Install> {
        let choice = choices.chosen.get(NAME);
        Some(install::install(
            &self.fetched,
            &self.address,
            choice,
            at.look,
        ))
    }

    fn asks_for_ports(&self, look: &dyn Look) -> Option<String> {
        // One that failed is run again.
        let is_begun = Record::read(look).is_ok_and(|record| is_begun(&record, install::STEP));
        install::is_due(look, is_begun)
            .then(|| install::asks_for_ports(look.gpus().map_or(1, |gpus| gpus.len())))
    }

    fn installers_key(&self) -> Option<&'static str> {
        Some(install::COMMAND)
    }

    fn installer(&self) -> Result<Vec<u8>, String> {
        install::program(&self.fetched, &self.address)
    }

    fn plan_anew(&self) {
        install::forget(&self.fetched);
    }

    fn key_from(&self, name: &str, text: &str) -> Result<Secret, String> {
        match name {
            install::COMMAND => install::key_of(text),
            _ => Secret::new(text).map_err(str::to_owned),
        }
    }

    fn kept(&self) -> Vec<Kept> {
        vec![Kept {
            step: "vast-key",
            phase: Phase::Connect,
            says: "Keep Vast's key for the coordinator",
            fix: SETUP_AGAIN,
            probe: |look, _| still_there(look).unwrap_or_else(Into::into),
        }]
    }

    fn can_be_watched(&self, options: &Options, read: ReadsKey<'_>) -> Option<Result<(), String>> {
        Some(crate::adapter::vast::Vast::check_options(options, read))
    }

    fn setting(&self, choices: &Choices, at: At<'_>) -> Option<Setting> {
        // Without a number, a step says so and nothing is written.
        let machine = number(at.look, choices.chosen.get(NAME)).ok()?;
        #[allow(unused_mut)]
        let mut entry = json!({
            "marketplace": NAME,
            "machine": machine,
            "key_file": KEY_FILE,
        });
        // The answers do not say it, and a setup that runs again must not turn it off.
        #[cfg(feature = "usage")]
        if reads_earnings(at.look) {
            entry["earnings"] = json!(true);
        }
        Some(Setting::Watched(entry))
    }

    #[cfg(feature = "usage")]
    fn earnings(&self) -> Option<ReadsEarnings> {
        Some(ReadsEarnings {
            says: "The coordinator then asks Vast, at most once an hour, what this machine earned on \
                   each day and what Vast owes the account. The figures stay on this machine, and \
                   nobody but root is shown them. It never asks for a payout.",
            key: "Its key needs the permission billing_read for that, which also lets it read the \
                  account's invoices and balance. A key made without it goes on working for \
                  everything else. To give it one, make a new key on Vast with machine_read, \
                  instance_read, instance_write, misc and billing_read, remove \
                  /etc/hostmux/vast.key, and run `hostmux setup` again.",
            pays: "Vast makes an invoice each Friday once your account has at least 20 USD, and pays \
                   it on the Friday after that through Wise, PayPal or Stripe. What is less waits \
                   for the next Friday: https://docs.vast.ai/host/payment",
        })
    }

    fn left_aside(&self, look: &dyn Look) -> Option<String> {
        install::left_aside(look)
    }

    fn steps_without(&self) -> Vec<Step> {
        vec![machine_step(None)]
    }

    fn wants(&self, choices: &Choices, record: &Record, at: At<'_>) -> Option<&'static str> {
        let choice = choices.chosen.get(NAME)?;
        let has = |key: &str| at.keys.contains_key(&(NAME.to_owned(), key.to_owned()));
        // What is in the way is the plan's to say.
        number(at.look, Some(choice)).ok()?;
        if key_there(at.look, record).ok()?.is_none() && !has(COORDINATOR) {
            return Some(COORDINATOR);
        }
        let is_to_send = match choice.listing? {
            _ if !self.can_list() || has(SETUP) => false,
            ListingChoice::Create => self
                .listed(choice, at, record)
                .is_ok_and(|it| it.1.is_none()),
            // Nothing is sent if the values are the ones that are there.
            ListingChoice::Change => self.terms(choices, at.look).is_ok_and(|wanted| {
                let there = self.listed(choice, at, record).ok();
                let there = there.and_then(|(machine, there)| Some((machine, there?)));
                there.is_some_and(|(machine, there)| {
                    !matches!(fit(machine, &there, &wanted, choice, record), Fit::Same)
                })
            }),
            ListingChoice::Keep | ListingChoice::Later => false,
        };
        is_to_send.then_some(SETUP)
    }

    fn asks_for_number(&self, look: &dyn Look) -> bool {
        matches!(look.about(SOFTWARE), Ok(Some(_)))
            && matches!(look.find(NUMBER_FILE), Ok(Found::Nothing))
    }

    fn existing(&self, choice: &Choice, at: At<'_>) -> Option<Existing> {
        let record = match Record::read(at.look) {
            Ok(record) => record,
            Err(error) => return Some(Err(error.to_string())),
        };
        let listed = self.listed(choice, at, &record);
        let listed = listed.map(|(_, terms)| {
            terms.map(|terms| format!("{TITLE} lists this machine now, {}", in_words(&terms)))
        });
        Some(listed.map_err(Trouble::why))
    }

    fn can_list(&self) -> bool {
        cfg!(feature = "vast-listing")
    }

    fn advanced(&self) -> &'static [Advanced] {
        ADVANCED
    }

    fn terms(&self, choices: &Choices, look: &dyn Look) -> Result<Vec<Term>, String> {
        let choice = choices.chosen.get(NAME).cloned().unwrap_or_default();
        let gpus = look.gpus().map_err(|error| error.0)?;
        let models: BTreeSet<&str> = gpus.iter().map(|gpu| gpu.name.as_str()).collect();
        let model = match models.first() {
            Some(model) if models.len() == 1 => *model,
            _ => {
                return Err(
                    "this machine has GPUs of several models, and a listing on Vast has \
                            one price for all of them. List it yourself, and answer `keep` or \
                            `later`"
                        .to_owned(),
                );
            }
        };
        let lacks = |what: &str| format!("the answers do not say {what}");
        let number = |text: &String| text.parse::<f64>().ok().map(written);
        let price = choices.prices.get(model).and_then(number);
        let price = price.ok_or_else(|| lacks(&format!("the price of a {model}")))?;
        let is_above = |bid: &Value| bid.as_f64() > price.as_f64();
        let bid = choice.commitments.get("minimum_bid");
        let bid = bid.and_then(number);
        let bid = bid.ok_or_else(|| lacks("the minimum bid"))?;
        let day = choice.commitments.get("end_date");
        let day = day.ok_or_else(|| lacks("the end date"))?;
        let ends = Timestamp::try_from(format!("{day}T00:00:00Z"));
        let ends = ends.map_err(|error| error.to_string())?;
        if ends <= self.clock.now() {
            return Err(format!("the end date {day} is not in the future"));
        }
        let yours = "you";
        let bid_says = match is_above(&bid) {
            true => format!("{}. It is above your price on demand", MINIMUM_BID.1),
            false => MINIMUM_BID.1.to_owned(),
        };
        let mut terms = vec![
            fixed(PRICE.0, price, PRICE.1, yours),
            fixed(MINIMUM_BID.0, bid, &bid_says, yours),
            fixed(
                END_DATE.0,
                json!(ends.unix()),
                &format!("{}: {ends}, the start of the day that you gave", END_DATE.1),
                yours,
            ),
            fixed(
                "min_chunk",
                json!(1),
                "the fewest GPUs that a renter can take",
                "Vast's default (https://docs.vast.ai/api-reference/machines/list-machine)",
            ),
        ];
        terms.extend(ADVANCED.iter().map(|it| {
            let usual = written(it.usual);
            let given = choice.advanced.get(it.name);
            match given.map(|text| written(text.parse().unwrap_or(it.usual))) {
                None => fixed(it.name, usual, it.says, it.from),
                Some(given) if given == usual => fixed(it.name, given, it.says, yours),
                Some(given) => {
                    let says = format!("{}. {}", it.says, it.otherwise);
                    fixed(it.name, given, &says, yours)
                }
            }
        }));
        Ok(terms)
    }

    #[cfg(feature = "vast-listing")]
    fn list(
        &self,
        offer: &Offer,
        at: At<'_>,
        may_send: &dyn Fn() -> Result<(), NotMade>,
    ) -> Result<Vec<String>, NotMade> {
        let refused = |trouble: Trouble| NotMade::Refused(trouble.why());
        let record = Record::read(at.look).map_err(|error| NotMade::Refused(error.to_string()))?;
        let lacks = || NotMade::Refused("a key is not at hand".to_owned());
        let key = self.key(at, &record).map_err(refused)?.ok_or_else(lacks)?;
        let session = self
            .checked(at.look, offer.machine, &key)
            .map_err(refused)?;
        let lister = self
            .lister(offer.machine, at)
            .map_err(refused)?
            .ok_or_else(lacks)?;
        // Once more, right before it is sent.
        let shown = session
            .vast
            .shown()
            .map_err(|error| refused(error.into()))?;
        if shown.is_listed.then(|| shown_terms(&shown)) != offer.was {
            return Err(NotMade::Refused(
                "the listing on Vast is another one than the plan shows. Nothing was sent"
                    .to_owned(),
            ));
        }
        may_send()?;
        let sent = lister.list(&offer.terms);
        if let Err(refused @ NotMade::Refused(_)) = sent {
            return Err(refused);
        }
        // If only others change than those that Vast shows, its answer is all there is.
        let was = offer.was.as_ref();
        let shows_nothing_new = was.is_some_and(|was| is_as_wanted(was, &offer.terms));
        if let (true, Err(NotMade::Unclear(why))) = (shows_nothing_new, &sent) {
            return Err(NotMade::Unclear(format!(
                "{why}. Vast does not show the values that were to change, so whether it took them \
                 cannot be told. They were sent once and are not sent again by themselves. A later \
                 run of setup sends them again"
            )));
        }
        let until = self.clock.elapsed() + LISTING_IS_LATE;
        loop {
            let shown = session.vast.shown().ok();
            let shown = shown.filter(|shown| shown.is_listed);
            let shown = shown.map(|shown| shown_terms(&shown)).unwrap_or_default();
            if is_as_wanted(&shown, &offer.terms) {
                break;
            }
            if self.clock.elapsed() + self.pace.poll >= until {
                let differ = others_that_differ(&shown, &offer.terms);
                let said = match sent {
                    Ok(_) if has_the_main_ones(&shown, &offer.terms) => format!(
                        "Vast said that it took the values, and shows {}",
                        differ.join(", ")
                    ),
                    Ok(_) => "Vast said that it made the listing, and does not show it".to_owned(),
                    Err(NotMade::Unclear(why) | NotMade::Refused(why)) => why,
                };
                return Err(NotMade::Unclear(format!(
                    "{said}. It was sent once and is not sent again by itself. Look at the machine \
                     in {MACHINES}. A later run of setup looks first what is there"
                )));
            }
            self.clock.sleep(self.pace.poll);
        }
        Ok(match sent {
            Ok(Some(extended @ 1..)) => vec![format!(
                "Vast shows the listing. It says that it extended {extended} contracts of renters \
                 who are there to the new end date"
            )],
            Ok(_) if shows_nothing_new => {
                vec![
                    "Vast said that it took the values, and does not show those that changed"
                        .to_owned(),
                ]
            }
            Ok(_) => vec!["Vast shows the listing".to_owned()],
            Err(_) => vec![
                "Vast did not answer clearly, and shows the listing. How many renters' contracts \
                 it extended is not known"
                    .to_owned(),
            ],
        })
    }

    fn verify(&self, setting: &Value, look: &dyn Look) -> Option<Answer> {
        Some(self.answer(setting, look).unwrap_or_else(|trouble| {
            let (state, says, waits) = match trouble {
                Trouble::Blocked(what) | Trouble::Key(what) => (
                    Standing::NeedsAttention,
                    "Whether a renter on Vast can rent this machine cannot be read with this key",
                    vec![Wait {
                        what,
                        who: "you".to_owned(),
                    }],
                ),
                Trouble::Unknown(why) => {
                    return Answer {
                        name: NAME.to_owned(),
                        title: TITLE.to_owned(),
                        state: Standing::Failed,
                        says: format!(
                            "Whether a renter on Vast can rent this machine cannot be told: {why}"
                        ),
                        listed: None,
                        terms: Vec::new(),
                        waits: Vec::new(),
                        notes: Vec::new(),
                    };
                }
            };
            Answer {
                name: NAME.to_owned(),
                title: TITLE.to_owned(),
                state,
                says: says.to_owned(),
                listed: None,
                terms: Vec::new(),
                waits,
                notes: Vec::new(),
            }
        }))
    }

    fn is_blocked_whole(&self) -> bool {
        true
    }

    fn beside_its_name(&self) -> Option<&str> {
        Some(
            "hostmux can only block all of it there: while someone else has a GPU, nobody can rent \
             the others on Vast",
        )
    }

    fn offers(&self, setting: &Value, look: &dyn Look) -> Option<Result<Offers, String>> {
        let read = || -> Result<Offers, Trouble> {
            let session = self.session_of(setting, look)?;
            let shown = session.vast.shown()?;
            let owned = session.vast.owned()?;
            // Vast's words on the machine's state are no term of the listing.
            let terms = (shown.price, shown.minimum_bid, shown.ends);
            let mut who = owned.who;
            who.push(format!("{terms:?}"));
            let free = shown.gpus.saturating_sub(owned.rented);
            Ok(Offers {
                is_listed: shown.is_listed,
                gpus: shown.gpus,
                offered: owned.sizes,
                rented: owned.firm,
                displaceable: owned.rented - owned.firm,
                blocked: owned.blocked,
                blocks: owned.blocks.len(),
                own: owned.own,
                renters: owned.renters,
                short_of: short_of_disk(owned.disk_left, free),
                who,
            })
        };
        Some(read().map_err(Trouble::why))
    }

    fn end_blocks(&self, setting: &Value, look: &dyn Look) -> Result<(), String> {
        let end = || -> Result<(), Trouble> {
            let session = self.session_of(setting, look)?;
            let (reading, containers) = look.on_gpus()?;
            let vast = Vast::new(Parts {
                address: self.address.clone(),
                machine_id: session.machine,
                key: self.beside(&session.key)?,
                machine: Arc::new(AsRead(reading, containers)),
                clock: self.clock.clone(),
                pace: self.pace,
                proofs: None,
            });
            Ok(vast.map_err(Trouble::Unknown)?.end_blocks()?)
        };
        end().map_err(Trouble::why)
    }

    fn leftover(
        &self,
        setting: &Value,
        look: &dyn Look,
        is_after: bool,
    ) -> Result<Vec<String>, String> {
        let machine = setting.get("machine").and_then(Value::as_u64);
        let label = machine.map_or("hostmux-".to_owned(), |machine| {
            format!("hostmux-{machine}")
        });
        let destroy = format!(
            "Once no other marketplace's renter has a GPU here, destroy them in {INSTANCES}. Until \
             then Vast can rent out no GPU that they have"
        );
        let blocks = self.session_of(setting, look).and_then(|session| {
            if is_after {
                // One that the coordinator asked for last shows after a while.
                self.clock.sleep(session.vast.lag().0);
            }
            Ok(session.vast.blocks()?)
        });
        match blocks {
            Ok(blocks) => {
                let mut found = Vec::new();
                if !blocks.is_empty() {
                    let numbers: Vec<String> = blocks.iter().map(u64::to_string).collect();
                    found.push(format!(
                        "On Vast, blocks that hostmux made are still there: your instances {}, \
                         whose label begins with {label}. {destroy}",
                        numbers.join(", ")
                    ));
                }
                // While it runs, it is the coordinator that waits for this one.
                let asked = if is_after {
                    has_asked(look, machine)
                } else {
                    Ok(false)
                };
                let look_for = format!(
                    "Look for instances of yours whose label begins with {label}. {destroy}"
                );
                match (asked, blocks.is_empty()) {
                    (Ok(false), _) => {}
                    (Ok(true), true) => found.push(format!(
                        "The coordinator asked Vast for a block, and Vast shows none. It may show \
                         later, or the key lacks instance_read, without which Vast shows none at \
                         all. {look_for}"
                    )),
                    (Ok(true), false) => found.push(format!(
                        "The coordinator asked Vast for a block and did not see what became of it. \
                         It may be one of those that are named, or show later. {look_for}"
                    )),
                    (Err(why), _) => found.push(format!(
                        "Whether the coordinator asked Vast for a block that does not show yet \
                         cannot be told: {why}. {look_for}"
                    )),
                }
                Ok(found)
            }
            Err(trouble) => Err(format!(
                "Whether blocks that hostmux made are still on Vast cannot be told: {}. Look for \
                 instances of yours whose label begins with {label}. {destroy}",
                trouble.why()
            )),
        }
    }
}
