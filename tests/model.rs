//! Random histories, judged by what a host would see.
//!
//! Every history has its own machine, marketplaces, faults and callers, all
//! from one seed. It ends with everything well again, and then a request must
//! be served at once and every block must be right. `tests/support/stage.rs`
//! says what else is held against the coordinator.
//!
//! `make model` plays many more histories than `make check` does: as many as
//! `HISTORIES=<number>` says, from seed `FIRST=<number>` on, on `THREADS=<number>`
//! threads or as many as the computer has. A failure names its seed, and
//! `make model SEED=<number>` plays that one alone and prints all that happened.
//! A build with and one without the option to displace a renter play different
//! histories from the same seed.

#[path = "support/stage.rs"]
mod stage;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, Weak};
use std::thread;
use std::time::Duration;

use hostmux::adapter::{Adapter, Scope};
use hostmux::coordinator::book::{Evidence, Kind, Proof};
use hostmux::coordinator::drift::SURE;
use hostmux::coordinator::{Caller, Coordinator, HoldRequest, Outcome, Priority, Refusal, TICK};
use hostmux::names::{Class, GpuId, Marketplace, Reference};
use stage::{Dice, Gpus, Rates, STEPS, Stage};

/// The histories that `make check` plays.
const HISTORIES: u64 = 1500;
const LENGTH: usize = 50;

const PRIORITIES: &[Priority] = &[
    Priority::NeverDisplace,
    #[cfg(feature = "priority")]
    Priority::OnDemandFirst,
    #[cfg(feature = "priority")]
    Priority::OnDemandFirst,
];

struct Play {
    stage: Arc<Stage>,
    dice: Dice,
    priority: Priority,
    coordinator: Arc<Coordinator>,
    requests: usize,
    /// The last rehearsal that was released without a word, and its GPUs.
    untold: Option<(String, Gpus)>,
    /// Decides what is said of it. The other dice fall as they did without that.
    words: Dice,
    /// Decides what becomes of the steps of setup, in the same way.
    drift: Dice,
    /// Decides whether the coordinator's file is lost, in the same way.
    losses: Dice,
    /// Decides what the host sets and keeps, in the same way.
    host: Dice,
    /// Whether the machine, or the disk, goes wrong in this history.
    machine_fails: bool,
    disk_fails: bool,
}

fn set_up(seed: u64) -> Play {
    let mut dice = Dice::new(seed);
    let gpus = 1 + u32::try_from(dice.roll(4)).expect("a small number");
    let markets = 1 + dice.roll(3);
    let mut scopes: Vec<Scope> = (0..markets)
        .map(|_| [Scope::Gpu, Scope::Gpu, Scope::Machine][dice.roll(3)])
        .collect();
    // Two that both do not say which GPU is rented: what they count is only too much together.
    let mut two = Dice::new(seed.rotate_left(8) ^ 0x3C6E_F372);
    let are_two_quiet = markets > 1 && two.once_in(4);
    if are_two_quiet {
        scopes[..2].fill(Scope::Machine);
    }
    // Few things go wrong in one history, so that each fault is seen alone too.
    let mut some = |rates: &[usize]| match dice.roll(3) {
        0 => rates[dice.roll(rates.len())],
        _ => 0,
    };
    let rates = (0..markets)
        .map(|_| Rates {
            health_fails: some(&[3, 10]),
            look_fails: some(&[3, 10]),
            block_fails: some(&[1, 2, 8]),
            unblock_fails: some(&[1, 2, 8]),
            wrong_look: some(&[10]),
            late: some(&[1, 3]),
        })
        .collect();
    let priority = PRIORITIES[dice.roll(PRIORITIES.len())];
    let stage = Arc::new(Stage::new(seed, gpus, &scopes, rates));
    let mut quiet = Dice::new(seed.rotate_left(48) ^ 0x1F83_D9AB);
    for (index, (market, scope)) in stage.markets.iter().zip(&scopes).enumerate() {
        let is_quiet = *scope == Scope::Machine && quiet.once_in(2);
        if is_quiet || (are_two_quiet && index < 2) {
            market.keep_quiet(&stage.gpus.iter().cloned().collect());
        }
    }
    let mut drift = Dice::new(seed.rotate_left(32) ^ 0x5DEE_CE66);
    if drift.once_in(50) {
        stage.set_hanging();
    }
    let coordinator = stage.start(priority);
    Play {
        drift,
        machine_fails: dice.once_in(2),
        disk_fails: dice.once_in(4),
        stage,
        dice,
        priority,
        coordinator,
        requests: 0,
        untold: None,
        words: Dice::new(!seed),
        losses: Dice::new(!seed.rotate_left(32)),
        host: Dice::new(seed.rotate_left(17) ^ 0x2545_F491),
    }
}

