//! What the renters on Clore.ai paid, worked out.
//!
//! Clore.ai's API has no call for what a host earned. It says what each renter who is there pays
//! for a day. So each look of the coordinator's counts that price for the time since the look
//! before, less the fee that Clore.ai publishes. It is an estimate, and is marked as one wherever
//! it is shown. The wallet is not read.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};

use super::{Currency, NAME, Server};
use crate::clock::Timestamp;
use crate::file::{flush, replace};
use crate::names::Marketplace;
use crate::usage::earnings::{Earned, Earnings, NoStatement, PAID, Source, Statement};
use crate::usage::money::Amount;
use crate::usage::{DIRECTORY, Day, KEPT_DAYS};

/// What is taken off, as Clore.ai publishes it on
/// <https://docs.clore.ai/for-hosts/host-fees.md>, for the host to read.
pub const FEE: &str = "the fee that Clore.ai publishes: 5% on demand or 1.25% on the spot market, \
                       and 15% more if the renter does not pay in CLORE. What holding or locking \
                       CLORE takes off the fee is not known here";

const ON_DEMAND: f64 = 0.05;
const ON_SPOT: f64 = 0.0125;
const NOT_IN_CLORE: f64 = 0.15;

const FORMAT: u32 = 1;
/// How long a break between two looks may be, if the same renters are there before and after it.
const LONGEST_BREAK: u64 = 3600;
/// And if they are not.
const LONGEST_LOOK: u64 = 120;
/// How often it is written down at the least. After a crash, what came since is missing.
const WRITTEN: u64 = 300;
const DAY: u64 = 86_400;

/// The sum for a day in each currency. A day with none was seen, and nobody paid.
type Sums = BTreeMap<Currency, f64>;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Kept {
    format: u32,
    server: u64,
    days: BTreeMap<Day, Sums>,
    /// The last look.
    at: Option<Timestamp>,
    /// What those who were there then pay for a day, less the fee. Nothing if it was not clear.
    rates: Option<Vec<(Currency, f64)>>,
}

/// Counts what is paid, and tells it as the marketplace's earnings.
pub struct Meter {
    name: Marketplace,
    server: u64,
    file: Option<PathBuf>,
    kept: Mutex<(Kept, Option<Timestamp>)>,
}

/// What the renters who are there pay for a day, less the fee, or nothing if Clore.ai does not say
/// all of it.
fn rates(server: &Server) -> Option<Vec<(Currency, f64)>> {
    let base = match server.is_on_spot() {
        true => ON_SPOT,
        false => ON_DEMAND,
    };
    let rate = |tenant: &super::Tenant| {
        let currency: Currency = serde_json::from_value(tenant.currency.clone()?).ok()?;
        let price = tenant.price.as_ref()?.as_f64()?;
        let extra = match currency {
            Currency::Clore => 0.0,
            _ => NOT_IN_CLORE,
        };
        let is_price = price.is_finite() && price >= 0.0;
        is_price.then_some((currency, price * (1.0 - base - extra)))
    };
    if server.tenants().is_empty() && server.is_rented() {
        return None;
    }
    let mut rates: Vec<_> = server.tenants().iter().map(rate).collect::<Option<_>>()?;
    rates.sort_by(|one, other| one.0.cmp(&other.0).then(one.1.total_cmp(&other.1)));
    Some(rates)
}

impl Meter {
    /// One for this server, which goes on from what was written in the coordinator's directory.
    #[must_use]
    pub fn new(server: u64, state_directory: Option<PathBuf>) -> Self {
        let file = state_directory.map(|it| it.join(DIRECTORY).join(format!("{PAID}{NAME}.json")));
        let bytes = file.as_ref().and_then(|file| fs::read(file).ok());
        let kept: Option<Kept> = bytes.and_then(|bytes| serde_json::from_slice(&bytes).ok());
        let kept = kept.filter(|it| it.format == FORMAT && it.server == server);
        let empty = || Kept {
            format: FORMAT,
            server,
            ..Kept::default()
        };
        Self {
            name: Marketplace::try_from(NAME).expect("a valid name"),
            server,
            file,
            kept: Mutex::new((kept.unwrap_or_else(empty), None)),
        }
    }

