//! The rental record, `usage` and the earnings, before a real coordinator at a real socket on a
//! simulated machine, and before a double of Vast.

#![cfg(feature = "usage")]

#[path = "support/fixed.rs"]
#[allow(dead_code)]
mod fixed;
#[path = "support/page.rs"]
#[allow(dead_code)]
mod page;
#[path = "support/scene.rs"]
#[allow(dead_code)]
mod scene;
#[path = "support/served.rs"]
#[allow(dead_code)]
mod served;
#[path = "support/setup.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/temp.rs"]
mod temp;
#[cfg(feature = "vast")]
#[path = "../tools/vastdouble/mod.rs"]
#[allow(dead_code)]
mod vastdouble;
#[path = "support/world.rs"]
#[allow(dead_code)]
mod world;

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::Duration;

use hostmux::Exit;
use hostmux::clock::Clock;
use hostmux::coordinator::book::Kind;
use hostmux::coordinator::{Alert, Caller, HoldRequest};
use hostmux::names::{Class, Marketplace};
use hostmux::usage::Day;
use hostmux::usage::earnings::{Earned, Earnings, NoStatement, Source, Statement};
use hostmux::usage::money::Amount;
use scene::Scene;
use serde_json::{Value, json};
use served::kit;
use support::{Typist, assert_same, run_at};
use world::{cdaq, name, tick_later};

fn row<'a>(answer: &'a Value, marketplace: &str) -> &'a Value {
    let rows = answer["marketplaces"].as_array().expect("rows");
    let row = rows.iter().find(|row| row["marketplace"] == marketplace);
    row.unwrap_or_else(|| panic!("no {marketplace} in {answer}"))
}

/// The hours are those of the holds, to the second, whatever starts anew between.
#[test]
fn the_hours_are_those_of_the_holds() {
    let mut scene = Scene::new(3);
    let began = scene.world.clock.now();
    scene.go(100);
    let one = scene.take("one", &[0, 1]);
    scene.go(3600 + 3);
    scene.world.markets[0].rent(&scene.world.gpu(2), Class::Interruptible);
    scene.coordinator.tick();
    scene.go(1000);
    scene.coordinator.tick();
    let stops = scene.world.clock.now();
    // Nobody is there for two hours, and the hold is as it was.
    scene.restart(Duration::from_secs(7200));
    scene.go(500);
    scene.release(&one);
    scene.go(60);
    scene.coordinator.tick();

    let answer = scene.json(&[]);
    // What ran before the last look, or the last word of the coordinator's, was recorded.
    let gap = &answer["not_recorded"][0];
    let from = Value::from(gap["from"].as_str().expect("a time"));
    let from: hostmux::clock::Timestamp = serde_json::from_value(from).expect("a time");
    let unseen = stops.unix() - from.unix();
    assert!(unseen <= 60, "it says each minute that it runs: {unseen}");
    let recorded = 100 + 3603 + 1000 + 560 - unseen;
    assert_eq!(answer["total"]["recorded_s"], recorded);
    assert_eq!(
        row(&answer, "cdaq")["rented_s"],
        2 * (3603 + 1000 + 500 - unseen)
    );
    assert_eq!(row(&answer, "watched-1")["rented_s"], 1000 + 560 - unseen);
    assert_eq!(answer["total"]["idle_s"], 300 + 3603 + 2 * 60);
    // How long the rental itself was is known all the same.
    assert_eq!(row(&answer, "cdaq")["median_s"], 3603 + 1000 + 7200 + 500);
    assert_eq!(row(&answer, "watched-1")["median_s"], Value::Null);
    let rentals = answer["rentals"].as_array().expect("rentals");
    assert_eq!(rentals.len(), 2);
    assert_eq!(rentals[0]["id"], json!(one));
    assert_eq!(answer["since"], json!(began));
    // The time that is missing changes no share.
    let all = recorded * 3;
    let share = row(&answer, "watched-1")["share"]
        .as_f64()
        .expect("a share");
    #[allow(clippy::cast_precision_loss)]
    let expected = (1560 - unseen) as f64 / all as f64;
    assert!((share - expected).abs() < 1e-9);
}

/// Nothing is granted or released before the line about it is there.
#[test]
fn a_grant_and_a_release_are_on_the_record_when_they_are_answered() {
    let scene = Scene::new(2);
    let id = scene.take("one", &[0]);
    let last = |scene: &Scene| scene.record().lines().last().expect("a line").to_owned();
    assert!(
        last(&scene).contains("\"began\":{\"at\":"),
        "{}",
        last(&scene)
    );
    assert!(last(&scene).contains(&id));
    scene.release(&id);
    let ended = last(&scene);
    assert!(
        ended.contains("\"ended\"") && ended.contains(&id),
        "{ended}"
    );
}

/// The record is no authority: with a disk that takes no line of it, holds go on.
#[test]
fn a_record_that_cannot_be_written_stops_no_hold() {
    let scene = Scene::new(2);
    let usage = scene.directory.path().join("usage");
    // The files first: nothing can be looked up in a directory without its `x`.
    let set = |directory, file| {
        for entry in fs::read_dir(&usage).expect("the files").flatten() {
            fs::set_permissions(entry.path(), fs::Permissions::from_mode(file)).expect("a mode");
        }
        fs::set_permissions(&usage, fs::Permissions::from_mode(directory)).expect("a mode");
    };
    scene.go(300);
    scene.world.alerts.take();
    set(0o500, 0o400);
    if fs::write(usage.join("probe"), "").is_ok() {
        // Root writes where it likes, and can test nothing here.
        return;
    }
    let one = scene.take("one", &[0]);
    scene.go(600);
    scene.release(&one);
    assert!(scene.world.markets[0].blocked().is_empty());
    scene.go(600);
    let alerts = scene.world.alerts.take();
    assert!(
        matches!(alerts[..], [Alert::UsageNotRecorded(_)]),
        "told once: {alerts:?}"
    );
    let status = scene.run(&["status"]);
    assert_eq!(status.exit, Exit::Attention);
    status.says("the rental record cannot be written");
    let run = scene.run(&["usage"]);
    run.says("THE RECORD CANNOT BE WRITTEN NOW");
    run.says("Not recorded: 20 min, from 2026-01-01T00:05:00Z to 2026-01-01T00:25:00Z.");
    // Once it can, what was seen is there with its true times.
    set(0o700, 0o600);
    scene.go(10);
    let answer = scene.json(&[]);
    assert_eq!(row(&answer, "cdaq")["rented_s"], 600);
    assert_eq!(answer["not_recorded"], json!([]));
    assert_eq!(scene.world.alerts.take(), []);
}

