//! How an amount of hours or of money is said when none of it is known, or only a part. The
//! command and the web page have every such word from here, so that what is not known never reads
//! as zero.

use super::figures::Sum;
use super::renters::{hours_of, long};
use crate::clock::Timestamp;
use crate::usage::{DAY, Day};

/// The coordinator writes once a minute that it runs. If the last time is longer ago than this, in
/// seconds, nobody wrote since.
const LATE: u64 = 600;
/// Seconds that change no figure, because hours have one decimal.
const NEGLIGIBLE: u64 = 180;

const NOT_RECORDED: &str = "Not recorded";
const BEFORE: &str = "Before the record began";
const NOT_YET: &str = "Nothing recorded yet";

/// How much of a day, a week or a period was recorded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Known {
    /// Nothing of it, in words.
    Nothing(&'static str),
    /// All of it but so many seconds, which can be none.
    AllBut {
        /// How many.
        missing_s: u64,
        /// How many of them were before the record began.
        before_s: u64,
    },
}

/// What the record has of a stretch of whole days.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Recorded {
    /// The seconds that were recorded.
    pub recorded_s: u64,
    /// The seconds that were not, of what is over.
    pub missing_s: u64,
    /// How many of those were before the record began.
    pub before_s: u64,
    /// All of it was before the record began.
    pub is_before: bool,
}

impl Recorded {
    /// What there is of a day. `since` and `until` are those of the record, which can have ended
    /// a while ago because it cannot be written.
    #[must_use]
    pub fn of_day(
        day: Day,
        recorded_s: u64,
        (since, until): (Option<Timestamp>, Option<Timestamp>),
        now: Timestamp,
    ) -> Self {
        let last = match until {
            Some(until) if !is_late(until, now) => until.max(Timestamp::from_unix(day.start())),
            // A day that has just begun has its first note within a minute.
            None if now.unix() < day.start() + LATE => Timestamp::from_unix(day.start()),
            _ => now,
        };
        let begun = |at: Timestamp| at.unix().saturating_sub(day.start()).min(DAY);
        let missing_s = begun(last).saturating_sub(recorded_s);
        Self {
            recorded_s,
            missing_s,
            before_s: since.map_or(0, begun).min(missing_s),
            is_before: since.is_some_and(|since| day < Day::of(since)),
        }
    }

    /// The same of two stretches together.
    #[must_use]
    pub const fn and(self, other: Self) -> Self {
        Self {
            recorded_s: self.recorded_s + other.recorded_s,
            missing_s: self.missing_s + other.missing_s,
            before_s: self.before_s + other.before_s,
            is_before: self.is_before && other.is_before,
        }
    }

    /// How much of it is known. The one place that decides it.
    #[must_use]
    pub const fn known(self) -> Known {
        match self {
            Self {
                is_before: true, ..
            } => Known::Nothing(BEFORE),
            Self {
                recorded_s: 0,
                missing_s: 1..,
                ..
            } => Known::Nothing(NOT_RECORDED),
            Self { recorded_s: 0, .. } => Known::Nothing(NOT_YET),
            Self {
                missing_s,
                before_s,
                ..
            } => Known::AllBut {
                missing_s,
                before_s,
            },
        }
    }

    /// What a table has under "Not recorded".
    #[must_use]
    pub fn missing(self) -> String {
        match self {
            Self {
                is_before: true, ..
            } => BEFORE.to_lowercase(),
            Self {
                recorded_s: 0,
                missing_s: 0,
                ..
            } => "nothing yet".to_owned(),
            Self { missing_s: 0, .. } => "-".to_owned(),
            Self { missing_s, .. } => long(missing_s),
        }
    }
}

/// Since when nobody writes the record any more, and until when that is known, if so. `to` is the
/// last day that was asked for.
#[must_use]
pub fn unwritten(until: Timestamp, to: Day, now: Timestamp) -> Option<(Timestamp, Timestamp)> {
    let end = now.min(Timestamp::from_unix(to.start() + DAY));
    is_late(until, end).then_some((until, end))
}

