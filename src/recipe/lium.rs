//! Lium's recipe: the coordinator's key, the price, and whether a renter can rent the machine.
//!
//! Lium's own installer registers the node and puts it on offer in the same run. hostmux registers
//! nothing, so it does not run it, and the host does.
//!
//! What it takes for granted about Lium is in `docs/marketplaces/lium.md`, each with whether Lium
//! says it.

use std::sync::{Arc, Mutex, PoisonError};

use serde_json::{Value, json};

#[cfg(feature = "usage")]
use super::ReadsEarnings;
use super::watched::{
    self, NoMachine, Trouble, blocked, kept_at, key_there, read_key, setting_now, step,
    still_there, with_way_on,
};
use super::{
    Answer, At, Choice, Choices, Existing, Kept, ListingChoice, Offers, Options, ReadsKey, Recipe,
    SETUP_AGAIN, Setting, Standing, Wait,
};
use crate::adapter::AdapterError;
use crate::adapter::lium::{
    IDLE_JOB, LEAST, Limits, Lium, Look as Seen, NAME, NO_SUCH_NODE, NODES, NOTE, Note, Others,
    Pace, Parts, Pass, State as Stage, addresses, is_same_price,
};
use crate::clock::{Clock, SystemClock};
use crate::engine::change::{Change, NAME as USER};
use crate::engine::host::{Found, Look};
use crate::engine::listing::{NotMade, Offer, Term};
use crate::engine::record::{Record, State};
use crate::engine::{Phase, Probe, Step};
use crate::names::{GpuId, MachineId, MachineKind, NodeId};
use crate::secret::Secret;

/// Where the coordinator's key is kept, with the day on which it ends.
pub const KEY_FILE: &str = "/etc/hostmux/lium.key";
/// The name of that key in the answers file.
const COORDINATOR: &str = "coordinator";
/// The name people know.
const TITLE: &str = "Lium";
/// Said if the coordinator's settings do not say whom to ask, and about what.
const NOT_IN_SETTINGS: &str = "the coordinator's settings do not give Lium's ID for this node and \
                               the file with the key";

/// The price, by Lium's name.
const PRICE: &str = "price_per_gpu";
/// Whoever rents keeps the price that they have.
const LATER: &str = "apply_after_current_rental";
/// The tier whose nodes have no least price of their model's.
const SPOT: &str = "spot";

/// The adapter for one node with one key.
type Session = (NodeId, Secret, Arc<Lium>);

/// The recipe. It keeps its sessions for as long as the process runs, so that a wait that Lium asks
/// for is kept.
#[derive(Clone)]
pub struct LiumRecipe {
    address: String,
    limits: String,
    clock: Arc<dyn Clock>,
    pace: Pace,
    sessions: Arc<Mutex<Vec<Session>>>,
    /// Every key that this process was given, so that no message holds one.
    hidden: Others,
}

/// What a failure of Lium's is to setup.
fn trouble(error: AdapterError) -> Trouble {
    let why = format!("{TITLE}: {error}");
    match error {
        AdapterError::Denied(_) => Trouble::Key(why),
        AdapterError::Failed(said) if said.starts_with(NO_SUCH_NODE) => Trouble::Blocked(format!(
            "{why}. The node ID is at the end of the address of the node's own page, which {NODES} \
             leads to"
        )),
        AdapterError::Unreachable(_) | AdapterError::Moved(_) | AdapterError::Failed(_) => {
            Trouble::Unknown(why)
        }
    }
}

/// How the node stands.
struct There {
    node: NodeId,
    seen: Seen,
    session: Arc<Lium>,
    /// It is paused, and by the pause that hostmux wrote down.
    is_hostmuxs: bool,
}