/// A month that lies ahead of the clock and cannot be cut costs neither a hold nor the disk.
#[test]
fn a_month_that_cannot_be_cut_stops_no_hold() {
    let mut scene = Scene::new(2);
    scene.go(300);
    let usage = scene.directory.path().join("usage");
    let file = usage.join("2026-01.jsonl");
    let text = fs::read_to_string(&file).expect("the record");
    let state = text.lines().nth(1).expect("a state");
    let ahead = state.replacen("2026-01-01T", "2026-01-20T", 1);
    assert_ne!(ahead, state);
    fs::write(&file, format!("{text}{ahead}\n")).expect("a file");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o400)).expect("a mode");
    if fs::OpenOptions::new().append(true).open(&file).is_ok() {
        // Root writes where it likes, and can test nothing here.
        return;
    }
    scene.restart(Duration::from_secs(1));
    for _ in 0..36 {
        scene.world.clock.advance(Duration::from_secs(300));
        tick_later(&scene.world, &scene.coordinator);
    }
    let names = fs::read_dir(&usage).expect("the files").flatten();
    let copies = names.filter(|it| it.file_name().to_string_lossy().contains("aside"));
    assert!(copies.count() <= 1);
    let one = scene.take("one", &[0]);
    // The holds are on a simulated disk of their own.
    let book = scene.world.disk.book();
    assert!(book.holds.iter().any(|hold| hold.id == one));
    scene.release(&one);
}

#[test]
fn status_says_since_when_a_gpu_is_idle() {
    let scene = Scene::new(2);
    let id = scene.take("one", &[0]);
    scene.go(3600);
    scene.release(&id);
    scene.go(1200);
    let status = scene.run(&["status"]);
    assert_eq!(status.exit, Exit::Ok, "{}", status.text());
    status.says("0: Simulated GPU (GPU-00000000): free, for 20 min");
    status.says("1: Simulated GPU (GPU-00000001): free, for 1 h 20 min");
    let json = scene.run(&["status", "--json"]);
    let answer: Value = serde_json::from_str(&json.out).expect("JSON");
    assert_eq!(answer["gpus"][1]["idle_since"], "2026-01-01T00:00:00Z");
    let look = scene.host.clone();
    let clock: &dyn Clock = &*scene.world.clock;
    let glance = hostmux::setup::glance::glance(&look, &kit(), Some(clock));
    let gpus = glance.gpus.expect("the GPUs");
    assert_eq!(gpus[0].says, "free, for 20 min");
}

/// What one marketplace says that the host earned there.
struct Teller(Marketplace, Source);

impl Earnings for Teller {
    fn marketplace(&self) -> &Marketplace {
        &self.0
    }

    fn is_reported(&self) -> bool {
        self.1 == Source::Reported
    }

    fn read(&self, first: Day, last: Day) -> Result<Statement, NoStatement> {
        let ten = Amount::from_number(10.0).expect("an amount");
        let days = (first.number()..=last.number()).map(|number| {
            let earned = Earned {
                amount: ten,
                source: self.1,
                gpu: Some(ten),
                storage: None,
                bandwidth: None,
            };
            (Day::from_number(number), earned)
        });
        Ok(Statement {
            unit: "USD".to_owned(),
            net_of: None,
            days: days.collect(),
            balance: Some(ten),
            payouts: None,
        })
    }
}

fn two_tellers() -> Vec<Arc<dyn Earnings>> {
    vec![
        Arc::new(Teller(name("watched-1"), Source::Reported)),
        Arc::new(Teller(name("cdaq"), Source::Estimated)),
    ]
}

/// A marketplace without a figure has a reason for it, and is never left with two dashes alone.
#[test]
fn a_marketplace_without_earnings_says_why() {
    let scene = Scene::new(2);
    scene.take("one", &[0]);
    scene.world.markets[0].rent(&scene.world.gpu(1), Class::OnDemand);
    scene.go(3600);
    let (clock, kit, person) = (&scene.world.clock, fixed::kit(), Typist::default());
    let run = run_at(clock, &scene.host, &kit, &["usage"], person, true);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    run.says("This build of hostmux reads no earnings on Alpha.");
    run.says("What Beta earned is not read. `hostmux usage earnings on watched-1` turns that on.");
    assert!(!run.out.contains("no earnings on Beta"), "{}", run.out);
}