/// Something happens on a marketplace, on the machine or to the disk.
fn event(stage: &Stage, dice: &mut Dice, machine_fails: bool, disk_fails: bool) {
    let index = dice.roll(stage.markets.len());
    let gpu = stage.gpus[dice.roll(stage.gpus.len())].clone();
    let market = &stage.markets[index];
    let one = Gpus::from([gpu.clone()]);
    let what = match dice.roll(22) {
        0..=3 => {
            let class = [Class::OnDemand, Class::Interruptible][dice.roll(2)];
            return stage.rent(index, &gpu, class);
        }
        4..=6 => {
            market.finish(&gpu);
            "finishes"
        }
        7 => {
            stage.lose_block(index, &one);
            "loses the block of"
        }
        8 => {
            market.fault(|faults| faults.never_blocks.extend(one));
            "no longer blocks"
        }
        9 | 10 => {
            market.fault(|faults| faults.never_blocks.retain(|other| *other != gpu));
            "can block"
        }
        11 => {
            let is_slow = dice.once_in(2);
            market.fault(|faults| faults.slow_to_clear = is_slow);
            market.clear();
            "clears"
        }
        12 if machine_fails => {
            // Its renter goes too. A marketplace may forget the GPU's block at
            // once, or go on showing it.
            stage.machine.lose_gpu(&gpu);
            for index in 0..stage.markets.len() {
                stage.markets[index].finish(&gpu);
                if dice.once_in(3) {
                    continue;
                }
                stage.lose_block(index, &one);
                let one = one.clone();
                stage.markets[index].fault(|faults| faults.never_blocks.extend(one));
            }
            "and all others lose, or have only on paper,"
        }
        13 if machine_fails => {
            stage.machine.return_gpus();
            for market in &stage.markets {
                market.fault(|faults| faults.never_blocks.clear());
            }
            "and all others have every GPU, not only"
        }
        14 if machine_fails => {
            let is_broken = dice.once_in(2);
            stage.machine.set_broken(is_broken);
            ["sees the machine work:", "sees the machine break:"][usize::from(is_broken)]
        }
        15 if disk_fails => {
            let is_full = dice.once_in(2);
            stage.set_disk_full(is_full);
            ["sees the disk work:", "sees the disk full:"][usize::from(is_full)]
        }
        16 | 17 => {
            let mut busy = market.busy();
            let is_busy = !busy.remove(&gpu) && dice.once_in(2);
            if is_busy {
                busy.insert(gpu.clone());
            }
            market.set_busy(&busy);
            ["no longer uses", "still uses"][usize::from(is_busy)]
        }
        18 => {
            market.unsettle();
            "is in doubt of a block, not only on"
        }
        19 => {
            // Nobody has a contract there that could start again.
            let is_empty = market.rentals().is_empty() && market.leaving().is_empty();
            let is_off = is_empty && dice.once_in(2);
            market.set_off_market(is_off);
            ["is on the market with", "is off the market with"][usize::from(is_off)]
        }
        20 | 21 => {
            // It matters only where a marketplace does not say which GPUs are rented.
            let is_named = dice.once_in(2);
            market.name(&gpu, is_named);
            ["does not say who has", "says who has"][usize::from(is_named)]
        }
        _ => return,
    };
    stage.write(format!("  watched-{} {what} {}", index + 1, gpu.as_str()));
}

