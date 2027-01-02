//! What hostmux knows of each marketplace and of the machine itself, as recipes:
//! lists of steps behind one interface.
//!
//! No recipe is treated differently from another. What sets CDAQ, the sponsor,
//! apart is in the list and not in the code: it is first, it is labelled, and it is
//! marked at first until the host unmarks it.

pub(crate) mod asking;
pub(crate) mod base;
#[cfg(feature = "clore")]
pub mod clore;
pub(crate) mod goes_by;
pub mod list;
#[cfg(feature = "lium")]
pub mod lium;
pub mod machine;
mod start;
#[cfg(test)]
mod tests;
#[cfg(feature = "vast")]
pub mod vast;
#[cfg(any(feature = "vast", feature = "clore", feature = "lium"))]
mod watched;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::rc::Rc;

use serde::Serialize;
use serde_json::Value;

use self::asking::{Asking, ComesUp};
use self::list::{Entry, Risk, State};
use self::machine::Machine;
pub(crate) use self::start::{SETTINGS_ANEW, unread};
use crate::adapter::{KeyFile, Options};
use crate::coordinator::drift::Finding;
use crate::engine::change::{Change, Keys};
use crate::engine::host::{Found, Look};
use crate::engine::listing::{NotMade, Offer, Term};
use crate::engine::record::{Listing, Record};
use crate::engine::{Phase, Probe, Read, Step};
use crate::names::{MachineId, MachineKind};
use crate::release::Place;
use crate::secret::Secret;
use crate::service;

/// What happens when an on-demand renter wants a GPU that an interruptible
/// renter of another marketplace has.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    /// The one who has it keeps it.
    #[default]
    NeverDisplace,
    /// The on-demand renter gets it.
    OnDemandFirst,
}

/// What the host wants done about a listing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ListingChoice {
    /// hostmux makes one.
    Create,
    /// The one that is there gets new values. This is the yes that names it.
    Change,
    /// The one that is there stays as it is.
    Keep,
    /// The host makes one later.
    Later,
}

impl ListingChoice {
    /// Whether the host gives values for it.
    #[must_use]
    pub const fn has_values(self) -> bool {
        matches!(self, Self::Create | Self::Change)
    }
}

/// What kind of value one of [`Advanced`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Amount {
    /// Dollars, which can be 0.
    Dollars,
    /// A part of 1: 0 is nothing.
    Fraction,
    /// Whole gigabytes.
    Gigabytes,
    /// 1 if it is so, and 0 if not.
    Switch,
}

/// A value of a listing that has a usual one, which the host can replace.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Advanced {
    /// The marketplace's own name for it.
    pub name: &'static str,
    /// What it can be.
    pub kind: Amount,
    /// What is sent if the host says nothing.
    pub usual: f64,
    /// What it is.
    pub says: &'static str,
    /// Where the usual value comes from.
    pub from: &'static str,
    /// What another value than the usual one does, in one sentence.
    pub otherwise: &'static str,
}

/// Where a key is read from.
#[derive(Clone, PartialEq, Eq)]
pub enum KeySource {
    /// A file.
    File(String),
    /// A variable of the environment.
    Variable(String),
}

impl std::fmt::Debug for KeySource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // It may be the key itself, put in the wrong place.
        f.write_str("KeySource(..)")
    }
}

/// What the host wants with one marketplace.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Choice {
    /// Its listing.
    pub listing: Option<ListingChoice>,
    /// The marketplace's number or ID for this machine, if the host gave it.
    pub machine: Option<MachineId>,
    /// The first and the last of the ports that its own installer is given.
    pub ports: Option<(u16, u16)>,
    /// What the host commits to, by name.
    pub commitments: BTreeMap<String, String>,
    /// The values of the listing that the host gave in place of the usual ones, by name.
    pub advanced: BTreeMap<String, String>,
    /// Where its keys are, by name.
    pub keys: BTreeMap<String, KeySource>,
    /// Its entry in the coordinator's settings, if it is connected and that is to stay as it
    /// is. Without one, its recipe makes the entry.
    pub setting: Option<Setting>,
}

/// Everything that setup asks a host.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Choices {
    /// The marketplaces, by name.
    pub chosen: BTreeMap<String, Choice>,
    /// The price of an on-demand GPU-hour in dollars, by GPU model.
    pub prices: BTreeMap<String, String>,
    /// Who makes way for whom.
    pub priority: Priority,
    /// Whether setup proves at its end that sharing works.
    pub rehearse: Option<bool>,
    /// Whether CDAQ's installer may report its steps to CDAQ.
    pub installer_may_report: Option<bool>,
    /// Whether `status` may look for a newer version.
    pub look_for_newer_version: Option<bool>,
    /// The risks the host accepts, by id.
    pub accepted_risks: BTreeSet<String>,
    /// The steps that install software, each of which the host said yes to by its name.
    pub accepted_installs: BTreeSet<String>,
}