#[test]
fn every_table_says_the_same_in_every_form() {
    let scene = Scene::with(2, two_tellers());
    let id = scene.take("one", &[0]);
    scene.world.markets[0].rent(&scene.world.gpu(1), Class::OnDemand);
    scene.go(5);
    scene
        .world
        .clock
        .advance(Duration::from_secs(2 * 86_400 - 5));
    scene.coordinator.tick();
    scene.release(&id);
    scene.go(3600);
    scene.usage.look_at_earnings();

    let run = scene.run(&["usage", "--days", "3"]);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    run.says("2026-01-01 to 2026-01-03, in days of UTC");
    let line = |start: &str| {
        let found = run.out.lines().find(|line| line.starts_with(start));
        let found = found.unwrap_or_else(|| panic!("no {start} in {}", run.out));
        found.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    // Whole days alone count for the hour: 20 USD in 48 h.
    assert_eq!(
        line("cdaq"),
        "cdaq 48.0 49.0% 1 2 d 0 h ~30.00 USD ~0.42 USD"
    );
    assert_eq!(
        line("watched-1"),
        "watched-1 49.0 50.0% 1 - 30.00 USD 0.42 USD"
    );
    assert_eq!(line("Idle"), "Idle 1.0 1.0%");
    run.says("Recorded: 2 d 1 h");
    run.says("is hostmux's estimate, because cdaq gives no figure");
    run.says("watched-1 does not say whether its fees are taken off");
    run.says("Earned together: 60.00 USD, of which 30.00 is estimated.");
    run.says("It owes the whole account 10.00 USD now");

    let run = scene.run(&[
        "usage",
        "--by-day",
        "--from",
        "2026-01-02",
        "--to",
        "2026-01-03",
    ]);
    let rows: Vec<String> = run
        .out
        .lines()
        .filter(|line| line.starts_with("2026-01-0"))
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect();
    assert_eq!(
        rows[1],
        "2026-01-02 24.0 0.0 24.0 0.0 0.0 - 10.00 USD ~10.00 USD"
    );
    assert_eq!(
        rows[2],
        "2026-01-03 0.0 0.0 1.0 0.0 1.0 - 10.00 USD ~10.00 USD"
    );

    let run = scene.run(&["usage", "--rentals"]);
    run.says("2026-01-01T00:00:00Z 2026-01-03T00:00:00Z cdaq on-demand GPU-00000000 2 d 0 h");
    run.says("2026-01-01T00:00:05Z still there watched-1 on-demand GPU-00000001");

    let csv = |args: &[&str]| scene.run(&[&["usage", "--csv"], args].concat()).out;
    let table = csv(&["--days", "3"]);
    assert!(table.contains("\ncdaq,172800,"), "{table}");
    assert!(table.contains(",30.00,30.00,USD,"), "{table}");
    let total = &scene.json(&["--days", "3"])["total"];
    let share = |field: &str| {
        let count = |field: &str| total[field].as_f64().expect("a number");
        let rented = total["rented_s"].as_object().expect("sums");
        let rented: f64 = rented.values().filter_map(Value::as_f64).sum();
        count(field) / (rented + count("kept_s") + count("tested_s") + count("idle_s"))
    };
    for (what, field) in [
        ("(kept)", "kept_s"),
        ("(tested)", "tested_s"),
        ("(idle)", "idle_s"),
    ] {
        let row = format!("\n{what},{},{:?},,,,,,,0\n", total[field], share(field));
        assert!(table.contains(&row), "{row} in {table}");
    }
    let table = csv(&["--by-day"]);
    assert!(
        table.contains("\n2026-01-02,watched-1,86400,10.00,reported,USD,0\n"),
        "{table}"
    );
    let table = csv(&["--rentals"]);
    assert!(
        table.contains("\n2026-01-01T00:00:00Z,2026-01-03T00:00:00Z,cdaq,renter,"),
        "{table}"
    );
    for table in [csv(&[]), csv(&["--by-day"]), csv(&["--rentals"])] {
        let columns = |line: &str| line.matches(',').count();
        let head = columns(table.lines().next().expect("a head"));
        assert!(table.lines().all(|line| columns(line) == head), "{table}");
    }
    let answer = scene.json(&["--days", "3"]);
    assert_eq!(answer["format"], 1);
    assert_eq!(answer["earned"][0]["estimated"], "30.00");
}

#[test]
fn options_that_do_not_go_together_are_refused() {
    let scene = Scene::new(1);
    for args in [
        &["--days", "0"][..],
        &["--days", "401"],
        &["--days", "3", "--from", "2026-01-01"],
        &["--from", "2026-01-02", "--to", "2026-01-01"],
        &["--from", "yesterday"],
        &["--from", "2020-01-01"],
        &["--json", "--csv"],
        &["--by-day", "--rentals"],
        &["--follow", "--csv"],
        &["--follow", "--days", "3"],
        &["clear", "--yes"],
        &["earnings", "on"],
        &["--json", "--json"],
    ] {
        let run = scene.run(&[&["usage"], args].concat());
        assert_eq!(run.exit, Exit::Usage, "{args:?}: {}", run.text());
        assert!(run.out.is_empty(), "{args:?}");
    }
}

/// Each change is shown once, and it ends when nobody answers any more.
#[test]
fn following_shows_each_change_once() {
    for is_json in [false, true] {
        let scene = Scene::new(2);
        let id = scene.take("one", &[0]);
        let clock = scene.world.clock.clone();
        // After its first look this happens, and after two more nobody answers.
        let (coordinator, host) = (scene.coordinator.clone(), scene.host.clone());
        let request: HoldRequest = scene.world.request("two", &[1]);
        let later = clock.clone();
        clock.during_sleep(move || {
            let two = coordinator.create_hold(&cdaq(), &request).expect("a hold");
            for id in [&two.id, &id] {
                let released = coordinator.release_hold(&Caller::Host, id, None);
                released.expect("released");
            }
            // Only now: the coordinator sleeps too. It ticks once more.
            later.during_sleep(move || coordinator.tick());
            later.during_sleep(move || host.set_coordinator(None));
        });
        let args: &[&str] = if is_json {
            &["usage", "--follow", "--json"]
        } else {
            &["usage", "--follow"]
        };
        let run = scene.run(args);
        assert_eq!(run.exit, Exit::Failed, "{}", run.text());
        let events: Vec<&str> = run.out.lines().filter(|it| it.contains("GPU-")).collect();
        assert_eq!(events.len(), 4, "{}", run.text());
        if is_json {
            let of = |line: &str| {
                let event: Value = serde_json::from_str(line).expect("JSON");
                event["event"].as_str().expect("a word").to_owned()
            };
            let words: Vec<String> = events.iter().map(|line| of(line)).collect();
            assert_eq!(words, ["began", "ended", "began", "ended"]);
        } else {
            assert!(events[0].contains("cdaq has GPU-00000000"), "{}", events[0]);
            assert!(events[1].contains("cdaq had GPU-00000000"), "{}", events[1]);
        }
    }
}

#[test]
fn the_record_goes_after_a_typed_yes_and_only_then() {
    let scene = Scene::with(1, two_tellers());
    scene.take("one", &[0]);
    scene.go(3600);
    scene.usage.look_at_earnings();
    let book = scene.world.disk.book();
    let before = scene.record();
    for lines in [&[][..], &["no"]] {
        let run = scene.type_in(&["usage", "clear"], lines);
        assert_eq!(run.exit, Exit::Attention, "{}", run.text());
        run.says("goes back to 2026-01-01T00:00:00Z");
        assert_eq!(scene.record(), before);
    }
    let run = scene.type_in(&["usage", "clear"], &["yes"]);
    assert_eq!(run.exit, Exit::Ok, "{}", run.text());
    let files = fs::read_dir(scene.directory.path().join("usage"));
    assert_eq!(files.expect("the directory").count(), 0);
    assert_eq!(scene.world.disk.book(), book, "no hold goes");
    scene.go(300);
    let answer = scene.json(&[]);
    assert_eq!(answer["since"], "2026-01-01T01:00:05Z");
    assert_eq!(answer["rentals"][0]["ended"], Value::Null);
    assert_eq!(answer["earnings"][0]["amount"], Value::Null);
}

#[test]
fn it_says_why_it_has_no_answer() {
    let scene = Scene::new(1);
    let asked = |answer: Option<(u16, Value)>| {
        let answers = answer.map(|answer| {
            let answers: hostmux::engine::simulated::Answers =
                Arc::new(move |_, _, _| Ok(answer.clone()));
            answers
        });
        scene.host.set_coordinator(answers);
        let before = scene.host.content();
        let run = scene.run(&["usage"]);
        assert_same(&scene.host.content(), &before, "usage only reads");
        run
    };
    let run = asked(Some((404, json!({}))));
    assert_eq!(run.exit, Exit::Failed);
    run.says("keeps no rental record");
    let error = json!({ "error": { "code": "usage_failed", "message": "a broken\ndisk" } });
    asked(Some((500, error))).says("a broken disk");
    asked(Some((403, json!({})))).says("Run this with `sudo`");
    assert_eq!(asked(None).exit, Exit::Failed);
}

/// A random history, compared with a sum of its own.
#[test]
fn a_random_history_adds_up() {
    let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = move |below: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % below
    };
    const AWAY: u64 = 100;
    let mut scene = Scene::new(3);
    let mut holds: BTreeMap<usize, String> = BTreeMap::new();
    let mut sum = 0;
    // How many GPUs had a renter each time that the coordinator stopped.
    let mut stops = Vec::new();
    for turn in 0..60 {
        let gpu = usize::try_from(next(3)).expect("small");
        if next(8) == 0 {
            stops.push(holds.len() as u64);
            scene.restart(Duration::from_secs(AWAY));
        } else if let Some(id) = holds.remove(&gpu) {
            scene.release(&id);
        } else {
            holds.insert(gpu, scene.take(&format!("ref-{turn}"), &[gpu]));
        }
        let long = 5 * (1 + next(60));
        scene.go(long);
        sum += long * holds.len() as u64;
    }
    let answer = scene.json(&[]);
    // What was not written down yet when it stopped is part of the gap.
    let gaps = answer["not_recorded"].as_array().expect("gaps");
    assert_eq!(gaps.len(), stops.len());
    assert!(stops.len() > 3, "a history with stops");
    for (gap, had) in gaps.iter().zip(stops) {
        let time = |name: &str| -> hostmux::clock::Timestamp {
            serde_json::from_value(gap[name].clone()).expect("a time")
        };
        let lost = time("until").unix() - time("from").unix() - AWAY;
        assert!(lost <= 60, "{gap}");
        sum -= lost * had;
    }
    assert_eq!(row(&answer, "cdaq")["rented_s"], sum);
    let total = &answer["total"];
    let all = sum + total["idle_s"].as_u64().expect("seconds");
    assert_eq!(all, 3 * total["recorded_s"].as_u64().expect("seconds"));
}

