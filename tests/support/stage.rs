//! Where a random history is played: a machine and marketplaces that go wrong,
//! and an observer who judges what the coordinator makes of it.
//!
//! The observer knows only what the coordinator was told and what it did. It
//! knows nothing of how the coordinator works. What it holds against it:
//!
//! - it uncovers a GPU that someone else has, so that a second renter gets in;
//! - it does not ask at once for a block that is missing, or not four times in
//!   a row, counted from when the GPU was held, there and not blocked;
//! - it leaves a block that nobody needs, or a renter asked to go for nobody;
//! - it displaces a renter although it knew of a block that is missing;
//! - it grants a hold of a GPU that a marketplace shows as in use;
//! - it grants a hold although a marketplace has not accepted a block of its
//!   GPUs, or its disk, since the last unblock that may have given them back;
//! - it takes sharing for proven, or for failed, and nothing showed that;
//! - it tells the host something twice, or something that is not so, or does
//!   not tell of a block that stays missing or for which it refused a request;
//! - it gives a hold the name of an earlier one, also after its file was lost;
//! - it grants a hold that depends on a step of setup that is known not to hold, refuses
//!   one for a step that does not concern it, forgets such a step at a restart, or takes a
//!   look that could not tell for a yes or a no.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use hostmux::adapter::fake::FakeAdapter;
use hostmux::adapter::{Adapter, AdapterError, Block, Observation, Scope};
use hostmux::clock::{Clock, ManualClock, Timestamp};
use hostmux::coordinator::book::{Book, Hold, Kind, Phase, Storage, read_book, salvage, written};
use hostmux::coordinator::drift::{Check, Finding, SURE};
use hostmux::coordinator::view::HoldView;
use hostmux::coordinator::{Alert, Alerts, Coordinator, Parts, Priority, Refusal, TICK};
use hostmux::machine::simulated::SimulatedMachine;
use hostmux::machine::{Inventory, Machine, MachineError, Reading};
use hostmux::names::{Class, GpuId, Marketplace, REHEARSAL_HOLDER};
use hostmux::service::alerts::Teller;

pub type Gpus = BTreeSet<GpuId>;

/// Numbers that look random and are the same for the same seed.
pub struct Dice(u64);

impl Dice {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    /// A number below `sides`.
    pub fn roll(&mut self, sides: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        usize::try_from((mixed ^ (mixed >> 31)) % sides as u64).expect("a small number")
    }

    /// True one time in `times`, and never if that is 0.
    pub fn once_in(&mut self, times: usize) -> bool {
        times > 0 && self.roll(times) == 0
    }
}

/// A hold that a caller was given.
#[derive(Clone)]
pub struct Held {
    pub id: String,
    pub marketplace: Marketplace,
    pub gpus: Gpus,
    pub disk_gb: u64,
    pub kind: Kind,
    pub class: Class,
}

impl From<&Hold> for Held {
    fn from(hold: &Hold) -> Self {
        Self {
            id: hold.id.clone(),
            marketplace: hold.marketplace.clone(),
            gpus: hold.gpus.clone(),
            disk_gb: hold.disk_gb,
            kind: hold.kind,
            class: hold.class,
        }
    }
}

impl Held {
    fn new(hold: &HoldView, disk_gb: u64) -> Self {
        Self {
            disk_gb,
            id: hold.id.clone(),
            marketplace: hold.marketplace.clone(),
            gpus: hold.gpus.iter().cloned().collect(),
            kind: hold.kind,
            class: hold.class,
        }
    }
}

/// How often a marketplace goes wrong: one time in so many, or never at 0.
#[derive(Clone, Debug, Default)]
pub struct Rates {
    pub health_fails: usize,
    pub look_fails: usize,
    pub block_fails: usize,
    pub unblock_fails: usize,
    /// A look that leaves out one renter or one block.
    pub wrong_look: usize,
    /// The most looks before an accepted block or unblock takes effect.
    pub late: usize,
}

#[derive(Clone, Default)]
struct Look {
    blocked: Gpus,
    rentals: Gpus,
    /// Those among them of which it says that it is this GPU, and with them those of which it said
    /// so a moment ago.
    placed: Gpus,
    still_placed: Gpus,
    /// It says how many of them have a renter, and not which.
    unsaid: Option<usize>,
    /// In use without a renter there.
    busy: Gpus,
    /// The marketplace can rent nothing here.
    is_off: bool,
    /// Something of its blocks is to be settled.
    is_unsettled: bool,
}

impl Look {
    /// Whether nobody new can rent the GPU there.
    fn shows(&self, gpu: &GpuId) -> bool {
        self.blocked.contains(gpu) || self.still_placed.contains(gpu)
    }
}

/// What happened on one marketplace from one look to the next.
#[derive(Default)]
struct Pass {
    begun: bool,
    look: Option<Look>,
    /// Blocks asked for, and those among them that were accepted.
    asked: Gpus,
    accepted: Gpus,
    /// What the last unblock was to keep, and whether it was accepted.
    kept: Option<Gpus>,
    is_kept: bool,
    failed: bool,
}

/// One marketplace, as the observer knows it.
#[derive(Default)]
struct Market {
    rates: Rates,
    late: VecDeque<(usize, bool, Block)>,
    /// A block that failed and is made all the same after so many looks, also
    /// after an unblock that came later.
    stray: Option<(usize, Block)>,
    pass: Pass,
    /// Renters the coordinator was told of, and since when a look misses them.
    seen: BTreeMap<GpuId, Option<Duration>>,
    /// Those among them that a renter only could have.
    unplaced: Gpus,
    /// Those where a look said so for the first time, and when.
    doubted: BTreeMap<GpuId, Duration>,
    /// How many of them it is, if the last look did not say which.
    unsaid: Option<usize>,
    /// The same, and it goes down only with a second look, and since when there is a first one.
    counted: Option<usize>,
    fewer: Option<Duration>,
    /// Held GPUs that are not blocked, with the requests accepted since.
    open: BTreeMap<GpuId, u32>,
    /// Those among them where nobody can say whether the count began anew.
    vague: Gpus,
    /// GPUs that nobody needs, with the unblocks accepted since.
    spare: BTreeMap<GpuId, u32>,
    /// The renters asked to make way, until an unblock was accepted that leaves
    /// them alone.
    to_go: Gpus,
    /// The last call failed.
    is_failing: bool,
    /// The last block failed, so only one that it takes shows it well again.
    has_refused: bool,
    /// Something was wrong at some moment of this step.
    had_trouble: bool,
    /// The GPUs whose block was asked for and not taken back.
    covered: Gpus,
    /// The disk that was asked for and not given back.
    covered_gb: u64,
    /// The GPUs whose block, and the disk that, it accepted and was not asked to
    /// give back since.
    taken: Gpus,
    taken_gb: u64,
    /// The GPUs whose block it did not show, so that a request was refused, and
    /// has not shown since.
    unshown: Gpus,
    /// It was in trouble as a request was refused for another reason, and did
    /// not show a block of that request. Nobody can say which of the two the
    /// host was told of.
    may_be_unshown: bool,
    /// The host was told that it is well again, although nothing showed so but
    /// the request that is being worked on.
    is_claimed: bool,
    /// The host was told that something is wrong here.
    is_told: bool,
    /// And that it stops every request.
    is_stop_told: bool,
}

/// The steps of setup, each with the marketplace that needs it.
pub const STEPS: [(&str, &str); 3] = [
    ("step-a", "cdaq"),
    ("step-b", "second"),
    ("step-c", "watched-1"),
];

/// One step of setup, as the observer knows it.
#[derive(Default)]
struct Kept {
    /// What a look at it finds.
    is_gone: bool,
    is_unclear: bool,
    /// What the looks that could tell said, since one last said that it holds.
    wrong_since: Option<Duration>,
    /// Two looks far enough apart said that it does not hold.
    is_known: bool,
    is_told: bool,
}

#[derive(Default)]
struct Notes {
    kept: [Kept; STEPS.len()],
    dice: Option<Dice>,
    markets: Vec<Market>,
    /// The holds that callers were given.
    holds: Vec<Held>,
    /// The names of all holds that were ever granted.
    names: BTreeSet<String>,
    /// The GPUs of the request that is being worked on.
    requested: Gpus,
    /// Whose request it is. Nothing is blocked there for it.
    requester: Option<Marketplace>,
    /// GPUs of a hold that is being released, or whose refusal may not be on
    /// the disk. Nobody can say whether they are needed.
    doubtful: Gpus,
    /// The GPUs that were granted in a book whose writing failed. The disk may have
    /// that book, so that a restart would find them granted, until one is written.
    /// Only those of a hold that was written down before.
    may_be_granted: Gpus,
    /// The holds in the last book that is sure to be on the disk.
    written: BTreeSet<String>,
    /// The GPUs of the last good reading.
    present: Gpus,
    /// The last look could read them.
    is_read: bool,
    book: Book,
    /// The holds that were granted when a book was last written, or was to be.
    granted: BTreeSet<String>,
    disk_is_full: bool,
    failed_at_release: bool,
    /// The hold that is being released, until the look before that is over.
    leaves: Option<(Held, bool)>,
    /// Whether anyone had a GPU between the two looks of a release.
    was_any_held: bool,
    /// The GPUs that were still to be blocked somewhere then.
    were_needed: Gpus,
    /// The holds that a look did not find blocked everywhere else, and whether
    /// the coordinator must still know of it.
    lost: BTreeMap<String, bool>,
    /// The marketplaces that showed the block of a hold, and whether the coordinator must
    /// know of it.
    shown: BTreeMap<(String, usize), bool>,
    /// The holds of which such a block was gone later, or had a renter on it, and the same.
    broken: BTreeMap<String, bool>,
    save_failed: Option<String>,
    storage_told: Option<String>,
    machine_told: bool,
    double_told: Vec<(GpuId, [Marketplace; 2])>,
    /// The same of a marketplace that does not say which GPUs they are.
    many_told: Vec<(usize, Gpus)>,
    /// The same of those together who do not say which.
    together_told: Vec<(usize, Gpus)>,
    /// The renters on a GPU that is kept for another marketplace: the GPU, for whom, and whose.
    kept_told: Vec<(GpuId, Marketplace, Marketplace)>,
    gone_told: BTreeMap<(GpuId, String), bool>,
    /// The displacements asked for in this step, and why one was wrong.
    displaced: Gpus,
    suspect: Option<String>,
    /// What keeps each command that hangs from ending.
    hanging: Vec<Sender<()>>,
    history: Vec<String>,
    faults: Vec<String>,
}

