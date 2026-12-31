//! `usage` for the web page: the same answer of the coordinator's, put in the order in which the
//! page shows it.
//!
//! What is added up for the period is the coordinator's, and the sentences on it are those of
//! [`super::renters`]. What is here goes through its days and rentals: by week, one day after the
//! other, or along a strip for each GPU. A page draws these and works out nothing.

use std::collections::BTreeMap;

use serde_json::Value;

use super::known;
use super::renters::{self, Rows};
use super::status::title;
use crate::clock::{Clock, SystemClock, Timestamp};
use crate::coordinator::book::Kind;
use crate::engine::host::Look;
use crate::names::GpuId;
use crate::recipe::Kit;
use crate::recipe::machine::NAME;
use crate::text::printable;
use crate::usage::answer::{Answer, DayRow, Rental, Seen};
use crate::usage::earnings::{Earned, Payout, Source};
use crate::usage::money::Amount;
use crate::usage::{DAY, Day, KEPT_DAYS, Month};

pub use super::known::{Known, Recorded, Said};

/// The unit of the totals and the charts. What is in another one is listed beside them, because
/// hostmux has no rate of exchange.
pub const CHARTED: &str = "USD";
/// With more days than this, a column is of a week.
pub const MOST_COLUMNS: usize = 62;
/// Into how many parts a strip is divided at the most.
const GRAIN: u64 = 720;

/// The stretch of time that a page shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Period {
    /// The last 7 days, with today.
    Week,
    /// The last 14.
    #[default]
    Fortnight,
    /// All of the record.
    All,
}

impl Period {
    /// All of them, in the order in which they are offered.
    pub const ALL: [Self; 3] = [Self::Week, Self::Fortnight, Self::All];

    /// Its name in an address.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Week => "7",
            Self::Fortnight => "14",
            Self::All => "all",
        }
    }

    /// Its name for a person.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Week => "7 days",
            Self::Fortnight => "14 days",
            Self::All => "Since setup",
        }
    }

    const fn days(self) -> u64 {
        match self {
            Self::Week => 7,
            Self::Fortnight => 14,
            Self::All => KEPT_DAYS,
        }
    }

    const fn in_words(self) -> &'static str {
        match self {
            Self::Week => "in the last 7 days",
            Self::Fortnight => "in the last 14 days",
            Self::All => "since the record began",
        }
    }
}

/// What the charts show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Measure {
    /// Hours of GPUs.
    #[default]
    Hours,
    /// Money.
    Earned,
}

/// An amount with its unit, and how much of it is an estimate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sum {
    /// All of it.
    pub amount: Amount,
    /// The part that is an estimate.
    pub estimated: Amount,
    /// The unit.
    pub unit: String,
}

impl Sum {
    pub(super) fn plain(amount: Amount, unit: &str) -> Self {
        Self {
            amount,
            estimated: Amount::default(),
            unit: printable(unit),
        }
    }

    /// Whether some of it is an estimate.
    #[must_use]
    pub fn has_estimate(&self) -> bool {
        self.estimated != Amount::default()
    }

    /// The amount and its unit alone.
    #[must_use]
    pub fn text(&self) -> String {
        format!("{} {}", self.amount.shown(), self.unit)
    }

    /// The same, marked if some of it is an estimate.
    #[must_use]
    pub fn about(&self) -> String {
        let about = if self.has_estimate() { "about " } else { "" };
        format!("{about}{}", self.text())
    }

    /// The same without the unit.
    #[must_use]
    pub fn about_so_much(&self) -> String {
        let about = if self.has_estimate() { "about " } else { "" };
        format!("{about}{}", self.amount.shown())
    }

    /// The amount with what is an estimate.
    #[must_use]
    pub fn in_words(&self) -> String {
        match self.has_estimate() {
            false => self.text(),
            true if self.estimated == self.amount => format!("about {}, estimated", self.text()),
            true => format!(
                "about {}, of which {} is estimated",
                self.text(),
                self.estimated.shown()
            ),
        }
    }
}

/// What is read of a marketplace's earnings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Money {
    /// Nothing, and the host can turn it on.
    Off,
    /// Nothing, because this build cannot.
    Never,
    /// What the marketplace says.
    Read(Box<Read>),
}

/// What a marketplace says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Read {
    /// The period's sum. Nothing if there is no figure.
    pub sum: Option<Sum>,
    /// How many days of the period have no figure.
    pub no_figure: u64,
    /// What a rented hour earned.
    pub per_hour: Option<Sum>,
    /// What it owes the whole account now.
    pub balance: Option<Sum>,
    /// Its payouts in the period. Nothing if it lists none.
    pub payouts: Option<Vec<(Payout, Sum)>>,
    /// All of it in words, as `usage` says it.
    pub says: String,
    /// The last attempt failed, so what is here is older, or nothing.
    pub is_old: bool,
}

/// One marketplace.
#[derive(Clone, Debug, PartialEq)]
pub struct Who {
    /// Its short name.
    pub name: String,
    /// The name that people know.
    pub title: String,
    /// Where it is in the list of marketplaces, by which it has its colour, whoever else is shown.
    pub place: Option<usize>,
    /// How long its renters had GPUs, in seconds.
    pub rented_s: u64,
    /// The part of everything that was recorded.
    pub share: Option<f64>,
    /// How many rentals there were.
    pub rentals: usize,
    /// How long the one in the middle lasted.
    pub median_s: Option<u64>,
    /// How long the longest lasted.
    pub longest_s: Option<u64>,
    /// What it says that was earned.
    pub money: Money,
    /// How and when it pays, by its own page.
    pub pays: Option<&'static str>,
}