/// A day of which a part is missing does not look like a whole one in a spreadsheet either.
#[test]
fn a_spreadsheet_says_how_much_of_a_day_is_missing() {
    let mut scene = Scene::new(1);
    scene.go(3600);
    scene.restart(Duration::from_secs(7200));
    scene.go(3600);
    let day = &scene.json(&[])["days"][0];
    let missing = 4 * 3600 - day["recorded_s"].as_u64().expect("seconds");
    assert!((7200..7300).contains(&missing), "{day}");
    let table = scene.run(&["usage", "--by-day", "--csv"]).out;
    let row = format!("\n2026-01-01,(idle),{},,,,{missing}\n", day["idle_s"]);
    assert!(table.contains(&row), "{row} in {table}");
}

/// Five minutes of a record that then cannot be written any more, a renter, and thirty hours.
fn unwritten() -> Option<Scene> {
    let scene = Scene::new(1);
    scene.go(300);
    let usage = scene.directory.path().join("usage");
    for entry in fs::read_dir(&usage).expect("the files").flatten() {
        fs::set_permissions(entry.path(), fs::Permissions::from_mode(0o400)).expect("a mode");
    }
    fs::set_permissions(&usage, fs::Permissions::from_mode(0o500)).expect("a mode");
    if fs::write(usage.join("probe"), "").is_ok() {
        // Root writes where it likes, and can test nothing here.
        return None;
    }
    scene.take("one", &[0]);
    scene.go(30 * 3600);
    Some(scene)
}

/// So that the directory can be removed.
fn free(scene: &Scene) {
    let usage = scene.directory.path().join("usage");
    fs::set_permissions(usage, fs::Permissions::from_mode(0o700)).expect("a mode");
}

const TWO_DAYS: [&str; 4] = ["--from", "2026-01-01", "--to", "2026-01-02"];

/// Since the record cannot be written, nothing is known, and no table says that nobody was there.
#[test]
fn what_cannot_be_written_is_missing_in_the_table_by_day() {
    let Some(scene) = unwritten() else { return };
    let run = scene.run(&[&["usage", "--by-day"], &TWO_DAYS[..]].concat());
    free(&scene);
    let rows = run.out.lines().map(|line| {
        let words: Vec<&str> = line.split_whitespace().collect();
        words.join(" ")
    });
    let rows: Vec<String> = rows.filter(|it| it.starts_with("2026-01-0")).collect();
    assert_eq!(
        rows[1..],
        [
            "2026-01-01 0.0 0.0 0.0 0.0 0.1 23 h 55 min",
            "2026-01-02 - - - - - 6 h 5 min",
        ]
    );
    run.says("Not recorded: 1 d 6 h, from 2026-01-01T00:05:00Z to 2026-01-02T06:05:00Z.");
}

#[test]
fn what_cannot_be_written_is_missing_in_the_spreadsheet() {
    let Some(scene) = unwritten() else { return };
    let csv = |more: &[&str]| scene.run(&[&["usage", "--csv"], &TWO_DAYS[..], more].concat());
    let (days, all) = (csv(&["--by-day"]).out, csv(&[]).out);
    free(&scene);
    for row in [
        "2026-01-01,cdaq,0,,,,86100",
        "2026-01-01,(idle),300,,,,86100",
        "2026-01-02,cdaq,,,,,21900",
        "2026-01-02,(idle),,,,,21900",
    ] {
        assert!(days.lines().any(|it| it == row), "{row} in {days}");
    }
    assert!(all.contains("\n(idle),300,1.0,,,,,,,108000\n"), "{all}");
}

/// A day in a gap has a row, and so has one from before the record.
#[test]
fn each_day_that_was_asked_for_has_a_row() {
    let mut scene = Scene::new(1);
    scene.go(3600);
    scene.restart(Duration::from_secs(3 * 86_400));
    scene.go(3600);
    let run = scene.run(&["usage", "--by-day", "--days", "5"]);
    let table = scene
        .run(&["usage", "--by-day", "--csv", "--days", "5"])
        .out;
    for (day, says) in [
        ("2025-12-31", "before the record began"),
        ("2026-01-02", "1 d 0 h"),
        ("2026-01-03", "1 d 0 h"),
    ] {
        let row = run.out.lines().skip(1).find(|line| line.starts_with(day));
        let row = row.unwrap_or_else(|| panic!("{day} in {}", run.out));
        assert!(!row.contains("0.0") && row.ends_with(says), "{row}");
        let row = format!("\n{day},(idle),,,,,86400\n");
        assert!(table.contains(&row), "{row} in {table}");
    }
    // Nothing is said of a day that has not begun.
    let ahead = [
        "usage",
        "--by-day",
        "--from",
        "2026-01-03",
        "--to",
        "2026-01-09",
    ];
    assert!(!scene.run(&ahead).out.contains("2026-01-05 "));
}