pub struct Stage {
    pub machine: SimulatedMachine,
    pub clock: ManualClock,
    pub markets: Vec<FakeAdapter>,
    pub gpus: Vec<GpuId>,
    notes: Mutex<Notes>,
    /// In some histories the host has a command for alerts, and it never ends.
    hangs: Mutex<bool>,
}

fn list(gpus: &Gpus) -> String {
    let names = gpus
        .iter()
        .map(|gpu| gpu.as_str().trim_start_matches("GPU-0000000"));
    format!("[{}]", names.collect::<Vec<_>>().join(" "))
}

fn error(call: &str) -> AdapterError {
    AdapterError::Failed(format!("{call} failed"))
}

impl Stage {
    pub fn new(seed: u64, gpus: u32, scopes: &[Scope], rates: Vec<Rates>) -> Self {
        let names = (1..).map(|number| format!("watched-{number}"));
        let markets = names.zip(scopes).map(|(name, scope)| {
            let name = Marketplace::try_from(name.as_str()).expect("a name");
            FakeAdapter::new(name, *scope)
        });
        let machine = SimulatedMachine::with_gpus(gpus);
        let gpus: Vec<GpuId> = (0..gpus as usize).map(|index| machine.gpu(index)).collect();
        let notes = Notes {
            dice: Some(Dice::new(seed ^ 0xD1B5_4A32_D192_ED03)),
            markets: rates
                .into_iter()
                .map(|rates| Market {
                    rates,
                    ..Market::default()
                })
                .collect(),
            present: gpus.iter().cloned().collect(),
            ..Notes::default()
        };
        Self {
            machine,
            clock: ManualClock::default(),
            markets: markets.collect(),
            gpus,
            notes: Mutex::new(notes),
            hangs: Mutex::default(),
        }
    }

