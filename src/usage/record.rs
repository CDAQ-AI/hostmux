//! Writes the record. It follows the coordinator's own state and is never asked for it.
//!
//! - **It compares, and guesses nothing.** Each time it is told who has what, it writes down what
//!   differs from what it wrote before. So a line that could not be written is written later,
//!   with the time that it is about.
//! - **Every line is on the disk before the coordinator goes on.** A release or a block waits for
//!   that one write as it waits for the write of the holds, and for nothing else: a write that
//!   fails is tried again at the next look, and nobody is refused anything for it.
//! - **What it did not see is not recorded.** `running.json` says each minute that the coordinator
//!   is at work. After a stop, the time from the last word of that to the next start is left open.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::lines::{self, Line, Span};
use super::{DAY, Day, Files, KEPT_DAYS, Month, make, set_aside};
use crate::clock::Timestamp;
use crate::file::{flush, replace};
use crate::names::GpuId;

/// The file that says when the coordinator was last at work.
pub(super) const RUNNING: &str = "running.json";
/// How often it is written.
const MINUTE: Duration = Duration::from_secs(60);
/// The two clocks may differ by so many seconds between two looks. Beyond it the machine slept,
/// or its clock was set, and the time between is not recorded.
const MOST_DRIFT: u64 = 60;
/// A file with a time that lies further ahead than this was written while the clock was wrong.
const MOST_AHEAD: u64 = 3600;
/// The clock has gone evenly for this long before anything is deleted by what it says.
const STEADY: Duration = Duration::from_secs(3600);
/// The most lines that wait for a disk that takes none.
const MOST_WAITING: usize = 10_000;

/// Who has the GPUs at one moment.
#[derive(Clone, Debug, Default)]
pub struct Who {
    /// The machine's GPUs. `None` while they cannot be read: those of before count then.
    pub gpus: Option<BTreeSet<GpuId>>,
    /// Everybody who has some.
    pub open: BTreeMap<String, Span>,
}

/// How far the file of this month can be read while it is being written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Extent {
    /// The month.
    pub month: Month,
    /// The bytes that are whole.
    pub length: u64,
    /// Until when it says who had what.
    pub until: Timestamp,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Running {
    format: u32,
    at: Timestamp,
}

/// Keeps the record.
pub struct Keeper {
    directory: PathBuf,
    /// [`flush`], except in the test that watches when it is called.
    pub(super) flush: fn(&File) -> io::Result<()>,
    /// The record was taken up, so what follows is what is on it or waits to be written.
    is_taken_up: bool,
    /// The last look, by both clocks.
    last: Option<(Timestamp, Duration)>,
    /// Since when they have agreed.
    steady_since: Duration,
    /// The time of the last look in the record, which never goes back.
    at: Timestamp,
    open: BTreeMap<String, Span>,
    gpus: BTreeMap<GpuId, Option<Timestamp>>,
    /// The lines that are not on the disk yet, each with its month.
    waiting: Vec<(Month, String)>,
    /// How much of each file that is written to is good.
    lengths: BTreeMap<Month, u64>,
    /// Until when everything is on the disk.
    sure: Option<Timestamp>,
    /// When `running.json` was last written.
    said: Option<Duration>,
    /// The day on which what is too old was last deleted.
    trimmed: Option<Day>,
    error: Option<String>,
}

/// What a file says at its end.
struct Tail {
    month: Month,
    length: u64,
    at: Timestamp,
    is_stopped: bool,
    gpus: BTreeSet<GpuId>,
}