/// Of a day that has not come nobody can have a figure, and nobody can say who has the GPUs.
#[test]
fn days_to_come_are_neither_missing_nor_zero() {
    let scene = Scene::with(1, two_tellers());
    scene.go(60);
    scene
        .world
        .clock
        .advance(Duration::from_secs(5 * 86_400 + 7140));
    scene.coordinator.tick();
    scene.usage.look_at_earnings();
    // The marketplace has a figure for each day that has come.
    let run = scene.run(&["usage", "--from", "2026-01-01", "--to", "2026-01-31"]);
    run.says("watched-1 says 60.00 USD as of");
    assert!(!run.out.contains("have no"), "{}", run.out);
    let ahead = ["--from", "2026-01-07", "--to", "2026-01-31"];
    for rows in [&[][..], &["--by-day"], &["--rentals"]] {
        let run = scene.run(&[&["usage"], &ahead[..], rows].concat());
        assert_eq!(run.exit, Exit::Ok);
        assert_eq!(
            run.out,
            "2026-01-07 to 2026-01-31, in days of UTC\nThis period has not begun yet.\n"
        );
    }
    let table = scene.run(&[&["usage", "--csv"], &ahead[..]].concat()).out;
    assert!(table.contains("\n(idle),,,,,,,,,\n"), "{table}");
    assert!(!table.contains('0'), "{table}");
    let days = scene.run(&[&["usage", "--csv", "--by-day"], &ahead[..]].concat());
    assert_eq!(days.out.lines().count(), 1, "{}", days.out);
    // One that began today and is still there can be there then, but nobody knows that.
    scene.take("one", &[0]);
    let rentals = scene.run(&[&["usage", "--csv", "--rentals"], &ahead[..]].concat());
    assert_eq!(rentals.out, "since,ended,marketplace,kind,class,gpus,id\n");
}

/// A marketplace that has no figure for three of its days.
struct Forgets(Teller);

impl Earnings for Forgets {
    fn marketplace(&self) -> &Marketplace {
        self.0.marketplace()
    }

    fn is_reported(&self) -> bool {
        self.0.is_reported()
    }

    fn read(&self, first: Day, last: Day) -> Result<Statement, NoStatement> {
        let mut said = self.0.read(first, last)?;
        let forgotten = ["2026-01-02", "2026-01-04", "2026-01-05"];
        said.days
            .retain(|day, _| !forgotten.contains(&day.to_string().as_str()));
        Ok(said)
    }
}

/// The days without a figure are counted up to today, and none that is still to come.
#[test]
fn a_period_that_is_partly_ahead_lacks_only_days_that_have_come() {
    let teller = Forgets(Teller(name("watched-1"), Source::Reported));
    let scene = Scene::with(1, vec![Arc::new(teller)]);
    scene.go(60);
    scene.world.clock.advance(Duration::from_secs(9 * 86_400));
    scene.coordinator.tick();
    scene.usage.look_at_earnings();
    let run = scene.run(&["usage", "--from", "2026-01-01", "--to", "2026-01-31"]);
    run.says("watched-1 says 70.00 USD as of");
    run.says(". 3 days have no figure.");
}

/// A period that is over, and of which nothing was recorded, has no hours and no count.
#[test]
fn a_spreadsheet_without_a_record_is_empty() {
    let mut scene = Scene::new(1);
    scene.go(3600);
    scene.restart(Duration::from_secs(3 * 86_400));
    scene.go(3600);
    let over = [
        "usage",
        "--csv",
        "--from",
        "2026-01-02",
        "--to",
        "2026-01-03",
    ];
    let table = scene.run(&over).out;
    for row in ["cdaq,,,,,,,,,172800", "(idle),,,,,,,,,172800"] {
        assert!(table.lines().any(|it| it == row), "{row} in {table}");
    }
}

/// A period that is over is not missing what came after it.
#[test]
fn a_past_period_that_was_recorded_lacks_nothing() {
    let scene = Scene::new(1);
    scene.go(60);
    scene
        .world
        .clock
        .advance(Duration::from_secs(3 * 86_400 - 60));
    scene.coordinator.tick();
    let past = ["usage", "--from", "2026-01-01", "--to", "2026-01-02"];
    let run = scene.run(&past);
    run.says("Recorded: 2 d 0 h");
    assert!(!run.out.contains("Not recorded"), "{}", run.out);
}

/// In the minute after midnight there is no note yet of the new day.
#[test]
fn a_day_that_has_just_begun_has_no_hours_yet() {
    let scene = Scene::new(1);
    scene.go(60);
    scene.world.clock.advance(Duration::from_secs(86_400 - 80));
    scene.coordinator.tick();
    scene.world.clock.advance(Duration::from_secs(30));
    for from in ["2026-01-01", "2026-01-02"] {
        let run = scene.run(&["usage", "--by-day", "--from", from]);
        let row = run.out.lines().skip(1);
        let row = row.filter(|it| it.starts_with("2026-01-02")).last();
        if from == "2026-01-02" && row.is_none() {
            run.says("Nothing was recorded in this period.");
            continue;
        }
        let row = row.unwrap_or_else(|| panic!("{}", run.out));
        assert!(
            !row.contains("0.0") && row.ends_with("nothing yet"),
            "{row}"
        );
    }
    let table = scene
        .run(&["usage", "--by-day", "--csv", "--days", "1"])
        .out;
    assert!(table.contains("\n2026-01-02,(idle),,,,,0\n"), "{table}");
}

/// What was set aside because of a clock was not damaged, and the host is told so.
#[test]
fn the_host_is_told_why_a_month_was_set_aside() {
    let scene = Scene::new(1);
    let directory = scene.directory.path().join("usage");
    for (name, says) in [
        ("2026-01.jsonl.aside-5", "could not be used"),
        (
            "2026-01.jsonl.aside-5-clock",
            "went further than the machine's clock",
        ),
    ] {
        fs::write(directory.join(name), "x\n").expect("a file");
        let run = scene.run(&["usage"]);
        run.says(says);
        fs::remove_file(directory.join(name)).expect("it goes");
    }
}

/// The record follows what a look finds: a renter whom one look misses is there again.
#[test]
fn a_renter_who_is_missed_once_never_left() {
    let scene = Scene::new(1);
    let gpu = scene.world.gpu(0);
    scene.world.markets[0].rent(&gpu, Class::OnDemand);
    scene.go(60);
    scene.world.markets[0].finish(&gpu);
    scene.go(5);
    let answer = scene.json(&[]);
    assert!(answer["rentals"][0]["ended"].is_string(), "{answer}");
    scene.world.markets[0].rent(&gpu, Class::OnDemand);
    scene.go(60);
    let answer = scene.json(&[]);
    assert_eq!(answer["rentals"].as_array().map(Vec::len), Some(1));
    assert_eq!(answer["rentals"][0]["ended"], Value::Null);
}

/// hostmux's own tests are no marketplace's.
#[test]
fn a_rehearsal_is_no_marketplace() {
    let scene = Scene::new(1);
    let test = HoldRequest {
        kind: Kind::Rehearsal,
        ..scene.world.request("test", &[0])
    };
    let test = scene.coordinator.create_hold(&Caller::Host, &test);
    test.expect("a hold");
    scene.go(60);
    let answer = scene.json(&[]);
    assert_eq!(answer["total"]["tested_s"], 60);
    let rows = answer["marketplaces"].as_array().expect("rows");
    assert!(rows.iter().all(|row| row["marketplace"] != "hostmux"));
}