    fn notes(&self) -> MutexGuard<'_, Notes> {
        self.notes.lock().expect("the observer does not panic")
    }

    /// The file is gone or damaged while no coordinator runs, and the host begins with what
    /// is left of it. The observer expects no more than that: who was in the file alone is
    /// known to nobody.
    pub fn lose_the_file(&self, dice: &mut Dice) {
        // A person has to say yes, which takes a while.
        self.clock.advance(Duration::from_secs(60));
        let mut notes = self.notes();
        let mut bytes = written(&notes.book);
        let length = dice.roll(bytes.len());
        match dice.roll(3) {
            0 => bytes.clear(),
            1 => bytes.truncate(length),
            // What was not written yet when the power went.
            _ => bytes[length..].fill(0),
        }
        if read_book(&bytes).is_ok() {
            notes.accuse("a coordinator starts with a damaged file".to_owned());
        }
        let mut left = salvage(&bytes);
        let old = &notes.book.holds;
        if !left.book.holds.iter().all(|hold| old.contains(hold)) {
            notes.accuse("a hold is read that nobody had".to_owned());
        }
        let names = ["cdaq", "second", REHEARSAL_HOLDER];
        let names = names.map(|name| Marketplace::try_from(name).expect("a name"));
        let watched = self
            .markets
            .iter()
            .map(|market| market.marketplace().clone());
        let counted = left.count_from(self.clock.now(), names.into_iter().chain(watched));
        counted.expect("the clock is right");
        for hold in &left.book.holds {
            let number = hold.id.rsplit_once('-').and_then(|(_, it)| it.parse().ok());
            if number > left.book.counts.get(&hold.marketplace).copied() {
                notes.accuse("the name of a hold that stays can be given again".to_owned());
            }
        }
        let count = left.book.holds.len();
        notes
            .history
            .push(format!("  the file is lost, and {count} holds are left"));
        notes.book = left.book;
        for index in 0..STEPS.len() {
            notes.kept[index].is_known = notes.book.drifted.contains_key(STEPS[index].0);
        }
    }

    /// Starts a coordinator from the text of what is on the disk.
    pub fn start(self: &Arc<Self>, priority: Priority) -> Arc<Coordinator> {
        let book = {
            let mut notes = self.notes();
            let text = serde_json::to_string(&notes.book).expect("a text");
            let book: Book = serde_json::from_str(&text).expect("a book");
            let now = self.clock.elapsed();
            let holds = book
                .holds
                .iter()
                .filter(|hold| hold.phase == Phase::Granted);
            notes.holds = holds.map(Held::from).collect();
            notes.granted = notes.holds.iter().map(|hold| hold.id.clone()).collect();
            for (market, fake) in notes.markets.iter_mut().zip(&self.markets) {
                let rentals = book.rentals.iter();
                market.seen = rentals
                    .filter(|rental| rental.marketplace == *fake.marketplace())
                    .map(|rental| (rental.gpu.clone(), rental.missed.then_some(now)))
                    .collect();
                market.open.clear();
                market.spare.clear();
                market.is_told = false;
                market.is_failing = false;
                market.has_refused = false;
                market.unshown.clear();
                market.may_be_unshown = false;
                market.doubted.clear();
                (market.unsaid, market.counted, market.fewer) = (None, None, None);
            }
            if notes.save_failed.is_some() {
                // What was noted last may not be on the disk.
                for (fake, market) in self.markets.iter().zip(&mut notes.markets) {
                    let own = book.rentals.iter();
                    let own = own.filter(|it| it.marketplace == *fake.marketplace());
                    let unplaced = own.filter(|it| it.unplaced).map(|it| it.gpu.clone());
                    market.unplaced = unplaced.collect();
                }
                notes.lost.values_mut().for_each(|is_sure| *is_sure = false);
                notes
                    .shown
                    .values_mut()
                    .for_each(|is_sure| *is_sure = false);
                notes
                    .broken
                    .values_mut()
                    .for_each(|is_sure| *is_sure = false);
            }
            notes.doubtful.clear();
            notes.may_be_granted.clear();
            notes.requested.clear();
            notes.written = notes.granted.clone();
            notes.present = self.gpus.iter().cloned().collect();
            notes.storage_told = None;
            notes.machine_told = false;
            notes.double_told.clear();
            notes.many_told.clear();
            notes.together_told.clear();
            notes.kept_told.clear();
            notes.gone_told.clear();
            let is_saved = notes.save_failed.is_none();
            let mut has_forgotten = false;
            for (kept, (step, _)) in notes.kept.iter_mut().zip(STEPS) {
                let is_written = book.drifted.contains_key(step);
                has_forgotten |= is_saved && kept.is_known != is_written;
                kept.is_known = is_written;
                kept.is_told = false;
                kept.wrong_since = None;
            }
            if has_forgotten {
                notes.accuse("a restart does not know what drifted".to_owned());
            }
            book
        };
        let alerts: Arc<dyn Alerts> = match *self.hangs.lock().unwrap() {
            false => Arc::new(On(self.clone())),
            true => {
                let (keep, waits) = channel::<()>();
                // It ends when the history does.
                self.notes().hanging.push(keep);
                let runs = move |_: &_| {
                    let _ = waits.recv();
                    Ok(())
                };
                let teller = Teller::with(Box::new(runs), 2, |_| {}).expect("a thread");
                Arc::new(Both(On(self.clone()), teller))
            }
        };
        let adapters = 0..self.markets.len();
        let name = |name| Marketplace::try_from(name).expect("a name");
        let parts = Parts {
            machine: Arc::new(On(self.clone())),
            adapters: adapters
                .map(|index| Arc::new(Door(self.clone(), index)) as Arc<_>)
                .collect(),
            cooperating: vec![name("cdaq"), name("second")],
            clock: Arc::new(On(self.clone())),
            storage: Box::new(On(self.clone())),
            alerts,
            priority,
            checks: self.checks(),
            settings_digest: None,
        };
        Arc::new(Coordinator::start(parts, book))
    }

    /// From the next start on, the host's command for alerts never ends.
    pub fn set_hanging(&self) {
        *self.hangs.lock().unwrap() = true;
    }

    fn checks(self: &Arc<Self>) -> Vec<Check> {
        let checks = STEPS.iter().enumerate().map(|(index, (step, serves))| {
            let stage = Arc::downgrade(self);
            Check {
                step: (*step).to_owned(),
                says: "A step".to_owned(),
                serves: [Marketplace::try_from(*serves).expect("a name")].into(),
                fix: "hostmux repair".to_owned(),
                probe: Box::new(move || match stage.upgrade() {
                    Some(stage) => stage.look_at_step(index),
                    None => Finding::Holds,
                }),
            }
        });
        checks.collect()
    }

    /// One look of the coordinator's at a step, and what is to be made of it.
    fn look_at_step(&self, index: usize) -> Finding {
        let now = self.clock.elapsed();
        let mut notes = self.notes();
        let kept = &mut notes.kept[index];
        if kept.is_unclear {
            return Finding::Unclear("it cannot be read".to_owned());
        }
        if !kept.is_gone {
            kept.wrong_since = None;
            return Finding::Holds;
        }
        let since = *kept.wrong_since.get_or_insert(now);
        kept.is_known |= now >= since + SURE;
        Finding::Drifted("it is gone".to_owned())
    }

    /// Something undoes a step, or puts it right, or it cannot be looked at.
    pub fn change_step(&self, index: usize, is_gone: bool, is_unclear: bool) {
        let mut notes = self.notes();
        let kept = &mut notes.kept[index];
        (kept.is_gone, kept.is_unclear) = (is_gone, is_unclear);
        let step = STEPS[index].0;
        notes
            .history
            .push(format!("  {step}: gone {is_gone}, unclear {is_unclear}"));
    }

    /// Judges what the coordinator made of the looks.
    pub fn judge_steps(&self, coordinator: &Coordinator) {
        let report = coordinator.report();
        let mut notes = self.notes();
        let mut faults = Vec::new();
        for (kept, (step, _)) in notes.kept.iter_mut().zip(STEPS) {
            let is_shown = report.repairs.iter().any(|it| it.step == step);
            if !kept.is_gone && !kept.is_unclear {
                kept.is_known = false;
            }
            if is_shown != kept.is_known {
                faults.push(format!(
                    "a step is taken wrongly: {step}, drifted {is_shown}"
                ));
            }
            // One that cannot be looked at since a restart is told of once it can.
            if kept.is_known && !kept.is_told && !kept.is_unclear {
                faults.push(format!("the host is not told of a step: {step}"));
            }
            if !kept.is_known && kept.is_told {
                faults.push(format!("the host is not told that a step holds: {step}"));
            }
            let is_unclear = report.unclear.iter().any(|it| it.step == step);
            if is_unclear != kept.is_unclear {
                faults.push(format!("a step is wrongly called unclear: {step}"));
            }
        }
        for fault in faults {
            notes.accuse(fault);
        }
    }

    /// Judges the answer to a request of this holder's. A rehearsal has none.
    pub fn judge_repair(&self, holder: Option<&Marketplace>, refusal: Option<Refusal>) {
        let mut notes = self.notes();
        let steps = notes.kept.iter().zip(STEPS);
        let mut stops = steps.filter(|(kept, (_, serves))| {
            let is_watched = serves.starts_with("watched");
            kept.is_known && (is_watched || holder.is_some_and(|it| it.as_str() == *serves))
        });
        let is_stopped = stops.next().is_some();
        if refusal.is_none() && is_stopped {
            notes.accuse("a hold is granted that depends on a step that is gone".to_owned());
        }
        if refusal == Some(Refusal::NeedsRepair) && !is_stopped {
            notes.accuse("a hold is refused for a step that it does not need".to_owned());
        }
    }

    pub fn write(&self, line: String) {
        self.notes().history.push(line);
    }

    pub fn accuse(&self, fault: String) {
        self.notes().accuse(fault);
    }

    /// What was held against the coordinator, and all that happened.
    pub fn verdict(&self) -> (Vec<String>, Vec<String>) {
        let mut notes = self.notes();
        (
            std::mem::take(&mut notes.faults),
            std::mem::take(&mut notes.history),
        )
    }

    pub fn holds(&self) -> Vec<Held> {
        self.notes().holds.clone()
    }

    // What happens to the marketplaces, the machine and the disk.

    /// A renter asks. If they get a GPU that someone else has, the coordinator
    /// must at least have asked for its block, and not have taken it back.
    pub fn rent(&self, index: usize, gpu: &GpuId, class: Class) {
        let mut notes = self.notes();
        let is_off = self.markets[index].is_off_market();
        if is_off || !self.machine_has(gpu) || !self.markets[index].rent(gpu, class) {
            return;
        }
        notes.history.push(format!(
            "  {} rents {} ({class:?})",
            self.name(index),
            gpu.as_str()
        ));
        // Nothing can be asked for a GPU while a renter of its own is seen there.
        let market = &notes.markets[index];
        let is_own = matches!(market.seen.get(gpu), Some(None)) && !market.unplaced.contains(gpu);
        if self.is_held(&notes, index, gpu) && !market.covered.contains(gpu) && !is_own {
            notes.accuse(format!("a second renter got in: {}", gpu.as_str()));
        }
    }

    pub fn lose_block(&self, index: usize, gpus: &Gpus) {
        let market = &self.markets[index];
        let keep = market.blocked().difference(gpus).cloned().collect::<Gpus>();
        market.lose_blocks();
        market.make_blocks(&keep);
    }

    fn machine_has(&self, gpu: &GpuId) -> bool {
        self.machine.has(gpu)
    }

    pub fn set_rates(&self, change: impl Fn(&mut Rates)) {
        for market in &mut self.notes().markets {
            change(&mut market.rates);
        }
    }

    pub fn set_disk_full(&self, is_full: bool) {
        self.notes().disk_is_full = is_full;
    }

    /// Everything that is on its way arrives.
    pub fn arrive(&self) {
        let mut notes = self.notes();
        for index in 0..self.markets.len() {
            self.land(&mut notes, index, true);
        }
    }

    fn name(&self, index: usize) -> &str {
        self.markets[index].marketplace().as_str()
    }

    fn land(&self, notes: &mut Notes, index: usize, all: bool) {
        let (fake, market) = (&self.markets[index], &mut notes.markets[index]);
        for (looks, ..) in &mut market.late {
            *looks = if all { 0 } else { looks.saturating_sub(1) };
        }
        if let Some((looks, block)) = market.stray.take() {
            match all || looks <= 1 {
                true => {
                    // It was given up long ago, so whom it pauses nobody knows.
                    let _ = fake.block(&block);
                    fake.unsettle();
                }
                false => market.stray = Some((looks - 1, block)),
            }
        }
        while market.late.front().is_some_and(|(looks, ..)| *looks == 0) {
            let (_, is_block, block) = market.late.pop_front().expect("one is there");
            let _ = match is_block {
                true => fake.block(&block),
                false => fake.unblock(&block),
            };
        }
    }

    // Who has what, as far as the coordinator was told.

    /// Whether someone other than this marketplace has the GPU.
    fn is_held(&self, notes: &Notes, index: usize, gpu: &GpuId) -> bool {
        let own = self.markets[index].marketplace();
        let mut holds = notes.holds.iter();
        let mut others = notes.markets.iter().enumerate();
        holds.any(|hold| hold.marketplace != *own && hold.gpus.contains(gpu))
            || others.any(|(other, market)| other != index && market.seen.contains_key(gpu))
    }

    /// The GPUs of the request that is being worked on, as far as they need a block there.
    fn requested(&self, notes: &Notes, index: usize) -> Gpus {
        match &notes.requester {
            Some(own) if own == self.markets[index].marketplace() => Gpus::new(),
            _ => notes.requested.clone(),
        }
    }

    /// The holds that stand, also one that is about to be released.
    fn standing(notes: &Notes) -> impl Iterator<Item = &Held> {
        let leaves = notes.leaves.iter().map(|(hold, _)| hold);
        notes.holds.iter().chain(leaves)
    }

    /// Whether a renter is alone on a GPU that is kept for another marketplace.
    fn is_on_a_kept_one(
        &self,
        notes: &Notes,
        gpu: &GpuId,
        keeper: &Marketplace,
        renter: &Marketplace,
    ) -> bool {
        let is_kept = |hold: &Held| {
            hold.kind == Kind::Standing && hold.marketplace == *keeper && hold.gpus.contains(gpu)
        };
        keeper != renter
            && Self::standing(notes).any(is_kept)
            && !self.surely_has(notes, keeper, gpu)
            && self.surely_has(notes, renter, gpu)
    }

    /// Whether a renter of this marketplace could have the GPU, as far as was seen.
    fn may_have(&self, notes: &Notes, who: &Marketplace, gpu: &GpuId) -> bool {
        let mut markets = self.markets.iter().zip(&notes.markets);
        markets.any(|(fake, market)| fake.marketplace() == who && market.seen.contains_key(gpu))
    }

    /// Whether a renter or a rehearsal of this marketplace has the GPU, as far as is known, and it
    /// is not only kept for it.
    fn surely_has(&self, notes: &Notes, who: &Marketplace, gpu: &GpuId) -> bool {
        let mut holds = Self::standing(notes);
        let mut markets = self.markets.iter().zip(&notes.markets);
        let is_placed = |it: &Market| it.seen.contains_key(gpu) && !it.unplaced.contains(gpu);
        holds.any(|it| it.kind != Kind::Standing && it.marketplace == *who && it.gpus.contains(gpu))
            || markets.any(|(fake, market)| fake.marketplace() == who && is_placed(market))
    }

    /// The same, and the last look showed it.
    fn is_shown_to_have(&self, notes: &Notes, who: &Marketplace, gpu: &GpuId) -> bool {
        let mut holds = Self::standing(notes);
        let mut markets = self.markets.iter().zip(&notes.markets);
        let is_placed = |it: &Market| {
            matches!(it.seen.get(gpu), Some(None))
                && !it.unplaced.contains(gpu)
                && !it.doubted.contains_key(gpu)
        };
        holds.any(|it| it.kind != Kind::Standing && it.marketplace == *who && it.gpus.contains(gpu))
            || markets.any(|(fake, market)| fake.marketplace() == who && is_placed(market))
    }

    /// Whether a marketplace has more renters than others leave GPUs, by what is shown now.
    fn has_too_many(&self, notes: &Notes, index: usize) -> bool {
        let market = &notes.markets[index];
        let is_unsure = |gpu: &GpuId| matches!(market.seen.get(gpu), Some(None));
        let shown = self.others(notes, index, Self::is_shown_to_have).len();
        let is_many = |count| count + shown > self.gpus.len();
        market.unplaced.iter().any(is_unsure) && market.unsaid.is_some_and(is_many)
    }

    /// Whether all those who do not say which have more renters together than the rest leaves GPUs.
    /// The answer is the last of them, and every GPU that it could be. `is_shown` goes by the last
    /// looks alone, and otherwise by what is not disproved yet.
    fn too_many_together(&self, notes: &Notes, is_shown: bool) -> Option<(usize, Gpus)> {
        let markets = notes.markets.iter().enumerate();
        let silent = markets.filter_map(|(index, market)| {
            let is_there = |gpu: &GpuId| !is_shown || matches!(market.seen.get(gpu), Some(None));
            let count = if is_shown {
                market.unsaid
            } else {
                market.counted
            };
            let has_some = market.unplaced.iter().any(is_there);
            count.filter(|_| has_some).map(|count| (index, count))
        });
        let silent: Vec<(usize, usize)> = silent.collect();
        let (last, _) = silent.last().filter(|_| silent.len() > 1)?;
        let has = if is_shown {
            Self::is_shown_to_have
        } else {
            Self::surely_has
        };
        let holders = Self::standing(notes).map(|hold| hold.marketplace.clone());
        let names = self.markets.iter().map(|it| it.marketplace().clone());
        let is_silent = |name: &Marketplace| {
            let mut silent = silent.iter();
            silent.any(|(index, _)| self.markets[*index].marketplace() == name)
        };
        let rest: BTreeSet<Marketplace> = holders
            .chain(names)
            .filter(|name| !is_silent(name))
            .collect();
        let is_had = |gpu: &&GpuId| rest.iter().any(|who| has(self, notes, who, gpu));
        let had = self.gpus.iter().filter(is_had).count();
        let count: usize = silent.iter().map(|(_, count)| count).sum();
        let could_be = silent
            .iter()
            .flat_map(|(index, _)| notes.markets[*index].seen.keys());
        (count + had > self.gpus.len()).then(|| (*last, could_be.cloned().collect()))
    }

    /// Accuses the coordinator if it knows of a double booking and did not tell the host.
    fn judge_what_was_told(&self, notes: &mut Notes) {
        let mut faults = Vec::new();
        for (index, market) in notes.markets.iter().enumerate() {
            if market.pass.look.is_none() {
                continue;
            }
            let own = self.markets[index].marketplace();
            for gpu in &self.gpus {
                let has = |who: &Marketplace| self.is_shown_to_have(notes, who, gpu);
                let is_told = |who: &Marketplace| {
                    let mut told = notes.double_told.iter();
                    told.any(|(at, pair)| at == gpu && pair.contains(own) && pair.contains(who))
                };
                let others = self.names(notes, index);
                let mut others = others.iter().filter(|who| has(who) && !is_told(who));
                if let (true, Some(who)) = (has(own), others.next()) {
                    faults.push(format!(
                        "nobody is told of a double booking: {own}, {who} on {gpu}"
                    ));
                }
            }
            let is_told = notes.many_told.iter().any(|(at, _)| *at == index);
            if self.has_too_many(notes, index) && !is_told {
                faults.push(format!("nobody is told of too many renters: {own}"));
            }
        }
        let have_looked = notes.markets.iter().all(|it| it.pass.look.is_some());
        if let Some(together) = self.too_many_together(notes, true).filter(|_| have_looked) {
            if !notes.together_told.contains(&together) {
                faults.push("nobody is told of too many renters on two together".to_owned());
            }
        }
        faults.into_iter().for_each(|fault| notes.accuse(fault));
    }

    /// The GPUs that somebody beside this marketplace surely has.
    fn others_on(&self, notes: &Notes, index: usize) -> Gpus {
        self.others(notes, index, Self::surely_has)
    }

    fn others(
        &self,
        notes: &Notes,
        index: usize,
        has: fn(&Self, &Notes, &Marketplace, &GpuId) -> bool,
    ) -> Gpus {
        let others = self.names(notes, index);
        let is_had = |gpu: &&GpuId| others.iter().any(|who| has(self, notes, who, gpu));
        self.gpus.iter().filter(is_had).cloned().collect()
    }

    /// Every other marketplace that has something here.
    fn names(&self, notes: &Notes, index: usize) -> BTreeSet<Marketplace> {
        let own = self.markets[index].marketplace();
        let holders = Self::standing(notes).map(|hold| hold.marketplace.clone());
        let names = self.markets.iter().map(|it| it.marketplace().clone());
        holders.chain(names).filter(|it| it != own).collect()
    }

    /// The same of a renter who was seen, or was granted it.
    fn has_renter(&self, notes: &Notes, who: &Marketplace, gpu: &GpuId) -> bool {
        let mut holds = Self::standing(notes);
        let mut markets = self.markets.iter().zip(&notes.markets);
        let is_seen = |market: &Market| matches!(market.seen.get(gpu), Some(None));
        holds.any(|it| it.kind == Kind::Renter && it.marketplace == *who && it.gpus.contains(gpu))
            || markets.any(|(fake, market)| fake.marketplace() == who && is_seen(market))
    }

    /// The held GPUs that the last look of this marketplace left out.
    fn missing(&self, notes: &Notes, index: usize) -> Gpus {
        let market = &notes.markets[index];
        let Some(look) = &market.pass.look else {
            return Gpus::new();
        };
        if look.is_off {
            // It has nothing that a renter could take.
            return Gpus::new();
        }
        let is_missing = |gpu: &&GpuId| {
            let is_own =
                matches!(market.seen.get(*gpu), Some(None)) && !market.unplaced.contains(*gpu);
            !look.blocked.contains(*gpu) && !is_own && self.is_held(notes, index, gpu)
        };
        self.gpus.iter().filter(is_missing).cloned().collect()
    }

    // The judgement.

    /// Judges each new grant as it is written down, before anything is asked for
    /// after it.
    fn judge_the_grants(&self, notes: &mut Notes, book: &Book) {
        let holds = book.holds.iter();
        let granted: Vec<&Hold> = holds.filter(|hold| hold.phase == Phase::Granted).collect();
        let ids = granted.iter().map(|hold| hold.id.clone()).collect();
        let before = std::mem::replace(&mut notes.granted, ids);
        for hold in granted.iter().filter(|hold| !before.contains(&hold.id)) {
            for (index, fake) in self.markets.iter().enumerate() {
                if *fake.marketplace() == hold.marketplace {
                    continue;
                }
                let others = granted
                    .iter()
                    .filter(|other| other.marketplace != *fake.marketplace());
                let disk_gb = others.map(|other| other.disk_gb).sum::<u64>();
                let market = &notes.markets[index];
                let (has_gpus, taken_gb) = (hold.gpus.is_subset(&market.taken), market.taken_gb);
                let name = self.name(index);
                if !has_gpus {
                    notes.accuse(format!("a grant on a block that was not asked for: {name}"));
                }
                if taken_gb < disk_gb {
                    notes.accuse(format!(
                        "a grant on a disk that was not asked for: {taken_gb} of {disk_gb} GB on {name}"
                    ));
                }
            }
        }
    }

    /// Judges what was done since the last look.
    fn end_pass(&self, notes: &mut Notes) {
        for index in 0..self.markets.len() {
            let pass = &notes.markets[index].pass;
            if let Some(look) = &pass.look {
                if look.is_unsettled && pass.kept.is_none() && notes.is_read {
                    let name = self.name(index);
                    notes.accuse(format!("nothing settles what is in doubt on {name}"));
                }
                self.judge_blocks(notes, index);
            }
            let held = |gpu: &&GpuId| self.is_held(notes, index, gpu);
            let held: Gpus = self.gpus.iter().filter(held).cloned().collect();
            let (in_doubt, requested) = (&notes.doubtful, &self.requested(notes, index));
            let is_open = |gpu: &GpuId| {
                let is_needed =
                    held.contains(gpu) || in_doubt.contains(gpu) || requested.contains(gpu);
                is_needed && notes.present.contains(gpu)
            };
            notes.markets[index].open.retain(|gpu, _| is_open(gpu));
            let market = &mut notes.markets[index];
            // Only a doubt keeps the count, so it may have begun anew.
            let in_doubt = market.open.keys().filter(|gpu| !held.contains(*gpu));
            market.vague.extend(in_doubt.cloned());
            market.vague.retain(|gpu| market.open.contains_key(gpu));
        }
        let double: Vec<_> = std::mem::take(&mut notes.double_told);
        notes.double_told = double
            .into_iter()
            .filter(|(gpu, pair)| pair.iter().all(|who| self.surely_has(notes, who, gpu)))
            .collect();
        // A hold that was released after the look takes nothing back that was told by it.
        self.judge_what_was_told(notes);
        let many: Vec<_> = std::mem::take(&mut notes.many_told);
        notes.many_told = many
            .into_iter()
            .filter(|(index, gpus)| {
                let others = self.others_on(notes, *index);
                let market = &notes.markets[*index];
                let is_many = |count| count + others.len() > self.gpus.len();
                // A look that says fewer counts from the next one on.
                let is_kept = market.fewer.is_some() || market.unsaid.is_some_and(is_many);
                is_kept && !market.unplaced.is_empty() && others == *gpus
            })
            .collect();
        let together = self.too_many_together(notes, false);
        notes
            .together_told
            .retain(|told| together.as_ref() == Some(told));
        let kept: Vec<_> = std::mem::take(&mut notes.kept_told);
        notes.kept_told = kept
            .into_iter()
            .filter(|(gpu, keeper, renter)| self.is_on_a_kept_one(notes, gpu, keeper, renter))
            .collect();
        let gone = std::mem::take(&mut notes.gone_told);
        for ((gpu, who), stops) in gone {
            let is_held = notes.holds.iter().any(|hold| hold.id == who)
                || Marketplace::try_from(who.as_str())
                    .is_ok_and(|market| self.may_have(notes, &market, &gpu));
            if is_held && !notes.present.contains(&gpu) {
                // Once it is blocked again, it can come to stop requests anew.
                let mut markets = 0..self.markets.len();
                let stops = stops && markets.any(|index| self.missing(notes, index).contains(&gpu));
                notes.gone_told.insert((gpu, who), stops);
            }
        }
        for market in &mut notes.markets {
            if market.pass.begun {
                market.pass = Pass::default();
            }
        }
    }

    fn judge_blocks(&self, notes: &mut Notes, index: usize) {
        let missing = self.missing(notes, index);
        let requested = self.requested(notes, index);
        let is_any_held =
            !requested.is_empty() || self.gpus.iter().any(|gpu| self.is_held(notes, index, gpu));
        let is_whole = self.markets[index].scope() == Scope::Machine;
        let name = self.name(index);
        let leaving = self.markets[index].leaving();
        for gpu in &self.gpus {
            let is_needed = self.is_held(notes, index, gpu)
                || requested.contains(gpu)
                || (is_whole && is_any_held);
            // It is not judged now, and what was asked for still counts.
            let is_doubtful = notes.doubtful.contains(gpu)
                || requested.contains(gpu)
                || (is_whole && !notes.doubtful.is_empty());
            let is_requested = requested.contains(gpu);
            let is_present = notes.present.contains(gpu);
            let market = &mut notes.markets[index];
            let look = market.pass.look.as_ref().expect("it was read");
            let is_blocked = look.blocked.contains(gpu);
            // It has no block that could stay.
            let is_off = look.is_off;
            let is_own = look.rentals.contains(gpu) && !market.unplaced.contains(gpu);
            let mut fault = None;
            // No report shows that a renter was asked to go, so one accepted
            // unblock is all that can be expected.
            let is_left = market.to_go.contains(gpu) && leaving.contains(gpu) && is_own;
            if is_left && market.pass.kept.is_none() && !requested.contains(gpu) {
                fault = Some(format!(
                    "a renter is left to be displaced: {}",
                    gpu.as_str()
                ));
            }
            if missing.contains(gpu) && is_present {
                let asked = market.open.entry(gpu.clone()).or_default();
                if *asked < 4 && !market.pass.asked.contains(gpu) {
                    let gpu = gpu.as_str();
                    fault = Some(format!(
                        "a held GPU is not asked for: {gpu} on {name}, after {asked} requests"
                    ));
                }
                *asked += u32::from(market.pass.accepted.contains(gpu));
                if *asked >= 3 && !market.is_told && !market.vague.contains(gpu) {
                    let gpu = gpu.as_str();
                    fault = Some(format!("the host is not told of a missing block: {gpu}"));
                }
            } else if is_off && market.pass.accepted.contains(gpu) {
                // The coordinator goes by what it knew before this look, so it
                // may have found the block missing.
                *market.open.entry(gpu.clone()).or_default() += 1;
                market.vague.insert(gpu.clone());
            } else if !is_doubtful || is_blocked || is_own {
                market.open.remove(gpu);
            } else if is_requested || market.open.contains_key(gpu) {
                // What a request asked for counts if a renter then has the GPU.
                let asked = market.open.entry(gpu.clone()).or_default();
                market.vague.insert(gpu.clone());
                *asked += u32::from(market.pass.accepted.contains(gpu));
            }
            if is_needed {
                market.spare.remove(gpu);
            } else {
                let freed = market.spare.entry(gpu.clone()).or_default();
                let kept = market.pass.kept.as_ref();
                let is_freed = kept.is_some_and(|kept| !kept.contains(gpu));
                if is_blocked && !is_off && *freed < 2 && !is_freed && !is_doubtful {
                    fault = Some(format!("a block stays: {} on {name}", gpu.as_str()));
                }
                *freed += u32::from(is_freed && market.pass.is_kept);
            }
            if let Some(fault) = fault {
                notes.accuse(fault);
            }
        }
    }

    /// One step of the history begins.
    pub fn begin(&self, what: String) {
        let mut notes = self.notes();
        notes.history.push(what);
        notes.displaced.clear();
        notes.suspect = None;
        for market in &mut notes.markets {
            market.had_trouble = false;
        }
    }

    /// The step is over.
    pub fn end(&self) {
        let mut notes = self.notes();
        self.end_pass(&mut notes);
        for index in 0..self.markets.len() {
            if std::mem::take(&mut notes.markets[index].is_claimed) {
                let name = self.name(index);
                notes.accuse(format!("well again without a sign of it: {name}"));
            }
        }
    }

    /// A request for these GPUs begins.
    pub fn asks(&self, holder: Option<&Marketplace>, gpus: &Gpus) {
        let mut notes = self.notes();
        notes.requested = gpus.clone();
        notes.requester = holder.cloned();
    }

    pub fn granted(&self, hold: &HoldView, disk_gb: u64) {
        let hold = Held::new(hold, disk_gb);
        let mut notes = self.notes();
        if !notes.names.insert(hold.id.clone()) {
            notes.accuse(format!(
                "a hold has the name of an earlier one: {}",
                hold.id
            ));
        }
        for index in 0..self.markets.len() {
            let look = notes.markets[index].pass.look.as_ref();
            // A GPU that is kept for the marketplace of the renter on it is in use by them.
            let is_strange = |gpu: &&GpuId| {
                hold.kind != Kind::Standing || !self.has_renter(&notes, &hold.marketplace, gpu)
            };
            let strange: Gpus = hold.gpus.iter().filter(is_strange).cloned().collect();
            if look.is_some_and(|look| !look.busy.is_disjoint(&strange)) {
                notes.accuse("a grant of a GPU that is in use".to_owned());
            }
            let look = notes.markets[index].pass.look.as_ref();
            let is_own = *self.markets[index].marketplace() == hold.marketplace;
            if !is_own && look.is_some_and(|look| look.is_unsettled) {
                notes.accuse("a grant while something is unsettled".to_owned());
            }
            if *self.markets[index].marketplace() == hold.marketplace {
                continue;
            }
            let pass = &notes.markets[index].pass;
            let is_good = pass.look.as_ref().is_some_and(|look| {
                hold.gpus.is_subset(&look.blocked) && hold.gpus.is_disjoint(&look.rentals)
            });
            if !is_good {
                let name = self.name(index);
                notes.accuse(format!("a grant without a confirmed block: on {name}"));
            }
            let own = self.markets[index].marketplace();
            let others = notes.holds.iter().filter(|other| other.marketplace != *own);
            let needed = disk_gb + others.map(|other| other.disk_gb).sum::<u64>();
            let covered = notes.markets[index].covered_gb;
            if covered < needed {
                let name = self.name(index);
                notes.accuse(format!(
                    "a grant without its disk: {covered} of {needed} GB on {name}"
                ));
            }
            let look = notes.markets[index].pass.look.as_ref();
            if look.is_some_and(|look| !look.is_off) {
                notes.shown.insert((hold.id.clone(), index), true);
            }
            notes.markets[index].unshown.clear();
            notes.markets[index].is_claimed = false;
        }
        let is_double = notes.holds.iter().any(|other| {
            // One of the two may be there for the other, of the same marketplace.
            let is_kept = |kept: &Held, by: &Held| {
                kept.kind == Kind::Standing
                    && by.kind == Kind::Renter
                    && kept.marketplace == by.marketplace
            };
            !other.gpus.is_disjoint(&hold.gpus) && !is_kept(other, &hold) && !is_kept(&hold, other)
        });
        if is_double {
            notes.accuse("a GPU was granted twice".to_owned());
        }
        notes.requested.clear();
        notes.holds.push(hold);
    }

    /// The request was refused. If the refusal could not be written down,
    /// nobody can say whether its GPUs are needed.
    pub fn refused(&self, gpus: &Gpus, refusal: Refusal) {
        let mut notes = self.notes();
        notes.requested.clear();
        for index in 0..self.markets.len() {
            // Its own GPUs are only blocked there for another one's renter.
            let is_own = notes.requester.as_ref() == Some(self.markets[index].marketplace());
            let is_needed = |gpu: &&GpuId| !is_own || self.is_held(&notes, index, gpu);
            let needed: Gpus = gpus.iter().filter(is_needed).cloned().collect();
            let market = &mut notes.markets[index];
            let Some(look) = &market.pass.look else {
                continue;
            };
            let not_shown = needed.iter().filter(|gpu| !look.shows(gpu)).cloned();
            let not_shown: Gpus = not_shown.collect();
            if refusal == Refusal::BlockUnconfirmed && !not_shown.is_empty() {
                let is_told = market.is_told;
                market.unshown.extend(not_shown);
                if !is_told {
                    let name = self.name(index);
                    notes.accuse(format!("the host is not told of a refusal: {name}"));
                }
            } else if !not_shown.is_empty() {
                market.may_be_unshown |= market.is_told;
            }
        }
        let is_written = refusal != Refusal::StorageFailed;
        if !is_written && notes.save_failed.is_some() {
            notes.doubtful.extend(gpus.iter().cloned());
        }
        if let Some(why) = notes.suspect.take() {
            notes.accuse(why);
        }
    }

    /// The hold is about to be released. It is put back if that fails.
    pub fn takes_back(&self, id: &str) -> Option<Held> {
        let mut notes = self.notes();
        let at = notes.holds.iter().position(|hold| hold.id == id)?;
        let hold = notes.holds.remove(at);
        notes.doubtful.extend(hold.gpus.iter().cloned());
        notes.leaves = Some((hold.clone(), false));
        Some(hold)
    }

    pub fn released(&self, hold: Held, is_done: bool) {
        let mut notes = self.notes();
        notes.leaves = None;
        for gpu in &hold.gpus {
            notes.doubtful.remove(gpu);
        }
        if !is_done {
            notes.holds.push(hold);
        }
    }

    /// Notes whether a release has marked sharing as failed, and answers what
    /// was noted before.
    pub fn set_failed_at_release(&self, is_failed: bool) -> bool {
        std::mem::replace(&mut self.notes().failed_at_release, is_failed)
    }

    /// Whether a marketplace that was read still shows the block of the GPU, or has
    /// nothing to give back.
    pub fn is_still_shown(&self, gpu: &GpuId) -> bool {
        let notes = self.notes();
        let mut markets = notes.markets.iter();
        markets.any(|market| {
            let look = market.pass.look.as_ref();
            look.is_some_and(|look| look.is_off || look.blocked.contains(gpu))
        })
    }

    /// Whether the last look found all these GPUs on the machine.
    pub fn has_all(&self, gpus: &Gpus) -> bool {
        let notes = self.notes();
        notes.is_read && gpus.is_subset(&notes.present)
    }

    /// Whether every marketplace was read at the last look.
    pub fn is_all_read(&self) -> bool {
        let notes = self.notes();
        let mut markets = notes.markets.iter();
        markets.all(|market| market.pass.look.is_some())
    }

    /// Whether a marketplace had nothing to give back at the last look.
    pub fn is_any_off(&self) -> bool {
        let notes = self.notes();
        let mut looks = notes.markets.iter().filter_map(|it| it.pass.look.as_ref());
        looks.any(|look| look.is_off)
    }

    /// Whether a look did not find the hold blocked everywhere else, and
    /// whether the coordinator must know of it.
    pub fn has_lost_a_block(&self, id: &str) -> Option<bool> {
        self.notes().lost.get(id).copied()
    }

    /// Whether a block of the hold was gone, or had a renter on it, after its marketplace
    /// had shown it, and whether the coordinator must know of it.
    pub fn has_broken_a_block(&self, id: &str) -> Option<bool> {
        self.notes().broken.get(id).copied()
    }

    /// Whether one of these GPUs was still to be blocked somewhere when the hold
    /// was given back.
    pub fn was_needed(&self, gpus: &Gpus) -> bool {
        !self.notes().were_needed.is_disjoint(gpus)
    }

    /// Whether anyone else still had a GPU when the hold was given back.
    pub fn was_any_held(&self) -> bool {
        self.notes().was_any_held
    }

    /// Whether nobody has the GPU, in truth.
    pub fn is_free(&self, gpu: &GpuId) -> bool {
        let mut markets = self.markets.iter();
        let mut holds = self.holds().into_iter();
        !holds.any(|hold| hold.gpus.contains(gpu))
            && markets.all(|market| {
                let (rentals, somewhere, _) = market.say(market.rentals(), Gpus::new());
                !rentals.contains_key(gpu) && somewhere.is_none()
            })
    }

    /// Nothing has gone wrong for a while: blocks are what they should be, and
    /// the host was told that all is well.
    pub fn judge_the_end(&self) {
        let mut notes = self.notes();
        for index in 0..self.markets.len() {
            let fake = &self.markets[index];
            let own: Gpus = fake.rentals().into_keys().collect();
            let held = |gpu: &&GpuId| self.is_held(&notes, index, gpu);
            let mut needed: Gpus = self.gpus.iter().filter(held).cloned().collect();
            if fake.scope() == Scope::Machine && !needed.is_empty() {
                needed = self.gpus.iter().cloned().collect();
            }
            let is_wrong = &fake.blocked() - &own != &needed - &own;
            let name = self.name(index);
            if is_wrong {
                let (has, needs) = (list(&fake.blocked()), list(&needed));
                notes.accuse(format!(
                    "wrong blocks at the end: {name} {has}, not {needs}"
                ));
            }
            // Once a block is lost by hand, a new renter can get in where one is
            // paused, and no report shows that.
            let paused = &fake.paused() - &own;
            let held = |gpu: &GpuId| self.is_held(&notes, index, gpu);
            if !fake.leaving().is_empty() || !paused.iter().all(held) {
                notes.accuse(format!("a renter is paused for nobody: on {name}"));
            }
            // Nothing asked of it since says that it is well again.
            let market = &notes.markets[index];
            let is_unshown =
                !market.unshown.is_empty() || market.may_be_unshown || market.has_refused;
            if market.is_told && !is_unshown {
                notes.accuse(format!("no recovery was told: {name}"));
            }
        }
    }
}