impl Who {
    /// What it earned in the period, if there is a figure.
    #[must_use]
    pub fn sum(&self) -> Option<&Sum> {
        match &self.money {
            Money::Read(read) => read.sum.as_ref(),
            _ => None,
        }
    }

    /// How that is said, with the days of which there is no figure.
    #[must_use]
    pub fn earned(&self, words: impl Fn(&Sum) -> String) -> Said {
        let days = match &self.money {
            Money::Read(read) => read.no_figure,
            _ => 0,
        };
        Said::money(self.sum(), days, words)
    }

    /// The same if the charts have it.
    #[must_use]
    pub fn charted(&self) -> Option<&Sum> {
        self.sum().filter(|sum| sum.unit == CHARTED)
    }
}

/// One marketplace's part of a column: what is solid, what is an estimate, and both in words.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Size {
    /// Seconds, or dollars. Below zero if more was taken back than earned.
    pub solid: f64,
    /// Dollars that are an estimate, which can be below zero too.
    pub estimated: f64,
    /// All of it.
    pub text: String,
}

impl Size {
    /// Both parts.
    #[must_use]
    pub fn all(&self) -> f64 {
        self.solid + self.estimated
    }

    /// The parts that are above zero, and how far the others are below it.
    #[must_use]
    pub fn reach(&self) -> (f64, f64) {
        let parts = [self.solid, self.estimated];
        let above = parts.iter().map(|it| it.max(0.0)).sum();
        (above, parts.iter().map(|it| (-it).max(0.0)).sum())
    }

    fn of(sum: &Sum) -> Self {
        Self {
            solid: (sum.amount - sum.estimated).size(),
            estimated: sum.estimated.size(),
            text: sum.in_words(),
        }
    }
}

/// A day, or the days of a week.
#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    /// The first day.
    pub first: Day,
    /// The last.
    pub last: Day,
    /// It is not over yet.
    pub is_open: bool,
    /// How much of it was recorded.
    pub record: Recorded,
    /// Seconds in which renters had GPUs, for each marketplace.
    pub rented_s: Vec<u64>,
    /// Seconds in which GPUs were kept, or tested with.
    pub kept_s: u64,
    /// Seconds in which nobody had them.
    pub idle_s: u64,
    /// Seconds that were not recorded, for every GPU, by how many there were.
    pub missing_gpu_s: u64,
    /// What was earned, for each marketplace that says so in dollars.
    pub earned: Vec<Option<Sum>>,
    /// Of how many of its days there is no figure, for each marketplace that has one in dollars
    /// for another day.
    pub no_figure: Vec<Option<u64>>,
}

impl Column {
    /// How many days it is of.
    #[must_use]
    pub const fn days(&self) -> u64 {
        self.last.number() - self.first.number() + 1
    }

    /// What part of it is not known, from 0 to 1: the time of which nothing was recorded, or the
    /// days without a figure, of one marketplace or of all.
    #[must_use]
    pub fn unknown_part(&self, who: Option<usize>, measure: Measure) -> f64 {
        match (measure, who) {
            (Measure::Hours, _) => match self.record.known() {
                // A day that has just begun is not one that was missed.
                Known::Nothing(_) if self.record.missing_s == 0 => 0.0,
                Known::Nothing(_) => 1.0,
                Known::AllBut { missing_s, .. } => fraction(missing_s, self.days() * DAY),
            },
            (Measure::Earned, Some(who)) => fraction(self.no_figure[who].unwrap_or(0), self.days()),
            (Measure::Earned, None) => {
                let all: Vec<u64> = self.no_figure.iter().flatten().copied().collect();
                fraction(all.iter().sum(), self.days() * all.len() as u64)
            }
        }
    }

    /// Hours of it, as they are said.
    #[must_use]
    pub fn hours(&self, seconds: u64) -> Said {
        Said::hours(seconds, self.record.known())
    }

    /// Whether some marketplace has no figure for some of it.
    #[must_use]
    pub fn lacks_figures(&self) -> bool {
        self.no_figure.iter().flatten().any(|days| *days > 0)
    }

    /// How far the amounts of it go above zero and below it, put on each other.
    #[must_use]
    pub fn reach(&self) -> (f64, f64) {
        let all = self
            .earned
            .iter()
            .flatten()
            .map(|sum| Size::of(sum).reach());
        all.fold((0.0, 0.0), |sum, it| (sum.0 + it.0, sum.1 + it.1))
    }

    /// What one marketplace says that it earned, as it is said.
    #[must_use]
    pub fn earned(&self, who: usize) -> Said {
        let days = self.no_figure[who].unwrap_or(0);
        Said::money(self.earned[who].as_ref(), days, Sum::in_words)
    }

    /// All seconds that renters had.
    #[must_use]
    pub fn taken_s(&self) -> u64 {
        self.rented_s.iter().sum()
    }

    /// All recorded seconds of GPUs.
    #[must_use]
    pub fn all_s(&self) -> u64 {
        self.taken_s() + self.kept_s + self.idle_s
    }

    /// The dollars of every marketplace together.
    #[must_use]
    pub fn earned_together(&self) -> Option<Sum> {
        self.earned.iter().flatten().cloned().reduce(add)
    }

    /// What one marketplace has of it.
    #[must_use]
    pub fn size(&self, who: usize, measure: Measure) -> Option<Size> {
        match measure {
            Measure::Hours => Some(of_hours(self.rented_s[who], self.record.known())),
            Measure::Earned => self.earned[who].as_ref().map(Size::of),
        }
    }

