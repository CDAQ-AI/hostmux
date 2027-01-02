//! What hostmux writes down about a pause of its own.
//!
//! Lium gives each pause an ID, and says to whoever asks for one whether this very request made
//! it. That answer is the only proof that a pause is hostmux's. So the note is on the disk before
//! hostmux asks, takes the ID as soon as it is there, and goes only once Lium says of that very ID
//! that it has gone. An answer that does not show the pause takes no note away: it can be behind. A
//! pause whose ID is not in the note is somebody else's and is never lifted.

use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::file::{flush, replace};
use crate::names::NodeId;

const FORMAT: u32 = 1;

/// How far hostmux has come with a pause.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// It is or was about to ask for one, and does not know what came of that. An ID in the note is
    /// that of an earlier pause, which may still be there.
    Asking,
    /// Lium made the pause, and hostmux has yet to see it for long enough.
    Pausing,
    /// Lium showed the pause, for long enough.
    Paused,
    /// It is or was about to lift it.
    Resuming,
}

/// The note.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Note {
    format: u32,
    /// Lium's ID for the node.
    pub node: NodeId,
    /// How far it is.
    pub state: State,
    /// The ID of a pause, once Lium said that hostmux made it.
    pub pause: Option<String>,
}

impl Note {
    /// For a node that is about to be paused.
    pub(super) const fn new(node: NodeId) -> Self {
        Self {
            format: FORMAT,
            node,
            state: State::Asking,
            pause: None,
        }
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
    Nothing,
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
            return Ok(Found::Nothing);
        };
        let bytes = match fs::read(file) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Found::Nothing),
            Err(error) => return Err(format!("{} cannot be read: {error}", file.display())),
        };
        let note = Note::read(&bytes).filter(|note| note.node == *node);
        Ok(note.map_or(Found::Damaged, Found::Note))
    }

    /// Writes it. When this returns, it survives a loss of power.
    pub(super) fn write(&self, note: &Note) -> Result<(), String> {
        let file = self.file.as_ref().ok_or("there is no place for the note")?;
        let bytes = serde_json::to_vec(note).map_err(|error| error.to_string())?;
        replace(file, &bytes, flush)
            .map_err(|error| format!("{} cannot be written: {error}", file.display()))
    }

    /// Takes it away.
    pub(super) fn clear(&self) -> Result<(), String> {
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