/// Something undoes a step of setup or puts it right, and the coordinator looks.
fn look_at_the_steps(stage: &Stage, coordinator: &Coordinator, dice: &mut Dice) {
    for index in 0..STEPS.len() {
        if dice.once_in(3) {
            stage.change_step(index, dice.once_in(2), dice.once_in(4));
        }
    }
    stage.write("  the steps are looked at".to_owned());
    coordinator.check();
    stage.judge_steps(coordinator);
}

/// A marketplace loses a block and does not make it again.
fn lose_a_block_for_good(stage: &Stage, dice: &mut Dice) {
    let index = dice.roll(stage.markets.len());
    let gpu = stage.gpus[dice.roll(stage.gpus.len())].clone();
    let market = stage.markets[index].marketplace();
    stage.write(format!("  {market} loses {} for good", gpu.as_str()));
    let one = Gpus::from([gpu]);
    stage.lose_block(index, &one);
    stage.markets[index].fault(|faults| faults.never_blocks.extend(one));
}

fn release(stage: &Stage, coordinator: &Coordinator, id: &str, outcome: Option<Outcome>) {
    let Some(hold) = stage.takes_back(id) else {
        return;
    };
    let sharing = |of: &Coordinator| of.view(&Caller::Host).status.sharing.state;
    let before = sharing(coordinator);
    let released = coordinator.release_hold(&Caller::Host, id, outcome);
    let is_met = released
        .as_ref()
        .is_ok_and(|hold| hold.conflict_since.is_some());
    let after = sharing(coordinator);
    let is_rehearsal = hold.kind == Kind::Rehearsal;
    let has_lost = stage.has_lost_a_block(id);
    let has_failed = is_met || has_lost == Some(true) || outcome == Some(Outcome::Failed);
    // Only a block that was shown can be seen not to work.
    let has_broken = stage.has_broken_a_block(id);
    let must_fail = has_broken == Some(true) || outcome == Some(Outcome::Failed);
    if released.is_ok() && is_rehearsal && must_fail && after != Proof::Failed {
        stage.accuse("a rehearsal that went wrong is not taken for one".to_owned());
    }
    if before != Proof::Proven && after == Proof::Proven {
        let mut gpus = hold.gpus.iter();
        let is_back = !stage.was_needed(&hold.gpus)
            && stage.has_all(&hold.gpus)
            && !gpus.any(|gpu| stage.is_still_shown(gpu));
        // While others hold something, a marketplace may block too much, a GPU
        // that has gone is open for that reason, and a machine that is not on
        // the market shows nothing. Then only the host can say
        // whether the GPUs came back.
        let is_said = outcome == Some(Outcome::Passed)
            && (stage.was_any_held() || stage.is_any_off() || !stage.has_all(&hold.gpus));
        let is_shown = stage.is_all_read() && (is_back || is_said);
        let may_show = is_rehearsal || before == Proof::NotYetProven;
        let by = coordinator.view(&Caller::Host).status.sharing.shown_by;
        let is_told = by.is_some_and(|by| (by == Evidence::Rehearsal) == is_rehearsal);
        if !is_told {
            stage.accuse("what proved sharing is not told as it was".to_owned());
        }
        if has_failed || !is_shown || !may_show {
            stage.accuse("sharing is proven by a release that did not show it".to_owned());
        }
    }
    if is_rehearsal && outcome.is_none() && before != Proof::Proven && after == Proof::Proven {
        stage.accuse("a rehearsal of which nothing was said is taken for proof".to_owned());
    }
    // Open again on every marketplace is proof, whatever else is blocked there. Of a
    // rehearsal somebody has to say so, because a block can come and go and do nothing.
    let mut gpus = hold.gpus.iter();
    if released.is_ok()
        && ((is_rehearsal && outcome.is_some())
            || (hold.kind == Kind::Renter && before == Proof::NotYetProven))
        && !has_failed
        && has_lost.is_none()
        && stage.is_all_read()
        && !stage.was_needed(&hold.gpus)
        && stage.has_all(&hold.gpus)
        && !gpus.any(|gpu| stage.is_still_shown(gpu))
        && after != Proof::Proven
    {
        stage.accuse("a release that shows that sharing works is not taken for proof".to_owned());
    }
    if before != Proof::Failed && after == Proof::Failed {
        stage.set_failed_at_release(true);
        let mut gpus = hold.gpus.iter();
        let is_own = has_broken.is_some()
            || outcome == Some(Outcome::Failed)
            || gpus.any(|gpu| stage.is_still_shown(gpu));
        if !is_own {
            stage.accuse("sharing failed at a release that showed nothing wrong".to_owned());
        }
    }
    stage.write(format!("  released {id}: {}", released.is_ok()));
    stage.released(hold, released.is_ok());
}