/// Lium's ID for this node: what the host says, or what the coordinator watches.
fn node(look: &dyn Look, record: &Record, choice: &Choice) -> Result<NodeId, Trouble> {
    let of = |machine: Option<MachineId>| machine.and_then(|it| it.node().cloned());
    let found = match of(choice.machine.clone()) {
        Some(node) => Some(node),
        None if choice.machine.is_some() => None,
        None => of(setting_now(look, record, NAME)?
            .as_ref()
            .and_then(MachineId::of_entry)),
    };
    found.ok_or_else(|| {
        Trouble::Blocked(format!(
            "nothing on this machine says which node it is on Lium. Add it there first if it is not \
             one yet (https://docs.lium.io/providers/nodes/quickstart). Its node ID is at the end \
             of the address of its page, which {NODES} leads to. Give it as \
             `marketplaces.lium.machine` in the answers"
        ))
    })
}

/// The file in which hostmux writes down a pause, if it is there, and which pause it is.
fn note(look: &dyn Look) -> Result<Option<(String, Option<Note>)>, Trouble> {
    let path = kept_at(look, NOTE)?;
    Ok(match look.about(&path)? {
        None => None,
        Some(_) => match look.find(&path)? {
            Found::File(file) => Some((path, Note::read(&file.bytes))),
            _ => Some((path, None)),
        },
    })
}

/// Why no price may be sent now, by what hostmux wrote down of its own pause. The file stays once a
/// pause is over, so that it is there says nothing.
fn keeps_the_price(look: &dyn Look, node: &NodeId) -> Result<Option<String>, Trouble> {
    let Some((path, note)) = note(look)? else {
        return Ok(None);
    };
    let Some(note) = note else {
        return Ok(Some(format!(
            "whether hostmux has the node paused cannot be told, because {path} cannot be \
             understood. Once nobody has this machine, look at the node on {NODES}. If new rentals \
             are paused there by hostmux, resume them. Then remove that file and run this again"
        )));
    };
    // That one on another node is over does not matter here, nor does one that may still come there.
    if note.state == Stage::Lifted && (note.late.is_none() || note.node != *node) {
        return Ok(None);
    }
    if note.node != *node {
        return Ok(Some(format!(
            "{path} says that hostmux paused or asked to pause another node, {}, and not that this \
             is over. Once nobody has this machine, look at that node on {NODES}. If it is not \
             paused by hostmux any more, remove that file and run this again",
            note.node
        )));
    }
    let why = match note.state {
        Stage::Lifted => {
            "hostmux asked Lium to pause the node and got no clear answer, and that pause can still \
             come. Run this again in some minutes"
        }
        Stage::Asking => {
            "hostmux asked Lium to pause the node for another marketplace, or is about to, and does \
             not know yet what came of that. Run this again in some minutes"
        }
        Stage::Pausing | Stage::Paused => {
            "hostmux has the node paused on Lium now, because another marketplace's renter has a GPU \
             or GPUs are kept for one, and Lium does not say what a new price does then. Run this \
             once it can be rented again, which `hostmux verify` says"
        }
        Stage::Resuming => {
            "hostmux is lifting its pause of the node, and Lium has yet to say that it is over. Run \
             this once it can be rented again, which `hostmux verify` says"
        }
    };
    Ok(Some(why.to_owned()))
}

/// Whether hostmux made the pause that Lium shows. One that it only asked for counts too, as long
/// as it does not know what became of that, and one that it lifted, which an older answer shows.
fn is_hostmuxs(look: &dyn Look, node: &NodeId, seen: &Seen) -> Result<bool, Trouble> {
    let Some(shown) = &seen.pause else {
        return Ok(false);
    };
    let Some((_, note)) = note(look)? else {
        return Ok(false);
    };
    // One that cannot be read says at least that there was a pause.
    let is_it = |note: &Note| match note.state {
        Stage::Asking => true,
        Stage::Lifted => shown.as_ref().is_some_and(|it| note.lifted.contains(it)),
        Stage::Pausing | Stage::Paused | Stage::Resuming => note.pause == *shown,
    };
    Ok(note.is_none_or(|note| note.node == *node && is_it(&note)))
}

/// The price as a listing.
fn as_terms(price: f64, from: &str) -> Vec<Term> {
    vec![Term {
        field: PRICE.to_owned(),
        value: json!(price),
        says: "the price of one GPU for an hour, in dollars".to_owned(),
        from: from.to_owned(),
    }]
}

