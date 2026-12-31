//! The host's question about a period, answered.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::earnings::{Earned, Kept, Payout, Source, Trouble};
use super::money::Amount;
use super::tally::{Had, Tally, Time};
use super::{DAY, Day, Month, Why};
use crate::clock::Timestamp;
use crate::coordinator::book::Kind;
use crate::names::{Class, GpuId, Marketplace};

/// The most rentals in one answer. The latest are given.
pub const MOST_RENTALS: usize = 5000;
/// A day counts for what an hour earned if no more than this was left unrecorded, which is about
/// what some restarts take.
const MOST_MISSING: u64 = DAY / 100;

/// Seconds of GPUs. One GPU for an hour is 3600, and so are two for half an hour.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seconds {
    /// How long the machine was watched. It counts once, however many GPUs there are.
    pub recorded_s: u64,
    /// A renter had them, by marketplace.
    pub rented_s: BTreeMap<Marketplace, u64>,
    /// They were kept for a marketplace, without a renter.
    pub kept_s: u64,
    /// hostmux tested sharing with them.
    pub tested_s: u64,
    /// Nobody had them.
    pub idle_s: u64,
}

impl From<&Time> for Seconds {
    fn from(time: &Time) -> Self {
        Self {
            recorded_s: time.recorded,
            rented_s: time.rented.clone(),
            kept_s: time.kept,
            tested_s: time.tested,
            idle_s: time.idle,
        }
    }
}

/// A stretch of time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stretch {
    /// Its start.
    pub from: Timestamp,
    /// Its end.
    pub until: Timestamp,
}

/// A GPU in the period.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen {
    /// The GPU.
    pub gpu: GpuId,
    /// When the machine had it, as far as that was recorded.
    pub there: Vec<Stretch>,
}

/// A month whose file was set aside.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Aside {
    /// The month.
    pub month: Month,
    /// Why.
    pub why: Why,
    /// When the record goes on after one that was damaged, if it does in this period.
    pub goes_on_at: Option<Timestamp>,
}

/// One marketplace in the period.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Row {
    /// The marketplace.
    pub marketplace: Marketplace,
    /// How long its renters had GPUs, in seconds of GPUs.
    pub rented_s: u64,
    /// That as a part of everything that was recorded, from 0 to 1.
    pub share: Option<f64>,
    /// How many rentals there were, also such as began earlier or go on.
    pub rentals: usize,
    /// How long a rental in the middle lasted, of those that ended in the period.
    pub median_s: Option<u64>,
    /// How long the longest of those lasted.
    pub longest_s: Option<u64>,
}

/// One day.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DayRow {
    /// The day, in UTC.
    pub day: Day,
    /// Who had the GPUs.
    #[serde(flatten)]
    pub seconds: Seconds,
}

/// Somebody who had GPUs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rental {
    /// Names it.
    pub id: String,
    /// The marketplace.
    pub marketplace: Marketplace,
    /// The GPUs.
    pub gpus: Vec<GpuId>,
    /// The kind of renter.
    pub class: Class,
    /// Whether a renter had them, or they were kept or tested with.
    pub kind: Kind,
    /// Since when.
    pub since: Timestamp,
    /// Until when. Nothing if they had them still when the period, or the record, ended.
    pub ended: Option<Timestamp>,
}

impl From<Had> for Rental {
    fn from(had: Had) -> Self {
        Self {
            id: had.span.id,
            marketplace: had.span.marketplace,
            gpus: had.span.gpus,
            class: had.span.class,
            kind: had.span.kind,
            since: had.span.since,
            ended: had.ended,
        }
    }
}

