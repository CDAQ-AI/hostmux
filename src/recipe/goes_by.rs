//! Which settings the coordinator that runs goes by.
//!
//! It reads them only when it starts, and tells the host the digest of what it read. So
//! whoever has read the file on the disk can tell whether the coordinator has read the same.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::mem;
use std::sync::{Mutex, PoisonError};

use serde_json::Value;

use super::machine::{NAME, SETTINGS_STEP};
use crate::digest::sha256;
use crate::engine::host::{About, Found, HostError, Look, Package, Service};
use crate::engine::record::Record;
use crate::engine::{Plan, Probe, Step};
use crate::local::client::Silence;
use crate::machine::{Container, Gpu, Reading};
use crate::service;

/// Whether the coordinator goes by some settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GoesBy {
    /// By these.
    These,
    /// By others.
    Others,
    /// It answers and does not say, as an older one.
    Unsaid,
    /// It runs, and gives no answer to the question. One that has just started gives none before
    /// its first look has ended.
    Silent,
    /// It does not run, and systemd is about to start it. The next look can find it running, so
    /// whoever got this says that it does not run and does not look again.
    Starting,
    /// It does not run, as far as that can be told, so there is nobody to ask.
    Untold,
}

impl GoesBy {
    /// Asks it. `settings` have to be read before: if it then says that it goes by them, it did
    /// so at a moment at which they were on the disk.
    pub(crate) fn ask(look: &dyn Look, settings: &[u8]) -> Self {
        match look.read_coordinator(&service::socket(settings), STATUS) {
            Ok((200, status)) => Self::told(&status, settings),
            // Whoever needs to know that it does not run, or that nobody can tell, says so.
            _ => Self::unanswered(look),
        }
    }

    /// For a coordinator that gave no answer.
    fn unanswered(look: &dyn Look) -> Self {
        match look.service(NAME) {
            Ok(service) if service.is_active => Self::Silent,
            Ok(service) if service.is_changing => Self::Starting,
            _ => Self::Untold,
        }
    }

    /// By its answer to a status read.
    pub(crate) fn told(status: &Value, settings: &[u8]) -> Self {
        match status["settings_digest"].as_str() {
            Some(digest) if digest == sha256(settings) => Self::These,
            Some(_) => Self::Others,
            None => Self::Unsaid,
        }
    }
}

pub(super) const STATUS: &str = "/v1/status";

/// The machine, to read, for a plan. It keeps what became of the plan's question to the
/// coordinator, for each step that has to know. A step can only say that it holds, and to ask
/// once more takes as long again and can get another answer.
pub(crate) struct Heard<'a> {
    look: &'a dyn Look,
    answer: Mutex<Option<Result<(u16, Value), Silence>>>,
}

impl<'a> Heard<'a> {
    pub(crate) fn new(look: &'a dyn Look) -> Self {
        Self {
            look,
            answer: Mutex::new(None),
        }
    }

    /// Whether the coordinator said nothing of use when it was asked: it is [`GoesBy::Silent`],
    /// [`GoesBy::Starting`] or [`GoesBy::Unsaid`]. Nothing if it said which settings it goes
    /// by, or if no step had to know.
    pub(crate) fn nothing(&self) -> Option<GoesBy> {
        let answer = self.answer.lock().unwrap_or_else(PoisonError::into_inner);
        match answer.as_ref()? {
            Ok((200, status)) if status["settings_digest"].is_string() => None,
            Ok((200, _)) => Some(GoesBy::Unsaid),
            _ => match GoesBy::unanswered(self.look) {
                GoesBy::Untold => None,
                why => Some(why),
            },
        }
    }
}

/// The steps of a plan, to be done. The settings can be planned to be read once more because the
/// coordinator said that it goes by others. If it gives no answer when that step's turn comes,
/// that is no word that it has read them since, and the step is done as planned.
pub(crate) fn as_planned(steps: Vec<Step>, plan: &Plan) -> Vec<Step> {
    let mut steps = steps;
    for step in &mut steps {
        let mut planned = plan.steps.iter();
        let planned = planned.find(|it| it.id == SETTINGS_STEP && it.id == step.id);
        let Some(Probe::Needed(changes)) = planned.map(|it| it.probe.clone()) else {
            continue;
        };
        let nothing_yet = Box::new(|_: &dyn Look, _: &Record| Probe::Satisfied);
        let probe = mem::replace(&mut step.probe, nothing_yet);
        // Later looks are at what the step did, and at a coordinator that has just started.
        let is_first = Cell::new(true);
        step.probe = Box::new(move |look, record| {
            let is_first = is_first.replace(false);
            let heard = Heard::new(look);
            match probe(&heard, record) {
                Probe::Satisfied if is_first && heard.nothing().is_some() => {
                    Probe::Needed(changes.clone())
                }
                found => found,
            }
        });
    }
    steps
}

impl Look for Heard<'_> {
    fn is_root(&self) -> bool {
        self.look.is_root()
    }

    fn find(&self, path: &str) -> Result<Found, HostError> {
        self.look.find(path)
    }

    fn both_ends(&self, path: &str) -> Result<Vec<Vec<u8>>, HostError> {
        self.look.both_ends(path)
    }

    fn leads_to(&self, path: &str) -> Result<Option<String>, HostError> {
        self.look.leads_to(path)
    }

    fn about(&self, path: &str) -> Result<Option<About>, HostError> {
        self.look.about(path)
    }

    fn free_space(&self, path: &str) -> Result<u64, HostError> {
        self.look.free_space(path)
    }

    fn entries(&self, path: &str) -> Result<Vec<String>, HostError> {
        self.look.entries(path)
    }

    fn is_this_program(&self, path: &str) -> Result<bool, HostError> {
        self.look.is_this_program(path)
    }

    fn digest(&self, path: &str) -> Result<Option<String>, HostError> {
        self.look.digest(path)
    }

    fn is_locked(&self, directory: &str) -> Result<bool, HostError> {
        self.look.is_locked(directory)
    }

    fn variable(&self, name: &str) -> Option<String> {
        self.look.variable(name)
    }

    fn processor(&self) -> &'static str {
        self.look.processor()
    }

    fn has_command(&self, name: &str) -> bool {
        self.look.has_command(name)
    }

    fn gpus(&self) -> Result<Vec<Gpu>, HostError> {
        self.look.gpus()
    }

    fn on_gpus(&self) -> Result<(Reading, Vec<Container>), HostError> {
        self.look.on_gpus()
    }

    fn docker_runtimes(&self) -> Result<BTreeSet<String>, HostError> {
        self.look.docker_runtimes()
    }

    fn containers_of(&self, runtime: &str) -> Result<BTreeSet<String>, HostError> {
        self.look.containers_of(runtime)
    }

    fn containers(&self) -> Result<BTreeSet<String>, HostError> {
        self.look.containers()
    }

    fn packages(&self) -> Result<BTreeMap<String, Package>, HostError> {
        self.look.packages()
    }

    fn service(&self, name: &str) -> Result<Service, HostError> {
        self.look.service(name)
    }

    fn read_coordinator(&self, socket: &str, path: &str) -> Result<(u16, Value), Silence> {
        if path != STATUS {
            return self.look.read_coordinator(socket, path);
        }
        let mut heard = self.answer.lock().unwrap_or_else(PoisonError::into_inner);
        let answer = heard.get_or_insert_with(|| self.look.read_coordinator(socket, path));
        answer.clone()
    }
}