    fn take(&mut self, other: Self) {
        self.last = other.last;
        self.is_open |= other.is_open;
        self.record = self.record.and(other.record);
        for (sum, more) in self.rented_s.iter_mut().zip(other.rented_s) {
            *sum += more;
        }
        self.kept_s += other.kept_s;
        self.idle_s += other.idle_s;
        self.missing_gpu_s += other.missing_gpu_s;
        for (sum, more) in self.earned.iter_mut().zip(other.earned) {
            *sum = match (sum.take(), more) {
                (Some(one), Some(other)) => Some(add(one, other)),
                (one, other) => one.or(other),
            };
        }
        for (days, more) in self.no_figure.iter_mut().zip(other.no_figure) {
            *days = days.zip(more).map(|(one, other)| one + other);
        }
    }
}

fn add(one: Sum, other: Sum) -> Sum {
    Sum {
        amount: one.amount + other.amount,
        estimated: one.estimated + other.estimated,
        unit: one.unit,
    }
}

#[allow(clippy::cast_precision_loss)]
fn of_hours(seconds: u64, known: Known) -> Size {
    Size {
        solid: seconds as f64,
        estimated: 0.0,
        text: Said::hours(seconds, known).brief(),
    }
}

/// Who or what is in a block of a strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum On {
    /// A renter of this marketplace.
    Renter(usize),
    /// Kept for this one, without a renter.
    Kept(usize),
    /// hostmux tested with it.
    Tested,
    /// Nobody.
    Idle,
    /// Nothing was recorded.
    NotRecorded,
}

/// A stretch of time of one GPU.
#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    /// Who.
    pub on: On,
    /// Since when, which can be before the strip.
    pub since: Timestamp,
    /// Until when. Nothing if it still goes on.
    pub ended: Option<Timestamp>,
    /// Where it begins and ends on the strip, from 0 to 1.
    pub at: (f64, f64),
    /// Who else is so short and so near that they are drawn as part of it, and how often.
    pub more: Vec<(On, usize)>,
}

/// One GPU along the time.
#[derive(Clone, Debug, PartialEq)]
pub struct Strip {
    /// The GPU.
    pub gpu: GpuId,
    /// In the order in which they are drawn.
    pub blocks: Vec<Block>,
}

impl Block {
    /// Draws another one as part of this. The longest of them says whose it is.
    fn join(&mut self, other: Self, is_longer: bool) {
        self.at.1 = self.at.1.max(other.at.1);
        let mut less = other.on;
        if is_longer {
            less = std::mem::replace(&mut self.on, other.on);
            (self.since, self.ended) = (other.since, other.ended);
        }
        match self.more.iter_mut().find(|it| it.0 == less) {
            Some((_, count)) => *count += 1,
            None => self.more.push((less, 1)),
        }
    }
}

/// A marketplace's running total, a point for the end of each column.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    /// The marketplace.
    pub who: usize,
    /// The points. There is none before something is known.
    pub points: Vec<Option<Size>>,
}

/// All that the page shows of a period.
#[derive(Clone, Debug)]
pub struct Figures {
    /// What the coordinator said.
    pub answer: Answer,
    /// When it was asked.
    pub at: Timestamp,
    /// The marketplaces, in the order of the list, then those that it does not have.
    pub who: Vec<Who>,
    /// Each day from the first to the last.
    pub days: Vec<Column>,
    /// What is to say of the record: what is missing, set aside or cannot be written.
    pub notes: Vec<String>,
    said: Value,
}

/// Asks the coordinator for a period.
///
/// # Errors
///
/// Says why there is no answer, as `usage` does.
pub fn of_period(
    look: &dyn Look,
    kit: &Kit,
    clock: Option<&dyn Clock>,
    period: Period,
) -> Result<Figures, String> {
    let today = Day::of(now(clock));
    let first = today.back(period.days() - 1);
    let all = figures(look, kit, clock, first, today)?;
    // What a marketplace says of the days before the record is no part of what this machine is
    // known to have done.
    match all.answer.since.map(Day::of) {
        Some(since) if period == Period::All && since > first => {
            figures(look, kit, clock, since, today)
        }
        _ => Ok(all),
    }
}

/// Asks the coordinator for the days from `first` to `last`.
///
/// # Errors
///
/// Says why there is no answer, as `usage` does.
pub fn figures(
    look: &dyn Look,
    kit: &Kit,
    clock: Option<&dyn Clock>,
    first: Day,
    last: Day,
) -> Result<Figures, String> {
    let said = renters::ask(look, kit, first, last).map_err(|(_, why)| why)?;
    let answer: Answer = serde_json::from_value(said.clone()).map_err(|_| {
        format!(
            "the coordinator's answer cannot be read. It may be of another version of hostmux: \
             `systemctl restart {NAME}` starts the one that is installed, and keeps every hold"
        )
    })?;
    Ok(Figures::new(kit, answer, said, now(clock)))
}

fn now(clock: Option<&dyn Clock>) -> Timestamp {
    let own = SystemClock::default();
    clock.unwrap_or(&own).now()
}

impl Figures {
    fn new(kit: &Kit, answer: Answer, said: Value, at: Timestamp) -> Self {
        let who = everybody(kit, &answer, &said);
        let days = days(&answer, &who, at);
        let notes = renters::not_recorded(&said, at).into_iter();
        let notes = notes.chain(renters::set_aside(&said));
        let notes = notes.chain(renters::cannot_be_written(&said)).collect();
        Self {
            answer,
            at,
            who,
            days,
            notes,
            said,
        }
    }

    /// When each marketplace's earnings were read last, and why not since. It is the same for every
    /// period.
    #[must_use]
    pub fn last_reads(&self) -> String {
        let all = self.answer.earnings.iter();
        let all = all.map(|it| (&it.marketplace, it.read_at, &it.trouble));
        format!("{:?}", all.collect::<Vec<_>>())
    }

