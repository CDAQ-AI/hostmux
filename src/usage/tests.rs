use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::answer::{Answer, MOST_RENTALS, median};
use super::earnings::{Earned, Earnings, HOUR, NoStatement, Source, Statement, Till, last_used};
use super::lines::{Line, Span};
use super::money::Amount;
use super::record::{Keeper, MINUTE, RUNNING, Who};
use super::tally::{Tally, tally};
use super::{DAY, Day, KEPT_DAYS, Month, Why};
use crate::clock::{Clock, ManualClock, Timestamp};
use crate::coordinator::book::Kind;
use crate::names::{Class, GpuId, Marketplace};
use crate::temp::TempDir;

fn at(text: &str) -> Timestamp {
    Timestamp::try_from(text.to_owned()).expect("a time")
}

fn day(text: &str) -> Day {
    Day::try_from(text.to_owned()).expect("a day")
}

fn month(text: &str) -> Month {
    Month::try_from(text.to_owned()).expect("a month")
}

fn gpu(number: u32) -> GpuId {
    GpuId::try_from(format!("GPU-{number}")).expect("an id")
}

fn name(text: &str) -> Marketplace {
    Marketplace::try_from(text).expect("a name")
}

/// A machine whose record is kept, with a clock that goes on by its own steps.
struct Play {
    keeper: Keeper,
    now: Timestamp,
    elapsed: Duration,
    gpus: u32,
    open: BTreeMap<String, Span>,
}

/// One that forces nothing to the disk, which takes most of a test's time.
fn keeper(directory: &Path) -> Keeper {
    let mut keeper = Keeper::new(directory.to_owned());
    keeper.flush = |_| Ok(());
    keeper
}

impl Play {
    fn new(directory: &Path, now: &str, gpus: u32) -> Self {
        Self {
            keeper: keeper(directory),
            now: at(now),
            elapsed: Duration::ZERO,
            gpus,
            open: BTreeMap::new(),
        }
    }

    fn follow(&mut self) {
        let who = Who {
            gpus: Some((0..self.gpus).map(gpu).collect::<BTreeSet<_>>()),
            open: self.open.clone(),
        };
        self.keeper.follow(self.now, self.elapsed, who, true);
    }

    /// Goes on for so many seconds, with a look every few.
    fn go(&mut self, seconds: u64) {
        let mut left = seconds;
        while left > 0 {
            let step = left.min(30);
            left -= step;
            self.now = self.now.plus(Duration::from_secs(step));
            self.elapsed += Duration::from_secs(step);
            self.follow();
        }
    }

    fn begin(&mut self, id: &str, marketplace: &str, gpus: &[u32], kind: Kind) {
        let span = Span {
            id: id.to_owned(),
            marketplace: name(marketplace),
            gpus: gpus.iter().copied().map(gpu).collect(),
            class: Class::OnDemand,
            kind,
            since: self.now,
        };
        self.open.insert(id.to_owned(), span);
        self.follow();
    }

    fn end(&mut self, id: &str) {
        self.open.remove(id);
        self.follow();
    }

    /// The process ends, and another begins after so many seconds.
    fn restart(&mut self, seconds: u64) {
        self.keeper = keeper(self.keeper.directory());
        self.now = self.now.plus(Duration::from_secs(seconds));
        self.elapsed = Duration::ZERO;
        self.follow();
    }

    fn tally(&self, first: &str, last: &str) -> Tally {
        let live = self.keeper.extent();
        tally(self.keeper.directory(), day(first), day(last), live).expect("the record")
    }
}

/// The seconds of a marketplace's renters.
fn rented(tally: &Tally, marketplace: &str) -> u64 {
    let rented = &tally.total.rented;
    rented.get(&name(marketplace)).copied().unwrap_or(0)
}

#[test]
fn days_and_months_are_those_of_the_calendar() {
    assert_eq!(Day::from_number(0).to_string(), "1970-01-01");
    assert_eq!(Day::of(at("2028-02-29T23:59:59Z")), day("2028-02-29"));
    assert_eq!(month("2028-02").end(), at("2028-03-01T00:00:00Z").unix());
    assert_eq!(month("2026-12").next(), month("2027-01"));
    assert_eq!(month("2026-01").next(), month("2026-02"));
    for wrong in ["2026-02-30", "2026-1-01", "today", "", "../2026-01-01"] {
        assert!(Day::try_from(wrong.to_owned()).is_err(), "{wrong}");
    }
    assert!(Month::try_from("2026-13".to_owned()).is_err());
}

#[test]
fn each_second_of_each_gpu_counts_once() {
    let directory = TempDir::new();
    let mut play = Play::new(directory.path(), "2026-01-10T00:00:00Z", 3);
    play.follow();
    play.begin("kept", "cdaq", &[0, 1], Kind::Standing);
    play.go(100);
    play.begin("a", "cdaq", &[0], Kind::Renter);
    play.go(1000);
    // Two renters on one GPU: the one who came first counts.
    play.begin("b", "vast", &[0, 2], Kind::Renter);
    play.go(500);
    play.end("a");
    play.go(50);
    play.begin("t", "hostmux", &[1], Kind::Rehearsal);
    play.go(7);
    let tally = play.tally("2026-01-10", "2026-01-10");
    let all = 100 + 1000 + 500 + 50 + 7;
    assert_eq!(tally.total.recorded, all);
    assert_eq!(tally.total.all(), all * 3);
    assert_eq!(rented(&tally, "cdaq"), 1500);
    assert_eq!(rented(&tally, "vast"), 500 + 57 + 57);
    assert_eq!(tally.total.tested, 7);
    assert_eq!(tally.total.kept, 100 + (all - 7));
    assert_eq!(tally.total.idle, 1100);
    assert_eq!(tally.gaps, []);
    let ended: Vec<_> = tally.had.iter().map(|had| had.ended.is_some()).collect();
    assert_eq!(ended, [false, true, false, false]);
}

/// Nobody has to read the month before to know who had a GPU as this one began.
#[test]
fn a_rental_over_the_end_of_a_month_is_whole_in_both() {
    let directory = TempDir::new();
    let mut play = Play::new(directory.path(), "2026-01-31T23:00:00Z", 1);
    play.begin("a", "vast", &[0], Kind::Renter);
    play.go(2 * 3600);
    play.end("a");
    play.go(60);
    let january = play.tally("2026-01-01", "2026-01-31");
    assert_eq!((rented(&january, "vast"), january.total.idle), (3600, 0));
    assert_eq!(january.had[0].ended, None);
    let both = play.tally("2026-01-01", "2026-02-28");
    assert_eq!((rented(&both, "vast"), both.had.len()), (7200, 1));
    fs::remove_file(directory.path().join("2026-01.jsonl")).expect("January");
    let february = play.tally("2026-02-01", "2026-02-28");
    assert_eq!(rented(&february, "vast"), 3600);
    assert_eq!(february.had[0].span.since, at("2026-01-31T23:00:00Z"));
    assert_eq!(february.gaps, []);
}

/// The time without a coordinator is nobody's, and not idle.
#[test]
fn what_was_not_seen_is_not_recorded() {
    let directory = TempDir::new();
    let mut play = Play::new(directory.path(), "2026-01-31T20:00:00Z", 2);
    play.begin("a", "vast", &[0], Kind::Renter);
    play.begin("gone", "cdaq", &[1], Kind::Renter);
    play.go(3600);
    let before = play.tally("2026-01-31", "2026-02-02");
    // It ends uncleanly, as every end is, and comes back in another month.
    play.open.remove("gone");
    play.restart(24 * 3600);
    play.go(600);
    let after = play.tally("2026-01-31", "2026-02-02");
    assert_eq!(rented(&after, "vast"), rented(&before, "vast") + 600);
    assert_eq!(rented(&after, "cdaq"), rented(&before, "cdaq"));
    assert_eq!(after.total.idle, 600);
    let end = at("2026-01-31T21:00:00Z");
    assert_eq!(
        after.gaps,
        [(end, end.plus(Duration::from_secs(24 * 3600)))]
    );
    // Who had left by then left with the last thing that is known of them.
    let gone = after.had.iter().find(|had| had.span.id == "gone");
    assert_eq!(gone.expect("it is there").ended, Some(end));
    // One whom the coordinator still has never left.
    assert_eq!(after.had.iter().filter(|had| had.span.id == "a").count(), 1);
    // A period that begins in the gap says so, and one before the record does not.
    let gap = play.tally("2026-02-01", "2026-02-01");
    assert_eq!(gap.since, Some(at("2026-02-01T00:00:00Z")));
    assert_eq!(gap.gaps.len(), 1);
    assert_eq!(play.tally("2025-12-01", "2025-12-31"), Tally::default());
}

