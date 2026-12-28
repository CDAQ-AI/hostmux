//! What the adapter remembers of its blocks, and what is to be done with each.
//!
//! Which blocks there are is never remembered: Vast's list says. What is
//! remembered is the evidence about each.
//!
//! **A block is unproved until two looks that began long enough after it show
//! that it paused nobody.** Until then it counts for nothing. Two, because one
//! look can be wrong.
//!
//! **A block that paused someone by mistake is destroyed, unless it may have a
//! GPU that someone has.** Then it stays, nobody is given a GPU, and the host is
//! told. A block has none of those GPUs if Docker shows others for its container,
//! or if other blocks had them when it was made.
//!
//! The evidence is written down before a block is asked for, and a proof before
//! it counts. So an answer that is lost, a block that is listed late and a
//! process that dies leave a block of which everything is known. If the file is
//! lost too, a block is proved again, or falls under the rule above.
//!
//! **A renter whom a block may have paused is not forgotten because a list
//! leaves them out.** One who had stopped counts as stopped until they have been
//! gone for as long as a list may be late. One who is still gone when the block is
//! proved is noted with it, and the proof ends if they come back and do not run.
//!
//! **What one block excuses ends with that block.** A renter whom one block has
//! paused is not held against the next one, for as long as the first stands. Once
//! it has gone, however it went, Vast resumes them. If they do not run then, the
//! next one is in their way too, and answers for them. The file says of a proved
//! block too whom it excuses and why, so that a new start ends no proof.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::answers::Contract;
use super::{Blocks, CAUTION, View, gpus_of, probe, read_label};
use crate::adapter::{AdapterError, Block};
use crate::file::{flush, replace};
use crate::machine::Gpu;
use crate::names::GpuId;

/// The version of the file's format.
const FORMAT: u32 = 1;

/// How long a block that was asked for without an answer may take to be listed.
/// One that comes later still is found, and nothing is known of it.
const LATEST: Duration = Duration::from_secs(60);

/// A block that Vast answered with a number and does not list is given up after
/// this long and so many lists without it.
const NEVER_LISTED: Duration = Duration::from_secs(300);
const LISTS_WITHOUT: u32 = 10;

/// So many tries in a row that Vast answered with a number and never listed are
/// the most. After them its list is not to be trusted.
const MOST_UNSEEN: u32 = 3;

/// A renter who ran and whom the list leaves out may be there all the same, for
/// this long.
const MISSED: Duration = Duration::from_secs(600);

/// A block that came to nothing is tried again after the first of these, and
/// then after twice as long each time, up to the second.
const FIRST_RETRY: Duration = Duration::from_secs(10);
const LONGEST_RETRY: Duration = Duration::from_secs(120);

/// Renters who stand still, and the blocks and renters in the way of each.
type Behind = BTreeMap<u64, BTreeSet<u64>>;

/// What was so when a block was asked for.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Evidence {
    /// The renters who had stopped already, for whom no block was the reason.
    stopped: BTreeSet<u64>,
    /// Those who stood still behind other blocks, or behind renters who have a GPU
    /// of theirs, and which. They are excused for as long as one of those stands.
    #[serde(default)]
    behind: Behind,
    /// The interruptible renters who ran, or of whom it was not known.
    running: BTreeSet<u64>,
    /// The GPUs that other blocks had. It is not written down: a file that is
    /// older than the block would say it of another one.
    #[serde(skip)]
    covered: BTreeSet<GpuId>,
}

impl Evidence {
    /// What holds for a block that may be of either.
    fn or(&self, other: &Self) -> Self {
        // One whom both excuse, for as long as both do.
        let ids = self.behind.keys().chain(other.behind.keys());
        let behind = ids.filter_map(|id| {
            let blocks = match (self.behind.get(id), other.behind.get(id)) {
                (Some(one), Some(two)) => one & two,
                (Some(one), None) if other.stopped.contains(id) => one.clone(),
                (None, Some(two)) if self.stopped.contains(id) => two.clone(),
                _ => return None,
            };
            Some((*id, blocks))
        });
        Self {
            behind: behind.collect(),
            stopped: &self.stopped & &other.stopped,
            running: &self.running | &other.running,
            covered: &self.covered & &other.covered,
        }
    }
}

/// What the file holds.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Kept {
    format: u32,
    /// Vast's number for the machine that all of this is about.
    machine: u64,
    /// The blocks that are proved, each with the renters who may stand still
    /// because of it all the same: those who ran when it was asked for and were
    /// gone when it was proved, and those who stood still behind another block.
    proved: BTreeMap<u64, BTreeSet<u64>>,
    /// What excuses those renters, by block. A file of an earlier build has none.
    #[serde(default)]
    behind: BTreeMap<u64, Behind>,
    /// What is known of every other block that was asked for.
    asked: Option<Evidence>,
}

/// A block was asked for and is not in Vast's list yet, as far as is known.
struct Asked {
    evidence: Evidence,
    since: Duration,
    /// One was listed that may be it.
    is_found: bool,
    /// The one before it, if that got no answer either.
    earlier: Option<Box<Asked>>,
}

/// What is known of one block.
pub(super) struct Known {
    /// When it was made, or first seen if this process did not make it, or last
    /// asked to go.
    pub(super) since: Duration,
    evidence: Evidence,
    /// Vast listed it here with hostmux's label. Without that it may be anyone's.
    is_listed: bool,
    /// Since when Vast does not say that it runs.
    off_since: Option<Duration>,
    /// Vast's list has left it out for so long that something else took it away.
    is_gone: bool,
    /// The last look showed nothing against it.
    is_clean: bool,
    /// Its container was seen, and the GPUs that Docker names for it. Of one that
    /// is not listed it is what the last look at the containers showed.
    pub(super) has_container: bool,
    gpus: Option<BTreeSet<GpuId>>,
    /// How many GPUs it was asked for with.
    size: usize,
    /// The lists that did not have it, if none ever had.
    lists_without: u32,
}

