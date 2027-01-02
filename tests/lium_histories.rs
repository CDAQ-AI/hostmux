//! Random orders of all that can happen to a pause on Lium, played by the real coordinator and
//! adapter against the double. Time is the test's own, so nothing here waits.
//!
//! What happens: holds and releases, answers that are behind, requests that are refused, lost, or
//! take effect late, reads that fail, a full disk, restarts, and the host's own clicks. What has to
//! hold whatever the order is in [`Play::check`] and [`Play::end`].
//!
//! Two things are left out, because nothing could tell them: an answer that still shows a pause which
//! the host lifted on Lium's page a moment ago, and one that leaves a pause out which is there for two
//! minutes.
//!
//! `HISTORIES=<number>` says how many, `FIRST=<number>` with which seed they begin, and
//! `SEED=<number>` plays one alone and shows it. Those of [`ALWAYS`] are played each time.

#![cfg(feature = "lium")]

#[path = "support/lium_host.rs"]
#[allow(dead_code)]
mod lium_host;
#[path = "../tools/liumdouble/mod.rs"]
#[allow(dead_code)]
mod liumdouble;
#[path = "support/temp.rs"]
mod temp;
#[path = "support/world.rs"]
#[allow(dead_code)]
mod world;

use std::fs;
use std::time::Duration;

use hostmux::clock::Clock;
use hostmux::coordinator::Coordinator;
use lium_host::{Host, request};
use serde_json::{Value, json};
use world::cdaq;

/// How many histories are played.
const HISTORIES: u64 = 200;
/// In these a request takes effect late, while nobody looks, and then an answer may leave its pause
/// out only for as long as that pause is there in truth.
const ALWAYS: [u64; 3] = [31_014_650, 31_004_604, 31_012_092];
/// On so many threads.
const THREADS: u64 = 4;

struct Dice(u64);

impl Dice {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn roll(&mut self, sides: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        u32::try_from((self.0 >> 11) % u64::from(sides)).expect("a small number")
    }
}

struct Play {
    dice: Dice,
    host: Host,
    coordinator: Coordinator,
    holds: Vec<String>,
    asked: usize,
    granted: usize,
    /// The host clicked Resume since the last hold was granted.
    is_opened_by_hand: bool,
    /// The pause that was there at the last check.
    before: Option<String>,
    /// A pause of the host's was there since the last time that one was told.
    is_hosts_untold: bool,
    /// A pause was told as one that may be hostmux's.
    told_unsure: bool,
    /// Since when it is as it was at the last check. Lium knows when a pause began.
    since: Duration,
    /// Lium's answers leave the pause out.
    is_shown_open: bool,
    is_loud: bool,
}

impl Play {
    fn new(seed: u64, is_loud: bool) -> Self {
        let mut dice = Dice::new(seed);
        let mut host = Host::new(2);
        host.is_alone = dice.roll(2) == 0;
        let coordinator = host.start();
        Self {
            dice,
            host,
            coordinator,
            holds: Vec::new(),
            asked: 0,
            granted: 0,
            is_opened_by_hand: false,
            before: None,
            is_hosts_untold: false,
            told_unsure: false,
            since: Duration::ZERO,
            is_shown_open: false,
            is_loud,
        }
    }

    fn say(&self, what: &str) {
        if self.is_loud {
            let now = self.host.clock.elapsed().as_secs();
            let note = fs::read_to_string(&self.host.note).unwrap_or_default();
            println!("{now:>5} {what}: {:?} {note}", self.host.lium.pause_now());
        }
    }

    /// Whether the pause that is there began so shortly before that an answer can leave it out.
    fn is_new(&self) -> bool {
        self.host.clock.elapsed() < self.since + Duration::from_secs(30)
    }

    /// Shows the node with these words for its pause, whatever is true.
    fn show(&self, when: Value, pause: Value, listing: &str) {
        let fields = [
            ("new_rentals_pause_requested_at", when),
            ("pause_id", pause),
            ("listing_state", json!(listing)),
        ];
        self.host.lium.fault(|it| it.fields = fields.into());
    }