/// Says after its release what a rehearsal showed. `is_last` says that nothing happened
/// since then.
fn say(
    stage: &Stage,
    coordinator: &Coordinator,
    (id, gpus): &(String, Gpus),
    outcome: Outcome,
    is_last: bool,
) {
    let sharing = || coordinator.view(&Caller::Host).status.sharing.state;
    let before = sharing();
    let said = coordinator.release_hold(&Caller::Host, id, Some(outcome));
    let after = sharing();
    stage.write(format!("  said of {id}: {outcome:?}, {}", said.is_ok()));
    let mut gpus = gpus.iter();
    let is_wrong = match (said.is_ok(), outcome) {
        (false, _) => is_last || before != after,
        (true, Outcome::Failed) => after != Proof::Failed,
        (true, Outcome::Passed) if before == after => false,
        (true, Outcome::Passed) => match after {
            Proof::Proven => !stage.is_all_read(),
            _ => !gpus.any(|gpu| stage.is_still_shown(gpu)),
        },
    };
    if is_wrong {
        stage.accuse(format!(
            "what is said of a rehearsal is taken wrongly: {before:?} to {after:?}"
        ));
    }
}

impl Play {
    fn event(&mut self) {
        event(
            &self.stage,
            &mut self.dice,
            self.machine_fails,
            self.disk_fails,
        );
    }

    /// Now and then, what the last rehearsal showed is said. The coordinator does not wait
    /// for it if it saw a failure by itself.
    fn say(&mut self, is_last: bool) {
        let has_failed = self.coordinator.view(&Caller::Host).status.sharing.state == Proof::Failed;
        if let Some(untold) = self.untold.clone().filter(|_| self.words.once_in(4)) {
            let outcome = [Outcome::Passed, Outcome::Passed, Outcome::Failed][self.words.roll(3)];
            let is_last = is_last && !has_failed;
            say(&self.stage, &self.coordinator, &untold, outcome, is_last);
        }
    }

    fn some_gpus(&mut self) -> Gpus {
        let gpus = self.stage.gpus.clone();
        let mut some: Gpus = gpus
            .iter()
            .filter(|_| self.dice.once_in(2))
            .cloned()
            .collect();
        if some.is_empty() {
            some.insert(gpus[self.dice.roll(gpus.len())].clone());
        }
        some
    }

    fn request(&mut self, gpus: Gpus, kind: Kind) -> HoldRequest {
        self.requests += 1;
        let reference = format!("r{}", self.requests);
        HoldRequest {
            gpus,
            disk_gb: 10 * self.dice.roll(3) as u64,
            reference: Reference::try_from(reference.as_str()).expect("a reference"),
            class: [Class::OnDemand, Class::OnDemand, Class::Interruptible][self.dice.roll(3)],
            kind,
            marketplace: (kind == Kind::Standing).then(|| self.agent()),
            wait: [Duration::ZERO, Duration::from_secs(8)][self.dice.roll(2)],
        }
    }

    /// Makes it a request that displaces a renter, if there is one to displace:
    /// it asks for their GPU and for every idle one, since those come first.
    fn aim_at_a_renter(&self, request: &mut HoldRequest) {
        let stage = &self.stage;
        let yields = |gpu: &&GpuId| {
            let mut markets = stage.markets.iter();
            markets.any(|market| market.rentals().get(*gpu) == Some(&Class::Interruptible))
        };
        let Some(gpu) = stage.gpus.iter().find(yields) else {
            return;
        };
        let idle = stage.gpus.iter().filter(|gpu| stage.is_free(gpu));
        request.gpus = idle.chain([gpu]).cloned().collect();
        request.class = Class::OnDemand;
        request.kind = Kind::Renter;
        request.marketplace = None;
        request.wait = Duration::from_secs(8);
    }

