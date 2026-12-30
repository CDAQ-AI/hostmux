//! Making a listing, with the key that setup holds in memory for it.
//!
//! The coordinator has no part in this. Its key cannot do it, and it has no
//! [`Lister`].

use std::sync::{Arc, Mutex};

use serde::Deserialize;
use serde_json::{Map, Value};

use super::client::{Call, Client, Pace, Silence};
use super::probe::Answers;
use super::{AdapterError, Key, Verdict, lock};
use crate::clock::Clock;
use crate::engine::listing::{NotMade, Term};

/// Someone who can list a machine.
pub struct Lister {
    client: Client,
    answers: Mutex<Answers>,
}

impl Lister {
    /// A lister for this machine, with the setup key.
    ///
    /// # Errors
    ///
    /// Fails if the system has no certificates to know Vast by.
    pub fn new(
        address: &str,
        machine: u64,
        key: Key,
        clock: Arc<dyn Clock>,
        pace: Pace,
    ) -> Result<Self, String> {
        Ok(Self {
            client: Client::new(address, machine, key, clock, pace)?,
            answers: Mutex::default(),
        })
    }

    /// Whether the key can list a machine. It is asked once, about a machine that
    /// does not exist.
    ///
    /// # Errors
    ///
    /// Fails if Vast could not be asked.
    pub fn can_list(&self) -> Result<Verdict, AdapterError> {
        let until = self.client.now() + self.client.pace().call;
        lock(&self.answers).ask_pricing(&self.client, until)
    }

    /// Sends a listing with these values and no others, once. Gives how many
    /// renters' contracts Vast says it extended by it.
    ///
    /// # Errors
    ///
    /// Says whether Vast can have made it all the same.
    pub fn list(&self, terms: &[Term]) -> Result<Option<u64>, NotMade> {
        /// As Vast documents it: `msg` is there if `success` is false.
        #[derive(Deserialize)]
        struct Said {
            success: Option<bool>,
            extended: Option<u64>,
        }
        let mut body = Map::from_iter([("machine".to_owned(), self.client.machine().into())]);
        body.extend(
            terms
                .iter()
                .map(|term| (term.field.clone(), term.value.clone())),
        );
        let call = Call::List {
            body: Value::Object(body),
        };
        let until = self.client.now() + self.client.pace().call;
        let answer = match self.client.send(&call, until) {
            Ok(answer) => answer,
            Err(Silence::NotAsked(why)) => return Err(NotMade::Refused(why)),
            Err(Silence::Unclear(why)) => {
                return Err(NotMade::Unclear(format!("no answer came: {why}")));
            }
        };
        let said: Option<Said> = self.client.understood(&answer).ok();
        match (answer.status, said) {
            (200, Some(said)) if said.success == Some(true) => Ok(said.extended),
            (200, Some(said)) if said.success == Some(false) => Err(NotMade::Refused(format!(
                "Vast refused it: {}",
                self.client.said(&answer)
            ))),
            // A request that timed out on its way may have arrived.
            (400..=407 | 409..=499, _) => Err(NotMade::Refused(format!(
                "Vast refused it with {}: {}",
                answer.status,
                self.client.said(&answer)
            ))),
            (status @ 300..=399, _) => Err(NotMade::Unclear(format!(
                "Vast answered {status}: it has moved an address that hostmux asks, which needs a \
                 newer version of hostmux. Whether it made the listing it does not say"
            ))),
            (status, _) => Err(NotMade::Unclear(format!(
                "Vast's answer, with the status {status}, does not say whether it made it"
            ))),
        }
    }
}