impl Notes {
    fn accuse(&mut self, fault: String) {
        self.history.push(format!("  !!! {fault}"));
        self.faults.push(fault);
    }

    fn once_in(&mut self, times: usize) -> bool {
        self.dice.as_mut().expect("dice").once_in(times)
    }

    fn roll(&mut self, sides: usize) -> usize {
        self.dice.as_mut().expect("dice").roll(sides)
    }
}

/// The adapter of one marketplace on the stage.
struct Door(Arc<Stage>, usize);

impl Door {
    fn fails(&self, notes: &mut Notes, call: &str, times: usize) -> Result<(), AdapterError> {
        if notes.once_in(times) {
            let market = &mut notes.markets[self.1];
            market.pass.failed = true;
            market.is_failing = true;
            market.had_trouble = true;
            notes.history.push("    it fails".to_owned());
            return Err(error(call));
        }
        notes.markets[self.1].is_failing = false;
        Ok(())
    }

    /// What the marketplace is told that someone has is what someone has.
    fn check_the_held(&self, notes: &mut Notes, block: &Block) {
        let stage = &self.0;
        let own = stage.markets[self.1].marketplace();
        let granted = |gpu: &GpuId| {
            let mut holds = notes.book.holds.iter();
            holds.any(|hold| {
                hold.phase == Phase::Granted && hold.marketplace != *own && hold.gpus.contains(gpu)
            })
        };
        let mut wrong = Vec::new();
        for gpu in &stage.gpus {
            let is_told = block.held.contains(gpu);
            let is_held = stage.is_held(notes, self.1, gpu);
            let may_be_held = is_held
                || granted(gpu)
                || notes.doubtful.contains(gpu)
                || notes.may_be_granted.contains(gpu);
            if (is_held && !is_told) || (is_told && !may_be_held) {
                wrong.push(format!("told {is_told} that {} is held", gpu.as_str()));
            }
        }
        for wrong in wrong {
            notes.accuse(format!("a marketplace is told wrong: {wrong}"));
        }
    }