    /// Has a standing request be for any marketplace, and often for the GPUs that a renter of
    /// it has.
    fn keep(&mut self, request: &mut HoldRequest) {
        let stage = self.stage.clone();
        let watched = self.host.roll(stage.markets.len());
        let market = &stage.markets[watched];
        if self.host.once_in(2) {
            request.marketplace = Some(market.marketplace().clone());
        }
        if self.host.once_in(2) {
            return;
        }
        let holds = stage.holds();
        let renters = holds.iter().filter(|hold| hold.kind == Kind::Renter);
        let renters: Vec<_> = renters.collect();
        let rented: Gpus = market.rentals().into_keys().collect();
        if let Some(hold) = renters.get(self.host.roll(renters.len() + 1)) {
            request.marketplace = Some(hold.marketplace.clone());
            request.gpus = hold.gpus.clone();
        } else if !rented.is_empty() {
            request.marketplace = Some(market.marketplace().clone());
            request.gpus = rented;
        }
    }

    fn agent(&mut self) -> Marketplace {
        Marketplace::try_from(["cdaq", "second"][self.dice.roll(2)]).expect("a name")
    }

    /// Asks for a hold, and answers why it was refused.
    fn ask(&mut self, request: &HoldRequest) -> Option<Refusal> {
        let caller = match request.kind {
            Kind::Renter => Caller::Marketplace(self.agent()),
            Kind::Standing | Kind::Rehearsal => Caller::Host,
        };
        let stage = &self.stage;
        let holder = caller_name(&caller).or(request.marketplace.as_ref());
        stage.asks(holder, &request.gpus);
        stage.set_failed_at_release(false);
        let before = self.coordinator.view(&Caller::Host).status.sharing.state;
        let answer = self.coordinator.create_hold(&caller, request);
        stage.judge_repair(holder, answer.as_ref().err().copied());
        let after = self.coordinator.view(&Caller::Host).status.sharing.state;
        // A refusal shows nothing: who took the GPU may be shown later. A release while this
        // request waited is judged there.
        if before != Proof::Failed && after == Proof::Failed && !stage.set_failed_at_release(false)
        {
            stage.accuse("sharing failed at a request".to_owned());
        }
        match answer {
            Ok(hold) => {
                stage.write(format!("  granted {}", hold.id));
                stage.granted(&hold, request.disk_gb);
                None
            }
            Err(refusal) => {
                stage.write(format!("  refused: {refusal}"));
                stage.refused(&request.gpus, refusal);
                Some(refusal)
            }
        }
    }

    /// While a request waits, the world goes on.
    fn plan_the_wait(&mut self) {
        for _ in 0..2 {
            let (stage, coordinator): (Weak<Stage>, _) = (
                Arc::downgrade(&self.stage),
                Arc::downgrade(&self.coordinator),
            );
            let mut dice = Dice::new(self.dice.roll(usize::MAX) as u64);
            let (machine_fails, disk_fails) = (self.machine_fails, self.disk_fails);
            let mut drift = Dice::new(self.drift.roll(usize::MAX) as u64);
            self.stage.clock.during_sleep(move || {
                let (Some(stage), Some(coordinator)) = (stage.upgrade(), coordinator.upgrade())
                else {
                    return;
                };
                event(&stage, &mut dice, machine_fails, disk_fails);
                if drift.once_in(3) {
                    look_at_the_steps(&stage, &coordinator, &mut drift);
                }
                if dice.once_in(4) {
                    lose_a_block_for_good(&stage, &mut dice);
                }
                if dice.once_in(2) {
                    stage.write("  meanwhile a tick".to_owned());
                    coordinator.tick();
                }
                for hold in stage.holds() {
                    if hold.class == Class::Interruptible && dice.once_in(2) {
                        release(&stage, &coordinator, &hold.id, None);
                    }
                }
            });
        }
    }