    fn hold(&mut self) -> Result<(), String> {
        self.asked += 1;
        let slots = match (self.holds.len(), self.dice.roll(2)) {
            (0, 0) => vec![0],
            (0, _) => vec![0, 1],
            _ => vec![1],
        };
        let mut ask = request(&format!("r{}", self.asked), &slots);
        ask.disk_gb = u64::from(self.dice.roll(2)) * 10;
        let got = self.coordinator.create_hold(&cdaq(), &ask);
        self.say(&format!("hold {slots:?} {:?}", got.as_ref().map(|_| ())));
        if let Ok(hold) = got {
            self.holds.push(hold.id);
            self.granted += 1;
            self.is_opened_by_hand = false;
            if !self.host.lium.is_paused() {
                return Err("a hold is granted while anybody can rent the node".to_owned());
            }
        }
        Ok(())
    }

    fn release(&mut self) {
        if let Some(id) = self.holds.pop() {
            let released = self.coordinator.release_hold(&cdaq(), &id, None);
            self.say(&format!("release {:?}", released.as_ref().map(|_| ())));
            if released.is_err() {
                self.holds.push(id);
            }
        }
    }

    fn step(&mut self) -> Result<(), String> {
        let lium = &self.host.lium;
        let some = Duration::from_secs(u64::from(self.dice.roll(100)));
        match self.dice.roll(21) {
            0..=4 => self.hold()?,
            5..=7 => self.release(),
            8 => {
                lium.fault(|it| it.loses_answer = true);
                self.say("the next answer is lost");
            }
            9 => {
                lium.fault(|it| it.delays = Some(some));
                self.say("the next change is late");
            }
            10 => {
                let status = [403, 500][self.dice.roll(2) as usize];
                lium.fault(|it| it.set_answer = Some((status, json!({}))));
                self.say("the next change is refused");
            }
            11 if self.is_new() => {
                self.show(Value::Null, Value::Null, "listed");
                self.is_shown_open = true;
                self.say("answers from before the pause");
            }
            12 | 13 => {
                let over = lium.told_over();
                let last = over.len().min(4);
                if last > 0 {
                    let back = 1 + self.dice.roll(u32::try_from(last).expect("four"));
                    let pause = &over[over.len() - back as usize];
                    self.show(json!("2026-01-01T00:00:00Z"), json!(pause), "hidden");
                    self.say(&format!("answers that show {pause}"));
                    self.is_shown_open = false;
                }
            }
            14 => {
                let fails = self.dice.roll(2) == 0;
                let answer = fails.then(|| (503, "{}".to_owned()));
                lium.fault(|it| it.answer = answer);
                self.say("Lium fails, or no longer");
            }
            15 => {
                // Right after the next change, before anybody learns what came of it.
                lium.after_change(|lium| {
                    lium.fault(|it| it.answer = Some((503, "{}".to_owned())));
                });
                self.say("Lium fails after the next change");
            }
            16 => {
                let is_paused = lium.is_paused();
                // What was shown before then is no answer that Lium ever gave.
                lium.fault(|it| it.fields.clear());
                lium.pause_by_hand(!is_paused);
                self.is_opened_by_hand |= is_paused;
                self.say("the host clicks");
            }
            17 => {
                self.coordinator = self.host.start();
                self.say("restart");
            }
            18 => {
                // Where the note is written before it takes the old one's place.
                let way = self.host.note.with_extension("json.new");
                let done = match way.exists() {
                    true => fs::remove_dir(&way),
                    false => fs::create_dir(&way),
                };
                done.expect("a directory comes or goes");
                self.say("the disk is full, or no longer");
            }
            19 => {
                self.host.clock.advance(3 * some);
                self.say("nobody looks for a while");
            }
            _ => {
                lium.fault(|it| it.lag = some / 4);
                self.say("another lag");
            }
        }
        self.check()?;
        for _ in 0..self.dice.roll(6) {
            self.tick()?;
        }
        // What is behind catches up in the end.
        if self.dice.roll(3) == 0 {
            self.host.lium.fault(|it| it.fields.clear());
        }
        Ok(())
    }

    fn tick(&mut self) -> Result<(), String> {
        self.host.tick(&self.coordinator, 1);
        self.check()
    }

