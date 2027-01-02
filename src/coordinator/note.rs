//! An alert as a program is given it, and the last ones that were raised.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

use serde::Serialize;

use super::{Alert, Alerts};
use crate::adapter::AdapterError;
use crate::clock::{Clock, Timestamp};
use crate::names::{GpuId, Marketplace};
use crate::text::printable;

/// The version of a note's format.
const FORMAT: u32 = 1;
/// The most characters of a message. All of a note then fits into the pipe to a program,
/// whether or not that reads it.
const LONGEST: usize = 800;
/// How many of the last alerts are kept.
const KEPT: usize = 20;

/// An alert for a program. It holds no key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Note {
    /// The version of this format.
    pub format: u32,
    /// When it was raised.
    pub at: Timestamp,
    /// What kind of alert it is, in a word that stays the same.
    pub kind: &'static str,
    /// The marketplaces that it is about.
    pub marketplaces: Vec<Marketplace>,
    /// The GPU that it is about.
    pub gpu: Option<GpuId>,
    /// The step of setup that it is about.
    pub step: Option<String>,
    /// The command that puts it right, if one does.
    pub command: Option<String>,
    /// The alert in a sentence, for a person.
    pub message: String,
}

impl Note {
    /// An alert, raised at this time.
    #[must_use]
    pub fn new(alert: &Alert, at: Timestamp) -> Self {
        let (mut gpu, mut step, mut command) = (None, None, None);
        let (kind, marketplaces) = match alert {
            Alert::DoubleBooking {
                gpu: on,
                marketplaces,
            } => {
                gpu = Some(on.clone());
                ("double_booking", marketplaces.to_vec())
            }
            Alert::TooManyRented { marketplace, .. } => {
                ("double_booking", vec![marketplace.clone()])
            }
            Alert::Unhealthy {
                marketplace, error, ..
            } => {
                let kind = match error {
                    AdapterError::Unreachable(_) => "marketplace_unreachable",
                    AdapterError::Denied(_) => "key_refused",
                    AdapterError::Moved(_) | AdapterError::Failed(_) => "marketplace_failed",
                };
                (kind, vec![marketplace.clone()])
            }
            Alert::Recovered(name) => ("marketplace_recovered", vec![name.clone()]),
            Alert::Notice { marketplace, .. } => ("notice", vec![marketplace.clone()]),
            Alert::MachineUnreadable(_) => ("machine_unreadable", Vec::new()),
            Alert::MachineRecovered => ("machine_recovered", Vec::new()),
            Alert::GpuGone { gpu: gone, .. } => {
                gpu = Some(gone.clone());
                ("gpu_gone", Vec::new())
            }
            Alert::StorageFailed(_) => ("storage_failed", Vec::new()),
            Alert::UsageNotRecorded(_) => ("usage_not_recorded", Vec::new()),
            Alert::StillBlocked(name) => ("still_blocked", vec![name.clone()]),
            Alert::Unwatched(name) => ("not_watched", vec![name.clone()]),
            Alert::RepairNeeded {
                step: drifted,
                marketplaces,
                fix,
                ..
            } => {
                step = Some(drifted.clone());
                command = Some(fix.clone());
                ("repair_needed", marketplaces.clone())
            }
            Alert::Repaired {
                step: held,
                marketplaces,
            } => {
                step = Some(held.clone());
                ("repaired", marketplaces.clone())
            }
        };
        let message = printable(&alert.to_string());
        Self {
            format: FORMAT,
            at,
            kind,
            marketplaces,
            gpu,
            step,
            command,
            message: message.chars().take(LONGEST).collect(),
        }
    }
}

/// Keeps the last alerts, and passes each one on.
pub(super) struct Recent {
    clock: Arc<dyn Clock>,
    to: Arc<dyn Alerts>,
    notes: Mutex<VecDeque<Note>>,
}

impl Recent {
    pub(super) fn new(clock: Arc<dyn Clock>, to: Arc<dyn Alerts>) -> Self {
        Self {
            clock,
            to,
            notes: Mutex::default(),
        }
    }

    /// The last alerts, the oldest first.
    pub(super) fn notes(&self) -> Vec<Note> {
        let notes = self.notes.lock().unwrap_or_else(PoisonError::into_inner);
        notes.iter().cloned().collect()
    }
}

impl Alerts for Recent {
    fn raise(&self, alert: &Alert) {
        {
            let mut notes = self.notes.lock().unwrap_or_else(PoisonError::into_inner);
            if notes.len() == KEPT {
                notes.pop_front();
            }
            notes.push_back(Note::new(alert, self.clock.now()));
        }
        self.to.raise(alert);
    }
}