#[test]
fn a_machine_that_slept_recorded_nothing() {
    let directory = TempDir::new();
    let mut play = Play::new(directory.path(), "2026-01-10T00:00:00Z", 1);
    play.follow();
    play.go(600);
    play.now = play.now.plus(Duration::from_secs(5000));
    play.follow();
    play.go(60);
    let tally = play.tally("2026-01-10", "2026-01-10");
    assert_eq!((tally.total.recorded, tally.total.idle), (660, 660));
    assert_eq!(tally.gaps.len(), 1);
    assert_eq!(
        play.keeper.idle().next().expect("idle").1,
        at("2026-01-10T01:33:20Z")
    );
}

/// A clock that was wrong and is put right must not leave a record of the future.
#[test]
fn what_was_recorded_in_the_future_goes_once_the_clock_has_settled() {
    let directory = TempDir::new();
    let mut play = Play::new(directory.path(), "2031-05-05T00:00:00Z", 1);
    play.follow();
    play.go(2 * 3600);
    play.now = at("2026-01-10T00:00:00Z");
    play.follow();
    play.go(1800);
    assert!(play.keeper.error().is_some());
    assert_eq!(names(directory.path(), ".aside-"), [""; 0], "it waits");
    play.go(1800 + 60);
    assert_eq!(play.keeper.error(), None);
    assert_eq!(names(directory.path(), "2031-05.jsonl.aside-").len(), 1);
    let tally = play.tally("2026-01-10", "2026-01-10");
    assert!(tally.total.idle > 0 && tally.total.idle <= 60);
}

/// Many machines start with a clock that is wrong until it is set over the network. One look
/// with it costs none of what is there.
#[test]
fn a_clock_that_is_wrong_for_a_moment_costs_nothing_else() {
    // Behind by months, behind within the month, and ahead by hours and by a month. The last two
    // have nothing but the record itself to know it by.
    for (wrong, has_running) in [
        ("2025-06-01T00:00:00Z", true),
        ("2026-03-02T00:00:00Z", true),
        ("2026-03-20T03:00:00Z", true),
        ("2026-04-20T00:00:00Z", true),
        ("2025-06-01T00:00:00Z", false),
        ("2026-03-02T00:00:00Z", false),
    ] {
        let directory = TempDir::new();
        let mut play = Play::new(directory.path(), "2026-02-27T00:00:00Z", 1);
        play.begin("a", "vast", &[0], Kind::Renter);
        for _ in 0..21 {
            play.now = play.now.plus(Duration::from_secs(DAY));
            play.elapsed += Duration::from_secs(DAY);
            play.end("a");
            play.begin("a", "vast", &[0], Kind::Renter);
        }
        if !has_running {
            fs::remove_file(directory.path().join(RUNNING)).expect("it goes");
        }
        let before = rented(&play.tally("2026-02-27", "2026-03-31"), "vast");
        assert_eq!(before, 21 * DAY);
        let right = play.now.plus(Duration::from_secs(60));
        play.now = at(wrong);
        play.restart(0);
        play.now = right;
        play.elapsed += Duration::from_secs(30);
        play.follow();
        play.go(2 * 3600);
        assert_eq!(play.keeper.error(), None, "{wrong}");
        let tally = play.tally("2026-02-27", "2026-03-31");
        assert!(rented(&tally, "vast") >= before + 3600, "{wrong}");
        assert!(rented(&tally, "vast") <= before + 2 * 3600, "{wrong}");
        // Where the clock was hours ahead, one line said so.
        let is_ahead = wrong == "2026-03-20T03:00:00Z";
        assert_eq!(tally.aside.len(), usize::from(is_ahead), "{wrong}");
        assert!(tally.aside.iter().all(|it| it.1 == Why::Clock), "{wrong}");
    }
}

/// A clock that is behind for longer is taken for right. What lies ahead of it is out of the
/// record then, but not gone, and the reason is named. A full disk takes no part of it.
#[test]
fn what_lies_ahead_of_the_clock_is_cut_only_once_there_is_a_copy() {
    fn fails(_: &File) -> io::Result<()> {
        Err(io::Error::from(io::ErrorKind::StorageFull))
    }
    let directory = TempDir::new();
    let mut play = Play::new(directory.path(), "2026-01-01T00:00:00Z", 1);
    play.begin("a", "vast", &[0], Kind::Renter);
    for _ in 0..19 {
        play.now = play.now.plus(Duration::from_secs(DAY));
        play.elapsed += Duration::from_secs(DAY);
        play.end("a");
        play.begin("a", "vast", &[0], Kind::Renter);
    }
    let file = directory.path().join("2026-01.jsonl");
    let whole = fs::read_to_string(&file).expect("the record");
    let right = play.now;
    play.now = at("2026-01-02T00:00:00Z");
    play.restart(0);
    play.keeper.flush = fails;
    play.go(3700);
    assert_eq!(fs::read_to_string(&file).expect("the record"), whole);
    let copies = || names(directory.path(), "aside");
    assert_eq!(copies(), [""; 0]);
    play.keeper.flush = |_| Ok(());
    play.go(300);
    play.now = right.plus(Duration::from_secs(4000));
    play.go(7200);
    let [copy] = &copies()[..] else {
        panic!("{:?}", copies());
    };
    let copy = fs::read_to_string(directory.path().join(copy)).expect("the copy");
    assert_eq!(copy, whole);
    let tally = play.tally("2026-01-01", "2026-01-31");
    assert_eq!(tally.aside, [(month("2026-01"), Why::Clock, None)]);
    assert!(rented(&tally, "vast") > DAY + 7000);
}

/// While nothing changes, only the stamp of each minute knows that the record went on. That is
/// not lost either.
#[test]
fn quiet_days_are_kept_from_a_wrong_clock_too() {
    for wrong in ["2026-01-12T00:00:00Z", "2025-12-12T00:00:00Z"] {
        let directory = TempDir::new();
        let mut play = Play::new(directory.path(), "2026-01-10T00:00:00Z", 1);
        play.begin("a", "vast", &[0], Kind::Renter);
        play.now = play.now.plus(Duration::from_secs(10 * DAY));
        play.elapsed += Duration::from_secs(10 * DAY);
        play.follow();
        play.now = at(wrong);
        play.restart(0);
        play.go(3700);
        let copies = names(directory.path(), "aside");
        assert_eq!(copies.len(), 1, "{wrong}");
        let copy = fs::read_to_string(directory.path().join(&copies[0])).expect("the copy");
        assert!(copy.ends_with("{\"stopped\":{\"at\":\"2026-01-20T00:00:00Z\"}}\n"));
        // Up to the clock, it stays in the figures.
        let sum = rented(&play.tally("2026-01-01", "2026-01-31"), "vast");
        match wrong < "2026" {
            true => assert_eq!(sum, 0),
            false => assert!((2 * DAY..3 * DAY).contains(&sum), "{sum}"),
        }
    }
}

static ATTEMPTS: AtomicU64 = AtomicU64::new(0);

