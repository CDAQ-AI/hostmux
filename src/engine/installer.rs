//! A run of a marketplace's own installer.
//!
//! hostmux keeps no copy of one. It is fetched from its publisher right before the plan, the plan
//! names its digest, and only a file with that digest is run. What it does then is its
//! publisher's to say, and hostmux cannot undo it.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::change::Miss;
use super::host::{Act, FileAt, Found, HostError};
use super::work::{self, WORK};
use crate::digest::sha256;
use crate::machine::long::{Ended, Long};
use crate::secret::Secret;
use crate::text::printable;

/// How many of the last lines of its output are shown if it fails.
const SHOWN: usize = 8;
/// The longest line of those.
const LONGEST: usize = 300;

/// The run, as the plan shows it. It names the key that it takes and never has it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Installer {
    /// The marketplace's short name.
    pub marketplace: String,
    /// The name that people know.
    pub title: String,
    /// Where it was fetched from.
    pub address: String,
    /// The SHA-256 of what came.
    pub sha256: String,
    /// How many bytes that were.
    pub size: usize,
    /// The program that runs it.
    pub interpreter: String,
    /// The name of the key that is its first argument.
    pub key: String,
    /// Its other arguments.
    pub options: Vec<String>,
    /// A file that is there once it has done its work. Its status does not always say so.
    pub proof: String,
    /// How many minutes it may take.
    pub minutes: u64,
}

/// Nobody is there to answer a question of a package that it installs.
const VARIABLES: &[(&str, &str)] = &[("DEBIAN_FRONTEND", "noninteractive")];

/// The name that it is run by.
const FILE: &str = "install";

impl Installer {
    /// What the host reads in the plan.
    pub(super) fn says(&self) -> String {
        format!(
            "runs as root, for {} minutes at the most: `DEBIAN_FRONTEND=noninteractive {} {FILE} \
             <your {}> {}`. This is {}'s \
             installer as it came from {}, with {} bytes and the SHA-256 {}. Any other file is not \
             run. {} does not sign it, so hostmux can tell where it came from and that it stays the \
             same, and not what it does",
            self.minutes,
            self.interpreter,
            self.key,
            self.options.join(" "),
            self.title,
            self.address,
            self.size,
            self.sha256,
            self.title
        )
    }

    /// Where it is, for a message.
    pub(super) fn place(&self) -> String {
        format!("the software of {}", self.title)
    }

    /// Runs it.
    ///
    /// # Errors
    ///
    /// [`Miss::NotBegun`] says that it never ran.
    pub(super) fn make(
        &self,
        act: &dyn Act,
        program: Result<Vec<u8>, String>,
        key: Option<&Secret>,
    ) -> Result<(), Miss> {
        let not_begun = |why: String| Miss::NotBegun(HostError(why));
        let program = program.map_err(not_begun)?;
        if sha256(&program) != self.sha256 {
            return Err(not_begun(format!(
                "{}'s installer is another one now than in the plan, so it was not run",
                self.title
            )));
        }
        let key = key.ok_or_else(|| not_begun("the key is not at hand".to_owned()))?;
        let mut args = vec![FILE.to_owned(), key.text().to_owned()];
        args.extend(self.options.iter().cloned());
        let long = Long {
            program: &self.interpreter,
            args: &args,
            variables: VARIABLES,
            limit: Duration::from_secs(self.minutes * 60),
        };
        let file = FileAt {
            bytes: program,
            mode: 0o600,
            uid: 0,
            gid: 0,
        };
        let begun = work::begin(act).and_then(|()| act.write(&format!("{WORK}/{FILE}"), &file));
        if let Err(error) = begun {
            work::end(act);
            return Err(Miss::NotBegun(error));
        }
        let ended = act.run_long(&long);
        // Its log and its output can have the key in them.
        work::end(act);
        let ended = ended?;
        let is_there = matches!(act.find(&self.proof)?, Found::File(_));
        match ended.is_good() && is_there {
            true => Ok(()),
            false => Err(Miss::Failed(HostError(self.how(&ended, key.text())))),
        }
    }

    /// How it failed, with the end of what it said.
    fn how(&self, ended: &Ended, key: &str) -> String {
        let title = &self.title;
        let how = match (ended.is_stopped, ended.status) {
            (true, _) => format!(
                "{title}'s installer was stopped, because it took longer than {} minutes or wrote \
                 without an end",
                self.minutes
            ),
            (_, Some(0)) => format!(
                "{title}'s installer ended as if all had gone well, and {} is not there, so it did \
                 not",
                self.proof
            ),
            (_, Some(status)) => format!("{title}'s installer ended with status {status}"),
            (_, None) => format!("{title}'s installer was ended by a signal"),
        };
        let left = match ended.has_left {
            true => ". Something that it started still runs",
            false => "",
        };
        let lines = ended.output.lines().filter(|line| !line.trim().is_empty());
        let mut lines: Vec<&str> = lines.collect();
        lines.drain(..lines.len().saturating_sub(SHOWN));
        let lines = lines.into_iter().map(|line| {
            let line = printable(&work::without_secrets(line, Some(key)));
            line.chars().take(LONGEST).collect::<String>()
        });
        let said = lines.collect::<Vec<_>>().join(" / ");
        match said.is_empty() {
            true => format!("{how}{left}. It said nothing"),
            false => format!("{how}{left}. The last that it said: {said}"),
        }
    }
}
