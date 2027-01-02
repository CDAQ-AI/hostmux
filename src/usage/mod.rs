//! Which marketplace had each GPU, when, and what that earned.
//!
//! The coordinator writes the record, because it alone knows who has a GPU. `holds.json` stays
//! the authority: the record follows it, and nothing is granted, released or blocked by what the
//! record says. If the record cannot be written, holds go on as before, and the time that is
//! missing from it is shown as not recorded.
//!
//! All of it is in plain files in one directory:
//!
//! - `2026-01.jsonl`, one for each month in UTC: a line for each change. [`lines`] has the form.
//! - `running.json`: when the coordinator was last at work, written each minute.
//! - `earnings-<marketplace>.json`: what a marketplace said that the host earned.
//!
//! A file that cannot be understood is renamed, never read and never deleted at once: it goes
//! after 400 days like the others, or when the host clears the record. The same becomes of what
//! lies ahead of the clock, so nothing goes because of a clock that was wrong.

pub mod answer;
pub mod earnings;
pub mod lines;
pub mod money;
pub mod record;
pub mod tally;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, DirBuilder, File};
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use answer::Answer;
use earnings::{Earnings, Till};
use record::{Keeper, Who};
use serde::{Deserialize, Serialize};

use crate::clock::{Clock, Timestamp};
use crate::names::{GpuId, Marketplace};

/// The directory's name in the coordinator's own.
pub const DIRECTORY: &str = "usage";
/// How many days are kept.
pub const KEPT_DAYS: u64 = 400;
/// What a file's name gets when the file is set aside. The time follows it.
const ASIDE: &str = ".aside-";
/// What follows the time if nothing is wrong with the file itself.
const BY_CLOCK: &str = "-clock";

/// Why a month's file was set aside.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// It cannot be read.
    Damaged,
    /// Some of it was later than the machine's clock. What was not is still in the record.
    Clock,
}

/// The record and what the marketplaces said of the host's earnings.
///
/// Two locks, each held for moments. Whoever wants both takes that of the earnings first.
pub struct Usage {
    directory: PathBuf,
    clock: Arc<dyn Clock>,
    keeper: Mutex<Keeper>,
    till: Till,
}

/// What the host is shown beside the holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Now {
    /// Since when each idle GPU has been so, as far as it was recorded.
    pub idle_since: BTreeMap<GpuId, Timestamp>,
    /// Why the record cannot be written, if so.
    pub record_error: Option<String>,
}

impl Usage {
    /// A record in the coordinator's directory, and the readers of the earnings.
    #[must_use]
    pub fn new(
        state_directory: &Path,
        clock: Arc<dyn Clock>,
        readers: Vec<Arc<dyn Earnings>>,
    ) -> Arc<Self> {
        let directory = state_directory.join(DIRECTORY);
        Arc::new(Self {
            keeper: Mutex::new(Keeper::new(directory.clone())),
            till: Till::new(directory.clone(), clock.clone(), readers),
            directory,
            clock,
        })
    }

    fn keeper(&self) -> MutexGuard<'_, Keeper> {
        // What is left half done is compared with the coordinator's state again.
        self.keeper.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Writes down who has the GPUs now. When it returns, that is on the disk, or it is written
    /// at the next look. `is_look` says that nobody waits for it. Gives the reason if it could
    /// not be written and could before.
    pub fn follow(
        &self,
        now: Timestamp,
        elapsed: Duration,
        who: Who,
        is_look: bool,
    ) -> Option<String> {
        let mut keeper = self.keeper();
        let was_well = keeper.error().is_none();
        keeper.follow(now, elapsed, who, is_look);
        let error = keeper.error().filter(|_| was_well);
        error.map(str::to_owned)
    }

    /// What `status` shows.
    #[must_use]
    pub fn now(&self) -> Now {
        let keeper = self.keeper();
        let idle = keeper.idle().map(|(gpu, since)| (gpu.clone(), since));
        Now {
            idle_since: idle.collect(),
            record_error: keeper.error().map(str::to_owned),
        }
    }

    /// The day that it is, in UTC.
    #[must_use]
    pub fn today(&self) -> Day {
        Day::of(self.clock.now())
    }