impl Known {
    const fn new(since: Duration, evidence: Evidence, is_listed: bool) -> Self {
        Self {
            since,
            evidence,
            is_listed,
            off_since: None,
            is_gone: false,
            is_clean: false,
            has_container: false,
            gpus: None,
            size: 0,
            lists_without: 0,
        }
    }

    /// Whether it may have one of these GPUs. What Docker shows comes first: a
    /// GPU that another block had may have changed hands since.
    fn may_have(&self, gpus: &BTreeSet<GpuId>) -> bool {
        match &self.gpus {
            Some(own) => !own.is_disjoint(gpus),
            None => !gpus.is_subset(&self.evidence.covered),
        }
    }

    /// It is not listed, and its container runs here.
    fn is_hidden(&self) -> bool {
        !self.is_listed && self.has_container
    }
}

/// A renter who does not run.
struct Stopped {
    contract: Contract,
    /// Since when nothing was changed that could make Vast resume them.
    since: Duration,
    /// Since when Vast's list leaves them out.
    gone_since: Option<Duration>,
    /// Since when every look shows their GPUs idle, with no block here and nobody
    /// else on them.
    idle_since: Option<Duration>,
    /// That was so for long enough for Vast to resume them, so they stopped by
    /// themselves.
    is_by_choice: bool,
}

/// These blocks have these GPUs between them. Vast never moves a rental, so it
/// stays true for as long as they all run.
#[derive(PartialEq, Eq)]
struct Cover {
    blocks: BTreeSet<u64>,
    gpus: BTreeSet<GpuId>,
}

/// A block came to nothing.
struct Retry {
    again_at: Duration,
    wait: Duration,
    error: AdapterError,
    /// What Vast had, and the disk that was needed, if another try is worth it
    /// at once when that is no longer so.
    state: Option<(Vec<u64>, u64)>,
}

#[derive(Default)]
pub(super) struct Memory {
    file: Option<PathBuf>,
    machine: u64,
    /// When the file was read.
    loaded_at: Option<Duration>,
    /// What the host is to be told once.
    pub(super) notices: Vec<String>,
    /// What the file holds, if that is known.
    kept: Option<Kept>,
    /// Why it could not be written.
    pub(super) unwritten: Option<AdapterError>,
    proved: BTreeMap<u64, BTreeSet<u64>>,
    /// What the file says of why each proved block excuses someone.
    behind: BTreeMap<u64, Behind>,
    /// There are proofs from the file, and which GPUs Docker names for the blocks
    /// was not read since. Until then none of them ends.
    awaits_docker: bool,
    pub(super) known: BTreeMap<u64, Known>,
    asked: Option<Asked>,
    /// Until when the block of a request that got no answer and was given up may
    /// still be listed, and the blocks with a number that were given up.
    strays_until: Duration,
    given_up: BTreeSet<u64>,
    /// When the last look began.
    looked_at: Duration,
    /// The tries in a row that were answered with a number and not listed yet.
    unseen: u32,
    /// The host was told that no more are made for now.
    is_blindness_told: bool,
    /// Until when no block can be asked for, as far as the host was told.
    waits_until: Duration,
    covers: Vec<Cover>,
    /// What the last look showed for the first time.
    likely: Option<Cover>,
    stopped: BTreeMap<u64, Stopped>,
    /// The interruptible renters who run.
    running: BTreeSet<u64>,
    /// The same, with those who ran not long ago and whom the list leaves out,
    /// and when each was last seen to run.
    ran: BTreeMap<u64, Duration>,
    /// Every renter who has GPUs, which, and since when the looks do not show it.
    renting: BTreeMap<u64, (Vec<u32>, Option<Duration>)>,
    /// When blocks last went, so that Vast may resume whoever had stopped, and
    /// whether the last look began too soon after that to show it.
    freed_at: Option<Duration>,
    is_resuming: bool,
    /// The renters whom a block that was destroyed may have paused. One who
    /// runs again was.
    suspects: BTreeMap<u64, Duration>,
    /// When it was last found that a block paused a renter by mistake.
    pub(super) wronged: Option<Duration>,
    /// The GPUs of the last look at the machine.
    pub(super) gpus: Vec<Gpu>,
    /// What Vast answered about the key.
    pub(super) key: probe::Answers,
    retry: Option<Retry>,
}

/// What is to be done with the blocks, by one look at Vast.
#[derive(Default)]
pub(super) struct Findings {
    /// They are to go.
    pub(super) doomed: BTreeSet<u64>,
    /// The renters whom those of them may have paused by mistake.
    pub(super) wronged: BTreeSet<u64>,
    /// Why nobody may be given a GPU although nothing can be done about it.
    pub(super) doubt: Option<String>,
    /// When the next look shows more.
    pub(super) settles: Option<Duration>,
}

impl Findings {
    fn settles_at(&mut self, at: Duration) {
        self.settles = self.settles.max(Some(at));
    }
}

fn named(contracts: &BTreeSet<u64>) -> String {
    let contracts: Vec<String> = contracts.iter().map(u64::to_string).collect();
    contracts.join(", ")
}

impl Memory {
    pub(super) fn new(file: Option<PathBuf>, machine: u64) -> Self {
        Self {
            file,
            machine,
            ..Self::default()
        }
    }

    pub(super) fn is_proved(&self, block: u64) -> bool {
        self.proved.contains_key(&block)
    }

    /// Whether nothing is open about any block: each that is listed is proved,
    /// and none is still to be listed.
    pub(super) fn is_settled(&self, own: &Blocks) -> bool {
        let is_good = |id: &u64| self.is_proved(*id) && self.awaited(*id, own).is_empty();
        own.blocks.keys().all(is_good)
            && self.known.values().all(|known| known.is_listed)
            && !self.is_unanswered()
    }