/// A hold that is only kept has no renter, and one inside it has.
#[test]
fn a_kept_gpu_is_neither_rented_nor_idle() {
    let scene = Scene::new(1);
    let kept = HoldRequest {
        kind: Kind::Standing,
        marketplace: Some(name("cdaq")),
        ..scene.world.request("kept", &[0])
    };
    let kept = scene.coordinator.create_hold(&Caller::Host, &kept);
    kept.expect("a hold");
    scene.go(600);
    scene.take("one", &[0]);
    scene.go(300);
    let answer = scene.json(&[]);
    assert_eq!(answer["total"]["kept_s"], 600);
    assert_eq!(row(&answer, "cdaq")["rented_s"], 300);
    assert_eq!(row(&answer, "cdaq")["rentals"], 1);
    scene.run(&["usage"]).says("Kept, no renter");
}

/// Who rents a part that nobody names has no hours on a GPU that somebody else has.
#[test]
fn a_gpu_that_another_one_has_is_not_counted_twice() {
    let scene = Scene::new(2);
    let market = &scene.world.markets[0];
    market.keep_quiet(&scene.world.gpus(&[0, 1]));
    scene.take("one", &[0]);
    market.rent_through_a_block(&scene.world.gpu(1), Class::OnDemand);
    scene.coordinator.tick();
    scene.go(60);
    let answer = scene.json(&[]);
    assert_eq!(row(&answer, "cdaq")["rented_s"], 60);
    assert_eq!(row(&answer, "watched-1")["rented_s"], 60);
    assert_eq!(row(&answer, "watched-1")["rentals"], 1);
}

/// What Vast says that the host earned, and the way to turn it on.
#[cfg(feature = "vast")]
mod vast {
    use hostmux::adapter::Scope;
    use hostmux::adapter::vast::{CALLS, EARNINGS_CALLS, EarningsReader, Key, Pace};
    use hostmux::clock::ManualClock;
    use hostmux::engine::simulated::{Item, SimulatedHost};
    use hostmux::recipe::vast::{KEY_FILE, NUMBER_FILE, VastRecipe};
    use hostmux::recipe::{Kit, list};

    use super::*;
    use crate::page::{Page, limits};
    use crate::scene::start;
    use crate::served::ready;
    use crate::support::{Run, SETUP, Typist, run_at};
    use crate::temp::TempDir;
    use crate::vastdouble::{self, KEY, MACHINE, OTHER_MACHINE};
    use crate::world::World;

    /// Fields of the answer that no part of hostmux may keep, show or send on.
    const PLANTED: [&str; 9] = [
        "planted-user",
        "planted@example.com",
        "Planted Person",
        "1 Planted Street",
        "Planted Floor",
        "Plantedtown",
        "PL-99999",
        "Plantedland",
        "PL-TAX-1",
    ];

    /// An answer as Vast documents it. Each day is `(day, GPU, storage, up, down)`.
    fn answer(days: &[(u64, f64, f64, f64, f64)]) -> Value {
        let sum = |part: fn(&(u64, f64, f64, f64, f64)) -> f64| days.iter().map(part).sum::<f64>();
        let per_day = days.iter().map(|(day, gpu, storage, up, down)| {
            json!({
                "day": day, "gpu_earn": gpu, "sto_earn": storage, "bwu_earn": up,
                "bwd_earn": down,
            })
        });
        json!({
            "summary": { "total_gpu": sum(|it| it.1) },
            "username": PLANTED[0], "email": PLANTED[1], "fullname": PLANTED[2],
            "address1": PLANTED[3], "address2": PLANTED[4], "city": PLANTED[5],
            "zip": PLANTED[6], "country": PLANTED[7], "taxinfo": PLANTED[8],
            "current": { "balance": 77.125, "service_fee": 3.5, "total": 73.625, "credit": 0.0 },
            "per_machine": [{
                "machine_id": MACHINE,
                "gpu_earn": sum(|it| it.1),
                "sto_earn": sum(|it| it.2),
                "bwu_earn": sum(|it| it.3),
                "bwd_earn": sum(|it| it.4),
            }],
            "per_day": per_day.collect::<Vec<_>>(),
        })
    }

    /// The first day of the clock.
    const FIRST: u64 = 20_454;

    struct Earning {
        vast: vastdouble::Server,
        scene: Scene,
    }

    impl Earning {
        fn new() -> Self {
            // The double's clock is the coordinator's, so it is made in this order.
            let world = World::new(2, &[Scope::Gpu]);
            let vast = vastdouble::Server::start(2, world.clock.clone());
            vast.set_key(KEY, &["machine_read", "billing_read"]);
            let reader = EarningsReader::new(
                &vast.address(),
                MACHINE,
                Key::new(KEY).expect("a key"),
                world.clock.clone(),
                Pace::default(),
            );
            let reader: Arc<dyn Earnings> = Arc::new(reader.expect("a reader"));
            let directory = TempDir::new();
            let readers = vec![reader];
            let (coordinator, usage) = start(&world, &directory, &readers);
            let scene = Scene {
                host: ready(),
                world,
                directory,
                coordinator,
                usage,
                readers,
            };
            scene.serve();
            Self { vast, scene }
        }

        /// An hour and more later, when it is due again.
        fn ask_later(&self, hours: u64) -> Value {
            let hours = Duration::from_secs(hours * 3600);
            self.scene.world.clock.advance(hours);
            self.scene.coordinator.tick();
            self.scene.usage.look_at_earnings();
            self.scene
                .json(&["--from", "2026-01-01", "--to", "2026-01-03"])["earnings"][0]
                .clone()
        }
    }

    /// The reader makes the one call that the documents list, and no other.
    impl Drop for Earning {
        fn drop(&mut self) {
            if std::thread::panicking() {
                return;
            }
            for (method, path) in self.vast.log() {
                let is_listed = |it: &(&str, &str, &str)| it.0 == method && it.1 == path;
                assert!(EARNINGS_CALLS.iter().any(is_listed), "{method} {path}");
            }
        }
    }

