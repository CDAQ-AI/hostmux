//! What setup did so that the machine can be shared, looked at again and again.
//!
//! Another marketplace's software can undo it. Each step that was applied has a check,
//! which reads the machine and nothing else: it asks no marketplace and changes nothing,
//! and the coordinator never repairs. A step that no longer holds stops new holds that
//! depend on it. Whoever has a GPU keeps it.
//!
//! A check that fails to find out says nothing about its step: what was known of the
//! step stays.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use super::{Alert, Coordinator, State};
use crate::clock::Timestamp;
use crate::coordinator::book::Drift;
use crate::names::Marketplace;

/// How long to wait between two looks while every step holds.
pub const PACE: Duration = Duration::from_secs(180);

/// How far apart two looks are that say that a step no longer holds. A file can be missing
/// for a moment while it is replaced.
pub const SURE: Duration = Duration::from_secs(30);

/// What a look at one step found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Finding {
    /// The step is as setup left it.
    Holds,
    /// It is not, and what is wrong.
    Drifted(String),
    /// It cannot be told, and why. This is neither a yes nor a no.
    Unclear(String),
}

/// One applied step, and how to look at it.
pub struct Check {
    /// The step's name.
    pub step: String,
    /// What the step does, in a sentence.
    pub says: String,
    /// The marketplaces that need it.
    pub serves: BTreeSet<Marketplace>,
    /// The command with which the host puts it right.
    pub fix: String,
    /// Looks at it. It can take as long as a command does, and nothing waits for it.
    pub probe: Box<dyn Fn() -> Finding + Send + Sync>,
}

/// What the checks found so far, but for what the book keeps.
#[derive(Debug, Default)]
pub(super) struct Looks {
    /// The steps that one look found wrong, and when that was.
    suspects: BTreeMap<String, Duration>,
    /// The steps of which nothing can be told, since when, and why.
    pub(super) unclear: BTreeMap<String, (Timestamp, String)>,
    /// The drifted steps of which this process has told the host. A restart tells again of
    /// what is still wrong.
    told: BTreeSet<String>,
    /// When all of them were looked at last.
    pub(super) at: Option<Timestamp>,
}

impl Coordinator {
    /// Looks at every step that setup applied, and says after how long to look again. It
    /// reads the machine alone, and holds no lock while it does.
    pub fn check(&self) -> Duration {
        let checks = &self.parts.checks;
        let findings: Vec<Finding> = checks.iter().map(|check| (check.probe)()).collect();
        let now = self.parts.clock.now();
        let elapsed = self.parts.clock.elapsed();
        let mut state = self.state();
        let State {
            book,
            looks,
            unsaved,
            ..
        } = &mut *state;
        looks.at = Some(now);
        for (check, finding) in checks.iter().zip(findings) {
            let step = &check.step;
            if !matches!(finding, Finding::Unclear(_)) {
                looks.unclear.remove(step);
            }
            match finding {
                Finding::Unclear(why) => {
                    let since = looks.unclear.get(step).map_or(now, |(since, _)| *since);
                    looks.unclear.insert(step.clone(), (since, why));
                }
                Finding::Holds => {
                    looks.suspects.remove(step);
                    looks.told.remove(step);
                    if book.drifted.remove(step).is_some() {
                        *unsaved = true;
                        self.parts.alerts.raise(&Alert::Repaired {
                            step: step.clone(),
                            marketplaces: check.serves.iter().cloned().collect(),
                        });
                    }
                }
                Finding::Drifted(why) => {
                    let first = *looks.suspects.entry(step.clone()).or_insert(elapsed);
                    match book.drifted.get_mut(step) {
                        Some(known) if known.why == why => {}
                        Some(known) => {
                            known.why.clone_from(&why);
                            *unsaved = true;
                        }
                        None if elapsed < first + SURE => continue,
                        None => {
                            let why = why.clone();
                            let drift = Drift { since: now, why };
                            book.drifted.insert(step.clone(), drift);
                            *unsaved = true;
                        }
                    }
                    if looks.told.insert(step.clone()) {
                        self.parts.alerts.raise(&Alert::RepairNeeded {
                            step: step.clone(),
                            marketplaces: check.serves.iter().cloned().collect(),
                            why,
                            fix: check.fix.clone(),
                        });
                    }
                }
            }
        }
        // While something is wrong, the end of it is to be seen soon.
        let is_calm = looks.suspects.is_empty() && book.drifted.is_empty();
        if state.unsaved {
            // Tried again at the next tick if it fails.
            let _ = self.save(&mut state);
        }
        self.announce(&mut state);
        if is_calm { PACE } else { SURE }
    }

    /// The drifted steps, each with its check.
    pub(super) fn drifted<'a>(
        &'a self,
        state: &'a State,
    ) -> impl Iterator<Item = (&'a Check, &'a Drift)> {
        let checks = self.parts.checks.iter();
        checks.filter_map(|check| Some((check, state.book.drifted.get(&check.step)?)))
    }

    /// Whether a hold of this marketplace's depends on a step that has drifted: one that
    /// serves it, or one that serves a marketplace on which its GPUs are to be blocked.
    /// `None` is for the host, who is to know of every one.
    pub(super) fn needs_repair(&self, state: &State, holder: Option<&Marketplace>) -> bool {
        let is_needed = |name: &Marketplace| {
            let mut watched = self.parts.adapters.iter();
            holder.is_none_or(|holder| holder == name)
                || watched.any(|adapter| adapter.marketplace() == name)
        };
        let mut drifted = self.drifted(state);
        drifted.any(|(check, _)| check.serves.iter().any(is_needed))
    }
}
