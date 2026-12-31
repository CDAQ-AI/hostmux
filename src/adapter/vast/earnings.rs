//! What Vast says that this machine earned.
//!
//! Vast gives figures for each day, split into GPUs, storage and traffic, and what it owes the
//! account now. The same answer has the account's name, address and tax details. Those are not
//! read out of it, so they are nowhere to be shown, kept or logged. No refusal is repeated in
//! Vast's own words either.
//!
//! The reader has a client of its own. So a block never waits behind it.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use super::client::{Call, Client};
use super::probe::missing_permission;
use super::{Key, NAME, Pace, answers};
use crate::clock::Clock;
use crate::names::Marketplace;
use crate::usage::Day;
use crate::usage::earnings::{Earned, Earnings, NoStatement, Source, Statement};
use crate::usage::money::Amount;

/// The permission that the call needs, by Vast's name. It also lets a key read the account's
/// invoices.
pub const PERMISSION: &str = "billing_read";

/// What Vast's amounts are in.
const UNIT: &str = "USD";

/// How long Vast may take for a long period. Nobody waits for it.
const REQUEST: Duration = Duration::from_secs(30);
const CALL: Duration = Duration::from_secs(90);

/// Reads the earnings of one machine.
pub struct EarningsReader {
    name: Marketplace,
    client: Client,
}

impl EarningsReader {
    /// A reader with the coordinator's key. `address` is Vast's, but for tests.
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
        let pace = Pace {
            request: REQUEST,
            call: CALL,
            ..pace
        };
        Ok(Self {
            name: Marketplace::try_from(NAME).expect("a valid name"),
            client: Client::new(address, machine, key, clock, pace)?,
        })
    }
}

fn failed(message: impl Into<String>) -> NoStatement {
    NoStatement::Failed {
        message: message.into(),
    }
}

impl Earnings for EarningsReader {
    fn marketplace(&self) -> &Marketplace {
        &self.name
    }

    fn about(&self) -> String {
        format!("machine {}", self.client.machine())
    }

    fn is_reported(&self) -> bool {
        true
    }

    fn read(&self, first: Day, last: Day) -> Result<Statement, NoStatement> {
        let call = Call::Earnings {
            first: first.number(),
            last: last.number(),
        };
        let until = self.client.now() + self.client.pace().call;
        let answer = self.client.send(&call, until);
        // What went wrong on the way holds no answer of Vast's.
        let answer = answer
            .map_err(|silence| failed(crate::adapter::AdapterError::from(silence).to_string()))?;
        match answer.status {
            200 => {}
            401 | 403 => {
                return Err(match missing_permission(answer.text()) {
                    Some(permission) => NoStatement::NotPermitted { permission },
                    None => failed("Vast refused the key"),
                });
            }
            status => return Err(failed(format!("Vast answered {status}"))),
        }
        let said: answers::Earnings = self
            .client
            .understood(&answer)
            .map_err(|error| failed(error.to_string()))?;
        statement(said, self.client.machine(), (first, last))
    }
}

/// Puts Vast's answer in the form of every marketplace, if it is of this machine alone.
fn statement(
    said: answers::Earnings,
    machine: u64,
    (first, last): (Day, Day),
) -> Result<Statement, NoStatement> {
    let amount = |number: Option<f64>| {
        let amount = Amount::from_number(number.unwrap_or(0.0));
        amount.map_err(|_| failed("Vast gave an amount that cannot be one"))
    };
    let parts = |of: &answers::EarnedThere| {
        let bandwidth = amount(of.bwu_earn)? + amount(of.bwd_earn)?;
        Ok::<_, NoStatement>([amount(of.gpu_earn)?, amount(of.sto_earn)?, bandwidth])
    };
    if said.per_machine.iter().any(|it| it.machine_id != machine) {
        return Err(failed("Vast's answer is about other machines too"));
    }
    let mut days: BTreeMap<Day, [Amount; 3]> = BTreeMap::new();
    for it in &said.per_day {
        let sum = days.entry(Day::from_number(it.day)).or_default();
        for (sum, part) in sum.iter_mut().zip(parts(&it.earned)?) {
            *sum += part;
        }
    }
    // The two lists are of one period. If the days had more, they would be of the whole account.
    let of_days: Amount = days.values().flatten().copied().sum();
    let mut of_machine = Amount::default();
    for it in &said.per_machine {
        of_machine += parts(&it.earned)?.into_iter().sum();
    }
    let is_there = !said.per_machine.is_empty() || of_days == Amount::default();
    if !is_there || !of_days.is_near(of_machine, days.len().max(1)) {
        return Err(failed(
            "the days in Vast's answer do not add up to what it says of this machine",
        ));
    }
    let count = days.len();
    days.retain(|day, _| (first..=last).contains(day));
    if days.is_empty() && count > 0 {
        return Err(failed("Vast's answer is about other days"));
    }
    let days = days.into_iter().map(|(day, [gpu, storage, bandwidth])| {
        let earned = Earned {
            amount: gpu + storage + bandwidth,
            source: Source::Reported,
            gpu: Some(gpu),
            storage: Some(storage),
            bandwidth: Some(bandwidth),
        };
        (day, earned)
    });
    let balance = said.current.and_then(|current| current.balance);
    Ok(Statement {
        unit: UNIT.to_owned(),
        // Vast's documents do not say whether its fee is taken off.
        net_of: None,
        days: days.collect(),
        balance: match balance {
            Some(_) => Some(amount(balance)?),
            None => None,
        },
        payouts: None,
    })
}