/// The step that runs a marketplace's own installer.
pub struct Install {
    /// The step, of [`Phase::Install`]. It says that it cannot be undone.
    pub step: Step,
    /// The marketplace's software is there already.
    pub is_there: bool,
    /// It installs Docker and NVIDIA's container toolkit too, so that hostmux does not.
    pub brings_docker: bool,
}

/// The steps that come before an installation, too. The others need what is installed.
const BEFORE_AN_INSTALL: &[&str] = &[
    "machine-system",
    "machine-disk",
    "machine-program",
    WATCHED_STEP,
];
const WATCHED_STEP: &str = "machine-watched";

/// What a recipe adds to the coordinator's settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Setting {
    /// An entry of `watched`.
    Watched(Value),
    /// An entry of `cooperating`.
    Cooperating(Value),
}

/// What a host reads before the coordinator asks a marketplace for earnings.
#[cfg(feature = "usage")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadsEarnings {
    /// What is asked, how often, and what else the permission for it opens.
    pub says: &'static str,
    /// What the key has to be able to do, and how one that can is put in place.
    pub key: &'static str,
    /// How and when the marketplace pays, by its own page, which is named in it.
    pub pays: &'static str,
}

/// What a recipe has at hand when it makes its steps.
#[derive(Clone, Copy)]
pub struct At<'a> {
    /// The machine, to read.
    pub look: &'a dyn Look,
    /// The keys that the host gave to this run.
    pub keys: &'a Keys,
}

/// A listing that is there, in one sentence for the host, or `None`.
pub type Existing = Result<Option<String>, String>;

/// How a marketplace stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Standing {
    /// A renter can rent the machine, or someone has every GPU of it.
    Ready,
    /// Something has to happen first.
    NeedsAttention,
    /// It cannot be told.
    Failed,
    /// This build cannot ask.
    NotInThisBuild,
}

/// Something that a machine waits for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Wait {
    /// What.
    pub what: String,
    /// Whose move it is: `you`, or the marketplace's title.
    pub who: String,
}

/// Whether a renter of a marketplace can rent this machine now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Answer {
    /// The marketplace's short name.
    pub name: String,
    /// The name that people know.
    pub title: String,
    /// The answer.
    pub state: Standing,
    /// The answer in a sentence.
    pub says: String,
    /// Whether the machine is listed. `None` if it cannot be told.
    pub listed: Option<bool>,
    /// The listing's values, as the marketplace shows them.
    pub terms: Vec<Term>,
    /// What it waits for, if it does.
    pub waits: Vec<Wait>,
    /// What else the host may want to know.
    pub notes: Vec<String>,
}

/// What a marketplace offers of the machine, and who has its GPUs there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offers {
    /// The machine is listed there. Without a listing there is nothing to block.
    pub is_listed: bool,
    /// How many GPUs it counts.
    pub gpus: usize,
    /// How many GPUs each offer has that a renter could take now.
    pub offered: BTreeSet<usize>,
    /// How many GPUs have a renter there whom an on-demand renter cannot displace.
    pub rented: usize,
    /// How many have one who would make way. They are part of what is offered.
    pub displaceable: usize,
    /// How many hostmux blocks. A block that does not run has none.
    pub blocked: usize,
    /// How many blocks of hostmux's are there, also those that do not run.
    pub blocks: usize,
    /// How many the host's own instances have, but for those blocks.
    pub own: usize,
    /// How many renters have a contract for it, also one that does not run now.
    pub renters: usize,
    /// What an offer would lack once blocks are there, if a search asks for more than is
    /// left then. It could leave the offers for that, also if the block does nothing.
    pub short_of: Option<String>,
    /// Everybody who is there, and the listing's terms. It is only compared: if it is the
    /// same in two looks, nobody came, went or changed.
    pub who: Vec<String>,
}

/// The values that a host enters by hand, for a build that lists nowhere.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ByHand {
    /// The marketplace, as people know it.
    pub marketplace: String,
    /// Where they are entered.
    #[serde(rename = "where")]
    pub place: String,
    /// The values.
    pub terms: Vec<Term>,
}

/// A step of [`Phase::Coexist`] or [`Phase::Connect`], as it is looked at again once it was
/// applied: by the coordinator every few minutes, and by `status` and `repair`.
#[derive(Clone, Copy)]
pub struct Kept {
    /// The step's name.
    pub step: &'static str,
    /// When it runs.
    pub phase: Phase,
    /// The sentence that the host reads.
    pub says: &'static str,
    /// The command that puts it right.
    pub fix: &'static str,
    /// Whether it still holds. It is given the machine to read and has nothing to ask a
    /// marketplace with. The coordinator cannot read setup's record and gives an empty one,
    /// so it can tell that a step does not hold, and not always what is missing.
    pub probe: fn(&dyn Look, &Record) -> Probe,
}