    fn step(&mut self) {
        for _ in 0..self.dice.roll(3) {
            self.event();
        }
        match self.dice.roll(20) {
            0 => {
                self.stage.begin("the coordinator starts again".to_owned());
                if self.losses.once_in(4) {
                    self.stage.lose_the_file(&mut self.losses);
                }
                if self.host.once_in(2) {
                    // As `hostmux set priority` does.
                    self.priority = PRIORITIES[self.host.roll(PRIORITIES.len())];
                    self.stage.write(format!("  with {:?}", self.priority));
                }
                self.coordinator = self.stage.start(self.priority);
            }
            1..=5 => {
                let kinds = [Kind::Rehearsal, Kind::Rehearsal, Kind::Standing];
                let is_failed =
                    self.coordinator.view(&Caller::Host).status.sharing.state == Proof::Failed;
                // Nothing else is served until a rehearsal passes.
                let sides = if is_failed { 4 } else { 12 };
                let kind = kinds.get(self.dice.roll(sides)).copied();
                let gpus = self.some_gpus();
                let mut request = self.request(gpus, kind.unwrap_or(Kind::Renter));
                if request.kind == Kind::Standing {
                    self.keep(&mut request);
                }
                let aims = self.priority != Priority::NeverDisplace && self.dice.once_in(2);
                if aims {
                    self.aim_at_a_renter(&mut request);
                }
                self.stage.begin(format!("{request:?}"));
                self.plan_the_wait();
                let mut refusal = self.ask(&request);
                // An agent tries again at once, while what the refused request
                // asked for may still be on its way.
                while aims && refusal.is_some() && self.dice.once_in(2) {
                    let gpus = self.some_gpus();
                    let mut request = self.request(gpus, Kind::Renter);
                    self.aim_at_a_renter(&mut request);
                    self.stage.end();
                    self.stage.begin(format!("{request:?}"));
                    refusal = self.ask(&request);
                }
            }
            6..=9 => {
                let holds = self.stage.holds();
                if let Some(hold) = holds.get(self.dice.roll(holds.len().max(1))) {
                    let is_rehearsal = hold.kind == Kind::Rehearsal;
                    let outcome = (is_rehearsal && self.dice.once_in(2)).then_some(Outcome::Passed);
                    self.stage.begin(format!("release {}", hold.id));
                    release(&self.stage, &self.coordinator, &hold.id, outcome);
                    let holds = self.stage.holds();
                    let is_gone = !holds.iter().any(|it| it.id == hold.id);
                    if is_rehearsal && outcome.is_none() && is_gone {
                        self.untold = Some((hold.id.clone(), hold.gpus.clone()));
                        self.say(true);
                    }
                }
            }
            _ => {
                self.stage.begin("tick".to_owned());
                self.stage.clock.advance(TICK);
                self.coordinator.tick();
                self.say(false);
            }
        }
        self.stage.end();
        if self.drift.once_in(6) {
            self.stage.begin("time goes by".to_owned());
            self.stage.clock.advance(SURE);
            look_at_the_steps(&self.stage, &self.coordinator, &mut self.drift);
            self.coordinator.tick();
            self.stage.end();
        }
    }

    /// Everything is well again. The next request is served, and what is
    /// blocked is what should be.
    fn recover(&mut self) {
        let stage = self.stage.clone();
        stage.begin("everything is well again".to_owned());
        stage.set_rates(|rates| *rates = Rates::default());
        stage.set_disk_full(false);
        stage.machine.set_broken(false);
        stage.machine.return_gpus();
        stage.arrive();
        for market in &stage.markets {
            market.fault(|faults| *faults = Default::default());
            market.clear();
            market.set_busy(&Gpus::new());
            market.set_off_market(false);
        }
        (0..STEPS.len()).for_each(|step| stage.change_step(step, false, false));
        self.coordinator.check();
        stage.judge_steps(&self.coordinator);
        (self.machine_fails, self.disk_fails) = (false, self.disk_fails);
        if self.disk_fails || self.dice.once_in(2) {
            // A hold whose refusal could not be written down goes at a tick.
            stage.clock.advance(TICK);
            self.coordinator.tick();
        }
        // One whose renter is paused is theirs again first.
        let is_owed = |gpu: &GpuId| {
            let mut markets = stage.markets.iter();
            markets.any(|market| {
                let paused = market.paused();
                paused.contains(gpu) || (market.is_quiet() && !paused.is_empty())
            })
        };
        let mut free = stage.gpus.iter().filter(|gpu| stage.is_free(gpu));
        let free = free.find(|gpu| !is_owed(gpu)).cloned();
        if let Some(gpu) = free {
            let gpus = Gpus::from([gpu]);
            if self.coordinator.view(&Caller::Host).status.sharing.state == Proof::Failed {
                self.serve(&gpus, Kind::Rehearsal);
            }
            self.serve(&gpus, Kind::Renter);
        }
        for _ in 0..14 {
            stage.clock.advance(TICK);
            self.coordinator.tick();
        }
        stage.end();
        stage.judge_the_end();
        let status = self.coordinator.view(&Caller::Host).status;
        if !status.can_take_holds && status.sharing.state != Proof::Failed {
            stage.accuse(format!(
                "no holds are taken at the end: {:?}",
                status.repair
            ));
        }
    }

