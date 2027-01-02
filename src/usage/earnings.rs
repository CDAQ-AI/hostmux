//! What a marketplace says that the host earned there, kept for a machine that asks rarely.
//!
//! A reader asks one marketplace. The adapter of a watched one can have a reader, and a reader
//! can stand alone. All of them are asked on a thread of their own, at most once an hour each, so
//! that no hold ever waits for one. What they said is kept, one file for each marketplace, and
//! replaced as a whole. When a marketplace does not answer, the last figures stay, with the time
//! that they are from.
//!
//! No amount is ever given to anyone but the host, and none is in a log.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::money::Amount;
use super::{Day, Files, KEPT_DAYS, Why, make, set_aside};
use crate::clock::{Clock, Timestamp};
use crate::file::{flush, replace};
use crate::names::Marketplace;

/// The version of the kept file's format.
const FORMAT: u32 = 1;
/// The start of the kept file's name. The marketplace's follows.
const FILE: &str = "earnings-";
/// The start of the name of the file in which an adapter counts what renters pay, where the
/// marketplace does not say what was earned. The marketplace's follows.
pub const PAID: &str = "paid-";
/// How often a marketplace is asked at most.
pub const HOUR: Duration = Duration::from_secs(3600);
/// The longest pause after it refused several times.
const LONGEST: Duration = Duration::from_secs(24 * 3600);
/// Once everything was read, so many days are read again: a marketplace can still change them.
const AGAIN_DAYS: u64 = 35;

/// Whether an amount is the marketplace's own figure.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// The marketplace says that this was earned.
    Reported,
    /// It was worked out, because the marketplace does not say it.
    Estimated,
}

/// What was earned on one day.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Earned {
    /// All of it.
    pub amount: Amount,
    /// Where the figure is from.
    pub source: Source,
    /// The part for the GPUs, if the marketplace splits it.
    pub gpu: Option<Amount>,
    /// The part for storage.
    pub storage: Option<Amount>,
    /// The part for traffic.
    pub bandwidth: Option<Amount>,
}

/// A payout that the marketplace lists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Payout {
    /// Its day.
    pub day: Day,
    /// How much.
    pub amount: Amount,
    /// How it stands, in the marketplace's word.
    pub state: String,
}

/// What a marketplace said.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Statement {
    /// What every amount is in, such as `USD`. Another unit is never turned into it.
    pub unit: String,
    /// What was taken off already, in the marketplace's words. Nothing if it does not say.
    pub net_of: Option<String>,
    /// The days for which there is a figure. A day that is not here has none, which is not zero.
    pub days: BTreeMap<Day, Earned>,
    /// What the marketplace owes the host now. It can be for more than this machine.
    pub balance: Option<Amount>,
    /// The payouts, if the marketplace lists them.
    pub payouts: Option<Vec<Payout>>,
}

/// Why there is no statement. The text is for the host, and holds no key and no amount.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NoStatement {
    /// The key may not read earnings.
    NotPermitted {
        /// The permission that it lacks, by the marketplace's name.
        permission: String,
    },
    /// Something else.
    Failed {
        /// What it was.
        message: String,
    },
}

/// Reads what one marketplace says that the host earned with this machine.
///
/// It only reads. It never asks for a payout, and it leaves out what else the marketplace tells
/// it about the host.
pub trait Earnings: Send + Sync {
    /// The marketplace.
    fn marketplace(&self) -> &Marketplace;

    /// What the figures are about, if the settings can make that something else later, such as
    /// the machine's number there. What was kept about another one is not used.
    fn about(&self) -> String {
        String::new()
    }

    /// Whether the marketplace gives the figures itself. No estimate is taken from such a one.
    fn is_reported(&self) -> bool;

    /// Reads the days from `first` to `last`, both in UTC and both included.
    ///
    /// # Errors
    ///
    /// Says why there is nothing.
    fn read(&self, first: Day, last: Day) -> Result<Statement, NoStatement>;

    /// Forgets what it counted itself, if it did, because the host clears everything. Its file goes
    /// with the others.
    fn forget(&self) {}
}

/// The last attempt, if it failed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Trouble {
    /// When.
    pub at: Timestamp,
    /// Why.
    pub why: NoStatement,
}