/// The command that puts most steps right.
pub const REPAIR: &str = "hostmux repair";
/// The command for what the host has to be asked for.
pub const SETUP_AGAIN: &str = "hostmux setup";

impl Kept {
    /// The step for a plan.
    #[must_use]
    pub fn as_step(&self, marketplace: Option<&str>) -> Step {
        Step {
            id: self.step.to_owned(),
            marketplace: marketplace.map(str::to_owned),
            phase: self.phase,
            says: self.says.to_owned(),
            risks: Vec::new(),
            cannot_be_undone: None,
            listing: None,
            probe: Box::new(self.probe),
        }
    }

    /// Whether the step holds, by what can be read without root.
    #[must_use]
    pub fn look(&self, look: &dyn Look) -> Finding {
        match (self.probe)(look, &Record::default()) {
            Probe::Satisfied => Finding::Holds,
            Probe::Needed(changes) => {
                let places: Vec<String> = changes.iter().map(Change::place).collect();
                Finding::Drifted(format!("{} is not as setup left it", places.join(" and ")))
            }
            Probe::Blocked(why) => Finding::Drifted(why),
            Probe::Unknown(why) => Finding::Unclear(why),
        }
    }
}

/// Reads the file of a coordinator's key, as the coordinator would.
pub type ReadsKey<'a> = &'a dyn Fn(&Path) -> Result<Option<KeyFile>, String>;

/// The knowledge of one marketplace, or of the machine.
pub trait Recipe: Send + Sync {
    /// The marketplace's name. `None` for the machine.
    fn marketplace(&self) -> Option<&str>;

    /// Its steps, with the host's choices filled in. Making them reads and
    /// changes nothing: their probes do the reading.
    fn steps(&self, choices: &Choices, at: At<'_>) -> Vec<Step>;

    /// How its own software comes on the machine. `None` if the host installs it themselves.
    /// It reads the machine, and asks nobody: its probe does.
    fn install(&self, _: &Choices, _: At<'_>) -> Option<Install> {
        None
    }

    /// What the host is asked for the ports that its installer needs. `None` if it is not
    /// asked, or there is nothing to install.
    fn asks_for_ports(&self, _: &dyn Look) -> Option<String> {
        None
    }

    /// The name of the key that its installer takes.
    fn installers_key(&self) -> Option<&'static str> {
        None
    }

    /// Its own installer, as it was fetched for the plan.
    ///
    /// # Errors
    ///
    /// It could not be fetched.
    fn installer(&self) -> Result<Vec<u8>, String> {
        Err("this build knows no installer of it".to_owned())
    }

    /// Forgets what it fetched for a plan, because another plan is made. Not while a run goes on:
    /// what that runs is what its plan named.
    fn plan_anew(&self) {}

    /// One of its keys, out of what the host typed or kept in a file.
    ///
    /// # Errors
    ///
    /// Says what is wrong, without the text.
    fn key_from(&self, _name: &str, text: &str) -> Result<Secret, String> {
        Secret::new(text).map_err(str::to_owned)
    }

    /// Each of its steps of [`Phase::Coexist`] and [`Phase::Connect`], to be looked at again.
    /// A test holds this to [`Self::steps`].
    fn kept(&self) -> Vec<Kept> {
        Vec::new()
    }