    /// Reads the file. A number in it is no sign that there is such a block, let
    /// alone that it is hostmux's: only Vast's list says that.
    fn load(&mut self, now: Duration) {
        if self.loaded_at.is_some() {
            return;
        }
        self.loaded_at = Some(now);
        let Some(file) = &self.file else { return };
        let kept = match fs::read(file) {
            Err(error) if error.kind() == ErrorKind::NotFound => return,
            Err(error) => Err(error.to_string()),
            Ok(text) => match serde_json::from_slice::<Kept>(&text) {
                Ok(kept) if kept.format == FORMAT => Ok(kept),
                Ok(kept) => Err(format!("it has format {}", kept.format)),
                Err(_) => Err("it is damaged".to_owned()),
            },
        };
        let file = file.display();
        match kept {
            Ok(kept) if kept.machine == self.machine => {
                self.proved.clone_from(&kept.proved);
                self.behind.clone_from(&kept.behind);
                self.awaits_docker = !kept.proved.is_empty();
                // Whatever was in someone's way may have gone just now, and the first
                // look may miss it.
                let asked = kept.asked.iter().map(|evidence| &evidence.behind);
                let all = kept.behind.values().chain(asked);
                for id in all.flat_map(BTreeMap::values).flatten() {
                    self.renting.insert(*id, (Vec::new(), Some(now)));
                }
                self.asked = kept.asked.clone().map(|evidence| Asked {
                    evidence,
                    since: now,
                    is_found: false,
                    earlier: None,
                });
                self.kept = Some(kept);
            }
            Ok(kept) => self.notices.push(format!(
                "{file} is about machine {} and the settings name machine {}, so it is replaced. \
                 Blocks that were made on machine {} may still be there: look in Vast's console, \
                 under Instances, for the label hostmux-{}",
                kept.machine, self.machine, kept.machine, kept.machine
            )),
            Err(why) => self.notices.push(format!(
                "{file} cannot be used, so it is replaced and every block is looked at anew: {why}"
            )),
        }
    }

    /// Writes down what is known, if it is not there yet.
    fn keep(&mut self, now: Duration) -> Result<(), AdapterError> {
        let open = self.known.iter().filter(|(id, _)| !self.is_proved(**id));
        let open = open.map(|(_, known)| &known.evidence);
        let open = open.chain(self.asked.as_ref().map(|asked| &asked.evidence));
        let mut asked = open.fold(None, |all: Option<Evidence>, one| {
            Some(all.map_or_else(|| one.clone(), |all| all.or(one)))
        });
        if now < self.strays_until {
            // The next process may find one of those, of which nothing is known.
            asked = asked.map(|evidence| evidence.or(&Evidence::default()));
        }
        let behind = self.proved.keys().filter_map(|id| {
            let known = self.known.get(id).map(|known| &known.evidence.behind);
            let behind = known.or_else(|| self.behind.get(id))?;
            (!behind.is_empty()).then(|| (*id, behind.clone()))
        });
        let kept = Kept {
            format: FORMAT,
            machine: self.machine,
            behind: behind.collect(),
            proved: self.proved.clone(),
            asked: asked.map(|evidence| Evidence {
                covered: BTreeSet::new(),
                ..evidence
            }),
        };
        self.unwritten = None;
        if self.kept.as_ref() == Some(&kept) {
            return Ok(());
        }
        if let Some(file) = &self.file {
            // If this fails, the file may be the old one or the new one.
            self.kept = None;
            let text = serde_json::to_vec(&kept).expect("numbers and names");
            if let Err(error) = replace(file, &text, flush) {
                let why = format!("{} cannot be written: {error}", file.display());
                self.unwritten = Some(AdapterError::Failed(why.clone()));
                return Err(AdapterError::Failed(why));
            }
        }
        self.kept = Some(kept);
        Ok(())
    }

    /// Notes that a block is about to be asked for. `is_fresh` says that the last
    /// look was made just before. Without that, someone who had stopped may run
    /// again, so nobody counts as stopped already.
    ///
    /// # Errors
    ///
    /// It could not be written down. So none may be asked for, unless
    /// `is_urgent`: then only this process knows of it.
    pub(super) fn asks(
        &mut self,
        own: &Blocks,
        is_fresh: bool,
        is_urgent: bool,
        settle: Duration,
        now: Duration,
    ) -> Result<(), AdapterError> {
        let mut behind = Behind::new();
        for block in self.known.keys().filter(|id| self.stands(**id)) {
            // Nobody knows yet why one stands still who only just stopped. It is no
            // doing of the new block's while this one may be the reason.
            let mut renters = self.paused_by(*block, own);
            renters.retain(|id| now < self.stopped[id].since + settle);
            renters.extend(self.kept_still(*block, own));
            for renter in renters {
                behind.entry(renter).or_default().insert(*block);
            }
        }
        // Whoever stopped may have been paused before a renter took their GPU. When
        // that one leaves, the block may be all that is in their way.
        for (id, stopped) in &self.stopped {
            let in_the_way = self.in_the_way(*id);
            if !in_the_way.is_empty() {
                behind.entry(*id).or_default().extend(in_the_way);
            }
            // One who had stopped before anything was in their way needs no excuse.
            let is_listed = stopped.gone_since.is_none();
            if stopped.is_by_choice && is_listed && now >= stopped.since + settle {
                behind.remove(id);
            }
        }
        // Of one whom the last look left out nobody knows whether they run.
        let unseen = self
            .stopped
            .iter()
            .filter(|(_, it)| it.gone_since.is_some());
        let running = self.ran.keys().chain(unseen.map(|(id, _)| id));
        let running = running.copied().collect();
        // Vast may be about to resume one who has not been stopped for long.
        let is_known = |(id, stopped): &(&u64, &Stopped)| {
            now >= stopped.since + settle
                && stopped.gone_since.is_none()
                && !behind.contains_key(id)
        };
        let stopped = self.stopped.iter().filter(is_known);
        let stopped = stopped.map(|(id, _)| *id).collect();
        let covered = self.covered(own);
        let mut evidence = match is_fresh {
            true => Evidence {
                stopped,
                behind,
                running,
                covered,
            },
            false => Evidence {
                running,
                covered,
                ..Evidence::default()
            },
        };
        if let Some(before) = &self.asked {
            evidence = evidence.or(&before.evidence);
        }
        let earlier = self.asked.take().map(Box::new);
        self.asked = Some(Asked {
            evidence,
            since: now,
            is_found: false,
            earlier,
        });
        match self.keep(now) {
            Err(error) if !is_urgent => {
                self.answered(None, now);
                Err(error)
            }
            Err(_) => {
                // The file is about earlier blocks. To the next process it would
                // speak for this one, and without a file nothing does. On a disk
                // that is full it can go all the same.
                if let Some(file) = &self.file {
                    let _ = fs::remove_file(file);
                }
                Ok(())
            }
            Ok(()) => Ok(()),
        }
    }