    fn serve(&mut self, gpus: &Gpus, kind: Kind) {
        let request = self.request(gpus.clone(), kind);
        if let Some(refusal) = self.ask(&request) {
            self.stage
                .accuse(format!("refused though all is well: {kind:?}, {refusal}"));
            return;
        }
        let holds = self.stage.holds();
        let id = holds.last().expect("it was granted").id.clone();
        let outcome = (kind == Kind::Rehearsal).then_some(Outcome::Passed);
        release(&self.stage, &self.coordinator, &id, outcome);
        if self.coordinator.view(&Caller::Host).status.sharing.state == Proof::Failed {
            self.stage
                .accuse("sharing failed though all is well".to_owned());
        }
    }
}

fn caller_name(caller: &Caller) -> Option<&Marketplace> {
    match caller {
        Caller::Marketplace(name) => Some(name),
        Caller::Host => None,
    }
}

/// Plays one history. The answer is what was wrong, and all that happened.
fn play(seed: u64) -> (Vec<String>, Vec<String>) {
    let mut play = set_up(seed);
    play.stage.end();
    for _ in 0..LENGTH {
        play.step();
    }
    play.recover();
    play.stage.verdict()
}

/// A hold on the last GPU, and a request for the others that has to wait for a
/// renter. `meanwhile` happens while it waits, and the disk is full from then on.
#[cfg(feature = "priority")]
fn wait_beside_a_hold(
    seed: u64,
    meanwhile: impl FnOnce(&Stage, &Coordinator, &str, &GpuId) + Send + 'static,
) -> Play {
    let priority = Priority::OnDemandFirst;
    let stage = Arc::new(Stage::new(seed, 3, &[Scope::Gpu], vec![Rates::default()]));
    let coordinator = stage.start(priority);
    let mut play = Play {
        stage: stage.clone(),
        priority,
        coordinator,
        ..set_up(seed)
    };
    let [wanted, idle, held] = &stage.gpus[..] else {
        panic!("three GPUs");
    };
    stage.markets[0].fault(|faults| faults.slow_to_clear = true);
    let request = play.request(Gpus::from([held.clone()]), Kind::Renter);
    assert_eq!(play.ask(&request), None);
    stage.end();
    let id = stage.holds()[0].id.clone();

    stage.rent(0, wanted, Class::Interruptible);
    let (there, coordinator) = (Arc::downgrade(&stage), Arc::downgrade(&play.coordinator));
    let held = held.clone();
    stage.clock.during_sleep(move || {
        let there = there.upgrade().expect("it is played");
        let coordinator = coordinator.upgrade().expect("it runs");
        there.set_disk_full(true);
        meanwhile(&there, &coordinator, &id, &held);
    });
    let mut request = play.request(Gpus::from([wanted.clone(), idle.clone()]), Kind::Renter);
    request.class = Class::OnDemand;
    request.wait = Duration::from_secs(8);
    assert!(play.ask(&request).is_some(), "seed {seed}: it was granted");
    stage.end();
    play
}