/// What is kept of one marketplace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Kept {
    format: u32,
    marketplace: Marketplace,
    about: String,
    /// When it was last asked, whatever came of it. It is written before it is asked, so that a
    /// restart does not ask sooner.
    asked_at: Option<Timestamp>,
    /// When it last gave a statement.
    pub read_at: Option<Timestamp>,
    /// The first day from which on every day was asked for, up to that one.
    from: Option<Day>,
    /// Everything it said, the newest word on each day.
    pub statement: Option<Statement>,
    /// Why the last attempt brought nothing, if so.
    pub trouble: Option<Trouble>,
}

/// Whether a file of this name is one of these.
pub(super) fn is_kept(name: &str) -> bool {
    is_of(name, FILE)
}

/// Whether a file of this name is one in which an adapter counts.
pub(super) fn is_counted(name: &str) -> bool {
    is_of(name, PAID)
}

fn is_of(name: &str, start: &str) -> bool {
    let marketplace = name
        .strip_prefix(start)
        .and_then(|rest| rest.strip_suffix(".json"));
    marketplace.is_some_and(|name| Marketplace::try_from(name).is_ok())
}

/// One reader, and how it stands.
struct Asked {
    reader: Arc<dyn Earnings>,
    kept: Kept,
    /// When it may be asked again, by the clock that never jumps. Nothing before the first look.
    due: Option<Duration>,
    /// How often in a row it brought nothing.
    failures: u32,
}

/// The readers, and what they said.
pub struct Till {
    directory: PathBuf,
    clock: Arc<dyn Clock>,
    asked: Mutex<Vec<Asked>>,
}

impl Till {
    /// Readers whose statements are kept in this directory. Nothing is asked yet.
    #[must_use]
    pub fn new(directory: PathBuf, clock: Arc<dyn Clock>, readers: Vec<Arc<dyn Earnings>>) -> Self {
        let now = clock.now();
        let asked = readers.into_iter().map(|reader| {
            let kept = take_up(&directory, &*reader, now);
            Asked {
                reader,
                kept,
                due: None,
                failures: 0,
            }
        });
        Self {
            asked: Mutex::new(asked.collect()),
            directory,
            clock,
        }
    }