    /// Notes the answer: the block's number and how many GPUs it has, or that
    /// none was made. That says nothing of one before it that got no answer.
    pub(super) fn answered(&mut self, block: Option<(u64, usize)>, now: Duration) {
        let mut asked = self.asked.take();
        let earlier = asked.as_mut().and_then(|asked| asked.earlier.take());
        self.asked = earlier.map(|earlier| *earlier);
        if let (Some((block, size)), Some(asked)) = (block, asked) {
            let mut known = Known::new(now, asked.evidence, false);
            known.size = size;
            self.known.insert(block, known);
        }
    }

    /// Notes that a try was answered with a number.
    pub(super) fn is_to_show(&mut self) {
        self.unseen += 1;
    }

    /// Why no further block can be made for a GPU that someone has and that is on
    /// offer, if none can. The host is told of it once.
    pub(super) fn is_blind(&mut self) -> Option<String> {
        if self.unseen < MOST_UNSEEN {
            return None;
        }
        let why = format!(
            "a GPU that someone has is on offer on Vast, so a second renter can get it, and no \
             block is made for it now. Vast made one {MOST_UNSEEN} times in a row and listed none \
             of them. In Vast's console, under Instances, destroy those whose label begins with \
             hostmux-, and check that the key has instance_read. hostmux tries again once it gives \
             one of them up, about five minutes after it was made"
        );
        if !std::mem::replace(&mut self.is_blindness_told, true) {
            self.notices.push(why.clone());
        }
        Some(why)
    }

    /// Why a GPU that someone has stays on offer while Vast takes no request to make
    /// a block for so long. `open` are those that may be it. The host is told of each
    /// such wait once.
    pub(super) fn is_kept_waiting(
        &mut self,
        open: &BTreeSet<GpuId>,
        rest: Duration,
        now: Duration,
    ) -> String {
        let open: Vec<String> = open.iter().map(ToString::to_string).collect();
        let why = format!(
            "a GPU that someone has is on offer on Vast ({}), so a second renter can get it. Vast \
             takes no request to make a block for another {} seconds, and until then hostmux \
             cannot block it",
            open.join(", "),
            rest.as_secs() + 1
        );
        if now >= self.waits_until {
            self.waits_until = now + rest;
            self.notices.push(why.clone());
        }
        why
    }

    /// Vast's list is trusted again, or as much as at the start.
    const fn see_again(&mut self) {
        (self.unseen, self.is_blindness_told) = (0, false);
    }

    /// Until when a block that runs may have paused a renter whom Vast still
    /// shows as running.
    pub(super) fn settling(&self, own: &Blocks, settle: Duration) -> Duration {
        let running = own.running().filter(|block| !self.is_proved(block.id));
        let since = running.filter_map(|block| Some(self.known.get(&block.id)?.since));
        since.max().map_or(Duration::ZERO, |last| last + settle)
    }

    /// Until when a block that the last look did not show, or not as it should
    /// be, may still be there and well.
    pub(super) fn undecided(&self, settle: Duration) -> Duration {
        let asked = self.asked.as_ref().filter(|asked| !asked.is_found);
        let unlisted = self.known.values().filter(|known| !known.is_listed);
        let off = self.known.values().filter_map(|known| known.off_since);
        // One that the file names and that the first look missed.
        let is_missed = self.proved.keys().any(|id| !self.known.contains_key(id));
        let last = asked
            .map(|asked| asked.since)
            .into_iter()
            .chain(unlisted.map(|known| known.since))
            .chain(off)
            .chain(self.loaded_at.filter(|_| is_missed))
            .max();
        last.map_or(Duration::ZERO, |last| last + settle)
    }

    /// Notes that there is no answer, so nobody knows whether one was made.
    pub(super) fn unanswered(&mut self, now: Duration) {
        if let Some(asked) = &mut self.asked {
            asked.since = now;
        }
    }

    /// Whether a block may be there that no look has shown yet.
    pub(super) fn is_unanswered(&self) -> bool {
        self.asked.as_ref().is_some_and(|asked| !asked.is_found)
    }

    /// From when on a block can be made. Until then Vast may still resume
    /// someone who does not run, and a new block would be taken for the reason.
    pub(super) fn ready(&self, settle: Duration) -> Duration {
        let last = self.stopped.values().map(|stopped| stopped.since).max();
        last.map_or(Duration::ZERO, |last| last + settle)
    }

    /// Puts the next block off.
    pub(super) fn put_off(
        &mut self,
        error: AdapterError,
        state: Option<(Vec<u64>, u64)>,
        now: Duration,
    ) {
        let wait = self.retry.as_ref().map_or(FIRST_RETRY, |it| it.wait * 2);
        let wait = wait.min(LONGEST_RETRY);
        self.retry = Some(Retry {
            again_at: now + wait,
            wait,
            error,
            state,
        });
    }

    /// Why the next block has to wait, if it has to.
    pub(super) fn is_put_off(
        &mut self,
        state: &[u64],
        disk_gb: u64,
        now: Duration,
    ) -> Option<AdapterError> {
        let has_changed = |retry: &Retry| {
            let before = retry.state.as_ref();
            // It may work for less.
            before.is_some_and(|(before, disk)| before != state || disk_gb < *disk)
        };
        if self.retry.as_ref().is_some_and(has_changed) {
            self.retry = None;
        }
        let retry = self.retry.as_ref().filter(|retry| now < retry.again_at)?;
        Some(retry.error.clone())
    }

