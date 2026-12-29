//! What setup changed, on disk, with what it takes to undo it.

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::change::Change;
use super::host::{Act, FileAt, Found, HostError, Look};
use crate::VERSION;
use crate::clock::Timestamp;

/// The directory of the record. It is root's alone, and not the coordinator's:
/// root undoes what the record says.
pub const DIRECTORY: &str = "/var/lib/hostmux-setup";
/// The record.
pub const FILE: &str = "/var/lib/hostmux-setup/changes.json";

/// The version of the file's format. Version 1 had no listing among the changes, and
/// not what an uninstall found. Version 2 had no first file of holds. Version 3 did not keep
/// what a `remove` took out of the settings. All of them are read as well.
const FORMAT: u32 = 4;

/// How far a change has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// It may have been made, in part or whole.
    Started,
    /// It was made and seen to work.
    Done,
}

/// One change that was made.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Row {
    /// The step it belongs to.
    pub step: String,
    /// What was done.
    pub change: Change,
    /// How far it has come.
    pub state: State,
    /// When it was started.
    pub at: Timestamp,
    /// Why it cannot be undone, if it cannot.
    pub cannot_be_undone: Option<String>,
}

impl Row {
    /// Whether it is a listing.
    #[must_use]
    pub const fn is_listing(&self) -> bool {
        matches!(self.change, Change::Listing(_))
    }
}

/// A listing on a marketplace. hostmux never ends one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Listing {
    /// The marketplace, as people know it.
    pub marketplace: String,
    /// hostmux gave it its values. Otherwise it was there and was kept.
    pub created: bool,
    /// Where the host ends it.
    pub ends_at: String,
}

/// What an uninstall found on the marketplaces that stays there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Elsewhere {
    /// When it looked, after the coordinator had stopped.
    pub at: Timestamp,
    /// What it found, for the host.
    pub found: Vec<String>,
}

/// A marketplace that a `remove` took out of the coordinator's settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Removed {
    /// The marketplace's name.
    pub marketplace: String,
    /// Its entry among those that the coordinator watched, as long as its key is there: it
    /// takes both to find the blocks. `None` once the key has gone.
    pub entry: Option<Value>,
    /// Whether it listed the machine then. `None` if that could not be told.
    pub is_listed: Option<bool>,
    /// Somebody was on the machine there then, whose contract may have stopped and can start
    /// again.
    #[serde(default)]
    pub has_someone: bool,
    /// Every block of hostmux's was seen to have gone. Its key can still be there: hostmux
    /// deletes none that was changed.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_clear: bool,
    /// When it was taken out.
    pub at: Timestamp,
}

#[expect(clippy::trivially_copy_pass_by_ref, reason = "serde asks for it")]
const fn is_false(it: &bool) -> bool {
    !*it
}

impl Removed {
    /// Whether somebody can get a GPU there although hostmux does not watch it.
    #[must_use]
    pub fn may_go_on(&self) -> bool {
        self.is_listed != Some(false) || self.has_someone
    }
}

/// Why the record cannot be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecordError {
    /// It could not be looked at.
    Unknown(HostError),
    /// It is there, and hostmux may not act on it.
    Unusable(String),
}

impl fmt::Display for RecordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown(error) => write!(f, "{FILE}: {error}"),
            Self::Unusable(why) => write!(
                f,
                "{FILE}, the record of what setup changed, cannot be used: {why}. Nothing was \
                 changed, and the file is left as it is"
            ),
        }
    }
}

impl std::error::Error for RecordError {}

/// The record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    format: u32,
    /// The version of hostmux that wrote it last.
    hostmux: String,
    /// Every change that was made and not undone, in the order in which one needs
    /// the other. They are undone from the end.
    pub changes: Vec<Row>,
    /// The listings that setup made or kept.
    pub listings: Vec<Listing>,
    /// What an uninstall found on the marketplaces that stays there. `None` until
    /// one has looked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elsewhere: Option<Elsewhere>,
    /// The watched marketplaces that a `remove` took out of the settings and that may still
    /// matter: their key is there, or they may go on renting the machine out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<Removed>,
}

impl Default for Record {
    fn default() -> Self {
        Self {
            format: FORMAT,
            hostmux: VERSION.to_owned(),
            changes: Vec::new(),
            listings: Vec::new(),
            elsewhere: None,
            removed: Vec::new(),
        }
    }
}