    /// Everything about the days from `first` to `last`, both included.
    ///
    /// # Errors
    ///
    /// The files cannot be read.
    pub fn answer(&self, first: Day, last: Day, everyone: &[Marketplace]) -> io::Result<Answer> {
        loop {
            let (live, error) = {
                let keeper = self.keeper();
                (keeper.extent(), keeper.error().map(str::to_owned))
            };
            // Nobody waits while the files are read.
            let tally = tally::tally(&self.directory, first, last, live)?;
            if tally.unreadable.is_empty() {
                let kept = self.till.kept();
                return Ok(Answer::new((first, last), tally, error, everyone, kept));
            }
            for month in tally.unreadable {
                self.keeper().give_up(month, self.clock.now())?;
            }
        }
    }

    /// Asks each marketplace that is due what was earned there. It takes as long as they do.
    pub fn look_at_earnings(&self) {
        self.till.look();
    }

    /// Whether any marketplace is asked for earnings.
    #[must_use]
    pub fn has_earnings(&self) -> bool {
        !self.till.is_empty()
    }

    /// Removes everything that is kept. The record begins anew at the coordinator's next look.
    ///
    /// # Errors
    ///
    /// Some of it may be gone.
    pub fn clear(&self) -> io::Result<()> {
        self.till.clear_with(|| self.keeper().clear())
    }
}

/// The seconds of a day.
pub(crate) const DAY: u64 = 86_400;

/// A day in UTC, written `2026-01-31`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Day(u64);

impl Day {
    /// The day this many days after 1970-01-01.
    #[must_use]
    pub const fn from_number(number: u64) -> Self {
        Self(Timestamp::from_unix(number.saturating_mul(DAY)).unix() / DAY)
    }

    /// The days from 1970-01-01 to it.
    #[must_use]
    pub const fn number(self) -> u64 {
        self.0
    }

    /// The day of a moment.
    #[must_use]
    pub const fn of(moment: Timestamp) -> Self {
        Self(moment.unix() / DAY)
    }

    /// Its first second, in seconds since 1970.
    pub(crate) const fn start(self) -> u64 {
        self.0 * DAY
    }

    /// The day so many days before it.
    #[must_use]
    pub const fn back(self, days: u64) -> Self {
        Self(self.0.saturating_sub(days))
    }
}

impl fmt::Display for Day {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = Timestamp::from_unix(self.start()).to_string();
        f.write_str(&text[..10])
    }
}

/// The text is no day or month as this tool writes one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidDate;

impl fmt::Display for InvalidDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a day must be written like 2026-01-31")
    }
}

impl TryFrom<String> for Day {
    type Error = InvalidDate;

    fn try_from(text: String) -> Result<Self, InvalidDate> {
        let moment = Timestamp::try_from(format!("{text}T00:00:00Z"));
        moment.map(Self::of).map_err(|_| InvalidDate)
    }
}

impl From<Day> for String {
    fn from(day: Day) -> Self {
        day.to_string()
    }
}

/// A month in UTC, written `2026-01`. It is known by its first day.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Month(Day);

impl Month {
    /// The month of a moment.
    #[must_use]
    pub fn of(moment: Timestamp) -> Self {
        let text = moment.to_string();
        Self::try_from(text[..7].to_owned()).expect("a moment has a month")
    }

    /// Its first second, in seconds since 1970.
    pub(crate) const fn start(self) -> u64 {
        self.0.start()
    }

    /// The month after it.
    #[must_use]
    pub fn next(self) -> Self {
        // No month has more than 31 days, and none so few that this skips it.
        Self::of(Timestamp::from_unix(self.start() + 32 * DAY))
    }

    /// The first second after it.
    pub(crate) fn end(self) -> u64 {
        self.next().start()
    }

    fn file(self) -> String {
        format!("{self}.jsonl")
    }
}

impl fmt::Display for Month {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.to_string()[..7])
    }
}

impl TryFrom<String> for Month {
    type Error = InvalidDate;

    fn try_from(text: String) -> Result<Self, InvalidDate> {
        Day::try_from(format!("{text}-01")).map(Self)
    }
}

impl From<Month> for String {
    fn from(month: Month) -> Self {
        month.to_string()
    }
}

