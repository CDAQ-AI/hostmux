//! Random histories of the adapter for Vast, judged by what the double of Vast
//! knows and its lists do not say.
//!
//! In every history Vast has its own pauses, latency and lags, and renters come,
//! go and stop. Answers get lost, creates and destroys are refused, one look
//! shows something wrong, some leave a renter out, a block is listed late or
//! taken away by someone else, the file of what is known is lost, damaged, older
//! than it should be or cannot be written, the network fails, and the process
//! dies in the middle of a call. Creates are answered with a number and nothing
//! is made, or come too soon and are to be sent again later. Some renters have two
//! GPUs, and are paused as soon as one of them is gone. Renters who stopped start again, also right
//! before a block is made. Often a second marketplace is watched, and has renters
//! too. Requests want one GPU or two, and with the priority they wait for a
//! renter to make way. Four things are held against the adapter and the
//! coordinator on top of it:
//!
//! - No GPU of a hold is on offer or has a renter, from the grant on. The double
//!   checks that after every request and everything that a stranger does. One
//!   that lost its block to someone else, or that has a renter elsewhere, may be
//!   on offer until it is blocked, and never again.
//! - Once Vast answers again, no such GPU stays on offer.
//! - From then on no renter is paused but one of whose GPUs someone has, or the host
//!   is told and nobody is given a GPU. When nothing is held, nobody is paused
//!   and no block is left. Two gaps are known and excused, and only they: a
//!   renter who started again between the last look before a block and the block,
//!   and one of whom an older file says that they had stopped before it.
//! - Then holds are granted again: when nothing is held, and also while a hold
//!   still stands, before a new start and after it. While one stands they may be
//!   refused only where a renter does not run or a block has too little disk, and a new start alone is no reason
//!   to refuse them.
//!
//! `make vast-model` plays more histories than `make check` does. A failure
//! names its seed, and `make vast-model SEED=<number>` plays that one alone and
//! prints it.

#![cfg(feature = "vast")]

#[path = "support/temp.rs"]
mod temp;
#[path = "support/vast_host.rs"]
#[allow(dead_code)]
mod vast_host;
#[path = "../tools/vastdouble/mod.rs"]
#[allow(dead_code)]
mod vastdouble;
#[path = "support/world.rs"]
#[allow(dead_code)]
mod world;

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hostmux::adapter::Scope;
use hostmux::adapter::fake::FakeAdapter;
use hostmux::clock::{Clock, SystemClock};
use hostmux::coordinator::{Caller, Coordinator, Priority};
use hostmux::names::Class;
use serde_json::{Value, json};
use vast_host::{Host, request};
use vastdouble::{Double, MACHINE, Odd};
use world::{cdaq, name};

const HISTORIES: u64 = 200;
const STEPS: usize = 25;

/// How many are played at once. Most of the time goes into writing what is known
/// of the blocks to the disk, so more of them at once are no faster.
const AT_ONCE: usize = 4;

/// The looks after everything is well again until it has to be right, and those
/// that are made in any case.
/// A block that is never listed is given up after five minutes.
const MOST_LOOKS: usize = 90;
const LEAST_LOOKS: usize = 12;

/// How often what matters happened, so that nobody trusts a model that plays
/// around it.
static GRANTS: AtomicU64 = AtomicU64::new(0);
static PAUSES: AtomicU64 = AtomicU64::new(0);
static BESIDE_A_HOLD: AtomicU64 = AtomicU64::new(0);
static GAVE_UP: AtomicU64 = AtomicU64::new(0);
static LEFT_IN_DOUBT: AtomicU64 = AtomicU64::new(0);
static STARTS: AtomicU64 = AtomicU64::new(0);
static PAUSED_UNSEEN: AtomicU64 = AtomicU64::new(0);
static TAKEN_AWAY: AtomicU64 = AtomicU64::new(0);
static OLDER_FILES: AtomicU64 = AtomicU64::new(0);
static FORGIVEN: AtomicU64 = AtomicU64::new(0);
static PAUSED_WITH_TWO: AtomicU64 = AtomicU64::new(0);
static LEFT_THE_WAY: AtomicU64 = AtomicU64::new(0);
static NEVER_LISTED: AtomicU64 = AtomicU64::new(0);
static TOO_SOON: AtomicU64 = AtomicU64::new(0);
static BESIDE_AGAIN: AtomicU64 = AtomicU64::new(0);
static AFTER_A_START: AtomicU64 = AtomicU64::new(0);
static REFUSED_FOR_SOMEONE: AtomicU64 = AtomicU64::new(0);