    /// What it adds to the coordinator's settings.
    fn setting(&self, choices: &Choices, at: At<'_>) -> Option<Setting>;

    /// Whether the coordinator could watch the marketplace with these settings, as far as the
    /// machine alone says. `read` gives the key's file, or `None` if it is about to be
    /// written. `None` is for a marketplace that this build has no adapter for, as with
    /// [`crate::adapter::find`].
    ///
    /// # Errors
    ///
    /// Says what is wrong with them. The marketplace is not asked.
    fn can_be_watched(&self, _: &Options, _read: ReadsKey<'_>) -> Option<Result<(), String>> {
        None
    }

    /// The steps of a marketplace that is not chosen: what is in the way of doing
    /// without it.
    fn steps_without(&self) -> Vec<Step> {
        Vec::new()
    }

    /// What its installer left behind here, for a host who goes on without it. It stops nothing.
    fn left_aside(&self, _: &dyn Look) -> Option<String> {
        None
    }

    /// A key that it needs to make the plan, and that is not at hand. One that only
    /// the plan's own changes need is read later.
    fn wants(&self, _: &Choices, _: &Record, _: At<'_>) -> Option<&'static str> {
        None
    }

    /// What reading the host's earnings there takes. `None` if this build cannot.
    #[cfg(feature = "usage")]
    fn earnings(&self) -> Option<ReadsEarnings> {
        None
    }

    /// What the marketplace tells its machines apart by. The settings of the coordinator have the
    /// same: [`crate::adapter::machine_kind`].
    fn machine_kind(&self) -> MachineKind {
        MachineKind::Number
    }

    /// Whether the host has to say which machine this is.
    fn asks_for_number(&self, _: &dyn Look) -> bool {
        false
    }

    /// The listing that is there. `None` if this marketplace cannot be asked before
    /// the plan.
    fn existing(&self, _: &Choice, _: At<'_>) -> Option<Existing> {
        None
    }

    /// Whether this build makes listings there.
    fn can_list(&self) -> bool {
        true
    }

    /// The values of a listing that have a usual one. The host sets them only if they want
    /// to.
    fn advanced(&self) -> &'static [Advanced] {
        &[]
    }

    /// Every value of the listing that the choices describe, or why there is none.
    ///
    /// # Errors
    ///
    /// Says what is in the way.
    fn terms(&self, _: &Choices, _: &dyn Look) -> Result<Vec<Term>, String> {
        Ok(Vec::new())
    }

    /// Makes a listing. See [`crate::engine::listing::Market::list`]. `may_send` is
    /// asked right before it is sent, after everything else was looked at.
    ///
    /// # Errors
    ///
    /// Says whether it can be there all the same.
    fn list(
        &self,
        _: &Offer,
        _: At<'_>,
        _may_send: &dyn Fn() -> Result<(), NotMade>,
    ) -> Result<Vec<String>, NotMade> {
        Err(NotMade::Refused("this build makes no listing".to_owned()))
    }

    /// Whether a renter can rent this machine there now. `setting` is its entry in
    /// the coordinator's settings. It changes nothing.
    fn verify(&self, _setting: &Value, _: &dyn Look) -> Option<Answer> {
        None
    }

    /// Whether hostmux watches it from outside. Its agent does not ask before a renter comes.
    fn is_watched(&self) -> bool {
        false
    }

    /// Whether a block there takes all of the machine that is free, because it cannot be told
    /// which GPU is meant.
    fn is_blocked_whole(&self) -> bool {
        false
    }

    /// Whether a block there takes the listing itself away, so that there is none to end meanwhile.
    fn is_hidden_by_a_block(&self) -> bool {
        false
    }

    /// What a host has to know of it before they choose it, in one sentence: that a block there
    /// takes the whole machine, or that the marketplace sets the price itself. The web page
    /// shows it beside the name.
    fn beside_its_name(&self) -> Option<&str> {
        None
    }

    /// What it offers of this machine now, for a rehearsal. `None` if this is no
    /// marketplace that hostmux blocks GPUs on. It changes nothing.
    fn offers(&self, _setting: &Value, _: &dyn Look) -> Option<Result<Offers, String>> {
        None
    }

    /// Ends every block of hostmux's there, and waits until none is shown. It is asked only
    /// once the coordinator no longer watches the marketplace, which would make them again,
    /// and while nobody can rent the machine there.
    ///
    /// # Errors
    ///
    /// Some blocks may remain, or that cannot be told.
    fn end_blocks(&self, _setting: &Value, _: &dyn Look) -> Result<(), String> {
        Err("this build cannot end blocks there".to_owned())
    }

    /// What a host looks for there if hostmux cannot tell whether a block of its own is left, to be
    /// read after "Look there ".
    fn what_to_look_for(&self) -> String {
        "for instances of yours whose label begins with hostmux-. Once no other marketplace's \
         renter has a GPU here, destroy them. Until then nobody can rent a GPU that they have"
            .to_owned()
    }

    /// What hostmux made there that stays when it goes, for the host. `is_after` says
    /// that the coordinator has stopped, so that whatever it did last is waited for.
    /// It changes nothing.
    ///
    /// # Errors
    ///
    /// Says that it cannot be told, and what the host can look for.
    fn leftover(
        &self,
        _setting: &Value,
        _: &dyn Look,
        _is_after: bool,
    ) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
}

/// What it can cost to have two marketplaces that do not ask. It is no marketplace's own risk, so
/// it names none.
fn two_watched() -> Risk {
    Risk {
        id: TWO_WATCHED.to_owned(),
        marketplace: "more than one marketplace".to_owned(),
        says: "You chose more than one marketplace that rents out this machine without asking \
               hostmux first. hostmux looks every few seconds who rents on each, and blocks the \
               others once it has seen a renter. Until then somebody can rent there too, and a \
               GPU then has two renters. hostmux cannot prevent that. It tells you at once, or \
               that it cannot tell, if a marketplace does not say which GPUs it rented out. It \
               ends neither rental, and lets nobody else in. You have to end one of the two, which can \
               cost you a refund and your standing on that marketplace."
            .to_owned(),
        source: None,
        only_on_demand_first: false,
    }
}

/// The id of that risk.
pub const TWO_WATCHED: &str = "two-watched";

/// What a build of hostmux can set up.
pub struct Kit {
    /// The list, with the state that each marketplace has in this build.
    pub marketplaces: Vec<Entry>,
    /// The recipes that this build has.
    pub recipes: Vec<Box<dyn Recipe>>,
    /// Whether this build can displace a renter.
    pub can_displace: bool,
    /// The marketplaces that could be chosen if this build was not made without
    /// them.
    pub left_out: BTreeSet<String>,
    /// What it can cost to watch more than one.
    pub two_watched: Risk,
    /// Where this build finds a newer one, or why it can use none.
    pub releases: Result<Place, String>,
}

impl Kit {
    /// The kit of this build.
    ///
    /// # Panics
    ///
    /// Never: a test reads the list that is built in.
    #[must_use]
    pub fn of_this_build() -> Self {
        let list = list::read(include_str!("../../marketplaces.yaml"));
        let kit = Self::new(
            list.expect("the list is read by a test"),
            is_in_this_build,
            recipes(),
        );
        Self {
            releases: Place::of_this_build(),
            ..kit
        }
    }