/// What cannot be cut is tried again, for as long as it takes. The copies of it must not fill the
/// disk that the holds need, and the attempts must not follow each other each minute.
#[test]
fn a_cut_that_fails_leaves_no_copies_behind() {
    fn fails_for_the_directory(file: &File) -> io::Result<()> {
        match file.metadata()?.is_dir() {
            true => {
                ATTEMPTS.fetch_add(1, Ordering::SeqCst);
                Err(io::Error::other("the directory"))
            }
            false => Ok(()),
        }
    }
    for is_file in [true, false] {
        let directory = TempDir::new();
        let mut play = Play::new(directory.path(), "2026-01-01T00:00:00Z", 1);
        play.begin("a", "vast", &[0], Kind::Renter);
        play.now = play.now.plus(Duration::from_secs(19 * DAY));
        play.elapsed += Duration::from_secs(19 * DAY);
        play.end("a");
        let file = directory.path().join("2026-01.jsonl");
        let whole = fs::read(&file).expect("the record");
        fs::remove_file(directory.path().join(RUNNING)).expect("it goes");
        play.now = at("2026-01-02T00:00:00Z");
        play.restart(0);
        let mode = |mode| fs::set_permissions(&file, fs::Permissions::from_mode(mode));
        if is_file {
            mode(0o400).expect("a mode");
            if OpenOptions::new().write(true).open(&file).is_ok() {
                // Root writes where it likes.
                continue;
            }
        } else {
            play.keeper.flush = fails_for_the_directory;
        }
        play.go(3 * 3600);
        assert_eq!(names(directory.path(), "aside"), [""; 0], "{is_file}");
        assert_eq!(fs::read(&file).expect("the record"), whole);
        assert!(play.keeper.error().is_some());
        // Once it works, it is done within the hour, with one copy.
        mode(0o600).expect("a mode");
        play.keeper.flush = |_| Ok(());
        play.go(3700);
        assert_eq!(play.keeper.error(), None);
        assert_eq!(names(directory.path(), "aside").len(), 1);
    }
    let attempts = ATTEMPTS.load(Ordering::SeqCst);
    assert!((3..10).contains(&attempts), "{attempts}");
}

/// A file that lies ahead of the clock can be large, and a grant waits while it is read.
#[test]
fn a_record_that_lies_ahead_is_read_once() {
    let directory = TempDir::new();
    let mut play = Play::new(directory.path(), "2026-01-20T00:00:00Z", 1);
    play.follow();
    // Without the stamp, only the record itself can say it.
    fs::remove_file(directory.path().join(RUNNING)).expect("it goes");
    play.now = at("2026-01-02T00:00:00Z");
    play.restart(0);
    let file = directory.path().join("2026-01.jsonl");
    let length = fs::metadata(&file).expect("the record").len();
    // Whoever reads this sets it aside at once.
    let other = "x\n".repeat(usize::try_from(length).expect("small"));
    fs::write(
        &file,
        &other.as_bytes()[..usize::try_from(length).expect("small")],
    )
    .expect("a file");
    play.go(1800);
    assert_eq!(names(directory.path(), "aside"), [""; 0]);
    assert!(play.keeper.error().is_some());
}

/// A clock that is wrong in another way at each start, and never right for long, removes nothing.
#[test]
fn three_wrong_months_remove_nothing() {
    let directory = TempDir::new();
    old_month(directory.path(), "2025-12");
    let mut play = Play::new(directory.path(), "2026-01-10T00:00:00Z", 1);
    play.follow();
    for wrong in ["2028-01-10", "2030-06-10", "2032-03-10", "2033-01-10"] {
        play.now = at(&format!("{wrong}T00:00:00Z"));
        play.restart(0);
        play.go(7200);
    }
    assert_eq!(names(directory.path(), ".jsonl").len(), 6);
}

/// Every line of the record with its month, wherever it is now.
fn lines_there(directory: &Path) -> BTreeSet<(String, String)> {
    let mut lines = BTreeSet::new();
    // One that was not finished holds what was never on the record.
    let is_done = |name: &String| !name.ends_with(".new");
    for name in names(directory, ".jsonl").into_iter().filter(is_done) {
        let text = fs::read_to_string(directory.join(&name)).expect("a file");
        lines.extend(text.lines().map(|it| (name[..7].to_owned(), it.to_owned())));
    }
    lines
}

/// Random histories with a clock that jumps, by little and by years, both ways, with restarts and
/// a disk that is full at times. No more is ever counted than there was, and no line that was
/// written is gone, but those of months that are older than what is kept.
#[test]
fn a_clock_that_jumps_makes_no_time_and_loses_no_line() {
    fn fails(_: &File) -> io::Result<()> {
        Err(io::Error::from(io::ErrorKind::StorageFull))
    }
    let base = at("2026-01-29T00:00:00Z").unix();
    for seed in 1..=40_u64 {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut next = move |most: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % most
        };
        let directory = TempDir::new();
        let mut play = Play::new(directory.path(), "2026-01-29T00:00:00Z", 1);
        play.follow();
        // The time that it really is, and what really was.
        let (mut real, mut idle, mut had) = (0, 0, 0);
        // A step of the clock of up to a minute cannot be told from time that went by.
        let mut unseen = 0;
        let mut count = 0;
        let mut written = BTreeSet::new();
        for _ in 0..40 {
            match next(10) {
                0..=3 => {
                    let long = 1 + next(6000);
                    match play.open.is_empty() {
                        true => idle += long,
                        false => had += long,
                    }
                    real += long;
                    let mut left = long;
                    while left > 0 {
                        let step = left.min(300);
                        left -= step;
                        play.now = play.now.plus(Duration::from_secs(step));
                        play.elapsed += Duration::from_secs(step);
                        play.follow();
                    }
                }
                4 | 5 if play.open.is_empty() => {
                    count += 1;
                    play.begin(&format!("h{count}"), "vast", &[0], Kind::Renter);
                }
                4 | 5 => {
                    play.open.clear();
                    play.follow();
                }
                6 => {
                    play.keeper.flush = match next(3) {
                        0 => fails,
                        _ => |_| Ok(()),
                    };
                }
                7 => {
                    let long = next(4000);
                    real += long;
                    play.restart(long);
                }
                _ => {
                    let most = [0, 60, 1800, 5 * 3600, 5 * DAY, 40 * DAY, 800 * DAY];
                    let most = most[usize::try_from(next(7)).expect("small")];
                    let by = next(most + 1);
                    let right = base + real;
                    let before = play.now.unix();
                    let now = match next(2) {
                        0 => right + by,
                        _ => right - by,
                    };
                    play.now = Timestamp::from_unix(now);
                    unseen += now.checked_sub(before).filter(|by| *by <= 60).unwrap_or(0);
                    match next(2) {
                        0 => play.restart(0),
                        _ => play.follow(),
                    }
                }
            }
            if play.keeper.error().is_none() {
                written.extend(lines_there(directory.path()));
            }
        }
        play.keeper.flush = |_| Ok(());
        play.go(2 * 3600);
        let there = lines_there(directory.path());
        // 400 days before the month of the first line.
        let lost = written.difference(&there);
        let lost: Vec<_> = lost.filter(|(of, _)| of.as_str() >= "2024-11").collect();
        assert!(lost.is_empty(), "{seed}: {lost:?}");
        had += if play.open.is_empty() { 0 } else { 7200 };
        idle += if play.open.is_empty() { 7200 } else { 0 };
        let mut sums = (0, 0);
        for year in 2023..=2029 {
            let tally = play.tally(&format!("{year}-01-01"), &format!("{year}-12-31"));
            assert_eq!(tally.unreadable, [], "{seed}");
            sums.0 += rented(&tally, "vast");
            sums.1 += tally.total.idle;
        }
        assert!(sums.0 <= had + unseen, "{seed}: {} of {had}", sums.0);
        assert!(sums.1 <= idle + unseen, "{seed}: {} of {idle}", sums.1);
    }
}

/// If the clock was right all the same, the time that it went back over counts once.
#[test]
fn a_clock_that_stays_behind_makes_up_no_time() {
    let directory = TempDir::new();
    let mut play = Play::new(directory.path(), "2026-01-10T00:00:00Z", 1);
    play.begin("a", "vast", &[0], Kind::Renter);
    play.go(10 * 3600);
    play.now = at("2026-01-10T05:00:00Z");
    play.restart(0);
    play.go(2 * 3600);
    let tally = play.tally("2026-01-10", "2026-01-10");
    assert!(rented(&tally, "vast") <= 7 * 3600, "{:?}", tally.total);
    assert_eq!(play.keeper.error(), None);
}

