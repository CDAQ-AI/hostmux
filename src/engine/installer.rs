//! A run of a marketplace's own installer.
//!
//! hostmux keeps no copy of one. It is fetched from its publisher right before the plan, the plan
//! names its digest, and only a file with that digest is run. What it does then is its
//! publisher's to say, and hostmux cannot undo it.

#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::change::Miss;
use super::host::{Act, FileAt, Found, HostError, Look};
use super::work::{self, WORK};
use crate::clock::Clock;
use crate::digest::sha256;
use crate::machine::long::{Ended, Long};
use crate::secret::Secret;
use crate::text::printable;

/// How many of the last lines of its output are shown if it fails.
const SHOWN: usize = 14;
/// The same for its log, in which the reason is near the end.
const SHOWN_OF_LOG: usize = 8;
/// What an installer says before the name of a file on the line after it, as Vast's does.
const BEGINS: &str = "Relevant logs have been put into";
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
    /// What comes before the key.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub before_key: Vec<String>,
    /// The name of the key that it takes.
    pub key: String,
    /// What comes after the key.
    pub options: Vec<String>,
    /// What says that it did its work. Its status does not always.
    pub proof: Proof,
    /// The log that it writes where it runs, and shows nothing of.
    pub log: Option<String>,
    /// How many minutes it may take.
    pub minutes: u64,
}

/// What is there once an installer has done all of its work.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proof {
    /// A file.
    pub file: String,
    /// A program.
    pub program: Option<String>,
    /// Services that run.
    pub services: Vec<String>,
    /// What it says on a line of its own at its end, and never before.
    pub last_word: Option<String>,
}

/// Nobody is there to answer a question of a package that it installs.
const VARIABLES: &[(&str, &str)] = &[("DEBIAN_FRONTEND", "noninteractive")];

/// How long the service of a marketplace may take to run, and how often is looked.
const STARTS_WITHIN: Duration = Duration::from_secs(60);
const LOOKS_EACH: Duration = Duration::from_secs(2);

/// The name that it is run by.
const FILE: &str = "install";