    /// Notes that Vast is about to be told to destroy these. It may do so late,
    /// so none counts from now on. If one is still there after all, it has to be
    /// proved again, and whoever had stopped was not its doing.
    pub(super) fn condemn(&mut self, blocks: &BTreeSet<u64>, now: Duration) {
        for id in blocks {
            self.unprove(*id);
            if let Some(known) = self.known.get_mut(id) {
                known.since = now;
            }
        }
        self.covers.retain(|it| it.blocks.is_disjoint(blocks));
        // It goes all the same if this fails, and the next look says that it did.
        let _ = self.keep(now);
    }

    /// Ends a proof. Whoever stopped while it stood was not paused by the block,
    /// but for those who were gone when it was proved.
    fn unprove(&mut self, block: u64) {
        let gone = self.proved.remove(&block);
        let Some(known) = self.known.get_mut(&block) else {
            return;
        };
        if let Some(gone) = gone {
            let others = self.stopped.keys().filter(|id| !gone.contains(id));
            known.evidence.stopped.extend(others);
            known.evidence.running.extend(gone);
        }
        known.is_clean = false;
    }

    /// Forgets the blocks that Vast's list does not have any more.
    pub(super) fn forget_absent(&mut self, own: &Blocks, now: Duration) {
        let is_absent = |id: &u64, known: &Known| known.is_listed && !own.blocks.contains_key(id);
        self.known.retain(|id, known| !is_absent(id, known));
        self.proved.retain(|id, _| self.known.contains_key(id));
        // If it fails, the file names a block that is not there, which is no harm.
        let _ = self.keep(now);
    }

    /// Notes that these are gone.
    pub(super) fn destroyed(&mut self, blocks: &BTreeSet<u64>, now: Duration) {
        if !blocks.is_empty() {
            // GPUs came back, so whoever was paused may be resumed.
            self.stopped.values_mut().for_each(|it| it.since = now);
            (self.freed_at, self.is_resuming) = (Some(now), true);
            self.known.retain(|id, _| !blocks.contains(id));
            // Or a restart now would look for them. If it fails, one does.
            let _ = self.keep(now);
        }
    }

    /// Notes the renters whom a destroyed block may have paused by mistake.
    pub(super) fn suspect(&mut self, renters: &BTreeSet<u64>, now: Duration) {
        self.suspects.extend(renters.iter().map(|id| (*id, now)));
    }

    /// Takes in a look at Vast that began at `view.begun`, and proves what it
    /// can.
    pub(super) fn take_in(&mut self, view: &View, settle: Duration, now: Duration) {
        self.load(now);
        self.is_resuming = self.freed_at.is_some_and(|at| view.begun < at + settle);
        self.see_renters(&view.contracts, view.begun, settle, now);
        while let Some(asked) = self.asked.take_if(|asked| now >= asked.since + LATEST) {
            if !asked.is_found {
                self.strays_until = now + NEVER_LISTED;
            }
            self.asked = asked.earlier.map(|earlier| *earlier);
        }
        for id in view.own.blocks.keys() {
            if !self.known.contains_key(id) {
                let mut evidence = Evidence::default();
                match &mut self.asked {
                    _ if self.proved.contains_key(id) => {
                        evidence.behind = self.behind.get(id).cloned().unwrap_or_default();
                    }
                    // It may be of an earlier request, so nothing is known of it.
                    Some(_) if now < self.strays_until || self.given_up.contains(id) => {}
                    Some(asked) => {
                        evidence.clone_from(&asked.evidence);
                        asked.is_found = true;
                    }
                    None => {}
                }
                self.known.insert(*id, Known::new(now, evidence, true));
            }
        }
        if self.loaded_at.is_some_and(|at| view.begun >= at + LATEST) {
            // The others that the file named went while no process ran.
            self.proved.retain(|id, _| self.known.contains_key(id));
        }
        let mut is_seen_again = false;
        for (id, known) in &mut self.known {
            let block = view.own.blocks.get(id);
            if block.is_some() && !known.is_listed {
                known.is_listed = true;
                is_seen_again = true;
            }
            // One odd list is no sign of it.
            let is_past = |since: Duration| view.begun >= since + settle;
            known.is_gone =
                known.is_listed && block.is_none() && known.off_since.is_some_and(is_past);
            if block.is_some_and(|block| block.is_running()) {
                known.off_since = None;
            } else if known.is_listed {
                known.off_since.get_or_insert(now);
                known.is_clean = false;
            } else {
                known.lists_without += 1;
            }
        }
        if is_seen_again {
            self.see_again();
        }
        self.see_idle(view, settle, now);
        self.give_up_unlisted(view);
        let mut fresh = Vec::new();
        let running: Vec<u64> = view.own.running().map(|block| block.id).collect();
        for id in running {
            let paused = self.paused_by(id, &view.own);
            if let Some(gone) = self.proved.get(&id) {
                let held = &paused & gone;
                // Docker may show the block on other GPUs than theirs.
                if self.has_reasons(id, &held, &view.own) || self.awaits_docker {
                    continue;
                }
                self.unprove(id);
            }
            let is_clean = paused.is_empty() && self.awaited(id, &view.own).is_empty();
            let known = self.known.get_mut(&id).expect("it was put there");
            if view.begun < known.since + settle {
                continue;
            }
            let was_clean = std::mem::replace(&mut known.is_clean, is_clean);
            if was_clean && known.is_clean {
                fresh.push(id);
            }
        }
        for id in &fresh {
            let evidence = &self.known[id].evidence;
            let is_listed = |id: &u64| view.contracts.iter().any(|it| it.id == *id);
            let gone = evidence.running.iter().filter(|id| !is_listed(id));
            let open = gone.chain(evidence.behind.keys()).copied().collect();
            self.proved.insert(*id, open);
        }
        if self.keep(now).is_err() {
            // What is not written down does not count.
            self.proved.retain(|id, _| !fresh.contains(id));
        } else if !fresh.is_empty() {
            self.retry = None;
        }
    }