    fn asked(&self) -> MutexGuard<'_, Vec<Asked>> {
        // Each statement is taken in as a whole.
        self.asked.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether there is anyone to ask.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.asked().is_empty()
    }

    /// What is known of each marketplace whose earnings are read.
    #[must_use]
    pub fn kept(&self) -> Vec<Kept> {
        self.asked().iter().map(|it| it.kept.clone()).collect()
    }

    /// Asks everyone who is due. It takes as long as they do, and nobody else waits meanwhile.
    pub fn look(&self) {
        let count = self.asked().len();
        for index in 0..count {
            self.look_at(index);
        }
    }

    fn look_at(&self, index: usize) {
        let (now, elapsed) = (self.clock.now(), self.clock.elapsed());
        let today = Day::of(now);
        let (reader, first, asked_at) = {
            let mut asked = self.asked();
            let it = &mut asked[index];
            let due = *it.due.get_or_insert_with(|| {
                // The last run may have asked just now. If its time lies ahead, nobody knows how
                // long ago that was, and a clock that begins anew at each start would ask at each.
                let since = it.kept.asked_at;
                let since = since.map(|at| now.unix().saturating_sub(at.unix()));
                let since = since.map(Duration::from_secs);
                elapsed + since.map_or(Duration::ZERO, |since| HOUR.saturating_sub(since))
            });
            if elapsed < due {
                return;
            }
            it.due = Some(elapsed + HOUR);
            it.kept.asked_at = Some(now);
            if self.keep(&it.kept).is_err() {
                // After a restart nobody would know that it was asked. The disk is full or
                // broken, which the record says already.
                return;
            }
            // After a long silence, everything since the last word is read again, and all that
            // there is to read if some of it was never asked for.
            let oldest = today.back(KEPT_DAYS);
            let has_all = it.kept.from.is_some_and(|from| from <= oldest);
            let last = it.kept.read_at.filter(|_| has_all).map(Day::of);
            let first = last.map_or(oldest, |last| last.min(today).back(AGAIN_DAYS).max(oldest));
            (Arc::clone(&it.reader), first, now)
        };
        let said = reader.read(first, today).and_then(|said| {
            let is_estimated = |it: &Earned| it.source == Source::Estimated;
            match reader.is_reported() && said.days.values().any(is_estimated) {
                true => Err(NoStatement::Failed {
                    message: "an estimate came where the marketplace gives its own figures"
                        .to_owned(),
                }),
                false => Ok(said),
            }
        });
        let mut asked = self.asked();
        let it = &mut asked[index];
        if it.kept.asked_at != Some(asked_at) {
            // The host cleared everything meanwhile, and this was asked before that.
            return;
        }
        let now = self.clock.now();
        // What the clock says is no reason to forget a day.
        let too_old = Files::of(&self.directory).ok().and_then(|it| it.too_old());
        let is_old = |day: &Day| too_old.is_some_and(|moment| day.start() < moment);
        match said {
            Ok(said) => {
                it.failures = 0;
                let last = it.kept.read_at.map(Day::of);
                it.kept.read_at = Some(now);
                it.kept.trouble = None;
                let mut before = match it.kept.statement.take() {
                    // Two units cannot stand beside each other.
                    Some(before) if before.unit == said.unit => before.days,
                    _ => {
                        it.kept.from = None;
                        BTreeMap::new()
                    }
                };
                let is_joined = last.is_some_and(|last| first <= last);
                let from = it.kept.from.filter(|_| is_joined);
                it.kept.from = Some(from.map_or(first, |from| from.min(first)));
                before.retain(|day, _| !is_old(day) && !(first..=today).contains(day));
                before.extend(said.days);
                it.kept.statement = Some(Statement {
                    days: before,
                    ..said
                });
            }
            Err(why) => {
                let pause = HOUR.saturating_mul(1 << it.failures.min(5));
                it.failures += 1;
                it.due = Some(self.clock.elapsed() + pause.min(LONGEST));
                it.kept.trouble = Some(Trouble { at: now, why });
                if let Some(said) = &mut it.kept.statement {
                    said.days.retain(|day, _| !is_old(day));
                }
            }
        }
        // What cannot be written is still shown, and read again after a restart.
        let _ = self.keep(&it.kept);
    }

    fn keep(&self, kept: &Kept) -> io::Result<()> {
        make(&self.directory)?;
        let file = file_of(&self.directory, &kept.marketplace);
        replace(&file, &serde_json::to_vec(kept)?, flush)
    }

    /// Forgets every statement. The files go with the rest of the directory, which the caller
    /// removes while this waits. Each marketplace is asked again when it would have been.
    pub(crate) fn clear_with<T>(&self, remove: impl FnOnce() -> T) -> T {
        let mut asked = self.asked();
        for it in asked.iter_mut() {
            it.reader.forget();
            it.kept = nothing(&*it.reader);
        }
        remove()
    }
}

fn file_of(directory: &Path, marketplace: &Marketplace) -> PathBuf {
    directory.join(format!("{FILE}{marketplace}.json"))
}

fn nothing(reader: &dyn Earnings) -> Kept {
    Kept {
        format: FORMAT,
        marketplace: reader.marketplace().clone(),
        about: reader.about(),
        asked_at: None,
        read_at: None,
        from: None,
        statement: None,
        trouble: None,
    }
}

/// The latest time in this file, if the file says any: when the marketplace was asked or answered,
/// or the last day with a figure. A clock can have been wrong at one of them.
pub(super) fn last_used(bytes: &[u8]) -> Option<Timestamp> {
    let kept: Kept = serde_json::from_slice(bytes).ok()?;
    let day = kept.statement.as_ref();
    let day = day.and_then(|it| it.days.keys().next_back());
    let day = day.map(|day| Timestamp::from_unix(day.start()));
    kept.asked_at.max(kept.read_at).max(day)
}

/// Reads what the last run kept. What cannot be understood, or is about something else, is set
/// aside.
fn take_up(directory: &Path, reader: &dyn Earnings, now: Timestamp) -> Kept {
    let file = file_of(directory, reader.marketplace());
    let Ok(bytes) = fs::read(&file) else {
        return nothing(reader);
    };
    let kept: Option<Kept> = serde_json::from_slice(&bytes).ok();
    let kept = kept.filter(|kept| {
        kept.format == FORMAT
            && kept.marketplace == *reader.marketplace()
            && kept.about == reader.about()
    });
    kept.unwrap_or_else(|| {
        // If it cannot be renamed, the next statement replaces it.
        let _ = set_aside(&file, now, Why::Damaged);
        nothing(reader)
    })
}

impl Kept {
    /// The marketplace.
    #[must_use]
    pub const fn marketplace(&self) -> &Marketplace {
        &self.marketplace
    }
}