    /// Whether something was recorded.
    #[must_use]
    pub fn has_record(&self) -> bool {
        matches!(self.known(), Known::AllBut { .. })
    }

    /// How much of the period was recorded.
    fn known(&self) -> Known {
        let all = self.days.iter().map(|it| it.record);
        let all = all.reduce(Recorded::and).unwrap_or_default();
        all.known()
    }

    /// The sum of the dollars with what is an estimate, and a mark if it is a zero that is only of
    /// what is known.
    #[must_use]
    pub fn dollars_as(&self, sum: &Sum) -> String {
        Said::money(Some(sum), self.days_without(), Sum::in_words).brief()
    }

    /// Hours of the period, as they are said.
    #[must_use]
    pub fn hours(&self, seconds: u64) -> Said {
        Said::hours(seconds, self.known())
    }

    /// The dollars of the period, as they are said.
    #[must_use]
    pub fn dollars(&self) -> Said {
        Said::money(self.earned().as_ref(), self.days_without(), Sum::about)
    }

    /// How many figures of a day are missing in the sum of the dollars.
    fn days_without(&self) -> u64 {
        let known = self.who.iter().filter(|it| it.charted().is_some());
        let days = known.map(|it| match &it.money {
            Money::Read(read) => read.no_figure,
            _ => 0,
        });
        // One without a figure lacks them all.
        let without = self
            .who
            .iter()
            .any(|it| it.sum().is_none() && it.rented_s > 0);
        days.sum::<u64>() + u64::from(without)
    }

    /// All seconds that renters had.
    #[must_use]
    pub fn taken_s(&self) -> u64 {
        self.answer.total.rented_s.values().sum()
    }

    /// All recorded seconds of GPUs.
    #[must_use]
    pub fn all_s(&self) -> u64 {
        let total = &self.answer.total;
        self.taken_s() + total.kept_s + total.tested_s + total.idle_s
    }

    /// The seconds that nobody rented, as `usage` names them. Those of which there are none are
    /// left out, but for the idle ones.
    #[must_use]
    pub fn nobodys(&self) -> Vec<(On, &'static str, u64)> {
        let total = &self.answer.total;
        let all = [
            (On::Kept(0), "Kept, no renter", total.kept_s),
            (On::Tested, "Tested by hostmux", total.tested_s),
            (On::Idle, "Idle", total.idle_s),
        ];
        let is_shown = |it: &(On, &str, u64)| it.2 > 0 || it.0 == On::Idle;
        all.into_iter().filter(is_shown).collect()
    }

    /// The part that these seconds are of everything that was recorded.
    #[must_use]
    pub fn share(&self, seconds: u64) -> String {
        percent(seconds, self.all_s())
    }

    /// What was earned in dollars, everywhere together.
    #[must_use]
    pub fn earned(&self) -> Option<Sum> {
        self.sums().into_iter().find(|sum| sum.unit == CHARTED)
    }

    /// What was earned in other units.
    #[must_use]
    pub fn earned_otherwise(&self) -> Vec<Sum> {
        let sums = self.sums().into_iter();
        sums.filter(|sum| sum.unit != CHARTED).collect()
    }

    fn sums(&self) -> Vec<Sum> {
        let sums = self.answer.earned.iter().map(|total| Sum {
            amount: total.amount,
            estimated: total.estimated,
            unit: printable(&total.unit),
        });
        sums.collect()
    }

    /// The answer in a sentence, without a full stop.
    #[must_use]
    pub fn headline(&self, period: Period, measure: Measure) -> String {
        let when = period.in_words();
        let size = |it: &Who| match measure {
            Measure::Hours => of_hours(it.rented_s, self.known()).all(),
            Measure::Earned => it.charted().map_or(0.0, |sum| sum.amount.size()),
        };
        let mut all: Vec<(&Who, f64)> = self.who.iter().map(|it| (it, size(it))).collect();
        all.retain(|it| it.1 > 0.0);
        all.sort_by(|one, other| other.1.total_cmp(&one.1));
        match (measure, &all[..]) {
            (Measure::Hours, []) if !self.has_record() => format!("Nothing was recorded {when}"),
            (Measure::Hours, []) => format!("No rental was recorded {when}"),
            (Measure::Hours, [(one, _)]) => {
                format!("{} sent all the recorded work {when}", one.title)
            }
            (Measure::Hours, [(one, most), (other, next), ..]) if most == next => {
                format!(
                    "{} and {} sent the same work {when}",
                    one.title, other.title
                )
            }
            (Measure::Hours, [(one, _), ..]) => {
                format!("{} sent the most work {when}", one.title)
            }
            (Measure::Earned, _) => self.headline_of_earnings(when, &all),
        }
    }

    /// `all` has whoever earned more than nothing, the most first.
    fn headline_of_earnings(&self, when: &str, all: &[(&Who, f64)]) -> String {
        let Some(together) = self.earned() else {
            return format!("No earnings in dollars are known {when}");
        };
        // What is not known could be any amount.
        let (as_far, you) = match self.is_partly_known() {
            true => ("As far as is known, ", "you"),
            false => ("", "You"),
        };
        let by = |is_estimate: bool| if is_estimate { ", by an estimate" } else { "" };
        if together.amount < Amount::default() {
            let by = by(together.has_estimate());
            return format!(
                "{as_far}{you} earned less than nothing in dollars {when}: {}{by}",
                together.text()
            );
        }
        let [(one, most), rest @ ..] = all else {
            return format!("{as_far}{you} earned nothing in dollars {when}");
        };
        let sum = one.charted();
        let is_estimate = sum.is_some_and(Sum::has_estimate);
        let is_below = |it: &&Who| it.charted().is_some_and(|sum| sum.amount.size() < 0.0);
        // Who is first hangs on the second one's figure too.
        let next = rest.first().map(|it| it.0);
        let next = next.or_else(|| self.who.iter().find(is_below));
        let is_near = next.and_then(Who::charted).is_some_and(Sum::has_estimate);
        let by = by(is_estimate || is_near);
        match (next, rest.first()) {
            (None, _) => {
                let sum = sum.map(Sum::about).unwrap_or_default();
                format!("{as_far}{you} earned {sum} on {} {when}", one.title)
            }
            (_, Some((other, next))) if most == next => format!(
                "{as_far}{you} earned the same on {} and {} {when}{by}",
                one.title, other.title
            ),
            _ if self.is_partly_known() => format!(
                "{as_far}{you} earned the most dollars on {} {when}{by}",
                one.title
            ),
            _ => format!("You earned the most on {} {when}{by}", one.title),
        }
    }