impl Installer {
    /// What the host reads in the plan.
    pub(super) fn says(&self) -> String {
        let mut words = vec![self.interpreter.clone(), FILE.to_owned()];
        words.extend(self.before_key.iter().cloned());
        words.push(format!("<your {}>", self.key));
        words.extend(self.options.iter().cloned());
        format!(
            "runs as root, for {} minutes at the most: `DEBIAN_FRONTEND=noninteractive {}`. This is \
             {}'s \
             installer as it came from {}, with {} bytes and the SHA-256 {}. Any other file is not \
             run. {} does not sign it, so hostmux can tell where it came from and that it stays the \
             same, and not what it does. hostmux says that it worked only if {}",
            self.minutes,
            words.join(" "),
            self.title,
            self.address,
            self.size,
            self.sha256,
            self.title,
            self.proof.says()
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
        clock: &dyn Clock,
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
        let mut args = vec![FILE.to_owned()];
        args.extend(self.before_key.iter().cloned());
        args.push(key.text().to_owned());
        args.extend(self.options.iter().cloned());
        let long = Long {
            program: &self.interpreter,
            args: &args,
            variables: VARIABLES,
            limit: Duration::from_secs(self.minutes * 60),
            is_apart: false,
            log: self.log.as_deref(),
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
        let lacks = match ended.is_good() {
            true => self.proof.lacks(act.as_look(), clock, &ended)?,
            false => Vec::new(),
        };
        match ended.is_good() && lacks.is_empty() {
            true => Ok(()),
            false => Err(Miss::Failed(HostError(self.how(
                &ended,
                &lacks,
                key.text(),
            )))),
        }
    }

    /// How it failed, with the end of what it said.
    fn how(&self, ended: &Ended, lacks: &[String], key: &str) -> String {
        let title = &self.title;
        let how = match (ended.is_stopped, ended.status) {
            (true, _) => format!(
                "{title}'s installer was stopped, because it took longer than {} minutes or wrote \
                 without an end",
                self.minutes
            ),
            (_, Some(0)) => format!(
                "{title}'s installer ended as if all had gone well, and hostmux cannot tell that it \
                 did: {}. So it does not count as done",
                lacks.join(", and ")
            ),
            (_, Some(status)) => format!("{title}'s installer ended with status {status}"),
            (_, None) => format!("{title}'s installer was ended by a signal"),
        };
        let left = match ended.has_left {
            true => ". Something that it started still runs",
            false => "",
        };
        let shown = |text: &str, most: usize| {
            let last = last_lines(text, most);
            let last = last.iter().map(|line| {
                let line = printable(&work::without_secrets(line, Some(key)));
                line.chars().take(LONGEST).collect::<String>()
            });
            last.collect::<Vec<_>>().join(" / ")
        };
        // Whoever shows this ends the sentence.
        let mut text = format!("{how}{left}. ");
        match shown(&ended.output, SHOWN) {
            said if said.is_empty() => text.push_str("It said nothing"),
            said => text.push_str(&format!("The last that it said: {said}")),
        }
        match shown(&ended.log, SHOWN_OF_LOG) {
            log if log.is_empty() => {}
            log => text.push_str(&format!(" / The end of its log: {log}")),
        }
        text.truncate(text.trim_end_matches('.').len());
        text
    }
}

impl Proof {
    fn says(&self) -> String {
        let mut parts = vec![format!("{} is there", self.file)];
        parts.extend(self.program.iter().map(|it| format!("`{it}` is there")));
        parts.extend(
            self.services
                .iter()
                .map(|it| format!("the service `{it}` runs")),
        );
        parts.extend(
            self.last_word
                .iter()
                .map(|it| format!("it said `{it}` at its end")),
        );
        let last = parts.pop().unwrap_or_default();
        match parts.is_empty() {
            true => last,
            false => format!("{} and {last}", parts.join(", ")),
        }
    }

    /// What of it is not there. A service is waited for.
    fn lacks(
        &self,
        look: &dyn Look,
        clock: &dyn Clock,
        ended: &Ended,
    ) -> Result<Vec<String>, HostError> {
        let mut lacks = Vec::new();
        if !matches!(look.find(&self.file)?, Found::File(_)) {
            lacks.push(format!("{} is not there", self.file));
        }
        if let Some(word) = &self.last_word {
            // Nothing is decided from a part of it.
            if ended.is_cut {
                lacks.push("it said more than hostmux reads".to_owned());
            } else if !has_said(&ended.output, word) {
                lacks.push(format!("it did not say `{word}`, as it does at its end"));
            }
        }
        if let Some(program) = &self.program {
            if !look.has_command(program) {
                lacks.push(format!("there is no `{program}`"));
            }
        }
        let until = clock.elapsed() + STARTS_WITHIN;
        for service in &self.services {
            // Nothing is waited for if it failed anyway.
            while !look.service(service)?.is_active {
                if !lacks.is_empty() || clock.elapsed() >= until {
                    lacks.push(format!("the service `{service}` does not run"));
                    break;
                }
                clock.sleep(LOOKS_EACH);
            }
        }
        Ok(lacks)
    }
}

/// The last lines of what a program said, without colours, empty ones and where Python was as it
/// failed. A line that names a file of the directory that is gone by then is left out, with the
/// beginning of its sentence. No more than what is shown is kept, however much there is.
fn last_lines(text: &str, most: usize) -> VecDeque<String> {
    let mut lines = VecDeque::new();
    let mut is_in_trace = false;
    for line in text.split(['\n', '\r']) {
        let is_trace = line.contains("Traceback (most recent call last)");
        is_in_trace = is_trace || (is_in_trace && line.starts_with(' '));
        if is_in_trace {
            continue;
        }
        let line = without_colours(line);
        let line = line.trim_end();
        if line.contains(WORK) {
            if let Some(last) = lines.back_mut() {
                let begun: Option<&str> = String::as_str(last).strip_suffix(BEGINS);
                if let Some(before) = begun.map(|it| it.trim_end().to_owned()) {
                    *last = before;
                }
            }
        } else if !line.is_empty() {
            lines.push_back(line.to_owned());
        }
        lines.retain(|line| !line.is_empty());
        if lines.len() > most {
            lines.pop_front();
        }
    }
    lines
}

/// Whether it said this on a line of its own.
fn has_said(text: &str, word: &str) -> bool {
    let mut lines = text.split(['\n', '\r']);
    lines.any(|line| line.contains(word) && without_colours(line).trim() == word)
}

/// What a terminal would show of it.
fn without_colours(text: &str) -> String {
    let mut parts = text.split("\u{1b}[");
    let mut plain = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let end = part.find(|c: char| ('@'..='~').contains(&c));
        plain.push_str(end.map_or("", |end| &part[end + 1..]));
    }
    plain
}