    fn kept(&self) -> MutexGuard<'_, (Kept, Option<Timestamp>)> {
        // A sum that is half done is an estimate like any other.
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Counts what was paid since the last look.
    pub(super) fn see(&self, server: &Server, now: Timestamp) {
        let rates = rates(server);
        let mut guard = self.kept();
        let (kept, written) = &mut *guard;
        let gap = kept.at.map_or(0, |at| now.unix().saturating_sub(at.unix()));
        let is_same = kept.rates == rates;
        let most = match is_same {
            true => LONGEST_BREAK,
            false => LONGEST_LOOK,
        };
        if let Some(before) = kept.rates.as_ref().filter(|_| gap <= most) {
            let (mut from, until) = (now.unix() - gap, now.unix());
            loop {
                let day = Day::of(Timestamp::from_unix(from));
                let end = until.min((day.number() + 1) * DAY);
                let sums = kept.days.entry(day).or_default();
                for (currency, rate) in before {
                    *sums.entry(*currency).or_default() += rate * (end - from) as f64 / DAY as f64;
                }
                if end == until {
                    break;
                }
                from = end;
            }
        }
        kept.at = Some(now);
        kept.rates = rates;
        let oldest = Day::of(now).back(KEPT_DAYS);
        kept.days.retain(|day, _| *day >= oldest);
        let age = written.map(|at| now.unix().abs_diff(at.unix()));
        if !is_same || age.is_none_or(|age| age >= WRITTEN) {
            *written = Some(now);
            // Without it the estimate begins anew after a restart, and nothing else is lost.
            let _ = self.write(kept);
        }
    }

    fn write(&self, kept: &Kept) -> std::io::Result<()> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        if let Some(directory) = file.parent() {
            crate::usage::make(directory)?;
        }
        replace(file, &serde_json::to_vec(kept)?, flush)
    }
}

impl Earnings for Meter {
    fn marketplace(&self) -> &Marketplace {
        &self.name
    }

    fn about(&self) -> String {
        format!("server {}", self.server)
    }

    fn is_reported(&self) -> bool {
        false
    }

    /// A statement has one unit, and hostmux turns none into another. So it is in the one that was
    /// paid last, and a day on which another was paid as well has no figure, which is not zero. On
    /// how many days that is so, of all that are kept, goes along with the figures.
    fn read(&self, first: Day, last: Day) -> Result<Statement, NoStatement> {
        let guard = self.kept();
        let days = || guard.0.days.range(first..=last);
        let paid = days().rev().find_map(|(_, sums)| sums.keys().next_back());
        let unit = paid.copied().unwrap_or(Currency::Clore);
        let mut found = BTreeMap::new();
        for (day, sums) in days() {
            if sums.keys().any(|it| *it != unit) {
                continue;
            }
            let sum = sums.get(&unit).copied().unwrap_or_default();
            let amount = Amount::from_number(sum).map_err(|_| NoStatement::Failed {
                message: "what Clore.ai says that its renters pay cannot be an amount".to_owned(),
            })?;
            let earned = Earned {
                amount,
                source: Source::Estimated,
                gpu: None,
                storage: None,
                bandwidth: None,
            };
            found.insert(*day, earned);
        }
        let mut net_of = FEE.to_owned();
        for other in Currency::ALL.into_iter().filter(|it| *it != unit) {
            let days = guard.0.days.values();
            let days = days.filter(|sums| sums.contains_key(&other)).count();
            if days > 0 {
                let (other, unit) = (other.unit(), unit.unit());
                net_of += &format!(
                    ". On {days} of the days that hostmux kept, renters paid in {other}. Those \
                     days have no figure here, because this is in {unit} and hostmux turns no \
                     currency into another"
                );
            }
        }
        Ok(Statement {
            unit: unit.unit().to_owned(),
            net_of: Some(net_of),
            days: found,
            balance: None,
            payouts: None,
        })
    }

    fn forget(&self) {
        let mut kept = self.kept();
        kept.0 = Kept {
            format: FORMAT,
            server: self.server,
            ..Kept::default()
        };
        kept.1 = None;
    }
}