    /// A kit from a list, what a build leaves in, and its recipes.
    #[must_use]
    pub fn new(
        mut marketplaces: Vec<Entry>,
        is_in_build: fn(&str) -> bool,
        recipes: Vec<Box<dyn Recipe>>,
    ) -> Self {
        let mut left_out = BTreeSet::new();
        for entry in &mut marketplaces {
            if entry.state == State::Ready && !is_in_build(&entry.name) {
                left_out.insert(entry.name.clone());
                entry.state = State::ComingSoon;
                entry.reason = Some("this build was made without it".to_owned());
            }
        }
        Self {
            marketplaces,
            recipes,
            can_displace: cfg!(feature = "priority"),
            left_out,
            two_watched: two_watched(),
            // Only the build itself knows the real ones. A kit that is made up never asks them.
            releases: Err("this kit knows no releases".to_owned()),
        }
    }

    /// A marketplace by its name.
    #[must_use]
    pub fn entry(&self, name: &str) -> Option<&Entry> {
        self.marketplaces.iter().find(|entry| entry.name == name)
    }

    /// Whether this build can connect a marketplace.
    #[must_use]
    pub fn has_recipe(&self, name: &str) -> bool {
        self.recipe(name).is_some()
    }

    /// A marketplace's recipe, if this build has it.
    #[must_use]
    pub fn recipe(&self, name: &str) -> Option<&dyn Recipe> {
        let mut recipes = self.recipes.iter();
        recipes
            .find(|recipe| recipe.marketplace() == Some(name))
            .map(|recipe| &**recipe)
    }

    /// The chosen marketplaces that this build can connect, in the list's order.
    fn connected<'a>(
        &'a self,
        choices: &'a Choices,
    ) -> impl Iterator<Item = (&'a Entry, &'a dyn Recipe, &'a Choice)> {
        self.marketplaces.iter().filter_map(|entry| {
            let choice = choices.chosen.get(&entry.name)?;
            Some((entry, self.recipe(&entry.name)?, choice))
        })
    }

    /// Whether hostmux would block GPUs on a marketplace that is chosen.
    #[must_use]
    pub fn watches(&self, choices: &Choices, at: At<'_>) -> bool {
        self.connected(choices)
            .any(|(_, recipe, _)| matches!(setting(recipe, choices, at), Some(Setting::Watched(_))))
    }