/// What one marketplace says that was earned there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Earnings {
    /// The marketplace.
    pub marketplace: Marketplace,
    /// When it said so. Nothing if it has said nothing yet.
    pub read_at: Option<Timestamp>,
    /// Why the last attempt to read it brought nothing, if so. The figures are then older.
    pub trouble: Option<Trouble>,
    /// What every amount here is in.
    pub unit: Option<String>,
    /// All of the period. Nothing if there is no figure for any day of it.
    pub amount: Option<Amount>,
    /// The part of it that is an estimate.
    pub estimated: Amount,
    /// What an hour of a rented GPU earned.
    pub per_rented_hour: Option<Amount>,
    /// From how many days that is: those with a figure that were recorded almost whole.
    pub hour_is_of_days: usize,
    /// What was taken off already, in the marketplace's words. Nothing if it does not say.
    pub net_of: Option<String>,
    /// By day. A day without a figure is not here.
    pub days: BTreeMap<Day, Earned>,
    /// What the marketplace owes the host now, which can be for more than this machine.
    pub balance: Option<Amount>,
    /// The payouts in the period. Nothing if the marketplace does not list them.
    pub payouts: Option<Vec<Payout>>,
}

/// Amounts of one unit from every marketplace together.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Total {
    /// The unit.
    pub unit: String,
    /// All of it.
    pub amount: Amount,
    /// The part that is an estimate.
    pub estimated: Amount,
}

/// All that is known of a period.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Answer {
    /// The first day that was asked for, in UTC.
    pub from: Day,
    /// The last.
    pub to: Day,
    /// Since when the record has something of it.
    pub since: Option<Timestamp>,
    /// Until when.
    pub until: Option<Timestamp>,
    /// Every GPU that the record has in it.
    pub gpus: Vec<Seen>,
    /// The whole period together.
    pub total: Seconds,
    /// When nothing was recorded between the two, because the coordinator did not run or could
    /// not write.
    pub not_recorded: Vec<Stretch>,
    /// The months whose file was set aside.
    pub set_aside: Vec<Aside>,
    /// Why the record cannot be written now, if so.
    pub record_error: Option<String>,
    /// Every marketplace that is connected or had a renter.
    pub marketplaces: Vec<Row>,
    /// Every day of which something was recorded.
    pub days: Vec<DayRow>,
    /// Who had GPUs, in the order in which they began.
    pub rentals: Vec<Rental>,
    /// How many earlier ones are left out of that list. They are in every sum.
    pub rentals_left_out: usize,
    /// The marketplaces whose earnings are read.
    pub earnings: Vec<Earnings>,
    /// What was earned everywhere together, for each unit.
    pub earned: Vec<Total>,
}

impl Answer {
    /// Puts together what the record and the marketplaces say. `everyone` is connected.
    #[must_use]
    pub fn new(
        (from, to): (Day, Day),
        tally: Tally,
        record_error: Option<String>,
        everyone: &[Marketplace],
        kept: Vec<Kept>,
    ) -> Self {
        let mut names: Vec<&Marketplace> = everyone.iter().collect();
        names.extend(tally.total.rented.keys());
        let renters = tally.had.iter().filter(|it| it.span.kind == Kind::Renter);
        names.extend(renters.map(|it| &it.span.marketplace));
        names.sort();
        names.dedup();
        let marketplaces = names.into_iter().map(|name| row(name, &tally)).collect();
        let earnings = kept
            .into_iter()
            .map(|kept| earned(kept, (from, to), &tally));
        let earnings: Vec<Earnings> = earnings.collect();
        let mut earned: BTreeMap<&str, (Amount, Amount)> = BTreeMap::new();
        for it in &earnings {
            if let (Some(unit), Some(amount)) = (&it.unit, it.amount) {
                let sum = earned.entry(unit).or_default();
                sum.0 += amount;
                sum.1 += it.estimated;
            }
        }
        let earned = earned.into_iter().map(|(unit, (amount, estimated))| Total {
            unit: unit.to_owned(),
            amount,
            estimated,
        });
        let earned = earned.collect();
        let left_out = tally.had.len().saturating_sub(MOST_RENTALS);
        let days = tally.days.iter().map(|(day, time)| DayRow {
            day: *day,
            seconds: time.into(),
        });
        let gaps = tally.gaps.iter();
        let aside = tally.aside.iter();
        Self {
            from,
            to,
            since: tally.since,
            until: tally.until,
            gpus: tally
                .gpus
                .into_iter()
                .map(|(gpu, there)| Seen {
                    gpu,
                    there: there
                        .into_iter()
                        .map(|(from, until)| Stretch { from, until })
                        .collect(),
                })
                .collect(),
            total: (&tally.total).into(),
            not_recorded: gaps
                .map(|(from, until)| Stretch {
                    from: *from,
                    until: *until,
                })
                .collect(),
            set_aside: aside
                .map(|(month, why, goes_on_at)| Aside {
                    month: *month,
                    why: *why,
                    goes_on_at: *goes_on_at,
                })
                .collect(),
            record_error,
            marketplaces,
            days: days.collect(),
            rentals: tally
                .had
                .into_iter()
                .skip(left_out)
                .map(Rental::from)
                .collect(),
            rentals_left_out: left_out,
            earnings,
            earned,
        }
    }
}