    /// Whoever has a GPU has it alone, unless the host opened the node, and what the host is told of
    /// a pause is true.
    fn check(&mut self) -> Result<(), String> {
        let lium = &self.host.lium;
        let now = lium.pause_now();
        if now.is_none() && !self.holds.is_empty() && !self.is_opened_by_hand {
            return Err("anybody can rent the node under a holder".to_owned());
        }
        let told = self.host.told();
        if !told.is_empty() {
            self.say(&told);
        }
        let by_host = |it: &Option<String>| it.as_ref().is_some_and(|it| !lium.was_asked_for(it));
        self.is_hosts_untold |= by_host(&self.before) || by_host(&now);
        let is_called_so = ["and not by hostmux", "hostmux did not make"];
        if is_called_so.iter().any(|it| told.contains(it)) {
            // It is told at the next look, and the host can have clicked again before that.
            if !std::mem::take(&mut self.is_hosts_untold) {
                return Err(format!("a pause of hostmux's is called the host's: {told}"));
            }
        }
        let is_unsure = ["may be its own", "cannot be told"];
        self.told_unsure |= is_unsure.iter().any(|it| told.contains(it));
        // The host's own pause goes by the host's click alone.
        if let Some(before) = &self.before {
            let is_kept = now.as_ref() == Some(before);
            if !lium.was_asked_for(before) && !is_kept && !self.is_opened_by_hand {
                return Err("hostmux lifted a pause of the host's".to_owned());
            }
        }
        if self.before != now {
            // A request that came late can have taken effect long before this look.
            let since = self.host.lium.paused_since();
            self.since = since.unwrap_or_else(|| self.host.clock.elapsed());
        }
        self.before = now;
        if self.is_shown_open && !self.is_new() {
            self.host.lium.fault(|it| it.fields.clear());
            self.is_shown_open = false;
        }
        Ok(())
    }

    /// Nothing goes wrong any more and nobody has a GPU. Then no pause of hostmux's is left that the
    /// host was not told of, and the next one who asks is given one.
    fn end(&mut self) -> Result<(), String> {
        self.say("all is well again");
        let way = self.host.note.with_extension("json.new");
        if way.exists() {
            fs::remove_dir(&way).expect("it goes");
        }
        self.host
            .lium
            .fault(|it| *it = liumdouble::Faults::default());
        self.host.lium.after_change(|_| {});
        while !self.holds.is_empty() {
            self.release();
            self.tick()?;
        }
        for _ in 0..40 {
            self.tick()?;
        }
        if self.host.has_pause() {
            return Err("a note stays for ever".to_owned());
        }
        if let Some(pause) = self.host.lium.pause_now() {
            if self.host.lium.was_asked_for(&pause) && !self.told_unsure {
                return Err("a pause of hostmux's stays, and nobody is told".to_owned());
            }
        }
        self.hold()?;
        match self.holds.is_empty() {
            true => Err("nobody is given a GPU any more".to_owned()),
            false => self.check(),
        }
    }
}

/// Plays one history, and gives how many holds were granted in it.
fn play(seed: u64, is_loud: bool) -> Result<usize, String> {
    let mut play = Play::new(seed, is_loud);
    for _ in 0..30 {
        play.step()?;
    }
    play.end()?;
    Ok(play.granted)
}

fn number(name: &str) -> Option<u64> {
    let text = std::env::var(name).ok().filter(|text| !text.is_empty())?;
    Some(text.parse().expect("a number"))
}

#[test]
fn whatever_happens_to_a_pause_it_is_known_whose_it_is() {
    if let Some(seed) = number("SEED") {
        play(seed, true).expect("a history without a fault");
        return;
    }
    let histories = number("HISTORIES").unwrap_or(HISTORIES);
    let begin = number("FIRST").unwrap_or(1);
    let some = |thread: u64| {
        let seeds = (begin..begin + histories).chain(ALWAYS);
        let seeds = seeds.filter(|seed| seed % THREADS == thread);
        let played = seeds.map(|seed| play(seed, false).map_err(|it| format!("{seed}: {it}")));
        played.collect::<Vec<_>>()
    };
    let played: Vec<_> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..THREADS)
            .map(|thread| scope.spawn(move || some(thread)))
            .collect();
        let ended = threads.into_iter().map(|it| it.join().expect("a thread"));
        ended.flatten().collect()
    });
    let granted: usize = played.iter().flatten().sum();
    let faults: Vec<String> = played.into_iter().filter_map(Result::err).collect();
    let shown = faults
        .iter()
        .take(20)
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        faults.is_empty(),
        "{} of {histories}:\n{shown}",
        faults.len()
    );
    assert!(
        granted as u64 > 2 * histories,
        "so few that they show little: {granted}"
    );
}