    /// Whether somebody had renters or earnings, and what they paid is not known in dollars, or
    /// not for each day with a renter.
    fn is_partly_known(&self) -> bool {
        self.who.iter().enumerate().any(|(place, it)| {
            let is_missing = |day: &Column| day.rented_s[place] > 0 && day.earned[place].is_none();
            match it.charted() {
                None => it.rented_s > 0 || it.sum().is_some(),
                Some(_) => self.days.iter().any(is_missing),
            }
        })
    }

    /// Whether an amount of the period is of days from before the record.
    #[must_use]
    pub fn earned_before_record(&self) -> bool {
        let Some(since) = self.answer.since.map(Day::of) else {
            return false;
        };
        let mut before = self.days.iter().filter(|it| it.last < since);
        before.any(|it| it.earned.iter().flatten().next().is_some())
    }

    /// What is said of a renter who had not left when the period ended.
    #[must_use]
    pub fn not_ended(&self) -> &'static str {
        match self.answer.to < Day::of(self.at) {
            true => "after this day",
            false => "still there",
        }
    }

    /// The days, or the weeks if there are many days, and whether they are weeks. A week begins on
    /// a Monday.
    #[must_use]
    pub fn columns(&self) -> (Vec<Column>, bool) {
        if self.days.len() <= MOST_COLUMNS {
            return (self.days.clone(), false);
        }
        let mut weeks: Vec<Column> = Vec::new();
        for day in &self.days {
            match weeks.last_mut() {
                Some(week) if weekday(day.first) > 0 => week.take(day.clone()),
                _ => weeks.push(day.clone()),
            }
        }
        (weeks, true)
    }

    /// The most seconds that every GPU together has in one of these columns.
    #[must_use]
    pub fn most_s(&self, columns: &[Column]) -> u64 {
        let days = columns
            .iter()
            .map(|it| it.last.number() - it.first.number() + 1);
        let gpus = self.answer.gpus.len() as u64;
        let all = columns.iter().map(|it| it.all_s() + it.missing_gpu_s);
        let all = all.max().unwrap_or(0);
        all.max(days.max().unwrap_or(0) * gpus * DAY)
    }

    /// Each marketplace's part of the whole, from 0 to 1, and in the charts' order. One whose sum
    /// is not above zero has none.
    #[must_use]
    pub fn split(&self, measure: Measure) -> Vec<(usize, f64, Size)> {
        let sizes = self.who.iter().enumerate().filter_map(|(place, it)| {
            let size = match measure {
                Measure::Hours => of_hours(it.rented_s, self.known()),
                Measure::Earned => Size::of(it.charted()?),
            };
            Some((place, size))
        });
        let sizes: Vec<(usize, Size)> = sizes.filter(|it| it.1.all() > 0.0).collect();
        let all: f64 = sizes.iter().map(|it| it.1.all()).sum();
        let parts = sizes.into_iter();
        parts
            .map(|(place, size)| (place, size.all() / all, size))
            .collect()
    }

    /// The running total of each marketplace that has one.
    #[must_use]
    pub fn running(&self, columns: &[Column], measure: Measure) -> Vec<Line> {
        let line = |who: usize| {
            let mut seconds = 0;
            let mut record: Option<Recorded> = None;
            let mut sum: Option<Sum> = None;
            let mut days = 0;
            let points = columns.iter().map(|column| match measure {
                Measure::Hours => {
                    seconds += column.rented_s[who];
                    let all = record.map_or(column.record, |it| it.and(column.record));
                    record = Some(all);
                    let known = all.known();
                    matches!(known, Known::AllBut { .. }).then(|| of_hours(seconds, known))
                }
                Measure::Earned => {
                    let more = column.earned[who].clone();
                    sum = match (sum.take(), more) {
                        (Some(one), Some(other)) => Some(add(one, other)),
                        (one, other) => one.or(other),
                    };
                    let missing = column.no_figure[who].unwrap_or(0);
                    days += missing;
                    let mut size = Size::of(sum.as_ref()?);
                    // The line goes on flat there, which is not the same as nothing earned.
                    size.text = match (missing, column.days()) {
                        (0, _) => Said::money(sum.as_ref(), days, Sum::in_words).brief(),
                        (_, 1) => format!("{}, no figure for this day", size.text),
                        _ => Said::money(sum.as_ref(), missing, Sum::in_words).in_full(),
                    };
                    Some(size)
                }
            });
            Line {
                who,
                points: points.collect(),
            }
        };
        let is_there = |who: &usize| match measure {
            Measure::Hours => self.who[*who].rented_s > 0,
            Measure::Earned => self.who[*who].charted().is_some(),
        };
        (0..self.who.len()).filter(is_there).map(line).collect()
    }

    /// How far the first is ahead of the second.
    #[must_use]
    pub fn lead(&self, measure: Measure) -> Option<String> {
        let title = |it: &Who| it.title.clone();
        match measure {
            Measure::Hours => {
                let mut all: Vec<&Who> = self.who.iter().filter(|it| it.rented_s > 0).collect();
                all.sort_by_key(|it| std::cmp::Reverse(it.rented_s));
                let [one, other, ..] = all[..] else {
                    return None;
                };
                if one.rented_s == other.rented_s {
                    return None;
                }
                let more = hours(one.rented_s - other.rented_s);
                Some(format!(
                    "{} is {more} ahead of {}.",
                    title(one),
                    title(other)
                ))
            }
            Measure::Earned => {
                let all = self.who.iter().filter_map(|it| Some((it, it.charted()?)));
                let mut all: Vec<(&Who, &Sum)> = all.collect();
                all.sort_by_key(|it| std::cmp::Reverse(it.1.amount));
                let [(one, most), (other, next), ..] = all[..] else {
                    return None;
                };
                if most.amount == next.amount {
                    return None;
                }
                let more = Sum {
                    amount: most.amount - next.amount,
                    estimated: Amount::default(),
                    unit: most.unit.clone(),
                };
                let about = match most.has_estimate() || next.has_estimate() {
                    true => ", by an estimate",
                    false => "",
                };
                // As the headline says it.
                let as_far = match self.is_partly_known() {
                    true => "As far as is known, ",
                    false => "",
                };
                let (one, other) = (title(one), title(other));
                Some(format!(
                    "{as_far}{one} is {} ahead of {other}{about}.",
                    more.text()
                ))
            }
        }
    }

    /// A few figures of the period, each with what it is.
    #[must_use]
    pub fn in_short(&self, measure: Measure) -> Vec<(&'static str, String)> {
        let mut all = Vec::new();
        match measure {
            Measure::Hours => {
                let recorded = self.answer.total.recorded_s;
                let average = u128::from(self.taken_s()) * u128::from(DAY);
                if let Some(average) = average.checked_div(u128::from(recorded)) {
                    let average = u64::try_from(average).unwrap_or(u64::MAX);
                    all.push(("Rented in 24 recorded hours", hours(average)));
                }
                let busiest = self.days.iter().filter(|it| it.taken_s() > 0);
                if let Some(day) = busiest.max_by_key(|it| it.taken_s()) {
                    let says = format!("{}, {}", short(day.first), hours(day.taken_s()));
                    all.push(("Busiest day", says));
                }
            }
            Measure::Earned => {
                let days = self.days.iter();
                let days: Vec<(Day, Sum)> = days
                    .filter_map(|it| Some((it.first, it.earned_together()?)))
                    .collect();
                if let (Some(sum), false) = (self.earned(), days.is_empty()) {
                    let average = Sum {
                        amount: sum.amount.divided_by(days.len()),
                        estimated: sum.estimated.divided_by(days.len()),
                        unit: sum.unit,
                    };
                    all.push(("Average of the days with a figure", average.in_words()));
                }
                let best = days.into_iter().max_by_key(|it| it.1.amount);
                if let Some((day, sum)) = best.filter(|it| it.1.amount > Amount::default()) {
                    let says = format!("{}, {}", short(day), sum.in_words());
                    all.push(("Best day", says));
                }
            }
        }
        let longest = self.who.iter().filter_map(|it| Some((it.longest_s?, it)));
        if let Some((seconds, who)) = longest.max_by_key(|it| it.0) {
            let says = format!("{}, {}", renters::long(seconds), who.title);
            all.push(("Longest rental that ended", says));
        }
        all
    }

    /// Each GPU along the time from the first day to the last.
    #[must_use]
    pub fn strips(&self) -> Vec<Strip> {
        let (Some(since), Some(until), [first, .., last] | [first @ last]) =
            (self.answer.since, self.answer.until, &self.days[..])
        else {
            return Vec::new();
        };
        let from = first.first.start();
        let to = last.last.start() + DAY;
        let place = |at: Timestamp| fraction(at.unix().clamp(from, to) - from, to - from);
        let grain = (to - from).div_ceil(GRAIN);
        let gap = |from: Timestamp, until: Timestamp| Block {
            on: On::NotRecorded,
            since: from,
            ended: Some(until),
            at: (place(from), place(until)),
            more: Vec::new(),
        };
        let gaps = self.answer.not_recorded.iter();
        let mut gaps: Vec<Block> = gaps.map(|it| gap(it.from, it.until)).collect();
        // Before the record began, and since it was last written.
        if since.unix() > from {
            gaps.push(gap(Timestamp::from_unix(from), since));
        }
        if let Some((until, end)) = known::unwritten(until, self.answer.to, self.at) {
            gaps.push(gap(until, end));
        }
        let strip = |seen: &Seen| {
            let gpu = &seen.gpu;
            let its = self.answer.rentals.iter();
            let its = its.filter(|it| it.gpus.contains(gpu) && it.since < until);
            // A renter is drawn over what is kept for them.
            let mut its: Vec<&Rental> = its.collect();
            its.sort_by_key(|it| (it.kind == Kind::Renter, it.since));
            // Only while the machine had the GPU, and somebody wrote that down.
            let there = seen.there.iter().map(|it| Block {
                on: On::Idle,
                since: it.from,
                ended: Some(it.until),
                at: (place(it.from), place(it.until)),
                more: Vec::new(),
            });
            let mut blocks: Vec<Block> = there.collect();
            // The one that is drawn last, with where it begins, how long it is, and whether it is a
            // renter.
            let mut drawn: Option<(u64, u64, bool)> = None;
            for it in its {
                let end = it.ended.unwrap_or(until).min(until);
                let (start, end) = (it.since.unix().max(from), end.unix().min(to));
                let long = end.saturating_sub(start);
                let is_renter = it.kind == Kind::Renter;
                let block = Block {
                    on: self.on(it),
                    since: it.since,
                    ended: it.ended,
                    at: (place(it.since), place(Timestamp::from_unix(end))),
                    more: Vec::new(),
                };
                if let (Some((at, longest, of_renter)), Some(last)) =
                    (&mut drawn, blocks.last_mut())
                {
                    // A renter is never a part of what was kept.
                    if is_renter == *of_renter && start >= *at && end <= *at + grain {
                        last.join(block, long > *longest);
                        *longest = long.max(*longest);
                        continue;
                    }
                }
                drawn = Some((start, long, is_renter));
                blocks.push(block);
            }
            blocks.extend(gaps.iter().cloned());
            Strip {
                gpu: gpu.clone(),
                blocks,
            }
        };
        self.answer.gpus.iter().map(strip).collect()
    }

    /// Who had GPUs in a rental.
    #[must_use]
    pub fn on(&self, rental: &Rental) -> On {
        let name = rental.marketplace.as_str();
        let who = self.who.iter().position(|it| it.name == name).unwrap_or(0);
        match rental.kind {
            Kind::Renter => On::Renter(who),
            Kind::Standing => On::Kept(who),
            Kind::Rehearsal => On::Tested,
        }
    }

    /// The same in words, as `usage` says it.
    #[must_use]
    pub fn name_of(&self, on: On) -> String {
        let title = |who: usize| self.who.get(who).map_or("", |it| it.title.as_str());
        match on {
            On::Renter(who) => title(who).to_owned(),
            On::Kept(who) => format!("{} (kept)", title(who)),
            On::Tested => "A test of hostmux's".to_owned(),
            On::Idle => "Idle".to_owned(),
            On::NotRecorded => "Not recorded".to_owned(),
        }
    }

    /// The months that the days are in.
    #[must_use]
    pub fn months(&self) -> Vec<Month> {
        let moment = |it: &Column| Timestamp::from_unix(it.first.start());
        let mut months: Vec<Month> = self.days.iter().map(|it| Month::of(moment(it))).collect();
        months.dedup();
        months
    }

    /// What the marketplaces owe, by unit.
    #[must_use]
    pub fn owed(&self) -> Vec<Sum> {
        let all = self.reads().filter_map(|read| read.balance.clone());
        by_unit(all)
    }

    /// The payouts of the period by the word that the marketplace has for how they stand, and by
    /// unit.
    #[must_use]
    pub fn paid(&self) -> BTreeMap<String, Vec<Sum>> {
        let mut states: BTreeMap<String, Vec<Sum>> = BTreeMap::new();
        for (payout, sum) in self.reads().flat_map(|read| read.payouts.iter().flatten()) {
            let state = printable(&payout.state);
            states.entry(state).or_default().push(sum.clone());
        }
        let states = states.into_iter();
        states.map(|(state, all)| (state, by_unit(all))).collect()
    }

    fn reads(&self) -> impl Iterator<Item = &Read> {
        self.who.iter().filter_map(|it| match &it.money {
            Money::Read(read) => Some(&**read),
            _ => None,
        })
    }

    /// The table of `usage --csv`.
    #[must_use]
    pub fn csv(&self, rows: Rows) -> Vec<u8> {
        let mut out = Vec::new();
        // What is written to memory is never lost.
        let _ = renters::csv(&mut out, &self.said, rows, self.at);
        out
    }
}