    /// Whether something is in the way of each of these renters that the proof of
    /// this block does not name: an earlier build did not write that down, they were
    /// gone when it was proved, or it came later. It is noted now.
    fn has_reasons(&mut self, block: u64, renters: &BTreeSet<u64>, own: &Blocks) -> bool {
        let mut found = Behind::new();
        for renter in renters {
            let mut in_the_way = self.in_the_way(*renter);
            let others = self.known.keys().filter(|id| **id != block);
            let others = others.filter(|id| self.stands(**id) && !self.is_proved(**id));
            // Another block that is held to them itself.
            in_the_way.extend(others.filter(|id| self.held_against(**id, own).contains(renter)));
            if in_the_way.is_empty() {
                return false;
            }
            found.insert(*renter, in_the_way);
        }
        let known = self.known.get_mut(&block).expect("it runs");
        known.evidence.behind.extend(found);
        true
    }

    /// The renters who have a GPU of this one's.
    fn in_the_way(&self, renter: u64) -> BTreeSet<u64> {
        let stopped = self.stopped.get(&renter);
        let slots = stopped.map_or(&[][..], |stopped| stopped.contract.slots());
        let others = self.renting.iter().filter(|(other, (theirs, _))| {
            **other != renter && theirs.iter().any(|slot| slots.contains(slot))
        });
        others.map(|(other, _)| *other).collect()
    }

    /// Notes who does not run although nothing is in their way.
    fn see_idle(&mut self, view: &View, settle: Duration, now: Duration) {
        let has_block = !self.known.is_empty()
            || !self.proved.is_empty()
            || self.asked.is_some()
            || now < self.strays_until
            || view.own.other_here().is_some();
        let here = view.contracts.iter().filter(|it| it.is_here());
        let here: Vec<&Contract> = here.collect();
        // They may have run while nobody looked.
        let gap = view.begun.saturating_sub(self.looked_at);
        self.looked_at = view.begun;
        let ids: Vec<u64> = self.stopped.keys().copied().collect();
        for id in ids {
            let is_behind = !self.in_the_way(id).is_empty();
            let stopped = self.stopped.get_mut(&id).expect("one of them");
            if gap >= settle {
                stopped.idle_since = None;
            }
            stopped.is_by_choice &= gap < LATEST;
            let slots = stopped.contract.slots();
            let is_taken = |it: &&Contract| it.slots().iter().any(|slot| slots.contains(slot));
            // One in a state that is not known counts among those who are here.
            let is_idle = !has_block
                && !is_behind
                && !slots.is_empty()
                && stopped.gone_since.is_none()
                && !here.iter().any(is_taken);
            if !is_idle {
                stopped.idle_since = None;
                continue;
            }
            let since = *stopped.idle_since.get_or_insert(now);
            stopped.is_by_choice |= view.begun >= since + settle;
        }
    }

    /// Gives up the blocks that Vast made and never listed. One whose container
    /// runs here is there all the same. A renter whom one may have paused is named
    /// to the host: nothing else is left to be done for them.
    fn give_up_unlisted(&mut self, view: &View) {
        let is_over = |known: &Known| {
            !known.is_listed
                && !known.has_container
                && known.lists_without >= LISTS_WITHOUT
                && view.begun >= known.since + NEVER_LISTED
        };
        let over = self.known.iter().filter(|(_, known)| is_over(known));
        let over: Vec<u64> = over.map(|(id, _)| *id).collect();
        for id in over {
            let paused = self.paused_by(id, &view.own);
            self.known.remove(&id);
            self.given_up.insert(id);
            self.see_again();
            let mut notice = format!(
                "Vast made block {id} and never listed it, so it is given up. If Vast's console \
                 shows {id} under Instances, with a label that begins with hostmux-, destroy it \
                 there"
            );
            if !paused.is_empty() {
                notice.push_str(&format!(
                    ". Contract {} does not run, and that block may be the reason. If it is \
                     there, they wait until it is destroyed",
                    named(&paused)
                ));
            }
            self.notices.push(notice);
        }
    }

    /// Notes who runs and who does not, by a look that began at `begun`.
    pub(super) fn see_renters(
        &mut self,
        contracts: &[Contract],
        begun: Duration,
        settle: Duration,
        now: Duration,
    ) {
        let find = |id: u64| contracts.iter().find(|contract| contract.id == id);
        self.stopped.retain(|id, stopped| match find(*id) {
            Some(contract) => contract.may_be_paused(),
            // One list that leaves them out is no sign that they have gone.
            None => begun < *stopped.gone_since.get_or_insert(now) + settle,
        });
        for contract in contracts.iter().filter(|contract| contract.may_be_paused()) {
            let known = self.stopped.entry(contract.id).or_insert_with(|| Stopped {
                contract: contract.clone(),
                since: now,
                gone_since: None,
                idle_since: None,
                is_by_choice: false,
            });
            (known.contract, known.gone_since) = (contract.clone(), None);
        }
        let running = contracts.iter();
        let running = running.filter(|it| it.is_running() && it.is_pausable());
        let running: BTreeSet<u64> = running.map(|contract| contract.id).collect();
        for open in self.proved.values_mut() {
            open.retain(|id| !running.contains(id));
        }
        // They run, so no block is in their way.
        let evidence = self.known.values_mut().map(|known| &mut known.evidence);
        for evidence in evidence.chain(self.asked.as_mut().map(|asked| &mut asked.evidence)) {
            evidence.behind.retain(|id, _| !running.contains(id));
        }
        self.ran.extend(running.iter().map(|id| (*id, now)));
        self.ran
            .retain(|id, at| running.contains(id) || (find(*id).is_none() && begun < *at + MISSED));
        self.running = running;
        for contract in contracts.iter().filter(|contract| contract.is_running()) {
            let slots = contract.slots().to_vec();
            self.renting.insert(contract.id, (slots, None));
        }
        // It takes Vast a while to resume whoever was behind them.
        self.renting.retain(|id, (_, gone_since)| {
            find(*id).is_some_and(Contract::is_running)
                || begun < *gone_since.get_or_insert(now) + settle
        });
        let wronged = &mut self.wronged;
        self.suspects.retain(|id, since| match find(*id) {
            Some(contract) if contract.is_running() => {
                *wronged = Some(now);
                false
            }
            // They stopped by themselves.
            Some(_) => begun < *since + settle,
            // One list that leaves them out does not say that they left.
            None => begun < *since + CAUTION,
        });
    }

