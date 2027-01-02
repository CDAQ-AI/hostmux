//! The key as the host gives it: with the day on which it ends.
//!
//! Every key of Lium's ends, after 90 days if its owner chose nothing else, and Lium's API does
//! not say when. So the day is kept in the key's file, right behind the key. A new key brings its
//! own day, and the two cannot get out of step.

use std::path::Path;

use crate::adapter::KeyFile;
use crate::adapter::key::{Key, Others};
use crate::clock::Timestamp;

/// How a host writes it.
pub const FORM: &str = "the key, an @, and the day on which it ends, as in lpk_...@2027-03-31";

/// How each of Lium's keys begins.
const START: &str = "lpk_";
const DAY: u64 = 86_400;

/// So many days before the end the host is told, each time once.
const WARNED: [u64; 5] = [14, 7, 3, 1, 0];

/// A key and its last day.
#[derive(Clone, Debug)]
pub struct Pass {
    /// The key.
    pub key: Key,
    /// The day, such as `2027-03-31`.
    pub last_day: String,
    /// Its first second.
    ends: u64,
}

impl Pass {
    /// Takes what a host typed. A space or a comma does in place of the `@`.
    ///
    /// # Errors
    ///
    /// Says what is wrong, without the text.
    pub fn new(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let wrong = |why: &str| format!("{why}. What is needed is {FORM}");
        let Some((key, day)) = text.split_once(|c: char| c == '@' || c == ',' || c.is_whitespace())
        else {
            return Err(wrong(
                "it does not say when the key ends, which you chose when you made it and which \
                 hostmux cannot ask Lium",
            ));
        };
        if !key.starts_with(START) {
            return Err(wrong("it is no key of Lium's, which begins with lpk_"));
        }
        let day = day.trim_matches(|c: char| c == '@' || c == ',' || c.is_whitespace());
        let moment = Timestamp::try_from(format!("{day}T00:00:00Z"));
        let moment = moment.map_err(|_| wrong("the day is not written like 2027-03-31"))?;
        Ok(Self {
            key: Key::new(key).map_err(|why| wrong(&why))?,
            last_day: day.to_owned(),
            ends: moment.unix(),
        })
    }

    /// Reads it from a file that only its owner can read.
    ///
    /// # Errors
    ///
    /// As [`Key::read`].
    pub fn read(path: &Path) -> Result<Self, String> {
        Self::in_file(&Key::read(path)?)
    }

    /// Takes it from its file.
    ///
    /// # Errors
    ///
    /// As [`Key::from_file`].
    pub fn from_file(file: &KeyFile) -> Result<Self, String> {
        Self::in_file(&Key::from_file(file)?)
    }

    fn in_file(whole: &Key) -> Result<Self, String> {
        let why = |why| format!("the file that `key_file` names: {why}");
        Self::new(whole.text()).map_err(why)
    }

    /// The same, whose texts hold none of these other keys either.
    #[must_use]
    pub fn beside(self, others: Others) -> Self {
        let key = self.key.beside(others);
        Self { key, ..self }
    }

    /// How it is kept.
    #[must_use]
    pub fn line(&self) -> String {
        format!("{}@{}", self.key.text(), self.last_day)
    }

    /// The days that are left, which are 0 on the last one. `None` once that is over.
    #[must_use]
    pub fn days_left(&self, now: Timestamp) -> Option<u64> {
        (self.ends / DAY).checked_sub(now.unix() / DAY)
    }

    /// What the host is to do about its end, once that is near or over.
    #[must_use]
    pub fn warning(&self, now: Timestamp) -> Option<String> {
        let what = match self.days_left(now) {
            Some(days) if days > WARNED[0] => return None,
            Some(0) => "ends today".to_owned(),
            Some(1) => format!("ends on {}, in 1 day", self.last_day),
            Some(days) => format!("ends on {}, in {days} days", self.last_day),
            None => format!("ended on {}", self.last_day),
        };
        Some(format!(
            "The key for Lium {what}. Without one that Lium takes, hostmux cannot pause your node \
             there and gives no GPU to anybody, on any marketplace. Make a new one with the scopes \
             read and price on https://provider.lium.io/settings, remove the old one's file, and \
             run `hostmux setup` with the new one"
        ))
    }

    /// Which of the warnings is due now, as a number that grows.
    pub(super) fn stage(&self, now: Timestamp) -> usize {
        match self.days_left(now) {
            None => WARNED.len() + 1,
            Some(left) => WARNED.iter().filter(|days| left <= **days).count(),
        }
    }
}