/// Small numbers that follow from a seed.
#[derive(Clone)]
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (mixed ^ (mixed >> 31)) % sides
    }

    fn once_in(&mut self, times: u64) -> bool {
        self.roll(times) == 0
    }

    /// Up to this many seconds, in quarters.
    fn seconds(&mut self, most: u64) -> Duration {
        Duration::from_millis(250 * self.roll(4 * most + 1))
    }
}

/// What strangers do.
fn renters_act(vast: &Double, gpus: u32, dice: &mut Dice) -> String {
    let slot = u32::try_from(dice.roll(u64::from(gpus))).expect("a small number");
    match dice.roll(9) {
        // Two on one GPU for a reason that hostmux cannot help show nothing.
        0..=3 if vast.exposed().contains(&slot) => format!("nobody takes {slot}"),
        8 => renters_start_again(vast),
        0 | 1 => format!(
            "on demand on {slot}: {:?}",
            vast.rent(slot, Class::OnDemand)
        ),
        2 | 3 => {
            let slots = one_or_two(vast, slot, gpus, dice);
            let bid = vast.rent_all(&slots, Class::Interruptible);
            format!("a bid on {slots:?}: {bid:?}")
        }
        4..=6 => {
            vast.finish(slot);
            format!("the renter of {slot} leaves")
        }
        _ => {
            let renters = vast.renters_of(slot);
            for id in &renters {
                vast.stop(*id);
            }
            format!("the renters {renters:?} of {slot} stop")
        }
    }
}

/// This GPU, and sometimes the next one too, if that is free.
fn one_or_two(vast: &Double, slot: u32, gpus: u32, dice: &mut Dice) -> Vec<u32> {
    let next = slot + 1;
    let is_free = next < gpus && vast.is_open(next) && !vast.exposed().contains(&next);
    match dice.once_in(3) && is_free {
        true => vec![slot, next],
        false => vec![slot],
    }
}

/// Whether a rental has one of these GPUs, or had it before it stopped.
fn is_any_of<'a>(vast: &Double, id: u64, slots: impl IntoIterator<Item = &'a u32>) -> bool {
    let own = vast.slots_of(id);
    slots.into_iter().any(|slot| own.contains(slot))
}

/// Those who had stopped start again where they can.
fn renters_start_again(vast: &Double) -> String {
    let started: Vec<u64> = vast
        .stopped()
        .into_iter()
        .filter(|id| !is_any_of(vast, *id, &vast.exposed()) && vast.begin(*id))
        .collect();
    STARTS.fetch_add(started.len() as u64, Ordering::Relaxed);
    format!("the renters {started:?} start again")
}

struct Play {
    host: Host,
    dice: Dice,
    gpus: u32,
    coordinator: Option<Coordinator>,
    holds: Vec<(String, Vec<u32>)>,
    /// The GPUs that someone has on the other marketplace.
    theirs: BTreeSet<u32>,
    /// Every state of the file so far.
    files: Vec<Vec<u8>>,
    /// The renters of whom an older file says that they had stopped.
    forgiven: BTreeSet<u64>,
    /// The steps until a look may be odd again.
    calm: u32,
    story: Arc<Mutex<Vec<String>>>,
}

impl Play {
    fn new(seed: u64) -> Self {
        let mut dice = Dice(seed);
        let gpus = [1, 2, 3, 3, 4, 4][usize::try_from(dice.roll(6)).expect("a small number")];
        let mut host = Host::new(gpus);
        let displaces = dice.once_in(3);
        #[cfg(not(feature = "priority"))]
        let _ = displaces;
        #[cfg(feature = "priority")]
        if displaces {
            host.priority = Priority::OnDemandFirst;
        }
        let kinds = [
            None,
            Some("contracts"),
            Some("instances"),
            Some("offers"),
            Some("create"),
            Some("destroy"),
        ];
        let only = kinds[usize::try_from(dice.roll(6)).expect("a small number")];
        let interval = match dice.once_in(3) {
            true => Duration::ZERO,
            false => Duration::from_millis(1000 + 250 * dice.roll(19)),
        };
        host.vast.fault(|faults| {
            faults.latency = dice.seconds(1);
            faults.interval = interval;
            faults.names_interval = !dice.once_in(4);
            faults.says_retry_after = dice.once_in(3);
            faults.list_lag = dice.seconds(8);
            faults.only = only;
            faults.pause_lag = dice.seconds(10);
            faults.resume_lag = dice.seconds(10);
            faults.end_lag = dice.seconds(10);
            faults.slow_docker = dice.seconds(6);
            faults.offers_are_cut = dice.once_in(3);
            faults.lists_twice = dice.once_in(4);
            faults.page = 25;
        });
        if dice.once_in(2) {
            let scope = match dice.once_in(2) {
                true => Scope::Gpu,
                false => Scope::Machine,
            };
            host.others = vec![Arc::new(FakeAdapter::new(name("other"), scope))];
        }
        // Most GPUs have a renter, so that a hold stands while others come free.
        for slot in 0..gpus {
            match dice.roll(5) {
                0 | 1 => host.vast.rent(slot, Class::OnDemand),
                2 | 3 => {
                    let slots = one_or_two(&host.vast, slot, gpus, &mut dice);
                    host.vast.rent_all(&slots, Class::Interruptible)
                }
                _ => None,
            };
        }
        let story = format!("{gpus} GPUs, {:?}: {:?}", host.priority, host.vast.faults());
        let coordinator = Some(host.start());
        Self {
            host,
            dice,
            gpus,
            coordinator,
            holds: Vec::new(),
            theirs: BTreeSet::new(),
            files: Vec::new(),
            forgiven: BTreeSet::new(),
            calm: 0,
            story: Arc::new(Mutex::new(vec![story])),
        }
    }