    /// The renters whom a block was made to pause.
    fn meant(&self, block: u64, own: &Blocks) -> BTreeSet<u64> {
        let label = own.blocks.get(&block).and_then(|own| own.label.as_deref());
        read_label(self.machine, label).unwrap_or_default()
    }

    /// Whether a block, or a renter, may still be somewhere on the machine.
    fn stands(&self, id: u64) -> bool {
        self.renting.contains_key(&id) || self.known.get(&id).is_some_and(|known| !known.is_gone)
    }

    /// Whether Docker shows a block, and shows it on no GPU of this renter's.
    fn is_elsewhere(&self, block: u64, renter: u64) -> bool {
        let known = self.known.get(&block);
        let stopped = self.stopped.get(&renter);
        let (Some(gpus), Some(stopped)) = (known.and_then(|it| it.gpus.as_ref()), stopped) else {
            return false;
        };
        let theirs = gpus_of(stopped.contract.slots(), &self.gpus);
        theirs.is_ok_and(|theirs| !theirs.is_empty() && theirs.is_disjoint(gpus))
    }

    /// The renters who may stand still because of this block, whether or not that
    /// is a mistake, and also those of whom that is not known.
    fn kept_still(&self, block: u64, own: &Blocks) -> BTreeSet<u64> {
        let known = &self.known[&block];
        let mut renters = self.meant(block, own);
        renters.extend(known.evidence.behind.keys());
        match self.proved.get(&block) {
            Some(open) => renters.extend(open),
            None => {
                renters.extend(self.paused_by(block, own));
                renters.extend(&known.evidence.running);
            }
        }
        renters.retain(|id| !self.running.contains(id) && !self.is_elsewhere(block, *id));
        renters
    }

    /// The renters who do not run and for whom nothing but this block accounts.
    /// Those whom it was meant to pause are judged by who has their GPU.
    fn paused_by(&self, block: u64, own: &Blocks) -> BTreeSet<u64> {
        let mut renters = self.held_against(block, own);
        renters.retain(|id| !self.may_be_resumed(*id));
        renters
    }

    /// The renters of whom the next looks show whether this block is in their way.
    fn awaited(&self, block: u64, own: &Blocks) -> BTreeSet<u64> {
        let mut renters = self.held_against(block, own);
        renters.retain(|id| self.may_be_resumed(*id));
        match self.proved.get(&block) {
            Some(open) => &renters & open,
            None => renters,
        }
    }

    /// Whether blocks went after this renter had stopped, and so lately that Vast
    /// may resume them yet.
    fn may_be_resumed(&self, renter: u64) -> bool {
        let stopped = self.stopped.get(&renter);
        self.is_resuming && stopped.is_some_and(|it| Some(it.since) == self.freed_at)
    }

    fn held_against(&self, block: u64, own: &Blocks) -> BTreeSet<u64> {
        let Some(known) = self.known.get(&block) else {
            return BTreeSet::new();
        };
        let meant = self.meant(block, own);
        let others = self.known.keys().filter(|id| **id != block);
        let others = others.filter(|id| self.stands(**id));
        let made_way: BTreeSet<u64> = others.flat_map(|id| self.meant(*id, own)).collect();
        let is_behind = |id: &u64| {
            let blocks = known.evidence.behind.get(id);
            let in_the_way = |it: &u64| self.stands(*it) && !self.is_elsewhere(*it, *id);
            made_way.contains(id) || blocks.is_some_and(|all| all.iter().any(in_the_way))
        };
        let stopped = self.stopped.keys().copied();
        stopped
            .filter(|id| !self.is_elsewhere(block, *id))
            .filter(|id| !known.evidence.stopped.contains(id) && !meant.contains(id))
            .filter(|id| !is_behind(id))
            .collect()
    }

    /// The renters whom this block was made to pause, who are still there, and
    /// whose GPU nobody has and nobody waits for.
    fn paused_for_nobody(&self, block: u64, view: &View, keep: &Block) -> BTreeSet<u64> {
        let meant = self.meant(block, &view.own);
        let theirs = view.contracts.iter().filter(|it| meant.contains(&it.id));
        let is_free = |contract: &&Contract| {
            // One whose GPU is not known may be out of someone's way.
            gpus_of(contract.slots(), &self.gpus).is_ok_and(|gpus| {
                !gpus.is_empty() && gpus.is_disjoint(&keep.held) && gpus.is_disjoint(&keep.displace)
            })
        };
        theirs.filter(is_free).map(|contract| contract.id).collect()
    }

    /// What is to be done with the blocks, for those who have the GPUs of
    /// `keep.held` or wait for those of `keep.displace`. While one of the held is
    /// open, every block that may have a GPU stays: where Vast has one GPU fewer
    /// to give, the next block is sooner on the right one.
    pub(super) fn judge(
        &self,
        view: &View,
        settle: Duration,
        keep: &Block,
        is_open: bool,
    ) -> Findings {
        let is_fixed = |known: &Known| is_open || known.may_have(&keep.held);
        let mut found = Findings::default();
        for (id, known) in &self.known {
            if let Some(since) = known.off_since {
                self.judge_off(*id, is_fixed(known), since + settle, view, &mut found);
            } else if known.is_listed {
                self.judge_running(*id, is_fixed(known), view, settle, keep, &mut found);
            } else if view.begun < known.since + settle {
                found.settles_at(known.since + settle);
            } else {
                found.doubt = Some(format!(
                    "Vast made block {id} and does not list it, so hostmux can neither prove nor \
                     remove it. In Vast's console, under Instances, look for {id} and destroy it if \
                     its label begins with hostmux-. Check that the key has instance_read. If Vast \
                     goes on without it and it does not run here, it is given up after some minutes"
                ));
            }
        }
        if let Some(asked) = self.asked.as_ref().filter(|asked| !asked.is_found) {
            if view.begun < asked.since + settle {
                found.settles_at(asked.since + settle);
            } else {
                found.doubt.get_or_insert_with(|| {
                    "Vast did not say whether it made a block, and may still list one".to_owned()
                });
            }
        }
        found
    }