fn is_late(until: Timestamp, now: Timestamp) -> bool {
    now.unix() > until.unix() + LATE
}

/// An amount in words, with what is not known of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Said {
    /// The amount. Nothing if none of it is known.
    amount: Option<String>,
    /// What is not known, as a sentence without its full stop.
    lacks: Option<String>,
    /// What stands for the amount if there is none.
    nothing: &'static str,
    /// What follows a zero that is only of a part.
    of_a_part: &'static str,
    is_zero: bool,
    is_partly_known: bool,
}

impl Said {
    /// Hours of GPUs.
    #[must_use]
    pub fn hours(seconds: u64, known: Known) -> Self {
        let (amount, lacks, is_partly_known) = match known {
            Known::Nothing(why) => (None, Some(why.to_owned()), false),
            Known::AllBut { missing_s: 0, .. } => (Some(seconds), None, false),
            Known::AllBut {
                missing_s,
                before_s,
            } => {
                // Beside it the page says how long the coordinator was off, without that time.
                let before = match before_s {
                    0 => String::new(),
                    all if all == missing_s => ", all of it before the record began".to_owned(),
                    part => format!(", {} of it before the record began", long(part)),
                };
                let lacks = format!("Not recorded for {}{before}", long(missing_s));
                (Some(seconds), Some(lacks), missing_s >= NEGLIGIBLE)
            }
        };
        Self {
            amount: amount.map(|seconds| format!("{} h", hours_of(seconds))),
            lacks,
            nothing: "No record",
            of_a_part: " recorded",
            is_zero: seconds < NEGLIGIBLE,
            is_partly_known,
        }
    }

    /// Money, of a stretch with so many days without a figure.
    #[must_use]
    pub fn money(sum: Option<&Sum>, days: u64, words: impl Fn(&Sum) -> String) -> Self {
        let lacks = match days {
            0 => None,
            1 => Some("One day has no figure".to_owned()),
            days => Some(format!("{days} days have no figure")),
        };
        Self {
            amount: sum.map(words),
            lacks: lacks.filter(|_| sum.is_some()),
            nothing: "No figure",
            of_a_part: ", partly known",
            is_zero: sum.is_some_and(|sum| sum.amount == Default::default()),
            is_partly_known: days > 0,
        }
    }

    /// Whether there is an amount.
    #[must_use]
    pub const fn is_there(&self) -> bool {
        self.amount.is_some()
    }

    /// The amount alone, for a sentence that says beside it what is missing.
    #[must_use]
    pub fn amount(&self) -> &str {
        self.amount.as_deref().unwrap_or(self.nothing)
    }

    /// What is not known, if something.
    #[must_use]
    pub fn lacks(&self) -> Option<&str> {
        self.lacks.as_deref()
    }

    /// The amount where what is missing is said beside it. A zero says itself that it is only of
    /// what is known.
    #[must_use]
    pub fn brief(&self) -> String {
        match &self.amount {
            None => self.nothing.to_owned(),
            Some(amount) if self.is_zero && self.is_partly_known => {
                format!("{amount}{}", self.of_a_part)
            }
            Some(amount) => amount.clone(),
        }
    }

    /// The same for a cell of a table.
    #[must_use]
    pub fn in_cell(&self) -> String {
        match self.is_there() {
            true => self.brief(),
            false => "-".to_owned(),
        }
    }

    /// The amount where nothing else is said.
    #[must_use]
    pub fn alone(&self) -> String {
        match &self.amount {
            Some(amount) if self.is_partly_known => format!("{amount}, partly known"),
            Some(amount) => amount.clone(),
            None => self.nothing.to_lowercase(),
        }
    }

    /// The amount and all that is not known of it.
    #[must_use]
    pub fn in_full(&self) -> String {
        match (&self.amount, &self.lacks) {
            (None, None) => self.nothing.to_owned(),
            (None, Some(lacks)) => lacks.clone(),
            (Some(_), None) => self.brief(),
            (Some(amount), Some(lacks)) => {
                format!("{amount}, {}", super::figures::small(lacks))
            }
        }
    }
}