    fn tell(&self, what: String) {
        let at = self.host.clock.elapsed().as_secs_f64();
        let own = self.host.vast.own(MACHINE);
        let paused = self.host.vast.paused();
        let line = format!("{at:7.1} {what}; blocks {own:?}, paused {paused:?}");
        self.story.lock().expect("the story").push(line);
    }

    fn coordinator(&self) -> &Coordinator {
        self.coordinator.as_ref().expect("a coordinator")
    }

    fn restart(&mut self) {
        self.coordinator = None;
        self.host.vast.fault(|faults| faults.dies_after = None);
        self.coordinator = Some(self.host.start());
        self.guard();
        // What was granted while the process died was never answered.
        self.tell("it starts again".to_owned());
    }

    /// A hold stands, a renter beside it leaves, and the block for their GPU is
    /// to be made beside a bid. What goes wrong then is up to the steps.
    fn open(&mut self) {
        for slot in 0..self.gpus {
            self.host.vast.finish(slot);
        }
        self.host.clock.advance(vastdouble::CONTAINER_LAG);
        let on_demand = self.host.vast.rent(1, Class::OnDemand).expect("a renter");
        for slot in 2..self.gpus {
            let slots = one_or_two(&self.host.vast, slot, self.gpus, &mut self.dice);
            self.host.vast.rent_all(&slots, Class::Interruptible);
        }
        self.ask(&[0], 0, false);
        self.host.vast.end(on_demand);
        self.host
            .vast
            .fault(|faults| faults.takes_bids_first = true);
        self.tell("the renter of 1 leaves".to_owned());
    }

    fn step(&mut self) {
        let (pauses, holds) = (self.host.vast.pauses(), self.holds.len());
        self.play_a_step();
        let vast = &self.host.vast;
        self.forgiven.retain(|id| !vast.is_running(*id));
        if let Ok(text) = std::fs::read(&self.host.proofs) {
            if self.files.last() != Some(&text) {
                self.files.push(text);
            }
        }
        let pauses = self.host.vast.pauses() - pauses;
        PAUSES.fetch_add(pauses, Ordering::Relaxed);
        let mut paused = self.host.vast.paused().into_iter();
        if pauses > 0 && paused.any(|id| self.host.vast.slots_of(id).len() > 1) {
            PAUSED_WITH_TWO.fetch_add(1, Ordering::Relaxed);
        }
        if holds > 0 && self.host.priority == Priority::NeverDisplace {
            BESIDE_A_HOLD.fetch_add(pauses, Ordering::Relaxed);
        }
    }