impl Record {
    /// Reads the record. A machine without one gives an empty one.
    ///
    /// # Errors
    ///
    /// Says why it cannot be used. It is left as it is.
    pub fn read(look: &dyn Look) -> Result<Self, RecordError> {
        // Whoever can write it can have root write or remove any file.
        let is_roots = |uid: u32, mode: u32| uid == 0 && mode & 0o022 == 0;
        let not_roots = || {
            let why = "it does not belong to root, or others can write it";
            Err(RecordError::Unusable(why.to_owned()))
        };
        match look.find(DIRECTORY).map_err(RecordError::Unknown)? {
            Found::Nothing => return Ok(Self::default()),
            Found::Directory { mode, uid, .. } if is_roots(uid, mode) => {}
            _ => return not_roots(),
        }
        let file = match look.find(FILE).map_err(RecordError::Unknown)? {
            Found::Nothing => return Ok(Self::default()),
            Found::File(file) if is_roots(file.uid, file.mode) => file,
            _ => return not_roots(),
        };
        parse(&file.bytes).map_err(RecordError::Unusable)
    }

    /// Whether nothing is in it.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty() && self.listings.is_empty()
    }

    /// Notes a listing, one for each marketplace. One that hostmux made stays
    /// one that it made.
    pub fn add_listing(&mut self, listing: &Listing) {
        let mut listings = self.listings.iter_mut();
        match listings.find(|it| it.marketplace == listing.marketplace) {
            Some(there) if listing.created => there.clone_from(listing),
            Some(_) => {}
            None => self.listings.push(listing.clone()),
        }
    }

    /// Whether a listing would change what is noted.
    #[must_use]
    pub fn has_listing(&self, listing: &Listing) -> bool {
        let mut after = self.clone();
        after.add_listing(listing);
        after.listings == self.listings
    }

    /// Notes a marketplace that is taken out of the settings, in place of an earlier note.
    pub fn note_removed(&mut self, removed: Removed) {
        self.removed
            .retain(|it| it.marketplace != removed.marketplace);
        self.removed.push(removed);
    }

    /// Forgets the notes of marketplaces that the settings name again. Says whether there
    /// were any.
    pub fn forget_removed(&mut self, is_named: impl Fn(&str) -> bool) -> bool {
        let before = self.removed.len();
        self.removed.retain(|it| !is_named(&it.marketplace));
        self.removed.len() < before
    }

    /// Nothing more can be asked of this marketplace, once no key of its is left. What stays
    /// is that it may go on renting the machine out.
    pub(super) fn has_lost_key(&mut self, marketplace: &str) {
        let mut rows = self.changes.iter();
        let is_its_key = |row: &Row| matches!(&row.change, Change::Key { marketplace: of, .. } if of == marketplace);
        if rows.any(is_its_key) {
            return;
        }
        for it in &mut self.removed {
            if it.marketplace == marketplace {
                it.entry = None;
            }
        }
        self.removed
            .retain(|it| it.entry.is_some() || it.may_go_on());
    }

    /// What setup wrote to a file, the last first.
    fn files<'a>(
        &'a self,
        path: &'a str,
    ) -> impl Iterator<Item = (&'a Row, &'a str, Option<&'a str>)> {
        let rows = self.changes.iter().rev();
        rows.filter_map(move |row| match &row.change {
            Change::File {
                path: at,
                text,
                before,
                ..
            } if at == path => Some((row, text.as_str(), before.as_deref())),
            _ => None,
        })
    }

    /// What setup last wrote to a file, and whether that was finished.
    #[must_use]
    pub fn last_text<'a>(&'a self, path: &'a str) -> Option<(&'a str, State)> {
        let mut files = self.files(path);
        files.next().map(|(row, text, _)| (text, row.state))
    }

    /// What a file of setup's held when setup last finished with it. One whose
    /// replacement was only started may still have been the old one.
    #[must_use]
    pub fn settled_text<'a>(&'a self, path: &'a str) -> Option<&'a str> {
        let mut files = self.files(path);
        files
            .next()
            .and_then(|(row, text, before)| match row.state {
                State::Done => Some(text),
                State::Started => before,
            })
    }

    /// Whether setup began to send a listing to this marketplace.
    #[must_use]
    pub fn has_sent_listing(&self, title: &str) -> bool {
        let mut rows = self.changes.iter();
        rows.any(|row| matches!(&row.change, Change::Listing(offer) if offer.title == title))
    }

    /// The change that last wrote this text to a file, and how far it has come.
    #[must_use]
    pub fn file<'a>(&'a self, path: &'a str, text: &str) -> Option<(&'a Change, State)> {
        let mut files = self.files(path);
        files
            .find(|(_, wrote, _)| *wrote == text)
            .map(|(row, ..)| (&row.change, row.state))
    }

    /// Whether what a file holds is setup's own, from this run or an earlier one.
    #[must_use]
    pub fn wrote(&self, path: &str, bytes: &[u8]) -> bool {
        self.files(path).any(|(_, text, before)| {
            text.as_bytes() == bytes || before.is_some_and(|old| old.as_bytes() == bytes)
        })
    }

    /// The runtime that setup put into this configuration.
    #[must_use]
    pub fn runtime(&self, path: &str, name: &str) -> Option<&Change> {
        let mut rows = self.changes.iter().rev().map(|row| &row.change);
        rows.find(|change| {
            matches!(change, Change::Runtime { path: at, entry } if at == path && entry.name == name)
        })
    }

    /// The making of this user, and how far it has come.
    #[must_use]
    pub fn user(&self, name: &str) -> Option<(&Change, State)> {
        let mut rows = self.changes.iter();
        let row =
            rows.find(|row| matches!(&row.change, Change::User { name: it, .. } if it == name));
        row.map(|row| (&row.change, row.state))
    }

    /// The start of this service.
    #[must_use]
    pub fn service(&self, name: &str) -> Option<&Change> {
        let mut rows = self.changes.iter().map(|row| &row.change);
        rows.find(|change| matches!(change, Change::Service { name: it, .. } if it == name))
    }

    /// Whether setup wrote a key to this file.
    #[must_use]
    pub fn has_key_at(&self, path: &str) -> bool {
        self.key_at(path).is_some()
    }

    /// How far the writing of a key to this file has come, if setup began it.
    #[must_use]
    pub fn key_at(&self, path: &str) -> Option<State> {
        let mut rows = self.changes.iter();
        let row =
            rows.find(|row| matches!(&row.change, Change::Key { path: at, .. } if at == path));
        row.map(|row| row.state)
    }

    /// Writes the record down. One with nothing in it goes, with its directory.
    ///
    /// # Errors
    ///
    /// The file is then the old one or the new one.
    pub fn save(&self, act: &dyn Act) -> Result<(), HostError> {
        if self.is_empty() {
            act.remove_file(FILE)?;
            // Something else may be in it, which is not ours to remove.
            return act.remove_directory(DIRECTORY).map(drop);
        }
        if act.find(DIRECTORY)? == Found::Nothing {
            act.make_directory(DIRECTORY, 0o700, 0, 0)?;
        }
        let record = Self {
            format: FORMAT,
            hostmux: VERSION.to_owned(),
            ..self.clone()
        };
        let text = serde_json::to_string_pretty(&record);
        let text = text.map_err(|error| HostError(error.to_string()))?;
        let file = FileAt {
            bytes: format!("{text}\n").into_bytes(),
            mode: 0o600,
            uid: 0,
            gid: 0,
        };
        act.write(FILE, &file)
    }
}

fn parse(bytes: &[u8]) -> Result<Record, String> {
    #[derive(Deserialize)]
    struct Versioned {
        format: u32,
    }
    let damaged = |error: serde_json::Error| {
        let (line, column) = (error.line(), error.column());
        format!("it is damaged (line {line}, column {column})")
    };
    // The version is read first, so that a newer file is called newer and not
    // damaged.
    let versioned: Versioned = serde_json::from_slice(bytes).map_err(damaged)?;
    if !(1..=FORMAT).contains(&versioned.format) {
        return Err(format!(
            "it has format {} and this build reads formats 1 to {FORMAT}. The hostmux that wrote it can \
             use it",
            versioned.format
        ));
    }
    let record: Record = serde_json::from_slice(bytes).map_err(damaged)?;
    match record.changes.iter().all(|row| row.change.is_hostmuxs()) {
        true => Ok(record),
        false => Err("it names something that setup never changes".to_owned()),
    }
}