    /// Every step for these choices: the machine's own, and then each
    /// marketplace's. Nothing is planned for one that this build cannot connect.
    #[must_use]
    pub fn steps(&self, choices: &Choices, at: At<'_>) -> Vec<Step> {
        let mut connected: Vec<_> = self.connected(choices).collect();
        // One whose agent asks for each GPU comes after those that hostmux blocks, so
        // that its first renter does not keep a listing of theirs from being made.
        connected.sort_by_key(|(_, recipe, _)| {
            matches!(setting(*recipe, choices, at), Some(Setting::Cooperating(_)))
        });
        let settings = connected
            .iter()
            .filter_map(|(_, recipe, _)| setting(*recipe, choices, at));
        // What a refusal says depends on it.
        let comes_up = self.comes_up_by_hand(at.look);
        let need_runtime = connected.iter().filter(|(entry, ..)| entry.needs_runtime);
        let mut machine = Machine {
            need_runtime: need_runtime.map(|(entry, ..)| entry.name.clone()).collect(),
            ports: connected
                .iter()
                .flat_map(|(entry, ..)| {
                    let software = &entry.found_by;
                    entry.ports.iter().map(|port| (*port, software.clone()))
                })
                .collect(),
            settings: settings.collect(),
            checks: Vec::new(),
            can_look: self.releases.is_ok(),
            kept_down_by: comes_up.clone().err(),
        };
        machine.checks = machine.checks();
        for (_, recipe, _) in &connected {
            let name = recipe.marketplace().map(str::to_owned);
            let kept = recipe.kept().into_iter();
            machine
                .checks
                .extend(kept.map(|kept| service::CheckSetting {
                    step: kept.step.to_owned(),
                    marketplaces: name.clone().into_iter().collect(),
                }));
        }
        let mut steps = machine.steps(choices, at);
        let is_known = |name: &str| self.has_recipe(name);
        let title = |name: &str| asking::called(self, name);
        if let Some(why) = asking::that_stay(at.look, &is_known, &title) {
            let settings = steps
                .iter_mut()
                .filter(|it| it.id == machine::SETTINGS_STEP);
            settings.for_each(|step| step.says = format!("{}. {why}", step.says));
        }
        let is_watched = |it: &(&Entry, &dyn Recipe, &Choice)| {
            matches!(setting(it.1, choices, at), Some(Setting::Watched(_)))
        };
        let goes_on = connected.iter().any(is_watched);
        let wanted = machine::settings_text(choices, &machine.settings, &machine.checks);
        let mut theirs = Vec::new();
        for entry in &self.marketplaces {
            if !choices.chosen.contains_key(&entry.name) {
                let recipe = self.recipe(&entry.name);
                theirs.extend(recipe.into_iter().flat_map(Recipe::steps_without));
            }
        }
        for (entry, recipe, choice) in connected {
            let made = listing(entry, recipe, choice).filter(|listing| listing.created);
            theirs.extend(recipe.steps(choices, at).into_iter().map(|step| Step {
                listing: made.clone().filter(|_| step.phase == Phase::List),
                ..step
            }));
        }
        // What refuses there refuses without the settings too.
        let mut conditions: Vec<Rc<Read>> = Vec::new();
        for step in theirs.iter_mut().filter(|it| it.phase == Phase::PreFlight) {
            let probe = std::mem::replace(&mut step.probe, Box::new(|_, _| Probe::Satisfied));
            let probe = Rc::new(probe);
            conditions.push(probe.clone());
            step.probe = Box::new(move |look, record| probe(look, record));
        }
        steps.push(self.watched_step(goes_on, comes_up, conditions, wanted));
        steps.extend(theirs);
        steps
    }

    /// The steps of the part of setup that installs software, if any is missing: the machine's
    /// own base first, and once that is there, what the chosen marketplaces need of their own.
    /// The rest of setup can be planned only after it, so it is a run by itself. One marketplace's
    /// installer is run at a time: each can start Docker again and leave something that goes on.
    #[must_use]
    pub fn part(&self, choices: &Choices, at: At<'_>) -> Option<Vec<Step>> {
        let record = Record::read(at.look).unwrap_or_default();
        let mut theirs = Vec::new();
        let mut there = BTreeSet::new();
        let mut needs_runtime = false;
        for (entry, recipe, _) in self.connected(choices) {
            needs_runtime |= entry.needs_runtime;
            match recipe.install(choices, at) {
                Some(it) if !it.is_there || base::is_begun(&record, &it.step.id) => theirs.push(it),
                Some(_) => drop(there.insert(entry.name.as_str())),
                None => {}
            }
        }
        let is_brought = theirs.iter().any(|it| it.brings_docker);
        theirs.truncate(1);
        let base = base::steps(at.look, &record, is_brought, needs_runtime);
        if base.is_empty() && theirs.is_empty() {
            return None;
        }
        let has_base = base.is_empty();
        let mut steps = self.steps(choices, at);
        steps.retain(|step| {
            BEFORE_AN_INSTALL.contains(&step.id.as_str())
                || (has_base && step.id == machine::DRIVER_STEP)
                // What one that is there already does now can be in the way of the next one.
                || (has_base
                    && step.phase == Phase::PreFlight
                    && step.marketplace.as_deref().is_some_and(|it| there.contains(it)))
        });
        match has_base {
            true => steps.extend(theirs.into_iter().map(|it| it.step)),
            false => steps.extend(base),
        }
        Some(steps)
    }

    /// The names of the steps that install software, which an answers file accepts by.
    #[must_use]
    pub fn installs(&self) -> Vec<String> {
        let own = base::STEPS.iter().map(|id| (*id).to_owned());
        let theirs = self
            .marketplaces
            .iter()
            .filter(|it| self.has_recipe(&it.name));
        let theirs = theirs.map(|it| format!("install-{}", it.name));
        own.chain(theirs).collect()
    }