/// More changes than are kept while the disk takes none. What the end of the last run was is
/// not lost over it.
#[test]
fn too_many_changes_for_a_full_disk_count_for_nobody() {
    fn fails(_: &File) -> io::Result<()> {
        Err(io::Error::from(io::ErrorKind::StorageFull))
    }
    for is_new_run in [true, false] {
        let directory = TempDir::new();
        let mut play = Play::new(directory.path(), "2026-01-10T00:00:00Z", 1);
        play.begin("a", "vast", &[0], Kind::Renter);
        play.go(3600);
        if is_new_run {
            play.keeper = keeper(directory.path());
            play.now = play.now.plus(Duration::from_secs(DAY));
        }
        play.keeper.flush = fails;
        play.follow();
        for _ in 0..600 {
            play.end("a");
            play.go(1);
            play.begin("a", "vast", &[0], Kind::Renter);
        }
        play.keeper.flush = |_| Ok(());
        play.go(100);
        let tally = play.tally("2026-01-10", "2026-01-12");
        assert_eq!(tally.gaps.len(), 1, "{is_new_run}: {:?}", tally.gaps);
        let most = 3600 + 600 + 100;
        assert!(
            rented(&tally, "vast") <= most,
            "{is_new_run}: {}",
            rented(&tally, "vast")
        );
    }
}

/// Nobody has to come or go for it to be noticed.
#[test]
fn files_that_go_away_are_missed_within_a_minute() {
    let ways: [fn(&Path); 3] = [
        |path| fs::remove_dir_all(path).expect("it goes"),
        |path| fs::remove_file(path.join("2026-01.jsonl")).expect("it goes"),
        |path| fs::write(path.join("2026-01.jsonl"), "").expect("it is emptied"),
    ];
    for (way, spoil) in ways.into_iter().enumerate() {
        let directory = TempDir::new();
        let mut play = Play::new(directory.path(), "2026-01-10T00:00:00Z", 1);
        play.begin("a", "vast", &[0], Kind::Renter);
        play.go(300);
        spoil(directory.path());
        play.go(300);
        assert_eq!(play.keeper.error(), None, "{way}");
        let tally = play.tally("2026-01-10", "2026-01-10");
        assert!(rented(&tally, "vast") >= 200, "{way}");
    }
}