    /// Makes a change now or later, in order, and perhaps fails all the same.
    fn change(&self, notes: &mut Notes, is_block: bool, block: &Block) -> Result<(), AdapterError> {
        let rates = notes.markets[self.1].rates.clone();
        let (call, times) = match is_block {
            true => ("block", rates.block_fails),
            false => ("unblock", rates.unblock_fails),
        };
        let result = self.fails(notes, call, times);
        if result.is_err() && is_block && notes.once_in(2) {
            let looks = 1 + notes.roll(3);
            notes.markets[self.1].stray = Some((looks, block.clone()));
            return result;
        }
        if result.is_ok() || notes.roll(3) == 0 {
            let looks = notes.roll(rates.late + 1);
            let late = &mut notes.markets[self.1].late;
            if looks == 0 && late.is_empty() {
                let fake = &self.0.markets[self.1];
                let _ = match is_block {
                    true => fake.block(block),
                    false => fake.unblock(block),
                };
            } else {
                late.push_back((looks, is_block, block.clone()));
            }
        }
        result
    }

    /// Whether another marketplace was known not to do as it was asked.
    fn obstacle(&self, notes: &Notes) -> Option<String> {
        let others = (0..self.0.markets.len()).filter(|other| *other != self.1);
        for other in others {
            let market = &notes.markets[other];
            let missing = self.0.missing(notes, other);
            let is_known = missing.iter().any(|gpu| market.open.contains_key(gpu));
            if market.is_failing || is_known {
                return Some(self.0.name(other).to_owned());
            }
        }
        None
    }
}