    fn play_a_step(&mut self) {
        // Nobody knows which GPU Vast takes for a rental of the host's.
        let takes_bids_first = self.dice.roll(4) > 0;
        self.host
            .vast
            .fault(|faults| faults.takes_bids_first = takes_bids_first);
        // Something may happen during any pause of the next call.
        if self.dice.once_in(2) {
            let (vast, gpus) = (self.host.vast.machine(), self.gpus);
            let mut dice = self.dice.clone();
            self.dice.roll(2);
            let story = self.story.clone();
            self.host.clock.during_sleep(move || {
                let what = renters_act(&vast, gpus, &mut dice);
                story
                    .lock()
                    .expect("the story")
                    .push(format!("        meanwhile {what}"));
            });
        }
        if self.dice.once_in(6) {
            // Nothing shows it to the block that is made next.
            let story = self.story.clone();
            self.host.vast.before_create(move |vast| {
                let what = renters_start_again(vast);
                let line = format!("        before a create {what}");
                story.lock().expect("the story").push(line);
            });
        }
        let dies = self.dice.once_in(8);
        if dies {
            let left = usize::try_from(self.dice.roll(12)).expect("a small number");
            self.host
                .vast
                .fault(|faults| faults.dies_after = Some(left));
            self.tell(format!("it dies after {left} requests"));
        }
        self.calm = self.calm.saturating_sub(1);
        match self.dice.roll(23) {
            0..=2 => {
                let what = renters_act(&self.host.vast, self.gpus, &mut self.dice);
                self.tell(what);
            }
            12 | 13 if self.calm == 0 => self.show_something_odd(),
            14 => {
                let status = [500, 503, 400][usize::try_from(self.dice.roll(3)).expect("small")];
                self.host
                    .vast
                    .fault(|faults| faults.create_status = Some(status));
                self.tell(format!("creates are answered with {status}"));
            }
            15 => self.harm_the_file(),
            21 => {
                let times = u32::try_from(1 + self.dice.roll(4)).expect("small");
                self.host.vast.fault(|faults| faults.makes_nothing = times);
                NEVER_LISTED.fetch_add(1, Ordering::Relaxed);
                self.tell(format!("{times} creates will make nothing"));
            }
            22 => {
                let times = u32::try_from(1 + self.dice.roll(2)).expect("small");
                let wait = [1, 3, 8, 15, 70][usize::try_from(self.dice.roll(5)).expect("small")];
                self.host
                    .vast
                    .fault(|faults| faults.too_soon = (times, wait));
                TOO_SOON.fetch_add(1, Ordering::Relaxed);
                self.tell(format!("{times} creates will be {wait} s too soon"));
            }
            18 => {
                let own = self.host.vast.own(MACHINE);
                if let Some((id, slots, ..)) = own.first() {
                    TAKEN_AWAY.fetch_add(1, Ordering::Relaxed);
                    self.host.vast.take_away(*id);
                    self.tell(format!("block {id} on {slots:?} is taken away"));
                    // Until Vast says so, nobody can know.
                    self.host.clock.advance(vastdouble::LIST_LAG);
                }
            }
            19 | 20 if !self.host.others.is_empty() => self.rent_elsewhere(),
            3 => {
                self.host
                    .vast
                    .fault(|faults| faults.loses_create_answer = true);
                self.tell("the next create gets no answer".to_owned());
            }
            4 => {
                let refuses = self.dice.once_in(2).then_some(503);
                self.host
                    .vast
                    .fault(|faults| faults.refuses_destroy = refuses);
                self.tell(format!("destroys: {refuses:?}"));
            }
            5..=7 | 16 => {
                let mut slot = u32::try_from(self.dice.roll(u64::from(self.gpus))).expect("small");
                // One that has a chance, if there is any.
                if self.dice.roll(4) > 0 {
                    let mut slots = 0..self.gpus;
                    slot = slots
                        .find(|slot| self.host.vast.is_open(*slot))
                        .unwrap_or(slot);
                }
                let mut slots = vec![slot];
                if self.dice.once_in(4) && slot + 1 < self.gpus {
                    slots.push(slot + 1);
                }
                let wait = [0, 12, 20, 25, 50][usize::try_from(self.dice.roll(5)).expect("small")];
                self.ask(&slots, wait, dies);
            }
            8 | 17 if !self.holds.is_empty() && self.dice.once_in(2) => {
                let at = usize::try_from(self.dice.roll(self.holds.len() as u64)).expect("small");
                let (id, slots) = self.holds.remove(at);
                self.guard();
                let released = self.coordinator().release_hold(&cdaq(), &id, None);
                released.expect("it is written down, whatever Vast says");
                self.tell(format!("{slots:?} are released"));
            }
            _ => {
                self.host
                    .tick(self.coordinator.as_ref().expect("a coordinator"), 1);
                self.tell(format!("a tick: {}", self.host.trouble()));
            }
        }
        if dies && self.dice.once_in(3) {
            // It was only the network.
            self.host.vast.fault(|faults| faults.dies_after = None);
            self.tell("Vast is there again".to_owned());
        } else if dies {
            self.restart();
        }
        if self.dice.once_in(2) {
            self.mend();
        }
        self.look();
    }