fn by_unit(all: impl IntoIterator<Item = Sum>) -> Vec<Sum> {
    let mut sums: BTreeMap<String, Sum> = BTreeMap::new();
    for sum in all {
        let unit = sum.unit.clone();
        let before = sums.remove(&unit);
        let sum = match before {
            Some(before) => add(before, sum),
            None => sum,
        };
        sums.insert(unit, sum);
    }
    sums.into_values().collect()
}

fn everybody(kit: &Kit, answer: &Answer, said: &Value) -> Vec<Who> {
    let words = said["earnings"].as_array();
    let rows = answer.marketplaces.iter().map(|row| {
        let name = row.marketplace.as_str();
        let offer = kit.recipe(name).and_then(|recipe| recipe.earnings());
        let place = |it: &crate::usage::answer::Earnings| it.marketplace == row.marketplace;
        let read = answer.earnings.iter().position(place);
        let money = match read {
            None if offer.is_some() => Money::Off,
            None => Money::Never,
            Some(place) => {
                let it = &answer.earnings[place];
                let unit = it.unit.as_deref().unwrap_or_default();
                let sum = |amount: Amount| Sum::plain(amount, unit);
                let estimate = |amount: Amount| Sum {
                    // An hour is of the same days, so it is an estimate if they are.
                    estimated: match it.estimated == Amount::default() {
                        true => Amount::default(),
                        false => amount,
                    },
                    ..sum(amount)
                };
                let days = answer.to.number() - answer.from.number() + 1;
                Money::Read(Box::new(Read {
                    no_figure: days.saturating_sub(it.days.len() as u64),
                    sum: it.amount.map(|amount| Sum {
                        estimated: it.estimated,
                        ..sum(amount)
                    }),
                    per_hour: it.per_rented_hour.map(estimate),
                    balance: it.balance.map(sum),
                    payouts: it.payouts.as_ref().map(|all| {
                        let all = all.iter();
                        all.map(|it| (it.clone(), sum(it.amount))).collect()
                    }),
                    says: words
                        .and_then(|words| words.get(place))
                        .map(|said| renters::in_words(kit, days, said))
                        .unwrap_or_default(),
                    is_old: it.trouble.is_some(),
                }))
            }
        };
        Who {
            name: name.to_owned(),
            title: printable(&title(kit, name)),
            place: kit.marketplaces.iter().position(|it| it.name == name),
            rented_s: row.rented_s,
            share: row.share,
            rentals: row.rentals,
            median_s: row.median_s,
            longest_s: row.longest_s,
            money,
            pays: offer.map(|offer| offer.pays),
        }
    });
    let mut all: Vec<Who> = rows.collect();
    all.sort_by_key(|it| (it.place.unwrap_or(usize::MAX), it.name.clone()));
    all
}

