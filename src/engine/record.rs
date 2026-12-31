//! What setup changed, on disk, with what it takes to undo it.

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::change::{Change, UNIT};
use super::host::{Act, FileAt, Found, HostError, Look};
use crate::VERSION;
use crate::clock::Timestamp;
use crate::service::{self, Named, SETTINGS};

/// The directory of the record. It is root's alone, and not the coordinator's:
/// root undoes what the record says.
pub const DIRECTORY: &str = "/var/lib/hostmux-setup";
/// The record.
pub const FILE: &str = "/var/lib/hostmux-setup/changes.json";

/// The version of the file's format. Version 1 had no listing among the changes, and
/// not what an uninstall found. Version 2 had no first file of holds. Version 3 did not keep
/// what a `remove` took out of the settings. Version 4 had no software that setup installed. All
/// of them are read as well.
const FORMAT: u32 = 5;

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

    /// Whether it is software that setup installed, which stays when hostmux goes.
    #[must_use]
    pub const fn is_install(&self) -> bool {
        matches!(self.change, Change::Packages(_) | Change::Installer(_))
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

/// A marketplace that a `remove` took out of the coordinator's settings, or the host did and
/// another command wrote them after that.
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
    /// The blocks that this entry led to are dealt with: every one was seen to have gone, or
    /// the key went and the host was told what to look for. In the first case the key can still
    /// be there: hostmux deletes none that was changed.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_clear: bool,
    /// When it was taken out.
    pub at: Timestamp,
}

#[expect(clippy::trivially_copy_pass_by_ref, reason = "serde asks for it")]
const fn is_false(it: &bool) -> bool {
    !*it
}

/// Where blocks may be left on a marketplace that the settings do not name.
#[derive(Clone, Debug, PartialEq)]
pub enum Left {
    /// Nowhere that hostmux knows of: the settings never named it, or its blocks are dealt with.
    Nowhere,
    /// Where this entry of the coordinator's settings says.
    At(Value),
    /// Nothing says any more what the coordinator was told of it.
    Unknown,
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
    /// The watched marketplaces that are out of the settings and that may still matter: their
    /// key is there, or they may go on renting the machine out.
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

/// What the coordinator's settings have watched only because somebody edited them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stranger {
    /// A marketplace that setup did not write there.
    Marketplace(String),
    /// Another number of this machine on this marketplace.
    Machine(String),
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

