//! Time, passed in so that a test decides what time it is.

#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::fmt;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// A moment, in whole seconds of UTC. It is written `2026-01-31T09:05:00Z`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Timestamp(u64);

/// The last second of the year 9999, the latest a four-digit year can write.
const LATEST: u64 = 253_402_300_799;

impl Timestamp {
    /// The moment this many seconds after the start of 1970, held to the
    /// range that four digits of year can write.
    #[must_use]
    pub const fn from_unix(seconds: u64) -> Self {
        Self(if seconds > LATEST { LATEST } else { seconds })
    }

    /// The seconds from the start of 1970 to this moment.
    #[must_use]
    pub const fn unix(self) -> u64 {
        self.0
    }

    /// This moment and `later` after it.
    #[must_use]
    pub const fn plus(self, later: Duration) -> Self {
        Self::from_unix(self.0.saturating_add(later.as_secs()))
    }
}

/// Days from 1970-01-01 to a date of the Gregorian calendar. Years are counted
/// from March, so that a leap day is a year's last day.
const fn days_from_date(year: u64, month: u64, day: u64) -> u64 {
    let year = if month <= 2 { year - 1 } else { year };
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    year * 365 + year / 4 - year / 100 + year / 400 + day_of_year - 719_468
}

const fn date_from_days(days: u64) -> (u64, u64, u64) {
    let days = days + 719_468;
    let era = days / 146_097;
    let day_of_era = days % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * from_march + 2) / 5 + 1;
    let month = if from_march < 10 {
        from_march + 3
    } else {
        from_march - 9
    };
    let year = era * 400 + year_of_era + if month <= 2 { 1 } else { 0 };
    (year, month, day)
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (year, month, day) = date_from_days(self.0 / 86_400);
        let second = self.0 % 86_400;
        write!(
            f,
            "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
            second / 3600,
            second / 60 % 60,
            second % 60
        )
    }
}

impl From<Timestamp> for String {
    fn from(moment: Timestamp) -> Self {
        moment.to_string()
    }
}

/// The text is not a moment as this tool writes one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidTimestamp;

impl fmt::Display for InvalidTimestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a time must be written like 2026-01-31T09:05:00Z")
    }
}

impl std::error::Error for InvalidTimestamp {}

impl TryFrom<String> for Timestamp {
    type Error = InvalidTimestamp;

    fn try_from(text: String) -> Result<Self, InvalidTimestamp> {
        let part = |from: usize, to: usize| -> Option<u64> { text.get(from..to)?.parse().ok() };
        let read = || -> Option<Self> {
            let (year, month, day) = (part(0, 4)?, part(5, 7)?, part(8, 10)?);
            let (hour, minute, second) = (part(11, 13)?, part(14, 16)?, part(17, 19)?);
            if year < 1970 || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
                return None;
            }
            let days = days_from_date(year, month, day);
            Some(Self(days * 86_400 + hour * 3600 + minute * 60 + second))
        };
        // Writing it back refuses everything the parts let through: a wrong
        // separator, an hour of 25, the 30th of February.
        read()
            .filter(|moment| moment.to_string() == text)
            .ok_or(InvalidTimestamp)
    }
}

/// Where the coordinator gets the time from.
pub trait Clock: Send + Sync {
    /// The time of day, for people and records. It can jump.
    fn now(&self) -> Timestamp;
    /// Time since some fixed start, for deadlines. It never goes back.
    fn elapsed(&self) -> Duration;
    /// Waits.
    fn sleep(&self, duration: Duration);
}

/// The machine's own clock.
#[derive(Debug)]
pub struct SystemClock(Instant);

impl Default for SystemClock {
    fn default() -> Self {
        Self(Instant::now())
    }
}

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        // A machine whose clock is before 1970 gets 1970.
        let since = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        Timestamp::from_unix(since.as_secs())
    }

    fn elapsed(&self) -> Duration {
        self.0.elapsed()
    }

    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

type Step = Box<dyn FnOnce() + Send>;

/// A clock for tests. It moves only when told to, and sleeping moves it at
/// once. What should happen during a sleep is queued with [`ManualClock::during_sleep`].
#[derive(Default)]
pub struct ManualClock {
    elapsed: Mutex<Duration>,
    steps: Mutex<VecDeque<Step>>,
}

impl ManualClock {
    /// Moves the clock on.
    pub fn advance(&self, duration: Duration) {
        *self.elapsed.lock().unwrap_or_else(PoisonError::into_inner) += duration;
    }

    /// Queues what happens during the next sleep that has nothing queued.
    pub fn during_sleep(&self, step: impl FnOnce() + Send + 'static) {
        self.steps
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(Box::new(step));
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Timestamp {
        // 2026-01-01T00:00:00Z.
        Timestamp::from_unix(1_767_225_600).plus(self.elapsed())
    }

    fn elapsed(&self) -> Duration {
        *self.elapsed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn sleep(&self, duration: Duration) {
        self.advance(duration);
        // Taken out first: the step may itself use the clock.
        let step = self
            .steps
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front();
        if let Some(step) = step {
            step();
        }
    }
}