fn shown(seen: &Seen) -> Vec<Term> {
    let price = seen
        .price
        .map(|price| as_terms(price, "your node, as Lium shows it"));
    price.unwrap_or_default()
}

fn price_of(terms: &[Term]) -> Option<f64> {
    terms.iter().find(|it| it.field == PRICE)?.value.as_f64()
}

/// Says why Lium would not take this price, or what it costs to ask it.
fn judge(price: f64, tier: &str, model: &str, limits: Limits) -> Result<Option<String>, Trouble> {
    let least = match tier {
        SPOT => LEAST,
        _ => limits.least.max(LEAST),
    };
    if !(least..=limits.most).contains(&price) {
        return blocked(format!(
            "Lium takes from {least} to {} dollars for a GPU-hour of a {model} on a node of the tier \
             {tier}, and your price is {price}",
            limits.most
        ));
    }
    let soft = limits.soft.filter(|soft| tier != SPOT && price > *soft);
    Ok(soft.map(|soft| {
        format!(
            ". It is above Lium's soft limit for a {model}, {soft}, so an idle node earns no idle \
             pay"
        )
    }))
}

impl LiumRecipe {
    /// The recipe as a host's build has it.
    #[must_use]
    pub fn of_this_build() -> Self {
        Self::new(
            addresses(),
            Arc::new(SystemClock::default()),
            Pace::default(),
        )
    }

    /// The same for a double of Lium, with a clock of a test's. The second address is where the
    /// limits of prices are.
    #[must_use]
    pub fn new((address, limits): (&str, &str), clock: Arc<dyn Clock>, pace: Pace) -> Self {
        Self {
            address: address.to_owned(),
            limits: limits.to_owned(),
            clock,
            pace,
            sessions: Arc::default(),
            hidden: Others::default(),
        }
    }

    fn hide(&self, key: &Secret) {
        let mut hidden = self.hidden.lock().unwrap_or_else(PoisonError::into_inner);
        let alone = key.text().split('@').next().unwrap_or_default();
        for text in [key.text(), alone] {
            if !text.is_empty() && !hidden.iter().any(|it| it == text) {
                hidden.push(text.to_owned());
            }
        }
    }

    fn session(&self, node: &NodeId, key: &Secret) -> Result<Arc<Lium>, Trouble> {
        self.hide(key);
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        let mut known = sessions.iter();
        if let Some((.., known)) = known.find(|(of, with, _)| of == node && with == key) {
            return Ok(known.clone());
        }
        let pass = Pass::new(key.text()).map_err(Trouble::Blocked)?;
        let lium = Lium::new(Parts {
            address: self.address.clone(),
            limits: Some(self.limits.clone()),
            node: node.clone(),
            pass: pass.beside(self.hidden.clone()),
            machine: Arc::new(NoMachine),
            clock: self.clock.clone(),
            pace: self.pace,
            // Setup pauses nothing.
            note: None,
            is_alone: false,
        });
        let lium = Arc::new(lium.map_err(Trouble::Unknown)?);
        sessions.push((node.clone(), key.clone(), lium.clone()));
        Ok(lium)
    }

    /// The coordinator's key for this run: setup's own, or else the one that the host gave.
    fn key(&self, at: At<'_>, record: &Record) -> Result<Option<Secret>, Trouble> {
        at.keys.values().for_each(|key| self.hide(key));
        let given = at.keys.get(&(NAME.to_owned(), COORDINATOR.to_owned()));
        Ok(key_there(at.look, record, KEY_FILE)?.or_else(|| given.cloned()))
    }

    /// What Lium shows of this node, if it is this machine.
    fn there(&self, choice: &Choice, at: At<'_>, record: &Record) -> Result<There, Trouble> {
        let node = node(at.look, record, choice)?;
        let Some(key) = self.key(at, record)? else {
            return Err(Trouble::Unknown(
                "how this node stands on Lium cannot be read without the coordinator's key"
                    .to_owned(),
            ));
        };
        let session = self.session(&node, &key)?;
        let seen = session.look().map_err(trouble)?;
        if let Some(why) = is_elsewhere(at.look, &node, &seen)? {
            return blocked(why);
        }
        Ok(There {
            is_hostmuxs: is_hostmuxs(at.look, &node, &seen)?,
            node,
            seen,
            session,
        })
    }

