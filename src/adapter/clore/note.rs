//! What hostmux writes down before it hides a server.
//!
//! Clore.ai puts no name on who hid a server. Without the note hostmux could not tell its own
//! doing from the host's, and would not know what to send when it shows the server again. So the
//! note is on the disk before the request is made, and goes only after the server shows again.

use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::terms::Terms;
use crate::file::{flush, replace};

const FORMAT: u32 = 1;

/// How far hostmux has come with hiding the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// It is or was about to ask for it. Whether the server is hidden is not proved.
    Hiding,
    /// Clore.ai showed it as hidden, long enough after hostmux asked.
    Hidden,
    /// It was, and then Clore.ai showed it on offer, which hostmux did not ask for. Whoever came
    /// meanwhile may show late, so it is proved once more.
    Reopened,
    /// It is or was about to show it again.
    Showing,
}

/// The note.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Note {
    format: u32,
    /// Clore.ai's number for the server.
    pub server: u64,
    /// How far it is.
    pub state: State,
    /// The listing as it was before.
    pub terms: Terms,
    /// Clore.ai showed another listing after the server was hidden.
    pub is_altered: bool,
}

impl Note {
    /// For a server that is about to be hidden.
    pub(super) const fn new(server: u64, terms: Terms) -> Self {
        Self {
            format: FORMAT,
            server,
            state: State::Hiding,
            terms,
            is_altered: false,
        }
    }
}

/// What the file says.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Found {
    Nothing,
    Note(Note),
    /// Something that is no note about this server.
    Damaged,
}

/// Where the note is kept.
pub(super) struct Shelf {
    pub(super) file: Option<PathBuf>,
}

impl Shelf {
    /// What is there now.
    pub(super) fn read(&self, server: u64) -> Result<Found, String> {
        let Some(file) = &self.file else {
            return Ok(Found::Nothing);
        };
        let bytes = match fs::read(file) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Found::Nothing),
            Err(error) => return Err(format!("{} cannot be read: {error}", file.display())),
        };
        let note: Option<Note> = serde_json::from_slice(&bytes).ok();
        let note = note.filter(|note| note.format == FORMAT && note.server == server);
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