impl Adapter for Door {
    fn marketplace(&self) -> &Marketplace {
        self.0.markets[self.1].marketplace()
    }

    fn scope(&self) -> Scope {
        self.0.markets[self.1].scope()
    }

    fn health(&self) -> Result<(), AdapterError> {
        let mut notes = self.0.notes();
        notes.markets[self.1].pass.begun = true;
        let times = notes.markets[self.1].rates.health_fails;
        self.fails(&mut notes, "health check", times)
    }

    fn observe(&self) -> Result<Observation, AdapterError> {
        let stage = &self.0;
        let mut notes = stage.notes();
        stage.land(&mut notes, self.1, false);
        let rates = notes.markets[self.1].rates.clone();
        self.fails(&mut notes, "look", rates.look_fails)?;
        let fake = &stage.markets[self.1];
        let (mut blocked, mut rentals) = (fake.blocked(), fake.rentals());
        if notes.once_in(rates.wrong_look) {
            let gpu = &stage.gpus[notes.roll(stage.gpus.len())];
            blocked.remove(gpu);
            rentals.remove(gpu);
        }
        let (busy, is_off) = (fake.busy(), fake.is_off_market());
        let (rentals, somewhere, blocked) = fake.say(rentals, blocked);
        let could_be = somewhere.iter().flat_map(|it| &it.among);
        let mut look = Look {
            blocked: blocked.clone(),
            rentals: rentals.keys().chain(could_be).cloned().collect(),
            placed: rentals.keys().cloned().collect(),
            still_placed: Gpus::new(),
            unsaid: somewhere.as_ref().map(|it| it.count),
            busy: busy.clone(),
            is_off,
            is_unsettled: fake.is_unsettled(),
        };
        if is_off {
            // Whatever must be blocked there is as good as blocked.
            let mut needed = stage.requested(&notes, self.1);
            let held = |gpu: &&GpuId| stage.is_held(&notes, self.1, gpu);
            needed.extend(stage.gpus.iter().filter(held).cloned());
            needed.extend(notes.doubtful.iter().cloned());
            if fake.scope() == Scope::Machine && !needed.is_empty() {
                needed.extend(stage.gpus.iter().cloned());
            }
            look.blocked.extend(needed);
        }
        let line = format!(
            "    {} shows blocked {} rented {} surely {} busy {} off {is_off}",
            stage.name(self.1),
            list(&look.blocked),
            list(&look.rentals),
            list(&look.placed),
            list(&look.busy)
        );
        notes.history.push(line);
        let now = stage.clock.elapsed();
        let market = &mut notes.markets[self.1];
        market.seen.retain(|gpu, missed| {
            if look.rentals.contains(gpu) {
                return true;
            }
            now < *missed.get_or_insert(now) + TICK
        });
        for gpu in &look.rentals {
            let is_known = market.seen.insert(gpu.clone(), None).is_some();
            if look.placed.contains(gpu) {
                market.unplaced.remove(gpu);
                market.doubted.remove(gpu);
            } else if !market.unplaced.contains(gpu) {
                // As with one who is missed, a second look has to say so.
                let first = *market.doubted.entry(gpu.clone()).or_insert(now);
                if !is_known || now >= first + TICK {
                    market.doubted.remove(gpu);
                    market.unplaced.insert(gpu.clone());
                }
            }
        }
        market.unplaced.retain(|gpu| market.seen.contains_key(gpu));
        market
            .doubted
            .retain(|gpu, _| market.seen.contains_key(gpu));
        look.still_placed = look.rentals.difference(&market.unplaced).cloned().collect();
        if !look.rentals.is_empty() || market.seen.is_empty() {
            let before = market.counted.filter(|count| look.unsaid < Some(*count));
            let first = before.map(|_| *market.fewer.get_or_insert(now));
            if look.unsaid.is_none() || first.is_none_or(|first| now >= first + TICK) {
                market.fewer = None;
                market.counted = look.unsaid;
            }
            market.unsaid = look.unsaid;
        }
        if is_off && !market.unshown.is_empty() {
            // Which of them it takes for blocked depends on what it knew before.
            market.unshown.clear();
            market.may_be_unshown = true;
        }
        market.unshown.retain(|gpu| !look.blocked.contains(gpu));
        let leaves = notes.leaves.iter().map(|(hold, _)| hold);
        let holds = notes.holds.iter().chain(leaves);
        let holds = holds.filter(|hold| hold.kind != Kind::Standing);
        let lost = holds
            .clone()
            .filter(|hold| !hold.gpus.is_subset(&look.blocked));
        let lost: Vec<String> = lost.map(|hold| hold.id.clone()).collect();
        let holds = holds.map(|hold| (hold.id.clone(), hold.gpus.clone()));
        let holds: Vec<(String, Gpus)> = holds.collect();
        notes.lost.extend(lost.into_iter().map(|id| (id, true)));
        if look.unsaid.is_some() {
            // Whoever rents there could have got in on any GPU.
            notes
                .lost
                .extend(holds.iter().map(|(id, _)| (id.clone(), true)));
        }
        for (id, gpus) in holds {
            // Of a renter on some GPU nobody knows, unless there are too many for the others.
            let is_met = |count: usize| count + gpus.len() > stage.gpus.len();
            let is_rented = !gpus.is_disjoint(&look.placed) || look.unsaid.is_some_and(is_met);
            let is_good = gpus.is_subset(&look.blocked) && !is_rented;
            let key = (id, self.1);
            match notes.shown.get(&key).copied() {
                // It does not know of its own block whether it is good.
                Some(_) if !is_good && !is_rented && look.is_unsettled => {
                    notes.shown.remove(&key);
                }
                Some(is_sure) if !is_good => *notes.broken.entry(key.0).or_default() |= is_sure,
                // Whether it was asked for as the coordinator wants it is not looked at here.
                None if is_good && !is_off && look.unsaid.is_none() => {
                    notes.shown.insert(key, false);
                }
                _ => {}
            }
        }
        notes.markets[self.1].pass.look = Some(look);
        Ok(Observation {
            rentals,
            somewhere,
            blocked,
            busy,
            off_market: is_off,
            unsettled: fake.is_unsettled(),
            ..Observation::default()
        })
    }

