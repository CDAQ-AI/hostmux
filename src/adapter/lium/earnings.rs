//! What Lium says that this node earned.
//!
//! Lium gives figures for each day and node, and lists its payments to the account. hostmux adds
//! up the parts of a day and works out none. A day of which Lium does not know a part yet is left
//! out: no figure is no zero. The payments are read where no payout address is in the answer.
//!
//! The reader has a client of its own. So a pause never waits behind it.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;

use super::client::{Call, Client};
use super::{AdapterError, Key, NAME, Pace};
use crate::clock::Clock;
use crate::names::{Marketplace, NodeId};
use crate::usage::Day;
use crate::usage::earnings::{Earned, Earnings, NoStatement, Payout, Source, Statement};
use crate::usage::money::Amount;

/// What Lium's amounts are in.
const UNIT: &str = "USD";
/// The most days that one answer has.
const LONGEST: u64 = 90;

/// How long Lium may take for them. Nobody waits for it.
const REQUEST: Duration = Duration::from_secs(30);
const CALL: Duration = Duration::from_secs(180);

/// Reads the earnings of one node.
pub(super) struct EarningsReader {
    name: Marketplace,
    node: NodeId,
    client: Client,
}

#[derive(Deserialize)]
struct Answer<T> {
    success: bool,
    data: T,
}

#[derive(Deserialize)]
struct Days {
    idle_available: bool,
    rows: Vec<Row>,
}

#[derive(Deserialize)]
struct Row {
    date: String,
    node_id: String,
    rental_usd: f64,
    adjustments_usd: f64,
    // Null as long as Lium does not know it.
    idle_usd: Option<f64>,
    /// The idle pay is not final yet. An answer without the field says nothing of that.
    #[serde(default)]
    idle_settling: bool,
    rented_extra_usd: Option<f64>,
}

#[derive(Deserialize)]
struct Payments {
    payments: Vec<Payment>,
}

/// There is more in it, such as the transaction. That is not read out of it.
#[derive(Deserialize)]
struct Payment {
    at: String,
    status: String,
    amount_usd: f64,
}

impl EarningsReader {
    pub(super) fn new(
        address: &str,
        node: NodeId,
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
            client: Client::new((address, None), node.clone(), key, clock, pace)?,
            node,
        })
    }

    fn ask<T: serde::de::DeserializeOwned>(
        &self,
        call: &Call,
        until: Duration,
    ) -> Result<T, NoStatement> {
        let answer: Answer<T> = self.client.read(call, until).map_err(|error| match error {
            AdapterError::Denied(why) => failed(format!(
                "{why}. The key needs the scope read. Lium gives the figures of single nodes only \
                 to accounts that were made with an e-mail address or Google"
            )),
            other => failed(other.to_string()),
        })?;
        match answer.success {
            true => Ok(answer.data),
            false => Err(failed("Lium did not give the figures")),
        }
    }

    fn amount(number: f64) -> Result<Amount, NoStatement> {
        let amount = Amount::from_number(number);
        amount.map_err(|_| failed("Lium gave an amount that cannot be one"))
    }
}

fn failed(message: impl Into<String>) -> NoStatement {
    NoStatement::Failed {
        message: message.into(),
    }
}

/// The day at the start of a date or a time.
fn day(text: &str) -> Result<Day, NoStatement> {
    let day = text.get(..10).map(str::to_owned);
    let day = day.and_then(|day| Day::try_from(day).ok());
    day.ok_or_else(|| failed("Lium gave a day that cannot be one"))
}

impl Earnings for EarningsReader {
    fn marketplace(&self) -> &Marketplace {
        &self.name
    }

    fn about(&self) -> String {
        format!("node {}", self.node)
    }

    fn is_reported(&self) -> bool {
        true
    }

    fn read(&self, first: Day, last: Day) -> Result<Statement, NoStatement> {
        let until = self.client.now() + self.client.pace().call;
        let mut days: BTreeMap<Day, Option<Amount>> = BTreeMap::new();
        let mut end = last;
        loop {
            let start = end.back(LONGEST - 1).max(first);
            let said: Days = self.ask(&Call::Earned(start, end), until)?;
            if !said.idle_available {
                return Err(failed("Lium does not have the idle pay at hand now"));
            }
            for row in said.rows {
                let day = day(&row.date)?;
                if !(start..=end).contains(&day) {
                    return Err(failed("Lium's answer is about other days"));
                }
                if row.node_id != self.node.as_str() {
                    continue;
                }
                let sum = match (row.idle_usd, row.rented_extra_usd) {
                    (Some(idle), Some(extra)) if !row.idle_settling => {
                        let parts = [row.rental_usd, row.adjustments_usd, idle, extra];
                        let parts = parts.into_iter().map(Self::amount);
                        Some(parts.sum::<Result<Amount, NoStatement>>()?)
                    }
                    _ => None,
                };
                if days.insert(day, sum).is_some() {
                    return Err(failed("Lium gave two figures for one day"));
                }
            }
            if start <= first {
                break;
            }
            end = start.back(1);
        }
        let days = days.into_iter().filter_map(|(day, amount)| {
            let earned = Earned {
                amount: amount?,
                source: Source::Reported,
                gpu: None,
                storage: None,
                bandwidth: None,
            };
            Some((day, earned))
        });
        // What is kept of the payments is the last answer alone, so it is always for as long.
        let call = Call::Paid(last.back(LONGEST - 1), last);
        let paid: Payments = self.ask(&call, until)?;
        let payouts = paid.payments.into_iter().map(|it| {
            Ok(Payout {
                day: day(&it.at)?,
                amount: Self::amount(it.amount_usd)?,
                state: self.client.clean(&it.status),
            })
        });
        Ok(Statement {
            unit: UNIT.to_owned(),
            net_of: None,
            days: days.collect(),
            balance: None,
            payouts: Some(payouts.collect::<Result<_, NoStatement>>()?),
        })
    }
}
