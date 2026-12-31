//! Writes the record. It follows the coordinator's own state and is never asked for it.
//!
//! - **It compares, and guesses nothing.** Each time it is told who has what, it writes down what
//!   differs from what it wrote before. So a line that could not be written is written later,
//!   with the time that it is about.
//! - **Every line is on the disk before the coordinator goes on.** A release or a block waits for
//!   that one write as it waits for the write of the holds, and for nothing else: all that takes
//!   longer is left to the coordinator's own look. A write that fails is tried again there, and
//!   nobody is refused anything for it.
//! - **What it did not see is not recorded.** `running.json` says each minute that the coordinator
//!   is at work. After a stop, the time from the last word of that to the next start is left open.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::lines::{self, Line, Span};
use super::{Day, Files, Month, Why, aside_of, earnings, make, set_aside};
use crate::clock::Timestamp;
use crate::file::{flush, replace};
use crate::names::GpuId;

/// The file that says when the coordinator was last at work.
pub(super) const RUNNING: &str = "running.json";
/// How often it is written.
pub(super) const MINUTE: Duration = Duration::from_secs(60);
/// The two clocks may differ by so many seconds between two looks. Beyond it the machine slept,
/// or its clock was set, and the time between is not recorded.
const MOST_DRIFT: u64 = 60;
/// A file with a time that lies further ahead than this was written while the clock was wrong.
const MOST_AHEAD: u64 = 3600;
/// The clock has gone evenly for this long before what lies ahead of it is set aside. A machine
/// that has just started can have a clock that is wrong for a while.
const STEADY: Duration = Duration::from_secs(3600);
/// The most lines that wait for a disk that takes none.
const MOST_WAITING: usize = 1_000;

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
    /// The file that was written to, and how long it was. If a line followed, that line knows
    /// better, and the clock can have been another one.
    month: Month,
    length: u64,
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
    /// After an attempt to take up the record that failed, when the next one is due.
    again: Duration,
    /// How long after an attempt that is.
    pause: Duration,
    /// The line that says where the last run ended, until it is on the disk.
    end_of_last: Option<(Month, String)>,
    /// The month's file that lies ahead of the clock, how long it is, and when it begins to. It
    /// need not be read again while that is so.
    ahead: Option<(Month, u64, Timestamp)>,
}

/// What a file says at its end.
struct Tail {
    month: Month,
    /// How much of it is good and not ahead.
    length: u64,
    /// How much of it is good.
    whole: u64,
    at: Timestamp,
    is_stopped: bool,
    gpus: BTreeSet<GpuId>,
    /// The first moment in it that has not come, if it goes on to one.
    ahead: Option<Timestamp>,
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
            again: Duration::ZERO,
            pause: MINUTE,
            end_of_last: None,
            ahead: None,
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

    /// Writes down what has changed. `elapsed` is the clock that never jumps. `is_look` says that
    /// it is the coordinator's own look, for which nobody waits.
    pub fn follow(&mut self, now: Timestamp, elapsed: Duration, who: Who, is_look: bool) {
        let is_even = self.last.is_some_and(|(at, then)| {
            let due = at.plus(elapsed.saturating_sub(then));
            due.unix().abs_diff(now.unix()) <= MOST_DRIFT
        });
        let goes_on = self.is_taken_up && is_even;
        if !is_look {
            if goes_on {
                self.compare(now, who);
                self.error = self.write().err().map(|error| error.to_string());
                self.last = Some((now, elapsed));
            }
            // Otherwise the next look sees what is so then.
            return;
        }
        if !is_even {
            self.steady_since = elapsed;
            self.again = elapsed;
            self.pause = MINUTE;
        }
        self.last = Some((now, elapsed));
        let done = if goes_on {
            self.compare(now, who);
            self.write()
        } else if elapsed < self.again {
            return;
        } else {
            let is_steady = elapsed >= self.steady_since + STEADY;
            let done = self.take_up(now, who, is_steady);
            // Once the clock is taken for right, an attempt can read and copy a whole month.
            self.pause = match is_steady && !self.is_taken_up && done.is_err() {
                true => (self.pause * 2).min(STEADY),
                false => MINUTE,
            };
            self.again = elapsed + self.pause;
            done
        };
        let done = done.and_then(|()| {
            if self.is_taken_up && self.said.is_none_or(|said| elapsed >= said + MINUTE) {
                let said = self.is_there().and_then(|()| self.say_running());
                if said
                    .as_ref()
                    .is_err_and(|it| it.kind() == io::ErrorKind::NotFound)
                {
                    // Somebody took it away. The record begins anew at the next look.
                    self.begin_anew();
                }
                said?;
                self.said = Some(elapsed);
            }
            Ok(())
        });
        self.error = done.err().map(|error| error.to_string());
        let today = Day::of(now);
        if elapsed >= self.steady_since + STEADY && self.trimmed != Some(today) {
            self.trimmed = Some(today);
            // What cannot be deleted today is tried again tomorrow.
            let _ = self.trim();
        }
    }

