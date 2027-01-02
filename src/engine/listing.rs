//! A listing as setup makes it: every value that a marketplace is sent, each with
//! where it came from.
//!
//! A listing is the host's money, so what is sent is built from the terms that the
//! plan shows and from nothing else. It is sent once. If no answer comes, it is
//! looked for and never sent again by itself.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::change::Keys;
use super::host::Look;
use crate::names::MachineId;

/// One value of a listing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Term {
    /// The marketplace's own name for it.
    pub field: String,
    /// The value, as it is sent or was read.
    pub value: Value,
    /// What it is, for the host.
    pub says: String,
    /// Where it came from.
    pub from: String,
}

/// A listing that is to be made, or to take the place of one that is there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Offer {
    /// The marketplace's short name.
    pub marketplace: String,
    /// The name that people know.
    pub title: String,
    /// The marketplace's number or ID for this machine.
    pub machine: MachineId,
    /// The values of the listing that is there, as far as the marketplace shows
    /// them. `None` if there is none.
    pub was: Option<Vec<Term>>,
    /// Every value that is sent.
    pub terms: Vec<Term>,
}

impl Offer {
    /// Each value on a line of its own, for the plan.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        let was = |field: &str| {
            let mut terms = self.was.iter().flatten();
            terms.find(|term| term.field == field)
        };
        let line = |term: &Term| {
            let was = match was(&term.field) {
                Some(was) => format!(", now {}", was.value),
                None if self.was.is_some() => {
                    format!(", and {} does not show what it is now", self.title)
                }
                None => String::new(),
            };
            format!(
                "{} = {}{}: {}. From: {}",
                term.field, term.value, was, term.says, term.from
            )
        };
        self.terms.iter().map(line).collect()
    }
}

/// Why a listing is not known to be there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotMade {
    /// The marketplace was not asked, or said no. Nothing changed there.
    Refused(String),
    /// It was asked, and it does not show the listing. It may be there, or come
    /// later.
    Unclear(String),
}

/// Whoever can make a listing.
pub trait Market {
    /// Sends the listing at most once, if the one that is there is still the one
    /// that the plan showed, and returns once the marketplace shows it. What comes
    /// back is for the host.
    ///
    /// # Errors
    ///
    /// Says whether it can be there all the same.
    fn list(&self, offer: &Offer, keys: &Keys, look: &dyn Look) -> Result<Vec<String>, NotMade>;

    /// The marketplace's own installer, as it was fetched, if it may be run now.
    ///
    /// # Errors
    ///
    /// Says why there is none.
    fn installer(&self, marketplace: &str, look: &dyn Look) -> Result<Vec<u8>, String>;
}