    fn block(&self, block: &Block) -> Result<(), AdapterError> {
        let mut notes = self.0.notes();
        let name = self.0.name(self.1);
        let (gpus, displace) = (list(&block.gpus), list(&block.displace));
        notes
            .history
            .push(format!("    {name}: block {gpus} displacing {displace}"));
        self.check_the_held(&mut notes, block);
        let rentals = self.0.markets[self.1].rentals();
        let displaces = block
            .displace
            .iter()
            .any(|gpu| rentals.contains_key(gpu) && !notes.displaced.contains(gpu));
        if displaces {
            if let Some(why) = self.obstacle(&notes) {
                notes.suspect = Some(format!("a renter is displaced for nothing: {why} is known"));
            }
            notes.displaced.extend(block.displace.iter().cloned());
        }
        let result = self.change(&mut notes, true, block);
        let market = &mut notes.markets[self.1];
        let pass = &mut market.pass;
        pass.asked.extend(block.gpus.iter().cloned());
        market.covered.extend(block.gpus.iter().cloned());
        market.to_go.extend(block.displace.iter().cloned());
        market.has_refused = result.is_err();
        if result.is_ok() {
            pass.accepted.extend(block.gpus.iter().cloned());
            market.covered_gb = market.covered_gb.max(block.disk_gb);
            market.taken.extend(block.gpus.iter().cloned());
            market.taken_gb = market.taken_gb.max(block.disk_gb);
        }
        result
    }

    fn unblock(&self, keep: &Block) -> Result<(), AdapterError> {
        let mut notes = self.0.notes();
        let name = self.0.name(self.1);
        notes
            .history
            .push(format!("    {name}: unblock all but {}", list(&keep.gpus)));
        self.check_the_held(&mut notes, keep);
        let blocked = self.0.markets[self.1].blocked();
        for gpu in blocked.difference(&keep.gpus) {
            if self.0.is_held(&notes, self.1, gpu) {
                let gpu = gpu.as_str();
                notes.accuse(format!("a held GPU is unblocked: {gpu} on {name}"));
            }
        }
        let market = &mut notes.markets[self.1];
        market.covered.retain(|gpu| keep.gpus.contains(gpu));
        market.covered_gb = market.covered_gb.min(keep.disk_gb);
        market.taken.retain(|gpu| keep.gpus.contains(gpu));
        market.taken_gb = market.taken_gb.min(keep.disk_gb);
        market.pass.kept = Some(keep.gpus.clone());
        let result = self.change(&mut notes, false, keep);
        let market = &mut notes.markets[self.1];
        market.pass.is_kept = result.is_ok();
        if result.is_ok() {
            market.to_go = keep.displace.clone();
        }
        result
    }
}

/// The machine, the clock, the disk and the host's ears.
struct On(Arc<Stage>);

impl Machine for On {
    /// Every look begins here.
    fn read(&self) -> Result<Reading, MachineError> {
        let mut notes = self.0.notes();
        // What is judged now happened before the release that this look is for,
        // and its hold stood then.
        let stood = match &notes.leaves {
            Some((hold, false)) => Some(hold.clone()),
            _ => None,
        };
        let is_back = stood.is_some();
        notes.holds.extend(stood);
        self.0.end_pass(&mut notes);
        if is_back {
            notes.holds.pop();
        }
        // A release looks once before it is done, and perhaps once after.
        let mut markets = notes.markets.iter();
        notes.was_any_held =
            !notes.holds.is_empty() || markets.any(|market| !market.seen.is_empty());
        notes.leaves = match notes.leaves.take() {
            Some((hold, false)) => Some((hold, true)),
            _ => None,
        };
        let is_whole = |index: usize| self.0.markets[index].scope() == Scope::Machine;
        let is_needed = |gpu: &&GpuId| {
            let mut markets = 0..self.0.markets.len();
            markets.any(|index| {
                // A request that waits needs its GPUs blocked too.
                let is_needed = |gpu: &GpuId| {
                    self.0.is_held(&notes, index, gpu)
                        || self.0.requested(&notes, index).contains(gpu)
                };
                is_needed(gpu) || (is_whole(index) && self.0.gpus.iter().any(is_needed))
            })
        };
        let needed: Gpus = self.0.gpus.iter().filter(is_needed).cloned().collect();
        notes.were_needed = needed;
        notes.is_read = false;
        let reading = self.0.machine.read()?;
        notes.is_read = true;
        notes.present = reading.gpus.iter().map(|gpu| gpu.id.clone()).collect();
        Ok(reading)
    }

