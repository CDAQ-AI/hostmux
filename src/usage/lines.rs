//! The form of the record: one JSON object on each line of a month's file.
//!
//! The first line says which form and which month it is. The second says everything that is so at
//! that moment, so that a month can be read without the one before it. The same line comes again
//! when the coordinator starts, and when the machine's GPUs change. A file that ends without
//! `stopped` goes on to the end of its month, unless it is the one that is being written.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

use super::Month;
use crate::clock::Timestamp;
use crate::coordinator::book::Kind;
use crate::names::{Class, GpuId, Marketplace};

/// The version of the form.
pub const FORMAT: u32 = 1;

/// Somebody who has GPUs: a hold, or one GPU of a renter who was seen on a watched marketplace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Span {
    /// Names it for as long as it lasts, also across a restart.
    pub id: String,
    /// Whose renter it is, or for whom the GPUs are kept.
    pub marketplace: Marketplace,
    /// The GPUs.
    pub gpus: Vec<GpuId>,
    /// The kind of renter.
    pub class: Class,
    /// Whether a renter has them, or they are kept or tested with.
    pub kind: Kind,
    /// Since when, by the coordinator's own state.
    pub since: Timestamp,
}

/// One line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Line {
    /// The first line of a file.
    Record {
        /// The version of the form.
        format: u32,
        /// The month.
        month: Month,
    },
    /// Everything that is so at a moment. What came before and is not here is over.
    State {
        /// When.
        at: Timestamp,
        /// The machine's GPUs, each with since when it is known to be idle, if it is.
        gpus: BTreeMap<GpuId, Option<Timestamp>>,
        /// Everybody who has GPUs.
        open: Vec<Span>,
    },
    /// Somebody has GPUs from now on.
    Began {
        /// When.
        at: Timestamp,
        /// Who.
        hold: Span,
    },
    /// They have them no more.
    Ended {
        /// When.
        at: Timestamp,
        /// Who, by the name that it began with.
        id: String,
    },
    /// Nothing is known from here until the next `state`.
    Stopped {
        /// When.
        at: Timestamp,
    },
}

impl Line {
    /// The line as it is written, with its end.
    pub(super) fn text(&self) -> String {
        let mut text = serde_json::to_string(self).expect("a line is text");
        text.push('\n');
        text
    }

    /// When it was. The first line of a file has no time.
    pub(super) const fn at(&self) -> Option<Timestamp> {
        match self {
            Self::Record { .. } => None,
            Self::State { at, .. }
            | Self::Began { at, .. }
            | Self::Ended { at, .. }
            | Self::Stopped { at } => Some(*at),
        }
    }
}

/// Why a file cannot be read. It is set aside then.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unreadable;

/// Reads a month's file, and gives each line after the first in its order, with
/// where it ends. What comes back is how
/// many bytes of it are good.
///
/// Only the last line can have been cut short, by a crash while it was being written. Nobody has
/// relied on it, so it is dropped.
///
/// # Errors
///
/// Another line cannot be read, or the file has another form. Some lines may have been given.
pub fn read(
    bytes: &[u8],
    month: Month,
    mut each: impl FnMut(Line, usize),
) -> Result<usize, Unreadable> {
    let mut good = 0;
    let mut is_first = true;
    let mut rest = bytes;
    while !rest.is_empty() {
        let Some(end) = rest.iter().position(|byte| *byte == b'\n') else {
            break;
        };
        let (line, after) = (&rest[..end], &rest[end + 1..]);
        if is_first {
            // A form that is not known can have more in its first line than this one.
            let first: Value = serde_json::from_slice(line).map_err(|_| Unreadable)?;
            let wanted = Line::Record {
                format: FORMAT,
                month,
            };
            if serde_json::from_value::<Line>(first).ok() != Some(wanted) {
                return Err(Unreadable);
            }
            is_first = false;
        } else {
            match serde_json::from_slice(line) {
                Ok(Line::Record { .. }) => return Err(Unreadable),
                Ok(line) => each(line, good + end + 1),
                Err(_) if after.is_empty() => break,
                Err(_) => return Err(Unreadable),
            }
        }
        good += end + 1;
        rest = after;
    }
    match is_first {
        true => Err(Unreadable),
        false => Ok(good),
    }
}
