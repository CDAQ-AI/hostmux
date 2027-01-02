//! What hostmux writes down about a pause of its own.
//!
//! Lium gives each pause an ID, and says to whoever asks for one whether this very request made
//! it. That answer is the only proof that a pause is hostmux's. So the note is on the disk before
//! hostmux asks, takes the ID as soon as it is there, and gives it up only once Lium says of that
//! very ID that it is over. An answer that does not show the pause takes no ID away: it can be
//! behind. For the same reason the IDs of the pauses that ended last stay in the note: whatever shows
//! one of them again is an older answer. A pause whose ID is not in the note is somebody else's and is
//! never lifted.
//!
//! What hostmux knows of its own pause is here and nowhere else, so that a restart forgets nothing.

use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::clock::Timestamp;
use crate::file::{flush, replace};
use crate::names::NodeId;

const FORMAT: u32 = 1;

/// So many pauses that are over are known. A hold with its release takes 12 seconds or more, so these
/// go back further than an answer of Lium's can be behind.
const KEPT: usize = 32;

/// How far hostmux has come with a pause.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// None of hostmux's is there.
    Lifted,
    /// It is or was about to ask for one, and does not know what came of that. An ID in the note is
    /// that of an earlier pause, which may still be there.
    Asking,
    /// Lium made the pause, and hostmux has yet to see it for long enough.
    Pausing,
    /// Lium showed the pause, for long enough.
    Paused,
    /// It is or was about to lift it, and Lium has yet to say that it is over. Until then that can
    /// still come, so the pause is as good as none.
    Resuming,
}

/// The note.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Note {
    pub(super) format: u32,
    /// Lium's ID for the node.
    pub node: NodeId,
    /// How far it is.
    pub state: State,
    /// The ID of a pause, once Lium said that hostmux made it.
    pub pause: Option<String>,
    /// The IDs of those before it, of which Lium said that they are over, the last one at the end.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lifted: Vec<String>,
    /// A request of which nothing was learned may still pause the node. That is given up once an
    /// answer from after this moment shows the node without a pause.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub late: Option<Timestamp>,
}

impl Note {
    /// For a node of which there is nothing to say.
    pub(super) const fn new(node: NodeId) -> Self {
        Self {
            format: FORMAT,
            node,
            state: State::Lifted,
            pause: None,
            lifted: Vec::new(),
            late: None,
        }
    }

    /// The same once its pause is over.
    pub(super) fn over(mut self) -> Self {
        if let Some(pause) = self.pause.take() {
            self.lifted.retain(|it| *it != pause);
            self.lifted.push(pause);
            let more = self.lifted.len().saturating_sub(KEPT);
            self.lifted.drain(..more);
        }
        self.state = State::Lifted;
        self
    }

    fn is_empty(&self) -> bool {
        matches!(self.state, State::Lifted) && self.lifted.is_empty() && self.late.is_none()
    }

    /// The note in these bytes, if they are one.
    #[must_use]
    pub fn read(bytes: &[u8]) -> Option<Self> {
        let note: Option<Self> = serde_json::from_slice(bytes).ok();
        note.filter(|note| note.format == FORMAT)
    }
}

/// What the file says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Found {
    /// A note, which says nothing if there is no file.
    Note(Note),
    /// Something that is no note about this node.
    Damaged,
}

/// Where the note is kept.
pub(super) struct Shelf {
    pub(super) file: Option<PathBuf>,
}

impl Shelf {
    /// What is there now.
    pub(super) fn read(&self, node: &NodeId) -> Result<Found, String> {
        let Some(file) = &self.file else {
            return Ok(Found::Note(Note::new(node.clone())));
        };
        let bytes = match fs::read(file) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Ok(Found::Note(Note::new(node.clone())));
            }
            Err(error) => return Err(format!("{} cannot be read: {error}", file.display())),
        };
        Ok(match Note::read(&bytes) {
            Some(note) if note.node == *node => Found::Note(note),
            // There is none of hostmux's on that other node, so it does not matter here.
            Some(note) if note.state == State::Lifted => Found::Note(Note::new(node.clone())),
            _ => Found::Damaged,
        })
    }

    /// Writes it. When this returns, it survives a loss of power. One that says nothing is no file.
    pub(super) fn write(&self, note: &Note) -> Result<(), String> {
        if note.is_empty() {
            return self.clear();
        }
        let file = self.file.as_ref().ok_or("there is no place for the note")?;
        let bytes = serde_json::to_vec(note).map_err(|error| error.to_string())?;
        replace(file, &bytes, flush)
            .map_err(|error| format!("{} cannot be written: {error}", file.display()))
    }

    fn clear(&self) -> Result<(), String> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        match fs::remove_file(file) {
            Err(error) if error.kind() != ErrorKind::NotFound => {
                Err(format!("{} cannot be removed: {error}", file.display()))
            }
            _ => Ok(()),
        }
    }
}