/// If the grant could not be written down, the disk may have it all the same.
/// Until that is known, the marketplace has to be told that someone has the GPUs,
/// also by a request that is made for another GPU before the caller is refused.
#[cfg(feature = "priority")]
#[test]
fn a_gpu_whose_grant_may_be_on_the_disk_is_rightly_told_as_held() {
    for seed in 1..=20 {
        let play = wait_beside_a_hold(seed, |stage, _, _, held| {
            stage.markets[0].clear();
            stage.lose_block(0, &Gpus::from([held.clone()]));
        });
        let (faults, history) = play.stage.verdict();
        assert!(faults.is_empty(), "seed {seed}: {}", history.join("\n"));
    }
}

/// A hold whose release fails was held all along, so what was asked for its GPU
/// right before the release counts.
#[cfg(feature = "priority")]
#[test]
fn what_was_asked_for_a_gpu_before_a_release_that_failed_counts() {
    for seed in 1..=20 {
        let mut play = wait_beside_a_hold(seed, |stage, coordinator, id, held| {
            let one = Gpus::from([held.clone()]);
            stage.lose_block(0, &one);
            stage.markets[0].fault(|faults| faults.never_blocks.extend(one));
            coordinator.tick();
            release(stage, coordinator, id, None);
        });
        let gpus = Gpus::from([play.stage.gpus[1].clone()]);
        let request = play.request(gpus, Kind::Renter);
        assert_eq!(play.ask(&request), Some(Refusal::StorageFailed));
        for _ in 0..4 {
            play.stage.clock.advance(TICK);
            play.coordinator.tick();
        }
        play.stage.end();
        let (faults, history) = play.stage.verdict();
        assert!(faults.is_empty(), "seed {seed}: {}", history.join("\n"));
    }
}

fn number(name: &str) -> Option<u64> {
    let text = std::env::var(name).ok().filter(|text| !text.is_empty())?;
    Some(text.parse().expect("a number"))
}

#[test]
fn whatever_goes_wrong_every_gpu_has_one_renter_and_the_host_is_told_the_truth() {
    if let Some(seed) = number("SEED") {
        let (faults, history) = play(seed);
        println!("{}", history.join("\n"));
        assert!(faults.is_empty(), "seed {seed}: {faults:#?}");
        return;
    }
    let histories = number("HISTORIES").unwrap_or(HISTORIES);
    let first = number("FIRST").unwrap_or(1);
    let threads = number("THREADS").unwrap_or_else(|| {
        thread::available_parallelism().map_or(1, |threads| threads.get() as u64)
    });
    // For each kind of fault: the seeds that had it, and what was wrong there.
    let found: Mutex<BTreeMap<String, BTreeMap<u64, String>>> = Mutex::default();
    thread::scope(|scope| {
        let start = |thread| {
            let found = &found;
            scope.spawn(move || {
                for seed in (first + thread..first + histories).step_by(threads as usize) {
                    let (faults, _) = play(seed);
                    let mut kinds = BTreeMap::new();
                    for fault in faults {
                        let kind = fault.split(':').next().unwrap_or_default().to_owned();
                        kinds.entry(kind).or_insert(fault);
                    }
                    for (kind, fault) in kinds {
                        let mut found = found.lock().unwrap();
                        found.entry(kind).or_default().insert(seed, fault);
                    }
                }
            })
        };
        let threads: Vec<_> = (0..threads).map(start).collect();
        for thread in threads {
            thread.join().expect("no panic");
        }
    });
    let found = found.into_inner().unwrap();
    if let Some(seed) = found.values().flat_map(BTreeMap::keys).min() {
        println!("{}", play(*seed).1.join("\n"));
        let lines = found.values().map(|seeds| {
            let (count, first) = (seeds.len(), seeds.iter().next());
            let (seed, fault) = first.expect("one had it");
            let some: Vec<_> = seeds.keys().take(20).map(u64::to_string).collect();
            let some = some.join(" ");
            format!("{count} times, first with seed {seed}: {fault}\n  seeds {some}")
        });
        let lines = lines.collect::<Vec<_>>().join("\n");
        panic!("{histories} histories:\n{lines}\nSEED=<number> make model plays one again");
    }
}
