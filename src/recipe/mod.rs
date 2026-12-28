//! What hostmux knows of each marketplace and of the machine itself, as recipes:
//! lists of steps behind one interface.
//!
//! No recipe is treated differently from another. What sets CDAQ, the sponsor,
//! apart is in the list and not in the code: it is first, it is labelled, and it is
//! marked at first until the host unmarks it.

pub mod list;
pub mod machine;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::Value;

use self::list::{Entry, Risk, State};
use self::machine::Machine;
use crate::engine::record::Listing;
use crate::engine::{Phase, Step};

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
    /// The one that is there stays as it is.
    Keep,
    /// The host makes one later.
    Later,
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
        f.write_str(match self {
            Self::File(_) => "File(..)",
            Self::Variable(_) => "Variable(..)",
        })
    }
}

/// What the host wants with one marketplace.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Choice {
    /// Its listing.
    pub listing: Option<ListingChoice>,
    /// What the host commits to, by name.
    pub commitments: BTreeMap<String, String>,
    /// Where its keys are, by name.
    pub keys: BTreeMap<String, KeySource>,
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
}

/// What a recipe adds to the coordinator's settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Setting {
    /// An entry of `watched`.
    Watched(Value),
    /// An entry of `cooperating`.
    Cooperating(Value),
}

/// The knowledge of one marketplace, or of the machine.
pub trait Recipe: Send + Sync {
    /// The marketplace's name. `None` for the machine.
    fn marketplace(&self) -> Option<&str>;

    /// Its steps, with the host's choices filled in. Making them reads and
    /// changes nothing: their probes do the reading.
    fn steps(&self, choices: &Choices) -> Vec<Step>;

    /// What it adds to the coordinator's settings.
    fn setting(&self, choices: &Choices) -> Option<Setting>;
}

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
        Self::new(
            list.expect("the list is read by a test"),
            is_in_this_build,
            // Vast's and CDAQ's own recipes are not built yet.
            Vec::new(),
        )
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

    fn recipe(&self, name: &str) -> Option<&dyn Recipe> {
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

    /// Every step for these choices: the machine's own, and then each
    /// marketplace's. Nothing is planned for one that this build cannot connect.
    #[must_use]
    pub fn steps(&self, choices: &Choices) -> Vec<Step> {
        let connected: Vec<_> = self.connected(choices).collect();
        let settings = connected
            .iter()
            .filter_map(|(_, recipe, _)| recipe.setting(choices));
        let machine = Machine {
            needs_runtime: connected.iter().any(|(entry, ..)| entry.needs_runtime),
            ports: connected
                .iter()
                .flat_map(|(entry, ..)| {
                    let software = &entry.found_by;
                    entry.ports.iter().map(|port| (*port, software.clone()))
                })
                .collect(),
            settings: settings.collect(),
        };
        let mut steps = machine.steps(choices);
        for (entry, recipe, choice) in connected {
            let made = listing(entry, choice).filter(|listing| listing.created);
            steps.extend(recipe.steps(choices).into_iter().map(|step| Step {
                listing: made.clone().filter(|_| step.phase == Phase::List),
                ..step
            }));
        }
        steps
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
            .collect()
    }

    /// The listings that these choices make or keep.
    #[must_use]
    pub fn listings(&self, choices: &Choices) -> Vec<Listing> {
        let connected = self.connected(choices);
        connected
            .filter_map(|(entry, _, choice)| listing(entry, choice))
            .collect()
    }
}

/// The listing that a choice makes or keeps.
fn listing(entry: &Entry, choice: &Choice) -> Option<Listing> {
    let created = match choice.listing? {
        ListingChoice::Create => true,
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
    name != "vast" || cfg!(feature = "vast")
}