impl Keeper {
    /// A record in this directory. Nothing is read or written yet.
    #[must_use]
    pub fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            flush,
            is_taken_up: false,
            last: None,
            steady_since: Duration::ZERO,
            at: Timestamp::from_unix(0),
            open: BTreeMap::new(),
            gpus: BTreeMap::new(),
            waiting: Vec::new(),
            lengths: BTreeMap::new(),
            sure: None,
            said: None,
            trimmed: None,
            error: None,
        }
    }

    /// Where the files are.
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// Why it cannot be written now, if so.
    #[must_use]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Since when each idle GPU is known to be idle, without a break.
    pub fn idle(&self) -> impl Iterator<Item = (&GpuId, Timestamp)> {
        let gpus = self.gpus.iter().filter(|_| self.is_taken_up);
        gpus.filter_map(|(gpu, since)| Some((gpu, (*since)?)))
    }

    /// How far it can be read.
    #[must_use]
    pub fn extent(&self) -> Option<Extent> {
        let until = self.sure?;
        // The first second of a month still ends the file before it.
        let (month, length) = self.lengths.iter().next_back()?;
        Some(Extent {
            month: *month,
            length: *length,
            until,
        })
    }

    /// Writes down what has changed. `elapsed` is the clock that never jumps.
    pub fn follow(&mut self, now: Timestamp, elapsed: Duration, who: Who) {
        let is_even = self.last.is_some_and(|(at, then)| {
            let due = at.plus(elapsed.saturating_sub(then));
            due.unix().abs_diff(now.unix()) <= MOST_DRIFT
        });
        if !is_even {
            self.steady_since = elapsed;
        }
        let done = match self.is_taken_up && is_even {
            true => {
                self.compare(now, who);
                self.write()
            }
            false => self.take_up(now, who),
        };
        self.last = Some((now, elapsed));
        let done = done.and_then(|()| {
            if self.is_taken_up && self.said.is_none_or(|said| elapsed >= said + MINUTE) {
                self.say_running()?;
                self.said = Some(elapsed);
            }
            Ok(())
        });
        self.error = done.err().map(|error| error.to_string());
        let today = Day::of(now);
        if elapsed >= self.steady_since + STEADY && self.trimmed != Some(today) {
            self.trimmed = Some(today);
            // What cannot be deleted today is tried again tomorrow.
            let _ = self.trim(now);
        }
    }

    /// Goes on with what is there, or begins anew: at a start, after the clock jumped, and after
    /// the record was cleared or a file was set aside.
    fn take_up(&mut self, now: Timestamp, who: Who) -> io::Result<()> {
        // What this run knows of its own end is better than what it said last.
        let known = self.sure.filter(|_| self.is_taken_up);
        self.is_taken_up = false;
        self.sure = None;
        self.waiting.clear();
        self.lengths.clear();
        make(&self.directory)?;
        let month = Month::of(now);
        let mut tail = None;
        let mut is_followed = false;
        for there in Files::of(&self.directory)?.months.into_iter().rev() {
            let path = self.directory.join(there.file());
            if there <= month {
                let found = tail_of(there, &fs::read(&path)?);
                let is_ahead = |it: &Tail| it.at.unix() > now.unix() + MOST_AHEAD;
                if let Some(found) = found.filter(|it| !is_ahead(it)) {
                    tail = Some(found);
                    break;
                }
                // The one before it was written to its end.
                is_followed = true;
            }
            set_aside(&path, now)?;
        }
        let known_gpus = tail.as_ref().map(|tail| tail.gpus.clone());
        let Some(gpus) = who.gpus.or(known_gpus) else {
            // Without them, nobody could say later what was idle.
            return Ok(());
        };
        if let Some(tail) = tail {
            self.lengths.insert(tail.month, tail.length);
            if !tail.is_stopped && !(is_followed && tail.month < month) {
                let until = known.or_else(|| self.last_running()).unwrap_or(tail.at);
                let end = now.unix().min(tail.month.end());
                let until = until.unix().min(end).max(tail.at.unix());
                let at = Timestamp::from_unix(until);
                self.waiting.push((tail.month, Line::Stopped { at }.text()));
            }
            self.at = now.max(tail.at);
        } else {
            self.at = now;
        }
        self.open = who.open;
        self.gpus = gpus.into_iter().map(|gpu| (gpu, None)).collect();
        self.see_idle();
        self.say_all();
        self.is_taken_up = true;
        self.write()
    }

    /// Has what is new wait to be written.
    fn compare(&mut self, now: Timestamp, who: Who) {
        let at = now.max(self.at);
        let month = Month::of(at);
        if month != Month::of(self.at) {
            // A month opens with what was so as it began.
            self.at = Timestamp::from_unix(month.start());
            self.say_all();
        }
        let before = self.at;
        self.at = at;
        let mut new = Vec::new();
        for (id, span) in &who.open {
            if !self.open.contains_key(id) {
                let at = span.since.clamp(before, at);
                let hold = span.clone();
                new.push((at, Line::Began { at, hold }));
            }
        }
        for id in self.open.keys().filter(|id| !who.open.contains_key(*id)) {
            let id = id.clone();
            new.push((at, Line::Ended { at, id }));
        }
        new.sort_by_key(|(at, _)| *at);
        let new = new.into_iter().map(|(_, line)| (month, line.text()));
        self.waiting.extend(new);
        self.open = who.open;
        let has_changed = who
            .gpus
            .as_ref()
            .is_some_and(|gpus| !gpus.iter().eq(self.gpus.keys()));
        if let Some(gpus) = who.gpus.filter(|_| has_changed) {
            let idle = |gpu: &GpuId| self.gpus.get(gpu).copied().flatten();
            self.gpus = gpus
                .into_iter()
                .map(|gpu| (gpu.clone(), idle(&gpu)))
                .collect();
        }
        self.see_idle();
        if has_changed {
            self.say_all();
        }
        if self.waiting.len() > MOST_WAITING {
            // What is on the disk ends where it does, and the record goes on once it can.
            self.waiting.clear();
            let (written, sure) = (self.lengths.keys().next_back(), self.sure);
            if let (Some(written), Some(at)) = (written, sure) {
                self.waiting.push((*written, Line::Stopped { at }.text()));
            }
            self.say_all();
        }
    }

    /// Notes which GPUs are idle now, and which are no more.
    fn see_idle(&mut self) {
        let taken: BTreeSet<&GpuId> = self.open.values().flat_map(|span| &span.gpus).collect();
        for (gpu, since) in &mut self.gpus {
            *since = match taken.contains(gpu) {
                true => None,
                false => Some(since.unwrap_or(self.at)),
            };
        }
    }

    /// Has a line wait that says everything.
    fn say_all(&mut self) {
        let line = Line::State {
            at: self.at,
            gpus: self.gpus.clone(),
            open: self.open.values().cloned().collect(),
        };
        self.waiting.push((Month::of(self.at), line.text()));
    }

    /// Writes what waits. When it returns without an error, all of it is on the disk.
    fn write(&mut self) -> io::Result<()> {
        while let Some((month, _)) = self.waiting.first() {
            let month = *month;
            let lines = self.waiting.iter().take_while(|(of, _)| *of == month);
            let count = lines.clone().count();
            let text: String = lines.map(|(_, line)| line.as_str()).collect();
            let length = match self.lengths.get(&month) {
                Some(length) => self.append(month, *length, &text),
                None => self.begin(month, &text),
            };
            let length = match length {
                Ok(length) => length,
                Err(error) => {
                    if error.kind() == io::ErrorKind::NotFound {
                        // Somebody took the file away. The record begins anew at the next look.
                        self.is_taken_up = false;
                    }
                    return Err(error);
                }
            };
            self.lengths.insert(month, length);
            self.waiting.drain(..count);
        }
        self.sure = Some(self.at);
        Ok(())
    }

    /// Makes a month's file, whole with its first lines.
    fn begin(&self, month: Month, text: &str) -> io::Result<u64> {
        let format = lines::FORMAT;
        let text = Line::Record { format, month }.text() + text;
        let path = self.directory.join(month.file());
        // The end of the last line is put there with the rest.
        replace(&path, text.trim_end().as_bytes(), self.flush)?;
        Ok(text.len() as u64)
    }

    /// Adds lines after what is good. What an earlier write left there in part goes.
    fn append(&self, month: Month, length: u64, text: &str) -> io::Result<u64> {
        let path = self.directory.join(month.file());
        let mut file = OpenOptions::new().write(true).open(path)?;
        if file.metadata()?.len() < length {
            let why = "the rental record is shorter than it was written";
            return Err(io::Error::new(io::ErrorKind::NotFound, why));
        }
        file.set_len(length)?;
        file.seek(SeekFrom::Start(length))?;
        file.write_all(text.as_bytes())?;
        (self.flush)(&file)?;
        Ok(length + text.len() as u64)
    }

    fn say_running(&self) -> io::Result<()> {
        let running = Running {
            format: lines::FORMAT,
            at: self.at,
        };
        let text = serde_json::to_vec(&running)?;
        replace(&self.directory.join(RUNNING), &text, self.flush)
    }

    /// When the coordinator was last known to be at work. A file that says nothing of use is
    /// written again within the minute.
    fn last_running(&self) -> Option<Timestamp> {
        let bytes = fs::read(self.directory.join(RUNNING)).ok()?;
        let running: Running = serde_json::from_slice(&bytes).ok()?;
        (running.format == lines::FORMAT).then_some(running.at)
    }

    /// Deletes the months that are older than what is kept, and what was set aside then.
    fn trim(&self, now: Timestamp) -> io::Result<()> {
        let oldest = now.unix().saturating_sub(KEPT_DAYS * DAY);
        let files = Files::of(&self.directory)?;
        let months = files.months.into_iter().map(|month| (month, month.file()));
        let months = months.chain(files.aside);
        let old = months.filter(|(month, _)| month.end() <= oldest);
        let others = files.others.into_iter().filter(|(at, _)| *at <= oldest);
        let names = old.map(|it| it.1).chain(others.map(|it| it.1));
        for name in names {
            fs::remove_file(self.directory.join(name))?;
        }
        Ok(())
    }

    /// Removes the record and everything else that is kept beside it. It begins anew at the next
    /// look.
    ///
    /// # Errors
    ///
    /// Some of it may be gone.
    pub fn clear(&mut self) -> io::Result<()> {
        self.begin_anew();
        super::clear(&self.directory)
    }

    /// Sets a month aside that turned out not to be readable.
    ///
    /// # Errors
    ///
    /// It is still where it was.
    pub fn give_up(&mut self, month: Month, now: Timestamp) -> io::Result<()> {
        if self.lengths.contains_key(&month) {
            self.begin_anew();
        }
        set_aside(&self.directory.join(month.file()), now)
    }

    fn begin_anew(&mut self) {
        self.is_taken_up = false;
        self.sure = None;
        self.lengths.clear();
        self.waiting.clear();
        self.said = None;
    }
}

/// What a month's file says at its end. `None` if it is of no use.
fn tail_of(month: Month, bytes: &[u8]) -> Option<Tail> {
    let mut last = None;
    let mut known = None;
    let length = lines::read(bytes, month, |line| {
        last = line
            .at()
            .map(|at| (at, matches!(line, Line::Stopped { .. })));
        if let Line::State { gpus, .. } = line {
            known = Some(gpus.into_keys().collect());
        }
    });
    let ((at, is_stopped), gpus) = (last?, known?);
    Some(Tail {
        month,
        length: length.ok()? as u64,
        at,
        is_stopped,
        gpus,
    })
}