/// While somebody waits for a hold, only the lines about it are written.
#[test]
fn a_grant_waits_for_one_write_alone() {
    static WRITES: AtomicU64 = AtomicU64::new(0);
    fn counts(_: &File) -> io::Result<()> {
        WRITES.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    let directory = TempDir::new();
    let mut play = Play::new(directory.path(), "2026-01-10T00:00:00Z", 1);
    play.begin("a", "vast", &[0], Kind::Renter);
    play.keeper.flush = counts;
    let grant = |play: &mut Play| {
        play.open.clear();
        let who = Who {
            gpus: Some([gpu(0)].into()),
            open: BTreeMap::new(),
        };
        play.keeper.follow(play.now, play.elapsed, who, false);
        WRITES.swap(0, Ordering::SeqCst)
    };
    // The minute is over, so a look would write that it runs.
    play.now = play.now.plus(MINUTE);
    play.elapsed += MINUTE;
    assert_eq!(grant(&mut play), 1);
    // The clock jumped, so a look would read all of the month again.
    play.now = play.now.plus(Duration::from_secs(7200));
    assert_eq!(grant(&mut play), 0);
}

/// A GPU counts from when it was put in until it was taken out, and not while nothing was written.
#[test]
fn a_gpu_is_there_only_while_the_machine_has_it() {
    let directory = TempDir::new();
    let mut play = Play::new(directory.path(), "2026-01-10T00:00:00Z", 1);
    play.go(300);
    play.gpus = 2;
    play.go(300);
    play.gpus = 1;
    play.go(300);
    play.restart(3600);
    play.go(300);
    let tally = play.tally("2026-01-10", "2026-01-10");
    let there = |number| {
        let stretches = tally.gpus[&gpu(number)].iter();
        let long = stretches.map(|(from, to)| to.unix() - from.unix());
        long.collect::<Vec<_>>()
    };
    let [first, second] = [there(0), there(1)];
    assert_eq!(
        first.len(),
        2,
        "in two parts, for nobody wrote between: {first:?}"
    );
    assert_eq!(second, [300], "{second:?}");
    let all: u64 = first.iter().chain(&second).sum();
    assert_eq!(
        all,
        tally.total.all(),
        "no more and no less than what is counted"
    );
}

/// Another GPU, a GPU that is gone, a renter of another class, and a driver that says nothing.
#[test]
fn what_changes_beside_the_holders_is_recorded_too() {
    let directory = TempDir::new();
    let mut play = Play::new(directory.path(), "2026-01-10T00:00:00Z", 1);
    play.begin("a", "vast", &[0], Kind::Renter);
    play.go(300);
    play.gpus = 3;
    play.go(300);
    // Unreadable: those of before count.
    let who = Who {
        gpus: None,
        open: play.open.clone(),
    };
    play.now = play.now.plus(Duration::from_secs(30));
    play.elapsed += Duration::from_secs(30);
    play.keeper.follow(play.now, play.elapsed, who, true);
    play.open.get_mut("a").expect("a renter").class = Class::Interruptible;
    play.go(300);
    let tally = play.tally("2026-01-10", "2026-01-10");
    // The first look with three GPUs came 30 s after the last one with one.
    assert_eq!(tally.total.idle, 2 * (270 + 30 + 300));
    assert_eq!(rented(&tally, "vast"), 930);
    assert_eq!(tally.had.len(), 1);
    assert_eq!(tally.had[0].span.class, Class::Interruptible);
}

/// Whoever asks while lines are being written sees none of them, nor a month that began since.
#[test]
fn an_answer_ends_where_everything_is_on_the_disk() {
    let directory = TempDir::new();
    let mut play = Play::new(directory.path(), "2026-01-31T23:00:00Z", 1);
    play.follow();
    play.go(600);
    let then = play.keeper.extent();
    let before = play.tally("2026-01-31", "2026-02-01");
    play.go(60);
    play.begin("a", "vast", &[0], Kind::Renter);
    play.go(2 * 3600);
    let first = day("2026-01-31");
    let tally = tally(directory.path(), first, day("2026-02-01"), then).expect("the record");
    assert_eq!(tally, before);
}

/// A look comes after the fact. What is recorded is when it was, unless the look before it had
/// already seen that it was not so.
#[test]
fn a_rental_begins_when_it_began_and_not_when_it_was_seen() {
    let directory = TempDir::new();
    let mut play = Play::new(directory.path(), "2026-01-10T00:00:00Z", 1);
    play.follow();
    let span = |id: &str, since: &str| Span {
        id: id.to_owned(),
        marketplace: name("vast"),
        gpus: vec![gpu(0)],
        class: Class::OnDemand,
        kind: Kind::Renter,
        since: at(since),
    };
    play.open
        .insert("a".to_owned(), span("a", "2026-01-10T00:00:10Z"));
    play.go(30);
    play.end("a");
    assert_eq!(rented(&play.tally("2026-01-10", "2026-01-10"), "vast"), 20);
    play.go(30);
    play.open
        .insert("b".to_owned(), span("b", "2026-01-10T00:00:00Z"));
    play.go(30);
    assert_eq!(rented(&play.tally("2026-01-10", "2026-01-10"), "vast"), 50);
}

/// A long list is cut at its old end, says so, and changes no sum.
#[test]
fn only_the_latest_rentals_are_listed() {
    let directory = TempDir::new();
    let mut play = Play::new(directory.path(), "2026-01-10T00:00:00Z", 1);
    play.follow();
    for number in 0..MOST_RENTALS + 2 {
        play.begin(&number.to_string(), "vast", &[0], Kind::Renter);
        play.go(1);
        play.end(&number.to_string());
    }
    let day = day("2026-01-10");
    let tally = play.tally("2026-01-10", "2026-01-10");
    let answer = Answer::new((day, day), tally, None, &[], Vec::new());
    assert_eq!(answer.rentals.len(), MOST_RENTALS);
    assert_eq!(answer.rentals_left_out, 2);
    assert_eq!(answer.rentals[0].since, at("2026-01-10T00:00:02Z"));
    let sum = serde_json::to_value(&answer).expect("an answer");
    assert_eq!(sum["total"]["rented_s"]["vast"], MOST_RENTALS as u64 + 2);
}

/// Two who ask find the same damaged file, and the second must not take the new one away.
#[test]
fn a_new_record_is_not_set_aside_for_the_old_one() {
    let directory = TempDir::new();
    let mut play = Play::new(directory.path(), "2026-01-10T00:00:00Z", 1);
    play.follow();
    let file = directory.path().join("2026-01.jsonl");
    fs::write(&file, "x\ny\n").expect("a damaged file");
    let give_up = |play: &mut Play| {
        let done = play.keeper.give_up(month("2026-01"), play.now);
        done.expect("it is done");
    };
    give_up(&mut play);
    give_up(&mut play);
    play.go(60);
    give_up(&mut play);
    assert!(file.exists());
    assert_eq!(names(directory.path(), "aside").len(), 1);
}

/// A file with times that go back can be read, and counts no second twice.
#[test]
fn a_day_has_no_more_than_its_seconds() {
    let directory = TempDir::new();
    let line = |what: &str, time: &str, more: &str| {
        format!("{{\"{what}\":{{\"at\":\"2026-01-10T{time}:00Z\"{more}}}}}\n")
    };
    let state = ",\"gpus\":{\"GPU-0\":null},\"open\":[]";
    let text = "{\"record\":{\"format\":1,\"month\":\"2026-01\"}}\n".to_owned()
        + &line("state", "00:00", state)
        + &line("stopped", "20:00", "")
        + &line("state", "01:00", state)
        + &line("stopped", "21:00", "");
    fs::write(directory.path().join("2026-01.jsonl"), text).expect("a file");
    let day = day("2026-01-10");
    let tally = tally(directory.path(), day, day, None).expect("the record");
    assert_eq!(tally.total.recorded, 21 * 3600);
}

fn names(directory: &Path, part: &str) -> Vec<String> {
    let entries = fs::read_dir(directory).expect("the directory");
    let names = entries.map(|it| it.expect("a file").file_name().into_string());
    let mut names: Vec<String> = names.map(|name| name.expect("text")).collect();
    names.retain(|name| name.contains(part));
    names.sort();
    names
}

/// Only a last line that was cut short is dropped. All before it was on the disk.
#[test]
fn a_line_that_was_cut_short_costs_nothing_else() {
    let directory = TempDir::new();
    let mut play = Play::new(directory.path(), "2026-01-10T00:00:00Z", 1);
    play.begin("a", "vast", &[0], Kind::Renter);
    play.go(600);
    let file = directory.path().join("2026-01.jsonl");
    let whole = fs::read(&file).expect("the record");
    let state = whole.iter().take_while(|byte| **byte != b'\n').count() + 1;
    let state = state
        + whole[state..]
            .iter()
            .take_while(|byte| **byte != b'\n')
            .count()
        + 1;
    let line = Line::Ended {
        at: play.now,
        id: "a".to_owned(),
    };
    let line = line.text();
    let running = fs::read(directory.path().join(RUNNING)).expect("the stamp");
    for cut in (1..line.len()).step_by(11) {
        fs::write(&file, [&whole, &line.as_bytes()[..cut]].concat()).expect("a file");
        fs::write(directory.path().join(RUNNING), &running).expect("a file");
        let mut again = Play::new(directory.path(), "2026-01-10T01:00:00Z", 1);
        again.open = play.open.clone();
        again.follow();
        again.go(10);
        let tally = again.tally("2026-01-10", "2026-01-10");
        assert_eq!(rented(&tally, "vast"), 610, "{cut}");
        assert_eq!(names(directory.path(), "aside"), [""; 0], "{cut}");
    }
    // Without its second line, a file says nothing.
    fs::write(&file, &whole[..state - 1]).expect("a file");
    play.restart(60);
    assert_eq!(names(directory.path(), "aside").len(), 1);
}

#[test]
fn what_cannot_be_read_is_set_aside_and_named() {
    for (from, to) in [
        ("\"format\":1", "\"format\":2"),
        ("\"month\":\"2026-01\"", "\"month\":\"2026-03\""),
        ("{\"began\"", "{\"became\""),
        ("{\"state\"", "x{\"state\""),
    ] {
        let directory = TempDir::new();
        let mut play = Play::new(directory.path(), "2026-01-31T23:00:00Z", 1);
        play.follow();
        play.begin("a", "vast", &[0], Kind::Renter);
        play.go(1800);
        play.begin("b", "vast", &[0], Kind::Renter);
        let file = directory.path().join("2026-01.jsonl");
        let text = fs::read_to_string(&file).expect("the record");
        let spoiled = text.replacen(from, to, 1);
        assert_ne!(spoiled, text, "{from}");
        let spoil = || fs::write(&file, &spoiled).expect("a file");
        spoil();
        // Found at a start.
        play.restart(60);
        play.go(60);
        let tally = play.tally("2026-01-01", "2026-01-31");
        let resumed = at("2026-01-31T23:31:00Z");
        assert_eq!(
            tally.aside,
            [(month("2026-01"), Why::Damaged, Some(resumed))],
            "{from}"
        );
        assert_eq!(rented(&tally, "vast"), 60, "{from}");
        let aside = names(directory.path(), "aside");
        let kept = fs::read_to_string(directory.path().join(&aside[0])).expect("it is kept");
        assert_eq!(kept, spoiled);
        // Found by who asks, a month later, while another is written.
        play.go(3600);
        spoil();
        let tally = play.tally("2026-01-01", "2026-02-28");
        assert_eq!(tally.unreadable, [month("2026-01")], "{from}");
        play.keeper
            .give_up(month("2026-01"), play.now)
            .expect("a name");
        let tally = play.tally("2026-01-01", "2026-02-28");
        assert_eq!(tally.unreadable, []);
        assert_eq!(
            tally.aside,
            [(
                month("2026-01"),
                Why::Damaged,
                Some(at("2026-02-01T00:00:00Z"))
            )]
        );
        assert_eq!(names(directory.path(), "aside").len(), 2);
    }
}

static FORCED: AtomicU64 = AtomicU64::new(0);

/// The coordinator goes on when this returns, so every line is on the disk by then.
#[test]
fn a_line_is_on_the_disk_when_the_keeper_returns() {
    fn sees(file: &File) -> io::Result<()> {
        if file.metadata()?.is_file() {
            FORCED.store(file.metadata()?.len(), Ordering::SeqCst);
        }
        Ok(())
    }
    let directory = TempDir::new();
    let mut play = Play::new(directory.path(), "2026-01-10T00:00:00Z", 1);
    play.follow();
    play.keeper.flush = sees;
    let is_forced = || {
        let file = directory.path().join("2026-01.jsonl");
        FORCED.load(Ordering::SeqCst) == fs::metadata(file).expect("the record").len()
    };
    play.begin("a", "cdaq", &[0], Kind::Renter);
    assert!(is_forced());
    play.end("a");
    assert!(is_forced());
}

static FLUSHES: AtomicU64 = AtomicU64::new(0);

/// A disk that takes no write is tried again, and what happened meanwhile keeps its time.
#[test]
fn a_full_disk_loses_nothing_that_was_seen() {
    fn fails(file: &File) -> io::Result<()> {
        FLUSHES.fetch_add(1, Ordering::SeqCst);
        // Some of it may have got there.
        let length = file.metadata()?.len();
        if file.metadata()?.is_file() {
            let _ = file.set_len(length.saturating_sub(3));
        }
        Err(io::Error::from(io::ErrorKind::StorageFull))
    }
    let directory = TempDir::new();
    let mut play = Play::new(directory.path(), "2026-01-10T00:00:00Z", 1);
    play.follow();
    play.go(60);
    let works = std::mem::replace(&mut play.keeper.flush, fails);
    play.go(10);
    // Nothing changed, so nothing was to be written.
    play.begin("a", "vast", &[0], Kind::Renter);
    assert!(play.keeper.error().is_some());
    play.go(1000);
    play.end("a");
    play.go(100);
    assert!(FLUSHES.load(Ordering::SeqCst) > 10);
    // What is asked meanwhile ends with what is on the disk.
    let meanwhile = play.tally("2026-01-10", "2026-01-10");
    assert_eq!((meanwhile.total.recorded, meanwhile.total.idle), (70, 70));
    play.keeper.flush = works;
    play.go(30);
    assert_eq!(play.keeper.error(), None);
    let tally = play.tally("2026-01-10", "2026-01-10");
    assert_eq!((rented(&tally, "vast"), tally.total.idle), (1000, 200));
    assert_eq!(tally.gaps, []);

    // If the process ends before the disk is well, the time since is not recorded.
    play.keeper.flush = fails;
    play.begin("b", "vast", &[0], Kind::Renter);
    play.go(500);
    play.end("b");
    play.restart(100);
    play.go(60);
    let tally = play.tally("2026-01-10", "2026-01-10");
    assert_eq!((rented(&tally, "vast"), tally.gaps.len()), (1000, 1));
}

/// Whoever takes the files away gets a new record and no error.
#[test]
fn a_file_that_goes_away_begins_anew() {
    let directory = TempDir::new();
    let mut play = Play::new(directory.path(), "2026-01-10T00:00:00Z", 1);
    play.begin("a", "vast", &[0], Kind::Renter);
    play.go(300);
    play.keeper.clear().expect("it is cleared");
    assert_eq!(names(directory.path(), ""), [""; 0]);
    assert_eq!(play.tally("2026-01-10", "2026-01-10"), Tally::default());
    play.go(60);
    assert_eq!(rented(&play.tally("2026-01-10", "2026-01-10"), "vast"), 30);
    fs::remove_dir_all(directory.path()).expect("it goes");
    play.end("a");
    play.go(60);
    assert_eq!(play.keeper.error(), None);
    let tally = play.tally("2026-01-10", "2026-01-10");
    assert_eq!((rented(&tally, "vast"), tally.total.idle), (0, 30));
}

/// A month's file with nothing but its first lines.
fn old_month(directory: &Path, month: &str) {
    let text = format!(
        "{{\"record\":{{\"format\":1,\"month\":\"{month}\"}}}}\n\
         {{\"state\":{{\"at\":\"{month}-01T00:00:00Z\",\"gpus\":{{}},\"open\":[]}}}}\n"
    );
    fs::write(directory.join(format!("{month}.jsonl")), text).expect("a file");
}

#[test]
fn what_is_older_than_it_is_kept_goes() {
    let directory = TempDir::new();
    let path = directory.path();
    let mut play = Play::new(path, "2027-03-10T00:00:00Z", 1);
    let write = |name: &str| fs::write(path.join(name), "x").expect("a file");
    // 400 days before the first of the last three months is 2025-11-27.
    for name in [
        "2025-10.jsonl.aside-5",
        "2025-11.jsonl.aside-5",
        "earnings-vast.json.aside-1000",
        "earnings-vast.json.aside-1804636800",
        "notes.txt",
    ] {
        write(name);
    }
    for month in ["2025-10", "2025-11", "2027-01", "2027-02"] {
        old_month(path, month);
    }
    play.follow();
    play.go(3700);
    let left = [
        "2025-11.jsonl",
        "2025-11.jsonl.aside-5",
        "2027-01.jsonl",
        "2027-02.jsonl",
        "2027-03.jsonl",
        "earnings-vast.json.aside-1804636800",
        "notes.txt",
        RUNNING,
    ];
    assert_eq!(names(path, ""), left);
    play.keeper.clear().expect("it is cleared");
    assert_eq!(names(path, ""), ["notes.txt"], "what is not ours stays");
}

/// A clock that is years ahead goes as evenly as a right one, also over the end of a month. A
/// machine that really was off for so long trims again in its third month.
#[test]
fn nothing_is_too_old_because_the_clock_jumped() {
    let directory = TempDir::new();
    let path = directory.path();
    for month in ["2025-11", "2025-12"] {
        old_month(path, month);
    }
    let mut play = Play::new(path, "2026-01-10T00:00:00Z", 1);
    play.follow();
    play.go(7200);
    play.now = at("2028-01-31T20:00:00Z");
    play.restart(0);
    play.go(8 * 3600);
    let months = ["2025-11", "2025-12", "2026-01", "2028-01", "2028-02"];
    let files = |months: &[&str]| -> Vec<String> {
        months.iter().map(|it| format!("{it}.jsonl")).collect()
    };
    assert_eq!(names(path, ".jsonl"), files(&months));
    play.now = at("2028-02-29T23:59:00Z");
    play.elapsed += Duration::from_secs(28 * DAY);
    play.follow();
    play.go(7200);
    assert_eq!(
        names(path, ".jsonl"),
        files(&["2028-01", "2028-02", "2028-03"])
    );
}

/// 400 days of eight GPUs, each with several rentals a day.
#[test]
fn a_long_record_is_read_at_once() {
    let directory = TempDir::new();
    let first = day("2026-01-01");
    let mut now = Timestamp::from_unix(first.start());
    let gpus: BTreeMap<GpuId, _> = (0..8).map(|number| (gpu(number), None)).collect();
    let mut open: Vec<Option<Span>> = vec![None; 8];
    let mut file: Option<(Month, File)> = None;
    let mut count = 0;
    for step in 0..KEPT_DAYS * 24 {
        let here = Month::of(now);
        if file.as_ref().is_none_or(|(of, _)| *of != here) {
            let mut new = OpenOptions::new();
            let path = directory.path().join(here.file());
            let mut out = new.append(true).create(true).open(path).expect("a file");
            let state = Line::State {
                at: now,
                gpus: gpus.clone(),
                open: open.iter().flatten().cloned().collect(),
            };
            let head = Line::Record {
                format: 1,
                month: here,
            };
            write!(out, "{}{}", head.text(), state.text()).expect("a line");
            file = Some((here, out));
        }
        let (_, out) = file.as_mut().expect("a file");
        let place = usize::try_from(step % 8).expect("small");
        let mut text = String::new();
        if let Some(span) = open[place].take() {
            text += &Line::Ended {
                at: now,
                id: span.id,
            }
            .text();
        }
        let hold = Span {
            id: format!("cdaq-{step}"),
            marketplace: name("cdaq"),
            gpus: vec![gpu(u32::try_from(place).expect("small"))],
            class: Class::OnDemand,
            kind: Kind::Renter,
            since: now,
        };
        open[place] = Some(hold.clone());
        text += &Line::Began { at: now, hold }.text();
        count += 1;
        out.write_all(text.as_bytes()).expect("a line");
        now = now.plus(Duration::from_secs(3600));
    }
    let begin = Instant::now();
    let last = Day::from_number(first.number() + KEPT_DAYS);
    let tally = tally(directory.path(), first, last, None).expect("the record");
    let took = begin.elapsed();
    // The last one began as the record ends.
    assert_eq!(tally.had.len(), count - 1);
    assert!(tally.total.recorded >= (KEPT_DAYS * 24 - 1) * 3600);
    assert!(took < Duration::from_millis(250), "{took:?}");
}

#[test]
fn amounts_are_added_without_rounding() {
    let amount = |text: &str| Amount::try_from(text.to_owned()).expect("an amount");
    let tenth = Amount::from_number(0.1).expect("an amount");
    let sum: Amount = std::iter::repeat_n(tenth, 10).sum();
    assert_eq!(sum.to_string(), "1.00");
    assert_eq!(amount("-0.5").to_string(), "-0.50");
    assert_eq!(amount("12.3456789").to_string(), "12.3456789");
    assert_eq!(amount("12.345").rounded(2), "12.35");
    assert_eq!(amount("-12.345").rounded(2), "-12.35");
    assert_eq!(amount("0.004").rounded(0), "0");
    assert_eq!(amount("7.2").per_hour(7200), Some(amount("3.6")));
    assert_eq!(amount("7.2").per_hour(0), None);
    for wrong in ["", ".", "1.", "1e3", "+1", "1.0000000001", "--1", "nan"] {
        assert!(Amount::try_from(wrong.to_owned()).is_err(), "{wrong}");
    }
    for wrong in [f64::NAN, f64::INFINITY, 1e16] {
        assert!(Amount::from_number(wrong).is_err());
    }
    assert!(amount("100").is_near(amount("100.01"), 1));
    assert!(!amount("100").is_near(amount("100.02"), 1));
    assert_eq!(median(vec![5, 1, 9]), Some(5));
    assert_eq!(median(vec![4, 1, 9, 6]), Some(5));
    assert_eq!(median(Vec::new()), None);
}

type Said = Result<Statement, NoStatement>;

/// A marketplace that says what the test gives it.
struct Teller {
    marketplace: Marketplace,
    about: &'static str,
    is_reported: bool,
    says: Mutex<Box<dyn FnMut(Day, Day) -> Said + Send>>,
    /// How often it was told to forget what it counted itself.
    forgot: AtomicU64,
}

impl Earnings for Teller {
    fn marketplace(&self) -> &Marketplace {
        &self.marketplace
    }

    fn about(&self) -> String {
        self.about.to_owned()
    }

    fn is_reported(&self) -> bool {
        self.is_reported
    }

    fn read(&self, first: Day, last: Day) -> Said {
        self.says.lock().expect("the test")(first, last)
    }

    fn forget(&self) {
        self.forgot.fetch_add(1, Ordering::Relaxed);
    }
}

fn earned(text: &str, source: Source) -> Earned {
    Earned {
        amount: Amount::try_from(text.to_owned()).expect("an amount"),
        source,
        gpu: None,
        storage: None,
        bandwidth: None,
    }
}

fn statement(days: &[(Day, &str)], source: Source) -> Statement {
    let days = days.iter().map(|(day, text)| (*day, earned(text, source)));
    Statement {
        unit: "USD".to_owned(),
        net_of: None,
        days: days.collect(),
        balance: None,
        payouts: None,
    }
}

fn till(
    directory: &Path,
    clock: &Arc<ManualClock>,
    is_reported: bool,
    says: impl FnMut(Day, Day) -> Said + Send + 'static,
) -> Till {
    till_about("one", directory, clock, is_reported, says)
}

fn till_about(
    about: &'static str,
    directory: &Path,
    clock: &Arc<ManualClock>,
    is_reported: bool,
    says: impl FnMut(Day, Day) -> Said + Send + 'static,
) -> Till {
    let teller = Teller {
        marketplace: name("vast"),
        about,
        is_reported,
        says: Mutex::new(Box::new(says)),
        forgot: AtomicU64::new(0),
    };
    let clock: Arc<dyn Clock> = clock.clone();
    Till::new(directory.to_owned(), clock, vec![Arc::new(teller)])
}

/// A marketplace is asked once an hour at the most, whatever restarts between, and less often
/// while it refuses. What it said before stays.
#[test]
fn a_marketplace_is_asked_seldom_and_its_last_word_stays() {
    let directory = TempDir::new();
    let clock = Arc::new(ManualClock::default());
    let asked = Arc::new(Mutex::new(Vec::new()));
    let is_well = Arc::new(Mutex::new(true));
    let start = |directory: &Path| {
        let (asked, is_well, clock_there) = (asked.clone(), is_well.clone(), clock.clone());
        till(directory, &clock, true, move |first, last| {
            asked
                .lock()
                .expect("a list")
                .push((clock_there.elapsed(), first));
            match *is_well.lock().expect("a word") {
                true => Ok(statement(
                    &[(last, "1.5"), (last.back(1), "2")],
                    Source::Reported,
                )),
                false => Err(NoStatement::Failed {
                    message: "no".to_owned(),
                }),
            }
        })
    };
    let run = |till: &Till, minutes: u32| {
        for _ in 0..minutes {
            till.look();
            clock.advance(Duration::from_secs(60));
        }
    };
    let count = || asked.lock().expect("a list").len();
    let first = start(directory.path());
    run(&first, 30);
    assert_eq!(count(), 1);
    drop(first);
    let second = start(directory.path());
    run(&second, 29);
    assert_eq!(count(), 1, "the last run asked just now");
    run(&second, 2);
    assert_eq!(count(), 2);
    let today = Day::of(clock.now());
    let firsts: Vec<Day> = asked
        .lock()
        .expect("a list")
        .iter()
        .map(|it| it.1)
        .collect();
    assert_eq!(firsts, [today.back(KEPT_DAYS), today.back(35)]);

    *is_well.lock().expect("a word") = false;
    let read_at = second.kept()[0].read_at;
    asked.lock().expect("a list").clear();
    run(&second, 24 * 60);
    let kept = &second.kept()[0];
    assert_eq!(kept.read_at, read_at);
    assert_eq!(kept.statement.as_ref().expect("the figures").days.len(), 2);
    assert!(kept.trouble.is_some());
    let times: Vec<Duration> = asked
        .lock()
        .expect("a list")
        .iter()
        .map(|it| it.0)
        .collect();
    let pauses: Vec<u64> = times
        .windows(2)
        .map(|two| (two[1] - two[0]).as_secs() / HOUR.as_secs())
        .collect();
    assert_eq!(pauses, [1, 2, 4, 8]);

    // A restart shows the same, and the first good answer ends it.
    *is_well.lock().expect("a word") = true;
    let third = start(directory.path());
    assert_eq!(third.kept(), second.kept());
    run(&third, 61);
    let kept = &third.kept()[0];
    assert_eq!(kept.trouble, None);
    let days = &kept.statement.as_ref().expect("the figures").days;
    let today = Day::of(clock.now());
    assert!(days.keys().eq([&today.back(1), &today]), "{days:?}");
}

#[test]
fn a_marketplace_with_figures_of_its_own_is_never_estimated() {
    let directory = TempDir::new();
    let clock = Arc::new(ManualClock::default());
    let guess = |_, last| Ok(statement(&[(last, "1")], Source::Estimated));
    let own = till(directory.path(), &clock, true, guess);
    own.look();
    assert_eq!(own.kept()[0].statement, None);
    assert!(own.kept()[0].trouble.is_some());
    let other = TempDir::new();
    let none = till(other.path(), &clock, false, guess);
    none.look();
    assert!(none.kept()[0].statement.is_some());
}

/// A write that was cut leaves the old file, and one that makes no sense is set aside.
#[test]
fn kept_earnings_survive_a_cut_write() {
    let directory = TempDir::new();
    let clock = Arc::new(ManualClock::default());
    let says = |_, last| Ok(statement(&[(last, "1")], Source::Reported));
    let before = till(directory.path(), &clock, true, says);
    before.look();
    let file = directory.path().join("earnings-vast.json");
    let whole = fs::read(&file).expect("the file");
    fs::write(
        directory.path().join("earnings-vast.json.new"),
        &whole[..40],
    )
    .expect("a cut");
    let after = till(directory.path(), &clock, true, says);
    assert_eq!(after.kept(), before.kept());
    fs::write(&file, &whole[..40]).expect("a damaged file");
    let after = till(directory.path(), &clock, true, says);
    assert_eq!(after.kept()[0].statement, None);
    assert_eq!(names(directory.path(), "aside").len(), 1);
}

/// What was said of another machine is not this one's.
#[test]
fn what_was_said_about_something_else_is_not_shown() {
    let directory = TempDir::new();
    let clock = Arc::new(ManualClock::default());
    let says = |_, last| Ok(statement(&[(last, "1")], Source::Reported));
    let before = till(directory.path(), &clock, true, says);
    before.look();
    let other = till_about("another", directory.path(), &clock, true, says);
    assert_eq!(other.kept()[0].statement, None);
}

/// Once nobody asks any more, the figures go when they are as old as the record can be.
#[test]
fn old_earnings_go_when_nobody_asks_any_more() {
    let directory = TempDir::new();
    let clock = Arc::new(ManualClock::default());
    let says = |_, last| Ok(statement(&[(last, "1")], Source::Reported));
    till(directory.path(), &clock, true, says).look();
    let is_there = || !names(directory.path(), "earnings-vast").is_empty();
    // 400 days and a bit after 2026-01-01.
    for (first, last, is_kept) in [
        ("2026-12", "2027-01", true),
        ("2027-02", "2027-03", true),
        ("2027-03", "2027-04", false),
    ] {
        for month in [first, last] {
            old_month(directory.path(), month);
        }
        let now = Month::next(month(last));
        let mut play = Play::new(directory.path(), &format!("{now}-02T00:00:00Z"), 1);
        play.follow();
        play.go(3700);
        assert_eq!(is_there(), is_kept, "{now}");
    }
}

/// A marketplace that only fails does not keep its old figures for ever either.
#[test]
fn old_figures_go_while_every_read_fails() {
    let directory = TempDir::new();
    let clock = Arc::new(ManualClock::default());
    let mut is_first = true;
    let till = till(
        directory.path(),
        &clock,
        true,
        move |first, last| match std::mem::take(&mut is_first) {
            true => Ok(statement(&[(first, "1"), (last, "1")], Source::Reported)),
            false => Err(NoStatement::Failed {
                message: "no".to_owned(),
            }),
        },
    );
    let left = |hours: u64| {
        clock.advance(Duration::from_secs(hours * 3600));
        till.look();
        till.kept()[0]
            .statement
            .as_ref()
            .expect("figures")
            .days
            .len()
    };
    assert_eq!(left(0), 2);
    assert_eq!(left(1), 2, "no month says that anything is old");
    // The first figure is of 2024-11-27, and the last one of 2026-01-01.
    for month in ["2026-01", "2026-02", "2026-03"] {
        old_month(directory.path(), month);
    }
    assert_eq!(left(2), 2);
    old_month(directory.path(), "2026-04");
    assert_eq!(left(4), 1);
}

/// A clock that is wrong costs no figure, whether the marketplace answers meanwhile or not. What
/// was not asked for is asked for in the one question that is due.
#[test]
fn earnings_outlast_a_wrong_clock() {
    for is_well in [false, true] {
        for wrong in [1100 * DAY, 0] {
            let directory = TempDir::new();
            let right = Arc::new(ManualClock::default());
            right.advance(Duration::from_secs(365 * DAY));
            let other = Arc::new(ManualClock::default());
            other.advance(Duration::from_secs(wrong));
            let asked = Arc::new(Mutex::new(Vec::new()));
            let start = |clock: &Arc<ManualClock>, is_well: bool| {
                let asked = asked.clone();
                till(directory.path(), clock, true, move |first, last| {
                    asked.lock().expect("a list").push(first);
                    let days = first.number()..=last.number();
                    let days: Vec<_> = days.map(|day| (Day::from_number(day), "1")).collect();
                    match is_well {
                        true => Ok(statement(&days, Source::Reported)),
                        false => Err(NoStatement::Failed {
                            message: "no".to_owned(),
                        }),
                    }
                })
            };
            let days = |till: &Till| -> BTreeSet<Day> {
                let kept = till.kept().remove(0);
                kept.statement.expect("figures").days.into_keys().collect()
            };
            let first = start(&right, true);
            first.look();
            let before = days(&first);
            assert_eq!(before.len() as u64, KEPT_DAYS + 1);
            let second = start(&other, is_well);
            // One whose clock is behind does not ask at once.
            second.look();
            other.advance(HOUR);
            second.look();
            assert!(days(&second).is_superset(&before), "{is_well} {wrong}");
            // Its age does not go by the wrong clock alone.
            let file = fs::read(directory.path().join("earnings-vast.json")).expect("a file");
            assert!(last_used(&file) >= Some(Timestamp::from_unix(Day::of(right.now()).start())));
            right.advance(Duration::from_secs(60 * DAY));
            let third = start(&right, true);
            asked.lock().expect("a list").clear();
            third.look();
            third.look();
            right.advance(HOUR);
            third.look();
            let today = Day::of(right.now());
            let all = (today.back(KEPT_DAYS).number()..=today.number()).map(Day::from_number);
            assert!(
                days(&third).is_superset(&all.collect()),
                "{is_well} {wrong}"
            );
            assert!(asked.lock().expect("a list").len() <= 2);
        }
    }
}

/// Figures in another unit replace the old ones, so the whole time is asked for again.
#[test]
fn another_unit_is_asked_for_as_a_whole() {
    let directory = TempDir::new();
    let clock = Arc::new(ManualClock::default());
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    let till = till(directory.path(), &clock, true, move |first, last| {
        let mut asked = seen.lock().expect("a list");
        asked.push(first);
        let mut said = statement(&[(last, "1")], Source::Reported);
        if asked.len() > 1 {
            said.unit = "EUR".to_owned();
        }
        Ok(said)
    });
    for _ in 0..4 {
        till.look();
        clock.advance(HOUR);
    }
    let today = Day::of(clock.now());
    let (some, all) = (today.back(35), today.back(KEPT_DAYS));
    assert_eq!(*asked.lock().expect("a list"), [all, some, all, some]);
}

/// A machine without a battery for its clock begins at the same moment each time.
#[test]
fn a_clock_that_begins_anew_at_each_start_does_not_ask_at_each() {
    let directory = TempDir::new();
    let asked = Arc::new(AtomicU64::new(0));
    for start in 0..5 {
        let clock = Arc::new(ManualClock::default());
        clock.advance(Duration::from_secs(60 - start));
        let seen = asked.clone();
        let till = till(directory.path(), &clock, true, move |_, last| {
            seen.fetch_add(1, Ordering::SeqCst);
            Ok(statement(&[(last, "1")], Source::Reported))
        });
        for _ in 0..30 {
            till.look();
            clock.advance(Duration::from_secs(60));
        }
    }
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}

/// One that counts for itself would otherwise write again what the host cleared.
#[test]
fn who_counts_for_itself_is_told_to_forget_it_when_all_is_cleared() {
    let directory = TempDir::new();
    let teller = Arc::new(Teller {
        marketplace: name("vast"),
        about: "one",
        is_reported: false,
        says: Mutex::new(Box::new(|_, last| {
            Ok(statement(&[(last, "1")], Source::Estimated))
        })),
        forgot: AtomicU64::new(0),
    });
    let clock = Arc::new(ManualClock::default());
    let till = Till::new(directory.path().to_owned(), clock, vec![teller.clone()]);
    till.look();
    assert!(till.kept()[0].statement.is_some());
    assert_eq!(teller.forgot.load(Ordering::Relaxed), 0);
    till.clear_with(|| super::clear(directory.path()))
        .expect("cleared");
    assert_eq!(teller.forgot.load(Ordering::Relaxed), 1);
    assert_eq!(till.kept()[0].statement, None);
}

/// The answer to a question that was asked before the host cleared everything is not kept.
#[test]
fn what_was_cleared_does_not_come_back_with_a_late_answer() {
    let directory = TempDir::new();
    let clock = Arc::new(ManualClock::default());
    let (tell, told) = std::sync::mpsc::channel::<()>();
    let (ask, is_asked) = std::sync::mpsc::channel::<()>();
    let till = Arc::new(till(directory.path(), &clock, true, move |_, last| {
        ask.send(()).expect("the test");
        told.recv().expect("the test");
        Ok(statement(&[(last, "1")], Source::Reported))
    }));
    std::thread::scope(|scope| {
        let looks = scope.spawn(|| till.look());
        is_asked.recv().expect("it is asked");
        till.clear_with(|| super::clear(directory.path()))
            .expect("cleared");
        tell.send(()).expect("it waits");
        looks.join().expect("it looked");
    });
    assert_eq!(till.kept()[0].statement, None);
    assert_eq!(names(directory.path(), ""), [""; 0]);
}