    /// Whether the coordinator's key is there or can be written, and is the node's owner's.
    fn probe_key(&self, choice: &Choice, at: At<'_>, record: &Record) -> Result<Probe, Trouble> {
        node(at.look, record, choice)?;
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
            if there.is_hostmuxs && setting_now(at.look, record, NAME)?.is_none() {
                if let Some((note, _)) = note(at.look)? {
                    return blocked(format!(
                        "new rentals of the node are paused on Lium, and hostmux did that when it \
                         watched Lium before. Once connected, hostmux would resume them. If that is \
                         right and nobody has this machine, resume them yourself on the node's \
                         page, {NODES}. If they are to stay paused, remove {note}. Then run this \
                         again"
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

    /// Whether the price is as the host wants it, and otherwise what is sent.
    fn probe_listing(
        &self,
        choices: &Choices,
        at: At<'_>,
        record: &Record,
    ) -> Result<Probe, Trouble> {
        let choice = choices.chosen.get(NAME).cloned().unwrap_or_default();
        let Some(listing) = choice.listing.filter(|it| it.has_values()) else {
            // A node that is there has a price, and is on offer unless somebody paused it.
            self.there(&choice, at, record)?;
            return Ok(Probe::Satisfied);
        };
        let mut terms = self.terms(choices, at.look).map_err(Trouble::Blocked)?;
        let price = price_of(&terms);
        let price = price.ok_or_else(|| Trouble::Blocked("there is no price".to_owned()))?;
        let there = self.there(&choice, at, record)?;
        let seen = &there.seen;
        if seen.price.is_some_and(|now| is_same_price(now, price)) && !seen.follows_market {
            return Ok(Probe::Satisfied);
        }
        if listing == ListingChoice::Create {
            return blocked(
                "Lium puts a node on offer as soon as you add it there, so there is no listing that \
                 hostmux could make. `keep` leaves its price as it is, and `change` gives it yours",
            );
        }
        if seen.follows_market {
            return blocked(format!(
                "Lium sets the price of this node itself each hour, because Follow the market is on, \
                 and would replace yours. Turn that off under Update Price on the node's page, \
                 {NODES}, or answer `keep`"
            ));
        }
        if let Some(why) = keeps_the_price(at.look, &there.node)? {
            return blocked(why);
        }
        let Some(model) = seen.model.clone() else {
            return Err(Trouble::Unknown(
                "Lium does not say which GPU model this is".to_owned(),
            ));
        };
        let limits = there.session.limits(&model).map_err(trouble)?;
        let Some(limits) = limits else {
            return blocked(format!(
                "Lium publishes no limits for the price of a {model}, so whether it takes yours \
                 cannot be told. Set it on the node's page, {NODES}, and answer `keep`"
            ));
        };
        if let Some(more) = judge(price, &seen.tier, &model, limits)? {
            for term in terms.iter_mut().filter(|it| it.field == PRICE) {
                term.says.push_str(&more);
            }
        }
        Ok(Probe::Needed(vec![Change::Listing(Offer {
            marketplace: NAME.to_owned(),
            title: TITLE.to_owned(),
            machine: MachineId::Node(there.node),
            was: Some(shown(seen)),
            terms,
        })]))
    }

    /// What the coordinator's settings describe.
    fn session_of(&self, setting: &Value, look: &dyn Look) -> Result<(NodeId, Arc<Lium>), Trouble> {
        let node = MachineId::of_entry(setting).and_then(|it| it.node().cloned());
        let file = setting.get("key_file").and_then(Value::as_str);
        let (Some(node), Some(file)) = (node, file) else {
            return blocked(NOT_IN_SETTINGS);
        };
        let session = self.session(&node, &read_key(look, file)?)?;
        Ok((node, session))
    }

    fn answer(&self, setting: &Value, look: &dyn Look) -> Result<Answer, Trouble> {
        let (node, lium) = self
            .session_of(setting, look)
            .map_err(|trouble| with_way_on(trouble, NOT_IN_SETTINGS))?;
        let seen = lium.look().map_err(trouble)?;
        let is_hostmuxs = is_hostmuxs(look, &node, &seen)?;
        let mut waits = Vec::new();
        let mut wait = |what: String| {
            waits.push(Wait {
                what,
                who: "you".to_owned(),
            });
        };
        if let Some(why) = is_elsewhere(look, &node, &seen)? {
            wait(why);
        }
        if let Some(why) = lium.warning() {
            wait(why);
        }
        let all = look.gpus()?.len();
        let free = all.saturating_sub(seen.rented);
        let is_listed = matches!(seen.listing.as_str(), "listed" | "rented");
        let says = match (&seen.pause, is_hostmuxs) {
            (Some(_), true) => format!(
                "Nobody can rent this node on Lium now, because hostmux paused it for another \
                 marketplace. Renters on Lium have {} of its {all} GPUs",
                seen.rented
            ),
            (Some(_), false) => {
                wait(format!(
                    "Click Resume New Rentals on the node's page, {NODES}"
                ));
                "Nobody can rent this node on Lium: new rentals are paused, and not by hostmux"
                    .to_owned()
            }
            (None, _) if !is_listed => {
                wait(format!(
                    "Lium shows the node as {} ({}). Its page, {NODES}, says what is wrong, and \
                     Lium checks a node about every 15 minutes",
                    seen.listing, seen.status
                ));
                "Nobody can rent this node on Lium now, and not because of hostmux".to_owned()
            }
            _ if free == 0 => "Renters on Lium have every GPU of this node".to_owned(),
            _ if seen.rented > 0 => format!(
                "Renters on Lium have {} of this node's {all} GPUs. Whether the others can be \
                 rented there depends on GPU splitting, which you set on Lium's page",
                seen.rented
            ),
            _ => format!("A renter on Lium can rent this node now, with its {all} GPUs"),
        };
        let mut notes = Vec::new();
        let has_job = look
            .on_gpus()
            .is_ok_and(|(_, containers)| containers.iter().any(|it| it.name.starts_with(IDLE_JOB)));
        if has_job {
            notes.push(
                "A Default Job is on this machine. While one uses a GPU, hostmux gives that GPU to \
                 no marketplace that asks for it. With Lium's Miner Empty Job in its place the GPUs \
                 count as free once it was there for three hours, and an idle node \"earns no \
                 unrented incentive\" \
                 (https://docs.lium.io/providers/portal/default-jobs)"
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
            listed: Some(is_hostmuxs || (seen.pause.is_none() && is_listed)),
            terms: shown(&seen),
            waits,
            notes,
        })
    }

    fn read_offers(&self, setting: &Value, look: &dyn Look) -> Result<Offers, Trouble> {
        let (node, lium) = self.session_of(setting, look)?;
        let seen = lium.look().map_err(trouble)?;
        let gpus = look.gpus()?.len();
        // A node that nobody watches any more stays paused, and that is no block to end.
        let record = Record::read(look).unwrap_or_default();
        let is_watched = !matches!(setting_now(look, &record, NAME), Ok(None));
        let is_blocked = is_watched && is_hostmuxs(look, &node, &seen)?;
        let free = gpus.saturating_sub(seen.rented);
        let is_listed = matches!(seen.listing.as_str(), "listed" | "rented");
        let (firm, spot) = match seen.is_on_spot {
            true => (0, seen.rented),
            false => (seen.rented, 0),
        };
        Ok(Offers {
            is_listed: is_blocked || (seen.pause.is_none() && is_listed),
            gpus,
            // Whether the rest of a node can be rented depends on how it is split.
            offered: match seen.pause.is_none() && seen.listing == "listed" && free == gpus {
                true => [gpus].into(),
                false => [].into(),
            },
            rented: firm,
            displaceable: spot,
            blocked: if is_blocked { free } else { 0 },
            blocks: usize::from(is_blocked),
            own: 0,
            renters: seen.rented,
            short_of: None,
            who: vec![format!("{firm} {spot}"), format!("{:?}", seen.price)],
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
        let node = offer.machine.node().ok_or_else(|| lacks("the node's ID"))?;
        let key = self.key(at, &record).map_err(refused)?;
        let key = key.ok_or_else(|| lacks("the key"))?;
        let price = price_of(&offer.terms).ok_or_else(|| lacks("a price"))?;
        let lium = self.session(node, &key).map_err(refused)?;
        let may = |now: &Seen| -> Result<(), String> {
            // The coordinator writes it down before it pauses the node.
            if let Some(why) = keeps_the_price(at.look, node).map_err(Trouble::why)? {
                return Err(why);
            }
            if Some(shown(now)) != offer.was || now.follows_market {
                return Err(
                    "the price on Lium is another one than the plan shows. Nothing was sent"
                        .to_owned(),
                );
            }
            may_send().map_err(|(NotMade::Refused(why) | NotMade::Unclear(why))| why)
        };
        match lium.list(price, &may) {
            Ok(()) => Ok(vec!["Lium shows the price".to_owned()]),
            Err((false, error)) => Err(NotMade::Refused(trouble(error).why())),
            Err((true, error)) => Err(NotMade::Unclear(format!(
                "{}. It was sent once and is not sent again by itself. Look at the node on {NODES}. \
                 A later run of setup looks first what is there",
                trouble(error).why()
            ))),
        }
    }
}

/// Why Lium's node cannot be this machine, if it cannot. Lium names each GPU as the driver does.
fn is_elsewhere(look: &dyn Look, node: &NodeId, seen: &Seen) -> Result<Option<String>, Trouble> {
    let here = look.gpus()?.into_iter().map(|gpu| gpu.id);
    let here: std::collections::BTreeSet<GpuId> = here.collect();
    Ok(match &seen.gpus {
        Some(there) if *there == here => None,
        Some(there) => Some(format!(
            "node {node} on Lium has {} GPUs, and {} of them are in this machine, which has {}. Look \
             at the node's page, {NODES}, whether it is this machine, and whether every GPU works",
            there.len(),
            there.intersection(&here).count(),
            here.len()
        )),
        None => Some(format!(
            "Lium does not name the GPUs of node {node} yet, so whether it is this machine cannot be \
             told. It does once it has checked the node, which its page shows, {NODES}"
        )),
    })
}

/// An answer that is none.
fn untold(trouble: Trouble) -> Answer {
    let (state, says, waits) = match trouble {
        Trouble::Blocked(what) | Trouble::Key(what) => (
            Standing::NeedsAttention,
            "Whether a renter on Lium can rent this machine cannot be read".to_owned(),
            vec![Wait {
                what,
                who: "you".to_owned(),
            }],
        ),
        Trouble::Unknown(why) => (
            Standing::Failed,
            format!("Whether a renter on Lium can rent this machine cannot be told: {why}"),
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
    let known = choice.map(|choice| {
        move |look: &dyn Look, record: &Record| node(look, record, &choice).map(MachineId::Node)
    });
    watched::machine_step(NAME, TITLE, known)
}

impl Recipe for LiumRecipe {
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
            "lium-key",
            Phase::Connect,
            "Keep Lium's key for the coordinator, with the day on which it ends. Lium has no scope \
             that can only pause, so this one can change your prices too",
            move |look, record| recipe.probe_key(&choice, At { look, keys: &keys }, record),
        ));
        let says = match listing {
            None | Some(ListingChoice::Later) => return steps,
            Some(ListingChoice::Keep) => "Lium has this node already, and its price stays as it is",
            Some(_) => {
                "Give your node on Lium a new price. The one that is there now is lost. Nothing is \
                 sent if it has yours already. Who rents now keeps their price until they leave \
                 (https://docs.lium.io/providers/portal/managing-nodes#price-management)"
            }
        };
        let (recipe, keys, choices) = (self.clone(), at.keys.clone(), choices.clone());
        let mut list = step(
            NAME,
            "lium-listing",
            Phase::List,
            says,
            move |look, record| recipe.probe_listing(&choices, At { look, keys: &keys }, record),
        );
        if listing.is_some_and(ListingChoice::has_values) {
            list.cannot_be_undone = Some(format!(
                "hostmux takes no node off Lium. You do, on {NODES}, and a renter who is there by \
                 then stays until their rental ends"
            ));
        }
        steps.push(list);
        steps
    }

    fn key_from(&self, _: &str, text: &str) -> Result<Secret, String> {
        let pass = Pass::new(text)?;
        Secret::new(&pass.line()).map_err(str::to_owned)
    }

    fn kept(&self) -> Vec<Kept> {
        vec![Kept {
            step: "lium-key",
            phase: Phase::Connect,
            says: "Keep Lium's key for the coordinator",
            fix: SETUP_AGAIN,
            probe: |look, _| still_there(look, KEY_FILE).unwrap_or_else(Into::into),
        }]
    }

    fn can_be_watched(&self, options: &Options, read: ReadsKey<'_>) -> Option<Result<(), String>> {
        Some(Lium::check_options(options, read))
    }

    fn setting(&self, choices: &Choices, at: At<'_>) -> Option<Setting> {
        // Without an ID, a step says so and nothing is written.
        let choice = choices.chosen.get(NAME)?;
        let record = Record::read(at.look).unwrap_or_default();
        let node = node(at.look, &record, choice).ok()?;
        #[allow(unused_mut)]
        let mut entry = json!({
            "marketplace": NAME,
            "machine": node,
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
            says: "The coordinator asks Lium at most once an hour what this node earned on each \
                   day, rentals and idle pay together, and which payments Lium made to your \
                   account. A day whose idle pay Lium does not know yet has no figure. The figures \
                   stay on this machine, and nobody but root is shown them.",
            key: "The key that the coordinator has is enough, with its scope read. Lium gives the \
                  figures of single nodes to accounts that were made with an e-mail address or \
                  Google, and to no others.",
            pays: "How Lium pays you is in its own settings: https://provider.lium.io/settings",
        })
    }

    fn steps_without(&self) -> Vec<Step> {
        vec![machine_step(None)]
    }

    fn wants(&self, choices: &Choices, record: &Record, at: At<'_>) -> Option<&'static str> {
        let choice = choices.chosen.get(NAME)?;
        // What is in the way is the plan's to say.
        node(at.look, record, choice).ok()?;
        let has = at
            .keys
            .contains_key(&(NAME.to_owned(), COORDINATOR.to_owned()));
        let is_missing = key_there(at.look, record, KEY_FILE).ok()?.is_none() && !has;
        is_missing.then_some(COORDINATOR)
    }

    fn machine_kind(&self) -> MachineKind {
        MachineKind::Node
    }

    fn asks_for_number(&self, look: &dyn Look) -> bool {
        let record = Record::read(look).unwrap_or_default();
        matches!(setting_now(look, &record, NAME), Ok(None))
    }

    fn existing(&self, choice: &Choice, at: At<'_>) -> Option<Existing> {
        let record = match Record::read(at.look) {
            Ok(record) => record,
            Err(error) => return Some(Err(error.to_string())),
        };
        let read = || -> Result<Option<String>, Trouble> {
            let there = self.there(choice, at, &record)?;
            let price = there.seen.price.map_or_else(
                || "without a price".to_owned(),
                |price| format!("for {price} dollars per GPU-hour"),
            );
            let paused = match (&there.seen.pause, there.is_hostmuxs) {
                (None, _) => "",
                (Some(_), true) => ". hostmux has it paused now for another marketplace",
                (Some(_), false) => {
                    ". New rentals are paused there, and not by hostmux, which leaves that so"
                }
            };
            Ok(Some(format!("{TITLE} has this node {price}{paused}")))
        };
        Some(read().map_err(Trouble::why))
    }

    fn terms(&self, choices: &Choices, look: &dyn Look) -> Result<Vec<Term>, String> {
        let gpus = look.gpus().map_err(|error| error.0)?;
        let model = gpus.first().map(|gpu| gpu.name.clone()).unwrap_or_default();
        if gpus.iter().any(|gpu| gpu.name != model) {
            return Err(
                "Lium has one price for every GPU of a node, and this machine has GPUs of more than \
                 one model. Set the price on Lium's page"
                    .to_owned(),
            );
        }
        let price = choices.prices.get(&model).and_then(|it| it.parse().ok());
        let price =
            price.ok_or_else(|| format!("the answers do not say the price of a {model}"))?;
        let mut terms = as_terms(price, "you");
        terms.push(Term {
            field: LATER.to_owned(),
            value: json!(true),
            says: "who rents now keeps their price until their rental ends".to_owned(),
            from: "hostmux, which changes no price that somebody rented for".to_owned(),
        });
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
            "hostmux can only pause all of it there. Lium's rules let only Lium and its renters use \
             the GPUs of one system",
        )
    }

    fn what_to_look_for(&self) -> String {
        format!(
            "whether new rentals of your node are paused, on {NODES}. If hostmux paused them, resume \
             them once no other marketplace's renter has a GPU here"
        )
    }

    fn offers(&self, setting: &Value, look: &dyn Look) -> Option<Result<Offers, String>> {
        Some(self.read_offers(setting, look).map_err(Trouble::why))
    }

    /// Nothing is ended: a node that takes renters again with nobody to pause it could be rented
    /// while another marketplace's renter has a GPU.
    fn end_blocks(&self, _: &Value, _: &dyn Look) -> Result<(), String> {
        Ok(())
    }

    fn leftover(&self, setting: &Value, look: &dyn Look, _: bool) -> Result<Vec<String>, String> {
        let name = MachineId::of_entry(setting).map_or_else(String::new, |it| format!(" {it}"));
        let stays = format!(
            "hostmux does not resume new rentals by itself, because nothing would pause them then \
             for another marketplace's renter. Once none of them has a GPU here, resume them on the \
             node's page, {NODES}"
        );
        let untold = |why: String| {
            format!(
                "Whether hostmux left your node{name} paused on Lium cannot be told: {why}. Look at \
                 it on {NODES}. {stays}"
            )
        };
        // It is written down before the node is paused, so without it there is nothing. Nor is there
        // once Lium said that the pause is over.
        let has_ended = |note: &Note| note.state == Stage::Lifted && note.late.is_none();
        let note = match note(look).map_err(|it| untold(it.why()))? {
            None => return Ok(Vec::new()),
            Some((_, Some(note))) if has_ended(&note) => return Ok(Vec::new()),
            Some((_, note)) => note,
        };
        let is_late = note.is_some_and(|note| note.state == Stage::Lifted);
        let is_paused = || -> Result<bool, Trouble> {
            let (node, lium) = self.session_of(setting, look)?;
            let is_paused = || {
                let seen = lium.look().map_err(trouble)?;
                let is_hostmuxs = is_hostmuxs(look, &node, &seen)?;
                match seen.pause.is_some() && is_late && !is_hostmuxs {
                    true => Err(Trouble::Unknown(
                        "it is paused, and hostmux asked for a pause without a clear answer"
                            .to_owned(),
                    )),
                    false => Ok(is_hostmuxs),
                }
            };
            if is_paused()? {
                return Ok(true);
            }
            // What the coordinator asked for last shows after a while, and the note says that
            // there was something.
            self.clock.sleep(self.pace.settle);
            is_paused()
        };
        match is_paused() {
            Ok(true) => Ok(vec![format!(
                "hostmux paused new rentals of your node{name} on Lium, and they stay paused. {stays}"
            )]),
            Ok(false) => Ok(Vec::new()),
            Err(trouble) => Err(untold(trouble.why())),
        }
    }
}