fn days(answer: &Answer, who: &[Who], at: Timestamp) -> Vec<Column> {
    let today = Day::of(at);
    let known: BTreeMap<Day, &DayRow> = answer.days.iter().map(|row| (row.day, row)).collect();
    let earnings: Vec<Option<&BTreeMap<Day, Earned>>> = who
        .iter()
        .map(|it| {
            let mut all = answer.earnings.iter();
            let said = all.find(|said| said.marketplace.as_str() == it.name)?;
            it.charted().map(|_| &said.days)
        })
        .collect();
    let gpus = answer.gpus.len() as u64;
    let day = |number: u64| {
        let day = Day::from_number(number);
        let row = known.get(&day);
        let seconds = row.map(|row| &row.seconds);
        let recorded = seconds.map_or(0, |it| it.recorded_s);
        let record = Recorded::of_day(day, recorded, (answer.since, answer.until), at);
        let mut column = Column {
            first: day,
            last: day,
            is_open: day >= today,
            record,
            rented_s: who
                .iter()
                .map(|it| {
                    let mut all = seconds.into_iter().flat_map(|it| &it.rented_s);
                    let its = all.find(|(name, _)| name.as_str() == it.name);
                    its.map_or(0, |(_, seconds)| *seconds)
                })
                .collect(),
            kept_s: seconds.map_or(0, |it| it.kept_s + it.tested_s),
            idle_s: seconds.map_or(0, |it| it.idle_s),
            missing_gpu_s: 0,
            earned: earnings
                .iter()
                .map(|days| {
                    let it = days.as_ref()?.get(&day)?;
                    Some(Sum {
                        estimated: match it.source {
                            Source::Estimated => it.amount,
                            Source::Reported => Amount::default(),
                        },
                        ..Sum::plain(it.amount, CHARTED)
                    })
                })
                .collect(),
            no_figure: earnings
                .iter()
                .map(|days| days.map(|days| u64::from(!days.contains_key(&day))))
                .collect(),
        };
        column.missing_gpu_s = match recorded {
            0 => record.missing_s * gpus,
            recorded => record.missing_s * (column.all_s() / recorded),
        };
        column
    };
    (answer.from.number()..=answer.to.number())
        .map(day)
        .collect()
}