    /// Every step that can be looked at again, the machine's own first, each with its
    /// marketplace.
    #[must_use]
    pub fn kept(&self) -> Vec<(Option<&str>, Kept)> {
        let own = machine::kept().into_iter().map(|kept| (None, kept));
        let theirs = self.recipes.iter().flat_map(|recipe| {
            let kept = recipe.kept().into_iter();
            kept.map(|kept| (recipe.marketplace(), kept))
        });
        own.chain(theirs).collect()
    }

    /// The step that looks whether the coordinator knows a marketplace that this
    /// build knows nothing of. New settings would leave it out. The blocks on one that it
    /// watches would stay without anybody being told, and the agent of one that asks could ask
    /// for nothing any more. `goes_on` says that the coordinator will watch one that this
    /// build knows, `conditions` are the marketplaces' own, and `wanted` are the settings that
    /// setup is to write.
    fn watched_step(
        &self,
        goes_on: bool,
        comes_up: ComesUp,
        conditions: Vec<Rc<Read>>,
        wanted: String,
    ) -> Step {
        let recipes = self.recipes.iter().filter_map(|it| it.marketplace());
        let known: BTreeSet<String> = recipes.map(str::to_owned).collect();
        let entries = self.marketplaces.iter();
        let titles: BTreeMap<String, String> = entries
            .map(|entry| (entry.name.clone(), entry.title.clone()))
            .collect();
        let probe = move |look: &dyn Look, record: &Record| {
            // Settings that cannot be read or used are for the step that writes them.
            let entries = match look.find(service::SETTINGS) {
                Ok(Found::File(file)) => service::entries(&file.bytes),
                // Blocks do not go with the file. Setup wrote down what it had in it.
                Ok(Found::Nothing) => {
                    let text = record.settled_text(service::SETTINGS);
                    service::entries(text.unwrap_or("{}").as_bytes())
                }
                _ => return Probe::Satisfied,
            };
            let entries = entries.unwrap_or_default();
            // An uninstall that was stopped may have removed its part of the record, and
            // setup forgets what it found.
            let found = record.elsewhere.iter().flat_map(|it| &it.found);
            let found: Vec<&str> = found.map(String::as_str).collect();
            if !goes_on && !found.is_empty() {
                return Probe::Blocked(format!(
                    "an uninstall that was stopped found something of hostmux's on a marketplace, \
                     and setup would forget it: {} Run `hostmux uninstall` to its end first",
                    found.join(" ")
                ));
            }
            let mut watched = entries.iter().filter(|it| it.is_watched);
            match watched.find(|it| !known.contains(&it.name)) {
                None => {
                    let is_known = |name: &str| known.contains(name);
                    let title = |name: &str| {
                        let title = titles.get(name).cloned();
                        title.unwrap_or_else(|| format!("`{name}`"))
                    };
                    let can_begin_anew = || {
                        let there = match look.find(service::SETTINGS) {
                            Ok(Found::File(file)) => file.bytes,
                            _ => Vec::new(),
                        };
                        let there = String::from_utf8_lossy(&there);
                        let mut conditions = conditions.iter();
                        record.not_from_setup(&there, &wanted).is_none()
                            && conditions.all(|probe| probe(look, record) == Probe::Satisfied)
                    };
                    match asking::look_for(look, &is_known, &title, &comes_up, &can_begin_anew) {
                        None => Probe::Satisfied,
                        Some(Asking::There(why)) => Probe::Blocked(why),
                        Some(Asking::Untold(why)) => Probe::Unknown(why),
                    }
                }
                Some(it) => {
                    let title = titles.get(&it.name).map_or("a marketplace", String::as_str);
                    Probe::Blocked(format!(
                        "the coordinator watches {title}, and this build of hostmux was made \
                         without it. Setup would end that, and blocks that hostmux has there would \
                         stay. Use a build that has it, or run `hostmux uninstall` first"
                    ))
                }
            }
        };
        Step {
            id: WATCHED_STEP.to_owned(),
            marketplace: None,
            phase: Phase::PreFlight,
            says: "This build knows every marketplace that the coordinator knows".to_owned(),
            risks: Vec::new(),
            cannot_be_undone: None,
            listing: None,
            probe: Box::new(probe),
        }
    }

    /// The listings that the host makes by hand, because this build makes none
    /// there. One whose values cannot be told is a step that is blocked.
    #[must_use]
    pub fn by_hand(&self, choices: &Choices, look: &dyn Look) -> Vec<ByHand> {
        let connected = self.connected(choices).filter(|(_, recipe, choice)| {
            choice.listing.is_some_and(ListingChoice::has_values) && !recipe.can_list()
        });
        connected
            .filter_map(|(entry, recipe, _)| {
                Some(ByHand {
                    marketplace: entry.title.clone(),
                    place: entry.ends_at.clone(),
                    terms: recipe.terms(choices, look).ok()?,
                })
            })
            .collect()
    }

