//! Amounts of money, added without rounding.

use std::fmt;
use std::iter::Sum;
use std::ops::{Add, AddAssign, Sub};

use serde::{Deserialize, Serialize};

/// The parts that a unit is counted in.
const PARTS: i128 = 1_000_000_000;
const DIGITS: usize = 9;
/// More than anybody earns. Beyond it a number is wrong.
const MOST: f64 = 1e15;

/// An amount in some unit, to nine decimals. It is written as text, so that no program
/// that reads it rounds it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Amount(i128);

/// The text or the number is no amount.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidAmount;

impl fmt::Display for InvalidAmount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an amount must be a number with at most nine decimals")
    }
}

impl Amount {
    /// An amount that a marketplace gave as a number.
    ///
    /// # Errors
    ///
    /// It is no number that can be one.
    pub fn from_number(number: f64) -> Result<Self, InvalidAmount> {
        if !number.is_finite() || number.abs() > MOST {
            return Err(InvalidAmount);
        }
        Self::try_from(format!("{number:.DIGITS$}"))
    }

    /// What it comes to in an hour, if it was earned in so many seconds.
    #[must_use]
    pub const fn per_hour(self, seconds: u64) -> Option<Self> {
        match seconds {
            0 => None,
            _ => Some(Self(self.0 * 3600 / seconds as i128)),
        }
    }

    /// One part of it, if it is divided into so many.
    #[must_use]
    pub const fn divided_by(self, parts: usize) -> Self {
        match parts {
            0 => self,
            _ => Self(self.0 / parts as i128),
        }
    }

    /// About how much it is, for a drawing or a share. Nothing is ever added up with it.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn size(self) -> f64 {
        self.0 as f64 / PARTS as f64
    }

    /// Whether the two are one sum but for the rounding of so many figures, a cent for each.
    #[must_use]
    pub fn is_near(self, other: Self, figures: usize) -> bool {
        (self.0 - other.0).abs() <= figures as i128 * (PARTS / 100)
    }

    /// The amount with so many decimals, for a person.
    #[must_use]
    pub fn rounded(self, decimals: usize) -> String {
        let decimals = decimals.min(DIGITS);
        let step = 10_i128.pow((DIGITS - decimals) as u32);
        let half = step / 2 * self.0.signum();
        let whole = (self.0 + half) / step * step;
        let text = Self(whole).in_full();
        match decimals {
            0 => text[..text.len() - DIGITS - 1].to_owned(),
            _ => text[..text.len() - DIGITS + decimals].to_owned(),
        }
    }

    /// The amount for a person: with two decimals, or with as many as it takes to be more than
    /// nothing if it is.
    #[must_use]
    pub fn shown(self) -> String {
        let is_told = |decimals: &usize| {
            let text = self.rounded(*decimals);
            self == Self::default() || text.bytes().any(|it| (b'1'..=b'9').contains(&it))
        };
        self.rounded((2..=DIGITS).find(is_told).unwrap_or(DIGITS))
    }

    fn in_full(self) -> String {
        let sign = if self.0 < 0 { "-" } else { "" };
        let parts = self.0.abs();
        format!("{sign}{}.{:0DIGITS$}", parts / PARTS, parts % PARTS)
    }
}

impl fmt::Display for Amount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = self.in_full();
        let least = text.len() - DIGITS + 2;
        let end = text.trim_end_matches('0').len().max(least);
        f.write_str(&text[..end])
    }
}

impl From<Amount> for String {
    fn from(amount: Amount) -> Self {
        amount.to_string()
    }
}

impl TryFrom<String> for Amount {
    type Error = InvalidAmount;

    fn try_from(text: String) -> Result<Self, InvalidAmount> {
        let (is_negative, digits) = match text.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, text.as_str()),
        };
        let (whole, part) = digits.split_once('.').unwrap_or((digits, "0"));
        let is_number = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
        if !is_number(whole) || !is_number(part) || part.len() > DIGITS || whole.len() > 18 {
            return Err(InvalidAmount);
        }
        let whole: i128 = whole.parse().map_err(|_| InvalidAmount)?;
        let part: i128 = format!("{part:0<DIGITS$}")
            .parse()
            .map_err(|_| InvalidAmount)?;
        let parts = whole * PARTS + part;
        Ok(Self(if is_negative { -parts } else { parts }))
    }
}

impl Add for Amount {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self(self.0.saturating_add(other.0))
    }
}

impl Sub for Amount {
    type Output = Self;

    fn sub(self, other: Self) -> Self {
        Self(self.0.saturating_sub(other.0))
    }
}

impl AddAssign for Amount {
    fn add_assign(&mut self, other: Self) {
        *self = *self + other;
    }
}

impl Sum for Amount {
    fn sum<I: Iterator<Item = Self>>(all: I) -> Self {
        all.fold(Self::default(), Add::add)
    }
}