    #[test]
    fn what_vast_reports_is_shown_and_kept() {
        let mut earning = Earning::new();
        let days = [
            (FIRST, 12.0, 0.5, 0.25, 0.25),
            (FIRST + 1, 1.1, 0.0, 0.0, 0.0),
        ];
        earning.vast.earn(answer(&days));
        let said = earning.ask_later(26);
        assert_eq!(said["amount"], "14.10");
        assert_eq!(
            said["estimated"], "0.00",
            "Vast reports, so nothing is estimated"
        );
        assert_eq!(said["days"]["2026-01-01"]["gpu"], "12.00");
        assert_eq!(said["days"]["2026-01-01"]["bandwidth"], "0.50");
        assert_eq!(said["days"]["2026-01-01"]["source"], "reported");
        assert!(
            said["days"]["2026-01-03"].is_null(),
            "no figure is not zero"
        );
        assert_eq!(
            (&said["net_of"], &said["payouts"]),
            (&Value::Null, &Value::Null)
        );
        // It asks for this machine, and for as many days as are kept.
        let asked = format!(
            "sday={}&eday={}&machid={MACHINE}",
            FIRST + 1 - 400,
            FIRST + 1
        );
        assert_eq!(earning.vast.earned_asked()[0], format!("owner=me&{asked}"));
        let run = earning.scene.run(&["usage"]);
        run.says("14.10 USD as of 2026-01-02T02:00:00Z, GPUs 13.10, storage 0.50, traffic 0.50");
        run.says("does not say whether its fees are taken off");
        run.says("Payouts are only on");

        // Not twice in an hour, also after a restart.
        earning.scene.usage.look_at_earnings();
        earning.scene.restart(Duration::from_secs(600));
        earning.scene.usage.look_at_earnings();
        assert_eq!(earning.vast.earned_asked().len(), 1);

        // Whatever goes wrong, the figures of before are there, with their time.
        type Fault = fn(&vastdouble::Server);
        let faults: [(Fault, &str); 9] = [
            (
                |vast| vast.fault(|it| it.status = Some(500)),
                "Vast answered 500",
            ),
            (|vast| vast.set_key(KEY, &["machine_read"]), "not_permitted"),
            (|vast| vast.revoke(KEY), "failed"),
            (
                |vast| {
                    let mut other = answer(&[(FIRST, 9.0, 0.0, 0.0, 0.0)]);
                    other["per_machine"][0]["machine_id"] = json!(OTHER_MACHINE);
                    vast.earn(other);
                },
                "about other machines",
            ),
            (
                |vast| {
                    let mut other = answer(&[(FIRST, 9.0, 0.0, 0.0, 0.0)]);
                    other["per_machine"][0]["gpu_earn"] = json!(4.0);
                    vast.earn(other);
                },
                "do not add up",
            ),
            (
                |vast| {
                    // Within a cent for each day, and still nothing of this machine.
                    let days = [0, 1, 2, 3].map(|day| (FIRST + day, 0.005, 0.0, 0.0, 0.0));
                    let mut other = answer(&days);
                    other["per_machine"] = json!([]);
                    vast.earn(other);
                },
                "do not add up",
            ),
            (
                |vast| vast.fault(|it| it.status = Some(429)),
                "Vast answered 429",
            ),
            (
                |vast| vast.fault(|it| it.status = Some(503)),
                "Vast answered 503",
            ),
            (
                |vast| vast.earn(json!({ "email": "planted@example.com" })),
                "failed",
            ),
        ];
        for (at, (fault, says)) in faults.into_iter().enumerate() {
            fault(&earning.vast);
            let requests = earning.vast.log().len();
            let said = earning.ask_later(24);
            assert_eq!(earning.vast.log().len(), requests + 1, "{at}: asked once");
            assert_eq!(said["amount"], "14.10", "{said}");
            assert_eq!(said["read_at"], "2026-01-02T02:00:00Z");
            assert!(said["trouble"].to_string().contains(says), "{at}: {said}");
            if says == "not_permitted" {
                let run = earning.scene.run(&["usage", "--from", "2026-01-01"]);
                run.says("not turned on for the key: it lacks the permission billing_read");
            }
            earning.vast.fault(|it| it.status = None);
            earning.vast.set_key(KEY, &["billing_read"]);
        }
        earning.vast.earn(answer(&[(FIRST, 13.0, 0.0, 0.0, 0.0)]));
        let said = earning.ask_later(24);
        assert_eq!(
            (&said["amount"], &said["trouble"]),
            (&json!("13.00"), &Value::Null)
        );
    }

    /// The answer has the account's name, address and tax number. None of it goes anywhere, and
    /// what was earned leaves the machine in no request.
    #[test]
    fn nothing_personal_is_kept_shown_or_sent() {
        let earning = Earning::new();
        earning.vast.earn(answer(&[(FIRST, 4321.5, 0.0, 0.0, 0.0)]));
        earning.ask_later(1);
        // Refusals and answers that cannot be read hold it too.
        let mut odd = answer(&[(FIRST, 1.0, 0.0, 0.0, 0.0)]);
        odd["per_day"][0]["day"] = json!(PLANTED[2]);
        let mut troubles = String::new();
        for (status, said) in [(500, &odd), (401, &odd), (403, &odd), (200, &odd)] {
            earning.vast.earn_with(status, said.clone());
            troubles += &earning.ask_later(24)["trouble"].to_string();
        }
        assert_eq!(
            troubles.matches("\"kind\":\"failed\"").count(),
            4,
            "{troubles}"
        );
        let scene = &earning.scene;
        let from = &["--from", "2026-01-01"][..];
        let mut all = troubles;
        for form in [
            &[][..],
            &["--json"],
            &["--csv"],
            &["--by-day"],
            &["--by-day", "--csv"],
        ] {
            all += &scene.run(&[&["usage"], from, form].concat()).text();
        }
        assert!(all.contains("4321.50"), "the figure itself is shown: {all}");
        for args in [&["status"][..], &["status", "--json"]] {
            let status = scene.run(args).text();
            assert!(
                !status.contains("4321") && !status.contains("77.12"),
                "{status}"
            );
            all += &status;
        }
        let agent = scene.coordinator.view(&cdaq());
        let agent = serde_json::to_string(&agent).expect("JSON");
        assert!(!agent.contains("4321"), "{agent}");
        for entry in fs::read_dir(scene.directory.path().join("usage")).expect("the files") {
            let path = entry.expect("a file").path();
            let mode = fs::metadata(&path).expect("its mode").permissions().mode();
            assert_eq!(mode & 0o077, 0, "{}", path.display());
            all += &fs::read_to_string(path).expect("text");
        }
        all += &format!("{:?}", scene.world.alerts.take());
        for word in PLANTED.iter().chain([&KEY, &"3.5,", &"73.62"]) {
            assert!(!all.contains(word), "{word} in {all}");
        }
        for asked in earning.vast.earned_asked() {
            assert!(!asked.contains("4321") && !asked.contains("77"), "{asked}");
        }
        assert!(!format!("{:?}", scene.world.markets[0].calls()).contains("4321"));
    }

    const SETTINGS: &str = "/etc/hostmux/coordinator.json";

    /// A machine that is set up with Vast, before a double.
    struct Connected {
        host: SimulatedHost,
        vast: vastdouble::Server,
        clock: Arc<ManualClock>,
    }