    /// Whether the file has an older form than the one that this build writes.
    #[must_use]
    pub fn is_in_an_older_form(&self) -> bool {
        self.format != FORMAT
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

    /// Keeps the entry of each watched marketplace that `last`, the settings of the row that
    /// goes, names and `text`, which takes their place, does not. The host can have taken it out
    /// by hand, and with that row goes the last word on which machine there its blocks are on.
    /// Without its key nothing can be asked there, so that one is not kept.
    pub(super) fn keep_unnamed(&mut self, last: &str, text: &str, at: Timestamp) {
        let named = watched(text);
        for it in watched(last) {
            let is_named = named.iter().any(|now| now.name == it.name);
            if is_named || !self.has_key_of(&it.name) {
                continue;
            }
            let mut notes = self.removed.iter();
            // A `remove` has just written down more than is known here.
            if notes
                .any(|note| note.marketplace == it.name && note.entry.is_some() && !note.is_clear)
            {
                continue;
            }
            self.keep_entry(it, at);
        }
    }

    /// Notes where a marketplace's blocks can be, with what an earlier note says of who was
    /// there.
    fn keep_entry(&mut self, it: Named, at: Timestamp) {
        let mut notes = self.removed.iter();
        let has_someone = notes.any(|note| note.marketplace == it.name && note.has_someone);
        self.note_removed(Removed {
            marketplace: it.name,
            entry: Some(it.entry),
            is_listed: None,
            has_someone,
            is_clear: false,
            at,
        });
    }

    /// Keeps the entry of the marketplace whose key is about to be written, if the settings on the
    /// machine, `now`, have it watched and nothing on record says so: the host put them there. The
    /// coordinator can block GPUs as soon as it has the key.
    pub(super) fn keep_put_back(&mut self, marketplace: &str, now: &str, at: Timestamp) {
        let mut now = watched(now).into_iter();
        if let Some(it) = now.find(|it| it.name == marketplace) {
            if self.left_on(marketplace) == Left::Nowhere {
                self.keep_entry(it, at);
            }
        }
    }

    /// Forgets the notes of marketplaces that the settings name again. Says whether there
    /// were any.
    pub fn forget_removed(&mut self, is_named: impl Fn(&str) -> bool) -> bool {
        let before = self.removed.len();
        self.removed.retain(|it| !is_named(&it.marketplace));
        self.removed.len() < before
    }

    /// Takes out a change that is undone. Once no key of a marketplace's is left, nothing more
    /// can be asked there, and whoever took the key away has told the host what to look for.
    /// What stays noted is that it may go on renting the machine out. A key that comes later
    /// says nothing of those blocks.
    pub(super) fn drop_change(&mut self, at: usize) {
        let Change::Key { marketplace, .. } = self.changes.remove(at).change else {
            return;
        };
        if self.has_key_of(&marketplace) {
            return;
        }
        let notes = self.removed.iter_mut();
        for it in notes.filter(|it| it.marketplace == marketplace) {
            it.entry = None;
            it.is_clear = true;
        }
        self.removed
            .retain(|it| it.marketplace != marketplace || it.may_go_on());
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

    /// Whether the coordinator's service is there because setup installed it.
    #[must_use]
    pub fn has_unit(&self) -> bool {
        self.last_text(UNIT).is_some()
    }

    /// Whether setup wrote a key to this file.
    #[must_use]
    pub fn has_key_at(&self, path: &str) -> bool {
        self.key_at(path).is_some()
    }

    /// Whether a key of this marketplace's is on record. Its file can have gone since.
    fn has_key_of(&self, marketplace: &str) -> bool {
        let mut rows = self.changes.iter();
        rows.any(
            |row| matches!(&row.change, Change::Key { marketplace: of, .. } if of == marketplace),
        )
    }

    /// Where blocks may be left on a marketplace that the settings do not name, as long as the
    /// key that ends them is on record, whatever became of its file: where the settings that
    /// setup wrote last say, which somebody edited since, or where it was when it went out of
    /// them.
    #[must_use]
    pub fn left_on(&self, marketplace: &str) -> Left {
        match self.has_key_of(marketplace) {
            true => self.left_by_a_key(marketplace),
            false => Left::Nowhere,
        }
    }

    /// The same, as if a key of the marketplace's was on record.
    fn left_by_a_key(&self, marketplace: &str) -> Left {
        let last = self.last_text(SETTINGS).map(|(last, _)| watched(last));
        let mut last = last.unwrap_or_default().into_iter();
        if let Some(it) = last.find(|it| it.name == marketplace) {
            return Left::At(it.entry);
        }
        let mut notes = self.removed.iter();
        match notes.find(|it| it.marketplace == marketplace && !it.is_clear) {
            Some(it) => it.entry.clone().map_or(Left::Unknown, Left::At),
            // An `add` that was stopped before the settings named it.
            None => Left::Nowhere,
        }
    }

    /// The marketplace that `now`, the coordinator's settings, name with another number for this
    /// machine than the one on which blocks may be left. If setup took them over, the only word on
    /// those would go.
    #[must_use]
    pub fn other_machine(&self, now: &str) -> Option<String> {
        other_than(now, |name| self.left_on(name))
    }

    /// The marketplace that [`Self::other_machine`] names once every one of them has its key on
    /// record. So whoever is about to write a key and then the settings knows before.
    #[must_use]
    pub fn other_machine_with_a_key(&self, now: &str) -> Option<String> {
        other_than(now, |name| self.left_by_a_key(name))
    }

    /// The first that `now`, the coordinator's settings, have watched and that setup did not write
    /// there: whoever writes settings anew forgets it. One that is in `wanted`, the settings that
    /// setup is to write, is not forgotten.
    #[must_use]
    pub fn not_from_setup(&self, now: &str, wanted: &str) -> Option<Stranger> {
        let last = self.last_text(SETTINGS).map(|(last, _)| last);
        let texts = last.into_iter().chain(self.settled_text(SETTINGS));
        let written: Vec<Named> = texts.flat_map(watched).collect();
        if let Some(name) = self.other_machine(now) {
            return Some(Stranger::Machine(name));
        }
        let wanted = watched(wanted);
        let is_in = |all: &[Named], it: &Named| {
            let mut all = all.iter();
            all.any(|one| {
                one.name == it.name && one.entry.get("machine") == it.entry.get("machine")
            })
        };
        watched(now).into_iter().find_map(|it| {
            if is_in(&written, &it) {
                return None;
            }
            match written.iter().any(|one| one.name == it.name) {
                true => Some(Stranger::Machine(it.name)),
                // One whose key is on record is not forgotten: `remove` ends what is left there.
                false if self.has_key_of(&it.name) => None,
                false => (!is_in(&wanted, &it)).then_some(Stranger::Marketplace(it.name)),
            }
        })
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

/// The marketplace that these settings name with another number for this machine than the one that
/// `left` gives.
fn other_than(settings: &str, left: impl Fn(&str) -> Left) -> Option<String> {
    let is_other = |now: &Named| match left(&now.name) {
        Left::At(entry) => entry.get("machine") != now.entry.get("machine"),
        Left::Nowhere | Left::Unknown => false,
    };
    let mut now = watched(settings).into_iter();
    now.find(is_other).map(|it| it.name)
}

/// The marketplaces that these settings have the coordinator watch.
fn watched(settings: &str) -> Vec<Named> {
    let mut entries = service::entries(settings.as_bytes()).unwrap_or_default();
    entries.retain(|it| it.is_watched);
    entries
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