/// The files of the record.
#[derive(Debug, Default)]
struct Files {
    /// The months that can be read, the oldest first.
    months: Vec<Month>,
    /// Those that were set aside, each with the name of its file.
    aside: Vec<(Month, Why, String)>,
    /// What else was set aside, and when.
    others: Vec<(u64, String)>,
    /// What marketplaces said of earnings.
    earnings: Vec<String>,
}

impl Files {
    /// Looks at the directory. One that is not there has none.
    fn of(directory: &Path) -> io::Result<Self> {
        let mut files = Self::default();
        let entries = match fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(files),
            Err(error) => return Err(error),
        };
        for entry in entries {
            let Ok(name) = entry?.file_name().into_string() else {
                continue;
            };
            let month = |name: &str| {
                let month = name.strip_suffix(".jsonl")?;
                Month::try_from(month.to_owned()).ok()
            };
            match name.split_once(ASIDE) {
                // A copy that was not finished.
                Some((_, rest)) if rest.ends_with(".new") => {}
                None if earnings::is_kept(&name) => files.earnings.push(name),
                None => files.months.extend(month(&name)),
                Some((first, at)) => match (month(first), at.parse()) {
                    (Some(month), _) => {
                        let why = match at.ends_with(BY_CLOCK) {
                            true => Why::Clock,
                            false => Why::Damaged,
                        };
                        files.aside.push((month, why, name));
                    }
                    (None, Ok(at)) => files.others.push((at, name)),
                    (None, Err(_)) => {}
                },
            }
        }
        files.months.sort_unstable();
        files.aside.sort_unstable();
        Ok(files)
    }

    /// The moment before which things are too old to be kept, if anything is.
    ///
    /// The clock does not say it: one that is years ahead goes as evenly as a right one. The
    /// record says it, once it has three months in a row, and by the first of them. A machine that
    /// was off for long has that again in its third month.
    ///
    /// A clock that is far ahead can still make such a row, in one spell of about a month or in
    /// several that touch three months one after the other. As long as the first of the three is a
    /// true one, nothing goes too early.
    fn too_old(&self) -> Option<u64> {
        let [.., first, second, third] = self.months[..] else {
            return None;
        };
        let is_a_row = first.next() == second && second.next() == third;
        is_a_row.then(|| first.start().saturating_sub(KEPT_DAYS * DAY))
    }
}

/// Makes the directory, for this process's user alone.
pub(crate) fn make(directory: &Path) -> io::Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)
}

/// Under which name a file is set aside.
fn aside_of(file: &Path, now: Timestamp, why: Why) -> PathBuf {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let end = match why {
        Why::Damaged => "",
        Why::Clock => BY_CLOCK,
    };
    // Two in one second keep a name each.
    let free = (now.unix()..)
        .map(|at| file.with_file_name(format!("{name}{ASIDE}{at}{end}")))
        .find(|path| fs::symlink_metadata(path).is_err());
    free.expect("there are more seconds than files")
}

/// Renames a file so that it is not read again, and nothing of it is lost.
fn set_aside(file: &Path, now: Timestamp, why: Why) -> io::Result<()> {
    fs::rename(file, aside_of(file, now, why))?;
    crate::file::flush(&File::open(file.parent().unwrap_or(Path::new("/")))?)
}

/// Removes everything that is kept in the directory: the record, what was set aside and the
/// kept earnings. What is not this tool's stays.
///
/// # Errors
///
/// Some of it may be gone.
pub fn clear(directory: &Path) -> io::Result<()> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        if is_ours(&name.to_string_lossy()) {
            fs::remove_file(entry.path())?;
        }
    }
    crate::file::flush(&File::open(directory)?)
}

/// Whether a file of this name is one that is written here.
fn is_ours(name: &str) -> bool {
    let first = name.split_once(ASIDE).map_or(name, |(first, _)| first);
    let first = first.strip_suffix(".new").unwrap_or(first);
    let is_month = first
        .strip_suffix(".jsonl")
        .is_some_and(|month| Month::try_from(month.to_owned()).is_ok());
    is_month || first == record::RUNNING || earnings::is_kept(first) || earnings::is_counted(first)
}