    /// The risks that these choices bring, each of which the host accepts by
    /// itself. A marketplace that this build cannot connect brings none yet.
    #[must_use]
    pub fn risks<'a>(&'a self, choices: &'a Choices) -> Vec<&'a Risk> {
        let is_on = |risk: &&Risk| {
            !risk.only_on_demand_first || choices.priority == Priority::OnDemandFirst
        };
        let connected = self.connected(choices);
        connected
            .flat_map(|(entry, ..)| entry.risks.iter().filter(is_on))
            .chain(self.risk_of_two(choices))
            .collect()
    }

    /// The risk of two that are watched, if these choices have as many.
    #[must_use]
    pub fn risk_of_two(&self, choices: &Choices) -> Option<&Risk> {
        let watched = self.connected(choices).filter(|(_, it, _)| it.is_watched());
        (watched.count() > 1).then_some(&self.two_watched)
    }

    /// What the installers of marketplaces that are not chosen left. See [`Recipe::left_aside`].
    pub fn left_aside(&self, choices: &Choices, look: &dyn Look) -> Vec<String> {
        let entries = self.marketplaces.iter();
        let others = entries.filter(|it| !choices.chosen.contains_key(&it.name));
        let recipes = others.filter_map(|it| self.recipe(&it.name));
        recipes.filter_map(|it| it.left_aside(look)).collect()
    }

    /// Another plan is made. See [`Recipe::plan_anew`].
    pub fn plan_anew(&self) {
        self.recipes.iter().for_each(|it| it.plan_anew());
    }

    /// A marketplace's own installer. See [`Recipe::installer`].
    ///
    /// # Errors
    ///
    /// Says why there is none.
    pub fn installer(&self, marketplace: &str) -> Result<Vec<u8>, String> {
        let recipe = self.recipe(marketplace);
        recipe.map_or(
            Err("this build does not know it".to_owned()),
            Recipe::installer,
        )
    }

    /// Makes a listing. See [`Recipe::list`].
    ///
    /// # Errors
    ///
    /// Says whether it can be there all the same.
    pub fn list(
        &self,
        offer: &Offer,
        at: At<'_>,
        may_send: &dyn Fn() -> Result<(), NotMade>,
    ) -> Result<Vec<String>, NotMade> {
        match self.recipe(&offer.marketplace) {
            Some(recipe) => recipe.list(offer, at, may_send),
            None => Err(NotMade::Refused("this build does not know it".to_owned())),
        }
    }

    /// The listings that these choices make or keep.
    #[must_use]
    pub fn listings(&self, choices: &Choices) -> Vec<Listing> {
        let connected = self.connected(choices);
        connected
            .filter_map(|(entry, recipe, choice)| listing(entry, recipe, choice))
            .collect()
    }
}

/// The recipes of this build. CDAQ's is not built yet.
fn recipes() -> Vec<Box<dyn Recipe>> {
    vec![
        #[cfg(feature = "vast")]
        Box::new(vast::VastRecipe::of_this_build()),
        #[cfg(feature = "clore")]
        Box::new(clore::CloreRecipe::of_this_build()),
        #[cfg(feature = "lium")]
        Box::new(lium::LiumRecipe::of_this_build()),
    ]
}

/// What a chosen marketplace adds to the coordinator's settings: what is there already, or
/// what its recipe makes of the choices.
fn setting(recipe: &dyn Recipe, choices: &Choices, at: At<'_>) -> Option<Setting> {
    let choice = choices.chosen.get(recipe.marketplace()?)?;
    let there = choice.setting.clone();
    there.or_else(|| recipe.setting(choices, at))
}

/// The listing that a choice makes or keeps.
fn listing(entry: &Entry, recipe: &dyn Recipe, choice: &Choice) -> Option<Listing> {
    let created = match choice.listing? {
        listing if listing.has_values() && !recipe.can_list() => return None,
        ListingChoice::Create | ListingChoice::Change => true,
        ListingChoice::Keep => false,
        ListingChoice::Later => return None,
    };
    Some(Listing {
        marketplace: entry.title.clone(),
        created,
        ends_at: entry.ends_at.clone(),
    })
}

/// The build setting of each marketplace. One without a setting is in every
/// build.
fn is_in_this_build(name: &str) -> bool {
    let settings = [
        ("vast", cfg!(feature = "vast")),
        ("clore", cfg!(feature = "clore")),
        ("lium", cfg!(feature = "lium")),
    ];
    let mut settings = settings.iter();
    settings.all(|(it, is_in)| *it != name || *is_in)
}