    impl Connected {
        fn new() -> Self {
            let clock = Arc::new(ManualClock::default());
            let vast = vastdouble::Server::start(2, clock.clone());
            vast.list(false);
            let host = SimulatedHost::ready();
            host.change(|content| {
                let path = "/var/lib/vastai_kaalia".to_owned();
                content.items.insert(path, Item::Directory(0o755, 0, 0));
            });
            host.put(NUMBER_FILE, &format!("{MACHINE}\n"));
            host.put("/keys/coordinator", KEY);
            host.change(|content| {
                if let Some(Item::File(file)) = content.items.get_mut("/keys/coordinator") {
                    file.mode = 0o600;
                }
            });
            let answers = "format: 1\nmarketplaces:\n  vast:\n    listing: later\n    keys:\n      \
                           coordinator: { file: /keys/coordinator }\n\
                           accept_risks: [vast-dedicated-machines, vast-reliability]\n";
            host.put("/answers", answers);
            let it = Self { host, vast, clock };
            it.runs(SETUP);
            it.host.restart();
            it
        }

        fn kit(&self) -> Kit {
            let text = include_str!("../marketplaces.yaml");
            let recipe = VastRecipe::new(&self.vast.address(), self.clock.clone(), Pace::default());
            let list = list::read(text).expect("the list");
            let mut kit = Kit::new(list, |_| true, vec![Box::new(recipe)]);
            kit.can_displace = false;
            kit
        }

        fn run(&self, args: &[&str]) -> Run {
            let kit = self.kit();
            run_at(&self.clock, &self.host, &kit, args, Typist::default(), true)
        }

        #[track_caller]
        fn runs(&self, args: &[&str]) -> Run {
            let run = self.run(args);
            assert_eq!(run.exit, Exit::Ok, "{args:?}: {}", run.text());
            run
        }

        fn settings(&self) -> String {
            self.host.text(SETTINGS).expect("the settings")
        }
    }

    impl Drop for Connected {
        fn drop(&mut self) {
            if std::thread::panicking() {
                return;
            }
            for (method, path) in self.vast.log() {
                assert!(!path.contains("earnings"), "setup only: {method} {path}");
            }
            assert!(CALLS.iter().all(|it| !it.1.contains("earnings")));
        }
    }

    const ON: &[&str] = &["usage", "earnings", "on", "vast"];
    const OFF: &[&str] = &["usage", "earnings", "off", "vast"];

    #[test]
    fn earnings_are_read_only_once_the_host_says_so() {
        let it = Connected::new();
        let before = it.settings();
        assert!(!before.contains("earnings"), "it is off: {before}");
        let content = it.host.content();
        // The plan says what it takes, and nothing changes without a yes.
        let dry = it.runs(&[ON, &["--dry-run"]].concat());
        dry.says("needs the permission billing_read");
        dry.says("at most once an hour");
        dry.says("is not read now, and read after this");
        let none = it.run(ON);
        assert_eq!(none.exit, Exit::Attention, "{}", none.text());
        assert_same(&it.host.content(), &content, "nobody said yes");

        it.runs(&[ON, &["--yes"]].concat());
        let on: Value = serde_json::from_str(&it.settings()).expect("JSON");
        assert_eq!(on["watched"][0]["earnings"], true);
        let mut without = on.clone();
        let entry = without["watched"][0].as_object_mut().expect("an entry");
        entry.remove("earnings");
        let first: Value = serde_json::from_str(&before).expect("JSON");
        assert_eq!(without, first, "nothing else is changed");
        assert_eq!(entry_key(&on), KEY_FILE);

        // Again changes nothing, and neither does a setup.
        let content = it.host.content();
        it.run(ON).says("is read already. Nothing to do");
        it.runs(SETUP);
        assert_same(&it.host.content(), &content, "a setup again");

        it.runs(&[OFF, &["--yes"]].concat());
        assert_eq!(it.settings(), before);
        it.run(OFF).says("is not read already. Nothing to do");
    }

    /// The page turns earnings on and off as the command does, with its plan and its question.
    #[test]
    fn the_page_turns_earnings_on_as_the_command_does() {
        let (by_page, by_hand) = (Connected::new(), Connected::new());
        let clock = by_page.clock.clone();
        let page = Page::start_at(clock, &by_page.host, by_page.kit(), true, limits());
        page.open();
        for (what, args) in [("earnings-on", ON), ("earnings-off", OFF)] {
            let before = by_page.host.content();
            let fields = [("what", what), ("name", "vast")];
            let mut asks = page.goes_on("/do", &fields, "/doing");
            while asks.value("question").is_none() {
                assert!(!asks.headline().contains("ended"), "{}", asks.whole_text());
                std::thread::sleep(Duration::from_millis(10));
                asks = page.get("/doing");
            }
            if what == "earnings-on" {
                asks.says("needs the permission billing_read");
            }
            assert_same(&by_page.host.content(), &before, "before the yes");
            let question = asks.value("question").expect("a question");
            let fields = [("question", question.as_str()), ("answer", "yes")];
            let mut end = page.goes_on("/answer", &fields, "/doing");
            while !end.headline().contains("ended") {
                std::thread::sleep(Duration::from_millis(10));
                end = page.get("/doing");
            }
            assert!(
                end.headline().contains("ended well"),
                "{}",
                end.whole_text()
            );
            by_hand.runs(&[args, &["--yes"]].concat());
            assert_eq!(by_page.settings(), by_hand.settings(), "{what}");
        }
        let by_hand = by_hand.host.content();
        assert_same(&by_page.host.content(), &by_hand, "on and off again");
        for name in ["nowhere", "--yes", ""] {
            let fields = [("what", "earnings-on"), ("name", name)];
            assert_eq!(page.form("/do", &fields).status, 422, "{name}");
        }
    }

    fn entry_key(settings: &Value) -> &str {
        settings["watched"][0]["key_file"].as_str().expect("a path")
    }

    #[test]
    fn earnings_of_what_is_not_connected_cannot_be_turned_on() {
        let it = Connected::new();
        let content = it.host.content();
        for (args, exit) in [
            (
                &["usage", "earnings", "on", "nowhere", "--yes"][..],
                Exit::Usage,
            ),
            (&["usage", "earnings", "on"], Exit::Usage),
            (&["usage", "earnings", "maybe", "vast"], Exit::Usage),
            (
                &["usage", "earnings", "on", "cdaq", "--yes"],
                Exit::NotBuilt,
            ),
        ] {
            let run = it.run(args);
            assert_eq!(run.exit, exit, "{args:?}: {}", run.text());
        }
        assert_same(&it.host.content(), &content, "refused");
        it.runs(support::UNINSTALL);
        let run = it.run(ON);
        assert_ne!(run.exit, Exit::Ok, "{}", run.text());
    }
}