    /// Some of the next looks show something that is not so.
    fn show_something_odd(&mut self) {
        if !self.host.vast.faults().odd.is_empty() {
            return;
        }
        self.calm = 3;
        let own = self.host.vast.own(MACHINE);
        let mut renters: Vec<u64> = self.host.vast.paused();
        renters.extend((0..self.gpus).flat_map(|slot| self.host.vast.renters_of(slot)));
        let (list, ids) = match self.dice.once_in(2) {
            true => ("instances", own.iter().map(|own| own.0).collect()),
            false => ("contracts", renters),
        };
        let id = match ids.len() {
            0 => None,
            many => Some(ids[usize::try_from(self.dice.roll(many as u64)).expect("small")]),
        };
        let states = [
            json!("running"),
            json!("stopped"),
            json!(null),
            json!("new"),
            json!("offline"),
        ];
        let state = states[usize::try_from(self.dice.roll(5)).expect("small")].clone();
        let fields = self
            .dice
            .once_in(2)
            .then(|| json!({"state": state, "cur_state": state}));
        // A block that is missing or unclear is no proof however long it lasts, and
        // a renter who is missing has not gone.
        let is_unclear = match list {
            "instances" => state != json!("stopped"),
            _ => fields.is_none(),
        };
        let times = match is_unclear {
            true => usize::try_from(1 + self.dice.roll(12)).expect("small"),
            false => 1,
        };
        // The first look only reads. The ones after it may destroy. Between two
        // wrong ones is a good one: two that agree are what counts as proof.
        let after = u32::try_from(1 + self.dice.roll(4)).expect("small");
        let odd = Odd {
            list,
            id,
            fields,
            after,
        };
        self.tell(format!("{times} looks will be odd: {odd:?}"));
        self.host.vast.fault(|faults| faults.odd = vec![odd; times]);
    }

    /// Someone gets a GPU on the other marketplace, or gives it back.
    fn rent_elsewhere(&mut self) {
        let other = self.host.others[0].clone();
        let slot = u32::try_from(self.dice.roll(u64::from(self.gpus))).expect("small");
        if self.theirs.remove(&slot) {
            other.finish(&Double::gpu(slot));
            self.guard();
            self.tell(format!("the renter of {slot} elsewhere leaves"));
            return;
        }
        let is_held = self.holds.iter().any(|(_, slots)| slots.contains(&slot));
        let has_renter = !self.host.vast.renters_of(slot).is_empty();
        let is_there = !is_held && !has_renter && other.rent(&Double::gpu(slot), Class::OnDemand);
        if is_there {
            self.theirs.insert(slot);
            self.guard_exposed(slot);
        }
        self.tell(format!("someone wants {slot} elsewhere: {is_there}"));
    }

    /// The double watches this one from when it is covered.
    fn guard_exposed(&self, slot: u32) {
        let slots = self.guarded();
        let vast = &self.host.vast;
        vast.guard_but(slots, slot);
    }

    /// The file of what is known is lost, damaged or an older one, or cannot be
    /// written.
    fn harm_the_file(&mut self) {
        let file = &self.host.proofs;
        let what = match self.dice.roll(4) {
            3 if !self.files.is_empty() => {
                let at = usize::try_from(self.dice.roll(self.files.len() as u64)).expect("small");
                let text = self.files[at].clone();
                std::fs::write(file, &text).expect("the file");
                let kept: Value = serde_json::from_slice(&text).unwrap_or_default();
                let stopped = kept["asked"]["stopped"].as_array().cloned();
                let stopped = stopped.iter().flatten().filter_map(Value::as_u64);
                // It speaks for the blocks that are there.
                let vast = &self.host.vast;
                self.forgiven = stopped.filter(|id| !vast.is_running(*id)).collect();
                OLDER_FILES.fetch_add(1, Ordering::Relaxed);
                self.tell(format!(
                    "the file is an older one: {}",
                    String::from_utf8_lossy(&text)
                ));
                self.restart();
                return;
            }
            0 => {
                let _ = std::fs::remove_file(file);
                "lost"
            }
            1 => {
                std::fs::write(file, "{\"format\":1,").expect("the file");
                "damaged"
            }
            _ => {
                // Where the new one is written before it takes the old one's place.
                let new = file.with_extension("json.new");
                let _ = std::fs::remove_file(&new);
                let _ = std::fs::create_dir(new);
                "stuck"
            }
        };
        self.tell(format!("the file is {what}"));
        // It is read when the process starts.
        if self.dice.once_in(2) {
            self.restart();
        }
    }

    /// Creates work again, and so does the file.
    fn mend(&self) {
        self.host.vast.fault(|faults| faults.create_status = None);
        let _ = std::fs::remove_dir(self.host.proofs.with_extension("json.new"));
    }

    /// The double watches what is held.
    fn guard(&self) {
        self.host.vast.guard(self.guarded());
    }

    /// The GPUs that someone has who is not on Vast.
    fn guarded(&self) -> BTreeSet<u32> {
        let slots = self.holds.iter().flat_map(|(_, slots)| slots.clone());
        slots.chain(self.theirs.iter().copied()).collect()
    }

