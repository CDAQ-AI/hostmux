//! Asking Vast what a key may do.
//!
//! Vast shows a key's permissions nowhere that was found, but its refusals name
//! the one that is missing. So two calls that would write are made against
//! numbers that Vast gives nobody: a price for machine 0, and the end of
//! instance 0. There is nothing there to change, and the first names no price.
//!
//! Each is sent once in the life of a process, and nothing else in hostmux sends
//! them. Only a 429 lets one be sent again, since Vast then did not look at it:
//! [`MOST_SENT`] times at the most, and each time after the wait that Vast names.
//! Only the answers that were measured count. After any other, or none, it is
//! unknown what the key may do, and the coordinator does not take it.

use std::time::Duration;

use super::client::{Answer, Call, Client, Silence};
use super::{AdapterError, PERMISSIONS};

/// How often a question is sent if Vast answers each time that it came too soon.
const MOST_SENT: u32 = 4;

/// Whether a key can do something.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Verdict {
    /// Vast looked for what the call named, so the key may make it.
    Can,
    /// Vast said that it lacks the permission.
    Cannot,
    /// Vast answered with a redirect, so it was asked at an address that has moved.
    Moved,
    /// Vast's answer does not tell, or there was none.
    #[default]
    Unknown,
}

/// Said of a question that Vast answered with a redirect.
pub const MOVED: &str = "Vast has moved an address that hostmux asks. That needs a newer version of \
                         hostmux, and no other key";

/// What Vast lets a key do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyReport {
    /// List, unlist and price machines. The coordinator takes only a key that
    /// cannot.
    pub pricing: Verdict,
    /// Make and remove blocks. A key that can price is not asked about this.
    pub blocking: Verdict,
}

impl KeyReport {
    /// Whether Vast was asked at an address that has moved. That says nothing about the key.
    #[must_use]
    pub fn has_moved(&self) -> bool {
        [self.pricing, self.blocking].contains(&Verdict::Moved)
    }

    /// Why the coordinator does not take this key.
    #[must_use]
    pub fn objection(&self) -> Option<String> {
        let wanted = PERMISSIONS.join(", ");
        let unknown = |what: &str| {
            Some(format!(
                "Vast did not say whether the key can {what}, so the coordinator does not take \
                 it. Start the coordinator again, which asks once more. If this stays, make a new \
                 key with {wanted} alone"
            ))
        };
        match (self.pricing, self.blocking) {
            (Verdict::Moved, _) | (Verdict::Cannot, Verdict::Moved) => Some(MOVED.to_owned()),
            (Verdict::Can, _) => Some(format!(
                "the key can list, unlist and price machines, and the coordinator takes no such \
                 key. Make one with {wanted} alone. Then start the coordinator again"
            )),
            (Verdict::Unknown, _) => unknown("list, unlist and price machines"),
            (Verdict::Cannot, Verdict::Unknown) => unknown("make and remove blocks"),
            (Verdict::Cannot, Verdict::Cannot) => Some(format!(
                "the key lacks instance_write. It needs {wanted}. Then start the coordinator again"
            )),
            (Verdict::Cannot, Verdict::Can) => None,
        }
    }
}

/// A question, and what became of it.
#[derive(Default)]
struct Question {
    /// How often it was sent.
    sent: u32,
    verdict: Option<Verdict>,
}

/// The answers so far. A question that was sent has one, unless Vast did not
/// look at it.
#[derive(Default)]
pub(super) struct Answers {
    pricing: Question,
    blocking: Question,
}

impl Answers {
    /// What is known without asking, once it is everything.
    pub(super) fn report(&self) -> Option<KeyReport> {
        let pricing = self.pricing.verdict?;
        let blocking = match pricing {
            Verdict::Cannot => self.blocking.verdict?,
            _ => Verdict::Unknown,
        };
        Some(KeyReport { pricing, blocking })
    }

    /// Asks what was not asked yet.
    ///
    /// # Errors
    ///
    /// Fails if there was no time to send a question, which can be sent later. If
    /// Vast wants a longer pause before it looks at one, the key counts as
    /// refused until then.
    pub(super) fn ask(
        &mut self,
        client: &Client,
        until: Duration,
    ) -> Result<KeyReport, AdapterError> {
        let pricing = self.ask_pricing(client, until)?;
        if pricing == Verdict::Cannot {
            let is_there = (404, "no_such_instance");
            let call = Call::TryToDestroy;
            self.blocking
                .ask(client, &call, until, "instance_write", is_there)?;
        }
        Ok(self.report().expect("everything was asked"))
    }
}

impl Answers {
    /// Asks whether the key can list and price, and nothing else.
    ///
    /// # Errors
    ///
    /// As [`Answers::ask`].
    pub(super) fn ask_pricing(
        &mut self,
        client: &Client,
        until: Duration,
    ) -> Result<Verdict, AdapterError> {
        let is_there = (422, "No such machine");
        let call = Call::TryToPrice;
        self.pricing
            .ask(client, &call, until, "machine_write", is_there)
    }
}

impl Question {
    /// Sends it unless it is answered. No answer is one too.
    fn ask(
        &mut self,
        client: &Client,
        call: &Call,
        until: Duration,
        permission: &str,
        nothing_there: (u16, &str),
    ) -> Result<Verdict, AdapterError> {
        loop {
            if let Some(verdict) = self.verdict {
                return Ok(verdict);
            }
            let answer = match client.send(call, until) {
                Ok(answer) => Some(answer),
                Err(Silence::Unclear(_)) => None,
                Err(Silence::NotAsked(_)) if self.sent > 0 => {
                    return Err(AdapterError::Denied(
                        "Vast wants a longer pause before it says what the key can do. It is \
                         asked again by itself"
                            .to_owned(),
                    ));
                }
                Err(silence @ Silence::NotAsked(_)) => return Err(silence.into()),
            };
            self.sent += 1;
            let is_too_soon = answer.as_ref().is_some_and(|answer| answer.status == 429);
            if !is_too_soon || self.sent >= MOST_SENT {
                self.verdict = Some(verdict(answer, permission, nothing_there));
            }
        }
    }
}

fn verdict(answer: Option<Answer>, permission: &str, nothing_there: (u16, &str)) -> Verdict {
    let Some(answer) = answer else {
        return Verdict::Unknown;
    };
    let (status, words) = nothing_there;
    if answer.status == 401 && missing_permission(answer.text()).as_deref() == Some(permission) {
        Verdict::Cannot
    } else if answer.status == status && answer.text().contains(words) {
        Verdict::Can
    } else if (300..=399).contains(&answer.status) {
        Verdict::Moved
    } else {
        Verdict::Unknown
    }
}

/// The permission that a refusal names, as in "Your key lacks the
/// machine_write permission group which is required for this action."
pub(super) fn missing_permission(words: &str) -> Option<String> {
    let (_, after) = words.split_once("lacks the ")?;
    let (name, _) = after.split_once(" permission")?;
    let is_name = name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
    (is_name && !name.is_empty()).then(|| name.to_owned())
}