    /// Goes on with what is there, or begins anew: at a start, after the clock jumped, and after
    /// the record was cleared or a file was set aside.
    ///
    /// A record that goes further than the clock says that the clock is wrong, or that it was. It
    /// is left alone until the clock has gone evenly for an hour. Then what lies ahead is set
    /// aside.
    fn take_up(&mut self, now: Timestamp, who: Who, is_steady: bool) -> io::Result<()> {
        // What this run knows of its own end is better than what it said last.
        let known = self.sure.filter(|_| self.is_taken_up);
        self.is_taken_up = false;
        self.sure = None;
        self.waiting.clear();
        self.lengths.clear();
        self.end_of_last = None;
        make(&self.directory)?;
        let month = Month::of(now);
        let mut tail = None;
        // What a file says at its end was so until the next one began, or `stopped` says when not.
        let mut is_followed = false;
        let wait = || {
            let why = "the record goes further than the machine's clock. If the clock is right, the \
                       record goes on within the hour";
            Err(io::Error::other(why))
        };
        let is_ahead = |at: &Timestamp| at.unix() > now.unix() + MOST_AHEAD;
        let running = self.last_running();
        if let Some(running) = running.as_ref().filter(|it| is_ahead(&it.at)) {
            if !is_steady {
                return wait();
            }
            self.keep_said(running, now)?;
        }
        for there in Files::of(&self.directory)?.months.into_iter().rev() {
            let path = self.directory.join(there.file());
            if there > month {
                if !is_steady {
                    return wait();
                }
                set_aside(&path, now, Why::Clock)?;
                is_followed = true;
                continue;
            }
            if !is_steady && self.is_still_ahead(there, &path, is_ahead)? {
                return wait();
            }
            let bytes = fs::read(&path)?;
            let found = tail_of(there, &bytes, now);
            let ahead = found.as_ref().and_then(|it| it.ahead);
            if let Some(at) = ahead.filter(|_| !is_steady) {
                self.ahead = Some((there, bytes.len() as u64, at));
                return wait();
            }
            if let Some(found) = found.and_then(Tail::usable) {
                if ahead.is_some() {
                    self.cut(&path, &bytes, found.length, now)?;
                }
                tail = Some(found);
                break;
            }
            is_followed = true;
            let why = ahead.map_or(Why::Damaged, |_| Why::Clock);
            set_aside(&path, now, why)?;
        }
        let known_gpus = tail.as_ref().map(|tail| tail.gpus.clone());
        let Some(gpus) = who.gpus.or(known_gpus) else {
            // Without them, nobody could say later what was idle.
            return Ok(());
        };
        if let Some(tail) = tail {
            self.lengths.insert(tail.month, tail.length);
            if !tail.is_stopped && !(is_followed && tail.month < month) {
                let running = running.filter(|it| it.is_of(&tail)).map(|it| it.at);
                let until = match is_followed || tail.ahead.is_some() {
                    true => now,
                    false => known.or(running).unwrap_or(tail.at),
                };
                let end = now.unix().min(tail.month.end());
                let until = until.unix().min(end).max(tail.at.unix());
                let at = Timestamp::from_unix(until);
                self.end_of_last = Some((tail.month, Line::Stopped { at }.text()));
                self.waiting.extend(self.end_of_last.clone());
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

    /// Whether this file is known to lie ahead of the clock, without reading it.
    fn is_still_ahead(
        &self,
        month: Month,
        path: &Path,
        is_ahead: impl Fn(&Timestamp) -> bool,
    ) -> io::Result<bool> {
        match &self.ahead {
            Some((of, length, at)) if *of == month && is_ahead(at) => {
                Ok(fs::metadata(path)?.len() == *length)
            }
            _ => Ok(false),
        }
    }

    /// Writes into the record until when it went on, if only `running.json` knows it. So that is in
    /// what is set aside.
    fn keep_said(&self, running: &Running, now: Timestamp) -> io::Result<()> {
        let bytes = match fs::read(self.directory.join(running.month.file())) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            bytes => bytes?,
        };
        let Some(tail) = tail_of(running.month, &bytes, now) else {
            return Ok(());
        };
        if running.is_of(&tail) {
            let line = Line::Stopped { at: running.at }.text();
            self.append(running.month, tail.whole, &line)?;
        }
        Ok(())
    }

    /// Takes what lies ahead of the clock out of a month's file, once a copy of the whole file is
    /// on the disk.
    ///
    /// It is tried again if it fails, so no copy may stay behind then: they would fill the disk
    /// that the holds need. Once the file is shorter, the copy is the only one, and it stays.
    fn cut(&self, path: &Path, bytes: &[u8], length: u64, now: Timestamp) -> io::Result<()> {
        let file = OpenOptions::new().write(true).open(path)?;
        let aside = aside_of(path, now, Why::Clock);
        let copy = bytes.strip_suffix(b"\n").unwrap_or(bytes);
        let done = replace(&aside, copy, self.flush).and_then(|()| file.set_len(length));
        if let Err(error) = done {
            let mut new = aside.clone().into_os_string();
            new.push(".new");
            let _ = fs::remove_file(new);
            let _ = fs::remove_file(aside);
            return Err(error);
        }
        (self.flush)(&file)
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
        // An interruptible renter can become an on-demand one.
        let is_other = |(id, span)| self.open.get(id).is_some_and(|before| before != span);
        let has_other = who.open.iter().any(is_other);
        self.open = who.open;
        let has_new_gpus = who
            .gpus
            .as_ref()
            .is_some_and(|gpus| !gpus.iter().eq(self.gpus.keys()));
        if let Some(gpus) = who.gpus.filter(|_| has_new_gpus) {
            let idle = |gpu: &GpuId| self.gpus.get(gpu).copied().flatten();
            self.gpus = gpus
                .into_iter()
                .map(|gpu| (gpu.clone(), idle(&gpu)))
                .collect();
        }
        self.see_idle();
        if has_new_gpus || has_other {
            self.say_all();
        }
        if self.waiting.len() > MOST_WAITING {
            // What is on the disk ends where it does, and the record goes on once it can.
            self.waiting.clear();
            let (written, sure) = (self.lengths.keys().next_back(), self.sure);
            if let (Some(written), Some(at)) = (written, sure) {
                self.waiting.push((*written, Line::Stopped { at }.text()));
            } else {
                self.waiting.extend(self.end_of_last.clone());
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
        self.end_of_last = None;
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
            return Err(cut_short());
        }
        file.set_len(length)?;
        file.seek(SeekFrom::Start(length))?;
        file.write_all(text.as_bytes())?;
        (self.flush)(&file)?;
        Ok(length + text.len() as u64)
    }

    /// Whether the file that is written to is still what it was.
    fn is_there(&self) -> io::Result<()> {
        let Some((month, length)) = self.lengths.iter().next_back() else {
            return Ok(());
        };
        let there = fs::metadata(self.directory.join(month.file()))?.len();
        match there < *length {
            true => Err(cut_short()),
            false => Ok(()),
        }
    }

    fn say_running(&self) -> io::Result<()> {
        let Some((month, length)) = self.lengths.iter().next_back() else {
            return Ok(());
        };
        let running = Running {
            format: lines::FORMAT,
            at: self.at,
            month: *month,
            length: *length,
        };
        let text = serde_json::to_vec(&running)?;
        replace(&self.directory.join(RUNNING), &text, self.flush)
    }

    /// When the coordinator was last known to be at work. A file that says nothing of use is
    /// written again within the minute.
    fn last_running(&self) -> Option<Running> {
        let bytes = fs::read(self.directory.join(RUNNING)).ok()?;
        let running: Running = serde_json::from_slice(&bytes).ok()?;
        (running.format == lines::FORMAT).then_some(running)
    }

    /// Deletes the months that are older than what is kept, what was set aside then, and what a
    /// marketplace said that nobody has asked since.
    fn trim(&self) -> io::Result<()> {
        let files = Files::of(&self.directory)?;
        let Some(oldest) = files.too_old() else {
            return Ok(());
        };
        let months = files.months.into_iter().map(|month| (month, month.file()));
        let months = months.chain(
            files
                .aside
                .into_iter()
                .map(|(month, _, name)| (month, name)),
        );
        let old = months.filter(|(month, _)| month.end() <= oldest);
        let others = files.others.into_iter().filter(|(at, _)| *at <= oldest);
        let names = old.map(|it| it.1).chain(others.map(|it| it.1));
        for name in names {
            fs::remove_file(self.directory.join(name))?;
        }
        // A marketplace that is still asked has been asked since.
        for name in files.earnings {
            let path = self.directory.join(name);
            let asked = earnings::last_used(&fs::read(&path)?);
            if asked.is_some_and(|at| at.unix() <= oldest) {
                fs::remove_file(path)?;
            }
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

    /// Sets a month aside that turned out not to be readable. Two can find that at once, and a new
    /// one may be there already: it is left alone.
    ///
    /// # Errors
    ///
    /// It is still where it was.
    pub fn give_up(&mut self, month: Month, now: Timestamp) -> io::Result<()> {
        let path = self.directory.join(month.file());
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        if lines::read(&bytes, month, |_, _| ()).is_ok() {
            return Ok(());
        }
        if self.lengths.contains_key(&month) {
            self.begin_anew();
        }
        set_aside(&path, now, Why::Damaged)
    }

    fn begin_anew(&mut self) {
        self.is_taken_up = false;
        self.sure = None;
        self.lengths.clear();
        self.waiting.clear();
        self.end_of_last = None;
        self.said = None;
        self.again = Duration::ZERO;
        self.pause = MINUTE;
    }
}

fn cut_short() -> io::Error {
    let why = "the rental record is shorter than it was written";
    io::Error::new(io::ErrorKind::NotFound, why)
}

impl Running {
    /// Whether it says until when this went on.
    fn is_of(&self, tail: &Tail) -> bool {
        (self.month, self.length) == (tail.month, tail.whole)
    }
}

impl Tail {
    /// It, if it says anything of a time that has come.
    fn usable(self) -> Option<Self> {
        (self.length > 0).then_some(self)
    }
}

/// What a month's file says up to now, at its end. `None` if it is of no use. One whose lines all
/// lie ahead has no length.
fn tail_of(month: Month, bytes: &[u8], now: Timestamp) -> Option<Tail> {
    // The end of what lies not ahead, when that was, and whether it is a stop.
    let mut last = None;
    let mut known = None;
    let mut ahead = None;
    let read = lines::read(bytes, month, |line, end| {
        let Some(at) = line.at() else { return };
        if ahead.is_none() && at.unix() > now.unix() + MOST_AHEAD {
            ahead = Some(at);
        }
        if ahead.is_some() {
            return;
        }
        last = Some((end as u64, at, matches!(line, Line::Stopped { .. })));
        if let Line::State { gpus, .. } = line {
            known = Some(gpus.into_keys().collect());
        }
    });
    let whole = read.ok()? as u64;
    match (last, known) {
        (Some((length, at, is_stopped)), Some(gpus)) => Some(Tail {
            month,
            length,
            whole,
            at,
            is_stopped,
            gpus,
            ahead,
        }),
        _ if ahead.is_some() => Some(Tail {
            month,
            length: 0,
            whole,
            at: now,
            is_stopped: false,
            gpus: BTreeSet::new(),
            ahead,
        }),
        _ => None,
    }
}