    fn ask(&mut self, slots: &[u32], wait: u64, is_dying: bool) {
        let reference = format!("r{}", self.host.clock.elapsed().as_nanos());
        let mut wanted = request(&reference, slots);
        wanted.wait = Duration::from_secs(wait);
        wanted.disk_gb = 10 * self.dice.roll(3);
        let pauses = self.host.vast.pauses();
        let has_no_docker = self.dice.once_in(10);
        self.host
            .vast
            .fault(|faults| faults.has_no_docker = has_no_docker);
        let answer = self.coordinator().create_hold(&cdaq(), &wanted);
        self.host.vast.fault(|faults| faults.has_no_docker = false);
        self.tell(format!(
            "{slots:?} are asked for, waiting {wait} s, dying {is_dying}, without Docker \
             {has_no_docker}: {:?}; {}",
            answer
                .as_ref()
                .map(|hold| &hold.id)
                .map_err(ToString::to_string),
            self.host.trouble()
        ));
        if let Ok(hold) = answer {
            GRANTS.fetch_add(1, Ordering::Relaxed);
            self.holds.push((hold.id, slots.to_vec()));
            self.guard();
        } else if self.host.vast.pauses() > pauses && self.host.priority != Priority::NeverDisplace
        {
            GAVE_UP.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Nobody else can have, or has had, what is held.
    fn look(&self) {
        let lost = self.host.vast.lost();
        assert!(lost.is_empty(), "{lost:?}");
    }

    /// The GPUs of which another renter keeps a paused one from running. One may
    /// take a GPU of theirs while they stand still, and then hostmux can do nothing
    /// for them.
    fn taken(&self) -> BTreeSet<u32> {
        let vast = &self.host.vast;
        let slots = vast.paused().into_iter().flat_map(|id| vast.slots_of(id));
        slots
            .filter(|slot| !vast.renters_of(*slot).is_empty())
            .collect()
    }

    /// The renters who are paused although nobody has a GPU of theirs.
    fn paused_for_nobody(&self) -> Vec<u64> {
        let vast = &self.host.vast;
        let (mut taken, unseen) = (self.guarded(), vast.unseen());
        taken.extend(self.taken());
        let paused = vast.paused().into_iter();
        paused
            .filter(|id| !is_any_of(vast, *id, &taken))
            .filter(|id| !unseen.contains(id) && !self.forgiven.contains(id))
            .collect()
    }

    /// Vast answers again, as slowly as before.
    fn recover(&mut self) {
        self.host.vast.fault(|faults| {
            faults.refuses_destroy = None;
            faults.loses_create_answer = false;
            faults.makes_nothing = 0;
            faults.too_soon = (0, 0);
            faults.odd.clear();
        });
        self.host.vast.before_create(|_| {});
        self.mend();
        self.tell("everything is well again".to_owned());
        loop {
            for look in 0..MOST_LOOKS {
                self.host.tick(self.coordinator(), 1);
                self.tell(format!("a tick: {}", self.host.trouble()));
                self.look();
                let is_right = self.paused_for_nobody().is_empty() && self.open_ones().is_empty();
                if look >= LEAST_LOOKS && is_right {
                    break;
                }
            }
            // Another renter is no excuse for a block that is in the way as well, and
            // that shows once they leave.
            let taken = self.taken();
            if taken.is_empty() {
                break;
            }
            for slot in &taken {
                self.host.vast.finish(*slot);
            }
            LEFT_THE_WAY.fetch_add(1, Ordering::Relaxed);
            self.tell(format!("the renters of {taken:?} leave"));
        }
        let open = self.open_ones();
        assert!(open.is_empty(), "{open:?} are held and stay on offer");
        let unseen = self.host.vast.unseen().len() as u64;
        PAUSED_UNSEEN.fetch_add(unseen, Ordering::Relaxed);
        let mut forgiven = self.host.vast.paused();
        forgiven.retain(|id| self.forgiven.contains(id));
        FORGIVEN.fetch_add(forgiven.len() as u64, Ordering::Relaxed);
        let paused = self.paused_for_nobody();
        if !paused.is_empty() {
            LEFT_IN_DOUBT.fetch_add(1, Ordering::Relaxed);
            let status = self.coordinator().view(&Caller::Host).status;
            assert!(
                !status.can_take_holds && !self.guarded().is_empty(),
                "{paused:?} are paused for nobody, and nobody is told"
            );
        }
        self.can_hold_beside();
        self.host.vast.guard([]);
        for (id, _) in std::mem::take(&mut self.holds) {
            self.coordinator()
                .release_hold(&cdaq(), &id, None)
                .expect("released");
        }
        for slot in std::mem::take(&mut self.theirs) {
            self.host.others[0].finish(&Double::gpu(slot));
        }
        self.tell("everything is released".to_owned());
        for look in 0..MOST_LOOKS {
            self.host.tick(self.coordinator(), 1);
            self.tell(format!("a tick: {}", self.host.trouble()));
            let is_clear = self.paused_at_the_end().is_empty() && self.host.blocks() == 0;
            if look >= LEAST_LOOKS && is_clear {
                break;
            }
        }
        let paused = self.paused_at_the_end();
        assert!(
            paused.is_empty(),
            "{paused:?} are paused although nothing is held"
        );
        assert_eq!(self.host.blocks(), 0, "a block is left");
        self.hold_again();
    }

    /// Whether holds are granted within so many looks, and what was told if not.
    fn is_granting(&mut self) -> Result<(), String> {
        let mut trouble = String::new();
        for _ in 0..MOST_LOOKS {
            if self.coordinator().view(&Caller::Host).status.can_take_holds {
                return Ok(());
            }
            self.host.tick(self.coordinator(), 1);
            let said = self.host.trouble();
            self.tell(format!("a tick: {said}"));
            self.look();
            trouble.push_str(&said);
        }
        Err(trouble)
    }

    /// While somebody has a GPU, the next hold is refused only for a renter who does
    /// not run, and never for a new start alone.
    fn can_hold_beside(&mut self) {
        if self.guarded().is_empty() {
            return;
        }
        self.host.vast.fault(|faults| {
            faults.takes_bids_first = false;
            faults.offers_are_cut = false;
        });
        // What was still to happen during a pause happens now. Whoever leaves may have
        // been in someone's way, and that shows after a while, with a new start or
        // without.
        let is_over = Arc::new(AtomicU64::new(0));
        let last = is_over.clone();
        let step = move || last.store(1, Ordering::Relaxed);
        self.host.clock.during_sleep(step);
        while is_over.load(Ordering::Relaxed) == 0 {
            self.host.clock.sleep(Duration::from_millis(1));
        }
        for _ in 0..LEAST_LOOKS {
            self.host.tick(self.coordinator(), 1);
        }
        let before = self.is_granting();
        // What was told once is told again after a new start.
        let is_kept = std::fs::read(&self.host.proofs)
            .is_ok_and(|text| serde_json::from_slice::<Value>(&text).is_ok());
        self.restart();
        let after = self.is_granting();
        let vast = &self.host.vast;
        let mut still = vast.stopped();
        still.extend(vast.paused());
        if let Err(why) = &after {
            // A block that was made in need may have less disk than the holds want.
            let holds = self.host.disk.book().holds;
            let wanted: u64 = holds.iter().map(|hold| hold.disk_gb).sum();
            let there: f64 = vast.own(MACHINE).iter().map(|own| own.3).sum();
            let is_short = there < wanted as f64;
            assert!(
                is_short || !still.is_empty(),
                "holds are refused for no renter: {why}"
            );
            assert!(
                before.is_err() || !is_kept,
                "a new start ended what was granted: {why}"
            );
            REFUSED_FOR_SOMEONE.fetch_add(1, Ordering::Relaxed);
        } else {
            AFTER_A_START.fetch_add(1, Ordering::Relaxed);
        }
        if before.is_ok() {
            BESIDE_AGAIN.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Those who are paused when nothing is held, where only another renter is an
    /// excuse.
    fn paused_at_the_end(&self) -> Vec<u64> {
        let (vast, taken) = (&self.host.vast, self.taken());
        let paused = vast.paused().into_iter();
        paused.filter(|id| !is_any_of(vast, *id, &taken)).collect()
    }

    /// The held GPUs that are on offer.
    fn open_ones(&self) -> Vec<u32> {
        let held = self.guarded().into_iter();
        held.filter(|slot| self.host.vast.is_open(*slot)).collect()
    }

    /// Whatever happened, a free GPU can be held again without a new start. The
    /// ten minutes without a block beside a bid may still run.
    fn hold_again(&mut self) {
        self.host.vast.fault(|faults| {
            faults.takes_bids_first = false;
            // Not every machine that is cut up can be blocked in one go.
            faults.offers_are_cut = false;
        });
        // With every lag there is and long pauses, one call may be too short, and
        // someone may still come in between.
        for round in 0..12 {
            // The pauses that Vast asked for are forgotten by then too, so there
            // are a few tries each time.
            if round % 3 == 0 {
                self.host.clock.advance(Duration::from_secs(600));
            }
            self.host.tick(self.coordinator(), 3);
            let mut slots = 0..self.gpus;
            let Some(slot) = slots.find(|slot| self.host.vast.is_open(*slot)) else {
                return;
            };
            let answer = self
                .coordinator()
                .create_hold(&cdaq(), &request("last", &[slot]));
            self.tell(format!(
                "{slot} is asked for: {answer:?}; {}",
                self.host.told()
            ));
            if answer.is_ok() {
                assert!(!self.host.vast.is_open(slot));
                return;
            }
        }
        panic!("everything is well, and no hold is granted");
    }
}

/// Plays one history. The answer is what went wrong. If this computer had no
/// port left for a connection, that shows nothing, and it is played again.
fn play(seed: u64, tells: bool) -> Result<(), String> {
    let mut result = play_once(seed, tells);
    for _ in 0..5 {
        let is_void = |story: &String| story.contains("assign requested address");
        if !result.as_ref().is_err_and(is_void) {
            break;
        }
        std::thread::sleep(Duration::from_secs(15));
        result = play_once(seed, tells);
    }
    result
}

fn play_once(seed: u64, tells: bool) -> Result<(), String> {
    let mut play = Play::new(seed);
    let story = play.story.clone();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        if play.gpus > 2 && play.dice.once_in(2) {
            play.open();
        }
        for _ in 0..STEPS {
            play.step();
        }
        play.recover();
    }));
    let story = story.lock().expect("the story").join("\n");
    if tells {
        println!("{story}");
    }
    result.map_err(|_| format!("seed {seed}\n{story}"))
}

#[test]
fn nobody_is_paused_by_mistake_and_nothing_held_is_on_offer() {
    let number = |name: &str| std::env::var(name).ok()?.parse::<u64>().ok();
    if let Some(seed) = number("SEED") {
        play(seed, true).unwrap_or_else(|_| panic!("seed {seed} fails"));
        return;
    }
    let histories = number("HISTORIES").unwrap_or(HISTORIES);
    let start = SystemClock::default();
    let threads =
        std::thread::available_parallelism().map_or(1, |threads| threads.get().min(AT_ONCE));
    let (next, failed) = (AtomicU64::new(0), Mutex::new(Vec::new()));
    let work = || {
        while failed.lock().expect("the failures").is_empty() {
            let seed = next.fetch_add(1, Ordering::Relaxed);
            if seed >= histories {
                break;
            }
            if let Err(story) = play(seed, false) {
                failed.lock().expect("the failures").push(story);
            }
        }
    };
    std::thread::scope(|scope| {
        // Without another thread, those that there are play all of them.
        let start = |_| std::thread::Builder::new().spawn_scoped(scope, work).ok();
        let others: Vec<_> = (1..threads).filter_map(start).collect();
        work();
        for other in others {
            other.join().expect("no panic");
        }
    });
    let failed: Vec<String> = failed.into_inner().expect("the failures");
    let [grants, pauses, beside] =
        [&GRANTS, &PAUSES, &BESIDE_A_HOLD].map(|count| count.load(Ordering::Relaxed));
    println!(
        "{histories} histories in {:?}: {grants} grants, {pauses} renters paused, {beside} \
         of them by mistake while a hold stood, {} for a request that was refused; {} left in \
         doubt; {} starts, {} of them paused unseen; {} blocks taken away; {} older files, which \
         forgave {}; {} times one with two GPUs was paused, and {} times others left who were in the way; {} times creates made nothing, and {} \
         times they came too soon; holds were granted again {} times while one stood and {} times \
         after a new start, and refused {} times for a renter who does not run",
        start.elapsed(),
        GAVE_UP.load(Ordering::Relaxed),
        LEFT_IN_DOUBT.load(Ordering::Relaxed),
        STARTS.load(Ordering::Relaxed),
        PAUSED_UNSEEN.load(Ordering::Relaxed),
        TAKEN_AWAY.load(Ordering::Relaxed),
        OLDER_FILES.load(Ordering::Relaxed),
        FORGIVEN.load(Ordering::Relaxed),
        PAUSED_WITH_TWO.load(Ordering::Relaxed),
        LEFT_THE_WAY.load(Ordering::Relaxed),
        NEVER_LISTED.load(Ordering::Relaxed),
        TOO_SOON.load(Ordering::Relaxed),
        BESIDE_AGAIN.load(Ordering::Relaxed),
        AFTER_A_START.load(Ordering::Relaxed),
        REFUSED_FOR_SOMEONE.load(Ordering::Relaxed),
    );
    let shortest = failed.iter().min_by_key(|story| story.len());
    assert!(shortest.is_none(), "{}", shortest.expect("a story"));
    assert!(
        grants > 0
            && beside > 0
            && STARTS.load(Ordering::Relaxed) > 0
            && TAKEN_AWAY.load(Ordering::Relaxed) > 0
            && PAUSED_WITH_TWO.load(Ordering::Relaxed) > 0
            && NEVER_LISTED.load(Ordering::Relaxed) > 0
            && TOO_SOON.load(Ordering::Relaxed) > 0
            && BESIDE_AGAIN.load(Ordering::Relaxed) > 0
            && AFTER_A_START.load(Ordering::Relaxed) > 0
            && OLDER_FILES.load(Ordering::Relaxed) > 0
            && (GAVE_UP.load(Ordering::Relaxed) > 0 || !cfg!(feature = "priority")),
        "the model plays around what matters"
    );
}