#[allow(clippy::cast_precision_loss)]
fn row(name: &Marketplace, tally: &Tally) -> Row {
    let rented_s = tally.total.rented.get(name).copied().unwrap_or(0);
    let all = tally.total.all();
    let is_its = |had: &&Had| had.span.marketplace == *name && had.span.kind == Kind::Renter;
    let its: Vec<&Had> = tally.had.iter().filter(is_its).collect();
    let long = its.iter().filter_map(|had| {
        let ended = had.ended?;
        Some(ended.unix() - had.span.since.unix())
    });
    let long: Vec<u64> = long.collect();
    Row {
        marketplace: name.clone(),
        rented_s,
        share: (all > 0).then(|| rented_s as f64 / all as f64),
        rentals: its.len(),
        longest_s: long.iter().copied().max(),
        median_s: median(long),
    }
}

/// The one in the middle, or halfway between the two that are.
pub(super) fn median(mut all: Vec<u64>) -> Option<u64> {
    all.sort_unstable();
    let half = all.len() / 2;
    let upper = *all.get(half)?;
    match all.len() % 2 {
        1 => Some(upper),
        _ => Some(u64::midpoint(all[half - 1], upper)),
    }
}

fn earned(kept: Kept, (from, to): (Day, Day), tally: &Tally) -> Earnings {
    let marketplace = kept.marketplace().clone();
    let read_at = kept.read_at;
    let trouble = kept.trouble;
    let Some(said) = kept.statement else {
        return Earnings {
            marketplace,
            read_at,
            trouble,
            unit: None,
            amount: None,
            estimated: Amount::default(),
            per_rented_hour: None,
            hour_is_of_days: 0,
            net_of: None,
            days: BTreeMap::new(),
            balance: None,
            payouts: None,
        };
    };
    let mut days = said.days;
    days.retain(|day, _| (from..=to).contains(day));
    let sum = |days: &mut dyn Iterator<Item = &Earned>| days.map(|it| it.amount).sum::<Amount>();
    let is_estimate = |it: &&Earned| it.source == Source::Estimated;
    // Both sides of the division are of the same days.
    let whole = days.iter().filter_map(|(day, earned)| {
        let time = tally.days.get(day)?;
        let is_whole = time.recorded + MOST_MISSING >= DAY;
        is_whole.then(|| {
            (
                earned.amount,
                time.rented.get(&marketplace).copied().unwrap_or(0),
            )
        })
    });
    let whole: Vec<(Amount, u64)> = whole.collect();
    let of_those: Amount = whole.iter().map(|it| it.0).sum();
    Earnings {
        read_at,
        trouble,
        amount: (!days.is_empty()).then(|| sum(&mut days.values())),
        estimated: sum(&mut days.values().filter(is_estimate)),
        per_rented_hour: of_those.per_hour(whole.iter().map(|it| it.1).sum()),
        hour_is_of_days: whole.len(),
        marketplace,
        unit: Some(said.unit),
        net_of: said.net_of,
        days,
        balance: said.balance,
        payouts: said.payouts.map(|mut payouts| {
            payouts.retain(|payout| (from..=to).contains(&payout.day));
            payouts
        }),
    }
}