    /// Of a block that Vast does not show as running.
    fn judge_off(
        &self,
        id: u64,
        is_fixed: bool,
        settles: Duration,
        view: &View,
        found: &mut Findings,
    ) {
        // One odd answer is no sign that it is gone.
        if view.begun < settles {
            found.settles_at(settles);
            return;
        }
        // One that is not listed was taken away by something else.
        let Some(block) = view.own.blocks.get(&id) else {
            return;
        };
        // One that stopped has no GPU any more, and keeps its disk.
        if block.has_stopped() || !is_fixed {
            found.doomed.insert(id);
        } else {
            found.doubt = Some(format!(
                "Vast does not say whether block {id} runs. It may have a GPU that someone has, \
                 so it stays"
            ));
        }
    }

    /// Of a block that runs.
    fn judge_running(
        &self,
        id: u64,
        is_fixed: bool,
        view: &View,
        settle: Duration,
        keep: &Block,
        found: &mut Findings,
    ) {
        let mistaken = match self.is_proved(id) {
            true => BTreeSet::new(),
            false => self.paused_by(id, &view.own),
        };
        let known = &self.known[&id];
        let paused = &mistaken | &self.paused_for_nobody(id, view, keep);
        if paused.is_empty() {
            if !self.is_proved(id) && !known.is_clean {
                found.settles_at(known.since + settle);
            }
            if !self.awaited(id, &view.own).is_empty() {
                found.settles = found.settles.max(self.freed_at.map(|at| at + settle));
            }
        } else if is_fixed {
            let why = match known.may_have(&keep.held) {
                true => {
                    "The block may also have a GPU that someone has, so it stays until they \
                         are gone"
                }
                false => "It stays until every GPU that someone has is blocked",
            };
            found.doubt = Some(format!(
                "contract {} does not run, and hostmux's block {id} may be the reason. {why}",
                named(&paused)
            ));
        } else {
            found.doomed.insert(id);
            found.wronged.extend(mistaken);
        }
    }

    /// The GPUs that blocks which run now surely have.
    pub(super) fn covered(&self, own: &Blocks) -> BTreeSet<GpuId> {
        let is_good = |id: &u64| {
            self.is_proved(*id) && own.blocks.get(id).is_some_and(|block| block.is_running())
        };
        let covers = self.covers.iter();
        let covers = covers.filter(|it| it.blocks.iter().all(is_good) && self.is_possible(it));
        let shown = self.known.iter().filter(|(id, _)| is_good(id));
        let shown = shown.filter_map(|(_, known)| known.gpus.as_ref());
        covers
            .map(|cover| &cover.gpus)
            .chain(shown)
            .flatten()
            .cloned()
            .collect()
    }

    /// Whether Docker has not shown yet which GPUs a block has that runs.
    pub(super) fn lacks_gpus(&self, own: &Blocks) -> bool {
        let mut running = own.running();
        running.any(|block| {
            let known = self.known.get(&block.id);
            known.is_some_and(|known| known.gpus.is_none())
        })
    }

    /// The GPUs that blocks have, whomever else those are at the cost of.
    pub(super) fn taken(&self, own: &Blocks) -> BTreeSet<GpuId> {
        let is_there = |(id, known): &(&u64, &Known)| {
            known.is_hidden() || own.blocks.get(id).is_some_and(|block| block.is_running())
        };
        let shown = self.known.iter().filter(is_there);
        let shown = shown.filter_map(|(_, known)| known.gpus.clone());
        shown.fold(self.covered(own), |all, gpus| &all | &gpus)
    }

    /// How many GPUs the blocks have that Vast does not list and that run here.
    pub(super) fn hidden_gpus(&self) -> usize {
        let hidden = self.known.values().filter(|known| known.is_hidden());
        hidden.map(|known| known.size).sum()
    }

    /// Whether Docker shows nothing else.
    fn is_possible(&self, cover: &Cover) -> bool {
        let blocks = cover.blocks.iter().filter_map(|id| self.known.get(id));
        let mut shown = blocks.filter_map(|known| known.gpus.as_ref());
        shown.all(|gpus| gpus.is_subset(&cover.gpus))
    }

    /// Notes what a look shows of the GPUs that Vast has left. If it has none,
    /// the blocks have every one but the renters', whose GPUs are `renters`.
    /// Two looks have to agree on that. Says whether another would tell more.
    pub(super) fn fills(&mut self, own: &Blocks, renters: Option<&BTreeSet<GpuId>>) -> bool {
        let last = self.likely.take();
        let Some(renters) = renters else {
            return false;
        };
        let every = self.gpus.iter().map(|gpu| gpu.id.clone());
        let cover = Cover {
            blocks: own.running().map(|block| block.id).collect(),
            gpus: every.filter(|gpu| !renters.contains(gpu)).collect(),
        };
        let is_good = |id: &u64| {
            self.is_proved(*id) || self.known.get(id).is_some_and(|known| known.is_clean)
        };
        if cover.blocks.is_empty()
            || !cover.blocks.iter().all(is_good)
            || !self.is_possible(&cover)
            || self.covers.contains(&cover)
        {
            return false;
        }
        if last.as_ref() != Some(&cover) {
            self.likely = Some(cover);
            return true;
        }
        self.covers.retain(|it| it.blocks != cover.blocks);
        self.covers.push(cover);
        false
    }

    /// Notes the containers of the blocks. Docker counts only where it names as
    /// many GPUs as Vast.
    pub(super) fn see_containers(
        &mut self,
        own: &Blocks,
        containers: &BTreeMap<u64, &BTreeSet<GpuId>>,
    ) {
        self.awaits_docker = false;
        for (id, known) in &mut self.known {
            let Some(given) = containers.get(id) else {
                known.has_container &= known.is_listed;
                continue;
            };
            known.has_container = true;
            let block = own.blocks.get(id);
            let count = block.map_or(known.size, |block| block.gpus());
            if count == given.len() && !given.is_empty() {
                known.gpus = Some((*given).clone());
            }
        }
    }
}