    fn containers(&self) -> Result<Inventory, MachineError> {
        self.0.machine.containers()
    }
}

impl Clock for On {
    fn now(&self) -> Timestamp {
        self.0.clock.now()
    }

    fn elapsed(&self) -> Duration {
        self.0.clock.elapsed()
    }

    fn sleep(&self, duration: Duration) {
        self.0.clock.sleep(duration);
    }
}

impl Storage for On {
    fn save(&self, book: &Book) -> io::Result<()> {
        let mut notes = self.0.notes();
        self.0.judge_the_grants(&mut notes, book);
        // A save that fails can have reached the disk.
        if !notes.disk_is_full || notes.once_in(4) {
            notes.book = book.clone();
        }
        if notes.disk_is_full {
            notes.save_failed = Some("no space".to_owned());
            let holds = book.holds.iter();
            let granted = holds
                .filter(|hold| hold.phase == Phase::Granted && notes.written.contains(&hold.id));
            let gpus: Gpus = granted.flat_map(|hold| hold.gpus.iter().cloned()).collect();
            notes.may_be_granted.extend(gpus);
            return Err(io::ErrorKind::StorageFull.into());
        }
        notes.save_failed = None;
        notes.may_be_granted.clear();
        notes.written = book.holds.iter().map(|hold| hold.id.clone()).collect();
        notes.storage_told = None;
        let is_kept = |gpu: &GpuId| {
            let mut holds = book
                .holds
                .iter()
                .filter(|hold| hold.phase == Phase::Pending);
            holds.any(|hold| hold.gpus.contains(gpu))
        };
        notes.doubtful.retain(|gpu| is_kept(gpu));
        Ok(())
    }
}

/// The observer, and a command of the host's.
struct Both(On, Teller);

impl Alerts for Both {
    fn raise(&self, alert: &Alert) {
        self.0.raise(alert);
        self.1.raise(alert);
    }
}

impl Alerts for On {
    fn raise(&self, alert: &Alert) {
        let stage = &self.0;
        let mut notes = stage.notes();
        notes.history.push(format!("    ALERT {alert}"));
        let index = |name: &Marketplace| {
            let mut markets = stage.markets.iter();
            markets.position(|market| market.marketplace() == name)
        };
        let fault = match alert {
            Alert::Unhealthy {
                marketplace,
                stops_holds,
                ..
            } => {
                let index = index(marketplace).expect("it is watched");
                let look = notes.markets[index].pass.look.as_ref();
                let is_missing = !stage.missing(&notes, index).is_empty()
                    || look.is_some_and(|look| {
                        let requested = stage.requested(&notes, index);
                        let mut others = requested.union(&notes.doubtful);
                        others.any(|gpu| !look.blocked.contains(gpu))
                    });
                let market = &mut notes.markets[index];
                // One that stopped nothing yet when it was told is told again when it does.
                let was_told = std::mem::replace(&mut market.is_told, true);
                let was_stop = std::mem::replace(&mut market.is_stop_told, *stops_holds);
                let is_twice = was_told && (was_stop || !stops_holds);
                match (is_twice, market.had_trouble || is_missing) {
                    (true, _) => Some("told twice"),
                    (_, false) => Some("not so"),
                    _ => None,
                }
            }
            Alert::Recovered(marketplace) => {
                let index = index(marketplace).expect("it is watched");
                let missing = stage.missing(&notes, index);
                let market = &mut notes.markets[index];
                let mut missing = missing.iter();
                let is_open = missing.any(|gpu| {
                    let asked = market.open.get(gpu).copied().unwrap_or_default();
                    asked >= 3 && !market.vague.contains(gpu)
                });
                market.is_claimed |= !market.unshown.is_empty();
                market.may_be_unshown = false;
                let was_told = std::mem::replace(&mut market.is_told, false);
                (!was_told || market.pass.failed || market.has_refused || is_open)
                    .then_some("not so")
            }
            Alert::MachineUnreadable(_) => {
                let was_told = std::mem::replace(&mut notes.machine_told, true);
                was_told.then_some("told twice")
            }
            Alert::MachineRecovered => {
                let was_told = std::mem::replace(&mut notes.machine_told, false);
                (!was_told).then_some("not so")
            }
            Alert::StorageFailed(why) => {
                let is_so = notes.save_failed.is_some();
                let is_twice = notes.storage_told.replace(why.clone()).as_ref() == Some(why);
                match (is_twice, is_so) {
                    (true, _) => Some("told twice"),
                    (_, false) => Some("not so"),
                    _ => None,
                }
            }
            // Nothing here keeps a rental record.
            Alert::UsageNotRecorded(_) => Some("not so"),
            Alert::DoubleBooking { gpu, marketplaces } => {
                let mut pair = marketplaces.clone();
                pair.sort();
                let is_so = stage.is_shown_to_have(&notes, &marketplaces[1], gpu)
                    && marketplaces
                        .iter()
                        .all(|it| stage.surely_has(&notes, it, gpu));
                let told = (gpu.clone(), pair);
                if notes.double_told.contains(&told) {
                    Some("told twice")
                } else {
                    notes.double_told.push(told);
                    (!is_so).then_some("not so")
                }
            }
            Alert::TooManyRented { marketplace, gpus } => {
                let renter = index(marketplace).expect("it is watched");
                let others = stage.others_on(&notes, renter);
                let is_so = stage.has_too_many(&notes, renter) && others.iter().eq(gpus);
                let told = (renter, gpus.iter().cloned().collect::<Gpus>());
                let is_together = stage.too_many_together(&notes, true).as_ref() == Some(&told);
                let is_twice = (is_so && notes.many_told.contains(&told))
                    || (is_together && notes.together_told.contains(&told));
                if is_so {
                    notes.many_told.push(told.clone());
                }
                if is_together {
                    notes.together_told.push(told);
                }
                match is_twice {
                    true => Some("told twice"),
                    false => (!is_so && !is_together).then_some("not so"),
                }
            }
            Alert::Notice { marketplace, text } if text.contains("does not say which GPUs") => {
                let renter = index(marketplace).expect("it is watched");
                let others = stage.others(&notes, renter, Stage::is_shown_to_have);
                let unplaced = &notes.markets[renter].unplaced;
                let mut both = others.intersection(unplaced);
                let is_so = both.any(|gpu| text.contains(gpu.as_str()));
                (!is_so).then_some("not so")
            }
            Alert::GpuGone {
                gpu,
                had_by,
                stops_requests,
            } => {
                let is_missing = |index: usize| {
                    let look = notes.markets[index].pass.look.as_ref();
                    let is_theirs = stage.name(index) == had_by;
                    !is_theirs && look.is_none_or(|look| !look.shows(gpu))
                };
                let stops = (0..stage.markets.len()).any(is_missing);
                let is_so = !notes.present.contains(gpu) && (stops || !stops_requests);
                let key = (gpu.clone(), had_by.clone());
                let before = notes.gone_told.insert(key, *stops_requests);
                match before {
                    _ if !is_so => Some("not so"),
                    Some(before) if before || !stops_requests => Some("told twice"),
                    _ => None,
                }
            }
            Alert::StillBlocked(marketplace) => {
                let index = index(marketplace).expect("it is watched");
                let report = notes.markets[index].pass.look.as_ref();
                let is_so = report.is_some_and(|look| !look.blocked.is_empty());
                (!is_so).then_some("not so")
            }
            Alert::Unwatched(_) => Some("not so"),
            // The fakes have nothing else to say, so this is about a renter on a kept GPU.
            Alert::Notice { marketplace, text } => {
                let gpu = stage.gpus.iter().find(|gpu| text.contains(gpu.as_str()));
                let gpu = gpu.expect("it names the GPU").clone();
                let says = |keeper: &&Marketplace| text.contains(&format!("kept for {keeper}."));
                let keeper = Stage::standing(&notes)
                    .map(|hold| &hold.marketplace)
                    .find(says)
                    .cloned();
                let is_seen = stage.is_shown_to_have(&notes, marketplace, &gpu);
                let is_so = |keeper: &Marketplace| {
                    is_seen && stage.is_on_a_kept_one(&notes, &gpu, keeper, marketplace)
                };
                match keeper.filter(is_so) {
                    None => Some("not so"),
                    Some(keeper) => {
                        let told = (gpu, keeper, marketplace.clone());
                        let is_twice = notes.kept_told.contains(&told);
                        notes.kept_told.push(told);
                        is_twice.then_some("told twice")
                    }
                }
            }
            Alert::RepairNeeded { step, .. } => {
                let index = STEPS.iter().position(|(name, _)| name == step);
                let kept = &mut notes.kept[index.expect("a step")];
                let is_twice = std::mem::replace(&mut kept.is_told, true);
                match (is_twice, kept.is_known) {
                    (true, _) => Some("told twice"),
                    (_, false) => Some("not so"),
                    _ => None,
                }
            }
            Alert::Repaired { step, .. } => {
                let index = STEPS.iter().position(|(name, _)| name == step);
                let kept = &mut notes.kept[index.expect("a step")];
                kept.is_told = false;
                let was_known = std::mem::replace(&mut kept.is_known, false);
                (!was_known || kept.is_gone || kept.is_unclear).then_some("not so")
            }
        };
        if let Some(fault) = fault {
            let kind = format!("{alert:?}");
            let kind = kind.split(|letter: char| !letter.is_alphabetic()).next();
            let kind = kind.unwrap_or_default();
            notes.accuse(format!("an alert is {fault}, {kind}: {alert}"));
        }
    }
}