#[allow(clippy::cast_precision_loss)]
fn fraction(part: u64, all: u64) -> f64 {
    part as f64 / all.max(1) as f64
}

/// A part of a whole, for a person.
#[must_use]
pub fn percent(part: u64, all: u64) -> String {
    match all {
        0 => "-".to_owned(),
        _ => format!("{:.1}%", fraction(part, all) * 100.0),
    }
}

/// The same words within a sentence.
#[must_use]
pub fn small(text: &str) -> String {
    let mut all = text.chars();
    let first = all.next().map(|it| it.to_ascii_lowercase());
    first.into_iter().chain(all).collect()
}

/// Hours with one decimal, as `usage` has them.
#[must_use]
pub fn hours(seconds: u64) -> String {
    format!("{} h", renters::hours_of(seconds))
}

/// A length of time, as `usage` says it.
#[must_use]
pub fn long(seconds: u64) -> String {
    renters::long(seconds)
}

/// The day of the week. 0 is a Monday.
#[must_use]
pub const fn weekday(day: Day) -> usize {
    // The first day of 1970 was a Thursday.
    ((day.number() + 3) % 7) as usize
}

/// The names of the days of a week.
pub const WEEKDAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// The year, the month's name and the day's number.
fn parts(day: &str) -> (&str, &'static str, &str) {
    let mut parts = day.split('-');
    let year = parts.next().unwrap_or_default();
    let month = parts.next().and_then(|it| it.parse::<usize>().ok());
    let month = month.and_then(|it| MONTHS.get(it.checked_sub(1)?));
    let day = parts.next().unwrap_or_default();
    (
        year,
        month.copied().unwrap_or_default(),
        day.trim_start_matches('0'),
    )
}

/// A day as in `5 Jan`.
#[must_use]
pub fn short(day: Day) -> String {
    let day = day.to_string();
    let (_, month, number) = parts(&day);
    format!("{number} {}", month.get(..3).unwrap_or_default())
}

/// The number of a day in its month.
#[must_use]
pub fn number(day: Day) -> String {
    parts(&day.to_string()).2.to_owned()
}

/// A day as in `Monday 5 January 2026`.
#[must_use]
pub fn full(day: Day) -> String {
    let name = WEEKDAYS[weekday(day)];
    let day = day.to_string();
    let (year, month, number) = parts(&day);
    format!("{name} {number} {month} {year}")
}

/// A month as in `January 2026`.
#[must_use]
pub fn month(month: Month) -> String {
    let month = month.to_string();
    let (year, name, _) = parts(&month);
    format!("{name} {year}")
}

/// A moment as in `5 Jan 07:24`, or the time alone if the day is this one.
#[must_use]
pub fn moment(at: Timestamp, on: Option<Day>) -> String {
    let day = Day::of(at);
    let text = at.to_string();
    let time = &text[11..16];
    match on == Some(day) {
        true => time.to_owned(),
        false => format!("{} {time}", short(day)),
    }
}
